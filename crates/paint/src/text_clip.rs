//! Backgrounds clipped to the text (`background-clip: text`): drawn where
//! the text is, as Blink does, which paints the box's contents again in
//! black (`PaintPhase::kTextClip`) into a mask over the background
//! (`BoxPainterBase::PaintFillLayerTextFillBox`). The mask is of layout's
//! places: what is in the box is in it where it would be with nothing
//! scrolled or transformed, and whatever clips or fades it.

use std::sync::Arc;

use compositor_paint::{BlendMode, DisplayItemList, LayerFlags, PaintOp};
use computed_style::{AppliedTextDecoration, Content, PseudoId};
use gfx::{Color, PointF, RectF};
use layout::{BoxFragment, InlineBoxFragment, LineFragment, TextFragment};

use crate::{Painter, decoration_ops, decoration_place, snap, stroke_ops, text_decoration};

/// What a background clipped to the text shows in.
#[derive(Clone, Copy)]
pub(crate) enum BackgroundText<'a> {
    /// It isn't clipped: the canvas's, painted all over it whatever the
    /// element it is from says.
    Canvas,
    /// The text in a box, its border box at `at`.
    Box {
        fragment: &'a BoxFragment,
        at: PointF,
    },
    /// The text in an inline element's part on `line`, of `fragment` at
    /// `at`.
    InlineBox {
        fragment: &'a BoxFragment,
        line: &'a LineFragment,
        inline_box: &'a InlineBoxFragment,
        at: PointF,
    },
}

impl BackgroundText<'_> {
    pub(crate) fn clips(&self) -> bool {
        !matches!(self, Self::Canvas)
    }
}

impl Painter<'_> {
    /// `drawn` (a background layer's color and image, which fill `area` or
    /// a part of it), where `text` is, as one op: a layer of its own, for
    /// the mask to keep a part of it and not of what is under it. `None`
    /// if there is nothing to draw, or no text to draw it in.
    pub(crate) fn clipped_to_text(
        &mut self,
        drawn: &[(PaintOp, RectF)],
        area: RectF,
        text: BackgroundText<'_>,
    ) -> Option<(PaintOp, RectF)> {
        if drawn.is_empty() {
            return None;
        }
        let mut mask = Vec::new();
        match text {
            BackgroundText::Canvas => return None,
            BackgroundText::Box { fragment, at } => self.mask_box(fragment, at, area, &mut mask),
            BackgroundText::InlineBox {
                fragment,
                line,
                inline_box,
                at,
            } => {
                let contents = inline_box.contents.as_deref()?;
                for run in contents.runs.iter().filter_map(|&run| line.runs.get(run)) {
                    self.mask_run(run, at, area, &mut mask);
                }
                for atomic in line.atomic_inlines.iter().filter(|atomic| !atomic.hidden) {
                    if contents.atomics.contains(&atomic.child) {
                        self.mask_child(fragment, atomic.child, at, area, &mut mask);
                    }
                }
            }
        }
        let reached = mask
            .iter()
            .map(|(_, bounds)| *bounds)
            .reduce(|a, b| a.union(&b))?;
        // The layers are only as big as the text, not the box, which is
        // often much wider; a device pixel more, as raster moves a glyph
        // by less than one.
        let dsf = self.pre.device_scale_factor;
        let within = snap(reached.inset(-1.0 / dsf), dsf).intersect(&area);
        if within.is_empty() {
            return None;
        }
        let mut record = DisplayItemList::record();
        let layer = |blend_mode| PaintOp::SaveLayer {
            bounds: Some(within),
            flags: LayerFlags {
                blend_mode,
                ..LayerFlags::default()
            },
        };
        record.push(
            PaintOp::Translate {
                dx: -within.x,
                dy: -within.y,
            },
            None,
        );
        record.push(layer(BlendMode::SrcOver), None);
        for (op, bounds) in drawn {
            record.push(op.clone(), Some(*bounds));
        }
        record.push(layer(BlendMode::DstIn), None);
        for (op, bounds) in mask {
            record.push(op, Some(bounds));
        }
        record.push(PaintOp::Restore, None);
        record.push(PaintOp::Restore, None);
        record.finalize();
        let op = PaintOp::DrawRecord {
            record: Arc::new(record),
            size: within.size(),
            dst: within,
        };
        Some((op, within))
    }

    /// Adds the text in `fragment`, its border box at `at`, to `mask`, as
    /// far as it is in `area`: its lines', and its children's, stacked or
    /// not (Blink walks its fragments, not its paint layers). A box with
    /// lines leaves out the out-of-flow boxes laid out against it, which
    /// aren't on them; one that skips its contents, all.
    fn mask_box(
        &mut self,
        fragment: &BoxFragment,
        at: PointF,
        area: RectF,
        mask: &mut Vec<(PaintOp, RectF)>,
    ) {
        if fragment.hidden || fragment.style.skips_contents() {
            return;
        }
        for line in fragment.lines.iter().filter(|line| !line.hidden) {
            for run in &line.runs {
                self.mask_run(run, at, area, mask);
            }
            for atomic in line.atomic_inlines.iter().filter(|atomic| !atomic.hidden) {
                self.mask_child(fragment, atomic.child, at, area, mask);
            }
        }
        for (index, child) in fragment.children.iter().enumerate() {
            if fragment.lines.is_empty() || child.fragment.floating {
                self.mask_child(fragment, index, at, area, mask);
            }
        }
    }

    fn mask_child(
        &mut self,
        fragment: &BoxFragment,
        child: usize,
        at: PointF,
        area: RectF,
        mask: &mut Vec<(PaintOp, RectF)>,
    ) {
        if let Some(child) = fragment.children.get(child) {
            let at = PointF::new(at.x + child.offset.x, at.y + child.offset.y);
            self.mask_box(&child.fragment, at, area, mask);
        }
    }

    /// Adds `run`, on a line of a box at `origin`, as `text_run` draws it,
    /// but in black, whatever its colors (often transparent, for the
    /// background to be seen), and without its shadows.
    fn mask_run(
        &mut self,
        run: &TextFragment,
        origin: PointF,
        area: RectF,
        mask: &mut Vec<(PaintOp, RectF)>,
    ) {
        let style = run.style();
        // Blink draws a marker that is a symbol as a shape, not as text.
        let symbol = run.pseudo == Some(PseudoId::Marker)
            && style.rare.content == Content::Normal
            && style.rare_inherited.list_style_type.is_symbol();
        if !style.is_visible() || symbol {
            return;
        }
        let Some(glyphs) = self.glyph_ops(run, origin, Color::BLACK) else {
            return;
        };
        let stroke = stroke_ops(run, &glyphs, Color::BLACK);
        let dsf = self.pre.device_scale_factor;
        let place = decoration_place(run, origin, dsf);
        let decorations: Vec<AppliedTextDecoration> = style
            .rare_inherited
            .applied_text_decorations
            .iter()
            .map(|decoration| AppliedTextDecoration {
                color: Color::BLACK,
                ..decoration.clone()
            })
            .collect();
        let lines: Vec<(PaintOp, RectF)> = [
            text_decoration::Line::Under,
            text_decoration::Line::Over,
            text_decoration::Line::Through,
        ]
        .into_iter()
        .flat_map(|line| decoration_ops(run, &decorations, line, &place, dsf, self.glyph_ink))
        .collect();
        mask.extend(
            glyphs
                .into_iter()
                .chain(stroke)
                .chain(lines)
                .filter(|(_, bounds)| !bounds.intersect(&area).is_empty()),
        );
    }
}
