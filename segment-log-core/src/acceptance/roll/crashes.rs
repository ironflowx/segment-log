use super::*;
use crate::acceptance::support::bounded;
use crate::storage::{
    Call, Op, Purpose,
    sim::{Crash, Event, Fault, Outcome},
};

const MODES: [Crash; 3] = [Crash::Kill, Crash::PowerLoss, Crash::PowerLossTorn];

fn on_s(payload: &[u8], revision: Option<u64>) -> NewRecord {
    record(b"s", None, payload, revision)
}

fn two_groups(sim: &Sim) -> SegmentLog {
    let log = open_rolling(sim, EVERY_GROUP);
    send(&log, vec![on_s(b"a", None)]).wait().unwrap();
    send(&log, vec![on_s(b"b", Some(0))]).wait().unwrap();
    assert_eq!(bases(sim), [0, 1]);
    log
}

fn closing_run(sim: &Sim) -> Vec<u8> {
    raw::roll_run(&raw::segments(sim)[1].1, 1)
}

/// The roll creates the next segment: create, header write, data flush, directory flush.
const NEXT_SEGMENT_STEPS: usize = 4;
/// Then the next group's commit writes the closing run first: key filter and key index, a flush,
/// footer and locator, a flush (ADR 0061).
const CLOSING_STEPS: usize = 6;
const ROLL_STEPS: usize = NEXT_SEGMENT_STEPS + CLOSING_STEPS;
fn roll_steps(sim: &Sim) -> Vec<Call> {
    let (log_id, _, _) = raw::header_fields(&raw::segments(sim)[0].1);
    let header = raw::with_log_id(raw::header(raw::VERSION, 2, 1), log_id);
    let run = closing_run(sim);
    let append =
        |frame: &[u8]| Call::new(raw::segment(1), Purpose::Roll, Op::Append(frame.to_vec()));
    let flush = || Call::new(raw::segment(1), Purpose::Roll, Op::SyncData);
    let segment = [vec![0; 64], run].concat();
    let frames = raw::frames(&segment);
    let [filter, index, footer, locator] = frames[..] else {
        panic!("a roll's closing run has four frames")
    };
    let steps = vec![
        Call::new(raw::segment(2), Purpose::Roll, Op::Create),
        Call::new(raw::segment(2), Purpose::Roll, Op::Write(0, header)),
        Call::new(raw::segment(2), Purpose::Roll, Op::SyncData),
        Call::new("/log", Purpose::Roll, Op::SyncDir),
        append(filter),
        append(index),
        flush(),
        append(footer),
        append(locator),
        flush(),
    ];
    assert_eq!(steps.len(), ROLL_STEPS);
    steps
}

fn first_group_steps(sim: &Sim) -> [Call; 2] {
    let frame = raw::group_in(&raw::log_id(sim), 1, 2, &[b"c", b"d"]);
    [
        Call::new(raw::segment(2), Purpose::Group, Op::Append(frame)),
        Call::new(raw::segment(2), Purpose::Group, Op::SyncData),
    ]
}

fn payloads(log: &SegmentLog) -> Vec<Vec<u8>> {
    log.read(0, 100)
        .unwrap()
        .into_iter()
        .map(|record| {
            assert_eq!(record.offset, record.revision);
            record.payload
        })
        .collect()
}

fn assert_whole_segments(sim: &Sim) {
    for (base, bytes) in raw::segments(sim) {
        assert_eq!(raw::header_fields(&bytes).1, base);
        raw::frames(&bytes);
    }
}

