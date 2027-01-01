use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use base::SequenceNumber;
use crossbeam_channel::Receiver;
use gfx::Size;
use ipc::TimeTicks;
use protocol::gpu_raster::{BatchImage, DrawnOver, ImagePart, PresentedPicture, RasterRecorder};
use protocol::viz::{
    AggregatedHitTestRegion, ChildProcessId, CompositorFrame, CompositorFrameSinkClientMsg,
    CopyOutputRequestId, CopyOutputResult, DecodedPictureId, FrameSinkBadMessage, FrameSinkClient,
    FrameSinkId, GpuInfo, LocalSurfaceId, Mailbox, SharedImage, SharedImageFormat,
    SharedImageLimits, SharedImageOf, ShownVideoFrame, VideoFrame, VideoFramesShown, VideoStreamId,
    VizHostMsg, YuvColorSpace, is_shared_image,
};
use protocol::webgl::{VideoConversion, WebGlPictureId};
use protocol::{BoundedVec, SharedBuffer};
use viz_platform::DEFAULT_VSYNC_INTERVAL;

/// A shared image as its renderer keeps it (its texture): what Viz's table
/// and the frames that draw it hold. The renderer that made it knows what
/// is behind it; it never leaves Viz.
pub type SharedImageHandle = Arc<dyn Any + Send + Sync>;

/// Why a renderer made no shared image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedImageFailure {
    /// No GPU to put it on (none yet, or a lost one not made again yet),
    /// or a renderer that keeps no shared images: every client is told of
    /// a new GPU (`CompositorFrameSinkClientMsg::ContextLost`), and makes
    /// its images again.
    NoGpu,
    /// The GPU had no memory for it: its client's process is told
    /// ([`TellClient::ContextLost`]).
    OutOfMemory,
    /// There is no such picture of a decoder's: it is another image already,
    /// or its decoder has gone. The client isn't told: it was the one to let
    /// the decoder go, or hears of it by the decoder's own way.
    NoPicture,
}

/// One of the recorders of a renderer process, which has what its tiles are drawn
/// with to itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RecorderId {
    pub process: ChildProcessId,
    pub recorder: RasterRecorder,
}

/// What is done for a recorder before its next tiles are drawn, if any are
/// (`protocol::gpu_raster::GpuRasterMsg`).
#[derive(Debug)]
pub enum BeforeTiles {
    /// What comes builds on nothing that came before.
    Begin,
    LetGoOfImages(Vec<u64>),
    /// Rows of images, one part after another in `pixels`.
    Images {
        parts: Vec<ImagePart>,
        pixels: SharedBuffer,
    },
    /// It keeps nothing of what its tiles were drawn with.
    LetGo,
}

/// Why no tiles of a renderer process's are drawn any more, whichever of its
/// recorders' they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoMoreTiles {
    /// It draws them itself, for as long as it has its channel: its recorders are
    /// refused, begun anew or not.
    Refused,
    /// Its channel is over.
    Gone,
}

/// Tiles that a recorder has the GPU draw (`protocol::gpu_raster::TileBatch`).
pub struct Tiles<'a> {
    pub of: RecorderId,
    pub tiles: &'a [TileToDraw<'a>],
    /// What the commands draw between them, for these and later ones to be
    /// drawn with: [`BeforeTiles::LetGoOfImages`] lets go of them too.
    pub images: &'a [BatchImage],
    pub lent: &'a [Lent<'a>],
    pub videos: Vec<VideoToLend>,
    /// How many words the commands are, in the buffers one after another.
    pub words: u32,
    pub commands: Vec<SharedBuffer>,
}

/// A tile of [`Tiles`].
pub struct TileToDraw<'a> {
    pub size: Size,
    pub over: DrawnOver,
    /// What it is drawn over, if that is there.
    pub was: Option<&'a SharedImageHandle>,
}

/// A picture that [`Tiles`] are drawn with.
pub struct Lent<'a> {
    /// What the commands call it.
    pub image: u64,
    /// If it is there.
    pub picture: Option<&'a SharedImageHandle>,
}

/// A video's picture that [`Tiles`] are drawn with, once it is made RGB.
pub struct VideoToLend {
    /// As [`Lent::image`].
    pub image: u64,
    pub conversion: VideoConversion,
    /// If it is there.
    pub(crate) picture: Option<Arc<PictureToRead>>,
}

/// Why none of a batch's tiles are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TilesNotDrawn {
    /// It came too late: of a device that is lost, or after another that isn't
    /// drawn, which its process is told of.
    Dropped,
    /// No recorder wrote it: the process's bad message.
    Invalid,
    /// The GPU has no memory for it, or something is broken: the process is to
    /// draw its tiles itself.
    Failed,
}

/// What a client is told of a shared image Viz didn't make for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TellClient {
    /// Nothing: it was made, it wasn't one to make (a frame that draws it
    /// draws nothing of it), or what its process was told still stands.
    Nothing,
    /// Its process asked for more than it may have: the browser ends it.
    BadMessage(ChildProcessId),
    /// There was no memory for it: its process's compositors let their
    /// tiles go and raster them again.
    ContextLost,
}

impl TellClient {
    /// Tells the clients, by their ends, what they are to hear of an
    /// image: a context lost, every sink of its process (`process`, as
    /// [`Display::sinks_in_process_of`] gives them), as its images are all
    /// counted together; what the browser is to hear instead (a bad
    /// message, which the browser ends the process for) is returned, for
    /// the browser's way.
    #[must_use]
    pub fn tell<'a>(
        self,
        process: impl IntoIterator<Item = &'a FrameSinkClient>,
    ) -> Option<VizHostMsg> {
        match self {
            Self::Nothing => None,
            Self::BadMessage(process) => Some(VizHostMsg::BadMessage(
                process,
                FrameSinkBadMessage::SharedImagesPastLimit,
            )),
            Self::ContextLost => {
                for client in process {
                    client.send(CompositorFrameSinkClientMsg::ContextLost);
                }
                None
            }
        }
    }
}

/// Callback invoked on the Viz thread whenever [`Display::draw_and_swap`]
/// produces a changed [`AggregatedHitTestRegion`] snapshot.
pub type HitTestObserver = Arc<dyn Fn(Arc<[AggregatedHitTestRegion]>) + Send + Sync>;

use crate::hit_test::HitTestAggregator;
use crate::picture_reader::{CanvasReading, PictureToRead};
use crate::presented::{DrawnPictures, PresentedCanvases};
use crate::raster_images::{ImagesRefused, RasterImages};
use crate::surface_aggregator::{
    ActivatedSurface, AggregatedFrame, OwnedAggregatedFrame, SurfaceAggregator, SurfaceManager,
};
use crate::video_streams::{Picture, Refresh};
use crate::webgl_images::{LetGo, PromisedImageLease, WebGlImages};

/// `viz::DirectRenderer`: draws an aggregated frame to some output.
pub trait DirectRenderer {
    /// The output surface changed size (physical pixels), or the window's
    /// scale (physical pixels a point of the platform's window).
    fn resize(&mut self, size: Size, scale: f32);
    /// Updates the theme-matched OS window backdrop color used by native
    /// compositor presenters behind the primary surface during resize.
    fn set_background_color(&mut self, _color: gfx::Color) {}
    /// Draws `frame` and presents / swaps.
    fn draw_frame(&mut self, frame: &AggregatedFrame<'_>);
    /// Draws `frame` as [`draw_frame`](Self::draw_frame) does, and returns
    /// a copy of the output as drawn (for copy requests).
    fn draw_frame_and_copy(
        &mut self,
        frame: &AggregatedFrame<'_>,
    ) -> Result<CopyOutputResult, CopyFailure> {
        self.draw_frame(frame);
        Err(CopyFailure::Unsupported)
    }
    /// Puts `pixels` (of `size`, which the caller has checked) on the GPU
    /// as a shared image, or says why it didn't.
    fn create_shared_image(
        &mut self,
        _size: Size,
        _pixels: Pixels<'_>,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        Err(SharedImageFailure::NoGpu)
    }
    /// The picture a decoder of `process`'s left on the GPU as `picture`, as
    /// a shared image whose samples stand for what `color_space` says, or
    /// why there is none.
    fn create_decoded_image(
        &mut self,
        _process: ChildProcessId,
        _picture: DecodedPictureId,
        _color_space: YuvColorSpace,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        Err(SharedImageFailure::NoPicture)
    }
    /// Does `what` before the next of `of`'s tiles are drawn: false, if the GPU
    /// couldn't, and no more of its process's are.
    fn before_tiles(&mut self, _of: RecorderId, _what: BeforeTiles) -> bool {
        true
    }
    /// Draws no more of `process`'s tiles.
    fn no_more_tiles(&mut self, _process: ChildProcessId, _why: NoMoreTiles) {}
    /// Has `reading` done of `picture`, a tile of a recorder's for canvases, without
    /// waiting for it.
    fn read_canvas(&mut self, _picture: &SharedImageHandle, _reading: CanvasReading) {}
    /// Draws `tiles`, and gives each one's shared image, or says why not. None
    /// for one a part of which is drawn, if what it was isn't there.
    fn draw_tiles(
        &mut self,
        _tiles: Tiles<'_>,
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        Err(TilesNotDrawn::Dropped)
    }
    /// `picture`, which WebGL drew for `process`, as a picture of canvases, if it is of
    /// `size`. None too if it isn't there any more, or the GPU draws nothing for that.
    fn draw_webgl(
        &mut self,
        _process: ChildProcessId,
        _picture: &SharedImageHandle,
        _size: Size,
    ) -> Result<Option<SharedImageHandle>, TilesNotDrawn> {
        Ok(None)
    }
    /// What hangs up once the shaders that draw tiles are compiled, or can't
    /// be: [`compiled`](Self::compiled) then says which. None while none are
    /// being compiled.
    fn compiling(&self) -> Option<&Receiver<Infallible>> {
        None
    }
    /// Whether it draws tiles from now on.
    fn compiled(&mut self) -> bool {
        false
    }
    /// Sends the GPU what the shared images made since the last call were
    /// made from: after a batch of them, not each.
    fn flush_shared_images(&mut self) {}
    /// Whether the GPU has yet to be done with what a shared image let go is
    /// to give back (a decoder's textures): what it is done with is given
    /// back by this, so it is asked again soon as long as that is so.
    fn still_reads(&self) -> bool {
        false
    }
    /// Lets go of what it kept to be used again, and hasn't used for long: how soon to have
    /// it do so again, if it keeps any more.
    fn let_go_of_unused(&self) -> Option<Duration> {
        None
    }
    /// Loses the GPU device as a driver reset would (`about:gpulost`);
    /// the next draw makes a new one.
    fn lose_context(&mut self) {}
    /// Whether it moved to a new GPU device since it was last asked: every
    /// client's shared images were on the old one, and each is told
    /// (Chromium's GPU process tells each command buffer's client,
    /// `CommandBufferClient::OnDestroyed`).
    fn took_new_device(&mut self) -> bool {
        false
    }
    /// Why it draws no more, once: it has no GPU device that draws (a
    /// lost one's next one couldn't be made, or can't draw). Viz tells the
    /// browser, which ends as closing it does.
    fn take_failure(&mut self) -> Option<String> {
        None
    }
    /// The GPU it draws with, for the browser (none if it draws with no
    /// GPU).
    fn gpu_info(&self) -> Option<GpuInfo> {
        None
    }
    /// Viz is ending: what was submitted to the GPU is finished, and the
    /// device let go if nothing else draws with it.
    fn shutdown(&mut self) {}
}

/// The bytes and number of each client process's shared images (all its
/// frame sinks'), and the bytes of all of them. What a frame still draws
/// after its image is destroyed isn't counted: it goes with the frame.
#[derive(Default)]
struct SharedImageUsage {
    by_process: HashMap<ChildProcessId, ProcessImages>,
    /// The images that each recorder's tiles are drawn with, of those that have
    /// begun to have some there.
    raster_images: HashMap<RecorderId, RasterImages>,
    /// All of these together.
    bytes: u64,
    /// The most each process's have taken, for the log.
    most: HashMap<ChildProcessId, u64>,
    /// What a process was told of images not made, as long as it stands:
    /// what comes of it is on its way, and it isn't told again till then
    /// (Chromium's GPU process stops the client's channel at the first,
    /// and takes nothing more from it).
    told: HashMap<ChildProcessId, Told>,
    /// The next image's number ([`SharedImageCharge::number`]).
    numbers: SequenceNumber<u64>,
}

/// What a client process's shared images are.
#[derive(Debug, Clone, Copy, Default)]
struct ProcessImages {
    /// The bytes of its videos' pictures.
    video_bytes: u64,
    /// Those of its canvases'.
    canvas_bytes: u64,
    /// Those of the rest: its tiles.
    bytes: u64,
    /// How many, of all of them.
    images: usize,
}

impl ProcessImages {
    /// The bytes those of `charge`'s kind take, which have a limit of
    /// their own.
    fn bytes_as(&mut self, charge: SharedImageCharge) -> &mut u64 {
        match charge.kind {
            ImageKind::Tile => &mut self.bytes,
            ImageKind::Video => &mut self.video_bytes,
            ImageKind::Canvas => &mut self.canvas_bytes,
        }
    }

    fn all_bytes(&self) -> u64 {
        let tiles_and_videos = self.bytes.saturating_add(self.video_bytes);
        tiles_and_videos.saturating_add(self.canvas_bytes)
    }
}

/// What a process was told of an image not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    /// Till it has none left of the images it had then, those numbered
    /// before `before`: told, its compositor destroys its tiles before it
    /// makes any again, and its videos' players their pictures, each on a
    /// thread of its own, so that it may never be without any at once.
    ContextLost { before: u64, left: usize },
    /// Till its sinks go: the browser is ending it.
    BadMessage,
}

/// Which of Viz's limits one more image is past.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Past {
    /// Its process's: its images, or their bytes.
    Process(&'static str),
    /// The bytes of every client's together.
    All,
}

/// Why Viz didn't make a client's shared image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotMade {
    /// Not one to make: of a sink Viz doesn't know (as one of a renderer
    /// being replaced), pixels not a texture's of its size, or a mailbox
    /// the client has an image of.
    Invalid,
    /// Past what its process may have, which a process whose compositor
    /// keeps its tiles, and its videos' pictures, to their memory never
    /// gets to: the compositor's limits are half of these.
    PastProcessLimit(ChildProcessId),
    /// No memory for it: every client's together are at Viz's limit, or
    /// the GPU had none.
    NoMemory(ChildProcessId),
}

/// Whose a shared image is, each with numbers of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ImageOwner {
    /// A frame sink's, which it goes with.
    Sink(FrameSinkId),
    /// A process's canvases', which go with its channel (Chromium's are all the
    /// channel's: `SharedImageInterface`): one page has those of another that is gone.
    Canvases(ChildProcessId),
}

/// What a client's shared image is, of the kinds that are counted apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageKind {
    Tile,
    /// A video's picture.
    Video,
    /// A 2D canvas's picture, which the GPU draws: one that a CPU did is in the
    /// tiles that show it.
    Canvas,
}

/// What a shared image is counted as: whose, its bytes, and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SharedImageCharge {
    process: ChildProcessId,
    bytes: u64,
    kind: ImageKind,
    /// In the order they are made, of every process's; 0 till it is.
    number: u64,
}

impl SharedImageCharge {
    /// Whose it is.
    pub(crate) fn process(&self) -> ChildProcessId {
        self.process
    }
}

impl SharedImageUsage {
    /// Which limit one more image, counted as `charge`, is past, if any.
    fn past(&self, charge: SharedImageCharge, limits: &SharedImageLimits) -> Option<Past> {
        let mut process = self
            .by_process
            .get(&charge.process)
            .copied()
            .unwrap_or_default();
        let (most, past) = match charge.kind {
            ImageKind::Tile => (limits.bytes_per_client, "the client's bytes"),
            ImageKind::Video => (
                limits.video_bytes_per_client,
                "the client's videos' pictures' bytes",
            ),
            ImageKind::Canvas => (
                limits.canvas_bytes_per_client,
                "the client's canvases' pictures' bytes",
            ),
        };
        if process.images >= limits.images_per_client {
            Some(Past::Process("the client's images"))
        } else if process.bytes_as(charge).saturating_add(charge.bytes) > most {
            Some(Past::Process(past))
        } else if self.bytes.saturating_add(charge.bytes) > limits.bytes {
            Some(Past::All)
        } else {
            None
        }
    }

    /// Whether `process` is to be told of a bad message now: once.
    fn tell_bad_message(&mut self, process: ChildProcessId) -> bool {
        self.told.insert(process, Told::BadMessage) != Some(Told::BadMessage)
    }

    /// Whether `process` is to be told its context is lost now: not if what
    /// it was told before stands.
    fn tell_context_lost(&mut self, process: ChildProcessId) -> bool {
        if self.told.contains_key(&process) {
            return false;
        }
        let left = self.by_process.get(&process).map_or(0, |has| has.images);
        let before = self.numbers.peek();
        self.told
            .insert(process, Told::ContextLost { before, left });
        true
    }

    /// `process` destroyed an image: with none left of those it had, the
    /// context lost it was told of has been answered.
    fn destroyed(&mut self, process: ChildProcessId) {
        if let Some(Told::ContextLost { left: 0, .. }) = self.told.get(&process) {
            self.told.remove(&process);
        }
    }

