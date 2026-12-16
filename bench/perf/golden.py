"""Behaviour check: the same commands must print the same, release after release.

    python -I bench/perf/golden.py <pg binary> <out dir>       save the outputs
    python -I bench/perf/golden.py --compare <dir A> <dir B>   print differences; exit 1 if any

A speed change must change no output. This runs a fixed corpus of about 60
read-only and write commands (open, find, read, ls, steps, doctor, run,
write, undo, finish) on a freshly generated memory (bench/perf/gen.py), with
a fixed environment (PARAGMA_SESSION per command, autonomy off, no sync,
no background look or sleep, TZ=UTC, LC_ALL=C), and saves, per command, its
exit code, stdout and stderr in <out dir>/NN-name.txt. What may differ
between two runs of the same binary (dates, times, durations, the temporary
folders) is replaced by a placeholder, so two runs of the SAME binary give
byte-identical files; two binaries that behave the same do too.

Compare a new build with the base:

    python -I bench/perf/golden.py /tmp/claude-1000/paragma-081/pg-0.8.0-base /tmp/g-base
    python -I bench/perf/golden.py target/release/pg /tmp/g-new
    python -I bench/perf/golden.py --compare /tmp/g-base /tmp/g-new
"""
import argparse
import difflib
import os
import re
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

# (name, project folder: big | small, args); {NOTE} {ERR} {DEC} are ids from the manifest
CORPUS = [
    ("open-big", "big", ["open"]),
    ("open-small", "small", ["open"]),
    ("open-goal", "big", ["open", "big", "--goal", "Measure big: a synthetic project for the performance benchmark"]),
    ("find-tr1", "big", ["find", "ödeme iade süresi"]),
    ("find-tr2", "big", ["find", "gecelik kilit kuyruk"]),
    ("find-en1", "big", ["find", "retry backoff payment"]),
    ("find-en2", "big", ["find", "nightly reconcile ledger"]),
    ("find-en3", "big", ["find", "how long is the cache timeout"]),
    ("find-err", "big", ["find", "payments/refund.go:112: refund mismatch: got 4500 want 4000"]),
    ("find-err2", "big", ["find", "database is locked (5) while writing"]),
    ("find-code", "big", ["find", "Subtotal"]),
    ("find-code2", "big", ["find", "Plain37"]),
    ("find-file", "big", ["find", "cart/cart.go"]),
    ("find-none", "big", ["find", "zzkq vrwx qqj"]),
    ("find-budget", "big", ["find", "payment refund", "--budget", "300"]),
    ("find-budget-big", "big", ["find", "payment refund", "--budget", "3000"]),
    ("find-all", "big", ["find", "nightly", "--all"]),
    ("find-in-small", "big", ["find", "lazy reconcile", "--in", "small"]),
    ("find-small", "small", ["find", "reconcile"]),
    ("find-question", "big", ["find", "what is the hidden checkpoint for the cache"]),
    ("find-turkish-q", "big", ["find", "önbellek için gizli denetim noktası nedir"]),
    ("find-id", "big", ["find", "{NOTE}"]),
    ("find-rule", "big", ["find", "Never change the without a test"]),
    ("find-repeat-1", "big", ["find", "queue worker retry"], "golden-repeat"),
    ("find-repeat-2", "big", ["find", "queue worker retry"], "golden-repeat"),
    ("read-note", "big", ["read", "{NOTE}"]),
    ("read-note2", "big", ["read", "{NOTE2}"]),
    ("read-error", "big", ["read", "{ERR}"]),
    ("read-decision", "big", ["read", "{DEC}"]),
    ("read-rule", "big", ["read", "r1"]),
    ("read-code-fn", "big", ["read", "Total"]),
    ("read-code-file-fn", "big", ["read", "cart/cart.go#Total"]),
    ("read-code-lines", "big", ["read", "cart/cart.go:1-20"]),
    ("read-doc-section", "big", ["read", "README.md#shopkit"]),
    ("read-missing", "big", ["read", "n99999"]),
    ("ls", "big", ["ls"]),
    ("ls-folder", "big", ["ls", "payments/"]),
    ("ls-code", "big", ["ls", "--code"]),
    ("ls-code-file", "big", ["ls", "cart/cart.go"]),
    ("ls-changed", "big", ["ls", "--changed"]),
    ("ls-todo", "big", ["ls", "--todo"]),
    ("ls-due", "big", ["ls", "--due"]),
    ("ls-project", "big", ["ls", "big"]),
    ("steps", "big", ["steps"]),
    ("steps-all", "big", ["steps", "--all"]),
    ("doctor-small", "small", ["doctor"]),
    ("doctor-big", "big", ["doctor"]),
    ("run-pass", "big", ["run", "--", "sh", "-c", "echo fine; exit 0"]),
    ("run-fail", "big", ["run", "--", "sh", "-c", "echo 'boom.go:3: undefined: Frob'; exit 1"]),
    ("run-fail-again", "big", ["run", "--", "sh", "-c", "echo 'boom.go:3: undefined: Frob'; exit 1"]),
    ("run-fail-known", "big", ["run", "--", "sh", "-c", "echo 'database is locked (5)'; exit 2"]),
    ("write-note", "big", ["write", "golden/first", "A golden note about the nightly job."]),
    ("write-note-append", "big", ["write", "golden/first", "--append", "More about it."]),
    ("read-written", "big", ["read", "golden/first"]),
    ("find-written", "big", ["find", "golden note nightly"]),
    ("write-rule", "big", ["write", "--rule", "Golden rule: output stays the same", "--group", "Tests"]),
    ("write-decision", "big", ["write", "--decision", "Keep the golden way", "--why", "it is checked"]),
    ("write-error", "big", ["write", "--error", "golden.go:12: boom: got 3 want 4", "--cause", "off by one",
                            "--fix", "use <="]),
    ("write-error-again", "big", ["write", "--error", "golden.go:99: boom: got 7 want 8"]),
    ("undo-list", "big", ["undo"]),
    ("steps-take", "big", ["steps", "--take", "262"]),
    ("steps-after-take", "big", ["steps"]),
    ("finish", "big", ["finish", "golden finish; next the report", "--done", "261"]),
    ("open-after-finish", "big", ["open"]),
    ("doctor-after", "big", ["doctor"]),
]

