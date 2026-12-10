use super::support::{bounded_by, fixtures::*, oracle, raw};
use crate::storage::{
    Call, Op, Purpose, Value,
    sim::{Crash, Event, Fault, Outcome},
};
use crate::*;
use std::{io, ops::Range, path::Path, sync::Arc, time::Duration};

/// What a wrong byte may cost, because a crash could have left the same bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Loss {
    Nothing,
    /// The last group, of this many records.
    LastGroup(usize),
    /// A sealed log opens for writing.
    Seal,
    LogId,
}

/// A log on storage before an open, with the records that it acknowledged.
struct Layout {
    name: &'static str,
    /// `None` is no log directory.
    segments: Option<Vec<(u64, Vec<u8>)>>,
    records: Vec<Record>,
    /// The bytes of the newest segment that nothing after them proves, and what they hold. Every
    /// other byte must cost nothing.
    unproven: Option<(Range<usize>, Loss)>,
}

/// The state of storage before an open, as the trace that replays it.
type Start = (u64, Vec<Event>);

/// A call that one open made.
struct Target {
    call: Call,
    /// How many equal calls that open made before this one.
    earlier: usize,
    outcome: Outcome,
}

fn layouts() -> Vec<Layout> {
    let header = |base| raw::header(raw::VERSION, base, 1);
    // The groups of one log, which differ in length and in their payloads.
    let first_group = || raw::group(1, 0, &[b"a", b"bc"]);
    let second_group = || raw::group(1, 2, &[b"def"]);
    let one = [header(0), first_group()].concat();
    let two = [one.clone(), second_group()].concat();
    let next = [header(2), second_group()].concat();
    let older = [raw::header(3, 0, 1), first_group()].concat();
    let rolled = raw::rolled(one.clone(), 1);
    let sealed = [two.clone(), raw::seal_run(&two, 1)].concat();
    let closed = [two.clone(), raw::close(1, 3)].concat();
    let torn_tail = [two.clone(), vec![0xff; 9]].concat();
    let last_one = Some((64..one.len(), Loss::LastGroup(2)));
    let last_two = Some((one.len()..two.len(), Loss::LastGroup(1)));
    let last_next = Some((64..next.len(), Loss::LastGroup(1)));
    let seal = Some((two.len()..sealed.len(), Loss::Seal));
    let log_id = Some((0..64, Loss::LogId));
    let layout = |name, records: usize, unproven, segments: &[(u64, &[u8])]| Layout {
        name,
        segments: Some(segments.iter().map(|&(b, s)| (b, s.to_vec())).collect()),
        records: [&b"a"[..], b"bc", b"def"][..records]
            .iter()
            .zip(0..)
            .map(|(payload, at)| stored(b"s", None, payload, at, at))
            .collect(),
        unproven,
    };
    vec![
        Layout {
            segments: None,
            ..layout("no log directory", 0, None, &[])
        },
        layout("header only", 0, log_id, &[(0, &header(0))]),
        layout("one unclosed group", 2, last_one.clone(), &[(0, &one)]),
        layout("two unclosed groups", 3, last_two.clone(), &[(0, &two)]),
        layout("groups and a close frame", 3, None, &[(0, &closed)]),
        layout("torn tail", 3, last_two, &[(0, &torn_tail)]),
        layout(
            "torn newest header",
            2,
            None,
            &[(0, &rolled), (2, &header(2)[..40])],
        ),
        layout(
            "rolled, newest header only",
            2,
            None,
            &[(0, &rolled), (2, &header(2))],
        ),
        layout(
            "rolled, newest with a group",
            3,
            last_next.clone(),
            &[(0, &rolled), (2, &next)],
        ),
        layout(
            "second-newest without its closing run",
            3,
            last_next,
            &[(0, &one), (2, &next)],
        ),
        layout(
            "newest ends in a roll's closing run",
            2,
            None,
            &[(0, &rolled)],
        ),
        layout("sealed log", 3, seal, &[(0, &sealed)]),
        layout("version 3 segment", 2, last_one, &[(0, &older)]),
    ]
}

impl Layout {
    fn start(&self) -> Start {
        let sim = Sim::new(240);
        if let Some(segments) = &self.segments {
            raw::install_segments(&sim, segments);
        }
        sim.trace()
    }

    fn sealed(&self) -> bool {
        matches!(self.unproven, Some((_, Loss::Seal)))
    }

    /// Whether `target` reads the newest segment that was there before the open.
    fn reads_newest(&self, target: &Target, purpose: Purpose) -> bool {
        let newest = self.segments.as_ref().and_then(|segments| segments.last());
        matches!(target.call.op, Op::Read(..))
            && target.call.purpose == purpose
            && newest.is_some_and(|(base, _)| target.call.path == Path::new(&raw::segment(*base)))
    }

