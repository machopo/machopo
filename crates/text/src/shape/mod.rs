//! OpenType text shaping (`harfrust`), word-level shaping cache, and
//! layout-level shaping cache (`//third_party/blink/renderer/platform/fonts/shaping/`).

pub mod cache;
mod positions;
mod read;
mod record;
pub mod space;
pub mod words;

pub use self::positions::{LineRoom, PlainStretch, StretchPlace, sums_apart};
pub use self::read::{
    Cluster, ClusterPosition, Clusters, PlainCluster, PlainEnd, RunParts, RunStart, Stretch,
};

use std::ops::Range;
use std::str::FromStr;
use std::sync::Arc;

use base::memory;
use fontique::{Attributes, FamilyId, FontStyle, FontWeight, FontWidth, Script, Synthesis};
use read_fonts::{FontRef, TableProvider};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::analysis::{AnalysisOptions, Analyzer, TextAnalysis};
use crate::fonts::{
    FontContext, FontSelector, ScaledMetrics, SelectedFont, is_undrawn_control, scaled_metrics,
};

use self::cache::{CacheKey, RunStyle, ShapeCache};
use self::record::{
    GlyphEnds, GlyphOffset, GlyphRecord, OpenRun, Records, RunCut, append_records, object_record,
    records_of,
};
use self::space::SpaceReach;
use self::words::{MAX_WORD_CHARS, WordRun, Words};

/// Maximum entries in the per-context `harfrust::Font` base table cache.
const MAX_HARF_FONTS: usize = 64;
/// Maximum entries in the per-context variable font instance cache.
const MAX_HARF_INSTANCES: usize = 128;
/// Maximum entries in the per-context `harfrust::ShapePlan` cache.
const MAX_HARF_PLANS: usize = 256;

/// An OpenType feature tag and integer value (`0` = off, `1` = on, or alternate
/// index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontFeature {
    pub tag: [u8; 4],
    pub value: u16,
}

impl FontFeature {
    pub const fn new(tag: [u8; 4], value: u16) -> Self {
        Self { tag, value }
    }
}

/// Shaping-relevant style properties for a span of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeStyle<'a> {
    pub families: &'a [FamilyId],
    /// Unscaled CSS font size in px.
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub font_width: FontWidth,
    pub font_style: FontStyle,
    pub features: &'a [FontFeature],
    pub variations: &'a [gfx::FontVariation],
    /// Optional BCP-47 language tag (e.g. `"en"`, `"ja"`, `"ar"`): the shapes a
    /// font has for the language, and whose fonts Chinese characters are in.
    pub language: Option<&'a str>,
    /// Unscaled CSS `letter-spacing` in px.
    pub letter_spacing: f32,
    /// Unscaled CSS `word-spacing` in px.
    pub word_spacing: f32,
}

impl<'a> ShapeStyle<'a> {
    pub const fn new(families: &'a [FamilyId], font_size: f32) -> Self {
        Self {
            families,
            font_size,
            font_weight: FontWeight::NORMAL,
            font_width: FontWidth::NORMAL,
            font_style: FontStyle::Normal,
            features: &[],
            variations: &[],
            language: None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
        }
    }

    /// Whose Chinese characters its language says are meant.
    fn han_language(&self) -> Option<gfx::HanLanguage> {
        self.language.and_then(gfx::HanLanguage::of)
    }

    fn attributes(&self) -> Attributes {
        Attributes {
            width: self.font_width,
            style: self.font_style,
            weight: self.font_weight,
        }
    }
}

/// The style of a text from one byte to where the next range starts, or
/// the text's end. (Blink has a style per `InlineItem`, a range of the
/// text.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StyleRange {
    /// The byte it starts at.
    pub start: u32,
    /// Which of the styles it is in.
    pub style: u32,
}

/// Where each range in one style ends, of a text `len` bytes long, in
/// order, with the index of the style among `styles` of them. The first is
/// from the text's start and the last to its end, whatever `ranges` says: a
/// range with no character in the text is left out, one that names no style
/// is in the first, and so is a text with no ranges.
fn style_ends(
    len: usize,
    styles: usize,
    ranges: &[StyleRange],
) -> impl Iterator<Item = (usize, usize)> + '_ {
    // No ranges is one, in the first style.
    const WHOLE: &[StyleRange] = &[StyleRange { start: 0, style: 0 }];
    let ranges = if ranges.is_empty() { WHOLE } else { ranges };
    // Where the last range given ended.
    let mut from = 0_usize;
    ranges.iter().enumerate().filter_map(move |(index, range)| {
        let end = ranges
            .get(index.saturating_add(1))
            .map_or(len, |next| (next.start as usize).min(len));
        if end <= from {
            return None;
        }
        from = end;
        let style = usize::try_from(range.style)
            .ok()
            .filter(|&style| style < styles)
            .unwrap_or(0);
        Some((end, style))
    })
}

/// Input to [`ShapeContext::shape`].
#[derive(Debug, Clone, Copy)]
pub struct ShapeInput<'a> {
    pub text: &'a str,
    /// Style palette indexed by `style_ranges`. Must be non-empty when
    /// `text` is non-empty.
    pub styles: &'a [ShapeStyle<'a>],
    /// The style of each range of the text, by where the range starts,
    /// ascending; or empty if all of it is in `styles[0]`. The text before
    /// the first range is in that one's style, and a grapheme cluster in
    /// the style its first byte is in.
    pub style_ranges: &'a [StyleRange],
    /// Sorted byte offsets where out-of-flow inline boxes split shaping runs.
    pub out_of_flow_boxes: &'a [usize],
    /// Device/layout scale factor applied to font size and spacing.
    pub scale: f32,
    pub analysis: AnalysisOptions,
    /// Request `HarfBuzz` `UNSAFE_TO_CONCAT` glyph flags (disables word-level
    /// splitting because concatenation safety depends on surrounding text).
    pub produce_unsafe_to_concat: bool,
}

impl<'a> ShapeInput<'a> {
    /// Convenience constructor for single-style text at scale `1.0`.
    /// Where each range of the text in one style ends, in order, with the
    /// index in `styles` of the style: the first from the text's start, the
    /// last to its end, and none without a character.
    pub(crate) fn style_ends(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        style_ends(self.text.len(), self.styles.len(), self.style_ranges)
    }

    pub fn single(text: &'a str, style: &'a ShapeStyle<'a>, analysis: AnalysisOptions) -> Self {
        Self {
            text,
            styles: std::slice::from_ref(style),
            style_ranges: &[],
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis,
            produce_unsafe_to_concat: false,
        }
    }
}

/// Raw HarfBuzz output for a single glyph in font units, cached per word.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HarfGlyph {
    pub(crate) id: u32,
    pub(crate) cluster: u32,
    pub(crate) x_advance: i32,
    pub(crate) x_offset: i32,
    pub(crate) y_offset: i32,
    pub(crate) unsafe_to_break: bool,
    pub(crate) unsafe_to_concat: bool,
}

impl HarfGlyph {
    fn of_buffer(buffer: &harfrust::Buffer) -> impl DoubleEndedIterator<Item = Self> + Clone + '_ {
        buffer
            .glyph_infos()
            .iter()
            .zip(buffer.glyph_positions())
            .map(|(info, pos)| Self {
                id: info.glyph_id,
                cluster: info.cluster,
                x_advance: pos.x_advance,
                x_offset: pos.x_offset,
                y_offset: pos.y_offset,
                unsafe_to_break: info.unsafe_to_break(),
                unsafe_to_concat: info.unsafe_to_concat(),
            })
    }
}

/// One scaled glyph produced by shaping, as it is read: a shaped text keeps
/// less of each.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedGlyph {
    /// OpenType glyph ID.
    pub id: u32,
    /// Horizontal offset from the pen position in px (+right).
    pub x_offset: f32,
    /// Vertical offset from the baseline in layout coordinates (+down).
    pub y_offset: f32,
    /// Horizontal advance in px.
    pub advance: f32,
}

const CLUSTER_WHITESPACE: u8 = 1 << 0;
const CLUSTER_WORD_SEPARATOR: u8 = 1 << 1;
const CLUSTER_TAB: u8 = 1 << 2;
const CLUSTER_MANDATORY_BREAK: u8 = 1 << 3;
const CLUSTER_SOFT_HYPHEN: u8 = 1 << 4;
const CLUSTER_INLINE_OBJECT: u8 = 1 << 5;
const CLUSTER_DEFAULT_IGNORABLE: u8 = 1 << 6;
const CLUSTER_SAFE_TO_BREAK: u8 = 1 << 7;

/// One logical shaping cluster (one or more Unicode characters mapping to zero
/// or more glyphs), as one value: what [`Cluster::record`] reads off a shaped
/// text, which keeps no record of a cluster. Public for the tests of shaping.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedCluster {
    /// Byte range in the source text.
    pub text_range: Range<u32>,
    /// Which of the text's glyphs are its own: none of a cluster of no
    /// glyph.
    pub glyph_range: Range<u32>,
    /// Unspaced advance in px (sum of glyph advances, or overridden tab /
    /// inline-object advance).
    pub advance: f32,
    flags: u8,
    safe_to_concat_before: bool,
    /// True if this cluster terminates a Unicode extended grapheme cluster
    /// (CSS `letter-spacing` applies between grapheme clusters, never inside).
    ends_grapheme: bool,
}

impl ShapedCluster {
    #[inline]
    pub fn is_whitespace(&self) -> bool {
        self.flags & CLUSTER_WHITESPACE != 0
    }

    #[inline]
    pub fn is_word_separator(&self) -> bool {
        self.flags & CLUSTER_WORD_SEPARATOR != 0
    }

    #[inline]
    pub fn is_tab(&self) -> bool {
        self.flags & CLUSTER_TAB != 0
    }

    #[inline]
    pub fn is_mandatory_break(&self) -> bool {
        self.flags & CLUSTER_MANDATORY_BREAK != 0
    }

    #[inline]
    pub fn is_soft_hyphen(&self) -> bool {
        self.flags & CLUSTER_SOFT_HYPHEN != 0
    }

    #[inline]
    pub fn is_inline_object(&self) -> bool {
        self.flags & CLUSTER_INLINE_OBJECT != 0
    }

    #[inline]
    pub fn is_default_ignorable(&self) -> bool {
        self.flags & CLUSTER_DEFAULT_IGNORABLE != 0
    }

    #[inline]
    pub fn safe_to_break_before(&self) -> bool {
        self.flags & CLUSTER_SAFE_TO_BREAK != 0
    }

    #[inline]
    pub fn safe_to_concat_before(&self) -> bool {
        self.safe_to_concat_before
    }

