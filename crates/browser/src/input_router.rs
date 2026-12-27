//! Browser-side cross-process input routing and cursor management
//! (`content::RenderWidgetHostInputEventRouter` and `content::CursorManager`).
//!
//! Routes pointer and wheel events across the main frame and out-of-process
//! subframes using Viz's aggregated hit-test snapshot ([`viz::HitTestQuery`]),
//! resolves ambiguous `ASK` regions asynchronously via `RendererMsg::HitTestAt`
//! while preserving FIFO input ordering, tracks per-local-root in-flight acks,
//! synthesizes `InputEvent::MouseLeave` on cross-process hover transitions, and
//! maintains per-local-root cursor state.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gfx::{PointF, RectF, Transform};
use protocol::input::{
    ClipboardAction, ClipboardToken, InputEvent, KeyScrollKey, clipboard_shortcut,
};
use protocol::renderer::{CursorType, KeyScrollBubble, RemoteHitTestResult, WheelScrollOutcome};
use protocol::viz::{AggregatedHitTestRegion, FrameSinkId};
use protocol::{LocalFrameToken, RemoteFrameToken};

/// Timeout for an `ASK` hit-test round-trip in interactive window mode before
/// falling back to the queried local root. Headless and automation modes leave
/// `ask_timeout` disabled (`None`) for deterministic synchronization.
pub(crate) const INTERACTIVE_ASK_TIMEOUT: Duration = Duration::from_millis(200);

/// Timeout for an unresolved paste round-trip (`KeyDown` -> `RequestClipboardPaste`
/// -> `DeliverClipboardPaste` -> `ClipboardPasteAck`) in interactive window mode,
/// preventing a stalled renderer from blocking trailing inputs indefinitely.
const INTERACTIVE_PASTE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long after the user did something in a page it may still use the
/// clipboard for it: HTML's transient activation duration, which the renderer
/// goes by, and a second more, as what the renderer sends gets here later than
/// it was sent.
const CLIPBOARD_ACTIVATION_DURATION: Duration = Duration::from_secs(6);

/// Maximum recursive `ASK` hops (`A -> B -> C -> ...`) for a single event,
/// guarding against cyclic or self-referential tokens from a misbehaving
/// renderer.
const MAX_ASK_HOPS: u8 = 16;

/// Minimum CSS-pixel scroll delta considered non-zero when deciding whether
/// to bubble unconsumed wheel deltas across processes.
const SCROLL_EPSILON: f32 = 1e-3;

/// Host interface connecting [`InputRouter`] to `WebContents` / `FrameTree`
/// (and to a lightweight fake in unit tests).
pub(crate) trait InputHost {
    fn main_local_root(&self) -> LocalFrameToken;
    fn focused_local_root(&self) -> LocalFrameToken;
    fn main_frame_sink_id(&self) -> FrameSinkId;
    fn is_main_crashed(&self) -> bool;
    /// The live local roots below the main frame's that should be showing
    /// in the tab now.
    fn shown_child_local_roots(&self) -> Vec<LocalFrameToken> {
        Vec::new()
    }
    fn local_root_for_sink(&self, sink: FrameSinkId) -> Option<LocalFrameToken>;
    fn frame_sink_for_local_root(&self, root: LocalFrameToken) -> Option<FrameSinkId>;
    fn is_local_root_live(&self, root: LocalFrameToken) -> bool;
    /// Authoritative viewport size of `root` in CSS pixels (`None` when not
    /// yet sized). Used to clamp untrusted renderer-reported hit-test
    /// coordinates.
    fn local_root_viewport_css(&self, _root: LocalFrameToken) -> Option<gfx::SizeF> {
        None
    }
    fn parent_local_root(&self, child_root: LocalFrameToken) -> Option<LocalFrameToken>;
    fn parent_local_root_and_proxy(
        &self,
        child_root: LocalFrameToken,
    ) -> Option<(LocalFrameToken, RemoteFrameToken)>;
    fn remote_child_local_root(
        &self,
        parent_root: LocalFrameToken,
        remote: RemoteFrameToken,
    ) -> Option<LocalFrameToken>;
    /// Sends `event` to `root`: whether it was sent. One that wasn't gets
    /// no ack.
    fn send_input_event(&mut self, root: LocalFrameToken, event: InputEvent) -> bool;
    /// The number of the browser's next request of `root`'s renderer
    /// (`RendererHandle::next_request_id`); `None` if `root` isn't live.
    fn next_request_id(&mut self, root: LocalFrameToken) -> Option<u64>;
    /// Asks `root` what is at `point` (`RendererMsg::HitTestAt`): the
    /// request's number, or `None` if it wasn't sent (`root` isn't live,
    /// or its renderer has gone).
    fn send_hit_test_at(&mut self, root: LocalFrameToken, point: PointF) -> Option<u64>;
    fn post_input_ack(&mut self, frame_token: Option<u64>, synthetic: bool);
}

/// Per-local-root cursor cache (`content::CursorManager`).
///
/// Each local root reports its own cursor (`SetCursor`) independently; only
/// the currently active target's cached cursor is exposed to the windowing
/// layer so background or previously-hovered OOPIFs cannot steal the cursor.
#[derive(Debug, Default)]
struct CursorManager {
    cursors: HashMap<LocalFrameToken, CursorType>,
}

impl CursorManager {
    fn on_set_cursor(&mut self, root: LocalFrameToken, cursor: CursorType) {
        self.cursors.insert(root, cursor);
    }

    fn cursor_for(&self, root: LocalFrameToken) -> CursorType {
        self.cursors
            .get(&root)
            .copied()
            .unwrap_or(CursorType::Pointer)
    }

    fn remove(&mut self, root: LocalFrameToken) {
        self.cursors.remove(&root);
    }

    fn clear(&mut self) {
        self.cursors.clear();
    }
}

/// Active mouse button capture target locked on `MouseDown` until all buttons
/// are released (`MouseUp` with `buttons == 0`).
#[derive(Debug, Clone, Copy)]
struct MouseCapture {
    target: LocalFrameToken,
    /// Last known `tab_css -> target_css` affine transform, used as fallback
    /// while dragging if `target`'s sink is temporarily missing from the
    /// latest Viz hit-test snapshot.
    cached_transform: Transform,
}

/// State carried across cross-process scroll bubbling hops (`C -> B -> A`).
#[derive(Debug, Clone, Copy)]
enum BubbleContext {
    Wheel {
        /// Original wheel position in tab CSS coordinates (main local root space).
        tab_point: PointF,
        /// Remaining signed CSS-pixel delta allowed to bubble upward. Validated
        /// monotonically against untrusted child-reported `remaining` deltas so a
        /// compromised renderer cannot invert or amplify ancestor scrolling.
        remaining_budget: PointF,
    },
    KeyScroll {
        /// Scrolling key the user actually pressed (validated against any
        /// untrusted child-reported `KeyScrollBubble`).
        expected_key: KeyScrollKey,
        expected_shift: bool,
    },
}

/// What the user did something in a page with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputSource {
    Mouse,
    Keyboard,
}

/// A local root's input events sent and not yet acked, in order.
#[derive(Debug)]
struct InFlight {
    events: VecDeque<InFlightEvent>,
    /// Since when it has waited for the next ack: the first event's send,
    /// then each ack while more are in flight (Chromium's hang monitor
    /// restarts so). An ack only says the renderer read that event: one
    /// behind a long task is still the renderer's to answer.
    since: Instant,
}

#[derive(Debug, Clone, Copy)]
struct InFlightEvent {
    /// `true` for browser-synthesized `InputEvent::MouseLeave` (still counted
    /// in `input_in_flight()`, but marked synthetic so callers tracking
    /// user-dispatched event counts do not double-count it).
    synthetic: bool,
    /// Present for wheel events whose unconsumed delta may bubble to an
    /// ancestor local root.
    bubble: Option<BubbleContext>,
    /// Single-use write token minted for a `Copy` or `Cut` keydown; revoked
    /// when this event is acked or drained if not already consumed.
    clipboard_write_token: Option<ClipboardToken>,
    /// Single-use paste token minted for a `Paste` keydown; if this event is
    /// acked before `RequestClipboardPaste` arrives, the `keydown` was
    /// canceled and `pending_paste` can release immediately without touching
    /// the clipboard.
    paste_keydown_token: Option<ClipboardToken>,
    /// Set if it activates the page it is sent to ([`activates`]).
    activates: Option<InputSource>,
}

#[derive(Debug)]
struct PendingPaste {
    token: ClipboardToken,
    target_root: LocalFrameToken,
    /// `true` once `RequestClipboardPaste` has been validated and consumed.
    requested: bool,
    /// `true` once `DeliverClipboardPaste` has been sent to `target_root`.
    delivered: bool,
    started_at: Instant,
    held_acks: Vec<(Option<u64>, bool)>,
    queue: VecDeque<QueuedEvent>,
}

#[derive(Debug, Clone)]
enum QueuedEvent {
    Input(InputEvent),
    SyntheticLeave,
}

/// Where an `ASK` goes: the local root asked, the point in its viewport,
/// and the transform from the tab's to it.
#[derive(Debug, Clone, Copy)]
struct Asked {
    root: LocalFrameToken,
    point: PointF,
    tab_to_target: Transform,
}

#[derive(Debug)]
struct PendingAsk {
    request_id: u64,
    queried_root: LocalFrameToken,
    queried_point: PointF,
    queried_tab_to_target: Transform,
    sent_at: Instant,
    events: VecDeque<QueuedEvent>,
    hops: u8,
}

/// Routes tab input events across local roots, resolves `ASK` regions, tracks
/// per-root in-flight acks, and manages per-root cursor state.
#[derive(Debug)]
pub(crate) struct InputRouter {
    hit_test: viz::HitTestQuery,
    hovered_target: Option<LocalFrameToken>,
    mouse_capture: Option<MouseCapture>,
    in_flight: HashMap<LocalFrameToken, InFlight>,
    pending_ask: Option<PendingAsk>,
    ask_timeout: Option<Duration>,
    cursor: CursorManager,
    /// Whether macOS clipboard shortcuts (`Cmd+C/X/V`) are used instead of
    /// Windows/Linux (`Ctrl+C/X/V`, `Ctrl/Shift+Insert`, `Shift+Delete`).
    mac: bool,
    /// Live single-use `Copy`/`Cut` write tokens bound to the local root that
    /// received the trusted shortcut `keydown`.
    pending_write_tokens: HashMap<ClipboardToken, LocalFrameToken>,
    /// Active trusted `Paste` shortcut awaiting `RequestClipboardPaste` ->
    /// `DeliverClipboardPaste` -> `ClipboardPasteAck`, queuing subsequent
    /// inputs (`keyup`, `Enter`) so event order stays deterministic.
    pending_paste: Option<PendingPaste>,
    /// The last event that activated the page, and when a renderer had dealt
    /// with it.
    last_activation: Option<(InputSource, Instant)>,
}

#[cfg_attr(
    not(target_os = "macos"),
    expect(
        clippy::derivable_impls,
        reason = "`mac` is false only off macOS: a derived default would be wrong there"
    )
)]
impl Default for InputRouter {
    fn default() -> Self {
        Self {
            hit_test: viz::HitTestQuery::default(),
            hovered_target: None,
            mouse_capture: None,
            in_flight: HashMap::new(),
            pending_ask: None,
            ask_timeout: None,
            cursor: CursorManager::default(),
            mac: cfg!(target_os = "macos"),
            pending_write_tokens: HashMap::new(),
            pending_paste: None,
            last_activation: None,
        }
    }
}

impl InputRouter {
    /// Sets whether macOS shortcut conventions (`Cmd`) are active.
    pub(crate) fn set_mac(&mut self, mac: bool) {
        self.mac = mac;
    }

    /// Replaces the Viz aggregated hit-test snapshot.
    pub(crate) fn set_hit_test_regions(&mut self, regions: Arc<[AggregatedHitTestRegion]>) {
        self.hit_test.set_regions(regions);
    }

    /// Configures the optional timeout for `ASK` hit-test round-trips (and
    /// enables [`INTERACTIVE_PASTE_TIMEOUT`] for pending clipboard pastes).
    pub(crate) fn set_ask_timeout(&mut self, timeout: Option<Duration>) {
        self.ask_timeout = timeout;
    }

