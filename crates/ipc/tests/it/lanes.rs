//! Lanes over the platform within one process: what one peer of a host
//! writes for one other peer of the host's goes in a region those two
//! map and the host hands on by its number; what is for anybody else is
//! copied by the host; a region is one reader's for as long as it is, and
//! nobody's after; and a peer that isn't ours gets nothing by saying
//! otherwise.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES, Transport};
use ipc::core::control::{CONTROL_DESTINATION, Control};
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Config, Endpoint, Event, Handler, LargeRegions, Link, Received};
use ipc::local::{self, Local};
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

const KIB: usize = 1 << 10;
const TILE: usize = 256 * KIB;
const LANE: u32 = 7;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tile {
    name: u32,
    pixels: SharedBuffer,
}

#[derive(Default)]
struct Tiles(Vec<Tile>);

impl Handler<Local> for Tiles {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        self.0.push(message.decode()?);
        Ok(())
    }
}

fn config(host: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: host,
        peer_may_attach: !host,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: !host,
        region_limit: 4 * TILE,
        ring_limit: 4 * TILE,
        ring_spare: 4 * TILE,
        pulled_ring_limit: 4 * TILE,
        pulled_ring_spare: 4 * TILE,
        peer_region_limit: 4 * TILE,
        large_regions: None,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

struct End {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    tiles: Tiles,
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
            tiles: Tiles::default(),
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
            .turn(event, &bytes, &mut handles, &mut self.tiles);
        true
    }
}

/// A host with three children: one that writes, and two that read.
struct World {
    /// The host's ends, to each child, and the children's.
    to_writer: End,
    writer: End,
    to_reader: End,
    reader: End,
    to_other: End,
    other: End,
}

impl World {
    fn new() -> Self {
        let pair = || {
            let (host, child) = local::pair(None);
            (End::new(host, config(true)), End::new(child, config(false)))
        };
        let (to_writer, writer) = pair();
        let (to_reader, reader) = pair();
        let (to_other, other) = pair();
        Self {
            to_writer,
            writer,
            to_reader,
            reader,
            to_other,
            other,
        }
    }

    fn settle(&mut self) {
        let mut turns = 0;
        loop {
            let ends = [
                &mut self.to_writer,
                &mut self.writer,
                &mut self.to_reader,
                &mut self.reader,
                &mut self.to_other,
                &mut self.other,
            ];
            if !ends.into_iter().fold(false, |any, end| end.turn() | any) {
                break;
            }
            turns += 1;
            assert!(turns < 100_000, "the ends never settle");
        }
    }

    /// The world with the lane from the writer to the reader open, and a
    /// region of a tile's length in it.
    fn with_lane() -> Self {
        let mut world = Self::new();
        world.to_writer.link.open_lane(LANE, &world.to_reader.link);
        world.settle();
        // The first has no region of the lane: it asks for one.
        world.post(0, TILE, LANE);
        let tile = world.to_writer.tiles.0.pop().unwrap();
        assert_eq!(read(&tile.pixels), pattern(TILE, 0));
        drop(tile);
        world.settle();
        assert_eq!(world.writer.link.lane_regions(LANE), (TILE, TILE));
        world
    }

    /// The writer sends a tile of `len` bytes in `lane`, which reaches
    /// the host.
    fn post(&mut self, name: u32, len: usize, lane: u32) {
        let tile = Tile {
            name,
            pixels: Bytes::from(pattern(len, name as u8)).into(),
        };
        self.writer.link.send_in_lane(0, &tile, lane).unwrap();
        self.settle();
    }

