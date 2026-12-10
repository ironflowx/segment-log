use super::support::{
    bounded,
    fixtures::*,
    oracle::{self, Answer},
    raw,
};
use crate::engine::Limits;
use crate::storage::{
    Call, Op, Purpose, Storage,
    sim::{Event, Fault},
};
use crate::*;
use std::{path::Path, sync::Arc};

const ROLL_BYTES: u64 = 300;
const UNKEYED: std::ops::Range<u64> = 8..12;

fn rolling() -> Options {
    Options {
        roll_bytes: ROLL_BYTES,
        ..options()
    }
}

/// `open_with` at the 64 KiB read window, whatever the test run's window is, for a scenario that
/// counts lookup reads or places its frames by that window.
fn open_wide(sim: &Sim, options: Options) -> SegmentLog {
    let limits = Limits {
        read_window: WINDOW,
        ..Limits::default()
    };
    open_limited(sim, options, limits)
}

fn open_rolling(sim: &Sim) -> SegmentLog {
    open_with(sim, rolling())
}

fn try_open(sim: &Sim) -> Result<SegmentLog, OpenError> {
    SegmentLog::with_storage(Path::new("/log"), rolling(), Arc::new(sim.clone()))
}

fn once(round: u64) -> NewRecord {
    NewRecord {
        stream: format!("once-{round}").into_bytes(),
        key: (!UNKEYED.contains(&round)).then(|| format!("k{round}").into_bytes()),
        payload: b"only".to_vec(),
        expected: ExpectedRevision::Empty,
    }
}

fn fill(log: &SegmentLog, rounds: std::ops::Range<u64>) -> Vec<Record> {
    let mut records = vec![];
    for round in rounds {
        let submit = Submit {
            records: vec![
                once(round),
                NewRecord {
                    stream: b"live".to_vec(),
                    key: None,
                    payload: round.to_le_bytes().to_vec(),
                    expected: round
                        .checked_sub(1)
                        .map_or(ExpectedRevision::Empty, ExpectedRevision::At),
                },
            ],
        };
        let sent: Vec<_> = submit
            .records
            .iter()
            .map(|r| (r.stream.clone(), r.key.clone(), r.payload.clone()))
            .collect();
        let answer = log.append(submit).unwrap().wait().unwrap();
        for ((stream, key, payload), position) in sent.into_iter().zip(answer.records) {
            records.push(Record {
                offset: position.offset,
                revision: position.revision,
                stream,
                key,
                payload,
            });
        }
    }
    records
}

type Calls = Vec<(Purpose, Op)>;

fn open_counted(sim: &Sim) -> (SegmentLog, Vec<(u64, Calls)>) {
    let before = raw::segments(sim);
    let start = sim.trace().1.len();
    let log = try_open(sim).unwrap();
    let trace = sim.trace().1;
    // Tests build the log key filter inside open. Its reads have their own purpose and come
    // after every read of open's own, so they are not part of what open reads (ADR 0051 rule 7).
    let build = |event: &Event| matches!(event, Event::Call(call, _, _) if call.purpose == Purpose::LogFilter);
    let opened = &trace[start..];
    if let Some(first) = opened.iter().position(build) {
        assert!(
            opened[first..].iter().all(build),
            "open read after the build began"
        );
    }
    let calls = before[..before.len() - 1]
        .iter()
        .map(|(base, _)| {
            let path = raw::segment(*base);
            let calls = opened
                .iter()
                .filter(|event| !build(event))
                .filter_map(|event| match event {
                    Event::Call(call, _, _) if call.path == Path::new(&path) => {
                        Some((call.purpose, call.op.clone()))
                    }
                    _ => None,
                })
                .collect();
            (*base, calls)
        })
        .collect();
    oracle::sealed_unchanged(&before, &raw::segments(sim));
    (log, calls)
}

struct Closing {
    filter_at: u64,
    filter_len: usize,
    footer_at: u64,
    footer_len: usize,
    locator_at: u64,
}

fn closing(segment: &[u8]) -> Closing {
    let frames = raw::frames(segment);
    let [filter, index, footer, locator] = frames[frames.len() - 4..] else {
        unreachable!()
    };
    let locator_at = (segment.len() - locator.len()) as u64;
    let footer_at = locator_at - footer.len() as u64;
    let filter_at = footer_at - (index.len() + filter.len()) as u64;
    Closing {
        filter_at,
        filter_len: filter.len(),
        footer_at,
        footer_len: footer.len(),
        locator_at,
    }
}

fn summary_reads(segment: &[u8]) -> Calls {
    let at = closing(segment);
    vec![
        (Purpose::Open, Op::Read(0, 64)),
        (Purpose::Summary, Op::Open),
        (Purpose::Summary, Op::Read(at.locator_at, 40)),
        (Purpose::Summary, Op::Read(at.footer_at, at.footer_len)),
        (Purpose::KeyFilter, Op::Read(at.filter_at, 8)),
        (Purpose::KeyFilter, Op::Read(at.filter_at, at.filter_len)),
    ]
}

