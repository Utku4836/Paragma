"""Compare review outcomes with synthetic credentials and a loopback provider.

    python -I bench/perf/autonomy.py /path/to/old/pg target/release/pg -n 7

Measure the write and any recovery runs (not setup or backoff time). The key,
project, ledger and server exist only in this experiment. Each synthetic
worker response reports 17 tokens, and each accepted review reports 23.
"""
import argparse
import json
import math
import os
import sqlite3
import subprocess
import tempfile
import threading
import time
from contextlib import closing
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


class Fake(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        questions = body["questions"]
        role = "setup" if "t" in questions else "worker" if "kind" in questions else "review"
        outage = role == "review" and self.server.fail_once and role not in self.server.calls
        self.server.calls.append(role)
        answers = {}
        for name in questions:
            if name == "kind":
                answers[name] = {"probabilities": {"step": 0.99, "note": 0.01}}
            else:
                answers[name] = {"noul": 0.01 if name.startswith("m") else 0.99}
        usage = {"total_input_tokens": 17 if role == "worker" else 23}
        payload = json.dumps({"answers": answers, "usage": usage}).encode()
        self.send_response(503 if outage else 200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def trial(pg, server, mode):
    with tempfile.TemporaryDirectory() as temp:
        project = Path(temp) / "projects/demo"
        (project / ".pg").mkdir(parents=True)
        env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "WINDIR") if k in os.environ}
        env.update(PARAGMA_HOME=temp, HOME=temp, PARAGMA_NO_SYNC="1", NO_PROXY="127.0.0.1", PARAGMA_TEND_INLINE="1", PARAGMA_LOOK="off",
                   PARAGMA_DECIDE_URL=f"http://127.0.0.1:{server.server_port}/decisions")

        def run(*args, key=False):
            return subprocess.run([pg, *args], cwd=temp, env=env, capture_output=True,
                                  input=b"synthetic-local-test-key\n" if key else b"", check=True, timeout=10)

        server.calls = []
        server.fail_once = mode == "outage"
        # Exclude discovery from both versions' per-task cost.
        model = ["--model", "test-worker"] if b"--model" in run("setup", "--help").stdout else []
        cap = ["--token-cap", "17"] if mode == "cap" else []
        run("setup", "--autonomy-key", "-", "--autonomy", "on", "--allow", "writes", "--orchestration", "on",
            "--job-off", "tidy,scan", *model, *cap, key=True)
        if server.calls != ["setup"]:
            raise ValueError(f"{pg}: failed setup: {server.calls}")
        clock = time.perf_counter()
        run("-p", "demo", "write", "Collect nightly metrics")
        with closing(sqlite3.connect(project / ".pg/state.db")) as db:
            if mode == "outage":
                run("-p", "demo", "tend")
                # Advance past the cooldown in the disposable database only.
                db.execute("DELETE FROM meta WHERE key='decide:pause'")
                db.commit()
                run("-p", "demo", "tend")
                run("-p", "demo", "tend")
            ms = (time.perf_counter() - clock) * 1000

            def query(sql):
                return db.execute(sql).fetchone()[0]

            result = (query("SELECT status FROM decide_ledger WHERE job='sort'"),
                      query("SELECT COUNT(*) FROM events WHERE action='auto'"),
                      server.calls.count("worker"), server.calls.count("review"),
                      query("SELECT value FROM meta WHERE key LIKE 'decide:tokens:%'"))
            return ms, result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("programs", nargs="+", type=Path)
    parser.add_argument("-n", type=int, default=7)
    args = parser.parse_args()
    if args.n < 1:
        parser.error("expected -n >= 1")
    with HTTPServer(("127.0.0.1", 0), Fake) as api:
        threading.Thread(target=api.serve_forever, daemon=True).start()
        print("mode, binary, p50/p95 ms, (verdict, auto events, worker calls, reviewer calls, reported tokens)")
        for case in ["normal", "outage", "cap"]:
            samples = {p: [] for p in args.programs}
            for i in range(args.n):
                for binary in args.programs[::(-1 if i % 2 else 1)]:
                    samples[binary].append(trial(binary.resolve(), api, case))
            for path, rows in samples.items():
                times = sorted(ms for ms, _ in rows)
                mid, high = [times[math.ceil(q * len(times)) - 1] for q in (0.5, 0.95)]
                print(case, path, f"{mid:.2f}/{high:.2f}", set(outcome for _, outcome in rows), flush=True)
        api.shutdown()
