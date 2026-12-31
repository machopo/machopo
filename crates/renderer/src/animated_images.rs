//! Animated image playback scheduling and visibility throttling
//! (`cc::ImageAnimationController`).
//!
//! One [`AnimatedImageController`] lives on each local root's `FrameView` and
//! tracks one shared timeline per `image_id` across all `<img>` elements,
//! CSS `background-image`s, and `<canvas>.drawImage()` snapshots within that
//! local root. Only animated images with at least one painted display item
//! intersecting the visible viewport (and on a visible, unthrottled local root)
//! schedule `InternalTask::AnimatedImage`; offscreen or hidden animations pause
//! cleanly at their current frame and resume from that frame when visible again.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use compositor_paint::{PaintOp, PaintShader, ShaderImage};
use gfx::{NodeId, PointF, RectF};
use raster::{AnimationInfo, RepetitionCount};

/// Upper bound on cached non-animated image IDs before resetting the set so
/// long-lived pages with thousands of distinct static images stay bounded.
const MAX_KNOWN_STILL_IDS: usize = 4_096;

/// Defensive cap on paused offscreen animation tracks retained per local root.
const MAX_TRACKED_ANIMATIONS: usize = 1_024;

/// Maximum number of active in-viewport animated images prefetched 1 frame
/// ahead per commit so low-priority background work stays bounded on pages
/// containing dozens of animated stickers.
const MAX_PREFETCH_ANIMATED_FRAMES: usize = 8;

/// Output of one [`AnimatedImageController::advance`] tick.
#[derive(Debug, Default)]
pub(crate) struct AdvanceResult {
    /// Element clients whose cached paint items must be re-recorded for the
    /// newly advanced frames (all painted clients of each advancing image,
    /// including those inside `cull_rect` outside the viewport, so incremental
    /// paint stays identical to a fresh paint).
    pub(crate) invalidated_nodes: Vec<NodeId>,
    /// True if an advancing image was painted by an item with `client == None`.
    pub(crate) invalidate_all: bool,
    /// `(image_id, new_frame_index)` pairs to sync into `dom::Dom` so
    /// `canvas.drawImage`, `createPattern`, and `createImageBitmap` observe the
    /// active frame.
    pub(crate) frame_updates: Vec<(u64, u32)>,
    /// Earliest next deadline across all active tracks, if any.
    pub(crate) next_due: Option<Instant>,
}

impl AdvanceResult {
    pub(crate) fn has_changes(&self) -> bool {
        !self.frame_updates.is_empty()
    }
}

/// Scheduling state of an [`AnimationTrack`], enforcing at the type level that
/// a track waiting for paint confirmation cannot simultaneously carry an armed
/// timer deadline (`cc::ImageAnimationController` backpressure).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackTimer {
    /// Paused (hidden, offscreen, finished) or not yet painted.
    Idle,
    /// Armed to advance to the next frame at the given instant.
    Due(Instant),
    /// Advanced at `last_due`; waiting for `sync_painted_artifact()` to confirm
    /// the new frame reached the compositor before arming the next deadline.
    AwaitingPaint { last_due: Instant },
}

struct AnimationTrack {
    info: AnimationInfo,
    current_frame: u32,
    completed_loops: u32,
    finished: bool,
    in_viewport: bool,
    timer: TrackTimer,
    clients: Vec<NodeId>,
    has_anonymous_client: bool,
}

impl AnimationTrack {
    fn new(info: AnimationInfo) -> Self {
        let finished = info.frame_durations_ms.len() < 2
            || matches!(info.repetition_count, RepetitionCount::Finite(0));
        Self {
            info,
            current_frame: 0,
            completed_loops: 0,
            finished,
            in_viewport: false,
            timer: TrackTimer::Idle,
            clients: Vec::new(),
            has_anonymous_client: false,
        }
    }

    fn next_due(&self) -> Option<Instant> {
        match self.timer {
            TrackTimer::Due(due) => Some(due),
            TrackTimer::Idle | TrackTimer::AwaitingPaint { .. } => None,
        }
    }

    fn frame_count(&self) -> u32 {
        u32::try_from(self.info.frame_durations_ms.len()).unwrap_or(u32::MAX)
    }