/// What open does to a sealed segment: reads its summary, and, for the second-newest, rewrites its
/// footer and locator in place and flushes them, so that a run found only in the page cache becomes
/// durable (ADR 0073).
fn open_calls(sealed: &[(u64, Vec<u8>)], index: usize) -> Calls {
    let bytes = &sealed[index].1;
    let mut calls = summary_reads(bytes);
    if index + 1 == sealed.len() {
        let at = closing(bytes).footer_at;
        let tail = bytes[at as usize..].to_vec();
        calls.extend([
            (Purpose::Recovery, Op::Open),
            (Purpose::Recovery, Op::Read(at, tail.len())),
            (Purpose::Recovery, Op::Write(at, tail)),
            (Purpose::Recovery, Op::SyncAll),
        ]);
    }
    calls
}

/// Given a log with several sealed segments, some with keyed records and one with none
/// When the log reopens
/// Then from each segment before the newest, open reads only the header, the locator, the footer
/// and the key filter frame, at their exact positions and lengths, and so no group frame
/// And the bytes it reads from key filters are each filter frame and its envelope
///
/// Cases: ORACLE-13, OPEN-LAYOUT, ORACLE-6
#[test]
fn open_reads_only_the_summary_of_each_sealed_segment() {
    bounded(|| {
        let sim = Sim::new(400);
        fill(&open_rolling(&sim), 0..24);
        let segments = raw::segments(&sim);
        let sealed = &segments[..segments.len() - 1];
        assert!(sealed.len() >= 5, "{} sealed segments", sealed.len());
        let filters: Vec<usize> = sealed.iter().map(|(_, b)| closing(b).filter_len).collect();
        assert!(
            filters.contains(&32) && filters.iter().any(|&len| len > 32),
            "sealed segments with and without keyed records: {filters:?}"
        );

        let (log, counted) = open_counted(&sim);
        let mut filter_bytes = 0;
        for (index, ((base, _), (_, calls))) in sealed.iter().zip(counted).enumerate() {
            assert_eq!(calls, open_calls(sealed, index), "segment {base}");
            filter_bytes += calls
                .iter()
                .filter_map(|(purpose, op)| match (purpose, op) {
                    (Purpose::KeyFilter, Op::Read(_, len)) => Some(len),
                    _ => None,
                })
                .sum::<usize>();
        }
        assert_eq!(filter_bytes, filters.iter().map(|len| 8 + len).sum());
        println!(
            "ORACLE-13: open read {filter_bytes} bytes from {} key filters",
            sealed.len()
        );
        assert_eq!(log.watermark(), 48);
    });
}

/// Given a log with several sealed segments, where an early segment's key filter reads back
/// damaged and the last sealed segment's key filter read fails, reads back damaged or panics
/// When the log opens, many times
/// Then every open fails with `Corrupt` at the early segment's key filter, the answer of a load
/// that reads one segment after another
/// And no file changes
///
/// Cases: ORACLE-13, OPEN-LAYOUT, ORACLE-6
#[test]
fn open_reports_the_lowest_segment_with_a_bad_key_filter() {
    bounded(|| {
        let sim = Sim::new(402);
        fill(&open_rolling(&sim), 0..24);
        let segments = raw::segments(&sim);
        let sealed = &segments[..segments.len() - 1];
        let filter_read = |(base, bytes): &(u64, Vec<u8>)| {
            let at = closing(bytes);
            let call = Call::new(
                raw::segment(*base),
                Purpose::KeyFilter,
                Op::Read(at.filter_at, at.filter_len),
            );
            (call, at.filter_at)
        };
        let (low, low_at) = filter_read(&sealed[1]);
        let (high, _) = filter_read(&sealed[sealed.len() - 1]);
        let before = sim.image();
        let later = [
            Fault::error(std::io::ErrorKind::Other).unwrap(),
            Fault::Corrupt(9, 1),
            Fault::Panic,
        ];
        for fault in later {
            for _ in 0..16 {
                sim.inject(low.clone(), Fault::Corrupt(9, 1));
                sim.inject(high.clone(), fault.clone());
                let result = try_open(&sim);
                assert!(
                    matches!(
                        result,
                        Err(OpenError::Corrupt { segment, position })
                            if segment == sealed[1].0 && position == low_at
                    ),
                    "{fault:?}: {:?}",
                    result.err()
                );
            }
        }
        assert_eq!(sim.image(), before);
    });
}

