"""Interleave two Linux releases on a warm synthetic project.

    python -I bench/perf/paired.py /path/to/old/pg target/release/pg --runs 11

Each binary uses a separate disposable memory with identical fixture digest.
Reports foreground wall time and per-child peak resident memory via wait4.
The OS page cache is warm. A mapped file may appear in both processes' RSS;
this is not a measure of private allocations or a package-wide speedup.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gen import Gen
from run import FIND, stats


def command(binary, folder, args, session):
    env = dict(os.environ, PARAGMA_HOME=str(folder / "home"), PARAGMA_AUTONOMY="off", PARAGMA_NO_SYNC="1",
               PARAGMA_SLEEP="off", PARAGMA_LOOK="off", PARAGMA_SESSION=str(session), TZ="UTC", LC_ALL="C.UTF-8")
    env.pop("PARAGMA_PROJECT", None)
    start = time.perf_counter()
    with subprocess.Popen([binary, *args], cwd=folder / "code-big", env=env, stdout=subprocess.DEVNULL) as p:
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = os.waitstatus_to_exitcode(status)
        if p.returncode:
            raise RuntimeError(f"{args}: exit {p.returncode}")
    return (time.perf_counter() - start) * 1000, usage.ru_maxrss / 1024


def bench(paths, runs, root):
    fixtures = []
    for label, binary in paths.items():
        folder = root / label
        fixture = Gen(str(folder), str(binary))
        fixture.make()
        fixtures.append(fixture.manifest["digest"])
    if len(set(fixtures)) != 1:
        raise ValueError("different input fixtures")
    out = {"digest": fixtures[0], "versions": {k: subprocess.check_output([p, "--version"], text=True).strip()
                                               for k, p in paths.items()}}
    for name, args in (("open", ["open"]), ("find", ["find", FIND["en1"]]), ("read", ["read", "n1"]),
                       ("write", ["write", "bench/paired", "Measure a small note before committing the handoff."])):
        samples = {label: [] for label in paths}
        for i in range(runs + 1):
            for label in (list(paths) if i % 2 == 0 else list(reversed(paths))):
                sample = command(paths[label], root / label, args, f"pair-{name}-{i}")
                if i:
                    samples[label].append(sample)
        out[name] = {k: {"ms": stats([x[0] for x in v]), "peak_MiB": stats([x[1] for x in v])}
                     for k, v in samples.items()}
    return out


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("base", type=Path)
    ap.add_argument("candidate", type=Path)
    ap.add_argument("--runs", type=int, default=11)
    a = ap.parse_args()
    if not sys.platform.startswith("linux") or a.runs < 1:
        ap.error("requires Linux and --runs >= 1")
    with tempfile.TemporaryDirectory(prefix="pg-paired-") as tmp:
        print(json.dumps(bench({"base": a.base.resolve(), "candidate": a.candidate.resolve()},
                               a.runs, Path(tmp)), indent=2))
