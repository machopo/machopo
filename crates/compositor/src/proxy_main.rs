//! `cc::ProxyMain`: the main thread's side of a threaded `LayerTreeHost`,
//! and the shared compositor thread's queue and loop for all local roots in a
//! renderer process.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use base::memory::{self, Part};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use gfx::PointF;
use protocol::LocalFrameToken;
use protocol::control_channel::{BrowserSender, ChannelLink, SendError, send_over, to_renderer};
use protocol::gpu_raster::GpuRasterClientMsg;
use protocol::message_name::Named;
use protocol::renderer::{CompositorMsg, Routed};
use protocol::viz::{CompositorFrameSinkClientMsg, FrameSinkId, VideoFramesShown};

use crate::begin_frame_observers::{BeginFrameRegistrar, ObserverOp};
use crate::gpu_raster::GpuRaster;
use crate::gpu_raster::canvases::GpuCanvases;
use crate::layer_tree_host_impl::{CommitState, TileMemory};
use crate::proxy_impl::{DecodeKind, NotifyDecodeDone, ProxyImpl, ToMainThread};
use crate::{
    GpuRasterLink, LayerTreeFrameSink, LayerTreeHost, LayerTreeSettings, RasterPool, SharedImages,
    SwapPromise,
};

/// One task for the compositor thread. Everything it does arrives here, in
/// the order it was posted, whichever thread posted it.
pub(crate) enum CompositorTask {
    /// From Viz or the browser.
    External(Routed<CompositorMsg>),
    /// From Viz in a GPU process, by the renderer's channel there: for the
    /// local root whose frames go to the sink.
    FromViz(FrameSinkId, CompositorFrameSinkClientMsg),
    /// From Viz in a GPU process: whether it draws the process's tiles.
    GpuRaster(GpuRasterClientMsg),
    /// `ProxyImpl::InitializeImplOnImpl`: a local root's impl side, made on
    /// the main thread with its frame sink and handed over.
    Initialize(LocalFrameToken, Box<ProxyImpl>),
    /// A local root's main frame commit.
    Commit(LocalFrameToken, Box<CommitState>),
    /// A local root's main frame with nothing to commit.
    BeginMainFrameAborted(LocalFrameToken),
    /// Whether a local root's main thread wants main frames.
    SetNeedsBeginMainFrame(LocalFrameToken, bool),
    /// Whether a local root is shown.
    SetVisible(LocalFrameToken, bool),
    /// A local root's main thread has a document (its own, or an
    /// in-process child frame's) that frames before the commit numbered
    /// so (the next) don't show.
    DocumentCommitted(LocalFrameToken, u64),
    /// Register, update, acknowledge, or remove an in-process `BeginFrame`
    /// observer bound to a local root.
    Observer(LocalFrameToken, ObserverOp),
    /// An off-compositor image decode batch finished on `ImageDecodePool`, or a canvas's
    /// picture was sent, that a commit waits for.
    ImageDecodeFinished {
        local_root: LocalFrameToken,
        kind: DecodeKind,
        generation: u64,
    },
    /// One local root's main side has gone (`ProxyMain::Stop`). Removes
    /// only that `ProxyImpl`; the compositor thread stays alive for other
    /// local roots until [`CompositorTask::Exit`].
    Shutdown(LocalFrameToken),
    /// FIFO fence executed after all preceding compositor tasks (such as
    /// [`CompositorTask::Shutdown`]) have run and dropped their `ProxyImpl`s.
    Barrier(Box<dyn FnOnce() + Send>),
    /// The renderer process is shutting down: exit the compositor thread.
    Exit,
}

/// A new compositor thread's queue: the sender for Viz and the browser, and
/// the compositor thread's end.
pub fn channel() -> (CompositorSender, CompositorReceiver) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let videos = Arc::new(VideoRoutes::default());
    (
        CompositorSender(Way::Local(tx.clone(), videos.clone())),
        CompositorReceiver {
            rx,
            tx,
            videos,
            gpu_raster: None,
            on_panic: None,
            canvases: None,
        },
    )
}

/// Which local root's videos what Viz says they show is for. It doesn't go
/// by the compositor thread's queue, as Viz's other messages do: a player
/// hears of its video whatever that thread is at. The senders look it up,
/// from their threads, and the main thread's side of each local root is in
/// it for as long as it is there: so it is shared, and locked for no longer
/// than a look.
#[derive(Default)]
struct VideoRoutes(Mutex<HashMap<LocalFrameToken, VideoRoute>>);

struct VideoRoute {
    /// Where the local root's frames go, if Viz names that.
    sink: Option<FrameSinkId>,
    images: Arc<SharedImages>,
}

impl VideoRoutes {
    fn lock(&self) -> MutexGuard<'_, HashMap<LocalFrameToken, VideoRoute>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn of_root(&self, local_root: Option<LocalFrameToken>) -> Option<Arc<SharedImages>> {
        Some(self.lock().get(&local_root?)?.images.clone())
    }

    fn of_sink(&self, sink: FrameSinkId) -> Option<Arc<SharedImages>> {
        let routes = self.lock();
        let route = routes.values().find(|route| route.sink == Some(sink))?;
        Some(route.images.clone())
    }
}

/// Viz's `shown` to the players of `images`, on the thread that has it.
fn tell_players(images: Option<Arc<SharedImages>>, shown: &VideoFramesShown) {
    let _span = trace_event::trace_event!("Receive", message = "VideoFramesShown");
    match images {
        Some(images) => images.video_frames_shown(shown),
        // Gone since it drew them.
        None => tracing::debug!("Viz's word of the videos of no local root"),
    }
}

/// How Viz and the browser reach a renderer's compositor thread (the
/// `mojo::Remote`s bound there). For a renderer in the browser's process,
/// each message becomes a task on its queue, posted from the thread that
/// sends it. For one in a process of its own, the message is written to
/// its channel, and that process's IO thread posts it.
#[derive(Clone)]
pub struct CompositorSender(Way);

#[derive(Clone)]
enum Way {
    Local(Sender<CompositorTask>, Arc<VideoRoutes>),
    Channel(ChannelLink),
}

impl CompositorSender {
    /// For the browser: the way to the compositor of a renderer in a
    /// process of its own, whose channel `link` is.
    pub fn over(link: ChannelLink) -> Self {
        Self(Way::Channel(link))
    }

    /// Fails once the compositor thread has gone, or the way to it, or if
    /// the channel refuses the message; it is dropped.
    pub fn send(
        &self,
        local_root: Option<LocalFrameToken>,
        msg: CompositorMsg,
    ) -> Result<(), SendError> {
        let _span = trace_event::trace_event!("Send", message = %Named(&msg));
        self.deliver(local_root, msg)
    }

    /// [`send`](Self::send), for the renderer's IO thread: a message the
    /// browser or Viz sent, which has crossed already (its trace has it
    /// sent once), to the compositor thread; what its videos show, to their
    /// players.
    pub fn deliver(
        &self,
        local_root: Option<LocalFrameToken>,
        msg: CompositorMsg,
    ) -> Result<(), SendError> {
        match (&self.0, msg) {
            (Way::Local(_, videos), CompositorMsg::VideoFramesShown(shown)) => {
                tell_players(videos.of_root(local_root), &shown);
                Ok(())
            }
            (Way::Local(queue, _), msg) => queue
                .send(CompositorTask::External(Routed { local_root, msg }))
                .map_err(|_| SendError::Gone),
            (Way::Channel(link), msg) => {
                send_over(link, to_renderer::COMPOSITOR, &Routed { local_root, msg })
            }
        }
    }

    /// For the renderer's IO thread: what Viz in a GPU process told the
    /// client of `sink`, to the compositor thread, which finds the local
    /// root whose frames go there; what its videos show, to their players.
    /// Only within the renderer's process: the browser names a local root
    /// ([`deliver`](Self::deliver)).
    pub fn deliver_to_sink(
        &self,
        sink: FrameSinkId,
        msg: CompositorFrameSinkClientMsg,
    ) -> Result<(), SendError> {
        match (&self.0, msg) {
            (Way::Local(_, videos), CompositorFrameSinkClientMsg::VideoFramesShown(shown)) => {
                tell_players(videos.of_sink(sink), &shown);
                Ok(())
            }
            (Way::Local(queue, _), msg) => queue
                .send(CompositorTask::FromViz(sink, msg))
                .map_err(|_| SendError::Gone),
            (Way::Channel(_), _) => Err(SendError::Refused),
        }
    }

    /// For the renderer's IO thread: whether Viz in a GPU process draws the
    /// process's tiles ([`CompositorReceiver::draw_tiles_by`]), to the
    /// compositor thread. What it said last holds till the process's context is
    /// lost with the GPU process (`CompositorMsg::ContextLost` for no local
    /// root).
    pub fn deliver_gpu_raster(&self, msg: GpuRasterClientMsg) -> Result<(), SendError> {
        match &self.0 {
            Way::Local(queue, _) => queue
                .send(CompositorTask::GpuRaster(msg))
                .map_err(|_| SendError::Gone),
            Way::Channel(_) => Err(SendError::Refused),
        }
    }
}

/// The compositor thread's end of its queue, handed to the renderer main
/// thread to split ([`CompositorReceiver::split`]) or spawn
/// ([`CompositorHandle::spawn`]).
pub struct CompositorReceiver {
    rx: Receiver<CompositorTask>,
    /// For the main side's `CompositorHandle` and `ProxyMain`s.
    tx: Sender<CompositorTask>,
    /// For the `ProxyMain`s too.
    videos: Arc<VideoRoutes>,
    gpu_raster: Option<GpuRasterLink>,
    on_panic: Option<PanicHook>,
    canvases: Option<Arc<GpuCanvases>>,
}

impl CompositorReceiver {
    /// Has the compositor thread call `on_panic`, if it panics, before any of
    /// what it has is dropped. Without the thread nothing is shown any more and
    /// no input comes, but the main thread would go on.
    #[must_use]
    pub fn on_panic(self, on_panic: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            on_panic: Some(Box::new(on_panic)),
            ..self
        }
    }

    /// Has the GPU process that `link` goes to draw the tiles of the process's
    /// local roots, whenever it says that it does.
    #[must_use]
    pub fn draw_tiles_by(self, link: GpuRasterLink) -> Self {
        Self {
            gpu_raster: Some(link),
            ..self
        }
    }

    /// Tells `canvases`, which are drawn by the same GPU process, whenever it says
    /// whether it draws, or has lost what it had drawn.
    #[must_use]
    pub fn draw_canvases_by(self, canvases: Arc<GpuCanvases>) -> Self {
        Self {
            canvases: Some(canvases),
            ..self
        }
    }

    /// Splits the receiver into the main-thread [`CompositorHandle`] (with
    /// the process-wide lazy [`RasterPool`] and [`crate::ImageDecodePool`])
    /// and the [`CompositorRunner`] that runs on the compositor thread.
    pub fn split(
        self,
        num_raster_threads: usize,
        num_image_decode_threads: usize,
    ) -> (CompositorHandle, CompositorRunner) {
        let CompositorReceiver {
            rx,
            tx,
            videos,
            gpu_raster,
            on_panic,
            canvases,
        } = self;
        (
            CompositorHandle {
                tx,
                videos,
                raster_pool: Arc::new(RasterPool::new(num_raster_threads)),
                image_decode_pool: Arc::new(crate::ImageDecodePool::new(num_image_decode_threads)),
                next_observer_id: Arc::new(base::AtomicSequenceNumber::<u64>::starting_at(1)),
                thread: None,
            },
            CompositorRunner {
                rx,
                gpu: GpuRaster::new(gpu_raster, canvases),
                on_panic,
            },
        )
    }
}

