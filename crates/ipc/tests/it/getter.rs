//! A getter across `ipc::endpoint`: the child (which makes no regions)
//! sends bytes it keeps, and the host pulls them, as often and in as many
//! parts as it likes, each pull a pipe the child writes into a ring the
//! host made. The child lets them go when the host does. And either end
//! that isn't ours: whatever it sends of getters and pulls that ours
//! wouldn't closes the channel.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::control::{CONTROL_DESTINATION, Control};
use ipc::core::frame::BadMessage;
use ipc::core::region::HeapMemory;
use ipc::data_pipe::{Consumer, Read};
use ipc::endpoint::{self, Config, Endpoint, Event, Handler, Link, Received, SendError};
use ipc::getter::{Getter, ReadError};
use ipc::local::{self, Local};
use serde::{Deserialize, Serialize};

const KIB: usize = 1 << 10;

#[derive(Serialize, Deserialize)]
struct Upload {
    name: String,
    body: Getter,
}

/// Keeps the getters that came; or, `impostor`, reads them as something
/// else that calls itself a getter.
#[derive(Default)]
struct Recorder {
    got: Vec<(String, Getter)>,
    impostor: bool,
}

impl Handler<Local> for Recorder {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        if self.impostor {
            let Pretended { .. } = message.decode()?;
            return Ok(());
        }
        let Upload { name, body } = message.decode()?;
        self.got.push((name, body));
        Ok(())
    }
}

/// An upload, read with something that calls itself a getter and takes
/// none.
#[derive(Deserialize)]
struct Pretended {
    #[expect(dead_code, reason = "read as an upload's is")]
    name: String,
    #[expect(dead_code, reason = "read as an upload's is")]
    body: Impostor,
}

struct Impostor;

impl<'de> Deserialize<'de> for Impostor {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;
        impl serde::de::Visitor<'_> for Any {
            type Value = Impostor;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("anything")
            }
            fn visit_u32<E>(self, _: u32) -> Result<Impostor, E> {
                Ok(Impostor)
            }
        }
        deserializer.deserialize_newtype_struct("$ipc::getter::Getter", Any)
    }
}

fn config(host: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: host,
        peer_may_attach: !host,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: !host,
        region_limit: 4 << 20,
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
    recorder: Recorder,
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
            recorder: Recorder::default(),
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
            .turn(event, &bytes, &mut handles, &mut self.recorder);
        true
    }
}

fn ends() -> (End, End) {
    let (host, child) = local::pair(None);
    (End::new(host, config(true)), End::new(child, config(false)))
}

fn settle(host: &mut End, child: &mut End) {
    let mut turns = 0;
    while host.turn() | child.turn() {
        turns += 1;
        assert!(turns < 100_000, "the two ends never settle");
    }
}

fn pattern(len: usize, salt: u8) -> Bytes {
    (0..len)
        .map(|i| (((i as u32).wrapping_mul(0x9E37_79B1) >> 24) as u8).wrapping_add(salt))
        .collect()
}

/// The child sends `body` as a getter; the host's.
fn upload(host: &mut End, child: &mut End, body: Bytes) -> Getter {
    child
        .link
        .send(
            0,
            &Upload {
                name: "upload".into(),
                body: Getter::new(body),
            },
        )
        .unwrap();
    settle(host, child);
    host.recorder.got.pop().unwrap().1
}

/// Reads `reader` to its end, turning both ends as it goes: what it read.
fn pull_all(host: &mut End, child: &mut End, reader: &mut Consumer) -> Vec<u8> {
    let mut got = Vec::new();
    let mut turns = 0;
    loop {
        settle(host, child);
        match reader.read(usize::MAX) {
            Read::Data(bytes) => got.extend_from_slice(&bytes),
            Read::Empty => {}
            Read::Done => return got,
        }
        turns += 1;
        assert!(turns < 10_000, "stuck with {} bytes", got.len());
    }
}

