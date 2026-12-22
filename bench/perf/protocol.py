"""Compare the public MCP surface over stdio, without a client or real memory.

    python -I bench/perf/protocol.py /path/to/base/pg target/release/pg
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


# Fields taken out on purpose; any other removal is a mistake.
REMOVED = {
    "order",  # 1.1.0: dependent commands go in one pg batch
    "answers",  # 1.1.0: one answer each, also together in a pg batch
}


def schema(binary, protocol):
    payload = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": protocol, "capabilities": {}, "clientInfo": {"name": "fixture", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        {"jsonrpc": "2.0", "id": 3, "method": "ping", "params": {}},
    ]
    text = "".join(json.dumps(message) + "\n" for message in payload)
    with tempfile.TemporaryDirectory() as tmp:
        env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "WINDIR") if k in os.environ}
        env.update(HOME=tmp, PARAGMA_HOME=str(Path(tmp) / "home"), PARAGMA_LOOK="off",
                   PARAGMA_AUTONOMY="off", PARAGMA_NO_SYNC="1")
        raw = subprocess.run([binary.resolve(), "mcp"], input=text, env=env, cwd=tmp, capture_output=True,
                             text=True, encoding="utf-8", timeout=10, check=True)
        replies = {r["id"]: r["result"] for r in map(json.loads, raw.stdout.splitlines())}
        if replies[1]["protocolVersion"] != protocol or 3 not in replies:
            raise ValueError(f"{binary}: negotiation or ping failed for {protocol}")
        return {t["name"]: t["inputSchema"] for t in replies[2]["tools"]}


def check(base, candidate):
    if not base or set(base) != set(candidate):
        raise ValueError(f"unexpected tools: {set(base) ^ set(candidate)}")
    additions = []
    for name, spec in base.items():
        current = candidate[name]
        if spec.get("required") != current.get("required"):
            raise ValueError(f"{name}: changed required fields")
        for key, old in spec["properties"].items():
            if key in REMOVED and key not in current["properties"]:
                continue
            if current["properties"].get(key) != old:
                raise ValueError(f"{name}.{key}: removed or changed")
        additions.extend(name + "." + p for p in current["properties"].keys() - spec["properties"].keys())
    return sorted(additions)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("candidates", nargs="+", type=Path)
    args = parser.parse_args()
    for version in ("2025-11-25", "2024-11-05"):
        reference = schema(args.base, version)
        for path in args.candidates:
            extras = check(reference, schema(path, version))
            print(version, path, len(reference), "tools; new optional fields:", extras)