/// Given a log that rolls every few groups, where each round's first stream appears only in the
/// segment that holds it and one stream appends throughout, with keyed and unkeyed records
/// When the log reopens
/// Then the reopen reads no group frame of a segment before the newest
/// And it gives the same watermark, the same head for every stream, and the same `read` results
/// from every offset across segment boundaries as before
/// And a retry and a conflicting reuse of a key in the oldest segment get the same answers
/// before and after
/// And the first read of a sealed segment builds its frame table, which later reads reuse
/// And no segment file is deleted or changed
///
/// Cases: HISTORY, ORACLE-12, ORACLE-13, ORACLE-6, KEY-LIFETIME, KEY-CONFLICT
#[test]
fn a_reopen_after_many_rolls_keeps_every_answer_and_reads_old_segments_lazily() {
    bounded(|| {
        let sim = Sim::new(401);
        let log = open_rolling(&sim);
        let expected = fill(&log, 0..24);
        let streams: std::collections::BTreeSet<Vec<u8>> =
            expected.iter().map(|r| r.stream.clone()).collect();
        let observe = |log: &SegmentLog| {
            let heads: Vec<_> = streams
                .iter()
                .map(|s| log.stream_head(s).map(|h| (h.offset, h.revision)))
                .collect();
            let reads: Vec<_> = (0..=log.watermark())
                .map(|from| format!("{:?}", log.read(from, 3).unwrap()))
                .collect();
            (log.watermark(), heads, reads)
        };
        let retry = |log: &SegmentLog| {
            let mut conflict = once(0);
            conflict.payload.push(1);
            [once(0), conflict].map(|record| {
                Answer::commit(
                    log.append(Submit {
                        records: vec![record],
                    })
                    .unwrap()
                    .wait(),
                )
            })
        };
        let before = (observe(&log), retry(&log));
        assert_eq!(
            before.1,
            [
                Answer::Ack(true, vec![(0, 0)]),
                Answer::Refused("KeyConflict { index: 0 }".into())
            ]
        );
        drop(log);
        let segments = raw::segments(&sim);
        let sealed = &segments[..segments.len() - 1];
        assert!(sealed.len() >= 5, "{} sealed segments", sealed.len());

        let (log, counted) = open_counted(&sim);
        for (index, ((base, _), (_, calls))) in sealed.iter().zip(counted).enumerate() {
            assert_eq!(calls, open_calls(sealed, index), "segment {base}");
        }
        assert_eq!(retry(&log), before.1);
        let lookups = |sim: &Sim| {
            sim.count(
                Path::new(&raw::segment(0)),
                Purpose::Lookup,
                &Op::Read(0, 0),
            )
        };
        let cold = lookups(&sim);
        oracle::history(&log, &expected);
        let first = lookups(&sim) - cold;
        oracle::history(&log, &expected);
        let second = lookups(&sim) - cold - first;
        assert!(
            second < first,
            "the second read of the oldest segment made {second} reads, the first {first}"
        );
        assert_eq!(observe(&log), before.0);
        drop(log);
        assert_eq!(raw::segments(&sim)[..sealed.len()], *sealed);
        assert_eq!(raw::segments(&sim).len(), segments.len());
    });
}

/// Given a reopened log whose oldest segment has no frame table yet, and whose group frames the
/// table walk reads in one call
/// When the first read of that segment meets an I/O error, or bytes that are not a group frame's
/// envelope, during that walk
/// Then that read returns `ReadError::Io`, or `ReadError::Corrupt` naming the segment and the
/// frame's position
/// And the next read walks the segment again and returns every record
///
/// Cases: READ-BOUNDED, ORACLE-12
#[test]
fn a_failed_walk_of_a_sealed_segment_is_an_error_that_the_next_read_retries() {
    bounded(|| {
        let sim = Sim::new(402);
        let expected = fill(&open_rolling(&sim), 0..12);
        let oldest = raw::segments(&sim).remove(0).1;
        let walk = Call::new(
            raw::segment(0),
            Purpose::Lookup,
            Op::Read(64, (closing(&oldest).filter_at - 64) as usize),
        );
        for (fault, corrupt) in [
            (Fault::error(std::io::ErrorKind::Other).unwrap(), false),
            (Fault::Eof, true),
            (Fault::Corrupt(3, 0xff), true),
            (Fault::Corrupt(8, 0xff), true),
            (Fault::Corrupt(20, 1), true),
        ] {
            let log = open_wide(&sim, rolling());
            sim.inject(walk.clone(), fault.clone());
            let result = log.read(0, usize::MAX);
            if corrupt {
                assert!(
                    matches!(
                        result,
                        Err(ReadError::Corrupt {
                            segment: 0,
                            position: 64
                        })
                    ),
                    "{fault:?}: {result:?}"
                );
            } else {
                assert!(matches!(result, Err(ReadError::Io(_))), "{result:?}");
            }
            assert_records(&log.read(0, usize::MAX).unwrap(), &expected);
        }
    });
}

