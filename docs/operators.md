# Operator docs

Start here to deploy, run and repair a log. Each entry links the only source for its facts.

| Topic | Document | What it gives you |
| --- | --- | --- |
| Storage under the log | [Volume requirements](architecture/volume-requirements.md) | Requirements V1–V11 that the volume must meet for an acknowledgment to mean durable, with a test for each. |
| Qualified stack | [Qualification record](evidence/m7/qualification.md) | The Firecracker stack of [ADR 0059](decisions/0059-m7-qualifies-firecracker-on-a-dedicated-nvme-host.md), its fingerprint, its failure domain and the result of each requirement. Status: qualified on one host (2026-11-18). |
| Handoff | [Handoff record](evidence/m7/handoff.md) | The surviving volume, the writer and reader mount paths, guest sizing, and the procedure after the guest ends, sealed or not. |
| Server command line | [Server README](../segment-log-server/README.md) | Flags, defaults, signals and exit statuses. The process model is [ADR 0058](decisions/0058-one-server-process-serves-one-log.md); the reader mode is [ADR 0060](decisions/0060-the-server-reads-a-sealed-log-with-read-only.md). |
| Options and defaults | [api.md](architecture/api.md#target-signatures-and-defaults) | Every `Options` field and its default. Each has a server flag. |
| Repair | [Operator repair](architecture/api.md#operator-repair) | `segment-log-server repair verify` and `truncate`: what each changes, its flags, exit codes and JSON output ([ADR 0065](decisions/0065-the-repair-tool-truncates-only-the-newest-segment.md)). |
| Upgrades | [ADR 0064](decisions/0064-the-0-1-compatibility-promise.md) | The compatibility promise from 0.1: which format and protocol versions a build keeps, and why an upgrade of the format is one-way. |

## Upgrade and rollback

A build reads every format version from 3 up to its own, and refuses a later one with `UnsupportedVersion` ([ADR 0064](decisions/0064-the-0-1-compatibility-promise.md)). So an upgrade needs no preparation, but once a build with a later format version has opened the log for writing, an older build can refuse it. The [changelog](../CHANGELOG.md) says which releases raise the format version: 0.1 writes version 3, and every release from 0.2 writes version 4.

Before you roll a binary back, check what the new one wrote:

1. Stop the server.
2. Run `segment-log-server repair verify --dir <path>` from release 0.4.0 or later. It lists each segment with its format version.
3. If it exits 0 and no version is later than the one that the old binary writes, the old binary can open the log. If a version is later, keep the new binary. No tool rewrites a segment to an older version.

Once the new build has acknowledged a record, a copy from before the upgrade is no way back either: it lacks that record, and a stale copy never replaces the original ([V8](architecture/volume-requirements.md#v8-copies-are-crash-consistent-and-have-one-writable-lineage)).

## Rules to keep

- **One writer.** One server process serves one log directory, and its `LOCK` keeps a second writer out. Only one kernel may have the volume at a time ([V5](architecture/volume-requirements.md#v5-one-writing-kernel)).
- **Restart after exit status 2, then read why.** The writer was poisoned ([ADR 0004](decisions/0004-io-errors-poison-the-writer.md)). A restart is always safe: open recovers the log, or refuses it and exits with status 1. The server's `stopping:` line on stderr says what else the cause needs ([ADR 0079](decisions/0079-a-poisoned-writer-keeps-its-cause-and-the-server-says-why-it-stops.md)):
  - *No space left:* free or add space first. Otherwise the next append poisons the writer again.
  - *Another I/O error:* check the drive and the volume. The error names the kind of call that failed. After a metadata write error, the filesystem refuses every write until it is mounted again ([V3](architecture/volume-requirements.md#v3-the-filesystem-stops-after-a-metadata-write-error)).
  - *Damage in a segment:* the check of an append's key read a damaged record or index page. A restart can succeed, and the next append that reads the same place poisons the writer again. Stop the server and run `repair verify`, which needs the log's `LOCK`. `repair truncate` changes only the newest segment, so damage in an older one needs a person ([operator repair](architecture/api.md#operator-repair)).
  - *A thread panicked:* this is a bug. Rust's panic message is on stderr too. Report both.
- **Plan capacity.** The log deletes no history, and a full volume poisons the writer ([V9](architecture/volume-requirements.md#v9-capacity-and-a-timely-alert), [ADR 0037](decisions/0037-retain-complete-logs-through-current-milestones.md)).
- **Check the stack before every open.** A stack that differs from its qualified fingerprint has no evidence behind it ([V10](architecture/volume-requirements.md#v10-the-running-stack-matches-the-qualified-fingerprint)).
- **Guard the socket.** The protocol has no authentication. The socket's mode and directory, or the vsock topology, decide who can append and seal ([ADR 0058](decisions/0058-one-server-process-serves-one-log.md)).
- **Guard the log directory.** The core creates the directory and its files with the process's default modes. Create the log directory with mode 0700 before the first start. Whoever can read or write the files can forge records: the log id in them is all that a forger needs ([ADR 0049](decisions/0049-frame-crcs-cover-the-log-id.md)).
- **Contain a volume you do not trust.** Open, the reader and `repair` never panic on a damaged or forged segment file, but they do not check the directory for symbolic links or FIFOs. Open a volume from a writer you do not trust only in a guest that you can throw away ([ADR 0077](decisions/0077-a-client-may-be-wrong-or-slow-and-a-volume-may-hold-any-bytes.md)).
