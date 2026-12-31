//! `blink::PaintController`: what paint keeps from one paint to the next,
//! so a box whose painting didn't change takes its display items from the
//! last paint instead of painting them again (`DrawingRecorder::
//! UseCachedDrawingIfPossible`), and a stacking context nothing in which
//! changed takes all its items, without being walked
//! (`SubsequenceRecorder::UseCachedSubsequenceIfPossible`).
//!
//! The fragment tree is immutable, and layout keeps a box's fragment while
//! nothing about it changed, so whether a box paints the same is mostly
//! whether it is the same fragment, painted at the same place under the
//! same property tree state. A box whose fragment is new only because one
//! below changed (one without lines) is compared by what it paints itself
//! from: its style, size, border, padding and image (a bitmap or an SVG
//! image). Blink's `PaintInvalidator` decides the same with flags from
//! style and layout and a comparison of the geometry in pre-paint.
//!
//! A stacking context paints the same if it is the same fragment (so is
//! all in it), pre-paint didn't walk it again since the last paint (so its
//! nodes are the same; their matrices change what is painted only through
//! the cull rects), no child frame is in it, no element in it waits to
//! paint anew (one that does marks the stacking contexts it was painted
//! in, out to the root: Blink's `PaintLayer::SetNeedsRepaint` up the
//! ancestors), and it would judge its boxes as it did: the cull rect of
//! each state it judged one in, and of those the stacking contexts in it
//! did, is the same (Blink repaints a `PaintLayer` whose cull rect
//! changed, `CullRectUpdater`'s `SetFragmentCullRect`).
//!
//! What each box and stacking context painted is kept across paints, the
//! boxes' items placed from their stacking context's start, so a stacking
//! context taken whole changes nothing kept but where its items start
//! (Blink keeps it on each `DisplayItemClient` and `PaintLayer`). So are
//! the targets for hit testing each recorded, which go with the items. A
//! box keeps what it painted until its stacking context is painted again:
//! one culled then keeps what it painted before, which is no longer there.

use std::ops::Range;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use gfx::{NodeId, NodeIdHashSet, PointF, SizeF};
use layout::{BoxFragment, GlyphInk};
use rustc_hash::FxHashMap;

use crate::cull_rect::{
    self, Changes, CullInputs, CullRects, Judged, LineCull, ScrollRecords, Viewport,
};
use crate::{FragmentProperties, PaintArtifact, PaintImages, PrePaint, table_part, theme};

/// Which paint an artifact is from: the items it copied say which paint
/// they came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintId(u64);

impl PaintId {
    pub(crate) fn next() -> Self {
        static IDS: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);
        Self(IDS.get_next())
    }
}

/// The items an artifact copied from the paint before it, unchanged: that
/// paint, and for each item its index there (`None` if painted anew).
#[derive(Debug, Clone, PartialEq)]
pub struct CachedItems {
    pub from: PaintId,
    pub indices: Vec<Option<usize>>,
}

/// Where a stacking context's items and hit-test targets start.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Start {
    pub(crate) items: usize,
    pub(crate) hits: usize,
}

/// The last paint's items and targets a box takes, in that paint.
#[derive(Debug, Clone)]
pub(crate) struct CachedBox {
    pub(crate) backgrounds: Range<usize>,
    pub(crate) text: Range<usize>,
    pub(crate) text_hits: Range<usize>,
    /// Its line-phase items held a child frame's: not to take as they were.
    pub(crate) child_frame: bool,
    /// How it judged its lines and where each ended, if it skipped any.
    pub(crate) line_ends: Option<Box<LineEnds>>,
}

/// Where a box's lines' items and targets ended, from the first line it
/// painted to the last (one between it skipped painting none), placed from
/// where its line-phase items and targets start: kept for a box that
/// skipped lines, which, painted again at another cull rect, takes the
/// items of the lines it paints both times from them, and paints only
/// those newly in (Blink takes each item from the last paint by its id,
/// `PaintController::UseCachedItemIfPossible`; Firefox builds only the
/// display list of what a moved displayport newly takes in). Boxed where
/// kept: a box of every box painted has room for it, and few skip lines.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineEnds {
    /// Which lines it painted.
    pub(crate) lines: LineCull,
    pub(crate) first: usize,
    /// Where line `first` starts, then where each ends.
    pub(crate) ends: Vec<(usize, usize)>,
}

