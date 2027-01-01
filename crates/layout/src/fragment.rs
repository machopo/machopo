//! The immutable fragment tree, layout's output (`blink::PhysicalBoxFragment`).
//! Plain data off the GC heap: fragments point back to DOM nodes by id.

use std::fmt::Write;
use std::sync::Arc;

use computed_style::{BorderStyle, ComputedStyle, CounterSymbol, Gradient, PseudoId, Sides};
use gfx::NodeId;
use gfx::{Color, FontData, ImageData, PointF, RectF, SizeF};
use smallvec::SmallVec;

use crate::svg::SvgFragment;

/// One box's layout result.
#[derive(Debug, Clone, PartialEq)]
pub struct BoxFragment {
    /// The element that generated the box; `None` for the `LayoutView`
    /// (the initial containing block) and anonymous blocks.
    pub node: Option<NodeId>,
    /// The pseudo-element of `node` that generated it, if one did: hit
    /// testing finds the element, but it isn't the element's own box.
    pub pseudo: Option<PseudoId>,
    /// Its box's index in its document's box tree (Blink's `LayoutObject`,
    /// the client of the display items it paints): what tells its items
    /// from those of the other boxes of its element (an anonymous block
    /// has the element it is in, a pseudo-element's box its element). The
    /// same in each of the box's fragments while the box is in the tree;
    /// a box made after it is gone may take it.
    pub layout_box: u32,
    pub role: BoxRole,
    pub style: Arc<ComputedStyle>,
    /// It floats (CSS 2 § 9.5): a float in a block container, not a flex or
    /// grid item, whose `float` does nothing. Painted whole after the
    /// backgrounds of the blocks around it, before their lines (CSS 2
    /// Appendix E step 5).
    pub floating: bool,
    /// The border box.
    pub size: SizeF,
    pub padding: Sides<f32>,
    pub border: Sides<f32>,
    pub margin: Sides<f32>,
    /// Its block-level children; or, if it is an inline formatting
    /// context's root, its atomic inlines, which its lines place. Then the
    /// out-of-flow boxes it is the containing block of, laid out against
    /// it, wherever they are below it.
    pub children: Vec<FragmentLink>,
    /// The out-of-flow boxes whose parent it is, where they are in tree
    /// order among its children: what they paint with, in the stacking
    /// context and under the effects of the elements around them there,
    /// though they are laid out against their containing blocks, whose
    /// children they are (Blink paints by its `PaintLayer` tree, which
    /// follows the layout tree, not the containing blocks).
    pub out_of_flow: Vec<OutOfFlowPlace>,
    /// On the `LayoutView` fragment, the visible top-layer boxes (each
    /// element's `::backdrop`, if any, followed by the element itself) in top
    /// layer rendering order. Empty on all other fragments. Painted after the
    /// root stacking context and hit-tested in reverse before it.
    pub top_layer: Vec<Arc<BoxFragment>>,
    /// Whether this fragment is a top-layer element or `::backdrop` mounted
    /// directly under `LayoutView` (establishes an isolated stacking context
    /// painted via `LayoutView::top_layer`, outside `stacking_children`).
    pub top_layer_box: bool,
    /// The line boxes, if this box is an inline formatting context's root.
    pub lines: Vec<LineFragment>,
    /// Which of `lines` each inline element has boxes on.
    pub inline_lines: InlineLines,
    /// A replaced element's image, drawn into its content box; `None` for
    /// other boxes, and while the image is loading or broken.
    pub image: Option<ImageData>,
    /// A gradient drawn into its content box: `content`'s, or a marker's
    /// `list-style-image`'s.
    pub gradient: Option<Arc<Gradient>>,
    /// A counter style's symbol, drawn as a shape: a bullet, or a
    /// `<summary>`'s triangle.
    pub symbol: Option<CounterSymbol>,
    /// A canvas's box (Blink's `LayoutHTMLCanvas`): paint draws its 2D
    /// context's bitmap in its content box, which the canvas, not layout,
    /// has.
    pub canvas: bool,
    /// A `<video>`'s box (Blink's `LayoutVideo`): paint leaves a place for its
    /// pictures, which its player has.
    pub video: bool,
    /// An outermost `<svg>`'s content, laid out in its content box.
    pub svg: Option<Arc<SvgFragment>>,
    /// An SVG image drawn into its content box: the renderer's number for
    /// it, which paints it at that size.
    pub svg_image: Option<u64>,
    /// Where a replaced element's content (an image, a canvas's bitmap,
    /// an SVG image) is drawn, from the border box's origin: its content
    /// box, or where `object-fit` and `object-position` put it (which may
    /// reach past the content box); where a symbol's shape is in its line;
    /// `None` for other boxes, and for an outermost `<svg>`, which lays its
    /// content out by its `viewBox`.
    pub object_rect: Option<RectF>,
    /// A table's column groups and columns, which have no fragments of
    /// their own: their backgrounds are painted in the cells they span.
    pub columns: Vec<TableColumn>,
    /// Hidden by layout: a collapsed table row (`visibility: collapse`),
    /// and a cell all of whose columns are collapsed. Neither it nor what is
    /// in it is painted or hit, though they are laid out (Blink's
    /// `IsHiddenForPaint`).
    pub hidden: bool,
    /// `position: fixed` with no box around it its containing block (a
    /// `transform` or layout or paint containment makes one): laid out
    /// against the viewport, it doesn't scroll with the document (Blink's
    /// `LayoutBox::IsFixedToView`). One a box around contains scrolls with
    /// it, under it in this tree.
    pub fixed_to_viewport: bool,
    /// Built while collecting children of a `display: inline` element (e.g.
    /// block-in-inline or an atomic inline nested in a `<span>`). Such a box
    /// is not a direct DOM child of its containing block fragment and must
    /// flatten any `perspective` on that block (CSS Transforms 2 §3).
    pub inside_inline: bool,
    /// How far it reaches for the boxes around it, from its border box's
    /// origin: its border box, with its lines and what the boxes in it
    /// reach unless it clips them; nowhere if it is fixed to the viewport
    /// (what Blink's `ScrollableOverflowCalculator` adds for a child,
    /// `ScrollableOverflowForPropagation`, without the transforms). Kept
    /// when the fragment is made, from its children's: a scroll container's
    /// overflow and the document's size are asked for after every layout,
    /// and walking the subtree each time costs more than the layout of a
    /// small change.
    pub(crate) reach: crate::Reach,
    /// Where it and what is in it paint, from its border box's origin
    /// (Blink's ink overflow; `ink::of_box`): its border box with its outer
    /// shadows and outline, its lines' ink (the text, its decorations and
    /// shadows, where a selection over it draws; the inline elements'
    /// boxes), its SVG or replaced content's, and the ink of its children
    /// that aren't stacked (paint walks into those from it; a stacked one
    /// it paints from its stacking context), cut where it clips them, grown
    /// by its `filter`. In CSS px, before paint snaps to device pixels.
    /// Kept when the fragment is made, from its children's; by its own
    /// origin, so it stays as it is when the fragment is moved. Paint
    /// records nothing for it, or for the boxes it walks into from it,
    /// outside it (debug builds check, with what snapping may add).
    pub ink: RectF,
    /// A box below it is sticky with an inset (Blink's
    /// `PropagatedData::sticky_descendants`): what moves as a scrollport
    /// scrolls is found under the boxes that say so.
    pub sticky_below: bool,
    /// An inline element on its lines has a background fixed to the viewport
    /// (`background-attachment`), which pre-paint makes nodes for: it asks of
    /// each box it passes, and few have one. Set with its ink, which looks at
    /// each such element's style.
    pub fixed_background_on_lines: bool,
    /// It is stacked (`ComputedStyle::is_stacked`; Blink's
    /// `LayoutObject::IsStacked`): painted apart from the normal flow, from
    /// its stacking context's lists. Kept with the fragment, as
    /// `stacking_context` is: paint and hit testing ask of each box they
    /// pass, and the style's answer is behind another pointer, and compares
    /// the clip path.
    pub stacked: bool,
    /// It is a stacking context (`ComputedStyle::is_stacking_context`;
    /// Blink's `LayoutObject::IsStackingContext`).
    pub stacking_context: bool,
    /// A stacked box is below it, where its stacking context finds the ones
    /// in it: through its children that aren't out of flow and the
    /// out-of-flow boxes it places (where their parents place them), not
    /// into stacking contexts, which have their own. Finding them walks only
    /// into the boxes that say so, the paths Blink's `PaintLayer` tree keeps
    /// (LayoutNG's `HasFloatingDescendantsForPaint` does the same for
    /// floats). Kept when the fragment is made, from its children's.
    pub stacked_below: bool,
    /// Something below it is mixed with what is under it (`mix-blend-mode`)
    /// in the stacking context that is this box or that it is in, which is a
    /// group of its own then, for the mixing to end there (Blink's
    /// `PaintLayer::HasNonIsolatedDescendantWithBlendMode`). Kept when the
    /// fragment is made, from its children's, as `stacked_below` is.
    pub blends_below: bool,
    /// It, or something below it if it is no stacking context, is mixed with
    /// what is under it in the stacking context around it. Kept for the box
    /// around it to ask, few boxes being so and the style being behind
    /// another pointer.
    pub blends: bool,
    /// What its `clip-path` clips it and what is in it to, from its border
    /// box's top left corner; `None` for nothing.
    pub clip_path: Option<crate::ClipPaths>,
    /// A table with collapsed borders, or one of its cells: its border is
    /// part of them, which the table paints (Blink's
    /// `HasCollapsedBorders`); `empty-cells` does nothing.
    pub border_collapsed: bool,
    /// A cell with collapsed borders that it, its row or its row group
    /// paints apart from its table (positioned, a stacking context): the
    /// backgrounds painted in it stay inside its border, not to cover the
    /// borders its table painted before (Blink's
    /// `TableCellBackgroundClipper`).
    pub background_inside_border: bool,
    /// A table's collapsed borders, which it paints after its cells'
    /// backgrounds.
    pub collapsed_borders: Option<Arc<CollapsedBorders>>,
    /// What only a few boxes have.
    pub rare: Option<Arc<RareBox>>,
    /// For a box with a native look, the states it shows.
    pub control_state: Option<ControlState>,
    /// Whether this fragment is a text control's UA shadow inner editor, which
    /// reserves 1 CSS px at the inline end of its scrollable overflow so a
    /// trailing caret remains visible when scrolled to the end (Blink's
    /// `kCaretWidth`).
    pub is_inner_editor: bool,
}

