//! Compositor-native overlay scrollbar geometry, fade state machine, and
//! drag/track-click controller (`cc::ScrollbarAnimationController`,
//! `cc::SolidColorScrollbarLayerImpl`, `cc::ScrollbarController`).
//!
//! Draws high-contrast dual-layer rounded capsules (`Material::SolidColor` +
//! `rounded_clip` + `opacity`) without tile rasterization or layout width
//! reservation, and intercepts hover, track page clicks, and thumb drags on
//! the compositor thread.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gfx::{Color, PointF, RRectF, RectF};

use crate::{ElementId, ScrollNode};

/// Idle thumb thickness (CSS px).
pub const SCROLLBAR_IDLE_THICKNESS: f32 = 6.0;

/// Expanded thumb and track thickness when hovered or actively dragged (CSS px).
pub const SCROLLBAR_EXPANDED_THICKNESS: f32 = 10.0;

/// Inset from the container's padding-box edges (CSS px).
pub const SCROLLBAR_MARGIN: f32 = 2.0;

/// Hit-test strip thickness along the container edge (CSS px) that activates
/// hover expansion and captures clicks/drags.
pub const SCROLLBAR_HOT_ZONE_THICKNESS: f32 = 14.0;

/// Minimum thumb length (CSS px) so very long documents stay grabbable.
pub const SCROLLBAR_MIN_THUMB_LENGTH: f32 = 32.0;

/// Light outer halo expansion around the thumb core (CSS px) for contrast on
/// dark pages.
pub const SCROLLBAR_HALO_INSET: f32 = 1.0;

/// Idle wait after scroll stops / pointer leaves hot zone before fading out
/// (`cc::ScrollbarAnimationController` fadeout delay).
pub const SCROLLBAR_FADE_DELAY: Duration = Duration::from_millis(1000);

/// Duration of linear fade-out from `opacity = 1.0` to `0.0`.
pub const SCROLLBAR_FADE_DURATION: Duration = Duration::from_millis(200);

/// Fraction of visible scrollport scrolled when clicking the track outside the
/// thumb (matches `PageDown`/`PageUp` step ratio).
pub const SCROLLBAR_PAGE_RATIO: f32 = 0.875;

/// Faint translucent track background shown while hovered or dragging
/// (`rgba(128, 128, 128, 0.14)`).
pub const SCROLLBAR_TRACK_COLOR: Color = Color::rgba(128, 128, 128, 36);

/// Outer halo behind the thumb core (`rgba(255, 255, 255, 0.35)`).
pub const SCROLLBAR_THUMB_HALO_COLOR: Color = Color::rgba(255, 255, 255, 89);

/// Thumb core color when visible at rest (`rgba(60, 60, 60, 0.55)`).
pub const SCROLLBAR_THUMB_CORE_IDLE_COLOR: Color = Color::rgba(60, 60, 60, 140);

/// Thumb core color when hovered or dragged (`rgba(40, 40, 40, 0.78)`).
pub const SCROLLBAR_THUMB_CORE_ACTIVE_COLOR: Color = Color::rgba(40, 40, 40, 199);

/// Minimum scrollable overflow (CSS px) required before showing an axis bar.
const MIN_OVERFLOW_PX: f32 = 0.5;

/// Axis of an overlay scrollbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

/// Which region of an overlay scrollbar was hit by a pointer coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollbarPart {
    Thumb,
    TrackBeforeThumb,
    TrackAfterThumb,
}

/// Computed CSS-pixel geometry of one scrollbar axis inside its container's
/// transform space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AxisGeometry {
    pub(crate) axis: ScrollbarAxis,
    /// Edge hit-test hot zone for hover and clicks.
    pub(crate) hot_zone: RectF,
    /// Visual track capsule rect (drawn when expanded).
    pub(crate) track_rect: RectF,
    /// Visual thumb core capsule rect.
    pub(crate) thumb_rect: RectF,
    /// Outer contrast halo capsule rect behind the thumb core.
    pub(crate) halo_rect: RectF,
    /// Corner radius for `track_rect` and `thumb_rect` (`thickness / 2`).
    pub(crate) radius: f32,
    /// Corner radius for `halo_rect` (`radius + SCROLLBAR_HALO_INSET`).
    pub(crate) halo_radius: f32,
    /// Available travel distance of the thumb along the track (`track_len - thumb_len`).
    pub(crate) movable_length: f32,
    /// Maximum scroll offset along this axis (`bounds - container_bounds`).
    pub(crate) max_scroll: f32,
    /// Visible scrollport span along this axis (for track-click page jumps).
    pub(crate) visible_length: f32,
}