    /// Earliest deadline of an active `ASK` or pending-paste round-trip when
    /// interactive timeouts are configured.
    pub(crate) fn next_ask_deadline(&self) -> Option<Instant> {
        let ask_limit = self.ask_timeout?;
        let ask_deadline = self
            .pending_ask
            .as_ref()
            .and_then(|ask| ask.sent_at.checked_add(ask_limit));
        let paste_limit = ask_limit.max(INTERACTIVE_PASTE_TIMEOUT);
        let paste_deadline = self
            .pending_paste
            .as_ref()
            .and_then(|paste| paste.started_at.checked_add(paste_limit));
        match (ask_deadline, paste_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// What the user has just done something in the tab's page with, if they
    /// have: whatever a renderer says of its activation, there is none without
    /// this. An event not yet acked counts however long that takes: a busy
    /// page has only now seen it, and a renderer that keeps its acks back is
    /// one that doesn't respond (`HangMonitor`).
    pub(crate) fn recent_activation(&self, now: Instant) -> Option<InputSource> {
        let in_flight = self
            .in_flight
            .values()
            .flat_map(|queue| &queue.events)
            .find_map(|event| event.activates);
        in_flight.or_else(|| {
            let (source, at) = self.last_activation?;
            (now.saturating_duration_since(at) < CLIPBOARD_ACTIVATION_DURATION).then_some(source)
        })
    }

    /// Validates and consumes a single-use `Copy`/`Cut` write token sent by
    /// `sender_root`. Returns `true` iff `token` was minted for `sender_root`
    /// and has not yet been consumed or revoked.
    pub(crate) fn consume_write_token(
        &mut self,
        sender_root: LocalFrameToken,
        token: ClipboardToken,
    ) -> bool {
        if self.pending_write_tokens.get(&token) == Some(&sender_root) {
            self.pending_write_tokens.remove(&token);
            return true;
        }
        false
    }

    /// Validates `RendererHostMsg::RequestClipboardPaste { token }` from
    /// `sender_root`. Marks the active pending paste as requested (single-use)
    /// and returns `true` iff the browser should read the clipboard and reply
    /// via `deliver_clipboard_paste`.
    pub(crate) fn on_request_clipboard_paste(
        &mut self,
        sender_root: LocalFrameToken,
        token: ClipboardToken,
    ) -> bool {
        if let Some(paste) = self.pending_paste.as_mut()
            && paste.target_root == sender_root
            && paste.token == token
            && !paste.requested
        {
            paste.requested = true;
            return true;
        }
        false
    }

    /// Resolves the target local root for `WebContents::deliver_clipboard_paste`
    /// once the embedder has read the clipboard for `token`. Returns `None` if
    /// the pending paste expired, was canceled, or was already delivered.
    pub(crate) fn take_paste_delivery_target(
        &mut self,
        token: ClipboardToken,
        now: Instant,
    ) -> Option<LocalFrameToken> {
        let paste = self.pending_paste.as_mut()?;
        if paste.token == token && paste.requested && !paste.delivered {
            paste.delivered = true;
            paste.started_at = now;
            return Some(paste.target_root);
        }
        None
    }

    /// The local root a paste was delivered to, and its token (the
    /// number of its `DeliverClipboardPaste`), while its ack is awaited.
    pub(crate) fn delivered_paste(&self) -> Option<(LocalFrameToken, ClipboardToken)> {
        self.pending_paste
            .as_ref()
            .filter(|paste| paste.delivered)
            .map(|paste| (paste.target_root, paste.token))
    }

    /// The token of the paste awaited, delivered or not: what the
    /// renderer sends back, for tests that stand in for it.
    #[cfg(test)]
    pub(crate) fn pending_paste_token(&self) -> Option<ClipboardToken> {
        self.pending_paste.as_ref().map(|paste| paste.token)
    }

    /// Handles `RendererHostMsg::ClipboardPasteAck { token }` from
    /// `sender_root`, releasing held acks and replaying inputs queued behind
    /// the paste round-trip.
    pub(crate) fn on_clipboard_paste_ack(
        &mut self,
        host: &mut impl InputHost,
        sender_root: LocalFrameToken,
        token: ClipboardToken,
        now: Instant,
    ) {
        let matches = self.pending_paste.as_ref().is_some_and(|paste| {
            paste.target_root == sender_root && paste.token == token && paste.delivered
        });
        if !matches {
            return;
        }
        let Some(paste) = self.pending_paste.take() else {
            return;
        };
        self.finish_pending_paste(host, paste, now);
    }

    fn finish_pending_paste(
        &mut self,
        host: &mut impl InputHost,
        paste: PendingPaste,
        now: Instant,
    ) {
        for (frame_token, synthetic) in paste.held_acks {
            host.post_input_ack(frame_token, synthetic);
        }
        if host.is_main_crashed() {
            drain_queued_as_acked(host, paste.queue);
        } else {
            self.replay_queued(host, paste.queue, now);
        }
    }

    /// Total events currently in flight across all local roots plus any events
    /// queued behind an unresolved `ASK` round-trip or paste. A cross-process
    /// focus handoff (`AdvanceFocus`) holds none: what is typed meanwhile
    /// goes to the frame focused until the next says it has the focus, as
    /// in Chromium.
    pub(crate) fn input_in_flight(&self) -> u32 {
        let dispatched: usize = self
            .in_flight
            .values()
            .fold(0usize, |acc, q| acc.saturating_add(q.events.len()));
        let queued_ask = self.pending_ask.as_ref().map_or(0usize, |ask| {
            ask.events
                .iter()
                .filter(|ev| matches!(ev, QueuedEvent::Input(_)))
                .count()
        });
        let queued_paste = self.pending_paste.as_ref().map_or(0usize, |paste| {
            paste
                .queue
                .iter()
                .filter(|ev| matches!(ev, QueuedEvent::Input(_)))
                .count()
        });
        let held_paste = self
            .pending_paste
            .as_ref()
            .map_or(0usize, |paste| paste.held_acks.len());
        u32::try_from(
            dispatched
                .saturating_add(queued_ask)
                .saturating_add(queued_paste)
                .saturating_add(held_paste),
        )
        .unwrap_or(u32::MAX)
    }

    /// Current cursor to display for this tab: the captured local root's
    /// cursor while dragging, otherwise the hovered local root's cursor,
    /// falling back to `main_root`.
    pub(crate) fn cursor(&self, main_root: LocalFrameToken) -> CursorType {
        let active = self
            .mouse_capture
            .as_ref()
            .map(|capture| capture.target)
            .or(self.hovered_target)
            .unwrap_or(main_root);
        self.cursor.cursor_for(active)
    }

    /// Records `RendererHostMsg::SetCursor` reported by `sender_root`.
    pub(crate) fn on_set_cursor(&mut self, sender_root: LocalFrameToken, cursor: CursorType) {
        self.cursor.on_set_cursor(sender_root, cursor);
    }

    /// Routes an input event from the tab's CSS coordinate space.
    pub(crate) fn forward_input_event(
        &mut self,
        host: &mut impl InputHost,
        event: InputEvent,
        now: Instant,
    ) {
        if host.is_main_crashed() {
            host.post_input_ack(None, false);
            return;
        }
        self.tick_timeout(host, now);
        if let Some(ask) = &mut self.pending_ask {
            // Coalesce adjacent trailing `MouseMove` events behind the head
            // event (`events[0]`, which owns the active `HitTestAt` query) so
            // slow `ASK` round-trips do not build an unbounded move backlog.
            if ask.events.len() >= 2
                && let Some(QueuedEvent::Input(back)) = ask.events.back_mut()
                && is_coalesceable_move(back, &event)
            {
                *back = event;
                host.post_input_ack(None, false);
                return;
            }
            ask.events.push_back(QueuedEvent::Input(event));
            return;
        }
        if let Some(paste) = &mut self.pending_paste {
            paste.queue.push_back(QueuedEvent::Input(event));
            return;
        }
        self.route_event(host, event, now);
    }

    /// A dialog took the page's place under the pointer: it captures no
    /// more, and leaves the page. The page won't hear the release of a
    /// button that is down (`ignore_input_event`).
    pub(crate) fn dialog_shown(&mut self, host: &mut impl InputHost) {
        self.mouse_capture = None;
        self.pointer_left(host);
    }

    /// An input event no local root is to have, a dialog showing: taken as
    /// one handled.
    pub(crate) fn ignore_input_event(&mut self, host: &mut impl InputHost, event: &InputEvent) {
        // A press that found its target only since the dialog showed
        // captured the pointer: its release ends that.
        if matches!(event, InputEvent::MouseUp { buttons: 0, .. }) {
            self.mouse_capture = None;
        }
        host.post_input_ack(None, false);
    }

    /// Notifies the router that the pointer left the tab's web view (into
    /// browser chrome, a popup, another tab, or outside the OS window).
    pub(crate) fn pointer_left(&mut self, host: &mut impl InputHost) {
        if host.is_main_crashed() {
            self.hovered_target = None;
            return;
        }
        if let Some(ask) = &mut self.pending_ask {
            if !matches!(ask.events.back(), Some(QueuedEvent::SyntheticLeave)) {
                ask.events.push_back(QueuedEvent::SyntheticLeave);
            }
            return;
        }
        if let Some(paste) = &mut self.pending_paste {
            if !matches!(paste.queue.back(), Some(QueuedEvent::SyntheticLeave)) {
                paste.queue.push_back(QueuedEvent::SyntheticLeave);
            }
            return;
        }
        self.send_synthetic_leave(host);
    }

    /// Handles `RendererHostMsg::HitTestResult` from `sender_root`.
    pub(crate) fn on_hit_test_result(
        &mut self,
        host: &mut impl InputHost,
        sender_root: LocalFrameToken,
        request_id: u64,
        result: RemoteHitTestResult,
        now: Instant,
    ) {
        let matches_pending = self
            .pending_ask
            .as_ref()
            .is_some_and(|ask| ask.request_id == request_id && ask.queried_root == sender_root);
        if !matches_pending {
            return;
        }
        let Some(mut ask) = self.pending_ask.take() else {
            return;
        };
        if host.is_main_crashed() {
            drain_queued_as_acked(host, ask.events);
            return;
        }
        let main_sink = host.main_frame_sink_id();
        match result {
            RemoteHitTestResult::Local => {
                self.dispatch_ask_head(
                    host,
                    &mut ask.events,
                    ask.queried_root,
                    ask.queried_point,
                    ask.queried_tab_to_target,
                );
                self.replay_queued(host, ask.events, now);
            }
            RemoteHitTestResult::Remote { remote, point } => {
                let child = host.remote_child_local_root(sender_root, remote);
                let verified = child.and_then(|child_root| {
                    let child_vp = host.local_root_viewport_css(child_root);
                    let clamped = crate::renderer_claim::clamp_local_point(point, child_vp)?;
                    Some((child_root, child_vp, clamped))
                });
                let Some((child_root, child_vp, point)) = verified else {
                    self.dispatch_ask_head(
                        host,
                        &mut ask.events,
                        ask.queried_root,
                        ask.queried_point,
                        ask.queried_tab_to_target,
                    );
                    self.replay_queued(host, ask.events, now);
                    return;
                };
                let child_sink = host.frame_sink_for_local_root(child_root);
                let viz_tab_to_child =
                    child_sink.and_then(|sink| self.hit_test.transform_to_target(main_sink, sink));
                // Prefer Viz's browser-authoritative transform of the actual
                // tab-space input event when available so a compromised parent
                // renderer cannot redirect a click to arbitrary coordinates
                // inside a cross-origin child.
                let resolved_point = viz_tab_to_child
                    .and_then(|tx| {
                        let tab_pt = ask.events.front().and_then(|queued| match queued {
                            QueuedEvent::Input(ev) => event_point(ev),
                            QueuedEvent::SyntheticLeave => None,
                        })?;
                        let mapped = tx.map_point_2d(tab_pt)?;
                        crate::renderer_claim::clamp_point_to_viewport(mapped, child_vp)
                    })
                    .unwrap_or(point);
                if let Some(sub_target) = child_sink
                    .and_then(|sink| self.hit_test.find_target_for_location(sink, resolved_point))
                {
                    let tab_to_sub = self
                        .hit_test
                        .transform_to_target(main_sink, sub_target.frame_sink_id)
                        .unwrap_or_else(|| {
                            let tab_to_child = fallback_tab_to_child(
                                ask.queried_tab_to_target,
                                ask.queried_point,
                                resolved_point,
                            );
                            let combined = sub_target.tab_css_to_target_css.then(&tab_to_child);
                            if combined.0.iter().all(|v| v.is_finite()) {
                                combined
                            } else {
                                sub_target.tab_css_to_target_css
                            }
                        });
                    if sub_target.ask
                        && ask.hops < MAX_ASK_HOPS
                        && let Some(next_root) = host.local_root_for_sink(sub_target.frame_sink_id)
                    {
                        self.ask(
                            host,
                            Asked {
                                root: next_root,
                                point: sub_target.local_css_point,
                                tab_to_target: tab_to_sub,
                            },
                            ask.events,
                            ask.hops.saturating_add(1),
                            now,
                        );
                        return;
                    }
                    let final_root = host
                        .local_root_for_sink(sub_target.frame_sink_id)
                        .unwrap_or(child_root);
                    self.dispatch_ask_head(
                        host,
                        &mut ask.events,
                        final_root,
                        sub_target.local_css_point,
                        tab_to_sub,
                    );
                } else {
                    let tab_to_child = viz_tab_to_child.unwrap_or_else(|| {
                        fallback_tab_to_child(
                            ask.queried_tab_to_target,
                            ask.queried_point,
                            resolved_point,
                        )
                    });
                    self.dispatch_ask_head(
                        host,
                        &mut ask.events,
                        child_root,
                        resolved_point,
                        tab_to_child,
                    );
                }
                self.replay_queued(host, ask.events, now);
            }
        }
    }

    /// Expires an overdue `ASK` or pending-paste round-trip in interactive
    /// mode so a stalled renderer cannot block trailing input indefinitely.
    pub(crate) fn tick_timeout(&mut self, host: &mut impl InputHost, now: Instant) {
        let Some(limit) = self.ask_timeout else {
            return;
        };
        if self
            .pending_ask
            .as_ref()
            .is_some_and(|ask| now.saturating_duration_since(ask.sent_at) >= limit)
        {
            self.on_hit_test_unanswered(host, now);
        }
        let paste_limit = limit.max(INTERACTIVE_PASTE_TIMEOUT);
        if self
            .pending_paste
            .as_ref()
            .is_some_and(|paste| now.saturating_duration_since(paste.started_at) >= paste_limit)
            && let Some(paste) = self.pending_paste.take()
        {
            self.finish_pending_paste(host, paste, now);
        }
    }

    /// Records `RendererHostMsg::InputEventAck` from `sender_root`, validating
    /// that `sender_root` actually has an event in flight. When an OOPIF
    /// reports `WheelScrollOutcome::Unconsumed { remaining }`, clamps the
    /// remaining delta against the browser's tracked budget and bubbles an
    /// `InputEvent::BubbledScroll` up to `parent_local_root` while keeping the
    /// single in-flight entry live until the chain settles. Only the main local
    /// root's `frame_token` is propagated to `ContentsEvent::InputEventAck`.
    pub(crate) fn on_input_event_ack(
        &mut self,
        host: &mut impl InputHost,
        sender_root: LocalFrameToken,
        frame_token: Option<u64>,
        wheel_outcome: Option<WheelScrollOutcome>,
        key_scroll: Option<KeyScrollBubble>,
    ) {
        let entry = match self.in_flight.get_mut(&sender_root) {
            Some(queue) => {
                let entry = queue.events.pop_front();
                if queue.events.is_empty() {
                    self.in_flight.remove(&sender_root);
                } else {
                    queue.since = Instant::now();
                }
                entry
            }
            None => None,
        };
        let Some(entry) = entry else {
            // Unsolicited ack from a renderer with nothing in flight: ignore.
            return;
        };
        if let Some(source) = entry.activates {
            self.last_activation = Some((source, Instant::now()));
        }
        self.settle(
            host,
            sender_root,
            entry,
            frame_token,
            wheel_outcome,
            key_scroll,
        );
    }

    /// The local roots that have input in flight, and since when each has
    /// waited for its next ack.
    pub(crate) fn ack_waits(&self) -> impl Iterator<Item = (LocalFrameToken, Instant)> + '_ {
        self.in_flight
            .iter()
            .map(|(&root, queue)| (root, queue.since))
    }

    /// What `sender_root`'s ack of `entry` (or its not being sent, with
    /// nothing else) means: its clipboard token goes, an unconsumed scroll
    /// bubbles to the parent, a paste's keydown releases or holds the paste,
    /// and the embedder hears it acked.
    fn settle(
        &mut self,
        host: &mut impl InputHost,
        sender_root: LocalFrameToken,
        entry: InFlightEvent,
        frame_token: Option<u64>,
        wheel_outcome: Option<WheelScrollOutcome>,
        key_scroll: Option<KeyScrollBubble>,
    ) {
        if let Some(write_token) = entry.clipboard_write_token {
            self.pending_write_tokens.remove(&write_token);
        }
        if !host.is_main_crashed() {
            match entry.bubble {
                Some(BubbleContext::Wheel {
                    tab_point,
                    remaining_budget,
                }) => {
                    if let Some(WheelScrollOutcome::Unconsumed { remaining }) = wheel_outcome
                        && let Some(clean_delta) =
                            sanitize_bubbled_remaining(remaining, remaining_budget)
                        && let Some(parent_root) = host.parent_local_root(sender_root)
                        && let Some(parent_pt) =
                            self.tab_point_in_local_root(host, parent_root, tab_point)
                    {
                        self.send_tracked(
                            host,
                            parent_root,
                            InputEvent::BubbledScroll {
                                x: parent_pt.x,
                                y: parent_pt.y,
                                delta: clean_delta,
                            },
                            entry.synthetic,
                            Some(BubbleContext::Wheel {
                                tab_point,
                                remaining_budget: clean_delta,
                            }),
                        );
                        return;
                    }
                }
                Some(BubbleContext::KeyScroll {
                    expected_key,
                    expected_shift,
                }) => {
                    if let Some(bubble) = key_scroll
                        && bubble.key == expected_key
                        && bubble.shift == expected_shift
                        && let Some((parent_root, source)) =
                            host.parent_local_root_and_proxy(sender_root)
                    {
                        self.send_tracked(
                            host,
                            parent_root,
                            InputEvent::BubbledKeyScroll {
                                source,
                                key: expected_key,
                                shift: expected_shift,
                            },
                            entry.synthetic,
                            Some(BubbleContext::KeyScroll {
                                expected_key,
                                expected_shift,
                            }),
                        );
                        return;
                    }
                }
                None => {}
            }
        }
        let main_frame_token = (sender_root == host.main_local_root())
            .then_some(frame_token)
            .flatten();
        if let Some(paste_token) = entry.paste_keydown_token
            && self
                .pending_paste
                .as_ref()
                .is_some_and(|paste| paste.token == paste_token)
        {
            if self
                .pending_paste
                .as_ref()
                .is_some_and(|paste| paste.requested)
            {
                if let Some(paste) = self.pending_paste.as_mut() {
                    paste.held_acks.push((main_frame_token, entry.synthetic));
                }
                return;
            }
            // The paste keydown finished without sending `RequestClipboardPaste`
            // (e.g. `keydown.preventDefault()`): release the paste queue
            // immediately without ever reading the clipboard.
            if let Some(mut paste) = self.pending_paste.take() {
                let started_at = paste.started_at;
                paste.held_acks.push((main_frame_token, entry.synthetic));
                self.finish_pending_paste(host, paste, started_at);
            }
            return;
        }
        host.post_input_ack(main_frame_token, entry.synthetic);
    }

    fn tab_point_in_local_root(
        &self,
        host: &impl InputHost,
        root: LocalFrameToken,
        tab_pt: PointF,
    ) -> Option<PointF> {
        let pt = if root == host.main_local_root() {
            tab_pt
        } else {
            let sink = host.frame_sink_for_local_root(root)?;
            let tx = self
                .hit_test
                .transform_to_target(host.main_frame_sink_id(), sink)?;
            tx.map_point_2d(tab_pt)?
        };
        (pt.x.is_finite() && pt.y.is_finite()).then_some(pt)
    }

    /// `rect` of `root`'s viewport (CSS px) in the tab's: where the embedder
    /// puts what a frame asks it to show over the page (a select's dropdown;
    /// Chromium's `RenderWidgetHostViewChildFrame::TransformPointToRootCoordSpace`).
    /// `None` while Viz has drawn nothing of `root` to say where it is.
    pub(crate) fn local_root_rect_in_tab(
        &self,
        host: &impl InputHost,
        root: LocalFrameToken,
        rect: RectF,
    ) -> Option<RectF> {
        let mapped = if root == host.main_local_root() {
            rect
        } else {
            let sink = host.frame_sink_for_local_root(root)?;
            self.hit_test
                .transform_to_target(host.main_frame_sink_id(), sink)?
                .inverse_2d_projection()?
                .map_rect(rect)
        };
        [mapped.x, mapped.y, mapped.width, mapped.height]
            .iter()
            .all(|v| v.is_finite())
            .then_some(mapped)
    }

    /// Cleans up routing state for a local root that crashed, detached, or was
    /// swapped out, draining its in-flight acks and canceling any pending `ASK`
    /// waiting on it.
    pub(crate) fn on_local_root_gone(
        &mut self,
        host: &mut impl InputHost,
        dead: LocalFrameToken,
        now: Instant,
    ) {
        if self
            .mouse_capture
            .as_ref()
            .is_some_and(|capture| capture.target == dead)
        {
            self.mouse_capture = None;
        }
        if self.hovered_target == Some(dead) {
            self.hovered_target = None;
        }
        self.cursor.remove(dead);
        self.pending_write_tokens.retain(|_, root| *root != dead);
        if let Some(queue) = self.in_flight.remove(&dead) {
            for entry in queue.events {
                if let Some(write_token) = entry.clipboard_write_token {
                    self.pending_write_tokens.remove(&write_token);
                }
                host.post_input_ack(None, entry.synthetic);
            }
        }
        if self
            .pending_paste
            .as_ref()
            .is_some_and(|paste| paste.target_root == dead)
            && let Some(paste) = self.pending_paste.take()
        {
            for (frame_token, synthetic) in paste.held_acks {
                host.post_input_ack(frame_token, synthetic);
            }
            if host.is_main_crashed() || dead == host.main_local_root() {
                drain_queued_as_acked(host, paste.queue);
            } else {
                self.replay_queued(host, paste.queue, now);
            }
        }
        if self
            .pending_ask
            .as_ref()
            .is_some_and(|ask| ask.queried_root == dead)
            && let Some(mut ask) = self.pending_ask.take()
        {
            if host.is_main_crashed() || dead == host.main_local_root() {
                drain_queued_as_acked(host, ask.events);
            } else {
                if let Some(QueuedEvent::Input(_)) = ask.events.pop_front() {
                    host.post_input_ack(None, false);
                }
                self.replay_queued(host, ask.events, now);
            }
        }
    }

    /// Cleans up all routing state when the tab's main renderer crashes or is
    /// swapped out wholesale.
    pub(crate) fn on_all_local_roots_gone(&mut self, host: &mut impl InputHost) {
        // The page that comes has seen none of it.
        self.last_activation = None;
        self.mouse_capture = None;
        self.hovered_target = None;
        self.cursor.clear();
        self.pending_write_tokens.clear();
        if let Some(paste) = self.pending_paste.take() {
            for (frame_token, synthetic) in paste.held_acks {
                host.post_input_ack(frame_token, synthetic);
            }
            drain_queued_as_acked(host, paste.queue);
        }
        let drained: Vec<InFlightEvent> = self
            .in_flight
            .drain()
            .flat_map(|(_, queue)| queue.events)
            .collect();
        for entry in drained {
            host.post_input_ack(None, entry.synthetic);
        }
        if let Some(ask) = self.pending_ask.take() {
            drain_queued_as_acked(host, ask.events);
        }
    }

    /// Asks `asked.root`'s renderer what is at `asked.point` for `events`,
    /// which wait for its answer; if it can't be asked, they go to that
    /// local root now, as when the answer is late.
    fn ask(
        &mut self,
        host: &mut impl InputHost,
        asked: Asked,
        events: VecDeque<QueuedEvent>,
        hops: u8,
        now: Instant,
    ) {
        let Some(request_id) = host.send_hit_test_at(asked.root, asked.point) else {
            self.dispatch_unanswered(host, events, asked, now);
            return;
        };
        self.pending_ask = Some(PendingAsk {
            request_id,
            queried_root: asked.root,
            queried_point: asked.point,
            queried_tab_to_target: asked.tab_to_target,
            sent_at: now,
            events,
            hops,
        });
    }

    /// The local root asked what is at a point, and the request's number,
    /// while its answer is awaited.
    pub(crate) fn pending_hit_test(&self) -> Option<(LocalFrameToken, u64)> {
        self.pending_ask
            .as_ref()
            .map(|ask| (ask.queried_root, ask.request_id))
    }

    /// The pending `ASK` won't be answered in time (it is late, or the
    /// renderer let it go): its events go to the local root asked (Chromium's
    /// `RenderWidgetTargeter` falls back to the target it asked as its
    /// request times out or its pipe closes).
    pub(crate) fn on_hit_test_unanswered(&mut self, host: &mut impl InputHost, now: Instant) {
        let Some(ask) = self.pending_ask.take() else {
            return;
        };
        self.dispatch_unanswered(
            host,
            ask.events,
            Asked {
                root: ask.queried_root,
                point: ask.queried_point,
                tab_to_target: ask.queried_tab_to_target,
            },
            now,
        );
    }

    fn dispatch_unanswered(
        &mut self,
        host: &mut impl InputHost,
        mut events: VecDeque<QueuedEvent>,
        asked: Asked,
        now: Instant,
    ) {
        if host.is_main_crashed() {
            drain_queued_as_acked(host, events);
            return;
        }
        self.dispatch_ask_head(
            host,
            &mut events,
            asked.root,
            asked.point,
            asked.tab_to_target,
        );
        self.replay_queued(host, events, now);
    }

    fn send_tracked(
        &mut self,
        host: &mut impl InputHost,
        target: LocalFrameToken,
        event: InputEvent,
        synthetic: bool,
        bubble: Option<BubbleContext>,
    ) {
        self.send_tracked_with_clipboard(host, target, event, synthetic, bubble, None, None);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper tracking per-event bubble and clipboard capability metadata"
    )]
    fn send_tracked_with_clipboard(
        &mut self,
        host: &mut impl InputHost,
        target: LocalFrameToken,
        event: InputEvent,
        synthetic: bool,
        bubble: Option<BubbleContext>,
        clipboard_write_token: Option<ClipboardToken>,
        paste_keydown_token: Option<ClipboardToken>,
    ) {
        let entry = InFlightEvent {
            synthetic,
            bubble,
            clipboard_write_token,
            paste_keydown_token,
            activates: activates(&event),
        };
        if !host.send_input_event(target, event) {
            // No ack comes for it (its renderer has gone, or the channel
            // refused it): it is settled now as one not handled, rather
            // than waited for until the renderer counts as not responding.
            self.settle(host, target, entry, None, None, None);
            return;
        }
        self.in_flight
            .entry(target)
            .or_insert_with(|| InFlight {
                events: VecDeque::new(),
                since: Instant::now(),
            })
            .events
            .push_back(entry);
    }