    fn current_duration(&self) -> Duration {
        let idx = usize::try_from(self.current_frame).unwrap_or(0);
        let ms = self
            .info
            .frame_durations_ms
            .get(idx)
            .copied()
            .unwrap_or(100);
        Duration::from_millis(u64::from(ms))
    }

    fn is_final_loop(&self) -> bool {
        match self.info.repetition_count {
            RepetitionCount::Infinite => false,
            RepetitionCount::Finite(limit) => self.completed_loops.saturating_add(1) >= limit,
        }
    }

    /// Frame index that [`Self::advance`] will transition to next, or `None` if
    /// this track is already finished or has fewer than two frames.
    fn next_frame(&self) -> Option<u32> {
        if self.finished {
            return None;
        }
        let frame_count = self.frame_count();
        if frame_count < 2 {
            return None;
        }
        let next = self.current_frame.saturating_add(1);
        if next < frame_count {
            Some(next)
        } else if self.is_final_loop() {
            None
        } else {
            Some(0)
        }
    }

    /// Advances this track by a single frame if `self.timer` is `Due(due)` with
    /// `now >= due`, then enters `AwaitingPaint` until `on_painted()` fires.
    ///
    /// Advancing at most one frame per paint cycle guarantees bounded O(1)
    /// decode work per compositor frame even when sequential decoding is slower
    /// than the image's nominal frame rate, matching `cc::ImageAnimationController`
    /// backpressure. Returns `true` if `current_frame` changed.
    fn advance(&mut self, now: Instant) -> bool {
        if self.finished {
            self.timer = TrackTimer::Idle;
            return false;
        }
        let TrackTimer::Due(due) = self.timer else {
            return false;
        };
        if now < due {
            return false;
        }
        let frame_count = self.frame_count();
        if frame_count < 2 {
            self.finished = true;
            self.timer = TrackTimer::Idle;
            return false;
        }

        let next = self.current_frame.saturating_add(1);
        if next < frame_count {
            self.current_frame = next;
            // Entering the last frame on the final play: stay on this frame
            // permanently without scheduling another timer.
            if self.current_frame.saturating_add(1) >= frame_count && self.is_final_loop() {
                self.completed_loops = self.completed_loops.saturating_add(1);
                self.finished = true;
                self.timer = TrackTimer::Idle;
                return true;
            }
        } else {
            self.completed_loops = self.completed_loops.saturating_add(1);
            if matches!(
                self.info.repetition_count,
                RepetitionCount::Finite(limit) if self.completed_loops >= limit
            ) {
                self.finished = true;
                self.timer = TrackTimer::Idle;
                return true;
            }
            self.current_frame = 0;
        }

        self.timer = TrackTimer::AwaitingPaint { last_due: due };
        true
    }

    /// Rearms the next deadline once the current frame has been painted and
    /// handed to the compositor, preserving drift-free cadence when painting
    /// keeps up and anchoring to `now + current_duration()` when behind.
    fn on_painted(&mut self, now: Instant) {
        if self.finished {
            self.timer = TrackTimer::Idle;
            return;
        }
        let duration = self.current_duration();
        self.timer = match self.timer {
            TrackTimer::AwaitingPaint { last_due } => last_due
                .checked_add(duration)
                .filter(|&d| d > now)
                .or_else(|| now.checked_add(duration))
                .map_or(TrackTimer::Idle, TrackTimer::Due),
            TrackTimer::Idle => now
                .checked_add(duration)
                .map_or(TrackTimer::Idle, TrackTimer::Due),
            TrackTimer::Due(due) => TrackTimer::Due(due),
        };
    }
}

/// Per-local-root controller for animated raster images.
pub(crate) struct AnimatedImageController {
    visible: bool,
    known_still: HashSet<u64>,
    tracks: HashMap<u64, AnimationTrack>,
    /// Paint-order list of animated `image_id`s currently intersecting the
    /// visible viewport (refreshed on each `sync_painted_artifact` call).
    viewport_order: Vec<u64>,
}

impl Default for AnimatedImageController {
    fn default() -> Self {
        Self::new(true)
    }
}

