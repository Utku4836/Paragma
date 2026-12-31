# Performance and behaviour benchmark

Python 3, standard library only; run every script with `python -I`. All of it runs on generated data, with `PARAGMA_HOME` set to a temporary folder, never on a real memory.

Benchmark processes inherit only executable lookup variables. Home, Git configuration and provider routing are isolated: the performance suite runs without keys and points at loopback only. `--gen` is for the output of `gen.py`, not a user's profile; a generated home with a provider key file is rejected before running pg. The separate `autonomy.py` comparison uses a synthetic key and its own loopback HTTP fixture. Run `python -I bench/perf/test_isolation.py` to check the boundary with non-secret markers.

| Script | What it does |
| --- | --- |
| `gen.py` | Makes a reproducible memory and code folders (fixed seed, same bytes every run). |
| `run.py` | Times pg: p50 and p95 of each command, cold and warm, maintenance, change detection. |
| `quality.py` | Search quality: top1, top5, MRR on labelled queries, and the fact checks of `bench/quality.py`. Short enough for CI (about a minute). |
| `golden.py` | Behaviour check: 65 commands, outputs saved and compared between two binaries. |
| `protocol.py` | Negotiate two MCP versions and check existing tools, required fields and input properties. |
| `autonomy.py` | Compare worker/reviewer outcomes and timings against a loopback server. |
| `paired.py` | Interleave two Linux binaries and report foreground wall time and peak RSS. |
| `gate.py` | Check retrieval, recovery and timing regressions against a same-runner baseline. |
| `replay.py` | Offline ranking and context simulation only; see [replay](REPLAY.md). |
| `evidence.py` | Related errors, exact repeat timings and drift labels; see [evidence](EVIDENCE.md). |
| `baseline-0.8.0-linux-fx6300.json` | The numbers of v0.8.0 on the machine named in the file. |

## The generated memory (`gen.py`)

```sh
python -I bench/perf/gen.py <out dir> --pg <pg binary>      # about 15 s
```

`<out dir>/home` is the `PARAGMA_HOME`; `code-big/` and `code-small/` are git repositories linked to the projects; `manifest.json` lists the labelled queries and notes; `DIGEST` is a hash of every generated memory file and is identical on every run (checked: two runs, same digest, same code commit).

- Project **big**: 5,000 notes in 60 category folders (45% Turkish, 55% English, 200 to 2,000 characters, 15% with `[[links]]`), 1,000 errors (Go, Rust, Python, JavaScript and SQL lines with paths and line numbers, cause and fix), 150 decisions (10 superseded), 60 rules, 300 steps (40 open), 40 handoffs. Every note and error is about its own *adjective + object* feature (for example "nightly reconcile"), so a query can name exactly one record.
- Its code folder is `bench/fixture/shopkit` plus 400 generated Go files (413 files, 824 symbols), so a code scan costs something.
- Project **small**: 50 notes, 5 errors, 5 decisions, 6 rules; code folder is `shopkit` alone.
- Labels for the maintenance check: 125 records say they are about code that is gone (`files:` and `symbols:` of a file that does not exist: **outdated**) and 125 about code that is there (**current**).
- `--notes`, `--errors`, `--decisions` make a smaller or larger project **big** (`quality.py` uses 1,000 notes).

## What `run.py` measures

```sh
python -I bench/perf/run.py <pg binary> [--runs 20] [--heavy 10] [--out result.json]
```

Each number is the wall time in ms of one fresh `pg` process. Each operation runs `--runs` times (default 20; the heavy ones, which take seconds, `--heavy` times, default 10). p95 is the nearest rank. A new `PARAGMA_SESSION` per run (find shortens what a conversation was already shown), autonomy off, no sync. The background `pg look` that pg starts after a command is left on, as in real use; the next run waits until no pg is left. Writes run on a fresh copy of the memory each time, so the data stays the same.

