//! `cc::ProxyImpl`, with the part of `cc::Scheduler` machopo has so far: the impl
//! side of a threaded `LayerTreeHost`, which lives on the compositor thread.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use gfx::PointF;
use protocol::input::InputEvent;
use protocol::viz::BeginFrameArgs;

use protocol::control_channel::BrowserSender;
use protocol::renderer::RendererHostMsg;

use crate::DocumentId;
use crate::begin_frame_observers::{BeginFrameObservers, ObserverOp};
use crate::gpu_raster::GpuRaster;
use crate::image_decode_pool::{DecodeCancelToken, DecodePriority, ImageDecodeScheduler};
use crate::input_handler::{self, EventDisposition};
use crate::layer_tree_host_impl::{CommitState, LayerTreeHostImpl};
use crate::{
    ElementId, Layer, LayerTreeFrameSink, LayerTreeSettings, SwapPromise, Texture, TextureLayer,
};

/// What the compositor thread asks of the main thread. A main frame and
/// an input event each carry what the compositor scrolled since it last
/// handed that over: the main thread applies it first thing, before
/// anything else in the task.
#[derive(Debug, Clone, PartialEq)]
pub enum ToMainThread {
    /// Run a main frame for this `BeginFrame` (`ProxyMain::BeginMainFrame`),
    /// and end it with a commit or an abort.
    BeginMainFrame {
        args: BeginFrameArgs,
        scroll: Option<CompositorScrollDelta>,
    },
    /// An input event the compositor didn't handle itself (Blink's
    /// `InputHandlerProxy` answering `DID_NOT_HANDLE`, which hands it to the
    /// main thread's event queue). `document` is the document of the last
    /// frame drawn, the one the user aimed at; `None` before any.
    /// `attribution` is the frame it is for, as the compositor tells.
    Input {
        event: InputEvent,
        attribution: InputAttribution,
        document: Option<DocumentId>,
        scroll: Option<CompositorScrollDelta>,
        dispatch: InputDispatch,
    },
    /// A tile's raster panicked and the tile was left blank, the `count`th
    /// time for this compositor: for the page's log (as cc tells its
    /// client of a lost context, which Blink writes to the console). Sent
    /// the first time and when the count doubles.
    RasterFailed { message: String, count: u64 },
    /// The compositor overrode the browser cursor (e.g. to the arrow cursor
    /// when hovering an overlay scrollbar) so the main thread updates its
    /// cached cursor and clears stale hover tracking until the next pointer
    /// event returns to page content.
    CursorOverridden(protocol::renderer::CursorType),
}

/// Which frame an input event the compositor hands on is for (Blink's
/// `WebInputEventAttribution`, which `InputHandlerProxy::
/// PerformEventAttribution` makes): what `navigator.scheduling.
/// isInputPending()` tells pages of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputAttribution {
    /// It can't be told (`kUnknown`).
    Unknown,
    /// The frame with the focus (`kFocusedFrame`): a key's.
    FocusedFrame,
    /// The frame whose document is the element (`kTargetedFrame`): a
    /// pointer's, the frame under it; `None` for the drawn document's.
    TargetedFrame(Option<ElementId>),
}

impl InputAttribution {
    /// The attribution of `event` (Blink's `PerformEventAttribution`): a
    /// key's is the focused frame's, a mouse's and a wheel's the frame
    /// under them, as `host_impl` finds it.
    pub(crate) fn of(event: &InputEvent, host_impl: &LayerTreeHostImpl) -> Self {
        match *event {
            InputEvent::Key(_)
            | InputEvent::BubbledKeyScroll { .. }
            | InputEvent::ImePreedit { .. }
            | InputEvent::ImeCommit { .. } => Self::FocusedFrame,
            InputEvent::MouseLeave | InputEvent::BubbledScroll { .. } => Self::Unknown,
            InputEvent::MouseMove { x, y, .. }
            | InputEvent::MouseDown { x, y, .. }
            | InputEvent::MouseUp { x, y, .. }
            | InputEvent::MouseWheel { x, y, .. } => host_impl.frame_attribution(PointF::new(x, y)),
        }
    }
}

/// How the main thread takes an input the compositor hands it (Blink's
/// `WebInputEvent::DispatchType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDispatch {
    /// The main thread handles it and acks it (`kBlocking`); a wheel's
    /// `wheel` event is cancelable only if `cancelable` (it was in the wheel
    /// event handler region), and the main thread scrolls unless it was
    /// canceled.
    Blocking { cancelable: bool },
    /// The compositor handled the wheel (scrolled, acked): the main thread
    /// only dispatches its `wheel` event, not cancelable (cc's
    /// `DID_HANDLE_NON_BLOCKING`, `kListenersNonBlockingPassive`).
    NonBlocking,
}

/// How far the compositor scrolled the viewport and each container, CSS
/// px, in which document (the drawn one: the compositor scrolls no other;
/// cc's `CompositorCommitData`). The main thread applies it only to that
/// document, each part clamped to what it can scroll; a later commit
/// confirms it.
#[derive(Debug, Clone, PartialEq)]
pub struct CompositorScrollDelta {
    pub document: DocumentId,
    pub viewport: PointF,
    /// The containers that moved, by element, in element order.
    pub containers: Vec<(ElementId, PointF)>,
    /// Scrollers whose compositor scroll animation or wheel gesture completed
    /// and are ready for `scrollend` (`ElementId::VIEWPORT` for root viewport).
    pub scrollend_targets: Vec<ElementId>,
}

/// Posts a task to the main thread (Chromium's `ProxyImpl` posts to the
/// main thread's task runner). The compositor can't name the main thread's
/// task type, so whoever starts the compositor thread hands this in.
pub(crate) type PostToMainThread = Box<dyn FnMut(ToMainThread) + Send>;

/// Identifies which asynchronous image decode batch finished so [`ProxyImpl`]
/// can match completion notifications against the current generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeKind {
    PendingCommit,
    Prepaint,
    Checker,
    AnimatedPrefetch,
}

/// Wakes the compositor thread when an asynchronous image decode batch finishes
/// on the worker pool.
pub(crate) type NotifyDecodeDone = Arc<dyn Fn(DecodeKind, u64) + Send + Sync>;

/// Cap on per-scroll/commit attempted prepaint image keys before falling back
/// to synchronous prepaint raster, guaranteeing bounded memory and finite
/// termination under cache pressure.
const MAX_PREPAINT_ATTEMPTED: usize = 4_096;

/// Cap on per-active-tree attempted `CheckerImaging` image keys before falling
/// back to synchronous visible tile raster on scroll.
const MAX_CHECKER_ATTEMPTED: usize = 4_096;

/// A main-frame commit held off `active_tree` while its visible async-eligible
/// images decode on `ImageDecodePool`, and then till the pictures of its canvases that
/// the GPU process draws are sent there (so scrolling and input keep running at
/// 60 fps against `active_tree`).
struct PendingCommit {
    state: Box<CommitState>,
    generation: u64,
    /// The images' decode, if it is what is waited for.
    cancel: Option<DecodeCancelToken>,
}

/// An in-flight low-priority decode batch (`PrepaintChunk` or animated
/// 1-frame lookahead prefetch).
struct PendingDecode {
    generation: u64,
    cancel: DecodeCancelToken,
}

/// An in-flight scroll `CheckerImaging` image decode batch (`Visible` priority).
struct PendingCheckerDecode {
    generation: u64,
    cancel: DecodeCancelToken,
    /// `(image_id, frame_index)` keys recorded into `checker_attempted` when
    /// this batch completes so cache eviction terminates in one round without
    /// poisoning images cancelled while flinging past them.
    keys: Vec<(u64, u32)>,
}

/// `cc::ProxyImpl`: owns the impl side of a threaded `LayerTreeHost` and
/// decides what each of Viz's `BeginFrame`s does.
///
/// With `wait_for_all_pipeline_stages_before_draw` (cc's setting) it waits
/// indefinitely for the main thread: a `BeginFrame` that starts a main frame is
/// answered once the main frame's commit, or its abort, comes back, with the
/// frame drawn from it. Without it, when `begin_impl_frame_deadline` is set and
/// nothing is already waiting to redraw, it waits up to that short deadline in
/// `REGULAR` mode (preempted immediately by compositor scrolls, hide, or
/// context loss) so fast main frames commit on the same `BeginFrame` while slow
/// main threads still leave scrolling unblocked. When a non-sync commit
/// contains uncached visible images eligible for async decoding, it is held in
/// `pending_commit` while worker threads decode into `RasterCache` and
/// activates as soon as the batch finishes; so it is while a canvas that it shows has
/// yet to be recorded for the GPU process to draw.
///
/// Plain methods, no thread: the compositor thread calls one for each task,
/// and tests drive them step by step.
pub(crate) struct ProxyImpl {
    host_impl: LayerTreeHostImpl,
    post_to_main_thread: PostToMainThread,
    /// For the acks of the input handled here (`WidgetInputHandler`'s
    /// callback, which Blink runs from the compositor thread for what it
    /// handled there), so they don't wait for a busy main thread.
    to_browser: BrowserSender,
    /// Off-compositor image decode scheduler (process-wide `ImageDecodePool` in
    /// production; deterministic stub in state-machine unit tests).
    decode_scheduler: Arc<dyn ImageDecodeScheduler>,
    /// Posts `CompositorTask::ImageDecodeFinished` back to the compositor loop.
    notify_decode_done: NotifyDecodeDone,
    /// Monotonic generation tag distinguishing current async decode batches
    /// from cancelled or superseded completions.
    next_decode_generation: SequenceNumber<u64>,
    /// Main-frame commit waiting for visible image decodes, or for canvases' pictures,
    /// before activating.
    pending_commit: Option<PendingCommit>,
    /// It is to be hidden once that is drawn.
    hides_once_drawn: bool,
    /// In-flight offscreen prepaint image decode batch (at most one per local
    /// root).
    pending_prepaint: Option<PendingDecode>,
    /// `(image_id, frame_index)` keys already sent through async prepaint since
    /// the last commit/scroll/hide/context-loss, preventing infinite loops if
    /// `RasterCache` evicts an image under memory pressure.
    prepaint_attempted: HashSet<(u64, u32)>,
    /// In-flight scroll `CheckerImaging` decode batch filling skipped images on
    /// visible tiles.
    pending_checker: Option<PendingCheckerDecode>,
    /// `(image_id, frame_index)` keys whose `CheckerImaging` decode batch has
    /// completed on the current active tree, bounding retries to one round if
    /// `RasterCache` evicts an image under memory pressure.
    checker_attempted: HashSet<(u64, u32)>,
    /// In-flight low-priority 1-frame lookahead decode batch for visible active
    /// animated images (scheduled independently of offscreen prepaint).
    pending_animated_prefetch: Option<PendingDecode>,
    /// The main thread wants main frames (it has animation frame callbacks,
    /// or something changed). The main thread sets and clears it.
    needs_begin_main_frame: bool,
    /// A `BeginMainFrame` went out and neither its commit nor its abort has
    /// come back.
    main_frame_in_flight: bool,
    /// The `BeginFrame` that started the main frame in flight is still
    /// unanswered; Viz sends no other until it is.
    begin_frame_pending: bool,
    /// Whether a `BeginFrame` that starts a main frame waits indefinitely for
    /// its commit before drawing (`LayerTreeSettings`).
    wait_for_all_pipeline_stages_before_draw: bool,
    /// Optional short commit deadline when
    /// `wait_for_all_pipeline_stages_before_draw` is `false` (cc's
    /// `BeginImplFrameDeadlineMode::REGULAR`).
    begin_impl_frame_deadline: Option<Duration>,
    /// Active deadline for the currently pending `BeginFrame`, when waiting in
    /// `REGULAR` mode. Always `None` when `!begin_frame_pending` or when
    /// `wait_for_all_pipeline_stages_before_draw` is `true`.
    commit_deadline: Option<Instant>,
    /// Earliest instant idle prepaint may start after a viewport resize commit
    /// (`None` when prepaint is immediately eligible, e.g. after initial load
    /// or scroll). Prevents continuous 60 Hz drags from uploading throwaway
    /// offscreen tiles in the few milliseconds between consecutive resizes.
    prepaint_not_before: Option<Instant>,
    /// Something was activated, or scrolled, since the last draw.
    needs_redraw: bool,
    /// What the frame sink last told Viz (`SetNeedsBeginFrame`).
    needs_begin_frame: bool,
    /// The tab is shown (the scheduler's visibility).
    visible: bool,
    /// The commit from whose frames on the main thread's documents are
    /// shown, as it last told (`document_committed`): none before it does.
    documents_drawn_from: Option<u64>,
    /// In-process non-main-thread `BeginFrame` observers (dedicated workers)
    /// sharing this local root's VSync cadence.
    begin_frame_observers: BeginFrameObservers,
    /// Whether the compositor last overrode the cursor to `CursorType::Pointer`
    /// while hovering or dragging an overlay scrollbar.
    scrollbar_cursor_active: bool,
}

/// Brief idle pause before starting background prepaint after a viewport resize
/// commit (~4 frames at 60 Hz), so continuous drags do not flood Viz with
/// throwaway offscreen tile uploads while pausing or scrolling still prepaints
/// right away.
const PREPAINT_AFTER_RESIZE_DELAY: Duration = Duration::from_millis(64);

/// Scales a configured `REGULAR` commit deadline cap against the current
/// display `interval_ms` (`min(configured, interval / 2)`), keeping 8 ms at
/// 60 Hz while shrinking automatically on 120 Hz+ displays so a slow main
/// thread cannot burn an entire refresh interval.
pub(crate) fn effective_commit_deadline(configured: Duration, interval_ms: f64) -> Duration {
    if interval_ms.is_finite() && interval_ms > 0.0 {
        let half_interval_secs = (interval_ms * 0.5) / 1000.0;
        if let Ok(half_interval) = Duration::try_from_secs_f64(half_interval_secs) {
            return configured.min(half_interval);
        }
    }
    configured
}

impl ProxyImpl {
    pub(crate) fn new(
        settings: LayerTreeSettings,
        frame_sink: Box<dyn LayerTreeFrameSink>,
        post_to_main_thread: PostToMainThread,
        to_browser: BrowserSender,
        notify_decode_done: NotifyDecodeDone,
    ) -> Self {
        let wait_for_all_pipeline_stages_before_draw =
            settings.wait_for_all_pipeline_stages_before_draw;
        let begin_impl_frame_deadline = settings.begin_impl_frame_deadline;
        let host_impl = LayerTreeHostImpl::new(settings, frame_sink);
        let decode_scheduler: Arc<dyn ImageDecodeScheduler> = host_impl.image_decode_pool();
        Self {
            wait_for_all_pipeline_stages_before_draw,
            begin_impl_frame_deadline,
            commit_deadline: None,
            prepaint_not_before: None,
            host_impl,
            post_to_main_thread,
            to_browser,
            decode_scheduler,
            notify_decode_done,
            next_decode_generation: SequenceNumber::starting_at(1),
            pending_commit: None,
            hides_once_drawn: false,
            pending_prepaint: None,
            prepaint_attempted: HashSet::new(),
            pending_checker: None,
            checker_attempted: HashSet::new(),
            pending_animated_prefetch: None,
            needs_begin_main_frame: false,
            main_frame_in_flight: false,
            begin_frame_pending: false,
            needs_redraw: false,
            needs_begin_frame: false,
            visible: true,
            documents_drawn_from: None,
            begin_frame_observers: BeginFrameObservers::default(),
            scrollbar_cursor_active: false,
        }
    }

    #[cfg(test)]
    fn set_decode_scheduler(
        &mut self,
        decode_scheduler: Arc<dyn ImageDecodeScheduler>,
        notify_decode_done: NotifyDecodeDone,
    ) {
        self.decode_scheduler = decode_scheduler;
        self.notify_decode_done = notify_decode_done;
    }

    fn cancel_pending_prepaint(&mut self) {
        if let Some(pending) = self.pending_prepaint.take() {
            pending.cancel.cancel();
        }
    }

    fn cancel_pending_checker(&mut self) {
        if let Some(pending) = self.pending_checker.take() {
            pending.cancel.cancel();
        }
    }

    fn cancel_pending_animated_prefetch(&mut self) {
        if let Some(pending) = self.pending_animated_prefetch.take() {
            pending.cancel.cancel();
        }
    }

    /// `DidLoseLayerTreeFrameSink`: the GPU was lost and Viz has a new one,
    /// or Viz has no room for this process's images. The tiles on the old
    /// one are rastered again and drawn at the next `BeginFrame`, or, if a
    /// `BeginFrame` waits for a main frame, at once: its deadline comes due
    /// now (cc's `IMMEDIATE` deadline, a task of its own), not here, so that
    /// every local root a context lost goes to has let its tiles go, and
    /// each is told what those drawn before it took, before it rasters.
    pub(crate) fn did_lose_layer_tree_frame_sink(&mut self) {
        self.cancel_decodes_for_tiles();
        // Keep `pending_commit` alive: `RasterCache` is CPU memory unaffected
        // by GPU context loss, and activating after decode restores tiles cleanly.
        self.host_impl.did_lose_layer_tree_frame_sink();
        self.needs_redraw = true;
        if self.commit_deadline.is_some() {
            self.commit_deadline = Some(Instant::now());
        } else if std::mem::take(&mut self.begin_frame_pending) {
            // One that waits for its main frame however long that takes. It
            // may be of a Viz that is gone, and the one in its place sends
            // its own without waiting for this one's answer; one still there
            // sends no other before it.
            self.host_impl.frame_sink().did_not_produce_frame();
        }
        // Its sink may be another's, in a GPU process started again, which
        // was never asked for `BeginFrame`s: it is told again either way
        // (Chromium's new `LayerTreeFrameSink` is asked afresh).
        let needs = self.wants_begin_frame();
        self.needs_begin_frame = needs;
        self.host_impl.frame_sink().set_needs_begin_frame(needs);
    }

    /// The GPU process draws the process's tiles from now on: those there are
    /// are drawn again by it for the next frame, which shows them all at once.
    /// The last frame, of the ones before, is shown till then.
    pub(crate) fn draw_tiles_again(&mut self) {
        if !self.host_impl.release_tile_resources() {
            return;
        }
        self.cancel_decodes_for_tiles();
        self.needs_redraw = true;
        self.update_needs_begin_frame();
    }

    /// The tiles that wait for images are gone: those drawn in their place ask
    /// for what they need, as if none had been asked for.
    fn cancel_decodes_for_tiles(&mut self) {
        self.cancel_pending_prepaint();
        self.prepaint_attempted.clear();
        self.cancel_pending_checker();
        self.checker_attempted.clear();
        self.cancel_pending_animated_prefetch();
    }

    /// Whether the local root is shown.
    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    /// The sink in Viz its frames go to, if Viz's messages for it come
    /// naming it ([`crate::LayerTreeFrameSink::frame_sink_id`]).
    pub(crate) fn frame_sink_id(&mut self) -> Option<protocol::viz::FrameSinkId> {
        self.host_impl.frame_sink().frame_sink_id()
    }

    /// Viz has done with the pixels of the shared image `mailbox`: their
    /// buffer is the pool's again.
    pub(crate) fn shared_image_pixels_returned(&mut self, mailbox: protocol::viz::Mailbox) {
        self.host_impl.shared_image_pixels_returned(mailbox);
    }

    /// A navigation committed a document of the main thread's (the local
    /// root's own, or an in-process child frame's), which frames of the
    /// commit numbered `from_commit` on show.
    pub(crate) fn document_committed(&mut self, from_commit: u64) {
        self.documents_drawn_from = Some(
            self.documents_drawn_from
                .map_or(from_commit, |before| before.max(from_commit)),
        );
    }

    /// Whether a document the main thread has committed isn't drawn yet:
    /// the last frame drawn is of a commit before it, or none was.
    fn document_not_drawn(&self) -> bool {
        self.documents_drawn_from.is_some_and(|from| {
            self.host_impl
                .drawn_commit()
                .is_none_or(|drawn| drawn < from)
        })
    }

    /// `Scheduler::SetVisible`: hidden, it asks for no `BeginFrame`s, and
    /// the input acks waiting for a frame are answered without one; shown
    /// again, it draws what it has at the next one.
    ///
    /// A commit whose canvases are on their way to the GPU process is drawn before it is
    /// hidden ([`Self::draw_canvases_as_they_are`]), and not waited for here, where other
    /// pages are drawn too: it stays shown that long.
    pub(crate) fn set_visible(&mut self, visible: bool, gpu: &mut GpuRaster) {
        let waits_for_canvases = |pending: &PendingCommit| pending.cancel.is_none();
        self.hides_once_drawn =
            !visible && self.pending_commit.as_ref().is_some_and(waits_for_canvases);
        if visible == self.visible || self.hides_once_drawn {
            return;
        }
        if !visible {
            self.draw_canvases_as_they_are(gpu);
        }
        self.visible = visible;
        self.host_impl.set_visible(visible);
        if visible {
            self.needs_redraw = true;
        } else {
            self.cancel_decodes_for_tiles();
            if let Some(pending) = self.pending_commit.take() {
                if let Some(cancel) = pending.cancel {
                    cancel.cancel();
                }
                // Commit and activate without rastering tiles (tile memory
                // limit is zero while hidden) so the main-frame pipeline
                // unlocks and pending input acks break immediately below.
                self.host_impl.commit(*pending.state);
                self.host_impl.activate();
            }
            if self.commit_deadline.take().is_some() {
                self.finish_begin_frame(gpu);
            }
        }
        self.break_input_acks_if_hidden();
        self.update_needs_begin_frame();
    }

    /// Before the tab is hidden, a frame shows what its canvases were drawn as last, if none
    /// does yet: Viz keeps the last frame till the tab is shown again, so the pictures in it
    /// are to be the ones that the canvases keep, not others beside them.
    fn draw_canvases_as_they_are(&mut self, gpu: &mut GpuRaster) {
        if self.needs_redraw && self.host_impl.shows_canvases() {
            self.begin_frame_pending = false;
            self.draw_or_answer(gpu);
        }
    }

    /// A hidden tab draws no frame for an input ack to wait for.
    fn break_input_acks_if_hidden(&mut self) {
        if !self.visible {
            self.host_impl.break_input_acks();
        }
    }

    /// What its tiles hold of its process's tile memory.
    pub(crate) fn tile_memory(&self) -> crate::layer_tree_host_impl::TileMemory {
        self.host_impl.tile_memory()
    }

    /// What the other local roots of its process hold.
    pub(crate) fn set_others_tile_memory(
        &mut self,
        others: crate::layer_tree_host_impl::TileMemory,
    ) {
        self.host_impl.set_others_tile_memory(others);
    }

    /// From the main thread: whether it wants main frames.
    pub(crate) fn set_needs_begin_main_frame(&mut self, needs: bool) {
        self.needs_begin_main_frame = needs;
        self.update_needs_begin_frame();
    }

    /// Applies an in-process `BeginFrame` observer operation and updates
    /// whether this local root asks Viz for `BeginFrame`s.
    pub(crate) fn observer_op(&mut self, op: ObserverOp) {
        self.begin_frame_observers.apply(op);
        self.update_needs_begin_frame();
    }

    /// `OnBeginFrame`: a frame is due. Starts a main frame if the main
    /// thread wants one, or has scrolling to get or confirm, and isn't
    /// still on the last.
    ///
    /// - With `wait_for_all_pipeline_stages_before_draw`, waits indefinitely
    ///   for the started main frame to commit or abort.
    /// - Otherwise, when a new main frame starts, `needs_redraw` is false, and
    ///   `begin_impl_frame_deadline` is configured, enters `REGULAR` mode to
    ///   give a responsive main thread one short window to commit/abort on the
    ///   same `BeginFrame`.
    /// - Otherwise (including when `needs_redraw` is already set, e.g. from a
    ///   compositor scroll or previously activated commit), uses `IMMEDIATE`
    ///   mode and answers Viz now.
    pub(crate) fn begin_frame(&mut self, args: BeginFrameArgs, gpu: &mut GpuRaster) {
        self.begin_frame_at(args, Instant::now(), gpu);
    }

    /// Deterministic counterpart to [`Self::begin_frame`] taking an explicit
    /// `now` timestamp so tests can drive deadlines without sleeping.
    pub(crate) fn begin_frame_at(
        &mut self,
        args: BeginFrameArgs,
        now: Instant,
        gpu: &mut GpuRaster,
    ) {
        debug_assert!(
            !self.begin_frame_pending,
            "Viz sends no BeginFrame before the last is answered"
        );
        if self.host_impl.tick_scroll_animations(now) {
            self.cancel_pending_prepaint();
            self.prepaint_attempted.clear();
            self.needs_redraw = true;
        }
        if self.host_impl.tick_overlay_scrollbars(now) {
            self.needs_redraw = true;
        }
        let wants_main_frame =
            self.needs_begin_main_frame || self.host_impl.scroll_needs_main_frame();
        let starts_main_frame =
            wants_main_frame && !self.main_frame_in_flight && self.pending_commit.is_none();
        if starts_main_frame {
            self.send_begin_main_frame(args);
        }
        self.begin_frame_observers.dispatch(args, now);
        if starts_main_frame && self.wait_for_all_pipeline_stages_before_draw {
            self.begin_frame_pending = true;
            self.commit_deadline = None;
        } else if starts_main_frame
            && !self.needs_redraw
            && let Some(configured) = self.begin_impl_frame_deadline
        {
            let deadline = effective_commit_deadline(configured, args.interval_ms);
            self.begin_frame_pending = true;
            self.commit_deadline = now.checked_add(deadline);
            if self.commit_deadline.is_none() {
                self.finish_begin_frame(gpu);
            }
        } else {
            self.draw_or_answer(gpu);
        }
        self.update_needs_begin_frame();
    }

    /// When the current `REGULAR`-mode `BeginFrame` commit deadline expires, if
    /// any (`CompositorRunner` waits up to the earliest deadline across all
    /// local roots).
    pub(crate) fn commit_deadline(&self) -> Option<Instant> {
        self.commit_deadline
    }

    /// Earliest instant an active phase-less wheel gesture times out to emit
    /// `scrollend` (`CompositorRunner` waits on the earliest deadline across
    /// all local roots).
    pub(crate) fn scrollend_deadline(&self) -> Option<Instant> {
        self.host_impl.scrollend_deadline()
    }

    /// Fires the idle wheel-gesture `scrollend` timeout if due by `now` and
    /// requests a `BeginFrame` so the main thread receives `scrollend_targets`.
    pub(crate) fn on_scrollend_deadline(&mut self, now: Instant) {
        if self.host_impl.on_scrollend_deadline(now) {
            self.update_needs_begin_frame();
        }
    }

    /// Earliest instant an idle visible overlay scrollbar will begin fading
    /// out (`CompositorRunner` waits on the earliest deadline across all local
    /// roots; suppressed while the tab is hidden).
    pub(crate) fn scrollbar_deadline(&self) -> Option<Instant> {
        self.visible
            .then(|| self.host_impl.scrollbar_deadline())
            .flatten()
    }

    /// Fires an elapsed overlay-scrollbar fade delay at `now`, kicking off the
    /// fade-out animation and requesting `BeginFrame`s.
    pub(crate) fn on_scrollbar_deadline(&mut self, now: Instant) {
        if self.host_impl.tick_overlay_scrollbars(now) {
            self.needs_redraw = true;
            self.update_needs_begin_frame();
        }
    }

    /// Synchronizes the default arrow cursor (`CursorType::Pointer`) when the
    /// pointer enters or leaves an overlay scrollbar.
    fn sync_scrollbar_cursor(&mut self) {
        let wants = self.host_impl.scrollbar_wants_default_cursor();
        if wants && !self.scrollbar_cursor_active {
            self.scrollbar_cursor_active = true;
            let cursor = protocol::renderer::CursorType::Pointer;
            if let Err(err) = self.to_browser.send(RendererHostMsg::SetCursor(cursor)) {
                tracing::debug!(?err, "compositor failed to send overlay scrollbar cursor");
            }
            (self.post_to_main_thread)(ToMainThread::CursorOverridden(cursor));
        } else if !wants {
            self.scrollbar_cursor_active = false;
        }
    }

    /// `Scheduler::OnBeginImplFrameDeadline`: the short commit deadline elapsed
    /// before the in-flight main frame committed or aborted. Answers Viz now
    /// while leaving `main_frame_in_flight == true` so subsequent `BeginFrame`s
    /// do not re-enter the deadline wait while the main thread stays busy.
    pub(crate) fn on_begin_frame_deadline(&mut self, gpu: &mut GpuRaster) {
        if self.commit_deadline.take().is_some() {
            self.finish_begin_frame(gpu);
            self.update_needs_begin_frame();
        }
    }

    /// `ScheduledActionSendBeginMainFrame`: asks the main thread for a main
    /// frame, handing it what was scrolled here. The commit or abort that
    /// ends it answers this.
    fn send_begin_main_frame(&mut self, args: BeginFrameArgs) {
        self.main_frame_in_flight = true;
        let scroll = self.host_impl.take_scroll_for_main_frame();
        (self.post_to_main_thread)(ToMainThread::BeginMainFrame { args, scroll });
    }

    /// An input event from the browser. What the compositor handles (the
    /// viewport's scrolling) it acknowledges itself: with the next frame,
    /// which shows the scroll, or at once if nothing moved. The rest goes to
    /// the main thread, tagged with the document of the last frame drawn
    /// (the main thread drops one aimed at a document it no longer shows),
    /// taking along what was scrolled here, so the main thread hit tests
    /// where the user sees things; a commit will have to confirm that.
    pub(crate) fn handle_input_event(&mut self, event: InputEvent, gpu: &mut GpuRaster) {
        self.handle_input_event_at(event, Instant::now(), gpu);
    }