impl AnimatedImageController {
    pub(crate) fn new(visible: bool) -> Self {
        Self {
            visible,
            known_still: HashSet::new(),
            tracks: HashMap::new(),
            viewport_order: Vec::new(),
        }
    }

    /// Whether any animated image track is currently tracked for this local root.
    pub(crate) fn has_tracks(&self) -> bool {
        !self.tracks.is_empty()
    }

    /// Current animation frame index for `image_id` (`0` if still or unknown).
    pub(crate) fn frame_index(&self, image_id: u64) -> u32 {
        self.tracks
            .get(&image_id)
            .map_or(0, |track| track.current_frame)
    }

    /// Earliest scheduled frame transition across all active tracks, if any.
    pub(crate) fn next_due(&self) -> Option<Instant> {
        if !self.visible {
            return None;
        }
        self.tracks
            .values()
            .filter_map(AnimationTrack::next_due)
            .min()
    }

    /// Updates local-root visibility (`!hidden && !throttled`).
    ///
    /// Pausing clears all deadlines while retaining each track's paused
    /// `current_frame` and `completed_loops`; becoming visible resumes from the
    /// paused frame at `now + current_duration` without catch-up bursts.
    pub(crate) fn set_visible(&mut self, visible: bool, now: Instant) -> Option<Instant> {
        if self.visible == visible {
            return self.next_due();
        }
        self.visible = visible;
        if !visible {
            for track in self.tracks.values_mut() {
                track.timer = TrackTimer::Idle;
            }
            return None;
        }
        for track in self.tracks.values_mut() {
            if track.in_viewport && !track.finished && matches!(track.timer, TrackTimer::Idle) {
                track.timer = now
                    .checked_add(track.current_duration())
                    .map_or(TrackTimer::Idle, TrackTimer::Due);
            }
        }
        self.next_due()
    }

    /// Scans `artifact` to discover newly painted animated images, refresh
    /// painted client lists, and update per-image viewport visibility against
    /// `pre`, `viewport_scroll`, and `viewport`.
    ///
    /// Called on both freshly painted frames and compositor-scrolled early-exit
    /// frames so scrolling an animated image into or out of the viewport starts
    /// or pauses playback immediately.
    pub(crate) fn sync_painted_artifact(
        &mut self,
        artifact: &paint::PaintArtifact,
        pre: &paint::PrePaint,
        viewport_scroll: PointF,
        viewport: RectF,
        now: Instant,
    ) -> Option<Instant> {
        for track in self.tracks.values_mut() {
            track.clients.clear();
            track.has_anonymous_client = false;
            track.in_viewport = false;
        }
        self.viewport_order.clear();

        // An item's, one after the other's.
        let mut images: Vec<&gfx::ImageData> = Vec::new();
        for chunk in &artifact.chunks {
            let Some(items) = artifact.items.get(chunk.items.clone()) else {
                continue;
            };
            for item in items {
                match &item.op {
                    // A mask's layers, each with an image of its own.
                    op if item.kind == paint::DisplayItemKind::Mask => {
                        images_in(op, &mut images);
                    }
                    // A background clipped to the text, its layer's image in
                    // the record. Any other record is an SVG image's, whose
                    // own document plays what is in it.
                    PaintOp::DrawRecord { record, .. }
                        if item.kind == paint::DisplayItemKind::BoxDecorationBackground =>
                    {
                        images.extend(record.ops().iter().find_map(op_image));
                    }
                    op if item.kind == paint::DisplayItemKind::BorderImage => {
                        images.extend(border_image(op));
                    }
                    op => images.extend(op_image(op)),
                }
                for image in images.drain(..) {
                    if image.decoded.is_some() || self.known_still.contains(&image.id) {
                        continue;
                    }
                    if !self.tracks.contains_key(&image.id) {
                        match raster::image_animation_info(image.as_bytes()) {
                            Some(info) => {
                                if self.tracks.len() >= MAX_TRACKED_ANIMATIONS {
                                    self.tracks.retain(|_, t| {
                                        !t.clients.is_empty() || t.has_anonymous_client
                                    });
                                }
                                if self.tracks.len() < MAX_TRACKED_ANIMATIONS {
                                    self.tracks.insert(image.id, AnimationTrack::new(info));
                                } else {
                                    continue;
                                }
                            }
                            None => {
                                if self.known_still.len() >= MAX_KNOWN_STILL_IDS {
                                    self.known_still.clear();
                                }
                                self.known_still.insert(image.id);
                                continue;
                            }
                        }
                    }
                    let Some(track) = self.tracks.get_mut(&image.id) else {
                        continue;
                    };
                    match item.client {
                        Some(node) => {
                            if !track.clients.contains(&node) {
                                track.clients.push(node);
                            }
                        }
                        None => track.has_anonymous_client = true,
                    }
                    if !track.in_viewport
                        && item_intersects_viewport(
                            item.visual_rect,
                            &chunk.state,
                            pre,
                            viewport_scroll,
                            viewport,
                        )
                    {
                        track.in_viewport = true;
                        self.viewport_order.push(image.id);
                    }
                }
            }
        }

        for track in self.tracks.values_mut() {
            if self.visible && track.in_viewport && !track.finished {
                track.on_painted(now);
            } else {
                track.timer = TrackTimer::Idle;
            }
        }

        self.next_due()
    }

