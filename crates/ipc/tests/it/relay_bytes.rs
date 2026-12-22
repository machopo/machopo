//! `ipc::relay_bytes` across two channels of the host's, as a message
//! one child sends another goes: the sender's bytes go in a region of
//! its when there is one, else stay with it for the host to pull; the
//! host hands them on in a region of its own when there is one free,
//! else to the channel's pender, which has them sent later in a pipe of
//! their own while the message names them by number; and a peer that
//! sends what ours wouldn't of these closes the channel.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::frame::BadMessage;
use ipc::core::region::MIN_REGION_LEN;
use ipc::data_pipe::{Consumer, Read};
use ipc::endpoint::{self, Config, Endpoint, Event, Handler, Link, Received, SendError};
use ipc::getter::Getter;
use ipc::local::{self, Local};
use ipc::relay_bytes::{Pended, Pender, RelayBytes};
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

const KIB: usize = 1 << 10;

/// A message's bytes, as one child posts them to another.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Post {
    name: u32,
    data: RelayBytes,
}

/// Bytes that were to come, as the host sends them later: at
/// destination 1.
#[derive(Serialize, Deserialize)]
struct Content {
    id: u64,
    pipe: Consumer,
}

/// Bytes a child sends for the host to pull that aren't handed on, as an
/// upload's body is.
#[derive(Serialize, Deserialize)]
struct Upload {
    body: Getter,
}

/// The posts and contents that came; or, `tile`, posts read as tiles,
/// and let go; or, `upload`, uploads.
#[derive(Default)]
struct Posts {
    got: Vec<Post>,
    contents: Vec<Content>,
    tile: bool,
    upload: bool,
    uploads: Vec<Upload>,
}

impl Handler<Local> for Posts {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        if message.destination() == 1 {
            self.contents.push(message.decode()?);
            return Ok(());
        }
        if self.tile {
            let Tile { .. } = message.decode()?;
            return Ok(());
        }
        if self.upload {
            self.uploads.push(message.decode()?);
            return Ok(());
        }
        self.got.push(message.decode()?);
        Ok(())
    }
}

/// Something a pipe keeps, which says when it goes.
struct Flag(Arc<AtomicBool>);

impl Drop for Flag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn config(host: bool, region_limit: usize) -> Config {
    Config {
        destinations: 2,
        may_attach: host,
        peer_may_attach: !host,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: !host,
        region_limit,
        ring_limit: 4 << 20,
        ring_spare: 1 << 20,
        pulled_ring_limit: 4 << 20,
        pulled_ring_spare: 1 << 20,
        peer_region_limit: 4 << 20,
        large_regions: None,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

struct End {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    posts: Posts,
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
            posts: Posts::default(),
            gone: None,
            woken,
        }
    }

    fn turn(&mut self) -> bool {
        let mut bytes = Vec::new();
        let mut handles = Vec::new();
        let event = match self.woken.swap(false, Ordering::SeqCst) {
            true => Event::Woken,
            false => match self.link.platform().poll(&mut bytes, &mut handles) {
                Some(event) => event,
                None => return false,
            },
        };
        if self.gone.is_some() {
            return false;
        }
        self.gone = self
            .endpoint
            .turn(event, &bytes, &mut handles, &mut self.posts);
        true
    }

    fn post(&mut self) -> Post {
        self.posts.got.pop().expect("a post")
    }
}

/// What a pender was given and told.
#[derive(Default)]
struct Pends {
    next: u64,
    kept: Vec<(u64, Pended)>,
    sent: Vec<u64>,
    /// Hands back what it is given.
    refuse: bool,
}

#[derive(Default)]
struct Keeper(Mutex<Pends>);

impl Keeper {
    fn pends(&self) -> std::sync::MutexGuard<'_, Pends> {
        self.0.lock().unwrap()
    }

    /// What was kept under `id`, taken.
    fn take(&self, id: u64) -> Pended {
        let mut pends = self.pends();
        let i = pends.kept.iter().position(|(kept, _)| *kept == id).unwrap();
        pends.kept.swap_remove(i).1
    }
}

impl Pender for Keeper {
    fn pend(&self, bytes: Pended) -> Result<u64, Pended> {
        let mut pends = self.pends();
        if pends.refuse {
            return Err(bytes);
        }
        let id = pends.next;
        pends.next += 1;
        pends.kept.push((id, bytes));
        Ok(id)
    }

