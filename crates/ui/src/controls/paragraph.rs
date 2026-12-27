//! Text over as many lines as it takes ([`Paragraph`]).

use compositor_paint::DisplayItemList;
use gfx::{PointF, SizeF};
use taffy::{AvailableSpace, Size};

use super::{ControlColor, ControlTheme};
use crate::element::Component;
use crate::text::{LabelStyle, TextContexts, TextLine};
use crate::view::{App, CreateCtx, EventCtx, MeasureCtx, PaintCtx, View};

/// How high a line is at least, of its font's size: lines of text that
/// follow one another want more room than a label by itself.
const LINE_HEIGHT: f32 = 1.4;

/// Text broken into lines as wide as it is (Views' `Label` with
/// `SetMultiLine` and `SetAllowCharacterBreak`), and as tall as they are:
/// where a line may break, and within a word too long for one. A `\n` ends
/// a line. Each such stretch starts at the side its first letters are read
/// from (`ALIGN_TO_HEAD`). It isn't hit.
#[derive(Debug)]
pub struct Paragraph {
    props: ParagraphProps,
    /// The lines, and the width they are broken for: kept from measuring,
    /// for painting.
    lines: Option<(f32, Vec<TextLine>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParagraphProps {
    pub text: String,
    /// CSS px.
    pub font_size: f32,
    pub bold: bool,
}

impl Paragraph {
    /// Breaks the text into lines `width` wide, if it isn't.
    fn break_lines(&mut self, text: &mut TextContexts, width: f32) {
        if self.lines.as_ref().is_none_or(|(kept, _)| *kept != width) {
            let style = LabelStyle::new(self.props.font_size).bold(self.props.bold);
            self.lines = Some((width, text.lines(&self.props.text, style, width)));
        }
    }

    fn lines(&self) -> &[TextLine] {
        self.lines.as_ref().map_or(&[], |(_, lines)| lines)
    }

    /// How high `line` is, with the room around it.
    fn line_height(&self, line: &TextLine) -> f32 {
        line.height()
            .max((self.props.font_size * LINE_HEIGHT).round())
    }
}

impl<A: App<Theme: ControlTheme>> Component<A> for Paragraph {
    type Props = ParagraphProps;

    fn create(props: &ParagraphProps, _: &mut CreateCtx<'_, A>) -> Self {
        Self {
            props: props.clone(),
            lines: None,
        }
    }

    fn set_props(&mut self, props: &ParagraphProps, ctx: &mut EventCtx<'_, A>) {
        self.props = props.clone();
        self.lines = None;
        ctx.request_layout();
    }
}

impl<A: App<Theme: ControlTheme>> View<A> for Paragraph {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    /// As wide as what is around it lets it be; on one line for each `\n`
    /// where nothing says how wide that is.
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, A>,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> SizeF {
        let width = known.width.unwrap_or(match available.width {
            AvailableSpace::Definite(width) => width,
            AvailableSpace::MinContent | AvailableSpace::MaxContent => f32::INFINITY,
        });
        self.break_lines(ctx.text(), width);
        let lines = self.lines();
        let widest = lines.iter().map(TextLine::width).fold(0.0, f32::max);
        let height = lines.iter().map(|line| self.line_height(line)).sum();
        SizeF::new(widest.ceil(), height)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let width = ctx.size().width;
        let (text, theme) = ctx.text_and_theme();
        self.break_lines(text, width);
        let color = theme.control_color(ControlColor::Text);
        let mut top = 0.0;
        for line in self.lines() {
            let height = self.line_height(line);
            let left = if line.is_rtl() {
                (width - line.width()).round()
            } else {
                0.0
            };
            let middle = ((height - line.height()) / 2.0).round();
            crate::text::paint_glyphs(list, line, PointF::new(left, top + middle), color);
            top += height;
        }
    }
}

#[cfg(test)]
mod tests {
    use compositor_paint::PaintOp;
    use gfx::Color;
    use taffy::Style;

    use super::super::tests::{TestApp, column, glyph_colors, ops, shade, tree_of};
    use super::*;
    use crate::{Element, ViewTree};

    const SIZE: f32 = 13.0;

    fn props(text: &str) -> ParagraphProps {
        ParagraphProps {
            text: text.to_owned(),
            font_size: SIZE,
            bold: false,
        }
    }

    fn element(props: ParagraphProps) -> Element<TestApp> {
        Element::new::<Paragraph>(props)
            .name("paragraph")
            .style(Style {
                flex_shrink: 0.0,
                ..Style::default()
            })
    }

    /// A paragraph in a column 100 wide.
    fn paragraph(text: &str) -> ViewTree<TestApp> {
        tree_of(column(vec![element(props(text))]))
    }

    fn size(tree: &mut ViewTree<TestApp>) -> SizeF {
        tree.layout();
        let id = tree.find::<Paragraph>("paragraph").unwrap();
        tree.bounds(id).unwrap().size()
    }

    /// What `lines` draw, each at its left and top, in `color`.
    fn drawn(
        tree: &mut ViewTree<TestApp>,
        lines: &[(&str, f32, f32)],
        color: Color,
    ) -> Vec<PaintOp> {
        let mut list = DisplayItemList::default();
        for &(line, x, y) in lines {
            let line = tree.text().label(line, SIZE);
            crate::text::paint_glyphs(&mut list, &line, PointF::new(x, y), color);
        }
        list.ops().to_vec()
    }

    #[test]
    fn it_is_as_tall_as_its_lines_and_draws_them_one_under_the_other() {
        let mut tree = paragraph("One");
        let one = size(&mut tree);
        // The column stretches it.
        assert_eq!(one, SizeF::new(100.0, 18.0));

        let text = "Do you want to delete this?";
        tree.describe(column(vec![element(props(text))]));
        let lines = tree.text().lines(text, LabelStyle::new(SIZE), 100.0);
        assert_eq!(lines.len(), 2, "the test's text takes two lines");
        assert_eq!(size(&mut tree), SizeF::new(100.0, 36.0));
        // Each in the middle of the height it takes.
        let middle = ((18.0 - lines[0].height()) / 2.0).round();
        assert!(middle > 0.0, "the test's lines have no room around them");
        let ops = ops(&mut tree);
        let color = shade(ControlColor::Text);
        assert_eq!(glyph_colors(&ops), [color; 2]);
        let wanted = [
            ("Do you want to", 0.0, middle),
            ("delete this?", 0.0, 18.0 + middle),
        ];
        let glyphs: Vec<PaintOp> = ops
            .into_iter()
            .filter(|op| matches!(op, PaintOp::DrawGlyphs { .. }))
            .collect();
        assert_eq!(glyphs, drawn(&mut tree, &wanted, color));
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn a_line_read_from_the_right_starts_there() {
        let mut tree = paragraph("שלום\nHello");
        let ops = ops(&mut tree);
        let firsts: Vec<f32> = ops
            .iter()
            .filter_map(|op| match op {
                PaintOp::DrawGlyphs { positions, .. } => Some(positions[0].x),
                _ => None,
            })
            .collect();
        let width = tree.text().label("שלום", SIZE).width();
        assert_eq!(firsts, [(100.0 - width).round(), 0.0]);
    }

    #[test]
    fn its_own_width_is_its_widest_lines() {
        let mut tree = tree_of(column(vec![
            Element::new::<Paragraph>(props("Hello\nHi"))
                .name("paragraph")
                .style(Style {
                    align_self: Some(taffy::AlignItems::START),
                    ..Style::default()
                }),
        ]));
        let widest = tree.text().label("Hello", SIZE).width();
        assert!(tree.text().label("Hi", SIZE).width() < widest);
        assert_eq!(size(&mut tree), SizeF::new(widest.ceil(), 36.0));
    }

    #[test]
    fn another_width_breaks_it_again() {
        let text = "Do you want to delete this?";
        let mut tree = paragraph(text);
        assert_eq!(size(&mut tree).height, 36.0);
        let wide = |width: f32| {
            column(vec![element(props(text)).style(Style {
                size: taffy::Size {
                    width: taffy::prelude::length(width),
                    height: taffy::prelude::auto(),
                },
                ..Style::default()
            })])
        };
        for (width, lines) in [(200.0, 1), (100.0, 2)] {
            tree.describe(wide(width));
            assert_eq!(size(&mut tree), SizeF::new(width, 18.0 * lines as f32));
            assert_eq!(glyph_colors(&ops(&mut tree)).len(), lines, "{width} wide");
        }
    }

    #[test]
    fn other_props_break_and_draw_it_again() {
        let text = "Do you want to delete this?";
        let mut tree = paragraph(text);
        let plain = ops(&mut tree);
        tree.describe(column(vec![element(props(text))]));
        assert!(tree.paint().is_none());
        for other in [
            props("Delete?"),
            ParagraphProps {
                bold: true,
                ..props(text)
            },
            ParagraphProps {
                font_size: 20.0,
                ..props(text)
            },
        ] {
            let what = format!("{other:?}");
            tree.describe(column(vec![element(other)]));
            assert_ne!(ops(&mut tree), plain, "{what}");
            assert_eq!(tree.stale_views(), [], "{what}");
            tree.describe(column(vec![element(props(text))]));
            assert_eq!(ops(&mut tree), plain, "{what}");
        }
    }

    #[test]
    fn it_isnt_hit() {
        let mut tree = paragraph("One");
        tree.layout();
        assert_eq!(tree.hit_test(PointF::new(5.0, 5.0)), None);
    }
}
