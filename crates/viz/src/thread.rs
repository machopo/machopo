//! The Viz compositor thread (`VizCompositorThread` in Chromium) and its paired
//! blocking GPU presentation thread (`CrGpuMain` in Chromium).
//!
//! `VizCompositorThread` owns pure-CPU scheduling, `SurfaceManager`,
//! `SurfaceAggregator`, `HitTestAggregator`, `BeginFrameSource`,
//! [`DisplayScheduler`], and the [`VSyncSource`] connection. It never calls
//! blocking GPU driver operations, so `BeginFrame` dispatch and
//! `FrameTokenChanged` resize-backpressure release remain responsive even while
//! `CrGpuMain` is blocked inside `surface.configure()`,
//! `get_current_texture()`, or `present()`.
//!
//! `CrGpuMain` exclusively owns the [`DirectRenderer`], uploads
//! `CreateSharedImage` pixel buffers and draws the clients' tiles
//! (`GpuRasterMsg::Draw`) in strict FIFO order ahead of `DrawFrame`, drops
//! each pixel buffer before telling its client its pixels are returned,
//! executes draws / copy readbacks / `LoseContext` / `Shutdown`, and sends
//! `SwapAck` back to `VizCompositorThread`. What it
//! has for the browser (a copy, the GPU it draws with, that it can't draw)
//! goes by Viz's way to the browser itself.

mod canvas_commands;

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use base::memory::{self, Part};
use crossbeam_channel::{Receiver, Select, SelectTimeoutError, Sender, TryRecvError, unbounded};
use gfx::Size;
use ipc::TimeTicks;
use protocol::SharedBuffer;
use protocol::gpu_raster::{
    BatchImage, BatchTile, CanvasRead, DrawnOver, GpuRasterClient, GpuRasterClientMsg,
    GpuRasterMsg, ImagePixels, LentPicture, LentVideo, PictureOfWebGl, PresentedPicture,
    RasterRecorder, TileBatch, TilePart, ToGpuRaster,
};
use protocol::message_name::Named;
use protocol::viz::{
    AggregatedHitTestRegions, CANVAS_MEMORY_PER_CLIENT, ChildProcessId,
    CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, CopyOutputRequestId, DecodedPictureId,
    DisplayMsg, FrameSinkBadMessage, FrameSinkClient, FrameSinkId, HeldForRaster, Mailbox,
    ResourceId, SharedImageFormat, SharedImageLimits, TransferableResource, VideoStreamId,
    VizHostMsg, VizInit, VizMsg, YuvColorSpace, gpu_text,
};
use viz_platform::{DEFAULT_VSYNC_INTERVAL, SoftwareVSyncSource, VSyncSource, VSyncTick};

use crate::canvases_for_webgl::{CanvasToGive, ForWebGl, HeldForWebGl};
use crate::display::{
    BeforeTiles, DisplayCore, ImageOwner, Lent, NoMoreTiles, NotMade, Pixels, RecorderId,
    SharedImageFailure, SharedImageHandle, TellClient, TileToDraw, Tiles, TilesNotDrawn,
    VideoToLend,
};
use crate::gpu_watchdog::WatchedThread;
use crate::picture_reader::{CanvasReading, PictureToRead};
use crate::raster_images::ImagesRefused;
use crate::sink_auth::{Checked, SinkGrants};
use crate::video_streams::Refresh;
use crate::webgl_images::{LetGo, PromisedImage, PromisedImageLease, WebGlImages};
use crate::{
    AggregatedFrame, BeginFrameSource, CopyFailure, DirectRenderer, DisplayScheduler,
    OwnedAggregatedFrame,
};
use canvas_commands::{CanvasCommands, Images};

/// Viz's way to the browser (`mojom::FrameSinkManagerClient`), for what it
/// tells the browser ([`VizHostMsg`]). Called on Viz's threads, so it only
/// posts the message to the browser's UI thread, which takes it to whose
/// it is; once Viz is a process of its own, its channel to the browser.
pub type FrameSinkManagerClient = Arc<dyn Fn(VizHostMsg) + Send + Sync>;

/// How long a client's `BeginFrame` may go unanswered before it is logged.
const UNANSWERED: Duration = Duration::from_secs(1);

/// Monotonic identifier assigned by `VizCompositorThread` to each accepted
/// `CreateSharedImage` so `CrGpuMain` can track GPU texture lifetimes even when
/// a client destroys and immediately reuses the same [`Mailbox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SharedImageId(u64);

/// Lease stored in `SurfaceManager` and in-flight [`OwnedAggregatedFrame`]s on
/// `VizCompositorThread`. Dropping the final clone (after both client
/// `DestroySharedImage` and every frame referencing it are gone) queues
/// [`VizToGpu::ReleaseSharedImage`] on the same FIFO channel so `CrGpuMain`
/// returns the GPU texture to its pool.
struct SharedImageLease {
    id: SharedImageId,
    release_tx: Sender<VizToGpu>,
    /// What draws it waits here yet ([`CanvasCommands`]), for this thread alone to know.
    is_held_back: AtomicBool,
}

impl SharedImageLease {
    fn set_held_back(&self, is_held_back: bool) {
        self.is_held_back.store(is_held_back, Ordering::Relaxed);
    }
}

/// What `CrGpuMain` knows `image` by, if it is one that it makes.
fn id_of(image: &SharedImageHandle) -> Option<SharedImageId> {
    Some(image.downcast_ref::<SharedImageLease>()?.id)
}

/// Whether `image` is one that `CrGpuMain` has yet to be told to draw: a frame that shows it
/// isn't to be drawn before.
pub(crate) fn is_held_back(image: &SharedImageHandle) -> bool {
    let image = image.downcast_ref::<SharedImageLease>();
    image.is_some_and(|image| image.is_held_back.load(Ordering::Relaxed))
}

/// A tile for `CrGpuMain` to have drawn.
struct TileToMake {
    tile: BatchTile,
    /// What it is an image as, if it is one: one of a sink that is gone is
    /// drawn for the glyphs that are drawn with it, which later ones have.
    id: Option<SharedImageId>,
    /// What it is drawn over, if there is that image. It is released after,
    /// however soon its client lets go of it.
    was: Option<SharedImageId>,
}

/// The renderer processes whose tiles and canvases the GPU may draw, by their ends,
/// and whether it does.
struct GpuRasterClients {
    clients: HashMap<ChildProcessId, RasterProcess>,
    draws: bool,
    /// How much the images that each's tiles are drawn with may take there, and how much
    /// its canvases' pictures may, to begin with.
    image_bytes: u64,
    canvas_bytes: u64,
    /// How much of its canvases' pictures the WebGL contexts of each may have: they are
    /// on no other count.
    webgl_bytes: u64,
}

struct RasterProcess {
    client: GpuRasterClient,
    /// The GPU draws no more of its, whatever it does for the others.
    has_failed: bool,
    /// How much the images that its tiles are drawn with may take there.
    image_bytes: u64,
    /// How much its canvases' pictures may: less, each time that there is no memory for it.
    canvas_bytes: u64,
    /// Some of a canvas's picture is being read for it.
    is_reading: Arc<AtomicBool>,
    /// What its WebGL contexts have of its canvases' pictures.
    for_webgl: ForWebGl,
}

impl RasterProcess {
    /// It is told whether the GPU `draws` its tiles and canvases, and how much they may
    /// have there.
    fn hears(&self, draws: bool) {
        self.client.send(if draws {
            GpuRasterClientMsg::On {
                image_bytes: self.image_bytes,
                canvas_bytes: self.canvas_bytes,
            }
        } else {
            GpuRasterClientMsg::Off
        });
    }
}

/// A process reads a second canvas before it has heard of the first.
struct ReadsAnother;

impl GpuRasterClients {
    /// None, and it doesn't yet.
    fn new(limits: &SharedImageLimits) -> Self {
        Self {
            clients: HashMap::new(),
            draws: false,
            image_bytes: limits.raster_image_bytes_per_client,
            canvas_bytes: limits.canvas_bytes_per_client,
            webgl_bytes: limits.canvas_bytes_per_client.min(CANVAS_MEMORY_PER_CLIENT),
        }
    }

    /// `process`'s end, which hears if the GPU draws tiles already; or none
    /// once its channel is over.
    fn set(&mut self, process: ChildProcessId, client: Option<GpuRasterClient>) {
        match client {
            Some(client) => {
                let its = RasterProcess {
                    client,
                    has_failed: false,
                    image_bytes: self.image_bytes,
                    canvas_bytes: self.canvas_bytes,
                    is_reading: Arc::default(),
                    for_webgl: ForWebGl::default(),
                };
                if self.draws {
                    its.hears(true);
                }
                self.clients.insert(process, its);
            }
            None => {
                self.clients.remove(&process);
            }
        }
    }

    /// Whether it does is now `draws`, which each hears if it is new.
    fn tell(&mut self, draws: bool) {
        if self.draws == draws {
            return;
        }
        self.draws = draws;
        for its in self.clients.values().filter(|its| !its.has_failed) {
            its.hears(draws);
        }
    }

    /// It draws `process`'s no more, whatever it does for the others.
    fn fail(&mut self, process: ChildProcessId) {
        let its = self.clients.get_mut(&process);
        if let Some(its) = its.filter(|its| !its.has_failed) {
            its.has_failed = true;
            its.client.send(GpuRasterClientMsg::Off);
        }
    }

    /// There is no memory for an image of `process`'s, whose canvases had `bytes` of it: they
    /// may have half of that from now on. They are lost by it, as its tiles are, and its page
    /// draws them again at once, which would end as this did, again and again.
    fn no_memory(&mut self, process: ChildProcessId, bytes: u64) {
        let Some(its) = self.clients.get_mut(&process) else {
            return;
        };
        let bytes = its.canvas_bytes.min(bytes / 2);
        if bytes == its.canvas_bytes {
            return;
        }
        its.canvas_bytes = bytes;
        if self.draws && !its.has_failed {
            its.hears(true);
        }
    }

    /// `process` is to hear of `read`, whatever it does with the GPU: none if its
    /// channel is over.
    fn read(
        &self,
        process: ChildProcessId,
        read: CanvasRead,
    ) -> Result<Option<CanvasReading>, ReadsAnother> {
        let Some(its) = self.clients.get(&process) else {
            return Ok(None);
        };
        if its.is_reading.swap(true, Ordering::AcqRel) {
            return Err(ReadsAnother);
        }
        let (client, is_reading) = (its.client.clone(), its.is_reading.clone());
        Ok(Some(CanvasReading::new(read, client, is_reading)))
    }

    /// Counts a picture of `bytes` that a WebGL context of `process`'s is to have: none if
    /// they would have more than its canvases may. Without that a process could let go of
    /// pictures that its contexts have yet, and have more of them drawn.
    fn for_webgl(&self, process: ChildProcessId, bytes: u64) -> Option<HeldForWebGl> {
        let its = self.clients.get(&process)?;
        its.for_webgl.hold(bytes, self.webgl_bytes)
    }
}

impl Drop for SharedImageLease {
    fn drop(&mut self) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.release_tx.send(VizToGpu::ReleaseSharedImage(self.id));
    }
}

/// FIFO command stream from `VizCompositorThread` to `CrGpuMain`.
enum VizToGpu {
    CreateSharedImage {
        sink: FrameSinkId,
        mailbox: Mailbox,
        id: SharedImageId,
        size: Size,
        format: SharedImageFormat,
        pixels: SharedBuffer,
        /// The client's end, for its pixels' buffer back: a copy of
        /// `VizCompositorThread`'s, so the two threads share no table.
        client: Option<FrameSinkClient>,
    },
    /// An image of the picture a decoder of `process`'s left on the GPU.
    CreateDecodedImage {
        sink: FrameSinkId,
        mailbox: Mailbox,
        id: SharedImageId,
        process: ChildProcessId,
        picture: DecodedPictureId,
        color_space: YuvColorSpace,
    },
    /// Tiles of a recorder's for the GPU to draw.
    DrawTiles {
        of: RecorderId,
        owner: ImageOwner,
        tiles: Vec<TileToMake>,
        images: Vec<BatchImage>,
        /// What the commands call each picture that is lent them, and the image that
        /// it is, if there is that: as [`TileToMake::was`].
        lent: Vec<(u64, Option<SharedImageId>)>,
        videos: Vec<VideoToLend>,
        words: u32,
        commands: Vec<SharedBuffer>,
    },
    /// What WebGL drew is a picture of `process`'s canvases, if it did draw it.
    DrawWebGl {
        process: ChildProcessId,
        mailbox: Mailbox,
        id: SharedImageId,
        picture: PromisedImageLease,
        size: Size,
    },
    /// The shaders that draw them are compiled, or can't be. No one's command:
    /// `CrGpuMain` finds it so as it waits for one.
    Compiled,
    /// `DirectRenderer::before_tiles`.
    BeforeTiles(RecorderId, BeforeTiles),
    /// `DirectRenderer::no_more_tiles`.
    NoMoreTiles(ChildProcessId, NoMoreTiles),
    /// `DirectRenderer::read_canvas`.
    ReadCanvas(SharedImageId, CanvasReading),
    /// A canvas's picture is for the WebGL context that waits for it.
    GiveToWebGl(SharedImageId, Arc<CanvasToGive>, HeldForWebGl),
    FlushSharedImages,
    ReleaseSharedImage(SharedImageId),
    /// Nobody draws one of WebGL's any more.
    ReleasePromisedImage(Arc<PromisedImage>),
    Resize(Size, f32),
    SetBackgroundColor(gfx::Color),
    LoseContext,
    DrawFrame {
        frame: OwnedAggregatedFrame,
        copy_requests: Vec<CopyOutputRequestId>,
    },
    /// `CrGpuMain` hangs, never to take another command, for the
    /// watchdog to end the GPU process (`about:gpuhang`).
    Hang,
    Shutdown,
}

impl VizToGpu {
    /// Whether it is for a picture that WebGL has yet to draw.
    fn waits_for_webgl(&self) -> bool {
        matches!(self, Self::DrawWebGl { picture, .. } if !picture.is_settled())
    }
}

/// Viz's threads as a watchdog watches them ([`WatchedThread`]): none
/// watched (the default) but in a GPU process.
#[derive(Clone, Default)]
pub struct VizThreadsWatched {
    pub viz: WatchedThread,
    pub gpu_main: WatchedThread,
}

/// Asynchronous completions sent from `CrGpuMain` back to `VizCompositorThread`.
enum GpuToViz {
    /// `make_renderer()` succeeded and `CrGpuMain` is ready for commands.
    Ready,
    /// A [`VizToGpu::DrawFrame`] finished. Any copy requests from a
    /// skipped (`CopyFailure::NotDrawn`) draw are returned to wait for the next
    /// drawn frame.
    SwapAck {
        retry_copy_requests: Vec<CopyOutputRequestId>,
    },
    /// `DirectRenderer::create_shared_image` (or `create_decoded_image`)
    /// made none, so `VizCompositorThread` can reclaim the quota slot if
    /// still current, and tell the client why.
    SharedImageFailed {
        owner: ImageOwner,
        mailbox: Mailbox,
        id: SharedImageId,
        failure: SharedImageFailure,
    },
    /// The renderer moved to a new GPU device: every client is told, by
    /// its end, which `VizCompositorThread` holds.
    NewDevice,
    /// Whether tiles are drawn on the GPU has changed: every renderer process
    /// is told.
    GpuRaster(bool),
    /// This process's aren't any more, and what it sent lately isn't: it is
    /// told so, and draws them all again.
    GpuRasterFailed(ChildProcessId),
}

enum WakeEvent {
    Viz(VizMsg),
    Gpu(GpuToViz),
    /// There is news of what WebGL draws: some that were promised are drawn, or never will
    /// be, or others are presented.
    WebGlImages,
    VSync(VSyncTick),
    VSyncDisconnected,
    Timeout,
    Disconnected,
}

/// `by` after `instant`, an instant of now or just before: a second or a
/// frame later is well within the clock's range.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "an instant near now plus a second at most: within any clock's range"
)]
fn after(instant: Instant, by: Duration) -> Instant {
    instant + by
}

fn frame_time_ms(now: Instant, start: Instant) -> f64 {
    now.saturating_duration_since(start).as_secs_f64() * 1000.0
}

fn wait_for_event(
    viz_rx: &Receiver<VizMsg>,
    gpu_rx: &Receiver<GpuToViz>,
    images_rx: &Receiver<()>,
    vsync_rx: Option<&Receiver<VSyncTick>>,
    timeout: Option<Duration>,
) -> WakeEvent {
    let mut sel = Select::new();
    let viz_idx = sel.recv(viz_rx);
    let gpu_idx = sel.recv(gpu_rx);
    let images_idx = sel.recv(images_rx);
    let vsync_idx = vsync_rx.map(|r| sel.recv(r));

    let oper = match timeout {
        Some(wait) => match sel.select_timeout(wait) {
            Ok(oper) => oper,
            Err(SelectTimeoutError) => return WakeEvent::Timeout,
        },
        None => sel.select(),
    };
    let idx = oper.index();
    if idx == viz_idx {
        match oper.recv(viz_rx) {
            Ok(msg) => WakeEvent::Viz(msg),
            Err(_) => WakeEvent::Disconnected,
        }
    } else if idx == gpu_idx {
        match oper.recv(gpu_rx) {
            Ok(msg) => WakeEvent::Gpu(msg),
            Err(_) => WakeEvent::Disconnected,
        }
    } else if idx == images_idx {
        match oper.recv(images_rx) {
            Ok(()) => WakeEvent::WebGlImages,
            // This thread has the other end, too.
            Err(_) => WakeEvent::Disconnected,
        }
    } else if Some(idx) == vsync_idx {
        if let Some(rx) = vsync_rx {
            match oper.recv(rx) {
                Ok(tick) => WakeEvent::VSync(tick),
                Err(_) => WakeEvent::VSyncDisconnected,
            }
        } else {
            WakeEvent::Timeout
        }
    } else {
        WakeEvent::Timeout
    }
}

/// How often the channels are looked at in a wait that is to end on time
/// ([`wait_for_event_until`]), where a wait on them doesn't.
const LOOK_INTERVAL: Duration = Duration::from_millis(1);

/// As [`wait_for_event`], till `by`, and not much past it. A wait on
/// channels ends on Windows at a tick of the system's timer, up to 15.6 ms
/// late: by then the refresh a video's picture was for has gone. A sleep
/// there is on a finer timer (`std::thread::sleep`'s own), so the channels
/// are looked at between short ones. Chromium makes the system's timer finer
/// instead (`base::Time::ActivateHighResolutionTimer`), for all it runs.
fn wait_for_event_until(
    viz_rx: &Receiver<VizMsg>,
    gpu_rx: &Receiver<GpuToViz>,
    images_rx: &Receiver<()>,
    vsync_rx: Option<&Receiver<VSyncTick>>,
    by: Instant,
) -> WakeEvent {
    loop {
        let left = by.saturating_duration_since(Instant::now());
        let wait = if cfg!(windows) { Duration::ZERO } else { left };
        let event = wait_for_event(viz_rx, gpu_rx, images_rx, vsync_rx, Some(wait));
        if left.is_zero() || !matches!(event, WakeEvent::Timeout) {
            return event;
        }
        if cfg!(windows) {
            std::thread::sleep(left.min(LOOK_INTERVAL));
        }
    }
}

/// `msg` as Viz takes it, checked ([`SinkGrants::check`]): none if it is
/// dropped, what the browser is to hear of told it.
fn take(grants: &mut SinkGrants, msg: VizMsg, host: &FrameSinkManagerClient) -> Option<VizMsg> {
    match grants.check(msg) {
        Checked::Take(msg) => Some(msg),
        Checked::Drop => None,
        Checked::Refuse(told) => {
            host(told);
            None
        }
    }
}