    /// Deterministic counterpart to [`Self::handle_input_event`] taking an
    /// explicit `now` timestamp for testing smooth wheel animations and
    /// `scrollend` gesture timeouts without sleeping.
    pub(crate) fn handle_input_event_at(
        &mut self,
        event: InputEvent,
        now: Instant,
        gpu: &mut GpuRaster,
    ) {
        // A wheel while the main thread shows a document not drawn yet
        // isn't handled with the layers here, the document's before (they
        // would scroll it, or drop the wheel for want of its listeners, as
        // cc's `InputHandlerProxy::HandleMouseWheel` does with its tree):
        // it goes to the main thread, which knows whose it is (a person's
        // was aimed at the page on the screen, and goes nowhere;
        // automation's is the new document's).
        if matches!(
            event,
            InputEvent::MouseWheel { .. }
                | InputEvent::BubbledScroll { .. }
                | InputEvent::MouseMove { .. }
                | InputEvent::MouseDown { .. }
                | InputEvent::MouseUp { .. }
                | InputEvent::MouseLeave
        ) && self.document_not_drawn()
        {
            let cancelable = !matches!(event, InputEvent::BubbledScroll { .. });
            self.post_input(event, InputDispatch::Blocking { cancelable });
            return;
        }
        let outcome = input_handler::handle_input_event(&mut self.host_impl, &event, now);
        self.sync_scrollbar_cursor();
        let disposition = outcome.disposition;
        // A wheel the compositor scrolled or dropped still goes to the page's
        // listeners, if it may have some, which can't cancel it. Bubbled
        // scrolls never dispatch ancestor DOM `wheel` listeners.
        let non_blocking = matches!(event, InputEvent::MouseWheel { .. })
            && !matches!(disposition, EventDisposition::DidNotHandle { .. })
            && self.host_impl.wheel_event_listeners();
        let forwarded = non_blocking.then(|| event.clone());
        match disposition {
            EventDisposition::DidHandle { wheel_outcome } => {
                // Queue the swap promise BEFORE `did_scroll()` because
                // `did_scroll()` may preempt an active REGULAR commit deadline
                // and draw immediately on this call; the ack must travel with
                // that preempted frame.
                let to_browser = self.to_browser.clone();
                self.host_impl
                    .queue_swap_promise(SwapPromise::input_ack(move |frame_token| {
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = to_browser.send(RendererHostMsg::InputEventAck {
                            frame_token,
                            wheel_outcome,
                            key_scroll: None,
                        });
                    }));
                self.break_input_acks_if_hidden();
                self.did_scroll(gpu);
            }
            EventDisposition::DropEvent { wheel_outcome } => {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self.to_browser.send(RendererHostMsg::InputEventAck {
                    frame_token: None,
                    wheel_outcome,
                    key_scroll: None,
                });
                if outcome.visual_changed {
                    self.needs_redraw = true;
                }
                // A zero-delta `WheelPhase::Ended`/`Cancelled` drops the event
                // while still flushing `pending_scrollends` for a main frame,
                // and scrollbar hover changes need a redraw frame.
                self.update_needs_begin_frame();
            }
            EventDisposition::DidNotHandle { cancelable } => {
                self.post_input(event, InputDispatch::Blocking { cancelable });
                if outcome.visual_changed {
                    self.needs_redraw = true;
                    self.update_needs_begin_frame();
                }
            }
        }
        if let Some(event) = forwarded {
            self.post_input(event, InputDispatch::NonBlocking);
        }
    }

    /// Hands `event` to the main thread, aimed at the drawn document, with
    /// the scrolling the main thread hasn't had yet (where the user sees
    /// things). Whether a main frame is wanted doesn't change: what was
    /// unsent now waits for a commit to confirm it, which wants one too.
    fn post_input(&mut self, event: InputEvent, dispatch: InputDispatch) {
        let document = self.host_impl.drawn_document();
        let scroll = self.host_impl.take_scroll_for_input();
        let attribution = InputAttribution::of(&event, &self.host_impl);
        (self.post_to_main_thread)(ToMainThread::Input {
            event,
            attribution,
            document,
            scroll,
            dispatch,
        });
    }

    /// The impl side scrolled the viewport: drawn at the next `BeginFrame` (or
    /// right away by preempting an active `REGULAR` commit deadline), and
    /// handed to the main thread with the next main frame or forwarded input.
    fn did_scroll(&mut self, gpu: &mut GpuRaster) {
        // Offscreen prepaint targets the pre-scroll interest rect; cancel it
        // while keeping any `pending_commit` alive (`SyncedScrollOffset` merges
        // accumulated scroll deltas when the commit activates).
        self.cancel_pending_prepaint();
        self.prepaint_attempted.clear();
        self.needs_redraw = true;
        if self.commit_deadline.take().is_some() {
            self.finish_begin_frame(gpu);
        }
        self.update_needs_begin_frame();
    }

    /// Scrolls the viewport by `delta` (CSS px) as a wheel outside any
    /// container would, without its ack. Whether it moved.
    #[cfg(test)]
    fn scroll_viewport(&mut self, delta: PointF) -> bool {
        if !self.host_impl.scroll_viewport(delta) {
            return false;
        }
        self.did_scroll(&mut GpuRaster::default());
        true
    }

    /// Scrolls from the container that is `element`'s by `delta` (CSS
    /// px), as a wheel over it would, without its ack. Whether anything
    /// moved.
    #[cfg(test)]
    fn scroll_container(&mut self, element: ElementId, delta: PointF) -> bool {
        let Some(node) = self.host_impl.scroll_node_of(element) else {
            return false;
        };
        if !self.host_impl.scroll_from(Some(node), delta).moved {
            return false;
        }
        self.did_scroll(&mut GpuRaster::default());
        true
    }

    /// A main frame's commit: built into the pending tree, rastered and
    /// activated right away, then drawn for the `BeginFrame` it was for. A
    /// commit no `BeginFrame` waits for is drawn at the next.
    pub(crate) fn commit(&mut self, state: CommitState, gpu: &mut GpuRaster) {
        self.commit_at(state, Instant::now(), gpu);
    }

    /// Deterministic counterpart to [`Self::commit`] taking an explicit `now`
    /// timestamp for testing post-resize prepaint deferral without sleeping.
    pub(crate) fn commit_at(&mut self, state: CommitState, now: Instant, gpu: &mut GpuRaster) {
        // What it confirms of the scrolling handed over relies on this.
        debug_assert!(self.main_frame_in_flight, "a commit ends a main frame");
        debug_assert!(
            self.pending_commit.is_none(),
            "no second main frame starts while a pending commit decodes"
        );
        self.main_frame_in_flight = false;
        if !self.wait_for_all_pipeline_stages_before_draw
            && self.visible
            && self.decode_scheduler.is_async()
        {
            let uncached = self.host_impl.collect_uncached_visible_images(&state, gpu);
            if !uncached.is_empty() {
                let generation = self.next_decode_generation.get_next();
                let notify = Arc::clone(&self.notify_decode_done);
                let cancel = self.decode_scheduler.schedule_batch(
                    self.host_impl.raster_cache(),
                    uncached,
                    DecodePriority::Visible,
                    Box::new(move || notify(DecodeKind::PendingCommit, generation)),
                );
                // Cancel stale prepaint/checker/prefetch after scheduling the
                // Visible batch so any shared in-flight image (including a
                // prefetched next animation frame) is promoted or retained
                // rather than dropped.
                self.cancel_decodes_for_tiles();
                self.pending_commit = Some(PendingCommit {
                    state: Box::new(state),
                    generation,
                    cancel: Some(cancel),
                });
                self.update_needs_begin_frame();
                return;
            }
        }
        self.cancel_decodes_for_tiles();
        if let Some(state) = self.unless_canvases_are_to_come(state) {
            self.finish_commit_at(state, now, gpu);
        }
    }

    /// `state`, unless it shows a canvas's picture that another thread has yet to have
    /// sent: then it is held till that is. Where the draw waits for everything there is
    /// nothing to hold it for, nor is there for what isn't drawn now.
    fn unless_canvases_are_to_come(&mut self, state: CommitState) -> Option<CommitState> {
        if self.wait_for_all_pipeline_stages_before_draw || !self.visible {
            return Some(state);
        }
        let generation = self.next_decode_generation.get_next();
        let is_to_come = state.layers.iter().any(|layer| match layer {
            Layer::Texture(TextureLayer {
                texture: Some(Texture::Image { image, .. }),
                ..
            }) => {
                let notify = Arc::clone(&self.notify_decode_done);
                image.when_sent(move || notify(DecodeKind::PendingCommit, generation))
            }
            _ => false,
        });
        if !is_to_come {
            return Some(state);
        }
        self.pending_commit = Some(PendingCommit {
            state: Box::new(state),
            generation,
            cancel: None,
        });
        self.update_needs_begin_frame();
        None
    }

    fn finish_commit_at(&mut self, mut state: CommitState, now: Instant, gpu: &mut GpuRaster) {
        let animated_next_frames = std::mem::take(&mut state.animated_next_frames);
        self.host_impl.commit_at(state, now);
        // A main frame that started before the tab was hidden.
        self.break_input_acks_if_hidden();
        if self.wait_for_all_pipeline_stages_before_draw {
            self.host_impl.prepare_tiles(gpu);
            self.prepaint_not_before = None;
        } else {
            let resized = self.host_impl.is_pending_viewport_resize();
            // Windowed mode activates as soon as visible (`NOW`) tiles finish;
            // offscreen prepaint (`SOON`) runs incrementally in idle slices on
            // `CompositorRunner` so resizes and animations stay within budget.
            self.host_impl.prepare_tiles_visible(gpu);
            self.prepaint_not_before = resized
                .then(|| now.checked_add(PREPAINT_AFTER_RESIZE_DELAY))
                .flatten();
        }
        self.host_impl.activate();
        self.sync_scrollbar_cursor();
        self.needs_redraw = true;
        self.finish_begin_frame(gpu);
        self.update_needs_begin_frame();
        if !self.wait_for_all_pipeline_stages_before_draw
            && self.visible
            && self.decode_scheduler.is_async()
            && !animated_next_frames.is_empty()
        {
            let prefetch = self
                .host_impl
                .collect_animated_prefetch_images(&animated_next_frames, gpu);
            if !prefetch.is_empty() {
                let generation = self.next_decode_generation.get_next();
                let notify = Arc::clone(&self.notify_decode_done);
                let cancel = self.decode_scheduler.schedule_batch(
                    self.host_impl.raster_cache(),
                    prefetch,
                    DecodePriority::Prepaint,
                    Box::new(move || notify(DecodeKind::AnimatedPrefetch, generation)),
                );
                self.cancel_pending_animated_prefetch();
                self.pending_animated_prefetch = Some(PendingDecode { generation, cancel });
            }
        }
    }

    /// Handles completion of an off-compositor image decode batch.
    pub(crate) fn on_image_decode_finished(
        &mut self,
        kind: DecodeKind,
        generation: u64,
        gpu: &mut GpuRaster,
    ) {
        self.on_image_decode_finished_at(kind, generation, Instant::now(), gpu);
    }

    /// Deterministic counterpart to [`Self::on_image_decode_finished`] taking
    /// an explicit `now` timestamp for testing post-resize prepaint deferral.
    pub(crate) fn on_image_decode_finished_at(
        &mut self,
        kind: DecodeKind,
        generation: u64,
        now: Instant,
        gpu: &mut GpuRaster,
    ) {
        match kind {
            DecodeKind::PendingCommit => {
                if self
                    .pending_commit
                    .as_ref()
                    .is_none_or(|pending| pending.generation != generation)
                {
                    return;
                }
                let Some(pending) = self.pending_commit.take() else {
                    return;
                };
                if !self.visible {
                    self.host_impl.commit(*pending.state);
                    self.host_impl.activate();
                    self.break_input_acks_if_hidden();
                    self.update_needs_begin_frame();
                    return;
                }
                if let Some(state) = self.unless_canvases_are_to_come(*pending.state) {
                    self.finish_commit_at(state, now, gpu);
                    if self.hides_once_drawn {
                        self.set_visible(false, gpu);
                    }
                }
            }
            DecodeKind::Prepaint => {
                if self
                    .pending_prepaint
                    .as_ref()
                    .is_none_or(|pending| pending.generation != generation)
                {
                    return;
                }
                self.pending_prepaint = None;
            }
            DecodeKind::Checker => {
                if self
                    .pending_checker
                    .as_ref()
                    .is_none_or(|pending| pending.generation != generation)
                {
                    return;
                }
                let Some(pending) = self.pending_checker.take() else {
                    return;
                };
                for key in pending.keys {
                    self.checker_attempted.insert(key);
                }
                if self.visible && self.host_impl.invalidate_visible_incomplete_tiles() {
                    self.needs_redraw = true;
                    self.update_needs_begin_frame();
                }
            }
            DecodeKind::AnimatedPrefetch => {
                if self
                    .pending_animated_prefetch
                    .as_ref()
                    .is_none_or(|pending| pending.generation != generation)
                {
                    return;
                }
                self.pending_animated_prefetch = None;
            }
        }
    }

    /// Whether this local root has offscreen prepaint (`SOON`) tiles waiting
    /// and is idle enough for `CompositorRunner` to schedule background work
    /// without contending with an active frame.
    pub(crate) fn can_prepaint(&self) -> bool {
        self.visible
            && !self.wait_for_all_pipeline_stages_before_draw
            && !self.begin_frame_pending
            && !self.needs_redraw
            && !self.main_frame_in_flight
            && self.pending_commit.is_none()
            && self.pending_prepaint.is_none()
            && self.pending_checker.is_none()
            && !self.host_impl.has_active_scroll_animations()
            && !self.host_impl.has_active_scrollbar_fade()
            && self.host_impl.needs_prepaint()
    }

    /// Whether background prepaint may run at `now` (respecting any post-resize
    /// idle debounce window).
    pub(crate) fn can_prepaint_at(&self, now: Instant) -> bool {
        self.can_prepaint() && self.prepaint_not_before.is_none_or(|at| at <= now)
    }

    /// Earliest instant this proxy will become eligible to prepaint if it is
    /// currently in its post-resize debounce window.
    pub(crate) fn prepaint_ready_at(&self) -> Option<Instant> {
        self.can_prepaint()
            .then_some(self.prepaint_not_before)
            .flatten()
    }

    /// Rasters one nearest-first chunk of offscreen prepaint tiles on the
    /// active tree (`cc::TileManager` background `SOON` work) and reports any
    /// raster failure to the main thread. When async image decoding is enabled
    /// and the planned chunk contains uncached async-eligible images, defers
    /// rastering and schedules a low-priority `Prepaint` decode batch instead.
    pub(crate) fn prepaint_tiles_chunk(&mut self, gpu: &mut GpuRaster) {
        if !self.can_prepaint() {
            return;
        }
        self.prepaint_not_before = None;
        let max_jobs = self.host_impl.prepaint_chunk_size(gpu);
        let skip_attempted = (self.decode_scheduler.is_async()
            && self.prepaint_attempted.len() < MAX_PREPAINT_ATTEMPTED)
            .then_some(&self.prepaint_attempted);
        let uncached =
            self.host_impl
                .prepare_prepaint_chunk_or_collect_images(max_jobs, skip_attempted, gpu);
        if !uncached.is_empty() {
            for req in &uncached {
                self.prepaint_attempted
                    .insert((req.image.id, req.image.frame_index));
            }
            let generation = self.next_decode_generation.get_next();
            let notify = Arc::clone(&self.notify_decode_done);
            let cancel = self.decode_scheduler.schedule_batch(
                self.host_impl.raster_cache(),
                uncached,
                DecodePriority::Prepaint,
                Box::new(move || notify(DecodeKind::Prepaint, generation)),
            );
            self.pending_prepaint = Some(PendingDecode { generation, cancel });
            return;
        }
        self.tell_raster_failure();
    }

    /// `BeginMainFrameAborted`: the main frame had nothing to commit.
    pub(crate) fn begin_main_frame_aborted(&mut self, gpu: &mut GpuRaster) {
        debug_assert!(self.main_frame_in_flight, "an abort ends a main frame");
        self.main_frame_in_flight = false;
        self.finish_begin_frame(gpu);
        self.update_needs_begin_frame();
    }

    /// Tells the main thread of the tile whose raster failed, if it is
    /// one to tell of: before a frame is drawn, whether the tile was
    /// rastered for it just now or for the commit it shows.
    fn tell_raster_failure(&mut self) {
        if let Some(raster::RasterFailure { message, count }) = self.host_impl.take_raster_failure()
        {
            (self.post_to_main_thread)(ToMainThread::RasterFailed { message, count });
        }
    }

    /// Answers the `BeginFrame` the main frame was for, if it waits.
    fn finish_begin_frame(&mut self, gpu: &mut GpuRaster) {
        self.commit_deadline = None;
        if std::mem::take(&mut self.begin_frame_pending) {
            self.draw_or_answer(gpu);
        }
    }

    /// Answers a `BeginFrame`: with a frame if something new was activated
    /// and there is anything to draw, else `DidNotProduceFrame`.
    fn draw_or_answer(&mut self, gpu: &mut GpuRaster) {
        if std::mem::take(&mut self.needs_redraw) {
            if self.wait_for_all_pipeline_stages_before_draw {
                self.host_impl.prepare_tiles_if_scrolled(gpu);
            } else {
                let checker_attempted = (self.decode_scheduler.is_async()
                    && self.checker_attempted.len() < MAX_CHECKER_ATTEMPTED)
                    .then_some(&self.checker_attempted);
                let retry_incomplete_visible = self.pending_checker.is_none();
                let (scrolled, skipped) = self
                    .host_impl
                    .prepare_tiles_visible_if_scrolled_with_checker(
                        checker_attempted,
                        retry_incomplete_visible,
                        gpu,
                    );
                if scrolled {
                    // Scrolling benefits immediately from prepainting upcoming rows
                    // rather than waiting out a prior resize debounce.
                    self.prepaint_not_before = None;
                }
                if !skipped.is_empty() {
                    let keys: Vec<(u64, u32)> = skipped
                        .iter()
                        .map(|req| (req.image.id, req.image.frame_index))
                        .collect();
                    let generation = self.next_decode_generation.get_next();
                    let notify = Arc::clone(&self.notify_decode_done);
                    let cancel = self.decode_scheduler.schedule_batch(
                        self.host_impl.raster_cache(),
                        skipped,
                        DecodePriority::Visible,
                        Box::new(move || notify(DecodeKind::Checker, generation)),
                    );
                    self.cancel_pending_checker();
                    self.pending_checker = Some(PendingCheckerDecode {
                        generation,
                        cancel,
                        keys,
                    });
                }
            }
            self.tell_raster_failure();
            if self.host_impl.draw_and_submit().is_some() {
                gpu.let_go_of_gone_images();
                return;
            }
        }
        self.host_impl.frame_sink().did_not_produce_frame();
    }

    /// Asks Viz for `BeginFrame`s while shown and the main thread wants
    /// main frames, the main thread has scrolling to get or confirm, or
    /// something waits to be drawn. Sent only when it changes.
    fn update_needs_begin_frame(&mut self) {
        let needs = self.wants_begin_frame();
        if needs != self.needs_begin_frame {
            self.needs_begin_frame = needs;
            self.host_impl.frame_sink().set_needs_begin_frame(needs);
        }
    }

    /// Whether it wants `BeginFrame`s now ([`Self::update_needs_begin_frame`]).
    fn wants_begin_frame(&self) -> bool {
        self.visible
            && (self.needs_begin_main_frame
                || self.host_impl.scroll_needs_main_frame()
                || self.host_impl.has_active_scroll_animations()
                || self.host_impl.has_active_scrollbar_fade()
                || self.needs_redraw
                || self
                    .begin_frame_observers
                    .wants_begin_frame(self.wait_for_all_pipeline_stages_before_draw))
    }
}

impl Drop for ProxyImpl {
    fn drop(&mut self) {
        if let Some(cancel) = self
            .pending_commit
            .take()
            .and_then(|pending| pending.cancel)
        {
            cancel.cancel();
        }
        self.cancel_pending_prepaint();
        self.cancel_pending_checker();
        self.cancel_pending_animated_prefetch();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Step by step, as cc's `LayerTreeTest` does: each test plays the main
    //! thread and Viz, calling the methods the compositor thread's tasks
    //! would, and checks what reached Viz and the main thread.

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
    use gfx::{Color, RectF, Size, SizeF};
    use protocol::gpu_raster::{GpuRasterClientMsg, GpuRasterMsg};
    use protocol::viz::{CompositorFrame, FrameSinkId, LocalSurfaceId};

    use super::*;
    use crate::gpu_raster::tests::Gpu;
    use crate::{
        ClipNode, ClipNodeId, LayerId, LayerProperties, LayerTreeHost, PictureLayer, PropertyTrees,
        ScrollNode, ScrollOffsets, ScrollTreeNode, SwapPromise, TransformNode, TransformNodeId,
    };

    /// What the impl side told Viz.
    #[derive(Debug, Clone, PartialEq)]
    enum ToViz {
        /// `top`: where the topmost tile quad starts, physical px. With
        /// the setup's 64px tiles, a scroll of less than a tile is `-top`.
        /// `clipped_top`: the same for the clipped quads, a container's.
        Frame {
            token: u64,
            resources: Vec<u64>,
            top: f32,
            clipped_top: f32,
        },
        NeedsBeginFrame(bool),
        DidNotProduceFrame,
    }

    /// What Viz was sent, and whether the channel refuses frames (as it
    /// does one too big to send).
    #[derive(Clone, Default)]
    struct Viz(
        Arc<Mutex<Vec<ToViz>>>,
        Arc<AtomicBool>,
        Arc<Mutex<Option<CompositorFrame>>>,
    );

    impl Viz {
        fn take(&self) -> Vec<ToViz> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }

        fn refuse_frames(&self, refuse: bool) {
            self.1.store(refuse, Ordering::Relaxed);
        }

        fn last_frame(&self) -> Option<CompositorFrame> {
            self.2.lock().unwrap().clone()
        }
    }

    impl LayerTreeFrameSink for Viz {
        fn submit_compositor_frame(&mut self, _: LocalSurfaceId, frame: CompositorFrame) -> bool {
            if self.1.load(Ordering::Relaxed) {
                return false;
            }
            let resources = frame.resource_list.iter().map(|r| r.id.0).collect();
            // The topmost of the quads (of those of a clipped layer), where
            // they are drawn.
            let top = |clipped: bool| {
                frame
                    .root_pass()
                    .map(|pass| {
                        pass.quad_list
                            .iter()
                            .filter_map(|q| {
                                let state = pass.shared_quad_state_list[q.shared_quad_state];
                                (!clipped || state.clip_rect.is_some())
                                    .then(|| state.quad_to_target_transform.map_rect(q.rect).y)
                            })
                            .fold(f32::INFINITY, f32::min)
                    })
                    .unwrap_or(f32::INFINITY)
            };
            self.0.lock().unwrap().push(ToViz::Frame {
                token: frame.metadata.frame_token,
                resources,
                top: top(false),
                clipped_top: top(true),
            });
            *self.2.lock().unwrap() = Some(frame);
            true
        }

        fn set_needs_begin_frame(&mut self, needs: bool) {
            self.0.lock().unwrap().push(ToViz::NeedsBeginFrame(needs));
        }

        fn did_not_produce_frame(&mut self) {
            self.0.lock().unwrap().push(ToViz::DidNotProduceFrame);
        }

        fn frame_sink_id(&self) -> Option<FrameSinkId> {
            Some(FrameSinkId {
                client_id: 1,
                sink_id: 1,
            })
        }
    }

    /// The impl side with what `CompositorRunner` lends it, which draws none of
    /// its tiles till it is replaced.
    struct Proxy {
        proxy: ProxyImpl,
        gpu: GpuRaster,
    }

    impl std::ops::Deref for Proxy {
        type Target = ProxyImpl;

        fn deref(&self) -> &ProxyImpl {
            &self.proxy
        }
    }

    impl std::ops::DerefMut for Proxy {
        fn deref_mut(&mut self) -> &mut ProxyImpl {
            &mut self.proxy
        }
    }

    impl Proxy {
        fn set_visible(&mut self, visible: bool) {
            self.proxy.set_visible(visible, &mut self.gpu);
        }

        fn begin_frame(&mut self, args: BeginFrameArgs) {
            self.proxy.begin_frame(args, &mut self.gpu);
        }

        fn begin_frame_at(&mut self, args: BeginFrameArgs, now: Instant) {
            self.proxy.begin_frame_at(args, now, &mut self.gpu);
        }

        fn on_begin_frame_deadline(&mut self) {
            self.proxy.on_begin_frame_deadline(&mut self.gpu);
        }

        fn handle_input_event(&mut self, event: InputEvent) {
            self.proxy.handle_input_event(event, &mut self.gpu);
        }

        fn handle_input_event_at(&mut self, event: InputEvent, now: Instant) {
            self.proxy.handle_input_event_at(event, now, &mut self.gpu);
        }

        fn commit(&mut self, state: CommitState) {
            self.proxy.commit(state, &mut self.gpu);
        }

        fn commit_at(&mut self, state: CommitState, now: Instant) {
            self.proxy.commit_at(state, now, &mut self.gpu);
        }

        fn begin_main_frame_aborted(&mut self) {
            self.proxy.begin_main_frame_aborted(&mut self.gpu);
        }

        fn on_image_decode_finished_at(&mut self, kind: DecodeKind, generation: u64, now: Instant) {
            self.proxy
                .on_image_decode_finished_at(kind, generation, now, &mut self.gpu);
        }

        fn prepaint_tiles_chunk(&mut self) {
            self.proxy.prepaint_tiles_chunk(&mut self.gpu);
        }
    }

    /// The impl side, Viz's view of it, what it posted to the main thread,
    /// and a main-thread host whose commits feed it: a 100x100 viewport
    /// over a 100x300 layer of 64px tiles.
    struct Setup {
        proxy: Proxy,
        viz: Viz,
        to_main: Arc<Mutex<Vec<ToMainThread>>>,
        /// What the impl side told the browser: its own acks.
        to_browser: crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
        host: LayerTreeHost<()>,
    }

    fn setup() -> Setup {
        setup_drawing(true)
    }

