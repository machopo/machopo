//! What the stages of inline layout hand one another: the items lines are
//! broken from ([`PreparedItem`]), the styles of their spans, a line being
//! tried and a line laid out.

use super::break_lines::CommittedLine;
// Named by the documentation only.
#[cfg(doc)]
use super::break_lines::InlineLayout;
use computed_style::{ComputedStyle, LineHeight, OverflowWrap};
use std::ops::Range;
use text::{ClusterPosition, GlyphSpan, ScaledMetrics, ShapedText, StyleRange};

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

    /// Whether only a line tells how far it moves an inline element: by the
    /// line's height, or by the element's own, which is that of all it has
    /// on the line (as Blink's `InlineBoxState::metrics`; CSS 2 has it the
    /// element's `line-height` alone).
    #[inline]
    pub(crate) fn is_line_dependent(self) -> bool {
        match self {
            Self::Top | Self::Bottom | Self::Middle | Self::TextTop | Self::TextBottom => true,
            Self::Baseline | Self::Sub | Self::Super | Self::Length(_) => false,
        }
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
    /// `style`'s.
    pub(super) fn of(style: &ComputedStyle) -> Self {
        match style.line_height {
            LineHeight::Normal => Self::Normal,
            LineHeight::Number(n) => Self::Absolute(LineHeight::number_px(n, style.font.size)),
            LineHeight::Px(px) => Self::Absolute(px),
        }
    }

    /// Resolves `line-height` in quantized layout pixels from font metrics.
    #[inline]
    pub(super) fn resolve(self, metrics: &ScaledMetrics) -> f32 {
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
    pub(super) last_newline_style: Option<(usize, u32)>,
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
    pub(super) tab_overrides: Vec<(ClusterPosition, f32)>,
    pub(super) committed: CommittedLine,
}

#[cfg(debug_assertions)]
impl TrialLine {
    /// Whether it is `other` but for what advances come to, which adding
    /// them up in another order leaves about the same: as far apart as
    /// the additions for a cluster of each byte of the line's text may be.
    pub(super) fn is_about(&self, other: &Self) -> bool {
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
