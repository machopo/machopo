//! Turning the lines of an inline content into fragments (Blink's
//! `FragmentItemsBuilder`): text and inline box fragments, placed, and a
//! line's end cut short for `text-overflow` and line clamping.

use super::content::{InlineContent, TextPlaced};
use super::items::{
    BREAK_TOLERANCE, BreakReason, LaidOutGlyphRun, LaidOutItem, LaidOutLine, LineMetrics,
};
use crate::fragment::{
    AtomicInline, InlineBoxFragment, InlineContents, LineEnd, LineEndAt, LineFragment,
    SharedTextRun, TextEnd, TextFragment, TextGlyphs,
};
use crate::text::{TextContext, shape_single};
use computed_style::{ComputedStyle, LengthPercentage, LengthPercentageOrAuto, Position, Sides};
use gfx::{PointF, RectF, SizeF};
use std::sync::{Arc, OnceLock};
use text::RunSpacing;

/// The ellipsis for `style`'s lines (Blink's `LineTruncator::SetupEllipsis`):
/// U+2026 in the block's style, or "..." when its first font has no glyph
/// for it (the font it shapes in isn't the one it shapes a Latin letter in),
/// at x 0 on baseline 0. It is no text node's: it is placed and attributed
/// to an element line by line.
pub(super) fn ellipsis_fragment(cx: &mut TextContext, style: &Arc<ComputedStyle>) -> TextFragment {
    substitute_fragment(cx, style, "\u{2026}", "...")
}

