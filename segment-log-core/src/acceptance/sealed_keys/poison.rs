use super::*;
use crate::{
    codec,
    storage::{
        Call, Op, Storage,
        sim::{Crash, Event, Fault},
    },
};
use std::io::ErrorKind;

fn segment_zero(sim: &Sim) -> Vec<u8> {
    raw::segments(sim).remove(0).1
}

fn rewrite(sim: &Sim, bytes: Vec<u8>) {
    let path = raw::segment(0);
    sim.call(Call::new(&path, Purpose::Open, Op::Truncate(0)))
        .unwrap();
    sim.call(Call::new(&path, Purpose::Open, Op::Write(0, bytes)))
        .unwrap();
}

struct Reads {
    page: (usize, Call),
    envelope: Call,
    frame: (usize, Call),
}

fn reads_of(segment: &[u8]) -> Reads {
    let (groups, run) = raw::split_run(segment);
    let frame = groups.len() - 64;
    let filter = u32::from_le_bytes(run[..4].try_into().unwrap()) as usize + 8;
    let page = groups.len() + filter + 8 + 24;
    let read =
        |purpose, at: usize, len| Call::new(raw::segment(0), purpose, Op::Read(at as u64, len));
    Reads {
        page: (page, read(Purpose::KeyIndex, page, 4096)),
        envelope: read(Purpose::Lookup, 64, 8),
        frame: (frame, read(Purpose::Lookup, 64, frame)),
    }
}

enum Damage {
    Fault(Fault),
    Bytes(Vec<u8>),
}

fn poisoned_lookup(
    target: &Call,
    damage: impl Fn(&[u8]) -> Damage,
    cause: PoisonCause,
    label: &str,
) {
    for buffered in [false, true] {
        let label = format!("{label}, buffered {buffered}");
        let sim = Sim::new(370);
        let hooks = Hooks::default();
        let log = open_hooked(&sim, &hooks);
        commit(&log, vec![keyed(b"z")]);
        commit(&log, vec![keyed(b"a")]);
        let intact = segment_zero(&sim);
        let (new, retry, read) = if buffered {
            let flush = sim.hold(Call::new(ANY_SEG, Purpose::Group, Op::SyncData));
            let previous = log.append(Submit {
                records: vec![keyed(b"previous")],
            });
            flush.wait();
            let new = log.append(Submit {
                records: vec![keyed(b"new")],
            });
            let read = sim.hold(target.clone());
            let retry = log.append(Submit {
                records: vec![keyed(b"z")],
            });
            flush.release(None);
            previous.unwrap().wait().unwrap();
            (Some(new.unwrap()), retry.unwrap(), read)
        } else {
            let read = sim.hold(target.clone());
            let retry = log.append(Submit {
                records: vec![keyed(b"z")],
            });
            (None, retry.unwrap(), read)
        };
        read.wait();
        let queued = log
            .append(Submit {
                records: vec![keyed(b"queued")],
            })
            .unwrap();
        let fault = match damage(&intact) {
            Damage::Fault(fault) => Some(fault),
            Damage::Bytes(bytes) => {
                rewrite(&sim, bytes);
                None
            }
        };
        let released = sim.trace().1.len();
        read.release(fault);
        assert!(
            matches!(retry.wait(), Err(CommitError::Indeterminate)),
            "{label}"
        );
        assert_eq!(log.poison_cause(), Some(cause), "{label}");
        if let Some(new) = new {
            assert!(
                matches!(new.wait(), Err(CommitError::Indeterminate)),
                "{label}"
            );
        }
        assert!(
            matches!(queued.wait(), Err(CommitError::Poisoned)),
            "{label}"
        );
        assert!(matches!(
            log.append(Submit {
                records: vec![keyed(b"later")]
            }),
            Err(AppendError::Poisoned)
        ));
        let kept = log.watermark();
        drop(log);
        assert!(
            !sim.trace().1[released..].iter().any(|event| matches!(event,
                Event::Call(call, _, _) if !matches!(call.op, Op::Read(..)))),
            "{label}: the poisoned writer wrote or flushed"
        );

        rewrite(&sim, intact.clone());
        drop(open_hooked(&sim, &hooks));
        sim.crash(Crash::PowerLoss, 370);
        let log = open_hooked(&sim, &hooks);
        assert_eq!(log.watermark(), kept, "{label}");
        assert_retry(&log, &[b"z", b"a"], &[0, 1]);
    }
}