    #[inline]
    pub fn ends_grapheme(&self) -> bool {
        self.ends_grapheme
    }

    #[inline]
    pub fn byte_range(&self) -> Range<usize> {
        self.text_range.start as usize..self.text_range.end as usize
    }
}

/// One uniform shaped run sharing a single font face, size, direction, script,
/// and variation coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedRun {
    /// Byte range in the source text.
    pub text_range: Range<usize>,
    /// Which of the text's runs it is.
    pub(crate) number: u32,
    /// Its glyph records, among the text's; [`ShapedRun::clusters`] outside
    /// shaping. A cluster starts no further into the run than a record has
    /// room for, and after no more records than a position's hint has: a
    /// longer stretch in one font is more runs than one.
    pub(crate) glyph_range: Range<usize>,
    /// Index into [`ShapedText::fonts`].
    pub font_index: usize,
    /// Scaled font size in px (`point_size * scale`).
    pub font_size: f32,
    /// Unscaled CSS font size in px.
    pub point_size: f32,
    /// Requested CSS font weight (used for synthetic bold check).
    pub requested_weight: f32,
    /// Resolved bidi embedding level (even = LTR, odd = RTL).
    pub bidi_level: u8,
    pub script: Script,
    /// Range in [`ShapedText::normalized_coords`].
    pub normalized_coords_range: Range<usize>,
    /// Merged synthesis + user variation axes for the rasterizer (empty for
    /// static fonts).
    pub variations: Box<[gfx::FontVariation]>,
    /// Scaled `letter-spacing` in px.
    pub letter_spacing: f32,
    /// Scaled `word-spacing` in px.
    pub word_spacing: f32,
    pub is_inline_object: bool,
}

impl ShapedRun {
    #[inline]
    pub fn is_rtl(&self) -> bool {
        self.bidi_level & 1 == 1
    }
}

/// Immutable shaped output for a paragraph, shared via `Arc<ShapedText>`
/// between the shaping cache, line layout, and [`GlyphSpan`] views (Blink's
/// `ShapeResult`).
#[derive(Debug, Clone, Default)]
pub struct ShapedText {
    pub runs: Vec<ShapedRun>,
    // Clusters, glyphs and the characters' analysis are read through
    // `Cluster` and `GlyphSpan`, not as these tables.
    /// Every run's glyphs, in logical order; each run's are its own range.
    pub(crate) glyphs: Vec<GlyphRecord>,
    /// Where the glyphs not drawn at the pen are drawn, in their order.
    pub(crate) offsets: Vec<GlyphOffset>,
    pub fonts: Vec<SelectedFont>,
    /// Normalized F2Dot14 variation coordinates stored as raw `i16`.
    pub normalized_coords: Vec<i16>,
    pub(crate) analysis: TextAnalysis,
    pub has_safe_to_concat_flags: bool,
    /// Where its glyphs end along a line, made the first time a line is
    /// broken in it (Blink's `ShapeResult::EnsurePositionData` fills a
    /// mutable member of a result that is otherwise const). A shaped text is
    /// shared and never changed, and most are never broken: what breaks a
    /// line first makes this for every layout that shares the text, which
    /// only a cell that is set once allows; it is read once for a stretch
    /// of a line, not for each cluster.
    pub(crate) positions: std::sync::OnceLock<positions::Positions>,
}

/// Font units to px at `font_size`.
fn units_scale(font: &SelectedFont, font_size: f32) -> f32 {
    let upem = FontRef::from_index(font.blob.data(), font.index)
        .ok()
        .and_then(|f| f.head().ok())
        .map_or(1000, |h| h.units_per_em());
    if upem > 0 {
        font_size / f32::from(upem)
    } else {
        0.0
    }
}

#[derive(Clone, Copy)]
struct ShapedTextMark {
    runs: usize,
    glyphs: usize,
    fonts: usize,
    normalized_coords: usize,
}

impl ShapedText {
    fn mark(&self) -> ShapedTextMark {
        ShapedTextMark {
            runs: self.runs.len(),
            glyphs: self.glyphs.len(),
            fonts: self.fonts.len(),
            normalized_coords: self.normalized_coords.len(),
        }
    }

    fn truncate(&mut self, mark: ShapedTextMark) {
        self.runs.truncate(mark.runs);
        record::cut_back(&mut self.glyphs, &mut self.offsets, mark.glyphs);
        self.fonts.truncate(mark.fonts);
        self.normalized_coords.truncate(mark.normalized_coords);
    }

    /// Returns scaled font metrics for the run at `run_index`.
    pub fn run_metrics(&self, run_index: usize) -> ScaledMetrics {
        let Some(run) = self.runs.get(run_index) else {
            return ScaledMetrics::default();
        };
        let font = &self.fonts[run.font_index];
        let coords: SmallVec<[skrifa::instance::NormalizedCoord; 4]> = self.normalized_coords
            [run.normalized_coords_range.clone()]
        .iter()
        .map(|&bits| skrifa::instance::NormalizedCoord::from_bits(bits))
        .collect();
        scaled_metrics(font.blob.data(), font.index, run.font_size, &coords)
    }

    /// [`Self::run_metrics`], from the ones `fonts` keeps.
    pub fn run_metrics_kept(&self, fonts: &mut FontContext, run_index: usize) -> ScaledMetrics {
        let Some(run) = self.runs.get(run_index) else {
            return ScaledMetrics::default();
        };
        let font = &self.fonts[run.font_index];
        fonts.scaled_metrics(
            &font.blob,
            font.index,
            run.font_size,
            &self.normalized_coords[run.normalized_coords_range.clone()],
        )
    }

    fn intern_font(&mut self, font: &SelectedFont) -> usize {
        if let Some(pos) = self.fonts.iter().position(|f| f.same_face(font)) {
            return pos;
        }
        let pos = self.fonts.len();
        self.fonts.push(font.clone());
        pos
    }

    #[expect(clippy::too_many_arguments, reason = "all run metadata from shaper")]
    fn push_run(
        &mut self,
        byte_range: Range<usize>,
        bidi_level: u8,
        script: Script,
        style: &ShapeStyle<'_>,
        scale: f32,
        is_inline_object: bool,
        font: &SelectedFont,
        glyphs: impl DoubleEndedIterator<Item = HarfGlyph> + Clone,
        coords: &[i16],
    ) {
        let scale_factor = units_scale(font, style.font_size * scale);
        let mut open = OpenRun::new(byte_range.start, self.glyphs.len());
        if is_inline_object {
            object_record(
                &mut open,
                &mut self.glyphs,
                byte_range.start,
                self.has_safe_to_concat_flags,
            );
        } else if bidi_level & 1 == 1 {
            // HarfBuzz outputs RTL glyphs in visual order; reverse to logical
            // order so cluster IDs are monotonically non-decreasing.
            let _ = records_of(
                &self.analysis,
                &byte_range,
                scale_factor,
                glyphs.rev(),
                self.has_safe_to_concat_flags,
                &mut open,
                &mut self.glyphs,
                &mut self.offsets,
            );
        } else {
            let _ = records_of(
                &self.analysis,
                &byte_range,
                scale_factor,
                glyphs,
                self.has_safe_to_concat_flags,
                &mut open,
                &mut self.glyphs,
                &mut self.offsets,
            );
        }

        self.close_run(
            byte_range,
            bidi_level,
            script,
            style,
            scale,
            is_inline_object,
            font,
            coords,
            &open,
        );
    }

    /// Records the run `open` is, whose records are the last of the text's:
    /// one run for each of its pieces.
    #[expect(clippy::too_many_arguments, reason = "all run metadata from shaper")]
    fn close_run(
        &mut self,
        byte_range: Range<usize>,
        bidi_level: u8,
        script: Script,
        style: &ShapeStyle<'_>,
        scale: f32,
        is_inline_object: bool,
        font: &SelectedFont,
        coords: &[i16],
        open: &OpenRun,
    ) {
        let font_index = self.intern_font(font);
        let font_size = style.font_size * scale;
        let coords_start = self.normalized_coords.len();
        self.normalized_coords.extend_from_slice(coords);
        let normalized_coords_range = coords_start..self.normalized_coords.len();
        let variations = merge_variations(&font.synthesis, style.variations, !coords.is_empty());
        let pieces = open.pieces();
        let ends = pieces.iter().skip(1).copied().chain([RunCut {
            byte: byte_range.end,
            glyph: self.glyphs.len(),
        }]);
        for (piece, end) in pieces.iter().zip(ends) {
            self.runs.push(ShapedRun {
                text_range: piece.byte..end.byte,
                // As many runs as a text has bytes at most, counted in a u32.
                number: u32::try_from(self.runs.len()).unwrap_or(u32::MAX),
                glyph_range: piece.glyph..end.glyph,
                font_index,
                font_size,
                point_size: style.font_size,
                requested_weight: style.font_weight.value(),
                bidi_level,
                script,
                normalized_coords_range: normalized_coords_range.clone(),
                variations: variations.clone(),
                letter_spacing: style.letter_spacing * scale,
                word_spacing: style.word_spacing * scale,
                is_inline_object,
            });
        }
    }
}

/// Effective spacing applied when reading a [`GlyphSpan`] on a line.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunSpacing {
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// Extra space added to each word separator for text justification.
    pub extra_word_spacing: f32,
}

impl RunSpacing {
    /// Whether it adds nothing to any cluster.
    #[inline]
    pub(crate) fn is_none(self) -> bool {
        self.letter_spacing == 0.0 && self.word_spacing == 0.0 && self.extra_word_spacing == 0.0
    }
}

/// One cluster yielded by [`GlyphSpan::clusters`] in visual left-to-right order.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanCluster {
    pub text_range: Range<usize>,
    pub advance: f32,
    pub is_rtl: bool,
}

/// A zero-copy slice of an [`Arc<ShapedText>`] (Blink's `ShapeResultView`):
/// clusters of one run, or of runs one after another in one direction, each
/// in its own font ([`Self::for_each_part`]).
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphSpan {
    /// The run its first cluster is in.
    pub run_index: usize,
    pub cluster_range: Range<ClusterPosition>,
    pub is_rtl: bool,
    pub spacing: RunSpacing,
}

/// The glyphs of a span at which a decoration line is left whole
/// ([`GlyphSpan::glyphs_keeping_line`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlyphsKeepingLine {
    None,
    All,
    /// Whether at each, in the order [`GlyphSpan::for_each_glyph`] gives
    /// them.
    Each(Vec<bool>),
}

