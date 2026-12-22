//! What the fuzzer runs on a whole endpoint
//! (`fuzz/fuzz_targets/endpoint.rs` includes this file): a host's end,
//! and a child's end that sends whatever the input says, as frames the
//! channel takes: to any destination, the core's own among them, with
//! handles or without, while the host sends large bytes, opens pipes (in
//! rings it makes, uses again and lets go), grants regions of its own
//! accord, pulls the getters the child sent (each pull in a ring it
//! makes for the child to write) and lets them go, and hands what the
//! child sends in
//! shared memory on to another child, one of ours, to which the child
//! has a lane, and what it sends as bytes for another child (pended to
//! the other child when they are the child's to pull, then pulled).
//! Each input runs twice: on a channel that lets the child attach
//! platform handles, and on one where it may attach nothing.
//! Whatever comes, the host doesn't panic or read outside a
//! region (the fuzzer runs with ASan), once it says the channel is over
//! it hands nothing more up and sends nothing, the channel to the
//! other child goes on: what it reads is what the host handed on, and of
//! what the child attaches the host takes platform handles alone, where
//! the channel lets it. The tests here replay `fuzz/regressions/endpoint/`.

use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::control::CONTROL_DESTINATION;
use ipc::core::frame::BadMessage;
use ipc::core::region::{HeapMemory, MIN_REGION_LEN, class_len};
use ipc::data_pipe::{self, Consumer};
use ipc::endpoint::{
    self, Config, Endpoint, Event, Handler, LargeRegions, Link, Received, SendError,
};
use ipc::file::ReadOnlyFile;
use ipc::getter::{Getter, ReadError};
use ipc::local::{self, Local};
use ipc::platform_handle::PlatformHandle;
use ipc::relay_bytes::{Pended, Pender, RelayBytes};
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

/// The large regions a child has, where it has any: twice as long as the
/// shortest, so the longest there are.
const LARGE: LargeRegions = LargeRegions {
    len: 2 * MIN_REGION_LEN,
    count: 2,
};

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
    /// Bytes the child keeps for the host to pull.
    Pulled(Getter),
    /// Bytes for the other child: the host hands them on, pended when
    /// they are the child's to pull.
    Relayed(RelayBytes),
    /// A channel's end: what a child writes for one names handles it may
    /// not attach.
    Connect(ChannelEnd<Local>),
    /// A handle to hand on: a child attaches one where the channel lets
    /// it.
    Handed(PlatformHandle),
    /// A file to read: what a child writes for one names a handle the
    /// host doesn't take from it.
    Opened(ReadOnlyFile),
}

/// What the host keeps of what it hands on to the other child with no
/// region for it, till the loop opens it.
#[derive(Default)]
struct Keeper(Mutex<Vec<(u64, Pended)>>, Mutex<u64>);

impl Pender for Keeper {
    fn pend(&self, bytes: Pended) -> Result<u64, Pended> {
        let mut next = self.1.lock().unwrap();
        let id = *next;
        *next += 1;
        self.0.lock().unwrap().push((id, bytes));
        Ok(id)
    }

    fn unpend(&self, id: u64) -> Option<Pended> {
        let mut kept = self.0.lock().unwrap();
        let i = kept.iter().position(|(kept, _)| *kept == id)?;
        Some(kept.swap_remove(i).1)
    }

    fn sent(&self, _: &[u64]) {}
}

#[derive(Default)]
struct Counter {
    handed_up: usize,
    /// The getters the child sent, which the host pulls till it lets them
    /// go.
    getters: Vec<Getter>,
    /// The way to the other child, and how many bytes it was sent.
    forward: Option<Link<Local>>,
    forwarded: Vec<usize>,
    /// The child may attach platform handles.
    takes_platform_handles: bool,
}

/// The other child: what it was handed, read as far as it says it goes.
#[derive(Default)]
struct Reader(Vec<usize>);

