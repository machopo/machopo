//! Breaking an inline content's items into lines ([`InlineLayout`], Blink's
//! `LineBreaker`): one line at a time at a width, by a cursor that can go
//! back to a line's start.

// Named by the documentation only.
#[cfg(doc)]
use super::items::LaidOutItem;
use super::items::{
    BREAK_TOLERANCE, BreakReason, InlineBreakToken, LaidOutLine, LineArgs, LineMetrics,
    PreparedItem, SoftHyphens, SpanStyle, TrialLine, VerticalAlign, tab_advance,
};
use super::line_box::{
    BoxMetricsSave, LineBoxMetrics, StyleMetrics, align_line, resolve_style_metrics,
};
use computed_style::{OverflowWrap, TextAlign};
use std::ops::{ControlFlow, Range};
use std::sync::Arc;
use text::{
    Cluster, ClusterPosition, Clusters, FontContext, LineRoom, PlainEnd, RunSpacing, ScaledMetrics,
    ShapedText,
};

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
pub(super) struct StretchStart {
    /// The cluster stopped the stretch before it, which was taken from
    /// here: it is one that stretch wasn't to take.
    pub(super) stopped_the_last: bool,
    /// Its run has no `letter-spacing` and no `word-spacing`: those are
    /// added to each cluster as it is read, and aren't in where the glyphs
    /// end.
    pub(super) unspaced: bool,
    /// Its style wraps: a stretch takes each of the text's line break
    /// opportunities for a place the line may end. One that doesn't takes
    /// none of them (Blink's `LineBreaker::HandleText` takes all of an
    /// item that isn't `auto_wrap_`).
    pub(super) wraps: bool,
    /// The cluster before it wrapped. A stretch is of clusters that wrap
    /// after one that does, or of ones that don't after one that doesn't:
    /// where the two meet a line may end before a cluster that doesn't
    /// wrap, and not before one that does.
    pub(super) after_wrap: bool,
    /// It follows an open tag that took the opportunity before it, to stay
    /// with it.
    pub(super) glued: bool,
    /// What the soft hyphen before it, if it follows one, does to a line
    /// that ends there.
    pub(super) after_soft_hyphen: SoftHyphens,
}

impl StretchStart {
    #[inline]
    pub(super) fn takes_stretch(self) -> bool {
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
pub(super) struct WrapState {
    /// Whether the cluster before wraps: a line doesn't end between one
    /// that doesn't and the next.
    pub(super) prev_wrap: bool,
    /// Whether the cluster before is a space `break-spaces` keeps, which a
    /// line may end after.
    prev_was_break_space: bool,
    /// Whether an open tag took the opportunity before what comes next, to
    /// stay with it.
    pub(super) glue_next: bool,
    /// What the soft hyphen before does to a line that ends here, if what
    /// is before is one.
    pub(super) soft_hyphen: SoftHyphens,
}

/// Whether a line may end before a cluster.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum EndBefore {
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
    pub(super) fn at_the_narrowest(self, anywhere: bool) -> Option<SoftHyphens> {
        match self {
            EndBefore::Opportunity(after) => Some(after),
            EndBefore::InWord if anywhere => Some(SoftHyphens::Break),
            EndBefore::InWord | EndBefore::No => None,
        }
    }
}

impl WrapState {
    pub(super) fn new() -> Self {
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
    pub(super) fn before_cluster(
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
    pub(super) fn after_cluster(&mut self, break_space: bool, soft_hyphen: SoftHyphens) {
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
    pub(super) fn before_atomic(&mut self, breaks_before: bool, wraps: bool) -> bool {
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
    pub(super) fn before_open_tag(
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

/// Intermediate logical line representation produced by `try_line` and turned
/// into a [`LaidOutLine`] with visual coordinates in [`InlineLayout::finish_breaking`].
///
/// What a [`TrialLine`] holds for the layout, kept from
/// [`InlineLayout::commit_line`] until the lines are finished: the line's
/// metrics and its items in logical order.
#[derive(Debug, PartialEq)]
pub(super) struct CommittedLine {
    pub(super) metrics: LineMetrics,
    pub(super) break_reason: BreakReason,
    pub(super) text_range: Range<usize>,
    pub(super) slices: Vec<CommittedSlice>,
    pub(super) subtree_offsets: Vec<(u32, f32)>,
    pub(super) break_run: Option<(usize, u32)>,
    pub(super) soft_hyphen_style: Option<u32>,
}

/// The part of a [`PreparedItem`] a line takes, in logical order (Blink's
/// `InlineItemResult`): a text item's clusters on this line, or the whole
/// of any other item.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum CommittedSlice {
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
    pub(super) fn bidi_level(&self) -> u8 {
        match *self {
            Self::Text { bidi_level, .. }
            | Self::Atomic { bidi_level, .. }
            | Self::Edge { bidi_level, .. }
            | Self::OutOfFlow { bidi_level, .. }
            | Self::Float { bidi_level, .. } => bidi_level,
        }
    }
}

/// Shaped inline formatting context ready for intrinsic width measurement and
/// line breaking at any width (Blink's `InlineNode` + `InlineItemsData`).
pub(crate) struct InlineLayout {
    pub(super) text: String,
    pub(super) shaped: Arc<ShapedText>,
    /// Precomputed scaled font metrics for each shaped run.
    run_metrics: Vec<ScaledMetrics>,
    pub(super) span_styles: Vec<SpanStyle>,
    pub(super) style_metrics: Vec<StyleMetrics>,
    /// The metrics of each span's first available font: `None` where its
    /// families have no font.
    font_metrics: Vec<Option<ScaledMetrics>>,
    /// How far above the first line's baseline what is beside it reaches
    /// (`InlineContent::set_marker_ascent`).
    pub(super) marker_ascent: Option<f32>,
    pub(super) items: Vec<PreparedItem>,
    pub(super) base_level: u8,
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
            marker_ascent: None,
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
    pub(super) fn try_line_by(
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
        if start.is_first_line
            && let Some(ascent) = self.marker_ascent
        {
            trial.state.box_metrics.reach_up(ascent);
        }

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
    pub(super) fn spacing_of(&self, first_run: usize) -> RunSpacing {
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
    pub(super) fn soft_wrap_opportunity_after(
        &self,
        item_idx: usize,
        prev_was_break_space: bool,
    ) -> bool {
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
}

/// Whether `cluster` is hangable space/tab/ideographic-space (CSS Text 4
/// §4.3.2; U+00A0 NBSP never hangs).
#[inline]
pub(super) fn is_hangable_space(slice: &str, cluster: Cluster<'_>) -> bool {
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
