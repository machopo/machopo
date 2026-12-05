//! OpenType text shaping (`harfrust`), word-level shaping cache, and
//! layout-level shaping cache (`//third_party/blink/renderer/platform/fonts/shaping/`).

pub mod cache;
mod read;
pub mod space;
pub mod words;

pub use self::read::{Cluster, ClusterPosition, Clusters, PlainCluster, PlainEnd, RunStart};

use std::ops::Range;
use std::str::FromStr;
use std::sync::Arc;

use fontique::{Attributes, FamilyId, FontStyle, FontWeight, FontWidth, Script, Synthesis};
use read_fonts::{FontRef, TableProvider};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::analysis::{AnalysisOptions, Analyzer, CharInfo, TextAnalysis};
use crate::fonts::{FontContext, FontSelector, ScaledMetrics, SelectedFont, scaled_metrics};

use self::cache::{CacheKey, RunStyle, ShapeCache};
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
    /// Optional BCP-47 language tag (e.g. `"en"`, `"ja"`, `"ar"`).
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

    fn attributes(&self) -> Attributes {
        Attributes {
            width: self.font_width,
            style: self.font_style,
            weight: self.font_weight,
        }
    }
}

/// Input to [`ShapeContext::shape`].
#[derive(Debug, Clone, Copy)]
pub struct ShapeInput<'a> {
    pub text: &'a str,
    /// Style palette indexed by `char_style_indices`. Must be non-empty when
    /// `text` is non-empty.
    pub styles: &'a [ShapeStyle<'a>],
    /// Per-character style index (one per `char` in `text`), or empty if every
    /// character uses `styles[0]`.
    pub char_style_indices: &'a [u32],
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
    pub fn single(text: &'a str, style: &'a ShapeStyle<'a>, analysis: AnalysisOptions) -> Self {
        Self {
            text,
            styles: std::slice::from_ref(style),
            char_style_indices: &[],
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
    fn of_buffer(buffer: &harfrust::Buffer) -> impl DoubleEndedIterator<Item = Self> + '_ {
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

/// One scaled glyph produced by shaping.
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
/// or more glyphs), as shaping keeps it; read as a [`Cluster`]. Public for
/// the tests of shaping, which look at what a text keeps.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedCluster {
    /// Byte range in the source text.
    pub text_range: Range<u32>,
    /// Character range in [`ShapedText::analysis`].
    pub char_range: Range<u32>,
    /// Glyph range in [`ShapedText::glyphs`].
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

    #[inline]
    pub fn glyph_indices(&self) -> Range<usize> {
        self.glyph_range.start as usize..self.glyph_range.end as usize
    }
}

/// One uniform shaped run sharing a single font face, size, direction, script,
/// and variation coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedRun {
    /// Byte range in the source text.
    pub text_range: Range<usize>,
    /// Character range in [`ShapedText::analysis`].
    pub(crate) char_range: Range<usize>,
    /// Cluster range in [`ShapedText::clusters`]; [`ShapedRun::clusters`]
    /// outside shaping.
    pub(crate) cluster_range: Range<usize>,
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
    pub(crate) clusters: Vec<ShapedCluster>,
    pub(crate) glyphs: Vec<ShapedGlyph>,
    pub fonts: Vec<SelectedFont>,
    /// Normalized F2Dot14 variation coordinates stored as raw `i16`.
    pub normalized_coords: Vec<i16>,
    pub(crate) analysis: TextAnalysis,
    pub has_safe_to_concat_flags: bool,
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
    clusters: usize,
    glyphs: usize,
    fonts: usize,
    normalized_coords: usize,
}

impl ShapedText {
    fn mark(&self) -> ShapedTextMark {
        ShapedTextMark {
            runs: self.runs.len(),
            clusters: self.clusters.len(),
            glyphs: self.glyphs.len(),
            fonts: self.fonts.len(),
            normalized_coords: self.normalized_coords.len(),
        }
    }

    fn truncate(&mut self, mark: ShapedTextMark) {
        self.runs.truncate(mark.runs);
        self.clusters.truncate(mark.clusters);
        self.glyphs.truncate(mark.glyphs);
        self.fonts.truncate(mark.fonts);
        self.normalized_coords.truncate(mark.normalized_coords);
    }

    /// Checks what a position in the text stands on: the clusters are
    /// pieces of its bytes in order, none over another, and each run's are
    /// in the run's own bytes, the runs in order too. Bytes no font was
    /// found for are in no cluster.
    #[cfg(debug_assertions)]
    fn debug_check_positions(&self, text_len: usize) {
        let mut at = 0;
        for (index, cluster) in self.clusters.iter().enumerate() {
            let range = cluster.byte_range();
            assert!(
                range.start >= at && range.end > range.start,
                "cluster {index} is bytes {range:?}, after one ending at {at}"
            );
            at = range.end;
        }
        assert!(at <= text_len, "the clusters end in the text");
        let mut at = 0;
        let mut clusters = 0;
        for (index, run) in self.runs.iter().enumerate() {
            assert!(
                run.text_range.start >= at && run.cluster_range.start == clusters,
                "run {index} is bytes {:?} and clusters {:?}, after one ending at {at} and \
                 {clusters}",
                run.text_range,
                run.cluster_range
            );
            for cluster in &self.clusters[run.cluster_range.clone()] {
                let range = cluster.byte_range();
                assert!(
                    range.start >= run.text_range.start && range.end <= run.text_range.end,
                    "run {index} of bytes {:?} has a cluster of bytes {range:?}",
                    run.text_range
                );
            }
            at = run.text_range.end;
            clusters = run.cluster_range.end;
        }
        assert_eq!(clusters, self.clusters.len(), "every cluster is in a run");
    }

