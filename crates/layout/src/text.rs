//! Inline formatting contexts: collapsing white space, shaping with `text`,
//! line breaking with [`crate::inline`], and turning the lines into text and
//! inline box fragments.
//!
//! An inline element's start and end edges (margin, border, padding) are
//! first-class `OpenTag` / `CloseTag` items in [`crate::inline::PreparedItem`],
//! kept with the content next to them so the edges take room on the line
//! without changing its height. Each line then gets one `InlineBoxFragment`
//! per element on it, sliced at line breaks (`box-decoration-break: slice`).
//!
//! An atomic inline (an `inline-block`, an `<img>`) is a box of the box
//! tree, which lays it out when the lines are broken ([`AtomicInlines`]);
//! here it is a [`PreparedItem::Atomic`] of its margin box's size, on the
//! baseline.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use rustc_hash::{FxHashMap, FxHasher};

use computed_style::{
    ComputedStyle, Display, FontDescription, Hyphens, LengthPercentage, LengthPercentageOrAuto,
    LineHeight, OverflowWrap, Position, PseudoId, Sides, TextAlign, TextTransform, UnicodeBidi,
    WhiteSpaceCollapse, WordBreak,
};
use gfx::NodeId;
use gfx::{FontData, PointF, RectF, SizeF};
use icu_segmenter::WordSegmenter;
use taffy::AvailableSpace;
use text::{
    AnalysisOptions, Attributes, BaseDirection, FamilyId, FontContext, FontDataService,
    FontFeature, FontNames, FontWeight, FontWidth, LineBreakRule, RunSpacing, ScaledMetrics,
    ShapeContext, ShapeInput, ShapeStyle, ShapedText, SystemFonts, selected_font_metrics,
};

use crate::font_features::to_text_style;
use crate::fragment::{
    AtomicInline, InlineBoxFragment, LineEnd, LineEndAt, LineFragment, RunFont, SharedTextRun,
    TextCluster, TextEnd, TextFragment, TextGlyphs,
};
use crate::inline::{
    BREAK_TOLERANCE, BreakReason, FloatTrial, InlineBreakToken, InlineLayout, LaidOutGlyphRun,
    LaidOutItem, LaidOutLine, LineArgs, LineHeightSpec, LineMetrics, PreparedItem, SoftHyphens,
    SpanStyle, TabStops, TextStyles, VerticalAlign,
};

/// Fonts and shaping caches, one per renderer main thread.
pub struct TextContext {
    fonts: FontContext,
    shaper: ShapeContext,
    /// What the font descriptions in use resolve to among `fonts`.
    resolved: ResolvedFonts,
}

impl TextContext {
    /// `test_fonts`: only the built-in Ahem and Lato, with every generic
    /// family mapped to Lato, so text renders the same on every machine.
    /// Otherwise the system's fonts.
    pub fn new(test_fonts: bool) -> Self {
        if !test_fonts {
            return Self::with_system_fonts(SystemFonts::find());
        }
        Self::with_fonts(FontContext::new_test_fonts())
    }

    /// The system's fonts as `fonts` found them.
    pub fn with_system_fonts(fonts: SystemFonts) -> Self {
        Self::with_fonts(FontContext::with_system_fonts(fonts))
    }

    /// The system's fonts as the browser has them, `names` all it says of
    /// them to begin with: the rest is asked of `service` as text needs it.
    /// None of the system's fonts are found here.
    pub fn with_font_service(names: FontNames, service: Box<dyn FontDataService>) -> Self {
        Self::with_fonts(FontContext::with_font_service(names, service))
    }

    fn with_fonts(fonts: FontContext) -> Self {
        Self {
            fonts,
            shaper: ShapeContext::new(),
            resolved: ResolvedFonts::default(),
        }
    }

    /// The font family names looked up in the fonts since the last call
    /// (`BoxTreeUpdate`'s `font_family_names`).
    pub(crate) fn take_family_names(&mut self) -> usize {
        self.fonts.take_family_names()
    }

    /// Looks `families` up in the fonts, unless it has been, for a layout
    /// about to be built with it.
    pub(crate) fn resolve_families(&mut self, families: &[text::FontFamily]) {
        self.fonts.resolve_families(families);
    }

    /// `text` is about to be shaped: the fonts have what it falls back to.
    /// Only the browser's fonts need it: a collection of the system's own
    /// asks the system as it shapes.
    pub(crate) fn resolve_text(&mut self, text: &str) {
        self.fonts.resolve_text(text);
    }

    /// The number of `description`'s font among the resolved ones.
    fn font(&mut self, description: &Arc<FontDescription>) -> u32 {
        self.resolved.font(&mut self.fonts, description)
    }

    /// How many font descriptions were looked up among the fonts: one for
    /// all the spans, of whatever content, whose descriptions say the same,
    /// for tests.
    pub fn fonts_resolved_for_testing(&self) -> usize {
        self.resolved.resolved
    }

    /// How many font metrics were read from a font's tables (not answered
    /// from the ones kept) since the last call, for tests.
    pub fn take_font_metrics_read_for_testing(&mut self) -> usize {
        self.fonts.take_metrics_read()
    }

    /// How many layouts took the shaping of one alike (the shaper keeps what
    /// shaping a text gave), for tests.
    pub fn shapings_reused_for_testing(&self) -> usize {
        self.shaper.stats().layouts_reused
    }

    /// How many words were taken from those shaped before (the shaper keeps
    /// what shaping a word gave, with fonts that shape a word the same on
    /// its own), and how many were shaped and kept, for tests.
    pub fn words_reused_and_shaped_for_testing(&self) -> (usize, usize) {
        let stats = self.shaper.stats();
        (stats.words_reused, stats.words_shaped)
    }

    /// How many times two words were shaped again as one, as the font
    /// shapes a space together with the glyph beside it, for tests.
    pub fn words_joined_for_testing(&self) -> usize {
        self.shaper.stats().words_joined
    }

    /// How many texts had their line break opportunities looked up in a
    /// table (for characters up to U+017F and from U+2000 to U+203F, under
    /// the default rules), and how many of their words the table couldn't
    /// decide and were given to ICU4X, for tests.
    pub fn line_breaks_looked_up_for_testing(&self) -> (usize, usize) {
        let stats = self.shaper.stats();
        (stats.line_breaks_looked_up, stats.line_breaks_given)
    }

    /// Adds the fonts in `data` (a font file), for tests that need fonts
    /// with features or axes the built-in ones lack: the names of the
    /// families it holds, which `font-family` picks them by.
    pub fn register_fonts_for_testing(&mut self, data: Vec<u8>) -> Vec<String> {
        let families = self
            .fonts
            .register_fonts(text::Blob::new(Arc::new(data)), None);
        families
            .into_iter()
            .filter_map(|(id, _)| self.fonts.family_name(id).map(str::to_owned))
            .collect()
    }

    /// Its font and shaping contexts, for a layout of its own (a canvas's
    /// text).
    pub(crate) fn contexts(&mut self) -> (&mut FontContext, &mut ShapeContext) {
        (&mut self.fonts, &mut self.shaper)
    }
}

/// U+FFFC OBJECT REPLACEMENT CHARACTER: an atomic inline in the text.
const OBJECT_REPLACEMENT: char = '\u{FFFC}';

/// What a font description resolves to among the fonts: what the shaper
/// takes of it, and what a line measures its spans with.
#[derive(Debug, PartialEq)]
struct OwnedFont {
    families: Vec<FamilyId>,
    font_size: f32,
    font_weight: FontWeight,
    font_width: FontWidth,
    font_style: text::FontStyle,
    features: Vec<FontFeature>,
    variations: Vec<gfx::FontVariation>,
    /// The metrics of its first available font (CSS Fonts 4), which a
    /// line's strut and an inline box are measured with: `None` when none
    /// of its families has a font.
    metrics: Option<ScaledMetrics>,
}

impl OwnedFont {
    /// Looks `font` up among `fonts`.
    fn resolve(fonts: &mut FontContext, font: &FontDescription) -> Self {
        fonts.resolve_families(&font.family);
        let families = fonts.resolved_families(&font.family).to_vec();
        let font_weight = FontWeight::new(font.weight);
        let font_width = FontWidth::from_ratio(font.stretch / 100.0);
        let font_style = to_text_style(font.style);
        let variations = crate::font_features::variations(font);
        let attrs = Attributes {
            width: font_width,
            style: font_style,
            weight: font_weight,
        };
        let metrics = fonts
            .first_available_font(&families, attrs)
            .map(|first| selected_font_metrics(&first, font.size, &variations));
        Self {
            families,
            font_size: font.size,
            font_weight,
            font_width,
            font_style,
            features: crate::font_features::features(font),
            variations,
            metrics,
        }
    }

    fn as_shape_style(&self, letter_spacing: f32, word_spacing: f32) -> ShapeStyle<'_> {
        ShapeStyle {
            families: &self.families,
            font_size: self.font_size,
            font_weight: self.font_weight,
            font_width: self.font_width,
            font_style: self.font_style,
            features: &self.features,
            variations: &self.variations,
            language: None,
            letter_spacing,
            word_spacing,
        }
    }
}

/// The letter and word spacing `style` asks the shaper for.
fn spacing_of(style: &ComputedStyle) -> (f32, f32) {
    (
        style.rare_inherited.letter_spacing.unwrap_or(0.0),
        style.rare_inherited.word_spacing,
    )
}

/// How many font descriptions' fonts are kept: more than a page has in use
/// at a time. Past it they are all dropped, where none is being read.
const RESOLVED_FONTS: usize = 1024;

/// A font description and what it resolved to (Blink's `Font`: a
/// `FontDescription` with the `FontFallbackList` found for it).
struct ResolvedFont {
    description: Arc<FontDescription>,
    /// The [`FontContext::generation`] it was resolved in: the fonts have
    /// changed since in any other, and it is resolved again.
    generation: u64,
    /// The next one whose description has the same hash.
    next: Option<u32>,
    font: OwnedFont,
}

/// What the font descriptions in use resolve to, each found by what its
/// description says (Blink's `FontFallbackMap`, by `FontDescription`), so
/// that a span's font is looked up among the fonts once for every span of
/// every content that asks for the same. By what it says, not by which it
/// is: elements that set their fonts alike have a description each.
#[derive(Default)]
struct ResolvedFonts {
    fonts: Vec<ResolvedFont>,
    /// The first of `fonts` under each hash of a description.
    by_hash: FxHashMap<u64, u32>,
    /// The one asked for last. Spans that follow one another mostly share
    /// their description, and are told by where it is alone.
    last: u32,
    /// How many were looked up among the fonts, for tests.
    resolved: usize,
}

/// A hash of what mostly tells font descriptions apart; all of them is
/// compared.
fn hash_of(description: &FontDescription) -> u64 {
    let mut hasher = FxHasher::default();
    description.family.hash(&mut hasher);
    description.size.to_bits().hash(&mut hasher);
    description.weight.to_bits().hash(&mut hasher);
    description.stretch.to_bits().hash(&mut hasher);
    hasher.finish()
}

impl ResolvedFonts {
    /// The number of `description`'s font: good until [`Self::trim`].
    fn font(&mut self, fonts: &mut FontContext, description: &Arc<FontDescription>) -> u32 {
        let found = match self.fonts.get(self.last as usize) {
            Some(last) if Arc::ptr_eq(&last.description, description) => Some(self.last),
            _ => self.find(description),
        };
        let index = match found {
            Some(index) => {
                self.refresh(fonts, index, description);
                index
            }
            None => self.insert(fonts, description),
        };
        self.last = index;
        index
    }

    fn find(&self, description: &Arc<FontDescription>) -> Option<u32> {
        let mut at = self.by_hash.get(&hash_of(description)).copied();
        while let Some(index) = at {
            let kept = self.fonts.get(index as usize)?;
            if Arc::ptr_eq(&kept.description, description) || *kept.description == **description {
                return Some(index);
            }
            at = kept.next;
        }
        None
    }

    /// The one at `index` is asked for, as `description`'s: it is resolved
    /// again if the fonts have changed since it was.
    fn refresh(&mut self, fonts: &mut FontContext, index: u32, description: &FontDescription) {
        let Some(kept) = self.fonts.get_mut(index as usize) else {
            return;
        };
        if kept.generation == fonts.generation() {
            debug_assert_eq!(
                kept.font,
                OwnedFont::resolve(fonts, description),
                "the font kept for a description isn't what it resolves to"
            );
            return;
        }
        kept.font = OwnedFont::resolve(fonts, description);
        // Resolving may have loaded a family, which is a change of its own.
        kept.generation = fonts.generation();
        self.resolved = self.resolved.saturating_add(1);
    }

    fn insert(&mut self, fonts: &mut FontContext, description: &Arc<FontDescription>) -> u32 {
        let font = OwnedFont::resolve(fonts, description);
        self.resolved = self.resolved.saturating_add(1);
        // Dropped past `RESOLVED_FONTS` and those one content adds.
        let index = u32::try_from(self.fonts.len()).unwrap_or(u32::MAX);
        let next = self.by_hash.insert(hash_of(description), index);
        self.fonts.push(ResolvedFont {
            description: Arc::clone(description),
            generation: fonts.generation(),
            next,
            font,
        });
        index
    }

    fn get(&self, index: u32) -> &OwnedFont {
        &self.fonts[index as usize].font
    }

    /// Drops them all once there are too many. Called only where no number
    /// of one is held: before an inline content takes its spans'.
    fn trim(&mut self) {
        if self.fonts.len() > RESOLVED_FONTS {
            self.fonts.clear();
            self.by_hash.clear();
            self.last = 0;
        }
    }
}

/// A value for each character of a text, kept as one value while every
/// character so far has the same. Most texts are in one font under one
/// `word-break`: nothing is written for each of their characters, and the
/// shaper, given one style and no number for each character, reads none.
struct PerCharacter<T> {
    /// What every character has, while `each` is empty.
    all: Option<T>,
    /// How many characters there are.
    len: usize,
    /// Every character's, once two of them differ.
    each: Vec<T>,
    /// Every character's, whatever they are: what the above has to say.
    #[cfg(debug_assertions)]
    plain: Vec<T>,
}

impl<T: Copy + PartialEq + std::fmt::Debug> PerCharacter<T> {
    fn new() -> Self {
        Self {
            all: None,
            len: 0,
            each: Vec::new(),
            #[cfg(debug_assertions)]
            plain: Vec::new(),
        }
    }

    /// The next `count` characters have `value`.
    fn push(&mut self, value: T, count: usize) {
        if count == 0 {
            return;
        }
        #[cfg(debug_assertions)]
        self.plain.extend(std::iter::repeat_n(value, count));
        if self.each.is_empty() {
            match self.all {
                None => self.all = Some(value),
                Some(all) if all == value => {}
                // The first that differs: the ones before it are written.
                Some(all) => self.each.resize(self.len, all),
            }
        }
        if !self.each.is_empty() {
            self.each.extend(std::iter::repeat_n(value, count));
        }
        self.len = self.len.saturating_add(count);
        #[cfg(debug_assertions)]
        match self.all() {
            Some(all) => debug_assert!(self.plain.iter().all(|&value| value == all)),
            None => debug_assert_eq!(self.each, self.plain),
        }
    }

    /// What every character has, when they all have the same (and there is
    /// one).
    fn all(&self) -> Option<T> {
        if self.each.is_empty() { self.all } else { None }
    }

    /// Each character's, or nothing when they all have the same.
    fn each(&self) -> &[T] {
        &self.each
    }
}

/// How many of the shaping styles made last a run's is looked for among: a
/// few are in use at a time, and one made twice only makes the text one of
/// two styles.
const STYLES_LOOKED_AT: usize = 8;

/// The fonts of an inline content's spans and of the styles its text is
/// shaped in: each a number among the resolved fonts.
#[derive(Default)]
struct SpanFonts {
    /// Each span's font.
    spans: Vec<u32>,
    /// Each shaping style's font, letter spacing and word spacing.
    shape_styles: Vec<(u32, f32, f32)>,
}

impl SpanFonts {
    /// The next span is in `style`.
    fn push_span(&mut self, cx: &mut TextContext, style: &ComputedStyle) {
        self.spans.push(cx.font(&style.font));
    }

    /// The number of the shaping style of `style`: one made before when it
    /// is the same font with the same spacing (among the last few), so that
    /// a text whose runs are shaped alike has one style.
    fn push_shape_style(&mut self, cx: &mut TextContext, style: &ComputedStyle) -> u32 {
        let font = cx.font(&style.font);
        let (letter_spacing, word_spacing) = spacing_of(style);
        let from = self.shape_styles.len().saturating_sub(STYLES_LOOKED_AT);
        let made = self
            .shape_styles
            .iter()
            .skip(from)
            .position(|&(of, letter, word)| {
                of == font
                    && letter.to_bits() == letter_spacing.to_bits()
                    && word.to_bits() == word_spacing.to_bits()
            })
            .map(|at| from.saturating_add(at));
        let index = made.unwrap_or_else(|| {
            self.shape_styles.push((font, letter_spacing, word_spacing));
            self.shape_styles.len().saturating_sub(1)
        });
        // A shaping style per run at most: fewer than 2^32.
        u32::try_from(index).unwrap_or(u32::MAX)
    }

    fn shape_styles<'a>(&self, fonts: &'a ResolvedFonts) -> Vec<ShapeStyle<'a>> {
        self.shape_styles
            .iter()
            .map(|&(font, letter_spacing, word_spacing)| {
                fonts.get(font).as_shape_style(letter_spacing, word_spacing)
            })
            .collect()
    }

    /// Each span's font's metrics.
    fn metrics(&self, fonts: &ResolvedFonts) -> Vec<Option<ScaledMetrics>> {
        self.spans
            .iter()
            .map(|&font| fonts.get(font).metrics)
            .collect()
    }
}

impl SharedTextRun {
    /// What the fragments of a text in `style` share, which runs `runs` of
    /// `shaped` are of some of: each run's font as it is drawn in that
    /// style, and `metrics`, the style's (`InlineLayout::text_metrics`).
    pub(crate) fn new(
        shaped: &Arc<ShapedText>,
        runs: std::ops::Range<usize>,
        metrics: ScaledMetrics,
        text: Option<Arc<TextSource>>,
        style: &Arc<ComputedStyle>,
    ) -> Self {
        let font_size = style.font.size;
        let (underline_offset, underline_size, strikethrough_offset, strikethrough_size) =
            decoration_metrics(metrics, font_size);
        let first_run = runs.start.min(shaped.runs.len());
        let fonts = shaped.runs[first_run..runs.end.min(shaped.runs.len())]
            .iter()
            .map(|run| RunFont::new(shaped, run, style))
            .collect();
        Self {
            shaped: Arc::clone(shaped),
            text,
            first_run,
            fonts,
            font_size,
            ascent: metrics.ascent,
            descent: metrics.descent,
            underline_offset,
            underline_size,
            strikethrough_offset,
            strikethrough_size,
            style: Arc::clone(style),
        }
    }

    /// A space's advance in the font of shaped run `run_index`, one its
    /// text is in: the width of the box a selection over a line's end
    /// draws. Read from the font once for the lines that end in the run.
    fn space_advance(&self, run_index: usize, read: &mut usize) -> f32 {
        let Some(font) = self.font_of(run_index) else {
            return 0.0;
        };
        *font.space_advance.get_or_init(|| {
            *read = read.saturating_add(1);
            space_advance(&font.font, self.font_size)
        })
    }
}

impl RunFont {
    /// The font `run` of `shaped` is drawn in, in `style`: what the style
    /// asks for that the font isn't is synthesized.
    fn new(shaped: &ShapedText, run: &::text::ShapedRun, style: &ComputedStyle) -> Self {
        let font = &shaped.fonts[run.font_index];
        Self {
            font: font.to_gfx_font(),
            embolden: crate::font_features::embolden(
                &style.font,
                font.synthesis.embolden()
                    || ::text::needs_synthetic_bold(
                        style.font.weight,
                        font.blob.data(),
                        font.index,
                    ),
            ),
            skew: crate::font_features::skew(&style.font, font.synthesis.skew()),
            variations: crate::font_features::run_variations(run),
            space_advance: OnceLock::new(),
        }
    }
}

/// Decoration metrics from `metrics`, falling back to HarfBuzz's defaults
/// (`font_size / 18` thickness, `ascent / 2` strikethrough) when the font
/// omits them.
fn decoration_metrics(metrics: ScaledMetrics, font_size: f32) -> (f32, f32, f32, f32) {
    let fallback = font_size / 18.0;
    let (underline_offset, underline_size) =
        match (metrics.underline_offset, metrics.underline_size) {
            (Some(off), Some(size)) => (off, size),
            _ => (-fallback, fallback),
        };
    let (strikethrough_offset, strikethrough_size) =
        match (metrics.strikethrough_offset, metrics.strikethrough_size) {
            (Some(off), Some(size)) => (off, size),
            _ => (metrics.ascent / 2.0, fallback),
        };
    (
        underline_offset,
        underline_size,
        strikethrough_offset,
        strikethrough_size,
    )
}

/// `text` shaped as one line, without wrapping: SVG's text, which its
/// own layout places character by character. Each span is a range of
/// `text` in a style.
pub(crate) fn shape_svg_runs(
    cx: &mut TextContext,
    text: &str,
    spans: &[(std::ops::Range<usize>, &ComputedStyle)],
) -> Arc<ShapedText> {
    cx.resolve_text(text);
    let fonts: Vec<u32> = spans
        .iter()
        .map(|(_, style)| cx.font(&style.font))
        .collect();
    let shape_styles: Vec<ShapeStyle<'_>> = spans
        .iter()
        .zip(&fonts)
        .map(|((_, style), &font)| {
            let (letter_spacing, word_spacing) = spacing_of(style);
            cx.resolved
                .get(font)
                .as_shape_style(letter_spacing, word_spacing)
        })
        .collect();
    // A character in no span is in the first's style.
    let mut styles = TextStyles::default();
    for (byte, _) in text.char_indices() {
        let idx = spans
            .iter()
            .position(|(range, _)| range.contains(&byte))
            .unwrap_or(0);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a span per run of one element's text: fewer than 2^32"
        )]
        styles.push(byte, idx as u32);
    }
    cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput {
            text,
            styles: &shape_styles,
            style_ranges: styles.ranges(),
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions {
                base_direction: BaseDirection::Auto,
                line_break: LineBreakRule::Normal,
                word_boundaries: false,
            },
            produce_unsafe_to_concat: false,
        },
    )
}

/// Shapes a short single-style string (ellipsis, hyphen, space, or control
/// font probe).
fn shape_single(cx: &mut TextContext, text: &str, style: &ComputedStyle) -> Arc<ShapedText> {
    cx.resolve_text(text);
    let font = cx.font(&style.font);
    let (letter_spacing, word_spacing) = spacing_of(style);
    let shape_style = cx
        .resolved
        .get(font)
        .as_shape_style(letter_spacing, word_spacing);
    cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single(
            text,
            &shape_style,
            AnalysisOptions {
                base_direction: BaseDirection::Ltr,
                line_break: LineBreakRule::Normal,
                word_boundaries: false,
            },
        ),
    )
}

/// Total horizontal advance of `text` shaped as one unwrapped line in `style`
/// (e.g. `<select>` option labels).
pub(crate) fn measure_single_line_width(
    cx: &mut TextContext,
    text: &str,
    style: &ComputedStyle,
) -> f32 {
    let shaped = shape_single(cx, text, style);
    let mut width = 0.0_f32;
    for (run_index, run) in shaped.runs.iter().enumerate() {
        let span = ::text::GlyphSpan {
            run_index,
            cluster_range: run.clusters(),
            is_rtl: run.is_rtl(),
            spacing: RunSpacing {
                letter_spacing: run.letter_spacing,
                word_spacing: run.word_spacing,
                extra_word_spacing: 0.0,
            },
        };
        width += span.advance(&shaped);
    }
    width
}

/// The ellipsis for `style`'s lines (Blink's `LineTruncator::SetupEllipsis`):
/// U+2026 in the block's style, or "..." when its first font has no glyph
/// for it (the font it shapes in isn't the one it shapes a Latin letter in),
/// at x 0 on baseline 0. It is no text node's: it is placed and attributed
/// to an element line by line.
fn ellipsis_fragment(cx: &mut TextContext, style: &Arc<ComputedStyle>) -> TextFragment {
    substitute_fragment(cx, style, "\u{2026}", "...")
}

/// The hyphen a line broken after a soft hyphen ends with, in the soft
/// hyphen's style (Blink's `ComputedStyle::HyphenString`): U+2010, or "-"
/// when its first font has no glyph for it, at x 0 on baseline 0.
fn hyphen_fragment(cx: &mut TextContext, style: &Arc<ComputedStyle>) -> TextFragment {
    substitute_fragment(cx, style, "\u{2010}", "-")
}

