//! The log a server serves: the writer, or with `--read-only` a view of a sealed log that writes
//! nothing to the volume (ADR 0060).

use crate::protocol;
use segment_log_core::{
    AppendError, LogOffset, LogReader, Pending, PoisonCause, ReadError, Record, SealError,
    SegmentLog, StreamHead, Submit,
};

pub enum Log {
    Writer(SegmentLog),
    Reader(LogReader),
}

impl Log {
    /// A reader answers like a sealed log.
    pub fn append(&self, submit: Submit) -> Result<Pending, AppendError> {
        match self {
            Log::Writer(log) => log.append(submit),
            Log::Reader(_) => Err(AppendError::Sealed),
        }
    }

    /// The records for one `Read` answer, whose field bytes are within `frame_cap` unless there is
    /// only one record. [`protocol::fitting_records`] still cuts them, because the answer holds
    /// more for each record than its fields.
    pub fn read(
        &self,
        from: LogOffset,
        max: u32,
        frame_cap: usize,
    ) -> Result<Vec<Record>, ReadError> {
        let max = protocol::read_limit(max, frame_cap);
        match self {
            Log::Writer(log) => log.read_within(from, max, frame_cap),
            Log::Reader(log) => log.read_within(from, max, frame_cap),
        }
    }

    pub fn watermark(&self) -> LogOffset {
        match self {
            Log::Writer(log) => log.watermark(),
            Log::Reader(log) => log.watermark(),
        }
    }

    /// A reader has no writer to poison.
    pub fn poison_cause(&self) -> Option<PoisonCause> {
        match self {
            Log::Writer(log) => log.poison_cause(),
            Log::Reader(_) => None,
        }
    }

    pub fn stream_head(&self, stream: &[u8]) -> Option<StreamHead> {
        match self {
            Log::Writer(log) => log.stream_head(stream),
            Log::Reader(log) => log.stream_head(stream),
        }
    }

    /// Returns whether the server should stop. A writer's work ends with its seal (ADR 0058). A
    /// reader's log is already sealed, as a second seal call finds it, so the reader keeps
    /// serving: no client can stop it.
    pub fn seal(&self) -> Result<bool, SealError> {
        match self {
            Log::Writer(log) => log.seal().map(|()| true),
            Log::Reader(_) => Ok(false),
        }
    }
}
