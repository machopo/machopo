//! Text in views, laid out with `text` apart from Blink's (Chromium's
//! `gfx::RenderText`, which Views uses): the fonts, a label on one line,
//! and glyph runs as paint ops. A tree has one [`TextContexts`], which its
//! views borrow to measure and paint; whatever else draws next to the tree
//! can borrow it too ([`crate::ViewTree::text`]).

use std::sync::Arc;

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RectF};
use text::{
    Attributes, BaseDirection, FamilyId, FontContext, FontFamily, FontWeight, GenericFamily,
    ScaledMetrics, ShapeContext, ShapeStyle, ShapedLine, selected_font_metrics, shape_line,
};

/// Style options for a single-line UI label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelStyle {
    pub size: f32,
    pub bold: bool,
    pub rtl: bool,
}

impl LabelStyle {
    pub const fn new(size: f32) -> Self {
        Self {
            size,
            bold: false,
            rtl: false,
        }
    }

    pub const fn bold(mut self, bold: bool) -> Self {
        self.bold = bold;
        self
    }

    pub const fn rtl(mut self, rtl: bool) -> Self {
        self.rtl = rtl;
        self
    }
}

/// A shaped single line of UI text ready for measurement and painting
/// (Chromium's `gfx::RenderText` single-line output).
#[derive(Debug, Clone)]
pub struct TextLine {
    pub(crate) shaped: ShapedLine,
    /// Quantized line metrics (whole CSS pixels, matching Blink/Skia UI text).
    ascent: f32,
    descent: f32,
    leading: f32,
}

impl TextLine {
    fn from_shaped(shaped: ShapedLine, fallback: ScaledMetrics) -> Self {
        let (ascent, descent, leading) = if shaped.runs.is_empty() {
            (
                fallback.ascent.round(),
                fallback.descent.round(),
                fallback.leading.round(),
            )
        } else {
            (
                shaped.ascent.round(),
                shaped.descent.round(),
                shaped.leading.round(),
            )
        };
        Self {
            shaped,
            ascent,
            descent,
            leading,
        }
    }

    /// Total visual width of the line in CSS px.
    #[inline]
    pub fn width(&self) -> f32 {
        self.shaped.width
    }

    /// Total quantized height of the line in CSS px.
    #[inline]
    pub fn height(&self) -> f32 {
        self.ascent + self.descent + self.leading
    }

    /// Baseline Y offset from the top of the line box in CSS px.
    #[inline]
    pub fn baseline(&self) -> f32 {
        self.ascent + (self.leading * 0.5).floor()
    }
}

/// What text is laid out with: the fonts, the shaping cache, and the resolved
/// UI font stack (`system-ui`, `sans-serif`). Making a `FontContext` scans the
/// system's fonts again (`SystemFonts::find`) and keeps its own copy of every
/// font it loads, so a tree makes one and lends it.
pub struct TextContexts {
    pub(crate) fonts: FontContext,
    pub(crate) shaper: ShapeContext,
    ui_families: Vec<FamilyId>,
}

impl TextContexts {
    /// `test_fonts`: built-in test fonts with every generic family mapped to
    /// Lato, matching the renderer's test fonts so tests measure the same
    /// everywhere. Otherwise the system's fonts.
    pub fn new(test_fonts: bool) -> Self {
        let mut fonts = if test_fonts {
            FontContext::new_test_fonts()
        } else {
            FontContext::new_system()
        };
        let ui_families = fonts.resolve_families_direct(&[
            FontFamily::Generic(GenericFamily::SystemUi),
            FontFamily::Generic(GenericFamily::SansSerif),
        ]);
        Self {
            fonts,
            shaper: ShapeContext::new(),
            ui_families,
        }
    }

    /// `text` on one line, `size` CSS px.
    pub fn label(&mut self, text: &str, size: f32) -> TextLine {
        self.label_styled(text, LabelStyle::new(size))
    }

