//! A channel's end in a message's value (`ipc::channel_end::ChannelEnd`):
//! the codec attaches its handles wherever the value nests it and writes
//! which of the message's handles they are; the value read back has the
//! end, which is made a channel of its own. Only the end that may attach
//! handles sends one, once: a host, the peer's end of another channel
//! between the two. Over the local platform, turned by hand.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use ipc::channel_end::{ChannelEnd, Crossing};
use ipc::codec::{self, EncodeError, NoRegions, Place, Resolve};
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::frame::BadMessage;
use ipc::core::region::HeapMemory;
use ipc::endpoint::{self, Config, Endpoint, Event, Handler, Link, Received, SendError};
use ipc::local::{self, Local};
use serde::{Deserialize, Serialize};

/// Large bytes: past what goes in a message, so they go by a region.
const LARGE: usize = 200 << 10;

fn pattern(len: usize, salt: u8) -> Bytes {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(29).wrapping_add(salt))
        .collect()
}

/// What a peer of the local platform hears next, if anything.
fn next(end: &Local) -> Option<Event> {
    end.poll(&mut Vec::new(), &mut Vec::new())
}

/// An end that attaches handles: keeps each end in the order it was
/// given, a handle each.
#[derive(Default)]
struct Attaching(Vec<Crossing>);

impl Place for Attaching {
    fn place(&mut self, _: &[u8]) -> Option<u32> {
        None
    }

    fn unplace(&mut self, _: u32) {}

    fn end(&mut self, end: Crossing) -> Option<(u32, u32)> {
        self.0.push(end);
        Some((self.0.len() as u32 - 1, 1))
    }
}

/// The other end: the message's handles, each taken once, one an end.
struct Arrived(Vec<Option<Crossing>>);

impl Resolve for Arrived {
    fn resolve(&mut self, number: u32, _: u32, _: &mut Vec<u8>) -> Result<(), BadMessage> {
        Err(BadMessage::UnknownRegion { number })
    }

    fn end(&mut self, first: u32, count: u32) -> Result<Crossing, BadMessage> {
        if count != 1 {
            return Err(BadMessage::Rejected);
        }
        self.0
            .get_mut(first as usize)
            .and_then(Option::take)
            .ok_or(BadMessage::UnknownHandle { index: first })
    }
}

/// Ends at the kinds of place a value has.
#[derive(Serialize, Deserialize)]
struct Carrying {
    name: String,
    end: ChannelEnd<Local>,
    maybe: Option<ChannelEnd<Local>>,
    list: Vec<ChannelEnd<Local>>,
    after: u32,
}

#[test]
fn an_end_goes_as_its_handles_wherever_it_is_nested_and_leaves_the_value() {
    let (one, one_peer) = local::pair(None);
    let (two, two_peer) = local::pair(None);
    let (three, three_peer) = local::pair(None);
    let value = Carrying {
        name: "ends".into(),
        end: ChannelEnd::new(one),
        maybe: Some(ChannelEnd::new(two)),
        list: vec![ChannelEnd::new(three)],
        after: 7,
    };
    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    codec::encode(&value, &mut attaching, &mut payload).unwrap();
    assert_eq!(attaching.0.len(), 3);
    assert!(payload.len() < 30, "{}", payload.len());
    // The value has none left: each went with the message.
    let Carrying {
        end, maybe, list, ..
    } = value;
    assert!(end.into_channel().is_none());
    assert!(maybe.unwrap().into_channel().is_none());
    assert!(list.into_iter().all(|end| end.into_channel().is_none()));

    let mut arrived = Arrived(attaching.0.into_iter().map(Some).collect());
    let back: Carrying = codec::decode(&payload, &mut arrived).unwrap();
    assert_eq!(back.name, "ends");
    assert_eq!(back.after, 7);
    assert!(arrived.0.iter().all(Option::is_none), "each taken once");
    // Each is the end it was: what it writes, its peer reads.
    let ends = [
        (back.end, &one_peer),
        (back.maybe.unwrap(), &two_peer),
        (back.list.into_iter().next().unwrap(), &three_peer),
    ];
    for (end, peer) in ends {
        let channel = end.into_channel().unwrap();
        ipc::core::channel::Transport::write(&channel, b"hi", &mut Vec::new()).unwrap();
        assert_eq!(next(peer), Some(Event::Read));
        drop(channel);
        assert_eq!(next(peer), Some(Event::PeerGone));
    }
}

