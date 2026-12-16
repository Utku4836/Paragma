"""Times pg on the generated memory (bench/perf/gen.py), with fresh processes.

    python -I bench/perf/run.py <pg binary> [--runs 20] [--out result.json]
                                [--work DIR] [--gen DIR] [--only a,b]

Every number is the wall time of one `pg` process in milliseconds; each
operation runs N times (default 20) and is reported as p50, p95 (nearest
rank), min and max. The heavy operations (cold index, doctor, sleep, the
change-detection cases) run min(N, --heavy) times (default 10).

Environment of every run: PARAGMA_HOME is the generated home (never
~/.paragma), PARAGMA_AUTONOMY=off, PARAGMA_NO_SYNC=1, a new PARAGMA_SESSION
per run (find shortens what a conversation was shown), PARAGMA_SLEEP=off for
the commands that would start the sleep job (it is timed on its own as
`sleep`). The background look pg starts after a command (`pg look`) is
left on, as in real use; the next run waits until it is gone.

What is measured, by name in results:
  open-big / open-small       pg open in the code folder (the brief)
  find-<k>-big, find-all-big  ten fixed queries; the same over all of them
  read-note, read-error, read-code, ls, ls-code, steps
  run-pass, run-fail          pg run -- <command>
  write-note, write-rule, write-error, write-decision, finish   each on a fresh copy
  doctor-big, doctor-small, sleep-big                           maintenance
  cold-index-first / -second  first and second command after deleting index.db
  cold-code-first / -second   ... after deleting code.db
  cold-all-first / -second    ... after deleting index.db, code.db and state.db
  detect-*                    the change-detection cost (#184), see README.md
"""
import argparse
import json
import math
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

FIND = {  # fixed queries: name -> text
    "tr1": "ödeme iade süresi",
    "tr2": "gecelik kilit kuyruk",
    "en1": "retry backoff payment",
    "en2": "nightly reconcile ledger",
    "en3": "how long is the cache timeout",
    "err": "payments/refund.go:112: refund mismatch: got 4500 want 4000",
    "err2": "database is locked (5) while writing",
    "code": "Subtotal",
    "code2": "Plain37",
    "none": "zzkq vrwx qqj",
}


def pct(vals, p):
    s = sorted(vals)
    return s[max(0, math.ceil(p / 100 * len(s)) - 1)]


def stats(vals):
    return {"p50": round(pct(vals, 50), 1), "p95": round(pct(vals, 95), 1), "min": round(min(vals), 1),
            "max": round(max(vals), 1), "n": len(vals)}


