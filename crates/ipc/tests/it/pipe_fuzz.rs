//! What the fuzzer runs on a data pipe across a channel
//! (`fuzz/fuzz_targets/pipe.rs` includes this file): a writer's end and a
//! reader's end driven by the input, the pipe's bytes in a ring both ends
//! have and its messages between them as the bytes they are on a channel,
//! in order. With a reader that keeps to the protocol, the reader never
//! holds more than the ring does, what it reads is what was written, in
//! order, round the ring, neither end takes the other's messages for bad
//! ones, and once the reader let the pipe go and the messages are all in,
//! the writer has the ring back and writes it no more. With messages the
//! input makes up, the writer takes exactly the reports that claim no
//! more than it sent and the closes of a pipe it still has. The tests here
//! replay `fuzz/regressions/pipe/`.

use std::collections::VecDeque;
use std::sync::Arc;

use bytes::Bytes;
use ipc::core::control::Control;
use ipc::core::frame::BadMessage;
use ipc::core::pipe::{Incoming, Outgoing, ReadReport, Writing};
use ipc::core::region::{HeapMemory, MIN_REGION_LEN, Rings, copy_out_of_ring};
use ipc::data_pipe::{self, Consumer, Producer, Read, TryWriteError};

/// The ring's length: the most the reader holds.
const LEN: usize = MIN_REGION_LEN;
/// The ring's number, and the one the pipe before it had.
const RING: u32 = 7;
const EARLIER_RING: u32 = 8;

fn encoded(control: &Control) -> Vec<u8> {
    let mut payload = Vec::new();
    control.encode(&mut payload);
    payload
}

/// The byte at `at` of what the writer has to send.
fn source(at: usize) -> u8 {
    (at as u8).wrapping_mul(13).wrapping_add((at >> 8) as u8)
}

struct Ends {
    /// How many bytes one of an argument is: how far round the ring a
    /// step goes.
    unit: usize,
    total: usize,
    // The writer's end.
    outgoing: Outgoing,
    rings: Rings<Arc<HeapMemory>>,
    /// The pipe, and the one ended before it, still in its ring.
    earlier: u32,
    pipe: u32,
    sent: usize,
    writing: bool,
    /// The writer has the ring back, and the earlier pipe's.
    returned: bool,
    earlier_returned: bool,
    /// What the writer has sent that no report it took covers.
    unread: u64,
    // Between them, as payloads.
    to_reader: VecDeque<Vec<u8>>,
    to_writer: VecDeque<Vec<u8>>,
    // The reader's end: the ring as it maps it.
    memory: Arc<HeapMemory>,
    incoming: Incoming<Producer>,
    /// What it copied out of the ring: where the next bytes are.
    received: u64,
    consumer: Option<Consumer>,
    report: ReadReport,
    delivered: usize,
    done: bool,
    /// The reader let the pipe go, and said so.
    closed: bool,
    /// The input made up a message the writer took: the reader's own
    /// reports no longer add up, or the ring was taken back from under
    /// it, so only the writer's checks hold.
    forged: bool,
}

impl Ends {
    fn new(unit: usize, total: usize) -> Self {
        let memory = Arc::new(HeapMemory::new(LEN));
        let mut rings = Rings::new(LEN, LEN);
        rings.add(RING, memory.clone()).unwrap();
        assert_eq!(rings.take(1), Some((RING, LEN)));
        let mut outgoing = Outgoing::new();
        // A pipe before it, so its number isn't the first.
        let earlier = outgoing.open(EARLIER_RING, 1).unwrap();
        assert!(outgoing.end(earlier));
        let pipe = outgoing.open(RING, LEN).unwrap();
        let mut ends = Self {
            unit,
            total,
            outgoing,
            rings,
            earlier,
            pipe,
            sent: 0,
            writing: true,
            returned: false,
            earlier_returned: false,
            unread: 0,
            to_reader: VecDeque::new(),
            to_writer: VecDeque::new(),
            memory,
            incoming: Incoming::new(),
            received: 0,
            consumer: None,
            report: ReadReport::new(LEN as u32),
            delivered: 0,
            done: false,
            closed: false,
            forged: false,
        };
        ends.to_reader
            .push_back(encoded(&Control::PipeOpened { pipe, ring: RING }));
        ends
    }

    fn room(&mut self) -> usize {
        let room = self.outgoing.room(self.pipe);
        let expected = match self.writing {
            true => LEN as u64 - self.unread,
            false => 0,
        };
        assert_eq!(room as u64, expected, "the writer's room");
        room
    }

    /// The reader's user lets the pipe go: nothing of it is read from the
    /// ring from now on, and the writer is told, once.
    fn close(&mut self) {
        if self.consumer.take().is_some() {
            drop(self.incoming.cancel(self.pipe));
            self.closed = true;
            self.to_writer
                .push_back(encoded(&Control::PipeClosed { pipe: self.pipe }));
        }
    }