impl AxisGeometry {
    /// Rounded rect of the visual track capsule.
    pub(crate) fn track_rrect(&self) -> RRectF {
        RRectF::uniform(self.track_rect, self.radius)
    }

    /// Rounded rect of the thumb core capsule.
    pub(crate) fn thumb_rrect(&self) -> RRectF {
        RRectF::uniform(self.thumb_rect, self.radius)
    }

    /// Rounded rect of the outer contrast halo capsule.
    pub(crate) fn halo_rrect(&self) -> RRectF {
        RRectF::uniform(self.halo_rect, self.halo_radius)
    }

    /// Classifies `local_point` (already confirmed inside `self.hot_zone`) into
    /// thumb vs track before/after thumb.
    pub(crate) fn hit_part(&self, local_point: PointF) -> ScrollbarPart {
        let (pos, start, end) = match self.axis {
            ScrollbarAxis::Vertical => (local_point.y, self.thumb_rect.y, self.thumb_rect.bottom()),
            ScrollbarAxis::Horizontal => {
                (local_point.x, self.thumb_rect.x, self.thumb_rect.right())
            }
        };
        if pos < start {
            ScrollbarPart::TrackBeforeThumb
        } else if pos > end {
            ScrollbarPart::TrackAfterThumb
        } else {
            ScrollbarPart::Thumb
        }
    }

    /// Pointer coordinate along this scrollbar's primary axis.
    pub(crate) fn pointer_axis_pos(&self, local_point: PointF) -> f32 {
        match self.axis {
            ScrollbarAxis::Vertical => local_point.y,
            ScrollbarAxis::Horizontal => local_point.x,
        }
    }
}

/// Both optional axes of a scroller's overlay scrollbars.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ScrollerGeometry {
    pub(crate) vertical: Option<AxisGeometry>,
    pub(crate) horizontal: Option<AxisGeometry>,
}