    /// Whether `target` is the read that looks for a torn newest header, which open makes before
    /// it reads the headers.
    fn looks_for_torn_header(&self, target: &Target) -> bool {
        self.reads_newest(target, Purpose::Open) && target.earlier == 0
    }

    /// What a wrong byte `at` in the bytes that `target` returned may cost.
    fn allowed_loss(&self, target: &Target, at: usize) -> Loss {
        let (Some((unproven, loss)), Op::Read(position, _)) = (&self.unproven, &target.call.op)
        else {
            return Loss::Nothing;
        };
        let may_lose = match loss {
            Loss::LogId => self.looks_for_torn_header(target),
            // The scan.
            _ => self.reads_newest(target, Purpose::Recovery),
        };
        if may_lose && unproven.contains(&(*position as usize + at)) {
            *loss
        } else {
            Loss::Nothing
        }
    }

    /// Checks that `error` is one that `fault` at `target` may give.
    fn check_error(&self, error: &OpenError, target: &Target, fault: &Fault) {
        let kind = match fault {
            Fault::Corrupt(..) => {
                assert!(
                    matches!(error, OpenError::Corrupt { .. } | OpenError::Gap { .. }),
                    "{error:?}"
                );
                return;
            }
            Fault::Eof => io::ErrorKind::UnexpectedEof,
            Fault::NoSpace => io::ErrorKind::StorageFull,
            _ => io::ErrorKind::Other,
        };
        match error {
            OpenError::Io(error) => assert_eq!(error.kind(), kind),
            // Open reads each header without its length, so a short one is a bad one (ADR 0076).
            OpenError::Corrupt { position: 0, .. } => assert!(
                *fault == Fault::Eof
                    && target.call.purpose == Purpose::Open
                    && !self.looks_for_torn_header(target)
            ),
            _ => panic!("{error:?}"),
        }
    }

    /// Whether open changes a file before its last read: it creates a log that has no segment, and
    /// removes a torn newest header.
    fn changes_before_reads(&self) -> bool {
        self.segments
            .as_ref()
            .is_none_or(|segments| segments.iter().any(|(_, bytes)| bytes.len() < 64))
    }

    /// Checks a log that an open of this layout gave, when its storage was `sim`, and returns what
    /// it lost.
    fn check(&self, log: &SegmentLog, sim: &Sim) -> Loss {
        let kept = log.watermark() as usize;
        oracle::history(log, &self.records[..kept]);
        let Some(before) = &self.segments else {
            return Loss::Nothing;
        };
        let after = raw::segments(sim);
        // Open removes a newest segment with a torn header, so it is no segment's successor.
        let whole = before.iter().filter(|(_, bytes)| bytes.len() >= 64);
        oracle::sealed_unchanged(&whole.cloned().collect::<Vec<_>>(), &after);
        // Past the header, open only shortens or extends a segment that was there.
        for (base, bytes) in before {
            if let Some((_, now)) = after.iter().find(|(b, _)| b == base) {
                let mut frames = now.iter().zip(bytes).skip(64);
                assert!(frames.all(|(now, before)| now == before), "segment {base}");
            }
        }
        // That includes a segment whose successor this open created.
        for (base, bytes) in &after[..after.len() - 1] {
            let (groups, run) = raw::split_run(bytes);
            let epoch = u64::from_le_bytes(run[12..20].try_into().unwrap());
            assert_eq!(run, raw::roll_run(groups, epoch), "segment {base}");
        }
        if kept < self.records.len() {
            return Loss::LastGroup(self.records.len() - kept);
        }
        if raw::header_fields(&after[0].1).0 != raw::LOG_ID {
            return Loss::LogId;
        }
        if self.sealed() {
            if !matches!(log.append(submit(b"s")), Err(AppendError::Sealed)) {
                return Loss::Seal;
            }
            assert_eq!(&after, before, "open changed a sealed log");
        }
        Loss::Nothing
    }
}

fn try_open(sim: &Sim) -> Result<SegmentLog, OpenError> {
    SegmentLog::with_storage(Path::new("/log"), options(), Arc::new(sim.clone()))
}

fn try_read(sim: &Sim) -> Result<LogReader, OpenError> {
    LogReader::with_storage(Path::new("/log"), Arc::new(sim.clone()))
}

