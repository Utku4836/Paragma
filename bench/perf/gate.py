"""Compare two run.py results on one Linux runner and enforce quality floors.

    python -I bench/perf/gate.py base.json candidate.json quality.json
    python -I bench/perf/gate.py base.json candidate.json quality.json --again base2.json candidate2.json

The CI sample is deliberately short. Catch large regressions here; do not
interpret a three-run p95 as a stable quantile or a speedup claim.

A shared runner stalls now and then, in either version. So a time outside its
limit is measured again (--again, both versions), and fails when the same time
of the same command is outside a second time. The limits are the same both
times, and everything but times is judged on every report.
"""
import argparse
import json
from pathlib import Path


def slow(base, candidate):
    """The times outside their limits, by command and quantile."""
    out = {}
    for op in ("open-big", "find-all-big", "write-note", "write-error", "finish", "doctor-big",
               "sleep-big", "read-note", "cold-index-first", "detect-nochange-find"):
        prev, now = base["results"][op], candidate["results"][op]
        if now["n"] != prev["n"] or not now["n"]:
            raise SystemExit("invalid sample count: " + op)
        for key, factor, slack in (("p50", 1.50, 35), ("p95", 2.50, 100)):
            limit = prev[key] * factor + slack
            if not 0 < now[key] <= limit:
                out[op, key] = f"{op} {key}: {now[key]} ms outside (0, {limit:.1f}]"
    return out


def problems(base, candidate, quality):
    if base["digest"] != candidate["digest"] or not base["digest"]:
        yield "different fixture digests"
    if (base["runs"], base["heavy_runs"]) != (candidate["runs"], candidate["heavy_runs"]):
        yield "different run counts"
    if quality["version"] != candidate["version"]:
        yield "quality report is for another version"
    if base["machine"]["cpu"] != candidate["machine"]["cpu"]:
        yield "different CPUs"
    checks = candidate["checks"]
    if not checks["find_after_cold_rebuild_ok"]:
        yield "cold rebuild lost search"
    for key in ("changed_1_found", "changed_50_found", "branch_switch_found", "branch_switch_gone",
                "commit_found", "delete20_gone", "restored_found"):
        if not checks["detection"][key]:
            yield "detection: " + key
    for key in ("archive_after_writes_autonomy_off", "archive_big_after_all_commands_autonomy_off", "archive_final"):
        if checks[key]:
            yield "unexpected autonomous writes: " + key
    health = candidate["maintenance"]
    if health["outdated_missed"] or health["current_flagged_wrongly"] or health["outdated_found"] < 125:
        yield "maintenance labels changed"
    for scope in ("big", "small"):
        if candidate["brief_tokens"][scope] > base["brief_tokens"][scope] * 1.15 + 32:
            yield "brief grew: " + scope
    summary = quality["ids"]["summary"]["all"]
    facts = quality["facts"]
    if summary["n"] != 195 or summary["top1"] < 163 or summary["top5"] < 167 or summary["found"] < 174:
        yield "retrieval below the 0.8.1 floor"
    if (facts["facts_total"], facts["held_total"], facts["absent_total"]) != (168, 35, 9):
        yield "fact fixture changed"
    if facts["facts_found"] < 151 or facts["held_found"] < 29 or facts["absent_quiet"] < 8:
        yield "fact recall or absent-query precision below the 0.8.1 floor"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", nargs=3, type=Path)
    parser.add_argument("--again", nargs=2, type=Path, metavar="REPORT", help="both versions measured a second time")
    args = parser.parse_args()
    base, candidate, quality = (json.loads(p.read_text(encoding="utf-8")) for p in args.reports)
    failed = list(problems(base, candidate, quality))
    times = slow(base, candidate)
    if args.again:
        base, candidate = (json.loads(p.read_text(encoding="utf-8")) for p in args.again)
        failed += problems(base, candidate, quality)
        second = slow(base, candidate)
        times = {k: f"{v}; again: {second[k]}" for k, v in times.items() if k in second}
    if failed or times:
        raise SystemExit("\n".join([*failed, *times.values()]))
    print("Performance, recovery, change detection and retrieval checks passed.")
