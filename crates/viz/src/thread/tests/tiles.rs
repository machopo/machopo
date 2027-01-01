//! What the two threads do with renderer processes' tiles for the GPU to draw,
//! whatever draws them.

mod webgl;

use std::collections::VecDeque;
use std::convert::Infallible;

use gfx::{Rect, VideoRotation};
use protocol::BoundedVec;
use protocol::gpu_raster::{
    BatchImage, CanvasRows, DrawnOver, ImagePart, LentPicture, LentVideo, RasterRecorder, TilePart,
};
use protocol::viz::{HeldForRaster, SharedImageLimits, SinkGrant, VideoDecoderId};
use protocol::webgl::VideoConversion;

use super::*;
use crate::wgpu_renderer::drawing_tests;
use crate::{GpuSharedImages, WgpuRenderer};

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
    /// How wide each tile that is read is, for the test to do so.
    reads: Sender<(u32, CanvasReading)>,
    /// How wide each tile or picture of each frame was that was drawn.
    drawn: Arc<Mutex<Vec<Vec<u32>>>>,
    /// The next frame takes till this is hung up, if there is one.
    holds: Receiver<Receiver<Infallible>>,
    lost: bool,
    new: bool,
}

/// What a [`Tiling`] was had do.
#[derive(Debug, PartialEq)]
enum Did {
    Draw {
        of: RecorderId,
        /// Each tile's.
        widths: Vec<u32>,
        /// Of those a part of which is drawn, how wide what they were was, if
        /// it was there.
        parts: Vec<Option<u32>>,
        /// Those it draws itself.
        images: Vec<BatchImage>,
        /// What it calls each picture that it is lent, and how wide that is, if it is
        /// there.
        lent: Vec<(u64, Option<u32>)>,
        /// What it calls each video's picture, how that is made RGB, and whether it is there.
        videos: Vec<(u64, VideoConversion, bool)>,
        words: u32,
        commands: Vec<Vec<u8>>,
    },
    Begin(RecorderId),
    LetGoOfImages(RecorderId, Vec<u64>),
    Images(RecorderId, Vec<ImagePart>, Vec<u8>),
    LetGo(RecorderId),
    /// What WebGL drew, by how wide that is, for a picture as wide as the second.
    WebGl(ChildProcessId, u32, u32),
    NoMore(ChildProcessId, NoMoreTiles),
    /// It was asked whether its shaders are compiled.
    Compiled,
    /// A tile this wide was let go of.
    Drop(u32),
    /// An image that came with its pixels.
    Make,
}

/// Images this wide it can't make.
const NOT_MADE: u32 = 13;
/// As it fails to make a picture this wide of what WebGL drew.
const FAILS: u32 = 14;

fn bytes_of(region: &SharedBuffer) -> Vec<u8> {
    let mut bytes = vec![0; region.len()];
    assert!(region.copy_to(0, &mut bytes));
    bytes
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
    fn draw_frame(&mut self, frame: &AggregatedFrame<'_>) {
        let images = frame.images.values();
        let widths = images.filter_map(|it| Some(it.downcast_ref::<Tile>()?.0));
        self.drawn.lock().unwrap().push(widths.collect());
        if let Ok(hold) = self.holds.try_recv() {
            hold.recv().unwrap_err();
        }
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
        size: Size,
        _: Pixels<'_>,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        self.did.send(Did::Make).unwrap();
        if size.width == NOT_MADE {
            return Err(SharedImageFailure::OutOfMemory);
        }
        Ok(Arc::new(()))
    }
    fn draw_tiles(
        &mut self,
        tiles: Tiles<'_>,
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        let width = |picture: &SharedImageHandle| picture.downcast_ref::<Tile>().unwrap().0;
        let was = |tile: &TileToDraw<'_>| tile.was.map(width);
        let lent = |lent: &Lent<'_>| (lent.image, lent.picture.map(width));
        let is_over = |tile: &&TileToDraw<'_>| tile.over != DrawnOver::Nothing;
        let parts = tiles.tiles.iter().filter(is_over);
        let did = Did::Draw {
            of: tiles.of,
            widths: tiles.tiles.iter().map(|tile| tile.size.width).collect(),
            parts: parts.map(was).collect(),
            images: tiles.images.to_vec(),
            lent: tiles.lent.iter().map(lent).collect(),
            videos: tiles
                .videos
                .iter()
                .map(|it| (it.image, it.conversion, it.picture.is_some()))
                .collect(),
            words: tiles.words,
            commands: tiles.commands.iter().map(bytes_of).collect(),
        };
        self.did.send(did).unwrap();
        self.results.pop_front().unwrap_or(Ok(())).map(|()| {
            let made = |tile: &TileToDraw<'_>| {
                if let DrawnOver::Part(_) = tile.over {
                    tile.was?;
                }
                if tile.size.width == NOT_MADE {
                    return None;
                }
                let made = Tile(tile.size.width, self.did.clone());
                Some(Arc::new(made) as SharedImageHandle)
            };
            tiles.tiles.iter().map(made).collect()
        })
    }
    fn no_more_tiles(&mut self, process: ChildProcessId, why: NoMoreTiles) {
        self.did.send(Did::NoMore(process, why)).unwrap();
    }
    fn before_tiles(&mut self, of: RecorderId, what: BeforeTiles) -> bool {
        let mut is_made = true;
        let did = match what {
            BeforeTiles::Begin => Did::Begin(of),
            BeforeTiles::LetGoOfImages(images) => Did::LetGoOfImages(of, images),
            BeforeTiles::Images { parts, pixels } => {
                is_made = parts.iter().all(|part| part.size.width != NOT_MADE);
                Did::Images(of, parts, bytes_of(&pixels))
            }
            BeforeTiles::LetGo => Did::LetGo(of),
        };
        self.did.send(did).unwrap();
        is_made
    }
    fn draw_webgl(
        &mut self,
        process: ChildProcessId,
        picture: &SharedImageHandle,
        Size { width, .. }: Size,
    ) -> Result<Option<SharedImageHandle>, TilesNotDrawn> {
        let webgl::Drawn(of) = picture.downcast_ref().unwrap();
        self.did.send(Did::WebGl(process, *of, width)).unwrap();
        match width {
            FAILS => Err(TilesNotDrawn::Failed),
            NOT_MADE => Ok(None),
            _ => Ok(Some(Arc::new(Tile(width, self.did.clone())))),
        }
    }
    fn read_canvas(&mut self, picture: &SharedImageHandle, reading: CanvasReading) {
        let Tile(width, _) = picture.downcast_ref().unwrap();
        self.reads.send((*width, reading)).unwrap();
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
    Rows(ChildProcessId, CanvasRows),
    ContextLost(FrameSinkId),
    BeginFrame(FrameSinkId),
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
    webgl: Arc<WebGlImages>,
    reads: Receiver<(u32, CanvasReading)>,
    tell: Sender<Told>,
    told: Receiver<Told>,
    /// Whose first frame is shown.
    shown: Receiver<FrameSinkId>,
    drawn: Arc<Mutex<Vec<Vec<u32>>>>,
    holds: Sender<Receiver<Infallible>>,
    thread: JoinHandle<()>,
}