/// Given a key `z` in a sealed segment
/// When the read of its key index page fails with an I/O error, returns nothing, returns a page
/// with a bad checksum, or returns a page with a valid checksum and a wrong entry count
/// Then the retry of `z` gets `Indeterminate`, and so does a new submit buffered before it in its
/// group
/// And a queued submit and every later append get `Poisoned`, and no write or flush follows
/// And the poison cause is the read's error, or damage at the start of the page
/// And a reopen, a power loss and another reopen keep every record, and the retry then matches
///
/// Cases: POISON-LOOKUP, POISON-CAUSE, ORACLE-7
#[test]
fn a_failed_key_index_page_read_poisons_the_writer() {
    bounded(|| {
        let sim = Sim::new(370);
        let log = open_hooked(&sim, &Hooks::default());
        commit(&log, vec![keyed(b"z")]);
        commit(&log, vec![keyed(b"a")]);
        drop(log);
        let Reads {
            page: (page, target),
            ..
        } = reads_of(&segment_zero(&sim));
        let other = || Fault::error(ErrorKind::Other).unwrap();
        let failed = |kind| failed_read(Purpose::KeyIndex, kind);
        poisoned_lookup(
            &target,
            |_| Damage::Fault(other()),
            failed(ErrorKind::Other),
            "read error",
        );
        poisoned_lookup(
            &target,
            |_| Damage::Fault(Fault::Eof),
            failed(ErrorKind::UnexpectedEof),
            "short read",
        );
        poisoned_lookup(
            &target,
            |_| Damage::Fault(Fault::Corrupt(100, 1)),
            damage_at(0, page),
            "bad page CRC",
        );
        poisoned_lookup(
            &target,
            |intact| {
                let mut bytes = intact.to_vec();
                bytes[page + 4080] = 2;
                let (log_id, base, _) = raw::header_fields(intact);
                let checksum = raw::page_crc(&log_id, base, 0, &bytes[page..page + 4096]);
                bytes[page + 4092..page + 4096].copy_from_slice(&checksum.to_le_bytes());
                Damage::Bytes(bytes)
            },
            damage_at(0, page),
            "wrong entry count",
        );
    });
}

/// Given a key `z` in a sealed segment, whose key index names its group frame
/// When the read of that frame's envelope or of the whole frame fails with an I/O error, returns
/// nothing or returns bytes with a bad checksum, or the frame has a valid checksum over a malformed
/// body
/// Then the retry of `z` gets `Indeterminate`, and so does a new submit buffered before it
/// And a queued submit and every later append get `Poisoned`, and no write or flush follows
/// And the poison cause is the read's error, or damage at the start of the frame
/// And a reopen, a power loss and another reopen keep every record, and the retry then matches
///
/// Cases: POISON-LOOKUP, POISON-CAUSE, ORACLE-7
#[test]
fn a_failed_sealed_frame_read_poisons_the_writer() {
    bounded(|| {
        let sim = Sim::new(370);
        let log = open_hooked(&sim, &Hooks::default());
        commit(&log, vec![keyed(b"z")]);
        commit(&log, vec![keyed(b"a")]);
        drop(log);
        let Reads {
            envelope,
            frame: (frame, target),
            ..
        } = reads_of(&segment_zero(&sim));
        let other = || Fault::error(ErrorKind::Other).unwrap();
        for (read, label) in [(&envelope, "envelope"), (&target, "frame")] {
            poisoned_lookup(
                read,
                |_| Damage::Fault(other()),
                failed_read(Purpose::Lookup, ErrorKind::Other),
                &format!("{label} read error"),
            );
            poisoned_lookup(
                read,
                |_| Damage::Fault(Fault::Eof),
                failed_read(Purpose::Lookup, ErrorKind::UnexpectedEof),
                &format!("{label} short read"),
            );
        }
        poisoned_lookup(
            &envelope,
            |_| Damage::Fault(Fault::Corrupt(0, 0xff)),
            damage_at(0, 64),
            "bad length",
        );
        poisoned_lookup(
            &target,
            |_| Damage::Fault(Fault::Corrupt(8, 1)),
            damage_at(0, 64),
            "bad frame CRC",
        );
        poisoned_lookup(
            &target,
            |intact| {
                let mut bytes = intact.to_vec();
                bytes[64 + 40] = 0; // the first entry's stream length, after the append time
                let (log_id, _, _) = raw::header_fields(intact);
                raw::rechecksum(&log_id, &mut bytes[64..64 + frame]);
                Damage::Bytes(bytes)
            },
            damage_at(0, 64),
            "malformed group",
        );
    });
}

