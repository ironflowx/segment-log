---
id: "0075"
title: "CRC-32C uses the processor's instruction behind one unsafe call, not a dependency or a build flag"
status: proposed
date: 2026-12-09
deciders: [Altug Sahin]
supersedes: null
superseded_by: null
tags: [codec, performance, unsafe]
touches: [segment-log-core/src/codec/crc.rs, segment-log-core/src/codec.rs, segment-log-core/src/lib.rs, docs/architecture/api.md, docs/evidence/read-write-speed/**, CLAUDE.md, CHANGELOG.md]
enforced_by: test
---

# 0075. CRC-32C uses the processor's instruction behind one unsafe call, not a dependency or a build flag

## Context

Every frame the log writes and every frame it reads passes through CRC-32C ([format.md](../architecture/format.md)). The core computes it with 16 tables of 256 entries, 16 input bytes per step, in four streams ([issue 20 record](../evidence/issue20/crc-slicing/README.md)). [api.md](../architecture/api.md#implementation-notes) says that a version on processor instructions "waits for an ADR and a measurement". This is that ADR.

The [read and write speed record](../evidence/read-write-speed/README.md) measures the tables on the M4 Mac at about 8 GB/s on a 1 MiB frame and about 2.5 GB/s on a 280-byte frame. A small frame is slow because the streams need 4 KiB to start, and the 16 KiB of tables compete for the first-level cache with the caller's data. A `read` of one 1 MiB frame spends about 125 µs of its 190 µs in the CRC.

These facts are fixed:

- Both supported processor families have a CRC-32C instruction: `crc32cx` in the `crc` feature of AArch64, and `crc32` in SSE4.2 on x86-64. `std::arch` exposes both, and `std` detects both at run time. Neither feature is in the baseline of the Linux targets, so a build cannot assume it.
- A function compiled for a processor feature can be called from ordinary code only inside `unsafe`, because the caller must know that the processor has the feature. Inside such a function the instruction itself is a safe call.
- The core has `#![forbid(unsafe_code)]`, and CLAUDE.md allows no `unsafe` without an ADR. [ADR 0058](0058-one-server-process-serves-one-log.md) covers the server's `libc` calls only.
- The core uses only `std` ([ADR 0012](0012-no-log-crate-dependency.md)).
- The CRC is part of the format. A wrong CRC on one processor writes frames that every other build rejects, and rejects every frame other builds wrote.

## Options & trade-offs

### Option A - keep the tables

- **For:** no `unsafe`. One code path on every processor.
- **Against:** the CRC stays the largest single cost of a read of a large frame, and about a quarter of the cost of encoding a small one.

### Option B - the instruction through `std::arch`, chosen at run time

- **For:** 1.5 to 8 times the tables' speed, more on small frames. No dependency. The tables stay as the path for a processor without the feature, and as the reference that a test compares against.
- **Against:** one `unsafe` call for each architecture, so `forbid` becomes `deny` with one module allowed. Two paths must agree, and a test host runs only its own.

### Option C - a crate (`crc32c`, `crc32fast`)

- **For:** the code and its `unsafe` are someone else's, and widely used.
- **Against:** a runtime dependency in the durability path, which ADR 0012 rules out without a measured reason. Option B gives the same instruction in about 40 lines.

### Option D - the instruction only when the build enables the feature

`cfg(target_feature)` and `-C target-cpu`.

- **For:** no `unsafe` and no run-time check.
- **Against:** the released crate and the server binary build for the baseline, so they would keep the tables. Every user would have to set a build flag to gain.

### Option E - carry-less multiplication (`pmull`, `pclmulqdq`) to fold wider

- **For:** faster again on large frames.
- **Against:** more `unsafe`, constants to derive and check for each architecture, and the measured gain over three streams of the plain instruction is not needed: after Option B the CRC is no longer the largest cost of any measured read.

## Decision

We will build Option B.

**The path.** `codec::crc::update` asks `std` whether the processor has the feature (`is_aarch64_feature_detected!("crc")`, `is_x86_feature_detected!("sse4.2")`). If it has, it calls a function compiled for that feature, which feeds the register eight bytes at a time in three streams of 4,096 bytes and joins them as the table streams are joined. It ends with the tables for the last seven bytes at most. Without the feature, and on every other architecture, `update` runs the tables as before. `std` caches the detection, so the check is one load.

**The `unsafe`.** Exactly one kind of `unsafe` block: the call from `update` into the function compiled for the feature, guarded by the detection on the line above it, with a `SAFETY` comment that says so. No pointer, no `transmute`, no unchecked index: the function takes a slice and uses safe chunking. The crate root changes from `#![forbid(unsafe_code)]` to `#![deny(unsafe_code)]`, and the one `allow` sits on `codec::crc::update`. Any other `unsafe` in the core still fails the build, and still needs its own ADR.

**The reference.** The tables stay in the build on every target. A unit test compares `update` with the tables over lengths that cross both paths' stream sizes, from three starting registers. The format's check values in the `CODEC-GROUP` tests run through `update`, so they check the instruction on a host that has it.

**Done when.** The [record](../evidence/read-write-speed/README.md) reports the tables and the instruction on one host for a small and a large frame. CI passes on its Linux x86-64 and macOS AArch64 runners, which between them run both instruction paths.

We chose this because the instruction is in `std`, the one `unsafe` call has a guard a reviewer can read in two lines, and the alternative with no `unsafe` reaches no released build. We accept a second CRC path and the end of the crate-wide `forbid`.

## Consequences

- Checking and encoding a frame cost less on every path: append, read, open's scan of the newest segment, the sealer and the key index.
- The core has `unsafe` for the first time. A reviewer of any change to `codec/crc.rs` checks that every call into a feature function sits behind its detection.
- `#![deny(unsafe_code)]` can be overridden by an `allow` on an item, where `forbid` could not. A new `allow(unsafe_code)` anywhere else needs an ADR, and review has to catch one.
- A processor without the feature runs the tables at the speed it has today. No supported host is known to lack it.
- Two paths compute a format field. A test host checks only its own instruction path against the tables; CI's two architectures cover both. The MSRV job runs on x86-64 only.
- The stream sizes differ: the tables start their streams at 4 KiB, the instruction at 12 KiB. Below 12 KiB the instruction runs in one stream, which is still faster than the tables.
- CLAUDE.md names this ADR beside ADR 0058 in its `unsafe` rule.
- No API, format version or protocol version changes. The bytes written are the same.
- The write path makes the same storage calls in the same order. The change is on the writer's hot path, so it carries an append comparison of `main` against the head in the record.

## Enforcement

- `codec::crc::tests::the_instruction_and_the_tables_agree` in `segment-log-core/src/codec/crc.rs`.
- The `CODEC-GROUP` check values in `segment-log-core/src/acceptance/codec.rs`, on both CI architectures.
- `#![deny(unsafe_code)]` in `segment-log-core/src/lib.rs`: an `unsafe` block outside `codec::crc::update` fails the build.
- The fuzz targets and the format fixtures decode frames that earlier builds wrote with the tables.

## Revisit if

- A supported target appears whose processors lack the feature, or a third architecture needs a path.
- A measurement shows the CRC as a leading cost again. Then reopen Option E.
- `std` gains a safe way to call a function compiled for a detected feature. Then drop the `unsafe` and restore `forbid`.
