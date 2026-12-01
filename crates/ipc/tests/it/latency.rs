//! An experiment, not a test: how long a message takes from one child to
//! another when it goes straight (one hop) or by way of the host's IO
//! thread (two hops, as a port router in the browser would forward it).
//!
//! Three processes: this test is the host, one IO thread serving every
//! channel (the browser's). Child A, the pinger, sends a body, waits for it
//! back and sends the next, timing each round trip on its own IO thread.
//! Whoever receives a body copies it out, as a renderer deserializing it
//! would. See `Mode` for the ways a body goes.
//!
//! What a renderer adds after its IO thread (the task to its main thread)
//! is the same either way, so it is left out.

use std::str::FromStr;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Config, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::platform::{self, Channel, Child};
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

use crate::process_channel::{KIB, ROLE, command, config};

/// What the pinger's body is sent with, what the host passes on and what
/// is answered with.
const PING: u32 = 0;
/// The host telling the pinger what to time.
const GO: u32 = 1;
/// The pinger's numbers, to the host's test thread.
const RESULT: u32 = 2;

#[derive(Serialize, Deserialize)]
enum Lat {
    Text(String),
    Body(SharedBuffer),
    /// A body of this length in the region the sender writes for its
    /// peer (`Mode::TwoHopsShared`).
    Shared(u32),
    /// The peer's region read, back to its writer by way of the host.
    Released,
}

/// From this long on a body goes in a region (the codec's least region).
const SHARED_FROM: usize = 64 * KIB;
/// The names of the two regions, A's to B and B's to A, for the children.
const SHM: &str = "MACHOPO_LATENCY_SHM";
#[cfg(unix)]
const SHM_LEN: usize = 4 * MIB;

/// A region two children share, standing in for one the browser would
/// make for two renderers: POSIX shared memory, opened by name. The
/// host makes it and never maps it, as the browser wouldn't.
#[cfg(unix)]
#[allow(unsafe_code, reason = "an experiment, not kept: shared memory by hand")]
mod shm {
    use std::ffi::CString;
    use std::fs::File;
    use std::os::fd::FromRawFd;

    use memmap2::{Mmap, MmapMut};

    fn open(name: &str, flags: libc::c_int) -> File {
        let name_c = CString::new(name).unwrap();
        // SAFETY: a NUL-terminated name that lives through the call.
        let fd = unsafe { libc::shm_open(name_c.as_ptr(), flags, 0o600 as libc::c_uint) };
        assert!(
            fd >= 0,
            "shm_open {name}: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: a descriptor just opened, which nothing else owns.
        unsafe { File::from_raw_fd(fd) }
    }

    pub fn create(name: &str, len: usize) {
        let file = open(name, libc::O_CREAT | libc::O_EXCL | libc::O_RDWR);
        file.set_len(len as u64).unwrap();
    }

    pub fn unlink(name: &str) {
        let name_c = CString::new(name).unwrap();
        // SAFETY: a NUL-terminated name that lives through the call.
        unsafe { libc::shm_unlink(name_c.as_ptr()) };
    }

    pub fn to_write(name: &str) -> MmapMut {
        let file = open(name, libc::O_RDWR);
        // SAFETY: the object is made once, at its length, and nobody
        // shrinks it; its reader only reads.
        unsafe { MmapMut::map_mut(&file) }.unwrap()
    }

    pub fn to_read(name: &str) -> Mmap {
        let file = open(name, libc::O_RDONLY);
        // SAFETY: as in `to_write`; what the writer writes meanwhile is
        // only ever copied out, after the message that names it.
        unsafe { Mmap::map(&file) }.unwrap()
    }
}

/// The region this child writes for its peer, and the one it reads.
#[cfg(unix)]
type Shared = (memmap2::MmapMut, memmap2::Mmap);
#[cfg(not(unix))]
type Shared = (Vec<u8>, Vec<u8>);

fn copy_from(region: &[u8], len: usize) -> Bytes {
    let mut out = vec![0; len];
    out.copy_from_slice(&region[..len]);
    out.into()
}

/// A body's bytes, copied out to this process's own memory.
fn copied(body: &SharedBuffer) -> Bytes {
    if let Some(bytes) = body.as_bytes() {
        return bytes.clone();
    }
    let mut out = vec![0; body.len()];
    assert!(body.copy_to(0, &mut out));
    out.into()
}

/// A pinger's state: one round trip in flight at a time.
struct Pinger {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    shared: Option<Shared>,
    body: Bytes,
    warm: usize,
    want: usize,
    samples: Vec<Duration>,
    sent_at: Instant,
}

impl Pinger {
    fn send(&mut self) {
        self.sent_at = Instant::now();
        let len = self.body.len();
        let msg = match &mut self.shared {
            Some((write, _)) if len >= SHARED_FROM => {
                write[..len].copy_from_slice(&self.body);
                Lat::Shared(len as u32)
            }
            _ => Lat::Body(SharedBuffer::from(self.body.clone())),
        };
        let _ = self.link.send(PING, &msg);
    }