/// Given a sealed segment of about 100 KiB, where a group frame's envelope and body header cross
/// the end of the walk's first read
/// When the log reopens and reads every record
/// Then every record comes back as it was appended
/// And the walk and the read of that segment take a few storage calls, not one for each frame
///
/// Cases: READ-BOUNDED, HISTORY, ORACLE-12
#[test]
fn a_sealed_segment_larger_than_one_walk_read_is_read_in_full() {
    const FRAME: usize = 1040;
    bounded(|| {
        let sim = Sim::new(405);
        let options = || Options {
            roll_bytes: 100_000,
            ..options()
        };
        let log = open_with(&sim, options());
        let mut expected = vec![];
        for round in 0..120u64 {
            let payload = vec![round as u8; FRAME - 57];
            let submit = Submit {
                records: vec![NewRecord {
                    stream: b"s".to_vec(),
                    key: None,
                    payload: payload.clone(),
                    expected: round
                        .checked_sub(1)
                        .map_or(ExpectedRevision::Empty, ExpectedRevision::At),
                }],
            };
            log.append(submit).unwrap().wait().unwrap();
            expected.push(stored(b"s", None, &payload, round, round));
        }
        drop(log);
        let segments = raw::segments(&sim);
        assert_eq!(segments.len(), 2);
        let groups = closing(&segments[0].1).filter_at;
        let frames = raw::frames(&segments[0].1).len() - 4;
        assert!(groups > 64 * 1024, "{groups} bytes of groups");
        let straddler = 64 + 63 * FRAME as u64;
        assert!(straddler < 64 + 64 * 1024 && straddler + 32 > 64 + 64 * 1024);

        let log = open_wide(&sim, options());
        let lookups = || {
            sim.count(
                Path::new(&raw::segment(0)),
                Purpose::Lookup,
                &Op::Read(0, 0),
            )
        };
        let cold = lookups();
        assert_records(&log.read(0, usize::MAX).unwrap(), &expected);
        // The walk reads each 64 KiB once. Then the read takes each kept frame, its window, and
        // at most one frame that runs past the window.
        let reads = lookups() - cold;
        let windows = groups.div_ceil(64 * 1024) as usize;
        assert!(
            reads <= 4 * windows && reads < frames,
            "{reads} reads of {frames} frames"
        );
    });
}

/// The size of every group frame in a windowed segment except its large one.
const SMALL: usize = 1040;
/// A frame that starts in the first 64 KiB of its segment and ends past the first window.
const LARGE: usize = 12_000;
/// The index, within its segment, of the large frame.
const LARGE_AT: u64 = 57;
const WINDOWED_ROLL: u64 = 140_000;
const WINDOW: u64 = 64 * 1024;

fn windowed_options() -> Options {
    Options {
        roll_bytes: WINDOWED_ROLL,
        ..options()
    }
}

/// Opens the log with a frame table budget of `budget` bytes, and writes `sealed` segments, and
/// one record into the next, of one record per group. Each sealed segment holds `LARGE_AT`
/// frames of `SMALL` bytes, one of `LARGE` bytes, then frames of `SMALL` bytes up to the roll.
fn windowed(sim: &Sim, sealed: usize, budget: Option<usize>) -> (SegmentLog, Vec<Record>) {
    let log = open_wide(sim, windowed_options());
    if let Some(budget) = budget {
        log.set_frame_table_budget(budget);
    }
    let mut expected = vec![];
    let (mut segments, mut index, mut length) = (0, 0, 64);
    let mut offset = 0u64;
    while segments < sealed || index == 0 {
        let size = if index == LARGE_AT { LARGE } else { SMALL };
        let payload = vec![offset as u8; size - 57];
        let submit = Submit {
            records: vec![NewRecord {
                stream: b"s".to_vec(),
                key: None,
                payload: payload.clone(),
                expected: offset
                    .checked_sub(1)
                    .map_or(ExpectedRevision::Empty, ExpectedRevision::At),
            }],
        };
        log.append(submit).unwrap().wait().unwrap();
        expected.push(stored(b"s", None, &payload, offset, offset));
        offset += 1;
        (index, length) = (index + 1, length + size as u64);
        if length >= WINDOWED_ROLL {
            (segments, index, length) = (segments + 1, 0, 64);
        }
    }
    let segments = raw::segments(sim);
    assert_eq!(segments.len(), sealed + 1);
    for (_, bytes) in &segments[..sealed] {
        let groups = closing(bytes).filter_at as usize;
        let frames = raw::frames(&bytes[..groups]);
        let large: u64 = 64 + LARGE_AT * SMALL as u64;
        assert_eq!(frames[LARGE_AT as usize].len(), LARGE);
        assert!(large < WINDOW && large + LARGE as u64 > 64 + WINDOW + 32);
        assert!(frames.len() > 2 * LARGE_AT as usize);
    }
    (log, expected)
}

/// The base offsets of the log's segments, oldest first.
fn bases(sim: &Sim) -> Vec<u64> {
    raw::segments(sim)
        .into_iter()
        .map(|(base, _)| base)
        .collect()
}

