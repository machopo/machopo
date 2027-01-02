//! The renderer main thread's scheduler (Blink's `MainThreadSchedulerImpl`
//! over a `SequenceManager`): everything the main thread does arrives as
//! one task at a time, whichever thread posted it, in task queues by where
//! it comes from. Each task is numbered as it is posted, and the thread
//! takes the earliest of the queues it runs: the event loop all of them,
//! in the order they were posted; script paused at a breakpoint only
//! DevTools' and the rendering's (Blink's nested loop runs the same
//! scheduler with the page's queues paused), the others staying where they
//! are, in order. One queue is of a lower priority than the rest, taken
//! from while none of them has a task due: the engine's platform tasks
//! that are to run when there is time (`TaskQueue::LowPriorityPlatform`).
//! The others are all of one priority (Blink's differ further).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use base::AtomicSequenceNumber;
use base::sequence_manager::{QueuePriority, SequenceManager, Spec};
use compositor::{CompositorReceiver, CompositorSender, GpuCanvases, ToMainThread};
use dom_api::{DevToolsInterrupter, DevToolsQueued, PlatformTaskPriority};
use ipc::channel_end::ChannelEnd;
use ipc::data_pipe::Consumer;
use ipc::platform::Channel;
use protocol::control_channel::{ChannelLink, SendError, send_over, to_renderer};
use protocol::message_name::Named;
use protocol::network::ResponseHead;
use protocol::renderer::{RendererMsg, Routed};
use protocol::request::{ReplyWay, RequestFailure, RequestIds, RequestRoute};
use protocol::{DedicatedWorkerToken, LocalFrameToken, SharedWorkerToken, WorkerToken};

use crate::body_collector::{Answer, BodyCollector, LoadId};
use crate::canvas_readback::CanvasReadback;
use crate::relay_collector::RelayCollector;
use crate::video_decoder::GpuVideoDecoders;
use crate::webgl::{News, WebGlContexts};

/// One task for the renderer main thread.
pub(crate) enum MainThreadTask {
    /// A message from the browser (`content.mojom.Frame`,
    /// `blink.mojom.Widget`).
    Browser {
        local_root: Option<LocalFrameToken>,
        msg: Box<RendererMsg>,
    },
    /// From the compositor thread: a main frame to run
    /// (`ProxyMain::BeginMainFrame`), or input it didn't handle.
    Compositor {
        local_root: LocalFrameToken,
        task: ToMainThread,
    },
    /// From the canvas encoder thread: the file of the DOM's `toBlob`
    /// call numbered `id` (none if it couldn't be encoded).
    CanvasEncoded { id: u64, file: Option<Vec<u8>> },
    /// From the shared canvas codec thread: finished `createImageBitmap()` job
    /// `id` (`None` on decode/resize failure).
    ImageBitmapReady {
        id: u64,
        bitmap: Option<Box<canvas::bitmap::ImageBitmapData>>,
    },
    /// From the lazy Web Crypto thread: finished `SubtleCrypto` job `id`.
    CryptoReady {
        id: u64,
        outcome: Box<dom::CryptoOutcome>,
    },
    /// A streaming remote `Blob` `ipc::data_pipe` became readable or closed.
    BlobPipeReadable { read_id: u64 },
    /// A pull-driven streaming `fetch()` `ipc::data_pipe` became readable or closed.
    FetchStreamReadable { stream_id: u64 },
    /// Synthetic local `WebSocket` failure events buffered during a DOM call.
    WebSocketLocalEvents,
    /// A streaming `EventSource` `ipc::data_pipe` became readable or closed.
    EventSourceReadable { connection_id: u64 },
    /// Synthetic local `EventSource` completion events buffered during a DOM call.
    EventSourceLocalEvents,
    /// What became of a media element's player: from the player's threads, or
    /// the one its file comes on.
    Media {
        player: u64,
        event: crate::render_thread::MediaEvent,
    },
    /// Decoded `BroadcastChannel` delivery ready to queue on its DOM target.
    BroadcastChannel(crate::broadcast_channel::DeliveredBroadcast),
    /// From the lazy web font decoder thread: decoded SFNT/TTC bytes for job
    /// `id` (`None` when decoding or validation rejected the payload).
    FontDecoded { id: u64, bytes: Option<Vec<u8>> },
    /// Delayed `font-display` short/long timeout transition for one face.
    FontDisplayTimeout {
        document: dom::NodeId,
        face_id: u64,
        limit: crate::web_fonts::LoadLimitState,
    },
    /// The DOM's `fetch()` numbered `fetch` went nowhere (a revoked blob
    /// URL's): its network error, in a task of its own, as a response's.
    FetchFailed {
        local_root: LocalFrameToken,
        fetch: u64,
    },
    /// Releases the shared 64 KiB keepalive quota reserved for `fetch` after a
    /// streaming `fetch()` response pipe was cancelled before `ResourceComplete`.
    KeepaliveFinished { fetch: u64 },
    /// What the browser asked of the page's DevTools sessions.
    DevTools(DevToolsQueued),
    /// From the thread of the dedicated worker numbered `id`: what it
    /// sends its `Worker` (`worker_thread`).
    Worker {
        id: u64,
        event: crate::worker_thread::WorkerEvent,
    },
    /// A `SharedWorker` client port accepted on the IO thread before
    /// `CreateSharedWorker` registered the worker's route on the main thread.
    SharedWorkerConnect {
        worker: SharedWorkerToken,
        port: dom::PortEnd,
    },
    /// From another thread: the DOM's message ports may have messages
    /// (`dom::PortWaker`), which the DOM numbers as its tasks as this one
    /// ends, each a `DomTask` of its own.
    PortMessages,
    /// Barrier task posted by `PortBridge` when `PortClosed` carries a
    /// non-zero `retire_epoch`; dropping the handle signals that the main
    /// thread has finished any in-flight task that could name retired ports.
    PortEpochBarrier(Arc<crate::port_bridge::PortEpochBarrier>),
    /// Compositor-thread fence completion for a `DestroyLocalRoot` retirement
    /// epoch: the destroyed local root's `ProxyImpl` and swap promises have
    /// been dropped, so `AckFrameLifecycleEpoch` may advance past this epoch.
    FrameLifecycleBarrier(u64),
    /// From a dedicated worker thread: one or more placeholder `<canvas>`
    /// elements received a newer committed `OffscreenCanvas` frame
    /// (`Cx::apply_placeholder_frames`).
    PlaceholderFrames,
    /// From the IO thread, or whoever draws WebGL: a context is lost, or there may be room for
    /// one (`Cx::webgl_news`).
    WebGlNews,
    /// From the compositor thread: canvases that the GPU process had are lost
    /// (`Frame::lose_canvases`).
    CanvasesLost,
    /// The DOM's task numbered `number` (`dom::TaskWaker`): queued as the
    /// DOM numbered it, or as it came due (a timer's).
    DomTask { number: u64 },
    /// The renderer's own work, posted by the main thread (`post_internal`,
    /// `post_internal_at`).
    Internal(InternalTask),
    /// From the network service's thread: the body of the document
    /// navigation `navigation_id` sent `frame` to commit has more in its
    /// pipe, or its pipe is over (the pipe's watcher, Blink's
    /// `NavigationBodyLoader::OnReadable`).
    NavigationBody {
        local_root: LocalFrameToken,
        frame: LocalFrameToken,
        navigation_id: u64,
    },
    /// From the network service's thread: a streaming `XMLHttpRequest`
    /// response pipe has more bytes or closed (`Consumer::watch`).
    XhrBody {
        local_root: LocalFrameToken,
        request_id: u64,
    },
}

/// The renderer's own work that is a task of its own (Blink's internal
/// task types, kInternal* and kNetworking): what it does checks, as it
/// runs, whether it is still to be done (one cancelled or moved meanwhile
/// does nothing, as Blink's cancelled tasks are skipped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InternalTask {
    /// A child frame's document the renderer commits itself (a
    /// `javascript:` URL's, which the engine booked on the frame).
    ChildCommit(LocalFrameToken, LocalFrameToken),
    /// The parser's scripts that wait for a sheet that blocks scripts, tried
    /// again (Blink's `DidLoadAllScriptBlockingResources` posts it).
    RetryBlockedScripts(LocalFrameToken),
    /// The caret blinks (Blink's `FrameCaret` timer).
    CaretBlink(LocalFrameToken),
    /// One or more visible animated raster images are due to advance a frame
    /// (`cc::ImageAnimationController`).
    AnimatedImage(LocalFrameToken),
    /// A `<progress>` whose position isn't known moves (Blink's
    /// `LayoutProgress`'s timer).
    ProgressBars(LocalFrameToken),
    /// Periodic 50 ms autoscroll tick during an active pointer drag selection
    /// outside viewport or scroll container bounds (Blink's
    /// `AutoscrollController`).
    DragAutoscroll(LocalFrameToken),
    /// Throttled session-history viewport scroll offset sync to the browser
    /// (`UpdateState`).
    SyncScrollState(LocalFrameToken),
    /// Phase-less main-thread wheel scroll gesture timeout (100 ms) to emit
    /// `scrollend` after quiet wheel ticks.
    WheelScrollEnd(LocalFrameToken),
    /// Fallback timeout (~150 ms) releasing a held keyboard scroll gesture to
    /// emit `scrollend` if `keyup` was missed.
    KeyScrollEnd(LocalFrameToken),
    /// The intersection observers' `delay` is up: a frame for them (Blink's
    /// `ScheduleDelayedIntersection`).
    Intersections(LocalFrameToken),
    /// The browser may commit navigation numbered so now: the task that
    /// asked for it is over (Blink's `NotifyNavigationCancellationWindowEnded`).
    /// Of no local root: told whether the one that asked is here still or
    /// not.
    NavigationCancellationWindowEnded(u64),
    /// The main frame's new document's delay to be drawn is up
    /// (`RenderWidgetHostImpl`'s `TimeoutMonitor`).
    NewContentTimeout(LocalFrameToken),
    /// The engine's platform tasks of a priority that are due (V8's
    /// foreground tasks: Blink's `kMainThreadTaskQueueV8`, and its
    /// `kMainThreadTaskQueueV8UserVisible` and `…V8BestEffort` for the
    /// lower), in the queue of that priority (`queue`).
    PlatformTasks(PlatformTaskPriority),
    /// A document's network may have been quiet long enough (Blink's
    /// `IdlenessDetector`'s timer).
    NetworkIdle(LocalFrameToken),
    /// The engine's guests whose waits are over (a wasm guest's).
    Guests,
    /// The thread may have been idle long enough to give back the memory
    /// kept for it (Chromium's `MemoryReclaimer`).
    CollectMemory,
}

impl InternalTask {
    /// The queue it is posted to: the renderer's own work's, but for what
    /// is to wait for every other task due.
    fn queue(self) -> TaskQueue {
        match self {
            Self::PlatformTasks(PlatformTaskPriority::Low) => TaskQueue::LowPriorityPlatform,
            Self::PlatformTasks(PlatformTaskPriority::Normal)
            | Self::ChildCommit(..)
            | Self::RetryBlockedScripts(_)
            | Self::CaretBlink(_)
            | Self::AnimatedImage(_)
            | Self::ProgressBars(_)
            | Self::DragAutoscroll(_)
            | Self::SyncScrollState(_)
            | Self::WheelScrollEnd(_)
            | Self::KeyScrollEnd(_)
            | Self::Intersections(_)
            | Self::NavigationCancellationWindowEnded(..)
            | Self::NewContentTimeout(_)
            | Self::NetworkIdle(_)
            | Self::Guests
            | Self::CollectMemory => TaskQueue::Internal,
        }
    }
}

/// The scheduler's task queues (Blink's task queues by type), each in the
/// order its tasks were posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskQueue {
    /// The browser's messages.
    Browser,
    /// What renders the page and runs no script: the compositor's main
    /// frames, and the browser's requests for a frame
    /// (`RequestVisualState`, which `Page.captureScreenshot` waits on).
    Rendering,
    /// The input the compositor passes on.
    Input,
    /// What the browser asked of DevTools' sessions.
    DevTools,
    /// The canvas encoder's files.
    Canvas,
    /// What dedicated workers send their `Worker`s (Blink posts them to
    /// the posted message task source's queue).
    Worker,
    /// The DOM's tasks (its timers, the UA's, idle callbacks' timeouts,
    /// element tasks, messages): Blink's frame task queues by task type,
    /// in one, of the same priority.
    Dom,
    /// The renderer's own work (`InternalTask`): Blink's internal and
    /// networking task queues, in one, of the same priority.
    Internal,
    /// The engine's platform tasks that are to run once nothing else is
    /// due (V8's scavenge ahead of need, its marking steps, its memory
    /// reducer): Blink's `kMainThreadTaskQueueV8UserVisible` and
    /// `kMainThreadTaskQueueV8BestEffort`, in one. The one queue of a lower
    /// priority (`priority`): a task that measures how long script takes
    /// has its timer run before the collection its allocation asked for.
    LowPriorityPlatform,
}

impl TaskQueue {
    const ALL: [Self; 9] = [
        Self::Browser,
        Self::Rendering,
        Self::Input,
        Self::DevTools,
        Self::Canvas,
        Self::Worker,
        Self::Dom,
        Self::Internal,
        Self::LowPriorityPlatform,
    ];

    fn index(self) -> usize {
        self as usize
    }

    /// How soon its tasks are taken among the queues a wait asks for
    /// (Blink's `MainThreadSchedulerImpl::ComputePriority`, which tells
    /// more apart).
    fn priority(self) -> QueuePriority {
        match self {
            Self::LowPriorityPlatform => QueuePriority::Low,
            Self::Browser
            | Self::Rendering
            | Self::Input
            | Self::DevTools
            | Self::Canvas
            | Self::Worker
            | Self::Dom
            | Self::Internal => QueuePriority::Normal,
        }
    }
}

/// Which task queues a wait takes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TaskQueues(u16);

impl TaskQueues {
    /// The event loop's: every queue.
    pub(crate) const ALL: Self = Self(0b1_1111_1111);
    /// DevTools' alone.
    pub(crate) const DEVTOOLS: Self = Self(1 << TaskQueue::DevTools as u16);
    /// The rendering's alone.
    pub(crate) const RENDERING: Self = Self(1 << TaskQueue::Rendering as u16);
    /// The input's alone.
    pub(crate) const INPUT: Self = Self(1 << TaskQueue::Input as u16);
    /// Script paused's: DevTools' and the rendering's, which run no script.
    pub(crate) const PAUSED: Self =
        Self((1 << TaskQueue::DevTools as u16) | (1 << TaskQueue::Rendering as u16));

