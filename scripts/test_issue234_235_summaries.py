"""The summaries of docs/evidence/issue234 and issue235, on small made-up runs."""
import contextlib
import importlib.util
import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

EVIDENCE = Path(__file__).resolve().parent.parent / "docs/evidence"


def load(issue, name="summarize.py"):
    spec = importlib.util.spec_from_file_location(issue, EVIDENCE / issue / name)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def summary(issue, files):
    with tempfile.TemporaryDirectory() as out:
        for name, text in files.items():
            (Path(out) / name).write_text(text)
        printed = io.StringIO()
        with contextlib.redirect_stdout(printed):
            load(issue).main(out)
        return printed.getvalue()


def reopen(read_ms=12, single_ms=40, segments=1, small=0, errors=0):
    files = {"host.txt": f"small={small} sealed=100\n"}
    for group, active, ms in [(1000, 15000, 20), (1, 12483, single_ms)]:
        files[f"build-{group}.log"] = f"BUILD ns=1 active_group={group}\nFIXTURE active_bytes=4194384 active_records={active}\n"
        files[f"open-{group}-warm-1.log"] = "".join(
            f"OPEN run={run} cache=warm ns={ms * 10**6 + run} correctness_errors={errors}\n" for run in (1, 2, 3)
        ) + f"OPEN_SUMMARY cache=warm runs=3 p50_ns={ms * 10**6}\n"
    for size, records, scale in [(16777248, 49932, 4), (4194384, 12483, 1)]:
        files[f"split-{size}.log"] = f"END records={records} segments={segments} bytes={size}\nREOPEN ns=1\n" + "".join(
            f"REOPENS run={run} ns=30000000 timed_ns={scale * 40000000} recovery_reads={2 * records + 2} recovery_read_ns={scale * read_ms * 10**6}\n"
            for run in (1, 2, 3)
        )
    return files


class Issue234(unittest.TestCase):
    def test_the_tables_hold_frames_and_the_reads_share(self):
        text = summary("issue234", reopen())
        self.assertIn("| 1000-record groups, 4194384 bytes | warm | 15 | 3 | 20.0 (20.0–20.0) |", text)
        self.assertIn("| 1-record groups, 4194384 bytes | warm | 12,483 | 3 | 40.0 (40.0–40.0) |", text)
        self.assertIn("| 4,194,384 | 12,483 | 3 | 30.0 (30.0–30.0) | 40.0 (40.0–40.0) | 24,968 | 12.0 (12.0–12.0) | 30% |", text)

    def test_the_rule_reads_the_smallest_segment(self):
        self.assertIn("12.0 ms against the rule's 10 ms: read the newest segment in windows.", summary("issue234", reopen()))
        self.assertIn("9.0 ms against the rule's 10 ms: close the issue", summary("issue234", reopen(read_ms=9)))

    def test_the_target(self):
        self.assertIn("against the 50 ms target: met.", summary("issue234", reopen()))
        self.assertIn("against the 50 ms target: missed.", summary("issue234", reopen(single_ms=51)))

    def test_a_small_run_gives_no_verdict(self):
        text = summary("issue234", reopen(small=1))
        self.assertIn("It gives no verdict.", text)
        self.assertNotIn("rule's", text)

    def test_a_second_segment_or_a_failed_check_stops_it(self):
        for bad in (reopen(segments=2), reopen(errors=1)):
            with self.assertRaises(SystemExit):
                summary("issue234", bad)


def flushes(append, rewrite, reserved, small=0):
    """One case at 16 KiB: the p50 in µs of each run of each job."""
    lines = [
        f"layer=sparse rep={rep} FLUSH job={job} bytes=16384 p50_ns={p50 * 1000} p99_ns={p50 * 2000} "
        f"image_allocated_before=0 image_allocated_after={5 * 2**20}\n"
        for job, runs in (("append", append), ("rewrite", rewrite), ("reserved", reserved))
        for rep, p50 in enumerate(runs, 1)
    ]
    return {"host.txt": f"small={small} layers=sparse\n", "results.txt": "".join(lines)}