#[test]
fn a_getters_bytes_are_pulled_through_a_ring_the_host_makes() {
    let (mut host, mut child) = ends();
    let body = pattern(1300 * KIB, 5);
    let getter = upload(&mut host, &mut child, body.clone());
    assert_eq!(getter.len(), body.len() as u64);
    // Its bytes are the child's, to be pulled.
    assert_eq!(getter.own_bytes(), None);
    assert_eq!(child.link.getters(), 1);
    // Nothing was pulled yet: no ring.
    assert_eq!(host.link.pulled_rings(), (0, 0));
    let mut reader = getter.read(0, getter.len()).unwrap();
    assert_eq!(reader.expected_len(), Some(body.len() as u64));
    // As long as a pull's ring may be, which is shorter than the body.
    assert_eq!(host.link.pulled_rings(), (512 * KIB, 0));
    settle(&mut host, &mut child);
    assert_eq!(child.link.pulled_rings(), (512 * KIB, 0));
    // It comes round the ring, as the host reads.
    assert!(pull_all(&mut host, &mut child, &mut reader) == body[..]);
    // Read to its end, the ring is still the pull's till its reader goes.
    assert_eq!(host.link.pulled_rings(), (512 * KIB, 0));
    drop(reader);
    settle(&mut host, &mut child);
    assert_eq!(host.link.pulled_rings(), (512 * KIB, 512 * KIB));
    assert_eq!(child.link.pulled_rings(), (512 * KIB, 512 * KIB));
    assert_eq!((host.gone, child.gone), (None, None));
}

#[test]
fn a_getter_is_pulled_again_in_the_same_ring_and_in_parts() {
    let (mut host, mut child) = ends();
    let body = pattern(300 * KIB, 7);
    let getter = upload(&mut host, &mut child, body.clone());
    for _ in 0..2 {
        let mut reader = getter.read(0, getter.len()).unwrap();
        assert!(pull_all(&mut host, &mut child, &mut reader) == body[..]);
        drop(reader);
        settle(&mut host, &mut child);
        // A body this long has a ring as long as its class; the second
        // pull has the first one's.
        assert_eq!(host.link.pulled_rings(), (512 * KIB, 512 * KIB));
    }
    let mut part = getter.read(100 * KIB as u64, 1000).unwrap();
    assert_eq!(part.expected_len(), Some(1000));
    assert!(pull_all(&mut host, &mut child, &mut part) == body[100 * KIB..100 * KIB + 1000]);
    // A clone is the same getter.
    let mut tail = getter.clone().read(getter.len() - 10, 10).unwrap();
    assert!(pull_all(&mut host, &mut child, &mut tail) == body[body.len() - 10..]);
    // Of no bytes: there is nothing to pull.
    let mut none = getter.read(getter.len(), 0).unwrap();
    assert_eq!(none.read(1), Read::Done);
    drop((part, tail));
    settle(&mut host, &mut child);
    // The part had the free ring, the tail one of its own as long as its
    // bytes' class: both kept, within the spare.
    assert_eq!(host.link.pulled_rings(), (576 * KIB, 576 * KIB));
    // Past its end: none.
    assert_eq!(
        getter.read(1, getter.len()).err(),
        Some(ReadError::OutOfRange)
    );
    assert_eq!((host.gone, child.gone), (None, None));
}

#[test]
fn a_getter_let_go_at_the_host_is_let_go_at_the_child() {
    let (mut host, mut child) = ends();
    let body = pattern(200 * KIB, 1);
    let getter = upload(&mut host, &mut child, body.clone());
    let clone = getter.clone();
    drop(getter);
    settle(&mut host, &mut child);
    assert_eq!(child.link.getters(), 1, "a clone still holds it");
    // Let go while a pull of it is on its way: the pull has its bytes.
    let mut reader = clone.read(0, clone.len()).unwrap();
    drop(clone);
    settle(&mut host, &mut child);
    assert_eq!(child.link.getters(), 0);
    assert!(pull_all(&mut host, &mut child, &mut reader) == body[..]);
    // Each getter a message has is its own, with its own number.
    for name in ["a", "b"] {
        child
            .link
            .send(
                0,
                &Upload {
                    name: name.into(),
                    body: Getter::new(body.clone()),
                },
            )
            .unwrap();
    }
    settle(&mut host, &mut child);
    assert_eq!(child.link.getters(), 2);
    host.recorder.got.pop();
    settle(&mut host, &mut child);
    assert_eq!(child.link.getters(), 1);
    assert_eq!((host.gone, child.gone), (None, None));
}