/// The main thread's handle to the renderer process's single compositor
/// thread and its shared [`RasterPool`] and [`crate::ImageDecodePool`]. Every
/// local root's [`LayerTreeHost<ProxyMain>`] registers against this handle;
/// dropping all hosts first posts [`CompositorTask::Shutdown`] for each local
/// root, and dropping this handle (or calling [`CompositorHandle::shutdown`])
/// posts [`CompositorTask::Exit`] and joins the compositor thread.
pub struct CompositorHandle {
    tx: Sender<CompositorTask>,
    videos: Arc<VideoRoutes>,
    raster_pool: Arc<RasterPool>,
    image_decode_pool: Arc<crate::ImageDecodePool>,
    /// Per-compositor observer id counter (never process-global so in-process
    /// renderers remain isolated).
    next_observer_id: Arc<base::AtomicSequenceNumber<u64>>,
    thread: Option<JoinHandle<()>>,
}

impl CompositorHandle {
    /// Spawns the `"Compositor"` thread running `receiver`'s loop and returns
    /// the main-thread handle to it.
    pub fn spawn(
        receiver: CompositorReceiver,
        num_raster_threads: usize,
        num_image_decode_threads: usize,
    ) -> std::io::Result<Self> {
        let (mut handle, runner) = receiver.split(num_raster_threads, num_image_decode_threads);
        let thread = std::thread::Builder::new()
            .name("Compositor".into())
            .spawn(move || {
                let _part = memory::part(Part::Compositing);
                runner.run()
            })?;
        handle.thread = Some(thread);
        Ok(handle)
    }

    /// The process-wide shared raster worker pool attached to this
    /// compositor thread.
    pub fn raster_pool(&self) -> Arc<RasterPool> {
        Arc::clone(&self.raster_pool)
    }

    /// The process-wide shared lazy image decode worker pool attached to this
    /// compositor thread.
    pub fn image_decode_pool(&self) -> Arc<crate::ImageDecodePool> {
        Arc::clone(&self.image_decode_pool)
    }

    /// Returns a cloneable [`BeginFrameRegistrar`] targeting this compositor
    /// thread so worker threads can subscribe directly to their owning local
    /// root's `BeginFrame`s.
    pub fn begin_frame_registrar(&self) -> BeginFrameRegistrar {
        BeginFrameRegistrar::new(self.tx.clone(), Arc::clone(&self.next_observer_id))
    }

    /// Posts a FIFO barrier callback that runs on the compositor thread
    /// strictly after every previously posted task (such as
    /// [`CompositorTask::Shutdown`]) has finished. Returns `false` if the
    /// compositor thread is already gone.
    pub fn post_barrier(&self, on_done: impl FnOnce() + Send + 'static) -> bool {
        self.tx
            .send(CompositorTask::Barrier(Box::new(on_done)))
            .is_ok()
    }

    /// Posts [`CompositorTask::Exit`] and joins the compositor thread if one
    /// was spawned. Returns `true` if no thread panicked.
    pub fn shutdown(mut self) -> bool {
        self.stop_and_join()
    }

    fn stop_and_join(&mut self) -> bool {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.tx.send(CompositorTask::Exit);
        self.thread
            .take()
            .is_none_or(|thread| thread.join().is_ok())
    }
}

impl Drop for CompositorHandle {
    fn drop(&mut self) {
        let _ = self.stop_and_join();
    }
}

/// The compositor thread's half of the channel. Runs a single event loop
/// multiplexing all [`ProxyImpl`] instances in the renderer process, keyed
/// by [`LocalFrameToken`].
pub struct CompositorRunner {
    rx: Receiver<CompositorTask>,
    /// The process's half of what draws its tiles in the GPU process, lent to
    /// the local root whose tiles are drawn.
    gpu: GpuRaster,
    on_panic: Option<PanicHook>,
}

type PanicHook = Box<dyn FnOnce() + Send + Sync>;

/// Calls what it has as a panic unwinds past it.
struct OnPanic(Option<PanicHook>);

impl Drop for OnPanic {
    fn drop(&mut self) {
        if let Some(on_panic) = self.0.take()
            && std::thread::panicking()
        {
            on_panic();
        }
    }
}

/// Tells each local root what the others hold of their process's tile
/// memory (the visible tiles first, across them all: what one prepaints
/// can't take what another shows). Once a task: the local roots are few.
fn share_tile_memory(proxies: &mut HashMap<LocalFrameToken, ProxyImpl>) {
    let all = proxies.values().fold(TileMemory::default(), |all, proxy| {
        all.plus(proxy.tile_memory())
    });
    for proxy in proxies.values_mut() {
        let others = all.minus(proxy.tile_memory());
        proxy.set_others_tile_memory(others);
    }
}

/// Fires the commit deadlines due by `now`, each local root told what the
/// others hold first: one drawing at its deadline may raster tiles, and
/// several may come due at once.
fn fire_commit_deadlines(
    proxies: &mut HashMap<LocalFrameToken, ProxyImpl>,
    now: Instant,
    gpu: &mut GpuRaster,
) {
    let due: Vec<LocalFrameToken> = proxies
        .iter()
        .filter(|(_, proxy)| proxy.commit_deadline().is_some_and(|d| d <= now))
        .map(|(token, _)| *token)
        .collect();
    for token in due {
        share_tile_memory(proxies);
        if let Some(proxy) = proxies.get_mut(&token) {
            proxy.on_begin_frame_deadline(gpu);
        }
    }
}

/// Fires any phase-less wheel-gesture `scrollend` timeouts due by `now`.
fn fire_scrollend_deadlines(proxies: &mut HashMap<LocalFrameToken, ProxyImpl>, now: Instant) {
    for proxy in proxies.values_mut() {
        if proxy.scrollend_deadline().is_some_and(|d| d <= now) {
            proxy.on_scrollend_deadline(now);
        }
    }
}

/// Fires any idle overlay-scrollbar fade-out delays due by `now`.
fn fire_scrollbar_deadlines(proxies: &mut HashMap<LocalFrameToken, ProxyImpl>, now: Instant) {
    for proxy in proxies.values_mut() {
        if proxy.scrollbar_deadline().is_some_and(|d| d <= now) {
            proxy.on_scrollbar_deadline(now);
        }
    }
}

