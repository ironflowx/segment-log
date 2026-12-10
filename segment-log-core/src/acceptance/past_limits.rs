//! Segments whose frames each pass their checks, but which no writer of this build could have
//! written: they pass a limit that the writer keeps by rolling first (format.md, Limits).
use super::support::{bounded, fixtures::*, raw};
use crate::{
    codec,
    engine::{Hooks, Limits},
    repair::{Class, plan_with, verify_with},
    storage::sim::Sim,
    *,
};
use std::{path::Path, sync::Arc};

/// Both limits hold exactly three of `segment`'s records, each on its own stream with its own key.
const RECORDS: u64 = 3;
const FOOTER: Limits = Limits {
    footer_body: 24 + 8 + RECORDS as usize * (28 + 1),
    keyed_records: codec::KEYED_RECORD_LIMIT,
    format_version: raw::VERSION,
    read_window: 64 * 1024,
};
const KEYS: Limits = Limits {
    footer_body: codec::FRAME_BODY_LIMIT,
    keyed_records: RECORDS as usize,
    format_version: raw::VERSION,
    read_window: 64 * 1024,
};

/// A segment of `count` groups of one record each, and the position of its last group.
fn segment(version: u16, count: u64) -> (Vec<u8>, u64) {
    let mut bytes = raw::header(version, 0, 1);
    let mut last = 0;
    for offset in 0..count {
        last = bytes.len() as u64;
        let name = [b'a' + offset as u8];
        let group = codec::Group {
            epoch: 1,
            base_offset: offset,
            append_time: 0,
            entries: vec![codec::Entry {
                stream: &name,
                key: Some(&name),
                payload: b"",
                revision: 0,
            }],
        };
        bytes.extend(codec::encode_group(&codec::LogId::new(raw::LOG_ID), &group).unwrap());
    }
    (bytes, last)
}

/// A name, the segments by base offset, and the position of the first segment's last group.
type Layout = (&'static str, Vec<(u64, Vec<u8>)>, u64);

/// The log's segments with `count` records in the first one, one layout for each place where open
/// builds or checks a closing run.
fn layouts(count: u64) -> Vec<Layout> {
    let (groups, last) = segment(raw::VERSION, count);
    let (older, older_last) = segment(3, count);
    let sealed = [groups.clone(), raw::seal_run(&groups, 1)].concat();
    let successor = raw::header(raw::VERSION, count, 1);
    vec![
        ("groups", vec![(0, groups.clone())], last),
        ("a seal's run", vec![(0, sealed)], last),
        (
            "a roll's run",
            vec![(0, raw::rolled(groups.clone(), 1))],
            last,
        ),
        (
            "no run, with a successor",
            vec![(0, groups), (count, successor)],
            last,
        ),
        ("an older version", vec![(0, older)], older_last),
    ]
}

fn open_limited(sim: &Sim, limits: Limits) -> Result<SegmentLog, OpenError> {
    let hooks = Hooks {
        limits,
        ..Default::default()
    };
    SegmentLog::with_hooks(Path::new("/log"), options(), Arc::new(sim.clone()), hooks)
}

/// Given a segment whose streams fill the footer limit exactly, or whose keys fill the key index
/// limit exactly, both scaled for the test
/// When it ends in its groups, in a seal's run or in a roll's run, or lacks its run before a
/// successor, or is of an older format version
/// Then `verify` finds no damage, and the log opens and takes a record or is sealed
/// Given one more group, which passes the limit
/// Then open fails with `Corrupt` at that group and changes no file, `LogReader::open` fails, and
/// `verify` finds a class B group there, which the plan refuses
///
/// Cases: RECOVERY-FIXTURES, ROLL-FOOTER, REPAIR-VERIFY-CLASSES
#[test]
fn a_segment_past_the_writers_limits_is_corrupt_and_never_a_panic() {
    bounded(|| {
        let dir = Path::new("/log");
        for (name, limits) in [("footer", FOOTER), ("keys", KEYS)] {
            for (layout, segments, _) in layouts(RECORDS) {
                let label = format!("{name} full, {layout}");
                let sim = Sim::new(223);
                raw::install_segments(&sim, &segments);
                let report = verify_with(&sim, dir, limits).unwrap();
                assert!(!report.damaged(), "{label}: {:?}", report.findings);
                let log = open_limited(&sim, limits).unwrap_or_else(|e| panic!("{label}: {e:?}"));
                match log.append(submit(b"z")) {
                    Ok(pending) => assert_eq!(pending.wait().unwrap().records[0].offset, RECORDS),
                    Err(refused) => assert!(matches!(refused, AppendError::Sealed), "{label}"),
                }
            }
            for (layout, segments, position) in layouts(RECORDS + 1) {
                let label = format!("{name} passed, {layout}");
                let sim = Sim::new(223);
                raw::install_segments(&sim, &segments);
                let before = sim.image();
                let opened = open_limited(&sim, limits).err();
                assert!(
                    matches!(opened, Some(OpenError::Corrupt { segment: 0, position: p }) if p == position),
                    "{label}: {opened:?}"
                );
                let reader = LogReader::with_limits(dir, Arc::new(sim.clone()), limits).err();
                assert!(
                    matches!(reader, Some(OpenError::Corrupt { segment: 0, position: p }) if p == position),
                    "{label}: {reader:?}"
                );
                let report = verify_with(&sim, dir, limits).unwrap();
                let found = &report.findings[0];
                assert_eq!(
                    (found.class, found.segment, found.position),
                    (Class::B, 0, position),
                    "{label}: {found:?}"
                );
                let planned = plan_with(&sim, dir, limits).unwrap();
                assert!(
                    planned.plan.is_none() && planned.refusal.is_some(),
                    "{label}"
                );
                assert!(sim.image() == before, "{label}: a file changed");
            }
        }
    });
}