    fn report(&mut self) {
        self.samples.sort_unstable();
        let at = |q: f64| self.samples[((self.samples.len() - 1) as f64 * q) as usize].as_nanos();
        let total: u128 = self.samples.iter().map(Duration::as_nanos).sum();
        let mean = total / self.samples.len() as u128;
        let text = format!(
            "{} {} {} {} {} {}",
            at(0.0),
            at(0.5),
            at(0.9),
            at(0.99),
            mean,
            self.samples.len()
        );
        let _ = self.link.send(RESULT, &Lat::Text(text));
    }
}

impl Handler<Channel> for Pinger {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<Lat>()? {
            Lat::Text(go) => {
                let mut words = go.split(' ').map(|word| usize::from_str(word).unwrap());
                let (len, want, warm) = (
                    words.next().unwrap(),
                    words.next().unwrap(),
                    words.next().unwrap(),
                );
                self.body = (0..len).map(|i| i as u8).collect();
                self.want = want;
                self.warm = warm;
                self.samples.clear();
                self.send();
            }
            got @ (Lat::Body(_) | Lat::Shared(_)) => {
                let body = match got {
                    Lat::Body(body) => copied(&body),
                    Lat::Shared(len) => copy_from(&self.shared.as_ref().unwrap().1, len as usize),
                    _ => unreachable!(),
                };
                let took = self.sent_at.elapsed();
                assert_eq!(body.len(), self.body.len());
                if self.warm > 0 {
                    self.warm -= 1;
                } else {
                    self.samples.push(took);
                }
                if self.samples.len() < self.want {
                    self.send();
                } else {
                    self.report();
                }
                if self.shared.is_some() && body.len() >= SHARED_FROM {
                    let _ = self.link.send(PING, &Lat::Released);
                }
            }
            Lat::Released => {}
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {
        self.io.stop();
    }
}

/// Child B: copies out what it is sent and sends that back, from its IO
/// thread.
struct Echo {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    shared: Option<Shared>,
}

impl Handler<Channel> for Echo {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let destination = message.destination();
        match message.decode::<Lat>()? {
            Lat::Body(body) => {
                let body = SharedBuffer::from(copied(&body));
                let _ = self.link.send(destination, &Lat::Body(body));
            }
            Lat::Shared(len) => {
                let len = len as usize;
                let (write, read) = self.shared.as_mut().unwrap();
                let body = copy_from(read, len);
                write[..len].copy_from_slice(&body);
                let _ = self.link.send(destination, &Lat::Shared(len as u32));
                let _ = self.link.send(destination, &Lat::Released);
            }
            Lat::Released => {}
            Lat::Text(_) => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {
        self.io.stop();
    }
}

#[test]
fn child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(600));
        std::process::exit(9);
    });
    let channel = platform::inherited().unwrap();
    // As a renderer's end in `protocol`: it takes up to 64 MiB of regions.
    let child_config = Config {
        region_limit: 64 << 20,
        peer_region_limit: 0,
        ..config(false)
    };
    let (link, endpoint) = endpoint::endpoint(channel, child_config);
    let (io, handle) = IoLoop::new().unwrap();
    let io_handle = handle.clone();
    let shared = std::env::var(SHM)
        .ok()
        .map(|names| open_shared(&names, role == "pinger"));
    match role.as_str() {
        "pinger" => handle.serve(
            endpoint,
            Pinger {
                link,
                io: io_handle,
                shared,
                body: Bytes::new(),
                warm: 0,
                want: 0,
                samples: Vec::new(),
                sent_at: Instant::now(),
            },
        ),
        _ => handle.serve(
            endpoint,
            Echo {
                link,
                io: io_handle,
                shared,
            },
        ),
    }
    io.run();
    std::process::exit(0);
}

