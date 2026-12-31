//! `mask` (css-masking 1): what an element is masked with, painted after
//! all that is in it, in an effect of its own that keeps of that only what
//! is where the mask is (Blink's `PaintPhase::kMask`,
//! `BoxPainterBase::PaintMaskImages`).

use std::sync::Arc;

use compositor_paint::{BlendMode, DisplayItemList, ImageFilter, LayerFlags, PaintFlags, PaintOp};
use computed_style::{
    BackgroundBox, BackgroundClip, BackgroundImage, CompositingOperator, MaskLayer, MaskMode,
};
use gfx::{Color, RRectF, RectF};
use layout::{BoxFragment, BoxRole};

use crate::background_attachment::own_geometry;
use crate::layerize::{enclosing_snap, painted_rect};
use crate::text_clip::BackgroundText;
use crate::{
    BoxGeometry, DisplayItemKind, Drawing, FragmentProperties, ItemScope, Painter,
    PropertyTreeState, background, image_fill,
};

/// The alpha of each color its luminance (css-masking 1's coefficients;
/// Skia's `SkLumaColorFilter`).
const LUMINANCE_TO_ALPHA: [f32; 20] = [
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.2126, 0.7152, 0.0722, 0.0, 0.0,
];

/// A mask layer as it is put on those below it.
struct Composited {
    blend_mode: BlendMode,
    luminance: bool,
    /// What it draws, and where; nothing for an image that failed: a
    /// transparent one.
    drawn: Option<(PaintOp, RectF)>,
}

/// How a layer is put on those below it (Blink's `ToSkBlendMode` of a
/// `CompositingOperator`).
fn blend_mode(operator: CompositingOperator) -> BlendMode {
    use CompositingOperator::*;
    match operator {
        Add | SourceOver => BlendMode::SrcOver,
        Subtract | SourceOut => BlendMode::SrcOut,
        Intersect | SourceIn => BlendMode::SrcIn,
        Exclude | CompositingOperator::Xor => BlendMode::Xor,
        Clear => BlendMode::Clear,
        Copy => BlendMode::Src,
        SourceAtop => BlendMode::SrcATop,
        DestinationOver => BlendMode::DstOver,
        DestinationIn => BlendMode::DstIn,
        DestinationOut => BlendMode::DstOut,
        DestinationAtop => BlendMode::DstATop,
        PlusLighter => BlendMode::Plus,
    }
}

