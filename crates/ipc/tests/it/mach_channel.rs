//! What only macOS's channel has, between real processes (what every
//! platform's has is in `process_channel.rs`): the kernel's
//! notifications, which a child can forge the ids of; bodies out of
//! line, which a child can make longer than any message; the audit
//! token, by which a message from another process is nothing; and a
//! channel's end that crosses in a message, a port and a right to
//! another.

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use ipc::core::channel::{Gone, Transport};
use ipc::core::frame::Encoder;
use ipc::endpoint::{Event, Platform};
use ipc::platform::macos::channel::{Channel, MESSAGE_ID};
use ipc::platform::macos::message::{self, Buffer};
use ipc::platform::macos::port::{ReceiveRight, Right, SendRight};
use ipc::platform::macos::rendezvous::{self, Server};

use super::process_channel::{
    Alone, Host, KIB, OTHER, PEER_CLOSED, ROLE, SETUP, SOON, command, frame, text,
};

/// The rights of the child's end, for a child that sends Mach messages
/// by hand.
fn raw_rights() -> Option<(ReceiveRight, SendRight)> {
    let host = std::os::unix::process::parent_id();
    let mut rights = rendezvous::fetch(host, SOON).ok()?.into_iter();
    match (rights.next(), rights.next()) {
        (Some(Right::Receive(mine)), Some(Right::Send(to_host))) => Some((mine, to_host)),
        _ => None,
    }
}

/// The child's side: is what `ROLE` says and exits with what came of it.
/// Without `ROLE` (the test run itself) it does nothing.
#[test]
fn child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let outcome = raw_rights().map_or(SETUP, |(mine, to_host)| {
        // Asked for before anything is sent: what is sent may have the host
        // go at once, and gone before it is asked for, it is never told (a
        // port that came in a message counts no right made to it before).
        assert!(mine.tell_when_no_senders(1));
        let mut buffer = Buffer::with_out_of_line(64 * KIB, 256 << 20);
        let mut send = |id: i32, body: &[u8]| {
            message::try_send(&mut buffer, &to_host, id, body, &mut Vec::new()).is_ok()
        };
        match role.as_str() {
            // Messages with the ids of the kernel's notifications, and
            // one of no id the channel knows, each with a body that
            // would be a good message were its id the core's; then a
            // good message.
            "forged" => {
                let forged = frame(&mut Encoder::new(), 0, &text("forged"), 0);
                for id in [0o110, 0o106, 0o102, 0o107, 12345] {
                    assert!(send(id, &forged));
                }
                let good = frame(&mut Encoder::new(), 1, &text("still here"), 0);
                assert!(send(MESSAGE_ID, &good));
            }
            // More out of line than any message of the core's is long.
            "huge" => assert!(send(MESSAGE_ID, &vec![0u8; (128 << 20) + 64 * KIB])),
            // What would be the next good message, to the port of an end
            // whose peer is another process.
            "another" => {
                let mut encoder = Encoder::new();
                let _ = frame(&mut encoder, 1, &text("first"), 0);
                assert!(send(
                    MESSAGE_ID,
                    &frame(&mut encoder, 1, &text("from another"), 0)
                ));
            }
            _ => return SETUP,
        }
        wait_for_the_host_to_go(&mine)
    });
    std::process::exit(outcome);
}

/// Waits for the host's end to go: the kernel says so on this port (the
/// last right to it is let go), as it was asked to. What the host says
/// meanwhile is let go.
fn wait_for_the_host_to_go(mine: &ReceiveRight) -> i32 {
    let mut buffer = Buffer::with_out_of_line(64 * KIB, 256 << 20);
    loop {
        match message::receive(&mut buffer, mine.name(), Some(SOON)) {
            Ok(told) if told.sender.pid() == 0 && told.id == 0o106 => return PEER_CLOSED,
            Ok(_) => {}
            Err(_) => return OTHER,
        }
    }
}

/// Starts the child `role` of `entry`, with a channel to it made by
/// hand: `known_as` is the pid the host takes the child to have (its
/// own, unless the test says).
fn start(entry: &str, role: &str, known_as: Option<u32>) -> Host {
    let child = command(entry, role).spawn().unwrap();
    let (channel, rights) = Channel::pair(known_as.unwrap_or(child.id())).unwrap();
    Server::global().unwrap().register(child.id(), rights);
    Host::over(channel, child)
}