| Name | What |
| --- | --- |
| `open-big`, `open-small` | `pg open` in the code folder: the brief. `brief_tokens` is its size, ceil(chars*2/7). |
| `find-<k>-big`, `find-all-big`, `find-<k>-small` | Ten fixed queries (Turkish words `tr1 tr2`, English `en1 en2 en3`, an error line `err err2`, a code name `code code2`, one with no result `none`), and all ten together. |
| `read-note`, `read-error`, `read-code`, `ls`, `ls-code`, `steps`, `run-pass`, `run-fail` | Other everyday commands. |
| `write-note`, `write-rule`, `write-error`, `write-decision`, `finish` | Each on a fresh copy of the memory (`finish` with the sleep job off). |
| `doctor-big`, `doctor-small`, `sleep-big` | Maintenance: the whole memory looked over (outdated notes, tidiness). `sleep-big` is `pg sleep`, what runs after `pg finish`. |
| `cold-index-first` / `-second` | The first and the second command after deleting `index.db`: the full index, then warm. |
| `cold-code-*`, `cold-all-*` | The same after deleting `code.db`, or `index.db` + `code.db` + `state.db`. |
| `detect-nochange-find`, `detect-nochange-lschanged` | #184 detection cost with nothing changed (the baseline). |
| `detect-1-changed-first/second`, `detect-50-changed-first/second` | The first and the second command after 1 and after 50 files were edited. |
| `detect-branch-switch-first`, `-back-first` | After `git checkout` to another branch, and back. |
| `detect-commit-first` | After a commit. |
| `detect-delete20-first` | After deleting 20 files. |

`checks` (pass or fail, not times):

- `detection.*`: after each change the cache gave the right answer: the new function is found (`changed_1_found`, `changed_50_found`, `branch_switch_found`, `commit_found`), a function of a deleted file or of the branch left is not found (`delete20_gone`, `branch_switch_gone`), and the restored code is found again (`restored_found`). Every one must be `true`.
- `archive_*`: with autonomy off pg must archive nothing: the number of files in any `.archive/` after all the commands and after the writes must be 0.
- `find_after_cold_rebuild_ok`: a search answers after the index was deleted and rebuilt.

`maintenance`: what `pg doctor` counted (notes indexed, code files and symbols), how many notes it flagged "may be outdated" against the labels (`outdated_found`, `outdated_missed`, `current_flagged_wrongly`: a current note flagged is the wrong archive candidate), and `dry_mode`: autonomy `dry` needs a decision model (a key); this benchmark uses no key, so it only checks that nothing is archived.

Time of this scale of benchmark: about 25 minutes for `--runs 20` on a 2012 desktop CPU (AMD FX-6300).

## Search quality (`quality.py`)

```sh
python -I bench/perf/quality.py <pg binary> [--json out.json] [--skip-facts]
```

- **ids**: about 195 queries over `gen.py`'s memory (1,000 notes), each with the one id it must find; per kind (English and Turkish keywords, the other language than the note, questions, an error line printed with other numbers, decisions) it prints `top1` (first record printed), `top5` and `MRR`. Records past the first 5 count as found, not top5.
- **facts**: `bench/quality.py`'s 109 questions over `bench/genmem_big.py`'s memory (the 151/168 of decision d31): facts found, held-out sets, and "nothing found" for questions the memory cannot answer.

It takes about a minute here and starts nothing in the background. It is not in CI yet.

Run `python -I bench/perf/continuity.py <pg binary>` for a short, offline behavior gate over disposable linked projects and a separate home. It uses actual CLI writes and stdio MCP to check explicit decision supersession across sessions, active versus historical retrieval, visible evidence under a tiny budget, and default project isolation. Vectors are off; its deterministic fixture action is a regression check, not a model-quality, autonomous-agent, or access-control benchmark.

## Behaviour check (`golden.py`)

```sh
python -I bench/perf/golden.py <pg binary> <out dir>
python -I bench/perf/golden.py --compare <dir A> <dir B>     # exit 1 if any output differs
```