    /// The process's bytes and images now, if its bytes are more than
    /// they have been.
    fn add(&mut self, charge: &mut SharedImageCharge) -> Option<(u64, usize)> {
        charge.number = self.numbers.get_next();
        let charge = *charge;
        let process = self.by_process.entry(charge.process).or_default();
        let bytes = process.bytes_as(charge);
        *bytes = bytes.saturating_add(charge.bytes);
        process.images = process.images.saturating_add(1);
        self.bytes = self.bytes.saturating_add(charge.bytes);
        let now = (process.all_bytes(), process.images);
        let most = self.most.entry(charge.process).or_default();
        (now.0 > *most).then(|| {
            *most = now.0;
            now
        })
    }

    /// A process with none left is forgotten (one that ended has none).
    fn remove(&mut self, charge: SharedImageCharge) {
        if let Some(Told::ContextLost { before, left }) = self.told.get_mut(&charge.process)
            && charge.number < *before
        {
            *left = left.saturating_sub(1);
        }
        if let Some(process) = self.by_process.get_mut(&charge.process) {
            let bytes = process.bytes_as(charge);
            *bytes = bytes.saturating_sub(charge.bytes);
            process.images = process.images.saturating_sub(1);
            if process.images == 0 {
                self.by_process.remove(&charge.process);
            }
        }
        self.bytes = self.bytes.saturating_sub(charge.bytes);
    }
}

/// Why a renderer has no copy of the frame it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFailure {
    /// Its output can't be read back: the copy requests get `None`.
    Unsupported,
    /// It drew nothing this time (a window hidden or minimised has nothing
    /// to draw into): the copy requests wait for a frame that is drawn.
    NotDrawn,
}

/// Pure-CPU display state owned by `VizCompositorThread` (`SurfaceManager`,
/// `SurfaceAggregator`, `HitTestAggregator`, shared-image quota/lease table,
/// and pending `CopyOutputRequest`s), decoupled from the blocking
/// [`DirectRenderer`] on `CrGpuMain`.
pub(crate) struct DisplayCore {
    root_frame_sink: FrameSinkId,
    /// Of the clients that may submit (`FrameSinkManagerImpl`'s registered
    /// sinks): a frame from any other sink is dropped, as one from a
    /// renderer that has been replaced.
    pub(crate) surfaces: SurfaceManager,
    aggregator: SurfaceAggregator,
    /// The sinks the last frame drawn embedded: a new frame from one of
    /// them is drawn too.
    embedded: HashSet<FrameSinkId>,
    /// The videos the last frame drawn has, each with the picture it shows
    /// there: another needs a new draw.
    videos: HashMap<(FrameSinkId, VideoStreamId), Option<Mailbox>>,
    /// The same of the canvases that it has and that are shown past their
    /// pages, by their pictures' numbers.
    presented: DrawnPictures,
    /// What is presented of those, but for WebGL's.
    presented_canvases: PresentedCanvases,
    /// What the clients' WebGL contexts draw, on their thread.
    webgl_images: Arc<WebGlImages>,
    /// What the last hold here on one of those goes by.
    let_go: LetGo,
    /// The shared images each client made (`CreateSharedImage`) and hasn't
    /// destroyed, by the client's sink and its own number for each
    /// (Chromium's `SharedImageManager`, by mailbox): a client names its
    /// own alone. A frame holds those it draws too, so one destroyed is
    /// still drawn until its client's next frame.
    /// With what each is counted as.
    shared_images: HashMap<(ImageOwner, Mailbox), (SharedImageHandle, SharedImageCharge)>,
    /// What those take, a client process's and all of them (Chromium's
    /// `MemoryTracker`s, and the GPU process's `GpuPeakMemoryMonitor`),
    /// within `limits`.
    usage: SharedImageUsage,
    limits: SharedImageLimits,
    needs_draw: bool,
    /// Most recent physical output size passed to resize.
    output_size: Option<Size>,
    /// Answered by the next draw.
    copy_requests: Vec<CopyOutputRequestId>,
    /// Latest aggregated hit-test snapshot emitted on draw.
    hit_test_regions: Option<Arc<[AggregatedHitTestRegion]>>,
    /// Optional observer notified whenever [`Self::hit_test_regions`] changes.
    hit_test_observer: Option<HitTestObserver>,
    /// The sinks whose first frame has come (`FrameSinkManagerImpl`
    /// reports each one's first activation once): the registered ones and
    /// the root, forgotten as each is removed.
    first_activated: HashSet<FrameSinkId>,
}

impl DisplayCore {
    /// The clients' WebGL contexts draw the `webgl_images`, and the last hold on one goes by
    /// `let_go`.
    pub(crate) fn new(
        root_frame_sink: FrameSinkId,
        webgl_images: Arc<WebGlImages>,
        let_go: LetGo,
    ) -> Self {
        Self {
            root_frame_sink,
            surfaces: SurfaceManager::default(),
            aggregator: SurfaceAggregator::default(),
            embedded: HashSet::new(),
            videos: HashMap::new(),
            presented: DrawnPictures::default(),
            presented_canvases: PresentedCanvases::default(),
            webgl_images,
            let_go,
            shared_images: HashMap::new(),
            usage: SharedImageUsage::default(),
            limits: SharedImageLimits::default(),
            needs_draw: false,
            output_size: None,
            copy_requests: Vec::new(),
            hit_test_regions: None,
            hit_test_observer: None,
            first_activated: HashSet::new(),
        }
    }

    /// What the browser hears of `activated`: each sink's first frame,
    /// once (`OnFirstSurfaceActivation`), and every frame's token
    /// (`OnFrameTokenChanged`). The browser drops what it hears of a sink
    /// that isn't one of its tabs' (its own UI's, the root's, among them):
    /// a sink submits only while registered, but for the root, so Viz has
    /// no sink to leave out. Told of nothing only if nothing activated,
    /// which the hit test's update goes by.
    fn told(&mut self, activated: Vec<ActivatedSurface>) -> Vec<VizHostMsg> {
        let mut told = Vec::with_capacity(activated.len());
        for surface in activated {
            if self.first_activated.insert(surface.sink) {
                told.push(VizHostMsg::FirstSurfaceActivation(surface.sink));
            }
            told.push(VizHostMsg::FrameTokenChanged(
                surface.sink,
                surface.frame_token,
                surface.local_surface_id,
            ));
        }
        told
    }

    pub(crate) fn set_hit_test_observer(&mut self, observer: HitTestObserver) {
        self.hit_test_observer = Some(observer);
    }

    pub(crate) fn hit_test_regions(&self) -> Option<&Arc<[AggregatedHitTestRegion]>> {
        self.hit_test_regions.as_ref()
    }

    pub(crate) fn set_shared_image_limits(&mut self, limits: SharedImageLimits) {
        self.limits = limits;
    }

    pub(crate) fn add_frame_sink(&mut self, sink: FrameSinkId, process: ChildProcessId) {
        self.surfaces.processes.insert(sink, process);
    }