/// Runs `open` on `start`, and gives the calls that it made. The key filter builder's reads come
/// after the open.
fn targets<T>(start: &Start, open: impl Fn(&Sim) -> T) -> (T, Vec<Target>) {
    let sim = Sim::replay(start.0, &start.1);
    let opened = open(&sim);
    let mut targets: Vec<Target> = vec![];
    for event in &sim.trace().1[start.1.len()..] {
        let Event::Call(call, _, outcome) = event else {
            continue;
        };
        if call.purpose != Purpose::LogFilter {
            targets.push(Target {
                call: call.clone(),
                earlier: targets.iter().filter(|t| t.call == *call).count(),
                outcome: outcome.clone(),
            });
        }
    }
    (opened, targets)
}

impl Target {
    fn faults(&self) -> Vec<Fault> {
        let error = Fault::error(io::ErrorKind::Other).unwrap();
        match (&self.call.op, &self.outcome) {
            (Op::Read(..), Outcome::Ok(Value::Bytes(bytes))) => {
                let short = (!bytes.is_empty()).then_some(Fault::Eof);
                let wrong = (0..bytes.len()).map(|at| Fault::Corrupt(at, 1));
                [error].into_iter().chain(short).chain(wrong).collect()
            }
            (Op::Write(_, bytes) | Op::Append(bytes), _) => vec![
                Fault::Partial(1),
                Fault::Partial(bytes.len() / 2),
                Fault::Partial(bytes.len()),
                Fault::NoSpace,
                error,
            ],
            _ => vec![Fault::NoSpace, error],
        }
    }

    /// The storage of `start`, where this call gets `fault`.
    fn inject(&self, start: &Start, fault: &Fault) -> Sim {
        let sim = Sim::replay(start.0, &start.1);
        for _ in 0..self.earlier {
            assert!(!matches!(self.call.op, Op::Write(..) | Op::Append(_)));
            // Changes nothing in a call that is not a write.
            sim.inject(self.call.clone(), Fault::Corrupt(0, 0));
        }
        sim.inject(self.call.clone(), fault.clone());
        sim
    }
}

fn changes(op: &Op) -> bool {
    !matches!(op, Op::Read(..) | Op::Open | Op::List | Op::Random(_))
}

/// Checks that the open in `events` failed at `fault`: it made the failed call once, changed no
/// file after it, and released its lock.
fn failed_closed(events: &[Event], target: &Target, fault: &Fault) {
    let at = events
        .iter()
        .position(|e| matches!(e, Event::Call(c, Some(f), _) if *c == target.call && f == fault))
        .expect("the fault was injected");
    let later = |wanted: &dyn Fn(&Call) -> bool| {
        events[at + 1..]
            .iter()
            .any(|e| matches!(e, Event::Call(c, _, _) if wanted(c)))
    };
    assert!(
        !later(&|c| changes(&c.op)),
        "changed a file after the fault"
    );
    if !matches!(fault, Fault::Corrupt(..)) {
        assert!(!later(&|_| true), "made a call after the failed one");
    }
    let count = |wanted: fn(&Event) -> bool| events.iter().filter(|e| wanted(e)).count();
    assert_eq!(
        count(|e| matches!(e, Event::Lock(_, true))),
        count(|e| matches!(e, Event::Unlock(_))),
        "kept its lock"
    );
}

/// Opens the log that a power loss leaves of `trace`, so that nothing after the trace's end, such
/// as a drop's close frame, makes bytes durable.
fn after_power_loss(trace: &Start, seed: u64) -> (Sim, SegmentLog) {
    let sim = Sim::replay(trace.0, &trace.1);
    sim.crash(Crash::PowerLoss, seed);
    let log = open(&sim);
    (sim, log)
}

/// Opens `layout` with `fault` at `target`, then checks the result, and what a power loss leaves.
/// Returns what the faulted open lost.
fn inject(layout: &Layout, start: &Start, target: &Target, fault: &Fault, seed: u64) -> Loss {
    let sim = target.inject(start, fault);
    let image = sim.image();
    let opened = try_open(&sim);
    let trace = sim.trace();
    let loss = match opened {
        Ok(log) => {
            let Fault::Corrupt(at, _) = fault else {
                panic!("open passed a failed call");
            };
            let loss = layout.check(&log, &sim);
            if loss != Loss::Nothing {
                assert_eq!(loss, layout.allowed_loss(target, *at));
            }
            loss
        }
        Err(error) => {
            layout.check_error(&error, target, fault);
            failed_closed(&trace.1[start.1.len()..], target, fault);
            if !changes(&target.call.op) && !layout.changes_before_reads() {
                assert_eq!(sim.image(), image, "changed a file before the fault");
            }
            if target.call.op == Op::SyncDir {
                assert!(
                    matches!(try_open(&sim), Err(OpenError::Io(_))),
                    "a metadata failure stays fatal until a crash"
                );
            } else {
                // A process that starts again finds the page cache as the failed open left it.
                let log = try_open(&sim).expect("a later open");
                let trace = sim.trace();
                assert_eq!(layout.check(&log, &sim), Loss::Nothing);
                let (sim, log) = after_power_loss(&trace, seed);
                assert_eq!(layout.check(&log, &sim), Loss::Nothing);
            }
            Loss::Nothing
        }
    };
    let (sim, log) = after_power_loss(&trace, seed);
    assert_eq!(layout.check(&log, &sim), loss, "after the power loss");
    if layout.segments.is_none() {
        append(&log, b"s").wait().unwrap();
        assert_record(&log);
    }
    loss
}

