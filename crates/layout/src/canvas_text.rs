//! A canvas's text laid out for its 2D context (`fillText`, `strokeText`,
//! `measureText`): one line, never wrapped, in the context's font, which
//! way the context says, with its spacings and kerning; and its first
//! font's metrics, which `textBaseline` and `TextMetrics` go by (Blink's
//! `PlainTextPainter` with the context's `Font`, and its `FontMetrics`).

use computed_style::{CanvasTextStyle, Direction};
use gfx::{GlyphRun, RectF, ShapedText};
use text::{BaseDirection, FontWeight, FontWidth, ShapeStyle, shape_line};

use crate::font_features::{caps_features, kerning_feature, to_text_style};
use crate::text::TextContext;

/// `text` (already made one line: the context's text preparation) laid
/// out in `style`. The metrics are the first font's, the one a space is
/// laid out in (Blink's primary font), which text with no glyphs has too.
pub fn shape_canvas_text(cx: &mut TextContext, text: &str, style: &CanvasTextStyle) -> ShapedText {
    let (runs, width) = shape(cx, text, style);
    let metrics = shape_space_metrics(cx, style);
    ShapedText {
        runs,
        width,
        metrics,
        // The renderer adds it when asked (`TextContext::ink_bounds`).
        ink: RectF::default(),
    }
}

fn shape_space_metrics(cx: &mut TextContext, style: &CanvasTextStyle) -> gfx::FontMetrics {
    let fams = &style.font.family;
    cx.resolve_text(" ", [style.locale.as_deref()]);
    // Measuring the baseline strut space must not trigger web font downloads
    // for code points absent from the caller's actual canvas text.
    let prior_pending = cx.take_pending_web_fonts();
    let (fonts, shaper) = cx.contexts();
    let family_ids = fonts.resolve_family_stack(fams);
    let mut features = Vec::new();
    caps_features(style.font.variant_caps, &mut features);
    kerning_feature(style.kerning, &mut features);
    let shape_style = canvas_shape_style(style, &family_ids, &features);
    let dir = match style.direction {
        Direction::Ltr => BaseDirection::Ltr,
        Direction::Rtl => BaseDirection::Rtl,
    };
    let metrics = shape_line(fonts, shaper, " ", dir, &shape_style, 1.0).primary_gfx_metrics();
    fonts.set_pending_web_fonts(prior_pending);
    metrics
}

/// The runs and the line's width. No text is nothing.
fn shape(cx: &mut TextContext, text: &str, style: &CanvasTextStyle) -> (Vec<GlyphRun>, f32) {
    if text.is_empty() {
        return (Vec::new(), 0.0);
    }
    let fams = &style.font.family;
    cx.resolve_text(text, [style.locale.as_deref()]);
    let (fonts, shaper) = cx.contexts();
    let family_ids = fonts.resolve_family_stack(fams);
    let mut features = Vec::new();
    caps_features(style.font.variant_caps, &mut features);
    kerning_feature(style.kerning, &mut features);
    let shape_style = canvas_shape_style(style, &family_ids, &features);
    let dir = match style.direction {
        Direction::Ltr => BaseDirection::Ltr,
        Direction::Rtl => BaseDirection::Rtl,
    };
    let line = shape_line(fonts, shaper, text, dir, &shape_style, 1.0);
    let runs = line.to_gfx_runs(0.0, true, true);
    (runs, line.width)
}

