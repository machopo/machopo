//! Whether a renderer answers in time when the Browser asks it for the next
//! piece of sound. The host's thread asks at every tick, a piece's length
//! apart, and the piece has to be there at the next (one ahead, as
//! Chromium's `SyncReader`). Every way is measured at once, so all meet the
//! same load:
//!
//! - `shared`: over a channel that also takes 1 MiB messages to the child,
//!   about 1 GiB a second, as the one channel to a renderer would.
//! - `second` (Linux): the same child, over a second channel to it.
//! - `own process`: a child whose only channel this is, for the platforms
//!   where a second one can't be made from here.
//! - `socket` (Linux): the two threads wake each other themselves over a
//!   socket (Chromium's `SyncSocket`).
//!
//! Run as the host; it starts itself again as the children and the load.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::{Gone, MAX_QUEUED_BYTES};
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Config, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::platform::{self, Channel};
use serde::{Deserialize, Serialize};

const ROLE: &str = "MACHOPO_PULL_ROLE";
const SOON: Duration = Duration::from_secs(10);
/// 1 ms of 48 kHz stereo f32.
const BYTES_A_MS: u64 = 48 * 2 * 4;

#[derive(Serialize, Deserialize)]
enum Msg {
    /// The child to the host: it serves the channel. Its process, and its
    /// threads that answer (Linux's numbers): what raises them needs both.
    Ready(u32, Vec<i32>),
    /// The host to the child: the piece of this number, this many bytes.
    Ask(u32, u32),
    Piece(u32, Bytes),
    /// Other messages of a shared channel, each answered.
    Body(Bytes),
    Got,
    Second(ChannelEnd<Channel>),
}

fn config(host: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: host,
        peer_may_attach: !host,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: !host,
        region_limit: 64 << 20,
        ring_limit: 8 << 20,
        ring_spare: 8 << 20,
        pulled_ring_limit: 8 << 20,
        pulled_ring_spare: 8 << 20,
        peer_region_limit: 64 << 20,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Shared,
    OwnProcess,
    #[cfg(target_os = "linux")]
    Second,
    #[cfg(target_os = "linux")]
    Socket,
}

/// What the threads that ask and answer run at.
#[derive(Clone, Copy, PartialEq)]
enum Priority {
    Normal,
    /// Linux's nice of -11, Windows's highest.
    #[cfg(any(target_os = "linux", windows))]
    Nice,
    /// Linux's real time, Windows's time critical.
    #[cfg(any(target_os = "linux", windows))]
    RealTime,
}

fn main() {
    match std::env::var(ROLE).as_deref() {
        Ok("child") => {
            #[cfg(target_os = "linux")]
            linux::limit_real_time();
            let channel = platform::inherited().expect("a channel to the host");
            serve_child(channel);
        }
        #[cfg(target_os = "linux")]
        Ok("socket") => linux::socket_child(),
        Ok("load") => load(argument("--busy", 0), argument("--seconds", 20)),
        _ => host(argument("--seconds", 20), argument("--busy", 0)),
    }
}

fn argument(name: &str, otherwise: u64) -> u64 {
    let mut arguments = std::env::args().skip_while(|argument| argument != name);
    match arguments.nth(1) {
        Some(value) => value.parse().expect("a number"),
        None => otherwise,
    }
}