    fn unpend(&self, id: u64) -> Option<Pended> {
        let mut pends = self.pends();
        let i = pends.kept.iter().position(|(kept, _)| *kept == id)?;
        Some(pends.kept.swap_remove(i).1)
    }

    fn sent(&self, ids: &[u64]) {
        self.pends().sent.extend_from_slice(ids);
    }
}

/// The sender and the receiver, children of one host, and the host's
/// end to each; `region_limit` is the host's to the receiver.
struct World {
    sender: End,
    to_sender: End,
    to_receiver: End,
    receiver: End,
}

impl World {
    fn new(region_limit: usize) -> Self {
        let (to_sender, sender) = local::pair(None);
        let (to_receiver, receiver) = local::pair(None);
        Self {
            sender: End::new(sender, config(false, 4 << 20)),
            to_sender: End::new(to_sender, config(true, 4 << 20)),
            to_receiver: End::new(to_receiver, config(true, region_limit)),
            receiver: End::new(receiver, config(false, 4 << 20)),
        }
    }

    /// With a pender at the host's end to the receiver, which hands back
    /// what it is given when `refuse`.
    fn pending(region_limit: usize, refuse: bool) -> (Self, Arc<Keeper>) {
        let world = Self::new(region_limit);
        let keeper = Arc::new(Keeper::default());
        keeper.pends().refuse = refuse;
        assert!(world.to_receiver.link.set_pender(keeper.clone()));
        // Once.
        assert!(
            !world
                .to_receiver
                .link
                .set_pender(Arc::new(Keeper::default()))
        );
        (world, keeper)
    }

    fn settle(&mut self) {
        let mut turns = 0;
        loop {
            let ends = [
                &mut self.sender,
                &mut self.to_sender,
                &mut self.to_receiver,
                &mut self.receiver,
            ];
            if !ends.into_iter().fold(false, |any, end| end.turn() | any) {
                break;
            }
            turns += 1;
            assert!(turns < 100_000, "the ends never settle");
        }
    }

    /// The sender posts `len` bytes: the post as the host has it.
    fn post(&mut self, name: u32, len: usize) -> Post {
        let post = Post {
            name,
            data: pattern(len, name as u8).into(),
        };
        self.sender.link.send(0, &post).unwrap();
        self.settle();
        self.to_sender.post()
    }

    /// The host hands `post` on: the post as the receiver has it.
    fn hand_on(&mut self, post: &Post) -> Post {
        self.to_receiver.link.send(0, post).unwrap();
        self.settle();
        self.receiver.post()
    }

    /// Reads `reader` to its end, turning every end as it goes.
    fn read_all(&mut self, reader: &mut Consumer) -> Vec<u8> {
        let mut got = Vec::new();
        let mut turns = 0;
        loop {
            self.settle();
            match reader.read(usize::MAX) {
                Read::Data(bytes) => got.extend_from_slice(&bytes),
                Read::Empty => {}
                Read::Done => return got,
            }
            turns += 1;
            assert!(turns < 10_000, "stuck with {} bytes", got.len());
        }
    }

    fn gone(&self) -> [Option<Gone>; 4] {
        [
            self.sender.gone,
            self.to_sender.gone,
            self.to_receiver.gone,
            self.receiver.gone,
        ]
    }
}

fn pattern(len: usize, salt: u8) -> Bytes {
    (0..len)
        .map(|i| (((i as u32).wrapping_mul(0x9E37_79B1) >> 24) as u8).wrapping_add(salt))
        .collect()
}

fn read(buffer: &SharedBuffer) -> Vec<u8> {
    let mut bytes = vec![0; buffer.len()];
    assert!(buffer.copy_to(0, &mut bytes));
    bytes
}