    fn has(self, queue: TaskQueue) -> bool {
        self.0 & (1 << queue as u16) != 0
    }
}

/// A task as queued, and (DevTools' messages) whether it is to interrupt
/// script.
struct Queued {
    task: MainThreadTask,
    interrupt: bool,
}

/// What the main thread keeps under its queues' lock.
#[derive(Default)]
struct MainExtra {
    /// The renderer's own tasks posted for the earliest of what keeps
    /// asking for them (`post_internal_once_at`), and when: until the
    /// first of each is taken.
    posted_once: Vec<(InternalTask, Instant)>,
    /// The browser said to shut down: a call waiting gives up, for the
    /// main thread to get to it.
    shutting_down: bool,
    /// Local roots for which `DestroyLocalRoot` has arrived: a sync call on
    /// any of them gives up immediately instead of waiting for a reply.
    destroyed_roots: HashSet<LocalFrameToken>,
    /// Every DevTools session attached through `RendererSender`, by session
    /// id: its owning local root and whether it is still live (not yet
    /// detached or synthetically detached on `DestroyLocalRoot`). The entry
    /// stays until the main thread finishes its detach so an `Attach` put
    /// back during a pause (or followed immediately by a `Detach`) still
    /// resolves its target local root.
    devtools_sessions: HashMap<String, (LocalFrameToken, bool)>,
}

/// The main thread's queues as `base::sequence_manager` takes them.
struct MainSpec;

impl Spec for MainSpec {
    type Queue = TaskQueue;
    type Task = Queued;
    type Reply = RendererMsg;
    type Extra = MainExtra;

    const QUEUES: &'static [TaskQueue] = &TaskQueue::ALL;

    fn index(queue: TaskQueue) -> usize {
        queue.index()
    }

    fn priority(queue: TaskQueue) -> QueuePriority {
        queue.priority()
    }

    /// The next of the same renderer's own task posted for the earliest
    /// is posted anew.
    fn taken(extra: &mut MainExtra, task: &Queued) {
        if let MainThreadTask::Internal(taken) = task.task {
            extra.posted_once.retain(|&(posted, _)| posted != taken);
        }
    }
}

/// The renderer main thread's task queues, which any thread posts to and
/// the main thread takes from (`base::sequence_manager`, as Blink's
/// `MainThreadSchedulerImpl` is over a `SequenceManager`).
#[derive(Default)]
pub struct MainThreadScheduler {
    state: SequenceManager<MainSpec>,
    /// The engine's, which has its thread take what interrupts script: set
    /// once, as the engine is made.
    interrupter: OnceLock<DevToolsInterrupter>,
    /// What stands for the ports of other processes here: set once, as
    /// the renderer starts. The router's messages go to it as they arrive,
    /// on whichever thread that is, not through the main thread.
    ports: OnceLock<Arc<crate::port_bridge::PortBridge>>,
    /// What the renderer has played: set once, as it starts. The channel for
    /// it goes to it as it arrives, as the ports' messages do to theirs.
    audio: OnceLock<crate::AudioOutput>,
    /// What decodes its videos in the GPU process: set once, as it starts. What
    /// they say goes to them from the IO thread.
    video_decoders: OnceLock<GpuVideoDecoders>,
    /// What draws its pages' WebGL there: set as `video_decoders`.
    webgl: OnceLock<WebGlContexts>,
    canvas_readback: OnceLock<CanvasReadback>,
    /// What draws its 2D canvases there, for the workers: the render thread has it, and a
    /// way to the GPU process with it, which is not to be kept longer here.
    gpu_canvases: OnceLock<Weak<GpuCanvases>>,
    /// The workers' threads, by token, while they run: what the browser
    /// answers one (its script, its loads) goes there, not through the main
    /// thread (Chromium gives each worker its own pipes to the browser, bound
    /// on its thread). A lock of its own: a worker's thread is told while the
    /// main thread waits on `state`.
    worker_routes: Mutex<HashMap<WorkerToken, Arc<crate::worker_thread::WorkerScheduler>>>,
    /// The dedicated workers' numbers, from 1: the renderer's, as any
    /// thread may make one (a worker makes its own).
    worker_ids: WorkerIds,
    /// The numbers of the renderer's requests that wait for the browser's
    /// answer, from 1: one count for all its threads (the browser tells a
    /// request failed by its number alone). Shared: the blob transport,
    /// which the port bridge here holds, counts with it too, and can't
    /// hold the scheduler back.
    request_ids: Arc<RequestIds>,
    /// A task for the engine's platform tasks ready waits
    /// (`platform_task_waker`), of each priority: V8 posts many at once,
    /// from its threads.
    platform_tasks_posted: PlatformTasksPosted,
    /// The bodies collected where they arrive, for loads whose threads
    /// take them whole: what the browser sends of them stops here.
    bodies: BodyCollector,
    /// Other renderers' messages whose contents come after them, held
    /// where they arrive till they came, and what comes behind them.
    relays: RelayCollector,
    /// Batched credit accumulator for variable-sized `IdbClientEvent` payloads
    /// read on the renderer IO thread (or in-process delivery thread), flushed
    /// back to the browser as `IdbHostRequest::AckResults`.
    idb_ack: Mutex<IdbAckBatcher>,
}

/// Batches per-renderer IndexedDB result-window acknowledgments on the
/// renderer IO thread so large results (`>= 1 MiB`) return credit immediately
/// while small results coalesce up to 64 messages per control message.
pub(crate) struct IdbAckBatcher {
    max_bytes: usize,
    max_count: usize,
    pending_bytes: usize,
    pending_count: usize,
}

impl Default for IdbAckBatcher {
    fn default() -> Self {
        Self::new(
            protocol::indexed_db::IDB_ACK_BATCH_BYTES,
            protocol::indexed_db::IDB_ACK_BATCH_COUNT,
        )
    }
}

impl IdbAckBatcher {
    pub(crate) fn new(max_bytes: usize, max_count: usize) -> Self {
        Self {
            max_bytes,
            max_count,
            pending_bytes: 0,
            pending_count: 0,
        }
    }

    /// Records `charge` bytes from one delivered `IdbClientEvent`, returning
    /// the ack byte count to send immediately when either the byte or message
    /// threshold is reached.
    pub(crate) fn record(&mut self, charge: usize) -> Option<u32> {
        if charge == 0 {
            return None;
        }
        self.pending_bytes = self.pending_bytes.saturating_add(charge);
        self.pending_count = self.pending_count.saturating_add(1);
        if self.pending_bytes >= self.max_bytes || self.pending_count >= self.max_count {
            self.take_ack()
        } else {
            None
        }
    }

    fn take_ack(&mut self) -> Option<u32> {
        if self.pending_bytes == 0 {
            self.pending_count = 0;
            return None;
        }
        let max_u32 = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
        let chunk = self.pending_bytes.min(max_u32);
        self.pending_bytes = self.pending_bytes.saturating_sub(chunk);
        if self.pending_bytes == 0 {
            self.pending_count = 0;
        }
        u32::try_from(chunk).ok()
    }
}

/// Whether a task for an engine's platform tasks ready waits in its
/// thread's queue, of each priority (the main thread's, a worker's).
#[derive(Debug, Default)]
pub(crate) struct PlatformTasksPosted {
    normal: std::sync::atomic::AtomicBool,
    low: std::sync::atomic::AtomicBool,
}

impl PlatformTasksPosted {
    pub(crate) fn of(&self, priority: PlatformTaskPriority) -> &std::sync::atomic::AtomicBool {
        match priority {
            PlatformTaskPriority::Normal => &self.normal,
            PlatformTaskPriority::Low => &self.low,
        }
    }
}

/// The renderer's dedicated workers' numbers, from 1.
#[derive(Debug)]
struct WorkerIds(AtomicSequenceNumber<u64>);

impl Default for WorkerIds {
    fn default() -> Self {
        Self(AtomicSequenceNumber::<u64>::starting_at(1))
    }
}

impl MainThreadScheduler {
    /// Posts `task` to `queue`, after every task posted before (`interrupt`:
    /// a DevTools message that is to interrupt script). Fails once the main
    /// thread has gone.
    fn post(
        &self,
        queue: TaskQueue,
        task: MainThreadTask,
        interrupt: bool,
    ) -> Result<(), RendererGone> {
        self.state
            .post(queue, Queued { task, interrupt })
            .map_err(|_| RendererGone)?;
        if interrupt && let Some(interrupter) = self.interrupter.get() {
            interrupter();
        }
        Ok(())
    }

    /// Best-effort in-process task post; silently drops the task once the main
    /// thread has exited.
    fn post_best_effort(&self, queue: TaskQueue, task: MainThreadTask) {
        if self.post(queue, task, false).is_err() {
            // Main thread already exited; queued task is dropped.
        }
    }

    /// The compositor thread's main frames and input.
    pub(crate) fn post_compositor(&self, local_root: LocalFrameToken, task: ToMainThread) {
        let queue = match task {
            // A failed raster's message too: it waits for nothing a
            // frame doesn't.
            ToMainThread::BeginMainFrame { .. } | ToMainThread::RasterFailed { .. } => {
                TaskQueue::Rendering
            }
            ToMainThread::Input { .. } | ToMainThread::CursorOverridden(_) => TaskQueue::Input,
        };
        self.post_best_effort(queue, MainThreadTask::Compositor { local_root, task });
    }

    /// What the dedicated worker numbered `id` sends its `Worker`, from its
    /// thread; dropped once the main thread has gone.
    pub(crate) fn post_worker(&self, id: u64, event: crate::worker_thread::WorkerEvent) {
        self.post_best_effort(TaskQueue::Worker, MainThreadTask::Worker { id, event });
    }

