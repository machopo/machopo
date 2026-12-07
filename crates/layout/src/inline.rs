//! CSS inline layout: line breaking, bidi visual reordering, vertical
//! alignment, and intrinsic inline sizing (`//third_party/blink/renderer/
//! core/layout/inline/`).
//!
//! Mirrors Blink's inline pipeline:
//! - [`PreparedItem`]: flat logical item stream (`InlineItem`) with first-class
//!   `OpenTag` / `CloseTag` edges, stretches of text in one style, atomic
//!   inlines, out-of-flow static-position markers, and floats.
//! - [`InlineBreakToken`]: lightweight `Copy` cursor across lines so
//!   float-avoidance retries rewind to the start of a line with zero heap
//!   cloning.
//! - [`LineBreaker`]: pull-based greedy CSS line breaker (`LineBreaker::NextLine`)
//!   handling `white-space`, `overflow-wrap`, `tab-size`, soft hyphens,
//!   hanging whitespace, and inline edge gluing.
//! - [`StyleMetrics`] / [`LineBoxMetrics`]: CSS 2 §10.8 and CSS Inline 3 §4.2.3
//!   independent aligned subtrees (`top`/`bottom` vs parent-relative
//!   `vertical-align`) and line-height distribution.

use std::ops::{ControlFlow, Range};
use std::sync::Arc;

use computed_style::{OverflowWrap, TextAlign};
use text::{
    Cluster, ClusterPosition, Clusters, FontContext, GlyphSpan, LineRoom, PlainEnd, RunSpacing,
    ScaledMetrics, ShapedText, StyleRange, reorder_visual,
};

/// How far past the available width a line may run before breaking (one Blink
/// fixed-point layout unit, 1/64 px).
pub(crate) const BREAK_TOLERANCE: f32 = 1.0 / 64.0;

/// Tab stop interval and minimum advance for a block container (`tab-size`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TabStops {
    pub(crate) interval: f32,
    pub(crate) min_advance: f32,
}

/// A tab's total advance (spacing included) at `position` from the line's
/// start edge: to the next tab stop, or the one after if nearer than
/// `stops.min_advance` (CSS Text 3 `tab-size`, Blink's `Font::TabWidth`).
pub(crate) fn tab_advance(stops: TabStops, letter_spacing: f32, position: f32) -> f32 {
    let interval = stops.interval;
    if interval <= 0.0 {
        return letter_spacing;
    }
    let mut distance = interval - position.rem_euclid(interval);
    if distance < stops.min_advance {
        distance += interval;
    }
    distance
}

/// What says whether the text from a cluster on is taken a stretch of plain
/// clusters at a time, or that cluster on its own: the part of it that is
/// the styles' and the line's, for breaking a line and for measuring content
/// alike. Which clusters are plain, and which runs are read off where their
/// glyphs end, the shaped text says.
///
/// A stretch is taken where all a cluster has to do with what is before it
/// is that a line may end between them or may not, as the text has it
/// (Blink's `LineBreaker` has the rest in its state and its items, and
/// gives every text to `ShapingLineBreaker`).
#[derive(Debug, Clone, Copy)]
struct StretchStart {
    /// The cluster stopped the stretch before it, which was taken from
    /// here: it is one that stretch wasn't to take.
    stopped_the_last: bool,
    /// Its run has no `letter-spacing` and no `word-spacing`: those are
    /// added to each cluster as it is read, and aren't in where the glyphs
    /// end.
    unspaced: bool,
    /// Its style wraps: a stretch takes each of the text's line break
    /// opportunities for a place the line may end. One that doesn't takes
    /// none of them (Blink's `LineBreaker::HandleText` takes all of an
    /// item that isn't `auto_wrap_`).
    wraps: bool,
    /// The cluster before it wrapped. A stretch is of clusters that wrap
    /// after one that does, or of ones that don't after one that doesn't:
    /// where the two meet a line may end before a cluster that doesn't
    /// wrap, and not before one that does.
    after_wrap: bool,
    /// It follows an open tag that took the opportunity before it, to stay
    /// with it.
    glued: bool,
    /// What the soft hyphen before it, if it follows one, does to a line
    /// that ends there.
    after_soft_hyphen: SoftHyphens,
}

impl StretchStart {
    #[inline]
    fn takes_stretch(self) -> bool {
        !self.stopped_the_last
            && self.unspaced
            && self.wraps == self.after_wrap
            && !self.glued
            && self.after_soft_hyphen == SoftHyphens::Break
    }
}

/// What decides whether a line may end before the next thing on it, kept
/// from one cluster or item to the next.
///
/// Breaking a line and measuring content widths each keep one and ask it
/// the same questions, so where a line may end is written once (Blink's
/// `LineBreaker` is one for both, with its `auto_wrap_` and what its break
/// iterator is at). What each does with a place a line may end is its own:
/// one keeps it to end the line at, the other ends a line there at once.
#[derive(Debug, Clone, Copy)]
struct WrapState {
    /// Whether the cluster before wraps: a line doesn't end between one
    /// that doesn't and the next.
    prev_wrap: bool,
    /// Whether the cluster before is a space `break-spaces` keeps, which a
    /// line may end after.
    prev_was_break_space: bool,
    /// Whether an open tag took the opportunity before what comes next, to
    /// stay with it.
    glue_next: bool,
    /// What the soft hyphen before does to a line that ends here, if what
    /// is before is one.
    soft_hyphen: SoftHyphens,
}

/// Whether a line may end before a cluster.
#[derive(Debug, Clone, Copy, PartialEq)]
enum EndBefore {
    No,
    /// At a soft wrap opportunity, after what the soft hyphen before it
    /// does there.
    Opportunity(SoftHyphens),
    /// Only where `overflow-wrap` lets a line end inside a word.
    InWord,
}

impl EndBefore {
    /// What ends a line here when lines are as short as they can be, and
    /// what the soft hyphen before does there: a line ends inside a word
    /// only where `overflow-wrap: anywhere` (`anywhere`) has it count.
    #[inline(always)]
    fn at_the_narrowest(self, anywhere: bool) -> Option<SoftHyphens> {
        match self {
            EndBefore::Opportunity(after) => Some(after),
            EndBefore::InWord if anywhere => Some(SoftHyphens::Break),
            EndBefore::InWord | EndBefore::No => None,
        }
    }
}

impl WrapState {
    fn new() -> Self {
        Self {
            prev_wrap: true,
            prev_was_break_space: false,
            glue_next: false,
            soft_hyphen: SoftHyphens::Break,
        }
    }

    /// Takes in a text cluster that starts a grapheme cluster or not
    /// (`grapheme_start`), at a line break opportunity of the text or not
    /// (`breaks_before`), in a style that wraps or not (`wraps`), and says
    /// whether a line may end before it. [`Self::after_cluster`] follows
    /// unless the line ends with this cluster: what is before stays until
    /// then, as a line that ends here is ended by the soft hyphen before.
    #[inline(always)]
    fn before_cluster(
        &mut self,
        grapheme_start: bool,
        breaks_before: bool,
        wraps: bool,
    ) -> EndBefore {
        let glued = std::mem::take(&mut self.glue_next);
        let prev_wrap = std::mem::replace(&mut self.prev_wrap, wraps);
        // Nothing ends a line between an open tag and what it is glued to.
        if !prev_wrap || !grapheme_start || glued {
            return EndBefore::No;
        }
        if (breaks_before || self.prev_was_break_space) && self.soft_hyphen != SoftHyphens::NoBreak
        {
            EndBefore::Opportunity(self.soft_hyphen)
        } else {
            EndBefore::InWord
        }
    }

    /// Takes in what the cluster [`Self::before_cluster`] took in leaves
    /// for the next: whether it is a space `break-spaces` keeps, and what a
    /// soft hyphen does if it is one.
    #[inline(always)]
    fn after_cluster(&mut self, break_space: bool, soft_hyphen: SoftHyphens) {
        self.prev_was_break_space = break_space;
        self.soft_hyphen = soft_hyphen;
    }

    /// Takes in an atomic inline, at a line break opportunity of the text
    /// or not, in a parent style that wraps or not, and says whether a line
    /// may end before it. Opportunities beside an atomic inline are its
    /// own: no soft hyphen before it has a say, and where it has none (the
    /// text starts with it) it is inside no word a line could end in
    /// (Blink's `LineBreaker` ends a line before an atomic inline only
    /// after an item it may end after, which a start edge never is).
    #[inline(always)]
    fn before_atomic(&mut self, breaks_before: bool, wraps: bool) -> bool {
        let glued = std::mem::take(&mut self.glue_next);
        self.soft_hyphen = SoftHyphens::Break;
        let prev_wrap = std::mem::replace(&mut self.prev_wrap, wraps);
        let after_space = std::mem::take(&mut self.prev_was_break_space);
        prev_wrap && !glued && (breaks_before || after_space)
    }

    /// Takes in an inline element's start edge: a line may end before it
    /// where it may before the content that follows (`opportunity_after`,
    /// asked with whether a space `break-spaces` keeps is before), and that
    /// content is glued to the edge then. `Some` when a line may end before
    /// the edge, with what the soft hyphen before it does there.
    #[inline(always)]
    fn before_open_tag(
        &mut self,
        opportunity_after: impl FnOnce(bool) -> bool,
    ) -> Option<SoftHyphens> {
        if self.glue_next || !opportunity_after(self.prev_was_break_space) {
            return None;
        }
        self.glue_next = true;
        self.prev_wrap.then_some(self.soft_hyphen)
    }
}

/// How a line may break after a soft hyphen (`U+00AD`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum SoftHyphens {
    /// Normal soft break without inserting a visible hyphen.
    #[default]
    Break,
    /// `hyphens: none`: suppress the soft break opportunity after `U+00AD`.
    NoBreak,
    /// Break after `U+00AD` and reserve `advance` px for the drawn hyphen.
    Hyphen(f32),
}

/// Resolved CSS `vertical-align` for an inline element or atomic inline.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum VerticalAlign {
    #[default]
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
    /// Positive raises the baseline (CSS `<length>` or resolved `<percentage>`).
    Length(f32),
}

impl VerticalAlign {
    #[inline]
    pub(crate) fn is_line_relative(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

/// Resolved CSS `line-height` for a span.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum LineHeightSpec {
    #[default]
    Normal,
    Absolute(f32),
}

impl LineHeightSpec {
    /// Resolves `line-height` in quantized layout pixels from font metrics.
    #[inline]
    fn resolve(self, metrics: &ScaledMetrics) -> f32 {
        match self {
            Self::Absolute(px) => px,
            Self::Normal => {
                metrics.ascent.round() + metrics.descent.round() + metrics.leading.round()
            }
        }
    }
}

/// Why a line ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum BreakReason {
    /// Reached the end of the inline formatting context.
    #[default]
    None,
    /// Soft wrap at a regular or emergency opportunity.
    Regular,
    /// Mandatory line break (`\n` or `<br>`).
    Explicit,
}

/// Inline layout style of one span in the parent-first span tree (index `0` is
/// the block container's root strut).
#[derive(Debug, Clone)]
pub(crate) struct SpanStyle {
    /// Index of the enclosing span (`0` for root, strictly `< self` otherwise).
    pub(crate) parent: u32,
    pub(crate) font_size: f32,
    pub(crate) line_height: LineHeightSpec,
    pub(crate) vertical_align: VerticalAlign,
    pub(crate) wrap: bool,
    pub(crate) break_spaces: bool,
    pub(crate) overflow_wrap: OverflowWrap,
    pub(crate) tab_stops: Option<TabStops>,
    pub(crate) soft_hyphens: SoftHyphens,
    /// Index into `InlineContent::styles` for text runs; `0` for non-leaf spans.
    pub(crate) brush: u32,
}

/// Line-height-expanded vertical box of a font or inline box, measured from
/// its own baseline (`over`/`ascent` upwards, `under`/`descent` downwards).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct BoxMetrics {
    ascent: f32,
    descent: f32,
    over: f32,
    under: f32,
}

impl BoxMetrics {
    /// Expands `font` metrics to `line_height` with CSS 2 §10.8.1 half-leading,
    /// quantized to whole pixels to match Blink/Skia integer line metrics.
    fn from_font(font: &ScaledMetrics, line_height: f32) -> Self {
        let ascent = font.ascent.round();
        let descent = font.descent.round();
        let half_leading = (line_height - (ascent + descent)) / 2.0;
        let over = ascent + half_leading.floor();
        Self {
            ascent,
            descent,
            over,
            under: line_height - over,
        }
    }
}

/// Resolved per-span metrics and aligned-subtree relationship (CSS Inline 3
/// §4.2.3).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct StyleMetrics {
    ascent: f32,
    descent: f32,
    x_height: f32,
    over: f32,
    under: f32,
    /// Offset of this span's baseline above its independent aligned subtree's
    /// root baseline (positive upwards, quantized).
    baseline_offset: f32,
    /// Unquantized `baseline_offset` so nested children don't compound rounding.
    exact_baseline_offset: f32,
    /// Span index of the root of the independent aligned subtree (`0` for root,
    /// or nearest ancestor/self with `vertical-align: top | bottom`).
    aligned_subtree_root: u32,
    parent: u32,
    font_size: f32,
    vertical_align: VerticalAlign,
}

/// Fallback font metrics when no font face is available at all.
fn fallback_font_metrics(font_size: f32) -> ScaledMetrics {
    ScaledMetrics {
        ascent: font_size * 0.8,
        descent: font_size * 0.2,
        leading: 0.0,
        x_height: None,
        cap_height: None,
        underline_offset: None,
        underline_size: None,
        strikethrough_offset: None,
        strikethrough_size: None,
    }
}

/// Baseline shift (positive upwards) of a box extending `over`/`under` from its
/// own baseline relative to its `parent` span box.
fn shift_from_parent(align: VerticalAlign, over: f32, under: f32, parent: &StyleMetrics) -> f32 {
    match align {
        VerticalAlign::Baseline | VerticalAlign::Top | VerticalAlign::Bottom => 0.0,
        VerticalAlign::Sub => -(parent.font_size / 5.0),
        VerticalAlign::Super => parent.font_size / 3.0,
        VerticalAlign::TextTop => parent.ascent - over,
        VerticalAlign::TextBottom => under - parent.descent,
        VerticalAlign::Middle => parent.x_height / 2.0 - (over - under) / 2.0,
        VerticalAlign::Length(px) => px,
    }
}

/// Resolves [`StyleMetrics`] for every span in `spans` (ordered parent-first),
/// each with its font's metrics: those of its first available font, `None`
/// where its families have none.
fn resolve_style_metrics(
    spans: &[SpanStyle],
    font_metrics: &[Option<ScaledMetrics>],
) -> Vec<StyleMetrics> {
    let mut out = Vec::with_capacity(spans.len());
    for (index, (span, metrics)) in spans.iter().zip(font_metrics).enumerate() {
        let font_metrics = metrics.unwrap_or_else(|| fallback_font_metrics(span.font_size));

        let line_height = span.line_height.resolve(&font_metrics);
        let bm = BoxMetrics::from_font(&font_metrics, line_height);
        let x_height = font_metrics.x_height.unwrap_or(bm.ascent * 0.56).round();

        let mut metrics = StyleMetrics {
            ascent: bm.ascent,
            descent: bm.descent,
            x_height,
            over: bm.over,
            under: bm.under,
            baseline_offset: 0.0,
            exact_baseline_offset: 0.0,
            aligned_subtree_root: 0,
            parent: 0,
            font_size: span.font_size,
            vertical_align: span.vertical_align,
        };

        if index > 0 {
            let parent_index = usize::try_from(span.parent)
                .ok()
                .filter(|&p| p < index)
                .unwrap_or(0);
            metrics.parent = u32::try_from(parent_index).unwrap_or(0);
            let parent = out[parent_index];
            if span.vertical_align.is_line_relative() {
                metrics.aligned_subtree_root = u32::try_from(index).unwrap_or(0);
            } else {
                let shift = shift_from_parent(span.vertical_align, bm.over, bm.under, &parent);
                metrics.exact_baseline_offset = parent.exact_baseline_offset + shift;
                metrics.baseline_offset = metrics.exact_baseline_offset.round();
                metrics.aligned_subtree_root = parent.aligned_subtree_root;
            }
        }
        out.push(metrics);
    }
    out
}

/// One item in the flat logical inline item stream (Blink's `InlineItem`).
///
/// The first of what inline layout hands from one stage to the next: made
/// once, with the content's text and its shaping, by `InlineContent::new`,
/// and only read after that, by breaking lines ([`InlineLayout::try_line`])
/// and by measuring content widths
/// ([`InlineLayout::compute_content_widths`]).
#[derive(Debug, Clone)]
pub(crate) enum PreparedItem {
    /// A stretch of text in one style and at one bidi level, with no other
    /// item inside it (Blink's `InlineItem` of `kText`, which is a
    /// `LayoutText`'s at one level): the clusters from `start` up to `end`,
    /// of however many shaped runs the fonts and scripts of its characters
    /// make, the first of them `first_run` and the rest those after it.
    Text {
        start: ClusterPosition,
        end: ClusterPosition,
        /// Its style, among the span styles.
        style: u32,
        bidi_level: u8,
        first_run: usize,
    },
    /// An atomic inline (`<img>`, `inline-block`), backed by a single `U+FFFC`
    /// shaped run.
    Atomic {
        atomic_index: usize,
        tag_index: usize,
        run_index: usize,
        bidi_level: u8,
        parent_style: u32,
        vertical_align: VerticalAlign,
        width: f32,
        height: f32,
        baseline: Option<f32>,
    },
    /// Opening edge of a non-atomic inline box (`kOpenTag`). Takes the soft
    /// wrap opportunity of the content after it so an opening border/padding
    /// never strands at the end of a line.
    OpenTag {
        element: usize,
        left: bool,
        tag_index: usize,
        bidi_level: u8,
        width: f32,
    },
    /// Closing edge of a non-atomic inline box (`kCloseTag`). Glues to the
    /// content preceding it.
    CloseTag {
        element: usize,
        left: bool,
        tag_index: usize,
        bidi_level: u8,
        width: f32,
    },
    /// Out-of-flow positioned box (`position: absolute | fixed`).
    OutOfFlow {
        index: usize,
        tag_index: usize,
        bidi_level: u8,
    },
    /// Floating box, tracked during trial breaking and placed beside or below
    /// its line.
    Float { index: usize, bidi_level: u8 },
}

/// Lightweight cursor marking where the next line begins (Blink's
/// `InlineBreakToken`).
///
/// `Copy` so float-avoidance retries restart from the same token with zero
/// heap allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InlineBreakToken {
    /// Index into [`InlineLayout::items`].
    pub(crate) item_index: usize,
    /// The cluster to resume at inside a [`PreparedItem::Text`] run; `None`
    /// means start of `items[item_index]`.
    pub(crate) cluster_index: Option<ClusterPosition>,
    /// Whether the immediately preceding line ended with a mandatory break.
    pub(crate) is_after_forced_break: bool,
    /// Whether the upcoming line is the first line of the inline formatting
    /// context (receives `text-indent`).
    pub(crate) is_first_line: bool,
    /// `(run_index, style_index)` of the mandatory break that ended the
    /// previous line, used to size a trailing empty line in text controls.
    last_newline_style: Option<(usize, u32)>,
}

impl InlineBreakToken {
    pub(crate) const fn start() -> Self {
        Self {
            item_index: 0,
            cluster_index: None,
            is_after_forced_break: false,
            is_first_line: true,
            last_newline_style: None,
        }
    }
}

/// Vertical and horizontal metrics of one laid-out line.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct LineMetrics {
    pub(crate) line_height: f32,
    pub(crate) baseline: f32,
    pub(crate) offset: f32,
    pub(crate) indent: f32,
    pub(crate) advance: f32,
    pub(crate) hanging_advance: f32,
    pub(crate) hyphen_advance: f32,
    pub(crate) inline_min_coord: f32,
    pub(crate) inline_max_coord: f32,
    pub(crate) block_min_coord: f32,
    pub(crate) block_max_coord: f32,
}

/// One visual text run on a laid-out line: the text of one item that is on
/// it, in one DOM style (`brush`) and direction, of one shaped run after
/// another, each in its font (Blink's text `InlineItemResult`, whose
/// `ShapeResultView` has a part for each run).
#[derive(Debug, Clone)]
pub(crate) struct LaidOutGlyphRun {
    pub(crate) span: GlyphSpan,
    pub(crate) brush: u32,
    pub(crate) offset: f32,
    pub(crate) advance: f32,
    pub(crate) baseline: f32,
}

/// One positioned item on a laid-out line in visual left-to-right order
/// (Blink's `LogicalLineItem`, once `InlineLayoutAlgorithm` has reordered
/// and placed them).
#[derive(Debug, Clone)]
pub(crate) enum LaidOutItem {
    GlyphRun(LaidOutGlyphRun),
    Atomic {
        atomic_index: usize,
        tag_index: usize,
        x: f32,
        y: f32,
        width: f32,
    },
    Edge {
        element: usize,
        start: bool,
        left: bool,
        tag_index: usize,
        x: f32,
    },
    OutOfFlow {
        index: usize,
        tag_index: usize,
        x: f32,
    },
    Float,
}

