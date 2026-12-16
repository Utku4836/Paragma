"""Offline smoke and repeat-write microbenchmark. See EVIDENCE.md."""
import argparse
from contextlib import closing
import json
import os
import sqlite3
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gen import Gen
from quality import env_for


def populate(home, size):
    folder = home / "projects" / "fixture" / "errors"
    folder.mkdir(parents=True)
    first = "worker failed to refresh payment cache for tenant green"
    samples = [
        (first, "cache", ""),
        ("unexpected data encoding", "other", "related: [e1]\n"),
        (first.replace("green", "blue"), "cache", ""),
        (first.replace("green", "yellow"), "different", ""),
    ]
    for i in range(1, size + 1):
        msg, frame, related = samples[i - 1] if i <= len(samples) else (
            f"custom {i} component emitted code {i * 3}", f"source{i}", "")
        leaf = folder / f"sample{i}.md"
        leaf.write_text(
            f"---\nid: e{i}\ntype: error\nstatus: active\nseen: 1\n"
            f"title: Sample {i}\nsignature: {json.dumps(msg)}\n{related}---\n"
            f"## Symptom\n{msg}\n    at {frame} (/src/{frame}.ts:{i}:8)\n\n## Cause\nscript\n\n## Fix\nretry\n",
            encoding="utf-8",
        )
        if i == 1:
            os.utime(leaf, (946684800, 946684800))
    return first


def check(pg, size, repeats, baseline):
    with tempfile.TemporaryDirectory(prefix="pg-evidence-") as tmp:
        home = Path(tmp) / "home"
        error = populate(home, size)

        def run(*args, explain=False):
            env = env_for(str(home), "fixture", "fixture")
            env.pop("PG_EXPLAIN", None)
            if explain:
                env["PG_EXPLAIN"] = "1"
            return subprocess.run([str(pg.resolve()), *args], cwd=tmp, env=env, capture_output=True,
                                  text=True, encoding="utf-8", check=True)

        run("doctor", "--experts")
        # Generated project only. One of two independent hints acted on,
        # and two explicit confirmations separated by 120 days.
        now = int(time.time())
        db = home / "projects/fixture/.pg/state.db"
        assert db.is_file()
        with closing(sqlite3.connect(db)) as conn:
            conn.executemany("INSERT INTO shown(conversation, ref, at) VALUES (?, ?, ?)", [
                ("one", "hint:outdated:e1", now - 100),
                ("two", "hint:outdated:e2", now - 100),
            ])
            conn.executemany("INSERT INTO events(at,conversation,action,target,detail) VALUES (?,?,'write','confirm',?)", [
                (now - 120 * 86400, "two", "e2 confirmed"),
                (now - 10, "two", "e2 confirmed"),
            ])
            conn.commit()
        summary = run("doctor", "--experts")
        assert "acted on 1 of 2" in summary.stdout, summary.stdout
        before = {p: p.read_bytes() for p in home.rglob("*.md")}
        diag = run("doctor", "--experts", explain=True)
        assert summary.stdout == diag.stdout
        assert {p: p.read_bytes() for p in home.rglob("*.md")} == before
        links = run("read", "e1").stdout
        print(pg, "reverse related:", "e2" in links and "a related error" in links)
        if not baseline:
            assert "e2" in links and "a related error" in links, links
            assert "review e1 " in diag.stderr and "Wilson 95%" in diag.stderr, diag.stderr
            assert "Beta mean 0.500" in diag.stderr, diag.stderr
            assert "related e1 e3 " in diag.stderr, diag.stderr
            assert "related e1 e4 " not in diag.stderr, diag.stderr
            assert error not in diag.stderr
        times = []
        for i in range(repeats + 1):
            start = time.perf_counter()
            response = run("write", "--error", error, "--cause", "script", "--fix", "retry")
            elapsed = 1000 * (time.perf_counter() - start)
            assert "e1" in response.stdout and f"seen {i + 2} times" in response.stdout, response
            if i:
                times.append(elapsed)
        print(f"exact repeat among {size} errors, median of {repeats}: {median(times):.2f} ms")
        return median(times)


def check_drift(pg):
    with tempfile.TemporaryDirectory(prefix="pg-drift-") as tmp:
        pg = str(pg.resolve())
        g = Gen(str(Path(tmp) / "gen"), pg, 100, 40, 10)
        g.make()
        result = subprocess.run([pg, "doctor", "--experts"], cwd=Path(g.out) / "code-big",
                                env=dict(env_for(g.home, "drift", "big"), PG_EXPLAIN="1"),
                                text=True, capture_output=True, check=True)
        labels = g.manifest["labels"]
        bad, good = len(labels["outdated"]), len(labels["current"])
        assert f"observed code drift (not due) {bad}/{bad + good};" in result.stderr, result.stderr
        print(f"code drift: {bad} outdated, {good} current")


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("pg", type=Path)
    ap.add_argument("--baseline", type=Path)
    ap.add_argument("--errors", type=int, default=200)
    ap.add_argument("--runs", type=int, default=7)
    args = ap.parse_args()
    if args.errors < 4 or args.runs < 1:
        ap.error("need at least four errors and one measured repetition")
    if args.baseline:
        check(args.baseline, args.errors, args.runs, True)
    check(args.pg, args.errors, args.runs, False)
    check_drift(args.pg)