    /// What the pipe of the body of the document navigation
    /// `navigation_id` sent `frame` calls as it has more: a task in the
    /// browser's queue, after the commit that brought it (once the
    /// renderer is a process, the pipe's signal comes as the IPC
    /// channel's messages do); dropped once the main thread has gone.
    pub(crate) fn body_waker(
        self: &Arc<Self>,
        local_root: LocalFrameToken,
        frame: LocalFrameToken,
        navigation_id: u64,
    ) -> impl Fn() + Send + Sync + 'static {
        let scheduler = Arc::downgrade(self);
        move || {
            if let Some(scheduler) = scheduler.upgrade() {
                scheduler.post_best_effort(
                    TaskQueue::Browser,
                    MainThreadTask::NavigationBody {
                        local_root,
                        frame,
                        navigation_id,
                    },
                );
            }
        }
    }

    /// Waker registered on a streaming `XMLHttpRequest` response `data_pipe`.
    pub(crate) fn xhr_body_waker(
        self: &Arc<Self>,
        local_root: LocalFrameToken,
        request_id: u64,
    ) -> impl Fn() + Send + Sync + 'static {
        let scheduler = Arc::downgrade(self);
        move || {
            if let Some(scheduler) = scheduler.upgrade() {
                scheduler.post_best_effort(
                    TaskQueue::Browser,
                    MainThreadTask::XhrBody {
                        local_root,
                        request_id,
                    },
                );
            }
        }
    }

    /// What wakes the main thread for its ports' messages from workers'
    /// threads (a task in the queue of what workers send).
    pub(crate) fn port_waker(self: &Arc<Self>) -> dom::PortWaker {
        let scheduler = Arc::downgrade(self);
        Arc::new(move || {
            if let Some(scheduler) = scheduler.upgrade() {
                scheduler.post_best_effort(TaskQueue::Worker, MainThreadTask::PortMessages);
            }
        })
    }

    /// What wakes the main thread when a dedicated worker commits a frame to a
    /// placeholder `<canvas>` (`Dom::set_placeholder_waker`). Coalesced inside
    /// the DOM's placeholder inbox so bursty workers enqueue at most one task
    /// until drained.
    pub(crate) fn placeholder_waker(self: &Arc<Self>) -> dom::PortWaker {
        let scheduler = Arc::downgrade(self);
        Arc::new(move || {
            if let Some(scheduler) = scheduler.upgrade() {
                scheduler.post_best_effort(TaskQueue::Worker, MainThreadTask::PlaceholderFrames);
            }
        })
    }

    /// What has the main thread hear that there is news of its WebGL contexts.
    pub(crate) fn webgl_news(self: &Arc<Self>) -> News {
        let scheduler = Arc::downgrade(self);
        Arc::new(move || {
            if let Some(scheduler) = scheduler.upgrade() {
                scheduler.post_best_effort(TaskQueue::Internal, MainThreadTask::WebGlNews);
            }
        })
    }

    /// Has the main thread and the workers look for the canvases that the GPU process lost.
    pub(crate) fn canvases_lost(&self) {
        self.post_best_effort(TaskQueue::Internal, MainThreadTask::CanvasesLost);
        for tasks in self.lock_routes().values() {
            crate::worker_thread::post_task(tasks, crate::worker_thread::WorkerTask::CanvasesLost);
        }
    }

    /// What the main thread's DOM tells of its tasks (`dom::TaskWaker`):
    /// one due now queued in `TaskQueue::Dom`, a timer's held until it is
    /// due. On the main thread alone, which owns the DOM.
    pub(crate) fn dom_task_waker(self: &Arc<Self>) -> dom::TaskWaker {
        let scheduler = Arc::downgrade(self);
        Box::new(move |number, at| {
            let Some(scheduler) = scheduler.upgrade() else {
                return;
            };
            let task = MainThreadTask::DomTask { number };
            match at {
                Some(at) => scheduler.post_at(TaskQueue::Dom, task, at),
                None => scheduler.post_best_effort(TaskQueue::Dom, task),
            }
        })
    }

    /// `task` into `queue` as `at` comes (now, if it has).
    fn post_at(&self, queue: TaskQueue, task: MainThreadTask, at: Instant) {
        let task = Queued {
            task,
            interrupt: false,
        };
        if self.state.post_at(queue, task, at).is_err() {
            // Main thread already exited; delayed task is dropped.
        }
    }

    /// What wakes the main thread for its engine's platform tasks of a
    /// priority, from any thread (`ScriptEngine::set_platform_task_waker`):
    /// one task in the queue of that priority while none waits there for
    /// those ready, one as each delayed one is due.
    pub(crate) fn platform_task_waker(self: &Arc<Self>) -> dom_api::PlatformTaskWaker {
        let scheduler = Arc::downgrade(self);
        std::sync::Arc::new(move |priority, at| {
            let Some(scheduler) = scheduler.upgrade() else {
                return;
            };
            let task = InternalTask::PlatformTasks(priority);
            match at {
                Some(at) => scheduler.post_internal_at(task, at),
                None => {
                    if !scheduler
                        .platform_tasks_posted
                        .of(priority)
                        .swap(true, std::sync::atomic::Ordering::AcqRel)
                    {
                        scheduler.post_internal(task);
                    }
                }
            }
        })
    }

    /// The main thread takes the task of the platform tasks of `priority`:
    /// those posted from now on post another.
    pub(crate) fn platform_tasks_taken(&self, priority: PlatformTaskPriority) {
        self.platform_tasks_posted
            .of(priority)
            .store(false, std::sync::atomic::Ordering::Release);
    }

    /// The renderer's own work, a task of its own, after every task posted
    /// before (Blink's `PostTask` to an internal task runner).
    pub(crate) fn post_internal(&self, task: InternalTask) {
        self.post_best_effort(task.queue(), MainThreadTask::Internal(task));
    }

    /// The renderer's own work, a task of its own as `at` comes (Blink's
    /// `PostDelayedTask`, a timer's).
    pub(crate) fn post_internal_at(&self, task: InternalTask, at: Instant) {
        self.post_at(task.queue(), MainThreadTask::Internal(task), at);
    }

    /// The renderer's own work as `at` comes, unless the same is posted
    /// this way for then or sooner, or less than a millisecond later: one
    /// task for the earliest of a time asked for again and again (after
    /// each task, as each frame is made), which is converted to an
    /// `Instant` from another clock as it is asked for, and comes out a
    /// little different each time. One for a later time is posted all the
    /// same, and does nothing as it comes; once the one posted is taken,
    /// the next is posted anew.
    pub(crate) fn post_internal_once_at(&self, task: InternalTask, at: Instant) {
        let near = at.checked_add(Duration::from_millis(1)).unwrap_or(at);
        self.state.post_with(|extra| {
            if extra
                .posted_once
                .iter()
                .any(|&(posted, when)| posted == task && when <= near)
            {
                return None;
            }
            extra.posted_once.retain(|&(posted, _)| posted != task);
            extra.posted_once.push((task, at));
            let queue = task.queue();
            let task = Queued {
                task: MainThreadTask::Internal(task),
                interrupt: false,
            };
            Some((queue, task, Some(at)))
        });
    }

    /// What wakes worker `token`'s thread for its ports' messages from other
    /// threads; nothing once it is no more.
    pub(crate) fn worker_port_waker(self: &Arc<Self>, token: WorkerToken) -> dom::PortWaker {
        let scheduler = Arc::downgrade(self);
        Arc::new(move || {
            if let Some(scheduler) = scheduler.upgrade()
                && let Some(tasks) = scheduler.lock_routes().get(&token)
            {
                crate::worker_thread::post_task(
                    tasks,
                    crate::worker_thread::WorkerTask::PortMessages,
                );
            }
        })
    }

    /// What the browser sends worker `token` goes to `tasks`, its thread's
    /// scheduler, from now on.
    pub(crate) fn add_worker_route(
        &self,
        token: WorkerToken,
        tasks: Arc<crate::worker_thread::WorkerScheduler>,
    ) {
        self.lock_routes().insert(token, tasks);
    }

    /// Worker `token` is no more: what the browser still sends it is dropped.
    pub(crate) fn remove_worker_route(&self, token: WorkerToken) {
        self.lock_routes().remove(&token);
    }

    fn lock_routes(
        &self,
    ) -> MutexGuard<'_, HashMap<WorkerToken, Arc<crate::worker_thread::WorkerScheduler>>> {
        self.worker_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `msg` to worker `token`'s thread; returns `Err(Box::new(msg))` if no route is registered.
    fn try_post_to_worker(
        &self,
        token: WorkerToken,
        msg: RendererMsg,
    ) -> Result<(), Box<RendererMsg>> {
        if let Some(tasks) = self.lock_routes().get(&token) {
            crate::worker_thread::post_task(
                tasks,
                crate::worker_thread::WorkerTask::Browser(Box::new(msg)),
            );
            Ok(())
        } else {
            Err(Box::new(msg))
        }
    }

    /// `task` to worker `token`'s thread; dropped if it is no more.
    pub(crate) fn send_worker_task(
        &self,
        token: WorkerToken,
        task: crate::worker_thread::WorkerTask,
    ) {
        if let Some(tasks) = self.lock_routes().get(&token) {
            crate::worker_thread::post_task(tasks, task);
        }
    }

    /// Tries to deliver a newly accepted `SharedWorker` client `port` directly
    /// to `worker`'s thread; returns `Err(port)` if the worker's route is not
    /// currently registered (e.g. startup race right behind `CreateSharedWorker`).
    pub(crate) fn try_send_worker_connect(
        &self,
        worker: SharedWorkerToken,
        port: dom::PortEnd,
    ) -> Result<(), dom::PortEnd> {
        let routes = self.lock_routes();
        let Some(tasks) = routes.get(&WorkerToken::Shared(worker)) else {
            return Err(port);
        };
        crate::worker_thread::post_task(tasks, crate::worker_thread::WorkerTask::Connect(port));
        Ok(())
    }

    /// A new number for a request that waits for the browser's answer, from
    /// whichever thread sends it: unique in the renderer, so the browser
    /// tells one failed by its number alone.
    pub(crate) fn next_request_id(&self) -> u64 {
        self.request_ids.next()
    }

    /// The count `next_request_id` numbers with, for what numbers requests
    /// without the scheduler (the blob transport, each engine's
    /// `WebSocket`s).
    pub(crate) fn request_ids(&self) -> Arc<RequestIds> {
        Arc::clone(&self.request_ids)
    }

    /// A new dedicated worker's local number, from 1, for the JS `Worker`
    /// object in whichever thread made it.
    pub(crate) fn next_worker_id(&self) -> u64 {
        self.worker_ids.0.get_next()
    }

    /// Draws a fresh 128-bit random token identifying a dedicated worker
    /// across the renderer-browser boundary (`blink::DedicatedWorkerToken`).
    pub(crate) fn new_dedicated_worker_token() -> DedicatedWorkerToken {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
        DedicatedWorkerToken(bytes)
    }

    /// The canvas encoder's file of the `toBlob` call `id`.
    pub(crate) fn post_canvas_encoded(&self, id: u64, file: Option<Vec<u8>>) {
        self.post_best_effort(
            TaskQueue::Canvas,
            MainThreadTask::CanvasEncoded { id, file },
        );
    }

    pub(crate) fn post_image_bitmap_ready(
        &self,
        id: u64,
        bitmap: Option<Box<canvas::bitmap::ImageBitmapData>>,
    ) {
        self.post_best_effort(
            TaskQueue::Canvas,
            MainThreadTask::ImageBitmapReady { id, bitmap },
        );
    }

    pub(crate) fn post_crypto_ready(&self, id: u64, outcome: dom::CryptoOutcome) {
        self.post_best_effort(
            TaskQueue::Canvas,
            MainThreadTask::CryptoReady {
                id,
                outcome: Box::new(outcome),
            },
        );
    }

    pub(crate) fn post_blob_pipe_readable(&self, read_id: u64) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::BlobPipeReadable { read_id },
        );
    }

    pub(crate) fn post_fetch_stream_readable(&self, stream_id: u64) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::FetchStreamReadable { stream_id },
        );
    }

    pub(crate) fn post_websocket_local_events(&self) {
        self.post_best_effort(TaskQueue::Browser, MainThreadTask::WebSocketLocalEvents);
    }

    pub(crate) fn post_event_source_readable(&self, connection_id: u64) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::EventSourceReadable { connection_id },
        );
    }

    pub(crate) fn post_event_source_local_events(&self) {
        self.post_best_effort(TaskQueue::Browser, MainThreadTask::EventSourceLocalEvents);
    }

    /// What became of a media element's player, told as `at` comes, or now. Its
    /// element's tasks follow from it, so it waits as they do while script is
    /// stopped in the debugger.
    pub(crate) fn post_media_event(
        &self,
        player: u64,
        event: crate::render_thread::MediaEvent,
        at: Option<Instant>,
    ) {
        let task = MainThreadTask::Media { player, event };
        match at {
            Some(at) => self.post_at(TaskQueue::Dom, task, at),
            None => self.post_best_effort(TaskQueue::Dom, task),
        }
    }

    pub(crate) fn post_font_decoded(&self, id: u64, bytes: Option<Vec<u8>>) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::FontDecoded { id, bytes },
        );
    }

    pub(crate) fn post_font_display_timeout(
        &self,
        document: dom::NodeId,
        face_id: u64,
        limit: crate::web_fonts::LoadLimitState,
        at: Instant,
    ) {
        self.post_at(
            TaskQueue::Dom,
            MainThreadTask::FontDisplayTimeout {
                document,
                face_id,
                limit,
            },
            at,
        );
    }
    /// The network error of the DOM's `fetch()` numbered `fetch`, which
    /// went nowhere: after the browser's messages posted before, as its
    /// response would have been.
    pub(crate) fn post_fetch_failed(&self, local_root: LocalFrameToken, fetch: u64) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::FetchFailed { local_root, fetch },
        );
    }

    pub(crate) fn post_keepalive_finished(&self, fetch: u64) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::KeepaliveFinished { fetch },
        );
    }

    /// That the main thread's request `id`, of `local_root`, wasn't sent
    /// (`error`): after the tasks posted before, it fails as one the
    /// browser said failed would, through its own table (in a task of its
    /// own: the caller may be in script).
    pub(crate) fn post_not_sent(
        &self,
        local_root: Option<LocalFrameToken>,
        id: u64,
        error: protocol::control_channel::SendError,
    ) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::Browser {
                local_root,
                msg: Box::new(RendererMsg::RequestFailed {
                    id,
                    worker: None,
                    reason: error.into(),
                }),
            },
        );
    }

    /// The network error of request `request_id`, for `url`, which its
    /// document's CSP or Mixed Content policy refused before it was sent:
    /// after the browser's messages posted before, as the browser refusing
    /// it would have answered.
    pub(crate) fn post_request_refused(
        &self,
        request_id: u64,
        url: &str,
        code: protocol::network::NetErrorCode,
    ) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::Browser {
                local_root: None,
                msg: Box::new(RendererMsg::ResourceResponse {
                    request_id,
                    worker: None,
                    result: Err(protocol::network::NetError::new(code, url)),
                }),
            },
        );
    }

    /// The network error of request `request_id`, which went nowhere (a
    /// revoked blob URL's script): after the browser's messages posted
    /// before, as the browser's answer would have been, with its error
    /// (`ERR_FILE_NOT_FOUND`, the browser's blob registry's).
    pub(crate) fn post_request_failed(&self, request_id: u64, url: &str) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::Browser {
                local_root: None,
                msg: Box::new(RendererMsg::ResourceResponse {
                    request_id,
                    worker: None,
                    result: Err(protocol::network::NetError::new(
                        protocol::network::NetErrorCode::FileNotFound,
                        url,
                    )),
                }),
            },
        );
    }

    /// The earliest task of `queues`, waiting for one until `timeout` has
    /// passed (forever if none).
    pub(crate) fn next(
        &self,
        queues: TaskQueues,
        timeout: Option<Duration>,
    ) -> Option<MainThreadTask> {
        self.state
            .next(|queue| queues.has(queue), timeout)
            .map(|queued| queued.task)
    }

    /// The earliest task of `queues`, if there is one.
    pub(crate) fn try_next(&self, queues: TaskQueues) -> Option<MainThreadTask> {
        self.state
            .try_next(|queue| queues.has(queue))
            .map(|queued| queued.task)
    }

    /// Which of `queues` the earliest task is in, waiting for one: what
    /// script paused does next, left queued.
    pub(crate) fn wait_for(&self, queues: TaskQueues) -> TaskQueue {
        self.state.wait_for(|queue| queues.has(queue))
    }

    /// A process-level call to the browser that waits for its answer (a mojo
    /// `[Sync]` call): `send` sends the message with the number given, and the
    /// calling thread waits for the answer of that number, which the browser's
    /// sender puts aside for it (`post_reply`), every task left queued, in
    /// order. Fails at once if the message wasn't sent; fails as the browser
    /// says it does (`RequestFailed`, its answer refused or let go of); and
    /// fails if the renderer is shutting down or has gone first: nothing
    /// will answer.
    pub(crate) fn sync_call(
        &self,
        send: impl FnOnce(u64) -> Result<(), SendError>,
    ) -> Result<RendererMsg, RequestFailure> {
        self.sync_call_of(None, send)
    }

    /// Like [`Self::sync_call`], additionally giving up immediately if
    /// `local_root` has received `DestroyLocalRoot` on the IO thread while
    /// waiting (or before the call starts).
    pub(crate) fn sync_call_of(
        &self,
        local_root: Option<LocalFrameToken>,
        send: impl FnOnce(u64) -> Result<(), SendError>,
    ) -> Result<RendererMsg, RequestFailure> {
        // The whole of the wait, with the message sent in it: what the
        // tests that count the main thread's waits for the browser count.
        let _span = trace_event::trace_event!("SyncCall");
        let id = self.next_request_id();
        // Before it is sent: its answer may come before `sync_wait` looks.
        self.state.expect_reply(id);
        if let Err(error) = send(id) {
            self.state.forget_reply(id);
            return Err(error.into());
        }
        let reply = self.state.sync_wait(id, |extra| {
            extra.shutting_down
                || local_root.is_some_and(|root| extra.destroyed_roots.contains(&root))
        });
        match reply {
            Some(RendererMsg::RequestFailed { reason, .. }) => Err(reason),
            Some(reply) => Ok(reply),
            None => Err(RequestFailure::Gone),
        }
    }

    /// The browser's answer to the call numbered `id` (`sync_call`), for
    /// that call alone; given back if no call waits for it.
    fn post_reply(&self, id: u64, reply: RendererMsg) -> Result<Option<RendererMsg>, RendererGone> {
        self.state.post_reply(id, reply).map_err(|_| RendererGone)
    }

    /// The browser said to shut down: a call waiting gives up.
    fn shutting_down(&self) {
        self.state.with_extra(|extra| extra.shutting_down = true);
    }

    /// Records `session` as attached to `local_root`; returns `false` if
    /// `local_root` is already destroying so the late attach is dropped.
    fn record_devtools_attach(&self, local_root: LocalFrameToken, session: &str) -> bool {
        self.state.with_extra(|extra| {
            if extra.destroyed_roots.contains(&local_root) {
                return false;
            }
            extra
                .devtools_sessions
                .insert(session.to_owned(), (local_root, true));
            true
        })
    }

    /// Marks `session` as no longer live on the sender side while keeping its
    /// local-root mapping until the main thread finishes its detach.
    fn record_devtools_detach(&self, session: &str) {
        self.state.with_extra(|extra| {
            if let Some((_, live)) = extra.devtools_sessions.get_mut(session) {
                *live = false;
            }
        });
    }

    /// Marks `local_root` as destroying (waking any `sync_call_of` for it) and
    /// returns every currently live DevTools session belonging to `local_root`,
    /// marking each non-live so the caller can enqueue synthetic detaches.
    fn destroy_local_root(&self, local_root: LocalFrameToken) -> Vec<String> {
        self.state.with_extra(|extra| {
            extra.destroyed_roots.insert(local_root);
            let mut sessions: Vec<String> = extra
                .devtools_sessions
                .iter_mut()
                .filter_map(|(session, (root, live))| {
                    if *root == local_root && *live {
                        *live = false;
                        Some(session.clone())
                    } else {
                        None
                    }
                })
                .collect();
            sessions.sort_unstable();
            sessions
        })
    }

    /// Which local root owns DevTools `session`, as recorded when
    /// `DevToolsAttach` arrived on the sender.
    pub(crate) fn devtools_session_root(&self, session: &str) -> Option<LocalFrameToken> {
        self.state
            .with_extra(|extra| extra.devtools_sessions.get(session).map(|&(root, _)| root))
    }

    /// Drops `session`'s local-root entry once the main thread has finished
    /// detaching it (if it was not re-attached in the meantime).
    pub(crate) fn forget_devtools_session(&self, session: &str) {
        self.state.with_extra(|extra| {
            if matches!(extra.devtools_sessions.get(session), Some(&(_, false))) {
                extra.devtools_sessions.remove(session);
            }
        });
    }

    /// Whether a task waits in `queues`.
    pub(crate) fn has_task(&self, queues: TaskQueues) -> bool {
        self.state.has_task(|queue| queues.has(queue))
    }

    /// Whether work `due` says was due has no task here to run it
    /// (`SequenceManager::has_lost_task`).
    #[cfg(debug_assertions)]
    pub(crate) fn has_lost_task(&self, due: impl FnOnce() -> bool) -> bool {
        self.state.has_lost_task(due)
    }

    /// The engine's (`ScriptEngine::set_devtools_queue`): the first one given.
    pub(crate) fn set_port_bridge(self: &Arc<Self>, bridge: Arc<crate::port_bridge::PortBridge>) {
        bridge.set_scheduler(Arc::downgrade(self));
        if self.ports.set(bridge).is_err() {
            tracing::warn!("the scheduler has a port bridge already");
        }
    }

    /// Posts `token` to every active worker thread and then to the main thread
    /// so its `Drop` fires only after every thread in the renderer process has
    /// finished the task that was running when `PortClosed` arrived.
    pub(crate) fn post_port_epoch_barrier(&self, token: Arc<crate::port_bridge::PortEpochBarrier>) {
        let workers: Vec<Arc<crate::worker_thread::WorkerScheduler>> =
            self.lock_routes().values().cloned().collect();
        for tasks in workers {
            crate::worker_thread::post_task(
                &tasks,
                crate::worker_thread::WorkerTask::PortEpochBarrier(Arc::clone(&token)),
            );
        }
        self.post_best_effort(TaskQueue::Browser, MainThreadTask::PortEpochBarrier(token));
    }

    /// Notifies the main thread that the compositor thread has finished
    /// shutting down a destroyed local root for `epoch`.
    pub(crate) fn post_frame_lifecycle_barrier(&self, epoch: u64) {
        self.post_best_effort(
            TaskQueue::Browser,
            MainThreadTask::FrameLifecycleBarrier(epoch),
        );
    }

    pub(crate) fn port_bridge(&self) -> Option<&Arc<crate::port_bridge::PortBridge>> {
        self.ports.get()
    }

    pub(crate) fn set_audio_output(&self, audio: crate::AudioOutput) {
        if self.audio.set(audio).is_err() {
            tracing::warn!("the scheduler has an audio output already");
        }
    }

    pub(crate) fn audio_output(&self) -> Option<&crate::AudioOutput> {
        self.audio.get()
    }

    pub(crate) fn set_video_decoders(&self, decoders: GpuVideoDecoders) {
        if self.video_decoders.set(decoders).is_err() {
            tracing::warn!("the scheduler has the videos' decoders already");
        }
    }

    /// Those that the renderer has in the GPU process: none where that isn't its
    /// own process's to reach.
    pub(crate) fn video_decoders(&self) -> Option<&GpuVideoDecoders> {
        self.video_decoders.get()
    }

    pub(crate) fn set_webgl(&self, webgl: WebGlContexts) {
        if self.webgl.set(webgl).is_err() {
            tracing::warn!("the scheduler has the WebGL contexts already");
        }
    }

    /// Those that the renderer has in the GPU process: none where `video_decoders` has
    /// none.
    pub(crate) fn webgl(&self) -> Option<&WebGlContexts> {
        self.webgl.get()
    }

    pub(crate) fn set_canvas_readback(&self, readback: CanvasReadback) {
        if self.canvas_readback.set(readback).is_err() {
            tracing::warn!("the scheduler has what reads canvases already");
        }
    }

    /// What reads the 2D canvases that the renderer has in the GPU process: none where
    /// `video_decoders` has none.
    pub(crate) fn canvas_readback(&self) -> Option<&CanvasReadback> {
        self.canvas_readback.get()
    }

    pub(crate) fn set_gpu_canvases(&self, canvases: &Arc<GpuCanvases>) {
        if self.gpu_canvases.set(Arc::downgrade(canvases)).is_err() {
            tracing::warn!("the scheduler has what draws canvases already");
        }
    }

    /// What draws the renderer's 2D canvases in the GPU process, once it has a compositor,
    /// which hears whether any are.
    pub(crate) fn gpu_canvases(&self) -> Option<Arc<GpuCanvases>> {
        self.gpu_canvases.get()?.upgrade()
    }

    /// The renderer ends: nothing that is the scheduler's keeps the way to
    /// the browser, which waits for the last of them to go. (Those who send
    /// the renderer messages keep the scheduler.)
    pub(crate) fn close_ways_to_browser(&self) {
        if let Some(bridge) = self.port_bridge() {
            bridge.close();
        }
        if let Some(audio) = self.audio_output() {
            audio.close();
        }
    }

    pub(crate) fn set_interrupter(&self, interrupter: DevToolsInterrupter) {
        if self.interrupter.set(interrupter).is_err() {
            tracing::warn!("the scheduler has an interrupter already");
        }
    }

    /// The DevTools messages that are to interrupt script, taken out in
    /// order: those before any attach or detach (whose sessions the engine
    /// knows).
    pub(crate) fn take_interrupting(&self) -> Vec<(String, String)> {
        let mut known = true;
        self.state
            .take_matching(TaskQueue::DevTools, |queued| {
                // After an attach or detach, the sessions aren't known yet.
                known &= matches!(
                    queued.task,
                    MainThreadTask::DevTools(DevToolsQueued::Message { .. })
                );
                queued.interrupt && known
            })
            .into_iter()
            .filter_map(|queued| match queued.task {
                MainThreadTask::DevTools(DevToolsQueued::Message { session, message }) => {
                    Some((session, message))
                }
                _ => None,
            })
            .collect()
    }

    /// Puts `back` first, in order, before every task: what waited for a
    /// pause to end.
    pub(crate) fn put_back(&self, back: Vec<DevToolsQueued>) {
        let back = back
            .into_iter()
            .map(|queued| Queued {
                task: MainThreadTask::DevTools(queued),
                interrupt: false,
            })
            .collect();
        self.state.put_back(TaskQueue::DevTools, back);
    }

    /// The main thread has gone: what is posted from now on fails, and no
    /// body is collected for it or its workers.
    pub(crate) fn close(&self) {
        self.state.close();
        self.bodies.close();
        self.relays.close();
    }
}

