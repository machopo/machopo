//! What the fuzzer runs on a direct channel (`fuzz/fuzz_targets/direct.rs`
//! includes this file): a host, a child of ours, and a child that sends
//! whatever the input says, to the host and to the one of ours, while the
//! host gives the channel regions and ours writes or reads. Each input
//! runs twice: the input's child has the end that writes the regions, and
//! the one that reads them. Whatever it says, nothing panics or reads
//! outside a region (the fuzzer runs with ASan), our child's channel to
//! the host goes on, no handle comes to our child over the direct channel,
//! what the host makes and what our child has stay within the limits, and
//! once a channel is over nothing more is handed up. The tests here replay
//! `fuzz/regressions/direct/`.

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::control::{CONTROL_DESTINATION, Control};
use ipc::core::frame::BadMessage;
use ipc::core::region::{HeapMemory, MIN_REGION_LEN};
use ipc::data_pipe::Consumer;
use ipc::endpoint::{
    self, Config, DirectConfig, DirectEnd, Endpoint, Event, Handler, LargeRegions, Limits, Link,
    Received,
};
use ipc::file::ReadOnlyFile;
use ipc::getter::Getter;
use ipc::local::{self, Local};
use ipc::platform_handle::PlatformHandle;
use ipc::relay_bytes::RelayBytes;
use ipc::shared_buffer::SharedBuffer;
use serde::{Deserialize, Serialize};

const LARGE: LargeRegions = LargeRegions {
    len: 8 * MIN_REGION_LEN,
    count: 2,
};

const REGIONS: Limits = Limits {
    bytes: 4 * MIN_REGION_LEN,
    large: Some(LARGE),
};

/// The most regions there can be: the shortest, and the large ones.
const MOST: usize = 4 + LARGE.count;

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    Connect(DirectEnd<Local>),
    Text(String),
    Tile(SharedBuffer),
    Body(Bytes),
    Relayed(RelayBytes),
    Many(Vec<Self>),
    // What nobody sends on a direct channel, whatever is written for one.
    Pulled(Getter),
    Piped(Consumer),
    Plain(ChannelEnd<Local>),
    Handed(PlatformHandle),
    Opened(ReadOnlyFile),
}

/// What an end of ours was handed.
#[derive(Default)]
struct Kept {
    /// It is over the direct channel, not the host's.
    direct: bool,
    end: Option<DirectEnd<Local>>,
    tiles: Vec<SharedBuffer>,
    handed_up: usize,
}

impl Kept {
    fn keep(&mut self, msg: Msg) {
        match msg {
            Msg::Connect(end) => {
                assert!(!self.direct, "a direct channel's end over another");
                self.end = Some(end);
            }
            Msg::Tile(tile) => self.tiles.push(tile),
            Msg::Relayed(bytes) if bytes.buffer().is_some() || self.direct => {
                read(bytes.buffer().expect("bytes nobody here can wait for"));
            }
            // A host has a child's to pull, but nothing to come of its.
            Msg::Relayed(bytes) => assert!(bytes.is_pulled()),
            Msg::Pulled(_) if !self.direct => {}
            Msg::Many(all) => all.into_iter().for_each(|msg| self.keep(msg)),
            Msg::Text(_) | Msg::Body(_) => {}
            Msg::Pulled(_) | Msg::Piped(_) | Msg::Plain(_) | Msg::Handed(_) | Msg::Opened(_) => {
                panic!("{msg:?} from a peer that attaches nothing")
            }
        }
    }
}

fn read(buffer: &SharedBuffer) {
    let mut bytes = vec![0; buffer.len()];
    assert!(buffer.copy_to(0, &mut bytes));
}

impl Handler<Local> for Kept {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        assert_eq!(message.destination(), 0);
        let msg = message.decode::<Msg>()?;
        self.keep(msg);
        self.handed_up += 1;
        Ok(())
    }
}

/// An end of ours, turned by hand.
struct End {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    kept: Kept,
    gone: Option<Gone>,
    woken: Arc<AtomicBool>,
}

impl End {
    fn over((link, endpoint): (Link<Local>, Endpoint<Local>), direct: bool) -> Self {
        let woken = Arc::new(AtomicBool::new(true));
        let flag = woken.clone();
        link.on_wake(Arc::new(move || flag.store(true, Ordering::SeqCst)));
        Self {
            link,
            endpoint,
            kept: Kept {
                direct,
                ..Kept::default()
            },
            gone: None,
            woken,
        }
    }

