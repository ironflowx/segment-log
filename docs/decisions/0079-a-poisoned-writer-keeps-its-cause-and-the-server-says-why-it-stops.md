---
id: "0079"
title: "A poisoned writer keeps its cause, and the server says why it stops"
status: proposed
date: 2026-12-10
deciders: [Altug Sahin]
supersedes: null
superseded_by: null
tags: [errors, api, server, operator, release-0.4]
touches: [segment-log-core/src/api.rs, segment-log-core/src/lib.rs, segment-log-core/src/engine.rs, segment-log-core/src/engine/writer.rs, segment-log-core/src/engine/keys.rs, segment-log-core/src/engine/stepped.rs, segment-log-server/src/lib.rs, segment-log-server/src/server.rs, segment-log-server/src/connection.rs, segment-log-server/src/log.rs, segment-log-server/README.md, clients/go/transport_test.go, docs/architecture/api.md, docs/architecture/testing.md, docs/operators.md, docs/glossary.md, CHANGELOG.md]
enforced_by: test
---

# 0079. A poisoned writer keeps its cause, and the server says why it stops

## Context

A code review on 2026-12-09 found that nobody can learn why a writer was poisoned ([issue 229](https://github.com/ironflowx/segment-log/issues/229)).

These facts are fixed:

- Any I/O error on the write path poisons the writer until the log is reopened ([ADR 0004](0004-io-errors-poison-the-writer.md)). The core then keeps one flag and drops the error. `CommitError::Indeterminate` and the three `Poisoned` variants carry nothing, so a caller that embeds the log cannot record whether the volume filled or the drive failed.
- Two kinds of poison have no failed storage call behind them: damage that a key lookup finds, and a panic in the writer or the sealer.
- Open does not scan the groups of an older sealed segment. After a lookup finds damage there, a restart succeeds, and the next retry of the same key poisons the writer again.
- The server stops with exit status 2 after poison, and 0 after a seal or a signal ([ADR 0058](0058-one-server-process-serves-one-log.md)). It prints no line for any of them. A supervisor can restart it into the same full volume, and nothing says why.
- The first stop reason decides the exit status. If an append that the server drains after `SIGTERM` poisons the writer, the status is still 0.
- `Purpose`, the label of each storage call, is public only behind the `simulation` feature ([ADR 0072](0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md)).
- The known consumer matches `CommitError::Indeterminate` as a variant with no fields. Flags, exit statuses and documented process behavior are public API ([ADR 0064](0064-the-0-1-compatibility-promise.md), rule 15).

## Options & trade-offs

### Where the cause lives

#### Option A - One accessor on the log

- **For:** additive. The cause is stored once, on the poison path only. Every caller reads the same one.
- **Against:** a caller must ask for it. An error that leaves the handle behind does not carry it.

#### Option B - Fields in the error variants

- **For:** the error explains itself.
- **Against:** it breaks every match on the four variants. A queued submit's `Poisoned` would name a call that it had no part in.

### What the cause says

#### Option C - One struct: error kind, OS error code and purpose

- **For:** the smallest type.
- **Against:** damage and a panic need invented values, such as `InvalidData` with no code. The operator does not learn which segment is damaged.

#### Option D - An enum with a variant for each kind of failure

- **For:** each variant holds only facts. Damage names its segment and position, as `OpenError::Corrupt` does.
- **Against:** one more enum to match, and a third variant that tells little.

### How the cause names the call

#### Option E - Make the existing `Purpose` public in the default build

- **For:** one enum, already `#[non_exhaustive]`.
- **Against:** the default documentation shows labels that a cause never has, such as `Open` and `Repair`. ADR 0072 kept them out.

#### Option F - A second enum with only the purposes that can poison

- **For:** every label it shows can occur.
- **Against:** two enums and a mapping between them, which can drift.

### What the server does with it

#### Option G - Print one line for each stop reason

- **For:** the exit statuses do not change. A person, or a log collector, sees the reason.
- **Against:** a supervisor that reads only the status still cannot tell a full volume from a failed drive.

#### Option H - A new exit status for a cause that a restart does not cure

- **For:** a supervisor can act on it without reading text.
- **Against:** a supervisor that restarts only on status 2 would leave the log down. Which causes a restart cures is the deployment's knowledge: it may add space by itself.

## Decision

We will take options A, D, E and G.

**The core.** `SegmentLog` and `SteppedLog` gain one method:

```rust
/// Why the writer is poisoned, or None while it is not.
pub fn poison_cause(&self) -> Option<PoisonCause>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoisonCause {
    Io { purpose: Purpose, kind: std::io::ErrorKind, code: Option<i32> },
    Corrupt { segment: LogOffset, position: u64 },
    Panicked,
}
```

1. `Io` is a failed storage call. `code` is the OS error code, if the error has one. A lookup read that ends early is `Io` with `UnexpectedEof`, in line with [ADR 0076](0076-a-read-that-returns-short-inside-a-file-fails-open-and-repair.md). A sealer thread that does not start is `Io` with purpose `Roll`.
2. `Corrupt` is damage that a key lookup found: a bad CRC, a malformed frame or key index page, or a record that is not the one the key names. `position` is the start of that frame or page.
3. `Panicked` is a panic in the writer, the sealer or a step of a `SteppedLog`.
4. The cause is the first failure that the writer sees, and it never changes. The sealer reports its failure only at a group boundary ([ADR 0067](0067-the-sealer-writes-and-flushes-the-closing-run.md)), so when the sealer and a group fail at almost the same time, the cause can be either.
5. The log stores the cause before any caller gets `Poisoned` or `Indeterminate` for it. A panic is the exception: a caller can get `Indeterminate` a moment before the cause is there.
6. The cause lives in the handle. It is not written to storage, and a new open starts with `None`. `LogReader` has no writer and no accessor.
7. `PoisonCause` implements `Display`. Its text is not API.
8. `Purpose` is exported from the crate root in every build. `simulation::Purpose` stays the same type.

**The server.** It prints to stderr, with the prefix `segment-log-server: ` of its other lines:

```text
stopping: the log is sealed
stopping: SIGTERM
stopping: the writer is poisoned: Group: No space left on device (os error 28)
stopping: the writer is poisoned: Lookup: unexpected end of file
stopping: the writer is poisoned: damage in segment 0 at position 4096
stopping: the writer is poisoned: a thread panicked
stopping: the writer is poisoned: unknown cause
the writer is also poisoned: Group: No space left on device (os error 28)
2 connections still open after 5 s, exiting without them
```

9. One `stopping:` line, when the stop is decided and before the drain. A supervisor that kills the process during the drain still has the reason. `unknown cause` covers the moment after a panic in rule 5; Rust's own panic message is already on stderr.
10. If the writer is poisoned although another reason decided the stop, the server prints `the writer is also poisoned` after the drain. The poison can be older than the stop, because a connection stops the server only when it reaches the append's outcome. A client that stays connected and reads no answer delays that, until another append fails. The exit status stays the one of the first reason.
11. If the drain limit passes with a connection open, the server prints how many.
12. The exit never depends on stderr. A closed stderr loses the lines. A full pipe that nobody reads holds the exit for at most 1 s.
13. The README promises that a stop prints its reason. It does not promise the wording, which is for people. The exit status is the interface for machines. Lines that the server prints today do not change by a byte.

**Not in this decision.**

- A failure while the last handle drops is not reported, because `Drop` returns nothing. By then every acknowledged append is durable, and the next open makes a rolled segment's closing run durable ([ADR 0073](0073-open-makes-the-second-newest-segments-closing-run-durable.md)). Only the close frame's later check for damage is lost ([ADR 0071](0071-a-clean-drop-writes-a-close-frame.md)). Reporting it needs a `close` that returns a result.
- The cause does not tell a failed write from a failed flush when both give the same OS error. The operator does the same in both cases.
- The protocol does not change, so a client does not learn the cause.

A beats B because B breaks the known consumer for text that one call can give. D beats C because the damaged segment is the one fact that the operator needs when a restart does not help. E beats F because a label that never occurs costs less than two lists that must agree. G beats H because the status is a contract with supervisors that exist. We accept that a supervisor must read text, or embed the core, to tell the causes apart.

## Consequences

- Amends ADR 0004, ADR 0058 and ADR 0072. ADR 0004's rules on which submits get which answer do not change, and nothing is retried.
- An embedder can log the cause beside its own error, and foundation's simulator can check that an injected fault comes back as the right cause.
- The cause is stored only when the writer is poisoned, so no cost per request is expected. The key lookup's error type does grow, and the writer classifies every submit, so the core pull request carries an `m1-compare` capture, judged by ADR 0072's rule.
- A new way to poison the writer must give its cause. The compiler asks for one, because the poison path takes it as an argument.
- `Purpose` is now part of the default API. Removing or renaming a variant is an API break with or without the `simulation` feature.
- operators.md replaces "Restart after exit status 2" with what each cause needs. A restart is always safe: open recovers the log or refuses it. No space needs space first, or an append poisons the writer again. Damage needs `repair verify` first, and a person when the segment is not the newest, because `repair truncate` does not change an older one ([ADR 0065](0065-the-repair-tool-truncates-only-the-newest-segment.md)).
- The glossary gains *poison cause*.
- The change is additive and ships in 0.4.0. The core and the server change in separate pull requests.

## Enforcement

- `POISON-CAUSE`, in the core: a failed group write, group flush, roll, sealer, seal and lookup read, damage found by a lookup, and a writer panic each give the expected cause. The cause is `None` before the failure and after a reopen, and a later failure does not replace it.
- `SERVER-STOP-REASON`, in the Go tests: the `stopping:` line of the poison, seal and signal exits, the line for a writer that is poisoned while the server stops, and the line for connections left open at the drain limit. The `stopping:` line is there before the drain ends. A server whose stderr is closed or full exits with the same status.

No test makes a real device fail. `POISON-CAUSE` checks the OS code with a storage that returns one, and the Go poison test with a real write past the file size limit.

## Revisit if

- A supervisor needs to act on the cause without a person. Then design option H, or a machine-readable line.
- A consumer needs to know that the last drop failed. Then add a `close` that returns a result.
- An operator needs to tell a failed write from a failed flush. Then the cause also names the operation.
