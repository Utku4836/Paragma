#!/usr/bin/env python3
"""Check local remote MCP with two real Linux/macOS Paragma terminals.

Two loopback listeners share one disposable provider. Stopping only the B
listener keeps A online while B's terminal remains open. No external provider,
installed account, real workspace, real credential, or manual sync is used.
This checks the local protocol and replica flow, not hosted browser OAuth.
"""

import argparse
import contextlib
import fcntl
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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
import threading
import time
import urllib.error
import urllib.request
import unicodedata

FAKE_BEARER = "fixture-remote-delivery-490bc90f26fa"
SECOND_BEARER = "fixture-second-device-653242c679"
PROJECT_READER = "fixture-read-only-project-85d42cb4e2"
CURRENT = "2026-07-28"
COMMANDS = re.compile(r"\x1b\[([0-?]*)([ -/]*)([@-~])|\x1b\][^\a]*(?:\a|\x1b\\)|([\r\n])|([^\x00-\x1f\x7f]+)")
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def until(question, read, seconds=55, *, announce=True):
    start = time.monotonic()
    while time.monotonic() - start < seconds:
        if read():
            elapsed = time.monotonic() - start
            if announce:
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
    if mcp == CURRENT:
        params = dict(body.get("params", {}))
        params["_meta"] = {"io.modelcontextprotocol/protocolVersion": CURRENT,
                           "io.modelcontextprotocol/clientInfo": {"name": "Local Paragma fixture", "version": "1"},
                           "io.modelcontextprotocol/clientCapabilities": {}}
        body = dict(body, params=params)
        headers.update({"Mcp-Protocol-Version": CURRENT, "Mcp-Method": body["method"]})
        if body["method"] == "tools/call":
            headers["Mcp-Name"] = params["name"]
    elif mcp:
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
        result = subprocess.run([str(binary), *args], env=env, cwd=wc, capture_output=True, text=True, timeout=60)
        if result.returncode:
            raise AssertionError(f"{args}: {result.stderr}")
        return result.stdout

    run("open", "atlas", "--goal", "Harbor continuity", "--step", "Review the quay")
    return run, env, wc


def grant(role="owner"):
    token = {"owner": FAKE_BEARER, "second": SECOND_BEARER, "reader": PROJECT_READER}[role]
    reader = role == "reader"
    return {"client_id": f"fixture-{role}", "subject": "sample-account",
            "github_owner_id": 7, "expires_at": 4102444800,
            "device_sha256": hashlib.sha256(token.encode()).hexdigest(),
            "project_source_id": 41, "project_source_repository": "example/Atlas", "user_context": not reader,
            "project": {"read": True, "write": not reader, "replicate": True, "publish_brief": role == "owner",
                        "candidates": [
                {"id": 42, "alias": "Atlas", "repository": "example/Atlas-memory", "owner": 7, "source": 41}]},
            "user": None if reader else {"read": True, "write": True, "replicate": True, "candidates": [
                {"id": 43, "alias": "Owner", "repository": "example/Owner-vault", "owner": 7, "source": None}]}}


def rpc(port, method, params=None, bearer=FAKE_BEARER):
    return request(port, "mcp", {"jsonrpc": "2.0", "id": 9, "method": method, "params": params or {}},
                   bearer=bearer, mcp=CURRENT)


def tool(port, name, args, bearer=FAKE_BEARER):
    result = rpc(port, "tools/call", {"name": name, "arguments": args}, bearer)["result"]
    assert not result.get("isError", False), result
    return result["structuredContent"]


class Host:
    def __init__(self, binary, base, store, env):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.binary, self.env = binary, env
        self.config = base / f"service-{self.port}.json"
        self.log = base / f"service-{self.port}.log"
        self.store = store
        self.configure()
        self.child = None

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}/mcp"

    def configure(self, reader=True):
        grants = [grant(), grant("second")]
        if reader:
            grants.append(grant("reader"))
        replacement = self.config.with_suffix(".new")
        private(replacement, json.dumps({"listen": f"127.0.0.1:{self.port}", "resource": self.url,
                                         "fixture": True, "storage": str(self.store), "clients": grants}))
        replacement.replace(self.config)

    def start(self, *, announce=True):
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
        until("isolated listener ready", ready, 5, announce=announce)

    def end(self):
        if self.child:
            terminate(self.child)
            self.child = None


