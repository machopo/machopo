//! Scrolling (Blink's `ScrollableArea`s, and the scroll part of
//! `EventHandler`): the viewport's offset, which the compositor applies,
//! and each scroll container's, which pre-paint turns into a scroll
//! translation. Wheels over a container (which the compositor passes on)
//! scroll the innermost one under the pointer and pass what it can't take
//! to the ones around it, then the viewport (scroll chaining, without
//! latching). A scrolling key scrolls one box, from the focused element
//! out (`keyboard`). The compositor scrolls the viewport itself, by wheels
//! elsewhere, and so the containers that are layers, and hands that over
//! (`apply_compositor_delta`).
//!
//! How far each scroller moves is the compositor's math
//! (`compositor::ScrollNode`), which the compositor scrolls with too: this
//! module finds the scrollers and turns them into its nodes, as Blink's
//! `PropertyTreeManager` turns paint's scroll nodes into cc's.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use compositor::{
    ElementId, OverscrollBehavior, ScrollCurve, ScrollKey, ScrollNode, key_scroll_delta,
};
use computed_style::{ComputedStyle, Overflow, ScrollBehavior, ScrollInsets};
use gfx::{
    NodeId, NodeIdHashMap, PointF, RectF, ScrollAlignment, ScrollBehaviorOption,
    ScrollIntoViewParams, SizeF,
};
use layout::{BoxFragment, BoxTree, StickyPositions, StickyState};
use paint::{PrePaint, ScrollOffsets};

use crate::compositing;

/// How following a link to `#target` shows it (Blink's `FragmentAnchor`):
/// its top at the top, and sideways only if it isn't in view; respects CSS
/// `scroll-behavior`.
pub(crate) const FRAGMENT_ANCHOR: ScrollIntoViewParams = ScrollIntoViewParams {
    block: ScrollAlignment::Start,
    inline: ScrollAlignment::Nearest,
    nearest_only: false,
    behavior: ScrollBehaviorOption::Auto,
};

/// Same-document history traversal `#fragment` fallback: always instant.
pub(crate) const FRAGMENT_ANCHOR_INSTANT: ScrollIntoViewParams = ScrollIntoViewParams {
    block: ScrollAlignment::Start,
    inline: ScrollAlignment::Nearest,
    nearest_only: false,
    behavior: ScrollBehaviorOption::Instant,
};

/// How an element is scrolled into view in its scroll container alone (a
/// list box's option: Blink's `ScrollAlignment::ToEdgeIfNeeded` on both
/// axes, nothing around the list box scrolled).
pub(crate) const IN_CONTAINER: ScrollIntoViewParams = ScrollIntoViewParams {
    block: ScrollAlignment::Nearest,
    inline: ScrollAlignment::Nearest,
    nearest_only: true,
    behavior: ScrollBehaviorOption::Instant,
};

/// Main-thread smooth-scroll directive queued for handoff to the compositor
/// on the next commit (coordinates are document-relative scroll offsets;
/// `FrameView` adds each scroller's `scroll_origin` when converting to
/// `compositor::SmoothScrollCommand`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CompositorSmoothDirective {
    AnimateTo(PointF),
    Cancel,
}

/// Active main-thread smooth scroll animation (used for non-composited
/// scrollers such as `overflow: hidden`, child frames, and newly started
/// scrolls prior to composited handoff).
#[derive(Debug, Clone, Copy)]
pub(crate) struct MainSmoothScroll {
    pub(crate) curve: ScrollCurve,
    /// Whether this animation has already changed the scroll offset by at
    /// least one step (so interrupting it later to the current offset still
    /// emits `scrollend`).
    pub(crate) moved: bool,
}

/// Active compositor-owned smooth scroll animation mirrored on the main thread
/// so repeated keyboard steps can accumulate onto `target` and instant scrolls
/// know whether an animation is in flight.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CompositedSmooth {
    pub(crate) target: PointF,
    pub(crate) moved: bool,
}

/// Resolves CSSOM View's `ScrollBehaviorOption` against a scrolling box's CSS
/// `scroll-behavior` property.
pub(crate) fn resolve_smooth(option: ScrollBehaviorOption, css: ScrollBehavior) -> bool {
    match option {
        ScrollBehaviorOption::Smooth => true,
        ScrollBehaviorOption::Instant => false,
        ScrollBehaviorOption::Auto => css == ScrollBehavior::Smooth,
    }
}

/// Returns the viewport's CSS `scroll-behavior` from the root element (`<html>`).
/// Per CSSOM View, `<body>`'s `scroll-behavior` never propagates to the viewport.
pub(crate) fn root_scroll_behavior(view: &BoxFragment) -> ScrollBehavior {
    layout::root_element(view).map_or(ScrollBehavior::Auto, |root| root.style.rare.scroll_behavior)
}

/// What of the viewport, `port` large, `scroll-padding` leaves, from its top
/// left: the root element's (css-scroll-snap 1; never `<body>`'s).
fn viewport_viewing_region(view: &BoxFragment, port: SizeF) -> RectF {
    let port = RectF::new(0.0, 0.0, port.width, port.height);
    layout::root_element(view).map_or(port, |root| {
        root.style.rare.scroll_insets.optimal_viewing_region(port)
    })
}

/// The offsets change only through [`ScrollState::set_viewport`] and
/// [`ScrollState::set_container`], which note what moved for its `scroll`
/// event and drop the scroller's scroll anchor (Blink's
/// `PaintLayerScrollableArea::UpdateScrollOffset` clears it for an
/// explicit scroll), and the clamp and scroll anchoring's own moves, which
/// keep it.
#[derive(Debug, Default)]
pub(crate) struct ScrollState {
    /// The viewport's offset, CSS px.
    pub(crate) viewport: PointF,
    /// Each scroll container's, by element.
    pub(crate) containers: ScrollOffsets,
    /// The viewport as a scroller, from the last layout; `None` before the
    /// first, when nothing can scroll.
    pub(crate) viewport_node: Option<Scroller>,
    /// What moved since the last scroll steps, in the order it first did,
    /// each once: the viewport (`None`) or a container (Blink's
    /// `Document::EnqueueScrollEventForNode`, its per-frame queue).
    scrolled: Vec<Option<NodeId>>,
    /// What finished scrolling and waits for a `scrollend` event at the next
    /// rendering update, in order, each once (`None`: viewport).
    pending_scrollend: Vec<Option<NodeId>>,
    /// Active main-thread smooth scroll animations (non-composited scrollers
    /// and newly queued smooth scrolls awaiting composited handoff).
    pub(crate) smooth_animations: HashMap<Option<NodeId>, MainSmoothScroll>,
    /// Scrollers whose smooth scroll animation is currently running on the
    /// compositor thread.
    pub(crate) composited_animating: HashMap<Option<NodeId>, CompositedSmooth>,
    /// Smooth-scroll cancel/retarget directives to hand to `LayerTreeHost` on
    /// the next commit.
    pub(crate) pending_compositor_commands: Vec<(Option<NodeId>, CompositorSmoothDirective)>,
    /// Something moved since the last pre-paint (Blink's
    /// `SetNeedsPaintPropertyUpdate` on a scroll).
    pub(crate) needs_pre_paint: bool,
    /// The sticky boxes of the last layout (Blink's sticky constraints,
    /// which `ExecutePendingStickyUpdates` works out after layout).
    pub(crate) sticky: StickyPositions,
    /// How far each moves with the offsets now: worked out again from
    /// `sticky` whenever something scrolls (Blink's
    /// `InvalidatePaintForStickyDescendants`); and how far each may.
    pub(crate) stuck: StickyState,
    /// Each scroller's scroll anchor (`crate::scroll_anchor`): the
    /// viewport's (`None`, first) and containers', by element.
    pub(crate) anchors: std::collections::BTreeMap<Option<NodeId>, ScrollAnchor>,
}

/// A scroller's scroll anchor (Blink's `ScrollAnchor`): the box or text,
/// and how far its top was below the top of what the scroller showed when
/// it was picked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollAnchor {
    pub(crate) node: layout::ScrollAnchorNode,
    pub(crate) offset: f32,
}

/// The viewport's scroller: `viewport` over the `document` of `view`, with
/// the viewport's `overflow` (the box tree's, from the root element or
/// `<body>`) and the root element's `overscroll-behavior` (never
/// `<body>`'s). Unlike a scroll container's, only `hidden` stops the user
/// scrolling it: a `visible` one scrolls.
pub(crate) fn viewport_scroll_node(
    view: &BoxFragment,
    viewport: SizeF,
    document: SizeF,
    overflow: (Overflow, Overflow),
) -> ScrollNode {
    ScrollNode {
        container_bounds: viewport,
        bounds: document,
        user_scrollable_horizontal: overflow.0 != Overflow::Hidden,
        user_scrollable_vertical: overflow.1 != Overflow::Hidden,
        overscroll_behavior: layout::root_element(view).map_or(OverscrollBehavior::AUTO, |root| {
            overscroll_behavior(&root.style)
        }),
    }
}

/// `style`'s `overscroll-behavior`, as the compositor has it.
fn overscroll_behavior(style: &ComputedStyle) -> OverscrollBehavior {
    compositing::overscroll_behavior(
        style.rare.overscroll_behavior_x,
        style.rare.overscroll_behavior_y,
    )
}

/// A scroller as the main thread scrolls it (Blink's `ScrollableArea`):
/// the compositor's math, on positions from the scrollable overflow's left
/// and top (`ScrollNode`), and the scroll origin, which the main thread's
/// offsets are from (`ScrollOffset`, `scrollLeft`: negative toward the
/// start of an axis whose origin is at its end, `layout::scroll_origin`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Scroller {
    pub(crate) node: ScrollNode,
    pub(crate) origin: PointF,
}

impl Scroller {
    /// `offset` within what can be scrolled: from `-origin` to the
    /// compositor's farthest position less the origin. As it is if it is
    /// (the position and back would be off in its last bits).
    pub(crate) fn clamp(&self, offset: PointF) -> PointF {
        let at = add(offset, self.origin);
        let clamped = self.node.clamp_scroll_offset(at);
        if clamped == at {
            offset
        } else {
            sub(clamped, self.origin)
        }
    }

    /// `ScrollNode::scroll_by` on an offset from the origin.
    pub(crate) fn scroll_by(&self, offset: &mut PointF, rest: &mut PointF) -> bool {
        let mut at = add(*offset, self.origin);
        if !self.node.scroll_by(&mut at, rest) {
            return false;
        }
        *offset = sub(at, self.origin);
        true
    }
}

/// What a scroll changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scrolled {
    /// The viewport moved: the compositor draws again from its tiles.
    pub(crate) viewport: bool,
    /// A container moved: pre-paint and paint run again.
    pub(crate) containers: bool,
    /// Nothing moved, and it goes no further out: an `overscroll-behavior`
    /// keeps it (a key's only: what is left of a wheel says so itself).
    pub(crate) kept: bool,
}

impl ScrollState {
    /// Moves the viewport to `offset`, a scroll by the user, script or the
    /// compositor: its anchor goes. Whether it moved.
    pub(crate) fn set_viewport(&mut self, offset: PointF) -> bool {
        let moved = self.move_viewport(offset);
        if moved {
            self.anchors.remove(&None);
        }
        moved
    }

    /// Moves container `element` to `offset`, as `set_viewport` the
    /// viewport.
    pub(crate) fn set_container(&mut self, element: NodeId, offset: PointF) -> bool {
        let moved = self.move_container(element, offset);
        if moved {
            self.anchors.remove(&Some(element));
        }
        moved
    }

    /// Moves `scroller` (`None`: the viewport) to `offset` keeping its
    /// anchor: scroll anchoring's adjustment.
    pub(crate) fn move_scroller(&mut self, scroller: Option<NodeId>, offset: PointF) -> bool {
        match scroller {
            None => self.move_viewport(offset),
            Some(element) => self.move_container(element, offset),
        }
    }

