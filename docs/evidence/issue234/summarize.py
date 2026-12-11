#!/usr/bin/env python3
"""Tables of an issue 234 run: usage summarize.py OUT_DIR (the output of run.sh)."""
import re
import statistics
import sys
from pathlib import Path

TARGET_MS = 50
SHARE_MS = 10  # the rule in README.md, set before the run


def lines(path, prefix):
    """The `name=value` fields of each line that starts with `prefix`."""
    found = [dict(re.findall(r"(\w+)=(\S+)", l)) for l in path.read_text().splitlines() if l.startswith(prefix + " ")]
    if not found:
        raise SystemExit(f"{path}: no {prefix} line")
    return found


def ms(values):
    values = [int(v) / 1e6 for v in values]
    return statistics.median(values), f"{statistics.median(values):.1f} ({min(values):.1f}–{max(values):.1f})"


def opens(out):
    rows = ["| Active segment | Cache | Frames | Opens | Open ms |", "| --- | --- | --- | --- | --- |"]
    medians = {}
    for group in (1000, 1):
        (fixture,) = lines(out / f"build-{group}.log", "FIXTURE")
        frames, rest = divmod(int(fixture["active_records"]), group)
        if rest:
            raise SystemExit(f"build-{group}.log: {rest} records are in no {group}-record group")
        for cache in ("warm", "cold"):
            runs = [r for p in sorted(out.glob(f"open-{group}-{cache}-*.log")) for r in lines(p, "OPEN")]
            if not runs:
                continue
            if any(r["correctness_errors"] != "0" for r in runs):
                raise SystemExit(f"open-{group}-{cache}: an open failed its checks")
            medians[group, cache], text = ms(r["ns"] for r in runs)
            rows.append(f"| {group}-record groups, {fixture['active_bytes']} bytes | {cache} | {frames:,} | {len(runs)} | {text} |")
    return rows, medians


def splits(out):
    rows = [
        "| Segment bytes | Frames | Opens | Open ms | Timed open ms | Scan reads | Scan reads ms | Share of the timed open |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    reads_ms = {}
    for path in sorted(out.glob("split-*.log"), key=lambda p: int(p.stem.split("-")[1])):
        (end,) = lines(path, "END")
        if end["segments"] != "1":
            raise SystemExit(f"{path}: {end['segments']} segments, so its frames are not all in the newest")
        runs = lines(path, "REOPENS")
        (reads,) = {r["recovery_reads"] for r in runs}
        reads_ms[int(end["bytes"])], text = ms(r["recovery_read_ns"] for r in runs)
        share = statistics.median(int(r["recovery_read_ns"]) / int(r["timed_ns"]) for r in runs)
        rows.append(
            f"| {int(end['bytes']):,} | {int(end['records']):,} | {len(runs)} | {ms(r['ns'] for r in runs)[1]} "
            f"| {ms(r['timed_ns'] for r in runs)[1]} | {int(reads):,} | {text} | {share:.0%} |"
        )
    return rows, reads_ms


def main(out):
    out = Path(out)
    open_rows, medians = opens(out)
    split_rows, reads_ms = splits(out)
    smallest = reads_ms[min(reads_ms)]
    single = medians[1, "warm"]
    print("## Open under the target's conditions\n", *open_rows, "", sep="\n")
    print("## The scan's reads, one segment\n", *split_rows, "", sep="\n")
    print("Medians, with the range.\n")
    if "small=1 " in (out / "host.txt").read_text():
        print("A small run checks the tooling. It gives no verdict.")
        return
    print(f"- One-record groups, warm: {single:.1f} ms against the {TARGET_MS} ms target: {'met' if single <= TARGET_MS else 'missed'}.")
    print(
        f"- Scan reads of the smallest segment: {smallest:.1f} ms against the rule's {SHARE_MS} ms: "
        f"{'read the newest segment in windows' if smallest >= SHARE_MS else 'close the issue with the record'}."
    )


if __name__ == "__main__":
    main(*sys.argv[1:])
