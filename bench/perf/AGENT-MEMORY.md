# Reproducing the agent-memory measurements

All checks below use synthetic, isolated homes. They do not use existing notes, credentials, online accounts, cloud sync destinations, or a transcription model. Run an optimized build and compare like hardware and input. Release notes describe features; these numbers are engineering observations, not a cross-platform speed claim.

| Question | Reproduction |
| --- | --- |
| Did the selected file search optimization change ordered answers? | Run `python3 -I bench/perf/managed_search.py BEFORE AFTER --runs 15` on two builds with the file feature, before/after grouping accepted excerpts by source. |
| Is retrieving existing memory stable? | Run `bench/perf/run.py` and `bench/perf/quality.py` against 0.9.9 and the candidate with identical settings; compare fixed answers, missing-source refusals, top hits and keyless behavior separately from timing. |
| What does a second open device receive? | Run `python3 -I bench/perf/remote_delivery.py BINARY` for the already-open and reconnect cases. Use `bench/perf/remote_catchup.py --help` to compare two binaries on the same existing replica corpus. |
| Does an unconfigured MCP client change? | Run `python3 -I bench/perf/protocol.py BASELINE CANDIDATE` to compare the default initialization and tool surface. Optional views need separate reference grants. |

In one x86-64 Linux run, 1,000 synthetic file references with 1,000 accepted excerpts had identical ordered results across 15 interleaved warm repetitions. A no-match query fell from 33.06 to 29.51 ms median; a single matching query from 36.24 to 34.75 ms. These are before/after builds *within* 1.0, not comparisons to a v0.9.9 feature.

In a separate local replica sample with 5,000 notes, 1,000 errors, 24 incoming edits and three paired runs, 0.9.9 versus a 1.0 development build measured: initial index 369 vs 361 ms, open/read 74 vs 51 ms, warm unchanged refresh 17 vs 18 ms, changed refresh 85 vs 94 ms (medians). The unchanged path still made one request and sent/received 30/250 JSON body bytes. This mixed result does not establish an improvement across all operations. Loopback evidence does not verify hosted sign-in, external providers, or multiple physical devices.