impl LineEnds {
    /// Where line `line`'s items and targets are, if it painted any.
    pub(crate) fn of(&self, line: usize) -> Option<(Range<usize>, Range<usize>)> {
        let at = line.checked_sub(self.first)?;
        let (&(items, hits), &(items_end, hits_end)) =
            (self.ends.get(at)?, self.ends.get(at.checked_add(1)?)?);
        Some((items..items_end, hits..hits_end))
    }
}

/// What one box painted, and what it painted it from.
pub(crate) struct PaintedBox {
    /// Keeps the fragment, and so the address it is found by, alive.
    pub(crate) fragment: Arc<BoxFragment>,
    pub(crate) properties: FragmentProperties,
    /// Its background went to the canvas.
    pub(crate) skips_background: bool,
    /// The stacking context it was painted in, by its root's address: its
    /// items are placed from that one's start.
    pub(crate) owner: *const BoxFragment,
    /// Its background and border, in the background phase.
    pub(crate) backgrounds: Range<usize>,
    /// Its image and lines, in the line phase.
    pub(crate) text: Range<usize>,
    /// Its lines' targets, in the hit-test data, placed the same way.
    pub(crate) text_hits: Range<usize>,
    /// Hit testing goes into it: it isn't in a child frame whose iframe
    /// hit testing doesn't find.
    pub(crate) hit_testable: bool,
    /// It is an iframe that showed a child frame.
    pub(crate) child_frame: bool,
    /// Which of its lines it paints, judged with it (all, for one culled
    /// or without lines), and where each ended if it skipped any.
    pub(crate) lines: LineCull,
    pub(crate) line_ends: Option<Box<LineEnds>>,
    /// Some of its items are under other states than its own two (a
    /// background that moves with something else, `background-attachment`):
    /// they are painted anew.
    pub(crate) apart: bool,
    /// While painting it: what it took from the last paint.
    pub(crate) cached: Option<CachedBox>,
    /// Nothing of it showed, nor of what is in it but stacked: it painted
    /// nothing, and its phases after the background's skip it.
    pub(crate) culled: bool,
    /// The paint that painted its stacking context, and it: its items are
    /// there while that is the last to have (`Subsequence::walked`).
    pub(crate) walked: PaintId,
}

/// What a stacking context painted (Blink's subsequence of a
/// `PaintLayer`).
pub(crate) struct Subsequence {
    /// Keeps the fragment, and so the address it is found by, alive.
    pub(crate) fragment: Arc<BoxFragment>,
    /// The paint its items are last in, and where; its targets too.
    pub(crate) paint: PaintId,
    pub(crate) items: Range<usize>,
    pub(crate) hits: Range<usize>,
    /// The last paint that painted it, not taking it whole: the boxes it
    /// painted then are the ones whose items are in it.
    pub(crate) walked: PaintId,
    /// The cull rects it, and the stacking contexts in it, judged their own
    /// boxes at when walked: where they are in its paint's
    /// ([`Previous::judged`]).
    pub(crate) judged: Range<usize>,
    /// The stacking contexts painted in it.
    pub(crate) nested: Vec<*const BoxFragment>,
    /// The out-of-flow boxes painted in it, at any depth: where their
    /// parents place them, but walked by pre-paint as their containing
    /// blocks' children, which may be outside it, so one may have other
    /// properties while it doesn't.
    pub(crate) out_of_flow: Vec<Arc<BoxFragment>>,
    /// The one it was painted in.
    pub(crate) parent: Option<*const BoxFragment>,
    /// The box whose background went to the canvas, as it was painted.
    pub(crate) skip_background: Option<NodeId>,
    /// Hit testing went into it.
    pub(crate) hit_testable: bool,
}

/// What the paints keep of each box and stacking context, from paint to
/// paint.
#[derive(Default)]
pub(crate) struct PaintCache {
    pub(crate) boxes: FxHashMap<*const BoxFragment, PaintedBox>,
    pub(crate) subsequences: FxHashMap<*const BoxFragment, Subsequence>,
    /// The element boxes' fragments, by element (not its pseudo-elements').
    pub(crate) by_node: FxHashMap<NodeId, *const BoxFragment>,
    /// How many boxes were kept after the last pruning.
    kept: usize,
}