/// Given two acknowledged groups, with the active segment at the roll size
/// When a two-record submit starts a roll, and a crash overtakes the new segment's create, header
/// write, data flush or directory flush, one of the rolled segment's closing frame writes or their
/// two flushes, or the write or the flush of the first group in the new segment
/// Then the submit gets `Poisoned` for a roll or closing run step and `Indeterminate` for a group
/// step
/// And the submit queued behind it gets `Poisoned`
/// When the log reopens
/// Then both acknowledged records are present, and the submit is there in full or not at all
/// And the oldest segment keeps its bytes, and the rolled one keeps its groups and ends in its
/// closing run exactly when the new segment survived, which recovery completes if the crash cut
/// the run (ADR 0061)
/// And every file is a header and whole frames
/// And a power loss after that open gives the same log, and the next append takes the next offset
///
/// Cases: OPEN-LAYOUT, RECOVERY-FIXTURES, KEY-FRAMES-CRASH, ORACLE-1, ORACLE-2, ORACLE-3, ORACLE-5, ORACLE-6, ORACLE-10
#[test]
fn a_crash_at_each_step_of_a_roll_keeps_every_acknowledged_record() {
    bounded(|| {
        for step in 0..ROLL_STEPS + 2 {
            for mode in MODES {
                for seed in 0..4 {
                    let sim = Sim::new(320);
                    let log = two_groups(&sim);
                    let sealed = raw::segments(&sim);
                    let rolled = [sealed[1].1.clone(), closing_run(&sim)].concat();
                    let call = roll_steps(&sim)
                        .into_iter()
                        .chain(first_group_steps(&sim))
                        .nth(step)
                        .unwrap();
                    let hold = sim.hold(call);
                    let rolling = send(&log, vec![on_s(b"c", Some(1)), on_s(b"d", Some(2))]);
                    hold.wait();
                    let queued = send(&log, vec![on_s(b"e", Some(3))]);
                    assert!(rolling.probe().is_none());
                    assert_eq!(log.watermark(), 2);
                    sim.crash(mode, seed);
                    hold.release(None);
                    if step < ROLL_STEPS {
                        // A failed closing run comes before any byte of the group.
                        assert!(matches!(rolling.wait(), Err(CommitError::Poisoned)));
                    } else {
                        assert!(matches!(rolling.wait(), Err(CommitError::Indeterminate)));
                    }
                    assert!(matches!(queued.wait(), Err(CommitError::Poisoned)));
                    drop(log);

                    let log = open_rolling(&sim, EVERY_GROUP);
                    let kept = payloads(&log);
                    let label = format!("step {step} {mode:?} seed {seed}");
                    if step < ROLL_STEPS + 1 {
                        assert_eq!(kept, [b"a", b"b"], "{label}");
                    } else if mode == Crash::Kill {
                        assert_eq!(kept, [b"a", b"b", b"c", b"d"], "{label}");
                    } else {
                        assert!(
                            kept == [b"a", b"b"] || kept == [b"a", b"b", b"c", b"d"],
                            "{label}: {kept:?}"
                        );
                    }
                    let segments = raw::segments(&sim);
                    assert_eq!(segments[0], sealed[0], "{label}");
                    assert_eq!(segments[1].0, 1, "{label}");
                    // Once the new segment's header and directory entry are durable, or a kill keeps
                    // a written header, open finds the rolled segment second-newest.
                    if step >= NEXT_SEGMENT_STEPS || (step >= 2 && mode == Crash::Kill) {
                        assert_eq!(segments[1].1, rolled, "{label}");
                    } else {
                        assert!(
                            segments[1].1 == sealed[1].1 || segments[1].1 == rolled,
                            "{label}"
                        );
                    }
                    assert_eq!(
                        segments.len() > 2,
                        segments[1].1 == rolled,
                        "{label}: a segment that ends in a closing run has a successor"
                    );
                    assert_whole_segments(&sim);
                    drop(log);

                    sim.crash(Crash::PowerLoss, seed);
                    let log = open_rolling(&sim, EVERY_GROUP);
                    assert_eq!(payloads(&log), kept, "{label}");
                    let next = kept.len() as u64;
                    let answer = send(&log, vec![on_s(b"next", Some(next - 1))])
                        .wait()
                        .unwrap();
                    assert_eq!(positions(&answer), [(next, next)], "{label}");
                }
            }
        }
    });
}

