//! Dedicated workers: each its own thread (Blink's `DedicatedWorkerThread`,
//! over a `WorkerBackingThread` of its own), its own engine (an isolate, a
//! DOM), and a small event loop of its own; and the side of them of the
//! thread that made them (Blink's `DedicatedWorkerMessagingProxy`): the
//! main thread, whose page's engine starts them through
//! (`dom_api::WorkerHost`), or a worker's, whose engine starts its own (a
//! nested worker), each thread's `Workers`.
//!
//! What goes to a worker (a message, the order to stop, the browser's
//! answers, its DOM's tasks) is a task of its thread's scheduler's
//! (`WorkerScheduler`, Blink's `WorkerThreadScheduler`: the same
//! `base::sequence_manager` as the main thread's, a task at a time, the
//! earliest posted of its queues); what it sends its `Worker` (a message,
//! an error, that it closed, that its script couldn't be had) is a task of
//! the thread that made it (`Owner`: the main thread's scheduler's, or that
//! worker's), as Blink's worker posts a cross-thread task to its parent's.
//! `terminate()` stops its script at once (V8's `TerminateExecution`, from
//! the thread that made it) and its loop ends; the thread stops the
//! workers it made and waits for their threads, then lets go of its engine,
//! DOM and isolate in that order, on itself. A worker runs till it is
//! terminated, closes itself, the worker that made it ends, its document
//! goes or the renderer does (Chrome's `DedicatedWorker::
//! HasPendingActivity`): the renderer waits for the threads it made as it
//! ends, each of them for its own.
//!
//! Its script the browser loads (Chromium's `DedicatedWorkerHost` fetches
//! it, `WorkerMainScriptLoader` hands it to the worker): the thread that
//! made it tells the browser of the worker as it starts it
//! (`DedicatedWorkerCreated`), and the answer goes straight to the worker's
//! thread (`MainThreadScheduler`'s routes), which waits for it before it
//! runs anything, what its `Worker` posts meanwhile left queued.
//! `importScripts()` asks the browser itself, as a load of the worker's
//! (`FetchResource` of it), and waits for the answer (Blink's
//! `WorkerClassicScriptLoader::LoadSynchronously`), its other tasks left
//! queued. A `fetch()` goes the same way, its answer a task of the
//! worker's (Blink's `FetchManager` on the worker's thread); a blob URL the
//! worker makes the browser hears of from its thread too, and lets go of
//! as the worker goes (its `BlobURLStore`'s).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use base::memory::{self, Part};
use base::sequence_manager::{QueuePriority, SequenceManager, Spec};

use dom_api::{
    ClassicScript, EngineSettings, ScriptRunOutcome, SharedWorkerStart, WorkerEngine, WorkerError,
    WorkerStart,
};
use protocol::control_channel::BrowserSender;
use protocol::message_name::Named;
use protocol::network::{
    CredentialsMode, LoadResult, NetError, NetErrorCode, RequestDestination, RequestMode,
    ResourceRequest, ResponseTainting,
};
use protocol::renderer::{RendererHostMsg, RendererMsg, SharedWorkerInit};
use protocol::request::{RequestOwner, Responder};
use protocol::{DedicatedWorkerToken, LocalFrameToken, SharedWorkerToken, WorkerToken};

/// Constructor callback for a dedicated or shared [`WorkerEngine`].
pub type WorkerEngineMake = fn(EngineSettings, dom::WorkerKind) -> Box<dyn WorkerEngine>;

use crate::canvas_encoder::CanvasEncoder;
use crate::canvas_raster::{CanvasOf, CanvasRaster};
use crate::crypto_worker::CryptoWorker;
use crate::render_thread::SystemFontSource;
use crate::resource_timing::{AskedResource, LoadEnd, LoadTimings};
use crate::task_queue::MainThreadScheduler;
use crate::webgl::WebGlOfThread;

/// Font source configuration shared cheaply across worker threads in a
/// renderer process for lazy `OffscreenCanvas` 2D text shaping.
#[derive(Clone)]
pub(crate) struct WorkerFonts {
    test_fonts: bool,
    system_fonts: Arc<SystemFontSource>,
    accept_languages: dom::AcceptLanguages,
}

impl WorkerFonts {
    pub(crate) fn new(
        test_fonts: bool,
        system_fonts: Arc<SystemFontSource>,
        accept_languages: dom::AcceptLanguages,
    ) -> Self {
        Self {
            test_fonts,
            system_fonts,
            accept_languages,
        }
    }
}

/// Minimal `FrameLayout` installed on a worker thread: lazily creates a
/// `CanvasRaster` (with a thread only once the GPU process draws some of its canvases) and
/// a `TextContext` backed by built-in test fonts or `BrowserFontDataService`.
struct WorkerCanvasLayout {
    fonts: WorkerFonts,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    canvas_raster: CanvasRaster,
    text: Option<Option<layout::TextContext>>,
    /// What it draws WebGL with, if there is a GPU process.
    webgl: Option<WebGlOfThread>,
    /// The local root whose page's it is; none if it is a shared worker, or one of its own.
    local_root: Option<LocalFrameToken>,
}

impl WorkerCanvasLayout {
    fn new(
        fonts: WorkerFonts,
        to_browser: BrowserSender,
        scheduler: Arc<MainThreadScheduler>,
        webgl: Option<WebGlOfThread>,
        local_root: Option<LocalFrameToken>,
    ) -> Self {
        Self {
            fonts,
            to_browser,
            scheduler,
            canvas_raster: CanvasRaster::of_worker(),
            text: None,
            webgl,
            local_root,
        }
    }
}

impl dom_api::FrameLayout for WorkerCanvasLayout {
    fn shows(&mut self, _: dom::NodeId) -> bool {
        false
    }

    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}

    fn element_box(&self, _: dom::NodeId) -> Option<gfx::ElementBox> {
        None
    }

    fn client_rects(&self, _: dom::NodeId) -> Vec<gfx::RectF> {
        Vec::new()
    }

    fn viewport(&self) -> gfx::Viewport {
        gfx::Viewport {
            size: gfx::SizeF::new(0.0, 0.0),
            device_scale_factor: 1.0,
            scroll: gfx::PointF::new(0.0, 0.0),
            content_size: gfx::SizeF::new(0.0, 0.0),
        }
    }

    fn window_screen_rect(&self) -> Option<gfx::RectF> {
        None
    }

    fn screen_info(&self) -> Option<protocol::renderer::ScreenInfo> {
        None
    }

    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        None
    }

    fn element_at(&mut self, _: gfx::PointF) -> Option<dom::NodeId> {
        None
    }

    fn elements_at(&mut self, _: gfx::PointF) -> Vec<dom::NodeId> {
        Vec::new()
    }

    fn flush_canvas_data(
        &mut self,
        data: &mut canvas::CanvasData,
        settings: canvas::CanvasSettings,
        flush: canvas::CanvasFlush,
    ) {
        let raster = &mut self.canvas_raster;
        raster.draw_by(|| self.scheduler.gpu_canvases());
        let mut items = Vec::new();
        let of = CanvasOf::Offscreen;
        crate::canvas::flush_data(data, settings, flush, of, raster, &mut items);
        raster.send(items, false);
    }

    fn present_canvas_data(
        &mut self,
        data: &mut canvas::CanvasData,
        settings: canvas::CanvasSettings,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        self.flush_canvas_data(data, settings, canvas::CanvasFlush::Draw);
        self.canvas_raster.present(data.resource.as_ref()?.id(), on)
    }

    fn present_image(
        &mut self,
        image: &gfx::ImageData,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let raster = &mut self.canvas_raster;
        raster.draw_by(|| self.scheduler.gpu_canvases());
        raster.present_image(image, on)
    }

    fn lost_canvases(&self) -> Vec<Arc<canvas::CanvasResource>> {
        let lost = self.canvas_raster.lost().into_iter();
        lost.map(|(_, bitmap)| bitmap).collect()
    }

    fn release_canvases(&mut self) {
        self.canvas_raster.end_task();
    }

    fn shape_canvas_text(
        &mut self,
        text: &str,
        style: &computed_style::CanvasTextStyle,
        ink: bool,
    ) -> Option<gfx::ShapedText> {
        let text_cx = self
            .text
            .get_or_insert_with(|| {
                crate::render_thread::build_text_context(
                    self.fonts.test_fonts,
                    &self.fonts.system_fonts,
                    self.fonts.accept_languages,
                    &self.to_browser,
                    &self.scheduler,
                )
            })
            .as_mut()?;
        let mut shaped = layout::shape_canvas_text(text_cx, text, style);
        if ink {
            shaped.ink = text_cx.ink_bounds(&shaped.runs);
        }
        Some(shaped)
    }

    fn image_bitmap(
        &mut self,
        source: canvas::bitmap::ImageBitmapSourceData,
        options: canvas::bitmap::ImageBitmapOptions,
    ) -> Option<canvas::bitmap::ImageBitmapData> {
        crate::canvas_encoder::build_image_bitmap(source, options)
    }

    fn create_webgl_context(
        &mut self,
        wanted: webgl::Wanted,
    ) -> Result<(Box<dyn webgl::Gpu>, webgl::Created), webgl::NoContext> {
        let webgl = self.webgl.as_ref();
        let webgl = webgl.ok_or(webgl::NoContext::NoGpu)?;
        let (context, created) = webgl.create(wanted, self.local_root)?;
        let context = context.with_canvases(self.scheduler.gpu_canvases());
        Ok((Box::new(context), created))
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// What a worker sends its `Worker`, as a task of the thread that made it.
pub(crate) enum WorkerEvent {
    Message(dom::SerializedMessage),
    /// What its script threw and its `onerror` didn't cancel.
    Error(WorkerError),
    /// It closed itself (`close()`): no more of it.
    Closed,
    /// Its script couldn't be had, or didn't parse (HTML's: an `error`
    /// event at its `Worker`): it ran nothing.
    ScriptFailed,
    /// What its creator's policies found at a redirect of its script (by
    /// the browser, which follows them), before it ran or failed: told as
    /// of its `Worker`'s realm.
    CspViolations(Vec<site::csp::Violation>),
    /// Loads of its script, or of its graph's static imports, that ended:
    /// for the `performance` of its `Worker`'s realm, before what its script
    /// sends.
    LoadsEnded(Vec<dom::EndedLoad>),
}

/// A task of a worker's thread.
pub(crate) enum WorkerTask {
    /// A message from its `Worker`.
    Message(dom::SerializedMessage),
    /// A newly connected client's `MessagePort` for a `SharedWorker`.
    Connect(dom::PortEnd),
    /// Terminated: its loop ends.
    Stop,
    /// What the browser answers it: its main script
    /// (`RendererMsg::DedicatedWorkerScript`), or a load's response or
    /// redirect. Boxed: much bigger than the others, and rare.
    Browser(Box<RendererMsg>),
    /// From another thread: its DOM's message ports may have messages
    /// (`dom::PortWaker`), numbered as the task ends.
    PortMessages,
    /// Barrier task posted by `PortBridge` when `PortClosed` carries a
    /// non-zero `retire_epoch`; dropping the handle signals this worker has
    /// finished any in-flight task that could name retired ports.
    PortEpochBarrier(Arc<crate::port_bridge::PortEpochBarrier>),
    /// From any thread: its engine has platform tasks of a priority ready
    /// (V8's foreground tasks), in the queue of that priority.
    PlatformTasks(dom_api::PlatformTaskPriority),
    /// Its DOM's task numbered so (`dom::TaskWaker`): its token.
    DomTask { number: u64 },
    /// From the shared `CanvasEncoder` thread: encoded bytes for a worker's
    /// `OffscreenCanvas.convertToBlob()` call (`None` on encoding failure).
    CanvasEncoded { id: u64, file: Option<Vec<u8>> },
    /// From the shared `CanvasEncoder` thread: finished `createImageBitmap()`
    /// job `id` (`None` on decode/resize failure).
    ImageBitmapReady {
        id: u64,
        bitmap: Option<Box<canvas::bitmap::ImageBitmapData>>,
    },
    /// From the shared `CryptoWorker` thread: finished `SubtleCrypto` job `id`.
    CryptoReady {
        id: u64,
        outcome: Box<dom::CryptoOutcome>,
    },
    /// From the owning local root's compositor `ProxyImpl`: a `BeginFrame`
    /// tick carrying the compositor-captured instant shared across observers.
    BeginFrame { frame_time: std::time::Instant },
    /// From the IO thread, or whoever draws WebGL: a context of the worker's is lost, or
    /// there may be room for one (`WorkerEngine::webgl_news`).
    WebGlNews,
    /// The GPU process lost the canvases that it drew (`WorkerEngine::canvases_lost`).
    CanvasesLost,
    /// What the worker it made numbered `id` sends its `Worker`. Boxed, as
    /// `Browser`.
    Child { id: u64, event: Box<WorkerEvent> },
    /// A streaming `XMLHttpRequest` response `data_pipe` became readable or
    /// closed (`Consumer::watch`).
    XhrBody { request_id: u64 },
    /// A streaming remote `Blob` `ipc::data_pipe` became readable or closed.
    BlobPipeReadable { read_id: u64 },
    /// A pull-driven streaming `fetch()` `ipc::data_pipe` became readable or closed.
    FetchStreamReadable { stream_id: u64 },
    /// Releases the shared 64 KiB keepalive quota reserved for `fetch_id` after
    /// a streaming worker `fetch()` pipe was cancelled before `ResourceComplete`.
    KeepaliveFinished { fetch_id: u64 },
    /// Synthetic local `WebSocket` failure events buffered during a DOM call.
    WebSocketLocalEvents,
    /// A streaming `EventSource` `ipc::data_pipe` became readable or closed.
    EventSourceReadable { connection_id: u64 },
    /// Synthetic local `EventSource` completion events buffered during a DOM call.
    EventSourceLocalEvents,
    /// Decoded `BroadcastChannel` message targeting a channel in this worker.
    BroadcastChannel(crate::broadcast_channel::DeliveredBroadcast),
}

impl WorkerTask {
    /// The queue it goes to.
    fn queue(&self) -> WorkerQueue {
        match self {
            Self::Stop => WorkerQueue::Control,
            Self::Message(_) | Self::Connect(_) | Self::Child { .. } => WorkerQueue::Owner,
            Self::Browser(_)
            | Self::XhrBody { .. }
            | Self::BlobPipeReadable { .. }
            | Self::FetchStreamReadable { .. }
            | Self::KeepaliveFinished { .. }
            | Self::WebSocketLocalEvents
            | Self::EventSourceReadable { .. }
            | Self::EventSourceLocalEvents
            | Self::BroadcastChannel(_)
            | Self::PortEpochBarrier(_) => WorkerQueue::Browser,
            Self::DomTask { .. } => WorkerQueue::Dom,
            Self::PortMessages
            | Self::CanvasEncoded { .. }
            | Self::ImageBitmapReady { .. }
            | Self::CryptoReady { .. }
            | Self::BeginFrame { .. }
            | Self::WebGlNews
            | Self::CanvasesLost
            | Self::PlatformTasks(dom_api::PlatformTaskPriority::Normal) => WorkerQueue::Internal,
            Self::PlatformTasks(dom_api::PlatformTaskPriority::Low) => {
                WorkerQueue::LowPriorityPlatform
            }
        }
    }
}

/// A worker's thread's task queues (Blink's `WorkerThreadScheduler`, its
/// task queues by type), each in the order posted, of the same priority
/// but the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerQueue {
    /// Being terminated.
    Control,
    /// What its `Worker` posts it, and what the workers it made send
    /// theirs (Blink posts both to the posted message task source).
    Owner,
    /// The browser's answers: its main script, its loads'.
    Browser,
    /// Its DOM's tasks: timers, element tasks, messages.
    Dom,
    /// Its own work: its engine's platform tasks, its ports' messages from
    /// other threads to number.
    Internal,
    /// Its engine's platform tasks that are to run once nothing else is
    /// due (Blink's worker scheduler's `V8UserVisibleTaskRunner` and
    /// `V8BestEffortTaskRunner`, in one): of a lower priority than the
    /// others, as the main thread's.
    LowPriorityPlatform,
}

/// A worker's queues as `base::sequence_manager` takes them.
pub(crate) struct WorkerSpec;

impl Spec for WorkerSpec {
    type Queue = WorkerQueue;
    type Task = WorkerTask;
    type Reply = ();
    type Extra = ();

    const QUEUES: &'static [WorkerQueue] = &[
        WorkerQueue::Control,
        WorkerQueue::Owner,
        WorkerQueue::Browser,
        WorkerQueue::Dom,
        WorkerQueue::Internal,
        WorkerQueue::LowPriorityPlatform,
    ];

    fn index(queue: WorkerQueue) -> usize {
        queue as usize
    }

    fn priority(queue: WorkerQueue) -> QueuePriority {
        match queue {
            WorkerQueue::LowPriorityPlatform => QueuePriority::Low,
            WorkerQueue::Control
            | WorkerQueue::Owner
            | WorkerQueue::Browser
            | WorkerQueue::Dom
            | WorkerQueue::Internal => QueuePriority::Normal,
        }
    }
}

/// A worker's thread's scheduler: any thread posts, its thread takes.
pub(crate) type WorkerScheduler = SequenceManager<WorkerSpec>;

/// Posts `task` to the worker whose scheduler `tasks` is, in its queue;
/// dropped once its thread has gone.
pub(crate) fn post_task(tasks: &WorkerScheduler, task: WorkerTask) {
    if tasks.post(task.queue(), task).is_err() {
        // Worker thread already exited; task is dropped.
    }
}

/// What wakes the worker whose scheduler `tasks` is for its engine's
/// platform tasks of a priority, as V8 posts them, from any thread: one
/// task in the queue of that priority while none waits there for those
/// ready (`posted`, cleared as the thread takes it), one as each delayed
/// one is due (as the main thread's).
fn platform_task_waker(
    tasks: &Arc<WorkerScheduler>,
    posted: &Arc<crate::task_queue::PlatformTasksPosted>,
) -> dom_api::PlatformTaskWaker {
    let tasks = Arc::downgrade(tasks);
    let posted = posted.clone();
    Arc::new(move |priority, at| {
        let Some(tasks) = tasks.upgrade() else {
            return;
        };
        let task = WorkerTask::PlatformTasks(priority);
        match at {
            Some(at) => {
                if tasks.post_at(task.queue(), task, at).is_err() {
                    // Worker thread already exited; delayed task is dropped.
                }
            }
            None => {
                if !posted.of(priority).swap(true, Ordering::AcqRel) {
                    post_task(&tasks, task);
                }
            }
        }
    })
}

/// The thread that made a worker, which hears from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// The main thread: a task of its scheduler's.
    Main,
    /// The worker identified by `WorkerToken`: a task in its channel (through
    /// the scheduler's routes: none once it is no more).
    Worker(WorkerToken),
    /// A browser-owned `SharedWorker`: has no single owner thread (`postMessage`
    /// and runtime error propagation do not apply).
    Shared,
}

impl Owner {
    /// `event` of the worker `id` to this thread.
    fn post(self, scheduler: &MainThreadScheduler, id: u64, event: WorkerEvent) {
        match self {
            Self::Main => scheduler.post_worker(id, event),
            Self::Worker(owner) => scheduler.send_worker_task(
                owner,
                WorkerTask::Child {
                    id,
                    event: Box::new(event),
                },
            ),
            Self::Shared => {}
        }
    }
}

/// What a worker's thread and the main thread share: whether it is to stop,
/// and what stops its script (its engine's, once the thread made it).
#[derive(Default)]
struct Shared {
    stopping: AtomicBool,
    terminator: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Shared {
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Stops it: its script (if it runs now), and its loop as it next
    /// looks.
    fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        let terminator = self
            .terminator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(terminate) = terminator.as_ref() {
            terminate();
        }
    }
}

/// A worker's, on the main thread: what goes to it, and what it shares.
struct Running {
    token: DedicatedWorkerToken,
    tasks: Arc<WorkerScheduler>,
    shared: Arc<Shared>,
}

/// The dedicated workers a thread made, on it: its engine starts and stops
/// them through it (`host`); the thread hears from them, and ends them as
/// their documents go (the main thread's) and as it does.
pub(crate) struct Workers {
    /// What makes a worker's engine (on its thread); none: workers can't
    /// be made.
    engine: Option<WorkerEngineMake>,
    settings: EngineSettings,
    /// The browser's user agent string and whether automation controls it,
    /// for each worker's `navigator` (as the page's is told).
    agent: Agent,
    /// Font configuration passed to each spawned worker for lazy canvas text.
    fonts: WorkerFonts,
    /// Process-wide lazy background encoder shared by `toBlob` and
    /// `OffscreenCanvas.convertToBlob`.
    canvas_encoder: Arc<CanvasEncoder>,
    crypto_worker: Arc<CryptoWorker>,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    scheduler: Arc<MainThreadScheduler>,
    /// The browser's end: told of each worker as it starts and goes; what
    /// a worker's thread asks of it goes there too.
    to_browser: BrowserSender,
    /// The thread they are of, which hears from them.
    home: Owner,
    /// The loaders their loads go through: their creators'.
    loaders: WorkerLoaders,
    /// Maps each committed document `loader` in this renderer to its owning
    /// `LocalFrameToken` so `new SharedWorker()` stamps `ConnectSharedWorker`
    /// with the right local root (populated on the main thread only).
    loader_roots: Rc<RefCell<HashMap<u64, LocalFrameToken>>>,
    /// Owning `LocalFrameToken` inherited by a nested dedicated worker's child
    /// registry (`None` on the main thread, which resolves via `loader_roots`,
    /// and `None` inside `SharedWorker`, which has no browsing context).
    inherited_local_root: Cell<Option<LocalFrameToken>>,
    /// Handle to the renderer's shared compositor thread so dedicated workers
    /// can subscribe directly to their owning local root's `BeginFrame` ticks.
    begin_frame: RefCell<Option<compositor::BeginFrameRegistrar>>,
    /// Main-thread `BlobUrls` registry, flushed selectively ahead of
    /// `ConnectSharedWorker` for `blob:` URLs revoked earlier in the same task.
    blob_urls: RefCell<Option<crate::loader::BlobUrls>>,
    running: RefCell<HashMap<u64, Running>>,
    /// The `SharedWorker` connections waiting for the browser's answer
    /// (`SharedWorkerConnected` or `SharedWorkerError`), by the request's
    /// number (the client object's): the local root each is of, which
    /// forgets them as it goes (main thread only).
    connecting: RefCell<HashMap<u64, LocalFrameToken>>,
    /// The workers' threads, joined as the renderer goes (each ends soon
    /// after it is stopped).
    threads: RefCell<Vec<JoinHandle<()>>>,
}

impl Workers {
    #[expect(
        clippy::too_many_arguments,
        reason = "worker registry carries shared renderer handles for spawning worker threads"
    )]
    pub(crate) fn new(
        engine: Option<WorkerEngineMake>,
        settings: EngineSettings,
        agent: Agent,
        fonts: WorkerFonts,
        canvas_encoder: Arc<CanvasEncoder>,
        crypto_worker: Arc<CryptoWorker>,
        blob_transport: Arc<crate::blob::RendererBlobTransport>,
        scheduler: Arc<MainThreadScheduler>,
        to_browser: BrowserSender,
        home: Owner,
        loaders: WorkerLoaders,
    ) -> Self {
        Self {
            engine,
            settings,
            agent,
            fonts,
            canvas_encoder,
            crypto_worker,
            blob_transport,
            scheduler,
            to_browser,
            home,
            loaders,
            loader_roots: Rc::new(RefCell::new(HashMap::new())),
            inherited_local_root: Cell::new(None),
            begin_frame: RefCell::new(None),
            blob_urls: RefCell::new(None),
            running: RefCell::new(HashMap::new()),
            connecting: RefCell::new(HashMap::new()),
            threads: RefCell::new(Vec::new()),
        }
    }

    /// Whether `SharedWorker` connection `id` waits for the browser's
    /// answer.
    pub(crate) fn connecting(&self, id: u64) -> bool {
        self.connecting.borrow().contains_key(&id)
    }

    /// `SharedWorker` connection `id` got its answer.
    pub(crate) fn connected(&self, id: u64) {
        self.connecting.borrow_mut().remove(&id);
    }

    /// Returns a shared handle to the main thread's `loader -> local_root` map
    /// (for synchronous `window.open()` initial loaders).
    pub(crate) fn loader_roots(&self) -> Rc<RefCell<HashMap<u64, LocalFrameToken>>> {
        self.loader_roots.clone()
    }

    /// Records that `loader` belongs to `local_root`.
    pub(crate) fn record_loader_root(&self, loader: u64, local_root: LocalFrameToken) {
        self.loader_roots.borrow_mut().insert(loader, local_root);
    }

    /// Installs the renderer's shared compositor [`BeginFrameRegistrar`] once
    /// the compositor thread has been spawned on the main thread.
    pub(crate) fn set_begin_frame_registrar(&self, registrar: compositor::BeginFrameRegistrar) {
        *self.begin_frame.borrow_mut() = Some(registrar);
    }

    /// Installs the inherited `(local_root, registrar)` pair on a dedicated
    /// worker's child registry so nested dedicated workers receive the same
    /// local root's `BeginFrame` stream.
    fn set_inherited_begin_frame(
        &self,
        local_root: LocalFrameToken,
        registrar: compositor::BeginFrameRegistrar,
    ) {
        self.inherited_local_root.set(Some(local_root));
        *self.begin_frame.borrow_mut() = Some(registrar);
    }

    /// Attaches the main thread's [`BlobUrls`](crate::loader::BlobUrls) table
    /// so same-task `revokeObjectURL` calls flush before `ConnectSharedWorker`.
    pub(crate) fn set_blob_urls(&self, blob_urls: crate::loader::BlobUrls) {
        *self.blob_urls.borrow_mut() = Some(blob_urls);
    }

    /// Removes loader mappings belonging to a destroyed `local_root`, and
    /// its `SharedWorker` connections waiting (the browser forgets them
    /// with it).
    pub(crate) fn forget_local_root_loaders(&self, local_root: LocalFrameToken) {
        self.loader_roots
            .borrow_mut()
            .retain(|_, root| *root != local_root);
        self.connecting
            .borrow_mut()
            .retain(|_, root| *root != local_root);
    }

    /// Their thread's engine's host of them: an `Rc` of the same, as the
    /// thread needs them too (to end them as their documents go and as it
    /// does).
    pub(crate) fn host(self: &Rc<Self>) -> Box<dyn dom_api::WorkerHost> {
        Box::new(WorkersHost(self.clone()))
    }

    /// Worker `id` is no more (terminated, closed, its script not had):
    /// what goes to it is dropped.
    pub(crate) fn forget(&self, id: u64) {
        let gone = self.running.borrow_mut().remove(&id);
        if let Some(worker) = gone {
            self.gone(worker.token);
        }
    }

    /// Stops worker `id`: its script at once, its loop as it next looks.
    pub(crate) fn terminate(&self, id: u64) {
        let gone = self.running.borrow_mut().remove(&id);
        if let Some(worker) = gone {
            worker.shared.stop();
            post_task(&worker.tasks, WorkerTask::Stop);
            self.gone(worker.token);
        }
    }

    /// What the browser sends worker `token` is dropped from now on, and the
    /// browser closes its loads and lets none more through.
    fn gone(&self, token: DedicatedWorkerToken) {
        self.scheduler
            .remove_worker_route(WorkerToken::Dedicated(token));
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::DedicatedWorkerGone { worker: token });
    }

    /// Stops every worker (their engine goes with its documents).
    pub(crate) fn terminate_running(&self) {
        let ids: Vec<u64> = self.running.borrow().keys().copied().collect();
        for id in ids {
            self.terminate(id);
        }
    }

    /// Stops every worker, and waits for their threads to end: the
    /// renderer goes.
    pub(crate) fn terminate_all(&self) {
        self.terminate_running();
        for thread in self.threads.borrow_mut().drain(..) {
            drop(thread.join());
        }
    }

    fn start(&self, start: WorkerStart) -> u64 {
        // Local ID for the JS `Worker` object; the browser and thread routes
        // identify the worker by its unguessable 128-bit `DedicatedWorkerToken`.
        let id = self.scheduler.next_worker_id();
        let Some(engine) = self.engine else {
            // No engine for workers: as a script that couldn't be had.
            self.home
                .post(&self.scheduler, id, WorkerEvent::ScriptFailed);
            return id;
        };
        let Some(request) = script_request(&start) else {
            self.home
                .post(&self.scheduler, id, WorkerEvent::ScriptFailed);
            return id;
        };
        let Some(loader) = self.loaders.of(&start) else {
            self.home
                .post(&self.scheduler, id, WorkerEvent::ScriptFailed);
            return id;
        };
        let token = MainThreadScheduler::new_dedicated_worker_token();
        let script_load = self.scheduler.next_request_id();
        let parent_worker = match self.home {
            Owner::Main | Owner::Shared => None,
            Owner::Worker(parent) => Some(parent),
        };
        let tasks = Arc::new(WorkerScheduler::default());
        let shared = Arc::new(Shared::default());
        let begin_frame = self.begin_frame.borrow().as_ref().and_then(|registrar| {
            let local_root = self
                .inherited_local_root
                .get()
                .or_else(|| self.loader_roots.borrow().get(&loader).copied())?;
            Some((local_root, registrar.clone()))
        });
        // Its time origin (Blink's `WorkerThread` takes it as it is made).
        let time_origin = std::time::Instant::now();
        let script_asked =
            AskedResource::of(None, start.url.as_str(), dom::ResourceInitiator::Other);
        let thread = std::thread::Builder::new()
            .name("DedicatedWorker thread".into())
            .spawn({
                let shared = shared.clone();
                let scheduler = self.scheduler.clone();
                let settings = self.settings;
                let agent = self.agent.clone();
                let fonts = self.fonts.clone();
                let canvas_encoder = self.canvas_encoder.clone();
                let crypto_worker = self.crypto_worker.clone();
                let blob_transport = self.blob_transport.clone();
                let to_browser = self.to_browser.clone();
                let owner = self.home;
                let tasks = tasks.clone();
                move || {
                    let _part = memory::part(Part::Script);
                    run(WorkerThread {
                        id,
                        token,
                        script_load,
                        script_asked,
                        start,
                        time_origin,
                        agent,
                        fonts,
                        canvas_encoder,
                        crypto_worker,
                        blob_transport,
                        make: engine,
                        settings,
                        tasks,
                        shared,
                        to_browser,
                        scheduler,
                        owner,
                        loader,
                        begin_frame,
                    });
                }
            });
        match thread {
            Ok(thread) => {
                self.threads.borrow_mut().push(thread);
                // Its route there before the browser can answer.
                self.scheduler
                    .add_worker_route(WorkerToken::Dedicated(token), tasks.clone());
                let sent = self
                    .to_browser
                    .send(RendererHostMsg::DedicatedWorkerCreated {
                        request_id: script_load,
                        worker: token,
                        parent_worker,
                        loader,
                        request,
                    });
                // Not sent: its thread waits for its script, which fails
                // as one the browser said failed.
                if let Err(error) = sent {
                    post_task(
                        &tasks,
                        WorkerTask::Browser(Box::new(RendererMsg::RequestFailed {
                            id: script_load,
                            worker: Some(WorkerToken::Dedicated(token)),
                            reason: error.into(),
                        })),
                    );
                }
                self.running.borrow_mut().insert(
                    id,
                    Running {
                        token,
                        tasks,
                        shared,
                    },
                );
            }
            Err(error) => {
                tracing::warn!(%error, "no thread for a worker");
                self.home
                    .post(&self.scheduler, id, WorkerEvent::ScriptFailed);
            }
        }
        id
    }

    fn post(&self, id: u64, message: dom::SerializedMessage) {
        if let Some(worker) = self.running.borrow().get(&id) {
            post_task(&worker.tasks, WorkerTask::Message(message));
        }
    }

    fn start_shared(&self, start: SharedWorkerStart) -> Option<u64> {
        if self.home != Owner::Main {
            return None;
        }
        let loader = start.owner_loader.filter(|&loader| loader != 0)?;
        let local_root = self.loader_roots.borrow().get(&loader).copied()?;
        if start.url.scheme() == "blob"
            && let Some(blob_urls) = self.blob_urls.borrow().as_ref()
        {
            blob_urls.flush_revoked_url(&start.url);
        }
        let Ok(url) = protocol::BoundedUrl::try_new(start.url.as_str()) else {
            return Some(self.connection_refused(local_root));
        };
        let bridge = self.scheduler.port_bridge()?;
        // Export writes `ExportPort` on the same control channel strictly
        // before `ConnectSharedWorker`.
        let port = dom_api::PortBridge::export(bridge.as_ref(), start.port);
        let client_id = self.scheduler.next_request_id();
        let earlier = self.connecting.borrow_mut().insert(client_id, local_root);
        debug_assert!(earlier.is_none(), "request {client_id} sent twice");
        let sent = self
            .to_browser
            .bound(local_root)
            .send(RendererHostMsg::ConnectSharedWorker {
                loader,
                client_id,
                url,
                name: start.name,
                module: start.module,
                credentials: crate::loader::script_credentials(start.credentials),
                port,
            });
        // Not sent: it fails in a task of its own, as the browser's
        // `SharedWorkerError` would come (the object isn't made yet).
        if let Err(error) = sent {
            self.scheduler
                .post_not_sent(Some(local_root), client_id, error);
        }
        Some(client_id)
    }
}