impl PaintCache {
    /// Where the items and targets of `painted`'s stacking context started
    /// in paint `paint`, if they are last there and `painted`'s are in them:
    /// it painted when its stacking context last did. (A box looked up in a
    /// paint is in the stacking context it was in, not painted yet: the same
    /// fragment stays under its parent, and a moved element is styled again,
    /// which its new fragment doesn't take items with.)
    fn start_of(&self, painted: &PaintedBox, paint: PaintId) -> Option<Start> {
        let subsequence = self.subsequences.get(&painted.owner)?;
        (subsequence.paint == paint && subsequence.walked == painted.walked).then_some(Start {
            items: subsequence.items.start,
            hits: subsequence.hits.start,
        })
    }

    /// The out-of-flow boxes painted in the stacking contexts `nested`
    /// (each painted in one), and in those in them.
    pub(crate) fn out_of_flow_in(&self, nested: &[*const BoxFragment]) -> Vec<Arc<BoxFragment>> {
        let mut out = Vec::new();
        for address in nested {
            let subsequence = &self.subsequences[address];
            if subsequence.fragment.style.is_out_of_flow() {
                out.push(subsequence.fragment.clone());
            }
            out.extend(subsequence.out_of_flow.iter().cloned());
        }
        out
    }

    /// Stacking context `root`'s items, targets and cull rects, and those of
    /// the ones in it, are now in paint `paint`, `by` further on; `root` in
    /// `parent`.
    pub(crate) fn moved(
        &mut self,
        root: *const BoxFragment,
        parent: Option<*const BoxFragment>,
        paint: PaintId,
        by: Shift,
    ) {
        let subsequence = self
            .subsequences
            .get_mut(&root)
            .expect("a subsequence painted");
        subsequence.parent = parent;
        subsequence.paint = paint;
        let shift = |range: &Range<usize>, by: isize| {
            range.start.saturating_add_signed(by)..range.end.saturating_add_signed(by)
        };
        subsequence.items = shift(&subsequence.items, by.items);
        subsequence.hits = shift(&subsequence.hits, by.hits);
        subsequence.judged = shift(&subsequence.judged, by.judged);
        for nested in subsequence.nested.clone() {
            self.moved(nested, Some(root), paint, by);
        }
    }

    /// The stacking contexts the elements in `invalidated` were painted
    /// in, and those around them; `None` if one wasn't painted in a box of
    /// its own.
    fn repaint(
        &self,
        invalidated: &NodeIdHashSet,
    ) -> Option<rustc_hash::FxHashSet<*const BoxFragment>> {
        let mut repaint = rustc_hash::FxHashSet::default();
        for node in invalidated {
            let painted = self.boxes.get(self.by_node.get(node)?)?;
            let mut at = Some(painted.owner);
            while let Some(address) = at
                && repaint.insert(address)
            {
                at = self.subsequences.get(&address).and_then(|s| s.parent);
            }
        }
        Some(repaint)
    }

    /// Lets go of what gone fragments painted, once the boxes kept are
    /// twice those kept after the last pruning. A fragment is gone when
    /// `pre`, the pre-paint just painted from, has no record of it. (Not
    /// when only this holds it: a gone fragment holds its children, so
    /// they'd stay until a later pruning, one level of a gone tree each,
    /// and what is kept, and so when to prune next, would keep growing.)
    fn prune(&mut self, pre: &PrePaint) {
        if self.boxes.len() <= self.kept.saturating_mul(2).max(1024) {
            return;
        }
        self.boxes.retain(|&address, _| pre.has_record(address));
        self.subsequences
            .retain(|&address, _| pre.has_record(address));
        let boxes = &self.boxes;
        self.by_node
            .retain(|_, address| boxes.contains_key(address));
        self.kept = self.boxes.len();
    }
}

/// How far a stacking context's items, targets and cull rects moved, each
/// from where they were in the last paint to where they are in this one.
#[derive(Clone, Copy)]
pub(crate) struct Shift {
    pub(crate) items: isize,
    pub(crate) hits: isize,
    pub(crate) judged: isize,
}

