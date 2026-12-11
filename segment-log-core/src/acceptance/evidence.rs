use crate::{
    engine::admission_support,
    storage::{Call, Lock, Op, Purpose, Storage, Value, real::Real},
    *,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

mod cpu;
mod measured;
use measured::{Clocked, Measured};

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        let root = std::env::var_os("SEGMENT_LOG_EVIDENCE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        fs::create_dir_all(&root).unwrap();
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = root.join(format!(
            "evidence-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("use a fresh evidence directory");
        for ancestor in path.ancestors() {
            fs::File::open(ancestor).unwrap().sync_all().unwrap();
        }
        Self(path)
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn input(caller: usize, revision: usize) -> Submit {
    let mut payload = vec![0x5a; 256];
    payload[..8].copy_from_slice(&(caller as u64).to_le_bytes());
    payload[8..16].copy_from_slice(&(revision as u64).to_le_bytes());
    Submit {
        records: vec![NewRecord {
            stream: (caller as u64).to_le_bytes().to_vec(),
            key: Some(payload[..16].to_vec()),
            payload,
            expected: if revision == 0 {
                ExpectedRevision::Empty
            } else {
                ExpectedRevision::At(revision as u64 - 1)
            },
        }],
    }
}

fn validate(log: &SegmentLog, positions: &[Vec<u64>]) {
    let n = positions.iter().map(Vec::len).sum::<usize>();
    assert_eq!(log.watermark(), n as u64);
    let records = log.read(0, n + 1).unwrap();
    assert_eq!(records.len(), n);
    for (caller, offsets) in positions.iter().enumerate() {
        for (revision, &offset) in offsets.iter().enumerate() {
            let expected = input(caller, revision).records.remove(0);
            let actual = &records[offset as usize];
            assert_eq!((actual.offset, actual.revision), (offset, revision as u64));
            assert_eq!(
                (&actual.stream, &actual.key, &actual.payload),
                (&expected.stream, &expected.key, &expected.payload)
            );
        }
        let head = log.stream_head(&(caller as u64).to_le_bytes()).unwrap();
        assert_eq!(
            (head.offset, head.revision),
            (*offsets.last().unwrap(), offsets.len() as u64 - 1)
        );
    }
}
fn mark(phase: &str) {
    io::stderr()
        .write_all(format!("PHASE {phase}\n").as_bytes())
        .unwrap();
    io::stderr().flush().unwrap();
}

/// Given actual storage in a fresh directory
/// When creation, two new commits, a durable retry, Drop and recovery run
/// Then both directories sync successfully and the retry adds no group or flush
/// Cases: GROUP-FORMATION, OPEN-DIR, ORACLE-12, RETRY-REGROUPED
#[test]
fn real_storage_sync_phases() {
    let _watchdog = super::support::deadline::Deadline::new(Duration::from_secs(300), || {});
    mark("provision");
    let workspace = Workspace::new();
    let path = workspace.0.join("log");
    let storage = Arc::new(Measured::new(true));
    mark("create");
    let log = SegmentLog::with_storage(&path, Options::default(), storage.clone()).unwrap();
    storage.assert_directories(&path, 2, 1);
    let mut positions = vec![vec![]];
    for revision in 0..2 {
        mark(&format!("commit-{revision}"));
        let result = log.append(input(0, revision)).unwrap().wait().unwrap();
        assert!(!result.deduplicated);
        positions[0].push(result.records[0].offset);
    }
    assert_eq!(storage.groups().len(), 2);
    assert_eq!(storage.group_flushes(), 2);
    mark("retry");
    let retry = log.append(input(0, 0)).unwrap().wait().unwrap();
    assert!(retry.deduplicated);
    assert_eq!((retry.records[0].offset, retry.records[0].revision), (0, 0));
    assert_eq!(storage.groups().len(), 2);
    assert_eq!(storage.group_flushes(), 2);
    mark("drop");
    drop(log);
    mark("recovery");
    let recovered = Arc::new(Measured::new(true));
    let log = SegmentLog::with_storage(&path, Options::default(), recovered.clone()).unwrap();
    recovered.assert_directories(&path, 1, 1);
    validate(&log, &positions);
    assert_eq!(recovered.group_flushes(), 0);
    mark("recovered-drop");
    drop(log);
    mark("done");
}

/// Reached by the first group's 1 KiB record, and not by a segment that holds one 256-byte record.
const ROLL_BYTES: u64 = 512;

fn segment_names(path: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".seg"))
        .collect();
    names.sort();
    names
}

/// Given actual storage and a roll size that the first group's segment reaches
/// When an append follows that group, then another append follows the roll
/// Then the roll syncs the new segment and the log directory before the group frame, and the group lands in the new segment
/// Cases: GROUP-FORMATION, OPEN-DIR
#[test]
fn real_storage_roll_phases() {
    let _watchdog = super::support::deadline::Deadline::new(Duration::from_secs(300), || {});
    mark("provision");
    let workspace = Workspace::new();
    let path = workspace.0.join("log");
    let storage = Arc::new(Measured::new(true));
    let options = Options {
        roll_bytes: ROLL_BYTES,
        ..Options::default()
    };
    mark("create");
    let log = SegmentLog::with_storage(&path, options, storage.clone()).unwrap();
    storage.assert_directories(&path, 2, 1);
    for (revision, phase) in ["commit-0", "roll", "commit-1"].into_iter().enumerate() {
        mark(phase);
        let mut submit = input(0, revision);
        if revision == 0 {
            submit.records[0].payload.resize(1024, 0x5a);
        }
        let result = log.append(submit).unwrap().wait().unwrap();
        assert_eq!(result.records[0].offset, revision as u64);
        let rolled = revision > 0;
        let names: &[&str] = if rolled {
            &["00000000000000000000.seg", "00000000000000000001.seg"]
        } else {
            &["00000000000000000000.seg"]
        };
        assert_eq!(segment_names(&path), names);
        storage.assert_directories(&path, 2 + usize::from(rolled), 1);
        assert_eq!(storage.group_flushes(), revision + 1);
    }
    assert_eq!(log.watermark(), 3);
    mark("done");
    drop(log);
}

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |s| s.parse().unwrap())
}
fn quantile(values: &[u64], numerator: usize, denominator: usize) -> u64 {
    values[(values.len() * numerator)
        .div_ceil(denominator)
        .saturating_sub(1)]
}
fn distribution(name: &str, mut values: Vec<u64>) {
    values.sort_unstable();
    println!(
        "METRIC {name} count={} min={} p50={} p99={} p999={} max={} sum={}",
        values.len(),
        values[0],
        quantile(&values, 50, 100),
        quantile(&values, 99, 100),
        quantile(&values, 999, 1000),
        values.last().unwrap(),
        values.iter().sum::<u64>()
    );
}
/// When a paced caller sends its submit for `round`. Callers are spread evenly over one
/// interval, so the offered rate is `callers / interval` without a burst at each tick.
fn due(epoch: Instant, interval: Duration, caller: usize, callers: usize, round: usize) -> Instant {
    epoch + interval.mul_f64(caller as f64 / callers as f64) + interval * round as u32
}
#[derive(PartialEq, Eq, Debug)]
struct Files {
    segments: usize,
    bytes: u64,
    group_bytes: u64,
}
fn files(path: &Path) -> Files {
    let mut names: Vec<PathBuf> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|name| name.extension().is_some_and(|ext| ext == "seg"))
        .collect();
    names.sort();
    let mut files = Files {
        segments: names.len(),
        bytes: 0,
        group_bytes: 0,
    };
    for (index, name) in names.iter().enumerate() {
        let length = fs::metadata(name).unwrap().len();
        // The second-newest segment may still wait for its closing run (ADR 0061), or hold part
        // of one that the sealer is writing (ADR 0067), so its groups end at its first
        // closing frame.
        let groups_end = match names.len() - index {
            1 => length,
            2 => closing_run_start(name, length).unwrap_or_else(|| {
                let bytes = fs::read(name).unwrap();
                super::support::raw::split_run(&bytes).0.len() as u64
            }),
            _ => closing_run_start(name, length).expect("a sealed segment ends in its closing run"),
        };
        files.bytes += length;
        files.group_bytes += groups_end - crate::codec::HEADER_LEN as u64;
    }
    files
}
/// `None` when the segment does not end in a locator: its closing run is not written yet.
fn closing_run_start(name: &Path, length: u64) -> Option<u64> {
    use crate::codec::{self, Body, LOCATOR_LEN};
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(name).unwrap();
    let mut read = |position: u64, length: usize| {
        let mut bytes = vec![0; length];
        file.seek(SeekFrom::Start(position)).unwrap();
        file.read_exact(&mut bytes).unwrap();
        bytes
    };
    let header = codec::decode_header(&read(0, codec::HEADER_LEN)).unwrap();
    let log_id = codec::LogId::new(header.log_id);
    let locator_at = length - LOCATOR_LEN as u64;
    let locator = read(locator_at, LOCATOR_LEN);
    let Ok(codec::Frame {
        body: Body::Locator { footer_position },
        ..
    }) = codec::decode(&log_id, &locator)
    else {
        return None;
    };
    let footer = read(footer_position, (locator_at - footer_position) as usize);
    let Body::Footer(footer) = codec::decode(&log_id, &footer).unwrap().body else {
        panic!("{name:?}'s locator does not name a footer")
    };
    Some(
        footer
            .key_filter_position
            .map_or(footer_position, u64::from),
    )
}