/// A writes the first region and reads the second; B the other way.
#[cfg(unix)]
fn open_shared(names: &str, pinger: bool) -> Shared {
    let (a_to_b, b_to_a) = names.split_once(' ').unwrap();
    let (write, read) = if pinger {
        (a_to_b, b_to_a)
    } else {
        (b_to_a, a_to_b)
    };
    (shm::to_write(write), shm::to_read(read))
}

#[cfg(not(unix))]
fn open_shared(_: &str, _: bool) -> Shared {
    unimplemented!("POSIX shared memory")
}

/// The host's handler of one child's channel: the pinger's numbers go to
/// the test thread, a body to `to` (back to the pinger itself for one hop;
/// to the other child for two).
struct Middle {
    to: Link<Channel>,
    /// Whether a body in a region goes straight into one of `to`'s, one
    /// copy, rather than out to this process's memory and from there into
    /// `to`'s region, two.
    one_copy: bool,
    results: mpsc::Sender<String>,
    /// How long each body took the host's IO thread, from the message
    /// coming to its going.
    spent: mpsc::Sender<u128>,
}

impl Handler<Channel> for Middle {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let started = Instant::now();
        let destination = message.destination();
        match message.decode::<Lat>()? {
            Lat::Text(text) => {
                let _ = self.results.send(text);
            }
            Lat::Shared(len) => {
                let _ = self.to.send(destination, &Lat::Shared(len));
                let _ = self.spent.send(started.elapsed().as_nanos());
            }
            Lat::Released => {
                let _ = self.to.send(destination, &Lat::Released);
            }
            Lat::Body(body) => {
                let region = if self.one_copy && body.as_bytes().is_none() {
                    self.to.take_region(body.len())
                } else {
                    None
                };
                let out = match region {
                    Some(mut writer) => {
                        assert!(body.copy_to(0, writer.bytes_mut()));
                        SharedBuffer::from(writer)
                    }
                    None => SharedBuffer::from(copied(&body)),
                };
                drop(body);
                let _ = self.to.send(destination, &Lat::Body(out));
                let _ = self.spent.send(started.elapsed().as_nanos());
            }
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

fn spawn(role: &str, shared: Option<&str>) -> (Child, Channel) {
    let mut command = command("latency::child", role);
    if let Some(names) = shared {
        command.env(SHM, names);
    }
    platform::spawn(&mut command).unwrap()
}

fn wait_for(mut child: Child) {
    let waited = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if waited.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            panic!("a child never exited");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// A -> host -> A, large bytes in regions the host makes: a direct
    /// channel, were it to have regions.
    OneHop,
    /// The same with no regions on either side: large bytes go in the
    /// message (out of line on macOS), as on a channel between two
    /// renderers, neither of which makes regions.
    OneHopInline,
    /// A -> host -> B -> host -> A, regions as between the browser and a
    /// renderer; the host copies a body out and then into the next
    /// channel's region.
    TwoHops,
    /// The same, the host copying a body from one region straight into
    /// the next.
    TwoHopsOneCopy,
    /// The same, a body from 64 KiB on in a region only for A's bodies to
    /// B (and one for B's to A), which the host doesn't touch: it passes
    /// on the length, and the reader's "read" back to the writer.
    TwoHopsShared,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::OneHop => "one hop         ",
            Mode::OneHopInline => "one hop, inline ",
            Mode::TwoHops => "two hops        ",
            Mode::TwoHopsOneCopy => "two hops, 1 copy",
            Mode::TwoHopsShared => "two hops, shared",
        }
    }
}