/// `preferred` shaped in `style`, or `fallback` when the font it shapes
/// in isn't the one it shapes a Latin letter in, at x 0 on baseline 0.
fn substitute_fragment(
    cx: &mut TextContext,
    style: &Arc<ComputedStyle>,
    preferred: &'static str,
    fallback: &'static str,
) -> TextFragment {
    let first_font = |cx: &mut TextContext, text: &str| {
        let shaped = shape_single(cx, text, style);
        let run = shaped.runs.first()?;
        let font = &shaped.fonts[run.font_index];
        Some((font.blob.id(), font.index))
    };
    let text = if first_font(cx, preferred) == first_font(cx, "X") {
        preferred
    } else {
        fallback
    };
    let shaped = shape_single(cx, text, style);
    let mut glyphs = Vec::new();
    // As tall as the style's text is, in whatever font it is, and drawn
    // in its first run's font.
    let font = cx.font(&style.font);
    let metrics = cx
        .resolved
        .get(font)
        .metrics
        .unwrap_or_else(|| shaped.run_metrics_kept(&mut cx.fonts, 0));
    let shared = SharedTextRun::new(&shaped, 0..1, metrics, None, style);
    let mut cursor_x = 0.0_f32;
    for (run_index, run) in shaped.runs.iter().enumerate() {
        let span = ::text::GlyphSpan {
            run_index,
            cluster_range: run.clusters(),
            is_rtl: run.is_rtl(),
            spacing: RunSpacing {
                letter_spacing: run.letter_spacing,
                word_spacing: run.word_spacing,
                extra_word_spacing: 0.0,
            },
        };
        let mut x = cursor_x;
        span.for_each_glyph(&shaped, |g| {
            glyphs.push((g.id, PointF::new(x + g.x_offset, g.y_offset)));
            x += g.advance;
        });
        cursor_x += span.advance(&shaped);
    }
    TextFragment {
        node: None,
        pseudo: None,
        source: None,
        run: Arc::new(shared),
        glyphs: TextGlyphs::Owned(glyphs.into()),
        clusters: OnceLock::new(),
        x: 0.0,
        advance: cursor_x,
        hidden_from: None,
        hidden_before: 0,
        visible_start: 0.0,
        visible_advance: cursor_x,
        baseline: 0.0,
    }
}

/// A line's in-flow child, for `text-overflow`: a run or an atomic inline,
/// by its index in the line.
#[derive(Clone, Copy)]
enum LineChild {
    Run(usize),
    Atomic(usize),
}

/// Ends a line that overflows its block's content box at its end edge
/// `edge` (its right, or its left if `rtl`) with `ellipsis` (Blink's
/// `LineTruncator::TruncateLine`, by the line's base direction): from the
/// child at the end back, one wholly outside the box is hidden; the first
/// with room for the ellipsis after it is where the ellipsis goes, a run
/// cut at the last cluster that leaves that room, and the rest hidden. The
/// child at the start keeps at least one cluster, or an atomic inline
/// whole: the first character is clipped, not ellipsed (css-overflow 4).
/// The ellipsis goes after the runs (painted over them) and is attributed
/// to the child it follows, so it is hit as that text is. Adds the glyphs
/// it places to `glyphs`.
///
/// An `rtl` line is worked out mirrored (`x` as `-x`): its end is then on
/// the right, as a `ltr` line's.
#[expect(
    clippy::too_many_arguments,
    reason = "the line's parts, as `fragments` has them"
)]
fn truncate_line(
    ellipsis: &TextFragment,
    edge: f32,
    rtl: bool,
    baseline: f32,
    children: &[(LineChild, f32, f32)],
    runs: &mut Vec<TextFragment>,
    atomic_inlines: &mut [AtomicInline],
    glyphs: &mut usize,
) {
    let mirror = |x: f32| if rtl { -x } else { x };
    let mut hide = |runs: &mut Vec<TextFragment>, child: LineChild| match child {
        LineChild::Run(run) => {
            runs[run].hidden_from = Some(0);
            runs[run].visible_advance = 0.0;
        }
        LineChild::Atomic(atomic) => atomic_inlines[atomic].hidden = true,
    };
    let right = mirror(edge);
    // From the end back: the last child first (the first, in `rtl`).
    let order: Vec<usize> = if rtl {
        (0..children.len()).collect()
    } else {
        (0..children.len()).rev().collect()
    };
    let start = order.last().copied();
    let mut placed = None;
    for index in order {
        let (child, a, b) = children[index];
        // Its edges toward the start and toward the end, mirrored.
        let (left, child_right) = if rtl { (-b, -a) } else { (a, b) };
        let first = Some(index) == start;
        let mut space = right - left;
        if space <= 0.0 {
            if !first {
                hide(runs, child);
            }
            continue;
        }
        space -= ellipsis.advance;
        // What fits exactly fits, rounding aside.
        if space + BREAK_TOLERANCE >= child_right - left {
            placed = Some((child, child_right));
            break;
        }
        let run = match child {
            LineChild::Run(run) => run,
            LineChild::Atomic(_) => {
                if first {
                    placed = Some((child, child_right));
                    break;
                }
                hide(runs, child);
                continue;
            }
        };
        // Where each cluster starts toward the end (each ends where the
        // next starts), mirrored: in order from the start.
        let fragment = &runs[run];
        let mut starts: Vec<f32> = if fragment.clusters().is_empty() {
            let xs: Vec<f32> = fragment.glyphs().map(|(_, p)| p.x).collect();
            *glyphs = glyphs.saturating_add(xs.len());
            // A glyph's start toward the end is its right in `rtl`.
            let advance = fragment.x + fragment.advance;
            let mut ends: Vec<f32> = xs.iter().skip(1).copied().collect();
            ends.push(advance);
            if rtl { ends } else { xs }
        } else {
            let clusters = fragment.clusters();
            let edges: Vec<f32> = clusters.iter().map(|c| fragment.x + c.x).collect();
            if rtl {
                // The other edges of the clusters: where the next (to the
                // right) starts, the run's end for the last.
                let mut sorted = edges.clone();
                sorted.sort_by(f32::total_cmp);
                sorted.remove(0);
                sorted.push(fragment.x + fragment.advance);
                sorted
            } else {
                edges
            }
        }
        .into_iter()
        .map(mirror)
        .collect();
        starts.sort_by(f32::total_cmp);
        let limit = left + space;
        let end = |n: usize| starts.get(n).copied().unwrap_or(child_right);
        // The clusters end further toward the end one after another: the
        // most that fit are the first from the end that do.
        let mut fit = (1..=starts.len())
            .rev()
            .find(|&n| end(n) <= limit)
            .unwrap_or(0);
        if fit == 0 || fit == starts.len() {
            if !first {
                hide(runs, child);
                continue;
            }
            fit = fit.checked_sub(1).unwrap_or(1);
        }
        let cut = mirror(end(fit));
        let fragment = &mut runs[run];
        let xs: Vec<f32> = fragment.glyphs().map(|(_, p)| p.x).collect();
        *glyphs = glyphs.saturating_add(xs.len());
        let before = xs.iter().filter(|&&x| x < cut).count();
        if rtl {
            fragment.hidden_before = before;
            fragment.visible_start = cut - fragment.x;
            fragment.visible_advance = fragment.x + fragment.advance - cut;
        } else {
            fragment.hidden_from = Some(before);
            fragment.visible_advance = cut - fragment.x;
        }
        placed = Some((child, mirror(cut)));
        break;
    }
    let Some((child, x)) = placed else {
        return;
    };
    let mut ellipsis = ellipsis.clone();
    // Its start toward the start at `x`, mirrored.
    let x = if rtl { -x - ellipsis.advance } else { x };
    ellipsis.translate(PointF::new(x, baseline));
    (ellipsis.node, ellipsis.pseudo) = match child {
        LineChild::Run(run) => (runs[run].node, runs[run].pseudo),
        // An atomic inline's element isn't known here: the block's.
        LineChild::Atomic(_) => (None, None),
    };
    runs.push(ellipsis);
}

/// Text clusters and glyphs that layout placed (`LayoutUpdate`): only
/// `text-overflow` needs them; the rest are placed when asked.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct TextPlaced {
    pub(crate) clusters: usize,
    pub(crate) glyphs: usize,
    /// What the fragments of a shaped run in a style share, made, and
    /// fonts read for a space's advance.
    pub(crate) runs_made: usize,
    pub(crate) space_advances_read: usize,
}

/// Inline content in DOM order, before white space processing (Blink's
/// `InlineItem`).
pub(crate) enum InlineItem {
    /// A text node's data, with its style, what it is in, and the text node
    /// itself (`None` for text no node has: a pseudo-element's).
    Text(String, Arc<ComputedStyle>, Option<Owner>, Option<NodeId>),
    /// `<br>`, with its element.
    Break(Arc<ComputedStyle>, NodeId),
    /// Where an inline element (or pseudo-element) starts (`kOpenTag`).
    Open(Owner, Arc<ComputedStyle>),
    /// Where an inline element (or pseudo-element) ends (`kCloseTag`).
    Close(Owner, Arc<ComputedStyle>),
    /// An atomic inline: its box in the box tree (Blink's `kAtomicInline`),
    /// and its style.
    Atomic(taffy::NodeId, Arc<ComputedStyle>),
    /// An out-of-flow box, laid out by its containing block, whose static
    /// position is here (Blink's `kOutOfFlowPositioned`): its box and its
    /// style. White space collapses across it as if it weren't there.
    OutOfFlow(taffy::NodeId, Arc<ComputedStyle>),
    /// A float, placed beside the line it comes in, or below it if it
    /// doesn't fit there (Blink's `kFloating`): its box. White space
    /// collapses across it as across an out-of-flow box.
    Float(taffy::NodeId),
}

/// An atomic inline as the box tree laid it out.
pub(crate) struct AtomicLayout {
    pub(crate) margin_box: SizeF,
    /// From the margin box's top; `None` for its bottom edge.
    pub(crate) baseline: Option<f32>,
}

/// What an inline formatting context needs of the box tree: its atomic
/// inlines and floats laid out (Blink's `BlockNode::LayoutAtomicInline`),
/// and its floats placed (Blink's `ExclusionSpace`, which `LineBreaker::
/// HandleFloat` positions them in).
pub(crate) trait AtomicInlines {
    /// Counts the lines broken once more ([`crate::LayoutUpdate`]'s
    /// `lines_broken`).
    fn count_line_break(&mut self);

    /// Counts a line beside floats broken again from its start
    /// ([`crate::LayoutUpdate`]'s `lines_broken_again_beside_floats`).
    fn count_line_broken_again(&mut self);

    /// Counts an inline formatting context's content gone over once for
    /// its content widths ([`crate::LayoutUpdate`]'s
    /// `content_widths_measured`).
    fn count_content_widths(&mut self);

    /// Lays atomic inline `id` out in `space`: the containing block's
    /// width, or none for a max-content size; `height` is the containing
    /// block's height, if definite.
    fn lay_out(
        &mut self,
        id: taffy::NodeId,
        space: AvailableSpace,
        height: Option<f32>,
    ) -> AtomicLayout;

    /// Atomic inline `id`'s min-content or max-content contribution: its
    /// margin box's width, only measured.
    fn width(&mut self, id: taffy::NodeId, space: AvailableSpace) -> f32;

    /// What `floats` add to the content's min-content or max-content
    /// width: the widest, or those beside each other side by side.
    fn float_widths(&mut self, floats: &[taffy::NodeId], space: AvailableSpace) -> f32;

    /// Whether the floats are placed as the lines are broken: there is a
    /// block formatting context to place them in. Otherwise they stay
    /// where they were placed last, beside the lines broken again.
    fn places_floats(&self) -> bool {
        false
    }

    /// Places float `id`, whose margin box is `size`, no higher than
    /// `top`: where its margin box goes. Both from the content box.
    fn place_float(&mut self, _id: taffy::NodeId, _size: SizeF, _top: f32) -> PointF {
        unreachable!("only where floats are placed")
    }

    /// The room the floats leave beside the lines now, once one more was
    /// placed.
    fn float_bands(&self) -> FloatBands {
        unreachable!("only where floats are placed")
    }
}

impl InlineItem {
    /// Whether white space processing would leave anything: an anonymous
    /// block is only generated around content that is.
    pub(crate) fn is_collapsible_space_only(items: &[InlineItem]) -> bool {
        items.iter().all(|item| match item {
            InlineItem::Text(text, style, ..) => {
                style.white_space_collapse.collapses_spaces()
                    && !style.white_space_collapse.preserves_newlines()
                    && text.chars().all(is_space)
            }
            InlineItem::Break(..)
            | InlineItem::Atomic(..)
            | InlineItem::OutOfFlow(..)
            | InlineItem::Float(_) => false,
            InlineItem::Open(..) | InlineItem::Close(..) => true,
        })
    }

    /// Whether it is only white space, whatever `white-space` says: a flex
    /// container makes no item around it (css-flexbox 1, "Flex Items"),
    /// even where `white-space: pre` would keep it.
    pub(crate) fn is_white_space_only(items: &[InlineItem]) -> bool {
        items.iter().all(|item| match item {
            InlineItem::Text(text, ..) => text.chars().all(is_space),
            InlineItem::Break(..)
            | InlineItem::Atomic(..)
            | InlineItem::OutOfFlow(..)
            | InlineItem::Float(_) => false,
            InlineItem::Open(..) | InlineItem::Close(..) => true,
        })
    }
}

/// CSS's document white space: space, tab, and the segment breaks.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// The room floats leave beside the lines, from the top of the content
/// box down (Blink's layout opportunities, from its exclusion space): in
/// tree order of their tops, each band's top, and the left edge and width
/// of the room in it, in the content box's coordinates. A band goes down to
/// the next one's top; the last, below every float, goes on down. Empty
/// when no float is beside the content: all of its width, all the way.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FloatBands(pub(crate) Vec<FloatBand>);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FloatBand {
    pub(crate) top: f32,
    pub(crate) x: f32,
    pub(crate) width: f32,
}

impl FloatBands {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The room for a line from `top` down `height` (0: where it starts),
    /// in a content box `width` wide: its left edge and width, what every
    /// band it reaches leaves.
    fn room(&self, top: f32, height: f32, width: f32) -> (f32, f32) {
        let (mut left, mut right) = (0.0_f32, width);
        let mut any = false;
        for (i, band) in self.0.iter().enumerate() {
            #[expect(clippy::arithmetic_side_effects, reason = "i < self.0.len(), a Vec's")]
            let end = self.0.get(i + 1).map_or(f32::INFINITY, |next| next.top);
            let reached = if height > 0.0 {
                band.top < top + height && end > top
            } else {
                band.top <= top && end > top
            };
            if reached {
                any = true;
                left = left.max(band.x);
                right = right.min(band.x + band.width);
            }
        }
        if !any {
            return (0.0, width);
        }
        (left, (right - left).max(0.0))
    }

    /// The first band's top below `top`, where the room changes next, if
    /// there is more room down there than `room` in a content box `width`
    /// wide, by more than a layout unit: where a line that doesn't fit is
    /// tried next. The last band, below every float, has the most (Blink's
    /// last layout opportunity): with no more there it stays, and
    /// overflows.
    fn next_top(&self, top: f32, room: f32, width: f32) -> Option<f32> {
        let next = self.0.iter().map(|band| band.top).find(|&t| t > top)?;
        let last = self.0.last()?;
        let most = (last.x + last.width).min(width) - last.x.max(0.0);
        (most > room + BREAK_TOLERANCE).then_some(next)
    }
}

/// An inline formatting context's text, shaped and ready to break into
/// lines at any width.
pub(crate) struct InlineContent {
    /// The style and element of each run, indexed by its brush.
    styles: Vec<(Arc<ComputedStyle>, Option<Owner>)>,
    /// Where each run's text is in its text node, by its brush
    /// (Blink's `OffsetMapping`): for the boxes of a part of a text node.
    sources: Vec<Option<Arc<TextSource>>>,
    /// Each run's span among the layout's, by its brush: whose font its
    /// text is measured with.
    spans: Vec<u32>,
    /// Where each `<br>`'s newline is in the processed text (bytes), the
    /// brush of its run, and the `<br>`: a line ending in one ends
    /// in a `<br>`, not in a newline of its text.
    breaks: Vec<(u32, u32, NodeId)>,
    layout: InlineLayout,
    text_align: TextAlign,
    /// The containing block's `text-indent`, resolved when the lines are
    /// broken (a percentage of the width they are broken at).
    text_indent: LengthPercentage,
    /// The inline elements with an edge here, in tree order.
    elements: Vec<InlineElement>,
    /// Where each element starts and ends among the tags (its start and
    /// end tags' indexes; `None`: before this content, after it), the
    /// tags' bytes in the text, and each run's first byte by its brush:
    /// what is in which element, in the text's order, which a line's
    /// visual order (bidi) doesn't keep.
    element_spans: Vec<(Option<usize>, Option<usize>)>,
    tag_bytes: Vec<usize>,
    run_starts: Vec<usize>,
    /// Whether each run, by its brush, is bidi control characters
    /// (`insert_bidi_controls`): read by the bidi algorithm, not content
    /// (Blink's opaque `kBidiControl` items): not drawn, hit or counted.
    controls: Vec<bool>,
    /// The atomic inlines' boxes, in order.
    atomics: Vec<taffy::NodeId>,
    /// The out-of-flow boxes whose static position is here, in order, with
    /// the `display` they had before they were blockified.
    out_of_flow: Vec<(taffy::NodeId, Display)>,
    /// The floats here, in order, with their margin boxes as last laid
    /// out and where the lines last placed them, from the content box.
    floats: Vec<InlineFloat>,
    /// What percentages in the edges resolve against: the containing
    /// block's width the boxes were last sized in, or 0 with none.
    percent_base: f32,
    /// The space the inline items were last sized in; `None` once an
    /// atomic inline changed.
    sized_for: Option<AvailableSpace>,
    /// The containing block's height for the atomic inlines' percentages,
    /// if definite: the block's content box's.
    height: Option<f32>,
    /// The width and the floats the lines were last broken beside, and the
    /// size they took: breaking beside them again changes nothing while the
    /// boxes keep their sizes.
    broken: Option<(Option<f32>, FloatBands, SizeF)>,
    /// The width the lines were broken at and the floats beside them when
    /// they were last laid out for real: their fragments are made from
    /// lines broken there, again only if something has been measured
    /// since (taffy's block formatting context is gone by then).
    laid_out: (Option<f32>, FloatBands),
    /// The narrowest and widest the content can be, once asked: flex and
    /// the intrinsic size keywords ask often. Only an atomic inline
    /// changes it in place (a new style in place is only one that changes
    /// what is painted).
    content_widths: Option<(f32, f32)>,
    /// The ellipsis `text-overflow` ends an overflowing line with, and a
    /// line clamp its last line, shaped in the block's style, at x 0 on
    /// baseline 0; `None` when the block does neither.
    ellipsis: Option<TextFragment>,
    /// The hyphen a line broken after a soft hyphen ends with, by the
    /// brush of the soft hyphen's run, shaped in its style at x 0 on
    /// baseline 0: for each run with a soft hyphen whose `hyphens` isn't
    /// `none`; empty without any.
    hyphens: Vec<Option<TextFragment>>,
    /// What the fragments of each run's text (its brush) share, made as
    /// the first of them is and kept for the lines after it and the
    /// layouts after this one: a paragraph broken into lines again makes
    /// none.
    shared_runs: SharedRuns,
    /// Whether `text-overflow` truncates the lines that overflow.
    truncates: bool,
    /// The line a line clamp ends with an ellipsis: the lines after it are
    /// hidden, laid out but not painted or hit (Blink's line clamp's
    /// `IsHiddenForPaint`). Set by the clamp container's layout.
    clamp: Option<usize>,
}

/// What making an inline content's fragments keeps: what the fragments of
/// each run's text share, by its brush, and how many were made and how
/// many fonts read for a space's advance since they were last taken.
#[derive(Default)]
struct SharedRuns {
    runs: Vec<Option<Arc<SharedTextRun>>>,
    made: usize,
    space_advances_read: usize,
    /// Where each brush's text source was last looked in, as the
    /// fragments being made are: its next run is looked for from there.
    looked_from: Vec<usize>,
}

struct InlineElement {
    node: Owner,
    style: Arc<ComputedStyle>,
}

/// What an inline box or a run is of: an element, or one of its
/// pseudo-elements, whose boxes hit testing finds as the element's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) node: NodeId,
    pub(crate) pseudo: Option<PseudoId>,
}

impl Owner {
    pub(crate) fn element(node: NodeId) -> Self {
        Self { node, pseudo: None }
    }
}

struct InlineFloat {
    id: taffy::NodeId,
    margin_box: SizeF,
    placed: PointF,
}

/// Tag metadata recorded during inline preparation before merging with shaped
/// runs into [`PreparedItem`]s.
enum TagMeta {
    Open {
        element: usize,
        left: bool,
        tag_index: usize,
    },
    Close {
        element: usize,
        left: bool,
        tag_index: usize,
    },
    Atomic {
        atomic_index: usize,
        tag_index: usize,
        parent_style: u32,
        vertical_align: VerticalAlign,
    },
    OutOfFlow {
        index: usize,
        tag_index: usize,
    },
    Float {
        index: usize,
    },
}

/// What an inline formatting context passes up to the containing blocks of
/// its out-of-flow boxes, in tree order: each out-of-flow box here, and
/// those an atomic inline passed up.
pub(crate) enum PassedUp {
    /// By its index in [`InlineContent::out_of_flow`].
    OutOfFlow(usize),
    /// By its index in [`InlineContent::atomics`].
    Atomic(usize),
    /// By its index in [`InlineContent::floats`].
    Float(usize),
}

impl InlineContent {
    /// The inline elements it has boxes of: not their pseudo-elements',
    /// which would put the box of a block with an inline `::before` among
    /// its element's twice.
    pub(crate) fn inline_elements(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.elements
            .iter()
            .filter(|element| element.node.pseudo.is_none())
            .map(|element| element.node.node)
    }

