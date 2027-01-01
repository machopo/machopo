//! Two children talking over a direct channel: one their host made and
//! gave them, on which neither attaches a handle, with the regions one of
//! them writes and the other reads made by the host and given to each over
//! its own channel to it. The test is the host, and starts itself again as
//! the children (this file's `child`, told what to be by an environment
//! variable).
//!
//! Wherever a platform makes channels' ends; nothing here names one.

use std::thread;

use base::memory_dump::Kind;
use ipc::core::channel::{Gone, MAX_QUEUED_BYTES, Transport};
use ipc::core::frame::{BadMessage, Encoder};
use ipc::core::region::MIN_REGION_LEN;
use ipc::endpoint::{
    self, DirectConfig, DirectEnd, Event, Handler, IoLoop, LargeRegions, Limits, Link, LoopHandle,
    Platform, Received,
};
use ipc::platform::{self, Channel};
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

use super::process_channel::{
    Alone, Host, KIB, Msg, OTHER, ROLE, SETUP, SOON, WRITABLE, command, config, frame, mapped, text,
};

/// What a host says to a child here.
#[derive(Debug, Serialize, Deserialize)]
enum ToChild {
    /// Its end of the channel to the other child.
    Connect(DirectEnd<Channel>),
    Text(String),
}

/// What the two children say to each other.
#[derive(Debug, Serialize, Deserialize)]
enum Between {
    Text(String),
    Tile { number: u32, pixels: SharedBuffer },
}

const TILE: usize = 256 * KIB;
const PICTURE: usize = 4 << 20;

/// Few enough that the writer waits for the reader time and again.
const REGIONS: Limits = Limits {
    bytes: 3 * TILE,
    large: Some(LargeRegions {
        len: PICTURE,
        count: 2,
    }),
};

const DIRECT: DirectConfig = DirectConfig {
    destinations: 1,
    regions: REGIONS,
    queue_limit: MAX_QUEUED_BYTES,
};

/// How many the writer sends: every fifth is a picture's.
const SENT: u32 = 40;

fn len_of(number: u32) -> usize {
    if number.is_multiple_of(5) {
        PICTURE - number as usize
    } else {
        TILE - number as usize
    }
}

/// No two of what is sent alike anywhere.
fn byte(number: u32, at: usize) -> u8 {
    (at as u8)
        .wrapping_mul(31)
        .wrapping_add((at >> 8) as u8)
        .wrapping_add(number as u8)
}

fn is_whole(number: u32, pixels: &SharedBuffer) -> bool {
    let mut bytes = vec![0; pixels.len()];
    pixels.len() == len_of(number)
        && pixels.copy_to(0, &mut bytes)
        && bytes
            .iter()
            .enumerate()
            .all(|(at, got)| *got == byte(number, at))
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
    if role == "maps" {
        std::process::exit(maps_to_write(&channel));
    }
    let (io, handle) = IoLoop::new().unwrap();
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    handle.serve(
        endpoint,
        FromHost {
            link,
            io: handle.clone(),
            role,
            peer: None,
        },
    );
    io.run();
    std::process::exit(0);
}

/// Either child as one that isn't ours, on its host's channel:
/// whether it can map to write the first region the host gives it.
fn maps_to_write(channel: &Channel) -> i32 {
    let mut alone = Alone::new(channel);
    // The first message with handles is its end, kept: were it let go, the
    // other child would hear so and say the channel is over, and no region
    // would come if it heard before it had mapped one.
    let mut end = Vec::new();
    for _ in 0..100 {
        match alone.next_with_handles() {
            (Event::PeerGone, _) => return OTHER,
            (Event::Read, handles) if end.is_empty() => end = handles,
            (Event::Read, mut handles) => {
                if let Some(region) = handles.pop() {
                    let mapped = channel.map(region, MIN_REGION_LEN, true, Kind::Messages);
                    return if mapped.is_some() { WRITABLE } else { 0 };
                }
            }
            _ => {}
        }
    }
    SETUP
}

/// A child's end of its host's channel.
struct FromHost {
    link: Link<Channel>,
    io: LoopHandle<Channel>,
    role: String,
    peer: Option<Link<Channel>>,
}