/// A run's numbers for each size, in ns: min, median, p90, p99, mean,
/// samples, and the median of the host's time per body.
fn run(mode: Mode, sizes: &[(usize, usize, usize)]) -> Vec<[u128; 7]> {
    let (io, handle) = IoLoop::<Channel>::new().unwrap();
    let looped = thread::spawn(move || io.run());
    let (results, came) = mpsc::channel();
    let (spent, was_spent) = mpsc::channel();
    // The browser's limit on a renderer's channel, in `protocol`.
    let regions = if mode == Mode::OneHopInline {
        0
    } else {
        64 << 20
    };
    let host_config = Config {
        region_limit: regions,
        peer_region_limit: regions,
        ..config(true)
    };
    let one_copy = mode == Mode::TwoHopsOneCopy;
    let shared = (mode == Mode::TwoHopsShared).then(make_shared);
    let names = shared
        .as_ref()
        .map(|(a_to_b, b_to_a)| format!("{a_to_b} {b_to_a}"));
    let (a, a_channel) = spawn("pinger", names.as_deref());
    let (a_link, a_end) = endpoint::endpoint(a_channel, host_config);
    let mut b = None;
    if matches!(
        mode,
        Mode::TwoHops | Mode::TwoHopsOneCopy | Mode::TwoHopsShared
    ) {
        let (b_child, b_channel) = spawn("echo", names.as_deref());
        let (b_link, b_end) = endpoint::endpoint(b_channel, host_config);
        handle.serve(
            a_end,
            Middle {
                to: b_link,
                one_copy,
                results: results.clone(),
                spent: spent.clone(),
            },
        );
        handle.serve(
            b_end,
            Middle {
                to: a_link.clone(),
                one_copy,
                results,
                spent,
            },
        );
        b = Some(b_child);
    } else {
        handle.serve(
            a_end,
            Middle {
                to: a_link.clone(),
                one_copy,
                results,
                spent,
            },
        );
    }
    let numbers = sizes
        .iter()
        .map(|(len, want, warm)| {
            a_link
                .send(GO, &Lat::Text(format!("{len} {want} {warm}")))
                .unwrap();
            let text = came.recv_timeout(Duration::from_secs(300)).unwrap();
            let mut host: Vec<u128> = was_spent.try_iter().collect();
            host.sort_unstable();
            let mut words = text
                .split(' ')
                .map(|word| u128::from_str(word).unwrap())
                .chain([host[host.len() / 2]]);
            std::array::from_fn(|_| words.next().unwrap())
        })
        .collect();
    handle.stop();
    looped.join().unwrap();
    wait_for(a);
    if let Some(b) = b {
        wait_for(b);
    }
    if let Some((a_to_b, b_to_a)) = shared {
        unlink_shared(&a_to_b);
        unlink_shared(&b_to_a);
    }
    numbers
}

#[cfg(unix)]
fn make_shared() -> (String, String) {
    static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = |way: &str| format!("/mlat{}r{run}{way}", std::process::id());
    let (a_to_b, b_to_a) = (name("ab"), name("ba"));
    shm::create(&a_to_b, SHM_LEN);
    shm::create(&b_to_a, SHM_LEN);
    (a_to_b, b_to_a)
}

#[cfg(unix)]
fn unlink_shared(name: &str) {
    shm::unlink(name);
}

#[cfg(not(unix))]
fn make_shared() -> (String, String) {
    unimplemented!("POSIX shared memory")
}

#[cfg(not(unix))]
fn unlink_shared(_: &str) {}

fn us(ns: u128) -> String {
    format!("{:.1}", ns as f64 / 1000.0)
}

#[test]
#[ignore = "an experiment: run it by hand, in release"]
fn one_hop_and_two_hops() {
    let rounds: usize = std::env::var("LATENCY_ROUNDS")
        .ok()
        .map_or(3, |rounds| rounds.parse().unwrap());
    // (bytes, round trips timed, round trips first, untimed)
    let sizes = [
        (64, 20_000, 1_000),
        (KIB, 20_000, 1_000),
        (16 * KIB, 10_000, 500),
        (64 * KIB, 5_000, 300),
        (256 * KIB, 2_000, 200),
        (MIB, 500, 50),
        (4 * MIB, 200, 20),
    ];
    let modes = [
        Mode::OneHop,
        Mode::OneHopInline,
        Mode::TwoHops,
        Mode::TwoHopsOneCopy,
        #[cfg(unix)]
        Mode::TwoHopsShared,
    ];
    for round in 0..rounds {
        // Turn about, so that a drift of the machine's state is in each.
        for turn in 0..modes.len() {
            let mode = modes[(round + turn) % modes.len()];
            let numbers = run(mode, &sizes);
            for ((len, ..), [min, median, p90, p99, mean, samples, host]) in
                sizes.iter().zip(numbers)
            {
                println!(
                    "round {round} {} {len:>8} B: round trip min {} median {} p90 {} p99 {} mean {} us ({samples}); host per body {} us",
                    mode.name(),
                    us(min),
                    us(median),
                    us(p90),
                    us(p99),
                    us(mean),
                    us(host),
                );
            }
        }
    }
}

const MIB: usize = 1 << 20;