impl CompositorRunner {
    /// The compositor thread's loop: runs tasks in FIFO order until
    /// [`CompositorTask::Exit`] (or all senders drop). Viz may still hold a
    /// sender then; what it sends after is dropped.
    pub fn run(self) {
        let Self {
            rx,
            mut gpu,
            on_panic,
        } = self;
        let mut proxies: HashMap<LocalFrameToken, ProxyImpl> = HashMap::new();
        // External messages for a local root can arrive before the main
        // thread posts `Initialize(token, ...)`; keep them in order per local
        // root and deliver once initialized.
        let mut early: HashMap<LocalFrameToken, Vec<CompositorMsg>> = HashMap::new();
        // Observer operations that arrive before `Initialize(token, ...)`.
        let mut early_observers: HashMap<LocalFrameToken, Vec<ObserverOp>> = HashMap::new();
        // Local roots already shut down: late external messages for them are
        // silently dropped rather than buffered in `early`.
        let mut retired: HashSet<LocalFrameToken> = HashSet::new();
        // The local roots whose frames go to sinks Viz names, as they are
        // initialized. Viz has nothing to tell a sink before: it answers
        // what the sink sent, which it sends once it is here, and a context
        // lost has no images of a sink's yet to make again.
        let mut sinks: HashMap<FrameSinkId, LocalFrameToken> = HashMap::new();
        // Declared last, so dropped first: what is above may not be whole.
        let _on_panic = OnPanic(on_panic);

        loop {
            // What the last task left each local root's tiles holding: the
            // tile memory limit is the process's.
            share_tile_memory(&mut proxies);
            // None is shown, and the tiles are gone: so are the glyphs.
            if gpu.has_glyphs() && !proxies.values().any(ProxyImpl::is_visible) {
                gpu.let_go();
            }
            // Fire any commit, wheel-scrollend, or overlay-scrollbar fade
            // deadline that already elapsed (e.g. while draining a burst of
            // tasks for another local root).
            if proxies.values().any(|p| {
                p.commit_deadline().is_some()
                    || p.scrollend_deadline().is_some()
                    || p.scrollbar_deadline().is_some()
            }) {
                let now = Instant::now();
                fire_commit_deadlines(&mut proxies, now, &mut gpu);
                fire_scrollend_deadlines(&mut proxies, now);
                fire_scrollbar_deadlines(&mut proxies, now);
            }
            // Always prioritize queued tasks (BeginFrame, Commit, Input, etc.)
            // over idle background prepaint.
            let task = match rx.try_recv() {
                Ok(task) => task,
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {
                    let next_commit = proxies
                        .values()
                        .filter_map(ProxyImpl::commit_deadline)
                        .min();
                    if next_commit.is_none() {
                        let now = Instant::now();
                        if let Some(proxy) = proxies.values_mut().find(|p| p.can_prepaint_at(now)) {
                            proxy.prepaint_tiles_chunk(&mut gpu);
                            continue;
                        }
                    }
                    let next_prepaint = if next_commit.is_none() {
                        proxies
                            .values()
                            .filter_map(ProxyImpl::prepaint_ready_at)
                            .min()
                    } else {
                        None
                    };
                    let next_scrollend = proxies
                        .values()
                        .filter_map(ProxyImpl::scrollend_deadline)
                        .min();
                    let next_scrollbar = proxies
                        .values()
                        .filter_map(ProxyImpl::scrollbar_deadline)
                        .min();
                    let wake_at = [next_commit, next_prepaint, next_scrollend, next_scrollbar]
                        .into_iter()
                        .flatten()
                        .min();
                    match wake_at {
                        Some(deadline) => match rx.recv_deadline(deadline) {
                            Ok(task) => task,
                            Err(RecvTimeoutError::Timeout) => {
                                let now = Instant::now().max(deadline);
                                fire_commit_deadlines(&mut proxies, now, &mut gpu);
                                fire_scrollend_deadlines(&mut proxies, now);
                                fire_scrollbar_deadlines(&mut proxies, now);
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        },
                        None => match rx.recv() {
                            Ok(task) => task,
                            Err(_) => break,
                        },
                    }
                }
            };
            // A message from the browser or Viz, as the thread takes it.
            let _span = match &task {
                CompositorTask::External(routed) => {
                    trace_event::trace_event!("Receive", message = %Named(&routed.msg))
                }
                CompositorTask::FromViz(_, msg) => {
                    trace_event::trace_event!("Receive", message = %Named(msg))
                }
                CompositorTask::GpuRaster(msg) => {
                    trace_event::trace_event!("Receive", message = %Named(msg))
                }
                _ => None,
            };
            match task {
                CompositorTask::Initialize(token, impl_side) => {
                    debug_assert!(
                        !retired.contains(&token),
                        "LocalFrameToken must never be reused"
                    );
                    let proxy = proxies.entry(token).or_insert(*impl_side);
                    if let Some(sink) = proxy.frame_sink_id() {
                        sinks.insert(sink, token);
                    }
                    if let Some(ops) = early_observers.remove(&token) {
                        for op in ops {
                            proxy.observer_op(op);
                        }
                    }
                    if let Some(pending) = early.remove(&token) {
                        for msg in pending {
                            dispatch_external(proxy, msg, &mut gpu);
                        }
                    }
                }
                CompositorTask::Shutdown(token) => {
                    // Viz's messages for its sink, from now on, are for no
                    // one.
                    sinks.retain(|_, of| *of != token);
                    proxies.remove(&token);
                    early.remove(&token);
                    early_observers.remove(&token);
                    retired.insert(token);
                }
                CompositorTask::Barrier(on_done) => on_done(),
                CompositorTask::Exit => break,
                // The process's own: a GPU process was started in place of
                // one gone, and every local root's frame sink was lost with
                // it (as each of Chromium's sees its own connection to the
                // GPU process close). One not initialized yet makes its
                // frame sink on the new one.
                CompositorTask::External(Routed {
                    local_root: None,
                    msg: CompositorMsg::ContextLost,
                }) => {
                    // Nor does the new one draw tiles till it says so.
                    gpu.told(GpuRasterClientMsg::Off);
                    for proxy in proxies.values_mut() {
                        proxy.did_lose_layer_tree_frame_sink();
                    }
                }
                // Each other is a local root's: a context lost that is one
                // GPU device's comes to each by its own frame sink.
                CompositorTask::External(Routed {
                    local_root: None,
                    msg,
                }) => {
                    tracing::warn!(?msg, "unrouted compositor message dropped");
                }
                CompositorTask::External(Routed {
                    local_root: Some(token),
                    msg,
                }) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        dispatch_external(proxy, msg, &mut gpu);
                    } else if !retired.contains(&token) {
                        early.entry(token).or_default().push(msg);
                    }
                }
                CompositorTask::FromViz(sink, msg) => {
                    match sinks.get(&sink).and_then(|token| proxies.get_mut(token)) {
                        Some(proxy) => dispatch_external(proxy, CompositorMsg::from(msg), &mut gpu),
                        None => tracing::debug!(?sink, "Viz's message for no local root's sink"),
                    }
                }
                CompositorTask::GpuRaster(msg) => {
                    if gpu.told(msg) {
                        for proxy in proxies.values_mut() {
                            proxy.draw_tiles_again();
                        }
                    }
                }
                CompositorTask::Commit(token, state) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        proxy.commit(*state, &mut gpu);
                    }
                }
                CompositorTask::BeginMainFrameAborted(token) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        proxy.begin_main_frame_aborted(&mut gpu);
                    }
                }
                CompositorTask::SetNeedsBeginMainFrame(token, needs) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        proxy.set_needs_begin_main_frame(needs);
                    }
                }
                CompositorTask::SetVisible(token, visible) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        proxy.set_visible(visible, &mut gpu);
                    }
                    if !visible && !proxies.values().any(ProxyImpl::is_visible) {
                        gpu.hidden();
                    }
                }
                CompositorTask::DocumentCommitted(token, from_commit) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        proxy.document_committed(from_commit);
                    }
                }
                CompositorTask::Observer(token, op) => {
                    if let Some(proxy) = proxies.get_mut(&token) {
                        proxy.observer_op(op);
                    } else if !retired.contains(&token) {
                        early_observers.entry(token).or_default().push(op);
                    }
                }
                CompositorTask::ImageDecodeFinished {
                    local_root,
                    kind,
                    generation,
                } => {
                    if let Some(proxy) = proxies.get_mut(&local_root) {
                        let was_visible = proxy.is_visible();
                        proxy.on_image_decode_finished(kind, generation, &mut gpu);
                        // It may have been what the page was to be hidden after.
                        if was_visible && !proxies.values().any(ProxyImpl::is_visible) {
                            gpu.hidden();
                        }
                    }
                }
            }
        }
        tracing::debug!("compositor thread exiting");
    }
}

fn dispatch_external(proxy: &mut ProxyImpl, msg: CompositorMsg, gpu: &mut GpuRaster) {
    match msg {
        CompositorMsg::BeginFrame(args) => proxy.begin_frame(args, gpu),
        CompositorMsg::HandleInputEvent(event) => proxy.handle_input_event(event, gpu),
        CompositorMsg::ContextLost => {
            gpu.lost_context();
            proxy.did_lose_layer_tree_frame_sink();
        }
        CompositorMsg::SharedImagePixelsReturned { mailbox } => {
            proxy.shared_image_pixels_returned(mailbox)
        }
        // Its players', who were told as it came: none is on the queue.
        CompositorMsg::VideoFramesShown(_) => {}
    }
}

/// `cc::ProxyMain`: the main thread's side of a threaded `LayerTreeHost` for
/// one local root. Everything it does is a task posted to the shared
/// compositor thread; it never waits for one. Dropping it removes only this
/// local root's `ProxyImpl` from the compositor thread.
pub struct ProxyMain {
    local_root: LocalFrameToken,
    to_impl: Sender<CompositorTask>,
    /// Where its videos' players are to be found, by Viz's messages.
    videos: Arc<VideoRoutes>,
    images: Arc<SharedImages>,
    /// What the impl side was last told.
    needs_begin_main_frame: bool,
    /// The viewport's offset the last commit carried, CSS px. Moving it
    /// takes a commit, which keeps the tiles.
    committed_scroll_offset: PointF,
    /// The local root is shown (`LayerTreeHost::IsVisible`).
    visible: bool,
}

impl ProxyMain {
    fn post(&self, task: CompositorTask) {
        if self.to_impl.send(task).is_err() {
            tracing::debug!("compositor thread is gone; dropping task");
        }
    }
}

impl Drop for ProxyMain {
    fn drop(&mut self) {
        let route = self.videos.lock().remove(&self.local_root);
        drop(route);
        self.post(CompositorTask::Shutdown(self.local_root));
    }
}

impl LayerTreeHost<ProxyMain> {
    /// `LayerTreeHost::CreateThreaded`: registers a new local root's impl
    /// side (with `frame_sink`) on the shared compositor thread behind
    /// `compositor`. If `settings.raster_pool` is `None`, it shares
    /// `compositor.raster_pool()`. `post_to_main_thread` is how the
    /// compositor asks things of the main thread, from the compositor thread;
    /// `to_browser` takes the acks of the input it handles itself.
    pub fn new_threaded(
        local_root: LocalFrameToken,
        mut settings: LayerTreeSettings,
        frame_sink: Box<dyn LayerTreeFrameSink>,
        compositor: &CompositorHandle,
        post_to_main_thread: impl FnMut(ToMainThread) + Send + 'static,
        to_browser: BrowserSender,
    ) -> Self {
        if settings.raster_pool.is_none() {
            settings.raster_pool = Some(compositor.raster_pool());
        }
        if settings.image_decode_pool.is_none() {
            settings.image_decode_pool = Some(compositor.image_decode_pool());
        }
        // From before anything of its can be drawn.
        compositor.videos.lock().insert(
            local_root,
            VideoRoute {
                sink: frame_sink.frame_sink_id(),
                images: settings.shared_images.clone(),
            },
        );
        let proxy = ProxyMain {
            local_root,
            to_impl: compositor.tx.clone(),
            videos: compositor.videos.clone(),
            images: settings.shared_images.clone(),
            needs_begin_main_frame: false,
            committed_scroll_offset: PointF::new(0.0, 0.0),
            visible: true,
        };
        let notify_tx = compositor.tx.clone();
        let notify_decode_done: NotifyDecodeDone = Arc::new(move |kind, generation| {
            if notify_tx
                .send(CompositorTask::ImageDecodeFinished {
                    local_root,
                    kind,
                    generation,
                })
                .is_err()
            {
                tracing::debug!("compositor thread is gone; dropping decode notification");
            }
        });
        let impl_side = ProxyImpl::new(
            settings,
            frame_sink,
            Box::new(post_to_main_thread),
            to_browser,
            notify_decode_done,
        );
        proxy.post(CompositorTask::Initialize(local_root, Box::new(impl_side)));
        Self::with_proxy(proxy)
    }

    /// What makes the images of its layers: a video's player has its pictures
    /// made there ([`SharedImages::open_video`]), past both of its threads.
    pub fn shared_images(&self) -> &Arc<SharedImages> {
        &self.proxy.images
    }

    /// Whether the main thread wants main frames. Posted only when it
    /// changes.
    pub fn set_needs_begin_main_frame(&mut self, needs: bool) {
        if needs != self.proxy.needs_begin_main_frame {
            self.proxy.needs_begin_main_frame = needs;
            self.proxy.post(CompositorTask::SetNeedsBeginMainFrame(
                self.proxy.local_root,
                needs,
            ));
        }
    }

    /// `LayerTreeHost::SetVisible`: a hidden local root's compositor asks for
    /// no `BeginFrame`s, so there are no main frames either; shown again, it
    /// draws.
    pub fn set_visible(&mut self, visible: bool) {
        self.proxy.visible = visible;
        self.proxy
            .post(CompositorTask::SetVisible(self.proxy.local_root, visible));
    }

    /// A navigation committed a document of the local root's (its own,
    /// or an in-process child frame's): the compositor's layers don't show
    /// it till a frame of the next commit is drawn. Told at once, not with
    /// a commit: input that comes meanwhile isn't handled with layers
    /// that don't show it (`ProxyImpl::handle_input_event`).
    pub fn document_committed(&mut self) {
        let next = self.source_frame_number();
        self.proxy.post(CompositorTask::DocumentCommitted(
            self.proxy.local_root,
            next,
        ));
    }