/// Reads the record at `offset` alone, checks it, and returns the lookup reads that the read made
/// of the segment that starts at `base`.
fn lookups_of(
    sim: &Sim,
    read: impl Fn(u64, usize) -> Result<Vec<Record>, ReadError>,
    expected: &[Record],
    base: u64,
    offset: u64,
) -> usize {
    let count = || {
        sim.count(
            Path::new(&raw::segment(base)),
            Purpose::Lookup,
            &Op::Read(0, 0),
        )
    };
    let before = count();
    let at = offset as usize;
    assert_records(&read(offset, 1).unwrap(), &expected[at..=at]);
    count() - before
}

/// What a sealed windowed segment's table counts against the budget: three kept frames, the first
/// group frame at or after each 64 KiB boundary.
fn windowed_table() -> usize {
    crate::engine::frame_table_charge(3)
}

/// Given a log whose sealed segments each hold many group frames, one of them a frame that runs
/// past its window, and a frame table budget that holds two tables
/// When reads take one record from a kept frame, from a frame inside its window, and from the
/// frame that runs past it, in segments whose tables a roll left or a read built
/// Then those reads make one lookup read, one and two
/// And a read of a segment whose table the budget dropped walks that segment again
/// And with a budget smaller than one table, the table just used is still kept
/// And every record comes back as it was appended
///
/// Cases: READ-BOUNDED, ORACLE-12
#[test]
fn reads_keep_a_bounded_number_of_frame_tables() {
    bounded(|| {
        let sim = Sim::new(406);
        let (log, expected) = windowed(&sim, 4, Some(2 * windowed_table()));
        let bases = bases(&sim);
        let reads = |log: &SegmentLog, segment: usize, at: u64| {
            let base = bases[segment];
            lookups_of(&sim, |o, m| log.read(o, m), &expected, base, base + at)
        };
        let hits = |log: &SegmentLog, segment: usize| {
            assert_eq!(reads(log, segment, 0), 1, "a kept frame");
            assert_eq!(reads(log, segment, 10), 1, "a frame inside its window");
            assert_eq!(reads(log, segment, LARGE_AT), 2, "a frame past its window");
            assert_eq!(reads(log, segment, LARGE_AT + 1), 1, "the next kept frame");
        };
        hits(&log, 3);
        assert!(reads(&log, 0, 0) > 1, "the first rolled table was dropped");
        assert_eq!(reads(&log, 0, 0), 1, "the walk keeps its table");
        assert!(
            reads(&log, 2, 0) > 1,
            "the least recently used table was dropped"
        );
        assert_records(&log.read(0, usize::MAX).unwrap(), &expected);
        drop(log);

        let log = open_wide(&sim, windowed_options());
        log.set_frame_table_budget(2 * windowed_table());
        assert!(reads(&log, 1, 10) > 1, "the first read walks the segment");
        hits(&log, 1);
        assert!(reads(&log, 2, 0) > 1);
        assert!(reads(&log, 0, 0) > 1);
        assert!(reads(&log, 1, 0) > 1, "two later tables dropped the first");

        log.set_frame_table_budget(1);
        assert!(reads(&log, 2, 10) > 1);
        assert_eq!(reads(&log, 2, 10), 1, "the table just used is kept");
        assert!(reads(&log, 0, 0) > 1);
        assert!(
            reads(&log, 2, 10) > 1,
            "a table over the budget goes when another is used"
        );
        assert_records(&log.read(0, usize::MAX).unwrap(), &expected);
    });
}

/// Given a reopened log whose sealed segment holds many group frames, and whose table a read has
/// built by walking it
/// When the body header of a frame inside the segment's first window is damaged afterwards
/// Then a read of any frame in that window fails with `ReadError::Corrupt` naming the damaged
/// frame, after one lookup read and no walk of the segment
/// And reads of the kept frames and of the segment's other windows still return their records
///
/// Cases: READ-BOUNDED, ORACLE-12
#[test]
fn damage_after_a_walk_fails_reads_of_its_window_and_keeps_the_table() {
    bounded(|| {
        let sim = Sim::new(407);
        let (log, expected) = windowed(&sim, 1, None);
        drop(log);
        let log = open_wide(&sim, windowed_options());
        let path = raw::segment(0);
        let count = || sim.count(Path::new(&path), Purpose::Lookup, &Op::Read(0, 0));
        assert_records(&log.read(10, 1).unwrap(), &expected[10..=10]);

        let damaged: u64 = 64 + 30 * SMALL as u64;
        let wrong = 31u64.to_le_bytes().to_vec();
        sim.call(Call::new(
            &path,
            Purpose::Open,
            Op::Write(damaged + 20, wrong),
        ))
        .unwrap();
        for offset in [1, 10, 29, 30, 40, LARGE_AT] {
            let before = count();
            let result = log.read(offset, 1);
            assert!(
                matches!(
                    result,
                    Err(ReadError::Corrupt { segment: 0, position }) if position == damaged
                ),
                "offset {offset}: {:?}",
                result.map(|records| records.len())
            );
            assert_eq!(
                count() - before,
                1,
                "offset {offset}: one window read, no walk"
            );
        }
        let read = |o, m| log.read(o, m);
        for offset in [0, LARGE_AT + 1, LARGE_AT + 10, expected.len() as u64 - 2] {
            assert_eq!(lookups_of(&sim, read, &expected, 0, offset), 1);
        }
    });
}