    /// The host hands the tile the writer sent on to the reader (or the
    /// other reader), who reads it: what the host wrote of its own to do
    /// it, the regions it made for it, and the tile as its reader has it.
    fn hand_on(&mut self, other: bool) -> (usize, usize, Tile) {
        let tile = self
            .to_writer
            .tiles
            .0
            .pop()
            .expect("a tile from the writer");
        let to = if other {
            &self.to_other
        } else {
            &self.to_reader
        };
        let before = (to.link.platform().written(), to.link.platform().created());
        to.link.send(0, &tile).unwrap();
        let after = (to.link.platform().written(), to.link.platform().created());
        drop(tile);
        self.settle();
        let reader = if other {
            &mut self.other
        } else {
            &mut self.reader
        };
        let tile = reader.tiles.0.pop().expect("a tile for the reader");
        (after.0 - before.0, after.1 - before.1, tile)
    }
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

#[test]
fn what_is_written_in_a_lane_reaches_its_reader_with_no_copy_by_the_host() {
    let mut world = World::with_lane();
    let host_regions = world.to_reader.link.regions();
    world.post(1, TILE, LANE);
    // Out till its reader read it.
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, 0));
    let (written, created, tile) = world.hand_on(false);
    assert_eq!(read(&tile.pixels), pattern(TILE, 1));
    assert_eq!(tile.name, 1);
    // The host wrote the message, and none of the tile: not in the
    // message, and not in a region of its own to the reader.
    assert!(written < 100, "{written} bytes written by the host");
    assert_eq!(created, 0);
    assert_eq!(world.to_reader.link.regions(), host_regions);
    // The reader still reads: the writer doesn't write it again.
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, 0));
    world.post(2, TILE, LANE);
    assert_eq!(
        read(&tile.pixels),
        pattern(TILE, 1),
        "written under a reader"
    );
    // The second went as bytes of no lane, and is copied on; the lane
    // has one more region for the next.
    assert_eq!(world.writer.link.lane_regions(LANE), (2 * TILE, TILE));
    drop(tile);
    world.settle();
    assert_eq!(world.writer.link.lane_regions(LANE), (2 * TILE, 2 * TILE));
    let (_, created, tile) = world.hand_on(false);
    assert_eq!((created, read(&tile.pixels)), (1, pattern(TILE, 2)));
    drop(tile);
    // The lane's regions hold the next two.
    world.post(3, TILE, LANE);
    world.post(4, 100 * KIB, LANE);
    assert_eq!(world.writer.link.lane_regions(LANE), (2 * TILE, 0));
    let (written, _, four) = world.hand_on(false);
    let (also_written, _, three) = world.hand_on(false);
    assert!(written < 100 && also_written < 100);
    assert_eq!(read(&three.pixels), pattern(TILE, 3));
    assert_eq!(read(&four.pixels), pattern(100 * KIB, 4));
    let gone = [
        &world.to_writer,
        &world.writer,
        &world.to_reader,
        &world.reader,
    ];
    assert!(gone.iter().all(|end| end.gone.is_none()));
}

#[test]
fn what_is_written_in_a_lane_is_copied_for_anyone_but_its_reader() {
    let mut world = World::with_lane();
    // The other reader has a lane of its own from the writer, whose
    // region has the number there that the first lane's has with its
    // reader: a number alone doesn't say which region.
    world
        .to_writer
        .link
        .open_lane(LANE + 1, &world.to_other.link);
    world.settle();
    world.post(8, TILE, LANE + 1);
    world.to_writer.tiles.0.clear();
    world.settle();
    world.post(9, TILE, LANE + 1);
    world.to_writer.tiles.0.clear();
    world.settle();
    assert_eq!(world.writer.link.lane_regions(LANE + 1), (TILE, TILE));
    world.post(1, TILE, LANE);
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, 0));
    let mapped = world.other.endpoint.mapped_regions();
    let (written, created, tile) = world.hand_on(true);
    assert_eq!(read(&tile.pixels), pattern(TILE, 1));
    // In a region the host made for this reader, which is told of it:
    // the lane's is none of its.
    assert!(written < 200, "{written} bytes written by the host");
    assert_eq!(created, 1);
    assert_eq!(world.other.endpoint.mapped_regions(), mapped + 1);
    assert_eq!(world.to_other.link.regions(), (TILE, 0));
    // Copied: the lane's region is the writer's again though the tile is
    // still read.
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, TILE));
    world.post(2, TILE, LANE);
    assert_eq!(read(&tile.pixels), pattern(TILE, 1));
    drop(tile);
    world.settle();
    assert_eq!(world.to_other.link.regions(), (TILE, TILE));
    assert!(world.to_other.gone.is_none() && world.other.gone.is_none());
}