/// `threads` that never wait, half of them copying memory.
fn load(threads: u64, seconds: u64) {
    let end = Instant::now() + Duration::from_secs(seconds);
    let threads: Vec<_> = (0..threads)
        .map(|i| {
            thread::spawn(move || {
                let from = vec![1u8; 4 << 20];
                let mut to = vec![0u8; 4 << 20];
                let mut number = i | 1;
                while Instant::now() < end {
                    if i % 2 == 0 {
                        to.copy_from_slice(&from);
                        std::hint::black_box(&to);
                    } else {
                        for _ in 0..200_000 {
                            number = number.wrapping_mul(6364136223846793005).wrapping_add(1);
                        }
                        std::hint::black_box(number);
                    }
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

/// What the ticks of one way measured.
struct Measured {
    asked: usize,
    /// How long after its tick each piece was there.
    took: Vec<Duration>,
    /// How late the host's own thread was, at the worst.
    host_late: Duration,
}

fn host(seconds: u64, busy: u64) {
    #[cfg(target_os = "linux")]
    linux::limit_real_time();
    let ways = vec![
        (Way::Shared, Priority::Normal, 10),
        (Way::Shared, Priority::Normal, 40),
        (Way::OwnProcess, Priority::Normal, 10),
        (Way::OwnProcess, Priority::Normal, 40),
    ];
    #[cfg(target_os = "linux")]
    let ways = [
        ways,
        vec![
            (Way::Second, Priority::Normal, 10),
            (Way::Second, Priority::Normal, 40),
            (Way::Second, Priority::Nice, 10),
            (Way::Second, Priority::RealTime, 10),
            (Way::Socket, Priority::RealTime, 10),
        ],
    ]
    .concat();
    #[cfg(windows)]
    let ways = [
        ways,
        vec![
            (Way::OwnProcess, Priority::Nice, 10),
            (Way::OwnProcess, Priority::Nice, 40),
            (Way::OwnProcess, Priority::RealTime, 10),
            (Way::OwnProcess, Priority::RealTime, 40),
        ],
    ]
    .concat();
    let exe = std::env::current_exe().unwrap();
    let mut load = Command::new(&exe)
        .env(ROLE, "load")
        .args(["--busy", &busy.to_string()])
        .args(["--seconds", &(seconds + 2).to_string()])
        .spawn()
        .unwrap();
    println!("{seconds} s, {busy} busy threads; ms from the tick a piece is asked for at");
    println!(
        "{:12} {:9} {:>5}  {:>7} {:>7} {:>7}  {:>14}  {:>9}",
        "way", "priority", "piece", "median", "99%", "worst", "not in time", "host late"
    );
    let ways: Vec<_> = ways
        .into_iter()
        .map(|(way, priority, ms)| {
            let measuring = thread::spawn(move || measure(way, priority, ms, seconds));
            (way, priority, ms, measuring)
        })
        .collect();
    for (way, priority, ms, measuring) in ways {
        let mut measured = measuring.join().expect("a way's thread");
        let piece = Duration::from_millis(ms);
        let in_time = measured.took.iter().filter(|took| **took <= piece).count();
        measured.took.sort();
        let at = |share: f64| {
            let last = measured.took.len() - 1;
            measured.took[(last as f64 * share) as usize].as_secs_f64() * 1e3
        };
        let way = match way {
            Way::Shared => "shared",
            Way::OwnProcess => "own process",
            #[cfg(target_os = "linux")]
            Way::Second => "second",
            #[cfg(target_os = "linux")]
            Way::Socket => "socket",
        };
        let priority = match priority {
            Priority::Normal => "normal",
            #[cfg(target_os = "linux")]
            Priority::Nice => "nice -11",
            #[cfg(target_os = "linux")]
            Priority::RealTime => "real time",
            #[cfg(windows)]
            Priority::Nice => "highest",
            #[cfg(windows)]
            Priority::RealTime => "critical",
        };
        println!(
            "{way:12} {priority:9} {ms:2} ms  {:7.3} {:7.3} {:7.3}  {:5} of {:5}  {:9.3}",
            at(0.5),
            at(0.99),
            at(1.0),
            measured.asked - in_time,
            measured.asked,
            measured.host_late.as_secs_f64() * 1e3,
        );
    }
    let _ = load.wait();
}

fn measure(way: Way, priority: Priority, ms: u64, seconds: u64) -> Measured {
    let count = u32::try_from(seconds * 1000 / ms).unwrap();
    let len = u32::try_from(ms * BYTES_A_MS).unwrap();
    let piece = Duration::from_millis(ms);
    #[cfg(target_os = "linux")]
    if way == Way::Socket {
        return linux::over_a_socket(priority, piece, count, len);
    }
    over_a_channel(way, priority, piece, count, len)
}

/// The Browser's thread: asks at each tick, `piece` apart. When each was
/// due, and how late the thread was at the worst.
fn ask_at_ticks(piece: Duration, count: u32, mut ask: impl FnMut(u32)) -> (Vec<Instant>, Duration) {
    let start = Instant::now() + Duration::from_millis(50);
    let mut ticks = vec![];
    let mut late = Duration::ZERO;
    for i in 0..count {
        let tick = start + piece * i;
        // None once it is late: on Windows a sleep of no time gives the CPU
        // to whoever waits for it, so a thread that was late once would be
        // later at every tick.
        let early = tick.saturating_duration_since(Instant::now());
        if !early.is_zero() {
            thread::sleep(early);
        }
        late = late.max(tick.elapsed());
        ticks.push(tick);
        ask(i);
    }
    // For the last ones to be answered, however late.
    thread::sleep(Duration::from_secs(1));
    (ticks, late)
}

/// The times the pieces were there, from the tick each was asked for at.
fn measured(ticks: &[Instant], host_late: Duration, there: &[(u32, Instant)]) -> Measured {
    let took = |(i, at): &(u32, Instant)| at.saturating_duration_since(ticks[*i as usize]);
    Measured {
        asked: ticks.len(),
        took: there.iter().map(took).collect(),
        host_late,
    }
}

/// The host's end of a channel to a child.
struct FromChild {
    ready: mpsc::Sender<(u32, Vec<i32>)>,
    there: Arc<Mutex<Vec<(u32, Instant)>>>,
    got: mpsc::Sender<()>,
}

impl Handler<Channel> for FromChild {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<Msg>()? {
            Msg::Ready(process, threads) => {
                let _ = self.ready.send((process, threads));
            }
            Msg::Piece(i, _) => self.there.lock().unwrap().push((i, Instant::now())),
            Msg::Got => {
                let _ = self.got.send(());
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }
}

/// The host's end of one channel, with an IO thread of its own.
struct Served {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    /// The IO thread's number, to raise it by.
    thread: i32,
    ready: mpsc::Receiver<(u32, Vec<i32>)>,
    /// The answers to other messages, for the thread that sends them.
    got: Mutex<mpsc::Receiver<()>>,
}

fn serve_host(channel: Channel, there: Arc<Mutex<Vec<(u32, Instant)>>>) -> Served {
    let (link, end) = endpoint::endpoint(channel, config(true));
    let (ready, told) = mpsc::channel();
    let (got, bodies) = mpsc::channel();
    let handler = FromChild { ready, there, got };
    let (started, start) = mpsc::channel();
    thread::spawn(move || {
        let (io, handle) = IoLoop::new().unwrap();
        handle.serve(end, handler);
        started.send((handle, this_thread())).unwrap();
        io.run();
    });
    let (io, thread) = start.recv().unwrap();
    Served {
        link,
        io,
        thread,
        ready: told,
        got: Mutex::new(bodies),
    }
}

fn over_a_channel(way: Way, priority: Priority, piece: Duration, count: u32, len: u32) -> Measured {
    let exe = std::env::current_exe().unwrap();
    let (mut child, channel) = platform::spawn(Command::new(exe).env(ROLE, "child")).unwrap();
    let there = Arc::new(Mutex::new(vec![]));
    let first = serve_host(channel, there.clone());
    let ready = first.ready.recv_timeout(SOON).expect("the child");
    let (asks, ready) = match way {
        #[cfg(target_os = "linux")]
        Way::Second => {
            let second = serve_host(linux::second_channel(&first), there.clone());
            let ready = second.ready.recv_timeout(SOON).expect("the child, again");
            (Some(second), ready)
        }
        _ => (None, ready),
    };
    let asked = asks.as_ref().unwrap_or(&first);
    raise(priority, std::process::id(), &[this_thread(), asked.thread]);
    raise(priority, ready.0, &ready.1);

    let over = AtomicBool::new(false);
    let (to_first, first_got) = (&first.link, &first.got);
    let (ticks, late) = thread::scope(|scope| {
        if way != Way::OwnProcess {
            scope.spawn(|| other_messages(to_first, first_got, &over));
        }
        let ticks = ask_at_ticks(piece, count, |i| {
            asked.link.send(0, &Msg::Ask(i, len)).unwrap();
        });
        over.store(true, Ordering::Relaxed);
        ticks
    });
    for served in asks.iter().chain([&first]) {
        served.link.close();
        served.io.stop();
    }
    let _ = child.wait();
    let there = there.lock().unwrap();
    measured(&ticks, late, &there)
}

/// About 1 GiB/s to the child, 8 messages of 1 MiB at once.
fn other_messages(to: &Link<Channel>, got: &Mutex<mpsc::Receiver<()>>, over: &AtomicBool) {
    let got = got.lock().unwrap();
    let body = Bytes::from(vec![7u8; 1 << 20]);
    while !over.load(Ordering::Relaxed) {
        for _ in 0..8 {
            let _ = to.send(0, &Msg::Body(body.clone()));
        }
        for _ in 0..8 {
            let _ = got.recv_timeout(SOON);
        }
        thread::sleep(Duration::from_millis(8));
    }
}

/// The child's end of a channel.
struct FromHost {
    asks: mpsc::Sender<(u32, u32)>,
    link: Link<Channel>,
    io: LoopHandle<Channel>,
}

impl Handler<Channel> for FromHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<Msg>()? {
            Msg::Ask(i, len) => {
                let _ = self.asks.send((i, len));
            }
            Msg::Body(_) => {
                let _ = self.link.send(0, &Msg::Got);
            }
            Msg::Second(end) => {
                let channel = end.into_channel().ok_or(BadMessage::Rejected)?;
                thread::spawn(move || serve_child(channel));
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {
        self.io.stop();
    }
}

/// Serves a channel to the host on this thread, and answers what it asks
/// for on another: the renderer's audio thread.
fn serve_child(channel: Channel) {
    let (io, handle) = IoLoop::new().unwrap();
    let (link, end) = endpoint::endpoint(channel, config(false));
    let (asks, asked) = mpsc::channel();
    let answers = link.clone();
    let io_thread = this_thread();
    thread::spawn(move || {
        let threads = vec![this_thread(), io_thread];
        let _ = answers.send(0, &Msg::Ready(std::process::id(), threads));
        for (i, len) in asked {
            let _ = answers.send(0, &Msg::Piece(i, sound(len).into()));
        }
    });
    let from_host = FromHost {
        asks,
        link,
        io: handle.clone(),
    };
    handle.serve(end, from_host);
    io.run();
}

fn sound(len: u32) -> Vec<u8> {
    (0..len / 4)
        .flat_map(|i| (i as f32 * 0.01).sin().to_le_bytes())
        .collect()
}

#[cfg(target_os = "linux")]
use linux::{raise, this_thread};

#[cfg(windows)]
use windows::{raise, this_thread};

#[cfg(not(any(target_os = "linux", windows)))]
fn this_thread() -> i32 {
    0
}

#[cfg(not(any(target_os = "linux", windows)))]
fn raise(_: Priority, _: u32, _: &[i32]) {}
