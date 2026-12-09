//! Debug builds' check that what paint records for a box is in the box's
//! ink (layout's `BoxFragment::ink`), which tells whether any of it, or of
//! what paint walks into from it, can show: each item, as far as the clips
//! between it and the box let it show, give or take what snapping to device
//! pixels adds.

use gfx::{PointF, RectF, Transform};
use layout::BoxFragment;

use crate::property_trees::TransformNodeId;
use crate::{DisplayItem, DisplayItemKind, FragmentProperties, PrePaint, PropertyTreeState};

/// How far past a box's ink, in device pixels, paint may draw what it
/// records for it: it snaps edges and widths to them after layout placed
/// them in CSS px. A box's edge moves to the nearest, half a pixel; an
/// outline's rect and offset each do, and its width rounds up to a whole
/// pixel; a decoration's line takes three roundings of its offset (the
/// ascent's, the gap's, `text-underline-offset`'s) and its thickness's.
const SNAP_SLACK: f32 = 3.0;

/// The box the items recorded now are for: its ink grown by the slack,
/// where it is painted (in its state's transform's space), and its state.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Owner {
    ink: RectF,
    state: PropertyTreeState,
    node: Option<gfx::NodeId>,
}

#[derive(Debug, Default)]
pub(crate) struct InkCheck {
    owner: Option<Owner>,
    /// Each transform node's matrix to the root: worked out once a paint,
    /// for its first item checked.
    to_root: Option<Vec<Transform>>,
}

impl InkCheck {
    /// Makes `fragment`, painted at `properties`, the box the items
    /// recorded next are for; the one before, to put back
    /// (`Self::restore`).
    pub(crate) fn own(
        &mut self,
        pre: &PrePaint,
        fragment: &BoxFragment,
        properties: &FragmentProperties,
    ) -> Option<Owner> {
        let (at, ink) = (properties.offset, fragment.ink);
        let slack = SNAP_SLACK / pre.device_scale_factor;
        self.owner.replace(Owner {
            ink: RectF::new(
                at.x + ink.x - slack,
                at.y + ink.y - slack,
                ink.width + 2.0 * slack,
                ink.height + 2.0 * slack,
            ),
            state: properties.local,
            node: fragment.node,
        })
    }

    pub(crate) fn restore(&mut self, owner: Option<Owner>) {
        self.owner = owner;
    }

    /// Panics unless `item`, recorded under `state`, is in its box's ink as
    /// far as the clips between them let it show. Not a caret, drawn where
    /// the selection puts it, which layout doesn't know: in an empty
    /// editable element it is as tall as a line would be, past the element
    /// if that is shorter. Nor what draws nothing (an empty visual rect: a
    /// run of a zero width space, a `<line>`'s fill), to which a rotation
    /// would give an area.
    pub(crate) fn check(&mut self, pre: &PrePaint, state: PropertyTreeState, item: &DisplayItem) {
        let Some(owner) = self.owner else {
            return;
        };
        if item.kind == DisplayItemKind::Caret || item.visual_rect.is_empty() {
            return;
        }
        let trees = &pre.trees;
        let to_root = self.to_root.get_or_insert_with(|| trees.to_root());
        let place = |transform: TransformNodeId, rect: RectF| bounds(&to_root[transform.0], rect);
        let mut shown = place(state.transform, item.visual_rect);
        // The clips inside the box's: its own overflow clip, a child
        // frame's, an `<svg>`'s viewport, a replaced element's content box.
        let mut clip = state.clip;
        while clip != owner.state.clip {
            let node = &trees.clip[clip.0];
            // A rounded or transformed clip, or a path's, by the rect
            // around it.
            if let Some(rect) = node.rect {
                shown = shown.intersect(&place(node.transform, rect));
            }
            let Some(parent) = node.parent else {
                panic!(
                    "{:?} of {:?} recorded for box {:?} is under a clip outside the box's",
                    item.kind, item.client, owner.node
                );
            };
            clip = parent;
        }
        if shown.is_empty() {
            return;
        }
        let ink = place(owner.state.transform, owner.ink);
        assert!(
            shown.x >= ink.x
                && shown.y >= ink.y
                && shown.right() <= ink.right()
                && shown.bottom() <= ink.bottom(),
            "{:?} of {:?} recorded for box {:?} at {shown:?} (visual rect {:?}) is outside its \
             ink, {ink:?} with what snapping may add",
            item.kind,
            item.client,
            owner.node,
            item.visual_rect,
        );
    }
}

/// The smallest rect around `rect` mapped by `matrix`.
fn bounds(matrix: &Transform, rect: RectF) -> RectF {
    let corners = [
        PointF::new(rect.x, rect.y),
        PointF::new(rect.right(), rect.y),
        PointF::new(rect.right(), rect.bottom()),
        PointF::new(rect.x, rect.bottom()),
    ]
    .map(|p| matrix.map_point(p));
    let (mut x0, mut y0) = (f32::INFINITY, f32::INFINITY);
    let (mut x1, mut y1) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for p in corners {
        (x0, x1) = (x0.min(p.x), x1.max(p.x));
        (y0, y1) = (y0.min(p.y), y1.max(p.y));
    }
    RectF::new(x0, y0, x1 - x0, y1 - y0)
}