impl Viz {
    /// With the sinks above registered.
    fn new(
        compiles: bool,
        limits: SharedImageLimits,
        results: impl Into<VecDeque<Result<(), TilesNotDrawn>>>,
    ) -> Self {
        let vsync = Box::new(SoftwareVSyncSource::default_60hz());
        Self::refreshed_by(vsync, compiles, limits, results)
    }

    fn refreshed_by(
        vsync: Box<dyn VSyncSource>,
        compiles: bool,
        limits: SharedImageLimits,
        results: impl Into<VecDeque<Result<(), TilesNotDrawn>>>,
    ) -> Self {
        let (tx, rx) = bounded(MOST);
        let (holds, to_hold) = bounded(1);
        let (did_tx, did) = bounded(MOST);
        let (reads_tx, reads) = bounded(MOST);
        let (tell, told) = bounded(MOST);
        let (show, shown) = bounded(MOST);
        let (senders, receivers) = (0..2).map(|_| bounded(0)).unzip();
        let renderer = Tiling {
            shaders: receivers,
            compiling: true,
            compiles,
            results: results.into(),
            did: did_tx,
            reads: reads_tx,
            drawn: Arc::default(),
            holds: to_hold,
            lost: false,
            new: false,
        };
        let drawn = Arc::clone(&renderer.drawn);
        let bad = tell.clone();
        let host: FrameSinkManagerClient = Arc::new(move |msg| match msg {
            VizHostMsg::BadMessage(process, why) => {
                bad.send(Told::BadMessage(process, why)).unwrap();
            }
            VizHostMsg::FirstSurfaceActivation(sink) => show.send(sink).unwrap(),
            _ => {}
        });
        let root = sink(0, 1);
        let init = VizInit {
            root_frame_sink: root,
            shared_image_limits: limits,
        };
        let webgl = Arc::<WebGlImages>::default();
        let thread = spawn_viz_compositor_thread_watched(
            rx,
            init,
            host,
            vsync,
            VizThreadsWatched::default(),
            Arc::clone(&webgl),
            move || Ok(renderer),
        );
        let viz = Self {
            tx,
            shaders: senders,
            did,
            webgl,
            reads,
            tell,
            told,
            shown,
            drawn,
            holds,
            thread: thread.unwrap(),
        };
        viz.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            deaf(),
        ));
        for (sink, process) in [(TAB, ONE), (SUBFRAME, ONE), (OTHERS, OTHER)] {
            let told = viz.tell.clone();
            let client = FrameSinkClient::new(move |msg| match msg {
                CompositorFrameSinkClientMsg::ContextLost => {
                    told.send(Told::ContextLost(sink)).unwrap();
                }
                CompositorFrameSinkClientMsg::OnBeginFrame(_) => {
                    told.send(Told::BeginFrame(sink)).unwrap();
                }
                _ => {}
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
        let (told, read) = (self.tell.clone(), self.tell.clone());
        let client = GpuRasterClient::new(
            move |msg| told.send(Told::GpuRaster(process, msg)).unwrap(),
            move |rows| read.send(Told::Rows(process, rows)).unwrap(),
        );
        self.send(VizMsg::GpuRasterClient(process, Some(client)));
    }

    fn tiles(&self, process: ChildProcessId, sink: FrameSinkId, tiles: &[(u64, u32)]) {
        let whole = |&(mailbox, width)| (mailbox, width, None);
        let tiles: Vec<_> = tiles.iter().map(whole).collect();
        self.parts(process, sink, &tiles);
    }

    /// Tiles, of which some have a part drawn of what was this one before.
    fn parts(&self, process: ChildProcessId, sink: FrameSinkId, tiles: &[(u64, u32, Option<u64>)]) {
        self.batch(process, sink, tiles, &[]);
    }

    /// One tile this wide, after an image each called so and so wide.
    fn with_images(
        &self,
        process: ChildProcessId,
        sink: FrameSinkId,
        tile: (u64, u32),
        images: &[(u64, u32)],
    ) {
        self.batch(process, sink, &[(tile.0, tile.1, None)], &drawn(images));
    }

    fn batch(
        &self,
        process: ChildProcessId,
        sink: FrameSinkId,
        tiles: &[(u64, u32, Option<u64>)],
        images: &[BatchImage],
    ) {
        let over = |of| {
            let rect = Rect::new(0, 0, 1, 1);
            DrawnOver::Part(TilePart { of, rect })
        };
        let tile = |&(mailbox, width, of): &(_, _, Option<_>)| BatchTile {
            mailbox: Mailbox(mailbox),
            size: Size::new(width, 1),
            over: of.map_or(DrawnOver::Nothing, |of| over(Mailbox(of))),
        };
        self.batch_of(
            tiles_of(process),
            Some(sink),
            tiles.iter().map(tile).collect(),
            images,
            &[],
        );
    }

    /// Pictures of its canvases, each this wide, that are lent these.
    fn pictures(&self, process: ChildProcessId, pictures: &[(u64, u32)], lent: &[(u64, u64)]) {
        let picture = |&(mailbox, width)| BatchTile {
            mailbox: Mailbox(mailbox),
            size: Size::new(width, 1),
            over: DrawnOver::Nothing,
        };
        let lend = |&(image, picture)| LentPicture {
            picture: Mailbox(picture),
            image,
        };
        let pictures = pictures.iter().map(picture).collect();
        let lent: Vec<_> = lent.iter().map(lend).collect();
        self.batch_of(canvases_of(process), None, pictures, &[], &lent);
    }

    fn drew_pictures(&self, process: ChildProcessId, widths: &[u32], lent: &[(u64, Option<u32>)]) {
        self.drew_batch_of(canvases_of(process), widths, &[], &[], lent);
    }

    fn batch_of(
        &self,
        of: RecorderId,
        sink: Option<FrameSinkId>,
        tiles: Vec<BatchTile>,
        images: &[BatchImage],
        lent: &[LentPicture],
    ) {
        let region = |bytes: &'static [u8]| bytes::Bytes::from_static(bytes).into();
        let batch = TileBatch {
            sink,
            tiles: BoundedVec::try_new(tiles).unwrap(),
            images: BoundedVec::try_new(images.to_vec()).unwrap(),
            lent: BoundedVec::try_new(lent.to_vec()).unwrap(),
            videos: BoundedVec::new(),
            words: 3,
            commands: BoundedVec::try_new(vec![region(&[1; 8]), region(&[2; 4])]).unwrap(),
        };
        self.says_as(of, GpuRasterMsg::Draw(batch));
    }

    /// The renderer's next is to draw such a batch.
    fn drew(&self, process: ChildProcessId, widths: &[u32]) {
        self.drew_parts(process, widths, &[]);
    }

    /// Some of which are parts of what was this wide, if it was there.
    fn drew_parts(&self, process: ChildProcessId, widths: &[u32], parts: &[Option<u32>]) {
        self.drew_batch(process, widths, parts, &[]);
    }

    /// A tile, after images.
    fn drew_images(&self, process: ChildProcessId, width: u32, images: &[(u64, u32)]) {
        self.drew_batch(process, &[width], &[], images);
    }

    fn drew_batch(
        &self,
        process: ChildProcessId,
        widths: &[u32],
        parts: &[Option<u32>],
        images: &[(u64, u32)],
    ) {
        self.drew_batch_of(tiles_of(process), widths, parts, images, &[]);
    }

    fn drew_batch_of(
        &self,
        of: RecorderId,
        widths: &[u32],
        parts: &[Option<u32>],
        images: &[(u64, u32)],
        lent: &[(u64, Option<u32>)],
    ) {
        let batch = Did::Draw {
            of,
            widths: widths.to_vec(),
            parts: parts.to_vec(),
            images: drawn(images),
            lent: lent.to_vec(),
            videos: Vec::new(),
            words: 3,
            commands: vec![vec![1; 8], vec![2; 4]],
        };
        assert_eq!(self.did.recv_timeout(BUSY), Ok(batch));
    }

    /// `process` says `msg` before its tiles.
    fn says(&self, process: ChildProcessId, msg: GpuRasterMsg) {
        self.says_as(tiles_of(process), msg);
    }

    fn says_as(&self, RecorderId { process, recorder }: RecorderId, msg: GpuRasterMsg) {
        let msg = ToGpuRaster { recorder, msg };
        self.send(VizMsg::GpuRasterFrom(
            process,
            msg,
            HeldForRaster::default(),
        ));
    }

    /// It reads `read`.
    fn asks(&self, process: ChildProcessId, read: CanvasRead) {
        self.says_as(canvases_of(process), GpuRasterMsg::Read(read));
    }

    /// The renderer is to read for it a picture this wide.
    fn reads(&self, width: u32) -> CanvasReading {
        let (read, reading) = self.reads.recv_timeout(BUSY).unwrap();
        assert_eq!(read, width);
        reading
    }

    /// It is given `rows`.
    fn told_rows(&self, process: ChildProcessId, read: CanvasRead, rows: Option<&[u8]>) {
        let rows = rows.map(|rows| protocol::BoundedBigBuffer::try_new(rows.to_vec()).unwrap());
        self.told(Told::Rows(process, CanvasRows { read, rows }));
    }

    /// `process` begins anew, and its renderer with it.
    fn begins(&self, process: ChildProcessId) {
        self.says(process, GpuRasterMsg::Begin);
        self.did(Did::Begin(tiles_of(process)));
    }

    /// It lets go of these images.
    fn lets_go(&self, process: ChildProcessId, images: &[u64]) {
        let images = BoundedVec::try_new(images.to_vec()).unwrap();
        self.says(process, GpuRasterMsg::LetGoOfImages(images));
    }

    /// It sends whole images, each as it is called, and as wide and as high.
    fn sends(&self, process: ChildProcessId, images: &[(u64, u32, u32)]) {
        self.says(process, GpuRasterMsg::Images(pixels(images)));
    }

    /// The renderer's next is to make them.
    fn made(&self, process: ChildProcessId, images: &[(u64, u32, u32)]) {
        let ImagePixels { parts, pixels } = pixels(images);
        let pixels = bytes_of(&pixels.into());
        self.did(Did::Images(
            tiles_of(process),
            parts.into_iter().collect(),
            pixels,
        ));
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

/// The recorder of `process`'s tiles.
const fn tiles_of(process: ChildProcessId) -> RecorderId {
    let recorder = RasterRecorder::Tiles;
    RecorderId { process, recorder }
}

fn canvases_of(process: ChildProcessId) -> RecorderId {
    RecorderId {
        process,
        recorder: RasterRecorder::Canvases,
    }
}

/// Images that a batch draws, each this wide.
fn drawn(images: &[(u64, u32)]) -> Vec<BatchImage> {
    let image = |&(image, width)| BatchImage {
        image,
        size: Size::new(width, 1),
        after: 0,
    };
    images.iter().map(image).collect()
}

fn pixels(images: &[(u64, u32, u32)]) -> ImagePixels {
    let part = |&(image, width, rows)| ImagePart {
        image,
        size: Size::new(width, rows),
        rows,
    };
    ImagePixels {
        parts: BoundedVec::try_new(images.iter().map(part).collect()).unwrap(),
        pixels: bytes::Bytes::from_static(&[3; 64]).into(),
    }
}

/// How many bytes of images each may have, by default.
const ON: GpuRasterClientMsg = GpuRasterClientMsg::On {
    image_bytes: 256 << 20,
    canvas_bytes: 1 << 30,
};
const OFF: GpuRasterClientMsg = GpuRasterClientMsg::Off;

/// Its canvases' pictures may have only so many bytes.
const fn on_with(canvas_bytes: u64) -> GpuRasterClientMsg {
    GpuRasterClientMsg::On {
        image_bytes: 256 << 20,
        canvas_bytes,
    }
}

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

    viz.says(ONE, GpuRasterMsg::LetGo);
    viz.did(Did::LetGo(tiles_of(ONE)));
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    // Who is gone hears nothing.
    viz.send(VizMsg::Display(DisplayMsg::LoseContext));
    draw(&viz);
    viz.told(Told::GpuRaster(OTHER, OFF));
    viz.told_of_lost([SUBFRAME, OTHERS]);
    viz.end();
}

/// A part of a tile is drawn of the image that it was to its own sink, however soon
/// after that is let go of. Where that isn't there, it is no image, of which there
/// is nothing to hear: whoever lost what it was hears of that.
#[test]
fn a_part_is_of_what_its_sink_had() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    let destroy = |sink, mailbox| {
        let mailbox = Mailbox(mailbox);
        let destroy = CompositorFrameSinkMsg::DestroySharedImage { mailbox };
        viz.send(VizMsg::FrameSink(sink, destroy));
    };
    viz.tiles(ONE, TAB, &[(1, 10)]);
    viz.drew(ONE, &[10]);
    viz.parts(ONE, TAB, &[(2, 20, Some(1)), (3, 30, None)]);
    destroy(TAB, 1);
    viz.drew_parts(ONE, &[20, 30], &[Some(10)]);
    viz.did(Did::Drop(10));
    for (sink, number, of) in [
        // Another sink's, itself, one that comes with it, one that never was, and
        // one that was let go of.
        (SUBFRAME, 10, 2),
        (TAB, 20, 21),
        (TAB, 30, 30),
        (TAB, 40, 77),
        (TAB, 50, 1),
    ] {
        viz.parts(ONE, sink, &[(number, 40, None), (number + 1, 50, Some(of))]);
        viz.drew_parts(ONE, &[40, 50], &[None]);
        viz.parts(ONE, sink, &[(number + 2, 60, Some(number + 1))]);
        viz.drew_parts(ONE, &[60], &[None]);
        destroy(sink, number);
        viz.did(Did::Drop(40));
    }
    viz.end();
}

/// Rows of a picture.
fn rows(picture: u64, from: u32) -> CanvasRead {
    let picture = Mailbox(picture);
    CanvasRead { picture, from }
}

/// A process reads what it had drawn of its canvases, one after another, and hears of each:
/// that there is nothing of one that isn't there, wasn't drawn, is a tile or another
/// process's, or that fails.
#[test]
fn a_process_hears_of_each_picture_that_it_reads() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.connect(OTHER);
    viz.pictures(ONE, &[(1, 10), (2, NOT_MADE)], &[]);
    viz.drew_pictures(ONE, &[10, NOT_MADE], &[]);
    viz.tiles(ONE, TAB, &[(3, 20)]);
    viz.drew(ONE, &[20]);
    viz.pictures(OTHER, &[(4, 30)], &[]);
    viz.drew_pictures(OTHER, &[30], &[]);
    for from in [0, 3] {
        let read = rows(1, from);
        viz.asks(ONE, read);
        viz.reads(10).done(Some(vec![7; 40]));
        viz.told_rows(ONE, read, Some(&[7; 40]));
    }
    let fails = rows(1, 4);
    viz.asks(ONE, fails);
    drop(viz.reads(10));
    viz.told_rows(ONE, fails, None);
    for picture in [2, 3, 4, 77] {
        let read = rows(picture, 0);
        viz.asks(ONE, read);
        viz.told_rows(ONE, read, None);
    }
    // Nobody is there to hear of it, and then another.
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::Drop(10));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    viz.asks(ONE, fails);
    viz.connect(ONE);
    viz.pictures(ONE, &[(1, 10)], &[]);
    viz.drew_pictures(ONE, &[10], &[]);
    viz.asks(ONE, fails);
    viz.reads(10).done(Some(vec![1]));
    viz.told_rows(ONE, fails, Some(&[1]));
    assert!(viz.reads.is_empty());
    viz.end();
}