/// Given the storage trace of four keyed groups that roll three times
/// When a crash cuts the trace at each storage call, under each crash mode
/// Then the reopened log holds every group whose flush had returned
/// And it ends at a group boundary, with no group after one that is missing
/// And a kill keeps every group whose write had returned
/// And a retry of each kept group returns its original positions and appends nothing, whether its
/// segment's closing run survived or recovery cut it
/// And every file is a header and whole frames, and a power loss after the open gives the same log
///
/// Cases: OPEN-LAYOUT, RECOVERY-FIXTURES, KEY-FRAMES-CRASH, ORACLE-1, ORACLE-2, ORACLE-3, ORACLE-4, ORACLE-5
#[test]
fn every_storage_boundary_of_a_roll_can_crash() {
    bounded(|| {
        let groups: [&[(&[u8], Option<u64>)]; 4] = [
            &[(b"a", None)],
            &[(b"b", Some(0))],
            &[(b"c", Some(1)), (b"d", Some(2))],
            &[(b"e", Some(3))],
        ];
        let keyed = |group: &[(&[u8], Option<u64>)]| -> Vec<NewRecord> {
            group
                .iter()
                .map(|&(payload, revision)| record(b"s", Some(payload), payload, revision))
                .collect()
        };
        let sim = Sim::new(321);
        let log = open_rolling(&sim, EVERY_GROUP);
        let start = sim.trace().1.len();
        for group in groups {
            send(&log, keyed(group)).wait().unwrap();
        }
        drop(log);
        assert_eq!(bases(&sim), [0, 1, 2, 4]);
        let all = [b"a", b"b", b"c", b"d", b"e"];
        let ends = [0, 1, 2, 4, 5];
        let (seed, trace) = sim.trace();
        for cut in start..=trace.len() {
            let group_calls = |op: fn(&Op) -> bool| {
                trace[..cut]
                    .iter()
                    .filter(|event| {
                        matches!(event, Event::Call(call, _, Outcome::Ok(_))
                            if call.purpose == Purpose::Group && op(&call.op))
                    })
                    .count()
            };
            let flushed = ends[group_calls(|op| matches!(op, Op::SyncData))];
            let written = ends[group_calls(|op| matches!(op, Op::Append(_)))];
            for mode in MODES {
                let replay = Sim::replay(seed, &trace[..cut]);
                replay.crash(mode, cut as u64);
                let log = open_rolling(&replay, EVERY_GROUP);
                let kept = payloads(&log);
                let label = format!("cut {cut} {mode:?}");
                assert_eq!(kept, all[..kept.len()], "{label}");
                assert!(ends.contains(&kept.len()), "{label}: {kept:?}");
                assert!(flushed <= kept.len() && kept.len() <= written, "{label}");
                if mode == Crash::Kill {
                    assert_eq!(kept.len(), written, "{label}");
                }
                let mut offset = 0;
                for group in groups {
                    if offset == kept.len() as u64 {
                        break;
                    }
                    let retry = send(&log, keyed(group)).wait().unwrap();
                    let original: Vec<_> = (offset..offset + group.len() as u64)
                        .map(|n| (n, n))
                        .collect();
                    assert!(retry.deduplicated, "{label}");
                    assert_eq!(positions(&retry), original, "{label}");
                    offset += group.len() as u64;
                }
                assert_eq!(log.watermark(), kept.len() as u64, "{label}");
                assert_whole_segments(&replay);
                drop(log);
                replay.crash(Crash::PowerLoss, cut as u64);
                assert_eq!(
                    payloads(&open_rolling(&replay, EVERY_GROUP)),
                    kept,
                    "{label}"
                );
            }
        }
    });
}

