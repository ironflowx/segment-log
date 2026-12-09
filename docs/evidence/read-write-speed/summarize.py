#!/usr/bin/env python3
"""Tables of one run.sh capture: usage summarize.py OUTPUT_DIRECTORY.

A cell is the median of one build's runs, with their range. The last column divides the two
medians so that a figure above 1 means the head is faster: head over base for a rate, base over
head for a time.
"""
import glob
import re
import statistics
import sys

out = sys.argv[1]
MS = 1e-6


def value(path, start, name):
    """The field `name=` of the first line of `path` that begins with `start`."""
    for line in open(path):
        if line.startswith(start):
            found = re.search(rf"\b{name}=([0-9.]+)", line)
            if found:
                return float(found[1])
    raise SystemExit(f"{path}: no '{start}' line with {name}")


def phase_ns(path, name):
    """The elapsed time of one growth_probe phase."""
    for line in open(path):
        fields = line.strip().split(",")
        if fields[0] == name:
            return float(fields[5])
    raise SystemExit(f"{path}: no phase {name}")


def runs(case, side, read):
    paths = sorted(glob.glob(f"{out}/{case}-{side}-[1-9].log"))
    if not paths:
        raise SystemExit(f"no runs of {case} for {side}")
    return [read(path) for path in paths]


def cell(values, scale, digits):
    values = [v * scale for v in values]
    middle, low, high = statistics.median(values), min(values), max(values)
    return f"{middle:,.{digits}f} ({low:,.{digits}f}–{high:,.{digits}f})"


def table(title):
    print(f"\n## {title}\n\n| Case | Base | Head | Head against base |\n|---|---|---|---|")


def row(label, case, read, scale=1.0, digits=1, compare="rate"):
    base, head = (runs(case, side, read) for side in ("base", "head"))
    b, h = statistics.median(base), statistics.median(head)
    ratio = {"rate": h / b, "time": b / h, None: None}[compare]
    faster = "—" if ratio is None else f"{ratio:.2f}×"
    print(f"| {label} | {cell(base, scale, digits)} | {cell(head, scale, digits)} | {faster} |")


def appends(case):
    row("records/s", case, lambda p: value(p, "APPEND ", "records_per_second"), digits=0)
    for q in ("p50", "p99"):
        row(f"{q} ms", case, lambda p: value(p, "METRIC append_ns", q), MS, 3, "time")
    row("records a group, p50", case, lambda p: value(p, "METRIC group_submits", "p50"), 1, 0, None)
    row("group flush p50 ms", case, lambda p: value(p, "METRIC group_fdatasync_ns", "p50"), MS, 3, None)
    share = lambda p: 100 * value(p, "STORAGE kind=Group.SyncData", "sum_ns") / value(p, "APPEND ", "elapsed_ns")
    row("group flushes, % of the run", case, share, 1, 1, None)


table("Checksum alone, GB/s")
for length in (280, 1 << 20):
    row(f"{length:,} bytes", "crc", lambda p: value(p, f"CRC bytes={length} ", "gb_per_s"), digits=2)

for title, name, digits, compare in (
    ("Reads, records/s", "records_per_s", 0, "rate"),
    ("Reads, p50 µs a call", "p50_us", 1, "time"),
    ("Reads, p99 µs a call", "p99_us", 1, "time"),
):
    table(title)
    for log in ("big", "single", "newest"):
        for pattern in ("scan", "random"):
            for batch in (1, 100, 1000):
                case = f"read-{log}-{pattern}-{batch}"
                row(f"{log}, {pattern}, {batch:,}", case, lambda p: value(p, "READ ", name), 1, digits, compare)

for case, callers in (("c1000", "1,000 callers"), ("c16", "16 callers"), ("c1", "1 caller")):
    table(f"Appends on the drive, closed loop, {callers}")
    appends(f"append-{case}")

table("Appends on the drive, 1,000 callers paced at 50,000 records/s")
appends("append-paced")
# ADR 0045's bound: linger plus twice the device's flush p99, both from the same run.
within = lambda p: value(p, "METRIC append_ns", "p99") <= 1e6 + 2 * value(p, "METRIC device_fdatasync_ns", "p99")
for side in ("base", "head"):
    met = runs("append-paced", side, within)
    print(f"\n{side}: {sum(met)} of {len(met)} paced runs within the ADR 0045 bound")

table("Without the flush: tmpfs in a Linux container")
row("pipelined build of 3,000,000 records, s", "noflush-build", lambda p: value(p, "ELAPSED", "seconds"), 1, 2, "time")
for streams in (1000, 100000):
    row(
        f"2,000 groups of 100 records over {streams:,} streams, ms",
        f"noflush-streams{streams}",
        lambda p: phase_ns(p, "append_and_release_caller"),
        MS,
        1,
        "time",
    )
row("closed loop, 1,000 callers, records/s", "noflush-c1000", lambda p: value(p, "APPEND ", "records_per_second"), digits=0)
for q in ("p50", "p99"):
    row(f"closed loop, 1,000 callers, {q} ms", "noflush-c1000", lambda p: value(p, "METRIC append_ns", q), MS, 3, "time")
