//! What the two threads do with renderer processes' tiles for the GPU to draw,
//! whatever draws them.

use std::collections::VecDeque;
use std::convert::Infallible;

use protocol::BoundedVec;
use protocol::viz::{SharedImageLimits, SinkGrant};

use super::*;

/// More than a test sends or hears.
const MOST: usize = 64;

/// Draws tiles as it is told that it does.
struct Tiling {
    /// Hung up as the shaders are compiled: this device's, and those after.
    shaders: VecDeque<Receiver<Infallible>>,
    compiling: bool,
    /// Whether they are, once they aren't being.
    compiles: bool,
    /// What comes of each batch.
    results: VecDeque<Result<(), TilesNotDrawn>>,
    did: Sender<Did>,
    lost: bool,
    new: bool,
}

/// What a [`Tiling`] was had do.
#[derive(Debug, PartialEq)]
enum Did {
    Draw {
        process: ChildProcessId,
        first: bool,
        /// Each tile's.
        widths: Vec<u32>,
        words: u32,
        commands: Vec<Vec<u8>>,
    },
    LetGo(ChildProcessId),
    Remove(ChildProcessId),
    /// It was asked whether its shaders are compiled.
    Compiled,
    /// A tile this wide was let go of.
    Drop(u32),
    /// An image that came with its pixels.
    Make,
}

struct Tile(u32, Sender<Did>);

impl Drop for Tile {
    fn drop(&mut self) {
        // The test may be over.
        self.1.send(Did::Drop(self.0)).ok();
    }
}

impl DirectRenderer for Tiling {
    fn resize(&mut self, _: Size, _: f32) {}
    fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
        if std::mem::take(&mut self.lost) {
            self.shaders.pop_front();
            self.compiling = true;
            self.new = true;
        }
    }
    fn lose_context(&mut self) {
        self.lost = true;
    }
    fn took_new_device(&mut self) -> bool {
        std::mem::take(&mut self.new)
    }
    fn create_shared_image(
        &mut self,
        _: Size,
        _: Pixels<'_>,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        self.did.send(Did::Make).unwrap();
        Ok(Arc::new(()))
    }
    fn draw_tiles(&mut self, tiles: Tiles<'_>) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
        let widths: Vec<u32> = tiles.sizes.iter().map(|size| size.width).collect();
        let bytes = |region: &SharedBuffer| {
            let mut bytes = vec![0; region.len()];
            assert!(region.copy_to(0, &mut bytes));
            bytes
        };
        let did = Did::Draw {
            process: tiles.process,
            first: tiles.first,
            widths: widths.clone(),
            words: tiles.words,
            commands: tiles.commands.iter().map(bytes).collect(),
        };
        self.did.send(did).unwrap();
        self.results.pop_front().unwrap_or(Ok(())).map(|()| {
            let tile = |width| Arc::new(Tile(width, self.did.clone())) as SharedImageHandle;
            widths.into_iter().map(tile).collect()
        })
    }
    fn let_go_of_glyphs(&mut self, process: ChildProcessId) {
        self.did.send(Did::LetGo(process)).unwrap();
    }
    fn remove_client(&mut self, process: ChildProcessId) {
        self.did.send(Did::Remove(process)).unwrap();
    }
    fn compiling(&self) -> Option<&Receiver<Infallible>> {
        self.shaders.front().filter(|_| self.compiling)
    }
    fn compiled(&mut self) -> bool {
        self.compiling = false;
        self.did.send(Did::Compiled).unwrap();
        self.compiles
    }
}

/// What a renderer process is told, or the browser of one.
#[derive(Debug, PartialEq)]
enum Told {
    GpuRaster(ChildProcessId, GpuRasterClientMsg),
    ContextLost(FrameSinkId),
    BadMessage(ChildProcessId, FrameSinkBadMessage),
}

const ONE: ChildProcessId = ChildProcessId(1);
const OTHER: ChildProcessId = ChildProcessId(2);

const fn sink(client_id: u32, sink_id: u32) -> FrameSinkId {
    FrameSinkId { client_id, sink_id }
}

const TAB: FrameSinkId = sink(1, 1);
const SUBFRAME: FrameSinkId = sink(1, 2);
const OTHERS: FrameSinkId = sink(2, 1);