/// A new renderer's queues: the browser's way to the main thread, Viz's and
/// the browser's way to the compositor thread, and the renderer's ends of
/// both.
pub fn channel() -> (RendererSender, CompositorSender, RendererReceiver) {
    let (to_compositor, compositor) = compositor::channel();
    let scheduler = Arc::new(MainThreadScheduler::default());
    let receiver = RendererReceiver {
        scheduler: scheduler.clone(),
        compositor,
    };
    (
        RendererSender(Way::Local(scheduler)),
        to_compositor,
        receiver,
    )
}

/// The browser's end of a renderer's pipe (a `mojo::Remote` to the
/// renderer's interfaces). For a renderer in the browser's process, each
/// message becomes a task on the main thread's scheduler, posted from the
/// thread that sends it. For one in a process of its own, the message is
/// written to its channel, and that process's IO thread, which reads it,
/// posts it with the sender it has of the first kind.
/// DevTools' go to their own queue, which script paused or busy takes from
/// too (Chromium's DevTools messages go through the IO thread to Blink's
/// `InspectorTaskRunner`).
#[derive(Clone)]
pub struct RendererSender(Way);

#[derive(Clone)]
enum Way {
    Local(Arc<MainThreadScheduler>),
    Channel(ChannelLink),
    /// A channel that refuses each message: the browser's tests of what
    /// it does with one not sent.
    Refusing,
}

impl RendererSender {
    /// For the browser: the way to a renderer in a process of its own,
    /// whose channel `link` is.
    pub fn over(link: ChannelLink) -> Self {
        Self(Way::Channel(link))
    }

    /// A way to a renderer whose channel refuses each message, as it does
    /// one too long to encode: for the browser's tests of what isn't sent
    /// (no channel of a test's would refuse a message it can carry).
    #[doc(hidden)]
    #[must_use]
    pub fn refusing_for_testing() -> Self {
        Self(Way::Refusing)
    }

    /// Opens `lane` from this renderer to `reader`: shared memory this
    /// one writes and that one reads, for what it posts through a port
    /// whose other end is there. False when either is in the browser's
    /// process, where nothing crosses by shared memory.
    pub fn open_lane(&self, lane: u32, reader: &Self) -> bool {
        match (&self.0, &reader.0) {
            (Way::Channel(writer), Way::Channel(reader)) => {
                writer.open_lane(lane, reader);
                true
            }
            _ => false,
        }
    }

    /// Another channel between the browser and this renderer, for what
    /// isn't to wait behind what the first carries: the browser's end, and
    /// the renderer's, to be sent to it. A renderer in the browser's process
    /// has one too, and does with it what one in its own does. `None` when
    /// the system gives none.
    pub fn second_channel(&self) -> Option<(Channel, ChannelEnd<Channel>)> {
        match &self.0 {
            Way::Local(_) => ipc::platform::channel_to_self(),
            Way::Channel(link) => link.channel_to_peer(),
            Way::Refusing => None,
        }
    }

    /// Closes `lane` from this renderer: its reader is gone.
    pub fn close_lane(&self, lane: u32) {
        if let Way::Channel(writer) = &self.0 {
            writer.close_lane(lane);
        }
    }

    /// Fails once the main thread has gone, or the way to it, or if the
    /// channel refuses the message; it is dropped.
    pub fn send(
        &self,
        local_root: Option<LocalFrameToken>,
        msg: RendererMsg,
    ) -> Result<(), SendError> {
        let _span = trace_event::trace_event!("Send", message = %Named(&msg));
        self.deliver(local_root, msg)
    }

    /// [`send`](Self::send), for the renderer's IO thread: a message the
    /// browser sent, which has crossed already (its trace has it sent
    /// once), to the thread it is for.
    pub(crate) fn deliver(
        &self,
        local_root: Option<LocalFrameToken>,
        msg: RendererMsg,
    ) -> Result<(), SendError> {
        match &self.0 {
            // Moved, not serialized: nothing is refused.
            Way::Local(scheduler) => Self::deliver_locally(scheduler, local_root, msg)
                .map_err(|RendererGone| SendError::Gone),
            Way::Channel(link) => send_over(link, to_renderer::MAIN, &Routed { local_root, msg }),
            Way::Refusing => Err(SendError::Refused),
        }
    }

    /// [`deliver`](Self::deliver) within the process: a body to collect
    /// to its collector, the rest [`route`](Self::route_locally)d.
    fn deliver_locally(
        scheduler: &Arc<MainThreadScheduler>,
        local_root: Option<LocalFrameToken>,
        msg: RendererMsg,
    ) -> Result<(), RendererGone> {
        let started = match msg {
            RendererMsg::ResourceResponseHead {
                request_id,
                worker,
                head,
                body_pipe,
                collect: true,
            } => Ok(Self::collect(
                scheduler,
                (worker, request_id),
                Answer::Resource,
                head,
                body_pipe,
            )),
            RendererMsg::SyncResourceResponse {
                request_id,
                redirects,
                violations,
                result: Ok(response),
                body_pipe: Some(body_pipe),
            } => Ok(Self::collect(
                scheduler,
                (None, request_id),
                Answer::Sync(redirects, violations),
                Box::new(response.head),
                body_pipe,
            )),
            RendererMsg::DedicatedWorkerScript {
                request_id,
                worker,
                result: Ok(response),
                body_pipe: Some(body_pipe),
            } => Ok(Self::collect(
                scheduler,
                (Some(WorkerToken::Dedicated(worker)), request_id),
                Answer::DedicatedWorkerScript(worker),
                Box::new(response.head),
                body_pipe,
            )),
            RendererMsg::CreateSharedWorker(mut init) if init.body_pipe.is_some() => {
                // Set again as the start is handed over.
                let script = std::mem::replace(
                    &mut init.result,
                    Err(protocol::network::NetError::new(
                        protocol::network::NetErrorCode::Failed,
                        "the script is being collected",
                    )),
                );
                match (script, init.body_pipe.take()) {
                    (Ok(response), Some(pipe)) => {
                        let load = (
                            Some(WorkerToken::Shared(init.worker)),
                            init.browser_request_id,
                        );
                        Ok(Self::collect(
                            scheduler,
                            load,
                            Answer::SharedWorker(init),
                            Box::new(response.head),
                            pipe,
                        ))
                    }
                    // A failure has no body to collect.
                    (script, pipe) => {
                        init.result = script;
                        init.body_pipe = pipe;
                        Err(RendererMsg::CreateSharedWorker(init))
                    }
                }
            }
            msg => Err(msg),
        };
        let msg = match started {
            Ok(Some(answer)) => answer,
            Ok(None) => return Ok(()),
            Err(msg) => msg,
        };
        let msg = match msg {
            // The renderer ends: no body or message is to be handed over.
            RendererMsg::Shutdown => {
                scheduler.bodies.close();
                scheduler.relays.close();
                RendererMsg::Shutdown
            }
            RendererMsg::AudioChannel { end } => {
                if let Some(audio) = scheduler.audio_output() {
                    audio.connected(end);
                }
                return Ok(());
            }
            RendererMsg::RelayContent { id, pipe } => {
                let released = match pipe {
                    Some(pipe) => Self::relay(scheduler, id, pipe),
                    None => scheduler.relays.failed(id),
                };
                Self::route_released(scheduler, released);
                return Ok(());
            }
            msg => match scheduler.bodies.on_message(msg) {
                Some(msg) => msg,
                None => return Ok(()),
            },
        };
        match scheduler.relays.on_message(local_root, msg) {
            Some(Routed { local_root, msg }) => Self::route_locally(scheduler, local_root, msg),
            None => Ok(()),
        }
    }