impl ScrollerGeometry {
    /// Computes vertical and/or horizontal overlay scrollbar geometry inside
    /// `container` (padding box in CSS px). Leaves a corner gap when both axes
    /// are scrollable so the two bars never overlap.
    pub(crate) fn compute(
        container: RectF,
        scroller: ScrollNode,
        scroll_offset: PointF,
        is_rtl: bool,
        expanded_axis: Option<ScrollbarAxis>,
    ) -> Self {
        if container.width <= 2.0 * SCROLLBAR_MARGIN
            || container.height <= 2.0 * SCROLLBAR_MARGIN
            || !container.width.is_finite()
            || !container.height.is_finite()
        {
            return Self::default();
        }
        let max = scroller.max_scroll_offset();
        let has_v = scroller.user_scrollable_vertical && max.height > MIN_OVERFLOW_PX;
        let has_h = scroller.user_scrollable_horizontal && max.width > MIN_OVERFLOW_PX;
        if !has_v && !has_h {
            return Self::default();
        }
        let corner_gap = if has_v && has_h {
            SCROLLBAR_HOT_ZONE_THICKNESS
        } else {
            0.0
        };

        let vertical = if has_v {
            let expanded = expanded_axis == Some(ScrollbarAxis::Vertical);
            let thickness = if expanded {
                SCROLLBAR_EXPANDED_THICKNESS
            } else {
                SCROLLBAR_IDLE_THICKNESS
            }
            .min((container.width - 2.0 * SCROLLBAR_MARGIN).max(1.0));
            let track_top = container.y + SCROLLBAR_MARGIN;
            let track_bottom = container.bottom() - SCROLLBAR_MARGIN - corner_gap;
            let track_len = track_bottom - track_top;
            if track_len > 1.0 && scroller.bounds.height > 0.0 {
                let min_thumb = SCROLLBAR_MIN_THUMB_LENGTH.min(track_len);
                let thumb_len = (track_len
                    * (scroller.container_bounds.height / scroller.bounds.height))
                    .clamp(min_thumb, track_len);
                let movable = (track_len - thumb_len).max(0.0);
                let ratio = (scroll_offset.y / max.height).clamp(0.0, 1.0);
                let thumb_y = track_top + movable * ratio;
                let x = if is_rtl {
                    container.x + SCROLLBAR_MARGIN
                } else {
                    container.right() - SCROLLBAR_MARGIN - thickness
                };
                let hot_w = SCROLLBAR_HOT_ZONE_THICKNESS.min(container.width);
                let hot_x = if is_rtl {
                    container.x
                } else {
                    container.right() - hot_w
                };
                let track_rect = RectF::new(x, track_top, thickness, track_len);
                let thumb_rect = RectF::new(x, thumb_y, thickness, thumb_len);
                let halo_rect = RectF::new(
                    thumb_rect.x - SCROLLBAR_HALO_INSET,
                    thumb_rect.y - SCROLLBAR_HALO_INSET,
                    thumb_rect.width + 2.0 * SCROLLBAR_HALO_INSET,
                    thumb_rect.height + 2.0 * SCROLLBAR_HALO_INSET,
                );
                let radius = thickness * 0.5;
                Some(AxisGeometry {
                    axis: ScrollbarAxis::Vertical,
                    hot_zone: RectF::new(hot_x, container.y, hot_w, track_bottom - container.y),
                    track_rect,
                    thumb_rect,
                    halo_rect,
                    radius,
                    halo_radius: radius + SCROLLBAR_HALO_INSET,
                    movable_length: movable,
                    max_scroll: max.height,
                    visible_length: scroller.container_bounds.height,
                })
            } else {
                None
            }
        } else {
            None
        };

        let horizontal = if has_h {
            let expanded = expanded_axis == Some(ScrollbarAxis::Horizontal);
            let thickness = if expanded {
                SCROLLBAR_EXPANDED_THICKNESS
            } else {
                SCROLLBAR_IDLE_THICKNESS
            }
            .min((container.height - 2.0 * SCROLLBAR_MARGIN).max(1.0));
            let track_left = container.x + SCROLLBAR_MARGIN + if is_rtl { corner_gap } else { 0.0 };
            let track_right =
                container.right() - SCROLLBAR_MARGIN - if is_rtl { 0.0 } else { corner_gap };
            let track_len = track_right - track_left;
            if track_len > 1.0 && scroller.bounds.width > 0.0 {
                let min_thumb = SCROLLBAR_MIN_THUMB_LENGTH.min(track_len);
                let thumb_len = (track_len
                    * (scroller.container_bounds.width / scroller.bounds.width))
                    .clamp(min_thumb, track_len);
                let movable = (track_len - thumb_len).max(0.0);
                let ratio = (scroll_offset.x / max.width).clamp(0.0, 1.0);
                let thumb_x = track_left + movable * ratio;
                let y = container.bottom() - SCROLLBAR_MARGIN - thickness;
                let hot_h = SCROLLBAR_HOT_ZONE_THICKNESS.min(container.height);
                let hot_y = container.bottom() - hot_h;
                let track_rect = RectF::new(track_left, y, track_len, thickness);
                let thumb_rect = RectF::new(thumb_x, y, thumb_len, thickness);
                let halo_rect = RectF::new(
                    thumb_rect.x - SCROLLBAR_HALO_INSET,
                    thumb_rect.y - SCROLLBAR_HALO_INSET,
                    thumb_rect.width + 2.0 * SCROLLBAR_HALO_INSET,
                    thumb_rect.height + 2.0 * SCROLLBAR_HALO_INSET,
                );
                let radius = thickness * 0.5;
                Some(AxisGeometry {
                    axis: ScrollbarAxis::Horizontal,
                    hot_zone: RectF::new(track_left, hot_y, track_len, hot_h),
                    track_rect,
                    thumb_rect,
                    halo_rect,
                    radius,
                    halo_radius: radius + SCROLLBAR_HALO_INSET,
                    movable_length: movable,
                    max_scroll: max.width,
                    visible_length: scroller.container_bounds.width,
                })
            } else {
                None
            }
        } else {
            None
        };

        Self {
            vertical,
            horizontal,
        }
    }

    /// Returns the axis whose `hot_zone` contains `local_point` (vertical
    /// checked first if both exist; corner gap ensures they never overlap).
    pub(crate) fn hit_test(&self, local_point: PointF) -> Option<(AxisGeometry, ScrollbarPart)> {
        for geom in [self.vertical, self.horizontal].into_iter().flatten() {
            if geom.hot_zone.contains(local_point) {
                return Some((geom, geom.hit_part(local_point)));
            }
        }
        None
    }

