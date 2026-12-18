"""Paired local User read and edit timings on identical synthetic profiles.

    python -I bench/perf/user_scope.py /path/to/old/pg target/release/pg

A separate disposable profile is created for each binary. These operations
do not use providers, sync, agent history or an existing User folder.
"""
import argparse
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def run(binary, root, args):
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(
        HOME=str(root), USERPROFILE=str(root), PARAGMA_HOME=str(root),
        PARAGMA_AUTONOMY="off", PARAGMA_LOOK="off", PARAGMA_NO_SYNC="1", PARAGMA_NO_USAGE="1",
    )
    start = time.perf_counter_ns()
    result = subprocess.run(
        [binary, *args], cwd=root, env=env, capture_output=True, text=True,
        encoding="utf-8", timeout=30, check=True,
    )
    return result.stdout, (time.perf_counter_ns() - start) / 1_000_000


def prepare(binary, root, count):
    root.mkdir()
    fixture = {
        "next": count + 1, "categories": ["General"], "tags": [],
        "records": [
            {
                "id": number, "category": "General", "text": f"Fictional preference example {number}",
                "source": "Benchmark fixture", "origin": "stated", "reason": None,
                "example": None, "created": 1, "updated": 1, "tags": [],
            }
            for number in range(1, count + 1)
        ],
    }
    raw = '<!-- paragma:personal 1 -->\n""\n# Personal Brain\n\n```json\n' + json.dumps(fixture) + "\n```\n"
    assert len(raw.encode()) < (1 << 20)
    (root / "preferences.md").write_text(raw, encoding="utf-8")
    run(binary, root, ["personal", "name", "Fixture Desk"])
    assert "Fictional preference example 1" in run(binary, root, ["read", "--user", "p1"])[0]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--notes", default=1600, type=int)
    parser.add_argument("--runs", default=9, type=int)
    options = parser.parse_args()
    if not 10 <= options.notes <= 4000 or options.runs < 1:
        parser.error("choose 10–4,000 notes and at least one sample")
    programs = {key: getattr(options, key).resolve() for key in ("base", "candidate")}
    with tempfile.TemporaryDirectory(prefix="pg-scope-pair-") as work:
        roots = {key: Path(work) / key for key in programs}
        for key, binary in programs.items():
            prepare(binary, roots[key], options.notes)
        for task in ("read", "edit"):
            samples = {key: [] for key in programs}
            for i in range(options.runs):
                args = (
                    ["read", "--user", "p1"] if task == "read"
                    else ["write", "--user", "p1", f"Fictional revision {i}"]
                )
                order = tuple(programs)[::(-1 if i % 2 else 1)]
                for key in order:
                    _, ms = run(programs[key], roots[key], args)
                    samples[key].append(ms)
            for key, times in samples.items():
                p95 = sorted(times)[math.ceil(0.95 * len(times)) - 1]
                print(f"{task:4} {key:9} p50={statistics.median(times):.2f} ms p95={p95:.2f} ms")