#[test]
fn a_reader_that_goes_stops_the_pull_and_its_ring_is_the_next_pulls() {
    let (mut host, mut child) = ends();
    let body = pattern(2 << 20, 3);
    let getter = upload(&mut host, &mut child, body.clone());
    let mut reader = getter.read(0, getter.len()).unwrap();
    settle(&mut host, &mut child);
    let Read::Data(first) = reader.read(usize::MAX) else {
        panic!("nothing pulled");
    };
    assert!(first[..] == body[..first.len()]);
    // Gone with the rest unread: the child stops, says it ended, and the
    // ring is free once the host hears so.
    drop(reader);
    settle(&mut host, &mut child);
    assert_eq!(host.link.pulled_rings(), (512 * KIB, 512 * KIB));
    assert_eq!(child.link.pulled_rings(), (512 * KIB, 512 * KIB));
    let mut again = getter.read(0, getter.len()).unwrap();
    assert_eq!(host.link.pulled_rings(), (512 * KIB, 0));
    assert!(pull_all(&mut host, &mut child, &mut again) == body[..]);
    assert_eq!((host.gone, child.gone), (None, None));
}

/// A pull's ring is free once its reader went and the child ended the pull. The host's IO
/// thread may look just as the reader goes, on another thread: the child has heard of the
/// close by the time it hears of the ring again.
#[test]
fn a_ring_is_let_go_after_the_child_heard_that_its_reader_went() {
    let mut config = config(true);
    // Each ring is let go as soon as it is free.
    config.pulled_ring_spare = 0;
    let (host, child) = local::pair(None);
    let mut host = End::new(host, config);
    let mut child = End::new(child, self::config(false));
    let getter = upload(&mut host, &mut child, pattern(64, 2));
    std::thread::scope(|scope| {
        let (readers, gone) = std::sync::mpsc::channel::<Consumer>();
        scope.spawn(move || gone.into_iter().for_each(drop));
        // Few under Miri, which takes a while for each.
        for _ in 0..if cfg!(miri) { 5 } else { 500 } {
            let reader = getter.read(0, getter.len()).unwrap();
            settle(&mut host, &mut child);
            readers.send(reader).unwrap();
            while host.link.pulled_rings() != (0, 0) {
                host.woken.store(true, Ordering::SeqCst);
                host.turn();
            }
            settle(&mut host, &mut child);
            assert_eq!((host.gone, child.gone), (None, None));
        }
    });
}

#[test]
fn pulls_at_once_each_have_a_ring_up_to_the_limit_and_free_ones_are_kept_up_to_the_spare() {
    let (mut host, mut child) = ends();
    let body = pattern(1 << 20, 9);
    let getter = upload(&mut host, &mut child, body.clone());
    // Eight of 512 KiB are the limit.
    let mut readers: Vec<Consumer> = (0..8)
        .map(|_| getter.read(0, getter.len()).unwrap())
        .collect();
    assert_eq!(host.link.pulled_rings(), (4 << 20, 0));
    assert_eq!(
        getter.read(0, 1).err(),
        Some(ReadError::Refused),
        "none is free, and one more is past the limit"
    );
    settle(&mut host, &mut child);
    assert_eq!(child.link.pulled_rings(), (4 << 20, 0));
    // Each pull's ring is free once its reader went: the next has it.
    drop(readers.pop());
    settle(&mut host, &mut child);
    assert_eq!(host.link.pulled_rings(), (4 << 20, 512 * KIB));
    readers.push(getter.read(0, 1).unwrap());
    assert_eq!(host.link.pulled_rings(), (4 << 20, 0));
    // All read to their ends: what is past the spare (1 MiB) is let go,
    // at the child too.
    for reader in &mut readers {
        let got = pull_all(&mut host, &mut child, reader);
        assert!(got == body[..got.len()]);
    }
    readers.clear();
    settle(&mut host, &mut child);
    assert_eq!(host.link.pulled_rings(), (1 << 20, 1 << 20));
    assert_eq!(child.link.pulled_rings(), (1 << 20, 1 << 20));
    assert_eq!((host.gone, child.gone), (None, None));
}

/// A value that fails to serialize after its getter was kept.
#[derive(Serialize)]
struct ThenFails {
    body: Getter,
    #[serde(serialize_with = "refuse")]
    last: u8,
}