#[test]
fn only_the_codec_sends_an_end_once_and_only_from_an_end_that_attaches() {
    let (end, peer) = local::pair(None);
    let end = ChannelEnd::<Local>::new(end);
    // Another serializer: refused, and the value keeps its end.
    assert!(serde_json::to_string(&end).is_err());
    assert!(postcard::to_allocvec(&end).is_err());
    assert!(serde_json::from_str::<ChannelEnd<Local>>("0").is_err());
    assert!(postcard::from_bytes::<ChannelEnd<Local>>(&[0, 1]).is_err());
    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    codec::encode(&end, &mut attaching, &mut payload).unwrap();
    // Once: the second time there is none to send.
    assert_eq!(
        codec::encode(&end, &mut Attaching::default(), &mut Vec::new()),
        Err(EncodeError)
    );
    assert_eq!(next(&peer), None, "the end is in the message, not gone");
    drop(attaching);
    assert_eq!(next(&peer), Some(Event::PeerGone), "with the message");

    // An end that attaches none: the value doesn't serialize, and the
    // end it had goes.
    let (end, peer) = local::pair(None);
    let end = ChannelEnd::<Local>::new(end);
    let mut payload = vec![9];
    assert_eq!(
        codec::encode(&end, &mut NoRegions, &mut payload),
        Err(EncodeError)
    );
    assert_eq!(payload, [9], "left as it was");
    assert_eq!(next(&peer), Some(Event::PeerGone));
    assert!(end.into_channel().is_none());
}

#[test]
fn handles_that_arent_the_messages_or_are_named_twice_are_a_bad_message() {
    let (end, _peer) = local::pair(None);
    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    codec::encode(&ChannelEnd::<Local>::new(end), &mut attaching, &mut payload).unwrap();
    let mut twice = payload.clone();
    twice.extend_from_slice(&payload);
    let mut arrived = Arrived(attaching.0.into_iter().map(Some).collect());
    assert_eq!(
        codec::decode::<(ChannelEnd<Local>, ChannelEnd<Local>)>(&twice, &mut arrived).err(),
        Some(BadMessage::UnknownHandle { index: 0 })
    );
    assert_eq!(
        codec::decode::<ChannelEnd<Local>>(&payload, &mut NoRegions).err(),
        Some(BadMessage::UnknownHandle { index: 0 })
    );
}

// Endpoints over the local platform, turned by hand.

fn config(attaches: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: attaches,
        peer_may_attach: !attaches,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: false,
        region_limit: 4 << 20,
        ring_limit: 4 << 20,
        ring_spare: 4 << 20,
        pulled_ring_limit: 4 << 20,
        pulled_ring_spare: 4 << 20,
        peer_region_limit: 4 << 20,
        large_regions: None,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    Connect(ChannelEnd<Local>),
    Text(String),
    Body(Bytes),
    Two(ChannelEnd<Local>, ChannelEnd<Local>),
}

/// Keeps what came: the texts and bodies, and the end, if one did.
#[derive(Default)]
struct Kept {
    texts: Vec<String>,
    bodies: Vec<Bytes>,
    end: Option<ChannelEnd<Local>>,
    two: Option<(ChannelEnd<Local>, ChannelEnd<Local>)>,
}

impl Handler<Local> for Kept {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        match message.decode()? {
            Msg::Connect(end) => self.end = Some(end),
            Msg::Text(text) => self.texts.push(text),
            Msg::Body(body) => self.bodies.push(body),
            Msg::Two(one, other) => self.two = Some((one, other)),
        }
        Ok(())
    }
}

struct End {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    kept: Kept,
    gone: Option<Gone>,
    woken: Arc<AtomicBool>,
}

impl End {
    fn new(platform: Local, config: Config) -> Self {
        let (link, endpoint) = endpoint::endpoint(platform, config);
        let woken = Arc::new(AtomicBool::new(false));
        let flag = woken.clone();
        link.on_wake(Arc::new(move || flag.store(true, Ordering::SeqCst)));
        Self {
            link,
            endpoint,
            kept: Kept::default(),
            gone: None,
            woken,
        }
    }

    /// Turns until there is nothing to do.
    fn settle(&mut self) {
        loop {
            let mut bytes = Vec::new();
            let mut handles = Vec::new();
            let event = if self.woken.swap(false, Ordering::SeqCst) {
                Event::Woken
            } else if let Some(event) = self.link.platform().poll(&mut bytes, &mut handles) {
                event
            } else {
                return;
            };
            if self.gone.is_some() {
                return;
            }
            self.gone = self
                .endpoint
                .turn(event, &bytes, &mut handles, &mut self.kept);
        }
    }

    /// The end that came, as an endpoint.
    fn connected(&mut self) -> End {
        let end = self.kept.end.take().expect("an end came");
        End::new(end.into_channel().expect("an end to be"), config(false))
    }