    /// Processes white space (css-text phase I, across element boundaries
    /// like Blink's `InlineItemsBuilder`) and shapes the text. `None` if
    /// nothing is left. `container` is the style of the block the content
    /// is in. In a text control's inner editor (`editor`), a forced break
    /// ending the content is followed by an empty line, where the caret
    /// goes (Blink adds a placeholder `<br>` to such a value); anywhere
    /// else no line follows it (Blink's `LineBreaker` stops at the end of
    /// the items), so `<div>a<br></div>` is one line tall. `truncates`
    /// if `text-overflow` truncates the lines, `clamped` if a line clamp
    /// may end one: both need the ellipsis.
    pub(crate) fn new(
        cx: &mut TextContext,
        container: &Arc<ComputedStyle>,
        items: &[InlineItem],
        truncates: bool,
        clamped: bool,
        editor: bool,
    ) -> Option<Self> {
        let (text, runs, tags) = collapse_white_space(items)?;
        let (text, runs, tags) = insert_bidi_controls(container, items, text, runs, tags);
        // A `<br>`'s run: its newline, of no text node, in no element (a
        // pseudo-element's is in its element); one each, in order.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a byte offset into the text, and a run of it: past u32 only past 4 GB of text"
        )]
        let breaks: Vec<(u32, u32, NodeId)> = runs
            .iter()
            .enumerate()
            .filter(|(_, (range, _, node, source))| {
                node.is_none() && source.is_none() && text[range.clone()] == *"\n"
            })
            .map(|(brush, (range, ..))| (range.start as u32, brush as u32))
            .zip(items.iter().filter_map(|item| match item {
                InlineItem::Break(_, br) => Some(*br),
                _ => None,
            }))
            .map(|((at, brush), br)| (at, brush, br))
            .collect();
        let ellipsis = (truncates || clamped).then(|| ellipsis_fragment(cx, container));

        // The inline elements with an edge here, in tree order; those
        // closed here without opening were open before this content (a
        // block inside them split them), outermost first.
        let mut elements: Vec<InlineElement> = Vec::new();
        let mut open_at_start = Vec::new();
        for &(_, item) in &tags {
            let (node, style, start) = match &items[item] {
                InlineItem::Open(node, style) => (*node, style, true),
                InlineItem::Close(node, style) => (*node, style, false),
                _ => continue,
            };
            if elements.iter().all(|e| e.node != node) {
                if !start {
                    // Inner elements close first, so each goes outside the
                    // ones so far.
                    open_at_start.insert(0, elements.len());
                }
                elements.push(InlineElement {
                    node,
                    style: style.clone(),
                });
            }
        }
        let mut element_spans = vec![(None, None); elements.len()];
        for (index, &(_, item)) in tags.iter().enumerate() {
            let (node, open) = match &items[item] {
                InlineItem::Open(node, _) => (*node, true),
                InlineItem::Close(node, _) => (*node, false),
                _ => continue,
            };
            let element = elements
                .iter()
                .position(|e| e.node == node)
                .expect("listed above");
            if open {
                element_spans[element].0 = Some(index);
            } else {
                element_spans[element].1 = Some(index);
            }
        }
        let tag_bytes: Vec<usize> = tags.iter().map(|&(byte, _)| byte).collect();
        let run_starts: Vec<usize> = runs.iter().map(|(range, ..)| range.start).collect();
        // (Not a text node's own: those come back to the DOM.)
        let controls: Vec<bool> = runs
            .iter()
            .map(|(range, _, _, source)| {
                source.is_none() && text[range.clone()].chars().all(is_bidi_control)
            })
            .collect();
        // Resolved `vertical-align` for each inline element and atomic inline.
        // The block's own text has none: a block's `vertical-align` means
        // nothing to its lines.
        let element_aligns: Vec<VerticalAlign> = elements
            .iter()
            .map(|element| vertical_align(cx, &element.style))
            .collect();
        let atomic_aligns: Vec<VerticalAlign> = tags
            .iter()
            .filter_map(|&(_, item)| match &items[item] {
                InlineItem::Atomic(_, style) => Some(vertical_align(cx, style)),
                _ => None,
            })
            .collect();

        // Tab stops, when there are tabs to place: counted in the block's space.
        let tabs = text.contains('\t').then(|| BlockTabs::new(cx, container));
        // Soft hyphens: pre-shape the hyphen for each run with U+00AD whose
        // `hyphens` isn't `none`.
        let hyphens: Vec<Option<TextFragment>> = if text.contains('\u{AD}') {
            runs.iter()
                .map(|(range, style, ..)| {
                    (text[range.clone()].contains('\u{AD}')
                        && style.rare_inherited.hyphens != Hyphens::None)
                        .then(|| hyphen_fragment(cx, style))
                })
                .collect()
        } else {
            Vec::new()
        };
        let hyphen_advances: Vec<(*const ComputedStyle, f32)> = runs
            .iter()
            .zip(&hyphens)
            .filter_map(|((_, style, ..), hyphen)| {
                Some((Arc::as_ptr(style), hyphen.as_ref()?.advance))
            })
            .collect();
        let block = BlockText {
            tabs,
            hyphens: &hyphen_advances,
        };

        // The fonts the text falls back to, before it is shaped.
        cx.resolve_text(&text);
        // No number of a resolved font is held here yet.
        cx.resolved.trim();

        // Build parent-first span tree (index 0 = container root strut),
        // shaping style table, per-char style & line-break indices, and
        // non-atomic out-of-flow split offsets.
        let mut span_styles: Vec<SpanStyle> = Vec::new();
        let mut span_fonts = SpanFonts::default();
        let mut push_span = |span_fonts: &mut SpanFonts,
                             style: &ComputedStyle,
                             parent: u32,
                             valign: VerticalAlign,
                             brush: u32,
                             cx: &mut TextContext|
         -> u32 {
            let id = u32::try_from(span_styles.len()).unwrap_or(u32::MAX);
            span_styles.push(make_span_style(style, parent, valign, brush, block));
            span_fonts.push_span(cx, style);
            id
        };

        let root_span = push_span(
            &mut span_fonts,
            container,
            0,
            VerticalAlign::Baseline,
            0,
            cx,
        );
        span_fonts.push_shape_style(cx, container);
        let mut open_spans: Vec<u32> = vec![root_span];
        for &element in &open_at_start {
            let parent = *open_spans.last().expect("root span stays open");
            let id = push_span(
                &mut span_fonts,
                &elements[element].style,
                parent,
                element_aligns[element],
                0,
                cx,
            );
            open_spans.push(id);
        }

        let mut char_styles = TextStyles::default();
        // The style each range of the text is shaped in, and the byte the
        // ranges given so far end at.
        let mut shape_ranges = TextStyles::default();
        let mut shaped_to = 0_usize;
        let mut char_line_breaks: PerCharacter<LineBreakRule> = PerCharacter::new();
        let mut out_of_flow_boxes: Vec<usize> = Vec::new();

        let mut styles = Vec::with_capacity(runs.len());
        let mut sources = Vec::with_capacity(runs.len());
        let mut spans = Vec::with_capacity(runs.len());
        let mut runs: VecDeque<(usize, RunItem<'_>)> = runs.into_iter().enumerate().collect();

        let mut tag_metas: Vec<(usize, TagMeta)> = Vec::with_capacity(tags.len());
        let mut atomics = Vec::new();
        let mut out_of_flow = Vec::new();
        let mut floats = Vec::new();

        let consume_runs = |end_byte: usize,
                            open_spans: &[u32],
                            runs: &mut VecDeque<(usize, RunItem<'_>)>,
                            span_styles: &mut Vec<SpanStyle>,
                            span_fonts: &mut SpanFonts,
                            char_styles: &mut TextStyles,
                            shape_ranges: &mut TextStyles,
                            shaped_to: &mut usize,
                            char_line_breaks: &mut PerCharacter<LineBreakRule>,
                            styles: &mut Vec<(Arc<ComputedStyle>, Option<Owner>)>,
                            sources: &mut Vec<Option<Arc<TextSource>>>,
                            spans: &mut Vec<u32>,
                            cx: &mut TextContext| {
            while runs
                .front()
                .is_some_and(|(_, (range, ..))| range.start < end_byte)
            {
                let (index, (range, style, node, source)) = runs.pop_front().expect("peeked");
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a style per run of the text: fewer than 2^32"
                )]
                let brush = index as u32;
                let parent = *open_spans.last().expect("root span stays open");
                let span_id = u32::try_from(span_styles.len()).unwrap_or(u32::MAX);
                span_styles.push(make_span_style(
                    style,
                    parent,
                    VerticalAlign::Baseline,
                    brush,
                    block,
                ));
                span_fonts.push_span(cx, style);
                let shape_id = span_fonts.push_shape_style(cx, style);

                let lb_rule = css_line_break_rule(style.rare_inherited.word_break);
                char_styles.push(range.start, span_id);
                debug_assert_eq!(range.start, *shaped_to, "the runs follow one another");
                shape_ranges.push(range.start, shape_id);
                *shaped_to = range.end;
                char_line_breaks.push(lb_rule, text[range].chars().count());
                styles.push((style.clone(), node));
                sources.push(source.map(Arc::new));
                spans.push(span_id);
            }
        };

        for (tag, &(byte_index, item)) in tags.iter().enumerate() {
            consume_runs(
                byte_index,
                &open_spans,
                &mut runs,
                &mut span_styles,
                &mut span_fonts,
                &mut char_styles,
                &mut shape_ranges,
                &mut shaped_to,
                &mut char_line_breaks,
                &mut styles,
                &mut sources,
                &mut spans,
                cx,
            );
            match &items[item] {
                InlineItem::Open(node, _) => {
                    let element = elements
                        .iter()
                        .position(|e| e.node == *node)
                        .expect("listed above");
                    let parent = *open_spans.last().expect("root span stays open");
                    let id = u32::try_from(span_styles.len()).unwrap_or(u32::MAX);
                    span_styles.push(make_span_style(
                        &elements[element].style,
                        parent,
                        element_aligns[element],
                        0,
                        block,
                    ));
                    span_fonts.push_span(cx, &elements[element].style);
                    open_spans.push(id);
                    out_of_flow_boxes.push(byte_index);
                    tag_metas.push((
                        byte_index,
                        TagMeta::Open {
                            element,
                            left: !is_rtl(&elements[element].style),
                            tag_index: tag,
                        },
                    ));
                }
                InlineItem::Close(node, _) => {
                    let element = elements
                        .iter()
                        .position(|e| e.node == *node)
                        .expect("listed above");
                    if open_spans.len() > 1 {
                        open_spans.pop();
                    }
                    out_of_flow_boxes.push(byte_index);
                    tag_metas.push((
                        byte_index,
                        TagMeta::Close {
                            element,
                            left: is_rtl(&elements[element].style),
                            tag_index: tag,
                        },
                    ));
                }
                InlineItem::Atomic(id, _) => {
                    let parent_style = *open_spans.last().expect("root span stays open");
                    let atomic_index = atomics.len();
                    char_styles.push(byte_index, parent_style);
                    debug_assert_eq!(byte_index, shaped_to, "an atomic inline follows the runs");
                    shape_ranges.push(byte_index, 0);
                    shaped_to = byte_index.saturating_add(OBJECT_REPLACEMENT.len_utf8());
                    char_line_breaks.push(LineBreakRule::Normal, 1);
                    tag_metas.push((
                        byte_index,
                        TagMeta::Atomic {
                            atomic_index,
                            tag_index: tag,
                            parent_style,
                            vertical_align: atomic_aligns[atomic_index],
                        },
                    ));
                    atomics.push(*id);
                }
                InlineItem::OutOfFlow(id, style) => {
                    out_of_flow_boxes.push(byte_index);
                    tag_metas.push((
                        byte_index,
                        TagMeta::OutOfFlow {
                            index: out_of_flow.len(),
                            tag_index: tag,
                        },
                    ));
                    out_of_flow.push((*id, style.original_display));
                }
                InlineItem::Float(id) => {
                    out_of_flow_boxes.push(byte_index);
                    tag_metas.push((
                        byte_index,
                        TagMeta::Float {
                            index: floats.len(),
                        },
                    ));
                    floats.push(InlineFloat {
                        id: *id,
                        margin_box: SizeF::new(0.0, 0.0),
                        placed: PointF::new(0.0, 0.0),
                    });
                }
                _ => unreachable!("only tags and atomic inlines are placed"),
            }
        }
        consume_runs(
            usize::MAX,
            &open_spans,
            &mut runs,
            &mut span_styles,
            &mut span_fonts,
            &mut char_styles,
            &mut shape_ranges,
            &mut shaped_to,
            &mut char_line_breaks,
            &mut styles,
            &mut sources,
            &mut spans,
            cx,
        );
        debug_assert_eq!(
            shaped_to,
            text.len(),
            "every character in processed text has a span style"
        );
        out_of_flow_boxes.dedup();

        // Uniform `word-break` across all characters uses the single
        // `AnalysisOptions::line_break` (enabling the fast pair table when
        // `Normal`); mixed rules fall back to per-char ICU4X segmentation.
        let per_char_lb = char_line_breaks.each();
        let first_lb = char_line_breaks
            .all()
            .or_else(|| per_char_lb.first().copied())
            .unwrap_or(LineBreakRule::Normal);

        let base_direction = match container.rare_inherited.direction {
            _ if container.unicode_bidi == UnicodeBidi::Plaintext => BaseDirection::Auto,
            computed_style::Direction::Ltr => BaseDirection::Ltr,
            computed_style::Direction::Rtl => BaseDirection::Rtl,
        };
        let shape_styles = span_fonts.shape_styles(&cx.resolved);
        // A text all in one style is given to the shaper as that: with the
        // one style, and no ranges.
        let all = match shape_ranges.ranges() {
            [all] => shape_styles.get(all.style as usize..(all.style as usize).saturating_add(1)),
            _ => None,
        };
        let (shaped_in, style_ranges) = match all {
            Some(one) => (one, &[][..]),
            None => (&shape_styles[..], shape_ranges.ranges()),
        };
        let shaped = cx.shaper.shape_with_line_breaks(
            &mut cx.fonts,
            &ShapeInput {
                text: &text,
                styles: shaped_in,
                style_ranges,
                out_of_flow_boxes: &out_of_flow_boxes,
                scale: 1.0,
                analysis: AnalysisOptions {
                    base_direction,
                    line_break: first_lb,
                    word_boundaries: false,
                },
                produce_unsafe_to_concat: false,
            },
            per_char_lb,
        );

        // Merge shaped runs and tags in logical byte order into the flat
        // `PreparedItem` stream.
        let base_level = shaped.paragraph_level();
        let bidi_at = |byte_offset: usize| -> u8 { shaped.bidi_level_at(byte_offset) };
        let mut prepared = Vec::with_capacity(shaped.runs.len().saturating_add(tag_metas.len()));
        let mut tag_i = 0;
        let mut run_i = 0;
        while run_i < shaped.runs.len() {
            let run = &shaped.runs[run_i];
            let mut consumed_as_atomic = false;
            while tag_i < tag_metas.len() && tag_metas[tag_i].0 <= run.text_range.start {
                let (tag_byte, ref meta) = tag_metas[tag_i];
                if let TagMeta::Atomic {
                    atomic_index,
                    tag_index,
                    parent_style,
                    vertical_align,
                } = *meta
                    && tag_byte == run.text_range.start
                    && run.is_inline_object
                {
                    prepared.push(PreparedItem::Atomic {
                        atomic_index,
                        tag_index,
                        run_index: run_i,
                        bidi_level: run.bidi_level,
                        parent_style,
                        vertical_align,
                        width: 0.0,
                        height: 0.0,
                        baseline: None,
                    });
                    tag_i = tag_i.saturating_add(1);
                    run_i = run_i.saturating_add(1);
                    consumed_as_atomic = true;
                    break;
                }
                push_non_atomic_tag(&mut prepared, meta, bidi_at(tag_byte));
                tag_i = tag_i.saturating_add(1);
            }
            if !consumed_as_atomic {
                char_styles.push_run(&mut prepared, &shaped, run_i);
                run_i = run_i.saturating_add(1);
            }
        }
        while tag_i < tag_metas.len() {
            let (_, ref meta) = tag_metas[tag_i];
            push_non_atomic_tag(&mut prepared, meta, base_level);
            tag_i = tag_i.saturating_add(1);
        }

        let font_metrics = span_fonts.metrics(&cx.resolved);
        let layout = InlineLayout::new(
            &mut cx.fonts,
            text,
            shaped,
            span_styles,
            font_metrics,
            prepared,
            editor,
        );

        Some(Self {
            styles,
            sources,
            spans,
            breaks,
            layout,
            text_align: container.text_align,
            text_indent: container.rare_inherited.text_indent,
            elements,
            element_spans,
            tag_bytes,
            run_starts,
            controls,
            atomics,
            out_of_flow,
            floats,
            percent_base: 0.0,
            sized_for: None,
            height: None,
            broken: None,
            laid_out: (None, FloatBands::default()),
            content_widths: None,
            ellipsis,
            hyphens,
            shared_runs: SharedRuns::default(),
            truncates,
            clamp: None,
        })
    }

    /// Leaves the first line unindented: these lines don't start their
    /// element's first formatted line (css-text 3), as an anonymous
    /// block's after a block box doesn't (Blink's `LayoutBlockFlow::
    /// CanContainFirstFormattedLine`).
    pub(crate) fn not_first_formatted_line(&mut self) {
        self.text_indent = LengthPercentage::Px(0.0);
    }

    /// The number of lines as broken last.
    pub(crate) fn line_count(&self) -> usize {
        self.layout.line_count()
    }

    /// The bottom of line `index` as broken last, from the content box's
    /// top.
    pub(crate) fn line_bottom(&self, index: usize) -> f32 {
        self.layout.get_line(index).map_or(0.0, |line| {
            line.metrics.block_min_coord + line.metrics.line_height
        })
    }

    /// Ends the lines with line `index`, which a line clamp ends with an
    /// ellipsis, hiding those after it; `None` for none. Whether that
    /// changes anything.
    pub(crate) fn set_clamp(&mut self, index: Option<usize>) -> bool {
        std::mem::replace(&mut self.clamp, index) != index
    }

    /// The atomic inlines' boxes, in order.
    pub(crate) fn atomics(&self) -> &[taffy::NodeId] {
        &self.atomics
    }

    /// The out-of-flow boxes whose static position is here, in order.
    pub(crate) fn out_of_flow(&self) -> impl Iterator<Item = taffy::NodeId> + '_ {
        self.out_of_flow.iter().map(|&(id, _)| id)
    }

    /// The floats here, in order, each with where the lines last placed
    /// its margin box, from the content box.
    pub(crate) fn floats(&self) -> impl Iterator<Item = (taffy::NodeId, PointF)> + '_ {
        self.floats.iter().map(|f| (f.id, f.placed))
    }

    /// Where the floats placed with the lines last broken end, from the
    /// content box's top: what holds them, if it is their block
    /// formatting context's root, grows down to there.
    pub(crate) fn floats_bottom(&self) -> f32 {
        self.floats
            .iter()
            .map(|f| f.placed.y + f.margin_box.height)
            .fold(0.0, f32::max)
    }

    /// The out-of-flow boxes here, the atomic inlines and the floats, in
    /// tree order: what may pass out-of-flow boxes up.
    pub(crate) fn passed_up(&self) -> impl Iterator<Item = PassedUp> + '_ {
        self.layout.items().iter().filter_map(|item| match *item {
            PreparedItem::Atomic { atomic_index, .. } => Some(PassedUp::Atomic(atomic_index)),
            PreparedItem::OutOfFlow { index, .. } => Some(PassedUp::OutOfFlow(index)),
            PreparedItem::Float { index, .. } => Some(PassedUp::Float(index)),
            PreparedItem::Text { .. }
            | PreparedItem::OpenTag { .. }
            | PreparedItem::CloseTag { .. } => None,
        })
    }

    /// The height its lines took the last time they were broken.
    pub(crate) fn lines_height(&self) -> Option<f32> {
        self.broken.as_ref().map(|(_, _, size)| size.height)
    }

    /// The block's content box is `height` high, if definite: what the
    /// atomic inlines' percentage heights are of (CSS 2 § 10.5).
    pub(crate) fn set_height(&mut self, height: Option<f32>) {
        if height != self.height {
            self.height = height;
            // Only they are sized of it: text alone is as wide, and its
            // lines the same, in a box of any height.
            if !(self.atomics.is_empty() && self.floats.is_empty()) {
                self.atomics_changed();
            }
        }
    }

    /// The containing block's height for percentages, if definite.
    pub(crate) fn height(&self) -> Option<f32> {
        self.height
    }

    /// An atomic inline here changed: it is laid out again for its size.
    pub(crate) fn atomics_changed(&mut self) {
        self.sized_for = None;
        self.content_widths = None;
    }

    /// The style an inline element here was shaped with: that of its
    /// edges, which every one with content here has, or a `<br>`'s, of its
    /// newline's run.
    pub(crate) fn style_of(&self, element: NodeId) -> Option<&Arc<ComputedStyle>> {
        if let Some(&(_, brush, _)) = self.breaks.iter().find(|&&(.., br)| br == element) {
            return Some(&self.styles[brush as usize].0);
        }
        let element = Owner::element(element);
        let edge = self.elements.iter().find(|e| e.node == element);
        edge.map(|e| &e.style)
    }

    /// Gives `element`'s text and edges here `style`, or a `<br>`'s
    /// newline's run, which differs from theirs only in what is painted:
    /// nothing is shaped again.
    pub(crate) fn set_style(&mut self, element: NodeId, style: &Arc<ComputedStyle>) {
        for &(_, brush, br) in &self.breaks {
            if br == element {
                self.styles[brush as usize].0 = style.clone();
            }
        }
        let element = Owner::element(element);
        for (run_style, node) in &mut self.styles {
            if *node == Some(element) {
                *run_style = style.clone();
            }
        }
        for e in &mut self.elements {
            if e.node == element {
                e.style = style.clone();
            }
        }
    }

    /// Sizes each inline item in `space`, the containing block's width or
    /// none: an edge's width, with percentages of that width (0 with
    /// none), or an atomic inline's margin box and baseline, as the box
    /// tree lays it out. The atomic inlines were last laid out in the
    /// space they were sized in, which the fragments are made from.
    fn resize_boxes(&mut self, space: AvailableSpace, atomics: &mut dyn AtomicInlines) {
        if self.sized_for == Some(space) {
            return;
        }
        self.sized_for = Some(space);
        self.percent_base = match space {
            AvailableSpace::Definite(width) => width,
            _ => 0.0,
        };
        let mut changed = false;
        let percent_base = self.percent_base;
        let height = self.height;
        for item in self.layout.items_mut() {
            match item {
                PreparedItem::OpenTag {
                    element,
                    left,
                    width,
                    ..
                }
                | PreparedItem::CloseTag {
                    element,
                    left,
                    width,
                    ..
                } => {
                    let edge = Edge::of(&self.elements[*element].style, percent_base);
                    let w = edge.side(*left);
                    changed |= *width != w;
                    *width = w;
                }
                PreparedItem::Atomic {
                    atomic_index,
                    width,
                    height: item_h,
                    baseline,
                    ..
                } => {
                    let laid = atomics.lay_out(self.atomics[*atomic_index], space, height);
                    changed |= (*width, *item_h, *baseline)
                        != (laid.margin_box.width, laid.margin_box.height, laid.baseline);
                    *width = laid.margin_box.width;
                    *item_h = laid.margin_box.height;
                    *baseline = laid.baseline;
                }
                PreparedItem::Float { index, .. } => {
                    let float = &mut self.floats[*index];
                    float.margin_box = atomics.lay_out(float.id, space, height).margin_box;
                }
                PreparedItem::Text { .. } | PreparedItem::OutOfFlow { .. } => {}
            }
        }
        if changed {
            self.broken = None;
        }
    }

    /// Sizes each inline item's width for an intrinsic size in `space`:
    /// the atomic inlines are only measured, which keeps what they were
    /// laid out at (taffy keeps one layout, and more measurements). The
    /// items are sized again at the next `break_lines`.
    fn resize_for_widths(&mut self, space: AvailableSpace, atomics: &mut dyn AtomicInlines) {
        self.sized_for = None;
        self.broken = None;
        self.percent_base = 0.0;
        for item in self.layout.items_mut() {
            match item {
                PreparedItem::OpenTag {
                    element,
                    left,
                    width,
                    ..
                }
                | PreparedItem::CloseTag {
                    element,
                    left,
                    width,
                    ..
                } => {
                    *width = Edge::of(&self.elements[*element].style, 0.0).side(*left);
                }
                PreparedItem::Atomic {
                    atomic_index,
                    width,
                    ..
                } => {
                    *width = atomics.width(self.atomics[*atomic_index], space);
                }
                PreparedItem::Text { .. }
                | PreparedItem::OutOfFlow { .. }
                | PreparedItem::Float { .. } => {}
            }
        }
    }

    /// The lines were laid out for real as they were broken last: their
    /// fragments are made from lines broken at the same width beside the
    /// same floats, its own floats among them where they were placed.
    pub(crate) fn keep_laid_out(&mut self) {
        if let Some((width, beside, _)) = &self.broken {
            self.laid_out = (*width, beside.clone());
        }
    }

    /// The width the lines were broken at (`None` for no limit) and the
    /// floats beside them when they were last laid out for real.
    pub(crate) fn laid_out(&self) -> (Option<f32>, &FloatBands) {
        (self.laid_out.0, &self.laid_out.1)
    }

    /// Breaks lines at `width` (content-box px; `None` for no limit),
    /// beside the floats `bands` leave room around, and aligns them; its
    /// own floats are placed beside them if `atomics` places floats.
    /// Returns the size the lines take.
    pub(crate) fn break_lines(
        &mut self,
        width: Option<f32>,
        bands: &FloatBands,
        atomics: &mut dyn AtomicInlines,
    ) -> SizeF {
        // The block's content box is the boxes' containing block; with no
        // limit it has no definite width.
        self.resize_boxes(
            width.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
            atomics,
        );
        // Placing the floats puts them into the block formatting context,
        // which is another each time.
        let places = width.is_some() && !self.floats.is_empty() && atomics.places_floats();
        if !places
            && let Some((broken_at, beside, size)) = &self.broken
            && *broken_at == width
            && beside == bands
        {
            return *size;
        }
        atomics.count_line_break();
        let indent = indent_px(self.text_indent, width);
        let mut beside = bands.clone();
        self.layout.begin_breaking();
        match width {
            Some(width) if places || !bands.is_empty() => {
                self.break_beside_floats(width, indent, &mut beside, places, atomics);
            }
            _ => {
                let mut token = InlineBreakToken::start();
                let mut line_y = 0.0_f64;
                while let Some(trial) = self.layout.try_line(
                    token,
                    LineArgs {
                        line_x: 0.0,
                        line_y,
                        room: width,
                        indent,
                        floats: None,
                    },
                ) {
                    token = trial.end_token;
                    line_y = trial.line_y_end;
                    self.layout.commit_line(trial);
                }
            }
        }
        self.layout
            .finish_breaking(width.is_none(), self.text_align);
        // Lines beside floats skip down past them: the content ends at the
        // last line's bottom, not at their heights added up; a last line
        // with nothing on it (white space hanging after the last) doesn't
        // count.
        let height = if beside.is_empty() {
            self.layout.height()
        } else {
            let last = self.layout.line_count().saturating_sub(1);
            self.layout
                .lines()
                .iter()
                .enumerate()
                .rfind(|(i, line)| *i < last || !line.items.is_empty())
                .map_or(0.0, |(_, line)| line.metrics.block_max_coord)
        };
        let size = SizeF::new(self.layout.width(), height);
        self.broken = Some((width, beside, size));
        size
    }

    /// Breaks the lines one at a time beside the floats `bands` leave room
    /// around (Blink's `InlineLayoutAlgorithm` trying each layout
    /// opportunity): each in the room every band it reaches leaves, again
    /// in less room if it turns out taller than the band it started in,
    /// and lower down if its content doesn't fit where a band lower down
    /// has more room (white space hanging past its end doesn't count).
    ///
    /// If `places`, its floats are placed as they come (Blink's
    /// `LineBreaker::HandleFloat`): one that fits in what is left of its
    /// line, with no float before it on the line put below it, goes beside
    /// the line, and the line is broken again beside it; another goes below
    /// the line. Only once the line is final, as the block formatting
    /// context can't take a float back: one that turns out on the next
    /// line, the line broken before it, takes no room from this one (Blink's
    /// `RewindFloats`). `bands` then takes the room they leave too.
    fn break_beside_floats(
        &mut self,
        width: f32,
        indent: f32,
        bands: &mut FloatBands,
        places: bool,
        atomics: &mut dyn AtomicInlines,
    ) {
        // Without placing, every float is where it was placed last.
        let mut placed = vec![!places; self.floats.len()];
        let float_widths: Vec<f32> = self
            .floats
            .iter()
            .map(|f| f.margin_box.width.max(0.0))
            .collect();
        let mut token = InlineBreakToken::start();
        let mut top = 0.0_f32;
        loop {
            let start_token = token;
            // How tall the line is, once broken: 0 until then.
            let mut height = 0.0;
            // The floats that took room from the line and turned out not on
            // it: below it, if on it after all.
            let mut skipped: Vec<usize> = Vec::new();
            let done = loop {
                let (x, room) = bands.room(top, height, width);
                let Some(trial) = self.layout.try_line(
                    start_token,
                    LineArgs {
                        line_x: x,
                        line_y: f64::from(top),
                        room: Some(room),
                        indent,
                        floats: Some(FloatTrial {
                            places,
                            placed: &placed,
                            widths: &float_widths,
                            skipped: &skipped,
                        }),
                    },
                ) else {
                    break true;
                };
                // Its content doesn't fit: a band lower down with more room.
                // Floats beside it are placed first, at its top, and it goes
                // on down past them too (Blink places a float that fits
                // where it comes, then tries the line in the next layout
                // opportunity).
                if trial.content_advance > trial.remaining_room + BREAK_TOLERANCE
                    && trial.beside_floats.is_empty()
                    && let Some(lower) = bands.next_top(top, room, width)
                {
                    atomics.count_line_broken_again();
                    top = lower;
                    height = 0.0;
                    continue;
                }
                // A line taller than its band again in less room: what it
                // reaches only narrows as it grows, so this settles.
                if trial.height > height
                    && bands.room(top, trial.height, width).1 + BREAK_TOLERANCE < room
                {
                    atomics.count_line_broken_again();
                    height = trial.height;
                    continue;
                }
                // Those that took room from it and turned out on the next
                // line: broken again without them.
                let rewound: Vec<usize> = trial
                    .beside_floats
                    .iter()
                    .filter(|&&(_, on_line)| !on_line)
                    .map(|&(index, _)| index)
                    .collect();
                if !rewound.is_empty() {
                    skipped.extend(rewound);
                    atomics.count_line_broken_again();
                    continue;
                }
                // Those beside it, at its top, and the line broken again
                // beside them where they went.
                if !trial.beside_floats.is_empty() {
                    for &(index, _) in &trial.beside_floats {
                        self.floats[index].placed = atomics.place_float(
                            self.floats[index].id,
                            self.floats[index].margin_box,
                            top,
                        );
                        placed[index] = true;
                    }
                    *bands = atomics.float_bands();
                    atomics.count_line_broken_again();
                    continue;
                }
                let next_token = trial.end_token;
                let next_top = base::numerics::f32_from_f64(trial.line_y_end);
                let below = trial.below_floats.clone();
                self.layout.commit_line(trial);
                token = next_token;
                top = next_top;
                // Those below it, from its bottom.
                let mut any = false;
                for &(index, on_line) in &below {
                    if !on_line {
                        continue;
                    }
                    self.floats[index].placed = atomics.place_float(
                        self.floats[index].id,
                        self.floats[index].margin_box,
                        top,
                    );
                    placed[index] = true;
                    any = true;
                }
                if any {
                    *bands = atomics.float_bands();
                }
                break false;
            };
            if done {
                break;
            }
        }
    }

    /// The narrowest and widest the content can be laid out (css-sizing 3,
    /// "cyclic percentage"): percentages in the edges count as 0, and the
    /// atomic inlines take their min-content and max-content
    /// contributions. The floats' are the widest of them, and those beside
    /// each other side by side, beside the widest line (Blink's
    /// `InlineNode::ComputeMinMaxSizes`, which adds them to the line they
    /// are on).
    pub(crate) fn content_widths(&mut self, atomics: &mut dyn AtomicInlines) -> (f32, f32) {
        if let Some(widths) = self.content_widths {
            return widths;
        }
        // The indent counts, a percentage as 0 (Blink's `ComputeMinMaxSizes`
        // resolves it against an indefinite width).
        let indent = indent_px(self.text_indent, None);
        self.resize_for_widths(AvailableSpace::MinContent, atomics);
        atomics.count_content_widths();
        let (mut min, mut max) = self.layout.compute_content_widths(indent);
        // The atomic inlines' widths are all the two sizes differ in: with
        // none, going over the content once gives both.
        if self.atomics.is_empty() {
            #[cfg(debug_assertions)]
            {
                self.resize_for_widths(AvailableSpace::MaxContent, atomics);
                let again = self.layout.compute_content_widths(indent).1;
                debug_assert!(
                    max == again || (max.is_nan() && again.is_nan()),
                    "max-content width {max} with the items sized for min-content, {again} \
                     for max-content"
                );
            }
        } else {
            self.resize_for_widths(AvailableSpace::MaxContent, atomics);
            atomics.count_content_widths();
            max = self.layout.compute_content_widths(indent).1;
        }
        if !self.floats.is_empty() {
            let floats: Vec<taffy::NodeId> = self.floats.iter().map(|f| f.id).collect();
            min = min.max(atomics.float_widths(&floats, AvailableSpace::MinContent));
            max += atomics.float_widths(&floats, AvailableSpace::MaxContent);
        }
        let widths = (min, max);
        self.content_widths = Some(widths);
        widths
    }

    /// The first line's baseline as broken last, from the content box's
    /// top; `None` with no lines. An empty line (only out-of-flow boxes,
    /// floats and empty inline elements, at no height) has none to give:
    /// the next one's (Blink skips empty line boxes for the baseline).
    pub(crate) fn first_baseline(&self) -> Option<f32> {
        self.layout
            .lines()
            .iter()
            .find(|line| self.holds_content(line))
            .map(|line| line.metrics.baseline)
    }

    /// Where the first line as broken last starts (its inline-start edge:
    /// its left, or its right in a right-to-left paragraph, past the
    /// floats beside it, before its alignment's offset), and its
    /// baseline, from the content box's corner; `None` with no lines.
    pub(crate) fn first_line(&self) -> Option<(f32, f32)> {
        self.layout.lines().first().map(|line| {
            let start = if self.layout.is_rtl() {
                line.metrics.inline_max_coord
            } else {
                line.metrics.inline_min_coord
            };
            (start, line.metrics.baseline)
        })
    }

    /// Whether its lines as broken last hold text or an atomic inline:
    /// not only out-of-flow boxes, floats and empty inline elements.
    pub(crate) fn has_content(&self) -> bool {
        self.layout
            .lines()
            .iter()
            .any(|line| self.holds_content(line))
    }

    /// Whether `line` holds text, a forced break (a `<br>` alone has no
    /// glyph) or an atomic inline: else it is empty (Blink's
    /// `LineInfo::IsEmptyLine`).
    fn holds_content(&self, line: &LaidOutLine) -> bool {
        line.break_reason == BreakReason::Explicit
            || line.items.iter().any(|item| match item {
                LaidOutItem::GlyphRun(glyph_run) => !self.is_control(glyph_run.brush),
                LaidOutItem::Atomic { .. } => true,
                LaidOutItem::Edge { .. } | LaidOutItem::OutOfFlow { .. } | LaidOutItem::Float => {
                    false
                }
            })
    }

    /// The last line's baseline as broken last, from the content box's
    /// top; `None` with no lines. An empty line has none to give: the one
    /// before's (as [`Self::first_baseline`]).
    pub(crate) fn last_baseline(&self) -> Option<f32> {
        self.layout
            .lines()
            .iter()
            .rev()
            .find(|line| self.holds_content(line))
            .map(|line| line.metrics.baseline)
    }

    /// The text nodes with text left here after white space processing,
    /// and the `<br>`s (a node may come more than once).
    pub(crate) fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.sources
            .iter()
            .flatten()
            .map(|source| source.node)
            .chain(self.breaks.iter().map(|&(.., br)| br))
    }

    /// Whether run `brush` is bidi control characters, not content.
    fn is_control(&self, brush: u32) -> bool {
        self.controls.get(brush as usize).copied().unwrap_or(false)
    }

    /// Where run `brush` is among the tags: after those at or before its
    /// first byte.
    fn run_seq(&self, brush: usize) -> usize {
        let start = self.run_starts[brush];
        self.tag_bytes.partition_point(|&byte| byte <= start)
    }

    /// The elements that hold what is at `seq` among the tags (their start
    /// tag before it, their end tag not), outermost first.
    fn holding(&self, seq: usize) -> Vec<usize> {
        let mut within: Vec<usize> = (0..self.elements.len())
            .filter(|&element| {
                let (start, end) = self.element_spans[element];
                start.is_none_or(|start| start < seq) && end.is_none_or(|end| seq <= end)
            })
            .collect();
        within.sort_by(|&a, &b| {
            let ((a_start, a_end), (b_start, b_end)) =
                (self.element_spans[a], self.element_spans[b]);
            a_start
                .cmp(&b_start)
                .then(b_end.is_none().cmp(&a_end.is_none()))
                .then(b_end.cmp(&a_end))
        });
        within
    }

    /// Whether element `outer`'s tags are around `inner`'s (or it is
    /// `inner`): before this content counts as first, after it as last.
    fn contains(&self, outer: usize, inner: usize) -> bool {
        let ((outer_start, outer_end), (inner_start, inner_end)) =
            (self.element_spans[outer], self.element_spans[inner]);
        let starts_before = match (outer_start, inner_start) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(outer), Some(inner)) => outer <= inner,
        };
        let ends_after = match (outer_end, inner_end) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(outer), Some(inner)) => outer >= inner,
        };
        starts_before && ends_after
    }

    /// Where `line`'s content goes once bidi has reordered it, as Blink's
    /// `InlineLayoutStateStack::ComputeInlinePositions` places it: in
    /// visual order from the line's left, each box's left edge before the
    /// leftmost of what it holds on the line, its right edge after the
    /// rightmost. Which edges a box has on the line is by its direction
    /// (its start edge on its left in `ltr`, `BoxData::has_line_left_edge`).
    /// The edges were sized by the same sides, so the line is as long.
    /// White space hanging past the line's content's end is removed, before
    /// a right edge.
    fn place_line(&self, line: &LaidOutLine) -> LinePlacement {
        let (_, content_end) = line_content(&line.metrics, self.layout.is_rtl());
        let count = line.items.len();
        let mut shift = vec![0.0; count];
        let mut within: Vec<Vec<usize>> = vec![Vec::new(); count];
        // The runs and atomic inlines in visual order: the item, its x
        // and width.
        let mut units: Vec<(usize, f32, f32)> = Vec::new();
        // The edges: the item, its tag index, element, whether it is its
        // left edge, and its x.
        let mut edges_met: Vec<(usize, usize, usize, bool, f32)> = Vec::new();
        let mut line_left = f32::INFINITY;
        for (index, item) in line.items.iter().enumerate() {
            match *item {
                LaidOutItem::GlyphRun(ref glyph_run) => {
                    if self.is_control(glyph_run.brush) {
                        continue;
                    }
                    within[index] = self.holding(self.run_seq(glyph_run.brush as usize));
                    let width = glyph_run.advance.min(content_end - glyph_run.offset);
                    units.push((index, glyph_run.offset, width.max(0.0)));
                    line_left = line_left.min(glyph_run.offset);
                }
                LaidOutItem::Atomic {
                    tag_index,
                    x,
                    width,
                    ..
                } => {
                    within[index] = self.holding(tag_index);
                    units.push((index, x, width));
                    line_left = line_left.min(x);
                }
                LaidOutItem::Edge {
                    element,
                    left,
                    tag_index,
                    x,
                    ..
                } => {
                    edges_met.push((index, tag_index, element, left, x));
                    line_left = line_left.min(x);
                }
                LaidOutItem::OutOfFlow { tag_index, x, .. } => {
                    within[index] = self.holding(tag_index);
                    units.push((index, x, 0.0));
                    line_left = line_left.min(x);
                }
                LaidOutItem::Float => {}
            }
        }
        // A box holding nothing on the line is where its first edge is.
        for &(index, tag_index, element, _, x) in &edges_met {
            if units
                .iter()
                .any(|&(unit, ..)| within[unit].contains(&element))
            {
                continue;
            }
            let mut holding = self.holding(tag_index);
            holding.push(element);
            within[index] = holding;
            let at = units.partition_point(|&(unit, ..)| unit < index);
            units.insert(at, (index, x, 0.0));
        }
        // Each box's leftmost and rightmost unit.
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for (at, &(unit, ..)) in units.iter().enumerate() {
            for &element in &within[unit] {
                match spans.iter_mut().find(|span| span.0 == element) {
                    Some(span) => span.2 = at,
                    None => spans.push((element, at, at)),
                }
            }
        }
        let span = |element: usize| spans.iter().find(|span| span.0 == element).copied();
        let has = |element: usize, left: bool| {
            edges_met
                .iter()
                .any(|&(_, _, of, is_left, _)| of == element && is_left == left)
        };
        let mut edges: Vec<(usize, Option<f32>, Option<f32>)> = Vec::new();
        let mut pos = line_left;
        for (at, &(unit, x, width)) in units.iter().enumerate() {
            for &element in &within[unit] {
                if span(element).is_some_and(|span| span.1 == at) && has(element, true) {
                    let edge = Edge::of(&self.elements[element].style, self.percent_base);
                    pos += edge.margin.left;
                    edges.push((element, Some(pos), None));
                    pos += edge.border.left + edge.padding.left;
                }
            }
            shift[unit] = pos - x;
            pos += width;
            for &element in within[unit].iter().rev() {
                if span(element).is_some_and(|span| span.2 == at) && has(element, false) {
                    let edge = Edge::of(&self.elements[element].style, self.percent_base);
                    pos += edge.padding.right + edge.border.right;
                    match edges.iter_mut().find(|placed| placed.0 == element) {
                        Some(placed) => placed.2 = Some(pos),
                        None => edges.push((element, None, Some(pos))),
                    }
                    pos += edge.margin.right;
                }
            }
        }
        LinePlacement {
            shift,
            within,
            edges,
        }
    }

    /// The lines as broken last, offset by `origin` (the content box's
    /// position in the fragment), where each atomic inline's margin box is,
    /// in order, and the text's clusters and glyphs placed meanwhile.
    pub(crate) fn fragments(
        &mut self,
        origin: PointF,
    ) -> (Vec<LineFragment>, Vec<PointF>, TextPlaced) {
        let mut shared = std::mem::take(&mut self.shared_runs);
        let (lines, placed, mut text) = self.fragments_sharing(origin, &mut shared);
        text.runs_made = std::mem::take(&mut shared.made);
        text.space_advances_read = std::mem::take(&mut shared.space_advances_read);
        self.shared_runs = shared;
        (lines, placed, text)
    }

    /// Where its atomic inlines are, from `origin`: [`Self::fragments`]'s,
    /// for a caller that makes no fragments of them.
    pub(crate) fn atomics_placed(&self, origin: PointF) -> Vec<PointF> {
        self.fragments_sharing(origin, &mut SharedRuns::default()).1
    }

    fn fragments_sharing(
        &self,
        origin: PointF,
        shared: &mut SharedRuns,
    ) -> (Vec<LineFragment>, Vec<PointF>, TextPlaced) {
        shared.looked_from.clear();
        shared.looked_from.resize(self.sources.len(), 0);
        let mut lines = Vec::new();
        let mut text = TextPlaced::default();
        let mut placed = vec![origin; self.atomics.len()];
        // How far `position: relative` moves what is in elements
        // (css-position 3, "relative positioning"): theirs added up.
        let offsets: Vec<PointF> = self
            .elements
            .iter()
            .map(|element| relative_offset(&element.style, self.percent_base, self.height))
            .collect();
        let moved = |elements: &[usize]| {
            elements
                .iter()
                .fold(PointF::new(0.0, 0.0), |sum, &element| {
                    PointF::new(sum.x + offsets[element].x, sum.y + offsets[element].y)
                })
        };
        // An element's box moves with it and the elements it is in.
        let box_moved = |element: usize| {
            let within: Vec<usize> = (0..self.elements.len())
                .filter(|&outer| self.contains(outer, element))
                .collect();
            moved(&within)
        };
        // The line's box of `element`, made as something of it is first met
        // (outermost first: what a run or an atomic inline is in is
        // listed so), before the runs so far.
        let line_box = |boxes: &mut Vec<LineBox>, element: usize, runs: usize| -> usize {
            if let Some(at) = boxes.iter().position(|b| b.element == element) {
                return at;
            }
            boxes.push(LineBox {
                moved: box_moved(element),
                paint_before: runs,
                ..LineBox::continued(element)
            });
            boxes.len().saturating_sub(1)
        };
        for line in self.layout.lines() {
            let metrics = &line.metrics;
            let top = origin.y + metrics.block_min_coord;
            let baseline = origin.y + metrics.baseline;
            // White space hanging past the content's end gets no
            // decorations and is in no inline box.
            let (line_start, line_end) = line_content(metrics, self.layout.is_rtl());
            let mut start = origin.x + line_start;
            let mut content_end = origin.x + line_end;
            let (mut text_left, mut text_right) = (f32::INFINITY, f32::NEG_INFINITY);
            let mut runs: Vec<TextFragment> = Vec::new();
            let mut atomic_inlines: Vec<AtomicInline> = Vec::new();
            // The line's in-flow children in order, for `text-overflow`:
            // each run and atomic inline, with its left and right edges.
            let mut children: Vec<(LineChild, f32, f32)> = Vec::new();
            // In the line's visual order, which bidi may have reordered: what
            // a run or an atomic inline is in, its elements, is by where it
            // is in the text.
            let mut boxes: Vec<LineBox> = Vec::new();
            let placement = self.place_line(line);
            for (index, item) in line.items.iter().enumerate() {
                let (within, dx) = (&placement.within[index], placement.shift[index]);
                match *item {
                    LaidOutItem::GlyphRun(ref glyph_run) => {
                        if self.is_control(glyph_run.brush) {
                            continue;
                        }
                        if metrics.hyphen_advance > 0.0 {
                            let left = origin.x + glyph_run.offset + dx;
                            text_left = text_left.min(left);
                            text_right = text_right.max(left + glyph_run.advance);
                        }
                        let mut run = self.text_fragment(
                            glyph_run,
                            PointF::new(origin.x + dx, origin.y),
                            content_end + dx,
                            shared,
                        );
                        for &element in within {
                            let at = line_box(&mut boxes, element, runs.len());
                            let of = self.elements[element].node;
                            let own = run.node == Some(of.node) && run.pseudo == of.pseudo;
                            boxes[at].cover(&run, own);
                        }
                        // The boxes are moved as a whole, after this.
                        run.translate(moved(within));
                        children.push((LineChild::Run(runs.len()), run.x, run.x + run.advance));
                        runs.push(run);
                    }
                    LaidOutItem::Atomic {
                        atomic_index,
                        x,
                        y,
                        width,
                        ..
                    } => {
                        let x = origin.x + x + dx;
                        let by = moved(within);
                        placed[atomic_index] = PointF::new(x + by.x, origin.y + y + by.y);
                        // The elements around it widen to its margin box.
                        for &element in within {
                            let at = line_box(&mut boxes, element, runs.len());
                            boxes[at].left = boxes[at].left.min(x);
                            boxes[at].right = boxes[at].right.max(x + width);
                        }
                        children.push((
                            LineChild::Atomic(atomic_inlines.len()),
                            x + by.x,
                            x + by.x + width,
                        ));
                        atomic_inlines.push(AtomicInline {
                            child: atomic_index,
                            paint_before: runs.len(),
                            after_boxes: boxes.len(),
                            hidden: false,
                        });
                    }
                    LaidOutItem::Edge {
                        element,
                        start,
                        left,
                        ..
                    } => {
                        let at = line_box(&mut boxes, element, runs.len());
                        let line_box = &mut boxes[at];
                        if start {
                            line_box.first = true;
                        } else {
                            line_box.last = true;
                        }
                        // A left edge starts the box where it was placed, a
                        // right one ends it.
                        let placed = placement.edges.iter().find(|placed| placed.0 == element);
                        if left {
                            line_box.left_edge = true;
                            if let Some(&(_, Some(edge_x), _)) = placed {
                                line_box.left = line_box.left.min(origin.x + edge_x);
                                line_box.right = line_box.right.max(line_box.left);
                            }
                        } else {
                            line_box.right_edge = true;
                            if let Some(&(_, _, Some(edge_x))) = placed {
                                line_box.right = line_box.right.max(origin.x + edge_x);
                                line_box.left = line_box.left.min(line_box.right);
                            }
                        }
                    }
                    // Not on the line: its containing block lays it out, or the
                    // line breaking placed it.
                    LaidOutItem::OutOfFlow { .. } | LaidOutItem::Float => {}
                }
            }
            if metrics.hyphen_advance > 0.0
                && let Some((brush, hyphen_baseline)) = line.soft_hyphen_break
                && let Some(Some(fragment)) = self.hyphens.get(brush as usize)
            {
                let x = if self.layout.is_rtl() {
                    if text_left.is_finite() {
                        text_left - fragment.advance
                    } else {
                        start
                    }
                } else if text_right.is_finite() {
                    text_right
                } else {
                    start
                };
                let by = moved(&self.holding(self.run_seq(brush as usize)));
                let at = PointF::new(x, origin.y + hyphen_baseline);
                let mut fragment = fragment.clone();
                let (style, owner) = self.styles[brush as usize].clone();
                fragment.node = owner.map(|owner| owner.node);
                fragment.pseudo = owner.and_then(|owner| owner.pseudo);
                fragment.run = Arc::new(SharedTextRun {
                    style,
                    ..SharedTextRun::clone(&fragment.run)
                });
                fragment.translate(at);
                fragment.translate(by);
                children.push((
                    LineChild::Run(runs.len()),
                    fragment.x,
                    fragment.x + fragment.advance,
                ));
                runs.push(fragment);
            }
            let index = lines.len();
            // A line clamp's last line ends with the ellipsis whether it
            // overflows or not (Blink's `LineTruncator::TruncateLine` for
            // line clamp), placed before the line is aligned: an aligned
            // line moves over by what the ellipsis takes, as far as there is
            // room. The lines after it are hidden.
            let clamped = self.clamp == Some(index);
            // The line's end: its right, its left in `rtl` (the paragraph's
            // direction, Blink's `LineInfo::BaseDirection`).
            let rtl = self.layout.is_rtl();
            if clamped && let Some(ellipsis) = &self.ellipsis {
                let free =
                    metrics.inline_max_coord - metrics.inline_min_coord - (content_end - start);
                // Toward the start, as far as the line was aligned away
                // from it: left, right in `rtl`.
                let away = if rtl {
                    free - metrics.offset
                } else {
                    metrics.offset
                };
                if away > 0.0 && free > 0.0 {
                    let shift = away / free * free.min(ellipsis.advance);
                    let shift = if rtl { -shift } else { shift };
                    let by = PointF::new(-shift, 0.0);
                    for run in &mut runs {
                        run.translate(by);
                    }
                    for (_, left, right) in &mut children {
                        *left -= shift;
                        *right -= shift;
                    }
                    for line_box in &mut boxes {
                        line_box.left -= shift;
                        line_box.right -= shift;
                    }
                    for atomic in &atomic_inlines {
                        placed[atomic.child].x -= shift;
                    }
                    start -= shift;
                    content_end -= shift;
                }
            }
            let boxes = boxes
                .into_iter()
                .map(|line_box| {
                    self.inline_box_fragment(line_box, baseline, (top, top + metrics.line_height))
                })
                .collect();
            // The line's end edge: the block's content box, or the floats
            // beside it.
            let line_end = if rtl {
                origin.x + metrics.inline_min_coord
            } else {
                origin.x + metrics.inline_max_coord
            };
            let overflows = if rtl {
                start < line_end - BREAK_TOLERANCE
            } else {
                content_end > line_end + BREAK_TOLERANCE
            };
            if let Some(ellipsis) = &self.ellipsis
                && (clamped
                    || (self.truncates
                        && matches!(self.broken.as_ref().map(|b| b.0), Some(Some(_)))
                        && overflows))
            {
                truncate_line(
                    ellipsis,
                    line_end,
                    rtl,
                    baseline,
                    &children,
                    &mut runs,
                    &mut atomic_inlines,
                    &mut text.glyphs,
                );
                // A blank clamped line has the ellipsis where it starts
                // (its right in `rtl`).
                if clamped && children.is_empty() {
                    let mut ellipsis = ellipsis.clone();
                    let x = if rtl { start - ellipsis.advance } else { start };
                    ellipsis.translate(PointF::new(x, baseline));
                    runs.push(ellipsis);
                }
            }
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "index < self.layout.line_count()"
            )]
            let last = index + 1 == self.layout.line_count();
            let end = self.line_end(line, &runs, &children, origin, last, shared);
            for run in runs.iter().filter(|run| run.clusters_made()) {
                text.clusters = text.clusters.saturating_add(run.clusters().len());
            }
            lines.push(LineFragment {
                rect: RectF::new(
                    start,
                    top,
                    metrics.advance - metrics.hanging_advance,
                    metrics.line_height,
                ),
                runs,
                boxes,
                atomic_inlines,
                hidden: self.clamp.is_some_and(|clamp| index > clamp),
                end,
            });
        }
        (lines, placed, text)
    }

    /// How `line`, with `runs` and `children`, ends: in a forced break if
    /// it does (a `<br>`'s, or a newline's of its text), else in a soft
    /// wrap, or the end of the content if `last`, its top at `origin`'s y.
    /// `None` without text on it or a `<br>`, or if an atomic inline is
    /// the last thing on it (Chrome 152 draws no box after one but a
    /// `<br>`'s).
    fn line_end(
        &self,
        line: &LaidOutLine,
        runs: &[TextFragment],
        children: &[(LineChild, f32, f32)],
        origin: PointF,
        last: bool,
        shared: &mut SharedRuns,
    ) -> Option<LineEnd> {
        let explicit = line.break_reason == BreakReason::Explicit;
        let text_end = line.text_range.end;
        let text = runs.iter().rposition(|run| run.source.is_some());
        // Where an atomic inline ends, if one is the last thing on the
        // line: white space hanging past it is nothing.
        let atomic_end = children
            .iter()
            .rev()
            .find(|(child, left, right)| matches!(child, LineChild::Atomic(_)) || right > left)
            .and_then(|&(ref child, _, right)| {
                matches!(child, LineChild::Atomic(_)).then_some(right)
            });
        let br = explicit
            .then(|| {
                self.breaks
                    .iter()
                    .find(|&&(at, ..)| at as usize + 1 == text_end)
            })
            .flatten();
        if let Some(&(_, _, br)) = br {
            // The newline's run has no glyphs, but its font: the `<br>`'s.
            let (run_index, brush) = line.break_run?;
            self.layout.shaped_text().runs.get(run_index)?;
            let run = self.shared_run(brush, shared);
            let x = atomic_end
                .or(text.map(|text| runs[text].x + runs[text].advance))
                .unwrap_or(origin.x + line.metrics.inline_min_coord + line.metrics.offset);
            return Some(LineEnd {
                width: run.space_advance(run_index, &mut shared.space_advances_read),
                baseline: origin.y + line.metrics.baseline,
                ascent: run.ascent,
                descent: run.descent,
                style: run.style.clone(),
                node: None,
                at: LineEndAt::Break { br, x },
            });
        }
        if atomic_end.is_some() && !explicit {
            return None;
        }
        let run = text?;
        let fragment = &runs[run];
        let (text, source) = fragment.source.as_ref()?;
        // Where in the text is worked out from the run's clusters when
        // asked: a run with a part of a text node's data has some.
        let text = TextEnd {
            node: *text,
            run,
            x: fragment.x,
            end: fragment.x + fragment.advance,
            start: source.start,
        };
        let at = if explicit {
            LineEndAt::Newline { text, atomic_end }
        } else if last {
            LineEndAt::End(text)
        } else {
            LineEndAt::Wrap(text)
        };
        // In the font of the last of its text, as the next character would
        // be.
        let last_run = match &fragment.glyphs {
            TextGlyphs::Shaped(span) => self
                .layout
                .shaped_text()
                .run_parts(&span.cluster_range)
                .next_back()
                .map_or(span.run_index, |(run, _)| run),
            TextGlyphs::Owned(_) => fragment.run.first_run,
        };
        Some(LineEnd {
            width: fragment
                .run
                .space_advance(last_run, &mut shared.space_advances_read),
            baseline: fragment.baseline,
            ascent: fragment.run.ascent,
            descent: fragment.run.descent,
            style: fragment.run.style.clone(),
            node: fragment.node,
            at,
        })
    }

    /// Where each out-of-flow box here would have been as the lines were
    /// broken last, offset by `origin` (the content box's position in the
    /// fragment), which is `width` wide: its static-position rectangle, that
    /// its self-alignment aligns it in (css-position 3, "static position
    /// rectangle"; Blink's `InlineLayoutAlgorithm::PlaceOutOfFlowObjects`).
    /// One that was inline-level is where it is on its line, from the
    /// line's top to its bottom; one that was block-level would have started
    /// a block there, so it spans the content box, at the start of the next
    /// line if something comes before it on its own.
    pub(crate) fn static_positions(&self, origin: PointF, width: f32) -> Vec<RectF> {
        let mut positions =
            vec![RectF::new(origin.x, origin.y, width, 0.0); self.out_of_flow.len()];
        for line in self.layout.lines() {
            let metrics = &line.metrics;
            let top = origin.y + metrics.block_min_coord;
            // Whether something in flow comes before, on this line.
            let mut content = false;
            let placement = self.place_line(line);
            for (at, item) in line.items.iter().enumerate() {
                match *item {
                    LaidOutItem::GlyphRun(ref glyph_run) => {
                        content |= !self.is_control(glyph_run.brush);
                    }
                    LaidOutItem::Atomic { .. } => content = true,
                    LaidOutItem::Edge { .. } | LaidOutItem::Float => {}
                    LaidOutItem::OutOfFlow { index, x, .. } => {
                        let inline_level = !self.out_of_flow[index].1.is_block_level();
                        positions[index] = if inline_level {
                            RectF::new(
                                origin.x + x + placement.shift[at],
                                top,
                                0.0,
                                metrics.line_height,
                            )
                        } else if content {
                            RectF::new(origin.x, top + metrics.line_height, width, 0.0)
                        } else {
                            RectF::new(origin.x, top, width, 0.0)
                        };
                    }
                }
            }
        }
        positions
    }

    fn text_fragment(
        &self,
        glyph_run: &LaidOutGlyphRun,
        origin: PointF,
        content_end: f32,
        shared: &mut SharedRuns,
    ) -> TextFragment {
        let shaped = self.layout.shaped_text();
        let span = glyph_run.span.clone();
        let brush = glyph_run.brush as usize;
        let owner = self.styles[brush].1;
        let text = &self.sources[brush];
        let run = self.shared_run(glyph_run.brush, shared);
        let x = origin.x + glyph_run.offset;
        let source = text.as_ref().and_then(|text| {
            text.run_source(span.text_range(shaped), &mut shared.looked_from[brush])
        });
        let advance = glyph_run.advance.min(content_end - x).max(0.0);
        TextFragment {
            node: owner.map(|owner| owner.node),
            pseudo: owner.and_then(|owner| owner.pseudo),
            source,
            run,
            // A span of the shaped text the lines share: its glyphs are
            // placed and its clusters made when asked (Blink's
            // `ShapeResultView`).
            glyphs: TextGlyphs::Shaped(span),
            clusters: OnceLock::new(),
            x,
            advance,
            hidden_from: None,
            hidden_before: 0,
            visible_start: 0.0,
            visible_advance: advance,
            baseline: origin.y + glyph_run.baseline,
        }
    }

    /// What the fragments of the text of run `brush` share, from `shared`
    /// or made into it.
    fn shared_run(&self, brush: u32, shared: &mut SharedRuns) -> Arc<SharedTextRun> {
        let shaped = self.layout.shaped_text();
        let index = brush as usize;
        let style = &self.styles[index].0;
        // One kept from an earlier layout is of the shaped text and the
        // style as they were then: tab stops give the shaped text other
        // advances as its lines are broken, and a style that only paints
        // differently is put in place.
        let kept = shared
            .runs
            .get(index)
            .and_then(Option::as_ref)
            .filter(|run| Arc::ptr_eq(&run.shaped, shaped) && Arc::ptr_eq(&run.style, style));
        let make = || {
            // The shaped runs with some of its bytes: from its first byte
            // to the next run's, or the text's end.
            let bytes = self.run_starts[index]
                ..self
                    .run_starts
                    .get(index.saturating_add(1))
                    .copied()
                    .unwrap_or(usize::MAX);
            let first = shaped
                .runs
                .partition_point(|run| run.text_range.end <= bytes.start);
            let end = shaped
                .runs
                .partition_point(|run| run.text_range.start < bytes.end)
                .max(first);
            SharedTextRun::new(
                shaped,
                first..end,
                self.layout.text_metrics(first, self.spans[index]),
                self.sources[index].clone(),
                style,
            )
        };
        if let Some(run) = kept {
            debug_assert!(
                run.same_but_shaped(&make()),
                "a shared text run kept is not what one made now is: {run:?}"
            );
            return Arc::clone(run);
        }
        let made = Arc::new(make());
        shared.made = shared.made.saturating_add(1);
        if shared.runs.len() <= index {
            shared
                .runs
                .resize(self.styles.len().max(index.saturating_add(1)), None);
        }
        shared.runs[index] = Some(Arc::clone(&made));
        made
    }

    /// An element's border box on one line: its horizontal extent, and
    /// vertically its font's content area (ascent and descent around the
    /// baseline) plus padding and border, which don't take room in the
    /// line (CSS 2 § 10.6.1). The font's metrics come from the element's
    /// own text on the line, else from any text inside it, else the box
    /// fills the line.
    fn inline_box_fragment(
        &self,
        line_box: LineBox,
        baseline: f32,
        (line_top, line_bottom): (f32, f32),
    ) -> InlineBoxFragment {
        let element = &self.elements[line_box.element];
        let style = &element.style;
        let edge = Edge::of(style, self.percent_base);
        // Around its text's baseline (`vertical-align`), or the line's.
        let baseline = line_box.baseline.unwrap_or(baseline);
        let (ascent, descent) = line_box
            .metrics
            .unwrap_or((baseline - line_top, line_bottom - baseline));
        let (left_edge, right_edge) = (line_box.left_edge, line_box.right_edge);
        let border = Sides {
            top: style.border.width.top,
            bottom: style.border.width.bottom,
            left: if left_edge {
                style.border.width.left
            } else {
                0.0
            },
            right: if right_edge {
                style.border.width.right
            } else {
                0.0
            },
        };
        let top = baseline - ascent - edge.padding.top - border.top;
        let bottom = baseline + descent + edge.padding.bottom + border.bottom;
        let (left, right) = if line_box.left <= line_box.right {
            (line_box.left, line_box.right)
        } else {
            // Nothing of it on this line but an edge.
            (line_box.left, line_box.left)
        };
        let at = line_box.moved;
        let padding = Sides {
            left: if left_edge { edge.padding.left } else { 0.0 },
            right: if right_edge { edge.padding.right } else { 0.0 },
            ..edge.padding
        };
        InlineBoxFragment {
            node: element.node.node,
            pseudo: element.node.pseudo,
            style: style.clone(),
            rect: RectF::new(left + at.x, top + at.y, right - left, bottom - top),
            border,
            padding,
            first: line_box.first,
            last: line_box.last,
            paint_before: line_box.paint_before,
        }
    }
}