/// Given a sealed segment whose key index entry for `z` names its header, its key filter frame, a position
/// inside its group frame, or a record past the end of that frame
/// When a caller retries `z`
/// Then the retry gets `Indeterminate`, a queued submit and every later append get `Poisoned`, and
/// no write or flush follows
/// And the poison cause is damage at the place that the entry names, or at the page if that place is
/// outside the segment's groups
/// And after a reopen the retry fails the same way, because the damage stays: never a key miss
///
/// Cases: POISON-LOOKUP, POISON-CAUSE, ORACLE-7
#[test]
fn a_key_index_entry_that_names_no_group_frame_poisons_the_writer() {
    bounded(|| {
        let log_id = codec::LogId::new(raw::LOG_ID);
        let z = keyed(b"z");
        let group = codec::encode_group(
            &log_id,
            &codec::Group {
                epoch: 1,
                base_offset: 0,
                append_time: 0,
                entries: vec![codec::Entry {
                    stream: &z.stream,
                    key: z.key.as_deref(),
                    payload: &z.payload,
                    revision: 0,
                }],
            },
        )
        .unwrap();
        let groups = [raw::header(raw::VERSION, 0, 1), group].concat();
        let filter_at = groups.len();
        for (label, position, record) in [
            ("the segment header", 63, 0),
            ("the key filter", filter_at, 0),
            ("inside the group frame", 65, 0),
            ("a record past the frame's count", 64, 1),
        ] {
            let mut entries = [codec::KeyEntry {
                hash: log_id.key_hash(b"z"),
                position: position as u32,
                record,
            }];
            let keys =
                codec::encode_key_frames(&log_id, 0, 1, 1, filter_at as u64, &mut entries).unwrap();
            let footer = codec::encode_footer(
                &log_id,
                1,
                1,
                &codec::Footer {
                    key_filter_position: std::num::NonZeroU64::new(filter_at as u64),
                    streams: vec![codec::StreamTail {
                        stream: &z.stream,
                        last_revision: 0,
                        last_offset: 0,
                        last_position: 64,
                    }],
                },
            )
            .unwrap();
            let pages_at = filter_at + keys.filter.len() + 8 + 24;
            let in_groups = (64..filter_at).contains(&position);
            let damaged = if in_groups { position } else { pages_at };
            let footer_at = filter_at + keys.filter.len() + keys.index.len();
            let locator = codec::encode_locator(&log_id, 1, 1, footer_at as u64);
            let sealed = [groups.clone(), keys.filter, keys.index, footer, locator].concat();
            let sim = Sim::new(371);
            raw::install_segments(&sim, &[(0, sealed), (1, raw::header(raw::VERSION, 1, 1))]);
            for reopen in 0..2 {
                let label = format!("{label}, open {reopen}");
                let log = open_hooked(&sim, &Hooks::default());
                let page = sim.hold(Call::new(
                    raw::segment(0),
                    Purpose::KeyIndex,
                    Op::Read(pages_at as u64, 4096),
                ));
                let retry = log
                    .append(Submit {
                        records: vec![keyed(b"z")],
                    })
                    .unwrap();
                page.wait();
                let queued = log
                    .append(Submit {
                        records: vec![keyed(b"queued")],
                    })
                    .unwrap();
                let released = sim.trace().1.len();
                page.release(None);
                assert!(
                    matches!(retry.wait(), Err(CommitError::Indeterminate)),
                    "{label}"
                );
                assert!(
                    matches!(queued.wait(), Err(CommitError::Poisoned)),
                    "{label}"
                );
                assert_eq!(log.poison_cause(), Some(damage_at(0, damaged)), "{label}");
                assert_eq!(log.watermark(), 1, "{label}");
                drop(log);
                assert!(
                    !sim.trace().1[released..].iter().any(|event| matches!(event,
                        Event::Call(call, _, _) if !matches!(call.op, Op::Read(..)))),
                    "{label}: the poisoned writer wrote or flushed"
                );
            }
        }
    });
}

