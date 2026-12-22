//! What only Linux is measured with: priorities (rtkit), a second channel to
//! the same child, and a socket between the two threads.

use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, Received};
use ipc::platform::Channel;

use crate::{Measured, Msg, Priority, ROLE, SOON, Served, ask_at_ticks, config, measured, sound};

pub(crate) fn this_thread() -> i32 {
    // SAFETY: it takes nothing.
    unsafe { libc::gettid() }
}

/// rtkit gives real time only to a process that is killed when it takes
/// the CPU for too long.
pub(crate) fn limit_real_time() {
    let limit = libc::rlimit {
        rlim_cur: 200_000,
        rlim_max: 200_000,
    };
    // SAFETY: a whole `rlimit`, only read.
    let set = unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &limit) };
    assert_eq!(set, 0);
}

/// Asks rtkit. It gives a user 25 threads in 20 s, so runs right after
/// each other are refused some: said, since that row is then another's.
pub(crate) fn raise(priority: Priority, process: u32, threads: &[i32]) {
    let (method, types, value) = match priority {
        Priority::Normal => return,
        Priority::Nice => ("MakeThreadHighPriorityWithPID", "tti", "-11"),
        Priority::RealTime => ("MakeThreadRealtimeWithPID", "ttu", "10"),
    };
    for thread in threads {
        let answer = Command::new("busctl")
            .args(["--system", "call", "org.freedesktop.RealtimeKit1"])
            .args([
                "/org/freedesktop/RealtimeKit1",
                "org.freedesktop.RealtimeKit1",
            ])
            .args([method, types, &process.to_string(), &thread.to_string()])
            .args(["--", value])
            .output()
            .unwrap();
        if !answer.status.success() {
            let why = String::from_utf8_lossy(&answer.stderr);
            println!("refused: {method}: {}", why.trim());
        }
    }
}

/// Takes the end of a channel it is sent.
struct TakesEnd(mpsc::Sender<Channel>);

impl Handler<Channel> for TakesEnd {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        if let Msg::Second(end) = message.decode::<Msg>()? {
            let _ = self.0.send(end.into_channel().ok_or(BadMessage::Rejected)?);
        }
        Ok(())
    }
}

/// A second channel to `first`'s child: the host's end, the other sent to
/// the child. `ipc` makes a channel between two peers of the host, so the
/// host is a peer of its own here.
pub(crate) fn second_channel(first: &Served) -> Channel {
    let (one, other) = Channel::pair().unwrap();
    let (to_self, one) = endpoint::endpoint(one, config(true));
    let (_from_self, other) = endpoint::endpoint(other, config(false));
    let (taken, end) = mpsc::channel();
    first.io.serve(one, TakesEnd(taken.clone()));
    first.io.serve(other, TakesEnd(taken));
    let (attaches, plain) = to_self.channel_ends(&first.link).unwrap();
    to_self.send(0, &Msg::Second(attaches)).unwrap();
    first.link.send(0, &Msg::Second(plain)).unwrap();
    end.recv_timeout(SOON).expect("the host's own end")
}

pub(crate) fn over_a_socket(priority: Priority, piece: Duration, count: u32, len: u32) -> Measured {
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .env(ROLE, "socket")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .spawn()
        .unwrap();
    let mut thread = [0; 4];
    ours.read_exact(&mut thread).unwrap();
    raise(priority, child.id(), &[i32::from_le_bytes(thread)]);
    let mut asks = ours.try_clone().unwrap();
    // Chromium's audio thread reads the answer itself, at its next tick:
    // here another does, raised too, so that it is known when it came.
    let (reading, reader) = mpsc::channel();
    let answers = thread::spawn(move || {
        reading.send(this_thread()).unwrap();
        let mut there = vec![];
        let mut piece = vec![0; 4 + len as usize];
        while ours.read_exact(&mut piece).is_ok() {
            let number = piece[..4].try_into().unwrap();
            there.push((u32::from_le_bytes(number), Instant::now()));
        }
        there
    });
    raise(
        priority,
        std::process::id(),
        &[this_thread(), reader.recv().unwrap()],
    );
    let (ticks, late) = ask_at_ticks(piece, count, |i| {
        let ask = [i.to_le_bytes(), len.to_le_bytes()].concat();
        asks.write_all(&ask).unwrap();
    });
    asks.shutdown(std::net::Shutdown::Write).unwrap();
    let _ = child.wait();
    measured(&ticks, late, &answers.join().unwrap())
}

pub(crate) fn socket_child() {
    limit_real_time();
    // SAFETY: the host started this process with the socket as its stdin,
    // and nothing else here takes it.
    let mut host = UnixStream::from(unsafe { OwnedFd::from_raw_fd(0) });
    host.write_all(&this_thread().to_le_bytes()).unwrap();
    let mut ask = [0; 8];
    while host.read_exact(&mut ask).is_ok() {
        let mut answer = ask[..4].to_vec();
        answer.extend(sound(u32::from_le_bytes(ask[4..].try_into().unwrap())));
        host.write_all(&answer).unwrap();
    }
}