/// Given a closed log whose oldest sealed segment then gets a first frame with the longest length
/// that its field holds
/// When the log opens, which reads only that segment's summary, and a record of the frame is read
/// Then the read fails with `ReadError::Corrupt` at the frame, and a later segment still reads
///
/// Cases: READ-BOUNDED
#[test]
fn a_frame_length_at_the_top_of_its_range_is_corrupt_and_never_a_panic() {
    bounded(|| {
        let sim = Sim::new(223);
        let (log, expected) = windowed(&sim, 1, None);
        drop(log);
        sim.call(Call::new(
            raw::segment(0),
            Purpose::Open,
            Op::Write(64, u32::MAX.to_le_bytes().to_vec()),
        ))
        .unwrap();
        let log = open_with(&sim, windowed_options());
        let result = log.read(0, 1);
        assert!(
            matches!(
                result,
                Err(ReadError::Corrupt {
                    segment: 0,
                    position: 64
                })
            ),
            "{:?}",
            result.map(|records| records.len())
        );
        let last = expected.len() - 1;
        assert_records(&log.read(last as u64, 1).unwrap(), &expected[last..]);
    });
}

/// A log that rolls after each group of `eight`: one group passes the roll size.
fn rolling_each_group(sim: &Sim) -> SegmentLog {
    open_with(
        sim,
        Options {
            roll_bytes: 300,
            ..options()
        },
    )
}

/// Appends one group of eight records from `offset`, each to its own stream.
fn eight(log: &SegmentLog, offset: u64) -> Vec<Record> {
    let records: Vec<_> = (offset..offset + 8)
        .map(|i| NewRecord {
            stream: format!("s{i}").into_bytes(),
            key: None,
            payload: vec![i as u8; 40],
            expected: ExpectedRevision::Empty,
        })
        .collect();
    let expected = (offset..)
        .zip(&records)
        .map(|(i, r)| stored(&r.stream, None, &r.payload, i, 0))
        .collect();
    log.append(Submit { records }).unwrap().wait().unwrap();
    expected
}

/// A sealed segment and the newest segment, each holding one group of eight records.
fn two_groups(sim: &Sim) -> (SegmentLog, Vec<Record>) {
    let log = rolling_each_group(sim);
    let mut expected = eight(&log, 0);
    expected.extend(eight(&log, 8));
    assert_eq!(bases(sim), [0, 8]);
    (log, expected)
}

/// Given a sealed segment and the newest segment, each holding one group of eight records
/// When a reader pages through each group three records at a time
/// Then each group's frame costs one lookup read, and every page holds the appended records
/// And a read of a group other than the one a read last stopped inside reads its frame again
///
/// Cases: READ-BOUNDED, ORACLE-12
#[test]
fn a_reader_that_pages_through_a_group_reads_its_frame_once() {
    bounded(|| {
        let sim = Sim::new(408);
        let (log, expected) = two_groups(&sim);
        let lookups = |base| {
            sim.count(
                Path::new(&raw::segment(base)),
                Purpose::Lookup,
                &Op::Read(0, 0),
            )
        };
        let page = |from: usize| {
            let end = (from + 3).min(expected.len());
            assert_records(&log.read(from as u64, 3).unwrap(), &expected[from..end]);
        };
        for from in [8, 11, 14] {
            page(from);
        }
        assert_eq!(lookups(8), 1, "the newest segment's pages share one read");
        // The last page runs on into the newest segment's group.
        for from in [0, 3, 6] {
            page(from);
        }
        assert_eq!((lookups(0), lookups(8)), (1, 2));
        page(0);
        assert_eq!(
            lookups(0),
            2,
            "only the frame a read last stopped inside is held"
        );
        // A read that a byte limit stops just before a group has read that group's frame, for the
        // size of its first record.
        let size =
            |r: &Record| r.stream.len() + r.key.as_ref().map_or(0, Vec::len) + r.payload.len();
        let room = expected[..8].iter().map(size).sum::<usize>() + 1;
        assert_records(&log.read_within(0, 16, room).unwrap(), &expected[..8]);
        page(8);
        assert_eq!((lookups(0), lookups(8)), (2, 3));
    });
}

