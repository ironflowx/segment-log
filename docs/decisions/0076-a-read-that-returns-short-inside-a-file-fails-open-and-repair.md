---
id: "0076"
title: "A read that returns short inside a file fails open and repair, and never moves a truncation"
status: proposed
date: 2026-12-09
deciders: [Altug Sahin]
supersedes: null
superseded_by: null
tags: [recovery, repair, storage]
touches: [segment-log-core/src/engine/survey.rs, segment-log-core/src/engine/closing.rs, segment-log-core/src/engine/repair.rs, docs/architecture/overview.md, docs/architecture/testing.md, CHANGELOG.md]
enforced_by: test
---

# 0076. A read that returns short inside a file fails open and repair, and never moves a truncation

## Context

The storage trait's contract says that a `Read` returns at most the asked length, short only at the end of the file ([ADR 0072](0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md), [api.md](../architecture/api.md#simulation)). ADR 0072 also says that a storage that breaks the contract "gets only the log's CRC checks".

A CRC check cannot see a read that returns short, because it has no bytes to check. Open takes a frame it cannot read whole as the end of the valid frames, which is how a crash's torn tail looks. [Issue 221](https://github.com/ironflowx/segment-log/issues/221) found that this turns one short read into lost acknowledged records:

- A short read of the newest segment's scan, with no close frame after the last group, made open truncate the last acknowledged group, and `repair verify` called it a torn tail.
- A short read of the locator or footer of a sealed newest segment that holds a bad group made open take the segment for one that is not sealed, and truncate it at the bad group.
- A short read of a newest segment that holds only its header made open take the header for a torn one, remove the segment and create a log with a new id.

These facts are fixed:

- Open and repair know each file's length before they read it, from the storage's `Open`. A read whose range lies inside that length must return every byte.
- The core's own storage reads with `read_at` until it has every byte or `read_at` returns 0, so it returns short only at the end of the file. A storage supplied through the `simulation` feature may not.
- Open never retries an I/O call. The writer poisons on I/O errors and never retries an `fsync` ([ADR 0004](0004-io-errors-poison-the-writer.md)).

## Options & trade-offs

### Option A - Keep ADR 0072's line

- **For:** no new promise. The contract is the caller's to keep.
- **Against:** the breach costs nothing to detect, because open already knows the length, and the outcome is the worst one the log has: it removes acknowledged records with no error.

### Option B - A short read inside the file is an I/O error in open and repair

- **For:** no extra storage call. Open and repair fail closed and change no file, as they do for any other read error. The torn-tail rule keeps its meaning: only bytes the file does not hold end the frames.
- **Against:** one more promise to keep at every read site that open and repair add. It covers one breach of the contract only.

### Option C - Retry a read that returns short

- **For:** a storage that returns short once may return whole the second time.
- **Against:** it hides a broken storage, and no other I/O call in the log retries. A second short read still needs option B.

## Decision

We will treat a read by open, `LogReader::open` or the repair tool whose range lies inside the file's reported length, and that returns fewer bytes than it asked for, as an I/O error of kind `UnexpectedEof`. Open fails with `Io`, `repair verify` and `repair truncate` fail with an I/O error, and no file changes. Such a read never ends a scan, never makes a segment look not sealed, and never makes a header look torn. The writer's durable-key lookups use the same frame read, and still poison the writer, as they did when the read gave no frame.

Option B beat option A because the cost is one length comparison at reads open already makes, and the loss it prevents is silent. We accepted that it covers this one breach: a storage that returns wrong bytes still gets only the CRC checks, and a short read of a header that open reads without its length still fails with `Corrupt`, which also changes no file.

## Consequences

- Enforcement names the fault sweep of [PR 267](https://github.com/ironflowx/segment-log/pull/267) in place of the directed tests it replaced. The Decision is unchanged.
- Amends ADR 0072: a storage that returns a read short inside a file gets an I/O error from open and repair, not a truncation. Every other breach of the contract still gets only the log's CRC checks.
- A storage supplied through the `simulation` feature that returns such reads now gets `Io` from open where it used to get a log, possibly with fewer records.
- A short read of an older segment's locator or footer, or of the group frame that gives the newest append time, fails with `Io` instead of `Corrupt`.
- Each new read that open or repair adds must use the exact read when its range lies inside the file. A reviewer checks this as I1–I10.
- The read path's own lookups of sealed segments keep their behavior: a frame they cannot read whole fails that `read` with `Corrupt` and changes nothing. The fault sweep covers every read that open makes ([issue 240](https://github.com/ironflowx/segment-log/issues/240)).

## Enforcement

Tests in `segment-log-core/src/acceptance/`: `OPEN-FAULTS` in `open_faults.rs` makes each read of `SegmentLog::open` and `LogReader::open` return nothing, over 13 layouts of a log, and checks that the open fails with `Io` of kind `UnexpectedEof`, or with `Corrupt` for the header read above, and changes no file, except that `SegmentLog::open` may already have created the log or removed a torn header. `OPEN-FAULTS` in `seal/sealed_open.rs` makes the locator and footer reads of a sealed newest or second-newest segment that holds a bad group return short, and checks for `Io` of kind `UnexpectedEof`. `REPAIR-VERIFY-CLEAN` and `REPAIR-VERIFY-CLASSES` in `repair.rs` do the same for `verify` and the plan of `truncate`.

## Revisit if

- A supported storage can return a short read inside a file that a second read completes, for example a network file system. Then option C may join option B.
- The read path gains a fault model for short reads, which would carry this rule to `read`.