    /// The registered sinks of `sink`'s process, `sink` among them; none if
    /// it isn't registered.
    pub(crate) fn sinks_in_process_of(
        &self,
        sink: FrameSinkId,
    ) -> impl Iterator<Item = FrameSinkId> + '_ {
        self.sinks_of(self.surfaces.processes.get(&sink).copied())
    }

    /// Those of `process`, if any.
    pub(crate) fn sinks_of(
        &self,
        process: Option<ChildProcessId>,
    ) -> impl Iterator<Item = FrameSinkId> + '_ {
        self.surfaces
            .processes
            .iter()
            .filter(move |&(_, &of)| Some(of) == process)
            .map(|(&sink, _)| sink)
    }

    pub(crate) fn register_frame_sink_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) {
        if self.surfaces.register_hierarchy(parent, child) {
            self.needs_draw = true;
        }
    }

    pub(crate) fn unregister_frame_sink_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Vec<VizHostMsg> {
        let (removed, activated) = self.surfaces.unregister_hierarchy(parent, child);
        if removed || self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        self.told(activated)
    }

    pub(crate) fn has_pending_surfaces(&self) -> bool {
        self.surfaces.has_pending_surfaces()
    }

    pub(crate) fn tick_deadlines(&mut self) -> Vec<VizHostMsg> {
        let activated = self.surfaces.tick_deadlines();
        if self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        self.told(activated)
    }

    fn should_redraw_for(&self, activated: &[ActivatedSurface]) -> bool {
        activated
            .iter()
            .any(|a| a.sink == self.root_frame_sink || self.embedded.contains(&a.sink))
    }

    pub(crate) fn set_root_frame_sink(&mut self, sink: FrameSinkId) {
        self.root_frame_sink = sink;
        self.needs_draw = true;
    }

    pub(crate) fn submit_compositor_frame(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> Vec<VizHostMsg> {
        if sink != self.root_frame_sink && !self.surfaces.processes.contains_key(&sink) {
            tracing::debug!(?sink, "viz: dropping a frame of a sink it doesn't know");
            return Vec::new();
        }
        tracing::debug!(
            client_id = sink.client_id,
            sink_id = sink.sink_id,
            frame_token = frame.metadata.frame_token,
            quads = frame
                .render_pass_list
                .iter()
                .map(|pass| pass.quad_list.len())
                .sum::<usize>(),
            "viz: frame arrived"
        );
        // What the frame draws of its client's shared images, held with
        // it. A mailbox the client made no image for (one of a lost GPU,
        // or a bad one) has none, and its quads draw nothing.
        let process = self.surfaces.processes.get(&sink).copied();
        let images = frame
            .resource_list
            .iter()
            .filter_map(|resource| {
                let SharedImage { mailbox, of } = resource.shared_image;
                let owner = match of {
                    SharedImageOf::Sink => ImageOwner::Sink(sink),
                    SharedImageOf::Canvases => ImageOwner::Canvases(process?),
                };
                let (image, _) = self.shared_images.get(&(owner, mailbox))?;
                Some((resource.id, image.clone()))
            })
            .collect();
        let activated = self.surfaces.submit(sink, local_surface_id, frame, images);
        if self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        self.told(activated)
    }

    /// Validates `CreateSharedImage` authority, pixel size, mailbox uniqueness,
    /// and GPU memory quota, returning what it is counted as if accepted.
    pub(crate) fn validate_shared_image(
        &self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        size: Size,
        format: SharedImageFormat,
        pixel_bytes: usize,
    ) -> Result<SharedImageCharge, NotMade> {
        let kind = match format {
            SharedImageFormat::I420(_) => ImageKind::Video,
            _ => ImageKind::Tile,
        };
        let owner = ImageOwner::Sink(sink);
        self.validate_as(kind, owner, mailbox, size, format, pixel_bytes)
    }

    /// As [`Self::validate_shared_image`], for one that the GPU is to draw.
    pub(crate) fn validate_drawn_image(
        &self,
        owner: ImageOwner,
        mailbox: Mailbox,
        size: Size,
    ) -> Result<SharedImageCharge, NotMade> {
        let kind = match owner {
            ImageOwner::Sink(_) => ImageKind::Tile,
            ImageOwner::Canvases(_) => ImageKind::Canvas,
        };
        let format = SharedImageFormat::Rgba8Premul;
        let bytes = size.checked_byte_size().unwrap_or(usize::MAX);
        self.validate_as(kind, owner, mailbox, size, format, bytes)
    }

    fn validate_as(
        &self,
        kind: ImageKind,
        owner: ImageOwner,
        mailbox: Mailbox,
        size: Size,
        format: SharedImageFormat,
        pixel_bytes: usize,
    ) -> Result<SharedImageCharge, NotMade> {
        if !is_shared_image(size, format, pixel_bytes) {
            tracing::error!(
                ?owner,
                ?size,
                ?format,
                bytes = pixel_bytes,
                "viz: not a shared image's pixels"
            );
            return Err(NotMade::Invalid);
        }
        let bytes = format.texture_bytes(size).unwrap_or(u64::MAX);
        self.room_for(owner, mailbox, bytes, kind)
    }

    /// As [`Self::validate_shared_image`], for `CreateDecodedImage`. The
    /// picture's memory is its decoder's, which has it whether it is an
    /// image too or not: counted as an image of no bytes.
    pub(crate) fn validate_decoded_image(
        &self,
        sink: FrameSinkId,
        mailbox: Mailbox,
    ) -> Result<SharedImageCharge, NotMade> {
        self.room_for(ImageOwner::Sink(sink), mailbox, 0, ImageKind::Video)
    }

    /// What one more image of `owner`'s, `mailbox`, of `bytes`, is counted as, if
    /// it may have it.
    fn room_for(
        &self,
        owner: ImageOwner,
        mailbox: Mailbox,
        bytes: u64,
        kind: ImageKind,
    ) -> Result<SharedImageCharge, NotMade> {
        // The root's too: its images are counted with its process's.
        let Some(process) = self.process_of(owner) else {
            tracing::debug!(?owner, "viz: no shared image for a sink it doesn't know");
            return Err(NotMade::Invalid);
        };
        if self.shared_images.contains_key(&(owner, mailbox)) {
            tracing::error!(?owner, ?mailbox, "viz: a shared image made twice");
            return Err(NotMade::Invalid);
        }
        let charge = SharedImageCharge {
            process,
            bytes,
            kind,
            number: 0,
        };
        match self.usage.past(charge, &self.limits) {
            None => Ok(charge),
            Some(Past::Process(past)) => {
                tracing::error!(
                    ?owner,
                    bytes,
                    past,
                    "viz: a shared image past its client process's limit: a bad message"
                );
                Err(NotMade::PastProcessLimit(process))
            }
            Some(Past::All) => {
                tracing::warn!(
                    ?owner,
                    bytes,
                    all = self.usage.bytes,
                    "viz: every client's shared images at the limit: this one isn't made"
                );
                Err(NotMade::NoMemory(process))
            }
        }
    }

    /// The client's `CreateWebGlImage`: `picture`, which its process was promised, drawn or
    /// not yet. Its memory is its context's, as a decoder's picture's is the decoder's.
    pub(crate) fn create_webgl_image(
        &mut self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        picture: WebGlPictureId,
    ) -> TellClient {
        // Whether it may have one or not, nobody asks for this picture again.
        let process = self.surfaces.processes.get(&sink);
        let lease = process.and_then(|&process| self.take_webgl_image(process, picture));
        let owner = ImageOwner::Sink(sink);
        let charge = match self.room_for(owner, mailbox, 0, ImageKind::Tile) {
            Ok(charge) => charge,
            Err(not_made) => return self.refuse(not_made),
        };
        match lease {
            Some(lease) => self.insert_shared_image(owner, mailbox, Arc::new(lease), charge),
            None => tracing::debug!(?sink, ?picture, "viz: no such picture of WebGL's"),
        }
        TellClient::Nothing
    }

    /// What `process` was promised as `picture`: once.
    pub(crate) fn take_webgl_image(
        &self,
        process: ChildProcessId,
        picture: WebGlPictureId,
    ) -> Option<PromisedImageLease> {
        let image = self.webgl_images.take(process, picture)?;
        Some(PromisedImageLease::new(image, Arc::clone(&self.let_go)))
    }

    /// Some of the images that were promised are drawn, or never will be.
    pub(crate) fn images_settled(&mut self) -> Vec<VizHostMsg> {
        let activated = self.surfaces.images_settled();
        if self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        self.told(activated)
    }

    /// Whether `sink`'s newest frame waits for an image that is yet to be drawn.
    pub(crate) fn awaits_images(&self, sink: FrameSinkId) -> bool {
        self.surfaces.awaits_images(sink)
    }

    /// What the client is told of an image not made for it: once a
    /// process, till what it was told is answered.
    pub(crate) fn refuse(&mut self, not_made: NotMade) -> TellClient {
        match not_made {
            NotMade::Invalid => TellClient::Nothing,
            NotMade::PastProcessLimit(process) => {
                if self.usage.tell_bad_message(process) {
                    TellClient::BadMessage(process)
                } else {
                    TellClient::Nothing
                }
            }
            NotMade::NoMemory(process) => {
                if self.usage.tell_context_lost(process) {
                    TellClient::ContextLost
                } else {
                    TellClient::Nothing
                }
            }
        }
    }

    /// Counts what `what` does to the images that `of`'s tiles are drawn with:
    /// whether it is for the GPU to do. It isn't where it builds on something that
    /// isn't there any more. Once refused, its process has none, and the GPU is to
    /// draw nothing for it.
    pub(crate) fn before_tiles(
        &mut self,
        of: RecorderId,
        what: &BeforeTiles,
    ) -> Result<bool, ImagesRefused> {
        match what {
            BeforeTiles::Begin => {
                self.lose_raster_images_of(of);
                let none = RasterImages::default();
                self.usage.raster_images.insert(of, none);
                Ok(true)
            }
            BeforeTiles::LetGo => {
                self.lose_raster_images_of(of);
                Ok(true)
            }
            BeforeTiles::LetGoOfImages(gone) => {
                self.count_raster_images(of, |images, _, _| images.let_go(gone))
            }
            BeforeTiles::Images { parts, .. } => {
                self.count_raster_images(of, |images, most, room| images.take(parts, most, room))
            }
        }
    }

    /// As [`before_tiles`](Self::before_tiles), of `images` that a batch of its
    /// tiles draws itself.
    pub(crate) fn draw_raster_images(
        &mut self,
        of: RecorderId,
        images: &[BatchImage],
    ) -> Result<bool, ImagesRefused> {
        self.count_raster_images(of, |all, most, room| all.draw(images, most, room))
    }

    /// Has `count` count, with how many bytes the recorder's may be and how many
    /// there is room for.
    fn count_raster_images(
        &mut self,
        of: RecorderId,
        count: impl FnOnce(&mut RasterImages, u64, u64) -> Result<(), ImagesRefused>,
    ) -> Result<bool, ImagesRefused> {
        let room = self.limits.bytes.saturating_sub(self.usage.bytes);
        let Some(images) = self.usage.raster_images.get_mut(&of) else {
            return Ok(false);
        };
        let had = images.bytes();
        let done = count(images, self.limits.raster_image_bytes_per_client, room);
        let others = self.usage.bytes.saturating_sub(had);
        self.usage.bytes = others.saturating_add(images.bytes());
        let Err(refused) = done else {
            return Ok(true);
        };
        self.lose_raster_images(of.process);
        match refused {
            ImagesRefused::NoMemory => {
                let all = self.usage.bytes;
                tracing::warn!(?of, all, "viz: no memory for a process's tiles' images");
            }
            ImagesRefused::Invalid(why) => {
                tracing::error!(?of, why, "viz: a process's tiles' images: a bad message");
            }
        }
        Err(refused)
    }

    /// Whether the browser is to be told of a bad message of `process`'s: told
    /// already, it is ending it.
    pub(crate) fn tell_bad_message(&mut self, process: ChildProcessId) -> bool {
        self.usage.tell_bad_message(process)
    }

    /// The images that `process`'s tiles are drawn with are gone, whichever of its
    /// recorders' they are, and none builds on them.
    pub(crate) fn lose_raster_images(&mut self, process: ChildProcessId) {
        let recorders = self.usage.raster_images.keys();
        let its: Vec<_> = recorders
            .copied()
            .filter(|of| of.process == process)
            .collect();
        for of in its {
            self.lose_raster_images_of(of);
        }
    }

    /// As [`Self::lose_raster_images`], of one recorder's.
    fn lose_raster_images_of(&mut self, of: RecorderId) {
        if let Some(images) = self.usage.raster_images.remove(&of) {
            self.usage.bytes = self.usage.bytes.saturating_sub(images.bytes());
        }
    }

    /// What `process` is told once some of its images aren't as it left them:
    /// that they are all gone, unless it has yet to answer that.
    pub(crate) fn lose_images_of(&mut self, process: ChildProcessId) -> TellClient {
        self.refuse(NotMade::NoMemory(process))
    }

    /// The process that `owner` is of, if Viz knows it.
    pub(crate) fn process_of(&self, owner: ImageOwner) -> Option<ChildProcessId> {
        match owner {
            ImageOwner::Sink(sink) => self.surfaces.processes.get(&sink).copied(),
            ImageOwner::Canvases(process) => Some(process),
        }
    }

    /// `owner`'s image `mailbox`, if there is one.
    pub(crate) fn shared_image(
        &self,
        owner: ImageOwner,
        mailbox: Mailbox,
    ) -> Option<&SharedImageHandle> {
        let (image, _) = self.shared_images.get(&(owner, mailbox))?;
        Some(image)
    }

    /// A picture of a canvas of `process`'s, if there is that one, and how many bytes it is.
    pub(crate) fn canvas(
        &self,
        process: ChildProcessId,
        mailbox: Mailbox,
    ) -> Option<(&SharedImageHandle, u64)> {
        let owner = ImageOwner::Canvases(process);
        let (image, charge) = self.shared_images.get(&(owner, mailbox))?;
        Some((image, charge.bytes))
    }

    /// How many bytes the pictures of `process`'s canvases are now.
    pub(crate) fn canvas_bytes_of(&self, process: ChildProcessId) -> u64 {
        let images = self.usage.by_process.get(&process);
        images.map_or(0, |images| images.canvas_bytes)
    }

    pub(crate) fn insert_shared_image(
        &mut self,
        owner: ImageOwner,
        mailbox: Mailbox,
        image: SharedImageHandle,
        mut charge: SharedImageCharge,
    ) {
        let most_yet = self.usage.add(&mut charge);
        self.shared_images.insert((owner, mailbox), (image, charge));
        if let Some((bytes, images)) = most_yet {
            tracing::debug!(
                process = charge.process.0,
                bytes,
                images,
                all = self.usage.bytes,
                "viz: a client process's shared images at their most yet"
            );
        }
    }

    /// Reclaims a shared-image slot whose asynchronous GPU creation on
    /// `CrGpuMain` failed, provided the mailbox still holds the same
    /// handle; what its client is told of it.
    pub(crate) fn shared_image_failed(
        &mut self,
        owner: ImageOwner,
        mailbox: Mailbox,
        matches: impl FnOnce(&SharedImageHandle) -> bool,
        failure: SharedImageFailure,
    ) -> TellClient {
        // Not if the client destroyed it, and made another of that number.
        let matched = self
            .shared_images
            .get(&(owner, mailbox))
            .is_some_and(|(handle, _)| matches(handle));
        if !matched {
            return TellClient::Nothing;
        }
        match self.shared_images.remove(&(owner, mailbox)) {
            Some((_, charge)) => {
                self.nothing_shows(owner, mailbox, charge);
                self.failed(charge, failure)
            }
            None => TellClient::Nothing,
        }
    }

    /// Gives back the room of an image the GPU didn't make; what its
    /// client is told of it.
    fn failed(&mut self, charge: SharedImageCharge, failure: SharedImageFailure) -> TellClient {
        self.usage.remove(charge);
        self.not_created(charge, failure)
    }

    /// What the client is told of an image counted as `charge` that the GPU
    /// didn't make, its room not taken.
    pub(crate) fn not_created(
        &mut self,
        charge: SharedImageCharge,
        failure: SharedImageFailure,
    ) -> TellClient {
        match failure {
            SharedImageFailure::NoGpu | SharedImageFailure::NoPicture => TellClient::Nothing,
            SharedImageFailure::OutOfMemory => self.refuse(NotMade::NoMemory(charge.process)),
        }
    }

    /// The client's `DestroySharedImage`, or a `DestroyPicture` of its canvases'. It
    /// is the client's answer to a context lost too, once it has destroyed all of them
    /// (those not made with them).
    pub(crate) fn destroy_shared_image(&mut self, owner: ImageOwner, mailbox: Mailbox) {
        if let Some((_, charge)) = self.shared_images.remove(&(owner, mailbox)) {
            self.usage.remove(charge);
            self.nothing_shows(owner, mailbox, charge);
        }
        if let Some(process) = self.process_of(owner) {
            self.usage.destroyed(process);
        }
    }

    /// As [`Self::destroy_shared_image`], of the pictures of `process`'s canvases: all, or
    /// those with a number less than that.
    pub(crate) fn destroy_canvases(&mut self, process: ChildProcessId, before: Option<Mailbox>) {
        self.destroy_all_of(ImageOwner::Canvases(process), before);
        self.usage.destroyed(process);
    }

    fn destroy_all_of(&mut self, owner: ImageOwner, before: Option<Mailbox>) {
        let is_gone = |&(of, mailbox): &(ImageOwner, Mailbox)| {
            of == owner && before.is_none_or(|before| mailbox.0 < before.0)
        };
        let gone = self.shared_images.extract_if(|its, _| is_gone(its));
        for ((_, mailbox), (_, charge)) in gone {
            self.usage.remove(charge);
            if let ImageOwner::Canvases(process) = owner {
                self.presented_canvases.let_go(process, mailbox);
            }
        }
    }

    /// `mailbox`, counted as `charge`, is the client's no more: no video of
    /// its shows it, or comes to it, and no canvas that is drawn past its
    /// page does.
    fn nothing_shows(&mut self, owner: ImageOwner, mailbox: Mailbox, charge: SharedImageCharge) {
        match (charge.kind, owner) {
            (ImageKind::Video, ImageOwner::Sink(sink)) => {
                self.surfaces.videos.image_gone(sink, mailbox);
            }
            (_, ImageOwner::Canvases(process)) => {
                self.presented_canvases.let_go(process, mailbox);
            }
            _ => {}
        }
    }

    /// A canvas of `process`'s shows this picture of its from now on, past
    /// its page, if there is that one.
    pub(crate) fn present_canvas(&mut self, process: ChildProcessId, picture: PresentedPicture) {
        match self.canvas(process, picture.mailbox) {
            Some((image, _)) => {
                let image = Arc::clone(image);
                self.presented_canvases.present(process, picture, image);
            }
            None => tracing::debug!(?process, ?picture, "viz: no such picture to present"),
        }
    }

    /// The client's `SetVideoFrames`, as the display's next refresh is at
    /// `seen`: what it is told of it (its process is ended for a video more
    /// than a client has: `protocol::viz::MAX_VIDEO_STREAMS`).
    pub(crate) fn set_video_frames(
        &mut self,
        sink: FrameSinkId,
        stream: VideoStreamId,
        frames: &[VideoFrame],
        seen: TimeTicks,
    ) -> TellClient {
        let Some(&process) = self.surfaces.processes.get(&sink) else {
            tracing::debug!(?sink, "viz: no video for a sink it doesn't know");
            return TellClient::Nothing;
        };
        let images = &self.shared_images;
        let next = frames.iter().filter_map(|frame| {
            let mailbox = frame.image;
            match images.get(&(ImageOwner::Sink(sink), mailbox)) {
                Some((image, charge)) if charge.kind == ImageKind::Video => Some(Picture {
                    mailbox,
                    image: image.clone(),
                    show_at: frame.show_at,
                }),
                // One of a lost GPU, one not made, or no video's.
                _ => {
                    tracing::debug!(?sink, ?stream, ?mailbox, "viz: no such picture of a video");
                    None
                }
            }
        });
        if self
            .surfaces
            .videos
            .set_next(sink, stream, next, seen)
            .is_err()
        {
            tracing::error!(
                ?sink,
                ?process,
                "viz: a video past the most a client has: a bad message"
            );
            return self.refuse(NotMade::PastProcessLimit(process));
        }
        TellClient::Nothing
    }

    /// The client's `RemoveVideo`.
    pub(crate) fn remove_video(&mut self, sink: FrameSinkId, stream: VideoStreamId) {
        self.surfaces.videos.remove(sink, stream);
    }

    /// The display refreshes next at `seen`: whether a video on the screen,
    /// or a canvas that is drawn past its page, is to show another picture
    /// then than it does, or none.
    pub(crate) fn pick_pictures(&mut self, seen: TimeTicks) -> bool {
        self.surfaces.videos.pick(seen);
        self.videos_changed() || self.presented_changed()
    }

    /// Whether a video on the screen shows another picture than the last
    /// frame drawn has of it, or none any more.
    fn videos_changed(&self) -> bool {
        self.videos
            .iter()
            .any(|(&video, &drawn)| self.shown_in(video) != drawn)
    }

    /// Whether a canvas that is drawn past its page, and is on the screen,
    /// has another picture since, or none any more.
    fn presented_changed(&self) -> bool {
        self.presented
            .is_any_another(&self.webgl_images, &self.presented_canvases)
    }

    /// Whether a video on the screen, or a canvas that is drawn past its
    /// page, has another picture to show as the display refreshes, now or
    /// later: the display's ticks are wanted.
    pub(crate) fn awaits_picture(&self) -> bool {
        let videos = &self.surfaces.videos;
        self.videos
            .keys()
            .any(|&(sink, stream)| videos.has_next(sink, stream))
            || self.videos_changed()
            || self.presented_changed()
    }

    fn shown_in(&self, (sink, stream): (FrameSinkId, VideoStreamId)) -> Option<Mailbox> {
        let picture = self.surfaces.videos.shown(sink, stream)?;
        Some(picture.mailbox)
    }

    /// The frame just made, seen at `seen`, is drawn: what each client is
    /// told its videos show in it that they didn't in the last.
    fn videos_drawn(&mut self, seen: TimeTicks) -> Vec<(FrameSinkId, VideoFramesShown)> {
        let drawn: HashMap<_, _> = self
            .aggregator
            .videos()
            .map(|video| (video, self.shown_in(video)))
            .collect();
        let mut told: HashMap<FrameSinkId, Vec<ShownVideoFrame>> = HashMap::new();
        for (&(sink, stream), &shown) in &drawn {
            if let Some(image) = shown
                && self.videos.get(&(sink, stream)) != Some(&shown)
            {
                let frames = told.entry(sink).or_default();
                frames.push(ShownVideoFrame { stream, image });
            }
        }
        self.videos = drawn;
        self.presented = DrawnPictures::new(self.aggregator.presented(), &self.surfaces.presented);
        told.into_iter()
            .filter_map(|(sink, frames)| {
                // No more than a client's streams with a picture are.
                let frames = BoundedVec::try_new(frames).ok()?;
                Some((sink, VideoFramesShown { frames, at: seen }))
            })
            .collect()
    }

    pub(crate) fn shared_image_count(&self, sink: FrameSinkId) -> usize {
        self.shared_images
            .keys()
            .filter(|(owner, _)| *owner == ImageOwner::Sink(sink))
            .count()
    }

    pub(crate) fn set_output_size(&mut self, size: Size) {
        self.output_size = Some(size);
        self.needs_draw = true;
    }

    pub(crate) fn request_copy_of_output(&mut self, request: CopyOutputRequestId) {
        self.copy_requests.push(request);
        self.needs_draw = true;
    }

    pub(crate) fn take_copy_requests(&mut self) -> Vec<CopyOutputRequestId> {
        std::mem::take(&mut self.copy_requests)
    }

    /// Re-prepends unanswered copy requests returned from a skipped
    /// (`CopyFailure::NotDrawn`) draw so they wait for the next drawn frame
    /// without busy-spinning on a hidden/occluded window.
    pub(crate) fn requeue_copy_requests(&mut self, mut retry: Vec<CopyOutputRequestId>) {
        if retry.is_empty() {
            return;
        }
        retry.append(&mut self.copy_requests);
        self.copy_requests = retry;
    }

    pub(crate) fn remove_frame_sink(&mut self, sink: FrameSinkId) -> Vec<VizHostMsg> {
        // Registered again, its first frame is told again.
        self.first_activated.remove(&sink);
        // A process with no sinks left has ended, or is ending: what it was
        // told goes with it.
        if let Some(process) = self.surfaces.processes.remove(&sink)
            && !self
                .surfaces
                .processes
                .values()
                .any(|other| *other == process)
        {
            self.usage.told.remove(&process);
        }
        let activated = self.surfaces.remove(sink);
        // Its shared images go with it (its channel to the GPU closed).
        self.destroy_all_of(ImageOwner::Sink(sink), None);
        self.embedded.remove(&sink);
        self.needs_draw = true;
        self.told(activated)
    }

    pub(crate) fn set_needs_draw(&mut self) {
        self.needs_draw = true;
    }

    pub(crate) fn needs_draw(&self) -> bool {
        self.needs_draw
    }

    /// Whether something that was drawn by the GPU to be seen isn't on the
    /// screen yet: a client's frame, or a canvas's picture, which comes with
    /// none. (WebGL waits for the GPU itself.)
    pub(crate) fn is_behind(&self) -> bool {
        self.needs_draw
            || self
                .presented
                .is_any_canvas_another(&self.presented_canvases)
    }

    fn should_defer_root_resize(&self) -> bool {
        if let Some(output_size) = self.output_size
            && self.surfaces.pending_size(self.root_frame_sink) == Some(output_size)
            && self
                .surfaces
                .latest(self.root_frame_sink)
                .is_some_and(|active| active.size_in_pixels() != output_size)
        {
            return true;
        }
        false
    }

    /// Aggregates the current surface tree into an owned snapshot for
    /// `CrGpuMain`, each video in it with its picture for the display's
    /// next refresh, at `seen`, returning `None` if nothing is drawable or
    /// the draw is deferred while a resized root waits on its activation
    /// deadline.
    pub(crate) fn aggregate_owned(&mut self, seen: TimeTicks) -> Option<OwnedAggregatedFrame> {
        if self.should_defer_root_resize() {
            self.needs_draw = false;
            return None;
        }
        self.needs_draw = false;
        let _span = trace_event::trace_event!("Display::Aggregate");
        self.settle_pictures(seen);
        let frame = self
            .aggregator
            .aggregate(&self.surfaces, self.root_frame_sink);
        if frame.is_none() {
            self.videos.clear();
            self.presented.clear();
        }
        Some(frame?.into_owned())
    }

    /// Which pictures a frame has that is seen at `seen`: each video's, and
    /// those of the canvases that are drawn past their pages.
    fn settle_pictures(&mut self, seen: TimeTicks) {
        self.surfaces.videos.pick(seen);
        let mut ids = || self.aggregator.next_resource_id();
        self.surfaces.presented.look(
            &self.webgl_images,
            &self.presented_canvases,
            &self.let_go,
            &mut ids,
        );
    }

    /// The frame just made, to be seen at `seen`, goes to the screen: what
    /// each client is told its videos show since.
    pub(crate) fn finish_draw(
        &mut self,
        embedded: HashSet<FrameSinkId>,
        seen: TimeTicks,
    ) -> Vec<(FrameSinkId, VideoFramesShown)> {
        self.embedded = embedded;
        let videos_shown = self.videos_drawn(seen);
        self.update_hit_test();
        if tracing::enabled!(tracing::Level::DEBUG) {
            let sinks = std::iter::once(self.root_frame_sink).chain(self.embedded.iter().copied());
            for sink in sinks {
                if let Some(drawn) = self.surfaces.latest(sink) {
                    tracing::debug!(
                        client_id = sink.client_id,
                        sink_id = sink.sink_id,
                        frame_token = drawn.metadata.frame_token,
                        "viz: frame drawn"
                    );
                }
            }
        }
        videos_shown
    }

    pub(crate) fn update_hit_test(&mut self) {
        let (regions, hit_test_embedded) =
            HitTestAggregator::aggregate(&self.surfaces, self.root_frame_sink);
        self.embedded.extend(hit_test_embedded);
        let changed = self
            .hit_test_regions
            .as_deref()
            .is_none_or(|prev| prev != regions.as_slice());
        if changed {
            let shared: Arc<[AggregatedHitTestRegion]> = Arc::from(regions);
            if let Some(observer) = &self.hit_test_observer {
                observer(Arc::clone(&shared));
            }
            self.hit_test_regions = Some(shared);
        }
    }
}