struct Viz {
    tx: Sender<VizMsg>,
    /// Each device's shaders are compiled as the first of these goes.
    shaders: VecDeque<Sender<Infallible>>,
    did: Receiver<Did>,
    tell: Sender<Told>,
    told: Receiver<Told>,
    thread: JoinHandle<()>,
}

impl Viz {
    /// With the sinks above registered.
    fn new(
        compiles: bool,
        limits: SharedImageLimits,
        results: impl Into<VecDeque<Result<(), TilesNotDrawn>>>,
    ) -> Self {
        let (tx, rx) = bounded(MOST);
        let (did_tx, did) = bounded(MOST);
        let (tell, told) = bounded(MOST);
        let (senders, receivers) = (0..2).map(|_| bounded(0)).unzip();
        let renderer = Tiling {
            shaders: receivers,
            compiling: true,
            compiles,
            results: results.into(),
            did: did_tx,
            lost: false,
            new: false,
        };
        let bad = tell.clone();
        let host: FrameSinkManagerClient = Arc::new(move |msg| {
            if let VizHostMsg::BadMessage(process, why) = msg {
                bad.send(Told::BadMessage(process, why)).unwrap();
            }
        });
        let root = sink(0, 1);
        let init = VizInit {
            root_frame_sink: root,
            shared_image_limits: limits,
        };
        let thread = spawn_viz_compositor_thread(rx, init, host, move || Ok(renderer)).unwrap();
        let viz = Self {
            tx,
            shaders: senders,
            did,
            tell,
            told,
            thread,
        };
        viz.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            deaf(),
        ));
        for (sink, process) in [(TAB, ONE), (SUBFRAME, ONE), (OTHERS, OTHER)] {
            let told = viz.tell.clone();
            let client = FrameSinkClient::new(move |msg| {
                if msg == CompositorFrameSinkClientMsg::ContextLost {
                    told.send(Told::ContextLost(sink)).unwrap();
                }
            });
            viz.send(VizMsg::RegisterFrameSinkId(sink, process, client));
            viz.send(VizMsg::Grant(process, SinkGrant::Own(sink)));
        }
        viz
    }

    fn send(&self, msg: VizMsg) {
        self.tx.send(msg).unwrap();
    }

    /// `process`'s channel is there.
    fn connect(&self, process: ChildProcessId) {
        let told = self.tell.clone();
        let client = GpuRasterClient::new(move |msg| {
            told.send(Told::GpuRaster(process, msg)).unwrap();
        });
        self.send(VizMsg::GpuRasterClient(process, Some(client)));
    }

    fn tiles(&self, process: ChildProcessId, sink: FrameSinkId, tiles: &[(u64, u32)]) {
        let tile = |&(mailbox, width)| BatchTile {
            mailbox: Mailbox(mailbox),
            size: Size::new(width, 1),
        };
        let region = |bytes: &'static [u8]| bytes::Bytes::from_static(bytes).into();
        let batch = TileBatch {
            sink,
            first: tiles.len() > 1,
            tiles: BoundedVec::try_new(tiles.iter().map(tile).collect()).unwrap(),
            words: 3,
            commands: BoundedVec::try_new(vec![region(&[1; 8]), region(&[2; 4])]).unwrap(),
        };
        self.send(VizMsg::GpuRasterFrom(process, GpuRasterMsg::Draw(batch)));
    }

    /// The renderer's next is to draw such a batch.
    fn drew(&self, process: ChildProcessId, widths: &[u32]) {
        let batch = Did::Draw {
            process,
            first: widths.len() > 1,
            widths: widths.to_vec(),
            words: 3,
            commands: vec![vec![1; 8], vec![2; 4]],
        };
        assert_eq!(self.did.recv_timeout(BUSY), Ok(batch));
    }

    /// The shaders of the device that it is on are compiled.
    fn compile(&mut self) {
        self.shaders.pop_front().unwrap();
        self.did(Did::Compiled);
    }

    fn did(&self, did: Did) {
        assert_eq!(self.did.recv_timeout(BUSY), Ok(did));
    }

    fn told(&self, told: Told) {
        assert_eq!(self.told.recv_timeout(BUSY), Ok(told));
    }

    /// These are the next told that what they had is gone, in any order.
    fn told_of_lost<const N: usize>(&self, sinks: [FrameSinkId; N]) {
        let mut lost = [(); N].map(|()| match self.told.recv_timeout(BUSY) {
            Ok(Told::ContextLost(sink)) => sink,
            told => panic!("{told:?}"),
        });
        lost.sort_unstable_by_key(|sink| (sink.client_id, sink.sink_id));
        assert_eq!(lost, sinks);
    }

    /// It ends, and nobody was told anything more.
    fn end(self) {
        self.send(VizMsg::Display(DisplayMsg::Shutdown));
        self.thread.join().unwrap();
        assert_eq!(self.told.try_iter().collect::<Vec<_>>(), []);
    }
}

