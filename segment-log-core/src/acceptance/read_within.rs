//! `read_within`: a read that stops at a byte limit (ADR 0078).
use super::support::{bounded, fixtures::*, raw};
use crate::{
    engine::SteppedLog,
    storage::{Call, Op, Purpose, Storage},
    *,
};
use std::{path::Path, sync::Arc};

/// Three segments: two rolled, with groups of three records and one, and a newest one with two
/// groups. Each record of stream `s` has 1, 3, 2, 60, 1, 4 and 5 payload bytes in turn, so its size
/// is one byte more.
const PAYLOADS: [usize; 7] = [1, 3, 2, 60, 1, 4, 5];

fn segments() -> Vec<(u64, Vec<u8>)> {
    let payloads: Vec<Vec<u8>> = PAYLOADS.iter().map(|&len| vec![len as u8; len]).collect();
    let group = |from: usize, to: usize| {
        let payloads: Vec<&[u8]> = payloads[from..to].iter().map(Vec::as_slice).collect();
        raw::group(1, from as u64, &payloads)
    };
    let header = |base| raw::header(raw::VERSION, base, 1);
    vec![
        (0, raw::rolled([header(0), group(0, 3)].concat(), 1)),
        (3, raw::rolled([header(3), group(3, 4)].concat(), 1)),
        (4, [header(4), group(4, 5), group(5, 7)].concat()),
    ]
}

/// The records at `range` of the log.
fn stored_at(range: std::ops::Range<usize>) -> Vec<Record> {
    range
        .map(|i| {
            stored(
                b"s",
                None,
                &vec![PAYLOADS[i] as u8; PAYLOADS[i]],
                i as u64,
                i as u64,
            )
        })
        .collect()
}

/// Given a log of three segments, whose groups hold one to three records of known sizes
/// When `read_within` runs with a byte limit at the end of a record, one byte under it, one byte
/// over it, at 0 and with none
/// Then it returns the longest prefix of what `read` returns whose stream ids, keys and payloads
/// fit in the limit, across groups and segments
/// And it returns one record when the first is larger than the limit, or when the limit is 0
/// And it returns none only when `max` is 0 or `from` is at or past the watermark
/// And a stepped log keeps to the limit too
/// Cases: READ-BOUNDED
#[test]
fn a_byte_limit_gives_the_longest_prefix_and_at_least_one_record() {
    bounded(|| {
        let sim = Sim::new(228);
        raw::install_segments(&sim, &segments());
        let log = open(&sim);
        let count = PAYLOADS.len();
        for from in 0..count {
            let mut size = 0;
            for to in from + 1..=count {
                size += PAYLOADS[to - 1] + 1;
                let check = |max, bytes, end| {
                    let read = log.read_within(from as u64, max, bytes).unwrap();
                    assert_records(&read, &stored_at(from..end));
                };
                check(usize::MAX, size, to);
                check(usize::MAX, size + 1, to);
                check(usize::MAX, size - 1, (to - 1).max(from + 1));
                check(to - from, usize::MAX, to);
            }
            let first = log.read_within(from as u64, usize::MAX, 0).unwrap();
            assert_records(&first, &stored_at(from..from + 1));
            let none = log.read_within(from as u64, 0, usize::MAX).unwrap();
            assert!(none.is_empty());
        }
        for from in [count as u64, u64::MAX] {
            assert!(log.read_within(from, 1, 0).unwrap().is_empty());
        }
        drop(log);
        let (storage, clock) = (Arc::new(sim.clone()), Arc::new(sim));
        let stepped = SteppedLog::open(Path::new("/log"), Options::default(), storage, clock);
        let read = stepped.unwrap().read_within(0, usize::MAX, 6).unwrap();
        assert_records(&read, &stored_at(0..2));
    });
}

/// Given a log of three segments, sealed, and a group with a bad checksum, in a rolled segment or
/// in the newest
/// When `read_within` reads the records before it, with room in the limit for more
/// Then it fails with `Corrupt` at that group, because only the group gives the next record's size
/// And with a `max` or a byte limit that the records before the group fill, it returns them
/// Cases: READ-BOUNDED
#[test]
fn damage_just_after_the_records_that_fit_fails_the_read() {
    bounded(|| {
        // The third segment's second group, and the second segment's only one.
        for (segment, offset) in [(4, 5), (3, 3)] {
            let sim = Sim::new(229);
            let mut segments = segments();
            let newest = &mut segments[2].1;
            newest.extend(raw::seal_run(newest, 1));
            raw::install_segments(&sim, &segments);
            let reader = LogReader::with_storage(Path::new("/log"), Arc::new(sim.clone())).unwrap();
            let bytes = &segments.iter().find(|(b, _)| *b == segment).unwrap().1;
            let position = match segment {
                4 => 64 + raw::frames(bytes)[0].len(),
                _ => 64,
            };
            let byte = Op::Write(position as u64 + 40, vec![bytes[position + 40] ^ 1]);
            sim.call(Call::new(raw::segment(segment), Purpose::Open, byte))
                .unwrap();
            let from = offset - 1;
            let size = PAYLOADS[from as usize] + 1;
            let read = reader.read_within(from, 2, size + 1);
            assert!(
                matches!(&read, Err(ReadError::Corrupt { segment: s, position: p }) if (*s, *p) == (segment, position as u64)),
                "{read:?}"
            );
            // Neither needs the size of the record after it.
            for (max, bytes) in [(1, size + 1), (2, size)] {
                let read = reader.read_within(from, max, bytes).unwrap();
                assert_records(&read, &stored_at(from as usize..offset as usize));
            }
        }
    });
}