/// `viz::Display`: owns the surfaces, the aggregator and the renderer for one
/// output (one window).
pub struct Display<R: DirectRenderer> {
    core: DisplayCore,
    renderer: R,
    /// Whether a shared image was made since the last flush.
    shared_images_made: bool,
    /// The answers to copy requests drawn for, till the driver takes them
    /// ([`Self::take_copy_results`]).
    copy_results: Vec<(CopyOutputRequestId, Option<CopyOutputResult>)>,
    /// When its output refreshes: nothing says, so 60 times a second from
    /// when it was made.
    refresh: Refresh,
    /// What clients are to be told of their videos, till the driver takes
    /// it ([`Self::take_videos_shown`]).
    videos_shown: Vec<(FrameSinkId, VideoFramesShown)>,
}

impl<R: DirectRenderer> Display<R> {
    /// `root_frame_sink` is the client whose surface fills the output: in a
    /// window the browser's own compositor (Chromium's `ui::Compositor`),
    /// which embeds the tab; in headless mode the tab itself.
    pub fn new(renderer: R, root_frame_sink: FrameSinkId) -> Self {
        Self {
            // No WebGL is drawn in the process that this is in.
            core: DisplayCore::new(root_frame_sink, Arc::default(), Arc::new(drop)),
            renderer,
            shared_images_made: false,
            copy_results: Vec::new(),
            refresh: Refresh::new(TimeTicks::now(), TimeTicks::now(), DEFAULT_VSYNC_INTERVAL),
            videos_shown: Vec::new(),
        }
    }

    /// Registers an observer invoked whenever [`Self::draw_and_swap`] produces
    /// a changed [`AggregatedHitTestRegion`] snapshot.
    pub fn set_hit_test_observer(&mut self, observer: HitTestObserver) {
        self.core.set_hit_test_observer(observer);
    }

    /// Returns the most recent aggregated hit-test snapshot produced by
    /// [`Self::draw_and_swap`], if any.
    pub fn hit_test_regions(&self) -> Option<&Arc<[AggregatedHitTestRegion]>> {
        self.core.hit_test_regions()
    }

    /// How much of the GPU's memory clients' shared images may take from
    /// now on: one past it isn't made (those made stay).
    pub fn set_shared_image_limits(&mut self, limits: SharedImageLimits) {
        self.core.set_shared_image_limits(limits);
    }

    /// `sink` may submit frames (`RegisterFrameSinkId`); its shared images
    /// are counted with the rest of `process`'s.
    pub fn add_frame_sink(&mut self, sink: FrameSinkId, process: ChildProcessId) {
        self.core.add_frame_sink(sink, process);
    }

    /// Authorizes `parent` to embed `child` (`RegisterFrameSinkHierarchy`).
    pub fn register_frame_sink_hierarchy(&mut self, parent: FrameSinkId, child: FrameSinkId) {
        self.core.register_frame_sink_hierarchy(parent, child);
    }

    /// Revokes `parent`'s authorization to embed `child`
    /// (`UnregisterFrameSinkHierarchy`). Returns what the browser is to hear
    /// of the surfaces unblocked and activated immediately as a result.
    pub fn unregister_frame_sink_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Vec<VizHostMsg> {
        self.core.unregister_frame_sink_hierarchy(parent, child)
    }

    /// Whether any sink currently holds a pending frame waiting on activation
    /// dependencies (`SurfaceDependencyTracker`).
    pub fn has_pending_surfaces(&self) -> bool {
        self.core.has_pending_surfaces()
    }

    /// Advances all pending activation deadlines by one `BeginFrame` tick and
    /// returns what the browser is to hear of every surface forcibly
    /// activated.
    pub fn tick_deadlines(&mut self) -> Vec<VizHostMsg> {
        self.core.tick_deadlines()
    }

    /// The client whose surface fills the output is `sink` from now on (in
    /// headless mode, the tab's next renderer's): drawn once it has a
    /// frame.
    pub fn set_root_frame_sink(&mut self, sink: FrameSinkId) {
        self.core.set_root_frame_sink(sink);
    }

    /// `sink`'s new frame: one from a sink that isn't the root or
    /// registered is dropped (Chromium's comes on a pipe closed with its
    /// sink). What a frame is isn't checked here: a renderer of a process
    /// of its own has had its frames checked as the browser's IO thread
    /// read them ([`CompositorFrame::check`]: one that can't be right is
    /// its bad message, and never comes); the rest are this process's own
    /// compositors', whose debug builds check what they send. Whatever
    /// comes, the renderer draws what it can of it (a state or resource the
    /// frame hasn't is the default one, or nothing), and what wgpu reports
    /// of it is caught.
    ///
    /// Returns what the browser is to hear of every surface activated by
    /// this submission (including cascaded embedders): a registered sink's
    /// first frame once, and each frame's token. Empty if the frame was
    /// dropped as stale or queued pending.
    pub fn submit_compositor_frame(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> Vec<VizHostMsg> {
        self.core
            .submit_compositor_frame(sink, local_surface_id, frame)
    }

    /// `sink`'s `CreateSharedImage`: `pixels` on the GPU as its `mailbox`.
    /// Not made, and the pixels dropped, if the sink isn't one that may
    /// submit, the pixels aren't those of a texture of `size` Viz can make,
    /// the client has an image of that number already, it is past a limit,
    /// or the GPU doesn't make it. What the client is to be told of it.
    pub fn create_shared_image<'a>(
        &mut self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        size: Size,
        pixels: impl Into<Pixels<'a>>,
    ) -> TellClient {
        let pixels = pixels.into();
        let charge = match self.core.validate_shared_image(
            sink,
            mailbox,
            size,
            pixels.format(),
            pixels.len(),
        ) {
            Ok(charge) => charge,
            Err(not_made) => return self.core.refuse(not_made),
        };
        match self.renderer.create_shared_image(size, pixels) {
            Ok(image) => {
                let owner = ImageOwner::Sink(sink);
                self.core.insert_shared_image(owner, mailbox, image, charge);
                self.shared_images_made = true;
                TellClient::Nothing
            }
            Err(failure) => self.core.not_created(charge, failure),
        }
    }

    /// `sink`'s `CreateDecodedImage`: the picture a decoder of its process's
    /// left on the GPU as `picture`, as its `mailbox`. Not made if the sink
    /// isn't one that may submit, its client has an image of that number
    /// already or as many as it may, or there is no such picture. What the
    /// client is to be told of it.
    pub fn create_decoded_image(
        &mut self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        picture: DecodedPictureId,
        color_space: YuvColorSpace,
    ) -> TellClient {
        let charge = match self.core.validate_decoded_image(sink, mailbox) {
            Ok(charge) => charge,
            Err(not_made) => return self.core.refuse(not_made),
        };
        match self
            .renderer
            .create_decoded_image(charge.process, picture, color_space)
        {
            Ok(image) => {
                let owner = ImageOwner::Sink(sink);
                self.core.insert_shared_image(owner, mailbox, image, charge);
                TellClient::Nothing
            }
            Err(failure) => self.core.not_created(charge, failure),
        }
    }

    /// `sink`'s `DestroySharedImage`: its `mailbox` is its client's no
    /// more. A frame that draws it holds it until it is replaced; a video
    /// that shows it shows nothing.
    pub fn destroy_shared_image(&mut self, sink: FrameSinkId, mailbox: Mailbox) {
        self.core
            .destroy_shared_image(ImageOwner::Sink(sink), mailbox);
    }

    /// `sink`'s `SetVideoFrames`: its video `stream` shows `frames`,
    /// videos' pictures it made, as their times come, wherever its frames
    /// have it. What the client is to be told of it. Whoever drives the
    /// display calls [`Self::tick_videos`] as each comes
    /// ([`Self::next_video_tick`]).
    pub fn set_video_frames(
        &mut self,
        sink: FrameSinkId,
        stream: VideoStreamId,
        frames: &[VideoFrame],
    ) -> TellClient {
        let seen = self.refresh.after(TimeTicks::now());
        self.core.set_video_frames(sink, stream, frames, seen)
    }

    /// `sink`'s `RemoveVideo`: its video `stream` shows nothing.
    pub fn remove_video(&mut self, sink: FrameSinkId, stream: VideoStreamId) {
        self.core.remove_video(sink, stream);
    }

    /// How long until the output's next refresh, if a video in the last
    /// frame drawn has another picture to show then or later.
    pub fn next_video_tick(&self) -> Option<Duration> {
        let now = TimeTicks::now();
        self.core
            .awaits_picture()
            .then(|| self.refresh.after(now).saturating_since(now))
    }

    /// The output refreshes: it is to be drawn for the next refresh if a
    /// video in the last frame drawn shows another picture then.
    pub fn tick_videos(&mut self) {
        let seen = self.refresh.after(TimeTicks::now());
        if self.core.pick_pictures(seen) {
            self.core.set_needs_draw();
        }
    }

    /// What each client is to be told of the pictures its videos show since
    /// the frames drawn since last asked. Whoever drives the display tells
    /// them (`CompositorFrameSinkClientMsg::VideoFramesShown`), as Viz's
    /// thread does.
    pub fn take_videos_shown(&mut self) -> Vec<(FrameSinkId, VideoFramesShown)> {
        std::mem::take(&mut self.videos_shown)
    }

    /// After a batch of messages: what the shared images made in it were
    /// made from goes to the GPU, once.
    pub fn flush_shared_images(&mut self) {
        if std::mem::take(&mut self.shared_images_made) {
            self.renderer.flush_shared_images();
        }
    }

    /// How many shared images Viz keeps for `sink`.
    pub fn shared_image_count(&self, sink: FrameSinkId) -> usize {
        self.core.shared_image_count(sink)
    }

    pub fn resize(&mut self, size: Size, scale: f32) {
        self.core.set_output_size(size);
        self.renderer.resize(size, scale);
    }

    pub fn set_background_color(&mut self, color: gfx::Color) {
        self.renderer.set_background_color(color);
    }

    /// Loses the renderer's GPU device; the next draw, which comes at once,
    /// makes a new one.
    pub fn lose_context(&mut self) {
        self.renderer.lose_context();
        self.core.set_needs_draw();
    }

    /// Whether the renderer moved to a new GPU device since it was last
    /// asked (after a draw): whoever drives the display tells every
    /// client, as Viz's thread does.
    pub fn took_new_device(&mut self) -> bool {
        self.renderer.took_new_device()
    }

    /// The registered sinks of `sink`'s process, `sink` among them: the
    /// clients a context lost of its images goes to ([`TellClient::tell`]).
    pub fn sinks_in_process_of(&self, sink: FrameSinkId) -> impl Iterator<Item = FrameSinkId> + '_ {
        self.core.sinks_in_process_of(sink)
    }

    /// Viz is ending: the renderer finishes what it gave the GPU and lets
    /// the device go (Chromium's display, destroyed, takes its output
    /// surface and GPU context with it).
    pub fn shutdown(&mut self) {
        self.renderer.shutdown();
    }

    /// Asks for a copy of the next frame drawn, under `request`'s number
    /// ([`Self::take_copy_results`]): one is drawn even if nothing changed.
    pub fn request_copy_of_output(&mut self, request: CopyOutputRequestId) {
        self.core.request_copy_of_output(request);
    }

    /// The answers to the copy requests drawn for since last asked, each
    /// once: the copy, or `None` if the output can't be read back. Whoever
    /// drives the display tells the browser (`VizHostMsg::CopyOutputResult`),
    /// as Viz's thread does.
    pub fn take_copy_results(&mut self) -> Vec<(CopyOutputRequestId, Option<CopyOutputResult>)> {
        std::mem::take(&mut self.copy_results)
    }

    /// Why the renderer draws no more, once ([`DirectRenderer::take_failure`]).
    pub fn take_failure(&mut self) -> Option<String> {
        self.renderer.take_failure()
    }

    /// The GPU the renderer draws with ([`DirectRenderer::gpu_info`]).
    pub fn gpu_info(&self) -> Option<GpuInfo> {
        self.renderer.gpu_info()
    }

    /// `sink` has gone: its surface goes, any embedder waiting on it is
    /// unblocked immediately, and the next draw shows what is left
    /// (`SurfaceManager::InvalidateFrameSinkId`). Returns what the browser is
    /// to hear of the surfaces that unblocked.
    pub fn remove_frame_sink(&mut self, sink: FrameSinkId) -> Vec<VizHostMsg> {
        self.core.remove_frame_sink(sink)
    }

    pub fn set_needs_draw(&mut self) {
        self.core.set_needs_draw();
    }

    pub fn needs_draw(&self) -> bool {
        self.core.needs_draw()
    }

    /// `Display::DrawAndSwap`. Returns false if there was nothing to draw (or
    /// the draw was deferred while a resized root surface waits on its
    /// activation deadline).
    pub fn draw_and_swap(&mut self) -> bool {
        if self.core.should_defer_root_resize() {
            self.core.needs_draw = false;
            return false;
        }
        self.core.needs_draw = false;
        let _span = trace_event::trace_event!("Display::DrawAndSwap");
        let seen = self.refresh.after(TimeTicks::now());
        self.core.settle_pictures(seen);
        match self
            .core
            .aggregator
            .aggregate(&self.core.surfaces, self.core.root_frame_sink)
        {
            Some(frame) => {
                if self.core.copy_requests.is_empty() {
                    self.renderer.draw_frame(&frame);
                } else {
                    let copy = match self.renderer.draw_frame_and_copy(&frame) {
                        Ok(copy) => Some(Some(copy)),
                        Err(CopyFailure::Unsupported) => Some(None),
                        // The requests wait for the next frame.
                        Err(CopyFailure::NotDrawn) => None,
                    };
                    if let Some(copy) = copy {
                        let answered = self.core.copy_requests.drain(..);
                        self.copy_results
                            .extend(answered.map(|request| (request, copy.clone())));
                    }
                }
                let shown = self.core.finish_draw(frame.embedded, seen);
                self.videos_shown.extend(shown);
                true
            }
            None => {
                self.core.videos.clear();
                self.core.presented.clear();
                false
            }
        }
    }

    pub fn renderer(&self) -> &R {
        &self.renderer
    }

    pub fn renderer_mut(&mut self) -> &mut R {
        &mut self.renderer
    }
}

/// A shared image's pixels, as Viz was given them: tightly packed RGBA,
/// premultiplied, unless they are said to be of another format
/// ([`Self::in_format`]).
#[derive(Clone, Copy)]
pub struct Pixels<'a> {
    bytes: PixelBytes<'a>,
    format: SharedImageFormat,
}

/// Where a shared image's pixels are.
#[derive(Clone, Copy)]
pub(crate) enum PixelBytes<'a> {
    /// In the process's own memory.
    Own(&'a [u8]),
    /// In memory whoever drew them shares, and may still write (a
    /// renderer in a process of its own): only copied out of, once, to
    /// the GPU.
    Shared(&'a SharedBuffer),
}

impl<'a> Pixels<'a> {
    /// The same bytes as pixels of `format`.
    pub fn in_format(self, format: SharedImageFormat) -> Self {
        Self { format, ..self }
    }

    pub fn format(&self) -> SharedImageFormat {
        self.format
    }

    pub(crate) fn bytes(&self) -> PixelBytes<'a> {
        self.bytes
    }

    /// How many bytes.
    pub fn len(&self) -> usize {
        match self.bytes {
            PixelBytes::Own(pixels) => pixels.len(),
            PixelBytes::Shared(pixels) => pixels.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<'a> From<PixelBytes<'a>> for Pixels<'a> {
    fn from(bytes: PixelBytes<'a>) -> Self {
        Self {
            bytes,
            format: SharedImageFormat::Rgba8Premul,
        }
    }
}

impl<'a> From<&'a [u8]> for Pixels<'a> {
    fn from(pixels: &'a [u8]) -> Self {
        PixelBytes::Own(pixels).into()
    }
}

impl<'a, const N: usize> From<&'a [u8; N]> for Pixels<'a> {
    fn from(pixels: &'a [u8; N]) -> Self {
        PixelBytes::Own(pixels).into()
    }
}

impl<'a> From<&'a Vec<u8>> for Pixels<'a> {
    fn from(pixels: &'a Vec<u8>) -> Self {
        PixelBytes::Own(pixels).into()
    }
}

impl<'a> From<&'a SharedBuffer> for Pixels<'a> {
    fn from(pixels: &'a SharedBuffer) -> Self {
        match pixels.as_bytes() {
            Some(own) => PixelBytes::Own(own),
            None => PixelBytes::Shared(pixels),
        }
        .into()
    }
}

