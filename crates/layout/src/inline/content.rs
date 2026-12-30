//! An inline formatting context's content, prepared once ([`InlineContent`],
//! Blink's `InlineNode`): its items collected, their fonts found, the text
//! shaped and cut into the items lines are broken from; and the breaking of
//! its lines at a width, around floats.

use super::break_lines::InlineLayout;
use super::collect::{
    InlineItem, OBJECT_REPLACEMENT, RunItem, collapse_white_space, insert_bidi_controls,
    is_bidi_control,
};
use super::fragments::{Edge, SharedRuns, ellipsis_fragment, hyphen_fragment};
use super::items::{
    BREAK_TOLERANCE, BreakReason, FloatTrial, InlineBreakToken, LaidOutItem, LaidOutLine, LineArgs,
    LineHeightSpec, PreparedItem, SoftHyphens, SpanStyle, TabStops, TextStyles, VerticalAlign,
};
use super::source::TextSource;
use crate::fragment::{SharedTextRun, TextFragment};
use crate::text::{SpanFonts, TextContext, normal_line_height, shape_single};
use computed_style::{
    ComputedStyle, Display, Hyphens, LengthPercentage, LineHeight, OverflowWrap, PseudoId,
    TextAlign, UnicodeBidi, WhiteSpaceCollapse, WordBreak,
};
use gfx::NodeId;
use gfx::{PointF, SizeF};
use std::collections::VecDeque;
use std::sync::Arc;
use taffy::{AvailableSpace, RunMode};
use text::{AnalysisOptions, BaseDirection, LineBreakRule, ShapeInput};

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
    ) -> AtomicLayout {
        self.lay_out_in(id, space, height, RunMode::PerformLayout)
    }

    /// [`Self::lay_out`], or with `RunMode::ComputeSize` only how large it
    /// would be: the box keeps the layout it has.
    fn lay_out_in(
        &mut self,
        id: taffy::NodeId,
        space: AvailableSpace,
        height: Option<f32>,
        run_mode: RunMode,
    ) -> AtomicLayout;

    /// Atomic inline `id`'s min-content or max-content contribution: its
    /// margin box's width, only measured; `height` as in `lay_out`.
    fn width(&mut self, id: taffy::NodeId, space: AvailableSpace, height: Option<f32>) -> f32;

    /// What `floats` add to the content's min-content or max-content
    /// width: the widest, or those beside each other side by side;
    /// `height` as in `lay_out`.
    fn float_widths(
        &mut self,
        floats: &[taffy::NodeId],
        space: AvailableSpace,
        height: Option<f32>,
    ) -> f32;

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
    pub(super) styles: Vec<(Arc<ComputedStyle>, Option<Owner>)>,
    /// Where each run's text is in its text node, by its brush
    /// (Blink's `OffsetMapping`): for the boxes of a part of a text node.
    pub(super) sources: Vec<Option<Arc<TextSource>>>,
    /// Each run's span among the layout's, by its brush: whose font its
    /// text is measured with.
    pub(super) spans: Vec<u32>,
    /// Where each `<br>`'s newline is in the processed text (bytes), the
    /// brush of its run, and the `<br>`: a line ending in one ends
    /// in a `<br>`, not in a newline of its text.
    pub(super) breaks: Vec<(u32, u32, NodeId)>,
    pub(super) layout: InlineLayout,
    text_align: TextAlign,
    /// The containing block's `text-indent`, resolved when the lines are
    /// broken (a percentage of the width they are broken at).
    text_indent: LengthPercentage,
    /// The inline elements with an edge here, in tree order.
    pub(super) elements: Vec<InlineElement>,
    /// Where each element starts and ends among the tags (its start and
    /// end tags' indexes; `None`: before this content, after it), the
    /// tags' bytes in the text, and each run's first byte by its brush:
    /// what is in which element, in the text's order, which a line's
    /// visual order (bidi) doesn't keep.
    pub(super) element_spans: Vec<(Option<usize>, Option<usize>)>,
    pub(super) tag_bytes: Vec<usize>,
    pub(super) run_ranges: Vec<std::ops::Range<usize>>,
    /// Whether each run, by its brush, is bidi control characters
    /// (`insert_bidi_controls`): read by the bidi algorithm, not content
    /// (Blink's opaque `kBidiControl` items): not drawn, hit or counted.
    pub(super) controls: Vec<bool>,
    /// The atomic inlines' boxes, in order.
    pub(super) atomics: Vec<taffy::NodeId>,
    /// The out-of-flow boxes whose static position is here, in order, with
    /// the `display` they had before they were blockified.
    pub(super) out_of_flow: Vec<(taffy::NodeId, Display)>,
    /// The floats here, in order, with their margin boxes as last laid
    /// out and where the lines last placed them, from the content box.
    floats: Vec<InlineFloat>,
    /// What percentages in the edges resolve against: the containing
    /// block's width the boxes were last sized in, or 0 with none.
    pub(super) percent_base: f32,
    /// The space the inline items were last sized in; `None` once an
    /// atomic inline changed.
    sized_for: Option<AvailableSpace>,
    /// The containing block's height for the atomic inlines' percentages,
    /// if definite: the block's content box's.
    pub(super) height: Option<f32>,
    /// The width and the floats the lines were last broken beside, and the
    /// size they took: breaking beside them again changes nothing while the
    /// boxes keep their sizes.
    pub(super) broken: Option<(Option<f32>, FloatBands, SizeF)>,
    /// The width the lines were broken at, the floats beside them and
    /// [`Self::height`] when they were last laid out for real: their
    /// fragments are made from lines broken there, again only if something
    /// has been measured since (taffy's block formatting context is gone by
    /// then).
    laid_out: (Option<f32>, FloatBands, Option<f32>),
    /// The narrowest and widest the content can be, once asked: flex and
    /// the intrinsic size keywords ask often. Only an atomic inline
    /// changes it in place (a new style in place is only one that changes
    /// what is painted).
    content_widths: Option<(f32, f32)>,
    /// The ellipsis `text-overflow` ends an overflowing line with, and a
    /// line clamp its last line, shaped in the block's style, at x 0 on
    /// baseline 0; `None` when the block does neither.
    pub(super) ellipsis: Option<TextFragment>,
    /// The hyphen a line broken after a soft hyphen ends with, by the
    /// brush of the soft hyphen's run, shaped in its style at x 0 on
    /// baseline 0: for each run with a soft hyphen whose `hyphens` isn't
    /// `none`; empty without any.
    pub(super) hyphens: Vec<Option<TextFragment>>,
    /// What the fragments of each run's text (its brush) share, made as
    /// the first of them is and kept for the lines after it and the
    /// layouts after this one: a paragraph broken into lines again makes
    /// none.
    pub(super) shared_runs: SharedRuns,
    /// Whether `text-overflow` truncates the lines that overflow.
    pub(super) truncates: bool,
    /// The line a line clamp ends with an ellipsis: the lines after it are
    /// hidden, laid out but not painted or hit (Blink's line clamp's
    /// `IsHiddenForPaint`). Set by the clamp container's layout.
    pub(super) clamp: Option<usize>,
}