class Terminal:
    def __init__(self, binary, env, wc):
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 41, 136, 0, 0))
        try:
            self.child = subprocess.Popen([str(binary)], cwd=wc, env=env, stdin=slave, stdout=slave, stderr=slave)
        except OSError:
            os.close(self.master)
            raise
        finally:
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
        try:
            terminate(self.child)
        finally:
            os.close(self.master)


def terminate(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=8)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)


def drain_device(env):
    directory = Path(env["PARAGMA_HOME"]) / "git/remote"
    # Prevent a detached child already queued at TUI exit from starting
    # a new transfer. Wait only on this disposable profile's worker lock.
    (directory / "link.json").unlink(missing_ok=True)
    lock = directory / "lock"
    if not lock.is_file():
        return
    with lock.open("rb+") as work:
        def released():
            try:
                fcntl.flock(work, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
            return True
        until("disposable replica worker stopped", released, 16)


class ReplicaRelay:
    """Test-owned loopback relay that records body bytes and can return one 429."""

    def __init__(self, host, token):
        self.events = []
        self.defer_project_action = None
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass  # Never output caller headers, credentials or task data.

            def do_POST(self):
                if self.path != "/replica" or self.headers.get("Authorization") != "Bearer " + token:
                    self.send_error(401)
                    return
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= 300 * 1024:
                    self.send_error(400)
                    return
                body = self.rfile.read(length)
                parsed = json.loads(body)
                user, action = parsed.get("user") is True, parsed.get("action")
                retry = None
                if not user and action == outer.defer_project_action:
                    outer.defer_project_action = None
                    code, answer, retry = 429, b'{"status":"unavailable"}', "8"
                else:
                    upstream = urllib.request.Request(
                        f"http://127.0.0.1:{host.port}/replica", body,
                        {"Authorization": "Bearer " + token, "Content-Type": "application/json"},
                    )
                    try:
                        with HTTP.open(upstream, timeout=10) as response:
                            code, answer = response.status, response.read()
                    except urllib.error.HTTPError as error:
                        code, answer, retry = error.code, error.read(), error.headers.get("Retry-After")
                    except OSError:
                        code, answer = 503, b'{"status":"unavailable"}'
                outer.events.append((user, action, code, length, len(answer)))
                self.send_response(code)
                if retry:
                    self.send_header("Retry-After", retry)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(answer)))
                self.end_headers()
                self.wfile.write(answer)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}/mcp"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def body_bytes(self, after):
        events = self.events[after:]
        return {"requests": len(events), "sent_json_bytes": sum(e[3] for e in events),
                "received_json_bytes": sum(e[4] for e in events)}