/// How far `position: relative` moves a box in a containing block
/// `width` wide and `height` high (if definite): by `left`, else by minus
/// `right`, and by `top`, else by minus `bottom`; a percentage of an
/// indefinite height is `auto` (css-position 3, "relative positioning").
pub(crate) fn relative_offset(style: &ComputedStyle, width: f32, height: Option<f32>) -> PointF {
    if style.position != Position::Relative {
        return PointF::new(0.0, 0.0);
    }
    let resolve = |v: LengthPercentageOrAuto, base: Option<f32>| match v {
        LengthPercentageOrAuto::Auto => None,
        LengthPercentageOrAuto::LengthPercentage(v) => match v.px() {
            Some(px) => Some(px),
            // A percentage, or a `calc()` with one, needs the base.
            None => base.map(|base| v.resolve(base)),
        },
    };
    let inset = &style.surround.inset;
    let x = resolve(inset.left, Some(width))
        .or_else(|| resolve(inset.right, Some(width)).map(|right| -right))
        .unwrap_or(0.0);
    let y = resolve(inset.top, height)
        .or_else(|| resolve(inset.bottom, height).map(|bottom| -bottom))
        .unwrap_or(0.0);
    PointF::new(x, y)
}

/// One inline element's edges, resolved: margin, border and padding on
/// each side. Percentages are of the containing block's width, vertical
/// ones included (CSS 2 § 8.3, § 8.4).
pub(crate) struct Edge {
    pub(crate) margin: Sides<f32>,
    pub(crate) padding: Sides<f32>,
    pub(crate) border: Sides<f32>,
}