    /// Hands content `id`, which comes by `pipe`, to the relay collector.
    fn relay(
        scheduler: &Arc<MainThreadScheduler>,
        id: u64,
        pipe: Consumer,
    ) -> Vec<Routed<RendererMsg>> {
        // Not the scheduler itself: the pipe, which the collector keeps,
        // keeps what it calls.
        let collector = Arc::downgrade(scheduler);
        let on_readable = move || {
            if let Some(scheduler) = collector.upgrade() {
                let released = scheduler.relays.read(id);
                Self::route_released(&scheduler, released);
            }
        };
        scheduler.relays.start(id, pipe, on_readable)
    }

    /// Routes what the relay collector let go, in order.
    fn route_released(scheduler: &MainThreadScheduler, released: Vec<Routed<RendererMsg>>) {
        for Routed { local_root, msg } in released {
            match Self::route_locally(scheduler, local_root, msg) {
                // A thread that has gone takes nothing.
                Ok(()) | Err(RendererGone) => {}
            }
        }
    }

    /// Hands load `load`'s body, for `answer`, to the collector: what to
    /// deliver at once, if anything.
    fn collect(
        scheduler: &Arc<MainThreadScheduler>,
        load: LoadId,
        answer: Answer,
        head: Box<ResponseHead>,
        pipe: Consumer,
    ) -> Option<RendererMsg> {
        // Not the scheduler itself: the pipe, which the collector keeps,
        // keeps what it calls.
        let collector = Arc::downgrade(scheduler);
        let on_readable = move || {
            if let Some(scheduler) = collector.upgrade()
                && let Some(answer) = scheduler.bodies.read(load)
            {
                match Self::route_locally(&scheduler, None, answer) {
                    // A thread that has gone takes nothing.
                    Ok(()) | Err(RendererGone) => {}
                }
            }
        };
        scheduler
            .bodies
            .start(load, answer, head, pipe, on_readable)
    }

    /// [`deliver`](Self::deliver) within the process, the collector past:
    /// to the main thread's queue, a sync call's answer, a worker's thread,
    /// or the port bridge.
    fn route_locally(
        scheduler: &MainThreadScheduler,
        local_root: Option<LocalFrameToken>,
        msg: RendererMsg,
    ) -> Result<(), RendererGone> {
        // The port router's: the bridge's, here and now. A window's
        // message that ships ports: the bridge makes their pipes before
        // the router's next message for one of them can come.
        let bridge = scheduler.port_bridge();
        // Account for variable-sized IndexedDB results on the IO / delivery
        // thread before routing so even events for a just-exited worker return
        // their window credit and never stall other contexts in this renderer.
        if let RendererMsg::IndexedDb { event, .. } = &msg {
            let charge = event.window_charge_bytes();
            if charge > 0 {
                let ack = scheduler
                    .idb_ack
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .record(charge);
                if let (Some(bytes), Some(bridge)) = (ack, bridge) {
                    bridge.send_idb_ack(bytes);
                }
            }
        }
        // A port's message is the bridge's to let go of as soon as it has
        // read it.
        let msg = match (msg, &bridge) {
            (RendererMsg::PortMessage { to, message }, Some(bridge)) => {
                bridge.on_port_message(to, message);
                return Ok(());
            }
            (RendererMsg::SharedWorkerConnect { worker, port }, Some(bridge)) => {
                // Accept the port synchronously on the IO thread so any
                // immediately following `PortMessage` / `PortClosed` from
                // `PortRouting::deliver_and_arrive` finds it in `bridged`.
                let end = bridge.accept(port);
                if let Err(end) = scheduler.try_send_worker_connect(worker, end) {
                    scheduler.post_best_effort(
                        TaskQueue::Browser,
                        MainThreadTask::SharedWorkerConnect { worker, port: end },
                    );
                }
                return Ok(());
            }
            (RendererMsg::BroadcastChannel(event), bridge_opt) => {
                let transport = bridge_opt.and_then(|b| b.blob_transport());
                match event {
                    protocol::broadcast_channel::BroadcastChannelEvent::ReleaseLocalAttachment {
                        local_token,
                    } => {
                        if let Some(transport) = transport {
                            transport.broadcast_attachments().release(local_token);
                        }
                    }
                    protocol::broadcast_channel::BroadcastChannelEvent::Deliver {
                        targets,
                        origin,
                        local_token,
                        message,
                    } => {
                        let payload = if let Some(token) = local_token {
                            transport
                                .as_ref()
                                .and_then(|t| t.broadcast_attachments().get(token))
                        } else {
                            message.map(|wire| {
                                Arc::new(crate::broadcast_channel::from_wire_message(
                                    transport.as_ref(),
                                    wire,
                                ))
                            })
                        };
                        let Some(payload) = payload else {
                            return Ok(());
                        };
                        // Decoded once, for each of its channels here, in
                        // the order they were created: each deserializes
                        // its own.
                        let origin = origin.into_inner();
                        for target in targets.iter() {
                            let delivered = crate::broadcast_channel::DeliveredBroadcast {
                                target_channel_id: target.channel_id,
                                origin: origin.clone(),
                                payload: Arc::clone(&payload),
                            };
                            if let Some(worker) = target.worker {
                                scheduler.send_worker_task(
                                    worker,
                                    crate::worker_thread::WorkerTask::BroadcastChannel(delivered),
                                );
                            } else {
                                scheduler.post_best_effort(
                                    TaskQueue::Browser,
                                    MainThreadTask::BroadcastChannel(delivered),
                                );
                            }
                        }
                    }
                }
                return Ok(());
            }
            (msg, _) => msg,
        };
        if let Some(bridge) = bridge {
            if bridge.on_message(&msg) {
                return Ok(());
            }
            if let RendererMsg::PostMessageEvent { message, .. } = &msg {
                bridge.expect(&message.ports);
            }
        }
        // A worker's: to its thread.
        let worker_target = match &msg {
            RendererMsg::ReceivedRedirect {
                worker: Some(worker),
                ..
            }
            | RendererMsg::ContentSecurityPolicyViolations {
                worker: Some(worker),
                ..
            }
            | RendererMsg::ResourceResponse {
                worker: Some(worker),
                ..
            }
            | RendererMsg::ResourceResponseHead {
                worker: Some(worker),
                ..
            }
            | RendererMsg::ResourceComplete {
                worker: Some(worker),
                ..
            }
            | RendererMsg::IndexedDb {
                worker: Some(worker),
                ..
            }
            | RendererMsg::Blob {
                worker: Some(worker),
                ..
            }
            | RendererMsg::WebSocket {
                worker: Some(worker),
                ..
            }
            | RendererMsg::StorageEstimate {
                worker: Some(worker),
                ..
            } => Some(*worker),
            RendererMsg::DedicatedWorkerScript { worker, .. } => {
                Some(WorkerToken::Dedicated(*worker))
            }
            RendererMsg::RequestFailed {
                worker: Some(worker),
                ..
            } => Some(*worker),
            RendererMsg::DeliverReport {
                target: protocol::reporting::ReportTarget::Worker(worker),
                ..
            } => Some(*worker),
            _ => None,
        };
        if let Some(worker) = worker_target {
            if let Err(undelivered) = scheduler.try_post_to_worker(worker, msg)
                && let RendererMsg::IndexedDb { event, .. } = *undelivered
            {
                let transport = bridge.and_then(|b| b.blob_transport());
                crate::blob::drop_unadopted_idb_event(transport.as_ref(), event);
            }
            return Ok(());
        }
        // That a request of the main thread's failed: a call's, which it
        // waits for as for an answer; else the request's own table's, on
        // the main thread, as a task.
        let msg = match msg {
            RendererMsg::RequestFailed {
                id, worker: None, ..
            } => match scheduler.post_reply(id, msg)? {
                Some(not_a_call) => not_a_call,
                None => return Ok(()),
            },
            msg => msg,
        };
        // An answer the main thread waits for, not a task; a late one is
        // dropped.
        if let RendererMsg::StorageAreaOpened { request_id, .. }
        | RendererMsg::Cookies { request_id, .. }
        | RendererMsg::CookiesEnabled { request_id, .. }
        | RendererMsg::FontFamily { request_id, .. }
        | RendererMsg::FontFallback { request_id, .. }
        | RendererMsg::FontFiles { request_id, .. }
        | RendererMsg::FontUniqueName { request_id, .. }
        | RendererMsg::NewWindowCreated { request_id, .. }
        | RendererMsg::ModalDialogClosed { request_id, .. }
        | RendererMsg::SyncResourceResponse { request_id, .. } = msg
        {
            return scheduler.post_reply(request_id, msg).map(drop);
        }
        let (queued, interrupt) = match msg {
            RendererMsg::DevToolsAttach { session, state } => {
                if let Some(root) = local_root
                    && !scheduler.record_devtools_attach(root, &session)
                {
                    return Ok(());
                }
                (DevToolsQueued::Attach { session, state }, false)
            }
            RendererMsg::DevToolsDetach { session } => {
                scheduler.record_devtools_detach(&session);
                (DevToolsQueued::Detach(session), false)
            }
            RendererMsg::DevToolsMessage {
                session,
                message,
                interrupt,
            } => (DevToolsQueued::Message { session, message }, interrupt),
            // A frame asked for runs while script is paused too.
            msg @ RendererMsg::RequestVisualState { .. } => {
                return scheduler.post(
                    TaskQueue::Rendering,
                    MainThreadTask::Browser {
                        local_root,
                        msg: Box::new(msg),
                    },
                    false,
                );
            }
            RendererMsg::DestroyLocalRoot {
                local_root: root,
                swap,
                retire_epoch,
            } => {
                // Unblock any sync call waiting on this local root and any
                // DevTools pause held by its sessions, without disturbing
                // other local roots sharing this process.
                let sessions = scheduler.destroy_local_root(root);
                for session in sessions {
                    scheduler.post(
                        TaskQueue::DevTools,
                        MainThreadTask::DevTools(DevToolsQueued::Detach(session)),
                        false,
                    )?;
                }
                return scheduler.post(
                    TaskQueue::Browser,
                    MainThreadTask::Browser {
                        local_root: None,
                        msg: Box::new(RendererMsg::DestroyLocalRoot {
                            local_root: root,
                            swap,
                            retire_epoch,
                        }),
                    },
                    false,
                );
            }
            msg => {
                // Script paused is to go on, for the main thread to get
                // to the message.
                let shutdown = matches!(msg, RendererMsg::Shutdown | RendererMsg::Unload);
                scheduler.post(
                    TaskQueue::Browser,
                    MainThreadTask::Browser {
                        local_root,
                        msg: Box::new(msg),
                    },
                    false,
                )?;
                if shutdown {
                    scheduler.shutting_down();
                    scheduler.post(
                        TaskQueue::DevTools,
                        MainThreadTask::DevTools(DevToolsQueued::Quit),
                        false,
                    )?;
                }
                return Ok(());
            }
        };
        scheduler.post(
            TaskQueue::DevTools,
            MainThreadTask::DevTools(queued),
            interrupt,
        )
    }
}

/// The browser answers a renderer's requests by its sender
/// (`protocol::request::Responder`).
impl ReplyWay for RendererSender {
    type Msg = RendererMsg;
    type Route = RequestRoute;

    fn send_reply(&self, route: &RequestRoute, msg: RendererMsg) -> Result<(), SendError> {
        self.send(route.local_root, msg)
    }

    fn request_failed(id: u64, route: &RequestRoute, reason: RequestFailure) -> RendererMsg {
        RendererMsg::RequestFailed {
            id,
            worker: route.worker,
            reason,
        }
    }
}

/// The renderer main thread has gone, and its queue with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererGone;

/// The renderer's ends of its queues: the main thread's scheduler, and the
/// compositor thread's.
pub struct RendererReceiver {
    pub(crate) scheduler: Arc<MainThreadScheduler>,
    pub(crate) compositor: CompositorReceiver,
}

impl RendererReceiver {
    /// The renderer has gone, for tests that stand in for one: what is
    /// sent to it from now on fails, as once its main thread has gone.
    pub fn close_for_testing(&self) {
        self.scheduler.close();
    }

    /// What the browser says of the renderer's sound goes to `audio`, for
    /// tests that stand in for a renderer.
    pub fn set_audio_output_for_testing(&self, audio: crate::AudioOutput) {
        self.scheduler.set_audio_output(audio);
    }

    /// The call numbered `request_id` waits for its answer, as the main
    /// thread's do from before they are sent, for tests that stand in for a
    /// renderer: an answer to a call no thread waits for is dropped.
    pub fn expect_reply_for_testing(&self, request_id: u64) {
        self.scheduler.state.expect_reply(request_id);
    }

    /// The browser's answer to the call numbered `request_id`
    /// ([`expect_reply_for_testing`](Self::expect_reply_for_testing)'s),
    /// waited for as the main thread waits for it, for tests that stand in
    /// for a renderer.
    pub fn reply_for_testing(&self, request_id: u64) -> Option<RendererMsg> {
        self.scheduler
            .state
            .sync_wait(request_id, |extra| extra.shutting_down)
    }

    /// Drains currently queued `RendererMsg`s sent from the browser without
    /// blocking, for tests that stand in for a renderer.
    pub fn drain_browser_messages_for_testing(
        &self,
    ) -> Vec<(Option<LocalFrameToken>, RendererMsg)> {
        let mut out = Vec::new();
        while let Some(task) = self.scheduler.try_next(TaskQueues::ALL) {
            if let MainThreadTask::Browser { local_root, msg } = task {
                out.push((local_root, *msg));
            }
        }
        out
    }

    /// Drains currently queued DevTools tasks sent from the browser without
    /// blocking, for tests that stand in for a renderer.
    pub fn drain_devtools_tasks_for_testing(&self) -> Vec<dom_api::DevToolsQueued> {
        let mut out = Vec::new();
        while let Some(task) = self.scheduler.try_next(TaskQueues::DEVTOOLS) {
            if let MainThreadTask::DevTools(queued) = task {
                out.push(queued);
            }
        }
        out
    }

