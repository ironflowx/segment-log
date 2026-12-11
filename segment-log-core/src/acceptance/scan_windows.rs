//! Open scans the newest segment in read windows: a read holds many frames, and a frame can cross
//! the edge of a window or pass a whole one.
use super::support::{bounded_by, fixtures::*, raw};
use crate::{
    engine::Limits,
    storage::{
        Call, Op, Purpose,
        sim::{Crash, Event},
    },
    *,
};
use std::{path::Path, time::Duration};

/// The smallest window that a test run may set: one group header.
const SMALLEST: u64 = 32;

fn windowed(sim: &Sim, read_window: u64) -> SegmentLog {
    let limits = Limits {
        read_window,
        ..Limits::default()
    };
    // One segment, whatever the test run's roll size is.
    let options = Options {
        roll_bytes: Options::default().roll_bytes,
        ..options()
    };
    open_limited(sim, options, limits)
}

/// One segment of one group for each of `payloads`, and the records that it holds.
fn segment(payloads: &[Vec<u8>]) -> (Vec<u8>, Vec<Record>) {
    let mut bytes = raw::header(raw::VERSION, 0, 1);
    let mut records = vec![];
    for (payload, at) in payloads.iter().zip(0..) {
        bytes.extend(raw::group(1, at, &[payload]));
        records.push(stored(b"s", None, payload, at, at));
    }
    (bytes, records)
}

/// Payloads of different lengths, so that the edges of a window fall in different parts of frames.
fn payloads() -> Vec<Vec<u8>> {
    [3, 40, 0, 25]
        .map(|length| vec![length as u8; length])
        .into()
}

/// Given a newest segment of thousands of one-record groups, with one group longer than a window
/// among them
/// When the log is opened
/// Then the scan reads the segment in windows, not frame by frame: a read for each window that the
/// small frames fill, where a frame that crosses the edge is read again with the next, and two
/// reads for the long group
/// And every record comes back
///
/// Cases: OPEN-SCAN-WINDOWS, READ-BOUNDED
#[test]
fn open_reads_a_segment_of_small_groups_in_windows() {
    const WINDOW: u64 = 4096;
    bounded_by(Duration::from_secs(60), || {
        let mut payloads = vec![vec![7; 16]; 3000];
        payloads[1500] = vec![8; 3 * WINDOW as usize];
        let (bytes, records) = segment(&payloads);
        let small = raw::frames(&bytes)[0].len() as u64;
        let sim = Sim::new(234);
        raw::install(&sim, bytes.clone());
        let reads = || sim.count(Path::new(SEG), Purpose::Recovery, &Op::Read(0, 0));
        let before = reads();
        let log = windowed(&sim, WINDOW);
        let made = (reads() - before) as u64;
        // Each read but the last moves the scan on by at least a window without one small frame.
        let most = (3000 * small).div_ceil(WINDOW - small) + 1 + 2;
        assert!(made <= most, "{made} reads, at most {most}");
        assert_eq!(log.watermark(), 3000);
        assert_records(&log.read(0, 3000).unwrap(), &records);
    });
}

/// Given acknowledged groups, and one more whose flush has not returned
/// When each crash mode interrupts that flush, and the log reopens at every read window from one
/// group header to the whole segment, so that an edge falls on each byte of the frames
/// Then each open keeps every acknowledged record, and the last group only if its bytes are whole
/// And a power loss after that open changes nothing
///
/// Cases: OPEN-SCAN-WINDOWS, ORACLE-1, ORACLE-2, ORACLE-5
#[test]
fn a_crash_gives_the_same_log_at_every_read_window() {
    bounded_by(Duration::from_secs(60), || {
        let (_, records) = segment(&payloads());
        let sim = Sim::new(235);
        let log = windowed(&sim, 64 * 1024);
        let submit = |at: usize| Submit {
            records: vec![NewRecord {
                stream: b"s".to_vec(),
                key: None,
                payload: payloads()[at].clone(),
                expected: at
                    .checked_sub(1)
                    .map_or(ExpectedRevision::Empty, |r| ExpectedRevision::At(r as u64)),
            }],
        };
        let last = payloads().len() - 1;
        for at in 0..last {
            log.append(submit(at)).unwrap().wait().unwrap();
        }
        let acknowledged = raw::bytes(&sim).len();
        let hold = sim.hold(Call::new(ANY_SEG, Purpose::Group, Op::SyncData));
        let pending = log.append(submit(last)).unwrap();
        hold.wait();
        let whole = raw::bytes(&sim);
        let (seed, trace) = sim.trace();
        hold.release(None);
        pending.wait().unwrap();
        drop(log);

        let mut lost = [false; 2];
        for (mode, crash_seed) in [
            (Crash::Kill, 0),
            (Crash::PowerLoss, 1),
            (Crash::PowerLossTorn, 2),
            (Crash::PowerLossTorn, 3),
            (Crash::PowerLossTorn, 4),
        ] {
            let crashed = Sim::replay(seed, &trace);
            crashed.crash(mode, crash_seed);
            let kept = last + usize::from(raw::bytes(&crashed) == whole);
            lost[usize::from(kept == last)] = true;
            for window in SMALLEST..=whole.len() as u64 {
                let check = |sim: &Sim| {
                    let log = windowed(sim, window);
                    assert_records(&log.read(0, 100).unwrap(), &records[..kept]);
                    assert_eq!(log.watermark(), kept as u64, "{mode:?}, window {window}");
                    let now = raw::bytes(sim);
                    assert!(now.len() >= acknowledged && whole.starts_with(&now));
                    // Without the close frame that the drop of this log writes.
                    sim.trace()
                };
                let sim = Sim::replay(seed, &trace);
                sim.crash(mode, crash_seed);
                let (seed, opened) = check(&sim);
                let sim = Sim::replay(seed, &opened);
                sim.crash(Crash::PowerLoss, window);
                check(&sim);
            }
        }
        assert_eq!(
            lost, [true; 2],
            "a crash kept the last group, and one lost it"
        );
    });
}

/// Given acknowledged groups, then a torn group: cut at its first bytes, in its envelope, in its
/// header or before its last byte, or whole with a wrong last byte
/// When the log opens at every read window from one group header to the whole segment, so that the
/// torn group ends inside a window, at its edge and past it
/// Then each open truncates at the start of the torn group and keeps every group before it
///
/// Cases: OPEN-SCAN-WINDOWS, RECOVERY-FIXTURES
#[test]
fn a_torn_tail_is_cut_at_its_start_at_every_read_window() {
    bounded_by(Duration::from_secs(60), || {
        let (whole, records) = segment(&payloads());
        let kept = records.len() - 1;
        let start = whole.len() - raw::frames(&whole)[kept].len();
        let mut tails: Vec<Vec<u8>> = [1, 7, 8, 9, 31, 32, whole.len() - start - 1]
            .map(|length| whole[..start + length].to_vec())
            .into();
        let mut wrong = whole.clone();
        *wrong.last_mut().unwrap() ^= 1;
        tails.push(wrong);
        for torn in tails {
            let sim = Sim::new(236);
            raw::install(&sim, torn.clone());
            let (seed, trace): (u64, Vec<Event>) = sim.trace();
            for window in SMALLEST..=whole.len() as u64 {
                let sim = Sim::replay(seed, &trace);
                let log = windowed(&sim, window);
                let at = format!("{} bytes, window {window}", torn.len());
                assert_eq!(log.watermark(), kept as u64, "{at}");
                assert_records(&log.read(0, 100).unwrap(), &records[..kept]);
                assert_eq!(raw::bytes(&sim), whole[..start], "{at}");
            }
        }
    });
}
