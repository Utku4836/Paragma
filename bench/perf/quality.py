"""Search quality of `pg find`, in CI size: top1, top5, MRR and the fact checks.

    python -I bench/perf/quality.py <pg binary> [--json out.json] [--notes 1000] [--budget 4000]

Two labelled sets, both reproducible and both over memory this script makes
(nothing real, nothing downloaded):

  ids     bench/perf/gen.py's memory (default 1,000 notes, 200 errors, 50
          decisions: the full 5,000 only makes the run slower), and 205 or so
          queries, each with the exact id of the one record it must find:
          English and Turkish keywords, the other language than the note, a
          question, an error line printed with other numbers, a decision.
          top1 = the expected id is the first record `pg find` prints;
          top5 = it is among the first five; MRR = mean of 1/rank (0 if
          not printed). Output over --budget tokens is cut by pg itself, so
          the budget is large (4000) and rank is what is measured.
  facts   bench/quality.py's 109 questions over bench/genmem_big.py's memory
          (the set behind the 151/168 and 153/168 numbers in bench/RESULTS.md
          and decision d31): the share of the expected facts (regexes) in the
          answer at the default budget of 1000 tokens, and nothing found for
          absent questions.

Each question is its own conversation (PARAGMA_SESSION), because pg find
shortens what a conversation was already shown. Takes about a minute on a
fast machine; a pg that answers in 100 ms makes it 30 seconds.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
BENCH = os.path.dirname(HERE)
sys.path.insert(0, HERE)
sys.path.insert(0, BENCH)

HEAD = re.compile(r"^\[([a-z]+\d+) [a-z]+\]", re.M)


def env_for(home, session, project=None):
    e = dict(os.environ, PARAGMA_HOME=home, PARAGMA_AUTONOMY="off", PARAGMA_NO_SYNC="1", PARAGMA_SESSION=session,
             PARAGMA_LOOK="off", PARAGMA_SLEEP="off", TZ="UTC", LC_ALL="C.UTF-8")
    e.pop("PARAGMA_PROJECT", None)
    if project:
        e["PARAGMA_PROJECT"] = project
    return e


def ask(pg, args, cwd, env):
    t = time.perf_counter()
    p = subprocess.run([pg] + args, cwd=cwd, env=env, capture_output=True, text=True, encoding="utf-8",
                       errors="replace")
    return p.stdout, p.returncode, (time.perf_counter() - t) * 1000


def ids_set(pg, notes, errors, decisions, budget, tmp):
    import gen
    g = gen.Gen(os.path.join(tmp, "gen"), pg, notes, errors, decisions)
    g.make()
    manifest = g.manifest
    cwd = os.path.join(g.out, "code-big")
    rows = []
    for i, q in enumerate(manifest["queries"]):
        out, code, ms = ask(pg, ["find", q["query"], "--budget", str(budget)], cwd, env_for(g.home, f"q{i}"))
        found = HEAD.findall(out)
        rank = found.index(q["expect"]) + 1 if q["expect"] in found else 0
        rows.append({"kind": q["kind"], "query": q["query"], "expect": q["expect"], "rank": rank, "ms": ms,
                     "got": found[:5]})
    return rows


def summarize(rows):
    def part(rs):
        n = len(rs)
        return {"n": n, "top1": sum(1 for r in rs if r["rank"] == 1), "top5": sum(1 for r in rs if 1 <= r["rank"] <= 5),
                "found": sum(1 for r in rs if r["rank"] > 0),
                "mrr": round(sum(1 / r["rank"] for r in rs if r["rank"]) / n, 3) if n else 0}
    kinds = sorted({r["kind"] for r in rows})
    out = {"all": part(rows)}
    for k in kinds:
        out[k] = part([r for r in rows if r["kind"] == k])
    return out


def facts_set(pg, budget, tmp):
    import importlib.util
    spec = importlib.util.spec_from_file_location("legacy_quality", os.path.join(BENCH, "quality.py"))
    old = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(old)  # bench/quality.py: only its QUESTIONS and FACTS are used
    import to_v2
    mem = os.path.join(tmp, "memory-big")
    subprocess.run([sys.executable, "-I", os.path.join(BENCH, "genmem_big.py"), mem], check=True,
                   capture_output=True)
    home = os.path.join(tmp, "facts-home")
    to_v2.convert(mem, home, "shopkit")
    env = env_for(home, "x", "shopkit")
    ask(pg, ["doctor"], tmp, env)
    rows = []
    for st, key, q, _ in old.QUESTIONS:
        out, code, ms = ask(pg, ["find", q, "--budget", str(budget)], tmp, dict(env, PARAGMA_SESSION=q))
        hit = [bool(re.search(f, out)) for f in old.FACTS[key]] if key else []
        rows.append({"set": st, "key": key or q, "hit": sum(hit), "of": len(hit), "code": code, "ms": ms,
                     "tokens": (len(out) * 2 + 6) // 7 if code == 0 else 0})
    lang = [r for r in rows if r["set"] in old.LANG_SETS]
    held = [r for r in rows if r["set"] in old.HELD_SETS]
    absent = [r for r in rows if r["set"] in ("absent", "held-absent")]
    return {
        "questions": len(rows),
        "facts_found": sum(r["hit"] for r in lang), "facts_total": sum(r["of"] for r in lang),
        "held_found": sum(r["hit"] for r in held), "held_total": sum(r["of"] for r in held),
        "absent_quiet": sum(1 for r in absent if r["code"] == 1), "absent_total": len(absent),
        "by_set": {s: [sum(r["hit"] for r in rows if r["set"] == s), sum(r["of"] for r in rows if r["set"] == s)]
                   for s in old.LANG_SETS + old.HELD_SETS},
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("pg")
    ap.add_argument("--notes", type=int, default=1000)
    ap.add_argument("--budget", type=int, default=4000, help="tokens for the id set (default 4000)")
    ap.add_argument("--facts-budget", type=int, default=1000, help="tokens for the facts set (default 1000)")
    ap.add_argument("--json")
    ap.add_argument("--skip-facts", action="store_true")
    a = ap.parse_args()
    pg = os.path.abspath(a.pg)
    tmp = tempfile.mkdtemp(prefix="pg-quality-")
    t0 = time.time()
    try:
        errors, decisions = max(20, a.notes // 5), max(10, a.notes // 20)
        rows = ids_set(pg, a.notes, errors, decisions, a.budget, tmp)
        res = {"version": subprocess.run([pg, "--version"], capture_output=True, text=True).stdout.strip(),
               "ids": {"notes": a.notes, "errors": errors, "decisions": decisions, "budget": a.budget,
                       "summary": summarize(rows),
                       "ms_p50": round(sorted(r["ms"] for r in rows)[len(rows) // 2], 1)}}
        if not a.skip_facts:
            res["facts"] = facts_set(pg, a.facts_budget, tmp)
        res["seconds"] = round(time.time() - t0, 1)
        res["missed"] = [{k: r[k] for k in ("kind", "query", "expect", "rank", "got")} for r in rows if r["rank"] != 1]
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    if a.json:
        with open(a.json, "w", encoding="utf-8") as f:
            json.dump(res, f, indent=1, ensure_ascii=False)
            f.write("\n")
    print(f"{res['version']}: {a.notes} notes, {res['ids']['summary']['all']['n']} labelled queries, {res['seconds']} s")
    print(f"{'kind':<15}{'n':>4}{'top1':>6}{'top5':>6}{'found':>7}{'MRR':>7}")
    for k, v in res["ids"]["summary"].items():
        print(f"{k:<15}{v['n']:>4}{v['top1']:>6}{v['top5']:>6}{v['found']:>7}{v['mrr']:>7}")
    if "facts" in res:
        f = res["facts"]
        print(f"facts (bench/quality.py's {f['questions']} questions): {f['facts_found']}/{f['facts_total']} found, "
              f"held-out {f['held_found']}/{f['held_total']}, nothing for absent questions {f['absent_quiet']}/{f['absent_total']}")


if __name__ == "__main__":
    main()