/// A process that reads another before it has heard of the last sends what no renderer does;
/// it hears of the last all the same. Others read at the same time.
#[test]
fn a_process_reads_one_at_a_time() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.connect(OTHER);
    for (process, width) in [(ONE, 10), (OTHER, 20)] {
        viz.pictures(process, &[(1, width)], &[]);
        viz.drew_pictures(process, &[width], &[]);
    }
    let (its, others) = (rows(1, 0), rows(1, 0));
    viz.asks(ONE, its);
    viz.asks(OTHER, others);
    let (reading, other) = (viz.reads(10), viz.reads(20));
    viz.asks(ONE, rows(1, 1));
    viz.told(Told::BadMessage(ONE, FrameSinkBadMessage::GpuRaster));
    other.done(Some(vec![2]));
    viz.told_rows(OTHER, others, Some(&[2]));
    reading.done(Some(vec![1]));
    viz.told_rows(ONE, its, Some(&[1]));
    assert!(viz.reads.is_empty());
    viz.end();
}

/// A process whose tiles aren't drawn any more hears of what it reads, and not that they are
/// drawn again on another device.
#[test]
fn a_process_that_failed_hears_of_what_it_reads() {
    let failed = Err(TilesNotDrawn::Failed);
    let mut viz = Viz::new(true, SharedImageLimits::default(), [failed, failed]);
    viz.connect(ONE);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, ON));
    viz.tiles(ONE, TAB, &[(1, 10)]);
    viz.tiles(ONE, TAB, &[(2, 20)]);
    viz.drew(ONE, &[10]);
    viz.drew(ONE, &[20]);
    // Once.
    viz.told(Told::GpuRaster(ONE, OFF));
    viz.told_of_lost([TAB, SUBFRAME]);
    viz.asks(ONE, rows(1, 0));
    viz.told_rows(ONE, rows(1, 0), None);
    viz.send(VizMsg::Display(DisplayMsg::LoseContext));
    draw(&viz);
    viz.told_of_lost([TAB, SUBFRAME, OTHERS]);
    viz.compile();
    viz.connect(OTHER);
    viz.told(Told::GpuRaster(OTHER, ON));
    viz.end();
}