impl GlyphSpan {
    /// The [`ShapedRun`] its first cluster is in: its run, when it is of
    /// one.
    #[inline]
    pub fn run<'a>(&self, shaped: &'a ShapedText) -> &'a ShapedRun {
        &shaped.runs[self.run_index]
    }

    /// Gives `f` the span a run at a time, in visual left-to-right order:
    /// each part is of one run, so in one font, and the parts' glyphs one
    /// after another are the span's. A span of one run is its own part.
    #[inline]
    pub fn for_each_part(&self, shaped: &ShapedText, mut f: impl FnMut(GlyphSpan)) {
        let mut parts = shaped.run_parts(&self.cluster_range);
        // `f` is called from one place: what draws the glyphs is given
        // here, and is to be inlined.
        while let Some((run_index, cluster_range)) = if self.is_rtl {
            parts.next_back()
        } else {
            parts.next()
        } {
            f(GlyphSpan {
                run_index,
                cluster_range,
                is_rtl: self.is_rtl,
                spacing: self.spacing,
            });
        }
    }

    /// The font selected for the run its first cluster is in.
    #[inline]
    pub fn font<'a>(&self, shaped: &'a ShapedText) -> &'a SelectedFont {
        &shaped.fonts[self.run(shaped).font_index]
    }

    /// Total visual advance of this span including spacing.
    pub fn advance(&self, shaped: &ShapedText) -> f32 {
        let mut sum = 0.0_f32;
        for cluster in shaped.clusters(self.cluster_range.clone()) {
            sum += cluster.spaced_advance(self.spacing);
        }
        sum
    }

    /// Byte range in the source text covered by this span, or `None` if empty.
    pub fn text_range(&self, shaped: &ShapedText) -> Option<Range<usize>> {
        shaped.byte_range(&self.cluster_range)
    }

    /// Clusters in visual left-to-right order with effective spaced advances.
    pub fn clusters(&self, shaped: &ShapedText) -> Vec<SpanCluster> {
        let mut out = Vec::with_capacity(shaped.cluster_count_at_most(&self.cluster_range));
        self.for_each_cluster(shaped, |c| out.push(c));
        out
    }

    /// Visits every cluster in visual left-to-right order without allocating.
    pub fn for_each_cluster(&self, shaped: &ShapedText, mut f: impl FnMut(SpanCluster)) {
        self.for_each_kept_cluster(shaped, |c| {
            f(SpanCluster {
                text_range: c.byte_range(),
                advance: c.spaced_advance(self.spacing),
                is_rtl: self.is_rtl,
            });
        });
    }

    /// Returns the first cluster in visual left-to-right order without
    /// walking the rest of the span.
    pub fn first_cluster(&self, shaped: &ShapedText) -> Option<SpanCluster> {
        let mut clusters = shaped.clusters(self.cluster_range.clone());
        let c = if self.is_rtl {
            clusters.next_back()?
        } else {
            clusters.next()?
        };
        Some(SpanCluster {
            text_range: c.byte_range(),
            advance: c.spaced_advance(self.spacing),
            is_rtl: self.is_rtl,
        })
    }

    /// Glyphs in visual left-to-right order with spacing applied.
    pub fn glyphs(&self, shaped: &ShapedText) -> Vec<ShapedGlyph> {
        let mut out = Vec::new();
        self.for_each_glyph(shaped, |g| out.push(g));
        out
    }

    /// Visits every glyph in visual left-to-right order with spacing applied,
    /// without allocating.
    pub fn for_each_glyph(&self, shaped: &ShapedText, f: impl FnMut(ShapedGlyph)) {
        // Most text has no spacing: its glyphs are as they are kept, with
        // nothing read of the clusters they are in.
        if self.spacing.is_none() {
            #[cfg(debug_assertions)]
            {
                let mut kept = Vec::new();
                shaped.for_each_glyph_kept(&self.cluster_range, self.is_rtl, |g| kept.push(g));
                let mut read = Vec::new();
                self.for_each_glyph_of_clusters(shaped, |g| read.push(g));
                assert_eq!(
                    kept, read,
                    "a span's glyphs as kept, and read by the cluster"
                );
            }
            shaped.for_each_glyph_kept(&self.cluster_range, self.is_rtl, f);
            return;
        }
        self.for_each_glyph_of_clusters(shaped, f);
    }

    /// [`Self::for_each_glyph`], a cluster at a time.
    fn for_each_glyph_of_clusters(&self, shaped: &ShapedText, mut f: impl FnMut(ShapedGlyph)) {
        let clusters = shaped.clusters(self.cluster_range.clone());
        // What a cluster's spacing adds goes to the last of its glyphs
        // given.
        let mut each = |c: Cluster<'_>, last: usize, index: usize| {
            let mut g = shaped.glyph(index, shaped.glyphs[index]);
            if index == last {
                g.advance += c.spacing_delta(self.spacing);
            }
            f(g);
        };
        if self.is_rtl {
            // Reversing both clusters and per-cluster glyphs restores exact
            // HarfBuzz visual order.
            for c in clusters.rev() {
                let glyphs = c.glyph_indices();
                for index in glyphs.clone().rev() {
                    each(c, glyphs.start, index);
                }
            }
        } else {
            for c in clusters {
                let glyphs = c.glyph_indices();
                for index in glyphs.clone() {
                    each(c, glyphs.end.wrapping_sub(1), index);
                }
            }
        }
    }

    /// At which of its glyphs an under- or overline is left whole by an
    /// `auto` `text-decoration-skip-ink`, going by their characters.
    pub fn glyphs_keeping_line(&self, shaped: &ShapedText) -> GlyphsKeepingLine {
        let Some(bytes) = self.text_range(shaped) else {
            return GlyphsKeepingLine::None;
        };
        // Nearly every text has none of them, or nothing else: said without
        // going over its glyphs.
        match shaped.analysis.keep_decoration_line(bytes) {
            (false, _) => return GlyphsKeepingLine::None,
            (_, true) => return GlyphsKeepingLine::All,
            _ => {}
        }
        let mut keep = Vec::new();
        self.for_each_kept_cluster(shaped, |c| {
            keep.extend(std::iter::repeat_n(
                c.keeps_decoration_line(),
                c.glyph_indices().len(),
            ));
        });
        GlyphsKeepingLine::Each(keep)
    }

    /// How many glyphs each cluster [`Self::for_each_cluster`] gives has,
    /// in its order: of those [`Self::for_each_glyph`] gives, the next.
    pub fn for_each_glyph_count(&self, shaped: &ShapedText, mut f: impl FnMut(usize)) {
        self.for_each_kept_cluster(shaped, |c| f(c.glyph_indices().len()));
    }

    /// Each cluster in visual left-to-right order, as it is kept.
    fn for_each_kept_cluster(&self, shaped: &ShapedText, mut f: impl FnMut(Cluster<'_>)) {
        let clusters = shaped.clusters(self.cluster_range.clone());
        if self.is_rtl {
            clusters.rev().for_each(&mut f);
        } else {
            clusters.for_each(&mut f);
        }
    }

    /// Positioned glyphs `(glyph_id, PointF)` in visual left-to-right order
    /// starting at `(start_x, baseline_y)`.
    pub fn positioned_glyphs(
        &self,
        shaped: &ShapedText,
        start_x: f32,
        baseline_y: f32,
    ) -> (Vec<u16>, Vec<gfx::PointF>) {
        let visual = self.glyphs(shaped);
        let mut ids = Vec::with_capacity(visual.len());
        let mut positions = Vec::with_capacity(visual.len());
        let mut pen_x = start_x;
        for g in visual {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "OpenType glyph IDs are 16-bit"
            )]
            ids.push(g.id as u16);
            positions.push(gfx::PointF::new(
                pen_x + g.x_offset,
                baseline_y + g.y_offset,
            ));
            pen_x += g.advance;
        }
        (ids, positions)
    }
}

/// Diagnostic counters exposed by [`ShapeContext::stats`] for tests and
/// benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShapeStats {
    pub layouts_reused: usize,
    pub words_reused: usize,
    pub words_shaped: usize,
    pub words_joined: usize,
    pub primary_font_hits: usize,
    pub fallback_font_queries: usize,
    pub line_breaks_looked_up: usize,
    pub line_breaks_given: usize,
}

#[derive(PartialEq, Eq, Hash)]
struct InstanceKey {
    blob_id: u64,
    index: u32,
    synthesis_variations: SmallVec<[([u8; 4], u32); 4]>,
    variations: SmallVec<[([u8; 4], u32); 4]>,
}

#[derive(PartialEq, Eq, Hash)]
struct PlanKey {
    blob_id: u64,
    index: u32,
    direction: u8,
    script: [u8; 4],
    language: Option<Box<str>>,
    features: SmallVec<[([u8; 4], u16); 8]>,
    coords: SmallVec<[i16; 4]>,
}

/// Scratch buffer capacity threshold (in elements) above which reusable
/// shaping buffers are dropped after a single huge run instead of staying
/// resident on [`ShapeContext`]. At 65,536 elements, `harfrust::Buffer` stays
/// under ~2.5 MiB and `word_scratch` under ~1 MiB for normal pages.
const MAX_SCRATCH_CAP: usize = 65_536;

#[derive(Default)]
struct WordScratch {
    glyphs: Vec<GlyphRecord>,
    offsets: Vec<GlyphOffset>,
}

impl WordScratch {
    fn release_if_oversized(&mut self) {
        if self.glyphs.capacity() > MAX_SCRATCH_CAP {
            self.glyphs = Vec::new();
        }
        if self.offsets.capacity() > MAX_SCRATCH_CAP {
            self.offsets = Vec::new();
        }
    }
}

/// Reusable text shaping context owning the Unicode analyzer, HarfBuzz
/// caches, word-level shaping cache, and paragraph-level shaping cache
/// (Blink's `HarfBuzzShaper` + `ShapeCache`).
pub struct ShapeContext {
    analyzer: Analyzer,
    cache: ShapeCache,
    words: Words,
    harf_fonts: FxHashMap<(u64, u32), harfrust::Font>,
    harf_instances: FxHashMap<InstanceKey, harfrust::Font>,
    harf_plans: FxHashMap<PlanKey, harfrust::ShapePlan>,
    buffer: harfrust::Buffer,
    features_scratch: Vec<harfrust::Feature>,
    word_scratch: WordScratch,
    font_generation: u64,
    primary_font_hits: usize,
    fallback_font_queries: usize,
}

impl Default for ShapeContext {
    fn default() -> Self {
        Self::new()
    }
}