    /// `false` ends the run: the channel was closed over a bad message.
    fn step(&mut self, op: u8, arg: u8) -> bool {
        match op % 8 {
            0 => {
                let len = (usize::from(arg) * self.unit)
                    .min(self.room())
                    .min(self.total - self.sent);
                if self.writing && len > 0 {
                    let bytes: Vec<u8> = (self.sent..self.sent + len).map(source).collect();
                    let at = self.outgoing.writing(self.pipe).unwrap();
                    let expected = Writing {
                        ring: RING,
                        sent: self.sent as u64,
                        unread: self.unread,
                    };
                    assert_eq!(at, expected, "where the next bytes go");
                    assert!(self.rings.write(at.ring, at.sent, at.unread, &bytes));
                    assert!(self.outgoing.sent(self.pipe, len));
                    assert!(!self.outgoing.sent(self.pipe, LEN + 1));
                    self.to_reader.push_back(encoded(&Control::PipeData {
                        pipe: self.pipe,
                        count: len as u32,
                    }));
                    self.sent += len;
                    self.unread += len as u64;
                }
            }
            1 => {
                if self.writing && self.sent == self.total {
                    assert!(self.outgoing.end(self.pipe));
                    self.writing = false;
                    self.to_reader
                        .push_back(encoded(&Control::PipeEnded { pipe: self.pipe }));
                }
            }
            2 => {
                let Some(payload) = self.to_reader.pop_front() else {
                    return true;
                };
                match Control::decode(&payload).unwrap() {
                    Control::PipeOpened { pipe, ring } => {
                        assert_eq!(ring, RING);
                        let (producer, consumer) = data_pipe::create(LEN);
                        self.incoming.opened(pipe, producer).unwrap();
                        self.consumer = Some(consumer);
                    }
                    Control::PipeData { pipe, count } => {
                        if let Some(producer) = self.incoming.get(pipe).unwrap() {
                            // The writer may have the ring for another
                            // pipe once it hears of the close.
                            assert!(!self.closed, "a pipe let go is read from its ring");
                            let mut bytes = Vec::with_capacity(count as usize);
                            assert!(
                                copy_out_of_ring(
                                    &*self.memory,
                                    self.received,
                                    count as usize,
                                    &mut bytes
                                ),
                                "no more than the ring holds at once"
                            );
                            self.received += u64::from(count);
                            match producer.try_write(Bytes::from(bytes)) {
                                Ok(()) => {}
                                // Only a writer given room by a made-up
                                // report sends past the ring's length.
                                Err(TryWriteError::Full) => {
                                    assert!(
                                        self.forged,
                                        "the reader holds more than the ring does"
                                    );
                                    return false;
                                }
                                Err(TryWriteError::Closed) => {
                                    panic!("a pipe still open, its consumer gone")
                                }
                            }
                        }
                    }
                    Control::PipeEnded { pipe } => drop(self.incoming.ended(pipe).unwrap()),
                    other => panic!("the writer sent {other:?}"),
                }
            }
            3 => {
                let Some(consumer) = &mut self.consumer else {
                    return true;
                };
                match consumer.read((usize::from(arg) + 1) * self.unit) {
                    Read::Data(bytes) => {
                        // A writer given room by a made-up report writes
                        // over what the reader has yet to copy out.
                        if !self.forged {
                            for (i, byte) in bytes.iter().enumerate() {
                                assert_eq!(
                                    *byte,
                                    source(self.delivered + i),
                                    "byte {} of the pipe",
                                    self.delivered + i
                                );
                            }
                        }
                        self.delivered += bytes.len();
                        if let Some(count) = self.report.read(bytes.len()) {
                            self.to_writer.push_back(encoded(&Control::PipeRead {
                                pipe: self.pipe,
                                count,
                            }));
                        }
                    }
                    Read::Empty => {}
                    Read::Done => {
                        if !self.forged {
                            assert_eq!(self.delivered, self.total, "the end came before all of it");
                        }
                        self.done = true;
                        // Read to its end, its user lets it go.
                        self.close();
                    }
                }
            }
            4 => {
                let Some(payload) = self.to_writer.pop_front() else {
                    return true;
                };
                match Control::decode(&payload).unwrap() {
                    Control::PipeRead { pipe, count } => {
                        let known = pipe <= self.pipe;
                        let fits = !self.writing || pipe != self.pipe || count <= self.unread;
                        let expected = match (known, fits) {
                            (false, _) => Err(BadMessage::UnknownPipe { pipe }),
                            (true, false) => Err(BadMessage::PipeOverRead { pipe }),
                            (true, true) => Ok(()),
                        };
                        assert_eq!(self.outgoing.peer_read(pipe, count), expected);
                        if expected.is_err() {
                            assert!(self.forged, "a reader of ours was taken for a bad one");
                            return false;
                        }
                        if self.writing && pipe == self.pipe {
                            self.unread -= count;
                        }
                    }
                    Control::PipeClosed { pipe } => {
                        let expected = if pipe > self.pipe {
                            Err(BadMessage::UnknownPipe { pipe })
                        } else if pipe == self.pipe && !self.returned {
                            Ok(RING)
                        } else if pipe == self.earlier && !self.earlier_returned {
                            Ok(EARLIER_RING)
                        } else {
                            Err(BadMessage::PipeNotOpen { pipe })
                        };
                        assert_eq!(self.outgoing.peer_closed(pipe), expected);
                        let Ok(ring) = expected else {
                            assert!(self.forged, "a reader of ours was taken for a bad one");
                            return false;
                        };
                        // Only a ring that was a pipe's comes back.
                        assert_eq!(self.rings.give_back(ring), ring == RING);
                        if pipe == self.pipe {
                            self.returned = true;
                            self.writing = false;
                            assert_eq!(self.outgoing.writing(pipe), None);
                            assert_eq!(self.rings.free().collect::<Vec<_>>(), [(RING, LEN)]);
                        } else {
                            self.earlier_returned = true;
                        }
                    }
                    other => panic!("the reader sent {other:?}"),
                }
            }
            5 => self.close(),
            6 => {
                // A report nobody read for: of this pipe, the one before,
                // or one never opened.
                let pipe = self.pipe + u32::from(arg >> 6) - 1;
                let count = u64::from(arg & 0x3f) * self.unit as u64;
                self.forged = true;
                self.to_writer
                    .push_back(encoded(&Control::PipeRead { pipe, count }));
            }
            _ => {
                // A close nobody let go for: of this pipe, the one before,
                // or one never opened.
                let pipe = self.pipe + u32::from(arg % 3) - 1;
                self.forged = true;
                self.to_writer
                    .push_back(encoded(&Control::PipeClosed { pipe }));
            }
        }
        // A ring no pipe has is written no more.
        if self.returned {
            assert!(!self.rings.write(RING, 0, 0, &[1]));
        }
        self.room();
        true
    }
}

