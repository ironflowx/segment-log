# M1 gate

M1 passed this gate on 10 November 2026 ([completion record](completion.md)). It holds what [testing.md](../../architecture/testing.md) and [acceptance-tests.md](../../acceptance-tests.md) said about M1 until 2026-12-09. It is history, not a rule for new work. The cases it names are defined in testing.md, and "the benchmark section below" is a section of that file.

## M1 completion gate

All of the following evidence is required:

1. Repository format, lint and correctness checks pass on Linux and macOS. M1 tests cover simulated `Kill`, `PowerLoss` and `PowerLossTorn`, real-process `SIGKILL`, I/O fault injection, durable recovery, one-writer locking, expected revisions, retry rules and admission limits. The oracle and M1 cases below define the required behavior. Later-milestone cases are required only from their stated milestone. Full model-based verification remains M2.
2. A Linux syscall trace shows exactly one `fdatasync` for each new committed group. Identify initialization and recovery syncs separately. A fully deduplicated retry adds no group or flush solely for that retry. Record the command, toolchain and trace used to verify the calls.
3. Directory-sync checks succeed on Linux and macOS during log creation and recovery, using the actual storage implementation. Record the commands and results. These checks verify the calls used by the library; they do not certify a deployment's storage contract. [ADR 0032](../../decisions/0032-qualify-deployment-storage-before-m6.md) keeps actual-stack qualification as a pre-M7 requirement under PRD item 3 ([ADR 0056](../../decisions/0056-m6-builds-the-server-m7-validates-the-guest-deployment.md)).
4. A reproducible Linux core benchmark report is saved in `docs/`. It includes the commands, workload parameters, actual hardware and software conditions, and applicable measurements in the benchmark section below. Record deviations from target conditions and do not claim a target passed under different conditions. Report seeds or other parameters needed to reproduce randomized workloads.

Correctness or durability failures block completion. Missing evidence, omitted applicable measurements or an unreproducible report also block completion. Missed provisional M1 performance targets are explicit findings in the report, not completion blockers. The completion record links the test results, syscall and directory-sync evidence, and benchmark report. This gate defines the required evidence. The [completion record](completion.md) holds it for the tree that passed.

Footer-based open-time and seal targets belong to M4, and server footprint and socket measurements wait for M6, and the guest benchmark for M7. An M1 report marks these later-feature metrics as not applicable. Existing later-milestone gates remain unchanged.

Waiting cursors remain above the core under [ADR 0035](../../decisions/0035-waiting-cursors-belong-above-the-core.md). M1 verifies watermark and bounded-read durability, plus per-submit `Pending::wait` outcomes. It adds no native watermark-wait API or waiting-cursor implementation to this gate. Any future wrapper is tested at its consumer boundary.

## M1 acceptance coverage

The directed M1 scenarios and threaded seeded trace oracle now cover the applicable
M1 cases. The [slice 9 audit](slice9.md#coverage-audit) lists the
evidence for each former Partial row and distinguishes fixed synthetic boundaries
from generated workloads. The oracle saves caller and reader ledgers with storage
traces and reruns recovery without replaying thread scheduling. Full model-based
verification remains M2. Rolling, sealed segments, footers, locators and read-only
open retain their later gates. The [completion record](completion.md)
holds the M1 completion artifacts.

| Group | Requirements or invariants | Scenario cases | Status |
| --- | --- | --- | --- |
| M1-SIMULATOR | [ADR 0014](../../decisions/0014-crash-testing-strategy.md) | `SIM-MODEL`, `SIM-CONFORMANCE` | Implemented |
| M1-CODEC | R7, R16–R17 | `CODEC-GROUP` | Implemented |
| M1-DURABILITY | R2–R4, R18–R19; I1–I3 | `ORACLE-1`, `ORACLE-8`, `ORACLE-9`, `GROUP-FORMATION`, `ACK-DELIVERY`, `READ-BOUNDED` | Implemented |
| M1-ATOMICITY | R1, R3, R7–R8; I4–I6 | `ORACLE-2`, `ORACLE-3`, `ORACLE-10` | Implemented |
| M1-RECOVERY | R8, R14, R16–R17; I2–I6 | `ORACLE-1`–`ORACLE-5`, `RECOVERY-FIXTURES`, `OPEN-FAULTS` | Implemented |
| M1-COUNTERS | [ADR 0041](../../decisions/0041-counter-exhaustion-refuses-without-poisoning.md) | `COUNTER-EXHAUSTION` | Implemented |
| M1-REVISIONS | R9, R11–R12 | `REV-EXPECTED`, `REV-NO-OFFSET` | Implemented |
| M1-RETRY-CLASSIFICATION | R1, R10, R12 | `KEY-REPEATED`, `KEY-SCOPE`, `KEY-CONFLICT`, `KEY-PARTIAL`, `RETRY-REGROUPED` | Implemented |
| M1-PENDING-RETRIES | R4, R10, R12; I1 | `RETRY-PENDING`, `RETRY-PENDING-FAIL`, `RETRY-REGROUPED-FAIL`, `ANSWER-TIMING` | Implemented |
| M1-UNKNOWN-OUTCOMES | R1, R10–R12 | `ORACLE-4`, `RETRY-UNKNOWN-1`–`RETRY-UNKNOWN-8`, `KEY-CONFLICT-CRASH`, `KEY-PARTIAL-CRASH` | Implemented |
| M1-ADMISSION | R5 | `OPT-DEFAULTS`, `ADM-PRECEDENCE`, `ADM-BUDGETS`, `ADM-SIZE`, `ADM-RESERVATION`, `ADM-CHARGE` | Implemented |
| M1-POISON | R6; I10 | `ORACLE-7`, `POISON-LOOKUP` | Implemented |
| M1-OPEN-BOUNDARIES | R14, R16–R17; I8 | `OPT-VALIDATION`, `OPEN-DIR`, `OPEN-LAYOUT`, `ORACLE-11` | Implemented |
| M1-REOPEN-HISTORY | R13, R18–R19, R22; I9 | `ORACLE-12`, `KEY-LIFETIME`, `HISTORY` | Implemented |
| M1-DROP | R4, R16; I8 | `DROP` | Implemented |
| M1-PROCESS-CRASH | R4, R8, R14, R16 | `PROC-SIGKILL` | Implemented |

Passing these scenarios does not replace the completion artifacts below.

## Start M1

Build the simulated storage, its self-tests and the first scenario together. The first scenario is the example under [Write scenarios as Rust tests](../../acceptance-tests.md#write-scenarios-as-rust-tests). It needs the minimal open, append, wait, read and watermark path, and `Empty` at revision 0. It also checks that the group makes exactly one data flush.

Then add slices in dependency order:

1. Crash and reopen after an ack under each simulated crash mode. The record keeps its offset, revision, stream, key and payload. A `PowerLoss` right after reopen gives the same log. Add the hand-made recovery fixtures and the faults during open.
2. Expected revisions and whole-submit rejection, including a rejected revision that uses no offset.
3. Key classification against durable records: repeated keys, key scope, conflicts, mixed submits and fully matching retries.
4. The same classification against pending records, then pending and regrouped retries that wait for durability.
5. Admission: options, precedence, budgets, size refusals, charges and reservation lifetime.
6. Poisoning and lookup failures, then `Drop`.
7. Open boundaries and locking, then the real-process harness.
8. The randomized trace oracle across all groups, and its scheduled long run.

Keep roll, sealing, `LogReader` and transport behavior in their [assigned milestones](../../prd.md#milestones).
