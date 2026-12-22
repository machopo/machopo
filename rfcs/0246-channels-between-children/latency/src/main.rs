//! Two children, `a` and `b`, and their host: `a` sends `b` small messages
//! one at a time, each answered, and then large ones a few at a time,
//! either over the channel the host gave the two (`a` attaching handles
//! there) or over their channels to the host, whose IO thread decodes each
//! and sends it on. Run as the host; it starts itself again as the two.

use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::{Gone, MAX_QUEUED_BYTES};
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Config, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::platform::{self, Channel};
use serde::{Deserialize, Serialize};

const ROLE: &str = "MACHOPO_LATENCY_ROLE";
/// Round trips, each one message there and one back.
const PINGS: usize = 20_000;
/// Large messages, how long each is, and how many may be unanswered.
const BODIES: u32 = 512;
const BODY_LEN: usize = 1 << 20;
const WINDOW: u32 = 8;
const ROUNDS: usize = 3;

#[derive(Serialize, Deserialize)]
enum Msg {
    Connect(ChannelEnd<Channel>),
    Ping(u32),
    Body(u32, Bytes),
    Got(u32),
    /// The host to `a`: measure, over the channel to `b` or the host's.
    Measure { direct: bool },
    /// `a` to the host: what it measured.
    Measured(String),
}

fn config(attaches: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: attaches,
        peer_may_attach: !attaches,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: false,
        region_limit: 64 << 20,
        ring_limit: 8 << 20,
        ring_spare: 8 << 20,
        pulled_ring_limit: 8 << 20,
        pulled_ring_spare: 8 << 20,
        peer_region_limit: 64 << 20,
        large_regions: None,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

fn main() {
    match std::env::var(ROLE) {
        Ok(role) => child(&role),
        Err(_) => host(),
    }
}

fn host() {
    let exe = std::env::current_exe().unwrap();
    let start = |role: &str| platform::spawn(Command::new(&exe).env(ROLE, role)).unwrap();
    let (mut a_child, to_a) = start("a");
    let (mut b_child, to_b) = start("b");
    let (a, a_endpoint) = endpoint::endpoint(to_a, config(true));
    let (b, b_endpoint) = endpoint::endpoint(to_b, config(true));
    let (io, handle) = IoLoop::new().unwrap();
    let (measured, results) = mpsc::channel();
    handle.serve(
        a_endpoint,
        Relay {
            other: b.clone(),
            measured: Some(measured),
        },
    );
    handle.serve(
        b_endpoint,
        Relay {
            other: a.clone(),
            measured: None,
        },
    );
    let io = thread::spawn(move || io.run());
    let (attaching, plain) = a.channel_ends(&b).unwrap();
    a.send(0, &Msg::Connect(attaching)).unwrap();
    b.send(0, &Msg::Connect(plain)).unwrap();
    println!("{PINGS} round trips; {BODIES} × {} KiB, {WINDOW} unanswered at most", BODY_LEN >> 10);
    for _ in 0..ROUNDS {
        for direct in [true, false] {
            a.send(0, &Msg::Measure { direct }).unwrap();
            let result = results.recv_timeout(Duration::from_secs(600)).unwrap();
            println!("{:8} {result}", if direct { "direct" } else { "relayed" });
        }
    }
    a.close();
    b.close();
    let _ = a_child.wait();
    let _ = b_child.wait();
    handle.stop();
    io.join().unwrap();
}

/// The host's end of a channel to a child: what is for the other child
/// is decoded and sent on, as a host that hands messages on does.
struct Relay {
    other: Link<Channel>,
    measured: Option<mpsc::Sender<String>>,
}

impl Handler<Channel> for Relay {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<Msg>()? {
            Msg::Measured(result) => {
                if let Some(measured) = &self.measured {
                    let _ = measured.send(result);
                }
            }
            msg @ (Msg::Ping(_) | Msg::Body(..) | Msg::Got(_)) => {
                let _ = self.other.send(0, &msg);
            }
            Msg::Connect(_) | Msg::Measure { .. } => return Err(BadMessage::Rejected),
        }
        Ok(())
    }
}