/// The last paint, as the next one finds it.
pub(crate) struct Previous {
    pub(crate) artifact: Arc<PaintArtifact>,
    /// The elements to paint anew, whatever else says.
    pub(crate) invalidated: NodeIdHashSet,
    /// The stacking contexts they were painted in, out to the root; `None`
    /// if one wasn't found (an inline element's), when none is taken whole.
    pub(crate) repaint: Option<rustc_hash::FxHashSet<*const BoxFragment>>,
    /// The pre-paint it was painted from (`PrePaint::generation`).
    pub(crate) pre: (PaintId, u64),
    /// The cull rects its stacking contexts judged their own boxes at, in
    /// paint order (`Subsequence::judged`).
    pub(crate) judged: Vec<Judged>,
    /// What its states' cull rects were worked out from: the next paint
    /// tells by it whose changed.
    pub(crate) cull_inputs: CullInputs,
}

impl Previous {
    /// What `fragment`, at `properties`, painted last time, if it would
    /// paint the same now: its background-phase and line-phase items, and
    /// its lines' targets.
    pub(crate) fn cached(
        &self,
        cache: &PaintCache,
        fragment: &Arc<BoxFragment>,
        properties: &FragmentProperties,
        skips_background: bool,
        hit_testable: bool,
    ) -> Option<CachedBox> {
        if self.is_invalidated(fragment) {
            return None;
        }
        let address = Arc::as_ptr(fragment);
        let painted = match cache.boxes.get(&address) {
            Some(painted) => painted,
            // A new fragment: the same painting only if it has no lines
            // (laid out again, or restyled, if it has), it is of the same
            // box (whose items name it: one built again paints anew, as a
            // new `LayoutObject` does) and what it paints itself from is
            // the same. Not a table part's: it paints from where its
            // children are too (a table's border goes around its grid, not
            // its captions; a row's background is painted in its cells; an
            // empty cell may paint nothing). Nor one with a background
            // clipped to its text: that is painted from what is in it.
            None if fragment.lines.is_empty()
                && fragment.pseudo.is_none()
                && table_part(fragment).is_none()
                && !fragment.style.has_text_clipped_background() =>
            {
                let old = cache.boxes.get(cache.by_node.get(&fragment.node?)?)?;
                let (a, b) = (&old.fragment, fragment);
                // Not the role: what it changes (whose background goes to
                // the canvas) is compared below. Not the border and
                // padding: the border's widths are the style's, and the
                // padding changes only an image's content box, which is
                // in its size (`box-sizing` aside, a replaced element is
                // sized by its content box). Not the gradient it shows,
                // which is the style's. A native look paints its
                // control's state too, which isn't in its style, a range's
                // how far its thumb is and a progress bar's its position; a
                // fieldset's border has a gap where its legend is.
                let same = a.lines.is_empty()
                    && a.layout_box == b.layout_box
                    && Arc::ptr_eq(&a.style, &b.style)
                    && a.size == b.size
                    && a.rare == b.rare
                    && a.image == b.image
                    && a.svg_image == b.svg_image
                    && a.control_state == b.control_state
                    && theme::slider_value_end(a) == theme::slider_value_end(b);
                if !same {
                    return None;
                }
                old
            }
            None => return None,
        };
        if painted.culled
            || painted.apart
            || painted.properties != *properties
            || painted.skips_background != skips_background
            || painted.hit_testable != hit_testable
        {
            return None;
        }
        let start = cache.start_of(painted, self.artifact.id)?;
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "the box's items, at `start` in the artifact being painted, are in it"
        )]
        let at = |start: usize, range: &Range<usize>| start + range.start..start + range.end;
        Some(CachedBox {
            backgrounds: at(start.items, &painted.backgrounds),
            text: at(start.items, &painted.text),
            text_hits: at(start.hits, &painted.text_hits),
            child_frame: painted.child_frame,
            line_ends: painted.line_ends.clone(),
        })
    }

    /// Whether stacking context `root` paints as it did last time, with
    /// `skip_background` going to the canvas: then its items and targets
    /// are those of its subsequence there.
    pub(crate) fn subsequence<'c>(
        &self,
        cache: &'c PaintCache,
        pre: &PrePaint,
        root: &BoxFragment,
        skip_background: Option<NodeId>,
        hit_testable: bool,
    ) -> Option<&'c Subsequence> {
        let address = root as *const BoxFragment;
        if self
            .repaint
            .as_ref()
            .is_none_or(|repaint| repaint.contains(&address))
        {
            return None;
        }
        let subsequence = cache.subsequences.get(&address)?;
        (subsequence.paint == self.artifact.id
            && subsequence.skip_background == skip_background
            && subsequence.hit_testable == hit_testable
            && pre.unchanged_since(root, self.pre)
            && subsequence
                .out_of_flow
                .iter()
                .all(|fragment| pre.unchanged_since(fragment, self.pre)))
        .then_some(subsequence)
    }
}