/// Names the case that a panic stopped.
struct Case(String);
impl Case {
    fn new(layout: &Layout, target: &Target, fault: &Fault, seed: u64) -> Self {
        let Target { call, earlier, .. } = target;
        let name = layout.name;
        Self(format!(
            "{name}: {fault:?} at {call:?} after {earlier} equal calls, seed {seed}"
        ))
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.0);
        }
    }
}

/// Given each layout that a crash, a roll, a seal or an older build leaves of an acknowledged log
/// When any one storage call of its open fails, writes a part of its bytes, finds no space,
/// returns short, or returns one wrong byte
/// Then a failed call fails the open with its own `Io`, or with `Corrupt` for a short header, with
/// no call after it and its lock released
/// And a wrong byte fails the open with no change after it, or loses nothing, or loses what it
/// makes look torn: the last group with no proof after it, the seal that the closing run holds,
/// or the log id of a log that holds only its header
/// And open rewrites no byte of a segment with another, and each segment with a successor ends in
/// the closing run of its groups
/// And a power loss and another open give the same records, or every acknowledged record if the
/// first open failed
/// Cases: OPEN-FAULTS, OPEN-DIR, ORACLE-1, ORACLE-5, ORACLE-6
#[test]
fn a_fault_at_any_storage_call_of_open_fails_it_or_loses_only_what_a_crash_could() {
    bounded_by(Duration::from_secs(60), || {
        let mut seed = 0;
        for layout in layouts() {
            let start = layout.start();
            let (opened, targets) = targets(&start, try_open);
            drop(opened.unwrap_or_else(|e| panic!("{}: {e:?}", layout.name)));
            let mut lost = Loss::Nothing;
            for target in &targets {
                for fault in target.faults() {
                    seed += 1;
                    let _case = Case::new(&layout, target, &fault, seed);
                    let loss = inject(&layout, &start, target, &fault, seed);
                    if loss != Loss::Nothing {
                        lost = loss;
                    }
                }
            }
            // The sweep reached the bytes that nothing proves.
            let unproven = layout.unproven.map_or(Loss::Nothing, |(_, loss)| loss);
            assert_eq!(lost, unproven, "{}", layout.name);
        }
    });
}

/// Given each layout of the sweep above
/// When any one read of `LogReader::open` fails, returns short or returns one wrong byte
/// Then a failed read fails it with `Io`, or with `Corrupt` for a short header
/// And a wrong byte fails it too, or gives what it gave without one: every record of a sealed
/// log, or `NotSealed`, which a wrong byte in a seal's closing run gives as well
/// And no file changes
/// Cases: OPEN-FAULTS, ORACLE-1
#[test]
fn a_fault_at_any_read_of_the_readers_open_never_gives_a_log_without_its_records() {
    bounded_by(Duration::from_secs(60), || {
        for layout in layouts() {
            let start = layout.start();
            let (opened, targets) = targets(&start, try_read);
            assert_eq!(opened.is_ok(), layout.sealed(), "{}", layout.name);
            for target in &targets {
                assert!(!changes(&target.call.op), "{:?}", target.call);
                for fault in target.faults() {
                    let _case = Case::new(&layout, target, &fault, 0);
                    let sim = target.inject(&start, &fault);
                    let image = sim.image();
                    let loss = match fault {
                        Fault::Corrupt(at, _) => Some(layout.allowed_loss(target, at)),
                        _ => None,
                    };
                    match try_read(&sim) {
                        Ok(log) => {
                            assert!(loss.is_some() && layout.sealed());
                            assert_eq!(log.watermark(), layout.records.len() as u64);
                            assert_records(&log.read(0, 100).unwrap(), &layout.records);
                        }
                        Err(OpenError::NotSealed) => {
                            assert!(loss.is_some_and(|l| !layout.sealed() || l == Loss::Seal));
                        }
                        Err(error) => layout.check_error(&error, target, &fault),
                    }
                    assert_eq!(sim.image(), image);
                }
            }
        }
    });
}
