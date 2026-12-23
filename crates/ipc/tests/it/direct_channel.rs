//! Direct channels over the platform within one process: two peers of a
//! host talk with it in the way of nothing, in regions it makes for them.
//! One writes them and one only reads; neither hears of one before the
//! other has it; neither says to the other what only a host does; the
//! writer has as many as the host lets it, however it asks; and what goes
//! with a channel, or with the host, goes at all three.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use bytes::Bytes;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::control::{CONTROL_DESTINATION, Control};
use ipc::core::direct::MAX_UNMAPPED;
use ipc::core::frame::BadMessage;
use ipc::core::region::{HeapMemory, MIN_REGION_LEN};
use ipc::endpoint::{
    self, Config, DirectChannel, DirectConfig, DirectEnd, Endpoint, Event, Handler, LargeRegions,
    Limits, Link, Received, SendError,
};
use ipc::getter::Getter;
use ipc::local::{self, Local};
use ipc::relay_bytes::RelayBytes;
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

const MIN: usize = MIN_REGION_LEN;
const TILE: usize = 4 * MIN;

const LARGE: LargeRegions = LargeRegions {
    len: 16 * MIN,
    count: 2,
};

const REGIONS: Limits = Limits {
    bytes: 4 * TILE,
    large: Some(LARGE),
};

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    Connect(DirectEnd<Local>),
    Text(String),
    Tile(SharedBuffer),
    Body(Bytes),
    Pulled(Getter),
    Relayed(RelayBytes),
}

#[derive(Default)]
struct Kept {
    end: Option<DirectEnd<Local>>,
    texts: Vec<String>,
    tiles: Vec<SharedBuffer>,
    bodies: Vec<Bytes>,
}

impl Handler<Local> for Kept {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        match message.decode()? {
            Msg::Connect(end) => self.end = Some(end),
            Msg::Text(text) => self.texts.push(text),
            Msg::Tile(tile) => self.tiles.push(tile),
            Msg::Body(body) => self.bodies.push(body),
            Msg::Pulled(_) => panic!("a getter nobody here can pull"),
            Msg::Relayed(bytes) => {
                let here = bytes.buffer().expect("bytes nobody here can wait for");
                self.bodies.push(read(here).into());
            }
        }
        Ok(())
    }
}