impl Previous {
    /// Whether `fragment`, an inline element on its lines, or a table's
    /// column or column group (whose backgrounds are among its items: a
    /// table paints its columns' in their cells; Blink's `LayoutTableColumn::
    /// ImageChanged` invalidates the table), is to paint anew.
    fn is_invalidated(&self, fragment: &BoxFragment) -> bool {
        if self.invalidated.is_empty() {
            return false;
        }
        let contains =
            |node: Option<NodeId>| node.is_some_and(|node| self.invalidated.contains(&node));
        // A run's element too: text right in an anonymous block, or in an
        // inline element with no box of its own on the line, has no other
        // node here (a selection over it changes); and a `<br>` ending a
        // line (a selection over it too).
        contains(fragment.node)
            || fragment.lines.iter().any(|line| {
                line.boxes
                    .iter()
                    .any(|inline_box| self.invalidated.contains(&inline_box.node))
                    || line.runs.iter().any(|run| contains(run.node))
                    || line
                        .end
                        .as_ref()
                        .is_some_and(|end| end.br().is_some_and(|br| contains(Some(br))))
            })
            || fragment.columns.iter().any(|column| contains(column.node))
    }
}

/// `blink::PaintController` for one document: the last paint, to take the
/// items of what didn't change from.
#[derive(Default)]
pub struct PaintController {
    previous: Option<Previous>,
    cache: PaintCache,
    /// What paints anew next time ([`Self::invalidate`]).
    invalidated: NodeIdHashSet,
    /// The blocks whose caret changed ([`Self::invalidate_caret`]).
    carets: NodeIdHashSet,
    /// What the last paint snapped to: at another, nothing is the same.
    device_scale_factor: f32,
    /// How many boxes the last paint walked, how many stacking contexts it
    /// took whole, how many boxes it culled, and how many cull rects the
    /// stacking contexts taken whole had judged at it worked out again.
    walked: (usize, usize, usize, usize),
    /// Where paint records what the scrollers the compositor scrolls show.
    scroll_records: ScrollRecords,
}

impl PaintController {
    /// Paints the fragment tree (see [`crate::paint`]), taking from the last
    /// paint the items of each box that paints the same, and of each
    /// stacking context nothing in which changed.
    pub fn paint(
        &mut self,
        layout_view: &Arc<BoxFragment>,
        pre: &PrePaint,
        document_size: SizeF,
        images: &dyn PaintImages,
        glyph_ink: &mut GlyphInk,
    ) -> Arc<PaintArtifact> {
        if pre.device_scale_factor != self.device_scale_factor {
            self.previous = None;
            self.cache = PaintCache::default();
            self.device_scale_factor = pre.device_scale_factor;
        }
        if let Some(previous) = &mut self.previous {
            previous.invalidated = std::mem::take(&mut self.invalidated);
            previous.repaint = if self.carets.is_empty() {
                self.cache.repaint(&previous.invalidated)
            } else {
                // Walked to, but not painted anew.
                let mut walked = previous.invalidated.clone();
                walked.extend(self.carets.iter().copied());
                self.cache.repaint(&walked)
            };
        }
        self.invalidated.clear();
        self.carets.clear();
        let scrollers = crate::composited_scrollers(&pre.trees);
        let moves = cull_rect::moved_by_compositor_with(&pre.trees, &scrollers);
        let expansions = self.scroll_records.expansions(&pre.trees, &scrollers);
        let cull_inputs = CullInputs::of(&pre.trees, &moves, &expansions);
        let changes = self
            .previous
            .as_ref()
            .map_or_else(Changes::default, |previous| {
                Changes::between(&previous.cull_inputs, &cull_inputs)
            });
        let (artifact, walked, judged) = crate::paint_with(
            layout_view,
            pre,
            document_size,
            images,
            glyph_ink,
            self.previous.as_ref(),
            &mut self.cache,
            CullRects::with_moves(moves, cull_inputs.expansions()),
            &changes,
        );
        let artifact = Arc::new(artifact);
        self.walked = walked;
        self.cache.prune(pre);
        self.previous = Some(Previous {
            artifact: artifact.clone(),
            invalidated: NodeIdHashSet::default(),
            repaint: Some(Default::default()),
            pre: pre.generation(),
            judged,
            cull_inputs,
        });
        artifact
    }