impl Handler<Local> for Reader {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        match message.decode::<Msg>()? {
            Msg::Shared(buffer) => {
                let mut bytes = vec![0; buffer.len()];
                assert!(buffer.copy_to(0, &mut bytes));
                self.0.push(bytes.len());
            }
            // In the message or a region, or to come.
            Msg::Relayed(data) => {
                if let Some(buffer) = data.buffer() {
                    let mut bytes = vec![0; buffer.len()];
                    assert!(buffer.copy_to(0, &mut bytes));
                } else {
                    assert!(
                        data.pending().is_some(),
                        "{data:?} isn't the host's to send"
                    );
                }
                self.0.push(data.len() as usize);
            }
            _ => {}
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
                child_attaches_platform_handles: false,
                peer_may_open_pipes: false,
                region_limit: 4 * MIN_REGION_LEN,
                ring_limit: 4 * MIN_REGION_LEN,
                ring_spare: 4 * MIN_REGION_LEN,
                pulled_ring_limit: 4 * MIN_REGION_LEN,
                pulled_ring_spare: 4 * MIN_REGION_LEN,
                peer_region_limit: 4 * MIN_REGION_LEN,
                large_regions: None,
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
        match &msg {
            Msg::Handed(_) => assert!(
                self.takes_platform_handles,
                "a platform handle from a child that may attach none"
            ),
            Msg::Opened(_) => panic!("a file to read from a child"),
            Msg::Connect(_) => panic!("a channel's end from a child"),
            _ => {}
        }
        if let Msg::Stream { pipe } = msg {
            message.take_pipe(pipe).ok_or(BadMessage::Rejected)?;
        }
        if let Msg::Pulled(getter) = msg {
            self.getters.push(getter);
            self.handed_up += 1;
            return Ok(());
        }
        if let (Msg::Shared(buffer), Some(forward)) = (&msg, &self.forward) {
            self.forwarded.push(buffer.len());
            forward
                .send(0, &msg)
                .expect("the channel between two ends of ours");
        }
        // Each goes: in a region, or the message, or pended (the pender
        // takes all it is given).
        if let (Msg::Relayed(data), Some(forward)) = (&msg, &self.forward) {
            assert!(data.pending().is_none());
            self.forwarded.push(data.len() as usize);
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

/// A pull of `len` was refused: one more ring for it would be past the
/// limit.
fn assert_no_pulled_ring_for(host: &Link<Local>, len: u64) {
    let class = class_len(usize::try_from(len).unwrap_or(usize::MAX).min(512 << 10)).unwrap();
    let (total, free) = host.pulled_rings();
    assert!(
        total + class > 4 * MIN_REGION_LEN,
        "a pull of {len} refused with rings of {total}, {free} free"
    );
}

/// A pull being read: what it was asked for, and what came.
struct Pulling {
    reader: Consumer,
    asked: u64,
    read: u64,
}

/// One input: steps of an operation, an argument, a length and that many
/// bytes.
pub fn run(data: &[u8]) {
    run_counting(data);
    run_with(data, true);
}

/// `run`: how many things the host handed on to the other child, how
/// many of them by the shared memory they came in, and how many bytes the
/// host pulled.
fn run_counting(data: &[u8]) -> (usize, u64, u64) {
    run_with(data, false)
}

/// `run_counting`, on a channel that lets the child attach platform
/// handles when `takes_platform_handles` says so: what it attaches is a
/// region, a file and a channel's end by turns.
fn run_with(data: &[u8], takes_platform_handles: bool) -> (usize, u64, u64) {
    let (host_end, child_end) = local::pair(None);
    let (host, mut endpoint) = endpoint::endpoint(
        host_end,
        Config {
            destinations: 3,
            may_attach: true,
            peer_may_attach: false,
            child_attaches_platform_handles: takes_platform_handles,
            peer_may_open_pipes: false,
            region_limit: 4 * MIN_REGION_LEN,
            // Few enough for pipes to find none, and a free one let go
            // as soon as another is.
            ring_limit: 4 * MIN_REGION_LEN,
            ring_spare: MIN_REGION_LEN,
            pulled_ring_limit: 4 * MIN_REGION_LEN,
            pulled_ring_spare: MIN_REGION_LEN,
            peer_region_limit: 4 * MIN_REGION_LEN,
            large_regions: takes_platform_handles.then_some(LARGE),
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
    let keeper = Arc::new(Keeper::default());
    assert!(to_reader.link.set_pender(keeper.clone()));
    host.open_lane(0, &to_reader.link);
    let mut counter = Counter {
        forward: Some(to_reader.link.clone()),
        takes_platform_handles,
        ..Counter::default()
    };
    // What the child attaches as files: any file will do.
    let file = File::open(std::env::current_exe().unwrap()).unwrap();
    let mut gone: Option<Gone> = None;
    let mut handed_up_when_gone = 0;
    let mut sources = Vec::new();
    let mut pulls: Vec<Pulling> = Vec::new();
    let mut pulled = 0;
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
                // Regions and channels' ends, by turns; and files, where
                // the child may attach platform handles.
                let kinds = if takes_platform_handles { 3 } else { 2 };
                let handles = (0..arg >> 6)
                    .map(|i| match (i % kinds, kinds) {
                        (0, _) => Arc::new(HeapMemory::new(MIN_REGION_LEN)).into(),
                        (1, 3) => local::Handle::File(file.try_clone().unwrap()),
                        _ => local::Handle::End(local::pair(None).0),
                    })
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
            // A getter the child sent pulled, from somewhere in it, for as
            // long as the bytes say; or let go.
            6 if arg % 4 == 3 && !counter.getters.is_empty() => {
                let i = usize::from(arg >> 2) % counter.getters.len();
                if arg & 0x40 != 0 {
                    counter.getters.swap_remove(i);
                } else {
                    let getter = &counter.getters[i];
                    let word = |at: usize| {
                        bytes
                            .get(at..at + 4)
                            .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
                    };
                    let offset = u64::from(word(0)) % (getter.len() + 1);
                    let len = u64::from(word(4)) % (getter.len() - offset + 1);
                    match getter.read(offset, len) {
                        Ok(mut reader) => {
                            assert!(gone.is_none() || len == 0);
                            assert_eq!(reader.expected_len(), Some(len));
                            pulls.push(Pulling {
                                reader,
                                asked: len,
                                read: 0,
                            });
                        }
                        Err(ReadError::Refused) if gone.is_none() => {
                            assert_no_pulled_ring_for(&host, len);
                        }
                        Err(ReadError::Refused) => {}
                        Err(ReadError::OutOfRange) => panic!("{offset} and {len} are the getter's"),
                    }
                }
            }
            6 => host.grant_to_peer(usize::from(*arg) * 1024),
            _ => {
                sources.clear();
                // Pulls stop, and getters are let go, under whatever the
                // child does with them.
                if arg % 2 == 1 {
                    pulls.clear();
                    counter.getters.clear();
                }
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
        // What was pended is opened: read out of the region the child
        // wrote, or pulled from it.
        let pended = std::mem::take(&mut *keeper.0.lock().unwrap());
        for (_, pended) in pended {
            let len = pended.len();
            match pended.open() {
                Ok(reader) => pulls.push(Pulling {
                    reader,
                    asked: len,
                    read: 0,
                }),
                Err(ReadError::Refused) if gone.is_none() => {
                    assert_no_pulled_ring_for(&host, len);
                }
                Err(ReadError::Refused) => {}
                Err(ReadError::OutOfRange) => panic!("all {len} bytes are the getter's"),
            }
        }
        // The pulls are read as far as they go: never past what was asked.
        pulls.retain_mut(|pull| {
            loop {
                match pull.reader.read(usize::MAX) {
                    data_pipe::Read::Data(bytes) => {
                        pull.read += bytes.len() as u64;
                        pulled += bytes.len() as u64;
                        assert!(pull.read <= pull.asked, "{} of {}", pull.read, pull.asked);
                    }
                    data_pipe::Read::Empty => return true,
                    data_pipe::Read::Done => return false,
                }
            }
        });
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
        // The shortest are the most there could be of the bytes the child
        // may have, and its large ones are apart from those.
        assert!(
            endpoint.mapped_regions()
                <= 4 + if takes_platform_handles {
                    LARGE.count
                } else {
                    0
                },
            "the child was given more regions than it may have"
        );
        let (total, free) = host.rings();
        assert!(free <= total && total <= 4 * MIN_REGION_LEN);
        assert!(
            free <= MIN_REGION_LEN,
            "free rings past the spare are let go"
        );
        if gone.is_some() {
            assert_eq!(total, 0, "rings went with the channel");
        }
        let (total, free) = host.pulled_rings();
        assert!(free <= total && total <= 4 * MIN_REGION_LEN);
        assert!(
            free <= MIN_REGION_LEN,
            "free rings of pulls past the spare are let go"
        );
        if gone.is_some() {
            assert_eq!(total, 0, "rings of pulls went with the channel");
        }
    }
    // The channel's own count: the process's is every test's that relays
    // meanwhile.
    (counter.forwarded.len(), to_reader.link.relayed(), pulled)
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
    // A child that attaches what it may not, or may: a region and a file
    // (`arg` 130: two handles, to destination 0), the file named as a
    // platform handle (`Msg::Handed`, 9), then as a file to read
    // (`Msg::Opened`, 10); a region, a file and an end (195), the end
    // named (`Msg::Connect`, 8); a region given to the host (69: one
    // handle, to the core), further down.
    for attached in [
        step(0, 130, &[9, 1]),
        step(0, 130, &[10, 1]),
        step(0, 195, &[8, 2, 1]),
        step(0, 130, &[9, 0]),
    ] {
        run(&attached);
    }
    let message = |msg: &Msg| postcard::to_allocvec(msg).unwrap();
    let control = |control: Control| {
        let mut payload = Vec::new();
        control.encode(&mut payload);
        payload
    };
    run(&step(
        0,
        69,
        &control(Control::Granted {
            number: 0,
            len: 1 << 16,
            writable: true,
        }),
    ));
    // Regions asked for without end, of every length.
    let asking: Vec<Vec<u8>> = (0..24)
        .map(|i| {
            step(
                0,
                4,
                &control(Control::Wanted {
                    len: (1 + i % 3) << 16,
                }),
            )
        })
        .collect();
    run(&asking.concat());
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
    let (forwarded, relayed, _) = run_counting(&lane.concat());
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
    // A child that is pulled from as one of ours is: a getter of 200
    // bytes sent (`Msg::Pulled`, its number and length), pulled (its
    // ring granted, the read asked), written and ended; pulled again in
    // the same ring once the reader went; then let go. Then what ours
    // wouldn't send, with every byte changed.
    let pull = |offset: u32, len: u32| [offset.to_le_bytes(), len.to_le_bytes()].concat();
    let pulled = [
        step(0, 0, &[6, 0, 0xc8, 0x01]),
        step(6, 3, &pull(0, 100)),
        step(
            0,
            4,
            &control(Control::PipeData {
                pipe: 0,
                count: 100,
            }),
        ),
        step(0, 4, &control(Control::PipeEnded { pipe: 0 })),
        step(6, 3, &pull(50, 150)),
        step(
            0,
            4,
            &control(Control::PipeData {
                pipe: 1,
                count: 150,
            }),
        ),
        step(0, 4, &control(Control::PipeEnded { pipe: 1 })),
        step(6, 0x43, &[]),
        step(7, 1, &[]),
    ];
    assert_eq!(run_counting(&pulled.concat()).2, 250);
    // The child sends bytes for the other child as one of ours does: a
    // getter of 200 (`Msg::Relayed`, the run's variant, its number and
    // length), which the host hands on, pended, and pulls; then bytes of
    // a region the host granted (the second it made: the pull's ring was
    // the first). And bytes to come, which only the host sends.
    let relayed = [
        step(0, 0, &[7, 2, 0, 0xc8, 0x01]),
        step(
            0,
            4,
            &control(Control::PipeData {
                pipe: 0,
                count: 200,
            }),
        ),
        step(0, 4, &control(Control::PipeEnded { pipe: 0 })),
        step(6, 64, &[]),
        step(0, 0, &[7, 1, 1, 0x80, 0x80, 0x04]),
        step(0, 0, &[7, 3, 0, 10]),
    ];
    let (forwarded, _, read) = run_counting(&relayed.concat());
    assert_eq!((forwarded, read), (2, 200));
    for at in 3..relayed[0].len() {
        let mut changed = relayed.concat();
        changed[at] ^= 0x41;
        run(&changed);
    }
    let wrong = [
        step(0, 0, &[6, 0, 0xc8, 0x01]),
        step(
            0,
            4,
            &control(Control::PipeData {
                pipe: 0,
                count: 1 << 20,
            }),
        ),
        // Within the ring, past what the pull asked.
        step(
            0,
            4,
            &control(Control::PipeData {
                pipe: 0,
                count: 101,
            }),
        ),
        step(0, 4, &control(Control::PipeData { pipe: 1, count: 1 })),
        step(0, 4, &control(Control::PipeEnded { pipe: 1 })),
        step(
            0,
            4,
            &control(Control::RingGranted {
                number: 9,
                len: 1 << 16,
            }),
        ),
        step(
            0,
            4,
            &control(Control::GetterRead {
                getter: 0,
                pipe: 0,
                ring: 0,
                offset: 0,
                len: 1,
            }),
        ),
        step(0, 4, &control(Control::GetterReleased { getter: 0 })),
    ];
    for one in &wrong {
        run(&[&pulled[..2].concat()[..], one, &pulled[2..].concat()[..]].concat());
        for at in 3..one.len() {
            let mut changed = one.clone();
            changed[at] ^= 0x41;
            run(&[
                &pulled[..2].concat()[..],
                &changed,
                &pulled[2..].concat()[..],
            ]
            .concat());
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
