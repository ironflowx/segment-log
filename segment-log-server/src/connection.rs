//! One connection: a thread that reads requests and calls the core, and a thread that writes each
//! answer in request order (ADR 0057, ADR 0058).

use crate::log::Log;
use crate::protocol::{self, Admit, Answer, HEADER_LEN, Request, Status};
use crate::server::{Slot, Stop};
use segment_log_core::{CommitError, Committed, Pending};
use std::io::{self, BufReader, Read, Write};
use std::sync::mpsc::{Receiver, SendError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;

/// Requests read but not yet answered on one connection. The reader stops reading when the
/// writer falls this far behind, or when the queued answers pass one `frame_cap` (`Queued`), so a
/// client that never reads its answers stalls itself, and the server's memory for it stays
/// bounded. protocol.md (step 3) states both bounds; change them together.
const PIPELINE_DEPTH: usize = 64;

enum Job {
    Ready(Vec<u8>),
    /// The append, and the size of its answer if it commits.
    Append(Pending, usize),
}

impl Job {
    fn answer_len(&self) -> usize {
        match self {
            Job::Ready(answer) => answer.len(),
            Job::Append(_, len) => *len,
        }
    }
}

/// The answer bytes of one connection that its two threads have queued but not written, or `None`
/// once the answer thread writes no more.
struct Queued {
    bytes: Mutex<Option<usize>>,
    changed: Condvar,
    /// The reader has stopped for room at least once.
    #[cfg(test)]
    waited: std::sync::atomic::AtomicBool,
}

impl Queued {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            bytes: Mutex::new(Some(0)),
            changed: Condvar::new(),
            #[cfg(test)]
            waited: Default::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Option<usize>> {
        // A panic while holding this lock leaves only plain data behind, so keep going.
        self.bytes.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, change: impl FnOnce(usize) -> Option<usize>) {
        let mut bytes = self.lock();
        *bytes = bytes.and_then(change);
        self.changed.notify_one();
    }
}

/// The reader's end of the queue.
struct Jobs {
    queue: SyncSender<Job>,
    queued: Arc<Queued>,
}

impl Jobs {
    fn send(&self, job: Job) -> Result<(), SendError<Job>> {
        let len = job.answer_len();
        self.queued.update(|bytes| Some(bytes + len));
        self.queue.send(job)
    }

    /// Waits while the queued answers pass `frame_cap`. An answer is at most about one
    /// `frame_cap`, so a connection queues less than about two. Returns false when the answer
    /// thread writes no more.
    fn wait_for_room(&self, frame_cap: usize) -> bool {
        let full = |bytes: &mut Option<usize>| {
            let full = bytes.is_some_and(|bytes| bytes > frame_cap);
            #[cfg(test)]
            self.queued
                .waited
                .fetch_or(full, std::sync::atomic::Ordering::SeqCst);
            full
        };
        let bytes = self.queued.changed.wait_while(self.queued.lock(), full);
        bytes.unwrap_or_else(|e| e.into_inner()).is_some()
    }
}

/// The answer thread's hold on the count. Dropping it releases the reader, which would otherwise
/// wait forever for a thread that has gone.
struct Answering(Arc<Queued>);

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.update(|_| None);
    }
}

/// Starts both threads. `slot` is released when both have finished with the connection.
///
/// A thread that cannot start fails only this connection: what it would have owned is dropped,
/// which closes the stream and, through the closed queue, ends the other thread.
pub fn serve<S>(stream: S, writer: S, log: Arc<Log>, frame_cap: usize, slot: Slot) -> io::Result<()>
where
    S: Read + Write + Send + 'static,
{
    start(stream, writer, log, frame_cap, slot, Queued::new())
}

fn start<S>(
    stream: S,
    writer: S,
    log: Arc<Log>,
    frame_cap: usize,
    slot: Slot,
    queued: Arc<Queued>,
) -> io::Result<()>
where
    S: Read + Write + Send + 'static,
{
    let (sender, queue) = sync_channel(PIPELINE_DEPTH);
    let answering = Answering(Arc::clone(&queued));
    let jobs = Jobs {
        queue: sender,
        queued,
    };
    let slot = Arc::new(slot);
    let answer_slot = Arc::clone(&slot);
    thread::Builder::new().spawn(move || write_answers(writer, queue, answering, &answer_slot))?;
    // Buffered, so that requests a client wrote together cost one read, not two each.
    let stream = BufReader::new(stream);
    thread::Builder::new().spawn(move || read_requests(stream, &log, frame_cap, &jobs, &slot))?;
    Ok(())
}

