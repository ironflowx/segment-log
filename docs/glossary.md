# Glossary

Use each term with this meaning only. If you need another meaning, use another word.

| Term | Meaning |
| --- | --- |
| **Segment log** | The whole component: one directory that holds one active segment, at most one rolled segment and zero or more sealed segments. Do not call it "the WAL" or "the log file". |
| **Segment** | One append-only file in the directory. Its name is its base log offset. |
| **Active segment** | The segment the writer appends group frames to: the newest segment, unless that segment is sealed. It is the only segment whose group frames recovery can truncate. |
| **Rolled segment** | A segment that a roll ended and whose closing run is not durable yet. It takes no more group frames. At most one exists, the second-newest segment. A crash can leave one behind: the next writable open makes its closing run durable, and it can truncate a torn closing run but never a group frame ([ADR 0061](decisions/0061-a-sealer-thread-builds-the-key-frames-off-the-writer.md), [ADR 0073](decisions/0073-open-makes-the-second-newest-segments-closing-run-durable.md)). |
| **Sealed segment** | A segment whose closing run is durable. It is immutable. Recovery never truncates it. |
| **Roll** | Stop appending group frames to the active segment and create a new active segment. The old one becomes a rolled segment, and a sealed segment once its closing run is durable. |
| **Seal (the log)** | The dispose path: stop admission, commit the last submits, write the footer, the seal frame and the locator, make them durable, close. A sealed log opens read-only. Different from a roll, which seals one segment and keeps the log open. |
| **Record** | One event: stream id, stream revision, optional idempotency key, payload. |
| **Submit** | One `append` call from a caller, holding one or more records. It is the atomic unit for new writes. A fully deduplicated retry confirms existing durable records and appends nothing ([ADR 0024](decisions/0024-fully-matching-retries-ignore-original-grouping.md)). |
| **Group** | The records of one or more submits that the writer writes as one frame and makes durable with one `fsync`. A group is not a transaction. |
| **Frame** | The on-disk form of a group, a key filter, a key index, a footer, a seal, a locator, or a close: length, CRC (cyclic redundancy check), body. See [format.md](architecture/format.md). |
| **Linger** | How long the writer waits for more submits before it writes a group. It runs from the admission of the group's first submit ([ADR 0046](decisions/0046-linger-runs-from-the-first-submits-admission.md)). |
| **Byte cap** | The largest encoded group body, in bytes, including its body header and record entries. It excludes the frame envelope. The writer writes the group when the next new submit would go over it. |
| **Admission byte budget** | The limit on byte charges reserved for accepted, unanswered requests, including queued submits, writer groups and matched retry waiters. A reservation lasts until the request is answered ([ADR 0025](decisions/0025-admission-byte-reservations-live-until-the-answer.md)). |
| **Admission charge** | A request's retained-allocation capacities plus explicit bookkeeping and result allowances under [the API formula](architecture/api.md#admission-charge). It includes unused input capacity and stays fixed until the answer. It is separate from encoded size and total resident memory ([ADR 0026](decisions/0026-admission-charges-retained-allocations.md)). |
| **Log offset** | The index of a record across the whole log, starting at 0. Assigned by the writer. Monotonic. The tail cursor. |
| **Base offset** | The log offset of the first record in a segment or a group. |
| **File position** | The byte position of a frame or record inside one segment. Not an identity that callers store. |
| **Stream** | A named sequence of records inside the log, for example one entity or one run. |
| **Stream id** | The bytes that name a stream. |
| **Stream revision** | The index of a record inside its stream, starting at 0. |
| **Expected revision** | A new record's stream-state precondition. M1 uses `Empty` for a stream with no records and `At(n)` for a stream whose last revision is `n`. There is no unconditional `Any`. The precondition is not stored ([ADR 0030](decisions/0030-expected-revisions-use-empty-and-at.md)). |
| **Idempotency key** | The caller's dedupe token for a record, scoped to the whole log ([ADR 0019](decisions/0019-idempotency-keys-are-scoped-to-the-whole-log.md)). |
| **Watermark** | The log offset just past the last durable record. The writer moves it only after an `fsync` returns success. Readers and acknowledgments never go past it. |
| **Waiting cursor** | A consumer-owned position and policy for waiting until new durable records can be read. It lives above the core and is distinct from waiting for a submit's result through `Pending::wait` ([ADR 0035](decisions/0035-waiting-cursors-belong-above-the-core.md)). |
| **Acknowledgment (ack)** | The success result of a submit. Its records are durable, if the storage meets its [contract](architecture/overview.md#storage-contract). A deduplicated retry can confirm records from several original groups. |
| **Indeterminate** | The result when the writer cannot tell whether a submit is durable, for example after an `fsync` error or a lost writer reply. Reopen before resolving the outcome. Fully keyed requests can confirm survivors by retry; [mixed and unkeyed requests](architecture/api.md#retry-after-an-unknown-outcome) have narrower guarantees. |
| **Poisoned** | The writer's state after a write-path I/O or integrity failure, or after the writer stops unexpectedly. It accepts no more submits until the log is reopened. Its **poison cause** says why. |
| **Poison cause** | The first failure that the writer saw and that poisoned it: a failed storage call, damage that a key lookup found, or a panic. The open log keeps it in memory, and a reopen clears it ([ADR 0079](decisions/0079-a-poisoned-writer-keeps-its-cause-and-the-server-says-why-it-stops.md)). |
| **Close frame** | A frame that a clean drop appends after its last group is durable (format version 4, [ADR 0071](decisions/0071-a-clean-drop-writes-a-close-frame.md)). It holds no record. A valid close frame after damage proves the damaged group was acknowledged. Not a shutdown marker: open always scans. |
| **Torn tail** | Bytes at the end of the active segment that do not form a complete, CRC-valid frame. Recovery removes them. |
| **Writer epoch** | A number that each opening writer gets: one more than the highest epoch in any segment ([ADR 0047](decisions/0047-writer-epoch-from-every-segment.md)). Every frame stores it, inside the span that the CRC covers. |
| **Log id** | A random id that the log gets at creation. Every segment header stores it, and every frame's CRC covers it ([ADR 0049](decisions/0049-frame-crcs-cover-the-log-id.md)). |
| **Footer** | A frame near the end of a sealed segment. It lists each stream in that segment: stream id, last revision, last log offset, last file position. |
| **Key filter** | A frame that a roll writes before the footer (from M4). It answers "this key is certainly not in this segment" or "maybe" for an idempotency key's hash. A writable open of a log that is not sealed keeps every sealed segment's key filter in memory ([ADR 0048](decisions/0048-sealed-segments-carry-a-key-filter-and-index.md)). |
| **Key index** | A frame that a roll writes after the key filter (from M4). It lists the segment's key hashes, sorted, each with the file position of the frame that holds its record. The writer reads one page of it after the key filter answers "maybe". |
| **False hit** | A key filter "maybe", or a key index entry with the same hash, for a key that the record does not hold. The writer compares the key bytes, so a false hit is never a match. |
| **Locator** | The last frame of a sealed segment (from M4). It holds the footer's file position, so that open can find the footer from the end of the file. |
| **Closing run** | The frames that end a segment, after its last group frame or close frame: a key filter, a key index, a footer and a locator at a roll, or a footer, a seal frame and a locator when the log is sealed. They are valid only together ([format.md](architecture/format.md#rules-for-readers)). |
| **Sealer** | The thread that builds a rolled segment's closing run and writes it, off the writer thread ([ADR 0061](decisions/0061-a-sealer-thread-builds-the-key-frames-off-the-writer.md), [ADR 0067](decisions/0067-the-sealer-writes-and-flushes-the-closing-run.md)). A task in a stepped log. It does not seal the log: the writer writes the closing run of a seal. |
| **Log reader** | A read-only handle (`LogReader`) on a sealed log. It takes no lock and writes nothing. |
| **Accept queue** | The bounded queue between callers and the writer thread. Its count limit and the admission byte budget can each cause a capacity refusal with `Full`. |
| **Full** | An immediate refusal when a size-eligible request lacks current queue capacity or admission byte budget. It retains no reservation and appends nothing. |
| **Tail map** | The in-memory map from stream id to the stream's latest revision and log offset. A cache. |
| **Frame table** | The in-memory list of one sealed segment's kept frames: some of its group frames, one for each read window of file position, with their positions and offsets ([ADR 0069](decisions/0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md)). The first `read` that needs the segment builds it. The log keeps the tables under a [byte budget](architecture/api.md#opening-a-directory) and drops the least recently used. A cache. |
| **Read window** | The length of file position, 64 KiB, that reads work in: a frame table keeps the first group frame at or after each multiple of it, and one storage read of small group frames covers about one window ([ADR 0069](decisions/0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md), [ADR 0074](decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)). Not an option. Only test and fuzz builds change it. |
| **Held frame** | The one group frame that a log, or a `LogReader`, keeps in memory after a read stopped inside it, or just before it at a byte limit, so that the next `read` goes on without reading storage ([ADR 0074](decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)). Not a kept frame, which is a frame with an entry in a frame table. A cache. |
| **Cache** | Any state that the log can rebuild by reading segments. A cache is never the only copy of a fact. |
| **Volume** | Every layer that holds one log directory: the guest filesystem, the guest block device, the VMM, the host storage and the durable media. Its requirements are in [volume-requirements.md](architecture/volume-requirements.md). |
| **Failure domain** | The failure events after which a volume still holds every acknowledged record. [ADR 0040](decisions/0040-volumes-meet-testable-minimum-requirements.md) sets the minimum, and each deployment declares the rest. |
| **Handoff** | Passing a log from the guest that wrote it to the component that reads it after that guest is gone. The volume outlives the guest, one kernel has it at a time, and a sealed log goes to a read-only reader while an unsealed one first gets writable recovery. The deployment owns it ([ADR 0033](decisions/0033-deployment-owns-volumes-and-reader-handoff.md)). The `HANDOFF` case tests it. |
| **Message** | One unit of the server's [wire protocol](architecture/protocol.md): an 8-byte header and a body. A request or an answer. Not a frame, which is on disk. |
| **Conformance case** | One JSON file in `conformance/` that lists requests to a server and the answers it must give. Every transport runs the same cases ([testing.md](architecture/testing.md#m6-transport-order-and-conformance)). |
| **Wire vector** | One line of a `conformance/wire-vN.txt` file: a whole message written byte for byte from protocol.md's tables, with a name. The server tests and the Go client both check it. |
| **Qualification record** | A document in `docs/` that identifies one stack and gives the evidence and result for each volume requirement ([ADR 0032](decisions/0032-qualify-deployment-storage-before-m6.md), [ADR 0040](decisions/0040-volumes-meet-testable-minimum-requirements.md)). |
| **Handoff record** | The document that names one stack's surviving volume, its writer and reader mount paths, its reader and its handoff procedure ([testing.md](architecture/testing.md#surviving-volume-handoff-before-m6)). For the M7 stack it is [docs/evidence/m7/handoff.md](evidence/m7/handoff.md). |
| **Stepped log** | A `SteppedLog`: a segment log that starts no thread. Its writer, sealer and key filter builder run only as steps that the caller schedules ([ADR 0072](decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md)). |
| **Step** | One unit of a task's work in a stepped log. A writer step ends where the writer thread would wait, or after one group, a roll, a seal, a close or poison. |
| **Task** | The background work that a stepped log's caller schedules: the writer, the sealer or the key filter builder. |
| **Crash point** | A storage call that a simulated storage fails, after which it fails every call until the caller builds the crash image and reopens the log. |

## Diagrams

Each diagram groups related terms from the table. Terms are in the same words as the table.

### What is on disk

```text
segment log = one directory
├─ LOCK
├─ 00000000000000000000.seg      sealed segment   (name = base offset)
├─ 00000000000000000412.seg      sealed segment
└─ 00000000000000000977.seg      active segment   (newest, writer appends here)

one segment:
┌────────┬─────────┬─────────┬─────┬────────┬────────┬────────┬─────────┐
│ header │ frame   │ frame   │ ... │ key    │ key    │ footer │ locator │
│        │ (group) │ (group) │     │ filter │ index  │        │         │
│log id  │ epoch   │ epoch   │     │        │        │streams │→ footer │
└────────┴─────────┴─────────┴─────┴────────┴────────┴────────┴─────────┘
                                   └──── closing run (a roll's) ─────────┘
the final segment of a sealed log ends: ... [ footer ][ seal ][ locator ]
                                            (no key frames)
frame = length + CRC + body.  File position = a byte spot inside this file.
```

### What is stored

```text
stream "order-7":    rev 0     rev 1            rev 2
stream "order-9":         rev 0         rev 1
                     │    │    │    │    │    │
log, in order:       0    1    2    3    4    5     ← log offset (whole log, from 0)
                     ▲
                     base offset (first record of a segment or group)

record = stream id + stream revision + optional idempotency key + payload
expected revision = what the caller thinks the stream's revision is (not stored)
```

### Write path

```text
caller ─ submit ─┐
caller ─ submit ─┼─► accept queue ─► writer thread
caller ─ submit ─┘   (full → Full)      │ waits up to linger, stops at byte cap
                                        ▼
                               group (many submits, one frame)
                                        │
                                  write + fsync
                                        │
                  ┌─────────────────────┴───────────────────────┐
              success                                          error
                │                                                │
    watermark moves past the group                   writer is poisoned
    submits get an ack                               group → Indeterminate

   offsets:  0 ─────── 40 │ 41 ─── 55
                          ▲ watermark (readers and acks stop here)
                 durable  │  written, not yet fsynced
```

### Crash and recovery

```text
before the crash:  [ok frame][ok frame][ok frame][ half a frame
after open:        [ok frame][ok frame][ok frame]
                                                 └ torn tail (bad length or CRC): cut off

each open:  writer epoch = highest epoch seen + 1
caller after Indeterminate: reopen, resolve keyed records with the same keys
mixed or unkeyed original: follow the API's limited retry guarantees
```

### Caches and sealed-log reading

```text
cache = anything the log can rebuild by reading segments
┌───────────────────────────────────────────────────────────┐
│ tail map: stream id → latest revision, log offset         │
│ frame table: per sealed segment, built on read, bounded   │
│ held frame: the one frame a read last stopped inside      │
│ key filters: one per sealed segment, loaded at open       │
└───────────────────────────────────────────────────────────┘

writer looking for a key (from M4):
  current group → active key map → key filter of each sealed segment,
  newest first → on "maybe": one key index page → the record's frame
  → compare the key bytes (a different key is a false hit)

sealed segment, read from the end:
  ... [ footer ][ seal ][ locator ] ◄── start here (final segment)
          ▲                   │
          └───────────────────┘   locator holds the footer's file position
  footer lists every stream: last revision, last offset, last position

log reader = read-only handle on a sealed log (no lock, writes nothing)
```
