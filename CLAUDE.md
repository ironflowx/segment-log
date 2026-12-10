# segment-log

An embedded, append-only event log in Rust. One writer thread packs many callers' appends into groups, and one `fsync` makes a group durable. The log keeps per-stream revisions, checks expected revisions, removes duplicate retries by idempotency key, and seals when the work ends. Everything needed to build it is in this repository. The project is Ironflow X.

M0–M7 are done and 0.x releases ship. Work is now driven by GitHub issues under the 0.1 compatibility promise ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md)): format versions, protocol versions and the public API (checked by `cargo-semver-checks`) only move as that ADR allows.

## Documents

Each document is the only source for its subject. Read the ones whose trigger your change meets, before you write code. Every change of behavior meets the first three.

- [docs/architecture/overview.md](docs/architecture/overview.md): invariants I1–I10, write path, commit protocol, recovery, roll, seal. Read the invariants, then the section for the path you change.
- [docs/acceptance-tests.md](docs/acceptance-tests.md): how to implement a behavior scenario-first, and where the tests go.
- [docs/decisions/](docs/decisions/README.md): the ADRs (Architecture Decision Records). Search them for the file, type or rule you change (`grep -rl survey.rs docs/decisions`). Read the README before you write or contradict one.
- [docs/architecture/testing.md](docs/architecture/testing.md): adding or changing a test. Crash model, oracle, case IDs, benchmarks. It is long: search for the case ID.
- [docs/architecture/api.md](docs/architecture/api.md): touching a public type, signature, default or error.
- [docs/architecture/format.md](docs/architecture/format.md): touching bytes on storage. Builds write format version 4 and read every version from 3 (ADR 0064).
- [docs/architecture/protocol.md](docs/architecture/protocol.md): touching the server's messages or status codes, or the Go client.
- [docs/architecture/volume-requirements.md](docs/architecture/volume-requirements.md): relying on something the storage under the log must do (V1–V11).
- [docs/evidence/README.md](docs/evidence/README.md): running or citing a benchmark or a capture. Read it before the run.
- [docs/prd.md](docs/prd.md): proposing a feature, or asking what a target or a requirement (R1–R23) is. It lists the open items.
- [docs/architecture/prior-art.md](docs/architecture/prior-art.md): comparing with Kafka or another crate.
- [docs/glossary.md](docs/glossary.md): naming something, or writing docs. Use each term with that meaning only.
- [CODING_STANDARDS.md](CODING_STANDARDS.md): reviewing a change.

All ADRs are `Proposed` until the owner accepts them. A Proposed ADR is still the working direction. Do not diverge from it without a new ADR.

## Rules

- **Invariants I1–I10 in [overview.md](docs/architecture/overview.md#invariants) must hold.** Never add an exception for one test or one path. If a design cannot satisfy them, change the design or write an ADR.
- **Write path:** one writer thread. No async runtime, no SQL, no protobuf. No `unsafe` without an ADR ([0058](docs/decisions/0058-one-server-process-serves-one-log.md) covers the server's `libc` calls, [0075](docs/decisions/0075-crc-32c-uses-the-processors-instruction-behind-one-unsafe-call.md) the core's CRC instruction).
- **Dependencies:** `segment-log-core` uses only `std`. A new runtime dependency there needs an ADR ([0012](docs/decisions/0012-no-log-crate-dependency.md)). Dev-dependencies are fine.
- **File I/O** in the core goes through the storage trait, so that the crash tests can simulate it ([testing.md](docs/architecture/testing.md)).
- **Never retry an `fsync`** after it returns an error. Poison the writer ([0004](docs/decisions/0004-io-errors-poison-the-writer.md)). The retry on `EINTR` inside `std` does not count, because that call did not complete.
- **One source per fact.** Widths live in format.md, signatures and defaults in api.md, targets in the PRD. Other docs link to them. When code changes one of these facts, update that file in the same change.
- **Open items are open.** Do not settle a PRD open item in code. Propose an ADR.
- **Tests:** follow the [acceptance-test workflow](docs/acceptance-tests.md). Each behavior starts with a Given/When/Then scenario that fails. Every change on the write or recovery path adds crash cases to the simulation. A bug fix starts with a failing test. A failing randomized test prints its seed and saves the storage trace needed to rebuild its crash state.

## Change workflow

- **ADR first, code second.** A design change lands as a `docs(adr): NNNN …` pull request, then the implementation pull request cites the issue and the ADR in its title, e.g. `fix(open): … (ADR 0073)` or `fix(keys): … (issue 154)`.
- **Split unrelated fixes** out of a large pull request into their own (as #209 was split out of #208).
- **CHANGELOG entries go under `## Unreleased`:** API breaks with a migration note, under `### API breaks`, and format or protocol version changes ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md)). `make release-prep VERSION=x.y.z` dates the section and edits every version string, for a pull request. After it merges, the owner publishes with `make release VERSION=x.y.z`. The crates and the Go client share one version.
- **A change to the storage calls or their order** (a new write, flush or close frame) must update the syscall verifiers (`scripts/m1-verify-syscalls.py`, `scripts/m3-verify-roll-syscalls.py`) and recapture their traces in `scripts/fixtures/` from the new code. This broke CI after ADR 0071 more than once.
- **A change on the writer's hot path** needs an `m1-compare` capture of `main` against the head, judged by the rule in [ADR 0072](docs/decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md). Small costs count: one `Arc` clone per request was a regression.

## Build and test

Toolchain: pinned in `rust-toolchain.toml`. Edition 2024.

Run `make check` before you push. It is what CI's `check` job runs on Linux and macOS: the script tests, the dependency rule of ADR 0012 and ADR 0058, format, clippy, the workspace tests, the tests again at two small roll sizes, the core's own tests at two small read windows, and the simulation feature. `make` lists its parts, for a quicker loop. On Linux the job also verifies a live `strace` of a roll. When it fails, its artifact holds that trace under the fixture's name, so a recapture is a download ([how](docs/acceptance-tests.md#evidence)).

CI also runs the MSRV build, `cargo-semver-checks` against the last release tag, the Go client's conformance tests against the server (`clients/go`: `gofmt`, `go vet`, `go test` with `SEGMENT_LOG_SERVER` set), and the musl footprint check.

Real-storage tests run under a 10 s `Deadline` watchdog that aborts the whole test process. A scenario that needs longer in a debug build on a slow runner gets its own deadline (#203).
