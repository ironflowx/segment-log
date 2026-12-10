use super::*;
use survey::{Ending, ReadOnly};

/// Takes no lock and changes no file, so that it works on a read-only volume (ADR 0016).
pub struct LogReader {
    view: View,
}

impl fmt::Debug for LogReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogReader").finish_non_exhaustive()
    }
}

impl LogReader {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, OpenError> {
        Self::with_storage(dir.as_ref(), Arc::new(storage::real::Real::default()))
    }

    pub(crate) fn with_storage(dir: &Path, storage: Arc<dyn Storage>) -> Result<Self, OpenError> {
        Self::with_limits(dir, storage, Limits::default())
    }

    /// As a build with other limits; tests raise its format version and lower the rest.
    pub(crate) fn with_limits(
        dir: &Path,
        storage: Arc<dyn Storage>,
        limits: Limits,
    ) -> Result<Self, OpenError> {
        let reader = ReadOnly::new(storage.as_ref());
        let bases = survey::segment_bases(&reader, dir)?;
        let Some(&newest) = bases.last() else {
            return Err(OpenError::NotSealed);
        };
        // A seal is the last write to a log, so a torn header-only file means a roll that crashed.
        if survey::is_torn_header(&reader, dir, newest)? {
            return Err(OpenError::NotSealed);
        }
        let found = survey::survey(&reader, dir, &bases, keys::KeyHash::new, limits)?;
        let Ending::Sealed(_) = found.newest.ending else {
            return Err(OpenError::NotSealed);
        };
        Ok(Self {
            view: View {
                storage,
                dir: dir.to_owned(),
                log_id: found.log_id,
                published: Mutex::new(found.published),
                tables: Mutex::default(),
                held: Mutex::default(),
                read_window: limits.read_window,
            },
        })
    }

    /// Drops every kept frame table and bounds later ones by `bytes` instead of the budget.
    #[cfg(test)]
    pub(crate) fn set_frame_table_budget(&self, bytes: usize) {
        *self.view.tables.lock().unwrap() = view::Tables::with_budget(bytes);
    }

    pub fn watermark(&self) -> LogOffset {
        self.view.watermark()
    }

    pub fn read(&self, from: LogOffset, max: usize) -> Result<Vec<Record>, ReadError> {
        self.view.read(from, max)
    }

    /// As [`SegmentLog::read_within`].
    pub fn read_within(
        &self,
        from: LogOffset,
        max: usize,
        max_bytes: usize,
    ) -> Result<Vec<Record>, ReadError> {
        self.view.read_within(from, max, max_bytes)
    }

    pub fn stream_head(&self, stream: &[u8]) -> Option<StreamHead> {
        self.view.stream_head(stream)
    }
}
