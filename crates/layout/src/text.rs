//! Fonts and shaping for layout: the caches a renderer main thread shapes
//! with ([`TextContext`]), the fonts and metrics a style resolves to, the
//! styles an inline content is shaped in ([`SpanFonts`]), and the shaping of
//! a text on its own, for a control's label, SVG text and measuring. Inline
//! formatting contexts are [`crate::inline`]'s.

use crate::font_features::to_text_style;
use crate::fragment::{RunFont, SharedTextRun};
use crate::inline::{TextSource, TextStyles};
use computed_style::{ComputedStyle, FontDescription};
use gfx::FontData;
use rustc_hash::{FxHashMap, FxHasher};
use smallvec::SmallVec;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};
use text::{
    AnalysisOptions, Attributes, BaseDirection, FamilyId, FontContext, FontDataService,
    FontFeature, FontNames, FontWeight, FontWidth, LineBreakRule, RunSpacing, ScaledMetrics,
    ShapeContext, ShapeInput, ShapeStyle, ShapedText, SystemFonts, selected_font_glyph_advance,
    selected_font_metrics,
};

/// Fonts and shaping caches, one per renderer main thread.
pub struct TextContext {
    pub(crate) fonts: FontContext,
    pub(crate) shaper: ShapeContext,
    /// What the font descriptions in use resolve to among `fonts`.
    pub(crate) resolved: ResolvedFonts,
    /// Initial CSS `FontDescription` (`16px` default family), cached per
    /// renderer instance (no process-global static) for `MediaEnvironment`.
    initial_font: Arc<FontDescription>,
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
            initial_font: ComputedStyle::initial().font,
        }
    }

    /// Where the glyphs of its fonts put ink, as it is measured: what lines
    /// that skip it are painted with (`text-decoration-skip-ink`).
    pub fn glyph_ink(&mut self) -> &mut text::GlyphInk {
        &mut self.fonts.glyph_ink
    }

    /// The font family names looked up in the fonts since the last call
    /// (`BoxTreeUpdate`'s `font_family_names`).
    pub(crate) fn take_family_names(&mut self) -> usize {
        self.fonts.take_family_names()
    }

    /// Chinese characters of text whose `lang` doesn't say whose they are are
    /// drawn as `language` writes them ([`FontContext::set_han_language`]).
    pub fn set_han_language(&mut self, language: gfx::HanLanguage) {
        self.fonts.set_han_language(language);
    }

    /// `text` is about to be shaped, in fonts of `locales` (each
    /// [`FontDescription::locale`]): the fonts have what it falls back to.
    /// Only the browser's fonts need it: a collection of the system's own
    /// asks the system as it shapes.
    pub(crate) fn resolve_text<'a>(
        &mut self,
        text: &str,
        locales: impl IntoIterator<Item = Option<&'a str>>,
    ) {
        let mut languages: SmallVec<[Option<gfx::HanLanguage>; 2]> = SmallVec::new();
        // Text is in one language, or in runs of a few.
        let mut last = None;
        for locale in locales {
            if last == Some(locale) {
                continue;
            }
            last = Some(locale);
            let language = locale.and_then(gfx::HanLanguage::of);
            if !languages.contains(&language) {
                languages.push(language);
            }
        }
        self.fonts.resolve_text(text, &languages);
    }

    /// The number of `description`'s font among the resolved ones.
    pub(crate) fn font(&mut self, description: &Arc<FontDescription>) -> u32 {
        self.resolved.font(&mut self.fonts, description)
    }

    /// The metrics of the first available font of `description` (CSS Fonts
    /// 4), if any of its families has one.
    pub(crate) fn first_font_metrics(
        &mut self,
        description: &Arc<FontDescription>,
    ) -> Option<ScaledMetrics> {
        let font = self.font(description);
        self.resolved.get(font).metrics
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

    /// Where `runs` put ink ([`text::GlyphInk::ink_bounds`]), from the
    /// glyphs' ink kept for this thread: a canvas's `measureText`.
    pub fn ink_bounds(&mut self, runs: &[gfx::GlyphRun]) -> gfx::RectF {
        self.fonts.glyph_ink.ink_bounds(runs)
    }

    /// Its font and shaping contexts, for a layout of its own (a canvas's
    /// text).
    pub(crate) fn contexts(&mut self) -> (&mut FontContext, &mut ShapeContext) {
        (&mut self.fonts, &mut self.shaper)
    }

    /// Runs `f` with `doc_fonts` temporarily bound to this context's shared
    /// [`FontContext`], restoring the previous snapshot even on unwind.
    pub fn with_document_fonts<R>(
        &mut self,
        doc_fonts: Option<Arc<text::DocumentFontSet>>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        struct Guard<'a> {
            cx: &'a mut TextContext,
            previous: Option<Arc<text::DocumentFontSet>>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.cx.fonts.set_document_fonts(self.previous.take());
            }
        }
        let previous = self.fonts.set_document_fonts(doc_fonts);
        let guard = Guard { cx: self, previous };
        f(guard.cx)
    }

    /// Drains the IDs of `Unloaded` author `@font-face` entries encountered
    /// while shaping since the previous call.
    pub fn take_pending_web_fonts(&mut self) -> Vec<u64> {
        self.fonts.take_pending_web_fonts()
    }

    /// Resolves a `@font-face` `local(name)` face via the underlying
    /// [`FontContext`].
    pub fn lookup_local_font(&mut self, name: &str) -> Option<(text::Blob<u8>, u32)> {
        self.fonts.lookup_local_font(name)
    }

    /// Resolves CSS Values 4 font-relative metrics (`ex`, `cap`, `ch`, `ic`,
    /// and `normal` `lh`) for `font`, reusing [`ResolvedFonts`] across style
    /// and layout, honoring `@font-face` `unicode-range` for `'0'` / `'水'`,
    /// and queueing unloaded `@font-face` downloads even on empty elements.
    pub fn font_relative_metrics(&mut self, font: &FontDescription) -> css::FontRelativeMetrics {
        let size = font.size;
        if size <= 0.0 || !size.is_finite() {
            return css::FontRelativeMetrics::fallback(0.0);
        }
        self.resolved.trim();
        let index = self.resolved.font_by_ref(&mut self.fonts, font);
        if let Some(cached) = self.resolved.font_relative(index) {
            return cached;
        }
        let pending_before = self.fonts.pending_web_fonts_len();
        let entry = self.resolved.get(index);
        let attrs = Attributes {
            width: entry.font_width,
            style: entry.font_style,
            weight: entry.font_weight,
        };
        let has_doc_font = self.fonts.has_document_font_in(&entry.families);
        let families = entry.families.clone();
        let variations = entry.variations.clone();
        let first = if has_doc_font {
            self.fonts
                .first_available_font_for_metrics(&families, attrs)
                .map(|f| selected_font_metrics(&f, size, &variations))
        } else {
            entry.metrics
        };
        let zero = self
            .fonts
            .font_for_char_in_families(&families, attrs, '0')
            .and_then(|f| selected_font_glyph_advance(&f, '0', size, &variations));
        let ideo = self
            .fonts
            .font_for_char_in_families(&families, attrs, '\u{6C34}')
            .and_then(|f| selected_font_glyph_advance(&f, '\u{6C34}', size, &variations));
        let (metrics, zero_advance, ideograph_advance) = if let Some(m) = first {
            (Some(m), zero, ideo)
        } else {
            // When neither a declared family nor the standard font after
            // them has an available face, match inline shaping's default
            // `sans-serif` fallback face so `lh` / `ch` / `ex` stay
            // consistent with laid-out text.
            let fallback_families = [computed_style::FontFamily::Generic(
                computed_style::GenericFamily::SansSerif,
            )];
            let fallback = self.fonts.resolve_family_stack(&fallback_families);
            let variations = crate::font_features::variations(font);
            let fallback_face = self.fonts.first_available_font(&fallback, attrs);
            let m = fallback_face
                .as_ref()
                .map(|f| selected_font_metrics(f, size, &variations));
            let fb_zero = zero.or_else(|| {
                fallback_face
                    .as_ref()
                    .and_then(|f| selected_font_glyph_advance(f, '0', size, &variations))
            });
            let fb_ideo = ideo.or_else(|| {
                fallback_face
                    .as_ref()
                    .and_then(|f| selected_font_glyph_advance(f, '\u{6C34}', size, &variations))
            });
            (m, fb_zero, fb_ideo)
        };
        let result = match metrics {
            Some(m) => scaled_to_font_relative_metrics(m, zero_advance, ideograph_advance, size),
            None => css::FontRelativeMetrics::fallback(size),
        };
        if self.fonts.pending_web_fonts_len() == pending_before {
            self.resolved.set_font_relative(index, result);
        }
        result
    }

    /// Resolves [`css::RootFontMetrics`] for the initial CSS font (`16px`
    /// default family, `line-height: normal`), used by `MediaEnvironment`
    /// (`@media` and `<img sizes>`).
    pub fn initial_font_metrics(&mut self) -> css::RootFontMetrics {
        let font = Arc::clone(&self.initial_font);
        let metrics = self.font_relative_metrics(&font);
        css::RootFontMetrics::from_font(font.size, computed_style::LineHeight::Normal, metrics)
    }
}