    fn move_viewport(&mut self, offset: PointF) -> bool {
        if offset == self.viewport {
            return false;
        }
        self.viewport = offset;
        self.note_scrolled(None);
        true
    }

    fn move_container(&mut self, element: NodeId, offset: PointF) -> bool {
        let current = self.containers.get(&element).copied().unwrap_or_default();
        if offset == current {
            return false;
        }
        self.containers.insert(element, offset);
        self.note_scrolled(Some(element));
        true
    }

    /// The sticky boxes of a new layout.
    pub(crate) fn set_sticky(&mut self, sticky: StickyPositions) {
        self.sticky = sticky;
        self.stuck = StickyState {
            offsets: self.sticky.offsets(&self.containers, self.viewport),
            reaches: self.sticky.reaches(),
        };
    }

    fn note_scrolled(&mut self, target: Option<NodeId>) {
        self.needs_pre_paint = true;
        if !self.sticky.is_empty() {
            self.stuck.offsets = self.sticky.offsets(&self.containers, self.viewport);
        }
        if !self.scrolled.contains(&target) {
            self.scrolled.push(target);
        }
    }

    /// What moved since last asked, for the scroll steps: the viewport
    /// (`None`) or containers, in order.
    pub(crate) fn take_scrolled(&mut self) -> Vec<Option<NodeId>> {
        std::mem::take(&mut self.scrolled)
    }

    /// Whether something moved that the scroll steps haven't seen.
    pub(crate) fn has_scrolled(&self) -> bool {
        !self.scrolled.is_empty()
    }

    /// Records `target` (`None`: viewport) as ready to dispatch `scrollend` on
    /// the next rendering update (deduplicated per frame).
    pub(crate) fn note_scrollend(&mut self, target: Option<NodeId>) {
        if !self.pending_scrollend.contains(&target) {
            self.pending_scrollend.push(target);
        }
    }

    /// Records `scrollend` for `target` only when no smooth animation is
    /// currently running on `target`.
    pub(crate) fn note_scrollend_if_idle(&mut self, target: Option<NodeId>) {
        if !self.is_animating(target) {
            self.note_scrollend(target);
        }
    }

    /// Whether `target` currently has a smooth animation on either thread.
    pub(crate) fn is_animating(&self, target: Option<NodeId>) -> bool {
        self.smooth_animations.contains_key(&target)
            || self.composited_animating.contains_key(&target)
    }

    /// Whether any main-thread smooth animation is currently active.
    pub(crate) fn has_main_smooth_animations(&self) -> bool {
        !self.smooth_animations.is_empty()
    }

    /// Whether any `scrollend` event is queued for the next rendering update.
    pub(crate) fn has_pending_scrollend(&self) -> bool {
        !self.pending_scrollend.is_empty()
    }

    /// Drains ready `scrollend` targets, leaving behind any target that
    /// re-entered `scrolled` or started animating during `scroll` handlers
    /// so `scroll` always precedes `scrollend`.
    pub(crate) fn take_ready_scrollends(
        &mut self,
        is_held: impl Fn(Option<NodeId>) -> bool,
    ) -> Vec<Option<NodeId>> {
        let mut ready = Vec::new();
        let mut keep = Vec::new();
        for target in std::mem::take(&mut self.pending_scrollend) {
            if self.is_animating(target) || is_held(target) {
                // Still actively scrolling: drop stale scrollend until it stops.
                continue;
            }
            if self.scrolled.contains(&target) {
                // A `scroll` handler scrolled again synchronously; fire
                // `scrollend` on the next frame after that `scroll` event.
                keep.push(target);
            } else {
                ready.push(target);
            }
        }
        self.pending_scrollend = keep;
        ready
    }

    /// Current offset of `target` (`None`: viewport).
    pub(crate) fn current_offset(&self, target: Option<NodeId>) -> PointF {
        match target {
            None => self.viewport,
            Some(element) => self.containers.get(&element).copied().unwrap_or_default(),
        }
    }

    /// Active smooth scroll destination of `target`, if animating on either
    /// thread.
    pub(crate) fn active_smooth_target(&self, target: Option<NodeId>) -> Option<PointF> {
        if let Some(anim) = self.smooth_animations.get(&target) {
            Some(anim.curve.target())
        } else {
            self.composited_animating.get(&target).map(|c| c.target)
        }
    }

    /// Cancels any smooth animation on `target` (queuing a compositor `Cancel`
    /// so the impl thread drops any active animation and snaps to main's base).
    /// Returns whether an active animation had already moved the offset.
    pub(crate) fn cancel_smooth(&mut self, target: Option<NodeId>) -> bool {
        let mut had_moved = false;
        if let Some(anim) = self.smooth_animations.remove(&target) {
            had_moved |= anim.moved;
        }
        if let Some(comp) = self.composited_animating.remove(&target) {
            had_moved |= comp.moved;
        }
        self.pending_compositor_commands
            .retain(|(t, _)| *t != target);
        self.pending_compositor_commands
            .push((target, CompositorSmoothDirective::Cancel));
        had_moved
    }

    /// Starts or retargets a smooth scroll toward `clamped_dest` (already
    /// clamped to `target`'s limits) at `now`. Returns `true` if a smooth
    /// animation was started/retargeted or a sub-epsilon snap moved the offset.
    pub(crate) fn start_or_retarget_smooth(
        &mut self,
        target: Option<NodeId>,
        clamped_dest: PointF,
        now: Instant,
    ) -> bool {
        let current = self.current_offset(target);
        if clamped_dest == current && !self.is_animating(target) {
            return false;
        }
        self.pending_scrollend
            .retain(|existing| *existing != target);
        self.anchors.remove(&target);
        if let Some(comp) = self.composited_animating.get_mut(&target) {
            comp.target = clamped_dest;
            self.pending_compositor_commands
                .retain(|(t, _)| *t != target);
            self.pending_compositor_commands
                .push((target, CompositorSmoothDirective::AnimateTo(clamped_dest)));
            return true;
        }
        if let Some(anim) = self.smooth_animations.get_mut(&target) {
            anim.curve.retarget(now, clamped_dest);
            if anim.curve.is_finished(now) {
                let had_moved = anim.moved;
                self.smooth_animations.remove(&target);
                let moved = match target {
                    None => self.set_viewport(clamped_dest),
                    Some(el) => self.set_container(el, clamped_dest),
                };
                if moved || had_moved {
                    self.note_scrollend(target);
                }
                return moved || had_moved;
            }
            return true;
        }
        let curve = ScrollCurve::new(current, clamped_dest, now);
        if curve.is_finished(now) {
            let moved = match target {
                None => self.set_viewport(clamped_dest),
                Some(el) => self.set_container(el, clamped_dest),
            };
            if moved {
                self.note_scrollend(target);
            }
            return moved;
        }
        self.smooth_animations.insert(
            target,
            MainSmoothScroll {
                curve,
                moved: false,
            },
        );
        true
    }

    /// Advances main-thread smooth scroll curves to `now`, skipping any target
    /// for which `skip(target)` returns `true` (e.g. root composited targets
    /// about to be handed off to the compositor in this `BeginMainFrame`).
    pub(crate) fn tick_smooth_scrolls(
        &mut self,
        view: Option<&BoxFragment>,
        now: Instant,
        skip: impl Fn(Option<NodeId>) -> bool,
        is_held: impl Fn(Option<NodeId>) -> bool,
    ) -> Scrolled {
        if self.smooth_animations.is_empty() {
            return Scrolled::default();
        }
        let mut scrolled = Scrolled::default();
        let targets: Vec<Option<NodeId>> = self.smooth_animations.keys().copied().collect();
        for target in targets {
            if skip(target) {
                continue;
            }
            let Some(&anim) = self.smooth_animations.get(&target) else {
                continue;
            };
            let (pos, finished) = anim.curve.sample(now);
            let clamped = match target {
                None => self.viewport_node.map_or(pos, |node| node.clamp(pos)),
                Some(element) => view
                    .and_then(|v| container_scroller_and_behavior(v, element))
                    .map_or(pos, |(node, _)| node.clamp(pos)),
            };
            let moved = match target {
                None => {
                    let m = self.set_viewport(clamped);
                    scrolled.viewport |= m;
                    m
                }
                Some(element) => {
                    let m = self.set_container(element, clamped);
                    scrolled.containers |= m;
                    m
                }
            };
            let total_moved = anim.moved || moved;
            if finished {
                self.smooth_animations.remove(&target);
                if total_moved && !is_held(target) {
                    self.note_scrollend(target);
                }
            } else if let Some(entry) = self.smooth_animations.get_mut(&target) {
                entry.moved = total_moved;
            }
        }
        scrolled
    }

    /// `scroller` scrolls `target` (the viewport, `None`, or a container)
    /// by as much of `rest` as it can (`ScrollNode::scroll_by`), taking it
    /// from `rest`. Whether it moved.
    pub(crate) fn scroll_by(
        &mut self,
        target: Option<NodeId>,
        scroller: &Scroller,
        rest: &mut PointF,
    ) -> bool {
        let mut offset = match target {
            None => self.viewport,
            Some(element) => self.containers.get(&element).copied().unwrap_or_default(),
        };
        if !scroller.scroll_by(&mut offset, rest) {
            return false;
        }
        match target {
            None => self.set_viewport(offset),
            Some(element) => self.set_container(element, offset),
        };
        true
    }

    /// Keeps every offset within its range, after a layout of `tree`
    /// (`view`) changed what can be scrolled (`viewport_node` first): one
    /// clamped moved, and gets its `scroll` event (Blink's `kClamping`
    /// scroll). A container that is gone is dropped. Only the containers
    /// with an offset are looked at, each found from the tree's indexes
    /// (Blink's `PaintLayerScrollableArea::UpdateAfterLayout`, each area
    /// its own): this is after every layout, and going over every fragment
    /// for the scroll containers cost more than the layout of a small
    /// change.
    pub(crate) fn clamp(&mut self, tree: &BoxTree, view: &BoxFragment) {
        if let Some(node) = self.viewport_node {
            if self.move_viewport(node.clamp(self.viewport)) {
                self.note_scrollend_if_idle(None);
            }
            if let Some(anim) = self.smooth_animations.get_mut(&None) {
                anim.curve.clamp_to(|p| node.clamp(p));
            }
            if let Some(comp) = self.composited_animating.get_mut(&None) {
                comp.target = node.clamp(comp.target);
            }
        }
        #[cfg(debug_assertions)]
        self.assert_scrollers_as_walked(tree, view);
        let offsets: Vec<(NodeId, PointF)> =
            self.containers.iter().map(|(e, o)| (*e, *o)).collect();
        for (element, offset) in offsets {
            match scroller_of(tree, view, element) {
                Some(scroller) => {
                    if self.move_container(element, scroller.clamp(offset)) {
                        self.note_scrollend_if_idle(Some(element));
                    }
                    if let Some(anim) = self.smooth_animations.get_mut(&Some(element)) {
                        anim.curve.clamp_to(|p| scroller.clamp(p));
                    }
                    if let Some(comp) = self.composited_animating.get_mut(&Some(element)) {
                        comp.target = scroller.clamp(comp.target);
                    }
                }
                None => {
                    self.containers.remove(&element);
                    self.smooth_animations.remove(&Some(element));
                    self.composited_animating.remove(&Some(element));
                }
            }
        }
        // Drop main-thread animations on containers that disappeared before
        // ever writing an offset into `self.containers`.
        let anim_elements: Vec<NodeId> = self.smooth_animations.keys().filter_map(|t| *t).collect();
        for element in anim_elements {
            match scroller_of(tree, view, element) {
                Some(scroller) => {
                    if let Some(anim) = self.smooth_animations.get_mut(&Some(element)) {
                        anim.curve.clamp_to(|p| scroller.clamp(p));
                    }
                }
                None => {
                    self.smooth_animations.remove(&Some(element));
                    self.composited_animating.remove(&Some(element));
                }
            }
        }
    }

