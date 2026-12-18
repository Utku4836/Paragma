#!/usr/bin/env python3
"""Real Linux/macOS terminal delivery in two synthetic profiles.

Two loopback listeners share one disposable provider. Stopping only the B
listener keeps A online while B's terminal remains open. No external provider,
installed account, real workspace, secret, or manual sync command is used.
"""

import argparse
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import socket
import struct
import subprocess
import tempfile
import termios
import time
import urllib.error
import urllib.request
import unicodedata

FAKE_BEARER = "fixture-remote-delivery-490bc90f26fa"
COMMANDS = re.compile(r"\x1b\[([0-?]*)([ -/]*)([@-~])|\x1b\][^\a]*(?:\a|\x1b\\)|([\r\n])|([^\x00-\x1f\x7f]+)")
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def until(question, read, seconds=55):
    start = time.monotonic()
    while time.monotonic() - start < seconds:
        if read():
            elapsed = time.monotonic() - start
            print(f"{question}: {elapsed:.2f}s", flush=True)
            return elapsed
        time.sleep(0.15)
    raise AssertionError(question + " timed out")


def private(path, value):
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w", encoding="utf-8") as handle:
        handle.write(value)


def request(port, url, body, *, bearer=FAKE_BEARER, mcp=False):
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    if bearer:
        headers["Authorization"] = "Bearer " + bearer
    if mcp:
        headers["Mcp-Protocol-Version"] = "2025-11-25"
    req = urllib.request.Request(f"http://127.0.0.1:{port}/{url}", json.dumps(body).encode(), headers)
    with HTTP.open(req, timeout=2) as resp:
        return json.load(resp)


def node(binary, root):
    root.mkdir()
    home = root / "home"
    tmp = root / "tmp"
    wc = root / "checkout"
    for d in (home, tmp, wc):
        d.mkdir()
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "TMPDIR": str(tmp), "TERM": "xterm-256color",
           "LANG": "C.UTF-8", "PARAGMA_HOME": str(root / 'memory'), "PARAGMA_AUTONOMY": "off",
           "PARAGMA_LOOK": "off", "PARAGMA_NO_USAGE": "1", "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": str(home / "git-config"), "XDG_CONFIG_HOME": str(home)}
    for args in (("git", "init", "-q"), ("git", "remote", "add", "origin", "https://github.com/example/Atlas.git")):
        subprocess.run(args, env=env, cwd=wc, check=True, capture_output=True, timeout=5)

    def run(*args):
        result = subprocess.run([str(binary), *args], env=env, cwd=wc, capture_output=True, text=True, timeout=18)
        if result.returncode:
            raise AssertionError(f"{args}: {result.stderr}")
        return result.stdout

    run("open", "atlas", "--goal", "Harbor continuity", "--step", "Review the quay")
    return run, env, wc


def grant():
    return {"client_id": "fixture", "subject": "sample-account", "github_owner_id": 7, "expires_at": 4102444800,
            "device_sha256": hashlib.sha256(FAKE_BEARER.encode()).hexdigest(),
            "project_source_id": 41, "project_source_repository": "example/Atlas", "user_context": True,
            "project": {"read": True, "write": True, "replicate": True, "publish_brief": True, "candidates": [
                {"id": 42, "alias": "Atlas", "repository": "example/Atlas-memory", "owner": 7, "source": 41}]},
            "user": {"read": True, "write": True, "replicate": True, "candidates": [
                {"id": 43, "alias": "Owner", "repository": "example/Owner-vault", "owner": 7, "source": None}]}}


class Host:
    def __init__(self, binary, base, store, env):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.binary, self.env = binary, env
        self.config = base / f"service-{self.port}.json"
        self.log = base / f"service-{self.port}.log"
        private(self.config, json.dumps({"listen": f"127.0.0.1:{self.port}", "resource": self.url,
                                        "fixture": True, "storage": str(store), "clients": [grant()]}))
        self.child = None

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}/mcp"

    def start(self):
        with self.log.open("ab") as f:
            self.child = subprocess.Popen([str(self.binary), "mcp", "--remote-config", str(self.config)],
                                          env=self.env, stdin=subprocess.DEVNULL, stdout=f, stderr=f)
        def ready():
            if self.child.poll() is not None:
                raise AssertionError(self.log.read_text())
            try:
                result = request(self.port, "mcp", {"jsonrpc": "2.0", "id": 1, "method": "ping"}, mcp=True)
                return "result" in result
            except (OSError, urllib.error.URLError):
                return False
        until("isolated listener ready", ready, 5)

    def end(self):
        if self.child:
            self.child.terminate()
            self.child.wait(timeout=8)
            self.child = None