/// One laid-out line of an [`InlineLayout`]: a line taken, with its items
/// in visual order and placed along it (Blink's `LogicalLineItems` of a
/// line box).
///
/// Made from a [`CommittedLine`] by [`InlineLayout::finish_breaking`], once
/// every line of the content is taken; read by the content's fragments
/// being made of it, and by what asks where a line or its baseline is.
#[derive(Debug, Clone)]
pub(crate) struct LaidOutLine {
    pub(crate) metrics: LineMetrics,
    pub(crate) break_reason: BreakReason,
    pub(crate) text_range: Range<usize>,
    pub(crate) items: Vec<LaidOutItem>,
    /// `(run_index, brush)` of the mandatory `\n` that ended this line, if any.
    pub(crate) break_run: Option<(usize, u32)>,
    /// `(brush, baseline)` of the soft hyphen that broke this line, if any.
    pub(crate) soft_hyphen_break: Option<(u32, f32)>,
}

/// Float placement context passed into [`InlineLayout::try_line`].
pub(crate) struct FloatTrial<'a> {
    pub(crate) places: bool,
    pub(crate) placed: &'a [bool],
    pub(crate) widths: &'a [f32],
    pub(crate) skipped: &'a [usize],
}

/// Parameters for one line-breaking trial.
pub(crate) struct LineArgs<'a> {
    pub(crate) line_x: f32,
    pub(crate) line_y: f64,
    /// Available line room without [`BREAK_TOLERANCE`]; `None` for unbounded.
    pub(crate) room: Option<f32>,
    pub(crate) indent: f32,
    pub(crate) floats: Option<FloatTrial<'a>>,
}

/// Result of one [`InlineLayout::try_line`] call, before committing to the
/// layout (Blink's `LineInfo`).
///
/// Read by the content's layout, which places the floats it met and tries
/// the line again in other room where they leave it less, and handed to
/// [`InlineLayout::commit_line`] when the line is taken: nothing of the
/// layout changes before that.
#[derive(Debug, PartialEq)]
pub(crate) struct TrialLine {
    /// Cursor where the next line will start if this trial is committed.
    pub(crate) end_token: InlineBreakToken,
    /// Vertical extent of this line (`line_y_end - line_y_start`).
    pub(crate) height: f32,
    /// End block coordinate in `f64` for drift-free line stacking.
    pub(crate) line_y_end: f64,
    /// Content width excluding hanging whitespace (`advance - hanging_advance`).
    pub(crate) content_advance: f32,
    /// Remaining room on the line after floats placed beside it.
    pub(crate) remaining_room: f32,
    /// Floats that tentatively took room beside this line: `(float_index, on_line)`.
    pub(crate) beside_floats: Vec<(usize, bool)>,
    /// Floats encountered that did not fit beside this line: `(float_index, on_line)`.
    pub(crate) below_floats: Vec<(usize, bool)>,
    /// Tab cluster overrides (a cluster and its unspaced advance) to apply
    /// when this trial is committed.
    tab_overrides: Vec<(ClusterPosition, f32)>,
    committed: CommittedLine,
}

#[cfg(debug_assertions)]
impl TrialLine {
    /// Whether it is `other` but for what advances come to, which adding
    /// them up in another order leaves about the same: as far apart as
    /// the additions for a cluster of each byte of the line's text may be.
    fn is_about(&self, other: &Self) -> bool {
        let count = self.committed.text_range.len();
        let about = |a: f32, b: f32| {
            a == b || (a - b).abs() <= text::sums_apart(a.abs().max(b.abs()), count)
        };
        let metrics = |of: &LineMetrics| {
            [
                of.line_height,
                of.baseline,
                of.offset,
                of.indent,
                of.advance,
                of.hanging_advance,
                of.hyphen_advance,
                of.inline_min_coord,
                of.inline_max_coord,
                of.block_min_coord,
                of.block_max_coord,
            ]
        };
        let (line, of_other) = (&self.committed, &other.committed);
        self.end_token == other.end_token
            && self.height == other.height
            && self.line_y_end == other.line_y_end
            && about(self.content_advance, other.content_advance)
            && self.remaining_room == other.remaining_room
            && self.beside_floats == other.beside_floats
            && self.below_floats == other.below_floats
            && self.tab_overrides.len() == other.tab_overrides.len()
            && std::iter::zip(&self.tab_overrides, &other.tab_overrides)
                .all(|(a, b)| a.0 == b.0 && about(a.1, b.1))
            && std::iter::zip(metrics(&line.metrics), metrics(&of_other.metrics))
                .all(|(a, b)| about(a, b))
            && line.break_reason == of_other.break_reason
            && line.text_range == of_other.text_range
            && line.slices == of_other.slices
            && line.subtree_offsets == of_other.subtree_offsets
            && line.break_run == of_other.break_run
            && line.soft_hyphen_style == of_other.soft_hyphen_style
    }
}

/// Intermediate logical line representation produced by `try_line` and turned
/// into a [`LaidOutLine`] with visual coordinates in [`InlineLayout::finish_breaking`].
///
/// What a [`TrialLine`] holds for the layout, kept from
/// [`InlineLayout::commit_line`] until the lines are finished: the line's
/// metrics and its items in logical order.
#[derive(Debug, PartialEq)]
struct CommittedLine {
    metrics: LineMetrics,
    break_reason: BreakReason,
    text_range: Range<usize>,
    slices: Vec<CommittedSlice>,
    subtree_offsets: Vec<(u32, f32)>,
    break_run: Option<(usize, u32)>,
    soft_hyphen_style: Option<u32>,
}

/// The part of a [`PreparedItem`] a line takes, in logical order (Blink's
/// `InlineItemResult`): a text item's clusters on this line, or the whole
/// of any other item.
#[derive(Debug, Clone, PartialEq)]
enum CommittedSlice {
    Text {
        /// The shaped run its first cluster is in: the item may go on
        /// through others.
        run_index: usize,
        /// The item's style.
        style: u32,
        cluster_range: Range<ClusterPosition>,
        bidi_level: u8,
    },
    Atomic {
        atomic_index: usize,
        tag_index: usize,
        bidi_level: u8,
        parent_style: u32,
        vertical_align: VerticalAlign,
        width: f32,
        height: f32,
        baseline: Option<f32>,
    },
    Edge {
        element: usize,
        start: bool,
        left: bool,
        tag_index: usize,
        bidi_level: u8,
        width: f32,
    },
    OutOfFlow {
        index: usize,
        tag_index: usize,
        bidi_level: u8,
    },
    Float {
        bidi_level: u8,
    },
}

impl CommittedSlice {
    fn bidi_level(&self) -> u8 {
        match *self {
            Self::Text { bidi_level, .. }
            | Self::Atomic { bidi_level, .. }
            | Self::Edge { bidi_level, .. }
            | Self::OutOfFlow { bidi_level, .. }
            | Self::Float { bidi_level, .. } => bidi_level,
        }
    }
}

/// The span style of each character of a text, as ranges of its bytes: a
/// style goes on for as long as its span's text does. The text's items are
/// cut where these end (Blink has a style per `InlineItem`, a range of the
/// text), and nothing asks for a character's style after that.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct TextStyles {
    /// The byte each range starts at, ascending, and its style.
    ranges: Vec<StyleRange>,
}

impl TextStyles {
    /// The characters from byte `start` on are in `style`. Starts are given
    /// in order.
    pub(crate) fn push(&mut self, start: usize, style: u32) {
        if self.ranges.last().is_some_and(|last| last.style == style) {
            return;
        }
        // A text past 4 GB isn't built; its end would all be one style.
        self.ranges.push(StyleRange {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            style,
        });
    }

    /// The ranges, each from its first byte to the next one's: what the
    /// shaper is given of the styles a text is shaped in.
    pub(crate) fn ranges(&self) -> &[StyleRange] {
        &self.ranges
    }

    /// Adds the text of run `run_index` of `shaped` to `items`, the runs
    /// given in order: a text item for each style its characters are in,
    /// or more of the item before where that one's style and level go on
    /// with nothing between the two. So a text in one style is one item at
    /// each level, whatever fonts and scripts its characters are of, and a
    /// run of two styles shaped alike is cut where the first ends.
    pub(crate) fn push_run(
        &self,
        items: &mut Vec<PreparedItem>,
        shaped: &ShapedText,
        run_index: usize,
    ) {
        let Some(run) = shaped.runs.get(run_index) else {
            return;
        };
        let (bytes, clusters) = (run.text_range.clone(), run.clusters());
        // The range the run's first byte is in: the last that starts at or
        // before it. No ranges is a text all in the first style, and bytes
        // before the first range are in its style.
        let mut index = self
            .ranges
            .partition_point(|range| range.start as usize <= bytes.start)
            .saturating_sub(1);
        let mut from = bytes.start;
        loop {
            let style = self.ranges.get(index).map_or(0, |range| range.style);
            index = index.saturating_add(1);
            let until = self
                .ranges
                .get(index)
                .map_or(bytes.end, |next| (next.start as usize).min(bytes.end));
            if from < until {
                // A run's ends are told by the run; a style's end inside
                // it is looked for, once.
                let start = if from == bytes.start {
                    clusters.start
                } else {
                    shaped.position_at(from)
                };
                let end = if until == bytes.end {
                    clusters.end
                } else {
                    shaped.position_at(until)
                };
                match items.last_mut() {
                    Some(PreparedItem::Text {
                        end: last_end,
                        style: last_style,
                        bidi_level,
                        ..
                    }) if *last_style == style
                        && *bidi_level == run.bidi_level
                        && *last_end == start =>
                    {
                        *last_end = end;
                    }
                    _ => items.push(PreparedItem::Text {
                        start,
                        end,
                        style,
                        bidi_level: run.bidi_level,
                        first_run: run_index,
                    }),
                }
                from = until;
            }
            if until >= bytes.end {
                break;
            }
        }
    }
}

/// Shaped inline formatting context ready for intrinsic width measurement and
/// line breaking at any width (Blink's `InlineNode` + `InlineItemsData`).
pub(crate) struct InlineLayout {
    text: String,
    shaped: Arc<ShapedText>,
    /// Precomputed scaled font metrics for each shaped run.
    run_metrics: Vec<ScaledMetrics>,
    span_styles: Vec<SpanStyle>,
    style_metrics: Vec<StyleMetrics>,
    /// The metrics of each span's first available font: `None` where its
    /// families have no font.
    font_metrics: Vec<Option<ScaledMetrics>>,
    items: Vec<PreparedItem>,
    base_level: u8,
    line_after_final_break: bool,
    /// Laid-out lines from the most recent breaking pass.
    lines: Vec<LaidOutLine>,
    /// Pending lines being accumulated during the current breaking pass.
    pending_lines: Vec<CommittedLine>,
    width: f32,
    height: f32,
}

impl InlineLayout {
    pub(crate) fn new(
        fonts: &mut FontContext,
        text: String,
        shaped: Arc<ShapedText>,
        span_styles: Vec<SpanStyle>,
        font_metrics: Vec<Option<ScaledMetrics>>,
        items: Vec<PreparedItem>,
        line_after_final_break: bool,
    ) -> Self {
        let run_metrics: Vec<ScaledMetrics> = (0..shaped.runs.len())
            .map(|i| shaped.run_metrics_kept(fonts, i))
            .collect();
        let style_metrics = resolve_style_metrics(&span_styles, &font_metrics);
        let base_level = shaped.paragraph_level();
        Self {
            text,
            shaped,
            run_metrics,
            span_styles,
            style_metrics,
            font_metrics,
            items,
            base_level,
            line_after_final_break,
            lines: Vec::new(),
            pending_lines: Vec::new(),
            width: 0.0,
            height: 0.0,
        }
    }

    pub(crate) fn shaped_text(&self) -> &Arc<ShapedText> {
        &self.shaped
    }

    /// The metrics the text of span `style` in shaped run `run_index` has:
    /// its style's first available font's, whatever font draws it, so that
    /// the text of one style is as tall and is decorated alike where a
    /// fallback font draws some of it (Blink's
    /// `InlineBoxState::ComputeTextMetrics`, of the style's primary font).
    /// The font of the run only where the style's families have no font:
    /// there is no last resort font to be the first one.
    pub(crate) fn text_metrics(&self, run_index: usize, style: u32) -> ScaledMetrics {
        self.font_metrics
            .get(style as usize)
            .copied()
            .flatten()
            .or_else(|| self.run_metrics.get(run_index).copied())
            .unwrap_or_default()
    }

    pub(crate) fn is_rtl(&self) -> bool {
        self.base_level & 1 == 1
    }

    pub(crate) fn width(&self) -> f32 {
        self.width
    }

    pub(crate) fn height(&self) -> f32 {
        self.height
    }

    pub(crate) fn lines(&self) -> &[LaidOutLine] {
        &self.lines
    }

    pub(crate) fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub(crate) fn get_line(&self, index: usize) -> Option<&LaidOutLine> {
        self.lines.get(index)
    }

    pub(crate) fn items(&self) -> &[PreparedItem] {
        &self.items
    }

    pub(crate) fn items_mut(&mut self) -> &mut [PreparedItem] {
        &mut self.items
    }

    /// Starts a new line-breaking pass, clearing lines from any earlier pass.
    pub(crate) fn begin_breaking(&mut self) {
        self.pending_lines.clear();
        self.lines.clear();
        self.width = 0.0;
        self.height = 0.0;
    }

    /// Commits a finalized [`TrialLine`] into the current breaking pass,
    /// applying any tab-stop advance overrides to `self.shaped`.
    pub(crate) fn commit_line(&mut self, trial: TrialLine) {
        if !trial.tab_overrides.is_empty() {
            let shaped = Arc::make_mut(&mut self.shaped);
            for (cluster_index, unspaced_advance) in trial.tab_overrides {
                shaped.set_cluster_advance(cluster_index, unspaced_advance);
            }
        }
        self.pending_lines.push(trial.committed);
    }

    /// Finishes the current breaking pass: computes overall layout width and
    /// height, resolves `text-align`, and materializes visual [`LaidOutItem`]s
    /// for every line.
    pub(crate) fn finish_breaking(&mut self, unbounded: bool, text_align: TextAlign) {
        let mut layout_width = 0.0_f32;
        let mut height = 0.0_f64;
        for line in &self.pending_lines {
            let indent_extra = line.metrics.indent.max(0.0);
            let line_max = line.metrics.inline_min_coord + line.metrics.advance + indent_extra;
            layout_width = layout_width.max(line_max - line.metrics.hanging_advance);
            height += f64::from(line.metrics.line_height);
        }

        if unbounded {
            for line in &mut self.pending_lines {
                line.metrics.inline_max_coord = layout_width;
            }
        }

        let is_rtl = self.is_rtl();
        for line in &mut self.pending_lines {
            align_line(line, is_rtl, text_align);
        }

        let pending = std::mem::take(&mut self.pending_lines);
        self.lines = pending
            .into_iter()
            .map(|line| self.materialize_line(line))
            .collect();
        self.width = layout_width;
        self.height = base::numerics::f32_from_f64(height);
    }

    /// Computes `(min_content, max_content)` widths for this inline formatting
    /// context with first-line `indent` (CSS Sizing 3 / Blink's
    /// `InlineNode::ComputeMinMaxSizes`).
    pub(crate) fn compute_content_widths(&self, indent: f32) -> (f32, f32) {
        let widths = self.content_widths_by(indent, true, &mut 0);
        #[cfg(debug_assertions)]
        {
            let each = self.content_widths_by(indent, false, &mut 0);
            // The widest line is read off where the glyphs of its
            // stretches end, as breaking it reads them: its advances added
            // up in another order, as far apart as the additions for a
            // cluster of each byte of the text may be. The narrowest is
            // added up a cluster at a time either way.
            let same = |a: f32, b: f32| a == b || (a.is_nan() && b.is_nan());
            let about = |a: f32, b: f32| {
                same(a, b)
                    || (a - b).abs() <= text::sums_apart(a.abs().max(b.abs()), self.text.len())
            };
            debug_assert!(
                same(widths.0, each.0) && about(widths.1, each.1),
                "content widths of {:?}: {widths:?} with stretches of plain clusters taken at \
                 once, {each:?} a cluster at a time",
                self.text
            );
        }
        widths
    }

    /// [`Self::compute_content_widths`], taking the plain clusters of a
    /// style a stretch at a time (`stretches`) or every cluster on its own:
    /// the same widths, but for what the widest line's advances come to in
    /// the last bits. `singly` counts the clusters taken on their own.
    fn content_widths_by(&self, indent: f32, stretches: bool, singly: &mut usize) -> (f32, f32) {
        let mut min_width = 0.0_f32;
        let mut max_width = 0.0_f32;
        let mut running_min = indent;
        let mut running_max = indent;
        let mut running_hanging = 0.0_f32;
        let mut hangs_conditionally = false;
        let mut line_has_content = false;
        // Where a line may end: asked as breaking a line asks.
        let mut wrap = WrapState::new();

        let soft_break = |min_width: &mut f32,
                          running_min: &mut f32,
                          running_hanging: f32,
                          has_content: bool| {
            if !has_content || *running_min < 0.0 {
                return;
            }
            *min_width = min_width.max(*running_min - running_hanging);
            *running_min = 0.0;
        };

        let soft_break_after = |sh: SoftHyphens,
                                min_width: &mut f32,
                                running_min: &mut f32,
                                running_hanging: f32,
                                has_content: bool| match sh {
            SoftHyphens::Break => soft_break(min_width, running_min, running_hanging, has_content),
            SoftHyphens::NoBreak => {}
            SoftHyphens::Hyphen(advance) => {
                if has_content && *running_min >= 0.0 {
                    *running_min += advance;
                    soft_break(min_width, running_min, running_hanging, has_content);
                }
            }
        };

        let hard_break = |min_width: &mut f32,
                          max_width: &mut f32,
                          running_min: &mut f32,
                          running_max: &mut f32,
                          running_hanging: &mut f32,
                          hangs_conditionally: bool,
                          line_has_content: &mut bool| {
            *min_width = min_width.max(*running_min - *running_hanging);
            if !hangs_conditionally {
                *running_max -= *running_hanging;
            }
            *max_width = max_width.max(*running_max);
            *running_hanging = 0.0;
            *line_has_content = false;
            *running_min = 0.0;
            *running_max = 0.0;
        };

        // The byte of the text the widest line is measured up to: what
        // the clusters before it come to is in `running_max` already.
        //
        // A line is broken by where the glyphs of a stretch end, and what
        // that comes to is the advances added up in another order than one
        // at a time: over a long line the two drift apart by more than a
        // line is let run past its room. The width a text is given to fit
        // in has to be the one its line is found to fit, so the widest
        // line reads the same stretches the same way.
        let mut measured_until = 0;

        for (item_idx, item) in self.items.iter().enumerate() {
            match *item {
                PreparedItem::OutOfFlow { .. } | PreparedItem::Float { .. } => {}
                PreparedItem::OpenTag { width, .. } | PreparedItem::CloseTag { width, .. } => {
                    if matches!(item, PreparedItem::OpenTag { .. })
                        && let Some(after) = wrap.before_open_tag(|after_space| {
                            self.soft_wrap_opportunity_after(item_idx, after_space)
                        })
                    {
                        soft_break_after(
                            after,
                            &mut min_width,
                            &mut running_min,
                            running_hanging,
                            line_has_content,
                        );
                    }
                    running_hanging = 0.0;
                    running_min += width;
                    running_max += width;
                    line_has_content |= width != 0.0;
                }
                PreparedItem::Atomic {
                    run_index,
                    parent_style,
                    width,
                    ..
                } => {
                    let style = &self.span_styles[parent_style as usize];
                    let run = &self.shaped.runs[run_index];
                    let first_char = self.shaped.run_start(run).unwrap_or_default();
                    if wrap.before_atomic(first_char.breaks_before, style.wrap) {
                        soft_break(
                            &mut min_width,
                            &mut running_min,
                            running_hanging,
                            line_has_content,
                        );
                    }
                    running_hanging = 0.0;
                    running_min += width;
                    running_max += width;
                    line_has_content = true;
                }
                PreparedItem::Text {
                    start,
                    end,
                    style,
                    bidi_level,
                    first_run,
                } => {
                    let style = &self.span_styles[style as usize];
                    let spacing = self.spacing_of(first_run);
                    let can_hang = bidi_level == self.base_level;
                    let unspaced = spacing.letter_spacing == 0.0 && spacing.word_spacing == 0.0;

                    // The item's clusters left: gone through in order,
                    // with none looked up by where it is.
                    let mut rest = self.shaped.clusters(start..end);
                    // The first cluster left stopped a stretch: it is
                    // taken on its own.
                    let mut on_its_own = false;
                    while let Some(at) = rest.position() {
                        // A stretch of plain clusters: each is a break
                        // before it or not, and its advance.
                        if stretches
                            && (StretchStart {
                                stopped_the_last: std::mem::take(&mut on_its_own),
                                unspaced,
                                wraps: style.wrap,
                                after_wrap: wrap.prev_wrap,
                                glued: wrap.glue_next,
                                after_soft_hyphen: wrap.soft_hyphen,
                            })
                            .takes_stretch()
                        {
                            let wraps = style.wrap;
                            let break_spaces = style.break_spaces;
                            let anywhere = style.overflow_wrap == OverflowWrap::Anywhere;
                            if at.byte() >= measured_until
                                // The stretch a line takes from here.
                                && let Some((until, advance)) =
                                    rest.plain_advance(&self.text, end.byte(), running_max)
                            {
                                running_max = advance;
                                measured_until = until;
                            }
                            let stopped = rest.plain(&self.text, end.byte(), |cluster| {
                                if wrap
                                    .before_cluster(
                                        cluster.is_grapheme_start,
                                        cluster.breaks_before,
                                        wraps,
                                    )
                                    .at_the_narrowest(anywhere)
                                    .is_some()
                                {
                                    soft_break(
                                        &mut min_width,
                                        &mut running_min,
                                        running_hanging,
                                        line_has_content,
                                    );
                                }
                                // A space `break-spaces` keeps takes
                                // room, and a line may start after it.
                                wrap.after_cluster(
                                    cluster.is_space && break_spaces,
                                    SoftHyphens::Break,
                                );
                                running_min += cluster.advance;
                                if cluster.byte() >= measured_until {
                                    running_max += cluster.advance;
                                }
                                if can_hang && cluster.is_space && wraps && !break_spaces {
                                    running_hanging += cluster.advance;
                                    hangs_conditionally = true;
                                } else {
                                    running_hanging = 0.0;
                                    hangs_conditionally = false;
                                }
                                line_has_content |= !cluster.is_default_ignorable;
                                true
                            });
                            // The cluster the stretch started with is in
                            // this item, so it only stops there for what
                            // that cluster is.
                            on_its_own =
                                stopped == PlainEnd::NotPlain || rest.position() == Some(at);
                            continue;
                        }
                        // What a cluster is read whole for.
                        let Some(cluster) = rest.first() else {
                            break;
                        };
                        rest.pass(&cluster);
                        *singly = singly.wrapping_add(1);

                        if let Some(after) = wrap
                            .before_cluster(
                                cluster.is_grapheme_start(),
                                cluster.breaks_before(),
                                style.wrap,
                            )
                            .at_the_narrowest(style.overflow_wrap == OverflowWrap::Anywhere)
                        {
                            soft_break_after(
                                after,
                                &mut min_width,
                                &mut running_min,
                                running_hanging,
                                line_has_content,
                            );
                        }

                        if cluster.is_mandatory_break() {
                            hard_break(
                                &mut min_width,
                                &mut max_width,
                                &mut running_min,
                                &mut running_max,
                                &mut running_hanging,
                                hangs_conditionally,
                                &mut line_has_content,
                            );
                            wrap.after_cluster(false, SoftHyphens::Break);
                            continue;
                        }

                        let slice = &self.text[cluster.byte_range()];
                        let is_ws_space = is_hangable_space(slice, cluster);
                        wrap.after_cluster(
                            is_ws_space && style.break_spaces,
                            if cluster.is_soft_hyphen() {
                                style.soft_hyphens
                            } else {
                                SoftHyphens::Break
                            },
                        );

                        let adv = if cluster.is_tab()
                            && let Some(stops) = style.tab_stops
                        {
                            let min_t = tab_advance(stops, spacing.letter_spacing, running_min);
                            let max_t = tab_advance(stops, spacing.letter_spacing, running_max);
                            running_min += min_t;
                            running_max += max_t;
                            max_t
                        } else {
                            let a = cluster.spaced_advance(spacing);
                            running_min += a;
                            if cluster.byte_range().start >= measured_until {
                                running_max += a;
                            }
                            a
                        };

                        if can_hang && is_ws_space && style.wrap && !style.break_spaces {
                            running_hanging += adv;
                            hangs_conditionally = true;
                        } else {
                            running_hanging = 0.0;
                            hangs_conditionally = false;
                        }
                        line_has_content |= !cluster.is_default_ignorable();
                    }
                }
            }
        }

        hard_break(
            &mut min_width,
            &mut max_width,
            &mut running_min,
            &mut running_max,
            &mut running_hanging,
            hangs_conditionally,
            &mut line_has_content,
        );
        (min_width, max_width)
    }