const ON: GpuRasterClientMsg = GpuRasterClientMsg::On;
const OFF: GpuRasterClientMsg = GpuRasterClientMsg::Off;

/// Processes hear that the GPU draws tiles once the shaders are compiled, or as
/// they come if they are; what they send goes to the renderer, and is a shared
/// image each until it is let go of, but for what can't be one, which is drawn
/// all the same.
#[test]
fn a_processs_tiles_are_drawn_and_are_its_images() {
    let mut viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, ON));
    viz.connect(OTHER);
    viz.told(Told::GpuRaster(OTHER, ON));

    viz.tiles(ONE, TAB, &[(1, 10), (2, 20)]);
    viz.drew(ONE, &[10, 20]);
    viz.tiles(ONE, SUBFRAME, &[(1, 30)]);
    viz.drew(ONE, &[30]);
    // A mailbox that its sink has already.
    viz.tiles(ONE, TAB, &[(2, 40)]);
    viz.drew(ONE, &[40]);
    viz.did(Did::Drop(40));
    let destroy = CompositorFrameSinkMsg::DestroySharedImage {
        mailbox: Mailbox(1),
    };
    viz.send(VizMsg::FrameSink(TAB, destroy));
    viz.did(Did::Drop(10));
    // One's sink goes, and what is still sent for it is drawn for those after.
    viz.send(VizMsg::InvalidateFrameSinkId(TAB));
    viz.did(Did::Drop(20));
    viz.tiles(ONE, TAB, &[(3, 50)]);
    viz.drew(ONE, &[50]);
    viz.did(Did::Drop(50));

    viz.send(VizMsg::GpuRasterFrom(ONE, GpuRasterMsg::LetGo));
    viz.did(Did::LetGo(ONE));
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::Remove(ONE));
    // Who is gone hears nothing.
    viz.send(VizMsg::Display(DisplayMsg::LoseContext));
    draw(&viz);
    viz.told(Told::GpuRaster(OTHER, OFF));
    viz.told_of_lost([SUBFRAME, OTHERS]);
    viz.end();
}

/// A tile past its process's limit is that one's bad message, once; one that there
/// is no room for with everyone's is told as gone. Either is drawn for those after.
#[test]
fn tiles_past_the_limits_are_told() {
    let tile = 10 * 4;
    for (limits, bad) in [
        (
            SharedImageLimits {
                images_per_client: 1,
                ..SharedImageLimits::default()
            },
            true,
        ),
        (
            SharedImageLimits {
                bytes: tile,
                ..SharedImageLimits::default()
            },
            false,
        ),
    ] {
        let mut viz = Viz::new(true, limits, []);
        viz.compile();
        viz.tiles(ONE, SUBFRAME, &[(1, 10), (2, 10), (3, 10)]);
        viz.drew(ONE, &[10, 10, 10]);
        viz.did(Did::Drop(10));
        viz.did(Did::Drop(10));
        if bad {
            viz.told(Told::BadMessage(
                ONE,
                FrameSinkBadMessage::SharedImagesPastLimit,
            ));
        } else {
            viz.told_of_lost([TAB, SUBFRAME]);
        }
        viz.end();
    }
}

/// Has the renderer draw a frame.
fn draw(viz: &Viz) {
    viz.send(VizMsg::FrameSink(
        sink(0, 1),
        CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame: solid_frame(1, Color::BLACK),
        },
    ));
}