class Issue235(unittest.TestCase):
    def verdict(self, *jobs):
        return summary("issue235", flushes(*jobs)).splitlines()[-1]

    def test_the_table(self):
        text = summary("issue235", flushes([100, 110, 90], [50, 50, 50], [100, 100, 100]))
        self.assertIn("| sparse | 16 KiB | append | 3 | 100 (90–110) | 200 (180–220) | 1.00 | 5 |", text)
        self.assertIn("| sparse | 16 KiB | rewrite | 3 | 50 (50–50) | 100 (100–100) | 0.50 | 5 |", text)

    def test_the_rule(self):
        self.assertEqual(self.verdict([100] * 3, [95] * 3, [104] * 3), "- sparse, 16 KiB: within 10%.")
        self.assertEqual(
            self.verdict([100] * 3, [50] * 3, [98] * 3), "- sparse, 16 KiB: rewrite faster; reserving is not enough."
        )
        self.assertEqual(self.verdict([100] * 3, [50] * 3, [52] * 3), "- sparse, 16 KiB: rewrite faster; reserving is enough.")
        # A drive that slows down for a whole repetition, then one repetition the other way, then a job other than rewrite that is apart.
        self.assertEqual(
            self.verdict([100, 100, 40], [50, 50, 20], [100, 100, 40]), "- sparse, 16 KiB: rewrite faster; reserving is not enough."
        )
        self.assertEqual(self.verdict([100, 100, 60], [50, 50, 70], [100] * 3), "- sparse, 16 KiB: not clear.")
        self.assertEqual(self.verdict([100] * 3, [100] * 3, [150] * 3), "- sparse, 16 KiB: not clear.")

    def test_a_small_run_gives_no_verdict(self):
        text = summary("issue235", flushes([100], [50], [100], small=1))
        self.assertIn("It gives no verdict.", text)
        self.assertNotIn("faster", text)

    def test_a_missing_run_stops_it(self):
        with self.assertRaises(SystemExit):
            summary("issue235", flushes([100, 100], [50], [100, 100]))


def stepped(mean=70, p99=110, layers=("host", "sparse"), small=0):
    """The step jobs at the rule's two sizes: append's flush is 100 µs, and its p99 too."""
    lines = [
        f"layer={layer} rep={rep} FLUSH job={job} bytes={size} p50_ns={job_mean * 1000} p99_ns={job_p99 * 1000} mean_ns={job_mean * 1000}\n"
        for layer in layers
        for size in (4096, 16384)
        for rep in (1, 2, 3)
        for job, job_mean, job_p99 in (("append", 100, 100), ("step-64", mean, p99))
    ]
    return {"host.txt": f"small={small} layers={' '.join(layers)}\n", "results.txt": "".join(lines)}


class Issue235Steps(unittest.TestCase):
    def test_each_job_runs_on_a_real_file(self):
        fill = load("issue235", "fill-steps.py")
        printed = io.StringIO()
        # macOS has no fdatasync.
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.object(fill.os, "fdatasync", os.fsync, create=True),
            contextlib.redirect_stdout(printed),
        ):
            for job in ("append", "rewrite", "step-64"):
                fill.one(directory, job, "400", "200")  # 80,000 bytes: the step job grows twice
        lines = printed.getvalue().splitlines()
        self.assertEqual([line.split()[1] for line in lines], ["job=append", "job=rewrite", "job=step-64"])

    def test_the_table(self):
        text = summary("issue235", stepped())
        self.assertIn("| sparse | 4,096 | step-64 | 3 | 70 (70–70) | 70 (70–70) | 110 (110–110) | 0.70 | 1.10 |", text)

    def test_the_rule_needs_both_numbers(self):
        self.assertIn("its first half: holds.", summary("issue235", stepped(75, 110)))
        self.assertIn("its first half: fails.", summary("issue235", stepped(76, 110)))
        self.assertIn("its first half: fails.", summary("issue235", stepped(75, 111)))

    def test_no_verdict_without_both_layers_or_from_a_small_run(self):
        for files in (stepped(layers=("host",)), stepped(small=1)):
            text = summary("issue235", files)
            self.assertIn("gives no verdict.", text)
            self.assertNotIn("first half", text)


if __name__ == "__main__":
    unittest.main()