    /// Attempts to break one line starting from `start` under `args` (Blink's
    /// `LineBreaker::NextLine`).
    ///
    /// Pure with respect to `self`: does not mutate `self.shaped` or
    /// `self.pending_lines`, so callers can retry from the same `start` token
    /// for float avoidance without reverting heap state.
    pub(crate) fn try_line(
        &self,
        start: InlineBreakToken,
        args: LineArgs<'_>,
    ) -> Option<TrialLine> {
        let mut near_room = false;
        let line = self.try_line_by(start, &args, true, &mut 0, &mut near_room);
        #[cfg(debug_assertions)]
        {
            let each = self.try_line_by(start, &args, false, &mut 0, &mut false);
            // A stretch read off where its glyphs end comes to its
            // advances added up in another order: about the same line,
            // unless a cluster ends about where the room does, which then
            // may be on either side of it. Unequal lines that print alike
            // have a NaN in the same place.
            debug_assert!(
                near_room
                    || line == each
                    || matches!((&line, &each), (Some(line), Some(each)) if line.is_about(each))
                    || format!("{line:?}") == format!("{each:?}"),
                "a line of {:?} from {start:?}: {line:?} with stretches of plain clusters taken \
                 at once, {each:?} a cluster at a time",
                self.text
            );
        }
        line
    }

    /// [`Self::try_line`], taking the plain clusters of a style a stretch at
    /// a time (`stretches`) or every cluster on its own: the same line either
    /// way, but for what its advances come to in the last bits. `singly`
    /// counts the clusters taken on their own; `near_room` is set when a
    /// cluster of a stretch ends about where the line's room does (only
    /// where that is checked).
    fn try_line_by(
        &self,
        start: InlineBreakToken,
        args: &LineArgs<'_>,
        stretches: bool,
        singly: &mut usize,
        near_room: &mut bool,
    ) -> Option<TrialLine> {
        let indent = if start.is_first_line {
            args.indent
        } else {
            0.0
        };

        // End of items: only emit a trailing empty line when requested (text
        // control editor after a final newline).
        if start.item_index >= self.items.len() {
            if start.is_after_forced_break && self.line_after_final_break {
                return Some(self.trailing_empty_line(start, args, indent));
            }
            return None;
        }

        let remaining_room = args.room.unwrap_or(f32::MAX);
        let mut trial = LineTrial {
            args,
            indent,
            remaining_room,
            max_advance: 0.0,
            state: LineBuildState::new(&self.style_metrics),
            prev_boundary: None,
            emergency_boundary: None,
            beside_floats: Vec::new(),
            below_floats: Vec::new(),
            item_idx: start.item_index,
            cluster_start: start.cluster_index,
            on_its_own: false,
            stretches,
            singly,
            near_room,
        };
        trial.max_advance = trial.max_advance_for(remaining_room);

        while trial.item_idx < self.items.len() {
            let step = match self.items[trial.item_idx] {
                PreparedItem::Float {
                    index, bidi_level, ..
                } => {
                    trial.handle_float(index, bidi_level);
                    ControlFlow::Continue(())
                }
                PreparedItem::OutOfFlow {
                    index,
                    tag_index,
                    bidi_level,
                } => {
                    trial.state.slices.push(CommittedSlice::OutOfFlow {
                        index,
                        tag_index,
                        bidi_level,
                    });
                    trial.next_item();
                    ControlFlow::Continue(())
                }
                PreparedItem::OpenTag {
                    element,
                    left,
                    tag_index,
                    bidi_level,
                    width,
                } => {
                    self.handle_open_tag(&mut trial);
                    trial.handle_edge(CommittedSlice::Edge {
                        element,
                        start: true,
                        left,
                        tag_index,
                        bidi_level,
                        width,
                    })
                }
                PreparedItem::CloseTag {
                    element,
                    left,
                    tag_index,
                    bidi_level,
                    width,
                } => trial.handle_edge(CommittedSlice::Edge {
                    element,
                    start: false,
                    left,
                    tag_index,
                    bidi_level,
                    width,
                }),
                PreparedItem::Atomic {
                    atomic_index,
                    tag_index,
                    run_index,
                    bidi_level,
                    parent_style,
                    vertical_align,
                    width,
                    height,
                    baseline,
                } => self.handle_atomic(
                    &mut trial,
                    run_index,
                    CommittedSlice::Atomic {
                        atomic_index,
                        tag_index,
                        bidi_level,
                        parent_style,
                        vertical_align,
                        width,
                        height,
                        baseline,
                    },
                ),
                PreparedItem::Text {
                    start,
                    end,
                    style,
                    bidi_level,
                    first_run,
                } => self.handle_text(
                    &mut trial,
                    &TextItem {
                        start,
                        end,
                        style,
                        bidi_level,
                        spacing: self.spacing_of(first_run),
                    },
                ),
            };
            if let ControlFlow::Break(end) = step {
                return Some(self.end_line(trial, end));
            }
        }

        let end_token = InlineBreakToken {
            item_index: self.items.len(),
            cluster_index: None,
            is_after_forced_break: false,
            is_first_line: false,
            last_newline_style: None,
        };
        Some(self.finalize_line(
            trial.state,
            end_token,
            args,
            indent,
            trial.remaining_room,
            BreakReason::None,
            0.0,
            None,
            None,
            &trial.beside_floats,
            &trial.below_floats,
        ))
    }

    /// The line `trial` came to, ended as `end` says.
    fn end_line(&self, trial: LineTrial<'_>, end: LineEnd) -> TrialLine {
        match end {
            LineEnd::At(saved) => self.finalize_from_boundary(
                saved,
                trial.state,
                trial.args,
                trial.indent,
                trial.remaining_room,
                BreakReason::Regular,
                &trial.beside_floats,
                &trial.below_floats,
            ),
            LineEnd::Forced { token, newline } => self.finalize_line(
                trial.state,
                token,
                trial.args,
                trial.indent,
                trial.remaining_room,
                BreakReason::Explicit,
                0.0,
                None,
                Some(newline),
                &trial.beside_floats,
                &trial.below_floats,
            ),
        }
    }

    /// An inline element's start edge, before it is taken: a line may end
    /// before it where it may before the content that follows, and that
    /// content is glued to the edge then (Blink's
    /// `LineBreaker::HandleOpenTag`).
    #[inline]
    fn handle_open_tag(&self, trial: &mut LineTrial<'_>) {
        let state = &mut trial.state;
        let item_idx = trial.item_idx;
        let before = state
            .wrap
            .before_open_tag(|after_space| self.soft_wrap_opportunity_after(item_idx, after_space));
        if before.is_some() && state.advance != 0.0 {
            mark_opportunity_after_soft_hyphen(
                &mut trial.prev_boundary,
                state,
                trial.max_advance,
                InlineBreakToken {
                    item_index: trial.item_idx,
                    cluster_index: None,
                    is_after_forced_break: false,
                    is_first_line: false,
                    last_newline_style: None,
                },
            );
        }
    }

    /// An atomic inline, of run `run_index`, taken as `slice` (Blink's
    /// `LineBreaker::HandleAtomicInline`).
    #[inline]
    fn handle_atomic(
        &self,
        trial: &mut LineTrial<'_>,
        run_index: usize,
        slice: CommittedSlice,
    ) -> ControlFlow<LineEnd> {
        let CommittedSlice::Atomic {
            parent_style,
            vertical_align,
            width,
            height,
            baseline,
            ..
        } = slice
        else {
            return ControlFlow::Continue(());
        };
        let state = &mut trial.state;
        let run = &self.shaped.runs[run_index];
        let first_char = self.shaped.run_start(run).unwrap_or_default();
        let style = &self.span_styles[parent_style as usize];

        let ends_before = state
            .wrap
            .before_atomic(first_char.breaks_before, style.wrap);
        state.soft_hyphen_style = None;

        let next_token = InlineBreakToken {
            item_index: trial.item_idx,
            cluster_index: None,
            is_after_forced_break: false,
            is_first_line: false,
            last_newline_style: None,
        };
        if ends_before && state.advance != 0.0 {
            trial.prev_boundary = Some(state.save(next_token, 0.0, None));
        }

        let next_x = trial.state.advance + width;
        if next_x > trial.max_advance {
            trial.end_before_overflow()?;
        }

        let state = &mut trial.state;
        state.advance = next_x;
        state
            .box_metrics
            .add_style(parent_style, &self.style_metrics);
        state.box_metrics.add_atomic(
            parent_style,
            vertical_align,
            height,
            baseline,
            &self.style_metrics,
        );
        state.slices.push(slice);
        trial.next_item();
        ControlFlow::Continue(())
    }

    /// What `letter-spacing` and `word-spacing` add to the clusters of a
    /// text item whose first run is `first_run`: a style's, so the same in
    /// every run of the item.
    #[inline]
    fn spacing_of(&self, first_run: usize) -> RunSpacing {
        let run = &self.shaped.runs[first_run];
        RunSpacing {
            letter_spacing: run.letter_spacing,
            word_spacing: run.word_spacing,
            extra_word_spacing: 0.0,
        }
    }

    /// The clusters left of the text item `of` (Blink's
    /// `LineBreaker::HandleText`): a stretch of plain ones at a time where
    /// one may be taken, each of the others on its own.
    // Text is most of what a line takes. This and the two it calls are
    // called from one place each, and compiled into it: left to the
    // compiler they stay apart, and a line of plain text takes 1% longer.
    #[inline(always)]
    fn handle_text(&self, trial: &mut LineTrial<'_>, of: &TextItem) -> ControlFlow<LineEnd> {
        let style = &self.span_styles[of.style as usize];
        let unspaced = of.spacing.letter_spacing == 0.0 && of.spacing.word_spacing == 0.0;
        let start = trial.cluster_start.map_or(of.start, |at| at.max(of.start));
        // The item's clusters left: gone through in order, with none
        // looked up by where it is.
        let mut rest = self.shaped.clusters(start..of.end);

        while let Some(at) = rest.position() {
            if trial.stretches
                && (StretchStart {
                    stopped_the_last: std::mem::take(&mut trial.on_its_own),
                    unspaced,
                    wraps: style.wrap,
                    after_wrap: trial.state.wrap.prev_wrap,
                    glued: trial.state.wrap.glue_next,
                    after_soft_hyphen: trial.state.wrap.soft_hyphen,
                })
                .takes_stretch()
                && let Some(after) = self.take_stretch(trial, of, &rest, at)?
            {
                rest = after;
                continue;
            }
            // What a cluster is read whole for.
            let Some(cluster) = rest.first() else {
                break;
            };
            rest.pass(&cluster);
            self.take_cluster(trial, of, at, cluster)?;
        }

        trial.next_item();
        ControlFlow::Continue(())
    }

