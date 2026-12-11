# segment-log-core

An embedded, append-only event log for Rust programs in which many callers append at once and each needs its record on disk before it goes on.

- **One flush for many callers.** One writer thread packs the appends that arrive together into a group, and one `fsync` makes the group durable. An acknowledgment comes only after that `fsync`.
- **Streams with revisions.** A record belongs to a stream, for example one order or one run. An append can state the revision it expects, and the log refuses it if another caller was first.
- **Safe retries.** A record can carry an idempotency key. A caller that lost its answer in a crash sends the record again with the same key. If the first one is on disk, the log returns its offset and appends nothing.
- **A sealed history.** When the work ends, `seal` closes the log for good. `LogReader` reads it afterwards, from another process or another machine that has the files.

It depends only on `std` and has no async runtime. It is not a broker: it has no replication, consumer groups, retention or compaction.

```rust,no_run
use segment_log_core::{ExpectedRevision, NewRecord, Options, SegmentLog, Submit};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let log = SegmentLog::open("order-log", Options::default())?; // creates the directory
    let committed = log
        .append(Submit {
            records: vec![NewRecord {
                stream: b"order-42".to_vec(),
                key: Some(b"order-42/created".to_vec()), // a retry with this key is safe
                payload: b"{\"total\":10}".to_vec(),
                expected: ExpectedRevision::Empty, // the stream must not exist yet
            }],
        })?
        .wait()?; // returns after the group's fsync
    println!("offset {}", committed.records[0].offset);
    for record in log.read(0, 100)? {
        println!("{} {}", record.offset, String::from_utf8_lossy(&record.payload));
    }
    Ok(())
}
```

It needs Rust 1.95 or later. Use Linux with a local ext4 or xfs filesystem for real data; macOS works for development. A program in another language can use the same log through [`segment-log-server`](https://crates.io/crates/segment-log-server).

## Where to go next

- [API](https://github.com/ironflowx/segment-log/blob/v0.4.1/docs/architecture/api.md): what each call means, its errors and the defaults. It is the only source for them.
- [Benchmarks](https://github.com/ironflowx/segment-log/blob/v0.4.1/README.md#benchmarks), with the host and conditions of each.
- [Volume requirements](https://github.com/ironflowx/segment-log/blob/v0.4.1/docs/architecture/volume-requirements.md): what the storage must do for an acknowledgment to hold.

## Compatibility

The byte layout is format version 4, which adds the close frame to version 3, the baseline of 0.1, the first production release. From the 0.1 tag, every later build reads every format version from 3, and the API follows 0.x semver ([ADR 0064](https://github.com/ironflowx/segment-log/blob/v0.4.1/docs/decisions/0064-the-0-1-compatibility-promise.md)).

## The `simulation` feature

With the `simulation` feature, a deterministic simulator can supply the storage and the clock, and run the log's background work as steps it schedules ([ADR 0072](https://github.com/ironflowx/segment-log/blob/v0.4.1/docs/decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md)).
