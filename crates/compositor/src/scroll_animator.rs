//! Compositor-thread smooth scroll animation and wheel-gesture `scrollend`
//! state (`cc::ScrollAnimator` + wheel latching transaction timeout).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gfx::PointF;
use protocol::input::WheelPhase;

use crate::ElementId;
use crate::scroll_curve::ScrollCurve;

/// Idle duration after the last phase-less wheel/touchpad tick before
/// concluding the gesture and emitting `scrollend` (Chromium's
/// `kMouseWheelLatchingTransactionTimeout`, 100 ms).
pub const WHEEL_SCROLLEND_TIMEOUT: Duration = Duration::from_millis(100);

/// Which compositor scroll target a [`SmoothScrollCommand`] addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SmoothScrollTarget {
    /// The local root's viewport (`ElementId::VIEWPORT`).
    Viewport,
    /// A composited scroll container or composited in-process child frame.
    Container(ElementId),
}

impl SmoothScrollTarget {
    /// Converts this target into its [`ElementId`] (`ElementId::VIEWPORT` for
    /// the root viewport).
    pub(crate) fn element_id(self) -> ElementId {
        match self {
            Self::Viewport => ElementId::VIEWPORT,
            Self::Container(id) => id,
        }
    }
}

/// Smooth-scroll directive sent from the main thread to the compositor on
/// commit (`cc::ScrollNode` animation handoff).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SmoothScrollOp {
    /// Smoothly animate to an absolute compositor scroll position
    /// (`offset + scroll_origin`, CSS px).
    AnimateTo(PointF),
    /// Smoothly animate by `delta` (CSS px), accumulated onto any in-flight
    /// animation target (windowed keyboard scrolling on composited scrollers).
    AnimateBy(PointF),
    /// Cancel any active compositor animation and snap `SyncedScrollOffset` to
    /// the committed main-thread base (explicit `instant` scroll or history
    /// restoration).
    Cancel,
}

/// Main-thread smooth-scroll command applied during `LayerTreeHostImpl::commit`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothScrollCommand {
    pub target: SmoothScrollTarget,
    pub op: SmoothScrollOp,
}

/// Tracks an active compositor wheel/touchpad gesture so `scrollend` fires
/// once after the gesture finishes (immediately on `Ended`/`Cancelled`, or
/// after [`WHEEL_SCROLLEND_TIMEOUT`] of silence on phase-less platforms).
#[derive(Debug, Default)]
struct WheelGesture {
    /// Targets that actually scrolled during this gesture.
    targets: Vec<ElementId>,
    /// `true` once `WheelPhase::Started` was seen for this gesture (OS
    /// trackpad phases active); cleared on `Ended`/`Cancelled` or reset.
    phase_tracked: bool,
    /// Earliest instant at which a phase-less gesture times out and flushes
    /// `scrollend` for any non-animating targets.
    idle_deadline: Option<Instant>,
}

/// Manages active compositor-side smooth scroll curves, wheel gesture
/// lifecycles, and completed `scrollend` targets for one [`LayerTreeHostImpl`].
#[derive(Debug, Default)]
pub(crate) struct ScrollAnimator {
    animations: HashMap<SmoothScrollTarget, ScrollCurve>,
    wheel_gesture: WheelGesture,
    pending_scrollends: Vec<ElementId>,
}

impl ScrollAnimator {
    /// Whether any compositor smooth scroll animation is currently running.
    pub(crate) fn has_active_animations(&self) -> bool {
        !self.animations.is_empty()
    }

    /// Whether any `scrollend` target waits to be delivered to the main thread.
    pub(crate) fn has_pending_scrollends(&self) -> bool {
        !self.pending_scrollends.is_empty()
    }

    /// Next idle wheel-gesture timeout, if any.
    pub(crate) fn scrollend_deadline(&self) -> Option<Instant> {
        self.wheel_gesture.idle_deadline
    }

    /// Active smooth scroll destination for `target`, if an animation is
    /// currently running on it.
    pub(crate) fn active_target(&self, target: SmoothScrollTarget) -> Option<PointF> {
        self.animations.get(&target).map(ScrollCurve::target)
    }

    /// Starts or retargets a smooth scroll curve on `target` from `current`
    /// toward `dest` at `now`. Returns `true` if the animation was started
    /// (or retargeted) and `false` if it immediately finished (caller should
    /// snap to `dest`).
    pub(crate) fn start_or_retarget(
        &mut self,
        target: SmoothScrollTarget,
        current: PointF,
        dest: PointF,
        now: Instant,
    ) -> bool {
        let id = target.element_id();
        self.pending_scrollends.retain(|existing| *existing != id);
        if let Some(curve) = self.animations.get_mut(&target) {
            curve.retarget(now, dest);
            if curve.is_finished(now) {
                self.animations.remove(&target);
                return false;
            }
            return true;
        }
        let curve = ScrollCurve::new(current, dest, now);
        if curve.is_finished(now) {
            return false;
        }
        self.animations.insert(target, curve);
        true
    }

    /// Cancels any active animation (and clears wheel-gesture tracking) on
    /// `target`.
    pub(crate) fn cancel(&mut self, target: SmoothScrollTarget) {
        self.animations.remove(&target);
        let id = target.element_id();
        self.wheel_gesture
            .targets
            .retain(|existing| *existing != id);
        if self.wheel_gesture.targets.is_empty() {
            self.wheel_gesture.idle_deadline = None;
        }
    }

