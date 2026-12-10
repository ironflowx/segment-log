---
id: "0077"
title: "A client may be wrong or slow but does not attack, and a volume may hold any bytes"
status: proposed
date: 2026-12-09
deciders: [Altug Sahin]
supersedes: null
superseded_by: null
tags: [server, recovery, repair, operator, trust]
touches: [docs/operators.md, docs/architecture/protocol.md, segment-log-server/src/connection.rs, segment-log-core/src/codec.rs, segment-log-core/src/engine/survey.rs, segment-log-core/src/engine/recovery.rs, segment-log-core/src/engine/closing.rs, segment-log-core/src/engine/view.rs, segment-log-core/src/engine/keys.rs, segment-log-core/src/engine/repair.rs]
enforced_by: test
---

# 0077. A client may be wrong or slow but does not attack, and a volume may hold any bytes

## Context

A code review on 2026-12-09 found bugs that no document calls bugs, because no document says what the log trusts. [Issue 227](https://github.com/ironflowx/segment-log/issues/227) records the two rules the owner agreed to.

These facts are fixed:

- The protocol has no authentication. The socket's mode and directory, or the vsock topology, decide who can append and seal ([ADR 0058](0058-one-server-process-serves-one-log.md)).
- The server invents no outcome of its own, such as a timeout ([ADR 0057](0057-a-hand-rolled-binary-protocol-answered-in-order.md)). No client can stop a `--read-only` server ([ADR 0060](0060-the-server-reads-a-sealed-log-with-read-only.md)).
- The process that a client can exhaust is the log's only writer, or the reader of a sealed log.
- A caller that can read the segment files can forge a closing run. [ADR 0049](0049-frame-crcs-cover-the-log-id.md) puts that caller outside the threat model.
- At a handoff, the reader and `repair` open a volume that a guest wrote, and that guest is gone ([ADR 0033](0033-deployment-owns-volumes-and-reader-handoff.md)). They cannot ask it what it wrote.

## Options & trade-offs

### What the server trusts a client to be

#### Option A - Correct, fast and not hostile

- **For:** no bound to build or test. Every client today is written in this repository.
- **Against:** a slow consumer that pipelines reads is an ordinary client, and it could make the server hold 128 MiB ([issue 224](https://github.com/ironflowx/segment-log/issues/224)). Two such connections fill a 256 MiB guest, and the log's only writer ends.

#### Option B - Not hostile, but possibly wrong or slow

- **For:** one client's mistake costs that client and no other. A bound on memory for each connection is enough, and the server keeps no clock.
- **Against:** connections that hold every slot and send nothing lock other clients out. The deployment must prevent that.

#### Option C - Hostile

- **For:** the server could face an untrusted network.
- **Against:** it needs authentication, timeouts and fairness between connections. ADR 0057 rejected a timeout, and the transports stay inside one host.

### What open, the reader and `repair` trust a volume to hold

#### Option D - Bytes that this crate wrote, or storage damage to them

- **For:** ADR 0049 can be read this way. A frame with a valid CRC could be trusted to follow the writer's rules.
- **Against:** a file that another program wrote then panics the process that opens it, as in [issue 223](https://github.com/ironflowx/segment-log/issues/223). A reader that handles many volumes loses all of them to one.

#### Option E - Any bytes, in a directory that is not a trap

- **For:** each input gives an answer or an error. The rule has no exception, so a fuzz target can check it without a model of what a writer could have written.
- **Against:** every rule that the writer keeps must be checked again where a file is read.

#### Option F - Any bytes, in any directory

- **For:** a volume from a hostile guest could be opened anywhere.
- **Against:** it needs checks for symbolic links in each part of a path, for FIFOs and devices, and for a file that changes between a check and its use. `std` has no call that opens a path relative to an open directory, so it can refuse a link only in the last part.

## Decision

We will take options B and E.

**Rule 1. A client is trusted not to attack, and not trusted to be correct or fast.**

- The server's memory for one connection is bounded whatever its client sends, and whether or not it reads its answers. A place where it is not is a bug.
- The server puts no time limit on an idle or slow connection while it serves. ADR 0057's rule stands. A server that stops waits a limited time for answers to leave, as protocol.md states.
- Connections that hold every slot and send nothing are the deployment's concern.

**Rule 2. A volume may hold any bytes, and is trusted not to be a trap in the file system.**

- Any bytes in the segment files give a log, `Corrupt`, another error, or a finding or a refusal by `repair`. They never give a panic. A panic is a bug, also when only a forged file can cause it.
- The core does not check the log directory for symbolic links, FIFOs or other special files.
- A forged file can still give wrong records. Rule 2 is about the process that opens the file, not about whether its content is true. ADR 0049's limit stands: a CRC is not a signature.

- A forged file can make open slow. A scan checks a CRC for each place that looks like a frame ([ADR 0068](0068-open-refuses-damage-with-acknowledged-groups-after-it.md)), and a file can hold many such places. This limit is accepted.

B beats A because the mistakes it covers are ordinary ones, and C because nobody needs an untrusted network. E beats D because a reader must survive the volume it was given, and F because an operator can contain a hostile volume better than `std` can. We accept that the operator must guard the directory and the connection slots.

## Consequences

- [ADR 0078](0078-a-read-can-stop-at-a-byte-limit-and-always-returns-one-record.md) decides how to close rule 1's known breach, issue 228: a core read that stops at a byte limit.
- Rule 1 has one known breach: a `Read` copies more records than its answer can hold ([issue 228](https://github.com/ironflowx/segment-log/issues/228)). The other, issue 224, is fixed.
- Rule 2's known breaches are fixed: issue 223, and a frame length whose sum overflowed on a read ([#255](https://github.com/ironflowx/segment-log/pull/255)).
- Amends ADR 0049: the caller that its threat model leaves out can forge what a log says, but must not be able to panic the process that opens it.
- operators.md gains two rules. The core creates the directory and the segments with default modes, so the operator sets the log directory's mode. A caller that can read the files learns the log id, so the mode must stop readers as well as writers. A volume from a writer that the operator does not trust is opened only in a disposable guest.
- protocol.md states rule 1 for client authors.
- A new place that reads a segment file must check each writer's rule that it relies on. A reviewer checks this as I1–I10.

## Enforcement

- Rule 1: `TRANSPORT-QUEUED-BYTES` checks the bound on queued answers. Nothing checks the memory of one `Read` until issue 228 is fixed.
- Rule 2: `FUZZ-RECOVERY` fails on a panic when open meets one segment of any bytes after a valid header. `FUZZ-LOG` changes one byte of a log of many segments, and fails on a panic in `repair`'s verify and plan, open, a read or a keyed retry. `RECOVERY-FIXTURES` and `READ-BOUNDED` cover lengths that random bytes do not reach.
- Nothing fuzzes several forged segments together, or `repair truncate --apply`. CI builds no 32-bit target. A reviewer checks those.

## Revisit if

- The server must face clients outside the host, or clients of different owners. That needs authentication and option C's limits.
- A component opens volumes from writers it does not trust without a disposable guest. Then option F needs a design.