    /// What the browser sends worker `token` is kept for its thread from
    /// now on ([`drain_worker_messages_for_testing`](Self::drain_worker_messages_for_testing)
    /// takes it), for tests that stand in for a renderer: else it is
    /// dropped, as for a worker that is no more.
    pub fn add_worker_for_testing(&self, token: WorkerToken) {
        self.scheduler.add_worker_route(
            token,
            Arc::new(crate::worker_thread::WorkerScheduler::default()),
        );
    }

    /// Drains what the browser has sent worker `token`
    /// ([`add_worker_for_testing`](Self::add_worker_for_testing)'s) without
    /// blocking, for tests that stand in for a renderer.
    pub fn drain_worker_messages_for_testing(&self, token: WorkerToken) -> Vec<RendererMsg> {
        let Some(tasks) = self.scheduler.lock_routes().get(&token).cloned() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Some(task) = tasks.try_next(|_| true) {
            if let crate::worker_thread::WorkerTask::Browser(msg) = task {
                out.push(*msg);
            }
        }
        out
    }

    /// Takes the browser's answers to calls no thread has waited for,
    /// without blocking, for tests that stand in for a renderer.
    pub fn take_replies_for_testing(&self) -> Vec<RendererMsg> {
        self.scheduler
            .state
            .take_replies()
            .into_iter()
            .map(|(_, reply)| reply)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message whose contents come after it is held where it arrives,
    /// with what comes after it for the same window, and handed on whole
    /// as the last of its pipe is written.
    /// It takes the channel where the browser sends it from, whatever the main
    /// thread does.
    #[test]
    fn the_channel_for_sound_goes_to_the_audio_output_not_the_main_thread() {
        struct Silence(std::sync::mpsc::Sender<media::AudioEvent>);
        impl media::AudioSource for Silence {
            fn render(&self, _: u32, _: u32, _: &mut Vec<f32>) -> media::Rendered {
                media::Rendered::NotYet
            }
            fn event(&self, event: media::AudioEvent) {
                self.0.send(event).unwrap();
            }
        }
        let (sender, _compositor, receiver) = channel();
        // With no output to take it, it is let go of.
        let channel = |end| RendererMsg::AudioChannel { end };
        sender.send(None, channel(None)).unwrap();

        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        crate::render_thread::install_audio_output(&receiver.scheduler, to_browser.into());
        let output = receiver.scheduler.audio_output().unwrap();
        let (hears, heard) = std::sync::mpsc::channel();
        let format = protocol::audio::AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        let stream = output.open(format, Arc::new(Silence(hears))).unwrap();
        assert!(media::AudioSink::play(&stream));
        assert!(from_renderer.try_recv().is_ok());
        sender.send(None, channel(None)).unwrap();
        assert_eq!(heard.try_recv(), Ok(media::AudioEvent::NoRoom));
        assert!(!receiver.scheduler.has_task(TaskQueues::ALL));
    }

    /// Those who send the renderer messages keep its scheduler, so what is the
    /// scheduler's keeps no way to the browser once the renderer has ended.
    #[test]
    fn a_renderer_that_ends_keeps_no_way_to_the_browser() {
        let (_sender, _compositor, receiver) = channel();
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let scheduler = &receiver.scheduler;
        let engine = crate::ScriptEngineFactory {
            engine: |_| unreachable!("no document"),
            wasm_engine: None,
            worker_engine: None,
            message_codec: None,
            set_default_locale: None,
        };
        crate::render_thread::install_port_bridge(scheduler, to_browser.clone().into(), engine);
        crate::render_thread::install_audio_output(scheduler, to_browser.into());
        assert_eq!(
            from_renderer.try_recv().unwrap_err(),
            crossbeam_channel::TryRecvError::Empty
        );
        scheduler.close_ways_to_browser();
        assert_eq!(
            from_renderer.try_recv().unwrap_err(),
            crossbeam_channel::TryRecvError::Disconnected
        );
    }

    #[test]
    fn a_message_whose_contents_come_after_it_is_handed_on_whole_with_what_followed() {
        let (to_main, _to_compositor, receiver) = crate::channel();
        let post = |data| RendererMsg::PostMessageEvent {
            target: LocalFrameToken([1; 16]),
            source: None,
            source_origin: protocol::BoundedUrl::try_new("https://a.test").unwrap(),
            target_origin: None,
            message: protocol::renderer::TransferableMessage {
                message: protocol::renderer::CloneableMessage {
                    data,
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        to_main
            .send(None, post(protocol::RelayBuffer::pending_for_testing(0, 4)))
            .unwrap();
        to_main
            .send(None, post(protocol::RelayBuffer::copy_from_slice(b"next")))
            .unwrap();
        let (mut producer, consumer) = ipc::data_pipe::create(64);
        to_main
            .send(
                None,
                RendererMsg::RelayContent {
                    id: 0,
                    pipe: Some(consumer),
                },
            )
            .unwrap();
        producer
            .try_write(bytes::Bytes::from_static(b"ab"))
            .unwrap();
        assert!(receiver.drain_browser_messages_for_testing().is_empty());
        producer
            .try_write(bytes::Bytes::from_static(b"cd"))
            .unwrap();
        drop(producer);
        let got: Vec<Vec<u8>> = receiver
            .drain_browser_messages_for_testing()
            .into_iter()
            .map(|(_, msg)| match msg {
                RendererMsg::PostMessageEvent { message, .. } => message.message.data.to_vec(),
                msg => panic!("{msg:?}"),
            })
            .collect();
        assert_eq!(got, [b"abcd".to_vec(), b"next".to_vec()]);
    }

    /// A body that comes by its pipe is collected where it arrives: the
    /// main thread is handed it whole, once, whichever of the pipe's end
    /// and the load's comes first.
    #[test]
    fn a_body_that_comes_by_its_pipe_is_handed_over_whole() {
        let (to_main, _to_compositor, receiver) = crate::channel();
        for (request_id, end_first) in [(1, false), (2, true)] {
            let (mut producer, consumer) = ipc::data_pipe::create(64);
            producer
                .try_write(bytes::Bytes::from_static(b"ab"))
                .unwrap();
            to_main
                .send(
                    None,
                    RendererMsg::ResourceResponseHead {
                        request_id,
                        worker: None,
                        head: crate::body_collector::tests::head(&[]),
                        body_pipe: consumer,
                        collect: true,
                    },
                )
                .unwrap();
            let end = || RendererMsg::ResourceComplete {
                request_id,
                worker: None,
                status: protocol::network::CompletionStatus {
                    error: None,
                    encoded_body_length: 4,
                    decoded_body_length: 4,
                    completion_time: ipc::TimeTicks::now(),
                },
            };
            if end_first {
                to_main.send(None, end()).unwrap();
            }
            producer
                .try_write(bytes::Bytes::from_static(b"cd"))
                .unwrap();
            drop(producer);
            if !end_first {
                assert!(receiver.drain_browser_messages_for_testing().is_empty());
                to_main.send(None, end()).unwrap();
            }
            let got = receiver.drain_browser_messages_for_testing();
            assert!(
                matches!(
                    got.as_slice(),
                    [(None, RendererMsg::ResourceResponse { request_id: id, result: Ok(response), .. })]
                        if *id == request_id && &*response.body == b"abcd"
                ),
                "{got:?}"
            );
        }
    }

    /// A sync load's body that comes by its pipe is collected before the
    /// main thread's wait is answered: no answer until the body is whole,
    /// then one, whole, with the violations its head's message carried;
    /// nothing is queued as a task.
    #[test]
    fn a_sync_loads_wait_is_answered_once_its_body_is_whole() {
        let (to_main, _to_compositor, receiver) = crate::channel();
        receiver.expect_reply_for_testing(1);
        let (mut producer, consumer) = ipc::data_pipe::create(64);
        let head = crate::body_collector::tests::head(&[]);
        // What the browser found at its redirects comes with the answer.
        let found = protocol::content_security_policy::WireCspViolation {
            effective_directive: protocol::BoundedString::try_new("connect-src").unwrap(),
            original_policy: protocol::BoundedString::try_new("connect-src 'self'").unwrap(),
            report_only: true,
            blocked_url: protocol::BoundedString::try_new("https://a.example/").unwrap(),
            message: protocol::BoundedString::try_new("Connecting to …").unwrap(),
            allow_report_uri: false,
        };
        to_main
            .send(
                None,
                RendererMsg::SyncResourceResponse {
                    request_id: 1,
                    redirects: Vec::new(),
                    violations: protocol::BoundedVec::try_new(vec![found.clone()]).unwrap(),
                    result: Ok(protocol::network::ResourceResponse {
                        head: *head,
                        encoded_body_length: 0,
                        body: protocol::BigBuffer::default(),
                    }),
                    body_pipe: Some(consumer),
                },
            )
            .unwrap();
        producer
            .try_write(bytes::Bytes::from_static(b"ab"))
            .unwrap();
        drop(producer);
        assert!(receiver.take_replies_for_testing().is_empty());
        to_main
            .send(
                None,
                RendererMsg::ResourceComplete {
                    request_id: 1,
                    worker: None,
                    status: protocol::network::CompletionStatus {
                        error: None,
                        encoded_body_length: 2,
                        decoded_body_length: 2,
                        completion_time: ipc::TimeTicks::now(),
                    },
                },
            )
            .unwrap();
        let replies = receiver.take_replies_for_testing();
        assert!(
            matches!(
                replies.as_slice(),
                [RendererMsg::SyncResourceResponse {
                    request_id: 1,
                    result: Ok(response),
                    violations,
                    body_pipe: None,
                    ..
                }] if &*response.body == b"ab" && violations.as_slice() == [found]
            ),
            "{replies:?}"
        );
        assert!(receiver.drain_browser_messages_for_testing().is_empty());
    }

    /// A dedicated worker's script that comes by its pipe is collected
    /// before the worker's thread is handed it, whole, once; nothing goes
    /// to the main thread.
    #[test]
    fn a_workers_script_is_handed_to_its_thread_once_whole() {
        let (to_main, _to_compositor, receiver) = crate::channel();
        let worker = DedicatedWorkerToken([42; 16]);
        let token = WorkerToken::Dedicated(worker);
        receiver.add_worker_for_testing(token);
        let (mut producer, consumer) = ipc::data_pipe::create(64);
        let head = crate::body_collector::tests::head(&[]);
        to_main
            .send(
                None,
                RendererMsg::DedicatedWorkerScript {
                    request_id: 1,
                    worker,
                    result: Ok(protocol::network::ResourceResponse {
                        head: *head,
                        encoded_body_length: 0,
                        body: protocol::BigBuffer::default(),
                    }),
                    body_pipe: Some(consumer),
                },
            )
            .unwrap();
        producer
            .try_write(bytes::Bytes::from_static(b"ab"))
            .unwrap();
        drop(producer);
        assert!(receiver.drain_worker_messages_for_testing(token).is_empty());
        to_main
            .send(
                None,
                RendererMsg::ResourceComplete {
                    request_id: 1,
                    worker: Some(token),
                    status: protocol::network::CompletionStatus {
                        error: None,
                        encoded_body_length: 2,
                        decoded_body_length: 2,
                        completion_time: ipc::TimeTicks::now(),
                    },
                },
            )
            .unwrap();
        let got = receiver.drain_worker_messages_for_testing(token);
        assert!(
            matches!(
                got.as_slice(),
                [RendererMsg::DedicatedWorkerScript {
                    request_id: 1,
                    result: Ok(response),
                    body_pipe: None,
                    ..
                }] if &*response.body == b"ab"
            ),
            "{got:?}"
        );
        assert!(receiver.drain_browser_messages_for_testing().is_empty());
    }

    /// A shared worker's start whose script comes by its pipe is handed to
    /// the main thread once its script is whole; one that comes whole, or
    /// failed, at once. One ended before is never handed over: only the
    /// end of the worker comes, and the load's end, after, goes nowhere.
    #[test]
    fn a_shared_workers_start_is_handed_over_with_its_script() {
        use crate::body_collector::tests::shared_worker_start;
        use protocol::SharedWorkerToken;

        let end = |request_id, worker| RendererMsg::ResourceComplete {
            request_id,
            worker: Some(WorkerToken::Shared(worker)),
            status: protocol::network::CompletionStatus {
                error: None,
                encoded_body_length: 2,
                decoded_body_length: 2,
                completion_time: ipc::TimeTicks::now(),
            },
        };
        let (to_main, _to_compositor, receiver) = crate::channel();
        let main = || -> Vec<RendererMsg> {
            receiver
                .drain_browser_messages_for_testing()
                .into_iter()
                .map(|(_, msg)| msg)
                .collect()
        };

        let worker = SharedWorkerToken([6; 16]);
        let (mut producer, consumer) = ipc::data_pipe::create(64);
        let start = shared_worker_start(worker, 3, Some(consumer));
        to_main
            .send(None, RendererMsg::CreateSharedWorker(Box::new(start)))
            .unwrap();
        producer
            .try_write(bytes::Bytes::from_static(b"ab"))
            .unwrap();
        drop(producer);
        assert!(main().is_empty());
        to_main.send(None, end(3, worker)).unwrap();
        let got = main();
        let [RendererMsg::CreateSharedWorker(init)] = got.as_slice() else {
            panic!("{got:?}");
        };
        assert_eq!((init.worker, init.browser_request_id), (worker, 3));
        assert!(init.body_pipe.is_none());
        assert_eq!(&*init.result.as_ref().unwrap().body, b"ab");

        let whole = shared_worker_start(SharedWorkerToken([7; 16]), 4, None);
        let (_producer, consumer) = ipc::data_pipe::create(64);
        let mut failed = shared_worker_start(SharedWorkerToken([8; 16]), 5, Some(consumer));
        failed.result = Err(protocol::network::NetError::new(
            protocol::network::NetErrorCode::ConnectionReset,
            "reset",
        ));
        for start in [whole, failed] {
            to_main
                .send(None, RendererMsg::CreateSharedWorker(Box::new(start)))
                .unwrap();
        }
        let got = main();
        let [
            RendererMsg::CreateSharedWorker(whole),
            RendererMsg::CreateSharedWorker(failed),
        ] = got.as_slice()
        else {
            panic!("{got:?}");
        };
        assert!(whole.result.is_ok());
        assert!(failed.result.is_err());

        let ended = SharedWorkerToken([9; 16]);
        let (mut producer, consumer) = ipc::data_pipe::create(64);
        to_main
            .send(
                None,
                RendererMsg::CreateSharedWorker(Box::new(shared_worker_start(
                    ended,
                    6,
                    Some(consumer),
                ))),
            )
            .unwrap();
        to_main
            .send(None, RendererMsg::TerminateSharedWorker { worker: ended })
            .unwrap();
        assert_eq!(
            producer.try_write(bytes::Bytes::from_static(b"ab")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        to_main.send(None, end(6, ended)).unwrap();
        let got = main();
        assert!(
            matches!(
                got.as_slice(),
                [RendererMsg::TerminateSharedWorker { worker }] if *worker == ended
            ),
            "{got:?}"
        );
    }

    /// The renderer ending, as it is told to or as its main thread goes,
    /// lets go of the bodies it collects: their writers stop.
    #[test]
    fn a_renderer_that_ends_collects_no_body() {
        for told in [true, false] {
            let (to_main, _to_compositor, receiver) = crate::channel();
            let (mut producer, consumer) = ipc::data_pipe::create(64);
            to_main
                .send(
                    None,
                    RendererMsg::ResourceResponseHead {
                        request_id: 1,
                        worker: None,
                        head: crate::body_collector::tests::head(&[]),
                        body_pipe: consumer,
                        collect: true,
                    },
                )
                .unwrap();
            if told {
                to_main.send(None, RendererMsg::Shutdown).unwrap();
            } else {
                receiver.close_for_testing();
            }
            assert_eq!(
                producer.try_write(bytes::Bytes::from_static(b"cd")),
                Err(ipc::data_pipe::TryWriteError::Closed),
                "told: {told}"
            );
        }
    }

    fn message(session: &str, message: &str, interrupt: bool) -> RendererMsg {
        RendererMsg::DevToolsMessage {
            session: session.to_owned(),
            message: message.to_owned(),
            interrupt,
        }
    }

    fn queued(session: &str, message: &str) -> DevToolsQueued {
        DevToolsQueued::Message {
            session: session.to_owned(),
            message: message.to_owned(),
        }
    }

    /// What a task is, in short.
    fn kind(task: &MainThreadTask) -> String {
        match task {
            MainThreadTask::Browser { msg, .. } => match msg.as_ref() {
                RendererMsg::RequestVisualState { request_id } => format!("visual {request_id}"),
                RendererMsg::Shutdown => "shutdown".to_owned(),
                _ => "browser".to_owned(),
            },
            MainThreadTask::Compositor {
                task: ToMainThread::BeginMainFrame { .. },
                ..
            } => "frame".to_owned(),
            MainThreadTask::Compositor {
                task: ToMainThread::Input { .. },
                ..
            } => "input".to_owned(),
            MainThreadTask::Compositor {
                task: ToMainThread::RasterFailed { .. },
                ..
            } => "raster failed".to_owned(),
            MainThreadTask::Compositor {
                task: ToMainThread::CursorOverridden(_),
                ..
            } => "cursor overridden".to_owned(),
            MainThreadTask::CanvasEncoded { id, .. } => format!("canvas {id}"),
            MainThreadTask::ImageBitmapReady { id, .. } => format!("image bitmap {id}"),
            MainThreadTask::CryptoReady { id, .. } => format!("crypto {id}"),
            MainThreadTask::BlobPipeReadable { read_id } => format!("blob pipe {read_id}"),
            MainThreadTask::FetchStreamReadable { stream_id } => {
                format!("fetch stream {stream_id}")
            }
            MainThreadTask::WebSocketLocalEvents => "websocket local events".to_owned(),
            MainThreadTask::EventSourceReadable { connection_id } => {
                format!("event source {connection_id}")
            }
            MainThreadTask::EventSourceLocalEvents => "event source local events".to_owned(),
            MainThreadTask::Media { player, .. } => format!("media {player}"),
            MainThreadTask::BroadcastChannel(delivered) => {
                format!("broadcast channel {}", delivered.target_channel_id)
            }
            MainThreadTask::FontDecoded { id, .. } => format!("font decoded {id}"),
            MainThreadTask::FontDisplayTimeout { face_id, .. } => {
                format!("font display timeout {face_id}")
            }
            MainThreadTask::FetchFailed { fetch, .. } => format!("fetch failed {fetch}"),
            MainThreadTask::KeepaliveFinished { fetch, .. } => {
                format!("keepalive finished {fetch}")
            }
            MainThreadTask::Worker { id, .. } => format!("worker {id}"),
            MainThreadTask::SharedWorkerConnect { .. } => "shared worker connect".to_owned(),
            MainThreadTask::PortMessages => "ports".to_owned(),
            MainThreadTask::PortEpochBarrier(_) => "port epoch barrier".to_owned(),
            MainThreadTask::FrameLifecycleBarrier(epoch) => {
                format!("frame lifecycle barrier {epoch}")
            }
            MainThreadTask::PlaceholderFrames => "placeholder frames".to_owned(),
            MainThreadTask::WebGlNews => "webgl news".into(),
            MainThreadTask::CanvasesLost => "canvases lost".into(),
            MainThreadTask::DomTask { number } => format!("dom {number}"),
            MainThreadTask::Internal(task) => format!("internal {task:?}"),
            MainThreadTask::NavigationBody { navigation_id, .. } => {
                format!("navigation body {navigation_id}")
            }
            MainThreadTask::XhrBody { request_id, .. } => {
                format!("xhr body {request_id}")
            }
            MainThreadTask::DevTools(DevToolsQueued::Message { message, .. }) => {
                format!("devtools {message}")
            }
            MainThreadTask::DevTools(queued) => format!("{queued:?}"),
        }
    }

    fn root(n: u8) -> LocalFrameToken {
        LocalFrameToken([n; 16])
    }

    fn frame() -> ToMainThread {
        ToMainThread::BeginMainFrame {
            args: protocol::viz::BeginFrameArgs {
                sequence: 1,
                frame_time: 0.0,
                interval_ms: protocol::viz::DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                seen_at: ipc::TimeTicks::now(),
            },
            scroll: None,
        }
    }

    /// The event loop takes every queue's tasks in the order they were
    /// posted; script paused only DevTools' and the rendering's (a frame,
    /// a frame asked for), the others left in order for after.
    #[test]
    fn tasks_come_in_order_but_for_those_a_pause_leaves() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = &receiver.scheduler;
        sender.send(None, RendererMsg::WasHidden).unwrap();
        scheduler.post_canvas_encoded(1, None);
        sender.send(None, message("a", "1", false)).unwrap();
        scheduler.post_compositor(root(1), frame());
        scheduler.post_compositor(
            root(1),
            ToMainThread::Input {
                event: protocol::input::InputEvent::MouseMove {
                    x: 0.0,
                    y: 0.0,
                    buttons: 0,
                    modifiers: protocol::input::Modifiers::default(),
                },
                attribution: compositor::InputAttribution::Unknown,
                document: None,
                scroll: None,
                dispatch: compositor::InputDispatch::NonBlocking,
            },
        );
        sender
            .send(None, RendererMsg::RequestVisualState { request_id: 7 })
            .unwrap();
        sender.send(None, RendererMsg::SetFocus(true)).unwrap();
        sender.send(None, message("a", "2", false)).unwrap();

        // It fires events, which script hears.
        scheduler.post_media_event(1, crate::render_thread::MediaEvent::NoFile, None);

        let paused: Vec<String> = std::iter::from_fn(|| scheduler.try_next(TaskQueues::PAUSED))
            .map(|task| kind(&task))
            .collect();
        assert_eq!(paused, ["devtools 1", "frame", "visual 7", "devtools 2"]);
        sender.send(None, message("a", "3", false)).unwrap();
        let all: Vec<String> = std::iter::from_fn(|| scheduler.try_next(TaskQueues::ALL))
            .map(|task| kind(&task))
            .collect();
        assert_eq!(
            all,
            [
                "browser",
                "canvas 1",
                "input",
                "browser",
                "media 1",
                "devtools 3"
            ]
        );
        assert!(!scheduler.has_task(TaskQueues::ALL));
    }

    /// A wait for the paused queues says which has the earliest task and
    /// leaves it queued; one with a timeout gives up once it passes.
    #[test]
    fn waits_see_what_comes() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        assert!(
            scheduler
                .next(TaskQueues::ALL, Some(Duration::from_millis(10)))
                .is_none()
        );
        sender.send(None, RendererMsg::WasHidden).unwrap();
        let waiter = std::thread::spawn({
            let scheduler = scheduler.clone();
            move || scheduler.wait_for(TaskQueues::PAUSED)
        });
        scheduler.post_compositor(root(1), frame());
        assert_eq!(waiter.join().unwrap(), TaskQueue::Rendering);
        assert!(matches!(
            scheduler.try_next(TaskQueues::PAUSED),
            Some(MainThreadTask::Compositor {
                task: ToMainThread::BeginMainFrame { .. },
                ..
            })
        ));
        assert!(scheduler.next(TaskQueues::ALL, None).is_some());
    }

    /// What `f` returns on a thread of its own, which it does within 10
    /// seconds: a call that never gives up fails the test, not hangs it.
    fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, returned) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = done.send(f());
        });
        returned
            .recv_timeout(Duration::from_secs(10))
            .expect("the call returns")
    }