    /// Advances all due active tracks at `now` and returns the affected paint
    /// clients, DOM frame updates, and next earliest timer deadline.
    pub(crate) fn advance(&mut self, now: Instant) -> AdvanceResult {
        if !self.visible {
            return AdvanceResult::default();
        }
        let mut out = AdvanceResult::default();
        for (&image_id, track) in &mut self.tracks {
            if !track.in_viewport || track.finished {
                track.timer = TrackTimer::Idle;
                continue;
            }
            if track.advance(now) {
                out.frame_updates.push((image_id, track.current_frame));
                out.invalidated_nodes.extend(track.clients.iter().copied());
                out.invalidate_all |= track.has_anonymous_client;
            }
        }
        out.next_due = self.next_due();
        out
    }

    /// Returns up to [`MAX_PREFETCH_ANIMATED_FRAMES`] `(image_id, next_frame)`
    /// hints in paint order for currently visible, in-viewport, unfinished
    /// animated images so the compositor can speculatively predecode one frame
    /// ahead at low priority.
    pub(crate) fn next_active_frames(&self) -> Vec<(u64, u32)> {
        if !self.visible {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &image_id in &self.viewport_order {
            if out.len() >= MAX_PREFETCH_ANIMATED_FRAMES {
                break;
            }
            if let Some(track) = self.tracks.get(&image_id)
                && track.in_viewport
                && !track.finished
                && let Some(next) = track.next_frame()
            {
                out.push((image_id, next));
            }
        }
        out
    }

    /// Number of currently active (visible, in-viewport, unfinished) animated
    /// image tracks. Exposed for unit and integration tests.
    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        self.tracks
            .values()
            .filter(|t| t.next_due().is_some())
            .count()
    }
}

/// The raster `ImageData` a piece of a border image is cut from, if any: a
/// piece that is tiled is a record of its own.
fn border_image(op: &PaintOp) -> Option<&gfx::ImageData> {
    if let PaintOp::DrawRect { flags, .. } = op
        && let Some(PaintShader::Tiled(tiled)) = flags.shader.as_deref()
        && let ShaderImage::Record { record, .. } = &tiled.image
    {
        return record.ops().iter().find_map(op_image);
    }
    op_image(op)
}

/// The raster images `op`, a mask, draws: one to a layer of it, in a record
/// of its own if it is clipped to the text.
fn images_in<'a>(op: &'a PaintOp, images: &mut Vec<&'a gfx::ImageData>) {
    match op {
        PaintOp::DrawRecord { record, .. } => {
            for op in record.ops() {
                images_in(op, images);
            }
        }
        op => images.extend(op_image(op)),
    }
}

