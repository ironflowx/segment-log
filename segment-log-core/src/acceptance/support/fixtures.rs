use crate::engine::{Hooks, Limits};
pub(crate) use crate::storage::sim::Sim;
use crate::storage::{
    Call, Op, Purpose, Value,
    sim::{Event, Fault, Outcome},
};
use crate::*;
use std::{io, path::Path, sync::Arc, time::Duration};
pub(crate) const SEG: &str = "/log/00000000000000000000.seg";
/// Any segment file of the log, for a held, injected or counted call of a group.
pub(crate) const ANY_SEG: &str = "/log/*.seg";
pub(crate) const EVERY_GROUP: u64 = crate::codec::HEADER_LEN as u64 + 1;
pub(crate) fn options() -> Options {
    Options {
        linger: Duration::ZERO,
        roll_bytes: super::roll_size::roll_bytes(Options::default().roll_bytes),
        ..Options::default()
    }
}
pub(crate) fn open(sim: &Sim) -> SegmentLog {
    open_with(sim, options())
}
/// Opens the log at `/log`, and checks that recovery left every sealed segment as it was.
pub(crate) fn open_with(sim: &Sim, options: Options) -> SegmentLog {
    open_limited(sim, options, Limits::default())
}
pub(crate) fn open_limited(sim: &Sim, options: Options, limits: Limits) -> SegmentLog {
    let before = super::raw::segments(sim);
    let hooks = Hooks {
        limits,
        ..Hooks::default()
    };
    let log =
        SegmentLog::with_hooks(Path::new("/log"), options, Arc::new(sim.clone()), hooks).unwrap();
    super::oracle::sealed_unchanged(&before, &super::raw::segments(sim));
    log
}
pub(crate) fn submit(stream: &[u8]) -> Submit {
    Submit {
        records: vec![NewRecord {
            stream: stream.to_vec(),
            expected: ExpectedRevision::Empty,
            key: Some(b"key".to_vec()),
            payload: vec![0, 255, 7],
        }],
    }
}
pub(crate) fn append(log: &SegmentLog, stream: &[u8]) -> Pending {
    let result = log.append(submit(stream));
    assert!(result.is_ok(), "valid append must be admitted");
    result.unwrap_or_else(|_| unreachable!())
}
pub(crate) fn assert_record(log: &SegmentLog) {
    let records = log.read(0, 100).unwrap();
    assert_eq!(records.len(), 1);
    let r = &records[0];
    assert_eq!((r.offset, r.revision), (0, 0));
    assert_eq!(r.stream, b"s");
    assert_eq!(r.key.as_deref(), Some(b"key".as_slice()));
    assert_eq!(r.payload, [0, 255, 7]);
    assert_eq!(log.watermark(), 1);
    let head = log.stream_head(b"s").unwrap();
    assert_eq!((head.offset, head.revision), (0, 0));
}

pub(crate) fn log_id(sim: &Sim) -> crate::codec::LogId {
    crate::codec::LogId::new(super::raw::log_id(sim))
}

pub(crate) fn first_frame(sim: &Sim) -> Vec<u8> {
    crate::codec::encode_group(
        &log_id(sim),
        &crate::codec::Group {
            epoch: 1,
            base_offset: 0,
            append_time: 0,
            entries: vec![crate::codec::Entry {
                stream: b"s",
                key: Some(b"key"),
                payload: &[0, 255, 7],
                revision: 0,
            }],
        },
    )
    .unwrap()
}

pub(crate) fn epoch_fixture(
    sim: &Sim,
    header_epoch: u64,
    group_epoch: Option<u64>,
    invalid_tail: bool,
) {
    use crate::storage::{Call, Op, Purpose, Storage};
    drop(open(sim));
    let mut bytes = crate::codec::encode_header(&crate::codec::Header {
        version: 3,
        log_id: super::raw::LOG_ID,
        base_offset: 0,
        epoch: header_epoch,
    })
    .to_vec();
    if let Some(epoch) = group_epoch {
        bytes.extend(
            crate::codec::encode_group(
                &crate::codec::LogId::new(super::raw::LOG_ID),
                &crate::codec::Group {
                    epoch,
                    base_offset: 0,
                    append_time: 0,
                    entries: vec![crate::codec::Entry {
                        stream: b"s",
                        key: None,
                        payload: b"",
                        revision: 0,
                    }],
                },
            )
            .unwrap(),
        );
    }
    if invalid_tail {
        bytes.extend([0xff; 9]);
    }
    sim.call(Call::new(SEG, Purpose::Recovery, Op::Truncate(0)))
        .unwrap();
    sim.call(Call::new(SEG, Purpose::Recovery, Op::Write(0, bytes)))
        .unwrap();
    sim.call(Call::new(SEG, Purpose::Recovery, Op::SyncAll))
        .unwrap();
}

