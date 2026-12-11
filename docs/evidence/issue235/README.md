# Flush cost on a growing file

Question ([issue 235](https://github.com/ironflowx/segment-log/issues/235)): does a group flush cost more because the segment file grows with every append?

**Yes. On both deployments a flush of rewritten blocks takes 0.25 to 0.57 of the time of a flush that grows the file. Reserving space does not help. The rule says to write an ADR for segments that are written before use.**

## Host

Hetzner auction #3131653, 2026-12-11, cancelled the same day: EPYC 7502P (32 cores, 64 threads), 128 GB, Debian 12 (6.1.0-56-amd64), with the kernel's default CPU mitigations. `/tmp` is ext4 (`rw,noatime`) on a Samsung PM983 `MZQLB960HAJR-00007`, firmware `EDA5502Q`, with no volatile write cache. `scripts/m7-session.sh bootstrap` set it up, changed to put Debian on the second drive, a PM963. Commit `4faf645`, rustc 1.100.1.

The guest is the ADR 0059 stack: Firecracker v1.18.0, kernel 6.1.155, ext4 `rw,relatime,errors=remount-ro`. `fio` is 3.33 on the host.

## Results

![The median flush after a write, for a growing file and for blocks written before. In process: 114 against 29 µs at 16 KiB, and 330 against 187 µs at 256 KiB. In the guest on a new volume image: 489 against 136 µs, and 1,499 against 750 µs. In the guest on an image written before: 375 against 134 µs, and 717 against 815 µs.](../../images/flush-growing-file.svg)

[chart.py](chart.py) draws it from the table below. Medians of the runs, with the range.

| Layer | Write | Job | Runs | Flush p50 µs | Flush p99 µs | p50 against append | Image grew MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| host | 16 KiB | append | 5 | 114 (107–119) | 151 (138–155) | 1.00 | – |
| host | 16 KiB | rewrite | 5 | 29 (28–29) | 36 (35–36) | 0.25 | – |
| host | 16 KiB | reserved | 5 | 108 (108–109) | 127 (126–134) | 0.95 | – |
| host | 256 KiB | append | 5 | 330 (313–334) | 375 (350–383) | 1.00 | – |
| host | 256 KiB | rewrite | 5 | 187 (177–189) | 200 (187–226) | 0.57 | – |
| host | 256 KiB | reserved | 5 | 322 (317–322) | 362 (354–375) | 0.98 | – |
| sparse | 16 KiB | append | 5 | 489 (481–498) | 635 (627–643) | 1.00 | 377 |
| sparse | 16 KiB | rewrite | 5 | 136 (134–138) | 257 (253–264) | 0.28 | 313 |
| sparse | 16 KiB | reserved | 5 | 469 (461–477) | 627 (618–635) | 0.96 | 377 |
| sparse | 256 KiB | append | 5 | 1499 (1466–1499) | 1892 (1778–1958) | 1.00 | 1064 |
| sparse | 256 KiB | rewrite | 5 | 750 (494–831) | 995 (709–1090) | 0.50 | 1000 |
| sparse | 256 KiB | reserved | 5 | 1499 (1483–1516) | 1876 (1843–1958) | 1.00 | 1063 |
| written | 16 KiB | append | 5 | 375 (371–375) | 537 (489–537) | 1.00 | 0 |
| written | 16 KiB | rewrite | 5 | 134 (134–138) | 257 (218–261) | 0.36 | 0 |
| written | 16 KiB | reserved | 5 | 350 (350–354) | 498 (494–506) | 0.93 | 0 |
| written | 256 KiB | append | 5 | 717 (709–741) | 922 (897–1139) | 1.00 | 0 |
| written | 256 KiB | rewrite | 5 | 815 (709–848) | 1090 (963–1106) | 1.14 | 0 |
| written | 256 KiB | reserved | 5 | 733 (709–799) | 1171 (1028–1401) | 1.02 | 0 |

- **Host and sparse, the layers that decide:** rewrite is faster in every repetition, at both sizes. Reserved space is within 5% of append.
- **Written, 256 KiB:** rewrite gains nothing (0.98 to 1.17 of append in each repetition). Writing the image before use already brings append from 1,499 to 717 µs there. At 16 KiB it brings append from 489 to 375 µs, and rewrite is still at 134 µs. So the guest pays twice, once on each file system, and the exception in the rule does not apply.

## What the numbers do not say

- **The gain for an append.** A flush is one part of it. With the default linger of 1 ms, the 85 µs saved on a 16 KiB flush on the host is a small share. With zero linger and one caller, each append waits for one flush, and the share is large.
- **The cost of writing a segment before use.** These jobs do not count that time or that wear. Every byte of the log would be written twice.
- **Other drives.** This one has no volatile write cache, so a flush costs it little.

## Growing in steps: a first look

[ADR 0080](../../decisions/0080-a-flush-that-grows-the-segment-grows-it-by-a-step.md) proposes that a flush which grows the file grows it by a step: the group, then zeros up to the next multiple of the step, in one write. The groups after it go over the zeros. Two checks on a Mac show the direction. **They are not a verdict.** The ADR asks for a run on a named Linux host.

**The flush.** [fill-steps.py](fill-steps.py), 4,000 writes a job, 5 runs, medians. 2026-12-11, in Docker Desktop 4.102.0 on an M1 Max with macOS 27.2.1: ext4 on the Docker virtual machine's disk, kernel 7.0.14. Nobody checked what a flush reaches below that disk. The host was not isolated.

```sh
python3 docs/evidence/issue235/fill-steps.py DIRECTORY 4000 5
```

| Group bytes | Job | Mean µs | p50 µs | p99 µs | Mean against append |
| --- | --- | --- | --- | --- | --- |
| 400 | append | 270 | 266 | 444 | 1.00 |
| 400 | rewrite | 71 | 65 | 134 | 0.26 |
| 400 | step-64 | 75 | 71 | 156 | 0.28 |
| 400 | step-128 | 72 | 67 | 148 | 0.27 |
| 400 | step-256 | 73 | 72 | 139 | 0.27 |
| 400 | step-1024 | 73 | 70 | 137 | 0.27 |
| 4,096 | append | 323 | 322 | 465 | 1.00 |
| 4,096 | rewrite | 73 | 71 | 136 | 0.23 |
| 4,096 | step-64 | 90 | 73 | 416 | 0.28 |
| 4,096 | step-128 | 84 | 73 | 434 | 0.26 |
| 4,096 | step-256 | 79 | 72 | 392 | 0.25 |
| 4,096 | step-1024 | 78 | 69 | 147 | 0.24 |
| 16,384 | append | 326 | 324 | 459 | 1.00 |
| 16,384 | rewrite | 77 | 77 | 141 | 0.24 |
| 16,384 | step-64 | 143 | 82 | 446 | 0.44 |
| 16,384 | step-128 | 109 | 83 | 431 | 0.33 |
| 16,384 | step-256 | 92 | 75 | 429 | 0.28 |
| 16,384 | step-1024 | 83 | 74 | 521 | 0.25 |
| 32,768 | append | 314 | 316 | 443 | 1.00 |
| 32,768 | rewrite | 78 | 79 | 141 | 0.25 |
| 32,768 | step-64 | 207 | 176 | 454 | 0.66 |
| 32,768 | step-128 | 143 | 84 | 456 | 0.45 |
| 32,768 | step-256 | 113 | 86 | 437 | 0.36 |
| 32,768 | step-1024 | 90 | 80 | 520 | 0.29 |
| 65,536 | append | 327 | 330 | 452 | 1.00 |
| 65,536 | rewrite | 82 | 83 | 143 | 0.25 |
| 65,536 | step-64 | 330 | 328 | 447 | 1.01 |
| 65,536 | step-128 | 211 | 189 | 451 | 0.64 |
| 65,536 | step-256 | 150 | 88 | 456 | 0.46 |
| 65,536 | step-1024 | 104 | 79 | 552 | 0.32 |
| 131,072 | append | 357 | 350 | 484 | 1.00 |
| 131,072 | rewrite | 96 | 98 | 159 | 0.27 |
| 131,072 | step-64 | 351 | 348 | 479 | 0.98 |
| 131,072 | step-128 | 357 | 350 | 476 | 1.00 |
| 131,072 | step-256 | 230 | 192 | 477 | 0.64 |
| 131,072 | step-1024 | 137 | 91 | 583 | 0.38 |
| 262,144 | append | 386 | 378 | 500 | 1.00 |
| 262,144 | rewrite | 121 | 113 | 182 | 0.31 |
| 262,144 | step-64 | 381 | 375 | 496 | 0.99 |
| 262,144 | step-128 | 383 | 375 | 493 | 0.99 |
| 262,144 | step-256 | 377 | 374 | 511 | 0.98 |
| 262,144 | step-1024 | 198 | 99 | 624 | 0.51 |

- **Small groups:** with 64 KiB steps the mean falls to 0.28 of append's at 400 bytes and 4 KiB, and 0.44 at 16 KiB. At 4 KiB and above the p99 is 0.89 to 1.02 of append's, because the flushes that grow the file are the slow ones.
- **Groups as large as the step or larger** gain nothing: each one grows the file.
- **A 1 MiB step** has the lowest mean, and at 16 KiB and above a p99 14 to 25% over append's.

**Open.** A crash leaves the zeros at the end of the newest segment. `sealed_probe` on the same Mac, on APFS, commit `3ffe29e`: one sealed segment and a 4 MiB active one of one-record groups, with zeros added after its last group before each of 9 warm opens.

| Zeros after the last group | Open ms |
| --- | --- |
| none | 16.3 (14.6–17.6) |
| 128 KiB | 16.0 (15.6–16.5) |
| 1 MiB | 20.2 (19.0–33.8) |
| 64 MiB | 148.9 (143.7–153.7) |

Every open gave the same watermark and cut the file back to its last group.

## Method

[run.sh](run.sh) runs three `fio` jobs at 16 KiB and at 256 KiB a write, and [summarize.py](summarize.py) writes the table. Each job writes, then calls `fdatasync`, 20,000 times at 16 KiB and 4,000 times at 256 KiB. Five runs of each, in rotation.

| Job | What it writes to |
| --- | --- |
| append | The end of a file, which grows, as it does for the writer's group frames |
| rewrite | Blocks that were written and flushed before |
| reserved | Space that `fallocate` reserved and nothing wrote |

[`scripts/m7/flush-jobs`](../../../scripts/m7/flush-jobs) runs one job and reports the latency of the `fdatasync` calls alone. It checks the file's size and its unwritten extents before and after, because `fio` can reserve or lay out a file on its own, and then two jobs would be the same one.

The log is a library, so this record covers both ways to deploy it: in an application's process, on the host's file system, and behind the server in the Firecracker guest that [ADR 0059](../../decisions/0059-m7-qualifies-firecracker-on-a-dedicated-nvme-host.md) qualifies. That guest has ext4 on a raw volume image on the host's ext4. The image starts sparse, so the first write to a block in the guest also makes the host allocate one. The jobs run on three layers:

| Layer | What allocates on a first write |
| --- | --- |
| host | The host's file system. A log in process runs here. |
| sparse | The guest's ext4 and the host's. This is the ADR 0059 stack. |
| written | The guest's ext4 only: every block of the image was written before |

Each job waits until the drive is idle after its preparation. Each guest job gets a new guest and a new image. The guest's filesystem is made with its background initialization off, so that it runs in no job. Everything else is as `scripts/m7/fc-server` makes it.

## Rule set before the run

For each layer and size, on the p50 of the flush:

- **The three jobs within 10% of each other:** the growing file costs nothing that matters. If every layer says so, close the issue.
- **Rewrite clearly faster:** it is more than 10% below append in every repetition. A repetition runs the three jobs in a row, so a drive that slows down later slows all three. Write an ADR for segments that are written before use. Reserving is enough if its median is within 10% of rewrite's.
- **Anything else is not clear.** Look at the runs before a decision.

The host and sparse layers both decide, because the log runs on either (owner, 2026-12-11). A clear gain on one of them is enough for the ADR, which then says what the other gains. The exception is a gain on the sparse layer alone, with none on the written one: then the cost is the host's allocation, and writing the image once before use removes it without a change to the log.

## To run it

As root, on a host from `scripts/m7-session.sh bootstrap`. The small run comes first: it is the first time that these jobs run under Firecracker.

```sh
ISSUE235_SMALL=1 docs/evidence/issue235/run.sh OUT_DIR-small
docs/evidence/issue235/run.sh OUT_DIR
```

For rule 7 of ADR 0080, the same script runs the jobs of [fill-steps.py](fill-steps.py) on the same layers. It judges the medians of five runs:

```sh
ISSUE235_JOBS=steps docs/evidence/issue235/run.sh OUT_DIR host sparse
```

It needs 10 GB under `M7_WORK` (default `/tmp`), and `OUT_DIR` outside the repository. `run.sh OUT_DIR host` runs the first layer alone, on any Linux host with `fio`, on ext4 or XFS. A small run checks the tooling and gives no verdict.

## Rehearsal

2026-12-11, in Docker on an M1 Max Mac. The small run passes on all three layers with the x86 guest kernel and root filesystem under QEMU without KVM. Firecracker itself did not run, because that Mac has no nested virtualization. The host layer also ran at full size on a loop device: there the rewrite p50 was 0.11 of append's at 16 KiB and 0.26 at 256 KiB, and reserving gave 0.82 and 0.98. A container on a Mac does not settle the question.