#[test]
fn a_notification_the_kernel_didnt_send_is_nothing() {
    let host = start("mach_channel::child", "forged", None);
    assert_eq!(host.next(), (1, text("still here")));
    // The channel is as it was: a pause, and nothing ended it.
    assert_eq!(
        host.got.recv_timeout(Duration::from_millis(300)),
        Err(RecvTimeoutError::Timeout)
    );
    assert!(!host.io.is_finished());
    host.link.close();
    assert_eq!(host.end(), (Gone::Closed, PEER_CLOSED));
}

#[test]
fn more_out_of_line_than_a_message_is_long_is_no_message() {
    let host = start("mach_channel::child", "huge", None);
    assert_eq!(host.end(), (Gone::PeerClosed, PEER_CLOSED));
}

#[test]
fn messages_from_a_process_that_isnt_the_peer_are_nothing() {
    // The host takes its peer to be another process (launchd): what the
    // child sends comes from the wrong one.
    let mut host = start("process_channel::child", "echo", Some(1));
    host.link.send(0, &text("hello")).unwrap();
    assert_eq!(
        host.got.recv_timeout(Duration::from_millis(700)),
        Err(RecvTimeoutError::Timeout)
    );
    assert!(!host.io.is_finished(), "nor do they end the channel");
    host.child.kill().unwrap();
    let (gone, _) = host.end();
    assert_eq!(gone, Gone::PeerClosed);
}

#[test]
fn an_end_that_crosses_is_a_port_and_a_right_to_another() {
    let (channel, _rights) = Channel::pair(std::process::id()).unwrap();
    let (one, other) = channel.direct_ends().unwrap();
    // Each goes as its port, then the right to the other's.
    let one = channel.send_end(one).unwrap();
    let other = channel.send_end(other).unwrap();
    for rights in [&one, &other] {
        assert!(
            matches!(&rights[..], [Right::Receive(_), Right::Send(_)]),
            "{rights:?}"
        );
    }
    // What isn't a port and then a right, alone, is none.
    let port = || Right::Receive(ReceiveRight::new().unwrap());
    let right = || Right::Send(ReceiveRight::new().unwrap().make_send().unwrap());
    for handles in [
        vec![],
        vec![port()],
        vec![right()],
        vec![right(), port()],
        vec![port(), port()],
        vec![right(), right()],
        vec![port(), right(), right()],
    ] {
        assert!(channel.end(handles).is_none());
    }
    // What is, is the end it was: what one writes, the other reads, and
    // one let go is heard by the other.
    let one = Channel::channel(channel.end(one).unwrap());
    let other = Channel::channel(channel.end(other).unwrap());
    let mut reading = Alone::new(&other);
    assert_eq!(one.write(b"hi", &mut Vec::new()), Ok(2));
    assert_eq!(reading.next(None), (Event::Read, None));
    drop(one);
    assert_eq!(reading.next(None), (Event::PeerGone, None));
}

#[test]
fn an_end_from_a_message_takes_whoever_sends_first_for_its_peer() {
    let (channel, _rights) = Channel::pair(std::process::id()).unwrap();
    let (one, other) = channel.direct_ends().unwrap();
    let mut rights = channel.send_end(one).unwrap().into_iter();
    let (Some(Right::Receive(one)), Some(Right::Send(to_other)), None) =
        (rights.next(), rights.next(), rights.next())
    else {
        panic!("an end's two rights");
    };
    let child = command("mach_channel::child", "another").spawn().unwrap();
    let host = Host::over(Channel::channel(other), child);
    // This process sends first: it is the peer from now on.
    let mut buffer = Buffer::for_body(64 * KIB);
    let first = frame(&mut Encoder::new(), 1, &text("first"), 0);
    assert!(message::try_send(&mut buffer, &to_other, MESSAGE_ID, &first, &mut Vec::new()).is_ok());
    assert_eq!(host.next(), (1, text("first")));
    // Another process given the same right sends what would be the next
    // good message: it is nothing, and ends nothing.
    Server::global().unwrap().register(
        host.child.id(),
        vec![Right::Receive(one), Right::Send(to_other)],
    );
    assert_eq!(
        host.got.recv_timeout(Duration::from_millis(700)),
        Err(RecvTimeoutError::Timeout)
    );
    assert!(!host.io.is_finished());
    host.link.close();
    assert_eq!(host.end(), (Gone::Closed, PEER_CLOSED));
}
