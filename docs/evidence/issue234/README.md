# Open with one-record groups in the newest segment

Question ([issue 234](https://github.com/ironflowx/segment-log/issues/234)): how long does open take when the newest segment holds one-record groups, and how much of that is its scan's storage calls?

**After the fix, open meets the target: 31.9 ms against 50 ms, the same as with 1,000-record groups. Before it, open missed the target at 149 ms, because the scan's reads took 117 ms, so the rule said to read the newest segment in windows. [#283](https://github.com/ironflowx/segment-log/pull/283) did that.**

## After the fix

Hetzner auction #3131427, 2026-12-11, cancelled the same day: EPYC 7502P (32 cores, 64 threads), 128 GB, Debian 12 (6.1.0-56-amd64), with the kernel's default CPU mitigations. `/tmp` is ext4 (`rw,noatime`) on a Samsung PM983 `MZQLB1T9HAJR-00007` (1.92 TB), firmware `EDA5502Q`, with no volatile write cache. Debian is on the other drive, of the same model. `scripts/m7-session.sh bootstrap` set it up unchanged. rustc 1.100.1. `main` at `907d0ac`, which holds #283. Medians, with the range.

| Commit | Active segment | Cache | Frames | Opens | Open ms |
| --- | --- | --- | --- | --- | --- |
| `907d0ac` | 1000-record groups, 4440696 bytes | warm | 15 | 25 | 31.0 (27.9–74.4) |
| `907d0ac` | 1000-record groups, 4440696 bytes | cold | 15 | 25 | 88.8 (87.2–111.2) |
| `907d0ac` | 1-record groups, 4194384 bytes | warm | 12,483 | 25 | 31.9 (30.0–73.0) |
| `907d0ac` | 1-record groups, 4194384 bytes | cold | 12,483 | 25 | 89.3 (86.6–108.2) |

The next table is from logs with no sealed segment, so its opens load no key filters and take less time: 4.1 ms at 4 MiB, not 31.9 ms.

| Segment bytes | Frames | Opens | Open ms | Timed open ms | Scan reads | Scan reads ms | Share of the timed open |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 4,194,384 | 12,483 | 25 | 4.1 (4.0–6.1) | 4.1 (4.1–6.3) | 65 | 0.8 (0.8–1.2) | 20% |
| 16,777,248 | 49,932 | 25 | 14.7 (14.6–15.0) | 14.7 (14.7–14.9) | 257 | 3.0 (3.0–3.1) | 21% |
| 62,914,752 | 187,246 | 25 | 58.4 (57.2–59.4) | 59.0 (57.5–60.2) | 961 | 12.1 (12.0–12.2) | 20% |

The scan of the 4 MiB segment now makes 65 reads in 0.8 ms, where it made 24,968 in 117 ms. The windows serve the other sizes in the same way: a 60 MiB segment opens in 58 ms, where it took 1.7 s.

## Before the fix

### Host

Hetzner auction #3131653, 2026-12-11, cancelled the same day: EPYC 7502P (32 cores, 64 threads), 128 GB, Debian 12 (6.1.0-56-amd64), with the kernel's default CPU mitigations. `/tmp` is ext4 (`rw,noatime`) on a Samsung PM983 `MZQLB960HAJR-00007`, firmware `EDA5502Q`, with no volatile write cache. `scripts/m7-session.sh bootstrap` set it up, changed to put Debian on the second drive, a PM963. Commit `4faf645`, rustc 1.100.1.

### Results

![Median times on one scale. The whole open takes 32.0 ms with 1,000-record groups in the newest 4 MiB, and 149.2 ms with one-record groups, against a target of 50 ms or less. The reads of the one-record segment alone take 106.4 ms when the file is opened and closed for each read, 14.9 ms with the file kept open, and 0.5 ms in 64 KiB windows.](../../images/open-one-record-groups.svg)

[chart.py](chart.py) draws it from the tables below. Medians, with the range.

| Active segment | Cache | Frames | Opens | Open ms |
| --- | --- | --- | --- | --- |
| 1000-record groups, 4440696 bytes | warm | 15 | 25 | 32.0 (28.5–75.1) |
| 1000-record groups, 4440696 bytes | cold | 15 | 25 | 87.9 (85.6–108.8) |
| 1-record groups, 4194384 bytes | warm | 12,483 | 25 | 149.2 (145.1–186.9) |
| 1-record groups, 4194384 bytes | cold | 12,483 | 25 | 206.6 (205.3–223.1) |

With one-record groups the same 4 MiB opens 4.7 times slower, and the difference is the time of the recovery reads.

The next table is from logs with no sealed segment, so its opens load no key filters and take less time: 120 ms at 4 MiB, not 149 ms.

| Segment bytes | Frames | Opens | Open ms | Timed open ms | Scan reads | Scan reads ms | Share of the timed open |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 4,194,384 | 12,483 | 25 | 120.1 (119.6–122.4) | 128.1 (127.5–128.9) | 24,968 | 117.0 (116.0–117.4) | 91% |
| 16,777,248 | 49,932 | 25 | 484.1 (482.4–485.2) | 519.6 (516.2–521.8) | 99,866 | 473.0 (469.8–474.5) | 91% |
| 62,914,752 | 187,246 | 25 | 1740.2 (1733.7–1808.7) | 1864.8 (1857.1–1934.7) | 374,494 | 1691.9 (1682.6–1762.9) | 91% |

Open grows with the frames in the newest segment. A segment of one-record groups just below the 64 MiB roll size takes 1.7 s.

#### Where a read's time goes

A small C program read the 4 MiB segment frame by frame, as the scan does, 25 times each way. It decodes nothing.

| Reads | Number | Time ms |
| --- | --- | --- |
| Open, read and close for each read, as real storage does today | 24,968 | 106.4 (105.4–120.8) |
| One handle, two reads for each frame | 24,968 | 14.9 (14.8–15.7) |
| One handle, 64 KiB windows | 65 | 0.5 (0.3–0.6) |

Most of the cost is the open and the close. One kept handle would remove about 91 ms, and windows about 106 ms. The `performance` CPU governor gave the same times as the default `schedutil`, here and in the timed reopens.

## Method

[run.sh](run.sh) measures two things on one Linux host, and [summarize.py](summarize.py) writes the tables.

- **Open under the target's conditions** ([PRD](../../prd.md#footprint-and-performance-targets)): 100 sealed segments of 64 MiB, a 4 MiB active segment, every record keyed, a warm page cache. `sealed_probe` builds two logs. Their sealed segments are alike. The active segment holds 15 groups of 1,000 records in one log, as in the M4 gate, and 12,483 groups of one record in the other. 25 warm opens of each, in alternation, then 25 cold opens of each if the run has root. The target is for a warm page cache ([ADR 0050](../../decisions/0050-m4-open-time-gate-uses-a-warm-page-cache.md)), so the cold opens are context.
- **The scan's reads:** `measured_appends_survive_reopen` with one caller writes a log of one segment, at 4, 16 and 60 MiB. Each of 25 runs opens it twice: as it ships, for the time, and with every storage call timed, for the number and the time of the recovery reads. The timers slow the second open, so its total is in a column of its own. With one segment, the frames in the newest segment are the log's records, and the summary fails if there is a second segment.

## Rule set before the run

The issue asks for windowed reads only if the scan takes a large share of the 50 ms target. The owner set "large" at 10 ms, a fifth of the target, on 2026-12-11:

- **The recovery reads of the 4 MiB segment take 10 ms or more at the median:** read the newest segment in windows. That is the recovery path, so it needs the crash cases that the issue lists.
- **Less than 10 ms:** close the issue with this record.

## To run it

```sh
SEGMENT_LOG_EVIDENCE_DIR=/path/on/the/drive docs/evidence/issue234/run.sh OUT_DIR
```

It needs 16 GB on that drive, and `OUT_DIR` outside the repository. `ISSUE234_SMALL=1` checks the tooling in a minute and gives no verdict.

## Rehearsal

Full size without the cold opens, 2026-12-11, in Docker on an M1 Max Mac, on `d1d494d` with this change: 15 minutes. Warm open 43.9 ms (41.8–66.3) with one-record groups and 19.2 ms (16.7–40.0) with 1,000-record groups. The recovery reads of the 4 MiB segment took 25.9 ms (25.4–33.9). A container on a Mac does not settle the question.