/// Given a log of five segments of two keyed groups each, where the sealer has not made the fourth
/// segment's closing run durable
/// When the second group of the third, fourth or newest segment gets a bad checksum, and a caller
/// retries its key
/// Then the poison cause is damage in that segment, at the start of that group's frame
/// And so it is when the group is valid and holds another key, in the two segments whose keys the
/// writer holds in memory
///
/// Cases: POISON-LOOKUP, POISON-CAUSE
#[test]
fn damage_gives_the_segment_and_the_frame_it_is_in() {
    bounded(|| {
        let key = |n: u64| format!("k{n}").into_bytes();
        for (base, other_key) in [(4, false), (6, false), (6, true), (8, false), (8, true)] {
            let label = format!("segment {base}, other key {other_key}");
            let sim = Sim::new(372);
            let hooks = Hooks {
                background_seal: true,
                limits: crate::engine::Limits {
                    keyed_records: 2,
                    ..Default::default()
                },
                ..Default::default()
            };
            let options = Options {
                roll_bytes: codec::ROLL_BYTES_LIMIT,
                ..options()
            };
            let storage = Arc::new(sim.clone());
            let log = SegmentLog::with_hooks(Path::new("/log"), options, storage, hooks).unwrap();
            (0..8).for_each(|n| drop(commit(&log, vec![keyed(&key(n))])));
            // The roll that starts segment 6 makes the same call, so the hold comes after it.
            let held = sim.hold(Call::new(raw::segment(6), Purpose::Roll, Op::SyncData));
            (8..10).for_each(|n| drop(commit(&log, vec![keyed(&key(n))])));
            held.wait();
            let segments = raw::segments(&sim);
            let bytes = &segments.iter().find(|(b, _)| *b == base).unwrap().1;
            let frames = raw::frames(bytes);
            let (at, mut frame) = (64 + frames[0].len(), frames[1].to_vec());
            // The first entry's key: after the entry's header and its stream id.
            frame[40 + 16 + b"stream-k0".len()] ^= 1;
            if other_key {
                raw::rechecksum(&raw::log_id(&sim), &mut frame);
            }
            let damage = Op::Write(at as u64, frame);
            sim.call(Call::new(raw::segment(base), Purpose::Open, damage))
                .unwrap();
            let records = vec![keyed(&key(base + 1))];
            let retry = log.append(Submit { records }).unwrap().wait();
            assert!(matches!(retry, Err(CommitError::Indeterminate)), "{label}");
            assert_eq!(log.poison_cause(), Some(damage_at(base, at)), "{label}");
            held.release(None);
        }
    });
}

/// Given a segment after the first, with a key index of two pages, the second damaged
/// When a caller retries its keys until the writer is poisoned
/// Then the poison cause is damage in that segment, at the start of the second page
///
/// Cases: POISON-LOOKUP, POISON-CAUSE
#[test]
fn damage_gives_the_key_index_page_it_is_in() {
    bounded(|| {
        let sim = Sim::new(373);
        let log = open_hooked(&sim, &Hooks::default());
        let key = |n: u32| n.to_le_bytes();
        commit(&log, vec![keyed(b"first")]);
        commit(&log, (0..300).map(|n| keyed(&key(n))).collect());
        commit(&log, vec![keyed(b"last")]);
        let (base, bytes) = raw::segments(&sim).remove(1);
        assert_eq!(base, 1);
        let page = reads_of(&bytes).page.0 + codec::PAGE_SIZE;
        let damage = Op::Write(page as u64, vec![bytes[page] ^ 1]);
        sim.call(Call::new(raw::segment(base), Purpose::Open, damage))
            .unwrap();
        let retry = |n| {
            log.append(Submit {
                records: vec![keyed(&key(n))],
            })
        };
        let poisoned = (0..300).any(|n| retry(n).unwrap().wait().is_err());
        assert!(poisoned);
        assert_eq!(log.poison_cause(), Some(damage_at(base, page)));
    });
}