/// A part of a tile that isn't there takes no room.
#[test]
fn a_part_of_what_isnt_there_gives_its_room_back() {
    let limits = SharedImageLimits {
        images_per_client: 1,
        ..SharedImageLimits::default()
    };
    // The other's says when what came of the first is heard.
    let results = [Ok(()), Err(TilesNotDrawn::Failed)];
    let mut viz = Viz::new(true, limits, results);
    viz.compile();
    viz.parts(ONE, TAB, &[(1, 10, Some(77))]);
    viz.drew_parts(ONE, &[10], &[None]);
    viz.tiles(OTHER, OTHERS, &[(1, 10)]);
    viz.drew(OTHER, &[10]);
    viz.told_of_lost([OTHERS]);
    viz.tiles(ONE, TAB, &[(2, 10)]);
    viz.drew(ONE, &[10]);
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

/// What a process says of its images goes to the renderer once it has begun, in
/// order, till it lets go of them all, or its channel is over.
#[test]
fn a_processs_images_are_made_once_it_has_begun() {
    let limits = SharedImageLimits {
        raster_image_bytes_per_client: 16,
        bytes: 16,
        ..SharedImageLimits::default()
    };
    let viz = Viz::new(true, limits, []);
    viz.connect(ONE);
    let images = [(4, 1, 2), (5, 1, 1)];
    let build = || {
        viz.sends(ONE, &images);
        viz.lets_go(ONE, &[4]);
        viz.sends(ONE, &[(6, 1, 3)]);
    };
    let built = || {
        viz.made(ONE, &images);
        viz.did(Did::LetGoOfImages(tiles_of(ONE), vec![4]));
        viz.made(ONE, &[(6, 1, 3)]);
    };
    // It builds on what isn't there.
    build();
    // Each time there is all the room, and they may be called as before.
    for _ in 0..2 {
        viz.begins(ONE);
        build();
        built();
    }
    viz.says(ONE, GpuRasterMsg::LetGo);
    viz.did(Did::LetGo(tiles_of(ONE)));
    build();
    viz.begins(ONE);
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    build();
    viz.begins(OTHER);
    viz.end();
}

/// Images that no renderer sends, or past its limit, are the process's bad message,
/// once, and aren't made.
#[test]
fn images_past_a_processs_limit_are_its_bad_message() {
    let limits = SharedImageLimits {
        raster_image_bytes_per_client: 16,
        ..SharedImageLimits::default()
    };
    for wrong in [&[(7, 1, 3), (8, 1, 2)][..], &[(7, 1, 1), (7, 1, 1)]] {
        let mut viz = Viz::new(true, limits, []);
        viz.connect(ONE);
        viz.compile();
        let on = GpuRasterClientMsg::On {
            image_bytes: 16,
            canvas_bytes: limits.canvas_bytes_per_client,
        };
        viz.told(Told::GpuRaster(ONE, on));
        for _ in 0..2 {
            viz.begins(ONE);
            viz.sends(ONE, wrong);
            viz.did(Did::NoMore(ONE, NoMoreTiles::Refused));
            viz.lets_go(ONE, &[7]);
        }
        viz.begins(OTHER);
        viz.told(Told::BadMessage(ONE, FrameSinkBadMessage::GpuRaster));
        // The other's limit is its own.
        viz.sends(OTHER, &[(1, 1, 4)]);
        viz.made(OTHER, &[(1, 1, 4)]);
        viz.end();
    }
}

/// The images that a process's batches draw themselves count as those that it sends:
/// they are let go of as those are, and past its limit, or called as another that
/// it has, they are its bad message. The GPU is to draw nothing for it from then on,
/// which it hears before it has them.
#[test]
fn images_that_batches_draw_are_their_processs_too() {
    let limits = SharedImageLimits {
        images_per_client: 2,
        raster_image_bytes_per_client: 16,
        ..SharedImageLimits::default()
    };
    for (wrong, is_told) in [(&[(9, 3)][..], true), (&[(7, 1)], true), (&[(9, 3)], false)] {
        let mut viz = Viz::new(true, limits, []);
        viz.connect(ONE);
        viz.compile();
        let on = GpuRasterClientMsg::On {
            image_bytes: 16,
            canvas_bytes: limits.canvas_bytes_per_client,
        };
        viz.told(Told::GpuRaster(ONE, on));
        viz.begins(ONE);
        viz.sends(ONE, &[(7, 1, 1)]);
        viz.made(ONE, &[(7, 1, 1)]);
        viz.with_images(ONE, TAB, (1, 10), &[(8, 2), (3, 1)]);
        viz.drew_images(ONE, 10, &[(8, 2), (3, 1)]);
        viz.lets_go(ONE, &[8]);
        viz.did(Did::LetGoOfImages(tiles_of(ONE), vec![8]));
        viz.with_images(ONE, SUBFRAME, (1, 20), &[(8, 1)]);
        viz.drew_images(ONE, 20, &[(8, 1)]);
        let bad = |why| Told::BadMessage(ONE, why);
        if !is_told {
            // The browser is ending it already.
            viz.tiles(ONE, TAB, &[(77, 5)]);
            viz.drew(ONE, &[5]);
            viz.did(Did::Drop(5));
            viz.told(bad(FrameSinkBadMessage::SharedImagesPastLimit));
        }
        viz.with_images(ONE, TAB, (2, 30), wrong);
        viz.did(Did::NoMore(ONE, NoMoreTiles::Refused));
        viz.drew_images(ONE, 30, wrong);
        if is_told {
            viz.told(bad(FrameSinkBadMessage::GpuRaster));
        }
        viz.end();
    }
}

/// A process's recorders each have images of their own, called as they like and as
/// many bytes as its limit, and let go of them apart. What one of them is refused for,
/// none of them is drawn for any more; nor is any once the channel is over.
#[test]
fn a_processs_recorders_have_their_images_apart() {
    let limits = SharedImageLimits {
        raster_image_bytes_per_client: 16,
        ..SharedImageLimits::default()
    };
    let of = |recorder| RecorderId {
        process: ONE,
        recorder,
    };
    let recorders = [RasterRecorder::Tiles, RasterRecorder::Canvases].map(of);
    let [tiles, canvases] = recorders;
    let viz = Viz::new(true, limits, []);
    viz.connect(ONE);
    let sends = |of, images| {
        viz.says_as(of, GpuRasterMsg::Images(pixels(images)));
    };
    let made = |of, images| {
        let ImagePixels { parts, pixels } = pixels(images);
        let pixels = bytes_of(&pixels.into());
        viz.did(Did::Images(of, parts.into_iter().collect(), pixels));
    };
    let begins = |of| {
        viz.says_as(of, GpuRasterMsg::Begin);
        viz.did(Did::Begin(of));
    };
    for of in recorders {
        begins(of);
        sends(of, &[(7, 1, 4)]);
        made(of, &[(7, 1, 4)]);
    }
    viz.says_as(tiles, GpuRasterMsg::LetGo);
    viz.did(Did::LetGo(tiles));
    // What builds on what isn't there, and the other's image, which still is.
    sends(tiles, &[(8, 1, 1)]);
    let gone = BoundedVec::try_new(vec![7]).unwrap();
    viz.says_as(canvases, GpuRasterMsg::LetGoOfImages(gone));
    viz.did(Did::LetGoOfImages(canvases, vec![7]));
    begins(tiles);
    sends(tiles, &[(9, 1, 1)]);
    made(tiles, &[(9, 1, 1)]);
    // Past the canvases' limit.
    sends(canvases, &[(1, 1, 5)]);
    viz.did(Did::NoMore(ONE, NoMoreTiles::Refused));
    viz.told(Told::BadMessage(ONE, FrameSinkBadMessage::GpuRaster));
    sends(tiles, &[(10, 1, 1)]);
    for of in recorders {
        begins(of);
    }
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    for of in recorders {
        sends(of, &[(2, 1, 1)]);
    }
    viz.begins(OTHER);
    viz.end();
}

/// Canvases' pictures are their process's images, as its tiles are, within a limit of
/// their own. The next of one is drawn over the one it had, however soon after that is
/// let go of, and is a picture whether that is there or not.
#[test]
fn a_canvass_picture_is_drawn_over_the_one_it_had() {
    // Room for two of them, each as large as a tile.
    let limits = SharedImageLimits {
        bytes_per_client: 40,
        canvas_bytes_per_client: 80,
        ..SharedImageLimits::default()
    };
    let viz = Viz::new(true, limits, []);
    let canvases = canvases_of(ONE);
    let picture = |mailbox, of: Option<u64>| BatchTile {
        mailbox: Mailbox(mailbox),
        size: Size::new(10, 1),
        over: of.map_or(DrawnOver::Nothing, |of| {
            let picture = Mailbox(of);
            DrawnOver::Picture(LentPicture { picture, image: 3 })
        }),
    };
    let draws = |pictures| viz.batch_of(canvases, None, pictures, &[], &[]);
    let destroy = |mailbox| {
        viz.says_as(canvases, GpuRasterMsg::DestroyPicture(Mailbox(mailbox)));
    };
    // Called as a picture is, which that isn't.
    viz.tiles(ONE, TAB, &[(2, 10)]);
    viz.drew(ONE, &[10]);
    draws(vec![picture(2, None)]);
    viz.drew_batch_of(canvases, &[10], &[], &[], &[]);
    draws(vec![picture(3, Some(2))]);
    destroy(2);
    viz.drew_batch_of(canvases, &[10], &[Some(10)], &[], &[]);
    viz.did(Did::Drop(10));
    draws(vec![picture(4, Some(2))]);
    viz.drew_batch_of(canvases, &[10], &[None], &[], &[]);
    // It is there for the next, and one more is one too many.
    draws(vec![picture(5, Some(4))]);
    viz.drew_batch_of(canvases, &[10], &[Some(10)], &[], &[]);
    viz.did(Did::Drop(10));
    let bad = FrameSinkBadMessage::SharedImagesPastLimit;
    viz.told(Told::BadMessage(ONE, bad));
    viz.end();
}

/// A batch is lent the pictures of its process's canvases that are there by then, however
/// soon after they are let go of: one that is gone, or is another process's or a tile, it
/// draws without, and itself.
#[test]
fn a_batch_is_lent_its_processs_pictures() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    for (process, mailbox, width) in [(ONE, 1, 10), (ONE, 2, 20), (OTHER, 3, 30)] {
        viz.pictures(process, &[(mailbox, width)], &[]);
        viz.drew_pictures(process, &[width], &[]);
    }
    viz.tiles(ONE, TAB, &[(4, 40)]);
    viz.drew(ONE, &[40]);
    let destroy = |picture| {
        let destroy = GpuRasterMsg::DestroyPicture(Mailbox(picture));
        viz.says_as(canvases_of(ONE), destroy);
    };
    viz.pictures(ONE, &[(5, 50)], &[(9, 2), (3, 1), (6, 3), (7, 4), (8, 5)]);
    destroy(1);
    let lent = [
        (9, Some(20)),
        (3, Some(10)),
        (6, None),
        (7, None),
        (8, None),
    ];
    viz.drew_pictures(ONE, &[50], &lent);
    viz.did(Did::Drop(10));
    viz.pictures(ONE, &[(6, 60)], &[(9, 2), (3, 1)]);
    viz.drew_pictures(ONE, &[60], &[(9, Some(20)), (3, None)]);
    viz.end();
}

