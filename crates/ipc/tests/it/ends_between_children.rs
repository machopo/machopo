//! Two children talking over a channel their host made and gave them,
//! each its end in a message over the host's channel to it: one of them
//! attaches handles on the new channel as a host does (it makes the
//! regions both write their large bytes in, and opens pipes), and the
//! other doesn't. The test is the host, and starts itself again as the
//! children (this file's `child`, told what to be by an environment
//! variable). And a host talking to one child over a second channel, an
//! end of which it keeps, or to itself over one with both ends here.
//!
//! Wherever a platform makes channels' ends; nothing here names one.

use std::sync::mpsc;
use std::thread;

use bytes::Bytes;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::{Gone, Transport};
use ipc::core::frame::{BadMessage, Encoder};
use ipc::core::region::MIN_REGION_LEN;
use ipc::data_pipe::{self, Read, TryWriteError};
use ipc::endpoint::{self, Event, Handler, IoLoop, Link, LoopHandle, Platform, Received};
use ipc::platform::{self, Channel};
use serde::{Deserialize, Serialize};

use super::process_channel::{
    Alone, Host, KIB, Msg, OTHER, ROLE, SETUP, SOON, WRITABLE, command, config, frame, text,
};

/// What a host says to a child here.
#[derive(Debug, Serialize, Deserialize)]
enum ToChild {
    /// Its end of the channel to the other child.
    Connect(ChannelEnd<Channel>),
    Text(String),
}

/// What the attaching child sends the other, and what comes back.
const BODY_LEN: usize = 300 * KIB;
const STREAM_LEN: usize = 700 * KIB;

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
            attaching: role == "attaching",
            rogue: role.strip_prefix("plain-").map(str::to_owned),
            peer: None,
        },
    );
    io.run();
    std::process::exit(0);
}

/// A child's end of its host's channel.
struct FromHost {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    /// Whether it attaches handles on the channel to the other child.
    attaching: bool,
    /// What it does on the channel to the other child, by hand, if it
    /// isn't ours there.
    rogue: Option<String>,
    peer: Option<Link<Channel>>,
}