#[test]
fn bytes_of_no_lane_and_of_a_lane_that_isnt_open_are_copied_on() {
    let mut world = World::with_lane();
    // A lane nobody opened: no region is made for it, however often it is
    // asked for.
    for name in 1..4 {
        world.post(name, TILE, LANE + 1);
        assert_eq!(world.writer.link.lane_regions(LANE + 1), (0, 0));
        let (_, _, tile) = world.hand_on(false);
        assert_eq!(read(&tile.pixels), pattern(TILE, name as u8));
    }
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, TILE));
    // Too short for a region: in the message, whatever its lane.
    world.post(9, 64 * KIB - 1, LANE);
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, TILE));
    let (written, _, tile) = world.hand_on(false);
    assert!(written >= 64 * KIB - 1);
    assert_eq!(read(&tile.pixels), pattern(64 * KIB - 1, 9));
    assert!(world.to_writer.gone.is_none() && world.writer.gone.is_none());
}

#[test]
fn a_lanes_regions_count_with_what_the_host_makes_for_the_writer() {
    let mut world = World::with_lane();
    // Four tiles' in all, of which the lane has one and one is of no
    // lane (what the lane had no region for went there): two more, and
    // then none of either kind.
    assert_eq!(world.writer.link.regions(), (TILE, TILE));
    for name in 1..=8 {
        world.post(name, TILE, LANE);
    }
    assert_eq!(world.writer.link.lane_regions(LANE), (3 * TILE, 0));
    assert_eq!(world.writer.link.regions(), (TILE, 0));
    assert_eq!(world.to_writer.endpoint.mapped_regions(), 4);
    world.to_writer.link.grant_to_peer(TILE);
    world.settle();
    assert_eq!(world.writer.link.regions(), (TILE, 0));
    assert_eq!(world.to_writer.endpoint.mapped_regions(), 4);
    // Closed, they are the writer's to have again.
    world.to_writer.tiles.0.clear();
    world.to_writer.link.close_lane(LANE);
    world.settle();
    assert_eq!(world.to_writer.endpoint.mapped_regions(), 1);
    for _ in 0..4 {
        world.to_writer.link.grant_to_peer(TILE);
    }
    world.settle();
    assert_eq!(world.writer.link.regions(), (4 * TILE, 4 * TILE));
    assert!(world.to_writer.gone.is_none() && world.writer.gone.is_none());
}

#[test]
fn a_lane_that_is_closed_is_nobodys() {
    let mut world = World::with_lane();
    world.post(1, TILE, LANE);
    let (_, _, tile) = world.hand_on(false);
    world.post(2, TILE, LANE);
    world.settle();
    assert_eq!(world.writer.link.lane_regions(LANE), (2 * TILE, TILE));
    let mapped = world.reader.endpoint.mapped_regions();
    // The lane's two, and one of no lane.
    assert_eq!(world.to_writer.endpoint.mapped_regions(), 3);

    world.to_writer.link.close_lane(LANE);
    world.settle();
    // The reader maps none of them after, but for what it still reads;
    // the writer keeps the one that is read till it is told it was.
    assert_eq!(world.reader.endpoint.mapped_regions(), mapped - 2);
    assert_eq!(read(&tile.pixels), pattern(TILE, 1));
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, 0));
    assert_eq!(world.to_writer.endpoint.mapped_regions(), 1);
    drop(tile);
    world.settle();
    assert_eq!(world.writer.link.lane_regions(LANE), (0, 0));
    // What the writer sends in it now goes as bytes of no lane, and no
    // region is made for it again: not for a lane opened by its number
    // either, or by a lower one (a lane's number is used once).
    world.to_writer.tiles.0.clear();
    world.to_writer.link.open_lane(LANE, &world.to_other.link);
    world
        .to_writer
        .link
        .open_lane(LANE - 1, &world.to_other.link);
    world.post(3, TILE, LANE);
    world.post(4, TILE, LANE - 1);
    world.post(4, TILE, LANE);
    assert_eq!(world.writer.link.lane_regions(LANE), (0, 0));
    assert_eq!(world.writer.link.lane_regions(LANE - 1), (0, 0));
    let (_, created, tile) = world.hand_on(true);
    assert_eq!((created, read(&tile.pixels)), (1, pattern(TILE, 4)));
    // Closing it again, or one that never was, is nothing.
    world.to_writer.link.close_lane(LANE);
    world.to_writer.link.close_lane(LANE + 5);
    world.settle();
    let ends = [
        &world.to_writer,
        &world.writer,
        &world.to_reader,
        &world.reader,
    ];
    assert!(ends.iter().all(|end| end.gone.is_none()));
}