pub(crate) fn assert_records(actual: &[Record], expected: &[Record]) {
    assert_eq!(actual.len(), expected.len());
    for (a, e) in actual.iter().zip(expected) {
        assert_eq!((a.offset, a.revision), (e.offset, e.revision));
        assert_eq!(
            (&a.stream, &a.key, &a.payload),
            (&e.stream, &e.key, &e.payload)
        );
    }
}

pub(crate) fn stored(
    stream: &[u8],
    key: Option<&[u8]>,
    payload: &[u8],
    offset: u64,
    revision: u64,
) -> Record {
    Record {
        stream: stream.to_vec(),
        key: key.map(<[u8]>::to_vec),
        payload: payload.to_vec(),
        offset,
        revision,
    }
}

/// The poison cause that the last failed call of the trace must give.
pub(crate) fn failed_call(sim: &Sim) -> PoisonCause {
    let failure = |event: &Event| match event {
        Event::Call(call, Some(_), Outcome::Error(kind)) => Some(PoisonCause::Io {
            purpose: call.purpose,
            kind: *kind,
            code: None,
        }),
        Event::Call(_, Some(_), Outcome::Panic) => Some(PoisonCause::Panicked),
        _ => None,
    };
    sim.trace().1.iter().rev().find_map(failure).unwrap()
}

/// The poison cause that a failed read for `purpose` must give.
pub(crate) fn failed_read(purpose: Purpose, kind: io::ErrorKind) -> PoisonCause {
    PoisonCause::Io {
        purpose,
        kind,
        code: None,
    }
}

/// The poison cause that damage in the frame or page at `position` must give.
pub(crate) fn damage_at(segment: u64, position: usize) -> PoisonCause {
    PoisonCause::Corrupt {
        segment,
        position: position as u64,
    }
}

/// A log of one acknowledged record with payload `a`, as a crash leaves it: one group frame and no
/// close frame after it. Built by hand, because a log that is dropped writes a close frame, which
/// proves its last group.
pub(crate) fn install_unclosed_group(sim: &Sim) {
    use super::raw;
    let group = raw::group(1, 0, &[b"a"]);
    raw::install(sim, [raw::header(raw::VERSION, 0, 1), group].concat());
}

/// Each read for `purpose` in `trace` that returned every byte it asked for, so that a read that
/// returns short there breaks the storage trait's rule (api.md).
pub(crate) fn whole_reads(trace: &[Event], purpose: Purpose) -> Vec<Call> {
    let reads: Vec<_> = trace
        .iter()
        .filter_map(|event| match event {
            Event::Call(call, None, Outcome::Ok(Value::Bytes(bytes)))
                if call.purpose == purpose =>
            {
                matches!(call.op, Op::Read(_, length) if length == bytes.len())
                    .then_some(call.clone())
            }
            _ => None,
        })
        .collect();
    assert!(!reads.is_empty(), "no whole read for {purpose:?}");
    reads
}

/// A replay of `before` in which the read `target` returns no bytes, although the file holds them.
pub(crate) fn short_read(seed: u64, before: &[Event], target: &Call) -> Sim {
    let replay = Sim::replay(seed, before);
    replay.inject(target.clone(), Fault::Eof);
    replay
}

/// Whether `error` is the one that a read that returned short gives.
pub(crate) fn is_short_read(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::UnexpectedEof
}

/// For each read in `targets`, runs `open` on a replay of `before` in which that read returns
/// short, and checks that open fails with that read's `Io` and changes no file. Returns the
/// replays, for the checks that follow the fault.
pub(crate) fn short_reads_fail_open(
    seed: u64,
    before: &[Event],
    targets: &[Call],
    open: impl Fn(&Sim) -> Result<SegmentLog, OpenError>,
) -> Vec<Sim> {
    targets
        .iter()
        .map(|target| {
            let replay = short_read(seed, before, target);
            let image = replay.image();
            let opened = open(&replay).map(|log| log.watermark());
            assert!(
                matches!(&opened, Err(OpenError::Io(e)) if is_short_read(e)),
                "{target:?} gave {opened:?}"
            );
            assert_eq!(replay.image(), image, "{target:?}");
            replay
        })
        .collect()
}