    fn send_synthetic_leave(&mut self, host: &mut impl InputHost) {
        if let Some(old) = self.hovered_target.take()
            && host.is_local_root_live(old)
        {
            self.send_tracked(host, old, InputEvent::MouseLeave, true, None);
        }
    }

    fn update_hover(&mut self, host: &mut impl InputHost, target: LocalFrameToken) {
        if let Some(old) = self.hovered_target
            && old != target
            && host.is_local_root_live(old)
        {
            self.send_tracked(host, old, InputEvent::MouseLeave, true, None);
        }
        self.hovered_target = Some(target);
    }

    fn route_event(&mut self, host: &mut impl InputHost, mut event: InputEvent, now: Instant) {
        let main_root = host.main_local_root();
        match &mut event {
            InputEvent::Key(key) => {
                // Always clear any pre-populated token; only `InputRouter`
                // mints single-use clipboard tokens for trusted keydowns.
                key.clipboard_token = None;
                let shortcut = key.modifiers.ctrl || key.modifiers.alt || key.modifiers.meta;
                let bubble = (key.down && !shortcut)
                    .then(|| KeyScrollKey::from_dom_key(&key.key))
                    .flatten()
                    .map(|expected_key| BubbleContext::KeyScroll {
                        expected_key,
                        expected_shift: key.modifiers.shift,
                    });
                let target = host.focused_local_root();
                key.mac_shortcuts = self.mac;
                let mut write_token = None;
                let mut paste_token = None;
                if key.down
                    && let Some(action) = clipboard_shortcut(&key.key, key.modifiers, self.mac)
                    && let Some(token) = host.next_request_id(target).map(ClipboardToken)
                {
                    key.clipboard_token = Some(token);
                    match action {
                        ClipboardAction::Copy | ClipboardAction::Cut => {
                            self.pending_write_tokens.insert(token, target);
                            write_token = Some(token);
                        }
                        ClipboardAction::Paste => {
                            self.pending_paste = Some(PendingPaste {
                                token,
                                target_root: target,
                                requested: false,
                                delivered: false,
                                started_at: now,
                                held_acks: Vec::new(),
                                queue: VecDeque::new(),
                            });
                            paste_token = Some(token);
                        }
                    }
                }
                self.send_tracked_with_clipboard(
                    host,
                    target,
                    event,
                    false,
                    bubble,
                    write_token,
                    paste_token,
                );
                return;
            }
            InputEvent::BubbledScroll { .. } | InputEvent::BubbledKeyScroll { .. } => {
                self.send_tracked(host, main_root, event, false, None);
                return;
            }
            InputEvent::ImePreedit { .. } | InputEvent::ImeCommit { .. } => {
                let target = host.focused_local_root();
                self.send_tracked(host, target, event, false, None);
                return;
            }
            InputEvent::MouseLeave => {
                let target = self
                    .hovered_target
                    .take()
                    .filter(|&root| host.is_local_root_live(root))
                    .unwrap_or(main_root);
                self.send_tracked(host, target, event, false, None);
                return;
            }
            InputEvent::MouseMove { .. }
            | InputEvent::MouseDown { .. }
            | InputEvent::MouseUp { .. }
            | InputEvent::MouseWheel { .. } => {}
        }

        let Some(tab_pt) = event_point(&event) else {
            self.send_tracked(host, main_root, event, false, None);
            return;
        };

        let is_mouse = matches!(
            event,
            InputEvent::MouseMove { .. }
                | InputEvent::MouseDown { .. }
                | InputEvent::MouseUp { .. }
        );
        if is_mouse && let Some(capture) = self.mouse_capture.as_mut() {
            let target = capture.target;
            if host.is_local_root_live(target) {
                let live_tx = host.frame_sink_for_local_root(target).and_then(|sink| {
                    self.hit_test
                        .transform_to_target(host.main_frame_sink_id(), sink)
                });
                if let Some(tx) = live_tx {
                    capture.cached_transform = tx;
                }
                let local_pt = capture
                    .cached_transform
                    .map_point_2d(tab_pt)
                    .unwrap_or(tab_pt);
                if matches!(event, InputEvent::MouseUp { buttons: 0, .. }) {
                    self.mouse_capture = None;
                }
                self.send_tracked(host, target, with_point(event, local_pt), false, None);
                return;
            }
            self.mouse_capture = None;
        }

        let main_sink = host.main_frame_sink_id();
        // A frame that shows but that Viz has drawn nothing of yet isn't in
        // its hit test data: what that says is the frame around it, whose
        // renderer, laid out, knows better. It is asked, as for a region
        // Viz can't tell (Chromium's slow path hit test).
        let behind = host.shown_child_local_roots().into_iter().any(|root| {
            host.frame_sink_for_local_root(root)
                .and_then(|sink| self.hit_test.transform_to_target(main_sink, sink))
                .is_none()
        });
        let found = self.hit_test.find_target_for_location(main_sink, tab_pt);
        if found.is_none() && behind {
            let events = VecDeque::from([QueuedEvent::Input(event)]);
            let asked = Asked {
                root: main_root,
                point: tab_pt,
                tab_to_target: Transform::IDENTITY,
            };
            self.ask(host, asked, events, 0, now);
            return;
        }
        if let Some(target) = found {
            if (target.ask || behind)
                && let Some(queried_root) = host.local_root_for_sink(target.frame_sink_id)
            {
                let events = VecDeque::from([QueuedEvent::Input(event)]);
                let asked = Asked {
                    root: queried_root,
                    point: target.local_css_point,
                    tab_to_target: target.tab_css_to_target_css,
                };
                self.ask(host, asked, events, 0, now);
                return;
            }
            if let Some(target_root) = host.local_root_for_sink(target.frame_sink_id) {
                self.dispatch_resolved_pointer(
                    host,
                    event,
                    target_root,
                    target.local_css_point,
                    target.tab_css_to_target_css,
                );
                return;
            }
        }

        self.dispatch_resolved_pointer(host, event, main_root, tab_pt, Transform::IDENTITY);
    }