/// One input: the unit of the arguments, how many units there are to
/// send, then steps (an operation and an argument each).
pub fn run(data: &[u8]) {
    let [unit, total, steps @ ..] = data else {
        return;
    };
    let unit = 1 + usize::from(*unit) * 13;
    let mut ends = Ends::new(unit, usize::from(*total) * unit);
    for step in steps.as_chunks::<2>().0 {
        if !ends.step(step[0], step[1]) {
            return;
        }
    }
    if ends.forged {
        return;
    }
    // Whatever is left, a reader that keeps to the protocol gets all of
    // it, unless it let the pipe go first: nothing is stuck. And once it
    // let it go and the messages are all in, the writer has the ring.
    let mut turns = 0;
    while !(ends.closed && ends.to_reader.is_empty() && ends.to_writer.is_empty()) {
        for op in [0, 1, 2, 3, 4] {
            assert!(ends.step(op, 0xff));
        }
        turns += 1;
        assert!(
            turns < 10_000,
            "stuck with {} of {} delivered",
            ends.delivered,
            ends.total
        );
    }
    assert!(
        ends.returned,
        "the reader let the pipe go, its ring isn't back"
    );
    assert!(!ends.writing);
    if ends.done {
        assert_eq!(ends.delivered, ends.total);
    }
}

#[test]
fn seeds_run() {
    run(&[]);
    run(&[8]);
    for unit in [0u8, 1, 7, 64, 255] {
        for total in [0u8, 1, 5, 40] {
            // Nothing but the drain; then each operation round and round
            // with a few arguments; then a close, a forged report and a
            // forged close at each point.
            run(&[unit, total]);
            for arg in [0u8, 1, 7, 0x40, 0x85, 0xff] {
                let mut input = vec![unit, total];
                for round in 0..30u8 {
                    for op in [0u8, 2, 3, 4, 1] {
                        input.extend([op, arg.wrapping_add(round)]);
                    }
                    run(&input);
                    run(&[&input[..], &[5, 0, 0, arg, 2, 0, 4, 0, 2, 0]].concat());
                    run(&[&input[..], &[6, arg, 4, 0, 0, 0xff, 2, 0, 0, 0xff, 2, 0]].concat());
                    run(&[&input[..], &[7, arg, 4, 0, 0, 0xff, 2, 0, 3, 0xff, 4, 0]].concat());
                }
            }
        }
    }
}

/// The fuzzer's finds, kept with their fixes.
#[test]
fn regressions_run() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/pipe");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}