/// What only a few boxes have, and none two of: kept apart, for the others,
/// made and copied by the thousand, not to be larger for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RareBox {
    /// Where a fieldset's rendered legend is on its border.
    Legend(LegendOnBorder),
    /// The position of a progress bar with a native look, if it is known
    /// (`Cx::progress_position`).
    ProgressBar(f64),
}

/// What a rendered legend makes of its fieldset's decoration (HTML, "The
/// fieldset and legend elements"; Blink's `FieldsetPaintInfo`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegendOnBorder {
    /// How far down the fieldset's border box its border, background and
    /// shadows start: the legend reaches over them.
    pub border_start: f32,
    /// Where the border isn't painted, from the border box's corner: as wide
    /// as the legend is where it was laid out, and as far down as it takes
    /// room. Nor is it above that.
    pub cutout: RectF,
}

/// The states a box's native look shows, as its element has them (Blink's
/// `ControlStates`, which `LayoutTheme::ControlStatesForNode` reads at
/// paint): a part of a control's UA shadow tree (its clear button, its
/// slider thumb) is checked, disabled or read-only as its control, hovered
/// and pressed as itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlState {
    pub checked: bool,
    pub indeterminate: bool,
    pub disabled: bool,
    pub read_only: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
}

/// A table's collapsed borders as its layout resolved and placed them
/// (Blink's `TableBorders` with `CollapsedTableBordersGeometry`).
#[derive(Debug, Clone, PartialEq)]
pub struct CollapsedBorders {
    pub rows: usize,
    pub columns: usize,
    /// For each slot of the grid, and one more row and column, the edge on
    /// its left, then the one on its top.
    pub edges: Vec<CollapsedBorder>,
    /// From the table's border box: each row's top, then the last's bottom.
    pub row_offsets: Vec<f32>,
    /// Each column's left, then the last's right.
    pub column_offsets: Vec<f32>,
}

/// One edge of a table's collapsed borders: the border that won it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollapsedBorder {
    pub width: f32,
    /// As collapsed borders draw it: `inset` is `ridge` there, `outset`
    /// `groove`.
    pub style: BorderStyle,
    pub color: Color,
    /// When the box it is from was visited: at a joint between two
    /// otherwise equal edges, the lower order's is drawn.
    pub box_order: u32,
}

impl CollapsedBorder {
    /// Whether it draws anything (Blink's `CanPaint`).
    pub fn can_paint(&self) -> bool {
        self.style.is_drawn() && self.width > 0.0
    }
}

/// A table's column or column group where its table laid it out (Blink's
/// `TableFragmentData::ColumnGeometry`): its columns' extent, across the
/// rows.
#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub node: Option<NodeId>,
    pub style: Arc<ComputedStyle>,
    /// A column group's: painted under its columns'.
    pub group: bool,
    /// From the table's border box.
    pub rect: RectF,
}

/// A line box (`blink::PhysicalLineBoxFragment`). Coordinates are relative
/// to the border box of the block the line is in.
#[derive(Debug, Clone, PartialEq)]
pub struct LineFragment {
    /// From the alignment offset, without white space hanging at the end.
    pub rect: RectF,
    pub runs: Vec<TextFragment>,
    /// The part on this line of each inline element with content or an
    /// edge on it, in tree order.
    pub boxes: Vec<InlineBoxFragment>,
    /// The atomic inlines on this line, in order.
    pub atomic_inlines: Vec<AtomicInline>,
    /// Hidden by a line clamp: a line after the clamped one, laid out but
    /// neither painted nor hit, nor what is on it (Blink's
    /// `IsHiddenForPaint`).
    pub hidden: bool,
    /// How it ends, and the box a selection over its end draws (Blink
    /// paints a selected line end as a space's box): `None` for a line
    /// without text.
    pub end: Option<LineEnd>,
    /// How far it and what is painted with it reach in the block
    /// direction, from the block's border box's origin: its box (an empty
    /// one is where it is), the ink of its runs, its inline elements'
    /// boxes and its end, and that of the atomic inlines painted on it
    /// (Blink's ink overflow of a line box `FragmentItem`, which its
    /// painter tests in the block direction only: soft wraps and `<br>`s
    /// draw past it in the other, `PaintLineBoxChildItems`). Paint skips a
    /// line outside what it records, as it does a box by its
    /// `BoxFragment::ink`. Set with the block's ink, once the atomic
    /// inlines' fragments are made.
    pub ink_top: f32,
    pub ink_bottom: f32,
}

/// How a line ends (`LineFragment::end`), and the box a selection over
/// its end draws.
#[derive(Debug, Clone, PartialEq)]
pub struct LineEnd {
    /// The box's width: a space's advance in the font of the text before
    /// it, or the `<br>`'s.
    pub width: f32,
    /// That font's baseline, ascent and descent: the box is as tall as
    /// that or the line, whichever reaches further, as selected text is.
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    /// The style its colors are from, and the element it is painted as:
    /// the text's, or the `<br>`'s (whose element is the block's).
    pub style: Arc<ComputedStyle>,
    pub node: Option<NodeId>,
    pub(crate) at: LineEndAt,
}

/// What ends a line, as layout leaves it: what depends on the clusters of
/// the text before it is worked out when asked, as few lines' ends are
/// ever selected or have the caret.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LineEndAt {
    /// A `<br>`, its box at `x`.
    Break {
        br: NodeId,
        x: f32,
    },
    /// A newline kept in the text, its box where it is or where an atomic
    /// inline last on the line ends.
    Newline {
        text: TextEnd,
        atomic_end: Option<f32>,
    },
    /// A soft wrap after the text, or the end of the content.
    Wrap(TextEnd),
    End(TextEnd),
}

