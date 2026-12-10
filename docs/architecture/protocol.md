# Wire protocol

Status: protocol version 2, the 0.1 baseline ([ADR 0064](../decisions/0064-the-0-1-compatibility-promise.md); the protocol itself is [ADR 0057](../decisions/0057-a-hand-rolled-binary-protocol-answered-in-order.md)). A server speaks a range of versions, and the client and server agree on one at `Hello`. A change to these bytes is a new version, and a server speaks every version from 2 up to its own (ADR 0064, rules 5–10). No 0.x release removes a version: removing one needs an ADR and a major release, 1.0 or later.

This file is the only source for the protocol's message layout, widths, status codes and size caps. The server's process behavior is in [ADR 0058](../decisions/0058-one-server-process-serves-one-log.md). The record limits (stream id and key lengths) are in [format.md](format.md#limits) and are not copied here.

[`conformance/wire-v2.txt`](../../conformance/wire-v2.txt) holds example messages for version 2, written from these tables. The server tests and the Go client check them, each in the direction it implements. Each version keeps its own file for good, and a new version adds one.

## Conventions

- All integers are little-endian and unsigned.
- There is no alignment and no padding, except reserved fields.
- Reserved fields are written as zero. A receiver treats a nonzero reserved field as malformed.
- The same bytes run over a Unix stream socket and a vsock stream socket. The transport is a reliable byte stream, so messages carry no CRC.

## Session

1. The client connects and sends `Hello`. Any other first message is malformed, and so is a second `Hello`.
2. The server answers `Hello` with the highest version in both its range and the client's. If the ranges share no version, the answer carries `UnsupportedVersion` with the server's range, and the server closes the connection.
3. The client may then send any number of requests without waiting for answers (pipelining). The server answers each connection's requests in the order it read them, one answer for each request. It reads at most 64 requests ahead of its answers on a connection; past that it stops reading until it writes an answer. It also stops while the answers it has queued on the connection pass one `frame_cap` in bytes. A client must therefore read its answers while it sends: one that sends more requests than that and reads nothing can block in its own write.
4. A malformed message gets a `Malformed` answer, and the server closes the connection. Requests read before it are still answered first, in order.

The server trusts a client not to attack, but not to be correct or fast ([ADR 0077](../decisions/0077-a-client-may-be-wrong-or-slow-and-a-volume-may-hold-any-bytes.md)). Its memory for one connection must stay bounded whatever the client sends or leaves unread; a place where it does not is a bug. It puts no time limit on an idle or slow connection while it serves, so a client that connects and sends nothing keeps its place under `--max-connections`. A server that stops waits at most 5 seconds for its connections to send the answers they owe, then exits; the outcome of a request whose answer did not arrive is unknown.

A connection that closes before a request's answer arrives leaves that request's outcome unknown to the client. It is never a rejection ([`TRANSPORT-UNKNOWN`](testing.md#m6-transport-order-and-conformance)). The client resolves an unknown append by a fully keyed retry ([api.md](api.md#retry-after-an-unknown-outcome)).

## Message header (8 bytes)

Every message, in both directions, starts with the same header.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | `body_len` — the size of the body in bytes. The whole message is `8 + body_len` bytes. |
| 4 | 1 | `kind` — a request kind, or for an answer, the request's kind with the high bit set (`kind | 0x80`) |
| 5 | 3 | reserved |
| 8 | `body_len` | body |

| Request | `kind` | Answer `kind` |
| --- | --- | --- |
| `Hello` | `1` | `0x81` |
| `Append` | `2` | `0x82` |
| `Read` | `3` | `0x83` |
| `Watermark` | `4` | `0x84` |
| `StreamHead` | `5` | `0x85` |
| `Seal` | `6` | `0x86` |

An unknown `kind` is malformed. A `Malformed` answer always uses kind `0x80`, because the request it answers may have no valid kind.

## Size cap

`frame_cap` is `2 * group_byte_cap`, but at least 65,536 and at most the [frame body limit](format.md#limits), from the server's [options](api.md#target-signatures-and-defaults). The server sends it in its `Hello` answer. The floor keeps every fixed-size request and the longest stream id within the cap when `group_byte_cap` is small.

- A request body that passes `frame_cap` is never buffered. For `Append`, the server reads and discards its `body_len` bytes in bounded chunks and answers `TooLarge`; the connection stays open. The core would refuse the same submit with `TooLarge`: a wire record entry is at most one byte larger than its group record entry, and each group record entry is at least 17 bytes, so a submit whose wire body passes `frame_cap`, which is at least `2 * group_byte_cap`, has a group body above `group_byte_cap`. For any other kind, a body that passes its fixed size is malformed.
- An answer body is at most `frame_cap`, with one exception. A `Read` answer holds the longest prefix of the records that fits, and at least one record when any is available. A record that was written under a larger `group_byte_cap` than the server runs with can pass `frame_cap` on its own, and then it is the only record of its answer. No answer body passes the [frame body limit](format.md#limits) and 8 bytes, so a client can refuse one that does.

## Answers

Every answer body starts with a status.

| Offset in body | Size | Field |
| --- | --- | --- |
| 0 | 2 | `status` — `0` for success, otherwise a code from the [status table](#status-codes) |
| 2 | … | on success, the answer fields below; otherwise the status's detail fields |

## Requests and successful answers

### Hello

Request body (8 bytes):

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | `magic` — the bytes `S G L P` (`0x53 0x47 0x4C 0x50`) |
| 4 | 2 | `min_version` — the lowest version the client speaks |
| 6 | 2 | `max_version` — the highest version the client speaks |

This layout never changes in any version. A wrong `magic` is malformed. A `min_version` above `max_version` names no version, so the server answers `UnsupportedVersion`. A version 1 client sends `version` 1 and a zero reserved field in these bytes, which read as `min_version` 1 and `max_version` 0, so it gets status `UnsupportedVersion` too. Its detail fields are two bytes longer than a version 1 client expects, so such a client reports a refusal it cannot fully decode, never a session. Answer fields after the status (8 bytes):

| Offset | Size | Field |
| --- | --- | --- |
| 2 | 2 | `version` — the chosen version: the highest in both ranges |
| 4 | 4 | `frame_cap` |
| 8 | 2 | reserved |

### Append

Request body: `count` (4 bytes, at least 1 is checked by the core), then `count` record entries one after another. The entries must fill the body exactly.

| Offset in entry | Size | Field |
| --- | --- | --- |
| 0 | 2 | `stream_len` |
| 2 | 2 | `key_len` — 0 means no key |
| 4 | 4 | `payload_len` |
| 8 | 1 | `expected` — `0` `Empty`, `1` `At` |
| 9 | 8 | `revision` — for `At`, its revision; for `Empty`, zero |
| 17 | `stream_len` | stream id |
| … | `key_len` | idempotency key |
| … | `payload_len` | payload |

The server checks only the layout: the entries fill the body, `expected` is `0` or `1`, and `revision` is zero for `Empty`. Field limits, an empty submit and repeated keys are the core's checks, and they answer `Invalid`. The server answers when the submit's `Pending` has its answer. Answers that are ready together may share one write, still in request order. Answer fields after the status:

| Offset | Size | Field |
| --- | --- | --- |
| 2 | 1 | `deduplicated` — `0` or `1` |
| 3 | 3 | reserved |
| 6 | 4 | `count` — one position for each request record, in request order |
| 10 | 16 × `count` | positions: `offset` (8), `revision` (8) |

### Read

Request body (12 bytes): `from` (8), `max` (4). Answer fields after the status: `count` (4), then `count` record entries:

| Offset in entry | Size | Field |
| --- | --- | --- |
| 0 | 8 | `offset` |
| 8 | 8 | `revision` |
| 16 | 2 | `stream_len` |
| 18 | 2 | `key_len` — 0 means no key |
| 20 | 4 | `payload_len` |
| 24 | `stream_len` | stream id |
| … | `key_len` | idempotency key |
| … | `payload_len` | payload |

The records are those of `read(from, max)`, cut to the [size cap](#size-cap). The server reads them with [`read_within`](api.md#target-signatures-and-defaults) and `frame_cap` as the byte limit, so `frame_cap` bounds what one `Read` costs the server, however large `max` is ([ADR 0078](../decisions/0078-a-read-can-stop-at-a-byte-limit-and-always-returns-one-record.md)). A client reads on from the offset after the last record it got.

### Watermark

Request body: empty. Answer fields after the status: `watermark` (8).

### StreamHead

Request body: the stream id, `body_len` bytes. A stream id outside the stream id limit has no records, so it answers not present. Answer fields after the status (24 bytes):

| Offset | Size | Field |
| --- | --- | --- |
| 2 | 1 | `present` — `0` if the stream has no durable record, `1` otherwise |
| 3 | 7 | reserved |
| 10 | 8 | `revision` — zero when not present |
| 18 | 8 | `offset` — zero when not present |

### Seal

Request body: empty. The answer has no fields after the status. After a successful seal answer, the server stops as [ADR 0058](../decisions/0058-one-server-process-serves-one-log.md) describes. A `--read-only` server answers success and keeps serving, because its log is already sealed ([ADR 0060](../decisions/0060-the-server-reads-a-sealed-log-with-read-only.md)).

## Status codes

Each core outcome has its own code. Detail fields follow the status in the answer body.

| Code | Name | Core outcome | Detail fields |
| --- | --- | --- | --- |
| 1 | `Full` | `AppendError::Full` | none |
| 2 | `TooLarge` | `AppendError::TooLarge`, or an `Append` body above `frame_cap` | none |
| 3 | `Invalid` | `AppendError::Invalid` | `reason_len` (2), `reason` (UTF-8) |
| 4 | `Sealed` | `AppendError::Sealed` | none |
| 5 | `Poisoned` | `AppendError::Poisoned`, `SealError::Poisoned` | none |
| 6 | `Exhausted` | `CommitError::Exhausted` | none |
| 7 | `WrongRevision` | `CommitError::WrongRevision` | `index` (4), `has_actual` (1), `actual` (8, zero when `has_actual` is 0) |
| 8 | `KeyConflict` | `CommitError::KeyConflict` | `index` (4) |
| 9 | `PartialRetry` | `CommitError::PartialRetry` | none |
| 10 | `Indeterminate` | `CommitError::Indeterminate` | none |
| 11 | `PoisonedBeforeWrite` | `CommitError::Poisoned` | none |
| 12 | `Corrupt` | `ReadError::Corrupt` | `segment` (8), `position` (8) |
| 13 | `Io` | `ReadError::Io` | `kind_len` (2), `kind` (UTF-8, the `std::io::ErrorKind` name) |
| 14 | `Malformed` | none: the server could not decode the request | none |
| 15 | `UnsupportedVersion` | none: the `Hello` range shares no version with the server's | `min_version` (2), `max_version` (2): the server's range |

`Indeterminate` is the only code that leaves an append's outcome unknown. Every other code is a known outcome, as in [api.md](api.md#target-signatures-and-defaults). `Io` carries no operating-system message.