#[test]
fn bytes_a_child_has_no_region_for_stay_with_it_and_the_next_go_in_the_region_it_asked_for() {
    let mut world = World::new(4 << 20);
    let first = world.post(1, 100 * KIB);
    assert_eq!(first.name, 1);
    assert!(first.data.is_pulled());
    assert_eq!(first.data.len(), 100 * KIB as u64);
    assert!(first.data.buffer().is_none());
    assert_eq!(first.data.pending(), None);
    assert_eq!(world.sender.link.getters(), 1);
    // It asked for a region, which the host granted: the next goes in it.
    assert_eq!(world.sender.link.regions(), (128 * KIB, 128 * KIB));
    let second = world.post(2, 100 * KIB);
    assert!(!second.data.is_pulled());
    assert_eq!(read(second.data.buffer().unwrap()), pattern(100 * KIB, 2));
    assert_eq!(world.sender.link.regions(), (128 * KIB, 0));
    // Shorter than a region is: in the message.
    let short = world.post(3, MIN_REGION_LEN - 1);
    assert_eq!(
        read(short.data.buffer().unwrap()),
        pattern(MIN_REGION_LEN - 1, 3)
    );
    assert_eq!(world.sender.link.getters(), 1);
    // Let go at the host, they are the sender's no more.
    drop((first, second));
    world.settle();
    assert_eq!(world.sender.link.getters(), 0);
    assert_eq!(world.sender.link.regions(), (128 * KIB, 128 * KIB));
    assert_eq!(world.gone(), [None; 4]);
}

#[test]
fn bytes_of_its_own_the_host_has_no_region_free_for_go_in_the_message() {
    // The host gives no getters: what it can't place it writes.
    let mut world = World::new(0);
    let own = Post {
        name: 1,
        data: pattern(100 * KIB, 1).into(),
    };
    world.to_receiver.link.send(0, &own).unwrap();
    world.settle();
    let got = world.receiver.post();
    assert!(!got.data.is_pulled());
    assert_eq!(read(got.data.buffer().unwrap()), pattern(100 * KIB, 1));
    assert_eq!(world.to_receiver.link.getters(), 0);
    assert_eq!(world.gone(), [None; 4]);
}

#[test]
fn a_peers_bytes_the_host_has_no_region_free_for_are_pended_and_come_in_a_pipe_of_their_own() {
    let (mut world, keeper) = World::pending(0, false);
    // The sender's, to pull.
    let pulled = world.post(1, 300 * KIB);
    assert!(pulled.data.is_pulled());
    let handed = world.hand_on(&pulled);
    assert_eq!(handed.name, 1);
    assert_eq!(handed.data.pending(), Some(0));
    assert_eq!(handed.data.len(), 300 * KIB as u64);
    assert!(handed.data.buffer().is_none());
    assert!(!handed.data.is_pulled());
    // Told once the message went.
    assert_eq!(keeper.pends().sent, [0]);
    let pended = keeper.take(0);
    assert_eq!(pended.len(), 300 * KIB as u64);
    assert_eq!(pended.from(), world.to_sender.link.unique());
    assert!(pended.is_pulled());
    drop(pulled);
    // Still the sender's: the pender keeps them.
    world.settle();
    assert_eq!(world.sender.link.getters(), 1);
    let mut reader = pended.open().unwrap();
    assert_eq!(reader.expected_len(), Some(300 * KIB as u64));
    assert!(world.read_all(&mut reader) == pattern(300 * KIB, 1)[..]);
    drop(reader);
    world.settle();
    // Kept till the pended bytes go: they may be opened again.
    assert_eq!(world.sender.link.getters(), 1);
    drop(pended);
    world.settle();
    assert_eq!(world.sender.link.getters(), 0);
    // In a region of the sender's, which is the sender's again only once
    // its pipe was read to its end.
    let held = world.post(2, 100 * KIB);
    assert!(held.data.buffer().is_some());
    let handed = world.hand_on(&held);
    assert_eq!(handed.data.pending(), Some(1));
    assert_eq!(keeper.pends().sent, [0, 1]);
    let pended = keeper.take(1);
    assert_eq!(pended.from(), world.to_sender.link.unique());
    assert!(!pended.is_pulled());
    drop(held);
    world.settle();
    // The region it asked for, for the first.
    assert_eq!(world.sender.link.regions(), (512 * KIB, 0));
    // Each pipe has all of them, and holds the region for as long as it
    // reads it: the pended bytes needn't.
    let mut first = pended.open().unwrap();
    let mut reader = pended.open().unwrap();
    drop(pended);
    assert!(world.read_all(&mut first) == pattern(100 * KIB, 2)[..]);
    world.settle();
    assert_eq!(world.sender.link.regions(), (512 * KIB, 0));
    // No more at once than a pull's ring is.
    assert_eq!(reader.capacity(), 100 * KIB);
    let mut got = Vec::new();
    while let Read::Data(part) = reader.read(30 * KIB) {
        got.extend_from_slice(&part);
    }
    assert!(got == pattern(100 * KIB, 2)[..]);
    world.settle();
    assert_eq!(world.sender.link.regions(), (512 * KIB, 512 * KIB));
    assert_eq!(world.gone(), [None; 4]);
}