/// The text a line ends with: its node, the line's last run with text in
/// it (which of the line's runs: its clusters are that run's, its left
/// edge, and where its content ends, white space hanging past the line
/// aside), and where the run's part of the data starts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TextEnd {
    pub(crate) node: NodeId,
    pub(crate) run: usize,
    pub(crate) x: f32,
    pub(crate) end: f32,
    pub(crate) start: u32,
    /// The white space hanging past the line's content: a newline after
    /// it is that much further.
    pub(crate) hanging: f32,
}

impl TextEnd {
    /// Its run's clusters (`TextFragment::clusters`), among its line's
    /// `runs`.
    fn clusters<'a>(&self, runs: &'a [TextFragment]) -> &'a [TextCluster] {
        runs.get(self.run).map_or(&[], TextFragment::clusters)
    }

    /// The last cluster that starts before the content's end.
    fn last_kept<'a>(&self, runs: &'a [TextFragment]) -> Option<&'a TextCluster> {
        self.clusters(runs)
            .iter()
            .rev()
            .find(|cluster| self.x + cluster.x < self.end)
    }
}

impl LineEnd {
    /// Where the box is: after the line's text, before the edges of the
    /// elements that end with it (Chrome 152). `runs` are its line's.
    pub fn x(&self, runs: &[TextFragment]) -> f32 {
        match &self.at {
            LineEndAt::Break { x, .. } => *x,
            LineEndAt::Newline { text, atomic_end } => atomic_end.unwrap_or_else(|| {
                text.clusters(runs)
                    .last()
                    .map_or(text.end, |newline| text.x + newline.x)
            }),
            LineEndAt::Wrap(text) | LineEndAt::End(text) => text.end,
        }
    }

    /// How far left and right its box may be (`Self::x` for its left
    /// edge), without working out the clusters that place a newline's:
    /// that is between its run's start and its content's end, white space
    /// hanging past that taken in.
    pub(crate) fn reach(&self) -> (f32, f32) {
        let (left, right) = match &self.at {
            LineEndAt::Break { x, .. }
            | LineEndAt::Newline {
                atomic_end: Some(x),
                ..
            } => (*x, *x),
            LineEndAt::Newline {
                text,
                atomic_end: None,
            } => (text.x, text.end + text.hanging),
            LineEndAt::Wrap(text) | LineEndAt::End(text) => (text.end, text.end),
        };
        (left, right + self.width)
    }

    /// What ends the line, whose runs `runs` are.
    pub fn kind(&self, runs: &[TextFragment]) -> LineEndKind {
        match &self.at {
            LineEndAt::Break { br, .. } => LineEndKind::Break(*br),
            LineEndAt::Newline { text, .. } => LineEndKind::Newline {
                text: text.node,
                offset: text
                    .clusters(runs)
                    .last()
                    .map_or(text.start, |newline| newline.start),
            },
            // White space hanging past the line has no room: its clusters
            // are where the run ends.
            LineEndAt::Wrap(text) => LineEndKind::Wrap {
                text: text.node,
                offset: text
                    .last_kept(runs)
                    .map_or(text.start, |cluster| cluster.end),
            },
            LineEndAt::End(text) => LineEndKind::End {
                text: text.node,
                offset: text
                    .last_kept(runs)
                    .map_or(text.start, |cluster| cluster.end),
            },
        }
    }

    /// The `<br>` that ends the line, if one does: without working out the
    /// rest of what ends it.
    pub fn br(&self) -> Option<NodeId> {
        match self.at {
            LineEndAt::Break { br, .. } => Some(br),
            _ => None,
        }
    }

    /// The text node whose text ends the line, if one does: without working
    /// out where in it.
    pub fn text(&self) -> Option<NodeId> {
        match &self.at {
            LineEndAt::Break { .. } => None,
            LineEndAt::Newline { text, .. } | LineEndAt::Wrap(text) | LineEndAt::End(text) => {
                Some(text.node)
            }
        }
    }
}

/// What ends a line, which says when a selection is over its end. The
/// offsets are in the data of text node `text`, the line's last (UTF-16).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineEndKind {
    /// A soft wrap after the text up to `offset` (white space hanging past
    /// it isn't): a selection from before `offset` to past it is over it.
    Wrap { text: NodeId, offset: u32 },
    /// The end of the content, after the text up to `offset`: a selection
    /// from before `offset` on to what is laid out after the text node is
    /// over it, one ending in the node isn't.
    End { text: NodeId, offset: u32 },
    /// A newline kept in the text, at `offset`: a selection with it in is
    /// over it.
    Newline { text: NodeId, offset: u32 },
    /// A `<br>`: a selection with it in is over it.
    Break(NodeId),
}

/// An atomic inline (an `inline-block`, an `<img>`) on a line: one of the
/// block's children, its fragment whole, painted where it comes in the
/// line (a box item of Blink's `FragmentItems`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtomicInline {
    /// Its index in the block's `children`.
    pub child: usize,
    /// Paints right before `runs[paint_before]`, as inline boxes do,
    /// after the first `after_boxes` of `boxes` and before the others: in
    /// tree order, after the elements it is in and those before it, and
    /// before those that start after it.
    pub paint_before: usize,
    pub after_boxes: usize,
    /// Hidden by `text-overflow`: laid out, not painted or hit (Blink's
    /// `LayoutObject::IsTruncated`).
    pub hidden: bool,
}

/// An inline element's box on one line (a `blink::PhysicalBoxFragment` of
/// an inline box). An element that wraps has one per line, sliced
/// (`box-decoration-break: slice`): only the first has its start border
/// and padding, only the last its end ones.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineBoxFragment {
    pub node: NodeId,
    /// The pseudo-element of `node` the box is, if it is one.
    pub pseudo: Option<PseudoId>,
    pub style: Arc<ComputedStyle>,
    /// The border box's part on this line: horizontally from its start
    /// edge (or its first content here) to its end edge (or its last);
    /// vertically the font's content area plus padding and border, which
    /// may reach into the lines around it.
    pub rect: RectF,
    /// The border to draw on this line: the start or end side is 0 unless
    /// the element starts or ends here.
    pub border: Sides<f32>,
    /// The padding on this line, the same way: what its content box is.
    pub padding: Sides<f32>,
    /// Whether the element starts on this line (its start edge, border
    /// and corners are here), and whether it ends on it.
    pub first: bool,
    pub last: bool,
    /// Paints right before `runs[paint_before]` (after them all when it is
    /// `runs.len()`), so the line paints in tree order as CSS 2 Appendix E
    /// says: an element's background and border, then its text and its
    /// children's boxes in order.
    pub paint_before: usize,
    /// What of the line is in the element, if its background is clipped to
    /// its text (`background-clip: text`), which paint then draws; `None`
    /// if it isn't. Bidi may have put other text between, so where it
    /// starts and ends doesn't say.
    pub contents: Option<Box<InlineContents>>,
}

/// What of a line an inline element's box on it has in it, in the elements
/// in it too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InlineContents {
    /// The runs, by their index in the line's.
    pub runs: Vec<usize>,
    /// The atomic inlines, as `AtomicInline::child`.
    pub atomics: Vec<usize>,
}

/// How far a join of a text's stroke may reach, in half stroke widths,
/// before it is beveled: Skia's default, which Blink strokes text with.
pub const TEXT_STROKE_MITER_LIMIT: f32 = 4.0;

impl TextFragment {
    /// How far its stroke (`-webkit-text-stroke`), which is centered on
    /// its glyphs' outlines, may draw past them: as far as a miter join
    /// goes. 0 without one.
    pub fn stroke_reach(&self) -> f32 {
        self.style().rare_inherited.text_stroke_width / 2.0 * TEXT_STROKE_MITER_LIMIT
    }

    /// The run moved by `by`: its glyphs and clusters are placed from its
    /// start.
    pub(crate) fn translate(&mut self, by: PointF) {
        self.x += by.x;
        self.baseline += by.y;
    }