fn canvas_shape_style<'a>(
    style: &'a CanvasTextStyle,
    family_ids: &'a [text::FamilyId],
    features: &'a [text::FontFeature],
) -> ShapeStyle<'a> {
    let font = &style.font;
    ShapeStyle {
        families: family_ids,
        font_size: font.size,
        font_weight: FontWeight::new(font.weight),
        font_width: FontWidth::from_ratio(font.stretch.percentage() / 100.0),
        font_style: to_text_style(font.style),
        features,
        variations: &[],
        language: style.locale.as_deref(),
        letter_spacing: style.letter_spacing,
        word_spacing: style.word_spacing,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use computed_style::{CanvasFont, FontFamily, FontKerning};

    use super::*;

    /// `family` at `size` px, laid out left to right, no spacing.
    fn style(family: &str, size: f32) -> CanvasTextStyle {
        CanvasTextStyle {
            font: CanvasFont {
                family: Arc::new([FontFamily::Named(family.into())]),
                size,
                ..CanvasFont::default()
            },
            direction: Direction::Ltr,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            kerning: FontKerning::Auto,
            locale: None,
        }
    }

    fn xs(text: &ShapedText) -> Vec<f32> {
        text.runs
            .iter()
            .flat_map(|run| run.positions.iter().map(|p| p.x))
            .collect()
    }

    #[test]
    fn text_is_laid_out_on_its_alphabetic_baseline_from_its_left_end() {
        let cx = &mut TextContext::new(true);
        let text = shape_canvas_text(cx, "XX", &style("Ahem", 20.0));
        assert_eq!(text.width, 40.0);
        assert_eq!(xs(&text), [0.0, 20.0]);
        assert!(text.runs[0].positions.iter().all(|p| p.y == 0.0));
        assert_eq!(text.runs[0].size, 20.0);
        // Ahem: 0.8em above the baseline, 0.2em below, no BASE.
        let m = text.metrics;
        assert_eq!((m.ascent, m.descent), (16.0, 4.0));
        assert_eq!((m.typo_ascent, m.typo_descent), (16.0, 4.0));
        assert_eq!((m.hanging, m.ideographic, m.alphabetic), (None, None, None));
        // No glyphs, the same metrics.
        let empty = shape_canvas_text(cx, "", &style("Ahem", 20.0));
        assert_eq!((empty.width, empty.runs.len()), (0.0, 0));
        assert_eq!(empty.metrics, m);
    }

    #[test]
    fn the_spacings_are_added() {
        let cx = &mut TextContext::new(true);
        let spaced = CanvasTextStyle {
            letter_spacing: 5.0,
            ..style("Ahem", 20.0)
        };
        let text = shape_canvas_text(cx, "XX", &spaced);
        assert_eq!(xs(&text), [0.0, 25.0]);
        assert_eq!(text.width, 50.0);
        let words = CanvasTextStyle {
            word_spacing: 7.0,
            ..style("Ahem", 10.0)
        };
        assert_eq!(shape_canvas_text(cx, "X X", &words).width, 37.0);
    }

    #[test]
    fn right_to_left_text_runs_from_the_right() {
        let cx = &mut TextContext::new(true);
        // An LTR word and a Hebrew letter: in an RTL paragraph the letter
        // comes first from the left.
        let mut glyphs = |direction| {
            let text = shape_canvas_text(
                cx,
                "XY\u{5d0}",
                &CanvasTextStyle {
                    direction,
                    ..style("Ahem", 10.0)
                },
            );
            let mut placed: Vec<(f32, u16)> = text
                .runs
                .iter()
                .flat_map(|run| {
                    run.positions
                        .iter()
                        .map(|p| p.x)
                        .zip(run.glyphs.iter().copied())
                })
                .collect();
            placed.sort_by(|a, b| a.0.total_cmp(&b.0));
            placed
                .into_iter()
                .map(|(_, glyph)| glyph)
                .collect::<Vec<_>>()
        };
        let ltr = glyphs(Direction::Ltr);
        let rtl = glyphs(Direction::Rtl);
        assert_eq!(rtl, [ltr[2], ltr[0], ltr[1]]);
    }

    #[test]
    fn kerning_can_be_turned_off() {
        let cx = &mut TextContext::new(true);
        // Lato (every generic family's test font) kerns "AV".
        let mut width = |kerning| {
            let style = CanvasTextStyle {
                kerning,
                font: CanvasFont {
                    size: 40.0,
                    ..CanvasFont::default()
                },
                ..style("Ahem", 40.0)
            };
            shape_canvas_text(cx, "AV", &style).width
        };
        let (kerned, normal, none) = (
            width(FontKerning::Auto),
            width(FontKerning::Normal),
            width(FontKerning::None),
        );
        assert_eq!(kerned, normal);
        assert!(none > kerned, "{none} vs {kerned}");
    }

    #[test]
    fn the_typo_lines_are_scaled_to_add_up_to_1em() {
        let cx = &mut TextContext::new(true);
        // Lato (every generic family's test font): OS/2's 1974 and 426 of
        // 2000 units, 1.2em in all; hhea's the same.
        let style = CanvasTextStyle {
            font: CanvasFont {
                size: 40.0,
                ..CanvasFont::default()
            },
            ..style("Ahem", 40.0)
        };
        let m = shape_canvas_text(cx, "A", &style).metrics;
        assert!((m.ascent - 39.48).abs() < 1e-4 && (m.descent - 8.52).abs() < 1e-4);
        // 40 × 1974 / 2400 = 32.9 and 7.1, each to 1/64 px.
        assert_eq!((m.typo_ascent, m.typo_descent), (32.90625, 7.09375));
    }

    #[test]
    fn the_base_tables_baselines_are_read() {
        // WPT's CanvasTest.ttf, whose BASE gives a hanging baseline at
        // 0.5em and an ideographic one at 0.125em, both above the
        // alphabetic one.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../third_party/wpt/fonts/CanvasTest.ttf"
        );
        let bytes = std::fs::read(path).expect("the WPT checkout's CanvasTest.ttf");
        let m = text::gfx_font_metrics(&bytes, 0, 50.0);
        assert_eq!(m.hanging, Some(25.0));
        assert_eq!(m.ideographic, Some(6.25));
        assert_eq!(m.alphabetic, Some(0.0));
    }
}