    /// An end of the channel between a host and a child.
    fn new(end: Local, host: bool) -> Self {
        let config = Config {
            destinations: 1,
            may_attach: host,
            peer_may_attach: !host,
            child_attaches_platform_handles: false,
            peer_may_open_pipes: false,
            region_limit: 4 * MIN_REGION_LEN,
            ring_limit: 4 * MIN_REGION_LEN,
            ring_spare: 4 * MIN_REGION_LEN,
            pulled_ring_limit: 4 * MIN_REGION_LEN,
            pulled_ring_spare: 4 * MIN_REGION_LEN,
            // No regions but the direct channel's, to count those.
            peer_region_limit: 0,
            large_regions: None,
            queue_limit: MAX_QUEUED_BYTES,
        };
        Self::over(endpoint::endpoint(end, config), false)
    }

    /// Does one thing, if there is any to do.
    fn turn(&mut self) -> bool {
        if self.gone.is_some() {
            return false;
        }
        let (mut bytes, mut handles) = (Vec::new(), Vec::new());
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
}

/// The input's child: bare ends of its channels, and what came over them.
struct Rogue {
    host: channel::Sender<Local>,
    direct: channel::Sender<Local>,
    /// The regions its host gave it. Kept, as a child that maps them does.
    regions: Vec<local::Handle>,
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

/// What came over `end`, all of it: its handles.
fn came(end: &channel::Sender<Local>) -> Vec<local::Handle> {
    let mut all = Vec::new();
    let (mut bytes, mut handles) = (Vec::new(), Vec::new());
    while matches!(
        end.transport().poll(&mut bytes, &mut handles),
        Some(Event::Read | Event::Writable)
    ) {
        bytes.clear();
        all.append(&mut handles);
    }
    all
}

/// The handles that go with a frame: none more often than not.
fn attached(arg: u8, file: &File) -> Vec<local::Handle> {
    (0..arg >> 6)
        .map(|i| match i {
            0 => Arc::new(HeapMemory::new(MIN_REGION_LEN)).into(),
            1 => local::Handle::End(local::pair(None).0),
            _ => local::Handle::File(file.try_clone().unwrap()),
        })
        .collect()
}

/// One of the core's messages, made of `bytes` as far as they go.
fn control(kind: u8, bytes: &[u8]) -> Control {
    let byte = |at: usize| u32::from(bytes.get(at).copied().unwrap_or(0));
    let (number, channel, len) = (byte(0), byte(1), byte(2) << 14);
    match kind % 8 {
        0 => Control::DirectWanted { len, channel },
        1 => Control::DirectMapped { number, channel },
        2 => Control::DirectClosed { channel },
        3 => Control::DirectGranted {
            number,
            len,
            channel,
            writable: byte(3) % 2 == 1,
        },
        4 => Control::Granted {
            number,
            len,
            writable: byte(3) % 2 == 1,
        },
        5 => Control::Wanted { len },
        6 => Control::Withdrawn { number },
        _ => Control::Released(bytes.iter().map(|number| u32::from(*number)).collect()),
    }
}

fn say(to: &channel::Sender<Local>, control: &Control, with_handle: bool) {
    let mut payload = Vec::new();
    control.encode(&mut payload);
    let handles = (0..usize::from(with_handle))
        .map(|_| Arc::new(HeapMemory::new(MIN_REGION_LEN)).into())
        .collect();
    let _ = to.send(CONTROL_DESTINATION, &payload, handles);
}

/// What an input came to, for the seeds to check that they do what they
/// are for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Did {
    /// The regions the host made for the channel.
    made: usize,
    /// The tiles our child read, or wrote.
    tiles: usize,
    /// The direct channel is over at our child.
    over: bool,
}

/// One input: steps of an operation, an argument, a length and that many
/// bytes.
pub fn run(data: &[u8]) {
    run_with(data, true);
    run_with(data, false);
}

/// `run`, for the input's child to have the end that writes when
/// `rogue_writes`, or the other.
fn run_with(data: &[u8], rogue_writes: bool) -> Did {
    let (to_rogue, rogue_end) = local::pair(None);
    let mut to_rogue = End::new(to_rogue, true);
    let rogue_end = raw(rogue_end);
    let (to_ours, ours) = local::pair(None);
    let (mut to_ours, mut ours) = (End::new(to_ours, true), End::new(ours, false));
    let (to_writer, to_reader) = match rogue_writes {
        true => (&to_rogue, &to_ours),
        false => (&to_ours, &to_rogue),
    };
    let ends = to_writer
        .link
        .direct_channel(&to_reader.link, REGIONS)
        .expect("a host's");
    to_reader.link.send(0, &Msg::Connect(ends.reader)).unwrap();
    to_writer.link.send(0, &Msg::Connect(ends.writer)).unwrap();
    while to_rogue.turn() | to_ours.turn() | ours.turn() {}
    let direct = came(&rogue_end)
        .into_iter()
        .find_map(|handle| match handle {
            local::Handle::End(end) => Some(raw(end)),
            _ => None,
        })
        .expect("its end");
    let mut rogue = Rogue {
        host: rogue_end,
        direct,
        regions: Vec::new(),
    };
    let mut end = ours.kept.end.take();
    // Our end of the direct channel, made one the first time there is
    // something to do on it: what the host gives before waits for it.
    let mut ours_direct: Option<End> = None;
    let file = File::open(std::env::current_exe().unwrap()).unwrap();
    let mut did = Did::default();
    let mut rest = data;
    while let [op, arg, len, after @ ..] = rest {
        let (bytes, after) = after.split_at(usize::from(*len).min(after.len()));
        rest = after;
        let op = op % 8;
        if matches!(op, 2 | 3 | 5 | 7)
            && let Some(end) = end.take()
        {
            let config = DirectConfig {
                destinations: 1,
                regions: REGIONS,
                queue_limit: MAX_QUEUED_BYTES,
            };
            ours_direct = Some(End::over(
                end.into_endpoint(config).expect("one that came"),
                true,
            ));
        }
        let destination = match arg % 4 {
            3 => CONTROL_DESTINATION,
            n => u32::from(n / 2),
        };
        match (op, &mut ours_direct) {
            // The input's child sends a frame, to its host or to ours: any
            // bytes, or one of the core's messages. To a channel that was
            // shut nothing goes.
            (0, _) => {
                let _ = rogue.host.send(destination, bytes, attached(*arg, &file));
            }
            (1, _) => say(&rogue.host, &control(*arg, bytes), arg & 0x40 != 0),
            (2, _) => {
                let _ = rogue.direct.send(destination, bytes, attached(*arg, &file));
            }
            (3, _) => say(&rogue.direct, &control(*arg, bytes), arg & 0x40 != 0),
            // The host gives a region, of its own accord.
            (4, _) => {
                let len = (usize::from(*arg) + 1) * 4096;
                to_writer_link(rogue_writes, &to_rogue, &to_ours).grant_direct(ends.channel, len);
            }
            // Our child writes a tile, or has none to write in and sends
            // it as it is; or reads what it was sent, and lets it go.
            (5, Some(direct)) if !rogue_writes => {
                let len = (usize::from(*arg) + 1) * 2048;
                match direct.link.take_region(len) {
                    Some(mut writer) => {
                        writer.bytes_mut().fill(*arg);
                        let sent = direct.link.send(0, &Msg::Tile(writer.into()));
                        assert_eq!(sent.is_err(), direct.gone.is_some(), "{sent:?}");
                        did.tiles += usize::from(sent.is_ok());
                    }
                    None => {
                        let body = Bytes::from(vec![*arg; len]);
                        let sent = direct.link.send(0, &Msg::Body(body));
                        assert_eq!(sent.is_err(), direct.gone.is_some(), "{sent:?}");
                    }
                }
            }
            (5, Some(direct)) => {
                for tile in direct.kept.tiles.drain(..) {
                    read(&tile);
                    did.tiles += 1;
                }
                let sent = direct.link.send(0, &Msg::Text("read".into()));
                assert_eq!(sent.is_err(), direct.gone.is_some(), "{sent:?}");
            }
            // An end goes, of our own accord.
            (6, _) if *arg == 0xff => to_rogue.link.close(),
            (7, Some(direct)) if *arg == 0xff => direct.link.close(),
            _ => {}
        }
        let before = [
            (to_rogue.gone, to_rogue.kept.handed_up),
            ours_direct
                .as_ref()
                .map_or((None, 0), |end| (end.gone, end.kept.handed_up)),
        ];
        loop {
            let mut any = to_rogue.turn() | to_ours.turn() | ours.turn();
            if let Some(direct) = &mut ours_direct {
                any |= direct.turn();
            }
            if !any {
                break;
            }
        }
        // Between the host and our child nothing is ever wrong.
        assert_eq!((to_ours.gone, ours.gone), (None, None));
        assert_eq!(to_ours.kept.handed_up, 0);
        let after = [
            (to_rogue.gone, to_rogue.kept.handed_up),
            ours_direct
                .as_ref()
                .map_or((None, 0), |end| (end.gone, end.kept.handed_up)),
        ];
        for (before, after) in before.iter().zip(&after) {
            assert!(
                before.0.is_none() || before == after,
                "handed up after the channel was over"
            );
        }
        rogue.regions.append(&mut came(&rogue.host));
        assert!(
            rogue
                .regions
                .iter()
                .all(|handle| matches!(handle, local::Handle::Region(_))),
            "the host gives regions alone"
        );
        assert!(came(&rogue.direct).is_empty(), "ours attaches nothing");
        did.made = to_writer_link(rogue_writes, &to_rogue, &to_ours)
            .platform()
            .created();
        assert!(did.made <= MOST, "{} regions made", did.made);
        assert!(rogue.regions.len() <= did.made);
        if let Some(direct) = &ours_direct {
            assert!(direct.endpoint.mapped_regions() <= did.made);
            let (total, free) = direct.link.regions();
            assert!(free <= total && total <= REGIONS.bytes + LARGE.len * LARGE.count);
            assert!(!rogue_writes || total == 0, "ours only reads");
            did.over = direct.gone.is_some();
        }
        for host in [&to_rogue, &to_ours] {
            assert!(host.endpoint.direct_channels() <= 1);
        }
    }
    did
}

/// The host's end to the child that writes.
fn to_writer_link<'a>(rogue_writes: bool, to_rogue: &'a End, to_ours: &'a End) -> &'a Link<Local> {
    match rogue_writes {
        true => &to_rogue.link,
        false => &to_ours.link,
    }
}

#[test]
fn seeds_run() {
    run(&[]);
    let step = |op: u8, arg: u8, bytes: &[u8]| {
        let mut step = vec![op, arg, bytes.len() as u8];
        step.extend_from_slice(bytes);
        step
    };
    // A child that writes as one of ours does: a region given and one
    // asked for, both mapped, and a tile in the first (the codec's: the
    // variant, in a region, which, how long); read; written again.
    let tile = [2, 1, 0, 0x80, 0x80, 0x04];
    let writes = [
        step(4, 15, &[]),
        step(1, 0, &[0, 0, 4]),
        step(1, 1, &[0, 0]),
        step(1, 1, &[1, 0]),
        step(2, 0, &tile),
        step(5, 0, &[]),
        step(2, 0, &tile),
        step(5, 0, &[]),
    ];
    let did = |made, tiles, over| Did { made, tiles, over };
    assert_eq!(run_with(&writes.concat(), true), did(2, 2, false));
    // One that reads as ours does: it says of each region that it has it,
    // and of each tile that it read it.
    let reads = [
        step(4, 15, &[]),
        step(4, 15, &[]),
        step(3, 7, &[0]),
        step(3, 7, &[1]),
        step(5, 9, &[]),
        step(5, 9, &[]),
        step(5, 40, &[]),
        step(3, 7, &[0, 1]),
        step(5, 9, &[]),
    ];
    // The third had no region long enough, and asked for one more.
    assert_eq!(run_with(&reads.concat(), false), did(3, 3, false));
    // A large one, and more of each than there may be.
    let many: Vec<_> = (0..8)
        .flat_map(|_| [step(4, 127, &[]), step(4, 0, &[])])
        .collect();
    assert_eq!(run_with(&many.concat(), false).made, MOST);
    assert_eq!(run_with(&many.concat(), true).made, MOST);
    // Each of those with one thing wrong among it: what only a host or its
    // child says, a handle, a region nobody has, one too long for it, a
    // destination there isn't, a channel's end gone.
    let mut wrong: Vec<Vec<u8>> = (0..8).map(|kind| step(3, kind, &[9, 9, 9, 1])).collect();
    wrong.extend((0..8).map(|kind| step(3, 0x40 | kind, &[0, 0, 4, 0])));
    wrong.extend((0..8).map(|kind| step(1, kind, &[9, 9, 9, 1])));
    wrong.extend((0..8).map(|kind| step(1, 0x40 | kind, &[0, 0, 4, 0])));
    wrong.extend([
        step(2, 0, &[2, 1, 9, 0x80, 0x80, 0x04]),
        step(2, 0, &[2, 1, 0, 0xff, 0xff, 0x7f]),
        step(2, 0, &[4, 3, 0, 10]),
        step(2, 0, &[6, 0, 10]),
        step(2, 2, &[1, 0]),
        step(2, 0x40, &[1, 0]),
        step(2, 0x80, &[8, 1, 1]),
        step(2, 0xc0, &[10, 2]),
        step(2, 0x80, &[0, 1, 1, 0, 1]),
        step(6, 0xff, &[]),
        step(7, 0xff, &[]),
    ]);
    for one in &wrong {
        for steps in [&writes[..], &reads[..]] {
            for at in [0, 3, steps.len()] {
                run(&[&steps[..at].concat()[..], one, &steps[at..].concat()[..]].concat());
            }
            for at in 3..one.len() {
                let mut changed = one.clone();
                changed[at] ^= 0x41;
                run(&[&steps[..4].concat()[..], &changed, &steps[4..].concat()[..]].concat());
            }
        }
    }
    // Over at our child with the first of what is wrong between the two.
    assert!(run_with(&step(3, 0, &[0, 0, 4]), true).over);
    assert!(run_with(&step(3, 0, &[0, 0, 4]), false).over);
}

/// The fuzzer's finds, kept with their fixes.
#[test]
fn regressions_run() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/direct");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}