/// Viz's queue is closed: the browser is gone.
struct Closed;

/// `videos` as a batch is drawn with them, which has the pictures `held` for it.
fn videos_to_lend(videos: &[LentVideo], held: HeldForRaster) -> Vec<VideoToLend> {
    let held = held.0.into_iter().chain(std::iter::repeat(None));
    let to_lend = |(video, held): (&LentVideo, Option<Arc<dyn Any + Send + Sync>>)| VideoToLend {
        image: video.image,
        conversion: video.conversion,
        picture: held.and_then(|held| held.downcast::<PictureToRead>().ok()),
    };
    videos.iter().zip(held).map(to_lend).collect()
}

/// What a [`GpuRasterMsg`] has done.
enum RasterTask {
    Draw(TileBatch),
    BeforeTiles(BeforeTiles),
    Read(CanvasRead),
    WebGl(PictureOfWebGl),
    ForWebGl(Mailbox),
    Present(PresentedPicture),
    DestroyPicture(Mailbox),
    DestroyPictures(Mailbox),
}

impl From<GpuRasterMsg> for RasterTask {
    fn from(msg: GpuRasterMsg) -> Self {
        Self::BeforeTiles(match msg {
            GpuRasterMsg::Begin => BeforeTiles::Begin,
            GpuRasterMsg::LetGoOfImages(images) => {
                BeforeTiles::LetGoOfImages(images.into_iter().collect())
            }
            GpuRasterMsg::Images(ImagePixels { parts, pixels }) => BeforeTiles::Images {
                parts: parts.into_iter().collect(),
                pixels: pixels.into(),
            },
            GpuRasterMsg::LetGo => BeforeTiles::LetGo,
            GpuRasterMsg::Draw(batch) => return Self::Draw(batch),
            GpuRasterMsg::Read(read) => return Self::Read(read),
            GpuRasterMsg::DestroyPicture(picture) => return Self::DestroyPicture(picture),
            GpuRasterMsg::WebGl(picture) => return Self::WebGl(picture),
            GpuRasterMsg::ForWebGl(picture) => return Self::ForWebGl(picture.mailbox),
            GpuRasterMsg::Present(picture) => return Self::Present(picture),
            GpuRasterMsg::DestroyPictures(before) => return Self::DestroyPictures(before),
        })
    }
}

/// The next message of Viz's queue it takes ([`take`]), without waiting:
/// none if there is none.
fn next_taken(
    rx: &Receiver<VizMsg>,
    grants: &mut SinkGrants,
    host: &FrameSinkManagerClient,
) -> Result<Option<VizMsg>, Closed> {
    loop {
        match rx.try_recv() {
            Ok(msg) => {
                if let Some(msg) = take(grants, msg, host) {
                    return Ok(Some(msg));
                }
            }
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(Closed),
        }
    }
}

/// How often the GPU is looked at, nothing else to be done, for whether it is
/// done with what is to be given back ([`DirectRenderer::still_reads`]):
/// longer than most displays' frames last, as each frame drawn looks too.
const READ_INTERVAL: Duration = Duration::from_millis(20);

/// The next command for `CrGpuMain`, once there is one, or none when there
/// are no more: waiting for it isn't a part of `task`. Meanwhile what the
/// GPU gets done with is given back, and what nothing uses any more is let go of.
fn next_command(
    renderer: &impl DirectRenderer,
    rx: &Receiver<VizToGpu>,
    task: &crate::gpu_watchdog::Task<'_>,
) -> Option<VizToGpu> {
    let never = crossbeam_channel::never();
    let compiling = renderer.compiling().unwrap_or(&never);
    loop {
        let reads = renderer.still_reads().then_some(READ_INTERVAL);
        let look = reads.into_iter().chain(renderer.let_go_of_unused()).min();
        let look = look.map_or_else(crossbeam_channel::never, crossbeam_channel::after);
        let next = task.idle(|| {
            crossbeam_channel::select! {
                recv(rx) -> command => Some(command.ok()),
                recv(compiling) -> _ => Some(Some(VizToGpu::Compiled)),
                recv(look) -> _ => None,
            }
        });
        if let Some(next) = next {
            return next;
        }
    }
}

/// Runs on the dedicated `CrGpuMain` thread, owning `renderer` and the live
/// GPU shared-image table exclusively. What it has for the browser goes to
/// `host`.
fn run_gpu_main<R: DirectRenderer>(
    mut renderer: R,
    rx: Receiver<VizToGpu>,
    tx: Sender<GpuToViz>,
    host: &FrameSinkManagerClient,
    task: &crate::gpu_watchdog::Task<'_>,
) {
    let mut gpu_images: HashMap<SharedImageId, SharedImageHandle> = HashMap::new();
    let mut images_created_since_flush = false;
    if let Some(info) = renderer.gpu_info() {
        host(VizHostMsg::GpuInfo(info));
    }

    // Each command is a task.
    while let Some(cmd) = next_command(&renderer, &rx, task) {
        match cmd {
            VizToGpu::CreateSharedImage {
                sink,
                mailbox,
                id,
                size,
                format,
                pixels,
                client,
            } => {
                let bytes = Pixels::from(&pixels).in_format(format);
                let created = renderer.create_shared_image(size, bytes);
                // The buffer is the client's again, whether or not an image
                // came of it: release before notifying the client so pooled
                // `Arc` buffers reach strong_count == 1 and IPC shared-memory
                // regions return cleanly.
                drop(pixels);
                match created {
                    Ok(handle) => {
                        gpu_images.insert(id, handle);
                        images_created_since_flush = true;
                    }
                    Err(failure) => {
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = tx.send(GpuToViz::SharedImageFailed {
                            owner: ImageOwner::Sink(sink),
                            mailbox,
                            id,
                            failure,
                        });
                    }
                }
                if let Some(client) = client {
                    client.send(CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                        mailbox,
                    ));
                }
            }
            // On the GPU already: there is nothing to flush.
            VizToGpu::CreateDecodedImage {
                sink,
                mailbox,
                id,
                process,
                picture,
                color_space,
            } => match renderer.create_decoded_image(process, picture, color_space) {
                Ok(handle) => {
                    gpu_images.insert(id, handle);
                }
                Err(failure) => {
                    let failed = GpuToViz::SharedImageFailed {
                        owner: ImageOwner::Sink(sink),
                        mailbox,
                        id,
                        failure,
                    };
                    if tx.send(failed).is_err() {
                        break;
                    }
                }
            },
            VizToGpu::DrawTiles {
                of,
                owner,
                tiles,
                images,
                lent,
                videos,
                words,
                commands,
            } => {
                let to_draw = |to_make: &TileToMake| TileToDraw {
                    size: to_make.tile.size,
                    over: to_make.tile.over,
                    was: to_make.was.and_then(|was| gpu_images.get(&was)),
                };
                let to_lend = |&(image, id): &(u64, Option<_>)| Lent {
                    image,
                    picture: id.and_then(|id| gpu_images.get(&id)),
                };
                let drawn = renderer.draw_tiles(Tiles {
                    of,
                    tiles: &tiles.iter().map(to_draw).collect::<Vec<_>>(),
                    images: &images,
                    lent: &lent.iter().map(to_lend).collect::<Vec<_>>(),
                    videos,
                    words,
                    commands,
                });
                let (made, why) = match drawn {
                    Ok(images) => (images, None),
                    Err(why) => (tiles.iter().map(|_| None).collect(), Some(why)),
                };
                let mut told = Vec::new();
                for (TileToMake { tile, id, .. }, image) in tiles.into_iter().zip(made) {
                    match (id, image) {
                        (None, _) => {}
                        (Some(id), Some(image)) => {
                            gpu_images.insert(id, image);
                        }
                        (Some(id), None) => told.push(GpuToViz::SharedImageFailed {
                            owner,
                            mailbox: tile.mailbox,
                            id,
                            // What the process is told of it comes with why,
                            // or came with why what it was isn't there.
                            failure: SharedImageFailure::NoGpu,
                        }),
                    }
                }
                match why {
                    None | Some(TilesNotDrawn::Dropped) => {}
                    Some(TilesNotDrawn::Invalid) => {
                        let bad = FrameSinkBadMessage::GpuRaster;
                        host(VizHostMsg::BadMessage(of.process, bad));
                    }
                    Some(TilesNotDrawn::Failed) => {
                        told.push(GpuToViz::GpuRasterFailed(of.process));
                    }
                }
                if told.into_iter().any(|told| tx.send(told).is_err()) {
                    break;
                }
            }
            VizToGpu::DrawWebGl {
                process,
                mailbox,
                id,
                picture,
                size,
            } => {
                let picture = picture.into_image();
                let image = picture.as_ref().and_then(|picture| picture.image());
                let image = image.map(|image| renderer.draw_webgl(process, image, size));
                // The context draws on it again.
                drop(picture);
                let mut told = Vec::new();
                match image.unwrap_or(Ok(None)) {
                    Ok(Some(image)) => {
                        gpu_images.insert(id, image);
                    }
                    made => {
                        told.push(GpuToViz::SharedImageFailed {
                            owner: ImageOwner::Canvases(process),
                            mailbox,
                            id,
                            failure: SharedImageFailure::NoGpu,
                        });
                        if made.is_err() {
                            told.push(GpuToViz::GpuRasterFailed(process));
                        }
                    }
                }
                if told.into_iter().any(|told| tx.send(told).is_err()) {
                    break;
                }
            }
            VizToGpu::Compiled => {
                let on = GpuToViz::GpuRaster(true);
                if renderer.compiled() && tx.send(on).is_err() {
                    break;
                }
            }
            VizToGpu::BeforeTiles(of, what) => {
                if !renderer.before_tiles(of, what)
                    && tx.send(GpuToViz::GpuRasterFailed(of.process)).is_err()
                {
                    break;
                }
            }
            VizToGpu::NoMoreTiles(process, why) => renderer.no_more_tiles(process, why),
            VizToGpu::ReadCanvas(id, reading) => {
                // One that isn't there wasn't drawn, and its process hears that there is
                // nothing to read.
                if let Some(picture) = gpu_images.get(&id) {
                    renderer.read_canvas(picture, reading);
                }
            }
            VizToGpu::GiveToWebGl(id, to, held) => {
                // One that isn't there wasn't drawn, and the context hears that it has none.
                if let Some(picture) = gpu_images.get(&id) {
                    to.give(Arc::clone(picture), held);
                }
            }
            VizToGpu::FlushSharedImages => {
                // Coalesce back-to-back flushes while more commands (e.g. more
                // `CreateSharedImage` uploads or a `DrawFrame`) are already
                // queued behind us, submitting once when the queue drains or
                // right before `DrawFrame`.
                if rx.is_empty() && std::mem::take(&mut images_created_since_flush) {
                    renderer.flush_shared_images();
                }
            }
            VizToGpu::ReleaseSharedImage(id) => {
                gpu_images.remove(&id);
            }
            VizToGpu::ReleasePromisedImage(image) => drop(image),
            VizToGpu::Resize(size, scale) => {
                renderer.resize(size, scale);
            }
            VizToGpu::SetBackgroundColor(color) => {
                renderer.set_background_color(color);
            }
            VizToGpu::LoseContext => {
                renderer.lose_context();
            }
            VizToGpu::DrawFrame {
                frame,
                copy_requests,
            } => {
                if std::mem::take(&mut images_created_since_flush) {
                    renderer.flush_shared_images();
                }
                let _span = trace_event::trace_event!("CrGpuMain::DrawFrame");
                let OwnedAggregatedFrame {
                    render_pass_list,
                    resources: owned_resources,
                    images: owned_leases,
                    videos: owned_videos,
                    background_color,
                    size_in_pixels,
                    embedded,
                } = frame;
                let resources: HashMap<ResourceId, &TransferableResource> = owned_resources
                    .iter()
                    .map(|(&res_id, res)| (res_id, res))
                    .collect();
                // A function, for what it gives to live as long as what it takes.
                fn made<'a>(
                    gpu_images: &'a HashMap<SharedImageId, SharedImageHandle>,
                    lease: &'a SharedImageHandle,
                ) -> Option<&'a SharedImageHandle> {
                    if let Some(promised) = lease.downcast_ref::<PromisedImageLease>() {
                        return promised.image();
                    }
                    let lease = lease.downcast_ref::<SharedImageLease>()?;
                    gpu_images.get(&lease.id)
                }
                let made = |lease| made(&gpu_images, lease);
                let images: HashMap<ResourceId, &SharedImageHandle> = owned_leases
                    .iter()
                    .filter_map(|(&res_id, lease)| Some((res_id, made(lease)?)))
                    .collect();
                let videos: HashMap<VideoStreamId, &SharedImageHandle> = owned_videos
                    .iter()
                    .filter_map(|(&stream, lease)| Some((stream, made(lease)?)))
                    .collect();
                let borrowed = AggregatedFrame {
                    render_pass_list,
                    resources,
                    images,
                    videos,
                    background_color,
                    size_in_pixels,
                    embedded,
                };
                let retry_copy_requests = if copy_requests.is_empty() {
                    renderer.draw_frame(&borrowed);
                    Vec::new()
                } else {
                    let copy = match renderer.draw_frame_and_copy(&borrowed) {
                        Ok(copy) => Ok(Some(copy)),
                        Err(CopyFailure::Unsupported) => Ok(None),
                        Err(CopyFailure::NotDrawn) => Err(()),
                    };
                    match copy {
                        Ok(copy) => {
                            for request in copy_requests {
                                host(VizHostMsg::CopyOutputResult(request, copy.clone()));
                            }
                            Vec::new()
                        }
                        // Nothing was drawn: they wait for a frame that is.
                        Err(()) => copy_requests,
                    }
                };
                // Drop borrowed frame before leases so resolved GPU handles
                // stay alive for the full duration of the draw call.
                drop(borrowed);
                drop(owned_leases);
                drop(owned_videos);
                if renderer.took_new_device() {
                    if let Some(info) = renderer.gpu_info() {
                        host(VizHostMsg::GpuInfo(info));
                    }
                    // Not on this one, till the shaders are compiled for it:
                    // heard before the clients draw what they lost again.
                    let off = GpuToViz::GpuRaster(false);
                    if tx.send(off).is_err() || tx.send(GpuToViz::NewDevice).is_err() {
                        break;
                    }
                }
                if let Some(error) = renderer.take_failure() {
                    host(VizHostMsg::GpuFailed(gpu_text(&error)));
                }
                if tx
                    .send(GpuToViz::SwapAck {
                        retry_copy_requests,
                    })
                    .is_err()
                {
                    break;
                }
            }
            VizToGpu::Hang => {
                // Chromium's `gl::Hang`, which `chrome://gpuhang` asks for.
                // Not spinning: the watchdog counts time, not what the
                // thread does with it.
                tracing::warn!("CrGpuMain hangs, as the browser asked");
                loop {
                    std::thread::park();
                }
            }
            VizToGpu::Shutdown => break,
        }
    }

    gpu_images.clear();
    renderer.shutdown();
    tracing::debug!("viz: CrGpuMain exiting");
}

/// Spawns `VizCompositorThread` paired with `CrGpuMain` using the default
/// 60 Hz software VSync source, drawing `init`'s root frame sink and
/// keeping clients to its limits. `make_renderer` runs on `CrGpuMain`, so
/// GPU device creation and every draw happen there without blocking
/// scheduling.
/// What Viz tells the browser goes to `host`; what it tells a client, to
/// the client's end, which comes with its sink.
pub fn spawn_viz_compositor_thread<R, F>(
    rx: Receiver<VizMsg>,
    init: VizInit,
    host: FrameSinkManagerClient,
    make_renderer: F,
) -> std::io::Result<JoinHandle<()>>
where
    R: DirectRenderer + 'static,
    F: FnOnce() -> Result<R, String> + Send + 'static,
{
    spawn_viz_compositor_thread_with_vsync(
        rx,
        init,
        host,
        Box::new(SoftwareVSyncSource::default_60hz()),
        make_renderer,
    )
}

/// Like [`spawn_viz_compositor_thread`], driven by `vsync` (native
/// platform display VSync or software/test VSync source).
pub fn spawn_viz_compositor_thread_with_vsync<R, F>(
    rx: Receiver<VizMsg>,
    init: VizInit,
    host: FrameSinkManagerClient,
    vsync: Box<dyn VSyncSource>,
    make_renderer: F,
) -> std::io::Result<JoinHandle<()>>
where
    R: DirectRenderer + 'static,
    F: FnOnce() -> Result<R, String> + Send + 'static,
{
    spawn_viz_compositor_thread_watched(
        rx,
        init,
        host,
        vsync,
        VizThreadsWatched::default(),
        Arc::default(),
        make_renderer,
    )
}