    /// Iterates present axes in draw order.
    pub(crate) fn axes(&self) -> impl Iterator<Item = AxisGeometry> {
        [self.vertical, self.horizontal].into_iter().flatten()
    }
}

/// Fade lifecycle of one scroller's overlay scrollbars.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FadeState {
    /// Fully visible (`opacity = 1.0`). `fade_start == None` while hovered or
    /// actively dragged; `Some(t)` arms fade-out at `t`.
    Visible { fade_start: Option<Instant> },
    /// Linearly fading from `1.0` to `0.0` starting at `start`.
    FadingOut { start: Instant },
}

/// Per-scroller overlay scrollbar visual state.
#[derive(Debug, Clone, Copy)]
struct ScrollerBarState {
    opacity: f32,
    fade: FadeState,
}

/// Active thumb drag captured on the compositor thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ActiveScrollbarDrag {
    pub(crate) element: ElementId,
    pub(crate) axis: ScrollbarAxis,
    pointer_start: f32,
    scroll_start: f32,
    max_scroll: f32,
    movable_length: f32,
    pub(crate) moved: bool,
}

/// Manages visibility, hover expansion, fade-out timers, and active thumb drags
/// for all overlay scrollbars in one [`crate::LayerTreeHostImpl`].
#[derive(Debug, Default)]
pub(crate) struct OverlayScrollbarController {
    bars: HashMap<ElementId, ScrollerBarState>,
    hovered: Option<(ElementId, ScrollbarAxis)>,
    active_drag: Option<ActiveScrollbarDrag>,
}

impl OverlayScrollbarController {
    /// Whether no scroller currently has any visible, hovered, or dragged
    /// overlay scrollbar state.
    pub(crate) fn is_empty(&self) -> bool {
        self.bars.is_empty() && self.hovered.is_none() && self.active_drag.is_none()
    }

    /// Current opacity of `element`'s overlay scrollbars (`0.0` when hidden).
    pub(crate) fn opacity(&self, element: ElementId) -> f32 {
        self.bars.get(&element).map_or(0.0, |s| s.opacity)
    }

    /// Which axis of `element` is currently expanded (hovered or dragged), if any.
    pub(crate) fn expanded_axis(&self, element: ElementId) -> Option<ScrollbarAxis> {
        if let Some(drag) = self.active_drag
            && drag.element == element
        {
            return Some(drag.axis);
        }
        self.hovered
            .filter(|(id, _)| *id == element)
            .map(|(_, axis)| axis)
    }

    /// Whether the pointer is currently hovering or dragging any overlay
    /// scrollbar (used to override cursor to `CursorType::Default`).
    pub(crate) fn is_pointer_over_or_dragging(&self) -> bool {
        self.active_drag.is_some() || self.hovered.is_some()
    }

    /// Currently active thumb drag, if any.
    pub(crate) fn active_drag(&self) -> Option<ActiveScrollbarDrag> {
        self.active_drag
    }

    /// Whether any overlay scrollbar is currently animating its fade-out
    /// (requiring vsync `BeginFrame` ticks).
    pub(crate) fn has_active_fade(&self) -> bool {
        self.bars
            .values()
            .any(|s| matches!(s.fade, FadeState::FadingOut { .. }))
    }

    /// Earliest instant at which an idle visible scrollbar will start fading
    /// out (`CompositorRunner::run` timer wakeup).
    pub(crate) fn next_fade_deadline(&self) -> Option<Instant> {
        self.bars
            .values()
            .filter_map(|s| match s.fade {
                FadeState::Visible { fade_start } => fade_start,
                FadeState::FadingOut { .. } => None,
            })
            .min()
    }

    /// Reveals `element`'s overlay scrollbars after scrolling at `now`. Returns
    /// `true` if visual appearance changed (requiring redraw/damage).
    pub(crate) fn on_scroll(&mut self, element: ElementId, now: Instant) -> bool {
        let pinned = self.is_pinned(element);
        let fade_start = if pinned {
            None
        } else {
            now.checked_add(SCROLLBAR_FADE_DELAY)
        };
        let prev_opacity = self.opacity(element);
        self.bars.insert(
            element,
            ScrollerBarState {
                opacity: 1.0,
                fade: FadeState::Visible { fade_start },
            },
        );
        (prev_opacity - 1.0).abs() > f32::EPSILON
    }