/// Extracts the raster `ImageData` referenced by a display item op, if any.
fn op_image(op: &PaintOp) -> Option<&gfx::ImageData> {
    match op {
        PaintOp::DrawImage { image, .. } => Some(image),
        PaintOp::DrawRect { flags, .. }
        | PaintOp::DrawRRect { flags, .. }
        | PaintOp::DrawDRRect { flags, .. }
        | PaintOp::DrawLine { flags, .. }
        | PaintOp::DrawShadow { flags, .. }
        | PaintOp::DrawPath { flags, .. }
        | PaintOp::DrawGlyphs { flags, .. } => match flags.shader.as_deref() {
            Some(PaintShader::Tiled(tiled)) => match &tiled.image {
                ShaderImage::Image(image) => Some(image),
                ShaderImage::Record { .. } | ShaderImage::Gradient(_) => None,
            },
            _ => None,
        },
        PaintOp::DrawClipped { op, .. } => op_image(op),
        PaintOp::Save
        | PaintOp::Restore
        | PaintOp::Translate { .. }
        | PaintOp::ClipRect { .. }
        | PaintOp::ClipRRect { .. }
        | PaintOp::ClipPath { .. }
        | PaintOp::ClipPaths { .. }
        | PaintOp::Concat { .. }
        | PaintOp::SetMatrix { .. }
        | PaintOp::SaveLayerAlpha { .. }
        | PaintOp::SaveLayer { .. }
        | PaintOp::DrawColor { .. }
        | PaintOp::ClearRect { .. }
        | PaintOp::WritePixels { .. }
        | PaintOp::DrawRecord { .. } => None,
    }
}

fn intersect_rect(a: RectF, b: RectF) -> RectF {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.width).min(b.x + b.width);
    let y2 = (a.y + a.height).min(b.y + b.height);
    RectF::new(x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0))
}

fn map_to_viewport(
    rect: RectF,
    space: paint::TransformNodeId,
    trees: &paint::PropertyTrees,
    viewport_scroll: PointF,
) -> Option<RectF> {
    let to_root = trees.to_root().get(space.0)?;
    let mapped = to_root.map_rect(rect);
    if trees.is_fixed(space) {
        Some(mapped)
    } else {
        Some(mapped.offset(-viewport_scroll.x, -viewport_scroll.y))
    }
}