    /// Another channel to this one's peer: this end's of it, and the peer's.
    fn another(&self) -> (End, ChannelEnd<Local>) {
        let (ours, theirs) = self.link.channel_to_peer().unwrap();
        (End::new(ours, config(true)), theirs)
    }
}

fn settle_all(ends: &mut [&mut End]) {
    for _ in 0..8 {
        for end in ends.iter_mut() {
            end.settle();
        }
    }
}

/// A host's end of a channel to a child, and the child's.
fn host_and_child() -> (End, End) {
    let (host, child) = local::pair(None);
    (End::new(host, config(true)), End::new(child, config(false)))
}

#[test]
fn only_a_host_makes_another_channel_and_a_child_sends_no_end() {
    let (mut host, mut child) = host_and_child();
    assert!(child.link.channel_to_peer().is_none());
    // An end a child was given doesn't go on from it: refused, and gone,
    // which its other end hears.
    let (mut ours, theirs) = host.another();
    host.link.send(0, &Msg::Connect(theirs)).unwrap();
    settle_all(&mut [&mut host, &mut child]);
    let given = child.kept.end.take().unwrap();
    assert_eq!(
        child.link.send(0, &Msg::Connect(given)),
        Err(SendError::Refused)
    );
    ours.settle();
    assert_eq!(ours.gone, Some(Gone::PeerClosed));
    settle_all(&mut [&mut host, &mut child]);
    assert_eq!((host.gone, child.gone), (None, None));
    assert!(host.kept.end.is_none());
}

#[test]
fn a_host_has_another_channel_to_its_own_child_apart_from_the_first() {
    let (mut to_a, mut a) = host_and_child();
    let (mut ours, theirs) = to_a.another();
    to_a.link.send(0, &Msg::Connect(theirs)).unwrap();
    // Said before the child has its end: there once it does.
    ours.link.send(0, &Msg::Text("early".into())).unwrap();
    settle_all(&mut [&mut to_a, &mut a]);
    let mut theirs = a.connected();

    // Both ways, by regions the host makes, as on the first.
    ours.link.send(0, &Msg::Body(pattern(LARGE, 1))).unwrap();
    settle_all(&mut [&mut ours, &mut theirs]);
    theirs.link.send(0, &Msg::Body(pattern(LARGE, 2))).unwrap();
    settle_all(&mut [&mut ours, &mut theirs]);
    assert_eq!(theirs.kept.texts, ["early"]);
    assert_eq!(theirs.kept.bodies, [pattern(LARGE, 1)]);
    assert_eq!(ours.kept.bodies, [pattern(LARGE, 2)]);
    assert!(ours.link.platform().created() > 0);
    assert_eq!(theirs.link.platform().created(), 0);
    // Nothing of it came over the first, which goes on without it.
    drop(ours);
    theirs.settle();
    assert_eq!(theirs.gone, Some(Gone::PeerClosed));
    to_a.link.send(0, &Msg::Text("still".into())).unwrap();
    settle_all(&mut [&mut to_a, &mut a]);
    assert_eq!(a.kept.texts, ["still"]);
    assert!(a.kept.bodies.is_empty() && to_a.kept.bodies.is_empty());
    assert_eq!((to_a.gone, a.gone), (None, None));

    // And the other way round: the first over, the other goes on.
    let (mut ours, theirs) = to_a.another();
    to_a.link.send(0, &Msg::Connect(theirs)).unwrap();
    settle_all(&mut [&mut to_a, &mut a]);
    let mut theirs = a.connected();
    drop(to_a);
    a.settle();
    assert_eq!(a.gone, Some(Gone::PeerClosed));
    theirs.link.send(0, &Msg::Text("on".into())).unwrap();
    settle_all(&mut [&mut ours, &mut theirs]);
    assert_eq!(ours.kept.texts, ["on"]);

    // A child makes none.
    assert!(theirs.link.channel_to_peer().is_none());
}