/// A poisoned writer cannot recover in place (ADR 0004): the server stops, and a new open recovers.
fn poisoned(status: &Status) -> bool {
    matches!(
        status,
        Status::Poisoned | Status::PoisonedBeforeWrite | Status::Indeterminate
    )
}

/// Stops adding ready answers to one write past this size, so that the write's buffer, a second
/// copy of its answers, stays near the size of one answer.
const BATCH_BYTES: usize = 64 * 1024;

/// Sends every answer that is ready together in one write, in request order: each write costs a
/// packet through the guest's vsock, and the VMM's one muxer thread bounds the packets.
fn write_answers(mut stream: impl Write, queue: Receiver<Job>, answering: Answering, slot: &Slot) {
    let mut head = None;
    let mut bytes = Vec::new();
    loop {
        let Some(job) = head.take().or_else(|| queue.recv().ok()) else {
            return;
        };
        let mut batch = job.answer_len();
        bytes.extend(match job {
            Job::Ready(answer) => answer,
            Job::Append(pending, _) => append_answer(pending.wait(), slot),
        });
        while bytes.len() < BATCH_BYTES {
            let Ok(job) = queue.try_recv() else {
                break;
            };
            let len = job.answer_len();
            match job {
                Job::Ready(answer) => bytes.extend(answer),
                Job::Append(pending, _) => match pending.try_wait() {
                    Ok(result) => bytes.extend(append_answer(result, slot)),
                    Err(pending) => {
                        head = Some(Job::Append(pending, len));
                        break;
                    }
                },
            }
            batch += len;
        }
        if stream.write_all(&bytes).is_err() {
            break;
        }
        bytes.clear();
        answering.0.update(|queued| Some(queued - batch));
    }
    // Nobody gets these answers any more, so the reader stops after the request it has in hand. An
    // append already queued can still poison the writer, and that must stop the server.
    drop((answering, bytes));
    for job in head.into_iter().chain(queue) {
        if let Job::Append(pending, _) = job {
            append_answer(pending.wait(), slot);
        }
    }
}

fn append_answer(result: Result<Committed, CommitError>, slot: &Slot) -> Vec<u8> {
    match result {
        Ok(committed) => protocol::encode_answer(protocol::APPEND, &Answer::Append(&committed)),
        Err(error) => {
            let status = Status::from(error);
            if poisoned(&status) {
                slot.server.stop(Stop::Poisoned);
            }
            failed(protocol::APPEND, status)
        }
    }
}

fn failed(kind: u8, status: Status) -> Vec<u8> {
    protocol::encode_answer(kind, &Answer::Failed(status))
}