    fn dispatch_resolved_pointer(
        &mut self,
        host: &mut impl InputHost,
        event: InputEvent,
        target: LocalFrameToken,
        local_pt: PointF,
        tab_to_target: Transform,
    ) {
        let bubble = match event {
            InputEvent::MouseWheel { x, y, delta, .. } => {
                let raw = delta.to_pixels();
                let budget = PointF::new(
                    if raw.x.is_finite() { raw.x } else { 0.0 },
                    if raw.y.is_finite() { raw.y } else { 0.0 },
                );
                (budget.x.abs() > SCROLL_EPSILON || budget.y.abs() > SCROLL_EPSILON).then_some(
                    BubbleContext::Wheel {
                        tab_point: PointF::new(x, y),
                        remaining_budget: budget,
                    },
                )
            }
            InputEvent::MouseMove { .. }
            | InputEvent::MouseDown { .. }
            | InputEvent::MouseUp { .. }
            | InputEvent::BubbledScroll { .. }
            | InputEvent::BubbledKeyScroll { .. }
            | InputEvent::MouseLeave
            | InputEvent::Key(_)
            | InputEvent::ImePreedit { .. }
            | InputEvent::ImeCommit { .. } => None,
        };
        match event {
            InputEvent::MouseMove { .. } => {
                self.update_hover(host, target);
            }
            InputEvent::MouseDown { .. } => {
                self.update_hover(host, target);
                if self.mouse_capture.is_none() {
                    self.mouse_capture = Some(MouseCapture {
                        target,
                        cached_transform: tab_to_target,
                    });
                }
            }
            InputEvent::MouseUp { buttons, .. } => {
                self.update_hover(host, target);
                if buttons == 0 {
                    self.mouse_capture = None;
                }
            }
            InputEvent::MouseWheel { .. }
            | InputEvent::BubbledScroll { .. }
            | InputEvent::BubbledKeyScroll { .. }
            | InputEvent::MouseLeave
            | InputEvent::Key(_)
            | InputEvent::ImePreedit { .. }
            | InputEvent::ImeCommit { .. } => {}
        }
        self.send_tracked(host, target, with_point(event, local_pt), false, bubble);
    }

    fn dispatch_ask_head(
        &mut self,
        host: &mut impl InputHost,
        events: &mut VecDeque<QueuedEvent>,
        target: LocalFrameToken,
        local_pt: PointF,
        tab_to_target: Transform,
    ) {
        let Some(head) = events.pop_front() else {
            return;
        };
        match head {
            QueuedEvent::SyntheticLeave => self.send_synthetic_leave(host),
            QueuedEvent::Input(event) => {
                if host.is_local_root_live(target) {
                    self.dispatch_resolved_pointer(host, event, target, local_pt, tab_to_target);
                } else {
                    let main_root = host.main_local_root();
                    let tab_pt = event_point(&event).unwrap_or(local_pt);
                    self.dispatch_resolved_pointer(
                        host,
                        event,
                        main_root,
                        tab_pt,
                        Transform::IDENTITY,
                    );
                }
            }
        }
    }

    fn replay_queued(
        &mut self,
        host: &mut impl InputHost,
        mut events: VecDeque<QueuedEvent>,
        now: Instant,
    ) {
        while let Some(queued) = events.pop_front() {
            match queued {
                QueuedEvent::Input(event) => self.forward_input_event(host, event, now),
                QueuedEvent::SyntheticLeave => self.pointer_left(host),
            }
        }
    }
}

fn drain_queued_as_acked(host: &mut impl InputHost, events: VecDeque<QueuedEvent>) {
    for queued in events {
        if matches!(queued, QueuedEvent::Input(_)) {
            host.post_input_ack(None, false);
        }
    }
}

/// Validates and clamps an untrusted child renderer's reported unconsumed
/// wheel delta against the browser's remaining budget so a compromised child
/// cannot inject non-finite values, invert direction, or amplify parent scroll.
fn sanitize_bubbled_remaining(remaining: PointF, budget: PointF) -> Option<PointF> {
    let axis = |reported: f32, allowed: f32| -> f32 {
        if !reported.is_finite() || !allowed.is_finite() {
            return 0.0;
        }
        if allowed > SCROLL_EPSILON && reported > SCROLL_EPSILON {
            reported.min(allowed)
        } else if allowed < -SCROLL_EPSILON && reported < -SCROLL_EPSILON {
            reported.max(allowed)
        } else {
            0.0
        }
    };
    let clean = PointF::new(axis(remaining.x, budget.x), axis(remaining.y, budget.y));
    (clean.x.abs() > SCROLL_EPSILON || clean.y.abs() > SCROLL_EPSILON).then_some(clean)
}

/// Estimates `tab_css -> child_css` from an `ASK` hop's queried point
/// (`queried_root` CSS px) and returned child point (`child_root` CSS px) when
/// `child_root`'s frame sink is not yet present in Viz's aggregated hit-test
/// snapshot. Exact for pure-translation embeds and exact at the queried point
/// for arbitrary transforms, so a `MouseDown` followed by `MouseUp` before Viz
/// draws the child still delivers `MouseUp` to `child_point`.
fn fallback_tab_to_child(
    queried_tab_to_target: Transform,
    queried_point: PointF,
    child_point: PointF,
) -> Transform {
    let offset = Transform::translate(
        f64::from(child_point.x - queried_point.x),
        f64::from(child_point.y - queried_point.y),
    );
    let combined = offset.then(&queried_tab_to_target);
    if combined.is_finite() {
        combined
    } else {
        Transform::IDENTITY
    }
}

/// Whether `event` is one of HTML's activation triggering input events, and
/// which device's.
fn activates(event: &InputEvent) -> Option<InputSource> {
    match event {
        InputEvent::MouseDown { .. } => Some(InputSource::Mouse),
        InputEvent::Key(key) => (key.down && key.key != "Escape").then_some(InputSource::Keyboard),
        InputEvent::MouseMove { .. }
        | InputEvent::MouseUp { .. }
        | InputEvent::MouseWheel { .. }
        | InputEvent::BubbledScroll { .. }
        | InputEvent::BubbledKeyScroll { .. }
        | InputEvent::MouseLeave
        | InputEvent::ImePreedit { .. }
        | InputEvent::ImeCommit { .. } => None,
    }
}

fn event_point(event: &InputEvent) -> Option<PointF> {
    match *event {
        InputEvent::MouseMove { x, y, .. }
        | InputEvent::MouseDown { x, y, .. }
        | InputEvent::MouseUp { x, y, .. }
        | InputEvent::MouseWheel { x, y, .. }
        | InputEvent::BubbledScroll { x, y, .. } => Some(PointF::new(x, y)),
        InputEvent::MouseLeave
        | InputEvent::Key(_)
        | InputEvent::BubbledKeyScroll { .. }
        | InputEvent::ImePreedit { .. }
        | InputEvent::ImeCommit { .. } => None,
    }
}

fn with_point(event: InputEvent, pt: PointF) -> InputEvent {
    match event {
        InputEvent::MouseMove {
            buttons, modifiers, ..
        } => InputEvent::MouseMove {
            x: pt.x,
            y: pt.y,
            buttons,
            modifiers,
        },
        InputEvent::MouseDown {
            button,
            buttons,
            modifiers,
            click_count,
            ..
        } => InputEvent::MouseDown {
            x: pt.x,
            y: pt.y,
            button,
            buttons,
            modifiers,
            click_count,
        },
        InputEvent::MouseUp {
            button,
            buttons,
            modifiers,
            click_count,
            ..
        } => InputEvent::MouseUp {
            x: pt.x,
            y: pt.y,
            button,
            buttons,
            modifiers,
            click_count,
        },
        InputEvent::MouseWheel {
            delta,
            phase,
            buttons,
            modifiers,
            ..
        } => InputEvent::MouseWheel {
            x: pt.x,
            y: pt.y,
            delta,
            phase,
            buttons,
            modifiers,
        },
        InputEvent::BubbledScroll { delta, .. } => InputEvent::BubbledScroll {
            x: pt.x,
            y: pt.y,
            delta,
        },
        other @ (InputEvent::MouseLeave
        | InputEvent::Key(_)
        | InputEvent::BubbledKeyScroll { .. }
        | InputEvent::ImePreedit { .. }
        | InputEvent::ImeCommit { .. }) => other,
    }
}

