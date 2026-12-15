//! What the fuzzer runs on a whole endpoint
//! (`fuzz/fuzz_targets/endpoint.rs` includes this file): a host's end,
//! and a child's end that sends whatever the input says, as frames the
//! channel takes: to any destination, the core's own among them, with
//! handles or without, while the host sends large bytes, opens pipes (in
//! rings it makes, uses again and lets go) and grants regions of its own
//! accord, and hands what the child sends in
//! shared memory on to another child, one of ours, to which the child
//! has a lane. Whatever comes, the host doesn't panic or read outside a
//! region (the fuzzer runs with ASan), once it says the channel is over
//! it hands nothing more up and sends nothing, and the channel to the
//! other child goes on: what it reads is what the host handed on. The tests here replay `fuzz/regressions/endpoint/`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::control::CONTROL_DESTINATION;
use ipc::core::frame::BadMessage;
use ipc::core::region::{HeapMemory, MIN_REGION_LEN, class_len};
use ipc::data_pipe::{self, Consumer};
use ipc::endpoint::{self, Config, Endpoint, Event, Handler, Link, Received, SendError};
use ipc::local::{self, Local};
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    Text(String),
    Body(Bytes),
    Stream {
        pipe: u32,
    },
    Many(Vec<Self>),
    /// A pipe as a value: what a child writes for one is a number of no
    /// pipe of its own (it may open none).
    Piped(Consumer),
    /// Bytes the host hands on to the other child as they are, in shared
    /// memory when they came in it.
    Shared(SharedBuffer),
}

#[derive(Default)]
struct Counter {
    handed_up: usize,
    /// The way to the other child, and how many bytes it was sent.
    forward: Option<Link<Local>>,
    forwarded: Vec<usize>,
}

/// The other child: what it was handed, read as far as it says it goes.
#[derive(Default)]
struct Reader(Vec<usize>);

impl Handler<Local> for Reader {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        if let Msg::Shared(buffer) = message.decode::<Msg>()? {
            let mut bytes = vec![0; buffer.len()];
            assert!(buffer.copy_to(0, &mut bytes));
            self.0.push(bytes.len());
        }
        Ok(())
    }
}

/// An end of ours turned by hand, for its wakes too.
struct Ours<H> {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    woken: Arc<AtomicBool>,
    handler: H,
}

impl<H: Handler<Local>> Ours<H> {
    fn new(end: Local, host: bool, handler: H) -> Self {
        let (link, endpoint) = endpoint::endpoint(
            end,
            Config {
                destinations: 3,
                may_attach: host,
                peer_may_attach: !host,
                peer_may_open_pipes: false,
                region_limit: 4 * MIN_REGION_LEN,
                ring_limit: 4 * MIN_REGION_LEN,
                ring_spare: 4 * MIN_REGION_LEN,
                peer_region_limit: 4 * MIN_REGION_LEN,
                queue_limit: MAX_QUEUED_BYTES,
            },
        );
        let woken = Arc::new(AtomicBool::new(false));
        let flag = woken.clone();
        link.on_wake(Arc::new(move || flag.store(true, Ordering::SeqCst)));
        Self {
            link,
            endpoint,
            woken,
            handler,
        }
    }

    /// Does what there is to do, if anything. The channel is never over:
    /// both its ends are ours.
    fn turn(&mut self) -> bool {
        let mut read = Vec::new();
        let mut handles = Vec::new();
        let event = match self.woken.swap(false, Ordering::SeqCst) {
            true => Event::Woken,
            false => match self.link.platform().poll(&mut read, &mut handles) {
                Some(event) => event,
                None => return false,
            },
        };
        let gone = self
            .endpoint
            .turn(event, &read, &mut handles, &mut self.handler);
        assert_eq!(gone, None, "the channel between two ends of ours");
        true
    }
}

impl Handler<Local> for Counter {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        assert!(message.destination() < 3);
        let msg = message.decode::<Msg>()?;
        if let Msg::Stream { pipe } = msg {
            message.take_pipe(pipe).ok_or(BadMessage::Rejected)?;
        }
        if let (Msg::Shared(buffer), Some(forward)) = (&msg, &self.forward) {
            self.forwarded.push(buffer.len());
            forward
                .send(0, &msg)
                .expect("the channel between two ends of ours");
        }
        self.handed_up += 1;
        Ok(())
    }
}