    /// `setup()`, drawing each `BeginFrame` once its main frame commits
    /// (`wait`), or at once.
    fn setup_drawing(wait: bool) -> Setup {
        setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: wait,
            ..LayerTreeSettings::default()
        })
    }

    fn setup_with_settings(settings: LayerTreeSettings) -> Setup {
        let viz = Viz::default();
        let to_main = Arc::new(Mutex::new(Vec::new()));
        let posted = to_main.clone();
        let (acks, to_browser) = crossbeam_channel::unbounded();
        let proxy = ProxyImpl::new(
            settings,
            Box::new(viz.clone()),
            Box::new(move |task| posted.lock().unwrap().push(task)),
            acks.into(),
            Arc::new(|_, _| {}),
        );
        let mut host = LayerTreeHost::with_proxy(());
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host.set_root_layer(layer(display_list(Color::rgb(255, 0, 0))));
        Setup {
            proxy: Proxy {
                proxy,
                gpu: GpuRaster::default(),
            },
            viz,
            to_main,
            to_browser,
            host,
        }
    }

    /// 100x300 of `color`, with a dot a pixel into every 32 px so no tile
    /// is of one color: tiles are rastered and kept as resources.
    fn display_list(color: Color) -> Arc<DisplayItemList> {
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 300.0),
            flags: PaintFlags::fill(color),
        });
        for y in (0..10).map(|i| i as f32 * 32.0 + 1.0) {
            for x in (0..4).map(|i| i as f32 * 32.0 + 1.0) {
                list.push_op(PaintOp::DrawRect {
                    rect: RectF::new(x, y, 1.0, 1.0),
                    flags: PaintFlags::fill(Color::BLACK),
                });
            }
        }
        list.finalize();
        Arc::new(list)
    }

    fn layer(display_list: Arc<DisplayItemList>) -> PictureLayer {
        PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 300.0),
            display_list,
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        }
    }

    use protocol::viz::DEFAULT_BEGIN_FRAME_INTERVAL_MS;

    fn args(sequence: u64) -> BeginFrameArgs {
        thread_local! {
            // The same each time: what comes of them is compared with them.
            static SEEN_AT: ipc::TimeTicks = ipc::TimeTicks::now();
        }
        BeginFrameArgs {
            sequence,
            frame_time: sequence as f64 * 16.0,
            interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
            seen_at: SEEN_AT.with(|seen_at| *seen_at),
        }
    }

    fn main_frame(sequence: u64) -> ToMainThread {
        ToMainThread::BeginMainFrame {
            args: args(sequence),
            scroll: None,
        }
    }

    /// A main frame no `BeginFrame` waits for, and its commit, as the mode
    /// that doesn't wait for the main thread will have them: nothing draws
    /// it until the next `BeginFrame`.
    fn commit_unwaited(s: &mut Setup, promises: Vec<SwapPromise>) {
        s.proxy.send_begin_main_frame(args(0));
        s.proxy.commit(commit(&mut s.host, promises));
    }

    /// The host's next commit, carrying `promises`.
    fn commit(host: &mut LayerTreeHost<()>, promises: Vec<SwapPromise>) -> CommitState {
        let mut state = host.take_commit_state().expect("something to commit");
        state.swap_promises = promises;
        state
    }

    /// A promise, and what it was called with.
    fn promise() -> (SwapPromise, Arc<Mutex<Vec<Option<u64>>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = calls.clone();
        let promise = SwapPromise::new(move |token| record.lock().unwrap().push(token));
        (promise, calls)
    }

    /// An input ack's promise, and what it was called with.
    fn input_ack_promise() -> (SwapPromise, Arc<Mutex<Vec<Option<u64>>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = calls.clone();
        let promise = SwapPromise::input_ack(move |token| record.lock().unwrap().push(token));
        (promise, calls)
    }

    fn frame_resources(sent: &[ToViz]) -> Vec<u64> {
        match sent.iter().find(|s| matches!(s, ToViz::Frame { .. })) {
            Some(ToViz::Frame { resources, .. }) => resources.clone(),
            _ => panic!("no frame in {sent:?}"),
        }
    }

    #[test]
    fn a_begin_frame_with_nothing_to_do_is_answered_at_once() {
        let mut s = setup();
        s.proxy.begin_frame(args(0));
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
        assert!(s.to_main.lock().unwrap().is_empty());
    }

    #[test]
    fn a_main_frame_is_drawn_for_its_begin_frame_once_it_commits() {
        let mut s = setup();
        s.proxy.set_needs_begin_main_frame(true);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);

        s.proxy.begin_frame(args(1));
        assert_eq!(*s.to_main.lock().unwrap(), [main_frame(1)]);
        assert_eq!(s.viz.take(), [], "Viz waits for the main frame");

        let (promise, calls) = promise();
        s.proxy.commit(commit(&mut s.host, vec![promise]));
        let sent = s.viz.take();
        let [
            ToViz::Frame {
                token, resources, ..
            },
        ] = &sent[..]
        else {
            panic!("expected one frame, got {sent:?}");
        };
        assert!(!resources.is_empty(), "the visible tiles were rastered");
        assert_eq!(*calls.lock().unwrap(), [Some(*token)]);
    }

    /// A frame the channel refuses isn't drawn: the `BeginFrame` is
    /// answered without one, its promises hear of no frame, and input
    /// still goes to the document the user sees. The next frame that gets
    /// there is drawn as usual.
    #[test]
    fn a_frame_viz_cant_be_sent_answers_with_no_frame_and_isnt_drawn() {
        let mut s = setup();
        s.host.set_document_id(DocumentId(1));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.viz.take();
        s.viz.refuse_frames(true);
        let (refused, calls) = promise();
        s.proxy.commit(commit(&mut s.host, vec![refused]));
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
        assert_eq!(*calls.lock().unwrap(), [None]);
        assert_eq!(s.proxy.host_impl.drawn_document(), None);
        assert_eq!(s.proxy.host_impl.drawn_commit(), None);

        s.viz.refuse_frames(false);
        s.host.set_document_id(DocumentId(2));
        let (drawn, calls) = promise();
        s.proxy.begin_frame(args(2));
        s.proxy.commit(commit(&mut s.host, vec![drawn]));
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) =
            sent.iter().find(|t| matches!(t, ToViz::Frame { .. }))
        else {
            panic!("the next frame is drawn: {sent:?}");
        };
        assert_eq!(*calls.lock().unwrap(), [Some(*token)]);
        assert_eq!(s.proxy.host_impl.drawn_document(), Some(DocumentId(2)));
    }

    /// Losing the GPU asks Viz for a `BeginFrame`, which draws the tiles
    /// rastered again, as new resources, with no main frame.
    #[test]
    fn losing_the_gpu_draws_the_tiles_again_at_the_next_begin_frame() {
        let mut s = setup();
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        let resources_of = |sent: Vec<ToViz>| {
            sent.into_iter()
                .find_map(|to_viz| match to_viz {
                    ToViz::Frame { resources, .. } => Some(resources),
                    _ => None,
                })
                .expect("a frame")
        };
        let before = resources_of(s.viz.take());

        s.proxy.did_lose_layer_tree_frame_sink();
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy.begin_frame(args(2));
        let after = resources_of(s.viz.take());
        assert_eq!(after.len(), before.len());
        assert!(
            after.iter().all(|id| !before.contains(id)),
            "{before:?} {after:?}"
        );
        assert_eq!(*s.to_main.lock().unwrap(), [main_frame(1)]);
    }

    /// A hidden tab's compositor asks for no `BeginFrame`s, whatever the
    /// main thread wants; shown again, it draws what it has.
    #[test]
    fn a_hidden_compositor_asks_for_no_begin_frames() {
        let mut s = drawn();
        s.proxy.set_visible(false);
        s.proxy.set_needs_begin_main_frame(true);
        assert_eq!(s.viz.take(), [], "hidden");
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.set_visible(true);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)], "shown");
        s.proxy.begin_frame(args(2));
        assert!(
            matches!(s.viz.take().first(), Some(ToViz::Frame { .. })),
            "drawn again"
        );
        // Hidden while it asks: it stops.
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();
        s.proxy.set_visible(false);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(false)]);
    }

    /// Hiding a tab answers the input acks waiting for a frame at once,
    /// without one: a hidden tab draws none. The other promises wait for
    /// the frame drawn once it is shown again.
    #[test]
    fn hiding_answers_only_the_input_acks_waiting_for_a_frame() {
        let mut s = drawn();
        let (input, input_calls) = input_ack_promise();
        let (other, other_calls) = promise();
        s.host.set_needs_commit();
        commit_unwaited(&mut s, vec![input, other]);
        s.proxy.set_visible(false);
        assert_eq!(*input_calls.lock().unwrap(), [None]);
        assert_eq!(*other_calls.lock().unwrap(), [], "waits for a frame");

        s.proxy.set_visible(true);
        s.viz.take();
        s.proxy.begin_frame(args(2));
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) = sent.first() else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(*other_calls.lock().unwrap(), [Some(*token)]);
        assert_eq!(*input_calls.lock().unwrap(), [None], "answered once");
    }

    /// A main frame that started before the tab was hidden commits after:
    /// its input acks are answered at once too.
    #[test]
    fn input_acks_committed_while_hidden_are_answered_at_once() {
        let mut s = drawn();
        let (input, input_calls) = input_ack_promise();
        let (other, other_calls) = promise();
        s.host.set_needs_commit();
        s.proxy.send_begin_main_frame(args(2));
        s.proxy.set_visible(false);
        s.proxy.commit(commit(&mut s.host, vec![input, other]));
        assert_eq!(*input_calls.lock().unwrap(), [None]);
        assert_eq!(*other_calls.lock().unwrap(), []);
    }

    #[test]
    fn the_next_begin_frame_starts_the_next_main_frame() {
        let mut s = setup();
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.begin_frame(args(2));
        assert_eq!(*s.to_main.lock().unwrap(), [main_frame(1), main_frame(2)]);
    }

    #[test]
    fn an_aborted_main_frame_answers_with_no_frame() {
        let mut s = setup();
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.viz.take();
        s.proxy.begin_main_frame_aborted();
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
    }

    #[test]
    fn nothing_to_draw_answers_with_no_frame_and_tells_the_promises() {
        let mut s = setup();
        s.host
            .set_viewport_rect_and_scale(Size::new(0, 0), 1.0, LocalSurfaceId::default());
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.viz.take();
        let (promise, calls) = promise();
        s.proxy.commit(commit(&mut s.host, vec![promise]));
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
        assert_eq!(*calls.lock().unwrap(), [None]);
    }

    #[test]
    fn a_commit_overtaken_before_it_is_drawn_hands_its_promises_on() {
        let mut s = setup();
        // Two commits with no BeginFrame waiting: neither is drawn yet.
        let (first, first_calls) = promise();
        commit_unwaited(&mut s, vec![first]);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 0, 255))));
        let (second, second_calls) = promise();
        commit_unwaited(&mut s, vec![second]);
        assert_eq!(s.viz.take(), []);
        assert!(first_calls.lock().unwrap().is_empty());

        // The next frame shows both.
        s.proxy.begin_frame(args(1));
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) = sent.first() else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(*first_calls.lock().unwrap(), [Some(*token)]);
        assert_eq!(*second_calls.lock().unwrap(), [Some(*token)]);
        assert_eq!(sent[1..], [ToViz::NeedsBeginFrame(false)]);
    }

    /// What rides on a commit is answered in the order the commits came,
    /// within a frame and across frames. The renderer's visual states
    /// (and `ReftestWaitEnded`) ride on commits, so an older one's answer
    /// never reaches the browser after a newer one's.
    #[test]
    fn promises_are_answered_in_the_order_their_commits_came() {
        let mut s = setup();
        let order = Arc::new(Mutex::new(Vec::new()));
        let named = |name: &'static str| {
            let order = order.clone();
            SwapPromise::new(move |_| order.lock().unwrap().push(name))
        };
        // Two commits drawn by one frame.
        commit_unwaited(&mut s, vec![named("first")]);
        s.host.set_needs_commit();
        commit_unwaited(&mut s, vec![named("second")]);
        s.proxy.begin_frame(args(1));
        // A third, in the next.
        s.host.set_needs_commit();
        commit_unwaited(&mut s, vec![named("third")]);
        s.proxy.begin_frame(args(2));
        assert_eq!(*order.lock().unwrap(), ["first", "second", "third"]);
    }

    #[test]
    fn an_unchanged_display_list_keeps_its_tiles() {
        let mut s = setup();
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(1));
        let first = frame_resources(&s.viz.take());

        // Only the viewport moved: the same display list, the same tiles.
        s.host.set_root_scroll_offset(gfx::PointF::new(0.0, 10.0));
        s.host.set_needs_commit();
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(2));
        let scrolled = frame_resources(&s.viz.take());
        assert!(
            scrolled.iter().all(|id| first.contains(id)),
            "{first:?} {scrolled:?}"
        );

        // A new display list is rastered again.
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 0, 255))));
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(3));
        let repainted = frame_resources(&s.viz.take());
        assert!(
            repainted.iter().all(|id| !first.contains(id)),
            "{first:?} {repainted:?}"
        );
    }

    #[test]
    fn the_same_display_list_at_another_scale_is_rastered_again() {
        let mut s = setup();
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(1));
        let first = frame_resources(&s.viz.take());

        s.host
            .set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(2));
        let scaled = frame_resources(&s.viz.take());
        assert!(
            scaled.iter().all(|id| !first.contains(id)),
            "{first:?} {scaled:?}"
        );
    }

    #[test]
    fn the_same_display_list_rastered_differently_is_rastered_again() {
        let mut s = setup();
        let list = display_list(Color::rgb(255, 0, 0));
        s.host.set_root_layer(layer(list.clone()));
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(1));
        let mut last = frame_resources(&s.viz.take());

        let other_background = PictureLayer {
            background_color: Color::BLACK,
            ..layer(list.clone())
        };
        // Only the bounds differ from the layer before it.
        let other_bounds = PictureLayer {
            bounds: SizeF::new(100.0, 400.0),
            ..other_background.clone()
        };
        for (sequence, changed) in [(2, other_background), (3, other_bounds)] {
            s.host.set_root_layer(changed);
            commit_unwaited(&mut s, Vec::new());
            s.proxy.begin_frame(args(sequence));
            let now = frame_resources(&s.viz.take());
            assert!(now.iter().all(|id| !last.contains(id)), "{last:?} {now:?}");
            last = now;
        }
    }

    #[test]
    fn input_is_aimed_at_the_document_last_drawn() {
        let mut s = setup();
        let click = || {
            InputEvent::mouse_down(
                1.0,
                2.0,
                protocol::input::MouseButton::Left,
                protocol::input::Modifiers::NONE,
            )
        };
        let input = |document| ToMainThread::Input {
            event: click(),
            attribution: InputAttribution::TargetedFrame(None),
            document,
            scroll: None,
            dispatch: InputDispatch::Blocking { cancelable: true },
        };

        s.proxy.handle_input_event(click());
        assert_eq!(
            s.to_main.lock().unwrap().pop(),
            Some(input(None)),
            "nothing drawn yet"
        );

        s.host.set_document_id(DocumentId(1));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.to_main.lock().unwrap().clear();
        s.proxy.handle_input_event(click());
        assert_eq!(
            s.to_main.lock().unwrap().pop(),
            Some(input(Some(DocumentId(1))))
        );

        // The next document is committed and activated, but no frame shows
        // it yet: the user still sees the first.
        s.host.set_document_id(DocumentId(2));
        commit_unwaited(&mut s, Vec::new());
        s.proxy.handle_input_event(click());
        assert_eq!(
            s.to_main.lock().unwrap().pop(),
            Some(input(Some(DocumentId(1))))
        );

        s.proxy.begin_frame(args(2));
        let sent = s.viz.take();
        assert!(
            sent.iter().any(|t| matches!(t, ToViz::Frame { .. })),
            "the next document is drawn: {sent:?}"
        );
        s.proxy.handle_input_event(click());
        assert_eq!(
            s.to_main.lock().unwrap().pop(),
            Some(input(Some(DocumentId(2))))
        );
    }

    #[test]
    fn begin_frames_are_asked_for_while_main_frames_or_a_draw_are_wanted() {
        let mut s = setup();
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.set_needs_begin_main_frame(false);
        assert_eq!(
            s.viz.take(),
            [ToViz::NeedsBeginFrame(true), ToViz::NeedsBeginFrame(false)],
            "sent only when it changes"
        );

        // A commit drawn at no BeginFrame yet asks for one, and stops
        // asking once drawn.
        commit_unwaited(&mut s, Vec::new());
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy.begin_frame(args(1));
        let sent = s.viz.take();
        assert!(matches!(sent[0], ToViz::Frame { .. }), "{sent:?}");
        assert_eq!(sent[1..], [ToViz::NeedsBeginFrame(false)]);
    }

    // Scrolling on the impl side, step by step, as cc's
    // `LayerTreeHostScrollTest` does: the main thread's end is played by
    // the test, which applies what a main frame hands it and commits.

    /// The setup's page as a scroller: 100x100 over 100x300, so 200 to
    /// scroll down.
    fn viewport_node() -> ScrollNode {
        ScrollNode {
            container_bounds: SizeF::new(100.0, 100.0),
            bounds: SizeF::new(100.0, 300.0),
            user_scrollable_horizontal: true,
            user_scrollable_vertical: true,
            overscroll_behavior: crate::OverscrollBehavior::AUTO,
        }
    }

    /// `setup()` with the first frame drawn: document 1, scrollable, at the
    /// top; what reached Viz and the main thread so far cleared.
    fn drawn() -> Setup {
        let mut s = setup();
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.to_main.lock().unwrap().clear();
        s
    }

    fn down(y: f32) -> gfx::PointF {
        gfx::PointF::new(0.0, y)
    }

    /// What the main thread is handed: `y` scrolled in document 1.
    fn handed(y: f32) -> Option<CompositorScrollDelta> {
        Some(CompositorScrollDelta {
            document: DocumentId(1),
            viewport: down(y),
            containers: Vec::new(),
            scrollend_targets: Vec::new(),
        })
    }

    fn last_to_main(s: &Setup) -> ToMainThread {
        s.to_main.lock().unwrap().last().cloned().expect("a task")
    }

    /// The main thread ends its main frame at `y` (what it got applied,
    /// and whatever it scrolled itself), committing even if nothing else
    /// changed, as it does whenever it was handed scrolling.
    fn main_commits_at(s: &mut Setup, y: f32) {
        s.host.set_root_scroll_offset(down(y));
        s.host.set_needs_commit();
        s.proxy.commit(commit(&mut s.host, Vec::new()));
    }

    /// The viewport's offset on the impl side now, CSS px.
    fn offset(s: &Setup) -> f32 {
        s.proxy.host_impl.scroll_offset().y
    }

    fn frame_top(sent: &[ToViz]) -> f32 {
        match sent.iter().find(|t| matches!(t, ToViz::Frame { .. })) {
            Some(ToViz::Frame { top, .. }) => *top,
            _ => panic!("no frame in {sent:?}"),
        }
    }

    #[test]
    fn an_impl_scroll_is_handed_to_the_main_thread_and_drawn_with_its_commit() {
        let mut s = drawn();
        assert!(s.proxy.scroll_viewport(down(50.0)));
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy.begin_frame(args(2));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(2),
                scroll: handed(50.0),
            }
        );
        assert_eq!(s.viz.take(), [], "Viz waits for the main frame");
        main_commits_at(&mut s, 50.0);
        let sent = s.viz.take();
        assert_eq!(frame_top(&sent), -50.0);
        assert_eq!(
            sent.last(),
            Some(&ToViz::NeedsBeginFrame(false)),
            "nothing left to hand over"
        );
    }

    #[test]
    fn what_is_scrolled_before_the_commit_comes_stays_on_top_of_it() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(30.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_viewport(down(20.0));
        main_commits_at(&mut s, 30.0);
        assert_eq!(frame_top(&s.viz.take()), -50.0);
        assert!(
            s.proxy.needs_begin_frame,
            "drawn, but the 20 is still to hand over"
        );
        s.proxy.begin_frame(args(3));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(3),
                scroll: handed(20.0),
            }
        );
    }

    /// The main thread works through its queue in order, so input
    /// forwarded after a `BeginMainFrame` is handled after that main
    /// frame's commit: the commit doesn't have what the input took along.
    #[test]
    fn a_commit_doesnt_take_back_what_input_after_its_main_frame_took_along() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(50.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_viewport(down(30.0));
        let click = || {
            InputEvent::mouse_down(
                1.0,
                2.0,
                protocol::input::MouseButton::Left,
                protocol::input::Modifiers::NONE,
            )
        };
        s.proxy.handle_input_event(click());
        assert_eq!(
            last_to_main(&s),
            ToMainThread::Input {
                event: click(),
                attribution: InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(1)),
                scroll: handed(30.0),
                dispatch: InputDispatch::Blocking { cancelable: true },
            }
        );
        main_commits_at(&mut s, 50.0);
        // Rows of 64px tiles start 62 apart (less their borders), after
        // the first's 63: the row at 63 is 17 above 80.
        assert_eq!(frame_top(&s.viz.take()), -17.0, "80: 63 + 17, no jump back");
        assert_eq!(offset(&s), 80.0);
        assert!(
            s.proxy.needs_begin_frame,
            "drawn, but a main frame still has to confirm the 30"
        );
        // The next main frame confirms the 30, though it hands nothing.
        s.proxy.begin_frame(args(3));
        assert_eq!(last_to_main(&s), main_frame(3));
        main_commits_at(&mut s, 80.0);
        assert_eq!(offset(&s), 80.0);
        assert!(!s.proxy.needs_begin_frame, "nothing left to hand over");
    }

    #[test]
    fn an_aborted_main_frame_draws_the_scroll_and_its_next_commit_confirms_it() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(50.0));
        s.proxy.begin_frame(args(2));
        // Rendering is blocked: the main thread applied the 50, didn't
        // commit.
        s.proxy.begin_main_frame_aborted();
        let sent = s.viz.take();
        assert_eq!(frame_top(&sent), -50.0);
        assert_eq!(
            sent.last(),
            Some(&ToViz::NeedsBeginFrame(false)),
            "the main thread has it: no more main frames for it"
        );
        // Its next main frame commits it, once.
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(3));
        main_commits_at(&mut s, 50.0);
        assert_eq!(offset(&s), 50.0);
    }

    #[test]
    fn the_main_threads_own_scroll_and_the_impl_sides_add_up() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(20.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_viewport(down(10.0));
        // A `#fragment` moved the viewport to 150 on the main thread.
        main_commits_at(&mut s, 150.0);
        assert_eq!(offset(&s), 160.0);
    }

    #[test]
    fn a_commit_clamps_what_main_hasnt_applied_to_its_smaller_page() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(100.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_viewport(down(60.0));
        s.proxy.handle_input_event(InputEvent::mouse_move(0.0, 0.0));
        // The page shrank to 220 high: 120 to scroll.
        s.host.set_viewport_scroll_node(Some(ScrollNode {
            bounds: SizeF::new(100.0, 220.0),
            ..viewport_node()
        }));
        main_commits_at(&mut s, 100.0);
        assert_eq!(offset(&s), 120.0);
        let resources = frame_resources(&s.viz.take());
        assert!(!resources.is_empty());
    }

    #[test]
    fn another_document_drops_what_was_scrolled_in_the_last() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(50.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_viewport(down(30.0));
        // The main thread went on to document 2: it ignored the 50.
        s.host.set_document_id(DocumentId(2));
        main_commits_at(&mut s, 0.0);
        assert_eq!(offset(&s), 0.0);
        assert_eq!(s.viz.take().last(), Some(&ToViz::NeedsBeginFrame(false)));
    }

    #[test]
    fn only_the_document_the_user_sees_scrolls() {
        let mut s = setup();
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        assert!(!s.proxy.scroll_viewport(down(10.0)), "nothing committed");
        // Committed with nothing to draw it in.
        s.host
            .set_viewport_rect_and_scale(Size::new(0, 0), 1.0, LocalSurfaceId::default());
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        assert!(!s.proxy.scroll_viewport(down(10.0)), "nothing drawn");

        let mut s = drawn();
        s.host.set_document_id(DocumentId(2));
        commit_unwaited(&mut s, Vec::new());
        assert!(
            !s.proxy.scroll_viewport(down(10.0)),
            "document 2 is active, document 1 still shows"
        );
        s.proxy.begin_frame(args(2));
        assert!(s.proxy.scroll_viewport(down(10.0)));
    }

    #[test]
    fn a_viewport_the_user_cant_scroll_doesnt_move() {
        let mut s = setup();
        s.host.set_viewport_scroll_node(Some(ScrollNode {
            user_scrollable_vertical: false,
            ..viewport_node()
        }));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        assert!(!s.proxy.scroll_viewport(down(10.0)));
        assert_eq!(s.viz.take(), [], "no BeginFrame for it");
    }

    #[test]
    fn scrolling_asks_for_main_frames_whatever_main_wants() {
        let mut s = drawn();
        s.proxy.scroll_viewport(down(10.0));
        s.proxy.set_needs_begin_main_frame(false);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy.begin_frame(args(2));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(2),
                scroll: handed(10.0),
            }
        );
    }

    #[test]
    fn what_an_impl_scroll_brings_into_view_is_rastered_before_it_is_drawn() {
        let mut s = drawn();
        // To the end, 200: the tile from 256 down was outside the interest
        // rect at the top. Drawn after an abort, with no commit to prepare
        // tiles for it.
        s.proxy.scroll_viewport(down(200.0));
        s.proxy.begin_frame(args(2));
        s.proxy.begin_main_frame_aborted();
        assert_eq!(
            frame_resources(&s.viz.take()).len(),
            4,
            "the rows at 192 and 256, two tiles each"
        );
    }

    /// Tiles whose raster panics are left blank and drawn so; the main
    /// thread is told the first time and when the count doubles, whether
    /// the tiles were rastered for a commit or for a scroll.
    #[test]
    fn the_main_thread_is_told_of_tiles_whose_raster_failed() {
        let mut s = drawn();
        let failed = |count| ToMainThread::RasterFailed {
            message: "a test asked this playback to fail".into(),
            count,
        };
        // The scroll has the row of two tiles at 256 rastered: both fail.
        s.proxy.host_impl.fail_next_rasters(2);
        s.proxy.scroll_viewport(down(200.0));
        s.proxy.begin_frame(args(2));
        s.proxy.begin_main_frame_aborted();
        assert_eq!(
            frame_resources(&s.viz.take()).len(),
            2,
            "the row at 192; the one at 256 is blank"
        );
        let told = |s: &Setup| -> Vec<ToMainThread> {
            let mut to_main = s.to_main.lock().unwrap();
            let told = to_main
                .iter()
                .filter(|task| matches!(task, ToMainThread::RasterFailed { .. }))
                .cloned()
                .collect();
            to_main.clear();
            told
        };
        assert_eq!(told(&s), [failed(2)]);
        // A commit's: the third, not one to tell of, and the fourth.
        s.proxy.host_impl.fail_next_rasters(2);
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 0, 255))));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(3));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        assert_eq!(told(&s), [failed(4)]);
        // None fails: nothing told.
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 255, 0))));
        s.proxy.begin_frame(args(4));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        assert_eq!(told(&s), []);
    }

    #[test]
    fn the_offset_is_drawn_rounded_to_physical_pixels() {
        let mut s = setup();
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.host
            .set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.proxy.scroll_viewport(down(10.25));
        s.proxy.begin_frame(args(2));
        s.proxy.begin_main_frame_aborted();
        assert_eq!(frame_top(&s.viz.take()), -21.0, "20.5 physical, rounded");
        assert_eq!(offset(&s), 10.25, "kept unrounded");
    }

    // A container that is a layer scrolled on the impl side: handed over
    // and confirmed as the viewport's offset is, each container on its own.

    const CONTAINER: ElementId = ElementId(7);

    /// Over the setup's page, element 7's 100x300 of content in a 100x50
    /// port at (0, 20), a layer of its own, which can scroll down
    /// `height - 50`.
    fn with_a_container_layer(host: &mut LayerTreeHost<()>, height: f32) {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::IDENTITY,
            scroll: Some(CONTAINER),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(0),
            rect: Some(RectF::new(0.0, 20.0, 100.0, 50.0)),
            radii: Default::default(),
            paths: None,
        });
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: CONTAINER,
            scroller: ScrollNode {
                container_bounds: SizeF::new(100.0, 50.0),
                bounds: SizeF::new(100.0, height),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
                overscroll_behavior: crate::OverscrollBehavior::AUTO,
            },
            transform: TransformNodeId(0),
            border_box: RectF::new(0.0, 20.0, 100.0, 50.0),
            container: RectF::new(0.0, 20.0, 100.0, 50.0),
            clip: ClipNodeId(0),
            overflow_clip: ClipNodeId(1),
            effect: crate::EffectNodeId(0),
            is_rtl: false,
            scrollbars: None,
            scroll_translation: TransformNodeId(1),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        let container = PictureLayer {
            id: LayerId(2),
            contents_opaque: false,
            properties: LayerProperties {
                transform: TransformNodeId(1),
                clip: ClipNodeId(1),
                origin: gfx::PointF::new(0.0, 20.0),
                fixed: false,
                ..Default::default()
            },
            ..layer(display_list(Color::rgb(0, 255, 0)))
        };
        host.set_layers(
            vec![layer(display_list(Color::rgb(255, 0, 0))), container],
            trees,
        );
    }

    /// `drawn()` with the container layer, and the first frame's resources.
    fn drawn_with_a_container_layer() -> (Setup, Vec<u64>) {
        let mut s = setup();
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        with_a_container_layer(&mut s.host, 300.0);
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        let first = frame_resources(&s.viz.take());
        s.to_main.lock().unwrap().clear();
        (s, first)
    }

    /// What the main thread is handed: the container scrolled `y` in
    /// document 1.
    fn handed_container(y: f32) -> Option<CompositorScrollDelta> {
        Some(CompositorScrollDelta {
            document: DocumentId(1),
            viewport: down(0.0),
            containers: vec![(CONTAINER, down(y))],
            scrollend_targets: Vec::new(),
        })
    }

    /// The main thread ends its main frame with the container at `y`.
    fn main_commits_container_at(s: &mut Setup, y: f32) {
        s.host
            .set_scroll_offsets(ScrollOffsets::from([(CONTAINER, down(y))]));
        s.host.set_needs_commit();
        s.proxy.commit(commit(&mut s.host, Vec::new()));
    }

    /// The container's offset on the impl side now, CSS px.
    fn container_offset(s: &Setup) -> Option<f32> {
        let offsets = s.proxy.host_impl.scroll_offsets();
        offsets.get(&CONTAINER).map(|offset| offset.y)
    }

    fn clipped_top(sent: &[ToViz]) -> f32 {
        match sent.iter().find(|t| matches!(t, ToViz::Frame { .. })) {
            Some(ToViz::Frame { clipped_top, .. }) => *clipped_top,
            _ => panic!("no frame in {sent:?}"),
        }
    }

    #[test]
    fn a_container_scrolled_here_is_handed_over_and_drawn_from_its_tiles() {
        let (mut s, _) = drawn_with_a_container_layer();
        // Idle, it has those out of the container's clip ready too.
        s.proxy.host_impl.prepare_prepaint_chunk(64);
        let resident = s.proxy.host_impl.resident_resources();
        assert!(s.proxy.scroll_container(CONTAINER, down(30.0)));
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy.begin_frame(args(2));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(2),
                scroll: handed_container(30.0),
            }
        );
        main_commits_container_at(&mut s, 30.0);
        let sent = s.viz.take();
        assert_eq!(clipped_top(&sent), -10.0, "at 20, up by 30");
        assert_eq!(frame_top(&sent), -10.0, "the page stays");
        let drawn = frame_resources(&sent);
        assert!(
            drawn.iter().all(|id| resident.contains(id)),
            "rastered again"
        );
        assert_eq!(
            sent.last(),
            Some(&ToViz::NeedsBeginFrame(false)),
            "nothing left to hand over"
        );
    }

    #[test]
    fn a_commit_doesnt_take_back_what_input_after_its_main_frame_took_along_in_a_container() {
        let (mut s, _) = drawn_with_a_container_layer();
        s.proxy.scroll_container(CONTAINER, down(30.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_container(CONTAINER, down(20.0));
        let moved = InputEvent::mouse_move(1.0, 2.0);
        s.proxy.handle_input_event(moved.clone());
        assert_eq!(
            last_to_main(&s),
            ToMainThread::Input {
                event: moved,
                attribution: InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(1)),
                scroll: handed_container(20.0),
                dispatch: InputDispatch::Blocking { cancelable: true },
            }
        );
        main_commits_container_at(&mut s, 30.0);
        assert_eq!(container_offset(&s), Some(50.0), "no jump back");
        assert!(
            s.proxy.needs_begin_frame,
            "a main frame still has to confirm the 20"
        );
        s.proxy.begin_frame(args(3));
        assert_eq!(last_to_main(&s), main_frame(3), "handing nothing");
        main_commits_container_at(&mut s, 50.0);
        assert_eq!(container_offset(&s), Some(50.0));
        assert!(!s.proxy.needs_begin_frame, "nothing left to hand over");
    }

    #[test]
    fn a_commit_clamps_what_main_hasnt_applied_to_the_containers_new_size() {
        let (mut s, _) = drawn_with_a_container_layer();
        s.proxy.scroll_container(CONTAINER, down(200.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_container(CONTAINER, down(40.0));
        s.proxy.handle_input_event(InputEvent::mouse_move(0.0, 0.0));
        // Its content shrank to 220 high: 170 to scroll, where the main
        // thread clamped the 200 it got.
        with_a_container_layer(&mut s.host, 220.0);
        main_commits_container_at(&mut s, 170.0);
        assert_eq!(container_offset(&s), Some(170.0));
    }

    #[test]
    fn another_document_drops_what_was_scrolled_in_the_last_ones_containers() {
        let (mut s, _) = drawn_with_a_container_layer();
        s.proxy.scroll_container(CONTAINER, down(30.0));
        s.proxy.begin_frame(args(2));
        s.proxy.scroll_container(CONTAINER, down(20.0));
        // Document 2 has a container of the same element id, at the top.
        s.host.set_document_id(DocumentId(2));
        main_commits_container_at(&mut s, 0.0);
        assert_eq!(container_offset(&s), Some(0.0));
        assert_eq!(s.viz.take().last(), Some(&ToViz::NeedsBeginFrame(false)));
    }

    /// The main thread paints a container that is no longer a layer where
    /// it has it: what wasn't handed over yet is gone with the layer.
    #[test]
    fn a_container_no_longer_a_layer_drops_what_wasnt_handed_over() {
        let (mut s, _) = drawn_with_a_container_layer();
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(2));
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.scroll_container(CONTAINER, down(20.0));
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 0, 255))));
        main_commits_container_at(&mut s, 0.0);
        assert_eq!(container_offset(&s), None);
        assert_eq!(s.viz.take().last(), Some(&ToViz::NeedsBeginFrame(false)));
    }

    #[test]
    fn only_the_containers_of_the_document_the_user_sees_scroll() {
        let mut s = setup();
        s.host.set_document_id(DocumentId(1));
        with_a_container_layer(&mut s.host, 300.0);
        s.proxy.send_begin_main_frame(args(0));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        assert!(
            !s.proxy.scroll_container(CONTAINER, down(10.0)),
            "nothing drawn"
        );

        let (mut s, _) = drawn_with_a_container_layer();
        assert!(
            !s.proxy.scroll_container(ElementId(8), down(10.0)),
            "no such container"
        );
        s.host.set_document_id(DocumentId(2));
        commit_unwaited(&mut s, Vec::new());
        assert!(
            !s.proxy.scroll_container(CONTAINER, down(10.0)),
            "document 2 is active, document 1 still shows"
        );
        s.proxy.begin_frame(args(2));
        assert!(s.proxy.scroll_container(CONTAINER, down(10.0)));
    }

    #[test]
    fn what_a_container_scroll_brings_into_view_is_rastered_before_it_is_drawn() {
        let (mut s, _) = drawn_with_a_container_layer();
        // To 200: the container's tiles from 192 down were outside the
        // interest rect. Drawn after an abort, with no commit to prepare
        // tiles for it.
        s.proxy.scroll_container(CONTAINER, down(200.0));
        s.proxy.begin_frame(args(2));
        s.proxy.begin_main_frame_aborted();
        let sent = s.viz.take();
        // Rows of 64px tiles start 62 apart, after the first's 63.
        assert_eq!(clipped_top(&sent), 7.0, "the row at 187, from -180");
        assert_eq!(
            frame_resources(&sent).len(),
            4 + 4,
            "the page's rows at 0 and 63, the container's in its clip, at 187 and 249, two tiles \
             each"
        );
    }

    // The input handler: what each event is for, and its ack.

    fn wheel_at(x: f32, y: f32, dy: f32) -> InputEvent {
        InputEvent::wheel(x, y, protocol::input::ScrollDelta::Pixels { x: 0.0, y: dy })
    }

    fn key(key: &str) -> InputEvent {
        InputEvent::Key(protocol::input::KeyboardEvent {
            down: true,
            key: key.to_owned(),
            code: key.to_owned(),
            key_code: 0,
            text: String::new(),
            location: 0,
            repeat: false,
            modifiers: protocol::input::Modifiers::NONE,
            clipboard_token: None,
            mac_shortcuts: cfg!(target_os = "macos"),
        })
    }

    /// The acks the impl side sent the browser so far.
    fn acks(s: &Setup) -> Vec<Option<u64>> {
        s.to_browser
            .try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::InputEventAck { frame_token, .. } => frame_token,
                other => panic!("not an ack: {other:?}"),
            })
            .collect()
    }

    /// While the main thread has a document not drawn yet (a navigation
    /// committed it: the local root's own, or an in-process child frame's),
    /// a wheel isn't handled with the layers here, which don't show it: it
    /// goes to the main thread, blocking, aimed at the document drawn (the
    /// main thread decides: a person's for a document no longer shown goes
    /// nowhere, automation's to the new one). Once a frame of the commit
    /// that brings it is drawn, wheels are handled here again.
    #[test]
    fn a_wheel_before_a_new_document_is_drawn_goes_to_the_main_thread() {
        let mut s = drawn();
        let blocking = |s: &mut Setup| {
            s.to_main.lock().unwrap().iter().any(|task| {
                matches!(
                    task,
                    ToMainThread::Input {
                        dispatch: InputDispatch::Blocking { .. },
                        ..
                    }
                )
            })
        };
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert!(!blocking(&mut s), "the document drawn scrolls here");

        s.proxy.document_committed(s.host.source_frame_number());
        s.to_main.lock().unwrap().clear();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        let handed = s.to_main.lock().unwrap().pop();
        assert!(
            matches!(
                handed,
                Some(ToMainThread::Input {
                    event: InputEvent::MouseWheel { .. },
                    document: Some(DocumentId(1)),
                    dispatch: InputDispatch::Blocking { cancelable: true },
                    ..
                })
            ),
            "{handed:?}"
        );

        s.host.set_document_id(DocumentId(2));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(2));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        assert!(
            s.viz
                .take()
                .iter()
                .any(|t| matches!(t, ToViz::Frame { .. })),
            "the new document is drawn"
        );
        s.to_main.lock().unwrap().clear();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert!(!blocking(&mut s), "the document drawn scrolls here again");
    }

    /// `drawn()`, with a scroll container that isn't a layer at document y
    /// 200 to 250.
    fn drawn_with_a_container() -> Setup {
        let mut s = setup();
        s.host.set_layers(
            vec![layer(display_list(Color::rgb(255, 0, 0)))],
            PropertyTrees {
                main_thread_scroll_hit_test_region: Arc::from([RectF::new(
                    0.0, 200.0, 100.0, 50.0,
                )]),
                ..PropertyTrees::default()
            },
        );
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.to_main.lock().unwrap().clear();
        s
    }

    /// Input handed to the main thread is for the frame the drawn tree has
    /// under the pointer, where it is in the document as the viewport is
    /// scrolled here: a child frame's document at document (0, 0) to
    /// (100, 60), the drawn document's elsewhere, and a key the focused
    /// frame's.
    #[test]
    fn input_is_for_the_frame_under_the_pointer() {
        let mut s = setup();
        s.host.set_layers(
            vec![layer(display_list(Color::rgb(255, 0, 0)))],
            PropertyTrees {
                frame_attribution: crate::FrameAttributionRegion {
                    frames: Arc::from([crate::AttributedFrame {
                        document: ElementId(42),
                        parent: None,
                    }]),
                    rects: Arc::from([crate::AttributionRect {
                        rect: RectF::new(0.0, 0.0, 100.0, 60.0),
                        space: crate::AttributionSpace::Document,
                        order: 0,
                        frame: Some(0),
                        masked: false,
                    }]),
                },
                ..PropertyTrees::default()
            },
        );
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.to_main.lock().unwrap().clear();
        let attribution = |s: &mut Setup, event: InputEvent| {
            s.proxy.handle_input_event(event);
            match s.to_main.lock().unwrap().pop() {
                Some(ToMainThread::Input { attribution, .. }) => attribution,
                other => panic!("{other:?}"),
            }
        };
        let press = |x, y| {
            InputEvent::mouse_down(
                x,
                y,
                protocol::input::MouseButton::Left,
                protocol::input::Modifiers::NONE,
            )
        };
        assert_eq!(
            attribution(&mut s, press(10.0, 10.0)),
            InputAttribution::TargetedFrame(Some(ElementId(42)))
        );
        assert_eq!(
            attribution(&mut s, InputEvent::mouse_move(50.0, 100.0)),
            InputAttribution::TargetedFrame(None)
        );
        assert_eq!(
            attribution(&mut s, key("a")),
            InputAttribution::FocusedFrame
        );
        // Scrolled 50 here: the pointer's y 5 is the document's 55, its 10
        // the document's 60, below the child frame.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert_eq!(
            attribution(&mut s, press(10.0, 5.0)),
            InputAttribution::TargetedFrame(Some(ElementId(42)))
        );
        assert_eq!(
            attribution(&mut s, press(10.0, 10.0)),
            InputAttribution::TargetedFrame(None)
        );
    }

    /// `drawn()`, the page with `wheel` listeners, a blocking one's region
    /// at document y 300 to 350 (below the viewport's first 200px).
    fn drawn_with_wheel_listeners(listeners: bool) -> Setup {
        let mut s = setup();
        s.host.set_layers(
            vec![layer(display_list(Color::rgb(255, 0, 0)))],
            PropertyTrees {
                wheel_event_handler_region: Arc::from([RectF::new(0.0, 300.0, 100.0, 50.0)]),
                wheel_event_listeners: listeners,
                ..PropertyTrees::default()
            },
        );
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.to_main.lock().unwrap().clear();
        s
    }

    /// In the wheel event handler region a wheel waits for the main thread,
    /// which may cancel it; elsewhere the compositor scrolls it, and hands
    /// it on for the listeners, which can't (it acks it itself), even one
    /// that moved nothing; with no listeners, it doesn't.
    #[test]
    fn a_wheel_waits_for_the_main_thread_only_in_the_wheel_event_handler_region() {
        let mut s = drawn_with_wheel_listeners(true);
        // Scrolled 200: y 110 is the document's 310.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 200.0));
        assert_eq!(offset(&s), 200.0, "scrolled here");
        assert_eq!(
            last_to_main(&s),
            ToMainThread::Input {
                event: wheel_at(10.0, 10.0, 200.0),
                attribution: InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(1)),
                scroll: handed(200.0),
                dispatch: InputDispatch::NonBlocking,
            },
            "with what it scrolled, for the listeners"
        );
        assert_eq!(acks(&s), [], "the ack waits for the frame");
        let over = wheel_at(10.0, 110.0, -10.0);
        s.proxy.handle_input_event(over.clone());
        assert_eq!(offset(&s), 200.0, "not here");
        assert_eq!(
            last_to_main(&s),
            ToMainThread::Input {
                event: over,
                attribution: InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(1)),
                // Handed over with the one before.
                scroll: None,
                dispatch: InputDispatch::Blocking { cancelable: true },
            }
        );
        // Up past the top: nothing moves, still the listeners'.
        s.to_main.lock().unwrap().clear();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, -1000.0));
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, -10.0));
        assert_eq!(s.to_main.lock().unwrap().len(), 2);
        assert_eq!(acks(&s), [None], "nothing to draw for the last");

        let mut s = drawn_with_wheel_listeners(false);
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert!(s.to_main.lock().unwrap().is_empty(), "no listeners");
    }

    #[test]
    fn a_wheel_outside_containers_is_scrolled_here_and_acked_with_the_frame() {
        let mut s = drawn_with_a_container();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert!(
            s.to_main.lock().unwrap().is_empty(),
            "not the main thread's"
        );
        assert_eq!(acks(&s), [], "the ack waits for the frame");
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy.begin_frame(args(2));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(2),
                scroll: handed(50.0),
            }
        );
        main_commits_at(&mut s, 50.0);
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, top, .. }) = sent.first() else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(*top, -50.0);
        assert_eq!(acks(&s), [Some(*token)]);
    }

    /// A hidden tab draws no frame for a wheel's ack to wait for.
    #[test]
    fn a_wheel_scrolled_here_while_hidden_is_acked_at_once() {
        let mut s = drawn_with_a_container();
        s.proxy.set_visible(false);
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert_eq!(acks(&s), [None]);
    }

    /// Hidden after a wheel was scrolled here, its ack goes then.
    #[test]
    fn hiding_acks_a_wheel_scrolled_here() {
        let mut s = drawn_with_a_container();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert_eq!(acks(&s), [], "the ack waits for the frame");
        s.proxy.set_visible(false);
        assert_eq!(acks(&s), [None]);
    }

    /// The region is the document's: the pointer is placed where the
    /// viewport is now, scrolling not yet handed over included.
    #[test]
    fn a_wheel_over_a_container_goes_to_the_main_thread_with_the_scrolling() {
        let mut s = drawn_with_a_container();
        // At y 40: the document's 40, above the container.
        s.proxy.handle_input_event(wheel_at(10.0, 40.0, 170.0));
        assert!(s.to_main.lock().unwrap().is_empty());
        // Scrolled 170: y 40 is the document's 210, the container.
        let over = wheel_at(10.0, 40.0, 10.0);
        s.proxy.handle_input_event(over.clone());
        assert_eq!(
            last_to_main(&s),
            ToMainThread::Input {
                event: over,
                attribution: InputAttribution::TargetedFrame(None),
                document: Some(DocumentId(1)),
                scroll: handed(170.0),
                // No listener may cancel it: the main thread picks the
                // scroller.
                dispatch: InputDispatch::Blocking { cancelable: false },
            }
        );
        assert_eq!(
            acks(&s),
            [],
            "the main thread acks it; the first waits for its frame"
        );
        // Beside the container, the viewport.
        s.proxy.handle_input_event(wheel_at(150.0, 40.0, 10.0));
        assert_eq!(s.to_main.lock().unwrap().len(), 1);
        assert_eq!(offset(&s), 180.0);
    }

    #[test]
    fn what_doesnt_move_is_acked_at_once_and_not_forwarded() {
        let mut s = drawn();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, -10.0));
        assert_eq!(acks(&s), [None], "at the top already");
        assert!(s.to_main.lock().unwrap().is_empty());
        assert!(!s.proxy.needs_begin_frame, "no frame for them");

        let mut s = setup();
        s.host.set_viewport_scroll_node(Some(ScrollNode {
            user_scrollable_vertical: false,
            ..viewport_node()
        }));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 10.0));
        assert_eq!(acks(&s), [None], "overflow: hidden");
        assert!(
            s.to_main
                .lock()
                .unwrap()
                .iter()
                .all(|t| matches!(t, ToMainThread::BeginMainFrame { .. }))
        );
    }

    /// Before a frame shows the active document, wheels are dropped, even
    /// over a container: the user can't have aimed at it.
    #[test]
    fn wheels_for_a_document_not_drawn_are_dropped() {
        let mut s = setup();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 10.0));
        assert_eq!(acks(&s), [None], "nothing committed");

        let mut s = drawn_with_a_container();
        s.host.set_document_id(DocumentId(2));
        commit_unwaited(&mut s, Vec::new());
        s.to_main.lock().unwrap().clear();
        s.proxy.handle_input_event(wheel_at(10.0, 210.0, 10.0));
        assert_eq!(acks(&s), [None], "document 2 is active, document 1 shows");
        assert!(
            s.to_main.lock().unwrap().is_empty(),
            "the container's wheel too"
        );
    }

    /// Keys go to the main thread, which scrolls if their `keydown` isn't
    /// canceled; it acks them. They are for the focused frame.
    #[test]
    fn keys_go_to_the_main_thread() {
        let mut s = drawn();
        s.proxy.handle_input_event(key("PageDown"));
        assert_eq!(offset(&s), 0.0, "not scrolled here");
        assert_eq!(acks(&s), [], "the main thread acks it");
        assert!(matches!(
            s.to_main.lock().unwrap().last(),
            Some(ToMainThread::Input {
                event: InputEvent::Key(_),
                attribution: InputAttribution::FocusedFrame,
                ..
            })
        ));
    }

    /// `drawn_with_a_container_layer()`, with another container that is
    /// a layer in the first one's content at y 100, 100x40, over 200 of
    /// content. Both are below the setup's 100x100 viewport's top 20px.
    fn drawn_with_nested_container_layers() -> Setup {
        drawn_with_nested(crate::OverscrollBehavior::AUTO, true)
    }

    /// The inner one with `overscroll_behavior`, and scrolled by the user if
    /// `scrollable`.
    fn drawn_with_nested(
        overscroll_behavior: crate::OverscrollBehavior,
        scrollable: bool,
    ) -> Setup {
        let (mut s, _) = drawn_with_a_container_layer();
        let mut trees = s.proxy.host_impl.active_property_trees();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: gfx::Transform::IDENTITY,
            scroll: Some(INNER),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(1)),
            transform: TransformNodeId(1),
            rect: Some(RectF::new(0.0, 100.0, 100.0, 40.0)),
            radii: Default::default(),
            paths: None,
        });
        trees.scroll.push(ScrollTreeNode {
            parent: Some(crate::ScrollNodeId(0)),
            element: INNER,
            scroller: ScrollNode {
                container_bounds: SizeF::new(100.0, 40.0),
                bounds: SizeF::new(100.0, 200.0),
                user_scrollable_horizontal: scrollable,
                user_scrollable_vertical: scrollable,
                overscroll_behavior,
            },
            transform: TransformNodeId(1),
            border_box: RectF::new(0.0, 100.0, 100.0, 40.0),
            container: RectF::new(0.0, 100.0, 100.0, 40.0),
            clip: ClipNodeId(1),
            overflow_clip: ClipNodeId(2),
            effect: crate::EffectNodeId(0),
            is_rtl: false,
            scrollbars: None,
            scroll_translation: TransformNodeId(2),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        s.host
            .set_layers(vec![layer(display_list(Color::rgb(255, 0, 0)))], trees);
        commit_unwaited(&mut s, Vec::new());
        s.proxy.begin_frame(args(2));
        s.viz.take();
        s.to_main.lock().unwrap().clear();
        s
    }

    const INNER: ElementId = ElementId(8);

    fn offset_of(s: &Setup, element: ElementId) -> f32 {
        s.proxy.host_impl.scroll_offsets()[&element].y
    }

    #[test]
    fn a_wheel_over_a_container_layer_scrolls_it_here_and_is_acked_with_the_frame() {
        let (mut s, _) = drawn_with_a_container_layer();
        s.proxy.handle_input_event(wheel_at(10.0, 30.0, 30.0));
        assert!(
            s.to_main.lock().unwrap().is_empty(),
            "not the main thread's"
        );
        assert_eq!((offset(&s), container_offset(&s)), (0.0, Some(30.0)));
        s.proxy.begin_frame(args(2));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(2),
                scroll: handed_container(30.0),
            }
        );
        main_commits_container_at(&mut s, 30.0);
        let sent = s.viz.take();
        let Some(ToViz::Frame {
            token, clipped_top, ..
        }) = sent.iter().find(|t| matches!(t, ToViz::Frame { .. }))
        else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(*clipped_top, -10.0);
        assert_eq!(acks(&s), [Some(*token)]);
        // Beside it, the viewport.
        s.proxy.handle_input_event(wheel_at(10.0, 80.0, 10.0));
        assert_eq!((offset(&s), container_offset(&s)), (10.0, Some(30.0)));
    }

    #[test]
    fn what_a_container_layer_cant_take_goes_to_the_viewport() {
        let (mut s, _) = drawn_with_a_container_layer();
        // 250 to scroll in it, 200 in the viewport.
        s.proxy.handle_input_event(wheel_at(10.0, 30.0, 300.0));
        assert_eq!((container_offset(&s), offset(&s)), (Some(250.0), 50.0));
        s.proxy.begin_frame(args(2));
        assert_eq!(
            last_to_main(&s),
            ToMainThread::BeginMainFrame {
                args: args(2),
                scroll: Some(CompositorScrollDelta {
                    document: DocumentId(1),
                    viewport: down(50.0),
                    containers: vec![(CONTAINER, down(250.0))],
                    scrollend_targets: Vec::new(),
                }),
            }
        );
        // The rest of this one to the viewport, which then is at its end
        // too: the next moves nothing, and is acked at once.
        s.proxy.handle_input_event(wheel_at(10.0, 30.0, 500.0));
        assert_eq!(offset(&s), 200.0);
        assert_eq!(acks(&s), []);
        s.proxy.handle_input_event(wheel_at(10.0, 30.0, 10.0));
        assert_eq!(acks(&s), [None]);
        assert_eq!(s.to_main.lock().unwrap().len(), 1, "just the main frame");
    }

    #[test]
    fn a_wheel_scrolls_the_innermost_container_layer_then_those_around_it() {
        let mut s = drawn_with_nested_container_layers();
        // The inner one is at 120, below the outer one's port (20 to 70).
        s.proxy.handle_input_event(wheel_at(10.0, 30.0, 100.0));
        assert_eq!(
            (offset_of(&s, CONTAINER), offset_of(&s, INNER)),
            (100.0, 0.0)
        );
        // Now at 20: where it is drawn, unsent scrolling included.
        s.proxy.handle_input_event(wheel_at(10.0, 30.0, 1000.0));
        assert_eq!(
            (offset_of(&s, INNER), offset_of(&s, CONTAINER), offset(&s)),
            (160.0, 250.0, 200.0),
            "each to its end, the inner one first"
        );
        assert!(s.to_main.lock().unwrap().is_empty());
    }

    /// What a container's `overscroll-behavior` keeps goes no further: not
    /// to the container around it nor the viewport, whether by px at once or
    /// by lines smoothly, nor to the page around this one; one the user
    /// can't scroll keeps it too.
    #[test]
    fn overscroll_behavior_keeps_what_a_container_cant_take() {
        use protocol::renderer::WheelScrollOutcome;
        let keeps = |propagates_x, propagates_y| crate::OverscrollBehavior {
            propagates_x,
            propagates_y,
        };
        // Where the inner one is once the outer one is scrolled 100 down.
        let wheel = |s: &mut Setup, smooth: bool, dy: f32| {
            s.proxy.handle_input_event(wheel_at(10.0, 30.0, 100.0));
            let host = &mut s.proxy.host_impl;
            let from = host.scroll_hit_test(PointF::new(10.0, 30.0), false);
            assert_eq!(
                from,
                crate::property_trees::ScrollHitTest::Scroll(Some(crate::ScrollNodeId(1)))
            );
            let (from, delta) = (Some(crate::ScrollNodeId(1)), down(dy));
            let result = if smooth {
                host.smooth_scroll_from(from, delta, Instant::now())
            } else {
                host.scroll_from(from, delta)
            };
            (result.moved_targets, result.remaining)
        };
        let everything = vec![INNER, CONTAINER, ElementId::VIEWPORT];
        for smooth in [false, true] {
            for auto in [keeps(true, true), keeps(false, true)] {
                let mut s = drawn_with_nested(auto, true);
                let (moved, rest) = wheel(&mut s, smooth, 1000.0);
                assert_eq!(moved, everything);
                assert_eq!(rest, down(1000.0 - 160.0 - 150.0 - 200.0));
            }
            let mut s = drawn_with_nested(keeps(true, false), true);
            let (moved, rest) = wheel(&mut s, smooth, 1000.0);
            assert_eq!((moved, rest), (vec![INNER], down(0.0)), "{smooth}");
            // At its end, and one that never scrolls.
            let mut s = drawn_with_nested(keeps(true, false), false);
            let (moved, rest) = wheel(&mut s, smooth, 1000.0);
            assert_eq!((moved, rest), (vec![], down(0.0)), "{smooth}");
        }
        // The viewport's, which the page around this one would take the
        // rest of.
        for (behavior, left) in [(keeps(true, true), 10.0), (keeps(true, false), 0.0)] {
            for smooth in [false, true] {
                let mut s = drawn();
                s.host.set_viewport_scroll_node(Some(ScrollNode {
                    user_scrollable_horizontal: false,
                    overscroll_behavior: behavior,
                    ..viewport_node()
                }));
                commit_unwaited(&mut s, Vec::new());
                let host = &mut s.proxy.host_impl;
                let result = if smooth {
                    host.smooth_scroll_from(None, down(210.0), Instant::now())
                } else {
                    host.scroll_from(None, down(210.0))
                };
                assert_eq!(result.remaining, down(left), "{smooth}");
                let outcome = WheelScrollOutcome::from_remaining(result.remaining);
                assert_eq!(outcome == WheelScrollOutcome::Consumed, left == 0.0);
            }
        }
    }

    #[test]
    fn a_handled_input_is_acked_by_the_next_frame_whatever_it_shows() {
        // Drawn after an abort: rendering blocked, the scroll still shows.
        let mut s = drawn();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 30.0));
        s.proxy.begin_frame(args(2));
        s.proxy.begin_main_frame_aborted();
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) =
            sent.iter().find(|t| matches!(t, ToViz::Frame { .. }))
        else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(acks(&s), [Some(*token)]);

        // The next frame draws nothing: the ack says so.
        let mut s = drawn();
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 30.0));
        s.proxy.begin_frame(args(2));
        s.host
            .set_viewport_rect_and_scale(Size::new(0, 0), 1.0, LocalSurfaceId::default());
        main_commits_at(&mut s, 30.0);
        assert_eq!(acks(&s), [None]);
    }

    // Not waiting for the main thread: what the window does.

    #[test]
    fn not_waiting_a_begin_frame_is_answered_at_once_and_a_commit_drawn_at_the_next() {
        let mut s = setup_drawing(false);
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();
        s.proxy.begin_frame(args(1));
        assert_eq!(*s.to_main.lock().unwrap(), [main_frame(1)]);
        assert_eq!(
            s.viz.take(),
            [ToViz::DidNotProduceFrame],
            "nothing to draw yet, and no waiting"
        );
        let (promise, calls) = promise();
        s.proxy.commit(commit(&mut s.host, vec![promise]));
        assert_eq!(s.viz.take(), [], "drawn at the next BeginFrame");
        assert!(calls.lock().unwrap().is_empty());
        s.proxy.begin_frame(args(2));
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) = sent.first() else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(*calls.lock().unwrap(), [Some(*token)]);
        assert_eq!(last_to_main(&s), main_frame(2), "and the next main frame");
    }

    /// The point of not waiting: while the main thread is busy with a main
    /// frame, what the impl side scrolls is drawn, and acked, all the same.
    #[test]
    fn not_waiting_a_scroll_is_drawn_while_the_main_thread_is_busy() {
        let mut s = setup_drawing(false);
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.begin_frame(args(2));
        s.viz.take();
        // The main frame of BeginFrame 2 doesn't come back: script runs.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        s.proxy.begin_frame(args(3));
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, top, .. }) = sent.first() else {
            panic!("expected a frame, got {sent:?}");
        };
        assert_eq!(*top, -50.0);
        assert_eq!(acks(&s), [Some(*token)]);
        assert_eq!(
            s.to_main.lock().unwrap().len(),
            2,
            "no other main frame while one is out"
        );
    }

    #[test]
    fn wheel_ack_reports_consumed_and_partial_remaining_delta() {
        let mut s = drawn();
        let ack_outcomes = |s: &Setup| -> Vec<Option<protocol::renderer::WheelScrollOutcome>> {
            s.to_browser
                .try_iter()
                .map(|routed| match routed.msg {
                    RendererHostMsg::InputEventAck { wheel_outcome, .. } => wheel_outcome,
                    other => panic!("not an ack: {other:?}"),
                })
                .collect()
        };

        // 1. Fully consumed wheel (80 of 200 available): ack carries Consumed once drawn.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 80.0));
        s.proxy.begin_frame(args(2));
        main_commits_at(&mut s, 80.0);
        assert_eq!(
            ack_outcomes(&s),
            vec![Some(protocol::renderer::WheelScrollOutcome::Consumed)]
        );

        // 2. Partially consumed wheel (150 requested, 120 left): reports 30 remaining.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 150.0));
        s.proxy.begin_frame(args(3));
        main_commits_at(&mut s, 200.0);
        assert_eq!(
            ack_outcomes(&s),
            vec![Some(protocol::renderer::WheelScrollOutcome::Unconsumed {
                remaining: gfx::PointF::new(0.0, 30.0),
            })]
        );

        // 3. At bottom (0 left): dropped immediately with full 50 remaining.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert_eq!(
            ack_outcomes(&s),
            vec![Some(protocol::renderer::WheelScrollOutcome::Unconsumed {
                remaining: gfx::PointF::new(0.0, 50.0),
            })]
        );
    }

    #[test]
    fn bubbled_scroll_skips_wheel_handlers_and_passive_listeners_but_honors_main_thread_scroll_region()
     {
        let mut s = setup();
        s.host.set_layers(
            vec![layer(display_list(Color::rgb(255, 0, 0)))],
            PropertyTrees {
                wheel_event_handler_region: Arc::from([RectF::new(0.0, 0.0, 100.0, 50.0)]),
                main_thread_scroll_hit_test_region: Arc::from([RectF::new(0.0, 60.0, 100.0, 40.0)]),
                wheel_event_listeners: true,
                ..PropertyTrees::default()
            },
        );
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.to_main.lock().unwrap().clear();

        // Regular MouseWheel over wheel_event_handler_region goes blocking to main thread.
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 40.0));
        assert!(
            matches!(
                s.to_main.lock().unwrap().as_slice(),
                [ToMainThread::Input {
                    event: InputEvent::MouseWheel { .. },
                    dispatch: InputDispatch::Blocking { cancelable: true },
                    ..
                }]
            ),
            "regular wheel hits blocking wheel handler region"
        );
        s.to_main.lock().unwrap().clear();

        // BubbledScroll over wheel_event_handler_region skips wheel handlers AND passive
        // non-blocking wheel notifications, scrolling directly on the compositor fast path.
        s.proxy.handle_input_event(InputEvent::BubbledScroll {
            x: 10.0,
            y: 10.0,
            delta: gfx::PointF::new(0.0, 40.0),
        });
        assert!(
            !s.to_main
                .lock()
                .unwrap()
                .iter()
                .any(|task| matches!(task, ToMainThread::Input { .. })),
            "BubbledScroll must not dispatch blocking or passive wheel input to main thread: {:?}",
            s.to_main.lock().unwrap()
        );
        s.proxy.begin_frame(args(2));
        main_commits_at(&mut s, 40.0);
        let outcomes: Vec<_> = s
            .to_browser
            .try_iter()
            .map(|r| match r.msg {
                RendererHostMsg::InputEventAck { wheel_outcome, .. } => wheel_outcome,
                other => panic!("unexpected: {other:?}"),
            })
            .collect();
        assert_eq!(
            outcomes,
            vec![Some(protocol::renderer::WheelScrollOutcome::Consumed)]
        );
        s.to_main.lock().unwrap().clear();

        // BubbledScroll over main_thread_scroll_hit_test_region (now at viewport y=30 because
        // document scrolled down 40px: 30 + 40 = 70 in document space) still routes to main thread
        // with cancelable: false.
        s.proxy.handle_input_event(InputEvent::BubbledScroll {
            x: 10.0,
            y: 30.0,
            delta: gfx::PointF::new(0.0, 25.0),
        });
        assert!(
            matches!(
                s.to_main.lock().unwrap().as_slice(),
                [ToMainThread::Input {
                    event: InputEvent::BubbledScroll { .. },
                    dispatch: InputDispatch::Blocking { cancelable: false },
                    ..
                }]
            ),
            "BubbledScroll hits non-composited main_thread_scroll_hit_test_region: {:?}",
            s.to_main.lock().unwrap()
        );
    }

    #[test]
    fn commit_deadline_draws_fast_commit_and_abort_on_same_begin_frame() {
        let deadline = Duration::from_millis(8);
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            begin_impl_frame_deadline: Some(deadline),
            ..LayerTreeSettings::default()
        });
        let t0 = Instant::now();
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();

        // Fast commit arrives before deadline: drawn on the SAME BeginFrame.
        s.proxy.begin_frame_at(args(1), t0);
        assert_eq!(*s.to_main.lock().unwrap(), [main_frame(1)]);
        assert_eq!(s.viz.take(), [], "waiting in REGULAR mode up to deadline");
        assert_eq!(s.proxy.commit_deadline(), Some(t0 + deadline));

        let (promise, calls) = promise();
        s.proxy.commit(commit(&mut s.host, vec![promise]));
        assert_eq!(s.proxy.commit_deadline(), None);
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) = sent.first() else {
            panic!("expected same-frame submit on fast commit, got {sent:?}");
        };
        assert_eq!(*calls.lock().unwrap(), [Some(*token)]);

        // Abort before deadline clears deadline and answers DidNotProduceFrame.
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        assert_eq!(s.proxy.commit_deadline(), Some(t1 + deadline));
        assert_eq!(s.viz.take(), []);
        s.proxy.begin_main_frame_aborted();
        assert_eq!(s.proxy.commit_deadline(), None);
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
    }

    #[test]
    fn commit_deadline_timeout_answers_once_and_pipelines_subsequent_frames() {
        let deadline = Duration::from_millis(8);
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            begin_impl_frame_deadline: Some(deadline),
            ..LayerTreeSettings::default()
        });
        let t0 = Instant::now();
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();

        // Beat 1: main thread is slow, deadline fires -> DidNotProduceFrame.
        s.proxy.begin_frame_at(args(1), t0);
        assert_eq!(s.proxy.commit_deadline(), Some(t0 + deadline));
        assert_eq!(s.viz.take(), []);
        s.proxy.on_begin_frame_deadline();
        assert_eq!(s.proxy.commit_deadline(), None);
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
        // Calling on_begin_frame_deadline again is a safe no-op.
        s.proxy.on_begin_frame_deadline();
        assert_eq!(s.viz.take(), []);

        // Beat 2: main frame #1 is still in flight -> no new main frame, no
        // deadline wait, answers immediately.
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        assert_eq!(s.proxy.commit_deadline(), None);
        assert_eq!(s.to_main.lock().unwrap().len(), 1);
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);

        // Slow main frame #1 finally commits -> marks needs_redraw without drawing.
        let (p1, calls1) = promise();
        s.proxy.commit(commit(&mut s.host, vec![p1]));
        assert_eq!(s.viz.take(), []);
        assert!(calls1.lock().unwrap().is_empty());

        // Beat 3: needs_redraw is already true -> starts BMF #2 AND uses
        // IMMEDIATE mode (no deadline wait) so commit #1 draws right away.
        let t2 = t0 + Duration::from_millis(32);
        s.proxy.begin_frame_at(args(3), t2);
        assert_eq!(
            s.proxy.commit_deadline(),
            None,
            "existing needs_redraw must use IMMEDIATE mode instead of waiting"
        );
        assert_eq!(last_to_main(&s), main_frame(3));
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, .. }) = sent.first() else {
            panic!("expected immediate draw of activated commit, got {sent:?}");
        };
        assert_eq!(*calls1.lock().unwrap(), [Some(*token)]);
    }

    #[test]
    fn commit_deadline_preempted_by_scroll_hide_and_context_lost() {
        let deadline = Duration::from_millis(8);
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            begin_impl_frame_deadline: Some(deadline),
            ..LayerTreeSettings::default()
        });
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        let t0 = Instant::now();
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.viz.take();

        // 1. Scroll preemption during active REGULAR deadline wait: draws
        //    scrolled frame immediately AND fires InputEventAck with its token.
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        assert_eq!(s.proxy.commit_deadline(), Some(t1 + deadline));
        assert_eq!(s.viz.take(), []);
        s.proxy.handle_input_event(wheel_at(10.0, 10.0, 50.0));
        assert_eq!(
            s.proxy.commit_deadline(),
            None,
            "compositor scroll must preempt REGULAR commit deadline"
        );
        let sent = s.viz.take();
        let Some(ToViz::Frame { token, top, .. }) = sent.first() else {
            panic!("expected immediate scrolled frame on preemption, got {sent:?}");
        };
        assert_eq!(*top, -50.0);
        assert_eq!(
            acks(&s),
            [Some(*token)],
            "InputEventAck swap promise must attach to the preempted scrolled frame"
        );

        // Finish BMF #2 so we can test hide & context-lost preemption cleanly.
        s.proxy.begin_main_frame_aborted();
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();

        // 2. Hide preemption: set_visible(false) answers DidNotProduceFrame
        //    immediately instead of waiting out the deadline for a hidden tab.
        let t2 = t0 + Duration::from_millis(32);
        s.proxy.begin_frame_at(args(3), t2);
        assert_eq!(s.proxy.commit_deadline(), Some(t2 + deadline));
        s.proxy.set_visible(false);
        assert_eq!(s.proxy.commit_deadline(), None);
        let hidden_viz = s.viz.take();
        assert!(
            hidden_viz.contains(&ToViz::DidNotProduceFrame),
            "hiding during deadline wait must answer Viz immediately: {hidden_viz:?}"
        );
        assert!(hidden_viz.contains(&ToViz::NeedsBeginFrame(false)));
        s.proxy.begin_main_frame_aborted();

        // Show again and flush the show redraw so needs_redraw returns to false.
        s.proxy.set_visible(true);
        let t3 = t0 + Duration::from_millis(48);
        s.proxy.begin_frame_at(args(4), t3);
        s.proxy.begin_main_frame_aborted();
        s.viz.take();

        // 3. Context-lost preemption: did_lose_layer_tree_frame_sink() brings
        //    the deadline in to now instead of stalling on main, and the
        //    re-rastered frame is drawn as it fires, not before.
        let t4 = t0 + Duration::from_millis(64);
        s.proxy.begin_frame_at(args(5), t4);
        assert_eq!(s.proxy.commit_deadline(), Some(t4 + deadline));
        s.proxy.did_lose_layer_tree_frame_sink();
        assert!(
            s.proxy
                .commit_deadline()
                .is_some_and(|due| due <= Instant::now()),
            "context loss during deadline wait must bring the deadline in"
        );
        let lost_viz = s.viz.take();
        assert!(
            !lost_viz.iter().any(|m| matches!(m, ToViz::Frame { .. })),
            "the frame waits for the deadline: {lost_viz:?}"
        );
        s.proxy.on_begin_frame_deadline();
        assert_eq!(s.proxy.commit_deadline(), None);
        let lost_viz = s.viz.take();
        assert!(
            lost_viz.iter().any(|m| matches!(m, ToViz::Frame { .. })),
            "context loss during deadline wait must redraw at the deadline: {lost_viz:?}"
        );
        s.proxy.begin_main_frame_aborted();
    }

    #[test]
    fn wait_for_all_pipeline_stages_ignores_commit_deadline() {
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: true,
            begin_impl_frame_deadline: Some(Duration::from_millis(8)),
            ..LayerTreeSettings::default()
        });
        let t0 = Instant::now();
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();

        s.proxy.begin_frame_at(args(1), t0);
        assert_eq!(s.proxy.commit_deadline(), None);
        s.proxy.on_begin_frame_deadline();
        assert_eq!(
            s.viz.take(),
            [],
            "wait_for_all_pipeline_stages_before_draw must wait indefinitely"
        );
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        assert!(matches!(s.viz.take().first(), Some(ToViz::Frame { .. })));
        assert!(
            !s.proxy.can_prepaint(),
            "wait_for_all_pipeline_stages_before_draw rasters full interest inline and never queues idle prepaint"
        );
        assert_eq!(s.proxy.host_impl.resident_tiles(), 8);
    }

    /// The Viz that sent the `BeginFrame` still waiting for the main frame
    /// may be gone, and the one in its place sends its own: the last is
    /// answered as the sink is lost, whichever Viz it is.
    #[test]
    fn a_begin_frame_waiting_for_the_main_frame_ends_with_the_frame_sink() {
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: true,
            ..LayerTreeSettings::default()
        });
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.begin_frame(args(2));
        s.viz.take();

        s.proxy.did_lose_layer_tree_frame_sink();
        assert_eq!(
            s.viz.take(),
            [ToViz::DidNotProduceFrame, ToViz::NeedsBeginFrame(true)]
        );
        // What was drawn is drawn again, though the main frame isn't done.
        s.proxy.begin_frame(args(1));
        assert!(matches!(s.viz.take()[..], [ToViz::Frame { .. }]));
        // It is no answer to a `BeginFrame` as it is done.
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 0, 255))));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        assert_eq!(s.viz.take(), []);
        s.proxy.begin_frame(args(2));
        assert_eq!(s.viz.take(), []);
        s.proxy.begin_main_frame_aborted();
        assert!(matches!(s.viz.take()[..], [ToViz::Frame { .. }]));

        // None waits: there is none to answer.
        s.proxy.did_lose_layer_tree_frame_sink();
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
    }

    #[test]
    fn windowed_proxy_activates_visible_only_gates_prepaint_and_scrolls_without_raster_stall() {
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            begin_impl_frame_deadline: Some(Duration::from_millis(8)),
            ..LayerTreeSettings::default()
        });
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        let t0 = Instant::now();
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();

        // 1. Commit in windowed mode rasters only the 4 visible tiles before
        //    activating and drawing on the same BeginFrame, leaving offscreen
        //    prepaint ready for idle slices.
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        let sent = s.viz.take();
        assert_eq!(frame_resources(&sent).len(), 4);
        assert_eq!(s.proxy.host_impl.resident_tiles(), 4);
        assert!(s.proxy.can_prepaint());

        // 2. Hidden tab must not prepaint; showing it sets needs_redraw so
        //    prepaint stays gated until redrawn.
        s.proxy.set_visible(false);
        assert!(!s.proxy.can_prepaint());
        s.proxy.set_visible(true);
        assert!(!s.proxy.can_prepaint());
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        s.viz.take();
        assert!(s.proxy.can_prepaint());

        // 3. An in-flight main frame also pauses idle prepaint even after the
        //    BeginImplFrame deadline answered Viz (`!begin_frame_pending`).
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy
            .begin_frame_at(args(3), t0 + Duration::from_millis(32));
        assert!(!s.proxy.can_prepaint());
        s.proxy.on_begin_frame_deadline();
        assert!(
            !s.proxy.can_prepaint(),
            "in-flight main frame must keep prepaint paused after BeginImplFrame deadline"
        );
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.begin_main_frame_aborted();
        s.viz.take();
        assert!(s.proxy.can_prepaint());

        // 4. One prepaint chunk (size >= 4) completes the remaining 4 offscreen
        //    tiles (rows 2 and 3) and clears can_prepaint.
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(s.proxy.host_impl.resident_tiles(), 8);
        assert!(!s.proxy.can_prepaint());

        // 5. Scrolling down 100 px exposes rows 1..=3 which idle prepaint
        //    already rastered: draw needs 0 synchronous rasters and re-arms
        //    idle prepaint for the newly-in-interest row 4.
        assert!(s.proxy.scroll_viewport(down(100.0)));
        s.proxy
            .begin_frame_at(args(4), t0 + Duration::from_millis(48));
        s.proxy.begin_main_frame_aborted();
        let scrolled = s.viz.take();
        assert!(!frame_resources(&scrolled).is_empty());
        assert_eq!(
            s.proxy.host_impl.tiles_prepared().rastered,
            0,
            "prepainted offscreen tiles must avoid synchronous raster stall on scroll"
        );
        assert!(
            s.proxy.can_prepaint(),
            "scrolling deeper must re-arm idle prepaint for newly-in-interest offscreen rows"
        );

        // 6. A viewport resize commit defers idle prepaint by
        //    `PREPAINT_AFTER_RESIZE_DELAY` so continuous drags do not upload
        //    throwaway offscreen tiles between frames, while a subsequent
        //    scroll clears the debounce immediately.
        let t_resize = t0 + Duration::from_millis(64);
        s.host
            .set_viewport_rect_and_scale(Size::new(110, 110), 1.0, LocalSurfaceId::default());
        s.host
            .set_root_layer(layer(display_list(Color::rgb(0, 255, 0))));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(5), t_resize);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t_resize);
        s.viz.take();
        assert!(s.proxy.can_prepaint());
        assert_eq!(
            s.proxy.prepaint_ready_at(),
            Some(t_resize + PREPAINT_AFTER_RESIZE_DELAY)
        );
        assert!(
            !s.proxy
                .can_prepaint_at(t_resize + Duration::from_millis(16)),
            "prepaint must stay debounced during an active 60 Hz drag gap"
        );
        assert!(
            s.proxy
                .can_prepaint_at(t_resize + PREPAINT_AFTER_RESIZE_DELAY),
            "prepaint must become eligible once the post-resize pause elapses"
        );
        assert!(s.proxy.scroll_viewport(down(10.0)));
        s.proxy
            .begin_frame_at(args(6), t_resize + Duration::from_millis(16));
        s.proxy.begin_main_frame_aborted();
        s.viz.take();
        assert_eq!(
            s.proxy.prepaint_ready_at(),
            None,
            "scrolling after resize must clear the post-resize prepaint debounce"
        );
        assert!(
            s.proxy
                .can_prepaint_at(t_resize + Duration::from_millis(16)),
            "prepaint must resume immediately after a scroll"
        );
    }

    #[test]
    fn commit_deadline_scales_down_for_high_refresh_rate_intervals() {
        let cap = crate::DEFAULT_BEGIN_IMPL_FRAME_DEADLINE;
        assert_eq!(cap, Duration::from_millis(8));

        // 60 Hz (16.667 ms): half-interval is 8.333 ms > 8 ms -> keeps 8 ms.
        assert_eq!(
            effective_commit_deadline(cap, DEFAULT_BEGIN_FRAME_INTERVAL_MS),
            Duration::from_millis(8)
        );

        // 120 Hz (8.333 ms): clamps to half-interval (~4.167 ms).
        let at_120 = effective_commit_deadline(cap, 1000.0 / 120.0);
        assert!(at_120 >= Duration::from_micros(4_160) && at_120 <= Duration::from_micros(4_170));

        // 144 Hz (6.944 ms): clamps to half-interval (~3.472 ms).
        let at_144 = effective_commit_deadline(cap, 1000.0 / 144.0);
        assert!(at_144 >= Duration::from_micros(3_470) && at_144 <= Duration::from_micros(3_475));

        // Invalid / non-positive intervals fall back to the configured cap.
        assert_eq!(effective_commit_deadline(cap, 0.0), cap);
        assert_eq!(effective_commit_deadline(cap, -8.0), cap);
        assert_eq!(effective_commit_deadline(cap, f64::NAN), cap);
        assert_eq!(effective_commit_deadline(cap, f64::INFINITY), cap);

        // End-to-end through `ProxyImpl::begin_frame_at`: 120 Hz shrinks `commit_deadline()`.
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            begin_impl_frame_deadline: Some(cap),
            ..LayerTreeSettings::default()
        });
        let t0 = Instant::now();
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();
        s.proxy.begin_frame_at(
            BeginFrameArgs {
                sequence: 1,
                frame_time: 0.0,
                interval_ms: 1000.0 / 120.0,
                seen_at: ipc::TimeTicks::now(),
            },
            t0,
        );
        assert_eq!(s.proxy.commit_deadline(), Some(t0 + at_120));
    }

    #[test]
    fn begin_frame_observer_drives_vsync_without_waking_main_thread_and_respects_visibility_and_backpressure()
     {
        use crate::begin_frame_observers::ObserverId;

        let mut s = setup_drawing(false);
        let id1 = ObserverId::from_raw(1);
        let id2 = ObserverId::from_raw(2);
        let log = Arc::new(Mutex::new(Vec::<(u8, u64, Instant)>::new()));

        let log1 = Arc::clone(&log);
        s.proxy.observer_op(ObserverOp::Register {
            id: id1,
            notify: Box::new(move |a, t| log1.lock().unwrap().push((1, a.sequence, t))),
            needs: true,
        });
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);

        let log2 = Arc::clone(&log);
        s.proxy.observer_op(ObserverOp::Register {
            id: id2,
            notify: Box::new(move |a, t| log2.lock().unwrap().push((2, a.sequence, t))),
            needs: true,
        });
        // Already requesting `BeginFrame` from Viz: no redundant message.
        assert!(s.viz.take().is_empty());

        let t0 = Instant::now();
        s.proxy.begin_frame_at(args(1), t0);
        assert!(
            s.to_main.lock().unwrap().is_empty(),
            "observer-only BeginFrame must not wake an idle main thread"
        );
        // Under real/software VSync (`wait = false`), keep `NeedsBeginFrame(true)`
        // so continuous animation does not toggle the OS display link every frame.
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
        assert_eq!(
            *log.lock().unwrap(),
            [(1, 1, t0), (2, 1, t0)],
            "observers fire in registration order with the exact same frame instant"
        );
        log.lock().unwrap().clear();

        // While both observers are still `in_flight`, a second `BeginFrame` must
        // not double-dispatch to them (per-observer backpressure).
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        assert!(log.lock().unwrap().is_empty());
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);

        // Acknowledge only observer 1 (wants next) and observer 2 (done).
        s.proxy.observer_op(ObserverOp::Done {
            id: id1,
            needs_next: true,
        });
        s.proxy.observer_op(ObserverOp::Done {
            id: id2,
            needs_next: false,
        });
        assert!(s.viz.take().is_empty());

        let t2 = t1 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(3), t2);
        assert_eq!(*log.lock().unwrap(), [(1, 3, t2)]);
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);

        // Clearing `needs` turns off `BeginFrame` requests; re-enabling turns on.
        s.proxy.observer_op(ObserverOp::SetNeeds {
            id: id1,
            needs: false,
        });
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(false)]);
        s.proxy.observer_op(ObserverOp::SetNeeds {
            id: id1,
            needs: true,
        });
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);

        // Hiding the local root pauses `SetNeedsBeginFrame`; showing resumes it
        // (and sets `needs_redraw`, which the next `BeginFrame` clears).
        s.proxy.set_visible(false);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(false)]);
        s.proxy.set_visible(true);
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);
        s.proxy
            .begin_frame_at(args(4), t2 + Duration::from_millis(16));
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);

        // Unregistering the last active observer immediately stops `BeginFrame`s.
        s.proxy.observer_op(ObserverOp::Unregister { id: id1 });
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(false)]);
    }

    #[test]
    fn begin_frame_observer_pauses_while_in_flight_in_wait_for_all_mode() {
        use crate::begin_frame_observers::ObserverId;

        let mut s = setup_drawing(true);
        let id = ObserverId::from_raw(7);
        let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
        let seen_cb = Arc::clone(&seen);
        s.proxy.observer_op(ObserverOp::Register {
            id,
            notify: Box::new(move |a, _| seen_cb.lock().unwrap().push(a.sequence)),
            needs: true,
        });
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);

        // In headless back-to-back mode (`wait = true`), `BeginFrame` answers
        // immediately (no deadlock) and pauses `NeedsBeginFrame` while the
        // observer is `in_flight` so virtual frames do not spin ahead.
        let t0 = Instant::now();
        s.proxy.begin_frame_at(args(1), t0);
        assert!(s.to_main.lock().unwrap().is_empty());
        assert_eq!(*seen.lock().unwrap(), [1]);
        assert_eq!(
            s.viz.take(),
            [ToViz::DidNotProduceFrame, ToViz::NeedsBeginFrame(false)]
        );

        // Requesting another frame via `Done { needs_next: true }` re-arms Viz.
        s.proxy.observer_op(ObserverOp::Done {
            id,
            needs_next: true,
        });
        assert_eq!(s.viz.take(), [ToViz::NeedsBeginFrame(true)]);

        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        assert_eq!(*seen.lock().unwrap(), [1, 2]);
        assert_eq!(
            s.viz.take(),
            [ToViz::DidNotProduceFrame, ToViz::NeedsBeginFrame(false)]
        );

        // Finishing without needing another frame leaves Viz idle.
        s.proxy.observer_op(ObserverOp::Done {
            id,
            needs_next: false,
        });
        assert!(s.viz.take().is_empty());
    }

    struct FakeDecodeJob {
        cache: Arc<raster::RasterCache>,
        requests: Vec<raster::ImageDecodeRequest>,
        priority: DecodePriority,
        cancel: DecodeCancelToken,
        on_done: Option<Box<dyn FnOnce() + Send + 'static>>,
    }

    #[derive(Default)]
    struct FakeImageDecodeScheduler {
        jobs: Mutex<Vec<FakeDecodeJob>>,
        tokens: Mutex<Vec<DecodeCancelToken>>,
    }

    impl FakeImageDecodeScheduler {
        fn pending_count(&self) -> usize {
            self.jobs.lock().unwrap().len()
        }

        fn pending_priorities(&self) -> Vec<DecodePriority> {
            self.jobs
                .lock()
                .unwrap()
                .iter()
                .map(|j| j.priority)
                .collect()
        }

        fn token_cancelled(&self, index: usize) -> bool {
            self.tokens.lock().unwrap()[index].is_cancelled()
        }

        fn complete_next(&self, populate_cache: bool) -> bool {
            let job = {
                let mut jobs = self.jobs.lock().unwrap();
                if jobs.is_empty() {
                    return false;
                }
                jobs.remove(0)
            };
            if job.cancel.is_cancelled() {
                return true;
            }
            if populate_cache {
                for req in &job.requests {
                    job.cache.predecode_image(&req.image, &req.targets);
                }
            }
            if let Some(on_done) = job.on_done {
                on_done();
            }
            true
        }
    }

    impl ImageDecodeScheduler for FakeImageDecodeScheduler {
        fn is_async(&self) -> bool {
            true
        }

        fn schedule_batch(
            &self,
            cache: Arc<raster::RasterCache>,
            requests: Vec<raster::ImageDecodeRequest>,
            priority: DecodePriority,
            on_done: Box<dyn FnOnce() + Send + 'static>,
        ) -> DecodeCancelToken {
            let cancel = DecodeCancelToken::default();
            self.tokens.lock().unwrap().push(cancel.clone());
            self.jobs.lock().unwrap().push(FakeDecodeJob {
                cache,
                requests,
                priority,
                cancel: cancel.clone(),
                on_done: Some(on_done),
            });
            cancel
        }
    }

    pub(crate) fn large_test_png(seed: u8) -> gfx::ImageData {
        let mut pixels = Vec::with_capacity(64 * 64 * 4);
        let mut s = 0x9E37_79B9u32 ^ u32::from(seed);
        for _ in 0..(64 * 64) {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            pixels.extend_from_slice(&[(s >> 24) as u8, (s >> 16) as u8, (s >> 8) as u8, 255]);
        }
        let encoded =
            raster::encode_png(&pixels, Size::new(64, 64), gfx::AlphaType::Opaque).unwrap();
        let img = gfx::ImageData::new(encoded);
        assert!(
            raster::should_decode_async(&img),
            "test fixture must exceed async decode threshold"
        );
        img
    }

    fn display_list_with_image(
        color: Color,
        image: gfx::ImageData,
        dst: RectF,
    ) -> Arc<DisplayItemList> {
        display_list_with_images(color, vec![(image, dst)])
    }

    fn display_list_with_images(
        color: Color,
        images: Vec<(gfx::ImageData, RectF)>,
    ) -> Arc<DisplayItemList> {
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 300.0),
            flags: PaintFlags::fill(color),
        });
        for y in (0..10).map(|i| i as f32 * 32.0 + 1.0) {
            for x in (0..4).map(|i| i as f32 * 32.0 + 1.0) {
                list.push_op(PaintOp::DrawRect {
                    rect: RectF::new(x, y, 1.0, 1.0),
                    flags: PaintFlags::fill(Color::BLACK),
                });
            }
        }
        for (image, dst) in images {
            list.push_op(PaintOp::DrawImage {
                image,
                src: None,
                dst,
                filter: compositor_paint::FilterQuality::Medium,
                flags: None,
            });
        }
        list.finalize();
        Arc::new(list)
    }

    type DecodeNotifications = Arc<Mutex<Vec<(DecodeKind, u64)>>>;

    fn setup_async_decode(
        wait: bool,
        deadline: Option<Duration>,
    ) -> (Setup, Arc<FakeImageDecodeScheduler>, DecodeNotifications) {
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            gpu_tile_size: Size::new(64, 64),
            wait_for_all_pipeline_stages_before_draw: wait,
            begin_impl_frame_deadline: deadline,
            ..LayerTreeSettings::default()
        });
        let scheduler = Arc::new(FakeImageDecodeScheduler::default());
        let notified = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&notified);
        s.proxy.set_decode_scheduler(
            Arc::clone(&scheduler) as Arc<dyn ImageDecodeScheduler>,
            Arc::new(move |kind, generation| sink.lock().unwrap().push((kind, generation))),
        );
        (s, scheduler, notified)
    }

    #[test]
    fn pending_commit_scrolls_active_tree_at_60fps_and_merges_scroll_on_decode() {
        let deadline = Duration::from_millis(8);
        let (mut s, scheduler, notified) = setup_async_decode(false, Some(deadline));
        let t0 = Instant::now();

        // 1. Initial scrollable page without images activates synchronously.
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
        s.to_main.lock().unwrap().clear();
        let initial_frames = s.viz.take();
        assert!(
            initial_frames
                .iter()
                .any(|v| matches!(v, ToViz::Frame { top, .. } if *top == 0.0)),
            "initial frame draws at top 0: {initial_frames:?}"
        );

        // 2. Second commit carries a visible >= 8 KiB PNG + SwapPromise.
        let img = large_test_png(1);
        let (commit2_promise, commit2_calls) = promise();
        s.host.set_root_layer(layer(display_list_with_image(
            Color::rgb(0, 200, 0),
            img.clone(),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        s.proxy.set_needs_begin_main_frame(false);
        s.to_main.lock().unwrap().clear();
        s.viz.take();

        s.proxy.commit_at(
            commit(&mut s.host, vec![commit2_promise]),
            t1 + Duration::from_millis(2),
        );
        // Enters PendingCommit: schedules Visible decode, keeps REGULAR deadline,
        // blocks prepaint, and holds commit2's SwapPromise until activation.
        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Visible]);
        assert_eq!(s.proxy.commit_deadline(), Some(t1 + deadline));
        assert!(!s.proxy.can_prepaint());
        assert!(commit2_calls.lock().unwrap().is_empty());
        assert!(s.viz.take().is_empty());

        // 3. Slow decode outlasts the 8 ms REGULAR deadline: deadline answers Viz
        //    with DidNotProduceFrame without requesting idle BeginFrames, and
        //    prepaint stays gated while PendingCommit decodes.
        s.proxy.on_begin_frame_deadline();
        assert_eq!(s.proxy.commit_deadline(), None);
        assert!(!s.proxy.needs_begin_frame);
        assert!(
            !s.proxy.can_prepaint(),
            "must not start offscreen prepaint while PendingCommit decodes"
        );
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);

        // 4. Even if main thread wants another frame while decoding, no second
        //    BeginMainFrame starts until PendingCommit activates.
        s.proxy.set_needs_begin_main_frame(true);
        s.viz.take();
        s.proxy
            .begin_frame_at(args(3), t1 + Duration::from_millis(16));
        assert!(
            s.to_main.lock().unwrap().is_empty(),
            "must not start a second BeginMainFrame while PendingCommit decodes"
        );
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();

        // 5. User scrolls active_tree while PendingCommit is still decoding:
        //    draws smoothly at top = -30 without cancelling PendingCommit or
        //    prematurely fulfilling commit2's SwapPromise.
        assert!(s.proxy.scroll_viewport(down(30.0)));
        assert!(!scheduler.token_cancelled(0));
        s.viz.take();
        s.proxy
            .begin_frame_at(args(4), t1 + Duration::from_millis(32));
        assert!(
            s.to_main.lock().unwrap().is_empty(),
            "scroll while PendingCommit decodes must not start a second main frame"
        );
        let scroll_frame = s.viz.take();
        assert!(
            scroll_frame
                .iter()
                .any(|v| matches!(v, ToViz::Frame { top, .. } if *top == -30.0)),
            "active_tree must scroll smoothly at 60 fps while decoding: {scroll_frame:?}"
        );
        assert!(commit2_calls.lock().unwrap().is_empty());

        // 6. Worker finishes decoding: stale generation is ignored, matching
        //    generation activates commit 2 with accumulated scroll preserved.
        assert!(scheduler.complete_next(true));
        let done = std::mem::take(&mut *notified.lock().unwrap());
        assert_eq!(done.len(), 1);
        let (kind, generation) = done[0];
        assert_eq!(kind, DecodeKind::PendingCommit);

        s.proxy.on_image_decode_finished_at(
            DecodeKind::PendingCommit,
            generation + 99,
            t1 + Duration::from_millis(40),
        );
        assert!(
            s.proxy.pending_commit.is_some(),
            "stale generation must be ignored"
        );

        s.proxy.on_image_decode_finished_at(
            DecodeKind::PendingCommit,
            generation,
            t1 + Duration::from_millis(40),
        );
        assert!(s.proxy.pending_commit.is_none());
        assert!(
            s.proxy
                .host_impl
                .raster_cache()
                .is_image_ready(&img, raster::MipmapTarget::BaseOnly)
        );
        s.viz.take();

        // 7. Next BeginFrame draws commit 2 at -30 (no scroll jump!), fulfills
        //    commit2's SwapPromise, and sends BeginMainFrame with the +30 delta.
        s.proxy
            .begin_frame_at(args(5), t1 + Duration::from_millis(48));
        let final_frame = s.viz.take();
        assert!(
            final_frame
                .iter()
                .any(|v| matches!(v, ToViz::Frame { top, .. } if *top == -30.0)),
            "activated commit must keep accumulated scroll offset: {final_frame:?}"
        );
        assert_eq!(commit2_calls.lock().unwrap().len(), 1);
        assert!(commit2_calls.lock().unwrap()[0].is_some());
        let posted = std::mem::take(&mut *s.to_main.lock().unwrap());
        assert!(matches!(
            posted.as_slice(),
            [ToMainThread::BeginMainFrame { scroll: Some(delta), .. }] if delta.viewport == down(30.0)
        ));
    }

    /// `s`'s host shows `count` canvases over `page`, whose pictures another thread is to
    /// have sent.
    fn show_canvases_to_come(
        s: &mut Setup,
        page: PictureLayer,
        count: u64,
    ) -> Vec<crate::shared_image::ToCome> {
        let link = crate::GpuRasterLink::new(|_| Ok(()), |_| Err(protocol::viz::NoRegion::Gone));
        let canvases = crate::GpuCanvases::new(link, |_, _| None, |_| None, || ());
        let to_come = (0..count).map(|_| canvases.to_come(()));
        let (textures, to_come): (Vec<_>, Vec<_>) = to_come.unzip();
        let canvas = |(id, image)| {
            Layer::Texture(TextureLayer {
                id: LayerId(id),
                bounds: SizeF::new(50.0, 50.0),
                texture: Some(Texture::Image {
                    image,
                    size: Size::new(50, 50),
                }),
                nearest_neighbor: false,
                properties: Default::default(),
            })
        };
        let canvases = (2..).zip(textures).map(canvas);
        let layers = std::iter::once(Layer::from(page)).chain(canvases);
        s.host.set_layers(layers, Default::default());
        to_come
    }

    /// How many canvases are in the last frame, if there is one since last asked.
    fn canvases_drawn(viz: &Viz) -> Option<usize> {
        let frame = viz.2.lock().unwrap().take()?;
        let sizes = frame.resource_list.iter().map(|resource| resource.size);
        Some(sizes.filter(|size| *size == Size::new(50, 50)).count())
    }

    /// A commit that shows canvases another thread has yet to have drawn is held till they
    /// all are, its images decoded before; the page before it scrolls on meanwhile.
    #[test]
    fn a_commit_waits_for_its_canvases_while_the_page_scrolls() {
        let (mut s, scheduler, notified) = setup_async_decode(false, None);
        let now = Instant::now();
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.proxy.send_begin_main_frame(args(0));
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
        s.proxy.begin_frame_at(args(1), now);
        assert_eq!(canvases_drawn(&s.viz), Some(0));

        let page = layer(display_list_with_image(
            Color::rgb(0, 200, 0),
            large_test_png(1),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        ));
        let mut to_come = show_canvases_to_come(&mut s, page, 2);
        let next_told = |s: &mut Setup| {
            let told = std::mem::take(&mut *notified.lock().unwrap());
            let [(DecodeKind::PendingCommit, generation)] = told[..] else {
                panic!("{told:?}");
            };
            s.proxy
                .on_image_decode_finished_at(DecodeKind::PendingCommit, generation, now);
        };
        s.proxy.send_begin_main_frame(args(0));
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
        assert!(scheduler.complete_next(true));
        next_told(&mut s);
        assert!(s.proxy.pending_commit.is_some());

        assert!(s.proxy.scroll_viewport(down(30.0)));
        s.proxy.begin_frame_at(args(2), now);
        assert_eq!(canvases_drawn(&s.viz), Some(0));

        drop(to_come.pop());
        assert!(
            notified.lock().unwrap().is_empty(),
            "the first is waited for"
        );
        drop(to_come.pop());
        next_told(&mut s);
        assert!(s.proxy.pending_commit.is_none());
        s.proxy.begin_frame_at(args(3), now);
        assert_eq!(canvases_drawn(&s.viz), Some(2));
    }

    /// What Viz keeps of a hidden tab has its canvases as they were drawn last: what is
    /// committed and not drawn yet is, as the tab is hidden. Not if it was, or has none.
    #[test]
    fn a_hidden_tab_was_drawn_with_its_canvases_last_pictures() {
        let (mut s, _, _) = setup_async_decode(false, None);
        let page = || layer(display_list(Color::rgb(0, 200, 0)));
        let now = Instant::now();
        let committed = |s: &mut Setup| {
            s.proxy.send_begin_main_frame(args(0));
            s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
            s.viz.take();
        };
        drop(show_canvases_to_come(&mut s, page(), 2));
        committed(&mut s);
        assert_eq!(canvases_drawn(&s.viz), None, "no frame is due");
        s.proxy.set_visible(false);
        assert_eq!(canvases_drawn(&s.viz), Some(2));
        let sent = s.viz.take();
        assert!(matches!(sent[0], ToViz::Frame { .. }), "{sent:?}");
        assert!(!sent.contains(&ToViz::DidNotProduceFrame), "{sent:?}");

        // Drawn since, as it was shown again.
        s.proxy.set_visible(true);
        s.proxy.begin_frame_at(args(1), now);
        assert_eq!(canvases_drawn(&s.viz), Some(2));
        s.viz.take();
        s.proxy.set_visible(false);
        assert_eq!(canvases_drawn(&s.viz), None);
        let sent = s.viz.take();
        assert!(!sent.contains(&ToViz::DidNotProduceFrame), "{sent:?}");

        s.proxy.set_visible(true);
        s.host.set_layers([page()], Default::default());
        committed(&mut s);
        s.proxy.set_visible(false);
        assert_eq!(canvases_drawn(&s.viz), None, "no canvas is shown");
    }

    /// That frame is what a `BeginFrame` that waits for the main thread gets: no other.
    #[test]
    fn a_begin_frame_is_answered_once_as_a_tab_is_hidden() {
        let (mut s, _, _) = setup_async_decode(false, Some(Duration::from_secs(1)));
        let page = layer(display_list(Color::rgb(0, 200, 0)));
        let now = Instant::now();
        drop(show_canvases_to_come(&mut s, page, 1));
        s.proxy.send_begin_main_frame(args(0));
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
        s.proxy.begin_frame_at(args(1), now);
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(2), now);
        assert!(s.proxy.commit_deadline().is_some());
        // As what is scrolled while it waits.
        s.proxy.needs_redraw = true;
        s.viz.take();
        s.proxy.set_visible(false);
        let answers = |sent: &ToViz| !matches!(sent, ToViz::NeedsBeginFrame(_));
        let sent = s.viz.take();
        assert_eq!(
            sent.iter().filter(|sent| answers(sent)).count(),
            1,
            "{sent:?}"
        );
        assert!(s.proxy.commit_deadline().is_none());
        // Nor as the main thread does without that frame.
        s.proxy.begin_main_frame_aborted();
        let sent = s.viz.take();
        assert!(!sent.iter().any(answers), "{sent:?}");
    }

    /// A page is hidden while its commit waits for its canvases: once they have all come and
    /// are drawn. Not if it is shown again before.
    #[test]
    fn a_page_is_hidden_once_the_canvases_it_waits_for_are_drawn() {
        for shown_again in [false, true] {
            let (mut s, _, notified) = setup_async_decode(false, None);
            let page = layer(display_list(Color::rgb(0, 200, 0)));
            let now = Instant::now();
            let mut to_come = show_canvases_to_come(&mut s, page, 2);
            s.proxy.send_begin_main_frame(args(0));
            s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
            s.proxy.set_visible(false);
            if shown_again {
                s.proxy.set_visible(true);
            }
            while let Some(canvas) = to_come.pop() {
                assert!(s.proxy.is_visible() && s.proxy.pending_commit.is_some());
                drop(canvas);
                for (kind, generation) in std::mem::take(&mut *notified.lock().unwrap()) {
                    s.proxy.on_image_decode_finished_at(kind, generation, now);
                }
            }
            assert!(s.proxy.pending_commit.is_none());
            assert_eq!(s.proxy.is_visible(), shown_again);
            let drawn = (!shown_again).then_some(2);
            assert_eq!(canvases_drawn(&s.viz), drawn);
        }
    }

    /// Nor is a commit held that isn't drawn, as the page is hidden.
    #[test]
    fn a_hidden_pages_commit_waits_for_no_canvas() {
        let (mut s, _, notified) = setup_async_decode(false, None);
        let page = || layer(display_list(Color::rgb(0, 200, 0)));
        let now = Instant::now();
        s.proxy.set_visible(false);
        let _to_come = show_canvases_to_come(&mut s, page(), 1);
        s.proxy.send_begin_main_frame(args(0));
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
        assert!(s.proxy.pending_commit.is_none());
        assert!(notified.lock().unwrap().is_empty());
    }

    /// Where a frame waits for all that is in it, drawing one waits for its canvases: no
    /// frame names a picture before Viz was told of it.
    #[test]
    fn a_frame_is_sent_after_its_canvases() {
        let (mut s, _, notified) = setup_async_decode(true, None);
        let page = layer(display_list(Color::rgb(0, 200, 0)));
        let to_come = show_canvases_to_come(&mut s, page, 1);
        let committed = commit(&mut s.host, Vec::new());
        let texture = committed.layers.iter().find_map(|layer| match layer {
            Layer::Texture(layer) => layer.texture.clone(),
            _ => None,
        });
        let Some(Texture::Image { image, .. }) = texture else {
            panic!("{:?}", committed.layers);
        };
        let (viz, is_drawn) = (s.viz.clone(), Arc::new(AtomicBool::new(false)));
        std::thread::scope(|scope| {
            let is_drawn = is_drawn.clone();
            scope.spawn(move || {
                while image.waiting() == 0 && canvases_drawn(&viz).is_none() {
                    std::thread::yield_now();
                }
                is_drawn.store(canvases_drawn(&viz).is_some(), Ordering::Relaxed);
                drop(to_come);
            });
            s.proxy.set_needs_begin_main_frame(true);
            s.proxy.begin_frame_at(args(1), Instant::now());
            s.proxy.commit_at(committed, Instant::now());
        });
        assert!(!is_drawn.load(Ordering::Relaxed));
        assert_eq!(canvases_drawn(&s.viz), Some(1));
        assert!(notified.lock().unwrap().is_empty());
    }

    #[test]
    fn pending_commit_fast_decode_draws_within_deadline_and_programmatic_scroll_scans_new_tiles() {
        let deadline = Duration::from_millis(8);
        let (mut s, scheduler, notified) = setup_async_decode(false, Some(deadline));
        let t0 = Instant::now();

        // 1. Fast decode finishes inside the 8 ms REGULAR commit deadline and
        //    answers the SAME BeginFrame immediately.
        let top_img = large_test_png(2);
        let bottom_img = large_test_png(3);
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 300.0),
            flags: PaintFlags::fill(Color::WHITE),
        });
        list.push_op(PaintOp::DrawImage {
            image: top_img.clone(),
            src: None,
            dst: RectF::new(0.0, 0.0, 64.0, 64.0),
            filter: compositor_paint::FilterQuality::Medium,
            flags: None,
        });
        list.push_op(PaintOp::DrawImage {
            image: bottom_img.clone(),
            src: None,
            dst: RectF::new(0.0, 200.0, 64.0, 64.0),
            filter: compositor_paint::FilterQuality::Medium,
            flags: None,
        });
        list.finalize();
        let shared_list = Arc::new(list);

        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.host.set_root_layer(layer(Arc::clone(&shared_list)));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();

        s.proxy.commit_at(
            commit(&mut s.host, Vec::new()),
            t0 + Duration::from_millis(2),
        );
        assert_eq!(scheduler.pending_count(), 1);
        assert_eq!(s.proxy.commit_deadline(), Some(t0 + deadline));
        assert!(s.viz.take().is_empty());

        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        s.proxy
            .on_image_decode_finished_at(kind, generation, t0 + Duration::from_millis(4));
        assert_eq!(s.proxy.commit_deadline(), None);
        let drawn = s.viz.take();
        assert!(
            drawn.iter().any(|v| matches!(v, ToViz::Frame { .. })),
            "fast decode inside deadline must draw on the same BeginFrame: {drawn:?}"
        );

        // 2. Programmatic scrollTo on the EXACT same display list exposes
        //    unrastered tiles containing `bottom_img` at y = 200 -> triggers
        //    async Visible decode even though `rasters_like` is true.
        s.host.set_root_scroll_offset(down(180.0));
        s.host.set_needs_commit();
        s.proxy.set_needs_begin_main_frame(true);
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t1);
        assert_eq!(
            scheduler.pending_priorities(),
            [DecodePriority::Visible],
            "programmatic scroll into unrastered tiles must still decode asynchronously"
        );
        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        s.proxy.on_image_decode_finished_at(kind, generation, t1);
        assert!(
            s.viz
                .take()
                .iter()
                .any(|v| matches!(v, ToViz::Frame { .. }))
        );

        // 3. Small scroll staying inside already-resident tiles skips scanning
        //    and activates synchronously with 0 decode jobs.
        s.host.set_root_scroll_offset(down(185.0));
        s.host.set_needs_commit();
        s.proxy.set_needs_begin_main_frame(true);
        let t2 = t1 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(3), t2);
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t2);
        assert_eq!(scheduler.pending_count(), 0);
        assert!(
            s.viz
                .take()
                .iter()
                .any(|v| matches!(v, ToViz::Frame { .. }))
        );

        // 4. `wait_for_all_pipeline_stages_before_draw == true` always runs
        //    synchronously and never queues onto `ImageDecodeScheduler`.
        let (mut sync_s, sync_sched, _) = setup_async_decode(true, Some(deadline));
        sync_s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            large_test_png(4),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        sync_s.proxy.set_needs_begin_main_frame(true);
        sync_s.proxy.begin_frame_at(args(1), t0);
        sync_s.proxy.set_needs_begin_main_frame(false);
        sync_s.viz.take();
        sync_s
            .proxy
            .commit_at(commit(&mut sync_s.host, Vec::new()), t0);
        assert_eq!(sync_sched.pending_count(), 0);
        assert!(
            sync_s
                .viz
                .take()
                .iter()
                .any(|v| matches!(v, ToViz::Frame { .. }))
        );
    }

    #[test]
    fn pending_commit_handles_hide_context_lost_eviction_and_drop() {
        let deadline = Duration::from_millis(8);
        let t0 = Instant::now();

        // 1. SetVisible(false) cancels decode, commits & activates without
        //    rastering tiles, breaks input acks, and unlocks main frames.
        let (mut s, scheduler, _notified) = setup_async_decode(false, Some(deadline));
        let (ack_p, ack_calls) = input_ack_promise();
        let (swap_p, swap_calls) = promise();
        s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            large_test_png(5),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.proxy
            .commit_at(commit(&mut s.host, vec![ack_p, swap_p]), t0);
        assert_eq!(scheduler.pending_count(), 1);
        assert!(!scheduler.token_cancelled(0));

        s.proxy.set_visible(false);
        assert!(scheduler.token_cancelled(0));
        assert!(s.proxy.pending_commit.is_none());
        assert_eq!(s.proxy.host_impl.resident_tiles(), 0);
        assert_eq!(*ack_calls.lock().unwrap(), [None]);
        assert!(swap_calls.lock().unwrap().is_empty());
        assert!(!s.proxy.needs_begin_frame);
        assert_eq!(s.viz.take(), [ToViz::DidNotProduceFrame]);

        // Stale completion after hide is a no-op; unhiding draws the committed
        // tree, fulfills the non-input SwapPromise, and allows new main frames.
        s.proxy
            .on_image_decode_finished_at(DecodeKind::PendingCommit, 1, t0);
        s.proxy.set_visible(true);
        s.proxy.set_needs_begin_main_frame(true);
        s.to_main.lock().unwrap().clear();
        s.viz.take();
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        assert_eq!(
            *s.to_main.lock().unwrap(),
            [main_frame(2)],
            "main-frame pipeline must be unlocked after hide"
        );
        assert_eq!(swap_calls.lock().unwrap().len(), 1);
        assert!(swap_calls.lock().unwrap()[0].is_some());
        s.proxy.begin_main_frame_aborted();
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();

        // 2. ContextLost keeps PendingCommit alive (RasterCache is CPU memory).
        let (mut s2, sched2, notif2) = setup_async_decode(false, Some(deadline));
        s2.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            large_test_png(6),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s2.proxy.set_needs_begin_main_frame(true);
        s2.proxy.begin_frame_at(args(1), t0);
        s2.proxy.set_needs_begin_main_frame(false);
        s2.proxy.commit_at(commit(&mut s2.host, Vec::new()), t0);
        s2.proxy.did_lose_layer_tree_frame_sink();
        assert!(
            !sched2.token_cancelled(0),
            "GPU context loss must not cancel CPU image decoding"
        );
        assert!(s2.proxy.pending_commit.is_some());
        assert!(sched2.complete_next(true));
        let (kind, generation) = notif2.lock().unwrap().remove(0);
        s2.viz.take();
        s2.proxy.on_image_decode_finished_at(kind, generation, t0);
        assert!(s2.proxy.pending_commit.is_none());
        assert!(
            s2.viz
                .take()
                .iter()
                .any(|v| matches!(v, ToViz::Frame { .. }))
        );

        // 3. Cache eviction fallback: even if worker completion leaves the image
        //    uncached in RasterCache, PendingCommit activates unconditionally in
        //    one round and never re-schedules.
        let (mut s3, sched3, notif3) = setup_async_decode(false, Some(deadline));
        s3.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            large_test_png(7),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s3.proxy.set_needs_begin_main_frame(true);
        s3.proxy.begin_frame_at(args(1), t0);
        s3.proxy.set_needs_begin_main_frame(false);
        s3.proxy.commit_at(commit(&mut s3.host, Vec::new()), t0);
        assert!(sched3.complete_next(false));
        let (kind, generation) = notif3.lock().unwrap().remove(0);
        s3.proxy.on_image_decode_finished_at(kind, generation, t0);
        assert!(s3.proxy.pending_commit.is_none());
        assert_eq!(sched3.pending_count(), 0);

        // 4. Dropping ProxyImpl cancels any in-flight PendingCommit token.
        let (mut s4, sched4, _) = setup_async_decode(false, Some(deadline));
        s4.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            large_test_png(8),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s4.proxy.set_needs_begin_main_frame(true);
        s4.proxy.begin_frame_at(args(1), t0);
        s4.proxy.set_needs_begin_main_frame(false);
        s4.proxy.commit_at(commit(&mut s4.host, Vec::new()), t0);
        assert!(!sched4.token_cancelled(0));
        drop(s4);
        assert!(sched4.token_cancelled(0));
    }

    #[test]
    fn async_prepaint_defers_images_gates_can_prepaint_cancels_on_scroll_and_bounds_eviction() {
        let (mut s, scheduler, notified) =
            setup_async_decode(false, Some(Duration::from_millis(8)));
        let t0 = Instant::now();

        // Offscreen image at y = 140 (outside 100x100 viewport, inside interest rect).
        let offscreen_a = large_test_png(9);
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            offscreen_a.clone(),
            RectF::new(0.0, 140.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
        s.viz.take();

        // Initial commit had no visible uncached image: activates synchronously.
        assert_eq!(scheduler.pending_count(), 0);
        assert!(s.proxy.can_prepaint());
        let visible_tiles = s.proxy.host_impl.resident_tiles();
        let visible_mem = s.proxy.tile_memory();
        assert!(visible_tiles > 0);

        // 1. First prepaint chunk finds the offscreen image -> dispatches
        //    Prepaint decode, does not raster yet, keeps tile_memory exact,
        //    and gates `can_prepaint()` to prevent CompositorRunner spinning.
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Prepaint]);
        assert!(!s.proxy.can_prepaint());
        assert_eq!(s.proxy.host_impl.resident_tiles(), visible_tiles);
        assert_eq!(s.proxy.tile_memory(), visible_mem);

        // 2. Stale Prepaint generation ignored; matching generation re-enables
        //    prepaint so the next chunk rasters the cached offscreen tiles.
        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        assert_eq!(kind, DecodeKind::Prepaint);
        s.proxy
            .on_image_decode_finished_at(DecodeKind::Prepaint, generation + 5, t0);
        assert!(!s.proxy.can_prepaint());

        s.proxy
            .on_image_decode_finished_at(DecodeKind::Prepaint, generation, t0);
        assert!(s.proxy.can_prepaint());
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(scheduler.pending_count(), 0);
        assert!(s.proxy.host_impl.resident_tiles() > visible_tiles);

        // 3. Eviction termination guard: commit a new offscreen image; simulate
        //    cache eviction (`populate_cache = false`) on completion; next
        //    prepaint chunk must raster synchronously in 1 round without looping.
        let offscreen_b = large_test_png(10);
        s.host.set_root_layer(layer(display_list_with_image(
            Color::rgb(240, 240, 240),
            offscreen_b,
            RectF::new(0.0, 140.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t1);
        s.viz.take();
        let after_commit_tiles = s.proxy.host_impl.resident_tiles();

        s.proxy.prepaint_tiles_chunk();
        assert_eq!(scheduler.pending_count(), 1);
        assert!(scheduler.complete_next(false));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        s.proxy.on_image_decode_finished_at(kind, generation, t1);
        assert!(s.proxy.can_prepaint());
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(
            scheduler.pending_count(),
            0,
            "evicted prepaint image must not re-schedule infinitely"
        );
        assert!(s.proxy.host_impl.resident_tiles() > after_commit_tiles);

        // 4. Scrolling cancels an in-flight Prepaint decode batch and clears
        //    `prepaint_attempted`.
        let offscreen_c = large_test_png(11);
        s.host.set_root_layer(layer(display_list_with_image(
            Color::rgb(230, 230, 230),
            offscreen_c,
            RectF::new(0.0, 140.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        let t2 = t1 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(3), t2);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t2);
        s.viz.take();

        s.proxy.prepaint_tiles_chunk();
        let cancel_idx = scheduler.tokens.lock().unwrap().len() - 1;
        assert!(!scheduler.token_cancelled(cancel_idx));
        assert!(s.proxy.scroll_viewport(down(20.0)));
        assert!(
            scheduler.token_cancelled(cancel_idx),
            "scrolling must cancel stale Prepaint decode"
        );
        assert!(s.proxy.pending_prepaint.is_none());
        assert!(s.proxy.prepaint_attempted.is_empty());
    }

    /// Drawn again as the GPU process begins to, the tiles ask for their images
    /// anew: a decode for those there were is of no use.
    #[test]
    fn drawing_the_tiles_again_cancels_their_decodes() {
        let deadline = Some(Duration::from_millis(8));
        let (mut s, scheduler, _notified) = setup_async_decode(false, deadline);
        let now = Instant::now();
        s.host.set_viewport_scroll_node(Some(viewport_node()));
        s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            large_test_png(9),
            RectF::new(0.0, 140.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), now);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Prepaint]);
        assert!(!s.proxy.prepaint_attempted.is_empty());

        s.proxy.draw_tiles_again();
        assert!(scheduler.token_cancelled(0));
        assert!(s.proxy.prepaint_attempted.is_empty());
        assert_eq!(s.proxy.host_impl.resident_tiles(), 0);
    }

    #[test]
    fn scroll_checker_imaging_draws_non_image_at_60fps_fills_in_and_bounds_eviction() {
        let (mut s, scheduler, notified) =
            setup_async_decode(false, Some(Duration::from_millis(8)));
        let t0 = Instant::now();

        // 1. Scrollable 100x500 layer with an uncached >= 8 KiB PNG at y = 200
        //    (outside initial 100x100 viewport, with more unrastered tiles
        //    below y = 300 so `needs_prepaint()` stays true after scrolling to 180).
        let tall_layer = |color: Color, img: gfx::ImageData| -> PictureLayer {
            let mut list = DisplayItemList::new();
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(0.0, 0.0, 100.0, 500.0),
                flags: PaintFlags::fill(color),
            });
            for y in (0..15).map(|i| i as f32 * 32.0 + 1.0) {
                for x in (0..4).map(|i| i as f32 * 32.0 + 1.0) {
                    list.push_op(PaintOp::DrawRect {
                        rect: RectF::new(x, y, 1.0, 1.0),
                        flags: PaintFlags::fill(Color::BLACK),
                    });
                }
            }
            list.push_op(PaintOp::DrawImage {
                image: img,
                src: None,
                dst: RectF::new(0.0, 200.0, 64.0, 64.0),
                filter: compositor_paint::FilterQuality::Medium,
                flags: None,
            });
            list.finalize();
            PictureLayer {
                id: LayerId(1),
                bounds: SizeF::new(100.0, 500.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::WHITE,
                invalidation: None,
                properties: Default::default(),
            }
        };
        let img_a = large_test_png(21);
        s.host.set_viewport_scroll_node(Some(ScrollNode {
            container_bounds: SizeF::new(100.0, 100.0),
            bounds: SizeF::new(100.0, 500.0),
            user_scrollable_horizontal: false,
            user_scrollable_vertical: true,
            overscroll_behavior: crate::OverscrollBehavior::AUTO,
        }));
        s.host
            .set_root_layer(tall_layer(Color::WHITE, img_a.clone()));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
        s.viz.take();
        assert_eq!(scheduler.pending_count(), 0);
        assert_eq!(s.proxy.host_impl.incomplete_tile_count(), 0);

        // 2. Fast scroll down 180 px exposes y = 200 before prepaint runs:
        //    draws frame immediately (non-image content at 60 fps), marks
        //    exposed tile incomplete, schedules Visible Checker decode, and
        //    gates prepaint while Checker is in flight.
        assert!(s.proxy.scroll_viewport(down(180.0)));
        s.viz.take();
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        let scroll_out = s.viz.take();
        assert!(
            scroll_out
                .iter()
                .any(|v| matches!(v, ToViz::Frame { resources, .. } if !resources.is_empty())),
            "fast scroll must draw immediately with skipped image: {scroll_out:?}"
        );
        let tiles_after_scroll = s.proxy.host_impl.resident_tiles();
        assert!(s.proxy.host_impl.incomplete_tile_count() > 0);
        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Visible]);
        assert!(
            s.proxy.host_impl.needs_prepaint(),
            "offscreen tiles below viewport must leave needs_prepaint true"
        );
        assert!(!s.proxy.can_prepaint());

        // 3. Stale Checker generation is ignored; matching generation records
        //    keys in `checker_attempted`, invalidates visible incomplete tiles,
        //    and triggers a redraw that fills in the decoded image.
        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        assert_eq!(kind, DecodeKind::Checker);

        s.proxy
            .on_image_decode_finished_at(DecodeKind::Checker, generation + 7, t0);
        assert!(s.proxy.pending_checker.is_some());
        assert!(s.proxy.host_impl.incomplete_tile_count() > 0);

        s.proxy
            .on_image_decode_finished_at(DecodeKind::Checker, generation, t0);
        assert!(s.proxy.pending_checker.is_none());
        assert_eq!(s.proxy.host_impl.incomplete_tile_count(), 0);
        assert!(s.proxy.host_impl.resident_tiles() < tiles_after_scroll);
        assert!(s.proxy.needs_redraw);
        assert!(s.proxy.needs_begin_frame);
        s.viz.take();

        s.proxy
            .begin_frame_at(args(3), t0 + Duration::from_millis(32));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        let filled = s.viz.take();
        assert!(
            filled.iter().any(|v| matches!(v, ToViz::Frame { .. })),
            "Checker completion must redraw filled tiles: {filled:?}"
        );
        assert_eq!(
            s.proxy.host_impl.resident_tiles(),
            tiles_after_scroll,
            "invalidated incomplete tiles must be re-rastered on the fill-in frame"
        );
        assert_eq!(s.proxy.host_impl.incomplete_tile_count(), 0);
        assert_eq!(scheduler.pending_count(), 0);

        // 4. Cache eviction termination guard: scroll back to 0 and commit a
        //    new layer with a fresh offscreen image at y = 200; scroll down ->
        //    Checker completes with `populate_cache = false` (evicted!) -> next
        //    redraw sees key in `checker_attempted` and fills synchronously in 1 round.
        assert!(s.proxy.scroll_viewport(down(-180.0)));
        let img_b = large_test_png(22);
        s.host.set_root_scroll_offset(down(0.0));
        s.host.set_root_layer(layer(display_list_with_image(
            Color::rgb(245, 245, 245),
            img_b.clone(),
            RectF::new(0.0, 200.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        let t1 = t0 + Duration::from_millis(48);
        s.proxy.begin_frame_at(args(4), t1);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t1);
        s.viz.take();
        assert_eq!(scheduler.pending_count(), 0);

        assert!(s.proxy.scroll_viewport(down(180.0)));
        s.proxy
            .begin_frame_at(args(6), t1 + Duration::from_millis(32));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        s.viz.take();
        assert!(s.proxy.host_impl.incomplete_tile_count() > 0);
        assert_eq!(scheduler.pending_count(), 1);

        // Complete without populating RasterCache -> simulates LRU eviction.
        assert!(scheduler.complete_next(false));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        assert_eq!(kind, DecodeKind::Checker);
        s.proxy.on_image_decode_finished_at(kind, generation, t1);
        assert!(s.proxy.needs_redraw);
        s.viz.take();

        s.proxy
            .begin_frame_at(args(7), t1 + Duration::from_millis(48));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        assert_eq!(
            scheduler.pending_count(),
            0,
            "evicted CheckerImaging image must fall back synchronously after 1 attempt"
        );
        assert_eq!(s.proxy.host_impl.incomplete_tile_count(), 0);

        // 5. Scroll away before Checker completes -> no wasted redraw while
        //    offscreen; scrolling back clears and re-rasters the stale
        //    incomplete tile with the now-cached image.
        let img_c = large_test_png(23);
        s.host.set_root_layer(layer(display_list_with_image(
            Color::rgb(235, 235, 235),
            img_c.clone(),
            RectF::new(0.0, 200.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        let t2 = t1 + Duration::from_millis(64);
        s.proxy.begin_frame_at(args(8), t2);
        s.proxy.set_needs_begin_main_frame(false);
        // Move viewport back to 0 before committing so img_c starts offscreen.
        assert!(s.proxy.scroll_viewport(down(-180.0)));
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t2);
        s.viz.take();
        assert_eq!(scheduler.pending_count(), 0);

        // Scroll down to expose img_c -> marks tile incomplete & schedules Checker.
        assert!(s.proxy.scroll_viewport(down(180.0)));
        s.proxy
            .begin_frame_at(args(9), t2 + Duration::from_millis(16));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        s.viz.take();
        assert!(s.proxy.host_impl.incomplete_tile_count() > 0);
        assert_eq!(scheduler.pending_count(), 1);

        // Scroll back to y = 0 BEFORE Checker finishes.
        assert!(s.proxy.scroll_viewport(down(-180.0)));
        s.proxy
            .begin_frame_at(args(10), t2 + Duration::from_millis(32));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        s.viz.take();
        assert!(!s.proxy.needs_redraw);

        // Checker finishes while incomplete tile is offscreen -> no wasted redraw.
        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        s.proxy.on_image_decode_finished_at(kind, generation, t2);
        assert!(
            !s.proxy.needs_redraw,
            "offscreen incomplete tile must not force a redraw while out of view"
        );
        assert!(s.proxy.host_impl.incomplete_tile_count() > 0);

        // Scroll back down to y = 180 -> `retry_incomplete_visible` re-rasters
        // the tile with the now-cached image and clears `incomplete_images`.
        assert!(s.proxy.scroll_viewport(down(180.0)));
        s.proxy
            .begin_frame_at(args(11), t2 + Duration::from_millis(48));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        assert_eq!(s.proxy.host_impl.incomplete_tile_count(), 0);
        assert_eq!(scheduler.pending_count(), 0);

        // 6. SetVisible(false) cancels an in-flight Checker batch.
        let img_d = large_test_png(24);
        assert!(s.proxy.scroll_viewport(down(-180.0)));
        s.host.set_root_layer(layer(display_list_with_image(
            Color::rgb(225, 225, 225),
            img_d,
            RectF::new(0.0, 200.0, 64.0, 64.0),
        )));
        s.proxy.set_needs_begin_main_frame(true);
        let t3 = t2 + Duration::from_millis(64);
        s.proxy.begin_frame_at(args(12), t3);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t3);
        s.viz.take();

        assert!(s.proxy.scroll_viewport(down(180.0)));
        s.proxy
            .begin_frame_at(args(13), t3 + Duration::from_millis(16));
        if s.proxy.main_frame_in_flight {
            s.proxy.begin_main_frame_aborted();
        }
        let cancel_idx = scheduler.tokens.lock().unwrap().len() - 1;
        assert!(!scheduler.token_cancelled(cancel_idx));
        s.proxy.set_visible(false);
        assert!(scheduler.token_cancelled(cancel_idx));
        assert!(s.proxy.pending_checker.is_none());
        assert!(s.proxy.checker_attempted.is_empty());
    }

    /// A frame waits for the tiles its clips show, and no more: the pixel a
    /// clip starts in is shown whole, as Viz cuts to whole ones.
    #[test]
    fn the_tiles_a_clip_shows_are_rastered_before_the_frame_is_drawn() {
        for (top, rows) in [(63.5, 2), (64.5, 1)] {
            let mut s = setup_drawing(false);
            let mut trees = PropertyTrees::default();
            trees.clip.push(crate::ClipNode {
                parent: Some(crate::ClipNodeId(0)),
                transform: crate::TransformNodeId(0),
                rect: Some(RectF::new(0.0, top, 100.0, 20.0)),
                radii: Default::default(),
                paths: None,
            });
            // Its first row of tiles ends 63 down.
            let mut layer = layer(display_list(Color::rgb(0, 128, 0)));
            layer.properties.clip = crate::ClipNodeId(1);
            s.host.set_layers(vec![layer], trees);
            s.proxy.set_needs_begin_main_frame(true);
            s.proxy.begin_frame(args(1));
            s.proxy.commit(commit(&mut s.host, Vec::new()));
            let resident = s.proxy.host_impl.resident_resources();
            assert_eq!(resident.len(), rows * 2, "clip at {top}");
        }
    }

    /// An image a clip leaves nothing of in view isn't one the frame waits
    /// for, nor its next frame one to have ready: a background fixed to the
    /// viewport is as big as that, whatever its box shows of it.
    #[test]
    fn an_image_clipped_out_of_view_is_not_waited_for() {
        for (top, decoded) in [(70.0, vec![]), (40.0, vec![DecodePriority::Visible])] {
            let (mut s, scheduler, _notified) =
                setup_async_decode(false, Some(Duration::from_millis(8)));
            let t0 = Instant::now();
            let image = large_test_png(41);
            let mut trees = PropertyTrees::default();
            trees.clip.push(crate::ClipNode {
                parent: Some(crate::ClipNodeId(0)),
                transform: crate::TransformNodeId(0),
                rect: Some(RectF::new(0.0, top, 100.0, 20.0)),
                radii: Default::default(),
                paths: None,
            });
            let mut layer = layer(display_list_with_image(
                Color::WHITE,
                image.clone(),
                RectF::new(0.0, 0.0, 60.0, 60.0),
            ));
            layer.properties.clip = crate::ClipNodeId(1);
            s.host.set_layers(vec![layer], trees);
            s.host.set_animated_next_frames(vec![(image.id, 1)]);
            s.proxy.set_needs_begin_main_frame(true);
            s.proxy.begin_frame_at(args(1), t0);
            s.proxy.set_needs_begin_main_frame(false);
            s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
            assert_eq!(scheduler.pending_priorities(), decoded, "clip at {top}");
            assert!(s.proxy.pending_animated_prefetch.is_none());
        }
    }

    #[test]
    fn animated_next_frame_prefetch_predecodes_at_prepaint_priority_and_dedups_with_next_commit() {
        let (mut s, scheduler, notified) =
            setup_async_decode(false, Some(Duration::from_millis(8)));
        let t0 = Instant::now();

        let anim_f0 = large_test_png(31);
        let anim_f1 = anim_f0.with_frame_index(1);
        let anim_f2 = anim_f0.with_frame_index(2);

        // 1. Commit frame 0 carrying `animated_next_frames = [(id, 1)]`.
        s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            anim_f0.clone(),
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s.host.set_animated_next_frames(vec![(anim_f0.id, 1)]);
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Visible]);

        // Frame 0 finishes -> activates and immediately queues 1-frame lookahead
        // prefetch at `Prepaint` priority without blocking `can_prepaint()`.
        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        assert_eq!(kind, DecodeKind::PendingCommit);
        s.proxy.on_image_decode_finished_at(kind, generation, t0);
        s.viz.take();

        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Prepaint]);
        assert!(s.proxy.pending_animated_prefetch.is_some());
        assert!(
            s.proxy.can_prepaint(),
            "animated prefetch must not block offscreen tile prepaint"
        );
        {
            let jobs = scheduler.jobs.lock().unwrap();
            assert_eq!(jobs[0].requests.len(), 1);
            assert_eq!(jobs[0].requests[0].image.id, anim_f0.id);
            assert_eq!(jobs[0].requests[0].image.frame_index, 1);
        }

        // 2. Prefetch completes before Commit 2 -> stale gen ignored, matching
        //    gen clears slot, and Commit 2 (frame 1) activates SYNCHRONOUSLY!
        assert!(scheduler.complete_next(true));
        let (kind, generation) = notified.lock().unwrap().remove(0);
        assert_eq!(kind, DecodeKind::AnimatedPrefetch);
        s.proxy
            .on_image_decode_finished_at(DecodeKind::AnimatedPrefetch, generation + 3, t0);
        assert!(s.proxy.pending_animated_prefetch.is_some());
        s.proxy
            .on_image_decode_finished_at(DecodeKind::AnimatedPrefetch, generation, t0);
        assert!(s.proxy.pending_animated_prefetch.is_none());

        s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            anim_f1,
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s.host.set_animated_next_frames(vec![(anim_f0.id, 2)]);
        s.proxy.set_needs_begin_main_frame(true);
        let t1 = t0 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(2), t1);
        s.proxy.set_needs_begin_main_frame(false);
        s.viz.take();
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t1);
        // Frame 1 was already predecoded -> draws synchronously on the same
        // BeginFrame and queues Prepaint prefetch for frame 2!
        assert!(
            s.viz
                .take()
                .iter()
                .any(|v| matches!(v, ToViz::Frame { .. })),
            "prefetched frame 1 must activate and draw synchronously"
        );
        assert_eq!(scheduler.pending_priorities(), [DecodePriority::Prepaint]);
        let prefetch2_token_idx = scheduler.tokens.lock().unwrap().len() - 1;
        assert!(!scheduler.token_cancelled(prefetch2_token_idx));

        // 3. Commit 3 (frame 2) arrives BEFORE frame 2 prefetch finishes:
        //    schedules Visible decode first, then cancels stale prefetch token.
        s.host.set_root_layer(layer(display_list_with_image(
            Color::WHITE,
            anim_f2,
            RectF::new(0.0, 0.0, 64.0, 64.0),
        )));
        s.host.set_animated_next_frames(vec![(anim_f0.id, 3)]);
        s.proxy.set_needs_begin_main_frame(true);
        let t2 = t1 + Duration::from_millis(16);
        s.proxy.begin_frame_at(args(3), t2);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t2);
        assert!(scheduler.token_cancelled(prefetch2_token_idx));
        assert!(s.proxy.pending_animated_prefetch.is_none());
        assert!(s.proxy.pending_commit.is_some());

        // 4. SetVisible(false) cancels any in-flight animated prefetch.
        assert!(scheduler.complete_next(true)); // cancelled prefetch2 skipped
        assert!(scheduler.complete_next(true)); // PendingCommit frame 2
        let (kind, generation) = notified.lock().unwrap().remove(0);
        s.proxy.on_image_decode_finished_at(kind, generation, t2);
        assert!(s.proxy.pending_animated_prefetch.is_some());
        let prefetch3_token_idx = scheduler.tokens.lock().unwrap().len() - 1;
        assert!(!scheduler.token_cancelled(prefetch3_token_idx));
        s.proxy.set_visible(false);
        assert!(scheduler.token_cancelled(prefetch3_token_idx));
        assert!(s.proxy.pending_animated_prefetch.is_none());
    }

    /// What the GPU process has of an image, whichever page drew it, isn't
    /// decoded again: for the frame that shows it, for the tiles that are yet to
    /// be seen, or ahead of an animation, which comes round to it.
    #[test]
    fn an_image_on_the_gpu_is_decoded_for_no_page() {
        let sent = Gpu::new();
        let mut gpu = GpuRaster::new(Some(sent.link()), None);
        let image_bytes = 1 << 20;
        assert!(gpu.told(GpuRasterClientMsg::On {
            image_bytes,
            canvas_bytes: 0
        }));
        let (seen, below) = (large_test_png(61), large_test_png(62));
        let (visible, ahead) = (DecodePriority::Visible, DecodePriority::Prepaint);
        for expected in [vec![visible, ahead], vec![]] {
            let deadline = Some(Duration::from_millis(8));
            let (mut s, scheduler, notified) = setup_async_decode(false, deadline);
            s.proxy.gpu = gpu;
            let now = Instant::now();
            let at = |y| RectF::new(0.0, y, 64.0, 64.0);
            let images = vec![(seen.clone(), at(0.0)), (below.clone(), at(140.0))];
            let list = display_list_with_images(Color::WHITE, images);
            s.host.set_root_layer(layer(list));
            s.host.set_animated_next_frames(vec![(seen.id, 0)]);
            s.proxy.set_needs_begin_main_frame(true);
            s.proxy.begin_frame_at(args(1), now);
            s.proxy.set_needs_begin_main_frame(false);
            s.proxy.commit_at(commit(&mut s.host, Vec::new()), now);
            let mut decodes = Vec::new();
            loop {
                decodes.extend(scheduler.pending_priorities());
                while scheduler.complete_next(true) {}
                for (kind, generation) in std::mem::take(&mut *notified.lock().unwrap()) {
                    s.proxy.on_image_decode_finished_at(kind, generation, now);
                }
                if !s.proxy.host_impl.needs_prepaint() {
                    break;
                }
                s.proxy.prepaint_tiles_chunk();
            }
            assert_eq!(decodes, expected);
            gpu = std::mem::take(&mut s.proxy.gpu);
        }
    }

    /// In a fast scroll the GPU process draws the tiles without the images that
    /// are yet to be decoded, and again with them, though they were let go of
    /// since; those that it has are seen at once.
    #[test]
    fn a_fast_scroll_waits_for_no_image_the_gpu_process_draws() {
        let sent = Gpu::new();
        let mut gpu = GpuRaster::new(Some(sent.link()), None);
        let image_bytes = 1 << 20;
        assert!(gpu.told(GpuRasterClientMsg::On {
            image_bytes,
            canvas_bytes: 0
        }));
        let (image, let_go) = (large_test_png(63), large_test_png(64));
        for (image, left_out, is_kept) in [
            (&image, true, true),
            (&image, false, true),
            (&let_go, true, false),
            (&let_go, false, false),
        ] {
            let deadline = Some(Duration::from_millis(8));
            let (mut s, scheduler, notified) = setup_async_decode(false, deadline);
            s.proxy.gpu = gpu;
            let start = Instant::now();
            let frame_at = |s: &mut Setup, n: u64| {
                let now = start + Duration::from_millis(16 * n);
                s.proxy.begin_frame_at(args(n), now);
            };
            let at = RectF::new(0.0, 200.0, 64.0, 64.0);
            let list = display_list_with_image(Color::WHITE, image.clone(), at);
            s.host.set_viewport_scroll_node(Some(viewport_node()));
            s.host.set_root_layer(layer(list));
            s.proxy.set_needs_begin_main_frame(true);
            frame_at(&mut s, 1);
            s.proxy.set_needs_begin_main_frame(false);
            s.proxy.commit_at(commit(&mut s.host, Vec::new()), start);
            assert!(s.proxy.scroll_viewport(down(180.0)));
            frame_at(&mut s, 2);
            assert_eq!(s.proxy.host_impl.incomplete_tile_count() > 0, left_out);
            assert_eq!(scheduler.pending_count(), usize::from(left_out));
            if left_out {
                s.proxy.begin_main_frame_aborted();
                assert!(scheduler.complete_next(is_kept));
                let (kind, generation) = notified.lock().unwrap().remove(0);
                s.proxy.on_image_decode_finished_at(kind, generation, start);
                sent.take();
                frame_at(&mut s, 3);
                let sent = sent.take();
                assert!(matches!(
                    sent[..],
                    [.., GpuRasterMsg::Images(_), GpuRasterMsg::Draw(_)]
                ));
                assert!(s.proxy.host_impl.tiles_prepared().on_gpu > 0);
                let Some(GpuRasterMsg::Draw(whole)) = sent.last() else {
                    panic!("a batch");
                };
                let frame = s.viz.2.lock().unwrap();
                let shown = &frame.as_ref().unwrap().resource_list;
                assert!(whole.tiles.iter().all(|tile| {
                    let mut shown = shown.iter();
                    shown.any(|one| one.shared_image.mailbox == tile.mailbox)
                }));
                assert_eq!(s.proxy.host_impl.incomplete_tile_count(), 0);
                assert_eq!(scheduler.pending_count(), 0);
            }
            gpu = std::mem::take(&mut s.proxy.gpu);
        }
    }

    /// Where the GPU process draws, the tiles are of another size, a few of
    /// which are prepainted at a time. Once it draws no more, what is seen is
    /// there for the next frame all the same, though the tiles that aren't were
    /// to be drawn first.
    #[test]
    fn the_gpu_processs_tiles_are_of_a_size_of_their_own() {
        let sent = Gpu::new();
        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 40,
            gpu_tile_size: Size::new(100, 36),
            wait_for_all_pipeline_stages_before_draw: false,
            num_raster_threads: 3,
            ..LayerTreeSettings::default()
        });
        s.proxy.gpu = GpuRaster::new(Some(sent.link()), None);
        assert!(s.proxy.gpu.told(GpuRasterClientMsg::On {
            image_bytes: 0,
            canvas_bytes: 0
        }));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.begin_frame(args(2));
        let frames = |s: &Setup| -> Vec<usize> {
            let sent = s.viz.take().into_iter();
            sent.filter_map(|to_viz| match to_viz {
                ToViz::Frame { resources, .. } => Some(resources.len()),
                _ => None,
            })
            .collect()
        };
        // From 0, 35 and 69.
        assert_eq!(frames(&s), [3]);
        assert_eq!(s.proxy.host_impl.resident_tiles(), 3);
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(s.proxy.host_impl.resident_tiles(), 5);
        assert_eq!(s.proxy.host_impl.tiles_prepared().on_gpu, 2);

        s.proxy.gpu.told(GpuRasterClientMsg::Off);
        s.proxy.prepaint_tiles_chunk();
        assert_eq!(s.proxy.host_impl.resident_tiles(), 4);
        assert_eq!(s.proxy.host_impl.tiles_prepared().on_gpu, 0);
        s.proxy.needs_redraw = true;
        s.proxy.begin_frame(args(3));
        assert_eq!(frames(&s), [9]);
    }

    fn drawn_with_settings(settings: LayerTreeSettings, content_height: f32) -> Setup {
        let wait = settings.wait_for_all_pipeline_stages_before_draw;
        let mut s = setup_with_settings(settings);
        s.host.set_document_id(DocumentId(1));
        s.host.set_viewport_scroll_node(Some(ScrollNode {
            container_bounds: SizeF::new(100.0, 100.0),
            bounds: SizeF::new(100.0, content_height),
            user_scrollable_horizontal: true,
            user_scrollable_vertical: true,
            overscroll_behavior: crate::OverscrollBehavior::AUTO,
        }));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame(args(1));
        s.proxy.commit(commit(&mut s.host, Vec::new()));
        s.proxy.set_needs_begin_main_frame(false);
        if !wait {
            s.proxy.begin_frame(args(1));
        }
        s.viz.take();
        s.to_main.lock().unwrap().clear();
        s
    }

    #[test]
    fn smooth_wheel_lines_animates_retargets_and_emits_scrollend_on_completion() {
        let mut s = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                smooth_scroll_gestures: true,
                ..LayerTreeSettings::default()
            },
            1000.0,
        );
        let t0 = Instant::now();
        s.proxy.handle_input_event_at(
            InputEvent::wheel_with_phase(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Lines { x: 0.0, y: 3.0 },
                protocol::input::WheelPhase::Moved,
            ),
            t0,
        );
        assert_eq!(
            offset(&s),
            0.0,
            "smooth wheel starts animating from current offset"
        );
        assert!(s.proxy.host_impl.has_active_scroll_animations());

        // Mid-way frame ticks forward monotonically without premature scrollend.
        let t1 = t0 + Duration::from_millis(60);
        s.proxy.begin_frame_at(args(2), t1);
        let mid = offset(&s);
        assert!(mid > 0.0 && mid < 120.0, "mid={mid}");
        s.proxy.begin_main_frame_aborted();
        if let ToMainThread::BeginMainFrame {
            scroll: Some(d), ..
        } = last_to_main(&s)
        {
            assert!(d.scrollend_targets.is_empty());
        }

        // Second notch retargets smoothly to 240 without dipping backward.
        s.proxy.handle_input_event_at(
            InputEvent::wheel_with_phase(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Lines { x: 0.0, y: 3.0 },
                protocol::input::WheelPhase::Moved,
            ),
            t1,
        );
        // Idle deadline at +100ms must NOT emit scrollend while animation runs.
        s.proxy
            .on_scrollend_deadline(t1 + Duration::from_millis(110));
        assert!(!s.proxy.host_impl.scroll_needs_main_frame() || offset(&s) < 240.0);

        let t2 = t1 + Duration::from_millis(50);
        s.proxy.begin_frame_at(args(3), t2);
        let after_retarget = offset(&s);
        assert!(
            after_retarget > mid && after_retarget < 240.0,
            "mid={mid}, after_retarget={after_retarget}"
        );
        s.proxy.begin_main_frame_aborted();

        // Final frame lands at exact 240 and delivers viewport scrollend.
        let t_end = t1 + Duration::from_millis(500);
        s.proxy.begin_frame_at(args(4), t_end);
        assert_eq!(offset(&s), 240.0);
        assert!(!s.proxy.host_impl.has_active_scroll_animations());
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => {
                assert_eq!(delta.scrollend_targets, vec![ElementId::VIEWPORT]);
            }
            other => panic!("expected BeginMainFrame with scrollend, got {other:?}"),
        }
    }

    #[test]
    fn touchpad_pixels_respects_wheel_phase_and_idle_timeout_for_scrollend() {
        let mut s = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                smooth_scroll_gestures: true,
                ..LayerTreeSettings::default()
            },
            1000.0,
        );
        let t0 = Instant::now();
        // Phase-tracked trackpad gesture (`Started` -> `Moved` -> long pause -> `Ended`).
        s.proxy.handle_input_event_at(
            InputEvent::wheel_with_phase(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 0.0 },
                protocol::input::WheelPhase::Started,
            ),
            t0,
        );
        s.proxy.handle_input_event_at(
            InputEvent::wheel_with_phase(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 60.0 },
                protocol::input::WheelPhase::Moved,
            ),
            t0 + Duration::from_millis(10),
        );
        assert_eq!(offset(&s), 60.0, "Pixels touchpad scroll is 1:1 instant");
        assert!(
            s.proxy.scrollend_deadline().is_none(),
            "phase-tracked gesture must not arm premature 100 ms idle timeout"
        );
        // Drain scroll delta without scrollend.
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(250));
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => assert!(delta.scrollend_targets.is_empty()),
            other => panic!("expected BeginMainFrame, got {other:?}"),
        }
        s.proxy.begin_main_frame_aborted();

        // Zero-delta `Ended` immediately flushes `scrollend`.
        s.proxy.handle_input_event_at(
            InputEvent::wheel_with_phase(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 0.0 },
                protocol::input::WheelPhase::Ended,
            ),
            t0 + Duration::from_millis(260),
        );
        s.proxy
            .begin_frame_at(args(3), t0 + Duration::from_millis(276));
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => assert_eq!(delta.scrollend_targets, vec![ElementId::VIEWPORT]),
            other => panic!("expected BeginMainFrame with scrollend, got {other:?}"),
        }
        s.proxy.begin_main_frame_aborted();

        // Phase-less `WheelPhase::None` arms 100 ms idle deadline.
        let t1 = t0 + Duration::from_millis(400);
        s.proxy.handle_input_event_at(
            InputEvent::wheel(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 40.0 },
            ),
            t1,
        );
        let due = s.proxy.scrollend_deadline().expect("100 ms idle deadline");
        s.proxy
            .begin_frame_at(args(4), t1 + Duration::from_millis(16));
        s.proxy.begin_main_frame_aborted();
        s.proxy
            .on_scrollend_deadline(t1 + Duration::from_millis(50));
        assert!(s.proxy.scrollend_deadline().is_some(), "not due yet");
        s.proxy.on_scrollend_deadline(due);
        assert!(s.proxy.scrollend_deadline().is_none());
        s.proxy
            .begin_frame_at(args(5), due + Duration::from_millis(16));
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => assert_eq!(delta.scrollend_targets, vec![ElementId::VIEWPORT]),
            other => panic!("expected BeginMainFrame with scrollend, got {other:?}"),
        }
    }

    #[test]
    fn main_thread_smooth_scroll_command_animates_and_cancel_resets_synced_offset() {
        // Explicit CSS/JS smooth scroll animates even when `smooth_scroll_gestures` is false.
        let mut s = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                smooth_scroll_gestures: false,
                ..LayerTreeSettings::default()
            },
            1000.0,
        );
        let t0 = Instant::now();
        s.host.queue_smooth_scroll(crate::SmoothScrollCommand {
            target: crate::SmoothScrollTarget::Viewport,
            op: crate::SmoothScrollOp::AnimateTo(down(400.0)),
        });
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(2), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
        assert!(s.proxy.host_impl.has_active_scroll_animations());
        assert_eq!(offset(&s), 0.0);

        let t1 = t0 + Duration::from_millis(80);
        s.proxy.begin_frame_at(args(3), t1);
        let mid = offset(&s);
        assert!(mid > 0.0 && mid < 400.0, "mid={mid}");

        // While the main frame from `args(3)` is in flight, compositor ticks
        // `args(4)` creating an unsent animation delta.
        let t2 = t1 + Duration::from_millis(40);
        s.proxy.begin_frame_at(args(4), t2);
        assert!(offset(&s) > mid);

        // Main thread overrides with instant scroll to 100 + Cancel: compositor
        // must cancel animation and reset `SyncedScrollOffset` (dropping the
        // unsent animation delta) cleanly to 100.
        s.host.set_root_scroll_offset(down(100.0));
        s.host.queue_smooth_scroll(crate::SmoothScrollCommand {
            target: crate::SmoothScrollTarget::Viewport,
            op: crate::SmoothScrollOp::Cancel,
        });
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t2);
        assert!(!s.proxy.host_impl.has_active_scroll_animations());
        assert_eq!(offset(&s), 100.0);
    }

    #[test]
    fn overlay_scrollbar_reveals_on_scroll_draws_dual_layer_quads_fades_and_sleeps() {
        use crate::overlay_scrollbar::{
            SCROLLBAR_FADE_DELAY, SCROLLBAR_FADE_DURATION, SCROLLBAR_HALO_INSET,
            SCROLLBAR_IDLE_THICKNESS, SCROLLBAR_MARGIN, SCROLLBAR_THUMB_CORE_IDLE_COLOR,
            SCROLLBAR_THUMB_HALO_COLOR, SCROLLBAR_TRACK_COLOR,
        };
        use protocol::viz::Material;

        let scrollbar_quads = |frame: &CompositorFrame| -> Vec<(Color, RectF, f32, bool)> {
            let pass = frame.root_pass().expect("root pass");
            pass.quad_list
                .iter()
                .filter_map(|q| match q.material {
                    Material::SolidColor { color }
                        if color == SCROLLBAR_THUMB_CORE_IDLE_COLOR
                            || color == SCROLLBAR_THUMB_HALO_COLOR
                            || color == SCROLLBAR_TRACK_COLOR =>
                    {
                        let state = pass.shared_quad_state_list[q.shared_quad_state];
                        Some((color, q.rect, state.opacity, state.rounded_clip.is_some()))
                    }
                    _ => None,
                })
                .collect()
        };

        // Disabled (`--hide-scrollbars`, headless): scrolling emits zero scrollbar quads.
        let mut disabled = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                overlay_scrollbars: false,
                ..LayerTreeSettings::default()
            },
            500.0,
        );
        let t0 = Instant::now();
        disabled.proxy.handle_input_event_at(
            InputEvent::wheel(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 50.0 },
            ),
            t0,
        );
        disabled
            .proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        assert!(
            scrollbar_quads(&disabled.viz.last_frame().unwrap()).is_empty(),
            "overlay_scrollbars=false must emit no scrollbar quads"
        );
        disabled.to_main.lock().unwrap().clear();
        disabled.proxy.handle_input_event_at(
            InputEvent::MouseMove {
                x: 95.0,
                y: 15.0,
                buttons: 0,
                modifiers: protocol::input::Modifiers::default(),
            },
            t0 + Duration::from_millis(20),
        );
        assert!(
            matches!(last_to_main(&disabled), ToMainThread::Input { .. }),
            "overlay_scrollbars=false must not intercept edge MouseMove"
        );

        // Enabled: starts hidden until scrolled, then draws front-to-back dual-layer
        // capsule quads, waits 1 s with NeedsBeginFrame(false), fades linearly over
        // 200 ms, and sleeps with zero quads and NeedsBeginFrame(false).
        let mut s = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                overlay_scrollbars: true,
                smooth_scroll_gestures: false,
                ..LayerTreeSettings::default()
            },
            500.0,
        );
        assert!(
            scrollbar_quads(&s.viz.last_frame().unwrap()).is_empty(),
            "overlay scrollbars start hidden before scrolling or hovering"
        );
        assert!(s.proxy.scrollbar_deadline().is_none());

        s.proxy.handle_input_event_at(
            InputEvent::wheel(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 100.0 },
            ),
            t0,
        );
        s.viz.take();
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        let frame = s.viz.last_frame().unwrap();
        let bars = scrollbar_quads(&frame);
        assert_eq!(bars.len(), 2, "idle scrollbar draws core + halo (no track)");
        // Front-to-back: quad 0 is thumb core, quad 1 is outer contrast halo.
        assert_eq!(bars[0].0, SCROLLBAR_THUMB_CORE_IDLE_COLOR);
        assert_eq!(bars[0].1.width, SCROLLBAR_IDLE_THICKNESS);
        assert_eq!(
            bars[0].1.x,
            100.0 - SCROLLBAR_MARGIN - SCROLLBAR_IDLE_THICKNESS
        );
        assert_eq!(bars[0].2, 1.0);
        assert!(bars[0].3, "thumb core has capsule rounded_clip");
        assert_eq!(bars[1].0, SCROLLBAR_THUMB_HALO_COLOR);
        assert_eq!(
            bars[1].1.width,
            SCROLLBAR_IDLE_THICKNESS + 2.0 * SCROLLBAR_HALO_INSET
        );
        assert!(bars[1].3, "thumb halo has capsule rounded_clip");
        assert_eq!(
            s.proxy.scrollbar_deadline(),
            Some(t0 + SCROLLBAR_FADE_DELAY)
        );
        assert!(!s.proxy.host_impl.has_active_scrollbar_fade());

        // Main thread confirms scroll; during the 1 s idle wait NeedsBeginFrame is false.
        s.host.set_root_scroll_offset(down(100.0));
        s.host.set_needs_commit();
        s.proxy.commit_at(
            commit(&mut s.host, Vec::new()),
            t0 + Duration::from_millis(20),
        );
        s.proxy
            .begin_frame_at(args(3), t0 + Duration::from_millis(32));
        // Flush wheel scrollend timeout so nothing else keeps BeginFrame active.
        let scrollend_due = s.proxy.scrollend_deadline().unwrap();
        s.proxy.on_scrollend_deadline(scrollend_due);
        s.proxy
            .begin_frame_at(args(4), scrollend_due + Duration::from_millis(16));
        s.proxy.begin_main_frame_aborted();
        assert!(
            !s.proxy.needs_begin_frame,
            "idle wait before fade must not request BeginFrames"
        );

        // Fire 1 s fade deadline -> starts 200 ms fade and requests BeginFrames.
        let fade_start = t0 + SCROLLBAR_FADE_DELAY;
        s.proxy.on_scrollbar_deadline(fade_start);
        assert!(s.proxy.host_impl.has_active_scrollbar_fade());
        assert!(s.proxy.needs_begin_frame);
        assert!(s.proxy.scrollbar_deadline().is_none());

        // Halfway through fade: opacity ~0.5 and full damage.
        s.proxy
            .begin_frame_at(args(5), fade_start + Duration::from_millis(100));
        let mid_frame = s.viz.last_frame().unwrap();
        let mid_bars = scrollbar_quads(&mid_frame);
        assert_eq!(mid_bars.len(), 2);
        assert!(
            (mid_bars[0].2 - 0.5).abs() < 0.05,
            "mid opacity={}",
            mid_bars[0].2
        );
        assert!(!mid_frame.root_pass().unwrap().damage_rect.is_empty());
        assert!(s.proxy.needs_begin_frame);

        // End of fade: zero quads, full damage, zero deadlines, NeedsBeginFrame(false).
        s.proxy
            .begin_frame_at(args(6), fade_start + SCROLLBAR_FADE_DURATION);
        let end_frame = s.viz.last_frame().unwrap();
        assert!(scrollbar_quads(&end_frame).is_empty());
        assert!(!end_frame.root_pass().unwrap().damage_rect.is_empty());
        assert!(!s.proxy.host_impl.has_active_scrollbar_fade());
        assert!(s.proxy.scrollbar_deadline().is_none());
        assert!(!s.proxy.needs_begin_frame);

        // Main-thread programmatic scroll commit reveals the scrollbar again.
        let t2 = fade_start + SCROLLBAR_FADE_DURATION + Duration::from_millis(50);
        s.host.set_root_scroll_offset(down(200.0));
        s.host.set_needs_commit();
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy.begin_frame_at(args(7), t2);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t2);
        assert_eq!(
            s.proxy.scrollbar_deadline(),
            Some(t2 + SCROLLBAR_FADE_DELAY),
            "main-thread scroll movement reveals viewport scrollbar"
        );
    }

    #[test]
    fn overlay_scrollbar_hover_expands_sets_cursor_thumb_drag_survives_leave_and_track_pages() {
        use crate::overlay_scrollbar::{
            SCROLLBAR_EXPANDED_THICKNESS, SCROLLBAR_FADE_DELAY, SCROLLBAR_IDLE_THICKNESS,
            SCROLLBAR_THUMB_CORE_ACTIVE_COLOR, SCROLLBAR_THUMB_CORE_IDLE_COLOR,
            SCROLLBAR_THUMB_HALO_COLOR, SCROLLBAR_TRACK_COLOR,
        };
        use protocol::input::MouseButton;
        use protocol::renderer::CursorType;
        use protocol::viz::Material;

        let mut s = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                overlay_scrollbars: true,
                smooth_scroll_gestures: false,
                ..LayerTreeSettings::default()
            },
            500.0,
        );
        let t0 = Instant::now();
        s.to_main.lock().unwrap().clear();
        while s.to_browser.try_recv().is_ok() {}

        let mouse_move = |x: f32, y: f32, buttons: u16| InputEvent::MouseMove {
            x,
            y,
            buttons,
            modifiers: protocol::input::Modifiers::default(),
        };
        let mouse_down = |x: f32, y: f32| InputEvent::MouseDown {
            x,
            y,
            button: MouseButton::Left,
            buttons: 1,
            click_count: 1,
            modifiers: protocol::input::Modifiers::default(),
        };
        let mouse_up = |x: f32, y: f32| InputEvent::MouseUp {
            x,
            y,
            button: MouseButton::Left,
            buttons: 0,
            click_count: 1,
            modifiers: protocol::input::Modifiers::default(),
        };

        // Clicking the edge while the scrollbar is hidden must forward to main thread.
        s.proxy.handle_input_event_at(mouse_down(95.0, 15.0), t0);
        assert!(
            matches!(last_to_main(&s), ToMainThread::Input { .. }),
            "hidden scrollbar must not hijack direct clicks"
        );
        s.to_main.lock().unwrap().clear();

        // Hovering into the right-edge hot zone reveals & expands the bar,
        // consumes MouseMove, notifies main thread of cursor override, and sends
        // SetCursor(Pointer).
        s.proxy.handle_input_event_at(mouse_move(95.0, 15.0, 0), t0);
        assert_eq!(
            *s.to_main.lock().unwrap(),
            vec![ToMainThread::CursorOverridden(CursorType::Pointer)],
            "hovering scrollbar consumes MouseMove and syncs cursor override to main thread"
        );
        s.to_main.lock().unwrap().clear();
        let browser_msgs: Vec<RendererHostMsg> = s.to_browser.try_iter().map(|r| r.msg).collect();
        assert!(
            browser_msgs
                .iter()
                .any(|m| matches!(m, RendererHostMsg::SetCursor(CursorType::Pointer))),
            "hovering scrollbar must set arrow cursor: {browser_msgs:?}"
        );
        assert!(
            s.proxy.scrollbar_deadline().is_none(),
            "hovered scrollbar stays pinned without fading"
        );
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        let hover_frame = s.viz.last_frame().unwrap();
        let pass = hover_frame.root_pass().unwrap();
        assert_eq!(
            pass.quad_list[0].material,
            Material::SolidColor {
                color: SCROLLBAR_THUMB_CORE_ACTIVE_COLOR
            }
        );
        assert_eq!(pass.quad_list[0].rect.width, SCROLLBAR_EXPANDED_THICKNESS);
        assert_eq!(
            pass.quad_list[1].material,
            Material::SolidColor {
                color: SCROLLBAR_THUMB_HALO_COLOR
            }
        );
        assert_eq!(
            pass.quad_list[2].material,
            Material::SolidColor {
                color: SCROLLBAR_TRACK_COLOR
            }
        );
        assert_eq!(pass.quad_list[2].rect.width, SCROLLBAR_EXPANDED_THICKNESS);
        assert!(!pass.damage_rect.is_empty());

        // Moving again inside the hot zone must not spam duplicate SetCursor.
        s.proxy
            .handle_input_event_at(mouse_move(95.0, 16.0, 0), t0 + Duration::from_millis(20));
        let dup_cursors: Vec<_> = s
            .to_browser
            .try_iter()
            .filter(|r| matches!(r.msg, RendererHostMsg::SetCursor(_)))
            .collect();
        assert!(dup_cursors.is_empty());

        // Left MouseDown on the thumb captures drag; MouseLeave must NOT cancel drag.
        let t1 = t0 + Duration::from_millis(30);
        s.proxy.handle_input_event_at(mouse_down(95.0, 16.0), t1);
        assert!(s.to_main.lock().unwrap().is_empty());
        s.proxy.handle_input_event_at(InputEvent::MouseLeave, t1);

        // Drag down 32 px from y=16 -> y=48 (even with x=-20 outside window!).
        // track_len = 96, min_thumb = 32 -> movable = 64, max_scroll = 400 -> +32 px = +200 scroll.
        s.proxy
            .handle_input_event_at(mouse_move(-20.0, 48.0, 1), t1 + Duration::from_millis(16));
        assert_eq!(
            offset(&s),
            200.0,
            "thumb drag scrolls 1:1 even after MouseLeave"
        );
        s.proxy
            .begin_frame_at(args(3), t1 + Duration::from_millis(32));
        s.proxy.begin_main_frame_aborted();

        // Release outside hot zone: collapses to idle width, arms 1 s fade, queues scrollend.
        let t2 = t1 + Duration::from_millis(50);
        s.proxy.handle_input_event_at(mouse_up(30.0, 48.0), t2);
        assert_eq!(
            s.proxy.scrollbar_deadline(),
            Some(t2 + SCROLLBAR_FADE_DELAY)
        );
        s.proxy
            .begin_frame_at(args(4), t2 + Duration::from_millis(16));
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => assert_eq!(delta.scrollend_targets, vec![ElementId::VIEWPORT]),
            other => panic!("expected scrollend after thumb drag MouseUp, got {other:?}"),
        }
        s.proxy.begin_main_frame_aborted();
        let collapsed_frame = s.viz.last_frame().unwrap();
        let cpass = collapsed_frame.root_pass().unwrap();
        assert_eq!(
            cpass.quad_list[0].material,
            Material::SolidColor {
                color: SCROLLBAR_THUMB_CORE_IDLE_COLOR
            }
        );
        assert_eq!(cpass.quad_list[0].rect.width, SCROLLBAR_IDLE_THICKNESS);

        // Track click below thumb pages down by 0.875 * 100 = 87.5 px and emits scrollend.
        let t3 = t2 + Duration::from_millis(80);
        s.proxy.handle_input_event_at(mouse_down(95.0, 90.0), t3);
        assert_eq!(offset(&s), 287.5);
        s.proxy
            .begin_frame_at(args(5), t3 + Duration::from_millis(16));
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => assert_eq!(delta.scrollend_targets, vec![ElementId::VIEWPORT]),
            other => panic!("expected scrollend after track page-down, got {other:?}"),
        }
        s.proxy.begin_main_frame_aborted();

        // Track click above thumb pages up by 87.5 px back to 200.0.
        let t4 = t3 + Duration::from_millis(40);
        s.proxy.handle_input_event_at(mouse_down(95.0, 10.0), t4);
        assert_eq!(offset(&s), 200.0);
    }

    /// The page's own colors and thickness, its thumb under the pointer and
    /// held, and a page that hides its bars while they show.
    #[test]
    fn overlay_scrollbars_are_as_the_page_says() {
        use crate::overlay_scrollbar::SCROLLBAR_FADE_DELAY;
        use gfx::{ScrollbarBarStyle, ScrollbarStyle, ScrollbarThickness, ScrollbarThumbStyle};
        use protocol::input::MouseButton;
        use protocol::viz::Material;

        const THUMB: Color = Color::rgb(1, 2, 3);
        const HOVERED: Color = Color::rgb(4, 5, 6);
        const ACTIVE: Color = Color::rgb(7, 8, 9);
        const TRACK: Color = Color::rgb(10, 11, 12);
        let page = |thickness| {
            Some(Arc::new(ScrollbarStyle::uniform(ScrollbarBarStyle {
                thickness,
                thumb: Some(ScrollbarThumbStyle {
                    color: THUMB,
                    hovered: HOVERED,
                    active: ACTIVE,
                    radius: Some(1.0),
                    inset: 2.0,
                }),
                track: Some(TRACK),
            })))
        };
        // The small quads at the right edge, front to back, with how thick.
        let bars = |s: &Setup| -> Vec<(Color, f32)> {
            let frame = s.viz.last_frame().unwrap();
            let pass = frame.root_pass().expect("root pass");
            pass.quad_list
                .iter()
                .filter(|quad| quad.rect.x > 80.0 && quad.rect.width < 20.0)
                .filter_map(|quad| match quad.material {
                    Material::SolidColor { color } => Some((color, quad.rect.width)),
                    _ => None,
                })
                .collect()
        };
        let mouse_move = |x: f32, y: f32, buttons: u16| InputEvent::MouseMove {
            x,
            y,
            buttons,
            modifiers: protocol::input::Modifiers::default(),
        };
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);

        let mut s = drawn_with_settings(
            LayerTreeSettings {
                wait_for_all_pipeline_stages_before_draw: false,
                overlay_scrollbars: true,
                smooth_scroll_gestures: false,
                ..LayerTreeSettings::default()
            },
            500.0,
        );
        let restyle = |s: &mut Setup, style, frame, ms| {
            s.host.set_viewport_scrollbars(style);
            s.proxy.set_needs_begin_main_frame(true);
            s.proxy.begin_frame_at(args(frame), at(ms));
            s.proxy.set_needs_begin_main_frame(false);
            s.proxy.commit_at(commit(&mut s.host, Vec::new()), at(ms));
            s.proxy.begin_frame_at(args(frame + 1), at(ms + 1));
        };
        restyle(&mut s, page(ScrollbarThickness::Px(8.0)), 2, 0);
        assert_eq!(bars(&s), []);

        // Over its track, over its thumb, holding that, and off it again.
        s.proxy
            .handle_input_event_at(mouse_move(95.0, 80.0, 0), at(10));
        s.proxy.begin_frame_at(args(4), at(11));
        assert_eq!(bars(&s), [(THUMB, 6.0), (TRACK, 8.0)]);
        s.proxy
            .handle_input_event_at(mouse_move(95.0, 10.0, 0), at(20));
        s.proxy.begin_frame_at(args(5), at(21));
        assert_eq!(bars(&s), [(HOVERED, 6.0), (TRACK, 8.0)]);
        s.proxy.handle_input_event_at(
            InputEvent::MouseDown {
                x: 95.0,
                y: 10.0,
                button: MouseButton::Left,
                buttons: 1,
                click_count: 1,
                modifiers: protocol::input::Modifiers::default(),
            },
            at(30),
        );
        s.proxy.begin_frame_at(args(6), at(31));
        assert_eq!(bars(&s), [(ACTIVE, 6.0), (TRACK, 8.0)]);
        s.proxy
            .handle_input_event_at(mouse_move(10.0, 10.0, 1), at(40));
        s.proxy.begin_frame_at(args(7), at(41));
        assert_eq!(bars(&s), [(ACTIVE, 6.0), (TRACK, 8.0)]);
        s.proxy.handle_input_event_at(
            InputEvent::MouseUp {
                x: 10.0,
                y: 10.0,
                button: MouseButton::Left,
                buttons: 0,
                click_count: 1,
                modifiers: protocol::input::Modifiers::default(),
            },
            at(50),
        );
        s.proxy.begin_frame_at(args(8), at(51));
        assert_eq!(bars(&s), [(THUMB, 6.0)]);

        // Another style is drawn though nothing else changed.
        restyle(&mut s, page(ScrollbarThickness::Px(5.0)), 9, 60);
        assert_eq!(bars(&s), [(THUMB, 3.0)]);
        let damage = s.viz.last_frame().unwrap().root_pass().unwrap().damage_rect;
        assert_eq!(damage.width, 100.0, "where the bar was, too");
        // None is, and the edge is the page's.
        restyle(&mut s, page(ScrollbarThickness::None), 11, 70);
        assert_eq!(bars(&s), []);
        assert!(s.proxy.scrollbar_deadline().is_none());
        s.to_main.lock().unwrap().clear();
        s.proxy
            .handle_input_event_at(mouse_move(95.0, 10.0, 0), at(80));
        assert!(matches!(last_to_main(&s), ToMainThread::Input { .. }));
        // It scrolls all the same, with nothing to fade.
        let before = s.proxy.host_impl.scroll_offset();
        s.proxy.handle_input_event_at(
            InputEvent::wheel(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 50.0 },
            ),
            at(90),
        );
        s.proxy.begin_frame_at(args(13), at(91));
        assert_ne!(s.proxy.host_impl.scroll_offset(), before);
        assert_eq!(bars(&s), []);
        assert!(s.proxy.scrollbar_deadline().is_none());
        // A page that takes that back shows them at the next scroll.
        restyle(&mut s, None, 14, 100);
        s.proxy.handle_input_event_at(
            InputEvent::wheel(
                10.0,
                10.0,
                protocol::input::ScrollDelta::Pixels { x: 0.0, y: 50.0 },
            ),
            at(110),
        );
        assert_eq!(
            s.proxy.scrollbar_deadline(),
            Some(at(110) + SCROLLBAR_FADE_DELAY)
        );
    }

    #[test]
    fn overlay_scrollbar_container_draws_with_clip_rtl_and_occlusion_yield() {
        use crate::overlay_scrollbar::{
            SCROLLBAR_EXPANDED_THICKNESS, SCROLLBAR_MARGIN, SCROLLBAR_THUMB_CORE_ACTIVE_COLOR,
        };
        use protocol::input::MouseButton;
        use protocol::viz::Material;

        let mut s = setup_with_settings(LayerTreeSettings {
            default_tile_size: 64,
            wait_for_all_pipeline_stages_before_draw: false,
            overlay_scrollbars: true,
            smooth_scroll_gestures: false,
            ..LayerTreeSettings::default()
        });
        s.host.set_document_id(DocumentId(1));
        s.host
            .set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
        s.host.set_viewport_scroll_node(Some(ScrollNode {
            container_bounds: SizeF::new(200.0, 200.0),
            bounds: SizeF::new(200.0, 200.0),
            user_scrollable_horizontal: false,
            user_scrollable_vertical: false,
            overscroll_behavior: crate::OverscrollBehavior::AUTO,
        }));

        let build_trees = |occluded: bool| {
            let mut trees = PropertyTrees::default();
            trees.transform.push(TransformNode {
                parent: Some(TransformNodeId(0)),
                matrix: gfx::Transform::IDENTITY,
                scroll: Some(CONTAINER),
                sticky: None,
                fixed: false,
                ..TransformNode::default()
            });
            trees.clip.push(ClipNode {
                parent: Some(ClipNodeId(0)),
                transform: TransformNodeId(0),
                rect: Some(RectF::new(0.0, 20.0, 100.0, 100.0)),
                radii: Default::default(),
                paths: None,
            });
            trees.scroll.push(ScrollTreeNode {
                parent: None,
                element: CONTAINER,
                scroller: ScrollNode {
                    container_bounds: SizeF::new(100.0, 100.0),
                    bounds: SizeF::new(100.0, 400.0),
                    user_scrollable_horizontal: false,
                    user_scrollable_vertical: true,
                    overscroll_behavior: crate::OverscrollBehavior::AUTO,
                },
                transform: TransformNodeId(0),
                border_box: RectF::new(0.0, 20.0, 100.0, 100.0),
                container: RectF::new(0.0, 20.0, 100.0, 100.0),
                clip: ClipNodeId(0),
                overflow_clip: ClipNodeId(1),
                effect: crate::EffectNodeId(0),
                is_rtl: true,
                scrollbars: None,
                scroll_translation: TransformNodeId(1),
                main_thread_scroll_hit_test_region: Arc::from([]),
                wheel_event_handler_region: Arc::from([]),
            });
            if occluded {
                trees.main_thread_scroll_hit_test_region =
                    Arc::from([RectF::new(0.0, 20.0, 100.0, 100.0)]);
            }
            trees
        };
        let make_layers = || {
            let bg = layer(display_list(Color::rgb(255, 0, 0)));
            let container = PictureLayer {
                id: LayerId(2),
                contents_opaque: false,
                properties: LayerProperties {
                    transform: TransformNodeId(1),
                    clip: ClipNodeId(1),
                    origin: PointF::new(0.0, 20.0),
                    fixed: false,
                    ..Default::default()
                },
                ..layer(display_list(Color::rgb(0, 255, 0)))
            };
            // Modal painted on top of the container must stay visually above
            // the container's overlay scrollbar in front-to-back quad order.
            let modal = PictureLayer {
                id: LayerId(3),
                contents_opaque: true,
                properties: LayerProperties {
                    origin: PointF::new(50.0, 50.0),
                    ..Default::default()
                },
                ..layer(display_list(Color::rgb(0, 0, 255)))
            };
            vec![bg, container, modal]
        };

        s.host.set_layers(make_layers(), build_trees(false));
        s.proxy.set_needs_begin_main_frame(true);
        let t0 = Instant::now();
        s.proxy.begin_frame_at(args(1), t0);
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(commit(&mut s.host, Vec::new()), t0);
        s.proxy
            .begin_frame_at(args(2), t0 + Duration::from_millis(16));
        s.to_main.lock().unwrap().clear();

        let mouse_move = |x: f32, y: f32, buttons: u16| InputEvent::MouseMove {
            x,
            y,
            buttons,
            modifiers: protocol::input::Modifiers::default(),
        };
        let mouse_down = |x: f32, y: f32| InputEvent::MouseDown {
            x,
            y,
            button: MouseButton::Left,
            buttons: 1,
            click_count: 1,
            modifiers: protocol::input::Modifiers::default(),
        };
        let mouse_up = |x: f32, y: f32| InputEvent::MouseUp {
            x,
            y,
            button: MouseButton::Left,
            buttons: 0,
            click_count: 1,
            modifiers: protocol::input::Modifiers::default(),
        };

        // RTL container: right edge (95, 35) must NOT hit the scrollbar.
        s.proxy
            .handle_input_event_at(mouse_move(95.0, 35.0, 0), t0 + Duration::from_millis(20));
        assert!(matches!(last_to_main(&s), ToMainThread::Input { .. }));
        s.to_main.lock().unwrap().clear();

        // RTL container: left edge (5, 35) hits & expands the container scrollbar.
        s.proxy
            .handle_input_event_at(mouse_move(5.0, 35.0, 0), t0 + Duration::from_millis(30));
        assert_eq!(
            *s.to_main.lock().unwrap(),
            vec![ToMainThread::CursorOverridden(
                protocol::renderer::CursorType::Pointer
            )]
        );
        s.to_main.lock().unwrap().clear();
        s.proxy
            .begin_frame_at(args(3), t0 + Duration::from_millis(46));
        let frame = s.viz.last_frame().unwrap();
        let pass = frame.root_pass().unwrap();
        let bar_idx = pass
            .quad_list
            .iter()
            .position(|q| {
                q.material
                    == Material::SolidColor {
                        color: SCROLLBAR_THUMB_CORE_ACTIVE_COLOR,
                    }
            })
            .expect("container scrollbar thumb core quad");
        let bar_quad = &pass.quad_list[bar_idx];
        let bar_state = pass.shared_quad_state_list[bar_quad.shared_quad_state];
        assert_eq!(bar_quad.rect.x, SCROLLBAR_MARGIN, "RTL bar is on left edge");
        assert_eq!(bar_quad.rect.width, SCROLLBAR_EXPANDED_THICKNESS);
        assert_eq!(
            bar_state.clip_rect,
            Some(RectF::new(0.0, 20.0, 100.0, 100.0)),
            "container scrollbar is clipped to its overflow_clip"
        );
        assert!(
            bar_idx > 0,
            "layer painted after the container must sit in front of the container scrollbar"
        );

        // Dragging the container's thumb scrolls only the container and emits container scrollend.
        s.proxy
            .handle_input_event_at(mouse_down(5.0, 35.0), t0 + Duration::from_millis(50));
        s.proxy
            .handle_input_event_at(mouse_move(5.0, 67.0, 1), t0 + Duration::from_millis(60));
        assert!(offset_of(&s, CONTAINER) > 0.0);
        assert_eq!(offset(&s), 0.0);
        s.proxy
            .handle_input_event_at(mouse_up(5.0, 67.0), t0 + Duration::from_millis(70));
        s.proxy
            .begin_frame_at(args(4), t0 + Duration::from_millis(86));
        match last_to_main(&s) {
            ToMainThread::BeginMainFrame {
                scroll: Some(delta),
                ..
            } => assert_eq!(delta.scrollend_targets, vec![CONTAINER]),
            other => panic!("expected container scrollend after drag, got {other:?}"),
        }
        s.proxy.begin_main_frame_aborted();

        // When main_thread_scroll_hit_test_region covers the container, hovering
        // its scrollbar edge must yield to the main thread.
        s.host.set_layers(make_layers(), build_trees(true));
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy
            .begin_frame_at(args(5), t0 + Duration::from_millis(100));
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(
            commit(&mut s.host, Vec::new()),
            t0 + Duration::from_millis(100),
        );
        s.to_main.lock().unwrap().clear();
        s.proxy
            .handle_input_event_at(mouse_move(5.0, 35.0, 0), t0 + Duration::from_millis(120));
        assert!(
            matches!(last_to_main(&s), ToMainThread::Input { .. }),
            "occluded container scrollbar must yield to main thread"
        );

        // As the page says the container's look.
        const THUMB: Color = Color::rgb(1, 2, 3);
        let mut trees = build_trees(false);
        trees.scroll[0].scrollbars = Some(Arc::new(gfx::ScrollbarStyle::uniform(
            gfx::ScrollbarBarStyle {
                thickness: gfx::ScrollbarThickness::Px(7.0),
                thumb: Some(gfx::ScrollbarThumbStyle::of_color(THUMB)),
                track: None,
            },
        )));
        s.host.set_layers(make_layers(), trees);
        s.proxy.set_needs_begin_main_frame(true);
        s.proxy
            .begin_frame_at(args(6), t0 + Duration::from_millis(130));
        s.proxy.set_needs_begin_main_frame(false);
        s.proxy.commit_at(
            commit(&mut s.host, Vec::new()),
            t0 + Duration::from_millis(130),
        );
        s.proxy
            .handle_input_event_at(mouse_move(5.0, 35.0, 0), t0 + Duration::from_millis(140));
        s.proxy
            .begin_frame_at(args(7), t0 + Duration::from_millis(150));
        let frame = s.viz.last_frame().unwrap();
        let quads = &frame.root_pass().unwrap().quad_list;
        let thumb = quads
            .iter()
            .find(|quad| quad.material == Material::SolidColor { color: THUMB })
            .expect("the page's thumb");
        assert_eq!(thumb.rect.width, 7.0);
    }

    #[test]
    fn the_impl_side_can_move_to_the_compositor_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<ProxyImpl>();
        assert_send::<CommitState>();
        assert_send::<crate::BeginFrameRegistrar>();
        assert_send::<crate::BeginFrameSubscription>();
    }
}