Runs the same ~65 commands (open, find, read, ls, steps, doctor, run of a passing and failing command, write, undo, finish) in the same order on a fresh generated memory with a fixed environment, and saves each command's exit code, stdout and stderr in `<out dir>/NN-name.txt`. Dates, times, durations and temporary paths are replaced by placeholders, so two runs of the same binary are byte-identical (checked). There is a pause before the step claim so the last named and anonymous journal entries do not tie on second-resolution timestamps; their order is still compared. A speed change must give `0 differ`.

## Baseline: v0.8.0 on an AMD FX-6300 (Linux)

`baseline-0.8.0-linux-fx6300.json` has every number, two full runs (`results` and `results_first_run`), the checks and the search quality. The table is the second run, ms, p50 / p95 (the first run's p50 in the last column). A game was running on the machine, so operations under 150 ms moved up to 50 percent between the two runs; those over 1 s moved under 6 percent. Compare a new build to the baseline on a quiet machine, interleaved or repeated.

| Operation | p50 | p95 | first run p50 |
|---|---:|---:|---:|
| pg open, 5,000-note memory | 431 | 456 | 422 |
| pg open, 50 notes | 56 | 61 | 53 |
| pg find, English words (big) | 1790 | 1952 | 1814 |
| pg find, Turkish words (big) | 1861 | 1927 | 1785 |
| pg find, error line (big) | 1850 | 2020 | 1796 |
| pg find, code name (big) | 106 | 132 | 163 |
| pg find, no result (big) | 46 | 50 | 70 |
| pg find (small) | 18 | 19 | 33 |
| pg read note (big) | 1849 | 1983 | 2700 |
| pg write note | 40 | 56 | 57 |
| pg write --error | 173 | 212 | 251 |
| pg finish | 2242 | 2596 | 2587 |
| pg doctor (big) | 8132 | 8626 | 8212 |
| pg sleep (big) | 7657 | 8257 | 7484 |
| first command, index deleted | 3939 | 4330 | 3832 |
| first command, index, code and state deleted | 4297 | 6098 | 4045 |
| find a code name, nothing changed | 95 | 102 | 99 |
| first command after 50 files edited | 119 | 148 | 115 |

Brief size: 660 tokens (big), 920 tokens (small). All change-detection checks pass; with autonomy off nothing is archived; `pg doctor` flags exactly the 125 labelled outdated records and none of the 125 current ones.

Search quality (1000 notes, 195 labelled queries): top1 163, top5 167, MRR 0.848; the weak spot is a query in the other language than the note (top1 1 of 30). Facts: 151/168, held-out 29/35, nothing found for 8 of 9 absent questions.

## Linux PR gate

After both versions have been built, run the candidate's harness for *both*
executables on the same machine, isolation and number of runs. For example:

```sh
python -I bench/perf/run.py /path/to/base/pg --runs 3 --heavy 2 --out /tmp/base.json
python -I bench/perf/run.py target/release/pg --runs 3 --heavy 2 --out /tmp/new.json
python -I bench/perf/quality.py target/release/pg --json /tmp/quality.json
python -I bench/perf/gate.py /tmp/base.json /tmp/new.json /tmp/quality.json
```

This small PR smoke test is a **regression alarm**, not a statistical
performance claim. The allowances are 1.5× + 35 ms for p50 and 2.5× +
100 ms for p95 to absorb clock noise on shared hosts. Inspect full runs
before tuning. A time outside its limit is measured a second time in both
versions (`--again base2.json new2.json`) and fails only when it is outside
again: a stall of the runner does not repeat, a regression does. It also enforces the 0.8.1 retrieval and fact floors,
brief size, unchanged-code detection, stale labels, cold recovery and
no archiving in off mode. A crashed operation is not a fast timing.

`python -I bench/perf/paired.py /path/to/base/pg target/release/pg` reports
interleaved wall time and peak resident memory on Linux. Its repeated write
updates a single warm note. The main harness instead times creation from a
fresh copy and includes more scenarios. Do not mix the two sets of numbers.