/// A batch of canvases is drawn with the videos' pictures that came with it, each as it was
/// said to be made RGB: one that didn't is none.
#[test]
fn a_batch_has_the_videos_that_came_with_it() {
    let images = GpuSharedImages::new();
    let _renderer = WgpuRenderer::offscreen(Size::new(8, 8), images.clone()).unwrap();
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    let id = |number| DecodedPictureId {
        decoder: VideoDecoderId(1),
        number,
    };
    let (give_back, given_back) = bounded::<()>(0);
    drawing_tests::video::decoded::leave(&images, ONE, id(2), give_back);
    let its = images.decoded_picture_to_read(ONE, id(2)).unwrap();
    images.release_decoded_picture(ONE, id(2));
    let conversions = [VideoRotation::None, VideoRotation::Half].map(|rotation| VideoConversion {
        color_space: drawing_tests::video::HD,
        rotation,
        is_flipped: false,
    });
    let video = |number, conversion| LentVideo {
        picture: id(number),
        conversion,
        image: number + 20,
    };
    let videos = vec![video(1, conversions[0]), video(2, conversions[1])];
    let tile = BatchTile {
        mailbox: Mailbox(1),
        size: Size::new(10, 1),
        over: DrawnOver::Nothing,
    };
    let batch = TileBatch {
        sink: None,
        tiles: BoundedVec::try_new(vec![tile]).unwrap(),
        images: BoundedVec::new(),
        lent: BoundedVec::new(),
        videos: BoundedVec::try_new(videos).unwrap(),
        words: 0,
        commands: BoundedVec::new(),
    };
    let of = canvases_of(ONE);
    let msg = ToGpuRaster {
        recorder: of.recorder,
        msg: GpuRasterMsg::Draw(batch),
    };
    let held = HeldForRaster(vec![None, Some(Arc::new(its))]);
    viz.send(VizMsg::GpuRasterFrom(ONE, msg, held));
    viz.did(Did::Draw {
        of,
        widths: vec![10],
        parts: Vec::new(),
        images: Vec::new(),
        lent: Vec::new(),
        videos: vec![(21, conversions[0], false), (22, conversions[1], true)],
        words: 0,
        commands: Vec::new(),
    });
    viz.end();
    assert_eq!(given_back.try_recv(), Err(TryRecvError::Disconnected));
}