impl css::FontMetricsProvider for TextContext {
    fn font_metrics(&mut self, font: &FontDescription) -> css::FontRelativeMetrics {
        self.font_relative_metrics(font)
    }

    fn generation(&self) -> (u64, u64) {
        (self.fonts.generation(), self.fonts.document_fonts_id())
    }
}

/// Converts a first-available font's [`ScaledMetrics`] into CSS Values 4
/// [`css::FontRelativeMetrics`] (Blink's `SimpleFontData` metric fallbacks,
/// and `LineHeightSpec::Normal` rounding for `1lh`).
fn scaled_to_font_relative_metrics(
    m: ScaledMetrics,
    zero_advance: Option<f32>,
    ideograph_advance: Option<f32>,
    size: f32,
) -> css::FontRelativeMetrics {
    let x_height = m
        .x_height
        .filter(|&v| v > 0.0 && v.is_finite())
        .unwrap_or(0.5 * size);
    // Missing or non-positive OS/2 `sCapHeight` falls back to `ascent`
    // (Blink's `SimpleFontData::CapHeight`), then `1em`.
    let cap_height = m
        .cap_height
        .filter(|&v| v > 0.0 && v.is_finite())
        .unwrap_or_else(|| {
            if m.ascent > 0.0 && m.ascent.is_finite() {
                m.ascent
            } else {
                size
            }
        });
    // Per CSS Values 4 § 6.1.1, a present `'0'` or `'水'` glyph with `0`
    // advance yields `0px` (not the missing-glyph fallback `0.5em`/`1em`).
    let zero_advance = zero_advance
        .filter(|&v| v >= 0.0 && v.is_finite())
        .unwrap_or(0.5 * size);
    let ideograph_advance = ideograph_advance
        .filter(|&v| v >= 0.0 && v.is_finite())
        .unwrap_or(size);
    // Match `inline::items::LineHeightSpec::Normal::resolve` to the pixel.
    let normal_lh = m.ascent.round() + m.descent.round() + m.leading.round();
    let normal_line_height = if normal_lh > 0.0 && normal_lh.is_finite() {
        normal_lh
    } else {
        size
    };
    css::FontRelativeMetrics {
        x_height,
        cap_height,
        zero_advance,
        ideograph_advance,
        normal_line_height,
    }
}