#[test]
fn a_lane_is_closed_under_a_message_that_names_its_region() {
    let mut world = World::with_lane();
    // The writer's message is on its way when the host closes the lane:
    // the host still reads it, and copies it for whoever it is for.
    let tile = Tile {
        name: 1,
        pixels: Bytes::from(pattern(TILE, 1)).into(),
    };
    world.writer.link.send_in_lane(0, &tile, LANE).unwrap();
    world.to_writer.link.close_lane(LANE);
    world.settle();
    let (written, created, tile) = world.hand_on(false);
    assert_eq!(read(&tile.pixels), pattern(TILE, 1));
    assert!(written < 200);
    assert_eq!(
        created, 1,
        "copied: the lane's region is the reader's no more"
    );
    assert_eq!(world.writer.link.lane_regions(LANE), (0, 0));
    assert!(world.to_writer.gone.is_none() && world.writer.gone.is_none());
    assert!(world.to_reader.gone.is_none() && world.reader.gone.is_none());
}

#[test]
fn a_reader_that_goes_leaves_the_writer_its_regions_and_a_writer_the_reader_none() {
    let mut world = World::with_lane();
    world.post(1, TILE, LANE);
    let (_, _, tile) = world.hand_on(false);
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, 0));
    // The reader's channel ends with the tile unread.
    world.reader.link.close();
    world.settle();
    assert!(world.to_reader.gone.is_some());
    assert_eq!(world.writer.link.lane_regions(LANE), (TILE, TILE));
    drop(tile);
    // What the writer sends in the lane till it is closed is copied for
    // whoever it is for.
    world.post(2, TILE, LANE);
    let (_, created, tile) = world.hand_on(true);
    assert_eq!((created, read(&tile.pixels)), (1, pattern(TILE, 2)));
    drop(tile);
    assert!(world.to_writer.gone.is_none() && world.writer.gone.is_none());

    // And a writer that goes: its reader maps none of its regions after.
    let mut world = World::with_lane();
    let mapped = world.reader.endpoint.mapped_regions();
    world.post(1, TILE, LANE);
    let (_, _, tile) = world.hand_on(false);
    world.writer.link.close();
    world.settle();
    assert!(world.to_writer.gone.is_some());
    assert_eq!(world.reader.endpoint.mapped_regions(), mapped - 1);
    assert_eq!(read(&tile.pixels), pattern(TILE, 1));
    drop(tile);
    world.settle();
    assert!(world.to_reader.gone.is_none() && world.reader.gone.is_none());
}

/// A child's end that isn't ours, for a host that is.
fn rogue(to: Local) -> channel::Sender<Local> {
    channel::channel(
        to,
        channel::Config {
            destinations: 1,
            may_attach: false,
            peer_may_attach: true,
            queue_limit: MAX_QUEUED_BYTES,
        },
    )
    .0
}

fn control(sender: &channel::Sender<Local>, control: &Control) {
    let mut payload = Vec::new();
    control.encode(&mut payload);
    sender.send(CONTROL_DESTINATION, &payload, vec![]).unwrap();
}