fn refuse<S: serde::Serializer>(_: &u8, _: S) -> Result<S::Ok, S::Error> {
    Err(serde::ser::Error::custom("refused"))
}

#[test]
fn a_getter_a_value_doesnt_take_is_let_go() {
    // What decodes it isn't a getter, though it says it is: the getter is
    // let go at once, at both ends, not left for the next value.
    let (mut host, mut child) = ends();
    host.recorder.impostor = true;
    upload_only(&mut child, pattern(KIB, 0));
    settle(&mut host, &mut child);
    assert_eq!(host.gone, None);
    assert_eq!(child.link.getters(), 0);
    host.recorder.impostor = false;
    let body = upload(&mut host, &mut child, pattern(KIB, 1));
    let mut reader = body.read(0, body.len()).unwrap();
    assert_eq!(
        pull_all(&mut host, &mut child, &mut reader),
        pattern(KIB, 1)
    );
}

/// The child sends `body` as a getter, nothing else.
fn upload_only(child: &mut End, body: Bytes) {
    let upload = Upload {
        name: "upload".into(),
        body: Getter::new(body),
    };
    child.link.send(0, &upload).unwrap();
}

#[test]
fn a_message_that_isnt_sent_lets_its_getters_go() {
    let (mut host, mut child) = ends();
    let failing = ThenFails {
        body: Getter::new(pattern(KIB, 0)),
        last: 0,
    };
    assert_eq!(child.link.send(0, &failing), Err(SendError::Refused));
    assert_eq!(child.link.getters(), 0);
    // Nor one the channel can't take.
    child.link.close();
    settle(&mut host, &mut child);
    let upload = Upload {
        name: "late".into(),
        body: Getter::new(pattern(KIB, 0)),
    };
    assert!(matches!(
        child.link.send(0, &upload),
        Err(SendError::Gone(_))
    ));
    assert_eq!(child.link.getters(), 0);
}

#[test]
fn only_the_child_sends_getters_and_a_getter_of_the_peers_isnt_sent_on() {
    let (mut host, mut child) = ends();
    let upload = Upload {
        name: "from the host".into(),
        body: Getter::new(pattern(KIB, 0)),
    };
    assert_eq!(host.link.send(0, &upload), Err(SendError::Refused));
    let getter = self::upload(&mut host, &mut child, pattern(KIB, 0));
    let back = Upload {
        name: "back".into(),
        body: getter,
    };
    assert_eq!(host.link.send(0, &back), Err(SendError::Refused));
    // A getter that never crossed reads its own bytes.
    let own = Getter::new(pattern(10, 4));
    let mut reader = own.read(2, 5).unwrap();
    assert_eq!(
        reader.read(usize::MAX),
        Read::Data(pattern(10, 4).slice(2..7))
    );
    settle(&mut host, &mut child);
    assert_eq!((host.gone, child.gone), (None, None));
}

#[test]
fn a_pull_the_channel_ends_under_reads_short() {
    let (mut host, mut child) = ends();
    let body = pattern(2 << 20, 6);
    let getter = upload(&mut host, &mut child, body.clone());
    let mut reader = getter.read(0, getter.len()).unwrap();
    settle(&mut host, &mut child);
    child.link.close();
    let got = pull_all(&mut host, &mut child, &mut reader);
    // What the expected length is for: what came is less.
    assert!(got.len() < body.len());
    assert!(got == body[..got.len()]);
    assert_eq!(
        getter.read(0, 1).err(),
        Some(ReadError::Refused),
        "no pull over a channel that is over"
    );
    // A pull the child never answered: the host closes before the child
    // reads it.
    let (mut host, mut child) = ends();
    let getter = upload(&mut host, &mut child, pattern(KIB, 7));
    let mut reader = getter.read(0, getter.len()).unwrap();
    host.link.close();
    assert!(pull_all(&mut host, &mut child, &mut reader).is_empty());
}

/// A child's end that isn't ours: a bare channel, which sends whatever it
/// is told to.
struct Rogue {
    sender: channel::Sender<Local>,
}