#[test]
fn pended_bytes_cross_in_a_pipe_whatever_they_were_in_and_what_it_keeps_goes_once_they_did() {
    let (mut world, keeper) = World::pending(0, false);
    let pulled = world.post(1, 1300 * KIB);
    // A region the sender asked for, a class longer than the next.
    let held = world.post(2, 700 * KIB);
    assert!(held.data.buffer().is_some());
    for (id, post, len) in [(0, &pulled, 1300 * KIB), (1, &held, 700 * KIB)] {
        let handed = world.hand_on(post);
        assert_eq!(handed.data.pending(), Some(id));
        let mut pipe = keeper.take(id).open().unwrap();
        let gone = Arc::new(AtomicBool::new(false));
        pipe.keep(Box::new(Flag(gone.clone())));
        world
            .to_receiver
            .link
            .send(1, &Content { id, pipe })
            .unwrap();
        world.settle();
        let Content { id: got, mut pipe } = world.receiver.posts.contents.pop().unwrap();
        // How many bytes, the post said.
        assert_eq!((got, handed.data.len()), (id, len as u64));
        // It crosses no more at once than a pull's ring holds.
        let (ring, _) = world.to_receiver.link.rings();
        assert!(ring <= 512 * KIB, "a ring of {ring} bytes");
        assert!(!gone.load(Ordering::SeqCst));
        assert!(world.read_all(&mut pipe) == pattern(len, id as u8 + 1)[..]);
        // All of it fed: what it kept went at the host.
        assert!(gone.load(Ordering::SeqCst));
    }
    drop((pulled, held));
    world.settle();
    assert_eq!(world.sender.link.getters(), 0);
    let (len, free) = world.sender.link.regions();
    assert_eq!(free, len);
    assert_eq!(world.gone(), [None; 4]);
}

/// A pull handed on whose sender goes before it wrote all of it, the
/// receiver reading nothing meanwhile, whether the sender closed its end
/// (it crashed) or the host closed its own (it ended the sender): the
/// receiver's pipe ends short, and never waits for good.
#[test]
fn a_pull_handed_on_ends_short_at_the_receiver_as_its_sender_goes() {
    for host_closes in [false, true] {
        let (mut world, keeper) = World::pending(0, false);
        let pulled = world.post(1, 1300 * KIB);
        let handed = world.hand_on(&pulled);
        assert_eq!(handed.data.pending(), Some(0));
        let pended = keeper.take(0);
        let pipe = pended.open().unwrap();
        world
            .to_receiver
            .link
            .send(1, &Content { id: 0, pipe })
            .unwrap();
        // All but the receiver, which reads nothing yet.
        let others = |world: &mut World| {
            loop {
                let ends = [
                    &mut world.sender,
                    &mut world.to_sender,
                    &mut world.to_receiver,
                ];
                if !ends.into_iter().fold(false, |any, end| end.turn() | any) {
                    break;
                }
            }
        };
        others(&mut world);
        match host_closes {
            true => world.to_sender.link.close(),
            false => world.sender.link.close(),
        }
        others(&mut world);
        assert!(world.to_sender.gone.is_some());
        world.settle();
        let Content { id, mut pipe } = world.receiver.posts.contents.pop().unwrap();
        assert_eq!(id, 0);
        let got = world.read_all(&mut pipe);
        assert!(got.len() < 1300 * KIB, "{} bytes", got.len());
        assert!(got[..] == pattern(1300 * KIB, 1)[..got.len()]);
        assert_eq!(world.to_receiver.gone, None);
        drop((pulled, pended));
    }
}

#[test]
fn a_region_free_at_the_host_takes_a_peers_bytes_before_the_pender_does() {
    let (mut world, keeper) = World::pending(4 << 20, false);
    let pulled = world.post(1, 100 * KIB);
    let held = world.post(2, 100 * KIB);
    // A region of the peer's is copied to one of the host's.
    let handed = world.hand_on(&held);
    assert_eq!(read(handed.data.buffer().unwrap()), pattern(100 * KIB, 2));
    // What is to pull is pended still: the host has none of it.
    let handed = world.hand_on(&pulled);
    assert_eq!(handed.data.pending(), Some(0));
    assert_eq!(keeper.pends().sent, [0]);
    assert_eq!(world.gone(), [None; 4]);
}