/// Given a reader that stopped inside a group, whose frame is damaged on storage afterwards
/// When the reader reads on inside that group, and then a read stops inside another group
/// Then the first read returns the records that were checked before the damage
/// And the next read of the damaged group fails with `ReadError::Corrupt` at its frame
///
/// Cases: READ-BOUNDED
#[test]
fn a_held_frame_hides_later_damage_until_another_frame_replaces_it() {
    bounded(|| {
        let sim = Sim::new(409);
        let (log, expected) = two_groups(&sim);
        assert_records(&log.read(0, 3).unwrap(), &expected[..3]);
        // A byte of the first record's payload: after the segment header, the frame's envelope
        // and group header, and the record's header and stream id.
        let damage = Op::Write(64 + 40 + 16 + 2 + 5, vec![0xff]);
        sim.call(Call::new(raw::segment(0), Purpose::Open, damage))
            .unwrap();
        assert_records(&log.read(3, 3).unwrap(), &expected[3..6]);
        assert_records(&log.read(8, 3).unwrap(), &expected[8..11]);
        assert!(matches!(
            log.read(0, 3),
            Err(ReadError::Corrupt {
                segment: 0,
                position: 64
            })
        ));
    });
}

/// Given a reader that stopped inside the newest segment's only group
/// When a later group rolls that segment, and the reader reads on inside the first group
/// Then the read returns the first group's records and makes no lookup read
///
/// Cases: READ-BOUNDED
#[test]
fn a_held_frame_serves_reads_after_its_segment_rolls() {
    bounded(|| {
        let sim = Sim::new(411);
        let log = rolling_each_group(&sim);
        let expected = eight(&log, 0);
        assert_records(&log.read(0, 3).unwrap(), &expected[..3]);
        eight(&log, 8);
        assert_eq!(bases(&sim), [0, 8]);
        assert_records(&log.read(3, 3).unwrap(), &expected[3..6]);
        let lookups = sim.count(
            Path::new(&raw::segment(0)),
            Purpose::Lookup,
            &Op::Read(0, 0),
        );
        assert_eq!(lookups, 1, "a roll leaves the frame at its position");
    });
}

/// Given a newest segment that holds five groups of one record each
/// When a read takes all five records, and another starts and stops between them
/// Then each makes one lookup read, and returns the appended records
/// And after a clean reopen and two more groups, reads return the records on both sides of the
/// close frame
/// And once the segment is cut inside its third group, a read fails with `ReadError::Corrupt`
/// at that group
///
/// Cases: READ-BOUNDED, ORACLE-12
#[test]
fn a_read_of_small_groups_in_the_newest_segment_makes_one_lookup_read() {
    bounded(|| {
        let sim = Sim::new(410);
        // A roll size that the groups stay under, whatever the test run's roll size is.
        let open = || {
            open_wide(
                &sim,
                Options {
                    roll_bytes: 1 << 20,
                    ..options()
                },
            )
        };
        let mut expected = vec![];
        let mut append = |log: &SegmentLog, i: u64| {
            let record = NewRecord {
                stream: b"s".to_vec(),
                key: None,
                payload: vec![i as u8; 40],
                expected: i
                    .checked_sub(1)
                    .map_or(ExpectedRevision::Empty, ExpectedRevision::At),
            };
            expected.push(stored(&record.stream, None, &record.payload, i, i));
            let records = vec![record];
            log.append(Submit { records }).unwrap().wait().unwrap();
        };
        let log = open();
        (0..5).for_each(|i| append(&log, i));
        drop(log);
        let log = open();
        (5..7).for_each(|i| append(&log, i));

        let lookups = || {
            sim.count(
                Path::new(&raw::segment(0)),
                Purpose::Lookup,
                &Op::Read(0, 0),
            )
        };
        let before = lookups();
        assert_records(&log.read(0, usize::MAX).unwrap(), &expected);
        assert_eq!(
            lookups() - before,
            1,
            "frames that follow one another share one read"
        );
        assert_records(&log.read(1, 3).unwrap(), &expected[1..4]);
        assert_eq!(lookups() - before, 2);
        assert_records(&log.read(4, 2).unwrap(), &expected[4..6]);

        // A frame: the envelope and group header, then one record's header, stream id and payload.
        let third = 64 + 2 * (40 + 16 + 1 + 40);
        let cut = Op::Truncate(third + 10);
        sim.call(Call::new(raw::segment(0), Purpose::Open, cut))
            .unwrap();
        let read = log.read(0, usize::MAX);
        assert!(
            matches!(read, Err(ReadError::Corrupt { segment: 0, position }) if position == third),
            "{:?}",
            read.map(|records| records.len())
        );
    });
}

fn patched(mut segment: Vec<u8>, back: usize, at: usize, bytes: &[u8]) -> Vec<u8> {
    let frames: Vec<usize> = raw::frames(&segment).iter().map(|f| f.len()).collect();
    let end = segment.len() - frames[frames.len() - back + 1..].iter().sum::<usize>();
    let start = end - frames[frames.len() - back];
    segment[start + at..start + at + bytes.len()].copy_from_slice(bytes);
    raw::rechecksum(&raw::LOG_ID, &mut segment[start..end]);
    segment
}

