"""Offline candidate-ranking replay. Run with python -I; see REPLAY.md.

Use only pg's generated memory and structured find output. Don't write a
model into pg: learning on synthetic labels can overfit the fixture.
"""
import argparse
from collections import Counter, defaultdict
from contextlib import closing
from dataclasses import asdict, dataclass
import hashlib
import json
import math
from pathlib import Path
import re
import sqlite3
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from gen import Gen
from quality import ask, env_for, summarize


def words(text):
    return set(re.findall(r"[^\W_]{2,}", text.casefold()))


def transpositions(word):
    for i in range(1, len(word) - 1):
        if word[i] != word[i + 1]:
            yield word[:i] + word[i + 1] + word[i] + word[i + 2:]


def typo(text):
    """One transposition, without consulting the label or the vocabulary."""
    for m in re.finditer(r"[^\W\d_]{5,}", text):
        for swapped in transpositions(m[0]):
            return text[:m.start()] + swapped + text[m.end():]
    return text


class Corpus:
    """Project vocabulary, approximate full-record costs, and the fixture's
    unambiguous [[folder/slug]] links. Never mine the generator's bilingual
    dictionaries or use the English path slugs as query features.
    """

    def __init__(self, db):
        self.inactive = set()
        self.title = {}
        self.cost = {}
        self.neighbors = defaultdict(set)
        paths = {}
        links = []
        for ref, path, title, status, body in db.execute("""
            SELECT c.ref,c.path,c.title,n.status,group_concat(c.text, char(10))
            FROM chunks c JOIN notes n ON c.path=n.path GROUP BY c.path,c.ref ORDER BY c.path,c.ref
        """):
            if status == "superseded":
                self.inactive.add(ref)
                continue
            paths[path.removesuffix(".md")] = ref
            self.title[ref] = words(title)
            self.cost[ref] = math.ceil(2 * len(body) / 7) + 8
            for target in re.findall(r"\[\[([^]#|]+)]]", body):
                links.append((ref, target))
        for ref, target in links:
            if target in paths and paths[target] != ref:
                self.neighbors[ref].add(paths[target])
                self.neighbors[paths[target]].add(ref)
        self.postings = defaultdict(set)
        for ref, terms in self.title.items():
            for term in terms:
                self.postings[term].add(ref)

    def expanded(self, text):
        """Add a spelling only when there is exactly one known swap."""
        tokens = words(text)
        for term in sorted(tokens):
            if 5 <= len(term) <= 40 and term not in self.postings:
                options = set(transpositions(term)) & self.postings.keys()
                if len(options) == 1:
                    tokens.update(options)
        return tokens

    def lexical(self, text):
        weights = Counter()
        for term in sorted(self.expanded(text)):
            refs = self.postings.get(term)
            if not refs:
                continue
            idf = math.log((1 + len(self.title)) / (1 + len(refs)))
            if not idf:
                continue
            for ref in refs:
                weights[ref] += idf
        return sorted(weights, key=lambda ref: (-weights[ref], ref))[:30]


@dataclass(frozen=True)
class Policy:
    k: int = 60
    lexical: float = 0.0
    links: float = 0.0
    diversity: float = 0.0


def replay(corpus, case, policy, budget):
    """Weighted reciprocal-rank fusion, one-hop diffusion, then greedy MMR
    over full records that still fit. Models a fixed context, not pg's
    display of snippets; charge both policies the same estimated cost.
    """
    scores = Counter()
    for ids, weight in [(case["hits"], 1.0), (case["terms"], policy.lexical)]:
        if weight:
            for i, ref in enumerate(ids):
                scores[ref] += weight / (policy.k + i)
    if policy.links:
        for ref, value in list(scores.items()):
            neighbors = corpus.neighbors.get(ref, set())
            for other in sorted(neighbors):
                scores[other] += policy.links * value / len(neighbors)
    if not scores:
        return []
    peak = max(scores.values())
    selected = []
    penalties = defaultdict(float)
    while scores and len(selected) < 10:
        best = min(scores, key=lambda r: (penalties[r] * policy.diversity - scores[r] / peak, r))
        del scores[best]
        if corpus.cost[best] > budget:
            continue
        budget -= corpus.cost[best]
        selected.append(best)
        if policy.diversity:
            for r in scores:
                a, b = corpus.title[r], corpus.title[best]
                overlap = len(a & b) / max(1, len(a | b))
                penalties[r] = max(penalties[r], overlap)
    return selected


def rank(expected, hits):
    return 1 + hits.index(expected) if expected in hits else 0


