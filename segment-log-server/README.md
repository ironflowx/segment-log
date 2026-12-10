# segment-log-server

The socket server for the Ironflow X segment log. It serves one log directory over a Unix socket or, on Linux, a vsock port. It passed milestone M6 ([completion record](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/evidence/m6/completion.md)) and M7, which qualified it on the guest deployment ([completion record](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/evidence/m7/completion.md)). From the 0.1 tag, its flags, exit statuses and process behavior are public API, and it speaks every protocol version from 2 ([ADR 0064](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/decisions/0064-the-0-1-compatibility-promise.md)).

```sh
segment-log-server --dir <path> (--unix <socket-path> | --vsock-port <port>) \
  [--linger-us <n>] [--group-byte-cap <n>] [--roll-bytes <n>] [--queue-capacity <n>] \
  [--pending-byte-budget <n>] [--max-connections <n>] [--read-only]
```

Omitted options keep the defaults in [api.md](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/architecture/api.md#target-signatures-and-defaults). `--max-connections` defaults to 64 and must be at least 1. `--group-byte-cap` also sets the [size cap](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/architecture/protocol.md#size-cap) of every message, with `--read-only` too. A writer takes at most the group body limit in [format.md](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/architecture/format.md#limits), and `--read-only` refuses 2 GiB or more. `--read-only` serves a sealed log through `LogReader` and writes nothing ([ADR 0060](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/decisions/0060-the-server-reads-a-sealed-log-with-read-only.md)). `--vsock-port` listens on any CID, so a guest's peer and the host loopback (CID 1) both reach it. The bytes on the socket are in [protocol.md](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/architecture/protocol.md), and the process behavior is in [ADR 0058](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/decisions/0058-one-server-process-serves-one-log.md).

A successful `Seal` is answered, then the server closes every connection and exits 0. `SIGTERM` or `SIGINT` stops it the same way without sealing. Either way, the server first answers the requests it has read, within the time limit in [protocol.md](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/architecture/protocol.md#session).

`segment-log-server repair <verify|truncate> --dir <path>` diagnoses a log that open refuses with `Corrupt`, and repairs only the newest segment. It runs offline, takes `LOCK`, and has its own flags and exit codes, in [api.md](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/architecture/api.md#operator-repair) ([ADR 0065](https://github.com/ironflowx/segment-log/blob/v0.3.3/docs/decisions/0065-the-repair-tool-truncates-only-the-newest-segment.md)).

Exit status 1 means the log did not open, the socket did not bind, a flag was invalid, or the hard limit on open files is too low for `--max-connections`. The reason is on stderr. Exit status 2 means the writer was poisoned: the server answered the requests it had read, and a restart recovers the log.
