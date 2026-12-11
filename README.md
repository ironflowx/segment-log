# segment-log

[![CI](https://github.com/ironflowx/segment-log/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ironflowx/segment-log/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ironflowx/segment-log)](https://github.com/ironflowx/segment-log/releases/latest)
[![crates.io](https://img.shields.io/crates/v/segment-log-core.svg)](https://crates.io/crates/segment-log-core)

An embedded, append-only event log in Rust. Many callers append records to many streams in one directory. One writer thread packs their submits into groups, and one `fsync` makes a whole group durable before any caller gets an acknowledgment. Each stream keeps revisions and checks the caller's expected revision. An idempotency key makes a retry safe after a crash. When the work ends, the log seals, and the sealed segments stay on disk as the history. A Rust program links the library; other languages reach the same library through `segment-log-server` over a Unix socket or vsock.

> **Status: 0.4.0** ([changelog](CHANGELOG.md)). 0.1 is the first production release. Milestones M0–M7 have passed ([M7 record](docs/evidence/m7/completion.md)). The [compatibility promise](docs/decisions/0064-the-0-1-compatibility-promise.md) applies: every later release reads 0.1 logs and serves 0.1 clients.

![Without segment-log, every agent flushes its own file and the disk does one flush per agent. With segment-log, the same agents put their appends in the accept queue, one writer thread packs them into one group, and one flush covers the group. Acks go out only after that fsync returns.](docs/images/one-fsync-per-group.svg)

## Use cases

- **Agent runs in short-lived guests.** Each run appends its history from many threads and seals on exit. Another system reads the sealed history after the guest is gone ([handoff record](docs/evidence/m7/handoff.md)).
- **Many writers, one disk.** Many callers share one `fsync` per group, so flush cost does not grow with the caller count.
- **Optimistic concurrency per entity.** A stream per entity or run, with an expected revision on each append.
- **Safe retries across crashes.** A caller that lost its answer, and gave every record a key, retries with the same keys and gets the original log offsets back.

It is not a broker. It has no replication, consumer groups, retention or compaction ([PRD non-goals](docs/prd.md#non-goals)).

![A Rust program calls append in its own process. A Go program sends requests over a Unix socket, or vsock from a guest, to segment-log-server, one process per log, which runs the same core. Both ways lead to the accept queue. One writer thread packs appends into a group and one fsync makes it durable in the segment files, on a volume that outlives the guest. After the guest exits, LogReader reads the sealed history.](docs/images/two-ways-in-one-writer.svg)

## Quickstart

The library needs Rust 1.95 or later. Use Linux with a local ext4 or xfs filesystem for real data. macOS works for development ([supported platforms](#faq)).

```sh
cargo add segment-log-core                  # the library
cargo install segment-log-server            # the server; or the Linux musl binary from the GitHub release
go get github.com/ironflowx/segment-log/clients/go@v0.4.0   # the Go client
```

```rust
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

Run it twice. The second run sends the same key, so it appends nothing and prints the same offset. When the work ends, `log.seal()` closes the log for good: it can still be read, and it takes no more appends.

The signatures and defaults are in [api.md](docs/architecture/api.md).

## Benchmarks

segment-log is built for many callers that append to many streams and need each record on disk before they go on. The results below follow that design: first what callers gain when they share a flush, then what survives a crash, then reads and size. Each result holds on the host it names. The targets and their conditions are in the [PRD](docs/prd.md#footprint-and-performance-targets).

### Appends: callers share the flush

| Callers | Records/s | Ack p50 | Ack p99 | Submits in a group, p50 |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 565 | 1.79 ms | 2.74 ms | 1 |
| 4 | 2,513 | 1.58 ms | 2.47 ms | 4 |
| 16 | 9,865 | 1.63 ms | 2.50 ms | 16 |
| 1,000 | 277,219 | 3.41 ms | 5.81 ms | 500 |

From 1 to 16 callers the rate grows with the callers and the time to an acknowledgment stays about the same, because one flush covers everyone who is waiting. Every acknowledgment comes after its group's flush.

With few callers, most of that time is waiting: the linger, 1 ms in these runs, in which the writer collects more submits, and then one flush. [`Options::linger`](docs/architecture/api.md#target-signatures-and-defaults) sets the first part, and the drive sets the second.

Conditions: 256-byte payloads, one record per submit, each caller waits for its acknowledgment before it sends again, 1 ms linger, medians of 3 runs, on a KVM VM with 4 vCPUs and ext4 ([few-callers record](docs/evidence/few-callers/README.md)). Compare these rows with each other, not with other tables. A group's flush takes 0.5 to 0.7 ms there, and whether its host writes through to stable media is unknown.

On dedicated hosts with local NVMe, with the same payloads and linger, and 1,000 callers:

| Host and drive | Records/s | Evidence |
| --- | ---: | --- |
| Core i7-7700, Samsung PM981, a client drive without power-loss protection | 62,203 | [issue 49](docs/evidence/issue49/README.md) |
| EPYC 7401P, Samsung PM983, over 60 million records and 265 segments | 127,914 | [issue 47](docs/evidence/issue47/README.md) |
| EPYC 7502P, Samsung PM983 | 228,592 | [issue 154](docs/evidence/issue154/README.md#the-fix-on-an-epyc-7502p) |
| Firecracker guest on the EPYC 7401P, through the server over vsock, 16 connections | 52,860 | [guest benchmark](docs/evidence/m7/qualification.md#guest-benchmark-and-49) |

The append p99 has its own [target](docs/prd.md#footprint-and-performance-targets), a bound set by the linger and the drive's own flush p99. Not every host meets it:

- **EPYC 7502P:** met in 5 of 5 runs, with a p99 of 1.36 ms against a bound of 1.84 ms. An EPYC 7502P slowed to 24 cores at 1.5 GHz meets it too, where the code before [#198](https://github.com/ironflowx/segment-log/pull/198) misses it ([issue 154](docs/evidence/issue154/README.md#the-fix-where-the-base-misses-the-bound)).
- **EPYC 7401P and Core i7-7700:** missed in 5 of 5 runs, both before that fix. Neither has run with it.
- **Firecracker guest:** missed, with a p99 of 69.2 ms. This is a known limit of 0.1 ([ADR 0063](docs/decisions/0063-the-guest-benchmark-shares-pipelined-connections.md)).

### Durability and recovery

| Measure | Result | Evidence |
| --- | --- | --- |
| Host power cuts on the qualified guest stack | 30 cuts, 576,495 acknowledged records checked, none lost | [qualification record](docs/evidence/m7/qualification.md) |
| Reopen after the 60-million-record run above | 219 ms, every record read back correct | [issue 47](docs/evidence/issue47/README.md) |
| Open, 100 sealed segments with keys, warm page cache | 38.6 ms p50, on a hosted runner | [M4](docs/evidence/m4/completion.md) |

The crash tests run the log on a simulated storage that cuts the power, keeps or loses each unflushed 4 KiB page on its own, and tears writes ([crash model](docs/architecture/testing.md#crash-model-of-the-simulated-storage)).

### Reads

One reader took 64 records per call from a sealed log of 10,000,000 records in 43 segments, all in the page cache:

| Read | Time of a call, p50 | Records/s |
| --- | ---: | ---: |
| Scan in order | 2.2 µs | 12,009,621 |
| Random position | 108.2 µs | 652,399 |

![The median time of one read call of 64 records, before and after the two changes, on a scale where each step is 10 times more. A scan of 43 sealed segments went from 191.5 to 2.2 microseconds and a random read from 215.9 to 108.2. On a log of one-record groups, a scan went from 24.2 to 9.9 microseconds and a random read from 25.6 to 19.4.](docs/images/read-times.svg)

A scan is fast because the reader keeps the group frame it last stopped inside ([ADR 0074](docs/decisions/0074-reads-reuse-the-frame-the-run-and-the-handle-they-last-used.md)) and the processor computes the checksum ([ADR 0075](docs/decisions/0075-crc-32c-uses-the-processors-instruction-behind-one-unsafe-call.md)). A random read still reads and checks a whole group frame.

These runs are from an Apple M4 Mac mini with the log on APFS on an external SSD ([read and write speed](docs/evidence/read-write-speed/README.md#the-issue-177-workload)). A Mac is not the deployment stack, and no Linux host has run these reads since the two changes.

### Size

The server is one stripped musl binary of 1,049,384 bytes, and it uses 1,240 KiB of resident memory when idle on an empty log ([M6](docs/evidence/m6/completion.md)).

### Other systems, as context

These systems do different jobs, and the numbers come from different hardware and workloads, so this is not a ranking. SQLite is a relational database in which each commit is one flush. NATS and Kafka are brokers with consumers and replication, which segment-log does not have. segment-log's rate comes from many callers: with one caller, each append waits for its own flush, as a SQLite commit does. Where a source leaves out a condition, the table says so.

| System | Acknowledges after | Reported | Callers | Hardware |
| --- | --- | --- | --- | --- |
| segment-log | the group's `fsync` | 62,203 to 228,592 records/s | 1,000 | dedicated hosts, local NVMe ([hosts above](#appends-callers-share-the-flush)) |
| SQLite WAL, `synchronous=FULL` | each commit's `fsync` | about 2,450 commits/s | not stated; one Python writer | Hetzner cpx32 VM, 4 shared vCPUs, local NVMe ([Martini](https://mitjamartini.com/en/posts/2026/10/sqlite-resilience-on-hetzner/)) |
| SQLite WAL, `synchronous=FULL` | each commit's `fsync` | 5,535 commits/s | not stated | not stated ([ZeroExp](https://zeroexp.dev/library/sqlite-synchronous-normal)) |
| NATS JetStream, sync always | each message's `fsync` | 2,532 messages/s | not stated | a cloud disk ([nats-server#8810](https://github.com/nats-io/nats-server/issues/8810)) |
| NATS JetStream, defaults | the write; an `fsync` follows every 2 minutes | 106,390 messages/s | not stated | not stated ([same issue](https://github.com/nats-io/nats-server/issues/8810)) |
| Kafka, one node, `acks=all` | the write, with no `fsync` by default | 326,797 records/s | not stated | Proxmox VM, 4 vCPUs, NVMe ([test](https://computingforgeeks.com/kafka-vs-redpanda-benchmarks/)) |

The same Kafka test measured 1,215 MB of resident memory for an idle Kafka and 3,420 MB for an idle Redpanda, each in its own VM with 8 GB. [Prior art](docs/architecture/prior-art.md) compares the designs.

## Build

The toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml); `rustup` installs it on the first build.

```sh
cargo build --release                       # the library and the server
rustup target add x86_64-unknown-linux-musl
cargo build --release -p segment-log-server --target x86_64-unknown-linux-musl   # the guest binary, on Linux x86_64
```

`segment-log-core` depends only on `std`. `segment-log-server` adds only `libc` ([ADR 0058](docs/decisions/0058-one-server-process-serves-one-log.md)).

## Run the server

One process serves one log directory, over a Unix socket or, on Linux, a vsock port:

```sh
mkdir -p data   # open creates the log directory, not its parents
target/release/segment-log-server --dir data/log --unix data/log.sock
target/release/segment-log-server --dir /mnt/log --vsock-port 5000             # in a Linux guest
target/release/segment-log-server --dir /mnt/log --vsock-port 5000 --read-only # serve a sealed log
```

The [server README](segment-log-server/README.md) lists every flag and exit status. The bytes on the socket are in [protocol.md](docs/architecture/protocol.md). Operators start at the [operator docs](docs/operators.md).

## Test

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`make check` runs these and the rest of CI's `check` job: the scenarios again at two small roll sizes, the core's own tests at two small read windows, the simulation feature, the script tests and the dependency rule. A release starts with a pull request that `make release-prep VERSION=X.Y.Z` edits. Once it is on `main`, try `make release-dry-run VERSION=X.Y.Z`, then run `make release VERSION=X.Y.Z` ([scripts/release.sh](scripts/release.sh)).

The Go client runs the shared conformance cases against a server binary (the same lines work in fish, zsh and bash):

```sh
cargo build -p segment-log-server
env SEGMENT_LOG_SERVER=$PWD/target/debug/segment-log-server go -C clients/go test -race -count=1 ./...
```

[testing.md](docs/architecture/testing.md) covers the crash model, the fuzz targets and the benchmarks.

## FAQ

**What does an acknowledgment promise?**
The submit's records are durable: the group's `fsync` returned success and the watermark moved past it (R4, [ADR 0002](docs/decisions/0002-group-commit-and-the-watermark.md)). That holds only if the storage meets the [volume requirements](docs/architecture/volume-requirements.md); if it does, recovery never loses an acknowledged group, leaves a hole or changes the order. A submit without an acknowledgment might be durable.

**Which platforms are supported?**
Linux on a local ext4 or xfs filesystem ([ADR 0005](docs/decisions/0005-flush-calls-and-platforms.md)). Every qualification so far used ext4; xfs is untested and a deployment on it needs its own qualification. macOS is for development: its tests run in CI, and its numbers are not used for the targets. vsock is Linux only.

**What is the compatibility promise?**
From the 0.1 tag, every later build reads every format version from 3 and every server speaks every protocol version from 2, until a major release. The crates, the server's flags and exit statuses, and the Go client follow 0.x semver. An upgrade of the format is one-way: an older build refuses a newer segment ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md)).

**What happens on an I/O error, such as a failed `fsync`?**
The writer is poisoned and never retries the `fsync`. Submits in flight get `Indeterminate`, and later submits get `Poisoned`. Reopening the log recovers it ([ADR 0004](docs/decisions/0004-io-errors-poison-the-writer.md)). The server exits with status 2 after any poisoned answer, and its supervisor restarts it ([ADR 0058](docs/decisions/0058-one-server-process-serves-one-log.md)).

**How do retries and idempotency keys work?**
A key is scoped to the whole log. A retry with the same keys, streams and payloads returns the original log offsets and revisions and appends nothing. A key reused with other bytes gets `KeyConflict`; a submit that mixes matched and new records gets `PartialRetry`. A key stays valid while its segment is retained (R10–R13). To resolve an unknown outcome, see [retry after an unknown outcome](docs/architecture/api.md#retry-after-an-unknown-outcome).

**Does the log delete old data?**
No. The log keeps its complete history. The deployment archives or expires whole logs ([ADR 0037](docs/decisions/0037-retain-complete-logs-through-current-milestones.md)). A full volume poisons the writer, so plan capacity ([V9](docs/architecture/volume-requirements.md#v9-capacity-and-a-timely-alert)).

**Can two processes write one log, or one server serve many logs?**
No. One writer thread owns a log, and the `LOCK` file keeps a second writer out under one kernel. Across guests, the deployment fences the volume ([V5](docs/architecture/volume-requirements.md#v5-one-writing-kernel)). One server process serves one log; run one process per log ([ADR 0058](docs/decisions/0058-one-server-process-serves-one-log.md)).

**Who can reach the server?**
Anyone who can reach its socket. The protocol has no authentication. The socket file's mode (`0600`), its directory, or the vsock topology decide access ([ADR 0058](docs/decisions/0058-one-server-process-serves-one-log.md)).

**What if open fails with `Corrupt`?**
Open fails closed and never truncates a sealed segment, nor an unsealed one whose damage has acknowledged records after it ([ADR 0068](docs/decisions/0068-open-refuses-damage-with-acknowledged-groups-after-it.md)). Run `segment-log-server repair verify --dir <path>` to diagnose it. `repair truncate` repairs only the newest segment, shows its plan first, and copies the segment aside before it changes anything ([ADR 0065](docs/decisions/0065-the-repair-tool-truncates-only-the-newest-segment.md); flags in [api.md](docs/architecture/api.md#operator-repair)).

**Is there a Go client?**
[`clients/go/`](clients/go/) holds the Go client for the server. It also runs the conformance cases. From the 0.1 tag it follows 0.x semver and is tagged `clients/go/vX.Y.Z` ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md) rule 15). `DialPool(network, address, n)` shares n pipelined connections among goroutines ([issue 134](https://github.com/ironflowx/segment-log/issues/134)). That pool is in the tagged module at `clients/go/v0.2.1`. On a connection, requests queued while a write is in progress go out together in the next write, and each answer returns to its caller in request order. A connection holds at most 64 requests in flight; a request beyond that waits. When a connection fails, a request already written and not answered gets `ErrUnknown` and is not retried, and a request not yet written gets `ErrNotSent`. The next request for that connection dials a new one, and gets `ErrNotSent` if that dial fails. The guest throughput needs callers that share pipelined connections ([ADR 0063](docs/decisions/0063-the-guest-benchmark-shares-pipelined-connections.md)). A `Client` is one connection that goroutines cannot share, so one connection per caller gets a lower rate.

**Is the log replicated?**
No. It keeps one copy. Surviving host or device loss needs replicated storage under it ([V7](docs/architecture/volume-requirements.md#v7-a-declared-failure-domain), [PRD open item 12](docs/prd.md#open-items)).

## Documents

- [Product requirements](docs/prd.md) and the [architecture overview](docs/architecture/overview.md)
- [Byte layout](docs/architecture/format.md) · [API](docs/architecture/api.md) · [Wire protocol](docs/architecture/protocol.md) · [Testing](docs/architecture/testing.md) · [Prior art](docs/architecture/prior-art.md)
- [Operator docs](docs/operators.md) · [Volume requirements](docs/architecture/volume-requirements.md)
- [Implement a behavior with acceptance tests](docs/acceptance-tests.md) · [Glossary](docs/glossary.md) · [Decisions](docs/decisions/README.md)

## License

MIT. See [LICENSE](LICENSE).