    /// Calls `f` with the id and origin (on the baseline) of each of its
    /// first `count` glyphs, placed as asked: paint places every glyph of
    /// every run in each paint, so this is a plain loop (Blink's
    /// `ShapeResult::ForEachGlyph`).
    pub fn for_each_glyph(&self, count: usize, mut f: impl FnMut(u32, PointF)) {
        let (x, baseline) = (self.x, self.baseline);
        match &self.glyphs {
            TextGlyphs::Shaped(span) => {
                let mut offset = 0.0;
                let mut emitted: usize = 0;
                span.for_each_glyph(&self.run.shaped, |g| {
                    if emitted < count {
                        f(
                            g.id,
                            PointF::new(x + (g.x_offset + offset), baseline + g.y_offset),
                        );
                        offset += g.advance;
                        emitted = emitted.saturating_add(1);
                    }
                });
            }
            TextGlyphs::Owned(glyphs) => {
                for &(id, at) in glyphs.iter().take(count) {
                    f(id, PointF::new(x + at.x, baseline + at.y));
                }
            }
        }
    }

    /// Each glyph `text-overflow` doesn't hide (`hidden_before`,
    /// `hidden_from`), as [`Self::for_each_glyph`]: in the order they are
    /// drawn, whatever fonts they are in
    /// ([`Self::for_each_font_of_visible_glyphs`]).
    pub fn for_each_visible_glyph(&self, mut f: impl FnMut(u32, PointF)) {
        let mut index = 0_usize;
        self.for_each_glyph(self.hidden_from.unwrap_or(usize::MAX), |id, at| {
            if index >= self.hidden_before {
                f(id, at);
            }
            index = index.saturating_add(1);
        });
    }

    /// Measures [`Self::ink`] with the ink of glyphs kept in `glyph_ink`
    /// (Blink's `InkOverflow::ComputeTextInkOverflow`): each glyph
    /// `text-overflow` doesn't hide where it is, in its font at the text's
    /// size, with the text box. It goes over the glyphs as the line is
    /// made (once, or twice for a font with glyphs not measured yet), and
    /// keeps none of their places: paint and hit testing place them as
    /// they draw or hit them.
    pub(crate) fn measure_ink(&mut self, glyph_ink: &mut text::GlyphInk) {
        self.ink = self.glyphs_ink(glyph_ink);
    }

    fn glyphs_ink(&self, glyph_ink: &mut text::GlyphInk) -> RectF {
        let size = self.font_size();
        let mut ink = text::InkBounds::EMPTY;
        self.for_each_stretch_in_a_font(|font, glyphs| {
            let mut strike =
                glyph_ink.strike(&font.font, size, font.embolden, font.skew, &font.variations);
            // Each glyph's as kept, with nothing measured in the walk (see
            // `StrikeInk::kept`); glyphs the strike hasn't measured yet
            // (the first text in it) are measured as the walk is made
            // again.
            let ink_of_font = self
                .visible_glyphs_ink(glyphs.clone(), |id| strike.kept(id))
                .or_else(|| self.visible_glyphs_ink(glyphs, |id| Some(strike.glyph(id))));
            ink = ink.union(ink_of_font.unwrap_or(text::InkBounds::EMPTY));
        });
        let ink = ink.union(text::InkBounds {
            left: self.visible_start,
            top: -self.ascent(),
            right: self.visible_start + self.visible_advance,
            bottom: self.descent(),
        });
        RectF::new(
            ink.left,
            ink.top,
            ink.right - ink.left,
            ink.bottom - ink.top,
        )
    }

    /// Where `glyphs` of those [`Self::for_each_visible_glyph`] gives put
    /// ink from its start on its baseline, each glyph's ink from its origin
    /// as `ink_of` gives it: `None` if it gives none for one.
    fn visible_glyphs_ink(
        &self,
        glyphs: std::ops::Range<usize>,
        mut ink_of: impl FnMut(u32) -> Option<text::InkBounds>,
    ) -> Option<text::InkBounds> {
        let (x, baseline) = (self.x, self.baseline);
        let (mut ink, mut index, mut all) = (text::InkBounds::EMPTY, 0_usize, true);
        self.for_each_visible_glyph(|id, at| {
            if glyphs.contains(&index) {
                match ink_of(id) {
                    Some(glyph) => ink = ink.union(glyph.moved(at.x - x, at.y - baseline)),
                    None => all = false,
                }
            }
            index = index.saturating_add(1);
        });
        all.then_some(ink)
    }

    /// Which of the visible glyphs ([`Self::for_each_visible_glyph`]) are
    /// of characters in `part` of its text node's data: of every cluster
    /// with one, as [`Self::x_range`] has the whole of a cluster. They are
    /// next to one another, the run being in one direction.
    pub fn visible_glyphs_of(&self, part: &std::ops::Range<u32>) -> std::ops::Range<usize> {
        let TextGlyphs::Shaped(span) = &self.glyphs else {
            return 0..0;
        };
        let mut of_part = 0..0;
        let mut index = 0_usize;
        let mut clusters = self.clusters().iter();
        span.for_each_glyph_count(&self.run.shaped, |glyphs| {
            let next = index.saturating_add(glyphs);
            if clusters
                .next()
                .is_some_and(|c| c.start < part.end && part.start < c.end)
            {
                if of_part.is_empty() {
                    of_part.start = index;
                }
                of_part.end = next;
            }
            index = next;
        });
        let visible = |index: usize| index.saturating_sub(self.hidden_before);
        visible(of_part.start)..visible(of_part.end)
    }

    /// Gives `f` from where to where each visible glyph's outline is within
    /// a line across the run, from `line.start` to `line.end` below its
    /// baseline: which glyph it is ([`Self::for_each_visible_glyph`]), and
    /// its leftmost and rightmost there, from the run's start (`x`; Blink's
    /// `Font::GetTextIntercepts`). Not of a glyph the line passes by, nor,
    /// unless `every_glyph`, of one whose character such a line is left
    /// whole at (`text-decoration-skip-ink`'s `all` and `auto`).
    pub fn for_each_crossing(
        &self,
        line: std::ops::Range<f32>,
        every_glyph: bool,
        glyph_ink: &mut text::GlyphInk,
        mut f: impl FnMut(usize, f32, f32),
    ) {
        // Glyphs of no text (an ellipsis) are cut at as any.
        let keeping = match &self.glyphs {
            TextGlyphs::Shaped(span) if !every_glyph => span.glyphs_keeping_line(&self.run.shaped),
            _ => text::GlyphsKeepingLine::None,
        };
        let keeps = |index: usize| match &keeping {
            text::GlyphsKeepingLine::None => false,
            text::GlyphsKeepingLine::All => true,
            text::GlyphsKeepingLine::Each(keep) => keep
                .get(index.saturating_add(self.hidden_before))
                .copied()
                .unwrap_or_default(),
        };
        if keeping == text::GlyphsKeepingLine::All {
            return;
        }
        let size = self.font_size();
        self.for_each_stretch_in_a_font(|font, glyphs| {
            // Its glyphs aren't drawn.
            if font.is_loading_fallback {
                return;
            }
            let mut strike =
                glyph_ink.strike(&font.font, size, font.embolden, font.skew, &font.variations);
            let mut index = 0_usize;
            self.for_each_visible_glyph(|id, at| {
                if glyphs.contains(&index) && !keeps(index) {
                    // The line from the glyph's origin, which may not be on
                    // the baseline.
                    let (x, up) = (at.x - self.x, at.y - self.baseline);
                    if let Some((left, right)) = strike.crossing(id, line.start - up, line.end - up)
                    {
                        f(index, x + left, x + right);
                    }
                }
                index = index.saturating_add(1);
            });
        });
    }

    /// Gives `f` each font the visible glyphs are drawn in, with which of
    /// them are ([`Self::for_each_font_of_visible_glyphs`]).
    fn for_each_stretch_in_a_font<'a>(
        &'a self,
        mut f: impl FnMut(&'a RunFont, std::ops::Range<usize>),
    ) {
        let mut fonts: SmallVec<[(&RunFont, usize); 1]> = SmallVec::new();
        self.for_each_font_of_visible_glyphs(|font, start| fonts.push((font, start)));
        let ends = fonts
            .iter()
            .skip(1)
            .map(|&(_, start)| start)
            .chain([usize::MAX]);
        for (&(font, start), end) in fonts.iter().zip(ends) {
            f(font, start..end);
        }
    }