    /// That each container with an offset has, found from the tree's
    /// indexes, the scroller that going over every fragment finds for it.
    #[cfg(debug_assertions)]
    fn assert_scrollers_as_walked(&self, tree: &BoxTree, view: &BoxFragment) {
        if self.containers.is_empty() {
            return;
        }
        let mut walked = NodeIdHashMap::default();
        container_nodes(view, &mut walked);
        for &element in self.containers.keys() {
            assert_eq!(
                scroller_of(tree, view, element),
                walked.get(&element).copied(),
                "a scroll container found from the tree's indexes is as found over the fragments"
            );
        }
    }

    /// Script scrolls `target` (`None`: the viewport) to `offset`, clamped
    /// to what its scroller can scroll now, whatever the user may (Blink's
    /// `ScrollableArea::SetProgrammaticScrollOffset`), honoring `behavior`.
    /// Nothing for an element that isn't a scroll container, or before the
    /// first layout. Returns whether scrolling occurred or a smooth scroll
    /// started/retargeted.
    #[cfg(test)]
    pub(crate) fn scroll_to(
        &mut self,
        view: &BoxFragment,
        target: Option<NodeId>,
        offset: PointF,
    ) -> bool {
        self.scroll_to_with_behavior(
            view,
            target,
            offset,
            ScrollBehaviorOption::Instant,
            Instant::now(),
        )
    }

    pub(crate) fn scroll_to_with_behavior(
        &mut self,
        view: &BoxFragment,
        target: Option<NodeId>,
        offset: PointF,
        behavior: ScrollBehaviorOption,
        now: Instant,
    ) -> bool {
        let (clamped, css_behavior) = match target {
            None => {
                let Some(node) = self.viewport_node else {
                    return false;
                };
                (node.clamp(offset), root_scroll_behavior(view))
            }
            Some(element) => {
                let Some((node, css_behavior)) = container_scroller_and_behavior(view, element)
                else {
                    return false;
                };
                (node.clamp(offset), css_behavior)
            }
        };
        if resolve_smooth(behavior, css_behavior) {
            return self.start_or_retarget_smooth(target, clamped, now);
        }
        let had_moved = self.cancel_smooth(target);
        let moved = match target {
            None => self.set_viewport(clamped),
            Some(element) => self.set_container(element, clamped),
        };
        if moved || had_moved {
            self.note_scrollend(target);
        }
        moved || had_moved
    }

    /// A wheel at `point` (viewport CSS px) scrolling by `delta`: the
    /// innermost scroll container under it that can move that way takes
    /// what it can, the ones around it the rest, then the viewport, as far
    /// as their `overscroll-behavior` lets it go on. The main frame's; a
    /// container in a child frame (or its viewport) is `child_frame`'s to
    /// scroll, by its iframe and element, taking what it can of the rest;
    /// whether it moved.
    #[cfg(test)]
    pub(crate) fn wheel(
        &mut self,
        pre: &PrePaint,
        view: &BoxFragment,
        point: PointF,
        delta: PointF,
        child_frame: &mut dyn FnMut(NodeId, NodeId, &Scroller, &mut PointF) -> bool,
    ) -> Scrolled {
        self.wheel_with_remaining(pre, view, point, delta, None, child_frame)
            .0
    }

    /// Like [`Self::wheel`], also returning the unconsumed CSS-pixel delta and
    /// which local targets moved (for `scrollend` tracking). When `smooth` is
    /// `Some(now)` (windowed discrete wheel lines), accumulates onto smooth
    /// scroll curves starting at `now` instead of jumping immediately.
    pub(crate) fn wheel_with_remaining(
        &mut self,
        pre: &PrePaint,
        view: &BoxFragment,
        point: PointF,
        delta: PointF,
        smooth: Option<Instant>,
        child_frame: &mut dyn FnMut(NodeId, NodeId, &Scroller, &mut PointF) -> bool,
    ) -> (Scrolled, PointF, Vec<Option<NodeId>>) {
        let mut scrolled = Scrolled::default();
        let mut moved_targets = Vec::new();
        let mut rest = delta;
        // Hit testing is in the document's space: add the viewport's
        // offset to the point. What is hit there, as painted (clipped,
        // transformed, scrolled), picks the container.
        let at = PointF::new(point.x + self.viewport.x, point.y + self.viewport.y);
        let mut node = paint::hit_test(view, pre, at).scroll.map(|id| id.0);
        while let Some(index) = node {
            let n = pre.trees.scroll(paint::ScrollNodeId(index));
            let scroller = Scroller {
                node: compositing::scroll_node(n),
                origin: n.origin,
            };
            let moved = match n.frame {
                None => {
                    let target = Some(n.element);
                    let m = if let Some(now) = smooth {
                        let mut dest = self
                            .active_smooth_target(target)
                            .unwrap_or_else(|| self.current_offset(target));
                        scroller.scroll_by(&mut dest, &mut rest)
                            && self.start_or_retarget_smooth(target, dest, now)
                    } else {
                        let m = self.scroll_by(target, &scroller, &mut rest);
                        if m {
                            let _ = self.cancel_smooth(target);
                        }
                        m
                    };
                    if m {
                        moved_targets.push(target);
                    }
                    m
                }
                Some(iframe) => child_frame(iframe, n.element, &scroller, &mut rest),
            };
            scrolled.containers |= moved;
            scroller.node.overscroll_behavior.keep(&mut rest);
            node = n.parent.map(|p| p.0);
        }
        if let Some(viewport) = self.viewport_node {
            let m = if let Some(now) = smooth {
                let mut dest = self.active_smooth_target(None).unwrap_or(self.viewport);
                viewport.scroll_by(&mut dest, &mut rest)
                    && self.start_or_retarget_smooth(None, dest, now)
            } else {
                let m = self.scroll_by(None, &viewport, &mut rest);
                if m {
                    let _ = self.cancel_smooth(None);
                }
                m
            };
            if m {
                moved_targets.push(None);
            }
            scrolled.viewport |= m;
            viewport.node.overscroll_behavior.keep(&mut rest);
        }
        (scrolled, rest, moved_targets)
    }

    /// A scrolling key (Blink's `ScrollManager::LogicalScroll`): from the
    /// innermost scroll container around the first of `chain` that has one
    /// (the focused element and its ancestors, out through the frames),
    /// the first that can move that way moves by the key's step for it,
    /// else the viewport: none past one whose `overscroll-behavior` keeps
    /// it. Returns `(scrolled, local_target_if_moved)`.
    pub(crate) fn keyboard(
        &mut self,
        (view, pre): (&BoxFragment, &PrePaint),
        chain: &[NodeId],
        key: ScrollKey,
        shift: bool,
        smooth: Option<Instant>,
        child_frame: &mut dyn FnMut(NodeId, NodeId, &Scroller, &mut PointF) -> bool,
    ) -> (Scrolled, Option<Option<NodeId>>) {
        let mut scrolled = Scrolled::default();
        let mut node = chain.iter().find_map(|id| {
            pre.trees
                .scroll
                .iter()
                .position(|node| node.as_ref().is_some_and(|node| node.element == *id))
        });
        while let Some(index) = node {
            let n = pre.trees.scroll(paint::ScrollNodeId(index));
            let scroller = Scroller {
                node: compositing::scroll_node(n),
                origin: n.origin,
            };
            let mut step = key_scroll_delta(key, shift, &scroller.node, n.viewing_height);
            let (moved, local_target) = match n.frame {
                None => {
                    let target = Some(n.element);
                    let m = if let Some(now) = smooth {
                        let mut dest = self
                            .active_smooth_target(target)
                            .unwrap_or_else(|| self.current_offset(target));
                        scroller.scroll_by(&mut dest, &mut step)
                            && self.start_or_retarget_smooth(target, dest, now)
                    } else {
                        let m = self.scroll_by(target, &scroller, &mut step);
                        if m {
                            let _ = self.cancel_smooth(target);
                        }
                        m
                    };
                    (m, m.then_some(target))
                }
                Some(iframe) => (child_frame(iframe, n.element, &scroller, &mut step), None),
            };
            if moved {
                scrolled.containers = true;
                return (scrolled, local_target);
            }
            if keeps(&scroller, step) {
                scrolled.kept = true;
                return (scrolled, None);
            }
            node = n.parent.map(|p| p.0);
        }
        if let Some(viewport) = self.viewport_node {
            let port = viewport.node.container_bounds;
            let height = viewport_viewing_region(view, port).height;
            let mut step = key_scroll_delta(key, shift, &viewport.node, height);
            let m = if let Some(now) = smooth {
                let mut dest = self.active_smooth_target(None).unwrap_or(self.viewport);
                viewport.scroll_by(&mut dest, &mut step)
                    && self.start_or_retarget_smooth(None, dest, now)
            } else {
                let m = self.scroll_by(None, &viewport, &mut step);
                if m {
                    let _ = self.cancel_smooth(None);
                }
                m
            };
            scrolled.viewport = m;
            scrolled.kept = !m && keeps(&viewport, step);
            return (scrolled, m.then_some(None));
        }
        (scrolled, None)
    }

    /// What the compositor scrolled the viewport and the containers that
    /// are layers by, applied (Blink setting the offsets with
    /// `ScrollType::kCompositor`): each clamped to what its scroller can
    /// scroll now, whatever the user may, as the compositor clamps what it
    /// hands over. A container `view` no longer has is left.
    pub(crate) fn apply_compositor_delta(
        &mut self,
        view: &BoxFragment,
        viewport: PointF,
        containers: &[(ElementId, PointF)],
    ) {
        if let Some(node) = self.viewport_node
            && self.set_viewport(node.clamp(add(self.viewport, viewport)))
            && let Some(comp) = self.composited_animating.get_mut(&None)
        {
            comp.moved = true;
        }
        if containers.is_empty() {
            return;
        }
        let mut nodes = NodeIdHashMap::default();
        container_nodes(view, &mut nodes);
        for (element, node) in nodes {
            let Some((_, delta)) = containers
                .iter()
                .find(|(id, _)| *id == compositing::element_id(element))
            else {
                continue;
            };
            let offset = self.containers.get(&element).copied().unwrap_or_default();
            if self.set_container(element, node.clamp(add(offset, *delta)))
                && let Some(comp) = self.composited_animating.get_mut(&Some(element))
            {
                comp.moved = true;
            }
        }
    }

    /// Scrolls `target` into view (Blink's `ScrollRectToVisible` in one
    /// frame): every scroll container around it, innermost first, then the
    /// viewport, each to show it, with its `scroll-margin`, in what its own
    /// `scroll-padding` leaves of it, as `params` says, as far as each can
    /// scroll; only the first with `nearest_only`. `inner`: a rect in the
    /// target's content box to show instead of its border box (a child
    /// frame's part of an iframe, a caret in the block its text is in), with
    /// the target's `scroll-margin` still. Scripts' and fragments'
    /// scrolling isn't limited to what the user may scroll: `overflow:
    /// hidden` moves too. Where the target then is in the viewport; `None`
    /// if it has no box, or one in contents that are skipped.
    pub(crate) fn scroll_into_view(
        &mut self,
        view: &BoxFragment,
        target: NodeId,
        inner: Option<RectF>,
        params: ScrollIntoViewParams,
    ) -> Option<RectF> {
        self.scroll_into_view_at(view, target, inner, params, Instant::now())
    }

