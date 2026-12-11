#!/usr/bin/env python3
"""The flush of a file that grows in steps, beside a plain append and a rewrite (ADR 0080).

    fill-steps.py DIR [WRITES] [RUNS]

DIR is on the file system under test: ext4 or XFS, on Linux. Each job writes a group of one size at
the next position, then calls fdatasync, WRITES times:

    append    to the end of the file, as the writer does today
    rewrite   over blocks that were written and flushed before
    step-N    as append when the group passes the end of the file, with zeros after it up to the
              next N KiB in the same write, and over those zeros otherwise

The jobs run in rotation, RUNS times. Prints the medians of the runs.
"""
import os
import statistics
import sys
import time

GROUPS = [400, 4096, 16384, 32768, 65536, 131072, 262144]
STEPS = [64, 128, 256, 1024]


def flushes(path, job, size, writes):
    """Each write's flush, in µs."""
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
    position, filled, times = 0, 0, []
    for _ in range(writes):
        data, end = payload, position + size
        if step and end > filled:
            filled = -(-end // step) * step
            data = payload + bytes(filled - end)
        assert os.pwrite(file, data, position) == len(data)
        started = time.perf_counter_ns()
        os.fdatasync(file)
        times.append((time.perf_counter_ns() - started) / 1000)
        position = end
    os.close(file)
    os.remove(path)
    return sorted(times)


def main(directory, writes=2000, runs=3):
    path = os.path.join(directory, "fill-steps.dat")
    jobs = ["append", "rewrite"] + [f"step-{step}" for step in STEPS]
    print("| Group bytes | Job | Mean µs | p50 µs | p99 µs | Mean against append |\n| --- | --- | --- | --- | --- | --- |")
    for size in GROUPS:
        found = {job: [] for job in jobs}
        for _ in range(int(runs)):
            for job in jobs:
                times = flushes(path, job, size, int(writes))
                found[job].append((statistics.fmean(times), times[len(times) // 2], times[len(times) * 99 // 100]))
        medians = {job: [statistics.median(column) for column in zip(*rows)] for job, rows in found.items()}
        for job, (mean, p50, p99) in medians.items():
            print(f"| {size:,} | {job} | {mean:.0f} | {p50:.0f} | {p99:.0f} | {mean / medians['append'][0]:.2f} |", flush=True)


if __name__ == "__main__":
    if not 2 <= len(sys.argv) <= 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