impl Workers {
    /// A `SharedWorker` its creator's policies refused, never asked of the
    /// browser: its connection fails as one the browser failed would.
    /// None where `start_shared` makes none.
    fn refuse_shared(&self, start: &SharedWorkerStart) -> Option<u64> {
        if self.home != Owner::Main {
            return None;
        }
        let loader = start.owner_loader.filter(|&loader| loader != 0)?;
        let local_root = self.loader_roots.borrow().get(&loader).copied()?;
        Some(self.connection_refused(local_root))
    }

    /// A connection of `local_root`'s that fails in a task of its own, as
    /// the browser's `SharedWorkerError` would come (the object isn't made
    /// yet): its client handle id.
    fn connection_refused(&self, local_root: protocol::LocalFrameToken) -> u64 {
        let client_id = self.scheduler.next_request_id();
        let earlier = self.connecting.borrow_mut().insert(client_id, local_root);
        debug_assert!(earlier.is_none(), "request {client_id} sent twice");
        self.scheduler.post_not_sent(
            Some(local_root),
            client_id,
            protocol::control_channel::SendError::Refused,
        );
        client_id
    }
}

struct RunningShared {
    tasks: Arc<WorkerScheduler>,
    shared: Arc<Shared>,
}

/// Browser-owned `SharedWorker` threads hosted inside this renderer process,
/// independent of any `LocalRoot`.
pub(crate) struct SharedWorkers {
    engine: Option<WorkerEngineMake>,
    settings: EngineSettings,
    agent: Agent,
    fonts: WorkerFonts,
    canvas_encoder: Arc<CanvasEncoder>,
    crypto_worker: Arc<CryptoWorker>,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    scheduler: Arc<MainThreadScheduler>,
    to_browser: BrowserSender,
    running: HashMap<SharedWorkerToken, RunningShared>,
    threads: Vec<JoinHandle<()>>,
}

impl SharedWorkers {
    #[expect(
        clippy::too_many_arguments,
        reason = "shared worker registry carries shared renderer handles for spawning worker threads"
    )]
    pub(crate) fn new(
        engine: Option<WorkerEngineMake>,
        settings: EngineSettings,
        agent: Agent,
        fonts: WorkerFonts,
        canvas_encoder: Arc<CanvasEncoder>,
        crypto_worker: Arc<CryptoWorker>,
        blob_transport: Arc<crate::blob::RendererBlobTransport>,
        scheduler: Arc<MainThreadScheduler>,
        to_browser: BrowserSender,
    ) -> Self {
        Self {
            engine,
            settings,
            agent,
            fonts,
            canvas_encoder,
            crypto_worker,
            blob_transport,
            scheduler,
            to_browser,
            running: HashMap::new(),
            threads: Vec::new(),
        }
    }

    /// Launches a classic `SharedWorker` thread for `init`.
    pub(crate) fn create(&mut self, init: SharedWorkerInit) {
        self.reap_finished();
        let token = init.worker;
        let mut start = StartAnswer(Some(Responder::new(
            self.to_browser.clone(),
            init.browser_request_id,
            RequestOwner::Ui,
        )));
        let Some(engine) = self.engine else {
            start.tell(
                &self.to_browser,
                RendererHostMsg::SharedWorkerScriptFailed { worker: token },
            );
            return;
        };
        if self.running.contains_key(&token) {
            // Started already: that start's answer is this one's.
            if let Some(answer) = start.0.take() {
                answer.forget();
            }
            return;
        }
        let tasks = Arc::new(WorkerScheduler::default());
        let shared = Arc::new(Shared::default());
        let time_origin = std::time::Instant::now();
        // Register the route before spawning so any early responses or
        // `SharedWorkerConnect` handoffs find the scheduler immediately.
        self.scheduler
            .add_worker_route(WorkerToken::Shared(token), tasks.clone());
        let thread = std::thread::Builder::new()
            .name("SharedWorker thread".into())
            .spawn({
                let tasks = tasks.clone();
                let shared = shared.clone();
                let scheduler = self.scheduler.clone();
                let to_browser = self.to_browser.clone();
                let settings = self.settings;
                let agent = self.agent.clone();
                let fonts = self.fonts.clone();
                let canvas_encoder = self.canvas_encoder.clone();
                let crypto_worker = self.crypto_worker.clone();
                let blob_transport = self.blob_transport.clone();
                move || {
                    let _part = memory::part(Part::Script);
                    run_shared(SharedWorkerThread {
                        token,
                        init,
                        time_origin,
                        agent,
                        fonts,
                        canvas_encoder,
                        crypto_worker,
                        blob_transport,
                        make: engine,
                        settings,
                        tasks,
                        shared,
                        to_browser,
                        scheduler,
                        start,
                    });
                }
            });
        match thread {
            Ok(thread) => {
                self.threads.push(thread);
                self.running.insert(token, RunningShared { tasks, shared });
            }
            Err(error) => {
                // The closure, and the start's answer with it, went with
                // the error: the browser hears the request failed, as if
                // the script had.
                tracing::warn!(%error, "no thread for a shared worker");
                self.scheduler
                    .remove_worker_route(WorkerToken::Shared(token));
            }
        }
    }

    /// Delivers a `SharedWorkerConnect` port that arrived on the main thread's
    /// fallback queue; dropping `port` if `worker` is no longer running causes
    /// `PortBridge` to send `ClosePort`.
    pub(crate) fn connect(&self, worker: SharedWorkerToken, port: dom::PortEnd) {
        if let Err(port) = self.scheduler.try_send_worker_connect(worker, port) {
            drop(port);
        }
    }

    /// Stops `worker` immediately when commanded by the browser
    /// (`RendererMsg::TerminateSharedWorker`).
    pub(crate) fn terminate(&mut self, worker: SharedWorkerToken) {
        if let Some(running) = self.running.remove(&worker) {
            running.shared.stop();
            post_task(&running.tasks, WorkerTask::Stop);
            self.scheduler
                .remove_worker_route(WorkerToken::Shared(worker));
        }
        self.reap_finished();
    }

    /// Stops and joins every shared worker thread hosted in this renderer.
    pub(crate) fn terminate_all(&mut self) {
        let tokens: Vec<SharedWorkerToken> = self.running.keys().copied().collect();
        for token in tokens {
            if let Some(running) = self.running.remove(&token) {
                running.shared.stop();
                post_task(&running.tasks, WorkerTask::Stop);
                self.scheduler
                    .remove_worker_route(WorkerToken::Shared(token));
            }
        }
        for thread in self.threads.drain(..) {
            drop(thread.join());
        }
    }

    fn reap_finished(&mut self) {
        let mut i = 0;
        while i < self.threads.len() {
            if self.threads[i].is_finished() {
                drop(self.threads.swap_remove(i).join());
            } else {
                i = i.saturating_add(1);
            }
        }
    }
}

/// The loaders of the workers a thread makes: the main thread's, their
/// documents' (the engine gives each, `WorkerStart::owner_loader`); a
/// worker's, its own.
pub(crate) enum WorkerLoaders {
    Documents,
    Worker(u64),
}

impl WorkerLoaders {
    /// The loader of a worker `start` makes: its owner document's, or the
    /// worker's that made it. `None` for a document the browser gave no
    /// loader to so the renderer fails the worker locally without sending
    /// `loader: 0`.
    fn of(&self, start: &WorkerStart) -> Option<u64> {
        match self {
            Self::Documents => start.owner_loader.filter(|&loader| loader != 0),
            Self::Worker(loader) => Some(*loader),
        }
    }
}

/// A thread's engine's host of the workers it makes (`Workers::host`).
struct WorkersHost(Rc<Workers>);

impl dom_api::WorkerHost for WorkersHost {
    fn start_worker(&self, start: WorkerStart) -> u64 {
        self.0.start(start)
    }

    /// As a script that couldn't be had: its `error` after what its home
    /// has queued.
    fn refuse_worker(&self) -> u64 {
        let id = self.0.scheduler.next_worker_id();
        self.0
            .home
            .post(&self.0.scheduler, id, WorkerEvent::ScriptFailed);
        id
    }

    fn start_shared_worker(&self, start: SharedWorkerStart) -> Option<u64> {
        self.0.start_shared(start)
    }

    fn refuse_shared_worker(&self, start: SharedWorkerStart) -> Option<u64> {
        self.0.refuse_shared(&start)
    }

    fn post_to_worker(&self, id: u64, message: dom::SerializedMessage) {
        self.0.post(id, message);
    }

    fn terminate_worker(&self, id: u64) {
        self.0.terminate(id);
    }
}

/// A worker's global's host, on its thread: what it sends goes to the
/// thread that made it for its `Worker`, what it loads to the browser.
struct GlobalHost {
    id: u64,
    token: WorkerToken,
    owner: Owner,
    scheduler: Arc<MainThreadScheduler>,
    to_browser: BrowserSender,
    /// Its thread's scheduler, which it waits on for a load.
    tasks: Arc<WorkerScheduler>,
    /// Its origin, serialized: its loads' initiator.
    origin: String,
    /// The loader its loads go through, its creator's.
    loader: u64,
    /// The origin of the realm that made it, serialized: its module
    /// worker's graph's loads' (HTML's outside settings).
    owner_origin: String,
    /// This worker's final script URL when HTTP(S) and non-opaque: candidate
    /// referrer for `importScripts()` and fallback for module fetches without
    /// a referencing script URL.
    script_url: Option<String>,
    /// Referrer policy of the outside settings object that created this
    /// worker, used as the fallback for static module-graph descendants
    /// (`outside == true`).
    owner_referrer_policy: protocol::network::ReferrerPolicy,
    /// Its `fetch()`es on their way: each one's number by its request id.
    /// Shared with its loop, which hands their answers to its engine.
    fetches: Rc<RefCell<HashMap<u64, WorkerFetch>>>,
    /// Active streaming `XMLHttpRequest` pipes on this worker thread.
    xhr_streams: Rc<RefCell<HashMap<u64, WorkerXhrStream>>>,
    /// Its modules on their way, by request id (the module map's numbers
    /// for them), shared with its loop as `fetches`.
    module_fetches: Rc<RefCell<HashMap<u64, ModuleFetch>>>,
    /// Its global's Content Security Policies, which the redirects of the
    /// loads it waits for are asked of (its DOM's, which it can't reach
    /// from inside a call of its engine's). Shared with its global, which
    /// has them for its life.
    content_security_policies: Arc<[site::csp::Policy]>,
    /// Whether this worker prohibits mixed security contexts, checked on
    /// redirects of synchronous loads (`importScripts`, sync XHR).
    prohibits_mixed_security_contexts: bool,
    /// Effective `InsecureRequestPolicy` (`upgrade-insecure-requests` /
    /// `block-all-mixed-content`) of this worker's global.
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Its creator's, which its module worker's static imports are asked
    /// of; shared with its loop, which asks them of their redirects.
    outside_csp: Rc<OutsideCsp>,
    /// What its `performance` tells of the loads it asks for, and its
    /// creator's of its graph's static imports; shared with its loop.
    loads: LoadTimings,
    outside_loads: OutsideLoads,
    /// The blob URLs it registered and hasn't revoked.
    blob_urls: RefCell<HashSet<String>>,
    /// Set by `close()`: its loop ends after the task that closed it.
    closing: Rc<Cell<bool>>,
    shared: Arc<Shared>,
}

/// What a module worker's graph's static imports are asked of (HTML's
/// outside settings, its creator's; Blink's `OutsideSettingsCSPDelegate`):
/// its creator's Content Security Policies (`worker-src`), and the way
/// their violations go back to its creator, whose console and
/// `securitypolicyviolation` they are. Shared by its host and its loop,
/// which ask it before a static import is sent and at its redirects.
struct OutsideCsp {
    policies: Arc<[site::csp::Policy]>,
    prohibits_mixed_security_contexts: bool,
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    tell: OutsideCspTell,
}

/// Where an [`OutsideCsp`]'s violations go.
enum OutsideCspTell {
    /// A dedicated worker's: to its owner's thread, as its `Worker`'s
    /// (`WorkerEvent::CspViolations`).
    Owner {
        owner: Owner,
        scheduler: Arc<MainThreadScheduler>,
        id: u64,
    },
    /// A shared worker's: to the browser, which tells the document that
    /// made it, if it still waits for it.
    Browser {
        to_browser: BrowserSender,
        worker: protocol::SharedWorkerToken,
    },
}

impl OutsideCsp {
    /// Whether its creator's policies let a static import go to `url`
    /// (first asked for as `asked`; `redirected` there), each violation
    /// told to its creator. A URL that doesn't parse is let through: its
    /// load fails by itself.
    #[cfg(test)]
    fn allows(&self, asked: &str, url: &str, redirected: bool) -> bool {
        self.allows_with_pre_upgrade(
            site::csp::RequestDestination::Worker,
            asked,
            url,
            redirected,
            None,
        )
    }

    /// Like [`Self::allows`], supplying `destination` (`Worker` for JavaScript
    /// static imports, `Empty` / `connect-src` for JSON modules) and
    /// `pre_upgrade_url` when `upgrade-insecure-requests` rewrote the request
    /// or redirect target so `Report-Only` policies evaluate the pre-upgrade
    /// URL (W3C UIR §3.4).
    fn allows_with_pre_upgrade(
        &self,
        destination: site::csp::RequestDestination,
        asked: &str,
        url: &str,
        redirected: bool,
        pre_upgrade_url: Option<&str>,
    ) -> bool {
        // Most creators have none: nothing to parse the URLs for.
        if self.policies.is_empty() {
            return true;
        }
        let (Ok(asked), Ok(url)) = (url::Url::parse(asked), url::Url::parse(url)) else {
            return true;
        };
        let pre_upgrade = pre_upgrade_url.and_then(|raw| url::Url::parse(raw).ok());
        let violations = site::csp::violations_of_request_with_pre_upgrade(
            &self.policies,
            destination,
            &site::csp::FetchMetadata::default(),
            &url,
            &asked,
            pre_upgrade.as_ref(),
            redirected,
        );
        let allowed = !violations.iter().any(site::csp::Violation::blocks);
        if !violations.is_empty() {
            self.tell(violations);
        }
        allowed
    }

    /// Whether its creator's Mixed Content context allows a static module
    /// import to `url`, reporting `block-all-mixed-content` CSP violations
    /// (with pre-redirect `asked` when `redirected`) if blocked.
    fn allows_mixed_content(&self, asked: &str, url: &str, redirected: bool) -> bool {
        if !self.prohibits_mixed_security_contexts {
            return true;
        }
        let Ok(parsed) = url::Url::parse(url) else {
            return true;
        };
        if !site::mixed_content::is_blocked_mixed_content(true, &parsed) {
            return true;
        }
        if !self.policies.is_empty() {
            let before_redirects = url::Url::parse(asked).unwrap_or_else(|_| parsed.clone());
            let violations = site::csp::violations_of_block_all_mixed_content(
                &self.policies,
                &parsed,
                &before_redirects,
                redirected,
                false,
                None,
            );
            if !violations.is_empty() {
                self.tell(violations);
            }
        }
        false
    }

    fn tell(&self, violations: Vec<site::csp::Violation>) {
        match &self.tell {
            OutsideCspTell::Owner {
                owner,
                scheduler,
                id,
            } => owner.post(scheduler, *id, WorkerEvent::CspViolations(violations)),
            OutsideCspTell::Browser { to_browser, worker } => {
                let violations = violations
                    .iter()
                    .filter_map(protocol::content_security_policy::WireCspViolation::from_site)
                    .collect::<Vec<_>>();
                // The latest past the bound: the one that refused it is last.
                let skip = violations.len().saturating_sub(site::csp::MAX_POLICIES);
                let violations = protocol::content_security_policy::WireCspViolations::try_new(
                    violations.into_iter().skip(skip).collect(),
                )
                .unwrap_or_default();
                // A browser that is gone has no creator to tell.
                match to_browser.send(
                    RendererHostMsg::SharedWorkerContentSecurityPolicyViolations {
                        worker: *worker,
                        violations,
                    },
                ) {
                    Ok(()) | Err(_) => {}
                }
            }
        }
    }
}

/// What a worker's creator's `performance` tells of (HTML's outside
/// settings'): the loads of its main script and of its graph's static imports,
/// each sent as it ends, before what the worker's script does next. Nobody
/// is told of a shared worker's.
#[derive(Clone)]
struct OutsideLoads {
    timings: LoadTimings,
    creator: Option<(Owner, Arc<MainThreadScheduler>, u64)>,
}

impl OutsideLoads {
    /// Those of worker `id` of `owner`'s.
    fn of(owner: Owner, scheduler: &Arc<MainThreadScheduler>, id: u64) -> Self {
        Self {
            timings: LoadTimings::default(),
            creator: Some((owner, Arc::clone(scheduler), id)),
        }
    }

    /// Those of a worker that tells nobody.
    fn of_nobody() -> Self {
        Self {
            timings: LoadTimings::default(),
            creator: None,
        }
    }

    /// Tells the creator of the loads that ended since the last time.
    fn tell(&self) {
        let ended = self.timings.take_ended();
        if let Some((owner, scheduler, id)) = &self.creator
            && !ended.is_empty()
        {
            owner.post(scheduler, *id, WorkerEvent::LoadsEnded(ended));
        }
    }
}

/// Tells the worker's `performance` of the loads that are over since the last
/// time, `loads`: before script hears that they are, as on the main thread
/// (`documents::add_ended_loads`).
fn add_ended_loads(engine: &mut dyn WorkerEngine, loads: &LoadTimings) {
    let ended = loads.take_ended();
    if !ended.is_empty() {
        engine.loads_ended(ended);
    }
}

/// A module of a worker's at `url`, being asked for.
fn asked_module(url: &url::Url) -> Option<AskedResource> {
    AskedResource::of(None, url.as_str(), dom::ResourceInitiator::Script)
}

/// What a worker's subresource fetch it blocked on gave
/// (`GlobalHost::load_with_timeout`): how it ended, and what its policies
/// found at the redirects it followed, for its global to be told of.
struct SyncLoaded {
    load: SyncLoad,
    csp_violations: Vec<site::csp::Violation>,
}

/// Outcome of blocking on a worker subresource fetch (`GlobalHost::load_with_timeout`).
enum SyncLoad {
    Done(Box<LoadResult>),
    /// Its request wasn't sent (the channel refused it, or the browser has
    /// gone): a network error, nothing waited for.
    NotSent,
    TimedOut,
    Stopped,
}

impl GlobalHost {
    /// Loads `request` synchronously up to `timeout` (if set), following its
    /// redirects while preserving unrelated queued `WorkerQueue::Browser`
    /// tasks (including streaming `WorkerTask::XhrBody` notifications).
    /// Each redirect is asked of its policies as a `destination`'s, as its
    /// DOM asked the request: one they refuse ends it as the browser
    /// refusing it would (Blink's `ResourceLoader::WillFollowRedirect`). What
    /// its `performance` tells of it, `asked`, waits for its engine's call to
    /// return.
    fn load_with_timeout(
        &self,
        request: ResourceRequest,
        mut asked: Option<AskedResource>,
        destination: site::csp::RequestDestination,
        timeout: Option<std::time::Duration>,
    ) -> SyncLoaded {
        // The worker's thread waits for the browser, as the main thread's
        // calls do.
        let _span = trace_event::trace_event!("SyncCall");
        let request_id = self.next_request_id();
        let worker = Some(self.token);
        let deadline = timeout.and_then(|d| std::time::Instant::now().checked_add(d));
        let url = request.url.clone();
        let sent = self.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker,
            loader: self.loader,
            request,
        });
        let mut csp_violations = Vec::new();
        // Refused at a redirect here: the browser's load is still going.
        let mut refused = false;
        if sent.is_err() {
            self.loads.ended_unsent(asked, &LoadEnd::stopped(None));
            return SyncLoaded {
                load: SyncLoad::NotSent,
                csp_violations,
            };
        }
        // Only the browser's answers and the order to stop are looked at:
        // its other tasks stay queued, in order. Other loads' answers (a
        // `fetch()`'s or a concurrent async XHR's pipe wakeups) are taken out
        // meanwhile and put back first, in order.
        let mut others = Vec::new();
        let outcome = loop {
            if self.shared.stopping() {
                break SyncLoad::Stopped;
            }
            let remaining =
                deadline.map(|end| end.saturating_duration_since(std::time::Instant::now()));
            if matches!(remaining, Some(d) if d.is_zero()) {
                break SyncLoad::TimedOut;
            }
            let wanted = |queue| matches!(queue, WorkerQueue::Control | WorkerQueue::Browser);
            match self.tasks.next(wanted, remaining) {
                Some(WorkerTask::Browser(msg)) => match *msg {
                    RendererMsg::ResourceResponse {
                        request_id: answered,
                        result,
                        ..
                    } if answered == request_id => break SyncLoad::Done(Box::new(result)),
                    // A network error, as the browser would have answered.
                    RendererMsg::RequestFailed { id, .. } if id == request_id => {
                        let error = NetError::new(NetErrorCode::Failed, url);
                        break SyncLoad::Done(Box::new(Err(error)));
                    }
                    RendererMsg::ReceivedRedirect {
                        request_id: redirected,
                        redirect,
                        ..
                    } if redirected == request_id => {
                        if let Some(asked) = &mut asked {
                            asked.redirected(&redirect.response);
                        }
                        let pre_upgrade = redirect
                            .insecure_scheme_was_upgraded
                            .then(|| {
                                url::Url::parse(&redirect.new_url)
                                    .ok()
                                    .and_then(|u| {
                                        site::mixed_content::downgrade_https_url_to_http(&u)
                                    })
                                    .map(String::from)
                            })
                            .flatten();
                        let found = self.csp_violations_of_redirect(
                            destination,
                            &url,
                            &redirect.new_url,
                            pre_upgrade.as_deref(),
                        );
                        refused = found.iter().any(site::csp::Violation::blocks);
                        csp_violations.extend(found);
                        if refused {
                            let error = NetError::new(NetErrorCode::BlockedByCsp, url);
                            break SyncLoad::Done(Box::new(Err(error)));
                        }
                        if self.prohibits_mixed_security_contexts
                            && url::Url::parse(&redirect.new_url).is_ok_and(|next| {
                                site::mixed_content::is_blocked_mixed_content(true, &next)
                            })
                        {
                            refused = true;
                            let error = NetError::new(NetErrorCode::BlockedByMixedContent, url);
                            break SyncLoad::Done(Box::new(Err(error)));
                        }
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = self
                            .to_browser
                            .send(RendererHostMsg::FollowRedirect { request_id, worker });
                    }
                    msg => others.push(WorkerTask::Browser(Box::new(msg))),
                },
                // Only to wake it: being stopped is `shared`'s, which its
                // loop looks at first.
                Some(WorkerTask::Stop) => break SyncLoad::Stopped,
                Some(other) => others.push(other),
                None => {
                    if self.shared.stopping() {
                        break SyncLoad::Stopped;
                    }
                    break SyncLoad::TimedOut;
                }
            }
        };
        self.tasks.put_back(WorkerQueue::Browser, others);
        let end = match &outcome {
            SyncLoad::Done(result) => LoadEnd::of_result(result),
            SyncLoad::NotSent | SyncLoad::TimedOut | SyncLoad::Stopped => LoadEnd::stopped(None),
        };
        self.loads.ended_unsent(asked, &end);
        // Not answered, or refused at a redirect: its load stopped.
        if refused || !matches!(outcome, SyncLoad::Done(_)) {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.to_browser.send(RendererHostMsg::CancelResource {
                request_id,
                worker,
                client_gone: false,
            });
        }
        SyncLoaded {
            load: outcome,
            csp_violations,
        }
    }

    /// The violations of its policies by its request for `asked`, a
    /// `destination`'s, redirected to `url`; none for a URL that doesn't
    /// parse (its load fails in the browser).
    fn csp_violations_of_redirect(
        &self,
        destination: site::csp::RequestDestination,
        asked: &str,
        url: &str,
        pre_upgrade_url: Option<&str>,
    ) -> Vec<site::csp::Violation> {
        let (Ok(asked), Ok(url)) = (url::Url::parse(asked), url::Url::parse(url)) else {
            return Vec::new();
        };
        let pre_upgrade = pre_upgrade_url.and_then(|raw| url::Url::parse(raw).ok());
        site::csp::violations_of_request_with_pre_upgrade(
            &self.content_security_policies,
            destination,
            &site::csp::FetchMetadata::default(),
            &url,
            &asked,
            pre_upgrade.as_ref(),
            true,
        )
    }

    fn next_request_id(&self) -> u64 {
        self.scheduler.next_request_id()
    }

    /// Whose `performance` tells of a module's load: its creator's of its
    /// graph's static imports (`outside`), its own of an `import()`'s.
    fn loads_of(&self, outside: bool) -> &LoadTimings {
        if outside {
            &self.outside_loads.timings
        } else {
            &self.loads
        }
    }

    /// Module request `request_id` for `url`, which a policy refused
    /// before it was sent: after the tasks posted before, it fails as the
    /// browser refusing it would have answered (`ERR_BLOCKED_BY_CSP`).
    fn refuse_module(
        &self,
        request_id: u64,
        url: &url::Url,
        module_type: dom::ModuleType,
        outside: bool,
        code: NetErrorCode,
    ) {
        let fetch = ModuleFetch {
            url: url.as_str().to_owned(),
            module_type,
            outside,
        };
        let earlier = self.module_fetches.borrow_mut().insert(request_id, fetch);
        debug_assert!(earlier.is_none(), "request {request_id} sent twice");
        self.loads_of(outside).refused(asked_module(url));
        let error = NetError::new(code, url.as_str());
        post_task(
            &self.tasks,
            WorkerTask::Browser(Box::new(crate::loader::load_failure(
                request_id,
                Some(self.token),
                false,
                error,
            ))),
        );
    }

    /// Request `request_id`, of this worker's, if it wasn't sent: after
    /// the tasks posted before, it fails as one the browser said failed
    /// would (in a task of its own: the caller may be in script).
    fn not_sent(&self, request_id: u64, sent: Result<(), protocol::control_channel::SendError>) {
        if let Err(error) = sent {
            post_task(
                &self.tasks,
                WorkerTask::Browser(Box::new(RendererMsg::RequestFailed {
                    id: request_id,
                    worker: Some(self.token),
                    reason: error.into(),
                })),
            );
        }
    }
}

impl dom_api::WorkerGlobalHost for GlobalHost {
    fn post_to_owner(&self, message: dom::SerializedMessage) {
        self.owner
            .post(&self.scheduler, self.id, WorkerEvent::Message(message));
    }

    fn close(&self) {
        self.closing.set(true);
    }

    fn report_error(&self, error: WorkerError) {
        self.owner
            .post(&self.scheduler, self.id, WorkerEvent::Error(error));
    }