/// What a font description resolves to among the fonts: what the shaper
/// takes of it, and what a line measures its spans with.
#[derive(Debug, PartialEq)]
pub(crate) struct OwnedFont {
    families: Vec<FamilyId>,
    font_size: f32,
    font_weight: FontWeight,
    font_width: FontWidth,
    font_style: text::FontStyle,
    features: Vec<FontFeature>,
    variations: Vec<gfx::FontVariation>,
    /// The language its text is in ([`FontDescription::locale`]).
    locale: Option<Arc<str>>,
    /// The metrics of its first available font (CSS Fonts 4), which a
    /// line's strut and an inline box are measured with: `None` when none
    /// of its families has a font.
    pub(crate) metrics: Option<ScaledMetrics>,
}

impl OwnedFont {
    /// Looks `font` up among `fonts`.
    fn resolve(fonts: &mut FontContext, font: &FontDescription) -> Self {
        let families = fonts.resolve_family_stack(&font.family);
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
            locale: font.locale.clone(),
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
            language: self.locale.as_deref(),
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
    /// The [`FontContext::document_fonts_id`] it was resolved under, keeping
    /// per-document `@font-face` snapshots isolated without clearing entries.
    doc_fonts_id: u64,
    /// The [`FontContext::generation`] it was resolved in: the fonts have
    /// changed since in any other, and it is resolved again.
    generation: u64,
    /// The next one whose description has the same hash.
    next: Option<u32>,
    font: OwnedFont,
    /// Lazily cached CSS Values 4 font-relative metrics for this resolved entry.
    font_relative: Option<css::FontRelativeMetrics>,
}

/// What the font descriptions in use resolve to, each found by what its
/// description says (Blink's `FontFallbackMap`, by `FontDescription`), so
/// that a span's font is looked up among the fonts once for every span of
/// every content that asks for the same. By what it says, not by which it
/// is: elements that set their fonts alike have a description each.
#[derive(Default)]
pub(crate) struct ResolvedFonts {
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
fn hash_of(description: &FontDescription, doc_fonts_id: u64) -> u64 {
    let mut hasher = FxHasher::default();
    doc_fonts_id.hash(&mut hasher);
    description.family.hash(&mut hasher);
    description.size.to_bits().hash(&mut hasher);
    description.weight.to_bits().hash(&mut hasher);
    description.stretch.to_bits().hash(&mut hasher);
    hasher.finish()
}

impl ResolvedFonts {
    /// The number of `description`'s font: good until [`Self::trim`].
    fn font(&mut self, fonts: &mut FontContext, description: &Arc<FontDescription>) -> u32 {
        let doc_fonts_id = fonts.document_fonts_id();
        let found = match self.fonts.get(self.last as usize) {
            Some(last)
                if last.doc_fonts_id == doc_fonts_id
                    && Arc::ptr_eq(&last.description, description) =>
            {
                Some(self.last)
            }
            _ => self.find(description, doc_fonts_id),
        };
        let index = match found {
            Some(index) => {
                self.refresh(fonts, index, description);
                index
            }
            None => self.insert(fonts, description, doc_fonts_id),
        };
        self.last = index;
        index
    }

