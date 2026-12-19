#!/usr/bin/env python3
"""Measure already-seeded local MCP catch-up and unchanged sync on Linux/macOS."""

import argparse
import contextlib
import json
import math
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from remote_delivery import Host, PROJECT_READER, ReplicaRelay, node, private, tool


def measured(binary, env, cwd, *args, timeout=240):
    """Collect this specific pg process's wall, CPU and peak RSS."""
    with tempfile.TemporaryFile() as output:
        start = time.monotonic()
        process = subprocess.Popen([str(binary), *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=output)
        while True:
            pid, status, usage = os.wait4(process.pid, os.WNOHANG)
            if pid:
                process.returncode = os.waitstatus_to_exitcode(status)
                break
            if time.monotonic() - start > timeout:
                process.kill()
                process.wait()
                raise RuntimeError(f"Timed out waiting for pg {args[0]}")
            time.sleep(0.002)
        wall = time.monotonic() - start
        output.seek(0)
        text = output.read().decode("utf-8", errors="replace")
        if process.returncode:
            raise RuntimeError(f"pg {args[0]} exited {process.returncode}: {text}")
        rss = usage.ru_maxrss // 1024 if platform.system() == "Darwin" else usage.ru_maxrss
        return {"ms": wall * 1000, "cpu_ms": (usage.ru_utime + usage.ru_stime) * 1000, "peak_rss_kib": rss}, text


def fixture(project, notes, errors):
    for idx in range(notes):
        path = project / "notes" / f"sector-{idx % 10}" / f"log-{idx}.md"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"# Harbor log {idx}\n\nBlue basin sector {idx % 10} readings and spring inspection.\n",
                        encoding="utf-8")
    for idx in range(errors):
        path = project / "errors" / f"clip-{idx}.md"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"---\nid: e{idx + 1}\ntype: error\nstatus: resolved\n---\n"
                        f"# Pump {idx} misread\n\nIsolated spring valve inspection and corrections.\n",
                        encoding="utf-8")


def sample(binary, notes, errors, edits):
    with tempfile.TemporaryDirectory(prefix="paragma-remote-catchup-") as base, contextlib.ExitStack() as stack:
        root = Path(base).resolve(strict=True)
        store = root / "store"
        store.mkdir(mode=0o700)
        key = root / "synthetic-device"
        private(key, PROJECT_READER)
        run, env, cwd = node(binary, root / "device")
        env["PARAGMA_NO_SYNC"] = "1"  # isolate the explicit benchmark cycles
        host = Host(binary, root, store, env)
        stack.callback(host.end)
        host.start(announce=False)
        relay = ReplicaRelay(host, PROJECT_READER)
        stack.callback(relay.stop)
        run("sync", "remote", "connect", relay.url, "--device-token-file", str(key),
            "--local-project", "atlas", "--fixture")
        project = Path(env["PARAGMA_HOME"]) / "projects" / "atlas"
        fixture(project, notes, errors)
        warmup = ("find", "blue basin inspection") if notes else ("open", "atlas")
        warm, _ = measured(binary, env, cwd, *warmup)
        unchanged_start = len(relay.events)
        idle, _ = measured(binary, env, cwd, "sync", "remote", "now")
        unchanged_network = relay.body_bytes(unchanged_start)
        for i in range(edits):
            body = f"Confirmed the harbor's specific tidal gauge {i} at the tide bench."
            result = tool(host.port, "pg_write",
                          {"path": f"notes/sector-0/arrival-{i}.md", "operation": f"fixture-arrival-number-{i:04}",
                           "expected_revision": 0, "markdown": body})
            assert result["status"] == "written", result
        changed_start = len(relay.events)
        elapsed, _ = measured(binary, env, cwd, "sync", "remote", "now")
        changed_network = relay.body_bytes(changed_start)
        for i in range(edits):
            local = project / "notes" / "sector-0" / f"arrival-{i}.md"
            assert f"tidal gauge {i} at the tide bench" in local.read_text(encoding="utf-8")
        verified, read = measured(binary, env, cwd, "read", f"notes/sector-0/arrival-{edits - 1}")
        assert f"tidal gauge {edits - 1} at the tide bench" in read
        return {"initial_index": warm, "unchanged_cycle": idle, "changed_cycle": elapsed,
                "open_index_and_read": verified, "unchanged_replica_http": unchanged_network,
                "changed_replica_http": changed_network}


def compare(args):
    binaries = [args.baseline.resolve(strict=True), args.candidate.resolve(strict=True)]
    samples = [[], []]
    for i in range(args.rounds):
        for which in [(0, 1), (1, 0)][i % 2]:
            samples[which].append(sample(binaries[which], args.notes, args.errors, args.edits))
    results = {"fixture_notes": args.notes, "fixture_errors": args.errors, "received_notes": args.edits,
               "network_measurement": "actual replica request count and JSON body bytes at loopback HTTP receiver;"
                                      " excludes headers, TCP and TLS; not hosted traffic"}
    for label, observed in zip(("baseline", "candidate"), samples):
        summary = {}
        for measure in ("initial_index", "unchanged_cycle", "changed_cycle", "open_index_and_read"):
            row = {}
            for metric in ("ms", "cpu_ms", "peak_rss_kib"):
                values = sorted(s[measure][metric] for s in observed)
                row[metric] = {"p50": values[math.ceil(0.50 * len(values)) - 1],
                               "p95": values[math.ceil(0.95 * len(values)) - 1]}
            summary[measure] = row
        results[label] = {"summary": summary, "samples": observed}
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--notes", type=int, default=100)
    parser.add_argument("--errors", type=int, default=20)
    parser.add_argument("--edits", type=int, default=24)
    parser.add_argument("--rounds", type=int, default=5)
    args = parser.parse_args()
    if not (0 <= args.notes <= 5000 and 0 <= args.errors <= 1000 and 1 <= args.edits <= 192 and 1 <= args.rounds <= 20):
        parser.error("expected 0–5000 notes, 0–1000 errors, 1–192 edits and 1–20 rounds")
    print(json.dumps(compare(args), indent=2))