fn config(host: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: host,
        peer_may_attach: !host,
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

const DIRECT: DirectConfig = DirectConfig {
    destinations: 1,
    regions: REGIONS,
    queue_limit: MAX_QUEUED_BYTES,
};

/// An end of ours, turned by hand.
struct End {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    kept: Kept,
    gone: Option<Gone>,
    woken: Arc<AtomicBool>,
}

impl End {
    fn over((link, endpoint): (Link<Local>, Endpoint<Local>)) -> Self {
        // Turned once at first, as a loop does an end that joins it.
        let woken = Arc::new(AtomicBool::new(true));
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

    fn turn(&mut self) -> bool {
        if self.gone.is_some() {
            return false;
        }
        let mut bytes = Vec::new();
        let mut handles = Vec::new();
        let event = match self.woken.swap(false, Ordering::SeqCst) {
            true => Event::Woken,
            false => match self.link.platform().poll(&mut bytes, &mut handles) {
                Some(event) => event,
                None => return false,
            },
        };
        self.gone = self
            .endpoint
            .turn(event, &bytes, &mut handles, &mut self.kept);
        true
    }

    /// The direct channel's end that came, as an endpoint.
    fn direct(&mut self) -> Self {
        let end = self.kept.end.take().expect("an end came");
        Self::over(end.into_endpoint(DIRECT).expect("an end to be"))
    }

    fn write_tile(&self, len: usize, salt: u8) -> Option<()> {
        let mut writer = self.link.take_region(len)?;
        writer.bytes_mut().copy_from_slice(&pattern(len, salt));
        self.link.send(0, &Msg::Tile(writer.into())).unwrap();
        Some(())
    }
}

fn settle(ends: &mut [&mut End]) {
    for _ in 0..100_000 {
        if !ends.iter_mut().fold(false, |any, end| end.turn() | any) {
            return;
        }
    }
    panic!("the ends never settle");
}

fn pattern(len: usize, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(salt))
        .collect()
}

fn read(buffer: &SharedBuffer) -> Vec<u8> {
    let mut bytes = vec![0; buffer.len()];
    assert!(buffer.copy_to(0, &mut bytes));
    bytes
}

/// A host, its two children, and the ends of the direct channel between
/// them.
struct World {
    to_writer: End,
    writer: End,
    to_reader: End,
    reader: End,
}

impl World {
    fn new() -> Self {
        let pair = || {
            let (host, child) = local::pair(None);
            (
                End::over(endpoint::endpoint(host, config(true))),
                End::over(endpoint::endpoint(child, config(false))),
            )
        };
        let (to_writer, writer) = pair();
        let (to_reader, reader) = pair();
        Self {
            to_writer,
            writer,
            to_reader,
            reader,
        }
    }

    fn settle(&mut self, direct: &mut [&mut End]) {
        let mut ends = vec![
            &mut self.to_writer,
            &mut self.writer,
            &mut self.to_reader,
            &mut self.reader,
        ];
        ends.extend(direct.iter_mut().map(|end| &mut **end));
        settle(&mut ends);
    }

    /// A direct channel with each end at its child, as it came.
    fn connect(&mut self, regions: Limits) -> DirectChannel {
        let ends = self
            .to_writer
            .link
            .direct_channel(&self.to_reader.link, regions)
            .unwrap();
        self.to_reader
            .link
            .send(0, &Msg::Connect(ends.reader))
            .unwrap();
        self.to_writer
            .link
            .send(0, &Msg::Connect(ends.writer))
            .unwrap();
        self.settle(&mut []);
        ends.channel
    }

    /// The same, with an endpoint over each: the writer's and the
    /// reader's.
    fn connected(&mut self) -> (End, End, DirectChannel) {
        let channel = self.connect(REGIONS);
        (self.writer.direct(), self.reader.direct(), channel)
    }

    fn all_go_on(&self) -> bool {
        [&self.to_writer, &self.writer, &self.to_reader, &self.reader]
            .iter()
            .all(|end| end.gone.is_none())
    }
}

#[test]
fn what_one_child_writes_the_other_reads_and_the_host_is_in_the_way_of_nothing() {
    let mut world = World::new();
    let (mut writer, mut reader, channel) = world.connected();
    for _ in 0..2 {
        world.to_writer.link.grant_direct(channel, TILE);
    }
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(writer.link.regions(), (2 * TILE, 2 * TILE));
    assert_eq!(reader.endpoint.mapped_regions(), 2);
    let made = |world: &World| world.to_writer.link.platform().created();
    assert_eq!(made(&world), 2);
    let said = |world: &World| {
        world.to_writer.link.platform().written() + world.to_reader.link.platform().written()
    };
    let before = said(&world);

    writer.write_tile(TILE, 1).unwrap();
    writer.link.send(0, &Msg::Text("after".into())).unwrap();
    writer.write_tile(TILE - 7, 2).unwrap();
    assert!(writer.write_tile(1, 3).is_none(), "both are out");
    reader.link.send(0, &Msg::Text("and back".into())).unwrap();
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(writer.kept.texts, ["and back"]);
    assert_eq!(reader.kept.texts, ["after"]);
    let tiles = std::mem::take(&mut reader.kept.tiles);
    assert_eq!(read(&tiles[0]), pattern(TILE, 1));
    assert_eq!(read(&tiles[1]), pattern(TILE - 7, 2));
    // Out till they are read, and then the writer's again.
    assert_eq!(writer.link.regions(), (2 * TILE, 0));
    drop(tiles);
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(writer.link.regions(), (2 * TILE, 2 * TILE));
    // Of all that the host said nothing, and made nothing for it.
    assert_eq!((said(&world), made(&world)), (before, 2));
    assert!(world.all_go_on());
}

#[test]
fn bytes_with_no_region_free_go_in_the_message_and_one_more_is_asked_for() {
    let mut world = World::new();
    let (mut writer, mut reader, _) = world.connected();
    let body = Bytes::from(pattern(TILE, 1));
    writer.link.send(0, &Msg::Body(body.clone())).unwrap();
    assert!(writer.link.platform().written() > TILE, "in the message");
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(writer.link.regions(), (TILE, TILE));
    let written = writer.link.platform().written();
    writer.link.send(0, &Msg::Body(body.clone())).unwrap();
    assert!(writer.link.platform().written() - written < 100);
    // The end that reads the regions has none to write in, and asks
    // nobody for any: what it sends goes in the message.
    let asked = |world: &World| world.reader.link.platform().written();
    let before = asked(&world);
    reader.link.send(0, &Msg::Body(body.clone())).unwrap();
    assert!(reader.link.wait_region(1).is_none());
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(asked(&world), before);
    assert_eq!(reader.kept.bodies, [body.clone(), body.clone()]);
    assert_eq!(writer.kept.bodies, std::slice::from_ref(&body));
    // So does what elsewhere would wait to be pulled, or go in a lane.
    let relayed = Msg::Relayed(body.clone().into());
    for _ in 0..2 {
        writer.link.send(0, &relayed).unwrap();
        writer.link.send_in_lane(0, &relayed, 1).unwrap();
        reader.link.send(0, &relayed).unwrap();
        reader.link.send_in_lane(0, &relayed, 1).unwrap();
    }
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!((reader.kept.bodies.len(), writer.kept.bodies.len()), (6, 5));
    assert!(reader.kept.bodies.iter().all(|got| *got == body));
    assert!(writer.kept.bodies.iter().all(|got| *got == body));
    assert!(world.to_writer.link.platform().created() > 1);
    assert_eq!(world.to_reader.link.platform().created(), 0);
    // Nor does either keep bytes for the other to pull: neither can.
    for end in [&writer, &reader] {
        let getter = Getter::new(Bytes::from_static(b"kept"));
        assert_eq!(
            end.link.send(0, &Msg::Pulled(getter)),
            Err(SendError::Refused)
        );
    }
    world.settle(&mut [&mut writer, &mut reader]);
    assert!(writer.gone.is_none() && reader.gone.is_none() && world.all_go_on());
}

#[test]
fn one_reader_has_a_channel_of_each_of_many_writers() {
    // As a GPU process of each renderer: which channel a region is of, each
    // child is told by a number of its own.
    let mut world = World::new();
    let (mut writer, mut reader, channel) = world.connected();
    let mut second = World::new();
    std::mem::swap(&mut second.to_reader, &mut world.to_reader);
    std::mem::swap(&mut second.reader, &mut world.reader);
    let (mut other, mut others_reader, others) = second.connected();
    for _ in 0..2 {
        second.to_writer.link.grant_direct(others, TILE);
    }
    world.to_writer.link.grant_direct(channel, TILE);
    for _ in 0..3 {
        world.settle(&mut [&mut writer, &mut reader]);
        second.settle(&mut [&mut other, &mut others_reader]);
    }
    assert_eq!(reader.endpoint.mapped_regions(), 1);
    assert_eq!(others_reader.endpoint.mapped_regions(), 2);
    writer.write_tile(TILE, 1).unwrap();
    other.write_tile(TILE, 2).unwrap();
    settle(&mut [&mut reader, &mut others_reader]);
    assert_eq!(read(&reader.kept.tiles[0]), pattern(TILE, 1));
    assert_eq!(read(&others_reader.kept.tiles[0]), pattern(TILE, 2));
}

#[test]
fn what_the_writer_asks_before_the_hosts_thread_opened_it_is_done() {
    let mut world = World::new();
    let ends = world
        .to_writer
        .link
        .direct_channel(&world.to_reader.link, REGIONS)
        .unwrap();
    let (to_writer, to_reader) = (&world.to_writer.link, &world.to_reader.link);
    to_reader.send(0, &Msg::Connect(ends.reader)).unwrap();
    to_writer.send(0, &Msg::Connect(ends.writer)).unwrap();
    // The host's thread, busy, hears of the opening after what the writer
    // says.
    world.to_writer.woken.store(false, Ordering::SeqCst);
    settle(&mut [&mut world.writer]);
    let mut writer = world.writer.direct();
    writer
        .link
        .send(0, &Msg::Body(vec![0; TILE].into()))
        .unwrap();
    assert_eq!(world.to_writer.endpoint.direct_channels(), 0);
    world.settle(&mut [&mut writer]);
    assert_eq!(world.to_writer.link.platform().created(), 1);
}

#[test]
fn a_region_is_the_writers_to_use_only_once_the_reader_has_it() {
    let mut world = World::new();
    let (mut writer, mut reader, channel) = world.connected();
    world.settle(&mut [&mut writer, &mut reader]);
    world.to_writer.link.grant_direct(channel, TILE);
    // The writer has it, and the host has said nothing to the reader.
    settle(&mut [&mut world.to_writer, &mut world.writer, &mut writer]);
    assert_eq!(writer.link.regions(), (TILE, 0));
    assert!(writer.link.take_region(1).is_none());
    assert_eq!(reader.endpoint.mapped_regions(), 0);
    // The reader's host's channel brought it, and its own end has yet to
    // take it.
    settle(&mut [&mut world.to_reader, &mut world.reader]);
    settle(&mut [&mut writer]);
    assert_eq!(writer.link.regions(), (TILE, 0));
    settle(&mut [&mut reader]);
    assert_eq!(reader.endpoint.mapped_regions(), 1);
    settle(&mut [&mut writer]);
    assert_eq!(writer.link.regions(), (TILE, TILE));
}

#[test]
fn regions_that_come_before_there_is_an_endpoint_wait_for_it() {
    let mut world = World::new();
    let channel = world.connect(REGIONS);
    world.to_writer.link.grant_direct(channel, TILE);
    world.settle(&mut []);
    // The writer's end has taken nothing yet: the host was told nothing.
    let mut writer = world.writer.direct();
    world.settle(&mut [&mut writer]);
    assert_eq!(writer.link.regions(), (TILE, 0));
    // And the reader's, which the region came for meanwhile.
    let mut reader = world.reader.direct();
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(writer.link.regions(), (TILE, TILE));
    writer.write_tile(TILE, 9).unwrap();
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(read(&reader.kept.tiles[0]), pattern(TILE, 9));
}

#[test]
fn the_writer_has_no_more_than_the_host_lets_it() {
    let mut world = World::new();
    let (mut writer, mut reader, channel) = world.connected();
    for _ in 0..10 {
        world.to_writer.link.grant_direct(channel, TILE);
        world.to_writer.link.grant_direct(channel, LARGE.len);
    }
    // Longer than any there may be.
    world.to_writer.link.grant_direct(channel, 2 * LARGE.len);
    world.settle(&mut [&mut writer, &mut reader]);
    let all = REGIONS.bytes + LARGE.len * LARGE.count;
    assert_eq!(writer.link.regions(), (all, all));
    // Nor by asking.
    writer
        .link
        .send(0, &Msg::Body(vec![0; 10 * TILE].into()))
        .unwrap();
    for _ in 0..6 {
        writer
            .link
            .send(0, &Msg::Body(vec![0; TILE].into()))
            .unwrap();
    }
    world.settle(&mut [&mut writer, &mut reader]);
    assert_eq!(writer.link.regions(), (all, all));
    assert_eq!(world.to_writer.link.platform().created(), 6);
    assert_eq!(reader.kept.bodies.len(), 7);
    assert!(world.all_go_on());
}

/// The child that writes, as one that isn't ours: a bare end of its host's
/// channel, whose host and whose fellow child are ours.
struct Rogue {
    sender: channel::Sender<Local>,
    to_writer: End,
    to_reader: End,
    reader: End,
    channel: DirectChannel,
}

impl Rogue {
    fn new(regions: Limits) -> Self {
        let mut world = World::new();
        let (host, child) = local::pair(None);
        world.to_writer = End::over(endpoint::endpoint(host, config(true)));
        let (sender, _) = channel::channel(
            child,
            channel::Config {
                destinations: 1,
                may_attach: true,
                peer_may_attach: true,
                queue_limit: MAX_QUEUED_BYTES,
            },
        );
        let ends = world
            .to_writer
            .link
            .direct_channel(&world.to_reader.link, regions)
            .unwrap();
        world
            .to_reader
            .link
            .send(0, &Msg::Connect(ends.reader))
            .unwrap();
        world
            .to_writer
            .link
            .send(0, &Msg::Connect(ends.writer))
            .unwrap();
        let mut rogue = Self {
            sender,
            to_writer: world.to_writer,
            to_reader: world.to_reader,
            reader: world.reader,
            channel: ends.channel,
        };
        rogue.settle();
        rogue
    }

    fn settle(&mut self) {
        settle(&mut [&mut self.to_writer, &mut self.to_reader, &mut self.reader]);
    }

    fn says(&mut self, control: &Control) -> Option<Gone> {
        let mut payload = Vec::new();
        control.encode(&mut payload);
        let _ = self.sender.send(CONTROL_DESTINATION, &payload, Vec::new());
        self.settle();
        assert!(self.to_reader.gone.is_none() && self.reader.gone.is_none());
        self.to_writer.gone
    }

    fn made(&self) -> usize {
        self.to_writer.link.platform().created()
    }

    /// What the host was told of for the reader: a region's telling is
    /// 14 bytes of payload.
    fn told_reader(&self) -> usize {
        self.to_reader.link.platform().written()
    }
}

#[test]
fn a_writer_that_maps_nothing_is_given_no_more() {
    let wanted = Control::DirectWanted {
        len: MIN as u32,
        channel: 0,
    };
    let mut rogue = Rogue::new(Limits {
        bytes: 1 << 30,
        large: Some(LARGE),
    });
    for _ in 0..2 * MAX_UNMAPPED {
        assert_eq!(rogue.says(&wanted), None);
    }
    assert_eq!(rogue.made(), MAX_UNMAPPED);
    // Its videos' are apart.
    for _ in 0..4 {
        let large = Control::DirectWanted {
            len: LARGE.len as u32,
            channel: 0,
        };
        assert_eq!(rogue.says(&large), None);
    }
    assert_eq!(rogue.made(), MAX_UNMAPPED + LARGE.count);
    // One mapped, one more.
    let mapped = Control::DirectMapped {
        number: 3,
        channel: 0,
    };
    let before = rogue.told_reader();
    assert_eq!(rogue.says(&mapped), None);
    assert!(rogue.told_reader() > before, "its reader has it now");
    for _ in 0..3 {
        assert_eq!(rogue.says(&wanted), None);
    }
    assert_eq!(rogue.made(), MAX_UNMAPPED + LARGE.count + 1);
}

#[test]
fn what_the_writer_says_of_a_channel_or_a_region_that_isnt_its_is_a_bad_message() {
    let mapped = |number, channel| Control::DirectMapped { number, channel };
    let bad = |bad| Some(Gone::BadMessage(bad));
    let unknown = |number| bad(BadMessage::UnknownRegion { number });

    // A region it wasn't given, or said it mapped already.
    let mut rogue = Rogue::new(REGIONS);
    let before = rogue.told_reader();
    assert_eq!(rogue.says(&mapped(0, 0)), unknown(0));
    assert_eq!(rogue.told_reader(), before);
    let mut rogue = Rogue::new(REGIONS);
    rogue.to_writer.link.grant_direct(rogue.channel, TILE);
    rogue.settle();
    assert_eq!(rogue.says(&mapped(0, 0)), None);
    let before = rogue.told_reader();
    assert_eq!(rogue.says(&mapped(0, 0)), unknown(0));
    assert_eq!(rogue.told_reader(), before);

    // A channel no host of its made.
    let of_no_channel = [
        Control::DirectWanted {
            len: MIN as u32,
            channel: 1,
        },
        mapped(0, 1),
        Control::DirectClosed { channel: 1 },
        Control::DirectClosed { channel: u32::MAX },
    ];
    for said in of_no_channel {
        let mut rogue = Rogue::new(REGIONS);
        assert_eq!(rogue.says(&said), bad(BadMessage::Rejected), "{said:?}");
        assert_eq!(rogue.made(), 0);
    }

    // One that is over is another matter: it may not have heard.
    let mut rogue = Rogue::new(REGIONS);
    assert_eq!(rogue.to_writer.endpoint.direct_channels(), 1);
    assert_eq!(rogue.says(&Control::DirectClosed { channel: 0 }), None);
    assert_eq!(rogue.to_writer.endpoint.direct_channels(), 0);
    for said in [
        Control::DirectWanted {
            len: MIN as u32,
            channel: 0,
        },
        mapped(0, 0),
        Control::DirectClosed { channel: 0 },
    ] {
        assert_eq!(rogue.says(&said), None, "{said:?}");
    }
    assert_eq!(rogue.made(), 0);

    // And a region is a host's to give, with its handle or without.
    for handles in [0, 1] {
        let mut rogue = Rogue::new(REGIONS);
        let mut payload = Vec::new();
        Control::DirectGranted {
            number: 0,
            len: MIN as u32,
            channel: 0,
            writable: false,
        }
        .encode(&mut payload);
        let region = || local::Handle::Region(Arc::new(HeapMemory::new(MIN)));
        let handles = (0..handles).map(|_| region()).collect();
        rogue
            .sender
            .send(CONTROL_DESTINATION, &payload, handles)
            .unwrap();
        rogue.settle();
        assert!(matches!(rogue.to_writer.gone, Some(Gone::BadMessage(_))));
    }
}

#[test]
fn a_reader_gone_is_given_nothing_more() {
    let mut rogue = Rogue::new(REGIONS);
    rogue.to_writer.link.grant_direct(rogue.channel, TILE);
    rogue.settle();
    // Gone between the two: the writer's mapping goes nowhere.
    rogue.to_reader.link.close();
    settle(&mut [&mut rogue.to_reader]);
    assert!(rogue.to_reader.gone.is_some());
    let said = |rogue: &mut Rogue, control: Control| {
        let mut payload = Vec::new();
        control.encode(&mut payload);
        rogue
            .sender
            .send(CONTROL_DESTINATION, &payload, Vec::new())
            .unwrap();
        settle(&mut [&mut rogue.to_writer]);
        rogue.to_writer.gone
    };
    let before = rogue.told_reader();
    let mapped = Control::DirectMapped {
        number: 0,
        channel: 0,
    };
    assert_eq!(said(&mut rogue, mapped), None);
    let wanted = Control::DirectWanted {
        len: MIN as u32,
        channel: 0,
    };
    assert_eq!(said(&mut rogue, wanted), None);
    assert_eq!((rogue.made(), rogue.told_reader()), (1, before));
    // Another in its place, with an account of its own; the one before is
    // let go of though the writer said nothing.
    let (host, child) = local::pair(None);
    let mut to_another = End::over(endpoint::endpoint(host, config(true)));
    let mut another = End::over(endpoint::endpoint(child, config(false)));
    let ends = rogue
        .to_writer
        .link
        .direct_channel(&to_another.link, REGIONS)
        .unwrap();
    to_another.link.send(0, &Msg::Connect(ends.reader)).unwrap();
    for _ in 0..5 {
        rogue.to_writer.link.grant_direct(ends.channel, TILE);
    }
    settle(&mut [&mut rogue.to_writer, &mut to_another, &mut another]);
    assert_eq!(rogue.to_writer.endpoint.direct_channels(), 1);
    assert_eq!(rogue.made(), 1 + 4, "all it may have, apart from before");
}

/// A channel's end spoken on by hand.
fn raw(platform: Local) -> channel::Sender<Local> {
    channel::channel(
        platform,
        channel::Config {
            destinations: 1,
            may_attach: true,
            peer_may_attach: true,
            queue_limit: MAX_QUEUED_BYTES,
        },
    )
    .0
}

/// Our end that writes, with one region to, and a reader that isn't ours.
fn with_a_rogue_reader() -> (World, End, channel::Sender<Local>) {
    let mut world = World::new();
    let channel = world.connect(REGIONS);
    world.to_writer.link.grant_direct(channel, TILE);
    let mut writer = world.writer.direct();
    let theirs = world.reader.kept.end.take().unwrap();
    let reader = raw(theirs.into_channel().unwrap());
    world.settle(&mut [&mut writer]);
    assert_eq!(writer.link.regions(), (TILE, 0), "till the reader has it");
    (world, writer, reader)
}

/// Our end that reads, with one region to, and a writer that isn't ours.
fn with_a_rogue_writer() -> (Rogue, End, channel::Sender<Local>) {
    let mut rogue = Rogue::new(REGIONS);
    let (mut bytes, mut handles) = (Vec::new(), Vec::new());
    while rogue
        .sender
        .transport()
        .poll(&mut bytes, &mut handles)
        .is_some()
    {}
    let writer = handles.into_iter().find_map(|handle| match handle {
        local::Handle::End(end) => Some(raw(end)),
        _ => None,
    });
    rogue.to_writer.link.grant_direct(rogue.channel, TILE);
    rogue.settle();
    let mapped = Control::DirectMapped {
        number: 0,
        channel: 0,
    };
    assert_eq!(rogue.says(&mapped), None);
    let mut reader = rogue.reader.direct();
    settle(&mut [&mut reader]);
    assert_eq!(reader.endpoint.mapped_regions(), 1);
    (rogue, reader, writer.expect("the writer's end"))
}

fn control(sender: &channel::Sender<Local>, control: &Control) {
    let mut payload = Vec::new();
    control.encode(&mut payload);
    let handles = (0..control.handles())
        .map(|_| local::Handle::Region(Arc::new(HeapMemory::new(MIN))))
        .collect();
    sender.send(CONTROL_DESTINATION, &payload, handles).unwrap();
}

/// A `Msg::Tile` of `TILE` bytes in the region `number`, as the codec
/// writes it: the variant, in a region, which, how long.
fn names(number: u8) -> [u8; 6] {
    assert_eq!(TILE, 1 << 18);
    [2, 1, number, 0x80, 0x80, 0x10]
}

#[test]
fn neither_peer_says_to_the_other_what_only_a_host_or_its_child_does() {
    let every = || {
        let len = MIN as u32;
        [
            Control::Granted {
                number: 1,
                len,
                writable: true,
            },
            Control::Wanted { len },
            Control::LaneGranted {
                number: 1,
                len,
                lane: 1,
            },
            Control::LaneWanted { len, lane: 1 },
            Control::Mapped { number: 0 },
            Control::LaneClosed { lane: 1 },
            Control::Withdrawn { number: 0 },
            Control::PipeOpened { pipe: 1, ring: 0 },
            Control::PipeData { pipe: 1, count: 1 },
            Control::PipeRead { pipe: 1, count: 1 },
            Control::PipeEnded { pipe: 1 },
            Control::PipeClosed { pipe: 1 },
            Control::RingGranted { number: 1, len },
            Control::GetterRead {
                getter: 0,
                pipe: 1,
                ring: 0,
                offset: 0,
                len: 1,
            },
            Control::GetterReleased { getter: 0 },
            Control::DirectGranted {
                number: 1,
                len,
                channel: 0,
                writable: false,
            },
            Control::DirectWanted { len, channel: 0 },
            Control::DirectMapped {
                number: 0,
                channel: 0,
            },
            Control::DirectClosed { channel: 0 },
        ]
    };
    // Nor has either bytes for the other to wait for: ten, to come in a
    // message numbered 0.
    let (mut world, mut writer, reader) = with_a_rogue_reader();
    let pending = [5, 3, 0, 10];
    reader.send(0, &pending, Vec::new()).unwrap();
    world.settle(&mut [&mut writer]);
    let rejected = Some(Gone::BadMessage(BadMessage::Rejected));
    assert_eq!(writer.gone, rejected);
    let (_rogue, mut reader, writer) = with_a_rogue_writer();
    writer.send(0, &pending, Vec::new()).unwrap();
    settle(&mut [&mut reader]);
    assert_eq!(reader.gone, rejected);

    for said in every() {
        let (mut world, mut writer, reader) = with_a_rogue_reader();
        control(&reader, &said);
        world.settle(&mut [&mut writer]);
        assert!(
            matches!(writer.gone, Some(Gone::BadMessage(_))),
            "{said:?} to the writer"
        );
        assert!(world.all_go_on(), "{said:?}");
        assert_eq!(world.to_writer.link.platform().created(), 1);

        let (mut rogue, mut reader, writer) = with_a_rogue_writer();
        control(&writer, &said);
        settle(&mut [&mut reader]);
        assert!(
            matches!(reader.gone, Some(Gone::BadMessage(_))),
            "{said:?} to the reader"
        );
        rogue.settle();
        assert!(rogue.reader.gone.is_none() && rogue.to_reader.gone.is_none());
    }
}

#[test]
fn neither_peer_attaches_a_handle() {
    let text = || {
        // The variant, and the text.
        postcard::to_allocvec(&(1u32, "hello")).unwrap()
    };
    let region = || vec![local::Handle::Region(Arc::new(HeapMemory::new(MIN)))];
    for attached in [false, true] {
        let handles = || if attached { region() } else { Vec::new() };
        let (mut world, mut writer, reader) = with_a_rogue_reader();
        reader.send(0, &text(), handles()).unwrap();
        world.settle(&mut [&mut writer]);
        assert_eq!(writer.gone.is_some(), attached);
        assert_eq!(writer.kept.texts.len(), usize::from(!attached));

        let (_rogue, mut reader, writer) = with_a_rogue_writer();
        writer.send(0, &text(), handles()).unwrap();
        settle(&mut [&mut reader]);
        assert_eq!(reader.gone.is_some(), attached);
        assert_eq!(reader.kept.texts.len(), usize::from(!attached));
    }
}

#[test]
fn what_a_peer_says_of_the_regions_between_them_is_checked() {
    let bad = |bad| Some(Gone::BadMessage(bad));

    // The writer names one the reader has, and one it hasn't.
    let (_rogue, mut reader, writer) = with_a_rogue_writer();
    writer.send(0, &names(0), Vec::new()).unwrap();
    settle(&mut [&mut reader]);
    assert_eq!((reader.gone, reader.kept.tiles.len()), (None, 1));
    writer.send(0, &names(1), Vec::new()).unwrap();
    settle(&mut [&mut reader]);
    assert_eq!(reader.gone, bad(BadMessage::UnknownRegion { number: 1 }));

    // The reader says one is read: once the first time, as it has it now,
    // then as often as it was sent.
    let released = |number| Control::Released(vec![number]);
    let (mut world, mut writer, reader) = with_a_rogue_reader();
    control(&reader, &released(0));
    world.settle(&mut [&mut writer]);
    assert_eq!((writer.gone, writer.link.regions()), (None, (TILE, TILE)));
    writer.write_tile(TILE, 1).unwrap();
    control(&reader, &released(0));
    world.settle(&mut [&mut writer]);
    assert_eq!((writer.gone, writer.link.regions()), (None, (TILE, TILE)));
    control(&reader, &released(0));
    world.settle(&mut [&mut writer]);
    assert!(matches!(writer.gone, Some(Gone::BadMessage(_))));

    // Nor is one free that somebody writes.
    let (mut world, mut writer, reader) = with_a_rogue_reader();
    control(&reader, &released(0));
    world.settle(&mut [&mut writer]);
    let held = writer.link.take_region(TILE).unwrap();
    control(&reader, &released(0));
    world.settle(&mut [&mut writer]);
    assert!(matches!(writer.gone, Some(Gone::BadMessage(_))));
    drop(held);
    assert!(world.all_go_on());
}

#[test]
fn an_end_goes_once_to_the_peer_it_is_for_and_the_readers_first() {
    let mut world = World::new();
    let (to_writer, to_reader) = (&world.to_writer.link, &world.to_reader.link);
    let ends = to_writer.direct_channel(to_reader, REGIONS).unwrap();
    let refused = Err(SendError::Refused);
    // The writer's before the reader's; and then it is spent.
    let writer = Msg::Connect(ends.writer);
    assert_eq!(to_writer.send(0, &writer), refused);
    assert_eq!(to_writer.send(0, &writer), refused);
    // To the other's peer.
    assert_eq!(to_writer.send(0, &Msg::Connect(ends.reader)), refused);
    let ends = to_writer.direct_channel(to_reader, REGIONS).unwrap();
    let reader = Msg::Connect(ends.reader);
    to_reader.send(0, &reader).unwrap();
    assert_eq!(to_reader.send(0, &reader), refused, "it is gone");
    assert_eq!(to_reader.send(0, &Msg::Connect(ends.writer)), refused);
    // Neither is the host's to talk on.
    let ends = to_writer.direct_channel(to_reader, REGIONS).unwrap();
    assert!(ends.writer.into_endpoint(DIRECT).is_none());
    assert!(ends.reader.into_endpoint(DIRECT).is_none());
    // Nor a child's to make, or to send on.
    let (writer, reader) = (&world.writer.link, &world.reader.link);
    assert!(writer.direct_channel(reader, REGIONS).is_none());
    assert!(to_writer.direct_channel(reader, REGIONS).is_none());
    assert!(writer.direct_channel(to_reader, REGIONS).is_none());
    world.connect(REGIONS);
    let end = Msg::Connect(world.writer.kept.end.take().unwrap());
    assert_eq!(world.writer.link.send(0, &end), refused);
    world.settle(&mut []);
    assert!(world.all_go_on());
}

#[test]
fn an_end_is_a_hosts_to_give_and_each_has_a_number_of_its_own() {
    // The variant; the first of the message's handles, and how many; the
    // channel's number; and that it is the writer's.
    let connect = |channel: u8| [0, 0, 1, channel, 1];
    let end = || vec![local::Handle::End(local::pair(None).0)];
    let (host, child) = local::pair(None);
    let mut child = End::over(endpoint::endpoint(child, config(false)));
    let host = raw(host);
    host.send(0, &connect(7), end()).unwrap();
    settle(&mut [&mut child]);
    assert_eq!(child.gone, None);
    let _first = child.kept.end.take().unwrap();
    host.send(0, &connect(8), end()).unwrap();
    settle(&mut [&mut child]);
    assert_eq!(child.gone, None);
    let rejected = Some(Gone::BadMessage(BadMessage::Rejected));
    host.send(0, &connect(7), end()).unwrap();
    settle(&mut [&mut child]);
    assert_eq!(child.gone, rejected);
    // What came with it is no end.
    let (host, child) = local::pair(None);
    let mut child = End::over(endpoint::endpoint(child, config(false)));
    let region = local::Handle::Region(Arc::new(HeapMemory::new(MIN)));
    raw(host).send(0, &connect(0), vec![region]).unwrap();
    settle(&mut [&mut child]);
    assert_eq!(child.gone, rejected);
    // And one a child gives its host.
    let mut rogue = Rogue::new(REGIONS);
    rogue.sender.send(0, &connect(0), Vec::new()).unwrap();
    rogue.settle();
    assert_eq!(rogue.to_writer.gone, rejected);
    assert!(rogue.to_writer.kept.end.is_none());
}

#[test]
fn several_channels_have_each_its_regions_and_its_account() {
    let mut world = World::new();
    let (mut writer, mut reader, channel) = world.connected();
    let (mut another, mut its_reader, its_channel) = world.connected();
    assert_ne!(channel, its_channel);
    for _ in 0..10 {
        world.to_writer.link.grant_direct(channel, TILE);
    }
    world.to_writer.link.grant_direct(its_channel, TILE);
    let mut direct = [&mut writer, &mut reader, &mut another, &mut its_reader];
    world.settle(&mut direct);
    assert_eq!(writer.link.regions(), (REGIONS.bytes, REGIONS.bytes));
    assert_eq!(another.link.regions(), (TILE, TILE));
    another.write_tile(TILE, 5).unwrap();
    writer.write_tile(TILE, 6).unwrap();
    // One over is the other's nothing.
    writer.link.close();
    let mut direct = [&mut writer, &mut reader, &mut another, &mut its_reader];
    world.settle(&mut direct);
    assert_eq!(read(&reader.kept.tiles[0]), pattern(TILE, 6));
    assert_eq!(read(&its_reader.kept.tiles[0]), pattern(TILE, 5));
    assert!(writer.gone.is_some() && reader.gone.is_some());
    assert!(another.gone.is_none() && its_reader.gone.is_none() && world.all_go_on());
    assert_eq!(world.to_writer.endpoint.direct_channels(), 1);
}

#[test]
fn a_channel_over_at_either_end_is_over_at_the_host_and_its_regions_go() {
    // Closed by the one or the other; or its end let go of, with an
    // endpoint or without.
    for how in 0..6 {
        let mut world = World::new();
        let channel = world.connect(REGIONS);
        world.to_writer.link.grant_direct(channel, TILE);
        if how >= 4 {
            let ours = if how == 4 {
                &mut world.writer
            } else {
                &mut world.reader
            };
            ours.kept.end = None;
            world.settle(&mut []);
            if how == 5 {
                let mut writer = world.writer.direct();
                world.settle(&mut [&mut writer]);
                assert_eq!(writer.gone, Some(Gone::PeerClosed));
            }
        } else {
            let (mut writer, mut reader) = (world.writer.direct(), world.reader.direct());
            world.settle(&mut [&mut writer, &mut reader]);
            assert_eq!(world.to_writer.endpoint.direct_channels(), 1);
            match how {
                0 => writer.link.close(),
                1 => reader.link.close(),
                2 => drop(std::mem::replace(&mut writer, unrelated())),
                _ => drop(std::mem::replace(&mut reader, unrelated())),
            }
            world.settle(&mut [&mut writer, &mut reader]);
            // Nothing more is asked of anybody, and the host was told once.
            let told = world.writer.link.platform().written();
            assert!(writer.link.wait_region(TILE).is_none() || how == 2);
            drop((writer, reader));
            assert_eq!(world.writer.link.platform().written(), told, "{how}");
        }
        assert_eq!(world.to_writer.endpoint.direct_channels(), 0, "{how}");
        world.to_writer.link.grant_direct(channel, TILE);
        world.settle(&mut []);
        assert_eq!(world.to_writer.link.platform().created(), 1, "{how}");
        assert!(world.all_go_on(), "{how}");
    }
}

/// An end that has nothing to do with the others.
fn unrelated() -> End {
    let (end, peer) = local::pair(None);
    // Its peer's stays: gone, it would be told so.
    std::mem::forget(peer);
    End::over(endpoint::endpoint(end, config(true)))
}

#[test]
fn a_childs_direct_channels_are_over_once_its_hosts_is() {
    for the_writers in [true, false] {
        for dropped in [true, false] {
            let mut world = World::new();
            let (mut writer, mut reader, _) = world.connected();
            // One more, whose ends nobody made an endpoint of yet.
            world.connect(REGIONS);
            let ours = if the_writers {
                &mut world.writer
            } else {
                &mut world.reader
            };
            let late = ours.kept.end.take().unwrap();
            if dropped {
                drop(std::mem::replace(ours, unrelated()));
            } else {
                ours.link.close();
            }
            world.settle(&mut [&mut writer, &mut reader]);
            let (first, other) = if the_writers {
                (&writer, &reader)
            } else {
                (&reader, &writer)
            };
            assert_eq!(first.gone, Some(Gone::Closed));
            assert_eq!(other.gone, Some(Gone::PeerClosed));
            // The host keeps nothing of them; where it was the reader's,
            // till the writer says its other end is over too.
            assert_eq!(
                world.to_writer.endpoint.direct_channels(),
                usize::from(!the_writers)
            );
            assert!(writer.link.wait_region(1).is_none());
            let mut late = End::over(late.into_endpoint(DIRECT).unwrap());
            settle(&mut [&mut late]);
            assert_eq!(late.gone, Some(Gone::Closed));
        }
    }
}

/// Settles the ends till `done` says something, for one that waits on
/// another thread.
fn settle_till<T>(
    world: &mut World,
    direct: &mut [&mut End],
    done: &mpsc::Receiver<T>,
) -> Option<T> {
    let began = std::time::Instant::now();
    while began.elapsed() < Duration::from_secs(20) {
        world.settle(direct);
        if let Ok(done) = done.recv_timeout(Duration::from_millis(1)) {
            return Some(done);
        }
    }
    None
}

/// Till the child that writes has said more to its host than `before`:
/// whoever waits on another thread asked for a region.
fn asked(world: &World, before: usize) {
    let began = std::time::Instant::now();
    while world.writer.link.platform().written() == before {
        assert!(began.elapsed() < Duration::from_secs(20), "nobody asks");
        std::thread::yield_now();
    }
}

#[test]
fn whoever_waits_for_a_region_has_one_made_or_read_or_is_told_there_is_none() {
    let mut world = World::new();
    let (mut writer, mut reader, _) = world.connected();
    let wait = |link: &Link<Local>, len: usize| {
        let link = link.clone();
        let (told, waited) = mpsc::channel();
        std::thread::spawn(move || {
            // Let go of again before it is said.
            let had = link.wait_region(len).is_some();
            let _ = told.send(had);
        });
        waited
    };
    // One made.
    let waited = wait(&writer.link, TILE);
    let mut direct = [&mut writer, &mut reader];
    assert_eq!(settle_till(&mut world, &mut direct, &waited), Some(true));
    world.settle(&mut [&mut writer, &mut reader]);
    // All there may be out, and then one read.
    while writer.link.regions().0 < REGIONS.bytes {
        let made = wait(&writer.link, TILE);
        let mut direct = [&mut writer, &mut reader];
        assert_eq!(settle_till(&mut world, &mut direct, &made), Some(true));
        writer.write_tile(TILE, 0).unwrap();
    }
    while writer.write_tile(TILE, 0).is_some() {}
    world.settle(&mut [&mut writer, &mut reader]);
    let waited = wait(&writer.link, TILE);
    world.settle(&mut [&mut writer, &mut reader]);
    assert!(waited.recv_timeout(Duration::from_millis(50)).is_err());
    reader.kept.tiles.pop();
    let mut direct = [&mut writer, &mut reader];
    assert_eq!(settle_till(&mut world, &mut direct, &waited), Some(true));
    // One there is never to be.
    assert!(writer.link.wait_region(2 * LARGE.len).is_none());
    // And none any more, with the host gone.
    while writer.write_tile(TILE, 0).is_some() {}
    let waited = wait(&writer.link, TILE);
    world.to_writer.link.close();
    let mut direct = [&mut writer, &mut reader];
    assert_eq!(settle_till(&mut world, &mut direct, &waited), Some(false));
}

#[test]
fn a_region_not_made_for_too_many_yet_to_be_mapped_is_asked_for_again() {
    let mut world = World::new();
    let regions = Limits {
        bytes: 64 * MIN,
        large: None,
    };
    let channel = world.connect(regions);
    for _ in 0..MAX_UNMAPPED {
        world.to_writer.link.grant_direct(channel, MIN);
    }
    world.settle(&mut []);
    let direct = DirectConfig { regions, ..DIRECT };
    let end = |end: &mut End| {
        let came = end.kept.end.take().unwrap();
        End::over(came.into_endpoint(direct).unwrap())
    };
    let (mut writer, mut reader) = (end(&mut world.writer), end(&mut world.reader));
    // None of them mapped, the host makes no more.
    let link = writer.link.clone();
    let (told, waited) = mpsc::channel();
    let before = world.writer.link.platform().written();
    std::thread::spawn(move || {
        let had = link.wait_region(TILE).is_some();
        let _ = told.send(had);
    });
    asked(&world, before);
    world.settle(&mut []);
    let made = |world: &World| world.to_writer.link.platform().created();
    assert_eq!(made(&world), MAX_UNMAPPED);
    // Each that comes is too short, and one more is asked for.
    let mut ends = [&mut writer, &mut reader];
    assert_eq!(settle_till(&mut world, &mut ends, &waited), Some(true));
    assert!(made(&world) > MAX_UNMAPPED);
    assert!(world.all_go_on());
}

#[test]
fn an_end_whose_limits_arent_the_hosts_is_closed_and_waits_for_nothing() {
    let mut world = World::new();
    let channel = world.connect(REGIONS);
    let end = world.writer.kept.end.take().unwrap();
    let config = DirectConfig {
        regions: Limits {
            bytes: TILE,
            large: None,
        },
        ..DIRECT
    };
    let mut writer = End::over(end.into_endpoint(config).unwrap());
    for _ in 0..2 {
        world.to_writer.link.grant_direct(channel, TILE);
    }
    world.settle(&mut [&mut writer]);
    assert_eq!(writer.gone, Some(Gone::Closed));
    assert!(writer.link.wait_region(TILE).is_none());
    assert_eq!(world.to_writer.endpoint.direct_channels(), 0);
    assert!(world.all_go_on());
}

#[test]
fn a_region_long_enough_and_not_read_yet_is_waited_for_and_not_asked_for_again() {
    let mut world = World::new();
    let (mut writer, mut reader, channel) = world.connected();
    for len in [TILE, MIN] {
        world.to_writer.link.grant_direct(channel, len);
    }
    world.settle(&mut [&mut writer, &mut reader]);
    writer.write_tile(TILE, 0).unwrap();
    world.settle(&mut [&mut writer, &mut reader]);
    let long = reader.kept.tiles.pop().unwrap();
    let link = writer.link.clone();
    let (told, waited) = mpsc::channel();
    let before = world.writer.link.platform().written();
    std::thread::spawn(move || {
        let had = link.wait_region(TILE).is_some();
        let _ = told.send(had);
    });
    // Asked for once: one is made, and is out till the reader has it.
    asked(&world, before);
    let made = |world: &World| world.to_writer.link.platform().created();
    // The writer isn't turned: what is made meanwhile isn't its yet.
    settle(&mut [&mut world.to_writer]);
    assert_eq!(made(&world), 3);
    // Another too short comes free, again and again, and wakes whoever
    // waits each time.
    for _ in 0..200 {
        writer.link.take_region(MIN);
        std::thread::sleep(Duration::from_micros(50));
        settle(&mut [&mut world.to_writer]);
    }
    assert!(waited.try_recv().is_err());
    assert_eq!(made(&world), 3, "asked for with one on its way");
    drop(long);
    let mut direct = [&mut writer, &mut reader];
    assert_eq!(settle_till(&mut world, &mut direct, &waited), Some(true));
    assert_eq!(made(&world), 3);
    assert!(world.all_go_on());
}