    /// Deterministic counterpart to [`Self::scroll_into_view`] taking `now`
    /// for smooth scroll animation start timestamps.
    pub(crate) fn scroll_into_view_at(
        &mut self,
        view: &BoxFragment,
        target: NodeId,
        inner: Option<RectF>,
        params: ScrollIntoViewParams,
        now: Instant,
    ) -> Option<RectF> {
        let mut scrolls = true;
        let (top, target) = view.children.iter().find_map(|child| {
            let found =
                self.bring_into_view(&child.fragment, target, inner, params, now, &mut scrolls)?;
            Some((child, found.offset(child.offset)))
        })?;
        let rect = target.rect;
        // A box fixed to the viewport is the view's child, placed in the
        // viewport: it, and what is in it, move with the viewport, which
        // scrolling then brings no nearer (Blink's `IsFixedToFrame`, where
        // scrolling into view leaves the frame). One that a box around it
        // contains is under that box here, and scrolls as anything does.
        if top.fragment.fixed_to_viewport {
            return Some(rect);
        }
        let mut final_viewport = self.viewport;
        if scrolls && let Some(viewport) = self.viewport_node {
            // The viewport's direction, `scroll-behavior` and
            // `scroll-padding` are the root element's.
            let phys_params =
                layout::root_element(view).map_or(params, |root| physical(params, &root.style));
            let region = viewport_viewing_region(view, viewport.node.container_bounds);
            let dest = expose(
                self.viewport,
                rect,
                &target.scroll_insets,
                &viewport,
                region,
                phys_params,
            );
            final_viewport = dest;
            if dest != self.viewport {
                if resolve_smooth(params.behavior, root_scroll_behavior(view)) {
                    self.start_or_retarget_smooth(None, dest, now);
                } else {
                    let had_moved = self.cancel_smooth(None);
                    let moved = self.set_viewport(dest);
                    if moved || had_moved {
                        self.note_scrollend(None);
                    }
                }
            } else if params.behavior == ScrollBehaviorOption::Instant {
                // Explicit `behavior: "instant"` interrupts an ongoing smooth
                // scroll even when the target is already in view.
                if self.cancel_smooth(None) {
                    self.note_scrollend(None);
                }
            }
        }
        Some(rect.offset(-final_viewport.x, -final_viewport.y))
    }

    /// Finds `target` in `fragment`, scrolls the containers inside and
    /// including `fragment` for it while `scrolls`, and returns where it
    /// then is (at destination offsets), from `fragment`'s border box.
    fn bring_into_view(
        &mut self,
        fragment: &BoxFragment,
        target: NodeId,
        inner: Option<RectF>,
        params: ScrollIntoViewParams,
        now: Instant,
        scrolls: &mut bool,
    ) -> Option<ScrollTarget> {
        let found = if fragment.node == Some(target) {
            let (b, p) = (&fragment.border, &fragment.padding);
            let scroll_insets = fragment.style.rare.scroll_insets.clone();
            let rect = match inner {
                // An inner rect inside the target (e.g., a text control caret
                // inside its `inner-editor` scroll container): fall through so
                // the target scrolls itself to reveal `rect` before propagating
                // upward.
                Some(rect) => rect.offset(b.left + p.left, b.top + p.top),
                // The target itself: not scrolled for its own sake.
                None => {
                    let SizeF { width, height } = fragment.size;
                    return Some(ScrollTarget {
                        rect: RectF::new(0.0, 0.0, width, height),
                        scroll_insets,
                    });
                }
            };
            ScrollTarget {
                rect,
                scroll_insets,
            }
        } else if fragment.style.skips_contents() {
            // Blink's `ShouldIgnoreNodeDueToDisplayLock`: nothing scrolls to
            // what doesn't show.
            return None;
        } else if let Some(found) = in_lines(fragment, target) {
            found
        } else {
            fragment.children.iter().find_map(|child| {
                self.bring_into_view(&child.fragment, target, inner, params, now, scrolls)
                    .map(|found| found.offset(child.offset))
            })?
        };
        let Some((element, node)) = scroll_container(fragment) else {
            return Some(found);
        };
        let current = self
            .containers
            .get(&element)
            .copied()
            .unwrap_or(PointF::new(0.0, 0.0));
        let offset = if *scrolls {
            // From the padding box, unscrolled.
            let in_content = found
                .rect
                .offset(-fragment.border.left, -fragment.border.top);
            let port = node.node.container_bounds;
            let port = RectF::new(0.0, 0.0, port.width, port.height);
            let dest = expose(
                current,
                in_content,
                &found.scroll_insets,
                &node,
                fragment
                    .style
                    .rare
                    .scroll_insets
                    .optimal_viewing_region(port),
                physical(params, &fragment.style),
            );
            if dest != current {
                if resolve_smooth(params.behavior, fragment.style.rare.scroll_behavior) {
                    self.start_or_retarget_smooth(Some(element), dest, now);
                } else {
                    let had_moved = self.cancel_smooth(Some(element));
                    let moved = self.set_container(element, dest);
                    if moved || had_moved {
                        self.note_scrollend(Some(element));
                    }
                }
            } else if params.behavior == ScrollBehaviorOption::Instant
                && self.cancel_smooth(Some(element))
            {
                self.note_scrollend(Some(element));
            }
            *scrolls = !params.nearest_only;
            dest
        } else {
            current
        };
        Some(found.offset(PointF::new(-offset.x, -offset.y)))
    }
}

/// Whether `scroller`'s `overscroll-behavior` keeps a key's `step`, which is
/// along one axis, from the scrollers around it.
fn keeps(scroller: &Scroller, step: PointF) -> bool {
    let mut rest = step;
    scroller.node.overscroll_behavior.keep(&mut rest);
    rest != step
}

/// What is scrolled into view, on its way out through the scrollers.
struct ScrollTarget {
    rect: RectF,
    /// The target's own: its `scroll-margin` counts in each scroller of its
    /// document.
    scroll_insets: Arc<ScrollInsets>,
}

impl ScrollTarget {
    fn offset(self, by: PointF) -> Self {
        Self {
            rect: self.rect.offset(by.x, by.y),
            ..self
        }
    }
}

fn add(a: PointF, b: PointF) -> PointF {
    PointF::new(a.x + b.x, a.y + b.y)
}

fn sub(a: PointF, b: PointF) -> PointF {
    PointF::new(a.x - b.x, a.y - b.y)
}

/// `params` with its inline start and end as the left and right of a
/// scroller of `style`: the other way round in `rtl` (Blink's
/// `ScrollAlignment` made physical by the scroller's writing direction).
fn physical(
    params: ScrollIntoViewParams,
    style: &computed_style::ComputedStyle,
) -> ScrollIntoViewParams {
    if style.rare_inherited.direction != computed_style::Direction::Rtl {
        return params;
    }
    let inline = match params.inline {
        ScrollAlignment::Start => ScrollAlignment::End,
        ScrollAlignment::End => ScrollAlignment::Start,
        other => other,
    };
    ScrollIntoViewParams { inline, ..params }
}

/// The offset that shows `rect` (in the scroller's content, unscrolled),
/// the `scroll-margin` of the target's `insets` around it, in `region` (the
/// part of the port its `scroll-padding` leaves, from the port's top left)
/// as `params` asks (Blink's `GetScrollOffsetToExpose`), clamped to what
/// `node` can scroll, whatever the user may.
fn expose(
    current: PointF,
    rect: RectF,
    insets: &ScrollInsets,
    node: &Scroller,
    region: RectF,
    params: ScrollIntoViewParams,
) -> PointF {
    let area = insets.outset(rect);
    node.clamp(PointF::new(
        expose_axis(
            current.x,
            (region.x, region.width),
            (rect.x, rect.width),
            (area.x, area.width),
            params.inline,
        ),
        expose_axis(
            current.y,
            (region.y, region.height),
            (rect.y, rect.height),
            (area.y, area.height),
            params.block,
        ),
    ))
}

/// One axis of [`expose`], each span a start and a length: the offset of the
/// scroller, now at `current`, that puts `area` where `align` says in
/// `region`. `rect`, the `area` without its margin, says whether any of it
/// is in view now: its margin alone isn't it.
fn expose_axis(
    current: f32,
    region: (f32, f32),
    rect: (f32, f32),
    area: (f32, f32),
    align: ScrollAlignment,
) -> f32 {
    let (start, size) = area;
    let end = start + size;
    let (inset, port) = region;
    let port_start = current + inset;
    let port_end = port_start + port;
    let to_start = start - inset;
    let to_end = end - (inset + port);
    let to_center = (start + end - port) / 2.0 - inset;
    match align {
        ScrollAlignment::Start => to_start,
        ScrollAlignment::Center => to_center,
        ScrollAlignment::End => to_end,
        ScrollAlignment::Nearest | ScrollAlignment::CenterIfNeeded => {
            // By the edges, not by how much is shown: a difference of
            // `f32`s far down a page is off in its last bits, and a span
            // just in view would count as partly out.
            if (start >= port_start && end <= port_end) || (start <= port_start && end >= port_end)
            {
                // All of it in view, or it fills the view: as it is.
                current
            } else if align == ScrollAlignment::CenterIfNeeded
                && (rect.0 + rect.1 <= port_start || rect.0 >= port_end)
            {
                // None of it in view (touching the edge isn't).
                to_center
            } else if (end > port_end && size < port) || (end < port_end && size > port) {
                // The closest edge is the end: past the end and smaller
                // than the port, or before it and larger.
                to_end
            } else {
                to_start
            }
        }
    }
}

/// `target`'s boxes on `fragment`'s lines, from its border box: the rect
/// around them (Blink's `AbsoluteBoundingBoxRectForScrollIntoView`). An
/// atomic inline is one of its children.
fn in_lines(fragment: &BoxFragment, target: NodeId) -> Option<ScrollTarget> {
    let mut boxes = fragment
        .lines
        .iter()
        .flat_map(|line| line.boxes.iter().filter(|b| b.node == target));
    let first = boxes.next()?;
    Some(ScrollTarget {
        rect: boxes.fold(first.rect, |rect, b| rect.union(&b.rect)),
        scroll_insets: first.style.rare.scroll_insets.clone(),
    })
}

/// The element whose `overflow` it is and its scroller if `fragment` is a
/// scroll container: its padding box over its scrollable overflow, from its
/// origin. The one whose `overflow` went to the viewport isn't: layout made its
/// own `visible`.
pub(crate) fn scroll_container(fragment: &BoxFragment) -> Option<(NodeId, Scroller)> {
    let element = fragment.scroll_element()?;
    let b = &fragment.border;
    let port = SizeF::new(
        fragment.size.width - b.left - b.right,
        fragment.size.height - b.top - b.bottom,
    );
    let overflow = layout::scrollable_overflow(fragment);
    let node = ScrollNode {
        container_bounds: port,
        bounds: overflow.size(),
        user_scrollable_horizontal: fragment.style.overflow_x.user_scrollable(),
        user_scrollable_vertical: fragment.style.overflow_y.user_scrollable(),
        overscroll_behavior: overscroll_behavior(&fragment.style),
    };
    let origin = PointF::new(-overflow.x, -overflow.y);
    Some((element, Scroller { node, origin }))
}

/// `element`'s scroller, if its own box, or the one in it that scrolls for it,
/// is a scroll container in `view`, `tree`'s last layout.
pub(crate) fn scroller_of(tree: &BoxTree, view: &BoxFragment, element: NodeId) -> Option<Scroller> {
    let (_, scroller) = scroll_container(tree.fragment_of(view, element)?.scroller())?;
    Some(scroller)
}

/// Each scroll container's scroller.
fn container_nodes(fragment: &BoxFragment, out: &mut NodeIdHashMap<Scroller>) {
    if let Some((element, node)) = scroll_container(fragment) {
        out.insert(element, node);
    }
    for child in &fragment.children {
        container_nodes(&child.fragment, out);
    }
}