impl Edge {
    pub(crate) fn of(style: &ComputedStyle, percent_base: f32) -> Self {
        let lp = |v: LengthPercentage| v.resolve(percent_base);
        // `auto` margins are 0 on inline boxes (CSS 2 § 10.3.1).
        let lpa = |v: LengthPercentageOrAuto| match v {
            LengthPercentageOrAuto::Auto => 0.0,
            LengthPercentageOrAuto::LengthPercentage(v) => lp(v),
        };
        Self {
            margin: Sides {
                top: lpa(style.surround.margin.top),
                right: lpa(style.surround.margin.right),
                bottom: lpa(style.surround.margin.bottom),
                left: lpa(style.surround.margin.left),
            },
            padding: Sides {
                top: lp(style.surround.padding.top),
                right: lp(style.surround.padding.right),
                bottom: lp(style.surround.padding.bottom),
                left: lp(style.surround.padding.left),
            },
            border: style.border.width,
        }
    }

    /// A content box of `size` grown by padding and border, and margin
    /// too if `with_margin`.
    pub(crate) fn outset(&self, size: SizeF, with_margin: bool) -> SizeF {
        let (m, p, b) = (&self.margin, &self.padding, &self.border);
        let (mx, my) = if with_margin {
            (m.left + m.right, m.top + m.bottom)
        } else {
            (0.0, 0.0)
        };
        SizeF::new(
            size.width + p.left + p.right + b.left + b.right + mx,
            size.height + p.top + p.bottom + b.top + b.bottom + my,
        )
    }

    /// An edge's width: its left side's if `left`, else its right's.
    fn side(&self, left: bool) -> f32 {
        if left { self.left() } else { self.right() }
    }

    fn left(&self) -> f32 {
        self.margin.left + self.border.left + self.padding.left
    }

    fn right(&self) -> f32 {
        self.padding.right + self.border.right + self.margin.right
    }
}

/// Whether `style`'s `direction` is `rtl`: its start edge on the right.
fn is_rtl(style: &ComputedStyle) -> bool {
    style.rare_inherited.direction == computed_style::Direction::Rtl
}

/// Where a line's content starts and ends: white space hanging past its
/// end is removed (css-text phase II). A line broken after a soft hyphen
/// ends with a hyphen, which leaves room for it at its end: on the left of
/// its items in a right-to-left paragraph.
fn line_content(metrics: &LineMetrics, rtl: bool) -> (f32, f32) {
    let hyphen_room = if rtl { metrics.hyphen_advance } else { 0.0 };
    let start = metrics.inline_min_coord + metrics.offset - hyphen_room;
    (start, start + metrics.advance - metrics.hanging_advance)
}

/// A line's content placed after bidi reordering (`place_line`).
struct LinePlacement {
    /// How far each of the line's items moves from where line breaking put it.
    shift: Vec<f32>,
    /// The elements holding each run and atomic inline (and each box
    /// holding nothing but its edges, at its first edge), outermost first.
    within: Vec<Vec<usize>>,
    /// Each box with an edge on the line: where its border box starts,
    /// with its left edge here, and ends, with its right one.
    edges: Vec<(usize, Option<f32>, Option<f32>)>,
}

/// An element's box on the line being built.
struct LineBox {
    element: usize,
    /// Whether the element starts / ends on this line.
    first: bool,
    last: bool,
    /// Whether an edge of it is on its left / right side on this line:
    /// that side's border and padding are drawn (bidi may have put either
    /// edge on either side).
    left_edge: bool,
    right_edge: bool,
    /// The border box's horizontal extent so far.
    left: f32,
    right: f32,
    /// The font's ascent and descent: from the element's own text if any,
    /// else from text inside it.
    metrics: Option<(f32, f32)>,
    own_metrics: bool,
    /// The baseline of that text (`vertical-align` moves it off the
    /// line's); `None` with no text on this line.
    baseline: Option<f32>,
    /// The run it paints before.
    paint_before: usize,
    /// How far `position: relative` moves it: its own, and that of the
    /// elements it is in.
    moved: PointF,
}

impl LineBox {
    /// For element `element`, met on the line: its edges set `first` and
    /// `last`.
    fn continued(element: usize) -> Self {
        Self {
            element,
            first: false,
            last: false,
            left_edge: false,
            right_edge: false,
            left: f32::INFINITY,
            right: f32::NEG_INFINITY,
            metrics: None,
            own_metrics: false,
            baseline: None,
            paint_before: 0,
            moved: PointF::new(0.0, 0.0),
        }
    }

    /// A run inside the element (`own`: directly, not in a descendant):
    /// widen the box to it, and take its font's metrics, preferring the
    /// element's own first run.
    fn cover(&mut self, run: &TextFragment, own: bool) {
        self.left = self.left.min(run.x);
        self.right = self.right.max(run.x + run.advance);
        if own && !self.own_metrics {
            self.metrics = Some((run.ascent(), run.descent()));
            self.baseline = Some(run.baseline);
            self.own_metrics = true;
        } else if self.metrics.is_none() {
            self.metrics = Some((run.ascent(), run.descent()));
            self.baseline = Some(run.baseline);
        }
    }
}

/// A byte range of the processed text, with the style and element of its
/// text, and where a text node's run is in its data.
type RunItem<'a> = (
    std::ops::Range<usize>,
    &'a Arc<ComputedStyle>,
    Option<Owner>,
    Option<TextSource>,
);

/// The runs of the processed text, in order, covering all of it.
type Runs<'a> = Vec<RunItem<'a>>;

fn push_non_atomic_tag(out: &mut Vec<PreparedItem>, meta: &TagMeta, bidi_level: u8) {
    match *meta {
        TagMeta::Open {
            element,
            left,
            tag_index,
        } => out.push(PreparedItem::OpenTag {
            element,
            left,
            tag_index,
            bidi_level,
            width: 0.0,
        }),
        TagMeta::Close {
            element,
            left,
            tag_index,
        } => out.push(PreparedItem::CloseTag {
            element,
            left,
            tag_index,
            bidi_level,
            width: 0.0,
        }),
        TagMeta::OutOfFlow { index, tag_index } => out.push(PreparedItem::OutOfFlow {
            index,
            tag_index,
            bidi_level,
        }),
        TagMeta::Float { index } => out.push(PreparedItem::Float { index, bidi_level }),
        TagMeta::Atomic { .. } => {}
    }
}

/// Where a text node's run is in its data (Blink's `OffsetMapping`, for one
/// node): the characters the run kept, in order, as stretches of ones that
/// follow one another alike (Blink's `OffsetMappingUnit`); white space that
/// collapsed away is in none. And the data's length in UTF-16.
#[derive(Clone, PartialEq)]
pub(crate) struct TextSource {
    node: NodeId,
    kept: Vec<Kept>,
    length: u32,
}

/// Kept characters that follow one another alike: each starts `stride`
/// bytes of the processed text after the one before, and stands for the
/// `units` UTF-16 units of the data after the one before's. Text that was
/// neither collapsed nor transformed is one of these for as long as its
/// characters are as long as one another: all of an ASCII text node.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    /// Its first character's byte offset, and where that one starts in the
    /// data.
    byte: u32,
    start: u32,
    count: u32,
    /// Zero while it is one character.
    stride: u16,
    units: u16,
}

impl Kept {
    /// Its last character's byte offset.
    fn last_byte(&self) -> u32 {
        self.byte.saturating_add(
            self.count
                .saturating_sub(1)
                .saturating_mul(u32::from(self.stride)),
        )
    }

    /// Where its character `index` starts in the data: for its count,
    /// where its last ends.
    fn start_of(&self, index: u32) -> u32 {
        self.start
            .saturating_add(index.saturating_mul(u32::from(self.units)))
    }

    fn end(&self) -> u32 {
        self.start_of(self.count)
    }
}

/// A run's text node and the part of its data the run stands for
/// (`TextFragment::source`).
type RunSource = Option<(NodeId, std::ops::Range<u32>)>;

impl TextSource {
    /// Of `node`, whose data is `length` UTF-16 units, with no character
    /// kept yet.
    fn new(node: NodeId, length: u32) -> Self {
        Self {
            node,
            kept: Vec::new(),
            length,
        }
    }

    /// Keeps a character at `byte`, after those kept, which stands for
    /// `from..to` of the data: one more of the last stretch when it follows
    /// that one's last as they follow one another.
    fn push(&mut self, byte: u32, from: u32, to: u32) {
        // A character is one or two units of the data.
        let units: u16 = base::numerics::saturated_cast(to.saturating_sub(from));
        if let Some(last) = self.kept.last_mut()
            && last.units == units
            && last.end() == from
            && let Some(stride) = byte
                .checked_sub(last.last_byte())
                .and_then(|stride| u16::try_from(stride).ok())
            && stride != 0
            && (last.count == 1 || last.stride == stride)
        {
            last.stride = stride;
            last.count = last.count.saturating_add(1);
            return;
        }
        self.kept.push(Kept {
            byte,
            start: from,
            count: 1,
            stride: 0,
            units,
        });
    }

    /// Keeps `count` ASCII characters, the first at `byte` of the processed
    /// text for unit `from` of the data: what [`Self::push`] does given
    /// each in turn.
    fn push_ascii(&mut self, byte: u32, from: u32, count: u32) {
        // The first two as any character is. After them the last stretch
        // is of characters a byte and a unit apart, or is the second alone:
        // either way the rest go on with it.
        let singly = count.min(2);
        for nth in 0..singly {
            let unit = from.saturating_add(nth);
            self.push(byte.saturating_add(nth), unit, unit.saturating_add(1));
        }
        let rest = count.saturating_sub(singly);
        if rest != 0
            && let Some(last) = self.kept.last_mut()
        {
            last.stride = 1;
            last.count = last.count.saturating_add(rest);
        }
    }

    /// Takes the last kept character away.
    fn pop(&mut self) {
        if let Some(last) = self.kept.last_mut() {
            last.count = last.count.saturating_sub(1);
            match last.count {
                0 => {
                    self.kept.pop();
                }
                // As one kept alone is, so that the same characters are
                // the same stretches however they came to be kept.
                1 => last.stride = 0,
                _ => {}
            }
        }
    }

    /// The same characters, each moved `by` of its byte further into the
    /// text (bytes were inserted before them): kept again one at a time,
    /// as those moved apart are stretches of their own.
    fn moved(&self, mut by: impl FnMut(u32) -> u32) -> Self {
        let mut moved = Self::new(self.node, self.length);
        moved.kept.reserve(self.kept.len());
        for of in &self.kept {
            for index in 0..of.count {
                let byte = of
                    .byte
                    .saturating_add(index.saturating_mul(u32::from(of.stride)));
                moved.push(
                    byte.saturating_add(by(byte)),
                    of.start_of(index),
                    of.start_of(index.saturating_add(1)),
                );
            }
        }
        moved
    }

