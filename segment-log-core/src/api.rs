//! Public contracts are defined in [api.md](../../docs/architecture/api.md).
use crate::storage::Purpose;
use std::{error::Error, fmt, io, time::Duration};

pub type LogOffset = u64;
pub type Revision = u64;
pub struct Options {
    pub linger: Duration,
    pub group_byte_cap: usize,
    pub roll_bytes: u64,
    pub queue_capacity: usize,
    pub pending_byte_budget: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            linger: Duration::from_millis(1),
            group_byte_cap: 1024 * 1024,
            roll_bytes: 64 * 1024 * 1024,
            queue_capacity: 4096,
            pending_byte_budget: 16 * 1024 * 1024,
        }
    }
}
#[derive(Debug)]
pub struct Submit {
    pub records: Vec<NewRecord>,
}

#[derive(Debug)]
pub struct NewRecord {
    pub stream: Vec<u8>,
    pub expected: ExpectedRevision,
    pub key: Option<Vec<u8>>,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub enum ExpectedRevision {
    Empty,
    At(Revision),
}

#[derive(Debug)]
pub struct Committed {
    pub records: Vec<Position>,
    pub deduplicated: bool,
}

#[derive(Debug)]
pub struct Position {
    pub offset: LogOffset,
    pub revision: Revision,
}

#[derive(Debug)]
pub struct Record {
    pub offset: LogOffset,
    pub stream: Vec<u8>,
    pub revision: Revision,
    pub key: Option<Vec<u8>>,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub struct StreamHead {
    pub revision: Revision,
    pub offset: LogOffset,
}

#[derive(Debug)]
pub enum AppendError {
    Full,
    TooLarge,
    Invalid(&'static str),
    Sealed,
    Poisoned,
}

#[derive(Debug)]
pub enum CommitError {
    Exhausted,
    WrongRevision {
        index: usize,
        actual: Option<Revision>,
    },
    KeyConflict {
        index: usize,
    },
    PartialRetry,
    Indeterminate,
    Poisoned,
}

#[derive(Debug)]
pub enum OpenError {
    Exhausted,
    Locked,
    InvalidOptions(&'static str),
    Corrupt { segment: LogOffset, position: u64 },
    LogIdMismatch { segment: LogOffset },
    Gap { segment: LogOffset },
    NotSealed,
    UnsupportedVersion(u16),
    Io(io::Error),
}

#[derive(Debug)]
pub enum ReadError {
    Corrupt { segment: LogOffset, position: u64 },
    Io(io::Error),
}

#[derive(Debug)]
pub enum SealError {
    Poisoned,
}

/// Why the writer is poisoned: the first failure that it saw (ADR 0079).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoisonCause {
    /// A storage call failed, or the sealer thread did not start, which has purpose `Roll`.
    /// `code` is the OS error code, if the error has one.
    Io {
        purpose: Purpose,
        kind: io::ErrorKind,
        code: Option<i32>,
    },
    /// A key lookup found damage. `position` is the start of the damaged group frame or key index
    /// page.
    Corrupt { segment: LogOffset, position: u64 },
    /// The writer, the sealer or a step of a `SteppedLog` panicked.
    Panicked,
}

impl PoisonCause {
    /// For `map_err` on the storage calls of one purpose.
    pub(crate) fn io(purpose: Purpose) -> impl Fn(io::Error) -> Self {
        move |error| Self::Io {
            purpose,
            kind: error.kind(),
            code: error.raw_os_error(),
        }
    }
}

impl fmt::Display for AppendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => f.write_str("the log's queue or pending byte budget is full"),
            Self::TooLarge => {
                f.write_str("the submit is larger than a group or the pending byte budget")
            }
            Self::Invalid(reason) => write!(f, "invalid submit: {reason}"),
            Self::Sealed => f.write_str("the log is sealed"),
            Self::Poisoned => f.write_str(POISONED),
        }
    }
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exhausted => {
                f.write_str("the submit needs more offsets or revisions than are left")
            }
            Self::WrongRevision { index, actual } => {
                write!(f, "record {index} expects another revision: its stream ")?;
                match actual {
                    Some(revision) => write!(f, "is at {revision}"),
                    None => f.write_str("has no records"),
                }
            }
            Self::KeyConflict { index } => write!(
                f,
                "record {index} reuses a key with another stream or payload"
            ),
            Self::PartialRetry => f.write_str("the submit mixes retried records with other ones"),
            Self::Indeterminate => {
                f.write_str("the writer failed, and the submit may or may not be durable")
            }
            Self::Poisoned => f.write_str(POISONED),
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exhausted => f.write_str("the log has no writer epoch left"),
            Self::Locked => f.write_str("another process or handle holds the log's lock"),
            Self::InvalidOptions(reason) => write!(f, "invalid options: {reason}"),
            Self::Corrupt { segment, position } => corrupt(f, *segment, *position),
            Self::LogIdMismatch { segment } => {
                write!(f, "segment {segment} has another log's id")
            }
            Self::Gap { segment } => {
                write!(
                    f,
                    "segment {segment} does not start where the records before it end"
                )
            }
            Self::NotSealed => f.write_str("the log is not sealed"),
            Self::UnsupportedVersion(version) => {
                write!(
                    f,
                    "a segment has format version {version}, which this build cannot read"
                )
            }
            Self::Io(_) => f.write_str(IO),
        }
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Corrupt { segment, position } => corrupt(f, *segment, *position),
            Self::Io(_) => f.write_str(IO),
        }
    }
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Poisoned => f.write_str(POISONED),
        }
    }
}

impl fmt::Display for PoisonCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                purpose,
                kind,
                code,
            } => {
                let error = code.map_or_else(|| (*kind).into(), io::Error::from_raw_os_error);
                write!(f, "{purpose:?}: {error}")
            }
            Self::Corrupt { segment, position } => {
                write!(f, "damage in segment {segment} at position {position}")
            }
            Self::Panicked => f.write_str("a thread panicked"),
        }
    }
}

const POISONED: &str = "the writer stopped after a failure; reopen the log";
// The I/O error itself is the source, so a caller that prints the chain prints it once.
const IO: &str = "an I/O error";

fn corrupt(f: &mut fmt::Formatter<'_>, segment: LogOffset, position: u64) -> fmt::Result {
    write!(f, "segment {segment} is corrupt at byte {position}")
}

impl Error for AppendError {}
impl Error for CommitError {}
impl Error for SealError {}

impl Error for OpenError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl Error for ReadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
