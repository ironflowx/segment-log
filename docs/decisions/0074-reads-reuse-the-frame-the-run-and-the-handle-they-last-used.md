---
id: "0074"
title: "Reads reuse the frame, the run and the file handle they last used, not a frame cache or a borrowed read"
status: proposed
date: 2026-12-09
deciders: [Altug Sahin]
supersedes: null
superseded_by: null
tags: [read-path, performance, memory]
touches: [segment-log-core/src/engine/view.rs, segment-log-core/src/codec/frame.rs, segment-log-core/src/storage/real.rs, segment-log-core/src/acceptance/summary_open.rs, segment-log-core/src/storage/tests.rs, docs/architecture/api.md, docs/architecture/overview.md, docs/architecture/testing.md, docs/evidence/read-write-speed/**, CHANGELOG.md]
enforced_by: test
---

# 0074. Reads reuse the frame, the run and the file handle they last used, not a frame cache or a borrowed read

## Context

A `read` pays for whole group frames. The CRC covers a frame, not a record ([format.md](../architecture/format.md)), so a `read` that needs one record of a frame reads the frame, checks its CRC, decodes every record in it and copies the ones it returns. [ADR 0069](0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md) made finding the frame cheap. It left the cost of the frame itself.

The [read and write speed record](../evidence/read-write-speed/README.md) measures three costs on the M4 Mac at `c4f6c0e`. The figures here are rounded; the record has the tables.

- **A reader that takes a frame in pages pays for the frame on every page.** The writer packs submits into groups of up to 1 MiB, about 3,400 records of 256 bytes. One `read` of such a frame takes about 190 µs, whether it returns 1 record or 1,000. A reader that takes 100 records per call reads and checks each frame 34 times. The server's `Read` request and any consumer with a page size work this way.
- **Each small frame of the newest segment costs one storage read.** The newest segment keeps a dense table, and a `read` reads each frame from it alone. A `read` of 1,000 one-record groups makes 1,000 storage reads. A sealed segment of the same groups takes them from windows of 64 KiB.
- **Each storage read of a sealed segment opens the file.** Real storage keeps a handle only for the file being written. On macOS the `open` and `close` are between a third and a half of a read of a small frame.

These facts are fixed:

- `read` returns `Vec<Record>`, and a `Record` owns its stream id, key and payload. The signature is public API under [ADR 0064](0064-the-0-1-compatibility-promise.md).
- Format version 3 has one CRC per frame. A CRC per record is a new format version, which is a one-way door for 0.1.x builds.
- A group frame below the watermark never changes. The log appends, and it truncates only at open, before any view exists.
- A group body is at most 8 MiB ([format.md](../architecture/format.md#limits)), and at most `group_byte_cap` in a log's own groups, 1 MiB by default.
- A log must run under a small descriptor limit. `a_log_of_many_segments_runs_under_a_small_open_file_limit` runs 100 segments under `ulimit -n 32`, and open's key filter loaders each hold a handle then.
- `SegmentLog` and each `LogReader` have their own view ([ADR 0069](0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md)).

## Options & trade-offs

### Option A - leave reads as they are

- **For:** nothing to maintain. A read never holds memory after it returns.
- **Against:** a reader's cost depends on how its page size meets the writer's group size, which the reader does not choose. Pages of 1 record in 1 MiB groups run at about 6,000 records/s.

### Option B - a view reuses what its last read used

One frame, checked and with its record positions; one storage read for frames of the newest segment that follow one another; a few read handles in real storage.

- **For:** a reader that goes on from where it stopped pays for each frame once, whatever its page size. No API, format or option changes. The memory is one frame for each view.
- **Against:** one slot. Two readers that page through different frames of one view replace each other's frame, and each then pays what it pays today. A view holds up to one frame of memory between reads. A held frame is not checked again, so damage to its bytes on storage after it was checked stays unseen while it is held. Random reads of single records gain nothing from the held frame.

### Option C - a cache of checked frames under a byte budget

- **For:** several readers of one view, and random reads that return to a frame, also hit.
- **Against:** a second budget beside the frame tables' 24 MiB, with its own eviction order and tests. The page cache already holds the bytes, so the cache saves only the CRC and the decode, and the measurement that would size it does not exist. Nobody has reported many paged readers on one view.

### Option D - a read that lends records from the frame

A visitor or an iterator over borrowed records, so that a `read` copies nothing.

- **For:** it removes the three allocations for each record, which is most of what remains after Option B for large scans.
- **Against:** a new public signature under the compatibility promise, in a minor release, and every caller has to move to it to gain. It does not remove the read and the CRC of the frame for each page, so it does not replace Option B.

### Option E - a CRC for each record, or smaller groups

- **For:** a read of one record would check one record.
- **Against:** a new format version. Smaller groups give up what group commit exists for.

## Decision

We will build Option B.

**The held frame.** A view holds at most one group frame. "Held" is this ADR's word; a "kept frame" stays what ADR 0069 made it, a frame with an entry in a sparse table. When a `read` takes records from a frame that it read alone, and stops before that frame's last record, the view holds the frame: its bytes, whose CRC the `read` checked, and the byte position of each record in them. The view also holds a frame that a `read_within` read and took no records from, because its first record did not fit in the byte limit ([ADR 0078](0078-a-read-can-stop-at-a-byte-limit-and-always-returns-one-record.md)). A `read` whose next frame is the held one, by segment and position, takes its records from the held bytes. It makes no storage read, checks no CRC, and decodes only the records it returns. Another frame replaces the held one only when a later `read` stops inside that other frame. Nothing else drops it while the view lives.

A frame "read alone" is a kept frame of a sealed segment's table, a frame that runs past its window, or a frame of the newest segment that is not part of a run. A frame that a `read` decodes from a window or a run is not held: its read is at most 64 KiB already. A `read` that takes the held frame as the first frame of a run reads it again with the run.

**Runs.** In the newest segment, a `read` takes group frames that follow one another, and that end within 64 KiB (`READ_WINDOW`) of the first one's start, with one storage read. It checks each frame's CRC, base offset and record count as before. A short read fails at the first frame it cuts, with `Corrupt`, as a short read of one frame does.

**Read handles.** Real storage keeps the read-only handles of the 8 files that lookup reads (`Purpose::Lookup` and `Purpose::KeyIndex`) used last. Open's reads and recovery's reads keep none. `Op::Remove` drops the removed file's handle. The file being written still serves its own reads from its write handle.

**Damage.** A held frame was valid when the view checked it. While the view holds it, a `read` from it returns those records even if the bytes on storage have changed since. Once another frame has replaced it, the next `read` of the damaged frame fails with `ReadError::Corrupt`, as today. Reads served from the page cache already behave this way for damage below the cache.

**Memory.** A view holds at most one frame between reads: 1 MiB with the default `group_byte_cap`, 8 MiB at the format's group body limit, plus 4 bytes for each record in the frame. A `read` allocated the frame's bytes before this change too; they now outlive the call. The frame is outside the frame tables' budget.

**Done when.** The [record](../evidence/read-write-speed/README.md) reads one log of 1 MiB groups, one of one-record groups in sealed segments and one of one-record groups in the newest segment, at `c4f6c0e` and at the change, on one host, scanning and at random, with 1, 100 and 1,000 records per call. It passes when:

1. on the log of 1 MiB groups, a scan with 1 and with 100 records per call returns at least 10 times the records per second of `c4f6c0e`;
2. no case's p50 is more than 10% slower than at `c4f6c0e`.

We chose this because the cost it removes is the one a caller cannot avoid: the caller's page size is its own, and the group size is the writer's. Option C adds a budget for readers nobody has reported. Option D is worth its own ADR when a consumer needs it, and it would build on the held frame. We accept one slot, one frame of memory for each view, and that a held frame hides later damage until it is replaced.

## Consequences

- [Issue 222](https://github.com/ironflowx/segment-log/issues/222) gives real storage a second write handle, so that the newest segment and the segment whose closing run the sealer writes ([ADR 0067](0067-the-sealer-writes-and-flushes-the-closing-run.md)) each keep their own. Both serve the reads of their file, so "the file being written" above is now up to two files. With the 8 read handles, real storage keeps at most 10 segment files open between calls, beside `LOCK`.
- A reader that pages through large groups pays for each frame once. The cost of a `read` no longer depends on how the caller's page size meets the group size.
- Random reads of one record still read, check and decode a whole frame.
- Each view holds up to one frame of memory between reads, and never gives it back while it lives.
- Real storage holds up to 8 more open files for each log and each `LogReader` that reads sealed segments.
- A read of small groups in the newest segment allocates up to 64 KiB at once, where it allocated one frame at a time.
- Damage to a frame's bytes on storage is reported when a `read` next reads the frame, which can be later than today for the one frame a view holds.
- [ADR 0069](0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md)'s read counts hold for a `read` that does not go on from a held frame. This ADR adds the case that costs no read.
- No API, format version, protocol version or option changes. It ships in a patch release, with a line under Changed in [CHANGELOG.md](../../CHANGELOG.md).
- The read path makes fewer storage calls and no new kind. The write and recovery paths keep their calls and their order, so the syscall verifiers and the crash cases are unchanged.
- I1–I10 are unchanged. A held frame lies below the watermark, because only a published frame is read. It is a cache that the log rebuilds from the segment ([overview.md](../architecture/overview.md)).

## Enforcement

Scenarios on simulated storage in `segment-log-core/src/acceptance/summary_open.rs`, each written to fail at `c4f6c0e`:

- `a_reader_that_pages_through_a_group_reads_its_frame_once` (`READ-BOUNDED`): pages of 3 through a group of 8 make one lookup read in a sealed segment and one in the newest, a read of a frame other than the held one reads it again, and a read goes on from a frame that a byte limit stopped just before without reading it again.
- `a_read_of_small_groups_in_the_newest_segment_makes_one_lookup_read` (`READ-BOUNDED`): one-record groups share one lookup read, also for a read that starts and stops between them and across a close frame, and a segment cut inside a group fails the read with `Corrupt` at that group.
- `a_held_frame_hides_later_damage_until_another_frame_replaces_it` (`READ-BOUNDED`): the damage rule above.
- `a_held_frame_serves_reads_after_its_segment_rolls` (`READ-BOUNDED`): a roll leaves the frame at its position, so the held frame still serves it.

`reads_keep_a_bounded_number_of_frame_tables` still asserts ADR 0069's counts. The seeded oracle check in `segment-log-core/src/acceptance/seeded.rs` compares random reads with the oracle on the log that is still written to, then on the sealed log and on a `LogReader`.

For the handles: `a_read_after_a_file_is_replaced_reads_the_replacement` in `segment-log-core/src/storage/tests.rs` runs on real and simulated storage, and `a_log_of_many_segments_runs_under_a_small_open_file_limit` in `segment-log-core/tests/real_storage.rs` holds the descriptor bound. No test counts `open` calls; the record measures them as time.

The record holds the done-when checks.

## Revisit if

- Several readers page through one view at once and replace each other's frame. Then reopen Option C, or keep one frame for each reader.
- A consumer needs scans faster than the copies allow. Then propose Option D.
- A deployment runs with `group_byte_cap` near 8 MiB and many `LogReader`s, so that the held frames are a real memory cost.
- A deployment's descriptor limit cannot spare 8 handles.