const LOCATOR: usize = 1;
const FOOTER: usize = 2;
const EPOCH_AT: usize = crate::codec::ENVELOPE_LEN + 4;
const NEXT_AT: usize = crate::codec::ENVELOPE_LEN + 12;
const POSITION_AT: usize = crate::codec::ENVELOPE_LEN + crate::codec::BODY_HEADER_LEN;

fn sealed(base: u64, epoch: u64, payloads: &[&[u8]]) -> Vec<u8> {
    raw::rolled(
        [
            raw::header(raw::VERSION, base, epoch),
            raw::group(epoch, base, payloads),
        ]
        .concat(),
        epoch,
    )
}

/// Given sealed segments whose footer or locator names a next unused offset that is not the
/// next segment's base, or a log with a middle segment missing
/// When the log opens
/// Then open fails with `Gap` naming the segment that does not start where the summary says
/// And no file changes
///
/// Cases: OPEN-LAYOUT, RECOVERY-FIXTURES
#[test]
fn a_summary_that_disagrees_with_the_next_base_is_a_gap() {
    bounded(|| {
        let first = sealed(0, 1, &[b"a", b"b"]);
        let newest = raw::header(raw::VERSION, 3, 1);
        for (segments, gap) in [
            (
                vec![
                    (
                        0,
                        patched(first.clone(), FOOTER, NEXT_AT, &3u64.to_le_bytes()),
                    ),
                    (2, sealed(2, 1, &[b"c"])),
                    (3, newest.clone()),
                ],
                2,
            ),
            (
                vec![
                    (
                        0,
                        patched(first.clone(), LOCATOR, NEXT_AT, &3u64.to_le_bytes()),
                    ),
                    (2, sealed(2, 1, &[b"c"])),
                    (3, newest.clone()),
                ],
                2,
            ),
            (
                vec![
                    (0, first.clone()),
                    (3, sealed(3, 1, &[b"d"])),
                    (4, raw::header(raw::VERSION, 4, 1)),
                ],
                3,
            ),
        ] {
            let sim = Sim::new(403);
            raw::install_segments(&sim, &segments);
            let before = sim.image();
            let result = try_open(&sim);
            assert!(
                matches!(result, Err(OpenError::Gap { segment }) if segment == gap),
                "expected a gap at {gap}: {:?}",
                result.err()
            );
            assert_eq!(sim.image(), before);
        }
    });
}

/// Given a segment with a successor whose locator or footer is not valid on its own bytes: a bad
/// checksum, a lost locator, a footer position or key filter position that names no such frame,
/// a footer of a seal's run, or an epoch below the header's or below the footer's
/// When the log opens
/// Then open fails with `Corrupt` naming that segment and the position of the bad frame
/// And no file changes
///
/// Cases: OPEN-LAYOUT, RECOVERY-FIXTURES, ORACLE-6
#[test]
fn a_bad_summary_in_a_segment_with_a_successor_fails_open_and_changes_nothing() {
    bounded(|| {
        let first = sealed(0, 2, &[b"a", b"b"]);
        let at = closing(&first);
        let mut bad_locator = first.clone();
        bad_locator[at.locator_at as usize + 30] ^= 1;
        let mut bad_footer = first.clone();
        bad_footer[at.footer_at as usize + 30] ^= 1;
        for (damaged, position) in [
            (bad_locator, at.locator_at),
            (bad_footer, at.footer_at),
            (first[..first.len() - 40].to_vec(), at.locator_at - 40),
            (
                patched(
                    first.clone(),
                    LOCATOR,
                    POSITION_AT,
                    &at.filter_at.to_le_bytes(),
                ),
                at.filter_at,
            ),
            (
                patched(first.clone(), LOCATOR, POSITION_AT, &1u64.to_le_bytes()),
                at.locator_at,
            ),
            (
                patched(first.clone(), FOOTER, POSITION_AT, &[0; 8]),
                at.footer_at,
            ),
            (
                patched(
                    first.clone(),
                    FOOTER,
                    POSITION_AT,
                    &(at.filter_at + 8).to_le_bytes(),
                ),
                at.filter_at + 8,
            ),
            (
                patched(first.clone(), FOOTER, EPOCH_AT, &1u64.to_le_bytes()),
                at.footer_at,
            ),
            (
                patched(first.clone(), LOCATOR, EPOCH_AT, &1u64.to_le_bytes()),
                at.locator_at,
            ),
        ] {
            let sim = Sim::new(404);
            raw::install_segments(
                &sim,
                &[
                    (0, damaged),
                    (2, sealed(2, 2, &[b"c"])),
                    (3, raw::header(raw::VERSION, 3, 2)),
                ],
            );
            let before = sim.image();
            let result = try_open(&sim);
            assert!(
                matches!(
                    result,
                    Err(OpenError::Corrupt { segment: 0, position: p }) if p == position
                ),
                "expected corruption at {position}: {:?}",
                result.err()
            );
            assert_eq!(sim.image(), before);
        }
    });
}