    /// Updates which `(element, axis)` the pointer hovers at `now`. Returns
    /// `true` if visual appearance changed (reveal/expand/collapse).
    pub(crate) fn on_hover(
        &mut self,
        next: Option<(ElementId, ScrollbarAxis)>,
        now: Instant,
    ) -> bool {
        if self.hovered == next {
            return false;
        }
        let prev = self.hovered;
        self.hovered = next;
        if let Some((prev_id, _)) = prev
            && !self.is_pinned(prev_id)
            && let Some(state) = self.bars.get_mut(&prev_id)
        {
            state.fade = FadeState::Visible {
                fade_start: now.checked_add(SCROLLBAR_FADE_DELAY),
            };
        }
        if let Some((next_id, _)) = next {
            self.bars.insert(
                next_id,
                ScrollerBarState {
                    opacity: 1.0,
                    fade: FadeState::Visible { fade_start: None },
                },
            );
        }
        true
    }

    /// Starts dragging `element`'s `axis` thumb. Returns `true` if visual state
    /// changed.
    pub(crate) fn begin_drag(
        &mut self,
        element: ElementId,
        axis: ScrollbarAxis,
        pointer_start: f32,
        scroll_start: f32,
        max_scroll: f32,
        movable_length: f32,
    ) -> bool {
        let prev_opacity = self.opacity(element);
        let prev_expanded = self.expanded_axis(element);
        self.active_drag = Some(ActiveScrollbarDrag {
            element,
            axis,
            pointer_start,
            scroll_start,
            max_scroll,
            movable_length,
            moved: false,
        });
        self.bars.insert(
            element,
            ScrollerBarState {
                opacity: 1.0,
                fade: FadeState::Visible { fade_start: None },
            },
        );
        (prev_opacity - 1.0).abs() > f32::EPSILON || prev_expanded != Some(axis)
    }

    /// Computes the target scroll coordinate along the dragged axis for a new
    /// pointer position in the container's CSS-px space.
    pub(crate) fn drag_target_offset(
        &self,
        pointer_pos: f32,
    ) -> Option<(ElementId, ScrollbarAxis, f32)> {
        let drag = self.active_drag?;
        if drag.movable_length <= 0.0 || drag.max_scroll <= 0.0 {
            return Some((drag.element, drag.axis, drag.scroll_start));
        }
        let delta_px = pointer_pos - drag.pointer_start;
        let target = (drag.scroll_start + (delta_px / drag.movable_length) * drag.max_scroll)
            .clamp(0.0, drag.max_scroll);
        Some((drag.element, drag.axis, target))
    }

    /// Marks the active drag as having actually changed the scroll offset.
    pub(crate) fn mark_drag_moved(&mut self) {
        if let Some(drag) = &mut self.active_drag {
            drag.moved = true;
        }
    }

    /// Ends the active thumb drag at `now`, returning `(element, moved)`.
    pub(crate) fn end_drag(&mut self, now: Instant) -> Option<(ElementId, bool)> {
        let drag = self.active_drag.take()?;
        if !self.is_pinned(drag.element)
            && let Some(state) = self.bars.get_mut(&drag.element)
        {
            state.fade = FadeState::Visible {
                fade_start: now.checked_add(SCROLLBAR_FADE_DELAY),
            };
        }
        Some((drag.element, drag.moved))
    }