/// A pipe whose ring would hold `len` was refused: one more ring for it
/// would be past the limit.
fn assert_no_ring_for(host: &Link<Local>, len: usize) {
    let class = class_len(len).unwrap();
    let (total, free) = host.rings();
    assert!(
        total + class > 4 * MIN_REGION_LEN,
        "a pipe of {len} refused with rings of {total}, {free} free"
    );
}

/// One input: steps of an operation, an argument, a length and that many
/// bytes.
pub fn run(data: &[u8]) {
    run_counting(data);
}

/// `run`: how many things the host handed on to the other child, and how
/// many of them by the shared memory they came in.
fn run_counting(data: &[u8]) -> (usize, u64) {
    let (host_end, child_end) = local::pair(None);
    let (host, mut endpoint) = endpoint::endpoint(
        host_end,
        Config {
            destinations: 3,
            may_attach: true,
            peer_may_attach: false,
            peer_may_open_pipes: false,
            region_limit: 4 * MIN_REGION_LEN,
            // Few enough for pipes to find none, and a free one let go
            // as soon as another is.
            ring_limit: 4 * MIN_REGION_LEN,
            ring_spare: MIN_REGION_LEN,
            peer_region_limit: 4 * MIN_REGION_LEN,
            queue_limit: MAX_QUEUED_BYTES,
        },
    );
    // The test is the host's loop: it turns the end by hand, for its
    // wakes too.
    let woken = Arc::new(AtomicBool::new(false));
    let flag = woken.clone();
    host.on_wake(Arc::new(move || flag.store(true, Ordering::SeqCst)));
    // The child's end: a bare channel, which may do whatever its input
    // says (what it may do is the host's to decide).
    let (child, _) = channel::channel(
        child_end,
        channel::Config {
            destinations: 3,
            may_attach: true,
            peer_may_attach: true,
            queue_limit: MAX_QUEUED_BYTES,
        },
    );
    // Another child, of ours, and the host's end to it: the first child
    // has a lane to it.
    let (to_reader, reader) = local::pair(None);
    let mut to_reader = Ours::new(to_reader, true, Counter::default());
    let mut reader = Ours::new(reader, false, Reader::default());
    host.open_lane(0, &to_reader.link);
    let mut counter = Counter {
        forward: Some(to_reader.link.clone()),
        ..Counter::default()
    };
    let mut gone: Option<Gone> = None;
    let mut handed_up_when_gone = 0;
    let mut sources = Vec::new();
    let mut rest = data;
    while let [op, arg, len, after @ ..] = rest {
        let (bytes, after) = after.split_at(usize::from(*len).min(after.len()));
        rest = after;
        match op % 8 {
            // The child sends a frame: to a destination of the host's, one
            // past them, or the core's.
            0..=3 => {
                let destination = match arg % 5 {
                    4 => CONTROL_DESTINATION,
                    n => u32::from(n),
                };
                let handles = (0..arg >> 6)
                    .map(|_| Arc::new(HeapMemory::new(MIN_REGION_LEN)).into())
                    .collect();
                // To a channel the host shut, nothing goes.
                let _ = child.send(destination, bytes, handles);
            }
            // The host sends, of its own accord.
            4 => {
                let body = Bytes::from(vec![*arg; usize::from(*arg) * 1024]);
                let sent = host.send(
                    u32::from(*arg % 3),
                    &Msg::Many(vec![Msg::Body(body), Msg::Text("t".into())]),
                );
                assert_eq!(
                    sent.is_err(),
                    gone.is_some(),
                    "{sent:?} with the channel {gone:?}"
                );
            }
            // A pipe in a message, opened by the message itself.
            5 if arg % 3 == 2 => {
                let capacity = usize::from(*arg).max(1) * 1024;
                let (mut source, consumer) = data_pipe::create(capacity);
                let sent = host.send(
                    0,
                    &Msg::Many(vec![Msg::Text("with a pipe".into()), Msg::Piped(consumer)]),
                );
                match sent {
                    Err(SendError::Refused) => {
                        assert!(gone.is_none());
                        assert_no_ring_for(&host, capacity);
                    }
                    _ => assert_eq!(
                        sent.is_err(),
                        gone.is_some(),
                        "{sent:?} with the channel {gone:?}"
                    ),
                }
                let written = source.try_write(Bytes::copy_from_slice(bytes));
                // Not sent: the pipe went with the message.
                if sent.is_err() && !bytes.is_empty() {
                    assert_eq!(written, Err(data_pipe::TryWriteError::Closed));
                }
                if arg % 2 == 0 {
                    sources.push(source);
                }
            }
            5 => {
                // Of a length known ahead, or not.
                let capacity = usize::from(*arg).max(1) * 1024;
                let (mut source, mut consumer) = data_pipe::create(capacity);
                if arg % 3 == 1 {
                    consumer.set_expected_len(bytes.len() as u64);
                }
                let ring = if arg % 3 == 1 {
                    bytes.len().min(capacity)
                } else {
                    capacity
                };
                match host.open_pipe(consumer) {
                    Ok(pipe) => {
                        assert!(gone.is_none());
                        let _ = host.send(0, &Msg::Stream { pipe });
                        let _ = source.try_write(Bytes::copy_from_slice(bytes));
                        if arg % 2 == 0 {
                            sources.push(source);
                        }
                    }
                    Err(SendError::Refused) => {
                        assert!(gone.is_none());
                        assert_no_ring_for(&host, ring);
                    }
                    Err(SendError::Gone(_)) => assert!(gone.is_some()),
                }
            }
            6 => host.grant_to_peer(usize::from(*arg) * 1024),
            _ => {
                sources.clear();
                // The lane is closed under whatever the child does with
                // it, or another opened.
                match arg % 8 {
                    6 => host.close_lane(u32::from(arg >> 3)),
                    7 => host.open_lane(u32::from(arg >> 3), &to_reader.link),
                    _ => {}
                }
            }
        }
        // The host's IO thread does all there is to do.
        let mut read = Vec::new();
        let mut handles = Vec::new();
        loop {
            let event = match woken.swap(false, Ordering::SeqCst) {
                true => Event::Woken,
                false => match host.platform().poll(&mut read, &mut handles) {
                    Some(event) => event,
                    None => break,
                },
            };
            if gone.is_none() {
                gone = endpoint.turn(event, &read, &mut handles, &mut counter);
                if gone.is_some() {
                    handed_up_when_gone = counter.handed_up;
                }
            }
            read.clear();
            handles.clear();
            // And so do the other child and the host's end to it.
            while to_reader.turn() | reader.turn() {}
        }
        // The other child read each thing the host handed on, as long as
        // the host said it was.
        assert_eq!(reader.handler.0, counter.forwarded);
        if gone.is_some() {
            assert_eq!(
                counter.handed_up, handed_up_when_gone,
                "handed up after the channel was over"
            );
        }
        let (total, free) = host.regions();
        assert!(free <= total && total <= 4 * MIN_REGION_LEN);
        let (total, free) = host.rings();
        assert!(free <= total && total <= 4 * MIN_REGION_LEN);
        assert!(
            free <= MIN_REGION_LEN,
            "free rings past the spare are let go"
        );
        if gone.is_some() {
            assert_eq!(total, 0, "rings went with the channel");
        }
    }
    // The channel's own count: the process's is every test's that relays
    // meanwhile.
    (counter.forwarded.len(), to_reader.link.relayed())
}