/// Finds `target`'s scroller and CSS `scroll-behavior` in `fragment`.
fn container_scroller_and_behavior(
    fragment: &BoxFragment,
    target: NodeId,
) -> Option<(Scroller, ScrollBehavior)> {
    if fragment.node == Some(target) {
        let (_, scroller) = scroll_container(fragment.scroller())?;
        return Some((scroller, fragment.style.rare.scroll_behavior));
    }
    for child in &fragment.children {
        if let Some(found) = container_scroller_and_behavior(&child.fragment, target) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;

    const VIEWPORT: SizeF = SizeF::new(200.0, 100.0);

    /// Lays out `html` at 200x100 and returns the fragment tree, the ids'
    /// elements, the document's size and the viewport's `overflow`.
    fn lay_out(
        html: &str,
    ) -> (
        Arc<BoxFragment>,
        HashMap<String, NodeId>,
        SizeF,
        (Overflow, Overflow),
    ) {
        let (tree, view, ids) = lay_out_tree(html);
        let size = layout::document_size(&view);
        (view, ids, size, tree.viewport_overflow())
    }

    /// As `lay_out`, with the tree the fragments are the last layout of.
    fn lay_out_tree(html: &str) -> (BoxTree, Arc<BoxFragment>, HashMap<String, NodeId>) {
        let (mut tree, ids, mut text) = crate::testing::box_tree(html);
        let view = tree.layout(VIEWPORT, &mut text);
        (tree, view, ids)
    }

    /// A 1000px-high page with a 100x50 scroll container at the top whose
    /// content is 250px high.
    const PAGE: &str = "<style>html, body { margin: 0 }</style>
        <div id=box style='width: 100px; height: 50px; overflow: auto'><div style='height: 250px'></div></div>
        <div style='height: 950px'></div>";

    /// What `FrameView` keeps after laying out a document of `size` with
    /// the viewport's `overflow`: nothing scrolled yet.
    fn laid_out(view: &BoxFragment, size: SizeF, overflow: (Overflow, Overflow)) -> ScrollState {
        ScrollState {
            viewport_node: Some(Scroller {
                node: viewport_scroll_node(view, VIEWPORT, size, overflow),
                origin: PointF::new(0.0, 0.0),
            }),
            ..Default::default()
        }
    }

    fn wheel(state: &mut ScrollState, view: &BoxFragment, at: (f32, f32), dy: f32) -> Scrolled {
        let pre = paint::pre_paint(view, &state.containers, 1.0);
        state.wheel(
            &pre,
            view,
            PointF::new(at.0, at.1),
            PointF::new(0.0, dy),
            &mut |_, _, _, _| unreachable!("no child frames"),
        )
    }

    /// What moved is noted for its `scroll` event, once each until the
    /// scroll steps take them, in the order it first moved: by script, by
    /// the compositor, by layout's clamping; nothing that didn't move.
    #[test]
    fn what_moved_is_noted_for_its_scroll_event() {
        let (tree, view, ids) = lay_out_tree(PAGE);
        let (size, overflow) = (layout::document_size(&view), tree.viewport_overflow());
        let element = ids["box"];
        let mut state = laid_out(&view, size, overflow);
        assert!(!state.has_scrolled());
        state.scroll_to(&view, Some(element), PointF::new(0.0, 10.0));
        state.scroll_to(&view, None, PointF::new(0.0, 20.0));
        state.scroll_to(&view, Some(element), PointF::new(0.0, 30.0));
        // Where it is already: nothing.
        state.scroll_to(&view, None, PointF::new(0.0, 20.0));
        assert!(state.has_scrolled());
        assert_eq!(state.take_scrolled(), [Some(element), None]);
        assert!(!state.has_scrolled());

        state.apply_compositor_delta(
            &view,
            PointF::new(0.0, 5.0),
            &[(compositing::element_id(element), PointF::new(0.0, 0.0))],
        );
        assert_eq!(state.take_scrolled(), [None]);

        // A layout where the container can scroll less: clamped, moved.
        state.set_container(element, PointF::new(0.0, 900.0));
        state.take_scrolled();
        state.clamp(&tree, &view);
        assert_eq!(state.containers[&element], PointF::new(0.0, 200.0));
        assert_eq!(state.take_scrolled(), [Some(element)]);
        state.clamp(&tree, &view);
        assert!(!state.has_scrolled(), "nothing to clamp");
    }

    /// Script scrolls a container or the viewport to an offset, clamped to
    /// what it can scroll; `overflow: hidden` keeps the user out, not
    /// script. An element that isn't a scroll container, and a viewport
    /// never laid out, don't move.
    #[test]
    fn script_scrolls_to_an_offset_clamped() {
        let (view, ids, size, overflow) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div id=box style='width: 100px; height: 50px; overflow: auto'><div style='height: 250px'></div></div>
             <div id=hidden style='width: 100px; height: 50px; overflow: hidden'><div style='height: 80px'></div></div>
             <div id=plain style='height: 950px'></div>",
        );
        let mut state = laid_out(&view, size, overflow);
        let to = |state: &mut ScrollState, target: Option<&str>, x: f32, y: f32| {
            state.scroll_to(&view, target.map(|t| ids[t]), PointF::new(x, y))
        };
        assert!(to(&mut state, Some("box"), 5.0, 120.0));
        assert_eq!(state.containers[&ids["box"]], PointF::new(0.0, 120.0));
        // Past the end, and before the start: to the end, to 0.
        assert!(to(&mut state, Some("box"), 0.0, 1000.0));
        assert_eq!(state.containers[&ids["box"]], PointF::new(0.0, 200.0));
        assert!(!to(&mut state, Some("box"), -3.0, 1000.0), "no move");
        assert!(to(&mut state, Some("hidden"), 0.0, 99.0));
        assert_eq!(state.containers[&ids["hidden"]], PointF::new(0.0, 30.0));
        assert!(!to(&mut state, Some("plain"), 0.0, 10.0));
        assert!(!state.containers.contains_key(&ids["plain"]));
        // The viewport: the document is 1050px high in 100.
        assert!(to(&mut state, None, 0.0, 2000.0));
        assert_eq!(state.viewport, PointF::new(0.0, 950.0));
        let mut fresh = ScrollState::default();
        assert!(!fresh.scroll_to(&view, None, PointF::new(0.0, 10.0)));
    }

    /// An `rtl` container's offsets are from its scroll origin at the
    /// right: it starts there (no offset), and goes as far as its content
    /// reaches left (negative), whoever scrolls it: script, the wheel, the
    /// compositor, scrolling into view.
    #[test]
    fn an_rtl_container_scrolls_from_its_origin_at_the_right() {
        let (view, ids, size, overflow) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div id=box style='direction: rtl; width: 100px; height: 50px; overflow: auto'><div
               style='width: 300px; height: 10px'><span id=start>x</span></div></div>",
        );
        let box_ = ids["box"];
        let mut state = laid_out(&view, size, overflow);
        let to = |state: &mut ScrollState, x: f32| {
            state.scroll_to(&view, Some(box_), PointF::new(x, 0.0));
            state.containers[&box_].x
        };
        assert_eq!(to(&mut state, -50.0), -50.0);
        assert_eq!(to(&mut state, -1000.0), -200.0);
        assert_eq!(to(&mut state, 30.0), 0.0, "nothing past the origin");
        // The wheel: left is negative.
        let pre = paint::pre_paint(&view, &state.containers, 1.0);
        state.wheel(
            &pre,
            &view,
            PointF::new(10.0, 10.0),
            PointF::new(-150.0, 0.0),
            &mut |_, _, _, _| unreachable!("no child frames"),
        );
        assert_eq!(state.containers[&box_].x, -150.0);
        state.apply_compositor_delta(
            &view,
            PointF::new(0.0, 0.0),
            &[(compositing::element_id(box_), PointF::new(-100.0, 0.0))],
        );
        assert_eq!(state.containers[&box_].x, -200.0);
        // The span at the content's right end, its start: back to the
        // origin.
        state.scroll_into_view(&view, ids["start"], None, IN_CONTAINER);
        assert_eq!(state.containers[&box_].x, 0.0);
    }

    /// An `rtl` document's viewport scrolls from its origin at the right,
    /// as far left as the document reaches; scrolling into view takes its
    /// inline start for the right.
    #[test]
    fn an_rtl_documents_viewport_scrolls_from_the_right() {
        let (view, ids, size, overflow) = lay_out(
            "<html dir=rtl><body style='margin: 0'><div style='width: 1000px; height: 10px'><span
               id=far style='margin-right: 500px'>x</span></div>",
        );
        let mut state = ScrollState {
            viewport_node: Some(Scroller {
                node: viewport_scroll_node(&view, VIEWPORT, size, overflow),
                origin: layout::document_origin(&view),
            }),
            ..Default::default()
        };
        assert!(state.scroll_to(&view, None, PointF::new(-100.0, 0.0)));
        assert_eq!(state.viewport, PointF::new(-100.0, 0.0));
        state.scroll_to(&view, None, PointF::new(-5000.0, 0.0));
        assert_eq!(state.viewport, PointF::new(-800.0, 0.0));
        state.scroll_to(&view, None, PointF::new(50.0, 0.0));
        assert_eq!(state.viewport, PointF::new(0.0, 0.0));
        // The span's right 500px left of the document's right edge: its
        // start (the right) at the viewport's right.
        let params = ScrollIntoViewParams {
            block: ScrollAlignment::Start,
            inline: ScrollAlignment::Start,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        state.scroll_into_view(&view, ids["far"], None, params);
        assert!(
            (state.viewport.x + 500.0).abs() < 0.01,
            "{:?}",
            state.viewport
        );
    }

    #[test]
    fn a_wheel_scrolls_the_container_under_it_then_the_viewport() {
        let (view, ids, size, _) = lay_out(PAGE);
        let box_ = ids["box"];
        let mut state = laid_out(&view, size, Default::default());
        // Over the container: it takes the scroll.
        let s = wheel(&mut state, &view, (10.0, 10.0), 150.0);
        assert_eq!(
            s,
            Scrolled {
                viewport: false,
                containers: true,
                ..Default::default()
            }
        );
        assert_eq!(state.containers[&box_].y, 150.0);
        // Past its end (200): the rest goes to the viewport.
        let s = wheel(&mut state, &view, (10.0, 10.0), 100.0);
        assert_eq!(
            s,
            Scrolled {
                viewport: true,
                containers: true,
                ..Default::default()
            }
        );
        assert_eq!((state.containers[&box_].y, state.viewport.y), (200.0, 50.0));
        // Outside it: only the viewport, up to the document's end (900).
        let s = wheel(&mut state, &view, (150.0, 10.0), 5000.0);
        assert_eq!(
            s,
            Scrolled {
                viewport: true,
                containers: false,
                ..Default::default()
            }
        );
        assert_eq!(state.viewport.y, 900.0);
        // Nothing left to move.
        assert_eq!(
            wheel(&mut state, &view, (150.0, 10.0), 10.0),
            Scrolled::default()
        );
    }

    #[test]
    fn a_wheel_goes_from_an_inner_container_to_the_outer_one() {
        // A 100px-high outer container (300 of content) holding a 50px
        // inner one (150 of content) at its top.
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div id=outer style='width: 100px; height: 100px; overflow: auto'>
               <div id=inner style='height: 50px; overflow: auto'><div style='height: 150px'></div></div>
               <div style='height: 250px'></div>
             </div>",
        );
        let mut state = laid_out(&view, size, Default::default());
        // The inner one can take 100; the outer the other 30.
        wheel(&mut state, &view, (10.0, 10.0), 130.0);
        assert_eq!(
            (
                state.containers[&ids["inner"]].y,
                state.containers[&ids["outer"]].y
            ),
            (100.0, 30.0)
        );
        assert_eq!(state.viewport.y, 0.0);
    }

    #[test]
    fn a_wheel_over_a_clipped_away_container_scrolls_what_shows_there() {
        // The inner container sticks out of the outer one, which clips it:
        // below the outer one, in its margin, what shows is the page.
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div id=outer style='width: 100px; height: 50px; margin-bottom: 100px; overflow: hidden'>
               <div id=inner style='height: 100px; overflow: auto'><div style='height: 300px'></div></div>
             </div>
             <div style='height: 950px'></div>",
        );
        let mut state = laid_out(&view, size, Default::default());
        wheel(&mut state, &view, (10.0, 70.0), 30.0);
        assert_eq!(state.viewport.y, 30.0);
        assert!(!state.containers.contains_key(&ids["inner"]));
        // Inside the outer one, the inner one takes it.
        wheel(&mut state, &view, (10.0, 10.0), 30.0);
        assert_eq!(state.containers[&ids["inner"]].y, 30.0);
    }

    /// Two 50px ports over 250px, one in the other with the style `inner`,
    /// in a page to scroll: where a wheel by `delta` over both leaves the
    /// inner one, the outer one and the viewport, and what is left of it.
    fn nested_wheel(inner: &str, root: &str, delta: (f32, f32)) -> [PointF; 4] {
        let (view, ids, size, overflow) = lay_out(&format!(
            "<style>html, body {{ margin: 0 }} html {{ {root} }}
                    .s {{ width: 50px; height: 50px; overflow: auto }}
                    .big {{ width: 250px; height: 250px }}</style>
             <div id=outer class=s><div id=inner class=s style='{inner}'>
               <div class=big></div></div><div class=big></div></div>
             <div style='width: 1000px; height: 1000px'></div>"
        ));
        let mut state = laid_out(&view, size, overflow);
        let pre = paint::pre_paint(&view, &state.containers, 1.0);
        let (_, rest, _) = state.wheel_with_remaining(
            &pre,
            &view,
            PointF::new(10.0, 10.0),
            PointF::new(delta.0, delta.1),
            None,
            &mut |_, _, _, _| unreachable!("no child frames"),
        );
        let at = |id: &str| state.containers.get(&ids[id]).copied().unwrap_or_default();
        [at("inner"), at("outer"), state.viewport, rest]
    }

    /// What a scroller can't take goes on to the one around it on the axes
    /// its `overscroll-behavior` is `auto` or `chain`, and is dropped on the
    /// others, whether or not it can scroll; not with `overflow: visible` or
    /// `clip`, which scroll nothing. The root element's is the viewport's:
    /// what it leaves for a page around this one.
    #[test]
    fn overscroll_behavior_keeps_what_a_scroller_cant_take() {
        let p = |x: f32, y: f32| PointF::new(x, y);
        // 200 and 250 (its margin) to scroll in the two, then 800 or more.
        let all = (600.0, 700.0);
        let none = p(0.0, 0.0);
        let inner = p(200.0, 200.0);
        for style in [
            "",
            "overscroll-behavior: auto",
            "overscroll-behavior: chain",
        ] {
            let [at, outer, viewport, rest] = nested_wheel(style, "", all);
            assert_eq!((at, outer.x, rest), (inner, 200.0, none), "{style}");
            assert_eq!(viewport.x, 200.0);
            assert_eq!(outer.y + viewport.y, 500.0);
        }
        for style in ["contain", "none"] {
            let style = format!("overscroll-behavior: {style}");
            assert_eq!(nested_wheel(&style, "", all), [inner, none, none, none]);
            // It can't scroll, or the user can't scroll it.
            for other in ["; overflow: hidden", "; width: 250px; height: 250px"] {
                let style = format!("{style}{other}");
                assert_eq!(nested_wheel(&style, "", (40.0, 30.0)), [none; 4], "{style}");
            }
            for other in ["; overflow: visible", "; overflow: clip"] {
                let style = format!("{style}{other}");
                let [_, outer, ..] = nested_wheel(&style, "", (40.0, 30.0));
                assert_eq!(outer, p(40.0, 30.0), "{style}");
            }
        }
        // One axis.
        let [at, outer, viewport, _] = nested_wheel("overscroll-behavior-x: contain", "", all);
        assert_eq!((at, outer.x, viewport.x), (inner, 0.0, 0.0));
        assert_eq!(outer.y + viewport.y, 500.0);
        let [at, outer, viewport, _] = nested_wheel("overscroll-behavior-y: none", "", all);
        assert_eq!((at, outer.y, viewport.y), (inner, 0.0, 0.0));
        assert_eq!(outer.x + viewport.x, 400.0);
        // The viewport's: what goes to the page around it.
        let far = (9000.0, 9000.0);
        let [.., rest] = nested_wheel("", "", far);
        assert!(rest.x > 0.0 && rest.y > 0.0, "{rest:?}");
        let [.., rest] = nested_wheel("", "overscroll-behavior-y: contain", far);
        assert!(rest.x > 0.0 && rest.y == 0.0, "{rest:?}");
        let [.., rest] = nested_wheel("", "} body { overscroll-behavior: contain", far);
        assert!(rest.x > 0.0 && rest.y > 0.0, "not the body's: {rest:?}");
    }

    /// Blink's `GetScrollOffsetToExpose`, on one axis of a 100px port at
    /// 0: `start`, `center` and `end` always move; `nearest` doesn't when
    /// the span is in view or fills it, and else takes the nearer edge,
    /// which for a span larger than the port is the far one; `center if
    /// needed` centers one out of view.
    #[test]
    fn each_alignment_exposes_a_span_as_blink_does() {
        use ScrollAlignment::*;
        let at = |current: f32, start: f32, size: f32, align| {
            expose_axis(current, (0.0, 100.0), (start, size), (start, size), align)
        };
        assert_eq!(at(0.0, 150.0, 20.0, Start), 150.0);
        assert_eq!(at(0.0, 150.0, 20.0, Center), 110.0);
        assert_eq!(at(0.0, 150.0, 20.0, End), 70.0);
        // In view, or over all of it: as it is.
        assert_eq!(at(0.0, 10.0, 20.0, Nearest), 0.0);
        assert_eq!(at(0.0, -10.0, 300.0, Nearest), 0.0);
        // Below, or partly: its end at the end.
        assert_eq!(at(0.0, 150.0, 20.0, Nearest), 70.0);
        assert_eq!(at(0.0, 90.0, 20.0, Nearest), 10.0);
        // Above: its start at the start.
        assert_eq!(at(200.0, 150.0, 20.0, Nearest), 150.0);
        // Larger than the port, past its end: its start; before its
        // start: its end.
        assert_eq!(at(0.0, 50.0, 250.0, Nearest), 50.0);
        assert_eq!(at(200.0, 0.0, 250.0, Nearest), 150.0);
        // `center if needed`: in view, or over all of it, as it is;
        // partly in view, as `nearest`; out of view (touching the edge
        // too), centered, a span larger than the port too.
        assert_eq!(at(0.0, 10.0, 20.0, CenterIfNeeded), 0.0);
        assert_eq!(at(0.0, -10.0, 300.0, CenterIfNeeded), 0.0);
        assert_eq!(at(0.0, 90.0, 20.0, CenterIfNeeded), 10.0);
        assert_eq!(at(200.0, 190.0, 20.0, CenterIfNeeded), 190.0);
        assert_eq!(at(0.0, 50.0, 250.0, CenterIfNeeded), 50.0);
        assert_eq!(at(0.0, 150.0, 20.0, CenterIfNeeded), 110.0);
        assert_eq!(at(0.0, 100.0, 20.0, CenterIfNeeded), 60.0);
        assert_eq!(at(300.0, 150.0, 20.0, CenterIfNeeded), 110.0);
        assert_eq!(at(0.0, 150.0, 250.0, CenterIfNeeded), 225.0);
    }

    /// `scrollIntoView` in one frame: the container, then the viewport,
    /// each as the alignments say (centered here; sideways it is in view,
    /// so `nearest` leaves both); where the target ends up in the viewport.
    /// With `nearest_only`, the container alone. A target with no box
    /// scrolls nothing.
    #[test]
    fn script_scrolls_into_view_as_asked() {
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div style='height: 300px'></div>
             <div id=box style='width: 100px; height: 50px; overflow: auto'>
               <div style='height: 200px'></div><div id=target style='width: 10px; height: 10px'></div>
               <div style='height: 100px'></div>
             </div>
             <div style='height: 950px'></div><div id=none style='display: none'></div>",
        );
        let center = ScrollIntoViewParams {
            block: ScrollAlignment::Center,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        let mut state = laid_out(&view, size, Default::default());
        let rect = state.scroll_into_view(&view, ids["target"], None, center);
        // In the container: 200 + 5 - 25. The container, 300 to 350, then
        // centered in the 100px viewport: 325 - 50.
        assert_eq!(state.containers[&ids["box"]], PointF::new(0.0, 180.0));
        assert_eq!(state.viewport, PointF::new(0.0, 275.0));
        assert_eq!(rect, Some(RectF::new(0.0, 45.0, 10.0, 10.0)));
        assert_eq!(state.take_scrolled(), [Some(ids["box"]), None]);

        let mut state = laid_out(&view, size, Default::default());
        let nearest_only = ScrollIntoViewParams {
            nearest_only: true,
            ..center
        };
        let rect = state.scroll_into_view(&view, ids["target"], None, nearest_only);
        assert_eq!(state.containers[&ids["box"]], PointF::new(0.0, 180.0));
        assert_eq!(state.viewport, PointF::new(0.0, 0.0));
        assert_eq!(rect, Some(RectF::new(0.0, 320.0, 10.0, 10.0)));

        assert_eq!(
            state.scroll_into_view(&view, ids["none"], None, center),
            None
        );
    }

    fn block(block: ScrollAlignment) -> ScrollIntoViewParams {
        ScrollIntoViewParams {
            block,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        }
    }

    /// A 200px port with the style `scroller` over 900px, 300px down in it
    /// a target with the style `target`: where each of `aligns` scrolls it
    /// to from `at`.
    fn shown_at<const N: usize>(
        scroller: &str,
        target: &str,
        at: f32,
        aligns: [ScrollAlignment; N],
    ) -> [f32; N] {
        let (view, ids, size, _) = lay_out(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div id=s style='width: 200px; height: 200px; overflow: auto; {scroller}'>
               <div style='height: 300px'></div><div id=t style='height: 40px; {target}'></div>
               <div style='height: 560px'></div>
             </div>"
        ));
        aligns.map(|align| {
            let mut state = laid_out(&view, size, Default::default());
            state.containers.insert(ids["s"], PointF::new(0.0, at));
            state.scroll_into_view(&view, ids["t"], None, block(align));
            state.containers[&ids["s"]].y
        })
    }

    /// `scroll-padding` is what of the port is left, `scroll-margin` what is
    /// shown around the target: where Chrome 159 scrolls to.
    #[test]
    fn scroll_padding_and_margin_move_where_a_target_is_shown() {
        use ScrollAlignment::*;
        for (scroller, target, expected) in [
            ("", "", [300.0, 140.0, 220.0, 140.0, 220.0]),
            (
                "scroll-padding: 30px",
                "",
                [270.0, 170.0, 220.0, 170.0, 220.0],
            ),
            (
                "scroll-padding: 10%",
                "",
                [280.0, 160.0, 220.0, 160.0, 220.0],
            ),
            (
                "",
                "scroll-margin: 20px",
                [280.0, 160.0, 220.0, 160.0, 220.0],
            ),
            (
                "scroll-padding: 30px",
                "scroll-margin: 20px",
                [250.0, 190.0, 220.0, 190.0, 220.0],
            ),
            (
                "",
                "scroll-margin: -10px",
                [310.0, 130.0, 220.0, 130.0, 220.0],
            ),
            // More than there is: none is left below the top's.
            (
                "scroll-padding: 150px",
                "",
                [150.0, 190.0, 170.0, 150.0, 170.0],
            ),
            // Not both edges alike.
            (
                "scroll-padding-top: 60px",
                "scroll-margin-bottom: 20px",
                [240.0, 160.0, 200.0, 160.0, 200.0],
            ),
        ] {
            let shown = shown_at(
                scroller,
                target,
                0.0,
                [Start, End, Center, Nearest, CenterIfNeeded],
            );
            assert_eq!(shown, expected, "{scroller}; {target}");
        }
    }

    /// Whether the target is in view goes by its margin; whether none of it
    /// is doesn't (Chrome 159's `scrollIntoView` with `nearest`, `focus()`
    /// and `scrollIntoViewIfNeeded`).
    #[test]
    fn a_margin_out_of_view_is_scrolled_to_and_one_in_view_alone_is_not_the_target() {
        use ScrollAlignment::*;
        for (at, expected) in [
            (100.0, [160.0, 220.0]),
            (130.0, [160.0, 160.0]),
            (165.0, [165.0, 165.0]),
            (275.0, [275.0, 275.0]),
            (285.0, [280.0, 280.0]),
            (310.0, [280.0, 280.0]),
            (345.0, [280.0, 220.0]),
        ] {
            let shown = shown_at("", "scroll-margin: 20px", at, [Nearest, CenterIfNeeded]);
            assert_eq!(shown, expected, "at {at}");
        }
        // Larger than the port with its margin only.
        for (at, expected) in [
            (0.0, [280.0, 290.0]),
            (275.0, [280.0, 280.0]),
            (290.0, [290.0, 290.0]),
            (320.0, [300.0, 300.0]),
            (500.0, [300.0, 290.0]),
        ] {
            let style = "scroll-margin: 20px; height: 180px";
            let shown = shown_at("", style, at, [Nearest, CenterIfNeeded]);
            assert_eq!(shown, expected, "larger, at {at}");
        }
        // Under the padding isn't in view.
        for (at, expected) in [
            (130.0, 220.0),
            (175.0, 190.0),
            (190.0, 190.0),
            (265.0, 250.0),
            (310.0, 220.0),
        ] {
            let (padding, margin) = ("scroll-padding: 30px", "scroll-margin: 20px");
            let shown = shown_at(padding, margin, at, [CenterIfNeeded]);
            assert_eq!(shown, [expected], "with padding, at {at}");
        }
    }

    /// The target's margin counts in each scroller around it, one around it
    /// its own padding but not its own margin; the viewport has the root
    /// element's padding, not `<body>`'s; an element on lines has its own
    /// margin, not its block's; a rect in an element, the element's.
    #[test]
    fn each_scroller_shows_the_targets_margin_in_its_own_padding() {
        let page = |root: &str, body: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} html {{ {root} }} body {{ {body} }}</style>
                 <div style='height: 500px'></div>
                 <div id=s style='width: 100px; height: 50px; overflow: auto; scroll-margin: 7px;
                                  scroll-padding-top: 5px'>
                   <div style='height: 300px'></div>
                   <div id=t style='height: 10px; scroll-margin: 3px'></div>
                   <div style='height: 300px'></div>
                 </div>
                 <div style='height: 100px'></div>
                 <div style='scroll-margin: 40px; height: 20px'><span id=i
                      style='scroll-margin-top: 10px'>x</span><b id=b>x</b></div>
                 <div style='height: 2000px'></div>"
            )
        };
        let start = block(ScrollAlignment::Start);
        for (html, port_top) in [
            (page("", "scroll-padding-top: 20%"), 0.0),
            (page("scroll-padding-top: 20%", ""), 20.0),
        ] {
            let (view, ids, size, overflow) = lay_out(&html);
            let mut state = laid_out(&view, size, overflow);
            state.scroll_into_view(&view, ids["t"], None, start);
            assert_eq!(state.containers[&ids["s"]].y, 300.0 - 3.0 - 5.0);
            assert_eq!(state.viewport.y, 500.0 + 8.0 - 3.0 - port_top);
            state.scroll_into_view(&view, ids["b"], None, start);
            let without = state.viewport.y;
            state.scroll_into_view(&view, ids["i"], None, start);
            assert_eq!(state.viewport.y, without - 10.0);
            let inner = RectF::new(0.0, 4.0, 1.0, 1.0);
            state.scroll_into_view(&view, ids["t"], Some(inner), start);
            assert_eq!(state.containers[&ids["s"]].y, 304.0 - 3.0 - 5.0);
        }
    }

    /// Nothing scrolls to what is in contents that are skipped, a block or
    /// on a line, nor the scroll container that skips them; to the box that
    /// skips them, the viewport does.
    #[test]
    fn skipped_contents_do_not_scroll_into_view() {
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style><div style='height: 1000px'></div>
             <div id=s style='content-visibility: hidden; overflow: auto; height: 50px'>
               <div style='height: 200px'></div><div id=block>X<span id=inline>X</span></div>
             </div><div style='height: 3000px'></div>",
        );
        let start = ScrollIntoViewParams {
            block: ScrollAlignment::Start,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        let mut state = laid_out(&view, size, Default::default());
        for id in ["block", "inline"] {
            assert_eq!(state.scroll_into_view(&view, ids[id], None, start), None);
        }
        assert_eq!(state.viewport, PointF::new(0.0, 0.0));
        assert_eq!(state.containers.get(&ids["s"]), None);
        assert!(
            state
                .scroll_into_view(&view, ids["s"], None, start)
                .is_some()
        );
        assert_eq!(state.viewport, PointF::new(0.0, 1000.0));
    }

    /// Inside a fixed box, the viewport doesn't scroll (the box moves with
    /// it); a scroll container that is the fixed box still does.
    #[test]
    fn nothing_past_a_fixed_box_scrolls_into_view() {
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div style='height: 3000px'></div>
             <div style='position: fixed; top: 0; width: 50px; height: 50px'>
               <div id=in-fixed style='margin-top: 2000px; height: 10px'></div>
             </div>
             <div id=scroller style='position: fixed; top: 0; width: 50px; height: 50px;
                                     overflow: auto'>
               <div style='height: 200px'></div><div id=in-scroller style='height: 10px'></div>
             </div>",
        );
        let start = ScrollIntoViewParams {
            block: ScrollAlignment::Start,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        let mut state = laid_out(&view, size, Default::default());
        state.scroll_into_view(&view, ids["in-fixed"], None, start);
        assert_eq!(state.viewport, PointF::new(0.0, 0.0));
        state.scroll_into_view(&view, ids["in-scroller"], None, start);
        // At its end: 210 of content in 50.
        assert_eq!(state.containers[&ids["scroller"]], PointF::new(0.0, 160.0));
        assert_eq!(state.viewport, PointF::new(0.0, 0.0));
    }

    /// Into view from a page scrolled to 500, whatever is fixed to the
    /// viewport is where it was: the target itself, or around it.
    #[test]
    fn a_target_fixed_to_the_viewport_does_not_scroll_it() {
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 } .fixed { position: fixed; top: 10px; height: 50px }</style>
             <div style='height: 3000px'></div>
             <div class=fixed id=fixed><div id=in-fixed style='height: 5px'></div></div>
             <div class=fixed id=below style='top: 900px'></div>
             <div class=fixed id=scroller style='overflow: auto'>
               <div style='height: 200px'></div><div id=in-scroller style='height: 10px'></div>
             </div>
             <table class=fixed id=table><tr><td>cell</td></tr></table>
             <p><span><div class=fixed id=in-inline></div></span></p>
             <div class=fixed><div class=fixed id=nested style='top: 40px'></div></div>",
        );
        let start = ScrollIntoViewParams {
            block: ScrollAlignment::Start,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        for (id, top) in [
            ("fixed", 10.0),
            ("in-fixed", 10.0),
            ("below", 900.0),
            ("scroller", 10.0),
            // The scroller's 10, and 40 into it once it has scrolled.
            ("in-scroller", 50.0),
            ("table", 10.0),
            ("in-inline", 10.0),
            ("nested", 40.0),
        ] {
            for nearest_only in [false, true] {
                let mut state = laid_out(&view, size, Default::default());
                state.viewport = PointF::new(0.0, 500.0);
                let params = ScrollIntoViewParams {
                    nearest_only,
                    ..start
                };
                let rect = state
                    .scroll_into_view(&view, ids[id], None, params)
                    .unwrap();
                assert_eq!(state.viewport, PointF::new(0.0, 500.0), "{id}");
                assert_eq!(rect.y, top, "{id}");
            }
        }
    }

    /// A box around it that is the containing block of fixed boxes has it
    /// scroll with the document: what is past it scrolls as for any other.
    #[test]
    fn a_fixed_box_not_fixed_to_the_viewport_scrolls_into_view() {
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 } .fixed { position: fixed; top: 0; height: 50px }</style>
             <div style='height: 1500px'></div>
             <div style='transform: translate(0); height: 300px'>
               <div class=fixed id=transformed><div id=in-transformed style='height: 5px'></div></div>
             </div>
             <div style='contain: layout; height: 300px'>
               <div class=fixed><div id=in-contained style='height: 5px'></div></div>
             </div>
             <div id=around style='overflow: auto; height: 100px'>
               <div style='transform: translate(0); height: 800px'>
                 <div class=fixed style='top: 400px'><div id=in-both style='height: 5px'></div></div>
               </div>
             </div>
             <div style='height: 2000px'></div>",
        );
        let start = ScrollIntoViewParams {
            block: ScrollAlignment::Start,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        for (id, viewport) in [
            ("transformed", 1500.0),
            ("in-transformed", 1500.0),
            ("in-contained", 1800.0),
            ("in-both", 2100.0),
        ] {
            let mut state = laid_out(&view, size, Default::default());
            state.viewport = PointF::new(0.0, 500.0);
            let rect = state.scroll_into_view(&view, ids[id], None, start).unwrap();
            assert_eq!(state.viewport, PointF::new(0.0, viewport), "{id}");
            assert_eq!(rect.y, 0.0, "{id}");
            if id == "in-both" {
                assert_eq!(state.containers[&ids["around"]], PointF::new(0.0, 400.0));
                // Its scroll container alone: where that leaves it in the
                // viewport, which didn't move.
                let mut state = laid_out(&view, size, Default::default());
                state.viewport = PointF::new(0.0, 500.0);
                let only = ScrollIntoViewParams {
                    nearest_only: true,
                    ..start
                };
                let rect = state.scroll_into_view(&view, ids[id], None, only).unwrap();
                assert_eq!(state.viewport, PointF::new(0.0, 500.0));
                assert_eq!(rect.y, 2100.0 - 500.0);
            }
        }
    }

    #[test]
    fn overflow_hidden_passes_the_wheel_on_but_a_fragment_scrolls_it() {
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div id=box style='width: 100px; height: 50px; overflow: hidden'>
               <div style='height: 200px'></div><div id=target style='height: 10px'></div><div style='height: 100px'></div>
             </div>
             <div style='height: 950px'></div>",
        );
        let mut state = laid_out(&view, size, Default::default());
        let s = wheel(&mut state, &view, (10.0, 10.0), 30.0);
        assert_eq!(
            s,
            Scrolled {
                viewport: true,
                containers: false,
                ..Default::default()
            }
        );
        assert_eq!(state.viewport.y, 30.0);
        // The target's top at the container's top, and the container's at
        // the viewport's.
        assert!(
            state
                .scroll_into_view(&view, ids["target"], None, FRAGMENT_ANCHOR)
                .is_some()
        );
        assert_eq!(
            (state.containers[&ids["box"]].y, state.viewport.y),
            (200.0, 0.0)
        );
    }

    #[test]
    fn a_container_scrolls_only_the_axes_the_user_may() {
        // Only vertically: a sideways wheel goes on to the viewport, on a
        // page wide enough to take it.
        let (view, ids, size, _) = lay_out(
            "<style>html, body { margin: 0 }</style>
             <div id=box style='width: 100px; height: 50px; overflow-x: hidden; overflow-y: auto'>
               <div style='width: 300px; height: 250px'></div>
             </div>
             <div style='width: 400px; height: 950px'></div>",
        );
        let box_ = ids["box"];
        let mut state = laid_out(&view, size, Default::default());
        wheel(&mut state, &view, (10.0, 10.0), 30.0);
        assert_eq!(state.containers[&box_], PointF::new(0.0, 30.0));
        let pre = paint::pre_paint(&view, &state.containers, 1.0);
        state.wheel(
            &pre,
            &view,
            PointF::new(10.0, 10.0),
            PointF::new(30.0, 0.0),
            &mut |_, _, _, _| unreachable!("no child frames"),
        );
        assert_eq!(state.containers[&box_], PointF::new(0.0, 30.0));
        assert_eq!(state.viewport, PointF::new(30.0, 0.0));
    }

    /// A fieldset with a legend scrolls the box below the legend, however it is
    /// scrolled, by its own offset and `scroll-behavior`.
    #[test]
    fn a_fieldset_scrolls_what_is_below_its_legend() {
        // The port is 30px, from the 20px legend's end down.
        let (tree, view, ids) = lay_out_tree(
            "<style>html, body { margin: 0 }
               fieldset { margin: 0; border: 4px solid; padding: 0; width: 100px; height: 46px;
                          overflow: auto; scroll-behavior: smooth }
               legend { padding: 0; width: 40px; height: 20px }</style>
             <fieldset id=box><legend id=legend></legend><div style='height: 200px'></div>
               <div id=target style='height: 10px'></div></fieldset>
             <div style='height: 950px'></div>",
        );
        let size = layout::document_size(&view);
        let box_ = ids["box"];
        let mut state = laid_out(&view, size, Default::default());
        wheel(&mut state, &view, (20.0, 30.0), 5000.0);
        assert_eq!(state.containers[&box_].y, 180.0);
        state.containers.insert(box_, PointF::new(0.0, 5000.0));
        state.clamp(&tree, &view);
        assert_eq!(state.containers[&box_].y, 180.0);
        assert!(state.scroll_to(&view, Some(box_), PointF::new(0.0, 50.0)));
        assert_eq!(state.containers[&box_].y, 50.0);
        let delta = [(compositing::element_id(box_), PointF::new(0.0, 7.0))];
        state.apply_compositor_delta(&view, PointF::new(0.0, 0.0), &delta);
        assert_eq!(state.containers[&box_].y, 57.0);
        // Over the legend a wheel is the page's.
        let mut state = laid_out(&view, size, Default::default());
        wheel(&mut state, &view, (20.0, 10.0), 40.0);
        assert!(!state.containers.contains_key(&box_));
        assert_eq!(state.viewport.y, 40.0);

        let mut state = laid_out(&view, size, Default::default());
        let nearest = ScrollIntoViewParams {
            block: ScrollAlignment::Nearest,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        let rect = state.scroll_into_view(&view, ids["target"], None, nearest);
        assert_eq!(state.containers[&box_].y, 180.0);
        assert_eq!(rect, Some(RectF::new(4.0, 40.0, 100.0, 10.0)));
        let mut state = laid_out(&view, size, Default::default());
        assert!(
            state
                .scroll_into_view(&view, ids["legend"], None, nearest)
                .is_some()
        );
        assert!(!state.containers.contains_key(&box_));
        // As its `scroll-behavior` says.
        let auto = ScrollIntoViewParams {
            behavior: ScrollBehaviorOption::Auto,
            ..nearest
        };
        state.scroll_into_view(&view, ids["target"], None, auto);
        let to = state.active_smooth_target(Some(box_));
        assert_eq!(to, Some(PointF::new(0.0, 180.0)));
    }

    #[test]
    fn a_bordered_container_scrolls_its_padding_box() {
        // A 50px-high padding box inside 10px borders, over 250px of
        // content: 200 to scroll, both for the wheel (paint's scroll node)
        // and for clamping after layout (the fragment's).
        let (tree, view, ids) = lay_out_tree(
            "<style>html, body { margin: 0 }</style>
             <div id=box style='width: 100px; height: 50px; border: 10px solid; overflow: auto'>
               <div style='height: 250px'></div>
             </div>
             <div style='height: 950px'></div>",
        );
        let size = layout::document_size(&view);
        let box_ = ids["box"];
        let mut state = laid_out(&view, size, Default::default());
        wheel(&mut state, &view, (20.0, 20.0), 5000.0);
        assert_eq!(state.containers[&box_].y, 200.0);
        state.containers.insert(box_, PointF::new(0.0, 5000.0));
        state.clamp(&tree, &view);
        assert_eq!(state.containers[&box_].y, 200.0);
    }

    #[test]
    fn the_compositors_scrolling_moves_each_scroller_clamped_to_its_own_range() {
        let (view, ids, size, _) = lay_out(PAGE);
        let box_ = ids["box"];
        let element = compositing::element_id(box_);
        let mut state = laid_out(&view, size, Default::default());
        state.containers.insert(box_, PointF::new(0.0, 30.0));
        let down = |y| PointF::new(0.0, y);
        state.apply_compositor_delta(&view, down(100.0), &[]);
        assert_eq!(state.viewport.y, 100.0);
        assert_eq!(state.containers[&box_].y, 30.0, "only the viewport");
        state.apply_compositor_delta(&view, down(5000.0), &[(element, down(50.0))]);
        assert_eq!(state.viewport.y, 900.0, "the document's end");
        assert_eq!(state.containers[&box_].y, 80.0);
        state.apply_compositor_delta(&view, down(0.0), &[(element, down(5000.0))]);
        assert_eq!(state.containers[&box_].y, 200.0, "the container's end");
        state.apply_compositor_delta(&view, down(-5000.0), &[(element, down(-5000.0))]);
        assert_eq!((state.viewport.y, state.containers[&box_].y), (0.0, 0.0));
        // A container no longer there is left.
        state.apply_compositor_delta(&view, down(0.0), &[(ElementId(u64::MAX), down(10.0))]);
        assert_eq!(state.containers.len(), 1);
        // Before the first layout there is nothing to scroll.
        let mut state = ScrollState::default();
        state.apply_compositor_delta(&view, down(100.0), &[]);
        assert_eq!(state.viewport.y, 0.0);
    }

    /// A container the compositor scrolled that main hasn't scrolled yet
    /// starts from 0, 0.
    #[test]
    fn the_compositors_scrolling_starts_a_container_main_never_scrolled() {
        let (view, ids, size, _) = lay_out(PAGE);
        let mut state = laid_out(&view, size, Default::default());
        let element = compositing::element_id(ids["box"]);
        state.apply_compositor_delta(
            &view,
            PointF::new(0.0, 0.0),
            &[(element, PointF::new(0.0, 40.0))],
        );
        assert_eq!(state.containers[&ids["box"]], PointF::new(0.0, 40.0));
    }

    /// `clip` on the viewport is `hidden` (css-overflow 3): it stops the
    /// user scrolling it too.
    #[test]
    fn body_overflow_clip_is_hidden_on_the_viewport() {
        let (view, _, size, overflow) = lay_out(
            "<style>html, body { margin: 0 } body { overflow: clip }</style>
             <div style='height: 1000px'></div>",
        );
        assert_eq!(overflow, (Overflow::Hidden, Overflow::Hidden));
        let state = laid_out(&view, size, overflow);
        let viewport = state.viewport_node.expect("laid out").node;
        assert!(!viewport.user_scrollable_vertical && !viewport.user_scrollable_horizontal);
    }

    #[test]
    fn body_overflow_hidden_stops_the_user_scrolling_the_viewport() {
        let (view, ids, size, overflow) = lay_out(
            "<style>html, body { margin: 0 } body { overflow: hidden }</style>
             <div style='height: 1000px'></div><div id=end style='height: 10px'></div>",
        );
        assert_eq!(overflow, (Overflow::Hidden, Overflow::Hidden));
        let mut state = laid_out(&view, size, overflow);
        let viewport = state.viewport_node.expect("laid out").node;
        assert!(!viewport.user_scrollable_vertical && !viewport.user_scrollable_horizontal);
        assert_eq!(
            wheel(&mut state, &view, (10.0, 10.0), 50.0),
            Scrolled::default()
        );
        // `<body>`, whose `overflow` went to the viewport, is no scroll
        // container and doesn't clip: the document is as tall as its
        // content, and a `#fragment` still scrolls the viewport there.
        assert!(
            paint::pre_paint(&view, &state.containers, 1.0)
                .trees
                .scroll
                .is_empty()
        );
        assert_eq!(size.height, 1010.0);
        assert!(
            state
                .scroll_into_view(&view, ids["end"], None, FRAGMENT_ANCHOR)
                .is_some()
        );
        assert_eq!(state.viewport.y, 910.0);
        // The root's `overflow` wins when it isn't visible, and `<body>`
        // keeps its own: a scroll container.
        let (view, _, _, overflow) =
            lay_out("<style>html { overflow: auto } body { overflow: hidden }</style><div></div>");
        assert_eq!(overflow, (Overflow::Auto, Overflow::Auto));
        assert_eq!(
            paint::pre_paint(&view, &Default::default(), 1.0)
                .trees
                .scroll
                .len(),
            1
        );
    }

    #[test]
    fn offsets_are_clamped_when_what_can_scroll_shrinks() {
        let (tree, view, ids) = lay_out_tree(PAGE);
        let size = layout::document_size(&view);
        let mut state = ScrollState {
            viewport: PointF::new(0.0, 5000.0),
            containers: [(ids["box"], PointF::new(0.0, 5000.0))]
                .into_iter()
                .collect(),
            ..laid_out(&view, size, Default::default())
        };
        state.clamp(&tree, &view);
        assert_eq!(
            (state.viewport.y, state.containers[&ids["box"]].y),
            (900.0, 200.0)
        );
    }

    /// After a layout each container with an offset is clamped to what its
    /// own box can scroll now, wherever it is in the tree: deep in others,
    /// one scroll container in another, out of flow. One no longer a
    /// scroll container, or with no box, loses its offset without a
    /// `scroll` event; one not scrolled isn't given an offset.
    #[test]
    fn each_scrolled_container_is_clamped_to_its_own_range_after_a_layout() {
        let (tree, view, ids) = lay_out_tree(
            "<style>html, body { margin: 0 } .s { width: 100px; height: 50px; overflow: auto }</style>
             <div><div><div id=deep class=s><div style='height: 150px'></div></div></div></div>
             <div id=outer class=s>
               <div id=inner class=s><div style='height: 250px'></div></div>
               <div style='height: 300px'></div>
             </div>
             <div style='position: relative'>
               <div id=out class=s style='position: absolute'><div style='height: 90px'></div></div>
             </div>
             <div id=rest class=s><div style='height: 500px'></div></div>
             <div id=visible style='width: 100px; height: 50px'><div style='height: 500px'></div></div>
             <div id=none class=s style='display: none'></div>
             <span id=inline>text</span>",
        );
        let far = PointF::new(0.0, 5000.0);
        let scrolled = ["deep", "outer", "inner", "out", "visible", "none", "inline"];
        let mut state = ScrollState {
            containers: scrolled.iter().map(|id| (ids[*id], far)).collect(),
            ..laid_out(&view, layout::document_size(&view), Default::default())
        };
        state.clamp(&tree, &view);
        let mut offsets: Vec<(&str, f32)> = ids
            .iter()
            .filter_map(|(id, node)| Some((id.as_str(), state.containers.get(node)?.y)))
            .collect();
        offsets.sort_by(|a, b| a.0.cmp(b.0));
        assert_eq!(
            offsets,
            [
                ("deep", 100.0),
                ("inner", 200.0),
                ("out", 40.0),
                ("outer", 300.0)
            ]
        );
        let mut moved = state.take_scrolled();
        moved.sort();
        let mut clamped: Vec<Option<NodeId>> = ["deep", "outer", "inner", "out"]
            .iter()
            .map(|id| Some(ids[*id]))
            .collect();
        clamped.sort();
        assert_eq!(moved, clamped, "only those still there moved");

        // Within its range already: left where it is.
        state.containers.insert(ids["rest"], PointF::new(0.0, 30.0));
        state.clamp(&tree, &view);
        assert_eq!(state.containers[&ids["rest"]], PointF::new(0.0, 30.0));
        assert!(!state.has_scrolled());
    }
}
