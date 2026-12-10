---
id: "0078"
title: "A read can stop at a byte limit, counted in field bytes, and still returns one record"
status: proposed
date: 2026-12-10
deciders: [Altug Sahin]
supersedes: null
superseded_by: null
tags: [api, read-path, server, memory]
touches: [segment-log-core/src/engine.rs, segment-log-core/src/engine/view.rs, segment-log-core/src/engine/reader.rs, segment-log-core/src/engine/stepped.rs, segment-log-server/src/log.rs, segment-log-server/src/connection.rs, segment-log-server/src/protocol.rs, docs/architecture/api.md, docs/architecture/protocol.md, docs/architecture/testing.md, CHANGELOG.md]
enforced_by: test
---

# 0078. A read can stop at a byte limit, counted in field bytes, and still returns one record

## Context

`read(from, max)` stops only on a count of records. A caller with a limit in bytes cannot express it. The server is such a caller: a `Read` answer holds the longest prefix of the records that fits in `frame_cap`, and at least one record ([protocol.md](../architecture/protocol.md#size-cap)).

Today the server asks the core for `min(max, frame_cap / 25)` records, because no wire entry is smaller than 25 bytes. It then keeps the prefix that fits. At the default `frame_cap` of 2 MiB that is up to 83,886 records. The core copies the stream id, key and payload of each one. With payloads of 4 KiB it copies about 340 MB to send 2 MiB ([issue 228](https://github.com/ironflowx/segment-log/issues/228)). One request of 20 bytes does it, and the process that runs out of memory is the log's only writer. This is the known breach of rule 1 of [ADR 0077](0077-a-client-may-be-wrong-or-slow-and-a-volume-may-hold-any-bytes.md). The sizes in this ADR are arithmetic, not measurements.

These facts are fixed:

- `read` returns `Vec<Record>`, and a `Record` owns its stream id, key and payload. The signature is public API under [ADR 0064](0064-the-0-1-compatibility-promise.md).
- A `read` at or past the watermark, or with `max` 0, returns no records ([ADR 0043](0043-zero-linger-and-empty-read-boundaries.md)).
- The core reads, checks and decodes whole group frames. A view holds the frame that a `read` stopped inside ([ADR 0074](0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)).
- Before it reads storage, a `read` copies the newest segment's list of group frames from `from` to `from + max`, 24 bytes for each frame. A 64 MiB segment of the smallest one-record groups has a list of about 28 MB. The count limit bounds this copy; a byte limit alone does not.
- A server's `frame_cap` comes from its own options. A log can hold a record that was written under a larger `group_byte_cap` and does not fit in it.

## Options & trade-offs

### Where the limit goes

#### Option A - The server reads in small steps until the answer is full

- **For:** no new public API.
- **Against:** the bound is the step times the largest record, so a tight bound costs one core call for each record. Every other caller with a byte limit writes the same loop.

#### Option B - A core read with a byte limit

- **For:** the core sees each record's size before it copies the record, so it copies nothing past the limit.
- **Against:** a second read method to keep under the compatibility promise.

#### Option C - A core read that lends records from the frame

This is option D of ADR 0074: a visitor or an iterator over borrowed records.

- **For:** the server would encode each record straight into its answer and stop when it is full. It removes the copies too.
- **Against:** a much larger API, with borrows or callbacks across the crate's boundary. ADR 0074 waits for a consumer that needs its speed, and this bug needs a bound, not speed.

### What counts toward the limit

#### Option D - The bytes of the stream id, the key and the payload

- **For:** a caller can compute it from the `Record` it gets. It names no width of the file format or the protocol.
- **Against:** small records use more memory than the limit says. A `Record` is about 88 bytes beside its fields, so 83,886 records of one byte each hold about 7 MB of them.

#### Option E - The record's entry size on storage

- **For:** it charges 16 bytes for each record's fixed fields, so it is closer to the bytes that a server sends.
- **Against:** it ties the API to a format version. It is still neither the memory nor the wire size.

#### Option F - The memory that the records hold

- **For:** the limit is the memory.
- **Against:** it depends on the target and on the layout of `Record`. A server that passed `frame_cap` would send fewer small records than fit, which breaks protocol.md's "longest prefix".

## Decision

We will take options B and D.

`SegmentLog`, `LogReader` and `SteppedLog` each gain one method:

```rust
pub fn read_within(&self, from: LogOffset, max: usize, max_bytes: usize)
    -> Result<Vec<Record>, ReadError>;
```

When the code lands, [api.md](../architecture/api.md) becomes the source for this signature.

1. **It returns the longest prefix** of the records that `read(from, max)` returns whose sizes add up to at most `max_bytes`. A record's size is the sum of the lengths of its stream id, its key and its payload. An absent key counts 0.
2. **It returns at least one record** when `max` is not 0 and `from` is below the watermark, whatever that record's size. So `max_bytes` 0 returns exactly one record.
3. **It returns no records** only when `max` is 0 or `from` is at or past the watermark, as ADR 0043 says. An empty answer never means that the limit was too small, so a reader that pages cannot get stuck.
4. **It copies no record that it does not return.**
5. **A damaged frame that it must read fails the call**, as it fails `read`. The frame after the last record that fits is such a frame when the core must read it to learn the next record's size. The call does not return the records before the damage, because a short answer would look like a normal one.

`read(from, max)` keeps its signature and its results. It is `read_within` with `max_bytes` of `usize::MAX`.

**The server** calls `read_within(from, min(max, frame_cap / 25), frame_cap)`. It keeps the count limit, because that bounds the copy of the frame list. It still cuts the records with `fitting_records`, because each wire entry has 24 bytes beside its fields. The records that fit on the wire always fit in `frame_cap` without those bytes, so every answer that succeeds today stays the same.

B beats A because only the core can see a record's size before it copies the record, and C because the bug needs one number, not a new way to read. D beats E and F because it is the only count that a caller can check and that no format, protocol or target changes. We accept that for very small records the limit bounds the field bytes and not the memory.

## Consequences

- One `Read` on the server holds the group frame it reads, records of at most one `frame_cap` of field bytes or one larger record, about 88 bytes for each record, the frame list for its range, and the answer. None of these grows with what the client sends.
- A `Read` with a large `max` no longer fails because of damage far past its answer. Today, damage anywhere in the records it collects fails the request.
- Amends ADR 0043: rule 3 keeps its empty results, and rule 2 adds that a byte limit of 0 is not one of them.
- `read` is unchanged for callers in the process. One that passes a large `max` still collects every record and copies the whole frame list. So does `read_within` for the frame list; a caller bounds that with `max`.
- `read` compares one more number for each record it copies. The implementation pull request reports the existing read probe on `main` and on its head.
- `Writer` in the server's `protocol.rs` reserves the size of a `Read` answer before it fills it.
- It is an API addition, for 0.4.0. No format version, protocol version or default changes, and the write and recovery paths keep their storage calls. I1–I10 are unchanged.

## Enforcement

None until the implementation lands. It adds these scenarios, each written to fail first:

- `READ-BOUNDED`, in the core: `read_within` returns the longest prefix within the limit, at the limit exactly and one byte under it, across frames and segments; at least one record when the first is larger than the limit and when the limit is 0; no records at the two boundaries of rule 3; and `Corrupt` under rule 5. The seeded check compares it with the oracle.
- `TRANSPORT-READ-BYTES`, in the server: with records of 4 KiB and `max` of `u32::MAX`, the test counts the records that the core returned for one answer. It is a count, not a timing. ADR 0077's Enforcement then names this case for rule 1.

No test measures the process's memory during a `Read`.

## Revisit if

- A consumer needs reads without the copies. Then option C replaces this method's use in the server.
- A reader with many very small records runs out of memory within its byte limit. Then option F needs a design that does not shorten the server's answers.
- A caller in the process reads with a large `max` from a newest segment of many small groups, and the copy of the frame list shows in its memory or its latency.
