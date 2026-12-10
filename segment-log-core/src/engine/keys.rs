use super::*;
use survey::ReadOnly;
mod key_map;
mod log_filter;
pub(super) use key_map::KeyMap;
pub(crate) use log_filter::Mode as LogFilterMode;
use log_filter::{Builder, LogFilter};

pub(super) struct Keys {
    hash: KeyHash,
    active: KeyMap,
    /// The rolled segment whose closing run is not durable yet (ADR 0061, rule 5).
    pending: Option<PendingKeys>,
    sealed: Vec<Arc<SealedKeys>>,
    log: Option<Arc<LogFilter>>,
    builder: Option<Builder>,
}

/// A staged key's position is the current group's frame position, which no durable frame has.
#[derive(Clone, Copy, Debug)]
pub(super) struct ActiveKey {
    pub position: u32,
    pub record: u32,
}

pub(super) struct SealedKeys {
    base: u64,
    next: u64,
    filter_at: u64,
    pages_at: u64,
    filter: codec::KeyFilter,
}

/// The fewest bytes a keyed record entry takes in a group frame: its 16-byte header and one key
/// byte (format.md, group record entry).
const MIN_KEYED_ENTRY: u64 = 17;

struct PendingKeys {
    base: u64,
    next: u64,
    filter_at: u64,
    keys: Arc<KeyMap>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SealedSummary {
    pub base: u64,
    pub next: u64,
    pub filter_at: u64,
    pub footer_at: u64,
}

#[derive(Clone)]
pub(super) struct KeyHash {
    log_id: codec::LogId,
    #[cfg(test)]
    forced: BTreeMap<Vec<u8>, u64>,
}

pub(super) struct Staged<'a> {
    pub position: u64,
    pub base: u64,
    pub requests: &'a [Request],
    /// Request and record index of each staged record, by offset past `base`.
    pub origins: &'a [(usize, usize)],
    pub assigned: &'a [Revision],
}

pub(super) enum Classification {
    New,
    DurableRetry(Vec<Position>),
    PendingRetry(Vec<Position>),
    Rejected(CommitError),
    LookupFailure(PoisonCause),
}

struct Original {
    position: Position,
    pending: bool,
    same: bool,
}