impl Handler<Channel> for FromHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<ToChild>()? {
            ToChild::Connect(end) => {
                let to_host = self.link.clone();
                if self.role == "handle" {
                    let channel = end.into_channel().ok_or(BadMessage::Rejected)?;
                    thread::spawn(move || {
                        let code = sends_a_handle(&channel);
                        let _ = to_host.send(0, &Msg::Text(format!("rogue {code}")));
                    });
                    return Ok(());
                }
                let (peer, endpoint) = end.into_endpoint(DIRECT).ok_or(BadMessage::Rejected)?;
                self.io.serve(
                    endpoint,
                    FromPeer {
                        link: peer.clone(),
                        to_host: to_host.clone(),
                        got: 0,
                    },
                );
                if self.role == "writer" {
                    let peer = peer.clone();
                    thread::spawn(move || write(&peer, &to_host));
                }
                self.peer = Some(peer);
            }
            // The other child is to be left: its channel is closed.
            ToChild::Text(text) if text == "leave" => {
                if let Some(peer) = self.peer.take() {
                    peer.close();
                }
            }
            ToChild::Text(text) if text == "mapped" => {
                let _ = self.link.send(0, &Msg::Text(mapped()));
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

/// The writer's thread: each in a region it waits for, till all are sent,
/// or there are to be no more.
fn write(peer: &Link<Channel>, to_host: &Link<Channel>) {
    for number in 0..SENT {
        let Some(mut region) = peer.wait_region(len_of(number)) else {
            let _ = to_host.send(0, &text("no more regions"));
            return;
        };
        for (at, to) in region.bytes_mut().iter_mut().enumerate() {
            *to = byte(number, at);
        }
        let tile = Between::Tile {
            number,
            pixels: region.into(),
        };
        if peer.send(0, &tile).is_err() {
            return;
        }
    }
    // The reader's word that it had them all, once it did.
    let _ = peer.send(0, &Between::Text("all sent".into()));
}

/// Either child's end of the channel between them, the reader's keeping
/// count of what came: tells its host what it was told, and why the
/// channel was over.
struct FromPeer {
    link: Link<Channel>,
    to_host: Link<Channel>,
    got: u32,
}

impl Handler<Channel> for FromPeer {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.decode::<Between>()? {
            Between::Tile { number, pixels } => {
                if number != self.got || !is_whole(number, &pixels) {
                    let _ = self
                        .to_host
                        .send(0, &Msg::Text(format!("wrong {number} of {}", self.got)));
                }
                self.got += 1;
            }
            Between::Text(text) if text == "all sent" => {
                let _ = self
                    .link
                    .send(0, &Between::Text(format!("got {}", self.got)));
            }
            Between::Text(text) => {
                let _ = self.to_host.send(0, &Msg::Text(text));
            }
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        let _ = self.to_host.send(0, &Msg::Text(format!("peer {gone:?}")));
    }
}

/// A child that isn't ours on the channel between them: a good message
/// with a handle attached. What it is told once the other's end goes.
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

/// A child started as `role`, with the host's endpoint over a channel to
/// it.
fn start(role: &str) -> Host {
    let (child, channel) =
        platform::spawn(&mut command("direct_between_children::child", role)).unwrap();
    Host::over(channel, child)
}

/// Each child given its end of a new direct channel between them, with one
/// region made for it.
fn connect(writer: &Host, reader: &Host) {
    let ends = writer.link.direct_channel(&reader.link, REGIONS).unwrap();
    reader.link.send(0, &ToChild::Connect(ends.reader)).unwrap();
    writer.link.send(0, &ToChild::Connect(ends.writer)).unwrap();
    writer.link.grant_direct(ends.channel, TILE);
}

/// The child says it has its end of its host's channel before that is
/// closed: one that has only just started may not have taken it yet, and
/// where it takes it after it started (macOS) there is none to take once
/// the host's is closed. What else it had to say before that is let by.
fn leave_one(host: Host) {
    host.link.send(0, &ToChild::Text("still".into())).unwrap();
    while host.next() != (0, text("echo still")) {}
    host.link.close();
    assert_eq!(host.end(), (Gone::Closed, 0));
}

/// Each child still talks to its host, which then goes, and it exits as a
/// child whose host is gone does.
fn leave<const N: usize>(hosts: [Host; N]) {
    for host in &hosts {
        host.link.send(0, &ToChild::Text("still".into())).unwrap();
        assert_eq!(host.next(), (0, text("echo still")));
        host.link.close();
    }
    for host in hosts {
        assert_eq!(host.end(), (Gone::Closed, 0));
    }
}

#[test]
fn one_child_writes_what_the_other_reads_in_regions_their_host_made() {
    let (writer, reader) = (start("writer"), start("reader"));
    connect(&writer, &reader);
    assert_eq!(writer.next(), (0, text(&format!("got {SENT}"))));
    // Each has the regions between them mapped, and no other.
    for host in [&writer, &reader] {
        host.link.send(0, &ToChild::Text("mapped".into())).unwrap();
        let (_, Msg::Text(mapped)) = host.next() else {
            panic!("what it has mapped");
        };
        let direct = mapped
            .strip_prefix("messages 0, direct ")
            .and_then(|rest| rest.strip_suffix(", pipes 0"))
            .unwrap_or_else(|| panic!("{mapped}"));
        assert!(direct.parse::<usize>().unwrap() >= TILE, "{mapped}");
    }
    // One leaves the channel between them: the other hears it, and nothing
    // was wrong before that.
    writer.link.send(0, &ToChild::Text("leave".into())).unwrap();
    assert_eq!(reader.next(), (0, text("peer PeerClosed")));
    assert_eq!(writer.next(), (0, text("peer Closed")));
    leave([writer, reader]);
}

#[test]
fn a_child_cant_map_to_write_what_it_is_only_to_read() {
    // The one it is for can.
    let (writer, reader) = (start("maps"), start("reader"));
    connect(&writer, &reader);
    let (_, code) = writer.end();
    assert_eq!(code, WRITABLE);
    leave_one(reader);

    let (writer, reader) = (start("writer"), start("maps"));
    connect(&writer, &reader);
    let (_, code) = reader.end();
    assert_eq!(code, 0, "{WRITABLE}: mapped to write");
    leave_one(writer);
}

#[test]
fn a_handle_from_either_child_closes_the_channel_between_them_alone() {
    for writes in [true, false] {
        let (rogue, other) = if writes {
            let (rogue, other) = (start("handle"), start("reader"));
            connect(&rogue, &other);
            (rogue, other)
        } else {
            // One that only listens, as it would write till then.
            let (other, rogue) = (start("quiet"), start("handle"));
            connect(&other, &rogue);
            (rogue, other)
        };
        assert_eq!(
            other.next(),
            (0, text("peer BadMessage(HandlesNotAllowed)"))
        );
        assert_eq!(rogue.next(), (0, text("rogue 21")));
        leave([rogue, other]);
    }
}

#[test]
fn a_child_killed_is_heard_by_the_other_whose_host_channel_goes_on() {
    // The reader: the writer waits for no region of its after.
    let (writer, mut reader) = (start("writer"), start("deaf"));
    connect(&writer, &reader);
    reader.child.kill().unwrap();
    reader.child.wait().unwrap();
    platform::child_gone(reader.child.id());
    let mut heard = [writer.next(), writer.next()];
    heard.sort_by_key(|(_, said)| format!("{said:?}"));
    assert_eq!(
        heard,
        [(0, text("no more regions")), (0, text("peer PeerClosed"))]
    );
    let _ = reader.end();
    writer.link.close();
    assert_eq!(writer.end(), (Gone::Closed, 0));

    // And the writer.
    let (mut writer, reader) = (start("quiet"), start("reader"));
    connect(&writer, &reader);
    writer.child.kill().unwrap();
    writer.child.wait().unwrap();
    platform::child_gone(writer.child.id());
    assert_eq!(reader.next(), (0, text("peer PeerClosed")));
    let _ = writer.end();
    reader.link.close();
    assert_eq!(reader.end(), (Gone::Closed, 0));

    // One that never read its end of it: whether that was still in the
    // host's queue, in the kernel's, or the child's. Where a child's own end
    // waits for it at its host (macOS's rendezvous), one killed before it
    // took it has what was sent to it there till the host says the child is
    // gone, as a host does once it sees it exit.
    let (mut writer, reader) = (start("deaf"), start("reader"));
    connect(&writer, &reader);
    writer.child.kill().unwrap();
    writer.child.wait().unwrap();
    platform::child_gone(writer.child.id());
    assert_eq!(reader.next(), (0, text("peer PeerClosed")));
    let _ = writer.end();
    leave([reader]);
}

#[test]
fn an_end_never_sent_is_its_peer_gone() {
    let (writer, reader) = (start("writer"), start("reader"));
    let ends = writer.link.direct_channel(&reader.link, REGIONS).unwrap();
    reader.link.send(0, &ToChild::Connect(ends.reader)).unwrap();
    drop(ends.writer);
    assert_eq!(reader.next(), (0, text("peer PeerClosed")));
    // The child never sent an end has its host's channel as before.
    leave([writer, reader]);
}