/// Given two acknowledged groups, with the active segment at the roll size
/// When the new segment's create, header write, data flush or directory flush fails, or one of the
/// rolled segment's closing frame writes or their flushes fails
/// Then the submit that started the roll gets `Poisoned`, and so does the submit queued behind it
/// And later appends are refused, the acknowledged records stay readable
/// And the failed call's error is the poison cause
/// And the writer makes no further storage call that writes or flushes
/// When the log reopens, loses power and reopens again
/// Then both acknowledged records are present, and the next append takes the next offset
/// And the rolled segment ends in its closing run exactly when the new segment survived
///
/// Cases: POISON-CAUSE, ORACLE-7, ORACLE-1, ORACLE-5, RECOVERY-FIXTURES
#[test]
fn a_failed_roll_step_poisons_the_writer_and_a_reopen_recovers() {
    bounded(|| {
        let other = || Fault::error(std::io::ErrorKind::Other).unwrap();
        let probe = Sim::new(322);
        drop(two_groups(&probe));
        for (step, call) in roll_steps(&probe).into_iter().enumerate() {
            let faults = if matches!(call.op, Op::Append(_) | Op::Write(..)) {
                vec![
                    Fault::Partial(1),
                    Fault::Partial(20),
                    Fault::NoSpace,
                    other(),
                ]
            } else {
                vec![Fault::NoSpace, other()]
            };
            for fault in faults {
                let label = format!("step {step} {fault:?}");
                let sim = Sim::new(322);
                let log = two_groups(&sim);
                let sealed = raw::segments(&sim);
                let rolled = [sealed[1].1.clone(), closing_run(&sim)].concat();
                let call = roll_steps(&sim).into_iter().nth(step).unwrap();
                let hold = sim.hold(call.clone());
                let rolling = send(&log, vec![on_s(b"c", Some(1))]);
                hold.wait();
                let queued = send(&log, vec![on_s(b"d", Some(2))]);
                hold.release(Some(fault));
                assert!(
                    matches!(rolling.wait(), Err(CommitError::Poisoned)),
                    "{label}"
                );
                assert!(
                    matches!(queued.wait(), Err(CommitError::Poisoned)),
                    "{label}"
                );
                assert!(matches!(
                    log.append(Submit {
                        records: vec![on_s(b"later", Some(1))]
                    }),
                    Err(AppendError::Poisoned)
                ));
                assert_eq!(log.poison_cause(), Some(failed_call(&sim)), "{label}");
                assert_eq!(payloads(&log), [b"a", b"b"], "{label}");
                assert_eq!(log.watermark(), 2);
                drop(log);
                let trace = sim.trace().1;
                let failed = trace
                    .iter()
                    .position(|event| matches!(event, Event::Call(c, Some(_), _) if c == &call))
                    .unwrap();
                assert!(
                    !trace[failed + 1..].iter().any(|event| matches!(
                        event,
                        Event::Call(c, _, _) if !matches!(c.op, Op::Read(..))
                    )),
                    "{label}: the poisoned writer called the storage again"
                );

                if step == NEXT_SEGMENT_STEPS - 1 {
                    assert!(
                        matches!(
                            SegmentLog::with_storage(
                                Path::new("/log"),
                                options(),
                                Arc::new(sim.clone())
                            ),
                            Err(OpenError::Io(_))
                        ),
                        "a failed directory flush stays fatal until a reboot"
                    );
                    sim.crash(Crash::PowerLoss, 1);
                }
                let log = open_rolling(&sim, EVERY_GROUP);
                assert_eq!(payloads(&log), [b"a", b"b"], "{label}");
                let segments = raw::segments(&sim);
                assert_eq!(segments[0], sealed[0], "{label}");
                // A failed header write leaves a torn file that open removes. A failed directory
                // flush and the power loss after it may drop the new segment's entry.
                match step {
                    0 | 1 => assert_eq!(segments[1].1, sealed[1].1, "{label}"),
                    3 => assert!(
                        segments[1].1 == sealed[1].1 || segments[1].1 == rolled,
                        "{label}"
                    ),
                    _ => assert_eq!(segments[1].1, rolled, "{label}"),
                }
                assert_eq!(segments.len() > 2, segments[1].1 == rolled, "{label}");
                assert_whole_segments(&sim);
                drop(log);
                sim.crash(Crash::PowerLoss, 2);
                let log = open_rolling(&sim, EVERY_GROUP);
                assert_eq!(payloads(&log), [b"a", b"b"], "{label}");
                let answer = send(&log, vec![on_s(b"c", Some(1))]).wait().unwrap();
                assert_eq!(positions(&answer), [(2, 2)], "{label}");
            }
        }
    });
}

