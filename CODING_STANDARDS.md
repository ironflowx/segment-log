# Coding standards

For the reviewer of a change. CI already enforces format, clippy, the tests, case IDs and semver, so spend the review on what it cannot see.

## Sources

Check the diff against each source it touches. A finding names the source and the line it breaks.

- [CLAUDE.md](CLAUDE.md): Rules and Change workflow.
- [overview.md](docs/architecture/overview.md): invariants I1–I10, and the steps and flowcharts of open, commit, roll and seal. A change to a step changes its flowchart too.
- [acceptance-tests.md](docs/acceptance-tests.md): the shape of a scenario and where it goes.
- [testing.md](docs/architecture/testing.md): the crash model and the meaning of each case ID.
- [api.md](docs/architecture/api.md), [format.md](docs/architecture/format.md), [protocol.md](docs/architecture/protocol.md): the only sources for signatures and defaults, widths, and messages.
- [decisions/README.md](docs/decisions/README.md): when a change needs an ADR. [ADR 0064](docs/decisions/0064-the-0-1-compatibility-promise.md) holds the compatibility rules.
- [evidence/README.md](docs/evidence/README.md): the rules for a record.
- [glossary.md](docs/glossary.md): one meaning for each term, in docs, comments and names.

## Promises agree with the ADRs

A promise is a statement of what the log does: a step in overview.md, an outcome in api.md or protocol.md, a fault in testing.md's crash model, or a new result that a caller can see. A diff can break an ADR without touching any file the ADR names.

For each promise the diff adds or changes, search `docs/decisions` for its subject: the trait, the error, the step, the kind of fault. Read the matches. In the review, list each promise with the ADRs that speak about it, or "none". A promise that says more or less than its ADR needs a new ADR or an amendment before the change merges.

Example: #245 made a short read fail open with `Io`. ADR 0072 said a storage that breaks its contract gets only the CRC checks. The first review read the ADR rules but not ADR 0072, and missed it. ADR 0076 settled it.

## Scenarios assert what they say

Compare each `Then` line with the assertions under it. A `Then` that says a record is readable needs a read, not a watermark. An expected error names its kind, not only its variant.

## Writing

- Docs use short, active sentences.
- A comment says why: a constraint or an invariant that the code cannot show.