    /// The fonts the glyphs [`Self::for_each_visible_glyph`] gives are
    /// drawn in: `f` is given the font of each stretch of them in one
    /// font, in the order they are drawn, and which of them the stretch
    /// starts with (Blink's `ShapeResultView::ForEachGlyph` gives each
    /// glyph's `SimpleFontData`). Shaped runs next to each other in one
    /// font are one stretch, and a font that draws none of them isn't
    /// given.
    ///
    /// This is asked apart from the glyphs: paint places every glyph of
    /// every run in each paint, and nearly every run is in one font, said
    /// here with nothing read.
    pub fn for_each_font_of_visible_glyphs<'a>(&'a self, mut f: impl FnMut(&'a RunFont, usize)) {
        if let [only] = &self.run.fonts[..] {
            #[cfg(debug_assertions)]
            self.for_each_font_start(|font, start| {
                assert_eq!((font, start), (only, 0), "the one font of a text");
            });
            f(only, 0);
            return;
        }
        self.for_each_font_start(f);
    }

    /// [`Self::for_each_font_of_visible_glyphs`], from the shaped runs
    /// the glyphs are of.
    fn for_each_font_start<'a>(&'a self, mut f: impl FnMut(&'a RunFont, usize)) {
        let visible = self.hidden_before..self.hidden_from.unwrap_or(usize::MAX);
        // Which of the visible glyphs the glyph at `index` is, or would be.
        let among = |index: usize| index.clamp(visible.start, visible.end.max(visible.start));
        let mut last: Option<&RunFont> = None;
        let mut index = 0_usize;
        match &self.glyphs {
            TextGlyphs::Shaped(span) => {
                let shaped = &self.run.shaped;
                span.for_each_part(shaped, |part| {
                    // The fonts are of every run the text is in.
                    let Some(font) = self.run.font_of(part.run_index) else {
                        debug_assert!(false, "a run of no font: {}", part.run_index);
                        return;
                    };
                    let start = among(index);
                    part.for_each_glyph(shaped, |_| index = index.saturating_add(1));
                    if among(index) > start && last.is_none_or(|last| last != font) {
                        f(font, start.saturating_sub(visible.start));
                        last = Some(font);
                    }
                });
            }
            TextGlyphs::Owned(glyphs) => {
                if let Some(font) = self.run.fonts.first()
                    && among(glyphs.len()) > among(0)
                {
                    f(font, 0);
                }
            }
        }
    }

    /// Its glyphs a font at a time, in the order they are drawn: each
    /// stretch of them in one font as it is drawn, with how many they are
    /// and what they advance by (Blink's `ShapeResultView` has a part for
    /// each run it is of). Runs next to each other in one font are one
    /// stretch, and a run of no glyph is none.
    pub fn font_runs(&self) -> Vec<FontRun<'_>> {
        let mut runs: Vec<FontRun<'_>> = Vec::new();
        match &self.glyphs {
            TextGlyphs::Shaped(span) => {
                let shaped = &self.run.shaped;
                span.for_each_part(shaped, |part| {
                    let Some(font) = self.run.font_of(part.run_index) else {
                        debug_assert!(false, "a run of no font: {}", part.run_index);
                        return;
                    };
                    let (mut glyphs, mut advance) = (0_usize, 0.0_f32);
                    part.for_each_glyph(shaped, |g| {
                        glyphs = glyphs.saturating_add(1);
                        advance += g.advance;
                    });
                    // A run of no glyph here (a soft hyphen's, a newline's)
                    // draws nothing in its font.
                    if glyphs == 0 {
                        return;
                    }
                    match runs.last_mut() {
                        Some(last) if last.font == font => {
                            last.glyphs = last.glyphs.saturating_add(glyphs);
                            last.advance += advance;
                        }
                        _ => runs.push(FontRun {
                            font,
                            glyphs,
                            advance,
                        }),
                    }
                });
            }
            TextGlyphs::Owned(glyphs) => {
                if let Some(font) = self.run.fonts.first() {
                    runs.push(FontRun {
                        font,
                        glyphs: glyphs.len(),
                        advance: self.advance,
                    });
                }
            }
        }
        runs
    }

    /// Its glyph ids and origins (on the baseline), placed when asked.
    pub fn glyphs(&self) -> std::vec::IntoIter<(u32, PointF)> {
        let mut glyphs = Vec::new();
        self.for_each_glyph(usize::MAX, |id, at| glyphs.push((id, at)));
        glyphs.into_iter()
    }

    /// Its clusters in order, placed from its start (`x`): the boxes of a
    /// part of the run (Blink's `ShapeResultView::LocalRect`). Worked out
    /// the first time they are asked for; none for a run of no text node.
    pub fn clusters(&self) -> &[TextCluster] {
        self.clusters
            .get_or_init(|| match (&self.glyphs, &self.run.text) {
                (TextGlyphs::Shaped(span), Some(text)) => text.clusters(span, &self.run.shaped),
                _ => Box::default(),
            })
    }

    /// Where its first cluster (in `clusters`' order) starts: from its
    /// clusters if they were worked out, else that one alone, so that a
    /// look at each run of an editing host (a caret's first place, as the
    /// host takes the focus) doesn't work out every cluster of its text.
    pub fn first_cluster_start(&self) -> Option<u32> {
        match (&self.glyphs, self.clusters.get()) {
            (_, Some(clusters)) => clusters.first().map(|cluster| cluster.start),
            (TextGlyphs::Shaped(span), None) => self
                .run
                .text
                .as_ref()
                .and_then(|text| text.first_cluster_start(span, &self.run.shaped)),
            (TextGlyphs::Owned(_), None) => None,
        }
    }

    /// Whether its clusters were worked out: layout leaves them to what
    /// asks for them, but for `text-overflow`.
    pub fn clusters_made(&self) -> bool {
        matches!(self.glyphs, TextGlyphs::Shaped(_)) && self.clusters.get().is_some()
    }

    pub fn font_size(&self) -> f32 {
        self.run.font_size
    }

    /// Its metrics, in px: ascent and descent from the baseline, and each
    /// decoration's offset (upwards from the baseline to its top edge) and
    /// thickness. Those of its style's first available font, not of the
    /// font its glyphs are of where that is a fallback: the text of one
    /// style is as tall and is decorated alike (Blink's text items take the
    /// primary font's).
    pub fn ascent(&self) -> f32 {
        self.run.ascent
    }

    pub fn descent(&self) -> f32 {
        self.run.descent
    }

    pub fn underline_offset(&self) -> f32 {
        self.run.underline_offset
    }

    pub fn underline_size(&self) -> f32 {
        self.run.underline_size
    }

    pub fn strikethrough_offset(&self) -> f32 {
        self.run.strikethrough_offset
    }

    pub fn strikethrough_size(&self) -> f32 {
        self.run.strikethrough_size
    }

    /// Whether this shaped run flows right-to-left (odd bidi level).
    pub fn is_rtl(&self) -> bool {
        matches!(&self.glyphs, TextGlyphs::Shaped(span) if span.is_rtl)
    }

    /// Its rendered clusters in visual left-to-right order with local border-box
    /// `(start, end, x_left, x_right)` spans (UTF-16 offsets, skipping CSS
    /// collapsed whitespace).
    pub fn visual_clusters(&self) -> Vec<(u32, u32, f32, f32)> {
        let clusters = self.clusters();
        let mut out = Vec::with_capacity(clusters.len());
        for (i, c) in clusters.iter().enumerate() {
            let x_left = self.x + c.x;
            let x_right = clusters
                .get(i.saturating_add(1))
                .map_or(self.x + self.advance, |next| self.x + next.x);
            out.push((c.start, c.end, x_left, x_right.max(x_left)));
        }
        out
    }

    /// The style of the text's element: color and decorations.
    pub fn style(&self) -> &Arc<ComputedStyle> {
        &self.run.style
    }
}

