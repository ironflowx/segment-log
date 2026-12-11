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

It needs 10 GB under `M7_WORK` (default `/tmp`), and `OUT_DIR` outside the repository. `run.sh OUT_DIR host` runs the first layer alone, on any Linux host with `fio`, on ext4 or XFS. A small run checks the tooling and gives no verdict.

## Rehearsal

2026-12-11, in Docker on an M1 Max Mac. The small run passes on all three layers with the x86 guest kernel and root filesystem under QEMU without KVM. Firecracker itself did not run, because that Mac has no nested virtualization. The host layer also ran at full size on a loop device: there the rewrite p50 was 0.11 of append's at 16 KiB and 0.26 at 256 KiB, and reserving gave 0.82 and 0.98. A container on a Mac does not settle the question.