fn is_coalesceable_move(a: &InputEvent, b: &InputEvent) -> bool {
    matches!(
        (a, b),
        (
            InputEvent::MouseMove {
                buttons: b1,
                modifiers: m1,
                ..
            },
            InputEvent::MouseMove {
                buttons: b2,
                modifiers: m2,
                ..
            }
        ) if b1 == b2 && m1 == m2
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gfx::RectF;
    use protocol::input::{Modifiers, MouseButton, ScrollDelta};
    use protocol::viz::HitTestFlags;

    use super::*;

    const ROOT_A: LocalFrameToken = LocalFrameToken([1; 16]);
    const ROOT_B: LocalFrameToken = LocalFrameToken([2; 16]);
    const ROOT_C: LocalFrameToken = LocalFrameToken([3; 16]);
    const REMOTE_B: RemoteFrameToken = RemoteFrameToken([11; 16]);
    const REMOTE_C: RemoteFrameToken = RemoteFrameToken([12; 16]);

    const SINK_A: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };
    const SINK_B: FrameSinkId = FrameSinkId {
        client_id: 2,
        sink_id: 1,
    };
    const SINK_C: FrameSinkId = FrameSinkId {
        client_id: 3,
        sink_id: 1,
    };

    struct FakeHost {
        main_root: LocalFrameToken,
        focused_root: LocalFrameToken,
        main_sink: FrameSinkId,
        main_crashed: bool,
        live_roots: HashSet<LocalFrameToken>,
        sink_to_root: HashMap<FrameSinkId, LocalFrameToken>,
        root_to_sink: HashMap<LocalFrameToken, FrameSinkId>,
        parents: HashMap<LocalFrameToken, LocalFrameToken>,
        remotes: HashMap<(LocalFrameToken, RemoteFrameToken), LocalFrameToken>,
        viewports: HashMap<LocalFrameToken, gfx::SizeF>,
        sent_input: Vec<(LocalFrameToken, InputEvent)>,
        sent_hit_tests: Vec<(LocalFrameToken, u64, PointF)>,
        posted_acks: Vec<(Option<u64>, bool)>,
        /// The child local roots the frames around them say show.
        shown: Vec<LocalFrameToken>,
        /// The last number of a request of the fake's renderers.
        request_ids: u64,
        /// The hit tests that aren't sent (the renderer has gone).
        unsendable: bool,
        /// The input events that aren't sent.
        unsendable_input: bool,
    }

    impl FakeHost {
        fn new() -> Self {
            let mut host = Self {
                main_root: ROOT_A,
                focused_root: ROOT_A,
                main_sink: SINK_A,
                main_crashed: false,
                live_roots: HashSet::new(),
                sink_to_root: HashMap::new(),
                root_to_sink: HashMap::new(),
                parents: HashMap::new(),
                remotes: HashMap::new(),
                viewports: HashMap::new(),
                sent_input: Vec::new(),
                sent_hit_tests: Vec::new(),
                posted_acks: Vec::new(),
                shown: Vec::new(),
                request_ids: 0,
                unsendable: false,
                unsendable_input: false,
            };
            host.add_root(ROOT_A, SINK_A);
            host
        }

        fn add_root(&mut self, root: LocalFrameToken, sink: FrameSinkId) {
            self.live_roots.insert(root);
            self.sink_to_root.insert(sink, root);
            self.root_to_sink.insert(root, sink);
        }

        fn set_parent(&mut self, child: LocalFrameToken, parent: LocalFrameToken) {
            self.parents.insert(child, parent);
        }

        fn set_focused_root(&mut self, root: LocalFrameToken) {
            self.focused_root = root;
        }

        fn kill_root(&mut self, root: LocalFrameToken) {
            self.live_roots.remove(&root);
            if let Some(sink) = self.root_to_sink.remove(&root) {
                self.sink_to_root.remove(&sink);
            }
            if root == self.main_root {
                self.main_crashed = true;
            }
        }

        fn add_remote(
            &mut self,
            parent: LocalFrameToken,
            token: RemoteFrameToken,
            child: LocalFrameToken,
        ) {
            self.remotes.insert((parent, token), child);
        }

        fn set_viewport(&mut self, root: LocalFrameToken, viewport: gfx::SizeF) {
            self.viewports.insert(root, viewport);
        }
    }

    impl InputHost for FakeHost {
        fn main_local_root(&self) -> LocalFrameToken {
            self.main_root
        }

        fn focused_local_root(&self) -> LocalFrameToken {
            if self.live_roots.contains(&self.focused_root) {
                self.focused_root
            } else {
                self.main_root
            }
        }

        fn main_frame_sink_id(&self) -> FrameSinkId {
            self.main_sink
        }

        fn is_main_crashed(&self) -> bool {
            self.main_crashed
        }

        fn shown_child_local_roots(&self) -> Vec<LocalFrameToken> {
            self.shown.clone()
        }

        fn local_root_for_sink(&self, sink: FrameSinkId) -> Option<LocalFrameToken> {
            self.sink_to_root
                .get(&sink)
                .copied()
                .filter(|r| self.live_roots.contains(r))
        }

        fn frame_sink_for_local_root(&self, root: LocalFrameToken) -> Option<FrameSinkId> {
            self.live_roots
                .contains(&root)
                .then(|| self.root_to_sink.get(&root).copied())
                .flatten()
        }

        fn local_root_viewport_css(&self, root: LocalFrameToken) -> Option<gfx::SizeF> {
            self.viewports.get(&root).copied()
        }

        fn is_local_root_live(&self, root: LocalFrameToken) -> bool {
            self.live_roots.contains(&root)
        }

        fn parent_local_root(&self, child_root: LocalFrameToken) -> Option<LocalFrameToken> {
            self.parents
                .get(&child_root)
                .copied()
                .filter(|parent| self.live_roots.contains(parent))
        }

        fn parent_local_root_and_proxy(
            &self,
            child_root: LocalFrameToken,
        ) -> Option<(LocalFrameToken, RemoteFrameToken)> {
            let parent = self.parent_local_root(child_root)?;
            let proxy = self
                .remotes
                .iter()
                .find_map(|(&(p, tok), &c)| (p == parent && c == child_root).then_some(tok))
                .unwrap_or(RemoteFrameToken(child_root.0));
            Some((parent, proxy))
        }

        fn remote_child_local_root(
            &self,
            parent_root: LocalFrameToken,
            remote: RemoteFrameToken,
        ) -> Option<LocalFrameToken> {
            self.remotes
                .get(&(parent_root, remote))
                .copied()
                .filter(|child| self.live_roots.contains(child))
        }

        fn send_input_event(&mut self, root: LocalFrameToken, event: InputEvent) -> bool {
            if self.unsendable_input {
                return false;
            }
            self.sent_input.push((root, event));
            true
        }

        fn next_request_id(&mut self, root: LocalFrameToken) -> Option<u64> {
            self.live_roots.contains(&root).then(|| {
                self.request_ids += 1;
                self.request_ids
            })
        }

        fn send_hit_test_at(&mut self, root: LocalFrameToken, point: PointF) -> Option<u64> {
            let request_id = self.next_request_id(root)?;
            if self.unsendable {
                return None;
            }
            self.sent_hit_tests.push((root, request_id, point));
            Some(request_id)
        }

        fn post_input_ack(&mut self, frame_token: Option<u64>, synthetic: bool) {
            self.posted_acks.push((frame_token, synthetic));
        }
    }

    fn region(
        sink: FrameSinkId,
        flags: HitTestFlags,
        rect: RectF,
        transform: Transform,
        child_count: u32,
    ) -> AggregatedHitTestRegion {
        AggregatedHitTestRegion {
            frame_sink_id: sink,
            flags,
            rect,
            child_count,
            transform,
            device_scale_factor: 1.0,
            sorting_context_id: 0,
        }
    }

    fn snapshot_a_b(b_flags: HitTestFlags) -> Arc<[AggregatedHitTestRegion]> {
        Arc::from([
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 300.0),
                Transform::IDENTITY,
                1,
            ),
            region(
                SINK_B,
                b_flags,
                RectF::new(0.0, 0.0, 100.0, 100.0),
                Transform::translate(50.0, 40.0),
                0,
            ),
        ])
    }

    /// HTML's activation triggering input events, from when each is sent till
    /// a while after its renderer has dealt with it; whatever comes after them
    /// that isn't one.
    #[test]
    fn what_the_user_does_in_the_page_counts_for_a_while() {
        let key = |down: bool, key: &str| {
            InputEvent::Key(protocol::input::KeyboardEvent {
                down,
                key: key.to_owned(),
                code: key.to_owned(),
                key_code: 0,
                text: String::new(),
                location: 0,
                repeat: false,
                modifiers: Modifiers::NONE,
                clipboard_token: None,
                mac_shortcuts: false,
            })
        };
        let down = InputEvent::mouse_down(5.0, 5.0, MouseButton::Left, Modifiers::NONE);
        let up = InputEvent::mouse_up(5.0, 5.0, MouseButton::Left, Modifiers::NONE);
        for (event, source) in [
            (down, Some(InputSource::Mouse)),
            (key(true, "a"), Some(InputSource::Keyboard)),
            (key(true, "Escape"), None),
            (key(false, "a"), None),
            (up, None),
            (InputEvent::mouse_move(5.0, 5.0), None),
        ] {
            let mut host = FakeHost::new();
            let mut router = InputRouter::default();
            assert_eq!(router.recent_activation(Instant::now()), None);
            router.forward_input_event(&mut host, event.clone(), Instant::now());
            assert_eq!(
                router.recent_activation(Instant::now()),
                source,
                "{event:?}"
            );
            // A page that is busy hasn't seen it yet.
            let later = Instant::now() + Duration::from_secs(3600);
            assert_eq!(router.recent_activation(later), source, "{event:?}");

            let before = Instant::now();
            router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
            let after = Instant::now();
            assert_eq!(router.input_in_flight(), 0);
            // Another since, dealt with too: it takes none of that away.
            router.forward_input_event(&mut host, InputEvent::mouse_move(6.0, 6.0), after);
            router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
            let just_before = before + CLIPBOARD_ACTIVATION_DURATION - Duration::from_nanos(1);
            assert_eq!(router.recent_activation(just_before), source, "{event:?}");
            let at_the_end = after + CLIPBOARD_ACTIVATION_DURATION;
            assert_eq!(router.recent_activation(at_the_end), None, "{event:?}");

            // The page that takes its place has seen none of it.
            router.on_all_local_roots_gone(&mut host);
            assert_eq!(router.recent_activation(after), None, "{event:?}");
        }
    }

    /// A frame that shows but isn't in Viz's hit test data yet (Viz has
    /// drawn nothing of it): the renderer of the frame around it is asked
    /// what is at the point, and its answer followed, rather than the
    /// event going to that frame for what Viz doesn't know of.
    #[test]
    fn a_frame_viz_hasnt_drawn_yet_is_found_by_asking_the_one_around_it() {
        let only_a = || -> Arc<[AggregatedHitTestRegion]> {
            Arc::from([region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 200.0, 200.0),
                Transform::IDENTITY,
                0,
            )])
        };
        let t0 = Instant::now();

        // Nothing says B shows: Viz's answer stands.
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(only_a());
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 65.0), t0);
        assert_eq!(host.sent_hit_tests, vec![]);
        assert_eq!(
            host.sent_input,
            vec![(ROOT_A, InputEvent::mouse_move(70.0, 65.0))]
        );

        // B shows: A is asked, and says the point is B's.
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        host.shown = vec![ROOT_B];
        let mut router = InputRouter::default();
        router.set_hit_test_regions(only_a());
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 65.0), t0);
        assert_eq!(host.sent_input, vec![]);
        let [(asked, request_id, at)] = host.sent_hit_tests[..] else {
            panic!("one hit test asked: {:?}", host.sent_hit_tests);
        };
        assert_eq!((asked, at), (ROOT_A, PointF::new(70.0, 65.0)));
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            request_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(20.0, 25.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(ROOT_B, InputEvent::mouse_move(20.0, 25.0))]
        );

        // With no hit test data at all, the main frame is asked.
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.shown = vec![ROOT_B];
        let mut router = InputRouter::default();
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 65.0), t0);
        assert_eq!(host.sent_input, vec![]);
        assert_eq!(host.sent_hit_tests.len(), 1);
        assert_eq!(host.sent_hit_tests[0].0, ROOT_A);

        // Once Viz knows B, its data is used again.
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.shown = vec![ROOT_B];
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 65.0), t0);
        assert_eq!(host.sent_hit_tests, vec![]);
        assert_eq!(
            host.sent_input,
            vec![(ROOT_B, InputEvent::mouse_move(20.0, 25.0))]
        );
    }

    #[test]
    fn a_dialog_ends_the_capture_and_leaves_the_page() {
        let t0 = Instant::now();
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        // B's (0, 0) is A's (50, 40).
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));
        let down = |x, y| InputEvent::mouse_down(x, y, MouseButton::Left, Modifiers::NONE);
        let up = InputEvent::mouse_up(300.0, 5.0, MouseButton::Left, Modifiers::NONE);

        router.forward_input_event(&mut host, down(60.0, 60.0), t0);
        router.dialog_shown(&mut host);
        assert_eq!(
            host.sent_input,
            [(ROOT_B, down(10.0, 20.0)), (ROOT_B, InputEvent::MouseLeave)]
        );
        // At once: the button may be let go of where the tab never hears it.
        assert!(router.mouse_capture.is_none());
        router.ignore_input_event(&mut host, &InputEvent::mouse_move(300.0, 5.0));
        router.ignore_input_event(&mut host, &up);
        assert_eq!(host.sent_input.len(), 2, "no frame hears them");
        assert_eq!(host.posted_acks, [(None, false), (None, false)]);
        // The next goes to what is under it.
        let over_a = InputEvent::mouse_move(300.0, 5.0);
        router.forward_input_event(&mut host, over_a.clone(), t0);
        assert_eq!(host.sent_input[2], (ROOT_A, over_a));

        // A press that got its target only after: its release ends the
        // capture, though ignored; one of a button while another is down
        // doesn't.
        router.forward_input_event(&mut host, down(60.0, 60.0), t0);
        let one_still_down = InputEvent::MouseUp {
            x: 300.0,
            y: 5.0,
            button: MouseButton::Right,
            buttons: 1,
            modifiers: Modifiers::NONE,
            click_count: 1,
        };
        router.ignore_input_event(&mut host, &one_still_down);
        assert!(router.mouse_capture.is_some());
        router.ignore_input_event(&mut host, &up);
        assert!(router.mouse_capture.is_none());
    }

    #[test]
    fn mouse_capture_preserves_ask_offset_before_child_is_in_hit_test() {
        let only_a = Arc::from([region(
            SINK_A,
            HitTestFlags::MINE,
            RectF::new(0.0, 0.0, 400.0, 300.0),
            Transform::IDENTITY,
            0,
        )]);
        let t0 = Instant::now();

        // Single hop: B is shown but not yet in Viz's hit-test snapshot.
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        host.shown = vec![ROOT_B];
        let mut router = InputRouter::default();
        router.set_hit_test_regions(only_a);

        router.forward_input_event(
            &mut host,
            InputEvent::mouse_down(50.0, 70.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        let [(ROOT_A, req_id, at)] = host.sent_hit_tests[..] else {
            panic!("expected HitTestAt to A: {:?}", host.sent_hit_tests);
        };
        assert_eq!(at, PointF::new(50.0, 70.0));
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            req_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(50.0, 20.0)),
            },
            t0,
        );
        // Drag and release while Viz still has no entry for B: mouse capture
        // must reuse the inferred offset instead of falling back to identity.
        router.forward_input_event(&mut host, InputEvent::mouse_move(60.0, 80.0), t0);
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_up(50.0, 70.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![
                (
                    ROOT_B,
                    InputEvent::mouse_down(50.0, 20.0, MouseButton::Left, Modifiers::NONE)
                ),
                (ROOT_B, InputEvent::mouse_move(60.0, 30.0)),
                (
                    ROOT_B,
                    InputEvent::mouse_up(50.0, 20.0, MouseButton::Left, Modifiers::NONE)
                ),
            ]
        );

        // Multi-hop: A -> B is in Viz's hit-test snapshot at (50, 40), while
        // B's child C is not yet in the snapshot. Composing the inferred B->C
        // offset with A->B's transform keeps C's captured MouseUp exact.
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        host.add_remote(ROOT_B, REMOTE_C, ROOT_C);
        host.shown = vec![ROOT_B, ROOT_C];
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));

        router.forward_input_event(
            &mut host,
            InputEvent::mouse_down(90.0, 100.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        let [(ROOT_B, req_id, at)] = host.sent_hit_tests[..] else {
            panic!("expected HitTestAt to B: {:?}", host.sent_hit_tests);
        };
        assert_eq!(at, PointF::new(40.0, 60.0));
        router.on_hit_test_result(
            &mut host,
            ROOT_B,
            req_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_C,
                point: protocol::Unverified::new(PointF::new(10.0, 20.0)),
            },
            t0,
        );
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_up(90.0, 100.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![
                (
                    ROOT_C,
                    InputEvent::mouse_down(10.0, 20.0, MouseButton::Left, Modifiers::NONE)
                ),
                (
                    ROOT_C,
                    InputEvent::mouse_up(10.0, 20.0, MouseButton::Left, Modifiers::NONE)
                ),
            ]
        );
    }

    #[test]
    fn fast_path_routes_synthesizes_mouse_leave_and_manages_cursors() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));
        let t0 = Instant::now();

        router.on_set_cursor(ROOT_A, CursorType::Hand);
        router.on_set_cursor(ROOT_B, CursorType::IBeam);
        assert_eq!(router.cursor(ROOT_A), CursorType::Hand);

        // Move in A -> routes to A, cursor stays Hand.
        router.forward_input_event(&mut host, InputEvent::mouse_move(10.0, 10.0), t0);
        assert_eq!(
            host.sent_input,
            vec![(ROOT_A, InputEvent::mouse_move(10.0, 10.0))]
        );
        assert_eq!(router.cursor(ROOT_A), CursorType::Hand);
        assert_eq!(router.input_in_flight(), 1);

        // Move into B -> synthesizes MouseLeave to A, translates coordinates for B, cursor switches to IBeam.
        host.sent_input.clear();
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 65.0), t0);
        assert_eq!(
            host.sent_input,
            vec![
                (ROOT_A, InputEvent::MouseLeave),
                (ROOT_B, InputEvent::mouse_move(20.0, 25.0)),
            ]
        );
        assert_eq!(router.cursor(ROOT_A), CursorType::IBeam);
        assert_eq!(router.input_in_flight(), 3);

        // Stale SetCursor from A does not steal B's displayed cursor.
        router.on_set_cursor(ROOT_A, CursorType::Cross);
        assert_eq!(router.cursor(ROOT_A), CursorType::IBeam);

        // Move back into A -> synthesizes MouseLeave to B, immediately restores A's cached Crosshair.
        host.sent_input.clear();
        router.forward_input_event(&mut host, InputEvent::mouse_move(5.0, 5.0), t0);
        assert_eq!(
            host.sent_input,
            vec![
                (ROOT_B, InputEvent::MouseLeave),
                (ROOT_A, InputEvent::mouse_move(5.0, 5.0)),
            ]
        );
        assert_eq!(router.cursor(ROOT_A), CursorType::Cross);

        // Pointer leaves web view -> synthetic MouseLeave to A.
        host.sent_input.clear();
        router.pointer_left(&mut host);
        assert_eq!(host.sent_input, vec![(ROOT_A, InputEvent::MouseLeave)]);
    }

    #[test]
    fn pointer_capture_uses_live_and_cached_fallback_transform_and_releases_on_zero_buttons() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));
        router.on_set_cursor(ROOT_A, CursorType::Pointer);
        router.on_set_cursor(ROOT_B, CursorType::Grabbing);
        let t0 = Instant::now();

        // Press left button inside B -> captures B.
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_down(60.0, 50.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_B,
                InputEvent::mouse_down(10.0, 10.0, MouseButton::Left, Modifiers::NONE)
            )]
        );
        assert_eq!(router.cursor(ROOT_A), CursorType::Grabbing);

        // Drag outside B onto A -> still goes to B with negative child coordinates, cursor stays B's.
        host.sent_input.clear();
        router.forward_input_event(
            &mut host,
            InputEvent::MouseMove {
                x: 10.0,
                y: 15.0,
                buttons: MouseButton::Left.buttons_bit(),
                modifiers: Modifiers::NONE,
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_B,
                InputEvent::MouseMove {
                    x: -40.0,
                    y: -25.0,
                    buttons: MouseButton::Left.buttons_bit(),
                    modifiers: Modifiers::NONE,
                }
            )]
        );
        assert_eq!(router.cursor(ROOT_A), CursorType::Grabbing);

        // Remove B from snapshot temporarily -> cached_transform fallback keeps mapping to B!
        router.set_hit_test_regions(Arc::from([region(
            SINK_A,
            HitTestFlags::MINE,
            RectF::new(0.0, 0.0, 400.0, 300.0),
            Transform::IDENTITY,
            0,
        )]));
        host.sent_input.clear();
        // Chorded right-up leaving left held (`buttons != 0`) keeps capture.
        router.forward_input_event(
            &mut host,
            InputEvent::MouseUp {
                x: 20.0,
                y: 10.0,
                button: MouseButton::Right,
                buttons: MouseButton::Left.buttons_bit(),
                modifiers: Modifiers::NONE,
                click_count: 1,
            },
            t0,
        );
        assert_eq!(host.sent_input.len(), 1);
        assert_eq!(host.sent_input[0].0, ROOT_B);
        assert!(router.mouse_capture.is_some());

        // Dragging out of the web view clears hovered_target via pointer_left(),
        // yet active mouse_capture must keep B's Grabbing cursor until release.
        router.pointer_left(&mut host);
        assert_eq!(router.cursor(ROOT_A), CursorType::Grabbing);

        // Final release (`buttons == 0`) routes to B via cached transform and releases capture.
        host.sent_input.clear();
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_up(25.0, 20.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_B,
                InputEvent::mouse_up(-25.0, -20.0, MouseButton::Left, Modifiers::NONE)
            )]
        );
        assert!(router.mouse_capture.is_none());
    }

    #[test]
    fn ask_queues_fifo_coalesces_trailing_moves_and_resolves_recursive_a_b_c() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        host.add_remote(ROOT_B, REMOTE_C, ROOT_C);

        // A -> B (ASK) -> C (ASK)
        let snapshot: Arc<[AggregatedHitTestRegion]> = Arc::from([
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 300.0),
                Transform::IDENTITY,
                2,
            ),
            region(
                SINK_B,
                HitTestFlags::MINE.union(HitTestFlags::ASK),
                RectF::new(0.0, 0.0, 150.0, 150.0),
                Transform::translate(50.0, 40.0),
                1,
            ),
            region(
                SINK_C,
                HitTestFlags::MINE.union(HitTestFlags::ASK),
                RectF::new(0.0, 0.0, 60.0, 60.0),
                Transform::translate(20.0, 10.0),
                0,
            ),
        ]);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot);
        let t0 = Instant::now();

        // Event 0: MouseDown over C triggers ASK to A.
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_down(80.0, 60.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        assert_eq!(
            host.sent_hit_tests,
            vec![(ROOT_A, 1, PointF::new(80.0, 60.0))]
        );
        assert!(host.sent_input.is_empty());
        assert_eq!(router.input_in_flight(), 1);

        // While ASK is pending: 2 MouseMoves with same buttons/modifiers coalesce (second replaces first and posts 1 ack),
        // followed by a MouseUp.
        router.forward_input_event(
            &mut host,
            InputEvent::MouseMove {
                x: 82.0,
                y: 61.0,
                buttons: 1,
                modifiers: Modifiers::NONE,
            },
            t0,
        );
        router.forward_input_event(
            &mut host,
            InputEvent::MouseMove {
                x: 90.0,
                y: 65.0,
                buttons: 1,
                modifiers: Modifiers::NONE,
            },
            t0,
        );
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_up(90.0, 65.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        // 1 move was coalesced and acked immediately; 3 remain queued (down, coalesced move, up).
        assert_eq!(host.posted_acks, vec![(None, false)]);
        assert_eq!(router.input_in_flight(), 3);

        // A replies Remote(B) at (30, 20) -> B's child C has ASK, so router sends HitTestAt to B!
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            1,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(30.0, 20.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_hit_tests,
            vec![
                (ROOT_A, 1, PointF::new(80.0, 60.0)),
                (ROOT_B, 2, PointF::new(30.0, 20.0)),
            ]
        );
        assert!(host.sent_input.is_empty());

        // B replies Remote(C) at (10, 10) -> dispatches MouseDown to C (capturing C!),
        // then immediately drains coalesced MouseMove and MouseUp straight to C via capture!
        router.on_hit_test_result(
            &mut host,
            ROOT_B,
            2,
            RemoteHitTestResult::Remote {
                remote: REMOTE_C,
                point: protocol::Unverified::new(PointF::new(10.0, 10.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![
                (
                    ROOT_C,
                    InputEvent::mouse_down(10.0, 10.0, MouseButton::Left, Modifiers::NONE)
                ),
                (
                    ROOT_C,
                    InputEvent::MouseMove {
                        x: 20.0,
                        y: 15.0,
                        buttons: 1,
                        modifiers: Modifiers::NONE,
                    }
                ),
                (
                    ROOT_C,
                    InputEvent::mouse_up(20.0, 15.0, MouseButton::Left, Modifiers::NONE)
                ),
            ]
        );
        assert_eq!(router.input_in_flight(), 3);
    }

    #[test]
    fn ask_timeout_falls_back_only_when_configured() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE.union(HitTestFlags::ASK)));
        let t0 = Instant::now();

        // Disabled by default (headless/automation): never times out.
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 60.0), t0);
        router.tick_timeout(&mut host, t0 + Duration::from_secs(10));
        assert!(host.sent_input.is_empty());

        // Enable 200ms interactive timeout: below 200ms stays waiting, at 200ms falls back to A.
        router.set_ask_timeout(Some(INTERACTIVE_ASK_TIMEOUT));
        router.tick_timeout(&mut host, t0 + Duration::from_millis(199));
        assert!(host.sent_input.is_empty());

        router.tick_timeout(&mut host, t0 + Duration::from_millis(200));
        assert_eq!(
            host.sent_input,
            vec![(ROOT_A, InputEvent::mouse_move(70.0, 60.0))]
        );
    }

    /// An `ASK` whose renderer won't answer goes as one that is late: its
    /// events to the local root asked, at once if it couldn't be sent,
    /// else as the renderer lets it go; with no timeout set either way.
    #[test]
    fn an_ask_unanswered_goes_to_the_frame_asked() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE.union(HitTestFlags::ASK)));
        let t0 = Instant::now();
        let at = InputEvent::mouse_move(70.0, 60.0);

        // Not sent.
        host.unsendable = true;
        router.forward_input_event(&mut host, at.clone(), t0);
        assert_eq!(router.pending_hit_test(), None);
        assert_eq!(host.sent_input, vec![(ROOT_A, at.clone())]);
        host.sent_input.clear();

        // Sent, and let go: the number is the renderer's request's.
        host.unsendable = false;
        router.forward_input_event(&mut host, at.clone(), t0);
        let [(ROOT_A, request_id, _)] = host.sent_hit_tests[..] else {
            panic!("expected HitTestAt to A: {:?}", host.sent_hit_tests);
        };
        assert_eq!(router.pending_hit_test(), Some((ROOT_A, request_id)));
        assert!(host.sent_input.is_empty());
        router.on_hit_test_unanswered(&mut host, t0);
        assert_eq!(router.pending_hit_test(), None);
        assert_eq!(host.sent_input, vec![(ROOT_A, at)]);
    }

    #[test]
    fn ack_validation_suppresses_child_frame_tokens_and_drains_on_crash() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));
        let t0 = Instant::now();

        // Unsolicited ack from B is ignored.
        router.on_input_event_ack(&mut host, ROOT_B, Some(99), None, None);
        assert!(host.posted_acks.is_empty());

        // Send wheel to A and wheel to B.
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(10.0, 10.0, ScrollDelta::Pixels { x: 0.0, y: 10.0 }),
            t0,
        );
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(70.0, 60.0, ScrollDelta::Pixels { x: 0.0, y: 10.0 }),
            t0,
        );
        router.forward_input_event(
            &mut host,
            InputEvent::mouse_down(70.0, 60.0, MouseButton::Left, Modifiers::NONE),
            t0,
        );
        assert_eq!(router.input_in_flight(), 3);

        // Main root ack preserves frame_token; child root ack suppresses frame_token.
        router.on_input_event_ack(
            &mut host,
            ROOT_A,
            Some(42),
            Some(WheelScrollOutcome::Consumed),
            None,
        );
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            Some(77),
            Some(WheelScrollOutcome::Consumed),
            None,
        );
        assert_eq!(host.posted_acks, vec![(Some(42), false), (None, false)]);
        assert_eq!(router.input_in_flight(), 1);

        // Child B crashes with 1 event still in flight and mouse_capture active:
        // capture clears and remaining in-flight event drains immediately!
        host.kill_root(ROOT_B);
        router.on_local_root_gone(&mut host, ROOT_B, t0);
        assert_eq!(router.input_in_flight(), 0);
        assert!(router.mouse_capture.is_none());
        assert_eq!(
            host.posted_acks,
            vec![(Some(42), false), (None, false), (None, false)]
        );
    }

    /// An event that isn't sent (its renderer has gone, or the channel
    /// refused it) is settled at once, as one not handled: no ack comes,
    /// and waiting for one would take the renderer for one that doesn't
    /// answer. What is sent waits from when it was sent, and again from
    /// each ack while more are in flight.
    #[test]
    fn an_event_not_sent_is_settled_at_once_and_a_wait_restarts_at_each_ack() {
        let mut host = FakeHost::new();
        let mut router = InputRouter::default();
        let t0 = Instant::now();
        host.unsendable_input = true;
        router.forward_input_event(&mut host, InputEvent::mouse_move(10.0, 10.0), t0);
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(router.ack_waits().count(), 0);
        assert_eq!(host.posted_acks, vec![(None, false)]);

        host.unsendable_input = false;
        let sent = Instant::now();
        router.forward_input_event(&mut host, InputEvent::mouse_move(10.0, 10.0), t0);
        router.forward_input_event(&mut host, InputEvent::mouse_move(20.0, 20.0), t0);
        assert_eq!(router.input_in_flight(), 2);
        let waits: Vec<_> = router.ack_waits().collect();
        let [(root, since)] = waits[..] else {
            panic!("one root waits: {waits:?}");
        };
        assert_eq!(root, ROOT_A);
        assert!(since >= sent);
        let acked = Instant::now();
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        let waits: Vec<_> = router.ack_waits().collect();
        let [(_, since)] = waits[..] else {
            panic!("one root waits: {waits:?}");
        };
        assert!(since >= acked, "the wait restarts at the ack");
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        assert_eq!(router.ack_waits().count(), 0);
    }

    #[test]
    fn child_crash_during_pending_ask_drops_head_and_replays_remaining() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);

        let snapshot: Arc<[AggregatedHitTestRegion]> = Arc::from([
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 300.0),
                Transform::IDENTITY,
                2,
            ),
            region(
                SINK_B,
                HitTestFlags::MINE.union(HitTestFlags::ASK),
                RectF::new(0.0, 0.0, 100.0, 100.0),
                Transform::translate(50.0, 40.0),
                1,
            ),
            region(
                SINK_C,
                HitTestFlags::MINE.union(HitTestFlags::ASK),
                RectF::new(0.0, 0.0, 40.0, 40.0),
                Transform::translate(10.0, 10.0),
                0,
            ),
        ]);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot);
        let t0 = Instant::now();

        // Start ASK on A, enqueue a second move over A (10, 10), resolve A -> B (now ASK is on B).
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 60.0), t0);
        router.forward_input_event(&mut host, InputEvent::mouse_move(10.0, 10.0), t0);
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            1,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(20.0, 20.0)),
            },
            t0,
        );
        assert_eq!(host.sent_hit_tests.len(), 2);
        assert_eq!(host.sent_hit_tests[1].0, ROOT_B);

        // B crashes while HitTestAt is in flight: head event is acked/dropped, queued move (10, 10) routes to A!
        host.kill_root(ROOT_B);
        router.on_local_root_gone(&mut host, ROOT_B, t0);
        assert_eq!(host.posted_acks, vec![(None, false)]);
        assert_eq!(
            host.sent_input,
            vec![(ROOT_A, InputEvent::mouse_move(10.0, 10.0))]
        );
        assert_eq!(router.input_in_flight(), 1);
    }

    #[test]
    fn ask_rejects_stale_spoofed_and_cyclic_replies_and_preserves_pointer_left_order() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE.union(HitTestFlags::ASK)));
        let t0 = Instant::now();

        // Trigger ASK on A and immediately call pointer_left() while ASK is in flight.
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 60.0), t0);
        router.pointer_left(&mut host);
        assert_eq!(host.sent_hit_tests.len(), 1);
        assert!(host.sent_input.is_empty());

        // Stale request_id and wrong sender are ignored.
        router.on_hit_test_result(&mut host, ROOT_A, 999, RemoteHitTestResult::Local, t0);
        router.on_hit_test_result(&mut host, ROOT_B, 1, RemoteHitTestResult::Local, t0);
        assert!(host.sent_input.is_empty());

        // Valid reply Remote(B) dispatches move to B, then queued SyntheticLeave sends MouseLeave to B in FIFO order!
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            1,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(20.0, 20.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![
                (ROOT_B, InputEvent::mouse_move(20.0, 20.0)),
                (ROOT_B, InputEvent::MouseLeave),
            ]
        );
        assert_eq!(router.input_in_flight(), 2);

        // Spoofed/unknown remote token falls back safely to queried root A.
        host.sent_input.clear();
        host.sent_hit_tests.clear();
        router.forward_input_event(&mut host, InputEvent::mouse_move(75.0, 65.0), t0);
        let req_id = host.sent_hit_tests[0].1;
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            req_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_C,
                point: protocol::Unverified::new(PointF::new(5.0, 5.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(ROOT_A, InputEvent::mouse_move(75.0, 65.0))]
        );

        // Local reply dispatches to queried root A.
        host.sent_input.clear();
        host.sent_hit_tests.clear();
        router.forward_input_event(&mut host, InputEvent::mouse_move(76.0, 66.0), t0);
        let req_id = host.sent_hit_tests[0].1;
        router.on_hit_test_result(&mut host, ROOT_A, req_id, RemoteHitTestResult::Local, t0);
        assert_eq!(
            host.sent_input,
            vec![(ROOT_A, InputEvent::mouse_move(76.0, 66.0))]
        );
    }

    #[test]
    fn cursor_manager_separates_same_process_local_roots_and_all_gone_drains() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);

        // A1 (outer) -> B -> A2 (inner, distinct LocalFrameToken ROOT_C)
        let snapshot: Arc<[AggregatedHitTestRegion]> = Arc::from([
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 300.0),
                Transform::IDENTITY,
                2,
            ),
            region(
                SINK_B,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 200.0, 200.0),
                Transform::translate(50.0, 50.0),
                1,
            ),
            region(
                SINK_C,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 80.0, 80.0),
                Transform::translate(20.0, 20.0),
                0,
            ),
        ]);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot);
        let t0 = Instant::now();

        router.on_set_cursor(ROOT_A, CursorType::Hand);
        router.on_set_cursor(ROOT_B, CursorType::IBeam);
        router.on_set_cursor(ROOT_C, CursorType::Cross);

        router.forward_input_event(&mut host, InputEvent::mouse_move(10.0, 10.0), t0);
        assert_eq!(router.cursor(ROOT_A), CursorType::Hand);

        router.forward_input_event(&mut host, InputEvent::mouse_move(60.0, 60.0), t0);
        assert_eq!(router.cursor(ROOT_A), CursorType::IBeam);

        router.forward_input_event(&mut host, InputEvent::mouse_move(90.0, 90.0), t0);
        assert_eq!(router.cursor(ROOT_A), CursorType::Cross);

        // Returning to outer A1 restores Hand (not inner A2's Cross).
        router.forward_input_event(&mut host, InputEvent::mouse_move(10.0, 10.0), t0);
        assert_eq!(router.cursor(ROOT_A), CursorType::Hand);
        assert!(router.input_in_flight() > 0);

        // Whole-tab crash/swap drains every in-flight event and resets cursor to default Pointer.
        let before = router.input_in_flight() as usize;
        host.posted_acks.clear();
        router.on_all_local_roots_gone(&mut host);
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(host.posted_acks.len(), before);
        assert_eq!(router.cursor(ROOT_A), CursorType::Pointer);
    }

    #[test]
    fn wheel_scroll_bubbles_three_levels_with_single_ack_and_continuous_in_flight() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);
        host.set_parent(ROOT_B, ROOT_A);
        host.set_parent(ROOT_C, ROOT_B);

        // A -> B (at 50, 40) -> C (at 20, 10 inside B => tab 70, 50)
        let snapshot: Arc<[AggregatedHitTestRegion]> = Arc::from([
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 300.0),
                Transform::IDENTITY,
                2,
            ),
            region(
                SINK_B,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 160.0, 160.0),
                Transform::translate(50.0, 40.0),
                1,
            ),
            region(
                SINK_C,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 60.0, 60.0),
                Transform::translate(20.0, 10.0),
                0,
            ),
        ]);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot);
        let t0 = Instant::now();

        // 3 lines = 120 CSS px at tab (85, 65) => local (15, 15) in C.
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(85.0, 65.0, ScrollDelta::Lines { x: 0.0, y: 3.0 }),
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_C,
                InputEvent::wheel(15.0, 15.0, ScrollDelta::Lines { x: 0.0, y: 3.0 })
            )]
        );
        assert_eq!(router.input_in_flight(), 1);
        assert!(host.posted_acks.is_empty());

        // C consumes 40px, bubbles 80px to B at B-local (35, 25).
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_C,
            Some(10),
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(0.0, 80.0),
            }),
            None,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_B,
                InputEvent::BubbledScroll {
                    x: 35.0,
                    y: 25.0,
                    delta: PointF::new(0.0, 80.0),
                }
            )]
        );
        assert_eq!(router.input_in_flight(), 1);
        assert!(host.posted_acks.is_empty());

        // B consumes 50px, bubbles 30px to A at tab (85, 65).
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            Some(20),
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(0.0, 30.0),
            }),
            None,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_A,
                InputEvent::BubbledScroll {
                    x: 85.0,
                    y: 65.0,
                    delta: PointF::new(0.0, 30.0),
                }
            )]
        );
        assert_eq!(router.input_in_flight(), 1);
        assert!(host.posted_acks.is_empty());

        // A consumes remainder and commits frame_token 77 -> single ack with A's frame_token!
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_A,
            Some(77),
            Some(WheelScrollOutcome::Consumed),
            None,
        );
        assert!(host.sent_input.is_empty());
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(host.posted_acks, vec![(Some(77), false)]);

        // Monotonic multi-hop budget: C leaves 50 of 120; compromised B cannot re-inflate to 100.
        host.sent_input.clear();
        host.posted_acks.clear();
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(85.0, 65.0, ScrollDelta::Lines { x: 0.0, y: 3.0 }),
            t0,
        );
        router.on_input_event_ack(
            &mut host,
            ROOT_C,
            None,
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(0.0, 50.0),
            }),
            None,
        );
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            None,
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(0.0, 100.0),
            }),
            None,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_A,
                InputEvent::BubbledScroll {
                    x: 85.0,
                    y: 65.0,
                    delta: PointF::new(0.0, 50.0),
                }
            )]
        );
    }

    #[test]
    fn wheel_consumed_stops_bubbling_and_malicious_remaining_is_clamped_or_rejected() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.set_parent(ROOT_B, ROOT_A);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE));
        let t0 = Instant::now();

        // 1. Consumed (e.g. preventDefault or full scroll) never bubbles to A.
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(70.0, 60.0, ScrollDelta::Pixels { x: 0.0, y: 100.0 }),
            t0,
        );
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            Some(1),
            Some(WheelScrollOutcome::Consumed),
            None,
        );
        assert!(host.sent_input.is_empty());
        assert_eq!(host.posted_acks, vec![(None, false)]);
        assert_eq!(router.input_in_flight(), 0);

        // 2. Amplified + fabricated-axis remaining from compromised child is clamped to original budget.
        host.posted_acks.clear();
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(70.0, 60.0, ScrollDelta::Pixels { x: 0.0, y: 100.0 }),
            t0,
        );
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            None,
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(500.0, 9999.0),
            }),
            None,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_A,
                InputEvent::BubbledScroll {
                    x: 70.0,
                    y: 60.0,
                    delta: PointF::new(0.0, 100.0),
                }
            )]
        );
        router.on_input_event_ack(
            &mut host,
            ROOT_A,
            Some(5),
            Some(WheelScrollOutcome::Consumed),
            None,
        );
        assert_eq!(host.posted_acks, vec![(Some(5), false)]);

        // 3. Sign-inverted or non-finite remaining is rejected cleanly without bubbling.
        for bad in [
            PointF::new(0.0, -50.0),
            PointF::new(f32::NAN, f32::INFINITY),
            PointF::new(20.0, 0.0),
        ] {
            host.sent_input.clear();
            host.posted_acks.clear();
            router.forward_input_event(
                &mut host,
                InputEvent::wheel(70.0, 60.0, ScrollDelta::Pixels { x: 0.0, y: 100.0 }),
                t0,
            );
            host.sent_input.clear();
            router.on_input_event_ack(
                &mut host,
                ROOT_B,
                None,
                Some(WheelScrollOutcome::Unconsumed { remaining: bad }),
                None,
            );
            assert!(
                host.sent_input.is_empty(),
                "bad remaining {bad:?} must not bubble"
            );
            assert_eq!(host.posted_acks, vec![(None, false)]);
            assert_eq!(router.input_in_flight(), 0);
        }

        // 4. Negative (upward) wheel clamps upward amplification to original negative budget.
        host.sent_input.clear();
        host.posted_acks.clear();
        router.forward_input_event(
            &mut host,
            InputEvent::wheel(70.0, 60.0, ScrollDelta::Pixels { x: 0.0, y: -60.0 }),
            t0,
        );
        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            None,
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(0.0, -250.0),
            }),
            None,
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_A,
                InputEvent::BubbledScroll {
                    x: 70.0,
                    y: 60.0,
                    delta: PointF::new(0.0, -60.0),
                }
            )]
        );
    }

    #[test]
    fn wheel_bubbling_drains_cleanly_when_intermediate_parent_crashes() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);
        host.set_parent(ROOT_B, ROOT_A);
        host.set_parent(ROOT_C, ROOT_B);
        let snapshot: Arc<[AggregatedHitTestRegion]> = Arc::from([
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 300.0),
                Transform::IDENTITY,
                2,
            ),
            region(
                SINK_B,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 160.0, 160.0),
                Transform::translate(50.0, 40.0),
                1,
            ),
            region(
                SINK_C,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 60.0, 60.0),
                Transform::translate(20.0, 10.0),
                0,
            ),
        ]);
        let mut router = InputRouter::default();
        router.set_hit_test_regions(snapshot);
        let t0 = Instant::now();

        router.forward_input_event(
            &mut host,
            InputEvent::wheel(85.0, 65.0, ScrollDelta::Pixels { x: 0.0, y: 80.0 }),
            t0,
        );
        router.on_input_event_ack(
            &mut host,
            ROOT_C,
            None,
            Some(WheelScrollOutcome::Unconsumed {
                remaining: PointF::new(0.0, 80.0),
            }),
            None,
        );
        assert_eq!(router.input_in_flight(), 1);
        assert!(host.posted_acks.is_empty());

        // B crashes while BubbledScroll is in flight on B -> drains cleanly with 1 ack.
        host.kill_root(ROOT_B);
        router.on_local_root_gone(&mut host, ROOT_B, t0);
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(host.posted_acks, vec![(None, false)]);
    }

    #[test]
    fn key_events_route_to_focused_local_root_and_fall_back_on_crash() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        let mut router = InputRouter::default();
        let t0 = Instant::now();
        let key_a = InputEvent::Key(protocol::input::KeyboardEvent {
            down: true,
            key: "a".to_owned(),
            code: "KeyA".to_owned(),
            text: "a".to_owned(),
            location: 0,
            key_code: 65,
            repeat: false,
            modifiers: Modifiers::NONE,
            clipboard_token: None,
            mac_shortcuts: cfg!(target_os = "macos"),
        });

        // Default focused root is main root A.
        router.forward_input_event(&mut host, key_a.clone(), t0);
        assert_eq!(host.sent_input, vec![(ROOT_A, key_a.clone())]);
        assert_eq!(router.input_in_flight(), 1);
        router.on_input_event_ack(&mut host, ROOT_A, Some(1), None, None);
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(host.posted_acks, vec![(Some(1), false)]);

        // Move focus to OOPIF B -> key routes to ROOT_B and acks against ROOT_B.
        host.sent_input.clear();
        host.posted_acks.clear();
        host.set_focused_root(ROOT_B);
        router.forward_input_event(&mut host, key_a.clone(), t0);
        assert_eq!(host.sent_input, vec![(ROOT_B, key_a.clone())]);
        assert_eq!(router.input_in_flight(), 1);
        router.on_input_event_ack(&mut host, ROOT_B, Some(9), None, None);
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(host.posted_acks, vec![(None, false)]);

        // If focused OOPIF B dies, subsequent keys fall back cleanly to ROOT_A.
        host.sent_input.clear();
        host.posted_acks.clear();
        host.kill_root(ROOT_B);
        router.on_local_root_gone(&mut host, ROOT_B, t0);
        router.forward_input_event(&mut host, key_a.clone(), t0);
        assert_eq!(host.sent_input, vec![(ROOT_A, key_a)]);
    }

    #[test]
    fn key_scroll_bubbling_validation_and_keys_going_to_the_focused_frame() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_root(ROOT_C, SINK_C);
        host.set_parent(ROOT_B, ROOT_A);
        host.set_parent(ROOT_C, ROOT_B);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        host.add_remote(ROOT_B, REMOTE_C, ROOT_C);
        host.set_focused_root(ROOT_C);
        let mut router = InputRouter::default();
        let t0 = Instant::now();

        let make_key = |down: bool, key: &str, modifiers: Modifiers| {
            InputEvent::Key(protocol::input::KeyboardEvent {
                down,
                key: key.to_owned(),
                code: String::new(),
                text: String::new(),
                location: 0,
                key_code: 0,
                repeat: false,
                modifiers,
                clipboard_token: None,
                mac_shortcuts: cfg!(target_os = "macos"),
            })
        };

        // 1. Multi-hop C -> B -> A BubbledKeyScroll carries exact RemoteFrameToken
        //    sources and keeps input_in_flight == 1 until A consumes.
        router.forward_input_event(&mut host, make_key(true, "ArrowDown", Modifiers::NONE), t0);
        assert_eq!(host.sent_input.len(), 1);
        assert_eq!(host.sent_input[0].0, ROOT_C);
        assert_eq!(router.input_in_flight(), 1);

        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_C,
            Some(10),
            None,
            Some(KeyScrollBubble {
                key: KeyScrollKey::ArrowDown,
                shift: false,
            }),
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_B,
                InputEvent::BubbledKeyScroll {
                    source: REMOTE_C,
                    key: KeyScrollKey::ArrowDown,
                    shift: false,
                }
            )]
        );
        assert_eq!(router.input_in_flight(), 1);
        assert!(host.posted_acks.is_empty());

        host.sent_input.clear();
        router.on_input_event_ack(
            &mut host,
            ROOT_B,
            Some(20),
            None,
            Some(KeyScrollBubble {
                key: KeyScrollKey::ArrowDown,
                shift: false,
            }),
        );
        assert_eq!(
            host.sent_input,
            vec![(
                ROOT_A,
                InputEvent::BubbledKeyScroll {
                    source: REMOTE_B,
                    key: KeyScrollKey::ArrowDown,
                    shift: false,
                }
            )]
        );
        assert_eq!(router.input_in_flight(), 1);
        assert!(host.posted_acks.is_empty());

        host.sent_input.clear();
        router.on_input_event_ack(&mut host, ROOT_A, Some(55), None, None);
        assert!(host.sent_input.is_empty());
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(host.posted_acks, vec![(Some(55), false)]);

        // 2. Malicious/forged KeyScrollBubble rejected (wrong key, wrong shift, keyup, Ctrl, non-scroll).
        for (ev, forged) in [
            (
                make_key(true, "ArrowDown", Modifiers::NONE),
                KeyScrollBubble {
                    key: KeyScrollKey::ArrowUp,
                    shift: false,
                },
            ),
            (
                make_key(true, " ", Modifiers::NONE),
                KeyScrollBubble {
                    key: KeyScrollKey::Space,
                    shift: true,
                },
            ),
            (
                make_key(false, "ArrowDown", Modifiers::NONE),
                KeyScrollBubble {
                    key: KeyScrollKey::ArrowDown,
                    shift: false,
                },
            ),
            (
                make_key(
                    true,
                    "ArrowDown",
                    Modifiers {
                        ctrl: true,
                        ..Modifiers::NONE
                    },
                ),
                KeyScrollBubble {
                    key: KeyScrollKey::ArrowDown,
                    shift: false,
                },
            ),
            (
                make_key(true, "a", Modifiers::NONE),
                KeyScrollBubble {
                    key: KeyScrollKey::PageDown,
                    shift: false,
                },
            ),
        ] {
            host.sent_input.clear();
            host.posted_acks.clear();
            router.forward_input_event(&mut host, ev, t0);
            host.sent_input.clear();
            router.on_input_event_ack(&mut host, ROOT_C, None, None, Some(forged));
            assert!(
                host.sent_input.is_empty(),
                "forged KeyScrollBubble {forged:?} must never bubble to parent"
            );
            assert_eq!(host.posted_acks, vec![(None, false)]);
            assert_eq!(router.input_in_flight(), 0);
        }

        // 3. A Tab that hands the focus to another process holds nothing:
        //    its ack is passed on as it comes, and what is typed before the
        //    focus lands goes to the frame focused then (Chromium's); once
        //    the next says it has it, to that one.
        host.set_focused_root(ROOT_A);
        host.sent_input.clear();
        host.posted_acks.clear();
        router.forward_input_event(&mut host, make_key(true, "Tab", Modifiers::NONE), t0);
        assert_eq!(host.sent_input.len(), 1);
        assert_eq!(host.sent_input[0].0, ROOT_A);
        host.sent_input.clear();
        router.on_input_event_ack(&mut host, ROOT_A, Some(100), None, None);
        assert_eq!(host.posted_acks, vec![(Some(100), false)]);
        assert_eq!(router.input_in_flight(), 0);

        let key_x = make_key(true, "x", Modifiers::NONE);
        router.forward_input_event(&mut host, key_x.clone(), t0);
        assert_eq!(host.sent_input, vec![(ROOT_A, key_x.clone())]);
        router.on_input_event_ack(&mut host, ROOT_A, Some(7), None, None);
        host.sent_input.clear();

        host.set_focused_root(ROOT_B);
        router.forward_input_event(&mut host, key_x.clone(), t0);
        assert_eq!(host.sent_input, vec![(ROOT_B, key_x)]);
        router.on_input_event_ack(&mut host, ROOT_B, Some(8), None, None);
        assert_eq!(router.input_in_flight(), 0);
        assert_eq!(
            host.posted_acks,
            vec![(Some(100), false), (Some(7), false), (None, false)]
        );
    }

    #[test]
    fn perspective_3d_child_routes_pointer_and_maps_rect_to_tab() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.set_parent(ROOT_B, ROOT_A);
        let mut router = InputRouter::default();
        let t0 = Instant::now();

        let persp = Transform::translate(100.0, 50.0)
            .then(&Transform::perspective(400.0))
            .then(&Transform::rotate_y(45.0));
        router.set_hit_test_regions(Arc::from(vec![
            region(
                SINK_A,
                HitTestFlags::MINE,
                RectF::new(0.0, 0.0, 400.0, 400.0),
                Transform::IDENTITY,
                1,
            ),
            region(
                SINK_B,
                HitTestFlags::CHILD_SURFACE,
                RectF::new(0.0, 0.0, 100.0, 100.0),
                persp,
                0,
            ),
        ]));

        let local = PointF::new(40.0, 60.0);
        let screen = persp.map_point_2d(local).unwrap();
        router.forward_input_event(
            &mut host,
            InputEvent::MouseDown {
                x: screen.x,
                y: screen.y,
                button: MouseButton::Left,
                buttons: 1,
                modifiers: Modifiers::NONE,
                click_count: 1,
            },
            t0,
        );
        assert_eq!(host.sent_input.len(), 1);
        assert_eq!(host.sent_input[0].0, ROOT_B);
        let InputEvent::MouseDown { x, y, .. } = host.sent_input[0].1 else {
            panic!("expected MouseDown");
        };
        assert!((x - local.x).abs() < 1e-2 && (y - local.y).abs() < 1e-2);

        // Popup rect in child space maps back into tab space via `inverse_2d_projection`.
        let child_rect = RectF::new(10.0, 20.0, 30.0, 20.0);
        let in_tab = router
            .local_root_rect_in_tab(&host, ROOT_B, child_rect)
            .expect("projected rect in tab");
        let expected = persp.map_rect(child_rect);
        assert!(
            (in_tab.x - expected.x).abs() < 1e-2
                && (in_tab.y - expected.y).abs() < 1e-2
                && (in_tab.width - expected.width).abs() < 1e-2
                && (in_tab.height - expected.height).abs() < 1e-2,
            "got {in_tab:?}, expected {expected:?}"
        );
    }

    #[test]
    fn clipboard_paste_queue_ordering_cancel_timeout_and_tokens() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.set_focused_root(ROOT_A);
        let mut router = InputRouter::default();
        router.set_mac(false);
        let t0 = Instant::now();

        let make_key = |down: bool, key: &str, modifiers: Modifiers| {
            InputEvent::Key(protocol::input::KeyboardEvent {
                down,
                key: key.to_owned(),
                code: String::new(),
                text: String::new(),
                location: 0,
                key_code: 0,
                repeat: false,
                modifiers,
                clipboard_token: None,
                mac_shortcuts: false,
            })
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let cmd = Modifiers {
            meta: true,
            ..Modifiers::NONE
        };

        // 1. Ctrl+V mints non-zero token and queues trailing KeyUp + Enter until
        //    ClipboardPasteAck arrives; token is single-use.
        router.forward_input_event(&mut host, make_key(true, "v", ctrl), t0);
        assert_eq!(host.sent_input.len(), 1);
        let paste_token = match &host.sent_input[0].1 {
            InputEvent::Key(k) => k.clipboard_token.expect("paste token minted"),
            other => panic!("unexpected {other:?}"),
        };
        assert_ne!(paste_token.0, 0);
        // The number of the renderer's request it is delivered by.
        assert_eq!(paste_token.0, host.request_ids);
        host.sent_input.clear();

        // Trailing KeyUp + Enter arrive 0 ms later -> queued, NOT sent yet!
        router.forward_input_event(&mut host, make_key(false, "v", ctrl), t0);
        router.forward_input_event(&mut host, make_key(true, "Enter", Modifiers::NONE), t0);
        assert!(host.sent_input.is_empty());
        assert_eq!(router.input_in_flight(), 3);

        // Wrong root or wrong token is rejected.
        assert!(!router.on_request_clipboard_paste(ROOT_B, paste_token));
        assert!(!router.on_request_clipboard_paste(ROOT_A, ClipboardToken(paste_token.0 + 99)));
        // Valid root + token succeeds ONCE (single-use).
        assert!(router.on_request_clipboard_paste(ROOT_A, paste_token));
        assert!(!router.on_request_clipboard_paste(ROOT_A, paste_token));

        // KeyDown ack is held while paste delivery is in flight so input_in_flight stays > 0.
        router.on_input_event_ack(&mut host, ROOT_A, Some(11), None, None);
        assert!(host.posted_acks.is_empty());
        assert_eq!(router.input_in_flight(), 3);

        // Browser delivers clipboard -> target resolved once, then ClipboardPasteAck releases queue.
        assert_eq!(router.delivered_paste(), None);
        assert_eq!(
            router.take_paste_delivery_target(paste_token, t0),
            Some(ROOT_A)
        );
        assert_eq!(router.delivered_paste(), Some((ROOT_A, paste_token)));
        assert_eq!(router.take_paste_delivery_target(paste_token, t0), None);
        router.on_clipboard_paste_ack(&mut host, ROOT_A, paste_token, t0);
        assert_eq!(host.posted_acks, vec![(Some(11), false)]);
        assert_eq!(host.sent_input.len(), 2);
        assert!(matches!(&host.sent_input[0].1, InputEvent::Key(k) if !k.down && k.key == "v"));
        assert!(matches!(&host.sent_input[1].1, InputEvent::Key(k) if k.down && k.key == "Enter"));
        assert_eq!(router.input_in_flight(), 2);
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        assert_eq!(router.input_in_flight(), 0);

        // 2. keydown.preventDefault(): KeyDown ack arrives WITHOUT RequestClipboardPaste ->
        //    paste token is revoked immediately and trailing keys replay right away.
        host.sent_input.clear();
        host.posted_acks.clear();
        router.forward_input_event(&mut host, make_key(true, "v", ctrl), t0);
        let canceled_token = match &host.sent_input[0].1 {
            InputEvent::Key(k) => k.clipboard_token.expect("paste token minted"),
            other => panic!("unexpected {other:?}"),
        };
        host.sent_input.clear();
        router.forward_input_event(&mut host, make_key(false, "v", ctrl), t0);
        assert!(host.sent_input.is_empty());
        router.on_input_event_ack(&mut host, ROOT_A, Some(22), None, None);
        assert_eq!(host.posted_acks, vec![(Some(22), false)]);
        assert_eq!(host.sent_input.len(), 1);
        assert!(!router.on_request_clipboard_paste(ROOT_A, canceled_token));
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        assert_eq!(router.input_in_flight(), 0);

        // 3. Copy write token is bound to target root, single-use, and revoked on InputEventAck.
        host.sent_input.clear();
        router.forward_input_event(&mut host, make_key(true, "c", ctrl), t0);
        let copy_token = match &host.sent_input[0].1 {
            InputEvent::Key(k) => k.clipboard_token.expect("copy token minted"),
            other => panic!("unexpected {other:?}"),
        };
        assert!(!router.consume_write_token(ROOT_B, copy_token));
        assert!(router.consume_write_token(ROOT_A, copy_token));
        assert!(!router.consume_write_token(ROOT_A, copy_token));
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);

        // Unused write token revoked on ack.
        host.sent_input.clear();
        router.forward_input_event(&mut host, make_key(true, "x", ctrl), t0);
        let cut_token = match &host.sent_input[0].1 {
            InputEvent::Key(k) => k.clipboard_token.expect("cut token minted"),
            other => panic!("unexpected {other:?}"),
        };
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        assert!(!router.consume_write_token(ROOT_A, cut_token));

        // 4. macOS mode mints for Cmd+V and NOT Ctrl+V; interactive timeout unsticks stalled paste.
        router.set_mac(true);
        router.set_ask_timeout(Some(INTERACTIVE_ASK_TIMEOUT));
        host.sent_input.clear();
        host.posted_acks.clear();
        router.forward_input_event(&mut host, make_key(true, "v", ctrl), t0);
        assert!(matches!(
            &host.sent_input[0].1,
            InputEvent::Key(k) if k.clipboard_token.is_none()
        ));
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);

        host.sent_input.clear();
        host.posted_acks.clear();
        router.forward_input_event(&mut host, make_key(true, "v", cmd), t0);
        let mac_token = match &host.sent_input[0].1 {
            InputEvent::Key(k) => k.clipboard_token.expect("Cmd+V token minted"),
            other => panic!("unexpected {other:?}"),
        };
        host.sent_input.clear();
        router.forward_input_event(&mut host, make_key(false, "v", cmd), t0);
        assert!(router.on_request_clipboard_paste(ROOT_A, mac_token));
        router.on_input_event_ack(&mut host, ROOT_A, Some(33), None, None);
        assert!(router.next_ask_deadline().is_some());
        router.tick_timeout(&mut host, t0 + INTERACTIVE_PASTE_TIMEOUT);
        assert_eq!(host.posted_acks, vec![(Some(33), false)]);
        assert_eq!(host.sent_input.len(), 1);
        router.on_input_event_ack(&mut host, ROOT_A, None, None, None);
        assert_eq!(router.input_in_flight(), 0);
    }

    #[test]
    fn ask_hit_test_prefers_viz_transform_and_clamps_unverified_remote_point() {
        let mut host = FakeHost::new();
        host.add_root(ROOT_B, SINK_B);
        host.add_remote(ROOT_A, REMOTE_B, ROOT_B);
        host.set_viewport(ROOT_B, gfx::SizeF::new(100.0, 80.0));
        let mut router = InputRouter::default();
        // Child B is at (50, 40) in tab coordinates (size 100x80) with ASK set.
        router.set_hit_test_regions(snapshot_a_b(HitTestFlags::MINE.union(HitTestFlags::ASK)));
        let t0 = Instant::now();

        // 1. When Viz provides an authoritative transform for B, a lying parent
        //    claiming (-9999, 9999) is ignored in favor of Viz's (70-50, 60-40) = (20, 20).
        router.forward_input_event(&mut host, InputEvent::mouse_move(70.0, 60.0), t0);
        let req_id = host.sent_hit_tests[0].1;
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            req_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(-9999.0, 9999.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(ROOT_B, InputEvent::mouse_move(20.0, 20.0))]
        );
        router.on_input_event_ack(&mut host, ROOT_B, None, None, None);

        // 2. When Viz has NO child region for B (fallback to parent's reported
        //    point), out-of-viewport coordinates are clamped to B's viewport (100x80),
        //    and NaN falls back to dispatching on parent A instead of forwarding NaN.
        host.sent_input.clear();
        host.sent_hit_tests.clear();
        host.shown = vec![ROOT_B];
        let parent_only: Arc<[AggregatedHitTestRegion]> = Arc::from([region(
            SINK_A,
            HitTestFlags::MINE,
            RectF::new(0.0, 0.0, 400.0, 300.0),
            Transform::IDENTITY,
            0,
        )]);
        router.set_hit_test_regions(parent_only);

        router.forward_input_event(&mut host, InputEvent::mouse_move(75.0, 65.0), t0);
        let req_id = host.sent_hit_tests[0].1;
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            req_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(500.0, -30.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![(ROOT_B, InputEvent::mouse_move(100.0, 0.0))]
        );
        router.on_input_event_ack(&mut host, ROOT_B, None, None, None);

        host.sent_input.clear();
        host.sent_hit_tests.clear();
        router.forward_input_event(&mut host, InputEvent::mouse_move(76.0, 66.0), t0);
        let req_id = host.sent_hit_tests[0].1;
        router.on_hit_test_result(
            &mut host,
            ROOT_A,
            req_id,
            RemoteHitTestResult::Remote {
                remote: REMOTE_B,
                point: protocol::Unverified::new(PointF::new(f32::NAN, 10.0)),
            },
            t0,
        );
        assert_eq!(
            host.sent_input,
            vec![
                (ROOT_B, InputEvent::MouseLeave),
                (ROOT_A, InputEvent::mouse_move(76.0, 66.0)),
            ]
        );
    }
}