/// The same glyphs and clusters of the same text in the same font and
/// style at the same place, by value: a tree built again shapes its own.
/// The same span of the same shaped text is that without walking them.
impl PartialEq for TextFragment {
    fn eq(&self, other: &Self) -> bool {
        // Every field, so that a new one is compared or left out here.
        let Self {
            node,
            pseudo,
            source,
            run,
            glyphs,
            clusters: _,
            x,
            advance,
            hidden_from,
            hidden_before,
            visible_start,
            visible_advance,
            baseline,
            // Made of its glyphs, their fonts and what hides them, and its
            // metrics, all compared.
            ink: _,
        } = self;
        let same_glyphs = match (glyphs, &other.glyphs) {
            (TextGlyphs::Shaped(a), TextGlyphs::Shaped(b)) => {
                (Arc::ptr_eq(&run.shaped, &other.run.shaped) && a == b)
                    || (a.glyphs(&run.shaped) == b.glyphs(&other.run.shaped)
                        && a.clusters(&run.shaped) == b.clusters(&other.run.shaped))
            }
            (TextGlyphs::Owned(a), TextGlyphs::Owned(b)) => a == b,
            _ => false,
        };
        *node == other.node
            && *pseudo == other.pseudo
            && *source == other.source
            && *x == other.x
            && *advance == other.advance
            && *hidden_from == other.hidden_from
            && *hidden_before == other.hidden_before
            && *visible_start == other.visible_start
            && *visible_advance == other.visible_advance
            && *baseline == other.baseline
            && (Arc::ptr_eq(run, &other.run) || run.same_but_shaped(&other.run))
            && same_glyphs
    }
}

/// Where a text run's glyphs come from.
#[derive(Debug, Clone)]
pub(crate) enum TextGlyphs {
    /// A span of its paragraph's shaped text (its run's), which its lines
    /// share (Blink's `ShapeResultView` of a `ShapeResult`).
    Shaped(text::GlyphSpan),
    /// Its own glyph ids and origins, from its start on its baseline: a
    /// soft hyphen's hyphen, an ellipsis. It has no clusters.
    Owned(Arc<[(u32, PointF)]>),
}

/// A stretch of a text fragment's glyphs in one font
/// ([`TextFragment::font_runs`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontRun<'a> {
    pub font: &'a RunFont,
    /// How many glyphs, and what they advance by.
    pub glyphs: usize,
    pub advance: f32,
}

/// The font a shaped run's glyphs are drawn in, as its style draws it
/// (Blink's `ShapeResult::RunInfo` has its `SimpleFontData`, whose
/// `FontPlatformData` says what is synthesized).
#[derive(Debug, Clone)]
pub struct RunFont {
    pub font: FontData,
    /// Synthesized bold, FOIT loading-fallback suppression (packed into
    /// `embolden`'s trailing padding), and oblique angle in degrees.
    pub embolden: bool,
    pub is_loading_fallback: bool,
    pub skew: f32,
    /// A variable font's axes as the run was shaped with them; empty for
    /// another font.
    pub variations: Arc<[gfx::FontVariation]>,
    /// A space's advance in it at the text's size, once a line that ends
    /// in the run asked (`crate::text`'s `space_advance`).
    pub(crate) space_advance: std::sync::OnceLock<f32>,
}

/// What it draws with: not what was read of it since.
impl PartialEq for RunFont {
    fn eq(&self, other: &Self) -> bool {
        // Every field, so that a new one is compared or left out here.
        let Self {
            font,
            embolden,
            is_loading_fallback,
            skew,
            variations,
            space_advance: _,
        } = self;
        *font == other.font
            && *embolden == other.embolden
            && *is_loading_fallback == other.is_loading_fallback
            && *skew == other.skew
            && *variations == other.variations
    }
}

/// What the fragments of one text in one style have the same, on every
/// line: one of it is made and they share it, so that a fragment takes one
/// counted pointer and allocates nothing. Blink's `FragmentItem` reads
/// these through its `LayoutObject` (the style and its font) and its
/// `ShapeResultView`'s runs (each one's font).
#[derive(Clone)]
pub(crate) struct SharedTextRun {
    /// The paragraph's shaped text, which a fragment's span is of.
    pub(crate) shaped: Arc<text::ShapedText>,
    /// The text node the run is of (its data's UTF-16 offsets), for a
    /// fragment's clusters; `None` for a run of no text node.
    pub(crate) text: Option<Arc<crate::inline::TextSource>>,
    /// The font each shaped run the text is in is drawn in, from the
    /// shaped text's run `first_run` on: a fragment's glyphs are of some
    /// of those runs, one after another.
    pub(crate) first_run: usize,
    pub(crate) fonts: Box<[RunFont]>,
    pub(crate) font_size: f32,
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
    pub(crate) underline_offset: f32,
    pub(crate) underline_size: f32,
    pub(crate) strikethrough_offset: f32,
    pub(crate) strikethrough_size: f32,
    pub(crate) style: Arc<ComputedStyle>,
}

impl SharedTextRun {
    /// The font shaped run `run_index` is drawn in: one of the runs its
    /// text is in.
    pub(crate) fn font_of(&self, run_index: usize) -> Option<&RunFont> {
        self.fonts.get(run_index.checked_sub(self.first_run)?)
    }

    /// The same by value, but for the shaped text: fragments compare the
    /// glyphs of their own spans of it.
    pub(crate) fn same_but_shaped(&self, other: &Self) -> bool {
        // Every field, so that a new one is compared or left out here.
        let Self {
            shaped: _,
            text,
            first_run,
            fonts,
            font_size,
            ascent,
            descent,
            underline_offset,
            underline_size,
            strikethrough_offset,
            strikethrough_size,
            style,
        } = self;
        let same_text = match (text, &other.text) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (a, b) => a.is_none() && b.is_none(),
        };
        same_text
            && *first_run == other.first_run
            && *fonts == other.fonts
            && *font_size == other.font_size
            && *ascent == other.ascent
            && *descent == other.descent
            && *underline_offset == other.underline_offset
            && *underline_size == other.underline_size
            && *strikethrough_offset == other.strikethrough_offset
            && *strikethrough_size == other.strikethrough_size
            && (Arc::ptr_eq(style, &other.style) || style == &other.style)
    }
}

/// Not its shaped text, which is the paragraph's.
impl std::fmt::Debug for SharedTextRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedTextRun")
            .field("first_run", &self.first_run)
            .field("fonts", &self.fonts)
            .field("font_size", &self.font_size)
            .field("ascent", &self.ascent)
            .field("descent", &self.descent)
            .field("underline_offset", &self.underline_offset)
            .field("underline_size", &self.underline_size)
            .field("strikethrough_offset", &self.strikethrough_offset)
            .field("strikethrough_size", &self.strikethrough_size)
            .field("style", &self.style)
            .finish_non_exhaustive()
    }
}

/// One text run: text of one style on one line, in the fonts that draw it
/// (a text `blink::FragmentItem`).
///
/// The last of what inline layout hands on: made of a laid-out line's glyph
/// runs when the content's fragments are, and what paint, hit testing and
/// the caret read.
#[derive(Debug, Clone)]
pub struct TextFragment {
    /// The element the text is in (hit testing finds links through it).
    pub node: Option<NodeId>,
    /// The pseudo-element of `node` that generated the text, if one did
    /// (it has no text node, so no `source`).
    pub pseudo: Option<PseudoId>,
    /// The text node the run is from, and the part of its data the run
    /// stands for, in UTF-16 code units: a node's runs, in order, cover all
    /// of it (white space that collapsed away goes with the run before
    /// it). `None` for a `<br>`'s.
    pub source: Option<(NodeId, std::ops::Range<u32>)>,
    /// Its fonts, metrics and style (`Self::font_runs`, `Self::style`,
    /// ...): what it has the same as the other fragments of its text.
    pub(crate) run: Arc<SharedTextRun>,
    /// Its glyphs (`Self::glyphs`), and its clusters once worked out
    /// (`Self::clusters`).
    pub(crate) glyphs: TextGlyphs,
    pub(crate) clusters: std::sync::OnceLock<Box<[TextCluster]>>,
    /// Where the run starts, and its advance without white space that
    /// hangs at the line's end (that is removed, so gets no decorations).
    pub x: f32,
    pub advance: f32,
    /// What `text-overflow` hides: the glyphs (`Self::glyphs`) from this
    /// one on, and before `hidden_before` (a line truncated on its left,
    /// in `rtl`), aren't painted or hit, and the decorations go from
    /// `visible_start` (from `x`) for `visible_advance` (`advance` without
    /// it). The geometry stays: layout queries see the run as if it
    /// weren't truncated (Blink's hidden-for-paint item next to its
    /// truncated copy).
    pub hidden_from: Option<usize>,
    pub hidden_before: usize,
    pub visible_start: f32,
    pub visible_advance: f32,
    pub baseline: f32,
    /// Where it paints, from its start (`x`) on its baseline, y down: its
    /// glyphs' ink, those `text-overflow` doesn't hide, and its text box
    /// (`visible_start` for `visible_advance`, the ascent above the
    /// baseline to the descent below) together (Blink's text item's
    /// `SelfInkOverflowRect`). Measured once its line is made
    /// (`Self::measure_ink`); by its own position, so it stays as it is
    /// when the fragment is moved.
    pub ink: RectF,
}

