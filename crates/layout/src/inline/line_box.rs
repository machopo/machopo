//! Building a line box from what a line took (Blink's `InlineBoxState` and
//! `LogicalLineBuilder`): the line's height from its boxes' metrics and
//! `vertical-align`, bidi reordering, and alignment.

use super::break_lines::{CommittedLine, CommittedSlice, InlineLayout};
use super::items::{
    LaidOutGlyphRun, LaidOutItem, LaidOutLine, LineHeightSpec, LineMetrics, SpanStyle,
    VerticalAlign,
};
use crate::text::TextContext;
use computed_style::{ComputedStyle, TextAlign};
use std::ops::Range;
use text::{ClusterPosition, GlyphSpan, RunSpacing, ScaledMetrics, reorder_visual};

/// Line-height-expanded vertical box of a font or inline box, measured from
/// its own baseline (`over`/`ascent` upwards, `under`/`descent` downwards).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct BoxMetrics {
    ascent: f32,
    descent: f32,
    pub(super) over: f32,
    pub(super) under: f32,
}

impl BoxMetrics {
    /// Expands `font` metrics to `line_height` with CSS 2 §10.8.1 half-leading,
    /// quantized to whole pixels to match Blink/Skia integer line metrics.
    pub(super) fn from_font(font: &ScaledMetrics, line_height: f32) -> Self {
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

/// A line of text in one style, of its first available font: what a box
/// that stands for text on a line is as tall as.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextLine {
    /// The font's, in whole pixels.
    pub(crate) ascent: f32,
    /// From the line's top.
    pub(crate) baseline: f32,
    pub(crate) height: f32,
}

impl TextLine {
    pub(crate) fn of(cx: &mut TextContext, style: &ComputedStyle) -> Self {
        let font = cx
            .first_font_metrics(&style.font)
            .unwrap_or_else(|| fallback_font_metrics(style.font.size));
        let height = LineHeightSpec::of(style).resolve(&font);
        let metrics = BoxMetrics::from_font(&font, height);
        Self {
            ascent: metrics.ascent,
            baseline: metrics.over,
            height,
        }
    }
}

/// Resolved per-span metrics and aligned-subtree relationship (CSS Inline 3
/// §4.2.3).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct StyleMetrics {
    pub(super) ascent: f32,
    pub(super) descent: f32,
    pub(super) x_height: f32,
    pub(super) over: f32,
    pub(super) under: f32,
    /// Offset of this span's baseline above its aligned subtree's root
    /// baseline (positive upwards, quantized).
    pub(super) baseline_offset: f32,
    /// Unquantized `baseline_offset` so nested children don't compound rounding.
    pub(super) exact_baseline_offset: f32,
    /// Span index of the root of the aligned subtree: `0`, or the nearest
    /// ancestor or self whose own offset only a line tells
    /// ([`VerticalAlign::is_line_dependent`]).
    pub(super) aligned_subtree_root: u32,
    pub(super) parent: u32,
    pub(super) font_size: f32,
    pub(super) vertical_align: VerticalAlign,
}

/// Fallback font metrics when no font face is available at all.
fn fallback_font_metrics(font_size: f32) -> ScaledMetrics {
    ScaledMetrics {
        ascent: font_size * 0.8,
        descent: font_size * 0.2,
        ..ScaledMetrics::default()
    }
}