/// A process's canvases' pictures are there after its sinks are gone, till it says that they
/// are all lost, or its channel is over: others' are there still.
#[test]
fn canvases_pictures_are_there_as_long_as_their_process() {
    // Room for one of each.
    let limits = SharedImageLimits {
        canvas_bytes_per_client: 40,
        ..SharedImageLimits::default()
    };
    let viz = Viz::new(true, limits, []);
    let draws = |process| {
        viz.pictures(process, &[(1, 10)], &[]);
        viz.drew_pictures(process, &[10], &[]);
    };
    for process in [ONE, OTHER] {
        viz.connect(process);
        draws(process);
    }
    for sink in [TAB, SUBFRAME] {
        viz.send(VizMsg::InvalidateFrameSinkId(sink));
    }
    let are_there = |process| {
        viz.asks(process, rows(1, 0));
        viz.reads(10).done(None);
        viz.told_rows(process, rows(1, 0), None);
    };
    are_there(ONE);
    viz.says_as(canvases_of(ONE), GpuRasterMsg::DestroyPictures(Mailbox(2)));
    viz.did(Did::Drop(10));
    are_there(OTHER);
    // There is its room again, both times.
    draws(ONE);
    are_there(ONE);
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::Drop(10));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    are_there(OTHER);
    viz.connect(ONE);
    draws(ONE);
    are_there(ONE);
    viz.end();
}