    /// `LayerTreeHost::IsVisible`.
    pub fn is_visible(&self) -> bool {
        self.proxy.visible
    }

    /// Ends the main frame the compositor asked for. Commits what changed,
    /// a moved viewport included, with `promises`; promises commit even if
    /// nothing changed, so that a frame answers them. With nothing to
    /// commit, tells the compositor so (`BeginMainFrameAborted`).
    pub fn commit(&mut self, promises: Vec<SwapPromise>) {
        if self.root_scroll_offset != self.proxy.committed_scroll_offset || !promises.is_empty() {
            self.set_needs_commit();
        }
        match self.take_commit_state() {
            Some(mut state) => {
                self.proxy.committed_scroll_offset = state.root_scroll_offset;
                state.swap_promises = promises;
                self.proxy.post(CompositorTask::Commit(
                    self.proxy.local_root,
                    Box::new(state),
                ));
            }
            None => self
                .proxy
                .post(CompositorTask::BeginMainFrameAborted(self.proxy.local_root)),
        }
    }

    /// Ends the main frame the compositor asked for without updating
    /// anything (nothing asked for an update, no document yet, or
    /// rendering is blocked).
    pub fn abort_main_frame(&mut self) {
        self.proxy
            .post(CompositorTask::BeginMainFrameAborted(self.proxy.local_root));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
    use crossbeam_channel::unbounded;
    use gfx::{Color, RectF, Size, SizeF};
    use protocol::input::{InputEvent, MouseButton};
    use protocol::viz::{
        BeginFrameArgs, CompositorFrame, DEFAULT_BEGIN_FRAME_INTERVAL_MS, LocalSurfaceId,
    };

    use super::*;
    use crate::fake_gpu::FakeGpu;
    use crate::{DocumentId, InputDispatch, LayerId, PictureLayer, ScrollNode};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn token(byte: u8) -> LocalFrameToken {
        LocalFrameToken([byte; 16])
    }

    fn layer(color: Color) -> PictureLayer {
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 100.0),
            flags: PaintFlags::fill(color),
        });
        list.finalize();
        PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 100.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        }
    }

    fn two_tone_layer(width: f32, height: f32) -> PictureLayer {
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, width, height),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        // A diagonal stripe crossing every tile so none is solid-color skipped.
        for i in 0..4 {
            let offset = (i as f32) * 32.0;
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(offset + 4.0, 4.0, 16.0, height - 8.0),
                flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
            });
        }
        list.finalize();
        PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(width, height),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        }
    }

    /// A threaded host whose compositor thread doesn't run: the tests read
    /// what the main side posts.
    fn host() -> (
        LayerTreeHost<ProxyMain>,
        CompositorHandle,
        Receiver<CompositorTask>,
    ) {
        let (_viz, compositor) = channel();
        let (handle, runner) = compositor.split(1, 0);
        let root = token(1);
        let host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings::default(),
            Box::new(|_: LocalSurfaceId, _: CompositorFrame| {}),
            &handle,
            |_| {},
            unbounded().0.into(),
        );
        let rx = runner.rx;
        assert!(matches!(
            rx.try_recv(),
            Ok(CompositorTask::Initialize(t, _)) if t == root
        ));
        (host, handle, rx)
    }

    fn posted(rx: &Receiver<CompositorTask>) -> Vec<&'static str> {
        rx.try_iter()
            .map(|task| match task {
                CompositorTask::External(_) => "External",
                CompositorTask::FromViz(_, _) => "FromViz",
                CompositorTask::GpuRaster(_) => "GpuRaster",
                CompositorTask::Initialize(_, _) => "Initialize",
                CompositorTask::Commit(_, _) => "Commit",
                CompositorTask::BeginMainFrameAborted(_) => "BeginMainFrameAborted",
                CompositorTask::SetNeedsBeginMainFrame(_, true) => "SetNeedsBeginMainFrame(true)",
                CompositorTask::SetNeedsBeginMainFrame(_, false) => "SetNeedsBeginMainFrame(false)",
                CompositorTask::SetVisible(_, true) => "SetVisible(true)",
                CompositorTask::SetVisible(_, false) => "SetVisible(false)",
                CompositorTask::DocumentCommitted(_, _) => "DocumentCommitted",
                CompositorTask::Observer(_, ObserverOp::Register { .. }) => "Observer::Register",
                CompositorTask::Observer(_, ObserverOp::SetNeeds { needs: true, .. }) => {
                    "Observer::SetNeeds(true)"
                }
                CompositorTask::Observer(_, ObserverOp::SetNeeds { needs: false, .. }) => {
                    "Observer::SetNeeds(false)"
                }
                CompositorTask::Observer(
                    _,
                    ObserverOp::Done {
                        needs_next: true, ..
                    },
                ) => "Observer::Done(true)",
                CompositorTask::Observer(
                    _,
                    ObserverOp::Done {
                        needs_next: false, ..
                    },
                ) => "Observer::Done(false)",
                CompositorTask::Observer(_, ObserverOp::Unregister { .. }) => {
                    "Observer::Unregister"
                }
                CompositorTask::ImageDecodeFinished { .. } => "ImageDecodeFinished",
                CompositorTask::Shutdown(_) => "Shutdown",
                CompositorTask::Barrier(_) => "Barrier",
                CompositorTask::Exit => "Exit",
            })
            .collect()
    }

    #[test]
    fn a_main_frame_commits_what_changed_or_aborts() {
        let (mut host, _handle, rx) = host();
        host.set_root_layer(layer(Color::WHITE));
        host.commit(Vec::new());
        assert_eq!(posted(&rx), ["Commit"]);
        host.commit(Vec::new());
        assert_eq!(posted(&rx), ["BeginMainFrameAborted"], "nothing changed");
        host.abort_main_frame();
        assert_eq!(posted(&rx), ["BeginMainFrameAborted"]);
    }

    #[test]
    fn a_moved_viewport_commits_with_its_offset() {
        let (mut host, _handle, rx) = host();
        host.set_root_layer(layer(Color::WHITE));
        host.commit(Vec::new());
        rx.try_iter().for_each(drop);

        host.set_root_scroll_offset(PointF::new(0.0, 40.0));
        host.commit(Vec::new());
        match rx.try_recv() {
            Ok(CompositorTask::Commit(_, state)) => {
                assert_eq!(state.root_scroll_offset, PointF::new(0.0, 40.0))
            }
            _ => panic!("expected a commit"),
        }
        host.commit(Vec::new());
        assert_eq!(posted(&rx), ["BeginMainFrameAborted"], "it moved once");
    }

    #[test]
    fn a_new_viewport_scroll_node_commits() {
        let (mut host, _handle, rx) = host();
        host.set_root_layer(layer(Color::WHITE));
        host.commit(Vec::new());
        rx.try_iter().for_each(drop);

        let node = ScrollNode {
            container_bounds: SizeF::new(100.0, 100.0),
            bounds: SizeF::new(100.0, 300.0),
            user_scrollable_horizontal: true,
            user_scrollable_vertical: true,
            overscroll_behavior: crate::OverscrollBehavior::AUTO,
        };
        host.set_viewport_scroll_node(Some(node));
        host.commit(Vec::new());
        match rx.try_recv() {
            Ok(CompositorTask::Commit(_, state)) => {
                assert_eq!(state.viewport_scroll_node, Some(node))
            }
            _ => panic!("expected a commit"),
        }
        host.set_viewport_scroll_node(Some(node));
        host.commit(Vec::new());
        assert_eq!(posted(&rx), ["BeginMainFrameAborted"], "the same node");
    }

    #[test]
    fn promises_commit_even_with_nothing_changed() {
        let (mut host, _handle, rx) = host();
        host.set_root_layer(layer(Color::WHITE));
        host.commit(Vec::new());
        rx.try_iter().for_each(drop);

        host.commit(vec![SwapPromise::new(|_| {})]);
        match rx.try_recv() {
            Ok(CompositorTask::Commit(_, state)) => assert_eq!(state.swap_promises.len(), 1),
            _ => panic!("expected a commit"),
        }
    }

    #[test]
    fn needing_main_frames_is_posted_when_it_changes() {
        let (mut host, _handle, rx) = host();
        host.set_needs_begin_main_frame(true);
        host.set_needs_begin_main_frame(true);
        host.set_needs_begin_main_frame(false);
        assert_eq!(
            posted(&rx),
            [
                "SetNeedsBeginMainFrame(true)",
                "SetNeedsBeginMainFrame(false)"
            ]
        );
    }

    /// What Viz says a video shows comes to its player though neither the
    /// compositor thread (which doesn't run here) nor the main one (which
    /// this is) does anything: from the browser by the local root, and from
    /// a GPU process by the sink. Once the local root has gone it is no
    /// one's.
    #[test]
    fn a_player_hears_of_its_video_whatever_the_compositor_thread_is_at() {
        struct Named(FrameSinkId);
        impl LayerTreeFrameSink for Named {
            fn submit_compositor_frame(&mut self, _: LocalSurfaceId, _: CompositorFrame) -> bool {
                true
            }
            fn frame_sink_id(&self) -> Option<FrameSinkId> {
                Some(self.0)
            }
        }
        let (viz, compositor) = channel();
        let (handle, runner) = compositor.split(1, 0);
        let roots = [1, 2].map(|n| {
            let gpu = FakeGpu::default();
            let (heard, hears) = unbounded();
            let video = gpu
                .images
                .open_video(move |event| heard.send(event).unwrap())
                .expect("room for one");
            let sink = FrameSinkId {
                client_id: 1,
                sink_id: n,
            };
            let host = LayerTreeHost::new_threaded(
                token(n as u8),
                LayerTreeSettings {
                    shared_images: gpu.images.clone(),
                    ..LayerTreeSettings::default()
                },
                Box::new(Named(sink)),
                &handle,
                |_| {},
                unbounded().0.into(),
            );
            (host, video, sink, hears)
        });
        runner.rx.try_iter().for_each(drop);
        let at = ipc::TimeTicks::now();
        // Both videos have the same number, each among its compositor's.
        let stream = roots[0].1.id();
        assert_eq!(roots[1].1.id(), stream);
        let shown = |image| VideoFramesShown {
            frames: protocol::BoundedVec::try_new(vec![protocol::viz::ShownVideoFrame {
                stream,
                image: protocol::viz::Mailbox(image),
            }])
            .unwrap(),
            at,
        };
        let event = |image| crate::VideoEvent::Shown {
            image: protocol::viz::Mailbox(image),
            at,
        };
        let by_root = |n, image| {
            let msg = CompositorMsg::VideoFramesShown(shown(image));
            viz.send(Some(token(n)), msg).unwrap();
        };
        let by_sink = |sink, image| {
            let msg = CompositorFrameSinkClientMsg::VideoFramesShown(shown(image));
            viz.deliver_to_sink(sink, msg).unwrap();
        };
        by_root(2, 5);
        by_sink(roots[0].2, 6);
        let [
            (host, _video, sink, first),
            (_host, _other_video, _, second),
        ] = roots;
        assert_eq!(second.try_iter().collect::<Vec<_>>(), [event(5)]);
        assert_eq!(first.try_iter().collect::<Vec<_>>(), [event(6)]);
        assert!(runner.rx.try_recv().is_err(), "nothing for the thread");
        drop(host);
        by_root(1, 7);
        by_sink(sink, 8);
        by_root(2, 9);
        assert_eq!(first.try_iter().collect::<Vec<_>>(), []);
        assert_eq!(second.try_iter().collect::<Vec<_>>(), [event(9)]);
    }

    #[test]
    fn dropping_the_host_shuts_down_only_that_local_root_and_handle_exits() {
        let (host, handle, rx) = host();
        drop(host);
        assert_eq!(posted(&rx), ["Shutdown"]);
        drop(handle);
        assert_eq!(posted(&rx), ["Exit"]);
    }

    /// What reached Viz from the compositor thread.
    #[derive(Debug, PartialEq)]
    enum ToViz {
        Frame(u64),
        NeedsBeginFrame(bool),
        DidNotProduceFrame,
    }

    struct ChannelSink(Sender<ToViz>);

    impl LayerTreeFrameSink for ChannelSink {
        fn submit_compositor_frame(&mut self, _: LocalSurfaceId, frame: CompositorFrame) -> bool {
            let _ = self.0.send(ToViz::Frame(frame.metadata.frame_token));
            true
        }
        fn set_needs_begin_frame(&mut self, needs: bool) {
            let _ = self.0.send(ToViz::NeedsBeginFrame(needs));
        }
        fn did_not_produce_frame(&mut self) {
            let _ = self.0.send(ToViz::DidNotProduceFrame);
        }
    }

    #[test]
    fn a_compositor_thread_that_panics_says_so() {
        let (panicked, panics) = unbounded();
        let receiver = || {
            let (_, compositor) = channel();
            let panicked = panicked.clone();
            compositor.on_panic(move || panicked.send(()).unwrap())
        };
        let spawn = || CompositorHandle::spawn(receiver(), 1, 0).unwrap();
        assert!(spawn().shutdown());
        // Another thread's, which has what the thread is made of.
        let receiver = receiver();
        let other = std::thread::spawn(move || {
            let _receiver = receiver;
            panic!("not the compositor thread");
        });
        assert!(other.join().is_err());
        assert_eq!(panics.len(), 0);

        let handle = spawn();
        assert!(handle.post_barrier(|| panic!("the compositor thread panics")));
        assert!(!handle.shutdown());
        assert_eq!(panics.len(), 1);
    }

    #[test]
    fn a_main_frame_round_trip_through_the_compositor_thread() {
        let (viz_tx, viz) = unbounded();
        let (main_tx, main) = unbounded();
        let (viz_sender, compositor) = channel();
        let gpu = FakeGpu::default();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        let root = token(1);
        let mut host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings {
                shared_images: gpu.images.clone(),
                ..LayerTreeSettings::default()
            },
            Box::new(ChannelSink(viz_tx)),
            &handle,
            move |task| main_tx.send(task).unwrap(),
            unbounded().0.into(),
        );
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host.set_root_layer(layer(Color::rgb(255, 0, 0)));
        host.set_document_id(DocumentId(3));

        host.set_needs_begin_main_frame(true);
        assert_eq!(viz.recv_timeout(TIMEOUT), Ok(ToViz::NeedsBeginFrame(true)));
        let args = BeginFrameArgs {
            sequence: 0,
            frame_time: 0.0,
            interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
            seen_at: ipc::TimeTicks::now(),
        };
        viz_sender
            .send(Some(root), CompositorMsg::BeginFrame(args))
            .unwrap();
        assert_eq!(
            main.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { args, scroll: None }),
            "a main frame is asked for"
        );

        // As the renderer does: commit, then (at the end of its loop) stop
        // wanting main frames.
        let (token_tx, frame_token_rx) = unbounded();
        host.commit(vec![SwapPromise::new(move |t| token_tx.send(t).unwrap())]);
        host.set_needs_begin_main_frame(false);
        let Ok(ToViz::Frame(frame_token)) = viz.recv_timeout(TIMEOUT) else {
            panic!("expected a frame");
        };
        assert_eq!(frame_token_rx.recv_timeout(TIMEOUT), Ok(Some(frame_token)));
        assert_eq!(viz.recv_timeout(TIMEOUT), Ok(ToViz::NeedsBeginFrame(false)));

        let click = || {
            InputEvent::mouse_down(
                1.0,
                2.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            )
        };
        viz_sender
            .send(Some(root), CompositorMsg::HandleInputEvent(click()))
            .unwrap();
        assert_eq!(
            main.recv_timeout(TIMEOUT),
            Ok(ToMainThread::Input {
                event: click(),
                attribution: crate::proxy_impl::InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(3)),
                scroll: None,
                dispatch: InputDispatch::Blocking { cancelable: true },
            }),
            "input goes on to the main thread, aimed at the drawn document"
        );

        // The GPU lost: the compositor thread asks for a `BeginFrame` and
        // draws. (The layer is of one color: no tile was on the GPU.)
        viz_sender
            .send(Some(root), CompositorMsg::ContextLost)
            .unwrap();
        assert_eq!(viz.recv_timeout(TIMEOUT), Ok(ToViz::NeedsBeginFrame(true)));
        viz_sender
            .send(
                Some(root),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 1,
                    frame_time: 16.0,
                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(viz.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))));

        drop(host);
        assert!(handle.shutdown());
        assert!(
            viz_sender
                .send(Some(root), CompositorMsg::BeginFrame(args))
                .is_err_and(|e| e == SendError::Gone),
            "the compositor thread has gone"
        );
    }

    #[test]
    fn external_messages_before_initialize_are_replayed_once_initialized() {
        let (viz_tx, viz) = unbounded();
        let (main_tx, main) = unbounded();
        let (viz_sender, compositor) = channel();
        let (handle, runner) = compositor.split(1, 0);
        let root = token(7);
        let click = InputEvent::mouse_down(
            1.0,
            2.0,
            MouseButton::Left,
            protocol::input::Modifiers::NONE,
        );
        // Sent before `LayerTreeHost::new_threaded` posts `Initialize`.
        viz_sender
            .send(Some(root), CompositorMsg::ContextLost)
            .unwrap();
        viz_sender
            .send(Some(root), CompositorMsg::HandleInputEvent(click.clone()))
            .unwrap();

        let host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings::default(),
            Box::new(ChannelSink(viz_tx)),
            &handle,
            move |task| main_tx.send(task).unwrap(),
            unbounded().0.into(),
        );
        let thread = std::thread::Builder::new()
            .name("Compositor".into())
            .spawn(move || runner.run())
            .unwrap();

        // Both pre-`Initialize` messages are replayed in order once initialized.
        assert_eq!(viz.recv_timeout(TIMEOUT), Ok(ToViz::NeedsBeginFrame(true)));
        assert_eq!(
            main.recv_timeout(TIMEOUT),
            Ok(ToMainThread::Input {
                event: click,
                attribution: crate::proxy_impl::InputAttribution::TargetedFrame(None),
                document: None,
                scroll: None,
                dispatch: InputDispatch::Blocking { cancelable: true },
            })
        );

        drop(host);
        drop(handle);
        thread.join().unwrap();
    }

    #[test]
    fn two_local_roots_interleave_broadcast_context_lost_and_retire_independently() {
        let (viz_a_tx, viz_a) = unbounded();
        let (viz_b_tx, viz_b) = unbounded();
        let (main_a_tx, main_a) = unbounded();
        let (main_b_tx, main_b) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        let root_a = token(10);
        let root_b = token(20);

        let mut host_a = LayerTreeHost::new_threaded(
            root_a,
            LayerTreeSettings::default(),
            Box::new(ChannelSink(viz_a_tx)),
            &handle,
            move |task| main_a_tx.send(task).unwrap(),
            unbounded().0.into(),
        );
        let mut host_b = LayerTreeHost::new_threaded(
            root_b,
            LayerTreeSettings::default(),
            Box::new(ChannelSink(viz_b_tx)),
            &handle,
            move |task| main_b_tx.send(task).unwrap(),
            unbounded().0.into(),
        );

        host_a.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host_a.set_root_layer(layer(Color::rgb(255, 0, 0)));
        host_a.set_document_id(DocumentId(1));

        host_b.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host_b.set_root_layer(layer(Color::rgb(0, 255, 0)));
        host_b.set_document_id(DocumentId(2));

        // Interleaved BeginFrame / Commit for both local roots on the same thread.
        host_a.set_needs_begin_main_frame(true);
        host_b.set_needs_begin_main_frame(true);
        assert_eq!(
            viz_a.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        assert_eq!(
            viz_b.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );

        let args_a = BeginFrameArgs {
            sequence: 1,
            frame_time: 16.0,
            interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
            seen_at: ipc::TimeTicks::now(),
        };
        let args_b = BeginFrameArgs {
            sequence: 2,
            frame_time: 32.0,
            interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
            seen_at: ipc::TimeTicks::now(),
        };
        viz_sender
            .send(Some(root_b), CompositorMsg::BeginFrame(args_b))
            .unwrap();
        viz_sender
            .send(Some(root_a), CompositorMsg::BeginFrame(args_a))
            .unwrap();

        assert_eq!(
            main_b.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame {
                args: args_b,
                scroll: None,
            })
        );
        assert_eq!(
            main_a.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame {
                args: args_a,
                scroll: None,
            })
        );

        host_a.commit(Vec::new());
        host_a.set_needs_begin_main_frame(false);
        host_b.commit(Vec::new());
        host_b.set_needs_begin_main_frame(false);

        assert!(matches!(viz_a.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))));
        assert_eq!(
            viz_a.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(false))
        );
        assert!(matches!(viz_b.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))));
        assert_eq!(
            viz_b.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(false))
        );

        // A context lost goes to its local root alone.
        viz_sender
            .send(Some(root_b), CompositorMsg::ContextLost)
            .unwrap();
        assert_eq!(
            viz_b.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        assert!(viz_a.try_recv().is_err(), "root A's context isn't lost");
        // One for no local root is every local root's: a GPU process was
        // started in place of one gone.
        viz_sender.send(None, CompositorMsg::ContextLost).unwrap();
        assert_eq!(
            viz_a.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        assert_eq!(
            viz_b.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        // Anything else for no local root is no one's.
        viz_sender
            .send(
                None,
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 3,
                    frame_time: 40.0,
                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();

        // Shutting down root A removes only root A; late messages for root A
        // are silently ignored while root B keeps running normally.
        drop(host_a);
        let click = InputEvent::mouse_down(
            5.0,
            5.0,
            MouseButton::Left,
            protocol::input::Modifiers::NONE,
        );
        viz_sender
            .send(Some(root_a), CompositorMsg::HandleInputEvent(click.clone()))
            .unwrap();
        viz_sender
            .send(Some(root_b), CompositorMsg::HandleInputEvent(click.clone()))
            .unwrap();

        assert_eq!(
            main_b.recv_timeout(TIMEOUT),
            Ok(ToMainThread::Input {
                event: click,
                attribution: crate::proxy_impl::InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(2)),
                scroll: None,
                dispatch: InputDispatch::Blocking { cancelable: true },
            })
        );
        assert!(
            main_a.try_recv().is_err(),
            "retired local root receives no late input"
        );

        // Root B can still draw after root A retired.
        viz_sender
            .send(
                Some(root_b),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 3,
                    frame_time: 48.0,
                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(viz_b.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))));

        drop(host_b);
        assert!(handle.shutdown());
    }

    /// A sink whose client Viz names by its number.
    struct NamedSink(Sender<ToViz>, FrameSinkId);

    impl LayerTreeFrameSink for NamedSink {
        fn submit_compositor_frame(&mut self, _: LocalSurfaceId, frame: CompositorFrame) -> bool {
            let _ = self.0.send(ToViz::Frame(frame.metadata.frame_token));
            true
        }
        fn set_needs_begin_frame(&mut self, needs: bool) {
            let _ = self.0.send(ToViz::NeedsBeginFrame(needs));
        }
        fn frame_sink_id(&self) -> Option<FrameSinkId> {
            Some(self.1)
        }
    }

    /// What Viz tells a sink's client by the sink's number goes to the
    /// local root whose frames go there, and to no other; for a sink no
    /// local root's frames go to, to none.
    #[test]
    fn what_viz_tells_a_sink_goes_to_the_local_root_that_draws_into_it() {
        let (viz_a_tx, viz_a) = unbounded();
        let (viz_b_tx, viz_b) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        let sink = |sink_id| FrameSinkId {
            client_id: 3,
            sink_id,
        };
        let hosts = [
            (token(10), viz_a_tx, sink(1)),
            (token(20), viz_b_tx, sink(2)),
        ]
        .map(|(root, viz, sink)| {
            LayerTreeHost::new_threaded(
                root,
                LayerTreeSettings::default(),
                Box::new(NamedSink(viz, sink)),
                &handle,
                |_| {},
                unbounded().0.into(),
            )
        });
        // A context lost: the local root draws again, and asks for a frame.
        viz_sender
            .deliver_to_sink(sink(2), CompositorFrameSinkClientMsg::ContextLost)
            .unwrap();
        viz_sender
            .deliver_to_sink(sink(3), CompositorFrameSinkClientMsg::ContextLost)
            .unwrap();
        assert_eq!(
            viz_b.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        // After the others, on the one queue: had they reached root A, it
        // would have asked first.
        viz_sender
            .deliver_to_sink(sink(1), CompositorFrameSinkClientMsg::ContextLost)
            .unwrap();
        assert_eq!(
            viz_a.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        assert!(viz_a.try_recv().is_err(), "once");
        assert!(viz_b.try_recv().is_err(), "once");
        drop(hosts);
        assert!(handle.shutdown());
    }

    #[test]
    fn two_local_roots_share_one_lazy_raster_pool() {
        let (viz_a_tx, viz_a) = unbounded();
        let (viz_b_tx, viz_b) = unbounded();
        let (main_a_tx, main_a) = unbounded();
        let (main_b_tx, main_b) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 2, 2).unwrap();
        let pool = handle.raster_pool();
        let decode_pool = handle.image_decode_pool();
        assert_eq!(pool.num_threads(), 2);
        assert_eq!(decode_pool.num_threads(), 2);
        assert!(
            !pool.is_initialized(),
            "raster pool stays lazy before multi-tile raster"
        );
        assert!(
            !decode_pool.is_initialized(),
            "image decode pool stays lazy on image-free pages"
        );

        let root_a = token(30);
        let root_b = token(31);
        let settings = LayerTreeSettings {
            default_tile_size: 64,
            ..LayerTreeSettings::default()
        };
        let mut host_a = LayerTreeHost::new_threaded(
            root_a,
            settings.clone(),
            Box::new(ChannelSink(viz_a_tx)),
            &handle,
            move |task| main_a_tx.send(task).unwrap(),
            unbounded().0.into(),
        );
        let mut host_b = LayerTreeHost::new_threaded(
            root_b,
            settings,
            Box::new(ChannelSink(viz_b_tx)),
            &handle,
            move |task| main_b_tx.send(task).unwrap(),
            unbounded().0.into(),
        );

        host_a.set_viewport_rect_and_scale(Size::new(128, 128), 1.0, LocalSurfaceId::default());
        host_a.set_root_layer(two_tone_layer(128.0, 128.0));
        host_a.set_needs_begin_main_frame(true);
        assert_eq!(
            viz_a.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        viz_sender
            .send(
                Some(root_a),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 1,
                    frame_time: 0.0,
                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(
            main_a.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host_a.commit(Vec::new());
        assert!(matches!(viz_a.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))));
        assert!(
            pool.is_initialized(),
            "first multi-tile raster initializes the shared pool"
        );

        // Second local root renders through the same already-initialized pool.
        host_b.set_viewport_rect_and_scale(Size::new(128, 128), 1.0, LocalSurfaceId::default());
        host_b.set_root_layer(two_tone_layer(128.0, 128.0));
        host_b.set_needs_begin_main_frame(true);
        assert_eq!(
            viz_b.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        viz_sender
            .send(
                Some(root_b),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 2,
                    frame_time: 16.0,
                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(
            main_b.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host_b.commit(Vec::new());
        assert!(matches!(viz_b.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))));

        drop(host_a);
        drop(host_b);
        assert!(handle.shutdown());
    }

    #[test]
    fn compositor_runner_fires_commit_deadline_and_draws_fast_commit_same_frame() {
        let (viz_slow_tx, viz_slow) = unbounded();
        let (viz_fast_tx, viz_fast) = unbounded();
        let (main_slow_tx, main_slow) = unbounded();
        let (main_fast_tx, main_fast) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();

        let root_slow = token(40);
        let root_fast = token(41);
        let settings = LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            begin_impl_frame_deadline: Some(Duration::from_millis(15)),
            ..LayerTreeSettings::default()
        };
        let mut host_slow = LayerTreeHost::new_threaded(
            root_slow,
            settings.clone(),
            Box::new(ChannelSink(viz_slow_tx)),
            &handle,
            move |task| main_slow_tx.send(task).unwrap(),
            unbounded().0.into(),
        );
        let mut host_fast = LayerTreeHost::new_threaded(
            root_fast,
            settings,
            Box::new(ChannelSink(viz_fast_tx)),
            &handle,
            move |task| main_fast_tx.send(task).unwrap(),
            unbounded().0.into(),
        );

        host_slow.set_viewport_rect_and_scale(Size::new(64, 64), 1.0, LocalSurfaceId::default());
        host_slow.set_root_layer(two_tone_layer(64.0, 64.0));
        host_slow.set_needs_begin_main_frame(true);
        assert_eq!(
            viz_slow.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );

        // 1. Slow local root never commits: CompositorRunner's recv_deadline
        //    fires automatically and answers DidNotProduceFrame.
        viz_sender
            .send(
                Some(root_slow),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 1,
                    frame_time: 0.0,
                    interval_ms: 100.0,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(
            main_slow.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        assert_eq!(
            viz_slow.recv_timeout(TIMEOUT),
            Ok(ToViz::DidNotProduceFrame),
            "slow local root must time out via CompositorRunner deadline"
        );

        // 2. Fast local root commits right away: drawn on the SAME BeginFrame
        //    with zero DidNotProduceFrame beforehand.
        host_fast.set_viewport_rect_and_scale(Size::new(64, 64), 1.0, LocalSurfaceId::default());
        host_fast.set_root_layer(two_tone_layer(64.0, 64.0));
        host_fast.set_needs_begin_main_frame(true);
        assert_eq!(
            viz_fast.recv_timeout(TIMEOUT),
            Ok(ToViz::NeedsBeginFrame(true))
        );
        viz_sender
            .send(
                Some(root_fast),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 2,
                    frame_time: 16.0,
                    interval_ms: 100.0,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(
            main_fast.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host_fast.commit(Vec::new());
        assert!(
            matches!(viz_fast.recv_timeout(TIMEOUT), Ok(ToViz::Frame(_))),
            "fast local root must submit on the same BeginFrame within commit deadline"
        );

        // Finish root_slow's in-flight main frame cleanly before shutdown.
        host_slow.commit(Vec::new());
        drop(host_slow);
        drop(host_fast);
        assert!(handle.shutdown());
    }

    #[test]
    fn compositor_runner_draws_visible_tiles_first_and_prepaints_offscreen_when_idle() {
        let gpu = Arc::new(FakeGpu::default());
        let (frame_tx, frame_rx) = unbounded::<usize>();
        let gpu_on_submit = Arc::clone(&gpu);
        let (main_tx, main_rx) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();

        let root = token(42);
        let mut host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings {
                default_tile_size: 64,
                shared_images: Arc::clone(&gpu.images),
                wait_for_all_pipeline_stages_before_draw: false,
                begin_impl_frame_deadline: Some(Duration::from_millis(50)),
                ..LayerTreeSettings::default()
            },
            Box::new(move |_: LocalSurfaceId, _: CompositorFrame| {
                let _ = frame_tx.send(gpu_on_submit.made());
            }),
            &handle,
            move |task| main_tx.send(task).unwrap(),
            unbounded().0.into(),
        );

        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host.set_root_layer(two_tone_layer(100.0, 300.0));
        host.set_needs_begin_main_frame(true);

        viz_sender
            .send(
                Some(root),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 1,
                    frame_time: 0.0,
                    interval_ms: 200.0,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert!(matches!(
            main_rx.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host.commit(Vec::new());

        // At the moment the frame is submitted, only the 4 visible tiles have
        // been uploaded to the GPU.
        let made_at_draw = frame_rx.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(
            made_at_draw, 4,
            "commit must draw with only the 4 visible tiles rastered"
        );

        // With no further BeginFrames or commits, CompositorRunner's idle loop
        // prepaints the remaining 4 offscreen interest-rect tiles automatically.
        let start = Instant::now();
        while gpu.made() < 8 {
            assert!(
                start.elapsed() < TIMEOUT,
                "idle CompositorRunner must prepaint remaining offscreen tiles (got {})",
                gpu.made()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(gpu.made(), 8);

        drop(host);
        assert!(handle.shutdown());
    }

    /// A 250x640 layer of dots: four 64px tiles across, every one of more
    /// than one color (16 KiB each); a 249x124 viewport shows rows 0 and 1
    /// of them, and the interest rect reaches rows 0 to 5.
    fn dotted_layer() -> PictureLayer {
        let mut list = DisplayItemList::new();
        for y in (0..20).map(|i| i as f32 * 32.0 + 1.0) {
            for x in (0..8).map(|i| i as f32 * 32.0 + 1.0) {
                list.push_op(PaintOp::DrawRect {
                    rect: RectF::new(x, y, 1.0, 1.0),
                    flags: PaintFlags::fill(Color::BLACK),
                });
            }
        }
        list.finalize();
        PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(250.0, 640.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        }
    }

    /// Two local roots of a process share its tile memory, the visible
    /// tiles first: the second's visible tiles all come though the first
    /// prepainted, while idle, up to the limit; and the first lets go of
    /// what it prepainted past what that leaves it, idle too.
    #[test]
    fn two_local_roots_share_the_tile_memory_visible_tiles_first() {
        const TILE: u64 = 64 * 64 * 4;
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        // A local root drawn once: its host, its shared images, and how
        // many there were when its frame went.
        let open = |byte| {
            let gpu = Arc::new(FakeGpu::default());
            let (frame_tx, frame_rx) = unbounded::<usize>();
            let on_submit = Arc::clone(&gpu);
            let (main_tx, main_rx) = unbounded();
            let root = token(byte);
            let mut host = LayerTreeHost::new_threaded(
                root,
                LayerTreeSettings {
                    default_tile_size: 64,
                    shared_images: Arc::clone(&gpu.images),
                    wait_for_all_pipeline_stages_before_draw: false,
                    begin_impl_frame_deadline: Some(Duration::from_millis(50)),
                    tile_memory_limit: 16 * TILE,
                    ..LayerTreeSettings::default()
                },
                Box::new(move |_: LocalSurfaceId, _: CompositorFrame| {
                    let _ = frame_tx.send(on_submit.made());
                }),
                &handle,
                move |task| main_tx.send(task).unwrap(),
                unbounded().0.into(),
            );
            host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
            host.set_root_layer(dotted_layer());
            host.set_needs_begin_main_frame(true);
            viz_sender
                .send(
                    Some(root),
                    CompositorMsg::BeginFrame(BeginFrameArgs {
                        sequence: 1,
                        frame_time: 0.0,
                        interval_ms: 200.0,
                        seen_at: ipc::TimeTicks::now(),
                    }),
                )
                .unwrap();
            assert!(matches!(
                main_rx.recv_timeout(TIMEOUT),
                Ok(ToMainThread::BeginMainFrame { .. })
            ));
            host.commit(Vec::new());
            let made_at_draw = frame_rx.recv_timeout(TIMEOUT).unwrap();
            (host, gpu, made_at_draw)
        };
        let until_alive = |gpu: &FakeGpu, alive: usize, what: &str| {
            let start = Instant::now();
            while gpu.alive() != alive {
                assert!(start.elapsed() < TIMEOUT, "{what}: {} alive", gpu.alive());
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let (first, first_gpu, made) = open(1);
        assert_eq!(made, 8, "the first draws its visible tiles");
        until_alive(&first_gpu, 16, "the first prepaints up to the limit");
        let (second, _second_gpu, made) = open(2);
        assert_eq!(made, 8, "the second's visible tiles all come");
        until_alive(&first_gpu, 8, "the first lets its prepaint go");
        drop((first, second));
        assert!(handle.shutdown());
    }

    /// Local roots that lose their context while each waits for a main
    /// frame till its deadline draw at once, their deadlines due together,
    /// and raster their visible tiles again: each takes what those before
    /// it left of the process's tile memory, not all of it. Two of three
    /// fit.
    #[test]
    fn local_roots_drawn_at_one_deadline_share_the_tile_memory() {
        const TILE: u64 = 64 * 64 * 4;
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        // How many of its shared images each had when its frame went.
        let (alive_tx, alive_rx) = unbounded::<usize>();
        let mut roots: Vec<_> = (1..=3)
            .map(|byte| {
                let gpu = Arc::new(FakeGpu::default());
                let on_submit = Arc::clone(&gpu);
                let alive_tx = alive_tx.clone();
                let (main_tx, main_rx) = unbounded();
                let root = token(byte);
                let mut host = LayerTreeHost::new_threaded(
                    root,
                    LayerTreeSettings {
                        default_tile_size: 64,
                        shared_images: Arc::clone(&gpu.images),
                        wait_for_all_pipeline_stages_before_draw: false,
                        // Not to come before the context lost does.
                        begin_impl_frame_deadline: Some(TIMEOUT),
                        tile_memory_limit: 16 * TILE,
                        ..LayerTreeSettings::default()
                    },
                    Box::new(move |_: LocalSurfaceId, _: CompositorFrame| {
                        let _ = alive_tx.send(on_submit.alive());
                    }),
                    &handle,
                    move |task| main_tx.send(task).unwrap(),
                    unbounded().0.into(),
                );
                host.set_viewport_rect_and_scale(
                    Size::new(249, 124),
                    1.0,
                    LocalSurfaceId::default(),
                );
                host.set_root_layer(dotted_layer());
                (root, host, main_rx)
            })
            .collect();
        let begin_frame = |root, sequence| {
            viz_sender
                .send(
                    Some(root),
                    CompositorMsg::BeginFrame(BeginFrameArgs {
                        sequence,
                        frame_time: 0.0,
                        interval_ms: 1000.0 * TIMEOUT.as_secs_f64(),
                        seen_at: ipc::TimeTicks::now(),
                    }),
                )
                .unwrap();
        };
        let main_frame_asked = |main_rx: &crossbeam_channel::Receiver<ToMainThread>| {
            assert!(matches!(
                main_rx.recv_timeout(TIMEOUT),
                Ok(ToMainThread::BeginMainFrame { .. })
            ));
        };
        // Each drawn once.
        for (root, host, main_rx) in &mut roots {
            host.set_needs_begin_main_frame(true);
            begin_frame(*root, 1);
            main_frame_asked(main_rx);
            host.commit(Vec::new());
            alive_rx.recv_timeout(TIMEOUT).unwrap();
        }
        // Each waits for a main frame till its deadline, and loses its
        // tiles.
        for (root, host, main_rx) in &mut roots {
            host.set_needs_begin_main_frame(true);
            begin_frame(*root, 2);
            main_frame_asked(main_rx);
        }
        for (root, _, _) in &roots {
            viz_sender
                .send(Some(*root), CompositorMsg::ContextLost)
                .unwrap();
        }
        let mut alive: Vec<usize> = (0..3)
            .map(|_| alive_rx.recv_timeout(TIMEOUT).unwrap())
            .collect();
        alive.sort_unstable();
        assert_eq!(alive, [0, 8, 8]);
        drop(roots);
        assert!(handle.shutdown());
    }

    /// Hidden, a local root lets go of its tiles at once, its process's for
    /// the others; shown, it rasters them again before it draws.
    #[test]
    fn a_hidden_local_root_lets_its_tiles_go_till_shown() {
        let gpu = Arc::new(FakeGpu::default());
        let (frame_tx, frame_rx) = unbounded::<usize>();
        let on_submit = Arc::clone(&gpu);
        let (main_tx, main_rx) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        let root = token(1);
        let mut host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings {
                default_tile_size: 64,
                shared_images: Arc::clone(&gpu.images),
                wait_for_all_pipeline_stages_before_draw: false,
                begin_impl_frame_deadline: Some(Duration::from_millis(50)),
                ..LayerTreeSettings::default()
            },
            Box::new(move |_: LocalSurfaceId, _: CompositorFrame| {
                let _ = frame_tx.send(on_submit.alive());
            }),
            &handle,
            move |task| main_tx.send(task).unwrap(),
            unbounded().0.into(),
        );
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        host.set_root_layer(dotted_layer());
        host.set_needs_begin_main_frame(true);
        let begin_frame = |sequence| {
            viz_sender
                .send(
                    Some(root),
                    CompositorMsg::BeginFrame(BeginFrameArgs {
                        sequence,
                        frame_time: sequence as f64 * 16.0,
                        interval_ms: 16.0,
                        seen_at: ipc::TimeTicks::now(),
                    }),
                )
                .unwrap();
        };
        begin_frame(1);
        assert!(matches!(
            main_rx.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host.commit(Vec::new());
        assert_eq!(frame_rx.recv_timeout(TIMEOUT).unwrap(), 8);
        host.set_visible(false);
        let start = Instant::now();
        while gpu.alive() != 0 {
            assert!(start.elapsed() < TIMEOUT, "hidden: {} alive", gpu.alive());
            std::thread::sleep(Duration::from_millis(2));
        }
        host.set_visible(true);
        begin_frame(2);
        assert_eq!(
            frame_rx.recv_timeout(TIMEOUT).unwrap(),
            8,
            "shown: its visible tiles are rastered before it draws"
        );
        drop(host);
        assert!(handle.shutdown());
    }

    #[test]
    fn begin_frame_subscription_is_lazy_deduplicates_and_unregisters_on_drop() {
        let (_host, handle, rx) = host();
        let registrar = handle.begin_frame_registrar();
        let root = token(99);

        // A subscription that never needs a frame posts zero compositor tasks.
        let mut idle = registrar.subscribe(root, Box::new(|_, _| {}));
        idle.set_needs(false);
        idle.finish_frame(false);
        drop(idle);
        assert!(posted(&rx).is_empty());

        // Deduplicates unchanged `set_needs`, synchronizes `last_needs` across
        // `finish_frame`, and unregisters automatically on drop.
        let mut active = registrar.subscribe(root, Box::new(|_, _| {}));
        active.set_needs(true);
        active.set_needs(true);
        active.finish_frame(true);
        active.set_needs(true);
        active.finish_frame(false);
        active.set_needs(false);
        active.set_needs(true);
        active.set_needs(false);
        drop(active);
        assert_eq!(
            posted(&rx),
            [
                "Observer::Register",
                "Observer::Done(true)",
                "Observer::Done(false)",
                "Observer::SetNeeds(true)",
                "Observer::SetNeeds(false)",
                "Observer::Unregister",
            ]
        );
    }

    #[test]
    fn begin_frame_observer_early_registration_replays_and_shutdown_drops_late_ops() {
        struct NeedsSink(Sender<bool>);
        impl LayerTreeFrameSink for NeedsSink {
            fn submit_compositor_frame(&mut self, _: LocalSurfaceId, _: CompositorFrame) -> bool {
                true
            }
            fn set_needs_begin_frame(&mut self, needs: bool) {
                let _ = self.0.send(needs);
            }
            fn did_not_produce_frame(&mut self) {}
        }

        let (needs_tx, needs_rx) = unbounded();
        let (tick_tx, tick_rx) = unbounded();
        let (main_tx, main_rx) = unbounded();
        let (viz_sender, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 0).unwrap();
        let registrar = handle.begin_frame_registrar();
        let root = token(77);

        // Subscribe and request a frame before `LayerTreeHost::new_threaded`
        // posts `Initialize` for `root`.
        let mut sub = registrar.subscribe(
            root,
            Box::new(move |args, _| {
                let _ = tick_tx.send(args.sequence);
            }),
        );
        sub.set_needs(true);

        let host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                ..LayerTreeSettings::default()
            },
            Box::new(NeedsSink(needs_tx)),
            &handle,
            move |task| {
                let _ = main_tx.send(task);
            },
            unbounded().0.into(),
        );
        assert_eq!(needs_rx.recv_timeout(TIMEOUT), Ok(true));

        viz_sender
            .send(
                Some(root),
                CompositorMsg::BeginFrame(BeginFrameArgs {
                    sequence: 5,
                    frame_time: 16.0,
                    interval_ms: 16.667,
                    seen_at: ipc::TimeTicks::now(),
                }),
            )
            .unwrap();
        assert_eq!(tick_rx.recv_timeout(TIMEOUT), Ok(5));
        assert!(
            main_rx.try_recv().is_err(),
            "observer-only tick must not post BeginMainFrame"
        );

        // Dropping the host retires `root`; late observer ops and drop must be ignored.
        drop(host);
        sub.finish_frame(true);
        sub.set_needs(false);
        drop(sub);
        assert!(handle.shutdown());
    }

    #[test]
    fn barrier_runs_strictly_after_preceding_shutdown() {
        struct NoopSink;
        impl LayerTreeFrameSink for NoopSink {
            fn submit_compositor_frame(&mut self, _: LocalSurfaceId, _: CompositorFrame) -> bool {
                true
            }
            fn did_not_produce_frame(&mut self) {}
            fn set_needs_begin_frame(&mut self, _: bool) {}
        }

        let (viz_sender, receiver) = channel();
        let handle = CompositorHandle::spawn(receiver, 1, 0).expect("spawn compositor");
        let (to_browser_tx, to_browser_rx) = unbounded();
        let (main_tx, _main_rx) = unbounded();
        let root = token(88);

        let host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                ..LayerTreeSettings::default()
            },
            Box::new(NoopSink),
            &handle,
            move |task| {
                let _ = main_tx.send(task);
            },
            to_browser_tx.into(),
        );
        // Drop host -> posts `Shutdown(root)` before `post_barrier`.
        drop(host);
        let (done_tx, done_rx) = unbounded();
        assert!(handle.post_barrier(move || {
            let _ = done_tx.send(());
        }));
        assert_eq!(done_rx.recv_timeout(TIMEOUT), Ok(()));
        // Any late input event for `root` after Shutdown + Barrier is dropped
        // and never produces an `InputEventAck` on `to_browser`.
        viz_sender
            .send(
                Some(root),
                CompositorMsg::HandleInputEvent(protocol::input::InputEvent::mouse_down(
                    1.0,
                    1.0,
                    protocol::input::MouseButton::Left,
                    protocol::input::Modifiers::NONE,
                )),
            )
            .unwrap();
        let (done2_tx, done2_rx) = unbounded();
        assert!(handle.post_barrier(move || {
            let _ = done2_tx.send(());
        }));
        assert_eq!(done2_rx.recv_timeout(TIMEOUT), Ok(()));
        assert!(to_browser_rx.try_iter().next().is_none());
        assert!(handle.shutdown());
    }

    #[test]
    fn async_image_decode_pool_decodes_visible_and_prepaint_images_on_worker_thread() {
        fn large_png(seed: u8) -> gfx::ImageData {
            let mut pixels = Vec::with_capacity(64 * 64 * 4);
            let mut s = 0x9E37_79B9u32 ^ u32::from(seed);
            for _ in 0..(64 * 64) {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                pixels.extend_from_slice(&[(s >> 24) as u8, (s >> 16) as u8, (s >> 8) as u8, 255]);
            }
            let encoded =
                raster::encode_png(&pixels, Size::new(64, 64), gfx::AlphaType::Opaque).unwrap();
            gfx::ImageData::new(encoded)
        }

        enum SinkEvent {
            Frame(usize),
            DidNotProduce,
            NeedsBeginFrame(bool),
        }
        struct RecordingSink(Sender<SinkEvent>);
        impl LayerTreeFrameSink for RecordingSink {
            fn submit_compositor_frame(
                &mut self,
                _: LocalSurfaceId,
                frame: CompositorFrame,
            ) -> bool {
                let _ = self.0.send(SinkEvent::Frame(frame.resource_list.len()));
                true
            }
            fn did_not_produce_frame(&mut self) {
                let _ = self.0.send(SinkEvent::DidNotProduce);
            }
            fn set_needs_begin_frame(&mut self, needs: bool) {
                let _ = self.0.send(SinkEvent::NeedsBeginFrame(needs));
            }
        }

        let (sink_tx, sink_rx) = unbounded::<SinkEvent>();
        let (main_tx, main_rx) = unbounded::<ToMainThread>();
        let (viz, compositor) = channel();
        let handle = CompositorHandle::spawn(compositor, 1, 2).expect("spawn compositor");
        let decode_pool = handle.image_decode_pool();
        assert!(
            !decode_pool.is_initialized(),
            "ImageDecodePool must stay lazy before any async image arrives"
        );

        let root = token(42);
        let mut host = LayerTreeHost::new_threaded(
            root,
            LayerTreeSettings {
                default_tile_size: 64,
                wait_for_all_pipeline_stages_before_draw: false,
                begin_impl_frame_deadline: Some(crate::DEFAULT_BEGIN_IMPL_FRAME_DEADLINE),
                ..LayerTreeSettings::default()
            },
            Box::new(RecordingSink(sink_tx)),
            &handle,
            move |task| {
                let _ = main_tx.send(task);
            },
            unbounded().0.into(),
        );
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());

        let wait_frame = |seq: &mut u64| -> usize {
            let mut answered = false;
            let mut pending_needs = false;
            loop {
                match sink_rx.recv_timeout(TIMEOUT).expect("compositor response") {
                    SinkEvent::Frame(count) => return count,
                    SinkEvent::DidNotProduce => {
                        answered = true;
                        if pending_needs {
                            pending_needs = false;
                            *seq += 1;
                            viz.send(
                                Some(root),
                                CompositorMsg::BeginFrame(BeginFrameArgs {
                                    sequence: *seq,
                                    frame_time: (*seq as f64) * 16.0,
                                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                                    seen_at: ipc::TimeTicks::now(),
                                }),
                            )
                            .unwrap();
                            answered = false;
                        }
                    }
                    SinkEvent::NeedsBeginFrame(true) => {
                        if answered {
                            *seq += 1;
                            viz.send(
                                Some(root),
                                CompositorMsg::BeginFrame(BeginFrameArgs {
                                    sequence: *seq,
                                    frame_time: (*seq as f64) * 16.0,
                                    interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                                    seen_at: ipc::TimeTicks::now(),
                                }),
                            )
                            .unwrap();
                            answered = false;
                        } else {
                            pending_needs = true;
                        }
                    }
                    SinkEvent::NeedsBeginFrame(false) => {
                        pending_needs = false;
                    }
                }
            }
        };

        // 1. Plain layer without images must not initialize ImageDecodePool.
        let mut seq = 1u64;
        host.set_root_layer(two_tone_layer(100.0, 300.0));
        host.set_needs_begin_main_frame(true);
        viz.send(
            Some(root),
            CompositorMsg::BeginFrame(BeginFrameArgs {
                sequence: seq,
                frame_time: 16.0,
                interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                seen_at: ipc::TimeTicks::now(),
            }),
        )
        .unwrap();
        assert!(matches!(
            main_rx.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host.set_needs_begin_main_frame(false);
        host.commit(Vec::new());
        assert!(wait_frame(&mut seq) > 0);
        // Drain any trailing NeedsBeginFrame(false) from the first frame.
        while sink_rx.try_recv().is_ok() {}
        assert!(
            !decode_pool.is_initialized(),
            "image-free commits must not spawn ImageDecodeWorker threads"
        );

        // 2. Commit with visible + offscreen >= 8 KiB PNGs triggers lazy worker
        //    pool initialization, decodes off the compositor thread, and draws.
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 300.0),
            flags: PaintFlags::fill(Color::WHITE),
        });
        list.push_op(PaintOp::DrawImage {
            image: large_png(1),
            src: None,
            dst: RectF::new(0.0, 0.0, 64.0, 64.0),
            filter: compositor_paint::FilterQuality::Medium,
            flags: None,
        });
        list.push_op(PaintOp::DrawImage {
            image: large_png(2),
            src: None,
            dst: RectF::new(0.0, 140.0, 64.0, 64.0),
            filter: compositor_paint::FilterQuality::Medium,
            flags: None,
        });
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 300.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_needs_begin_main_frame(true);
        seq += 1;
        viz.send(
            Some(root),
            CompositorMsg::BeginFrame(BeginFrameArgs {
                sequence: seq,
                frame_time: (seq as f64) * 16.0,
                interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
                seen_at: ipc::TimeTicks::now(),
            }),
        )
        .unwrap();
        assert!(matches!(
            main_rx.recv_timeout(TIMEOUT),
            Ok(ToMainThread::BeginMainFrame { .. })
        ));
        host.set_needs_begin_main_frame(false);
        host.commit(Vec::new());

        let resources = wait_frame(&mut seq);
        assert!(resources > 0);
        assert!(
            decode_pool.is_initialized(),
            "async image commit must initialize ImageDecodePool"
        );

        // Flush compositor loop with a barrier before shutting down cleanly.
        let (done_tx, done_rx) = unbounded();
        assert!(handle.post_barrier(move || {
            let _ = done_tx.send(());
        }));
        assert_eq!(done_rx.recv_timeout(TIMEOUT), Ok(()));
        drop(host);
        assert!(handle.shutdown());
    }
}