def main(binary):
    with tempfile.TemporaryDirectory(prefix="paragma-remote-delivery-") as folder, contextlib.ExitStack() as stack:
        base = Path(folder).resolve(strict=True)
        store = base / "provider"
        store.mkdir(mode=0o700)
        key = base / "temporary-device-token"
        private(key, FAKE_BEARER)
        second_key = base / "temporary-second-device-token"
        private(second_key, SECOND_BEARER)
        a_run, a_env, a_checkout = node(binary, base / "a")
        b_run, b_env, b_checkout = node(binary, base / "b")
        stack.callback(drain_device, a_env)
        stack.callback(drain_device, b_env)
        # Same canonical starting project note, not two parallel independent plans.
        pa = Path(a_env["PARAGMA_HOME"]) / "projects/atlas"
        pb = Path(b_env["PARAGMA_HOME"]) / "projects/atlas"
        (pb / "project.md").write_bytes((pa / "project.md").read_bytes())
        a_host = Host(binary, base, store, a_env)
        b_host = Host(binary, base, store, b_env)
        for host in (a_host, b_host):
            stack.callback(host.end)
            host.start()
        reader_tools = rpc(a_host.port, "tools/list", bearer=PROJECT_READER)["result"]["tools"]
        reader_names = {entry["name"] for entry in reader_tools}
        assert {"pg_open", "pg_read", "pg_find"} <= reader_names, reader_names
        assert not ({"pg_write", "pg_user_read", "pg_user_write", "pg_user_find"} & reader_names), reader_names
        a_host.configure(reader=False)
        try:
            rpc(a_host.port, "tools/list", bearer=PROJECT_READER)
        except urllib.error.HTTPError as err:
            assert err.code == 401, err.code
        else:
            raise AssertionError("removed reader grant was still accepted")
        print("Project reader: no writes or User tools; removal effective without restart.", flush=True)
        for run, host, device_key in ((a_run, a_host, key), (b_run, b_host, second_key)):
            run("sync", "remote", "connect", host.url, "--device-token-file", str(device_key),
                "--local-project", "atlas", "--user", "--fixture")
        a = Terminal(binary, a_env, a_checkout)
        stack.callback(a.end)
        b = Terminal(binary, b_env, b_checkout)
        stack.callback(b.end)
        for term in (a, b):
            until("already-open real terminal", lambda: term.includes("Projects"), 8)
            term.key("3")
        a_run("write", "westmarker", "Record the position of the west marker.")
        until("A → open B: project note visible", lambda: b.includes("westmarker") and (pb / "westmarker.md").is_file())
        assert "Record the position of the west marker" in b_run("read", "westmarker")
        b_run("write", "eastmarker", "Record the position of the east marker.")
        until("B → open A: project note visible", lambda: a.includes("eastmarker") and (pa / "eastmarker.md").is_file())
        b_host.end()
        b_run("write", "westmarker", "Save the west marker's local inspection.")
        a_run("write", "offlinebuoy", "Prepare the offline buoy record.")
        a_run("write", "--user", "--source", "Synthetic owner request", "Prefer a separate offline checklist.")
        until("A uploaded while B was offline", lambda: request(a_host.port, "replica", {"action": "head"})["revision"] >= 4)
        until("A uploaded owner note while B was offline", lambda: request(a_host.port, "replica", {"action": "head", "user": True})["revision"] >= 1)
        assert not (pb / "offlinebuoy.md").exists()
        until("B reports offline", lambda: "Provider unavailable" in b_run("sync", "remote"))
        assert "local inspection" in b_run("read", "westmarker")
        old_marker = tool(a_host.port, "pg_read", {"path": "westmarker.md"})["note"]
        remote_marker = "Keep the west marker's separately recorded inspection."
        marker_args = {"path": "westmarker.md", "operation": "fixture-westmarker-retry",
                       "expected_revision": old_marker["revision"], "markdown": remote_marker}
        first = tool(a_host.port, "pg_write", marker_args)
        retry = tool(a_host.port, "pg_write", marker_args)
        assert first["status"] == retry["status"] == "written"
        assert first["revision"] == retry["revision"], (first, retry)
        b_host.start()
        until("B reconnects without reopening: queued project note visible", lambda: b.includes("offlinebuoy") and (pb / "offlinebuoy.md").is_file())
        for term in (a, b):
            term.key("0")
        until("B reconnects without reopening: queued User note visible", lambda: b.includes("separate offline checklist"))
        conflicts = Path(b_env["PARAGMA_HOME"]) / "git/remote/conflicts/project"
        until("B reports the preserved conflict after reconnect",
              lambda: "1 conflicts retained" in b_run("sync", "remote"))
        parked = [json.loads(p.read_text(encoding="utf-8")) for p in conflicts.glob("*.json")]
        assert len(parked) == 1 and parked[0]["revision"] == first["revision"]
        assert parked[0]["markdown"] == remote_marker
        assert "local inspection" in b_run("read", "westmarker")
        assert tool(a_host.port, "pg_read", {"path": "westmarker.md"})["note"]["markdown"] == remote_marker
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
        assert sum(json.loads(p.read_text(encoding="utf-8"))["path"] == "westmarker.md"
                   for p in conflicts.glob("*.json")) == 1
        assert "visible remote owner checklist" not in b_run("find", "visible remote owner checklist")
        assert "visible remote owner checklist" in b_run("find", "--user", "visible remote owner checklist")
        print("No explicit sync or terminal reopen used; project/User profile boundaries retained.")
        print("PASS: local authenticated MCP/replica. Not a hosted OAuth or external-provider check.")


