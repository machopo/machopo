//! `mix-blend-mode` and `background-blend-mode` (compositing 1): what they
//! are to raster, and a box's background layers mixed with one another.

use std::sync::Arc;

use compositor_paint::{BlendMode, DisplayItemList, LayerFlags, PaintOp};
use gfx::{NodeId, RectF};

use crate::layerize::enclosing_snap;
use crate::{DisplayItemKind, Drawing, Painter, PropertyTreeState};

/// `mode` as raster has it (Blink's `ToSkBlendMode`).
pub(crate) fn blend_mode(mode: computed_style::BlendMode) -> BlendMode {
    use computed_style::BlendMode as Css;
    match mode {
        Css::Normal => BlendMode::SrcOver,
        Css::Multiply => BlendMode::Multiply,
        Css::Screen => BlendMode::Screen,
        Css::Overlay => BlendMode::Overlay,
        Css::Darken => BlendMode::Darken,
        Css::Lighten => BlendMode::Lighten,
        Css::ColorDodge => BlendMode::ColorDodge,
        Css::ColorBurn => BlendMode::ColorBurn,
        Css::HardLight => BlendMode::HardLight,
        Css::SoftLight => BlendMode::SoftLight,
        Css::Difference => BlendMode::Difference,
        Css::Exclusion => BlendMode::Exclusion,
        Css::Hue => BlendMode::Hue,
        Css::Saturation => BlendMode::Saturation,
        Css::Color => BlendMode::Color,
        Css::Luminosity => BlendMode::Luminosity,
        Css::PlusLighter => BlendMode::Plus,
    }
}

/// What a background layer, or the color under them, draws of a background
/// whose layers are mixed.
#[derive(Clone)]
pub(crate) struct Fill {
    pub(crate) state: PropertyTreeState,
    pub(crate) kind: DisplayItemKind,
    pub(crate) op: PaintOp,
    pub(crate) rect: RectF,
    /// How it is mixed with those under it: the bottom one's is no matter.
    pub(crate) blend_mode: BlendMode,
}

impl Painter<'_> {
    pub(crate) fn background_fill(&mut self, client: Option<NodeId>, fill: Fill) {
        let drawing = Drawing {
            client,
            kind: fill.kind,
            visual_rect: fill.rect,
            op: fill.op,
        };
        self.push(fill.state, drawing);
    }

    /// The background `fills` of `client`, the bottom one first: mixed with
    /// one another and not with what is under the box (compositing 1), so one
    /// item, a group of its own (Blink's `BoxPainterBase::PaintFillLayers`,
    /// which draws them in a layer). One in another state than the one under
    /// it, which scrolls otherwise, isn't mixed with that.
    pub(crate) fn mixed_background(&mut self, client: Option<NodeId>, fills: Vec<Fill>) {
        let dsf = self.pre.device_scale_factor;
        for group in fills.chunk_by(|a, b| (a.state, a.kind) == (b.state, b.kind)) {
            let [bottom, others @ ..] = group else {
                continue;
            };
            if others.iter().all(|f| f.blend_mode == BlendMode::SrcOver) {
                for fill in group {
                    self.background_fill(client, fill.clone());
                }
                continue;
            }
            let reached = others.iter().fold(bottom.rect, |all, f| all.union(&f.rect));
            let within = enclosing_snap(reached, dsf);
            let fill = Fill {
                op: mixed(bottom, others, within),
                rect: within,
                ..bottom.clone()
            };
            self.background_fill(client, fill);
        }
    }
}

/// `bottom` and `others` over it in one op, `within` what they reach: a layer
/// they are mixed in, `bottom` with nothing.
fn mixed(bottom: &Fill, others: &[Fill], within: RectF) -> PaintOp {
    let mut record = DisplayItemList::record();
    record.push(
        PaintOp::Translate {
            dx: -within.x,
            dy: -within.y,
        },
        None,
    );
    record.push(
        PaintOp::SaveLayerAlpha {
            bounds: Some(within),
            alpha: 1.0,
        },
        None,
    );
    record.push(bottom.op.clone(), Some(bottom.rect));
    for Fill {
        op,
        rect,
        blend_mode,
        ..
    } in others
    {
        if let PaintOp::DrawRecord { .. } = op {
            // One cut to the text, which has no flags of its own.
            let flags = LayerFlags {
                blend_mode: *blend_mode,
                ..LayerFlags::default()
            };
            let bounds = Some(*rect);
            record.push(PaintOp::SaveLayer { bounds, flags }, None);
            record.push(op.clone(), Some(*rect));
            record.push(PaintOp::Restore, None);
        } else {
            record.push(with_blend_mode(op.clone(), *blend_mode), Some(*rect));
        }
    }
    record.push(PaintOp::Restore, None);
    record.finalize();
    PaintOp::DrawRecord {
        record: Arc::new(record),
        size: within.size(),
        dst: within,
    }
}

/// `op`, a filled area, mixed with what is under it.
pub(crate) fn with_blend_mode(mut op: PaintOp, blend_mode: BlendMode) -> PaintOp {
    if let PaintOp::DrawRect { flags, .. } | PaintOp::DrawRRect { flags, .. } = &mut op {
        flags.blend_mode = blend_mode;
    }
    op
}