    /// A stretch of plain clusters from `at`, the first of `rest` (the
    /// clusters left of the text item `of`; Blink's
    /// `LineBreaker::HandleText` gives a text to `ShapingLineBreaker`):
    /// only where it stops fitting and the last place before that to end
    /// the line are looked for, and the line's state takes the stretch at
    /// once, not a cluster at a time. It goes on to the item's end through
    /// however many runs, as an inline item of Blink's is of every font its
    /// text has. Returns what is left of the item after it, or `None` when
    /// it doesn't fit and the line has nowhere to end: nothing is taken
    /// then, and the cluster it started with is taken on its own.
    #[inline(always)]
    fn take_stretch<'a>(
        &'a self,
        trial: &mut LineTrial<'_>,
        of: &TextItem,
        rest: &Clusters<'a>,
        at: ClusterPosition,
    ) -> ControlFlow<LineEnd, Option<Clusters<'a>>> {
        let style = &self.span_styles[of.style as usize];
        let item_idx = trial.item_idx;
        let first_run = rest.run().unwrap_or(usize::MAX);
        // What is left after the stretch, if the line takes it.
        let mut after = rest.clone();
        // A style that doesn't wrap has nowhere in it a line ends, and no
        // space of it hangs: all of the stretch is taken, as if it fitted,
        // and looked at after.
        let wraps = style.wrap;
        let found = after.plain_stretch(
            &self.text,
            of.end.byte(),
            LineRoom {
                advance: trial.state.advance,
                max_advance: if wraps {
                    trial.max_advance
                } else {
                    f32::INFINITY
                },
                after_space: trial.state.wrap.prev_was_break_space,
                break_spaces: style.break_spaces,
                breaks_words: style.overflow_wrap != OverflowWrap::Normal,
            },
        );
        #[cfg(debug_assertions)]
        {
            *trial.near_room |= found.near_room;
            if !wraps {
                // No fewer bytes than clusters.
                let count = found
                    .stop
                    .map_or(self.text.len(), |(stop, _)| stop.byte())
                    .saturating_sub(at.byte());
                *trial.near_room |= (found.advance - trial.max_advance).abs()
                    <= text::sums_apart(found.advance, count);
            }
        }
        // The clusters up to `to` not taken yet, each run's as its own
        // slice, leaving the line at `advance`.
        let (mut from, mut of_run) = (at, first_run);
        let mut take = |state: &mut LineBuildState, to: ClusterPosition, advance: f32| {
            while from < to
                && let Some(run) = self.shaped.runs.get(of_run)
            {
                let run_end = run.clusters().end;
                let upto = if to < run_end { to } else { run_end };
                state.append_text_clusters(
                    of_run,
                    from..upto,
                    advance,
                    of.bidi_level,
                    of.style,
                    &self.span_styles,
                    &self.style_metrics,
                    &self.run_metrics,
                );
                from = upto;
                if to >= run_end {
                    of_run = of_run.saturating_add(1);
                }
            }
        };
        // The two places of the stretch a line may end at are kept as the
        // ones before it are: the line's state takes the stretch up to
        // each, and is kept as it is there.
        for (mark, is_opportunity) in [(found.last_break, true), (found.last_in_word, false)] {
            let Some(before) = mark.filter(|_| wraps) else {
                continue;
            };
            take(&mut trial.state, before.at, before.advance);
            let token = InlineBreakToken {
                item_index: item_idx,
                cluster_index: Some(before.at),
                is_after_forced_break: false,
                is_first_line: false,
                last_newline_style: None,
            };
            let saved = Some(trial.state.save(token, 0.0, None));
            if is_opportunity {
                trial.prev_boundary = saved;
            } else {
                trial.emergency_boundary = saved;
            }
        }
        if found.end == PlainEnd::Stopped {
            // It stopped fitting: the line ends at the last place kept, in
            // the stretch or before it.
            trial.end_before_overflow()?;
            // With nowhere to end, the line overflows to the next
            // opportunity: what is left of it is rare, and goes a cluster
            // at a time.
            trial.stretches = false;
            return ControlFlow::Continue(None);
        }
        // It fits: the line's state takes the rest of it.
        let stop = found.stop.map_or(of.end, |(stop, _)| stop);
        take(&mut trial.state, stop, found.advance);
        trial.state.wrap.prev_was_break_space = found.after_space;
        if !wraps && found.advance > trial.max_advance {
            // Past the room: the line ends where it could before the
            // stretch, or goes on past it.
            trial.end_before_overflow()?;
        }
        // The cluster the stretch started with is in this item, so it only
        // stops there for what that cluster is.
        trial.on_its_own = found.end == PlainEnd::NotPlain || stop == at;
        ControlFlow::Continue(Some(after))
    }

    /// The cluster at `ci` of the text item `of`, read whole: what a
    /// stretch isn't taken for.
    #[inline(always)]
    fn take_cluster(
        &self,
        trial: &mut LineTrial<'_>,
        of: &TextItem,
        ci: ClusterPosition,
        cluster: Cluster<'_>,
    ) -> ControlFlow<LineEnd> {
        let style_idx = of.style;
        let style = &self.span_styles[style_idx as usize];
        let (run_index, bidi_level) = (cluster.run(), of.bidi_level);
        *trial.singly = trial.singly.wrapping_add(1);
        let state = &mut trial.state;

        let next_soft_hyphen = if cluster.is_soft_hyphen() {
            style.soft_hyphens
        } else {
            SoftHyphens::Break
        };
        let next_sh_style = cluster.is_soft_hyphen().then_some(style_idx);

        let before = state.wrap.before_cluster(
            cluster.is_grapheme_start(),
            cluster.breaks_before(),
            style.wrap,
        );

        if cluster.is_mandatory_break() {
            state.append_text_cluster(
                run_index,
                ci,
                cluster.next_position(),
                bidi_level,
                style_idx,
                &self.span_styles,
                &self.style_metrics,
                &self.run_metrics,
            );
            let (next_item, next_cluster) = if cluster.next_position() < of.end {
                (trial.item_idx, Some(cluster.next_position()))
            } else {
                (trial.item_idx.saturating_add(1), None)
            };
            return ControlFlow::Break(LineEnd::Forced {
                token: InlineBreakToken {
                    item_index: next_item,
                    cluster_index: next_cluster,
                    is_after_forced_break: true,
                    is_first_line: false,
                    last_newline_style: Some((run_index, style_idx)),
                },
                newline: (run_index, style.brush),
            });
        }

        let resume_token = InlineBreakToken {
            item_index: trial.item_idx,
            cluster_index: Some(ci),
            is_after_forced_break: false,
            is_first_line: false,
            last_newline_style: None,
        };
        match before {
            EndBefore::Opportunity(_) if state.advance != 0.0 => {
                mark_opportunity_after_soft_hyphen(
                    &mut trial.prev_boundary,
                    state,
                    trial.max_advance,
                    resume_token,
                );
            }
            EndBefore::InWord
                if style.overflow_wrap != OverflowWrap::Normal && state.advance != 0.0 =>
            {
                trial.emergency_boundary = Some(state.save(resume_token, 0.0, None));
            }
            _ => {}
        }

        let slice_str = &self.text[cluster.byte_range()];
        let is_ws_space = is_hangable_space(slice_str, cluster);

        let (advance, tab_unspaced) = if cluster.is_tab()
            && let Some(stops) = style.tab_stops
        {
            let position = trial.args.line_x + trial.indent + state.advance;
            let wanted = tab_advance(stops, of.spacing.letter_spacing, position);
            let delta = cluster.spacing_delta(of.spacing);
            (wanted, Some(wanted - delta))
        } else {
            (cluster.spaced_advance(of.spacing), None)
        };

        let next_x = state.advance + advance;
        let hangs = is_ws_space && style.wrap && !style.break_spaces;
        if next_x > trial.max_advance && !hangs {
            trial.end_before_overflow()?;
        }

        let state = &mut trial.state;
        state.advance = next_x;
        if let Some(unspaced) = tab_unspaced {
            state.tab_advances.push((ci, unspaced));
        }
        state.append_text_cluster(
            run_index,
            ci,
            cluster.next_position(),
            bidi_level,
            style_idx,
            &self.span_styles,
            &self.style_metrics,
            &self.run_metrics,
        );
        state
            .wrap
            .after_cluster(is_ws_space && style.break_spaces, next_soft_hyphen);
        state.soft_hyphen_style = next_sh_style;
        ControlFlow::Continue(())
    }

    /// Whether there is a soft wrap opportunity right before the content
    /// following the `OpenTag` at `item_idx`. Skips consecutive edges and
    /// out-of-flow boxes; stops at floats (placed independently).
    fn soft_wrap_opportunity_after(&self, item_idx: usize, prev_was_break_space: bool) -> bool {
        for item in &self.items[item_idx.saturating_add(1)..] {
            match *item {
                // A text item after a tag starts its first run: runs end
                // where tags are.
                PreparedItem::Text { first_run, .. } => {
                    let run = &self.shaped.runs[first_run];
                    return self.shaped.run_start(run).is_some_and(|first| {
                        first.is_grapheme_start && (first.breaks_before || prev_was_break_space)
                    });
                }
                PreparedItem::Atomic { run_index, .. } => {
                    let run = &self.shaped.runs[run_index];
                    return self
                        .shaped
                        .run_start(run)
                        .is_some_and(|first| first.breaks_before || prev_was_break_space);
                }
                PreparedItem::OpenTag { .. }
                | PreparedItem::CloseTag { .. }
                | PreparedItem::OutOfFlow { .. } => {}
                PreparedItem::Float { .. } => return false,
            }
        }
        false
    }

    #[expect(clippy::too_many_arguments, reason = "trial boundary finalization")]
    fn finalize_from_boundary(
        &self,
        saved: SavedBoundary,
        mut state: LineBuildState,
        args: &LineArgs<'_>,
        indent: f32,
        remaining_room: f32,
        reason: BreakReason,
        beside_floats: &[(usize, usize)],
        below_floats: &[(usize, usize)],
    ) -> TrialLine {
        state.restore(&saved);
        self.finalize_line(
            state,
            saved.next_token,
            args,
            indent,
            remaining_room,
            reason,
            saved.hyphen_advance,
            saved.soft_hyphen_style,
            None,
            beside_floats,
            below_floats,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "line metrics finalization")]
    fn finalize_line(
        &self,
        state: LineBuildState,
        end_token: InlineBreakToken,
        args: &LineArgs<'_>,
        indent: f32,
        remaining_room: f32,
        break_reason: BreakReason,
        hyphen_advance: f32,
        soft_hyphen_style: Option<u32>,
        break_run: Option<(usize, u32)>,
        beside_floats: &[(usize, usize)],
        below_floats: &[(usize, usize)],
    ) -> TrialLine {
        let total_advance = state.advance + hyphen_advance;

        // Compute hanging whitespace on logical items before visual reordering.
        let overflow = match break_reason {
            BreakReason::Regular => f32::INFINITY,
            BreakReason::Explicit | BreakReason::None => {
                if let Some(room) = args.room {
                    (total_advance - (room + BREAK_TOLERANCE - indent)).max(0.0)
                } else {
                    0.0
                }
            }
        };
        let hanging_advance = self.compute_hanging_advance(&state, overflow);

        let text_range = self.slices_text_range(&state.slices);
        let invisible = !state.box_metrics.has_content && !state.slices.is_empty();

        let (line_height, baseline, top, bottom, subtree_offsets) =
            state
                .box_metrics
                .finish(args.line_y, invisible, &self.style_metrics);

        let inline_max_coord = match args.room {
            Some(room) => args.line_x + room,
            None => f32::MAX,
        };

        let metrics = LineMetrics {
            line_height,
            baseline,
            offset: 0.0,
            indent,
            advance: total_advance,
            hanging_advance,
            hyphen_advance,
            inline_min_coord: args.line_x,
            inline_max_coord,
            block_min_coord: top,
            block_max_coord: bottom,
        };

        let is_on_line = |item_idx: usize| item_idx < end_token.item_index;
        let beside = beside_floats
            .iter()
            .map(|&(float_idx, f_item)| (float_idx, is_on_line(f_item)))
            .collect();
        let below = below_floats
            .iter()
            .map(|&(float_idx, f_item)| (float_idx, is_on_line(f_item)))
            .collect();

        TrialLine {
            end_token,
            height: line_height,
            line_y_end: args.line_y + f64::from(line_height),
            content_advance: total_advance - hanging_advance,
            remaining_room,
            beside_floats: beside,
            below_floats: below,
            tab_overrides: state.tab_advances,
            committed: CommittedLine {
                metrics,
                break_reason,
                text_range,
                slices: state.slices,
                subtree_offsets,
                break_run,
                soft_hyphen_style,
            },
        }
    }

    fn trailing_empty_line(
        &self,
        start: InlineBreakToken,
        args: &LineArgs<'_>,
        indent: f32,
    ) -> TrialLine {
        let mut box_metrics = LineBoxMetrics::new(&self.style_metrics);
        if let Some((run_index, style_idx)) = start.last_newline_style {
            box_metrics.add_text_style(
                run_index,
                style_idx,
                &self.span_styles,
                &self.style_metrics,
                &self.run_metrics,
            );
        }
        let (line_height, baseline, top, bottom, subtree_offsets) =
            box_metrics.finish(args.line_y, false, &self.style_metrics);
        let inline_max_coord = match args.room {
            Some(room) => args.line_x + room,
            None => f32::MAX,
        };
        let end_token = InlineBreakToken {
            item_index: self.items.len(),
            cluster_index: None,
            is_after_forced_break: false,
            is_first_line: false,
            last_newline_style: None,
        };
        TrialLine {
            end_token,
            height: line_height,
            line_y_end: args.line_y + f64::from(line_height),
            content_advance: 0.0,
            remaining_room: args.room.unwrap_or(f32::MAX),
            beside_floats: Vec::new(),
            below_floats: Vec::new(),
            tab_overrides: Vec::new(),
            committed: CommittedLine {
                metrics: LineMetrics {
                    line_height,
                    baseline,
                    offset: 0.0,
                    indent,
                    advance: 0.0,
                    hanging_advance: 0.0,
                    hyphen_advance: 0.0,
                    inline_min_coord: args.line_x,
                    inline_max_coord,
                    block_min_coord: top,
                    block_max_coord: bottom,
                },
                break_reason: BreakReason::None,
                text_range: self.text.len()..self.text.len(),
                slices: Vec::new(),
                subtree_offsets,
                break_run: None,
                soft_hyphen_style: None,
            },
        }
    }

    /// Computes trailing hanging whitespace advance across logical slices of a
    /// line (CSS Text 3/4 §4.3.2 & §9.2).
    fn compute_hanging_advance(&self, state: &LineBuildState, overflow: f32) -> f32 {
        let mut hanging = 0.0_f32;
        'slices: for slice in state.slices.iter().rev() {
            match slice {
                CommittedSlice::OutOfFlow { .. } | CommittedSlice::Float { .. } => {}
                CommittedSlice::Edge { .. } | CommittedSlice::Atomic { .. } => break,
                CommittedSlice::Text {
                    run_index,
                    style,
                    cluster_range,
                    bidi_level,
                } => {
                    if *bidi_level != self.base_level {
                        break;
                    }
                    let style = &self.span_styles[*style as usize];
                    let run = &self.shaped.runs[*run_index];
                    let spacing = RunSpacing {
                        letter_spacing: run.letter_spacing,
                        word_spacing: run.word_spacing,
                        extra_word_spacing: 0.0,
                    };
                    for cluster in self.shaped.clusters(cluster_range.clone()).rev() {
                        let ci = cluster.position();
                        if cluster.is_mandatory_break() {
                            continue;
                        }
                        let text_slice = &self.text[cluster.byte_range()];
                        if is_hangable_space(text_slice, cluster)
                            && style.wrap
                            && !style.break_spaces
                        {
                            let adv = if let Some(&(_, unspaced)) =
                                state.tab_advances.iter().rev().find(|&&(idx, _)| idx == ci)
                            {
                                unspaced + cluster.spacing_delta(spacing)
                            } else {
                                cluster.spaced_advance(spacing)
                            };
                            hanging += adv;
                        } else {
                            break 'slices;
                        }
                    }
                }
            }
        }
        hanging.min(overflow)
    }

    fn slices_text_range(&self, slices: &[CommittedSlice]) -> Range<usize> {
        let mut start = usize::MAX;
        let mut end = 0;
        for slice in slices {
            if let CommittedSlice::Text { cluster_range, .. } = slice
                && let Some(bytes) = self.shaped.byte_range(cluster_range)
            {
                start = start.min(bytes.start);
                end = end.max(bytes.end);
            }
        }
        if start == usize::MAX {
            self.text.len()..self.text.len()
        } else {
            start..end
        }
    }

    /// Reorders a committed line's logical slices into visual left-to-right
    /// order (UAX #9 L2) and materializes positioned [`LaidOutItem`]s.
    fn materialize_line(&self, mut line: CommittedLine) -> LaidOutLine {
        // UAX #9 L2 visual reordering when multiple bidi levels or RTL items
        // are present.
        if line.slices.len() > 1 {
            let needs_reorder = line.slices.iter().any(|s| s.bidi_level() != 0);
            if needs_reorder {
                let levels: Vec<u8> = line.slices.iter().map(CommittedSlice::bidi_level).collect();
                let order = reorder_visual(&levels);
                let old = std::mem::take(&mut line.slices);
                let mut slots: Vec<Option<CommittedSlice>> = old.into_iter().map(Some).collect();
                line.slices = order
                    .into_iter()
                    .filter_map(|idx| slots[idx].take())
                    .collect();
            }
        }

        let style_baseline = |style_index: u32| -> f32 {
            let Some(m) = self.style_metrics.get(style_index as usize) else {
                return line.metrics.baseline;
            };
            let subtree_offset = line
                .subtree_offsets
                .iter()
                .find(|&&(root, _)| root == m.aligned_subtree_root)
                .map_or(0.0, |&(_, off)| off);
            line.metrics.baseline - subtree_offset - m.baseline_offset
        };

        let soft_hyphen_break = line.soft_hyphen_style.map(|style_idx| {
            let brush = self.span_styles[style_idx as usize].brush;
            (brush, style_baseline(style_idx))
        });

        let line_origin_x = line.metrics.inline_min_coord + line.metrics.offset;
        let mut cursor_x = 0.0_f32;
        let mut items = Vec::with_capacity(line.slices.len());

        for slice in line.slices {
            match slice {
                CommittedSlice::Edge {
                    element,
                    start,
                    left,
                    tag_index,
                    width,
                    ..
                } => {
                    let x = line_origin_x + cursor_x;
                    cursor_x += width;
                    items.push(LaidOutItem::Edge {
                        element,
                        start,
                        left,
                        tag_index,
                        x,
                    });
                }
                CommittedSlice::OutOfFlow {
                    index, tag_index, ..
                } => {
                    items.push(LaidOutItem::OutOfFlow {
                        index,
                        tag_index,
                        x: line_origin_x + cursor_x,
                    });
                }
                CommittedSlice::Float { .. } => {
                    items.push(LaidOutItem::Float);
                }
                CommittedSlice::Atomic {
                    atomic_index,
                    tag_index,
                    parent_style,
                    vertical_align,
                    width,
                    height,
                    baseline,
                    ..
                } => {
                    let x = line_origin_x + cursor_x;
                    cursor_x += width;
                    let y = atomic_top(
                        &line.metrics,
                        &line.subtree_offsets,
                        parent_style,
                        vertical_align,
                        height,
                        baseline,
                        &self.style_metrics,
                    );
                    items.push(LaidOutItem::Atomic {
                        atomic_index,
                        tag_index,
                        x,
                        y,
                        width,
                    });
                }
                CommittedSlice::Text {
                    run_index,
                    style,
                    cluster_range,
                    bidi_level,
                } => {
                    let run = &self.shaped.runs[run_index];
                    let is_rtl = bidi_level & 1 == 1;
                    let spacing = RunSpacing {
                        letter_spacing: run.letter_spacing,
                        word_spacing: run.word_spacing,
                        extra_word_spacing: 0.0,
                    };
                    // A slice is in one style, of one run after another:
                    // each run's clusters are asked about as one, where
                    // they end and what they come to, added up in the
                    // order they are laid out in.
                    let mut rest = cluster_range;
                    let mut span: Option<Range<ClusterPosition>> = None;
                    let (mut advance, mut has_glyphs) = (0.0_f32, false);
                    while let Some(stretch) =
                        self.shaped
                            .stretch(rest.clone(), |_| usize::MAX, spacing, is_rtl)
                    {
                        advance += stretch.advance;
                        has_glyphs |= stretch.has_glyphs;
                        span = Some(span.map_or(stretch.start, |span| span.start)..stretch.end);
                        rest.start = stretch.end;
                        // Nearly every slice is of one run: nothing is
                        // asked of what is left when it is nothing.
                        if rest.start >= rest.end {
                            break;
                        }
                    }
                    // A cluster of no glyph (a preserved `\n` at a line's
                    // end, a soft hyphen the line doesn't end at) stays in
                    // its slice's range for DOM offset mapping; a slice
                    // with no glyph at all (a `<br>`'s) isn't emitted.
                    let Some(span) = span.filter(|_| has_glyphs) else {
                        continue;
                    };
                    let offset = line_origin_x + cursor_x;
                    cursor_x += advance;
                    items.push(LaidOutItem::GlyphRun(LaidOutGlyphRun {
                        span: GlyphSpan {
                            run_index,
                            cluster_range: span,
                            is_rtl,
                            spacing,
                        },
                        brush: self.span_styles[style as usize].brush,
                        offset,
                        advance,
                        baseline: style_baseline(style),
                    }));
                }
            }
        }

        LaidOutLine {
            metrics: line.metrics,
            break_reason: line.break_reason,
            text_range: line.text_range,
            items,
            break_run: line.break_run,
            soft_hyphen_break,
        }
    }
}

/// Computes `line.metrics.offset` according to `text_align` and paragraph
/// direction (CSS Text 3 `text-align`).
fn align_line(line: &mut CommittedLine, is_rtl: bool, text_align: TextAlign) {
    let indent = line.metrics.indent;
    if is_rtl {
        line.metrics.offset = -line.metrics.hanging_advance + line.metrics.hyphen_advance;
    } else {
        line.metrics.offset = indent;
    }

    let line_width = line.metrics.inline_max_coord - line.metrics.inline_min_coord;
    let free_space = line_width - indent - line.metrics.advance + line.metrics.hanging_advance;
    if free_space <= 0.0 {
        if is_rtl {
            line.metrics.offset += free_space;
        }
        return;
    }

    match (text_align, is_rtl) {
        (TextAlign::Left, _) | (TextAlign::Start, false) | (TextAlign::End, true) => {}
        (TextAlign::Right, _) | (TextAlign::Start, true) | (TextAlign::End, false) => {
            line.metrics.offset += free_space;
        }
        (TextAlign::Center, _) => {
            line.metrics.offset += free_space * 0.5;
        }
    }
}

/// Block-axis top coordinate of an atomic inline on a finalized line.
fn atomic_top(
    metrics: &LineMetrics,
    subtree_offsets: &[(u32, f32)],
    parent_style: u32,
    vertical_align: VerticalAlign,
    height: f32,
    baseline: Option<f32>,
    style_metrics: &[StyleMetrics],
) -> f32 {
    match vertical_align {
        VerticalAlign::Top => metrics.block_min_coord,
        VerticalAlign::Bottom => metrics.block_max_coord - height,
        _ => {
            let parent = style_metrics
                .get(parent_style as usize)
                .copied()
                .unwrap_or_default();
            let ascent = baseline.unwrap_or(height);
            let descent = height - ascent;
            let shift = shift_from_parent(vertical_align, ascent, descent, &parent);
            let baseline_offset = (parent.exact_baseline_offset + shift).round();
            let subtree_offset = subtree_offsets
                .iter()
                .find(|&&(root, _)| root == parent.aligned_subtree_root)
                .map_or(0.0, |&(_, off)| off);
            metrics.baseline - subtree_offset - baseline_offset - ascent
        }
    }
}

/// Whether `cluster` is hangable space/tab/ideographic-space (CSS Text 4
/// §4.3.2; U+00A0 NBSP never hangs).
#[inline]
fn is_hangable_space(slice: &str, cluster: Cluster<'_>) -> bool {
    cluster.is_tab() || slice == " " || slice == "\u{3000}"
}

/// Records a soft wrap opportunity respecting a preceding soft hyphen's style.
fn mark_opportunity_after_soft_hyphen(
    prev_boundary: &mut Option<SavedBoundary>,
    state: &mut LineBuildState,
    max_advance: f32,
    next_token: InlineBreakToken,
) {
    match state.wrap.soft_hyphen {
        SoftHyphens::Break => {
            *prev_boundary = Some(state.save(next_token, 0.0, None));
        }
        SoftHyphens::NoBreak => {}
        SoftHyphens::Hyphen(advance) => {
            if state.advance + advance <= max_advance || prev_boundary.is_none() {
                let sh_style = state.soft_hyphen_style;
                *prev_boundary = Some(state.save(next_token, advance, sh_style));
            }
        }
    }
}

/// Vertical extents above (`over`) and below (`under`) a baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Extents {
    over: f32,
    under: f32,
}

impl Default for Extents {
    fn default() -> Self {
        Self {
            over: f32::NEG_INFINITY,
            under: f32::NEG_INFINITY,
        }
    }
}

impl Extents {
    fn or_zero(self) -> Self {
        if self.over == f32::NEG_INFINITY && self.under == f32::NEG_INFINITY {
            Self {
                over: 0.0,
                under: 0.0,
            }
        } else {
            self
        }
    }

    #[inline]
    fn add(&mut self, baseline_offset: f32, over: f32, under: f32) {
        self.over = self.over.max(baseline_offset + over);
        self.under = self.under.max(under - baseline_offset);
    }