def check_retry_and_partial(binary):
    with tempfile.TemporaryDirectory(prefix="paragma-remote-retry-") as folder, contextlib.ExitStack() as stack:
        base = Path(folder).resolve(strict=True)
        store = base / "provider"
        store.mkdir(mode=0o700)
        key = base / "synthetic-device-token"
        private(key, SECOND_BEARER)
        run, env, checkout = node(binary, base / "device")
        env["PARAGMA_NO_SYNC"] = "1"  # explicit checks of separate process invocations
        host = Host(binary, base, store, env)
        stack.callback(host.end)
        host.start()
        relay = ReplicaRelay(host, SECOND_BEARER)
        stack.callback(relay.stop)
        run("sync", "remote", "connect", relay.url, "--device-token-file", str(key), "--local-project", "atlas",
            "--user", "--fixture")
        home = Path(env["PARAGMA_HOME"])
        project = home / "projects/atlas"
        journal = home / "git/remote/journal.json"
        run("write", "pending-local", "A local draft not yet delivered.")

        def write_note(i):
            return tool(host.port, "pg_write", {"path": f"note-{i:03}.md", "operation": f"fixture-window-{i:04}",
                                              "expected_revision": 0, "markdown": f"Quay inspection record {i}."})

        for i in range(197):
            assert write_note(i)["status"] == "written"
        run("sync", "remote", "now")
        cursor = json.loads(journal.read_text(encoding="utf-8"))["project"]["cursor"]
        assert 0 < cursor < 197 and "Catch-up pending" in run("sync", "remote")
        assert not any(action == "put" and not user for user, action, *_ in relay.events)
        assert tool(host.port, "pg_read", {"path": "pending-local.md"})["note"] is None

        host.end()
        interrupted = subprocess.run([str(binary), "sync", "remote", "now"], env=env, cwd=checkout, timeout=20,
                                     capture_output=True, text=True)
        assert interrupted.returncode != 0
        assert "Provider unavailable" in run("sync", "remote")
        assert json.loads(journal.read_text(encoding="utf-8"))["project"]["cursor"] == cursor
        host.start()
        run("sync", "remote", "now")
        assert len(list(project.glob("note-*.md"))) == 197
        assert tool(host.port, "pg_read", {"path": "pending-local.md"})["note"] is not None
        run("write", "note-001", "A genuine later edit of a received inspection.")
        run("sync", "remote", "now")
        later_note = tool(host.port, "pg_read", {"path": "note-001.md"})["note"]
        assert "genuine later edit" in later_note["markdown"]
        print("Partial catch-up checkpoint survived a service restart; no upload from the partial view.")

        old = tool(host.port, "pg_read", {"path": "note-000.md"})["note"]
        alias = project / "Note-000.md"
        if alias.exists():
            alias = project / "Ｎote-000.md"
        assert not alias.exists()
        alias.write_text("Preserve this ordinary local alias separately.", encoding="utf-8")
        changed = "A revised quay inspection."
        saved = tool(host.port, "pg_write", {"path": "note-000.md", "operation": "fixture-window-revised",
                                           "expected_revision": old["revision"], "markdown": changed})
        assert saved["status"] == "written"
        run("sync", "remote", "now")
        assert "waiting for a unique local path" in run("sync", "remote")
        alias.rename(base / "kept-local-alias.md")
        run("write", "deferredlocal", "An independent local draft waiting to send.")

        preference = {"id": 1, "text": "Prefer written quay observations.", "category": "General", "tags": [],
                      "origin": "stated", "source": "Synthetic owner request", "reason": None, "example": None,
                      "created": 1, "updated": 1}
        tool(host.port, "pg_user_write", {"path": "notes/p1.md", "operation": "fixture-other-scope-user",
                                        "expected_revision": 0,
                                        "markdown": "<!-- paragma:remote-user 1 -->\n" + json.dumps(preference)})
        before = len(relay.events)
        relay.defer_project_action = "recheck_project"
        run("sync", "remote", "now")
        events = relay.events[before:]
        deferred = next(i for i, (user, action, code, *_) in enumerate(events)
                        if not user and action == "recheck_project" and code == 429)
        assert all(user for user, *_ in events[deferred + 1:]), events
        assert "Project is waiting for the provider's retry interval" in run("sync", "remote")
        assert "Prefer written quay observations" in run("find", "--user", "written quay observations")
        before = len(relay.events)
        run("sync", "remote", "now")
        assert all(user for user, *_ in relay.events[before:])
        assert (project / "note-000.md").read_text(encoding="utf-8") != changed
        assert tool(host.port, "pg_read", {"path": "deferredlocal.md"})["note"] is None
        until("device honors then clears the scoped retry", lambda:
              "Project is waiting for" not in run("sync", "remote"), 15)
        run("sync", "remote", "now")
        assert (project / "note-000.md").read_text(encoding="utf-8") == changed
        assert tool(host.port, "pg_read", {"path": "deferredlocal.md"})["note"] is not None
        assert (base / "kept-local-alias.md").is_file()
        print("Typed Project retry survived process restart without blocking User or resending early.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pg", type=Path)
    parser.add_argument("--delivery-only", action="store_true", help="skip the newer partial/retry checks for an older build")
    opts = parser.parse_args()
    executable = opts.pg.resolve(strict=True)
    main(executable)
    if not opts.delivery_only:
        check_retry_and_partial(executable)
