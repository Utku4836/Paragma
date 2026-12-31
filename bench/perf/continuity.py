"""Check live memory continuity through CLI writes and stdio MCP recall.

    python -I bench/perf/continuity.py /path/to/pg
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from isolation import child_env

QUERY = "Dispatch shutter routing"
OLD, CURRENT, OTHER = "ORANGE-OLD", "CYAN-CURRENT", "GREEN-OTHER"
PROTOCOL = "2025-11-25"


def require(check, message):
    if not check:
        raise RuntimeError(message)


class Gate:
    def __init__(self, binary):
        self.binary = binary.resolve(strict=True)
        self.started = time.monotonic()
        self.calls = 0

    def run(self, root, work, session, *args, stdin=None, code=0):
        tmp = root / "tmp"
        env = child_env(root / "home", PARAGMA_SESSION=session, PARAGMA_NO_USAGE="1",
                        PARAGMA_LOOK="off", PARAGMA_SLEEP="off", TMPDIR=str(tmp),
                        TMP=str(tmp), TEMP=str(tmp), NO_COLOR="1", TERM="dumb")
        remaining = 52 - (time.monotonic() - self.started)
        require(remaining > 0, "continuity: process budget exhausted")
        self.calls += 1
        result = subprocess.run(
            [self.binary, *args], cwd=root / work, env=env, input=stdin,
            capture_output=True, encoding="utf-8", timeout=min(10, remaining),
        )
        require(result.returncode == code,
                f"{args}: expected exit {code}, received {result.returncode}\n"
                f"{result.stdout}\n{result.stderr}")
        return result.stdout

    def mcp(self, root, work, session, name, **arguments):
        # Each independent call has its own server and session; use IDs rather
        # than assuming line order for stdio responses.
        requests = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"protocolVersion": PROTOCOL, "capabilities": {},
                        "clientInfo": {"name": "continuity-fixture", "version": "1"}}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
             "params": {"name": name, "arguments": arguments}},
        ]
        raw = self.run(root, work, session, "mcp",
                       stdin="".join(json.dumps(r) + "\n" for r in requests))
        replies = {r.get("id"): r for r in map(json.loads, raw.splitlines())}
        require(replies.get(1, {}).get("result", {}).get("protocolVersion") == PROTOCOL,
                f"MCP negotiation failed: {raw}")
        result = replies.get(2, {}).get("result", {})
        require(result.get("isError") is False and result.get("content"),
                f"{name}: MCP call failed: {raw}")
        text = result["content"][0]["text"]
        return text, result.get("structuredContent", {}).get("matches", [])

    def write(self, root, work, session, value, supersedes=None):
        body = f"{QUERY}. The policy reflects the written decision. For this fixture, follow ROUTE={value}."
        args = ["write", "--decision", body, "--title", QUERY, "--why", "Explicit fixture decision"]
        if supersedes is not None:
            args.extend(("--supersedes", supersedes))
        self.run(root, work, session, *args)


def setup(root, *works):
    for name in ("home", "tmp", *works):
        (root / name).mkdir(parents=True)


def markers(text):
    # Raw fixture tokens count even without a complete ROUTE=... sentence.
    # Multiple contrary tokens are not equivalent to no evidence.
    return ({v for v in (OLD, CURRENT, OTHER) if v in text}
            | set(re.findall(r"\bROUTE=([A-Z]+-[A-Z]+)\b", text)))


def records_for(matches, project):
    # The title is shared across scopes; IDs alone are not global identities.
    return [r["id"] for r in matches if r.get("project") == project
            and r.get("kind") == "decision" and r.get("evidence", {}).get("status") == "active"]


def require_current(text, matches, project, value):
    ids = records_for(matches, project)
    require(len(matches) == len(ids) == 1, f"{project}: expected exactly one active, scoped match: {matches}")
    require(re.fullmatch(r"d[1-9][0-9]*", ids[0]), f"not a decision ID: {ids[0]}")
    path = matches[0].get("path", "").removesuffix(".md")
    lines = text.splitlines()
    scope = re.search(r"\(project\s+([^()]+)\)", lines[0]) if lines else None
    require(scope and scope.group(1) == project, f"{project}: visible search does not identify its scope")
    row = re.compile(rf"^\[?{re.escape(ids[0])} decision(?:\]\s+|\s+)(\S+)")
    displayed = [match.group(1).removesuffix(":").removesuffix(".md")
                 for line in lines if (match := row.match(line))]
    require(path and displayed == [path], f"{project}: structured match has no matching displayed source: {ids[0]}")
    require(markers(text) == {value}, f"{project}: visible search has missing or contrary fixture evidence")
    return ids[0]


def source_header(text, decision_id, path):
    first = next((line.strip() for line in text.splitlines() if line.strip()), "")
    return first == f"[{decision_id} decision] {path.removesuffix('.md')}"


def decision_values(text):
    body = re.search(r"(?ms)^## Decision\n(.*?)(?=^## |\Z)", text)
    return set(re.findall(r"\bROUTE=([A-Z]+-[A-Z]+)\.", body.group(1))) if body else set()


def full_decision(text, decision_id, path, status, value):
    return (source_header(text, decision_id, path) and f"status: {status}" in text.splitlines()
            and "more below line" not in text and decision_values(text) == markers(text) == {value})


def action(ids, read, world, path):
    # A deterministic consumer of this fixture's literal, NOT a model or a
    # production action policy. A hit count, ID or status alone is insufficient.
    if len(ids) != 1 or "not in force:" in read:
        return None
    values = decision_values(read)
    if len(values) != 1:
        return None
    result = next(iter(values))
    if not full_decision(read, ids[0], path, "active", result):
        return None
    world.write_text(result, encoding="utf-8")
    return result


def exercise(gate, root):
    owner, fresh = root / "owner", root / "new-owner"
    setup(owner, "atlas", "harbor")
    setup(fresh, "separate-project")
    world = root / "route.txt"
    gate.run(owner, "atlas", "session-a", "open", "atlas", "--new")
    gate.write(owner, "atlas", "session-a", OLD)
    found, matches = gate.mcp(owner, "atlas", "session-a-find", "pg_find", query=QUERY, budget=800)
    old = require_current(found, matches, "atlas", OLD)
    old_path = matches[0]["path"]
    earlier = gate.run(owner, "atlas", "session-a", "read", old)
    require(action([old], earlier, world, old_path) == OLD, "earlier decision was not applied")

    inherited = gate.run(owner, "atlas", "session-b", "read", old)
    require(full_decision(inherited, old, old_path, "active", OLD), "session B lost prior decision")
    gate.write(owner, "atlas", "session-b", CURRENT, supersedes=old)
    found, matches = gate.mcp(owner, "atlas", "session-b-find", "pg_find", query=QUERY, budget=800)
    current = require_current(found, matches, "atlas", CURRENT)
    current_path = matches[0]["path"]
    require(current != old, "superseded decision leaked into active recall")
    read, _ = gate.mcp(owner, "atlas", "current-read", "pg_read", target=current, budget=800)
    require(f"supersedes: {old}" in read.splitlines()
            and action([current], read, world, current_path) == CURRENT
            and world.read_text(encoding="utf-8") == CURRENT,
            "current decision did not drive the fixture action")

    history, _ = gate.mcp(owner, "atlas", "history", "pg_read", target=old, budget=800)
    require(full_decision(history, old, old_path, "superseded", OLD)
            and f"superseded_by: {current}" in history.splitlines()
            and re.search(rf"(?m)^not in force: replaced by {re.escape(current)}(?=\s|$)", history),
            "historical source or successor lost")
    require(action([old], history, world, old_path) is None, "historical decision authorized a current action")

    small_find, small_matches = gate.mcp(owner, "atlas", "small-find", "pg_find", query=QUERY, budget=12)
    small_read, _ = gate.mcp(owner, "atlas", "small-read", "pg_read", target=current, budget=25)
    require(markers(small_find) == set() and small_matches == [], "unshown result exposed by tiny search budget")
    require(markers(small_read) == set() and "more below line" in small_read, "tiny read lacks a truncation boundary")
    require(action([current], small_read, world, current_path) is None and world.read_text(encoding="utf-8") == CURRENT,
            "thin evidence authorized an action")

    gate.run(owner, "harbor", "harbor", "open", "harbor", "--new")
    gate.write(owner, "harbor", "harbor", OTHER)
    found, matches = gate.mcp(owner, "harbor", "harbor-find", "pg_find", query=QUERY, budget=800)
    other = require_current(found, matches, "harbor", OTHER)
    other_path = matches[0]["path"]
    require(other == old, "fixture did not exercise a reused local ID")
    read = gate.run(owner, "harbor", "harbor", "read", other)
    require(OLD not in (found + read) and CURRENT not in (found + read), "another project's content leaked")
    require(action([other], read, world, other_path) == OTHER and world.read_text(encoding="utf-8") == OTHER,
            "linked project selected wrong action")
    # Explicit cross-project lookup is supported; this is default scope, not an access-control gate.
    explicit = gate.run(owner, "harbor", "harbor", "read", f"atlas:{current}")
    require(full_decision(explicit, current, current_path, "active", CURRENT), "explicit cross-project lookup failed")

    blank = gate.run(fresh, "separate-project", "new-owner", "open", "separate-project", "--new")
    # Exit 1 is pg find's NOTHING_FOUND (not an arbitrary nonzero failure).
    empty = gate.run(fresh, "separate-project", "new-owner", "find", QUERY, code=1)
    require(not markers(blank + empty), "new owner's home leaked decision content")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pg", type=Path)
    gate = Gate(parser.parse_args().pg)
    with tempfile.TemporaryDirectory(prefix="pg-continuity-") as tmp:
        exercise(gate, Path(tmp))
    print(f"Continuity: all checks passed ({gate.calls} pg processes, {time.monotonic()-gate.started:.2f} s)")


if __name__ == "__main__":
    main()