    /// `no-cors`, credentials same-origin, for a `script` (HTML's "fetch a
    /// classic worker-imported script"); taken as the main script is.
    fn fetch_script(&self, url: &url::Url) -> dom_api::FetchedScript {
        if self.shared.stopping() {
            return dom_api::FetchedScript::default();
        }
        let Ok(mut request) = ResourceRequest::try_new(url.as_str(), RequestDestination::Script)
        else {
            return dom_api::FetchedScript::default();
        };
        request.mode = RequestMode::NoCors;
        request.credentials = CredentialsMode::SameOrigin;
        request.initiator = Some(self.origin.clone());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            self.script_url.as_deref(),
            RequestDestination::Script,
            request.initiator.as_deref(),
        );
        request.upgrade_if_insecure = self.insecure_requests_policy.upgrades_insecure_requests();
        let asked = AskedResource::of(None, url.as_str(), dom::ResourceInitiator::Other);
        let loaded =
            self.load_with_timeout(request, asked, site::csp::RequestDestination::Script, None);
        let script = match loaded.load {
            SyncLoad::Done(result) => imported_worker_script(&result),
            SyncLoad::NotSent | SyncLoad::TimedOut | SyncLoad::Stopped => None,
        };
        dom_api::FetchedScript {
            script: script.map(|script| dom_api::ImportedScript {
                source: script.source,
                url: script.url.into(),
                muted: script.tainting == ResponseTainting::Opaque,
            }),
            csp_violations: loaded.csp_violations,
        }
    }

    fn start_fetch(&self, request: &dom::FetchRequest) {
        if self.shared.stopping() {
            return;
        }
        let request_id = self.next_request_id();
        let streaming = crate::loader::fetch_streams_response(request);
        let earlier = self.fetches.borrow_mut().insert(
            request_id,
            WorkerFetch {
                id: request.id,
                keepalive: request.keepalive,
                is_xhr: request.is_xhr,
                streaming,
                url: request.url.clone(),
            },
        );
        debug_assert!(earlier.is_none(), "request {request_id} sent twice");
        let Some(resource) = crate::loader::fetch_resource_request(request) else {
            self.not_sent(
                request_id,
                Err(protocol::control_channel::SendError::Refused),
            );
            return;
        };
        let asked = AskedResource::of(None, &request.url, request.resource_initiator())
            .map(|asked| asked.with_redirect(resource.redirect));
        self.loads.sent(request_id, asked);
        let sent = self.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker: Some(self.token),
            loader: self.loader,
            request: resource,
        });
        self.not_sent(request_id, sent);
    }

    /// After the tasks posted before, it fails as the browser refusing it
    /// would have answered (`ERR_BLOCKED_BY_CSP` or `ERR_BLOCKED_BY_CLIENT`):
    /// a non-streaming one's (beacon or SRI `fetch()`) whole, the others' as
    /// their stream's end.
    fn refuse_fetch(&self, request: &dom::FetchRequest, reason: dom::RefusalReason) {
        if self.shared.stopping() {
            return;
        }
        let request_id = self.next_request_id();
        let streaming = crate::loader::fetch_streams_response(request);
        let earlier = self.fetches.borrow_mut().insert(
            request_id,
            WorkerFetch {
                id: request.id,
                keepalive: request.keepalive,
                is_xhr: request.is_xhr,
                streaming,
                url: request.url.clone(),
            },
        );
        debug_assert!(earlier.is_none(), "request {request_id} sent twice");
        if crate::resource_timing::tells_of_refused(request, reason) {
            let initiator = request.resource_initiator();
            self.loads
                .refused(AskedResource::of(None, &request.url, initiator));
        }
        let error = NetError::new(crate::loader::refusal_code(reason), request.url.clone());
        post_task(
            &self.tasks,
            WorkerTask::Browser(Box::new(crate::loader::load_failure(
                request_id,
                Some(self.token),
                streaming,
                error,
            ))),
        );
    }

    fn fetch_xhr_sync(
        &self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> dom_api::SyncXhrAnswer {
        if self.shared.stopping() {
            return dom_api::SyncXhrOutcome::Aborted.into();
        }
        let Some(mut resource) = crate::loader::fetch_resource_request(request) else {
            return dom_api::SyncXhrOutcome::NetworkError.into();
        };
        // Synchronous worker loads wait for a single whole-body `ResourceResponse`.
        resource.stream_response = false;
        let asked = AskedResource::of(None, &request.url, request.resource_initiator());
        // Script's connection, as its DOM asked it.
        let loaded = self.load_with_timeout(
            resource,
            asked,
            site::csp::RequestDestination::Empty,
            timeout,
        );
        dom_api::SyncXhrAnswer {
            outcome: match loaded.load {
                SyncLoad::Done(result) => crate::loader::sync_xhr_outcome(*result),
                SyncLoad::NotSent => dom_api::SyncXhrOutcome::NetworkError,
                SyncLoad::TimedOut => dom_api::SyncXhrOutcome::Timeout,
                SyncLoad::Stopped => dom_api::SyncXhrOutcome::Aborted,
            },
            csp_violations: loaded.csp_violations,
        }
    }

    /// By CORS, with the worker's own destination (`worker` / `sharedworker`)
    /// for static module-graph descendants (`outside`) and `script` for dynamic
    /// `import()` (HTML's "fetch a module worker script graph" and "fetch an
    /// `import()` module script graph").
    fn start_module_fetch(
        &self,
        url: &url::Url,
        module_type: dom::ModuleType,
        credentials: dom::ScriptCors,
        outside: bool,
        importer: Option<&url::Url>,
        referrer_policy: dom::ReferrerPolicy,
    ) -> u64 {
        let request_id = self.next_request_id();
        if self.shared.stopping() {
            return request_id;
        }
        let destination = match module_type {
            dom::ModuleType::Json => RequestDestination::Json,
            dom::ModuleType::Css => RequestDestination::Style,
            dom::ModuleType::JavaScript if outside => match self.token {
                WorkerToken::Dedicated(_) => RequestDestination::Worker,
                WorkerToken::Shared(_) => RequestDestination::SharedWorker,
            },
            dom::ModuleType::JavaScript => RequestDestination::Script,
        };
        // A static import of its graph, its creator's policies' before it
        // is sent (its `import()`'s were its realm's, in its DOM).
        let mut effective_url = url.clone();
        if outside {
            let outside_csp_dest = match module_type {
                dom::ModuleType::Json => site::csp::RequestDestination::Empty,
                dom::ModuleType::Css => site::csp::RequestDestination::Style,
                dom::ModuleType::JavaScript => site::csp::RequestDestination::Worker,
            };
            let mut pre_upgrade: Option<String> = None;
            if site::mixed_content::should_upgrade_insecure_request(
                self.outside_csp.insecure_requests_policy,
                url,
            ) && let Some(upgraded) = site::mixed_content::upgrade_insecure_url(url)
            {
                pre_upgrade = Some(url.as_str().to_owned());
                effective_url = upgraded;
            }
            if !self.outside_csp.allows_with_pre_upgrade(
                outside_csp_dest,
                effective_url.as_str(),
                effective_url.as_str(),
                false,
                pre_upgrade.as_deref(),
            ) {
                self.refuse_module(
                    request_id,
                    &effective_url,
                    module_type,
                    outside,
                    NetErrorCode::BlockedByCsp,
                );
                return request_id;
            }
            if !self.outside_csp.allows_mixed_content(
                effective_url.as_str(),
                effective_url.as_str(),
                false,
            ) {
                self.refuse_module(
                    request_id,
                    &effective_url,
                    module_type,
                    outside,
                    NetErrorCode::BlockedByMixedContent,
                );
                return request_id;
            }
        }
        let fetch = ModuleFetch {
            url: effective_url.as_str().to_owned(),
            module_type,
            outside,
        };
        let Ok(mut request) = ResourceRequest::try_new(effective_url.as_str(), destination) else {
            let earlier = self.module_fetches.borrow_mut().insert(request_id, fetch);
            debug_assert!(earlier.is_none(), "request {request_id} sent twice");
            self.not_sent(
                request_id,
                Err(protocol::control_channel::SendError::Refused),
            );
            return request_id;
        };
        request.mode = RequestMode::Cors;
        request.credentials = crate::loader::script_credentials(credentials);
        request.upgrade_if_insecure = if outside {
            self.outside_csp
                .insecure_requests_policy
                .upgrades_insecure_requests()
        } else {
            self.insecure_requests_policy.upgrades_insecure_requests()
        };
        request.initiator = Some(if outside {
            self.owner_origin.clone()
        } else {
            self.origin.clone()
        });
        let raw_referrer = importer
            .map(url::Url::as_str)
            .or(self.script_url.as_deref());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            raw_referrer,
            destination,
            request.initiator.as_deref(),
        );
        request.referrer_policy = if outside {
            referrer_policy
                .or_fallback(self.owner_referrer_policy)
                .effective()
        } else {
            referrer_policy
        };
        let earlier = self.module_fetches.borrow_mut().insert(request_id, fetch);
        debug_assert!(earlier.is_none(), "request {request_id} sent twice");
        self.loads_of(outside)
            .sent(request_id, asked_module(&effective_url));
        let sent = self.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker: Some(self.token),
            loader: self.loader,
            request,
        });
        self.not_sent(request_id, sent);
        request_id
    }

    fn refuse_module_fetch(&self, url: &url::Url, reason: dom::RefusalReason) -> u64 {
        let request_id = self.next_request_id();
        if self.shared.stopping() {
            return request_id;
        }
        self.refuse_module(
            request_id,
            url,
            dom::ModuleType::JavaScript,
            false,
            crate::loader::refusal_code(reason),
        );
        request_id
    }

    fn cancel_fetch(&self, id: u64) {
        let request_id = {
            let mut fetches = self.fetches.borrow_mut();
            let Some(request_id) = fetches
                .iter()
                .find(|&(_, fetch)| fetch.id == id)
                .map(|(&request_id, _)| request_id)
            else {
                return;
            };
            fetches.remove(&request_id);
            request_id
        };
        let stream = self.xhr_streams.borrow_mut().remove(&request_id);
        let end = LoadEnd::stopped(stream.as_ref().map(|stream| &*stream.head));
        self.loads.ended(request_id, &end);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::CancelResource {
            request_id,
            worker: Some(self.token),
            client_gone: false,
        });
    }

    /// Before any load of it, on the same channel.
    fn register_blob_url(&self, url: &str, data: &dom::BlobData) {
        let Ok(bounded_url) = protocol::BoundedUrl::try_new(url) else {
            return;
        };
        // Not sent (the browser is gone): nothing to revoke, and its
        // getter let go.
        if self
            .to_browser
            .send(RendererHostMsg::RegisterBlobUrl {
                worker: Some(self.token),
                loader: self.loader,
                url: bounded_url,
                mime_type: data.type_().to_owned(),
                data: crate::blob::to_blob_url_data(data),
            })
            .is_ok()
        {
            self.blob_urls.borrow_mut().insert(url.to_owned());
        }
    }

    /// At once: its loads asked for before it went already (a `fetch()` is
    /// sent as it is called, `importScripts()` waits for its script). Always
    /// forwarded to the browser even when another context in the same
    /// partition created `url`, so a worker can revoke a page's or sibling
    /// worker's blob URL. URLs with a `#fragment` are ignored (W3C File API
    /// revokes exact matches only).
    fn revoke_blob_url(&self, url: &str) {
        if crate::loader::has_url_fragment(url) {
            return;
        }
        let Ok(bounded_url) = protocol::BoundedUrl::try_new(url) else {
            return;
        };
        self.blob_urls.borrow_mut().remove(url);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::RevokeBlobUrl {
            worker: Some(self.token),
            loader: self.loader,
            url: bounded_url,
        });
    }

    fn worker_token(&self) -> Option<protocol::WorkerToken> {
        Some(self.token)
    }
}

/// The browser's user agent string, the languages its user reads, and whether
/// automation controls it (WebDriver's webdriver-active flag): what a worker's
/// `navigator` says.
#[derive(Debug, Clone, Default)]
pub(crate) struct Agent {
    pub(crate) user_agent: String,
    pub(crate) accept_languages: dom::AcceptLanguages,
    pub(crate) webdriver: bool,
}

/// What a worker's thread starts with (Blink's `DedicatedWorkerThread`'s
/// startup data).
struct WorkerThread {
    id: u64,
    token: DedicatedWorkerToken,
    /// The number of the load of its script, which it waits for first, and
    /// what its creator's `performance` will tell of it.
    script_load: u64,
    script_asked: Option<AskedResource>,
    start: WorkerStart,
    time_origin: std::time::Instant,
    agent: Agent,
    fonts: WorkerFonts,
    canvas_encoder: Arc<CanvasEncoder>,
    crypto_worker: Arc<CryptoWorker>,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    make: WorkerEngineMake,
    settings: EngineSettings,
    /// Its thread's scheduler.
    tasks: Arc<WorkerScheduler>,
    shared: Arc<Shared>,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    /// The thread that made it.
    owner: Owner,
    /// The loader its loads go through, its creator's.
    loader: u64,
    /// Owning local root and compositor registrar for `requestAnimationFrame`
    /// (`None` for workers spawned under a `SharedWorker` or without a
    /// compositor).
    begin_frame: Option<(LocalFrameToken, compositor::BeginFrameRegistrar)>,
}

/// A dedicated worker's Content Security Policies (HTML's "initialize a
/// worker global scope's policy container"): its owner's for a script of a
/// local scheme, else its script's response's (`headers`, the response at
/// `url`), as the browser reads them for the worker's loader. The browser
/// fails the load of a script with more policies than a worker carries;
/// were one to come all the same, the worker is allowed nothing.
fn dedicated_worker_content_security_policies(
    url: &url::Url,
    headers: &[(String, String)],
    owner: &Arc<[site::csp::Policy]>,
) -> Arc<[site::csp::Policy]> {
    if matches!(url.scheme(), "blob" | "about" | "data") {
        return Arc::clone(owner);
    }
    match site::csp::fit(
        site::csp::of_response(url, headers),
        site::csp::MAX_POLICIES,
    ) {
        Ok(fitted) => fitted.policies.into(),
        Err(_) => [site::csp::deny_all(&site::csp::SelfSource::of_url(url))].into(),
    }
}

/// A worker's thread: its engine made, its global, its script run, then
/// its loop (its tasks due, the messages from its `Worker`, what the
/// workers it made send) till it is stopped or closes itself; the workers
/// it made stopped and their threads waited for, and its engine let go of,
/// as it ends, on this thread.
fn run(thread: WorkerThread) {
    let WorkerThread {
        id,
        token,
        script_load,
        script_asked,
        start,
        time_origin,
        agent,
        fonts,
        canvas_encoder,
        crypto_worker,
        blob_transport,
        make,
        settings,
        tasks,
        shared,
        to_browser,
        scheduler,
        owner,
        loader,
        begin_frame,
    } = thread;
    let worker_token = WorkerToken::Dedicated(token);
    let (engine, platform_posted) = setup_worker_engine(
        make,
        settings,
        dom::WorkerKind::Dedicated,
        &tasks,
        &shared,
        fonts.clone(),
        to_browser.clone(),
        scheduler.clone(),
        begin_frame.as_ref().map(|(local_root, _)| *local_root),
    );
    // Terminated before its engine was there to stop.
    if shared.stopping() {
        return;
    }
    // Its script; what its `Worker` posts meanwhile stays queued till it
    // has run (HTML enables its port's queue then).
    let script = |queue| matches!(queue, WorkerQueue::Control | WorkerQueue::Browser);
    let result = loop {
        match tasks.next(script, None) {
            Some(WorkerTask::Browser(msg)) => {
                let _span = trace_event::trace_event!("Receive", message = %Named(&*msg));
                // It asked nothing else yet.
                match *msg {
                    RendererMsg::DedicatedWorkerScript { result, .. } => break result,
                    // HTML's "fetch a classic worker script" given a
                    // network error: the `Worker`'s `error`.
                    RendererMsg::RequestFailed { id: failed, .. } if failed == script_load => {
                        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
                        return;
                    }
                    // What its creator's policies found at a redirect of
                    // it, which the browser follows: for its creator, before
                    // its script comes.
                    RendererMsg::ContentSecurityPolicyViolations {
                        request_id,
                        violations,
                        ..
                    } if request_id == script_load => {
                        let violations = violations
                            .iter()
                            .filter_map(
                                protocol::content_security_policy::WireCspViolation::to_site,
                            )
                            .collect();
                        owner.post(&scheduler, id, WorkerEvent::CspViolations(violations));
                    }
                    _ => {}
                }
            }
            Some(WorkerTask::Stop) | None => return,
            Some(_) => {}
        }
    };
    if shared.stopping() {
        return;
    }
    // A classic worker's script (JavaScript MIME type for HTTP(S)), or a
    // module worker's graph's root (JavaScript MIME type, whatever its URL).
    let main = match start.module {
        None => classic_worker_script(&result).map(MainScript::Classic),
        Some(credentials) => crate::loader::module_loaded(&result, dom::ModuleType::JavaScript)
            .map(|root| MainScript::Module(root, credentials)),
    };
    // Its creator isn't told of one that failed, as in Chrome.
    let Some(main) = main else {
        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
        return;
    };
    let outside_loads = OutsideLoads::of(owner, &scheduler, id);
    outside_loads
        .timings
        .ended_unsent(script_asked, &LoadEnd::of_result(&result));
    outside_loads.tell();
    let url = match &main {
        MainScript::Classic(script) => script.url.clone(),
        MainScript::Module(root, _) => root.url.clone(),
    };
    // HTML's "set up a worker environment settings object": a `data:`
    // URL's worker is of an opaque origin; another its owner's.
    let origin = if url.scheme() == "data" {
        url::Origin::new_opaque()
    } else {
        start.owner_origin.clone().unwrap_or_else(|| url.origin())
    };
    let script_url = (origin.is_tuple() && matches!(url.scheme(), "http" | "https"))
        .then(|| url.as_str().to_owned());
    let worker_referrer_policy = if matches!(url.scheme(), "http" | "https") {
        result
            .as_ref()
            .ok()
            .and_then(|response| {
                protocol::network::ReferrerPolicy::parse_header(&response.head.headers)
            })
            .unwrap_or_default()
    } else {
        start.owner_referrer_policy
    };
    let worker_content_security_policies = dedicated_worker_content_security_policies(
        &url,
        result
            .as_ref()
            .map_or(&[], |response| response.head.headers.as_slice()),
        &start.owner_content_security_policies,
    );
    let content_security_policies = Arc::clone(&worker_content_security_policies);
    let worker_prohibits_mixed = start.owner_prohibits_mixed_security_contexts
        || (!matches!(url.scheme(), "blob" | "about" | "data")
            && site::mixed_content::prohibits_mixed_security_contexts_for_url(&url));
    let worker_insecure_requests_policy = start.owner_insecure_requests_policy
        | site::csp::insecure_requests_policy_of(&worker_content_security_policies);
    let outside_csp = Rc::new(OutsideCsp {
        policies: Arc::clone(&start.owner_content_security_policies),
        prohibits_mixed_security_contexts: start.owner_prohibits_mixed_security_contexts,
        insecure_requests_policy: start.owner_insecure_requests_policy,
        tell: OutsideCspTell::Owner {
            owner,
            scheduler: scheduler.clone(),
            id,
        },
    });
    let mut runtime = WorkerRuntime::new(
        engine,
        platform_posted,
        WorkerRuntimeInit {
            make,
            settings,
            agent: agent.clone(),
            fonts,
            canvas_encoder,
            crypto_worker,
            blob_transport,
            tasks: Arc::clone(&tasks),
            to_browser: to_browser.clone(),
            scheduler: Arc::clone(&scheduler),
            worker_token,
            loader,
            begin_frame,
            outside_loads,
        },
    );
    let host = GlobalHost {
        id,
        token: worker_token,
        owner,
        scheduler: scheduler.clone(),
        to_browser: to_browser.clone(),
        tasks: tasks.clone(),
        origin: origin.ascii_serialization(),
        loader,
        owner_origin: start
            .owner_origin
            .as_ref()
            .map_or_else(|| "null".to_owned(), url::Origin::ascii_serialization),
        script_url,
        owner_referrer_policy: start.owner_referrer_policy,
        fetches: Rc::clone(&runtime.fetches),
        xhr_streams: Rc::clone(&runtime.xhr_streams),
        module_fetches: Rc::clone(&runtime.module_fetches),
        content_security_policies,
        prohibits_mixed_security_contexts: worker_prohibits_mixed,
        insecure_requests_policy: worker_insecure_requests_policy,
        outside_csp: Rc::clone(&outside_csp),
        loads: runtime.loads.clone(),
        outside_loads: runtime.outside_loads.clone(),
        blob_urls: RefCell::new(HashSet::new()),
        closing: Rc::clone(&runtime.closing),
        shared: shared.clone(),
    };
    runtime.engine.create_global(
        dom_api::WorkerGlobalParams {
            url: url.clone(),
            origin,
            name: start.name.clone(),
            time_origin,
            user_agent: agent.user_agent.clone(),
            accept_languages: agent.accept_languages,
            webdriver: agent.webdriver,
            module: start.module.is_some(),
            cross_origin_isolated: start.owner_cross_origin_isolated && url.scheme() != "data",
            // A `blob:` URL created by a secure `data:` context serializes as
            // `blob:null/<uuid>` whose `url.origin()` is opaque; trust the
            // owner's secure-context flag for `blob:` (same-origin blob store
            // prevents resolving an untrustworthy cross-origin blob).
            is_secure_context: start.owner_is_secure_context
                && (url.scheme() == "blob" || site::is_potentially_trustworthy_url(&url)),
            prohibits_mixed_security_contexts: worker_prohibits_mixed,
            insecure_requests_policy: worker_insecure_requests_policy,
            agent_cluster: (*start.owner_agent_cluster).clone(),
            referrer_policy: worker_referrer_policy,
            content_security_policies: worker_content_security_policies,
        },
        Box::new(host),
    );
    // Run (`Some(true)`), not runnable (`Some(false)`: HTML's "run a worker"
    // fires a plain `error` at its `Worker`, and it runs no more), or a
    // module graph whose modules are yet to come (none).
    let ran = match main {
        MainScript::Classic(script) => Some(
            runtime.engine.run_classic_script(&ClassicScript {
                source: &script.source,
                url: script.url.as_str(),
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            }) == ScriptRunOutcome::Ran,
        ),
        MainScript::Module(root, credentials) => {
            runtime
                .engine
                .run_module_graph(&start.url, root, credentials)
        }
    };
    if ran == Some(false) {
        drop(runtime);
        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
        return;
    }
    // What its `Worker` posts waits in its queue till its script has run:
    // a module worker's graph may be yet to come.
    let failed = runtime.run_loop(
        &tasks,
        &shared,
        &outside_csp,
        &to_browser,
        ran == Some(true),
        &mut StartAnswer(None),
    );
    let closed = runtime.closing.get();
    drop(runtime);
    if failed {
        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
    } else if closed && !shared.stopping() {
        owner.post(&scheduler, id, WorkerEvent::Closed);
    }
}

struct SharedWorkerThread {
    token: SharedWorkerToken,
    init: SharedWorkerInit,
    time_origin: std::time::Instant,
    agent: Agent,
    fonts: WorkerFonts,
    canvas_encoder: Arc<CanvasEncoder>,
    crypto_worker: Arc<CryptoWorker>,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    make: WorkerEngineMake,
    settings: EngineSettings,
    tasks: Arc<WorkerScheduler>,
    shared: Arc<Shared>,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    start: StartAnswer,
}

/// What answers the browser's `CreateSharedWorker`: the worker started
/// (`SharedWorkerStarted`), its script failed, or it closed before it
/// started (`SharedWorkerGone`). Let go of unanswered (its thread ended
/// otherwise, or there was none), the browser hears the request failed,
/// which it takes as the script failing. None for a dedicated worker's
/// loop, and once answered: what it says then is no answer.
pub(crate) struct StartAnswer(Option<Responder<BrowserSender>>);

impl StartAnswer {
    /// Tells the browser `msg`: the answer, if it is the first.
    fn tell(&mut self, to_browser: &BrowserSender, msg: RendererHostMsg) {
        match self.0.take() {
            Some(answer) => answer.respond(|_| msg),
            None => {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = to_browser.send(msg);
            }
        }
    }
}

fn run_shared(thread: SharedWorkerThread) {
    let SharedWorkerThread {
        token,
        init,
        time_origin,
        agent,
        fonts,
        canvas_encoder,
        crypto_worker,
        blob_transport,
        make,
        settings,
        tasks,
        shared,
        to_browser,
        scheduler,
        mut start,
    } = thread;
    let worker_token = WorkerToken::Shared(token);
    // Its script, checked and decoded here, as a dedicated worker's is
    // (Chromium's `WorkerClassicScriptLoader` on the worker's thread): one
    // that fails is told as a script that doesn't compile is, before an
    // engine is made for it.
    let decoded = if init.module {
        decode_module_worker_script(&init.result)
    } else {
        decode_classic_worker_script(&init.result)
    };
    let Some((source, url)) = decoded else {
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerScriptFailed { worker: token },
        );
        return;
    };
    let (engine, platform_posted) = setup_worker_engine(
        make,
        settings,
        dom::WorkerKind::Shared,
        &tasks,
        &shared,
        fonts.clone(),
        to_browser.clone(),
        scheduler.clone(),
        None,
    );
    if shared.stopping() {
        return;
    }
    let origin = if init.opaque {
        url::Origin::new_opaque()
    } else {
        url::Url::parse(&init.origin)
            .map(|origin_url| origin_url.origin())
            .unwrap_or_else(|_| url.origin())
    };
    let origin_str = if init.opaque {
        "null".to_owned()
    } else {
        origin.ascii_serialization()
    };
    let script_url =
        (!init.opaque && matches!(url.scheme(), "http" | "https")).then(|| url.as_str().to_owned());
    // Parsed again here, by the parser the browser read them with.
    let worker_content_security_policies: Arc<[site::csp::Policy]> =
        init.content_security_policies.to_site().into();
    let content_security_policies = Arc::clone(&worker_content_security_policies);
    let outside_prohibits_mixed = init.prohibits_mixed_security_contexts
        || url::Url::parse(&init.owner_origin)
            .is_ok_and(|u| site::mixed_content::prohibits_mixed_security_contexts_for_url(&u));
    let owner_content_security_policies: Arc<[site::csp::Policy]> =
        init.owner_content_security_policies.to_site().into();
    let outside_insecure_policy = init.owner_insecure_requests_policy
        | site::csp::insecure_requests_policy_of(&owner_content_security_policies);
    let outside_csp = Rc::new(OutsideCsp {
        policies: owner_content_security_policies,
        prohibits_mixed_security_contexts: outside_prohibits_mixed,
        insecure_requests_policy: outside_insecure_policy,
        tell: OutsideCspTell::Browser {
            to_browser: to_browser.clone(),
            worker: token,
        },
    });
    let mut runtime = WorkerRuntime::new(
        engine,
        platform_posted,
        WorkerRuntimeInit {
            make,
            settings,
            agent: agent.clone(),
            fonts,
            canvas_encoder,
            crypto_worker,
            blob_transport,
            tasks: Arc::clone(&tasks),
            to_browser: to_browser.clone(),
            scheduler: Arc::clone(&scheduler),
            worker_token,
            loader: 0,
            begin_frame: None,
            outside_loads: OutsideLoads::of_nobody(),
        },
    );
    let host = GlobalHost {
        id: 0,
        token: worker_token,
        owner: Owner::Shared,
        scheduler: scheduler.clone(),
        to_browser: to_browser.clone(),
        tasks: tasks.clone(),
        origin: origin_str,
        loader: 0,
        owner_origin: init.owner_origin,
        script_url,
        owner_referrer_policy: init.owner_referrer_policy,
        fetches: Rc::clone(&runtime.fetches),
        xhr_streams: Rc::clone(&runtime.xhr_streams),
        module_fetches: Rc::clone(&runtime.module_fetches),
        content_security_policies,
        prohibits_mixed_security_contexts: init.prohibits_mixed_security_contexts,
        insecure_requests_policy: init.insecure_requests_policy,
        outside_csp: Rc::clone(&outside_csp),
        loads: runtime.loads.clone(),
        outside_loads: runtime.outside_loads.clone(),
        blob_urls: RefCell::new(HashSet::new()),
        closing: Rc::clone(&runtime.closing),
        shared: shared.clone(),
    };
    runtime.engine.create_global(
        dom_api::WorkerGlobalParams {
            url: url.clone(),
            origin,
            name: init.name,
            time_origin,
            user_agent: agent.user_agent.clone(),
            accept_languages: agent.accept_languages,
            webdriver: agent.webdriver,
            module: init.module,
            cross_origin_isolated: init.cross_origin_isolated,
            is_secure_context: init.is_secure_context,
            prohibits_mixed_security_contexts: init.prohibits_mixed_security_contexts,
            insecure_requests_policy: init.insecure_requests_policy,
            // Each SharedWorker lives in its own unique agent cluster, shared
            // only with its own nested dedicated workers.
            agent_cluster: dom::AgentCluster::unique(),
            referrer_policy: init.referrer_policy,
            content_security_policies: worker_content_security_policies,
        },
        Box::new(host),
    );
    let ran = if init.module {
        let request_url = url::Url::parse(&init.request_url).unwrap_or_else(|_| url.clone());
        let root = dom_api::module::FetchedModule {
            url: url.clone(),
            source,
            referrer_policy: init.response_referrer_policy,
        };
        runtime.engine.run_module_graph(
            &request_url,
            root,
            crate::loader::script_cors(init.credentials),
        )
    } else {
        Some(
            runtime.engine.run_classic_script(&ClassicScript {
                source: &source,
                url: url.as_str(),
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            }) == ScriptRunOutcome::Ran,
        )
    };
    if shared.stopping() {
        drop(runtime);
        return;
    }
    if ran == Some(false) {
        drop(runtime);
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerScriptFailed { worker: token },
        );
        return;
    }
    if ran == Some(true) {
        if runtime.closing.get() {
            tasks.close();
            drop(runtime);
            scheduler.remove_worker_route(worker_token);
            start.tell(
                &to_browser,
                RendererHostMsg::SharedWorkerGone { worker: token },
            );
            return;
        }
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerStarted { worker: token },
        );
    }
    let failed = runtime.run_loop(
        &tasks,
        &shared,
        &outside_csp,
        &to_browser,
        ran == Some(true),
        &mut start,
    );
    let closed = runtime.closing.get();
    drop(runtime);
    if failed && !shared.stopping() {
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerScriptFailed { worker: token },
        );
    } else if closed && !shared.stopping() {
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerGone { worker: token },
        );
    }
}