/// Given a rolled segment whose footer and locator were written but not yet flushed when the
/// process was killed, so that a reopen finds the whole closing run in the page cache
/// When the log reopens, rolls past that segment, and the machine then loses power
/// Then the log still opens with every record, because the reopen made that run durable
///
/// Cases: KEY-FRAMES-CRASH, ORACLE-5
#[test]
fn a_whole_closing_run_found_unflushed_is_made_durable_by_open() {
    bounded(|| {
        let sim = Sim::new(654);
        let log = open_rolling(&sim, EVERY_GROUP);
        send(&log, vec![on_s(b"a", None)]).wait().unwrap();
        send(&log, vec![on_s(b"b", Some(0))]).wait().unwrap();
        drop(log);
        let (seed, trace) = sim.trace();
        // The cut falls on the flush after the rolled segment's footer and locator.
        let flushes: Vec<usize> = (0..trace.len())
            .filter(|&i| {
                matches!(&trace[i], Event::Call(call, _, Outcome::Ok(_))
                    if call.purpose == Purpose::Roll
                        && call.op == Op::SyncData
                        && call.path == Path::new(&raw::segment(0)))
            })
            .collect();
        let cut = flushes[1];
        for lost in 0..16 {
            let replay = Sim::replay(seed, &trace[..cut]);
            replay.crash(Crash::Kill, 0);
            let log = open_rolling(&replay, EVERY_GROUP);
            assert_eq!(payloads(&log), [b"a"], "lost {lost}");
            send(&log, vec![on_s(b"b", Some(0))]).wait().unwrap();
            send(&log, vec![on_s(b"c", Some(1))]).wait().unwrap();
            drop(log);
            assert_eq!(bases(&replay), [0, 1, 2]);
            replay.crash(Crash::PowerLoss, lost);
            let log = open_rolling(&replay, EVERY_GROUP);
            assert_eq!(payloads(&log), [b"a", b"b", b"c"], "lost {lost}");
        }
    });
}

/// The trace of two groups that roll once, cut at the flush after segment 0's footer and locator,
/// so that a kill there leaves the whole run in the page cache only.
fn unflushed_run() -> (u64, Vec<Event>) {
    let sim = Sim::new(654);
    let log = open_rolling(&sim, EVERY_GROUP);
    send(&log, vec![on_s(b"a", None)]).wait().unwrap();
    send(&log, vec![on_s(b"b", Some(0))]).wait().unwrap();
    drop(log);
    let (seed, trace) = sim.trace();
    let cut = (0..trace.len())
        .filter(|&i| {
            matches!(&trace[i], Event::Call(call, _, Outcome::Ok(_))
                if call.purpose == Purpose::Roll
                    && call.op == Op::SyncData
                    && call.path == Path::new(&raw::segment(0)))
        })
        .nth(1)
        .unwrap();
    (seed, trace[..cut].to_vec())
}

/// Opens, rolls past segment 0, loses power and opens again: every record is still there.
fn roll_past_and_lose_power(sim: &Sim, lost: u64, label: &str) {
    let log = open_rolling(sim, EVERY_GROUP);
    assert_eq!(payloads(&log), [b"a"], "{label}");
    send(&log, vec![on_s(b"b", Some(0))]).wait().unwrap();
    send(&log, vec![on_s(b"c", Some(1))]).wait().unwrap();
    drop(log);
    sim.crash(Crash::PowerLoss, lost);
    let log = open_rolling(sim, EVERY_GROUP);
    assert_eq!(payloads(&log), [b"a", b"b", b"c"], "{label}");
}