    /// Overrides a cluster's advance (used for tab-stop expansion in CSS line
    /// breaking), adjusting the cluster's first glyph advance to match.
    pub fn set_cluster_advance(&mut self, at: ClusterPosition, advance: f32) {
        let index = self.index_of(at);
        let Some(cluster) = self.clusters.get_mut(index) else {
            return;
        };
        let diff = advance - cluster.advance;
        cluster.advance = advance;
        let glyphs = cluster.glyph_indices();
        if !glyphs.is_empty()
            && let Some(first) = self.glyphs.get_mut(glyphs.start)
        {
            first.advance += diff;
        }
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
        text: &str,
        byte_range: Range<usize>,
        char_range: Range<usize>,
        bidi_level: u8,
        script: Script,
        style: &ShapeStyle<'_>,
        scale: f32,
        is_inline_object: bool,
        font: &SelectedFont,
        glyphs: impl DoubleEndedIterator<Item = HarfGlyph>,
        coords: &[i16],
    ) {
        let scale_factor = units_scale(font, style.font_size * scale);
        let cluster_start = self.clusters.len();
        if is_inline_object {
            let text_start = u32::try_from(byte_range.start).unwrap_or(u32::MAX);
            let text_end = u32::try_from(byte_range.end).unwrap_or(u32::MAX);
            let c_start = u32::try_from(char_range.start).unwrap_or(u32::MAX);
            let c_end = u32::try_from(char_range.end).unwrap_or(u32::MAX);
            let g_pos = u32::try_from(self.glyphs.len()).unwrap_or(u32::MAX);
            self.clusters.push(ShapedCluster {
                text_range: text_start..text_end,
                char_range: c_start..c_end,
                glyph_range: g_pos..g_pos,
                advance: 0.0,
                flags: CLUSTER_INLINE_OBJECT | CLUSTER_SAFE_TO_BREAK,
                safe_to_concat_before: self.has_safe_to_concat_flags,
                ends_grapheme: true,
            });
        } else if bidi_level & 1 == 1 {
            // HarfBuzz outputs RTL glyphs in visual order; reverse to logical
            // order so cluster IDs are monotonically non-decreasing.
            process_shaped_clusters(
                text,
                &self.analysis.chars,
                &byte_range,
                &char_range,
                scale_factor,
                glyphs.rev(),
                self.has_safe_to_concat_flags,
                &mut self.clusters,
                &mut self.glyphs,
            );
        } else {
            process_shaped_clusters(
                text,
                &self.analysis.chars,
                &byte_range,
                &char_range,
                scale_factor,
                glyphs,
                self.has_safe_to_concat_flags,
                &mut self.clusters,
                &mut self.glyphs,
            );
        }

        self.close_run(
            byte_range,
            char_range,
            bidi_level,
            script,
            style,
            scale,
            is_inline_object,
            font,
            coords,
            cluster_start,
        );
    }

    /// Records the run whose clusters are the ones from `cluster_start` on.
    #[expect(clippy::too_many_arguments, reason = "all run metadata from shaper")]
    fn close_run(
        &mut self,
        byte_range: Range<usize>,
        char_range: Range<usize>,
        bidi_level: u8,
        script: Script,
        style: &ShapeStyle<'_>,
        scale: f32,
        is_inline_object: bool,
        font: &SelectedFont,
        coords: &[i16],
        cluster_start: usize,
    ) {
        let font_index = self.intern_font(font);
        let font_size = style.font_size * scale;
        let coords_start = self.normalized_coords.len();
        self.normalized_coords.extend_from_slice(coords);
        let normalized_coords_range = coords_start..self.normalized_coords.len();
        let variations = merge_variations(&font.synthesis, style.variations, !coords.is_empty());
        let cluster_range = cluster_start..self.clusters.len();
        self.runs.push(ShapedRun {
            text_range: byte_range,
            char_range,
            cluster_range,
            font_index,
            font_size,
            point_size: style.font_size,
            requested_weight: style.font_weight.value(),
            bidi_level,
            script,
            normalized_coords_range,
            variations,
            letter_spacing: style.letter_spacing * scale,
            word_spacing: style.word_spacing * scale,
            is_inline_object,
        });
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
    /// Additional advance added to `cluster` by this spacing configuration.
    #[inline]
    pub(crate) fn delta_of(self, cluster: &ShapedCluster) -> f32 {
        if cluster.is_mandatory_break()
            || cluster.is_inline_object()
            || cluster.is_default_ignorable()
        {
            return 0.0;
        }
        let mut delta = if cluster.ends_grapheme() {
            self.letter_spacing
        } else {
            0.0
        };
        if cluster.is_word_separator() {
            delta += self.word_spacing + self.extra_word_spacing;
        }
        delta
    }

    /// Total effective advance of `cluster` including spacing.
    #[inline]
    pub(crate) fn advance_of(self, cluster: &ShapedCluster) -> f32 {
        cluster.advance + self.delta_of(cluster)
    }
}

/// One cluster yielded by [`GlyphSpan::clusters`] in visual left-to-right order.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanCluster {
    pub text_range: Range<usize>,
    pub advance: f32,
    pub is_rtl: bool,
}

/// A zero-copy slice of a [`ShapedRun`] within an [`Arc<ShapedText>`] (Blink's
/// `ShapeResultView`).
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphSpan {
    pub run_index: usize,
    pub cluster_range: Range<ClusterPosition>,
    pub is_rtl: bool,
    pub spacing: RunSpacing,
}

