# Open with one-record groups in the newest segment

Question ([issue 234](https://github.com/ironflowx/segment-log/issues/234)): how long does open take when the newest segment holds one-record groups, and how much of that is its scan's storage calls?

**Method only. No run on a named host yet.** The run fills in the host, the results and a chart.

## Method

[run.sh](run.sh) measures two things on one Linux host, and [summarize.py](summarize.py) writes the tables.

- **Open under the target's conditions** ([PRD](../../prd.md#footprint-and-performance-targets)): 100 sealed segments of 64 MiB, a 4 MiB active segment, every record keyed, a warm page cache. `sealed_probe` builds two logs. Their sealed segments are alike. The active segment holds 15 groups of 1,000 records in one log, as in the M4 gate, and 12,483 groups of one record in the other. 25 warm opens of each, in alternation, then 25 cold opens of each if the run has root. The target is for a warm page cache ([ADR 0050](../../decisions/0050-m4-open-time-gate-uses-a-warm-page-cache.md)), so the cold opens are context.
- **The scan's reads:** `measured_appends_survive_reopen` with one caller writes a log of one segment, at 4, 16 and 60 MiB. Each of 25 runs opens it twice: as it ships, for the time, and with every storage call timed, for the number and the time of the recovery reads. The timers slow the second open, so its total is in a column of its own. With one segment, the frames in the newest segment are the log's records, and the summary fails if there is a second segment.

## Rule set before the run

The issue asks for windowed reads only if the scan takes a large share of the 50 ms target. This record proposes 10 ms, a fifth of the target, for the owner to confirm before the run:

- **The recovery reads of the 4 MiB segment take 10 ms or more at the median:** read the newest segment in windows. That is the recovery path, so it needs the crash cases that the issue lists.
- **Less than 10 ms:** close the issue with this record.

## To run it

```sh
SEGMENT_LOG_EVIDENCE_DIR=/path/on/the/drive docs/evidence/issue234/run.sh OUT_DIR
```

It needs 16 GB on that drive, and `OUT_DIR` outside the repository. `ISSUE234_SMALL=1` checks the tooling in a minute and gives no verdict.

## Rehearsal

Full size without the cold opens, 2026-12-11, in Docker on an M1 Max Mac, on `d1d494d` with this change: 15 minutes. Warm open 43.9 ms (41.8–66.3) with one-record groups and 19.2 ms (16.7–40.0) with 1,000-record groups. The recovery reads of the 4 MiB segment took 25.9 ms (25.4–33.9). A container on a Mac does not settle the question.