    /// Before a paint: where it is to record what the scrollers the
    /// compositor scrolls show, the containers that are layers in `pre`
    /// (`composited`, by scroll node) scrolled to `offsets` (by element;
    /// none: the scroll origin), and the frame's `viewport` with its offset.
    /// Each keeps the record it has until scrolled far enough toward what
    /// that doesn't record, to where the new one reaches far enough past it
    /// (Blink's `CullRect::HasScrolledEnough` and `ChangedEnough`); one new,
    /// or of other bounds, records where it is. Whether a record changed:
    /// then the frame is to be painted again, and the stacking contexts
    /// with boxes under that scroller are walked. Without this, paint
    /// records all a scroller shows.
    pub fn update_scroll_records(
        &mut self,
        pre: &PrePaint,
        composited: &[bool],
        offsets: &crate::ScrollOffsets,
        viewport: Option<(&Viewport, PointF)>,
    ) -> bool {
        self.scroll_records
            .update(&pre.trees, composited, offsets, viewport)
    }

    /// The elements in `nodes` paint anew next time, whatever else says
    /// they'd paint the same (Blink's `SetShouldDoFullPaintInvalidation`):
    /// an image their background shows has loaded.
    pub fn invalidate(&mut self, nodes: impl IntoIterator<Item = NodeId>) {
        self.invalidated.extend(nodes);
    }

    /// Drops the cached previous paint so the next paint walks the tree fresh
    /// while preserving `scroll_records` (fallback when an invalidated item
    /// has no element client `NodeId`).
    pub fn invalidate_all(&mut self) {
        self.previous = None;
    }

    /// The caret in the boxes of the elements in `blocks` came, went,
    /// moved or blinked: the stacking contexts they are in are walked
    /// next time, not taken whole, but the boxes take what they painted
    /// themselves, and paint only the caret anew (Blink's
    /// `CaretDisplayItemClient` is a client of its own).
    pub fn invalidate_caret(&mut self, blocks: impl IntoIterator<Item = NodeId>) {
        self.carets.extend(blocks);
    }

    /// What the last paint painted, if there was one.
    pub fn last_artifact(&self) -> Option<&Arc<PaintArtifact>> {
        self.previous.as_ref().map(|previous| &previous.artifact)
    }

    /// How many boxes the last paint walked, and how many stacking
    /// contexts it took whole from the paint before. For tests.
    pub fn walked_for_testing(&self) -> (usize, usize) {
        (self.walked.0, self.walked.1)
    }

    /// How many of the boxes the last paint walked it culled: nothing of
    /// them could show, and it went no further into them. For tests.
    pub fn culled_for_testing(&self) -> usize {
        self.walked.2
    }

    /// How many of the cull rects the stacking contexts the last paint took
    /// whole had judged their boxes at it worked out again to compare, their
    /// states' nodes, or those they are under, having changed. For tests.
    pub fn rechecked_for_testing(&self) -> usize {
        self.walked.3
    }

    /// A controller with no last paint, recording what the scrollers the
    /// compositor scrolls show as this one does: its paint is what painting
    /// everything gives, with the same records. For tests.
    pub fn with_same_records_for_testing(&self) -> Self {
        Self {
            scroll_records: self.scroll_records.clone(),
            ..Self::default()
        }
    }

    /// How many boxes' and stacking contexts' paintings are kept for the
    /// next paint. For tests.
    pub fn kept_for_testing(&self) -> (usize, usize) {
        (self.cache.boxes.len(), self.cache.subsequences.len())
    }
}
