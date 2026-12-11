# Flush cost on a growing file

Question ([issue 235](https://github.com/ironflowx/segment-log/issues/235)): does a group flush cost more because the segment file grows with every append?

**Method only. No run on a named host yet.** The run fills in the host, the results and a chart.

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