    /// Advances idle delays into fade-outs and interpolates active fade-out
    /// opacities at `now`. Returns `true` if any visible state changed.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        if self.bars.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut finished = Vec::new();
        for (&id, state) in &mut self.bars {
            match state.fade {
                FadeState::Visible {
                    fade_start: Some(start),
                } if now >= start => {
                    state.fade = FadeState::FadingOut { start };
                    changed = true;
                }
                FadeState::Visible { .. } => {}
                FadeState::FadingOut { .. } => {}
            }
            if let FadeState::FadingOut { start } = state.fade {
                let elapsed = now.saturating_duration_since(start);
                if elapsed >= SCROLLBAR_FADE_DURATION {
                    state.opacity = 0.0;
                    finished.push(id);
                    changed = true;
                } else {
                    let frac = elapsed.as_secs_f32() / SCROLLBAR_FADE_DURATION.as_secs_f32();
                    let next = (1.0 - frac).clamp(0.0, 1.0);
                    if (next - state.opacity).abs() > 1e-4 {
                        state.opacity = next;
                        changed = true;
                    }
                }
            }
        }
        for id in finished {
            self.bars.remove(&id);
        }
        changed
    }

    /// Drops visual state for containers that left the scroll tree on commit.
    /// Returns `true` if any visible, hovered, or dragged state was removed.
    pub(crate) fn reconcile(&mut self, live: &HashSet<ElementId>) -> bool {
        let prev_len = self.bars.len();
        self.bars.retain(|id, _| live.contains(id));
        let mut changed = self.bars.len() != prev_len;
        if let Some((id, _)) = self.hovered
            && !live.contains(&id)
        {
            self.hovered = None;
            changed = true;
        }
        if let Some(drag) = self.active_drag
            && !live.contains(&drag.element)
        {
            self.active_drag = None;
            changed = true;
        }
        changed
    }

    /// Clears all state when switching to a new document.
    pub(crate) fn reset(&mut self) {
        self.bars.clear();
        self.hovered = None;
        self.active_drag = None;
    }

    fn is_pinned(&self, element: ElementId) -> bool {
        self.hovered.is_some_and(|(id, _)| id == element)
            || self.active_drag.is_some_and(|d| d.element == element)
    }
}

#[cfg(test)]
mod tests {
    use gfx::SizeF;

    use super::*;

    fn vertical_scroller(height: f32) -> ScrollNode {
        ScrollNode {
            container_bounds: SizeF::new(200.0, 100.0),
            bounds: SizeF::new(200.0, height),
            user_scrollable_horizontal: true,
            user_scrollable_vertical: true,
            overscroll_behavior: crate::OverscrollBehavior::AUTO,
        }
    }

    #[test]
    fn geometry_scales_thumb_enforces_min_length_and_respects_rtl_and_corner_gap() {
        let container = RectF::new(0.0, 0.0, 200.0, 100.0);
        // Normal LTR vertical bar at middle scroll.
        let geom = ScrollerGeometry::compute(
            container,
            vertical_scroller(400.0),
            PointF::new(0.0, 150.0),
            false,
            None,
        );
        let v = geom.vertical.expect("vertical bar");
        assert!(geom.horizontal.is_none());
        assert_eq!(v.track_rect.width, SCROLLBAR_IDLE_THICKNESS);
        assert_eq!(
            v.track_rect.x,
            200.0 - SCROLLBAR_MARGIN - SCROLLBAR_IDLE_THICKNESS
        );
        // Very long document clamps thumb length to minimum 32 px.
        let long_geom = ScrollerGeometry::compute(
            container,
            vertical_scroller(50_000.0),
            PointF::new(0.0, 25_000.0),
            false,
            Some(ScrollbarAxis::Vertical),
        );
        let lv = long_geom.vertical.expect("long vertical bar");
        assert_eq!(lv.thumb_rect.width, SCROLLBAR_EXPANDED_THICKNESS);
        assert_eq!(lv.thumb_rect.height, SCROLLBAR_MIN_THUMB_LENGTH);
        assert_eq!(lv.radius, SCROLLBAR_EXPANDED_THICKNESS * 0.5);
        assert_eq!(
            lv.halo_rect.width,
            SCROLLBAR_EXPANDED_THICKNESS + 2.0 * SCROLLBAR_HALO_INSET
        );

        // RTL places vertical bar on the left edge and horizontal corner gap on the left.
        let both_rtl = ScrollerGeometry::compute(
            container,
            ScrollNode {
                container_bounds: SizeF::new(200.0, 100.0),
                bounds: SizeF::new(600.0, 400.0),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
                overscroll_behavior: crate::OverscrollBehavior::AUTO,
            },
            PointF::new(0.0, 0.0),
            true,
            None,
        );
        let rv = both_rtl.vertical.expect("rtl vertical");
        let rh = both_rtl.horizontal.expect("rtl horizontal");
        assert_eq!(rv.track_rect.x, SCROLLBAR_MARGIN);
        assert_eq!(
            rh.track_rect.x,
            SCROLLBAR_MARGIN + SCROLLBAR_HOT_ZONE_THICKNESS
        );
        assert!(
            rv.hot_zone.intersect(&rh.hot_zone).is_empty(),
            "vertical and horizontal hot zones must not overlap"
        );
    }