/// A `CreateSharedImage`'s pixels, as they came.
impl<'a> From<&'a protocol::RegionBuffer> for Pixels<'a> {
    fn from(pixels: &'a protocol::RegionBuffer) -> Self {
        pixels.as_buffer().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::{Arc, Mutex};

    use gfx::{Color, RectF};
    use protocol::gpu_raster::PresentedCanvasId;
    use protocol::viz::{
        CompositorFrameMetadata, CompositorRenderPass, DrawQuad, MAX_TEXTURE_SIZE, Material,
        Presenter, RenderPassId, SharedQuadState, SurfaceId, SurfaceRange,
    };
    use protocol::webgl::WebGlContextId;

    #[derive(Default)]
    struct Renderer {
        lost: u32,
        drawn: u32,
    }

    impl DirectRenderer for Renderer {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
            self.drawn += 1;
        }
        fn lose_context(&mut self) {
            self.lost += 1;
        }
    }

    /// Reads back a 2×1 output of the frame's background colour: what a
    /// `Display` does with copies, not how a frame is drawn
    /// (`WgpuRenderer`'s own tests).
    struct Copying;

    impl DirectRenderer for Copying {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn draw_frame_and_copy(
            &mut self,
            frame: &AggregatedFrame<'_>,
        ) -> Result<CopyOutputResult, CopyFailure> {
            Ok(copy_of(frame.background_color.premultiplied()).unwrap())
        }
    }

    const ROOT: FrameSinkId = FrameSinkId {
        client_id: 0,
        sink_id: 1,
    };

    /// A 2×1 frame, all `color`.
    fn frame(color: Color) -> CompositorFrame {
        let rect = RectF::new(0.0, 0.0, 2.0, 1.0);
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: color,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: rect,
                damage_rect: rect,
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: vec![DrawQuad {
                    rect,
                    shared_quad_state: 0,
                    material: Material::SolidColor { color },
                }],
            }],
            hit_test: None,
        }
    }

    fn copy_of(color: [u8; 4]) -> Option<CopyOutputResult> {
        CopyOutputResult::new(Size::new(2, 1), color.repeat(2))
    }

    /// A closed tab's surface goes, and what is left is drawn again.
    #[test]
    fn a_removed_frame_sink_takes_its_surface() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        display.add_frame_sink(tab, ChildProcessId(1));
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.core.surfaces.latest(tab).is_some());
        display.remove_frame_sink(tab);
        assert!(display.core.surfaces.latest(tab).is_none());
        assert!(display.needs_draw());
    }

    /// The browser hears a sink's first frame once, and every frame's
    /// token; registered again, its first frame again. The root, which
    /// submits unregistered, is heard of too.
    #[test]
    fn the_browser_hears_a_sinks_first_frame_once_and_each_token() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let id = LocalSurfaceId::default();
        let mut display = Display::new(Renderer::default(), ROOT);
        display.add_frame_sink(tab, ChildProcessId(1));
        let with_token = |token| {
            let mut frame = frame(Color::WHITE);
            frame.metadata.frame_token = token;
            frame
        };
        assert_eq!(
            display.submit_compositor_frame(tab, id, with_token(1)),
            [
                VizHostMsg::FirstSurfaceActivation(tab),
                VizHostMsg::FrameTokenChanged(tab, 1, id),
            ]
        );
        assert_eq!(
            display.submit_compositor_frame(tab, id, with_token(2)),
            [VizHostMsg::FrameTokenChanged(tab, 2, id)]
        );
        assert_eq!(
            display.submit_compositor_frame(ROOT, id, with_token(3)),
            [
                VizHostMsg::FirstSurfaceActivation(ROOT),
                VizHostMsg::FrameTokenChanged(ROOT, 3, id),
            ]
        );
        display.remove_frame_sink(tab);
        display.add_frame_sink(tab, ChildProcessId(1));
        assert_eq!(
            display.submit_compositor_frame(tab, id, with_token(4)),
            [
                VizHostMsg::FirstSurfaceActivation(tab),
                VizHostMsg::FrameTokenChanged(tab, 4, id),
            ]
        );
    }

    /// Only the root and the registered sinks submit: the frames of a sink
    /// not registered yet, or no longer (a renderer that has been
    /// replaced), are dropped.
    #[test]
    fn a_frame_of_a_sink_it_doesnt_know_is_dropped() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(
            display.core.surfaces.latest(tab).is_none(),
            "not registered yet"
        );
        display.add_frame_sink(tab, ChildProcessId(1));
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.core.surfaces.latest(tab).is_some());
        display.remove_frame_sink(tab);
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.core.surfaces.latest(tab).is_none(), "removed");
    }

    /// `about:gpulost` reaches the renderer, and a draw follows at once,
    /// which makes the new device.
    #[test]
    fn losing_the_context_loses_the_renderers_and_draws() {
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), root);
        assert!(!display.needs_draw());
        display.lose_context();
        assert_eq!(display.renderer().lost, 1);
        assert!(display.needs_draw());
    }

    /// A copy request draws again though nothing changed, and every request
    /// made before the draw gets that frame; later draws don't answer them
    /// again.
    #[test]
    fn copy_requests_get_the_next_frame_drawn() {
        let mut display = Display::new(Copying, ROOT);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());

        display.request_copy_of_output(CopyOutputRequestId(1));
        display.request_copy_of_output(CopyOutputRequestId(2));
        assert!(display.needs_draw());
        assert!(display.take_copy_results().is_empty());
        assert!(display.draw_and_swap());
        let white = copy_of([255; 4]);
        assert_eq!(
            display.take_copy_results(),
            [
                (CopyOutputRequestId(1), white.clone()),
                (CopyOutputRequestId(2), white)
            ]
        );

        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(display.draw_and_swap());
        assert!(display.take_copy_results().is_empty());
    }

    /// Before anything can be drawn, a request waits for the first frame.
    #[test]
    fn a_copy_request_waits_for_a_frame() {
        let mut display = Display::new(Copying, ROOT);
        display.request_copy_of_output(CopyOutputRequestId(1));
        assert!(!display.draw_and_swap());
        assert!(display.take_copy_results().is_empty());
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(display.draw_and_swap());
        assert_eq!(
            display.take_copy_results(),
            [(CopyOutputRequestId(1), copy_of([0, 0, 0, 255]))]
        );
    }

    /// A frame drawn into nothing (a hidden window) answers no request:
    /// they wait for the next frame that is drawn.
    #[test]
    fn copy_requests_wait_for_a_frame_that_is_drawn() {
        /// Draws nothing until told it may.
        #[derive(Default)]
        struct Hidden {
            shown: bool,
        }
        impl DirectRenderer for Hidden {
            fn resize(&mut self, _: Size, _: f32) {}
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
            fn draw_frame_and_copy(
                &mut self,
                _: &AggregatedFrame<'_>,
            ) -> Result<CopyOutputResult, CopyFailure> {
                if self.shown {
                    Ok(copy_of([1, 2, 3, 255]).unwrap())
                } else {
                    Err(CopyFailure::NotDrawn)
                }
            }
        }
        let mut display = Display::new(Hidden::default(), ROOT);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        display.request_copy_of_output(CopyOutputRequestId(1));
        assert!(display.draw_and_swap());
        assert!(display.take_copy_results().is_empty());
        display.renderer_mut().shown = true;
        display.set_needs_draw();
        assert!(display.draw_and_swap());
        assert_eq!(
            display.take_copy_results(),
            [(CopyOutputRequestId(1), copy_of([1, 2, 3, 255]))]
        );
    }

    /// A renderer that can't read its output back still draws, and answers
    /// `None`.
    #[test]
    fn a_renderer_that_cant_copy_answers_none() {
        let mut display = Display::new(Renderer::default(), ROOT);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        display.request_copy_of_output(CopyOutputRequestId(1));
        assert!(display.draw_and_swap());
        assert_eq!(display.renderer().drawn, 1);
        assert_eq!(
            display.take_copy_results(),
            [(CopyOutputRequestId(1), None)]
        );
    }

    /// The root's frame embeds a tab's surface: a new frame from the tab is
    /// drawn too, though the root's hasn't changed.
    #[test]
    fn a_new_frame_from_an_embedded_surface_is_drawn() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        let mut root = frame(Color::WHITE);
        root.render_pass_list[0].quad_list.push(DrawQuad {
            rect: RectF::new(0.0, 0.0, 2.0, 1.0),
            shared_quad_state: 0,
            material: Material::Surface {
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: tab,
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        });
        display.add_frame_sink(tab, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, tab);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root);
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert_eq!(display.renderer().drawn, 2);
    }

    /// Without a registered hierarchy edge, a child sink's frames do not mark
    /// the display dirty; registering and unregistering the edge redraws.
    #[test]
    fn frame_sink_hierarchy_gates_embedded_redraws() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        let mut root = frame(Color::WHITE);
        root.render_pass_list[0].quad_list.push(DrawQuad {
            rect: RectF::new(0.0, 0.0, 2.0, 1.0),
            shared_quad_state: 0,
            material: Material::Surface {
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: tab,
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        });
        display.add_frame_sink(tab, ChildProcessId(1));
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root);
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());
        // Unauthorized: submitting to `tab` must not schedule a redraw.
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(!display.needs_draw());
        // Authorizing the edge schedules a redraw immediately.
        display.register_frame_sink_hierarchy(ROOT, tab);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());
        // Revoking the edge schedules a redraw and stops tracking `tab`.
        display.unregister_frame_sink_hierarchy(ROOT, tab);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(!display.needs_draw());
    }

    /// A frame from a sink the root doesn't embed draws nothing, nor does
    /// one older than the root's surface.
    #[test]
    fn other_sinks_and_stale_surfaces_draw_nothing() {
        let mut display = Display::new(Renderer::default(), ROOT);
        let other = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        display.submit_compositor_frame(other, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(!display.needs_draw());
        assert!(!display.draw_and_swap());

        let newer = LocalSurfaceId {
            parent_sequence_number: 2,
            child_sequence_number: 1,
            ..Default::default()
        };
        display.submit_compositor_frame(ROOT, newer, frame(Color::WHITE));
        assert!(display.draw_and_swap());
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(!display.needs_draw());
    }

    /// A renderer that keeps shared images as numbers, from 1 in the order
    /// made, and notes which each frame it draws holds.
    #[derive(Default)]
    struct Images {
        /// Why it makes none, if it doesn't.
        fails: Option<SharedImageFailure>,
        /// The pictures decoders left, and whose they are.
        left: Vec<(ChildProcessId, DecodedPictureId)>,
        made: Vec<std::sync::Weak<u32>>,
        flushed: u32,
        drawn: Vec<Vec<u32>>,
        /// The videos' pictures of each frame drawn.
        videos: Vec<Vec<u32>>,
    }

    impl Images {
        fn make(&mut self) -> Result<SharedImageHandle, SharedImageFailure> {
            if let Some(failure) = self.fails {
                return Err(failure);
            }
            let image = Arc::new(u32::try_from(self.made.len()).unwrap() + 1);
            self.made.push(Arc::downgrade(&image));
            Ok(image)
        }
    }

    impl DirectRenderer for Images {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, frame: &AggregatedFrame<'_>) {
            let mut held: Vec<u32> = frame
                .images
                .values()
                .map(|image| *image.downcast_ref::<u32>().unwrap())
                .collect();
            held.sort_unstable();
            self.drawn.push(held);
            let mut videos: Vec<u32> = frame
                .videos
                .values()
                .map(|image| *image.downcast_ref::<u32>().unwrap())
                .collect();
            videos.sort_unstable();
            self.videos.push(videos);
        }
        fn create_shared_image(
            &mut self,
            _: Size,
            _: Pixels<'_>,
        ) -> Result<SharedImageHandle, SharedImageFailure> {
            self.make()
        }
        fn create_decoded_image(
            &mut self,
            process: ChildProcessId,
            picture: DecodedPictureId,
            _: YuvColorSpace,
        ) -> Result<SharedImageHandle, SharedImageFailure> {
            let mut left = self.left.iter();
            let at = left.position(|&left| left == (process, picture));
            self.left.remove(at.ok_or(SharedImageFailure::NoPicture)?);
            self.make()
        }
        fn flush_shared_images(&mut self) {
            self.flushed += 1;
        }
    }

    const TAB: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };
    const PIXEL: Size = Size::new(1, 1);

    /// A frame with a texture quad for each of `mailboxes`, its resources
    /// numbered from 1.
    fn frame_of(mailboxes: &[u64]) -> CompositorFrame {
        use protocol::viz::{ResourceFormat, ResourceId, SharedImage, TransferableResource};
        let mut frame = frame(Color::WHITE);
        for (index, &mailbox) in mailboxes.iter().enumerate() {
            let id = ResourceId(index as u64 + 1);
            frame.resource_list.push(TransferableResource {
                id,
                size: PIXEL,
                format: ResourceFormat::Rgba8Premul,
                shared_image: SharedImage::from_mailbox(Mailbox(mailbox)),
            });
            frame.render_pass_list[0].quad_list.push(DrawQuad {
                rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: id,
                    tex_coord_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                    nearest_neighbor: true,
                },
            });
        }
        frame
    }

    /// A frame draws its process's canvases' pictures where it says that it does: not
    /// another process's, nor what else has the same number.
    #[test]
    fn a_frame_draws_its_processs_canvases() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId(1));
        let mut add = |process, mailbox, image: u32| {
            let (owner, mailbox) = (ImageOwner::Canvases(process), Mailbox(mailbox));
            let core = &mut display.core;
            let charge = core.validate_drawn_image(owner, mailbox, PIXEL).unwrap();
            core.insert_shared_image(owner, mailbox, Arc::new(image), charge);
        };
        add(ChildProcessId(1), 1, 10);
        add(ChildProcessId(1), 2, 20);
        add(ChildProcessId(2), 2, 30);
        add(ChildProcessId(2), 3, 40);
        display.create_shared_image(ROOT, Mailbox(2), PIXEL, &[0; 4]);
        for (of, drawn) in [
            (SharedImageOf::Canvases, vec![10, 20]),
            (SharedImageOf::Sink, vec![1]),
        ] {
            let mut frame = frame_of(&[1, 2, 3]);
            for resource in &mut frame.resource_list {
                resource.shared_image.of = of;
            }
            display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame);
            display.draw_and_swap();
            assert_eq!(display.renderer_mut().drawn.pop(), Some(drawn));
        }
    }

    /// A frame draws the shared images its client made, by the client's
    /// numbers for them: not one the client made none for, nor another
    /// client's of the same number.
    #[test]
    fn a_frame_draws_its_own_clients_shared_images() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.create_shared_image(TAB, Mailbox(5), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(7), PIXEL, &[0; 4]);
        assert_eq!(
            (
                display.shared_image_count(TAB),
                display.shared_image_count(ROOT)
            ),
            (1, 1)
        );
        // The root's 5 is the tab's, and its 6 no one's.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of(&[5, 6, 7]));
        display.draw_and_swap();
        assert_eq!(display.renderer().drawn, [vec![2]]);
    }

    /// A shared image its client destroyed is still what the frame that
    /// draws it draws; it goes when that frame is replaced. A client that
    /// goes takes its shared images with it.
    #[test]
    fn a_destroyed_shared_image_lasts_as_long_as_the_frame_that_draws_it() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of(&[1]));
        display.destroy_shared_image(ROOT, Mailbox(1));
        assert_eq!(display.shared_image_count(ROOT), 0);
        display.draw_and_swap();
        assert_eq!(display.renderer().drawn, [vec![1]]);
        assert!(display.renderer().made[0].upgrade().is_some());
        // A later frame names it, and gets none: it is the client's no more.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of(&[1]));
        display.draw_and_swap();
        assert_eq!(display.renderer().drawn, [vec![1], vec![]]);
        assert!(display.renderer().made[0].upgrade().is_none());

        display.add_frame_sink(TAB, ChildProcessId(1));
        display.create_shared_image(TAB, Mailbox(1), PIXEL, &[0; 4]);
        display.remove_frame_sink(TAB);
        assert_eq!(display.shared_image_count(TAB), 0);
        assert!(display.renderer().made[1].upgrade().is_none());
    }

    /// No shared image is made for a sink that may not submit, of pixels
    /// that aren't a texture's of the size, of a number the client has an
    /// image of already, or with no GPU. Those made in a batch are flushed
    /// once.
    #[test]
    fn the_shared_images_that_arent_made() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.create_shared_image(TAB, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 3]);
        display.create_shared_image(ROOT, Mailbox(1), Size::new(0, 1), &[]);
        display.create_shared_image(ROOT, Mailbox(1), Size::new(MAX_TEXTURE_SIZE + 1, 1), &[]);
        assert!(display.renderer().made.is_empty());
        display.flush_shared_images();
        assert_eq!(display.renderer().flushed, 0);

        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(2), PIXEL, &[0; 4]);
        assert_eq!(display.renderer().made.len(), 2);
        display.flush_shared_images();
        display.flush_shared_images();
        assert_eq!(display.renderer().flushed, 1);

        let mut display = Display::new(
            Images {
                fails: Some(SharedImageFailure::NoGpu),
                ..Images::default()
            },
            ROOT,
        );
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(ROOT), 0);
        display.flush_shared_images();
        assert_eq!(display.renderer().flushed, 0);
    }

    /// A client's shared images take so many bytes and are so many at
    /// most, and all of them so many bytes: one past a limit isn't made
    /// (and the pixels go back all the same); one destroyed, or a client
    /// gone, makes room again. Past one client's, another's are made.
    #[test]
    fn shared_images_past_the_gpu_memorys_limits_arent_made() {
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 40,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 3,
            raster_image_bytes_per_client: 0,
            bytes: 56,
        });
        // The client's bytes: two of 16, not a third (48 > 40).
        display.create_shared_image(TAB, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(TAB, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(TAB, Mailbox(3), quad, &[0; 16]);
        assert_eq!(display.shared_image_count(TAB), 2, "the client's bytes");
        // One destroyed makes room; then its number: a fourth of 4 bytes
        // would fit the bytes (28), not the three images.
        display.destroy_shared_image(TAB, Mailbox(2));
        display.create_shared_image(TAB, Mailbox(3), PIXEL, &[0; 4]);
        display.create_shared_image(TAB, Mailbox(4), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(TAB), 3);
        display.create_shared_image(TAB, Mailbox(5), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(TAB), 3, "the client's images");
        // Every client's bytes: the tab's 24 and the root's 32 are 56;
        // 4 more would be the root's 36, within its own, but past them all.
        display.create_shared_image(ROOT, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(ROOT, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(ROOT, Mailbox(3), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(ROOT), 2, "every client's bytes");
        // The tab gone, its room is the root's.
        display.remove_frame_sink(TAB);
        display.create_shared_image(ROOT, Mailbox(3), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(ROOT), 3);
        assert_eq!(display.renderer().made.len(), 7);
    }

    /// A client process's limits are for all its frame sinks together: two
    /// of one process (a tab and its out-of-process subframe, or two tabs
    /// of one site) take from the same bytes, and one of another process
    /// from its own. One sink gone gives back its images alone; the room
    /// is its process's other sinks'.
    #[test]
    fn a_client_processs_sinks_share_its_limits() {
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.add_frame_sink(SUBFRAME, ChildProcessId(1));
        display.add_frame_sink(OTHER, ChildProcessId(2));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 40,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 3,
            raster_image_bytes_per_client: 0,
            bytes: 1000,
        });
        // The tab's 32 and the subframe's 16 would be its process's 48.
        display.create_shared_image(TAB, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(TAB, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(SUBFRAME, Mailbox(1), quad, &[0; 16]);
        assert_eq!(
            display.shared_image_count(SUBFRAME),
            0,
            "the process's bytes"
        );
        // Its process's images: two and two more would be four.
        display.create_shared_image(SUBFRAME, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(SUBFRAME, Mailbox(2), PIXEL, &[0; 4]);
        assert_eq!(
            display.shared_image_count(SUBFRAME),
            1,
            "the process's images"
        );
        // Another process's own.
        display.create_shared_image(OTHER, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(OTHER, Mailbox(2), quad, &[0; 16]);
        assert_eq!(display.shared_image_count(OTHER), 2);
        // The tab gone, its two are the subframe's room.
        display.remove_frame_sink(TAB);
        display.create_shared_image(SUBFRAME, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(SUBFRAME, Mailbox(3), quad, &[0; 16]);
        assert_eq!(display.shared_image_count(SUBFRAME), 3);
    }

    const SUBFRAME: FrameSinkId = FrameSinkId {
        client_id: 2,
        sink_id: 3,
    };
    const OTHER: FrameSinkId = FrameSinkId {
        client_id: 3,
        sink_id: 1,
    };

    /// A client process past its own limits, its images or their bytes,
    /// sent a bad message: it is said once, whichever of its sinks asks
    /// after, and to each process of its own. One not to make (a mailbox
    /// it has) is none.
    #[test]
    fn a_client_process_past_its_limits_is_told_a_bad_message_once() {
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.add_frame_sink(SUBFRAME, ChildProcessId(1));
        display.add_frame_sink(OTHER, ChildProcessId(2));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 40,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 2,
            raster_image_bytes_per_client: 0,
            bytes: 1000,
        });
        let made = |display: &mut Display<Images>, sink, n, size: Size, len| {
            display.create_shared_image(sink, Mailbox(n), size, &vec![0; len][..])
        };
        assert_eq!(made(&mut display, TAB, 1, PIXEL, 4), TellClient::Nothing);
        assert_eq!(
            made(&mut display, TAB, 1, PIXEL, 4),
            TellClient::Nothing,
            "made twice"
        );
        assert_eq!(
            made(&mut display, SUBFRAME, 1, PIXEL, 4),
            TellClient::Nothing
        );
        assert_eq!(
            made(&mut display, TAB, 2, PIXEL, 4),
            TellClient::BadMessage(ChildProcessId(1)),
            "images"
        );
        assert_eq!(
            made(&mut display, SUBFRAME, 2, PIXEL, 4),
            TellClient::Nothing,
            "once"
        );
        // None left, room again, and past it again: it was told.
        display.destroy_shared_image(TAB, Mailbox(1));
        display.destroy_shared_image(SUBFRAME, Mailbox(1));
        assert_eq!(made(&mut display, TAB, 3, PIXEL, 4), TellClient::Nothing);
        assert_eq!(made(&mut display, TAB, 4, PIXEL, 4), TellClient::Nothing);
        assert_eq!(display.shared_image_count(TAB), 2);
        assert_eq!(
            made(&mut display, TAB, 5, PIXEL, 4),
            TellClient::Nothing,
            "it stands"
        );
        // Another process's bytes: its 16 and 64 more would be 80.
        assert_eq!(made(&mut display, OTHER, 1, quad, 16), TellClient::Nothing);
        let big = Size::new(4, 4);
        assert_eq!(
            made(&mut display, OTHER, 2, big, 64),
            TellClient::BadMessage(ChildProcessId(2)),
            "bytes"
        );
    }

    /// A video's picture of 2 by 2 pixels, and what it is laid out as.
    fn small_picture() -> (Vec<u8>, SharedImageFormat) {
        use protocol::viz::{I420Layout, YuvColorSpace, YuvMatrix, YuvRange};
        let color_space = YuvColorSpace {
            matrix: YuvMatrix::Bt709,
            range: YuvRange::Limited,
        };
        let (layout, len) = I420Layout::for_size(SMALL, color_space).unwrap();
        (vec![0; len], SharedImageFormat::I420(layout))
    }

    /// Of 2 by 2: 6 bytes of video, 16 of a tile.
    const SMALL: Size = Size::new(2, 2);

    fn make_picture(display: &mut Display<Images>, sink: FrameSinkId, mailbox: u64) -> TellClient {
        let (bytes, format) = small_picture();
        let pixels = Pixels::from(&bytes).in_format(format);
        display.create_shared_image(sink, Mailbox(mailbox), SMALL, pixels)
    }

    /// A frame with each of `streams`, twice.
    fn frame_of_videos(streams: &[u64]) -> CompositorFrame {
        let mut frame = frame(Color::WHITE);
        for &stream in streams.iter().chain(streams) {
            frame.render_pass_list[0].quad_list.push(DrawQuad {
                rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                shared_quad_state: 0,
                material: Material::Video {
                    stream: VideoStreamId(stream),
                    uv_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                },
            });
        }
        frame
    }

    /// A client's videos' pictures have a limit of their own, of the bytes
    /// of their textures (whatever was sent them in): neither they nor its
    /// tiles take the other's room. How many there are, and every client's
    /// bytes, are of both.
    #[test]
    fn a_clients_videos_are_counted_apart_from_its_tiles() {
        let bad = TellClient::BadMessage(ChildProcessId(1));
        let limited = |limits| {
            let mut display = Display::new(Images::default(), ROOT);
            display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
            display.add_frame_sink(TAB, ChildProcessId(1));
            display.add_frame_sink(SUBFRAME, ChildProcessId(1));
            display.add_frame_sink(OTHER, ChildProcessId(2));
            display.set_shared_image_limits(limits);
            display
        };
        // Room for one tile, or three pictures; and for two pictures.
        let limits = SharedImageLimits {
            bytes_per_client: 20,
            video_bytes_per_client: 12,
            canvas_bytes_per_client: 0,
            images_per_client: 100,
            raster_image_bytes_per_client: 0,
            bytes: 1000,
        };
        let tile = |display: &mut Display<Images>, sink, mailbox| {
            display.create_shared_image(sink, Mailbox(mailbox), SMALL, &[0; 16])
        };
        // Two pictures and a tile: each kind to its limit, whichever comes
        // first, all of the process's sinks together.
        let mut display = limited(limits);
        assert_eq!(make_picture(&mut display, TAB, 1), TellClient::Nothing);
        assert_eq!(make_picture(&mut display, SUBFRAME, 1), TellClient::Nothing);
        assert_eq!(tile(&mut display, TAB, 2), TellClient::Nothing);
        assert_eq!(make_picture(&mut display, TAB, 3), bad);
        assert_eq!(display.shared_image_count(TAB), 2);
        // One gone makes room for one of its kind alone.
        display.destroy_shared_image(SUBFRAME, Mailbox(1));
        tile(&mut display, TAB, 4);
        assert_eq!(display.shared_image_count(TAB), 2);
        make_picture(&mut display, TAB, 4);
        assert_eq!(display.shared_image_count(TAB), 3);
        make_picture(&mut display, TAB, 5);
        assert_eq!(display.shared_image_count(TAB), 3);
        display.destroy_shared_image(TAB, Mailbox(2));
        make_picture(&mut display, TAB, 5);
        assert_eq!(display.shared_image_count(TAB), 2);
        tile(&mut display, TAB, 5);
        assert_eq!(display.shared_image_count(TAB), 3);

        // How many, of both.
        let mut display = limited(SharedImageLimits {
            images_per_client: 2,
            ..limits
        });
        assert_eq!(make_picture(&mut display, TAB, 1), TellClient::Nothing);
        assert_eq!(tile(&mut display, TAB, 2), TellClient::Nothing);
        assert_eq!(make_picture(&mut display, TAB, 3), bad);

        // Every client's bytes, of both: 16 and 6, and 6 more.
        let mut display = limited(SharedImageLimits {
            bytes: 27,
            ..limits
        });
        assert_eq!(tile(&mut display, OTHER, 1), TellClient::Nothing);
        assert_eq!(make_picture(&mut display, TAB, 1), TellClient::Nothing);
        assert_eq!(make_picture(&mut display, TAB, 2), TellClient::ContextLost);
        display.destroy_shared_image(OTHER, Mailbox(1));
        make_picture(&mut display, TAB, 3);
        assert_eq!(display.shared_image_count(TAB), 2);

        // Not a picture of its size: none is made, and none is counted.
        let mut display = limited(limits);
        let (bytes, format) = small_picture();
        for (size, bytes) in [
            (Size::new(200, 200), &bytes[..]),
            (Size::new(0, 0), &bytes[..]),
            (SMALL, &bytes[..1]),
        ] {
            let pixels = Pixels::from(bytes).in_format(format);
            let told = display.create_shared_image(TAB, Mailbox(1), size, pixels);
            assert_eq!(told, TellClient::Nothing);
        }
        assert_eq!(display.shared_image_count(TAB), 0);
        assert!(display.renderer().made.is_empty());
        make_picture(&mut display, TAB, 1);
        make_picture(&mut display, TAB, 2);
        assert_eq!(display.shared_image_count(TAB), 2);
    }

    /// What a client's tiles, its videos' pictures and its canvases' take is counted
    /// apart: with one kind at its limit, there is room for the others still.
    #[test]
    fn each_kind_of_image_has_room_of_its_own() {
        let limits = SharedImageLimits {
            bytes_per_client: 1,
            video_bytes_per_client: 1,
            canvas_bytes_per_client: 1,
            images_per_client: 100,
            raster_image_bytes_per_client: 0,
            bytes: 1000,
        };
        let of = |kind| SharedImageCharge {
            process: ChildProcessId(1),
            bytes: 1,
            kind,
            number: 0,
        };
        let kinds = [ImageKind::Tile, ImageKind::Video, ImageKind::Canvas];
        for full in kinds {
            let mut usage = SharedImageUsage::default();
            usage.add(&mut of(full));
            for kind in kinds {
                let past = usage.past(of(kind), &limits);
                assert_eq!(past.is_some(), kind == full, "{kind:?} after {full:?}");
            }
            usage.remove(of(full));
            assert_eq!(usage.past(of(full), &limits), None);
        }
    }

    /// A picture a decoder left is an image of its client's, to show as any
    /// other, but of no bytes: they are its decoder's. None is made for a
    /// sink Viz doesn't know, of a number the client has an image of, or
    /// past how many its process may have, and the picture is there still;
    /// nor of a picture there isn't, or isn't the process's, which takes no
    /// room, and which the client isn't told of.
    #[test]
    fn a_decoders_picture_is_an_image_of_no_bytes() {
        use protocol::viz::{VideoDecoderId, YuvMatrix, YuvRange};
        let color_space = YuvColorSpace {
            matrix: YuvMatrix::Bt709,
            range: YuvRange::Limited,
        };
        let picture = |number| DecodedPictureId {
            decoder: VideoDecoderId(1),
            number,
        };
        let (ours, theirs) = (ChildProcessId(1), ChildProcessId(2));
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ours);
        display.add_frame_sink(SUBFRAME, ours);
        // No bytes are left with a tile and a picture whose pixels came with
        // it, of any kind; and two images are.
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 16,
            video_bytes_per_client: 6,
            canvas_bytes_per_client: 0,
            images_per_client: 4,
            raster_image_bytes_per_client: 0,
            bytes: 22,
        });
        display.create_shared_image(TAB, Mailbox(1), SMALL, &[0; 16]);
        assert_eq!(make_picture(&mut display, TAB, 2), TellClient::Nothing);
        assert_eq!(display.shared_image_count(TAB), 2);
        let left = [(ours, 1), (ours, 2), (ours, 3), (theirs, 4)];
        display.renderer_mut().left = left.map(|(process, n)| (process, picture(n))).to_vec();
        let make = |display: &mut Display<Images>, sink, mailbox, number| {
            display.create_decoded_image(sink, Mailbox(mailbox), picture(number), color_space)
        };
        let has = |display: &Display<Images>, images: (usize, usize), left: &[u64]| {
            let count = |sink| display.shared_image_count(sink);
            assert_eq!((count(TAB), count(SUBFRAME)), images);
            let still = display.renderer().left.iter();
            assert_eq!(still.map(|(_, at)| at.number).collect::<Vec<_>>(), left);
        };
        assert_eq!(make(&mut display, TAB, 3, 1), TellClient::Nothing);
        has(&display, (3, 0), &[2, 3, 4]);
        for (sink, mailbox, number, what) in [
            (OTHER, 4, 2, "a sink Viz doesn't know"),
            (TAB, 3, 2, "a number it has an image of"),
            (TAB, 4, 1, "an image already"),
            (TAB, 4, 4, "another process's"),
            (TAB, 4, 5, "none"),
        ] {
            let told = make(&mut display, sink, mailbox, number);
            assert_eq!(told, TellClient::Nothing, "{what}");
            has(&display, (3, 0), &[2, 3, 4]);
        }
        assert_eq!(make(&mut display, SUBFRAME, 3, 2), TellClient::Nothing);
        has(&display, (3, 1), &[3, 4]);
        let bad = TellClient::BadMessage(ours);
        assert_eq!(make(&mut display, TAB, 4, 3), bad, "a fifth");
        has(&display, (3, 1), &[3, 4]);

        // It is a video's as long as it is an image.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        display.set_video_frames(TAB, VideoStreamId(1), &[from_now(3)]);
        assert_eq!(display.core.surfaces.videos.of(TAB).len(), 1);
        display.destroy_shared_image(TAB, Mailbox(3));
        assert!(display.core.surfaces.videos.of(TAB).is_empty());
        assert!(display.renderer().made[2].upgrade().is_none());
        // Its room is another's, and no byte was given back.
        make(&mut display, TAB, 4, 3);
        has(&display, (3, 1), &[4]);
        display.destroy_shared_image(TAB, Mailbox(4));
        make_picture(&mut display, TAB, 5);
        has(&display, (2, 1), &[4]);
    }

    /// What WebGL draws is an image like any other, of no bytes, which are its context's.
    /// None is made for a sink that Viz doesn't know, of a number that the client has an
    /// image of, past how many its process may have, or of what the process wasn't promised:
    /// only the last but one is more than a client may do. It is asked for once.
    #[test]
    fn a_picture_of_webgls_is_an_image_of_no_bytes() {
        let (ours, theirs) = (ChildProcessId(1), ChildProcessId(2));
        let promised = Arc::<WebGlImages>::default();
        let mut core = DisplayCore::new(ROOT, Arc::clone(&promised), Arc::new(drop));
        core.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        core.add_frame_sink(TAB, ours);
        core.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 0,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 2,
            raster_image_bytes_per_client: 0,
            bytes: 0,
        });
        let picture = |number| WebGlPictureId {
            context: WebGlContextId(1),
            number,
        };
        let mut make = |sink, mailbox, number| {
            core.create_webgl_image(sink, Mailbox(mailbox), picture(number));
            let told = core.create_webgl_image(sink, Mailbox(mailbox), picture(number));
            (told, core.shared_image_count(TAB))
        };
        let nothing = TellClient::Nothing;
        let _kept: Vec<_> = (1..=4)
            .map(|number| promised.promise(ours, picture(number)).unwrap())
            .collect();
        let _theirs = promised.promise(theirs, picture(5)).unwrap();
        assert_eq!(make(OTHER, 1, 1), (nothing, 0));
        assert_eq!(make(TAB, 1, 1), (nothing, 1));
        assert!(promised.take(ours, picture(1)).is_none());
        assert_eq!(make(TAB, 1, 2), (nothing, 1), "a number it has an image of");
        assert!(promised.take(ours, picture(2)).is_none());
        assert_eq!(make(TAB, 2, 5), (nothing, 1), "another process's");
        assert_eq!(make(TAB, 2, 9), (nothing, 1), "nobody's");
        assert_eq!(make(TAB, 2, 3), (nothing, 2));
        let told = core.create_webgl_image(TAB, Mailbox(3), picture(4));
        assert_eq!(told, TellClient::BadMessage(ours));
        assert_eq!(core.shared_image_count(TAB), 2);
        assert!(promised.take(ours, picture(4)).is_none());
    }

    /// A frame that waited for what WebGL draws is drawn once that is there, though nothing
    /// else changed.
    #[test]
    fn a_frame_that_waited_for_an_image_is_drawn() {
        use protocol::viz::{ResourceFormat, ResourceId, SharedImage, TransferableResource};
        let promised = Arc::<WebGlImages>::default();
        let mut core = DisplayCore::new(ROOT, Arc::clone(&promised), Arc::new(drop));
        core.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        let picture = WebGlPictureId {
            context: WebGlContextId(1),
            number: 1,
        };
        let promise = promised.promise(ChildProcessId::BROWSER, picture).unwrap();
        core.create_webgl_image(ROOT, Mailbox(1), picture);
        let mut frame = frame(Color::WHITE);
        frame.resource_list.push(TransferableResource {
            id: ResourceId(1),
            size: Size::new(2, 1),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(1)),
        });
        let told = core.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame);
        assert!(told.is_empty() && core.awaits_images(ROOT));
        core.needs_draw = false;
        assert!(core.images_settled().is_empty() && !core.needs_draw());
        promise.keep(None);
        let told = core.images_settled();
        assert!(told.contains(&VizHostMsg::FirstSurfaceActivation(ROOT)));
        assert!(core.needs_draw());
    }

    /// `image` of a video's, to show from now on.
    fn from_now(image: u64) -> VideoFrame {
        VideoFrame {
            image: Mailbox(image),
            show_at: TimeTicks::now(),
        }
    }

    /// A video shows a picture its own client made, till it is told
    /// another, or is gone, or its client lets the picture go: a stream
    /// holds none that isn't counted. Told of an image that is no picture
    /// of its client's, or of none, it shows what it did. It is drawn again
    /// when what it shows changes, if the frame drawn last has it, and not
    /// else.
    #[test]
    fn a_video_shows_what_its_client_says_and_has() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        // The pictures are numbered from 1 as they are made.
        make_picture(&mut display, ROOT, 11);
        make_picture(&mut display, ROOT, 12);
        display.create_shared_image(ROOT, Mailbox(13), SMALL, &[0; 16]);
        make_picture(&mut display, TAB, 14);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of_videos(&[1, 2]));
        display.draw_and_swap();
        let mut told = |stream, mailboxes: &[u64], shown: Option<&[u32]>| {
            assert!(!display.needs_draw());
            let next: Vec<_> = mailboxes.iter().copied().map(from_now).collect();
            let tell = display.set_video_frames(ROOT, VideoStreamId(stream), &next);
            assert_eq!(tell, TellClient::Nothing);
            let what = format!("{stream} told {mailboxes:?}");
            assert!(!display.needs_draw(), "{what}: at the next refresh");
            assert!(shown.is_none() || display.next_video_tick().is_some());
            display.tick_videos();
            assert_eq!(display.needs_draw(), shown.is_some(), "{what}");
            if let Some(shown) = shown {
                display.draw_and_swap();
                assert_eq!(display.renderer().videos.last().unwrap(), shown, "{what}");
            }
        };
        told(1, &[11], Some(&[1]));
        told(2, &[12], Some(&[1, 2]));
        // One picture of two videos.
        told(2, &[11], Some(&[1, 1]));
        told(1, &[11, 12], Some(&[1, 2]));
        // Not there, a tile, and another client's; none at all.
        for none in [10, 13, 14] {
            told(1, &[none], None);
        }
        told(1, &[], None);
        // A video no frame has, which is there once one has.
        told(3, &[11], None);
        assert_eq!(display.next_video_tick(), None);
        display.remove_video(TAB, VideoStreamId(1));
        display.tick_videos();
        assert!(!display.needs_draw(), "another client's");
        display.remove_video(ROOT, VideoStreamId(1));
        assert!(display.next_video_tick().is_some());
        display.tick_videos();
        assert!(display.needs_draw());
        display.draw_and_swap();
        assert_eq!(display.renderer().videos.last().unwrap(), &[1]);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of_videos(&[3, 1]));
        display.draw_and_swap();
        assert_eq!(display.renderer().videos.last().unwrap(), &[1]);
        // Its picture is another's too, in no frame now: let go, both show
        // nothing, and its memory with them.
        assert!(!display.needs_draw());
        display.destroy_shared_image(ROOT, Mailbox(12));
        display.destroy_shared_image(ROOT, Mailbox(13));
        display.tick_videos();
        assert!(!display.needs_draw());
        display.destroy_shared_image(ROOT, Mailbox(11));
        assert!(display.next_video_tick().is_some());
        display.tick_videos();
        assert!(display.needs_draw());
        assert!(display.renderer().made[0].upgrade().is_none());
        display.draw_and_swap();
        assert_eq!(display.renderer().videos.last().unwrap(), &[] as &[u32]);

        // A client gone takes its videos with it: one come again under its
        // number has none.
        let page = || frame_of_videos(&[1]);
        display.register_frame_sink_hierarchy(ROOT, TAB);
        let told = display.set_video_frames(TAB, VideoStreamId(1), &[from_now(14)]);
        assert_eq!(told, TellClient::Nothing);
        assert!(display.renderer().made[3].upgrade().is_some());
        display.remove_frame_sink(TAB);
        assert!(display.renderer().made[3].upgrade().is_none());
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.submit_compositor_frame(TAB, LocalSurfaceId::default(), page());
        assert!(display.core.surfaces.videos.of(TAB).is_empty());
        // One it doesn't know has none.
        let told = display.set_video_frames(OTHER, VideoStreamId(1), &[]);
        assert_eq!(told, TellClient::Nothing);
    }

    /// A client is told of each of its videos that shows another picture
    /// than in the frame drawn before: once, all of a frame's in one, only
    /// those the frame has, and when it is seen. Those of one that shows
    /// nothing any more aren't, nor is a picture no frame showed. One back
    /// on the screen is told of again.
    #[test]
    fn a_client_is_told_what_its_videos_show_as_it_changes() {
        let start = TimeTicks::now();
        let refresh = Duration::from_millis(10);
        let at = |n: u32| start.checked_add(refresh * n).unwrap();
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, TAB);
        for mailbox in 1..=5 {
            make_picture(&mut display, ROOT, mailbox);
        }
        let submit = |display: &mut Display<Images>, streams: &[u64]| {
            let id = LocalSurfaceId::default();
            display.submit_compositor_frame(ROOT, id, frame_of_videos(streams));
        };
        let core = |display: &mut Display<Images>, seen| {
            let frame = display.core.aggregate_owned(seen).unwrap();
            let mut told = display.core.finish_draw(frame.embedded.clone(), seen);
            assert!(told.len() <= 1, "one client's, together");
            let (sink, shown) = told.pop()?;
            assert_eq!((sink, shown.at), (ROOT, seen));
            let mut frames: Vec<_> = shown
                .frames
                .iter()
                .map(|shown| (shown.stream.0, shown.image.0))
                .collect();
            frames.sort_unstable();
            Some(frames)
        };
        let next = |display: &mut Display<Images>, stream, frames: &[(u64, u32)], seen| {
            let frames: Vec<_> = frames
                .iter()
                .map(|&(image, n)| VideoFrame {
                    image: Mailbox(image),
                    show_at: at(n),
                })
                .collect();
            let stream = VideoStreamId(stream);
            let told = display.core.set_video_frames(ROOT, stream, &frames, seen);
            assert_eq!(told, TellClient::Nothing);
        };
        submit(&mut display, &[1, 2, 4]);
        next(&mut display, 1, &[(1, 1), (2, 2), (3, 4)], at(1));
        next(&mut display, 2, &[(4, 1)], at(1));
        next(&mut display, 3, &[(5, 1)], at(1));
        assert_eq!(core(&mut display, at(1)), Some(vec![(1, 1), (2, 4)]));
        assert_eq!(core(&mut display, at(1)), None, "the same");
        assert!(display.core.pick_pictures(at(2)));
        assert_eq!(core(&mut display, at(2)), Some(vec![(1, 2)]));
        assert!(!display.core.pick_pictures(at(3)));
        assert!(display.core.awaits_picture(), "the third");
        assert_eq!(core(&mut display, at(3)), None);
        // Off the screen, and back on it.
        submit(&mut display, &[1]);
        assert_eq!(core(&mut display, at(3)), None);
        submit(&mut display, &[1, 2, 3]);
        assert_eq!(
            core(&mut display, at(4)),
            Some(vec![(1, 3), (2, 4), (3, 5)])
        );
        assert!(!display.core.awaits_picture());
        display.destroy_shared_image(ROOT, Mailbox(3));
        assert!(display.core.pick_pictures(at(5)));
        assert_eq!(core(&mut display, at(5)), None, "shows nothing");
        assert!(!display.core.pick_pictures(at(6)));
        // No frame of the root's, and none of its videos.
        next(&mut display, 1, &[(1, 9)], at(6));
        assert!(display.core.awaits_picture());
        display.core.remove_frame_sink(ROOT);
        assert!(display.core.aggregate_owned(at(6)).is_none());
        assert!(!display.core.awaits_picture());
    }

    /// The part `uv_rect` of what `context` presents, on all of the output.
    fn frame_of_webgl(context: u64) -> CompositorFrame {
        let mut drawn = frame(Color::WHITE);
        let uv_rect = RectF::new(0.0, 0.0, 1.0, 1.0);
        drawn.render_pass_list[0].quad_list = vec![DrawQuad {
            rect: uv_rect,
            shared_quad_state: 0,
            material: Material::Presented {
                by: Presenter::WebGl(WebGlContextId(context)),
                uv_rect,
                nearest_neighbor: false,
            },
        }];
        drawn
    }

    /// A canvas that is drawn past its page is drawn again when its context presents another
    /// picture, or none any more, if the frame drawn last has it, and not else: with what is
    /// there as it is drawn. A picture is let go of once neither shows it.
    #[test]
    fn what_webgl_presents_is_drawn_with_no_new_frame() {
        let process = ChildProcessId(1);
        let presented = Arc::<WebGlImages>::default();
        let (lets_go, let_go) = crossbeam_channel::bounded(8);
        let mut core = DisplayCore::new(
            ROOT,
            Arc::clone(&presented),
            Arc::new(move |image| lets_go.send(image).unwrap()),
        );
        core.add_frame_sink(ROOT, process);
        let now = TimeTicks::now();
        let present = |process, context, picture: Option<u32>| {
            let picture = picture.map(|n| (Arc::new(n) as SharedImageHandle, Size::new(4, 4)));
            presented.present((process, WebGlContextId(context)), picture);
        };
        // What the frame that is drawn now has of the canvas.
        let drawn = |core: &mut DisplayCore| {
            let made = core.aggregate_owned(now).unwrap();
            core.finish_draw(made.embedded.clone(), now);
            core.needs_draw = false;
            assert!(!core.awaits_picture() && !core.pick_pictures(now));
            assert_eq!(made.images.len(), made.resources.len());
            let mut images = made.images.values().map(|image| {
                let lease = image.downcast_ref::<PromisedImageLease>().unwrap();
                *lease.image().unwrap().downcast_ref::<u32>().unwrap()
            });
            let image = images.next();
            assert!(images.next().is_none());
            image
        };
        let changed = |core: &mut DisplayCore| {
            assert_eq!(core.awaits_picture(), core.pick_pictures(now));
            core.awaits_picture()
        };
        present(process, 1, Some(1));
        assert!(!changed(&mut core), "in no frame");
        let id = LocalSurfaceId::default();
        core.submit_compositor_frame(ROOT, id, frame_of_webgl(1));
        assert_eq!(drawn(&mut core), Some(1));
        // Another context's, and another process's.
        present(process, 2, Some(20));
        present(ChildProcessId(2), 1, Some(21));
        assert!(!changed(&mut core));
        present(process, 1, Some(2));
        present(process, 1, Some(3));
        assert!(changed(&mut core));
        assert!(let_go.is_empty(), "1 is on the screen");
        assert_eq!(drawn(&mut core), Some(3));
        assert_eq!(let_go.len(), 1);
        present(process, 1, None);
        assert!(changed(&mut core));
        assert_eq!(drawn(&mut core), None);
        // Still, it is one of the frame's.
        present(process, 1, Some(4));
        assert!(changed(&mut core));
        assert_eq!(drawn(&mut core), Some(4));
        core.submit_compositor_frame(ROOT, id, frame_of_webgl(2));
        assert_eq!(drawn(&mut core), Some(20));
        present(process, 1, Some(5));
        assert!(!changed(&mut core), "it is in the frame no more");
        // Nor is anything, once there is no frame.
        present(process, 2, Some(6));
        core.remove_frame_sink(ROOT);
        assert!(core.aggregate_owned(now).is_none());
        assert!(!core.awaits_picture());
    }

    /// A canvas that is drawn past its page is drawn again once another picture of it is
    /// there, or none any more, if the frame drawn last has it; and the clients that wait for
    /// a frame to draw wait till it is. What isn't there is presented by nobody, and a
    /// picture is on one canvas.
    #[test]
    fn what_a_canvas_presents_is_drawn_with_no_new_frame() {
        let (one, other) = (ChildProcessId(1), ChildProcessId(2));
        let (lets_go, let_go) = crossbeam_channel::bounded(8);
        let mut core = DisplayCore::new(
            ROOT,
            Arc::default(),
            Arc::new(move |image| lets_go.send(image).unwrap()),
        );
        core.add_frame_sink(ROOT, one);
        let now = TimeTicks::now();
        for (process, mailbox) in [(one, 1), (one, 2), (one, 3), (other, 4)] {
            let (owner, mailbox) = (ImageOwner::Canvases(process), Mailbox(mailbox));
            let charge = core.validate_drawn_image(owner, mailbox, PIXEL).unwrap();
            core.insert_shared_image(owner, mailbox, Arc::new(mailbox), charge);
        }
        let present = |core: &mut DisplayCore, process, canvas, mailbox| {
            let picture = PresentedPicture {
                canvas: PresentedCanvasId(canvas),
                mailbox: Mailbox(mailbox),
                size: Size::new(4, 4),
            };
            core.present_canvas(process, picture);
        };
        let destroy = |core: &mut DisplayCore, mailbox| {
            core.destroy_shared_image(ImageOwner::Canvases(one), Mailbox(mailbox));
        };
        let submit = |core: &mut DisplayCore, canvas| {
            let mut drawn = frame_of_webgl(0);
            let material = &mut drawn.render_pass_list[0].quad_list[0].material;
            let Material::Presented { by, .. } = material else {
                unreachable!("such a frame");
            };
            *by = Presenter::Canvas(PresentedCanvasId(canvas));
            core.submit_compositor_frame(ROOT, LocalSurfaceId::default(), drawn);
        };
        // What the frame that is drawn now has of the canvas.
        let drawn = |core: &mut DisplayCore| {
            let made = core.aggregate_owned(now).unwrap();
            core.finish_draw(made.embedded.clone(), now);
            core.needs_draw = false;
            assert!(!core.awaits_picture() && !core.pick_pictures(now) && !core.is_behind());
            let mut images = made.images.values();
            let image = images
                .next()
                .map(|it| it.downcast_ref::<Mailbox>().unwrap().0);
            assert!(images.next().is_none());
            image
        };
        let changed = |core: &mut DisplayCore| {
            assert_eq!(core.awaits_picture(), core.pick_pictures(now));
            assert_eq!(core.awaits_picture(), core.is_behind());
            core.awaits_picture()
        };
        present(&mut core, one, 7, 1);
        assert!(!changed(&mut core), "in no frame");
        submit(&mut core, 7);
        assert_eq!(drawn(&mut core), Some(1));

        // Another canvas, another process's of the same number, and what isn't there.
        present(&mut core, one, 8, 2);
        present(&mut core, other, 7, 4);
        present(&mut core, one, 7, 4);
        assert!(!changed(&mut core));
        present(&mut core, one, 7, 3);
        destroy(&mut core, 1);
        assert!(changed(&mut core));
        assert_eq!(drawn(&mut core), Some(3));
        // It goes to another canvas, where the one before was.
        present(&mut core, one, 8, 3);
        assert!(changed(&mut core));
        assert_eq!(drawn(&mut core), None);
        destroy(&mut core, 2);
        submit(&mut core, 8);
        assert_eq!(drawn(&mut core), Some(3));
        destroy(&mut core, 3);
        assert!(changed(&mut core));
        assert_eq!(drawn(&mut core), None);

        // With all that its process has.
        submit(&mut core, 9);
        for mailbox in [5, 6].map(Mailbox) {
            let owner = ImageOwner::Canvases(one);
            let charge = core.validate_drawn_image(owner, mailbox, PIXEL).unwrap();
            core.insert_shared_image(owner, mailbox, Arc::new(mailbox), charge);
            present(&mut core, one, 9, mailbox.0);
            assert_eq!(drawn(&mut core), Some(mailbox.0));
        }
        core.destroy_canvases(one, Some(Mailbox(6)));
        assert!(!changed(&mut core));
        core.destroy_canvases(one, None);
        assert!(changed(&mut core));
        assert_eq!(drawn(&mut core), None);
        assert!(let_go.is_empty(), "what WebGL has go back to it");
    }

    /// The display a test or headless drives says when it is to be ticked
    /// for its videos, and what their clients are to be told, once.
    #[test]
    fn a_driven_display_ticks_for_its_videos_and_keeps_what_they_showed() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        make_picture(&mut display, ROOT, 1);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of_videos(&[1]));
        display.draw_and_swap();
        assert_eq!(display.next_video_tick(), None);
        let before = TimeTicks::now();
        let later = VideoFrame {
            image: Mailbox(1),
            show_at: before.checked_add(Duration::from_secs(3600)).unwrap(),
        };
        display.set_video_frames(ROOT, VideoStreamId(1), &[later]);
        assert!(display.next_video_tick().unwrap() <= DEFAULT_VSYNC_INTERVAL);
        display.tick_videos();
        assert!(!display.needs_draw(), "not yet");
        display.set_video_frames(ROOT, VideoStreamId(1), &[from_now(1)]);
        display.tick_videos();
        display.draw_and_swap();
        let told = display.take_videos_shown();
        let [(ROOT, shown)] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(shown.frames.len(), 1);
        assert!(shown.at > before);
        assert!(display.take_videos_shown().is_empty());
        assert_eq!(display.next_video_tick(), None);
    }

    /// The GPU makes no picture of what it was given: the video told to
    /// show it (which it was before the GPU said so) shows nothing.
    #[test]
    fn a_picture_the_gpu_didnt_make_is_no_longer_a_videos() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        make_picture(&mut display, ROOT, 1);
        display.set_video_frames(ROOT, VideoStreamId(1), &[from_now(1)]);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of_videos(&[1]));
        display.draw_and_swap();
        assert_eq!(display.renderer().videos, [vec![1]]);
        let told = display.core.shared_image_failed(
            ImageOwner::Sink(ROOT),
            Mailbox(1),
            |_| true,
            SharedImageFailure::OutOfMemory,
        );
        assert_eq!(told, TellClient::ContextLost);
        display.tick_videos();
        assert!(display.needs_draw());
        display.draw_and_swap();
        assert_eq!(display.renderer().videos, [vec![1], vec![]]);
    }

    /// A client's videos are so many at most, each of its sinks': one more
    /// is a bad message, those it has stay as they are, and one that shows
    /// nothing any more makes room.
    #[test]
    fn a_videos_too_many_is_a_bad_message() {
        use protocol::viz::MAX_VIDEO_STREAMS;
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.add_frame_sink(SUBFRAME, ChildProcessId(1));
        make_picture(&mut display, TAB, 1);
        make_picture(&mut display, TAB, 2);
        make_picture(&mut display, SUBFRAME, 1);
        let most = u64::try_from(MAX_VIDEO_STREAMS).unwrap();
        let mut set = |sink, stream, mailbox: u64| {
            display.set_video_frames(sink, VideoStreamId(stream), &[from_now(mailbox)])
        };
        for stream in 0..most {
            assert_eq!(set(TAB, stream, 1), TellClient::Nothing);
        }
        assert_eq!(set(TAB, 5, 2), TellClient::Nothing, "one it has");
        assert_eq!(set(SUBFRAME, most, 1), TellClient::Nothing);
        assert_eq!(set(TAB, most, 9), TellClient::Nothing, "of no picture");
        display.remove_video(TAB, VideoStreamId(5));
        let mut set = |sink, stream, mailbox: u64| {
            display.set_video_frames(sink, VideoStreamId(stream), &[from_now(mailbox)])
        };
        assert_eq!(set(TAB, most, 1), TellClient::Nothing, "its room");
        let bad = TellClient::BadMessage(ChildProcessId(1));
        assert_eq!(set(TAB, 5, 1), bad);
        assert_eq!(
            display.core.surfaces.videos.of(TAB).len(),
            MAX_VIDEO_STREAMS
        );
    }

    /// The GPU's failure to make an image its client has since destroyed and
    /// made again under the same mailbox is the old one's: the new one
    /// stays, and nothing is told; the new one's own failure is.
    #[test]
    fn a_failure_for_an_image_made_again_is_the_old_ones() {
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.create_shared_image(TAB, Mailbox(1), quad, &[0; 16]);
        display.destroy_shared_image(TAB, Mailbox(1));
        display.create_shared_image(TAB, Mailbox(1), quad, &[0; 16]);
        let made =
            |n: u32| move |handle: &SharedImageHandle| *handle.downcast_ref::<u32>().unwrap() == n;
        assert_eq!(
            display.core.shared_image_failed(
                ImageOwner::Sink(TAB),
                Mailbox(1),
                made(1),
                SharedImageFailure::OutOfMemory
            ),
            TellClient::Nothing
        );
        assert_eq!(display.shared_image_count(TAB), 1);
        assert_eq!(
            display.core.shared_image_failed(
                ImageOwner::Sink(TAB),
                Mailbox(1),
                made(2),
                SharedImageFailure::OutOfMemory
            ),
            TellClient::ContextLost
        );
        assert_eq!(display.shared_image_count(TAB), 0);
    }

    /// With every client's bytes at the limit, or none on the GPU, a client
    /// process is told its context is lost, once: not again till it has
    /// destroyed its images (its compositor's answer, all of them, before
    /// it makes any again), or, with none made, one of those not made.
    /// Each process is told of its own; one gone and come again is told
    /// anew. No GPU at all is no client's to be told of.
    #[test]
    fn with_no_memory_a_client_process_loses_its_context_till_its_images_go() {
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.add_frame_sink(SUBFRAME, ChildProcessId(1));
        display.add_frame_sink(OTHER, ChildProcessId(2));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 1000,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 100,
            raster_image_bytes_per_client: 0,
            bytes: 48,
        });
        let made = |display: &mut Display<Images>, sink, n| {
            display.create_shared_image(sink, Mailbox(n), quad, &[0; 16])
        };
        // The root's 32 and the tab's 16 are all of it.
        made(&mut display, ROOT, 1);
        made(&mut display, ROOT, 2);
        assert_eq!(made(&mut display, TAB, 1), TellClient::Nothing);
        assert_eq!(made(&mut display, TAB, 2), TellClient::ContextLost);
        assert_eq!(made(&mut display, TAB, 3), TellClient::Nothing, "once");
        assert_eq!(
            made(&mut display, SUBFRAME, 1),
            TellClient::Nothing,
            "its process's"
        );
        // One of those not made destroyed: it has one still.
        display.destroy_shared_image(TAB, Mailbox(2));
        assert_eq!(
            made(&mut display, TAB, 4),
            TellClient::Nothing,
            "not answered"
        );
        // Its last: told again. Its 16 are free for one, not two.
        display.destroy_shared_image(TAB, Mailbox(1));
        assert_eq!(made(&mut display, TAB, 5), TellClient::Nothing);
        assert_eq!(
            made(&mut display, TAB, 6),
            TellClient::ContextLost,
            "answered"
        );
        // Its images of before are gone though it has made another since:
        // its videos and its tiles go each on their own.
        let bytes = 64;
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 1000,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 100,
            raster_image_bytes_per_client: 0,
            bytes,
        });
        assert_eq!(made(&mut display, TAB, 8), TellClient::Nothing);
        assert_eq!(made(&mut display, TAB, 9), TellClient::Nothing, "stands");
        display.destroy_shared_image(TAB, Mailbox(8));
        assert_eq!(made(&mut display, TAB, 10), TellClient::Nothing);
        assert_eq!(made(&mut display, TAB, 11), TellClient::Nothing, "stands");
        display.destroy_shared_image(TAB, Mailbox(5));
        assert_eq!(made(&mut display, TAB, 12), TellClient::Nothing);
        assert_eq!(made(&mut display, TAB, 13), TellClient::ContextLost);
        display.destroy_shared_image(TAB, Mailbox(12));
        // One of its sinks gone, the other's is what it was told.
        display.remove_frame_sink(SUBFRAME);
        assert_eq!(
            made(&mut display, TAB, 7),
            TellClient::Nothing,
            "its other sink"
        );
        // A process with none made: answered by one of those not made.
        assert_eq!(made(&mut display, OTHER, 1), TellClient::ContextLost);
        assert_eq!(made(&mut display, OTHER, 2), TellClient::Nothing);
        display.destroy_shared_image(OTHER, Mailbox(1));
        assert_eq!(made(&mut display, OTHER, 3), TellClient::ContextLost);
        // Gone, and a sink of it again.
        display.remove_frame_sink(OTHER);
        display.add_frame_sink(OTHER, ChildProcessId(2));
        assert_eq!(
            made(&mut display, OTHER, 4),
            TellClient::ContextLost,
            "anew"
        );

        // Its canvases' pictures are its images too, till it loses them all.
        let canvases = ImageOwner::Canvases(ChildProcessId(2));
        for mailbox in [1, 2].map(Mailbox) {
            let bytes = 0;
            let charge = display
                .core
                .room_for(canvases, mailbox, bytes, ImageKind::Canvas);
            let image = Arc::new(0u32);
            display
                .core
                .insert_shared_image(canvases, mailbox, image, charge.unwrap());
        }
        display.destroy_shared_image(OTHER, Mailbox(4));
        assert_eq!(made(&mut display, OTHER, 5), TellClient::ContextLost);
        display.core.destroy_shared_image(canvases, Mailbox(1));
        assert_eq!(made(&mut display, OTHER, 6), TellClient::Nothing, "stands");
        display.core.destroy_canvases(ChildProcessId(2), None);
        assert_eq!(made(&mut display, OTHER, 7), TellClient::ContextLost);

        // The GPU out of memory: its room given back, told once.
        let mut display = Display::new(
            Images {
                fails: Some(SharedImageFailure::OutOfMemory),
                ..Images::default()
            },
            ROOT,
        );
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 16,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 1,
            raster_image_bytes_per_client: 0,
            bytes: 32,
        });
        assert_eq!(made(&mut display, TAB, 1), TellClient::ContextLost);
        assert_eq!(made(&mut display, TAB, 2), TellClient::Nothing, "once");
        display.renderer_mut().fails = None;
        display.destroy_shared_image(TAB, Mailbox(1));
        assert_eq!(made(&mut display, TAB, 3), TellClient::Nothing, "its room");
        assert_eq!(display.shared_image_count(TAB), 1);
        // No GPU.
        display.renderer_mut().fails = Some(SharedImageFailure::NoGpu);
        assert_eq!(made(&mut display, ROOT, 1), TellClient::Nothing);
    }

    #[test]
    fn hit_test_observer_fires_only_on_change_and_tracks_opacity_zero_children() {
        use gfx::Transform;
        use protocol::viz::{
            EmbedToken, HitTestFlags, HitTestRegion, HitTestRegionList, SurfaceId,
        };

        let child = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let grandchild = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let child_sid = SurfaceId {
            frame_sink_id: child,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x11; 16]),
            },
        };
        let grandchild_sid = SurfaceId {
            frame_sink_id: grandchild,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x22; 16]),
            },
        };

        let snapshots: Arc<Mutex<Vec<Arc<[AggregatedHitTestRegion]>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&snapshots);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.set_hit_test_observer(Arc::new(move |regions| {
            seen.lock().unwrap().push(regions);
        }));
        display.add_frame_sink(child, ChildProcessId(1));
        display.add_frame_sink(grandchild, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, child);
        display.register_frame_sink_hierarchy(child, grandchild);

        // Root references `child` ONLY in hit_test (simulating opacity: 0), not in quads.
        let mut root_frame = frame(Color::WHITE);
        root_frame.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 200.0, 200.0),
            regions: vec![HitTestRegion {
                surface_range: SurfaceRange::single(child_sid),
                flags: HitTestFlags::CHILD_SURFACE,
                rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                transform: Transform::translate(10.0, 20.0),
                sorting_context_id: 0,
            }],
        }));
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root_frame.clone());
        assert!(display.draw_and_swap());
        assert_eq!(snapshots.lock().unwrap().len(), 1);
        assert_eq!(display.hit_test_regions().unwrap().len(), 2);

        // Redrawing with an identical frame does NOT notify observer again.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root_frame);
        assert!(display.draw_and_swap());
        assert_eq!(snapshots.lock().unwrap().len(), 1);

        // Submitting a new frame from the opacity: 0 child (embedding grandchild)
        // marks display needs_draw and pushes the updated snapshot.
        let mut child_frame = frame(Color::WHITE);
        child_frame.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 100.0, 100.0),
            regions: vec![HitTestRegion {
                surface_range: SurfaceRange::single(grandchild_sid),
                flags: HitTestFlags::CHILD_SURFACE,
                rect: RectF::new(0.0, 0.0, 40.0, 40.0),
                transform: Transform::translate(5.0, 5.0),
                sorting_context_id: 0,
            }],
        }));
        display.submit_compositor_frame(child, child_sid.local_surface_id, child_frame);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert_eq!(snapshots.lock().unwrap().len(), 2);
        assert_eq!(display.hit_test_regions().unwrap().len(), 3);
    }

    #[test]
    fn display_defers_stale_root_draw_during_pending_resize_until_activation_or_deadline() {
        use protocol::viz::{EmbedToken, SurfaceId};

        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let lsid = |seq: u32, tok: u8| LocalSurfaceId {
            parent_sequence_number: seq,
            child_sequence_number: 0,
            embed_token: EmbedToken([tok; 16]),
        };
        let sized = |w: f32, h: f32, color: Color, dep: Option<SurfaceId>, deadline: u32| {
            let rect = RectF::new(0.0, 0.0, w, h);
            CompositorFrame {
                metadata: CompositorFrameMetadata {
                    device_scale_factor: 1.0,
                    frame_token: 1,
                    root_background_color: color,
                    activation_dependencies: dep.into_iter().collect(),
                    deadline_in_frames: deadline,
                    ..Default::default()
                },
                resource_list: Vec::new(),
                render_pass_list: vec![CompositorRenderPass {
                    filters: Vec::new(),
                    backdrop_filters: Vec::new(),
                    backdrop_filter_bounds: None,
                    backdrop_mask: None,
                    id: RenderPassId(1),
                    output_rect: rect,
                    damage_rect: rect,
                    shared_quad_state_list: vec![SharedQuadState::default()],
                    quad_list: vec![DrawQuad {
                        rect,
                        shared_quad_state: 0,
                        material: Material::SolidColor { color },
                    }],
                }],
                hit_test: None,
            }
        };

        let mut display = Display::new(Copying, ROOT);
        display.add_frame_sink(tab, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, tab);

        // Initial 2x1 draw establishes active root size 2x1.
        display.resize(Size::new(2, 1), 1.0);
        display.submit_compositor_frame(ROOT, lsid(1, 1), sized(2.0, 1.0, Color::WHITE, None, 0));
        assert!(display.draw_and_swap());

        // Resize to 4x2: new root frame is pending on tab(seq=1).
        display.resize(Size::new(4, 2), 1.0);
        let dep1 = SurfaceId {
            frame_sink_id: tab,
            local_surface_id: lsid(1, 2),
        };
        let activated = display.submit_compositor_frame(
            ROOT,
            lsid(2, 1),
            sized(4.0, 2.0, Color::BLACK, Some(dep1), 4),
        );
        assert!(activated.is_empty());
        assert!(display.has_pending_surfaces());
        display.request_copy_of_output(CopyOutputRequestId(1));
        // Must defer drawing stale 2x1 root frame onto 4x2 output while 4x2 root is pending.
        assert!(!display.draw_and_swap());
        assert!(display.take_copy_results().is_empty());

        // Child activation cascades root 4x2 activation and unblocks draw + copy request.
        let activated = display.submit_compositor_frame(
            tab,
            lsid(1, 2),
            sized(4.0, 2.0, Color::BLACK, None, 0),
        );
        assert_eq!(
            activated,
            [
                VizHostMsg::FirstSurfaceActivation(tab),
                VizHostMsg::FrameTokenChanged(tab, 1, lsid(1, 2)),
                VizHostMsg::FrameTokenChanged(ROOT, 1, lsid(2, 1)),
            ]
        );
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert_eq!(
            display.take_copy_results(),
            [(CopyOutputRequestId(1), copy_of([0, 0, 0, 255]))]
        );

        // Second resize to 6x3 with deadline=2: stays deferred through 1 tick, draws on tick 2.
        display.resize(Size::new(6, 3), 1.0);
        let dep2 = SurfaceId {
            frame_sink_id: tab,
            local_surface_id: lsid(2, 2),
        };
        display.submit_compositor_frame(
            ROOT,
            lsid(3, 1),
            sized(6.0, 3.0, Color::WHITE, Some(dep2), 2),
        );
        assert!(!display.draw_and_swap());
        assert!(display.tick_deadlines().is_empty());
        assert!(!display.draw_and_swap());
        assert_eq!(
            display.tick_deadlines(),
            [VizHostMsg::FrameTokenChanged(ROOT, 1, lsid(3, 1))]
        );
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
    }
}
