# API

Status: the public API of `segment-log-core`. It changes only as [ADR 0064](../decisions/0064-the-0-1-compatibility-promise.md) allows, and the `semver` CI job checks it against the last release. A change in behavior needs an ADR. This file is the only source for the public signatures and the default values.

## Milestone availability

This file describes the API as it is now. The table gives the milestone or release of the main parts.

| From milestone | Behavior |
| --- | --- |
| M1 | `SegmentLog::open`, `append`, `watermark`, bounded `read`, `stream_head`, `Pending::wait`, and writer-draining `Drop`. Expected revisions, key matching, recovery, poisoning and admission limits follow the accepted rules below. |
| M3 | Segment roll and the effect of `roll_bytes`, multi-segment recovery and cross-segment log-id comparison under [ADR 0042](../decisions/0042-log-id-comparison-fixtures-start-with-multiple-segments.md). |
| M4 | `seal`, `LogReader`, sealed-log read-only open, footers and locators, and retained-key lookup through each sealed segment's key filter and key index ([ADR 0048](../decisions/0048-sealed-segments-carry-a-key-filter-and-index.md)). |
| 0.3 | The [`simulation`](#simulation) module behind the `simulation` feature: the storage trait, the clock and `SteppedLog` ([ADR 0072](../decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md)). |

## Target signatures and defaults

```rust
use std::path::Path;
use std::time::Duration;

pub type LogOffset = u64;
pub type Revision = u64;

pub struct Options {
    /// How long the writer waits for more submits after the first one.
    pub linger: Duration,          // default 1 ms
    /// Largest group body in bytes. A submit that cannot fit alone gets TooLarge.
    pub group_byte_cap: usize,     // default 1 MiB; at most the group body limit in format.md
    /// From M3, roll the active segment when it reaches this size.
    pub roll_bytes: u64,           // default 64 MiB; at most the roll size limit in format.md
    /// Submits the accept queue holds before append returns Full.
    pub queue_capacity: usize,     // default 4096
    /// Accounting ceiling for accepted, unanswered requests, including retry waiters.
    pub pending_byte_budget: usize, // default 16 MiB; retained-allocation charges
}

impl Default for Options { /* the defaults above */ }

/// One log directory, open for writing or read-only after seal.
/// Send + Sync: share it with Arc and call append from many threads.
pub struct SegmentLog { /* … */ }

impl SegmentLog {
    /// Creates the directory or the log if needed, takes the lock, recovers,
    /// makes the kept prefix durable, and starts the writer thread.
    pub fn open(dir: impl AsRef<Path>, options: Options) -> Result<SegmentLog, OpenError>;

    /// Puts the submit in the accept queue and returns at once.
    /// Never waits for queue capacity or admission byte budget.
    /// Rejects repeated keys within the submit with Invalid before queuing it.
    /// Returns TooLarge for an impossible size fit or charge overflow.
    pub fn append(&self, submit: Submit) -> Result<Pending, AppendError>;

    /// The offset just past the last durable record.
    pub fn watermark(&self) -> LogOffset;

    /// Records in log order from `from`, up to `max` records, never past the watermark.
    /// Returns an empty vector if max is zero or from is at or past the watermark.
    pub fn read(&self, from: LogOffset, max: usize) -> Result<Vec<Record>, ReadError>;

    /// As read, but it stops at the last record that keeps the sum of the record sizes within
    /// max_bytes (ADR 0078). A record's size is the lengths of its stream id, its key and its
    /// payload. Very small records use more memory than max_bytes: each Record is about 88 bytes
    /// beside its fields.
    /// Returns at least one record, whatever its size, unless max is zero or from is at or past
    /// the watermark. So max_bytes 0 returns exactly one, and an empty result never means that the
    /// limit was too small.
    /// A damaged group that it must read fails the call, also when it lies just after the last
    /// record that fits. A large max copies the newest segment's list of groups from `from`
    /// to `from + max`, whatever max_bytes is.
    pub fn read_within(&self, from: LogOffset, max: usize, max_bytes: usize)
        -> Result<Vec<Record>, ReadError>;

    /// The latest durable revision and offset of one stream, from the tail map.
    pub fn stream_head(&self, stream: &[u8]) -> Option<StreamHead>;

    /// Why the writer is poisoned, or None while it is not.
    pub fn poison_cause(&self) -> Option<PoisonCause>;

    /// Stops admission, commits the queued submits, writes the footer, the
    /// seal frame and the locator, and makes them durable. Takes &self because other threads
    /// can hold the same Arc: from the moment seal starts, their append gets
    /// Sealed. read, watermark and stream_head keep working on the sealed log.
    /// A second call returns Ok(()).
    pub fn seal(&self) -> Result<(), SealError>;
}

/// Dropping the last handle stops admission, lets the writer commit what is
/// already queued, joins the writer thread, and releases the lock. If seal was
/// not called, the log is not sealed. From 0.2, once every group is durable and
/// the writer is not poisoned, it appends one close frame and syncs it, so that
/// open refuses later damage to the last group instead of truncating it (ADR 0071).
impl Drop for SegmentLog { /* … */ }

/// A read-only view of a sealed log (ADR 0016). Takes no lock and writes
/// nothing, so it works on a read-only volume and many can open at once.
/// Send + Sync. M4.
pub struct LogReader { /* … */ }

impl LogReader {
    /// Checks the headers and reads the segments without changing any file.
    /// Fails with NotSealed if the log has no seal frame.
    pub fn open(dir: impl AsRef<Path>) -> Result<LogReader, OpenError>;
    pub fn watermark(&self) -> LogOffset;
    pub fn read(&self, from: LogOffset, max: usize) -> Result<Vec<Record>, ReadError>;
    pub fn read_within(&self, from: LogOffset, max: usize, max_bytes: usize)
        -> Result<Vec<Record>, ReadError>;
    pub fn stream_head(&self, stream: &[u8]) -> Option<StreamHead>;
}

pub struct Submit {
    /// At least one record. New records commit all or none.
    /// A fully deduplicated retry only confirms existing durable records.
    /// Present keys must be distinct within the submit.
    pub records: Vec<NewRecord>,
}

pub struct NewRecord {
    pub stream: Vec<u8>,                 // within the stream id limit in format.md
    pub expected: ExpectedRevision,
    /// Scoped to the whole log. Within the key limit in format.md when present.
    pub key: Option<Vec<u8>>,
    pub payload: Vec<u8>,
}

/// The preconditions (ADR 0030). There is no unconditional Any variant.
pub enum ExpectedRevision {
    /// The stream has no records. A successful append gets revision 0.
    Empty,
    /// The stream's current last revision is exactly this value.
    At(Revision),
}

/// The result handle for a submit, including a matched pending retry.
pub struct Pending { /* … */ }

impl Pending {
    /// Blocks until the writer answers this submit. If the writer thread stops
    /// without an answer (a panic), returns Indeterminate.
    pub fn wait(self) -> Result<Committed, CommitError>;

    /// Returns the answer without blocking if the writer has given it, as `wait`
    /// would, or hands this handle back. A server uses it to send every answer that
    /// is ready in one write.
    pub fn try_wait(self) -> Result<Result<Committed, CommitError>, Pending>;
}

pub struct Committed {
    /// One entry for each record, in submit order.
    /// A retry's original positions need not have increasing offsets.
    pub records: Vec<Position>,
    /// True when the submit reused original records and appended nothing.
    /// Those records are durable before this result is returned.
    pub deduplicated: bool,
}

pub struct Position {
    pub offset: LogOffset,
    pub revision: Revision,
}

pub struct Record {
    pub offset: LogOffset,
    pub stream: Vec<u8>,
    pub revision: Revision,
    pub key: Option<Vec<u8>>,
    pub payload: Vec<u8>,
}

pub struct StreamHead {
    pub revision: Revision,
    pub offset: LogOffset,
}

/// Returned at once by append. Nothing was queued.
pub enum AppendError {
    Full,                  // size-eligible submit lacks current queue or byte capacity
    TooLarge,              // exceeds group cap or total byte budget, or charge overflows
    Invalid(&'static str), // empty submit, repeated key, or a field outside its limits
    Sealed,                // seal has started or finished
    Poisoned,              // an earlier I/O error; reopen the log
}

/// Returned by Pending::wait.
pub enum CommitError {
    /// A new record would exhaust the log-offset or stream-revision space.
    /// Nothing was appended and the writer remains usable.
    Exhausted,
    /// Record `index` had the wrong expected revision. `actual` includes earlier
    /// valid pending records and is None when the stream has no records.
    /// Nothing was appended. No offset was used.
    WrongRevision { index: usize, actual: Option<Revision> },
    /// First record in submit order whose key matches a pending or durable
    /// record with a different stream or payload. The whole submit is rejected.
    KeyConflict { index: usize },
    /// A matching pending or durable record is mixed with a new or unkeyed
    /// record. The whole submit is rejected. KeyConflict takes precedence.
    PartialRetry,
    /// An I/O error happened while this submit was in flight. It might be
    /// durable. Reopen the log. Fully keyed requests can resolve survivors
    /// through retry; mixed and unkeyed requests need reconciliation.
    /// Also returned to a retry matched to that in-flight submit.
    Indeterminate,
    /// The writer was poisoned before it wrote this submit. Nothing was
    /// written. Reopen the log and retry.
    Poisoned,
}

pub enum OpenError {
    Exhausted,                                    // no next writer epoch; no recovery mutations
    Locked,                                        // another process holds LOCK
    InvalidOptions(&'static str),                  // an option outside its limits
    Corrupt { segment: LogOffset, position: u64 }, // bad frame in a sealed segment
    LogIdMismatch { segment: LogOffset },
    Gap { segment: LogOffset },                    // does not start where the one before it ends
    NotSealed,                                     // LogReader::open on a log with no seal frame
    UnsupportedVersion(u16),                       // a segment's format version outside 3..=the build's own
    Io(std::io::Error),
}

pub enum ReadError { Corrupt { segment: LogOffset, position: u64 }, Io(std::io::Error) }
pub enum SealError { Poisoned }

/// The first failure that the writer saw and that poisoned it (ADR 0079).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoisonCause {
    /// A storage call failed. `code` is the OS error code, if the error has one.
    Io { purpose: Purpose, kind: std::io::ErrorKind, code: Option<i32> },
    /// A key lookup found damage. `position` is the start of the damaged group
    /// frame or key index page.
    Corrupt { segment: LogOffset, position: u64 },
    /// The writer, the sealer or a step of a SteppedLog panicked.
    Panicked,
}
```

`Purpose` is the enum of the [`simulation` module](#simulation), and the crate root exports it in every build.

## Behavior notes

- **Errors and `Debug`.** `AppendError`, `CommitError`, `OpenError`, `ReadError` and `SealError` implement `Display` and `std::error::Error`. The `Io` variants give their `std::io::Error` as `source`, and their own text does not repeat it. `SegmentLog`, `LogReader` and `Pending` implement `Debug`, which gives only the name of the type. The text of `Display` and `Debug` is not API: match on the variant.
- **Poison cause.** `poison_cause` gives the first failure that the writer saw, and it never changes while the log is open ([ADR 0079](../decisions/0079-a-poisoned-writer-keeps-its-cause-and-the-server-says-why-it-stops.md)). It is there before any caller gets `Poisoned` or `Indeterminate` for it. A panic is the exception: a caller can get `Indeterminate` a moment before. A key index page with a valid checksum can name a place inside the groups where no frame starts; `position` is then that place. A lookup read that ends early is `Io` with `UnexpectedEof`, and a sealer thread that does not start is `Io` with purpose `Roll`. When the sealer and a group fail at almost the same time, the cause can be either. It lives in the open log, not on storage, so a new open starts with `None`, and a failure while the last handle drops is not reported. The text of its `Display` is not API.
- **Admission byte budget.** The queue-count limit and `pending_byte_budget` both apply ([ADR 0025](../decisions/0025-admission-byte-reservations-live-until-the-answer.md)). A size-eligible submit reserves its [retained-allocation charge](#admission-charge) before acceptance; unavailable current queue capacity or byte budget gives `Full` immediately. Every accepted request, including a retry, holds its reservation while queued, grouped or waiting for a pending match. Dequeueing and retry matching do not release it. Release happens when the request is answered, without waiting for the caller to consume the result. Failed admission retains no reservation. Terminal rejection, success, poisoning and writer shutdown release the reservation. Dropping `Pending` does not release a request that is still being processed. The default is an accounting ceiling without a budget-sized preallocation ([ADR 0027](../decisions/0027-default-admission-budget-is-an-accounting-ceiling.md)).
- **Permanent size refusal.** From M1, `append` returns `TooLarge` if the encoded submit cannot fit in one group, its charge exceeds the entire configured admission budget, or charge arithmetic overflows ([ADR 0028](../decisions/0028-too-large-is-distinct-from-temporary-full.md)). Check size eligibility before reserving capacity or queuing. Equality with a limit is allowed if enough capacity is currently available. `Full` is only for temporary capacity exhaustion of a size-eligible request. Both errors are immediate, retain no reservation, consume no offset or revision, and do not poison the writer. Retrying an unchanged `TooLarge` request under unchanged limits cannot succeed merely because other requests finish. The rule also applies to retries.
- **Key scope.** A key is scoped to the whole log ([ADR 0019](../decisions/0019-idempotency-keys-are-scoped-to-the-whole-log.md)). Lookup uses the key bytes alone. Reusing a retained key on a different stream follows the key-conflict rule, even if the payload matches. Callers must choose keys across all streams in the log.
- **Key lifetime.** A key remains valid while the segment holding its record is retained, including after roll and reopen ([ADR 0031](../decisions/0031-keys-live-with-retained-segments.md)). Rolling or sealing does not expire it. Segment deletion expires the key under R13. Open scans only the newest segment, and the writer finds older keys through each sealed segment's key filter and key index ([ADR 0048](../decisions/0048-sealed-segments-carry-a-key-filter-and-index.md)). No option controls this: the filter density is a format constant, and key-cache memory has no fixed upper limit.
- **Repeated keys within a submit.** From M1, `append` rejects the whole submit with `Invalid` before queuing it if two records carry the same key bytes ([ADR 0020](../decisions/0020-reject-repeated-keys-within-a-submit.md)). The rule applies regardless of stream, payload or expected revision. Nothing is written, and no offset or revision is consumed. Multiple records without a key are allowed, subject to the other checks.
- **Same bytes.** For a key match, "same bytes" means the same stream id and the same payload. The expected revision is not compared, because a retry usually carries a stale one. For durable records, the writer reads and validates the original frame before comparing its record. For pending records, it compares against the buffered original submit. It does not trust a hash: a record whose key bytes differ is a false hit, never a match or a `KeyConflict`. A read error, unexpected EOF, bad CRC, malformed frame or malformed key index page during this writer lookup poisons the writer under [ADR 0004](../decisions/0004-io-errors-poison-the-writer.md). It is never a missing key or a `KeyConflict`. The unfinished current group, including the lookup request and its dependent retry waiters, gets `Indeterminate`; queued requests get `Poisoned`.
- **Conflicting key reuse.** From M1, a key that identifies a pending or durable record with a different stream or payload rejects the whole new submit with `CommitError::KeyConflict { index }` ([ADR 0022](../decisions/0022-reject-conflicting-key-reuse-from-m1.md)). The index names the first conflicting record in submit order. This check precedes expected revisions. The rejected submit writes nothing and consumes no offset or revision. It leaves the original submit and its retry waiters unchanged and does not poison the writer. A pending original need not be flushed to reject the conflict.
- **Fully matching retry.** From M1, if every record has a distinct key and every key matches a pending or durable record with the same stream and payload, the submit is a fully deduplicated retry ([ADR 0024](../decisions/0024-fully-matching-retries-ignore-original-grouping.md)). It may select subsets, reorder records, combine original submits, or mix pending and durable matches. Expected revisions are ignored. It appends nothing and consumes no offset or revision. Success waits until every referenced record is durable and covered by the published watermark, then returns original positions in request order with `deduplicated: true`. Offsets need not increase. A record without a key is never deduplicated.
- **Mixed reused and new records.** From M1, a submit with at least one matching pending or durable record and at least one new or unkeyed record is rejected with `CommitError::PartialRetry` ([ADR 0023](../decisions/0023-reject-mixed-reused-and-new-records-from-m1.md)). The whole submit writes nothing and consumes no offset or revision. Existing submits and their retry waiters are unchanged. The rejection neither poisons the writer nor waits for a matching pending original to become durable. Any `KeyConflict` takes precedence; both errors precede expected-revision checks. If no record matches an existing key, the submit follows ordinary expected-revision checks, including when fresh keyed records are mixed with unkeyed records.
- **Pending retry outcome.** Normal admission checks and queue limits apply, and `append` does not wait for durability. A matched retry referencing pending records waits for their existing group's successful flush and watermark publication, without another append or flush solely for the retry ([ADR 0021](../decisions/0021-exact-pending-retries-wait-for-the-original.md), [ADR 0024](../decisions/0024-fully-matching-retries-ignore-original-grouping.md)). If a referenced in-flight group fails, the matched retry gets `Indeterminate`, even if some matches were already durable. A request still queued when the writer is poisoned gets `Poisoned`. All-durable matches need no new flush.
- **Atomic writes and retry confirmation.** New records in a submit commit all or none. A fully deduplicated retry only confirms that its referenced records are durable. It creates no new transaction and does not assert that the records originally committed atomically together ([ADR 0024](../decisions/0024-fully-matching-retries-ignore-original-grouping.md)).
- **Initial defaults and tuning.** The defaults above are the benchmark baseline ([ADR 0036](../decisions/0036-measure-the-existing-defaults-before-tuning.md)). Report any changed options as separately named experimental configurations. Default changes require measurement evidence, a recorded reason and matching code and documentation updates in the same change.
- **Waiting for future records.** Waiting cursors live above the core ([ADR 0035](../decisions/0035-waiting-cursors-belong-above-the-core.md)). The core exposes `watermark()` and bounded `read()` without a native watermark-wait or subscription API. The consumer owns cursor positions, polling or scheduling, cancellation and timeouts. `Pending::wait` still waits for one submit's result and is not a general waiting cursor. A future notification primitive needs a separate decision based on a concrete consumer need.
- **Expected revisions.** A record expects `Empty` or `At(n)`; there is no `Any` ([ADR 0030](../decisions/0030-expected-revisions-use-empty-and-at.md)). `Empty` requires no records in the stream and assigns the first revision zero. `At(n)` requires the current last revision to equal `n` and assigns the next revision `n + 1`. A mismatch rejects the entire submit with `WrongRevision`, the failing record's index, and the current revision or `None` for a stream with no records. It consumes no offset or revision and leaves no pending changes. A fully matching retry ignores expected revisions after checking keys.
- **Order of checks.** Admission follows the [order below](#admission-and-answer-ordering). The writer checks keys for the whole submit, with `KeyConflict` before `PartialRetry`. For new submits, it then checks expected revisions, record by record. Records in the same submit and earlier pending submits count, in order of admission (R12). For a second record to the same stream in one submit, use `At(revision of the first)`.
- **A sealed log** opens read-only. `append` returns `Sealed`. `SegmentLog::open` takes the lock for the tail rewrite of open step 8, then releases it, as `seal` does, so several handles can open a sealed log at once. A failed seal leaves the writer poisoned: a later `seal` and every `append` return `Poisoned`.
- **Directory and volume ownership.** The deployment or runner provisions, mounts and preserves the volume, supplies the directory to `SegmentLog::open`, and arranges the post-guest reader handoff ([ADR 0033](../decisions/0033-deployment-owns-volumes-and-reader-handoff.md)). The core validates, recovers and reads files in that directory. Each deployment names its mount paths and reader component; the [handoff record](../evidence/m7/handoff.md) does this for the M7 stack. Required writable recovery follows the existing API rather than an automatic deployment action inside the core.
- **Complete-history retention.** M1–M7 retain all valid history segments without segment-level retention or automatic expiry ([ADR 0037](../decisions/0037-retain-complete-logs-through-current-milestones.md)). Deployment owns whole-log archival and expiry. The core gains no retention option or deletion endpoint. Existing recovery cleanup remains unchanged and does not authorize deletion of valid history.
- **A reader after the guest is gone** uses `LogReader`, not `SegmentLog::open`, so that it changes nothing on the volume. It opens only a sealed log. A directory with no segment, or whose newest segment does not end in a complete seal run, gives `NotSealed`. A missing directory gives `Io`. To read an unsealed log, open it with `SegmentLog::open` on a writable volume and call `seal`.
- **Corrupt is for a human to resolve.** `OpenError::Corrupt { segment, position }` names the file and the byte where open stopped. Open never repairs it, because it cannot tell a torn tail from a bad frame in a sealed segment, and truncating a sealed segment drops acknowledged records. From 0.1.1, an unsealed newest segment also fails with it when a valid group frame of this log follows the bad frame, because that frame was acknowledged ([ADR 0068](../decisions/0068-open-refuses-damage-with-acknowledged-groups-after-it.md)). From 0.2, a clean drop's close frame after the bad frame proves the same, so damage to the last group after a clean drop also fails with it ([ADR 0071](../decisions/0071-a-clean-drop-writes-a-close-frame.md)). A segment that open scans and that passes a [limit](format.md#limits) every writer keeps fails with it too, and no repair applies. From M4, frame CRCs cover the log id, so a caller's payload cannot cause it ([ADR 0049](../decisions/0049-frame-crcs-cover-the-log-id.md)). The [operator repair](#operator-repair) command diagnoses it and, for a bad frame in the newest segment, truncates it ([ADR 0065](../decisions/0065-the-repair-tool-truncates-only-the-newest-segment.md)).
- **Options.** `open` checks the [option limits below](#option-validation) before creating or changing files. An invalid option returns `InvalidOptions`.
- **Thread model.** One writer thread, owned by `SegmentLog`. Callers never write files.

## Admission and answer ordering

[ADR 0038](../decisions/0038-m1-admission-and-recovery-boundaries.md) records the boundary choices. `append` checks in this order:

1. Structural validation, including empty submits, field limits and repeated keys. Failure returns `Invalid`.
2. Standalone [encoded group-body size](format.md#group-record-entry) and [admission charge](#admission-charge). An impossible fit or arithmetic overflow returns `TooLarge`.
3. Writer state. An observed poisoned or stopped writer returns `Poisoned`, including after a writer panic. Otherwise, a sealing or sealed log returns `Sealed` from M4.
4. Current queue and byte capacity. A size-eligible request that lacks either returns `Full`. Successful admission reserves the charge and enqueues the request. Failed admission retains no reservation.

The state check also covers a disconnected queue. Admission concurrent with writer failure can either refuse with `Poisoned` or return a `Pending` whose result reports the failure. It cannot leave a result waiting forever. An existing `Pending` whose writer stops without answering still returns `Indeterminate`, as specified above. Detecting writer failure releases all outstanding admission reservations, including when result handles have been dropped.

The writer finalizes `KeyConflict`, `PartialRetry` and `WrongRevision` when classification finishes. A fully matching retry with only durable matches succeeds after validation against the published watermark. These results do not wait for linger, a new group write or another flush. They release their reservations when finalized, and a later group failure cannot change them. A retry with pending matches still waits for those matches' durability result.

Revision checks use a writer view that includes earlier valid pending records and earlier records in the same submit. `WrongRevision.actual` reports that view at the failing record. Public `stream_head` reports only the durable view below the watermark, so it can temporarily report an older revision. An earlier pending group can fail after the rejection. Neither the reported `actual` nor the rejection acknowledges those pending records.

## Retry after an unknown outcome

Give every record a distinct key when the caller needs to resolve an unknown append outcome through deduplication. Preserve the keys, stream ids, payloads and original expectations on replay. A fully matching retry confirms the original positions even with stale expectations. If no key survived, normal expected-revision checks apply and can return `WrongRevision`. A known terminal rejection did not append new records and carries no promise that an unchanged replay will succeed.

A mixed keyed and unkeyed submit is allowed as a new write. If it survives, an exact replay gets `PartialRetry`. That response alone does not prove the whole original survived: it also occurs when the keyed record exists but the unkeyed record was never written. A fully unkeyed survivor has no deduplication path. An exact replay with its original expectations fails with `WrongRevision`; changing the expectations to the new head can append the payload again. Fresh keys also identify a new operation, not a resolution of the original outcome.

## Option validation

- `queue_capacity` and `pending_byte_budget` must each be at least 1.
- `group_byte_cap` must fit at least the smallest valid group: one record with a minimum-length stream id, no key and an empty payload. Its upper bound is the group-body limit in [format.md](format.md#limits). The [size formula](format.md#group-record-entry) defines the lower bound without a second copy of field widths.
- `roll_bytes` must be nonzero and at most the segment roll size limit in [format.md](format.md#limits).
- Zero `linger` is valid. It disables deliberate waiting for more work. The writer drains already queued submits until the queue is empty or the next new submit would exceed the group-body cap. It does not wait for another submit, and a submit admitted after it started to drain starts the next group ([ADR 0046](../decisions/0046-linger-runs-from-the-first-submits-admission.md)). Classification and deferral follow the [write path](overview.md#the-write-path). [ADR 0043](../decisions/0043-zero-linger-and-empty-read-boundaries.md) records this choice.

A positive byte budget smaller than a request's charge is valid configuration. That request gets `TooLarge`; opening a log does not imply that every valid record shape fits its budget.

## Opening a directory

`open` creates only the final directory component. Its parent and ancestor entries must already exist durably. A missing ancestor returns `Io`; the core does not create it recursively. The [recovery sequence](overview.md#open-and-recovery) syncs the log directory and its parent before publishing records.

From M3, `open` recovers a directory with any number of segment files. In M3, it scanned every segment in full. From M4, it scans only the newest segment in full. From each other segment, it reads only the header, the locator, the footer and the key filter ([open step 5](overview.md#open-and-recovery)). The first `read` that needs a sealed segment then reads that segment's frame headers and keeps a sparse frame table: for each 64 KiB boundary of file position, the first group frame that starts at or after it, 24 bytes each. A `read` reads a kept frame directly, and finds any other frame by reading the one window of at most 64 KiB plus one header after the kept frame before it ([ADR 0069](../decisions/0069-reads-keep-sparse-frame-tables-under-a-byte-budget.md)). It reads alone a close frame that lies past that window, after a group frame that ends past it ([ADR 0071](../decisions/0071-a-clean-drop-writes-a-close-frame.md)). A log, or a `LogReader`, charges each table its entries plus 64 bytes against a budget of 24 MiB, about 64 GiB of sealed history, and drops the least recently used tables when the charges pass it. It always keeps the table it used or kept last, even one larger than the budget. A roll keeps the table of the segment it ends. A `read` that needs a dropped table reads that segment's frame headers again. The budget is fixed; no option sets it. A `read` that stops inside a group frame it read alone leaves that frame held, with its CRC checked, and the next `read` that goes on inside it reads no storage. A log, or a `LogReader`, holds one such frame, of at most the [group body limit](format.md#limits) plus 4 bytes for each of its records, outside the budget, until a `read` stops inside another frame. While a frame is held, a `read` from it does not see later damage to its bytes on storage. In the newest segment, a `read` takes group frames that follow one another within 64 KiB with one storage read ([ADR 0074](../decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)). M1 and M2 accepted at most one segment file. After taking the writer lock, they rejected a directory with multiple segment files with `Io` whose kind is `Unsupported`, before segment cleanup or recovery writes. M4 adds footer-based open and read-only sealed logs. From M4, `open` also reads each sealed segment's key filter, unless the log is sealed. `LogReader::open` reads no key filter.

## Counter exhaustion

[ADR 0041](../decisions/0041-counter-exhaustion-refuses-without-poisoning.md) defines exhaustion as a known refusal. The writer returns `CommitError::Exhausted` if a new submit would require an unrepresentable stream revision or next unused log offset. It writes nothing for that submit, consumes no offset or revision, releases the reservation, and remains usable. Fully matching retries still return existing positions without advancing counters.

Key classification keeps its existing precedence. For new records, expected-revision and revision-exhaustion checks run in request order. The first failing check decides the result. After those checks and the group-cap decision, the writer checks whether the entire new submit fits the remaining offset space. A refused submit leaves no pending changes. A later smaller submit may still fit.

The last representable stream revision is `u64::MAX`. The watermark must remain representable, so the last assignable record offset is `u64::MAX - 1`. A writer epoch may equal `u64::MAX`, but a later open cannot increment it. If the highest epoch in the valid kept prefix cannot be incremented, `open` returns `OpenError::Exhausted` before truncation, tail rewrite or recovery syncs. A sealed log is the exception: it starts no writer and needs no next epoch, so `open` opens it read-only at any epoch. Lock acquisition and layout validation still precede the recovery scan.

## Admission charge

[ADR 0026](../decisions/0026-admission-charges-retained-allocations.md) defines retained-allocation accounting. Before admission, calculate:

```text
charge = bookkeeping
       + records.capacity() * size_of::<NewRecord>()
       + sum of stream.capacity(), key.capacity() when present, and payload.capacity()
         for every initialized record
       + records.len() * size_of::<Position>()
```

`bookkeeping` is the explicit per-request allowance for the library-owned envelope, reply metadata and possible retry waiter, excluding allocations already counted above. Derive it from the concrete types' sizes. Any additional request-owned copies or buffers must be included in those allowances or added to the charge. The implementation defines the allowance alongside its concrete request types; type changes must update the accounting.

Unused record slots and unused byte-buffer capacity are charged. Result storage and a possible retry waiter are reserved even if a request will eventually be rejected or its result handle is dropped. Use checked multiplication and addition. An unrepresentable charge gets `TooLarge` before acceptance ([ADR 0028](../decisions/0028-too-large-is-distinct-from-temporary-full.md)).

The charge is fixed until the request is answered. It does not decrease when data is moved or freed during processing. It varies with capacity and platform type sizes. It does not include caches, shared group-encoding buffers, allocator overhead, opaque standard-library channel internals, or results retained after the answer. It is not a limit on total process memory.

## Simulation

From 0.3, behind the `simulation` Cargo feature, which is off by default and adds no dependency ([ADR 0072](../decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md)). The module lets a deterministic simulator supply the storage and the clock, and run the log's background work as steps. It adds items only: `SegmentLog` behaves the same with the feature on. ADR 0064 rule 15 covers it as it covers the rest of the API.

```rust
pub mod simulation {
    /// Every file and directory operation the log performs. The log calls it from the thread that
    /// runs its work: for a `SteppedLog`, the caller's thread, inside one of its methods.
    pub trait Storage: Send + Sync {
        fn call(&self, call: Call) -> std::io::Result<Value>;
        /// Fails with `WouldBlock` while another guard holds the lock.
        fn lock(&self, path: &Path) -> std::io::Result<Box<dyn Lock>>;
    }
    /// The directory lock. Dropping it releases the lock.
    pub trait Lock: Send {}

    pub struct Call {
        pub path: PathBuf,
        pub purpose: Purpose,
        pub op: Op,
    }
    impl Call {
        pub fn new(path: impl AsRef<Path>, purpose: Purpose, op: Op) -> Self;
    }

    #[non_exhaustive]
    pub enum Op {
        CreateDir,
        Create,
        Open,
        Append(Vec<u8>),
        Write(u64, Vec<u8>),
        Read(u64, usize),
        SyncData,
        SyncAll,
        SyncDir,
        Truncate(u64),
        Remove,
        List,
        Random(usize),
    }

    /// Why the log makes a call: a label to aim a fault at. A minor release may add one.
    #[non_exhaustive]
    pub enum Purpose {
        Open, Group, Recovery, Lookup, Roll, Summary, KeyFilter, KeyIndex, Seal, LogFilter,
        Repair, Close,
    }

    #[non_exhaustive]
    pub enum Value {
        Unit,
        Length(u64),
        Bytes(Vec<u8>),
        Names(Vec<PathBuf>),
    }

    /// Every time the log reads.
    pub trait Clock: Send + Sync {
        /// From an origin the clock chooses. It never decreases. The linger runs on it.
        fn monotonic(&self) -> Duration;
        /// Milliseconds since the Unix epoch, for a group's append time. It may step back.
        fn wall_millis(&self) -> u64;
    }

    /// A segment log that starts no thread.
    pub struct SteppedLog { /* … */ }

    impl SteppedLog {
        /// Opens or creates the log as `SegmentLog::open` does, with recovery on the caller's
        /// thread. Open loads the sealed key filters in segment order on that thread.
        pub fn open(
            dir: impl AsRef<Path>,
            options: Options,
            storage: Arc<dyn Storage>,
            clock: Arc<dyn Clock>,
        ) -> Result<SteppedLog, OpenError>;
        pub fn append(&self, submit: Submit) -> Result<Pending, AppendError>;
        pub fn watermark(&self) -> LogOffset;
        pub fn poison_cause(&self) -> Option<PoisonCause>;
        pub fn stream_head(&self, stream: &[u8]) -> Option<StreamHead>;
        pub fn read(&self, from: LogOffset, max: usize) -> Result<Vec<Record>, ReadError>;
        pub fn read_within(&self, from: LogOffset, max: usize, max_bytes: usize)
            -> Result<Vec<Record>, ReadError>;
        /// Runs one step of a task.
        pub fn step(&mut self, task: Task) -> Step;
        /// Closes admission and marks the log for sealing, and returns at once.
        pub fn seal(&mut self);
        /// Closes admission as a drop of `SegmentLog` does.
        pub fn close(&mut self);
    }

    #[non_exhaustive]
    pub enum Task {
        /// Takes queued submits, writes and flushes groups, rolls, seals and closes.
        Writer,
        /// Builds and writes a rolled segment's closing run.
        Sealer,
        /// Catches the log key filter up over the sealed segments.
        KeyFilter,
    }

    pub enum Step {
        Worked,
        /// Nothing to do until the caller appends, closes or seals, or, for the writer, until the
        /// clock's monotonic reading reaches `until`, the end of a group's linger.
        Idle { until: Option<Duration> },
        Stopped(Stop),
    }

    pub enum Stop {
        /// `close` finished: the queue is drained and the close frame written.
        Closed,
        Sealed,
        Poisoned,
    }
}
```

**The storage contract.** Each `Op` returns `Value::Unit` unless this list says otherwise, and a wrong value is an I/O error.

- `CreateDir` and `Create` fail with `AlreadyExists` if the path exists. Open and the repair tool rely on that kind. `Create` makes an empty file.
- `Open` returns the file's length as `Value::Length`.
- `Append` writes at the end of the file. `Write` writes at a byte position and grows the file if needed.
- `Read` returns `Value::Bytes` of at most the asked length from a position, short only at the end of the file.
- `SyncData` and `SyncAll` flush a file. `SyncDir` makes a directory's entries durable. The log never retries a failed flush ([ADR 0004](../decisions/0004-io-errors-poison-the-writer.md)), so a storage may model writeback loss after one: the bytes stay readable, and a later successful flush does not make them durable unless they are written again.
- `List` returns a directory's file names, sorted, as `Value::Names`.
- `Random` returns that many bytes as `Value::Bytes`, for the log id.
- A storage must treat an unknown `Purpose` like any other, and fail an unknown `Op`. A new `Op` ships only in a minor release, named in the changelog.
- A storage or a clock must not call back into the log.

The log's guarantees (I1–I10) hold for faults within the [storage contract](overview.md#storage-contract): an error, a short write that then fails, `StorageFull`, and a crash that loses unflushed bytes or tears unflushed sectors. A crash point is a call that the storage fails, after which it fails every call until the caller has built the crash image. The caller then drops the log.

**Stepping.** A `SteppedLog` makes every storage call and clock reading inside one of its methods, and adds no randomness and no concurrency of its own. So the sequence of calls to it, the storage's results and the clock's readings fix a run. One writer step runs until the writer would wait, or after it has written and flushed one group, rolled, sealed, closed or poisoned. A roll ends a step, so that a sealer step can come between a roll and the next group. Where the threaded writer would wait for the sealer, at a roll with a run still pending, at a seal and at a close, the writer's step runs the sealer's job. A sealer step's failure poisons the writer at its next group boundary ([ADR 0067](../decisions/0067-the-sealer-writes-and-flushes-the-closing-run.md)). A key filter step's failure only stops the builder ([ADR 0051](../decisions/0051-a-log-key-filter-in-memory-in-front-of-the-segment-filters.md)). After `Stopped`, every step of every task returns the same value. A log that open finds sealed returns `Stopped(Sealed)`, and a sealed log releases its lock.

`seal` stands behind every admitted submit, as `SegmentLog::seal` does, but it never waits for room in the accept queue. The first of `seal` and `close` wins: each does nothing after the other. If a close cannot write a pending closing run or the close frame, the writer ends `Stopped(Poisoned)`, and `append` then refuses with `Poisoned`. A step that panicked poisons the log, and every later step returns `Stopped(Poisoned)`; submits still queued are answered `Indeterminate` when the log is dropped. Poll answers with `Pending::try_wait`: `Pending::wait` on an unanswered request blocks forever, because no thread answers it.

**Drop.** Dropping a `SteppedLog` makes no storage call and reads no clock: it is a crash. It writes no close frame. It drops the storage's lock guard, and every unanswered `Pending` returns `Indeterminate`. A clean drop is `close` followed by writer steps until `Stopped(Closed)`. After a crash, open a new `SteppedLog` on the same storage.

## Operator repair

For 0.1 ([ADR 0065](../decisions/0065-the-repair-tool-truncates-only-the-newest-segment.md)); class F from 0.1.1 ([ADR 0068](../decisions/0068-open-refuses-damage-with-acknowledged-groups-after-it.md)); close-frame proofs from 0.2 ([ADR 0071](../decisions/0071-a-clean-drop-writes-a-close-frame.md)). This section is the only source for the command's subcommands, flags, exit codes and JSON output. After 0.1 they are public API. The core module behind it, `segment_log_core::repair`, is hidden and carries no promise.

```text
segment-log-server repair verify   --dir <path> [--json]
segment-log-server repair truncate --dir <path> [--json]
segment-log-server repair truncate --dir <path> --apply --at <segment>:<position> [--drop-acknowledged] [--json]
```

- Every subcommand takes `LOCK` without waiting. Neither runs from `SegmentLog::open`.
- `--dir` must hold at least one segment. A directory with none is a usage error, and the command creates no file there. A directory that does not exist is an I/O error.
- `verify` changes no segment. It creates `LOCK` if the log has none, as a copy may not. It reads every segment in full, by its own format version, and reports each finding with its segment, position and class (A–E in ADR 0065, F in ADR 0068).
- `truncate` without `--apply` prints the plan and changes nothing. The plan names the cut as `<segment>:<position>`, its kind (torn tail or lossy), the log offsets it drops and the closing frames it removes. `--apply` needs `--at` equal to the plan's cut. A lossy plan also needs `--drop-acknowledged`, and leaves the log sealed. A class F plan is always lossy. When its seal run would overwrite its last proof and that proof is a close frame, the printed plan names the close frame and the position past the run where `--apply` first copies it, and syncs the copy before the run; the JSON is unchanged. Before any change, `--apply` copies the newest segment into `<dir>/repair-<unix seconds>/`.
- From 0.4.0 both subcommands also list every segment file, with or without damage.
- `<segment>` is the segment's base offset in decimal, as in its file name without leading zeros. `<position>` is a byte position in that file.

| Exit code | Meaning |
| --- | --- |
| 0 | `verify`: no damage. A torn tail that open would truncate is not damage. `truncate --apply`: done. |
| 1 | `verify`: damage found. `truncate` without `--apply`: a plan was printed. |
| 2 | Usage error, which includes a `--dir` with no segment. |
| 3 | Refused: no class A or F finding, a class B–E finding, class F damage in the second-newest segment, `--at` that differs from the plan, a lossy plan without `--drop-acknowledged`, a class A seal run that would reach the old footer, a class F seal run that would reach the last acknowledged group frame after the cut when that frame is a group frame, or a class F plan while the second-newest segment lacks its closing run. |
| 4 | Another process holds `LOCK`. |
| 5 | I/O error. |

Text output is for people and can change. `--json` prints one JSON object on stdout:

```text
{
  "schema": 1,
  "command": "verify" | "truncate",
  "findings": [ { "class": "A".."F" | "torn-tail", "segment": u64, "position": u64, "message": string } ],
  "frames":   [ { "segment": u64, "position": u64, "kind": string, "epoch": u64, "base_offset": u64, "count": u32, "valid": bool } ],
  "plan":     null | { "cut": "<segment>:<position>", "kind": "torn-tail" | "lossy",
                       "dropped_offsets": null | [u64, u64], "closing_frames_removed": [string],
                       "backup": null | string, "applied": bool },
  "refusal":  null | string,
  "segments": [ { "segment": u64, "format_version": null | u16, "sealed": null | bool, "bytes": u64 } ]
}
```

`frames` lists the frames around each finding. `dropped_offsets` is the half-open range of log offsets that a lossy plan drops. `refusal` says why exit code 3 refused, and `plan` can be set beside it. `segments` (from 0.4.0) lists every segment file, oldest first, as it was before any change that `truncate --apply` made. `format_version` is `null` when the header is not valid. `sealed` says whether the segment ends in a complete closing run, a roll's or a seal's. It is `false` when the run is missing, torn or damaged, and it does not say whether the run was flushed ([ADR 0073](../decisions/0073-open-makes-the-second-newest-segments-closing-run-durable.md)). It is `null` when `verify` cannot tell: a header of the log is not valid, the segment's groups pass a limit, its run differs from its groups, or there is damage before what looks like a complete run. A later schema adds fields without renumbering; a field changes meaning or goes away only with a new `schema` number.

## Implementation notes

- The core crate uses only `std`. A new dependency needs an ADR ([ADR 0012](../decisions/0012-no-log-crate-dependency.md)). Dev-dependencies for tests and benches do not.
- Accept queue: `std::sync::mpsc::sync_channel` with `try_send` gives "refuse when full" without a dependency. Byte reservation must precede acceptance, and failed queue insertion must release it.
- Lock: `std::fs::File::try_lock` (stable since Rust 1.89, an advisory lock).
- Flush: `File::sync_data` for segments, and `sync_all` on an opened directory handle for directory entries. [ADR 0005](../decisions/0005-flush-calls-and-platforms.md) gives the mapping to system calls.
- All file I/O goes through a small storage trait, so that the tests can use simulated storage ([testing.md](testing.md)). Every time the log reads goes through a clock. Both are public behind the `simulation` feature ([Simulation](#simulation)).
- Reads on real storage: positioned reads on a shared handle (`std::os::unix::fs::FileExt::read_at`), so a reader never waits for a group flush. Lookup reads keep the read handles of the 8 files they used last, so a read of a sealed segment opens no file ([ADR 0074](../decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)). This limits the core to Unix targets, which are the supported platforms under [ADR 0005](../decisions/0005-flush-calls-and-platforms.md).
- Log id: random bytes from the storage trait, as many as the `log_id` width in format.md. `std` has no public random source, and the simulated storage must make them deterministic from its seed.
- CRC-32C: the processor's instruction where `std` detects one at run time, behind the core's only `unsafe` call, and software tables otherwise ([ADR 0075](../decisions/0075-crc-32c-uses-the-processors-instruction-behind-one-unsafe-call.md)). A test holds the two paths equal.