    /// Looks up `description` by reference (cloning into an `Arc` only on cache
    /// miss), for [`css::FontMetricsProvider`].
    fn font_by_ref(&mut self, fonts: &mut FontContext, description: &FontDescription) -> u32 {
        let doc_fonts_id = fonts.document_fonts_id();
        let found = match self.fonts.get(self.last as usize) {
            Some(last)
                if last.doc_fonts_id == doc_fonts_id
                    && (std::ptr::eq(&*last.description, description)
                        || *last.description == *description) =>
            {
                Some(self.last)
            }
            _ => self.find_by_ref(description, doc_fonts_id),
        };
        let index = match found {
            Some(index) => {
                self.refresh(fonts, index, description);
                index
            }
            None => {
                let owned = Arc::new(description.clone());
                self.insert(fonts, &owned, doc_fonts_id)
            }
        };
        self.last = index;
        index
    }

    fn find(&self, description: &Arc<FontDescription>, doc_fonts_id: u64) -> Option<u32> {
        self.find_by_ref(description, doc_fonts_id)
    }

    fn find_by_ref(&self, description: &FontDescription, doc_fonts_id: u64) -> Option<u32> {
        let mut at = self
            .by_hash
            .get(&hash_of(description, doc_fonts_id))
            .copied();
        while let Some(index) = at {
            let kept = self.fonts.get(index as usize)?;
            if kept.doc_fonts_id == doc_fonts_id
                && (std::ptr::eq(&*kept.description, description)
                    || *kept.description == *description)
            {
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
        kept.font_relative = None;
        // Resolving may have loaded a family, which is a change of its own.
        kept.generation = fonts.generation();
        self.resolved = self.resolved.saturating_add(1);
    }

    fn insert(
        &mut self,
        fonts: &mut FontContext,
        description: &Arc<FontDescription>,
        doc_fonts_id: u64,
    ) -> u32 {
        let font = OwnedFont::resolve(fonts, description);
        self.resolved = self.resolved.saturating_add(1);
        // Dropped past `RESOLVED_FONTS` and those one content adds.
        let index = u32::try_from(self.fonts.len()).unwrap_or(u32::MAX);
        let next = self
            .by_hash
            .insert(hash_of(description, doc_fonts_id), index);
        self.fonts.push(ResolvedFont {
            description: Arc::clone(description),
            doc_fonts_id,
            generation: fonts.generation(),
            next,
            font,
            font_relative: None,
        });
        index
    }

    pub(crate) fn get(&self, index: u32) -> &OwnedFont {
        &self.fonts[index as usize].font
    }

    fn font_relative(&self, index: u32) -> Option<css::FontRelativeMetrics> {
        self.fonts[index as usize].font_relative
    }

    fn set_font_relative(&mut self, index: u32, metrics: css::FontRelativeMetrics) {
        self.fonts[index as usize].font_relative = Some(metrics);
    }

    /// Drops them all once there are too many. Called only where no number
    /// of one is held: before an inline content takes its spans'.
    pub(crate) fn trim(&mut self) {
        if self.fonts.len() > RESOLVED_FONTS {
            self.fonts.clear();
            self.by_hash.clear();
            self.last = 0;
        }
    }
}

/// How many of the shaping styles made last a run's is looked for among: a
/// few are in use at a time, and one made twice only makes the text one of
/// two styles.
const STYLES_LOOKED_AT: usize = 8;

/// The fonts of an inline content's spans and of the styles its text is
/// shaped in: each a number among the resolved fonts.
#[derive(Default)]
pub(crate) struct SpanFonts {
    /// Each span's font.
    spans: Vec<u32>,
    /// Each shaping style's font, letter spacing and word spacing.
    shape_styles: Vec<(u32, f32, f32)>,
}

impl SpanFonts {
    /// The next span is in `style`.
    pub(crate) fn push_span(&mut self, cx: &mut TextContext, style: &ComputedStyle) {
        self.spans.push(cx.font(&style.font));
    }

    /// The number of the shaping style of `style`: one made before when it
    /// is the same font with the same spacing (among the last few), so that
    /// a text whose runs are shaped alike has one style.
    pub(crate) fn push_shape_style(&mut self, cx: &mut TextContext, style: &ComputedStyle) -> u32 {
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

    pub(crate) fn shape_styles<'a>(&self, fonts: &'a ResolvedFonts) -> Vec<ShapeStyle<'a>> {
        self.shape_styles
            .iter()
            .map(|&(font, letter_spacing, word_spacing)| {
                fonts.get(font).as_shape_style(letter_spacing, word_spacing)
            })
            .collect()
    }

    /// Each span's font's metrics.
    pub(crate) fn metrics(&self, fonts: &ResolvedFonts) -> Vec<Option<ScaledMetrics>> {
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
    pub(crate) fn space_advance(&self, run_index: usize, read: &mut usize) -> f32 {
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
            is_loading_fallback: font.is_loading_fallback,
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
    let locales = spans.iter().map(|(_, style)| style.font.locale.as_deref());
    cx.resolve_text(text, locales);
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
pub(crate) fn shape_single(
    cx: &mut TextContext,
    text: &str,
    style: &ComputedStyle,
) -> Arc<ShapedText> {
    cx.resolve_text(text, [style.font.locale.as_deref()]);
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
pub(crate) fn space_advance(font: &FontData, size: f32) -> f32 {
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
pub(crate) fn normal_line_height(cx: &mut TextContext, style: &ComputedStyle) -> f32 {
    let shaped = shape_single(cx, "x", style);
    if shaped.runs.is_empty() {
        return style.font.size;
    }
    let metrics = shaped.run_metrics_kept(&mut cx.fonts, 0);
    metrics.ascent + metrics.descent + metrics.leading
}

#[cfg(test)]
mod tests {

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

    #[test]
    fn font_metrics_provider_returns_exact_ahem_lato_and_fallbacks() {
        use computed_style::FontFamily;
        use css::FontMetricsProvider;

        let mut text = TextContext::new(true);

        // Ahem at 20px: ex = 16, cap = 16, ch = 20, ic = 20, normal lh = 20.
        let mut ahem = (*ComputedStyle::initial().font).clone();
        ahem.family = Arc::new([FontFamily::Named("Ahem".into())]);
        ahem.size = 20.0;
        let m_ahem = text.font_metrics(&ahem);
        assert_eq!(m_ahem.x_height, 16.0);
        assert_eq!(m_ahem.cap_height, 16.0);
        assert_eq!(m_ahem.zero_advance, 20.0);
        assert_eq!(m_ahem.ideograph_advance, 20.0);
        assert_eq!(m_ahem.normal_line_height, 20.0);

        // Lato (default sans-serif in test fonts) at 20px: real x-height, cap-height,
        // `'0'` advance, fallback `ic = 20.0` (Lato lacks U+6C34), rounded normal lh.
        let mut lato = (*ComputedStyle::initial().font).clone();
        lato.size = 20.0;
        let m_lato = text.font_metrics(&lato);
        assert!(m_lato.x_height > 8.0 && m_lato.x_height < 14.0);
        assert!(m_lato.cap_height > m_lato.x_height && m_lato.cap_height < 20.0);
        assert!(m_lato.zero_advance > 9.0 && m_lato.zero_advance < 14.0);
        assert_eq!(m_lato.ideograph_advance, 20.0);
        assert!(m_lato.normal_line_height >= 20.0);

        // Unregistered named family falls back to default sans-serif (Lato),
        // matching inline shaping's fallback font.
        let mut unknown = (*ComputedStyle::initial().font).clone();
        unknown.family = Arc::new([FontFamily::Named("NonExistentFont".into())]);
        unknown.size = 20.0;
        assert_eq!(text.font_metrics(&unknown), m_lato);

        // Missing `cap_height` falls back to `ascent`, then `size`; fractional
        // line metrics round per component to match `LineHeightSpec::Normal`;
        // present `'0'`/`'水'` glyphs with `0.0` advance preserve `0.0` instead
        // of falling back to `0.5em`/`1em`.
        let no_cap = scaled_to_font_relative_metrics(
            ScaledMetrics {
                ascent: 14.4,
                descent: 4.4,
                leading: 0.4,
                x_height: None,
                cap_height: None,
                ..ScaledMetrics::default()
            },
            None,
            None,
            20.0,
        );
        assert_eq!(no_cap.x_height, 10.0);
        assert_eq!(no_cap.cap_height, 14.4);
        assert_eq!(no_cap.zero_advance, 10.0);
        assert_eq!(no_cap.ideograph_advance, 20.0);
        assert_eq!(no_cap.normal_line_height, 18.0);

        let zero_glyphs = scaled_to_font_relative_metrics(
            ScaledMetrics {
                ascent: 16.0,
                descent: 4.0,
                leading: 0.0,
                ..ScaledMetrics::default()
            },
            Some(0.0),
            Some(0.0),
            20.0,
        );
        assert_eq!(zero_glyphs.zero_advance, 0.0);
        assert_eq!(zero_glyphs.ideograph_advance, 0.0);

        // Initial font metrics match `16px` default font.
        let initial = text.initial_font_metrics();
        assert_eq!(initial.font_size, 16.0);
        assert!(initial.lh >= 16.0);
    }
}