/// Images that there is no room for, with everyone's tiles and images, or that the
/// GPU doesn't make, are no bad message, as those that a batch draws aren't: the
/// process draws its tiles itself from then on, and hears that those it had are gone.
/// Their room is others' again.
#[test]
fn a_process_whose_images_have_no_room_draws_its_tiles_itself() {
    let limits = SharedImageLimits {
        bytes: 40 + 40 + 100,
        ..SharedImageLimits::default()
    };
    let not_made = (3, NOT_MADE, 1);
    for (images, is_past, is_batchs) in [
        ([(3, 5, 4)], true, false),
        ([not_made], false, false),
        ([(3, 20, 1)], true, true),
    ] {
        let dropped = is_batchs.then_some(Err(TilesNotDrawn::Dropped));
        let results: Vec<_> = [Ok(()), Ok(())].into_iter().chain(dropped).collect();
        let mut viz = Viz::new(true, limits, results);
        for process in [ONE, OTHER] {
            viz.connect(process);
        }
        viz.compile();
        let mut on = [(); 2].map(|()| viz.told.recv_timeout(BUSY).unwrap());
        on.sort_by_key(|told| matches!(told, Told::GpuRaster(OTHER, _)));
        assert_eq!(on, [ONE, OTHER].map(|process| Told::GpuRaster(process, ON)));

        for (process, sink) in [(ONE, TAB), (OTHER, OTHERS)] {
            viz.begins(process);
            viz.tiles(process, sink, &[(1, 10)]);
            viz.drew(process, &[10]);
        }
        viz.sends(ONE, &[(2, 5, 2)]);
        viz.made(ONE, &[(2, 5, 2)]);
        if is_batchs {
            let images = images.map(|(image, width, _)| (image, width));
            viz.with_images(ONE, TAB, (2, 1), &images);
            viz.did(Did::NoMore(ONE, NoMoreTiles::Refused));
            viz.drew_images(ONE, 1, &images);
        } else {
            viz.sends(ONE, &images);
            if is_past {
                viz.did(Did::NoMore(ONE, NoMoreTiles::Refused));
            } else {
                viz.made(ONE, &images);
            }
        }
        viz.told(Told::GpuRaster(ONE, OFF));
        viz.told_of_lost([TAB, SUBFRAME]);
        // Nothing builds on them, and the other has all the room but the tiles'.
        viz.sends(ONE, &[(4, 1, 1)]);
        viz.sends(OTHER, &[(1, 5, 5)]);
        viz.made(OTHER, &[(1, 5, 5)]);
        // Nor is there any for tiles then.
        viz.tiles(OTHER, OTHERS, &[(2, 1)]);
        viz.drew(OTHER, &[1]);
        viz.did(Did::Drop(1));
        viz.told(Told::GpuRaster(OTHER, on_with(0)));
        viz.told_of_lost([OTHERS]);
        viz.end();
    }
}