/// Given a whole closing run that open finds unflushed and starts to rewrite
/// When the open crashes before or after each of the rewrite's calls, in every mode, or its write
/// or flush fails
/// Then a failed open does not retry the call, and the next open, a roll past the segment and a
/// power loss still keep every record
///
/// Cases: KEY-FRAMES-CRASH, ORACLE-5
#[test]
fn a_crash_or_fault_inside_opens_rewrite_of_the_run_recovers() {
    bounded(|| {
        let (seed, start) = unflushed_run();
        let base = Sim::replay(seed, &start);
        base.crash(Crash::Kill, 0);
        let before = base.trace().1;
        drop(open_rolling(&base, EVERY_GROUP));
        let after = base.trace().1;
        // Open's own reads of the segment come first; the rewrite is its last four calls there.
        let calls: Vec<usize> = (before.len()..after.len())
            .filter(|&i| {
                matches!(&after[i], Event::Call(call, _, _)
                if call.purpose == Purpose::Recovery && call.path == Path::new(&raw::segment(0)))
            })
            .collect();
        let rewrite = &calls[calls.len() - 4..];
        let ops: Vec<_> = rewrite
            .iter()
            .map(|&i| match &after[i] {
                Event::Call(call, _, _) => std::mem::discriminant(&call.op),
                _ => unreachable!(),
            })
            .collect();
        let expected = [Op::Open, Op::Read(0, 0), Op::Write(0, vec![]), Op::SyncAll];
        assert_eq!(
            ops,
            expected
                .iter()
                .map(std::mem::discriminant)
                .collect::<Vec<_>>()
        );
        for &i in rewrite {
            for cut in [i, i + 1] {
                for mode in MODES {
                    for lost in 0..8 {
                        let replay = Sim::replay(seed, &after[..cut]);
                        replay.crash(mode, lost);
                        roll_past_and_lose_power(
                            &replay,
                            lost,
                            &format!("cut {cut} {mode:?} {lost}"),
                        );
                    }
                }
            }
        }
        for &i in &rewrite[2..] {
            let Event::Call(call, _, _) = &after[i] else {
                unreachable!()
            };
            let faults = match call.op {
                Op::Write(..) => vec![Fault::Partial(1), Fault::NoSpace],
                _ => vec![Fault::error(std::io::ErrorKind::Other).unwrap()],
            };
            for fault in faults {
                for lost in 0..8 {
                    let label = format!("{:?} {fault:?} {lost}", call.op);
                    let replay = Sim::replay(seed, &before);
                    replay.inject(call.clone(), fault.clone());
                    let opened = SegmentLog::with_storage(
                        Path::new("/log"),
                        options(),
                        Arc::new(replay.clone()),
                    );
                    assert!(opened.is_err(), "{label}");
                    let trace = replay.trace().1;
                    let last = trace.iter().rev().find_map(|event| match event {
                        Event::Call(last, _, _) => Some(last),
                        _ => None,
                    });
                    assert_eq!(
                        last,
                        Some(call),
                        "{label}: no call after the failure (ADR 0004)"
                    );
                    replay.crash(Crash::PowerLossTorn, lost);
                    roll_past_and_lose_power(&replay, lost, &label);
                }
            }
        }
    });
}

/// Given a closing run whose second flush failed, so that its footer and locator are readable but
/// never durable, even when the device flushes the file later
/// When the log reopens, rolls past that segment, and the machine then loses power
/// Then the log still opens with every record, because open wrote the run back before its flush
///
/// Cases: KEY-FRAMES-CRASH, ORACLE-5
#[test]
fn a_closing_run_whose_flush_failed_is_made_durable_by_open() {
    bounded(|| {
        let flush = Call::new(raw::segment(0), Purpose::Roll, Op::SyncData);
        for lost in 0..16 {
            let sim = Sim::new(654);
            let log = open_rolling(&sim, EVERY_GROUP);
            send(&log, vec![on_s(b"a", None)]).wait().unwrap();
            // The first flush is the key frames'; while it is held, the fault waits for the second.
            let first = sim.hold(flush.clone());
            let pending = send(&log, vec![on_s(b"b", Some(0))]);
            first.wait();
            sim.inject(
                flush.clone(),
                Fault::error(std::io::ErrorKind::Other).unwrap(),
            );
            first.release(None);
            assert!(pending.wait().is_err(), "a failed flush poisons the writer");
            drop(log);
            roll_past_and_lose_power(&sim, lost, &format!("lost {lost}"));
        }
    });
}