/// Shared per-worker runtime owning the script engine, transport/fetch/stream
/// managers, child worker registry, and optional `BeginFrame` subscription.
///
/// Serves as an RAII teardown guard: every exit path (normal loop exit,
/// top-level `self.close()`, parse/module failure, or external stop) executes
/// the exact same teardown sequence on drop (`drain_pending_csp_reports`,
/// `engine.teardown()`, WebSocket abort + `finish_worker`, EventSource abort,
/// `BeginFrame` unsubscribe, and child worker termination).
struct WorkerRuntime {
    engine: Box<dyn WorkerEngine>,
    platform_posted: Arc<crate::task_queue::PlatformTasksPosted>,
    worker_token: WorkerToken,
    closing: Rc<Cell<bool>>,
    fetches: Rc<RefCell<HashMap<u64, WorkerFetch>>>,
    xhr_streams: Rc<RefCell<HashMap<u64, WorkerXhrStream>>>,
    module_fetches: Rc<RefCell<HashMap<u64, ModuleFetch>>>,
    keepalive_fetches: Rc<RefCell<HashMap<u64, u64>>>,
    idb_throttle: Rc<RefCell<crate::blob::IdbSubmitThrottle>>,
    blob_readers: Rc<RefCell<crate::blob::BlobReaderManager>>,
    websockets: Rc<RefCell<crate::websocket::WebSocketManager>>,
    event_sources: Rc<RefCell<crate::eventsource::EventSourceManager>>,
    fetch_streams: Rc<RefCell<crate::fetch_stream::FetchStreamManager>>,
    workers: Rc<Workers>,
    /// What its `performance` tells of its loads, and its creator's of those
    /// of its script.
    loads: LoadTimings,
    outside_loads: OutsideLoads,
    begin_frame_sub: Option<compositor::BeginFrameSubscription>,
}

struct WorkerRuntimeInit {
    make: WorkerEngineMake,
    settings: EngineSettings,
    agent: Agent,
    fonts: WorkerFonts,
    canvas_encoder: Arc<CanvasEncoder>,
    crypto_worker: Arc<CryptoWorker>,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    tasks: Arc<WorkerScheduler>,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    worker_token: WorkerToken,
    loader: u64,
    begin_frame: Option<(LocalFrameToken, compositor::BeginFrameRegistrar)>,
    outside_loads: OutsideLoads,
}

impl WorkerRuntime {
    fn new(
        mut engine: Box<dyn WorkerEngine>,
        platform_posted: Arc<crate::task_queue::PlatformTasksPosted>,
        init: WorkerRuntimeInit,
    ) -> Self {
        let WorkerRuntimeInit {
            make,
            settings,
            agent,
            fonts,
            canvas_encoder,
            crypto_worker,
            blob_transport,
            tasks,
            to_browser,
            scheduler,
            worker_token,
            loader,
            begin_frame,
            outside_loads,
        } = init;
        let loads = LoadTimings::default();
        let closing = Rc::new(Cell::new(false));
        let fetches = Rc::new(RefCell::new(HashMap::new()));
        let xhr_streams = Rc::new(RefCell::new(HashMap::new()));
        let module_fetches = Rc::new(RefCell::new(HashMap::new()));
        let keepalive_fetches: Rc<RefCell<HashMap<u64, u64>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let idb_throttle = Rc::new(RefCell::new(crate::blob::IdbSubmitThrottle::new(
            to_browser.clone(),
            not_sent_in(&tasks, worker_token),
        )));
        let blob_wake_tasks = Arc::downgrade(&tasks);
        let blob_readers = crate::blob::BlobReaderManager::new(
            Arc::clone(&blob_transport),
            Some(worker_token),
            Arc::new(move |read_id| {
                if let Some(tasks) = blob_wake_tasks.upgrade() {
                    post_task(&tasks, WorkerTask::BlobPipeReadable { read_id });
                }
            }),
            not_sent_in(&tasks, worker_token),
        );
        let ws_wake_tasks = Arc::downgrade(&tasks);
        let websockets = crate::websocket::WebSocketManager::new(
            to_browser.clone(),
            Rc::clone(&blob_readers),
            Some((worker_token, loader)),
            Arc::new(move || {
                if let Some(tasks) = ws_wake_tasks.upgrade() {
                    post_task(&tasks, WorkerTask::WebSocketLocalEvents);
                }
            }),
        );
        let es_readable_tasks = Arc::downgrade(&tasks);
        let es_local_tasks = Arc::downgrade(&tasks);
        let es_request_ids = Arc::clone(&scheduler);
        let event_sources = crate::eventsource::EventSourceManager::new(
            to_browser.clone(),
            Some((worker_token, loader)),
            Box::new(move || es_request_ids.next_request_id()),
            Arc::new(move |connection_id| {
                if let Some(tasks) = es_readable_tasks.upgrade() {
                    post_task(&tasks, WorkerTask::EventSourceReadable { connection_id });
                }
            }),
            Box::new(move || {
                if let Some(tasks) = es_local_tasks.upgrade() {
                    post_task(&tasks, WorkerTask::EventSourceLocalEvents);
                }
            }),
            loads.clone(),
        );
        let fetch_streams = new_worker_fetch_streams(
            &tasks,
            to_browser.clone(),
            worker_token,
            Rc::clone(&keepalive_fetches),
            loads.clone(),
        );
        let workers = Rc::new(Workers::new(
            Some(make),
            settings,
            agent,
            fonts,
            canvas_encoder.clone(),
            crypto_worker.clone(),
            Arc::clone(&blob_transport),
            scheduler.clone(),
            to_browser.clone(),
            Owner::Worker(worker_token),
            WorkerLoaders::Worker(loader),
        ));
        let begin_frame_sub = begin_frame.map(|(local_root, registrar)| {
            workers.set_inherited_begin_frame(local_root, registrar.clone());
            let weak_tasks = Arc::downgrade(&tasks);
            registrar.subscribe(
                local_root,
                Box::new(move |_args, frame_time| {
                    if let Some(tasks) = weak_tasks.upgrade() {
                        post_task(&tasks, WorkerTask::BeginFrame { frame_time });
                    }
                }),
            )
        });
        let storage_estimate_sink = crate::storage_estimate::sink(
            to_browser.clone(),
            scheduler.clone(),
            Some((worker_token, loader)),
        );
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                port_waker: Some(scheduler.worker_port_waker(worker_token)),
                dom_sink: Some(Box::new(WorkerDomSink {
                    crypto_worker: Arc::clone(&crypto_worker),
                    canvas_encoder: Arc::clone(&canvas_encoder),
                    tasks: Arc::downgrade(&tasks),
                    websockets: Rc::clone(&websockets),
                    event_sources: Rc::clone(&event_sources),
                    to_browser: to_browser.clone(),
                    blob_transport: Arc::clone(&blob_transport),
                    worker_binding: (worker_token, loader),
                })),
                dom_runtime: Some(dom::DomRuntimeConfig {
                    websocket_ids: Some(blob_transport.websocket_ids()),
                    broadcast_channel_ids: Some(blob_transport.broadcast_channel_ids()),
                    broadcast_channel_close_hook: Some(crate::broadcast_channel::close_hook(
                        to_browser,
                    )),
                }),
                worker_host: Some(workers.host()),
                indexed_db_sink: Some(crate::blob::RendererIndexedDbSink::boxed(&idb_throttle)),
                indexed_db_ids: Some(blob_transport.indexed_db_ids()),
                storage_estimate_sink: Some(storage_estimate_sink),
                stream_sink: Some(crate::blob::RendererStreamSink::boxed(
                    &blob_readers,
                    &fetch_streams,
                    &loads,
                )),
                ..Default::default()
            },
            canvas_layout: None,
        });
        Self {
            engine,
            platform_posted,
            worker_token,
            closing,
            fetches,
            xhr_streams,
            module_fetches,
            keepalive_fetches,
            idb_throttle,
            blob_readers,
            websockets,
            event_sources,
            fetch_streams,
            workers,
            loads,
            outside_loads,
            begin_frame_sub,
        }
    }
}

impl Drop for WorkerRuntime {
    fn drop(&mut self) {
        self.engine.drain_pending_csp_reports();
        self.engine.teardown();
        {
            let mut ws = self.websockets.borrow_mut();
            ws.abort_all();
            ws.finish_worker();
        }
        self.event_sources.borrow_mut().abort_all();
        // Drop the `BeginFrame` subscription immediately so the compositor stops
        // asking Viz for frames without waiting for child worker joins.
        drop(self.begin_frame_sub.take());
        // The workers it made end with it (HTML: no owner left; Blink's
        // `DedicatedWorker::Dispose` terminates each), before its engine goes.
        self.workers.terminate_all();
    }
}

/// Single-layer [`dom::DomSink`] for a dedicated or shared worker thread,
/// forwarding off-thread jobs and transport commands directly to the worker's
/// managers and process-wide worker pools.
struct WorkerDomSink {
    crypto_worker: Arc<CryptoWorker>,
    canvas_encoder: Arc<CanvasEncoder>,
    tasks: std::sync::Weak<WorkerScheduler>,
    websockets: Rc<RefCell<crate::websocket::WebSocketManager>>,
    event_sources: Rc<RefCell<crate::eventsource::EventSourceManager>>,
    to_browser: BrowserSender,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    worker_binding: (WorkerToken, u64),
}

impl dom::DomSink for WorkerDomSink {
    fn submit_crypto(&self, job: webcrypto::CryptoJob) {
        self.crypto_worker
            .submit_worker(job, std::sync::Weak::clone(&self.tasks));
    }

    fn submit_websocket(&self, command: dom::WebSocketCommand) {
        self.websockets.borrow_mut().handle_command(command);
    }

    fn submit_event_source(&self, command: dom::EventSourceCommand) {
        self.event_sources.borrow_mut().handle_command(command);
    }

    fn submit_broadcast_channel(&self, command: dom::BroadcastChannelCommand) {
        crate::broadcast_channel::handle_command(
            &self.to_browser,
            &self.blob_transport,
            Some(self.worker_binding),
            command,
        );
    }

    fn submit_canvas_encode(&self, encode: dom::CanvasEncode) {
        self.canvas_encoder
            .send_to_worker(encode, std::sync::Weak::clone(&self.tasks));
    }

    fn submit_image_bitmap_job(&self, job: dom::ImageBitmapJob) {
        self.canvas_encoder
            .send_bitmap_to_worker(job, std::sync::Weak::clone(&self.tasks));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "worker engine setup binds scheduler wakers, terminator, console sink, and canvas layout"
)]
fn setup_worker_engine(
    make: WorkerEngineMake,
    settings: EngineSettings,
    kind: dom::WorkerKind,
    tasks: &Arc<WorkerScheduler>,
    shared: &Shared,
    fonts: WorkerFonts,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    local_root: Option<LocalFrameToken>,
) -> (
    Box<dyn WorkerEngine>,
    Arc<crate::task_queue::PlatformTasksPosted>,
) {
    let mut engine = make(settings, kind);
    let webgl = scheduler.webgl().map(|webgl| {
        let tasks = Arc::downgrade(tasks);
        webgl.of_worker(Arc::new(move || {
            if let Some(tasks) = tasks.upgrade() {
                post_task(&tasks, WorkerTask::WebGlNews);
            }
        }))
    });
    let waits = webgl.as_ref().map(WebGlOfThread::waits);
    let platform_posted = Arc::new(crate::task_queue::PlatformTasksPosted::default());
    let weak_tasks = Arc::downgrade(tasks);
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            task_waker: Some(Box::new(move |number, at| {
                let Some(tasks) = weak_tasks.upgrade() else {
                    return;
                };
                let task = WorkerTask::DomTask { number };
                match at {
                    Some(at) => {
                        if tasks.post_at(WorkerQueue::Dom, task, at).is_err() {
                            // Worker thread already exited; delayed task is dropped.
                        }
                    }
                    None => post_task(&tasks, task),
                }
            })),
            platform_task_waker: Some(platform_task_waker(tasks, &platform_posted)),
            console_sink: Some(Box::new(|message| {
                let kind = if message.uncaught {
                    "uncaught"
                } else {
                    "console"
                };
                crate::render_thread::print_console(
                    kind,
                    &message.text,
                    &message.url,
                    message.line,
                );
            })),
            ..Default::default()
        },
        canvas_layout: Some(Box::new(WorkerCanvasLayout::new(
            fonts, to_browser, scheduler, webgl, local_root,
        ))),
    });
    let script = engine.terminator();
    *shared
        .terminator
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(move || {
        script();
        if let Some(waits) = &waits {
            waits.end();
        }
    }));
    (engine, platform_posted)
}

struct WorkerXhrStream {
    fetch_id: u64,
    head: Box<protocol::network::ResponseHead>,
    body_pipe: Option<ipc::data_pipe::Consumer>,
    completion: Option<protocol::network::CompletionStatus>,
}

fn worker_xhr_waker(
    tasks: &Arc<WorkerScheduler>,
    request_id: u64,
) -> impl Fn() + Send + Sync + 'static {
    let tasks = Arc::downgrade(tasks);
    move || {
        if let Some(tasks) = tasks.upgrade() {
            post_task(&tasks, WorkerTask::XhrBody { request_id });
        }
    }
}

struct WorkerFetch {
    id: u64,
    keepalive: bool,
    is_xhr: bool,
    streaming: bool,
    /// What it asked for, which its redirects' violations name.
    url: String,
}

/// What a worker's fetch is, for its response to be taken: a
/// [`WorkerFetch`] but what it asked for.
#[derive(Clone, Copy)]
struct WorkerFetchKind {
    id: u64,
    keepalive: bool,
    is_xhr: bool,
}

impl WorkerFetch {
    fn kind(&self) -> WorkerFetchKind {
        WorkerFetchKind {
            id: self.id,
            keepalive: self.keepalive,
            is_xhr: self.is_xhr,
        }
    }
}

/// A module of a worker's on its way (`WorkerGlobalHost::start_module_fetch`).
struct ModuleFetch {
    /// What it asked for, which its redirects' violations name.
    url: String,
    /// JavaScript, JSON, or CSS module script type.
    module_type: dom::ModuleType,
    /// Of its module worker's graph (HTML's outside settings), not an
    /// `import()`'s.
    outside: bool,
}

fn new_worker_fetch_streams(
    tasks: &Arc<WorkerScheduler>,
    to_browser: BrowserSender,
    worker_token: WorkerToken,
    keepalive_fetches: Rc<RefCell<HashMap<u64, u64>>>,
    loads: LoadTimings,
) -> Rc<RefCell<crate::fetch_stream::FetchStreamManager>> {
    let wake_tasks = Arc::downgrade(tasks);
    let cancel_tasks = Arc::downgrade(tasks);
    crate::fetch_stream::FetchStreamManager::new(
        Arc::new(move |stream_id| {
            if let Some(tasks) = wake_tasks.upgrade() {
                post_task(&tasks, WorkerTask::FetchStreamReadable { stream_id });
            }
        }),
        move |request_id| {
            if let Some(fetch_id) = keepalive_fetches.borrow_mut().remove(&request_id)
                && let Some(tasks) = cancel_tasks.upgrade()
            {
                post_task(&tasks, WorkerTask::KeepaliveFinished { fetch_id });
            }
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_browser.send(RendererHostMsg::CancelResource {
                request_id,
                worker: Some(worker_token),
                client_gone: false,
            });
        },
        move |record| loads.ended(record.request_id, &record.end()),
    )
}

fn read_worker_xhr_stream(
    engine: &mut dyn WorkerEngine,
    loads: &LoadTimings,
    tasks: &Arc<WorkerScheduler>,
    fetches: &RefCell<HashMap<u64, WorkerFetch>>,
    xhr_streams: &RefCell<HashMap<u64, WorkerXhrStream>>,
    request_id: u64,
) {
    use ipc::data_pipe::Read;
    const BYTES_PER_TASK: usize = 1024 * 1024;
    let mut read = 0usize;
    loop {
        let step = {
            let mut streams = xhr_streams.borrow_mut();
            let Some(stream) = streams.get_mut(&request_id) else {
                break;
            };
            let left = BYTES_PER_TASK.saturating_sub(read);
            if left == 0 {
                (worker_xhr_waker(tasks, request_id))();
                break;
            }
            match stream.body_pipe.as_mut() {
                Some(pipe) => match pipe.read(left) {
                    Read::Data(bytes) => Some((stream.fetch_id, bytes)),
                    Read::Empty => {
                        pipe.watch(worker_xhr_waker(tasks, request_id));
                        None
                    }
                    Read::Done => {
                        stream.body_pipe = None;
                        None
                    }
                },
                None => None,
            }
        };
        let Some((fetch_id, bytes)) = step else {
            break;
        };
        read = read.saturating_add(bytes.len());
        engine.xhr_response_chunk(fetch_id, &bytes);
    }
    maybe_finish_worker_xhr_stream(engine, loads, fetches, xhr_streams, request_id);
}

fn maybe_finish_worker_xhr_stream(
    engine: &mut dyn WorkerEngine,
    loads: &LoadTimings,
    fetches: &RefCell<HashMap<u64, WorkerFetch>>,
    xhr_streams: &RefCell<HashMap<u64, WorkerXhrStream>>,
    request_id: u64,
) {
    let finished = {
        let mut streams = xhr_streams.borrow_mut();
        let ready = streams
            .get(&request_id)
            .is_some_and(|s| s.body_pipe.is_none() && s.completion.is_some());
        if ready {
            streams.remove(&request_id)
        } else {
            None
        }
    };
    let Some(stream) = finished else {
        return;
    };
    fetches.borrow_mut().remove(&request_id);
    let ok = stream.completion.is_some_and(|status| {
        loads.ended(request_id, &LoadEnd::of_stream(&stream.head, &status));
        status.error.is_none()
    });
    add_ended_loads(engine, loads);
    engine.xhr_response_complete(stream.fetch_id, ok);
}

/// What the browser would have sent had worker `worker`'s load `id`
/// failed: a module's, its response a network error; another's (a
/// `fetch()`'s, an XHR's, an `EventSource`'s, which stream), its end with
/// one, which its stream's table takes if it has it.
/// What fails a request of `worker`'s that the channel didn't take: as one
/// the browser said failed would, in a task of its own after those posted
/// before (the caller may be in script).
fn not_sent_in(tasks: &Arc<WorkerScheduler>, worker: WorkerToken) -> crate::blob::NotSent {
    let tasks = Arc::downgrade(tasks);
    Box::new(move |id, error| {
        if let Some(tasks) = tasks.upgrade() {
            post_task(
                &tasks,
                WorkerTask::Browser(Box::new(RendererMsg::RequestFailed {
                    id,
                    worker: Some(worker),
                    reason: error.into(),
                })),
            );
        }
    })
}

/// What the browser would have sent had worker `worker`'s request `id`
/// failed, by the table of its kind that has it: a blob read's
/// `NotReadableError`, a test blob's none, a load's network error. None for
/// a socket's, which fails in place (its end in the browser aborted too).
fn worker_request_failure(
    id: u64,
    worker: WorkerToken,
    websockets: &RefCell<crate::websocket::WebSocketManager>,
    blob_readers: &RefCell<crate::blob::BlobReaderManager>,
    fetches: &HashMap<u64, WorkerFetch>,
    module_fetches: &HashMap<u64, ModuleFetch>,
) -> Option<RendererMsg> {
    if websockets.borrow_mut().request_failed(id) {
        return None;
    }
    if let Some(event) = blob_readers.borrow().request_failure(id) {
        return Some(RendererMsg::Blob {
            worker: Some(worker),
            event,
        });
    }
    Some(worker_load_failure(id, fetches, module_fetches, worker))
}

fn worker_load_failure(
    id: u64,
    fetches: &HashMap<u64, WorkerFetch>,
    module_fetches: &HashMap<u64, ModuleFetch>,
    worker: WorkerToken,
) -> RendererMsg {
    let error = NetError::new(NetErrorCode::Failed, String::new());
    let streaming = fetches
        .get(&id)
        .map_or(!module_fetches.contains_key(&id), |fetch| fetch.streaming);
    crate::loader::load_failure(id, Some(worker), streaming, error)
}