impl TextFragment {
    /// Where the part `start..end` of its text node's data is in the run,
    /// from left to right (clipped to the run's part): from where the
    /// cluster `start` is in starts to where the next cluster after `end`
    /// starts (a point inside a cluster takes all of it), else the run's
    /// end; a point in white space that collapsed away is where the next
    /// character is. White space that hangs past the line has no room. An
    /// empty range is where its point is. The clusters are in visual
    /// order: a right-to-left run's last character first.
    pub fn x_range(&self, start: u32, end: u32) -> (f32, f32) {
        let source = self
            .source
            .as_ref()
            .map_or(0..0, |(_, source)| source.clone());
        let run_end = self.x + self.advance;
        let clusters = self.clusters();
        let next = |point: u32| {
            clusters
                .iter()
                .find(|c| c.start >= point)
                .map_or(run_end, |c| self.x + c.x)
                .min(run_end)
        };
        let x_start = |point: u32| {
            clusters
                .iter()
                .find(|c| c.start <= point && point < c.end)
                .map_or_else(|| next(point), |c| (self.x + c.x).min(run_end))
        };
        let left = x_start(start.max(source.start));
        let right = if start == end {
            left
        } else {
            next(end.min(source.end)).max(left)
        };
        (left, right)
    }

    /// Maps a visual X coordinate (in the containing block's border-box space,
    /// matching [`Self::x`] and [`Self::x_range`]) to the nearest UTF-16 offset
    /// and [`gfx::CaretAffinity`] in this fragment's source text node (Blink's
    /// `ShapeResultView::OffsetForPosition`).
    ///
    /// Supports LTR and RTL runs, cluster midpoint rounding, and uniform
    /// character-boundary subdivision across multi-character ligature clusters
    /// without splitting UTF-16 surrogate pairs. Returns `None` for generated
    /// runs without a DOM text node (ellipses, soft hyphens).
    pub fn offset_for_x(&self, x: f32) -> Option<(u32, gfx::CaretAffinity)> {
        let (TextGlyphs::Shaped(span), Some(text_source)) = (&self.glyphs, &self.run.text) else {
            return None;
        };
        let local_x = x - self.x;
        let is_rtl = span.is_rtl;
        let mut cx = 0.0_f32;
        let mut hint = 0_usize;
        let mut first: Option<(u32, u32)> = None;
        let mut last: Option<(u32, u32)> = None;
        let mut hit: Option<(u32, gfx::CaretAffinity)> = None;

        span.for_each_cluster(&self.run.shaped, |cluster| {
            if hit.is_some() {
                return;
            }
            #[expect(
                clippy::cast_possible_truncation,
                reason = "byte offsets into the text: past u32 only past 4 GB of it"
            )]
            let (b_start, b_end) = (
                cluster.text_range.start as u32,
                cluster.text_range.end as u32,
            );
            let c_start = text_source.start_at(b_start, &mut hint);
            let c_end = text_source.end_before(b_end, &mut hint);
            if first.is_none() {
                first = Some((c_start, c_end));
            }
            last = Some((c_start, c_end));
            let end_x = cx + cluster.advance;
            if local_x > 0.0 && local_x <= end_x && cluster.advance > 0.0 {
                let frac = ((local_x - cx) / cluster.advance).clamp(0.0, 1.0);
                let logical_frac = if is_rtl { 1.0 - frac } else { frac };
                let offsets = text_source.char_offsets_in(b_start, b_end);
                let chars = offsets.len().saturating_sub(1);
                let resolved = if chars <= 1 {
                    if logical_frac >= 0.5 {
                        (c_end, gfx::CaretAffinity::Upstream)
                    } else {
                        (c_start, gfx::CaretAffinity::Downstream)
                    }
                } else {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "cluster character counts are tiny (<= a few dozen)"
                    )]
                    let idx = base::numerics::clamp_round::<usize>(logical_frac * (chars as f32))
                        .min(chars);
                    let offset = offsets[idx];
                    let affinity = if idx == chars {
                        gfx::CaretAffinity::Upstream
                    } else {
                        gfx::CaretAffinity::Downstream
                    };
                    (offset, affinity)
                };
                hit = Some(resolved);
            }
            cx = end_x;
        });

        if let Some(found) = hit {
            return Some(found);
        }
        if local_x <= 0.0 {
            let (c_start, c_end) = first?;
            return Some(if is_rtl {
                (c_end, gfx::CaretAffinity::Upstream)
            } else {
                (c_start, gfx::CaretAffinity::Downstream)
            });
        }
        let (c_start, c_end) = last?;
        Some(if is_rtl {
            (c_start, gfx::CaretAffinity::Downstream)
        } else {
            (c_end, gfx::CaretAffinity::Upstream)
        })
    }
}

/// A cluster of a text run (a grapheme, or a ligature): the part of the
/// text node's data its characters are (UTF-16; white space that collapsed
/// away after it isn't), and where it starts from the run's start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextCluster {
    pub start: u32,
    pub end: u32,
    pub x: f32,
}

/// The boxes CSS treats specially, for example when propagating a
/// background to the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxRole {
    LayoutView,
    /// A block box around inline content next to block siblings
    /// (css-display's anonymous block box).
    AnonymousBlock,
    /// A table, row group, row or cell that the table fixup made around
    /// content missing one (css-tables 3, "Fixup"; Blink's anonymous
    /// `LayoutTable` and its parts): its style's `display` says which.
    AnonymousTable,
    /// A fieldset's rendered legend, laid out on its border (Blink's
    /// `LayoutObject::IsRenderedLegend`).
    RenderedLegend,
    /// The box with the rest of the contents of this fieldset, which has a
    /// rendered legend (HTML's "anonymous fieldset content box"). It is what
    /// scrolls when the fieldset does.
    FieldsetContent(NodeId),
    RootElement,
    /// "The HTML `body` element": the root is an HTML `html` element and
    /// this is its first `body` child.
    Body,
    /// A video's controls, in its box over its pictures: a stacking context
    /// painted there with them, whatever its style says, not among those of
    /// the stacking context around. Nothing in it comes over what is over
    /// the video.
    MediaControls,
    /// An image, or a counter's symbol, in what a pseudo-element's `content`
    /// generates or in a marker (Blink's anonymous `LayoutImage`): it is hit
    /// as its node, like that pseudo-element's box, which it isn't.
    GeneratedImage,
    Other,
}

/// An out-of-flow box where it is in tree order, among its parent's
/// children.
#[derive(Debug, Clone, PartialEq)]
pub struct OutOfFlowPlace {
    /// The parent's child it comes before (in tree order), the number of
    /// children if none.
    pub before: usize,
    /// Its fragment, its containing block's child.
    pub fragment: Arc<BoxFragment>,
}

/// The first and the last of a fragment's lines each inline element has a
/// box on (with its pseudo-elements' boxes) and each text node a run on,
/// by node: a query of one element or text of a paragraph looks at its
/// lines, not at all of them, which, read for each of the paragraph's
/// nodes, would be quadratic. Blink's `LayoutInline` and `LayoutText` keep
/// their first `FragmentItem` (`FirstInlineFragmentItemIndex`), and each
/// item the way to the next of the same object; here only the first and
/// last lines: going by the others on a node's lines costs much only in
/// deep nests.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InlineLines(Vec<(NodeId, u32, u32)>);

