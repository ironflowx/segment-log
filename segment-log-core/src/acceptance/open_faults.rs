use super::support::{bounded, fixtures::*, raw};
use crate::storage::{
    Call, Op, Purpose,
    sim::{Crash, Event, Fault},
};
use crate::*;
use std::{io, path::Path, sync::Arc};

fn try_open(sim: &Sim) -> Result<SegmentLog, OpenError> {
    SegmentLog::with_storage(Path::new("/log"), options(), Arc::new(sim.clone()))
}

/// Given creation or recovery of an acknowledged log
/// When a directory sync, parent sync, recovery rewrite or SyncAll fails, including partial writes and ENOSPC
/// Then open returns Io without a handle or a sync retry and releases the lock
/// And after reboot for metadata failure, a later successful open and power loss preserve acknowledged records
/// Cases: OPEN-FAULTS, OPEN-DIR, ORACLE-1, ORACLE-5
#[test]
fn failed_open_releases_its_lock_and_can_recover_without_sync_retries() {
    bounded(|| {
        for existing in [false, true] {
            let sim = Sim::new(210);
            if existing {
                let log = open(&sim);
                append(&log, b"s").wait().unwrap();
                drop(log);
            }
            let (seed, before) = sim.trace();
            drop(open(&sim));
            let after = sim.trace().1;
            let targets: Vec<_> = after[before.len()..]
                .iter()
                .filter_map(|event| {
                    let Event::Call(call, _, _) = event else {
                        return None;
                    };
                    (matches!(call.op, Op::SyncDir | Op::SyncAll)
                        || (call.purpose == Purpose::Recovery && matches!(call.op, Op::Write(..))))
                    .then_some(call.clone())
                })
                .collect();
            for target in targets {
                let faults = if matches!(target.op, Op::Write(..)) {
                    vec![
                        Fault::Partial(1),
                        Fault::NoSpace,
                        Fault::error(io::ErrorKind::Other).unwrap(),
                    ]
                } else {
                    vec![Fault::NoSpace, Fault::error(io::ErrorKind::Other).unwrap()]
                };
                for fault in faults {
                    let replay = Sim::replay(seed, &before);
                    replay.inject(target.clone(), fault);
                    assert!(
                        matches!(try_open(&replay), Err(OpenError::Io(_))),
                        "{target:?}"
                    );
                    let trace = replay.trace().1;
                    assert_eq!(
                        trace[before.len()..]
                            .iter()
                            .filter(|event| matches!(event, Event::Call(c, _, _) if c == &target))
                            .count(),
                        1,
                        "failed calls must not be retried"
                    );
                    assert!(
                        trace[before.len()..]
                            .iter()
                            .any(|event| matches!(event, Event::Unlock(_))),
                        "failed open must release its lock"
                    );
                    if target.op == Op::SyncDir {
                        assert!(
                            matches!(try_open(&replay), Err(OpenError::Io(_))),
                            "metadata failure remains fatal until reboot"
                        );
                        replay.crash(Crash::PowerLoss, 0);
                    }
                    let log = open(&replay);
                    if existing {
                        assert_record(&log);
                    } else {
                        assert_eq!(log.watermark(), 0);
                        append(&log, b"s").wait().unwrap();
                    }
                    drop(log);
                    replay.crash(Crash::PowerLoss, 0);
                    assert_record(&open(&replay));
                }
            }
        }
    });
}

/// Given a log whose last acknowledged group is whole on storage, with no close frame after it
/// When a read of open's scan returns no bytes, although the file holds the bytes it asked for
/// Then open returns Io from that read and changes no file
/// And a later open, and another after a power loss, read the acknowledged record
/// Cases: OPEN-FAULTS, ORACLE-1
#[test]
fn a_short_read_inside_the_newest_segment_fails_open_and_truncates_nothing() {
    bounded(|| {
        let sim = Sim::new(221);
        install_unclosed_group(&sim);
        let (seed, before) = sim.trace();
        drop(open(&sim));
        let after = sim.trace().1;
        let targets = whole_reads(&after[before.len()..], Purpose::Recovery);
        for (replay, target) in short_reads_fail_open(seed, &before, &targets, try_open)
            .into_iter()
            .zip(&targets)
        {
            for crash in [None, Some(Crash::PowerLoss)] {
                if let Some(mode) = crash {
                    replay.crash(mode, 0);
                }
                let log = open(&replay);
                assert_eq!(log.watermark(), 1, "{target:?} {crash:?}");
                let read = log.read(0, 1).unwrap();
                assert_eq!(read[0].payload, b"a", "{target:?} {crash:?}");
            }
        }
    });
}