#[test]
fn the_getters_of_bytes_handed_on_are_counted_apart_and_waited_for_till_let_go() {
    let mut world = World::new(4 << 20);
    let post = world.post(1, 100 * KIB);
    assert!(post.data.is_pulled());
    world.to_sender.posts.upload = true;
    let upload = Upload {
        body: Getter::new(pattern(10, 0)),
    };
    world.sender.link.send(0, &upload).unwrap();
    world.settle();
    let upload = world.to_sender.posts.uploads.pop().unwrap();
    assert_eq!(world.sender.link.getters(), 2);
    assert_eq!(world.sender.link.relay_getters(), 1);
    assert_eq!(world.to_sender.link.relay_getters_held(), 1);
    // Past its deadline: one held still.
    assert_eq!(world.sender.link.wait_relay_getters(Instant::now()), 1);
    let link = world.sender.link.clone();
    let long = Duration::from_secs(60);
    let waiting = std::thread::spawn(move || {
        let asked = Instant::now();
        (link.wait_relay_getters(asked + long), asked.elapsed())
    });
    // A while for it to wait first: one that starts after they were let
    // go has nothing to wait for (it returns as well, and nothing is seen
    // of how it is told).
    std::thread::sleep(Duration::from_millis(100));
    drop(post);
    world.settle();
    // Told as it was let go, long before its deadline.
    let (left, waited) = waiting.join().unwrap();
    assert_eq!(left, 0);
    assert!(waited < long);
    assert_eq!(world.to_sender.link.relay_getters_held(), 0);
    assert_eq!(world.sender.link.relay_getters(), 0);
    // An upload's isn't waited for.
    assert_eq!(world.sender.link.getters(), 1);
    assert_eq!(
        world.sender.link.wait_relay_getters(Instant::now() + long),
        0
    );
    drop(upload);
    world.settle();
    assert_eq!(world.sender.link.getters(), 0);
    // Nor any once the channel is over.
    let mut world = World::new(4 << 20);
    let post = world.post(1, 100 * KIB);
    let link = world.sender.link.clone();
    drop(world);
    assert_eq!(link.wait_relay_getters(Instant::now() + long), 0);
    drop(post);
}

#[test]
fn with_nobody_to_pend_them_a_region_goes_in_the_message_and_bytes_to_pull_arent_sent() {
    for refuse in [false, true] {
        let (mut world, keeper) = match refuse {
            false => (World::new(0), None),
            true => {
                let (world, keeper) = World::pending(0, true);
                (world, Some(keeper))
            }
        };
        let pulled = world.post(1, 100 * KIB);
        let held = world.post(2, 100 * KIB);
        let handed = world.hand_on(&held);
        assert_eq!(read(handed.data.buffer().unwrap()), pattern(100 * KIB, 2));
        assert_eq!(
            world.to_receiver.link.send(0, &pulled),
            Err(SendError::Refused)
        );
        drop(pulled);
        world.settle();
        assert_eq!(world.receiver.posts.got.len(), 0);
        // What was handed back went: the sender has nothing more to keep.
        assert_eq!(world.sender.link.getters(), 0);
        if let Some(keeper) = keeper {
            let pends = keeper.pends();
            assert_eq!((pends.kept.len(), pends.sent.len()), (0, 0));
        }
        assert_eq!(world.gone(), [None; 4]);
    }
}

fn refuse<S: serde::Serializer>(_: &u8, _: S) -> Result<S::Ok, S::Error> {
    Err(serde::ser::Error::custom("refused"))
}

#[derive(Serialize)]
struct Unsent<'a> {
    post: &'a Post,
    #[serde(serialize_with = "refuse")]
    after: u8,
}

