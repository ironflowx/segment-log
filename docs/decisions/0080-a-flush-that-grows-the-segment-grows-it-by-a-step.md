---
id: "0080"
title: "A flush that grows the segment grows it by a step of zeros, and no segment is written whole before use"
status: deprecated
date: 2026-12-11
deciders: []
supersedes: null
superseded_by: null
tags: [write-path, performance, recovery]
touches: [segment-log-core/src/engine/writer.rs, segment-log-core/src/engine/recovery.rs, docs/architecture/overview.md, docs/architecture/testing.md, docs/architecture/volume-requirements.md, docs/operators.md, CHANGELOG.md]
enforced_by: none
---

# 0080. A flush that grows the segment grows it by a step of zeros, and no segment is written whole before use

## Context

The writer appends a group to the active segment and calls `fdatasync`. Every append makes the file longer, so every flush also commits new file system metadata: the size, and the blocks that the file gained.

[Issue 235](https://github.com/ironflowx/segment-log/issues/235) asked what that costs. The [record](../evidence/issue235/README.md) compares it with a flush of blocks that were written and flushed before:

| Where, and the write | Growing file, p50 µs | Written blocks, p50 µs |
| --- | --- | --- |
| In process on the host, 16 KiB | 114 | 29 |
| In process on the host, 256 KiB | 330 | 187 |
| In the guest on a new volume image, 16 KiB | 489 | 136 |
| In the guest on a new volume image, 256 KiB | 1,499 | 750 |

Both deployments count (owner, 2026-12-11). The issue's rule then asks for this ADR. Space that `fallocate` reserved is no faster than a growing file, so the blocks must be written.

These facts are fixed:

- **Who waits for the flush.** An append takes the linger, then one flush. With the default linger of 1 ms, the flush is the smaller part on this drive. With zero linger and one caller, it is nearly all of it.
- **Group sizes differ by load.** A few callers write groups of some hundred bytes to a few KiB. The paced target, 50,000 records/s, gives about 15 KiB for each ms of linger. 1,000 callers in a closed loop write about 150 KiB a group ([few-callers](../evidence/few-callers/README.md)).
- **The latency target is a p99** ([PRD](../prd.md#footprint-and-performance-targets)). A design that makes most flushes faster and some much slower can miss it.
- **A log can be short.** One microVM holds one log, which seals when its burst ends ([overview](../architecture/overview.md#placement)). It may never fill one segment.
- **Zeros after the last frame are already a valid input.** A `body_len` of 0 ends the valid prefix ([format.md](../architecture/format.md)), as after a power loss. Open truncates there. The build at `3ffe29e` opened a segment with up to 64 MiB of zeros after its last group and lost no record ([record](../evidence/issue235/README.md#growing-in-steps-a-first-look)).
- **A sealed segment ends with its locator.** Open finds it in the last 40 bytes of the file ([ADR 0017](0017-footer-locator-offset-and-size.md)).
- **The core uses only `std`** ([ADR 0012](0012-no-log-crate-dependency.md)), which has no `fallocate`.
- **No old segment can be reused.** The log keeps its whole history ([ADR 0037](0037-retain-complete-logs-through-current-milestones.md)).

## Options & trade-offs

### Option A - Keep appending

- **For:** no change. Every target is judged on it today.
- **Against:** each small flush takes about 3.6 to 4 times as long as it could.

### Option B - Write a whole segment of zeros before use

On the writer at a roll, or ahead of time on another thread.

- **For:** no group's flush grows the file. Groups of every size gain.
- **Against:** it writes 64 MiB for a log that may hold 5. On the writer, it stops all appends while it runs. On another thread, it competes for the drive, and the first segment, which is the only one of a short log, still waits for it. After a crash, open reads every zero while it looks for a proof ([ADR 0068](0068-open-refuses-damage-with-acknowledged-groups-after-it.md)): 64 MiB of them made open 149 ms instead of 16 ms, against a target of 50 ms.

### Option C - Reserve the space with `fallocate`

- **For:** no second write of the bytes.
- **Against:** it does not work. Its flush takes 0.93 to 1.02 of a growing file's, because the first write to a reserved block still commits metadata. It also needs a dependency or `unsafe`.

### Option D - Grow the file by a step

When a group would pass the end of the file, the same write adds zeros after it, up to the next multiple of a step. The groups after it are written over those zeros, until one passes the end again.

- **For:** most small groups get the cheap flush, and there is no extra write call, flush, thread or storage operation. The waste is at most one step for each log and each crash, so open stays fast.
- **Against:** the flushes that grow the file stay as slow as today, or slower by the zeros they carry. Groups as large as the step gain nothing. Each byte of a small group is written twice. Three places that write at the end of the file must cut the zeros first.

### Option E - The deployment writes the guest's volume image before use

- **For:** no change to the log. In the record it halves the flush of a 256 KiB group in the guest, from 1,499 to 717 µs, which option D does not help.
- **Against:** it does nothing for a log in process, and at 16 KiB a growing file still costs 2.8 times a rewrite (375 against 134 µs).

## Decision

We will use option D with a step of 64 KiB. We will also recommend option E to deployments that run the log in a guest.

1. **Growing.** The writer knows two positions: the end of its frames, and the end of the file. A group that fits before the end of the file is written at the end of the frames. A group of at most 32 KiB that does not fit is written with zeros after it, to the next multiple of 64 KiB, in one write. One `sync_data` follows each group, as today.
2. **No zeros** after a group of more than 32 KiB, or past the roll size. Such a group appends as today.
3. **Cutting.** Nothing but a group is ever written before zeros that stay. The sealer, before it writes a rolled segment's closing run, the writer, before it writes a seal's run, and a clean drop, before its close frame, first truncate the file to the end of the frames. The flush that each already makes covers the truncation. So a sealed or cleanly closed segment holds the same bytes as today.
4. **Recovery does not change.** After a crash, open finds zeros where the scan stops, finds no proof in them, truncates, and makes the tail durable ([ADR 0015](0015-open-makes-the-recovered-tail-durable.md)). The next group grows the file again. Open never keeps zeros, so a part of a torn group can never lie after a later frame.
5. **No format version and no option.** Every build that reads format version 4 already opens such a segment, so a rollback stays safe ([ADR 0064](0064-the-0-1-compatibility-promise.md)). The step is a constant of the writer, not of the format, and no reader depends on it.
6. **Errors do not change.** The zeros are part of the group's write. If it or its flush fails, the writer is poisoned ([ADR 0004](0004-io-errors-poison-the-writer.md)). That includes a volume with room for the group and not for the zeros.
7. **Measure before the code merges.** Both rules below must hold on a Linux host that the verdict names. If one fails, this ADR is rejected and option A stays.
   - `fill-steps.py`, in process and in the ADR 0059 guest, for groups of 4 and 16 KiB: the mean flush with the step is at most 0.75 of append's, and its p99 at most 1.1 times append's.
   - `m1-compare`, `main` against the head: the rule of [ADR 0072](0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md).

Option D beat B because it works for a short log, keeps open fast and adds no work beside the flush. It beat A because the fix is small and the measured cost is not.

We chose 64 KiB over a larger step for the p99. A larger step makes fewer flushes slow, and makes each of those slower. A straight line between the record's two write sizes puts a flush that grows the file by 64 KiB at about 157 µs on the host and 691 µs in the guest. Append's p99 at 16 KiB is 151 and 635 µs there, so the tail should stay where it is. At 128 KiB the line gives 215 and 960 µs, which would move it. This is an estimate, and rule 7 tests it.

We accept on purpose that large groups gain nothing. Their flush is mostly the transfer of their own bytes, and writing those twice costs about what it saves.

## Consequences

- **Dropped (owner, 2026-12-11).** Rule 7 failed on a named Linux host ([record](../evidence/issue235/README.md#growing-in-steps-the-run-of-rule-7), [#285](https://github.com/ironflowx/segment-log/pull/285)). With 64 KiB steps the mean flush fell to 0.28–0.58 of append's, but its p99 rose to 1.55 and 1.24 times append's at 4 and 16 KiB in process, and 1.16 times at 16 KiB in the guest. Steps of 16 and 32 KiB did not keep the p99 in process either. Option A stays: the writer appends as before. Nothing in this decision was built, including the advice of option E, which needs its own ADR if it is wanted. The amendments of ADR 0067 and ADR 0071 do not apply. The rest of this record is the decision as it was proposed.
- **Who gains:** logs with few callers, and most of all with zero linger, where an append is one flush. In the [first look](../evidence/issue235/README.md#growing-in-steps-a-first-look) the mean flush falls to 0.28 of append's at 4 KiB, 0.44 at 16 KiB and 0.66 at 32 KiB.
- **Who does not:** 1,000 callers in a closed loop, whose groups are too large, so the throughput target gains nothing. With the default linger an append still waits 1 ms, so it gets faster by the time saved on the flush and no more.
- A log of small groups writes up to twice its bytes to the drive. Each growing flush also writes file system metadata, which the other flushes now skip. Nobody has measured the sum, so nothing is claimed about wear.
- A crash leaves up to 64 KiB of zeros at the end of the active segment. `repair verify` then shows a tail that open would truncate after nearly every crash. It should name zeros as unused space, not as a torn tail.
- A full volume poisons the writer up to 64 KiB earlier. V9's alert already leaves far more than that.
- The storage calls change: groups and their zeros go through `Write`, not `Append`, and the roll, the seal and the clean drop gain a `Truncate`. A `Storage` supplied through the `simulation` feature sees this. There is no new `Op`.
- The [flush probe](../architecture/volume-requirements.md#flush-probe) repeats the log's write pattern and says that a rewrite in place does not measure it. It must follow the new pattern. The power-cut and flush evidence of the [qualified stack](../evidence/m7/qualification.md) comes from a file that always grows, so `VOL-FLUSH-TRACE`, `VOL-POWER-CUT` and `VOL-FLUSH-LATENCY` run again there before a release with this change claims that qualification.
- Amends [ADR 0067](0067-the-sealer-writes-and-flushes-the-closing-run.md) and [ADR 0071](0071-a-clean-drop-writes-a-close-frame.md): the sealer and the clean drop cut the zeros before they write.
- [operators.md](../operators.md) gains the advice to write a guest's volume image once before its first use. That also settles the image's space for [V9](../architecture/volume-requirements.md#v9-capacity-and-a-timely-alert).

## Enforcement

None yet. The implementation pull request adds:

- A scenario that counts growing writes through the storage trait, on small groups, on a group above 32 KiB and at the roll size. Each group still makes one data flush (`GROUP-FORMATION`).
- Crash cases in each mode: at a flush that grows the file, at one over zeros, and between the truncation and each flush of a roll's run, a seal's run and a close frame. The second-newest segment without its run then holds zeros after its groups, and open must still rebuild the run.
- A byte-for-byte check that a sealed and a cleanly closed segment hold no zeros after their last frame, with `FORMAT-GOLDEN` unchanged.
- A log that a crash left with zeros, opened and appended to by the last release before this change.
- Both syscall verifiers, with fixtures captured from the new code.
- The two measurements of rule 7, in the issue 235 record.

## Revisit if

- The measurement shows that a larger step keeps the p99. Then a larger step also helps larger groups.
- A deployment's append time is mostly the flush of groups above 32 KiB. Then look at option B for its long logs, or at option E.
- The log may delete or reuse old segments. Then a reused segment has written blocks for free.