impl ShapeContext {
    pub fn new() -> Self {
        Self {
            analyzer: Analyzer::new(),
            cache: ShapeCache::default(),
            words: Words::default(),
            harf_fonts: FxHashMap::default(),
            harf_instances: FxHashMap::default(),
            harf_plans: FxHashMap::default(),
            buffer: harfrust::Buffer::new(),
            features_scratch: Vec::new(),
            word_scratch: WordScratch::default(),
            font_generation: 0,
            primary_font_hits: 0,
            fallback_font_queries: 0,
        }
    }

    /// Clears layout and word shaping caches (retaining HarfBuzz buffer
    /// capacity). Called automatically when [`FontContext::generation`]
    /// advances.
    pub fn clear_caches(&mut self) {
        self.cache.clear(&mut self.words);
        self.harf_fonts.clear();
        self.harf_instances.clear();
        self.harf_plans.clear();
    }

    /// Enables or disables word-level shaping (enabled by default; toggled in
    /// tests and debug cross-checks).
    pub fn set_shape_words(&mut self, enabled: bool) {
        self.words.enabled = enabled;
    }

    /// Resets all diagnostic counters to zero.
    pub fn reset_stats(&mut self) {
        self.cache.reused = 0;
        self.words.reused = 0;
        self.words.shaped = 0;
        self.words.joined = 0;
        self.primary_font_hits = 0;
        self.fallback_font_queries = 0;
    }

    /// Returns cumulative shaping and cache counters.
    pub fn stats(&self) -> ShapeStats {
        let (lb_looked_up, lb_given) = self.analyzer.line_breaks_looked_up();
        ShapeStats {
            layouts_reused: self.cache.reused,
            words_reused: self.words.reused,
            words_shaped: self.words.shaped,
            words_joined: self.words.joined,
            primary_font_hits: self.primary_font_hits,
            fallback_font_queries: self.fallback_font_queries,
            line_breaks_looked_up: lb_looked_up,
            line_breaks_given: lb_given,
        }
    }

    /// Analyzes and shapes `input` into a shared [`Arc<ShapedText>`].
    pub fn shape(&mut self, fonts: &mut FontContext, input: &ShapeInput<'_>) -> Arc<ShapedText> {
        self.shape_with_line_breaks(fonts, input, &[])
    }

    /// Analyzes and shapes `input`, using per-character line-break rules when
    /// `char_line_breaks` is non-empty (for paragraphs mixing `word-break`
    /// values across inline elements).
    pub fn shape_with_line_breaks(
        &mut self,
        fonts: &mut FontContext,
        input: &ShapeInput<'_>,
        char_line_breaks: &[crate::analysis::LineBreakRule],
    ) -> Arc<ShapedText> {
        let _part = memory::part(memory::Part::Text);
        if fonts.generation() != self.font_generation {
            self.clear_caches();
            self.font_generation = fonts.generation();
        }

        if input.text.is_empty() || input.styles.is_empty() {
            let analysis =
                self.analyzer
                    .analyze_with_char_rules(input.text, input.analysis, char_line_breaks);
            return Arc::new(ShapedText {
                analysis,
                has_safe_to_concat_flags: input.produce_unsafe_to_concat,
                ..ShapedText::default()
            });
        }

        // Looked up before the text is analyzed: a text shaped before has its
        // analysis with it, and most texts were shaped before.
        let doc_fonts_id = fonts.document_fonts_id();
        let key = CacheKey::new(input, char_line_breaks, doc_fonts_id, self.cache.hasher());

        if let Some(result) = self.cache.get(&key) {
            self.cache.reused = self.cache.reused.saturating_add(1);
            #[cfg(debug_assertions)]
            {
                // With an analyzer of its own, for the counters to read the
                // same as in a build without this check.
                let analysis = Analyzer::new().analyze_with_char_rules(
                    input.text,
                    input.analysis,
                    char_line_breaks,
                );
                let font_styles =
                    self.cache
                        .font_styles(input.styles, doc_fonts_id, &mut self.words);
                let was_words = self.words.enabled;
                let pending_len = fonts.pending_web_fonts.len();
                self.words.enabled = false;
                let (fresh, _) = self.shape_uncached(fonts, input, analysis, &font_styles, false);
                fonts.pending_web_fonts.truncate(pending_len);
                self.words.enabled = was_words;
                debug_assert!(
                    cache::same_shaping(&fresh, &result),
                    "cached shaping diverged from fresh whole-text shaping for {:?}",
                    input.text
                );
            }
            return result;
        }

        let analysis =
            self.analyzer
                .analyze_with_char_rules(input.text, input.analysis, char_line_breaks);
        let font_styles = self
            .cache
            .font_styles(input.styles, doc_fonts_id, &mut self.words);

        #[cfg(debug_assertions)]
        let words_before = (self.words.reused, self.words.shaped, self.words.joined);

        #[cfg(debug_assertions)]
        let analyzed = analysis.clone();
        let (shaped, saw_unloaded) =
            self.shape_uncached(fonts, input, analysis, &font_styles, true);
        let shaped = Arc::new(shaped);

        #[cfg(debug_assertions)]
        if (self.words.reused, self.words.shaped, self.words.joined) != words_before {
            let was_words = self.words.enabled;
            let pending_len = fonts.pending_web_fonts.len();
            self.words.enabled = false;
            let (whole, _) = self.shape_uncached(fonts, input, analyzed, &font_styles, false);
            fonts.pending_web_fonts.truncate(pending_len);
            self.words.enabled = was_words;
            debug_assert!(
                cache::same_shaping(&whole, &shaped),
                "word-cached shaping diverged from whole-text shaping for {:?}",
                input.text
            );
        }

        // Skip caching when an `Unloaded` author face was touched so repeated
        // shaping under the same snapshot still reports the pending face ID.
        if !saw_unloaded {
            self.cache.insert(key, Arc::clone(&shaped));
        }
        shaped
    }

    fn shape_uncached(
        &mut self,
        fonts: &mut FontContext,
        input: &ShapeInput<'_>,
        analysis: TextAnalysis,
        font_styles: &[u32],
        record_selector_stats: bool,
    ) -> (ShapedText, bool) {
        let segments = itemize(input, &analysis);

        // Most characters are a cluster of one glyph: room for that many up
        // front, in place of growing to it a doubling at a time.
        let chars = input.text.chars().count();
        let mut shaped = ShapedText {
            glyphs: Vec::with_capacity(chars),
            analysis,
            has_safe_to_concat_flags: input.produce_unsafe_to_concat,
            ..ShapedText::default()
        };

        for seg in &segments {
            let style = &input.styles[seg.style_index];
            fonts.prepare_fallbacks(seg.script, style.han_language());
        }
        let mut selector = fonts.selector();
        for seg in &segments {
            let style = &input.styles[seg.style_index];
            let font_style_id = font_styles[seg.style_index];
            selector.set_script(seg.script, style.han_language());
            selector.configure(style.families, style.attributes(), false);

            self.shape_segment(
                input.text,
                seg,
                style,
                font_style_id,
                input.scale,
                &mut selector,
                &mut shaped,
            );
        }

        if record_selector_stats {
            let (hits, queries) = selector.stats();
            self.primary_font_hits = self.primary_font_hits.saturating_add(hits);
            self.fallback_font_queries = self.fallback_font_queries.saturating_add(queries);
        }

        let saw_unloaded = selector.saw_unloaded();
        #[cfg(debug_assertions)]
        shaped.debug_check(input.text.len());
        (shaped, saw_unloaded)
    }

    #[expect(clippy::too_many_arguments, reason = "segment shaping inputs")]
    fn shape_segment(
        &mut self,
        text: &str,
        seg: &Segment,
        style: &ShapeStyle<'_>,
        font_style_id: u32,
        scale: f32,
        selector: &mut FontSelector<'_>,
        shaped: &mut ShapedText,
    ) {
        if seg.byte_range.is_empty() {
            return;
        }

        let is_rtl = seg.bidi_level & 1 == 1;
        let direction = if is_rtl {
            harfrust::Direction::RightToLeft
        } else {
            harfrust::Direction::LeftToRight
        };
        let hb_script =
            harfrust::Script::from_iso15924_tag(harfrust::Tag::new(&seg.script.to_bytes()))
                .unwrap_or_else(|| {
                    harfrust::Script::from_iso15924_tag(harfrust::Tag::new(b"Latn"))
                        .expect("Latn is a valid ISO 15924 script")
                });
        let language = style
            .language
            .and_then(|tag| harfrust::Language::from_str(tag).ok());

        // Effective OpenType features: copy caller features and disable common
        // ligatures when letter-spacing is non-zero (CSS Text 3 §8.2).
        let mut effective_features: SmallVec<[FontFeature; 8]> =
            SmallVec::from_slice(style.features);
        if style.letter_spacing != 0.0 {
            effective_features.push(FontFeature::new(*b"liga", 0));
            effective_features.push(FontFeature::new(*b"clig", 0));
        }

        self.features_scratch.clear();
        self.features_scratch.extend(
            effective_features.iter().map(|f| {
                harfrust::Feature::new(harfrust::Tag::new(&f.tag), u32::from(f.value), ..)
            }),
        );

        let ShapeContext {
            harf_fonts,
            harf_instances,
            harf_plans,
            buffer,
            features_scratch,
            words,
            word_scratch,
            ..
        } = self;

        let mut harf = Harf {
            harf_fonts,
            harf_instances,
            harf_plans,
            buffer,
            features: features_scratch,
            raw_features: &effective_features,
            variations: style.variations,
            direction,
            direction_key: u8::from(is_rtl),
            script: hb_script,
            script_bytes: seg.script.to_bytes(),
            language,
            language_str: style.language,
            point_size: style.font_size,
            produce_unsafe_to_concat: shaped.has_safe_to_concat_flags,
        };

        let seg_text = &text[seg.byte_range.clone()];
        let has_emoji = shaped.analysis.has_emoji(seg.byte_range.clone());
        let can_split = !shaped.has_safe_to_concat_flags
            && !has_emoji
            && !seg_text.contains('\t')
            && words.may_split(!is_rtl, seg.script, &effective_features);

        if can_split {
            let mark = shaped.mark();
            let split_ok = shape_words(
                &mut harf,
                words,
                word_scratch,
                text,
                seg,
                style,
                font_style_id,
                scale,
                &effective_features,
                selector,
                shaped,
            );
            word_scratch.release_if_oversized();
            if split_ok {
                return;
            }
            shaped.truncate(mark);
        }

        // Whole-segment fallback shaping (RTL, Arabic/Syriac, rare features,
        // tabs, unsafe-to-concat, or fonts with SpaceReach::Across).
        shape_segment_whole(&mut harf, text, seg, style, scale, selector, shaped);
    }
}