#[test]
fn seeds_run() {
    use ipc::core::control::Control;

    run(&[]);
    let step = |op: u8, arg: u8, bytes: &[u8]| {
        let mut step = vec![op, arg, bytes.len() as u8];
        step.extend_from_slice(bytes);
        step
    };
    let message = |msg: &Msg| postcard::to_allocvec(msg).unwrap();
    let control = |control: Control| {
        let mut payload = Vec::new();
        control.encode(&mut payload);
        payload
    };
    // What a child of ours sends, with the host busy; then each kind of
    // the core's messages, right and wrong; then each of those with every
    // byte changed.
    let good = [
        step(4, 100, &[]),
        step(5, 40, b"the start of a body"),
        step(6, 64, &[]),
        step(0, 0, &message(&Msg::Text("hello".into()))),
        step(
            0,
            1,
            &message(&Msg::Many(vec![Msg::Body(Bytes::from_static(b"small"))])),
        ),
        step(0, 4, &control(Control::Released(vec![0]))),
        step(0, 4, &control(Control::PipeRead { pipe: 0, count: 10 })),
        step(4, 200, &[]),
        step(0, 4, &control(Control::PipeClosed { pipe: 0 })),
        step(7, 0, &[]),
    ];
    run(&good.concat());
    // A child that uses its lane as one of ours does: a region asked for
    // and mapped, a message that names it, another asked for meanwhile,
    // the lane closed under it and answered; then what only a host says,
    // and what was said already.
    let lane = [
        step(
            0,
            4,
            &control(Control::LaneWanted {
                len: 1 << 16,
                lane: 0,
            }),
        ),
        step(0, 4, &control(Control::Mapped { number: 0 })),
        step(0, 0, &[5, 1, 0, 0x80, 0x80, 0x04]),
        step(0, 0, &[5, 1, 0, 0x80, 0x80, 0x04]),
        step(
            0,
            4,
            &control(Control::LaneWanted {
                len: 1 << 17,
                lane: 0,
            }),
        ),
        step(7, 6, &[]),
        step(0, 0, &[5, 1, 0, 0x80, 0x80, 0x04]),
        step(0, 4, &control(Control::LaneClosed { lane: 0 })),
        step(7, 15, &[]),
        step(
            0,
            4,
            &control(Control::LaneWanted {
                len: 1 << 16,
                lane: 1,
            }),
        ),
        step(0, 4, &control(Control::Mapped { number: 2 })),
        step(0, 0, &[5, 1, 2, 0x80, 0x80, 0x04]),
        step(0, 4, &control(Control::Mapped { number: 2 })),
    ];
    // Handed on four times, three by the memory it came in: the first
    // two (each step ends with the reader having read all it was handed,
    // so the region is free again when the second names it), and the one
    // in the second lane's region. The third comes with its lane closed,
    // its region the reader's no more, and is copied. (A region named
    // again while its reader still reads is the lanes tests'.)
    let (forwarded, relayed) = run_counting(&lane.concat());
    assert_eq!(forwarded, 4);
    assert_eq!(relayed, 3, "by the memory they came in");
    // A region of a lane is its reader's to say read, not its writer's.
    let freed = [
        lane[..3].concat(),
        step(0, 4, &control(Control::Released(vec![0]))),
        step(0, 0, &[5, 1, 0, 0x80, 0x80, 0x04]),
    ];
    assert_eq!(run_counting(&freed.concat()).0, 1);
    for said in [
        Control::Mapped { number: 9 },
        Control::LaneClosed { lane: 0 },
        Control::Withdrawn { number: 0 },
        Control::LaneGranted {
            number: 0,
            len: 1 << 16,
            lane: 0,
        },
    ] {
        run(&step(0, 4, &control(said.clone())));
        run(&[lane[..2].concat(), step(0, 4, &control(said))].concat());
    }
    let wrong = [
        step(0, 3, &message(&Msg::Text("no such destination".into()))),
        step(0, 0x40, &message(&Msg::Text("with a handle".into()))),
        step(0, 0, &[0xff, 0xff, 0xff]),
        step(0, 0, &message(&Msg::Stream { pipe: 9 })),
        step(0, 4, &control(Control::Released(vec![7]))),
        step(0, 4, &control(Control::Released(vec![0, 0]))),
        step(
            0,
            0x44,
            &control(Control::Granted {
                number: 1,
                len: 1 << 16,
                writable: true,
            }),
        ),
        step(
            0,
            4,
            &control(Control::Granted {
                number: 1,
                len: 1 << 16,
                writable: false,
            }),
        ),
        step(0, 4, &control(Control::PipeOpened { pipe: 0, ring: 0 })),
        step(0, 4, &control(Control::PipeData { pipe: 0, count: 1 })),
        step(
            0,
            4,
            &control(Control::PipeRead {
                pipe: 0,
                count: 1 << 40,
            }),
        ),
        step(0, 4, &control(Control::PipeRead { pipe: 5, count: 0 })),
        step(0, 4, &control(Control::PipeEnded { pipe: 0 })),
        step(0, 4, &control(Control::PipeClosed { pipe: 3 })),
        [
            step(0, 4, &control(Control::PipeClosed { pipe: 0 })),
            step(0, 4, &control(Control::PipeClosed { pipe: 0 })),
        ]
        .concat(),
        step(0, 4, &[]),
    ];
    for one in &wrong {
        run(&[&good[..3].concat()[..], one, &good[3..].concat()[..]].concat());
        for at in 3..one.len() {
            let mut changed = one.clone();
            changed[at] ^= 0x41;
            run(&[&good[..3].concat()[..], &changed, &good[3..].concat()[..]].concat());
        }
    }
}

/// The fuzzer's finds, kept with their fixes.
#[test]
fn regressions_run() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/endpoint");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}