fn child(role: &str) {
    let channel = platform::inherited().expect("an end of a channel to the host");
    let (io, handle) = IoLoop::new().unwrap();
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    let (answers, answered) = mpsc::channel();
    let (measure, measuring) = mpsc::channel::<(Link<Channel>, Link<Channel>)>();
    // `a` measures on a thread of its own, not the IO thread.
    thread::spawn(move || {
        for (path, to_host) in measuring {
            let result = measure_over(&path, &answered);
            let _ = to_host.send(0, &Msg::Measured(result));
        }
    });
    handle.serve(
        endpoint,
        ToHost {
            link,
            io: handle.clone(),
            first: role == "a",
            answers,
            measure,
            peer: None,
        },
    );
    io.run();
}

/// A child's end of its channel to the host.
struct ToHost {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    /// `a`: attaches handles on the channel to `b`, and measures.
    first: bool,
    answers: mpsc::Sender<Msg>,
    measure: mpsc::Sender<(Link<Channel>, Link<Channel>)>,
    peer: Option<Link<Channel>>,
}

impl Handler<Channel> for ToHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<Msg>()? {
            Msg::Connect(end) => {
                let channel = end.into_channel().ok_or(BadMessage::Rejected)?;
                let (peer, endpoint) = endpoint::endpoint(channel, config(self.first));
                if self.first {
                    self.io.serve(endpoint, Answers(self.answers.clone()));
                } else {
                    self.io.serve(endpoint, Echo(peer.clone()));
                }
                self.peer = Some(peer);
            }
            Msg::Measure { direct } => {
                let path = if direct { self.peer.clone() } else { Some(self.link.clone()) };
                let path = path.ok_or(BadMessage::Rejected)?;
                let _ = self.measure.send((path, self.link.clone()));
            }
            // Relayed: answers for `a`, and what `b` answers.
            msg if self.first => {
                let _ = self.answers.send(msg);
            }
            msg => {
                if let Some(answer) = answer(msg) {
                    let _ = self.link.send(0, &answer);
                }
            }
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {
        self.io.stop();
    }
}

/// What `b` answers.
fn answer(msg: Msg) -> Option<Msg> {
    match msg {
        Msg::Ping(i) => Some(Msg::Ping(i)),
        Msg::Body(i, body) if body.len() == BODY_LEN => Some(Msg::Got(i)),
        _ => None,
    }
}

/// `b`'s end of the channel to `a`.
struct Echo(Link<Channel>);

impl Handler<Channel> for Echo {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        if let Some(answer) = answer(message.decode()?) {
            let _ = self.0.send(0, &answer);
        }
        Ok(())
    }
}

/// `a`'s end of the channel to `b`.
struct Answers(mpsc::Sender<Msg>);

impl Handler<Channel> for Answers {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let _ = self.0.send(message.decode()?);
        Ok(())
    }
}

fn measure_over(path: &Link<Channel>, answered: &mpsc::Receiver<Msg>) -> String {
    let mut times = Vec::with_capacity(PINGS);
    for i in 0..PINGS as u32 {
        let started = Instant::now();
        path.send(0, &Msg::Ping(i)).unwrap();
        while !matches!(answered.recv().unwrap(), Msg::Ping(j) if j == i) {}
        times.push(started.elapsed());
    }
    times.sort();
    let micros = |at: usize| times[at].as_secs_f64() * 1e6;
    let (median, p99) = (micros(PINGS / 2), micros(PINGS * 99 / 100));

    let body = Bytes::from(vec![7; BODY_LEN]);
    let started = Instant::now();
    let (mut sent, mut got) = (0, 0);
    while got < BODIES {
        while sent < BODIES && sent - got < WINDOW {
            path.send(0, &Msg::Body(sent, body.clone())).unwrap();
            sent += 1;
        }
        if let Msg::Got(_) = answered.recv().unwrap() {
            got += 1;
        }
    }
    let mib = f64::from(BODIES) * BODY_LEN as f64 / f64::from(1 << 20);
    let rate = mib / started.elapsed().as_secs_f64();
    format!("round trip median {median:6.1} µs, p99 {p99:6.1} µs; {rate:6.0} MiB/s")
}
