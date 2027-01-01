//! A host talking to its child over a second channel beside the first: it
//! keeps an end, which attaches handles as its end of the first does, and
//! gives the child the other in a message; or to itself over one with both
//! ends here. The test is the host, and starts itself again as the child
//! (this file's `child`, told what to be by an environment variable).
//!
//! Wherever a platform makes channels' ends; nothing here names one.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use base::memory_dump::Kind;
use bytes::Bytes;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::{Gone, Transport};
use ipc::core::frame::{BadMessage, Encoder};
use ipc::data_pipe::{self, Read};
use ipc::endpoint::{self, Handler, IoLoop, Link, LoopHandle, Platform, Received};
use ipc::platform::{self, Channel};
use serde::{Deserialize, Serialize};

use super::process_channel::{
    Alone, Host, KIB, Msg, OTHER, ROLE, SETUP, SOON, command, config, frame, text,
};

/// What a host says to a child here.
#[derive(Debug, Serialize, Deserialize)]
enum ToChild {
    /// Its end of the second channel.
    Connect(ChannelEnd<Channel>),
    Text(String),
}

/// Past what goes in a message.
const BODY_LEN: usize = 300 * KIB;

fn pattern(len: usize, salt: u8) -> Bytes {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(salt))
        .collect()
}

fn sum(bytes: &[u8]) -> u64 {
    bytes.iter().map(|byte| u64::from(*byte)).sum()
}

/// The child's side: is what `ROLE` says. Without `ROLE` (the test run
/// itself) it does nothing.
#[test]
fn child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    // A child nothing tells to end (its host failed and is gone) ends by
    // itself: one left behind keeps the test run's output open.
    thread::spawn(|| {
        thread::sleep(SOON * 3);
        std::process::exit(9);
    });
    let Some(channel) = platform::inherited() else {
        std::process::exit(SETUP);
    };
    if role == "deaf" {
        // Has its end and reads nothing on it, till it is killed.
        thread::sleep(SOON * 3);
        std::process::exit(OTHER);
    }
    let (io, handle) = IoLoop::new().unwrap();
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    handle.serve(
        endpoint,
        FromHost {
            link,
            io: handle.clone(),
            rogue: role == "handle",
        },
    );
    io.run();
    std::process::exit(0);
}

/// A child's end of its host's channel.
struct FromHost {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    /// It isn't ours on the second channel: it sends a handle there.
    rogue: bool,
}

impl Handler<Channel> for FromHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<ToChild>()? {
            ToChild::Connect(end) => {
                let channel = end.into_channel().ok_or(BadMessage::Rejected)?;
                let to_host = self.link.clone();
                if self.rogue {
                    thread::spawn(move || {
                        let code = sends_a_handle(&channel);
                        let _ = to_host.send(0, &Msg::Text(format!("rogue {code}")));
                    });
                    return Ok(());
                }
                let (link, endpoint) = endpoint::endpoint(channel, config(false));
                self.io.serve(endpoint, Answering { link, to_host });
            }
            ToChild::Text(text) => {
                let _ = self.link.send(0, &Msg::Text(format!("echo {text}")));
            }
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {
        self.io.stop();
    }
}

/// The child as one that isn't ours: a good message with a handle attached.
/// What it is told once the host's end goes.
fn sends_a_handle(channel: &Channel) -> i32 {
    let Some((_mapping, handle)) = channel.create(64 * KIB, false, Kind::Messages) else {
        return SETUP;
    };
    let alone = Alone::new(channel);
    let with_handle = frame(&mut Encoder::new(), 0, &text("with a handle"), 1);
    if channel.write(&with_handle, &mut vec![handle]).is_err() {
        return SETUP;
    }
    alone.until_the_host_goes()
}

/// The child's end of the second channel: answers what it is sent, there,
/// and tells its host by the first why it was over.
struct Answering {
    link: Link<Channel>,
    to_host: Link<Channel>,
}

impl Handler<Channel> for Answering {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let answer = match message.decode::<Msg>()? {
            Msg::Text(text) => Msg::Text(format!("echo {text}")),
            // Back by a region the host made for it to write.
            Msg::Body(body) => Msg::Body(body),
            Msg::Stream { pipe } => {
                let mut reader = message.take_pipe(pipe).ok_or(BadMessage::Rejected)?;
                let link = self.link.clone();
                thread::spawn(move || {
                    let (mut len, mut total) = (0usize, 0u64);
                    loop {
                        match reader.read(48 * KIB) {
                            Read::Data(bytes) => {
                                len += bytes.len();
                                total += sum(&bytes);
                            }
                            Read::Empty => thread::yield_now(),
                            Read::Done => break,
                        }
                    }
                    let _ = link.send(0, &Msg::Text(format!("pipe {len} {total}")));
                });
                return Ok(());
            }
        };
        let _ = self.link.send(0, &answer);
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        let _ = self.to_host.send(0, &Msg::Text(format!("peer {gone:?}")));
    }
}

/// A child started as `role`, with the host's endpoint over a channel to
/// it.
fn start(role: &str) -> Host {
    let (child, channel) = platform::spawn(&mut command("second_channel::child", role)).unwrap();
    Host::over(channel, child)
}

/// What a host's end of a second channel to its child hears.
#[derive(Debug, PartialEq)]
enum Heard {
    Said(Msg),
    Over(Gone),
}

struct Hears(mpsc::Sender<Heard>);

impl Handler<Channel> for Hears {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let _ = self.0.send(Heard::Said(message.decode()?));
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        let _ = self.0.send(Heard::Over(gone));
    }
}