# what may differ between two runs of the same binary
SUBS = [
    (re.compile(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(:\d{2})?(\.\d+)?Z?"), "<DATETIME>"),
    (re.compile(r"\b\d{4}-\d{2}-\d{2}\b"), "<DATE>"),
    (re.compile(r"\b\d{8}-\d{6}(-\d+)?\b"), "<STAMP>"),
    (re.compile(r"\(\d+(\.\d+)? ?(ms|s)\)"), "(<TIME>)"),
    (re.compile(r"\b\d+(\.\d+)? ms\b"), "<TIME>"),
    (re.compile(r", \d+(\.\d+)? (ms|s)\)"), ", <TIME>)"),
    (re.compile(r"\b\d+ (min|minutes?|hours?|days?) ago\b"), "<AGO>"),
    (re.compile(r"\bjust now\b"), "<AGO>"),
    (re.compile(r"\bpid \d+"), "pid <PID>"),
    (re.compile(r"\bin \d+(\.\d+)?s\b"), "in <TIME>"),
]


def normalise(text, roots):
    for root, label in roots:
        text = text.replace(root, label)
    for rx, rep in SUBS:
        text = rx.sub(rep, text)
    return text


def save(pg, out):
    import gen
    out = os.path.abspath(out)
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    work = os.path.join(out, ".work")  # removed at the end
    g = gen.Gen(work, os.path.abspath(pg))
    g.make()
    home = os.path.join(work, "home")
    code = {"big": os.path.join(work, "code-big"), "small": os.path.join(work, "code-small")}
    m = g.manifest
    ids = {"{NOTE}": m["sample_notes"][3]["id"], "{NOTE2}": m["sample_notes"][11]["id"],
           "{ERR}": m["sample_errors"][2], "{DEC}": "d7"}
    roots = [(os.path.realpath(work), "<WORK>"), (work, "<WORK>")]
    env_base = dict(os.environ, PARAGMA_HOME=home, PARAGMA_AUTONOMY="off", PARAGMA_NO_SYNC="1", PARAGMA_SLEEP="off",
                    PARAGMA_LOOK="off", TZ="UTC", LC_ALL="C", PARAGMA_NO_USAGE="1")
    for k in ("PARAGMA_PROJECT", "PARAGMA_DECIDE_FAKE"):
        env_base.pop(k, None)
    index = []
    for i, entry in enumerate(CORPUS):
        name, where, args = entry[0], entry[1], list(entry[2])
        if name == "steps-take":
            # The following brief lists active folders by newest journal
            # second, breaking ties by session ID. A fast run can put the
            # latest named and anonymous events in the same second. Give
            # the named claim its own tick; keep the comparison byte-exact.
            time.sleep(1.05)
        args = [ids.get(a, a) for a in args]
        env = dict(env_base, PARAGMA_SESSION=entry[3] if len(entry) > 3 else f"golden-{i:02d}")
        p = subprocess.run([os.path.abspath(pg)] + args, cwd=code[where], env=env, capture_output=True, text=True,
                           encoding="utf-8", errors="replace")
        body = (f"$ pg {' '.join(args)}\nexit: {p.returncode}\n--- stdout\n{normalise(p.stdout, roots)}"
                f"--- stderr\n{normalise(p.stderr, roots)}")
        fname = f"{i:02d}-{name}.txt"
        with open(os.path.join(out, fname), "w", encoding="utf-8", newline="\n") as f:
            f.write(body)
        index.append(f"{fname} exit {p.returncode}")
    # the memory itself after the corpus: the notes' files, hashed by name (the writes landed the same)
    tree = []
    for root, _, files in os.walk(os.path.join(home, "projects", "big")):
        if os.sep + ".pg" in root or os.sep + ".archive" in root:
            continue
        for f in files:
            if f.endswith(".md") and (root.endswith("golden") or f == "rules.md" or root.endswith("errors") and "golden" in f
                                      or root.endswith("decisions") and "golden" in f):
                text = open(os.path.join(root, f), encoding="utf-8").read()
                tree.append(f"== {os.path.relpath(os.path.join(root, f), home)}\n{normalise(text, roots)}")
    with open(os.path.join(out, "zz-written-files.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(sorted(tree)))
    with open(os.path.join(out, "index.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(index) + "\n")
    shutil.rmtree(work, ignore_errors=True)
    print(f"{len(index)} commands saved in {out}")


def compare(a, b):
    names = sorted(set(os.listdir(a)) | set(os.listdir(b)))
    bad = 0
    for n in names:
        pa, pb = os.path.join(a, n), os.path.join(b, n)
        if not os.path.exists(pa) or not os.path.exists(pb):
            print(f"only in {'A' if os.path.exists(pa) else 'B'}: {n}")
            bad += 1
            continue
        ta, tb = open(pa, encoding="utf-8").read(), open(pb, encoding="utf-8").read()
        if ta != tb:
            bad += 1
            print(f"DIFFERENT: {n}")
            for line in difflib.unified_diff(ta.splitlines(), tb.splitlines(), "A/" + n, "B/" + n, lineterm="", n=2):
                print("  " + line)
    print(f"{len(names)} files compared, {bad} differ")
    return 1 if bad else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("a", help="pg binary, or with --compare the first folder")
    ap.add_argument("b", help="output folder, or with --compare the second folder")
    ap.add_argument("--compare", action="store_true")
    x = ap.parse_args()
    if x.compare:
        sys.exit(compare(x.a, x.b))
    save(x.a, x.b)


if __name__ == "__main__":
    main()
