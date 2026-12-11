# Changelog

Each release lists its API breaks with a migration note, its format version bumps and the protocol versions it speaks ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md)). The crates and the Go client (`clients/go/vX.Y.Z`) share one version.

## 0.4.1 - 2026-12-11

- **Speaks protocol versions:** 2.

### Fixed

- **Open is faster when the newest segment holds many small groups** ([issue 234](https://github.com/ironflowx/segment-log/issues/234)). Its scan read every frame with two storage calls, and the core's own storage opens and closes the file for each. One caller that waits for each append writes a frame per record, so a 4 MiB segment took about 25,000 calls. The scan now reads 64 KiB at a time. `repair` and `LogReader::open` use the same scan. A `Storage` supplied through the `simulation` feature gets fewer and longer reads from open.

No API break. No format change. The protocol versions are unchanged.

## 0.4.0 - 2026-12-10

- **Speaks protocol versions:** 2.

### API breaks

- **The `rewrite-control` feature is gone** from `segment-log-core` and `segment-log-server` ([issue 231](https://github.com/ironflowx/segment-log/issues/231)). It was test-only: with it, a writable open writes one wrong byte into the bytes it rewrites, which can be the last acknowledged group after a crash. `--all-features` turned it on, so `cargo install segment-log-server --all-features` built a server that can lose acknowledged records. Do not run such a build of 0.3.3 or earlier. **Migration:** remove the feature from your build. The test build is now `RUSTFLAGS='--cfg segment_log_rewrite_control'`.

### Added

- **The error enums are `std` errors, and the handles have `Debug`** ([issue 230](https://github.com/ironflowx/segment-log/issues/230)). `AppendError`, `CommitError`, `OpenError`, `ReadError` and `SealError` implement `Display` and `std::error::Error`, so `?` turns them into `Box<dyn Error>`. `OpenError::Io` and `ReadError::Io` give the I/O error as `source`. `SegmentLog`, `LogReader` and `Pending` implement `Debug`, so `unwrap_err` compiles on the results that hold them. The text is not API.
- **`repair verify` and `repair truncate` list every segment** with its base offset, format version, whether it is sealed, and its length ([issue 232](https://github.com/ironflowx/segment-log/issues/232)). An operator can now see whether a new build has written a later format version before rolling the binary back ([operators.md](docs/operators.md#upgrade-and-rollback)). The JSON gains the field `segments`, and `schema` stays 1.
- **The server says why it stops** ([issue 229](https://github.com/ironflowx/segment-log/issues/229), [ADR 0079](docs/decisions/0079-a-poisoned-writer-keeps-its-cause-and-the-server-says-why-it-stops.md)). It prints a line to stderr for a seal, a signal or a poisoned writer with its cause, where it printed nothing. [operators.md](docs/operators.md#rules-to-keep) says what each cause needs. The exit statuses are unchanged.
- **`poison_cause()`** on `SegmentLog` and `SteppedLog` says why the writer is poisoned ([issue 229](https://github.com/ironflowx/segment-log/issues/229), [ADR 0079](docs/decisions/0079-a-poisoned-writer-keeps-its-cause-and-the-server-says-why-it-stops.md)). `PoisonCause` is a failed storage call with its purpose, error kind and OS error code, damage that a key lookup found with its segment and position, or a panic. `Purpose` is now exported from the crate root without the `simulation` feature. The errors are unchanged.
- **`read_within(from, max, max_bytes)`** on `SegmentLog`, `LogReader` and `SteppedLog` is `read` with a limit on the bytes of stream ids, keys and payloads that it returns ([issue 228](https://github.com/ironflowx/segment-log/issues/228), [ADR 0078](docs/decisions/0078-a-read-can-stop-at-a-byte-limit-and-always-returns-one-record.md)). It returns at least one record when there is one, so a caller that pages cannot get stuck. `read` is unchanged.

### Fixed

- **A server `Read` copies no more records than about one answer holds** ([issue 228](https://github.com/ironflowx/segment-log/issues/228)). One 20-byte request with a large `max` made the server copy up to 83,886 records, about 340 MB of 4 KiB records, to send 2 MiB of them. The server runs the log's only writer, so running out of memory there stopped the log. Every answer that succeeded before is the same. A `Read` that failed only because of damage far past the end of its answer now succeeds.
- **`repair` no longer calls a directory with no segment healthy** ([issue 232](https://github.com/ironflowx/segment-log/issues/232)). `verify` on such a directory, as a mistyped `--dir` can name, exited 0 with "no damage" and left a `LOCK` file there. `truncate` exited 3. Both now exit 2 and create no file.
- **`repair verify` reports a format version that goes backwards** as class E, as [ADR 0066](docs/decisions/0066-append-time-is-advisory-and-versions-never-go-back.md) says. Open refuses a log in which a segment has an older format version than the one before it, which only a hand copy or damage can produce. `verify` found no damage in such a log, and exited 0.
- **A poisoned writer stops the server when the client has gone** ([ADR 0058](docs/decisions/0058-one-server-process-serves-one-log.md)). If the client left before the answer to the append that poisoned the writer, the server dropped that outcome, and kept running until another append arrived. It now exits with status 2.

No format change. The protocol versions are unchanged.

## 0.3.3 - 2026-12-10

- **Speaks protocol versions:** 2.

### Fixed

- **Open no longer writes a wrong byte into the second-newest segment** ([issue 259](https://github.com/ironflowx/segment-log/issues/259)). When the newest segment is not sealed, open reads the footer and locator of the segment before it and writes the same bytes back, to make them durable. It did not check that read. If the read returned a wrong byte once, open wrote that byte into the sealed segment, and every open failed with `Corrupt` after a later roll. No record was lost, but `repair verify` reports such a segment as class C, which `repair truncate` refuses, so it must come back from a copy. Open now fails with `Corrupt` and changes no file when the bytes are not a valid footer and locator.

No API break. No format change. The protocol versions are unchanged.

## 0.3.2 - 2026-12-10

- **Speaks protocol versions:** 2.

### Fixed

- **Open no longer truncates acknowledged groups when a read returns short inside a segment** ([issue 221](https://github.com/ironflowx/segment-log/issues/221), [ADR 0076](docs/decisions/0076-a-read-that-returns-short-inside-a-file-fails-open-and-repair.md)). Open's scan took a read that returned fewer bytes than it asked for as the end of the valid frames, even when the file held the bytes. With no close frame and no later group after it, open then truncated the last acknowledged group, and `repair verify` reported it as a torn tail. The check that keeps open from truncating a sealed segment took such a read of the locator or footer as a segment that is not sealed, so open truncated a sealed newest segment at a damaged group. A short read of a newest segment that holds only its header made open remove the segment, and create a log with a new id when it was the only one. The storage trait lets a read return short only at the end of the file, so open, `LogReader::open` and `repair` now fail with an I/O error and change no file. A short read of an older segment's locator or footer now fails open with `Io` instead of `Corrupt`, and `repair` no longer reports a class A finding with frames missing. The core's own storage never returns such a read; a `Storage` supplied through the `simulation` feature could.
- **A group's write and its flush always use one file descriptor** ([issue 222](https://github.com/ironflowx/segment-log/issues/222)). Since 0.1.0 the sealer has written a rolled segment's closing run while the writer commits groups to the new segment, but the log's storage kept one write handle for both. Each side's call closed the other's handle, so a group's bytes could be written on one descriptor and flushed on another. `fdatasync` still flushed them, but a kernel may not report an earlier writeback error to a descriptor opened after it, and that report is what stops the writer ([ADR 0004](docs/decisions/0004-io-errors-poison-the-writer.md)). Storage now keeps a write handle for each of the two segments. The cost is one more open file for each log.
- **A segment past the writer's limits no longer panics open, `LogReader::open` or `repair`** ([issue 223](https://github.com/ironflowx/segment-log/issues/223)). The writer rolls before a segment's streams pass its footer's 16 MiB frame limit or its keys pass 1,044,225. Open and `repair` relied on that rule for each segment whose groups they scan, so a file that another program wrote, with valid frames past a limit, panicked them, or opened and then stopped the writer at its next roll or seal. They now refuse it. For the newest segment, or the one before it when it lacks its closing run, open and `LogReader::open` fail with `Corrupt` at the group that passes the limit, or at position 4 GiB of a segment file that long, and change no file; `repair verify` scans every segment, and reports class B there. No log that this crate wrote is past a limit.
- **The server bounds a connection's queued answers by bytes as well as by count** ([issue 224](https://github.com/ironflowx/segment-log/issues/224)). A client that pipelined reads and read no answer could hold 64 answers of one `frame_cap` each in the server, 128 MiB at the defaults. The server now stops reading a connection's requests while the answers it has queued there pass one `frame_cap`. A client that sends many requests before it reads any answer can block in its write sooner than before. The Go client's `Pool` reads while it sends; a caller of `Client.Send` must do the same.
- **The Go client checks the length of a stream id, a key and an answer** ([issue 225](https://github.com/ironflowx/segment-log/issues/225)). A stream id or key longer than 65,535 bytes was sent with its length cut to 16 bits, so the server read a different request or closed the connection, and every other request in flight on a `Pool` connection got `ErrUnknown`. `Append` now returns a nil `Request` for one, and sending it fails before any byte is written. `Receive` refuses an answer body longer than 16 MiB and 8 bytes instead of allocating up to 4 GiB, and a short answer no longer allocates the length it names.
- **The server refuses two flag values that it cannot serve with** ([issue 226](https://github.com/ironflowx/segment-log/issues/226)). With `--max-connections 0` it listened and closed every connection. With `--read-only`, `--group-byte-cap` was not checked, and a value of 2 GiB or more panicked each connection's thread at `Hello`. Both now exit with status 1 and the usage line. A read-only server started with a value between 8 MiB and 2 GiB still serves, but its `frame_cap` is now at most 16 MiB, the most that a writer can have.
- **A read of a damaged sealed segment no longer panics in a build with overflow checks** ([issue 227](https://github.com/ironflowx/segment-log/issues/227)). A frame length of 4,294,967,288 or more in an older sealed segment overflowed a 32-bit addition. A release build was not affected: it wrapped, and the read failed with `Corrupt` as it now does in every build. On a 32-bit target, a length near the top of its range in the newest segment's damaged tail also panicked the open, the `LogReader` and `repair`, in a release build too.

No API break. No format change. The protocol versions are unchanged.

## 0.3.1 - 2026-12-09

- **Speaks protocol versions:** 2.

### Changed

- **A reader that pages through a large group pays for its frame once** ([ADR 0074](docs/decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)). A `read` reads, checks and decodes a whole group frame, whatever it returns, so a reader that took a 1 MiB group 100 records at a time paid for the frame 34 times. A log, or a `LogReader`, now holds the one frame a `read` last stopped inside, and the `read` that goes on from there reads no storage. In the newest segment, small groups that follow one another share one storage read of up to 64 KiB. Real storage keeps the read handles of the 8 files that lookups used last, so a read of a sealed segment opens no file. On an Apple M4, a scan of 1 MiB groups goes from 602,810 to 11,798,506 records/s at 100 records a call, and other read shapes gain 1.8 to 5.6 times; one record of the newest segment costs what it did ([record](docs/evidence/read-write-speed/README.md)). The cost: each log and each `LogReader` can hold one group frame of memory between reads and up to 8 more open files, and a held frame does not show later damage to its bytes on storage until another frame replaces it. No API or format change.
- **CRC-32C uses the processor's instruction** ([ADR 0075](docs/decisions/0075-crc-32c-uses-the-processors-instruction-behind-one-unsafe-call.md)). The core asks `std` at run time for the `crc` feature on AArch64 and SSE4.2 on x86-64, and keeps the tables for any other processor. On an Apple M4 the checksum of a 1 MiB frame runs at 30 GB/s instead of 7.7, and of a 280-byte frame at 17.6 instead of 2.6. This is the core's first `unsafe`: one call, behind the detection, with the lint allowed on that function alone; the crate root is now `deny(unsafe_code)`, not `forbid`. The bytes written are the same.
- **A group's bookkeeping no longer grows with the streams in its segment.** The writer merged each group's stream tails into the segment's with a call that rebuilt the whole map. Where a flush costs nothing (a tmpfs), 2,000 groups of 100 records over 100,000 streams take 136 ms instead of 455, and a pipelined build of 3,000,000 records takes 1.86 s instead of 2.21. An append that waits for a flush on a drive gains nothing measurable: the flush is the cost ([record](docs/evidence/read-write-speed/README.md#why-appends-are-not-ten-times-faster)).

### Fixed

- **A `read` no longer fails with `Corrupt` at a close frame that follows a long group in a sealed segment** ([ADR 0071](docs/decisions/0071-a-clean-drop-writes-a-close-frame.md)). Since 0.2.0, a `read` of a sealed segment that went on past a group frame of more than about 64 KiB and met a close frame returned `ReadError::Corrupt` at the close frame's position, from a log or a `LogReader`. The bytes were valid: the `read` looked for the close frame in the one window it reads after a kept frame, and the close frame lay past that window. A sealed segment holds such a close frame when a session dropped the log cleanly and a later session appended to the same segment. The `read` now reads that close frame alone, 32 bytes. Nothing on storage was wrong or changes, so a log that failed this way reads in full with this build. No API or format change.

No API break. No format change. The protocol versions are unchanged.

## 0.3.0 - 2026-11-27

- **Speaks protocol versions:** 2.

### Added

- **A `simulation` feature for deterministic simulation** ([issue 206](https://github.com/ironflowx/segment-log/issues/206), [ADR 0072](docs/decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md), [api.md](docs/architecture/api.md#simulation)). Off by default, it adds `segment_log_core::simulation`: the `Storage` trait that every file operation goes through, a `Clock` trait for every time the log reads, and `SteppedLog`, a log that starts no thread. Its writer, sealer and key filter builder run only when the caller calls `step(Task)`, so one seed that fixes the calls, the storage's results and the clock's readings fixes a whole run. Dropping a `SteppedLog` is a crash, and `SteppedLog::open` on the same storage recovers. The feature adds items only: with it on or off, `SegmentLog` behaves the same. A new `Op` variant will come only in a minor release and be named here, because a storage must handle it.

### Changed

- **`SegmentLog`'s writer thread runs the same steps as `SteppedLog`.** The writer loop is now a state machine that ends each step where the thread would wait; the thread loops over its steps. The storage calls and their order are unchanged ([record](docs/evidence/issue206/README.md)).
- **A segment that outgrows its key index no longer moves every key at once** ([issue 200](https://github.com/ironflowx/segment-log/issues/200)). The active key map's index is 64 small maps instead of one, so an insert that grows one moves about 1/64 of the keys on the writer. An index can take up to about 2 MiB more in a full segment. On a slowed EPYC 7502P, the longest pause when a segment outgrows its index falls from 18 to 1.3 ms ([record](docs/evidence/issue200/README.md)). No API or format change.

### Fixed

- **Open now makes a rolled segment's closing run durable when it finds it only in the page cache** ([ADR 0073](docs/decisions/0073-open-makes-the-second-newest-segments-closing-run-durable.md)). If the process died after the sealer wrote a closing run's footer and locator but before their flush, or that flush failed, the next open read them from the page cache, trusted them and never flushed them. Once the log rolled past that segment, a power loss could drop them, and every later open failed with `Corrupt`. Open now rewrites the second-newest segment's footer and locator in place and calls `sync_all`, as it already rewrites the newest segment's tail ([ADR 0015](docs/decisions/0015-open-makes-the-recovered-tail-durable.md)). That costs one file open, one small read, one small write and one flush at each writable open of a log with more than one segment. A log that an older build already rolled past such a run is not repaired by this open; if power is lost, run the repair tool. No API or format change.

No API break. No format change. The protocol versions are unchanged.

## 0.2.1 - 2026-11-23

- **Speaks protocol versions:** 2.

### Changed

- **A segment's keys share one buffer in its key map** ([issue 154](https://github.com/ironflowx/segment-log/issues/154)). The active key map kept one heap buffer per key, about 226,000 in a full segment of keyed 256-byte records, and freeing them after a roll stalled the writer's own allocations in glibc malloc. Freeing the map is now a few frees. On an EPYC 7502P slowed until the old code misses the paced p99 bound (12.7 ms against 2.1 ms), p99 is now 1.5 ms. Not measured on the 7401P. No API or format change.
- **The first segment after open sizes its key map** for as many keys as the newest sealed segment, as a roll already does (#168), so it does not grow the map on the writer until it holds more keys than that ([issue 154](https://github.com/ironflowx/segment-log/issues/154), #194). The size is capped by the keys this open's `roll_bytes` can hold, so reopening with a smaller roll size does not reserve memory for the old segment's keys. A log with no sealed segment still starts from an empty map, and a segment that outgrows its map still grows it on the writer ([issue 200](https://github.com/ironflowx/segment-log/issues/200)). No API or format change.

## 0.2.0 - 2026-11-20

- **Speaks protocol versions:** 2.

### Format

- **Format version 4** adds the close frame (kind 7) and changes nothing else ([ADR 0071](docs/decisions/0071-a-clean-drop-writes-a-close-frame.md), [format.md](docs/architecture/format.md)). This build reads versions 3 and 4 and writes 4. Its first writable open of a 0.1 log closes the active version 3 segment and rolls into a version 4 segment, or rewrites a header-only one (ADR 0064, rule 12). **The upgrade is one-way:** a 0.1 build refuses the log with `UnsupportedVersion(4)` once this build has opened it for writing, so roll back only before that. `LogReader` changes no file.

### Changed

- **Random reads over many sealed segments no longer reread frame headers** on nearly every call ([issue 177](https://github.com/ironflowx/segment-log/issues/177), [ADR 0069](docs/decisions/0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md)). A log, or a `LogReader`, used to keep the frame tables of at most 16 sealed segments. It now keeps a sparse table per sealed segment, one frame for each 64 KiB, under a 24 MiB budget per view, about 64 GiB of sealed history ([api.md](docs/architecture/api.md#opening-a-directory)). A read of a frame that is not kept reads one window of at most 64 KiB. Header damage found in a sealed segment after its first walk now fails reads of that whole window, not only of the damaged frame.

### Fixed

- **Open no longer drops an acknowledged last group after a clean drop** when its bytes are damaged and nothing follows it ([issue 183](https://github.com/ironflowx/segment-log/issues/183), [ADR 0071](docs/decisions/0071-a-clean-drop-writes-a-close-frame.md)). A clean drop now appends a close frame after its last group and syncs it; it writes none when the writer is poisoned, when a pending closing run failed, or when the segment already ends with one. Open counts a close frame past the damage as proof that the damaged group was acknowledged, and fails with `OpenError::Corrupt { segment, position }` instead of truncating it. A crash, unlike a clean drop, writes no close frame, so damage to the last group before the next group or clean drop is still truncated. No API change.
- **`segment-log-server repair`:** a class F plan whose only proof is a close frame first copies it past the seal run, and then seals, instead of refusing when the run does not fit. The printed plan names the copy; the JSON is unchanged.
- **Go client: a vsock `Dial` no longer fails with `interrupted system call`** when a signal reaches the dialing thread during the connect, as the Go runtime's own `SIGURG` can under a burst of dials ([issue 187](https://github.com/ironflowx/segment-log/issues/187)). The connect is now non-blocking and waits on Go's poller, as `net.Dial` does.

No API change. Format version 4 (one-way upgrade). The protocol versions are unchanged.

## 0.1.1 - 2026-11-20

- **Go client:** `Pool` (`DialPool(network, address, n)`) shares *n* pipelined connections among goroutines. Requests queued on a connection while a write is in progress go out together in the next write, and each answer returns to its caller in request order. A connection holds no more requests in flight than the server reads ahead ([protocol.md](docs/architecture/protocol.md), step 3); a request beyond that waits for an answer. When a connection fails, each request written to it and not answered gets `ErrUnknown` and is never retried by the pool; requests not yet written get `ErrNotSent`. The next request for that connection dials a new one, and gets `ErrNotSent` if that fails. After `Close`, requests get `ErrPoolClosed`. The pool refuses `Hello` ([issue 134](https://github.com/ironflowx/segment-log/issues/134), [ADR 0063](docs/decisions/0063-the-guest-benchmark-shares-pipelined-connections.md)). Additive; no wire change.
- **Speaks protocol versions:** 2.

### Fixed

- **Open no longer drops acknowledged records** when a bad frame in the newest unsealed segment has valid group frames of the log after it ([issue 178](https://github.com/ironflowx/segment-log/issues/178), [ADR 0068](docs/decisions/0068-open-refuses-damage-with-acknowledged-groups-after-it.md)). Open used to truncate at the bad frame and return `Ok`, so the next writer reused those offsets and a retry of a dropped key ran twice. It now fails with `OpenError::Corrupt { segment, position }` at the bad frame and changes no file. A torn tail is still truncated. The same damage in a second-newest segment without its closing run now fails with `Corrupt` at the bad frame instead of `Gap` at the next segment, and `LogReader` on such a log returns `Corrupt` instead of `NotSealed`. No API change.
- **`segment-log-server repair` gains class F** for that case. `truncate` plans it as lossy: `--apply --drop-acknowledged` writes a seal run at the bad frame and leaves the log sealed, and refuses when the run would reach the last acknowledged group frame, or while the second-newest segment lacks its closing run. Class F in a second-newest segment is diagnosed only. The JSON `class` field can now be `"F"`; `schema` stays 1.

No format version change. The protocol versions are unchanged.

## 0.1.0 - 2026-11-18

The first production release. From this release, every later build reads every format version from 3 and speaks every protocol version from 2; no 0.x release removes either. API breaks go only in minor releases.

- **Format version 3**, the baseline. Each group carries a u64 append time that never decreases within a log. Logs written before 0.1 (format versions 0, 1 and 2) are refused with `UnsupportedVersion`.
- **Protocol version 2**, the baseline. `Hello` negotiates a version range. Clients written before 0.1 (protocol version 1) are refused with `UnsupportedVersion`.
- **Speaks protocol versions:** 2.
- **License:** MIT, for the crates and the Go client. The `0.0.1` placeholder crates on crates.io stay Apache-2.0.
- **`segment-log-core`:** append with group commit (one `fsync` per group), per-stream revisions and expected-revision checks, idempotency keys, roll, seal, keyed lookup through each sealed segment's key filter and index, `LogReader` for sealed history, and crash recovery ([api.md](docs/architecture/api.md)).
- **`segment-log-server`:** one process serves one log over a Unix socket or vsock; `--read-only` serves a sealed log; `repair verify|truncate` for a log that opens as `Corrupt` ([server README](segment-log-server/README.md), [ADR 0065](docs/decisions/0065-the-repair-tool-truncates-only-the-newest-segment.md)).
- **Writer tail latency** ([issue 154](https://github.com/ironflowx/segment-log/issues/154)): the active key map is a hash map, sized at each roll so it never grows on the writer (#163, #168); the log filter is built off the writer (#164); the sealer thread writes and flushes a rolled segment's closing run, so appends no longer wait for it ([ADR 0067](docs/decisions/0067-the-sealer-writes-and-flushes-the-closing-run.md), #170). Measurements are in the [issue 154 record](docs/evidence/issue154/README.md).
- **Go client** `github.com/ironflowx/segment-log/clients/go`: appends and reads over either transport.
- **Qualified stack:** Firecracker v1.18.0 on a dedicated local-NVMe host passes every MUST volume requirement ([qualification record](docs/evidence/m7/qualification.md)). Any other stack needs its own qualification.

### Known limits

- In a Firecracker guest, append throughput reaches 52,860 records/s, but the paced p99 at 50,000 records/s is 69 ms, above the latency target ([ADR 0063](docs/decisions/0063-the-guest-benchmark-shares-pipelined-connections.md)).
- On an AMD EPYC 7401P host, the in-process paced p99 at 50,000 records/s was 29 ms against a 1.94 ms bound, measured before the writer tail-latency fixes above. On an EPYC 7502P after #168, but before ADR 0067, it was 4.1 ms against a 1.8 ms bound. With ADR 0067, measured on 2026-11-23 on another EPYC 7401P, it is 13.5 ms against a 2.2 ms bound. The cause is fixed in 0.2.1 ([issue 154](https://github.com/ironflowx/segment-log/issues/154)).
- A Go `Client` is one connection that goroutines cannot share; there is no pooled client yet ([issue 134](https://github.com/ironflowx/segment-log/issues/134)).
- No replication, retention or compaction ([PRD non-goals](docs/prd.md#non-goals)).
