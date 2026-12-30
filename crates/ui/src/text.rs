//! Text in views, laid out with `text` apart from Blink's (Chromium's
//! `gfx::RenderText`, which Views uses): the fonts, a label on one line,
//! text broken into lines, and glyph runs as paint ops. A tree has one [`TextContexts`], which its
//! views borrow to measure and paint; whatever else draws next to the tree
//! can borrow it too ([`crate::ViewTree::text`]).

use std::sync::Arc;

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RectF};
use text::{
    AnalysisOptions, Analyzer, Attributes, BaseDirection, FamilyId, FontContext, FontFamily,
    FontWeight, GenericFamily, ScaledMetrics, ShapeContext, ShapeStyle, ShapedLine, TextAnalysis,
    selected_font_metrics, shape_line,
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

    /// Whether it is read from its right end.
    #[inline]
    pub fn is_rtl(&self) -> bool {
        self.shaped.is_rtl_paragraph()
    }
}

/// What text is laid out with: the fonts, the shaping cache, and the resolved
/// UI font stack (`system-ui`, `sans-serif`). Making a `FontContext` scans the
/// system's fonts again (`SystemFonts::find`) and keeps its own copy of every
/// font it loads, so a tree makes one and lends it.
pub struct TextContexts {
    pub(crate) fonts: FontContext,
    pub(crate) shaper: ShapeContext,
    /// Where lines may break.
    analyzer: Analyzer,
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
        let ui_families = ui_families(&mut fonts, None);
        Self {
            fonts,
            shaper: ShapeContext::new(),
            analyzer: Analyzer::new(),
            ui_families,
        }
    }

    /// Text is read in `language` (a BCP 47 tag) from now on: Chinese
    /// characters are drawn as that language writes them, in the system's font
    /// for it, which has its other letters too.
    pub fn set_language(&mut self, language: &str) {
        self.ui_families = ui_families(&mut self.fonts, Some(language));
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

    /// `text` over as many lines as it takes, none wider than `width` CSS px
    /// but for a single letter that is. A `\n` ends a line. Each such stretch
    /// goes the way its first letters say, whatever `style` does.
    ///
    /// Tries each place a line may break on the line before it, so it is for
    /// what a person reads, not for a page's worth of text.
    pub fn lines(&mut self, text: &str, style: LabelStyle, width: f32) -> Vec<TextLine> {
        let mut lines = Vec::new();
        for stretch in text.split('\n') {
            let options = AnalysisOptions {
                base_direction: BaseDirection::Auto,
                ..AnalysisOptions::default()
            };
            let analysis = self.analyzer.analyze(stretch, options);
            let style = style.rtl(analysis.paragraph_level % 2 == 1);
            let whole = self.label_styled(stretch, style);
            if whole.width() <= width {
                lines.push(whole);
                continue;
            }
            let mut start = 0;
            while start < stretch.len() {
                let (end, line) = self.first_line(stretch, &analysis, start, style, width);
                lines.push(line);
                start = end;
            }
        }
        lines
    }

    /// The line that starts at byte `start` of `text`, and where it ends:
    /// before the last word that fits `width`, or in the first if that
    /// alone doesn't.
    fn first_line(
        &mut self,
        text: &str,
        analysis: &TextAnalysis,
        start: usize,
        style: LabelStyle,
        width: f32,
    ) -> (usize, TextLine) {
        let ends = |ends_at: fn(&TextAnalysis, usize) -> bool| {
            text[start..]
                .char_indices()
                .skip(1)
                .map(move |(at, _)| start.saturating_add(at))
                .filter(move |&at| ends_at(analysis, at))
                .chain([text.len()])
        };
        let mut fits = |end: usize| {
            // The spaces a line ends in take no room.
            let line = self.label_styled(text[start..end].trim_end_matches(' '), style);
            (line.width() <= width).then_some((end, line))
        };
        let words = ends(|analysis, at| analysis.flags(at).is_line_break_opportunity());
        if let Some(line) = words.map_while(&mut fits).last() {
            return line;
        }
        let mut letters = ends(TextAnalysis::starts_grapheme);
        let first = letters.next().unwrap_or(text.len());
        letters
            .map_while(&mut fits)
            .last()
            .unwrap_or_else(|| (first, self.label_styled(&text[start..first], style)))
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

/// The fonts of UI text in `language`, the first that has a letter to draw it.
/// The UI's own is the first in each language, so that Latin letters look
/// alike; the language's is before `sans-serif`, which has Chinese characters
/// on some systems, in one language's shapes.
fn ui_families(fonts: &mut FontContext, language: Option<&str>) -> Vec<FamilyId> {
    let generic = |family| FontFamily::Generic(family);
    let mut families = fonts.resolve_families_direct(&[generic(GenericFamily::SystemUi)]);
    let sans_serif = fonts.resolve_families_direct(&[generic(GenericFamily::SansSerif)]);
    if families.is_empty() {
        families.clone_from(&sans_serif);
    }
    let han_language = language.and_then(gfx::HanLanguage::of);
    families.extend(han_language.and_then(|language| fonts.system_han_font(language)));
    families.extend(sans_serif);
    let mut seen = Vec::new();
    families.retain(|family| {
        let new = !seen.contains(family);
        seen.push(*family);
        new
    });
    families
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

    /// Each run of `line`: its font and its glyphs.
    fn drawn(line: &TextLine) -> Vec<(gfx::FontData, Vec<u32>)> {
        let mut list = DisplayItemList::new();
        paint_glyphs(&mut list, line, PointF::default(), Color::BLACK);
        list.ops()
            .iter()
            .filter_map(|op| match op {
                PaintOp::DrawGlyphs { font, glyphs, .. } => {
                    Some((font.clone(), glyphs.iter().map(|&id| id.into()).collect()))
                }
                _ => None,
            })
            .collect()
    }

    /// They keep a site's name from changing which way its sentence is read,
    /// and are in every sentence with one.
    #[test]
    fn the_marks_around_a_name_take_no_room_and_draw_nothing() {
        for test_fonts in [true, false] {
            let mut ctx = TextContexts::new(test_fonts);
            let blank = drawn(&ctx.label(" ", 14.0)).swap_remove(0).1;
            let plain = ctx.label("a.example", 14.0);
            let marked = ctx.label("\u{2068}a.example\u{2069}", 14.0);
            assert_eq!(marked.width(), plain.width());
            assert_eq!(marked.height(), plain.height());
            let seen = |line: &TextLine| {
                let glyphs = drawn(line).into_iter().flat_map(|(_, glyphs)| glyphs);
                glyphs.filter(|id| *id != blank[0]).collect::<Vec<_>>()
            };
            assert_eq!(seen(&marked), seen(&plain), "test fonts: {test_fonts}");
        }
    }

    /// In the system's fonts for each, where it has them. (Linux's fonts for
    /// any text may have Chinese characters too.)
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn chinese_characters_are_drawn_as_the_language_writes_them() {
        let mut found = Vec::new();
        for (language, other_letters) in [
            ("zh-TW", "ㄅ"),
            ("zh-CN", "这"),
            ("ja-JP", "いタ"),
            ("ko", "한"),
        ] {
            let mut ctx = TextContexts::new(false);
            let latin = drawn(&ctx.label("a", 14.0));
            ctx.set_language(language);
            assert_eq!(drawn(&ctx.label("a", 14.0)), latin, "{language}");
            let written_as = gfx::HanLanguage::of(language).expect("has the characters");
            let Some(family) = ctx.fonts.system_han_font(written_as) else {
                continue;
            };
            let name = ctx.fonts.collection.family_name(family).unwrap();
            found.push(name.to_owned());
            // Its other letters are from the same font: side by side, two
            // fonts' look like two sizes.
            for text in ["直", other_letters] {
                let line = drawn(&ctx.label(text, 14.0));
                let all = std::mem::replace(&mut ctx.ui_families, vec![family]);
                assert_eq!(drawn(&ctx.label(text, 14.0)), line, "{language}: {text}");
                ctx.ui_families = all;
            }
        }
        if cfg!(windows) && found.len() == 4 {
            found.sort_unstable();
            found.dedup();
            assert_eq!(found.len(), 4, "each has its own: {found:?}");
        }
    }

    #[test]
    fn a_language_adds_a_font_of_its_own_if_any() {
        let mut ctx = TextContexts::new(false);
        let system_ui = [FontFamily::Generic(GenericFamily::SystemUi)];
        let system_ui = ctx.fonts.resolve_families_direct(&system_ui);
        let families = ctx.ui_families.clone();
        for language in ["ja", "en-US", "zh-CN", "de", "ar", "", "not a language"] {
            ctx.set_language(language);
            // The UI's own first, in each.
            assert!(ctx.ui_families.starts_with(&system_ui), "{language:?}");
            if !["ja", "zh-CN"].contains(&language) {
                assert_eq!(ctx.ui_families, families, "{language:?}");
            }
        }
    }

    #[test]
    fn a_language_changes_nothing_with_the_test_fonts() {
        let mut ctx = TextContexts::new(true);
        let families = ctx.ui_families.clone();
        for language in ["ja", "zh-TW", "en-US", "", "not a language"] {
            ctx.set_language(language);
            assert_eq!(ctx.ui_families, families, "{language:?}");
        }
    }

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

    /// What each of the lines `text` is broken into has in it.
    fn broken(ctx: &mut TextContexts, text: &str, width: f32) -> Vec<String> {
        ctx.lines(text, LabelStyle::new(14.0), width)
            .iter()
            .map(|line| line.shaped.text().to_owned())
            .collect()
    }

    #[test]
    fn text_is_broken_between_words_as_late_as_fits() {
        let mut ctx = TextContexts::new(true);
        let text = "one two three four";
        let mut width = |text: &str| ctx.label(text, 14.0).width();
        let (two, three, all) = (width("one two"), width("one two three"), width(text));
        assert_eq!(broken(&mut ctx, text, all), [text]);
        assert_eq!(broken(&mut ctx, text, all - 0.5), ["one two three", "four"]);
        assert_eq!(broken(&mut ctx, text, three), ["one two three", "four"]);
        assert_eq!(
            broken(&mut ctx, text, three - 0.5),
            ["one two", "three four"]
        );
        // The space it is broken at takes no room.
        assert_eq!(broken(&mut ctx, text, two)[0], "one two");
        // Those it starts with do, and stay.
        assert_eq!(broken(&mut ctx, "  one", all), ["  one"]);
    }

    #[test]
    fn a_newline_ends_a_line_and_two_leave_an_empty_one() {
        let mut ctx = TextContexts::new(true);
        assert_eq!(broken(&mut ctx, "a\n\nb\n", 100.0), ["a", "", "b", ""]);
        assert_eq!(broken(&mut ctx, "", 100.0), [""]);
        let empty = &ctx.lines("", LabelStyle::new(14.0), 100.0)[0];
        assert!(empty.height() > 0.0);
    }

    #[test]
    fn a_word_too_long_is_broken_between_letters_seen_whole() {
        let mut ctx = TextContexts::new(true);
        let three = ctx.label("www", 14.0).width();
        assert_eq!(broken(&mut ctx, "wwwwwww", three), ["www", "www", "w"]);
        // After the words before it, not with them.
        assert_eq!(broken(&mut ctx, "a wwwww", three), ["a", "www", "ww"]);
        // Not between a letter and its accent; and nothing narrower than a
        // letter.
        let accented = "e\u{301}e\u{301}";
        assert_eq!(broken(&mut ctx, accented, 1.0), ["e\u{301}", "e\u{301}"]);
        assert_eq!(broken(&mut ctx, "ww", 0.0), ["w", "w"]);
    }

    #[test]
    fn letters_that_are_words_are_broken_between_each_other() {
        let mut ctx = TextContexts::new(true);
        let two = ctx.label("刪除", 14.0).width();
        assert_eq!(broken(&mut ctx, "刪除檔案？", two), ["刪除", "檔", "案？"]);
    }

    #[test]
    fn each_stretch_goes_the_way_its_first_letters_do() {
        let mut ctx = TextContexts::new(true);
        let lines = ctx.lines("שלום a\nabc ש", LabelStyle::new(14.0).rtl(true), 200.0);
        let rtl: Vec<bool> = lines.iter().map(TextLine::is_rtl).collect();
        assert_eq!(rtl, [true, false]);
        // All of its lines do, whatever they start with.
        let word = ctx.label("abcde", 14.0).width();
        let lines = ctx.lines("שלום abcde", LabelStyle::new(14.0), word);
        let rtl: Vec<bool> = lines.iter().map(TextLine::is_rtl).collect();
        assert_eq!(rtl, [true, true]);
    }
}