class Bench:
    def __init__(self, pg, work, runs, heavy, gen_dir):
        self.pg = os.path.abspath(pg)
        self.work = os.path.abspath(work)
        self.runs, self.heavy = runs, min(runs, heavy)
        self.gen_dir = gen_dir
        self.results, self.checks, self.extra = {}, {}, {}
        self.seq = 0

    # ---- running pg
    def env(self, home, **more):
        e = dict(os.environ, PARAGMA_HOME=home, PARAGMA_AUTONOMY="off", PARAGMA_NO_SYNC="1", TZ="UTC",
                 LC_ALL="C.UTF-8")
        for k in ("PARAGMA_PROJECT", "PARAGMA_LOOK", "PARAGMA_SLEEP", "PARAGMA_DECIDE_FAKE"):
            e.pop(k, None)
        e.update(more)
        return e

    def quiet(self):
        """Waits until no background pg of this binary is left (look, sleep, tend)."""
        want = os.path.realpath(self.pg)
        for _ in range(600):
            busy = False
            for d in os.listdir("/proc"):
                if not d.isdigit():
                    continue
                try:
                    if os.path.realpath(f"/proc/{d}/exe") == want:
                        busy = True
                        break
                except OSError:
                    pass
            if not busy:
                return
            time.sleep(0.05)

    def pg_run(self, args, cwd, home=None, **more):
        """One timed pg process: (ms, exit code, stdout)."""
        home = home or self.home
        self.seq += 1
        env = self.env(home, PARAGMA_SESSION=f"bench-{self.seq}", **more)
        t = time.perf_counter()
        p = subprocess.run([self.pg] + args, cwd=cwd, env=env, capture_output=True, text=True,
                           encoding="utf-8", errors="replace")
        ms = (time.perf_counter() - t) * 1000
        self.quiet()
        return ms, p.returncode, p.stdout

    def record(self, name, ms):
        self.results.setdefault(name, []).append(ms)

    def repeat(self, name, n, args, cwd, before=None, home=None, **more):
        """n timed runs of one command; before() runs untimed first."""
        for i in range(n):
            if before:
                before(i)
            ms, code, out = self.pg_run(args, cwd, home, **more)
            if code != (1 if name in ("run-fail", "find-none-big", "find-none-small") else 0):
                raise RuntimeError(f"{name}: unexpected status {code}, not a timing sample")
            self.record(name, ms)
        return code, out

    # ---- setup
    def setup(self):
        import gen
        if self.gen_dir and os.path.exists(os.path.join(self.gen_dir, "manifest.json")):
            self.gen = os.path.abspath(self.gen_dir)
        else:
            self.gen = os.path.join(self.work, "gen")
            print(f"generating the memory in {self.gen}", flush=True)
            gen.Gen(self.gen, self.pg).make()
        self.home = os.path.join(self.gen, "home")
        self.big = os.path.join(self.gen, "code-big")
        self.small = os.path.join(self.gen, "code-small")
        self.manifest = json.load(open(os.path.join(self.gen, "manifest.json"), encoding="utf-8"))
        self.version = subprocess.run([self.pg, "--version"], capture_output=True, text=True,
                                      env=self.env(self.home)).stdout.strip()

    def copy_home(self, name):
        dst = os.path.join(self.work, name)
        shutil.rmtree(dst, ignore_errors=True)
        subprocess.run(["cp", "-a", "--reflink=auto", self.home, dst], check=True)
        return dst

    def meta(self, proj="big"):
        return os.path.join(self.home, "projects", proj, ".pg")

    def git(self, *args, cwd=None):
        env = dict(os.environ, GIT_AUTHOR_NAME="bench", GIT_AUTHOR_EMAIL="b@example.invalid",
                   GIT_COMMITTER_NAME="bench", GIT_COMMITTER_EMAIL="b@example.invalid")
        return subprocess.run(["git"] + list(args), cwd=cwd or self.big, env=env, capture_output=True, text=True,
                              check=True).stdout

    def archive_count(self, home):
        n = 0
        base = os.path.join(home, "projects")
        for proj in os.listdir(base):
            a = os.path.join(base, proj, ".archive")
            for _, _, files in os.walk(a):
                n += len(files)
        return n

    def warm(self):
        for cwd, proj in ((self.big, "big"), (self.small, "small")):
            self.pg_run(["find", "warmup"], cwd)

    # ---- the groups
    def commands(self):
        n = self.runs
        self.warm()
        self.repeat("open-big", n, ["open"], self.big)
        self.repeat("open-small", n, ["open"], self.small)
        ms, code, out = self.pg_run(["open"], self.big)
        ms2, code2, out2 = self.pg_run(["open"], self.small)
        self.brief = {"big": {"chars": len(out), "tokens": (len(out) * 2 + 6) // 7},
                      "small": {"chars": len(out2), "tokens": (len(out2) * 2 + 6) // 7}}
        for k, q in FIND.items():
            self.repeat(f"find-{k}-big", n, ["find", q], self.big)
        self.results["find-all-big"] = [v for k in FIND for v in self.results[f"find-{k}-big"]]
        for k in ("en1", "tr1", "err", "none"):
            self.repeat(f"find-{k}-small", n, ["find", FIND[k]], self.small)
        s = self.manifest["sample_notes"][7]["id"]
        e = self.manifest["sample_errors"][3]
        self.repeat("read-note", n, ["read", s], self.big)
        self.repeat("read-error", n, ["read", e], self.big)
        self.repeat("read-code", n, ["read", "Total"], self.big)
        self.repeat("ls", n, ["ls"], self.big)
        self.repeat("ls-code", n, ["ls", "--code"], self.big)
        self.repeat("steps", n, ["steps"], self.big)
        self.repeat("run-pass", n, ["run", "--", "true"], self.big)
        self.repeat("run-fail", n, ["run", "--", "sh", "-c", "echo 'boom.go:3: undefined: Frob'; exit 1"], self.big)

    def writes(self):
        n = self.runs
        copy = os.path.join(self.work, "wcopy")

        def fresh(_):
            shutil.rmtree(copy, ignore_errors=True)
            subprocess.run(["cp", "-a", "--reflink=auto", self.home, copy], check=True)

        ops = {
            "write-note": ["write", "bench/new-note", "A note written by the benchmark about the nightly job."],
            "write-rule": ["write", "--rule", "Benchmark rule: measure twice", "--group", "Tests"],
            "write-error": ["write", "--error", "bench.go:12: boom: got 3 want 4", "--cause", "off by one",
                            "--fix", "use <="],
            "write-decision": ["write", "--decision", "Use the benchmark way", "--why", "it is measured"],
        }
        for name, args in ops.items():
            self.repeat(name, n, args, self.big, before=fresh, home=copy, PARAGMA_SLEEP="off")
        self.repeat("finish", n, ["finish", "benchmark finished; next the report", "--done", "261"], self.big,
                    before=fresh, home=copy, PARAGMA_SLEEP="off")
        self.checks["archive_after_writes_autonomy_off"] = self.archive_count(copy)
        shutil.rmtree(copy, ignore_errors=True)

    def maintenance(self):
        h = self.heavy
        self.repeat("doctor-small", self.runs, ["doctor"], self.small)
        _, _, out = self.pg_run(["doctor"], self.big)
        self.repeat("doctor-big", h, ["doctor"], self.big)
        self.repeat("sleep-big", h, ["sleep"], self.big)
        m = re.search(r"ok big: (\d+) notes, (\d+) pieces indexed \((\d+) ms\)", out)
        c = re.search(r"code: (\d+) files, (\d+) symbols", out)
        o = re.search(r"may be outdated \((\d+);", out)
        flagged = set(re.findall(r"^  ([ne]\d+):", out, re.M))
        outdated = set(self.manifest["labels"]["outdated"])
        current = set(self.manifest["labels"]["current"])
        t = re.search(r"could be tidier \((\d+)\)", out)
        self.extra["maintenance"] = {
            "notes_indexed": int(m.group(1)) if m else None, "pieces": int(m.group(2)) if m else None,
            "index_ms_reported": int(m.group(3)) if m else None,
            "code_files": int(c.group(1)) if c else None, "code_symbols": int(c.group(2)) if c else None,
            "flagged_outdated": int(o.group(1)) if o else 0, "tidier_lines": int(t.group(1)) if t else 0,
            "labelled_outdated": len(outdated), "labelled_current": len(current),
            "outdated_found": len(flagged & outdated), "outdated_missed": len(outdated - flagged),
            "current_flagged_wrongly": len(flagged & current), "unlabelled_flagged": len(flagged - outdated - current),
        }
        # wrong archive: with autonomy off pg must archive nothing, whatever ran
        self.checks["archive_big_after_all_commands_autonomy_off"] = self.archive_count(self.home)
        self.checks["archive_home_dirs_present"] = os.path.isdir(os.path.join(self.home, "projects", "big", ".archive"))
        # PARAGMA_AUTONOMY=dry needs a decision model (a key); without one nothing is decided
        copy = self.copy_home("dry-copy")
        outs = []
        for args in (["write", "dry/note", "A note for the dry run."], ["finish", "dry run done"], ["doctor"]):
            _, code, o2 = self.pg_run(args, self.big, copy, PARAGMA_AUTONOMY="dry")
            outs.append(code)
        _, _, tend = self.pg_run(["tend"], self.big, copy, PARAGMA_AUTONOMY="dry")
        self.extra["dry_mode"] = {
            "archived": self.archive_count(copy), "exit_codes": outs,
            "tend_says": tend.strip().splitlines()[:3],
            "note": "dry mode asks a decision model; no key is used in this benchmark, so it would archive nothing",
        }
        shutil.rmtree(copy, ignore_errors=True)

    def cold(self):
        h = self.heavy
        meta = self.meta()
        sets = {
            "cold-index": ["index.db", "index.db-wal", "index.db-shm"],
            "cold-code": ["code.db", "code.db-wal", "code.db-shm"],
            "cold-all": ["index.db", "index.db-wal", "index.db-shm", "code.db", "code.db-wal", "code.db-shm",
                         "state.db", "state.db-wal", "state.db-shm"],
        }
        for name, files in sets.items():
            for _ in range(h):
                for f in files:
                    try:
                        os.remove(os.path.join(meta, f))
                    except FileNotFoundError:
                        pass
                ms, code, out = self.pg_run(["find", FIND["en2"]], self.big)
                self.record(f"{name}-first", ms)
                ms, code, out = self.pg_run(["find", FIND["en2"]], self.big)
                self.record(f"{name}-second", ms)
        # the memory must answer the same after a rebuild
        _, code, out = self.pg_run(["find", FIND["en2"]], self.big)
        self.checks["find_after_cold_rebuild_ok"] = code == 0

    def detect(self):
        """#184: what a command costs when code changed, and does the cache give the right answer."""
        h = self.heavy
        big = self.big
        gen_files = []
        for root, _, files in os.walk(os.path.join(big, "internal")):
            for f in files:
                gen_files.append(os.path.join(root, f))
        gen_files.sort()
        ok = {}

        def tidy():
            self.git("checkout", "-q", "main")
            self.git("reset", "-q", "--hard", "HEAD")
            self.git("clean", "-q", "-fd")
            self.pg_run(["find", "tidy"], big)

        tidy()
        # nothing changed: the command that follows is the baseline
        self.repeat("detect-nochange-find", self.runs, ["find", "Plain37"], big)
        self.repeat("detect-nochange-lschanged", self.runs, ["ls", "--changed"], big)
        # 1 and 50 changed files
        for label, count in (("1", 1), ("50", 50)):
            found = []
            for i in range(h):
                names = []
                for k in range(count):
                    f = gen_files[(i * 53 + k * 7) % len(gen_files)]
                    name = f"Detect{label}x{i}x{k}"
                    names.append(name)
                    with open(f, "a", encoding="utf-8") as fh:
                        fh.write(f"\nfunc {name}() int {{ return {k + 1} }}\n")
                ms, code, out = self.pg_run(["find", names[-1]], big)
                self.record(f"detect-{label}-changed-first", ms)
                found.append(code == 0 and names[-1] in out)
                ms, code, out = self.pg_run(["find", names[0]], big)
                self.record(f"detect-{label}-changed-second", ms)
                found.append(code == 0 and names[0] in out)
                tidy()
            ok[f"changed_{label}_found"] = all(found)
        # a git branch switch: the content of the other branch is found, the one left is not
        sw_found, sw_gone = [], []
        for i in range(h):
            self.git("checkout", "-q", "-b", f"bench-b{i}")
            f = gen_files[(i * 31) % len(gen_files)]
            name = f"OnBranch{i}"
            with open(f, "a", encoding="utf-8") as fh:
                fh.write(f"\nfunc {name}() int {{ return 1 }}\n")
            self.git("commit", "-q", "-am", "branch work")
            ms, code, out = self.pg_run(["find", name], big)  # on the new branch
            sw_found.append(code == 0 and name in out)
            self.git("checkout", "-q", "main")
            ms, code, out = self.pg_run(["find", name], big)  # back on main: gone
            self.record("detect-branch-switch-first", ms)
            sw_gone.append(code == 1 or name not in out)
            self.git("checkout", "-q", f"bench-b{i}")
            ms, code, out = self.pg_run(["find", name], big)  # again: found
            self.record("detect-branch-switch-back-first", ms)
            sw_found.append(code == 0 and name in out)
            self.git("checkout", "-q", "main")
            self.git("branch", "-q", "-D", f"bench-b{i}")
            self.pg_run(["find", "tidy"], big)
        ok["branch_switch_found"] = all(sw_found)
        ok["branch_switch_gone"] = all(sw_gone)
        # a commit
        cm = []
        for i in range(h):
            f = gen_files[(i * 17 + 5) % len(gen_files)]
            name = f"Committed{i}"
            with open(f, "a", encoding="utf-8") as fh:
                fh.write(f"\nfunc {name}() int {{ return 2 }}\n")
            self.pg_run(["find", name], big)  # seen once as an edit
            self.git("commit", "-q", "-am", "commit work")
            ms, code, out = self.pg_run(["find", name], big)
            self.record("detect-commit-first", ms)
            cm.append(code == 0 and name in out)
        ok["commit_found"] = all(cm)
        self.git("reset", "-q", "--hard", self.manifest["code_commit_big"])
        self.pg_run(["find", "tidy"], big)
        # 20 deleted files
        dl = []
        for i in range(h):
            victims = [f for f in gen_files if re.search(r"f(\d+)\.go$", f)][i * 20:(i + 1) * 20]
            nums = [re.search(r"f(\d+)\.go$", f).group(1) for f in victims]
            for f in victims:
                os.remove(f)
            ms, code, out = self.pg_run(["find", f"Plain{nums[0]}"], big)
            self.record("detect-delete20-first", ms)
            dl.append(f"Plain{nums[0]}(" not in out and f"/f{nums[0]}.go" not in out)
            ms, code, out = self.pg_run(["find", f"Plain{nums[-1]}"], big)
            dl.append(f"Plain{nums[-1]}(" not in out and f"/f{nums[-1]}.go" not in out)
            tidy()
        ok["delete20_gone"] = all(dl)
        # after restoring: back in the cache
        _, code, out = self.pg_run(["find", "Plain37"], big)
        ok["restored_found"] = code == 0
        self.checks["detection"] = ok

    # ---- all
    def run_all(self, only):
        self.setup()
        self.extra["load_start"] = list(os.getloadavg())
        groups = [("commands", self.commands), ("writes", self.writes), ("maintenance", self.maintenance),
                  ("cold", self.cold), ("detect", self.detect)]
        for name, fn in groups:
            if only and name not in only:
                continue
            t = time.time()
            print(f"== {name}", flush=True)
            fn()
            print(f"   {time.time() - t:.0f} s", flush=True)
        self.extra["load_end"] = list(os.getloadavg())
        # the memory must still be whole
        self.checks["archive_final"] = self.archive_count(self.home)

    def report(self):
        cpu = ""
        for line in open("/proc/cpuinfo"):
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
        mem = [l for l in open("/proc/meminfo") if l.startswith("MemTotal")][0].split()[1]
        out = {
            "version": self.version, "machine": {"cpu": cpu, "cores": os.cpu_count(), "ram_mb": int(mem) // 1024,
                                                  "os": platform.platform(), "python": platform.python_version()},
            "runs": self.runs, "heavy_runs": self.heavy, "digest": self.manifest["digest"],
            "results": {k: stats(v) for k, v in sorted(self.results.items())},
            "brief_tokens": {k: v["tokens"] for k, v in getattr(self, "brief", {}).items()},
            "brief_chars": {k: v["chars"] for k, v in getattr(self, "brief", {}).items()},
            "checks": self.checks, "maintenance": self.extra.get("maintenance", {}),
            "dry_mode": self.extra.get("dry_mode", {}), "load": {"start": self.extra.get("load_start"),
                                                                  "end": self.extra.get("load_end")},
        }
        return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("pg")
    ap.add_argument("--runs", type=int, default=20)
    ap.add_argument("--heavy", type=int, default=10, help="runs of the heavy operations (default 10)")
    ap.add_argument("--out")
    ap.add_argument("--work", help="scratch folder (default: a new temporary one, removed at the end)")
    ap.add_argument("--gen", help="a folder gen.py made (default: made in the scratch folder)")
    ap.add_argument("--only", help="comma list of: commands,writes,maintenance,cold,detect")
    a = ap.parse_args()
    if a.runs < 1 or a.heavy < 1:
        ap.error("--runs and --heavy must be positive")
    only = {name.strip() for name in a.only.split(",")} if a.only is not None else None
    if only and only - {"commands", "writes", "maintenance", "cold", "detect"}:
        ap.error("--only accepts: commands,writes,maintenance,cold,detect")
    keep = a.work is not None
    work = a.work or tempfile.mkdtemp(prefix="pg-perf-")
    os.makedirs(work, exist_ok=True)
    b = Bench(a.pg, work, a.runs, a.heavy, a.gen)
    try:
        b.run_all(only)
        res = b.report()
    finally:
        if not keep:
            shutil.rmtree(work, ignore_errors=True)
    text = json.dumps(res, indent=1, ensure_ascii=False)
    if a.out:
        with open(a.out, "w", encoding="utf-8") as f:
            f.write(text + "\n")
    w = max(len(k) for k in res["results"])
    print(f"\n{res['version']}  runs {res['runs']} (heavy {res['heavy_runs']})  {res['machine']['cpu']}")
    print(f"{'operation':<{w}}  {'p50':>8} {'p95':>8} {'min':>8} {'max':>8}")
    for k, v in res["results"].items():
        print(f"{k:<{w}}  {v['p50']:>8} {v['p95']:>8} {v['min']:>8} {v['max']:>8}")
    print("brief tokens:", res["brief_tokens"])
    print("checks:", json.dumps(res["checks"]))
    print("maintenance:", json.dumps(res["maintenance"]))


if __name__ == "__main__":
    main()