    /// A glyph run's part of the data, in UTF-16, from where its clusters'
    /// text is (`GlyphSpan::text_range`: logical byte range; `None` without
    /// clusters). A node's runs cover all of its data: what collapsed away
    /// before a character goes with the run before it, before the first with
    /// the first, after the last with the last.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "byte offsets into the text: past u32 only past 4 GB of it"
    )]
    fn run_source(&self, text: Option<std::ops::Range<usize>>, hint: &mut usize) -> RunSource {
        let range = text?;
        // From where the node's run before this one was looked for
        // (`hint`): a line's run starts where the last line's ended.
        let first = self.start_at(range.start as u32, hint);
        let start = if self.kept.first().is_some_and(|of| of.start == first) {
            0
        } else {
            first
        };
        // The next character kept after the run, else the data's end.
        let end = self.start_at(range.end as u32, hint);
        Some((self.node, start..end))
    }

    /// The clusters of `span` of `shaped`, in its data (UTF-16), placed
    /// from the run's start (`TextFragment::clusters`).
    pub(crate) fn clusters(
        &self,
        span: &text::GlyphSpan,
        shaped: &text::ShapedText,
    ) -> Box<[TextCluster]> {
        let mut at = 0.0;
        // Where the last lookup ended: the clusters come in visual order, so
        // in left-to-right text each one starts where the one before ended.
        let mut hint = 0;
        let mut out = Vec::with_capacity(shaped.cluster_count_at_most(&span.cluster_range));
        span.for_each_cluster(shaped, |cluster| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "byte offsets into the text: past u32 only past 4 GB of it"
            )]
            let (first, last) = (
                cluster.text_range.start as u32,
                cluster.text_range.end as u32,
            );
            out.push(TextCluster {
                start: self.start_at(first, &mut hint),
                end: self.end_before(last, &mut hint),
                x: at,
            });
            at += cluster.advance;
        });
        out.into_boxed_slice()
    }

    /// Where `clusters`' first would start, working out that one alone.
    pub(crate) fn first_cluster_start(
        &self,
        span: &text::GlyphSpan,
        shaped: &text::ShapedText,
    ) -> Option<u32> {
        let cluster = span.first_cluster(shaped)?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "byte offsets into the text: past u32 only past 4 GB of it"
        )]
        let first = cluster.text_range.start as u32;
        Some(self.start_at(first, &mut 0))
    }

    /// Where the first character kept at or after `byte` starts in the
    /// data: the data's end past the last. Looked for from `hint`
    /// ([`Self::place_from`]).
    fn start_at(&self, byte: u32, hint: &mut usize) -> u32 {
        let (stretch, index) = self.place_from(byte, hint);
        self.kept
            .get(stretch)
            .map_or(self.length, |of| of.start_of(index))
    }

    /// Where the last character kept before `byte` ends in the data: the
    /// data's end when none is. Looked for from `hint`
    /// ([`Self::place_from`]).
    fn end_before(&self, byte: u32, hint: &mut usize) -> u32 {
        let (stretch, index) = self.place_from(byte, hint);
        match self.kept.get(stretch) {
            Some(of) if index > 0 => of.start_of(index),
            _ => stretch
                .checked_sub(1)
                .and_then(|before| self.kept.get(before))
                .map_or(self.length, Kept::end),
        }
    }

    /// The first character kept at or after `byte`: the stretch it is in
    /// (their number, past the last) and which of the stretch's it is.
    /// Looked for from `hint`, the stretch the last lookup found, which
    /// this one's then becomes: a line's run starts where the last line's
    /// ended, and a cluster where the one before did. A binary search of
    /// all of a long text node's characters, twice a run and twice a
    /// cluster, was most of the time its fragments and its clusters took.
    fn place_from(&self, byte: u32, hint: &mut usize) -> (usize, u32) {
        let (place, _) = self.place_and_searched(byte, *hint);
        *hint = place.0;
        place
    }

    /// [`Self::place_from`] `from`, and how many stretches were searched
    /// for it: none when it is in the one looked at first or the next.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "from - 1 only when from > 0, from + 1 and from + 2 at most a `Vec`'s length \
                  and one more, and a range's start plus a point in it"
    )]
    fn place_and_searched(&self, byte: u32, from: usize) -> ((usize, u32), usize) {
        let kept = &self.kept;
        let search = |range: std::ops::Range<usize>| {
            let searched = range.len();
            let stretch = range.start + kept[range].partition_point(|of| of.last_byte() < byte);
            (stretch, searched)
        };
        // A hint from a longer text is its end.
        let from = from.min(kept.len());
        let (stretch, searched) = match kept.get(from) {
            // Past this one: the next has it, where the lookups go on
            // through the text, or one after is searched for.
            Some(of) if of.last_byte() < byte => match kept.get(from + 1) {
                Some(next) if next.last_byte() < byte => search(from + 2..kept.len()),
                _ => (from + 1, 0),
            },
            // This one, or past the last, unless the one before has it
            // (right-to-left text): those before are searched then.
            _ if from > 0 && kept[from - 1].last_byte() >= byte => search(0..from),
            _ => (from, 0),
        };
        // A stretch's characters are its stride apart: one past its first
        // is as many strides on as cover the bytes between, and a stretch
        // of one has none past its first.
        let index = kept
            .get(stretch)
            .and_then(|of| byte.checked_sub(of.byte).map(|past| (past, of.stride)))
            .map_or(0, |(past, stride)| past.div_ceil(u32::from(stride.max(1))));
        ((stretch, index), searched)
    }

    /// Each kept character: its byte offset, and where it starts and ends
    /// in the data.
    #[cfg(test)]
    fn kept_chars(&self) -> Vec<(u32, u32, u32)> {
        let mut chars = Vec::new();
        for of in &self.kept {
            for index in 0..of.count {
                chars.push((
                    of.byte + index * u32::from(of.stride),
                    of.start_of(index),
                    of.start_of(index + 1),
                ));
            }
        }
        chars
    }

    /// Of `node`, with `chars` kept ([`Self::kept_chars`]).
    #[cfg(test)]
    fn of(node: NodeId, chars: &[(u32, u32, u32)], length: u32) -> Self {
        let mut source = Self::new(node, length);
        for &(byte, from, to) in chars {
            source.push(byte, from, to);
        }
        source
    }
}

/// Where each open and close tag sits in the processed text: a byte offset,
/// and the tag's index in the items.
type Tags = Vec<(usize, usize)>;

/// Whether `c` is one of the bidi control characters
/// [`insert_bidi_controls`] puts in the text.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// The bidi control characters an inline element's `unicode-bidi` puts
/// around its content, by its `direction` (css-writing-modes 4's table;
/// Blink's `InlineItemsBuilder::EnterBidiContext`): those before its
/// start, those after its end; none for `normal`.
fn bidi_controls(style: &ComputedStyle) -> Option<(&'static str, &'static str)> {
    let rtl = style.rare_inherited.direction == computed_style::Direction::Rtl;
    let pick = |ltr: &'static str, rtl_one: &'static str| if rtl { rtl_one } else { ltr };
    Some(match style.unicode_bidi {
        UnicodeBidi::Normal => return None,
        UnicodeBidi::Embed => (pick("\u{202A}", "\u{202B}"), "\u{202C}"),
        UnicodeBidi::Isolate => (pick("\u{2066}", "\u{2067}"), "\u{2069}"),
        UnicodeBidi::BidiOverride => (pick("\u{202D}", "\u{202E}"), "\u{202C}"),
        UnicodeBidi::IsolateOverride => (
            pick("\u{2066}\u{202D}", "\u{2067}\u{202E}"),
            "\u{202C}\u{2069}",
        ),
        UnicodeBidi::Plaintext => ("\u{2068}", "\u{2069}"),
    })
}

/// A bidi control to insert: at a byte of the text, in a slot among the
/// tags there (0 before them all, `2t + 1` right before tag `t`, `2t + 2`
/// right after it, `usize::MAX` after them all), in order among those in
/// the slot (outer embeddings' openings before inner ones' and closings
/// after), with its run's style and element.
type Insertion<'a> = (
    usize,
    usize,
    usize,
    &'static str,
    &'a Arc<ComputedStyle>,
    Option<Owner>,
);

/// `text` with the bidi control characters of the inline elements'
/// `unicode-bidi` around their content (before an element's start tag,
/// after its end tag: its edges are inside), and of the block's
/// `bidi-override` or `isolate-override` around all of it (Blink's
/// `InlineItemsBuilder::EnterBidiContext`, `EnterBlock`): each a run of its
/// own, in the element's style (the block's: in none), of no text, which
/// the bidi algorithm reads and nothing maps back to the DOM. A forced
/// break ends a paragraph and the embeddings in it: they are closed before
/// it and opened again after it (css-writing-modes 3, "bidi embedding
/// breaks"; Blink's `AppendForcedBreak`). Between two forced breaks an
/// element holding no character there gets none: an empty embedding moves
/// nothing, and a line of controls alone would otherwise take the height of text
/// (Blink takes such a line for empty, `LineInfo::IsEmptyLine`). The runs
/// and tags after one move along.
fn insert_bidi_controls<'a>(
    container: &'a Arc<ComputedStyle>,
    items: &'a [InlineItem],
    text: String,
    runs: Runs<'a>,
    tags: Tags,
) -> (String, Runs<'a>, Tags) {
    // Each embedding: where it starts and ends in the text, its tags (none
    // for the block's, and for an element open before this content or
    // after it), its controls, style and element. The block's first, then
    // in the order they open: outer before inner.
    struct Embedding<'a> {
        start: (usize, Option<usize>),
        end: (usize, Option<usize>),
        controls: (&'static str, &'static str),
        style: &'a Arc<ComputedStyle>,
        owner: Option<Owner>,
    }
    let mut embeddings: Vec<Embedding<'a>> = Vec::new();
    if matches!(
        container.unicode_bidi,
        UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride
    ) {
        let rtl = container.rare_inherited.direction == computed_style::Direction::Rtl;
        embeddings.push(Embedding {
            start: (0, None),
            end: (text.len(), None),
            controls: (if rtl { "\u{202E}" } else { "\u{202D}" }, "\u{202C}"),
            style: container,
            owner: None,
        });
    }
    // The elements open, as their start tags are met.
    let mut open: Vec<usize> = Vec::new();
    for (index, &(at, item)) in tags.iter().enumerate() {
        match &items[item] {
            InlineItem::Open(owner, style) => {
                if let Some(controls) = bidi_controls(style) {
                    open.push(embeddings.len());
                    embeddings.push(Embedding {
                        start: (at, Some(index)),
                        end: (text.len(), None),
                        controls,
                        style,
                        owner: Some(*owner),
                    });
                }
            }
            InlineItem::Close(owner, style) => {
                if bidi_controls(style).is_none() {
                    continue;
                }
                match open
                    .iter()
                    .rposition(|&e| embeddings[e].owner == Some(*owner))
                {
                    Some(at_open) => {
                        let e = open.remove(at_open);
                        embeddings[e].end = (at, Some(index));
                    }
                    // Open before this content: from its start, outside
                    // those opened in it.
                    None => {
                        let controls = bidi_controls(style).unwrap_or(("", ""));
                        let first =
                            usize::from(!embeddings.is_empty() && embeddings[0].owner.is_none());
                        embeddings.insert(
                            first,
                            Embedding {
                                start: (0, None),
                                end: (at, Some(index)),
                                controls,
                                style,
                                owner: Some(*owner),
                            },
                        );
                        for e in &mut open {
                            *e = e.saturating_add(1);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if embeddings.is_empty() {
        return (text, runs, tags);
    }
    let mut inserted: Vec<Insertion<'a>> = Vec::new();
    let tag_slot = |tag: usize, after: bool| {
        tag.saturating_mul(2)
            .saturating_add(1)
            .saturating_add(usize::from(after))
    };
    // The paragraphs, between forced breaks.
    let mut paragraphs: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    for (newline, _) in text.match_indices('\n') {
        paragraphs.push((from, newline));
        from = newline.saturating_add(1);
    }
    paragraphs.push((from, text.len()));
    for (depth, embedding) in embeddings.iter().enumerate() {
        let (open, close) = embedding.controls;
        for &(from, to) in &paragraphs {
            let start = embedding.start.0.max(from);
            let end = embedding.end.0.min(to);
            if start >= end {
                continue;
            }
            let (slot, order) = match embedding.start {
                (at, Some(tag)) if at == start => (tag_slot(tag, false), 0),
                _ => (0, depth),
            };
            inserted.push((start, slot, order, open, embedding.style, embedding.owner));
            let (slot, order) = match embedding.end {
                (at, Some(tag)) if at == end => (tag_slot(tag, true), 0),
                _ => (usize::MAX, usize::MAX.saturating_sub(depth)),
            };
            inserted.push((end, slot, order, close, embedding.style, embedding.owner));
        }
    }
    if inserted.is_empty() {
        return (text, runs, tags);
    }
    inserted.sort_by_key(|&(at, slot, order, ..)| (at, slot, order));
    // The bytes inserted before each insertion, and in all.
    let mut before: Vec<usize> = Vec::with_capacity(inserted.len().saturating_add(1));
    before.push(0);
    for &(.., control, _, _) in &inserted {
        before.push(
            before
                .last()
                .map_or(0, |&sum| sum.saturating_add(control.len())),
        );
    }
    // The bytes inserted at or before each point: a text byte comes after
    // every insertion at its offset, a tag after those in slots before it.
    let shift_at = |byte: usize, tag: Option<usize>| -> usize {
        let first = inserted.partition_point(|&(at, ..)| at < byte);
        let at_byte = inserted[first..]
            .iter()
            .take_while(|&&(at, ..)| at == byte)
            .filter(|&&(_, slot, ..)| match tag {
                Some(tag) => slot <= tag_slot(tag, false),
                None => byte < text.len(),
            })
            .count();
        before[first.saturating_add(at_byte)]
    };
    let mut new_text = String::with_capacity(text.len().saturating_add(16));
    let mut new_runs: Runs<'a> = Vec::with_capacity(runs.len().saturating_add(inserted.len()));
    let mut copied = 0;
    for &(at, _, _, control, style, owner) in &inserted {
        new_text.push_str(&text[copied..at]);
        copied = at;
        let start = new_text.len();
        new_text.push_str(control);
        new_runs.push((start..new_text.len(), style, owner, None));
    }
    new_text.push_str(&text[copied..]);
    for (range, style, owner, source) in runs {
        let source = source.map(|source| {
            source.moved(|byte| base::numerics::saturated_cast(shift_at(byte as usize, None)))
        });
        // Cut where controls go inside it, around a forced break (a
        // preserved newline); the pieces keep its source.
        let mut from = range.start;
        let mut source = source;
        for &(at, ..) in &inserted {
            if from < at && at < range.end {
                let start = from.saturating_add(shift_at(from, None));
                let end = start.saturating_add(at.saturating_sub(from));
                new_runs.push((start..end, style, owner, source.clone()));
                from = at;
            }
        }
        let start = from.saturating_add(shift_at(from, None));
        let end = start.saturating_add(range.end.saturating_sub(from));
        new_runs.push((start..end, style, owner, source.take()));
    }
    new_runs.sort_by_key(|(range, ..)| range.start);
    let new_tags = tags
        .iter()
        .enumerate()
        .map(|(index, &(at, item))| (at.saturating_add(shift_at(at, Some(index))), item))
        .collect();
    (new_text, new_runs, new_tags)
}

/// css-text's white space processing, phase I, across element boundaries
/// (like Blink's `InlineItemsBuilder`): the processed text, where `\n` is
/// a forced break, the byte range each item's style covers, and where each
/// tag is. `None` if nothing is left.
///
/// Collapsible spaces fold into one space and are removed at the start of
/// a line and at the end of the content; spaces right before a forced
/// break go too. Spaces left at the end of a wrapped line hang, which
/// [`inline`] handles. Tags are transparent to all of this: `a <b> b` keeps the
/// first space, before the tag, and a removed space takes no tag with it.
fn collapse_white_space(items: &[InlineItem]) -> Option<(String, Runs<'_>, Tags)> {
    let collapsed = collapse_white_space_by(items, true);
    #[cfg(debug_assertions)]
    {
        let each = collapse_white_space_by(items, false);
        let same = match (&collapsed, &each) {
            (None, None) => true,
            (Some((text, runs, tags)), Some((each_text, each_runs, each_tags))) => {
                text == each_text
                    && tags == each_tags
                    && runs.len() == each_runs.len()
                    && runs.iter().zip(each_runs).all(|(run, each)| {
                        run.0 == each.0
                            && Arc::ptr_eq(run.1, each.1)
                            && run.2 == each.2
                            && run.3 == each.3
                    })
            }
            _ => false,
        };
        debug_assert!(
            same,
            "text taken a stretch at a time isn't the text taken a character at a time"
        );
    }
    collapsed
}

/// How many bytes `text` starts with that collapsing keeps as they are,
/// each one byte of the processed text for one UTF-16 unit of the data:
/// ASCII characters that are no white space, and the single spaces between
/// two of them. Such a space is kept under every `white-space`: collapsed
/// with nothing, as it follows a character that is none and is at no
/// line's start, or preserved. So words are taken a sentence at a time.
fn kept_ascii(text: &[u8]) -> usize {
    let plain = |byte: u8| byte.is_ascii() && !is_space(char::from(byte));
    let mut kept = 0_usize;
    loop {
        let rest = text.get(kept..).unwrap_or_default();
        kept = kept.saturating_add(
            rest.iter()
                .position(|&byte| !plain(byte))
                .unwrap_or(rest.len()),
        );
        match text.get(kept..) {
            Some([b' ', next, ..]) if kept != 0 && plain(*next) => kept = kept.saturating_add(1),
            _ => return kept,
        }
    }
}

/// [`collapse_white_space`], with the characters nothing is done to taken a
/// stretch at a time (`stretches`), or each character on its own.
fn collapse_white_space_by(
    items: &[InlineItem],
    stretches: bool,
) -> Option<(String, Runs<'_>, Tags)> {
    // As much room as the items' text: most of it is kept, and each
    // character as it is. Only room asked for: saturating changes nothing.
    let room = items.iter().fold(0_usize, |room, item| match item {
        InlineItem::Text(data, ..) => room.saturating_add(data.len()),
        _ => room.saturating_add(1),
    });
    let mut out = Collapsed {
        items,
        text: String::with_capacity(room),
        runs: Vec::new(),
        tags: Vec::new(),
        last_item: usize::MAX,
    };
    // Whether the last character is a space that collapsing produced.
    let mut last_collapsible = false;
    // At the start of a line, collapsible spaces are removed.
    let mut line_start = true;
    // The character before the current text, for `capitalize` (Blink's
    // `Capitalize` takes it too): a word going on from the previous text
    // node isn't a new one. A break or an atomic inline starts one.
    let mut previous: Option<char> = None;
    for (index, item) in items.iter().enumerate() {
        match item {
            InlineItem::Text(data, style, ..) => {
                let ws = style.white_space_collapse;
                let transform = style.text_transform;
                let word_starts =
                    (transform == TextTransform::Capitalize).then(|| word_starts(data, previous));
                // `-webkit-text-security` draws every character as its
                // mask, spaces too (Blink's `LayoutText::SecureText`).
                let mask = style.rare_inherited.text_security.mask();
                let mut utf16 = 0;
                // Text that is neither masked nor transformed has most of
                // its characters kept as they are: those between two white
                // spaces are taken at once (Blink's `InlineItemsBuilder`
                // appends the text between collapsible spaces whole).
                let plain = stretches && mask.is_none() && transform == TextTransform::None;
                let mut rest: &str = &data[..];
                let mut next_byte = 0_usize;
                loop {
                    if plain {
                        let kept = kept_ascii(rest.as_bytes());
                        if kept != 0 {
                            let (stretch, after) = rest.split_at(kept);
                            out.push_kept_ascii(stretch, index, utf16);
                            utf16 = utf16.saturating_add(base::numerics::saturated_cast(kept));
                            next_byte = next_byte.saturating_add(kept);
                            rest = after;
                            last_collapsible = false;
                            line_start = false;
                        }
                    }
                    let mut chars = rest.chars();
                    let Some(c) = chars.next() else {
                        break;
                    };
                    rest = chars.as_str();
                    let byte = next_byte;
                    next_byte = next_byte.saturating_add(c.len_utf8());
                    let at = utf16;
                    #[expect(
                        clippy::arithmetic_side_effects,
                        clippy::cast_possible_truncation,
                        reason = "a character is one or two UTF-16 units, and a text node's \
                                  data past u32 of them is past 8 GB"
                    )]
                    {
                        utf16 += c.len_utf16() as u32;
                    }
                    if let Some(mask) = mask {
                        out.push(mask, index, at, utf16);
                        last_collapsible = false;
                        line_start = false;
                        continue;
                    }
                    if c == '\r' {
                        continue;
                    }
                    if c == '\n' && ws.preserves_newlines() {
                        if last_collapsible {
                            out.pop();
                        }
                        out.push('\n', index, at, utf16);
                        last_collapsible = false;
                        line_start = true;
                    } else if is_space(c) && ws.collapses_spaces() {
                        if !last_collapsible && !line_start {
                            out.push(' ', index, at, utf16);
                            last_collapsible = true;
                        }
                    } else {
                        // A preserved space or tab, or any other character,
                        // as `text-transform` writes it: every character a
                        // case mapping expands it to maps to it.
                        let c = if c == '\n' { ' ' } else { c };
                        let starts_word = word_starts
                            .as_ref()
                            .is_some_and(|starts| starts.binary_search(&byte).is_ok());
                        for c in transformed(c, transform, starts_word) {
                            out.push(c, index, at, utf16);
                        }
                        last_collapsible = false;
                        line_start = false;
                    }
                }
                out.end_text(index, utf16);
                if let Some(last) = data.chars().next_back() {
                    previous = Some(last);
                }
            }
            InlineItem::Break(..) => {
                if last_collapsible {
                    out.pop();
                }
                out.push('\n', index, 0, 0);
                last_collapsible = false;
                line_start = true;
                previous = None;
            }
            // Spaces collapse across an out-of-flow box (Blink's
            // `InlineItemsBuilder` leaves it out of white space processing).
            InlineItem::Open(..)
            | InlineItem::Close(..)
            | InlineItem::OutOfFlow(..)
            | InlineItem::Float(_) => out.tags.push((out.text.len(), index)),
            // Content: spaces around it don't collapse into each other.
            // Inline layout tracks an in-flow box via the object replacement
            // character at its place in the text (Blink's `InlineItemsBuilder`
            // appends one too), so every offset indexes into the shaped text.
            InlineItem::Atomic(..) => {
                out.tags.push((out.text.len(), index));
                out.push(OBJECT_REPLACEMENT, index, 0, 0);
                last_collapsible = false;
                line_start = false;
                previous = None;
            }
        }
    }
    if last_collapsible {
        out.pop();
    }
    // Nothing to lay out: no text, no atomic inline (one alone still
    // makes a line), and no out-of-flow box or float to place.
    if out.text.is_empty()
        && !out.tags.iter().any(|&(_, item)| {
            matches!(
                items[item],
                InlineItem::Atomic(..) | InlineItem::OutOfFlow(..) | InlineItem::Float(_)
            )
        })
    {
        return None;
    }
    Some((out.text, out.runs, out.tags))
}

/// The processed text as [`collapse_white_space`] writes it, a character at
/// a time: the text, the run of each item that has characters left in it,
/// and where each tag is.
struct Collapsed<'a> {
    items: &'a [InlineItem],
    text: String,
    runs: Runs<'a>,
    tags: Tags,
    /// The item of the last character, while that item's run is the last
    /// one: its next character goes on with the run.
    last_item: usize,
}

impl Collapsed<'_> {
    /// Adds `c`, of `item`, which stands for `from..to` of the item's text
    /// (UTF-16).
    fn push(&mut self, c: char, item: usize, from: u32, to: u32) {
        let start = self.text.len();
        self.text.push(c);
        // An atomic inline's placeholder character belongs to its own
        // `PreparedItem::Atomic`, not a text run.
        if matches!(self.items[item], InlineItem::Atomic(..)) {
            self.last_item = item;
            return;
        }
        self.extend_run(item, start);
        if let Some((.., Some(source))) = self.runs.last_mut() {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a byte offset into the text: past u32 only past 4 GB of it"
            )]
            let start = start as u32;
            source.push(start, from, to);
        }
        self.last_item = item;
    }

    /// Adds `kept`, ASCII characters of the text `item` from `from` of its
    /// data (UTF-16) on, each kept as it is: what [`Self::push`] does given
    /// each in turn.
    fn push_kept_ascii(&mut self, kept: &str, item: usize, from: u32) {
        let start = self.text.len();
        self.text.push_str(kept);
        self.extend_run(item, start);
        if let Some((.., Some(source))) = self.runs.last_mut() {
            source.push_ascii(
                base::numerics::saturated_cast(start),
                from,
                base::numerics::saturated_cast(kept.len()),
            );
        }
        self.last_item = item;
    }

    /// The text from `start` on, just added, is `item`'s: its run goes on,
    /// or starts.
    fn extend_run(&mut self, item: usize, start: usize) {
        match self.runs.last_mut() {
            Some((range, ..)) if item == self.last_item => range.end = self.text.len(),
            // A new run: its item's text node, and the length of its data
            // (counted once a run, not once a character).
            _ => {
                let (style, node, source) = match &self.items[item] {
                    InlineItem::Text(_, style, node, text_node) => {
                        // The length of its data is known once all of it
                        // is read (`end_text`).
                        let source = text_node.map(|node| TextSource::new(node, 0));
                        (style, *node, source)
                    }
                    InlineItem::Break(style, _) => (style, None, None),
                    InlineItem::Open(..)
                    | InlineItem::Close(..)
                    | InlineItem::Atomic(..)
                    | InlineItem::OutOfFlow(..)
                    | InlineItem::Float(_) => {
                        unreachable!("tags and boxes have no run")
                    }
                };
                self.runs
                    .push((start..self.text.len(), style, node, source));
            }
        }
    }

    /// Text `item` is read to its end, `length` UTF-16 units of data: the
    /// run it has now, the last, is of a text node that long. (A run of
    /// its that a removed space left empty is gone, and one is made again
    /// for what it keeps after: it has one at most.)
    fn end_text(&mut self, item: usize, length: u32) {
        if self.last_item == item
            && let Some((.., Some(source))) = self.runs.last_mut()
        {
            source.length = length;
        }
    }

    /// Removes the last character, a space that collapsing produced: tags
    /// after it move back with it, and a run left with nothing goes, so
    /// that no run points at text that isn't its own.
    fn pop(&mut self) {
        let popped = self.text.pop();
        debug_assert_eq!(popped, Some(' '), "only a collapsible space is removed");
        // The space is a text's, so the last run's: nothing made a run
        // after it.
        if let Some((range, .., source)) = self.runs.last_mut() {
            range.end = self.text.len();
            if let Some(source) = source {
                source.pop();
            }
            if range.start == range.end {
                self.runs.pop();
                // Whatever comes next starts a run, the same item's too.
                self.last_item = usize::MAX;
            }
        }
        for tag in &mut self.tags {
            tag.0 = tag.0.min(self.text.len());
        }
    }
}