#[derive(Debug, PartialEq)]
struct Segment {
    byte_range: Range<usize>,
    style_index: usize,
    bidi_level: u8,
    script: Script,
}

/// Splits the text at grapheme boundaries whenever `(RunStyle, bidi_level,
/// script)` changes or an `out_of_flow_boxes` byte offset falls before a
/// grapheme. A grapheme cluster is under what its first character is.
fn itemize(input: &ShapeInput<'_>, analysis: &TextAnalysis) -> Vec<Segment> {
    // Most texts are of one script, level and style, with no box in them:
    // nothing to split them at.
    if let [run] = analysis.runs()
        && input.style_ranges.is_empty()
        && input.out_of_flow_boxes.is_empty()
    {
        let whole = vec![Segment {
            byte_range: 0..input.text.len(),
            style_index: 0,
            bidi_level: run.bidi_level,
            script: run.script,
        }];
        debug_assert_eq!(whole, itemize_each(input, analysis));
        return whole;
    }
    itemize_each(input, analysis)
}

/// [`itemize`], going over the text: one pass over its bytes, with nothing
/// looked up but at where a grapheme cluster starts.
fn itemize_each(input: &ShapeInput<'_>, analysis: &TextAnalysis) -> Vec<Segment> {
    let (text, styles) = (input.text, input.styles);
    let out_of_flow_boxes = input.out_of_flow_boxes;
    let run_styles: Vec<RunStyle> = styles.iter().map(RunStyle::of).collect();
    // The range in one style the byte being read is in (where it ends,
    // and the style), and the ones after.
    let mut styled = input.style_ends();
    let mut style = styled.next();

    let mut box_iter = out_of_flow_boxes.iter().copied().peekable();
    let mut runs = analysis.runs().iter();
    let Some(mut run) = runs.next() else {
        return Vec::new();
    };
    let mut segments: Vec<Segment> = Vec::new();

    let bytes = text.as_bytes().iter().zip(analysis.flags_of_bytes());
    for (byte_start, (&byte, flags)) in bytes.enumerate() {
        // A byte inside a character (`0b10xx_xxxx`) starts nothing, and
        // the text's first character starts a grapheme cluster.
        if byte & 0xC0 == 0x80 || !flags.is_grapheme_start() {
            continue;
        }

        let mut split_by_box = false;
        while let Some(&b) = box_iter.peek()
            && b <= byte_start
        {
            let _ = box_iter.next();
            if b > 0 && b == byte_start {
                split_by_box = true;
            }
        }

        while run.end as usize <= byte_start
            && let Some(next) = runs.next()
        {
            run = next;
        }
        while style.is_some_and(|(end, _)| end <= byte_start) {
            style = styled.next();
        }
        let style_idx = style.map_or(0, |(_, index)| index);

        let can_extend = !split_by_box
            && segments.last().is_some_and(|last| {
                last.bidi_level == run.bidi_level
                    && last.script == run.script
                    && (last.style_index == style_idx
                        || run_styles[last.style_index] == run_styles[style_idx])
            });
        if !can_extend {
            // The one before ends here; this one at the text's end, until
            // another starts.
            if let Some(last) = segments.last_mut() {
                last.byte_range.end = byte_start;
            }
            segments.push(Segment {
                byte_range: byte_start..text.len(),
                style_index: style_idx,
                bidi_level: run.bidi_level,
                script: run.script,
            });
        }
    }

    segments
}

struct Harf<'a> {
    harf_fonts: &'a mut FxHashMap<(u64, u32), harfrust::Font>,
    harf_instances: &'a mut FxHashMap<InstanceKey, harfrust::Font>,
    harf_plans: &'a mut FxHashMap<PlanKey, harfrust::ShapePlan>,
    buffer: &'a mut harfrust::Buffer,
    features: &'a [harfrust::Feature],
    raw_features: &'a [FontFeature],
    variations: &'a [gfx::FontVariation],
    direction: harfrust::Direction,
    direction_key: u8,
    script: harfrust::Script,
    script_bytes: [u8; 4],
    language: Option<harfrust::Language>,
    language_str: Option<&'a str>,
    point_size: f32,
    produce_unsafe_to_concat: bool,
}

impl Harf<'_> {
    fn shape<R>(
        &mut self,
        font: &SelectedFont,
        text: &str,
        byte_range: Range<usize>,
        use_context: bool,
        f: impl FnOnce(&harfrust::Buffer, &[i16]) -> R,
    ) -> R {
        let font_key = (font.blob.id(), font.index);
        if self.harf_fonts.len() >= MAX_HARF_FONTS && !self.harf_fonts.contains_key(&font_key) {
            self.harf_fonts.clear();
        }
        let base_font = self.harf_fonts.entry(font_key).or_insert_with(|| {
            let (data, _) = font.blob.clone().into_raw_parts();
            harfrust::Font::new(data, font.index)
                .expect("font passed usable-em check when registered")
        });

        let synth_vars: SmallVec<[([u8; 4], u32); 4]> = font
            .synthesis
            .variation_settings()
            .map(|(tag, val)| (tag.to_bytes(), val.to_bits()))
            .collect();
        let user_vars: SmallVec<[([u8; 4], u32); 4]> = self
            .variations
            .iter()
            .map(|v| (v.tag, v.value.to_bits()))
            .collect();
        let inst_key = InstanceKey {
            blob_id: font.blob.id(),
            index: font.index,
            synthesis_variations: synth_vars,
            variations: user_vars,
        };
        if self.harf_instances.len() >= MAX_HARF_INSTANCES
            && !self.harf_instances.contains_key(&inst_key)
        {
            self.harf_instances.clear();
        }
        let variations = self.variations;
        let instance = self.harf_instances.entry(inst_key).or_insert_with(|| {
            let synth = font
                .synthesis
                .variation_settings()
                .map(|(tag, val)| (harfrust::Tag::new(&tag.to_bytes()), val));
            let user = variations
                .iter()
                .map(|v| (harfrust::Tag::new(&v.tag), v.value));
            base_font
                .instance_builder()
                .variations(synth.chain(user))
                .build()
        });

        let coords: SmallVec<[i16; 4]> = instance
            .normalized_coords()
            .iter()
            .map(|c| c.to_bits())
            .collect();

        let plan_key = PlanKey {
            blob_id: font.blob.id(),
            index: font.index,
            direction: self.direction_key,
            script: self.script_bytes,
            language: self.language_str.map(Box::from),
            features: self
                .raw_features
                .iter()
                .map(|feat| (feat.tag, feat.value))
                .collect(),
            coords: coords.clone(),
        };
        if self.harf_plans.len() >= MAX_HARF_PLANS && !self.harf_plans.contains_key(&plan_key) {
            self.harf_plans.clear();
        }
        let direction = self.direction;
        let script = self.script;
        let language = &self.language;
        let features = self.features;
        let plan = self.harf_plans.entry(plan_key).or_insert_with(|| {
            harfrust::ShapePlan::new(
                instance,
                direction,
                Some(script),
                language.as_ref(),
                features,
            )
        });

        let buffer = &mut *self.buffer;
        buffer.clear();
        buffer.set_cluster_level(harfrust::ClusterLevel::MonotoneCharacters);
        buffer.set_flags(if self.produce_unsafe_to_concat {
            harfrust::BufferFlags::PRODUCE_UNSAFE_TO_CONCAT
        } else {
            harfrust::BufferFlags::empty()
        });

        let run_text = &text[byte_range.clone()];
        buffer.reserve(run_text.len());
        // A glyph's cluster is the byte of the run its first character
        // starts at: what a cluster of the shaped text is placed by.
        for (i, ch) in run_text.char_indices() {
            // Shape tabs as spaces so they never draw .notdef tofu; line
            // breaking later expands tab advances to the next tab stop.
            let shaped_ch = if ch == '\t' { ' ' } else { ch };
            let cluster = u32::try_from(i).unwrap_or(u32::MAX);
            buffer.push(shaped_ch.into(), cluster);
        }

        if use_context {
            buffer.set_pre_context(&text[..byte_range.start]);
            buffer.set_post_context(&text[byte_range.end..]);
        } else {
            buffer.set_pre_context("");
            buffer.set_post_context("");
        }
        buffer.set_direction(direction);
        buffer.set_script(Some(script));
        buffer.set_language(language.clone());

        let _ = harfrust::shape(
            &harfrust::ShaperFont::new(instance),
            buffer,
            harfrust::ShapeOptions::new()
                .plan(Some(plan))
                .features(features)
                .point_size(Some(self.point_size)),
        );

        let out = f(buffer, &coords);
        // Release oversized HarfBuzz scratch storage after a single huge run so
        // it does not pin tens of MiB permanently on `ShapeContext`.
        if run_text.len() > MAX_SCRATCH_CAP || buffer.len() > MAX_SCRATCH_CAP {
            *buffer = harfrust::Buffer::new();
        }
        out
    }
}

fn shape_segment_whole(
    harf: &mut Harf<'_>,
    text: &str,
    seg: &Segment,
    style: &ShapeStyle<'_>,
    scale: f32,
    selector: &mut FontSelector<'_>,
    shaped: &mut ShapedText,
) {
    // An emoji is looked for with the emoji family after the style's: a
    // segment with one is asked about a cluster at a time.
    if shaped.analysis.has_emoji(seg.byte_range.clone()) {
        shape_clusters(
            harf,
            text,
            seg,
            seg.byte_range.clone(),
            style,
            scale,
            selector,
            shaped,
        );
        return;
    }
    // An inline object is a run of its own, in the font of the run before
    // it when there is one; the text between two is shaped as text of the
    // style's fonts. The selector comes set for the segment's style, and
    // for no emoji.
    let mut before: Option<SelectedFont> = None;
    let mut at = seg.byte_range.start;
    while at < seg.byte_range.end {
        if shaped.analysis.flags(at).is_inline_object() {
            let end = shaped.analysis.grapheme_end(at, seg.byte_range.end);
            if let Some(font) = before.take().or_else(|| selector.select(&text[at..end])) {
                shape_run(harf, text, seg, style, scale, shaped, &font, at..end, true);
                before = Some(font);
            }
            at = end;
            continue;
        }
        let end = text[at..seg.byte_range.end]
            .match_indices('\u{FFFC}')
            .map(|(offset, _)| at.saturating_add(offset))
            .find(|&object| shaped.analysis.flags(object).is_inline_object())
            .unwrap_or(seg.byte_range.end);
        before = shape_text(harf, text, seg, at..end, style, scale, selector, shaped);
        at = end;
    }
}