/// Like [`spawn_viz_compositor_thread_with_vsync`], each of Viz's threads
/// in and out of its tasks as `watched` says (the GPU process's, which its
/// watchdog watches). `CrGpuMain` is in one from its start (making its
/// device) to its end but while it waits for a command, as Chromium's GPU
/// main thread is from the watchdog's start to `OnInitComplete`, and
/// `VizCompositorThread` but while it waits for what to do next.
///
/// Another thread of the process draws the `webgl_images` for the clients.
pub fn spawn_viz_compositor_thread_watched<R, F>(
    rx: Receiver<VizMsg>,
    init: VizInit,
    host: FrameSinkManagerClient,
    mut vsync: Box<dyn VSyncSource>,
    watched: VizThreadsWatched,
    webgl_images: Arc<WebGlImages>,
    make_renderer: F,
) -> std::io::Result<JoinHandle<()>>
where
    R: DirectRenderer + 'static,
    F: FnOnce() -> Result<R, String> + Send + 'static,
{
    std::thread::Builder::new()
        .name("VizCompositorThread".into())
        .spawn(move || {
            let _part = memory::part(Part::Viz);
            let VizThreadsWatched {
                viz: viz_watched,
                gpu_main,
            } = watched;
            let task = viz_watched.task();
            // Hanging it only where a watchdog ends what hangs.
            let gpu_main_hangs = gpu_main.is_watched();
            let (to_gpu, gpu_rx) = unbounded::<VizToGpu>();
            let (gpu_tx, from_gpu) = unbounded::<GpuToViz>();
            let gpu_host = Arc::clone(&host);

            let gpu_thread = match std::thread::Builder::new()
                .name("CrGpuMain".into())
                .spawn(move || {
                    let _part = memory::part(Part::Viz);
                    let task = gpu_main.task();
                    let renderer = match make_renderer() {
                        Ok(r) => r,
                        Err(e) => {
                            tracing::error!("viz: failed to create renderer: {e}");
                            gpu_host(VizHostMsg::GpuFailed(gpu_text(&e)));
                            return;
                        }
                    };
                    if gpu_tx.send(GpuToViz::Ready).is_err() {
                        return;
                    }
                    run_gpu_main(renderer, gpu_rx, gpu_tx, &gpu_host, &task);
                }) {
                Ok(handle) => handle,
                Err(e) => {
                    tracing::error!("viz: failed to spawn CrGpuMain: {e}");
                    return;
                }
            };

            // `CrGpuMain` makes its device meanwhile, in a task of its own.
            if !matches!(task.idle(|| from_gpu.recv()), Ok(GpuToViz::Ready)) {
                drop(task.idle(|| gpu_thread.join()));
                return;
            }

            let let_go: LetGo = {
                let to_gpu = to_gpu.clone();
                Arc::new(move |image| {
                    // Once `CrGpuMain` is gone it goes here.
                    drop(to_gpu.send(VizToGpu::ReleasePromisedImage(image)));
                })
            };
            let mut core =
                DisplayCore::new(init.root_frame_sink, Arc::clone(&webgl_images), let_go);
            core.set_shared_image_limits(init.shared_image_limits);
            let hit_test_host = Arc::clone(&host);
            core.set_hit_test_observer(Arc::new(move |regions| {
                // The aggregation stops adding at the limit.
                if let Some(regions) = AggregatedHitTestRegions::new(regions) {
                    hit_test_host(VizHostMsg::AggregatedHitTestRegionListUpdated(regions));
                }
            }));
            let mut scheduler = DisplayScheduler::new();
            let mut begin_frames = BeginFrameSource::new();
            let mut next_shared_image_id: SequenceNumber<u64> = SequenceNumber::starting_at(1);
            let releases = to_gpu.clone();
            // Another image that `CrGpuMain` is to make, which it lets go once
            // the lease is dropped.
            let mut new_shared_image = move || {
                let id = SharedImageId(next_shared_image_id.get_next());
                let release_tx = releases.clone();
                let lease: SharedImageHandle = Arc::new(SharedImageLease {
                    id,
                    release_tx,
                    is_held_back: AtomicBool::new(false),
                });
                (id, lease)
            };
            // What renderer processes may send their sinks: this thread's
            // alone, as the messages it checks are.
            let mut grants = SinkGrants::default();

            // The clients' ends, for what Viz tells each besides its
            // `BeginFrame`s: this thread's alone (`CrGpuMain` gets a copy of
            // one with each shared image it makes), so no lock.
            let mut clients: HashMap<FrameSinkId, FrameSinkClient> = HashMap::new();
            // The renderer processes' whose tiles the GPU may draw, and whether
            // it does now.
            let mut gpu_raster = GpuRasterClients::new(&init.shared_image_limits);
            let mut canvas_commands = CanvasCommands::default();

            let start = Instant::now();
            // A VSync tick that fired while all interested clients were still
            // busy answering the previous BeginFrame (Chromium's MISSED catch-up).
            let mut missed_vsync: Option<VSyncTick> = None;
            // When the display refreshes, by its last tick.
            let now_ticks = TimeTicks::now();
            let mut refresh = Refresh::new(now_ticks, now_ticks, vsync.interval());

            let notify_activated = |core: &mut DisplayCore, told: Vec<VizHostMsg>| {
                if told.is_empty() {
                    return;
                }
                // Publish aggregated hit-test regions strictly BEFORE
                // telling `FrameTokenChanged`, even while `CrGpuMain` has a
                // swap in flight: both travel over the browser's FIFO event
                // channel, so input triggered by `FrameTokenChanged` /
                // `VisualStateReady` always sees the newly activated surface's
                // hit-test data.
                core.update_hit_test();
                for msg in told {
                    host(msg);
                }
            };

            // `process`'s tiles aren't drawn on the GPU any more, and those that were
            // are gone.
            let raster_failed = |process: ChildProcessId,
                                 core: &mut DisplayCore,
                                 gpu_raster: &mut GpuRasterClients,
                                 clients: &HashMap<FrameSinkId, FrameSinkClient>| {
                gpu_raster.fail(process);
                let tell = core.lose_images_of(process);
                let sinks = core.sinks_of(Some(process));
                if let Some(msg) = tell.tell(sinks.filter_map(|s| clients.get(&s))) {
                    host(msg);
                }
            };

            // `process`'s images weren't let in: the GPU is to be told to draw
            // nothing for it from now on.
            let images_refused = |process: ChildProcessId,
                                  why: ImagesRefused,
                                  core: &mut DisplayCore,
                                  gpu_raster: &mut GpuRasterClients,
                                  clients: &HashMap<FrameSinkId, FrameSinkClient>| {
                match why {
                    ImagesRefused::Invalid(_) => {
                        if core.tell_bad_message(process) {
                            let bad = FrameSinkBadMessage::GpuRaster;
                            host(VizHostMsg::BadMessage(process, bad));
                        }
                    }
                    ImagesRefused::NoMemory => raster_failed(process, core, gpu_raster, clients),
                }
                VizToGpu::NoMoreTiles(process, NoMoreTiles::Refused)
            };

            // `process` may have no image that it wanted drawn: what it is told.
            let not_drawn = |process: ChildProcessId,
                             not_made: NotMade,
                             core: &mut DisplayCore,
                             gpu_raster: &mut GpuRasterClients,
                             clients: &HashMap<FrameSinkId, FrameSinkClient>| {
                let tell = core.refuse(not_made);
                if tell == TellClient::ContextLost {
                    gpu_raster.no_memory(process, core.canvas_bytes_of(process));
                }
                let sinks = core.sinks_of(Some(process));
                if let Some(msg) = tell.tell(sinks.filter_map(|s| clients.get(&s))) {
                    host(msg);
                }
            };

            let handle_gpu_msg = |msg: GpuToViz,
                                  scheduler: &mut DisplayScheduler,
                                  core: &mut DisplayCore,
                                  gpu_raster: &mut GpuRasterClients,
                                  clients: &HashMap<FrameSinkId, FrameSinkClient>| match msg {
                GpuToViz::Ready => {}
                GpuToViz::SwapAck {
                    retry_copy_requests,
                } => {
                    scheduler.on_swap_ack();
                    core.requeue_copy_requests(retry_copy_requests);
                }
                GpuToViz::SharedImageFailed {
                    owner,
                    mailbox,
                    id,
                    failure,
                } => {
                    let tell = core.shared_image_failed(
                        owner,
                        mailbox,
                        |handle| {
                            handle
                                .downcast_ref::<SharedImageLease>()
                                .is_some_and(|lease| lease.id == id)
                        },
                        failure,
                    );
                    let process = core.process_of(owner);
                    if let (TellClient::ContextLost, Some(process)) = (tell, process) {
                        gpu_raster.no_memory(process, core.canvas_bytes_of(process));
                    }
                    let process = core.sinks_of(process);
                    if let Some(msg) = tell.tell(process.filter_map(|s| clients.get(&s))) {
                        host(msg);
                    }
                }
                GpuToViz::NewDevice => {
                    for client in clients.values() {
                        client.send(CompositorFrameSinkClientMsg::ContextLost);
                    }
                }
                GpuToViz::GpuRaster(draws) => gpu_raster.tell(draws),
                GpuToViz::GpuRasterFailed(process) => {
                    core.lose_raster_images(process);
                    raster_failed(process, core, gpu_raster, clients);
                }
            };

            let sync_vsync_active = |vsync: &mut dyn VSyncSource,
                                     scheduler: &DisplayScheduler,
                                     begin_frames: &BeginFrameSource,
                                     core: &DisplayCore| {
                let wants_vsync = scheduler.wants_vsync(
                    begin_frames.has_clients_needing_begin_frame(),
                    core.has_pending_surfaces(),
                    core.awaits_picture(),
                );
                vsync.set_active(wants_vsync);
            };

            'run: loop {
                sync_vsync_active(vsync.as_mut(), &scheduler, &begin_frames, &core);

                let now = Instant::now();
                let mut wait: Option<Duration> = None;
                let mut cap = |d: Duration| {
                    wait = Some(wait.map_or(d, |cur| cur.min(d)));
                };
                if vsync.external_receiver().is_none()
                    && let Some(tick_at) = vsync.next_tick_at()
                {
                    cap(tick_at.saturating_duration_since(now));
                }
                if let Some(unanswered) = begin_frames.next_unanswered(UNANSWERED) {
                    cap(unanswered.saturating_duration_since(now));
                }
                if let Some(by) = scheduler.draw_pictures_by() {
                    cap(by.saturating_duration_since(now));
                }

                let had_pending_surfaces = core.has_pending_surfaces();
                let mut external_tick: Option<VSyncTick> = None;
                let mut first_viz: Option<VizMsg> = None;

                // A video's picture waits for the clients' frames for part of
                // an interval at most, so this does no more than that often.
                let on_time = scheduler.draw_pictures_by().and(wait);
                let event = task.idle(|| match on_time {
                    Some(wait) => wait_for_event_until(
                        &rx,
                        &from_gpu,
                        &webgl_images.any_news,
                        vsync.external_receiver(),
                        after(now, wait),
                    ),
                    None => wait_for_event(
                        &rx,
                        &from_gpu,
                        &webgl_images.any_news,
                        vsync.external_receiver(),
                        wait,
                    ),
                });
                match event {
                    WakeEvent::Viz(msg) => first_viz = take(&mut grants, msg, &host),
                    WakeEvent::Gpu(msg) => {
                        handle_gpu_msg(msg, &mut scheduler, &mut core, &mut gpu_raster, &clients);
                    }
                    WakeEvent::WebGlImages => {
                        if canvas_commands.go_on(&to_gpu).is_err() {
                            break 'run;
                        }
                        let told = core.images_settled();
                        notify_activated(&mut core, told);
                    }
                    WakeEvent::VSync(tick) => external_tick = Some(tick),
                    WakeEvent::VSyncDisconnected => {
                        tracing::warn!(
                            "viz: external VSync source disconnected; falling back to software 60 Hz"
                        );
                        vsync = Box::new(SoftwareVSyncSource::new(DEFAULT_VSYNC_INTERVAL));
                    }
                    WakeEvent::Timeout => {}
                    WakeEvent::Disconnected => break 'run,
                }

                // Drain completed GPU acks first so `pending_swaps` opens up
                // before we decide whether to draw this batch.
                loop {
                    match from_gpu.try_recv() {
                        Ok(msg) => handle_gpu_msg(
                            msg,
                            &mut scheduler,
                            &mut core,
                            &mut gpu_raster,
                            &clients,
                        ),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => break 'run,
                    }
                }

                // Drain every queued VizMsg (collapsing bursts of frames or
                // resizes into one aggregation / draw).
                let mut shared_images_queued = false;
                let mut hit_test_dirty = false;
                let mut next = match first_viz {
                    Some(msg) => Some(msg),
                    None => next_taken(&rx, &mut grants, &host)
                        .unwrap_or(Some(VizMsg::Display(DisplayMsg::Shutdown))),
                };
                while let Some(msg) = next.take() {
                    // A client's message, as this thread takes it.
                    let _span = match &msg {
                        VizMsg::FrameSink(_, msg) => {
                            trace_event::trace_event!("Receive", message = %Named(msg))
                        }
                        _ => None,
                    };
                    if let VizMsg::FrameSink(sink, msg) = &msg {
                        begin_frames.did_receive(*sink, msg);
                    }
                    match msg {
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::SubmitCompositorFrame {
                                local_surface_id,
                                frame,
                            },
                        ) => {
                            let told = core.submit_compositor_frame(sink, local_surface_id, frame);
                            if !told.is_empty() {
                                hit_test_dirty = false;
                                notify_activated(&mut core, told);
                            }
                        }
                        VizMsg::FrameSink(_, CompositorFrameSinkMsg::SetNeedsBeginFrame(_))
                        | VizMsg::FrameSink(_, CompositorFrameSinkMsg::DidNotProduceFrame) => {}
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::CreateSharedImage {
                                mailbox,
                                size,
                                format,
                                pixels,
                            },
                        ) => {
                            match core.validate_shared_image(
                                sink,
                                mailbox,
                                size,
                                format,
                                pixels.len(),
                            ) {
                                Ok(charge) => {
                                let (id, lease) = new_shared_image();
                                let owner = ImageOwner::Sink(sink);
                                core.insert_shared_image(owner, mailbox, lease, charge);
                                if to_gpu
                                    .send(VizToGpu::CreateSharedImage {
                                        sink,
                                        mailbox,
                                        id,
                                        size,
                                        format,
                                        pixels: pixels.into(),
                                        client: clients.get(&sink).cloned(),
                                    })
                                    .is_err()
                                {
                                    break 'run;
                                }
                                shared_images_queued = true;
                                }
                                Err(not_made) => {
                                    drop(pixels);
                                    let tell = core.refuse(not_made);
                                    let client = clients.get(&sink);
                                    if let Some(client) = client {
                                        client.send(
                                            CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                                                mailbox,
                                            ),
                                        );
                                    }
                                    let process = core.sinks_in_process_of(sink);
                                    if let Some(msg) =
                                        tell.tell(process.filter_map(|s| clients.get(&s)))
                                    {
                                        host(msg);
                                    }
                                }
                            }
                        }
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::CreateDecodedImage {
                                mailbox,
                                picture,
                                color_space,
                            },
                        ) => match core.validate_decoded_image(sink, mailbox) {
                            Ok(charge) => {
                                let (id, lease) = new_shared_image();
                                let owner = ImageOwner::Sink(sink);
                                core.insert_shared_image(owner, mailbox, lease, charge);
                                let create = VizToGpu::CreateDecodedImage {
                                    sink,
                                    mailbox,
                                    id,
                                    process: charge.process(),
                                    picture,
                                    color_space,
                                };
                                if to_gpu.send(create).is_err() {
                                    break 'run;
                                }
                            }
                            Err(not_made) => {
                                let tell = core.refuse(not_made);
                                let process = core.sinks_in_process_of(sink);
                                if let Some(msg) =
                                    tell.tell(process.filter_map(|s| clients.get(&s)))
                                {
                                    host(msg);
                                }
                            }
                        },
                        VizMsg::GpuRasterClient(process, client) => {
                            let gone = client.is_none();
                            gpu_raster.set(process, client);
                            if gone {
                                core.lose_raster_images(process);
                                canvas_commands.process_gone(process);
                                core.destroy_canvases(process, None);
                                let gone = VizToGpu::NoMoreTiles(process, NoMoreTiles::Gone);
                                if to_gpu.send(gone).is_err() {
                                    break 'run;
                                }
                            }
                        }
                        VizMsg::GpuRasterFrom(
                            process,
                            ToGpuRaster { recorder, msg },
                            held,
                        ) => match msg.into() {
                            RasterTask::Draw(batch) => {
                                let of = RecorderId { process, recorder };
                                let TileBatch {
                                    sink,
                                    tiles,
                                    images,
                                    lent,
                                    videos,
                                    words,
                                    commands,
                                } = batch;
                                if let Err(why) = core.draw_raster_images(of, &images) {
                                    let refuse = images_refused(
                                        process,
                                        why,
                                        &mut core,
                                        &mut gpu_raster,
                                        &clients,
                                    );
                                    if to_gpu.send(refuse).is_err() {
                                        break 'run;
                                    }
                                }
                                let owner = sink
                                    .map_or(ImageOwner::Canvases(process), ImageOwner::Sink);
                                let mut its = Images::default();
                                let mut used = |core: &DisplayCore, image| {
                                    let image = core.shared_image(owner, image)?;
                                    let id = id_of(image)?;
                                    its.used.push(Arc::clone(image));
                                    Some(id)
                                };
                                let to_lend = |LentPicture { picture, image }| {
                                    (image, used(&core, picture))
                                };
                                let lent = lent.into_iter().map(to_lend).collect();
                                let mut to_make = Vec::with_capacity(tiles.len());
                                let mut drawn = Vec::with_capacity(tiles.len());
                                for tile in tiles {
                                    let BatchTile { mailbox, size, over } = tile;
                                    let was = match over {
                                        DrawnOver::Nothing => None,
                                        DrawnOver::Part(TilePart { of, .. })
                                        | DrawnOver::Picture(LentPicture { picture: of, .. }) => Some(of),
                                    };
                                    // Before it is one itself.
                                    let was = was.and_then(|was| used(&core, was));
                                    let id = match core
                                        .validate_drawn_image(owner, mailbox, size)
                                    {
                                        Ok(charge) => {
                                            let (id, lease) = new_shared_image();
                                            drawn.push(Arc::clone(&lease));
                                            core.insert_shared_image(owner, mailbox, lease, charge);
                                            Some(id)
                                        }
                                        Err(not_made) => {
                                            not_drawn(
                                                process,
                                                not_made,
                                                &mut core,
                                                &mut gpu_raster,
                                                &clients,
                                            );
                                            None
                                        }
                                    };
                                    to_make.push(TileToMake { tile, id, was });
                                }
                                let draw = VizToGpu::DrawTiles {
                                    of,
                                    owner,
                                    tiles: to_make,
                                    images: images.into_inner(),
                                    lent,
                                    videos: videos_to_lend(&videos, held),
                                    words,
                                    commands: commands.into_iter().map(Into::into).collect(),
                                };
                                its.drawn = drawn;
                                let sent = match recorder {
                                    RasterRecorder::Tiles => {
                                        to_gpu.send(draw).map_err(|_| Closed)
                                    }
                                    RasterRecorder::Canvases => {
                                        canvas_commands.send(process, draw, its, &to_gpu)
                                    }
                                };
                                if sent.is_err() {
                                    break 'run;
                                }
                            }
                            RasterTask::WebGl(PictureOfWebGl {
                                mailbox,
                                picture,
                                size,
                            }) => {
                                let owner = ImageOwner::Canvases(process);
                                let charge = core.validate_drawn_image(owner, mailbox, size);
                                // Whether it may have one or not, nobody asks for it again.
                                match (core.take_webgl_image(process, picture), charge) {
                                    (Some(picture), Ok(charge)) => {
                                        let (id, lease) = new_shared_image();
                                        let its = Images {
                                            drawn: vec![Arc::clone(&lease)],
                                            used: Vec::new(),
                                        };
                                        core.insert_shared_image(owner, mailbox, lease, charge);
                                        let draw = VizToGpu::DrawWebGl {
                                            process,
                                            mailbox,
                                            id,
                                            picture,
                                            size,
                                        };
                                        let sent =
                                            canvas_commands.send(process, draw, its, &to_gpu);
                                        if sent.is_err() {
                                            break 'run;
                                        }
                                    }
                                    (None, Ok(_)) => {}
                                    (_, Err(not_made)) => {
                                        not_drawn(
                                            process,
                                            not_made,
                                            &mut core,
                                            &mut gpu_raster,
                                            &clients,
                                        );
                                    }
                                }
                            }
                            // Not given, what gives it is dropped, and says that there is none.
                            RasterTask::ForWebGl(picture) => {
                                let give = core.canvas(process, picture).and_then(|(it, bytes)| {
                                    let to = held.0.into_iter().next()??;
                                    let to = to.downcast::<CanvasToGive>().ok()?;
                                    let counted = gpu_raster.for_webgl(process, bytes)?;
                                    let its = Images {
                                        drawn: Vec::new(),
                                        used: vec![Arc::clone(it)],
                                    };
                                    Some((VizToGpu::GiveToWebGl(id_of(it)?, to, counted), its))
                                });
                                if let Some((give, its)) = give
                                    && canvas_commands.send(process, give, its, &to_gpu).is_err()
                                {
                                    break 'run;
                                }
                            }
                            RasterTask::Read(read) => match gpu_raster.read(process, read) {
                                Ok(Some(reading)) => {
                                    let picture = core
                                        .shared_image(ImageOwner::Canvases(process), read.picture);
                                    let id = picture.and_then(id_of);
                                    if let Some(id) = id {
                                        let its = Images {
                                            drawn: Vec::new(),
                                            used: picture.cloned().into_iter().collect(),
                                        };
                                        let read = VizToGpu::ReadCanvas(id, reading);
                                        let sent =
                                            canvas_commands.send(process, read, its, &to_gpu);
                                        if sent.is_err() {
                                            break 'run;
                                        }
                                    }
                                }
                                Ok(None) => {}
                                Err(ReadsAnother) => {
                                    if core.tell_bad_message(process) {
                                        let bad = FrameSinkBadMessage::GpuRaster;
                                        host(VizHostMsg::BadMessage(process, bad));
                                    }
                                }
                            },
                            // Seen once it is drawn, if that waits here yet.
                            RasterTask::Present(picture) => {
                                core.present_canvas(process, picture);
                            }
                            RasterTask::DestroyPicture(picture) => {
                                core.destroy_shared_image(ImageOwner::Canvases(process), picture);
                            }
                            RasterTask::DestroyPictures(before) => {
                                core.destroy_canvases(process, Some(before));
                            }
                            RasterTask::BeforeTiles(what) => {
                                let of = RecorderId { process, recorder };
                                let now = |command| to_gpu.send(command).map_err(|_| Closed);
                                let sent = match (core.before_tiles(of, &what), recorder) {
                                    (Ok(false), _) => Ok(()),
                                    (Ok(true), RasterRecorder::Tiles) => {
                                        now(VizToGpu::BeforeTiles(of, what))
                                    }
                                    (Ok(true), RasterRecorder::Canvases) => canvas_commands.send(
                                        process,
                                        VizToGpu::BeforeTiles(of, what),
                                        Images::default(),
                                        &to_gpu,
                                    ),
                                    // What waits builds on nothing then, as what comes after.
                                    (Err(why), _) => now(images_refused(
                                        process,
                                        why,
                                        &mut core,
                                        &mut gpu_raster,
                                        &clients,
                                    )),
                                };
                                if sent.is_err() {
                                    break 'run;
                                }
                            }
                        },
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::CreateWebGlImage { mailbox, picture },
                        ) => {
                            let tell =
                                core.create_webgl_image(sink, mailbox, picture);
                            let process = core.sinks_in_process_of(sink);
                            if let Some(msg) = tell.tell(process.filter_map(|s| clients.get(&s))) {
                                host(msg);
                            }
                        }
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::DestroySharedImage { mailbox },
                        ) => {
                            core.destroy_shared_image(ImageOwner::Sink(sink), mailbox);
                        }
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::SetVideoFrames { stream, frames },
                        ) => {
                            let seen = refresh.after(TimeTicks::now());
                            let tell = core.set_video_frames(sink, stream, &frames, seen);
                            let process = core.sinks_in_process_of(sink);
                            if let Some(msg) =
                                tell.tell(process.filter_map(|s| clients.get(&s)))
                            {
                                host(msg);
                            }
                        }
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::RemoveVideo { stream },
                        ) => core.remove_video(sink, stream),
                        VizMsg::Display(DisplayMsg::Resize(size, scale)) => {
                            core.set_output_size(size);
                            if to_gpu.send(VizToGpu::Resize(size, scale)).is_err() {
                                break 'run;
                            }
                        }
                        VizMsg::Display(DisplayMsg::SetBackgroundColor(color)) => {
                            if to_gpu.send(VizToGpu::SetBackgroundColor(color)).is_err() {
                                break 'run;
                            }
                        }
                        VizMsg::Display(DisplayMsg::ForceRedraw) => core.set_needs_draw(),
                        VizMsg::Display(DisplayMsg::LoseContext) => {
                            core.set_needs_draw();
                            if to_gpu.send(VizToGpu::LoseContext).is_err() {
                                break 'run;
                            }
                        }
                        VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request)) => {
                            core.request_copy_of_output(request);
                        }
                        VizMsg::Display(DisplayMsg::Hang) if gpu_main_hangs => {
                            if to_gpu.send(VizToGpu::Hang).is_err() {
                                break 'run;
                            }
                        }
                        VizMsg::Display(DisplayMsg::Hang) => {
                            tracing::warn!("viz: no watchdog to end CrGpuMain hung: it doesn't hang");
                        }
                        VizMsg::Display(DisplayMsg::Shutdown) => break 'run,
                        // Checked as they were taken: a renderer process's
                        // message is taken as its sink's, a grant or an ack
                        // kept. WebGL isn't drawn here: what asked for it has
                        // the answer already.
                        VizMsg::FrameSinkFrom(..)
                        | VizMsg::RetiredAckFrom(..)
                        | VizMsg::Grant(..)
                        | VizMsg::AnswersWebGl(..) => {}
                        VizMsg::RegisterFrameSinkId(sink, process, client) => {
                            core.add_frame_sink(sink, process);
                            clients.insert(sink, client.clone());
                            begin_frames.add_client(
                                sink,
                                Box::new(move |args| {
                                    client.send(CompositorFrameSinkClientMsg::OnBeginFrame(args));
                                }),
                            );
                        }
                        VizMsg::InvalidateFrameSinkId(sink) => {
                            begin_frames.remove_client(sink);
                            clients.remove(&sink);
                            let told = core.remove_frame_sink(sink);
                            if told.is_empty() {
                                hit_test_dirty = true;
                            } else {
                                hit_test_dirty = false;
                                notify_activated(&mut core, told);
                            }
                        }
                        VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                            core.register_frame_sink_hierarchy(parent, child);
                            hit_test_dirty = true;
                        }
                        VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                            let told = core.unregister_frame_sink_hierarchy(parent, child);
                            if told.is_empty() {
                                hit_test_dirty = true;
                            } else {
                                hit_test_dirty = false;
                                notify_activated(&mut core, told);
                            }
                        }
                    }
                    next = match next_taken(&rx, &mut grants, &host) {
                        Ok(next) => next,
                        Err(Closed) => break 'run,
                    };
                }
                if hit_test_dirty {
                    core.update_hit_test();
                }
                if shared_images_queued && to_gpu.send(VizToGpu::FlushSharedImages).is_err() {
                    break 'run;
                }

                // Drain any GPU acks that arrived while processing VizMsgs.
                loop {
                    match from_gpu.try_recv() {
                        Ok(msg) => handle_gpu_msg(
                            msg,
                            &mut scheduler,
                            &mut core,
                            &mut gpu_raster,
                            &clients,
                        ),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => break 'run,
                    }
                }

                // Coalesce any extra external VSync ticks, keeping only the
                // latest pulse so stalled loops never fire catch-up bursts.
                let mut vsync_disconnected = false;
                if let Some(vsync_rx) = vsync.external_receiver() {
                    loop {
                        match vsync_rx.try_recv() {
                            Ok(tick) => external_tick = Some(tick),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                vsync_disconnected = true;
                                break;
                            }
                        }
                    }
                }
                if vsync_disconnected {
                    tracing::warn!(
                        "viz: external VSync source disconnected; falling back to software 60 Hz"
                    );
                    vsync = Box::new(SoftwareVSyncSource::new(DEFAULT_VSYNC_INTERVAL));
                }

                begin_frames.set_awaiting_images(|sink| core.awaits_images(sink));

                // Sync VSync active state immediately after draining messages
                // so a fresh `SetNeedsBeginFrame(true)` wakes software VSync
                // without waiting another loop iteration.
                sync_vsync_active(vsync.as_mut(), &scheduler, &begin_frames, &core);

                let now = Instant::now();
                let due_tick = external_tick.or_else(|| vsync.poll_tick(now));
                if let Some(tick) = due_tick {
                    let now_ticks = TimeTicks::now();
                    refresh = Refresh::of(tick, Instant::now(), now_ticks);
                    let seen = refresh.after(now_ticks);
                    if had_pending_surfaces && core.has_pending_surfaces() {
                        let told = core.tick_deadlines();
                        notify_activated(&mut core, told);
                    }
                    let allow_begin_frame = scheduler
                        .should_issue_begin_frame(core.is_behind(), core.has_pending_surfaces());
                    let mut asked = 0;
                    if allow_begin_frame && begin_frames.wants_begin_frame() {
                        asked = begin_frames.issue_seen_at(
                            frame_time_ms(now, start),
                            tick.interval_ms(),
                            seen,
                        );
                        missed_vsync = None;
                    } else if begin_frames.has_clients_needing_begin_frame() {
                        missed_vsync = Some(tick);
                    }
                    let changed = core.pick_pictures(seen);
                    scheduler.pictures_changed(tick, changed, asked > 0);
                } else if scheduler
                    .should_issue_begin_frame(core.is_behind(), core.has_pending_surfaces())
                    && begin_frames.wants_begin_frame()
                    && let Some(missed) = missed_vsync.take()
                    && now < after(missed.timestamp, missed.interval)
                {
                    begin_frames.issue_seen_at(
                        frame_time_ms(now, start),
                        missed.interval_ms(),
                        refresh.after(TimeTicks::now()),
                    );
                }
                if !begin_frames.has_clients_needing_begin_frame() {
                    missed_vsync = None;
                }

                let drawing = begin_frames.is_last_pending();
                let draw = scheduler.should_draw(core.needs_draw())
                    || scheduler.should_draw_pictures(Instant::now(), drawing);
                let seen = refresh.after(TimeTicks::now());
                if draw {
                    scheduler.did_draw_pictures();
                }
                if draw && let Some(frame) = core.aggregate_owned(seen) {
                    let copy_requests = core.take_copy_requests();
                    let videos_shown = core.finish_draw(frame.embedded.clone(), seen);
                    scheduler.on_swap_submitted();
                    if to_gpu
                        .send(VizToGpu::DrawFrame {
                            frame,
                            copy_requests,
                        })
                        .is_err()
                    {
                        break 'run;
                    }
                    for (sink, shown) in videos_shown {
                        if let Some(client) = clients.get(&sink) {
                            client.send(CompositorFrameSinkClientMsg::VideoFramesShown(shown));
                        }
                    }
                }

                for (sink, waited) in begin_frames.take_unanswered(now, UNANSWERED) {
                    tracing::warn!(
                        ?sink,
                        ?waited,
                        "viz: a sink hasn't answered its BeginFrame; it gets no other until it does"
                    );
                }
            }

            // Stop hardware VSync first, then wait for `CrGpuMain` to finish
            // queued GPU work and run `renderer.shutdown()` before this thread
            // returns (so the OS window outlives its presenter).
            vsync.set_active(false);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_gpu.send(VizToGpu::Shutdown);
            drop(to_gpu);
            drop(task.idle(|| gpu_thread.join()));
            drop(core);
            tracing::debug!("viz: thread exiting");
        })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use crossbeam_channel::{bounded, unbounded};
    use gfx::{Color, RectF, Size};
    use protocol::viz::{
        BeginFrameArgs, ChildProcessId, CompositorFrame, CompositorFrameMetadata,
        CompositorRenderPass, CopyOutputRequestId, CopyOutputResult, LocalSurfaceId, Mailbox,
        RenderPassId, SharedQuadState,
    };
    use viz_platform::advance_interval;

    use super::*;
    use crate::AggregatedFrame;
    use crate::gpu_watchdog::GpuWatchdog;

    mod tiles;

    /// Longer than anything here takes on a machine as busy as it gets.
    const BUSY: Duration = Duration::from_secs(30);

    /// A client's end that hears nothing.
    fn deaf() -> FrameSinkClient {
        FrameSinkClient::new(|_| {})
    }

    /// A client's end that hears its `BeginFrame`s alone.
    fn begin_frames_to(on: impl Fn(BeginFrameArgs) + Send + Sync + 'static) -> FrameSinkClient {
        FrameSinkClient::new(move |msg| {
            if let CompositorFrameSinkClientMsg::OnBeginFrame(args) = msg {
                on(args);
            }
        })
    }

    /// The browser's way, hearing nothing.
    fn no_host() -> FrameSinkManagerClient {
        Arc::new(|_| {})
    }

    /// What a copy request with that number is answered with.
    type Copies = crossbeam_channel::Receiver<(CopyOutputRequestId, Option<CopyOutputResult>)>;

    /// The browser's way, hearing the answers to copy requests alone.
    fn copies() -> (FrameSinkManagerClient, Copies) {
        let (tx, rx) = unbounded();
        let host: FrameSinkManagerClient = Arc::new(move |msg| {
            if let VizHostMsg::CopyOutputResult(request, copy) = msg {
                tx.send((request, copy)).unwrap();
            }
        });
        (host, rx)
    }

    /// Asks for a copy numbered `request`, and waits for its answer, which
    /// is to come once.
    fn copy(tx: &Sender<VizMsg>, copies: &Copies, request: u64) -> Option<CopyOutputResult> {
        tx.send(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(
            CopyOutputRequestId(request),
        )))
        .unwrap();
        let (answered, copy) = copies
            .recv_timeout(Duration::from_secs(10))
            .expect("the copy comes");
        assert_eq!(answered, CopyOutputRequestId(request));
        copy
    }

    /// The browser's way, taking what Viz tells it of each sink to what a
    /// test is listening with for that sink, as the browser's UI thread
    /// takes it to whose the sink is, and of each process to what is
    /// listening for that process; hit-test regions to `on_hit_test`.
    #[derive(Clone, Default)]
    struct Hearing {
        sinks: Arc<Mutex<HashMap<FrameSinkId, FrameSinkManagerClient>>>,
        processes: Arc<Mutex<HashMap<ChildProcessId, FrameSinkManagerClient>>>,
        hit_test: Arc<Mutex<Option<FrameSinkManagerClient>>>,
        /// What Viz tells the browser of no sink but hit tests: copies, its
        /// GPU.
        others: Arc<Mutex<Option<FrameSinkManagerClient>>>,
    }

    impl Hearing {
        fn host(&self) -> FrameSinkManagerClient {
            let hearing = self.clone();
            Arc::new(move |msg| {
                let listener = match &msg {
                    VizHostMsg::FirstSurfaceActivation(sink)
                    | VizHostMsg::FrameTokenChanged(sink, _, _) => {
                        hearing.sinks.lock().unwrap().get(sink).cloned()
                    }
                    VizHostMsg::BadMessage(process, _) => {
                        hearing.processes.lock().unwrap().get(process).cloned()
                    }
                    VizHostMsg::AggregatedHitTestRegionListUpdated(_) => {
                        hearing.hit_test.lock().unwrap().clone()
                    }
                    VizHostMsg::CopyOutputResult(_, _)
                    | VizHostMsg::GpuFailed(_)
                    | VizHostMsg::GpuInfo(_)
                    | VizHostMsg::CaLayerParams(_)
                    | VizHostMsg::NeedsVSync(_)
                    | VizHostMsg::DecodesVideos(_)
                    | VizHostMsg::OpensWebGl(_)
                    | VizHostMsg::AsksForWebGl { .. }
                    | VizHostMsg::WebGlBroke(_)
                    | VizHostMsg::WebGlGone(_) => hearing.others.lock().unwrap().clone(),
                };
                if let Some(listener) = listener {
                    listener(msg);
                }
            })
        }

        /// Listens for what Viz tells the browser of `sink`.
        fn on(&self, sink: FrameSinkId, listener: impl Fn(VizHostMsg) + Send + Sync + 'static) {
            self.sinks.lock().unwrap().insert(sink, Arc::new(listener));
        }

        /// Listens for what Viz tells the browser of `process`.
        fn on_process(
            &self,
            process: ChildProcessId,
            listener: impl Fn(VizHostMsg) + Send + Sync + 'static,
        ) {
            self.processes
                .lock()
                .unwrap()
                .insert(process, Arc::new(listener));
        }

        /// Listens for `sink`'s frame tokens alone.
        fn on_frame_token(
            &self,
            sink: FrameSinkId,
            listener: impl Fn(u64, LocalSurfaceId) + Send + Sync + 'static,
        ) {
            self.on(sink, move |msg| {
                if let VizHostMsg::FrameTokenChanged(_, token, local_surface_id) = msg {
                    listener(token, local_surface_id);
                }
            });
        }

        fn on_hit_test(&self, listener: impl Fn(VizHostMsg) + Send + Sync + 'static) {
            *self.hit_test.lock().unwrap() = Some(Arc::new(listener));
        }

        /// Listens for the answers to copy requests.
        fn copies(&self) -> Copies {
            let (host, copies) = copies();
            *self.others.lock().unwrap() = Some(host);
            copies
        }
    }

    /// Counts the times its device is lost.
    struct Renderer(Arc<AtomicU32>);

    impl DirectRenderer for Renderer {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn lose_context(&mut self) {
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Reads back a 1×1 output of the frame's background colour: what the
    /// thread does with copies, not how a frame is drawn.
    struct Copying;

    impl DirectRenderer for Copying {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn draw_frame_and_copy(
            &mut self,
            frame: &AggregatedFrame<'_>,
        ) -> Result<CopyOutputResult, crate::CopyFailure> {
            Ok(CopyOutputResult::new(
                Size::new(1, 1),
                frame.background_color.premultiplied().to_vec(),
            )
            .unwrap())
        }
    }

    /// Counts the times it is shut down.
    struct ShutDown(Arc<AtomicU32>);

    impl DirectRenderer for ShutDown {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn shutdown(&mut self) {
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Stuck as it shuts down, till the other end of its channel goes.
    struct StuckShuttingDown(Receiver<()>);

    impl DirectRenderer for StuckShuttingDown {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn shutdown(&mut self) {
            // Nothing is sent: the end goes.
            self.0.recv().unwrap_err();
        }
    }

    /// What it was resized to: the output's size and the window's scale.
    struct Resized(Sender<(Size, f32)>);

    impl DirectRenderer for Resized {
        fn resize(&mut self, size: Size, scale: f32) {
            self.0.send((size, scale)).unwrap();
        }
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
    }

    /// Counts the shared images it makes.
    struct Making(Arc<AtomicU32>);

    impl DirectRenderer for Making {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn create_shared_image(
            &mut self,
            _: Size,
            _: crate::display::Pixels<'_>,
        ) -> Result<crate::display::SharedImageHandle, SharedImageFailure> {
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Arc::new(()))
        }
    }

    /// Deterministic push-driven fake VSync source for dual-thread tests.
    struct FakeVSync {
        rx: Receiver<VSyncTick>,
        interval: Duration,
        active: Arc<AtomicBool>,
        transitions: Arc<Mutex<Vec<bool>>>,
    }

    impl FakeVSync {
        fn new(interval: Duration) -> (Self, Sender<VSyncTick>, Arc<Mutex<Vec<bool>>>) {
            let (tx, rx) = unbounded();
            let active = Arc::new(AtomicBool::new(false));
            let transitions = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    rx,
                    interval,
                    active,
                    transitions: Arc::clone(&transitions),
                },
                tx,
                transitions,
            )
        }
    }

    impl VSyncSource for FakeVSync {
        fn set_active(&mut self, active: bool) {
            let prev = self.active.swap(active, Ordering::SeqCst);
            if prev != active {
                self.transitions.lock().unwrap().push(active);
            }
        }

        fn is_active(&self) -> bool {
            self.active.load(Ordering::SeqCst)
        }

        fn interval(&self) -> Duration {
            self.interval
        }

        fn external_receiver(&self) -> Option<&Receiver<VSyncTick>> {
            Some(&self.rx)
        }
    }

    fn solid_frame(frame_token: u64, color: Color) -> CompositorFrame {
        let rect = RectF::new(0.0, 0.0, 1.0, 1.0);
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token,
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
                quad_list: Vec::new(),
            }],
            hit_test: None,
        }
    }

    /// The thread's display keeps the shared image limits it is started
    /// with: the client's second image isn't made.
    #[test]
    fn the_thread_keeps_the_shared_image_limits_it_is_given() {
        let made = Arc::new(AtomicU32::new(0));
        let (tx, rx) = unbounded();
        let renderer = Making(made.clone());
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let limits = protocol::viz::SharedImageLimits {
            images_per_client: 1,
            ..Default::default()
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: limits,
            },
            no_host(),
            move || Ok(renderer),
        )
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            deaf(),
        ))
        .unwrap();
        for mailbox in [1, 2] {
            tx.send(VizMsg::FrameSink(
                root,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox: Mailbox(mailbox),
                    size: Size::new(1, 1),
                    format: protocol::viz::SharedImageFormat::Rgba8Premul,
                    pixels: protocol::RegionBuffer::from(bytes::Bytes::from_static(&[0; 4])),
                },
            ))
            .unwrap();
        }
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert_eq!(made.load(Ordering::Relaxed), 1);
    }

    /// What a renderer process sends its sinks is checked as the thread
    /// takes it, whether it woke the thread or was waiting behind what did:
    /// for a sink the browser let the process have, it is the sink's; for
    /// another, the browser hears of the process's bad message, and nothing
    /// more of the process is taken.
    #[test]
    fn the_thread_takes_a_renderer_process_s_messages_as_it_was_let() {
        let process = ChildProcessId(3);
        let tab = FrameSinkId {
            client_id: 4,
            sink_id: 1,
        };
        let other = FrameSinkId {
            client_id: 5,
            sink_id: 1,
        };
        let image = |mailbox| CompositorFrameSinkMsg::CreateSharedImage {
            mailbox: Mailbox(mailbox),
            size: Size::new(1, 1),
            format: protocol::viz::SharedImageFormat::Rgba8Premul,
            pixels: protocol::RegionBuffer::from(bytes::Bytes::from_static(&[0; 4])),
        };
        // The first message wakes the thread; the others are behind it.
        let run = |queued: Vec<VizMsg>| {
            let made = Arc::new(AtomicU32::new(0));
            let (tx, rx) = unbounded();
            for msg in queued {
                tx.send(msg).unwrap();
            }
            tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
            let hearing = Hearing::default();
            let (told_tx, told) = unbounded();
            hearing.on_process(process, move |msg| told_tx.send(msg).unwrap());
            let renderer = Making(made.clone());
            let thread = spawn_viz_compositor_thread(
                rx,
                VizInit {
                    root_frame_sink: tab,
                    shared_image_limits: Default::default(),
                },
                hearing.host(),
                move || Ok(renderer),
            )
            .unwrap();
            thread.join().unwrap();
            (
                made.load(Ordering::Relaxed),
                told.try_iter().collect::<Vec<_>>(),
            )
        };
        let unknown = VizHostMsg::BadMessage(
            process,
            protocol::viz::FrameSinkBadMessage::UnknownFrameSink,
        );
        assert_eq!(
            run(vec![
                VizMsg::RegisterFrameSinkId(tab, process, deaf()),
                VizMsg::Grant(process, protocol::viz::SinkGrant::Own(tab)),
                VizMsg::FrameSinkFrom(process, tab, image(1)),
                VizMsg::FrameSinkFrom(process, other, image(2)),
                VizMsg::FrameSinkFrom(process, tab, image(3)),
            ]),
            (1, vec![unknown.clone()])
        );
        assert_eq!(
            run(vec![VizMsg::FrameSinkFrom(
                process,
                tab,
                CompositorFrameSinkMsg::SetNeedsBeginFrame(true)
            )]),
            (0, vec![unknown]),
            "woken by it"
        );
    }

    /// Makes shared images as [`Making`] does, but the GPU has no memory
    /// for the first.
    struct FirstOutOfMemory {
        made: Arc<AtomicU32>,
        failed: bool,
    }

    impl DirectRenderer for FirstOutOfMemory {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn create_shared_image(
            &mut self,
            _: Size,
            _: crate::display::Pixels<'_>,
        ) -> Result<crate::display::SharedImageHandle, SharedImageFailure> {
            if !std::mem::replace(&mut self.failed, true) {
                return Err(SharedImageFailure::OutOfMemory);
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.made.fetch_add(1, Ordering::Relaxed);
            Ok(Arc::new(()))
        }
    }

    /// What a client is told by its end.
    fn telling(told: &crossbeam_channel::Sender<&'static str>) -> FrameSinkClient {
        let lost = told.clone();
        FrameSinkClient::new(move |msg| {
            if msg == CompositorFrameSinkClientMsg::ContextLost {
                lost.send("context lost").unwrap();
            }
        })
    }

    fn create(tx: &Sender<VizMsg>, sink: FrameSinkId, mailbox: u64) {
        tx.send(VizMsg::FrameSink(
            sink,
            CompositorFrameSinkMsg::CreateSharedImage {
                mailbox: Mailbox(mailbox),
                size: Size::new(1, 1),
                format: protocol::viz::SharedImageFormat::Rgba8Premul,
                pixels: protocol::RegionBuffer::from(bytes::Bytes::from_static(&[0; 4])),
            },
        ))
        .unwrap();
    }

    /// A client whose process asks past its limit is told it sent a bad
    /// message, and one with every client's at theirs that its context is
    /// lost; so is one the GPU has no memory for, whose room is given back.
    /// A context lost is its process's: each of its sinks hears it (its
    /// other local roots' images are counted with it), another process's
    /// don't.
    #[test]
    fn the_thread_tells_a_client_of_an_image_not_made() {
        const TAB: FrameSinkId = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        const SUBFRAME: FrameSinkId = FrameSinkId {
            client_id: 1,
            sink_id: 2,
        };
        const OTHER: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let made = Arc::new(AtomicU32::new(0));
        let (tx, rx) = unbounded();
        let renderer = FirstOutOfMemory {
            made: made.clone(),
            failed: false,
        };
        let limits = protocol::viz::SharedImageLimits {
            bytes_per_client: 100,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 1,
            raster_image_bytes_per_client: 0,
            bytes: 4,
        };
        let hearing = Hearing::default();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: limits,
            },
            hearing.host(),
            move || Ok(renderer),
        )
        .unwrap();
        let (to_tab, tab_told) = unbounded();
        let (to_subframe, subframe_told) = unbounded();
        let (to_other, other_told) = unbounded();
        // What the browser is told of each process.
        let mut processes_told = Vec::new();
        for process in [ChildProcessId(1), ChildProcessId(2)] {
            let (to_process, told) = unbounded();
            hearing.on_process(process, move |msg| to_process.send(msg).unwrap());
            processes_told.push(told);
        }
        tx.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            deaf(),
        ))
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            TAB,
            ChildProcessId(1),
            telling(&to_tab),
        ))
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            SUBFRAME,
            ChildProcessId(1),
            telling(&to_subframe),
        ))
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            OTHER,
            ChildProcessId(2),
            telling(&to_other),
        ))
        .unwrap();
        // None on the GPU: its room is the next's.
        create(&tx, TAB, 1);
        assert_eq!(
            tab_told.recv_timeout(Duration::from_secs(60)).unwrap(),
            "context lost"
        );
        create(&tx, TAB, 2);
        // Past the process's one, and every client's 4 bytes.
        create(&tx, TAB, 3);
        create(&tx, OTHER, 1);
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert_eq!(made.load(Ordering::Relaxed), 1);
        assert_eq!(tab_told.try_iter().count(), 0);
        assert_eq!(
            processes_told[0].try_iter().collect::<Vec<_>>(),
            [VizHostMsg::BadMessage(
                ChildProcessId(1),
                protocol::viz::FrameSinkBadMessage::SharedImagesPastLimit
            )]
        );
        assert_eq!(
            subframe_told.try_iter().collect::<Vec<_>>(),
            ["context lost"]
        );
        assert_eq!(other_told.try_iter().collect::<Vec<_>>(), ["context lost"]);
        assert_eq!(processes_told[1].try_iter().count(), 0);
    }

    /// Takes a new device at the draw after it loses one, whose number is
    /// its GPU's name; or, `failing`, can't draw with it.
    #[derive(Default)]
    struct NewDevice {
        lost: bool,
        new: bool,
        device: u32,
        failing: bool,
        failure: Option<String>,
    }

    impl DirectRenderer for NewDevice {
        fn resize(&mut self, _: Size, _: f32) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
            if std::mem::take(&mut self.lost) {
                if self.failing {
                    self.failure.get_or_insert_with(|| "no device".into());
                } else {
                    self.new = true;
                    self.device += 1;
                }
            }
        }
        fn lose_context(&mut self) {
            self.lost = true;
        }
        fn took_new_device(&mut self) -> bool {
            std::mem::take(&mut self.new)
        }
        fn take_failure(&mut self) -> Option<String> {
            self.failure.take()
        }
        fn gpu_info(&self) -> Option<protocol::viz::GpuInfo> {
            Some(protocol::viz::GpuInfo {
                device_id: self.device,
                ..Default::default()
            })
        }
    }

    /// The browser's way, hearing what Viz tells it of its GPU alone.
    fn gpu_news() -> (
        FrameSinkManagerClient,
        crossbeam_channel::Receiver<VizHostMsg>,
    ) {
        let (tx, rx) = unbounded();
        let host: FrameSinkManagerClient = Arc::new(move |msg| {
            if matches!(msg, VizHostMsg::GpuFailed(_) | VizHostMsg::GpuInfo(_)) {
                tx.send(msg).unwrap();
            }
        });
        (host, rx)
    }

    fn device(id: u32) -> VizHostMsg {
        VizHostMsg::GpuInfo(protocol::viz::GpuInfo {
            device_id: id,
            ..Default::default()
        })
    }

    /// The renderer's new device is every client's context lost, once
    /// each: their shared images were on the old one. Chromium's GPU
    /// process tells each command buffer's client itself.
    #[test]
    fn a_new_device_is_every_clients_context_lost() {
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let sinks = [
            root,
            FrameSinkId {
                client_id: 1,
                sink_id: 1,
            },
            FrameSinkId {
                client_id: 1,
                sink_id: 2,
            },
            FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
        ];
        let (tx, rx) = unbounded();
        let (host, news) = gpu_news();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            host,
            || Ok(NewDevice::default()),
        )
        .unwrap();
        let (told, heard) = unbounded();
        for (i, sink) in sinks.into_iter().enumerate() {
            let told = told.clone();
            let process = ChildProcessId(u64::from(sink.client_id));
            let client = FrameSinkClient::new(move |msg| {
                if msg == CompositorFrameSinkClientMsg::ContextLost {
                    told.send(i).unwrap();
                }
            });
            tx.send(VizMsg::RegisterFrameSinkId(sink, process, client))
                .unwrap();
        }
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, Color::BLACK),
            },
        ))
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::LoseContext)).unwrap();
        let mut each: Vec<usize> = (0..sinks.len())
            .map(|_| heard.recv_timeout(Duration::from_secs(10)).expect("told"))
            .collect();
        each.sort_unstable();
        assert_eq!(each, [0, 1, 2, 3]);
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert!(heard.try_recv().is_err(), "once each");
        // The browser hears of the GPU as Viz starts, and of the new one.
        assert_eq!(news.try_iter().collect::<Vec<_>>(), [device(0), device(1)]);
    }

    /// The browser is told that Viz can't draw: a lost device's next one
    /// can't (the renderer says so once), or no renderer could be made.
    #[test]
    fn the_browser_hears_viz_cant_draw() {
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let (tx, rx) = unbounded();
        let (host, news) = gpu_news();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            host,
            || {
                Ok(NewDevice {
                    failing: true,
                    ..Default::default()
                })
            },
        )
        .unwrap();
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, Color::BLACK),
            },
        ))
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::LoseContext)).unwrap();
        assert_eq!(
            news.recv_timeout(Duration::from_secs(10)).unwrap(),
            device(0)
        );
        assert_eq!(
            news.recv_timeout(Duration::from_secs(10)).unwrap(),
            VizHostMsg::GpuFailed(gpu_text("no device"))
        );
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();

        let (tx, rx) = unbounded::<VizMsg>();
        let (host, news) = gpu_news();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            host,
            || Err::<NewDevice, _>("no adapter".into()),
        )
        .unwrap();
        thread.join().unwrap();
        drop(tx);
        assert_eq!(
            news.try_iter().collect::<Vec<_>>(),
            [VizHostMsg::GpuFailed(gpu_text("no adapter"))]
        );
    }

    /// The renderer is shut down as the thread ends, told to or with no
    /// one left to send it anything.
    #[test]
    fn the_renderer_is_shut_down_as_viz_ends() {
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let shut_down = Arc::new(AtomicU32::new(0));
        for told in [true, false] {
            let (tx, rx) = unbounded();
            let renderer = ShutDown(shut_down.clone());
            let thread = spawn_viz_compositor_thread(
                rx,
                VizInit {
                    root_frame_sink: root,
                    shared_image_limits: Default::default(),
                },
                no_host(),
                move || Ok(renderer),
            )
            .unwrap();
            if told {
                tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
            } else {
                drop(tx);
            }
            thread.join().unwrap();
        }
        assert_eq!(shut_down.load(Ordering::Relaxed), 2);
    }

    /// The window's scale reaches the renderer with the output's size, on
    /// `CrGpuMain`.
    #[test]
    fn a_resize_reaches_the_renderer_with_the_windows_scale() {
        let (resized_tx, resized) = unbounded();
        let (tx, rx) = unbounded();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            no_host(),
            move || Ok(Resized(resized_tx)),
        )
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Resize(
            Size::new(800, 600),
            2.0,
        )))
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert_eq!(
            resized.try_iter().collect::<Vec<_>>(),
            [(Size::new(800, 600), 2.0)]
        );
    }

    #[test]
    fn losing_the_context_reaches_the_renderer() {
        let lost = Arc::new(AtomicU32::new(0));
        let (tx, rx) = unbounded();
        let renderer = Renderer(lost.clone());
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            no_host(),
            move || Ok(renderer),
        )
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::LoseContext)).unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert_eq!(lost.load(Ordering::Relaxed), 1);
    }

    /// Viz's threads, both watched (a GPU process's).
    fn watched() -> VizThreadsWatched {
        VizThreadsWatched {
            viz: WatchedThread::watched(),
            gpu_main: WatchedThread::watched(),
        }
    }

    /// A watchdog of `threads`, checking every half a second (far longer
    /// than a task here takes), that tells what it found hung.
    fn watching(
        threads: Vec<(&'static str, WatchedThread)>,
    ) -> (GpuWatchdog, crossbeam_channel::Receiver<&'static str>) {
        let (heard, hung) = unbounded();
        let watchdog = GpuWatchdog::start(Duration::from_millis(500), threads, move |thread| {
            heard.send(thread).unwrap()
        })
        .unwrap();
        (watchdog, hung)
    }

    /// Viz's threads, watched, are out of their tasks while they wait for
    /// what to do next, however long; asked to, `CrGpuMain` hangs, and its
    /// watchdog finds it.
    #[test]
    fn watched_threads_wait_out_of_their_tasks_and_crgpumain_hangs_as_asked() {
        let watched = watched();
        let (resized_tx, resized) = unbounded();
        let (tx, rx) = unbounded();
        let _thread = spawn_viz_compositor_thread_watched(
            rx,
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            no_host(),
            Box::new(SoftwareVSyncSource::default_60hz()),
            watched.clone(),
            Arc::default(),
            move || Ok(Resized(resized_tx)),
        )
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Resize(Size::new(8, 8), 1.0)))
            .unwrap();
        resized.recv_timeout(BUSY).unwrap();
        // Both have run a task by now; neither is in one for long.
        let start = Instant::now();
        while watched.viz.count() % 2 == 1 || watched.gpu_main.count() % 2 == 1 {
            assert!(start.elapsed() < BUSY, "a thread waits in a task");
            std::thread::sleep(Duration::from_millis(1));
        }

        let (_watchdog, hung) = watching(vec![
            ("CrGpuMain", watched.gpu_main.clone()),
            ("VizCompositorThread", watched.viz.clone()),
        ]);
        tx.send(VizMsg::Display(DisplayMsg::Hang)).unwrap();
        assert_eq!(hung.recv_timeout(BUSY), Ok("CrGpuMain"));
        // `CrGpuMain` never ends, nor Viz, which would wait for it: they
        // are left as they are.
    }

    /// `CrGpuMain` is in a task as it makes its device and as it shuts its
    /// renderer down, and `VizCompositorThread` waits for it out of one:
    /// stuck there, `CrGpuMain` is what is hung (the watchdog names the
    /// first it finds).
    #[test]
    fn crgpumain_stuck_starting_or_ending_is_hung_and_viz_waiting_for_it_isnt() {
        let watched = watched();
        let threads = || {
            vec![
                ("VizCompositorThread", watched.viz.clone()),
                ("CrGpuMain", watched.gpu_main.clone()),
            ]
        };
        let (make, made) = bounded::<()>(0);
        let (end, ended) = bounded::<()>(0);
        let (tx, rx) = unbounded();
        let thread = spawn_viz_compositor_thread_watched(
            rx,
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            no_host(),
            Box::new(SoftwareVSyncSource::default_60hz()),
            watched.clone(),
            Arc::default(),
            move || {
                made.recv().unwrap();
                Ok(StuckShuttingDown(ended))
            },
        )
        .unwrap();

        let (watchdog, hung) = watching(threads());
        assert_eq!(
            hung.recv_timeout(BUSY),
            Ok("CrGpuMain"),
            "making its device"
        );
        drop(watchdog);
        make.send(()).unwrap();

        let (_watchdog, hung) = watching(threads());
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        assert_eq!(hung.recv_timeout(BUSY), Ok("CrGpuMain"), "shutting down");
        drop(end);
        thread.join().unwrap();
    }

    /// With no watchdog to end it, `CrGpuMain` doesn't hang when asked to:
    /// it shuts its renderer down after, as Viz ends.
    #[test]
    fn crgpumain_unwatched_doesnt_hang() {
        let shut_down = Arc::new(AtomicU32::new(0));
        let renderer = ShutDown(shut_down.clone());
        let (tx, rx) = unbounded();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            no_host(),
            move || Ok(renderer),
        )
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Hang)).unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        let (ended_tx, ended) = bounded(1);
        std::thread::spawn(move || ended_tx.send(thread.join().is_ok()).unwrap());
        assert_eq!(ended.recv_timeout(BUSY), Ok(true), "Viz ended");
        assert_eq!(shut_down.load(Ordering::Relaxed), 1);
    }

    /// A tab registered while Viz runs gets `BeginFrame`s once it asks for
    /// them; invalidated, it gets no more, though it would answer.
    #[test]
    fn frame_sinks_come_and_go_while_viz_runs() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            no_host(),
            || Ok(Copying),
        )
        .unwrap();
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        // It answers each at once, so another follows every interval.
        let (frames_tx, frames) = unbounded();
        let answer = tx.clone();
        let observer = begin_frames_to(move |args| {
            let _ = frames_tx.send(args);
            let _ = answer.send(VizMsg::FrameSink(
                tab,
                CompositorFrameSinkMsg::DidNotProduceFrame,
            ));
        });
        tx.send(VizMsg::RegisterFrameSinkId(
            tab,
            ChildProcessId(1),
            observer,
        ))
        .unwrap();
        tx.send(VizMsg::FrameSink(
            tab,
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        ))
        .unwrap();
        for _ in 0..3 {
            frames
                .recv_timeout(Duration::from_secs(10))
                .expect("BeginFrames come");
        }
        tx.send(VizMsg::InvalidateFrameSinkId(tab)).unwrap();
        // One may have gone out before Viz had the message.
        std::thread::sleep(DEFAULT_VSYNC_INTERVAL * 3);
        while frames.try_recv().is_ok() {}
        std::thread::sleep(DEFAULT_VSYNC_INTERVAL * 6);
        assert!(frames.try_recv().is_err(), "no BeginFrame after it went");
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// The pixels a client sends for a shared image come back to it once
    /// `CrGpuMain` has done with them, taken or not: by then Viz holds the
    /// buffer no more, and the client may draw into it again.
    #[test]
    fn a_shared_images_pixels_come_back_to_its_client() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            no_host(),
            || Ok(Copying),
        )
        .unwrap();
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let pixels: Arc<[u8]> = Arc::from([0u8; 4]);
        struct Shared(Arc<[u8]>);
        impl AsRef<[u8]> for Shared {
            fn as_ref(&self) -> &[u8] {
                &self.0
            }
        }
        // How many hold the buffer as the client is told: its own alone,
        // so it may draw into it again.
        let (returned_tx, returned) = unbounded();
        let held = Arc::downgrade(&pixels);
        let observer = FrameSinkClient::new(move |msg| {
            if let CompositorFrameSinkClientMsg::SharedImagePixelsReturned(mailbox) = msg {
                let _ = returned_tx.send((mailbox, held.strong_count()));
            }
        });
        tx.send(VizMsg::RegisterFrameSinkId(
            tab,
            ChildProcessId(1),
            observer,
        ))
        .unwrap();
        for mailbox in [Mailbox(1), Mailbox(2)] {
            tx.send(VizMsg::FrameSink(
                tab,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size: Size::new(1, 1),
                    format: protocol::viz::SharedImageFormat::Rgba8Premul,
                    pixels: bytes::Bytes::from_owner(Shared(pixels.clone())).into(),
                },
            ))
            .unwrap();
            assert_eq!(
                returned.recv_timeout(Duration::from_secs(10)),
                Ok((mailbox, 1))
            );
        }
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// A copy request reaches the display, which draws for it; the browser
    /// is answered by its number, once.
    #[test]
    fn a_copy_request_is_answered_with_the_next_frame() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let (host, copies) = copies();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            host,
            || Ok(Copying),
        )
        .unwrap();
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, Color::BLACK),
            },
        ))
        .unwrap();
        let copied = copy(&tx, &copies, 7).expect("read back");
        assert_eq!(*copied.pixels, [0, 0, 0, 255]);
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert!(copies.try_recv().is_err(), "once");
    }

    /// The browser is told a client's first frame has come, once: what
    /// showed in its place may go. One registered again (a new sink) is
    /// told of again.
    #[test]
    fn a_client_is_told_its_first_frame_once() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let hearing = Hearing::default();
        let copies = hearing.copies();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            hearing.host(),
            || Ok(Copying),
        )
        .unwrap();
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let submit_to = |sink, frame_token| {
            tx.send(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id: LocalSurfaceId::default(),
                    frame: solid_frame(frame_token, Color::BLACK),
                },
            ))
            .unwrap();
        };
        let submit = |frame_token| submit_to(tab, frame_token);
        let (first_tx, first) = unbounded();
        let (token_tx, tokens) = unbounded();
        let register = || {
            let first_tx = first_tx.clone();
            let token_tx = token_tx.clone();
            hearing.on(tab, move |msg| match msg {
                VizHostMsg::FirstSurfaceActivation(_) => {
                    let _ = first_tx.send(());
                }
                VizHostMsg::FrameTokenChanged(_, token, _) => {
                    let _ = token_tx.send(token);
                }
                _ => {}
            });
            tx.send(VizMsg::RegisterFrameSinkId(tab, ChildProcessId(1), deaf()))
                .unwrap();
        };
        register();
        submit(1);
        submit(2);
        first
            .recv_timeout(Duration::from_secs(10))
            .expect("told of the first");
        assert_eq!(
            tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("first token reported"),
            1
        );
        assert_eq!(
            tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("second token reported"),
            2
        );
        // What came after it was handled before the root's frame is drawn
        // and read back.
        submit_to(root, 1);
        copy(&tx, &copies, 1);
        assert!(first.try_recv().is_err(), "once");
        tx.send(VizMsg::InvalidateFrameSinkId(tab)).unwrap();
        register();
        submit(3);
        first
            .recv_timeout(Duration::from_secs(10))
            .expect("told again, registered again");
        assert_eq!(
            tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("token reported after re-register"),
            3
        );
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// A page's frame that shows what WebGL is yet to draw is shown once that is drawn, by
    /// whichever thread, with nothing else to wake this one. Meanwhile the page is asked for
    /// no other, and others go on. The last hold on what was drawn is let go of on
    /// `CrGpuMain`.
    #[test]
    fn a_page_waits_for_what_webgl_draws_and_no_other_does() {
        use protocol::viz::{ResourceFormat, ResourceId, SharedImage, TransferableResource};
        use protocol::webgl::{WebGlContextId, WebGlPictureId};

        /// Says on which thread it is dropped.
        struct Drawn(Sender<Option<String>>);
        impl Drop for Drawn {
            fn drop(&mut self) {
                let thread = std::thread::current();
                self.0.send(thread.name().map(str::to_owned)).unwrap();
            }
        }

        const PROCESS: ChildProcessId = ChildProcessId(1);
        let sink = |client_id| FrameSinkId {
            client_id,
            sink_id: 1,
        };
        let (page, other) = (sink(2), sink(3));
        let promised = Arc::<WebGlImages>::default();
        let hearing = Hearing::default();
        let (tx, rx) = unbounded();
        let thread = spawn_viz_compositor_thread_watched(
            rx,
            VizInit {
                root_frame_sink: sink(1),
                shared_image_limits: Default::default(),
            },
            hearing.host(),
            Box::new(SoftwareVSyncSource::default_60hz()),
            VizThreadsWatched::default(),
            Arc::clone(&promised),
            || Ok(Copying),
        )
        .unwrap();
        let (shown_tx, shown) = unbounded();
        let (asked_tx, asked) = unbounded();
        for sink in [page, other] {
            let shown = shown_tx.clone();
            hearing.on_frame_token(sink, move |token, _| shown.send((sink, token)).unwrap());
            let asked = asked_tx.clone();
            let client = begin_frames_to(move |_| asked.send(sink).unwrap());
            tx.send(VizMsg::RegisterFrameSinkId(sink, PROCESS, client))
                .unwrap();
        }
        let send = |sink, msg| tx.send(VizMsg::FrameSink(sink, msg)).unwrap();
        let submit = |sink, frame| {
            let msg = CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame,
            };
            send(sink, msg);
        };
        let picture = WebGlPictureId {
            context: WebGlContextId(1),
            number: 1,
        };
        let promise = promised.promise(PROCESS, picture).unwrap();
        let mailbox = Mailbox(1);
        send(
            page,
            CompositorFrameSinkMsg::CreateWebGlImage { mailbox, picture },
        );
        let mut frame = solid_frame(1, Color::BLACK);
        frame.resource_list.push(TransferableResource {
            id: ResourceId(1),
            size: Size::new(1, 1),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(mailbox),
        });
        submit(page, frame);
        for sink in [page, other] {
            send(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
        }
        for token in 1..=5 {
            assert_eq!(asked.recv_timeout(BUSY), Ok(other));
            submit(other, solid_frame(token, Color::BLACK));
            assert_eq!(shown.recv_timeout(BUSY), Ok((other, token)));
        }
        // From here on nothing but the picture wakes it.
        assert_eq!(asked.recv_timeout(BUSY), Ok(other));
        send(other, CompositorFrameSinkMsg::SetNeedsBeginFrame(false));
        send(other, CompositorFrameSinkMsg::DidNotProduceFrame);
        let (dropped, drops) = unbounded();
        promise.keep(Some(Arc::new(Drawn(dropped))));
        assert_eq!(shown.recv_timeout(BUSY), Ok((page, 1)));
        assert_eq!(asked.recv_timeout(BUSY), Ok(page));

        send(page, CompositorFrameSinkMsg::DestroySharedImage { mailbox });
        submit(page, solid_frame(2, Color::BLACK));
        assert_eq!(shown.recv_timeout(BUSY), Ok((page, 2)));
        let on = drops.recv_timeout(BUSY).unwrap();
        assert_eq!(on.as_deref(), Some("CrGpuMain"));
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// Pending frames defer `FirstSurfaceActivation` / `FrameTokenChanged` until
    /// activation, unblock immediately when dependencies arrive, and still
    /// advance their activation deadlines when zero clients request
    /// `BeginFrame`.
    #[test]
    fn viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation() {
        use protocol::viz::{EmbedToken, SurfaceId};

        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let parent = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let child = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let probe = FrameSinkId {
            client_id: 4,
            sink_id: 1,
        };
        let hearing = Hearing::default();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            hearing.host(),
            || Ok(Copying),
        )
        .unwrap();

        let (parent_first_tx, parent_first) = unbounded();
        let (parent_tok_tx, parent_tokens) = unbounded();
        let (child_tok_tx, child_tokens) = unbounded();
        let (probe_tok_tx, probe_tokens) = unbounded();

        hearing.on(parent, move |msg| match msg {
            VizHostMsg::FirstSurfaceActivation(_) => {
                let _ = parent_first_tx.send(());
            }
            VizHostMsg::FrameTokenChanged(_, t, lsid) => {
                let _ = parent_tok_tx.send((t, lsid));
            }
            _ => {}
        });
        hearing.on_frame_token(child, move |t, lsid| {
            let _ = child_tok_tx.send((t, lsid));
        });
        hearing.on_frame_token(probe, move |t, lsid| {
            let _ = probe_tok_tx.send((t, lsid));
        });
        for sink in [parent, child, probe] {
            tx.send(VizMsg::RegisterFrameSinkId(sink, ChildProcessId(1), deaf()))
                .unwrap();
        }
        tx.send(VizMsg::RegisterFrameSinkHierarchy { parent, child })
            .unwrap();

        let lsid = |seq: u32, tok: u8| LocalSurfaceId {
            parent_sequence_number: seq,
            child_sequence_number: 0,
            embed_token: EmbedToken([tok; 16]),
        };
        let submit = |sink, id, frame_token, deps: Vec<SurfaceId>, deadline: u32| {
            let rect = RectF::new(0.0, 0.0, 1.0, 1.0);
            tx.send(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id: id,
                    frame: CompositorFrame {
                        metadata: CompositorFrameMetadata {
                            device_scale_factor: 1.0,
                            frame_token,
                            root_background_color: Color::BLACK,
                            activation_dependencies: deps,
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
                            quad_list: Vec::new(),
                        }],
                        hit_test: None,
                    },
                },
            ))
            .unwrap();
        };

        // 1. Pending frame must NOT tell FirstSurfaceActivation/FrameTokenChanged at submit time.
        let child_v1 = SurfaceId {
            frame_sink_id: child,
            local_surface_id: lsid(1, 0x22),
        };
        submit(parent, lsid(1, 0x11), 10, vec![child_v1], 16);
        // Causal barrier: probe is processed in-order after parent's submit.
        submit(probe, lsid(1, 0x33), 99, vec![], 0);
        assert_eq!(
            probe_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("probe processed"),
            (99, lsid(1, 0x33))
        );
        assert!(
            parent_first.try_recv().is_err(),
            "first_frame deferred while pending"
        );
        assert!(
            parent_tokens.try_recv().is_err(),
            "frame_token deferred while pending"
        );

        // Satisfying dependency cascades immediate activation and fires callbacks.
        submit(child, lsid(1, 0x22), 20, vec![], 0);
        assert_eq!(
            child_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("child token"),
            (20, lsid(1, 0x22))
        );
        parent_first
            .recv_timeout(Duration::from_secs(10))
            .expect("parent first frame on activation");
        assert_eq!(
            parent_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("parent token on activation"),
            (10, lsid(1, 0x11))
        );

        // 2. Zero SetNeedsBeginFrame clients: Viz thread still ticks deadlines and forces activation.
        let missing_child = SurfaceId {
            frame_sink_id: child,
            local_surface_id: lsid(2, 0x22),
        };
        submit(parent, lsid(2, 0x11), 11, vec![missing_child], 2);
        assert_eq!(
            parent_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("deadline tick activates pending frame without BeginFrame clients"),
            (11, lsid(2, 0x11))
        );

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn advance_interval_absorbs_coarse_timer_overshoot_without_bursting() {
        let interval = DEFAULT_VSYNC_INTERVAL;
        let t0 = Instant::now();
        // Simulate Windows' 15.625 ms OS clock tick rounding 16.667 ms up to
        // 31.25 ms on the first wake: the next target stays on the fixed grid
        // (33.334 ms, only 2.084 ms ahead) so subsequent ticks land every
        // 15.625 ms and hold ~60 Hz instead of drifting to 32 Hz.
        let scheduled = after(t0, interval);
        let woke_late = after(t0, Duration::from_micros(31_250));
        let next = advance_interval(scheduled, woke_late, interval);
        assert_eq!(next.duration_since(t0), Duration::from_micros(33_334));

        // After a long idle gap (> 1 full interval behind), snap forward to
        // `now + interval` instead of firing a catch-up burst.
        let after_idle = after(t0, Duration::from_millis(500));
        let snapped = advance_interval(scheduled, after_idle, interval);
        assert_eq!(snapped.duration_since(after_idle), interval);
    }

    /// Blocking inside `CrGpuMain::draw_frame` (simulating a 25 ms DXGI
    /// `ResizeBuffers` / `AutoVsync` stall) must NOT block
    /// `VizCompositorThread` from activating incoming frames, reporting
    /// `FrameTokenChanged`, or coalescing stale intermediate frames until
    /// `SwapAck` returns.
    #[test]
    fn blocked_gpu_main_does_not_block_activation_and_coalesces_pending_swaps() {
        let (entered_tx, entered_rx) = unbounded::<Color>();
        let (release_tx, release_rx) = unbounded::<()>();
        let drawn = Arc::new(Mutex::new(Vec::<Color>::new()));

        struct BlockingRenderer {
            entered_tx: Sender<Color>,
            release_rx: Receiver<()>,
            drawn: Arc<Mutex<Vec<Color>>>,
            block_first: bool,
        }

        impl DirectRenderer for BlockingRenderer {
            fn resize(&mut self, _: Size, _: f32) {}
            fn draw_frame(&mut self, frame: &AggregatedFrame<'_>) {
                let color = frame.background_color;
                self.drawn.lock().unwrap().push(color);
                let _ = self.entered_tx.send(color);
                if self.block_first {
                    self.block_first = false;
                    let _ = self.release_rx.recv();
                }
            }
        }

        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let renderer = BlockingRenderer {
            entered_tx,
            release_rx,
            drawn: Arc::clone(&drawn),
            block_first: true,
        };
        let hearing = Hearing::default();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            hearing.host(),
            move || Ok(renderer),
        )
        .unwrap();

        let (tok_tx, tok_rx) = unbounded::<u64>();
        hearing.on_frame_token(root, move |t, _| {
            let _ = tok_tx.send(t);
        });
        tx.send(VizMsg::RegisterFrameSinkId(root, ChildProcessId(1), deaf()))
            .unwrap();

        // 1. Frame 1 (RED) enters `CrGpuMain` and blocks inside `draw_frame`.
        let red = Color::rgb(255, 0, 0);
        let green = Color::rgb(0, 255, 0);
        let blue = Color::rgb(0, 0, 255);
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, red),
            },
        ))
        .unwrap();
        assert_eq!(tok_rx.recv_timeout(Duration::from_secs(10)), Ok(1));
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(10)), Ok(red));

        // 2. While `CrGpuMain` is STILL blocked on RED, frames 2 (GREEN) and 3
        //    (BLUE) must still activate and tell `FrameTokenChanged` right away.
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(2, green),
            },
        ))
        .unwrap();
        assert_eq!(
            tok_rx.recv_timeout(Duration::from_secs(10)),
            Ok(2),
            "frame 2 activation must not block behind CrGpuMain"
        );
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(3, blue),
            },
        ))
        .unwrap();
        assert_eq!(
            tok_rx.recv_timeout(Duration::from_secs(10)),
            Ok(3),
            "frame 3 activation must not block behind CrGpuMain"
        );

        // 3. Unblock `CrGpuMain`: `pending_swaps = 1` coalesced GREEN away and
        //    presents BLUE directly.
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(10)), Ok(blue));

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();

        assert_eq!(
            *drawn.lock().unwrap(),
            vec![red, blue],
            "stale intermediate frame GREEN must be coalesced while swap is pending"
        );
    }

    /// While the GPU is to be done with something it is looked at, with
    /// nothing else to do; once it is done, no more, till there is something
    /// again.
    #[test]
    fn the_gpu_is_looked_at_till_it_is_done_with_what_waits_for_it() {
        /// Once resized, it is found done the time after as many as its
        /// width.
        struct Reads {
            left: std::cell::Cell<u32>,
            looked: Sender<bool>,
        }
        impl DirectRenderer for Reads {
            fn resize(&mut self, size: Size, _: f32) {
                self.left.set(size.width);
            }
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
            fn still_reads(&self) -> bool {
                let left = self.left.get();
                self.left.set(left.saturating_sub(1));
                self.looked.send(left > 0).unwrap();
                left > 0
            }
            // What is due later doesn't put it off.
            fn let_go_of_unused(&self) -> Option<Duration> {
                Some(BUSY * 10)
            }
        }
        let (looked, looks) = unbounded();
        let (tx, rx) = unbounded();
        let init = VizInit {
            root_frame_sink: FrameSinkId {
                client_id: 0,
                sink_id: 1,
            },
            shared_image_limits: Default::default(),
        };
        let renderer = Reads {
            left: Default::default(),
            looked,
        };
        let thread =
            spawn_viz_compositor_thread(rx, init, Hearing::default().host(), move || Ok(renderer))
                .unwrap();
        let found = || looks.recv_timeout(BUSY).unwrap();
        assert!(!found(), "nothing is read yet");
        for times in [3, 1] {
            let resize = DisplayMsg::Resize(Size::new(times, 1), 1.0);
            tx.send(VizMsg::Display(resize)).unwrap();
            for _ in 0..times {
                assert!(found());
            }
            assert!(!found());
            // Time enough to look again, were it to.
            std::thread::sleep(3 * READ_INTERVAL);
            assert!(looks.is_empty(), "{times}");
        }
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// What is kept to be used again is let go of with nothing else to do, when it is due,
    /// till there is none.
    #[test]
    fn what_is_kept_is_let_go_of_as_it_is_due() {
        /// Asked so many times yet, it keeps some.
        struct Keeps(std::cell::Cell<u32>, Sender<u32>);
        impl DirectRenderer for Keeps {
            fn resize(&mut self, _: Size, _: f32) {}
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
            fn let_go_of_unused(&self) -> Option<Duration> {
                let left = self.0.get();
                self.0.set(left.saturating_sub(1));
                self.1.send(left).unwrap();
                (left > 0).then_some(Duration::from_millis(1))
            }
        }
        let (asked, asks) = unbounded();
        let (tx, rx) = unbounded();
        let init = VizInit {
            root_frame_sink: FrameSinkId {
                client_id: 0,
                sink_id: 1,
            },
            shared_image_limits: Default::default(),
        };
        let keeps = move || Ok(Keeps(std::cell::Cell::new(3), asked));
        let thread =
            spawn_viz_compositor_thread(rx, init, Hearing::default().host(), keeps).unwrap();
        for left in [3, 2, 1, 0] {
            assert_eq!(asks.recv_timeout(BUSY), Ok(left));
        }
        // Time enough to be asked again, were it to.
        std::thread::sleep(3 * READ_INTERVAL);
        assert!(asks.is_empty());
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// Numbers the images it makes from 1, and keeps which each frame drew,
    /// its tiles' then its videos', and in what format each was made.
    #[derive(Clone, Default)]
    struct RecordingImages {
        made: Arc<Mutex<Vec<std::sync::Weak<u32>>>>,
        formats: Arc<Mutex<Vec<SharedImageFormat>>>,
        /// The pictures decoders left, and whose they are: images of what
        /// their client says.
        left: Arc<Mutex<Vec<(ChildProcessId, DecodedPictureId)>>>,
        color_spaces: Arc<Mutex<Vec<YuvColorSpace>>>,
        drawn: Arc<Mutex<Vec<Vec<u32>>>>,
        flushed: Arc<AtomicBool>,
    }

    impl RecordingImages {
        fn make(&self) -> SharedImageHandle {
            let mut made = self.made.lock().unwrap();
            let handle = Arc::new(u32::try_from(made.len()).unwrap() + 1);
            made.push(Arc::downgrade(&handle));
            handle
        }
    }

    impl DirectRenderer for RecordingImages {
        fn resize(&mut self, _: Size, _: f32) {}
        fn create_shared_image(
            &mut self,
            _: Size,
            pixels: crate::Pixels<'_>,
        ) -> Result<SharedImageHandle, SharedImageFailure> {
            self.formats.lock().unwrap().push(pixels.format());
            Ok(self.make())
        }
        fn create_decoded_image(
            &mut self,
            process: ChildProcessId,
            picture: DecodedPictureId,
            color_space: YuvColorSpace,
        ) -> Result<SharedImageHandle, SharedImageFailure> {
            let mut left = self.left.lock().unwrap();
            let at = left.iter().position(|&left| left == (process, picture));
            left.remove(at.ok_or(SharedImageFailure::NoPicture)?);
            self.color_spaces.lock().unwrap().push(color_space);
            Ok(self.make())
        }
        fn flush_shared_images(&mut self) {
            self.flushed.store(true, Ordering::Relaxed);
        }
        fn draw_frame(&mut self, frame: &AggregatedFrame<'_>) {
            let number = |image: &&SharedImageHandle| *image.downcast_ref::<u32>().unwrap();
            let mut ids: Vec<u32> = frame.images.values().map(number).collect();
            ids.sort_unstable();
            let tiles = ids.len();
            ids.extend(frame.videos.values().map(number));
            ids[tiles..].sort_unstable();
            self.drawn.lock().unwrap().push(ids);
        }
        fn draw_frame_and_copy(
            &mut self,
            frame: &AggregatedFrame<'_>,
        ) -> Result<CopyOutputResult, CopyFailure> {
            self.draw_frame(frame);
            Ok(CopyOutputResult::new(Size::new(1, 1), vec![0, 0, 0, 255]).unwrap())
        }
    }

    /// A wait to a moment is over soon after it, though the system's own
    /// timer may be coarser than an interval of the display's: of waits one
    /// after another, each from where the last ended, some are, however busy
    /// the machine. What comes meanwhile ends it.
    #[test]
    fn a_wait_to_a_moment_is_over_soon_after_it() {
        let (viz, viz_rx) = unbounded();
        let (_gpu, gpu_rx) = unbounded();
        let (_settle, images_rx) = bounded(1);
        let wait = Duration::from_millis(3);
        let late = (0..50).map(|_| {
            let by = Instant::now() + wait;
            let event = wait_for_event_until(&viz_rx, &gpu_rx, &images_rx, None, by);
            assert!(matches!(event, WakeEvent::Timeout));
            let now = Instant::now();
            assert!(now >= by, "{:?} early", by - now);
            now - by
        });
        let least = late.skip(1).min().unwrap();
        assert!(least < Duration::from_millis(5), "{least:?} late");

        let by = Instant::now() + BUSY;
        viz.send(VizMsg::Display(DisplayMsg::ForceRedraw)).unwrap();
        let event = wait_for_event_until(&viz_rx, &gpu_rx, &images_rx, None, by);
        assert!(matches!(event, WakeEvent::Viz(_)));
        assert!(Instant::now() < by);
    }

    /// A frame with a video, [`STREAM`], and nothing else.
    fn video_frame() -> CompositorFrame {
        use protocol::viz::{DrawQuad, Material};
        let mut frame = solid_frame(1, Color::WHITE);
        let area = RectF::new(0.0, 0.0, 1.0, 1.0);
        frame.render_pass_list[0].quad_list.push(DrawQuad {
            rect: area,
            shared_quad_state: 0,
            material: Material::Video {
                stream: STREAM,
                uv_rect: area,
            },
        });
        frame
    }

    const STREAM: VideoStreamId = VideoStreamId(4);

    /// A picture of a video's, one pixel, as `mailbox`.
    fn create_picture(mailbox: u64) -> CompositorFrameSinkMsg {
        use protocol::viz::{I420Layout, YuvColorSpace, YuvMatrix, YuvRange};
        let size = Size::new(1, 1);
        let color_space = YuvColorSpace {
            matrix: YuvMatrix::Bt601,
            range: YuvRange::Full,
        };
        let (layout, len) = I420Layout::for_size(size, color_space).unwrap();
        CompositorFrameSinkMsg::CreateSharedImage {
            mailbox: Mailbox(mailbox),
            size,
            format: SharedImageFormat::I420(layout),
            pixels: bytes::Bytes::from(vec![0; len]).into(),
        }
    }

    /// `stream` shows `images` next, each from when it says.
    fn set_video_frames(
        stream: VideoStreamId,
        images: &[(u64, TimeTicks)],
    ) -> CompositorFrameSinkMsg {
        let frame = |&(image, show_at)| protocol::viz::VideoFrame {
            image: Mailbox(image),
            show_at,
        };
        let frames: Vec<_> = images.iter().map(frame).collect();
        CompositorFrameSinkMsg::SetVideoFrames {
            stream,
            frames: protocol::BoundedVec::try_new(frames).unwrap(),
        }
    }

    /// Until what `drawn` recorded last is `expected`.
    fn drawn_is(drawn: &Mutex<Vec<Vec<u32>>>, expected: &[u32]) {
        let deadline = Instant::now() + BUSY;
        while drawn.lock().unwrap().last().map(Vec::as_slice) != Some(expected) {
            assert!(
                Instant::now() < deadline,
                "{expected:?}: {:?}",
                drawn.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A video shows the picture its client says as its time comes, with no
    /// new frame: the thread draws again for it by itself, and its client
    /// is told. A picture let go is the GPU thread's no more once nothing
    /// draws it. A client's videos past the most it has are a bad message.
    #[test]
    fn a_video_told_another_picture_is_drawn_with_no_new_frame() {
        use protocol::viz::{FrameSinkBadMessage, MAX_VIDEO_STREAMS, ShownVideoFrame};
        let renderer = RecordingImages::default();
        let (made, formats) = (renderer.made.clone(), renderer.formats.clone());
        let drawn = renderer.drawn.clone();
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let hearing = Hearing::default();
        let (to_process, told) = unbounded();
        hearing.on_process(ChildProcessId::BROWSER, move |msg| {
            to_process.send(msg).unwrap();
        });
        let init = VizInit {
            root_frame_sink: root,
            shared_image_limits: Default::default(),
        };
        let thread =
            spawn_viz_compositor_thread(rx, init, hearing.host(), move || Ok(renderer)).unwrap();
        let (shown, hears) = unbounded();
        let client = FrameSinkClient::new(move |msg| {
            if let CompositorFrameSinkClientMsg::VideoFramesShown(told) = msg {
                shown.send(told).unwrap();
            }
        });
        tx.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            client,
        ))
        .unwrap();
        let say = |msg| tx.send(VizMsg::FrameSink(root, msg)).unwrap();
        // Each drawn of the thread's own doing.
        let is_shown = |image: u64, number: u32| {
            drawn_is(&drawn, &[number]);
            let told = hears.recv_timeout(BUSY).unwrap();
            let image = Mailbox(image);
            let stream = STREAM;
            assert_eq!(told.frames.as_slice(), [ShownVideoFrame { stream, image }]);
        };
        let now = TimeTicks::now();
        say(CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame: video_frame(),
        });
        drawn_is(&drawn, &[]);
        say(create_picture(11));
        say(set_video_frames(STREAM, &[(11, now)]));
        is_shown(11, 1);
        say(create_picture(12));
        say(set_video_frames(STREAM, &[(12, now)]));
        say(CompositorFrameSinkMsg::DestroySharedImage {
            mailbox: Mailbox(11),
        });
        is_shown(12, 2);
        // Two to come, each as its time does.
        say(create_picture(13));
        say(create_picture(14));
        let soon = |ms| {
            let now = TimeTicks::now();
            now.checked_add(Duration::from_millis(ms)).unwrap()
        };
        say(set_video_frames(STREAM, &[(13, soon(60)), (14, soon(160))]));
        is_shown(13, 3);
        // What the GPU thread was told before it drew the third.
        assert!(made.lock().unwrap()[0].upgrade().is_none(), "let go");
        assert!(made.lock().unwrap()[1].upgrade().is_some(), "still made");
        is_shown(14, 4);
        say(CompositorFrameSinkMsg::RemoveVideo { stream: STREAM });
        drawn_is(&drawn, &[]);
        let formats = formats.lock().unwrap();
        assert_eq!(formats.len(), 4);
        assert!(
            formats
                .iter()
                .all(|format| matches!(format, SharedImageFormat::I420(_)))
        );

        for stream in 0..=u64::try_from(MAX_VIDEO_STREAMS).unwrap() {
            say(set_video_frames(VideoStreamId(stream), &[(13, now)]));
        }
        assert_eq!(
            told.recv_timeout(Duration::from_secs(60)).unwrap(),
            VizHostMsg::BadMessage(
                ChildProcessId::BROWSER,
                FrameSinkBadMessage::SharedImagesPastLimit
            )
        );
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// What a client's context presents is drawn as it comes, with no new frame.
    #[test]
    fn what_a_context_presents_is_drawn_with_no_new_frame() {
        use protocol::viz::{DrawQuad, Material, Presenter};
        use protocol::webgl::WebGlContextId;
        const CONTEXT: WebGlContextId = WebGlContextId(3);

        let renderer = RecordingImages::default();
        let drawn = renderer.drawn.clone();
        let presented = Arc::<WebGlImages>::default();
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread_watched(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            no_host(),
            Box::new(SoftwareVSyncSource::default_60hz()),
            VizThreadsWatched::default(),
            Arc::clone(&presented),
            move || Ok(renderer),
        )
        .unwrap();
        let client = FrameSinkClient::new(|_| {});
        tx.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            client,
        ))
        .unwrap();
        let mut frame = solid_frame(1, Color::WHITE);
        let area = RectF::new(0.0, 0.0, 1.0, 1.0);
        frame.render_pass_list[0].quad_list.push(DrawQuad {
            rect: area,
            shared_quad_state: 0,
            material: Material::Presented {
                by: Presenter::WebGl(CONTEXT),
                uv_rect: area,
                nearest_neighbor: false,
            },
        });
        let local_surface_id = LocalSurfaceId::default();
        let submit = CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id,
            frame,
        };
        tx.send(VizMsg::FrameSink(root, submit)).unwrap();
        drawn_is(&drawn, &[]);
        for picture in [Some(1), Some(2), None, Some(3)] {
            let image = picture.map(|number: u32| {
                let image = Arc::new(number) as SharedImageHandle;
                (image, Size::new(1, 1))
            });
            presented.present((ChildProcessId::BROWSER, CONTEXT), image);
            drawn_is(&drawn, picture.as_slice());
        }
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// The pictures a client process's decoders left are its videos' to show,
    /// as many as it may have images. One that isn't there takes no one's
    /// room, and the process isn't told of it.
    #[test]
    fn a_decoders_picture_is_drawn_once_its_client_has_it() {
        use protocol::viz::{
            FrameSinkBadMessage, SharedImageLimits, VideoDecoderId, YuvMatrix, YuvRange,
        };
        const PROCESS: ChildProcessId = ChildProcessId(7);
        let picture = |number| DecodedPictureId {
            decoder: VideoDecoderId(1),
            number,
        };
        let color_space = YuvColorSpace {
            matrix: YuvMatrix::Bt601,
            range: YuvRange::Full,
        };
        let renderer = RecordingImages::default();
        let (left, drawn) = (renderer.left.clone(), renderer.drawn.clone());
        let (made, color_spaces) = (renderer.made.clone(), renderer.color_spaces.clone());
        *left.lock().unwrap() = vec![
            (PROCESS, picture(1)),
            (PROCESS, picture(2)),
            (ChildProcessId::BROWSER, picture(3)),
        ];
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let hearing = Hearing::default();
        let (to_process, told) = unbounded();
        hearing.on_process(PROCESS, move |msg| {
            to_process.send(msg).unwrap();
        });
        let init = VizInit {
            root_frame_sink: root,
            shared_image_limits: SharedImageLimits {
                images_per_client: 1,
                ..Default::default()
            },
        };
        let thread =
            spawn_viz_compositor_thread(rx, init, hearing.host(), move || Ok(renderer)).unwrap();
        let client = FrameSinkClient::new(|_| {});
        tx.send(VizMsg::RegisterFrameSinkId(root, PROCESS, client))
            .unwrap();
        let say = |msg| tx.send(VizMsg::FrameSink(root, msg)).unwrap();
        let create = |mailbox, number| {
            say(CompositorFrameSinkMsg::CreateDecodedImage {
                mailbox: Mailbox(mailbox),
                picture: picture(number),
                color_space,
            });
        };
        let now = TimeTicks::now();
        // Drawn, and the one after it: what the GPU thread said before the
        // first of them has been heard.
        let draw_twice = || {
            for _ in 0..2 {
                let before = drawn.lock().unwrap().len();
                say(CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id: LocalSurfaceId::default(),
                    frame: video_frame(),
                });
                let deadline = Instant::now() + BUSY;
                while drawn.lock().unwrap().len() == before {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        };
        // One room: neither of these takes it.
        create(11, 9);
        draw_twice();
        create(12, 3);
        draw_twice();
        create(13, 1);
        say(set_video_frames(STREAM, &[(13, now)]));
        drawn_is(&drawn, &[1]);
        assert_eq!(*color_spaces.lock().unwrap(), [color_space]);
        say(CompositorFrameSinkMsg::DestroySharedImage {
            mailbox: Mailbox(13),
        });
        drawn_is(&drawn, &[]);
        create(14, 2);
        say(set_video_frames(STREAM, &[(14, now)]));
        drawn_is(&drawn, &[2]);
        assert!(made.lock().unwrap()[0].upgrade().is_none(), "let go");
        assert!(told.is_empty());
        create(15, 1);
        assert_eq!(
            told.recv_timeout(BUSY).unwrap(),
            VizHostMsg::BadMessage(PROCESS, FrameSinkBadMessage::SharedImagesPastLimit)
        );
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        let left = left.lock().unwrap();
        assert_eq!(*left, [(ChildProcessId::BROWSER, picture(3))]);
    }

    /// The display ticks while a video on it has a picture to come, and no
    /// longer. At a tick its picture is drawn once, with the frame a client
    /// makes for it: drawn as the client answers, if it was asked, and at
    /// once if it is still at one of a tick before (it isn't running). One
    /// that never answers holds the picture up for part of the interval.
    #[test]
    fn a_videos_picture_is_drawn_with_the_frame_its_page_makes_for_the_tick() {
        /// Whatever waits part of it never comes to it here.
        const LONG: Duration = Duration::from_secs(3600);
        let renderer = RecordingImages::default();
        let drawn = renderer.drawn.clone();
        let (vsync, ticks, transitions) = FakeVSync::new(LONG);
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        // On no display: its frames change nothing.
        let probe = FrameSinkId {
            client_id: 0,
            sink_id: 2,
        };
        let init = VizInit {
            root_frame_sink: root,
            shared_image_limits: Default::default(),
        };
        let vsync = Box::new(vsync);
        let hearing = Hearing::default();
        let (probed, taken) = unbounded();
        hearing.on_frame_token(probe, move |token, _| probed.send(token).unwrap());
        let thread =
            spawn_viz_compositor_thread_with_vsync(rx, init, hearing.host(), vsync, move || {
                Ok(renderer)
            })
            .unwrap();
        let (told, hears) = unbounded();
        let client = FrameSinkClient::new(move |msg| told.send(msg).unwrap());
        let process = ChildProcessId::BROWSER;
        tx.send(VizMsg::RegisterFrameSinkId(root, process, client))
            .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(probe, process, deaf()))
            .unwrap();
        let say = |msg| tx.send(VizMsg::FrameSink(root, msg)).unwrap();
        // Ticks have a way of their own to the thread, which may take one
        // before what was said before it: that would wait for another tick.
        // So it is taken first. Returns when the tick was.
        let tick = |interval| {
            let probe_frame = CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, Color::WHITE),
            };
            tx.send(VizMsg::FrameSink(probe, probe_frame)).unwrap();
            assert_eq!(taken.recv_timeout(BUSY), Ok(1));
            let (at, timestamp) = (TimeTicks::now(), Instant::now());
            ticks.send(VSyncTick::new(timestamp, interval)).unwrap();
            at
        };
        let ticking = |expected: bool| {
            let deadline = Instant::now() + BUSY;
            while transitions.lock().unwrap().last() != Some(&expected) {
                assert!(Instant::now() < deadline, "ticking: {expected}");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let hears = |what: &str, wanted: fn(&CompositorFrameSinkClientMsg) -> bool| loop {
            let msg = hears.recv_timeout(BUSY).expect(what);
            if wanted(&msg) {
                return msg;
            }
        };
        let asked = || {
            hears("a BeginFrame", |msg| {
                matches!(msg, CompositorFrameSinkClientMsg::OnBeginFrame(_))
            });
        };
        let shown = || {
            let msg = hears("a picture shown", |msg| {
                matches!(msg, CompositorFrameSinkClientMsg::VideoFramesShown(_))
            });
            let CompositorFrameSinkClientMsg::VideoFramesShown(shown) = msg else {
                unreachable!("as asked for");
            };
            shown.at
        };
        // Whatever the thread drew before it took this has been drawn.
        let next_picture = |image: u64| {
            say(create_picture(image));
            hears("the pixels back", |msg| {
                matches!(
                    msg,
                    CompositorFrameSinkClientMsg::SharedImagePixelsReturned(_)
                )
            });
        };
        let now = TimeTicks::now();
        let submit = || {
            say(CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: video_frame(),
            });
        };
        submit();
        drawn_is(&drawn, &[]);
        assert!(transitions.lock().unwrap().is_empty(), "nothing to come");

        // Nobody is asked for a frame.
        next_picture(1);
        say(set_video_frames(STREAM, &[(1, now)]));
        ticking(true);
        next_picture(2);
        assert_eq!(drawn.lock().unwrap().len(), 1, "at the tick");
        tick(LONG);
        shown();
        ticking(false);
        // The client hears as the frame goes to the GPU's thread.
        drawn_is(&drawn, &[1]);
        assert_eq!(drawn.lock().unwrap().len(), 2, "once");

        // A client is, and answers with none, or one.
        say(CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
        say(set_video_frames(STREAM, &[(2, now)]));
        ticking(true);
        tick(LONG);
        asked();
        next_picture(3);
        assert_eq!(drawn.lock().unwrap().len(), 2, "it hasn't answered");
        say(CompositorFrameSinkMsg::DidNotProduceFrame);
        shown();
        say(set_video_frames(STREAM, &[(3, now)]));
        tick(LONG);
        asked();
        next_picture(4);
        assert_eq!(drawn.lock().unwrap().len(), 3);
        submit();
        shown();
        // It doesn't answer: at the tick after, nothing waits for it.
        say(set_video_frames(STREAM, &[(4, now)]));
        tick(LONG);
        asked();
        tick(LONG);
        shown();
        next_picture(5);
        let each_once = [vec![], vec![1], vec![2], vec![3], vec![4]];
        assert_eq!(*drawn.lock().unwrap(), each_once);
        // Nor past its time, with no tick after: seen at the refresh after
        // the tick, some of the times however busy the machine is.
        let interval = Duration::from_millis(100);
        let mut in_time = [5, 4].into_iter().cycle().take(10).map(|image| {
            say(CompositorFrameSinkMsg::DidNotProduceFrame);
            say(set_video_frames(STREAM, &[(image, now)]));
            let before = tick(interval);
            asked();
            let ahead = shown().saturating_since(before);
            // By the last tick's refreshes, not by those before it.
            assert!(!ahead.is_zero() && ahead < LONG / 2, "{ahead:?}");
            ahead < interval * 2
        });
        assert!(in_time.any(|in_time| in_time));
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// FIFO `CreateSharedImage` -> `SubmitCompositorFrame` ->
    /// `DestroySharedImage` preserves GPU texture availability for the active
    /// frame across `VizCompositorThread` -> `CrGpuMain` and releases the
    /// texture once replaced.
    #[test]
    fn dual_thread_shared_image_ordering_and_lease_lifetime() {
        use protocol::viz::{DrawQuad, Material, ResourceFormat, SharedImage};

        let renderer = RecordingImages::default();
        let (made, drawn) = (renderer.made.clone(), renderer.drawn.clone());
        let flushed = renderer.flushed.clone();
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let (host, copies) = copies();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            host,
            move || Ok(renderer),
        )
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId::BROWSER,
            deaf(),
        ))
        .unwrap();

        let frame_with_mailbox = |token: u64, mailbox: u64| {
            let mut frame = solid_frame(token, Color::WHITE);
            let res_id = ResourceId(1);
            frame.resource_list.push(TransferableResource {
                id: res_id,
                size: Size::new(1, 1),
                format: ResourceFormat::Rgba8Premul,
                shared_image: SharedImage::from_mailbox(Mailbox(mailbox)),
            });
            frame.render_pass_list[0].quad_list.push(DrawQuad {
                rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: res_id,
                    tex_coord_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                    nearest_neighbor: true,
                },
            });
            frame
        };

        // Create mailbox 1, submit frame using it, immediately destroy mailbox 1,
        // and request a copy so the draw must see image #1 intact.
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::CreateSharedImage {
                mailbox: Mailbox(1),
                size: Size::new(1, 1),
                format: protocol::viz::SharedImageFormat::Rgba8Premul,
                pixels: protocol::RegionBuffer::from(bytes::Bytes::from_static(&[0; 4])),
            },
        ))
        .unwrap();
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: frame_with_mailbox(1, 1),
            },
        ))
        .unwrap();
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::DestroySharedImage {
                mailbox: Mailbox(1),
            },
        ))
        .unwrap();
        assert!(copy(&tx, &copies, 1).is_some(), "first copy");
        assert!(
            made.lock().unwrap()[0].upgrade().is_some(),
            "destroyed mailbox stays alive while active frame references it"
        );

        // Replacing the active frame drops the final lease and frees GPU texture #1.
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: frame_with_mailbox(2, 1),
            },
        ))
        .unwrap();
        assert!(copy(&tx, &copies, 2).is_some(), "second copy");

        // Causal barrier on `CrGpuMain` BEFORE `Shutdown`: `ReleaseSharedImage`
        // sent when frame 1's final lease dropped is processed strictly ahead
        // of this third copy, proving GPU textures are freed live rather than
        // leaked until shutdown.
        assert!(copy(&tx, &copies, 3).is_some(), "third copy barrier");
        assert!(
            made.lock().unwrap()[0].upgrade().is_none(),
            "GPU texture must be released live once no frame references it"
        );

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();

        assert_eq!(drawn.lock().unwrap().first(), Some(&vec![1]));
        assert_eq!(drawn.lock().unwrap().last(), Some(&vec![]));
        assert!(flushed.load(Ordering::Relaxed));
    }

    /// A copy request whose draw hits `CopyFailure::NotDrawn` (hidden /
    /// occluded window) is returned to `VizCompositorThread` and answered on
    /// the next drawn frame without spinning.
    #[test]
    fn copy_request_retries_after_not_drawn_on_gpu_main() {
        let shown = Arc::new(AtomicBool::new(false));
        let drew = Arc::new(AtomicBool::new(false));

        struct ToggleRenderer {
            shown: Arc<AtomicBool>,
            drew: Arc<AtomicBool>,
        }

        impl DirectRenderer for ToggleRenderer {
            fn resize(&mut self, _: Size, _: f32) {}
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
                self.drew.store(true, Ordering::Relaxed);
            }
            fn draw_frame_and_copy(
                &mut self,
                frame: &AggregatedFrame<'_>,
            ) -> Result<CopyOutputResult, CopyFailure> {
                self.drew.store(true, Ordering::Relaxed);
                if self.shown.load(Ordering::SeqCst) {
                    Ok(CopyOutputResult::new(
                        Size::new(1, 1),
                        frame.background_color.premultiplied().to_vec(),
                    )
                    .unwrap())
                } else {
                    Err(CopyFailure::NotDrawn)
                }
            }
        }

        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let renderer = ToggleRenderer {
            shown: Arc::clone(&shown),
            drew: Arc::clone(&drew),
        };
        let (host, copies) = copies();
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            host,
            move || Ok(renderer),
        )
        .unwrap();

        let blue = Color::rgb(0, 0, 255);
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, blue),
            },
        ))
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(
            CopyOutputRequestId(1),
        )))
        .unwrap();

        // Wait for the first (skipped) draw attempt via a causal barrier,
        // confirming the copy is still unanswered and Viz is not busy-spinning.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !drew.load(Ordering::Relaxed) {
            assert!(Instant::now() < deadline, "first draw attempt never ran");
            std::thread::yield_now();
        }
        assert!(copies.try_recv().is_err(), "NotDrawn must not answer copy");

        // Now mark the window visible and trigger ForceRedraw: queued copy succeeds.
        shown.store(true, Ordering::SeqCst);
        tx.send(VizMsg::Display(DisplayMsg::ForceRedraw)).unwrap();
        let (request, copy) = copies
            .recv_timeout(Duration::from_secs(10))
            .expect("copy answered after ForceRedraw");
        assert_eq!(request, CopyOutputRequestId(1));
        assert_eq!(*copy.expect("pixels").pixels, [0, 0, 255, 255]);

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// External `VSyncSource` activates when a client wants `BeginFrame`,
    /// propagates its refresh interval (`interval_ms`, e.g. 120 Hz) into
    /// `BeginFrameArgs`, and deactivates cleanly when idle.
    #[test]
    fn external_vsync_propagates_interval_and_toggles_active_on_idle() {
        let interval_120hz = Duration::from_micros(8_333);
        let (vsync, vsync_tx, transitions) = FakeVSync::new(interval_120hz);
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread_with_vsync(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            no_host(),
            Box::new(vsync),
            || Ok(Copying),
        )
        .unwrap();

        let (bf_tx, bf_rx) = unbounded();
        let observer = begin_frames_to(move |args| {
            let _ = bf_tx.send(args);
        });
        tx.send(VizMsg::RegisterFrameSinkId(
            tab,
            ChildProcessId(1),
            observer,
        ))
        .unwrap();
        tx.send(VizMsg::FrameSink(
            tab,
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        ))
        .unwrap();

        // Wait until Viz turns VSync active.
        let deadline = Instant::now() + Duration::from_secs(5);
        while transitions.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "VSync never activated");
            std::thread::yield_now();
        }
        assert_eq!(*transitions.lock().unwrap(), vec![true]);

        // Push one 120 Hz VSync pulse and verify `BeginFrameArgs.interval_ms`.
        vsync_tx
            .send(VSyncTick::new(Instant::now(), interval_120hz))
            .unwrap();
        let args = bf_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("BeginFrame issued on VSync tick");
        assert!((args.interval_ms - 8.333).abs() < 0.001);

        // Ones that come long after the display's refresh: what is drawn for them is
        // seen at the next, not an interval from when they came. (Far apart: it may
        // be a while till this thread is on.)
        let late_tick = || {
            let now = Instant::now();
            vsync_tx
                .send(VSyncTick {
                    timestamp: now,
                    refresh: now - Duration::from_secs(40),
                    interval: Duration::from_secs(100),
                })
                .unwrap();
        };
        let answer = || {
            let msg = CompositorFrameSinkMsg::DidNotProduceFrame;
            tx.send(VizMsg::FrameSink(tab, msg)).unwrap();
        };
        let assert_seen_at_the_next = || {
            let args = bf_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("BeginFrame issued on VSync tick");
            let ahead = args.seen_at.saturating_since(TimeTicks::now());
            assert!((45..=60).contains(&ahead.as_secs()), "{ahead:?}");
        };
        answer();
        late_tick();
        assert_seen_at_the_next();
        // This one comes while the client is still at the last, and is for it once
        // it has answered.
        late_tick();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !vsync_tx.is_empty() {
            assert!(Instant::now() < deadline, "VSync tick never taken");
            std::thread::yield_now();
        }
        answer();
        assert_seen_at_the_next();

        // Client answers and stops needing frames -> VSync turns inactive.
        tx.send(VizMsg::FrameSink(
            tab,
            CompositorFrameSinkMsg::DidNotProduceFrame,
        ))
        .unwrap();
        tx.send(VizMsg::FrameSink(
            tab,
            CompositorFrameSinkMsg::SetNeedsBeginFrame(false),
        ))
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while transitions.lock().unwrap().len() < 2 {
            assert!(Instant::now() < deadline, "VSync never deactivated on idle");
            std::thread::yield_now();
        }
        assert_eq!(*transitions.lock().unwrap(), vec![true, false]);

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// Hit-test aggregation must publish the new snapshot strictly BEFORE
    /// `FrameTokenChanged` is told, even while `CrGpuMain` is still blocked on an
    /// in-flight swap (`pending_swaps == 1`). Otherwise input triggered by
    /// `FrameTokenChanged` / `VisualStateReady` (e.g. after scrolling an OOPIF
    /// into view) routes against the stale pre-scroll hit-test tree.
    #[test]
    fn hit_test_updates_before_frame_token_even_while_gpu_main_is_blocked() {
        use protocol::viz::{HitTestFlags, HitTestRegionList};

        let (entered_tx, entered_rx) = unbounded::<()>();
        let (release_tx, release_rx) = unbounded::<()>();

        struct BlockingRenderer {
            entered_tx: Sender<()>,
            release_rx: Receiver<()>,
            block_first: bool,
        }

        impl DirectRenderer for BlockingRenderer {
            fn resize(&mut self, _: Size, _: f32) {}
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
                let _ = self.entered_tx.send(());
                if self.block_first {
                    self.block_first = false;
                    let _ = self.release_rx.recv();
                }
            }
        }

        #[derive(Debug, PartialEq)]
        enum Event {
            HitTestWidth(f32),
            FrameToken(u64),
        }

        let (ev_tx, ev_rx) = unbounded::<Event>();
        let hit_ev_tx = ev_tx.clone();
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let renderer = BlockingRenderer {
            entered_tx,
            release_rx,
            block_first: true,
        };
        let hearing = Hearing::default();
        hearing.on_hit_test(move |msg| {
            if let VizHostMsg::AggregatedHitTestRegionListUpdated(regions) = msg {
                let w = regions.first().map_or(0.0, |r| r.rect.width);
                let _ = hit_ev_tx.send(Event::HitTestWidth(w));
            }
        });
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            hearing.host(),
            move || Ok(renderer),
        )
        .unwrap();

        let tok_ev_tx = ev_tx;
        hearing.on_frame_token(root, move |t, _| {
            let _ = tok_ev_tx.send(Event::FrameToken(t));
        });
        tx.send(VizMsg::RegisterFrameSinkId(root, ChildProcessId(1), deaf()))
            .unwrap();

        let frame_with_hit_width = |token: u64, width: f32| {
            let mut frame = solid_frame(token, Color::WHITE);
            frame.hit_test = Some(Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: RectF::new(0.0, 0.0, width, 100.0),
                regions: Vec::new(),
            }));
            frame
        };

        // Frame 1 enters CrGpuMain and blocks inside draw_frame.
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: frame_with_hit_width(1, 100.0),
            },
        ))
        .unwrap();
        assert_eq!(
            ev_rx.recv_timeout(Duration::from_secs(10)),
            Ok(Event::HitTestWidth(100.0))
        );
        assert_eq!(
            ev_rx.recv_timeout(Duration::from_secs(10)),
            Ok(Event::FrameToken(1))
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(10)), Ok(()));

        // While CrGpuMain is STILL blocked on Frame 1, submit Frame 2 with
        // updated hit-test bounds: HitTestRegions(200) MUST arrive strictly
        // ahead of FrameToken(2) without waiting for SwapAck.
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: frame_with_hit_width(2, 200.0),
            },
        ))
        .unwrap();
        assert_eq!(
            ev_rx.recv_timeout(Duration::from_secs(10)),
            Ok(Event::HitTestWidth(200.0)),
            "updated hit-test snapshot must arrive strictly before FrameToken(2) while CrGpuMain is blocked"
        );
        assert_eq!(
            ev_rx.recv_timeout(Duration::from_secs(10)),
            Ok(Event::FrameToken(2))
        );

        release_tx.send(()).unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// `DisplayMsg::SetBackgroundColor` is forwarded to `CrGpuMain`'s
    /// `DirectRenderer::set_background_color` in FIFO order without forcing an
    /// unnecessary full frame draw.
    #[test]
    fn set_background_color_forwards_to_gpu_main_in_order() {
        let colors = Arc::new(Mutex::new(Vec::<Color>::new()));
        let draws = Arc::new(AtomicU32::new(0));
        let (done_tx, done_rx) = unbounded::<Color>();

        struct BgRenderer {
            colors: Arc<Mutex<Vec<Color>>>,
            draws: Arc<AtomicU32>,
            done_tx: Sender<Color>,
        }

        impl DirectRenderer for BgRenderer {
            fn resize(&mut self, _: Size, _: f32) {}
            fn set_background_color(&mut self, color: Color) {
                self.colors.lock().unwrap().push(color);
                let _ = self.done_tx.send(color);
            }
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a test's count: far from wrapping"
                )]
                self.draws.fetch_add(1, Ordering::Relaxed);
            }
        }

        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let renderer = BgRenderer {
            colors: Arc::clone(&colors),
            draws: Arc::clone(&draws),
            done_tx,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            no_host(),
            move || Ok(renderer),
        )
        .unwrap();

        let light = Color::rgb(241, 243, 244);
        let dark = Color::rgb(53, 54, 58);
        tx.send(VizMsg::Display(DisplayMsg::SetBackgroundColor(light)))
            .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::SetBackgroundColor(dark)))
            .unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(light));
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(dark));

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();

        assert_eq!(*colors.lock().unwrap(), vec![light, dark]);
        assert_eq!(draws.load(Ordering::Relaxed), 0);
    }

    /// While `CrGpuMain` is still busy on an in-flight swap and a newer frame
    /// is already queued undrawn, `VizCompositorThread` must apply backpressure
    /// and pause further `BeginFrame` ticks until `SwapAck` opens capacity.
    #[test]
    fn gpu_backpressure_throttles_begin_frame_until_swap_ack() {
        let (entered_tx, entered_rx) = unbounded::<()>();
        let (release_tx, release_rx) = unbounded::<()>();

        struct SlowRenderer {
            entered_tx: Sender<()>,
            release_rx: Receiver<()>,
            block_first: bool,
        }

        impl DirectRenderer for SlowRenderer {
            fn resize(&mut self, _: Size, _: f32) {}
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
                let _ = self.entered_tx.send(());
                if self.block_first {
                    self.block_first = false;
                    let _ = self.release_rx.recv();
                }
            }
        }

        let interval = Duration::from_millis(16);
        let (vsync, vsync_tx, transitions) = FakeVSync::new(interval);
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let probe = FrameSinkId {
            client_id: 99,
            sink_id: 1,
        };
        let renderer = SlowRenderer {
            entered_tx,
            release_rx,
            block_first: true,
        };
        let hearing = Hearing::default();
        let thread = spawn_viz_compositor_thread_with_vsync(
            rx,
            VizInit {
                root_frame_sink: root,
                shared_image_limits: Default::default(),
            },
            hearing.host(),
            Box::new(vsync),
            move || Ok(renderer),
        )
        .unwrap();

        let (bf_tx, bf_rx) = unbounded::<protocol::viz::BeginFrameArgs>();
        let (tok_tx, tok_rx) = unbounded::<u64>();
        hearing.on_frame_token(root, move |t, _| {
            let _ = tok_tx.send(t);
        });
        tx.send(VizMsg::RegisterFrameSinkId(
            root,
            ChildProcessId(1),
            begin_frames_to(move |args| {
                let _ = bf_tx.send(args);
            }),
        ))
        .unwrap();
        let (probe_tx, probe_rx) = unbounded::<u64>();
        hearing.on_frame_token(probe, move |t, _| {
            let _ = probe_tx.send(t);
        });
        tx.send(VizMsg::RegisterFrameSinkId(
            probe,
            ChildProcessId(1),
            deaf(),
        ))
        .unwrap();
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        ))
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while transitions.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "VSync never activated");
            std::thread::yield_now();
        }

        // 1. VSync 1 -> BeginFrame #0 -> submit Frame 1 which blocks CrGpuMain.
        vsync_tx
            .send(VSyncTick::new(Instant::now(), interval))
            .unwrap();
        assert_eq!(
            bf_rx
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .sequence,
            0
        );
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(1, Color::rgb(255, 0, 0)),
            },
        ))
        .unwrap();
        assert_eq!(tok_rx.recv_timeout(Duration::from_secs(10)), Ok(1));
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(10)), Ok(()));

        // 2. VSync 2 while CrGpuMain is busy (`needs_draw == false`): 1-frame
        //    pipelining issues BeginFrame #1; client submits Frame 2 (now queued
        //    undrawn behind Frame 1).
        vsync_tx
            .send(VSyncTick::new(Instant::now(), interval))
            .unwrap();
        assert_eq!(
            bf_rx
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .sequence,
            1
        );
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(2, Color::rgb(0, 255, 0)),
            },
        ))
        .unwrap();
        assert_eq!(tok_rx.recv_timeout(Duration::from_secs(10)), Ok(2));

        // 3. VSync 3 while Frame 2 is STILL waiting behind blocked Frame 1:
        //    backpressure MUST suppress BeginFrame #2. Use a causal barrier
        //    (`vsync_tx` drained + non-embedded `probe` frame token) so we do
        //    not rely on wall-clock sleeps.
        vsync_tx
            .send(VSyncTick::new(Instant::now(), interval))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !vsync_tx.is_empty() {
            assert!(Instant::now() < deadline, "VSync 3 was never consumed");
            std::thread::yield_now();
        }
        tx.send(VizMsg::FrameSink(
            probe,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: solid_frame(99, Color::WHITE),
            },
        ))
        .unwrap();
        assert_eq!(probe_rx.recv_timeout(Duration::from_secs(10)), Ok(99));
        assert!(
            bf_rx.try_recv().is_err(),
            "BeginFrame #2 must be throttled while Frame 2 is queued behind blocked Frame 1"
        );

        // 4. Release Frame 1 -> SwapAck -> Frame 2 dispatches -> BeginFrame #2
        //    resumes on the next VSync (or missed catch-up).
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(10)), Ok(()));
        vsync_tx
            .send(VSyncTick::new(Instant::now(), interval))
            .unwrap();
        assert_eq!(
            bf_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("BeginFrame resumes after SwapAck")
                .sequence,
            2
        );

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }
}