/// The hyphen a line broken after a soft hyphen ends with, in the soft
/// hyphen's style (Blink's `ComputedStyle::HyphenString`): U+2010, or "-"
/// when its first font has no glyph for it, at x 0 on baseline 0.
pub(super) fn hyphen_fragment(cx: &mut TextContext, style: &Arc<ComputedStyle>) -> TextFragment {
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
        // Measured where it is placed on a line.
        ink: RectF::default(),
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

/// What making an inline content's fragments keeps: what the fragments of
/// each run's text share, by its brush, and how many were made and how
/// many fonts read for a space's advance since they were last taken.
#[derive(Default)]
pub(super) struct SharedRuns {
    runs: Vec<Option<Arc<SharedTextRun>>>,
    made: usize,
    space_advances_read: usize,
    /// Where each brush's text source was last looked in, as the
    /// fragments being made are: its next run is looked for from there.
    looked_from: Vec<usize>,
}

impl InlineContent {
    /// Whether run `brush` is bidi control characters, not content.
    pub(super) fn is_control(&self, brush: u32) -> bool {
        self.controls.get(brush as usize).copied().unwrap_or(false)
    }

    /// Where run `brush` is among the tags: after those at or before its
    /// first byte.
    fn run_seq(&self, brush: usize) -> usize {
        let start = self.run_ranges[brush].start;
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
        // Where the first is, not the leftmost: what a negative margin moves
        // is left of where the line starts.
        let mut line_left = None;
        for (index, item) in line.items.iter().enumerate() {
            match *item {
                LaidOutItem::GlyphRun(ref glyph_run) => {
                    if self.is_control(glyph_run.brush) {
                        continue;
                    }
                    within[index] = self.holding(self.run_seq(glyph_run.brush as usize));
                    let width = glyph_run.advance.min(content_end - glyph_run.offset);
                    units.push((index, glyph_run.offset, width.max(0.0)));
                    line_left.get_or_insert(glyph_run.offset);
                }
                LaidOutItem::Atomic {
                    tag_index,
                    x,
                    width,
                    ..
                } => {
                    within[index] = self.holding(tag_index);
                    units.push((index, x, width));
                    line_left.get_or_insert(x);
                }
                LaidOutItem::Edge {
                    element,
                    left,
                    tag_index,
                    x,
                    ..
                } => {
                    edges_met.push((index, tag_index, element, left, x));
                    line_left.get_or_insert(x);
                }
                LaidOutItem::OutOfFlow { tag_index, x, .. } => {
                    within[index] = self.holding(tag_index);
                    units.push((index, x, 0.0));
                    line_left.get_or_insert(x);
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
        let mut pos = line_left.unwrap_or_default();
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
    /// position in the fragment), each text fragment's ink measured with
    /// the glyphs' ink kept in `glyph_ink`; where each atomic inline's
    /// margin box is, in order; and the text's clusters and glyphs placed
    /// meanwhile.
    pub(crate) fn fragments(
        &mut self,
        origin: PointF,
        glyph_ink: &mut text::GlyphInk,
    ) -> (Vec<LineFragment>, Vec<PointF>, TextPlaced) {
        let mut shared = std::mem::take(&mut self.shared_runs);
        let (lines, placed, mut text) =
            self.fragments_sharing(origin, &mut shared, Some(glyph_ink));
        text.runs_made = std::mem::take(&mut shared.made);
        text.space_advances_read = std::mem::take(&mut shared.space_advances_read);
        self.shared_runs = shared;
        (lines, placed, text)
    }

    /// Where its atomic inlines are, from `origin`: [`Self::fragments`]'s,
    /// for a caller that makes no fragments of them (nor measures their
    /// ink).
    pub(crate) fn atomics_placed(&self, origin: PointF) -> Vec<PointF> {
        self.fragments_sharing(origin, &mut SharedRuns::default(), None)
            .1
    }

    fn fragments_sharing(
        &self,
        origin: PointF,
        shared: &mut SharedRuns,
        mut glyph_ink: Option<&mut text::GlyphInk>,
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
                contents: self.elements[element]
                    .style
                    .has_text_clipped_background()
                    .then(Box::default),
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
                            if let Some(contents) = &mut boxes[at].contents {
                                contents.runs.push(runs.len());
                            }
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
                            if let Some(contents) = &mut boxes[at].contents {
                                contents.atomics.push(atomic_index);
                            }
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
                let within = self.holding(self.run_seq(brush as usize));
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
                // In the elements the word is in, as its text is.
                for line_box in boxes.iter_mut().filter(|b| within.contains(&b.element)) {
                    line_box.cover(&fragment, false);
                    if let Some(contents) = &mut line_box.contents {
                        contents.runs.push(runs.len());
                    }
                }
                fragment.translate(moved(&within));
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
            // Each run's ink, once what `text-overflow` hides is known.
            if let Some(glyph_ink) = glyph_ink.as_deref_mut() {
                for run in &mut runs {
                    run.measure_ink(glyph_ink);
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
                // Its block's (`ink::set`).
                ink_top: 0.0,
                ink_bottom: 0.0,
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
            hanging: line.metrics.hanging_advance,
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
            // Measured once the line is made.
            ink: RectF::default(),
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
            let bytes = self.run_ranges[index].start
                ..self
                    .run_ranges
                    .get(index.saturating_add(1))
                    .map_or(usize::MAX, |range| range.start);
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
            contents: line_box.contents,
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
    let resolve = |v: &LengthPercentageOrAuto, base: Option<f32>| match v {
        LengthPercentageOrAuto::Auto => None,
        LengthPercentageOrAuto::LengthPercentage(v) => match v.px() {
            Some(px) => Some(px),
            // A percentage, or a `calc()` with one, needs the base.
            None => base.map(|base| v.resolve(base)),
        },
    };
    let inset = &style.surround.inset;
    let x = resolve(&inset.left, Some(width))
        .or_else(|| resolve(&inset.right, Some(width)).map(|right| -right))
        .unwrap_or(0.0);
    let y = resolve(&inset.top, height)
        .or_else(|| resolve(&inset.bottom, height).map(|bottom| -bottom))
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
        let lp = |v: &LengthPercentage| v.resolve(percent_base);
        // `auto` margins are 0 on inline boxes (CSS 2 § 10.3.1).
        let lpa = |v: &LengthPercentageOrAuto| match v {
            LengthPercentageOrAuto::Auto => 0.0,
            LengthPercentageOrAuto::LengthPercentage(v) => lp(v),
        };
        Self {
            margin: Sides {
                top: lpa(&style.surround.margin.top),
                right: lpa(&style.surround.margin.right),
                bottom: lpa(&style.surround.margin.bottom),
                left: lpa(&style.surround.margin.left),
            },
            padding: Sides {
                top: lp(&style.surround.padding.top),
                right: lp(&style.surround.padding.right),
                bottom: lp(&style.surround.padding.bottom),
                left: lp(&style.surround.padding.left),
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
    pub(super) fn side(&self, left: bool) -> f32 {
        if left { self.left() } else { self.right() }
    }

    fn left(&self) -> f32 {
        self.margin.left + self.border.left + self.padding.left
    }

    fn right(&self) -> f32 {
        self.padding.right + self.border.right + self.margin.right
    }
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
    /// What is in it (`InlineBoxFragment::contents`).
    contents: Option<Box<InlineContents>>,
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
            contents: None,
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

#[cfg(test)]
mod tests {
    use computed_style::PseudoId;

    use gfx::NodeId;

    use text::ShapedText;

    use super::*;

    use crate::inline::source::TextSource;
    use crate::text::{TextContext, shape_single};

    /// A fragment's ink is each glyph's where it is, from the fragment's
    /// start on its baseline, with its text box: an ellipsis's dots, on
    /// the baseline and below it, reach the text box's top only with it.
    #[test]
    fn each_glyph_is_measured_where_it_is() {
        let cx = &mut TextContext::new(true);
        let style = Arc::new(ComputedStyle::default());
        let mut f = ellipsis_fragment(cx, &style);
        let TextGlyphs::Owned(glyphs) = &f.glyphs else {
            panic!("its own glyphs");
        };
        let id = glyphs[0].0;
        f.glyphs = TextGlyphs::Owned(Arc::from([
            (id, PointF::new(0.0, 0.0)),
            (id, PointF::new(30.0, 10.0)),
        ]));
        (f.x, f.baseline, f.visible_start, f.visible_advance) = (7.0, 3.0, 2.0, 1.0);
        f.measure_ink(&mut cx.fonts.glyph_ink);
        let font = &f.run.fonts[0];
        let glyph = cx
            .fonts
            .glyph_ink
            .strike(
                &font.font,
                f.font_size(),
                font.embolden,
                font.skew,
                &font.variations,
            )
            .glyph(id);
        let text_box = ::text::InkBounds {
            left: 2.0,
            top: -f.ascent(),
            right: 3.0,
            bottom: f.descent(),
        };
        let want = glyph.union(glyph.moved(30.0, 10.0)).union(text_box);
        assert!(glyph.top > -f.ascent(), "the dots are below the ascent");
        assert!(
            want.bottom > f.descent() && want.right > 30.0,
            "past its text box"
        );
        assert_eq!(
            f.ink,
            RectF::new(
                want.left,
                want.top,
                want.right - want.left,
                want.bottom - want.top
            )
        );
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
            ink: RectF::default(),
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
        // Its ink, which is measured from what is compared.
        same.ink = RectF::new(0.0, -9.0, 4.0, 12.0);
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
}
