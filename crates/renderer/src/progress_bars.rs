//! The animation of the `<progress>` bars whose position isn't known (Blink's
//! `LayoutProgress`, each of which has a timer).
//!
//! One [`ProgressBars`] lives on each local root's `FrameView`, and takes the
//! bars from what paint painted. Only those in its viewport, of a page that
//! is shown, have `InternalTask::ProgressBars` posted for them (Blink's
//! timers go on wherever the bar is); another is where its time has it once
//! it is seen again.

use std::time::{Duration, Instant};

use dom::{NodeId, NodeIdHashMap};
use gfx::{PointF, RectF};

use crate::animated_images::item_intersects_viewport;

/// How long a bar is where it is (Blink's `kAnimationInterval`).
const INTERVAL: Duration = Duration::from_millis(125);
/// How many times it moves until it is where it began (Blink's
/// `kAnimationDuration`).
const STEPS: u32 = 20;

/// One bar's animation.
#[derive(Debug, Clone, Copy)]
struct Bar {
    /// When it was first painted.
    started: Instant,
    /// How many times it has moved since.
    steps: u32,
    in_viewport: bool,
}

impl Bar {
    /// How many times it is to have moved at `now`.
    fn steps_at(&self, now: Instant) -> u32 {
        let elapsed = now.saturating_duration_since(self.started);
        u32::try_from(elapsed.as_millis().div_euclid(INTERVAL.as_millis())).unwrap_or(u32::MAX)
    }

    /// When it moves next. Never, past what an instant can be.
    fn due(&self) -> Option<Instant> {
        let after = INTERVAL.checked_mul(self.steps.checked_add(1)?)?;
        self.started.checked_add(after)
    }
}

/// A local root's bars, those painted last.
#[derive(Debug, Default)]
pub(crate) struct ProgressBars {
    hidden: bool,
    bars: NodeIdHashMap<Bar>,
}

impl ProgressBars {
    /// How far `node`'s animation is: 0 for one not painted yet.
    pub(crate) fn progress(&self, node: NodeId) -> f64 {
        self.bars
            .get(&node)
            .map_or(0.0, |bar| f64::from(bar.steps % STEPS) / f64::from(STEPS))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    /// The local root is shown, or not (hidden or throttled).
    pub(crate) fn set_visible(&mut self, visible: bool) {
        self.hidden = !visible;
    }

    /// When the first of them moves next: `None` while none is seen.
    pub(crate) fn next_due(&self) -> Option<Instant> {
        if self.hidden {
            return None;
        }
        self.bars
            .values()
            .filter(|bar| bar.in_viewport)
            .filter_map(Bar::due)
            .min()
    }

    /// Takes the bars `artifact` painted, and which of them are in
    /// `viewport`: a new one starts at `now`.
    pub(crate) fn sync_painted_artifact(
        &mut self,
        artifact: &paint::PaintArtifact,
        pre: &paint::PrePaint,
        viewport_scroll: PointF,
        viewport: RectF,
        now: Instant,
    ) {
        let before = std::mem::take(&mut self.bars);
        if !artifact.has_animated_progress_bars {
            return;
        }
        for chunk in &artifact.chunks {
            let items = artifact.items.get(chunk.items.clone()).unwrap_or_default();
            for item in items {
                let Some(node) = item
                    .client
                    .filter(|_| item.kind == paint::DisplayItemKind::AnimatedProgressBar)
                else {
                    continue;
                };
                let (started, steps) = before
                    .get(&node)
                    .map_or((now, 0), |bar| (bar.started, bar.steps));
                let bar = self.bars.entry(node).or_insert(Bar {
                    started,
                    steps,
                    in_viewport: false,
                });
                bar.in_viewport = bar.in_viewport
                    || item_intersects_viewport(
                        item.visual_rect,
                        &chunk.state,
                        pre,
                        viewport_scroll,
                        viewport,
                    );
            }
        }
    }

    /// Moves those seen to where they are at `now`: which moved, to be
    /// painted again.
    pub(crate) fn advance(&mut self, now: Instant) -> Vec<NodeId> {
        if self.hidden {
            return Vec::new();
        }
        let mut moved = Vec::new();
        for (&node, bar) in &mut self.bars {
            let steps = bar.steps_at(now);
            if bar.in_viewport && steps != bar.steps {
                bar.steps = steps;
                moved.push(node);
            }
        }
        moved
    }
}
