//! Layers that come in and go out over some frames instead of being there or
//! not ([`View::layer_transition`]): moved, scaled and faded as they are, with
//! nothing in them painted again (what Chromium's windows do with
//! `wm::AnimateOnChildWindowVisibilityChanged`).
//!
//! The view itself is there or not at once. What goes out is only what it
//! drew last, kept until it has gone: it isn't hit, and has no focus.
//!
//! [`View::layer_transition`]: crate::View::layer_transition

use std::sync::Arc;

use compositor_paint::DisplayItemList;
use gfx::PointF;

use crate::animation::{Animated, AnimationMode, AnimationStep, Motion};
use crate::id::AnyViewId;
use crate::tree::LayerPlace;

/// How a view's layer comes in when the view is shown, and goes out when it
/// isn't anymore.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerTransition {
    pub enter: LayerAway,
    pub exit: LayerAway,
    /// What stays where it is as the layer is scaled, in the view's
    /// coordinates.
    pub scale_origin: PointF,
}

/// What of a layer is otherwise while its view isn't shown, and how it goes
/// from there to how it is drawn while it is, or back. What is `None` doesn't
/// change.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LayerAway {
    /// How far right of its place, CSS px.
    pub x: Option<(f32, Motion)>,
    /// How large, of its size.
    pub scale: Option<(f32, Motion)>,
    pub opacity: Option<(f32, Motion)>,
}

/// How a layer is drawn now: on its way in, or out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerEffect {
    /// Whose transition it is. The layers of one are drawn as one: a view's
    /// and those of what scrolls in it.
    pub view: AnyViewId,
    /// How far right of its place, CSS px.
    pub x: f32,
    /// How large, about [`Self::scale_origin`].
    pub scale: f32,
    /// In the tree's coordinates.
    pub scale_origin: PointF,
    /// From 0 to 1.
    pub opacity: f32,
}

/// A layer as the last frame drew it.
pub(crate) type DrawnLayer = (LayerPlace, Arc<DisplayItemList>);

/// A view with a transition, from when it is first drawn until its layer has
/// gone out.
pub(crate) struct Transition {
    pub view: AnyViewId,
    how: LayerTransition,
    /// Where its layer is laid out, in the tree's coordinates.
    origin: PointF,
    x: Animated,
    scale: Animated,
    opacity: Animated,
    /// The view isn't shown: its layers as they were last drawn, on their way
    /// out.
    pub leaving: Option<Vec<DrawnLayer>>,
}

/// One of a transition's values, what it is while the view is shown, and what
/// it is otherwise.
type Value<'a> = (&'a mut Animated, f32, Option<(f32, Motion)>);

impl Transition {
    /// Of `view`, whose layer is at `origin` in the tree: as it is while it
    /// is shown.
    pub fn new(view: AnyViewId, how: LayerTransition, origin: PointF) -> Self {
        Self {
            view,
            how,
            origin,
            x: Animated::new(0.0),
            scale: Animated::new(1.0),
            opacity: Animated::new(1.0),
            leaving: None,
        }
    }

    /// Each value, with what `away` has it be.
    fn values(&mut self, away: LayerAway) -> [Value<'_>; 3] {
        [
            (&mut self.x, 0.0, away.x),
            (&mut self.scale, 1.0, away.scale),
            (&mut self.opacity, 1.0, away.opacity),
        ]
    }

    /// The view is still shown, as `how` and at `origin` now.
    pub fn stay(&mut self, how: LayerTransition, origin: PointF) {
        self.how = how;
        self.origin = origin;
    }

    /// The view is shown, and wasn't: in from where it comes from.
    pub fn enter(&mut self, mode: AnimationMode) {
        for (value, shown, away) in self.values(self.how.enter) {
            if let Some((away, motion)) = away {
                value.snap_to(away);
                value.go_to(shown, motion, mode);
            }
        }
    }

    /// The view is shown again before its layer had gone: in from where that
    /// is now.
    pub fn come_back(&mut self, mode: AnimationMode) {
        self.leaving = None;
        let LayerTransition { enter, exit, .. } = self.how;
        for (value, shown, away) in self.values(LayerAway {
            x: enter.x.or(exit.x),
            scale: enter.scale.or(exit.scale),
            opacity: enter.opacity.or(exit.opacity),
        }) {
            if let Some((_, motion)) = away {
                value.go_to(shown, motion, mode);
            }
        }
    }

    /// The view isn't shown anymore: what it drew last, `layers`, goes out.
    /// What of it the exit doesn't change goes on to how it is while shown.
    pub fn leave(&mut self, layers: Vec<DrawnLayer>, mode: AnimationMode) {
        self.leaving = Some(layers);
        for (value, _, away) in self.values(self.how.exit) {
            if let Some((away, motion)) = away {
                value.go_to(away, motion, mode);
            }
        }
    }

    pub fn step(&mut self, step: AnimationStep) {
        self.x.advance(step);
        self.scale.advance(step);
        self.opacity.advance(step);
    }

    pub fn is_running(&self) -> bool {
        self.x.is_running() || self.scale.is_running() || self.opacity.is_running()
    }

    /// Whether the layer has gone: nothing its exit changes is still on its
    /// way.
    pub fn has_left(&mut self) -> bool {
        self.leaving.is_some()
            && self
                .values(self.how.exit)
                .into_iter()
                .all(|(value, _, away)| away.is_none() || !value.is_running())
    }

    /// How the layer is drawn, if not as it is laid out.
    pub fn effect(&self) -> Option<LayerEffect> {
        let (x, scale, opacity) = (self.x.value(), self.scale.value(), self.opacity.value());
        let as_laid_out = (x, scale, opacity) == (0.0, 1.0, 1.0);
        (self.is_running() || !as_laid_out).then(|| LayerEffect {
            view: self.view,
            x,
            // A spring that bounces goes past what it goes to.
            scale: scale.max(0.0),
            scale_origin: PointF::new(
                self.origin.x + self.how.scale_origin.x,
                self.origin.y + self.how.scale_origin.y,
            ),
            opacity: opacity.clamp(0.0, 1.0),
        })
    }

    /// Where what is drawn at `point` is laid out, the view's top left laid
    /// out at `origin`, both in the same coordinates; `None`: the layer is
    /// drawn with no size.
    pub fn to_layout(&self, point: PointF, origin: PointF) -> Option<PointF> {
        let (x, scale) = (self.x.value(), self.scale.value());
        let about = PointF::new(
            origin.x + self.how.scale_origin.x,
            origin.y + self.how.scale_origin.y,
        );
        (scale > 0.0).then(|| {
            PointF::new(
                (point.x - x - about.x) / scale + about.x,
                (point.y - about.y) / scale + about.y,
            )
        })
    }
}