#[test]
fn a_message_that_isnt_sent_takes_back_what_was_pended_for_it() {
    let (mut world, keeper) = World::pending(0, false);
    let pulled = world.post(1, 100 * KIB);
    let unsent = Unsent {
        post: &pulled,
        after: 0,
    };
    assert_eq!(
        world.to_receiver.link.send(0, &unsent),
        Err(SendError::Refused)
    );
    {
        let pends = keeper.pends();
        assert_eq!((pends.next, pends.kept.len(), pends.sent.len()), (1, 0, 0));
    }
    // Nor to a peer that is gone.
    let World {
        sender,
        to_sender,
        mut to_receiver,
        receiver,
    } = world;
    drop(receiver);
    while to_receiver.turn() {}
    assert!(matches!(
        to_receiver.link.send(0, &pulled),
        Err(SendError::Gone(_))
    ));
    {
        let pends = keeper.pends();
        assert_eq!((pends.next, pends.kept.len(), pends.sent.len()), (2, 0, 0));
    }
    // What went told the sender: it keeps nothing.
    drop(pulled);
    let (mut sender, mut to_sender) = (sender, to_sender);
    while sender.turn() | to_sender.turn() {}
    assert_eq!(sender.link.getters(), 0);
}

#[test]
fn bytes_to_come_arent_sent_on() {
    let (mut world, _keeper) = World::pending(0, false);
    let pulled = world.post(1, 100 * KIB);
    let handed = world.hand_on(&pulled);
    assert!(handed.data.pending().is_some());
    assert_eq!(
        world.receiver.link.send(0, &handed),
        Err(SendError::Refused)
    );
    // Nor written by any serializer but the codec, nor bytes to pull.
    assert!(postcard::to_allocvec(&handed).is_err());
    assert!(postcard::to_allocvec(&pulled).is_err());
    // Bytes of a region's length are written as bytes there.
    let own = Post {
        name: 7,
        data: pattern(100 * KIB, 7).into(),
    };
    let written = postcard::to_allocvec(&own).unwrap();
    let read_back: Post = postcard::from_bytes(&written).unwrap();
    assert_eq!(
        read(read_back.data.buffer().unwrap()),
        pattern(100 * KIB, 7)
    );
}

/// The wire's enum for a run of bytes, as a peer that isn't ours writes it.
#[derive(Serialize)]
enum Run {
    #[expect(dead_code, reason = "a variant of the wire's, unwritten here")]
    Inline(Vec<u8>),
    #[expect(dead_code, reason = "a variant of the wire's, unwritten here")]
    Region(u32, u32),
    Getter(u32, u64),
    Pending(u64, u64),
}

/// A post with bytes that are in the message or a region, and nothing
/// else.
#[derive(Deserialize)]
struct Tile {
    #[expect(dead_code, reason = "read as a post's is")]
    name: u32,
    #[expect(dead_code, reason = "read as a post's is")]
    data: SharedBuffer,
}

/// `run` sent from a peer that isn't ours, as the host (`host`) or a
/// child: what our end says, reading it as a post (or, `tile`, as a
/// tile).
fn says(host: bool, run: &Run, tile: bool) -> Option<Gone> {
    let (to_child, child) = local::pair(None);
    let (rogue, ours) = if host {
        (to_child, child)
    } else {
        (child, to_child)
    };
    let (sender, _) = channel::channel(
        rogue,
        channel::Config {
            destinations: 1,
            may_attach: true,
            peer_may_attach: true,
            queue_limit: MAX_QUEUED_BYTES,
        },
    );
    let mut ours = End::new(ours, config(!host, 4 << 20));
    ours.posts.tile = tile;
    let payload = postcard::to_allocvec(&(0u32, run)).unwrap();
    sender.send(0, &payload, Vec::new()).unwrap();
    while ours.turn() {}
    ours.gone
}

#[test]
fn whatever_a_peer_sends_of_bytes_to_pull_or_to_come_that_ours_wouldnt_closes_the_channel() {
    let bad = Some(Gone::BadMessage(BadMessage::Rejected));
    // Bytes to come are only the host's to send: a child sends a getter.
    assert_eq!(says(false, &Run::Pending(0, 10), false), bad);
    assert_eq!(says(false, &Run::Getter(0, 10), false), None);
    // A getter isn't the host's to send: it is pulled only from a child.
    assert_eq!(says(true, &Run::Getter(0, 10), false), bad);
    assert_eq!(says(true, &Run::Pending(0, 10), false), None);
    // Neither is bytes that are in the message or a region.
    for host in [false, true] {
        assert_eq!(says(host, &Run::Getter(0, 10), true), bad);
        assert_eq!(says(host, &Run::Pending(0, 10), true), bad);
    }
}