class Terminal:
    def __init__(self, binary, env, wc):
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 41, 136, 0, 0))
        self.child = subprocess.Popen([str(binary)], cwd=wc, env=env, stdin=slave, stdout=slave, stderr=slave)
        os.close(slave)
        os.set_blocking(self.master, False)
        self.trace = bytearray()
        self.cursor_replies = 0

    def key(self, char):
        os.write(self.master, char.encode())

    def includes(self, needle):
        while True:
            try:
                self.trace.extend(os.read(self.master, 32768))
                pending = self.trace.count(b"\x1b[6n")
                while self.cursor_replies < pending:
                    # Crossterm asks the terminal for its cursor before the
                    # first draw. A bare PTY needs this ordinary DSR response.
                    os.write(self.master, b"\x1b[1;1R")
                    self.cursor_replies += 1
            except BlockingIOError:
                break
            except OSError as error:
                raise AssertionError(f"terminal stopped: {self.child.poll()}\n{self.trace[-800:]!r}") from error
        return needle.lower() in self.screen().lower()

    def screen(self):
        # Ratatui updates only ranges that changed. Reading raw output for
        # a whole string would miss a view that repainted only part of a row.
        height, width = 41, 136
        cells = [[" "] * width for _ in range(height)]
        row = col = 0
        source = self.trace.decode("utf-8", errors="ignore")
        for token in COMMANDS.finditer(source):
            params, _, op, newline, text = token.groups()
            if op and params and not params.startswith(("?", ">", "<", "=")):
                try:
                    numbers = [int(x or "1") for x in params.split(";")]
                except ValueError:
                    continue
            else:
                numbers = []
            n = numbers[0] if numbers else 1
            if op in ("H", "f"):
                row = max(0, min(height - 1, n - 1))
                col = max(0, min(width - 1, (numbers[1] if len(numbers) > 1 else 1) - 1))
            elif op == "G":
                col = max(0, min(width - 1, n - 1))
            elif op == "d":
                row = max(0, min(height - 1, n - 1))
            elif op == "A":
                row = max(0, row - n)
            elif op == "B":
                row = min(height - 1, row + n)
            elif op == "C":
                col = min(width - 1, col + n)
            elif op == "D":
                col = max(0, col - n)
            elif op == "J" and n in (2, 3):
                cells = [[" "] * width for _ in range(height)]
            elif op == "K":
                if not numbers or n == 0:
                    cells[row][col:] = [" "] * (width - col)
                elif n == 1:
                    cells[row][:col + 1] = [" "] * (col + 1)
                elif n == 2:
                    cells[row] = [" "] * width
            elif newline == "\r":
                col = 0
            elif newline == "\n":
                row = min(height - 1, row + 1)
            elif text:
                for char in text:
                    if unicodedata.combining(char):
                        continue
                    cells[row][col] = char
                    col = min(width - 1, col + (2 if unicodedata.east_asian_width(char) in ("W", "F") else 1))
        return "\n".join("".join(line).rstrip() for line in cells)

    def end(self):
        if self.child.poll() is None:
            self.child.terminate()
            self.child.wait(timeout=8)
        os.close(self.master)