impl Rogue {
    fn control(&self, control: &Control, handles: Vec<local::Region>) {
        let mut payload = Vec::new();
        control.encode(&mut payload);
        let handles = handles.into_iter().map(local::Handle::from).collect();
        self.sender
            .send(CONTROL_DESTINATION, &payload, handles)
            .unwrap();
    }

    /// An upload whose getter is `number`, of `len` bytes: what the codec
    /// writes of one.
    fn upload(&self, number: u32, len: u64) {
        let payload = postcard::to_allocvec(&("rogue", (number, len))).unwrap();
        self.sender.send(0, &payload, Vec::new()).unwrap();
    }
}

/// The rogue child and the host, with what the host has of the getters
/// it sent.
fn rogue_child() -> (End, Rogue) {
    let (host, child) = local::pair(None);
    let (sender, _) = channel::channel(
        child,
        channel::Config {
            destinations: 1,
            may_attach: true,
            peer_may_attach: true,
            queue_limit: MAX_QUEUED_BYTES,
        },
    );
    (End::new(host, config(true)), Rogue { sender })
}

fn bad(bad: BadMessage) -> Option<Gone> {
    Some(Gone::BadMessage(bad))
}

#[test]
fn whatever_a_child_sends_of_getters_that_ours_wouldnt_closes_the_channel() {
    let host_says = |send: &dyn Fn(&Rogue)| {
        let (mut host, rogue) = rogue_child();
        send(&rogue);
        while host.turn() {}
        host.gone
    };
    // Its numbers go up: one named again, or lower, isn't new.
    assert_eq!(
        host_says(&|rogue| {
            rogue.upload(3, 10);
            rogue.upload(3, 10);
        }),
        bad(BadMessage::GetterReused { getter: 3 })
    );
    assert_eq!(
        host_says(&|rogue| {
            rogue.upload(3, 10);
            rogue.upload(2, 10);
        }),
        bad(BadMessage::GetterReused { getter: 2 })
    );
    // The last number there is names none: nothing is past it.
    assert_eq!(
        host_says(&|rogue| rogue.upload(u32::MAX, 10)),
        bad(BadMessage::GetterReused { getter: u32::MAX })
    );
    // What only the host sends. (A ring's handle the core refuses first:
    // the child attaches none.)
    for control in [
        Control::RingGranted {
            number: 1,
            len: 64 * KIB as u32,
        },
        Control::GetterRead {
            getter: 0,
            pipe: 0,
            ring: 0,
            offset: 0,
            len: 1,
        },
        Control::GetterReleased { getter: 0 },
    ] {
        assert_eq!(
            host_says(&|rogue| rogue.control(&control, vec![])),
            bad(BadMessage::Rejected)
        );
    }
    // Ours would: nothing wrong.
    assert_eq!(
        host_says(&|rogue| {
            rogue.upload(0, 10);
            rogue.upload(7, 10);
        }),
        None
    );
}