impl WorkerRuntime {
    fn run_loop(
        &mut self,
        tasks: &Arc<WorkerScheduler>,
        shared: &Shared,
        outside_csp: &OutsideCsp,
        to_browser: &BrowserSender,
        mut ran: bool,
        start: &mut StartAnswer,
    ) -> bool {
        let WorkerRuntime {
            engine,
            platform_posted,
            worker_token,
            closing,
            fetches,
            xhr_streams,
            module_fetches,
            keepalive_fetches,
            idb_throttle,
            blob_readers,
            websockets,
            event_sources,
            fetch_streams,
            workers,
            loads,
            outside_loads,
            begin_frame_sub: begin_frame,
        } = self;
        let engine: &mut dyn WorkerEngine = &mut **engine;
        let worker_token = *worker_token;
        let mut failed = false;
        // The heads of the `fetch()`es whose body script doesn't get, till
        // their loads end (the main thread's `InlineFetchHeads`).
        let mut inline_heads = HashMap::new();
        loop {
            // What its DOM has for its console (a Content Security Policy's
            // violations), since the task before: printed, as its script's
            // console is (it has no log of its own).
            for note in engine.take_console_notes() {
                let text = note.text.trim_end_matches('\n');
                crate::render_thread::print_console("console", text, &note.url, 0);
            }
            engine.drain_pending_csp_reports();
            if shared.stopping() {
                break;
            }
            // Those that nobody hears of: cancelled or refused.
            add_ended_loads(engine, loads);
            outside_loads.tell();
            // Closed by its script or the task before (Blink's `WorkerThread::
            // DidProcessTask`): flush pending placeholder-linked `OffscreenCanvas`
            // objects first so a final draw followed immediately by `self.close()`
            // is not lost, then discard queued tasks and exit (HTML's "close a
            // worker").
            if closing.get() {
                engine.flush_dirty_placeholders();
                tasks.close();
                break;
            }
            if let Some(sub) = begin_frame.as_mut() {
                sub.set_needs(engine.has_animation_frames() || engine.has_dirty_placeholders());
            } else {
                // Workers without a compositor `BeginFrame` subscription (for
                // instance unit tests with no local root) still flush per task so
                // updates cannot be stranded.
                engine.flush_dirty_placeholders();
            }
            engine.end_webgl_task();
            engine.release_canvases();
            let wanted = |queue| ran || queue != WorkerQueue::Owner;
            // A task of the DOM's due a while ago with nothing in the scheduler
            // for it never runs (its token was lost), and nothing else says
            // so: debug builds stop there, as the main thread does. Due 5 ms
            // ago, past the clocks' rounding.
            #[cfg(debug_assertions)]
            assert!(
                !tasks.has_lost_task(|| engine.has_dom_task_due_for(5.0)),
                "a task of the worker's DOM is due with nothing in its scheduler to run it"
            );
            if !tasks.has_task(wanted) {
                websockets.borrow_mut().flush_retire_epoch();
            }
            let Some(task) = tasks.next(wanted, None) else {
                continue;
            };
            // A message from the browser, as the worker's thread takes it.
            let _span = match &task {
                WorkerTask::Browser(msg) => {
                    trace_event::trace_event!("Receive", message = %Named(&**msg))
                }
                _ => None,
            };
            match task {
                WorkerTask::Message(message) => engine.post_message(message),
                WorkerTask::Connect(port) => engine.dispatch_connect(port),
                WorkerTask::Stop => break,
                WorkerTask::DomTask { number } => {
                    engine.run_dom_task(number);
                }
                // Each a task of the DOM's, numbered now (a token each).
                WorkerTask::PortMessages => engine.port_messages_arrived(),
                WorkerTask::PortEpochBarrier(barrier) => drop(barrier),
                WorkerTask::CanvasEncoded { id, file } => engine.canvas_encoded(id, file),
                WorkerTask::ImageBitmapReady { id, bitmap } => {
                    engine.image_bitmap_ready(id, bitmap.map(|b| *b));
                }
                WorkerTask::CryptoReady { id, outcome } => {
                    engine.crypto_ready(id, *outcome);
                }
                WorkerTask::BeginFrame { frame_time } => {
                    // While the GPU is behind, what is drawn now would only wait: this
                    // frame has nothing of the worker's, and what it has yet to do is
                    // for the next (Blink's `CanvasResourceDispatcher`).
                    if !engine.is_webgl_behind() {
                        engine.run_animation_frames(frame_time);
                        if !shared.stopping() {
                            // HTML dedicated-worker "update the rendering": raster and
                            // commit dirty placeholder `OffscreenCanvas` frames once
                            // per `BeginFrame`, right after animation frame callbacks.
                            engine.flush_dirty_placeholders();
                        }
                    }
                    if !closing.get()
                        && !shared.stopping()
                        && let Some(sub) = begin_frame.as_mut()
                    {
                        sub.finish_frame(engine.has_animation_frames());
                    }
                }
                WorkerTask::WebGlNews => engine.webgl_news(),
                WorkerTask::CanvasesLost => engine.canvases_lost(),
                WorkerTask::PlatformTasks(priority) => {
                    platform_posted.of(priority).store(false, Ordering::Release);
                    engine.run_platform_tasks(priority);
                }
                // What a worker it made sends its `Worker`, as the main thread
                // takes it (`RenderThread::worker_event`).
                WorkerTask::Child { id: child, event } => match *event {
                    WorkerEvent::Message(message) => engine.worker_message(child, message),
                    WorkerEvent::Error(error) => engine.worker_error(child, &error),
                    WorkerEvent::CspViolations(violations) => {
                        engine.worker_csp_violations(child, violations);
                    }
                    WorkerEvent::LoadsEnded(loads) => engine.worker_loads_ended(child, loads),
                    WorkerEvent::Closed => {
                        engine.worker_closed(child);
                        workers.forget(child);
                    }
                    WorkerEvent::ScriptFailed => {
                        engine.worker_script_failed(child);
                        workers.forget(child);
                    }
                },
                WorkerTask::XhrBody { request_id } => {
                    read_worker_xhr_stream(engine, loads, tasks, fetches, xhr_streams, request_id);
                }
                WorkerTask::BlobPipeReadable { read_id } => {
                    if let Some(event) =
                        crate::blob::BlobReaderManager::drain(blob_readers, read_id)
                    {
                        if crate::websocket::WebSocketManager::owns_blob_read(read_id) {
                            for (socket_id, ev) in
                                websockets.borrow_mut().on_blob_read_event(read_id, event)
                            {
                                engine.queue_websocket_event(socket_id, ev);
                            }
                        } else {
                            engine.blob_read_event(read_id, event);
                        }
                    }
                }
                WorkerTask::WebSocketLocalEvents => {
                    for (socket_id, ev) in websockets.borrow_mut().drain_pending_events() {
                        engine.queue_websocket_event(socket_id, ev);
                    }
                }
                WorkerTask::EventSourceReadable { connection_id } => {
                    let drained = event_sources.borrow_mut().drain_step(connection_id);
                    match drained {
                        crate::eventsource::EventSourceDrainEvent::Chunk {
                            connection_id,
                            bytes,
                        } => {
                            let _ = engine.event_source_chunk(connection_id, &bytes);
                        }
                        crate::eventsource::EventSourceDrainEvent::Complete {
                            connection_id,
                            status,
                        } => {
                            engine.event_source_complete(connection_id, status.error);
                        }
                        crate::eventsource::EventSourceDrainEvent::Pending => {}
                    }
                }
                WorkerTask::EventSourceLocalEvents => {
                    let completions = event_sources.borrow_mut().take_local_completions();
                    for (connection_id, status) in completions {
                        engine.event_source_complete(connection_id, status.error);
                    }
                }
                WorkerTask::BroadcastChannel(delivered) => {
                    let _ = engine.queue_broadcast_channel_delivery(
                        delivered.target_channel_id,
                        delivered.origin,
                        delivered.payload,
                    );
                }
                WorkerTask::FetchStreamReadable { stream_id } => {
                    if let Some(event) =
                        crate::fetch_stream::FetchStreamManager::drain(fetch_streams, stream_id)
                    {
                        // Its load was told of as it was over, before this
                        // (only a record for DevTools waits for the body).
                        engine.fetch_stream_event(stream_id, event);
                    }
                }
                WorkerTask::KeepaliveFinished { fetch_id } => {
                    engine.fetch_keepalive_finished(fetch_id);
                }
                WorkerTask::Browser(msg) => match *msg {
                    RendererMsg::ResourceResponseHead {
                        request_id,
                        head,
                        body_pipe,
                        ..
                    } => {
                        let es_conn = event_sources.borrow_mut().respond(request_id, &head);
                        if let Some(connection_id) = es_conn {
                            if engine.event_source_response_head(connection_id, *head) {
                                event_sources
                                    .borrow_mut()
                                    .attach_pipe(connection_id, body_pipe);
                            }
                            continue;
                        }
                        let entry = fetches.borrow().get(&request_id).map(WorkerFetch::kind);
                        let Some(entry) = entry else {
                            continue;
                        };
                        if !entry.is_xhr {
                            fetches.borrow_mut().remove(&request_id);
                            // An opaque one's never comes: its load goes on to
                            // its end, as on the main thread
                            // (`did_receive_resource_head`).
                            let has_no_body = matches!(head.status, 101 | 103 | 204 | 205 | 304)
                                || head.tainting == ResponseTainting::Opaque;
                            let fetched = if has_no_body {
                                let fetched = crate::loader::fetched_response_from_head(
                                    &head,
                                    dom_api::FetchedResponseBody::Inline(std::sync::Arc::from(
                                        &[][..],
                                    )),
                                );
                                inline_heads.insert(request_id, head);
                                fetched
                            } else {
                                if entry.keepalive {
                                    keepalive_fetches.borrow_mut().insert(request_id, entry.id);
                                }
                                let fetched = crate::loader::fetched_response_from_head(
                                    &head,
                                    dom_api::FetchedResponseBody::Stream(request_id),
                                );
                                crate::fetch_stream::FetchStreamManager::register(
                                    fetch_streams,
                                    request_id,
                                    head,
                                    body_pipe,
                                    false,
                                );
                                fetched
                            };
                            engine.fetch_response(entry.id, Ok(fetched));
                            continue;
                        }
                        let fetch_id = entry.id;
                        let xhr_head = crate::loader::xhr_response_head(&head);
                        xhr_streams.borrow_mut().insert(
                            request_id,
                            WorkerXhrStream {
                                fetch_id,
                                head,
                                body_pipe: Some(body_pipe),
                                completion: None,
                            },
                        );
                        engine.xhr_response_head(fetch_id, xhr_head);
                        read_worker_xhr_stream(
                            engine,
                            loads,
                            tasks,
                            fetches,
                            xhr_streams,
                            request_id,
                        );
                    }
                    RendererMsg::ResourceComplete {
                        request_id, status, ..
                    } => {
                        if event_sources.borrow().owns_request(request_id) {
                            let completed =
                                event_sources.borrow_mut().on_complete(request_id, status);
                            if let Some((connection_id, status)) = completed {
                                engine.event_source_complete(connection_id, status.error);
                            }
                            continue;
                        }
                        let unmatched = {
                            let mut streams = xhr_streams.borrow_mut();
                            if let Some(stream) = streams.get_mut(&request_id) {
                                if status.error.is_some() {
                                    stream.body_pipe = None;
                                }
                                stream.completion = Some(status);
                                None
                            } else {
                                Some(status)
                            }
                        };
                        let Some(status) = unmatched else {
                            maybe_finish_worker_xhr_stream(
                                engine,
                                loads,
                                fetches,
                                xhr_streams,
                                request_id,
                            );
                            continue;
                        };
                        if let Some(fetch_id) = keepalive_fetches.borrow_mut().remove(&request_id) {
                            engine.fetch_keepalive_finished(fetch_id);
                        }
                        // Its end, if it wasn't a stream's, is told of by what it
                        // had: a head, or nothing.
                        if !fetch_streams.borrow().contains(request_id) {
                            let head: Option<Box<_>> = inline_heads.remove(&request_id);
                            let end = head.as_deref().map_or(LoadEnd::stopped(None), |head| {
                                LoadEnd::of_stream(head, &status)
                            });
                            loads.ended(request_id, &end);
                        }
                        match crate::fetch_stream::FetchStreamManager::on_complete(
                            fetch_streams,
                            request_id,
                            status,
                        ) {
                            crate::fetch_stream::FetchCompleteOutcome::Ready(event) => {
                                add_ended_loads(engine, loads);
                                engine.fetch_stream_event(request_id, event);
                            }
                            crate::fetch_stream::FetchCompleteOutcome::Deferred => {}
                            crate::fetch_stream::FetchCompleteOutcome::Unknown => {
                                add_ended_loads(engine, loads);
                                // Drop `fetches` borrow before running script (`onerror`
                                // may synchronously call `xhr.send()`).
                                let entry = fetches.borrow_mut().remove(&request_id);
                                if let Some(entry) = entry {
                                    if entry.is_xhr {
                                        engine.xhr_response_complete(entry.id, false);
                                    } else {
                                        engine.fetch_response(entry.id, Err(()));
                                    }
                                }
                            }
                        }
                    }
                    // A `fetch()`'s: its promise settled.
                    RendererMsg::ResourceResponse {
                        request_id, result, ..
                    } => {
                        // Its own or, a static import's, its creator's.
                        let end = LoadEnd::of_result(&result);
                        loads.ended(request_id, &end);
                        add_ended_loads(engine, loads);
                        outside_loads.timings.ended(request_id, &end);
                        outside_loads.tell();
                        let fetch = fetches.borrow_mut().remove(&request_id);
                        if let Some(fetch) = fetch {
                            engine
                                .fetch_response(fetch.id, crate::loader::fetched_response(&result));
                        } else {
                            // Drop the `RefMut` guard before calling `engine.module_fetched`
                            // because settling a dynamic `import()` runs microtasks that may
                            // synchronously start another module fetch and borrow `module_fetches`.
                            let module_fetch = module_fetches.borrow_mut().remove(&request_id);
                            if let Some(fetch) = module_fetch {
                                let module =
                                    crate::loader::module_loaded(&result, fetch.module_type);
                                // Its graph, if it was the last of it: its
                                // `Worker`'s messages may come now.
                                match engine.module_fetched(request_id, module) {
                                    Some(true) => {
                                        if !ran {
                                            ran = true;
                                            if !closing.get()
                                                && let WorkerToken::Shared(token) = worker_token
                                            {
                                                start.tell(
                                                    to_browser,
                                                    RendererHostMsg::SharedWorkerStarted {
                                                        worker: token,
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    Some(false) => {
                                        failed = true;
                                        break;
                                    }
                                    None => {}
                                }
                            }
                        }
                    }
                    RendererMsg::ReceivedRedirect {
                        request_id,
                        redirect,
                        ..
                    } => {
                        loads.redirected(request_id, &redirect.response);
                        outside_loads
                            .timings
                            .redirected(request_id, &redirect.response);
                        worker_redirect_received(
                            engine,
                            tasks,
                            fetches,
                            module_fetches,
                            outside_csp,
                            to_browser,
                            worker_token,
                            request_id,
                            &redirect.new_url,
                            redirect.insecure_scheme_was_upgraded,
                        );
                    }
                    // What its policies found at a redirect the browser followed
                    // of an `EventSource`'s connection.
                    RendererMsg::ContentSecurityPolicyViolations {
                        request_id,
                        violations,
                        ..
                    } => {
                        let connection = event_sources.borrow().connection_for_request(request_id);
                        if let Some(connection_id) = connection {
                            let violations = violations
                                .iter()
                                .filter_map(
                                    protocol::content_security_policy::WireCspViolation::to_site,
                                )
                                .collect();
                            engine.event_source_csp_violations(connection_id, violations);
                        }
                    }
                    RendererMsg::IndexedDb { event, .. } => {
                        idb_throttle.borrow_mut().on_client_event(0, &event);
                        let transport = blob_readers.borrow().transport();
                        let adopted = crate::blob::adopt_idb_client_event(Some(&transport), event);
                        engine.indexed_db_event(adopted);
                    }
                    RendererMsg::StorageEstimate {
                        request_id,
                        estimate,
                        ..
                    } => engine.storage_estimate(request_id, estimate),
                    RendererMsg::WebSocket { event, .. } => {
                        for (socket_id, ev) in websockets.borrow_mut().on_client_event(event) {
                            engine.queue_websocket_event(socket_id, ev);
                        }
                    }
                    RendererMsg::DeliverReport {
                        request_id, report, ..
                    } => {
                        engine.deliver_report(&report);
                        if let Some(request_id) = request_id
                            && to_browser
                                .send(RendererHostMsg::ReportDelivered { request_id })
                                .is_err()
                        {
                            // Browser channel closed during worker teardown.
                        }
                    }
                    RendererMsg::Blob { event, .. } => {
                        match crate::blob::BlobReaderManager::on_client_event(blob_readers, event) {
                            crate::blob::BlobDispatch::None => {}
                            crate::blob::BlobDispatch::Read(read_id, event) => {
                                if crate::websocket::WebSocketManager::owns_blob_read(read_id) {
                                    for (socket_id, ev) in
                                        websockets.borrow_mut().on_blob_read_event(read_id, event)
                                    {
                                        engine.queue_websocket_event(socket_id, ev);
                                    }
                                } else {
                                    engine.blob_read_event(read_id, event);
                                }
                            }
                            crate::blob::BlobDispatch::TestBlob { request_id, blob } => {
                                engine.test_blob_acquired(request_id, blob);
                            }
                        }
                    }
                    // A request of its failed: as the browser's answer would
                    // have come, after what is queued.
                    RendererMsg::RequestFailed { id, .. } => {
                        idb_throttle.borrow_mut().on_request_failed(id);
                        let failure =
                            engine_request_failure(id, worker_token, engine).or_else(|| {
                                worker_request_failure(
                                    id,
                                    worker_token,
                                    websockets,
                                    blob_readers,
                                    &fetches.borrow(),
                                    &module_fetches.borrow(),
                                )
                            });
                        if let Some(failure) = failure {
                            post_task(tasks, WorkerTask::Browser(Box::new(failure)));
                        }
                    }
                    // An answer to a load it no longer waits for.
                    _ => {}
                },
            }
        }
        failed
    }
}

/// What tells `engine` its request `id`, of a kind in its own tables, failed;
/// none if it waits on no such one.
fn engine_request_failure(
    id: u64,
    worker_token: WorkerToken,
    engine: &mut dyn WorkerEngine,
) -> Option<RendererMsg> {
    let worker = Some(worker_token);
    if let Some(event) = engine.indexed_db_request_failure(id) {
        return Some(RendererMsg::IndexedDb {
            worker,
            scope_id: 0,
            event,
        });
    }
    engine
        .awaits_storage_estimate(id)
        .then_some(RendererMsg::StorageEstimate {
            request_id: id,
            worker,
            estimate: None,
        })
}

/// A redirect of a worker's load `request_id` to `url`, which its thread
/// follows if its policies let it, as its DOM asked the request (a
/// `fetch()`'s and an XHR's script's connection, an `import()`'s graph's a
/// script), or its creator's, a static import of its graph
/// (`outside_csp`); else the browser's load is stopped, and it ends as the
/// browser refusing it would have answered, after what is queued (Blink's
/// `ResourceLoader::WillFollowRedirect`). Nothing for a load it no longer
/// waits for.
#[expect(
    clippy::too_many_arguments,
    reason = "the worker loop's engine, queue and fetch tables, as its loop has them"
)]
fn worker_redirect_received(
    engine: &mut dyn WorkerEngine,
    tasks: &Arc<WorkerScheduler>,
    fetches: &RefCell<HashMap<u64, WorkerFetch>>,
    module_fetches: &RefCell<HashMap<u64, ModuleFetch>>,
    outside_csp: &OutsideCsp,
    to_browser: &BrowserSender,
    worker_token: WorkerToken,
    request_id: u64,
    url: &str,
    insecure_scheme_was_upgraded: bool,
) {
    // What it asked for, whether its graph's static import (its creator's
    // policies'), its CSP destination, whether its response streams, and its
    // Mixed Content resource kind.
    let fetch = fetches.borrow().get(&request_id).map(|fetch| {
        let kind = if fetch.is_xhr {
            site::mixed_content::ResourceKind::Xhr
        } else {
            site::mixed_content::ResourceKind::Fetch
        };
        (
            fetch.url.clone(),
            false,
            site::csp::RequestDestination::Empty,
            fetch.streaming,
            kind,
        )
    });
    let asked = fetch.or_else(|| {
        module_fetches.borrow().get(&request_id).map(|module| {
            let (csp_dest, kind) = match module.module_type {
                dom::ModuleType::Json => (
                    site::csp::RequestDestination::Empty,
                    site::mixed_content::ResourceKind::Fetch,
                ),
                dom::ModuleType::Css => (
                    site::csp::RequestDestination::Style,
                    site::mixed_content::ResourceKind::Style,
                ),
                dom::ModuleType::JavaScript => (
                    if module.outside {
                        site::csp::RequestDestination::Worker
                    } else {
                        site::csp::RequestDestination::Script
                    },
                    site::mixed_content::ResourceKind::Script,
                ),
            };
            (module.url.clone(), module.outside, csp_dest, false, kind)
        })
    });
    let Some((asked, outside, csp_dest, streaming, kind)) = asked else {
        return;
    };
    let pre_upgrade = insecure_scheme_was_upgraded
        .then(|| {
            url::Url::parse(url)
                .ok()
                .and_then(|u| site::mixed_content::downgrade_https_url_to_http(&u))
                .map(String::from)
        })
        .flatten();
    let refused_code = if outside {
        if !outside_csp.allows_with_pre_upgrade(csp_dest, &asked, url, true, pre_upgrade.as_deref())
        {
            Some(NetErrorCode::BlockedByCsp)
        } else if !outside_csp.allows_mixed_content(&asked, url, true) {
            Some(NetErrorCode::BlockedByMixedContent)
        } else {
            None
        }
    } else if !engine.csp_allows_redirect_with_pre_upgrade(
        csp_dest,
        &asked,
        url,
        pre_upgrade.as_deref(),
    ) {
        Some(NetErrorCode::BlockedByCsp)
    } else if !engine.mixed_content_allows_redirect(kind, &asked, url) {
        Some(NetErrorCode::BlockedByMixedContent)
    } else {
        None
    };
    let msg = if refused_code.is_none() {
        RendererHostMsg::FollowRedirect {
            request_id,
            worker: Some(worker_token),
        }
    } else {
        RendererHostMsg::CancelResource {
            request_id,
            worker: Some(worker_token),
            client_gone: false,
        }
    };
    // Refused whether or not the browser hears: one that is gone has no
    // load left to stop.
    match to_browser.send(msg) {
        Ok(()) | Err(_) => {}
    }
    if let Some(code) = refused_code {
        let error = NetError::new(code, asked);
        post_task(
            tasks,
            WorkerTask::Browser(Box::new(crate::loader::load_failure(
                request_id,
                Some(worker_token),
                streaming,
                error,
            ))),
        );
    }
}

/// A worker's main script, as it came: a classic script, or a module
/// worker's graph's root and the credentials mode of its descendants.
enum MainScript {
    Classic(WorkerScript),
    Module(dom_api::module::FetchedModule, dom::ScriptCors),
}

/// The request for the main script of the worker `start` makes, for a
/// `worker`, same-origin with its owner: a classic one's of credentials
/// same-origin (HTML's "fetch a classic worker script"), a module
/// worker's of its `credentials` ("fetch a module worker script graph"'s
/// root).
fn script_request(start: &WorkerStart) -> Option<ResourceRequest> {
    let mut request =
        ResourceRequest::try_new(start.url.as_str(), RequestDestination::Worker).ok()?;
    match start.module {
        None => {
            request.mode = RequestMode::SameOrigin;
            request.credentials = CredentialsMode::SameOrigin;
        }
        // HTML's "fetch a module worker script graph": its root
        // same-origin too ("fetch a single module script" of a worker's
        // top level), with its `credentials`.
        Some(credentials) => {
            request.mode = RequestMode::SameOrigin;
            request.credentials = crate::loader::script_credentials(credentials);
        }
    }
    request.initiator = Some(
        start
            .owner_origin
            .as_ref()
            .map_or_else(|| "null".to_owned(), url::Origin::ascii_serialization),
    );
    request.referrer = crate::loader::sanitize_referrer_for_request(
        start.owner_referrer.as_deref(),
        RequestDestination::Worker,
        request.initiator.as_deref(),
    );
    // Window owners snapshot `.effective()` so a later `<meta name="referrer">`
    // cannot race with `DidUpdateReferrerPolicy`. Worker owners have no `<meta>`
    // and keep `Default` so Browser's authoritative `TrustedParams::referrer_policy`
    // (including cross-document `blob:` makers) governs nested worker fetches.
    request.referrer_policy = if start.owner_document.is_some() {
        start.owner_referrer_policy
    } else {
        protocol::network::ReferrerPolicy::Default
    };
    request.upgrade_if_insecure = start
        .owner_insecure_requests_policy
        .upgrades_insecure_requests();
    Some(request)
}

/// A worker's script, its main one or one `importScripts()` asked for.
struct WorkerScript {
    source: String,
    /// After redirects: its global's, for the main one.
    url: url::Url,
    tainting: ResponseTainting,
}

/// Validates a fetched classic `SharedWorker` main script (HTTP 2xx, strict
/// JavaScript MIME type for `http:`/`https:` per HTML's "fetch a classic
/// worker script", allowing any MIME type for `data:` and `blob:`) and decodes
/// its text using BOM/charset with UTF-8 fallback. Returns `(source, final_url)`.
pub(crate) fn decode_classic_worker_script(result: &LoadResult) -> Option<(String, url::Url)> {
    let script = classic_worker_script(result)?;
    Some((script.source, script.url))
}

/// Validates a browser-fetched module worker root script (2xx status and strict
/// JavaScript MIME type per HTML's "fetch a single module script") and decodes
/// it as UTF-8 with BOM removal. Returns `(source, final_url)`.
pub(crate) fn decode_module_worker_script(result: &LoadResult) -> Option<(String, url::Url)> {
    let fetched = crate::loader::module_loaded(result, dom::ModuleType::JavaScript)?;
    Some((fetched.source, fetched.url))
}

/// HTML's "fetch a classic worker script" (`WorkerClassicScriptLoader`):
/// requires HTTP 2xx and, for `http:`/`https:` URLs, a JavaScript MIME type
/// (local `data:` and `blob:` schemes allow any MIME type so untyped `Blob`
/// workers continue to run). Decodes using BOM/charset with UTF-8 fallback.
fn classic_worker_script(result: &LoadResult) -> Option<WorkerScript> {
    let response = result.as_ref().ok()?;
    if !(200..300).contains(&response.head.status) {
        return None;
    }
    let url = url::Url::parse(&response.head.url).ok()?;
    let mime = response.head.mime_type.as_str();
    if matches!(url.scheme(), "http" | "https") && !dom_api::is_javascript_mime_type(mime) {
        return None;
    }
    let source = dom_api::encoding::decode_script(
        response.head.charset.as_deref(),
        &response.body,
        encoding_rs::UTF_8,
    );
    Some(WorkerScript {
        source,
        url,
        tainting: response.head.tainting,
    })
}

/// HTML's "fetch a classic worker-imported script" (`importScripts()`):
/// requires HTTP 2xx and a JavaScript MIME type for all schemes including
/// `data:` and `blob:` URLs. Decodes using BOM/charset with UTF-8 fallback.
fn imported_worker_script(result: &LoadResult) -> Option<WorkerScript> {
    let response = result.as_ref().ok()?;
    if !(200..300).contains(&response.head.status) {
        return None;
    }
    let url = url::Url::parse(&response.head.url).ok()?;
    let mime = response.head.mime_type.as_str();
    if !dom_api::is_javascript_mime_type(mime) {
        return None;
    }
    let source = dom_api::encoding::decode_script(
        response.head.charset.as_deref(),
        &response.body,
        encoding_rs::UTF_8,
    );
    Some(WorkerScript {
        source,
        url,
        tainting: response.head.tainting,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dedicated worker's Content Security Policies: its owner's for a
    /// script of a local scheme, whatever its response says; else its
    /// script's response's, with the response's `'self'` and what parsing
    /// said. A response with more than a worker carries, which the browser
    /// doesn't let through, allows the worker nothing.
    #[test]
    fn a_dedicated_workers_policies_are_its_scripts_or_its_owners() {
        use site::csp::{
            Directive, Disposition, MAX_POLICIES, MAX_POLICY_TEXT_BYTES, Policy, SelfSource,
        };

        let owner: Arc<[Policy]> = site::csp::of_headers(
            &SelfSource::new("https", "owner.test", Some(443)),
            &[(
                "content-security-policy".to_owned(),
                "img-src 'self'".to_owned(),
            )],
        )
        .into();
        let policies = |url: &str, headers: &[(&str, &str)]| {
            let headers: Vec<(String, String)> = headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            dedicated_worker_content_security_policies(
                &url::Url::parse(url).unwrap(),
                &headers,
                &owner,
            )
        };
        let csp = "content-security-policy";
        for local in [
            "blob:https://owner.test/0f5c",
            "data:text/javascript,",
            "about:blank",
        ] {
            let got = policies(local, &[(csp, "font-src *")]);
            assert_eq!(got.as_ref(), owner.as_ref(), "{local}");
        }
        let script = "https://script.test:8443/worker.js";
        let got = policies(
            script,
            &[
                ("content-security-policy-report-only", "font-src 'none'"),
                (csp, "script-src 'self'; nonsense"),
            ],
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].text(), "script-src 'self'; nonsense");
        assert_eq!(
            got[0].self_source(),
            &SelfSource::new("https", "script.test", Some(8443))
        );
        assert_eq!(got[0].errors().len(), 1, "for the console");
        assert_eq!(got[1].disposition(), Disposition::Report);
        assert!(policies(script, &[]).is_empty());
        // Not its owner's: a `file:` script's response has none.
        assert!(policies("file:///worker.js", &[]).is_empty());

        let most = vec!["img-src *"; MAX_POLICIES].join(",");
        assert_eq!(policies(script, &[(csp, &most)]).len(), MAX_POLICIES);
        let too_many = vec!["img-src *"; MAX_POLICIES + 1].join(",");
        let too_long = format!("img-src {}", "a".repeat(MAX_POLICY_TEXT_BYTES));
        for over in [too_many, too_long] {
            let got = policies(script, &[(csp, &over)]);
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].disposition(), Disposition::Enforce);
            let list = got[0].governing(Directive::ScriptSrcElem).unwrap().list;
            assert_eq!(list.to_string(), "'none'");
        }
    }

    /// Set as the slow engine's drop ends.
    static ENGINE_GONE: AtomicBool = AtomicBool::new(false);

    /// An engine that takes its time to go, and does nothing else.
    struct Slow;

    /// The methods of an engine that does nothing: each test engine's,
    /// beside what it does.
    macro_rules! idle_engine {
        () => {
            idle_engine!(but_hosts_and_script);

            fn bind_hosts(&mut self, _: dom_api::WorkerHostBundle) {}

            fn run_classic_script(&mut self, _: &ClassicScript<'_>) -> ScriptRunOutcome {
                ScriptRunOutcome::Ran
            }
        };
        (but_hosts_and_script) => {
            fn teardown(&mut self) {}

            fn create_global(
                &mut self,
                _: dom_api::WorkerGlobalParams,
                _: Box<dyn dom_api::WorkerGlobalHost>,
            ) {
            }

            fn post_message(&mut self, _: dom::SerializedMessage) {}

            fn fetch_response(&mut self, _: u64, _: Result<dom_api::FetchedResponse, ()>) {}

            fn crypto_ready(&mut self, _: u64, _: dom::CryptoOutcome) {}

            fn queue_websocket_event(&mut self, _: u64, _: dom::WebSocketEvent) -> bool {
                false
            }

            fn event_source_response_head(
                &mut self,
                _: u64,
                _: protocol::network::ResponseHead,
            ) -> bool {
                false
            }

            fn event_source_chunk(&mut self, _: u64, _: &[u8]) -> bool {
                false
            }

            fn event_source_complete(&mut self, _: u64, _: Option<protocol::network::NetError>) {}

            fn queue_broadcast_channel_delivery(
                &mut self,
                _: u64,
                _: String,
                _: std::sync::Arc<dom::BroadcastMessageData>,
            ) -> bool {
                false
            }

            fn run_dom_task(&mut self, _: u64) -> bool {
                false
            }

            fn port_messages_arrived(&mut self) {}

            fn has_dom_task_due_for(&mut self, _: f64) -> bool {
                false
            }

            fn terminator(&mut self) -> Box<dyn Fn() + Send> {
                Box::new(|| {})
            }

            fn take_harness_results(&mut self) -> Option<String> {
                None
            }
        };
    }

    impl WorkerEngine for Slow {
        idle_engine!();
    }

    impl Drop for Slow {
        fn drop(&mut self) {
            std::thread::sleep(std::time::Duration::from_millis(100));
            ENGINE_GONE.store(true, Ordering::Release);
        }
    }

    fn slow(_: EngineSettings, _: dom::WorkerKind) -> Box<dyn WorkerEngine> {
        Box::new(Slow)
    }

    /// A worker's script its thread takes (the browser reads none): one
    /// whose load failed, whose status isn't ok, or that isn't JavaScript
    /// is refused, though a classic `data:` or `blob:` URL's may be any
    /// type (a module's may not). Its URL is its response's, after
    /// redirects.
    #[test]
    fn a_workers_script_is_checked_and_decoded_on_its_thread() {
        let script = |url: &str, status: u16, mime: &str| -> LoadResult {
            Ok(protocol::network::ResourceResponse {
                head: protocol::network::ResponseHead {
                    url: url.to_owned(),
                    status,
                    mime_type: mime.to_owned(),
                    ..*crate::body_collector::tests::head(&[])
                },
                encoded_body_length: 0,
                body: protocol::BigBuffer::from_static(b"\xEF\xBB\xBFonconnect = 1;"),
            })
        };
        let http = "https://a.test/after.js";
        let data = "data:text/plain,onconnect = 1;";
        let classic = decode_classic_worker_script;
        let module = decode_module_worker_script;
        for decode in [classic, module] {
            let (source, url) = decode(&script(http, 200, "text/javascript")).unwrap();
            assert_eq!(source, "onconnect = 1;");
            assert_eq!(url.as_str(), http);
            assert!(decode(&script(http, 404, "text/javascript")).is_none());
            assert!(decode(&script(http, 200, "text/plain")).is_none());
            let failed = Err(protocol::network::NetError::new(
                protocol::network::NetErrorCode::ConnectionReset,
                "reset",
            ));
            assert!(decode(&failed).is_none());
        }
        assert!(classic(&script(data, 200, "text/plain")).is_some());
        assert!(module(&script(data, 200, "text/plain")).is_none());

        // `classic_worker_script` matches `decode_classic_worker_script`
        // (strict JS MIME for HTTP(S), any MIME for `data:`/`blob:`);
        // `imported_worker_script` requires JS MIME on all schemes.
        let blob = "blob:https://a.test/1234";
        assert!(classic_worker_script(&script(http, 200, "text/javascript")).is_some());
        assert!(classic_worker_script(&script(http, 200, "text/plain")).is_none());
        assert!(classic_worker_script(&script(http, 200, "")).is_none());
        assert!(classic_worker_script(&script(data, 200, "text/plain")).is_some());
        assert!(classic_worker_script(&script(blob, 200, "")).is_some());

        assert!(imported_worker_script(&script(http, 200, "text/javascript")).is_some());
        assert!(imported_worker_script(&script(http, 200, "text/plain")).is_none());
        assert!(imported_worker_script(&script(data, 200, "text/plain")).is_none());
        assert!(imported_worker_script(&script(data, 200, "text/javascript")).is_some());
        assert!(imported_worker_script(&script(blob, 200, "")).is_none());
        assert!(imported_worker_script(&script(blob, 200, "text/plain")).is_none());
        assert!(imported_worker_script(&script(blob, 200, "application/javascript")).is_some());
    }

    /// As the renderer goes, it stops its workers and waits for their
    /// threads: each has let go of its engine by then.
    #[test]
    fn the_renderer_waits_for_its_workers_threads() {
        let scheduler = Arc::new(MainThreadScheduler::default());
        let to_browser: protocol::control_channel::BrowserSender =
            crossbeam_channel::unbounded().0.into();
        let workers = Rc::new(Workers::new(
            Some(slow),
            EngineSettings { web_tests: false },
            Agent::default(),
            WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
            Arc::new(CanvasEncoder::new(scheduler.clone())),
            Arc::new(CryptoWorker::new(scheduler.clone())),
            Arc::new(crate::blob::RendererBlobTransport::new(
                to_browser.clone(),
                scheduler.request_ids(),
            )),
            scheduler,
            to_browser,
            Owner::Main,
            WorkerLoaders::Worker(1),
        ));
        workers.host().start_worker(WorkerStart {
            url: url::Url::parse("data:text/javascript,").unwrap(),
            name: String::new(),
            owner_origin: None,
            owner_document: None,
            owner_loader: None,
            module: None,
            owner_cross_origin_isolated: false,
            owner_is_secure_context: false,
            owner_prohibits_mixed_security_contexts: false,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_agent_cluster: Box::new(dom::AgentCluster::unique()),
            owner_referrer: None,
            owner_referrer_policy: dom::ReferrerPolicy::Default,
            owner_content_security_policies: Arc::default(),
        });
        workers.terminate_all();
        assert!(ENGINE_GONE.load(Ordering::Acquire));
    }

    /// A shared worker to start, whose script is `body`.
    fn make_shared_init(
        token: SharedWorkerToken,
        req_id: u64,
        body: &'static [u8],
    ) -> SharedWorkerInit {
        SharedWorkerInit {
            worker: token,
            browser_request_id: req_id,
            request_url: "data:text/javascript,1".to_owned(),
            name: String::new(),
            origin: "https://example.test".to_owned(),
            owner_origin: "https://example.test".to_owned(),
            opaque: false,
            module: false,
            credentials: protocol::network::CredentialsMode::SameOrigin,
            result: Ok(protocol::network::ResourceResponse {
                head: protocol::network::ResponseHead {
                    url: "data:text/javascript,1".to_owned(),
                    ..*crate::body_collector::tests::head(&[])
                },
                encoded_body_length: u64::try_from(body.len()).unwrap(),
                body: protocol::BigBuffer::from(body),
            }),
            body_pipe: None,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            referrer_policy: protocol::network::ReferrerPolicy::Default,
            owner_referrer_policy: protocol::network::ReferrerPolicy::Default,
            response_referrer_policy: None,
            content_security_policies: Default::default(),
            owner_content_security_policies: Default::default(),
        }
    }

    /// Shared workers with `engine`, and what the browser is told of them.
    fn make_shared_workers(
        engine: WorkerEngineMake,
        scheduler: Arc<MainThreadScheduler>,
    ) -> (
        SharedWorkers,
        crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
    ) {
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let to_browser: protocol::control_channel::BrowserSender = to_browser.into();
        let workers = SharedWorkers::new(
            Some(engine),
            EngineSettings { web_tests: false },
            Agent::default(),
            WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
            Arc::new(CanvasEncoder::new(scheduler.clone())),
            Arc::new(CryptoWorker::new(scheduler.clone())),
            Arc::new(crate::blob::RendererBlobTransport::new(
                to_browser.clone(),
                scheduler.request_ids(),
            )),
            scheduler,
            to_browser,
        );
        (workers, from_renderer)
    }

    /// Who hears what the engine that draws does.
    static DRAWS: Mutex<Option<crossbeam_channel::Sender<&str>>> = Mutex::new(None);

    /// An engine whose script makes a WebGL context, and which makes another once there is
    /// news of it.
    #[derive(Default)]
    struct Draws {
        layout: Option<Box<dyn dom_api::FrameLayout>>,
        contexts: Vec<Box<dyn webgl::Gpu>>,
    }

    impl Draws {
        fn says(what: &'static str) {
            let draws = DRAWS.lock().unwrap();
            draws.as_ref().unwrap().send(what).unwrap();
        }

        fn create(&mut self) {
            let wanted = webgl::Wanted {
                version: protocol::webgl::WebGlVersion::One,
                size: gfx::Size::new(1, 1),
                buffer: protocol::webgl::DrawingBufferAttributes::default(),
                may_take_place: true,
            };
            let layout = self.layout.as_mut().unwrap();
            match layout.create_webgl_context(wanted) {
                Ok((context, _)) => self.contexts.push(context),
                Err(_) => Self::says("there is none"),
            }
        }
    }

    impl WorkerEngine for Draws {
        idle_engine!(but_hosts_and_script);

        fn bind_hosts(&mut self, hosts: dom_api::WorkerHostBundle) {
            // They come in two parts.
            self.layout = self.layout.take().or(hosts.canvas_layout);
        }

        fn run_classic_script(&mut self, _: &ClassicScript<'_>) -> ScriptRunOutcome {
            self.create();
            Self::says("made");
            ScriptRunOutcome::Ran
        }

        fn end_webgl_task(&mut self) {
            Self::says("sends");
        }

        fn webgl_news(&mut self) {
            Self::says("news");
            self.create();
        }

        fn is_webgl_behind(&mut self) -> bool {
            self.contexts.iter().any(|context| context.is_behind())
        }

        fn run_animation_frames(&mut self, _: std::time::Instant) {
            Self::says("animates");
            for context in &self.contexts {
                context.present();
            }
        }
    }

    /// A GPU process that answers as its test does.
    struct ToTest(crossbeam_channel::Sender<protocol::webgl::ToWebGl>);

    impl crate::webgl::WebGlChannel for ToTest {
        fn wait_for_webgl(&self) -> Option<u64> {
            Some(1)
        }

        fn send(
            &self,
            _: u64,
            msg: &protocol::webgl::ToWebGl,
        ) -> Result<(), protocol::control_channel::SendError> {
            self.0.send(msg.clone()).unwrap();
            Ok(())
        }
    }

    /// What a worker draws goes at the end of its task, and it hears the news of its
    /// contexts as a task. Whoever stops it doesn't wait for a GPU process that is long to
    /// answer it.
    #[test]
    fn a_worker_draws_with_webgl() {
        use protocol::webgl::{Answer, Created, FromWebGl, Limits, WebGlClientMsg, WebGlMsg};
        const LONG: std::time::Duration = std::time::Duration::from_secs(30);

        let (says, said) = crossbeam_channel::unbounded();
        *DRAWS.lock().unwrap() = Some(says);
        let (to_gpu, sent) = crossbeam_channel::unbounded();
        let contexts = crate::webgl::WebGlContexts::new(ToTest(to_gpu));
        let scheduler = Arc::new(MainThreadScheduler::default());
        scheduler.set_webgl(contexts.clone());
        let (mut workers, _to_browser) =
            make_shared_workers(|_, _| Box::new(Draws::default()), scheduler);
        workers.create(make_shared_init(SharedWorkerToken([7; 16]), 1, b"1"));
        let asked = sent.recv_timeout(LONG).unwrap();
        assert!(matches!(asked.msg, WebGlMsg::Create { .. }));
        let (context, tell) = (asked.context, |msg| {
            let context = asked.context;
            contexts.received(1, FromWebGl { context, msg });
        });
        tell(WebGlClientMsg::Answer(Answer::Created(Box::new(Created {
            limits: Limits::LEAST,
            extensions: protocol::webgl::Extensions::NONE,
            webgl_2: None,
            has_astc_hdr: false,
            has_coherent_planes: false,
            is_antialiased: true,
        }))));
        let next = || said.recv_timeout(LONG).unwrap();
        assert_eq!([next(), next()], ["made", "sends"]);
        // A frame has nothing of a worker's while the GPU has two pictures yet to draw.
        let tasks = Arc::clone(&workers.running[&SharedWorkerToken([7; 16])].tasks);
        let animates = || {
            let frame_time = std::time::Instant::now();
            post_task(&tasks, WorkerTask::BeginFrame { frame_time });
            let does = next();
            assert!(does == "sends" || next() == "sends");
            does == "animates"
        };
        assert_eq!([(); 4].map(|()| animates()), [true, true, false, false]);
        let bytes = protocol::webgl::SHOWN_ON_THE_WAY.try_into().unwrap();
        tell(WebGlClientMsg::Taken { bytes });
        assert_eq!([(); 2].map(|()| animates()), [true, false]);
        for _ in 0..3 {
            assert_eq!(sent.recv_timeout(LONG).unwrap().msg, WebGlMsg::Present);
        }
        tell(WebGlClientMsg::Lost);
        while next() != "news" {}
        // Another one, which nobody makes.
        let asked = sent.recv_timeout(LONG).unwrap();
        assert!(asked.context != context && matches!(asked.msg, WebGlMsg::Create { .. }));
        workers.terminate_all();
        assert_eq!(said.try_iter().next(), Some("there is none"));
    }

    /// Who hears what the engine that draws with a 2D context does.
    static DRAWS_2D: Mutex<Option<crossbeam_channel::Sender<String>>> = Mutex::new(None);

    /// An engine whose script draws on a canvas, which it has till that is lost.
    #[derive(Default)]
    struct Draws2d {
        layout: Option<Box<dyn dom_api::FrameLayout>>,
        canvas: Option<canvas::CanvasData>,
        presented: Option<Arc<dyn canvas::PresentedCanvas>>,
    }

    impl Draws2d {
        fn says(what: impl Into<String>) {
            let draws = DRAWS_2D.lock().unwrap();
            draws.as_ref().unwrap().send(what.into()).unwrap();
        }
    }

    impl WorkerEngine for Draws2d {
        idle_engine!(but_hosts_and_script);

        fn bind_hosts(&mut self, hosts: dom_api::WorkerHostBundle) {
            // They come in two parts.
            self.layout = self.layout.take().or(hosts.canvas_layout);
        }

        fn run_classic_script(&mut self, _: &ClassicScript<'_>) -> ScriptRunOutcome {
            let mut data = canvas::CanvasData::new((200, 100));
            data.ops.push(compositor_paint::PaintOp::Save);
            let flush = canvas::CanvasFlush::Draw;
            let layout = self.layout.as_mut().unwrap();
            layout.flush_canvas_data(&mut data, canvas::CanvasSettings::default(), flush);
            let (is_there, is_here) = (data.resource.is_some(), data.pixels.is_some());
            Self::says(format!("draws: {is_there}, {is_here}"));
            data.ops.push(compositor_paint::PaintOp::Save);
            let settings = canvas::CanvasSettings::default();
            self.presented = layout.present_canvas_data(&mut data, settings, None);
            let drawn = (self.presented.is_some(), data.ops.len());
            Self::says(format!("presents: {}, {}", drawn.0, drawn.1));
            self.canvas = Some(data);
            ScriptRunOutcome::Ran
        }

        fn canvases_lost(&mut self) {
            let lost = self.layout.as_ref().unwrap().lost_canvases();
            Self::says(format!("lost: {}", lost.len()));
            (self.canvas, self.presented) = (None, None);
        }

        fn release_canvases(&mut self) {
            self.layout.as_mut().unwrap().release_canvases();
            Self::says("releases");
        }
    }

    /// What a worker's task presents is a frame that its thread has to draw as that ends, so
    /// that the worker doesn't get far ahead of it.
    #[test]
    fn what_a_workers_task_presents_is_a_frame() {
        use dom_api::FrameLayout;

        let (_raster, canvases, _) = crate::canvas_raster::tests::on_gpu();
        let scheduler = Arc::new(MainThreadScheduler::default());
        scheduler.set_gpu_canvases(&canvases);
        let (to_browser, _from_renderer) = crossbeam_channel::unbounded();
        let fonts = WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default());
        let mut layout = WorkerCanvasLayout::new(fonts, to_browser.into(), scheduler, None, None);
        let mut data = canvas::CanvasData::new((200, 100));
        let settings = canvas::CanvasSettings::default();
        let mut on = None;
        let mut present = |layout: &mut WorkerCanvasLayout| {
            data.ops.push(compositor_paint::PaintOp::Save);
            let before = on.take();
            on = layout.present_canvas_data(&mut data, settings, before.as_deref());
            assert!(on.is_some());
        };
        present(&mut layout);
        let resume = crate::canvas_raster::tests::pause(&mut layout.canvas_raster);
        let frames = |layout: &WorkerCanvasLayout| layout.canvas_raster.backlog_for_testing().1;
        for count in [1, 1, 2] {
            if count > frames(&layout) {
                present(&mut layout);
            }
            layout.release_canvases();
            assert_eq!(frames(&layout), count);
        }
        drop(resume);
    }

    /// A worker that draws nothing itself presents an image that it was given.
    #[test]
    fn a_worker_presents_an_image_that_it_was_given() {
        use dom_api::FrameLayout;

        let (_, canvases, _) = crate::canvas_raster::tests::on_gpu();
        let scheduler = Arc::new(MainThreadScheduler::default());
        scheduler.set_gpu_canvases(&canvases);
        let (to_browser, _from_renderer) = crossbeam_channel::unbounded();
        let fonts = WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default());
        let mut layout = WorkerCanvasLayout::new(fonts, to_browser.into(), scheduler, None, None);
        let canvas = canvases.canvas(gfx::Size::new(200, 100)).unwrap();
        let (picture, _) = canvas.next_picture();
        let image = canvas.snapshot(&picture).unwrap();
        let on = layout.present_image(&image, None).unwrap();
        assert_eq!(on.image(), Some(image));
    }