/// Returns `true` when `visual_rect` under `state` has a non-empty geometric
/// intersection with `viewport` after applying transforms and ancestor clips.
pub(crate) fn item_intersects_viewport(
    visual_rect: RectF,
    state: &paint::PropertyTreeState,
    pre: &paint::PrePaint,
    viewport_scroll: PointF,
    viewport: RectF,
) -> bool {
    if visual_rect.is_empty() || viewport.is_empty() {
        return false;
    }
    let trees = &pre.trees;
    if trees.is_backface_culled(state.transform) || trees.is_singular(state.transform) {
        return false;
    }
    let Some(mapped) = map_to_viewport(visual_rect, state.transform, trees, viewport_scroll) else {
        return false;
    };
    let mut bounds = intersect_rect(mapped, viewport);
    if bounds.is_empty() {
        return false;
    }
    for clip_id in trees.clip_chain(state.clip) {
        let Some(clip) = trees.clip.get(clip_id.0) else {
            continue;
        };
        let Some(clip_rect) = clip.rect else {
            continue;
        };
        if let Some(mapped_clip) =
            map_to_viewport(clip_rect, clip.transform, trees, viewport_scroll)
        {
            bounds = intersect_rect(bounds, mapped_clip);
            if bounds.is_empty() {
                return false;
            }
        }
    }
    !bounds.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track_with(durations: &[u32], rep: RepetitionCount) -> AnimationTrack {
        AnimationTrack::new(AnimationInfo {
            frame_durations_ms: durations.to_vec(),
            repetition_count: rep,
        })
    }

    #[test]
    fn finite_animation_stops_on_last_frame_without_extra_timer() {
        let t0 = Instant::now();
        let mut track = track_with(&[100, 100, 100], RepetitionCount::Finite(1));
        track.in_viewport = true;
        track.timer = TrackTimer::Due(t0 + Duration::from_millis(100));

        assert!(!track.advance(t0 + Duration::from_millis(99)));
        assert_eq!(track.current_frame, 0);

        assert!(track.advance(t0 + Duration::from_millis(100)));
        assert_eq!(track.current_frame, 1);
        assert!(!track.finished);
        assert_eq!(
            track.timer,
            TrackTimer::AwaitingPaint {
                last_due: t0 + Duration::from_millis(100)
            }
        );
        assert_eq!(track.next_due(), None);
        track.on_painted(t0 + Duration::from_millis(101));
        assert_eq!(track.next_due(), Some(t0 + Duration::from_millis(200)));

        // Entering last frame (2) on play 1 of Finite(1) finishes immediately.
        assert!(track.advance(t0 + Duration::from_millis(200)));
        assert_eq!(track.current_frame, 2);
        assert!(track.finished);
        assert_eq!(track.timer, TrackTimer::Idle);
        assert_eq!(track.next_due(), None);
    }

    #[test]
    fn finite_two_loops_wraps_once_and_stops_on_second_last_frame() {
        let t0 = Instant::now();
        let mut track = track_with(&[100, 50], RepetitionCount::Finite(2));
        track.in_viewport = true;
        track.timer = TrackTimer::Due(t0 + Duration::from_millis(100));

        // Play 1: 0 -> 1
        assert!(track.advance(t0 + Duration::from_millis(100)));
        assert_eq!(track.current_frame, 1);
        assert!(!track.finished);
        track.on_painted(t0 + Duration::from_millis(101));
        assert_eq!(track.next_due(), Some(t0 + Duration::from_millis(150)));

        // Wrap to Play 2: 1 -> 0
        assert!(track.advance(t0 + Duration::from_millis(150)));
        assert_eq!(track.current_frame, 0);
        assert_eq!(track.completed_loops, 1);
        assert!(!track.finished);
        track.on_painted(t0 + Duration::from_millis(151));
        assert_eq!(track.next_due(), Some(t0 + Duration::from_millis(250)));

        // Play 2 last frame: 0 -> 1, stops immediately
        assert!(track.advance(t0 + Duration::from_millis(250)));
        assert_eq!(track.current_frame, 1);
        assert!(track.finished);
        assert_eq!(track.next_due(), None);
    }

    #[test]
    fn slow_decode_or_stall_advances_single_frame_with_paint_backpressure() {
        let t0 = Instant::now();
        let mut track = track_with(&[16, 16, 16, 16], RepetitionCount::Infinite);
        track.in_viewport = true;
        track.timer = TrackTimer::Due(t0 + Duration::from_millis(16));

        // Even after a 500 ms stall, advance moves strictly 1 frame and pauses
        // timers until `on_painted()` confirms the frame reached the compositor.
        let stall = t0 + Duration::from_millis(500);
        assert!(track.advance(stall));
        assert_eq!(track.current_frame, 1);
        assert_eq!(
            track.timer,
            TrackTimer::AwaitingPaint {
                last_due: t0 + Duration::from_millis(16)
            }
        );
        assert_eq!(track.next_due(), None);

        // Repeated ticks before paint must not accumulate skipped frames.
        assert!(!track.advance(t0 + Duration::from_secs(5)));
        assert_eq!(track.current_frame, 1);

        // Once painted while behind schedule, re-anchors cleanly from `now + duration`.
        let painted_late = t0 + Duration::from_millis(530);
        track.on_painted(painted_late);
        assert_eq!(
            track.next_due(),
            Some(painted_late + Duration::from_millis(16))
        );

        // When painting keeps up on time, keeps drift-free `last_due + duration`.
        let on_time_due = painted_late + Duration::from_millis(16);
        assert!(track.advance(on_time_due));
        assert_eq!(track.current_frame, 2);
        track.on_painted(on_time_due + Duration::from_millis(2));
        assert_eq!(
            track.next_due(),
            Some(on_time_due + Duration::from_millis(16))
        );
    }

    #[test]
    fn hide_and_show_pauses_and_resumes_from_current_frame_without_catchup() {
        let t0 = Instant::now();
        let mut ctrl = AnimatedImageController::new(true);
        let mut track = track_with(&[100, 100, 100], RepetitionCount::Infinite);
        track.in_viewport = true;
        track.timer = TrackTimer::Due(t0 + Duration::from_millis(100));
        track.clients.push(NodeId::from_raw(7));
        ctrl.tracks.insert(42, track);

        // Advance to frame 1 while visible (now awaiting paint before next timer).
        let res = ctrl.advance(t0 + Duration::from_millis(100));
        assert_eq!(res.frame_updates, vec![(42, 1)]);
        assert_eq!(ctrl.frame_index(42), 1);
        assert!(matches!(
            ctrl.tracks[&42].timer,
            TrackTimer::AwaitingPaint { .. }
        ));
        assert_eq!(ctrl.next_due(), None);

        // Hide tab: resets timer to Idle, retains frame 1.
        assert_eq!(
            ctrl.set_visible(false, t0 + Duration::from_millis(120)),
            None
        );
        assert_eq!(ctrl.tracks[&42].timer, TrackTimer::Idle);
        assert_eq!(ctrl.active_count(), 0);
        assert_eq!(ctrl.frame_index(42), 1);

        // Even 10 seconds later while hidden, advance does nothing.
        let hidden_res = ctrl.advance(t0 + Duration::from_secs(10));
        assert!(!hidden_res.has_changes());
        assert_eq!(ctrl.frame_index(42), 1);

        // Show tab at t0 + 10s: resumes from frame 1, next due = t0 + 10.1s (no catch-up!).
        let resume_at = t0 + Duration::from_secs(10);
        assert_eq!(
            ctrl.set_visible(true, resume_at),
            Some(resume_at + Duration::from_millis(100))
        );
        assert_eq!(ctrl.frame_index(42), 1);
        let next_res = ctrl.advance(resume_at + Duration::from_millis(100));
        assert_eq!(next_res.frame_updates, vec![(42, 2)]);
    }

    #[test]
    fn next_active_frames_tracks_viewport_order_loop_wrap_final_loop_visibility_and_cap() {
        let t0 = Instant::now();
        let mut ctrl = AnimatedImageController::new(true);

        // 1. Infinite 2-frame track: frame 0 -> next 1, frame 1 -> wraps to 0.
        let mut looping = track_with(&[50, 50], RepetitionCount::Infinite);
        looping.in_viewport = true;
        looping.timer = TrackTimer::Due(t0 + Duration::from_millis(50));
        ctrl.tracks.insert(10, looping);

        // 2. Finite 1-loop 2-frame track: frame 0 -> next 1, frame 1 -> finished (omitted).
        let mut once = track_with(&[50, 50], RepetitionCount::Finite(1));
        once.in_viewport = true;
        once.timer = TrackTimer::Due(t0 + Duration::from_millis(50));
        ctrl.tracks.insert(20, once);

        // 3. Offscreen track: never included even if listed.
        let mut offscreen = track_with(&[50, 50], RepetitionCount::Infinite);
        offscreen.in_viewport = false;
        ctrl.tracks.insert(30, offscreen);

        ctrl.viewport_order = vec![10, 20, 30];
        assert_eq!(ctrl.next_active_frames(), vec![(10, 1), (20, 1)]);

        // Advance both to frame 1: looping wraps to 0; once finishes and drops out.
        let _ = ctrl.advance(t0 + Duration::from_millis(50));
        assert_eq!(ctrl.tracks[&20].next_frame(), None);
        // Zero-repetition animation starts finished on frame 0 and never prefetches.
        let zero_loops = track_with(&[50, 50], RepetitionCount::Finite(0));
        assert_eq!(zero_loops.next_frame(), None);
        assert_eq!(ctrl.next_active_frames(), vec![(10, 0)]);

        // Hidden tab returns empty immediately.
        let _ = ctrl.set_visible(false, t0 + Duration::from_millis(60));
        assert!(ctrl.next_active_frames().is_empty());
        let _ = ctrl.set_visible(true, t0 + Duration::from_millis(70));
        assert_eq!(ctrl.next_active_frames(), vec![(10, 0)]);

        // Cap at MAX_PREFETCH_ANIMATED_FRAMES (8) in deterministic paint order.
        ctrl.tracks.clear();
        ctrl.viewport_order.clear();
        for id in 1..=12u64 {
            let mut tr = track_with(&[50, 50], RepetitionCount::Infinite);
            tr.in_viewport = true;
            ctrl.tracks.insert(id, tr);
            ctrl.viewport_order.push(id);
        }
        let capped = ctrl.next_active_frames();
        assert_eq!(capped.len(), MAX_PREFETCH_ANIMATED_FRAMES);
        assert_eq!(capped, (1..=8u64).map(|id| (id, 1)).collect::<Vec<_>>());
    }
}