    fn height(self) -> f32 {
        let e = self.or_zero();
        e.over + e.under
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SubtreeExtents {
    root: u32,
    line_box: Extents,
}

impl SubtreeExtents {
    fn new(root: u32) -> Self {
        Self {
            root,
            line_box: Extents::default(),
        }
    }
}

/// Append-only history of non-root (`vertical-align: top | bottom`) aligned
/// subtrees so saving/restoring a break opportunity is O(1).
#[derive(Default)]
struct SubtreeHistory {
    entries: Vec<SubtreeExtents>,
    frozen_count: usize,
}

impl SubtreeHistory {
    fn grow(&mut self, root: u32, baseline_offset: f32, over: f32, under: f32) -> SubtreeExtents {
        let index = self.entries.iter().rposition(|s| s.root == root);
        let old = index.map(|i| self.entries[i]);
        let mut new = old.unwrap_or_else(|| SubtreeExtents::new(root));
        new.line_box.add(baseline_offset, over, under);
        if old != Some(new) {
            match index {
                Some(i) if i >= self.frozen_count => self.entries[i] = new,
                _ => self.entries.push(new),
            }
        }
        new
    }

    fn save(&mut self) -> usize {
        self.frozen_count = self.entries.len();
        self.frozen_count
    }

    fn restore(&mut self, len: usize) {
        self.entries.truncate(len);
        self.frozen_count = len;
    }

    fn current(&self) -> Vec<SubtreeExtents> {
        let mut out = Vec::new();
        for entry in self.entries.iter().rev() {
            if out.iter().all(|s: &SubtreeExtents| s.root != entry.root) {
                out.push(*entry);
            }
        }
        out
    }
}

/// Snapshot of [`LineBoxMetrics`] saved at a line-breaking opportunity.
#[derive(Clone, Copy)]
struct BoxMetricsSave {
    root: Extents,
    non_root_height: f32,
    line_relative_top_height: f32,
    line_relative_bottom_height: f32,
    has_content: bool,
    contributed_len: usize,
    subtrees_len: usize,
}

/// Running vertical metrics of a line under construction (CSS 2 §10.8.1).
struct LineBoxMetrics {
    root: Extents,
    non_root_height: f32,
    line_relative_top_height: f32,
    line_relative_bottom_height: f32,
    has_content: bool,
    last_text: (usize, u32),
    contributed: Vec<u32>,
    subtrees: SubtreeHistory,
}

impl LineBoxMetrics {
    /// Initializes a line containing the root span box (the strut).
    fn new(style_metrics: &[StyleMetrics]) -> Self {
        let mut this = Self {
            root: Extents::default(),
            non_root_height: 0.0,
            line_relative_top_height: 0.0,
            line_relative_bottom_height: 0.0,
            has_content: false,
            last_text: (usize::MAX, 0),
            contributed: Vec::new(),
            subtrees: SubtreeHistory::default(),
        };
        if !style_metrics.is_empty() {
            this.add_style(0, style_metrics);
        }
        this
    }

    fn save(&mut self) -> BoxMetricsSave {
        BoxMetricsSave {
            root: self.root,
            non_root_height: self.non_root_height,
            line_relative_top_height: self.line_relative_top_height,
            line_relative_bottom_height: self.line_relative_bottom_height,
            has_content: self.has_content,
            contributed_len: self.contributed.len(),
            subtrees_len: self.subtrees.save(),
        }
    }

    fn restore(&mut self, save: BoxMetricsSave) {
        self.root = save.root;
        self.non_root_height = save.non_root_height;
        self.line_relative_top_height = save.line_relative_top_height;
        self.line_relative_bottom_height = save.line_relative_bottom_height;
        self.has_content = save.has_content;
        self.last_text = (usize::MAX, 0);
        self.contributed.truncate(save.contributed_len);
        self.subtrees.restore(save.subtrees_len);
    }

    fn add_box(&mut self, aligned_subtree_root: u32, baseline_offset: f32, over: f32, under: f32) {
        if aligned_subtree_root == 0 {
            self.root.add(baseline_offset, over, under);
        } else {
            let sub = self
                .subtrees
                .grow(aligned_subtree_root, baseline_offset, over, under);
            self.non_root_height = self.non_root_height.max(sub.line_box.height());
        }
    }

    fn add_style(&mut self, style_index: u32, style_metrics: &[StyleMetrics]) {
        let mut index = style_index;
        while !self.contributed.contains(&index) {
            self.contributed.push(index);
            let Some(m) = style_metrics.get(index as usize) else {
                return;
            };
            self.add_box(m.aligned_subtree_root, m.baseline_offset, m.over, m.under);
            if index == 0 {
                return;
            }
            index = m.parent;
        }
    }

    fn add_text_style(
        &mut self,
        run_index: usize,
        style_index: u32,
        span_styles: &[SpanStyle],
        style_metrics: &[StyleMetrics],
        run_metrics: &[ScaledMetrics],
    ) {
        self.has_content = true;
        if self.last_text == (run_index, style_index) {
            return;
        }
        self.last_text = (run_index, style_index);
        self.add_style(style_index, style_metrics);
        // Under `line-height: normal`, a fallback font taller than the first
        // available font also contributes its own metrics to the aligned subtree.
        if let Some(span) = span_styles.get(style_index as usize)
            && matches!(span.line_height, LineHeightSpec::Normal)
            && let Some(rm) = run_metrics.get(run_index)
        {
            let lh = span.line_height.resolve(rm);
            let bm = BoxMetrics::from_font(rm, lh);
            let (baseline_offset, aligned_subtree_root) = style_metrics
                .get(style_index as usize)
                .map_or((0.0, 0), |m| (m.baseline_offset, m.aligned_subtree_root));
            self.add_box(aligned_subtree_root, baseline_offset, bm.over, bm.under);
        }
    }

    fn add_atomic(
        &mut self,
        parent_style: u32,
        vertical_align: VerticalAlign,
        height: f32,
        baseline: Option<f32>,
        style_metrics: &[StyleMetrics],
    ) {
        self.has_content = true;
        match vertical_align {
            VerticalAlign::Top => {
                self.line_relative_top_height = self.line_relative_top_height.max(height);
            }
            VerticalAlign::Bottom => {
                self.line_relative_bottom_height = self.line_relative_bottom_height.max(height);
            }
            _ => {
                let parent = style_metrics
                    .get(parent_style as usize)
                    .copied()
                    .unwrap_or_default();
                let ascent = baseline.unwrap_or(height);
                let descent = height - ascent;
                let shift = shift_from_parent(vertical_align, ascent, descent, &parent);
                let baseline_offset = (parent.exact_baseline_offset + shift).round();
                self.add_box(
                    parent.aligned_subtree_root,
                    baseline_offset,
                    ascent,
                    descent,
                );
            }
        }
    }

    /// Positions independent aligned subtrees against each other and returns
    /// `(line_height, baseline, block_min_coord, block_max_coord, subtree_offsets)`.
    fn finish(
        &self,
        line_y: f64,
        invisible: bool,
        style_metrics: &[StyleMetrics],
    ) -> (f32, f32, f32, f32, Vec<(u32, f32)>) {
        let mut extents = if invisible {
            Extents::default().or_zero()
        } else {
            self.root.or_zero()
        };

        let subtrees = self.subtrees.current();
        let mut top_height = self.line_relative_top_height;
        let mut bottom_height = self.line_relative_bottom_height;
        if !invisible {
            for sub in &subtrees {
                let h = sub.line_box.height();
                match style_metrics
                    .get(sub.root as usize)
                    .map(|m| m.vertical_align)
                {
                    Some(VerticalAlign::Bottom) => bottom_height = bottom_height.max(h),
                    _ => top_height = top_height.max(h),
                }
            }
            let root_height = extents.over + extents.under;
            if top_height > root_height {
                extents.under += top_height - root_height;
            }
            let root_height = extents.over + extents.under;
            if bottom_height > root_height {
                extents.over += bottom_height - root_height;
            }
        }

        let mut offsets = Vec::new();
        for sub in &subtrees {
            let sub_ext = sub.line_box.or_zero();
            let offset = match style_metrics
                .get(sub.root as usize)
                .map(|m| m.vertical_align)
            {
                Some(VerticalAlign::Bottom) => sub_ext.under - extents.under,
                _ => extents.over - sub_ext.over,
            }
            .round();
            offsets.push((sub.root, offset));
        }

        let line_height = if invisible {
            0.0
        } else {
            extents.over + extents.under
        };
        let top = base::numerics::f32_from_f64(line_y.round());
        let baseline = top + extents.over;
        let bottom = (baseline + extents.under).round();
        (line_height, baseline, top, bottom, offsets)
    }
}

/// A line being tried (what Blink's `LineBreaker` keeps through one
/// `NextLine`): where it is in the items, what it has taken, and where it
/// may end.
struct LineTrial<'a> {
    args: &'a LineArgs<'a>,
    /// The first line's indent; none on the others.
    indent: f32,
    /// The room left beside the floats placed on the line.
    remaining_room: f32,
    /// How far the line's advance may go in that room.
    max_advance: f32,
    state: LineBuildState,
    /// The line as it was at the last line break opportunity it went past,
    /// and at the last place inside a word a line may end at when it has
    /// to: where it ends when what comes next doesn't fit.
    prev_boundary: Option<SavedBoundary>,
    emergency_boundary: Option<SavedBoundary>,
    /// The floats met, `(float_index, item_index)`: those placed beside
    /// the line, and those that go below it.
    beside_floats: Vec<(usize, usize)>,
    below_floats: Vec<(usize, usize)>,
    /// The item it is at, and the cluster of that item when not its first.
    item_idx: usize,
    cluster_start: Option<ClusterPosition>,
    /// The first cluster left stopped a stretch: it is taken on its own.
    on_its_own: bool,
    /// Whether plain clusters are taken a stretch at a time.
    stretches: bool,
    /// How many clusters were taken on their own.
    singly: &'a mut usize,
    /// Set when a cluster of a stretch ends about where the room does.
    #[cfg_attr(not(debug_assertions), expect(dead_code, reason = "set when checked"))]
    near_room: &'a mut bool,
}

/// How a line being tried ends before its items do.
enum LineEnd {
    /// At a place kept as the line went past it.
    At(SavedBoundary),
    /// After a forced break: where the next line starts, and the run and
    /// the brush of the break.
    Forced {
        token: InlineBreakToken,
        newline: (usize, u32),
    },
}

/// The text item a line is taking clusters of.
struct TextItem {
    /// Its clusters.
    start: ClusterPosition,
    end: ClusterPosition,
    style: u32,
    bidi_level: u8,
    spacing: RunSpacing,
}

impl LineTrial<'_> {
    /// How far the line's advance may go in `room`.
    #[inline]
    fn max_advance_for(&self, room: f32) -> f32 {
        if self.args.room.is_some() {
            room + BREAK_TOLERANCE - self.indent
        } else {
            f32::MAX
        }
    }

    /// On to the item after the one it is at.
    #[inline]
    fn next_item(&mut self) {
        self.item_idx = self.item_idx.saturating_add(1);
        self.cluster_start = None;
    }

    /// What comes next doesn't fit: the line ends at the last line break
    /// opportunity it went past, or with none at the last place inside a
    /// word; with neither it goes on, and overflows (Blink's
    /// `LineBreaker::HandleOverflow` rewinds to such a place).
    ///
    /// This is the one place it is said where such a line ends.
    #[inline]
    fn end_before_overflow(&mut self) -> ControlFlow<LineEnd> {
        match self
            .prev_boundary
            .take()
            .or_else(|| self.emergency_boundary.take())
        {
            Some(saved) => ControlFlow::Break(LineEnd::At(saved)),
            None => ControlFlow::Continue(()),
        }
    }

    /// A float (Blink's `LineBreaker::HandleFloat`): beside the line when
    /// it is to be placed and fits there, with no float before it gone
    /// below; below the line otherwise.
    #[inline]
    fn handle_float(&mut self, index: usize, bidi_level: u8) {
        if let Some(ft) = &self.args.floats
            && ft.places
            && !ft.placed[index]
        {
            let size = ft.widths[index].max(0.0);
            if self.below_floats.is_empty()
                && !ft.skipped.contains(&index)
                && self.state.advance + size <= self.remaining_room + BREAK_TOLERANCE
            {
                self.remaining_room -= size;
                self.max_advance = self.max_advance_for(self.remaining_room);
                self.beside_floats.push((index, self.item_idx));
            } else {
                self.below_floats.push((index, self.item_idx));
            }
        }
        self.state.slices.push(CommittedSlice::Float { bidi_level });
        self.next_item();
    }

    /// An inline element's edge, taken as `slice` (Blink's
    /// `LineBreaker::HandleOpenTag` and `HandleCloseTag`): a line ends
    /// before one that doesn't fit, if it has where to.
    #[inline]
    fn handle_edge(&mut self, slice: CommittedSlice) -> ControlFlow<LineEnd> {
        let CommittedSlice::Edge { width, .. } = slice else {
            return ControlFlow::Continue(());
        };
        let next_x = self.state.advance + width;
        if next_x > self.max_advance {
            self.end_before_overflow()?;
        }
        self.state.advance = next_x;
        self.state.slices.push(slice);
        self.next_item();
        ControlFlow::Continue(())
    }
}

/// Running state of the line currently being broken by [`InlineLayout::try_line`].
struct LineBuildState {
    advance: f32,
    wrap: WrapState,
    soft_hyphen_style: Option<u32>,
    slices: Vec<CommittedSlice>,
    tab_advances: Vec<(ClusterPosition, f32)>,
    box_metrics: LineBoxMetrics,
}

#[derive(Clone, Copy)]
struct SavedBoundary {
    next_token: InlineBreakToken,
    advance: f32,
    hyphen_advance: f32,
    soft_hyphen_style: Option<u32>,
    slices_len: usize,
    last_slice_cluster_end: Option<ClusterPosition>,
    tab_advances_len: usize,
    box_metrics: BoxMetricsSave,
}

impl LineBuildState {
    fn new(style_metrics: &[StyleMetrics]) -> Self {
        Self {
            advance: 0.0,
            wrap: WrapState::new(),
            soft_hyphen_style: None,
            slices: Vec::new(),
            tab_advances: Vec::new(),
            box_metrics: LineBoxMetrics::new(style_metrics),
        }
    }

    fn save(
        &mut self,
        next_token: InlineBreakToken,
        hyphen_advance: f32,
        soft_hyphen_style: Option<u32>,
    ) -> SavedBoundary {
        let last_slice_cluster_end = match self.slices.last() {
            Some(CommittedSlice::Text { cluster_range, .. }) => Some(cluster_range.end),
            _ => None,
        };
        SavedBoundary {
            next_token,
            advance: self.advance,
            hyphen_advance,
            soft_hyphen_style,
            slices_len: self.slices.len(),
            last_slice_cluster_end,
            tab_advances_len: self.tab_advances.len(),
            box_metrics: self.box_metrics.save(),
        }
    }

    fn restore(&mut self, saved: &SavedBoundary) {
        self.advance = saved.advance;
        self.slices.truncate(saved.slices_len);
        if let Some(end) = saved.last_slice_cluster_end
            && let Some(CommittedSlice::Text { cluster_range, .. }) = self.slices.last_mut()
        {
            cluster_range.end = end;
        }
        self.tab_advances.truncate(saved.tab_advances_len);
        self.box_metrics.restore(saved.box_metrics);
    }

    /// [`Self::append_text_cluster`] for each cluster of `range`, all in
    /// one style, which leave the line at `advance`.
    #[expect(clippy::too_many_arguments, reason = "cluster append state")]
    fn append_text_clusters(
        &mut self,
        run_index: usize,
        range: Range<ClusterPosition>,
        advance: f32,
        bidi_level: u8,
        style_index: u32,
        span_styles: &[SpanStyle],
        style_metrics: &[StyleMetrics],
        run_metrics: &[ScaledMetrics],
    ) {
        if range.is_empty() {
            return;
        }
        self.advance = advance;
        self.append_text_cluster(
            run_index,
            range.start,
            range.end,
            bidi_level,
            style_index,
            span_styles,
            style_metrics,
            run_metrics,
        );
    }