pub(super) struct InlineElement {
    pub(super) node: Owner,
    pub(super) style: Arc<ComputedStyle>,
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
        let run_ranges: Vec<std::ops::Range<usize>> =
            runs.iter().map(|(range, ..)| range.clone()).collect();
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
        let locales = runs
            .iter()
            .map(|(_, style, ..)| style.font.locale.as_deref());
        cx.resolve_text(&text, locales);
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
            text_indent: container.rare_inherited.text_indent.clone(),
            elements,
            element_spans,
            tag_bytes,
            run_ranges,
            controls,
            atomics,
            out_of_flow,
            floats,
            percent_base: 0.0,
            sized_for: None,
            height: None,
            broken: None,
            laid_out: (None, FloatBands::default(), None),
            content_widths: None,
            ellipsis,
            hyphens,
            shared_runs: SharedRuns::default(),
            truncates,
            clamp: None,
        })
    }

    /// Appends the processed text of every visible run belonging to `node`
    /// (excluding bidi control runs and pseudo-element runs), in logical order
    /// (HTML § 3.2.6.1 rendered text collection).
    pub(crate) fn rendered_text_for_node(&self, node: NodeId, out: &mut String) {
        self.rendered_text_for_node_range(node, 0, u32::MAX, false, out);
    }

    /// Appends the processed text of visible runs belonging to `node` whose
    /// source characters intersect `start_utf16..end_utf16`. When
    /// `skip_user_select_none` is true, runs whose computed `user-select` is
    /// `None` are omitted (used by `Selection.toString()` and copy).
    pub(crate) fn rendered_text_for_node_range(
        &self,
        node: NodeId,
        start_utf16: u32,
        end_utf16: u32,
        skip_user_select_none: bool,
        out: &mut String,
    ) {
        if start_utf16 >= end_utf16 {
            return;
        }
        for (brush, source) in self.sources.iter().enumerate() {
            if self.controls.get(brush).copied().unwrap_or(false) {
                continue;
            }
            let Some(source) = source.as_ref() else {
                continue;
            };
            if source.node != node {
                continue;
            }
            let style = &self.styles[brush].0;
            if style.visibility != computed_style::Visibility::Visible {
                continue;
            }
            if skip_user_select_none
                && style.rare_inherited.user_select == computed_style::UserSelect::None
            {
                continue;
            }
            if let Some(range) = self.run_ranges.get(brush)
                && let Some(slice) = source.byte_range_for_utf16(
                    start_utf16,
                    end_utf16,
                    &self.layout.text,
                    range.clone(),
                )
            {
                out.push_str(&self.layout.text[slice]);
            }
        }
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
            if self.holds_boxes() {
                self.atomics_changed();
            }
        }
    }

    /// Whether atomic inlines or floats are among the content.
    pub(crate) fn holds_boxes(&self) -> bool {
        !(self.atomics.is_empty() && self.floats.is_empty())
    }

    /// A list item's outside marker reaches `ascent` above its baseline,
    /// which is the first line's: the line goes down for one that is taller.
    pub(crate) fn set_marker_ascent(&mut self, ascent: Option<f32>) {
        if ascent != self.layout.marker_ascent {
            self.layout.marker_ascent = ascent;
            self.broken = None;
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

    /// Gives the ellipsis `style`, that of the block whose lines it ends,
    /// which differs from the one it was shaped in only in what is
    /// painted (Blink paints it in the block's style): unlike a hyphen,
    /// which takes its run's style as the lines are made into fragments,
    /// it keeps the style it was shaped in.
    pub(crate) fn set_container_style(&mut self, style: &Arc<ComputedStyle>) {
        if let Some(ellipsis) = &mut self.ellipsis {
            ellipsis.run = Arc::new(SharedTextRun {
                style: style.clone(),
                ..SharedTextRun::clone(&ellipsis.run)
            });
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
                    *width = Edge::of(&self.elements[*element].style, 0.0).side(*left);
                }
                PreparedItem::Atomic {
                    atomic_index,
                    width,
                    ..
                } => {
                    *width = atomics.width(self.atomics[*atomic_index], space, height);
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
            self.laid_out = (*width, beside.clone(), self.height);
        }
    }

    /// The width the lines were broken at (`None` for no limit), the floats
    /// beside them and the block's height, if definite, when they were last
    /// laid out for real.
    pub(crate) fn laid_out(&self) -> (Option<f32>, &FloatBands, Option<f32>) {
        (self.laid_out.0, &self.laid_out.1, self.laid_out.2)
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
        let indent = indent_px(&self.text_indent, width);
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
        let indent = indent_px(&self.text_indent, None);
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
            min = min.max(atomics.float_widths(&floats, AvailableSpace::MinContent, self.height));
            max += atomics.float_widths(&floats, AvailableSpace::MaxContent, self.height);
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
}

/// Whether `style`'s `direction` is `rtl`: its start edge on the right.
pub(crate) fn is_rtl(style: &ComputedStyle) -> bool {
    style.rare_inherited.direction == computed_style::Direction::Rtl
}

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
        line_height: LineHeightSpec::of(style),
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
    match &style.box_data.vertical_align {
        Css::Baseline => VerticalAlign::Baseline,
        Css::Sub => VerticalAlign::Sub,
        Css::Super => VerticalAlign::Super,
        Css::TextTop => VerticalAlign::TextTop,
        Css::TextBottom => VerticalAlign::TextBottom,
        Css::Middle => VerticalAlign::Middle,
        Css::Top => VerticalAlign::Top,
        Css::Bottom => VerticalAlign::Bottom,
        Css::Length(length) => {
            let mut line_height = || match style.line_height {
                LineHeight::Px(px) => px,
                LineHeight::Number(n) => LineHeight::number_px(n, style.font.size),
                LineHeight::Normal => normal_line_height(cx, style),
            };
            VerticalAlign::Length(match length {
                LengthPercentage::Px(px) => *px,
                LengthPercentage::Percent(p) => line_height() * *p / 100.0,
                LengthPercentage::Calc { px, percent: p, .. } => *px + line_height() * *p / 100.0,
                LengthPercentage::Expr(expr) => expr.evaluate(line_height()),
            })
        }
    }
}

/// `text-indent` in px for lines broken at `width` (`None`: no definite
/// width, a percentage is 0).
fn indent_px(indent: &LengthPercentage, width: Option<f32>) -> f32 {
    let percent = |percent: f32| width.map_or(0.0, |width| width * percent / 100.0);
    match indent {
        LengthPercentage::Px(px) => *px,
        LengthPercentage::Percent(p) => percent(*p),
        LengthPercentage::Calc { px, percent: p, .. } => *px + percent(*p),
        LengthPercentage::Expr(expr) => expr.evaluate(width.unwrap_or(0.0)),
    }
}

#[cfg(test)]
mod tests {

    use super::*;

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
}