#[test]
fn handles_that_arent_an_end_where_an_end_is_are_a_bad_message() {
    // A host that isn't ours: the message says its end is its handle,
    // which is a region; or is two handles.
    let payload = {
        let (end, _peer) = local::pair(None);
        let mut payload = Vec::new();
        codec::encode(
            &Msg::Connect(ChannelEnd::new(end)),
            &mut Attaching::default(),
            &mut payload,
        )
        .unwrap();
        payload
    };
    let region = || local::Handle::Region(Arc::new(HeapMemory::new(64 << 10)));
    let two = {
        let (one, _) = local::pair(None);
        let (other, _) = local::pair(None);
        vec![local::Handle::End(one), local::Handle::End(other)]
    };
    let two_payload = {
        // `Connect` with the end at handle 0, two handles long.
        let mut payload = payload.clone();
        let last = payload.len() - 1;
        payload[last] = 2;
        payload
    };
    for (payload, handles) in [(payload, vec![region()]), (two_payload, two)] {
        let (sender, mut child) = raw_host();
        sender.send(0, &payload, handles).unwrap();
        child.settle();
        assert_eq!(child.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
        assert!(child.kept.end.is_none());
    }
}

#[test]
fn an_end_still_in_its_hosts_queue_goes_with_the_channel() {
    // A child with little room that reads nothing: the end waits in the
    // host's queue behind a long text, and the child goes.
    let (to_child, child) = local::pair(Some(64));
    let mut to_child = End::new(to_child, config(true));
    let (mut ours, theirs) = to_child.another();
    to_child
        .link
        .send(0, &Msg::Text("x".repeat(4 << 10)))
        .unwrap();
    to_child.link.send(0, &Msg::Connect(theirs)).unwrap();
    settle_all(&mut [&mut to_child, &mut ours]);
    assert_eq!(ours.gone, None, "its peer's end is on its way");
    drop(child);
    to_child.settle();
    assert_eq!(to_child.gone, Some(Gone::PeerClosed));
    ours.settle();
    assert_eq!(ours.gone, Some(Gone::PeerClosed));
}

#[test]
fn two_ends_in_a_message_are_each_its_own_handles() {
    let (mut host, mut child) = host_and_child();
    let (first, second) = (host.another(), host.another());
    host.link.send(0, &Msg::Two(first.1, second.1)).unwrap();
    settle_all(&mut [&mut host, &mut child]);
    assert_eq!(child.gone, None);
    let (one, other) = child.kept.two.take().unwrap();
    for (mut ours, theirs, said) in [(first.0, one, "one"), (second.0, other, "other")] {
        let mut theirs = End::new(theirs.into_channel().unwrap(), config(false));
        ours.link.send(0, &Msg::Text(said.into())).unwrap();
        settle_all(&mut [&mut ours, &mut theirs]);
        assert_eq!(theirs.kept.texts, [said]);
    }
}

/// A child's end of its host's channel, as a raw sender is the host's.
fn raw_host() -> (channel::Sender<Local>, End) {
    let (child_end, host_end) = local::pair(None);
    let (sender, _) = channel::channel(
        host_end,
        channel::Config {
            destinations: 1,
            may_attach: true,
            peer_may_attach: false,
            queue_limit: MAX_QUEUED_BYTES,
        },
    );
    (sender, End::new(child_end, config(false)))
}

#[test]
fn a_handle_two_ends_name_is_one_ends_and_the_other_is_a_bad_message() {
    // A host that isn't ours: `Two` whose second end says it is the
    // first's handle too.
    let (sender, mut child) = raw_host();
    let mut payload = Vec::new();
    codec::encode(
        &Msg::Two(
            ChannelEnd::new(local::pair(None).0),
            ChannelEnd::new(local::pair(None).0),
        ),
        &mut Attaching::default(),
        &mut payload,
    )
    .unwrap();
    // The variant, then each end's first handle and how many.
    assert_eq!(payload, [3, 0, 1, 1, 1]);
    payload[3] = 0;
    let (one, one_peer) = local::pair(None);
    sender
        .send(0, &payload, vec![local::Handle::End(one)])
        .unwrap();
    child.settle();
    assert_eq!(
        child.gone,
        Some(Gone::BadMessage(BadMessage::UnknownHandle { index: 0 }))
    );
    assert!(child.kept.two.is_none());
    assert_eq!(next(&one_peer), Some(Event::PeerGone), "the end went");
}

/// A value that says it is a channel's end, and takes none.
struct Impostor;

impl<'de> Deserialize<'de> for Impostor {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = Impostor;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("anything")
            }

            fn visit_u32<E: serde::de::Error>(self, _: u32) -> Result<Impostor, E> {
                Ok(Impostor)
            }
        }

        deserializer.deserialize_newtype_struct("$ipc::channel_end::ChannelEnd", Visitor)
    }
}

#[test]
fn an_end_a_value_read_by_its_name_didnt_take_goes() {
    let (end, peer) = local::pair(None);
    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    codec::encode(&ChannelEnd::<Local>::new(end), &mut attaching, &mut payload).unwrap();
    let mut arrived = Arrived(attaching.0.into_iter().map(Some).collect());
    assert!(codec::decode::<Impostor>(&payload, &mut arrived).is_ok());
    // Not left for the next value: gone, which its peer hears.
    assert_eq!(next(&peer), Some(Event::PeerGone));
}