fn css_line_break_rule(word_break: WordBreak) -> LineBreakRule {
    match word_break {
        WordBreak::Normal | WordBreak::BreakWord => LineBreakRule::Normal,
        WordBreak::BreakAll => LineBreakRule::BreakAll,
        WordBreak::KeepAll => LineBreakRule::KeepAll,
    }
}

/// Converts CSS `style` into an inline [`SpanStyle`] for line breaking and
/// vertical alignment.
fn make_span_style(
    style: &ComputedStyle,
    parent: u32,
    vertical_align: VerticalAlign,
    brush: u32,
    block: BlockText<'_>,
) -> SpanStyle {
    let line_height = match style.line_height {
        LineHeight::Normal => LineHeightSpec::Normal,
        LineHeight::Number(n) => {
            LineHeightSpec::Absolute(LineHeight::number_px(n, style.font.size))
        }
        LineHeight::Px(px) => LineHeightSpec::Absolute(px),
    };
    // Chrome's `word-break: break-word` is `overflow-wrap: anywhere`.
    let overflow_wrap = match (
        style.rare_inherited.overflow_wrap,
        style.rare_inherited.word_break,
    ) {
        (OverflowWrap::Normal, WordBreak::BreakWord) => OverflowWrap::Anywhere,
        (ow, _) => ow,
    };
    SpanStyle {
        parent,
        font_size: style.font.size,
        line_height,
        vertical_align,
        wrap: style.text_wrap_mode == computed_style::TextWrapMode::Wrap,
        break_spaces: style.white_space_collapse == WhiteSpaceCollapse::BreakSpaces,
        overflow_wrap,
        tab_stops: block
            .tabs
            .map(|tabs| tabs.stops(style.rare_inherited.tab_size)),
        soft_hyphens: block.soft_hyphens(style),
        brush,
    }
}

/// What a run's inline style takes from the block it is in, for breaking
/// its lines.
#[derive(Clone, Copy, Default)]
struct BlockText<'a> {
    /// The tab stops, when there are tabs to place.
    tabs: Option<BlockTabs>,
    /// The advance of the hyphen a soft hyphen ends a line with, by the
    /// style of each run with one (`InlineContent::hyphens`).
    hyphens: &'a [(*const ComputedStyle, f32)],
}

impl BlockText<'_> {
    /// How a line may break after a soft hyphen in `style` (css-text 3
    /// § 5.4): not at all with `hyphens: none`, with a hyphen otherwise.
    fn soft_hyphens(self, style: &ComputedStyle) -> SoftHyphens {
        if style.rare_inherited.hyphens == Hyphens::None {
            return SoftHyphens::NoBreak;
        }
        self.hyphens
            .iter()
            .find(|&&(with, _)| std::ptr::eq(with, style))
            .map_or(SoftHyphens::Break, |&(_, advance)| {
                SoftHyphens::Hyphen(advance)
            })
    }
}

/// What tab stops are counted in: the block container's space (CSS Text 3,
/// `tab-size`, as Chrome has it): the space's advance in its font with its
/// letter and word spacing, and half the space, the least a tab advances
/// (Blink's `Font::TabWidth`).
#[derive(Clone, Copy)]
struct BlockTabs {
    space: f32,
    min_advance: f32,
}

impl BlockTabs {
    fn new(cx: &mut TextContext, container: &ComputedStyle) -> Self {
        let mut unspaced = container.clone();
        unspaced.rare_inherited_mut().letter_spacing = None;
        unspaced.rare_inherited_mut().word_spacing = 0.0;
        let shaped = shape_single(cx, " ", &unspaced);
        let advance = shaped
            .clusters(shaped.all_clusters())
            .next()
            .map(|cluster| cluster.advance())
            .unwrap_or(container.font.size / 4.0);
        Self {
            space: advance
                + container.rare_inherited.letter_spacing.unwrap_or(0.0)
                + container.rare_inherited.word_spacing,
            min_advance: advance / 2.0,
        }
    }

    /// The tab stops for text in a style with `tab_size`.
    fn stops(self, tab_size: computed_style::TabSize) -> TabStops {
        TabStops {
            interval: match tab_size {
                computed_style::TabSize::Spaces(spaces) => spaces * self.space,
                computed_style::TabSize::Px(px) => px,
            },
            min_advance: self.min_advance,
        }
    }
}

/// `style`'s `vertical-align` resolved for [`crate::inline`]: a length
/// raises the baseline by that much, a percentage of the box's `line-height`
/// (the font's, for `normal`).
fn vertical_align(cx: &mut TextContext, style: &ComputedStyle) -> VerticalAlign {
    use computed_style::VerticalAlign as Css;
    match style.box_data.vertical_align {
        Css::Baseline => VerticalAlign::Baseline,
        Css::Sub => VerticalAlign::Sub,
        Css::Super => VerticalAlign::Super,
        Css::TextTop => VerticalAlign::TextTop,
        Css::TextBottom => VerticalAlign::TextBottom,
        Css::Middle => VerticalAlign::Middle,
        Css::Top => VerticalAlign::Top,
        Css::Bottom => VerticalAlign::Bottom,
        Css::Length(length) => {
            let mut percent = |p: f32| {
                let line_height = match style.line_height {
                    LineHeight::Px(px) => px,
                    LineHeight::Number(n) => LineHeight::number_px(n, style.font.size),
                    LineHeight::Normal => normal_line_height(cx, style),
                };
                line_height * p / 100.0
            };
            VerticalAlign::Length(match length {
                LengthPercentage::Px(px) => px,
                LengthPercentage::Percent(p) => percent(p),
                LengthPercentage::Calc { px, percent: p, .. } => px + percent(p),
            })
        }
    }
}

/// What a text control is sized by, of `style`'s first font (Blink's
/// `SimpleFontData` and `LayoutTextControl::GetAvgCharWidth`).
pub(crate) struct ControlFontMetrics {
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
    /// The average character's width: `x`'s advance (Blink's when Skia
    /// gives no average, as on Windows), at least rounded (Blink's
    /// `max(width, roundf(width))`); `0`'s for a font whose average is off.
    pub(crate) avg_char_width: f32,
    /// What a text field adds to `size` average characters: the widest
    /// character's room past an average one's (Blink's `max_char_width`,
    /// the font's `head` bounds, rounded), 0 for a font whose average is
    /// off.
    pub(crate) max_char_adjustment: f32,
}

/// A space's advance in `font` at `size` px, by its `hmtx` (Blink's
/// `SimpleFontData::SpaceWidth`); 0 if the font has no space.
fn space_advance(font: &FontData, size: f32) -> f32 {
    use read_fonts::{FontRef, TableProvider};

    let Ok(face) = FontRef::from_index((*font.bytes).as_ref(), font.index) else {
        return 0.0;
    };
    let advance = || {
        let glyph = face.cmap().ok()?.map_codepoint(' ')?;
        let advance = face.hmtx().ok()?.advance(glyph)?;
        let units = face.head().ok()?.units_per_em();
        Some(f32::from(advance) * size / f32::from(units))
    };
    advance().unwrap_or(0.0)
}

pub(crate) fn control_font_metrics(
    cx: &mut TextContext,
    style: &ComputedStyle,
) -> ControlFontMetrics {
    use read_fonts::{FontRef, TableProvider};

    let shaped = shape_single(cx, "x0", style);
    let mut advances = [0.0f32; 2];
    let mut metrics = None;
    let mut x_range = None;
    if let Some(run) = shaped.runs.first() {
        let font = &shaped.fonts[run.font_index];
        x_range = FontRef::from_index(font.blob.data(), font.index)
            .ok()
            .and_then(|face| face.head().ok())
            // Apart as floats: the two ends of 16 bits each may be further
            // apart than 16 bits hold.
            .map(|head| {
                (f32::from(head.x_max()) - f32::from(head.x_min())) / f32::from(head.units_per_em())
            });
        metrics = Some(shaped.run_metrics_kept(&mut cx.fonts, 0));
        let spacing = RunSpacing {
            letter_spacing: run.letter_spacing,
            word_spacing: run.word_spacing,
            extra_word_spacing: 0.0,
        };
        for (advance, cluster) in advances.iter_mut().zip(shaped.clusters(run.clusters())) {
            *advance = cluster.spaced_advance(spacing);
        }
    }
    let (ascent, descent) = metrics.map_or((style.font.size, 0.0), |m| (m.ascent, m.descent));
    let [x, zero] = advances;
    let avg = x.max(x.round());
    // Blink's `HasValidAvgCharWidth`: an average far wider than `0`.
    if zero > 0.0 && avg > zero * 1.7 {
        return ControlFontMetrics {
            ascent,
            descent,
            avg_char_width: zero,
            max_char_adjustment: 0.0,
        };
    }
    let max_char_width = x_range.map_or(0.0, |range| (range * style.font.size).round());
    ControlFontMetrics {
        ascent,
        descent,
        avg_char_width: avg,
        max_char_adjustment: if max_char_width > 0.0 {
            max_char_width - avg
        } else {
            0.0
        },
    }
}

/// `line-height: normal` for `style`: its font's ascent, descent and line
/// gap (Blink's `FontMetrics::LineSpacing`), from the font selected for
/// its text.
fn normal_line_height(cx: &mut TextContext, style: &ComputedStyle) -> f32 {
    let shaped = shape_single(cx, "x", style);
    if shaped.runs.is_empty() {
        return style.font.size;
    }
    let metrics = shaped.run_metrics_kept(&mut cx.fonts, 0);
    metrics.ascent + metrics.descent + metrics.leading
}

/// `text-indent` in px for lines broken at `width` (`None`: no definite
/// width, a percentage is 0).
fn indent_px(indent: LengthPercentage, width: Option<f32>) -> f32 {
    let percent = |percent: f32| width.map_or(0.0, |width| width * percent / 100.0);
    match indent {
        LengthPercentage::Px(px) => px,
        LengthPercentage::Percent(p) => percent(p),
        LengthPercentage::Calc { px, percent: p, .. } => px + percent(p),
    }
}

/// Where the words of `data` start, as byte offsets (UAX #29's word
/// boundaries, with `previous`, the character before `data`, in front so a
/// word going on from it isn't a start): `capitalize` uppercases the first
/// character of each, as Blink's `Capitalize` does.
fn word_starts(data: &str, previous: Option<char>) -> Vec<usize> {
    let (text, offset) = match previous {
        Some(previous) => (format!("{previous}{data}"), previous.len_utf8()),
        None => (data.to_owned(), 0),
    };
    let mut starts = Vec::new();
    let mut start: usize = 0;
    for end in WordSegmenter::new_dictionary(Default::default()).segment_str(&text) {
        if end == 0 {
            continue;
        }
        if let Some(start) = start.checked_sub(offset) {
            starts.push(start);
        }
        start = end;
    }
    starts
}

/// `c` as `text-transform` writes it: itself, or the characters its case
/// mapping gives (`ß` uppercases to `SS`).
fn transformed(c: char, transform: TextTransform, starts_word: bool) -> CaseChars {
    match transform {
        TextTransform::Uppercase => CaseChars::Upper(c.to_uppercase()),
        TextTransform::Capitalize if starts_word => CaseChars::Upper(c.to_uppercase()),
        TextTransform::Lowercase => CaseChars::Lower(c.to_lowercase()),
        TextTransform::None | TextTransform::Capitalize => CaseChars::Same(Some(c)),
    }
}

enum CaseChars {
    Same(Option<char>),
    Upper(std::char::ToUppercase),
    Lower(std::char::ToLowercase),
}

impl Iterator for CaseChars {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        match self {
            Self::Same(c) => c.take(),
            Self::Upper(chars) => chars.next(),
            Self::Lower(chars) => chars.next(),
        }
    }
}

#[cfg(test)]
mod tests {
    use computed_style::WhiteSpace::{self, *};
    use read_fonts::FontRef;
    use read_fonts::types::Tag;
    use text::{AHEM, Blob, FontInfoOverride, LATO, needs_synthetic_bold, scaled_metrics};

    use super::*;

    #[test]
    fn a_font_description_s_metrics_are_those_of_its_first_available_font() {
        // One family with a regular face and a bold one of other metrics.
        let mut fonts = FontContext::new_empty();
        let made = |weight| FontInfoOverride {
            family_name: Some("Made"),
            weight: Some(weight),
            ..FontInfoOverride::default()
        };
        fonts.register_fonts(Blob::new(Arc::new(LATO)), Some(made(FontWeight::NORMAL)));
        fonts.register_fonts(Blob::new(Arc::new(AHEM)), Some(made(FontWeight::BOLD)));
        let description = |family: &str, weight: f32| FontDescription {
            family: Arc::new([gfx::FontFamily::named(family)]),
            size: 20.0,
            weight,
            ..(*ComputedStyle::initial().font).clone()
        };

        let regular = OwnedFont::resolve(&mut fonts, &description("Made", 400.0));
        let bold = OwnedFont::resolve(&mut fonts, &description("Made", 700.0));
        // The face its weight picks, at its size: what a run shaped in that
        // face has.
        assert_eq!(regular.metrics, Some(scaled_metrics(LATO, 0, 20.0, &[])));
        assert_eq!(bold.metrics, Some(scaled_metrics(AHEM, 0, 20.0, &[])));
        assert_ne!(regular.metrics, bold.metrics);
        assert_eq!(regular.families, bold.families);
        assert_eq!(regular.families.len(), 1);
        // None of its families has a font.
        let none = OwnedFont::resolve(&mut fonts, &description("No such", 400.0));
        assert_eq!((none.families.len(), none.metrics), (0, None));
    }

    #[test]
    fn characters_all_alike_are_kept_as_one_value() {
        let mut values: PerCharacter<u32> = PerCharacter::new();
        assert_eq!(values.all(), None);
        assert!(values.each().is_empty());
        values.push(7, 3);
        values.push(7, 0);
        values.push(7, 2);
        assert_eq!(values.all(), Some(7));
        assert!(values.each().is_empty());
        assert_eq!(values.len, 5);
    }

    #[test]
    fn characters_that_differ_are_each_written() {
        let mut values: PerCharacter<u32> = PerCharacter::new();
        values.push(7, 2);
        // None of another value: still all alike.
        values.push(1, 0);
        assert_eq!(values.all(), Some(7));
        values.push(1, 1);
        values.push(7, 2);
        assert_eq!(values.all(), None);
        assert_eq!(values.each(), [7, 7, 1, 7, 7]);
        assert_eq!(values.len, 5);
    }

    fn style(white_space: WhiteSpace) -> Arc<ComputedStyle> {
        let (white_space_collapse, text_wrap_mode) = white_space.longhands();
        Arc::new(ComputedStyle {
            white_space_collapse,
            text_wrap_mode,
            ..ComputedStyle::initial()
        })
    }

    fn text(ws: WhiteSpace, data: &str) -> InlineItem {
        InlineItem::Text(data.into(), style(ws), None, None)
    }

    /// The processed text, and each run's text.
    fn collapse(items: &[InlineItem]) -> Option<(String, Vec<String>)> {
        let (text, runs, _) = collapse_white_space(items)?;
        let runs = runs
            .iter()
            .map(|(r, ..)| text[r.clone()].to_owned())
            .collect();
        Some((text, runs))
    }

    /// The processed text with each tag shown as `<n>` or `</n>`.
    fn with_tags(items: &[InlineItem]) -> String {
        let (text, _, tags) = collapse_white_space(items).unwrap();
        let mut out = String::new();
        let mut rest = 0;
        for (offset, item) in tags {
            out.push_str(&text[rest..offset]);
            rest = offset;
            out.push_str(&match &items[item] {
                InlineItem::Open(..) => format!("<{item}>"),
                InlineItem::Close(..) => format!("</{item}>"),
                _ => unreachable!(),
            });
        }
        out.push_str(&text[rest..]);
        out
    }

    fn open() -> InlineItem {
        InlineItem::Open(Owner::element(NodeId::from_raw(1)), style(Normal))
    }

    fn close() -> InlineItem {
        InlineItem::Close(Owner::element(NodeId::from_raw(1)), style(Normal))
    }

    fn transformed_text(transform: TextTransform, data: &str) -> InlineItem {
        let style = Arc::new(ComputedStyle {
            text_transform: transform,
            ..ComputedStyle::initial()
        });
        InlineItem::Text(data.into(), style, None, None)
    }

    /// `text-transform` as css-text 3 has it: `uppercase` and `lowercase`
    /// with the full case mappings (`ß` to `SS`), `capitalize` the first
    /// character of each word (after punctuation too), a word going on
    /// from the previous text node not starting again; a break starts
    /// one.
    #[test]
    fn text_is_transformed() {
        use TextTransform::*;
        let one = |transform, data: &str| collapse(&[transformed_text(transform, data)]).unwrap().0;
        assert_eq!(one(Uppercase, "straße"), "STRASSE");
        assert_eq!(one(Lowercase, "ÀB"), "àb");
        assert_eq!(
            one(Capitalize, "hello  world-wide (x) 3rd"),
            "Hello World-Wide (X) 3rd"
        );
        assert_eq!(
            collapse(&[
                transformed_text(Capitalize, "he"),
                transformed_text(Capitalize, "llo wor"),
                transformed_text(Capitalize, "ld"),
            ])
            .unwrap()
            .0,
            "Hello World"
        );
        assert_eq!(
            collapse(&[
                transformed_text(Capitalize, "a"),
                InlineItem::Break(style(Normal), NodeId::from_raw(9)),
                transformed_text(Capitalize, "b"),
            ])
            .unwrap()
            .0,
            "A\nB"
        );
    }

    /// A character a case mapping expands maps to its source: each
    /// character produced has the source character's offsets.
    #[test]
    fn an_expanded_character_keeps_its_source() {
        let style = Arc::new(ComputedStyle {
            text_transform: TextTransform::Uppercase,
            ..ComputedStyle::initial()
        });
        let items = [InlineItem::Text(
            "aß".into(),
            style,
            None,
            Some(NodeId::from_raw(1)),
        )];
        let (text, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!(text, "ASS");
        let source = runs[0].3.as_ref().unwrap();
        assert_eq!(source.kept_chars(), [(0, 0, 1), (1, 1, 2), (2, 1, 2)]);
        assert_eq!(source.length, 2);
    }

    /// Text that collapsing keeps as it is is taken a sentence at a time:
    /// words, and the single spaces between two of them.
    #[test]
    fn words_and_the_single_spaces_between_them_are_kept_at_once() {
        let kept = |text: &str| kept_ascii(text.as_bytes());
        assert_eq!(kept("ab cd e"), 7);
        assert_eq!(kept(""), 0);
        // Not a space before another, nor one the text ends or starts
        // with: what becomes of those follows from what is around them.
        assert_eq!(kept("ab  cd"), 2);
        assert_eq!(kept("ab cd "), 5);
        assert_eq!(kept(" ab"), 0);
        // Nor other white space, nor a space before a longer character,
        // which is no part of it.
        assert_eq!(kept("ab\tcd"), 2);
        assert_eq!(kept("a\nb"), 1);
        assert_eq!(kept("ab \u{E9}"), 2);
        assert_eq!(kept("ab c\u{E9}"), 4);
    }

    /// A run's source knows how long its text node's data is, in UTF-16:
    /// all of it, what collapsed away and what is past the last kept too.
    #[test]
    fn a_run_s_source_has_the_length_of_its_text_node_s_data() {
        let text = |data: &str, white_space, node| {
            InlineItem::Text(
                data.into(),
                style(white_space),
                None,
                Some(NodeId::from_raw(node)),
            )
        };
        let items = [
            text("a", Normal, 1),
            // Its space is removed before the break, and with it the run
            // it had: the one made after is the one that has the length.
            text(" \nb", PreLine, 2),
            text(" \u{1F600} c  ", Normal, 3),
        ];
        let (collapsed, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!(collapsed, "a\nb \u{1F600} c");
        let lengths: Vec<u32> = runs
            .iter()
            .map(|run| run.3.as_ref().unwrap().length)
            .collect();
        assert_eq!(lengths, [1, 3, 7]);

        // A text none of which is kept has no run: the run before it is
        // another text node's, as long as that one's data still.
        let items = [text("a ", Normal, 1), text("   ", Normal, 2)];
        let (collapsed, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!((collapsed.as_str(), runs.len()), ("a", 1));
        assert_eq!(runs[0].3.as_ref().unwrap().length, 2);
    }

    #[test]
    fn tags_keep_their_place_through_collapsing() {
        // `a <b> b</b>`: the space before the tag stays, the one after goes.
        assert_eq!(
            with_tags(&[text(Normal, "a "), open(), text(Normal, " b"), close()]),
            "a <1>b</3>"
        );
        // A space right before a close tag stays inside the element.
        assert_eq!(
            with_tags(&[open(), text(Normal, "a "), close(), text(Normal, " b")]),
            "<0>a </2>b"
        );
        // Spaces removed at the end, or before a forced break, don't take
        // the tags after them along.
        assert_eq!(
            with_tags(&[text(Normal, "a "), close(), open()]),
            "a</1><2>"
        );
        let br = InlineItem::Break(style(Normal), NodeId::from_raw(9));
        assert_eq!(
            with_tags(&[text(Normal, "a "), close(), br, text(Normal, "b")]),
            "a</1>\nb"
        );
        // Tags alone are nothing to lay out.
        assert!(InlineItem::is_collapsible_space_only(&[open(), close()]));
    }

    /// A text with a text node: its run keeps where each character is in
    /// the node's data.
    fn node_text(ws: WhiteSpace, data: &str, node: u32) -> InlineItem {
        InlineItem::Text(data.into(), style(ws), None, Some(NodeId::from_raw(node)))
    }

    /// Each run's byte range, its text node and its characters' places.
    fn runs_of(items: &[InlineItem]) -> (String, Vec<RunPlaces>) {
        let (text, runs, _) = collapse_white_space(items).unwrap();
        let runs = runs
            .into_iter()
            .map(|(range, _, _, source)| {
                let (node, chars) =
                    source.map_or((None, Vec::new()), |s| (Some(s.node), s.kept_chars()));
                (range, node, chars)
            })
            .collect();
        (text, runs)
    }

    type RunPlaces = (std::ops::Range<usize>, Option<NodeId>, Vec<(u32, u32, u32)>);

    #[test]
    fn a_removed_space_leaves_the_runs_with_their_own_text() {
        let n = |raw| Some(NodeId::from_raw(raw));
        let br = || InlineItem::Break(style(Normal), NodeId::from_raw(9));

        // The space ends a run that goes on without it: the run is shorter,
        // and has no place for the space.
        let (text, runs) = runs_of(&[node_text(Normal, "a ", 1), br(), node_text(Normal, "b", 2)]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..2, None, vec![]),
                (2..3, n(2), vec![(2, 0, 1)]),
            ]
        );

        // The space is all of a run: the run goes, and the text after the
        // break is a run of its own, not the removed one's.
        let (text, runs) = runs_of(&[
            node_text(Normal, "a", 1),
            node_text(Normal, " ", 2),
            br(),
            node_text(Normal, "b", 3),
        ]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..2, None, vec![]),
                (2..3, n(3), vec![(2, 0, 1)]),
            ]
        );