/// Baseline shift (positive upwards) of a box extending `over`/`under` from its
/// own baseline relative to its `parent` span box.
pub(super) fn shift_from_parent(
    align: VerticalAlign,
    over: f32,
    under: f32,
    parent: &StyleMetrics,
) -> f32 {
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
pub(super) fn resolve_style_metrics(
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
            if span.vertical_align.is_line_dependent() {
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

impl InlineLayout {
    /// Reorders a committed line's logical slices into visual left-to-right
    /// order (UAX #9 L2) and materializes positioned [`LaidOutItem`]s.
    pub(super) fn materialize_line(&self, mut line: CommittedLine) -> LaidOutLine {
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
            line.metrics.baseline
                - subtree_offset(&line.subtree_offsets, m.aligned_subtree_root)
                - m.baseline_offset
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
pub(super) fn align_line(line: &mut CommittedLine, is_rtl: bool, text_align: TextAlign) {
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
            metrics.baseline
                - subtree_offset(subtree_offsets, parent.aligned_subtree_root)
                - baseline_offset
                - ascent
        }
    }
}

/// How far above the line's baseline that of the aligned subtree of `root`
/// is, in the offsets [`LineBoxMetrics::finish`] gives.
fn subtree_offset(subtree_offsets: &[(u32, f32)], root: u32) -> f32 {
    if root == 0 {
        return 0.0;
    }
    subtree_offsets
        .binary_search_by_key(&root, |&(root, _)| root)
        .map_or(0.0, |at| subtree_offsets[at].1)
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

/// Append-only history of the aligned subtrees other than the root's, so
/// saving/restoring a break opportunity is O(1).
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

    /// Each subtree as it is now, by its root: one inside another comes
    /// after it.
    fn current(&self) -> Vec<SubtreeExtents> {
        let mut out = self.entries.clone();
        // The last entry of a root is what it is now: the first of them, once
        // they are back to front.
        out.reverse();
        out.sort_by_key(|subtree| subtree.root);
        out.dedup_by_key(|subtree| subtree.root);
        out
    }
}

/// Snapshot of [`LineBoxMetrics`] saved at a line-breaking opportunity.
#[derive(Clone, Copy)]
pub(super) struct BoxMetricsSave {
    root: Extents,
    non_root_height: f32,
    line_relative_top_height: f32,
    line_relative_bottom_height: f32,
    has_content: bool,
    contributed_len: usize,
    subtrees_len: usize,
}

/// Running vertical metrics of a line under construction (CSS 2 §10.8.1).
pub(super) struct LineBoxMetrics {
    root: Extents,
    non_root_height: f32,
    line_relative_top_height: f32,
    line_relative_bottom_height: f32,
    pub(super) has_content: bool,
    last_text: (usize, u32),
    contributed: Vec<u32>,
    subtrees: SubtreeHistory,
}

impl LineBoxMetrics {
    /// Initializes a line containing the root span box (the strut).
    pub(super) fn new(style_metrics: &[StyleMetrics]) -> Self {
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

    /// The line is at least `ascent` above its baseline.
    pub(super) fn reach_up(&mut self, ascent: f32) {
        self.root.add(0.0, ascent, -ascent);
    }

    pub(super) fn save(&mut self) -> BoxMetricsSave {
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

    pub(super) fn restore(&mut self, save: BoxMetricsSave) {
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

    pub(super) fn add_style(&mut self, style_index: u32, style_metrics: &[StyleMetrics]) {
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

    pub(super) fn add_text_style(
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

    pub(super) fn add_atomic(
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
    pub(super) fn finish(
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

        let mut subtrees = self.subtrees.current();
        let mut offsets: Vec<(u32, f32)> = subtrees.iter().map(|sub| (sub.root, 0.0)).collect();
        // A subtree placed by its own height, once all in it has made it as
        // high as it is, and before it makes the one it is in higher: from
        // the innermost out (Blink's `ApplyBaselineShift`, as each box ends).
        for index in (0..subtrees.len()).rev() {
            let SubtreeExtents { root, line_box } = subtrees[index];
            let Some(metrics) = style_metrics.get(root as usize) else {
                continue;
            };
            if metrics.vertical_align.is_line_relative() {
                continue;
            }
            let parent = style_metrics
                .get(metrics.parent as usize)
                .copied()
                .unwrap_or_default();
            let Extents { over, under } = line_box.or_zero();
            let shift = shift_from_parent(metrics.vertical_align, over, under, &parent);
            let offset = (parent.exact_baseline_offset + shift).round();
            offsets[index].1 = offset;
            if parent.aligned_subtree_root == 0 {
                extents.add(offset, over, under);
            } else if let Ok(outer) =
                subtrees.binary_search_by_key(&parent.aligned_subtree_root, |sub| sub.root)
            {
                subtrees[outer].line_box.add(offset, over, under);
            }
        }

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
                    Some(VerticalAlign::Top) => top_height = top_height.max(h),
                    _ => {}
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

        // Each from the line's baseline, the outer ones first.
        for (index, sub) in subtrees.iter().enumerate() {
            let Some(metrics) = style_metrics.get(sub.root as usize) else {
                continue;
            };
            let sub_ext = sub.line_box.or_zero();
            offsets[index].1 = match metrics.vertical_align {
                VerticalAlign::Top => (extents.over - sub_ext.over).round(),
                VerticalAlign::Bottom => (sub_ext.under - extents.under).round(),
                _ => {
                    let outer = style_metrics
                        .get(metrics.parent as usize)
                        .map_or(0, |parent| parent.aligned_subtree_root);
                    offsets[index].1 + subtree_offset(&offsets[..index], outer)
                }
            };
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