/// Returns when the client leaves, after a malformed request, or when the writer has gone.
/// Dropping `jobs` then lets the writer finish the answers already queued.
fn read_requests(mut stream: impl Read, log: &Log, frame_cap: usize, jobs: &Jobs, slot: &Slot) {
    let malformed = || {
        let _ = jobs.send(Job::Ready(failed(
            protocol::MALFORMED_KIND,
            Status::Malformed,
        )));
    };
    let mut greeted = false;
    loop {
        if !jobs.wait_for_room(frame_cap) {
            return;
        }
        let mut header = [0; HEADER_LEN];
        if stream.read_exact(&mut header).is_err() {
            return;
        }
        let Ok(header) = protocol::decode_header(header) else {
            return malformed();
        };
        match protocol::admit(header, frame_cap) {
            Err(_) => return malformed(),
            Ok(Admit::Discard) => {
                let mut body = (&mut stream).take(header.body_len as u64);
                if !greeted
                    || io::copy(&mut body, &mut io::sink()).ok() != Some(header.body_len as u64)
                {
                    return malformed();
                }
                if jobs
                    .send(Job::Ready(failed(protocol::APPEND, Status::TooLarge)))
                    .is_err()
                {
                    return;
                }
                continue;
            }
            Ok(Admit::Read) => {}
        }
        let mut body = vec![0; header.body_len];
        if stream.read_exact(&mut body).is_err() {
            return;
        }
        let Ok(request) = protocol::decode_request(header.kind, &body) else {
            return malformed();
        };
        let job = match request {
            Request::Hello { min, max } if !greeted => {
                let server = (protocol::MIN_VERSION, protocol::MAX_VERSION);
                let Some(version) = protocol::negotiate((min, max), server) else {
                    let _ = jobs.send(Job::Ready(failed(
                        protocol::HELLO,
                        Status::UnsupportedVersion,
                    )));
                    return;
                };
                greeted = true;
                Job::Ready(protocol::encode_answer(
                    protocol::HELLO,
                    &Answer::Hello { version, frame_cap },
                ))
            }
            _ if !greeted => return malformed(),
            Request::Hello { .. } => return malformed(),
            Request::Append(submit) => {
                let len = protocol::append_answer_len(submit.records.len());
                match log.append(submit) {
                    Ok(pending) => Job::Append(pending, len),
                    Err(error) => {
                        let status = Status::from(error);
                        if poisoned(&status) {
                            slot.server.stop(Stop::Poisoned);
                        }
                        Job::Ready(failed(protocol::APPEND, status))
                    }
                }
            }
            Request::Read { from, max } => {
                let bytes = match log.read(from, max, frame_cap) {
                    Ok(records) => {
                        let fit = protocol::fitting_records(&records, frame_cap);
                        protocol::encode_answer(protocol::READ, &Answer::Read(&records[..fit]))
                    }
                    Err(error) => failed(protocol::READ, error.into()),
                };
                Job::Ready(bytes)
            }
            Request::Watermark => Job::Ready(protocol::encode_answer(
                protocol::WATERMARK,
                &Answer::Watermark(log.watermark()),
            )),
            Request::StreamHead(stream) => Job::Ready(protocol::encode_answer(
                protocol::STREAM_HEAD,
                &Answer::StreamHead(log.stream_head(&stream).as_ref()),
            )),
            Request::Seal => Job::Ready(match log.seal() {
                Ok(stop) => {
                    // A sealed log takes no appends, so a writer's work is done (ADR 0058).
                    // The answer still goes out: stopping ends reads, not the queued answers.
                    if stop {
                        slot.server.stop(Stop::Sealed);
                    }
                    protocol::encode_answer(protocol::SEAL, &Answer::Seal)
                }
                Err(error) => {
                    slot.server.stop(Stop::Poisoned);
                    failed(protocol::SEAL, error.into())
                }
            }),
        };
        if jobs.send(job).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Server;
    use segment_log_core::{ExpectedRevision, LogReader, NewRecord, Options, SegmentLog, Submit};
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Sender, channel};
    use std::time::{Duration, Instant};

    /// Both halves of a connection: each read takes from one packet of a fixed list, then
    /// the input ends; every read and write call is recorded.
    #[derive(Clone)]
    struct Stream {
        input: Arc<Mutex<VecDeque<Vec<u8>>>>,
        reads: Arc<AtomicUsize>,
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
        /// The connection's queued bytes as each write began, beside `writes`.
        counted: Arc<Mutex<Vec<usize>>>,
        queued: Arc<Queued>,
        /// Each write waits here: it fails with the error sent, or succeeds once the sender is
        /// gone.
        held: Arc<Mutex<Receiver<io::Error>>>,
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let mut input = self.input.lock().unwrap();
            let Some(packet) = input.front_mut() else {
                return Ok(0);
            };
            let len = packet.len().min(buf.len());
            buf[..len].copy_from_slice(&packet[..len]);
            packet.drain(..len);
            if packet.is_empty() {
                input.pop_front();
            }
            Ok(len)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let counted = self.queued.lock().unwrap();
            if let Ok(error) = self.held.lock().unwrap().recv() {
                return Err(error);
            }
            self.counted.lock().unwrap().push(counted);
            self.writes.lock().unwrap().push(buf.to_vec());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn append(place: usize) -> Request {
        Request::Append(Submit {
            records: vec![NewRecord {
                stream: format!("s{place}").into_bytes(),
                expected: ExpectedRevision::Empty,
                key: None,
                payload: vec![0x5a; 256],
            }],
        })
    }

    /// A connection to its own log, served from `input`.
    struct Served {
        stream: Stream,
        server: Arc<Server>,
        dir: PathBuf,
    }

    /// Opens a log in a new directory, and commits each of `submits` to it.
    fn open_log(options: Options, submits: Vec<Vec<NewRecord>>) -> (SegmentLog, PathBuf) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "segment-log-connection-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        // A directory left by a killed run of a reused process id.
        let _ = std::fs::remove_dir_all(&dir);
        let log = SegmentLog::open(&dir, options).unwrap();
        for records in submits {
            log.append(Submit { records }).unwrap().wait().unwrap();
        }
        (log, dir)
    }

    /// Serves one connection to a log from [`open_log`], whose client sent `input`. The server's
    /// writes wait for the sender that comes back.
    fn serve_log(
        (log, dir): (SegmentLog, PathBuf),
        frame_cap: usize,
        input: VecDeque<Vec<u8>>,
    ) -> (Served, Sender<io::Error>) {
        let (hold, held) = channel();
        let stream = Stream {
            input: Arc::new(Mutex::new(input)),
            reads: Arc::default(),
            writes: Arc::default(),
            counted: Arc::default(),
            queued: Queued::new(),
            held: Arc::new(Mutex::new(held)),
        };
        let server = Server::new(1);
        let slot = server.admit(Box::new(|| {})).unwrap();
        let log = Arc::new(Log::Writer(log));
        let queued = Arc::clone(&stream.queued);
        start(stream.clone(), stream.clone(), log, frame_cap, slot, queued).unwrap();
        let served = Served {
            stream,
            server,
            dir,
        };
        (served, hold)
    }

    impl Served {
        /// The stream, once both of the connection's threads have finished. Each write's answers
        /// were counted until the write ended, and the last write left nothing else counted.
        fn finish(self) -> Stream {
            let started = Instant::now();
            self.server.wait_until_idle(Duration::from_secs(10));
            assert!(started.elapsed() < Duration::from_secs(10), "not finished");
            std::fs::remove_dir_all(self.dir).unwrap();
            {
                let writes = self.stream.writes.lock().unwrap();
                let counted = self.stream.counted.lock().unwrap();
                for (write, counted) in writes.iter().zip(&*counted) {
                    assert!(write.len() <= *counted, "{} of {counted}", write.len());
                }
                assert_eq!(writes.last().map(Vec::len), counted.last().copied());
            }
            self.stream
        }
    }

    fn hello() -> Vec<u8> {
        protocol::encode_request(&Request::Hello {
            min: protocol::MIN_VERSION,
            max: protocol::MAX_VERSION,
        })
    }

    /// Sends Hello and `appends` appends in one burst to a fresh log, and returns the stream once
    /// both of the connection's threads have finished.
    fn burst(appends: usize) -> Stream {
        let mut input = hello();
        (0..appends).for_each(|place| input.extend(protocol::encode_request(&append(place))));
        let (served, hold) = serve_log(
            open_log(Options::default(), vec![]),
            protocol::frame_cap(Options::default().group_byte_cap),
            [input].into(),
        );
        drop(hold);
        served.finish()
    }

    /// Splits the written bytes into answers: (kind, body).
    fn answers(bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut answers = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            answers.push((rest[4], rest[HEADER_LEN..HEADER_LEN + len].to_vec()));
            rest = &rest[HEADER_LEN + len..];
        }
        answers
    }

    /// Given a fresh log and a client that sends Hello and 200 appends in one burst
    /// When the server answers them
    /// Then every answer arrives once, in request order, at offsets 0 to 199
    /// And answers that are ready together share a write, so there are far fewer writes than answers
    #[test]
    fn ready_answers_share_one_write_in_request_order() {
        let stream = burst(200);
        let writes = stream.writes.lock().unwrap();
        let answers = answers(&writes.concat());
        assert_eq!(answers.len(), 201);
        assert_eq!(answers[0].0, protocol::HELLO | 0x80);
        for (place, (kind, body)) in answers[1..].iter().enumerate() {
            assert_eq!(*kind, protocol::APPEND | 0x80, "answer {place}");
            assert_eq!(u16::from_le_bytes([body[0], body[1]]), 0, "answer {place}");
            // Status, deduplicated, 3 reserved, count, then offset and revision (protocol.md).
            let offset = u64::from_le_bytes(body[10..18].try_into().unwrap());
            assert_eq!(offset, place as u64, "answer {place}");
        }
        // Loose, because group formation depends on timing: without sharing it is 201.
        assert!(
            writes.len() <= 100,
            "{} writes for 201 answers",
            writes.len()
        );
    }

    /// Given a client that sends Hello and 200 appends in one burst
    /// When the server reads them
    /// Then it reads the burst in a few large reads, not two reads per request
    #[test]
    fn a_burst_of_requests_costs_few_reads() {
        let stream = burst(200);
        let reads = stream.reads.load(Ordering::SeqCst);
        // Without a buffer it is two for each request, 402 or more.
        assert!(reads <= 100, "{reads} reads for 201 requests");
    }

    /// Four submits of 200 records each, all with the same payload length. The last submit has
    /// payload bytes of its own.
    fn submits(payload_len: usize) -> Vec<Vec<NewRecord>> {
        let record = |place: u16| NewRecord {
            stream: place.to_le_bytes().to_vec(),
            expected: ExpectedRevision::Empty,
            key: None,
            payload: vec![if place < 600 { 0x5a } else { 0x5b }; payload_len],
        };
        let submit = |n: u16| (n * 200..(n + 1) * 200).map(record).collect();
        (0..4).map(submit).collect()
    }

    /// Given a log of 800 records of 4 KiB, or of 800 records with no payload
    /// When a connection asks it for as many records as a client can name
    /// Then it returns only records whose field bytes fit in one `frame_cap`, and no more records
    /// than an answer has room for
    /// And a `--read-only` log returns the same
    /// Cases: TRANSPORT-READ-BYTES
    #[test]
    fn a_read_copies_no_more_than_one_frame_cap_holds() {
        // At 10,000 bytes the count limit ends the read, long before the records' 2 bytes each do.
        for (payload, frame_cap, count) in
            [(4096, 2 << 20, (2 << 20) / 4098), (0, 10_000, 10_000 / 25)]
        {
            let (log, dir) = open_log(Options::default(), submits(payload));
            let writer = Log::Writer(log);
            let read = |log: &Log| log.read(0, u32::MAX, frame_cap).unwrap().len();
            assert_eq!(read(&writer), count);
            writer.seal().unwrap();
            drop(writer);
            assert_eq!(read(&Log::Reader(LogReader::open(&dir).unwrap())), count);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Given a log of 800 records of 4 KiB, whose last group is damaged
    /// When a client reads from offset 0, and from the record before that group, and names the largest `max` there is
    /// Then it gets the records that fill one answer, because the server reads no group far past it
    /// And a read that needs the damaged group fails
    /// Cases: TRANSPORT-READ-BYTES
    #[test]
    fn a_client_that_names_a_large_max_reads_no_more_than_its_answer() {
        let options = Options::default();
        let frame_cap = protocol::frame_cap(options.group_byte_cap);
        let (log, dir) = open_log(options, submits(4096));
        let segment = dir.join(format!("{:020}.seg", 0));
        let mut bytes = std::fs::read(&segment).unwrap();
        *bytes.iter_mut().rfind(|byte| **byte == 0x5b).unwrap() ^= 1;
        std::fs::write(&segment, bytes).unwrap();
        let max = u32::MAX;
        let read = |from| protocol::encode_request(&Request::Read { from, max });
        let input = [hello(), read(0), read(599)].into();
        let (served, hold) = serve_log((log, dir), frame_cap, input);
        drop(hold);
        let answers = answers(&served.finish().writes.lock().unwrap().concat());
        let fit = (frame_cap - 6) / (24 + 4098);
        let (segment, position) = (0, 0);
        let corrupt = Status::Corrupt { segment, position };
        let (whole, damaged) = (&answers[1].1, &answers[2].1);
        assert_eq!(whole[..2], [0, 0]);
        assert_eq!(whole[2..6], (fit as u32).to_le_bytes());
        assert_eq!(damaged[..2], corrupt.code().to_le_bytes());
    }

    /// Requests that the stalled client sends after Hello, each in its own packet.
    const READS: usize = 20;

    /// A client that sent Hello and `READS` reads, from offsets 0 and 1 in turn, and reads no
    /// answer. Any two answers in a row pass `frame_cap`. Returns once the server's reader waits
    /// for room.
    fn stalled() -> (Served, Sender<io::Error>) {
        let options = Options {
            group_byte_cap: 64 * 1024,
            ..Options::default()
        };
        let frame_cap = protocol::frame_cap(options.group_byte_cap);
        let record = |place: u8| NewRecord {
            stream: vec![place],
            expected: ExpectedRevision::Empty,
            key: None,
            payload: vec![0x5a; 30 * 1024],
        };
        let read = |place: usize| {
            let from = place as u64 % 2;
            protocol::encode_request(&Request::Read { from, max: 4 })
        };
        let input = [hello()].into_iter().chain((0..READS).map(read)).collect();
        let (served, hold) = serve_log(
            open_log(options, (0..4).map(|place| vec![record(place)]).collect()),
            frame_cap,
            input,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !served.stream.queued.waited.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the reader never waited");
            thread::yield_now();
        }
        (served, hold)
    }

    /// Given a client that pipelines 20 reads, of which any two answers in a row pass `frame_cap`
    /// When it reads no answer
    /// Then the server takes Hello and two reads, and its reader waits
    /// When the client reads its answers
    /// Then every answer arrives, in full and in request order
    /// Cases: TRANSPORT-QUEUED-BYTES
    #[test]
    fn a_client_that_reads_no_answers_stops_at_one_frame_cap_of_them() {
        let (served, hold) = stalled();
        assert_eq!(served.stream.reads.load(Ordering::SeqCst), 3);
        drop(hold);
        let stream = served.finish();
        let answers = answers(&stream.writes.lock().unwrap().concat());
        assert_eq!(answers.len(), 1 + READS);
        for (place, (kind, body)) in answers[1..].iter().enumerate() {
            assert_eq!(*kind, protocol::READ | 0x80, "answer {place}");
            // Status, count, then the first record's offset (protocol.md).
            let from = place as u64 % 2;
            assert_eq!(
                body[2..6],
                (4 - from as u32).to_le_bytes(),
                "answer {place}"
            );
            assert_eq!(body[6..14], from.to_le_bytes(), "answer {place}");
        }
    }

    /// Given a connection whose reader waits for the client to read its answers
    /// When the client leaves, so the write fails
    /// Then both of the connection's threads finish, and the reader takes no further request
    /// Cases: TRANSPORT-QUEUED-BYTES
    #[test]
    fn a_failed_write_releases_a_reader_that_waits_for_queued_bytes() {
        let (served, hold) = stalled();
        hold.send(io::ErrorKind::BrokenPipe.into()).unwrap();
        assert_eq!(served.finish().reads.load(Ordering::SeqCst), 3);
    }

    /// Given an answer that is ready, and an append behind it whose group is still open
    /// When the write of the first answer fails
    /// Then the answer thread still waits for the append's outcome, which can poison the writer
    /// Cases: TRANSPORT-RESTART
    #[test]
    fn a_failed_write_does_not_drop_the_outcome_of_a_waiting_append() {
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let options = Options {
            linger: Duration::from_millis(300),
            ..Options::default()
        };
        let (log, dir) = open_log(options, Vec::new());
        let Request::Append(submit) = append(0) else {
            unreachable!()
        };
        let (jobs, queue) = sync_channel(2);
        jobs.send(Job::Ready(vec![0])).unwrap();
        jobs.send(Job::Append(log.append(submit).unwrap(), 0))
            .unwrap();
        drop(jobs);
        let slot = Server::new(1).admit(Box::new(|| {})).unwrap();
        write_answers(Gone, queue, Answering(Queued::new()), &slot);
        assert_eq!(log.watermark(), 1);
        drop(log);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