/// Once there is no memory for an image of a process's, be it a canvas's picture or not,
/// its canvases may have half of what they had then, which it hears before it hears that
/// they are lost: once, till it has let go of them. So its page, which draws them again at
/// once, gets to where there is room for them.
#[test]
fn a_process_that_had_no_memory_may_have_less_for_its_canvases() {
    let limits = SharedImageLimits {
        bytes: 50 * 4,
        ..SharedImageLimits::default()
    };
    let mut viz = Viz::new(true, limits, []);
    viz.connect(ONE);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, ON));
    viz.connect(OTHER);
    viz.told(Told::GpuRaster(OTHER, ON));
    let draws = |mailbox, width| {
        viz.pictures(ONE, &[(mailbox, width)], &[]);
        viz.drew_pictures(ONE, &[width], &[]);
    };
    let lets_go_before = |mailbox| {
        let destroy = GpuRasterMsg::DestroyPictures(Mailbox(mailbox));
        viz.says_as(canvases_of(ONE), destroy);
    };
    viz.tiles(OTHER, OTHERS, &[(1, 10)]);
    viz.drew(OTHER, &[10]);

    draws(0, 12);
    draws(1, 12);
    draws(2, 20);
    viz.did(Did::Drop(20));
    viz.told(Told::GpuRaster(ONE, on_with(24 * 4 / 2)));
    viz.told_of_lost([TAB, SUBFRAME]);
    // On its way still, as it has let go of some: it may have no less for it.
    lets_go_before(1);
    viz.did(Did::Drop(12));
    draws(3, 30);
    viz.did(Did::Drop(30));
    lets_go_before(4);
    viz.did(Did::Drop(12));

    // The GPU has none, for one that came with its pixels.
    draws(4, 10);
    let create = CompositorFrameSinkMsg::CreateSharedImage {
        mailbox: Mailbox(1),
        size: Size::new(NOT_MADE, 1),
        format: protocol::viz::SharedImageFormat::Rgba8Premul,
        pixels: bytes::Bytes::from_static(&[0; NOT_MADE as usize * 4]).into(),
    };
    viz.send(VizMsg::FrameSink(TAB, create));
    viz.did(Did::Make);
    viz.told(Told::GpuRaster(ONE, on_with(10 * 4 / 2)));
    viz.told_of_lost([TAB, SUBFRAME]);
    lets_go_before(5);
    viz.did(Did::Drop(10));

    // A tile has no room, for what others have since.
    draws(5, 5);
    viz.tiles(OTHER, OTHERS, &[(2, 35)]);
    viz.drew(OTHER, &[35]);
    viz.tiles(ONE, TAB, &[(1, 1)]);
    viz.drew(ONE, &[1]);
    viz.did(Did::Drop(1));
    viz.told(Told::GpuRaster(ONE, on_with(5 * 4 / 2)));
    viz.told_of_lost([TAB, SUBFRAME]);
    lets_go_before(6);
    viz.did(Did::Drop(5));

    // Nothing of it is drawn after this, whatever it is told.
    viz.begins(ONE);
    viz.sends(ONE, &[(1, 12, 1)]);
    viz.did(Did::NoMore(ONE, NoMoreTiles::Refused));
    viz.told(Told::GpuRaster(ONE, OFF));
    viz.told_of_lost([TAB, SUBFRAME]);
    draws(6, 1);
    lets_go_before(7);
    viz.did(Did::Drop(1));
    draws(7, 20);
    viz.did(Did::Drop(20));
    viz.told_of_lost([TAB, SUBFRAME]);
    viz.end();
}

/// What there is no memory for while the GPU draws no tiles yet is heard as it does. Nor
/// may a process have more for having had more than it was told.
#[test]
fn a_process_hears_how_much_its_canvases_may_have_once_the_gpu_draws() {
    let limits = SharedImageLimits {
        bytes: 50 * 4,
        ..SharedImageLimits::default()
    };
    let mut viz = Viz::new(true, limits, []);
    viz.connect(ONE);
    for (mailbox, width) in [(1, 40), (2, 11)] {
        viz.pictures(ONE, &[(mailbox, width)], &[]);
        viz.drew_pictures(ONE, &[width], &[]);
    }
    viz.did(Did::Drop(11));
    viz.told_of_lost([TAB, SUBFRAME]);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, on_with(40 * 4 / 2)));
    viz.says_as(canvases_of(ONE), GpuRasterMsg::DestroyPictures(Mailbox(3)));
    viz.did(Did::Drop(40));
    for (mailbox, width) in [(3, 44), (4, 10)] {
        viz.pictures(ONE, &[(mailbox, width)], &[]);
        viz.drew_pictures(ONE, &[width], &[]);
    }
    viz.did(Did::Drop(10));
    viz.told_of_lost([TAB, SUBFRAME]);
    viz.end();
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
            Ok(Told::GpuRaster(process, msg)) if msg == ON => process.0,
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