/// Shapes bytes `range` of `seg`, text with no emoji and no inline object
/// in it, as runs of the style's fonts; the font of the last of them.
///
/// The text is shaped in the style's first font before anything is asked of
/// what the font has: what comes out with no glyph missing is the run, with
/// no character looked up twice (Blink's `HarfBuzzShaper` shapes with the
/// primary font and goes to the next for what came out `.notdef`). With
/// some missing, each stretch of the text in one font is shaped as a run of
/// its own.
#[expect(clippy::too_many_arguments, reason = "all run metadata from shaper")]
fn shape_text(
    harf: &mut Harf<'_>,
    text: &str,
    seg: &Segment,
    range: Range<usize>,
    style: &ShapeStyle<'_>,
    scale: f32,
    selector: &mut FontSelector<'_>,
    shaped: &mut ShapedText,
) -> Option<SelectedFont> {
    let Some(first) = selector.first_font() else {
        // Every cluster is in the font of last resort.
        shape_clusters(harf, text, seg, range, style, scale, selector, shaped);
        return None;
    };
    let rtl = seg.bidi_level & 1 == 1;
    let lacking = harf.shape(&first, text, range.clone(), true, |buf, coords| {
        let lacking = lacking_units(buf, rtl, &shaped.analysis, &range, text);
        if lacking.is_empty() {
            shaped.push_run(
                range.clone(),
                seg.bidi_level,
                seg.script,
                style,
                scale,
                false,
                &first,
                HarfGlyph::of_buffer(buf),
                coords,
            );
        }
        lacking
    });
    if lacking.is_empty() {
        return Some(first);
    }
    let mut last = None;
    for (font, of) in font_runs(&range, &lacking, &first, selector, text) {
        shape_run(harf, text, seg, style, scale, shaped, &font, of, false);
        last = Some(font);
    }
    last
}

/// What became of a part of a word given to its font.
enum Part {
    /// Shaped, and put in the run being put together.
    Pushed,
    /// The font's shaping reaches across spaces: its text isn't shaped a
    /// word at a time.
    Across,
    /// The font lacks a glyph for these of its bytes, and nothing was kept
    /// of it: [`lacking_units`].
    Lacks(SmallVec<[Range<usize>; 2]>),
}

/// The bytes of `text` that what was shaped of `range` in a font has no
/// glyph for: each a stretch of whole clusters of the shaping and whole
/// grapheme clusters with a `.notdef` in it, in order; none when the font
/// has all of the text. A control character is no lack, which no font
/// draws.
///
/// What a font lacks is read from what it shaped, not from its character
/// map: a font with no glyph for a character may still shape it, from the
/// parts it is composed of or as the composed character of its parts.
fn lacking_units(
    buffer: &harfrust::Buffer,
    rtl: bool,
    analysis: &TextAnalysis,
    range: &Range<usize>,
    text: &str,
) -> SmallVec<[Range<usize>; 2]> {
    let byte = |cluster: u32| {
        range
            .start
            .saturating_add(usize::try_from(cluster).unwrap_or(usize::MAX))
    };
    let lacks = |info: &harfrust::GlyphInfo| {
        info.glyph_id == 0
            && !text
                .get(byte(info.cluster)..)
                .and_then(|rest| rest.chars().next())
                .is_some_and(is_undrawn_control)
    };
    let mut units = SmallVec::new();
    let infos = buffer.glyph_infos();
    if !infos.iter().any(lacks) {
        return units;
    }
    // In the order of the text: shaped from the right, the last is first.
    let mut glyphs: SmallVec<[(usize, bool); 32]> = infos
        .iter()
        .map(|info| (byte(info.cluster), lacks(info)))
        .collect();
    if rtl {
        glyphs.reverse();
    }
    let mut rest = &glyphs[..];
    let mut from = range.start;
    while let Some(&(first, _)) = rest.first() {
        // To the next glyph that starts both a cluster of the shaping and a
        // grapheme cluster.
        let count = rest
            .iter()
            .zip(rest.iter().skip(1))
            .position(|(&(before, _), &(at, _))| at != before && analysis.starts_grapheme(at))
            .map_or(rest.len(), |pair| pair.saturating_add(1));
        let (unit, after) = rest.split_at(count);
        let to = after.first().map_or(range.end, |&(at, _)| at);
        debug_assert!(
            first >= from && to > from,
            "glyphs in the order of the text"
        );
        if unit.iter().any(|&(_, lacks)| lacks) {
            units.push(from..to);
        }
        from = to;
        rest = after;
    }
    units
}

/// The stretches of `range` in one font each, in order, when `first` lacks
/// `lacking` of it: the font picked for each of those, and `first` for the
/// rest, as for what no font has.
fn font_runs(
    range: &Range<usize>,
    lacking: &[Range<usize>],
    first: &SelectedFont,
    selector: &mut FontSelector<'_>,
    text: &str,
) -> SmallVec<[(SelectedFont, Range<usize>); 4]> {
    let mut runs: SmallVec<[(SelectedFont, Range<usize>); 4]> = SmallVec::new();
    // Next to what is in the same font, more of its run.
    let mut push = |font: Option<SelectedFont>, of: Range<usize>| {
        let font = font.as_ref().unwrap_or(first);
        match runs.last_mut() {
            _ if of.is_empty() => {}
            Some((last, bytes)) if last.same_face(font) => bytes.end = of.end,
            _ => runs.push((font.clone(), of)),
        }
    };
    let mut at = range.start;
    for unit in lacking {
        push(None, at..unit.start);
        push(selector.select(&text[unit.clone()]), unit.clone());
        at = unit.end;
    }
    push(None, at..range.end);
    runs
}

/// Shapes bytes `of` of `seg` in `font`, with the text around them, as a
/// run of it.
#[expect(clippy::too_many_arguments, reason = "all run metadata from shaper")]
fn shape_run(
    harf: &mut Harf<'_>,
    text: &str,
    seg: &Segment,
    style: &ShapeStyle<'_>,
    scale: f32,
    shaped: &mut ShapedText,
    font: &SelectedFont,
    of: Range<usize>,
    is_inline_object: bool,
) {
    harf.shape(font, text, of.clone(), true, |buf, coords| {
        shaped.push_run(
            of,
            seg.bidi_level,
            seg.script,
            style,
            scale,
            is_inline_object,
            font,
            HarfGlyph::of_buffer(buf),
            coords,
        );
    });
}

/// Shapes bytes `range` of `seg` a font at a time, each grapheme cluster in
/// the font picked for it: a run for each stretch of clusters in one font.
#[expect(clippy::too_many_arguments, reason = "all run metadata from shaper")]
fn shape_clusters(
    harf: &mut Harf<'_>,
    text: &str,
    seg: &Segment,
    range: Range<usize>,
    style: &ShapeStyle<'_>,
    scale: f32,
    selector: &mut FontSelector<'_>,
    shaped: &mut ShapedText,
) {
    let mut run: Option<(SelectedFont, Range<usize>, bool)> = None;
    let mut at = range.start;

    while at < range.end {
        let g_byte_start = at;
        let g_byte_end = shaped.analysis.grapheme_end(at, range.end);
        at = g_byte_end;

        let g_text = &text[g_byte_start..g_byte_end];
        let first = shaped.analysis.flags(g_byte_start);
        let is_inline_object = first.is_inline_object();

        // An inline object is shaped as its own run taking the preceding run's
        // font when available.
        if is_inline_object && let Some((run_font, byte_r, was_obj)) = run.take() {
            shape_run(
                harf, text, seg, style, scale, shaped, &run_font, byte_r, was_obj,
            );
            run = Some((run_font, g_byte_start..g_byte_end, true));
            continue;
        }

        selector.configure(style.families, style.attributes(), first.is_emoji());
        let Some(font) = selector.select(g_text) else {
            continue;
        };

        if let Some((run_font, byte_r, was_obj)) = &mut run
            && run_font.same_face(&font)
            && !*was_obj
            && !is_inline_object
        {
            byte_r.end = g_byte_end;
        } else {
            if let Some((run_font, byte_r, was_obj)) = run.take() {
                shape_run(
                    harf, text, seg, style, scale, shaped, &run_font, byte_r, was_obj,
                );
            }
            run = Some((font, g_byte_start..g_byte_end, is_inline_object));
        }
    }

    if let Some((run_font, byte_r, was_obj)) = run {
        shape_run(
            harf, text, seg, style, scale, shaped, &run_font, byte_r, was_obj,
        );
    }
}

/// Where a word starts in the run being put together: in the text, and in
/// the shaped text's glyphs, which are cut back to there when the word is
/// shaped again with the one after it.
#[derive(Clone, Copy, Default)]
struct RunWord {
    glyph: usize,
    byte: usize,
    space: bool,
    joins_next: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Join {
    Nothing,
    Last,
    LastTwo,
}

struct PendingWordRun {
    font: SelectedFont,
    byte_range: Range<usize>,
    coords: Vec<i16>,
    /// Its glyphs' records, the last of the shaped text's.
    open: OpenRun,
}

/// A word's shaping in one font, as it goes into a [`ShapedText`] but for
/// where it is: its glyphs' records are placed from its own first byte.
/// Nothing in it is by what is around the word: a word, and each font's
/// part of one, starts and ends at a grapheme cluster boundary, and what
/// its clusters are is read off the text wherever the word is met.
#[derive(Clone, Copy)]
struct WordShape<'a> {
    records: Records<'a>,
    /// The first and last glyphs the shaper gave for it; `None` of no glyph.
    ends: Option<GlyphEnds>,
}

/// The runs of a segment shaped word by word, put straight into the shaped
/// text: a word's glyphs are copied in at where the word is, with nothing
/// converted again when the run ends.
struct WordRuns<'a, 't> {
    text: &'t str,
    seg: &'t Segment,
    style: &'t ShapeStyle<'t>,
    scale: f32,
    shaped: &'a mut ShapedText,
    run: Option<PendingWordRun>,
    word: RunWord,
    previous: Option<RunWord>,
    /// The last glyph the shaper gave for the run so far; `None` when the
    /// last of what went in had no glyph.
    last: Option<u32>,
    joined: usize,
}