impl InlineLines {
    /// The index of `lines`.
    pub(crate) fn new(lines: &[LineFragment]) -> Self {
        let mut on: Vec<(NodeId, u32)> = lines
            .iter()
            .enumerate()
            .flat_map(|(at, line)| {
                // Saturates: a line is far larger than a byte, so no box
                // has `u32::MAX` of them.
                let at = u32::try_from(at).unwrap_or(u32::MAX);
                let runs = line.runs.iter();
                let texts = runs.filter_map(|run| run.source.as_ref().map(|(node, _)| *node));
                line.boxes
                    .iter()
                    .map(|b| b.node)
                    .chain(texts)
                    .map(move |node| (node, at))
            })
            .collect();
        on.sort_unstable();
        let mut index: Vec<(NodeId, u32, u32)> = Vec::new();
        for (node, at) in on {
            match index.last_mut() {
                Some((last, _, end)) if *last == node => *end = at,
                _ => index.push((node, at, at)),
            }
        }
        Self(index)
    }

    /// `node`'s lines of `lines` (those it was made from): empty without a
    /// box or a run on them.
    pub fn of<'a>(&self, lines: &'a [LineFragment], node: NodeId) -> &'a [LineFragment] {
        let found = self.0.binary_search_by_key(&node, |&(on, _, _)| on);
        let Some(&(_, first, last)) = found.ok().and_then(|at| self.0.get(at)) else {
            return &[];
        };
        let first = usize::try_from(first).unwrap_or(usize::MAX);
        let end = usize::try_from(last).map_or(usize::MAX, |last| last.saturating_add(1));
        lines.get(first..end.min(lines.len())).unwrap_or_default()
    }
}

/// A child fragment and where it sits (`blink::PhysicalFragmentLink`).
#[derive(Debug, Clone, PartialEq)]
pub struct FragmentLink {
    /// From the parent's border-box origin to the child's.
    pub offset: PointF,
    pub fragment: Arc<BoxFragment>,
}

/// [`BoxFragment::stacked_below`] for a box with `children` and
/// `out_of_flow`: one of them, or of the out-of-flow boxes it places, is
/// stacked or has a stacked box below it (a stacking context is stacked
/// itself, or keeps those to itself: a video's controls). Its out-of-flow
/// children, which its stacking context finds where their parents place
/// them, count here too: their parents are it or below it, so that changes
/// nothing.
pub(crate) fn stacked_below(children: &[FragmentLink], out_of_flow: &[OutOfFlowPlace]) -> bool {
    let leads = |fragment: &BoxFragment| {
        !fragment.top_layer_box
            && (fragment.stacked || !fragment.stacking_context && fragment.stacked_below)
    };
    children.iter().any(|child| leads(&child.fragment))
        || out_of_flow.iter().any(|place| leads(&place.fragment))
}

impl BoxFragment {
    /// Whether it is a group of its own for the mixing below it to end at it
    /// ([`Self::blends_below`]).
    pub fn isolates(&self) -> bool {
        self.blends_below && (self.stacking_context || self.top_layer_box)
    }

    /// Sets [`Self::blends_below`], and [`Self::blends`] by it, from what it
    /// has. Not by its out-of-flow children: an out-of-flow box is mixed with
    /// what is in the stacking context its parent is in, not its containing
    /// block, which may be in one further out. (One in the top layer has no
    /// such parent: it is the view's alone.)
    pub(crate) fn set_blends_below(&mut self) {
        let in_flow = |link: &FragmentLink| !link.fragment.style.is_out_of_flow();
        let mut children = self.children.iter().filter(|link| in_flow(link));
        let svg = || self.svg.iter().flat_map(|svg| &svg.children);
        self.blends_below = children.any(|link| link.fragment.blends)
            || self.out_of_flow.iter().any(|place| place.fragment.blends)
            || self.top_layer.iter().any(|fragment| fragment.blends)
            || svg().any(crate::SvgNode::blends);
        self.blends = self.style.has_blend_mode() || self.blends_below && !self.isolates();
    }

    /// Where the box's rendered legend is on its border, if it is a
    /// fieldset's and has one.
    pub fn legend_on_border(&self) -> Option<&LegendOnBorder> {
        match self.rare.as_deref()? {
            RareBox::Legend(legend) => Some(legend),
            RareBox::ProgressBar(_) => None,
        }
    }

    /// The position of the progress bar the box is, if it is one with a
    /// native look and its position is known.
    pub fn progress_position(&self) -> Option<f64> {
        match self.rare.as_deref()? {
            RareBox::ProgressBar(position) => Some(*position),
            RareBox::Legend(_) => None,
        }
    }

    /// The box that scrolls, or clips, what is in this one by its element's
    /// `overflow`: itself, but for a fieldset with a rendered legend, whose
    /// other contents' box does (Blink's `Element::GetLayoutBoxForScrolling`).
    pub fn scroller(&self) -> &Self {
        self.scroller_and_offset().0
    }

    /// [`Self::scroller`], and where it is in this box.
    pub fn scroller_and_offset(&self) -> (&Self, PointF) {
        match self.scroller_child() {
            Some(child) => (&self.children[child].fragment, self.children[child].offset),
            None => (self, PointF::new(0.0, 0.0)),
        }
    }

    /// [`Self::scroller`]'s index among its children, if it is one of them:
    /// after the legend.
    pub(crate) fn scroller_child(&self) -> Option<usize> {
        let content = self.children.get(1)?;
        matches!(content.fragment.role, BoxRole::FieldsetContent(_)).then_some(1)
    }

    /// Whether it is a replaced element's box, or a list marker's image or
    /// symbol: it shows that, not boxes of its own.
    pub fn is_replaced(&self) -> bool {
        self.object_rect.is_some() || self.svg.is_some()
    }

    /// The element whose scroll offset moves what is in this box, if it is a
    /// scroll container. A replaced element never is: any `overflow` but
    /// `visible` is `clip` to it (Blink's `LayoutObject::IsScrollContainer`).
    pub fn scroll_element(&self) -> Option<NodeId> {
        if !self.style.is_scroll_container() || self.is_replaced() {
            return None;
        }
        match self.role {
            BoxRole::FieldsetContent(fieldset) => Some(fieldset),
            _ => self.node,
        }
    }

    /// A text dump of the tree, one fragment per line: node id, offset
    /// from the parent, size. For tests and debugging.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        self.dump_into(&mut out, PointF::new(0.0, 0.0), 0);
        out
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "depth is the fragment's in the tree, far below usize::MAX / 2"
    )]
    fn dump_into(&self, out: &mut String, offset: PointF, depth: usize) {
        let name = match (self.node, self.role) {
            (Some(id), _) => format!("box #{}", id.get()),
            (None, BoxRole::AnonymousBlock) => "anonymous block".to_owned(),
            (None, BoxRole::AnonymousTable) => "anonymous table box".to_owned(),
            (None, BoxRole::FieldsetContent(_)) => "fieldset content box".to_owned(),
            (None, _) => "LayoutView".to_owned(),
        };
        let _ = writeln!(
            out,
            "{:indent$}{name} at ({},{}) size {}x{}",
            "",
            offset.x,
            offset.y,
            self.size.width,
            self.size.height,
            indent = depth * 2
        );
        for line in &self.lines {
            let r = line.rect;
            let _ = writeln!(
                out,
                "{:indent$}line at ({},{}) size {}x{}: {} runs",
                "",
                r.x,
                r.y,
                r.width,
                r.height,
                line.runs.len(),
                indent = (depth + 1) * 2
            );
            for b in &line.boxes {
                let r = b.rect;
                let _ = writeln!(
                    out,
                    "{:indent$}inline box #{} at ({},{}) size {}x{}",
                    "",
                    b.node.get(),
                    r.x,
                    r.y,
                    r.width,
                    r.height,
                    indent = (depth + 2) * 2
                );
            }
        }
        for child in &self.children {
            child.fragment.dump_into(out, child.offset, depth + 1);
        }
    }
}