/// Nobody is told anything where the shaders don't compile, and everything else
/// is drawn.
#[test]
fn nobody_is_told_of_shaders_that_dont_compile() {
    let failed = Err(TilesNotDrawn::Failed);
    let mut viz = Viz::new(false, SharedImageLimits::default(), [failed]);
    viz.connect(ONE);
    viz.compile();
    create(&viz.tx, TAB, 1);
    viz.did(Did::Make);
    // Heard after what comes of the shaders is.
    viz.tiles(ONE, TAB, &[(2, 10)]);
    viz.drew(ONE, &[10]);
    viz.told(Told::GpuRaster(ONE, OFF));
    viz.told_of_lost([TAB, SUBFRAME]);
    viz.end();
}

/// Where a device is lost, none are drawn, which is heard before that what was on it
/// is gone, if they were, till the next one's shaders are compiled.
#[test]
fn a_new_devices_shaders_are_waited_for_again() {
    for were_drawn in [true, false] {
        let mut viz = Viz::new(true, SharedImageLimits::default(), []);
        viz.connect(ONE);
        if were_drawn {
            viz.compile();
            viz.told(Told::GpuRaster(ONE, ON));
        }
        viz.send(VizMsg::Display(DisplayMsg::LoseContext));
        draw(&viz);
        if were_drawn {
            viz.told(Told::GpuRaster(ONE, OFF));
        }
        viz.told_of_lost([TAB, SUBFRAME, OTHERS]);
        // Till then, whoever comes hears nothing.
        viz.connect(OTHER);
        while viz.shaders.len() > 1 {
            // Those of the one lost.
            viz.shaders.pop_front();
        }
        viz.compile();
        let mut told = [(); 2].map(|()| match viz.told.recv_timeout(BUSY) {
            Ok(Told::GpuRaster(process, ON)) => process.0,
            told => panic!("{told:?}"),
        });
        told.sort_unstable();
        assert_eq!(told, [ONE.0, OTHER.0]);
        viz.end();
    }
}

/// A batch that came too late is no one's fault; words of no recorder are told the
/// browser; and what failed in drawing is told its process, which has none drawn
/// from then on, on another device either, and that what its sinks had is gone. Each
/// leaves the images' room to others.
#[test]
fn a_process_hears_what_came_of_its_tiles() {
    let limits = SharedImageLimits {
        images_per_client: 1,
        ..SharedImageLimits::default()
    };
    for why in [
        TilesNotDrawn::Dropped,
        TilesNotDrawn::Invalid,
        TilesNotDrawn::Failed,
    ] {
        // The other's says when what came of the first is heard.
        let failed = Err(TilesNotDrawn::Failed);
        let mut viz = Viz::new(true, limits, [Err(why), failed]);
        viz.compile();
        for process in [ONE, OTHER] {
            viz.connect(process);
            viz.told(Told::GpuRaster(process, ON));
        }
        viz.tiles(ONE, TAB, &[(1, 10)]);
        viz.drew(ONE, &[10]);
        match why {
            TilesNotDrawn::Dropped => {}
            TilesNotDrawn::Invalid => {
                viz.told(Told::BadMessage(ONE, FrameSinkBadMessage::GpuRaster));
            }
            TilesNotDrawn::Failed => {
                viz.told(Told::GpuRaster(ONE, OFF));
                viz.told_of_lost([TAB, SUBFRAME]);
            }
        }
        viz.tiles(OTHER, OTHERS, &[(1, 10)]);
        viz.drew(OTHER, &[10]);
        viz.told(Told::GpuRaster(OTHER, OFF));
        viz.told_of_lost([OTHERS]);
        create(&viz.tx, TAB, 2);
        viz.did(Did::Make);
        if why == TilesNotDrawn::Failed {
            let third = ChildProcessId(3);
            viz.connect(third);
            viz.told(Told::GpuRaster(third, ON));
            viz.send(VizMsg::Display(DisplayMsg::LoseContext));
            draw(&viz);
            viz.told(Told::GpuRaster(third, OFF));
            viz.told_of_lost([TAB, SUBFRAME, OTHERS]);
            viz.compile();
            viz.told(Told::GpuRaster(third, ON));
        }
        viz.end();
    }
}