    /// The GPU process draws a worker's canvas, which the worker hears is lost as a task. It
    /// has room for another once the worker has none.
    #[test]
    fn a_worker_draws_on_a_canvas_in_the_gpu_process() {
        use protocol::gpu_raster::GpuRasterClientMsg;
        const LONG: std::time::Duration = std::time::Duration::from_secs(30);

        let (says, said) = crossbeam_channel::unbounded();
        *DRAWS_2D.lock().unwrap() = Some(says);
        let next = || said.recv_timeout(LONG).unwrap();
        let scheduler = Arc::new(MainThreadScheduler::default());
        let (to_gpu, sent) = crossbeam_channel::unbounded();
        let link = compositor::GpuRasterLink::new(
            move |msg| {
                to_gpu.send(msg).unwrap();
                Ok(())
            },
            |_| Err(protocol::viz::NoRegion::Gone),
        );
        let hears = scheduler.clone();
        let canvases = compositor::GpuCanvases::new(
            link,
            |_, _| None,
            |_| None,
            move || hears.canvases_lost(),
        );
        // For one.
        let on = GpuRasterClientMsg::On {
            image_bytes: 0,
            canvas_bytes: 200 * 100 * 4 * protocol::viz::CANVAS_PICTURES as u64,
        };
        canvases.told(on);
        scheduler.set_gpu_canvases(&canvases);
        let (mut workers, _to_browser) =
            make_shared_workers(|_, _| Box::new(Draws2d::default()), scheduler);
        workers.create(make_shared_init(SharedWorkerToken([8; 16]), 1, b"1"));
        let says = [next(), next(), next()];
        assert_eq!(
            says,
            ["draws: true, false", "presents: true, 0", "releases"]
        );
        let is_presented = |msg: &protocol::gpu_raster::ToGpuRaster| {
            matches!(msg.msg, protocol::gpu_raster::GpuRasterMsg::Present(_))
        };
        while !is_presented(&sent.recv_timeout(LONG).expect("its thread has it drawn")) {}
        let size = gfx::Size::new(200, 100);
        assert!(canvases.canvas(size).is_none());

        canvases.told(on);
        while next() != "lost: 1" {}
        assert_eq!(next(), "releases");
        assert!(canvases.canvas(size).is_some());
        workers.terminate_all();
    }