    #[expect(clippy::too_many_arguments, reason = "cluster append state")]
    fn append_text_cluster(
        &mut self,
        run_index: usize,
        at: ClusterPosition,
        next: ClusterPosition,
        bidi_level: u8,
        style_index: u32,
        span_styles: &[SpanStyle],
        style_metrics: &[StyleMetrics],
        run_metrics: &[ScaledMetrics],
    ) {
        self.box_metrics.add_text_style(
            run_index,
            style_index,
            span_styles,
            style_metrics,
            run_metrics,
        );
        // The text of one item goes on in its slice, through whatever runs
        // it is in: a slice is cut where the style or the level changes,
        // or something else comes between.
        if let Some(CommittedSlice::Text {
            style: last_style,
            cluster_range,
            bidi_level: last_level,
            ..
        }) = self.slices.last_mut()
            && *last_style == style_index
            && *last_level == bidi_level
            && cluster_range.end == at
        {
            cluster_range.end = next;
        } else {
            self.slices.push(CommittedSlice::Text {
                run_index,
                style: style_index,
                cluster_range: at..next,
                bidi_level,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use text::{
        AnalysisOptions, Attributes, BaseDirection, FamilyId, FontFamily, LineBreakRule,
        ShapeContext, ShapeInput, ShapeStyle,
    };

    use super::*;

    /// What a span of Ahem at `size` is measured with: its first available
    /// font's metrics.
    fn ahem_metrics(
        fonts: &mut FontContext,
        ahem: &[FamilyId],
        size: f32,
    ) -> Option<ScaledMetrics> {
        fonts
            .first_available_font(ahem, Attributes::default())
            .map(|font| text::selected_font_metrics(&font, size, &[]))
    }

    /// Each `(first byte, style)`, in order.
    fn styles_of(ranges: &[(usize, u32)]) -> TextStyles {
        let mut styles = TextStyles::default();
        for &(start, style) in ranges {
            styles.push(start, style);
        }
        styles
    }

    /// The text of `shaped`'s runs as items, cut where `styles` end.
    fn text_items(shaped: &ShapedText, styles: &TextStyles) -> Vec<PreparedItem> {
        let mut items = Vec::new();
        for run in 0..shaped.runs.len() {
            styles.push_run(&mut items, shaped, run);
        }
        items
    }

    /// Run `run` of `shaped` as a text item, all in the first style.
    fn text_item(shaped: &ShapedText, run: usize) -> PreparedItem {
        let mut items = Vec::new();
        TextStyles::default().push_run(&mut items, shaped, run);
        items.pop().unwrap()
    }

    /// Each text item's bytes, style, level and first run.
    fn texts(items: &[PreparedItem]) -> Vec<(Range<usize>, u32, u8, usize)> {
        items
            .iter()
            .filter_map(|item| match *item {
                PreparedItem::Text {
                    start,
                    end,
                    style,
                    bidi_level,
                    first_run,
                } => Some((start.byte()..end.byte(), style, bidi_level, first_run)),
                _ => None,
            })
            .collect()
    }

    /// A text is cut into items where its styles end, its levels change
    /// and other items are, and nowhere else: not where its fonts change.
    #[test]
    fn a_text_s_items_are_its_stretches_in_one_style_at_one_level() {
        let styles = styles_of(&[(0, 4), (3, 5), (3, 5), (7, 4), (9, 6)]);
        // A style given again goes on: four ranges.
        let ranges: Vec<_> = styles.ranges().iter().map(|r| (r.start, r.style)).collect();
        assert_eq!(ranges, [(0, 4), (3, 5), (7, 4), (9, 6)]);

        // One run in four styles: an item for each, in order.
        let one = build_ahem_layout(
            "aaaaaaaaaaaa",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        let shaped = &one.shaped;
        assert_eq!(shaped.runs.len(), 1);
        let items = text_items(shaped, &styles);
        assert_eq!(
            texts(&items),
            [
                (0..3, 4, 0, 0),
                (3..7, 5, 0, 0),
                (7..9, 4, 0, 0),
                (9..12, 6, 0, 0)
            ]
        );
        // Where each is cut is kept as the text gives a cluster's place:
        // giving it back is not a search.
        for item in &items {
            let PreparedItem::Text { start, end, .. } = *item else {
                unreachable!("a text item");
            };
            assert_eq!(shaped.index_and_searched_for_testing(start).1, None);
            assert_eq!(shaped.index_and_searched_for_testing(end).1, None);
        }
        // A text with no ranges is all in the first style, and one whose
        // first range starts late has that style before it.
        assert_eq!(
            texts(&text_items(shaped, &TextStyles::default())),
            [(0..12, 0, 0, 0)]
        );
        assert_eq!(
            texts(&text_items(shaped, &styles_of(&[(2, 7), (4, 8)]))),
            [(0..4, 7, 0, 0), (4..12, 8, 0, 0)]
        );
        // Two ranges that start at one byte: the first has no character.
        assert_eq!(
            texts(&text_items(shaped, &styles_of(&[(0, 1), (5, 2), (5, 3)]))),
            [(0..5, 1, 0, 0), (5..12, 3, 0, 0)]
        );

        // Five runs in one style are one item, from the first run on; cut
        // by a style in the middle of the third, they are two.
        let words = sized("ab cd ef", |ch| ch != ' ', (0.0, 0.0), test_span(10.0));
        let shaped = &words.shaped;
        assert_eq!(shaped.runs.len(), 5);
        assert_eq!(texts(&words.items), [(0..8, 0, 0, 0)]);
        assert_eq!(
            texts(&text_items(shaped, &styles_of(&[(0, 0), (4, 1)]))),
            [(0..4, 0, 0, 0), (4..8, 1, 0, 2)]
        );
        // A style that ends where a run does: the next item starts with
        // the next run.
        assert_eq!(
            texts(&text_items(shaped, &styles_of(&[(0, 0), (3, 1)]))),
            [(0..3, 0, 0, 0), (3..8, 1, 0, 2)]
        );
        // Another item between two runs: the text after it is its own
        // item, in the same style.
        let mut items = Vec::new();
        let none = TextStyles::default();
        none.push_run(&mut items, shaped, 0);
        none.push_run(&mut items, shaped, 1);
        items.push(PreparedItem::Float {
            index: 0,
            bidi_level: 0,
        });
        none.push_run(&mut items, shaped, 2);
        none.push_run(&mut items, shaped, 3);
        assert_eq!(texts(&items), [(0..3, 0, 0, 0), (3..6, 0, 0, 2)]);
        assert_eq!(items.len(), 3);
        // A run the text doesn't have adds nothing.
        none.push_run(&mut items, shaped, 5);
        assert_eq!(items.len(), 3);
        // An item goes on only into the text right after it.
        let mut items = Vec::new();
        none.push_run(&mut items, shaped, 0);
        none.push_run(&mut items, shaped, 2);
        assert_eq!(texts(&items), [(0..2, 0, 0, 0), (3..5, 0, 0, 2)]);

        // Runs at other levels are other items, in one style too: Latin,
        // Hebrew and Latin from the left.
        let mixed = build_ahem_layout(
            "ab \u{05D0}\u{05D1} cd",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        let levels: Vec<u8> = texts(&mixed.items).iter().map(|item| item.2).collect();
        assert_eq!(levels, [0, 1, 0]);
        let bytes: Vec<Range<usize>> = texts(&mixed.items).into_iter().map(|item| item.0).collect();
        assert_eq!(bytes, [0..3, 3..7, 7..10]);
    }

    /// How many clusters the first line of `layout` in `room` takes on
    /// their own, with stretches of plain ones taken at once and without,
    /// and where the line ends.
    fn singly(layout: &InlineLayout, room: Option<f32>) -> (usize, usize, InlineBreakToken) {
        let args = LineArgs {
            line_x: 0.0,
            line_y: 0.0,
            room,
            indent: 0.0,
            floats: None,
        };
        let (mut at_once, mut each) = (0, 0);
        let line = layout
            .try_line_by(
                InlineBreakToken::start(),
                &args,
                true,
                &mut at_once,
                &mut false,
            )
            .unwrap();
        let other = layout
            .try_line_by(
                InlineBreakToken::start(),
                &args,
                false,
                &mut each,
                &mut false,
            )
            .unwrap();
        assert_eq!(line, other);
        (at_once, each, line.end_token)
    }

    /// Ordinary text is broken a stretch at a time: no cluster is taken on
    /// its own but a tab, a soft hyphen, a forced break, and what follows
    /// once a line overflows with no opportunity behind it.
    #[test]
    fn plain_clusters_of_a_line_are_taken_at_once() {
        let ahem = |text: &str, span: SpanStyle| {
            build_ahem_layout(
                text,
                10.0,
                span,
                LineBreakRule::Normal,
                BaseDirection::Ltr,
                false,
            )
        };
        let end = |layout: &InlineLayout, room| {
            let (at_once, each, token) = singly(layout, room);
            let cluster = token
                .cluster_index
                .map(|at| layout.shaped.index_for_testing(at));
            (at_once, each, cluster)
        };

        // "aaa bbb" and the space that hangs fit in 75px; "c" doesn't. A
        // cluster at a time, that is the eight on the line and the one that
        // doesn't fit.
        let words = ahem("aaa bbb ccc ddd", test_span(10.0));
        assert_eq!(end(&words, Some(75.0)), (0, 9, Some(8)));
        // All of it, in room for it.
        assert_eq!(end(&words, None), (0, 15, None));
        assert_eq!(end(&words, Some(150.0)), (0, 15, None));
        // Exactly "aaa": the space hangs, the line ends before "bbb". And
        // with the third letter ending where the line's room does.
        assert_eq!(end(&words, Some(30.0)), (0, 5, Some(4)));
        assert_eq!(end(&words, Some(30.0 - BREAK_TOLERANCE)), (0, 5, Some(4)));

        // A tab, a soft hyphen and a forced break are taken on their own,
        // and the stretches between them at once.
        assert_eq!(end(&ahem("aa\tbb cc", test_span(10.0)), None).0, 1);
        assert_eq!(end(&ahem("aa\u{AD}bb cc", test_span(10.0)), None).0, 1);
        assert_eq!(
            end(&ahem("aa bb\ncc", test_span(10.0)), None),
            (1, 6, Some(6))
        );
        // After a soft hyphen that leaves a hyphen to remember, so is the
        // cluster after it.
        let hyphens = SpanStyle {
            soft_hyphens: SoftHyphens::Hyphen(10.0),
            ..test_span(10.0)
        };
        assert_eq!(end(&ahem("aa\u{AD}bb cc", hyphens), None).0, 2);

        // A word wider than the line, with no opportunity before it: the
        // line overflows to the next one, a cluster at a time.
        let long = ahem("aaaaaaaaaa bb", test_span(10.0));
        assert_eq!(end(&long, Some(35.0)), (12, 12, Some(11)));
        // With one before it, the line ends there, and the word is left.
        let after = ahem("a aaaaaaaaaa bb", test_span(10.0));
        assert_eq!(end(&after, Some(35.0)), (0, 4, Some(2)));

        // Text that doesn't wrap is taken at once too, after its first
        // cluster (a line may end before that one, after text that wraps):
        // nowhere in it a line ends, in whatever room.
        let nowrap = SpanStyle {
            wrap: false,
            ..test_span(10.0)
        };
        assert_eq!(end(&ahem("aaa bbb", nowrap.clone()), None), (1, 7, None));
        assert_eq!(end(&ahem("aaa bbb", nowrap), Some(35.0)), (1, 7, None));

        // A space that `break-spaces` keeps takes room: it fits in 45px and
        // the line ends after it; in 35px it doesn't, and with nowhere to
        // end before it the line overflows to the first place after it, a
        // cluster at a time.
        let break_spaces = SpanStyle {
            break_spaces: true,
            ..test_span(10.0)
        };
        let spaces = ahem("aaa bbb", break_spaces.clone());
        assert_eq!(end(&spaces, None), (0, 7, None));
        assert_eq!(end(&spaces, Some(45.0)), (0, 5, Some(4)));
        assert_eq!(end(&spaces, Some(35.0)), (5, 5, Some(4)));
        // And a line may start after it where none starts after an
        // ordinary space: before a closing bracket.
        assert_eq!(
            end(&ahem("aa )b", break_spaces.clone()), Some(35.0)),
            (0, 4, Some(3))
        );
        assert_eq!(
            end(&ahem("aa )b", test_span(10.0)), Some(35.0)),
            (5, 5, None)
        );

        // `overflow-wrap` ends a line inside a word that doesn't fit, when
        // there is no opportunity before it; with one, there.
        for overflow_wrap in [OverflowWrap::Anywhere, OverflowWrap::BreakWord] {
            let breaks_words = SpanStyle {
                overflow_wrap,
                ..test_span(10.0)
            };
            assert_eq!(
                end(&ahem("aaaaaa", breaks_words.clone()), Some(35.0)),
                (0, 4, Some(3))
            );
            assert_eq!(
                end(&ahem("a aaaaaa", breaks_words.clone()), Some(35.0)),
                (0, 4, Some(2))
            );
            // Nor inside a grapheme cluster: a Devanagari conjunct of three
            // clusters in Ahem. With a letter before it, the line ends
            // before the conjunct; alone, it overflows.
            let conjunct = "\u{0928}\u{094D}\u{0926}\u{0940}";
            assert_eq!(
                end(
                    &ahem(&format!("a{conjunct}"), breaks_words.clone()),
                    Some(25.0)
                ),
                (0, 3, Some(1))
            );
            assert_eq!(
                end(&ahem(conjunct, breaks_words.clone()), Some(15.0)),
                (3, 3, None)
            );
            // Not before the line's first cluster, however narrow the line:
            // that one overflows, a cluster at a time.
            assert_eq!(
                end(&ahem("aaaa", breaks_words.clone()), Some(5.0)),
                (2, 2, Some(1))
            );
        }
    }

    /// One run of Ahem at 10px in two styles: `first` to byte `at`, then
    /// `second`.
    fn two_styles(text: &str, first: SpanStyle, second: SpanStyle, at: usize) -> InlineLayout {
        let mut fonts = FontContext::new_test_fonts();
        let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
        let shape_style = ShapeStyle::new(&ahem, 10.0);
        let shaped = ShapeContext::new().shape(
            &mut fonts,
            &ShapeInput::single(text, &shape_style, AnalysisOptions::default()),
        );
        assert_eq!(shaped.runs.len(), 1);
        let items = text_items(&shaped, &styles_of(&[(0, 0), (at, 1)]));
        let metrics = [
            ahem_metrics(&mut fonts, &ahem, first.font_size),
            ahem_metrics(&mut fonts, &ahem, second.font_size),
        ];
        InlineLayout::new(
            &mut fonts,
            text.to_owned(),
            shaped,
            vec![first, second],
            metrics.to_vec(),
            items,
            false,
        )
    }

    /// The cluster the first line of `layout` in `room` ends before.
    fn end_of(layout: &InlineLayout, room: f32) -> Option<usize> {
        singly(layout, Some(room))
            .2
            .cluster_index
            .map(|at| layout.shaped.index_for_testing(at))
    }

    /// Text that doesn't wrap is taken a stretch at a time too: none of the
    /// text's opportunities in it ends a line, no space of it hangs, and a
    /// line it doesn't fit ends where it could before it. Where it meets
    /// text that wraps, a cluster is taken on its own: a line may end
    /// before the first that doesn't wrap, and not before the first that
    /// does.
    #[test]
    fn text_that_does_not_wrap_is_taken_at_once() {
        let nowrap = SpanStyle {
            wrap: false,
            ..test_span(10.0)
        };
        let end = |text: &str, first: &SpanStyle, second: &SpanStyle, at: usize, room: f32| {
            let layout = two_styles(text, first.clone(), second.clone(), at);
            (singly(&layout, Some(room)).0, end_of(&layout, room))
        };
        let wraps = test_span(10.0);
        // "aa bb cc" fits after "a ", in just the room for it too: the
        // line ends with the text.
        assert_eq!(end("a aa bb cc", &wraps, &nowrap, 2, 105.0), (1, None));
        assert_eq!(
            end("a aa bb cc", &wraps, &nowrap, 2, 100.0 - BREAK_TOLERANCE),
            (1, None)
        );
        // It doesn't in 95px, nor "aa bb" in 65px: the line ends before
        // all of it, at none of its spaces.
        assert_eq!(end("a aa bb cc", &wraps, &nowrap, 2, 95.0), (1, Some(2)));
        assert_eq!(end("a aa bb cc", &wraps, &nowrap, 2, 65.0), (1, Some(2)));
        // With nowhere to end before it, the line goes on past its room.
        assert_eq!(end("aaa bb cc", &nowrap, &nowrap, 2, 35.0), (1, None));
        // Its space takes room at the end of a line as its letters do:
        // "a bb" fits in 45px, the space after doesn't.
        assert_eq!(end("a bb ", &wraps, &nowrap, 2, 45.0), (1, Some(2)));
        assert_eq!(end("a bb ", &wraps, &wraps, 2, 45.0), (0, None));
        // No line ends before the first cluster that wraps after one that
        // doesn't, whatever the text has there: "bbbb" overflows.
        // (With nowhere to end, the rest of it goes a cluster at a time.)
        assert_eq!(end("aa bbbb", &nowrap, &wraps, 3, 45.0), (5, None));
        // Nor inside a word of it, where `overflow-wrap` would have one.
        let breaks_words = SpanStyle {
            overflow_wrap: OverflowWrap::BreakWord,
            ..nowrap.clone()
        };
        assert_eq!(
            end("aaaaaa", &breaks_words, &breaks_words, 3, 35.0),
            (1, None)
        );

        // Measured, it is all one piece, its spaces too.
        let layout = two_styles("a aa bb ", wraps.clone(), nowrap.clone(), 2);
        let (mut at_once, mut each) = (0, 0);
        let widths = layout.content_widths_by(0.0, true, &mut at_once);
        assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
        assert_eq!((widths, at_once, each), ((60.0, 80.0), 1, 8));
    }

    /// A stretch that fits leaves the line the places it could end at: the
    /// last opportunity, and the last place inside a word after it. What
    /// follows, in a style that doesn't wrap, ends the line there when it
    /// doesn't fit.
    #[test]
    fn a_stretch_that_fits_leaves_where_the_line_could_end() {
        let nowrap = SpanStyle {
            wrap: false,
            ..test_span(10.0)
        };
        let breaks_words = SpanStyle {
            overflow_wrap: OverflowWrap::BreakWord,
            ..test_span(10.0)
        };
        let end = |text: &str, first: SpanStyle, at: usize, room: f32| {
            let layout = two_styles(text, first, nowrap.clone(), at);
            let (at_once, _, token) = singly(&layout, Some(room));
            let cluster = token
                .cluster_index
                .map(|at| layout.shaped.index_for_testing(at));
            (at_once, cluster)
        };
        // "aaaa" fits, "bbbb" after it doesn't: the line ends inside "aaaa",
        // before its last letter. The first `b` is taken on its own.
        assert_eq!(end("aaaabbbb", breaks_words.clone(), 4, 55.0), (1, Some(3)));
        // With an opportunity before, there: after "a ".
        assert_eq!(end("a aabbbb", breaks_words.clone(), 4, 55.0), (1, Some(2)));
        assert_eq!(end("a aabbbb", test_span(10.0), 4, 55.0), (1, Some(2)));
        // An opportunity after a place inside a word: at the opportunity.
        assert_eq!(
            end("aaa abbbb", breaks_words.clone(), 5, 65.0),
            (1, Some(4))
        );
        // Without `overflow-wrap`, and no opportunity, nowhere.
        assert_eq!(end("aaaabbbb", test_span(10.0), 4, 55.0), (1, None));
        // A word that goes on in a style with `overflow-wrap` and doesn't
        // fit: the line ends at the opportunity before the word, not
        // inside it.
        let (at_once, _, token) = singly(
            &two_styles("a aaaaaa", test_span(10.0), breaks_words.clone(), 4),
            Some(55.0),
        );
        assert_eq!((at_once, token.cluster_index.is_some()), (0, true));
        assert_eq!(
            end_of(
                &two_styles("a aaaaaa", test_span(10.0), breaks_words.clone(), 4),
                55.0
            ),
            Some(2)
        );
        // And a word that started in such a style: inside it, where that
        // style ended it could.
        let layout = two_styles("aaaaaaa", breaks_words.clone(), test_span(10.0), 3);
        assert_eq!(singly(&layout, Some(35.0)).0, 0);
        assert_eq!(end_of(&layout, 35.0), Some(2));
        // After a space `break-spaces` keeps at the stretch's end, a line
        // may start with what follows.
        let break_spaces = SpanStyle {
            break_spaces: true,
            ..test_span(10.0)
        };
        assert_eq!(end("aa )bbb", break_spaces.clone(), 3, 45.0), (1, Some(3)));
        assert_eq!(end("aa )bbb", test_span(10.0), 3, 45.0), (1, None));
    }

    /// A stretch ends where its style does, in the middle of a run too:
    /// what follows in a style that doesn't wrap has no opportunities.
    #[test]
    fn a_stretch_of_plain_clusters_ends_with_its_style() {
        let nowrap = SpanStyle {
            wrap: false,
            ..test_span(10.0)
        };
        let layout = two_styles("aaa bbb ccc", test_span(10.0), nowrap, 4);
        // "aaa bbb " fits in 80px and "c" doesn't: the line ends before
        // "bbb", the only opportunity. Each style's clusters are taken at
        // once, but for the first that doesn't wrap, which the line may
        // end before.
        let (at_once, each, token) = singly(&layout, Some(80.0));
        assert_eq!((at_once, each), (1, 9));
        assert_eq!(
            token
                .cluster_index
                .map(|at| layout.shaped.index_for_testing(at)),
            Some(4)
        );
        let (mut at_once, mut each) = (0, 0);
        let widths = layout.content_widths_by(0.0, true, &mut at_once);
        assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
        assert_eq!((widths, at_once, each), ((70.0, 110.0), 1, 11));
    }

    /// Before a cluster a line may end at an opportunity of the text or
    /// after a space `break-spaces` keeps, and inside a word where the
    /// style has it; not inside a grapheme cluster, nor after a cluster
    /// that doesn't wrap.
    #[test]
    fn a_line_may_end_before_a_cluster_by_one_set_of_rules() {
        let mut wrap = WrapState::new();
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(wrap.before_cluster(true, false, true), EndBefore::InWord);
        wrap.after_cluster(false, SoftHyphens::Break);
        // Inside a grapheme cluster, whatever the text says.
        assert_eq!(wrap.before_cluster(false, true, true), EndBefore::No);
        wrap.after_cluster(false, SoftHyphens::Break);

        // After a cluster that doesn't wrap, and no further.
        assert_eq!(
            wrap.before_cluster(true, true, false),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(wrap.before_cluster(true, true, true), EndBefore::No);
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );

        // After a space `break-spaces` keeps, once, and not inside a
        // grapheme cluster.
        wrap.after_cluster(true, SoftHyphens::Break);
        assert_eq!(
            wrap.before_cluster(true, false, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(wrap.before_cluster(true, false, true), EndBefore::InWord);
        wrap.after_cluster(true, SoftHyphens::Break);
        assert_eq!(wrap.before_cluster(false, false, true), EndBefore::No);
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(wrap.before_cluster(true, false, true), EndBefore::InWord);

        // A soft hyphen has its say over the opportunity after it, and
        // over that one only.
        wrap.after_cluster(false, SoftHyphens::Hyphen(5.0));
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Hyphen(5.0))
        );
        wrap.after_cluster(false, SoftHyphens::NoBreak);
        assert_eq!(wrap.before_cluster(true, true, true), EndBefore::InWord);
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
    }

    /// An atomic inline's opportunities are its own: no soft hyphen before
    /// it has a say, there or after.
    #[test]
    fn a_line_may_end_before_an_atomic_inline_by_the_same_rules() {
        let mut wrap = WrapState::new();
        assert!(wrap.before_atomic(true, true));
        // The text starts with it: nowhere a line ends.
        assert!(!wrap.before_atomic(false, true));
        // After one that doesn't wrap, and no further.
        assert!(wrap.before_atomic(true, false));
        assert!(!wrap.before_atomic(true, true));
        assert!(wrap.before_atomic(true, true));

        // After a space `break-spaces` keeps, once.
        wrap.after_cluster(true, SoftHyphens::Break);
        assert!(wrap.before_atomic(false, true));
        assert!(!wrap.before_atomic(false, true));

        // A soft hyphen has no say, before it or after.
        wrap.after_cluster(false, SoftHyphens::NoBreak);
        assert!(wrap.before_atomic(true, true));
        wrap.after_cluster(false, SoftHyphens::Hyphen(5.0));
        assert!(wrap.before_atomic(true, true));
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
    }

    /// An open tag takes the opportunity before what follows it: a line
    /// ends before the tag, and not between it and that content.
    #[test]
    fn an_open_tag_takes_the_opportunity_before_what_follows_it() {
        // No opportunity after it: nothing is taken.
        let mut wrap = WrapState::new();
        assert_eq!(wrap.before_open_tag(|_| false), None);
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );

        // One after it: a line may end before the tag, with what the soft
        // hyphen before it does there, and not before what follows.
        wrap.after_cluster(false, SoftHyphens::Hyphen(5.0));
        assert_eq!(
            wrap.before_open_tag(|_| true),
            Some(SoftHyphens::Hyphen(5.0))
        );
        // A tag right after it finds the opportunity taken, and doesn't ask.
        assert_eq!(wrap.before_open_tag(|_| panic!("asked again")), None);
        assert_eq!(wrap.before_cluster(true, true, true), EndBefore::No);
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(
            wrap.before_cluster(true, true, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
        // An atomic inline is held as a cluster is.
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(wrap.before_open_tag(|_| true), Some(SoftHyphens::Break));
        assert!(!wrap.before_atomic(true, true));
        assert!(wrap.before_atomic(true, true));

        // What follows is asked about with the space before the tag, which
        // is still the space before that content.
        wrap.after_cluster(true, SoftHyphens::Break);
        let mut asked = None;
        assert_eq!(
            wrap.before_open_tag(|after_space| {
                asked = Some(after_space);
                false
            }),
            None
        );
        assert_eq!(asked, Some(true));
        assert_eq!(
            wrap.before_cluster(true, false, true),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(
            wrap.before_open_tag(|after_space| {
                asked = Some(after_space);
                false
            }),
            None
        );
        assert_eq!(asked, Some(false));

        // After a cluster that doesn't wrap no line ends before the tag,
        // and none between it and what follows.
        let mut wrap = WrapState::new();
        assert_eq!(
            wrap.before_cluster(true, true, false),
            EndBefore::Opportunity(SoftHyphens::Break)
        );
        wrap.after_cluster(false, SoftHyphens::Break);
        assert_eq!(wrap.before_open_tag(|_| true), None);
        assert_eq!(wrap.before_open_tag(|_| panic!("asked again")), None);
    }

    /// Lines as short as they can be end inside a word only under
    /// `overflow-wrap: anywhere`.
    #[test]
    fn the_narrowest_lines_end_inside_a_word_only_where_anywhere() {
        let hyphen = SoftHyphens::Hyphen(5.0);
        assert_eq!(
            EndBefore::Opportunity(hyphen).at_the_narrowest(false),
            Some(hyphen)
        );
        assert_eq!(
            EndBefore::Opportunity(hyphen).at_the_narrowest(true),
            Some(hyphen)
        );
        assert_eq!(EndBefore::InWord.at_the_narrowest(false), None);
        assert_eq!(
            EndBefore::InWord.at_the_narrowest(true),
            Some(SoftHyphens::Break)
        );
        assert_eq!(EndBefore::No.at_the_narrowest(false), None);
        assert_eq!(EndBefore::No.at_the_narrowest(true), None);
    }

    /// And measured a stretch at a time, to the same widths.
    #[test]
    fn plain_clusters_are_measured_at_once() {
        let widths = |text: &str, span: SpanStyle| {
            let layout = build_ahem_layout(
                text,
                10.0,
                span,
                LineBreakRule::Normal,
                BaseDirection::Ltr,
                false,
            );
            let (mut at_once, mut each) = (0, 0);
            let widths = layout.content_widths_by(0.0, true, &mut at_once);
            assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
            (widths, at_once, each)
        };
        // The widest word, and all of it (a space at the end hangs only
        // when there is no room for it).
        assert_eq!(
            widths("aaa bbbbb cc ", test_span(10.0)),
            ((50.0, 130.0), 0, 13)
        );
        assert_eq!(
            widths("aa\tbbb\nc d", test_span(10.0)),
            ((30.0, 60.0), 2, 10)
        );
        let nowrap = SpanStyle {
            wrap: false,
            ..test_span(10.0)
        };
        assert_eq!(widths("aaa bbbbb", nowrap), ((90.0, 90.0), 1, 9));
        // Every letter is a place to break with `overflow-wrap: anywhere`,
        // none more with `break-word`.
        let anywhere = SpanStyle {
            overflow_wrap: OverflowWrap::Anywhere,
            ..test_span(10.0)
        };
        assert_eq!(widths("aaa bbbbb", anywhere.clone()), ((10.0, 90.0), 0, 9));
        // But not inside a grapheme cluster: a Devanagari conjunct of three
        // clusters in Ahem.
        assert_eq!(
            widths("a\u{0928}\u{094D}\u{0926}\u{0940}", anywhere),
            ((40.0, 50.0), 0, 4)
        );
        let break_word = SpanStyle {
            overflow_wrap: OverflowWrap::BreakWord,
            ..test_span(10.0)
        };
        assert_eq!(widths("aaa bbbbb", break_word), ((50.0, 90.0), 0, 9));
        // A space `break-spaces` keeps is part of its line, and a line may
        // start after it, before a closing bracket too.
        let break_spaces = SpanStyle {
            break_spaces: true,
            ..test_span(10.0)
        };
        assert_eq!(
            widths("aaa bb ", break_spaces.clone()),
            ((40.0, 70.0), 0, 7)
        );
        assert_eq!(
            widths("aa )bbbb", break_spaces.clone()),
            ((50.0, 80.0), 0, 8)
        );
        assert_eq!(widths("aa )bbbb", test_span(10.0)), ((80.0, 80.0), 0, 8));

        // Spaces hang at the end of a line in the block's direction only:
        // Latin words in a block from the right keep theirs.
        let from_right = build_ahem_layout(
            "aaa bbbbb cc",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Rtl,
            false,
        );
        assert!(from_right.shaped.runs.iter().all(|run| run.bidi_level == 2));
        let widths = from_right.content_widths_by(0.0, true, &mut 0);
        assert_eq!(widths, from_right.content_widths_by(0.0, false, &mut 0));
        assert_eq!(widths, (60.0, 120.0));

        // Spaces that hang are the ones a line ends with, whichever
        // stretch each is of: here a style ends between two.
        let between = two_styles("a  b", test_span(10.0), test_span(10.0), 2);
        let widths = between.content_widths_by(0.0, true, &mut 0);
        assert_eq!(widths, between.content_widths_by(0.0, false, &mut 0));
        assert_eq!(widths, (10.0, 40.0));
    }

    /// Ahem shaped at 20px where `big` says, with the letter and word
    /// spacing of `spaced`, and at 10px elsewhere: a run for each stretch
    /// of a size. All one item in one style, `span`, when nothing is
    /// spaced; a style's spacing is all its text's, so with one the
    /// stretches of each size are in a style of their own, and each an
    /// item.
    fn sized(
        text: &str,
        big: impl Fn(char) -> bool,
        spaced: (f32, f32),
        span: SpanStyle,
    ) -> InlineLayout {
        let mut fonts = FontContext::new_test_fonts();
        let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
        let shape_styles = [
            ShapeStyle::new(&ahem, 10.0),
            ShapeStyle {
                letter_spacing: spaced.0,
                word_spacing: spaced.1,
                ..ShapeStyle::new(&ahem, 20.0)
            },
        ];
        let mut sizes = TextStyles::default();
        for (byte, ch) in text.char_indices() {
            sizes.push(byte, u32::from(big(ch)));
        }
        let shaped = ShapeContext::new().shape(
            &mut fonts,
            &ShapeInput {
                text,
                styles: &shape_styles,
                style_ranges: sizes.ranges(),
                out_of_flow_boxes: &[],
                scale: 1.0,
                analysis: AnalysisOptions::default(),
                produce_unsafe_to_concat: false,
            },
        );
        let mut styles = TextStyles::default();
        if spaced != (0.0, 0.0) {
            for (byte, ch) in text.char_indices() {
                styles.push(byte, u32::from(big(ch)));
            }
        }
        let items = text_items(&shaped, &styles);
        let metrics = ahem_metrics(&mut fonts, &ahem, span.font_size);
        InlineLayout::new(
            &mut fonts,
            text.to_owned(),
            shaped,
            vec![span.clone(), span],
            vec![metrics, metrics],
            items,
            false,
        )
    }

    /// The text of each line of `layout` broken in `room`.
    fn lines_of(layout: &mut InlineLayout, room: f32) -> Vec<Range<usize>> {
        break_all(layout, Some(room), 0.0, TextAlign::Start);
        layout
            .lines()
            .iter()
            .map(|line| line.text_range.clone())
            .collect()
    }

    /// A stretch is of every run of its item: a line of several is taken at
    /// once, and ends in whichever its room does.
    #[test]
    fn a_stretch_goes_on_through_the_runs_of_its_item() {
        let end = |layout: &InlineLayout, room| {
            let (at_once, each, token) = singly(layout, room);
            let cluster = token
                .cluster_index
                .map(|at| layout.shaped.index_for_testing(at));
            (at_once, each, token.item_index, cluster)
        };
        // The words at 20px and the spaces at 10px: five runs, one item.
        let mut words = sized("ab cd ef", |ch| ch != ' ', (0.0, 0.0), test_span(10.0));
        assert_eq!(words.shaped.runs.len(), 5);
        assert_eq!(words.items.len(), 1);
        assert_eq!(end(&words, None), (0, 8, 1, None));
        assert_eq!(end(&words, Some(140.0)), (0, 8, 1, None));
        // "ab " comes to 50 and `c` to 70; `d` ends past 75. The line ends
        // before "cd", the third run's first cluster.
        assert_eq!(end(&words, Some(75.0)), (0, 5, 0, Some(3)));
        // Before "ef", past a space that hangs and is a run of its own.
        assert_eq!(end(&words, Some(95.0)), (0, 7, 0, Some(6)));
        assert_eq!(end(&words, Some(139.0)), (0, 8, 0, Some(6)));
        // The lines after the first start inside the item, at a run's
        // first cluster.
        assert_eq!(lines_of(&mut words, 75.0), [0..3, 3..6, 6..8]);
        assert_eq!(lines_of(&mut words, 95.0), [0..6, 6..8]);
        assert_eq!(lines_of(&mut words, 45.0), [0..3, 3..6, 6..8]);
        assert_eq!(lines_of(&mut words, 140.0), vec![0..8]);

        // Inside a word of three runs, where `overflow-wrap` lets it: in
        // the second run, and at the third's first cluster.
        let breaks_words = SpanStyle {
            overflow_wrap: OverflowWrap::Anywhere,
            ..test_span(10.0)
        };
        let mut word = sized("abcdef", |ch| "cd".contains(ch), (0.0, 0.0), breaks_words);
        assert_eq!((word.shaped.runs.len(), word.items.len()), (3, 1));
        assert_eq!(end(&word, Some(45.0)), (0, 4, 0, Some(3)));
        assert_eq!(end(&word, Some(65.0)), (0, 5, 0, Some(4)));
        assert_eq!(end(&word, Some(25.0)), (0, 3, 0, Some(2)));
        assert_eq!(lines_of(&mut word, 45.0), [0..3, 3..6]);
        assert_eq!(lines_of(&mut word, 25.0), [0..2, 2..3, 3..4, 4..6]);

        // A tab in a later run: the stretch stops at it, and the one
        // after it starts there.
        let mut tabbed = sized("ab CD\tef GH", |ch| ch.is_ascii_uppercase(), (0.0, 0.0), {
            test_span(10.0)
        });
        assert_eq!((tabbed.shaped.runs.len(), tabbed.items.len()), (4, 1));
        assert_eq!(end(&tabbed, None), (1, 11, 1, None));
        assert_eq!(end(&tabbed, Some(125.0)), (1, 10, 0, Some(9)));
        assert_eq!(lines_of(&mut tabbed, 125.0), [0..9, 9..11]);

        // The item's text on a line is one run of it, through the shaped
        // runs it is in: the first line of the words is of four, and as
        // wide as they come to.
        break_all(&mut words, Some(95.0), 0.0, TextAlign::Start);
        let runs: Vec<Vec<usize>> = words.lines()[0]
            .items
            .iter()
            .filter_map(|item| match item {
                LaidOutItem::GlyphRun(run) => Some(
                    words
                        .shaped
                        .run_parts(&run.span.cluster_range)
                        .map(|(run, _)| run)
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(runs, [[0, 1, 2, 3]]);
        assert_eq!(glyph_runs(&words), [(0, 0..6, 0.0, 100.0)]);

        // Items with spacing go a cluster at a time, and no stretch goes
        // on into one or out of one.
        for spaced in [(2.0, 0.0), (0.0, 2.0)] {
            let mut spaced = sized("ab cd ef", |ch| ch != ' ', spaced, test_span(10.0));
            assert_eq!(spaced.items.len(), 5);
            let (at_once, each, _) = singly(&spaced, None);
            assert_eq!((at_once, each), (6, 8));
            assert_eq!(lines_of(&mut spaced, 75.0).len(), 3);
        }
    }

    /// Each glyph run of the first line of `layout`: its brush, the bytes
    /// of its clusters, where it starts and what it comes to.
    fn glyph_runs(layout: &InlineLayout) -> Vec<(u32, Range<usize>, f32, f32)> {
        layout.lines()[0]
            .items
            .iter()
            .filter_map(|item| match item {
                LaidOutItem::GlyphRun(run) => Some((
                    run.brush,
                    run.span.text_range(&layout.shaped).unwrap(),
                    run.offset,
                    run.advance,
                )),
                _ => None,
            })
            .collect()
    }

    /// The clusters of a run a line takes are a slice for each item they
    /// are of, so each style's are laid out as its own, in its brush; from
    /// the right, the later style's first.
    #[test]
    fn a_line_s_text_is_laid_out_an_item_at_a_time() {
        let second = SpanStyle {
            brush: 7,
            ..test_span(10.0)
        };
        let mut layout = two_styles("aaa bbb", test_span(10.0), second.clone(), 4);
        break_all(&mut layout, None, 0.0, TextAlign::Start);
        assert_eq!(
            glyph_runs(&layout),
            [(0, 0..4, 0.0, 40.0), (7, 4..7, 40.0, 30.0)]
        );
        // On two lines, the second style's is the second line's.
        break_all(&mut layout, Some(45.0), 0.0, TextAlign::Start);
        assert_eq!(layout.line_count(), 2);
        assert_eq!(glyph_runs(&layout), [(0, 0..4, 0.0, 40.0)]);

        // Four Hebrew letters, a run from the right, the last two in the
        // second style: those are laid out first.
        let hebrew = "\u{05D0}\u{05D1}\u{05D2}\u{05D3}";
        let mut layout = two_styles(hebrew, test_span(10.0), second, 4);
        assert_eq!(layout.shaped.runs[0].bidi_level, 1);
        break_all(&mut layout, None, 0.0, TextAlign::Start);
        let runs = glyph_runs(&layout);
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].0, runs[0].1.clone()), (7, 4..8));
        assert_eq!((runs[1].0, runs[1].1.clone()), (0, 0..4));
        assert_eq!(runs[0].2, 0.0);
        assert_eq!(runs[1].2, runs[0].3);
        assert!(runs[0].3 > 0.0 && runs[1].3 > 0.0);
    }

    /// Whether a space at a line's end hangs is its own style's to say.
    #[test]
    fn a_space_at_a_line_s_end_hangs_by_its_own_style() {
        let break_spaces = SpanStyle {
            break_spaces: true,
            ..test_span(10.0)
        };
        let hanging = |first: SpanStyle, second: SpanStyle| {
            let mut layout = two_styles("aa ", first, second, 2);
            break_all(&mut layout, Some(20.0), 0.0, TextAlign::Start);
            assert_eq!(layout.line_count(), 1);
            layout.lines()[0].metrics.hanging_advance
        };
        // The space is past the room, in a style that lets it hang, after
        // text in one that doesn't; and the other way around it doesn't
        // hang (it is past the room with nowhere to end the line before
        // it).
        let hangs = hanging(break_spaces.clone(), test_span(10.0));
        assert!((hangs - 10.0).abs() <= 2.0 * BREAK_TOLERANCE, "{hangs}");
        assert_eq!(hanging(test_span(10.0), break_spaces), 0.0);
    }

    /// What measures a text reads the stretches breaking its lines does,
    /// through the runs that follow too.
    #[test]
    fn plain_clusters_of_several_runs_are_measured_at_once() {
        let widths = |layout: &InlineLayout| {
            let (mut at_once, mut each) = (0, 0);
            let widths = layout.content_widths_by(0.0, true, &mut at_once);
            assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
            (widths, at_once, each)
        };
        let words = sized("ab cd ef", |ch| ch != ' ', (0.0, 0.0), test_span(10.0));
        assert_eq!(widths(&words), ((40.0, 140.0), 0, 8));
        // The first line is the widest: 50, a tab of 10, 40 and 30. The
        // tab and the forced break are taken on their own.
        let lines = sized(
            "ab cd\tEF gh\nij",
            |ch| ch.is_ascii_uppercase(),
            (0.0, 0.0),
            test_span(10.0),
        );
        assert_eq!(lines.shaped.runs.len(), 3);
        assert_eq!(widths(&lines), ((40.0, 130.0), 2, 14));
        // And the second, which starts in the middle of a run.
        let lines = sized(
            "ab\ncd EF GH ij",
            |ch| ch.is_ascii_uppercase(),
            (0.0, 0.0),
            test_span(10.0),
        );
        assert_eq!(widths(&lines), ((40.0, 150.0), 1, 14));
        // With an indent, which the first line starts at.
        let (mut at_once, mut each) = (0, 0);
        let indented = words.content_widths_by(25.0, true, &mut at_once);
        assert_eq!(indented, words.content_widths_by(25.0, false, &mut each));
        assert_eq!(indented, (65.0, 165.0));
    }

    /// What two ways of adding up a line's advances may differ in, and
    /// nothing else.
    #[cfg(debug_assertions)]
    #[test]
    fn lines_about_the_same_differ_only_in_what_advances_come_to() {
        let tabbed = SpanStyle {
            tab_stops: Some(TabStops {
                interval: 40.0,
                min_advance: 0.0,
            }),
            ..test_span(10.0)
        };
        let layout = build_ahem_layout(
            "aaa bbb\tccc ddd",
            10.0,
            tabbed,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        let line = |room: f32| {
            let args = LineArgs {
                line_x: 0.0,
                line_y: 0.0,
                room: Some(room),
                indent: 0.0,
                floats: None,
            };
            layout.try_line(InlineBreakToken::start(), args).unwrap()
        };
        let next = |value: f32| f32::from_bits(value.to_bits().wrapping_add(1));
        let whole = line(125.0);
        assert!(whole.is_about(&line(125.0)));
        assert_eq!(whole.tab_overrides.len(), 1);
        // The last bits of what its advances come to.
        let mut other = line(125.0);
        other.content_advance = next(other.content_advance);
        other.committed.metrics.advance = next(other.committed.metrics.advance);
        other.committed.metrics.inline_max_coord = next(other.committed.metrics.inline_max_coord);
        other.tab_overrides[0].1 = next(other.tab_overrides[0].1);
        assert!(whole != other);
        assert!(whole.is_about(&other) && other.is_about(&whole));
        // More than those isn't about the same.
        let changed = |change: &dyn Fn(&mut TrialLine)| {
            let mut other = line(125.0);
            change(&mut other);
            whole.is_about(&other) || other.is_about(&whole)
        };
        assert!(changed(&|_| {}));
        assert!(!changed(&|line| line.content_advance += 0.02));
        assert!(!changed(&|line| line.tab_overrides[0].1 += 0.02));
        assert!(!changed(&|line| line.tab_overrides.clear()));
        assert!(!changed(&|line| line.committed.metrics.advance += 0.02));
        assert!(!changed(&|line| line.committed.metrics.baseline += 0.02));
        assert!(!changed(&|line| line.committed.metrics.line_height += 0.02));
        assert!(!changed(
            &|line| line.committed.metrics.inline_max_coord += 0.02
        ));
        assert!(!changed(
            &|line| line.committed.metrics.block_max_coord += 0.02
        ));
        assert!(!changed(&|line| line.height += 0.02));
        assert!(!changed(&|line| line.line_y_end += 0.02));
        assert!(!changed(&|line| line.remaining_room += 0.02));
        assert!(!changed(&|line| line.end_token.item_index += 1));
        assert!(!changed(&|line| line.committed.text_range.end += 1));
        assert!(!changed(
            &|line| line.committed.break_reason = BreakReason::Explicit
        ));
        assert!(!changed(&|line| {
            line.committed.slices.pop();
        }));
        // Nor is a line that ends elsewhere.
        assert!(!whole.is_about(&line(75.0)));
    }

    fn test_span(font_size: f32) -> SpanStyle {
        SpanStyle {
            parent: 0,
            font_size,
            line_height: LineHeightSpec::Normal,
            vertical_align: VerticalAlign::Baseline,
            wrap: true,
            break_spaces: false,
            overflow_wrap: OverflowWrap::Normal,
            tab_stops: None,
            soft_hyphens: SoftHyphens::Break,
            brush: 0,
        }
    }

    fn build_ahem_layout(
        text: &str,
        font_size: f32,
        span_style: SpanStyle,
        line_break: LineBreakRule,
        base_direction: BaseDirection,
        line_after_final_break: bool,
    ) -> InlineLayout {
        let mut fonts = FontContext::new_test_fonts();
        let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
        let mut shaper = ShapeContext::new();
        let shape_style = ShapeStyle::new(&ahem, font_size);
        let shaped = shaper.shape(
            &mut fonts,
            &ShapeInput::single(
                text,
                &shape_style,
                AnalysisOptions {
                    base_direction,
                    line_break,
                    word_boundaries: false,
                },
            ),
        );
        let items = text_items(&shaped, &TextStyles::default());
        let metrics = ahem_metrics(&mut fonts, &ahem, span_style.font_size);
        InlineLayout::new(
            &mut fonts,
            text.to_owned(),
            shaped,
            vec![span_style],
            vec![metrics],
            items,
            line_after_final_break,
        )
    }

    fn break_all(layout: &mut InlineLayout, room: Option<f32>, indent: f32, align: TextAlign) {
        layout.begin_breaking();
        let mut token = InlineBreakToken::start();
        let mut line_y = 0.0_f64;
        while let Some(trial) = layout.try_line(
            token,
            LineArgs {
                line_x: 0.0,
                line_y,
                room,
                indent,
                floats: None,
            },
        ) {
            token = trial.end_token;
            line_y = trial.line_y_end;
            layout.commit_line(trial);
        }
        layout.finish_breaking(room.is_none(), align);
    }

    #[test]
    fn tab_advance_snaps_to_stops_and_enforces_min_advance() {
        // Non-positive interval returns letter_spacing directly.
        let zero = TabStops {
            interval: 0.0,
            min_advance: 5.0,
        };
        assert_eq!(tab_advance(zero, 3.0, 12.0), 3.0);

        let stops = TabStops {
            interval: 40.0,
            min_advance: 10.0,
        };
        // At x = 0: full interval (40).
        assert!((tab_advance(stops, 0.0, 0.0) - 40.0).abs() < 1e-3);
        // At x = 15: 25px to next stop (>= 10px min_advance).
        assert!((tab_advance(stops, 0.0, 15.0) - 25.0).abs() < 1e-3);
        // At x = 35: only 5px to 40 (< 10px min_advance) -> jumps to 80 (45px).
        assert!((tab_advance(stops, 0.0, 35.0) - 45.0).abs() < 1e-3);
    }

    #[test]
    fn box_metrics_and_vertical_align_shifts_match_formulas() {
        let font = ScaledMetrics {
            ascent: 16.0,
            descent: 4.0,
            leading: 2.0,
            x_height: Some(10.0),
            ..ScaledMetrics::default()
        };
        assert_eq!(LineHeightSpec::Normal.resolve(&font), 22.0);
        assert_eq!(LineHeightSpec::Absolute(25.0).resolve(&font), 25.0);

        // Odd leading (5px): floor(2.5) = 2 above, 3 below.
        let bm = BoxMetrics::from_font(&font, 25.0);
        assert_eq!((bm.over, bm.under), (18.0, 7.0));

        let parent = StyleMetrics {
            ascent: 16.0,
            descent: 4.0,
            x_height: 10.0,
            over: 18.0,
            under: 7.0,
            font_size: 20.0,
            ..StyleMetrics::default()
        };
        assert_eq!(
            shift_from_parent(VerticalAlign::Baseline, 8.0, 2.0, &parent),
            0.0
        );
        assert!((shift_from_parent(VerticalAlign::Sub, 8.0, 2.0, &parent) + 4.0).abs() < 1e-3);
        assert!(
            (shift_from_parent(VerticalAlign::Super, 8.0, 2.0, &parent) - 20.0 / 3.0).abs() < 1e-3
        );
        assert_eq!(
            shift_from_parent(VerticalAlign::TextTop, 8.0, 2.0, &parent),
            8.0
        );
        assert_eq!(
            shift_from_parent(VerticalAlign::TextBottom, 8.0, 2.0, &parent),
            -2.0
        );
        assert_eq!(
            shift_from_parent(VerticalAlign::Middle, 8.0, 2.0, &parent),
            2.0
        );
        assert_eq!(
            shift_from_parent(VerticalAlign::Length(7.5), 8.0, 2.0, &parent),
            7.5
        );
    }

    #[test]
    fn inline_break_token_rewinds_purely_without_mutating_layout() {
        // Ahem 10px: "hello" (50) + " " (10) + "world" (50) + " " (10) + "foo" (30).
        let mut layout = build_ahem_layout(
            "hello world foo",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        let start = InlineBreakToken::start();

        // Trial 1 at narrow width 60px breaks after "hello ".
        let narrow = layout
            .try_line(
                start,
                LineArgs {
                    line_x: 0.0,
                    line_y: 0.0,
                    room: Some(60.0),
                    indent: 0.0,
                    floats: None,
                },
            )
            .expect("first line");
        assert_eq!(narrow.committed.text_range, 0..6);
        assert_eq!(narrow.committed.break_reason, BreakReason::Regular);
        assert!((narrow.content_advance - 50.0).abs() < 1e-3);

        // Rewind to the exact same Copy token and retry at wider room 120px:
        // fits "hello world " (content 110px, trailing space hangs).
        let wide = layout
            .try_line(
                start,
                LineArgs {
                    line_x: 0.0,
                    line_y: 0.0,
                    room: Some(120.0),
                    indent: 0.0,
                    floats: None,
                },
            )
            .expect("retried line");
        assert_eq!(wide.committed.text_range, 0..12);
        assert!((wide.content_advance - 110.0).abs() < 1e-3);

        layout.begin_breaking();
        let next = wide.end_token;
        layout.commit_line(wide);
        let second = layout
            .try_line(
                next,
                LineArgs {
                    line_x: 0.0,
                    line_y: 10.0,
                    room: Some(120.0),
                    indent: 0.0,
                    floats: None,
                },
            )
            .expect("second line");
        assert_eq!(second.committed.text_range, 12..15);
        assert_eq!(second.committed.break_reason, BreakReason::None);
        let end = second.end_token;
        layout.commit_line(second);
        assert!(
            layout
                .try_line(
                    end,
                    LineArgs {
                        line_x: 0.0,
                        line_y: 20.0,
                        room: Some(120.0),
                        indent: 0.0,
                        floats: None,
                    },
                )
                .is_none()
        );
        layout.finish_breaking(false, TextAlign::Start);
        assert_eq!(layout.line_count(), 2);
        assert!((layout.width() - 110.0).abs() < 1e-3);
        assert!((layout.height() - 20.0).abs() < 1e-3);
    }

    #[test]
    fn open_and_close_tags_glue_edges_to_adjacent_words() {
        let mut fonts = FontContext::new_test_fonts();
        let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
        let mut shaper = ShapeContext::new();
        // "aa bb" -> break opportunity before "bb".
        // Use two styles with a tiny letter-spacing difference so run 0 = "aa "
        // (30px) and run 1 = "bb" (20px) are separate items with OpenTag/CloseTag
        // around run 1.
        let text = "aa bb";
        let shaped = {
            let s0 = ShapeStyle::new(&ahem, 10.0);
            let s1 = ShapeStyle {
                letter_spacing: 0.0001,
                ..ShapeStyle::new(&ahem, 10.0)
            };
            shaper.shape(
                &mut fonts,
                &ShapeInput {
                    text,
                    styles: &[s0, s1],
                    style_ranges: styles_of(&[(0, 0), (3, 1)]).ranges(),
                    out_of_flow_boxes: &[],
                    scale: 1.0,
                    analysis: AnalysisOptions::default(),
                    produce_unsafe_to_concat: false,
                },
            )
        };
        assert_eq!(shaped.runs.len(), 2);
        let items = vec![
            text_item(&shaped, 0),
            PreparedItem::OpenTag {
                element: 0,
                left: true,
                tag_index: 0,
                bidi_level: 0,
                width: 15.0,
            },
            text_item(&shaped, 1),
            PreparedItem::CloseTag {
                element: 0,
                left: false,
                tag_index: 1,
                bidi_level: 0,
                width: 15.0,
            },
        ];
        let metrics = ahem_metrics(&mut fonts, &ahem, 10.0);
        let mut layout = InlineLayout::new(
            &mut fonts,
            text.to_owned(),
            shaped,
            vec![test_span(10.0)],
            vec![metrics],
            items,
            false,
        );

        // Min-content width: "aa" (20) vs OpenTag(15) + "bb"(20) + CloseTag(15) = 50.
        let (min_w, max_w) = layout.compute_content_widths(0.0);
        assert!((min_w - 50.0).abs() < 0.05, "min_w={min_w}");
        assert!((max_w - 80.0).abs() < 0.05, "max_w={max_w}");

        // Available width 55px: "aa " (30) + OpenTag (15) = 45 fits, but adding
        // "bb" (20) overflows -> OpenTag MUST move to line 2 with "bb" instead
        // of stranding on line 1!
        break_all(&mut layout, Some(55.0), 0.0, TextAlign::Start);
        assert_eq!(layout.line_count(), 2);
        assert!(
            !layout.lines()[0]
                .items
                .iter()
                .any(|item| matches!(item, LaidOutItem::Edge { .. })),
            "OpenTag must not strand on line 1"
        );
        let line1_edges: Vec<(bool, f32)> = layout.lines()[1]
            .items
            .iter()
            .filter_map(|item| match *item {
                LaidOutItem::Edge { start, x, .. } => Some((start, x)),
                _ => None,
            })
            .collect();
        assert_eq!(line1_edges.len(), 2);
        assert!(line1_edges[0].0 && line1_edges[0].1.abs() < 0.05);
        assert!(!line1_edges[1].0 && (line1_edges[1].1 - 35.0).abs() < 0.05);
    }

    #[test]
    fn soft_hyphen_handles_hyphen_fallback_and_no_break() {
        // "aa bb\u{00AD}cc": Ahem 10px -> "aa " (30), "bb" (20), SHY (0), "cc" (20).
        // With Hyphen(10.0), breaking at SHY takes 30 + 20 + 10 = 60px.
        let mut hyphen_style = test_span(10.0);
        hyphen_style.soft_hyphens = SoftHyphens::Hyphen(10.0);
        let mut layout = build_ahem_layout(
            "aa bb\u{00AD}cc",
            10.0,
            hyphen_style.clone(),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );

        // Room 60px: "aa bb-" fits exactly at SHY!
        break_all(&mut layout, Some(60.0), 0.0, TextAlign::Start);
        assert_eq!(layout.line_count(), 2);
        assert!((layout.lines()[0].metrics.hyphen_advance - 10.0).abs() < 1e-3);
        assert!(layout.lines()[0].soft_hyphen_break.is_some());

        // Room 55px: "aa bb" (50) fits, but "aa bb-" (60) overflows -> must fall
        // back to the earlier space break after "aa "!
        break_all(&mut layout, Some(55.0), 0.0, TextAlign::Start);
        assert_eq!(layout.line_count(), 2);
        assert_eq!(layout.lines()[0].metrics.hyphen_advance, 0.0);
        assert_eq!(layout.lines()[0].text_range, 0..3);

        // Min-content width with Hyphen(10): max("aa"=20, "bb-"=30, "cc"=20) = 30.
        let (min_w, _) = layout.compute_content_widths(0.0);
        assert!((min_w - 30.0).abs() < 1e-3, "min_w={min_w}");

        // With SoftHyphens::NoBreak, "bb\u{00AD}cc" does not break at SHY.
        let mut no_break_style = test_span(10.0);
        no_break_style.soft_hyphens = SoftHyphens::NoBreak;
        let mut no_break = build_ahem_layout(
            "bb\u{00AD}cc",
            10.0,
            no_break_style,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        let (nb_min, _) = no_break.compute_content_widths(0.0);
        assert!((nb_min - 40.0).abs() < 1e-3, "nb_min={nb_min}");
        break_all(&mut no_break, Some(25.0), 0.0, TextAlign::Start);
        assert_eq!(no_break.line_count(), 1);

        // `hyphens: none` (SoftHyphens::NoBreak) suppresses the soft-hyphen
        // break opportunity, but an `overflow-wrap: anywhere` span starting
        // immediately after `U+00AD` must still break across it for min-content.
        let mut fonts = FontContext::new_test_fonts();
        let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
        let mut shaper = ShapeContext::new();
        let shape_style = ShapeStyle::new(&ahem, 10.0);
        let text = "b\u{00AD}c";
        let shaped = shaper.shape(
            &mut fonts,
            &ShapeInput::single(text, &shape_style, AnalysisOptions::default()),
        );
        let items = text_items(&shaped, &styles_of(&[(0, 0), (2, 1)]));
        let mut s0 = test_span(10.0);
        s0.soft_hyphens = SoftHyphens::NoBreak;
        let mut s1 = test_span(10.0);
        s1.overflow_wrap = OverflowWrap::Anywhere;
        let metrics = [
            ahem_metrics(&mut fonts, &ahem, s0.font_size),
            ahem_metrics(&mut fonts, &ahem, s1.font_size),
        ];
        let nb_any = InlineLayout::new(
            &mut fonts,
            text.to_owned(),
            shaped,
            vec![s0, s1],
            metrics.to_vec(),
            items,
            false,
        );
        let (nb_any_min, _) = nb_any.compute_content_widths(0.0);
        assert!((nb_any_min - 10.0).abs() < 1e-3, "nb_any_min={nb_any_min}");
    }

    #[test]
    fn hanging_spaces_break_spaces_and_overflow_wrap_widths() {
        // Trailing spaces hang under normal wrap and are excluded from width.
        let mut layout = build_ahem_layout(
            "aa   bb",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        break_all(&mut layout, Some(30.0), 0.0, TextAlign::Start);
        assert_eq!(layout.line_count(), 2);
        assert!((layout.lines()[0].metrics.hanging_advance - 30.0).abs() < 1e-3);
        assert!((layout.width() - 20.0).abs() < 1e-3);

        // Under `break-spaces`, trailing spaces do NOT hang and can wrap.
        let mut bs_style = test_span(10.0);
        bs_style.break_spaces = true;
        let mut bs = build_ahem_layout(
            "aa   bb",
            10.0,
            bs_style,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        break_all(&mut bs, Some(30.0), 0.0, TextAlign::Start);
        assert_eq!(bs.lines()[0].metrics.hanging_advance, 0.0);
        assert!(bs.line_count() >= 3);

        // `overflow-wrap: break-word` does NOT shrink min-content width, whereas
        // `overflow-wrap: anywhere` shrinks min-content width to one grapheme.
        let mut bw_style = test_span(10.0);
        bw_style.overflow_wrap = OverflowWrap::BreakWord;
        let bw = build_ahem_layout(
            "abcdef",
            10.0,
            bw_style,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        assert!((bw.compute_content_widths(0.0).0 - 60.0).abs() < 1e-3);

        let mut any_style = test_span(10.0);
        any_style.overflow_wrap = OverflowWrap::Anywhere;
        let mut any = build_ahem_layout(
            "abcdef",
            10.0,
            any_style,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        assert!((any.compute_content_widths(0.0).0 - 10.0).abs() < 1e-3);
        break_all(&mut any, Some(25.0), 0.0, TextAlign::Start);
        assert_eq!(any.line_count(), 3);

        // `overflow-wrap: break-word` still emergency-breaks overflowing
        // `word-break: keep-all` CJK text.
        let mut keep_bw_style = test_span(10.0);
        keep_bw_style.overflow_wrap = OverflowWrap::BreakWord;
        let mut keep_bw = build_ahem_layout(
            "\u{4E2D}\u{6587}\u{6E2C}\u{8A66}",
            10.0,
            keep_bw_style,
            LineBreakRule::KeepAll,
            BaseDirection::Ltr,
            false,
        );
        break_all(&mut keep_bw, Some(20.0), 0.0, TextAlign::Start);
        assert_eq!(keep_bw.line_count(), 2);
    }

    #[test]
    fn independent_aligned_subtrees_and_text_align_modes() {
        // Root span: over 8, under 2 (height 10).
        // Span 1 (`top`): over 20, under 10 (height 30) -> expands root `under` by 20.
        // Span 2 (`bottom`): over 30, under 10 (height 40) -> expands root `over` by 10.
        let style_metrics = vec![
            StyleMetrics {
                over: 8.0,
                under: 2.0,
                aligned_subtree_root: 0,
                ..StyleMetrics::default()
            },
            StyleMetrics {
                over: 20.0,
                under: 10.0,
                aligned_subtree_root: 1,
                parent: 0,
                vertical_align: VerticalAlign::Top,
                ..StyleMetrics::default()
            },
            StyleMetrics {
                over: 30.0,
                under: 10.0,
                aligned_subtree_root: 2,
                parent: 0,
                vertical_align: VerticalAlign::Bottom,
                ..StyleMetrics::default()
            },
        ];
        let mut lbm = LineBoxMetrics::new(&style_metrics);
        lbm.has_content = true;
        lbm.add_style(1, &style_metrics);
        lbm.add_style(2, &style_metrics);
        let (lh, baseline, top, bottom, offsets) = lbm.finish(0.0, false, &style_metrics);
        assert_eq!((lh, top, bottom), (40.0, 0.0, 40.0));
        // Root started over=8, under=2; top(30) grew under to 22 (total 30);
        // bottom(40) grew over to 18 (total 40) -> baseline = 18.
        assert_eq!(baseline, 18.0);
        // Top subtree offset: extents.over(18) - sub.over(20) = -2 -> baseline = 18 - (-2) = 20.
        // Bottom subtree offset: sub.under(10) - extents.under(22) = -12 -> baseline = 18 - (-12) = 30.
        let top_off = offsets.iter().find(|&&(r, _)| r == 1).unwrap().1;
        let bot_off = offsets.iter().find(|&&(r, _)| r == 2).unwrap().1;
        assert_eq!(top_off, -2.0);
        assert_eq!(bot_off, -12.0);

        // `align_line`: check LTR Start/End/Center and RTL Start + overflow.
        let make_line = |advance: f32, hanging: f32, indent: f32| CommittedLine {
            metrics: LineMetrics {
                inline_min_coord: 0.0,
                inline_max_coord: 100.0,
                advance,
                hanging_advance: hanging,
                indent,
                ..LineMetrics::default()
            },
            break_reason: BreakReason::None,
            text_range: 0..0,
            slices: Vec::new(),
            subtree_offsets: Vec::new(),
            break_run: None,
            soft_hyphen_style: None,
        };

        let mut ltr_center = make_line(40.0, 0.0, 10.0);
        align_line(&mut ltr_center, false, TextAlign::Center);
        // free = 100 - 10 - 40 = 50 -> offset = 10 + 25 = 35.
        assert_eq!(ltr_center.metrics.offset, 35.0);

        let mut rtl_start = make_line(40.0, 10.0, 10.0);
        align_line(&mut rtl_start, true, TextAlign::Start);
        // free = 100 - 10 - 40 + 10 = 60 -> offset = -10 + 60 = 50.
        assert_eq!(rtl_start.metrics.offset, 50.0);

        let mut rtl_overflow = make_line(120.0, 0.0, 0.0);
        align_line(&mut rtl_overflow, true, TextAlign::Start);
        // free = -20 -> RTL overflows to the left: offset = -20.
        assert_eq!(rtl_overflow.metrics.offset, -20.0);
    }

    #[test]
    fn float_trial_tracks_beside_below_and_skipped_floats() {
        let mut fonts = FontContext::new_test_fonts();
        let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
        let mut shaper = ShapeContext::new();
        let shape_style = ShapeStyle::new(&ahem, 10.0);
        let text = "aa bb";
        let shaped = shaper.shape(
            &mut fonts,
            &ShapeInput::single(text, &shape_style, AnalysisOptions::default()),
        );
        // Float 0 (width 40) before text, Float 1 (width 30) after text.
        let items = vec![
            PreparedItem::Float {
                index: 0,
                bidi_level: 0,
            },
            text_item(&shaped, 0),
            PreparedItem::Float {
                index: 1,
                bidi_level: 0,
            },
        ];
        let metrics = ahem_metrics(&mut fonts, &ahem, 10.0);
        let layout = InlineLayout::new(
            &mut fonts,
            text.to_owned(),
            shaped,
            vec![test_span(10.0)],
            vec![metrics],
            items,
            false,
        );

        let placed = [false, false];
        let widths = [40.0, 30.0];
        // Room 80px: Float 0 (40) fits beside (remaining 40), then "aa " (30) + "bb" (20)
        // breaks before "bb", so Float 1 is never reached on line 1.
        let trial = layout
            .try_line(
                InlineBreakToken::start(),
                LineArgs {
                    line_x: 0.0,
                    line_y: 0.0,
                    room: Some(80.0),
                    indent: 0.0,
                    floats: Some(FloatTrial {
                        places: true,
                        placed: &placed,
                        widths: &widths,
                        skipped: &[],
                    }),
                },
            )
            .expect("line 1");
        assert_eq!(trial.beside_floats, vec![(0, true)]);
        assert!(trial.below_floats.is_empty());
        assert!((trial.remaining_room - 40.0).abs() < 1e-3);

        // Skipping Float 0 pushes it into `below_floats`, leaving all 80px for text,
        // and then Float 1 (30) at advance 50 fits beside (50 + 30 <= 80).
        let trial_skip = layout
            .try_line(
                InlineBreakToken::start(),
                LineArgs {
                    line_x: 0.0,
                    line_y: 0.0,
                    room: Some(80.0),
                    indent: 0.0,
                    floats: Some(FloatTrial {
                        places: true,
                        placed: &placed,
                        widths: &widths,
                        skipped: &[0],
                    }),
                },
            )
            .expect("line 1 with skipped float 0");
        assert!(trial_skip.beside_floats.is_empty());
        // Because Float 0 went below, Float 1 also goes below (CSS 2 §9.5.1 rule 5).
        assert_eq!(trial_skip.below_floats, vec![(0, true), (1, true)]);
        assert!((trial_skip.remaining_room - 80.0).abs() < 1e-3);
    }

    #[test]
    fn trailing_empty_line_emits_only_when_enabled() {
        let mut disabled = build_ahem_layout(
            "a\n",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        break_all(&mut disabled, Some(100.0), 0.0, TextAlign::Start);
        assert_eq!(disabled.line_count(), 1);

        let mut enabled = build_ahem_layout(
            "a\n",
            10.0,
            test_span(10.0),
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            true,
        );
        break_all(&mut enabled, Some(100.0), 0.0, TextAlign::Start);
        assert_eq!(enabled.line_count(), 2);
        assert_eq!(enabled.lines()[0].break_reason, BreakReason::Explicit);
        assert_eq!(enabled.lines()[1].break_reason, BreakReason::None);
        assert!((enabled.lines()[1].metrics.line_height - 10.0).abs() < 1e-3);
    }

    #[test]
    fn break_all_never_splits_inside_a_grapheme_cluster() {
        // Devanagari conjunct "न्दी" (न + ् + द + ी): ICU BreakAll allows line
        // breaks between code points, but grapheme boundaries keep the conjunct
        // intact (CSS Text 3 §5.1). In Ahem, each code point shapes to its own
        // 10px `.notdef` cluster, so splitting inside the grapheme would wrap
        // into multiple lines at room = 15px.
        let mut layout = build_ahem_layout(
            "\u{0928}\u{094D}\u{0926}\u{0940}",
            10.0,
            test_span(10.0),
            LineBreakRule::BreakAll,
            BaseDirection::Ltr,
            false,
        );
        break_all(&mut layout, Some(15.0), 0.0, TextAlign::Start);
        assert_eq!(
            layout.line_count(),
            1,
            "BreakAll must not split inside a single grapheme cluster"
        );
    }
}