/// Given a log whose newest segment holds only its header, as after a roll or at creation
/// When the read of that header returns no bytes, although the file holds them
/// Then open returns Io from that read and changes no file: it does not take the header for a
/// torn one and remove the segment, which would give the log a new id
/// Cases: OPEN-FAULTS
#[test]
fn a_short_read_of_a_whole_newest_header_fails_open_and_removes_nothing() {
    bounded(|| {
        for rolled in [false, true] {
            let sim = Sim::new(222);
            if rolled {
                let first = raw::rolled(
                    [raw::header(raw::VERSION, 0, 1), raw::group(1, 0, &[b"a"])].concat(),
                    1,
                );
                let newest = raw::header(raw::VERSION, 1, 1);
                raw::install_segments(&sim, &[(0, first), (1, newest)]);
            } else {
                let header = raw::header(raw::VERSION, 0, 1);
                raw::install(&sim, header);
            }
            let (seed, before) = sim.trace();
            drop(open(&sim));
            let after = sim.trace().1;
            let newest = Path::new(&raw::segment(u64::from(rolled))).to_path_buf();
            let header_reads: Vec<_> = whole_reads(&after[before.len()..], Purpose::Open)
                .into_iter()
                .filter(|call| call.path == newest && matches!(call.op, Op::Read(0, _)))
                .collect();
            short_reads_fail_open(seed, &before, &header_reads, try_open);
        }
    });
}

/// Given a log whose older segment a roll sealed, and whose newest segment holds no group
/// When a read of the older segment's locator, its footer, its newest group or its closing run
/// returns no bytes, although the file holds them
/// Then open returns Io from that read, not Corrupt, and changes no file
/// Cases: OPEN-FAULTS
#[test]
fn a_short_read_of_an_older_segment_fails_open_with_io() {
    bounded(|| {
        let sim = Sim::new(223);
        let first = [raw::header(raw::VERSION, 0, 1), raw::group(1, 0, &[b"a"])].concat();
        let newest = raw::header(raw::VERSION, 1, 1);
        raw::install_segments(&sim, &[(0, raw::rolled(first, 1)), (1, newest)]);
        let (seed, before) = sim.trace();
        drop(open(&sim));
        let after = &sim.trace().1[before.len()..];
        let older = |call: &Call| call.path == Path::new(&raw::segment(0));
        let targets: Vec<_> = [Purpose::Summary, Purpose::Recovery]
            .into_iter()
            .flat_map(|purpose| whole_reads(after, purpose))
            .filter(older)
            .collect();
        short_reads_fail_open(seed, &before, &targets, try_open);
    });
}

/// Given a log whose older segment a roll sealed, and whose newest segment holds no group
/// When the read of the older segment's footer and locator, which open writes back in place,
/// returns one wrong byte, for each byte of that read
/// Then open fails with Corrupt at that segment's footer and changes no file
/// And a later open without the fault reads the acknowledged record
/// Cases: OPEN-FAULTS, ORACLE-1
#[test]
fn a_wrong_byte_in_the_footer_that_open_writes_back_fails_open_and_changes_nothing() {
    bounded(|| {
        let sim = Sim::new(259);
        let first = [raw::header(raw::VERSION, 0, 1), raw::group(1, 0, &[b"a"])].concat();
        let newest = raw::header(raw::VERSION, 1, 1);
        raw::install_segments(&sim, &[(0, raw::rolled(first, 1)), (1, newest)]);
        let (seed, before) = sim.trace();
        drop(open(&sim));
        let older = raw::segment(0);
        let (footer_at, bytes) = sim.trace().1[before.len()..]
            .iter()
            .find_map(|event| match event {
                Event::Call(call, _, _) if call.path == Path::new(&older) => match &call.op {
                    Op::Write(at, bytes) => Some((*at, bytes.len())),
                    _ => None,
                },
                _ => None,
            })
            .expect("open writes the footer back");
        let read = Call::new(&older, Purpose::Recovery, Op::Read(footer_at, bytes));
        for i in 0..bytes {
            let replay = Sim::replay(seed, &before);
            let image = replay.image();
            replay.inject(read.clone(), Fault::Corrupt(i, 1));
            let opened = try_open(&replay).map(|log| log.watermark());
            assert!(
                matches!(opened, Err(OpenError::Corrupt { segment: 0, position }) if position == footer_at),
                "byte {i} gave {opened:?}"
            );
            assert_eq!(replay.image(), image, "byte {i}");
            let log = open(&replay);
            assert_eq!(log.watermark(), 1, "byte {i}");
            assert_eq!(log.read(0, 1).unwrap()[0].payload, b"a", "byte {i}");
        }
    });
}