    /// A shared worker's start is answered once, by what its thread says
    /// first (it started, or its script failed): never by its failure,
    /// which the browser takes as its script failing. A start of one
    /// running already is that one's, and fails nothing (it would end
    /// it). A renderer with no engine says its script failed, and so does
    /// a thread whose script it refuses, before it makes an engine.
    #[test]
    fn a_shared_workers_start_is_answered_once() {
        let init = |worker, browser_request_id| SharedWorkerInit {
            worker,
            browser_request_id,
            request_url: "data:text/javascript,".to_owned(),
            name: String::new(),
            origin: "null".to_owned(),
            owner_origin: "https://a.test".to_owned(),
            opaque: true,
            module: false,
            credentials: protocol::network::CredentialsMode::SameOrigin,
            result: Ok(protocol::network::ResourceResponse {
                head: protocol::network::ResponseHead {
                    url: "data:text/javascript,".to_owned(),
                    ..*crate::body_collector::tests::head(&[])
                },
                encoded_body_length: 0,
                body: protocol::BigBuffer::default(),
            }),
            body_pipe: None,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            referrer_policy: protocol::network::ReferrerPolicy::Default,
            owner_referrer_policy: protocol::network::ReferrerPolicy::Default,
            response_referrer_policy: None,
            content_security_policies: Default::default(),
            owner_content_security_policies: Default::default(),
        };
        let shared_workers = |engine| {
            let scheduler = Arc::new(MainThreadScheduler::default());
            let (to_browser, from_renderer) = crossbeam_channel::unbounded();
            let to_browser: protocol::control_channel::BrowserSender = to_browser.into();
            let workers = SharedWorkers::new(
                engine,
                EngineSettings { web_tests: false },
                Agent::default(),
                WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
                Arc::new(CanvasEncoder::new(scheduler.clone())),
                Arc::new(CryptoWorker::new(scheduler.clone())),
                Arc::new(crate::blob::RendererBlobTransport::new(
                    to_browser.clone(),
                    scheduler.request_ids(),
                )),
                scheduler,
                to_browser,
            );
            (workers, from_renderer)
        };
        let failed = |msgs: &[RendererHostMsg]| {
            msgs.iter()
                .filter_map(|msg| match msg {
                    RendererHostMsg::RequestFailed { id, .. } => Some(*id),
                    _ => None,
                })
                .collect::<Vec<u64>>()
        };
        let token = SharedWorkerToken([5; 16]);

        let (mut workers, from_renderer) = shared_workers(None);
        workers.create(init(token, 2));
        let sent: Vec<RendererHostMsg> = from_renderer.try_iter().map(|r| r.msg).collect();
        assert!(
            matches!(
                sent[..],
                [RendererHostMsg::SharedWorkerScriptFailed { worker }] if worker == token
            ),
            "{sent:?}"
        );

        let (mut workers, from_renderer) = shared_workers(Some(slow));
        let mut refused = init(token, 2);
        refused.result = Err(protocol::network::NetError::new(
            protocol::network::NetErrorCode::ConnectionReset,
            "reset",
        ));
        workers.create(refused);
        let said = from_renderer
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker's thread says its script failed");
        assert!(
            matches!(
                said.msg,
                RendererHostMsg::SharedWorkerScriptFailed { worker } if worker == token
            ),
            "{:?}",
            said.msg
        );
        workers.terminate_all();
        let sent: Vec<RendererHostMsg> = from_renderer.try_iter().map(|r| r.msg).collect();
        assert!(sent.is_empty(), "{sent:?}");

        let (mut workers, from_renderer) = shared_workers(Some(slow));
        workers.create(init(token, 3));
        workers.create(init(token, 4));
        let mut sent = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !sent.iter().any(|msg| {
            matches!(
                msg,
                RendererHostMsg::SharedWorkerStarted { .. }
                    | RendererHostMsg::SharedWorkerScriptFailed { .. }
            )
        }) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let routed = from_renderer
                .recv_timeout(left)
                .expect("the worker's thread says how it started");
            sent.push(routed.msg);
        }
        workers.terminate_all();
        sent.extend(from_renderer.try_iter().map(|r| r.msg));
        assert_eq!(failed(&sent), Vec::<u64>::new(), "{sent:?}");
    }

    /// What a task of a worker's is, in short.
    fn kind(task: &WorkerTask) -> String {
        match task {
            WorkerTask::DomTask { number } => format!("dom {number}"),
            WorkerTask::PlatformTasks(priority) => format!("platform {priority:?}"),
            WorkerTask::PortMessages => "ports".to_owned(),
            _ => "other".to_owned(),
        }
    }

    fn taken(tasks: &WorkerScheduler) -> Vec<String> {
        std::iter::from_fn(|| tasks.try_next(|_| true))
            .map(|task| kind(&task))
            .collect()
    }

    /// A worker's engine's platform tasks of the lower priority wait for
    /// its other tasks due, those posted after them too, as the main
    /// thread's: one task for those ready of each priority until its thread
    /// takes it, a delayed one of its priority once due.
    #[test]
    fn a_workers_lower_priority_platform_tasks_wait_for_its_other_tasks() {
        use dom_api::PlatformTaskPriority::{Low, Normal};
        let tasks = Arc::new(WorkerScheduler::default());
        let posted = Arc::new(crate::task_queue::PlatformTasksPosted::default());
        let platform = platform_task_waker(&tasks, &posted);
        let due = std::time::Instant::now();

        platform(Low, None);
        platform(Low, None);
        post_task(&tasks, WorkerTask::DomTask { number: 1 });
        platform(Normal, None);
        platform(Normal, None);
        post_task(&tasks, WorkerTask::PortMessages);
        assert_eq!(
            taken(&tasks),
            ["dom 1", "platform Normal", "ports", "platform Low"]
        );

        // Neither said taken: no other is posted. Then each for itself.
        platform(Low, None);
        platform(Normal, None);
        assert!(taken(&tasks).is_empty());
        posted.of(Low).store(false, Ordering::Release);
        platform(Low, None);
        platform(Normal, None);
        assert_eq!(taken(&tasks), ["platform Low"]);
        posted.of(Normal).store(false, Ordering::Release);
        platform(Low, None);
        platform(Normal, None);
        assert_eq!(taken(&tasks), ["platform Normal"]);

        platform(Low, Some(due));
        platform(Normal, Some(due));
        post_task(&tasks, WorkerTask::DomTask { number: 2 });
        assert_eq!(taken(&tasks), ["platform Normal", "dom 2", "platform Low"]);
    }

    /// A dedicated worker's host of the main thread's `scheduler`, its
    /// messages to the browser going to `to_browser`.
    fn worker_host(
        scheduler: &Arc<MainThreadScheduler>,
        to_browser: crossbeam_channel::Sender<protocol::renderer::Routed<RendererHostMsg>>,
    ) -> GlobalHost {
        let tasks = Arc::new(WorkerScheduler::default());
        let token = WorkerToken::Dedicated(DedicatedWorkerToken([1; 16]));
        let browser = BrowserSender::from(to_browser);
        GlobalHost {
            id: 1,
            token,
            owner: Owner::Main,
            scheduler: scheduler.clone(),
            to_browser: browser,
            tasks,
            origin: "https://a.example".to_owned(),
            loader: 1,
            owner_origin: "https://a.example".to_owned(),
            script_url: None,
            owner_referrer_policy: Default::default(),
            fetches: Rc::default(),
            xhr_streams: Rc::default(),
            module_fetches: Rc::default(),
            content_security_policies: Arc::default(),
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            outside_csp: Rc::new(OutsideCsp {
                policies: Arc::default(),
                prohibits_mixed_security_contexts: false,
                insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                tell: OutsideCspTell::Owner {
                    owner: Owner::Main,
                    scheduler: scheduler.clone(),
                    id: 1,
                },
            }),
            loads: LoadTimings::default(),
            outside_loads: OutsideLoads::of_nobody(),
            blob_urls: RefCell::default(),
            closing: Rc::default(),
            shared: Arc::default(),
        }
    }

    fn fetch_request(is_xhr: bool) -> dom::FetchRequest {
        dom::FetchRequest {
            id: 1,
            document: None,
            url: "https://a.example/".to_owned(),
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            mode: dom::RequestMode::default(),
            credentials: dom::RequestCredentials::default(),
            redirect: dom::RequestRedirect::default(),
            cache: dom::RequestCache::default(),
            initiator: "https://a.example".to_owned(),
            referrer: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            keepalive: false,
            use_cors_preflight: false,
            upgrade_if_insecure: false,
            is_xhr,
            is_beacon: false,
            integrity: String::new(),
        }
    }

    /// A worker's synchronous XHR whose request isn't sent (the browser
    /// has gone, or the channel refused it) is a network error at once: it
    /// doesn't wait for an answer that won't come.
    #[test]
    fn a_workers_sync_xhr_not_sent_is_a_network_error() {
        use dom_api::WorkerGlobalHost;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        drop(browser);
        let host = worker_host(&renderer.scheduler, to_browser);
        assert!(matches!(
            host.fetch_xhr_sync(&fetch_request(true), None).outcome,
            dom_api::SyncXhrOutcome::NetworkError
        ));
        assert_eq!(told(&host.loads), ["https://a.example/ XmlHttpRequest"]);
    }

    /// What `loads` tells of since the last time: each load's name and who
    /// asked for it.
    fn told(loads: &LoadTimings) -> Vec<String> {
        let ended = loads.take_ended().into_iter();
        ended
            .map(|load| format!("{} {:?}", load.name, load.timing.initiator))
            .collect()
    }

    /// A worker's creator is told of the loads of its script as they end, once
    /// each, in a task of its own; nobody is of a shared worker's.
    #[test]
    fn a_workers_scripts_loads_go_to_its_creator() {
        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let sent = || {
            renderer
                .scheduler
                .try_next(crate::task_queue::TaskQueues::ALL)
        };
        let url = url::Url::parse("https://a.example/m.js").unwrap();
        for (outside, is_told) in [
            (OutsideLoads::of(Owner::Main, &renderer.scheduler, 9), true),
            (OutsideLoads::of_nobody(), false),
        ] {
            outside.tell();
            assert!(sent().is_none(), "nothing ended");
            outside.timings.sent(1, asked_module(&url));
            outside.tell();
            assert!(sent().is_none(), "nor has this one");
            outside.timings.ended(1, &LoadEnd::stopped(None));
            outside.tell();
            match sent() {
                Some(crate::task_queue::MainThreadTask::Worker {
                    id: 9,
                    event: WorkerEvent::LoadsEnded(loads),
                }) => {
                    assert!(is_told);
                    let names: Vec<_> = loads.iter().map(|load| load.name.as_str()).collect();
                    assert_eq!(names, [url.as_str()]);
                }
                other => assert!(other.is_none() && !is_told),
            }
            outside.tell();
            assert!(sent().is_none(), "once");
        }
    }

    /// A request that failed is found in the engine's tables: an IndexedDB
    /// one's failure, or an `estimate()`'s with nothing told.
    #[test]
    fn a_workers_engines_request_fails_as_its_kind_does() {
        use protocol::indexed_db::IdbClientEvent;

        /// Waits on IndexedDB's 1 and an `estimate()`'s 2.
        struct Waiting;
        impl WorkerEngine for Waiting {
            idle_engine!();
            fn indexed_db_request_failure(&mut self, id: u64) -> Option<IdbClientEvent> {
                (id == 1).then_some(IdbClientEvent::DeleteSuccess {
                    request_id: id,
                    old_version: 1,
                })
            }
            fn awaits_storage_estimate(&mut self, id: u64) -> bool {
                id == 2
            }
        }

        let token = WorkerToken::Dedicated(DedicatedWorkerToken([3; 16]));
        let failure = |id| engine_request_failure(id, token, &mut Waiting);
        assert!(matches!(
            failure(1),
            Some(RendererMsg::IndexedDb { worker: Some(to), .. }) if to == token
        ));
        assert!(matches!(
            failure(2),
            Some(RendererMsg::StorageEstimate {
                request_id: 2,
                worker: Some(to),
                estimate: None,
            }) if to == token
        ));
        assert!(failure(3).is_none());
    }

    /// A worker's `fetch()` whose request isn't sent fails as one the
    /// browser said failed, in a task of the worker's own: the caller may
    /// be in script.
    #[test]
    fn a_workers_fetch_not_sent_fails_in_a_task() {
        use dom_api::WorkerGlobalHost;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        drop(browser);
        let host = worker_host(&renderer.scheduler, to_browser);
        host.start_fetch(&fetch_request(false));
        let ids: Vec<u64> = host.fetches.borrow().keys().copied().collect();
        assert!(
            matches!(
                host.tasks.try_next(|_| true),
                Some(WorkerTask::Browser(msg))
                    if matches!(*msg, RendererMsg::RequestFailed { id, worker: Some(w), .. }
                        if ids == [id] && w == host.token)
            ),
            "{ids:?}"
        );
    }

    /// A worker's sync load the browser says failed is a network error,
    /// nothing else it had queued lost, and nothing cancelled after it.
    #[test]
    fn a_workers_sync_load_that_failed_is_a_network_error() {
        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let host = worker_host(&renderer.scheduler, to_browser);
        let token = host.token;
        // The load's number is the one after.
        let before = renderer.scheduler.next_request_id();
        let failed = |id| {
            WorkerTask::Browser(Box::new(RendererMsg::RequestFailed {
                id,
                worker: Some(token),
                reason: protocol::request::RequestFailure::Dropped,
            }))
        };
        post_task(&host.tasks, failed(before));
        post_task(&host.tasks, failed(before + 1));
        let request =
            ResourceRequest::try_new("https://a.example/s.js", RequestDestination::Script).unwrap();
        // What it waits for is queued: the bound is only for a load that
        // doesn't take it.
        let bound = Some(std::time::Duration::from_secs(5));
        let destination = site::csp::RequestDestination::Script;
        let asked = AskedResource::of(None, &request.url, dom::ResourceInitiator::Other);
        let SyncLoad::Done(result) = host
            .load_with_timeout(request, asked, destination, bound)
            .load
        else {
            panic!("the load waited on");
        };
        assert_eq!(told(&host.loads), ["https://a.example/s.js Other"]);
        assert!(matches!(*result, Err(error) if error.code == NetErrorCode::Failed));
        assert!(matches!(
            host.tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg))
                if matches!(*msg, RendererMsg::RequestFailed { id, .. } if id == before)
        ));
        let sent: Vec<_> = browser.try_iter().map(|routed| routed.msg).collect();
        assert!(
            matches!(sent.as_slice(), [RendererHostMsg::FetchResource { .. }]),
            "{sent:?}"
        );
    }

    /// `policy` (enforced, or only reported) of `https://a.example`'s.
    fn policies(policy: &str, disposition: site::csp::Disposition) -> Arc<[site::csp::Policy]> {
        let own = site::csp::SelfSource::new("https", "a.example", Some(443));
        [site::csp::Policy::parse(
            policy,
            disposition,
            site::csp::Delivery::Header,
            &own,
        )]
        .into()
    }

    /// A redirect of `request_id` to `to`, as the browser tells it.
    fn redirect(token: WorkerToken, request_id: u64, to: &str) -> WorkerTask {
        WorkerTask::Browser(Box::new(RendererMsg::ReceivedRedirect {
            request_id,
            worker: Some(token),
            redirect: Box::new(protocol::network::RedirectInfo {
                new_url: to.to_owned(),
                new_method: "GET".to_owned(),
                response: *crate::body_collector::tests::head(&[]),
                insecure_scheme_was_upgraded: false,
            }),
        }))
    }

    /// A worker's sync load's redirects are asked of its policies as they
    /// come: one they refuse ends it as the browser refusing it would (its
    /// load stopped, not followed), one only reported is followed; what
    /// they found is given back with how it ended.
    #[test]
    fn a_workers_sync_loads_redirects_are_asked_of_its_policies() {
        use site::csp::Disposition;

        for (disposition, refused) in [(Disposition::Enforce, true), (Disposition::Report, false)] {
            let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
            let (to_browser, browser) =
                crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
            let mut host = worker_host(&renderer.scheduler, to_browser);
            host.content_security_policies = policies("connect-src 'self'", disposition);
            let token = host.token;
            // The load's number is the one after.
            let request_id = renderer.scheduler.next_request_id() + 1;
            post_task(
                &host.tasks,
                redirect(token, request_id, "https://a.example/b"),
            );
            post_task(
                &host.tasks,
                redirect(token, request_id, "https://other.example/c"),
            );
            post_task(
                &host.tasks,
                WorkerTask::Browser(Box::new(RendererMsg::RequestFailed {
                    id: request_id,
                    worker: Some(token),
                    reason: protocol::request::RequestFailure::Dropped,
                })),
            );
            let request =
                ResourceRequest::try_new("https://a.example/a", RequestDestination::Empty).unwrap();
            let bound = Some(std::time::Duration::from_secs(5));
            let loaded =
                host.load_with_timeout(request, None, site::csp::RequestDestination::Empty, bound);
            let SyncLoad::Done(result) = loaded.load else {
                panic!("the load waited on");
            };
            let [violation] = loaded.csp_violations.as_slice() else {
                panic!("{:?}", loaded.csp_violations);
            };
            assert_eq!(
                violation.blocked.url().map(url::Url::as_str),
                Some("https://a.example/a")
            );
            assert_eq!(violation.disposition, disposition);
            let code = result.err().map(|error| error.code);
            let sent: Vec<_> = browser
                .try_iter()
                .map(|routed| match routed.msg {
                    RendererHostMsg::FetchResource { .. } => "fetch",
                    RendererHostMsg::FollowRedirect { .. } => "follow",
                    RendererHostMsg::CancelResource { .. } => "cancel",
                    _ => "other",
                })
                .collect();
            if refused {
                assert_eq!(code, Some(NetErrorCode::BlockedByCsp));
                assert_eq!(sent, ["fetch", "follow", "cancel"]);
                // What came after isn't lost.
                assert!(host.tasks.try_next(|_| true).is_some());
            } else {
                assert_eq!(code, Some(NetErrorCode::Failed));
                assert_eq!(sent, ["fetch", "follow", "follow"]);
            }
        }

        // `importScripts()`'s (a script's, `script-src`) and a sync XHR's
        // (script's connection, `connect-src`): what they found given back
        // with the load's end.
        use dom_api::WorkerGlobalHost;
        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, _browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let mut host = worker_host(&renderer.scheduler, to_browser);
        host.content_security_policies = policies(
            "script-src 'self'; connect-src 'self'",
            Disposition::Enforce,
        );
        let token = host.token;
        let redirected_away = |host: &GlobalHost| {
            let request_id = renderer.scheduler.next_request_id() + 1;
            post_task(
                &host.tasks,
                redirect(token, request_id, "https://other.example/c"),
            );
        };
        redirected_away(&host);
        let fetched = host.fetch_script(&url::Url::parse("https://a.example/s.js").unwrap());
        assert!(fetched.script.is_none());
        let directives: Vec<_> = fetched
            .csp_violations
            .iter()
            .map(|violation| violation.effective_directive)
            .collect();
        assert_eq!(directives, [site::csp::Directive::ScriptSrcElem]);
        redirected_away(&host);
        let answer = host.fetch_xhr_sync(
            &fetch_request(true),
            Some(std::time::Duration::from_secs(5)),
        );
        assert!(matches!(
            answer.outcome,
            dom_api::SyncXhrOutcome::NetworkError
        ));
        let directives: Vec<_> = answer
            .csp_violations
            .iter()
            .map(|violation| violation.effective_directive)
            .collect();
        assert_eq!(directives, [site::csp::Directive::ConnectSrc]);
    }

    /// A module worker's static imports are asked of its creator's
    /// policies (`worker-src`), what they find told to its creator: one
    /// refused is never sent and fails as the browser refusing it would;
    /// its `import()`'s and its other requests aren't asked of them.
    #[test]
    fn a_workers_static_imports_are_asked_of_its_creators_policies() {
        use dom_api::WorkerGlobalHost;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let mut host = worker_host(&renderer.scheduler, to_browser);
        host.outside_csp = Rc::new(OutsideCsp {
            policies: policies("worker-src 'self'", site::csp::Disposition::Enforce),
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            tell: OutsideCspTell::Owner {
                owner: Owner::Main,
                scheduler: renderer.scheduler.clone(),
                id: 9,
            },
        });
        let other = url::Url::parse("https://other.example/m.js").unwrap();
        let own = url::Url::parse("https://a.example/m.js").unwrap();
        let credentials = dom::ScriptCors::Anonymous;
        let policy = dom::ReferrerPolicy::Default;
        let refused = host.start_module_fetch(
            &other,
            dom::ModuleType::JavaScript,
            credentials,
            true,
            None,
            policy,
        );
        let sent = host.start_module_fetch(
            &own,
            dom::ModuleType::JavaScript,
            credentials,
            true,
            None,
            policy,
        );
        let dynamic = host.start_module_fetch(
            &other,
            dom::ModuleType::JavaScript,
            credentials,
            false,
            None,
            policy,
        );
        let asked: Vec<_> = browser
            .try_iter()
            .filter_map(|routed| match routed.msg {
                RendererHostMsg::FetchResource {
                    request_id,
                    request,
                    ..
                } => Some((request_id, request.url.as_str().to_owned())),
                _ => None,
            })
            .collect();
        assert_eq!(
            asked,
            [(sent, own.to_string()), (dynamic, other.to_string())]
        );
        assert!(matches!(
            host.tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceResponse { request_id, result: Err(error), .. }
                    if *request_id == refused && error.code == NetErrorCode::BlockedByCsp
            )
        ));
        assert!(host.module_fetches.borrow()[&refused].outside);
        // Whose `performance` tells of each: its creator's of the graph's.
        assert_eq!(
            told(&host.outside_loads.timings),
            ["https://other.example/m.js Script"]
        );
        for id in [dynamic, sent] {
            for loads in [&host.outside_loads.timings, &host.loads] {
                loads.ended(id, &LoadEnd::stopped(None));
            }
        }
        assert_eq!(
            told(&host.outside_loads.timings),
            ["https://a.example/m.js Script"]
        );
        assert_eq!(told(&host.loads), ["https://other.example/m.js Script"]);
        // Told its creator: a task of the main thread's for its `Worker`.
        let tasks = || {
            std::iter::from_fn(|| {
                renderer
                    .scheduler
                    .try_next(crate::task_queue::TaskQueues::ALL)
            })
            .collect::<Vec<_>>()
        };
        let reports = tasks();
        let [
            crate::task_queue::MainThreadTask::Worker {
                id: 9,
                event: WorkerEvent::CspViolations(violations),
            },
        ] = reports.as_slice()
        else {
            panic!("one report");
        };
        let [violation] = violations.as_slice() else {
            panic!("{violations:?}");
        };
        assert_eq!(
            violation.effective_directive,
            site::csp::Directive::WorkerSrc
        );
        assert_eq!(violation.blocked, site::csp::Blocked::Url(other.clone()));
        // A redirect of one sent is asked the same.
        assert!(!host.outside_csp.allows(own.as_str(), other.as_str(), true));
        assert!(host.outside_csp.allows(own.as_str(), own.as_str(), true));
        assert_eq!(tasks().len(), 1);

        // A shared worker's creator is the browser's to find: told to it,
        // by the worker's token.
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let worker = SharedWorkerToken([7; 16]);
        let shared = OutsideCsp {
            policies: policies("worker-src 'self'", site::csp::Disposition::Report),
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            tell: OutsideCspTell::Browser {
                to_browser: to_browser.into(),
                worker,
            },
        };
        assert!(shared.allows(other.as_str(), other.as_str(), false));
        let sent: Vec<_> = browser.try_iter().map(|routed| routed.msg).collect();
        let [
            RendererHostMsg::SharedWorkerContentSecurityPolicyViolations {
                worker: to,
                violations,
            },
        ] = sent.as_slice()
        else {
            panic!("{sent:?}");
        };
        assert_eq!(*to, worker);
        let violations: Vec<_> = violations
            .iter()
            .filter_map(protocol::content_security_policy::WireCspViolation::to_site)
            .collect();
        let [violation] = violations.as_slice() else {
            panic!("{violations:?}");
        };
        assert_eq!(violation.blocked, site::csp::Blocked::Url(other));
        assert_eq!(violation.disposition, site::csp::Disposition::Report);
    }

    #[test]
    fn worker_json_module_uses_json_destination_and_connect_src_csp() {
        use dom_api::WorkerGlobalHost;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let mut host = worker_host(&renderer.scheduler, to_browser);
        // Allow worker-src everywhere, restrict connect-src to 'self'.
        host.outside_csp = Rc::new(OutsideCsp {
            policies: policies(
                "worker-src *; connect-src 'self'",
                site::csp::Disposition::Enforce,
            ),
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            tell: OutsideCspTell::Owner {
                owner: Owner::Main,
                scheduler: renderer.scheduler.clone(),
                id: 12,
            },
        });
        let own = url::Url::parse("https://a.example/data.json").unwrap();
        let other = url::Url::parse("https://other.example/data.json").unwrap();
        let credentials = dom::ScriptCors::Anonymous;
        let policy = dom::ReferrerPolicy::Default;

        // Static JSON import to cross-origin is blocked by outside `connect-src`.
        let refused = host.start_module_fetch(
            &other,
            dom::ModuleType::Json,
            credentials,
            true,
            None,
            policy,
        );
        // Static and dynamic same-origin JSON imports both use `RequestDestination::Json`.
        let sent_static =
            host.start_module_fetch(&own, dom::ModuleType::Json, credentials, true, None, policy);
        let sent_dynamic = host.start_module_fetch(
            &own,
            dom::ModuleType::Json,
            credentials,
            false,
            None,
            policy,
        );
        let asked: Vec<_> = browser
            .try_iter()
            .filter_map(|routed| match routed.msg {
                RendererHostMsg::FetchResource {
                    request_id,
                    request,
                    ..
                } => Some((request_id, request.destination)),
                _ => None,
            })
            .collect();
        assert_eq!(
            asked,
            [
                (sent_static, RequestDestination::Json),
                (sent_dynamic, RequestDestination::Json),
            ]
        );
        assert!(matches!(
            host.tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceResponse { request_id, result: Err(error), .. }
                    if *request_id == refused && error.code == NetErrorCode::BlockedByCsp
            )
        ));
        let Some(crate::task_queue::MainThreadTask::Worker {
            id: 12,
            event: WorkerEvent::CspViolations(violations),
        }) = renderer
            .scheduler
            .try_next(crate::task_queue::TaskQueues::ALL)
        else {
            panic!("expected outside connect-src violation");
        };
        assert_eq!(violations.len(), 1);
        assert_eq!(
            violations[0].effective_directive,
            site::csp::Directive::ConnectSrc
        );
    }

    #[test]
    fn worker_reentrant_module_fetch_does_not_double_borrow() {
        struct Reentrant {
            host: Option<Box<dyn dom_api::WorkerGlobalHost>>,
            step: u8,
        }

        impl WorkerEngine for Reentrant {
            fn create_global(
                &mut self,
                _: dom_api::WorkerGlobalParams,
                host: Box<dyn dom_api::WorkerGlobalHost>,
            ) {
                self.host = Some(host);
            }

            fn run_classic_script(&mut self, _: &ClassicScript<'_>) -> ScriptRunOutcome {
                ScriptRunOutcome::Ran
            }

            fn run_module_graph(
                &mut self,
                _: &url::Url,
                _: dom_api::module::FetchedModule,
                credentials: dom::ScriptCors,
            ) -> Option<bool> {
                let first = url::Url::parse("https://a.test/first.json").unwrap();
                self.host.as_ref().unwrap().start_module_fetch(
                    &first,
                    dom::ModuleType::Json,
                    credentials,
                    false,
                    None,
                    dom::ReferrerPolicy::Default,
                );
                None
            }

            fn module_fetched(
                &mut self,
                _: u64,
                _: Option<dom_api::module::FetchedModule>,
            ) -> Option<bool> {
                self.step += 1;
                if self.step == 1 {
                    let second = url::Url::parse("https://a.test/second.json").unwrap();
                    self.host.as_ref().unwrap().start_module_fetch(
                        &second,
                        dom::ModuleType::Json,
                        dom::ScriptCors::Anonymous,
                        false,
                        None,
                        dom::ReferrerPolicy::Default,
                    );
                    Some(true)
                } else {
                    self.host.as_ref().unwrap().close();
                    None
                }
            }

            fn bind_hosts(&mut self, _: dom_api::WorkerHostBundle) {}
            fn teardown(&mut self) {}
            fn post_message(&mut self, _: dom::SerializedMessage) {}
            fn fetch_response(&mut self, _: u64, _: Result<dom_api::FetchedResponse, ()>) {}
            fn crypto_ready(&mut self, _: u64, _: dom::CryptoOutcome) {}
            fn queue_websocket_event(&mut self, _: u64, _: dom::WebSocketEvent) -> bool {
                false
            }
            fn event_source_response_head(
                &mut self,
                _: u64,
                _: protocol::network::ResponseHead,
            ) -> bool {
                false
            }
            fn event_source_chunk(&mut self, _: u64, _: &[u8]) -> bool {
                false
            }
            fn event_source_complete(&mut self, _: u64, _: Option<protocol::network::NetError>) {}
            fn queue_broadcast_channel_delivery(
                &mut self,
                _: u64,
                _: String,
                _: std::sync::Arc<dom::BroadcastMessageData>,
            ) -> bool {
                false
            }
            fn run_dom_task(&mut self, _: u64) -> bool {
                false
            }
            fn port_messages_arrived(&mut self) {}
            fn has_dom_task_due_for(&mut self, _: f64) -> bool {
                false
            }
            fn terminator(&mut self) -> Box<dyn Fn() + Send> {
                Box::new(|| {})
            }
            fn take_harness_results(&mut self) -> Option<String> {
                None
            }
        }

        fn make_reentrant(_: EngineSettings, _: dom::WorkerKind) -> Box<dyn WorkerEngine> {
            Box::new(Reentrant {
                host: None,
                step: 0,
            })
        }

        let scheduler = Arc::new(MainThreadScheduler::default());
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let to_browser: protocol::control_channel::BrowserSender = to_browser.into();
        let mut workers = SharedWorkers::new(
            Some(make_reentrant),
            EngineSettings { web_tests: false },
            Agent::default(),
            WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
            Arc::new(CanvasEncoder::new(scheduler.clone())),
            Arc::new(CryptoWorker::new(scheduler.clone())),
            Arc::new(crate::blob::RendererBlobTransport::new(
                to_browser.clone(),
                scheduler.request_ids(),
            )),
            scheduler,
            to_browser,
        );
        let token = SharedWorkerToken([9; 16]);
        workers.create(SharedWorkerInit {
            worker: token,
            browser_request_id: 1,
            request_url: "https://a.test/worker.mjs".to_owned(),
            name: String::new(),
            origin: "https://a.test".to_owned(),
            owner_origin: "https://a.test".to_owned(),
            opaque: false,
            module: true,
            credentials: protocol::network::CredentialsMode::SameOrigin,
            result: Ok(protocol::network::ResourceResponse {
                head: protocol::network::ResponseHead {
                    url: "https://a.test/worker.mjs".to_owned(),
                    mime_type: "text/javascript".to_owned(),
                    ..*crate::body_collector::tests::head(&[])
                },
                encoded_body_length: 0,
                body: protocol::BigBuffer::from_static(b""),
            }),
            body_pipe: None,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            referrer_policy: protocol::network::ReferrerPolicy::Default,
            owner_referrer_policy: protocol::network::ReferrerPolicy::Default,
            response_referrer_policy: None,
            content_security_policies: Default::default(),
            owner_content_security_policies: Default::default(),
        });

        let wait_fetch = |expected_url: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let routed = from_renderer
                    .recv_timeout(left)
                    .expect("expected FetchResource");
                if let RendererHostMsg::FetchResource {
                    request_id,
                    request,
                    ..
                } = routed.msg
                {
                    assert_eq!(request.url, expected_url);
                    assert_eq!(request.destination, RequestDestination::Json);
                    return request_id;
                }
            }
        };

        let first_id = wait_fetch("https://a.test/first.json");
        let tasks = workers.running[&token].tasks.clone();
        post_task(
            &tasks,
            WorkerTask::Browser(Box::new(RendererMsg::ResourceResponse {
                request_id: first_id,
                worker: Some(WorkerToken::Shared(token)),
                result: Ok(protocol::network::ResourceResponse {
                    head: protocol::network::ResponseHead {
                        url: "https://a.test/first.json".to_owned(),
                        mime_type: "application/json".to_owned(),
                        ..*crate::body_collector::tests::head(&[])
                    },
                    encoded_body_length: 2,
                    body: protocol::BigBuffer::from_static(b"{}"),
                }),
            })),
        );

        let second_id = wait_fetch("https://a.test/second.json");
        post_task(
            &tasks,
            WorkerTask::Browser(Box::new(RendererMsg::ResourceResponse {
                request_id: second_id,
                worker: Some(WorkerToken::Shared(token)),
                result: Ok(protocol::network::ResourceResponse {
                    head: protocol::network::ResponseHead {
                        url: "https://a.test/second.json".to_owned(),
                        mime_type: "application/json".to_owned(),
                        ..*crate::body_collector::tests::head(&[])
                    },
                    encoded_body_length: 2,
                    body: protocol::BigBuffer::from_static(b"{}"),
                }),
            })),
        );
        workers.terminate_all();
    }

    /// An engine whose policies refuse any redirect off `https://a.example`,
    /// recording what it was asked.
    #[derive(Default)]
    struct Redirects(Vec<(site::csp::RequestDestination, String, String)>);

    impl WorkerEngine for Redirects {
        idle_engine!();

        fn csp_allows_redirect(
            &mut self,
            destination: site::csp::RequestDestination,
            asked: &str,
            url: &str,
        ) -> bool {
            self.0.push((destination, asked.to_owned(), url.to_owned()));
            url.starts_with("https://a.example/")
        }
    }

    /// A redirect of a worker's load the thread follows itself is asked
    /// as it comes: a `fetch()`'s or a dynamic import's of its own
    /// policies (by what it first asked for), a static import's of its
    /// creator's. One allowed is followed; one refused is stopped and
    /// fails as the browser refusing it would (a stream's end, a module's
    /// response). A load it doesn't know of is let be.
    #[test]
    fn a_workers_redirects_are_asked_of_whose_they_are() {
        use site::csp::RequestDestination as Csp;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let host = worker_host(&renderer.scheduler, to_browser);
        let outside = OutsideCsp {
            policies: policies("worker-src 'self'", site::csp::Disposition::Enforce),
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            tell: OutsideCspTell::Owner {
                owner: Owner::Main,
                scheduler: renderer.scheduler.clone(),
                id: 9,
            },
        };
        let fetches = RefCell::new(HashMap::from([
            (
                1,
                WorkerFetch {
                    id: 1,
                    keepalive: false,
                    is_xhr: false,
                    streaming: true,
                    url: "https://a.example/f".to_owned(),
                },
            ),
            (
                5,
                WorkerFetch {
                    id: 5,
                    keepalive: false,
                    is_xhr: false,
                    streaming: false,
                    url: "https://a.example/sri".to_owned(),
                },
            ),
        ]));
        let module = |url: &str, outside| ModuleFetch {
            url: url.to_owned(),
            module_type: dom::ModuleType::JavaScript,
            outside,
        };
        let modules = RefCell::new(HashMap::from([
            (2, module("https://a.example/d.js", false)),
            (3, module("https://a.example/s.js", true)),
        ]));
        let mut engine = Redirects::default();
        let token = host.token;
        let mut redirect = |id, url| {
            worker_redirect_received(
                &mut engine,
                &host.tasks,
                &fetches,
                &modules,
                &outside,
                &host.to_browser,
                token,
                id,
                url,
                false,
            );
        };
        redirect(1, "https://a.example/g");
        redirect(1, "https://other.example/g");
        redirect(5, "https://other.example/sri");
        redirect(2, "https://other.example/d.js");
        redirect(3, "https://a.example/t.js");
        redirect(3, "https://other.example/t.js");
        redirect(4, "https://other.example/x");
        assert_eq!(
            engine.0,
            [
                (
                    Csp::Empty,
                    "https://a.example/f".to_owned(),
                    "https://a.example/g".to_owned()
                ),
                (
                    Csp::Empty,
                    "https://a.example/f".to_owned(),
                    "https://other.example/g".to_owned()
                ),
                (
                    Csp::Empty,
                    "https://a.example/sri".to_owned(),
                    "https://other.example/sri".to_owned()
                ),
                (
                    Csp::Script,
                    "https://a.example/d.js".to_owned(),
                    "https://other.example/d.js".to_owned()
                ),
            ]
        );
        let sent: Vec<_> = browser
            .try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::FollowRedirect { request_id, .. } => {
                    format!("follow {request_id}")
                }
                RendererHostMsg::CancelResource { request_id, .. } => {
                    format!("cancel {request_id}")
                }
                msg => format!("{msg:?}"),
            })
            .collect();
        assert_eq!(
            sent,
            [
                "follow 1", "cancel 1", "cancel 5", "cancel 2", "follow 3", "cancel 3"
            ]
        );
        let failed: Vec<_> = std::iter::from_fn(|| host.tasks.try_next(|_| true))
            .map(|task| match task {
                WorkerTask::Browser(msg) => match *msg {
                    RendererMsg::ResourceComplete {
                        request_id, status, ..
                    } if status.error.as_ref().map(|error| error.code)
                        == Some(NetErrorCode::BlockedByCsp) =>
                    {
                        format!("end {request_id}")
                    }
                    RendererMsg::ResourceResponse {
                        request_id,
                        result: Err(error),
                        ..
                    } if error.code == NetErrorCode::BlockedByCsp => {
                        format!("response {request_id}")
                    }
                    msg => format!("{msg:?}"),
                },
                _ => "other".to_owned(),
            })
            .collect();
        assert_eq!(failed, ["end 1", "response 5", "response 2", "response 3"]);
        // The static import's told its creator.
        let told = std::iter::from_fn(|| {
            renderer
                .scheduler
                .try_next(crate::task_queue::TaskQueues::ALL)
        })
        .count();
        assert_eq!(told, 1);
    }

    fn redirects(_: EngineSettings, _: dom::WorkerKind) -> Box<dyn WorkerEngine> {
        Box::new(Redirects::default())
    }

    /// What its creator's policies found at a redirect of a dedicated
    /// worker's script, which the browser follows, goes to its `Worker`
    /// as its thread waits for the script, before the script's failure;
    /// what another load found isn't the creator's.
    #[test]
    fn a_dedicated_workers_scripts_violations_go_to_its_creator() {
        use protocol::content_security_policy::{WireCspViolation, WireCspViolations};

        let scheduler = Arc::new(MainThreadScheduler::default());
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let to_browser: BrowserSender = to_browser.into();
        let workers = Rc::new(Workers::new(
            Some(redirects),
            EngineSettings { web_tests: false },
            Agent::default(),
            WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
            Arc::new(CanvasEncoder::new(scheduler.clone())),
            Arc::new(CryptoWorker::new(scheduler.clone())),
            Arc::new(crate::blob::RendererBlobTransport::new(
                to_browser.clone(),
                scheduler.request_ids(),
            )),
            scheduler.clone(),
            to_browser,
            Owner::Main,
            WorkerLoaders::Worker(1),
        ));
        let id = workers.host().start_worker(WorkerStart {
            url: url::Url::parse("https://a.example/w.js").unwrap(),
            name: String::new(),
            owner_origin: None,
            owner_document: None,
            owner_loader: None,
            module: None,
            owner_cross_origin_isolated: false,
            owner_is_secure_context: true,
            owner_prohibits_mixed_security_contexts: true,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_agent_cluster: Box::new(dom::AgentCluster::unique()),
            owner_referrer: None,
            owner_referrer_policy: dom::ReferrerPolicy::Default,
            owner_content_security_policies: Arc::default(),
        });
        let (script_load, token) = browser
            .try_iter()
            .find_map(|routed| match routed.msg {
                RendererHostMsg::DedicatedWorkerCreated {
                    request_id, worker, ..
                } => Some((request_id, WorkerToken::Dedicated(worker))),
                _ => None,
            })
            .unwrap();
        let violation = site::csp::Violation {
            effective_directive: site::csp::Directive::WorkerSrc,
            original_policy: "worker-src 'self'".to_owned(),
            disposition: site::csp::Disposition::Enforce,
            blocked: site::csp::Blocked::Url(url::Url::parse("https://a.example/w.js").unwrap()),
            sample: String::new(),
            message: String::new(),
            report_to: None,
            report_uris: Vec::new(),
        };
        let found = |request_id, count| {
            WorkerTask::Browser(Box::new(RendererMsg::ContentSecurityPolicyViolations {
                request_id,
                worker: Some(token),
                violations: WireCspViolations::try_new(
                    std::iter::repeat_n(&violation, count)
                        .filter_map(WireCspViolation::from_site)
                        .collect(),
                )
                .unwrap(),
            }))
        };
        let tasks = workers.running.borrow()[&id].tasks.clone();
        post_task(&tasks, found(script_load + 1, 2));
        post_task(&tasks, found(script_load, 1));
        post_task(
            &tasks,
            WorkerTask::Browser(Box::new(RendererMsg::RequestFailed {
                id: script_load,
                worker: Some(token),
                reason: protocol::request::RequestFailure::Dropped,
            })),
        );
        let mut told = Vec::new();
        while told.len() < 2 {
            let Some(task) = scheduler.next(
                crate::task_queue::TaskQueues::ALL,
                Some(std::time::Duration::from_secs(10)),
            ) else {
                panic!("its thread told {told:?} in time");
            };
            if let crate::task_queue::MainThreadTask::Worker { id: to, event } = task {
                assert_eq!(to, id);
                told.push(match event {
                    WorkerEvent::CspViolations(violations) => {
                        format!("violations {}", violations.len())
                    }
                    WorkerEvent::ScriptFailed => "failed".to_owned(),
                    _ => "other".to_owned(),
                });
            }
        }
        assert_eq!(told, ["violations 1", "failed"]);
        workers.terminate_all();
    }

    /// A `fetch()` its policies refused fails, never sent, as the browser
    /// refusing it would have answered: a beacon's whole, another's as its
    /// stream's end.
    #[test]
    fn a_workers_refused_fetch_fails_as_its_kind_does() {
        use dom_api::WorkerGlobalHost;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let host = worker_host(&renderer.scheduler, to_browser);
        let mut request = fetch_request(false);
        host.refuse_fetch(&request, dom::RefusalReason::Csp);
        request.is_beacon = true;
        host.refuse_fetch(&request, dom::RefusalReason::Csp);
        let mut sri_request = fetch_request(false);
        sri_request.integrity = "sha256-KHIDZcXnR2oBHk9DrAA+5fFiR6JjudYjqoXtMR1zvzk=".into();
        host.refuse_fetch(&sri_request, dom::RefusalReason::Csp);
        assert_eq!(browser.try_iter().count(), 0);
        assert_eq!(told(&host.loads), Vec::<String>::new());
        let blocked = |error: &NetError| error.code == NetErrorCode::BlockedByCsp;
        assert!(matches!(
            host.tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceComplete { status, .. }
                    if status.error.as_ref().is_some_and(blocked)
            )
        ));
        assert!(matches!(
            host.tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceResponse { result: Err(error), .. } if blocked(error)
            )
        ));
        assert!(matches!(
            host.tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceResponse { result: Err(error), .. } if blocked(error)
            )
        ));
        assert_eq!(host.fetches.borrow().len(), 3);
        // Its `performance` tells of one refused as it was loaded, not of a
        // `fetch()` its policy refused before.
        host.refuse_fetch(&sri_request, dom::RefusalReason::MixedContent);
        host.refuse_fetch(&fetch_request(true), dom::RefusalReason::Csp);
        assert_eq!(
            told(&host.loads),
            [
                "https://a.example/ Fetch",
                "https://a.example/ XmlHttpRequest"
            ]
        );
    }

    /// A worker's module load that failed ends as its response; another
    /// load, as its stream's end.
    #[test]
    fn a_workers_failed_load_ends_as_its_kind_does() {
        let worker = WorkerToken::Dedicated(DedicatedWorkerToken([1; 16]));
        let modules = HashMap::from([(
            3,
            ModuleFetch {
                url: "https://a.example/m.js".to_owned(),
                module_type: dom::ModuleType::JavaScript,
                outside: true,
            },
        )]);
        let fetches = HashMap::from([(
            5,
            WorkerFetch {
                id: 5,
                keepalive: false,
                is_xhr: false,
                streaming: false,
                url: "https://a.example/sri".to_owned(),
            },
        )]);
        assert!(matches!(
            worker_load_failure(3, &fetches, &modules, worker),
            RendererMsg::ResourceResponse { request_id: 3, worker: Some(w), result: Err(error) }
                if w == worker && error.code == NetErrorCode::Failed
        ));
        assert!(matches!(
            worker_load_failure(4, &fetches, &modules, worker),
            RendererMsg::ResourceComplete { request_id: 4, worker: Some(w), status }
                if w == worker
                    && status.error.as_ref().is_some_and(|error| error.code == NetErrorCode::Failed)
        ));
        assert!(matches!(
            worker_load_failure(5, &fetches, &modules, worker),
            RendererMsg::ResourceResponse { request_id: 5, worker: Some(w), result: Err(error) }
                if w == worker && error.code == NetErrorCode::Failed
        ));
    }

    /// A worker's request the browser says failed ends as its kind does,
    /// found in the table of its kind: a socket's fails in place (its end
    /// in the browser aborted), a blob read's with `NotReadableError`, any
    /// other as a load's network error.
    #[test]
    fn a_workers_failed_request_ends_in_the_table_of_its_kind() {
        use protocol::blob::{BlobClientEvent, BlobError, BlobHostRequest, WireBlobId};
        use protocol::websocket::WebSocketHostRequest;

        let worker = WorkerToken::Dedicated(DedicatedWorkerToken([2; 16]));
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let to_browser = protocol::control_channel::BrowserSender::from(to_browser);
        let transport = Arc::new(crate::blob::RendererBlobTransport::new(
            to_browser.clone(),
            Arc::default(),
        ));
        let blob_readers = crate::blob::BlobReaderManager::new(
            Arc::clone(&transport),
            Some(worker),
            Arc::new(|_| {}),
            Box::new(|_, _| {}),
        );
        let websockets = crate::websocket::WebSocketManager::new(
            to_browser,
            Rc::clone(&blob_readers),
            Some((worker, 1)),
            Arc::new(|| {}),
        );
        websockets
            .borrow_mut()
            .handle_command(dom::WebSocketCommand::Open {
                socket_id: 5,
                loader: Some(1),
                url: "ws://a.test/".to_owned(),
                protocols: Vec::new(),
            });
        let blob = transport.adopt_host_blob(WireBlobId::Host(2), 5, String::new());
        let dom::BlobBacking::Remote { handle, .. } = blob.backing() else {
            panic!("{blob:?}");
        };
        blob_readers
            .borrow_mut()
            .start_read(1, handle.clone(), 0, 5, true);
        let read = browser
            .try_iter()
            .find_map(|routed| match routed.msg {
                RendererHostMsg::Blob(BlobHostRequest::Read { request_id, .. }) => Some(request_id),
                _ => None,
            })
            .unwrap();
        let fetches = HashMap::new();
        let modules = HashMap::new();
        let failure =
            |id| worker_request_failure(id, worker, &websockets, &blob_readers, &fetches, &modules);

        assert!(failure(5).is_none());
        assert!(browser.try_iter().any(|routed| matches!(
            routed.msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 5 })
        )));
        assert!(matches!(
            failure(read),
            Some(RendererMsg::Blob {
                worker: Some(w),
                event: BlobClientEvent::ReadStarted {
                    request_id,
                    result: Err(BlobError::NotReadable),
                    ..
                },
            }) if w == worker && request_id == read
        ));
        assert!(matches!(
            failure(77),
            Some(RendererMsg::ResourceComplete { request_id: 77, worker: Some(w), .. })
                if w == worker
        ));
    }

    /// What tells a worker's tables a request wasn't sent fails it in a
    /// task of the worker's, as the browser's failure would come.
    #[test]
    fn a_workers_request_not_sent_fails_in_its_task() {
        let worker = WorkerToken::Shared(SharedWorkerToken([3; 16]));
        let tasks = Arc::new(WorkerScheduler::default());
        let not_sent = not_sent_in(&tasks, worker);
        not_sent(4, protocol::control_channel::SendError::Gone);
        assert!(matches!(
            tasks.try_next(|_| true),
            Some(WorkerTask::Browser(msg))
                if matches!(*msg, RendererMsg::RequestFailed {
                    id: 4,
                    worker: Some(w),
                    reason: protocol::request::RequestFailure::Gone,
                } if w == worker)
        ));
        drop(tasks);
        // Its thread gone: nothing.
        not_sent(5, protocol::control_channel::SendError::Gone);
    }

    #[test]
    fn worker_loaders_rejects_missing_or_zero_document_loader() {
        let make_start = |owner_loader| WorkerStart {
            url: url::Url::parse("https://example.test/worker.js").unwrap(),
            name: String::new(),
            owner_origin: None,
            owner_document: None,
            owner_loader,
            module: None,
            owner_cross_origin_isolated: false,
            owner_is_secure_context: true,
            owner_prohibits_mixed_security_contexts: true,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_agent_cluster: Box::new(dom::AgentCluster::unique()),
            owner_referrer: None,
            owner_referrer_policy: dom::ReferrerPolicy::Default,
            owner_content_security_policies: Arc::default(),
        };
        assert_eq!(WorkerLoaders::Documents.of(&make_start(None)), None);
        assert_eq!(WorkerLoaders::Documents.of(&make_start(Some(0))), None);
        assert_eq!(WorkerLoaders::Documents.of(&make_start(Some(7))), Some(7));
        // Nested worker inside a SharedWorker legitimately carries `loader: 0`
        // paired with `parent_worker: Some(WorkerToken::Shared(_))`.
        assert_eq!(WorkerLoaders::Worker(0).of(&make_start(None)), Some(0));
    }

    #[test]
    fn worker_redirects_enforce_mixed_content_after_csp() {
        #[derive(Default)]
        struct MixedRedirects;
        impl WorkerEngine for MixedRedirects {
            idle_engine!();

            fn mixed_content_allows_redirect(
                &mut self,
                _: site::mixed_content::ResourceKind,
                _: &str,
                url: &str,
            ) -> bool {
                !url.starts_with("http://insecure.example/")
            }
        }

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let host = worker_host(&renderer.scheduler, to_browser);
        let outside = OutsideCsp {
            policies: Arc::default(),
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            tell: OutsideCspTell::Owner {
                owner: Owner::Main,
                scheduler: renderer.scheduler.clone(),
                id: 9,
            },
        };
        let fetches = RefCell::new(HashMap::from([(
            1,
            WorkerFetch {
                id: 1,
                keepalive: false,
                is_xhr: false,
                streaming: true,
                url: "https://a.example/f".to_owned(),
            },
        )]));
        let modules = RefCell::new(HashMap::from([(
            2,
            ModuleFetch {
                url: "https://a.example/s.js".to_owned(),
                module_type: dom::ModuleType::JavaScript,
                outside: true,
            },
        )]));
        let mut engine = MixedRedirects;
        let token = host.token;
        worker_redirect_received(
            &mut engine,
            &host.tasks,
            &fetches,
            &modules,
            &outside,
            &host.to_browser,
            token,
            1,
            "http://insecure.example/f",
            false,
        );
        worker_redirect_received(
            &mut engine,
            &host.tasks,
            &fetches,
            &modules,
            &outside,
            &host.to_browser,
            token,
            2,
            "http://insecure.example/s.js",
            false,
        );
        let cancels = browser
            .try_iter()
            .filter(|routed| matches!(routed.msg, RendererHostMsg::CancelResource { .. }))
            .count();
        assert_eq!(cancels, 2);
        let first = host.tasks.try_next(|_| true);
        assert!(matches!(
            first,
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceComplete { status, .. }
                    if status.error.as_ref().is_some_and(|e| e.code == NetErrorCode::BlockedByMixedContent)
            )
        ));
        let second = host.tasks.try_next(|_| true);
        assert!(matches!(
            second,
            Some(WorkerTask::Browser(msg)) if matches!(
                &*msg,
                RendererMsg::ResourceResponse { result: Err(e), .. }
                    if e.code == NetErrorCode::BlockedByMixedContent
            )
        ));
    }

    #[test]
    fn upgrade_insecure_requests_for_worker_static_imports_and_redirects() {
        use dom_api::WorkerGlobalHost;
        use site::csp::Disposition;
        use site::mixed_content::InsecureRequestPolicy;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let mut host = worker_host(&renderer.scheduler, to_browser);
        let own = site::csp::SelfSource::new("https", "a.example", Some(443));
        let outside_policies: Arc<[site::csp::Policy]> = vec![
            site::csp::Policy::parse(
                "upgrade-insecure-requests; worker-src https:",
                Disposition::Enforce,
                site::csp::Delivery::Header,
                &own,
            ),
            site::csp::Policy::parse(
                "worker-src https:",
                Disposition::Report,
                site::csp::Delivery::Header,
                &own,
            ),
        ]
        .into();
        host.outside_csp = Rc::new(OutsideCsp {
            policies: Arc::clone(&outside_policies),
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
            tell: OutsideCspTell::Owner {
                owner: Owner::Main,
                scheduler: renderer.scheduler.clone(),
                id: 11,
            },
        });
        host.content_security_policies = vec![
            site::csp::Policy::parse(
                "upgrade-insecure-requests; connect-src https:",
                Disposition::Enforce,
                site::csp::Delivery::Header,
                &own,
            ),
            site::csp::Policy::parse(
                "connect-src https:",
                Disposition::Report,
                site::csp::Delivery::Header,
                &own,
            ),
        ]
        .into();
        host.insecure_requests_policy = InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS;

        // 1. Static outside module import upgrades http:// -> https://, sets upgrade_if_insecure,
        // passes Enforce worker-src https:, and reports pre-upgrade http:// to Report-Only.
        let insecure_mod = url::Url::parse("http://a.example/static.js").unwrap();
        let id = host.start_module_fetch(
            &insecure_mod,
            dom::ModuleType::JavaScript,
            dom::ScriptCors::Anonymous,
            true,
            None,
            dom::ReferrerPolicy::Default,
        );
        let sent_req = browser
            .try_iter()
            .find_map(|routed| match routed.msg {
                RendererHostMsg::FetchResource {
                    request_id,
                    request,
                    ..
                } if request_id == id => Some(request),
                _ => None,
            })
            .expect("upgraded static module fetch sent");
        assert_eq!(sent_req.url.as_str(), "https://a.example/static.js");
        assert!(sent_req.upgrade_if_insecure);
        let report_task = renderer
            .scheduler
            .try_next(crate::task_queue::TaskQueues::ALL);
        let Some(crate::task_queue::MainThreadTask::Worker {
            id: 11,
            event: WorkerEvent::CspViolations(vs),
        }) = report_task
        else {
            panic!("expected outside Report-Only violation");
        };
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0].disposition, Disposition::Report);
        assert_eq!(vs[0].blocked, site::csp::Blocked::Url(insecure_mod));

        // 2. `worker_redirect_received` forwards reconstructed pre-upgrade URL to
        // both `WorkerEngine::csp_allows_redirect_with_pre_upgrade` and `OutsideCsp`.
        #[derive(Default)]
        struct PreUpgradeSpy(Vec<(String, Option<String>)>);
        impl WorkerEngine for PreUpgradeSpy {
            idle_engine!();
            fn csp_allows_redirect_with_pre_upgrade(
                &mut self,
                _: site::csp::RequestDestination,
                _: &str,
                url: &str,
                pre_upgrade_url: Option<&str>,
            ) -> bool {
                self.0
                    .push((url.to_owned(), pre_upgrade_url.map(str::to_owned)));
                true
            }
        }
        let fetches = RefCell::new(HashMap::from([(
            50,
            WorkerFetch {
                id: 50,
                keepalive: false,
                is_xhr: false,
                streaming: true,
                url: "https://a.example/start".to_owned(),
            },
        )]));
        let modules = RefCell::new(HashMap::from([(
            51,
            ModuleFetch {
                url: "https://a.example/mod.js".to_owned(),
                module_type: dom::ModuleType::JavaScript,
                outside: true,
            },
        )]));
        let mut spy = PreUpgradeSpy::default();
        worker_redirect_received(
            &mut spy,
            &host.tasks,
            &fetches,
            &modules,
            &host.outside_csp,
            &host.to_browser,
            host.token,
            50,
            "https://other.example/hop",
            true,
        );
        assert_eq!(
            spy.0,
            [(
                "https://other.example/hop".to_owned(),
                Some("http://other.example/hop".to_owned()),
            )]
        );
        worker_redirect_received(
            &mut spy,
            &host.tasks,
            &fetches,
            &modules,
            &host.outside_csp,
            &host.to_browser,
            host.token,
            51,
            "https://other.example/redir.js",
            true,
        );
        let Some(crate::task_queue::MainThreadTask::Worker {
            id: 11,
            event: WorkerEvent::CspViolations(redir_vs),
        }) = renderer
            .scheduler
            .try_next(crate::task_queue::TaskQueues::ALL)
        else {
            panic!("expected outside redirect Report-Only violation");
        };
        assert_eq!(redir_vs.len(), 1);
        assert_eq!(redir_vs[0].disposition, Disposition::Report);
        assert_eq!(
            redir_vs[0].blocked,
            site::csp::Blocked::Url(url::Url::parse("https://a.example/mod.js").unwrap())
        );

        // 3. Sync `load_with_timeout` uses `insecure_scheme_was_upgraded` for Report-Only.
        let token = host.token;
        let mut req = fetch_request(true);
        req.upgrade_if_insecure = true;
        let expected_id = host.scheduler.next_request_id() + 1;
        post_task(
            &host.tasks,
            WorkerTask::Browser(Box::new(RendererMsg::ReceivedRedirect {
                request_id: expected_id,
                worker: Some(token),
                redirect: Box::new(protocol::network::RedirectInfo {
                    new_url: "https://other.example/sync-hop".to_owned(),
                    new_method: "GET".to_owned(),
                    response: *crate::body_collector::tests::head(&[]),
                    insecure_scheme_was_upgraded: true,
                }),
            })),
        );
        post_task(
            &host.tasks,
            WorkerTask::Browser(Box::new(RendererMsg::ResourceResponse {
                request_id: expected_id,
                worker: Some(token),
                result: Ok(protocol::network::ResourceResponse {
                    head: *crate::body_collector::tests::head(&[]),
                    encoded_body_length: 0,
                    body: protocol::BigBuffer::default(),
                }),
            })),
        );
        let answer = host.fetch_xhr_sync(&req, Some(std::time::Duration::from_secs(2)));
        assert!(matches!(
            answer.outcome,
            dom_api::SyncXhrOutcome::Response { .. }
        ));
        assert_eq!(answer.csp_violations.len(), 1);
        assert_eq!(answer.csp_violations[0].disposition, Disposition::Report);

        // 4. `OutsideCsp::allows_mixed_content` reports `block-all-mixed-content`
        // with the pre-redirect URL when a static module import redirects to HTTP.
        let bamc_outside = OutsideCsp {
            policies: vec![site::csp::Policy::parse(
                "block-all-mixed-content; report-uri /r",
                Disposition::Enforce,
                site::csp::Delivery::Header,
                &own,
            )]
            .into(),
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT,
            tell: OutsideCspTell::Owner {
                owner: Owner::Main,
                scheduler: renderer.scheduler.clone(),
                id: 12,
            },
        };
        assert!(!bamc_outside.allows_mixed_content(
            "https://a.example/root.js?q=1",
            "http://insecure.example/hop.js",
            true,
        ));
        let Some(crate::task_queue::MainThreadTask::Worker {
            id: 12,
            event: WorkerEvent::CspViolations(bamc_vs),
        }) = renderer
            .scheduler
            .try_next(crate::task_queue::TaskQueues::ALL)
        else {
            panic!("expected outside block-all-mixed-content violation");
        };
        assert_eq!(bamc_vs.len(), 1);
        assert_eq!(
            bamc_vs[0].effective_directive,
            site::csp::Directive::BlockAllMixedContent
        );
        assert_eq!(
            bamc_vs[0].blocked,
            site::csp::Blocked::Url(url::Url::parse("https://a.example/root.js?q=1").unwrap())
        );
    }

    /// `WorkerRuntime` RAII teardown runs `drain_pending_csp_reports`, `engine.teardown()`,
    /// WebSocket abort + `WebSocketWorkerDone`, EventSource cancel, and child worker
    /// termination on EVERY exit path (Dedicated parse error, Shared parse error, Shared
    /// top-level `self.close()`, and Shared `shared.stopping()`), and `run_loop` drains
    /// pending CSP reports on every turn.
    #[test]
    fn worker_runtime_raii_tears_down_on_all_early_exits_and_drains_csp_reports() {
        const TEARDOWN_CHANNEL_ID: u64 = 88;
        const CSP_DRAIN_CHANNEL_ID: u64 = 999;
        /// What a script says that nothing stopped.
        const NOT_STOPPED_CHANNEL_ID: u64 = 99;

        struct SpyEngine {
            sink: Option<Box<dyn dom::DomSink>>,
            global_host: Option<Box<dyn dom_api::WorkerGlobalHost>>,
            stop_released: Arc<AtomicBool>,
        }

        impl WorkerEngine for SpyEngine {
            fn bind_hosts(&mut self, hosts: dom_api::WorkerHostBundle) {
                if let Some(sink) = hosts.common.dom_sink {
                    self.sink = Some(sink);
                }
            }

            fn teardown(&mut self) {
                if let Some(sink) = self.sink.as_deref() {
                    sink.submit_broadcast_channel(dom::BroadcastChannelCommand::Unregister {
                        channel_id: TEARDOWN_CHANNEL_ID,
                    });
                }
            }

            fn create_global(
                &mut self,
                _: dom_api::WorkerGlobalParams,
                host: Box<dyn dom_api::WorkerGlobalHost>,
            ) {
                self.global_host = Some(host);
            }

            fn run_classic_script(&mut self, script: &ClassicScript<'_>) -> ScriptRunOutcome {
                if let Some(sink) = self.sink.as_deref() {
                    sink.submit_websocket(dom::WebSocketCommand::Open {
                        socket_id: 66,
                        loader: None,
                        url: "wss://example.test/ws".to_owned(),
                        protocols: Vec::new(),
                    });
                    sink.submit_event_source(dom::EventSourceCommand::Connect {
                        connection_id: 77,
                        document: None,
                        loader: None,
                        url: "https://example.test/events".to_owned(),
                        with_credentials: false,
                        last_event_id: String::new(),
                        initiator: "https://example.test".to_owned(),
                        referrer: None,
                        referrer_policy: dom::ReferrerPolicy::Default,
                        upgrade_if_insecure: false,
                    });
                    sink.submit_broadcast_channel(dom::BroadcastChannelCommand::Register {
                        channel_id: TEARDOWN_CHANNEL_ID,
                        loader: None,
                        opaque_scope: None,
                        name: "ch".to_owned(),
                    });
                }
                match script.source {
                    "parse_error" => ScriptRunOutcome::ParseError,
                    "close_now" => {
                        if let Some(host) = self.global_host.as_deref() {
                            host.close();
                        }
                        ScriptRunOutcome::Ran
                    }
                    "wait_stop" => {
                        let deadline =
                            std::time::Instant::now() + std::time::Duration::from_secs(5);
                        while !self.stop_released.load(Ordering::Acquire)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                        if !self.stop_released.load(Ordering::Acquire)
                            && let Some(sink) = self.sink.as_deref()
                        {
                            sink.submit_broadcast_channel(
                                dom::BroadcastChannelCommand::Unregister {
                                    channel_id: NOT_STOPPED_CHANNEL_ID,
                                },
                            );
                        }
                        ScriptRunOutcome::Ran
                    }
                    _ => ScriptRunOutcome::Ran,
                }
            }

            fn post_message(&mut self, _: dom::SerializedMessage) {
                if let Some(host) = self.global_host.as_deref() {
                    host.close();
                }
            }

            fn fetch_response(&mut self, _: u64, _: Result<dom_api::FetchedResponse, ()>) {}
            fn crypto_ready(&mut self, _: u64, _: dom::CryptoOutcome) {}
            fn queue_websocket_event(&mut self, _: u64, _: dom::WebSocketEvent) -> bool {
                false
            }
            fn event_source_response_head(
                &mut self,
                _: u64,
                _: protocol::network::ResponseHead,
            ) -> bool {
                false
            }
            fn event_source_chunk(&mut self, _: u64, _: &[u8]) -> bool {
                false
            }
            fn event_source_complete(&mut self, _: u64, _: Option<protocol::network::NetError>) {}
            fn queue_broadcast_channel_delivery(
                &mut self,
                _: u64,
                _: String,
                _: std::sync::Arc<dom::BroadcastMessageData>,
            ) -> bool {
                false
            }
            fn run_dom_task(&mut self, _: u64) -> bool {
                false
            }
            fn port_messages_arrived(&mut self) {}
            fn has_dom_task_due_for(&mut self, _: f64) -> bool {
                false
            }
            fn terminator(&mut self) -> Box<dyn Fn() + Send> {
                let stop_released = Arc::clone(&self.stop_released);
                Box::new(move || {
                    stop_released.store(true, Ordering::Release);
                })
            }
            fn take_harness_results(&mut self) -> Option<String> {
                None
            }
            fn drain_pending_csp_reports(&mut self) {
                if let Some(sink) = self.sink.as_deref() {
                    sink.submit_broadcast_channel(dom::BroadcastChannelCommand::Unregister {
                        channel_id: CSP_DRAIN_CHANNEL_ID,
                    });
                }
            }
        }

        fn make_spy(_: EngineSettings, _: dom::WorkerKind) -> Box<dyn WorkerEngine> {
            Box::new(SpyEngine {
                sink: None,
                global_host: None,
                stop_released: Arc::new(AtomicBool::new(false)),
            })
        }

        let count_channel_unregisters = |msgs: &[RendererHostMsg], id: u64| -> usize {
            msgs.iter()
                .filter(|m| {
                    matches!(
                        m,
                        RendererHostMsg::BroadcastChannel(
                            protocol::broadcast_channel::BroadcastChannelHostRequest::Unregister {
                                channel_id,
                            }
                        ) if *channel_id == id
                    )
                })
                .count()
        };

        let collect_until =
            |rx: &crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
             done: fn(&RendererHostMsg) -> bool|
             -> Vec<RendererHostMsg> {
                let mut msgs = Vec::new();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !msgs.iter().any(done) {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    assert!(
                        !left.is_zero(),
                        "timed out waiting for worker msg: {msgs:?}"
                    );
                    msgs.push(rx.recv_timeout(left).unwrap().msg);
                }
                msgs
            };

        // Case 1: SharedWorker parse error (`ran == Some(false)`) must still run RAII teardown.
        {
            let (mut sw, rx) = make_shared_workers(make_spy, Arc::default());
            let tok = SharedWorkerToken([11; 16]);
            sw.create(make_shared_init(tok, 1, b"parse_error"));
            let msgs = collect_until(&rx, |m| {
                matches!(m, RendererHostMsg::SharedWorkerScriptFailed { .. })
            });
            sw.terminate_all();
            assert_eq!(count_channel_unregisters(&msgs, TEARDOWN_CHANNEL_ID), 1);
            assert!(count_channel_unregisters(&msgs, CSP_DRAIN_CHANNEL_ID) >= 1);
            assert!(
                msgs.iter().any(|m| matches!(
                    m,
                    RendererHostMsg::WebSocket(
                        protocol::websocket::WebSocketHostRequest::WorkerDone { .. }
                    )
                )),
                "expected WebSocket WorkerDone before SharedWorkerScriptFailed: {msgs:?}"
            );
            assert!(
                msgs.iter()
                    .any(|m| matches!(m, RendererHostMsg::CancelResource { .. })),
                "expected EventSource CancelResource from abort_all: {msgs:?}"
            );
        }

        // Case 2: SharedWorker top-level `self.close()` runs RAII teardown cleanly.
        {
            let (mut sw, rx) = make_shared_workers(make_spy, Arc::default());
            let tok = SharedWorkerToken([12; 16]);
            sw.create(make_shared_init(tok, 2, b"close_now"));
            let msgs = collect_until(&rx, |m| {
                matches!(m, RendererHostMsg::SharedWorkerGone { .. })
            });
            sw.terminate_all();
            assert_eq!(count_channel_unregisters(&msgs, TEARDOWN_CHANNEL_ID), 1);
            assert!(count_channel_unregisters(&msgs, CSP_DRAIN_CHANNEL_ID) >= 1);
            assert!(
                msgs.iter().any(|m| matches!(
                    m,
                    RendererHostMsg::WebSocket(
                        protocol::websocket::WebSocketHostRequest::WorkerDone { .. }
                    )
                )),
                "expected WebSocket WorkerDone before SharedWorkerGone: {msgs:?}"
            );
            assert!(
                msgs.iter()
                    .any(|m| matches!(m, RendererHostMsg::CancelResource { .. })),
                "expected EventSource CancelResource from abort_all: {msgs:?}"
            );
        }

        // Case 3: SharedWorker stopped mid-script (`shared.stopping()`) still runs RAII teardown.
        {
            let (mut sw, rx) = make_shared_workers(make_spy, Arc::default());
            let tok = SharedWorkerToken([13; 16]);
            sw.create(make_shared_init(tok, 3, b"wait_stop"));
            // Wait for script to register its BroadcastChannel before stopping externally.
            let mut msgs = collect_until(&rx, |m| {
                matches!(
                    m,
                    RendererHostMsg::BroadcastChannel(
                        protocol::broadcast_channel::BroadcastChannelHostRequest::Register {
                            channel_id: TEARDOWN_CHANNEL_ID,
                            ..
                        }
                    )
                )
            });
            // Terminate sets `shared.stopping()` and invokes terminator() releasing script.
            sw.terminate_all();
            msgs.extend(rx.try_iter().map(|r| r.msg));
            assert_eq!(count_channel_unregisters(&msgs, NOT_STOPPED_CHANNEL_ID), 0);
            assert_eq!(count_channel_unregisters(&msgs, TEARDOWN_CHANNEL_ID), 1);
            assert!(count_channel_unregisters(&msgs, CSP_DRAIN_CHANNEL_ID) >= 1);
            assert!(
                msgs.iter().any(|m| matches!(
                    m,
                    RendererHostMsg::WebSocket(
                        protocol::websocket::WebSocketHostRequest::WorkerDone { .. }
                    )
                )),
                "expected WebSocket WorkerDone on shared.stopping() early exit: {msgs:?}"
            );
            assert!(
                msgs.iter()
                    .any(|m| matches!(m, RendererHostMsg::CancelResource { .. })),
                "expected EventSource CancelResource on shared.stopping() early exit: {msgs:?}"
            );
        }

        let start_dedicated = |url_str: &str| {
            let url = url::Url::parse(url_str).unwrap();
            dom_api::WorkerStart {
                url: url.clone(),
                name: String::new(),
                module: None,
                owner_origin: Some(url.origin()),
                owner_document: None,
                owner_loader: Some(7),
                owner_referrer: None,
                owner_cross_origin_isolated: false,
                owner_is_secure_context: true,
                owner_prohibits_mixed_security_contexts: true,
                owner_insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                owner_agent_cluster: Box::new(dom::AgentCluster::origin_keyed(0, url.origin())),
                owner_referrer_policy: dom::ReferrerPolicy::Default,
                owner_content_security_policies: Arc::default(),
            }
        };

        // Case 4: Dedicated worker parse error (`ran == Some(false)`) runs RAII teardown.
        {
            let (to_renderer, _compositor, renderer) = crate::task_queue::channel();
            let (to_browser, rx) = crossbeam_channel::unbounded();
            let to_browser: protocol::control_channel::BrowserSender = to_browser.into();
            let workers = Rc::new(Workers::new(
                Some(make_spy),
                EngineSettings { web_tests: false },
                Agent::default(),
                WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
                Arc::new(CanvasEncoder::new(renderer.scheduler.clone())),
                Arc::new(CryptoWorker::new(renderer.scheduler.clone())),
                Arc::new(crate::blob::RendererBlobTransport::new(
                    to_browser.clone(),
                    renderer.scheduler.request_ids(),
                )),
                renderer.scheduler.clone(),
                to_browser,
                Owner::Main,
                WorkerLoaders::Worker(7),
            ));
            let id = workers.start(start_dedicated("https://example.test/w.js"));
            let load_msg = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("dedicated worker script request");
            let (req_id, worker_tok) = match load_msg.msg {
                RendererHostMsg::DedicatedWorkerCreated {
                    request_id, worker, ..
                } => (request_id, worker),
                other => panic!("unexpected msg: {other:?}"),
            };
            to_renderer
                .send(
                    None,
                    RendererMsg::DedicatedWorkerScript {
                        worker: worker_tok,
                        request_id: req_id,
                        result: Ok(protocol::network::ResourceResponse {
                            head: protocol::network::ResponseHead {
                                url: "https://example.test/w.js".to_owned(),
                                mime_type: "text/javascript".to_owned(),
                                ..*crate::body_collector::tests::head(&[])
                            },
                            encoded_body_length: 11,
                            body: protocol::BigBuffer::from(b"parse_error".as_slice()),
                        }),
                        body_pipe: None,
                    },
                )
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if let Some(crate::task_queue::MainThreadTask::Worker {
                    id: got_id,
                    event: WorkerEvent::ScriptFailed,
                }) = renderer
                    .scheduler
                    .try_next(crate::task_queue::TaskQueues::ALL)
                {
                    assert_eq!(got_id, id);
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for ScriptFailed"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            workers.terminate_all();
            let msgs: Vec<RendererHostMsg> = rx.try_iter().map(|r| r.msg).collect();
            assert_eq!(count_channel_unregisters(&msgs, TEARDOWN_CHANNEL_ID), 1);
            assert!(count_channel_unregisters(&msgs, CSP_DRAIN_CHANNEL_ID) >= 1);
            let ws_done_pos = msgs
                .iter()
                .position(|m| {
                    matches!(
                        m,
                        RendererHostMsg::WebSocket(
                            protocol::websocket::WebSocketHostRequest::WorkerDone { .. }
                        )
                    )
                })
                .unwrap_or_else(|| {
                    panic!(
                        "dedicated worker parse error must run WebSocket finish_worker: {msgs:?}"
                    )
                });
            let es_cancel_pos = msgs
                .iter()
                .position(|m| matches!(m, RendererHostMsg::CancelResource { .. }))
                .unwrap_or_else(|| {
                    panic!("dedicated worker parse error must cancel EventSource: {msgs:?}")
                });
            assert!(
                ws_done_pos < es_cancel_pos,
                "WorkerRuntime::drop must send WebSocket WorkerDone before EventSource CancelResource: {msgs:?}"
            );
        }

        // Case 5: Running a worker loop turn invokes `drain_pending_csp_reports` per turn.
        {
            let (to_renderer, _compositor, renderer) = crate::task_queue::channel();
            let (to_browser, rx) = crossbeam_channel::unbounded();
            let to_browser: protocol::control_channel::BrowserSender = to_browser.into();
            let workers = Rc::new(Workers::new(
                Some(make_spy),
                EngineSettings { web_tests: false },
                Agent::default(),
                WorkerFonts::new(true, Arc::new(SystemFontSource::None), Default::default()),
                Arc::new(CanvasEncoder::new(renderer.scheduler.clone())),
                Arc::new(CryptoWorker::new(renderer.scheduler.clone())),
                Arc::new(crate::blob::RendererBlobTransport::new(
                    to_browser.clone(),
                    renderer.scheduler.request_ids(),
                )),
                renderer.scheduler.clone(),
                to_browser,
                Owner::Main,
                WorkerLoaders::Worker(7),
            ));
            let id = workers.start(start_dedicated("https://example.test/loop.js"));
            let load_msg = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("dedicated worker script request");
            let (req_id, worker_tok) = match load_msg.msg {
                RendererHostMsg::DedicatedWorkerCreated {
                    request_id, worker, ..
                } => (request_id, worker),
                other => panic!("unexpected msg: {other:?}"),
            };
            to_renderer
                .send(
                    None,
                    RendererMsg::DedicatedWorkerScript {
                        worker: worker_tok,
                        request_id: req_id,
                        result: Ok(protocol::network::ResourceResponse {
                            head: protocol::network::ResponseHead {
                                url: "https://example.test/loop.js".to_owned(),
                                mime_type: "text/javascript".to_owned(),
                                ..*crate::body_collector::tests::head(&[])
                            },
                            encoded_body_length: 15,
                            body: protocol::BigBuffer::from(b"loop_then_close".as_slice()),
                        }),
                        body_pipe: None,
                    },
                )
                .unwrap();
            workers.post(
                id,
                dom::SerializedMessage {
                    bytes: Vec::new(),
                    transferred: None,
                    ports: Vec::new(),
                    internal_port_count: 0,
                    agent_cluster: None,
                },
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if let Some(crate::task_queue::MainThreadTask::Worker {
                    id: got_id,
                    event: WorkerEvent::Closed,
                }) = renderer
                    .scheduler
                    .try_next(crate::task_queue::TaskQueues::ALL)
                {
                    assert_eq!(got_id, id);
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for Closed"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            workers.terminate_all();
            let msgs: Vec<RendererHostMsg> = rx.try_iter().map(|r| r.msg).collect();
            assert_eq!(count_channel_unregisters(&msgs, TEARDOWN_CHANNEL_ID), 1);
            // At least 3 drains: initial loop iteration, post-message iteration, and RAII drop.
            let csp_drains = count_channel_unregisters(&msgs, CSP_DRAIN_CHANNEL_ID);
            assert!(
                csp_drains >= 3,
                "expected per-turn + drop CSP drains, got {csp_drains}"
            );
        }
    }
}