impl WordRuns<'_, '_> {
    #[expect(clippy::too_many_arguments, reason = "word run append state")]
    fn push(
        &mut self,
        harf: &mut Harf<'_>,
        font: &SelectedFont,
        byte_range: Range<usize>,
        word: WordShape<'_>,
        coords: &[i16],
        reach: &SpaceReach,
        starts_word: bool,
        space: bool,
        space_marks: bool,
    ) {
        let (join, joins_next) =
            if starts_word && self.run.as_ref().is_some_and(|r| r.font.same_face(font)) {
                self.joins(
                    reach,
                    word.ends.map(|ends| ends.first),
                    byte_range.start,
                    space,
                    space_marks,
                )
            } else {
                (Join::Nothing, false)
            };

        if let Some(pending) = &mut self.run
            && pending.font.same_face(font)
        {
            let ShapedText {
                analysis,
                glyphs,
                offsets,
                ..
            } = &mut *self.shaped;
            if join == Join::Nothing {
                if starts_word {
                    self.previous = Some(self.word);
                    self.word = RunWord {
                        glyph: glyphs.len(),
                        byte: byte_range.start,
                        space,
                        joins_next,
                    };
                }
                append_word(
                    analysis,
                    &mut pending.open,
                    glyphs,
                    offsets,
                    word,
                    byte_range.clone(),
                );
                self.last = word.ends.map(|ends| ends.last);
            } else {
                let start = if join == Join::LastTwo {
                    let run_start = pending.open.pieces().first();
                    let start = self.previous.take().unwrap_or(RunWord {
                        glyph: run_start.map_or(0, |start| start.glyph),
                        byte: pending.byte_range.start,
                        ..RunWord::default()
                    });
                    self.word = start;
                    start
                } else {
                    self.word
                };
                // The words from `start` on, shaped as one: in place of what
                // they were each.
                record::cut_back(glyphs, offsets, start.glyph);
                pending.open.cut_back(start.glyph);
                let scale_factor = units_scale(font, self.style.font_size * self.scale);
                let bytes = start.byte..byte_range.end;
                let open = &mut pending.open;
                let ends = harf.shape(font, self.text, bytes.clone(), false, |buf, _| {
                    records_of(
                        analysis,
                        &bytes,
                        scale_factor,
                        HarfGlyph::of_buffer(buf),
                        false,
                        open,
                        glyphs,
                        offsets,
                    )
                });
                self.last = ends.map(|ends| ends.last);
                self.word.space = space;
                self.word.joins_next = joins_next;
                self.joined = self.joined.saturating_add(1);
            }
            pending.byte_range.end = byte_range.end;
        } else {
            self.flush();
            let ShapedText {
                analysis,
                glyphs,
                offsets,
                ..
            } = &mut *self.shaped;
            let glyph_start = glyphs.len();
            let mut open = OpenRun::new(byte_range.start, glyph_start);
            append_word(
                analysis,
                &mut open,
                glyphs,
                offsets,
                word,
                byte_range.clone(),
            );
            self.last = word.ends.map(|ends| ends.last);
            self.previous = None;
            self.word = RunWord {
                glyph: glyph_start,
                byte: byte_range.start,
                space,
                joins_next: space_marks
                    && matches!(reach, SpaceReach::Beside(beside) if beside.space_ligatures),
            };
            self.run = Some(PendingWordRun {
                font: font.clone(),
                byte_range,
                coords: coords.to_vec(),
                open,
            });
        }
    }

    /// How far back the run is shaped again with the word that starts with
    /// glyph `next` at `byte`, and whether the word after that one is.
    fn joins(
        &self,
        reach: &SpaceReach,
        next: Option<u32>,
        byte: usize,
        space: bool,
        space_marks: bool,
    ) -> (Join, bool) {
        let analysis = &self.shaped.analysis;
        let ignorable = if self.word.space && analysis.flags(byte).is_default_ignorable() {
            Join::Last
        } else {
            Join::Nothing
        };
        let beside = match reach {
            SpaceReach::Apart => return (ignorable, false),
            SpaceReach::Beside(beside) => beside,
            SpaceReach::Across => return (Join::LastTwo, true),
        };
        // Without a glyph on a side there is nothing to ask the font's
        // rules about: shaped as one.
        let (Some(last), Some(next)) = (self.last, next) else {
            return (Join::LastTwo, true);
        };
        let mut join = if self.word.joins_next {
            Join::Last
        } else {
            ignorable
        };
        let mut joins_next = false;
        if space {
            // Whether the character before the space is a mark on another.
            let marks = self.text[..byte].chars().next_back().is_none_or(|before| {
                !analysis
                    .flags(byte.saturating_sub(before.len_utf8()))
                    .is_grapheme_start()
            });
            if beside.moved.before(last) {
                join = join.max(Join::Last);
            }
            if beside.substituted.before(last)
                || (beside.skips_marks && marks)
                || (beside.space_ligatures && space_marks)
            {
                join = join.max(Join::Last);
                joins_next = true;
            }
        }
        if self.word.space {
            if beside.moved.after(next) {
                join = join.max(Join::Last);
            }
            if beside.substituted.after(next) {
                join = Join::LastTwo;
            }
        }
        (join, joins_next)
    }

    fn flush(&mut self) {
        if let Some(pending) = self.run.take() {
            self.shaped.close_run(
                pending.byte_range,
                self.seg.bidi_level,
                self.seg.script,
                self.style,
                self.scale,
                false,
                &pending.font,
                &pending.coords,
                &pending.open,
            );
        }
    }
}

/// Copies a word's shaping in at `bytes` of the text, added to `open`.
fn append_word(
    analysis: &TextAnalysis,
    open: &mut OpenRun,
    glyphs: &mut Vec<GlyphRecord>,
    offsets: &mut Vec<GlyphOffset>,
    word: WordShape<'_>,
    bytes: Range<usize>,
) {
    // What makes a kept word's clusters the same wherever it is met.
    debug_assert!(
        analysis.starts_grapheme(bytes.start) && analysis.starts_grapheme(bytes.end),
        "a word that starts or ends inside a grapheme cluster"
    );
    append_records(open, glyphs, offsets, word.records, bytes);
}

#[expect(
    clippy::too_many_arguments,
    reason = "word shaper borrows split fields"
)]
fn shape_words(
    harf: &mut Harf<'_>,
    words: &mut Words,
    scratch: &mut WordScratch,
    text: &str,
    seg: &Segment,
    style: &ShapeStyle<'_>,
    font_style_id: u32,
    scale: f32,
    effective_features: &[FontFeature],
    selector: &mut FontSelector<'_>,
    shaped: &mut ShapedText,
) -> bool {
    let options_id = words.options_id(seg.script, false, style, scale, effective_features);

    let mut word_ranges = WordRanges::new(text, &shaped.analysis, &seg.byte_range);
    // The space between words is one word met over and over: looked up once
    // for the segment, whose words are all under one style and options.
    let mut space_word: Option<SpaceWord> = None;

    let mut runs = WordRuns {
        text,
        seg,
        style,
        scale,
        shaped,
        run: None,
        word: RunWord::default(),
        previous: None,
        last: None,
        joined: 0,
    };
    let (mut reused, mut shaped_count): (usize, usize) = (0, 0);
    let mut object_font: Option<SelectedFont> = None;
    // What the last font shaped with is to a word, which most of a segment's
    // words are in: read from the font and looked up once for them all.
    let mut last_font: Option<LastFont> = None;

    while let Some(word_bytes) = word_ranges.next(text, &runs.shaped.analysis) {
        let word_text = &text[word_bytes.clone()];
        if runs
            .shaped
            .analysis
            .flags(word_bytes.start)
            .is_inline_object()
        {
            let font = match (runs.run.as_ref(), object_font.take()) {
                (Some(pending), _) => pending.font.clone(),
                (None, Some(f)) => f,
                (None, None) => {
                    let Some(f) = selector.select(word_text) else {
                        return false;
                    };
                    f
                }
            };
            runs.flush();
            harf.shape(&font, text, word_bytes.clone(), false, |buf, coords| {
                runs.shaped.push_run(
                    word_bytes,
                    seg.bidi_level,
                    seg.script,
                    style,
                    scale,
                    true,
                    &font,
                    HarfGlyph::of_buffer(buf),
                    coords,
                );
            });
            object_font = Some(font);
            continue;
        }
        object_font = None;

        let space = word_text.starts_with(' ');
        // A space is one byte: more of them is more characters.
        let space_marks = space && word_text.len() > 1;
        // No more characters than bytes: most words are told by their bytes.
        let keep = word_text.len() <= MAX_WORD_CHARS || word_text.chars().count() <= MAX_WORD_CHARS;

        if word_text == " "
            && let Some(word) = &space_word
        {
            runs.push(
                harf,
                &word.font,
                word_bytes,
                WordShape {
                    records: Records {
                        glyphs: &word.glyphs,
                        offsets: &word.offsets,
                        cuts: &[],
                    },
                    ends: word.ends,
                },
                &word.coords,
                words.reach(word.reach),
                true,
                true,
                false,
            );
            reused = reused.saturating_add(1);
            continue;
        }

        if keep && let Some(word) = words.get(options_id, word_text, font_style_id) {
            if word_text == " "
                && let [wr] = word.runs
            {
                space_word = Some(SpaceWord {
                    font: wr.font.clone(),
                    glyphs: SmallVec::from_slice(&word.glyphs[wr.glyphs.clone()]),
                    offsets: SmallVec::from_slice(&word.offsets[wr.offsets.clone()]),
                    ends: wr.ends,
                    coords: wr.coords.clone(),
                    reach: wr.reach,
                });
            }
            let mut byte = word_bytes.start;
            for (index, wr) in word.runs.iter().enumerate() {
                let b_end = byte.saturating_add(wr.bytes);
                runs.push(
                    harf,
                    &wr.font,
                    byte..b_end,
                    WordShape {
                        // A kept word is shorter than a run.
                        records: Records {
                            glyphs: &word.glyphs[wr.glyphs.clone()],
                            offsets: &word.offsets[wr.offsets.clone()],
                            cuts: &[],
                        },
                        ends: wr.ends,
                    },
                    &wr.coords,
                    words.reach(wr.reach),
                    index == 0,
                    space,
                    space_marks,
                );
                byte = b_end;
            }
            reused = reused.saturating_add(1);
            continue;
        }

        // Shaped in the style's first font before anything is asked of
        // what the font has, as text shaped whole is: most words are wholly
        // in it.
        let Some(first) = selector.first_font() else {
            return false;
        };

        scratch.glyphs.clear();
        scratch.offsets.clear();
        let mut word_runs = Vec::new();
        let mut starts_word = true;
        let mut shape_font_run = |font: SelectedFont, b_range: Range<usize>, whole: bool| -> Part {
            let face = (font.blob.id(), font.index);
            let LastFont {
                reach_id,
                scale_factor,
                ..
            } = match last_font {
                Some(last) if last.face == face => last,
                _ => *last_font.insert(LastFont {
                    face,
                    reach_id: words.reach_id(&font),
                    scale_factor: units_scale(&font, style.font_size * scale),
                }),
            };
            debug_assert_eq!(reach_id, words.reach_id(&font));
            debug_assert_eq!(
                scale_factor.to_bits(),
                units_scale(&font, style.font_size * scale).to_bits()
            );
            let reach = words.reach(reach_id);
            if *reach == SpaceReach::Across {
                return Part::Across;
            }
            // Shaped into what a shaped text holds, placed from this
            // part's own start: what the word is kept as, and what goes
            // into this text.
            let g_start = scratch.glyphs.len();
            let o_start = scratch.offsets.len();
            let analysis = &runs.shaped.analysis;
            let mut open = OpenRun::new(b_range.start, g_start);
            let shaped = harf.shape(&font, text, b_range.clone(), false, |buf, coords| {
                if whole {
                    let lacking = lacking_units(buf, false, analysis, &b_range, text);
                    if !lacking.is_empty() {
                        return Err(lacking);
                    }
                }
                let ends = records_of(
                    analysis,
                    &b_range,
                    scale_factor,
                    HarfGlyph::of_buffer(buf),
                    false,
                    &mut open,
                    &mut scratch.glyphs,
                    &mut scratch.offsets,
                );
                Ok((Box::<[i16]>::from(coords), ends))
            });
            let (coords, ends) = match shaped {
                Ok(shaped) => shaped,
                Err(lacking) => return Part::Lacks(lacking),
            };
            // Numbered from the part's first glyph, as its places are from
            // its first byte.
            let first = u32::try_from(g_start).unwrap_or(u32::MAX);
            for offset in &mut scratch.offsets[o_start..] {
                offset.glyph = offset.glyph.saturating_sub(first);
            }
            // Only of a part longer than a run, which is too long to keep.
            let cuts: SmallVec<[RunCut; 0]> = open
                .pieces()
                .iter()
                .skip(1)
                .map(|cut| RunCut {
                    byte: cut.byte.saturating_sub(b_range.start),
                    glyph: cut.glyph.saturating_sub(g_start),
                })
                .collect();
            debug_assert!(cuts.is_empty() || !keep, "a kept word longer than a run");
            runs.push(
                harf,
                &font,
                b_range.clone(),
                WordShape {
                    records: Records {
                        glyphs: &scratch.glyphs[g_start..],
                        offsets: &scratch.offsets[o_start..],
                        cuts: &cuts,
                    },
                    ends,
                },
                &coords,
                reach,
                starts_word,
                space,
                space_marks,
            );
            starts_word = false;
            word_runs.push(WordRun {
                font,
                bytes: b_range.len(),
                glyphs: g_start..scratch.glyphs.len(),
                offsets: o_start..scratch.offsets.len(),
                ends,
                coords,
                reach: reach_id,
            });
            Part::Pushed
        };

        match shape_font_run(first.clone(), word_bytes.clone(), true) {
            Part::Pushed => {}
            Part::Across => return false,
            // Each stretch of it in one font is a part of the word.
            Part::Lacks(lacking) => {
                for (font, of) in font_runs(&word_bytes, &lacking, &first, selector, text) {
                    if !matches!(shape_font_run(font, of, false), Part::Pushed) {
                        return false;
                    }
                }
            }
        }

        if keep {
            words.insert(
                options_id,
                word_text,
                font_style_id,
                word_runs,
                &scratch.glyphs,
                &scratch.offsets,
            );
            shaped_count = shaped_count.saturating_add(1);
        }
    }

    runs.flush();
    words.reused = words.reused.saturating_add(reused);
    words.shaped = words.shaped.saturating_add(shaped_count);
    words.joined = words.joined.saturating_add(runs.joined);
    true
}

