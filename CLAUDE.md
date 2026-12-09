# segment-log

An embedded, append-only event log in Rust. One writer thread packs many callers' appends into groups, and one `fsync` makes a group durable. The log keeps per-stream revisions, checks expected revisions, removes duplicate retries by idempotency key, and seals when the work ends. Everything needed to build it is in this repository. The project is Ironflow X.

M0–M7 are done and 0.x releases ship. Work is now driven by GitHub issues under the 0.1 compatibility promise ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md)): format versions, protocol versions and the public API (checked by `cargo-semver-checks`) only move as that ADR allows.

## Documents

Read these before you change code. Start with the PRD.

- [docs/prd.md](docs/prd.md): requirements (R1–R23), targets, milestones M0–M7, open items.
- [docs/architecture/overview.md](docs/architecture/overview.md): invariants I1–I10, write path, commit protocol, recovery, roll, seal.
- [docs/architecture/format.md](docs/architecture/format.md): byte layout, format version 3 since 0.1; every later build reads every version from 3 (ADR 0064). The only source for field widths.
- [docs/architecture/api.md](docs/architecture/api.md): public API and defaults. The only source for signatures.
- [docs/architecture/protocol.md](docs/architecture/protocol.md): the server's wire protocol (M6). The only source for its message layout and status codes.
- [docs/architecture/testing.md](docs/architecture/testing.md): crash model, oracle, benchmarks.
- [docs/architecture/volume-requirements.md](docs/architecture/volume-requirements.md): requirements V1–V11 for the storage under the log, and how to test them.
- [docs/acceptance-tests.md](docs/acceptance-tests.md): how to implement a behavior scenario-first, and where the tests go.
- [docs/architecture/prior-art.md](docs/architecture/prior-art.md): Kafka, the crate survey, and the evidence limits.
- [docs/glossary.md](docs/glossary.md): use each term with that meaning only.
- Decisions are recorded as ADRs (Architecture Decision Records) in `docs/decisions/`. Read [docs/decisions/README.md](docs/decisions/README.md) for the format and rules before writing or contradicting one.

All ADRs are `Proposed` until the owner accepts them. A Proposed ADR is still the working direction. Do not diverge from it without a new ADR.

## Rules

- **Invariants I1–I10 in [overview.md](docs/architecture/overview.md#invariants) must hold.** Never add an exception for one test or one path. If a design cannot satisfy them, change the design or write an ADR.
- **The milestone order was a gate.** Any new milestone still waits for the "done when" check of the one before it.
- **Write path:** one writer thread. No async runtime, no SQL, no protobuf. No `unsafe` without an ADR ([0058](docs/decisions/0058-one-server-process-serves-one-log.md) covers the server's `libc` calls, [0075](docs/decisions/0075-crc-32c-uses-the-processors-instruction-behind-one-unsafe-call.md) the core's CRC instruction).
- **Dependencies:** `segment-log-core` uses only `std`. A new runtime dependency there needs an ADR ([0012](docs/decisions/0012-no-log-crate-dependency.md)). Dev-dependencies are fine.
- **File I/O** in the core goes through the storage trait, so that the crash tests can simulate it ([testing.md](docs/architecture/testing.md)).
- **Never retry an `fsync`** after it returns an error. Poison the writer ([0004](docs/decisions/0004-io-errors-poison-the-writer.md)). The retry on `EINTR` inside `std` does not count, because that call did not complete.
- **One source per fact.** Widths live in format.md, signatures and defaults in api.md, targets in the PRD. Other docs link to them. When code changes one of these facts, update that file in the same change.
- **Open items are open.** Do not settle a PRD open item in code. Propose an ADR.
- **Tests:** follow the [acceptance-test workflow](docs/acceptance-tests.md) for every implementation milestone, starting with M1. Each behavior starts with a Given/When/Then scenario that fails. Every change on the write or recovery path adds crash cases to the simulation. A bug fix starts with a failing test. A failing randomized test prints its seed and saves the storage trace needed to rebuild its crash state.

## Change workflow

- **ADR first, code second.** A design change lands as a `docs(adr): NNNN …` pull request, then the implementation pull request cites the issue and the ADR in its title, e.g. `fix(open): … (ADR 0073)` or `fix(keys): … (issue 154)`.
- **Split unrelated fixes** out of a large pull request into their own (as #209 was split out of #208).
- **CHANGELOG entries go under `## Unreleased`.** A release prep pull request (`make release VERSION=x.y.z`) dates the section; `scripts/release.sh` refuses a version with no section. The crates and the Go client share one version.
- **A change to the storage calls or their order** (a new write, flush or close frame) must update the syscall verifiers (`scripts/m1-verify-syscalls.py`, `scripts/m3-verify-roll-syscalls.py`) and recapture their traces in `scripts/fixtures/` from the new code. This broke CI after ADR 0071 more than once.
- **A change on the writer's hot path** needs an `m1-compare` capture of `main` against the head, judged by the rule in [ADR 0072](docs/decisions/0072-a-simulator-drives-the-log-through-public-storage-a-clock-and-steps.md). Small costs count: one `Arc` clone per request was a regression.

## Evidence

- **Raw run output never goes in the repository.** Benchmark and capture scripts write logs, traces, TSVs and build output to a scratch directory outside `docs/evidence/`; `docs/evidence/.gitignore` refuses anything but `.md`, `.sh` and `.py`.
- **Commit one record per investigation:** a `README.md` that states the question, the host (CPU, drive model and firmware), the date, the commits measured, the numbers it relies on as a table, and the verdict. Commit the driver script beside it if one produced the run.
- **Add a row to [docs/evidence/README.md](docs/evidence/README.md)** for every new record, and update the row when a later run changes the verdict.
- **A verdict names the host it holds on.** Hosted and container runs do not settle a latency bound; the owner decides when a hosted miss is accepted. Before citing a benchmark, check that it reaches the changed code (an empty-log benchmark never ran the #194 open-time fix).
- Older records cite their raw files in the frozen [segment-log-evidence](https://github.com/ironflowx/segment-log-evidence) archive. Do not add to it, and do not commit raw files here: the history was rewritten once to remove them.

## Build and test

Toolchain: pinned in `rust-toolchain.toml`. Edition 2024.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`make check` runs those three. CI (`.github/workflows/ci.yml`) runs more on Linux and macOS; run what your change touches before you push:

```sh
SEGMENT_LOG_TEST_ROLL_BYTES=65 cargo test --workspace    # also 256: every scenario across rolls
cargo clippy --workspace --all-targets --features segment-log-core/simulation -- -D warnings
cargo test --workspace --features segment-log-core/simulation
python3 -m unittest discover -s scripts -p 'test_m*.py'  # syscall verifiers and evidence scripts
```

CI also runs the MSRV build, `cargo-semver-checks` against the last release tag, the Go client's conformance tests against the server (`clients/go`: `gofmt`, `go vet`, `go test` with `SEGMENT_LOG_SERVER` set), and the musl footprint check.

Real-storage tests run under a 10 s `Deadline` watchdog that aborts the whole test process. A scenario that needs longer in a debug build on a slow runner gets its own deadline (#203).

## Writing

- Docs use short, active sentences, with one meaning for each word (as in the glossary).
- Comments say why, not what. A comment states a constraint or an invariant that the code cannot show.
- Every release updates [CHANGELOG.md](CHANGELOG.md): API breaks with a migration note, format version bumps, and the protocol versions it speaks ([ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md)).