impl Handler<Channel> for FromHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<ToChild>()? {
            ToChild::Connect(end) => {
                let channel = end.into_channel().ok_or(BadMessage::Rejected)?;
                let to_host = self.link.clone();
                if let Some(rogue) = self.rogue.take() {
                    thread::spawn(move || {
                        let code = match rogue.as_str() {
                            "handle" => sends_a_handle(&channel),
                            "map" => maps_to_write(&channel),
                            _ => SETUP,
                        };
                        let _ = to_host.send(0, &Msg::Text(format!("rogue {code}")));
                    });
                    return Ok(());
                }
                let (peer, endpoint) = endpoint::endpoint(channel, config(self.attaching));
                if self.attaching {
                    self.io.serve(endpoint, Asking::new(to_host));
                    ask(peer.clone());
                } else {
                    self.io.serve(
                        endpoint,
                        Answering {
                            link: peer.clone(),
                            to_host,
                        },
                    );
                }
                self.peer = Some(peer);
            }
            // The other child is to be left: its channel is closed.
            ToChild::Text(text) if text == "leave" => {
                if let Some(peer) = self.peer.take() {
                    peer.close();
                }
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

/// The child that may not attach handles, as one that isn't ours: a good
/// message with a handle attached. What it exits with once the other
/// child's end goes.
fn sends_a_handle(channel: &Channel) -> i32 {
    let Some((_mapping, handle)) = channel.create(64 * KIB, false) else {
        return SETUP;
    };
    let alone = Alone::new(channel);
    let with_handle = frame(&mut Encoder::new(), 0, &text("with a handle"), 1);
    if channel.write(&with_handle, &mut vec![handle]).is_err() {
        return SETUP;
    }
    alone.until_the_host_goes()
}

/// The child that may not attach handles, as one that isn't ours:
/// whether it can map to write a region the other child sends it (the
/// first that comes, any region at least as long as the least of them).
fn maps_to_write(channel: &Channel) -> i32 {
    let mut alone = Alone::new(channel);
    for _ in 0..100 {
        match alone.next(Some(MIN_REGION_LEN)) {
            (Event::Read, Some(true)) => return WRITABLE,
            (Event::Read, Some(false)) => return 0,
            (Event::PeerGone, _) => return OTHER,
            _ => {}
        }
    }
    SETUP
}

/// What the attaching child sends the other: a text, large bytes, and a
/// pipe's bytes, the last fed from a thread of its own.
fn ask(peer: Link<Channel>) {
    // The other child may be gone before all of it went (one that isn't
    // ours goes once it mapped the first region): the rest isn't sent.
    if peer.send(0, &Msg::Text("hello".into())).is_err()
        || peer.send(0, &Msg::Body(pattern(BODY_LEN, 1))).is_err()
    {
        return;
    }
    let (mut source, consumer) = data_pipe::create(128 * KIB);
    let Ok(pipe) = peer.open_pipe(consumer) else {
        return;
    };
    if peer.send(0, &Msg::Stream { pipe }).is_err() {
        return;
    }
    thread::spawn(move || {
        let stream = pattern(STREAM_LEN, 2);
        let mut at = 0;
        while at < stream.len() {
            let end = (at + 40 * KIB).min(stream.len());
            match source.try_write(stream.slice(at..end)) {
                Ok(()) => at = end,
                Err(TryWriteError::Full) => thread::yield_now(),
                Err(TryWriteError::Closed) => return,
            }
        }
    });
}

/// The attaching child's end of the channel to the other: tells its host
/// once each answer came as it should, and why the channel was over.
struct Asking {
    to_host: Link<Channel>,
    echoed: bool,
    body: bool,
    piped: bool,
    told: bool,
}

impl Asking {
    fn new(to_host: Link<Channel>) -> Self {
        Self {
            to_host,
            echoed: false,
            body: false,
            piped: false,
            told: false,
        }
    }
}

impl Handler<Channel> for Asking {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let piped = format!("pipe {STREAM_LEN} {}", sum(&pattern(STREAM_LEN, 2)));
        match message.decode::<Msg>()? {
            Msg::Text(text) if text == "echo hello" => self.echoed = true,
            Msg::Text(text) if text == piped => self.piped = true,
            Msg::Body(body) if body == pattern(BODY_LEN, 1) => self.body = true,
            other => {
                let _ = self.to_host.send(0, &Msg::Text(format!("wrong {other:?}")));
            }
        }
        if self.echoed && self.body && self.piped && !self.told {
            self.told = true;
            let _ = self.to_host.send(0, &text("talked"));
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        let _ = self.to_host.send(0, &Msg::Text(format!("peer {gone:?}")));
    }
}

/// The other child's end: answers what it is sent, there, and tells its
/// host why the channel was over.
struct Answering {
    link: Link<Channel>,
    to_host: Link<Channel>,
}

impl Handler<Channel> for Answering {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let answer = match message.decode::<Msg>()? {
            Msg::Text(text) => Msg::Text(format!("echo {text}")),
            // Back by a region the other child made for it to write.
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
    let (child, channel) =
        platform::spawn(&mut command("ends_between_children::child", role)).unwrap();
    Host::over(channel, child)
}

/// Each child given its end of a new channel between them, the first the
/// one that attaches handles there.
fn connect(attaching: &Host, plain: &Host) {
    let (to_attaching, to_plain) = attaching.link.channel_ends(&plain.link).unwrap();
    attaching
        .link
        .send(0, &ToChild::Connect(to_attaching))
        .unwrap();
    plain.link.send(0, &ToChild::Connect(to_plain)).unwrap();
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
fn two_children_talk_over_the_channel_their_host_gave_them() {
    let a = start("attaching");
    let b = start("plain");
    connect(&a, &b);
    assert_eq!(a.next(), (0, text("talked")));
    // The host's channels go on beside it.
    a.link.send(0, &ToChild::Text("one".into())).unwrap();
    b.link.send(0, &ToChild::Text("two".into())).unwrap();
    assert_eq!(a.next(), (0, text("echo one")));
    assert_eq!(b.next(), (0, text("echo two")));
    // One leaves the channel between them: the other hears it, once.
    a.link.send(0, &ToChild::Text("leave".into())).unwrap();
    assert_eq!(b.next(), (0, text("peer PeerClosed")));
    assert_eq!(a.next(), (0, text("peer Closed")));
    a.link.close();
    b.link.close();
    assert_eq!(exit_code(a), 0);
    assert_eq!(exit_code(b), 0);
}

#[test]
fn a_child_killed_is_heard_by_the_other_whose_host_channel_goes_on() {
    let mut a = start("attaching");
    let b = start("plain");
    connect(&a, &b);
    assert_eq!(a.next(), (0, text("talked")));
    a.child.kill().unwrap();
    assert_eq!(b.next(), (0, text("peer PeerClosed")));
    b.link.send(0, &ToChild::Text("still".into())).unwrap();
    assert_eq!(b.next(), (0, text("echo still")));
    b.link.close();
    assert_eq!(exit_code(b), 0);
    let _ = a.end();
}

#[test]
fn an_end_that_a_child_never_read_is_its_peer_gone() {
    // Sent to a child that reads nothing and is killed: whether the end
    // was still in the host's queue, in the kernel's, or the child's,
    // the other child hears its peer gone. Where a child's own end waits
    // for it at its host (macOS's rendezvous), one killed before it took
    // it has what was sent to it there till the host says the child is
    // gone, as a host does once it sees it exit.
    let mut deaf = start("deaf");
    let b = start("plain");
    connect(&deaf, &b);
    deaf.child.kill().unwrap();
    deaf.child.wait().unwrap();
    platform::child_gone(deaf.child.id());
    assert_eq!(b.next(), (0, text("peer PeerClosed")));
    b.link.close();
    assert_eq!(exit_code(b), 0);
    let _ = deaf.end();
}

#[test]
fn an_end_never_sent_is_its_peer_gone() {
    let a = start("plain");
    let b = start("plain");
    let (to_a, to_b) = a.link.channel_ends(&b.link).unwrap();
    b.link.send(0, &ToChild::Connect(to_b)).unwrap();
    drop(to_a);
    assert_eq!(b.next(), (0, text("peer PeerClosed")));
    // The child never sent an end has its host's channel as before (and
    // has taken its own end, which on macOS it can't once its host's is
    // gone).
    a.link.send(0, &ToChild::Text("still".into())).unwrap();
    assert_eq!(a.next(), (0, text("echo still")));
    a.link.close();
    b.link.close();
    assert_eq!(exit_code(a), 0);
    assert_eq!(exit_code(b), 0);
}

#[test]
fn a_handle_from_the_child_that_may_not_attach_closes_that_channel_alone() {
    let a = start("attaching");
    let b = start("plain-handle");
    connect(&a, &b);
    assert_eq!(a.next(), (0, text("peer BadMessage(HandlesNotAllowed)")));
    assert_eq!(b.next(), (0, text("rogue 21")));
    for (host, word) in [(&a, "a"), (&b, "b")] {
        host.link.send(0, &ToChild::Text(word.into())).unwrap();
        assert_eq!(host.next(), (0, text(&format!("echo {word}"))));
    }
    a.link.close();
    b.link.close();
    assert_eq!(exit_code(a), 0);
    assert_eq!(exit_code(b), 0);
}

#[test]
fn a_child_cant_map_to_write_what_the_other_sends_it() {
    let a = start("attaching");
    let b = start("plain-map");
    connect(&a, &b);
    assert_eq!(
        b.next(),
        (0, text("rogue 0")),
        "{WRITABLE}: mapped to write"
    );
    a.link.close();
    b.link.close();
    let _ = exit_code(a);
    assert_eq!(exit_code(b), 0);
}

#[test]
fn a_host_talks_to_its_child_over_a_second_channel_beside_the_first() {
    let host = start("plain");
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
    for (from, to) in [(&ours, &theirs), (&theirs, &ours), (&theirs, &ours)] {
        let body = pattern(BODY_LEN, 1);
        from.link.send(0, &Msg::Body(body.clone())).unwrap();
        assert_eq!(to.next(), Heard::Said(Msg::Body(body)));
    }
    assert!(ours.link.regions().0 > 0 && theirs.link.regions().0 > 0);
    theirs.link.close();
    assert_eq!(theirs.next(), Heard::Over(Gone::Closed));
    assert_eq!(ours.next(), Heard::Over(Gone::PeerClosed));
}

#[test]
fn a_child_gone_is_heard_on_the_second_channel_too() {
    let mut host = start("plain");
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
    let host = start("plain-handle");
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
