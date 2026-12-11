#!/usr/bin/env python3
"""Tables of an issue 235 run: usage summarize.py OUT_DIR (the output of run.sh)."""
import re
import statistics
import sys
from pathlib import Path

JOBS = ("append", "rewrite", "reserved")
MARGIN = 0.10  # the issue's rule: within 10% of each other


def us(values):
    values = [v / 1000 for v in values]
    return f"{statistics.median(values):.0f} ({min(values):.0f}–{max(values):.0f})"


def compare(runs):
    """What the p50 of the runs of each job says, by the rule in README.md."""
    # One repetition runs the three jobs in a row, so a drive that slows down later slows all three.
    p50 = {job: [r["p50_ns"] for r in sorted(runs[job], key=lambda r: r["rep"])] for job in JOBS}
    median = {job: statistics.median(p50[job]) for job in JOBS}
    if max(median.values()) <= min(median.values()) * (1 + MARGIN):
        return "within 10%"

    if not all(r < a * (1 - MARGIN) for r, a in zip(p50["rewrite"], p50["append"])):
        return "not clear"
    return "rewrite faster; reserving is " + ("enough" if within(median["reserved"], median["rewrite"]) else "not enough")


def within(a, b):
    return max(a, b) <= min(a, b) * (1 + MARGIN)


def main(out):
    cases = {}
    for line in (Path(out) / "results.txt").read_text().splitlines():
        run = dict(re.findall(r"(\w+)=(\S+)", line))
        numbers = {k: int(v) for k, v in run.items() if k not in ("layer", "job")}
        cases.setdefault((run["layer"], numbers["bytes"]), {}).setdefault(run["job"], []).append(numbers)
    print("| Layer | Write | Job | Runs | Flush p50 µs | Flush p99 µs | p50 against append | Image grew MiB |")
    print("| --- | --- | --- | --- | --- | --- | --- | --- |")
    verdicts = []
    for (layer, size), runs in cases.items():
        counts = {job: len(runs.get(job, [])) for job in JOBS}
        if len(set(counts.values())) != 1:
            raise SystemExit(f"{layer} at {size} bytes: the jobs have different run counts {counts}")
        base = statistics.median(r["p50_ns"] for r in runs["append"])
        for job in JOBS:
            grew = [
                (r["image_allocated_after"] - r["image_allocated_before"]) / 2**20
                for r in runs[job]
                if "image_allocated_before" in r
            ]
            ratio = statistics.median(r["p50_ns"] for r in runs[job]) / base
            print(
                f"| {layer} | {size // 1024} KiB | {job} | {counts[job]} | {us([r['p50_ns'] for r in runs[job]])} "
                f"| {us([r['p99_ns'] for r in runs[job]])} | {ratio:.2f} | {f'{statistics.median(grew):.0f}' if grew else '–'} |"
            )
        verdicts.append(f"- {layer}, {size // 1024} KiB: {compare(runs)}.")
    if "small=1 " in (Path(out) / "host.txt").read_text():
        verdicts = ["A small run checks the tooling. It gives no verdict."]
    print("\nMedians of the runs, with the range.\n", *verdicts, sep="\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