/// Given literal keyed records, default options and actual storage
/// When callers wait for every result, then close and reopen the whole log
/// Then every acknowledged offset, revision, key and payload survives
/// Cases: ORACLE-1, ORACLE-12, ADM-CHARGE, GROUP-FORMATION
#[test]
fn measured_appends_survive_reopen() {
    let deadline = setting("SEGMENT_LOG_BENCH_DEADLINE_S", 300) as u64;
    let _watchdog = super::support::deadline::Deadline::new(Duration::from_secs(deadline), || {});
    let workspace = Workspace::new();
    let callers = setting("SEGMENT_LOG_BENCH_CALLERS", 4);
    let rounds = setting("SEGMENT_LOG_BENCH_ROUNDS", 4);
    crate::pipeline::init(callers, rounds);
    let device_rounds = setting("SEGMENT_LOG_DEVICE_ROUNDS", 8);
    assert!(callers > 0 && rounds > 0 && device_rounds > 0);
    let measured = match std::env::var("SEGMENT_LOG_BENCH_STORAGE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("measured") => true,
        Ok("real") => false,
        other => panic!("invalid SEGMENT_LOG_BENCH_STORAGE: {other:?}"),
    };
    let profile_cpu = std::env::var_os("SEGMENT_LOG_BENCH_CPU").is_some();
    // Unset, each caller submits again as soon as it is answered (a closed loop).
    let interval = std::env::var("SEGMENT_LOG_BENCH_INTERVAL_US")
        .ok()
        .map(|micros| Duration::from_micros(micros.parse().unwrap()));
    if let Some(interval) = interval {
        assert!(!interval.is_zero());
        println!(
            "PACED interval_ns={} offered_records_per_second={:.3} latency_from=scheduled_send",
            interval.as_nanos(),
            callers as f64 / interval.as_secs_f64()
        );
    }
    println!("DIAGNOSTIC measured_storage={measured} phase_cpu={profile_cpu}");
    let options = || Options {
        roll_bytes: super::support::roll_size::roll_bytes(Options::default().roll_bytes),
        ..Options::default()
    };
    let config = options();
    println!(
        "CONFIG callers={callers} rounds={rounds} payload=256 records_per_submit=1 seed=none_literal_formula linger_ns={} group_byte_cap={} roll_bytes={} queue_capacity={} pending_byte_budget={}",
        config.linger.as_nanos(),
        config.group_byte_cap,
        config.roll_bytes,
        config.queue_capacity,
        config.pending_byte_budget
    );
    let real = Real::default();
    let device = workspace.0.join("device");
    real.call(Call::new(&device, Purpose::Open, Op::Create))
        .unwrap();
    let mut flushes = Vec::new();
    for _ in 0..device_rounds {
        real.call(Call::new(
            &device,
            Purpose::Group,
            Op::Append(vec![0x5a; 256 * 1024]),
        ))
        .unwrap();
        let now = Instant::now();
        real.call(Call::new(&device, Purpose::Group, Op::SyncData))
            .unwrap();
        flushes.push(now.elapsed().as_nanos() as u64);
    }
    distribution("device_fdatasync_ns", flushes);
    println!(
        "DEVICE start_bytes=0 end_bytes={} append_bytes=262144 failures=0",
        fs::metadata(device).unwrap().len()
    );
    let path = workspace.0.join("log");
    let storage = Arc::new(Measured::new(false));
    let now = Instant::now();
    // The closing runs and the log filter are built off the writer, as `SegmentLog::open` builds
    // them (ADR 0061).
    let hooks = || crate::engine::Hooks {
        background_seal: true,
        log_filter: crate::engine::LogFilterMode::Background,
        ..Default::default()
    };
    let log = Arc::new(
        if measured {
            SegmentLog::with_hooks(&path, options(), storage.clone(), hooks())
        } else {
            SegmentLog::with_hooks(
                &path,
                options(),
                Arc::new(Clocked::new(Real::default())),
                hooks(),
            )
        }
        .unwrap(),
    );
    let opened = now.elapsed();
    let initial = files(&path);
    println!(
        "OPEN initial_ns={} records=0 segments={} bytes={}",
        opened.as_nanos(),
        initial.segments,
        initial.bytes
    );
    let (latencies, positions, refusals, admission_ns, elapsed) = thread::scope(|scope| {
        let (ready_tx, ready_rx) = mpsc::channel();
        let mut gates = Vec::new();
        let mut workers = Vec::new();
        for caller in 0..callers {
            let log = log.clone();
            let (gate, start) = mpsc::channel();
            let ready = ready_tx.clone();
            let worker = thread::Builder::new()
                .name(format!("caller-{caller}"))
                .spawn_scoped(scope, move || {
                    ready.send(()).unwrap();
                    let Ok(epoch) = start.recv() else {
                        return None;
                    };
                    let cpu_start = profile_cpu.then(cpu::current);
                    let mut latencies = Vec::with_capacity(rounds);
                    let mut offsets = Vec::with_capacity(rounds);
                    let mut full = 0;
                    let mut admission_ns = 0;
                    for revision in 0..rounds {
                        // A late paced caller still measures from its scheduled send, so a
                        // stall delays later samples instead of removing them.
                        let now = match interval {
                            None => Instant::now(),
                            Some(interval) => {
                                let due = due(epoch, interval, caller, callers, revision);
                                thread::sleep(due.saturating_duration_since(Instant::now()));
                                due
                            }
                        };
                        crate::pipeline::caller(caller, revision, crate::pipeline::START);
                        let pending = loop {
                            let request = input(caller, revision);
                            let admission = Instant::now();
                            let result = log.append(request);
                            admission_ns += admission.elapsed().as_nanos() as u64;
                            match result {
                                Ok(p) => break p,
                                Err(AppendError::Full) => {
                                    full += 1;
                                    thread::yield_now();
                                }
                                Err(error) => panic!("admission failure: {error:?}"),
                            }
                        };
                        crate::pipeline::caller(caller, revision, crate::pipeline::ADMITTED);
                        let result = pending.wait().expect("commit failure");
                        crate::pipeline::caller(caller, revision, crate::pipeline::WAKE);
                        latencies.push(now.elapsed().as_nanos() as u64);
                        assert!(!result.deduplicated);
                        assert_eq!(result.records.len(), 1);
                        assert_eq!(result.records[0].revision, revision as u64);
                        crate::pipeline::committed(caller, revision, result.records[0].offset);
                        offsets.push(result.records[0].offset);
                    }
                    let cpu = cpu_start.map(|start| cpu::current() - start);
                    Some((latencies, offsets, full, admission_ns, cpu))
                });
            match worker {
                Ok(worker) => {
                    gates.push(gate);
                    workers.push(worker);
                }
                Err(error) => {
                    eprintln!(
                        "SPAWN_FAILURE requested={callers} started={} error={error}",
                        workers.len()
                    );
                    drop(gates);
                    for worker in workers {
                        worker.join().unwrap();
                    }
                    panic!("caller resource limit");
                }
            }
        }
        for _ in 0..callers {
            ready_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        }
        let writer_start = profile_cpu.then(cpu::writer);
        let now = Instant::now();
        for gate in gates {
            gate.send(now).unwrap();
        }
        let mut latencies = Vec::new();
        let mut positions = Vec::new();
        let mut refusals = 0;
        let mut admission_ns = 0;
        let mut callers_cpu = cpu::Times::default();
        for worker in workers {
            let (times, offsets, full, admission, cpu) = worker.join().unwrap().unwrap();
            if let Some(cpu) = cpu {
                callers_cpu += cpu;
            }
            latencies.extend(times);
            positions.push(offsets);
            refusals += full;
            admission_ns += admission;
        }
        let elapsed = now.elapsed();
        if let Some(start) = writer_start {
            (cpu::writer() - start).report("writer");
            callers_cpu.report("callers");
        }
        (latencies, positions, refusals, admission_ns, elapsed)
    });
    let peak = admission_support::peak(&log);
    assert_eq!(admission_support::used(&log), 0);
    validate(&log, &positions);
    let groups = storage.groups();
    if measured {
        assert_eq!(groups.len(), storage.group_flushes());
        assert_eq!(
            groups.iter().map(|g| g.0).sum::<u64>(),
            (callers * rounds) as u64
        );
        assert_eq!(
            groups.iter().map(|g| g.1).sum::<u64>(),
            files(&path).group_bytes
        );
    }
    println!(
        "APPEND records={} elapsed_ns={} records_per_second={:.3} full={} other_admission_errors=0 commit_errors=0 correctness_errors=0 peak_reserved_bytes={peak} admission_call_sum_ns={admission_ns}",
        callers * rounds,
        elapsed.as_nanos(),
        (callers * rounds) as f64 / elapsed.as_secs_f64(),
        refusals
    );
    distribution("append_ns", latencies);
    if measured {
        distribution("group_submits", groups.iter().map(|g| g.0).collect());
        distribution("group_frame_bytes", groups.iter().map(|g| g.1).collect());
        // The device measurement above syncs one fixed append size. This is the same call on the
        // groups that this run really wrote, so a report can compare the latency with both.
        distribution("group_fdatasync_ns", storage.group_flush_ns());
        storage.report();
        if let Some(out) = std::env::var_os("SEGMENT_LOG_GROUPS_OUT") {
            let mut file = fs::File::create(out).unwrap();
            let flushes = storage.group_flush_ns();
            writeln!(file, "group\tsubmits\tframe_bytes\tfdatasync_ns").unwrap();
            for (index, ((submits, bytes), flush)) in groups.iter().zip(&flushes).enumerate() {
                writeln!(file, "{index}\t{submits}\t{bytes}\t{flush}").unwrap();
            }
        }
    }
    let records = log.watermark();
    let rolls = log.roll_times();
    // Drop writes a pending closing run (ADR 0061), so the files settle only after it.
    drop(log);
    let before = files(&path);
    println!(
        "END records={records} segments={} bytes={}",
        before.segments, before.bytes
    );
    for (roll, time) in rolls.iter().enumerate() {
        println!("ROLL index={roll} writer_ns={}", time.as_nanos());
    }
    crate::pipeline::report();
    let now = Instant::now();
    let log = SegmentLog::open(&path, options()).unwrap();
    let open_ns = now.elapsed().as_nanos();
    validate(&log, &positions);
    let after = files(&path);
    assert_eq!(before, after);
    println!(
        "REOPEN ns={open_ns} start_records={} end_records={} start_segments={} end_segments={} start_bytes={} end_bytes={} correctness_errors=0",
        callers * rounds,
        log.watermark(),
        before.segments,
        after.segments,
        before.bytes,
        after.bytes
    );
    drop(log);
    // Off by default. Each run opens the log twice: as it ships, for the time, then with each
    // storage call timed, for the recovery reads' share of it (issue 234).
    for run in 1..=setting("SEGMENT_LOG_BENCH_REOPENS", 0) {
        let now = Instant::now();
        let log = SegmentLog::open(&path, options()).unwrap();
        let ns = now.elapsed().as_nanos();
        assert_eq!(log.watermark(), records);
        drop(log);
        let storage = Arc::new(Measured::new(false));
        let now = Instant::now();
        let log = SegmentLog::with_hooks(&path, options(), storage.clone(), hooks()).unwrap();
        let timed_ns = now.elapsed().as_nanos();
        let (reads, read_ns) = storage.timing("Recovery.Read");
        assert_eq!(log.watermark(), records);
        drop(log);
        println!(
            "REOPENS run={run} ns={ns} timed_ns={timed_ns} recovery_reads={reads} recovery_read_ns={read_ns}"
        );
    }
}

/// Given four paced callers and a 20 ms interval
/// When their sends are scheduled from one start time
/// Then each caller sends once per interval and the callers are 5 ms apart
#[test]
fn paced_callers_spread_evenly_over_each_interval() {
    let epoch = Instant::now();
    let interval = Duration::from_millis(20);
    for round in 0..3 {
        for caller in 0..4 {
            assert_eq!(
                due(epoch, interval, caller, 4, round),
                epoch + Duration::from_millis(20 * round as u64 + 5 * caller as u64)
            );
        }
    }
}
