use super::*;

#[derive(Default)]
struct Metrics {
    groups: Vec<(u64, u64)>,
    flushes: usize,
    flush_ns: Vec<u64>,
    directories: Vec<PathBuf>,
    timings: std::collections::BTreeMap<String, (u64, u64)>,
}
pub(super) struct Measured {
    real: Clocked<Real>,
    verbose: bool,
    metrics: Mutex<Metrics>,
}
/// A storage with the system clock, as `SegmentLog::open` pairs them.
pub(super) struct Clocked<S>(pub S, crate::clock::System);
impl<S> Clocked<S> {
    pub(super) fn new(storage: S) -> Self {
        Self(storage, crate::clock::System::new())
    }
}
impl<S: Storage> Storage for Clocked<S> {
    fn call(&self, call: Call) -> io::Result<Value> {
        self.0.call(call)
    }
    fn lock(&self, path: &Path) -> io::Result<Box<dyn Lock>> {
        self.0.lock(path)
    }
}
impl<S: Send + Sync> crate::clock::Clock for Clocked<S> {
    fn monotonic(&self) -> Duration {
        self.1.monotonic()
    }
    fn wall_millis(&self) -> u64 {
        self.1.wall_millis()
    }
}
impl crate::clock::Clock for Measured {
    fn monotonic(&self) -> Duration {
        self.real.monotonic()
    }
    fn wall_millis(&self) -> u64 {
        self.real.wall_millis()
    }
}
impl Measured {
    pub(super) fn new(verbose: bool) -> Self {
        Self {
            real: Clocked::new(Real::default()),
            verbose,
            metrics: Mutex::new(Metrics::default()),
        }
    }
    pub(super) fn groups(&self) -> Vec<(u64, u64)> {
        self.metrics.lock().unwrap().groups.clone()
    }
    pub(super) fn group_flushes(&self) -> usize {
        self.metrics.lock().unwrap().flushes
    }
    /// How long each successful group flush took, in the order of the groups.
    pub(super) fn group_flush_ns(&self) -> Vec<u64> {
        self.metrics.lock().unwrap().flush_ns.clone()
    }
    pub(super) fn assert_directories(&self, path: &Path, log: usize, parent: usize) {
        let metrics = self.metrics.lock().unwrap();
        assert_eq!(
            metrics.directories.iter().filter(|p| *p == path).count(),
            log
        );
        assert_eq!(
            metrics
                .directories
                .iter()
                .filter(|p| *p == path.parent().unwrap())
                .count(),
            parent
        );
    }
    /// How many calls of one kind ran, and their summed time.
    pub(super) fn timing(&self, kind: &str) -> (u64, u64) {
        let metrics = self.metrics.lock().unwrap();
        metrics.timings.get(kind).copied().unwrap_or_default()
    }
    pub(super) fn report(&self) {
        for (kind, (count, ns)) in &self.metrics.lock().unwrap().timings {
            println!("STORAGE kind={kind} count={count} sum_ns={ns}");
        }
    }
}
impl Storage for Measured {
    fn call(&self, call: Call) -> io::Result<Value> {
        let name = match &call.op {
            Op::Append(_) => "Append",
            Op::SyncData => "SyncData",
            Op::SyncAll => "SyncAll",
            Op::SyncDir => "SyncDir",
            Op::Read(..) => "Read",
            _ => "Other",
        };
        let kind = format!("{:?}.{name}", call.purpose);
        let path = call.path.clone();
        let group = match &call.op {
            Op::Append(bytes) if call.purpose == Purpose::Group => Some((
                u32::from_le_bytes(bytes[28..32].try_into().unwrap()) as u64,
                bytes.len() as u64,
            )),
            _ => None,
        };
        let now = Instant::now();
        let result = self.real.call(call);
        let ns = now.elapsed().as_nanos() as u64;
        if self.verbose && matches!(name, "SyncData" | "SyncAll" | "SyncDir") {
            eprintln!(
                "STORAGE {kind} path={} result={:?}",
                path.display(),
                result.as_ref().map(|_| ())
            );
        }
        let mut metrics = self.metrics.lock().unwrap();
        let timing = metrics.timings.entry(kind.clone()).or_default();
        timing.0 += 1;
        timing.1 += ns;
        if result.is_ok() {
            if let Some(group) = group {
                metrics.groups.push(group);
            }
            if kind == "Group.SyncData" {
                metrics.flushes += 1;
                metrics.flush_ns.push(ns);
            }
            if name == "SyncDir" {
                metrics.directories.push(path);
            }
        }
        result
    }
    fn lock(&self, path: &Path) -> io::Result<Box<dyn Lock>> {
        self.real.lock(path)
    }
}