/// A host with a writer that isn't ours and a reader that is, with the
/// lane open.
fn rogue_writer() -> (End, channel::Sender<Local>, End, End) {
    let (host, child) = local::pair(None);
    let host_config = Config {
        large_regions: Some(LargeRegions {
            len: 8 * TILE,
            count: 2,
        }),
        ..config(true)
    };
    let to_writer = End::new(host, host_config);
    let writer = rogue(child);
    let (host, child_end) = local::pair(None);
    let (to_reader, reader) = (
        End::new(host, config(true)),
        End::new(child_end, config(false)),
    );
    to_writer.link.open_lane(LANE, &to_reader.link);
    (to_writer, writer, to_reader, reader)
}

fn turn_all(ends: &mut [&mut End]) {
    let mut turns = 0;
    while ends.iter_mut().fold(false, |any, end| end.turn() | any) {
        turns += 1;
        assert!(turns < 100_000);
    }
}

/// A tile as a child's message names it in the region `number`: what
/// the channel's codec writes for one.
fn names(name: u8, number: u8) -> Vec<u8> {
    // The name; in a region (not in the message); which; `TILE` bytes.
    vec![name, 1, number, 0x80, 0x80, 0x10]
}

#[test]
fn a_region_named_again_while_its_reader_reads_is_copied() {
    let (mut to_writer, writer, mut to_reader, mut reader) = rogue_writer();
    let wanted = Control::LaneWanted {
        len: TILE as u32,
        lane: LANE,
    };
    control(&writer, &wanted);
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    control(&writer, &Control::Mapped { number: 0 });
    // Twice in a row, by a writer that didn't wait to be told it was
    // read: the second isn't handed on by the region the first's reader
    // still has (the writer would be told it was read as the first of
    // the two let go, with the other still reading).
    writer.send(0, &names(1, 0), vec![]).unwrap();
    writer.send(0, &names(2, 0), vec![]).unwrap();
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    let created = to_reader.link.platform().created();
    // This channel's count: the process's is every test's that relays
    // meanwhile.
    let relayed = to_reader.link.relayed();
    for tile in to_writer.tiles.0.drain(..) {
        to_reader.link.send(0, &tile).unwrap();
    }
    assert_eq!(to_reader.link.platform().created(), created + 1);
    assert_eq!(to_reader.link.relayed() - relayed, 1);
    // The host's channel to the writer relays nothing.
    assert_eq!(to_writer.link.relayed(), 0);
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(reader.tiles.0.len(), 2);
    assert_eq!(to_reader.link.regions(), (TILE, 0));
    reader.tiles.0.clear();
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(to_reader.link.regions(), (TILE, TILE));
    assert_eq!(
        (to_writer.gone, to_reader.gone, reader.gone),
        (None, None, None)
    );
    // Read, it is handed on by its number again.
    writer.send(0, &names(3, 0), vec![]).unwrap();
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    let tile = to_writer.tiles.0.pop().unwrap();
    to_reader.link.send(0, &tile).unwrap();
    assert_eq!(to_reader.link.platform().created(), created + 1);
    assert_eq!(to_reader.link.regions(), (TILE, TILE));
}