    fn opened(request_id: u64, area: u64) -> RendererMsg {
        RendererMsg::StorageAreaOpened {
            request_id,
            area: Some(protocol::renderer::OpenedStorageArea { area, items: None }),
        }
    }

    /// A call that waits takes its own answer alone: tasks posted before
    /// and after it stay queued, in order, and an answer to a call no one
    /// waits for (one never asked, or one given up) is dropped, not kept.
    #[test]
    fn a_call_that_waits_takes_its_answer_alone() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        sender.send(None, RendererMsg::WasHidden).unwrap();
        // An answer to a call not asked yet: no one's.
        sender.send(None, opened(2, 2)).unwrap();
        let reply = within({
            let scheduler = scheduler.clone();
            let sender = sender.clone();
            move || {
                scheduler.sync_call(|id| {
                    assert_eq!(id, 1);
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(50));
                        sender.send(None, RendererMsg::WasShown).unwrap();
                        sender.send(None, opened(id, 1)).unwrap();
                    });
                    Ok(())
                })
            }
        });
        assert!(matches!(
            reply,
            Ok(RendererMsg::StorageAreaOpened {
                area: Some(protocol::renderer::OpenedStorageArea { area: 1, .. }),
                ..
            })
        ));
        let all: Vec<String> = std::iter::from_fn(|| scheduler.try_next(TaskQueues::ALL))
            .map(|task| kind(&task))
            .collect();
        assert_eq!(all, ["browser", "browser"]);
        assert!(receiver.take_replies_for_testing().is_empty());
    }

    /// An answer that comes as the call is sent, before it waits, is kept
    /// for it: the call waits for it from before it is sent.
    #[test]
    fn a_call_takes_an_answer_that_comes_as_it_is_sent() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        let reply = within(move || {
            scheduler.sync_call(|id| {
                sender.send(None, opened(id, 4)).unwrap();
                Ok(())
            })
        });
        assert!(matches!(
            reply,
            Ok(RendererMsg::StorageAreaOpened {
                area: Some(protocol::renderer::OpenedStorageArea { area: 4, .. }),
                ..
            })
        ));
    }

    /// A call whose message wasn't sent fails at once, and why: it waits
    /// for nothing, and an answer to it is no one's.
    #[test]
    fn a_call_not_sent_fails_at_once() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        for (error, failure) in [
            (SendError::Refused, RequestFailure::NotSent),
            (SendError::Gone, RequestFailure::Gone),
        ] {
            let mut asked = 0;
            let reply = within({
                let scheduler = scheduler.clone();
                move || {
                    let reply = scheduler.sync_call(|id| {
                        asked = id;
                        Err(error)
                    });
                    (reply, asked)
                }
            });
            assert_eq!(reply.0.err(), Some(failure));
            sender.send(None, opened(reply.1, 1)).unwrap();
            assert!(receiver.take_replies_for_testing().is_empty());
        }
    }

    /// The browser saying a call failed, in its answer's place, ends the
    /// call with why.
    #[test]
    fn a_call_the_browser_says_failed_fails() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        for reason in [RequestFailure::Dropped, RequestFailure::ReplyRefused] {
            let reply = within({
                let scheduler = scheduler.clone();
                let sender = sender.clone();
                move || {
                    scheduler.sync_call(|id| {
                        std::thread::spawn(move || {
                            sender
                                .send(
                                    None,
                                    RendererMsg::RequestFailed {
                                        id,
                                        worker: None,
                                        reason,
                                    },
                                )
                                .unwrap();
                        });
                        Ok(())
                    })
                }
            });
            assert_eq!(reply.err(), Some(reason));
        }
        assert!(scheduler.try_next(TaskQueues::ALL).is_none());
    }

    /// A worker's request that failed is told to the worker's thread, not
    /// to the main thread's calls.
    #[test]
    fn a_workers_failed_request_goes_to_its_thread() {
        let (sender, _compositor, receiver) = channel();
        let worker = WorkerToken::Dedicated(DedicatedWorkerToken([42; 16]));
        let tasks = Arc::new(crate::worker_thread::WorkerScheduler::default());
        receiver
            .scheduler
            .add_worker_route(worker, Arc::clone(&tasks));
        receiver.expect_reply_for_testing(1);
        sender
            .send(
                None,
                RendererMsg::RequestFailed {
                    id: 1,
                    worker: Some(worker),
                    reason: RequestFailure::Dropped,
                },
            )
            .unwrap();
        assert!(receiver.take_replies_for_testing().is_empty());
        assert!(matches!(
            tasks.try_next(|_| true),
            Some(crate::worker_thread::WorkerTask::Browser(msg))
                if matches!(*msg, RendererMsg::RequestFailed { id: 1, worker: Some(w), .. } if w == worker)
        ));
    }

    /// That a request of the main thread's failed goes to the call that
    /// waits for it, if one does; else to the main thread's tasks, of its
    /// local root, for the request's own table there.
    #[test]
    fn a_failed_request_no_call_waits_for_is_a_main_thread_task() {
        let (sender, _compositor, receiver) = channel();
        let root = LocalFrameToken([5; 16]);
        receiver.expect_reply_for_testing(1);
        for id in [1, 2] {
            sender
                .send(
                    Some(root),
                    RendererMsg::RequestFailed {
                        id,
                        worker: None,
                        reason: RequestFailure::Dropped,
                    },
                )
                .unwrap();
        }
        assert!(matches!(
            receiver.take_replies_for_testing().as_slice(),
            [RendererMsg::RequestFailed { id: 1, .. }]
        ));
        assert!(matches!(
            receiver.drain_browser_messages_for_testing().as_slice(),
            [(Some(got), RendererMsg::RequestFailed { id: 2, .. })] if *got == root
        ));
    }

    /// A call waiting gives up once the browser says to shut down, or the
    /// main thread has gone; an answer after that is no one's.
    #[test]
    fn a_call_gives_up_as_the_renderer_ends() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        let reply = within({
            let scheduler = scheduler.clone();
            move || {
                scheduler.sync_call(|_| {
                    std::thread::spawn(move || sender.send(None, RendererMsg::Shutdown).unwrap());
                    Ok(())
                })
            }
        });
        assert_eq!(reply.err(), Some(RequestFailure::Gone));
        assert!(matches!(
            scheduler.try_next(TaskQueues::ALL),
            Some(MainThreadTask::Browser { msg, .. }) if matches!(msg.as_ref(), RendererMsg::Shutdown)
        ));

        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        assert_eq!(
            within(move || scheduler.sync_call(|_| {
                scheduler.close();
                Ok(())
            }))
            .err(),
            Some(RequestFailure::Gone)
        );
        assert!(sender.send(None, opened(1, 1)).is_err());
    }

    /// A message to interrupt script calls the engine's interrupter, and is
    /// taken out alone, in order, but for one after an attach or detach
    /// (its session not known yet); what the pause leaves goes back first,
    /// before every task.
    #[test]
    fn what_interrupts_script_is_taken_out_alone() {
        let (sender, _compositor, receiver) = channel();
        let (interrupted, interrupts) = crossbeam_channel::unbounded();
        receiver.scheduler.set_interrupter(Box::new(move || {
            let _ = interrupted.send(());
        }));
        sender.send(None, RendererMsg::WasHidden).unwrap();
        for msg in [
            message("a", "1", false),
            message("a", "2", true),
            message("b", "3", true),
            RendererMsg::DevToolsAttach {
                session: "c".to_owned(),
                state: None,
            },
            message("c", "4", true),
        ] {
            sender.send(None, msg).unwrap();
        }
        assert_eq!(interrupts.try_iter().count(), 3);
        let scheduler = &receiver.scheduler;
        assert_eq!(
            scheduler.take_interrupting(),
            [
                ("a".to_owned(), "2".to_owned()),
                ("b".to_owned(), "3".to_owned())
            ]
        );
        scheduler.put_back(vec![queued("x", "0"), queued("y", "0")]);
        let left: Vec<String> = std::iter::from_fn(|| scheduler.try_next(TaskQueues::ALL))
            .map(|task| kind(&task))
            .collect();
        assert_eq!(
            left,
            [
                "devtools 0",
                "devtools 0",
                "browser",
                "devtools 1",
                "Attach { session: \"c\", state: None }",
                "devtools 4"
            ]
        );
    }

    /// The renderer told to end lets script paused go on: DevTools' queue
    /// has it too, which a pause waiting on it wakes to; once the main
    /// thread has gone, sending fails.
    #[test]
    fn a_shutdown_ends_a_pause() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        // Answered on a channel, not joined: a pause the shutdown doesn't
        // wake fails the test rather than hanging it.
        let (woke, woken) = std::sync::mpsc::channel();
        std::thread::spawn(move || woke.send(scheduler.wait_for(TaskQueues::PAUSED)));
        sender.send(None, RendererMsg::Shutdown).unwrap();
        assert_eq!(
            woken.recv_timeout(Duration::from_secs(10)),
            Ok(TaskQueue::DevTools),
            "the pause wasn't woken"
        );
        assert!(matches!(
            receiver.scheduler.try_next(TaskQueues::ALL),
            Some(MainThreadTask::Browser { msg, .. }) if matches!(msg.as_ref(), RendererMsg::Shutdown)
        ));
        receiver.scheduler.close();
        assert_eq!(
            sender.send(None, RendererMsg::WasHidden),
            Err(SendError::Gone)
        );
    }

    /// `DestroyLocalRoot` detaches only that root's DevTools sessions and
    /// aborts only sync calls for that root, without posting `Quit` or
    /// disrupting another local root sharing the same renderer process.
    #[test]
    fn destroy_local_root_scopes_detach_and_sync_abort() {
        let (sender, _compositor, receiver) = channel();
        let scheduler = receiver.scheduler.clone();
        let root_a = root(1);
        let root_b = root(2);

        sender
            .send(
                Some(root_a),
                RendererMsg::DevToolsAttach {
                    session: "s-a".to_owned(),
                    state: None,
                },
            )
            .unwrap();
        sender
            .send(
                Some(root_b),
                RendererMsg::DevToolsAttach {
                    session: "s-b".to_owned(),
                    state: None,
                },
            )
            .unwrap();
        assert_eq!(scheduler.devtools_session_root("s-a"), Some(root_a));
        assert_eq!(scheduler.devtools_session_root("s-b"), Some(root_b));
        // Drain the two Attach tasks before triggering DestroyLocalRoot.
        let _ = scheduler.try_next(TaskQueues::DEVTOOLS);
        let _ = scheduler.try_next(TaskQueues::DEVTOOLS);

        // A sync call for root_a aborts when DestroyLocalRoot(root_a) arrives.
        let (destroyed, destroy_sent) = crossbeam_channel::bounded(1);
        let reply_a = within({
            let scheduler = scheduler.clone();
            let sender = sender.clone();
            move || {
                scheduler.sync_call_of(Some(root_a), |_| {
                    std::thread::spawn(move || {
                        sender
                            .send(
                                None,
                                RendererMsg::DestroyLocalRoot {
                                    local_root: root_a,
                                    swap: None,
                                    retire_epoch: 0,
                                },
                            )
                            .unwrap();
                        destroyed.send(()).unwrap();
                    });
                    Ok(())
                })
            }
        });
        assert_eq!(reply_a.err(), Some(RequestFailure::Gone));
        // The call gives up as soon as the root is marked destroyed, which
        // `send` does before it posts the synthetic Detach: what it posted
        // is all there once it has returned.
        destroy_sent
            .recv_timeout(Duration::from_secs(10))
            .expect("DestroyLocalRoot is sent");

        // Only s-a got a synthetic Detach (never Quit, never s-b).
        let paused: Vec<String> = std::iter::from_fn(|| scheduler.try_next(TaskQueues::PAUSED))
            .map(|task| kind(&task))
            .collect();
        assert_eq!(paused, [r#"Detach("s-a")"#]);

        // Late attach targeting the already-destroying root_a is dropped.
        sender
            .send(
                Some(root_a),
                RendererMsg::DevToolsAttach {
                    session: "s-late".to_owned(),
                    state: None,
                },
            )
            .unwrap();
        assert!(scheduler.try_next(TaskQueues::DEVTOOLS).is_none());

        // A sync call for root_b still waits for and receives its own reply.
        let reply_b = within({
            let scheduler = scheduler.clone();
            let sender = sender.clone();
            move || {
                scheduler.sync_call_of(Some(root_b), |id| {
                    std::thread::spawn(move || {
                        sender.send(None, opened(id, 99)).unwrap();
                    });
                    Ok(())
                })
            }
        });
        assert!(matches!(
            reply_b,
            Ok(RendererMsg::StorageAreaOpened {
                area: Some(protocol::renderer::OpenedStorageArea { area: 99, .. }),
                ..
            })
        ));

        // Explicit Detach keeps root mapping until forget_devtools_session.
        sender
            .send(
                Some(root_b),
                RendererMsg::DevToolsDetach {
                    session: "s-b".to_owned(),
                },
            )
            .unwrap();
        assert_eq!(scheduler.devtools_session_root("s-b"), Some(root_b));
        scheduler.forget_devtools_session("s-b");
        assert_eq!(scheduler.devtools_session_root("s-b"), None);
    }

    /// A renderer's own task asked for again and again is posted once for
    /// the earliest time: not again for the same time, a later one or one
    /// a little sooner (the clocks' converting), again for one sooner than
    /// that, and anew once it is taken. Tasks for distinct local roots do not
    /// deduplicate against each other.
    #[test]
    fn a_task_asked_for_again_is_posted_once() {
        let (_sender, _compositor, receiver) = channel();
        let scheduler = &receiver.scheduler;
        let now = Instant::now();
        let soon = now.checked_sub(Duration::from_millis(5)).unwrap_or(now);
        let r1 = root(1);
        let r2 = root(2);
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r1), soon);
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r1), soon);
        let later = soon.checked_add(Duration::from_millis(5)).unwrap();
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r1), later);
        let near = soon.checked_sub(Duration::from_micros(500)).unwrap_or(soon);
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r1), near);
        // Another local root's task isn't deduplicated against r1's.
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r2), soon);
        // Another task isn't the same.
        scheduler.post_internal_once_at(InternalTask::Guests, soon);
        let sooner = soon.checked_sub(Duration::from_millis(2)).unwrap_or(soon);
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r1), sooner);
        let taken: Vec<String> = std::iter::from_fn(|| scheduler.try_next(TaskQueues::ALL))
            .map(|task| kind(&task))
            .collect();
        let expected_r1 = format!("internal {:?}", InternalTask::NetworkIdle(r1));
        let expected_r2 = format!("internal {:?}", InternalTask::NetworkIdle(r2));
        assert_eq!(
            taken,
            [
                expected_r1.clone(),
                expected_r2,
                "internal Guests".to_owned(),
                expected_r1.clone()
            ]
        );
        // Taken: asked for again, it is posted again.
        scheduler.post_internal_once_at(InternalTask::NetworkIdle(r1), sooner);
        assert_eq!(
            scheduler.try_next(TaskQueues::ALL).map(|task| kind(&task)),
            Some(expected_r1)
        );
    }

    fn taken(scheduler: &MainThreadScheduler, queues: TaskQueues) -> Vec<String> {
        std::iter::from_fn(|| scheduler.try_next(queues))
            .map(|task| kind(&task))
            .collect()
    }

    /// The engine's platform tasks of the lower priority wait for every
    /// other task due, those posted after them too (a DOM task, a timer
    /// that has come due, the platform tasks of the thread's turn), and
    /// script paused takes none of them. One task waits for those ready of
    /// each priority, whatever waits for the other, until the thread takes
    /// it; a delayed one is of its priority once due.
    #[test]
    fn lower_priority_platform_tasks_wait_for_the_other_tasks() {
        const LOW: &str = "internal PlatformTasks(Low)";
        const NORMAL: &str = "internal PlatformTasks(Normal)";
        let (_sender, _compositor, receiver) = channel();
        let scheduler = &receiver.scheduler;
        let platform = scheduler.platform_task_waker();
        let dom = scheduler.dom_task_waker();
        let due = Instant::now();

        platform(PlatformTaskPriority::Low, None);
        platform(PlatformTaskPriority::Low, None);
        dom(1, None);
        platform(PlatformTaskPriority::Normal, None);
        platform(PlatformTaskPriority::Normal, None);
        dom(2, Some(due));
        assert!(scheduler.try_next(TaskQueues::PAUSED).is_none());
        assert_eq!(
            taken(scheduler, TaskQueues::ALL),
            ["dom 1", NORMAL, "dom 2", LOW]
        );

        // Neither said taken: no other is posted. Then each for itself.
        platform(PlatformTaskPriority::Low, None);
        platform(PlatformTaskPriority::Normal, None);
        assert!(taken(scheduler, TaskQueues::ALL).is_empty());
        scheduler.platform_tasks_taken(PlatformTaskPriority::Low);
        platform(PlatformTaskPriority::Low, None);
        platform(PlatformTaskPriority::Normal, None);
        assert_eq!(taken(scheduler, TaskQueues::ALL), [LOW]);
        scheduler.platform_tasks_taken(PlatformTaskPriority::Normal);
        platform(PlatformTaskPriority::Low, None);
        platform(PlatformTaskPriority::Normal, None);
        assert_eq!(taken(scheduler, TaskQueues::ALL), [NORMAL]);

        // Delayed ones, due by now: each a task of its own, in the queue of
        // its priority.
        platform(PlatformTaskPriority::Low, Some(due));
        platform(PlatformTaskPriority::Low, Some(due));
        platform(PlatformTaskPriority::Normal, Some(due));
        dom(3, None);
        assert_eq!(
            taken(scheduler, TaskQueues::ALL),
            [NORMAL, "dom 3", LOW, LOW]
        );
    }

    #[test]
    fn idb_ack_batcher_flushes_at_thresholds_and_routes_through_scheduler() {
        let mut batcher = IdbAckBatcher::new(1_024, 3);
        assert_eq!(batcher.record(0), None);
        assert_eq!(batcher.record(400), None);
        assert_eq!(batcher.record(400), None);
        // 3rd small message hits the count threshold (3) before reaching 1,024 bytes.
        assert_eq!(batcher.record(100), Some(900));
        assert_eq!(batcher.record(100), None);
        // Crossing the byte threshold flushes accumulated bytes immediately.
        assert_eq!(batcher.record(924), Some(1_024));

        // End-to-end delivery through `MainThreadScheduler::route_locally` sends
        // `IdbHostRequest::AckResults` even when the target worker has already exited.
        let (sender, _compositor, receiver) = channel();
        let (to_browser_tx, to_browser_rx) = crossbeam_channel::unbounded();
        let bridge = crate::port_bridge::PortBridge::new(
            to_browser_tx.into(),
            receiver.scheduler.request_ids(),
        );
        receiver.scheduler.set_port_bridge(bridge);

        let large = protocol::indexed_db::BoundedIdbOpResult::try_encode(
            &protocol::indexed_db::IdbWireOpResult::OptionalValue(Some(
                protocol::indexed_db::IdbWireValue {
                    value: protocol::BigBuffer::from(vec![
                        b'x';
                        protocol::indexed_db::IDB_ACK_BATCH_BYTES
                    ]),
                    blobs: Vec::new(),
                },
            )),
        )
        .unwrap();
        let expected_bytes = u32::try_from(large.wire_len()).unwrap();
        sender
            .send(
                None,
                RendererMsg::IndexedDb {
                    worker: Some(WorkerToken::Dedicated(DedicatedWorkerToken([7_u8; 16]))),
                    scope_id: 0,
                    event: protocol::indexed_db::IdbClientEvent::OpResult {
                        transaction_id: 1,
                        request_id: 2,
                        result: Ok(large),
                    },
                },
            )
            .unwrap();
        let routed = to_browser_rx
            .try_recv()
            .expect("AckResults sent directly on delivery");
        assert!(matches!(
            routed.msg,
            protocol::renderer::RendererHostMsg::IndexedDb(
                protocol::indexed_db::IdbHostRequest::AckResults { bytes }
            ) if bytes == expected_bytes
        ));
    }
}
