#!/usr/bin/env python3
"""The flush of a file that grows in steps, beside a plain append and a rewrite (ADR 0080).

    fill-steps.py DIR [WRITES] [RUNS]        every job at every size, as a table of medians
    fill-steps.py DIR JOB BYTES WRITES       one job, as a FLUSH line for run.sh and summarize.py

DIR is on the file system under test: ext4 or XFS, on Linux. Each job writes a group of one size at
the next position, then calls fdatasync, WRITES times:

    append    to the end of the file, as the writer does today
    rewrite   over blocks that were written and flushed before
    step-N    as append when the group passes the end of the file, with zeros after it up to the
              next N KiB in the same write, and over those zeros otherwise

The jobs of the table run one after another, RUNS times.
"""
import os
import re
import statistics
import sys
import time

GROUPS = [400, 4096, 16384, 32768, 65536, 131072, 262144]
STEPS = [64, 128, 256, 1024]


def flushes(path, job, size, writes):
    """Each write's flush, in µs and sorted, and the mean time of the writes before them."""
    payload = b"\xa5" * size
    step = int(job.split("-")[1]) << 10 if "-" in job else 0
    if os.path.exists(path):
        os.remove(path)
    file = os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL)
    if job == "rewrite":
        for at in range(0, size * writes, 1 << 20):
            os.pwrite(file, b"\x5a" * (1 << 20), at)
    os.fsync(file)
    os.sync()
    time.sleep(0.2)
    before = os.fstat(file).st_size
    position, filled, times, writing = 0, 0, [], 0
    for _ in range(writes):
        data, end = payload, position + size
        if step and end > filled:
            filled = -(-end // step) * step
            data = payload + bytes(filled - end)
        began = time.perf_counter_ns()
        assert os.pwrite(file, data, position) == len(data)
        started = time.perf_counter_ns()
        os.fdatasync(file)
        times.append((time.perf_counter_ns() - started) / 1000)
        writing += started - began
        position = end
    # A rewrite must not grow the file. The other jobs end where they wrote last.
    assert os.fstat(file).st_size == (before if job == "rewrite" else max(position, filled))
    os.close(file)
    os.remove(path)
    return sorted(times), writing / writes / 1000


def one(directory, job, size, writes):
    if job not in ("append", "rewrite") and not re.fullmatch(r"step-[1-9]\d*", job):
        sys.exit(f"fill-steps.py: unknown job {job}")
    times, writing = flushes(os.path.join(directory, "fill-steps.dat"), job, int(size), int(writes))
    print(
        f"FLUSH job={job} bytes={size} writes={writes} mean_ns={statistics.fmean(times) * 1000:.0f} "
        f"p50_ns={times[len(times) // 2] * 1000:.0f} p99_ns={times[len(times) * 99 // 100] * 1000:.0f} "
        f"max_ns={times[-1] * 1000:.0f} write_mean_ns={writing * 1000:.0f}"
    )


def main(directory, writes=2000, runs=3):
    path = os.path.join(directory, "fill-steps.dat")
    jobs = ["append", "rewrite"] + [f"step-{step}" for step in STEPS]
    print("| Group bytes | Job | Mean µs | p50 µs | p99 µs | Mean against append |\n| --- | --- | --- | --- | --- | --- |")
    for size in GROUPS:
        found = {job: [] for job in jobs}
        for _ in range(int(runs)):
            for job in jobs:
                times, _ = flushes(path, job, size, int(writes))
                found[job].append((statistics.fmean(times), times[len(times) // 2], times[len(times) * 99 // 100]))
        medians = {job: [statistics.median(column) for column in zip(*rows)] for job, rows in found.items()}
        for job, (mean, p50, p99) in medians.items():
            print(f"| {size:,} | {job} | {mean:.0f} | {p50:.0f} | {p99:.0f} | {mean / medians['append'][0]:.2f} |", flush=True)


if __name__ == "__main__":
    if not 2 <= len(sys.argv) <= 5:
        sys.exit(__doc__)
    (one if len(sys.argv) == 5 else main)(*sys.argv[1:])