/// A font face's part in shaping a segment's words: where its space reaches,
/// as [`Words::reach_id`] numbers it, and what its units are scaled by at
/// the segment's size.
#[derive(Clone, Copy)]
struct LastFont {
    /// The font's data and its index in it.
    face: (u64, u32),
    reach_id: u32,
    scale_factor: f32,
}

/// The single space between words, as the word cache has it: a copy, so the
/// cache can take new words while it is held.
struct SpaceWord {
    font: SelectedFont,
    glyphs: SmallVec<[GlyphRecord; 1]>,
    offsets: SmallVec<[GlyphOffset; 0]>,
    ends: Option<GlyphEnds>,
    coords: Box<[i16]>,
    reach: u32,
}

/// Splits a segment into words, each a range of the text's bytes, before and
/// after every `' '` and inline object (`'\u{FFFC}'`) at grapheme boundaries,
/// one word at a time: the analysis is given at each step, since the words go
/// into the shaped text that holds it.
#[cfg_attr(debug_assertions, derive(Clone, PartialEq))]
struct WordRanges {
    end: usize,
    /// Where the next word starts.
    byte: usize,
    /// As of the next word's first character, which no word is split before.
    prev_space: bool,
    is_obj: bool,
    prev_obj: bool,
}

impl WordRanges {
    fn new(text: &str, analysis: &TextAnalysis, bytes: &Range<usize>) -> Self {
        let mut ranges = Self {
            end: bytes.end,
            byte: bytes.start,
            prev_space: false,
            is_obj: false,
            prev_obj: false,
        };
        if ranges.byte < ranges.end {
            let _ = ranges.splits_before(text, analysis, ranges.byte);
        }
        ranges
    }

    /// Takes the character at byte `at` in, and says whether a word may
    /// start at it.
    fn splits_before(&mut self, text: &str, analysis: &TextAnalysis, at: usize) -> bool {
        let flags = analysis.flags(at);
        // A space is one byte, and no other character has that byte.
        let space = text.as_bytes().get(at) == Some(&b' ');
        let grapheme_start = flags.is_grapheme_start();
        if grapheme_start {
            self.prev_obj = self.is_obj;
            self.is_obj = flags.is_inline_object();
        }
        let split = grapheme_start && (space || self.prev_space || self.is_obj || self.prev_obj);
        self.prev_space = space;
        split
    }

    fn next(&mut self, text: &str, analysis: &TextAnalysis) -> Option<Range<usize>> {
        if self.byte >= self.end {
            return None;
        }
        #[cfg(debug_assertions)]
        let a_byte_at_a_time = {
            let mut ranges = self.clone();
            let word = ranges.next_from(text, analysis, self.byte.saturating_add(1));
            (word, ranges)
        };

        // With no space and no inline object behind, nothing splits a word
        // before the next of either: the bytes up to it, most of a word,
        // are stepped over without a look at their flags. Other characters
        // start with an inline object's first byte, and are looked at.
        let mut from = self.byte.saturating_add(1);
        if !(self.prev_space || self.is_obj || self.prev_obj) {
            let rest = text.as_bytes().get(from..self.end).unwrap_or_default();
            let plain = rest
                .iter()
                .position(|&byte| byte == b' ' || byte == OBJECT_FIRST_BYTE)
                .unwrap_or(rest.len());
            from = from.saturating_add(plain);
        }
        let word = self.next_from(text, analysis, from);

        #[cfg(debug_assertions)]
        debug_assert!(
            a_byte_at_a_time == (word.clone(), self.clone()),
            "a word's end differs when its bytes are stepped over"
        );
        Some(word)
    }

    /// The word from where the last one ended, with the bytes before `from`
    /// taken to split nothing and leave no space or inline object behind.
    fn next_from(&mut self, text: &str, analysis: &TextAnalysis, from: usize) -> Range<usize> {
        let start = self.byte;
        // A byte inside a character is taken in as one that changes nothing:
        // it has no flags, and isn't a space after a character that isn't.
        for at in from..self.end {
            if self.splits_before(text, analysis, at) {
                self.byte = at;
                return start..at;
            }
        }
        self.byte = self.end;
        start..self.end
    }
}

/// The first byte of U+FFFC OBJECT REPLACEMENT CHARACTER in UTF-8.
const OBJECT_FIRST_BYTE: u8 = 0xEF;

fn merge_variations(
    synthesis: &Synthesis,
    user: &[gfx::FontVariation],
    has_coords: bool,
) -> Box<[gfx::FontVariation]> {
    if !has_coords {
        return Box::new([]);
    }
    let mut out: Vec<gfx::FontVariation> = Vec::new();
    let mut set = |tag: [u8; 4], value: f32| match out.iter_mut().find(|v| v.tag == tag) {
        Some(v) => v.value = value,
        None => out.push(gfx::FontVariation { tag, value }),
    };
    for (tag, value) in synthesis.variation_settings() {
        set(tag.to_bytes(), value);
    }
    for v in user {
        set(v.tag, v.value);
    }
    out.into_boxed_slice()
}

#[cfg(test)]
mod scratch_tests {
    use super::*;
    use crate::fonts::FontContext;

    #[test]
    fn shape_context_releases_oversized_scratch_buffers() {
        let mut fonts = FontContext::new_test_fonts();
        let mut ctx = ShapeContext::new();
        let fams = fonts.resolve_families_direct(&[gfx::FontFamily::Named("Ahem".into())]);
        let style = ShapeStyle::new(&fams, 14.0);

        // Normal run retains reusable HarfBuzz buffer contents until next clear.
        let _ = ctx.shape(
            &mut fonts,
            &ShapeInput::single("hello world", &style, AnalysisOptions::default()),
        );
        assert!(
            ctx.stats().words_shaped > 0,
            "Lato must exercise the word-shaping path"
        );
        assert!(
            !ctx.buffer.is_empty(),
            "short runs keep the reusable HarfBuzz buffer allocated"
        );
        assert!(ctx.word_scratch.glyphs.capacity() <= MAX_SCRATCH_CAP);

        // Single huge word exceeding MAX_SCRATCH_CAP resets both HarfBuzz buffer
        // and word_scratch back to empty allocations once shaping finishes.
        let huge = "a".repeat(MAX_SCRATCH_CAP + 128);
        let shaped = ctx.shape(
            &mut fonts,
            &ShapeInput::single(&huge, &style, AnalysisOptions::default()),
        );
        assert_eq!(shaped.glyphs.len(), huge.len());
        assert!(
            ctx.buffer.is_empty(),
            "oversized HarfBuzz buffer must be replaced after shaping"
        );
        assert!(
            ctx.word_scratch.glyphs.capacity() <= MAX_SCRATCH_CAP,
            "oversized word_scratch.glyphs must be released"
        );
        assert!(
            ctx.word_scratch.offsets.capacity() <= MAX_SCRATCH_CAP,
            "oversized word_scratch.offsets must be released"
        );
    }
}