impl Painter<'_> {
    /// The mask of `root`, whose stacking context's items are those from
    /// `start` on, and the canvas's before them if it is the root element,
    /// which has that in its group. It is an item even when nothing of it is
    /// drawn (its images failed), which hides all it masks; there is none if
    /// nothing was painted to mask.
    pub(crate) fn mask(&mut self, root: &BoxFragment, start: usize) {
        let properties = self.pre.properties(root);
        let Some(effect) = properties.mask else {
            return;
        };
        let start = match root.role {
            BoxRole::RootElement => self.canvas_start,
            _ => start,
        };
        if self.artifact.items.len() == start {
            return;
        }
        let state = PropertyTreeState {
            effect,
            ..properties.local
        };
        let (op, visual_rect) = self.mask_op(root, &properties, start).unwrap_or((
            PaintOp::DrawRect {
                rect: RectF::default(),
                flags: PaintFlags::fill(Color::TRANSPARENT),
            },
            RectF::default(),
        ));
        self.scope = ItemScope::of(root);
        let drawing = Drawing {
            client: root.node,
            kind: DisplayItemKind::Mask,
            visual_rect,
            op,
        };
        self.push(state, drawing);
    }

    /// The mask's layers put together, as one op.
    fn mask_op(
        &mut self,
        root: &BoxFragment,
        properties: &FragmentProperties,
        start: usize,
    ) -> Option<(PaintOp, RectF)> {
        let geometry = own_geometry(root, properties.offset);
        let layers = root.style.mask_layers();
        let bottom = layers.len().checked_sub(1)?;
        let mut composited = Vec::with_capacity(layers.len());
        for (index, layer) in layers.iter().enumerate().rev() {
            // Blink passes over a layer with no image, whatever its
            // operator would do to those below it.
            if layer.fill.image == BackgroundImage::None {
                continue;
            }
            composited.push(Composited {
                // There is nothing under the bottom one.
                blend_mode: if index == bottom {
                    BlendMode::SrcOver
                } else {
                    blend_mode(layer.composite)
                },
                luminance: layer.mode == MaskMode::Luminance,
                drawn: self.mask_layer(root, properties, &geometry, layer, start),
            });
        }
        let drawn = composited.iter().filter_map(|layer| layer.drawn.as_ref());
        let reached = drawn.map(|(_, rect)| *rect).reduce(|a, b| a.union(&b))?;
        if let [layer] = &composited[..]
            && layer.blend_mode == BlendMode::SrcOver
            && !layer.luminance
        {
            return layer.drawn.clone();
        }
        // A device pixel more, for the edge of a layer that clears what is
        // under it not to be the edge of that.
        let dsf = self.pre.device_scale_factor;
        let within = enclosing_snap(reached.inset(-1.0 / dsf), dsf);
        let mut record = DisplayItemList::record();
        record.push(
            PaintOp::Translate {
                dx: -within.x,
                dy: -within.y,
            },
            None,
        );
        for layer in composited {
            // A layer of its own for all but `add`, as it is what is
            // outside the image that the others may clear.
            let grouped = layer.luminance || layer.blend_mode != BlendMode::SrcOver;
            if grouped {
                let image_filter = layer
                    .luminance
                    .then_some(ImageFilter::ColorMatrix(LUMINANCE_TO_ALPHA));
                record.push(
                    PaintOp::SaveLayer {
                        bounds: Some(within),
                        flags: LayerFlags {
                            blend_mode: layer.blend_mode,
                            image_filter,
                            ..LayerFlags::default()
                        },
                    },
                    None,
                );
            }
            if let Some((op, rect)) = layer.drawn {
                // The luminance is times the alpha: that of the image on
                // black.
                if layer.luminance {
                    let flags = PaintFlags::fill(Color::BLACK);
                    record.push(PaintOp::DrawRect { rect, flags }, Some(rect));
                }
                record.push(op, Some(rect));
            }
            if grouped {
                record.push(PaintOp::Restore, None);
            }
        }
        record.finalize();
        let op = PaintOp::DrawRecord {
            record: Arc::new(record),
            size: within.size(),
            dst: within,
        };
        Some((op, within))
    }

    /// What one layer draws, where its clip lets it: placed and tiled as a
    /// background is.
    fn mask_layer(
        &mut self,
        root: &BoxFragment,
        properties: &FragmentProperties,
        geometry: &BoxGeometry,
        layer: &MaskLayer,
        start: usize,
    ) -> Option<(PaintOp, RectF)> {
        let dsf = self.pre.device_scale_factor;
        let area = match layer.fill.clip {
            // All that was painted: it goes on past the box.
            _ if layer.no_clip => RRectF::from_rect(self.painted_since(properties, start)),
            BackgroundClip::Box(clip) => geometry.rrect(clip, dsf),
            BackgroundClip::Text => geometry.rrect(BackgroundBox::BorderBox, dsf),
        };
        let drawn = background::layer_paint(
            &root.style,
            &layer.fill,
            self.images,
            root.node,
            area.rect,
            geometry.rect(layer.fill.origin, dsf),
            dsf,
        )
        .and_then(|paint| image_fill(area, paint))?;
        if layer.fill.clip != BackgroundClip::Text {
            return Some(drawn);
        }
        let text = BackgroundText::Box {
            fragment: root,
            at: properties.offset,
        };
        self.clipped_to_text(&[drawn], area.rect, text)
    }

    /// Where the items from `start` on are, in the space of the box at
    /// `properties`.
    fn painted_since(&self, properties: &FragmentProperties, start: usize) -> RectF {
        let chunks = &self.artifact.chunks;
        let first = chunks.partition_point(|chunk| chunk.items.end <= start);
        let PropertyTreeState {
            transform, clip, ..
        } = properties.local;
        let trees = &self.pre.trees;
        let painted = painted_rect(&self.artifact, trees, first..chunks.len(), transform, clip);
        enclosing_snap(painted, self.pre.device_scale_factor)
    }
}
