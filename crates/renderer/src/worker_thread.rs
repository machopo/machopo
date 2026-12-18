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
use crate::crypto_worker::CryptoWorker;
use crate::render_thread::SystemFontSource;
use crate::task_queue::MainThreadScheduler;

/// Font source configuration shared cheaply across worker threads in a
/// renderer process for lazy `OffscreenCanvas` 2D text shaping.
#[derive(Clone)]
pub(crate) struct WorkerFonts {
    test_fonts: bool,
    system_fonts: Arc<SystemFontSource>,
}

impl WorkerFonts {
    pub(crate) fn new(test_fonts: bool, system_fonts: Arc<SystemFontSource>) -> Self {
        Self {
            test_fonts,
            system_fonts,
        }
    }
}

/// Minimal `FrameLayout` installed on a worker thread: lazily creates a CPU
/// `RasterCache` (no extra raster thread per worker) and a `TextContext`
/// backed by built-in test fonts or `BrowserFontDataService`.
struct WorkerCanvasLayout {
    fonts: WorkerFonts,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    raster_cache: Option<raster::RasterCache>,
    text: Option<Option<layout::TextContext>>,
}

impl WorkerCanvasLayout {
    fn new(
        fonts: WorkerFonts,
        to_browser: BrowserSender,
        scheduler: Arc<MainThreadScheduler>,
    ) -> Self {
        Self {
            fonts,
            to_browser,
            scheduler,
            raster_cache: None,
            text: None,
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
        _flush: canvas::CanvasFlush,
    ) {
        let ops = std::mem::take(&mut data.ops);
        data.matrix = None;
        data.drawn_here = true;
        if ops.is_empty() || !data.has_valid_size() {
            return;
        }
        let cache = self.raster_cache.get_or_insert_with(Default::default);
        crate::canvas::draw_here_with_cache(
            data,
            ops,
            !settings.alpha,
            canvas::background(settings),
            cache,
        );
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
                    run(WorkerThread {
                        id,
                        token,
                        script_load,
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
            let client_id = self.scheduler.next_request_id();
            let earlier = self.connecting.borrow_mut().insert(client_id, local_root);
            debug_assert!(earlier.is_none(), "request {client_id} sent twice");
            self.scheduler.post_not_sent(
                Some(local_root),
                client_id,
                protocol::control_channel::SendError::Refused,
            );
            return Some(client_id);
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

    fn start_shared_worker(&self, start: SharedWorkerStart) -> Option<u64> {
        self.0.start_shared(start)
    }

    fn post_to_worker(&self, id: u64, message: dom::SerializedMessage) {
        self.0.post(id, message);
    }

    fn terminate_worker(&self, id: u64) {
        self.0.terminate(id);
    }

    fn port_waker(&self) -> Option<dom::PortWaker> {
        Some(match self.0.home {
            Owner::Main | Owner::Shared => self.0.scheduler.port_waker(),
            Owner::Worker(id) => self.0.scheduler.worker_port_waker(id),
        })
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
    module_fetches: Rc<RefCell<HashSet<u64>>>,
    /// The blob URLs it registered and hasn't revoked.
    blob_urls: RefCell<HashSet<String>>,
    /// Per-worker outbound IndexedDB `SubmitOp` throttle.
    idb_throttle: Rc<RefCell<crate::blob::IdbSubmitThrottle>>,
    /// Set by `close()`: its loop ends after the task that closed it.
    closing: Rc<Cell<bool>>,
    shared: Arc<Shared>,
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
    /// Loads `request` and waits for it, following its redirects; what
    /// else comes meanwhile put off. None if the worker is stopped first
    /// (its load closed), or the request wasn't sent.
    fn load(&self, request: ResourceRequest) -> Option<LoadResult> {
        match self.load_with_timeout(request, None) {
            SyncLoad::Done(result) => Some(*result),
            SyncLoad::NotSent | SyncLoad::TimedOut | SyncLoad::Stopped => None,
        }
    }

    /// Loads `request` synchronously up to `timeout` (if set), following its
    /// redirects while preserving unrelated queued `WorkerQueue::Browser`
    /// tasks (including streaming `WorkerTask::XhrBody` notifications).
    fn load_with_timeout(
        &self,
        request: ResourceRequest,
        timeout: Option<std::time::Duration>,
    ) -> SyncLoad {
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
        if sent.is_err() {
            return SyncLoad::NotSent;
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
                        ..
                    } if redirected == request_id => {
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
        if !matches!(outcome, SyncLoad::Done(_)) {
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
        outcome
    }

    fn next_request_id(&self) -> u64 {
        self.scheduler.next_request_id()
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
    fn fetch_script(&self, url: &url::Url) -> Option<dom_api::ImportedScript> {
        if self.shared.stopping() {
            return None;
        }
        let mut request =
            ResourceRequest::try_new(url.as_str(), RequestDestination::Script).ok()?;
        request.mode = RequestMode::NoCors;
        request.credentials = CredentialsMode::SameOrigin;
        request.initiator = Some(self.origin.clone());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            self.script_url.as_deref(),
            RequestDestination::Script,
            request.initiator.as_deref(),
        );
        let result = self.load(request)?;
        let script = imported_worker_script(&result)?;
        Some(dom_api::ImportedScript {
            source: script.source,
            url: script.url.into(),
            muted: script.tainting == ResponseTainting::Opaque,
        })
    }

    fn start_fetch(&self, request: &dom::FetchRequest) {
        if self.shared.stopping() {
            return;
        }
        let request_id = self.next_request_id();
        let earlier = self.fetches.borrow_mut().insert(
            request_id,
            WorkerFetch {
                id: request.id,
                keepalive: request.keepalive,
                is_xhr: request.is_xhr,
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
        let sent = self.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker: Some(self.token),
            loader: self.loader,
            request: resource,
        });
        self.not_sent(request_id, sent);
    }

    fn fetch_xhr_sync(
        &self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> dom_api::SyncXhrOutcome {
        if self.shared.stopping() {
            return dom_api::SyncXhrOutcome::Aborted;
        }
        let Some(mut resource) = crate::loader::fetch_resource_request(request) else {
            return dom_api::SyncXhrOutcome::NetworkError;
        };
        // Synchronous worker loads wait for a single whole-body `ResourceResponse`.
        resource.stream_response = false;
        match self.load_with_timeout(resource, timeout) {
            SyncLoad::Done(result) => crate::loader::sync_xhr_outcome(*result),
            SyncLoad::NotSent => dom_api::SyncXhrOutcome::NetworkError,
            SyncLoad::TimedOut => dom_api::SyncXhrOutcome::Timeout,
            SyncLoad::Stopped => dom_api::SyncXhrOutcome::Aborted,
        }
    }

    /// By CORS, with the worker's own destination (`worker` / `sharedworker`)
    /// for static module-graph descendants (`outside`) and `script` for dynamic
    /// `import()` (HTML's "fetch a module worker script graph" and "fetch an
    /// `import()` module script graph").
    fn start_module_fetch(
        &self,
        url: &url::Url,
        credentials: dom::ScriptCors,
        outside: bool,
        importer: Option<&url::Url>,
        referrer_policy: dom::ReferrerPolicy,
    ) -> u64 {
        let request_id = self.next_request_id();
        if self.shared.stopping() {
            return request_id;
        }
        let destination = if outside {
            match self.token {
                WorkerToken::Dedicated(_) => RequestDestination::Worker,
                WorkerToken::Shared(_) => RequestDestination::SharedWorker,
            }
        } else {
            RequestDestination::Script
        };
        let Ok(mut request) = ResourceRequest::try_new(url.as_str(), destination) else {
            let first = self.module_fetches.borrow_mut().insert(request_id);
            debug_assert!(first, "request {request_id} sent twice");
            self.not_sent(
                request_id,
                Err(protocol::control_channel::SendError::Refused),
            );
            return request_id;
        };
        request.mode = RequestMode::Cors;
        request.credentials = crate::loader::script_credentials(credentials);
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
        let first = self.module_fetches.borrow_mut().insert(request_id);
        debug_assert!(first, "request {request_id} sent twice");
        let sent = self.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker: Some(self.token),
            loader: self.loader,
            request,
        });
        self.not_sent(request_id, sent);
        request_id
    }

    fn cancel_fetch(&self, id: u64) {
        let request_id = {
            let mut fetches = self.fetches.borrow_mut();
            let Some(request_id) = fetches
                .iter()
                .find(|&(_, &fetch)| fetch.id == id)
                .map(|(&request_id, _)| request_id)
            else {
                return;
            };
            fetches.remove(&request_id);
            request_id
        };
        self.xhr_streams.borrow_mut().remove(&request_id);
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

    fn port_waker(&self) -> Option<dom::PortWaker> {
        Some(self.scheduler.worker_port_waker(self.token))
    }

    fn worker_token(&self) -> Option<protocol::WorkerToken> {
        Some(self.token)
    }

    /// A request that isn't sent fails as on the main thread
    /// (`RendererIndexedDbSink`).
    fn send_indexed_db(&self, request: dom_api::OutboundIdbRequest) {
        self.idb_throttle.borrow_mut().send(request);
    }
}

/// The browser's user agent string and whether automation controls it
/// (WebDriver's webdriver-active flag): what a worker's `navigator` says.
#[derive(Debug, Clone, Default)]
pub(crate) struct Agent {
    pub(crate) user_agent: String,
    pub(crate) webdriver: bool,
}

/// What a worker's thread starts with (Blink's `DedicatedWorkerThread`'s
/// startup data).
struct WorkerThread {
    id: u64,
    token: DedicatedWorkerToken,
    /// The number of the load of its script, which it waits for first.
    script_load: u64,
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
    let (mut engine, platform_posted) = setup_worker_engine(
        make,
        settings,
        dom::WorkerKind::Dedicated,
        &tasks,
        &shared,
        fonts.clone(),
        to_browser.clone(),
        scheduler.clone(),
        &crypto_worker,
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
        Some(credentials) => {
            crate::loader::module_loaded(&result).map(|root| MainScript::Module(root, credentials))
        }
    };
    let Some(main) = main else {
        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
        return;
    };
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
    let closing = Rc::new(Cell::new(false));
    let fetches = Rc::new(RefCell::new(HashMap::new()));
    let module_fetches = Rc::new(RefCell::new(HashSet::new()));
    let xhr_streams = Rc::new(RefCell::new(HashMap::new()));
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
    let idb_throttle = Rc::new(RefCell::new(crate::blob::IdbSubmitThrottle::new(
        to_browser.clone(),
        not_sent_in(&tasks, worker_token),
    )));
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
        fetches: fetches.clone(),
        xhr_streams: xhr_streams.clone(),
        module_fetches: module_fetches.clone(),
        blob_urls: RefCell::new(HashSet::new()),
        idb_throttle: Rc::clone(&idb_throttle),
        closing: closing.clone(),
        shared: shared.clone(),
    };
    let blob_wake_tasks = Arc::downgrade(&tasks);
    let blob_readers = crate::blob::BlobReaderManager::new(
        Arc::clone(&blob_transport),
        Some(WorkerToken::Dedicated(token)),
        Arc::new(move |read_id| {
            if let Some(tasks) = blob_wake_tasks.upgrade() {
                post_task(&tasks, WorkerTask::BlobPipeReadable { read_id });
            }
        }),
        not_sent_in(&tasks, WorkerToken::Dedicated(token)),
    );
    engine.set_blob_read_sink(crate::blob::BlobReaderManager::sink(&blob_readers));
    let ws_wake_tasks = Arc::downgrade(&tasks);
    let websockets = crate::websocket::WebSocketManager::new(
        to_browser.clone(),
        Rc::clone(&blob_readers),
        Some((WorkerToken::Dedicated(token), loader)),
        Arc::new(move || {
            if let Some(tasks) = ws_wake_tasks.upgrade() {
                post_task(&tasks, WorkerTask::WebSocketLocalEvents);
            }
        }),
    );
    engine.set_websocket_ids(blob_transport.websocket_ids());
    engine.set_indexed_db_ids(blob_transport.indexed_db_ids());
    engine.set_websocket_submitter(crate::websocket::WebSocketManager::submitter(&websockets));
    let es_readable_tasks = Arc::downgrade(&tasks);
    let es_local_tasks = Arc::downgrade(&tasks);
    let es_request_ids = Arc::clone(&scheduler);
    let event_sources = crate::eventsource::EventSourceManager::new(
        to_browser.clone(),
        Some((WorkerToken::Dedicated(token), loader)),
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
    );
    engine.set_event_source_submitter(crate::eventsource::EventSourceManager::submitter(
        &event_sources,
    ));
    engine.set_broadcast_channel_id_counter(blob_transport.broadcast_channel_ids());
    engine.set_broadcast_channel_submitter(crate::broadcast_channel::submitter(
        to_browser.clone(),
        Arc::clone(&blob_transport),
        Some((WorkerToken::Dedicated(token), loader)),
    ));
    engine
        .set_broadcast_channel_close_hook(crate::broadcast_channel::close_hook(to_browser.clone()));
    let keepalive_fetches: Rc<RefCell<HashMap<u64, u64>>> = Rc::new(RefCell::new(HashMap::new()));
    let fetch_streams = new_worker_fetch_streams(
        &tasks,
        to_browser.clone(),
        WorkerToken::Dedicated(token),
        Rc::clone(&keepalive_fetches),
    );
    engine.set_fetch_stream_sink(crate::fetch_stream::FetchStreamManager::sink(
        &fetch_streams,
    ));
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: url.clone(),
            origin,
            name: start.name.clone(),
            time_origin,
            user_agent: agent.user_agent.clone(),
            webdriver: agent.webdriver,
            module: start.module.is_some(),
            cross_origin_isolated: start.owner_cross_origin_isolated && url.scheme() != "data",
            // A `blob:` URL created by a secure `data:` context serializes as
            // `blob:null/<uuid>` whose `url.origin()` is opaque; trust the
            // owner's secure-context flag for `blob:` (same-origin blob store
            // prevents resolving an untrustworthy cross-origin blob).
            is_secure_context: start.owner_is_secure_context
                && (url.scheme() == "blob" || site::is_potentially_trustworthy_url(&url)),
            agent_cluster: (*start.owner_agent_cluster).clone(),
            referrer_policy: worker_referrer_policy,
            content_security_policies: worker_content_security_policies,
        },
        Box::new(host),
    );
    // The workers it makes, its thread hearing from them.
    let workers = Rc::new(Workers::new(
        Some(make),
        settings,
        agent,
        fonts,
        canvas_encoder.clone(),
        crypto_worker.clone(),
        blob_transport,
        scheduler.clone(),
        to_browser.clone(),
        Owner::Worker(worker_token),
        WorkerLoaders::Worker(loader),
    ));
    let mut begin_frame_sub = begin_frame.map(|(local_root, registrar)| {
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
    engine.set_worker_host(workers.host());
    // Run (`Some(true)`), not runnable (`Some(false)`: HTML's "run a worker"
    // fires a plain `error` at its `Worker`, and it runs no more), or a
    // module graph whose modules are yet to come (none).
    let ran = match main {
        MainScript::Classic(script) => Some(
            engine.run_classic_script(&ClassicScript {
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
            engine.run_module_graph(&start.url, root, credentials)
        }
    };
    if ran == Some(false) {
        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
        return;
    }
    // What its `Worker` posts waits in its queue till its script has run:
    // a module worker's graph may be yet to come.
    let failed = run_worker_loop(
        &mut *engine,
        &tasks,
        &shared,
        &closing,
        &platform_posted,
        &workers,
        &canvas_encoder,
        &blob_readers,
        &idb_throttle,
        &websockets,
        &event_sources,
        &fetch_streams,
        &keepalive_fetches,
        &fetches,
        &xhr_streams,
        &module_fetches,
        &to_browser,
        worker_token,
        ran == Some(true),
        &mut StartAnswer(None),
        &mut begin_frame_sub,
    );
    engine.abort_all_websockets();
    {
        let mut ws = websockets.borrow_mut();
        ws.abort_all();
        ws.finish_worker();
    }
    engine.abort_all_event_sources();
    event_sources.borrow_mut().abort_all();
    engine.abort_all_broadcast_channels();
    // Drop the `BeginFrame` subscription immediately so the compositor stops
    // asking Viz for frames without waiting for child worker joins.
    drop(begin_frame_sub);
    // The workers it made end with it (HTML: no owner left; Blink's
    // `DedicatedWorker::Dispose` terminates each), before its engine goes.
    workers.terminate_all();
    if failed {
        owner.post(&scheduler, id, WorkerEvent::ScriptFailed);
    } else if closing.get() && !shared.stopping() {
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
    let (mut engine, platform_posted) = setup_worker_engine(
        make,
        settings,
        dom::WorkerKind::Shared,
        &tasks,
        &shared,
        fonts.clone(),
        to_browser.clone(),
        scheduler.clone(),
        &crypto_worker,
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
    let closing = Rc::new(Cell::new(false));
    let fetches = Rc::new(RefCell::new(HashMap::new()));
    let xhr_streams = Rc::new(RefCell::new(HashMap::new()));
    let module_fetches = Rc::new(RefCell::new(HashSet::new()));
    let script_url =
        (!init.opaque && matches!(url.scheme(), "http" | "https")).then(|| url.as_str().to_owned());
    let idb_throttle = Rc::new(RefCell::new(crate::blob::IdbSubmitThrottle::new(
        to_browser.clone(),
        not_sent_in(&tasks, worker_token),
    )));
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
        fetches: fetches.clone(),
        xhr_streams: xhr_streams.clone(),
        module_fetches: module_fetches.clone(),
        blob_urls: RefCell::new(HashSet::new()),
        idb_throttle: Rc::clone(&idb_throttle),
        closing: closing.clone(),
        shared: shared.clone(),
    };
    let blob_wake_tasks = Arc::downgrade(&tasks);
    let blob_readers = crate::blob::BlobReaderManager::new(
        Arc::clone(&blob_transport),
        Some(WorkerToken::Shared(token)),
        Arc::new(move |read_id| {
            if let Some(tasks) = blob_wake_tasks.upgrade() {
                post_task(&tasks, WorkerTask::BlobPipeReadable { read_id });
            }
        }),
        not_sent_in(&tasks, WorkerToken::Shared(token)),
    );
    engine.set_blob_read_sink(crate::blob::BlobReaderManager::sink(&blob_readers));
    let ws_wake_tasks = Arc::downgrade(&tasks);
    let websockets = crate::websocket::WebSocketManager::new(
        to_browser.clone(),
        Rc::clone(&blob_readers),
        Some((WorkerToken::Shared(token), 0)),
        Arc::new(move || {
            if let Some(tasks) = ws_wake_tasks.upgrade() {
                post_task(&tasks, WorkerTask::WebSocketLocalEvents);
            }
        }),
    );
    engine.set_websocket_ids(blob_transport.websocket_ids());
    engine.set_indexed_db_ids(blob_transport.indexed_db_ids());
    engine.set_websocket_submitter(crate::websocket::WebSocketManager::submitter(&websockets));
    let es_readable_tasks = Arc::downgrade(&tasks);
    let es_local_tasks = Arc::downgrade(&tasks);
    let es_request_ids = Arc::clone(&scheduler);
    let event_sources = crate::eventsource::EventSourceManager::new(
        to_browser.clone(),
        Some((WorkerToken::Shared(token), 0)),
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
    );
    engine.set_event_source_submitter(crate::eventsource::EventSourceManager::submitter(
        &event_sources,
    ));
    engine.set_broadcast_channel_id_counter(blob_transport.broadcast_channel_ids());
    engine.set_broadcast_channel_submitter(crate::broadcast_channel::submitter(
        to_browser.clone(),
        Arc::clone(&blob_transport),
        Some((WorkerToken::Shared(token), 0)),
    ));
    engine
        .set_broadcast_channel_close_hook(crate::broadcast_channel::close_hook(to_browser.clone()));
    let keepalive_fetches: Rc<RefCell<HashMap<u64, u64>>> = Rc::new(RefCell::new(HashMap::new()));
    let fetch_streams = new_worker_fetch_streams(
        &tasks,
        to_browser.clone(),
        WorkerToken::Shared(token),
        Rc::clone(&keepalive_fetches),
    );
    engine.set_fetch_stream_sink(crate::fetch_stream::FetchStreamManager::sink(
        &fetch_streams,
    ));
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: url.clone(),
            origin,
            name: init.name,
            time_origin,
            user_agent: agent.user_agent.clone(),
            webdriver: agent.webdriver,
            module: init.module,
            cross_origin_isolated: init.cross_origin_isolated,
            is_secure_context: init.is_secure_context,
            // Each SharedWorker lives in its own unique agent cluster, shared
            // only with its own nested dedicated workers.
            agent_cluster: dom::AgentCluster::unique(),
            referrer_policy: init.referrer_policy,
            // Parsed again here, by the parser the browser read them with.
            content_security_policies: init.content_security_policies.to_site().into(),
        },
        Box::new(host),
    );
    let workers = Rc::new(Workers::new(
        Some(make),
        settings,
        agent,
        fonts,
        canvas_encoder.clone(),
        crypto_worker.clone(),
        blob_transport,
        scheduler.clone(),
        to_browser.clone(),
        Owner::Worker(worker_token),
        WorkerLoaders::Worker(0),
    ));
    engine.set_worker_host(workers.host());
    let ran = if init.module {
        let request_url = url::Url::parse(&init.request_url).unwrap_or_else(|_| url.clone());
        let root = dom_api::module::FetchedModule {
            url: url.clone(),
            source,
            referrer_policy: init.response_referrer_policy,
        };
        engine.run_module_graph(
            &request_url,
            root,
            crate::loader::script_cors(init.credentials),
        )
    } else {
        Some(
            engine.run_classic_script(&ClassicScript {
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
        workers.terminate_all();
        return;
    }
    if ran == Some(false) {
        workers.terminate_all();
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerScriptFailed { worker: token },
        );
        return;
    }
    if ran == Some(true) {
        if closing.get() {
            tasks.close();
            engine.abort_all_websockets();
            {
                let mut ws = websockets.borrow_mut();
                ws.abort_all();
                ws.finish_worker();
            }
            workers.terminate_all();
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
    let mut no_begin_frame = None;
    let failed = run_worker_loop(
        &mut *engine,
        &tasks,
        &shared,
        &closing,
        &platform_posted,
        &workers,
        &canvas_encoder,
        &blob_readers,
        &idb_throttle,
        &websockets,
        &event_sources,
        &fetch_streams,
        &keepalive_fetches,
        &fetches,
        &xhr_streams,
        &module_fetches,
        &to_browser,
        worker_token,
        ran == Some(true),
        &mut start,
        &mut no_begin_frame,
    );
    engine.abort_all_websockets();
    {
        let mut ws = websockets.borrow_mut();
        ws.abort_all();
        ws.finish_worker();
    }
    engine.abort_all_event_sources();
    event_sources.borrow_mut().abort_all();
    engine.abort_all_broadcast_channels();
    workers.terminate_all();
    if failed && !shared.stopping() {
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerScriptFailed { worker: token },
        );
    } else if closing.get() && !shared.stopping() {
        scheduler.remove_worker_route(worker_token);
        start.tell(
            &to_browser,
            RendererHostMsg::SharedWorkerGone { worker: token },
        );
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
    crypto_worker: &Arc<CryptoWorker>,
) -> (
    Box<dyn WorkerEngine>,
    Arc<crate::task_queue::PlatformTasksPosted>,
) {
    let mut engine = make(settings, kind);
    engine.set_canvas_layout(Box::new(WorkerCanvasLayout::new(
        fonts, to_browser, scheduler,
    )));
    let platform_posted = Arc::new(crate::task_queue::PlatformTasksPosted::default());
    engine.set_platform_task_waker(platform_task_waker(tasks, &platform_posted));
    {
        let tasks = Arc::downgrade(tasks);
        engine.set_task_waker(Box::new(move |number, at| {
            let Some(tasks) = tasks.upgrade() else {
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
        }));
    }
    engine.set_crypto_submitter(crypto_worker.worker_submitter(Arc::downgrade(tasks)));
    *shared
        .terminator
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(engine.terminator());
    engine.set_console_sink(Box::new(|message| {
        let kind = if message.uncaught {
            "uncaught"
        } else {
            "console"
        };
        crate::render_thread::print_console(kind, &message.text, &message.url, message.line);
    }));
    (engine, platform_posted)
}

struct WorkerXhrStream {
    fetch_id: u64,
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

#[derive(Clone, Copy)]
struct WorkerFetch {
    id: u64,
    keepalive: bool,
    is_xhr: bool,
}

fn new_worker_fetch_streams(
    tasks: &Arc<WorkerScheduler>,
    to_browser: BrowserSender,
    worker_token: WorkerToken,
    keepalive_fetches: Rc<RefCell<HashMap<u64, u64>>>,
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
        |_| {},
    )
}

fn read_worker_xhr_stream(
    engine: &mut dyn WorkerEngine,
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
    maybe_finish_worker_xhr_stream(engine, fetches, xhr_streams, request_id);
}

fn maybe_finish_worker_xhr_stream(
    engine: &mut dyn WorkerEngine,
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
    let ok = stream
        .completion
        .is_some_and(|status| status.error.is_none());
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
    module_fetches: &HashSet<u64>,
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
    Some(worker_load_failure(id, module_fetches, worker))
}

fn worker_load_failure(id: u64, module_fetches: &HashSet<u64>, worker: WorkerToken) -> RendererMsg {
    let error = NetError::new(NetErrorCode::Failed, String::new());
    let streaming = !module_fetches.contains(&id);
    crate::loader::load_failure(id, Some(worker), streaming, error)
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared worker event loop takes the thread-owned engine, queues, fetch tables, and child worker registry"
)]
fn run_worker_loop(
    engine: &mut dyn WorkerEngine,
    tasks: &Arc<WorkerScheduler>,
    shared: &Shared,
    closing: &Cell<bool>,
    platform_posted: &crate::task_queue::PlatformTasksPosted,
    workers: &Workers,
    canvas_encoder: &CanvasEncoder,
    blob_readers: &Rc<RefCell<crate::blob::BlobReaderManager>>,
    idb_throttle: &Rc<RefCell<crate::blob::IdbSubmitThrottle>>,
    websockets: &Rc<RefCell<crate::websocket::WebSocketManager>>,
    event_sources: &Rc<RefCell<crate::eventsource::EventSourceManager>>,
    fetch_streams: &Rc<RefCell<crate::fetch_stream::FetchStreamManager>>,
    keepalive_fetches: &Rc<RefCell<HashMap<u64, u64>>>,
    fetches: &RefCell<HashMap<u64, WorkerFetch>>,
    xhr_streams: &RefCell<HashMap<u64, WorkerXhrStream>>,
    module_fetches: &RefCell<HashSet<u64>>,
    to_browser: &BrowserSender,
    worker_token: WorkerToken,
    mut ran: bool,
    start: &mut StartAnswer,
    begin_frame: &mut Option<compositor::BeginFrameSubscription>,
) -> bool {
    let mut failed = false;
    loop {
        if shared.stopping() {
            break;
        }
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
        // Drain any `OffscreenCanvas.convertToBlob()` snapshots queued by the
        // initial script or the preceding task onto the shared encoder thread.
        for encode in engine.take_canvas_encodes() {
            canvas_encoder.send_to_worker(encode, Arc::downgrade(tasks));
        }
        for job in engine.take_image_bitmap_jobs() {
            canvas_encoder.send_bitmap_to_worker(job, Arc::downgrade(tasks));
        }
        let wanted = |queue| ran || queue != WorkerQueue::Owner;
        // A task of the DOM's due a while ago with nothing in the scheduler
        // for it never runs (its token was lost), and nothing else says
        // so: debug builds stop there, as the main thread does. Due 5 ms
        // ago, past the clocks' rounding.
        #[cfg(debug_assertions)]
        assert!(
            tasks.has_task(|_| true) || !engine.has_dom_task_due_for(5.0),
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
                engine.run_animation_frames(frame_time);
                if !shared.stopping() {
                    // HTML dedicated-worker "update the rendering": raster and
                    // commit dirty placeholder `OffscreenCanvas` frames once
                    // per `BeginFrame`, right after animation frame callbacks.
                    engine.flush_dirty_placeholders();
                }
                if !closing.get()
                    && !shared.stopping()
                    && let Some(sub) = begin_frame.as_mut()
                {
                    sub.finish_frame(engine.has_animation_frames());
                }
            }
            WorkerTask::PlatformTasks(priority) => {
                platform_posted.of(priority).store(false, Ordering::Release);
                engine.run_platform_tasks(priority);
            }
            // What a worker it made sends its `Worker`, as the main thread
            // takes it (`RenderThread::worker_event`).
            WorkerTask::Child { id: child, event } => match *event {
                WorkerEvent::Message(message) => engine.worker_message(child, message),
                WorkerEvent::Error(error) => engine.worker_error(child, &error),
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
                read_worker_xhr_stream(engine, tasks, fetches, xhr_streams, request_id);
            }
            WorkerTask::BlobPipeReadable { read_id } => {
                if let Some(event) = crate::blob::BlobReaderManager::drain(blob_readers, read_id) {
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
                    let es_conn = event_sources.borrow().connection_for_request(request_id);
                    if let Some(connection_id) = es_conn {
                        if engine.event_source_response_head(connection_id, *head) {
                            event_sources
                                .borrow_mut()
                                .attach_pipe(connection_id, body_pipe);
                        }
                        continue;
                    }
                    let entry = fetches.borrow().get(&request_id).copied();
                    let Some(entry) = entry else {
                        continue;
                    };
                    if !entry.is_xhr {
                        fetches.borrow_mut().remove(&request_id);
                        let is_null_body = matches!(head.status, 101 | 103 | 204 | 205 | 304);
                        let fetched = if is_null_body {
                            crate::loader::fetched_response_from_head(
                                &head,
                                dom_api::FetchedResponseBody::Inline(std::sync::Arc::from(&[][..])),
                            )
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
                            body_pipe: Some(body_pipe),
                            completion: None,
                        },
                    );
                    engine.xhr_response_head(fetch_id, xhr_head);
                    read_worker_xhr_stream(engine, tasks, fetches, xhr_streams, request_id);
                }
                RendererMsg::ResourceComplete {
                    request_id, status, ..
                } => {
                    if event_sources.borrow().owns_request(request_id) {
                        let completed = event_sources.borrow_mut().on_complete(request_id, status);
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
                        maybe_finish_worker_xhr_stream(engine, fetches, xhr_streams, request_id);
                        continue;
                    };
                    if let Some(fetch_id) = keepalive_fetches.borrow_mut().remove(&request_id) {
                        engine.fetch_keepalive_finished(fetch_id);
                    }
                    match crate::fetch_stream::FetchStreamManager::on_complete(
                        fetch_streams,
                        request_id,
                        status,
                    ) {
                        crate::fetch_stream::FetchCompleteOutcome::Ready(event) => {
                            engine.fetch_stream_event(request_id, event);
                        }
                        crate::fetch_stream::FetchCompleteOutcome::Deferred => {}
                        crate::fetch_stream::FetchCompleteOutcome::Unknown => {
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
                    let fetch = fetches.borrow_mut().remove(&request_id);
                    if let Some(fetch) = fetch {
                        engine.fetch_response(fetch.id, crate::loader::fetched_response(&result));
                    } else if module_fetches.borrow_mut().remove(&request_id) {
                        let module = crate::loader::module_loaded(&result);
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
                                            RendererHostMsg::SharedWorkerStarted { worker: token },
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
                RendererMsg::ReceivedRedirect { request_id, .. }
                    if fetches.borrow().contains_key(&request_id)
                        || module_fetches.borrow().contains(&request_id) =>
                {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = to_browser.send(RendererHostMsg::FollowRedirect {
                        request_id,
                        worker: Some(worker_token),
                    });
                }
                RendererMsg::IndexedDb { event, .. } => {
                    idb_throttle.borrow_mut().on_client_event(0, &event);
                    let transport = blob_readers.borrow().transport();
                    let adopted = crate::blob::adopt_idb_client_event(Some(&transport), event);
                    engine.indexed_db_event(adopted);
                }
                RendererMsg::WebSocket { event, .. } => {
                    for (socket_id, ev) in websockets.borrow_mut().on_client_event(event) {
                        engine.queue_websocket_event(socket_id, ev);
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
                    // An IndexedDB request's is in the engine's table.
                    let failure = engine
                        .indexed_db_request_failure(id)
                        .map(|event| RendererMsg::IndexedDb {
                            worker: Some(worker_token),
                            scope_id: 0,
                            event,
                        })
                        .or_else(|| {
                            worker_request_failure(
                                id,
                                worker_token,
                                websockets,
                                blob_readers,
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
    let fetched = crate::loader::module_loaded(result)?;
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

    impl WorkerEngine for Slow {
        fn create_global(
            &mut self,
            _: dom_api::WorkerGlobalParams,
            _: Box<dyn dom_api::WorkerGlobalHost>,
        ) {
        }

        fn run_classic_script(&mut self, _: &ClassicScript<'_>) -> ScriptRunOutcome {
            ScriptRunOutcome::Ran
        }

        fn post_message(&mut self, _: dom::SerializedMessage) {}

        fn fetch_response(&mut self, _: u64, _: Result<dom_api::FetchedResponse, ()>) {}

        fn set_task_waker(&mut self, _: dom::TaskWaker) {}

        fn set_crypto_submitter(&mut self, _: dom::CryptoSubmitter) {}

        fn crypto_ready(&mut self, _: u64, _: dom::CryptoOutcome) {}

        fn set_websocket_ids(&mut self, _: dom::WebSocketIds) {}

        fn set_websocket_submitter(&mut self, _: dom::WebSocketSubmitter) {}

        fn queue_websocket_event(&mut self, _: u64, _: dom::WebSocketEvent) -> bool {
            false
        }

        fn abort_all_websockets(&mut self) {}

        fn set_event_source_submitter(&mut self, _: dom::EventSourceSubmitter) {}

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

        fn abort_all_event_sources(&mut self) {}

        fn set_broadcast_channel_id_counter(
            &mut self,
            _: std::sync::Arc<base::AtomicSequenceNumber<u64>>,
        ) {
        }

        fn set_broadcast_channel_submitter(&mut self, _: dom::BroadcastChannelSubmitter) {}

        fn set_broadcast_channel_close_hook(&mut self, _: dom::BroadcastChannelCloseHook) {}

        fn queue_broadcast_channel_delivery(
            &mut self,
            _: u64,
            _: String,
            _: std::sync::Arc<dom::BroadcastMessageData>,
        ) -> bool {
            false
        }

        fn abort_all_broadcast_channels(&mut self) {}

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

        fn set_console_sink(&mut self, _: dom_api::ConsoleSink) {}

        fn take_harness_results(&mut self) -> Option<String> {
            None
        }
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
            WorkerFonts::new(true, Arc::new(SystemFontSource::None)),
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
            owner_agent_cluster: Box::new(dom::AgentCluster::unique()),
            owner_referrer: None,
            owner_referrer_policy: dom::ReferrerPolicy::Default,
            owner_content_security_policies: Arc::default(),
        });
        workers.terminate_all();
        assert!(ENGINE_GONE.load(Ordering::Acquire));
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
            referrer_policy: protocol::network::ReferrerPolicy::Default,
            owner_referrer_policy: protocol::network::ReferrerPolicy::Default,
            response_referrer_policy: None,
            content_security_policies: Default::default(),
        };
        let shared_workers = |engine| {
            let scheduler = Arc::new(MainThreadScheduler::default());
            let (to_browser, from_renderer) = crossbeam_channel::unbounded();
            let to_browser: protocol::control_channel::BrowserSender = to_browser.into();
            let workers = SharedWorkers::new(
                engine,
                EngineSettings { web_tests: false },
                Agent::default(),
                WorkerFonts::new(true, Arc::new(SystemFontSource::None)),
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
        let idb_throttle = Rc::new(RefCell::new(crate::blob::IdbSubmitThrottle::new(
            browser.clone(),
            not_sent_in(&tasks, token),
        )));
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
            blob_urls: RefCell::default(),
            idb_throttle,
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
            is_xhr,
            is_beacon: false,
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
            host.fetch_xhr_sync(&fetch_request(true), None),
            dom_api::SyncXhrOutcome::NetworkError
        ));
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
        let SyncLoad::Done(result) = host.load_with_timeout(request, bound) else {
            panic!("the load waited on");
        };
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

    /// A worker's module load that failed ends as its response; another
    /// load, as its stream's end.
    #[test]
    fn a_workers_failed_load_ends_as_its_kind_does() {
        let worker = WorkerToken::Dedicated(DedicatedWorkerToken([1; 16]));
        let modules = HashSet::from([3]);
        assert!(matches!(
            worker_load_failure(3, &modules, worker),
            RendererMsg::ResourceResponse { request_id: 3, worker: Some(w), result: Err(error) }
                if w == worker && error.code == NetErrorCode::Failed
        ));
        assert!(matches!(
            worker_load_failure(4, &modules, worker),
            RendererMsg::ResourceComplete { request_id: 4, worker: Some(w), status }
                if w == worker
                    && status.error.as_ref().is_some_and(|error| error.code == NetErrorCode::Failed)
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
        crate::blob::BlobReaderManager::sink(&blob_readers).start_read(
            1,
            handle.clone(),
            0,
            5,
            true,
        );
        let read = browser
            .try_iter()
            .find_map(|routed| match routed.msg {
                RendererHostMsg::Blob(BlobHostRequest::Read { request_id, .. }) => Some(request_id),
                _ => None,
            })
            .unwrap();
        let modules = HashSet::new();
        let failure = |id| worker_request_failure(id, worker, &websockets, &blob_readers, &modules);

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
}
