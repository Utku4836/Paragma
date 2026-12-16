# Search replay (0.8.4)

Run the following from the repository root with an ordinary build of `pg`:

```
python -I bench/perf/test_replay.py
python -I bench/perf/replay.py target/release/pg --json replay.json
```

This is a ranking experiment, **not** the search quality gate in
`quality.py`. It creates a disposable project with `gen.py`, asks the real
`pg find --mcp-result --budget 4000` in a fresh session per question and
uses the order of unique record IDs, including snippets. The generated
index supplies active titles, approximate whole-record costs and direct
wiki links. A second pass simulates a 1,000-token whole-record context on
**both** policies. It skips records that do not fit, rather than splitting
them. It does not reproduce the CLI's own snippet policy; a context miss
does not imply pg failed to find that record.

The candidates combine that list with project IDF over titles, adding a
transposed spelling only if exactly one is in the vocabulary. Weighted
reciprocal-rank fusion, one-hop link diffusion and a title-overlap diversity
penalty (MMR) are selected by training MRR. The search includes doing
nothing; ties keep the original policy. All questions for the same
expected ID, including synthetic typos, are on the same side of the split.
The JSON classifies missed first places and lists every held-out rank loss.
The script does not install a model, change pg's settings or read user
memory.

## Result and decision

Two runs on the same Linux debug build (1,000 notes, 200 errors, 50
decisions; fixture digest `8cd5373b94c80e19f95578f4f54c5ba332704ef5f3acd3c7114feea0a2201c8d`)
gave identical reports. 179 training questions selected k=10, lexical
weight 0.5, no diffusion, no MMR. On the 91 held-out questions:

| Whole-record budget | First | Top five | MRR |
| --- | ---: | ---: | ---: |
| Original order | 75 | 78 | 0.838 |
| Candidate | 78 | 78 | 0.857 |

Across the 270 questions, 8 baseline targets ranked below first, 10
were excluded by the simulated budget and 19 were missing from both
candidate lists. **Keep production ordering unchanged**: one held-out
question lost rank, top-five retrieval did not improve, and this small
synthetic set is not independent evidence on users' queries.