/// A second channel to a host's child, the child sent its end of it and
/// this one read by a thread of its own.
struct Second {
    link: Link<Channel>,
    heard: mpsc::Receiver<Heard>,
    io: LoopHandle<Channel>,
}

impl Second {
    fn to(host: &Host) -> Self {
        let (ours, theirs) = host.link.channel_to_peer().unwrap();
        let second = Self::over(ours, true);
        host.link.send(0, &ToChild::Connect(theirs)).unwrap();
        second
    }

    fn over(end: Channel, attaching: bool) -> Self {
        let (link, endpoint) = endpoint::endpoint(end, config(attaching));
        let (hears, heard) = mpsc::channel();
        let (io, handle) = IoLoop::new().unwrap();
        handle.serve(endpoint, Hears(hears));
        thread::spawn(move || io.run());
        Self {
            link,
            heard,
            io: handle,
        }
    }

    fn next(&self) -> Heard {
        self.heard.recv_timeout(SOON).expect("the second channel's")
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        self.io.stop();
    }
}

/// Waits for the host's channel to be over and its child to exit: what
/// the child exited with.
fn exit_code(host: Host) -> i32 {
    let (gone, code) = host.end();
    assert!(matches!(gone, Gone::Closed | Gone::PeerClosed), "{gone:?}");
    code
}

#[test]
fn a_host_talks_to_its_child_over_a_second_channel_beside_the_first() {
    let host = start("ours");
    let second = Second::to(&host);
    second.link.send(0, &text("hello")).unwrap();
    assert_eq!(second.next(), Heard::Said(text("echo hello")));
    // Large bytes, there and back by regions the host makes, and a pipe:
    // on Windows the host puts their handles in the child's process.
    let body = Msg::Body(pattern(BODY_LEN, 1));
    second.link.send(0, &body).unwrap();
    assert_eq!(second.next(), Heard::Said(body));
    let (mut source, consumer) = data_pipe::create(128 * KIB);
    let pipe = second.link.open_pipe(consumer).unwrap();
    second.link.send(0, &Msg::Stream { pipe }).unwrap();
    source.try_write(pattern(10 * KIB, 2)).unwrap();
    drop(source);
    let piped = format!("pipe {} {}", 10 * KIB, sum(&pattern(10 * KIB, 2)));
    assert_eq!(second.next(), Heard::Said(text(&piped)));
    // The first goes on beside it, and once it is over.
    host.link.send(0, &ToChild::Text("one".into())).unwrap();
    assert_eq!(host.next(), (0, text("echo one")));
    second.link.close();
    assert_eq!(second.next(), Heard::Over(Gone::Closed));
    assert_eq!(host.next(), (0, text("peer PeerClosed")));
    host.link.send(0, &ToChild::Text("two".into())).unwrap();
    assert_eq!(host.next(), (0, text("echo two")));
    host.link.close();
    assert_eq!(exit_code(host), 0);
}

#[test]
fn a_channel_within_this_process_is_as_one_to_a_child() {
    let (ours, theirs) = platform::channel_to_self().unwrap();
    let ours = Second::over(ours, true);
    // Before the other end is one.
    ours.link.send(0, &text("early")).unwrap();
    let theirs = Second::over(theirs.into_channel().unwrap(), false);
    assert_eq!(theirs.next(), Heard::Said(text("early")));
    // Large bytes, by regions this end makes: what opens them is put in the
    // same process.
    let goes = |from: &Second, to: &Second| {
        let body = pattern(BODY_LEN, 1);
        from.link.send(0, &Msg::Body(body.clone())).unwrap();
        assert_eq!(to.next(), Heard::Said(Msg::Body(body)));
    };
    goes(&ours, &theirs);
    assert!(ours.link.regions().0 > 0);
    // The other end has none for its first, which goes in the message and
    // asks for one: it may come after what was sent is here.
    goes(&theirs, &ours);
    let waited = Instant::now();
    while theirs.link.regions().0 == 0 {
        assert!(waited.elapsed() < SOON, "asked for, and none came");
        thread::sleep(Duration::from_millis(1));
    }
    goes(&theirs, &ours);
    theirs.link.close();
    assert_eq!(theirs.next(), Heard::Over(Gone::Closed));
    assert_eq!(ours.next(), Heard::Over(Gone::PeerClosed));
}

#[test]
fn a_child_gone_is_heard_on_the_second_channel_too() {
    let mut host = start("ours");
    let second = Second::to(&host);
    second.link.send(0, &text("hello")).unwrap();
    assert_eq!(second.next(), Heard::Said(text("echo hello")));
    host.child.kill().unwrap();
    assert_eq!(second.next(), Heard::Over(Gone::PeerClosed));
    let (gone, _) = host.end();
    assert_eq!(gone, Gone::PeerClosed);

    // One that never read its end of it, wherever that was.
    let mut deaf = start("deaf");
    let second = Second::to(&deaf);
    deaf.child.kill().unwrap();
    deaf.child.wait().unwrap();
    platform::child_gone(deaf.child.id());
    assert_eq!(second.next(), Heard::Over(Gone::PeerClosed));
    let _ = deaf.end();
}

#[test]
fn a_handle_from_a_child_on_the_second_channel_closes_that_one_alone() {
    let host = start("handle");
    let second = Second::to(&host);
    assert_eq!(
        second.next(),
        Heard::Over(Gone::BadMessage(BadMessage::HandlesNotAllowed))
    );
    assert_eq!(host.next(), (0, text("rogue 21")));
    host.link.send(0, &ToChild::Text("still".into())).unwrap();
    assert_eq!(host.next(), (0, text("echo still")));
    host.link.close();
    assert_eq!(exit_code(host), 0);
}