impl GlyphSpan {
    /// The underlying [`ShapedRun`].
    #[inline]
    pub fn run<'a>(&self, shaped: &'a ShapedText) -> &'a ShapedRun {
        &shaped.runs[self.run_index]
    }

    /// The font selected for this span's run.
    #[inline]
    pub fn font<'a>(&self, shaped: &'a ShapedText) -> &'a SelectedFont {
        &shaped.fonts[self.run(shaped).font_index]
    }

    /// Total visual advance of this span including spacing.
    pub fn advance(&self, shaped: &ShapedText) -> f32 {
        let mut sum = 0.0_f32;
        for cluster in &shaped.clusters[shaped.indices(&self.cluster_range)] {
            sum += self.spacing.advance_of(cluster);
        }
        sum
    }

    /// Byte range in the source text covered by this span, or `None` if empty.
    pub fn text_range(&self, shaped: &ShapedText) -> Option<Range<usize>> {
        let clusters = &shaped.clusters[shaped.indices(&self.cluster_range)];
        let first = clusters.first()?;
        let last = clusters.last()?;
        Some(first.byte_range().start..last.byte_range().end)
    }

    /// Clusters in visual left-to-right order with effective spaced advances.
    pub fn clusters(&self, shaped: &ShapedText) -> Vec<SpanCluster> {
        let mut out = Vec::with_capacity(shaped.cluster_count(&self.cluster_range));
        self.for_each_cluster(shaped, |c| out.push(c));
        out
    }

    /// Visits every cluster in visual left-to-right order without allocating.
    pub fn for_each_cluster(&self, shaped: &ShapedText, mut f: impl FnMut(SpanCluster)) {
        let clusters = &shaped.clusters[shaped.indices(&self.cluster_range)];
        if self.is_rtl {
            for c in clusters.iter().rev() {
                f(SpanCluster {
                    text_range: c.byte_range(),
                    advance: self.spacing.advance_of(c),
                    is_rtl: true,
                });
            }
        } else {
            for c in clusters {
                f(SpanCluster {
                    text_range: c.byte_range(),
                    advance: self.spacing.advance_of(c),
                    is_rtl: false,
                });
            }
        }
    }

    /// Returns the first cluster in visual left-to-right order without
    /// walking the rest of the span.
    pub fn first_cluster(&self, shaped: &ShapedText) -> Option<SpanCluster> {
        let clusters = &shaped.clusters[shaped.indices(&self.cluster_range)];
        let c = if self.is_rtl {
            clusters.last()?
        } else {
            clusters.first()?
        };
        Some(SpanCluster {
            text_range: c.byte_range(),
            advance: self.spacing.advance_of(c),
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
    pub fn for_each_glyph(&self, shaped: &ShapedText, mut f: impl FnMut(ShapedGlyph)) {
        let clusters = &shaped.clusters[shaped.indices(&self.cluster_range)];
        if self.is_rtl {
            // Reversing both clusters and per-cluster glyphs restores exact
            // HarfBuzz visual order.
            for c in clusters.iter().rev() {
                let delta = self.spacing.delta_of(c);
                let slice = &shaped.glyphs[c.glyph_indices()];
                let count = slice.len();
                for (i, &g) in slice.iter().rev().enumerate() {
                    let mut g = g;
                    if i.saturating_add(1) == count {
                        g.advance += delta;
                    }
                    f(g);
                }
            }
        } else {
            for c in clusters {
                let delta = self.spacing.delta_of(c);
                let slice = &shaped.glyphs[c.glyph_indices()];
                let count = slice.len();
                for (i, &g) in slice.iter().enumerate() {
                    let mut g = g;
                    if i.saturating_add(1) == count {
                        g.advance += delta;
                    }
                    f(g);
                }
            }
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

#[derive(Default)]
struct WordScratch {
    word_glyphs: Vec<ShapedGlyph>,
    word_clusters: Vec<ShapedCluster>,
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
        let key = CacheKey::new(input, char_line_breaks, self.cache.hasher());

        if let Some(cached) = self.cache.get(&key) {
            let result = Arc::clone(cached);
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
                let font_styles = self.cache.font_styles(input.styles, &mut self.words);
                let was_words = self.words.enabled;
                self.words.enabled = false;
                let fresh = self.shape_uncached(fonts, input, analysis, &font_styles, false);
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
        let font_styles = self.cache.font_styles(input.styles, &mut self.words);

        #[cfg(debug_assertions)]
        let words_before = (self.words.reused, self.words.shaped, self.words.joined);

        #[cfg(debug_assertions)]
        let analyzed = analysis.clone();
        let shaped = Arc::new(self.shape_uncached(fonts, input, analysis, &font_styles, true));

        #[cfg(debug_assertions)]
        if (self.words.reused, self.words.shaped, self.words.joined) != words_before {
            let was_words = self.words.enabled;
            self.words.enabled = false;
            let whole = self.shape_uncached(fonts, input, analyzed, &font_styles, false);
            self.words.enabled = was_words;
            debug_assert!(
                cache::same_shaping(&whole, &shaped),
                "word-cached shaping diverged from whole-text shaping for {:?}",
                input.text
            );
        }

        self.cache.insert(key, Arc::clone(&shaped));
        shaped
    }

    fn shape_uncached(
        &mut self,
        fonts: &mut FontContext,
        input: &ShapeInput<'_>,
        analysis: TextAnalysis,
        font_styles: &[u32],
        record_selector_stats: bool,
    ) -> ShapedText {
        let segments = itemize(
            input.text,
            &analysis.chars,
            input.styles,
            input.char_style_indices,
            input.out_of_flow_boxes,
        );

        // Most characters are a cluster of one glyph: room for that many up
        // front, in place of growing to it a doubling at a time.
        let chars = analysis.chars.len();
        let mut shaped = ShapedText {
            clusters: Vec::with_capacity(chars),
            glyphs: Vec::with_capacity(chars),
            analysis,
            has_safe_to_concat_flags: input.produce_unsafe_to_concat,
            ..ShapedText::default()
        };

        let mut selector = fonts.selector();
        for seg in &segments {
            let style = &input.styles[seg.style_index];
            let font_style_id = font_styles[seg.style_index];
            selector.set_script(seg.script);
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

        #[cfg(debug_assertions)]
        shaped.debug_check_positions(input.text.len());
        shaped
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
        if seg.char_range.is_empty() {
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
        let has_emoji = shaped.analysis.chars[seg.char_range.clone()]
            .iter()
            .any(|c| c.is_emoji());
        let can_split = !shaped.has_safe_to_concat_flags
            && !has_emoji
            && !seg_text.contains('\t')
            && words.may_split(!is_rtl, seg.script, &effective_features);

        if can_split {
            let mark = shaped.mark();
            if shape_words(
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
            ) {
                return;
            }
            shaped.truncate(mark);
        }

        // Whole-segment fallback shaping (RTL, Arabic/Syriac, rare features,
        // tabs, unsafe-to-concat, or fonts with SpaceReach::Across).
        shape_segment_whole(&mut harf, text, seg, style, scale, selector, shaped);
    }
}

struct Segment {
    byte_range: Range<usize>,
    char_range: Range<usize>,
    style_index: usize,
    bidi_level: u8,
    script: Script,
}

/// Splits `text` at grapheme boundaries whenever `(RunStyle, bidi_level,
/// script)` changes or an `out_of_flow_boxes` byte offset falls before a
/// grapheme.
fn itemize(
    text: &str,
    chars: &[CharInfo],
    styles: &[ShapeStyle<'_>],
    char_style_indices: &[u32],
    out_of_flow_boxes: &[usize],
) -> Vec<Segment> {
    if chars.is_empty() {
        return Vec::new();
    }
    let run_styles: Vec<RunStyle> = styles.iter().map(RunStyle::of).collect();
    let style_for = |char_idx: usize| -> usize {
        if char_style_indices.is_empty() {
            0
        } else {
            char_style_indices
                .get(char_idx)
                .and_then(|&s| usize::try_from(s).ok())
                .filter(|&s| s < styles.len())
                .unwrap_or(0)
        }
    };

    let mut box_iter = out_of_flow_boxes.iter().copied().peekable();
    let mut segments: Vec<Segment> = Vec::new();
    let mut char_pos: usize = 0;

    for grapheme in chars.chunk_by(|_, info| !info.is_grapheme_start()) {
        let g_start = char_pos;
        let g_end = char_pos.saturating_add(grapheme.len());
        char_pos = g_end;

        let byte_start = chars[g_start].byte_offset as usize;
        let byte_end = chars
            .get(g_end)
            .map_or(text.len(), |c| c.byte_offset as usize);

        let mut split_by_box = false;
        while let Some(&b) = box_iter.peek()
            && b <= byte_start
        {
            let _ = box_iter.next();
            if b > 0 && b == byte_start {
                split_by_box = true;
            }
        }

        let first = chars[g_start];
        let style_idx = style_for(g_start);

        let can_extend = !split_by_box
            && segments.last().is_some_and(|last| {
                last.bidi_level == first.bidi_level
                    && last.script == first.script
                    && (last.style_index == style_idx
                        || run_styles[last.style_index] == run_styles[style_idx])
            });

        if can_extend && let Some(last) = segments.last_mut() {
            last.byte_range.end = byte_end;
            last.char_range.end = g_end;
        } else {
            segments.push(Segment {
                byte_range: byte_start..byte_end,
                char_range: g_start..g_end,
                style_index: style_idx,
                bidi_level: first.bidi_level,
                script: first.script,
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
            .iter()
            .map(|(tag, val)| (tag.to_be_bytes(), val.to_bits()))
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
                .iter()
                .map(|(tag, val)| (harfrust::Tag::new(&tag.to_be_bytes()), *val));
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
        for (i, ch) in run_text.chars().enumerate() {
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

        f(buffer, &coords)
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
    let mut run: Option<(SelectedFont, Range<usize>, Range<usize>, bool)> = None;
    let mut char_pos = seg.char_range.start;

    while char_pos < seg.char_range.end {
        let g_char_start = char_pos;
        let mut g_char_end = char_pos.saturating_add(1);
        while g_char_end < seg.char_range.end
            && !shaped.analysis.chars[g_char_end].is_grapheme_start()
        {
            g_char_end = g_char_end.saturating_add(1);
        }
        char_pos = g_char_end;

        let g_byte_start = shaped.analysis.chars[g_char_start].byte_offset as usize;
        let g_byte_end = shaped
            .analysis
            .chars
            .get(g_char_end)
            .map_or(text.len(), |c| c.byte_offset as usize);
        let g_text = &text[g_byte_start..g_byte_end];
        let is_inline_object = shaped.analysis.chars[g_char_start].is_inline_object();

        // An inline object is shaped as its own run taking the preceding run's
        // font when available.
        if is_inline_object && let Some((run_font, byte_r, char_r, was_obj)) = run.take() {
            harf.shape(&run_font, text, byte_r.clone(), true, |buf, coords| {
                shaped.push_run(
                    text,
                    byte_r,
                    char_r,
                    seg.bidi_level,
                    seg.script,
                    style,
                    scale,
                    was_obj,
                    &run_font,
                    HarfGlyph::of_buffer(buf),
                    coords,
                );
            });
            run = Some((
                run_font,
                g_byte_start..g_byte_end,
                g_char_start..g_char_end,
                true,
            ));
            continue;
        }

        selector.configure(
            style.families,
            style.attributes(),
            shaped.analysis.chars[g_char_start].is_emoji(),
        );
        let Some(font) = selector.select(g_text) else {
            continue;
        };

        if let Some((run_font, byte_r, char_r, was_obj)) = &mut run
            && run_font.same_face(&font)
            && !*was_obj
            && !is_inline_object
        {
            byte_r.end = g_byte_end;
            char_r.end = g_char_end;
        } else {
            if let Some((run_font, byte_r, char_r, was_obj)) = run.take() {
                harf.shape(&run_font, text, byte_r.clone(), true, |buf, coords| {
                    shaped.push_run(
                        text,
                        byte_r,
                        char_r,
                        seg.bidi_level,
                        seg.script,
                        style,
                        scale,
                        was_obj,
                        &run_font,
                        HarfGlyph::of_buffer(buf),
                        coords,
                    );
                });
            }
            run = Some((
                font,
                g_byte_start..g_byte_end,
                g_char_start..g_char_end,
                is_inline_object,
            ));
        }
    }

    if let Some((run_font, byte_r, char_r, was_obj)) = run {
        harf.shape(&run_font, text, byte_r.clone(), true, |buf, coords| {
            shaped.push_run(
                text,
                byte_r,
                char_r,
                seg.bidi_level,
                seg.script,
                style,
                scale,
                was_obj,
                &run_font,
                HarfGlyph::of_buffer(buf),
                coords,
            );
        });
    }
}

/// Where a word starts in the run being put together: in the text, and in
/// the shaped text's glyphs and clusters, which are cut back to there when
/// the word is shaped again with the one after it.
#[derive(Clone, Copy, Default)]
struct RunWord {
    glyph: usize,
    cluster: usize,
    byte: usize,
    char_idx: usize,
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
    char_range: Range<usize>,
    coords: Vec<i16>,
    glyph_start: usize,
    cluster_start: usize,
}

/// A word's shaping in one font, as it goes into a [`ShapedText`] but for
/// where it is: its clusters' ranges are from its own first byte, character
/// and glyph. Nothing in it is by what is around the word: a word, and each
/// font's part of one, starts and ends at a grapheme cluster boundary, so
/// what its clusters are flagged with is by its own characters alone.
#[derive(Clone, Copy)]
struct WordShape<'a> {
    glyphs: &'a [ShapedGlyph],
    clusters: &'a [ShapedCluster],
}

/// The runs of a segment shaped word by word, put straight into the shaped
/// text: a word's glyphs and clusters are copied in at where the word is,
/// with nothing converted again when the run ends.
struct WordRuns<'a, 't> {
    text: &'t str,
    seg: &'t Segment,
    style: &'t ShapeStyle<'t>,
    scale: f32,
    shaped: &'a mut ShapedText,
    run: Option<PendingWordRun>,
    word: RunWord,
    previous: Option<RunWord>,
    joined: usize,
}

impl WordRuns<'_, '_> {
    #[expect(clippy::too_many_arguments, reason = "word run append state")]
    fn push(
        &mut self,
        harf: &mut Harf<'_>,
        font: &SelectedFont,
        byte_range: Range<usize>,
        char_range: Range<usize>,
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
                    word.glyphs.first(),
                    char_range.start,
                    space,
                    space_marks,
                )
            } else {
                (Join::Nothing, false)
            };

        if let Some(pending) = &mut self.run
            && pending.font.same_face(font)
        {
            if join == Join::Nothing {
                if starts_word {
                    self.previous = Some(self.word);
                    self.word = RunWord {
                        glyph: self.shaped.glyphs.len(),
                        cluster: self.shaped.clusters.len(),
                        byte: byte_range.start,
                        char_idx: char_range.start,
                        space,
                        joins_next,
                    };
                }
                append_word(self.shaped, word, byte_range.start, char_range.clone());
            } else {
                let start = if join == Join::LastTwo {
                    let start = self.previous.take().unwrap_or(RunWord {
                        glyph: pending.glyph_start,
                        cluster: pending.cluster_start,
                        byte: pending.byte_range.start,
                        char_idx: pending.char_range.start,
                        ..RunWord::default()
                    });
                    self.word = start;
                    start
                } else {
                    self.word
                };
                // The words from `start` on, shaped as one: in place of what
                // they were each.
                let ShapedText {
                    analysis,
                    clusters,
                    glyphs,
                    ..
                } = &mut *self.shaped;
                glyphs.truncate(start.glyph);
                clusters.truncate(start.cluster);
                let scale_factor = units_scale(font, self.style.font_size * self.scale);
                let bytes = start.byte..byte_range.end;
                let chars = start.char_idx..char_range.end;
                harf.shape(font, self.text, bytes.clone(), false, |buf, _| {
                    process_shaped_clusters(
                        self.text,
                        &analysis.chars,
                        &bytes,
                        &chars,
                        scale_factor,
                        HarfGlyph::of_buffer(buf),
                        false,
                        clusters,
                        glyphs,
                    );
                });
                self.word.space = space;
                self.word.joins_next = joins_next;
                self.joined = self.joined.saturating_add(1);
            }
            pending.byte_range.end = byte_range.end;
            pending.char_range.end = char_range.end;
        } else {
            self.flush();
            let (glyph_start, cluster_start) =
                (self.shaped.glyphs.len(), self.shaped.clusters.len());
            append_word(self.shaped, word, byte_range.start, char_range.clone());
            self.previous = None;
            self.word = RunWord {
                glyph: glyph_start,
                cluster: cluster_start,
                byte: byte_range.start,
                char_idx: char_range.start,
                space,
                joins_next: space_marks
                    && matches!(reach, SpaceReach::Beside(beside) if beside.space_ligatures),
            };
            self.run = Some(PendingWordRun {
                font: font.clone(),
                byte_range,
                char_range,
                coords: coords.to_vec(),
                glyph_start,
                cluster_start,
            });
        }
    }

    fn joins(
        &self,
        reach: &SpaceReach,
        next: Option<&ShapedGlyph>,
        char_idx: usize,
        space: bool,
        space_marks: bool,
    ) -> (Join, bool) {
        let ignorable =
            if self.word.space && self.shaped.analysis.chars[char_idx].is_default_ignorable() {
                Join::Last
            } else {
                Join::Nothing
            };
        let beside = match reach {
            SpaceReach::Apart => return (ignorable, false),
            SpaceReach::Beside(beside) => beside,
            SpaceReach::Across => return (Join::LastTwo, true),
        };
        // The last glyph is the run's own: a run asked this has a word in.
        let (Some(last), Some(next)) = (self.shaped.glyphs.last(), next) else {
            return (Join::LastTwo, true);
        };
        let mut join = if self.word.joins_next {
            Join::Last
        } else {
            ignorable
        };
        let mut joins_next = false;
        if space {
            let marks = char_idx
                .checked_sub(1)
                .is_none_or(|end| !self.shaped.analysis.chars[end].is_grapheme_start());
            if beside.moved.before(last.id) {
                join = join.max(Join::Last);
            }
            if beside.substituted.before(last.id)
                || (beside.skips_marks && marks)
                || (beside.space_ligatures && space_marks)
            {
                join = join.max(Join::Last);
                joins_next = true;
            }
        }
        if self.word.space {
            if beside.moved.after(next.id) {
                join = join.max(Join::Last);
            }
            if beside.substituted.after(next.id) {
                join = Join::LastTwo;
            }
        }
        (join, joins_next)
    }

    fn flush(&mut self) {
        if let Some(pending) = self.run.take() {
            self.shaped.close_run(
                pending.byte_range,
                pending.char_range,
                self.seg.bidi_level,
                self.seg.script,
                self.style,
                self.scale,
                false,
                &pending.font,
                &pending.coords,
                pending.cluster_start,
            );
        }
    }
}

/// Copies a word's shaping in at `byte_start` and `chars` of the text.
fn append_word(
    shaped: &mut ShapedText,
    word: WordShape<'_>,
    byte_start: usize,
    chars: Range<usize>,
) {
    // What makes a kept word's clusters the same wherever it is met.
    debug_assert!(
        [chars.start, chars.end].iter().all(|&at| shaped
            .analysis
            .chars
            .get(at)
            .is_none_or(|c| c.is_grapheme_start())),
        "a word that starts or ends inside a grapheme cluster"
    );
    let byte = u32::try_from(byte_start).unwrap_or(u32::MAX);
    let ch = u32::try_from(chars.start).unwrap_or(u32::MAX);
    let glyph = u32::try_from(shaped.glyphs.len()).unwrap_or(u32::MAX);
    let at =
        |range: &Range<u32>, by: u32| range.start.saturating_add(by)..range.end.saturating_add(by);
    shaped.glyphs.extend_from_slice(word.glyphs);
    shaped
        .clusters
        .extend(word.clusters.iter().map(|c| ShapedCluster {
            text_range: at(&c.text_range, byte),
            char_range: at(&c.char_range, ch),
            glyph_range: at(&c.glyph_range, glyph),
            advance: c.advance,
            flags: c.flags,
            safe_to_concat_before: c.safe_to_concat_before,
            ends_grapheme: c.ends_grapheme,
        }));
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

    let mut word_ranges = WordRanges::new(
        text,
        &shaped.analysis.chars,
        &seg.byte_range,
        &seg.char_range,
    );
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
        joined: 0,
    };
    let (mut reused, mut shaped_count): (usize, usize) = (0, 0);
    let mut object_font: Option<SelectedFont> = None;

    while let Some((word_bytes, word_chars)) = word_ranges.next(text, &runs.shaped.analysis.chars) {
        let word_text = &text[word_bytes.clone()];
        if runs.shaped.analysis.chars[word_chars.start].is_inline_object() {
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
                    text,
                    word_bytes,
                    word_chars,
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
        let space_marks = space && word_chars.len() > 1;
        let keep = word_chars.len() <= MAX_WORD_CHARS;

        if word_text == " "
            && let Some(word) = &space_word
        {
            runs.push(
                harf,
                &word.font,
                word_bytes,
                word_chars,
                WordShape {
                    glyphs: &word.glyphs,
                    clusters: &word.clusters,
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
                    clusters: word.clusters[wr.clusters.clone()].iter().cloned().collect(),
                    coords: wr.coords.clone(),
                    reach: wr.reach,
                });
            }
            let mut byte = word_bytes.start;
            let mut ch = word_chars.start;
            for (index, wr) in word.runs.iter().enumerate() {
                let b_end = byte.saturating_add(wr.bytes);
                let c_end = ch.saturating_add(wr.chars);
                runs.push(
                    harf,
                    &wr.font,
                    byte..b_end,
                    ch..c_end,
                    WordShape {
                        glyphs: &word.glyphs[wr.glyphs.clone()],
                        clusters: &word.clusters[wr.clusters.clone()],
                    },
                    &wr.coords,
                    words.reach(wr.reach),
                    index == 0,
                    space,
                    space_marks,
                );
                byte = b_end;
                ch = c_end;
            }
            reused = reused.saturating_add(1);
            continue;
        }

        // Collect grapheme boundaries inside this word before mutably borrowing
        // `runs` in `shape_font_run`.
        let mut graphemes: SmallVec<[(Range<usize>, Range<usize>); 8]> = SmallVec::new();
        let mut g_char_pos = word_chars.start;
        for g in runs.shaped.analysis.chars[word_chars.clone()]
            .chunk_by(|_, info| !info.is_grapheme_start())
        {
            let cs = g_char_pos;
            let ce = g_char_pos.saturating_add(g.len());
            g_char_pos = ce;
            let bs = runs.shaped.analysis.chars[cs].byte_offset as usize;
            let be = runs
                .shaped
                .analysis
                .chars
                .get(ce)
                .map_or(text.len(), |c| c.byte_offset as usize);
            graphemes.push((bs..be, cs..ce));
        }

        scratch.word_glyphs.clear();
        scratch.word_clusters.clear();
        let mut word_runs = Vec::new();
        let mut starts_word = true;
        let mut shape_font_run =
            |font: SelectedFont, b_range: Range<usize>, c_range: Range<usize>| -> bool {
                let reach_id = words.reach_id(&font);
                let reach = words.reach(reach_id);
                if *reach == SpaceReach::Across {
                    return false;
                }
                // Shaped into what a shaped text holds, with ranges from the
                // word's own start: what the word is kept as, and what goes
                // into this text.
                let g_start = scratch.word_glyphs.len();
                let c_start = scratch.word_clusters.len();
                let scale_factor = units_scale(&font, style.font_size * scale);
                let chars = &runs.shaped.analysis.chars;
                let coords = harf.shape(&font, text, b_range.clone(), false, |buf, coords| {
                    process_shaped_clusters(
                        text,
                        chars,
                        &b_range,
                        &c_range,
                        scale_factor,
                        HarfGlyph::of_buffer(buf),
                        false,
                        &mut scratch.word_clusters,
                        &mut scratch.word_glyphs,
                    );
                    Box::<[i16]>::from(coords)
                });
                let byte = u32::try_from(b_range.start).unwrap_or(u32::MAX);
                let ch = u32::try_from(c_range.start).unwrap_or(u32::MAX);
                let glyph = u32::try_from(g_start).unwrap_or(u32::MAX);
                let from = |range: &Range<u32>, by: u32| {
                    range.start.saturating_sub(by)..range.end.saturating_sub(by)
                };
                for cluster in &mut scratch.word_clusters[c_start..] {
                    cluster.text_range = from(&cluster.text_range, byte);
                    cluster.char_range = from(&cluster.char_range, ch);
                    cluster.glyph_range = from(&cluster.glyph_range, glyph);
                }
                runs.push(
                    harf,
                    &font,
                    b_range.clone(),
                    c_range.clone(),
                    WordShape {
                        glyphs: &scratch.word_glyphs[g_start..],
                        clusters: &scratch.word_clusters[c_start..],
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
                    chars: c_range.len(),
                    glyphs: g_start..scratch.word_glyphs.len(),
                    clusters: c_start..scratch.word_clusters.len(),
                    coords,
                    reach: reach_id,
                });
                true
            };

        let mut current: Option<(SelectedFont, Range<usize>, Range<usize>)> = None;

        for (gb, gc) in graphemes {
            let Some(font) = selector.select(&text[gb.clone()]) else {
                return false;
            };
            if let Some((cur_font, cur_b, cur_c)) = &mut current
                && cur_font.same_face(&font)
            {
                cur_b.end = gb.end;
                cur_c.end = gc.end;
            } else {
                if let Some((cur_font, cur_b, cur_c)) = current.take()
                    && !shape_font_run(cur_font, cur_b, cur_c)
                {
                    return false;
                }
                current = Some((font, gb, gc));
            }
        }
        if let Some((cur_font, cur_b, cur_c)) = current
            && !shape_font_run(cur_font, cur_b, cur_c)
        {
            return false;
        }

        if keep {
            words.insert(
                options_id,
                word_text,
                font_style_id,
                word_runs,
                &scratch.word_glyphs,
                &scratch.word_clusters,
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

/// The single space between words, as the word cache has it: a copy, so the
/// cache can take new words while it is held.
struct SpaceWord {
    font: SelectedFont,
    glyphs: SmallVec<[ShapedGlyph; 1]>,
    clusters: SmallVec<[ShapedCluster; 1]>,
    coords: Box<[i16]>,
    reach: u32,
}

/// Splits a segment into `(byte_range, char_range)` words before and after
/// every `' '` and inline object (`'\u{FFFC}'`) at grapheme boundaries, one
/// word at a time: the analysis is given at each step, since the words go
/// into the shaped text that holds it.
struct WordRanges {
    byte_end: usize,
    char_end: usize,
    /// Where the next word starts.
    byte: usize,
    ch: usize,
    /// As of the next word's first character, which no word is split before.
    prev_space: bool,
    is_obj: bool,
    prev_obj: bool,
}

impl WordRanges {
    fn new(
        text: &str,
        chars: &[CharInfo],
        byte_range: &Range<usize>,
        char_range: &Range<usize>,
    ) -> Self {
        let mut ranges = Self {
            byte_end: byte_range.end,
            char_end: char_range.end,
            byte: byte_range.start,
            ch: char_range.start,
            prev_space: false,
            is_obj: false,
            prev_obj: false,
        };
        if ranges.ch < ranges.char_end {
            let _ = ranges.splits_before(text, chars, ranges.ch);
        }
        ranges
    }

    /// Takes character `idx` in, and says whether a word may start at it.
    fn splits_before(&mut self, text: &str, chars: &[CharInfo], idx: usize) -> bool {
        let info = chars[idx];
        // A space is one byte, and no other character has that byte.
        let space = text.as_bytes().get(info.byte_offset as usize) == Some(&b' ');
        let grapheme_start = info.is_grapheme_start();
        if grapheme_start {
            self.prev_obj = self.is_obj;
            self.is_obj = info.is_inline_object();
        }
        let split = grapheme_start && (space || self.prev_space || self.is_obj || self.prev_obj);
        self.prev_space = space;
        split
    }

    fn next(&mut self, text: &str, chars: &[CharInfo]) -> Option<(Range<usize>, Range<usize>)> {
        if self.ch >= self.char_end {
            return None;
        }
        let (start_byte, start_char) = (self.byte, self.ch);
        for idx in start_char.saturating_add(1)..self.char_end {
            if self.splits_before(text, chars, idx) {
                self.byte = chars[idx].byte_offset as usize;
                self.ch = idx;
                return Some((start_byte..self.byte, start_char..idx));
            }
        }
        self.byte = self.byte_end;
        self.ch = self.char_end;
        Some((start_byte..self.byte_end, start_char..self.char_end))
    }
}

#[expect(clippy::too_many_arguments, reason = "cluster conversion inputs")]
fn process_shaped_clusters(
    text: &str,
    chars: &[CharInfo],
    run_bytes: &Range<usize>,
    run_chars: &Range<usize>,
    scale_factor: f32,
    shaped_glyphs: impl Iterator<Item = HarfGlyph>,
    produce_safe_to_concat: bool,
    clusters_out: &mut Vec<ShapedCluster>,
    glyphs_out: &mut Vec<ShapedGlyph>,
) {
    let run_char_len = run_chars.len();
    let mut cur_cluster_id: u32 = 0;
    let mut cur_char_start = run_chars.start;
    let mut cur_glyph_start = glyphs_out.len();
    let mut cur_glyph_count: usize = 0;
    let mut cur_advance: f32 = 0.0;
    let mut cur_safe_to_break = true;
    let mut cur_safe_to_concat = produce_safe_to_concat;

    let push_cluster = |char_start: usize,
                        char_end: usize,
                        glyph_start: usize,
                        glyph_end: usize,
                        advance: f32,
                        safe_to_break: bool,
                        safe_to_concat: bool,
                        clusters_out: &mut Vec<ShapedCluster>| {
        if char_start >= char_end {
            return;
        }
        let b_start = chars[char_start].byte_offset as usize;
        let b_end = if char_end >= run_chars.end {
            run_bytes.end
        } else {
            chars[char_end].byte_offset as usize
        };
        let slice = &text[b_start..b_end];
        let info_slice = &chars[char_start..char_end];

        let mut flags: u8 = 0;
        if info_slice.iter().all(|c| c.is_whitespace()) {
            flags |= CLUSTER_WHITESPACE;
        }
        if slice == " " || slice == "\u{00A0}" {
            flags |= CLUSTER_WORD_SEPARATOR;
        }
        if slice == "\t" {
            flags |= CLUSTER_TAB;
        }
        let is_mandatory = info_slice[0].is_mandatory_break();
        if is_mandatory {
            flags |= CLUSTER_MANDATORY_BREAK;
        }
        let is_soft_hyphen = info_slice.last().is_some_and(|c| c.is_soft_hyphen());
        if is_soft_hyphen {
            flags |= CLUSTER_SOFT_HYPHEN;
        }
        if info_slice[0].is_inline_object() {
            flags |= CLUSTER_INLINE_OBJECT;
        }
        if info_slice.iter().all(|c| c.is_default_ignorable()) {
            flags |= CLUSTER_DEFAULT_IGNORABLE;
        }
        if safe_to_break {
            flags |= CLUSTER_SAFE_TO_BREAK;
        }

        let final_glyph_end = if is_mandatory { glyph_start } else { glyph_end };
        let final_advance = if is_mandatory { 0.0 } else { advance };

        // CSS Text 3 §8.2: `letter-spacing` applies between grapheme clusters
        // (never inside a multi-cluster grapheme like Khmer consonant + vowel),
        // ignoring trailing default-ignorable format controls (ZWJ/ZWNJ) that
        // extend the grapheme without taking letter spacing themselves.
        let mut next_idx = char_end;
        while let Some(next) = chars.get(next_idx) {
            if next.is_grapheme_start() || !next.is_default_ignorable() {
                break;
            }
            next_idx = next_idx.saturating_add(1);
        }
        let ends_grapheme = chars
            .get(next_idx)
            .is_none_or(|next| next.is_grapheme_start());

        clusters_out.push(ShapedCluster {
            text_range: u32::try_from(b_start).unwrap_or(u32::MAX)
                ..u32::try_from(b_end).unwrap_or(u32::MAX),
            char_range: u32::try_from(char_start).unwrap_or(u32::MAX)
                ..u32::try_from(char_end).unwrap_or(u32::MAX),
            glyph_range: u32::try_from(glyph_start).unwrap_or(u32::MAX)
                ..u32::try_from(final_glyph_end).unwrap_or(u32::MAX),
            advance: final_advance,
            flags,
            safe_to_concat_before: safe_to_concat,
            ends_grapheme,
        });
    };

    for g in shaped_glyphs {
        if g.cluster != cur_cluster_id {
            let clamped = (g.cluster as usize).min(run_char_len);
            let char_end = run_chars.start.saturating_add(clamped);
            let glyph_end = glyphs_out.len();
            if char_end > cur_char_start {
                push_cluster(
                    cur_char_start,
                    char_end,
                    cur_glyph_start,
                    glyph_end,
                    cur_advance,
                    cur_safe_to_break,
                    cur_safe_to_concat,
                    clusters_out,
                );
                cur_cluster_id = g.cluster;
                cur_char_start = char_end;
                cur_glyph_start = glyph_end;
                cur_glyph_count = 0;
                cur_advance = 0.0;
                cur_safe_to_break = true;
                cur_safe_to_concat = produce_safe_to_concat;
            }
        }

        if cur_glyph_count == 0 {
            cur_safe_to_break = !g.unsafe_to_break;
            cur_safe_to_concat = produce_safe_to_concat && !g.unsafe_to_concat;
        }

        let glyph = ShapedGlyph {
            id: g.id,
            x_offset: (g.x_offset as f32) * scale_factor,
            // Font coordinates are Y-up; layout coordinates are Y-down.
            y_offset: -(g.y_offset as f32) * scale_factor,
            advance: (g.x_advance as f32) * scale_factor,
        };
        cur_advance += glyph.advance;
        glyphs_out.push(glyph);
        cur_glyph_count = cur_glyph_count.saturating_add(1);
    }

    push_cluster(
        cur_char_start,
        run_chars.end,
        cur_glyph_start,
        glyphs_out.len(),
        cur_advance,
        cur_safe_to_break,
        cur_safe_to_concat,
        clusters_out,
    );
}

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
        set(tag.to_be_bytes(), *value);
    }
    for v in user {
        set(v.tag, v.value);
    }
    out.into_boxed_slice()
}