#[test]
fn a_child_is_asked_for_no_region_and_told_of_none_mapped() {
    // What only a child says, said by a host that isn't ours.
    for said in [
        Control::LaneWanted {
            len: TILE as u32,
            lane: LANE,
        },
        Control::Mapped { number: 0 },
    ] {
        let (host, child) = local::pair(None);
        let host = rogue_host(host);
        let mut child = End::new(child, config(false));
        control(&host, &said);
        while child.turn() {}
        assert_eq!(child.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
    }
    // A region that isn't there taken away.
    let (host, child) = local::pair(None);
    let host = rogue_host(host);
    let mut child = End::new(child, config(false));
    control(&host, &Control::Withdrawn { number: 4 });
    while child.turn() {}
    let unknown = BadMessage::UnknownRegion { number: 4 };
    assert_eq!(child.gone, Some(Gone::BadMessage(unknown)));
    // A lane closed that it never had a region of: answered, and nothing
    // else.
    let (host, child) = local::pair(None);
    let host = rogue_host(host);
    let mut child = End::new(child, config(false));
    control(&host, &Control::LaneClosed { lane: 3 });
    while child.turn() {}
    assert_eq!(child.gone, None);
}

fn rogue_host(to: Local) -> channel::Sender<Local> {
    channel::channel(
        to,
        channel::Config {
            destinations: 1,
            may_attach: true,
            peer_may_attach: false,
            queue_limit: MAX_QUEUED_BYTES,
        },
    )
    .0
}

#[test]
fn a_reader_is_handed_a_region_only_once_its_writer_said_it_mapped_it() {
    let (mut to_writer, writer, mut to_reader, mut reader) = rogue_writer();
    let wanted = Control::LaneWanted {
        len: TILE as u32,
        lane: LANE,
    };
    control(&writer, &wanted);
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(to_writer.endpoint.mapped_regions(), 1);
    assert_eq!(
        reader.endpoint.mapped_regions(),
        0,
        "not mapped by its writer yet"
    );
    control(&writer, &Control::Mapped { number: 0 });
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(reader.endpoint.mapped_regions(), 1);
    assert_eq!(to_writer.gone, None);
    // Said twice: the second is of no region that waits for it.
    control(&writer, &Control::Mapped { number: 0 });
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(to_writer.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
    assert_eq!(reader.gone, None);
    // Its regions are the reader's no more.
    assert_eq!(reader.endpoint.mapped_regions(), 0);
}

#[test]
fn a_writer_that_isnt_ours_gets_nothing_by_what_it_says() {
    // A region that was never made.
    let (mut to_writer, writer, _to_reader, _reader) = rogue_writer();
    control(&writer, &Control::Mapped { number: 3 });
    while to_writer.turn() {}
    let unknown = BadMessage::UnknownRegion { number: 3 };
    assert_eq!(to_writer.gone, Some(Gone::BadMessage(unknown)));

    // A lane said closed that the host didn't close.
    let (mut to_writer, writer, _to_reader, _reader) = rogue_writer();
    control(&writer, &Control::LaneClosed { lane: LANE });
    while to_writer.turn() {}
    assert_eq!(to_writer.gone, Some(Gone::BadMessage(BadMessage::Rejected)));

    // What only the host says.
    for said in [
        Control::Withdrawn { number: 0 },
        Control::LaneGranted {
            number: 0,
            len: TILE as u32,
            lane: LANE,
        },
    ] {
        let (mut to_writer, writer, _to_reader, _reader) = rogue_writer();
        control(&writer, &said);
        while to_writer.turn() {}
        assert_eq!(to_writer.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
    }

    // A lane that isn't open, and more than the host makes for it (a large
    // region, which it may have for what isn't a lane's): asked for, and
    // not made.
    let (mut to_writer, writer, _to_reader, _reader) = rogue_writer();
    for (len, lane) in [
        (TILE, LANE + 1),
        (8 * TILE, LANE),
        (u32::MAX as usize, LANE),
    ] {
        let len = len as u32;
        control(&writer, &Control::LaneWanted { len, lane });
    }
    while to_writer.turn() {}
    assert_eq!(to_writer.endpoint.mapped_regions(), 0);
    for _ in 0..6 {
        let len = TILE as u32;
        control(&writer, &Control::LaneWanted { len, lane: LANE });
    }
    while to_writer.turn() {}
    assert_eq!(to_writer.endpoint.mapped_regions(), 4);
    assert_eq!(to_writer.gone, None);
}

#[test]
fn a_writer_has_no_more_than_sixteen_regions_it_hasnt_said_it_mapped() {
    // A host that would grant far more by their bytes.
    let (host, child) = local::pair(None);
    let host_config = Config {
        peer_region_limit: 64 * TILE,
        large_regions: None,
        ..config(true)
    };
    let mut to_writer = End::new(host, host_config);
    let (host, child_end) = local::pair(None);
    let (mut to_reader, mut reader) = (
        End::new(host, config(true)),
        End::new(child_end, config(false)),
    );
    to_writer.link.open_lane(LANE, &to_reader.link);
    // What the writer says, framed by a channel of its own and written
    // to the host's together: read in one turn, as a socket's are.
    let (framed, written) = local::pair(None);
    let writer = rogue(framed);
    let say = |times: usize, said: &Control| {
        for _ in 0..times {
            control(&writer, said);
        }
        let mut packets = Vec::new();
        let mut handles = Vec::new();
        while let Some(event) = written.poll(&mut packets, &mut handles) {
            assert!(matches!(event, Event::Read));
        }
        assert_eq!(child.write(&packets, &mut Vec::new()), Ok(packets.len()));
    };
    let wanted = Control::LaneWanted {
        len: 64 * KIB as u32,
        lane: LANE,
    };
    say(20, &wanted);
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(to_writer.endpoint.mapped_regions(), 16);
    // Asked for again, in another turn: no more.
    say(4, &wanted);
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(to_writer.endpoint.mapped_regions(), 16);
    // Each it says it mapped (and its reader is handed) makes room for one
    // more.
    say(1, &Control::Mapped { number: 0 });
    say(1, &Control::Mapped { number: 1 });
    say(4, &wanted);
    turn_all(&mut [&mut to_writer, &mut to_reader, &mut reader]);
    assert_eq!(to_writer.endpoint.mapped_regions(), 18);
    assert_eq!(reader.endpoint.mapped_regions(), 2);
    assert_eq!(
        (to_writer.gone, to_reader.gone, reader.gone),
        (None, None, None)
    );
}

#[test]
fn a_reader_that_isnt_ours_frees_no_region_it_wasnt_sent() {
    // The lane's region, told to a reader that isn't ours.
    let mut world = World::with_lane();
    let (host, child) = local::pair(None);
    let mut to_rogue = End::new(host, config(true));
    let reader = rogue(child);
    world.to_writer.link.open_lane(LANE + 1, &to_rogue.link);
    world.settle();
    world.post(1, TILE, LANE + 1);
    world.to_writer.tiles.0.clear();
    turn_all(&mut [&mut world.to_writer, &mut world.writer, &mut to_rogue]);
    assert_eq!(world.writer.link.lane_regions(LANE + 1), (TILE, TILE));
    // Said read with no message having named it: the writer would write
    // under whoever read it.
    control(&reader, &Control::Released(vec![0]));
    while to_rogue.turn() {}
    let not_out = BadMessage::RegionNotOut { number: 0 };
    assert_eq!(to_rogue.gone, Some(Gone::BadMessage(not_out)));

    // And said read twice.
    let mut world = World::with_lane();
    let (host, child) = local::pair(None);
    let mut to_rogue = End::new(host, config(true));
    let reader = rogue(child);
    world.to_writer.link.open_lane(LANE + 1, &to_rogue.link);
    world.settle();
    world.post(1, TILE, LANE + 1);
    world.to_writer.tiles.0.clear();
    turn_all(&mut [&mut world.to_writer, &mut world.writer, &mut to_rogue]);
    world.post(2, TILE, LANE + 1);
    let tile = world.to_writer.tiles.0.pop().unwrap();
    to_rogue.link.send(0, &tile).unwrap();
    drop(tile);
    assert_eq!(world.writer.link.lane_regions(LANE + 1), (TILE, 0));
    control(&reader, &Control::Released(vec![0]));
    turn_all(&mut [&mut world.to_writer, &mut world.writer, &mut to_rogue]);
    assert_eq!(to_rogue.gone, None);
    assert_eq!(world.writer.link.lane_regions(LANE + 1), (TILE, TILE));
    control(&reader, &Control::Released(vec![0]));
    while to_rogue.turn() {}
    assert_eq!(to_rogue.gone, Some(Gone::BadMessage(not_out)));
}