#[test]
fn a_child_that_writes_past_a_pulls_room_or_what_it_asked_or_a_pull_never_made_closes_the_channel()
{
    // A pull of `len` bytes of a getter of a MiB.
    let pulled_part = |len: u64, write: &dyn Fn(&Rogue)| {
        let (mut host, rogue) = rogue_child();
        rogue.upload(0, 1 << 20);
        while host.turn() {}
        let getter = host.recorder.got.pop().unwrap().1;
        // Its ring is a class as long as 512 KiB, or shorter: pipe 0,
        // ring 0.
        let reader = getter.read(0, len).unwrap();
        write(&rogue);
        while host.turn() {}
        (host.gone, reader)
    };
    let pulled = |write: &dyn Fn(&Rogue)| pulled_part(1 << 20, write);
    let data = |rogue: &Rogue, pipe, count| {
        rogue.control(&Control::PipeData { pipe, count }, vec![]);
    };
    assert_eq!(
        pulled(&|rogue| data(rogue, 0, 512 * KIB as u32 + 1)).0,
        bad(BadMessage::PipeOverrun { pipe: 0 })
    );
    assert_eq!(
        pulled(&|rogue| {
            data(rogue, 0, 512 * KIB as u32);
            data(rogue, 0, 1);
        })
        .0,
        bad(BadMessage::PipeOverrun { pipe: 0 })
    );
    // Within its ring, past what was asked: all at once, or in parts.
    assert_eq!(
        pulled_part(100, &|rogue| data(rogue, 0, 101)).0,
        bad(BadMessage::PipeOverrun { pipe: 0 })
    );
    assert_eq!(
        pulled_part(100, &|rogue| {
            data(rogue, 0, 60);
            data(rogue, 0, 41);
        })
        .0,
        bad(BadMessage::PipeOverrun { pipe: 0 })
    );
    let (gone, mut reader) = pulled_part(100, &|rogue| {
        data(rogue, 0, 60);
        data(rogue, 0, 40);
        rogue.control(&Control::PipeEnded { pipe: 0 }, vec![]);
    });
    assert_eq!(gone, None);
    let mut read = 0;
    while let Read::Data(bytes) = reader.read(usize::MAX) {
        read += bytes.len();
    }
    assert_eq!(read, 100);
    assert_eq!(
        pulled(&|rogue| data(rogue, 1, 1)).0,
        bad(BadMessage::UnknownPipe { pipe: 1 })
    );
    assert_eq!(
        pulled(&|rogue| rogue.control(&Control::PipeEnded { pipe: 1 }, vec![])).0,
        bad(BadMessage::UnknownPipe { pipe: 1 })
    );
    // What it wrote, then its end: the reader has them, short of the
    // getter's length, and nothing is wrong.
    let (gone, mut reader) = pulled(&|rogue| {
        data(rogue, 0, 100);
        rogue.control(&Control::PipeEnded { pipe: 0 }, vec![]);
    });
    assert_eq!(gone, None);
    let Read::Data(bytes) = reader.read(usize::MAX) else {
        panic!("nothing came");
    };
    assert_eq!(bytes.len(), 100);
    assert_eq!(reader.read(1), Read::Done);
    // An end said twice: the second is let go.
    let (gone, _reader) = pulled(&|rogue| {
        rogue.control(&Control::PipeEnded { pipe: 0 }, vec![]);
        rogue.control(&Control::PipeEnded { pipe: 0 }, vec![]);
    });
    assert_eq!(gone, None);
}