    /// `text` on one line with `style` (size, weight, base direction).
    pub fn label_styled(&mut self, text: &str, style: LabelStyle) -> TextLine {
        let weight = if style.bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let direction = if style.rtl {
            BaseDirection::Rtl
        } else {
            BaseDirection::Ltr
        };
        let shape_style = ShapeStyle {
            font_weight: weight,
            ..ShapeStyle::new(&self.ui_families, style.size)
        };
        let shaped = shape_line(
            &mut self.fonts,
            &mut self.shaper,
            text,
            direction,
            &shape_style,
            1.0,
        );
        let fallback = if shaped.runs.is_empty() {
            self.fallback_metrics(style.size, weight)
        } else {
            ScaledMetrics::default()
        };
        TextLine::from_shaped(shaped, fallback)
    }

    /// Computes fallback metrics for an empty line from the primary UI font.
    fn fallback_metrics(&mut self, size: f32, weight: FontWeight) -> ScaledMetrics {
        let attrs = Attributes {
            weight,
            ..Attributes::default()
        };
        self.fonts
            .first_available_font(&self.ui_families, attrs)
            .map(|face| selected_font_metrics(&face, size, &[]))
            .unwrap_or(ScaledMetrics {
                ascent: size * 0.8,
                descent: size * 0.2,
                ..ScaledMetrics::default()
            })
    }
}

/// Draws `line`'s glyphs with its top left at `origin`, in `color`.
pub fn paint_glyphs(list: &mut DisplayItemList, line: &TextLine, origin: PointF, color: Color) {
    let baseline = origin.y + line.baseline();
    let gfx_runs = line.shaped.to_gfx_runs(baseline, true, true);
    for (line_run, gfx_run) in line.shaped.runs.iter().zip(gfx_runs) {
        let size = gfx_run.size;
        let x = origin.x + line_run.x;
        let bounds = RectF::new(
            x - size,
            baseline - line_run.metrics.ascent - size / 2.0,
            line_run.advance + 2.0 * size,
            line_run.metrics.ascent + line_run.metrics.descent + size,
        );
        let positions: Arc<[PointF]> = gfx_run
            .positions
            .iter()
            .map(|p| PointF::new(origin.x + p.x, p.y))
            .collect();
        list.push(
            PaintOp::DrawGlyphs {
                font: gfx_run.font,
                size,
                glyphs: gfx_run.glyphs.into(),
                positions,
                rotations: Arc::default(),
                flags: PaintFlags::fill(color),
                embolden: gfx_run.embolden,
                skew: gfx_run.skew,
                variations: gfx_run.variations,
                bounds,
            },
            Some(bounds),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_style_applies_bold_rtl_and_paint_origin() {
        let mut ctx = TextContexts::new(true);
        let regular = ctx.label_styled("Hello", LabelStyle::new(14.0));
        let bold = ctx.label_styled("Hello", LabelStyle::new(14.0).bold(true));
        let rtl = ctx.label_styled("Hello", LabelStyle::new(14.0).rtl(true));

        assert!(!regular.shaped.is_rtl_paragraph());
        assert!(rtl.shaped.is_rtl_paragraph());

        let mut reg_list = DisplayItemList::new();
        paint_glyphs(&mut reg_list, &regular, PointF::new(0.0, 0.0), Color::BLACK);
        let mut bold_list = DisplayItemList::new();
        paint_glyphs(&mut bold_list, &bold, PointF::new(25.0, 10.0), Color::BLACK);

        let reg_op = reg_list.ops().iter().find_map(|op| match op {
            PaintOp::DrawGlyphs {
                embolden,
                positions,
                ..
            } => Some((*embolden, positions[0])),
            _ => None,
        });
        let bold_op = bold_list.ops().iter().find_map(|op| match op {
            PaintOp::DrawGlyphs {
                embolden,
                positions,
                ..
            } => Some((*embolden, positions[0])),
            _ => None,
        });

        let (reg_bold, reg_pos) = reg_op.expect("regular glyphs");
        let (is_bold, bold_pos) = bold_op.expect("bold glyphs");
        assert!(!reg_bold);
        assert!(is_bold);
        assert!((bold_pos.x - (reg_pos.x + 25.0)).abs() < 1e-3);
        assert!((bold_pos.y - (reg_pos.y + 10.0)).abs() < 1e-3);
    }
}