    #[test]
    fn overflow_hidden_produces_no_overlay_scrollbars() {
        let geom = ScrollerGeometry::compute(
            RectF::new(0.0, 0.0, 200.0, 100.0),
            ScrollNode {
                container_bounds: SizeF::new(200.0, 100.0),
                bounds: SizeF::new(800.0, 800.0),
                user_scrollable_horizontal: false,
                user_scrollable_vertical: false,
                overscroll_behavior: crate::OverscrollBehavior::AUTO,
            },
            PointF::new(0.0, 0.0),
            false,
            None,
        );
        assert!(geom.vertical.is_none());
        assert!(geom.horizontal.is_none());
    }

    #[test]
    fn fade_state_machine_reveals_holds_for_delay_fades_and_sleeps() {
        let mut ctrl = OverlayScrollbarController::default();
        let t0 = Instant::now();
        assert_eq!(ctrl.opacity(ElementId::VIEWPORT), 0.0);
        assert!(ctrl.on_scroll(ElementId::VIEWPORT, t0));
        assert_eq!(ctrl.opacity(ElementId::VIEWPORT), 1.0);
        assert!(!ctrl.has_active_fade());
        let fade_start = ctrl.next_fade_deadline().expect("1s fade delay");
        assert_eq!(fade_start, t0 + SCROLLBAR_FADE_DELAY);

        // Before delay expires: stays at 1.0.
        assert!(!ctrl.tick(t0 + Duration::from_millis(500)));
        assert_eq!(ctrl.opacity(ElementId::VIEWPORT), 1.0);

        // Halfway through 200 ms fade: ~0.5 opacity and active fade.
        assert!(ctrl.tick(fade_start + Duration::from_millis(100)));
        assert!(ctrl.has_active_fade());
        let mid = ctrl.opacity(ElementId::VIEWPORT);
        assert!((mid - 0.5).abs() < 0.05, "mid={mid}");

        // End of fade: hidden, removed, zero deadlines, no active fade.
        assert!(ctrl.tick(fade_start + SCROLLBAR_FADE_DURATION));
        assert_eq!(ctrl.opacity(ElementId::VIEWPORT), 0.0);
        assert!(!ctrl.has_active_fade());
        assert!(ctrl.next_fade_deadline().is_none());
    }

    #[test]
    fn hover_and_drag_pin_visibility_and_compute_clamped_scroll_targets() {
        let mut ctrl = OverlayScrollbarController::default();
        let t0 = Instant::now();
        assert!(ctrl.on_hover(Some((ElementId::VIEWPORT, ScrollbarAxis::Vertical)), t0));
        assert_eq!(ctrl.opacity(ElementId::VIEWPORT), 1.0);
        assert_eq!(
            ctrl.expanded_axis(ElementId::VIEWPORT),
            Some(ScrollbarAxis::Vertical)
        );
        assert!(
            ctrl.next_fade_deadline().is_none(),
            "hovered bar must not fade"
        );

        // Drag from pointer y=50 with scroll=100, max=400, movable=100 -> +25px moves +100 scroll.
        ctrl.begin_drag(
            ElementId::VIEWPORT,
            ScrollbarAxis::Vertical,
            50.0,
            100.0,
            400.0,
            100.0,
        );
        assert_eq!(
            ctrl.drag_target_offset(75.0),
            Some((ElementId::VIEWPORT, ScrollbarAxis::Vertical, 200.0))
        );
        assert_eq!(
            ctrl.drag_target_offset(500.0),
            Some((ElementId::VIEWPORT, ScrollbarAxis::Vertical, 400.0))
        );
        ctrl.mark_drag_moved();

        // Leaving hover during drag keeps bar pinned until drag ends.
        ctrl.on_hover(None, t0 + Duration::from_millis(20));
        assert!(ctrl.next_fade_deadline().is_none());
        assert_eq!(
            ctrl.end_drag(t0 + Duration::from_millis(40)),
            Some((ElementId::VIEWPORT, true))
        );
        assert_eq!(
            ctrl.next_fade_deadline(),
            Some(t0 + Duration::from_millis(40) + SCROLLBAR_FADE_DELAY)
        );
    }
}