def main(binary):
    with tempfile.TemporaryDirectory(prefix="paragma-remote-delivery-") as folder, contextlib.ExitStack() as stack:
        base = Path(folder).resolve(strict=True)
        store = base / "provider"
        store.mkdir(mode=0o700)
        key = base / "temporary-device-token"
        private(key, FAKE_BEARER)
        a_run, a_env, a_checkout = node(binary, base / "a")
        b_run, b_env, b_checkout = node(binary, base / "b")
        # Same canonical starting project note, not two parallel independent plans.
        pa = Path(a_env["PARAGMA_HOME"]) / "projects/atlas"
        pb = Path(b_env["PARAGMA_HOME"]) / "projects/atlas"
        (pb / "project.md").write_bytes((pa / "project.md").read_bytes())
        a_host = Host(binary, base, store, a_env)
        b_host = Host(binary, base, store, b_env)
        for host in (a_host, b_host):
            stack.callback(host.end)
            host.start()
        for run, host in ((a_run, a_host), (b_run, b_host)):
            run("sync", "remote", "connect", host.url, "--device-token-file", str(key), "--local-project", "atlas", "--user", "--fixture")
        a = Terminal(binary, a_env, a_checkout)
        b = Terminal(binary, b_env, b_checkout)
        for term in (a, b):
            stack.callback(term.end)
            until("already-open real terminal", lambda: term.includes("Projects"), 8)
            term.key("3")
        a_run("write", "westmarker", "Record the position of the west marker.")
        until("A → open B: project note visible", lambda: b.includes("westmarker") and (pb / "westmarker.md").is_file())
        b_run("write", "eastmarker", "Record the position of the east marker.")
        until("B → open A: project note visible", lambda: a.includes("eastmarker") and (pa / "eastmarker.md").is_file())
        b_host.end()
        a_run("write", "offlinebuoy", "Prepare the offline buoy record.")
        a_run("write", "--user", "--source", "Synthetic owner request", "Prefer a separate offline checklist.")
        until("A uploaded while B was offline", lambda: request(a_host.port, "replica", {"action": "head"})["revision"] >= 4)
        until("A uploaded owner note while B was offline", lambda: request(a_host.port, "replica", {"action": "head", "user": True})["revision"] >= 1)
        assert not (pb / "offlinebuoy.md").exists()
        b_host.start()
        until("B reconnects without reopening: queued project note visible", lambda: b.includes("offlinebuoy") and (pb / "offlinebuoy.md").is_file())
        for term in (a, b):
            term.key("0")
        until("B reconnects without reopening: queued User note visible", lambda: b.includes("separate offline checklist"))
        a_run("write", "--user", "--source", "Synthetic owner request", "Prefer the written dock checklist.")
        until("A → open B: owner-scoped preference visible", lambda: b.includes("written dock checklist"))
        b_run("write", "--user", "--source", "Synthetic owner request", "Prefer short morning reports.")
        until("B → open A: owner-scoped preference visible", lambda: a.includes("short morning reports"))
        reply = request(a_host.port, "mcp", {"jsonrpc": "2.0", "id": 99, "method": "tools/call",
            "params": {"name": "pg_write", "arguments": {"path": "remoteflag.md", "operation": "fixture-remote-flag-001",
                                                       "expected_revision": 0, "markdown": "Keep flags by the berth."}}}, mcp=True)
        assert reply["result"]["structuredContent"]["status"] == "written", reply
        flag_revision = reply["result"]["structuredContent"]["revision"]
        b.key("3")
        until("remote MCP → open B: project note visible", lambda: b.includes("remoteflag") and (pb / "remoteflag.md").is_file())
        b.key("0")
        at = int(time.time())
        preference = {"id": 4, "text": "Prefer the visible remote owner checklist.", "category": "General", "tags": [],
                      "origin": "stated", "source": "Synthetic owner request", "reason": None, "example": None, "created": at, "updated": at}
        payload = "<!-- paragma:remote-user 1 -->\n" + json.dumps(preference, separators=(",", ":"))
        reply = request(a_host.port, "mcp", {"jsonrpc": "2.0", "id": 100, "method":"tools/call",
            "params": {"name": "pg_user_write", "arguments":{"path":"notes/p4.md","operation":"fixture-owner-remote-004","expected_revision":0,"markdown":payload}}}, mcp=True)
        assert reply["result"]["structuredContent"]["status"] == "written", reply
        until("remote MCP → open B: owner-scoped preference visible", lambda:b.includes("visible remote owner checklist"))
        assert not (pb / "notes/p1.md").exists()
        assert not (pb / "notes/p4.md").exists()
        # A second ordinary filename can share this portable identity on
        # case-sensitive volumes. Use a width variant on insensitive ones.
        alias = pb / "Remoteflag.md"
        if alias.exists():
            alias = pb / "Ｒemoteflag.md"
        assert not alias.exists()
        alias.write_text("Separate local flag notes.", encoding="utf-8")
        next_flag = "Keep the current flags by the eastern berth."
        reply = request(a_host.port, "mcp", {"jsonrpc": "2.0", "id": 101, "method": "tools/call",
            "params": {"name":"pg_write","arguments":{"path":"remoteflag.md","operation":"fixture-remote-flag-002",
                       "expected_revision":flag_revision,"markdown":next_flag}}}, mcp=True)
        saved = reply["result"]["structuredContent"]
        assert saved["status"] == "written", reply

        def parked_flag():
            path = Path(b_env["PARAGMA_HOME"]) / "git/remote/journal.json"
            return json.loads(path.read_text(encoding="utf-8"))["project"].get("pending_paths", {}).get("remoteflag.md")

        b.key("3")
        until("Already-open B parks the ambiguous flag revision",
              lambda: b.includes("remoteflag") and (parked_flag() or {}).get("revision") == saved["revision"])
        assert (pb / "remoteflag.md").read_text(encoding="utf-8") == "Keep flags by the berth."
        backup = base / "preserved-local-flag.md"
        alias.rename(backup)
        until("Already-open B catches up after the local duplicate is renamed",
              lambda: b.includes("remoteflag") and (pb / "remoteflag.md").read_text(encoding="utf-8") == next_flag
                      and parked_flag() is None, 75)
        assert backup.read_text(encoding="utf-8") == "Separate local flag notes."
        print("No explicit sync or terminal reopen used; project/User profile boundaries retained.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pg", type=Path)
    main(parser.parse_args().pg.resolve(strict=True))