    /// Cancels only the running animation on `target` (e.g. when a 1:1
    /// touchpad `Pixels` scroll takes over), leaving wheel-gesture tracking
    /// intact so `scrollend` still fires when the touchpad gesture ends.
    pub(crate) fn cancel_animation_only(&mut self, target: SmoothScrollTarget) {
        self.animations.remove(&target);
    }

    /// Records a wheel/touchpad input event's `phase` and any scrollers that
    /// moved (instantly or by starting/retargeting an animation). Returns
    /// `true` if `pending_scrollends` gained new targets (requiring a main
    /// frame).
    pub(crate) fn on_wheel_event(
        &mut self,
        phase: WheelPhase,
        moved_targets: &[ElementId],
        now: Instant,
    ) -> bool {
        for &id in moved_targets {
            self.pending_scrollends.retain(|existing| *existing != id);
            if !self.wheel_gesture.targets.contains(&id) {
                self.wheel_gesture.targets.push(id);
            }
        }
        match phase {
            WheelPhase::Started => {
                self.wheel_gesture.phase_tracked = true;
                self.wheel_gesture.idle_deadline = None;
                false
            }
            WheelPhase::Moved => {
                if !self.wheel_gesture.phase_tracked && !self.wheel_gesture.targets.is_empty() {
                    self.wheel_gesture.idle_deadline = now.checked_add(WHEEL_SCROLLEND_TIMEOUT);
                }
                false
            }
            WheelPhase::None => {
                self.wheel_gesture.phase_tracked = false;
                if !self.wheel_gesture.targets.is_empty() {
                    self.wheel_gesture.idle_deadline = now.checked_add(WHEEL_SCROLLEND_TIMEOUT);
                }
                false
            }
            WheelPhase::Ended | WheelPhase::Cancelled => {
                self.wheel_gesture.phase_tracked = false;
                self.wheel_gesture.idle_deadline = None;
                self.flush_non_animating_wheel_targets()
            }
        }
    }

    /// Fires the idle wheel-gesture timer if due by `now`. Returns `true` if
    /// any target was promoted to `pending_scrollends`.
    pub(crate) fn on_scrollend_deadline(&mut self, now: Instant) -> bool {
        if self.wheel_gesture.idle_deadline.is_some_and(|d| d <= now) {
            self.wheel_gesture.idle_deadline = None;
            return self.flush_non_animating_wheel_targets();
        }
        false
    }

    /// Advances every active animation to `now`, calling `apply(target, pos)`
    /// to write the sampled compositor scroll position. Returns `true` if any
    /// scroll offset changed or any animation completed.
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        mut apply: impl FnMut(SmoothScrollTarget, PointF) -> bool,
    ) -> bool {
        if self.animations.is_empty() {
            return false;
        }
        let targets: Vec<SmoothScrollTarget> = self.animations.keys().copied().collect();
        let mut changed = false;
        for target in targets {
            let Some(&curve) = self.animations.get(&target) else {
                continue;
            };
            let (pos, finished) = curve.sample(now);
            changed |= apply(target, pos);
            if finished {
                self.animations.remove(&target);
                let id = target.element_id();
                self.wheel_gesture
                    .targets
                    .retain(|existing| *existing != id);
                if self.wheel_gesture.targets.is_empty() {
                    self.wheel_gesture.idle_deadline = None;
                }
                if !self.wheel_gesture.phase_tracked {
                    self.push_scrollend(id);
                }
                changed = true;
            }
        }
        changed
    }

    /// Drops animations for containers that left the scroll tree on commit and
    /// clamps remaining curves to updated bounds.
    pub(crate) fn reconcile_after_commit(
        &mut self,
        clamp: impl Fn(SmoothScrollTarget, PointF) -> Option<PointF>,
    ) {
        let targets: Vec<SmoothScrollTarget> = self.animations.keys().copied().collect();
        for target in targets {
            let Some(curve) = self.animations.get_mut(&target) else {
                continue;
            };
            if clamp(target, curve.target()).is_none() {
                self.animations.remove(&target);
                continue;
            }
            curve.clamp_to(|p| clamp(target, p).unwrap_or(p));
        }
    }

    /// Records a target that finished scrolling immediately (e.g. a tiny
    /// sub-epsilon smooth request that snapped directly to its destination).
    pub(crate) fn push_scrollend(&mut self, id: ElementId) {
        if !self.pending_scrollends.contains(&id) {
            self.pending_scrollends.push(id);
        }
    }

    /// Takes all pending `scrollend` targets (sorted for deterministic order).
    pub(crate) fn take_pending_scrollends(&mut self) -> Vec<ElementId> {
        let mut out = std::mem::take(&mut self.pending_scrollends);
        out.sort();
        out
    }

    /// Clears all animations, gesture state, and pending `scrollend` targets
    /// when switching to another document.
    pub(crate) fn reset(&mut self) {
        self.animations.clear();
        self.wheel_gesture = WheelGesture::default();
        self.pending_scrollends.clear();
    }

    fn flush_non_animating_wheel_targets(&mut self) -> bool {
        let mut flushed = false;
        let targets = std::mem::take(&mut self.wheel_gesture.targets);
        for id in targets {
            let key = if id == ElementId::VIEWPORT {
                SmoothScrollTarget::Viewport
            } else {
                SmoothScrollTarget::Container(id)
            };
            if self.animations.contains_key(&key) {
                self.wheel_gesture.targets.push(id);
            } else {
                self.push_scrollend(id);
                flushed = true;
            }
        }
        flushed
    }
}