def classify(case, chosen):
    target = case["expect"]
    if case["inactive"]:
        return "superseded"
    if target in chosen:
        return "first" if chosen[0] == target else "ranked-lower"
    if target in case["hits"]:
        return "context-limit"
    if target in case["terms"]:
        return "only-in-expanded-title-list"
    return "not-returned" if case["hits"] else "empty"


def capture(pg, g, labels, corpus):
    for i, label in enumerate(labels):
        q = label["query"]
        args = ["find", q, "--mcp-result", "--budget", "4000"]
        out, code, _ = ask(pg, args, str(Path(g.out) / "code-big"), env_for(g.home, f"replay-{i}"))
        if code not in (0, 1):
            raise RuntimeError(f"find failed for query {i} (exit {code})")
        rows = json.loads(out)["matches"] if code == 0 else []
        ids = list(dict.fromkeys(r["id"] for r in rows if "id" in r))
        if any(ref not in corpus.cost for ref in ids):
            raise ValueError("unexpected find result (missing from fixture or superseded)")
        yield dict(label, hits=ids, terms=corpus.lexical(q), inactive=label["expect"] in corpus.inactive)


def score(corpus, cases, policy, budget):
    return [dict(kind=c["kind"], rank=rank(c["expect"], replay(corpus, c, policy, budget))) for c in cases]


def held_out(case):
    # All variants of one expected record stay together.
    return hashlib.sha256(case["expect"].encode()).digest()[0] < 85


def evaluate(corpus, cases, budget):
    train = [c for c in cases if not c["inactive"] and not held_out(c)]
    held = [c for c in cases if not c["inactive"] and held_out(c)]
    if not train or not held:
        raise ValueError("need active labels on both sides of the split")
    candidates = [Policy()] + [
        Policy(k, mix, links, mmr)
        for k in (10, 60) for mix in (0.5, 1.5)
        for links in (0.0, 0.2) for mmr in (0.0, 0.15)
    ]

    def objective(p):
        rows = score(corpus, train, p, budget)
        return sum(1 / r["rank"] for r in rows if r["rank"])

    # Stable max keeps the unmodified order on a tie; never tune on held.
    best = max(candidates, key=objective)
    before = score(corpus, held, Policy(), budget)
    after = score(corpus, held, best, budget)
    losses = [c["query"] for c, old, new in zip(held, before, after)
              if old["rank"] and (not new["rank"] or new["rank"] > old["rank"])]
    misses = []
    for c in cases:
        why = classify(c, replay(corpus, c, Policy(), budget))
        if why != "first":
            misses.append(dict(reason=why, kind=c["kind"], query=c["query"], expected=c["expect"]))
    return {
        "train": len(train), "held_out": len(held), "policy": asdict(best),
        "before": summarize(before), "after": summarize(after), "held_rank_losses": losses,
        "miss_counts": dict(Counter(r["reason"] for r in misses)), "misses": misses,
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("pg", type=Path)
    ap.add_argument("--notes", type=int, default=1000)
    ap.add_argument("--budget", type=int, default=1000)
    ap.add_argument("--json", type=Path)
    args = ap.parse_args()
    if args.notes < 50 or args.budget < 1:
        ap.error("use at least 50 notes and a positive context budget")
    with tempfile.TemporaryDirectory(prefix="pg-replay-") as tmp:
        pg = str(args.pg.resolve())
        g = Gen(str(Path(tmp) / "gen"), pg, args.notes, max(20, args.notes // 5), max(10, args.notes // 20))
        g.make()
        index = Path(g.home) / "projects/big/.pg/index.db"
        with closing(sqlite3.connect(index.as_uri() + "?mode=ro", uri=True)) as db:
            corpus = Corpus(db)
        labels = g.manifest["queries"].copy()
        for q in labels[:]:
            variant = typo(q["query"])
            if q["kind"].startswith("note-") and variant != q["query"]:
                labels.append(dict(q, kind="typo", query=variant))
        cases = list(capture(pg, g, labels, corpus))
        report = evaluate(corpus, cases, args.budget)
        report.update(digest=g.manifest["digest"], budget=args.budget, notes=args.notes)
    if args.json:
        args.json.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print("train:", report["train"], "held:", report["held_out"], "policy:", report["policy"])
    print("baseline:", report["before"]["all"], "candidate:", report["after"]["all"])
    print("rank losses:", len(report["held_rank_losses"]), "misses:", report["miss_counts"])
    print("offline only; no production ranking change")


if __name__ == "__main__":
    main()
