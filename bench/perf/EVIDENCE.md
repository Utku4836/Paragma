# Error and expert evidence (0.8.5)

```
cargo test --bin pg
python -I bench/perf/evidence.py target/debug/pg --baseline /path/to/previous/pg --errors 1000 --runs 11
PG_EXPLAIN=1 pg doctor --experts
```

The script uses **only generated projects**. Omit `--baseline` to check the
current build alone. The last command, run separately in a project, emits
extra local diagnostics to stderr. It neither schedules reviews nor writes
relationships. A normal doctor invocation still maintains its local index.

* **Sparse evidence.** The existing uniform-prior Beta mean still drives
  expert weights. A [Wilson interval](https://www.itl.nist.gov/div898/handbook/prc/section2/prc241.htm)
  shows how uncertain an observed rate is. Hints span eight weeks but
  the action log available to this policy spans two. Missing history can
  depress the count. Neither the interval nor the raw rate establishes
  causality, especially for dependent events.
* **Review timing.** The [FSRS-4.5 curve](https://github.com/open-spaced-repetition/awesome-fsrs/wiki/The-Algorithm)
  reaches 90% at the suggested review time. Stability is a heuristic: the
  longest gap between explicit confirmations over two years, bounded to
  90–365 days. A read does not count as a confirmation. A separate Beta
  estimate reports the share with observable code drift among checkable
  records, by due/not-due group. No code evidence means no estimate.
  Neither measure changes archiving, ranking or automatic writes.
* **Related errors.** A [Drain-style](https://github.com/logpai/Drain3)
  length/prefix tree with wildcard templates and eight three-minimum
  MinHash bands propose candidates. Check actual word overlap, rejecting
  mismatching project stack fingerprints and existing links. At most five
  suggestions; bounded buckets can miss matches. No automatic merging,
  raw trace output, or changes to stored signatures. `pg read` now shows
  both directions of explicit links; `find` keeps its existing context.
* **Flaky drafts.** A build error, unknown revision, duplicate failure
  lines or a failure on unrelated code must not supply the second failure.
  Pool failures only when their code also had a successful test run for
  the same normalized command. Require at least two such failures and a
  Wilson lower bound over 5%. Within a ten-run window the count is the
  stronger constraint. Successful commands remain a proxy for individual
  test coverage because pg does not store every passing test name.

## Measurements

On Linux debug binaries, in the same generated 1,000-error project shape,
one warm-up and 11 timed exact-repeat `pg write --error` invocations gave
a median of **121.11 ms before and 38.38 ms after** on the final run.
An earlier run gave 161.48 ms and 38.01 ms respectively. The exact hit
no longer encodes unrelated errors. This is one command and one fixture, not an
end-to-end application speedup. The script checks the updated ID and seen
count every time. It also checks the missing reverse link, unchanged
Markdown after diagnostics, one near-match, one rejected stack mismatch,
and a fixture with three stale and three current code references.

Against the 0.8.1 baseline, `quality.py` produced identical ID summaries,
missed-query rows and fact results: 163/195 first, 167/195 in five,
MRR 0.848, 151/168 facts, 29/35 held-out facts and 8/9 quiet absences.
Cross-language first place remains weak (1/30); the offline alternative
in [REPLAY.md](REPLAY.md) was not deployed.