#[test]
fn a_child_keeps_to_what_its_host_may_send_of_pulls() {
    // The checks at the child's end, for a host that isn't ours.
    let child_says = |send: &dyn Fn(&Rogue, &mut End)| {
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
        let mut child = End::new(child_end, config(false));
        let body = Upload {
            name: "kept".into(),
            body: Getter::new(pattern(100, 0)),
        };
        // Getter 0, of 100 bytes.
        child.link.send(0, &body).unwrap();
        // Kept till the child is done: it writes back, which a channel
        // whose other end is gone takes as the end.
        let rogue = Rogue { sender };
        send(&rogue, &mut child);
        while child.turn() {}
        child.gone
    };
    let region = |len| Arc::new(HeapMemory::new(len));
    let ring = |rogue: &Rogue, number| {
        let granted = Control::RingGranted {
            number,
            len: 64 * KIB as u32,
        };
        rogue.control(&granted, vec![region(64 * KIB)]);
    };
    let read = |rogue: &Rogue, getter, pipe, ring, offset, len| {
        let read = Control::GetterRead {
            getter,
            pipe,
            ring,
            offset,
            len,
        };
        rogue.control(&read, vec![]);
    };
    // A getter of the host's: the child pulls nothing.
    assert_eq!(
        child_says(&|rogue, _| rogue.upload(0, 100)),
        bad(BadMessage::Rejected)
    );
    // A getter it doesn't have; bytes past its end; a ring that isn't
    // one, or is another pull's; a pipe's number used again.
    assert_eq!(
        child_says(&|rogue, _| {
            ring(rogue, 1);
            read(rogue, 1, 0, 1, 0, 1);
        }),
        bad(BadMessage::UnknownGetter { getter: 1 })
    );
    assert_eq!(
        child_says(&|rogue, _| {
            ring(rogue, 1);
            read(rogue, 0, 0, 1, 50, 51);
        }),
        bad(BadMessage::Rejected)
    );
    assert_eq!(
        child_says(&|rogue, _| read(rogue, 0, 0, 1, 0, 100)),
        bad(BadMessage::UnknownRegion { number: 1 })
    );
    assert_eq!(
        child_says(&|rogue, _| {
            ring(rogue, 1);
            read(rogue, 0, 0, 1, 0, 100);
            read(rogue, 0, 1, 1, 0, 100);
        }),
        bad(BadMessage::RingTaken { number: 1 })
    );
    assert_eq!(
        child_says(&|rogue, _| {
            ring(rogue, 1);
            ring(rogue, 2);
            read(rogue, 0, 4, 1, 0, 100);
            read(rogue, 0, 4, 2, 0, 100);
        }),
        bad(BadMessage::PipeReopened { pipe: 4 })
    );
    // A getter let go twice; a ring withdrawn that a pull has; one that
    // isn't a ring; a ring of the wrong length.
    assert_eq!(
        child_says(&|rogue, _| {
            rogue.control(&Control::GetterReleased { getter: 0 }, vec![]);
            rogue.control(&Control::GetterReleased { getter: 0 }, vec![]);
        }),
        bad(BadMessage::UnknownGetter { getter: 0 })
    );
    assert_eq!(
        child_says(&|rogue, _| {
            ring(rogue, 1);
            read(rogue, 0, 0, 1, 0, 100);
            rogue.control(&Control::Withdrawn { number: 1 }, vec![]);
        }),
        bad(BadMessage::UnknownRegion { number: 1 })
    );
    assert_eq!(
        child_says(&|rogue, _| rogue.control(
            &Control::RingGranted {
                number: 1,
                len: 64 * KIB as u32,
            },
            vec![region(4 * KIB)]
        )),
        bad(BadMessage::Rejected)
    );
    // A ring past what it may be granted (4 MiB).
    assert_eq!(
        child_says(&|rogue, _| {
            for number in 0..5 {
                let granted = Control::RingGranted {
                    number,
                    len: 1 << 20,
                };
                rogue.control(&granted, vec![region(1 << 20)]);
            }
        }),
        bad(BadMessage::Rejected)
    );
    // Ours would: a pull, its reader gone, the ring another's, withdrawn
    // once that one is done.
    assert_eq!(
        child_says(&|rogue, child| {
            ring(rogue, 1);
            read(rogue, 0, 0, 1, 0, 100);
            rogue.control(&Control::PipeClosed { pipe: 0 }, vec![]);
            read(rogue, 0, 1, 1, 10, 20);
            while child.turn() {}
            assert_eq!(child.gone, None);
            rogue.control(&Control::PipeClosed { pipe: 1 }, vec![]);
            rogue.control(&Control::Withdrawn { number: 1 }, vec![]);
            rogue.control(&Control::GetterReleased { getter: 0 }, vec![]);
            while child.turn() {}
            assert_eq!(child.link.pulled_rings(), (0, 0));
            assert_eq!(child.link.getters(), 0);
        }),
        None
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod process {
    //! A real child: its getter is pulled through a ring the host made for
    //! the child to write (the platform's region the peer writes), each
    //! end's IO thread doing its part.

    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use ipc::endpoint::{IoLoop, LoopHandle};
    use ipc::platform::{self, Channel};

    use super::*;
    use crate::process_channel::{self as pc, ROLE, SOON, command, exit_code};

    #[derive(Serialize, Deserialize)]
    enum ToChild {
        /// Send a getter of this many bytes.
        Send(u32),
        /// Say how many getters it keeps.
        Count,
        Quit,
    }

    #[derive(Serialize, Deserialize)]
    enum FromChild {
        Body(Getter),
        Kept(usize),
    }

    const SALT: u8 = 7;

    /// The child's side: sends what it is asked to, and keeps it till the
    /// host lets it go.
    #[test]
    fn child() {
        if std::env::var(ROLE).as_deref() != Ok("getters") {
            return;
        }
        thread::spawn(|| {
            thread::sleep(SOON * 3);
            std::process::exit(9);
        });
        let Some(channel) = platform::inherited() else {
            std::process::exit(pc::SETUP);
        };
        let (link, endpoint) = endpoint::endpoint(channel, pc::config(false));
        let (io, handle) = IoLoop::new().unwrap();
        let (over, was_over) = mpsc::channel();
        handle.serve(
            endpoint,
            Child {
                link,
                over,
                io: handle.clone(),
            },
        );
        io.run();
        let code = match was_over.recv().unwrap() {
            Gone::Closed => pc::CLOSED,
            Gone::PeerClosed => pc::PEER_CLOSED,
            _ => pc::OTHER,
        };
        std::process::exit(code);
    }

    struct Child {
        link: Link<Channel>,
        over: mpsc::Sender<Gone>,
        io: LoopHandle<Channel>,
    }

    impl Handler<Channel> for Child {
        fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
            // To a channel that is over there is nobody to answer.
            match message.decode()? {
                ToChild::Send(len) => {
                    let body = Getter::new(pattern(len as usize, SALT));
                    let _ = self.link.send(0, &FromChild::Body(body));
                }
                ToChild::Count => {
                    let _ = self.link.send(0, &FromChild::Kept(self.link.getters()));
                }
                ToChild::Quit => self.link.close(),
            }
            Ok(())
        }

        fn gone(&mut self, gone: Gone) {
            let _ = self.over.send(gone);
            self.io.stop();
        }
    }

    struct Forward {
        got: mpsc::Sender<FromChild>,
        over: mpsc::Sender<Gone>,
    }

    impl Handler<Channel> for Forward {
        fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
            let _ = self.got.send(message.decode()?);
            Ok(())
        }

        fn gone(&mut self, gone: Gone) {
            let _ = self.over.send(gone);
        }
    }

    /// Reads `reader` to its end, the child writing meanwhile.
    fn read_all(mut reader: Consumer) -> Vec<u8> {
        let mut got = Vec::new();
        let started = Instant::now();
        loop {
            match reader.read(usize::MAX) {
                Read::Data(bytes) => got.extend_from_slice(&bytes),
                Read::Empty => {
                    assert!(started.elapsed() < SOON, "stuck at {} bytes", got.len());
                    thread::yield_now();
                }
                Read::Done => return got,
            }
        }
    }

    #[test]
    fn a_childs_getter_is_pulled_through_a_ring_the_child_writes() {
        let (mut child, channel) =
            platform::spawn(&mut command("getter::process::child", "getters")).unwrap();
        let (link, endpoint) = endpoint::endpoint(channel, pc::config(true));
        let (io, handle) = IoLoop::new().unwrap();
        let (got, from_child) = mpsc::channel();
        let (over, was_over) = mpsc::channel();
        handle.serve(endpoint, Forward { got, over });
        let io = thread::spawn(move || io.run());
        let next = || from_child.recv_timeout(SOON).expect("the child's message");
        let freed = || {
            let waited = Instant::now();
            while link.pulled_rings() != (512 * KIB, 512 * KIB) {
                assert!(
                    waited.elapsed() < SOON,
                    "the ring, free again: {:?}",
                    link.pulled_rings()
                );
                thread::sleep(std::time::Duration::from_millis(1));
            }
        };

        let len = 700 * KIB;
        link.send(0, &ToChild::Send(len as u32)).unwrap();
        let FromChild::Body(body) = next() else {
            panic!("a getter");
        };
        assert_eq!(body.len(), len as u64);
        // All of it, in a ring of the most a pull has (512 KiB), which is
        // free again once the child ended the pipe and the reader went;
        // then again, in the same ring, and a part.
        let bytes = pattern(len, SALT);
        assert_eq!(read_all(body.read(0, body.len()).unwrap()), bytes);
        freed();
        assert_eq!(read_all(body.read(0, body.len()).unwrap()), bytes);
        freed();
        assert_eq!(
            read_all(body.read(100, 1000).unwrap()),
            bytes.slice(100..1100)
        );
        // The child keeps the bytes till the host lets go of the getter;
        // the host says so before it asks.
        link.send(0, &ToChild::Count).unwrap();
        assert!(matches!(next(), FromChild::Kept(1)));
        drop(body);
        link.send(0, &ToChild::Count).unwrap();
        assert!(matches!(next(), FromChild::Kept(0)));

        link.send(0, &ToChild::Quit).unwrap();
        assert_eq!(was_over.recv_timeout(SOON).unwrap(), Gone::PeerClosed);
        handle.stop();
        io.join().unwrap();
        assert_eq!(exit_code(&mut child), pc::CLOSED);
    }
}