impl KeyHash {
    pub(super) fn new(log_id: codec::LogId) -> Self {
        Self {
            log_id,
            #[cfg(test)]
            forced: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn forcing(self, forced: BTreeMap<Vec<u8>, u64>) -> Self {
        Self { forced, ..self }
    }

    /// The key index entries of a segment's keyed records, as a roll writes them.
    pub(super) fn entries(&self, keys: &KeyMap) -> Vec<codec::KeyEntry> {
        keys.iter()
            .map(|(key, at)| codec::KeyEntry {
                hash: self.of(key),
                position: at.position,
                record: at.record,
            })
            .collect()
    }

    fn of(&self, key: &[u8]) -> u64 {
        #[cfg(test)]
        if let Some(&hash) = self.forced.get(key) {
            return hash;
        }
        self.log_id.key_hash(key)
    }
}

impl SealedKeys {
    /// Runs are consecutive and joined in order, so the first failure in segment order is the
    /// error that a load in one thread would give.
    pub(super) fn load_all(
        storage: &ReadOnly<'_>,
        dir: &Path,
        log_id: &codec::LogId,
        summaries: &[SealedSummary],
        parallel: bool,
    ) -> Result<Vec<Self>, OpenError> {
        let load_run = |run: &[SealedSummary]| {
            run.iter()
                .map(|&summary| Self::load(storage, dir, log_id, summary))
                .collect::<Result<Vec<_>, _>>()
        };
        // A stepped log loads on the caller's thread, so that a seed fixes the order (ADR 0072).
        let threads = match parallel {
            true => thread::available_parallelism().map_or(1, |n| n.get()),
            false => 1,
        }
        .min(summaries.len());
        if threads <= 1 {
            return load_run(summaries);
        }
        thread::scope(|scope| {
            let loads: Vec<_> = summaries
                .chunks(summaries.len().div_ceil(threads))
                .map(|run| {
                    thread::Builder::new()
                        .name("segment-log-open".into())
                        .spawn_scoped(scope, move || load_run(run))
                })
                .collect();
            let finished: Vec<_> = loads
                .into_iter()
                .map(|load| load.map(|handle| handle.join()))
                .collect();
            let mut keys = Vec::with_capacity(summaries.len());
            for run in finished {
                match run? {
                    Ok(run) => keys.extend(run?),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            Ok(keys)
        })
    }

    fn load(
        storage: &ReadOnly<'_>,
        dir: &Path,
        log_id: &codec::LogId,
        summary: SealedSummary,
    ) -> Result<Self, OpenError> {
        let corrupt = || OpenError::Corrupt {
            segment: summary.base,
            position: summary.filter_at,
        };
        let path = segment_path(dir, summary.base);
        let bytes = storage
            .frame(
                &path,
                Purpose::KeyFilter,
                summary.filter_at,
                summary.footer_at,
            )?
            .ok_or_else(corrupt)?;
        let keys = Self::decode(summary, log_id, &bytes).ok_or_else(corrupt)?;
        let pages = (keys.filter.count() as usize).div_ceil(codec::PAGE_ENTRIES);
        let aligned = pages == 0 || keys.pages_at % codec::PAGE_SIZE as u64 == 0;
        if !aligned || keys.pages_at + (codec::PAGE_SIZE * pages) as u64 != summary.footer_at {
            return Err(corrupt());
        }
        Ok(keys)
    }

    pub(super) fn written(summary: SealedSummary, log_id: &codec::LogId, filter: &[u8]) -> Self {
        Self::decode(summary, log_id, filter).expect("the writer encodes a valid key filter")
    }

    fn decode(summary: SealedSummary, log_id: &codec::LogId, bytes: &[u8]) -> Option<Self> {
        let frame = codec::decode(log_id, bytes).ok()?;
        let codec::Body::KeyFilter(filter) = frame.body else {
            return None;
        };
        (frame.base_offset == summary.next).then(|| Self {
            base: summary.base,
            next: summary.next,
            filter_at: summary.filter_at,
            pages_at: summary.filter_at + (bytes.len() + 8 + codec::BODY_HEADER_LEN) as u64,
            filter,
        })
    }

    fn find(
        &self,
        storage: &dyn Storage,
        dir: &Path,
        log_id: &codec::LogId,
        hash: u64,
        incoming: &NewRecord,
    ) -> Result<Option<Original>, PoisonCause> {
        let path = segment_path(dir, self.base);
        for page in self.filter.index_pages(hash) {
            let at = self.pages_at + (codec::PAGE_SIZE * page) as u64;
            let bytes = read_exact(storage, &path, Purpose::KeyIndex, at, codec::PAGE_SIZE)
                .map_err(PoisonCause::io(Purpose::KeyIndex))?;
            let damaged = PoisonCause::Corrupt {
                segment: self.base,
                position: at,
            };
            let entries = codec::decode_page(
                log_id,
                self.base,
                &bytes,
                page,
                self.filter.count(),
                self.filter.fence(page),
            )
            .map_err(|_| damaged)?;
            for entry in entries.iter().filter(|entry| entry.hash == hash) {
                // No group frame starts there, so the page is what is damaged.
                if !(codec::HEADER_LEN as u64..self.filter_at).contains(&entry.position.into()) {
                    return Err(damaged);
                }
                let at = Recorded {
                    base: self.base,
                    next: self.next,
                    groups_end: self.filter_at,
                    position: entry.position,
                    record: entry.record,
                };
                if let Some(original) = at.compare(storage, &path, log_id, incoming)? {
                    return Ok(Some(original));
                }
            }
        }
        Ok(None)
    }
}

/// A record that a key names in a segment whose group frames end at `groups_end`.
struct Recorded {
    base: u64,
    next: u64,
    groups_end: u64,
    position: u32,
    record: u32,
}

impl Recorded {
    /// `None` when the record holds another key, which a shared hash allows.
    fn compare(
        &self,
        storage: &dyn Storage,
        path: &Path,
        log_id: &codec::LogId,
        incoming: &NewRecord,
    ) -> Result<Option<Original>, PoisonCause> {
        let frame = ReadOnly::new(storage)
            .frame(
                path,
                Purpose::Lookup,
                u64::from(self.position),
                self.groups_end,
            )
            .map_err(PoisonCause::io(Purpose::Lookup))?
            .ok_or(self.damaged())?;
        let group = codec::decode(log_id, &frame)
            .ok()
            .and_then(codec::Frame::into_group)
            .filter(|group| {
                group.base_offset >= self.base
                    && group.base_offset + group.entries.len() as u64 <= self.next
            })
            .ok_or(self.damaged())?;
        compare(&group, self.record, incoming, self.damaged())
    }

    fn damaged(&self) -> PoisonCause {
        PoisonCause::Corrupt {
            segment: self.base,
            position: u64::from(self.position),
        }
    }
}

fn compare(
    group: &codec::Group<'_>,
    record: u32,
    incoming: &NewRecord,
    damaged: PoisonCause,
) -> Result<Option<Original>, PoisonCause> {
    let entry = group.entries.get(record as usize).ok_or(damaged)?;
    if entry.key != incoming.key.as_deref() {
        return Ok(None);
    }
    Ok(Some(Original {
        position: Position {
            offset: group.base_offset + u64::from(record),
            revision: entry.revision,
        },
        pending: false,
        same: entry.stream == incoming.stream && entry.payload == incoming.payload,
    }))
}

impl Keys {
    pub(super) fn new(
        hash: KeyHash,
        mut active: KeyMap,
        sealed: Vec<SealedKeys>,
        roll_bytes: u64,
    ) -> Self {
        // As at a roll: sized for the newest sealed segment's keys, the first segment after open
        // never rehashes them all on the writer at once. A log with no sealed segment has no hint.
        // That segment may have rolled under a larger roll size than this open's, so the hint is
        // capped by the keys this open's roll size can hold.
        let hint = sealed
            .iter()
            .max_by_key(|s| s.base)
            .map_or(0, |s| u64::from(s.filter.count()))
            .min(roll_bytes / MIN_KEYED_ENTRY);
        active.reserve((hint as usize).saturating_sub(active.len()));
        Self {
            hash,
            active,
            pending: None,
            sealed: sealed.into_iter().map(Arc::new).collect(),
            log: None,
            builder: None,
        }
    }

    /// Starts the log key filter's build over the sealed segments known now (ADR 0051).
    pub(super) fn start_building(&mut self, view: &View, mode: LogFilterMode) {
        self.builder = Builder::start(
            mode,
            view.log_id.clone(),
            view.storage.clone(),
            view.dir.clone(),
            self.sealed.clone(),
        );
        self.refresh();
    }

    /// Takes the builder's newest filter. Any filter it hands over gives the same answers, so the
    /// writer takes it whenever it is between lookups.
    pub(super) fn refresh(&mut self) {
        if let Some(filter) = self.builder.as_mut().and_then(Builder::ready) {
            self.log = Some(filter);
        }
    }

    /// A key filter step (ADR 0072). Reports whether it did work.
    #[cfg_attr(not(any(test, feature = "simulation")), allow(dead_code))]
    pub(super) fn step_builder(&mut self) -> bool {
        self.builder.as_mut().is_some_and(Builder::step)
    }

    /// A poisoned writer looks up no key again, so its builder has nothing left to serve.
    pub(super) fn stop_building(&mut self) {
        self.builder = None;
    }

    pub(super) fn stage(&mut self, submit: &Submit, position: u64, first: usize) {
        for (i, record) in submit.records.iter().enumerate() {
            if let Some(key) = &record.key {
                self.active.insert(
                    key,
                    ActiveKey {
                        position: position as u32,
                        record: (first + i) as u32,
                    },
                );
            }
        }
    }

    pub(super) fn keyed(&self) -> usize {
        self.active.len()
    }

    pub(super) fn hash(&self) -> KeyHash {
        self.hash.clone()
    }

    /// Starts a roll: the active map becomes the pending segment's, which lookups keep probing
    /// until its closing run is durable. Returns the map for the sealer.
    pub(super) fn roll(&mut self, base: u64, next: u64, filter_at: u64) -> Arc<KeyMap> {
        debug_assert!(self.pending.is_none(), "one closing run pends at a time");
        // The next segment likely holds as many keys; sized now, it never rehashes them all on the
        // writer at once.
        let next_map = KeyMap::sized_like(&self.active);
        let keys = Arc::new(std::mem::replace(&mut self.active, next_map));
        self.pending = Some(PendingKeys {
            base,
            next,
            filter_at,
            keys: keys.clone(),
        });
        keys
    }

    /// Ends a roll once its closing run is durable. Returns the pending map, so that the writer
    /// can free it off its thread.
    pub(super) fn sealed(&mut self, sealed: SealedKeys) -> Option<Arc<KeyMap>> {
        let sealed = Arc::new(sealed);
        if let Some(builder) = &mut self.builder {
            builder.rolled(sealed.clone());
        }
        self.sealed.push(sealed);
        self.refresh();
        self.pending.take().map(|pending| pending.keys)
    }

    #[cfg(test)]
    pub(super) fn memory(&self) -> KeyMemory {
        KeyMemory {
            filter_bytes: self.sealed.iter().map(|s| s.filter.memory_bytes()).sum(),
            sealed_keys: self
                .sealed
                .iter()
                .map(|s| u64::from(s.filter.count()))
                .sum(),
            active_keys: self.active.len()
                + self
                    .pending
                    .as_ref()
                    .map_or(0, |pending| pending.keys.len()),
            log_filter_bytes: self.log.as_ref().map_or(0, |log| log.memory_bytes()),
            log_filter_covered: self.log.as_ref().map_or(0, |log| log.covered()),
        }
    }

    pub(super) fn classify(
        &self,
        view: &View,
        submit: &Submit,
        staged: &Staged<'_>,
    ) -> Classification {
        let mut positions = Vec::new();
        let mut has_pending = false;
        for (index, record) in submit.records.iter().enumerate() {
            let original = match self.find(view, record, staged) {
                Ok(Some(original)) => original,
                Ok(None) => continue,
                Err(cause) => return Classification::LookupFailure(cause),
            };
            if !original.same {
                return Classification::Rejected(CommitError::KeyConflict { index });
            }
            has_pending |= original.pending;
            if positions.is_empty() {
                positions = Vec::with_capacity(submit.records.len());
            }
            positions.push(original.position);
        }
        if positions.is_empty() {
            Classification::New
        } else if positions.len() == submit.records.len() {
            if has_pending {
                Classification::PendingRetry(positions)
            } else {
                Classification::DurableRetry(positions)
            }
        } else {
            Classification::Rejected(CommitError::PartialRetry)
        }
    }

    fn find(
        &self,
        view: &View,
        incoming: &NewRecord,
        staged: &Staged<'_>,
    ) -> Result<Option<Original>, PoisonCause> {
        let Some(key) = &incoming.key else {
            return Ok(None);
        };
        if let Some(ActiveKey { position, record }) = self.active.get(key) {
            if u64::from(position) == staged.position {
                let (request, index) = staged.origins[record as usize];
                let entry = &staged.requests[request].submit.records[index];
                return Ok(Some(Original {
                    position: Position {
                        offset: staged.base + u64::from(record),
                        revision: staged.assigned[record as usize],
                    },
                    pending: true,
                    same: entry.stream == incoming.stream && entry.payload == incoming.payload,
                }));
            }
            return active_record(view, position, record, incoming).map(Some);
        }
        if let Some(pending) = &self.pending
            && let Some(ActiveKey { position, record }) = pending.keys.get(key)
        {
            let at = Recorded {
                base: pending.base,
                next: pending.next,
                groups_end: pending.filter_at,
                position,
                record,
            };
            let path = segment_path(&view.dir, pending.base);
            return at
                .compare(view.storage.as_ref(), &path, &view.log_id, incoming)?
                .map(Some)
                .ok_or(at.damaged());
        }
        if self.sealed.is_empty() {
            return Ok(None);
        }
        let hash = self.hash.of(key);
        // The log filter answers for the oldest segments it covers. A "no" there skips their
        // segment filters, which a Bloom filter's lack of false negatives makes safe (ADR 0051).
        let covered = self.log.as_ref().map_or(0, |log| log.covered());
        let skip = if covered > 0 && !self.log.as_ref().unwrap().may_contain(hash) {
            covered
        } else {
            0
        };
        let probed = &self.sealed[skip..];
        // Each probe below misses the caches, because the filters together are far larger, and
        // its early exit would take those misses one after another. Loading every filter's line
        // first lets the misses overlap. `black_box` keeps the loads, whose values nothing uses.
        std::hint::black_box(
            probed
                .iter()
                .fold(0, |lines, segment| lines ^ segment.filter.touch(hash)),
        );
        for segment in probed.iter().rev() {
            if segment.filter.may_contain(hash)
                && let Some(original) = segment.find(
                    view.storage.as_ref(),
                    &view.dir,
                    &view.log_id,
                    hash,
                    incoming,
                )?
            {
                return Ok(Some(original));
            }
        }
        Ok(None)
    }
}

fn active_record(
    view: &View,
    position: u32,
    record: u32,
    incoming: &NewRecord,
) -> Result<Original, PoisonCause> {
    let (base, span) = {
        let published = view.published.lock().unwrap();
        let spans = &published.newest.spans;
        let at = spans.binary_search_by_key(&u64::from(position), |span| span.position);
        (published.newest.base, at.map(|at| spans[at]))
    };
    let damaged = PoisonCause::Corrupt {
        segment: base,
        position: u64::from(position),
    };
    let span = span.map_err(|_| damaged)?;
    let bytes = read_exact(
        view.storage.as_ref(),
        &segment_path(&view.dir, base),
        Purpose::Lookup,
        span.position,
        span.length as usize,
    )
    .map_err(PoisonCause::io(Purpose::Lookup))?;
    let group = codec::decode(&view.log_id, &bytes)
        .ok()
        .and_then(codec::Frame::into_group)
        .filter(|group| {
            group.base_offset == span.base && group.entries.len() == span.count as usize
        })
        .ok_or(damaged)?;
    // The exact map names this key's record, so another key there is a damaged file.
    compare(&group, record, incoming, damaged)?.ok_or(damaged)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Issue 154: a map that grows from empty rehashes every key at once on the writer each time it
    // doubles, a stall of milliseconds at 8, 16 and 32 MiB into a segment.
    fn keyed(n: u32) -> KeyMap {
        let mut map = KeyMap::new();
        for record in 0..n {
            let at = ActiveKey {
                position: 0,
                record,
            };
            map.insert(&record.to_le_bytes(), at);
        }
        map
    }

    #[test]
    fn a_roll_sizes_the_next_map_for_as_many_keys_as_the_rolled_one() {
        let active = keyed(10_000);
        let mut keys = Keys::new(
            KeyHash::new(codec::LogId::new([7; 16])),
            active,
            Vec::new(),
            Options::default().roll_bytes,
        );
        keys.roll(0, 1, 1);
        assert!(keys.active.capacity() >= 10_000);
    }

    /// A sealed segment at `base` with `n` keys, as a roll leaves it.
    fn sealed(hash: &KeyHash, base: u64, n: u32) -> SealedKeys {
        let log_id = codec::LogId::new([7; 16]);
        let (next, filter_at) = (base + u64::from(n), codec::HEADER_LEN as u64);
        let mut entries = hash.entries(&keyed(n));
        let frames = codec::encode_key_frames(&log_id, base, 1, next, filter_at, &mut entries)
            .expect("the keys fit one key index");
        let summary = SealedSummary {
            base,
            next,
            filter_at,
            footer_at: filter_at + (frames.filter.len() + frames.index.len()) as u64,
        };
        SealedKeys::written(summary, &log_id, &frames.filter)
    }

    /// Given an older sealed segment with 10,000 keys, the newest with 2,000, and 10 recovered
    /// active keys (issue 154)
    /// When the log opens with the default roll size
    /// Then the active map keeps its 10 keys and has room for the newest segment's 2,000, not the
    /// older one's 10,000, so the first segment does not grow its map on the writer
    ///
    /// Cases: KEY-MEMORY
    #[test]
    fn open_sizes_the_active_map_for_the_newest_sealed_segments_keys() {
        let hash = KeyHash::new(codec::LogId::new([7; 16]));
        let sealed = vec![sealed(&hash, 0, 10_000), sealed(&hash, 10_000, 2_000)];
        let keys = Keys::new(hash, keyed(10), sealed, Options::default().roll_bytes);
        assert_eq!(keys.active.len(), 10);
        assert!((2_000..10_000).contains(&keys.active.capacity()));
    }

    /// Given a newest sealed segment with 10,000 keys, rolled under a larger roll size
    /// When the log opens with a roll size that holds at most 100 keyed record entries
    /// Then the active map has room for 100 keys, not 10,000: open does not hold memory for keys
    /// the active segment cannot reach
    ///
    /// Cases: KEY-MEMORY
    #[test]
    fn open_caps_the_active_map_hint_by_the_roll_size() {
        let hash = KeyHash::new(codec::LogId::new([7; 16]));
        let sealed = vec![sealed(&hash, 0, 10_000)];
        let roll_bytes = 100 * MIN_KEYED_ENTRY;
        let keys = Keys::new(hash, KeyMap::new(), sealed, roll_bytes);
        assert!((100..1_000).contains(&keys.active.capacity()));
    }
}