        // A text whose first space is removed by its own preserved newline
        // starts again at the newline, with the places of what it kept.
        let (text, runs) = runs_of(&[node_text(Normal, "a", 1), node_text(PreLine, " \nb", 2)]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..3, n(2), vec![(1, 1, 2), (2, 2, 3)]),
            ]
        );

        // The space of the text before, removed by the next text's newline
        // before that text has any character.
        let (text, runs) = runs_of(&[node_text(Normal, "a ", 1), node_text(PreLine, "\nb", 2)]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..3, n(2), vec![(1, 0, 1), (2, 1, 2)]),
            ]
        );

        // At the end of the content, with characters of two and three
        // bytes before it: byte offsets, and UTF-16 places.
        let (text, runs) = runs_of(&[node_text(Normal, "\u{E9}\u{2014}\u{1F600} ", 1)]);
        assert_eq!(text, "\u{E9}\u{2014}\u{1F600}");
        assert_eq!(runs, [(0..9, n(1), vec![(0, 0, 1), (2, 1, 2), (5, 2, 4)])]);

        // A run that is all a space at the end of the content goes.
        let (text, runs) = runs_of(&[node_text(Normal, "a", 1), node_text(Normal, " ", 2)]);
        assert_eq!(text, "a");
        assert_eq!(runs, [(0..1, n(1), vec![(0, 0, 1)])]);
    }

    #[test]
    fn tags_are_at_bytes_of_the_text() {
        // After characters of two and three bytes.
        assert_eq!(
            with_tags(&[
                text(Normal, "\u{E9}\u{2014} "),
                open(),
                text(Normal, "b"),
                close()
            ]),
            "\u{E9}\u{2014} <1>b</3>"
        );
        let (_, _, tags) = collapse_white_space(&[
            text(Normal, "\u{E9}\u{2014} "),
            open(),
            text(Normal, "b"),
            close(),
        ])
        .unwrap();
        assert_eq!(tags, [(6, 1), (7, 3)]);
        // Tags after a removed space move back to where the text ends,
        // those before it stay.
        let br = InlineItem::Break(style(Normal), NodeId::from_raw(9));
        let (text, _, tags) = collapse_white_space(&[
            open(),
            text(Normal, "\u{E9} "),
            close(),
            open(),
            br,
            close(),
        ])
        .unwrap();
        assert_eq!(text, "\u{E9}\n");
        assert_eq!(tags, [(0, 0), (2, 2), (2, 3), (3, 5)]);
    }

    #[test]
    fn collapsing_spaces() {
        assert_eq!(collapse(&[text(Normal, "  a \t\n  b  ")]).unwrap().0, "a b");
        // Across element boundaries: a space after a space goes, wherever
        // it is.
        let (all, runs) =
            collapse(&[text(Normal, "a "), text(Normal, " b"), text(Normal, " c ")]).unwrap();
        assert_eq!(all, "a b c");
        assert_eq!(runs, ["a ", "b", " c"]);
        // Nothing left.
        assert!(collapse(&[text(Normal, " \n "), text(Nowrap, "\t")]).is_none());
    }

    #[test]
    fn preserving_spaces_and_newlines() {
        assert_eq!(
            collapse(&[text(Pre, "  a  \n b ")]).unwrap().0,
            "  a  \n b "
        );
        assert_eq!(collapse(&[text(PreWrap, "a\r\nb")]).unwrap().0, "a\nb");
        // pre-line keeps newlines but not the spaces around them.
        assert_eq!(collapse(&[text(PreLine, " a  \n  b ")]).unwrap().0, "a\nb");
        // A collapsible space after a preserved one stays.
        assert_eq!(
            collapse(&[text(Pre, "a "), text(Normal, " b")]).unwrap().0,
            "a  b"
        );
    }

    #[test]
    fn forced_breaks() {
        let br = InlineItem::Break(style(Normal), NodeId::from_raw(9));
        let (all, runs) = collapse(&[text(Normal, "a "), br, text(Normal, " b")]).unwrap();
        // The space before the break and after it (line start) both go.
        assert_eq!(all, "a\nb");
        assert_eq!(runs, ["a", "\n", "b"]);
        assert!(!InlineItem::is_collapsible_space_only(&[
            InlineItem::Break(style(Normal), NodeId::from_raw(9))
        ]));
        assert!(InlineItem::is_collapsible_space_only(&[text(
            Normal, " \n "
        )]));
        assert!(!InlineItem::is_collapsible_space_only(&[text(Pre, " ")]));
    }

    /// Lato with some of its tables replaced or added. The directory stays
    /// sorted by tag, which table lookups rely on; checksums are left at 0,
    /// which nothing here reads.
    fn lato_with(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let lato = FontRef::new(LATO).unwrap();
        let mut all: Vec<(Tag, Vec<u8>)> = lato
            .table_directory()
            .table_records()
            .iter()
            .map(|record| record.tag())
            .filter(|tag| !tables.iter().any(|(t, _)| Tag::new(t) == *tag))
            .map(|tag| (tag, lato.table_data(tag).unwrap().as_bytes().to_vec()))
            .chain(
                tables
                    .iter()
                    .map(|(tag, data)| (Tag::new(tag), data.clone())),
            )
            .collect();
        all.sort_by_key(|(tag, _)| *tag);
        let mut font = Vec::new();
        font.extend(0x0001_0000u32.to_be_bytes());
        font.extend((all.len() as u16).to_be_bytes());
        // searchRange, entrySelector, rangeShift: unused by read-fonts.
        font.extend([0; 6]);
        let mut offset = 12 + 16 * all.len();
        for (tag, data) in &all {
            font.extend(tag.to_be_bytes());
            font.extend(0u32.to_be_bytes());
            font.extend((offset as u32).to_be_bytes());
            font.extend((data.len() as u32).to_be_bytes());
            offset += data.len().next_multiple_of(4);
        }
        for (_, data) in &all {
            font.extend(data);
            font.resize(font.len().next_multiple_of(4), 0);
        }
        font
    }

    #[test]
    fn synthetic_bold_needs_a_bold_weight_on_a_lighter_face() {
        assert!(needs_synthetic_bold(700.0, LATO, 0));
        assert!(needs_synthetic_bold(600.0, LATO, 0));
        assert!(!needs_synthetic_bold(599.0, LATO, 0));
        // The rebuilt font below still reads as Lato Medium.
        assert!(needs_synthetic_bold(700.0, &lato_with(&[]), 0));

        // A semibold face (usWeightClass at offset 4 of OS/2) is bold enough.
        let mut os2 = FontRef::new(LATO)
            .unwrap()
            .table_data(Tag::new(b"OS/2"))
            .unwrap()
            .as_bytes()
            .to_vec();
        os2[4..6].copy_from_slice(&600u16.to_be_bytes());
        assert!(!needs_synthetic_bold(
            700.0,
            &lato_with(&[(b"OS/2", os2)]),
            0
        ));

        // A `wght` axis gives the weight; fontique sets it.
        let fvar = [
            &[0, 1, 0, 0][..],          // version 1.0
            &[0, 16, 0, 2],             // axesArrayOffset, reserved
            &[0, 1, 0, 20, 0, 0, 0, 8], // 1 axis of 20 bytes, no instances
            b"wght",
            &(100u32 << 16).to_be_bytes(),
            &(500u32 << 16).to_be_bytes(),
            &(900u32 << 16).to_be_bytes(),
            &[0, 0, 1, 0], // flags, axisNameID 256
        ]
        .concat();
        assert!(!needs_synthetic_bold(
            700.0,
            &lato_with(&[(b"fvar", fvar)]),
            0
        ));
    }

    /// Two text fragments are the same when they are the same by value:
    /// each thing a fragment has, its run's too, makes two differ, but for
    /// which shaped text their glyphs are of and whether their clusters
    /// were worked out.
    #[test]
    fn text_fragments_are_compared_by_value() {
        let cx = &mut TextContext::new(true);
        let style = Arc::new(ComputedStyle::default());
        // An ellipsis has its own glyphs.
        let owned = ellipsis_fragment(cx, &style);
        assert!(matches!(owned.glyphs, TextGlyphs::Owned(_)));
        // A span of a shaped text, of a text node's data.
        let shaped = shape_single(cx, "ab", &style);
        let span = |clusters: std::ops::Range<usize>| {
            let at = |index| shaped.position_for_testing(index);
            TextGlyphs::Shaped(::text::GlyphSpan {
                run_index: 0,
                cluster_range: at(clusters.start)..at(clusters.end),
                is_rtl: false,
                spacing: RunSpacing {
                    letter_spacing: 0.0,
                    word_spacing: 0.0,
                    extra_word_spacing: 0.0,
                },
            })
        };
        // A text node's data, each character kept.
        let text_of = |data: &str| {
            let chars: Vec<_> = (0..data.len() as u32).map(|at| (at, at, at + 1)).collect();
            Arc::new(TextSource::of(
                NodeId::from_raw(7),
                &chars,
                data.len() as u32,
            ))
        };
        let metrics = shaped.run_metrics_kept(&mut cx.fonts, 0);
        let source = text_of("ab");
        let base = TextFragment {
            node: Some(NodeId::from_raw(3)),
            pseudo: None,
            source: Some((NodeId::from_raw(7), 0..2)),
            run: Arc::new(SharedTextRun::new(
                &shaped,
                0..1,
                metrics,
                Some(source.clone()),
                &style,
            )),
            glyphs: span(0..2),
            clusters: OnceLock::new(),
            x: 1.0,
            advance: 2.0,
            hidden_from: None,
            hidden_before: 0,
            visible_start: 0.0,
            visible_advance: 2.0,
            baseline: 3.0,
        };
        assert_eq!(base, base.clone());

        // What is not compared.
        let mut same = base.clone();
        assert_eq!(same.clusters().len(), 2);
        assert!(same.clusters_made() && !base.clusters_made());
        assert_eq!(same, base);
        // Another run of the same values.
        same.run = Arc::new(SharedTextRun::clone(&base.run));
        assert_eq!(same, base);
        // Another shaped text of the same glyphs and clusters, and another
        // text source of the same text.
        let again = Arc::new(ShapedText::clone(&shaped));
        let run = Arc::make_mut(&mut same.run);
        run.shaped = again;
        run.text = Some(text_of("ab"));
        run.style = Arc::new(ComputedStyle::default());
        run.fonts[0].space_advance = OnceLock::from(5.0);
        assert_eq!(same, base);

        // What is.
        type Change = fn(&mut TextFragment);
        let changes: [(&str, Change); 12] = [
            ("node", |f| f.node = None),
            ("pseudo", |f| f.pseudo = Some(PseudoId::Before)),
            ("source", |f| f.source = Some((NodeId::from_raw(7), 0..1))),
            ("x", |f| f.x += 1.0),
            ("advance", |f| f.advance += 1.0),
            ("hidden_from", |f| f.hidden_from = Some(1)),
            ("hidden_before", |f| f.hidden_before = 1),
            ("visible_start", |f| f.visible_start += 1.0),
            ("visible_advance", |f| f.visible_advance += 1.0),
            ("baseline", |f| f.baseline += 1.0),
            ("glyphs", |f| {
                f.glyphs = TextGlyphs::Owned(Arc::from([(1, PointF::new(0.0, 0.0))]));
            }),
            ("no glyphs", |f| {
                f.glyphs = TextGlyphs::Owned(Arc::default())
            }),
        ];
        for (what, change) in changes {
            let mut other = base.clone();
            change(&mut other);
            assert_ne!(other, base, "{what}");
        }
        // A part of the same shaped text, and the same part of another.
        let mut other = base.clone();
        other.glyphs = span(0..1);
        assert_ne!(other, base);
        let mut other = base.clone();
        Arc::make_mut(&mut other.run).shaped = shape_single(cx, "ac", &style);
        assert_ne!(other, base);
        // The same glyph of another cluster of the same shaped text.
        let doubled = shape_single(cx, "aa", &style);
        let (mut first, mut second) = (base.clone(), base.clone());
        Arc::make_mut(&mut first.run).shaped = doubled.clone();
        Arc::make_mut(&mut second.run).shaped = doubled;
        let part = |from: usize| match span(from..from + 1) {
            TextGlyphs::Shaped(span) => span,
            TextGlyphs::Owned(_) => unreachable!(),
        };
        first.glyphs = TextGlyphs::Shaped(part(0));
        second.glyphs = TextGlyphs::Shaped(part(1));
        assert_eq!(
            part(0).glyphs(&first.run.shaped),
            part(1).glyphs(&first.run.shaped)
        );
        assert_ne!(first, second);
        // Glyphs of its own are the same by value, and never a span's:
        // they have no clusters, asked or not.
        assert!(owned.clusters().is_empty() && !owned.clusters_made());
        assert_eq!(owned, owned.clone());
        let mut other = owned.clone();
        other.glyphs = TextGlyphs::Owned(Arc::default());
        assert_ne!(other, owned);
        let mut other = owned.clone();
        other.glyphs = base.glyphs.clone();
        assert_ne!(other, owned);

        type RunChange = fn(&mut SharedTextRun);
        let run_changes: [(&str, RunChange); 16] = [
            ("text", |r| r.text = None),
            ("text of another", |r| {
                r.text = Some(Arc::new(TextSource::of(
                    NodeId::from_raw(7),
                    &[(0, 0, 1), (1, 2, 3)],
                    3,
                )));
            }),
            ("first_run", |r| r.first_run += 1),
            ("fonts", |r| r.fonts = Box::default()),
            ("font", |r| r.fonts[0].font.index += 1),
            ("font_size", |r| r.font_size += 1.0),
            ("embolden", |r| r.fonts[0].embolden = !r.fonts[0].embolden),
            ("skew", |r| r.fonts[0].skew += 1.0),
            ("variations", |r| {
                r.fonts[0].variations = Arc::from([gfx::FontVariation {
                    tag: *b"wght",
                    value: 500.0,
                }]);
            }),
            ("ascent", |r| r.ascent += 1.0),
            ("descent", |r| r.descent += 1.0),
            ("underline_offset", |r| r.underline_offset += 1.0),
            ("underline_size", |r| r.underline_size += 1.0),
            ("strikethrough_offset", |r| r.strikethrough_offset += 1.0),
            ("strikethrough_size", |r| r.strikethrough_size += 1.0),
            ("style", |r| {
                r.style = Arc::new(ComputedStyle {
                    color: computed_style::ComputedColor::Rgba(gfx::Color::rgb(1, 2, 3)),
                    ..ComputedStyle::default()
                });
            }),
        ];
        for (what, change) in run_changes {
            let mut other = base.clone();
            change(Arc::make_mut(&mut other.run));
            assert_ne!(other, base, "{what}");
        }
        // One of no text node and one of a text node, either way.
        let mut none = base.clone();
        Arc::make_mut(&mut none.run).text = None;
        assert_ne!(base, none);
        let mut again = none.clone();
        again.run = Arc::new(SharedTextRun::clone(&none.run));
        assert_eq!(none, again);
    }

    /// Kept characters of several kinds, each by its byte offset and its
    /// part of the data: a byte each from byte 5; ones of a byte, of three
    /// and after a gap; none; one; ones white space collapsed away between;
    /// one a case mapping made two of; and ones of two units of the data.
    fn kept_of_several_kinds() -> Vec<Vec<(u32, u32, u32)>> {
        let each_a_unit = |bytes: &[u32]| -> Vec<(u32, u32, u32)> {
            (0..)
                .zip(bytes)
                .map(|(at, &byte)| (byte, at, at + 1))
                .collect()
        };
        vec![
            each_a_unit(&(5..25).collect::<Vec<_>>()),
            each_a_unit(&[5, 6, 7, 10, 13, 16, 17, 30, 31]),
            Vec::new(),
            each_a_unit(&[9]),
            vec![(0, 0, 1), (1, 1, 2), (2, 5, 6), (3, 6, 7), (4, 9, 10)],
            vec![(0, 0, 1), (1, 1, 2), (2, 1, 2), (3, 2, 3)],
            vec![(0, 0, 2), (4, 2, 4), (8, 4, 6), (12, 6, 7), (13, 7, 8)],
        ]
    }

    fn source_of(chars: &[(u32, u32, u32)]) -> TextSource {
        TextSource::of(NodeId::from_raw(1), chars, 99)
    }

    /// Each stretch's first byte, where it starts in the data, how many
    /// characters it is, how far apart and of how many units each.
    fn stretches(source: &TextSource) -> Vec<(u32, u32, u32, u16, u16)> {
        source
            .kept
            .iter()
            .map(|of| (of.byte, of.start, of.count, of.stride, of.units))
            .collect()
    }

    #[test]
    fn kept_characters_that_follow_one_another_alike_are_one_stretch() {
        let kinds = kept_of_several_kinds();
        let kept: Vec<_> = kinds
            .iter()
            .map(|chars| stretches(&source_of(chars)))
            .collect();
        // All of a text of a byte and a unit each.
        assert_eq!(kept[0], [(5, 0, 20, 1, 1)]);
        // Ones as far apart as one another, whatever is between them: the
        // one after two is theirs when it is as far on.
        assert_eq!(
            kept[1],
            [
                (5, 0, 3, 1, 1),
                (10, 3, 3, 3, 1),
                (17, 6, 2, 13, 1),
                (31, 8, 1, 0, 1)
            ]
        );
        assert_eq!(kept[2], []);
        assert_eq!(kept[3], [(9, 0, 1, 0, 1)]);
        // What collapsed away is between two stretches.
        assert_eq!(kept[4], [(0, 0, 2, 1, 1), (2, 5, 2, 1, 1), (4, 9, 1, 0, 1)]);
        // The second of the two a character became starts where the first
        // does in the data, not after it.
        assert_eq!(kept[5], [(0, 0, 2, 1, 1), (2, 1, 2, 1, 1)]);
        // Two units of the data each, then one each.
        assert_eq!(kept[6], [(0, 0, 3, 4, 2), (12, 6, 2, 1, 1)]);
        for chars in &kinds {
            assert_eq!(source_of(chars).kept_chars(), *chars);
        }
        // Two at one byte, which no text has, aren't a stretch: its
        // characters are told apart by their bytes.
        assert_eq!(stretches(&source_of(&[(5, 0, 1), (5, 1, 2)])).len(), 2);
        // Too far apart for a stretch to say: on its own.
        let far = [(0, 0, 1), (70_000, 1, 2), (140_000, 2, 3)];
        assert_eq!(stretches(&source_of(&far)).len(), 3);
        assert_eq!(source_of(&far).kept_chars(), far);
        // A text node's own, through collecting the text: its data kept as
        // it is, with white space collapsed, and of three bytes each.
        let kept_of = |ws, data: &str| {
            let items = [node_text(ws, data, 1)];
            let (_, runs, _) = collapse_white_space(&items).unwrap();
            stretches(runs[0].3.as_ref().unwrap())
        };
        assert_eq!(kept_of(Normal, "hello world"), [(0, 0, 11, 1, 1)]);
        assert_eq!(
            kept_of(Normal, "  hello   world "),
            [(0, 2, 6, 1, 1), (6, 10, 5, 1, 1)]
        );
        assert_eq!(kept_of(Normal, "日本語"), [(0, 0, 3, 3, 1)]);
        assert_eq!(
            kept_of(Normal, "a𝄞𝄞b"),
            [(0, 0, 1, 0, 1), (1, 1, 2, 4, 2), (9, 5, 1, 0, 1)]
        );
    }

    #[test]
    fn a_run_s_part_of_the_data_takes_in_what_collapsed_away_around_it() {
        // "hello world", of data with spaces that collapse away before,
        // between and after.
        let items = [node_text(Normal, "  hello   world  ", 4)];
        let (text, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!(text, "hello world");
        let source = runs[0].3.as_ref().unwrap();
        let node = NodeId::from_raw(4);
        let part = |bytes: std::ops::Range<usize>| source.run_source(Some(bytes), &mut 0);
        // A run of all of it is all of the data.
        assert_eq!(part(0..11), Some((node, 0..17)));
        // Of two, the first goes up to the next character kept, past the
        // spaces that collapsed away after its own, and the second from
        // there to the data's end.
        assert_eq!(part(0..6), Some((node, 0..10)));
        assert_eq!(part(6..11), Some((node, 10..17)));
        // Inside the text, from a character to the next kept after it.
        assert_eq!(part(1..5), Some((node, 3..7)));
        assert_eq!(part(1..6), Some((node, 3..10)));
        // A run of no cluster has no part of it.
        assert_eq!(source.run_source(None, &mut 0), None);
        // Looked for from where the last run was: the hint is left at the
        // stretch its end is in.
        let mut hint = 0;
        assert_eq!(
            source.run_source(Some(0..6), &mut hint),
            Some((node, 0..10))
        );
        assert_eq!(hint, 1);
        assert_eq!(
            source.run_source(Some(6..11), &mut hint),
            Some((node, 10..17))
        );
        assert_eq!(hint, 2);
    }

    #[test]
    fn a_character_taken_away_leaves_the_stretches_of_those_before() {
        for chars in kept_of_several_kinds() {
            for left in 0..=chars.len() {
                let mut source = source_of(&chars);
                for _ in left..chars.len() {
                    source.pop();
                }
                // The same as those kept alone: equal, to compare two
                // fragments' sources by.
                assert!(source == source_of(&chars[..left]), "{chars:?} {left}");
                assert_eq!(source.kept_chars(), chars[..left]);
            }
        }
        // Nothing to take away.
        let mut none = source_of(&[]);
        none.pop();
        assert!(none == source_of(&[]));
    }

    #[test]
    fn characters_moved_apart_are_stretches_of_their_own() {
        for chars in kept_of_several_kinds() {
            // Three bytes inserted before byte 10, and two more before 16.
            let by = |byte: u32| match byte {
                0..10 => 0,
                10..16 => 3,
                _ => 5,
            };
            let moved: Vec<_> = chars
                .iter()
                .map(|&(byte, from, to)| (byte + by(byte), from, to))
                .collect();
            let source = source_of(&chars).moved(by);
            assert!(source == source_of(&moved), "{chars:?}");
            assert_eq!(source.kept_chars(), moved);
            assert_eq!((source.node, source.length), (NodeId::from_raw(1), 99));
        }
        let ascii = &kept_of_several_kinds()[0];
        let by = |byte: u32| if byte < 10 { 0 } else { 3 };
        assert_eq!(
            stretches(&source_of(ascii).moved(by)),
            [(5, 0, 5, 1, 1), (13, 5, 15, 1, 1)]
        );
    }

    /// A kept character is found from the last lookup's stretch: the same
    /// one a search of every character finds, and with no search when it
    /// is in that stretch or the next.
    #[test]
    fn a_text_sources_characters_are_looked_for_from_the_last() {
        for chars in kept_of_several_kinds() {
            let source = source_of(&chars);
            let count = source.kept.len();
            // The number of the stretch each character is in.
            let stretch_of: Vec<usize> = source
                .kept
                .iter()
                .enumerate()
                .flat_map(|(number, of)| std::iter::repeat_n(number, of.count as usize))
                .collect();
            for from in 0..=count + 2 {
                for byte in 0..40 {
                    let before = chars.partition_point(|&(b, ..)| b < byte);
                    let want = stretch_of.get(before).copied().unwrap_or(count);
                    let ((stretch, index), searched) = source.place_and_searched(byte, from);
                    assert_eq!(stretch, want, "{chars:?} {byte} from {from}");
                    // Which of the stretch's it is.
                    let first = stretch_of.partition_point(|&number| number < stretch);
                    assert_eq!(
                        first + index as usize,
                        before,
                        "{chars:?} {byte} from {from}"
                    );
                    let near = from.min(count);
                    let most = if want == near || want == near + 1 {
                        0
                    } else if want < near {
                        near
                    } else {
                        count - near - 2
                    };
                    assert_eq!(searched, most, "{chars:?} {byte} from {from}");
                    let (mut hint, mut other) = (from, from);
                    assert_eq!(
                        source.start_at(byte, &mut hint),
                        chars.get(before).map_or(99, |&(_, start, _)| start)
                    );
                    assert_eq!(hint, want);
                    assert_eq!(
                        source.end_before(byte, &mut other),
                        before.checked_sub(1).map_or(99, |last| chars[last].2)
                    );
                    assert_eq!(other, want);
                }
            }
        }
        // A byte inside a character is the next character's.
        let source = source_of(&kept_of_several_kinds()[1]);
        assert_eq!(source.place_and_searched(11, 0), ((1, 1), 0));
        assert_eq!(source.place_and_searched(14, 1), ((1, 2), 0));
        // Before the hint: the stretches before it are searched, all of
        // them; and after the next, those after that.
        assert_eq!(source.place_and_searched(6, 3), ((0, 1), 3));
        assert_eq!(source.place_and_searched(6, 99), ((0, 1), 4));
        assert_eq!(source.place_and_searched(31, 0), ((3, 0), 2));
        assert_eq!(source.place_and_searched(99, 0), ((4, 0), 2));
        assert_eq!(source.place_and_searched(99, 99), ((4, 0), 0));
    }
}
