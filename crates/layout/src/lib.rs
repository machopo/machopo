//! Layout (`blink/renderer/core/layout`): the box tree built from the DOM and
//! each element's `ComputedStyle`, laid out by taffy's block, flex and grid
//! algorithms (with [`text`] and [`inline`] for inline content, and the box tree's own table
//! layout) into an immutable fragment tree.
//!
//! The box tree is plain Rust data off the GC heap (unlike Blink's
//! `LayoutObject`s): boxes refer to their elements by `NodeId`, so layout
//! needs no scope once the tree is built. taffy runs through its low-level
//! traits on the box tree itself, not a `TaffyTree`.
//!
//! Block containers hold either block boxes or inline content, never both:
//! inline content next to blocks is wrapped in an anonymous block (CSS 2
//! §9.2.1.1), and a block inside an inline element splits it. Inline
//! elements are no boxes in the box tree: their start and end are items in
//! the inline content, and layout gives them a fragment on each line. An
//! atomic inline (an `inline-block`, an `<img>`) is a box, a child of the
//! block whose inline content it is in, which the lines place (Blink's
//! `LayoutBlockFlow` and `LayoutImage` as atomic inlines).
//!
//! A flex or grid container (`LayoutFlexibleBox`, `LayoutGrid`) holds only
//! block boxes, its items: its children are blockified by style, and each
//! run of text is wrapped in an anonymous item. The box tree keeps them in
//! document order; layout takes them, and makes their fragments, in
//! `order`-modified document order (Blink's `FlexChildIterator`, and the
//! grid's `GridItems`).
//!
//! A table (`LayoutTable`) holds its captions and row groups, a row group
//! its rows, a row its cells; what is missing around content is made
//! anonymous, and table parts out of a table go into an anonymous one
//! (the `table` module). The table formatting context is the box tree's,
//! a leaf to taffy, as an inline formatting context is.
//!
//! The box tree follows the flat tree (`dom`'s `flat_tree_children`;
//! Blink's `LayoutTreeBuilderTraversal`): a shadow host's boxes hold its
//! shadow tree's content, a slot's place holds what is assigned to it (or
//! its fallback), and a `display: contents` element (a slot, by default)
//! has no box, its children being laid out as its parent's.
//!
//! After the first build, [`BoxTree::update`] changes only what the
//! DOM's layout tree flags lead to (Blink's layout tree rebuild): a box
//! takes a new style in place, or the block box a change is in collects its
//! content again, keeping the block boxes in it that didn't change.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod calc;
mod canvas_text;
mod caret;
mod clip_path;
mod control;
mod counters;
mod fieldset;
mod font_features;
mod fragment;
mod geometry;
mod ink;
mod inline;
mod inner_text;
mod list_items;
mod logical;
mod platform_fonts;
mod replaced;
mod scroll_anchor;
mod sticky;
mod svg;
pub mod svg_dom;
mod svg_geometry;
mod svg_gradient;
mod svg_text;
mod table;
mod text;
mod tree_builder;

use std::collections::BTreeSet;
use std::sync::Arc;

use base::memory::{self, Part};
use computed_style::{
    BorderCollapse, BoxSizing, Clear, ComputedStyle, ContentAlignment, ContentPosition, Display,
    FlexBasis, FlexDirection, FlexWrap, Float, GridAutoFlow, GridLine, GridTemplateAreas,
    GridTrack, ItemAlignment, ItemPosition, LengthPercentage, LengthPercentageOrAuto, LineNames,
    MaxSize, Overflow, OverflowAlignment, OverflowClipMargin, Position, PseudoId, RepeatCount,
    Sides, Size, TableDisplay, TextOverflow, TrackBreadth, TrackList, TrackSize,
};
use gfx::{NodeId, NodeIdHashMap, NodeIdHashSet, PointF, SizeF};

use crate::calc::CalcValues;
use crate::logical::{
    BoxStrut, LogicalOffset, LogicalSize, WritingModeConverter, to_physical_delta,
};
use taffy::{
    AvailableSpace, AxisStaticPosition, BlockContext, BlockFormattingContext, Cache, CacheTree,
    DetailedGridInfo, DetailedLayoutInfo, FloatIntrinsicWidthCalculator, Layout,
    LayoutBlockContainer, LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, MaybeMath, MaybeResolve, OofCandidate,
    OofCandidates, OofPositioningArea, RequestedAxis, ResolveOrZero, RunMode, SizingMode,
    TraversePartialTree, compute_block_layout, compute_cached_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_leaf_layout, compute_oof_layout,
    compute_root_layout,
};

pub use ::text::{
    FONT_FILES_PER_CALL, FaceStyle, FontDataService, FontFace, FontFamilyFaces, FontFileBytes,
    FontNames, GlyphInk, SystemFontManager, SystemFonts,
};
pub use canvas_text::shape_canvas_text;
pub use caret::{
    CaretHit, VisualLine, VisualLineEnd, VisualLineItem, VisualLineQuery, VisualTextCluster,
    first_caret_position, text_control_move_vertical, text_control_offset_for_local_point,
    text_control_visual_line_bounds,
};
pub use clip_path::ClipPaths;
pub use control::empty_caret_metrics;
pub use fragment::{
    AtomicInline, BoxFragment, BoxRole, CollapsedBorder, CollapsedBorders, ControlState, FontRun,
    FragmentLink, InlineBoxFragment, InlineContents, InlineLines, LegendOnBorder, LineEnd,
    LineEndKind, LineFragment, OutOfFlowPlace, RareBox, RunFont, TEXT_STROKE_MITER_LIMIT,
    TableColumn, TextCluster, TextFragment,
};
pub use geometry::{
    BoxQuads, Geometry, Quad, ScrollOffsets, border_quads, bounding_rect, box_perspective,
    box_quads, box_transform, child_inherits_perspective, client_rects, element_box,
    pseudo_box_quads, scroll_size, text_rects,
};
pub use ink::FOCUS_RING_WIDTH;
use inline::{
    AtomicInlines, AtomicLayout, Edge, FloatBand, FloatBands, InlineContent, InlineItem, PassedUp,
    relative_offset,
};
pub use platform_fonts::{PlatformFont, platform_fonts};
pub use replaced::ImageState;
use replaced::Replaced;
pub use scroll_anchor::{
    ScrollAnchorNode, find_scroll_anchor, scroll_anchor_offset,
    scroll_anchor_offset_walked_for_testing, scroll_containers_in_tree_order,
};
pub use sticky::{
    StickyConstraints, StickyKey, StickyOffsets, StickyPositions, StickyReaches, StickyState,
    sticks,
};
pub use svg::{SvgFragment, SvgNode, SvgNodeKind, SvgShape};
pub use svg::{SvgNaturalSize, svg_image_fragment, svg_natural_size};
pub use svg_geometry::{svg_geometry, svg_node, svg_shape_path, svg_text_chars};
pub use svg_gradient::{Spread, SvgGradient, SvgGradientKind, SvgPaintServer};
pub use svg_text::{SvgText, SvgTextCell, SvgTextRun};
pub use text::TextContext;
pub use tree_builder::svg_element;

/// How far a content box's width worked out from its border box may be
/// from the width its lines were broken at and still be that width: the
/// padding and border added and taken away again leave float noise, far
/// less than this (Blink's layout units, 1/64 px, add up exactly).
const WIDTH_NOISE: f32 = 1.0 / 64.0;

/// The `LayoutView`'s index: the initial containing block, sized to the
/// viewport, whose only child is the root element's box.
const LAYOUT_VIEW: usize = 0;

/// A box's [`LayoutBox::link`] as child `at` of box `parent`'s fragment;
/// none past what `u32` holds, which geometry then finds no box for.
fn child_link(parent: usize, at: usize) -> Option<(u32, u32)> {
    Some((u32::try_from(parent).ok()?, u32::try_from(at).ok()?))
}

/// The box tree (`LayoutObject` tree) of one document.
pub struct BoxTree {
    /// Indexed by taffy node id; `LAYOUT_VIEW` first.
    boxes: Vec<LayoutBox>,
    /// Indexes in `boxes` no longer in the tree, for the next new boxes.
    unused: Vec<usize>,
    /// The style of the boxes at the `unused` indexes: one of the tree's
    /// own, so that releasing a box counts a reference no other thread
    /// counts on (the layout view's is the fragments' too, which the
    /// compositor's side holds).
    vacant_style: Arc<ComputedStyle>,
    /// Each element's box, block-level or an atomic inline (Blink's
    /// `Node::GetLayoutObject`): what an update keeps or changes in place.
    elements: NodeIdHashMap<usize>,
    /// Each top-layer element's `::backdrop` box index under `LAYOUT_VIEW`,
    /// keyed by the originating element's `NodeId` (so backdrop style changes
    /// can repaint/relayout in place without rebuilding the tree).
    top_layer_backdrops: NodeIdHashMap<usize>,
    /// The box whose inline content each text node with text left after
    /// white space processing, and each `<br>`, is in (Blink's
    /// `Node::GetLayoutObject` for a `LayoutText`): what a selection goes
    /// over. Taken out with the box or its content: debug builds check it
    /// against the box.
    texts: NodeIdHashMap<usize>,
    /// The boxes whose inline content each inline element has boxes in, by
    /// element: one, or several where blocks split it. A set by both, as
    /// an element in many boxes leaves them one at a time. Kept as `texts`
    /// is (Blink has no such index: a `LayoutInline` is in its containing
    /// block's `FragmentItems`, which its `LayoutObject` reaches).
    inlines: BTreeSet<(NodeId, usize)>,
    document: DocumentBoxes,
    last_layout: LayoutUpdate,
    /// The glyphs' ink the thread's fonts keep ([`::text::GlyphInk`]), held
    /// while the tree is laid out: text fragments and SVG text measure
    /// their ink as they are made, deep in taffy's calls, which take only
    /// the tree. Given back after; empty between layouts.
    glyph_ink: ::text::GlyphInk,
    /// The `calc()` values the boxes' taffy styles refer to.
    calcs: CalcValues,
    /// The document's counters, as the boxes show them.
    counters: counters::Counters,
    /// The lists' numbers, worked out as markers show them (while
    /// `counters.lists`).
    lists: list_items::ListOrdinals,
    /// The text each list item's marker shows, as it was built.
    marker_texts: NodeIdHashMap<Arc<str>>,
    /// The device scale factor an `image-set()` picks its image by, whether
    /// a box shows such an image, and whether they are to be made again for
    /// another factor (`BoxTree::set_device_scale_factor`).
    device_scale_factor: f32,
    shows_image_set: bool,
    rescaled: bool,
    /// How many times an update worked the counters out again (for
    /// tests).
    counter_passes: usize,
    /// Whether the block container being laid out is only having its
    /// width measured: its tables are seen without their widths then
    /// (see [`LayoutBox::block_item_style`]).
    measuring_width: bool,
    /// What style changes since last taken mean for scroll anchoring.
    scroll_anchoring: ScrollAnchoringChanges,
    /// The elements whose boxes draw with what they found by id
    /// (an outermost `<svg>`'s content, a box's `clip-path: url()`), with
    /// those ids: made again when one finds another element, or what one
    /// found changed (Blink's `SVGResources`' clients).
    svg_clients: NodeIdHashMap<svg_gradient::Lookups>,
    /// Set during interleaved container layout when a top-layer descendant
    /// box under `LAYOUT_VIEW` was rebuilt in place, signaling `LAYOUT_VIEW`
    /// to refresh its top-layer OOF candidates before `compute_oof_layout`.
    top_layer_dirty: bool,
    /// Number of container boxes whose predicted content-box size differed
    /// from actual layout size and required a single retry in the last layout.
    container_layout_retries: u32,
}

/// Interleaved style/layout hook invoked while laying out an eligible size
/// query container box (Blink's `BlockNode::Layout` calling
/// `StyleEngine::UpdateStyleAndLayoutTreeForContainer`).
///
/// Implemented by the caller (`renderer::FrameView`) so `layout` stays
/// independent of `style` without circular dependencies or interior
/// mutability.
pub trait ContainerLayoutCallback {
    /// Whether `element` has deferred container style work (`restyle_pending`)
    /// that must bypass `taffy`'s cached layout result.
    fn needs_container_layout(&self, element: NodeId) -> bool;

    /// Re-evaluates `@container` queries and `cq*` units for `element`'s
    /// subtree at the resolved content-box dimensions (`inline_size`, and
    /// `block_size` for `container-type: size`) and updates `box_tree`
    /// beneath `box_index` in place.
    ///
    /// Returns `true` if any descendant or pseudo-element style or box changed.
    fn update_container_subtree(
        &mut self,
        box_tree: &mut BoxTree,
        text: &mut TextContext,
        element: NodeId,
        box_index: usize,
        inline_size: f32,
        block_size: Option<f32>,
    ) -> bool;
}

/// Single-pass layout driver borrowing [`BoxTree`], [`TextContext`], and a
/// [`ContainerLayoutCallback`] as disjoint fields so interleaved container
/// callbacks can mutate `BoxTree` and shape text in place without interior
/// mutability or `unsafe`. Zero-container layouts bypass this wrapper and run
/// directly on `&mut BoxTree` via [`LayoutDriver`] to avoid extra indirection
/// on every Taffy tree access.
pub(crate) struct LayoutRunner<'t, 'x, 'c> {
    tree: &'t mut BoxTree,
    text: &'x mut TextContext,
    callback: &'c mut dyn ContainerLayoutCallback,
}

/// Sealed driver abstraction implemented directly by [`BoxTree`] (zero
/// indirection, `HAS_CONTAINER_CALLBACK = false`, so container checks are
/// dead-code eliminated) and by [`LayoutRunner`] (interleaved container layout,
/// `HAS_CONTAINER_CALLBACK = true`).
pub(crate) trait LayoutDriver:
    TraversePartialTree
    + LayoutPartialTree<CustomIdent = String>
    + CacheTree
    + LayoutBlockContainer
    + LayoutGridContainer
    + LayoutContainingBlock
    + LayoutFlexboxContainer
    + AtomicInlines
{
    const HAS_CONTAINER_CALLBACK: bool;

    fn tree(&self) -> &BoxTree;
    fn tree_mut(&mut self) -> &mut BoxTree;

    fn needs_container_layout(&self, _node: NodeId) -> bool {
        false
    }

    fn invoke_container_callback(
        &mut self,
        _element: NodeId,
        _box_index: usize,
        _inline_size: f32,
        _block_size: Option<f32>,
    ) -> bool {
        false
    }
}

impl LayoutDriver for BoxTree {
    const HAS_CONTAINER_CALLBACK: bool = false;

    #[inline(always)]
    fn tree(&self) -> &BoxTree {
        self
    }

    #[inline(always)]
    fn tree_mut(&mut self) -> &mut BoxTree {
        self
    }
}

impl LayoutDriver for LayoutRunner<'_, '_, '_> {
    const HAS_CONTAINER_CALLBACK: bool = true;

    #[inline(always)]
    fn tree(&self) -> &BoxTree {
        self.tree
    }

    #[inline(always)]
    fn tree_mut(&mut self) -> &mut BoxTree {
        self.tree
    }

    #[inline]
    fn needs_container_layout(&self, node: NodeId) -> bool {
        self.callback.needs_container_layout(node)
    }

    fn invoke_container_callback(
        &mut self,
        element: NodeId,
        box_index: usize,
        inline_size: f32,
        block_size: Option<f32>,
    ) -> bool {
        std::mem::swap(&mut self.tree.glyph_ink, &mut self.text.fonts.glyph_ink);
        let changed = self.callback.update_container_subtree(
            self.tree,
            self.text,
            element,
            box_index,
            inline_size,
            block_size,
        );
        std::mem::swap(&mut self.tree.glyph_ink, &mut self.text.fonts.glyph_ink);
        changed
    }
}

/// What the whole box tree depends on: an update builds everything again
/// when it changes.
#[derive(Debug, PartialEq)]
struct DocumentBoxes {
    root: Option<NodeId>,
    /// "The HTML `body` element", if there is one.
    body: Option<NodeId>,
    /// The element whose `overflow` went to the viewport: its own is
    /// `visible` (see [`BoxTree::build`]).
    propagated: Option<NodeId>,
    viewport_overflow: (Overflow, Overflow),
    /// The root element's `direction`, which the viewport takes (Blink's
    /// `Document::PropagateStyleToViewport`): the root element's box is
    /// placed from the viewport's right in `rtl`.
    viewport_direction: computed_style::Direction,
    /// Document's top layer version (`dom::Cx::top_layer_version`): a top
    /// layer add/remove rebuilds `LAYOUT_VIEW`'s top-layer boxes.
    top_layer_version: u64,
}

struct LayoutBox {
    node: Option<NodeId>,
    /// The pseudo-element of `node` that generated it, if one did: built
    /// again whenever the content it is in is collected again, and not in
    /// [`BoxTree::elements`].
    pseudo: Option<PseudoId>,
    role: BoxRole,
    style: Arc<ComputedStyle>,
    taffy_style: taffy::Style,
    /// An in-flow table's style as its block container sees it while
    /// only the container's width is measured: without its widths, which
    /// taffy would take for its contribution to the container's intrinsic
    /// widths though the table is never narrower than its content (it
    /// resolves them itself). Laid out, the container sees them: they
    /// say whether the table fits beside floats.
    block_item_style: Option<Box<taffy::Style>>,
    /// In document order.
    children: Vec<taffy::NodeId>,
    /// A flex container's children in `order`-modified document order,
    /// sorted when it is laid out; `None` when that is document order.
    ordered: Option<Vec<taffy::NodeId>>,
    /// The out-of-flow boxes this one is the containing block of, in
    /// document order, as its last layout hoisted them here from wherever
    /// they are below it (Blink's `OutOfFlowLayoutPart`): their parent's
    /// layout works out their static position and passes them up, and
    /// taffy lays them out against this box after its own content.
    absolute: Vec<taffy::NodeId>,
    /// For an atomic inline, the out-of-flow boxes its last layout passed
    /// up, unclaimed: the line it is on passes them on, from where it put
    /// it (taffy's layouts pass theirs up themselves).
    oof_candidates: OofCandidates,
    /// Whether its last layout put floats into the block formatting
    /// context it shares with its parent: taffy's cache wouldn't put them
    /// there again.
    places_floats: bool,
    /// A grid container's tracks and items as its last layout placed them:
    /// an out-of-flow child it is the containing block of goes in its grid
    /// area.
    grid_info: DetailedLayoutInfo<String>,
    /// Set if this box is an inline formatting context's root; then its
    /// children are the atomic inlines in it.
    inline: Option<InlineContent>,
    /// Set for a replaced element (`<img>`), block-level or an atomic
    /// inline; it has no children.
    replaced: Option<Replaced>,
    /// Among blocks (or out of flow), a replaced element or control that
    /// takes its containing block's height (`sizes_itself`): its own
    /// layout sizes it, not taffy's with its style.
    sizes_itself: bool,
    /// What the percentage heights in a block container are of, if definite,
    /// as it was last measured or laid out: its content height. taffy
    /// doesn't say where it only measures how wide the content is (part of
    /// Blink's `ConstraintSpace::PercentageResolutionBlockSize`).
    percentage_height: Option<f32>,
    /// Set for a form control with a size or a baseline of its own.
    control: Option<control::Control>,
    /// A button's (HTML's button layout, `control::is_button`).
    button: bool,
    /// An item of a `-webkit-box`: its taffy style has `webkit_box_item`'s
    /// changes, made again without them when it is no longer one.
    webkit_box_item: bool,
    /// A row of a list box (`control::is_list_box_row`): its height is one
    /// the list box's rows are as high as.
    list_box_row: bool,
    /// A text control's inner editor or block-container editing host (Blink's
    /// `LayoutBlock::HasLineIfEmpty`): at least this line high when auto-sized
    /// and empty.
    empty_line: Option<f32>,
    /// A text control's `-internal-inner-editor` (separate from editing host
    /// `empty_line` so only form controls reserve +1 CSS px horizontal scroll
    /// overflow and always emit trailing empty lines).
    is_inner_editor: bool,
    /// A text control's placeholder (`control::is_placeholder`): the
    /// empty inner editor after it has no line of its own.
    placeholder: bool,
    /// A list item's outside marker (Blink's `LayoutOutsideListMarker`):
    /// not one of its children, which taffy lays out, but laid out with
    /// it as an atomic inline is and put before its first line.
    marker: Option<taffy::NodeId>,
    /// A table cell's columns and rows: `<td colspan rowspan>`'s, 1 and 1
    /// for another cell; a rowspan of 0 goes to the end of its row group.
    /// A column's or column group's columns: `<col span>`'s and
    /// `<colgroup span>`'s, 1 for another.
    span: (u32, u32),
    /// How far down a table cell's content is moved by its
    /// `vertical-align`, as its table placed it: its in-flow children's
    /// locations have it, and its lines are put there. 0 again whenever
    /// it is laid out (Blink aligns a cell's content as it lays it out).
    content_shift: f32,
    /// A table's, flex container's or grid container's baseline, from its
    /// border box's top, as its last layout found it: its first row's
    /// (css-tables 3, css-flexbox 1 § 8.5, css-grid 1 § 10.6).
    own_baseline: Option<f32>,
    /// A table's column groups and columns where its last layout put them.
    table_columns: Vec<TableColumn>,
    /// A table row or cell its table's last layout hid (see
    /// [`BoxFragment::hidden`]).
    hidden: bool,
    /// A box after the clamped line of the line clamp container it is in,
    /// hidden the same way (`BoxTree::clamp_lines`).
    clamped: bool,
    /// With collapsed borders, a cell's border widths (in its taffy style
    /// too, which its table set), or a table's (in its fragment; its
    /// padding is 0).
    collapsed_border: Option<Sides<f32>>,
    /// A table's collapsed borders where its last layout put them.
    collapsed_borders: Option<Arc<CollapsedBorders>>,
    /// What only a few boxes have: a fieldset, where its rendered legend is, as
    /// its last layout with one put it; a progress bar, its position, as the
    /// DOM last had it.
    rare: Option<Arc<RareBox>>,
    /// For a box with a native look, the states it shows, as the DOM last
    /// had them.
    control_state: Option<ControlState>,
    /// For a range's thumb, where its value is between its minimum and
    /// maximum (0 to 1), which places it in its track.
    slider_ratio: Option<f32>,
    /// See [`BoxFragment::background_inside_border`].
    background_inside_border: bool,
    /// What it came to for what its parent gave it, but for `measured`.
    cache: Cache,
    /// The sizes it was measured at where its containing block's height was
    /// definite and may have made them (`BoxTree::height_it_takes`), and that
    /// height. taffy's cache has them for any other height too: apart, one
    /// that isn't definite doesn't evict them, nor they its.
    measured: Option<Box<(f32, Cache)>>,
    layout: Layout,
    /// The box this one is a child of; `None` for the `LayoutView`.
    parent: Option<usize>,
    /// Its taffy cache, and its ancestors', was cleared for layout
    /// (`NeedsLayout`); cleared again once laid out.
    needs_layout: bool,
    /// Its fragment, or one below it, has to be made again: laid out
    /// again, or a new style.
    needs_fragment: bool,
    /// The fragment made at the last layout, kept while nothing above
    /// says otherwise (Blink's cached layout result).
    fragment: Option<Arc<BoxFragment>>,
    /// Where that fragment is: which child of which box's fragment, as the
    /// last fragment made with it as a child had it (the containing
    /// block's for an out-of-flow box, not `parent`'s). What geometry
    /// climbs from an element, as Blink's `LayoutObject::Container()`;
    /// stale once that fragment goes, which the climb sees.
    link: Option<(u32, u32)>,
    /// See [`BoxFragment::inside_inline`].
    inside_inline: bool,
    /// Whether this box is a top-layer element or its `::backdrop` mounted
    /// directly under `LAYOUT_VIEW`.
    top_layer: bool,
    /// The `<clipPath>` its `clip-path: url()` names, as captured when the
    /// box was built (a change to it builds the box again).
    clip_source: Option<Arc<svg::ClipSource>>,
}

impl LayoutBox {
    fn new(
        node: Option<NodeId>,
        role: BoxRole,
        style: Arc<ComputedStyle>,
        calcs: &CalcValues,
    ) -> Self {
        let taffy_style = role_taffy_style(&style, role, calcs);
        let block_item_style = block_item_style(&style, &taffy_style);
        Self::with_taffy_style(node, role, style, taffy_style, block_item_style)
    }

    /// Whether the bottom margin edge is the baseline it gives an
    /// inline-block around it: a scroll container's, as Blink synthesizes
    /// it, but not a flex or grid container's, a button's, a text field's
    /// or a fieldset's contents', which give their own.
    fn gives_its_edge_as_baseline(&self) -> bool {
        self.style.is_scroll_container()
            && !self.is_flex_or_grid()
            && !self.button
            && !self
                .control
                .as_ref()
                .is_some_and(control::Control::has_line)
            && self.replaced.is_none()
            && !matches!(self.role, BoxRole::FieldsetContent(_))
    }

    /// `baseline`, from its border box's top, `height` big: not below its
    /// bottom, if what is in it scrolls (css-align 3 § 9.1).
    fn keep_baseline_within(&self, baseline: Option<f32>, height: f32) -> Option<f32> {
        if self.style.is_scroll_container() {
            baseline.map(|baseline| baseline.min(height))
        } else {
            baseline
        }
    }

    /// Whether its content is laid out as flex or grid items.
    fn is_flex_or_grid(&self) -> bool {
        matches!(
            self.taffy_style.display,
            taffy::Display::Flex | taffy::Display::Grid
        )
    }

    /// It is measured and laid out again, whatever for.
    fn clear_cache(&mut self) {
        self.cache.clear();
        if let Some(measured) = &mut self.measured {
            measured.1.clear();
        }
    }

    /// The width that percentages of a replaced element or control are of in
    /// `space`, its containing block's being `known`: none where how narrow
    /// it can be is asked, so that it takes as little room as they let it
    /// (css-sizing-3 § 5.2.2). A control does by its `width` alone, whatever
    /// its `max-width`, as in Blink.
    fn percent_base(&self, space: AvailableSpace, known: Option<f32>) -> Option<f32> {
        match space {
            AvailableSpace::MinContent => {
                (self.replaced.is_some() || self.style.box_data.width.has_percent()).then_some(0.0)
            }
            _ => known,
        }
    }

    /// What an index no longer in the tree holds until a new box takes it:
    /// nothing of the box that was there. Nothing lays it out, so its
    /// style is not made taffy's; `style` is the tree's own for these
    /// ([`BoxTree::vacant_style`]).
    fn vacant(style: Arc<ComputedStyle>) -> Self {
        Self::with_taffy_style(None, BoxRole::Other, style, taffy::Style::DEFAULT, None)
    }

    fn with_taffy_style(
        node: Option<NodeId>,
        role: BoxRole,
        style: Arc<ComputedStyle>,
        taffy_style: taffy::Style,
        block_item_style: Option<Box<taffy::Style>>,
    ) -> Self {
        Self {
            node,
            pseudo: None,
            role,
            block_item_style,
            taffy_style,
            style,
            children: Vec::new(),
            ordered: None,
            absolute: Vec::new(),
            oof_candidates: OofCandidates::NONE,
            places_floats: false,
            grid_info: DetailedLayoutInfo::None,
            inline: None,
            replaced: None,
            sizes_itself: false,
            percentage_height: None,
            control: None,
            button: false,
            list_box_row: false,
            empty_line: None,
            is_inner_editor: false,
            placeholder: false,
            marker: None,
            span: (1, 1),
            content_shift: 0.0,
            own_baseline: None,
            table_columns: Vec::new(),
            hidden: false,
            clamped: false,
            webkit_box_item: false,
            collapsed_border: None,
            collapsed_borders: None,
            rare: None,
            control_state: None,
            slider_ratio: None,
            background_inside_border: false,
            cache: Cache::new(),
            measured: None,
            layout: Layout::new(),
            parent: None,
            needs_layout: false,
            needs_fragment: true,
            fragment: None,
            link: None,
            inside_inline: false,
            top_layer: false,
            clip_source: None,
        }
    }
}

/// What [`BoxTree::build`] and [`BoxTree::update`] did, for
/// tests and `RUST_LOG=layout=debug`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BoxTreeUpdate {
    /// Everything was built: the first time, or the root element, `<body>`
    /// or what goes to the viewport changed.
    pub full: bool,
    /// Boxes built, anonymous blocks included.
    pub built: usize,
    /// Inline formatting contexts shaped (with something in them).
    pub shaped: usize,
    /// Boxes and inline elements that took a new style in place.
    pub restyled: usize,
    /// Outermost `<svg>`s whose content an update captured again (one
    /// built is in `built`).
    pub svg_captured: usize,
    /// Font family names looked up in the fonts: each name of a
    /// `font-family` value text is shaped in for the first time, aliases
    /// and Chrome's metric-compatible fonts included. What a value came to
    /// is kept, so text in one seen before looks none up.
    pub font_family_names: usize,
}

/// What [`BoxTree::layout`] did, for tests and `RUST_LOG=layout=debug`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LayoutUpdate {
    /// Boxes laid out, not taken from taffy's cache.
    pub laid_out: usize,
    /// Fragments made, not kept from the last layout.
    pub fragments: usize,
    /// Inline formatting contexts broken into lines, not kept from the
    /// last break at the same width beside the same floats.
    pub lines_broken: usize,
    /// Of `lines_broken`, those broken again at their final width as their
    /// fragments were made: their last break was at another width or
    /// beside other floats (taffy measured them since), and inline layout keeps
    /// only the last.
    pub lines_broken_for_fragments: usize,
    /// Lines beside floats broken again from their start: lower down where
    /// there is more room, in less room once taller, without the floats
    /// that turned out on the next line, or beside the floats placed at
    /// their top.
    pub lines_broken_again_beside_floats: usize,
    /// Of `laid_out`, the boxes laid out without taffy's cache because of
    /// floats: next to some, or putting their own into the block
    /// formatting context they share (the cache keys on its inputs alone).
    pub laid_out_beside_floats: usize,
    /// Times an inline formatting context's content was gone over for its
    /// content widths: once for both, twice with atomic inlines (their
    /// min-content and max-content widths differ), none when kept.
    pub content_widths_measured: usize,
    /// Text clusters and glyphs placed (`text-overflow` needs them): the
    /// rest are placed when asked, by paint and hit testing. Not the walk
    /// over each fragment's glyphs that measures its ink, which keeps
    /// none of them placed.
    pub clusters_placed: usize,
    pub glyphs_placed: usize,
    /// What the text fragments of one shaped run in one style share (their
    /// font, metrics and style), made: one for however many lines the run
    /// is on, none when kept from the layout before.
    pub text_runs_made: usize,
    /// Fonts read for a space's advance, the width of the box a selection
    /// over a line's end draws: once for the lines ending in the same run
    /// and style.
    pub space_advances_read: usize,
    /// Glyphs whose ink was measured from their fonts for the text's ink,
    /// not found among those the thread's fonts keep: none for text in
    /// glyphs and fonts laid out before.
    pub glyph_inks_measured: usize,
}

/// How a new style differs from the one a box has (Blink's
/// `StyleDifference`), from the most to the least work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StyleDifference {
    /// Other boxes: built again (`NeedsReattachLayoutTree`).
    Reattach,
    /// The same boxes, laid out again.
    Layout,
    /// Only what is painted, if anything: style recalc flags only other
    /// values, and those that differ only in what goes to the viewport
    /// build everything again.
    Paint,
}

/// What style changes since the box tree last said mean for scroll
/// anchoring, which the renderer does.
#[derive(Debug, Default)]
pub struct ScrollAnchoringChanges {
    /// The elements an anchor in which, or which is, isn't adjusted for:
    /// css-scroll-anchoring's suppression triggers, checked on the way from
    /// an anchor up to its scroller.
    pub disabled: Vec<NodeId>,
    /// The elements whose `overflow-anchor` changed: the scrollers around
    /// them pick their anchors again (Blink's `ClearAncestorScrollAnchors`).
    pub overflow_anchor: Vec<NodeId>,
    /// The elements whose boxes were built again, with what is in them:
    /// an anchor there is gone, and none is picked there before the
    /// layout (Blink destroys their layout objects; the new ones haven't
    /// been laid out). Not when the whole tree is built again, which keeps
    /// the anchors.
    pub rebuilt: Vec<NodeId>,
}

/// Whether a box's new style changes what css-scroll-anchoring's
/// suppression triggers name, which keeps a scroll anchor in it from being
/// adjusted for (Blink's `ComputedStyle::
/// ScrollAnchorDisablingPropertyChanged`): its offsets, margins, padding,
/// sizes, `position` or transform properties.
fn disables_scroll_anchoring(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    (!Arc::ptr_eq(&old.surround, &new.surround) && *old.surround != *new.surround)
        || (!Arc::ptr_eq(&old.box_data, &new.box_data)
            && (old.box_data.width != new.box_data.width
                || old.box_data.height != new.box_data.height
                || old.box_data.min_width != new.box_data.min_width
                || old.box_data.min_height != new.box_data.min_height
                || old.box_data.max_width != new.box_data.max_width
                || old.box_data.max_height != new.box_data.max_height))
        || old.position != new.position
        || (!Arc::ptr_eq(&old.effects, &new.effects)
            && (old.effects.transform != new.effects.transform
                || old.effects.individual_transforms != new.effects.individual_transforms))
}

fn box_data_layout_equal(old: &computed_style::BoxData, new: &computed_style::BoxData) -> bool {
    let computed_style::BoxData {
        box_sizing,
        width,
        height,
        min_width,
        min_height,
        max_width,
        max_height,
        vertical_align,
        // Stacking order only affects paint order.
        z_index: _,
        effective_z_index: _,
    } = old;
    *box_sizing == new.box_sizing
        && *width == new.width
        && *height == new.height
        && *min_width == new.min_width
        && *min_height == new.min_height
        && *max_width == new.max_width
        && *max_height == new.max_height
        && *vertical_align == new.vertical_align
}

fn surround_layout_equal(
    old: &computed_style::SurroundData,
    new: &computed_style::SurroundData,
    both_sticky: bool,
) -> bool {
    let computed_style::SurroundData {
        margin,
        padding,
        inset,
    } = old;
    // A sticky box is laid out unmoved: its inset is read after layout, for
    // how it moves as its scrollport scrolls.
    *margin == new.margin && *padding == new.padding && (both_sticky || *inset == new.inset)
}

fn border_layout_equal(old: &computed_style::BorderData, new: &computed_style::BorderData) -> bool {
    let computed_style::BorderData {
        width,
        // Paint-only.
        style: _,
        color: _,
    } = old;
    *width == new.width
}

fn font_layout_equal(
    old: &computed_style::FontDescription,
    new: &computed_style::FontDescription,
) -> bool {
    let computed_style::FontDescription {
        family,
        size,
        weight,
        style,
        stretch,
        variant_caps,
        variant_ligatures,
        variant_numeric,
        variant_east_asian,
        variant_alternates,
        variant_position,
        variant_emoji,
        feature_settings,
        variation_settings,
        kerning,
        optical_sizing,
        size_adjust,
        language_override,
        locale,
        synthesis_weight,
        synthesis_style,
        synthesis_small_caps,
        text_rendering,
        // Parsed only.
        smoothing: _,
    } = old;
    *family == new.family
        && *size == new.size
        && *weight == new.weight
        && *style == new.style
        && *stretch == new.stretch
        && *variant_caps == new.variant_caps
        && *variant_ligatures == new.variant_ligatures
        && *variant_numeric == new.variant_numeric
        && *variant_east_asian == new.variant_east_asian
        && *variant_alternates == new.variant_alternates
        && *variant_position == new.variant_position
        && *variant_emoji == new.variant_emoji
        && *feature_settings == new.feature_settings
        && *variation_settings == new.variation_settings
        && *kerning == new.kerning
        && *optical_sizing == new.optical_sizing
        && *size_adjust == new.size_adjust
        && *language_override == new.language_override
        && *locale == new.locale
        && *synthesis_weight == new.synthesis_weight
        && *synthesis_style == new.synthesis_style
        && *synthesis_small_caps == new.synthesis_small_caps
        && *text_rendering == new.text_rendering
}

fn rare_inherited_layout_equal(
    old: &computed_style::RareInherited,
    new: &computed_style::RareInherited,
) -> bool {
    let computed_style::RareInherited {
        list_style_type,
        list_style_position,
        list_style_image,
        letter_spacing,
        word_spacing,
        tab_size,
        text_indent,
        word_break,
        overflow_wrap,
        direction,
        text_security,
        border_spacing,
        border_collapse,
        caption_side,
        empty_cells,
        hyphens,
        // Paint-only, parsed-only, pointer, or highlight properties.
        applied_text_decorations: _,
        text_shadow: _,
        text_fill_color: _,
        text_stroke_width: _,
        text_stroke_color: _,
        image_rendering: _,
        text_underline_offset: _,
        text_underline_position: _,
        text_decoration_skip_ink: _,
        user_select: _,
        user_modify: _,
        cursor: _,
        forced_color_adjust: _,
        print_color_adjust: _,
        color_scheme: _,
        tap_highlight_color: _,
        text_size_adjust: _,
        caret_color: _,
        scrollbar_color: _,
        highlight: _,
    } = old;
    *list_style_type == new.list_style_type
        && *list_style_position == new.list_style_position
        && *list_style_image == new.list_style_image
        && *letter_spacing == new.letter_spacing
        && *word_spacing == new.word_spacing
        && *tab_size == new.tab_size
        && *text_indent == new.text_indent
        && *word_break == new.word_break
        && *overflow_wrap == new.overflow_wrap
        && *direction == new.direction
        && *text_security == new.text_security
        && *border_spacing == new.border_spacing
        && *border_collapse == new.border_collapse
        && *caption_side == new.caption_side
        && *empty_cells == new.empty_cells
        && *hyphens == new.hyphens
}

fn rare_layout_equal(
    old: &computed_style::RareNonInherited,
    new: &computed_style::RareNonInherited,
) -> bool {
    let computed_style::RareNonInherited {
        animations,
        grid_template_columns,
        grid_template_rows,
        grid_template_areas,
        grid_auto_columns,
        grid_auto_rows,
        grid_auto_flow,
        grid_row_start,
        grid_row_end,
        grid_column_start,
        grid_column_end,
        counter_reset,
        counter_increment,
        counter_set,
        content,
        object_fit,
        object_position,
        aspect_ratio,
        contain_intrinsic_width,
        contain_intrinsic_height,
        box_orient,
        box_direction,
        box_pack,
        box_align,
        box_flex,
        box_ordinal_group,
        line_clamp,
        contain,
        content_visibility,
        container_type,
        container_name,
        specified_display_webkit_box,
        // Paint-only, parsed-only, scroll-anchoring, or non-inherited/highlight variables.
        non_inherited_variables: _,
        highlight_variables: _,
        border_radius: _,
        clip: _,
        clip_path: _,
        masks: _,
        text_decoration_style: _,
        text_decoration_color: _,
        text_decoration_thickness: _,
        filter: _,
        backdrop_filter: _,
        isolation: _,
        mix_blend_mode: _,
        resize: _,
        scroll_behavior: _,
        overflow_anchor: _,
        // Nothing in it moves: how far it reaches comes with its fragment.
        overflow_clip_margin: _,
        // Where scrolling goes, which asks for them then.
        overscroll_behavior_x: _,
        overscroll_behavior_y: _,
        scroll_insets: _,
        // How the scrollbars look, which lie over the content: the property
        // trees'. (`BoxTree::restyle` looks at the room a text area and a
        // list box keep for theirs.)
        scrollbar_width: _,
        scrollbar_gutter: _,
        webkit_scrollbars: _,
        webkit_scrollbar_units: _,
        border_image: _,
        outline_width: _,
        outline_style: _,
        outline_color: _,
        outline_offset: _,
        perspective: _,
        perspective_origin: _,
        // Only which out-of-flow boxes it contains, as `perspective` does:
        // `BoxTree::restyle` looks at that.
        will_change: _,
        touch_action: _,
    } = old;
    *animations == new.animations
        && *grid_template_columns == new.grid_template_columns
        && *grid_template_rows == new.grid_template_rows
        && *grid_template_areas == new.grid_template_areas
        && *grid_auto_columns == new.grid_auto_columns
        && *grid_auto_rows == new.grid_auto_rows
        && *grid_auto_flow == new.grid_auto_flow
        && *grid_row_start == new.grid_row_start
        && *grid_row_end == new.grid_row_end
        && *grid_column_start == new.grid_column_start
        && *grid_column_end == new.grid_column_end
        && *counter_reset == new.counter_reset
        && *counter_increment == new.counter_increment
        && *counter_set == new.counter_set
        && *content == new.content
        && *object_fit == new.object_fit
        && *object_position == new.object_position
        && *aspect_ratio == new.aspect_ratio
        && *contain_intrinsic_width == new.contain_intrinsic_width
        && *contain_intrinsic_height == new.contain_intrinsic_height
        && *box_orient == new.box_orient
        && *box_direction == new.box_direction
        && *box_pack == new.box_pack
        && *box_align == new.box_align
        && *box_flex == new.box_flex
        && *box_ordinal_group == new.box_ordinal_group
        && *line_clamp == new.line_clamp
        && *contain == new.contain
        && *content_visibility == new.content_visibility
        && *container_type == new.container_type
        && *container_name == new.container_name
        && *specified_display_webkit_box == new.specified_display_webkit_box
}

fn layout_equal(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    let ComputedStyle {
        display,
        original_display,
        position,
        float,
        clear,
        overflow_x,
        overflow_y,
        table_layout,
        text_overflow,
        appearance,
        effective_appearance,
        unicode_bidi,
        line_height,
        text_align,
        white_space_collapse,
        text_wrap_mode,
        text_transform,
        visibility,
        pointer_events,
        variables,
        font,
        rare_inherited,
        svg,
        box_data,
        surround,
        border,
        flex,
        transitions,
        svg_non_inherited,
        rare,
        // Paint-only, hit-test-only, or style-invalidation-only fields.
        background_color: _,
        text_decoration_line: _,
        opacity: _,
        unit_flags: _,
        explicit_inheritance: _,
        color: _,
        inside_blocking_wheel_event_handler: _,
        is_inert: _,
        effects: _,
        backgrounds: _,
    } = old;
    let both_sticky = *position == Position::Sticky && new.position == Position::Sticky;
    *display == new.display
        && *original_display == new.original_display
        && *position == new.position
        && *float == new.float
        && *clear == new.clear
        && *overflow_x == new.overflow_x
        && *overflow_y == new.overflow_y
        && *table_layout == new.table_layout
        && *text_overflow == new.text_overflow
        && *appearance == new.appearance
        && *effective_appearance == new.effective_appearance
        && *unicode_bidi == new.unicode_bidi
        && *line_height == new.line_height
        && *text_align == new.text_align
        && *white_space_collapse == new.white_space_collapse
        && *text_wrap_mode == new.text_wrap_mode
        && *text_transform == new.text_transform
        && *visibility == new.visibility
        && *pointer_events == new.pointer_events
        && *variables == new.variables
        && (Arc::ptr_eq(font, &new.font) || font_layout_equal(font, &new.font))
        && (Arc::ptr_eq(rare_inherited, &new.rare_inherited)
            || rare_inherited_layout_equal(rare_inherited, &new.rare_inherited))
        && (Arc::ptr_eq(svg, &new.svg) || **svg == *new.svg)
        && (Arc::ptr_eq(box_data, &new.box_data) || box_data_layout_equal(box_data, &new.box_data))
        && (Arc::ptr_eq(surround, &new.surround)
            || surround_layout_equal(surround, &new.surround, both_sticky))
        && (Arc::ptr_eq(border, &new.border) || border_layout_equal(border, &new.border))
        && (Arc::ptr_eq(flex, &new.flex) || **flex == *new.flex)
        && (Arc::ptr_eq(transitions, &new.transitions) || **transitions == *new.transitions)
        && (Arc::ptr_eq(svg_non_inherited, &new.svg_non_inherited)
            || **svg_non_inherited == *new.svg_non_inherited)
        && (Arc::ptr_eq(rare, &new.rare) || rare_layout_equal(rare, &new.rare))
}

impl StyleDifference {
    fn between(old: &ComputedStyle, new: &ComputedStyle) -> Self {
        // Whether the box is in the flow decides the shape of the tree:
        // an out-of-flow one or a float is blockified, and its parent's
        // content is collected again.
        if old.display != new.display
            || old.is_out_of_flow() != new.is_out_of_flow()
            || (old.float == Float::None) != (new.float == Float::None)
        {
            return Self::Reattach;
        }
        // A `<clipPath>` is captured as the box is built.
        if !Arc::ptr_eq(&old.rare, &new.rare) {
            let url = |style: &ComputedStyle| {
                matches!(style.rare.clip_path, computed_style::ClipPath::Url(_))
            };
            if (url(old) || url(new)) && old.rare.clip_path != new.rare.clip_path {
                return Self::Reattach;
            }
            // An image that replaces an element, or did.
            if old.rare.content.only_image() != new.rare.content.only_image() {
                return Self::Reattach;
            }
        }
        if layout_equal(old, new) {
            Self::Paint
        } else {
            Self::Layout
        }
    }
}

/// What giving boxes their content needs besides the tree (`set_content`
/// and the table's parts).
struct ContentContext<'a> {
    text: &'a mut TextContext,
    /// Inside a line clamp container: inline content here may end with
    /// the clamp's ellipsis, so it is shaped ahead.
    in_line_clamp: bool,
    stats: BoxTreeUpdate,
}

/// The style `element`'s box goes by: `style`, but for an `<input>`
/// button, whose label has the button layout whatever its `display`
/// (Blink's `BaseButtonInputType` makes a `LayoutButton`): a flex or grid
/// one is laid out as a block container (its computed value stays).
fn box_style(
    element: control::ControlElement<'_, '_>,
    style: Arc<ComputedStyle>,
) -> Arc<ComputedStyle> {
    let display = match style.display {
        Display::Flex | Display::Grid | Display::WebkitBox => Display::Block,
        Display::InlineFlex | Display::InlineGrid | Display::WebkitInlineBox => {
            Display::InlineBlock
        }
        _ => return style,
    };
    if !control::is_input_button(element) {
        return style;
    }
    Arc::new(ComputedStyle {
        display,
        ..(*style).clone()
    })
}

/// A box's `overflow` as taffy has it. A scroll container establishes a block
/// formatting context, and a flex item's automatic minimum size is 0; a `clip`
/// axis neither (taffy's `Clip` isn't a scroll container).
fn taffy_overflow(style: &ComputedStyle) -> taffy::Point<taffy::Overflow> {
    let axis = |overflow| match overflow {
        Overflow::Visible => taffy::Overflow::Visible,
        Overflow::Clip => taffy::Overflow::Clip,
        Overflow::Hidden | Overflow::Auto | Overflow::Scroll => taffy::Overflow::Hidden,
    };
    taffy::Point {
        x: axis(style.overflow_x),
        y: axis(style.overflow_y),
    }
}

/// `style` with `overflow: visible`, for an element whose `overflow` went to
/// the viewport, or to the box with a fieldset's contents.
fn visible_overflow(style: &ComputedStyle) -> Arc<ComputedStyle> {
    Arc::new(ComputedStyle {
        overflow_x: Overflow::Visible,
        overflow_y: Overflow::Visible,
        ..style.clone()
    })
}

/// taffy's style for a block-level replaced element; `container` is the
/// style of the flex or grid container it is an item of, if it is one.
///
/// An item keeps its own sizes: the leaf measures it to its natural
/// size, or through its natural ratio from the size it is given
/// ([`Replaced::measure`]), which the flex and grid algorithms need for the
/// item's automatic minimum size and to carry a stretched size through the
/// ratio.
/// Not taffy's `aspect_ratio`, which it applies to the border box. A grid
/// item with a natural size isn't stretched where its alignment is
/// `normal` (css-grid 2, "Grid Item Sizing"), which taffy does for an item
/// it knows is replaced.
///
/// Elsewhere it has the size filled in: taffy's block layout would
/// otherwise stretch an `auto` width to the containing block. A pixel size
/// is converted to the content box; a percentage width stays a percentage
/// (and `box-sizing` is then not taken into account), with an `auto`
/// height following it through taffy's `aspect_ratio` if there is a
/// natural ratio. Only then: taffy applies the ratio to the border box.
///
/// One that takes its containing block's height ([`sizes_itself`]) has no
/// size there: `BoxTree`'s layout of it works it out.
fn replaced_taffy_style(
    style: &ComputedStyle,
    role: BoxRole,
    replaced: &Replaced,
    container: Option<&ComputedStyle>,
    calcs: &CalcValues,
) -> taffy::Style {
    use taffy::Dimension;

    let (effective_ratio, uses_box_sizing) = replaced.effective_ratio(style);
    if let Some(container) = container {
        let mut taffy_style = taffy_style(style, calcs);
        taffy_style.aspect_ratio = if uses_box_sizing {
            effective_ratio
        } else {
            None
        };
        taffy_style.item_is_replaced =
            container.display.is_grid() && replaced.natural_size().is_some();
        return taffy_style;
    }
    let mut taffy_style = taffy_style(style, calcs);
    taffy_style.aspect_ratio = None;
    if sizes_itself(style, container) {
        // `stretch` is of the room between its insets, which taffy knows.
        if style.box_data.width != Size::Stretch {
            taffy_style.size.width = Dimension::auto();
        }
        taffy_style.size.height = Dimension::auto();
        taffy_style.min_size = taffy::Size::auto();
        taffy_style.max_size = taffy::Size::auto();
        // An `auto` size isn't stretched, then, nor between insets, unless
        // it is the style's and its alignment says so.
        taffy_style.item_is_replaced = true;
        let stretches = |align: &mut taffy::AlignSelf| *align == taffy::AlignSelf::STRETCH;
        if style.box_data.width != Size::Auto {
            taffy_style.justify_self.take_if(stretches);
        }
        if style.box_data.height != Size::Auto {
            taffy_style.align_self.take_if(stretches);
        }
        return taffy_style;
    }
    let border_box_ratio = uses_box_sizing && style.box_data.box_sizing == BoxSizing::BorderBox;
    if !border_box_ratio {
        taffy_style.box_sizing = taffy::BoxSizing::ContentBox;
    }
    // Only a ratio: its margin box the containing block's width (CSS 2 §
    // 10.3.3's `auto` width, as a block's), the height through the ratio
    // (`Replaced::fills_width`).
    if replaced.fills_width(style, None) {
        let (mut px, mut percent) = (0.0, 100.0);
        let mut expr_subtractions: Vec<computed_style::CalcExprNode> = Vec::new();
        let mut leave = |value: &LengthPercentage| match value {
            LengthPercentage::Px(v) => px -= *v,
            LengthPercentage::Percent(p) => percent -= *p,
            LengthPercentage::Calc {
                px: v, percent: p, ..
            } => {
                px -= *v;
                percent -= *p;
            }
            LengthPercentage::Expr(expr) => {
                expr_subtractions.push(expr.root.clone().negate());
            }
        };
        for margin in [&style.surround.margin.left, &style.surround.margin.right] {
            if let LengthPercentageOrAuto::LengthPercentage(margin) = margin {
                leave(margin);
            }
        }
        // The ratio is of the content box, or of the border box.
        if !border_box_ratio {
            leave(&LengthPercentage::Px(style.border.width.left));
            leave(&LengthPercentage::Px(style.border.width.right));
            leave(&style.surround.padding.left);
            leave(&style.surround.padding.right);
        }
        taffy_style.size.width = if expr_subtractions.is_empty() {
            Dimension::calc(calcs.handle(px, percent, true))
        } else {
            expr_subtractions.push(computed_style::CalcExprNode::Percent(percent));
            expr_subtractions.push(computed_style::CalcExprNode::Px(px));
            let expr = Arc::new(computed_style::CalcExpression::new(
                computed_style::CalcExprNode::sum(expr_subtractions),
                true,
            ));
            Dimension::calc(calcs.handle_expr(&expr))
        };
        taffy_style.size.height = Dimension::auto();
        taffy_style.aspect_ratio = effective_ratio;
        return taffy_style;
    }
    // What the element would be with no containing block: pixel sizes and
    // the natural ones, before `min-*` and `max-*`, which taffy applies
    // with percentages of the containing block it knows (a `max-width:
    // 100%` resolved against no width here would be 0).
    let known = replaced.unclamped_content_size(style, Some(0.0), None);
    let ratio = effective_ratio;
    let pad_border_x = style.border.width.left
        + style.border.width.right
        + style.surround.padding.left.px().unwrap_or(0.0)
        + style.surround.padding.right.px().unwrap_or(0.0);
    let pad_border_y = style.border.width.top
        + style.border.width.bottom
        + style.surround.padding.top.px().unwrap_or(0.0)
        + style.surround.padding.bottom.px().unwrap_or(0.0);
    // The intrinsic size keywords are its natural size, as `auto`.
    // A percentage (or a `calc()` with one) stays as `taffy_style` has it.
    taffy_style.size.width = match &style.box_data.width {
        v if v.has_percent() => taffy_style.size.width,
        Size::Stretch => taffy_style.size.width,
        _ => Dimension::length(known.width + if border_box_ratio { pad_border_x } else { 0.0 }),
    };
    let height_is_px = matches!(style.box_data.height, Size::Px(_));
    let height_depends_on_parent =
        matches!(style.box_data.height, Size::Stretch) || style.box_data.height.has_percent();
    let width_depends_on_parent =
        matches!(style.box_data.width, Size::Stretch) || style.box_data.width.has_percent();
    // `min-width` or `max-width` may change the width taffy lays it out at.
    let width_is_clamped = style.box_data.max_width != MaxSize::None
        || style.box_data.min_width != Size::Auto && style.box_data.min_width != Size::Px(0.0);
    // An out-of-flow or root (`LAYOUT_VIEW` ICB) containing block always has a
    // definite height, so a percentage/`stretch` height (notably UA
    // `:not(:root):fullscreen`'s `height: 100% !important` and standalone
    // `svg|svg:root`'s `height: 100%`) stays on `taffy_style` to resolve
    // against the containing block instead of falling back to the
    // intrinsic/default replaced height (e.g. 150px).
    // Otherwise, an `auto` height follows the width through the ratio where the
    // width isn't known here: a percentage, `stretch`, or what `max-width` and
    // `min-width` leave of it (CSS 2 § 10.4's table: a `max-width: 100%`
    // image or `<svg>` shrinks keeping its shape).
    taffy_style.size.height =
        if (style.is_out_of_flow() || role == BoxRole::RootElement) && height_depends_on_parent {
            taffy_style.size.height
        } else {
            match ratio {
                Some(ratio) if !height_is_px && (width_depends_on_parent || width_is_clamped) => {
                    taffy_style.aspect_ratio = Some(ratio);
                    Dimension::auto()
                }
                _ => Dimension::length(
                    known.height + if border_box_ratio { pad_border_y } else { 0.0 },
                ),
            }
        };
    taffy_style
}

/// Whether a replaced element or control's own layout sizes it: among
/// blocks or out of flow (not in `container`, a flex or grid container)
/// with a percentage of its containing block's height. taffy's block
/// layout neither gives it a width through its ratio from such a height,
/// nor its natural size where the containing block's height isn't
/// definite.
fn sizes_itself(style: &ComputedStyle, container: Option<&ComputedStyle>) -> bool {
    container.is_none() && Replaced::needs_containing_height(style)
}

/// A block container's content, in order, with inline elements flattened.
enum Child {
    Block(taffy::NodeId),
    Inline(InlineItem),
}

impl BoxTree {
    /// The device scale factor that an `image-set()` picks its image by from
    /// now on: whether the boxes are to be made again for it, by the next
    /// [`BoxTree::update`].
    pub fn set_device_scale_factor(&mut self, device_scale_factor: f32) -> bool {
        if device_scale_factor != self.device_scale_factor {
            self.device_scale_factor = device_scale_factor;
            self.rescaled |= self.shows_image_set;
        }
        self.rescaled
    }

    /// What the style changes since last taken mean for scroll anchoring.
    pub fn take_scroll_anchoring_changes(&mut self) -> ScrollAnchoringChanges {
        std::mem::take(&mut self.scroll_anchoring)
    }

    /// A tree of only the `LayoutView`, for what `document` says of the
    /// whole document's boxes.
    fn empty(document: DocumentBoxes) -> Self {
        let mut view_style = ComputedStyle {
            display: Display::Block,
            ..ComputedStyle::initial()
        };
        view_style.rare_inherited_mut().direction = document.viewport_direction;
        let calcs = CalcValues::default();
        Self {
            boxes: vec![LayoutBox::new(
                None,
                BoxRole::LayoutView,
                Arc::new(view_style),
                &calcs,
            )],
            unused: Vec::new(),
            vacant_style: Arc::new(ComputedStyle::initial()),
            elements: NodeIdHashMap::default(),
            top_layer_backdrops: NodeIdHashMap::default(),
            texts: NodeIdHashMap::default(),
            inlines: BTreeSet::new(),
            document,
            last_layout: LayoutUpdate::default(),
            glyph_ink: ::text::GlyphInk::default(),
            calcs,
            counters: counters::Counters::default(),
            lists: list_items::ListOrdinals::default(),
            marker_texts: NodeIdHashMap::default(),
            device_scale_factor: 1.0,
            shows_image_set: false,
            rescaled: false,
            counter_passes: 0,
            measuring_width: false,
            scroll_anchoring: ScrollAnchoringChanges::default(),
            svg_clients: NodeIdHashMap::default(),
            top_layer_dirty: false,
            container_layout_retries: 0,
        }
    }

    /// Takes the counters' texts, by element and pseudo-element, and the
    /// elements that take part (`set_counters`).
    fn set_counter_texts(
        &mut self,
        texts: rustc_hash::FxHashMap<(NodeId, PseudoId), Arc<str>>,
        relevant: NodeIdHashMap<counters::Directives>,
        lists: bool,
    ) {
        self.counters = counters::Counters {
            texts,
            relevant,
            lists,
        };
        if !lists {
            self.lists = list_items::ListOrdinals::default();
        }
    }

    /// Whether there is an out-of-flow box among box `index`'s
    /// descendants.
    fn has_out_of_flow_below(&self, index: usize) -> bool {
        let mut stack = self.boxes[index].children.clone();
        while let Some(child) = stack.pop() {
            let b = &self.boxes[usize::from(child)];
            if b.style.is_out_of_flow() {
                return true;
            }
            stack.extend(b.children.iter().copied());
        }
        false
    }

    /// Whether one of box `index`'s children is an anonymous table box.
    fn has_anonymous_table_box(&self, index: usize) -> bool {
        self.boxes[index]
            .children
            .iter()
            .any(|&child| self.boxes[usize::from(child)].role == BoxRole::AnonymousTable)
    }

    /// Clears layout caches and marks layout dirty from `element`'s box up to
    /// the root so an interleaved layout pass is guaranteed to revisit it
    /// (including through fixed-size non-container wrappers).
    pub fn mark_element_needs_layout(&mut self, element: NodeId) {
        if let Some(&index) = self.elements.get(&element) {
            self.clear_caches_to_root(index);
        }
    }

    fn clear_caches_to_root(&mut self, index: usize) {
        let mut next = Some(index);
        while let Some(idx) = next {
            let b = &mut self.boxes[idx];
            b.needs_layout = true;
            b.needs_fragment = true;
            b.clear_cache();
            if let Some(inline) = &mut b.inline {
                inline.atomics_changed();
            }
            next = b.parent;
        }
    }

    /// Box `index` is laid out again, and so are its ancestors
    /// (`SetNeedsLayout` with `MarkContainerChainForLayout`): their taffy
    /// caches are cleared, up to the first marked already.
    fn mark_needs_layout(&mut self, index: usize) {
        // An out-of-flow box is laid out by its containing block, which
        // this walk reaches: the containing block is one of its ancestors.
        let mut next = Some(index);
        while let Some(index) = next {
            let b = &mut self.boxes[index];
            if b.needs_layout {
                return;
            }
            // Laid out again with its cache gone, it makes its fragment
            // again too.
            b.needs_layout = true;
            b.clear_cache();
            // An atomic inline in it may take other room.
            if let Some(inline) = &mut b.inline {
                inline.atomics_changed();
            }
            next = b.parent;
        }
    }

    /// Box `index` makes its fragment again (a new style), and so do its
    /// ancestors, to hold it.
    fn mark_needs_fragment(&mut self, index: usize) {
        let mut next = Some(index);
        while let Some(index) = next {
            let b = &mut self.boxes[index];
            if b.needs_fragment {
                return;
            }
            b.needs_fragment = true;
            next = b.parent;
        }
    }

    /// The boxes holding box `index`'s inline content: itself, if it is an
    /// inline formatting context, or its anonymous blocks; of the box that
    /// has a fieldset's contents ([`Self::content_holder`]).
    fn contents(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        let index = self.content_holder(index);
        let b = &self.boxes[index];
        b.inline.is_some().then_some(index).into_iter().chain(
            b.children
                .iter()
                .map(|&child| usize::from(child))
                .filter(|&child| self.boxes[child].role == BoxRole::AnonymousBlock),
        )
    }

    /// Puts `b` into an unused index, or a new one.
    fn allocate(&mut self, b: LayoutBox) -> usize {
        match self.unused.pop() {
            Some(index) => {
                self.boxes[index] = b;
                index
            }
            None => {
                let index = self.boxes.len();
                self.boxes.push(b);
                index
            }
        }
    }

    /// Indexes the text nodes and `<br>`s in box `index`'s inline content
    /// (`BoxTree::texts`).
    fn index_texts(&mut self, index: usize) {
        if let Some(inline) = &self.boxes[index].inline {
            self.texts.extend(inline.nodes().map(|node| (node, index)));
            self.inlines
                .extend(inline.inline_elements().map(|node| (node, index)));
        }
    }

    /// Takes those in box `index`'s inline content out of the index, before
    /// it goes.
    fn forget_texts(&mut self, index: usize) {
        if let Some(inline) = &self.boxes[index].inline {
            for node in inline.inline_elements() {
                self.inlines.remove(&(node, index));
            }
            for node in inline.nodes() {
                if self.texts.get(&node) == Some(&index) {
                    self.texts.remove(&node);
                }
            }
        }
    }

    /// Box `index` and its descendants are no longer in the tree.
    fn release(&mut self, index: usize) {
        self.forget_texts(index);
        let vacant = LayoutBox::vacant(self.vacant_style.clone());
        let b = std::mem::replace(&mut self.boxes[index], vacant);
        // Its element may have a new box already.
        if let Some(node) = b.node {
            if self.elements.get(&node) == Some(&index) {
                self.elements.remove(&node);
            }
            if self.top_layer_backdrops.get(&node) == Some(&index) {
                self.top_layer_backdrops.remove(&node);
            }
        }
        if let Some(marker) = b.marker {
            self.release(marker.into());
        }
        // Not an atomic inline that went to another box with its content.
        for child in b.children {
            if self.boxes[usize::from(child)].parent == Some(index) {
                self.release(child.into());
            }
        }
        self.unused.push(index);
    }

    /// The text the counters gave `node`'s `pseudo` (a list item's
    /// marker's, or one showing a counter), for tests.
    pub fn counter_text_for_testing(&self, node: NodeId, pseudo: PseudoId) -> Option<String> {
        if pseudo == PseudoId::Marker && self.counters.lists {
            return self.marker_texts.get(&node).map(|text| text.to_string());
        }
        self.counters
            .texts
            .get(&(node, pseudo))
            .map(|text| text.to_string())
    }

    /// How many times an update has worked the counters out again, for
    /// tests.
    pub fn counter_passes_for_testing(&self) -> usize {
        self.counter_passes
    }

    /// How many times a list's items were numbered (`list_items`), and
    /// whether the lists number their own, for tests.
    pub fn lists_numbered_for_testing(&self) -> (usize, bool) {
        (self.lists.numbered(), self.counters.lists)
    }

    /// How many nodes the index of what a selection goes over has
    /// (`BoxTree::texts`), stale ones included.
    pub fn texts_for_testing(&self) -> usize {
        self.texts.len()
    }

    /// How many entries the index of the boxes inline elements are in
    /// (`BoxTree::inlines`) has, stale ones included.
    pub fn inlines_for_testing(&self) -> usize {
        self.inlines.len()
    }

    /// How many boxes the tree has room for, in use or not: for tests that
    /// check an update reuses the room of the boxes it drops.
    pub fn capacity_for_testing(&self) -> usize {
        self.boxes.len()
    }

    /// The last fragment of the box numbered `index` (`BoxFragment::
    /// layout_box`), if it has one.
    pub fn fragment_of_box_for_testing(&self, index: u32) -> Option<&Arc<BoxFragment>> {
        self.boxes
            .get(usize::try_from(index).ok()?)?
            .fragment
            .as_ref()
    }

    /// Box `index` holds inline `content`: its atomic inlines, out-of-flow
    /// boxes and floats are its children.
    fn adopt_atomics(&mut self, index: usize, content: &[InlineItem]) {
        let children: Vec<taffy::NodeId> = content
            .iter()
            .filter_map(|item| match item {
                InlineItem::Atomic(id, _)
                | InlineItem::OutOfFlow(id, _)
                | InlineItem::Float(id) => Some(*id),
                _ => None,
            })
            .collect();
        for &child in &children {
            self.boxes[usize::from(child)].parent = Some(index);
            self.resolve_in_container(usize::from(child));
        }
        self.boxes[index].children = children;
    }

    /// Sets what box `index`'s taffy style takes from the box it is in.
    ///
    /// It floats, and clears floats, to the side the flow-relative values of
    /// `float` and `clear` mean in its containing block, that box, by that
    /// one's `direction` and not its own. The box around is given its
    /// content again when its direction changes, so they are resolved again
    /// too.
    ///
    /// A block container's `justify-items` is for the elements that are its
    /// children: not for an anonymous block, which fills the container's
    /// width whatever it says (Blink's `IsAnonymousBlockFlow`), nor for a
    /// block in an inline element, whose parent that one is.
    fn resolve_in_container(&mut self, index: usize) {
        let Some(parent) = self.boxes[index].parent else {
            return;
        };
        let container = &self.boxes[parent].style;
        let direction = container.rare_inherited.direction;
        let has_items = container.display.is_flexible_or_grid();
        let b = &mut self.boxes[index];
        let (float, clear) = taffy_float(&b.style, direction);
        let justify_self = if b.style.flex.justify_self.is_some() {
            b.taffy_style.justify_self
        } else if !has_items && (b.role == BoxRole::AnonymousBlock || b.inside_inline) {
            Some(taffy::AlignItems::NORMAL)
        } else {
            None
        };
        for style in [Some(&mut b.taffy_style), b.block_item_style.as_deref_mut()]
            .into_iter()
            .flatten()
        {
            style.float = float;
            style.clear = clear;
            style.justify_self = justify_self;
        }
    }

    /// Gives box `index` its content: an inline formatting context if it
    /// is all inline, otherwise block children with each run of inline
    /// content wrapped in an anonymous block. A flex or grid container's is
    /// never inline: each run is an anonymous item (css-flexbox 1, "Flex
    /// Items"; css-grid 2, "Grid Items"). An out-of-flow box or a float
    /// goes with the inline content before it, if there is any that
    /// doesn't collapse away; otherwise among the blocks (Blink's
    /// `LayoutBlockFlow::AddChild`), as it always does in a flex or grid
    /// container. Floats with no other inline content than that, or
    /// out-of-flow boxes, are among the blocks too: Blink lays them out in
    /// an inline formatting context with no lines, the same as the block
    /// layout places them.
    fn set_content(&mut self, cx: &mut ContentContext<'_>, index: usize, content: Vec<Child>) {
        // A table, row group or row: its parts, with the missing ones made.
        if matches!(
            table::TablePart::of(self.boxes[index].style.display),
            Some(table::TablePart::Table | table::TablePart::RowGroup | table::TablePart::Row)
        ) {
            self.set_table_content(cx, index, content);
            return;
        }
        // Table parts out of a table go into an anonymous one.
        let content = self.wrap_misparented(cx, index, content);
        let has_items = self.boxes[index].style.display.is_flexible_or_grid();
        let only_floats = content
            .iter()
            .any(|c| matches!(c, Child::Inline(InlineItem::Float(_))))
            && content.iter().all(|c| match c {
                Child::Inline(InlineItem::Float(_) | InlineItem::OutOfFlow(..)) => true,
                Child::Inline(item) => {
                    InlineItem::is_collapsible_space_only(std::slice::from_ref(item))
                }
                Child::Block(_) => false,
            });
        if !has_items && !only_floats && !content.iter().any(|c| matches!(c, Child::Block(_))) {
            let items: Vec<InlineItem> = content
                .into_iter()
                .map(|c| match c {
                    Child::Inline(item) => item,
                    Child::Block(_) => unreachable!(),
                })
                .collect();
            let style = self.boxes[index].style.clone();
            let editor = self.boxes[index].is_inner_editor
                || (self.boxes[index].empty_line.is_some()
                    && style.white_space_collapse.preserves_newlines());
            let inline = InlineContent::new(
                cx.text,
                &style,
                &items,
                truncates(&style),
                cx.in_line_clamp,
                editor,
            );
            cx.stats.shaped = cx.stats.shaped.wrapping_add(usize::from(inline.is_some()));
            cx.stats.font_family_names = cx
                .stats
                .font_family_names
                .wrapping_add(cx.text.take_family_names());
            self.boxes[index].inline = inline;
            self.index_texts(index);
            self.adopt_atomics(index, &items);
            return;
        }
        let mut children = Vec::new();
        let mut run = Vec::new();
        // Whether a block box is in the flow before the run: its lines
        // aren't the element's first formatted line then. Floats and
        // out-of-flow boxes don't count (Blink keeps those in its
        // anonymous block with the text), nor do a flex or grid
        // container's items: an anonymous item isn't an anonymous block
        // box, its first line is always indented (Chrome).
        let mut after_block = false;
        for child in content {
            match child {
                Child::Block(id) => {
                    self.anonymous_block(cx, index, &mut run, after_block, &mut children);
                    children.push(id);
                    after_block = !has_items;
                }
                Child::Inline(InlineItem::OutOfFlow(id, _) | InlineItem::Float(id))
                    if has_items || InlineItem::is_collapsible_space_only(&run) =>
                {
                    self.anonymous_block(cx, index, &mut run, after_block, &mut children);
                    children.push(id);
                }
                Child::Inline(item) => run.push(item),
            }
        }
        self.anonymous_block(cx, index, &mut run, after_block, &mut children);
        let container = has_items.then(|| self.boxes[index].style.clone());
        let webkit_box = container
            .as_ref()
            .is_some_and(|c| c.display.is_webkit_box());
        for &child in &children {
            let b = &mut self.boxes[usize::from(child)];
            b.parent = Some(index);
            let sizing = b
                .replaced
                .as_ref()
                .or(b.control.as_ref().and_then(|c| c.sizing.as_ref()));
            b.sizes_itself = sizing.is_some() && sizes_itself(&b.style, container.as_deref());
            if let Some(sizing) = sizing {
                b.taffy_style = replaced_taffy_style(
                    &b.style,
                    b.role,
                    sizing,
                    container.as_deref(),
                    &self.calcs,
                );
            } else if b.button {
                b.taffy_style =
                    button_taffy_style(&b.style, b.role, container.is_some(), &self.calcs);
            } else if webkit_box || b.webkit_box_item {
                b.taffy_style = role_taffy_style(&b.style, b.role, &self.calcs);
            }
            if webkit_box && let Some(container) = &container {
                webkit_box_item(&b.style, container, &mut b.taffy_style);
            }
            b.webkit_box_item = webkit_box;
            self.resolve_in_container(usize::from(child));
        }
        self.boxes[index].children = children;
    }
}

/// Whether a block container's lines are truncated with an ellipsis: it
/// has `text-overflow: ellipsis` and clips its overflow (css-overflow 4;
/// Blink's `ShouldTruncateOverflowingText`).
fn truncates(style: &ComputedStyle) -> bool {
    style.text_overflow == TextOverflow::Ellipsis && clips_content(style)
}

impl BoxTree {
    /// Counts the text clusters and glyphs that making an inline formatting
    /// context's fragments placed (`LayoutUpdate`).
    fn count_text_placed(&mut self, text: inline::TextPlaced) {
        let layout = &mut self.last_layout;
        layout.clusters_placed = layout.clusters_placed.saturating_add(text.clusters);
        layout.glyphs_placed = layout.glyphs_placed.saturating_add(text.glyphs);
        layout.text_runs_made = layout.text_runs_made.saturating_add(text.runs_made);
        layout.space_advances_read = layout
            .space_advances_read
            .saturating_add(text.space_advances_read);
    }

    /// Wraps `run` in an anonymous block, unless it is only white space
    /// that would collapse away, or in a flex container, only white space.
    /// Its first line is indented unless it comes `after_block`.
    fn anonymous_block(
        &mut self,
        cx: &mut ContentContext<'_>,
        parent: usize,
        run: &mut Vec<InlineItem>,
        after_block: bool,
        children: &mut Vec<taffy::NodeId>,
    ) {
        let items = std::mem::take(run);
        let empty = if self.boxes[parent].style.display.is_flexible_or_grid() {
            InlineItem::is_white_space_only(&items)
        } else {
            InlineItem::is_collapsible_space_only(&items)
        };
        if items.is_empty() || empty {
            return;
        }
        // Its lines are truncated as the parent's would be (Blink's
        // `ShouldTruncateOverflowingText`).
        let truncates = truncates(&self.boxes[parent].style);
        let style = Arc::new(ComputedStyle::anonymous_block(&self.boxes[parent].style));
        // A text control's inner editor holds only text, never a block:
        // this isn't one.
        let Some(mut inline) =
            InlineContent::new(cx.text, &style, &items, truncates, cx.in_line_clamp, false)
        else {
            return;
        };
        if after_block {
            inline.not_first_formatted_line();
        }
        cx.stats.shaped = cx.stats.shaped.wrapping_add(1);
        cx.stats.font_family_names = cx
            .stats
            .font_family_names
            .wrapping_add(cx.text.take_family_names());
        let mut anonymous = LayoutBox::new(None, BoxRole::AnonymousBlock, style, &self.calcs);
        anonymous.inline = Some(inline);
        cx.stats.built = cx.stats.built.wrapping_add(1);
        let index = self.allocate(anonymous);
        self.index_texts(index);
        self.adopt_atomics(index, &items);
        children.push(index.into());
    }

    /// The viewport's `overflow` on each axis: the root element's, or
    /// `<body>`'s (see [`BoxTree::build`]); `visible` without either.
    pub fn viewport_overflow(&self) -> (Overflow, Overflow) {
        self.document.viewport_overflow
    }

    /// Number of container boxes whose predicted content-box size differed
    /// from actual layout size and required a safety retry during the last
    /// layout pass.
    pub fn container_layout_retries_for_testing(&self) -> u32 {
        self.container_layout_retries
    }

    /// Lays the tree out for a viewport of `viewport` CSS px and returns
    /// the `LayoutView`'s fragment; its text's ink is measured with the
    /// glyphs' ink `text`'s fonts keep.
    pub fn layout(&mut self, viewport: SizeF, text: &mut TextContext) -> Arc<BoxFragment> {
        self.layout_inner(viewport, text, None)
    }

    /// Lays the tree out for a viewport of `viewport` CSS px while invoking
    /// `callback` synchronously when eligible size query containers resolve
    /// their content-box dimensions (single-pass interleaved style/layout).
    pub fn layout_with_containers(
        &mut self,
        viewport: SizeF,
        text: &mut TextContext,
        callback: &mut dyn ContainerLayoutCallback,
    ) -> Arc<BoxFragment> {
        self.layout_inner(viewport, text, Some(callback))
    }

    fn layout_inner(
        &mut self,
        viewport: SizeF,
        text: &mut TextContext,
        callback: Option<&mut dyn ContainerLayoutCallback>,
    ) -> Arc<BoxFragment> {
        let _span = trace_event::trace_event!("Layout");
        let _part = memory::part(Part::Layout);
        std::mem::swap(&mut self.glyph_ink, &mut text.fonts.glyph_ink);
        let size = taffy::Size {
            width: taffy::Dimension::length(viewport.width),
            height: taffy::Dimension::length(viewport.height),
        };
        // Another viewport is another size in for the `LayoutView` and
        // the boxes below, which taffy's cache keys on: those whose result
        // doesn't change are kept.
        self.boxes[LAYOUT_VIEW].taffy_style.size = size;
        self.last_layout = LayoutUpdate::default();
        self.top_layer_dirty = false;
        self.container_layout_retries = 0;
        // Only this layout's: not those measured for others since.
        self.glyph_ink.take_measured();
        let available = taffy::Size {
            width: AvailableSpace::Definite(viewport.width),
            height: AvailableSpace::Definite(viewport.height),
        };
        if let Some(callback) = callback {
            let mut runner = LayoutRunner {
                tree: self,
                text,
                callback,
            };
            compute_root_layout(&mut runner, LAYOUT_VIEW.into(), available);
        } else {
            compute_root_layout(self, LAYOUT_VIEW.into(), available);
        }
        let fragment = self.fragment(LAYOUT_VIEW.into());
        self.last_layout.glyph_inks_measured = self.glyph_ink.take_measured();
        std::mem::swap(&mut self.glyph_ink, &mut text.fonts.glyph_ink);
        tracing::debug!(
            laid_out = self.last_layout.laid_out,
            fragments = self.last_layout.fragments,
            lines_broken = self.last_layout.lines_broken,
            lines_broken_for_fragments = self.last_layout.lines_broken_for_fragments,
            lines_broken_again_beside_floats = self.last_layout.lines_broken_again_beside_floats,
            laid_out_beside_floats = self.last_layout.laid_out_beside_floats,
            content_widths_measured = self.last_layout.content_widths_measured,
            clusters_placed = self.last_layout.clusters_placed,
            glyphs_placed = self.last_layout.glyphs_placed,
            glyph_inks_measured = self.last_layout.glyph_inks_measured,
            "layout"
        );
        fragment
    }

    /// What the last [`BoxTree::layout`] did.
    /// The element of the box whose inline content text node or `<br>`
    /// `node` is in (an anonymous block's: the nearest box's around it
    /// with an element), if it is laid out: what paints a caret in it.
    pub fn block_of(&self, node: NodeId) -> Option<NodeId> {
        let mut at = Some(*self.texts.get(&node)?);
        while let Some(index) = at {
            if let Some(element) = self.boxes[index].node {
                return Some(element);
            }
            at = self.boxes[index].parent;
        }
        None
    }

    /// Whether `node` is laid out as what a selection goes over (Blink's
    /// `LayoutSelection` walks only nodes with a layout object): a text
    /// node with text left after white space processing, a `<br>`, or a
    /// replaced element.
    pub fn is_rendered(&self, node: NodeId) -> bool {
        if let Some(&index) = self.texts.get(&node) {
            debug_assert!(
                self.boxes[index]
                    .inline
                    .as_ref()
                    .is_some_and(|inline| inline.nodes().any(|n| n == node)),
                "the index keeps up with the boxes' content"
            );
            return true;
        }
        self.elements
            .get(&node)
            .is_some_and(|&index| self.boxes[index].replaced.is_some())
    }

    /// Whether element `node` currently owns a laid-out box in the box tree
    /// (i.e. it is not `display: none`).
    pub fn has_element_box(&self, node: NodeId) -> bool {
        self.elements.contains_key(&node)
    }

    pub fn last_layout(&self) -> LayoutUpdate {
        self.last_layout
    }

    /// Box `id`'s fragment: the last one, unless it or one below was laid
    /// out again or took a new style.
    fn fragment(&mut self, id: taffy::NodeId) -> Arc<BoxFragment> {
        let b = &self.boxes[usize::from(id)];
        if !b.needs_fragment
            && let Some(fragment) = &b.fragment
        {
            return fragment.clone();
        }
        let sides = |r: taffy::Rect<f32>| Sides {
            top: r.top,
            right: r.right,
            bottom: r.bottom,
            left: r.left,
        };
        // The out-of-flow boxes it is the containing block of before all:
        // their parents' fragments (below this one) hold theirs, to paint
        // them where they are in tree order, so those are made again with
        // a new one.
        let index = usize::from(id);
        // By index: making a fragment changes no box's list of these.
        for i in 0..self.boxes[index].absolute.len() {
            let Some(&child) = self.boxes[index].absolute.get(i) else {
                break;
            };
            let child = usize::from(child);
            let anew = self.boxes[child].needs_fragment || self.boxes[child].fragment.is_none();
            self.fragment(child.into());
            if anew {
                let mut next = self.boxes[child].parent.filter(|&i| i != index);
                while let Some(i) = next {
                    self.boxes[i].needs_fragment = true;
                    next = self.boxes[i].parent.filter(|&i| i != index);
                }
            }
        }
        // The lines first: they place the atomic inlines, its children.
        let mut lines = if self.boxes[usize::from(id)].inline.is_some() {
            self.inline_fragments(usize::from(id))
        } else {
            Vec::new()
        };
        // In the order they were laid out, which paint and hit testing
        // follow: the in-flow ones, then the out-of-flow ones it is the
        // containing block of (its own out-of-flow children are their
        // containing block's). An inline formatting context's floats come
        // after its atomic inlines, which its lines refer to by their index.
        // A table's columns have no fragments.
        let inline = self.boxes[index].inline.is_some();
        let listed = |b: &LayoutBox| {
            !b.style.is_out_of_flow()
                && !matches!(
                    table::TablePart::of(b.style.display),
                    Some(table::TablePart::ColumnGroup | table::TablePart::Column)
                )
        };
        let floats = |b: &LayoutBox| inline && b.style.float != Float::None;
        let layout_children = self.layout_children(index);
        let absolute = &self.boxes[index].absolute;
        let mut order: Vec<taffy::NodeId> =
            Vec::with_capacity(layout_children.len().saturating_add(absolute.len()));
        order.extend(layout_children.iter().copied().filter(|&child| {
            let b = &self.boxes[usize::from(child)];
            listed(b) && !floats(b)
        }));
        let in_flow = order.len();
        if inline {
            order.extend(layout_children.iter().copied().filter(|&child| {
                let b = &self.boxes[usize::from(child)];
                listed(b) && floats(b)
            }));
        }
        order.extend(absolute.iter().copied());
        let out_of_flow = self.out_of_flow_places(index, order.get(..in_flow).unwrap_or(&[]));
        // And room for the marker.
        let mut children: Vec<FragmentLink> = Vec::with_capacity(order.len().saturating_add(1));
        for (at, child) in order.into_iter().enumerate() {
            self.boxes[usize::from(child)].link = child_link(index, at);
            let location = self.boxes[usize::from(child)].layout.location;
            children.push(FragmentLink {
                offset: PointF::new(location.x, location.y),
                fragment: self.fragment(child),
            });
        }
        // Last, so as not to move the atomic inlines' indexes the lines
        // refer to. With lines of its own, painted and hit with the first
        // as its first atomic inline (only the line places its children),
        // before anything on it.
        if let Some(marker) = self.boxes[usize::from(id)].marker {
            let marker_child = children.len();
            self.boxes[usize::from(marker)].link = child_link(index, marker_child);
            children.push(self.marker_link(usize::from(id), marker));
            if let Some(first) = lines.first_mut() {
                first.atomic_inlines.insert(
                    0,
                    AtomicInline {
                        child: marker_child,
                        paint_before: 0,
                        after_boxes: 0,
                        hidden: false,
                    },
                );
            }
        }
        let b = &mut self.boxes[usize::from(id)];
        let (mut padding, mut border) = (b.layout.padding, b.layout.border);
        // A table with collapsed borders: its own are its edges' (what its
        // parent's layout of it took from its style isn't).
        if table::TablePart::of(b.style.display) == Some(table::TablePart::Table)
            && let Some(c) = b.collapsed_border
        {
            padding = taffy::Rect::zero();
            border = taffy::Rect {
                top: c.top,
                right: c.right,
                bottom: c.bottom,
                left: c.left,
            };
        }
        let content_size = SizeF::new(
            (b.layout.size.width - padding.left - padding.right - border.left - border.right)
                .max(0.0),
            (b.layout.size.height - padding.top - padding.bottom - border.top - border.bottom)
                .max(0.0),
        );
        let floating = b.style.float != Float::None
            && b.parent
                .is_some_and(|parent| !self.boxes[parent].style.display.is_flexible_or_grid());
        let fixed_to_viewport = self.boxes[usize::from(id)].style.is_fixed()
            && !self.contains_fixed_above(usize::from(id));
        let sticky_below = children
            .iter()
            .any(|child| child.fragment.sticky_below || sticky::sticks(&child.fragment));
        let stacked_below = fragment::stacked_below(&children, &out_of_flow);
        let top_layer = if index == LAYOUT_VIEW {
            self.boxes[LAYOUT_VIEW]
                .children
                .iter()
                .filter(|&&child| self.boxes[usize::from(child)].top_layer)
                .filter_map(|&child| self.boxes[usize::from(child)].fragment.clone())
                .collect()
        } else {
            Vec::new()
        };
        let b = &self.boxes[usize::from(id)];
        let rare = b.rare.as_ref().filter(|rare| match ***rare {
            // One laid out with a legend it no longer has, or shows, keeps
            // what it says.
            RareBox::Legend(_) => {
                !b.style.skips_contents() && self.fieldset_parts(usize::from(id)).is_some()
            }
            RareBox::ProgressBar(_) => true,
        });
        let rare = rare.cloned();
        let b = &mut self.boxes[usize::from(id)];
        let size = SizeF::new(b.layout.size.width, b.layout.size.height);
        let mut fragment = BoxFragment {
            reach: Reach::of_box(
                size,
                fixed_to_viewport,
                &b.style,
                sides(border),
                sides(padding),
                &lines,
                &children,
            ),
            ink: gfx::RectF::default(),
            node: b.node,
            pseudo: b.pseudo,
            // A tree of more boxes than `u32` counts doesn't fit in memory:
            // were one, its last boxes would share a number, and their
            // items be compared by what they draw.
            layout_box: u32::try_from(usize::from(id)).unwrap_or(u32::MAX),
            role: b.role,
            floating,
            image: b.replaced.as_ref().and_then(|r| r.image.clone()),
            gradient: b.replaced.as_ref().and_then(|r| r.gradient.clone()),
            symbol: b
                .replaced
                .as_ref()
                .and_then(replaced::Replaced::counter_symbol),
            canvas: b
                .replaced
                .as_ref()
                .is_some_and(replaced::Replaced::is_canvas),
            video: b
                .replaced
                .as_ref()
                .is_some_and(replaced::Replaced::is_video),
            svg: b
                .replaced
                .as_ref()
                .and_then(|r| r.svg.as_ref())
                .map(|source| Arc::new(source.lay_out(content_size, &mut self.glyph_ink))),
            svg_image: b
                .replaced
                .as_ref()
                .and_then(|r| r.svg_image.map(|(image, _)| image)),
            object_rect: b.replaced.as_ref().filter(|r| r.svg.is_none()).map(|r| {
                let content = gfx::RectF::new(
                    border.left + padding.left,
                    border.top + padding.top,
                    content_size.width,
                    content_size.height,
                );
                r.object_rect(&b.style, content)
            }),
            columns: b.table_columns.clone(),
            hidden: b.hidden || b.clamped,
            fixed_to_viewport,
            inside_inline: b.inside_inline,
            sticky_below,
            fixed_background_on_lines: false,
            stacked: b.style.is_stacked() && b.role != BoxRole::MediaControls,
            stacking_context: b.style.is_stacking_context() || b.role == BoxRole::MediaControls,
            stacked_below,
            blends_below: false,
            blends: false,
            clip_path: clip_path::box_clip_paths(
                &b.style,
                SizeF::new(b.layout.size.width, b.layout.size.height),
                [&sides(border), &sides(padding), &sides(b.layout.margin)],
                b.clip_source.as_deref(),
            ),
            border_collapsed: b.collapsed_border.is_some(),
            background_inside_border: b.background_inside_border,
            collapsed_borders: b.collapsed_borders.clone(),
            rare,
            control_state: b.control_state,
            is_inner_editor: b.is_inner_editor,
            style: b.style.clone(),
            size,
            padding: sides(padding),
            border: sides(border),
            margin: sides(b.layout.margin),
            children,
            out_of_flow,
            top_layer,
            top_layer_box: b.top_layer,
            inline_lines: fragment::InlineLines::new(&lines),
            lines,
        };
        fragment.set_blends_below();
        ink::set(&mut fragment);
        let fragment = Arc::new(fragment);
        b.fragment = Some(fragment.clone());
        b.needs_fragment = false;
        b.needs_layout = false;
        self.last_layout.fragments = self.last_layout.fragments.wrapping_add(1);
        fragment
    }

    /// Box `index`'s out-of-flow children where they are in tree order,
    /// each before the first of `in_flow` (its children that come first in
    /// its fragment) after it. Each is laid out, hoisted to its containing
    /// block, every time it is (the box tree has no `display: none` boxes,
    /// which taffy's hidden layout would leave unhoisted). Their fragments
    /// as they are now: one made before may be made again for another
    /// out-of-flow box in it, made after it.
    fn out_of_flow_places(
        &mut self,
        index: usize,
        in_flow: &[taffy::NodeId],
    ) -> Vec<OutOfFlowPlace> {
        let mut places = Vec::new();
        let mut before = 0;
        for i in 0..self.layout_children(index).len() {
            let child = self.layout_children(index)[i];
            let b = &self.boxes[usize::from(child)];
            if b.top_layer || !b.style.is_out_of_flow() {
                if !b.top_layer && in_flow.get(before) == Some(&child) {
                    #[expect(clippy::arithmetic_side_effects, reason = "in_flow[before] is there")]
                    {
                        before += 1;
                    }
                }
                continue;
            }
            places.push(OutOfFlowPlace {
                before,
                fragment: self.fragment(child),
            });
        }
        places
    }

    /// List item `index`'s outside marker, where it goes: its end at the
    /// start of the first line (moved by the floats beside it, not by
    /// `text-align`), its baseline on the line's; at the start and top of
    /// the content box without one (Blink's `LayoutOutsideListMarker`,
    /// placed by `ListMarker`).
    fn marker_link(&mut self, index: usize, marker: taffy::NodeId) -> FragmentLink {
        let b = &self.boxes[index];
        let (layout, writing_direction) = (b.layout, b.style.writing_direction());
        let item = WritingModeConverter::new(writing_direction, physical_size(layout.size));
        let m = &self.boxes[usize::from(marker)];
        let size = physical_size(m.layout.size);
        let own_converter = WritingModeConverter::new(m.style.writing_direction(), size);
        let point = SizeF::new(0.0, 0.0);
        let at = match (self.first_line(index), self.first_line(marker.into())) {
            (Some(line), Some(own)) => {
                let line = item.to_logical_offset(line, point);
                let own = own_converter.to_logical_offset(own, point);
                LogicalOffset::new(line.inline_offset, line.block_offset - own.block_offset)
            }
            _ => {
                let inset = BoxStrut::from_physical(
                    Sides {
                        top: layout.border.top + layout.padding.top,
                        right: layout.border.right + layout.padding.right,
                        bottom: layout.border.bottom + layout.padding.bottom,
                        left: layout.border.left + layout.padding.left,
                    },
                    writing_direction,
                );
                LogicalOffset::new(inset.inline_start, inset.block_start)
            }
        };
        // Its inline-end there.
        let inline_size = item.to_logical_size(size).inline_size;
        let offset = item.to_physical_offset(
            LogicalOffset::new(at.inline_offset - inline_size, at.block_offset),
            size,
        );
        FragmentLink {
            offset,
            fragment: self.fragment(marker),
        }
    }

    /// Where box `index`'s first line starts, and its baseline, from its
    /// border box's corner: its own, or the first of its in-flow children's
    /// that has one (not a float's, nor an out-of-flow box's).
    fn first_line(&self, index: usize) -> Option<PointF> {
        let b = &self.boxes[index];
        if let Some(inline) = &b.inline {
            let origin = content_origin(b);
            return inline
                .first_line()
                .map(|(start, baseline)| PointF::new(origin.x + start, origin.y + baseline));
        }
        // An outside marker that is a symbol alone.
        if let Some(replaced) = &b.replaced {
            return replaced
                .baseline()
                .map(|baseline| PointF::new(0.0, baseline));
        }
        self.layout_children(index).iter().find_map(|&id| {
            let child = &self.boxes[usize::from(id)];
            if child.style.is_out_of_flow() || child.style.float != Float::None {
                return None;
            }
            let location = child.layout.location;
            self.first_line(usize::from(id))
                .map(|line| PointF::new(location.x + line.x, location.y + line.y))
        })
    }

    /// Inline formatting context `index`'s lines, as they were broken when
    /// it was laid out for real (Blink's fragment items are its inline
    /// layout's own result), and its atomic inlines, laid out there,
    /// placed. They are broken again only if taffy has measured it since
    /// (its atomic inlines sized again in the height it was laid out in), or
    /// if its box didn't end up as wide as they were broken at.
    fn inline_fragments(&mut self, index: usize) -> Vec<LineFragment> {
        let mut inline = self.boxes[index]
            .inline
            .take()
            .expect("an inline formatting context");
        let Layout {
            size,
            padding,
            border,
            ..
        } = self.boxes[index].layout;
        let width = size.width - padding.left - padding.right - border.left - border.right;
        let width = width.max(0.0);
        let (laid_out_at, beside, height) = inline.laid_out();
        let beside = beside.clone();
        inline.set_height(height);
        // The width they were broken at itself, not the border box's less
        // its padding and border, which is that width with float noise
        // and so would never be the one they were last broken at.
        let at = laid_out_at
            .filter(|at| (at - width).abs() <= WIDTH_NOISE)
            .unwrap_or(width);
        let broken = self.last_layout.lines_broken;
        inline.break_lines(Some(at), &beside, self);
        if self.last_layout.lines_broken != broken {
            let update = &mut self.last_layout;
            update.lines_broken_for_fragments = update.lines_broken_for_fragments.wrapping_add(1);
        }
        let (lines, placed, text) =
            inline.fragments(content_origin(&self.boxes[index]), &mut self.glyph_ink);
        self.count_text_placed(text);
        for (&atomic, placed_at) in inline.atomics().iter().zip(placed) {
            let b = &mut self.boxes[usize::from(atomic)];
            // Its own `position: relative` too, as taffy does for the
            // boxes it places.
            let by = relative_offset(&b.style, width, inline.height());
            b.layout.location = taffy::Point {
                x: placed_at.x + b.layout.margin.left + by.x,
                y: placed_at.y + b.layout.margin.top + by.y,
            };
        }
        self.boxes[index].inline = Some(inline);
        lines
    }
}

use crate::fieldset::FieldsetCompute as _;
use crate::table::TableCompute as _;

trait LayoutOps: LayoutDriver + Sized {
    /// Grid `id`'s size measured in `inputs` as if it had no items: its
    /// explicit tracks and its edges.
    fn empty_grid_size(&mut self, id: taffy::NodeId, inputs: LayoutInput) -> taffy::Size<f32> {
        let index = usize::from(id);
        let ordered = self.tree_mut().boxes[index].ordered.replace(Vec::new());
        let measured = compute_grid_layout(
            self,
            id,
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                ..inputs
            },
        );
        self.tree_mut().boxes[index].ordered = ordered;
        measured.size
    }

    /// Lays out the controls in `id`, a video of `size` whatever they are: as
    /// large as its content box (Blink's `LayoutMedia::LayoutChildren`).
    fn lay_out_in_replaced(&mut self, id: taffy::NodeId, size: taffy::Size<f32>) {
        let inputs = LayoutInput {
            known_dimensions: size.map(Some),
            known_dimensions_are_definite: taffy::Size {
                width: true,
                height: true,
            },
            parent_size: taffy::Size::NONE,
            available_space: size.map(AvailableSpace::Definite),
            sizing_mode: SizingMode::InherentSize,
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        compute_block_layout(self, id, inputs, None);
    }

    /// Lays out inline formatting context `index`: a leaf to taffy, whose
    /// measure breaks the lines with [`inline`]. Its content is out of the box
    /// meanwhile, so the box tree can lay its atomic inlines out.
    fn compute_inline(
        &mut self,
        index: usize,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let mut inline = self.tree_mut().boxes[index]
            .inline
            .take()
            .expect("an inline formatting context");
        let style = std::mem::take(&mut self.tree_mut().boxes[index].taffy_style);
        // taffy's leaf gives a measure function the sizes known of the
        // border box (measuring), and the content box's available space:
        // what it measures is the content box.
        let inset = content_box_inset(&style, inputs.parent_size.width, &self.tree().calcs);
        inline.set_height(self.tree().boxes[index].percentage_height);
        let bands = block_ctx
            .as_deref()
            .map_or_else(FloatBands::default, |ctx| float_bands(ctx, inset));
        // Whether its box will be as wide as it is measured here. taffy's
        // leaf measures a box that is given a width in that width, as the
        // room, when it lays it out for real: only a box given none is as
        // wide as its content makes it, as is one whose width is
        // `fit-content` (a button's).
        let fit_content = style.size.width.is_sizing_keyword() && !style.size.width.is_stretch();
        let sized_by_content = inputs.known_dimensions.width.is_none()
            && (inputs.sizing_mode == SizingMode::ContentSize
                || style.size.width.is_auto()
                || fit_content)
            && style.aspect_ratio.is_none();
        let given_width = inputs.known_dimensions.width.is_some();
        let calcs = &self.tree().calcs;
        let resolved = calcs.resolved_for_leaf(&style, inputs.parent_size);
        let leaf_style = resolved.as_deref().unwrap_or(&style);
        let mut output =
            compute_leaf_layout(inputs, leaf_style, calc::none_left, |known, available| {
                let known = content_box_size(known, inset);
                let floats = inline.floats().next().is_some();
                let fit = match (known.width, available.width) {
                    (None, AvailableSpace::Definite(room)) if !given_width => {
                        let (min, max) = inline.content_widths(self);
                        Some(room.min(max).max(min))
                    }
                    (None, AvailableSpace::MaxContent) if floats => {
                        Some(inline.content_widths(self).1)
                    }
                    _ => None,
                };
                if inputs.run_mode == RunMode::ComputeSize
                    && inputs.axis == RequestedAxis::Horizontal
                    && !floats
                {
                    let width = known.width.or(fit).unwrap_or_else(|| {
                        let (min, max) = inline.content_widths(self);
                        match available.width {
                            AvailableSpace::MinContent => min,
                            _ => max,
                        }
                    });
                    return taffy::Size { width, height: 0.0 };
                }
                let own = fit.filter(|_| sized_by_content);
                let width = known.width.or(own).or(match available.width {
                    AvailableSpace::Definite(room) => Some(room.max(0.0)),
                    AvailableSpace::MinContent => Some(inline.content_widths(self).0),
                    AvailableSpace::MaxContent => None,
                });
                let mut size = match (block_ctx, width) {
                    (Some(ctx), Some(_)) if floats => {
                        let mut children = InlineChildren::new(self, ctx, inset);
                        inline.break_lines(width, &bands, &mut children)
                    }
                    (None, Some(width)) if floats => {
                        let mut root = BlockFormattingContext::new();
                        let mut ctx = root.root_block_context();
                        ctx.set_width(width + inset.left + inset.right);
                        let mut children = InlineChildren::new(self, &mut ctx, inset);
                        let mut size = inline.break_lines(Some(width), &bands, &mut children);
                        size.height = size.height.max(inline.floats_bottom());
                        size
                    }
                    _ => inline.break_lines(width, &bands, self),
                };
                size.width = known.width.or(fit).unwrap_or(size.width);
                taffy::Size {
                    width: size.width,
                    height: known.height.unwrap_or(size.height),
                }
            });
        if inputs.run_mode == RunMode::PerformLayout {
            output.baselines.first = inline
                .first_baseline()
                .filter(|_| {
                    !applied_containment(&self.tree().boxes[index].style)
                        .contains(computed_style::Contain::LAYOUT)
                })
                .map(|baseline| inset.top + baseline);
            let border = style
                .border
                .resolve_or_zero(inputs.parent_size.width, |_, _| 0.0);
            output.oof_positioning_area = Some(OofPositioningArea {
                size: taffy::Size {
                    width: (output.size.width - border.left - border.right).max(0.0),
                    height: (output.size.height - border.top - border.bottom).max(0.0),
                },
                offset: taffy::Point {
                    x: border.left,
                    y: border.top,
                },
            });
        }
        self.tree_mut().boxes[index].taffy_style = style;
        if inputs.run_mode == RunMode::PerformLayout {
            inline.keep_laid_out();
            self.tree_mut()
                .place_floats(index, &inline, physical_size(output.size), inset);
            output.oof_candidates = self.tree().passed_up(index, &inline, &output, inset);
        }
        self.tree_mut().boxes[index].inline = Some(inline);
        output
    }

    /// Lays box `id` out, from taffy's cache when nothing around it moved
    /// (and, for a block in a block formatting context, with `block_ctx`
    /// carrying its floats).
    fn compute_box(
        &mut self,
        id: taffy::NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return compute_hidden_layout(self, id);
        }
        let index = usize::from(id);
        let mut block_ctx = block_ctx;
        // If this box is an eligible size container with deferred style work
        // (`restyle_pending`) and this layout pass will need its children,
        // clear any stale taffy cache entry so `lay_out_box` invokes the
        // container callback. Compile-time eliminated on zero-container passes.
        if Self::HAS_CONTAINER_CALLBACK
            && let Some(node) = self.tree().boxes[index].node
            && self.needs_container_layout(node)
        {
            let contain = applied_containment(&self.tree().boxes[index].style);
            let needs_children = inputs.run_mode == RunMode::PerformLayout
                || (!contain.contains(computed_style::Contain::SIZE)
                    && inputs.axis != RequestedAxis::Horizontal);
            if needs_children {
                self.tree_mut().boxes[index].clear_cache();
            }
        }
        let floats = block_ctx.as_ref().is_some_and(|ctx| {
            self.tree().boxes[index].places_floats || ctx.has_active_floats(0.0)
        });
        let output = if floats {
            let update = &mut self.tree_mut().last_layout;
            update.laid_out_beside_floats = update.laid_out_beside_floats.wrapping_add(1);
            self.lay_out_box(id, inputs, block_ctx.as_deref_mut())
        } else {
            compute_cached_layout(self, id, inputs, |tree, id, inputs| {
                tree.lay_out_box(id, inputs, block_ctx.as_deref_mut())
            })
        };
        let places_floats = block_ctx
            .is_some_and(|ctx| ctx.floated_content_height_contribution() > f32::NEG_INFINITY);
        // Only measured since, it still has the layout that placed them.
        if places_floats || inputs.run_mode == RunMode::PerformLayout {
            self.tree_mut().boxes[index].places_floats = places_floats;
        }
        output
    }

    /// Resolves an eligible size query container's content-box `(inline_size,
    /// block_size)` prior to laying out its children, matching CSS Conditional
    /// 5 §3.1 (content box excluding border, padding, and scrollbars).
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards pre-computed lay_out_box containment inputs without redundant lookups"
    )]
    fn resolve_container_content_size(
        &mut self,
        id: taffy::NodeId,
        inputs: &LayoutInput,
        contain: computed_style::Contain,
        ciw: Option<f32>,
        cih: Option<f32>,
        has_aspect_ratio: bool,
        grid: bool,
    ) -> (f32, Option<f32>) {
        let index = usize::from(id);
        let parent_w = inputs.parent_size.width;
        let parent_h = inputs.parent_size.height;
        let (
            size_w,
            min_w,
            max_w,
            size_h,
            min_h,
            max_h,
            box_sizing,
            inset,
            sb_x,
            sb_y,
            ratio,
            ar_content,
        ) = {
            let b = &self.tree().boxes[index];
            let ts = &b.taffy_style;
            let sw = ts.scrollbar_width;
            let sb_x = if ts.overflow.y == taffy::Overflow::Scroll {
                sw
            } else {
                0.0
            };
            let sb_y = if ts.overflow.x == taffy::Overflow::Scroll {
                sw
            } else {
                0.0
            };
            (
                ts.size.width,
                ts.min_size.width,
                ts.max_size.width,
                ts.size.height,
                ts.min_size.height,
                ts.max_size.height,
                ts.box_sizing,
                content_box_inset(ts, parent_w, &self.tree().calcs),
                sb_x,
                sb_y,
                b.style.rare.aspect_ratio.layout_ratio(),
                b.style.rare.aspect_ratio.uses_content_box()
                    || ts.box_sizing == taffy::BoxSizing::ContentBox,
            )
        };
        let inset_x = inset.left + inset.right + sb_x;
        let inset_y = inset.top + inset.bottom + sb_y;
        let calc = |handle, basis| self.tree().calcs.resolve(handle, basis);
        let extra_x = if box_sizing == taffy::BoxSizing::ContentBox {
            inset_x
        } else {
            0.0
        };
        let bb_width = if let Some(w) = inputs.known_dimensions.width {
            w.max(inset_x)
        } else {
            let (min_w, max_w) = if inputs.sizing_mode == SizingMode::InherentSize {
                (
                    min_w.maybe_resolve(parent_w, calc),
                    max_w.maybe_resolve(parent_w, calc),
                )
            } else {
                (None, None)
            };
            match size_w.maybe_resolve(parent_w, calc) {
                Some(raw) => (raw + extra_x)
                    .maybe_clamp(min_w.map(|v| v + extra_x), max_w.map(|v| v + extra_x))
                    .max(inset_x),
                None => contained_size(inset_x, ciw.unwrap_or(0.0), box_sizing, min_w, max_w),
            }
        };
        let content_inline = (bb_width - inset_x).max(0.0);
        if !contain.contains(computed_style::Contain::SIZE) {
            return (content_inline, None);
        }
        let extra_y = if box_sizing == taffy::BoxSizing::ContentBox {
            inset_y
        } else {
            0.0
        };
        let bb_height = if let Some(h) = inputs.known_dimensions.height {
            h.max(inset_y)
        } else {
            let (min_h, max_h) = if inputs.sizing_mode == SizingMode::InherentSize {
                (
                    min_h.maybe_resolve(parent_h, calc),
                    max_h.maybe_resolve(parent_h, calc),
                )
            } else {
                (None, None)
            };
            if let Some(raw) = size_h.maybe_resolve(parent_h, calc) {
                (raw + extra_y)
                    .maybe_clamp(min_h.map(|v| v + extra_y), max_h.map(|v| v + extra_y))
                    .max(inset_y)
            } else if has_aspect_ratio
                && let Some(r) = ratio
                && r > 0.0
            {
                let raw_bb = if ar_content {
                    (content_inline / r) + inset_y
                } else {
                    bb_width / r
                };
                raw_bb
                    .maybe_clamp(min_h.map(|v| v + extra_y), max_h.map(|v| v + extra_y))
                    .max(inset_y)
            } else {
                match cih {
                    Some(intrinsic) => contained_size(inset_y, intrinsic, box_sizing, min_h, max_h),
                    None if grid => {
                        let known = taffy::Size {
                            width: Some(bb_width),
                            height: None,
                        };
                        let grid_inputs = LayoutInput {
                            known_dimensions: known,
                            ..*inputs
                        };
                        self.empty_grid_size(id, grid_inputs).height
                    }
                    None => contained_size(inset_y, 0.0, box_sizing, min_h, max_h),
                }
            }
        };
        let content_block = (bb_height - inset_y).max(0.0);
        (content_inline, Some(content_block))
    }

    /// Runs box `index`'s child layout (marker, table/inline/block/flex/grid,
    /// control centering, line clamp, and `contain: size` height override).
    #[expect(
        clippy::too_many_arguments,
        reason = "splits inner layout pass cleanly for rare container-size retry without extra structs"
    )]
    #[inline]
    fn lay_out_box_inner(
        &mut self,
        id: taffy::NodeId,
        index: usize,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
        contain: computed_style::Contain,
        cih: Option<f32>,
        has_aspect_ratio: bool,
        grid: bool,
    ) -> LayoutOutput {
        if self.tree().boxes[index].is_flex_or_grid() {
            self.tree_mut().order_children(index);
        }
        let mut marker_height = 0.0;
        if let Some(marker) = self.tree().boxes[index].marker {
            let laid_out = self.lay_out(marker, AvailableSpace::MaxContent, None);
            marker_height = laid_out.margin_box.height;
            // One taller than the first line pushes it down (Blink's
            // `UnpositionedListMarker::AddToBox`).
            let ascent = self.tree().first_line(marker.into()).map(|line| line.y);
            if let Some(inline) = &mut self.tree_mut().boxes[index].inline {
                inline.set_marker_ascent(ascent);
            }
        } else if let Some(inline) = &mut self.tree_mut().boxes[index].inline {
            inline.set_marker_ascent(None);
        }
        self.keep_percentage_height(index, &inputs);
        let mut output = if table::TablePart::of(self.tree().boxes[index].style.display)
            == Some(table::TablePart::Table)
        {
            self.compute_table(index, inputs)
        } else if self.tree().boxes[index].inline.is_some() {
            self.compute_inline(index, inputs, block_ctx)
        } else if let Some(parts) = self.tree().fieldset_parts(index) {
            self.compute_fieldset(index, parts, inputs)
        } else {
            self.compute_content(id, inputs, block_ctx, marker_height)
        };
        if inputs.run_mode == RunMode::PerformLayout {
            let b = &self.tree().boxes[index];
            let centered = if b.button && !b.style.display.is_flexible_or_grid() {
                Some(true)
            } else {
                b.control
                    .as_ref()
                    .and_then(control::Control::centers_content)
            };
            if let Some(safe) = centered {
                let inset = content_box_inset(
                    &self.tree().boxes[index].taffy_style,
                    inputs.parent_size.width,
                    &self.tree().calcs,
                );
                self.tree_mut().center_content(index, inset, &output, safe);
            }
            self.tree_mut()
                .place_slider_thumbs(index, inputs.parent_size.width, &output);
            if let Some(lines) = self.tree().boxes[index].style.line_clamp() {
                self.tree_mut()
                    .clamp_lines(index, lines as usize, &inputs, &mut output);
            }
        }
        if contain.contains(computed_style::Contain::SIZE)
            && inputs.known_dimensions.height.is_none()
            && !has_aspect_ratio
        {
            let parent = inputs.parent_size.height;
            let parent_w = inputs.parent_size.width;
            let (size_h, min_h, max_h, box_sizing, inset) = {
                let style = &self.tree().boxes[index].taffy_style;
                (
                    style.size.height,
                    style.min_size.height,
                    style.max_size.height,
                    style.box_sizing,
                    content_box_inset(style, parent_w, &self.tree().calcs),
                )
            };
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            if inputs.sizing_mode == SizingMode::ContentSize
                || size_h.maybe_resolve(parent, calc).is_none()
            {
                let (min_h, max_h) = if inputs.sizing_mode == SizingMode::InherentSize {
                    (
                        min_h.maybe_resolve(parent, calc),
                        max_h.maybe_resolve(parent, calc),
                    )
                } else {
                    (None, None)
                };
                output.size.height = match cih {
                    Some(intrinsic) => contained_size(
                        inset.top + inset.bottom,
                        intrinsic,
                        box_sizing,
                        min_h,
                        max_h,
                    ),
                    None if grid => {
                        let known = taffy::Size {
                            width: Some(output.size.width),
                            height: None,
                        };
                        let inputs = LayoutInput {
                            known_dimensions: known,
                            ..inputs
                        };
                        self.empty_grid_size(id, inputs).height
                    }
                    None => contained_size(inset.top + inset.bottom, 0.0, box_sizing, min_h, max_h),
                };
                if output.size.height > 0.0 {
                    output.margins_can_collapse_through = false;
                }
            }
        }
        output
    }

    /// Lays box `id` out, not from taffy's cache: its content, then, laid
    /// out for real, the out-of-flow boxes passed up to it that it is the
    /// containing block of.
    fn lay_out_box(
        &mut self,
        id: taffy::NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let index = usize::from(id);
        let contain = applied_containment(&self.tree().boxes[index].style);
        let (ciw, cih, has_aspect_ratio) = if contain.contains(computed_style::Contain::INLINE_SIZE)
            || contain.contains(computed_style::Contain::SIZE)
        {
            let rare = &self.tree().boxes[index].style.rare;
            (
                rare.contain_intrinsic_width.length(),
                rare.contain_intrinsic_height.length(),
                rare.aspect_ratio.layout_ratio().is_some(),
            )
        } else {
            (None, None, false)
        };
        let grid = self.tree().boxes[index].taffy_style.display == taffy::Display::Grid;
        let mut inputs = inputs;
        if contain.contains(computed_style::Contain::INLINE_SIZE)
            && inputs.known_dimensions.width.is_none()
        {
            let parent = inputs.parent_size.width;
            let (size_w, min_w, max_w, box_sizing, inset) = {
                let style = &self.tree().boxes[index].taffy_style;
                (
                    style.size.width,
                    style.min_size.width,
                    style.max_size.width,
                    style.box_sizing,
                    content_box_inset(style, parent, &self.tree().calcs),
                )
            };
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            // Measured for its content's sake (`min-width: min-content`, a flex
            // item's least width), its own sizes don't count.
            if inputs.sizing_mode == SizingMode::ContentSize
                || size_w.maybe_resolve(parent, calc).is_none()
            {
                let (min_w, max_w) = if inputs.sizing_mode == SizingMode::InherentSize {
                    (
                        min_w.maybe_resolve(parent, calc),
                        max_w.maybe_resolve(parent, calc),
                    )
                } else {
                    (None, None)
                };
                inputs.known_dimensions.width = Some(match ciw {
                    Some(intrinsic) => contained_size(
                        inset.left + inset.right,
                        intrinsic,
                        box_sizing,
                        min_w,
                        max_w,
                    ),
                    None if grid => self.empty_grid_size(id, inputs).width,
                    None => contained_size(inset.left + inset.right, 0.0, box_sizing, min_w, max_w),
                });
            }
        }
        if grid
            && contain.contains(computed_style::Contain::SIZE)
            && inputs.known_dimensions.height.is_none()
            && !has_aspect_ratio
            && let Some(intrinsic) = cih
        {
            let parent = inputs.parent_size.height;
            let parent_w = inputs.parent_size.width;
            let (size_h, min_h, max_h, box_sizing, inset) = {
                let style = &self.tree().boxes[index].taffy_style;
                (
                    style.size.height,
                    style.min_size.height,
                    style.max_size.height,
                    style.box_sizing,
                    content_box_inset(style, parent_w, &self.tree().calcs),
                )
            };
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            if size_h.maybe_resolve(parent, calc).is_none() {
                let (min_h, max_h) = if inputs.sizing_mode == SizingMode::InherentSize {
                    (
                        min_h.maybe_resolve(parent, calc),
                        max_h.maybe_resolve(parent, calc),
                    )
                } else {
                    (None, None)
                };
                inputs.known_dimensions.height = Some(contained_size(
                    inset.top + inset.bottom,
                    intrinsic,
                    box_sizing,
                    min_h,
                    max_h,
                ));
            }
        }
        if inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != RequestedAxis::Horizontal
            && self.tree().boxes[index].style.line_clamp().is_some()
        {
            let inputs = LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            };
            return self.lay_out_box(id, inputs, block_ctx);
        }
        if inputs.run_mode == RunMode::PerformLayout {
            let tree = self.tree_mut();
            tree.boxes[index].absolute.clear();
            tree.boxes[index].needs_fragment = true;
            tree.boxes[index].content_shift = 0.0;
            tree.last_layout.laid_out = tree.last_layout.laid_out.wrapping_add(1);
        }
        let mut block_ctx = block_ctx;
        let pre_container_size = if Self::HAS_CONTAINER_CALLBACK {
            let container_target = {
                let b = &self.tree().boxes[index];
                b.node.and_then(|element| {
                    if !b.style.rare.container_type.is_size_container()
                        || !contain.contains(computed_style::Contain::INLINE_SIZE)
                        || b.replaced.as_ref().is_some_and(|r| r.svg.is_none())
                        || b.control
                            .as_ref()
                            .is_some_and(control::Control::ignores_children)
                    {
                        return None;
                    }
                    let is_size = contain.contains(computed_style::Contain::SIZE);
                    let run_cb = match inputs.run_mode {
                        RunMode::PerformLayout => true,
                        RunMode::ComputeSize => {
                            !is_size && inputs.axis != RequestedAxis::Horizontal
                        }
                        RunMode::PerformHiddenLayout => false,
                    };
                    run_cb.then_some((element, is_size))
                })
            };
            if let Some((element, is_size)) = container_target {
                let (pre_inline, pre_block) = self.resolve_container_content_size(
                    id,
                    &inputs,
                    contain,
                    ciw,
                    cih,
                    has_aspect_ratio,
                    grid,
                );
                self.invoke_container_callback(element, index, pre_inline, pre_block);
                Some((element, is_size, pre_inline, pre_block))
            } else {
                None
            }
        } else {
            None
        };
        let mut output = self.lay_out_box_inner(
            id,
            index,
            inputs,
            block_ctx.as_deref_mut(),
            contain,
            cih,
            has_aspect_ratio,
            grid,
        );
        if Self::HAS_CONTAINER_CALLBACK
            && let Some((element, is_size, pre_inline, pre_block)) = pre_container_size
        {
            let ts = &self.tree().boxes[index].taffy_style;
            let inset = content_box_inset(ts, inputs.parent_size.width, &self.tree().calcs);
            let sw = ts.scrollbar_width;
            let sb_x = if ts.overflow.y == taffy::Overflow::Scroll {
                sw
            } else {
                0.0
            };
            let sb_y = if ts.overflow.x == taffy::Overflow::Scroll {
                sw
            } else {
                0.0
            };
            let actual_inline = (output.size.width - (inset.left + inset.right + sb_x)).max(0.0);
            let actual_block =
                is_size.then(|| (output.size.height - (inset.top + inset.bottom + sb_y)).max(0.0));
            let differs = (actual_inline - pre_inline).abs() > 1e-3
                || match (actual_block, pre_block) {
                    (Some(a), Some(b)) => (a - b).abs() > 1e-3,
                    (a, b) => a != b,
                };
            if differs
                && self.invoke_container_callback(element, index, actual_inline, actual_block)
            {
                self.tree_mut().container_layout_retries =
                    self.tree().container_layout_retries.saturating_add(1);
                let retry_inputs = LayoutInput {
                    known_dimensions: taffy::Size {
                        width: Some(output.size.width),
                        height: if is_size {
                            Some(output.size.height)
                        } else {
                            inputs.known_dimensions.height
                        },
                    },
                    ..inputs
                };
                output = self.lay_out_box_inner(
                    id,
                    index,
                    retry_inputs,
                    block_ctx,
                    contain,
                    cih,
                    has_aspect_ratio,
                    grid,
                );
            }
        }
        if inputs.run_mode == RunMode::PerformLayout {
            if Self::HAS_CONTAINER_CALLBACK && index == LAYOUT_VIEW && self.tree().top_layer_dirty {
                self.tree().refresh_top_layer_candidates(&mut output);
                self.tree_mut().top_layer_dirty = false;
            }
            compute_oof_layout(self, id, &mut output);
            let b = &mut self.tree_mut().boxes[index];
            if b.is_flex_or_grid() {
                b.own_baseline = output.baselines.first;
            }
        }
        output
    }

    /// Box `id`'s own content: block, flex or grid, as its `display` says
    /// (what taffy's algorithms do with its children).
    fn compute_content(
        &mut self,
        id: taffy::NodeId,
        inputs: LayoutInput,
        mut block_ctx: Option<&mut BlockContext<'_>>,
        marker_height: f32,
    ) -> LayoutOutput {
        let index = usize::from(id);
        if let Some((rows, empty_row)) = self.tree().boxes[index]
            .control
            .as_ref()
            .and_then(control::Control::list_box)
            && inputs.known_dimensions.height.is_none()
            && self.tree().boxes[index]
                .taffy_style
                .size
                .height
                .maybe_resolve(inputs.parent_size.height, |handle, basis| {
                    self.resolve_calc_value(handle, basis)
                })
                .is_none()
        {
            let style = &self.tree().boxes[index].taffy_style;
            let inset = content_box_inset(style, inputs.parent_size.width, &self.tree().calcs);
            let extra = if style.box_sizing == taffy::BoxSizing::ContentBox {
                inset.top + inset.bottom
            } else {
                0.0
            };
            let parent = inputs.parent_size.height;
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            let min = style
                .min_size
                .height
                .maybe_resolve(parent, calc)
                .map(|h| h + extra);
            let max = style
                .max_size
                .height
                .maybe_resolve(parent, calc)
                .map(|h| h + extra);
            let measured = compute_block_layout(
                self,
                id,
                LayoutInput {
                    run_mode: RunMode::PerformLayout,
                    ..inputs
                },
                None,
            );
            let row = self.tree().tallest_list_box_row(index).unwrap_or(empty_row);
            let sized = LayoutInput {
                known_dimensions: taffy::Size {
                    width: inputs.known_dimensions.width.or(Some(measured.size.width)),
                    height: Some(
                        (rows as f32 * row + inset.top + inset.bottom).maybe_clamp(min, max),
                    ),
                },
                ..inputs
            };
            return compute_block_layout(self, id, sized, block_ctx);
        }
        // A text control's inner editor or block-container editing host: a
        // line high where nothing else sizes it, even with no text (Blink's
        // `HasLineIfEmpty`), except where a text control's placeholder is
        // shown in that line's place.
        if let Some(line) = self.tree().boxes[index].empty_line
            && !self.tree().boxes[index].parent.is_some_and(|parent| {
                self.tree().boxes[parent]
                    .children
                    .iter()
                    .any(|&child| self.tree().boxes[usize::from(child)].placeholder)
            })
            && inputs.known_dimensions.height.is_none()
            && self.tree().boxes[index]
                .taffy_style
                .size
                .height
                .maybe_resolve(inputs.parent_size.height, |handle, basis| {
                    self.resolve_calc_value(handle, basis)
                })
                .is_none()
        {
            // Lay out once with the caller's actual `inputs` and `block_ctx`.
            // Non-empty editing hosts (e.g. rich-text editors with hundreds of
            // lines) return immediately without a second pass or upgrading
            // `ComputeSize` to `PerformLayout`.
            let floats_before = block_ctx
                .as_ref()
                .map(|ctx| ctx.floated_content_height_contribution());
            let measured = compute_block_layout(self, id, inputs, block_ctx.as_deref_mut());
            let style = &self.tree().boxes[index].taffy_style;
            let inset = content_box_inset(style, inputs.parent_size.width, &self.tree().calcs);
            let content_height = measured.size.height - inset.top - inset.bottom;
            let needs_empty_line = if self.tree().boxes[index].is_inner_editor {
                content_height < line
            } else {
                content_height <= 0.0
            };
            if !needs_empty_line {
                return measured;
            }
            let extra = if style.box_sizing == taffy::BoxSizing::ContentBox {
                inset.top + inset.bottom
            } else {
                0.0
            };
            let parent = inputs.parent_size.height;
            let calc = |handle, basis| self.resolve_calc_value(handle, basis);
            let min = style
                .min_size
                .height
                .maybe_resolve(parent, calc)
                .map(|h| h + extra);
            let max = style
                .max_size
                .height
                .maybe_resolve(parent, calc)
                .map(|h| h + extra);
            let clamped = (line + inset.top + inset.bottom).maybe_clamp(min, max);
            if inputs.run_mode == RunMode::ComputeSize {
                return LayoutOutput {
                    size: taffy::Size {
                        height: clamped,
                        ..measured.size
                    },
                    ..measured
                };
            }
            let sized = LayoutInput {
                known_dimensions: taffy::Size {
                    width: inputs.known_dimensions.width.or(Some(measured.size.width)),
                    height: Some(clamped),
                },
                ..inputs
            };
            let floats_after = block_ctx
                .as_ref()
                .map(|ctx| ctx.floated_content_height_contribution());
            let rerun_ctx = if floats_after == floats_before {
                block_ctx
            } else {
                None
            };
            return compute_block_layout(self, id, sized, rerun_ctx);
        }
        let mut inputs = inputs;
        if self.tree().boxes[index].sizes_itself {
            inputs.known_dimensions = self.tree().own_size(index, &inputs).map(Some);
        }
        let BoxTree { boxes, calcs, .. } = self.tree_mut();
        let LayoutBox {
            taffy_style,
            children,
            replaced,
            control,
            style,
            ..
        } = &mut boxes[index];
        let calc = |handle, basis| calcs.resolve(handle, basis);
        let inset = content_box_inset(taffy_style, inputs.parent_size.width, calcs);
        if let Some(control) = control.as_ref()
            && let Some(sizing) = &control.sizing
        {
            let known = inputs.known_dimensions;
            let mut output = compute_leaf_layout(inputs, &*taffy_style, calc, |_, _| {
                let known = content_box_size(known, inset);
                let size = sizing.measure(
                    style,
                    known.width,
                    known.height,
                    inset.left + inset.right,
                    inset.top + inset.bottom,
                );
                taffy::Size {
                    width: size.width,
                    height: size.height,
                }
            });
            let edge = Edge::of(style, inputs.parent_size.width.unwrap_or(0.0));
            output.baselines.first =
                control.baseline(SizeF::new(output.size.width, output.size.height), &edge);
            if !children.is_empty() && inputs.run_mode == RunMode::PerformLayout {
                let size = output.size;
                let sized = LayoutInput {
                    known_dimensions: taffy::Size {
                        width: Some(size.width),
                        height: Some(size.height),
                    },
                    ..inputs
                };
                let laid_out = compute_block_layout(self, id, sized, block_ctx);
                output.scrollable_overflow_rect = laid_out.scrollable_overflow_rect;
            }
            output
        } else if let Some(replaced) = replaced {
            let compressible = inputs.available_space.width == AvailableSpace::MinContent
                && inputs.known_dimensions.width.is_none()
                && (style.box_data.width.has_percent() || style.box_data.max_width.has_percent());
            let mut inputs = inputs;
            if compressible {
                inputs.known_dimensions.width = Some(inset.left + inset.right);
            }
            let known = inputs.known_dimensions;
            let has_controls = !children.is_empty();
            let output = compute_leaf_layout(inputs, &*taffy_style, calc, |_, _| {
                let known = content_box_size(known, inset);
                let size = replaced.measure(
                    style,
                    known.width,
                    known.height,
                    inset.left + inset.right,
                    inset.top + inset.bottom,
                );
                taffy::Size {
                    width: size.width,
                    height: size.height,
                }
            });
            if has_controls && inputs.run_mode == RunMode::PerformLayout {
                self.lay_out_in_replaced(id, output.size);
            }
            output
        } else if children.is_empty() && taffy_style.display != taffy::Display::Grid {
            // An empty grid container still is as large as its tracks.
            compute_leaf_layout(inputs, &*taffy_style, calc, |_, _| taffy::Size {
                width: 0.0,
                height: marker_height,
            })
        } else if taffy_style.display == taffy::Display::Flex {
            match self.fit_content_width(id, inputs) {
                Some(output) => output,
                None => compute_flexbox_layout(self, id, inputs),
            }
        } else if taffy_style.display == taffy::Display::Grid {
            match self.fit_content_width(id, inputs) {
                Some(output) => output,
                None => compute_grid_layout(self, id, inputs),
            }
        } else {
            let measuring =
                inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal;
            let outer = std::mem::replace(&mut self.tree_mut().measuring_width, measuring);
            let output = compute_block_layout(self, id, inputs, block_ctx);
            self.tree_mut().measuring_width = outer;
            output
        }
    }

    /// Keeps box `index`'s [`LayoutBox::percentage_height`], laid out with
    /// `inputs`: none but a block container's that holds something.
    fn keep_percentage_height(&mut self, index: usize, inputs: &LayoutInput) {
        let b = &self.tree().boxes[index];
        let height = if b.taffy_style.display != taffy::Display::Block
            || b.children.is_empty() && b.inline.is_none()
        {
            None
        } else if b.role == BoxRole::AnonymousBlock {
            // Its height is nothing's containing block's: the percentages
            // in it are of its parent's (CSS 2 § 9.2.1.1).
            self.tree().containing_height(index, inputs)
        } else {
            let inset =
                content_box_inset(&b.taffy_style, inputs.parent_size.width, &self.tree().calcs);
            definite_height(&b.taffy_style, inputs, inset, |handle, basis| {
                self.resolve_calc_value(handle, basis)
            })
        };
        self.tree_mut().boxes[index].percentage_height = height;
    }

    /// A flex or grid container's width, when it isn't known, in a
    /// definite room: shrink-to-fit.
    fn fit_content_width(
        &mut self,
        id: taffy::NodeId,
        inputs: LayoutInput,
    ) -> Option<LayoutOutput> {
        let index = usize::from(id);
        let style = &self.tree().boxes[index].taffy_style;
        let AvailableSpace::Definite(room) = inputs.available_space.width else {
            return None;
        };
        if inputs.known_dimensions.width.is_some() {
            return None;
        }
        let parent = inputs.parent_size.width;
        let calc = |handle, basis| self.resolve_calc_value(handle, basis);
        if inputs.sizing_mode == SizingMode::InherentSize
            && (style.size.width.maybe_resolve(parent, calc).is_some()
                || (style.aspect_ratio.is_some()
                    && style
                        .size
                        .height
                        .maybe_resolve(inputs.parent_size.height, calc)
                        .is_some()))
        {
            return None;
        }
        let grid = style.display == taffy::Display::Grid;
        let width = |tree: &mut Self, width| {
            let inputs = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                available_space: taffy::Size {
                    width,
                    ..inputs.available_space
                },
                ..inputs
            };
            tree.compute_child_layout(id, inputs).size.width
        };
        let min = width(self, AvailableSpace::MinContent);
        let max = width(self, AvailableSpace::MaxContent);
        let width = room.min(max).max(min);
        if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
            return Some(LayoutOutput::from_outer_size(taffy::Size {
                width,
                height: 0.0,
            }));
        }
        let inputs = LayoutInput {
            known_dimensions: taffy::Size {
                width: Some(width),
                ..inputs.known_dimensions
            },
            ..inputs
        };
        Some(if grid {
            compute_grid_layout(self, id, inputs)
        } else {
            compute_flexbox_layout(self, id, inputs)
        })
    }
}

impl<D: LayoutDriver> LayoutOps for D {}

impl BoxTree {
    /// The content height of box `index`'s containing block, if definite,
    /// or of the area an out-of-flow box is laid out in (which `inputs`
    /// always has).
    fn containing_height(&self, index: usize, inputs: &LayoutInput) -> Option<f32> {
        inputs
            .parent_size
            .height
            .or_else(|| self.boxes[self.boxes[index].parent?].percentage_height)
    }

    /// The containing block's height, if definite, where box `index`'s size
    /// may be of it: a percentage of it may be its own height, which its
    /// width follows (its own ratio's, or that of what is in it), or, for an
    /// anonymous block, the height of an atomic inline or a float in it.
    fn height_it_takes(&self, index: usize, inputs: &LayoutInput) -> Option<f32> {
        let b = &self.boxes[index];
        let holds_boxes = || b.inline.as_ref().is_some_and(InlineContent::holds_boxes);
        if b.sizes_itself || b.role == BoxRole::AnonymousBlock && holds_boxes() {
            self.containing_height(index, inputs)
        } else if Replaced::needs_containing_height(&b.style) {
            inputs.parent_size.height
        } else {
            None
        }
    }

    /// The size or layout of box `index` for `inputs`, if it has one
    /// already.
    fn cached(&self, index: usize, inputs: &LayoutInput) -> Option<LayoutOutput> {
        let b = &self.boxes[index];
        let height = self.height_it_takes(index, inputs);
        let cache = match (inputs.run_mode, height) {
            (RunMode::ComputeSize, Some(height)) => {
                &b.measured.as_deref().filter(|(at, _)| *at == height)?.1
            }
            _ => {
                // Laid out for real, `inputs` has the height, which taffy's
                // cache tells layouts apart by.
                debug_assert!(
                    inputs.run_mode != RunMode::PerformLayout
                        || height.is_none()
                        || height == inputs.parent_size.height,
                    "laid out in a height its parent doesn't say"
                );
                &b.cache
            }
        };
        cache.get(inputs)
    }

    /// Keeps `output` as what [`Self::cached`] gives box `index` for
    /// `inputs`.
    fn cache(&mut self, index: usize, inputs: &LayoutInput, output: LayoutOutput) {
        let height = self.height_it_takes(index, inputs);
        let b = &mut self.boxes[index];
        let cache = match (inputs.run_mode, height) {
            (RunMode::ComputeSize, Some(height)) => {
                let measured = b
                    .measured
                    .get_or_insert_with(|| Box::new((height, Cache::new())));
                if measured.0 != height {
                    measured.0 = height;
                    measured.1.clear();
                }
                &mut measured.1
            }
            _ => &mut b.cache,
        };
        cache.store(inputs, output);
    }

    /// The border box of box `index`, which [`LayoutBox::sizes_itself`],
    /// but for what `inputs` gives of it.
    fn own_size(&self, index: usize, inputs: &LayoutInput) -> taffy::Size<f32> {
        let b = &self.boxes[index];
        let sizing = b
            .replaced
            .as_ref()
            .or(b.control.as_ref().and_then(|c| c.sizing.as_ref()))
            .expect("a replaced element or a control with a size");
        let base = b.percent_base(inputs.available_space.width, inputs.parent_size.width);
        let content = sizing.content_size(&b.style, base, self.containing_height(index, inputs));
        let size = Edge::of(&b.style, base.unwrap_or(0.0)).outset(content, false);
        let known = inputs.known_dimensions;
        taffy::Size {
            width: known.width.unwrap_or(size.width),
            height: known.height.unwrap_or(size.height),
        }
    }

    /// Puts the floats of box `index`'s `inline`, laid out for real, where
    /// its lines placed them: from its border box, `size` big, its content
    /// box `inset` into it (the lines place them from the content box's top
    /// left, as inline layout lays out horizontal lines only).
    fn place_floats(
        &mut self,
        index: usize,
        inline: &InlineContent,
        size: SizeF,
        inset: taffy::Rect<f32>,
    ) {
        let content_width = (size.width - inset.left - inset.right).max(0.0);
        let origin = logical::content_box_origin(
            self.boxes[index].style.writing_direction(),
            size,
            physical_sides(inset),
            0.0,
        );
        for (float, at) in inline.floats() {
            let b = &mut self.boxes[usize::from(float)];
            // Its own `position: relative` too, as for an atomic inline.
            let by = relative_offset(&b.style, content_width, inline.height());
            b.layout.location = taffy::Point {
                x: origin.x + at.x + b.layout.margin.left + by.x,
                y: origin.y + at.y + b.layout.margin.top + by.y,
            };
        }
    }

    /// What inline formatting context `index`, laid out for real into
    /// `output`, passes up to the containing blocks of out-of-flow boxes, in
    /// tree order (Blink's `InlineLayoutAlgorithm::PlaceOutOfFlowObjects`):
    /// each of its own at its static position, and those its atomic
    /// inlines passed up, from where its lines put them. All from its
    /// border box; `inset` is its content box's.
    fn passed_up(
        &self,
        index: usize,
        inline: &InlineContent,
        output: &LayoutOutput,
        inset: taffy::Rect<f32>,
    ) -> OofCandidates {
        let mut candidates = OofCandidates::new();
        let from_atomics = inline
            .atomics()
            .iter()
            .copied()
            .chain(inline.floats().map(|(float, _)| float))
            .any(|atomic| !self.boxes[usize::from(atomic)].oof_candidates.is_empty());
        if inline.out_of_flow().next().is_none() && !from_atomics {
            return candidates;
        }
        let origin = logical::content_box_origin(
            self.boxes[index].style.writing_direction(),
            SizeF::new(output.size.width, output.size.height),
            physical_sides(inset),
            0.0,
        );
        let width = (output.size.width - inset.left - inset.right).max(0.0);
        let statics = inline.static_positions(origin, width);
        let placed = if from_atomics {
            inline.atomics_placed(origin)
        } else {
            Vec::new()
        };
        let own: Vec<taffy::NodeId> = inline.out_of_flow().collect();
        let justify_items = self.boxes[index].taffy_style.justify_items;
        for item in inline.passed_up() {
            match item {
                PassedUp::OutOfFlow(i) => {
                    let id = own[i];
                    // Aligned in the rectangle by its own `justify-self`
                    // (the container's `justify-items` for `auto`) and
                    // `align-self` (`normal` for `auto`), as taffy's block
                    // layout aligns a block's out-of-flow children.
                    let style = &self.boxes[usize::from(id)].taffy_style;
                    // Its own direction and its container's: `self-start`
                    // is its own start.
                    let (own, container) = (
                        taffy_direction(&self.boxes[usize::from(id)].style),
                        taffy_direction(&self.boxes[index].style),
                    );
                    let justify = style
                        .justify_self
                        .unwrap_or(justify_items)
                        .resolve_self_relative(own, container, true);
                    let align = style
                        .align_self
                        .unwrap_or(taffy::AlignItems::NORMAL)
                        .resolve_self_relative(own, container, false);
                    let rect = statics[i];
                    candidates.push(OofCandidate {
                        node: id,
                        order: self.boxes[index]
                            .children
                            .iter()
                            .position(|&child| child == id)
                            .map_or(0, base::numerics::saturated_cast),
                        position: self.boxes[usize::from(id)].taffy_style.position,
                        static_position: taffy::Point {
                            x: AxisStaticPosition::from_alignment(
                                justify,
                                taffy::Line {
                                    start: rect.x,
                                    end: rect.x + rect.width,
                                },
                                container == taffy::Direction::Rtl,
                            ),
                            y: AxisStaticPosition::from_alignment(
                                align,
                                taffy::Line {
                                    start: rect.y,
                                    end: rect.y + rect.height,
                                },
                                false,
                            ),
                        },
                    });
                }
                PassedUp::Atomic(i) => {
                    let b = &self.boxes[usize::from(inline.atomics()[i])];
                    if b.oof_candidates.is_empty() {
                        continue;
                    }
                    // Where `inline_fragments` puts its border box.
                    let by = relative_offset(&b.style, width, inline.height());
                    let mut theirs = b.oof_candidates.clone();
                    theirs.translate(taffy::Point {
                        x: placed[i].x + b.layout.margin.left + by.x,
                        y: placed[i].y + b.layout.margin.top + by.y,
                    });
                    candidates.append(&mut theirs);
                }
                // From where `place_floats` put it.
                PassedUp::Float(i) => {
                    let (float, _) = inline.floats().nth(i).expect("one of its floats");
                    let b = &self.boxes[usize::from(float)];
                    let mut theirs = b.oof_candidates.clone();
                    theirs.translate(b.layout.location);
                    candidates.append(&mut theirs);
                }
            }
        }
        candidates
    }

    /// Atomic inline `index` takes `border_box` and `edge`'s padding,
    /// border and margin; its fragment is made again if they changed, or
    /// it is to be laid out again.
    fn set_atomic_layout(&mut self, index: usize, border_box: SizeF, edge: &Edge) {
        let rect = |s: Sides<f32>| taffy::Rect {
            top: s.top,
            right: s.right,
            bottom: s.bottom,
            left: s.left,
        };
        let b = &mut self.boxes[index];
        let layout = Layout {
            size: taffy::Size {
                width: border_box.width,
                height: border_box.height,
            },
            padding: rect(edge.padding),
            border: rect(edge.border),
            margin: rect(edge.margin),
            ..b.layout
        };
        if layout != b.layout || b.needs_layout {
            b.needs_fragment = true;
        }
        b.layout = layout;
    }

    /// The baseline of box `index`'s last line box, from its border box's
    /// top: its own, or its last child's that has one (CSS 2 § 10.8.1;
    /// Blink's `LayoutBlock::InlineBlockBaseline`).
    fn last_baseline(&self, index: usize) -> Option<f32> {
        let b = &self.boxes[index];
        // A replaced element has no line, whatever is laid out in it, nor
        // has a control that shows no text.
        if b.replaced.is_some() {
            return None;
        }
        if let Some(control) = &b.control {
            let edge = Edge {
                margin: physical_sides(b.layout.margin),
                padding: physical_sides(b.layout.padding),
                border: physical_sides(b.layout.border),
            };
            return control
                .has_line()
                .then(|| control.baseline(physical_size(b.layout.size), &edge))
                .flatten();
        }
        if let Some(inline) = &b.inline {
            let top = b.layout.border.top + b.layout.padding.top + b.content_shift;
            return inline.last_baseline().map(|baseline| top + baseline);
        }
        // A table's is its first row's (Blink's `LayoutTable::
        // InlineBlockBaseline`), and a flex or grid container's its first
        // line's or row's, though it has others.
        if table::TablePart::of(b.style.display) == Some(table::TablePart::Table)
            || b.is_flex_or_grid()
        {
            return b.own_baseline;
        }
        self.layout_children(index).iter().rev().find_map(|&id| {
            let child = &self.boxes[usize::from(id)];
            // Nor has one with layout containment a baseline to give, or a
            // fieldset's legend.
            if child.style.is_out_of_flow()
                || child.style.float != Float::None
                || child.role == BoxRole::RenderedLegend
                || applied_containment(&child.style).contains(computed_style::Contain::LAYOUT)
            {
                return None;
            }
            let baseline = if child.gives_its_edge_as_baseline() {
                Some(child.layout.size.height + child.layout.margin.bottom)
            } else {
                let baseline = self.last_baseline(usize::from(id));
                child.keep_baseline_within(baseline, child.layout.size.height)
            };
            baseline.map(|baseline| child.layout.location.y + baseline)
        })
    }
}

impl BoxTree {
    /// Replaces stale top-layer OOF candidates on `LAYOUT_VIEW` with the
    /// refreshed top-layer children rebuilt during interleaved container layout.
    fn refresh_top_layer_candidates(&self, output: &mut LayoutOutput) {
        let mut kept = OofCandidates::new();
        let old = output.oof_candidates.take();
        for cand in old.iter().copied() {
            let idx = usize::from(cand.node);
            if idx < self.boxes.len()
                && !self.boxes[idx].top_layer
                && self.boxes[idx].parent.is_some()
                && !self.unused.contains(&idx)
            {
                kept.push(cand);
            }
        }
        let justify_items = self.boxes[LAYOUT_VIEW].taffy_style.justify_items;
        let container_dir = taffy_direction(&self.boxes[LAYOUT_VIEW].style);
        let line_zero = taffy::Line {
            start: 0.0,
            end: 0.0,
        };
        for (order, &child) in self.boxes[LAYOUT_VIEW].children.iter().enumerate() {
            let child_box = &self.boxes[usize::from(child)];
            if !child_box.top_layer {
                continue;
            }
            let style = &child_box.taffy_style;
            let own_dir = taffy_direction(&child_box.style);
            let justify = style
                .justify_self
                .unwrap_or(justify_items)
                .resolve_self_relative(own_dir, container_dir, true);
            let align = style
                .align_self
                .unwrap_or(taffy::AlignItems::NORMAL)
                .resolve_self_relative(own_dir, container_dir, false);
            kept.push(OofCandidate {
                node: child,
                order: base::numerics::saturated_cast(order),
                position: style.position,
                static_position: taffy::Point {
                    x: AxisStaticPosition::from_alignment(
                        justify,
                        line_zero,
                        container_dir == taffy::Direction::Rtl,
                    ),
                    y: AxisStaticPosition::from_alignment(align, line_zero, false),
                },
            });
        }
        output.oof_candidates = kept;
    }
}

impl BoxTree {
    /// Whether a box around box `index` is the containing block of a
    /// fixed box in it ([`contains_out_of_flow`]): the viewport isn't.
    fn contains_fixed_above(&self, index: usize) -> bool {
        let mut next = self.boxes[index].parent;
        while let Some(i) = next {
            let b = &self.boxes[i];
            if contains_out_of_flow(&b.style, b.role == BoxRole::RootElement) {
                return true;
            }
            next = self.boxes[i].parent;
        }
        false
    }

    /// A line clamp container's lines (`-webkit-line-clamp`; Blink's
    /// `LineClampData`), box `index` laid out to `output`: its block
    /// formatting context's lines in order, through its in-flow blocks but
    /// not into the formatting contexts they hold. If something comes after
    /// the `lines`th, that line ends with an ellipsis and what comes after
    /// it is hidden, laid out but neither painted nor hit; with no height of
    /// its own the box ends with that line, and its padding and border.
    /// Otherwise the clamp does nothing.
    fn clamp_lines(
        &mut self,
        index: usize,
        lines: usize,
        inputs: &LayoutInput,
        output: &mut LayoutOutput,
    ) {
        let style = &self.boxes[index].taffy_style;
        let writing_direction = self.boxes[index].style.writing_direction();
        let inset = BoxStrut::from_physical(
            physical_sides(content_box_inset(
                style,
                inputs.parent_size.width,
                &self.calcs,
            )),
            writing_direction,
        );
        let mut find = ClampFind {
            remaining: lines,
            point: None,
            more: false,
        };
        self.find_clamp_point(
            index,
            physical_size(output.size),
            0.0,
            inset.block_start,
            &mut find,
        );
        let point = find.point.filter(|_| find.more);
        let mut changed = Vec::new();
        self.set_clamp_point(
            index,
            point.map(|(clamped, line, _)| (clamped, line)),
            &mut false,
            &mut changed,
        );
        // The fragments of what changed, and those above it, are made
        // again.
        for changed in changed {
            let mut next = Some(changed);
            while let Some(i) = next {
                self.boxes[i].needs_fragment = true;
                next = self.boxes[i].parent.filter(|_| i != index);
            }
        }
        let Some((clamped, _, mut bottom)) = point else {
            return;
        };
        // The blocks around the clamped line end with it too, and their
        // block-end padding and border (Blink's line clamp sets their
        // block size at the clamp point).
        let mut chain = Vec::new();
        let mut next = Some(clamped).filter(|&i| i != index);
        while let Some(i) = next {
            chain.push(i);
            next = self.boxes[i].parent.filter(|&parent| parent != index);
        }
        // Each one's block offset in its parent (the container's size is
        // its output's: its layout isn't set yet).
        let offsets: Vec<f32> = chain
            .iter()
            .map(|&i| {
                let b = &self.boxes[i];
                let parent = b.parent.expect("a box below the container");
                let parent_size = if parent == index {
                    physical_size(output.size)
                } else {
                    physical_size(self.boxes[parent].layout.size)
                };
                WritingModeConverter::new(writing_direction, parent_size)
                    .to_logical_offset(
                        PointF::new(b.layout.location.x, b.layout.location.y),
                        physical_size(b.layout.size),
                    )
                    .block_offset
            })
            .collect();
        let tops: Vec<f32> = (0..chain.len())
            .map(|k| offsets[k..].iter().sum())
            .collect();
        for (&i, top) in chain.iter().zip(tops) {
            let layout = &mut self.boxes[i].layout;
            let padding =
                BoxStrut::from_physical(physical_sides(layout.padding), writing_direction);
            let border = BoxStrut::from_physical(physical_sides(layout.border), writing_direction);
            bottom += padding.block_end + border.block_end;
            let size = LogicalSize::from_physical(physical_size(layout.size), writing_direction);
            let size =
                LogicalSize::new(size.inline_size, bottom - top).to_physical(writing_direction);
            layout.size = taffy::Size {
                width: size.width,
                height: size.height,
            };
            self.boxes[i].needs_fragment = true;
        }
        // Its block size, unless it has one of its own: along the block
        // axis, which is the vertical one in horizontal writing.
        let horizontal = writing_direction.is_horizontal();
        let style = &self.boxes[index].taffy_style;
        let parent = block_axis(horizontal, inputs.parent_size);
        let calc = |handle, basis| self.calcs.resolve(handle, basis);
        if block_axis(horizontal, inputs.known_dimensions).is_some()
            || block_axis(horizontal, style.size)
                .maybe_resolve(parent, calc)
                .is_some()
        {
            return;
        }
        let extra = if style.box_sizing == taffy::BoxSizing::ContentBox {
            inset.block_start + inset.block_end
        } else {
            0.0
        };
        let min = block_axis(horizontal, style.min_size).maybe_resolve(parent, calc);
        let max = block_axis(horizontal, style.max_size).maybe_resolve(parent, calc);
        let mut height = bottom + inset.block_end;
        if let Some(max) = max {
            height = height.min(max + extra);
        }
        if let Some(min) = min {
            height = height.max(min + extra);
        }
        if horizontal {
            output.size.height = height;
        } else {
            output.size.width = height;
        }
    }

    /// Where [`Self::clamp_lines`] clamps in box `index`, `size` big, whose
    /// border box is `top` and content box `content_top` along the block
    /// direction from the container's border box's block start, and
    /// whether something comes after it.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "find.remaining starts at the clamp's count of lines, at least 1, and loses \
                  only fewer lines than it has: remaining - 1 < count"
    )]
    fn find_clamp_point(
        &self,
        index: usize,
        size: SizeF,
        top: f32,
        content_top: f32,
        find: &mut ClampFind,
    ) {
        if find.more {
            return;
        }
        let b = &self.boxes[index];
        if let Some(inline) = &b.inline {
            let count = inline.line_count();
            if find.point.is_some() {
                find.more = count > 0;
            } else if find.remaining <= count {
                let line = find.remaining - 1;
                find.point = Some((index, line, content_top + inline.line_bottom(line)));
                find.more = line + 1 < count;
            } else {
                find.remaining -= count;
            }
            return;
        }
        let writing_direction = b.style.writing_direction();
        let converter = WritingModeConverter::new(writing_direction, size);
        for &child in &b.children {
            let c = &self.boxes[usize::from(child)];
            if in_same_block_formatting_context(c) {
                let size = physical_size(c.layout.size);
                let location = PointF::new(c.layout.location.x, c.layout.location.y);
                let top = top + converter.to_logical_offset(location, size).block_offset;
                let border =
                    BoxStrut::from_physical(physical_sides(c.layout.border), writing_direction);
                let padding =
                    BoxStrut::from_physical(physical_sides(c.layout.padding), writing_direction);
                let content_top = top + border.block_start + padding.block_start;
                self.find_clamp_point(usize::from(child), size, top, content_top, find);
            } else if find.point.is_some() && !c.style.is_out_of_flow() {
                // Content of its own after the clamped line.
                find.more = true;
            }
            if find.more {
                return;
            }
        }
    }

    /// Ends box `index`'s lines at `point` (the box with the clamped line,
    /// and the line), hiding what comes after it once `past`; `None` hides
    /// nothing. The boxes that change go into `changed`.
    fn set_clamp_point(
        &mut self,
        index: usize,
        point: Option<(usize, usize)>,
        past: &mut bool,
        changed: &mut Vec<usize>,
    ) {
        if let Some(inline) = self.boxes[index].inline.as_mut() {
            let clamp = point.filter(|&(at, _)| at == index).map(|(_, line)| line);
            if inline.set_clamp(clamp) {
                changed.push(index);
            }
            *past |= clamp.is_some();
            return;
        }
        let children = self.boxes[index].children.clone();
        for child in children {
            let child = usize::from(child);
            let b = &mut self.boxes[child];
            if b.clamped != *past {
                b.clamped = *past;
                changed.push(child);
            }
            if !*past && in_same_block_formatting_context(b) {
                self.set_clamp_point(child, point, past, changed);
            }
        }
    }

    /// The tallest row of list box `index`'s, as last laid out: its
    /// options', and those in its optgroups with their labels.
    fn tallest_list_box_row(&self, index: usize) -> Option<f32> {
        let mut tallest = None::<f32>;
        let mut stack = self.boxes[index].children.clone();
        while let Some(child) = stack.pop() {
            let b = &self.boxes[usize::from(child)];
            if b.list_box_row {
                tallest =
                    Some(tallest.map_or(b.layout.size.height, |t| t.max(b.layout.size.height)));
            } else {
                stack.extend(b.children.iter().copied());
            }
        }
        tallest
    }

    /// A range's track's thumb at its ratio: where its value is, between
    /// the track's start and its end less the thumb's size (Blink's
    /// `LayoutSliderTrack::UpdateLayout`), the track `output` as laid out.
    fn place_slider_thumbs(&mut self, index: usize, width: Option<f32>, output: &LayoutOutput) {
        let writing_direction = self.boxes[index].style.writing_direction();
        let inset = BoxStrut::from_physical(
            physical_sides(content_box_inset(
                &self.boxes[index].taffy_style,
                width,
                &self.calcs,
            )),
            writing_direction,
        );
        let size = LogicalSize::from_physical(physical_size(output.size), writing_direction);
        // Along the inline direction: a range is as its text would run.
        let room = size.inline_size - inset.inline_start - inset.inline_end;
        let children = self.boxes[index].children.clone();
        for child in children {
            let b = &mut self.boxes[usize::from(child)];
            if let Some(ratio) = b.slider_ratio {
                let size =
                    LogicalSize::from_physical(physical_size(b.layout.size), writing_direction);
                let margin =
                    BoxStrut::from_physical(physical_sides(b.layout.margin), writing_direction);
                let thumb = size.inline_size + margin.inline_start + margin.inline_end;
                let moved = to_physical_delta(
                    writing_direction,
                    LogicalOffset::new(ratio * (room - thumb).max(0.0), 0.0),
                );
                b.layout.location.x += moved.x;
                b.layout.location.y += moved.y;
            }
        }
    }

    /// HTML's button layout, and a text field's: box `index`'s content
    /// (its lines, or its in-flow children) moved along its block direction to the middle of its
    /// content box, `output` as laid out, `inset` its border and padding;
    /// where it doesn't fit, at its top if `safe` (a button's, as
    /// Chrome's), else in the middle still (a text field's).
    fn center_content(
        &mut self,
        index: usize,
        inset: taffy::Rect<f32>,
        output: &LayoutOutput,
        safe: bool,
    ) {
        let b = &self.boxes[index];
        let writing_direction = b.style.writing_direction();
        let size = physical_size(output.size);
        let converter = WritingModeConverter::new(writing_direction, size);
        let inset = BoxStrut::from_physical(physical_sides(inset), writing_direction);
        let top = inset.block_start;
        let room = converter.to_logical_size(size).block_size - inset.block_start - inset.block_end;
        let height = match &b.inline {
            Some(inline) => inline.lines_height().unwrap_or(0.0),
            None => b
                .children
                .iter()
                .map(|&id| &self.boxes[usize::from(id)])
                .filter(|child| !child.style.is_out_of_flow())
                .map(|child| {
                    let size = physical_size(child.layout.size);
                    let location = child.layout.location;
                    let at = converter.to_logical_offset(PointF::new(location.x, location.y), size);
                    let margin = BoxStrut::from_physical(
                        physical_sides(child.layout.margin),
                        writing_direction,
                    );
                    at.block_offset + converter.to_logical_size(size).block_size + margin.block_end
                        - top
                })
                .fold(0.0, f32::max),
        };
        let shift = (room - height) / 2.0;
        self.shift_content(index, if safe { shift.max(0.0) } else { shift });
    }
}

impl BoxTree {
    /// Box `index`'s children in the order layout takes them: a flex
    /// container's in `order`-modified document order. The out-of-flow
    /// ones among them only get their static positions there.
    fn layout_children(&self, index: usize) -> &[taffy::NodeId] {
        let b = &self.boxes[index];
        b.ordered.as_deref().unwrap_or(&b.children)
    }

    /// Sorts flex container `index`'s children by `order`, keeping document
    /// order among equal ones, if any isn't 0: each time it is laid out, as
    /// Blink's `FlexChildIterator` does, so an item's new `order` needs no
    /// more than laying the container out again, as any other change does.
    fn order_children(&mut self, index: usize) {
        // A `-webkit-box`'s by `-webkit-box-ordinal-group`, 1 at first.
        let webkit_box = self.boxes[index].style.display.is_webkit_box();
        let order = |child: &taffy::NodeId| {
            let style = &self.boxes[usize::from(*child)].style;
            if webkit_box {
                // From a positive integer: an i32 exactly.
                base::numerics::saturated_cast::<i32, _>(style.rare.box_ordinal_group)
                    .saturating_sub(1)
            } else {
                style.flex.order
            }
        };
        let children = &self.boxes[index].children;
        let ordered = children.iter().any(|child| order(child) != 0).then(|| {
            let mut ordered = children.clone();
            // A stable sort.
            ordered.sort_by_key(order);
            ordered
        });
        self.boxes[index].ordered = ordered;
    }
}

/// The room the floats of the block formatting context `ctx` leave beside
/// the content box of the box it is for, `inset` into its border box
/// (Blink's layout opportunities): taffy's content slots, from the content
/// box's top down, one per segment of its float context, then the whole
/// width again below the lowest float. None if no float is beside it.
/// The slots are of the box's border box; a line's room is kept to the
/// content box when it is worked out from them.
/// `style`'s `direction`, as taffy has it.
pub(crate) fn taffy_direction(style: &ComputedStyle) -> taffy::Direction {
    match style.rare_inherited.direction {
        computed_style::Direction::Ltr => taffy::Direction::Ltr,
        computed_style::Direction::Rtl => taffy::Direction::Rtl,
    }
}

/// A taffy size's value along the block axis: the vertical one in
/// `horizontal` writing.
fn block_axis<T>(horizontal: bool, size: taffy::Size<T>) -> T {
    if horizontal { size.height } else { size.width }
}

/// A taffy size, as a size on the screen.
fn physical_size(size: taffy::Size<f32>) -> SizeF {
    SizeF::new(size.width, size.height)
}

/// A taffy rect's sides, as values per physical side.
fn physical_sides(rect: taffy::Rect<f32>) -> Sides<f32> {
    Sides {
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        left: rect.left,
    }
}

/// Where box `b`'s content box has its top left in its border box, as laid
/// out: its inline formatting context's lines go from there (line boxes
/// stack from the content box's block-start side; what is on a line is
/// placed from the line's left, horizontally, as inline layout lays out only
/// horizontal lines).
fn content_origin(b: &LayoutBox) -> PointF {
    let Layout {
        size,
        padding,
        border,
        ..
    } = b.layout;
    let inset = Sides {
        top: border.top + padding.top,
        right: border.right + padding.right,
        bottom: border.bottom + padding.bottom,
        left: border.left + padding.left,
    };
    logical::content_box_origin(
        b.style.writing_direction(),
        SizeF::new(size.width, size.height),
        inset,
        b.content_shift,
    )
}

fn float_bands(ctx: &BlockContext<'_>, inset: taffy::Rect<f32>) -> FloatBands {
    let top = inset.top;
    if !ctx.has_active_floats(top) {
        return FloatBands::default();
    }
    let band = |slot: taffy::ContentSlot| FloatBand {
        top: (slot.y - top).max(0.0),
        x: slot.x - inset.left,
        width: slot.width.max(0.0),
    };
    let mut bands = Vec::new();
    let mut after = None;
    loop {
        let slot = ctx.find_content_slot(top, 0.0, taffy::Clear::None, after);
        let Some(segment) = slot.segment_id else {
            break;
        };
        bands.push(band(slot));
        after = Some(segment);
    }
    // A slot below every segment starts where it is asked for: the lowest
    // float's bottom.
    let bottom = ctx
        .cleared_threshold(taffy::Clear::Both)
        .unwrap_or(top)
        .max(top);
    bands.push(band(ctx.find_content_slot(
        bottom,
        0.0,
        taffy::Clear::None,
        after,
    )));
    FloatBands(bands)
}

/// The content box's height of a box laid out with `inputs`, if definite:
/// the height it is given, or its style's, between its minimum and
/// maximum, or its width's through its `aspect-ratio` (as taffy's block
/// layout has it for the box's children).
fn definite_height(
    style: &taffy::Style,
    inputs: &LayoutInput,
    inset: taffy::Rect<f32>,
    calc: impl Fn(taffy::CalcHandle, f32) -> f32,
) -> Option<f32> {
    let known = inputs.known_dimensions;
    // One its content made isn't definite: an out-of-flow box's that is
    // `auto`, or `fit-content`, which taffy measures its width with, as if
    // it were.
    let by_content = style.position.is_out_of_flow()
        && style.size.height.is_sizing_keyword()
        && !style.size.height.is_stretch();
    let given = known
        .height
        .filter(|_| inputs.known_dimensions_are_definite.height && !by_content);
    let edges = taffy::Size {
        width: inset.left + inset.right,
        height: inset.top + inset.bottom,
    };
    let content_box = style.box_sizing == taffy::BoxSizing::ContentBox;
    let extra = if content_box {
        edges
    } else {
        taffy::Size::ZERO
    };
    let resolve = |size: taffy::Dimension, base, extra| {
        // Sized by its content (a table cell's first layout), its own
        // sizes don't count, but for how wide the content is.
        if inputs.sizing_mode == SizingMode::ContentSize && inputs.axis != RequestedAxis::Horizontal
        {
            return None;
        }
        let size: Option<f32> = size.maybe_resolve(base, &calc);
        size.map(|size| size + extra)
    };
    let height = |size| resolve(size, inputs.parent_size.height, extra.height);
    let through_ratio = || {
        let width = match known.height {
            None => known.width,
            Some(_) => None,
        }
        .or_else(|| resolve(style.size.width, inputs.parent_size.width, extra.width))?;
        let edges = if style.aspect_ratio_uses_content_box {
            edges
        } else {
            extra
        };
        Some((width - edges.width).max(0.0) / style.aspect_ratio? + edges.height)
    };
    given
        .or_else(|| {
            height(style.size.height)
                .or_else(through_ratio)
                .maybe_clamp(height(style.min_size.height), height(style.max_size.height))
        })
        .map(|height| (height - edges.height).max(0.0))
}

/// The content box's sizes known of `border_box`'s, inside `inset`.
fn content_box_size(
    border_box: taffy::Size<Option<f32>>,
    inset: taffy::Rect<f32>,
) -> taffy::Size<Option<f32>> {
    taffy::Size {
        width: border_box
            .width
            .map(|width| (width - inset.left - inset.right).max(0.0)),
        height: border_box
            .height
            .map(|height| (height - inset.top - inset.bottom).max(0.0)),
    }
}

/// The padding and border of a box in `style`, whose `calc()`s are `calcs`',
/// which taffy resolves (percentages too) against its parent's width.
fn content_box_inset(
    style: &taffy::Style,
    parent_width: Option<f32>,
    calcs: &CalcValues,
) -> taffy::Rect<f32> {
    // Asked for every box each time it is measured, and hardly any has a
    // calc(): taffy's resolving is inlined, and short, without one.
    let padding = if calc::any_in_rect(&style.padding) {
        style
            .padding
            .resolve_or_zero(parent_width, |handle, basis| calcs.resolve(handle, basis))
    } else {
        style.padding.resolve_or_zero(parent_width, |_, _| 0.0)
    };
    // Its widths are lengths.
    let border = style.border.resolve_or_zero(parent_width, |_, _| 0.0);
    taffy::Rect {
        left: padding.left + border.left,
        right: padding.right + border.right,
        top: padding.top + border.top,
        bottom: padding.bottom + border.bottom,
    }
}

/// The containment of `contain` that applies to a box in `style` (Blink's
/// `IsEligibleForPaintOrLayoutContainment` and
/// `IsEligibleForSizeContainment`): none to a table row, row group or
/// column, no size containment to a table or a cell. (A non-atomic inline
/// box, which none applies to either, has no box of its own.)
pub(crate) fn applied_containment(style: &ComputedStyle) -> computed_style::Contain {
    use computed_style::Contain;
    let contain = style.effective_contain();
    match style.display {
        Display::Table(
            TableDisplay::Row
            | TableDisplay::RowGroup
            | TableDisplay::HeaderGroup
            | TableDisplay::FooterGroup
            | TableDisplay::Column
            | TableDisplay::ColumnGroup,
        ) => Contain::NONE,
        Display::Table(TableDisplay::Table | TableDisplay::Cell) | Display::InlineTable => {
            let mut without_size = Contain::NONE;
            for kind in [Contain::LAYOUT, Contain::STYLE, Contain::PAINT] {
                if contain.contains(kind) {
                    without_size = without_size.union(kind);
                }
            }
            without_size
        }
        _ => contain,
    }
}

/// Whether any containment applies to the box of an element in `style`
/// (Blink's `ShouldApplyAnyContainment` for the root element and
/// `<body>`): style containment, or one its box takes, an inline box none.
/// It keeps `<body>`'s background and `overflow` from the canvas and the
/// viewport.
pub fn applies_any_containment(style: &ComputedStyle) -> bool {
    style
        .effective_contain()
        .contains(computed_style::Contain::STYLE)
        || (style.display != Display::Inline
            && applied_containment(style) != computed_style::Contain::NONE)
}

/// Whether a box in `style` clips what is in it to its padding box: its
/// `overflow` does, or paint containment (which clips both axes, without
/// being a scroll container; Blink's `ComputeOverflowClipAxes`).
pub fn clips_content(style: &ComputedStyle) -> bool {
    style.clips_overflow() || paint_contained(style)
}

/// Whether a box in `style` clips what is in it on both axes, not on one
/// only (`overflow: clip visible`).
pub fn clips_both_axes(style: &ComputedStyle) -> bool {
    (style.overflow_x != Overflow::Visible && style.overflow_y != Overflow::Visible)
        || paint_contained(style)
}

/// `fragment`'s `overflow-clip-margin`, if it has one that does something
/// (Blink's `LayoutObject::ShouldApplyOverflowClipMargin`): on a box that
/// clips both axes without being a scroll container.
pub fn overflow_clip_margin(fragment: &BoxFragment) -> Option<OverflowClipMargin> {
    used_clip_margin(&fragment.style, fragment.is_replaced())
}

fn used_clip_margin(style: &ComputedStyle, replaced: bool) -> Option<OverflowClipMargin> {
    let margin = style.rare.overflow_clip_margin;
    (margin != OverflowClipMargin::initial()
        && clips_both_axes(style)
        && (replaced || !style.is_scroll_container()))
    .then_some(margin)
}

/// Where `fragment` clips what is in it, if it clips both axes, from its
/// border box's origin (Blink's `LayoutBox::OverflowClipRect`): its padding
/// box, or where its `overflow-clip-margin` puts it. In CSS px, before paint
/// snaps to device pixels.
pub fn overflow_clip_rect(fragment: &BoxFragment) -> gfx::RectF {
    let margin = overflow_clip_margin(fragment).unwrap_or(OverflowClipMargin::initial());
    clip_edge(fragment.size, fragment.border, fragment.padding, margin)
}

fn clip_edge(
    size: SizeF,
    border: Sides<f32>,
    padding: Sides<f32>,
    margin: OverflowClipMargin,
) -> gfx::RectF {
    let out = margin.outsets(border, padding);
    gfx::RectF::new(
        border.left - out.left,
        border.top - out.top,
        (size.width - border.left - border.right + out.left + out.right).max(0.0),
        (size.height - border.top - border.bottom + out.top + out.bottom).max(0.0),
    )
}

/// Whether paint containment applies to a box in `style`.
pub fn paint_contained(style: &ComputedStyle) -> bool {
    applied_containment(style).contains(computed_style::Contain::PAINT)
}

/// Whether a box in `style` is the containing block of the absolute and
/// fixed boxes inside it whatever its `position`: it has a transform
/// (`transform`, `translate`, `scale`, or `rotate`), a `perspective`,
/// computed `transform-style: preserve-3d`, a `filter` or `backdrop-filter`
/// (unless it is the `root`'s), or layout or paint containment
/// (Blink's `ComputeIsFixedContainer`, and `ComputeIsAbsoluteContainer`
/// for a fixed container).
pub(crate) fn contains_out_of_flow(style: &ComputedStyle, root: bool) -> bool {
    style.contains_fixed_position_objects(root)
}

/// Whether a box in `style` is the containing block of the absolute boxes
/// inside it: a positioned one, one that contains the fixed ones too, or
/// one with `will-change: position` (Blink's `ComputeIsAbsoluteContainer`).
pub(crate) fn contains_absolute(style: &ComputedStyle, root: bool) -> bool {
    style.contains_absolute_position_objects(root)
}

/// What taffy reads of a box as a container: its taffy style, and which
/// out-of-flow boxes inside it it is the containing block of, which taffy
/// leaves to this (`CoreStyle::is_containing_block`: by default `position`
/// alone, and fixed boxes never).
#[derive(Clone, Copy)]
pub struct ContainerStyle<'a> {
    style: &'a taffy::Style,
    /// [`contains_out_of_flow`].
    contains_out_of_flow: bool,
    /// [`contains_absolute`].
    contains_absolute: bool,
}

impl taffy::CoreStyle for ContainerStyle<'_> {
    type CustomIdent = String;

    fn box_generation_mode(&self) -> taffy::BoxGenerationMode {
        self.style.box_generation_mode()
    }
    fn is_block(&self) -> bool {
        self.style.is_block()
    }
    fn is_compressible_replaced(&self) -> bool {
        self.style.is_compressible_replaced()
    }
    fn is_replaced(&self) -> bool {
        self.style.is_replaced()
    }
    fn box_sizing(&self) -> taffy::BoxSizing {
        self.style.box_sizing()
    }
    fn direction(&self) -> taffy::Direction {
        self.style.direction()
    }
    fn overflow(&self) -> taffy::Point<taffy::Overflow> {
        self.style.overflow()
    }
    fn scrollbar_width(&self) -> f32 {
        self.style.scrollbar_width()
    }
    fn position(&self) -> taffy::Position {
        self.style.position()
    }
    fn inset(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        self.style.inset()
    }
    fn is_containing_block(&self) -> taffy::ContainingBlockClaims {
        taffy::ContainingBlockClaims {
            absolute: self.contains_absolute,
            fixed: self.contains_out_of_flow,
        }
    }
    fn size(&self) -> taffy::Size<taffy::Dimension> {
        self.style.size()
    }
    fn min_size(&self) -> taffy::Size<taffy::Dimension> {
        self.style.min_size()
    }
    fn max_size(&self) -> taffy::Size<taffy::Dimension> {
        self.style.max_size()
    }
    fn aspect_ratio(&self) -> Option<f32> {
        self.style.aspect_ratio()
    }
    fn aspect_ratio_uses_content_box(&self) -> bool {
        self.style.aspect_ratio_uses_content_box()
    }
    fn margin(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        self.style.margin()
    }
    fn padding(&self) -> taffy::Rect<taffy::LengthPercentage> {
        self.style.padding()
    }
    fn border(&self) -> taffy::Rect<taffy::LengthPercentage> {
        self.style.border()
    }
    fn contain(&self) -> taffy::Contain {
        self.style.contain()
    }
}

/// A size-contained box's border-box size on an axis: its padding and border
/// `inset` plus any explicit `contain-intrinsic-*` inner size `intrinsic`,
/// clamped by resolved `max` then `min` (in `box_sizing`'s box) and never
/// below `inset`.
fn contained_size(
    inset: f32,
    intrinsic: f32,
    box_sizing: taffy::BoxSizing,
    min: Option<f32>,
    max: Option<f32>,
) -> f32 {
    let extra = if box_sizing == taffy::BoxSizing::ContentBox {
        inset
    } else {
        0.0
    };
    let mut size = inset + intrinsic;
    if let Some(max) = max {
        size = size.min(max + extra);
    }
    if let Some(min) = min {
        size = size.max(min + extra);
    }
    size.max(inset)
}

/// What [`BoxTree::find_clamp_point`] has found.
struct ClampFind {
    /// The lines to go to the clamped one, which is the next if 1.
    remaining: usize,
    /// The box with the clamped line, the line, and its bottom down the
    /// container's border box, once reached.
    point: Option<(usize, usize, f32)>,
    /// Whether something comes after it.
    more: bool,
}

/// Whether box `b` is a block in the block formatting context it is in,
/// not one establishing its own (taffy's `is_in_same_bfc`): a block
/// container in flow, not floated, not a scroll container, nor a button
/// (`flow-root` isn't `block`).
fn in_same_block_formatting_context(b: &LayoutBox) -> bool {
    let style = &b.style;
    matches!(style.display, Display::Block | Display::ListItem)
        && !style.is_out_of_flow()
        && style.float == Float::None
        && !style.is_scroll_container()
        && b.replaced.is_none()
        && b.control.is_none()
        && !b.button
}

/// One entry of a track list, for taffy.
fn grid_track(track: &GridTrack, calcs: &CalcValues) -> taffy::GridTemplateComponent<String> {
    match track {
        GridTrack::Size(size) => taffy::GridTemplateComponent::Single(track_size(size, calcs)),
        GridTrack::Repeat(count, sizes, names) => {
            taffy::GridTemplateComponent::Repeat(taffy::GridTemplateRepetition {
                count: match *count {
                    RepeatCount::Count(n) => taffy::RepetitionCount::Count(n),
                    RepeatCount::AutoFill => taffy::RepetitionCount::AutoFill,
                    RepeatCount::AutoFit => taffy::RepetitionCount::AutoFit,
                },
                tracks: sizes.iter().map(|size| track_size(size, calcs)).collect(),
                line_names: line_names(names),
            })
        }
    }
}

/// A `<track-size>` as taffy's minimum and maximum sizing functions: a
/// breadth alone is both, but `<flex>`, whose minimum is `auto` (css-grid
/// 2, "grid-template-columns"); `fit-content()` is `auto` up to its
/// argument.
fn track_size(size: &TrackSize, calcs: &CalcValues) -> taffy::TrackSizingFunction {
    use taffy::{MaxTrackSizingFunction as Max, MinTrackSizingFunction as Min};

    let min = |b: &TrackBreadth| match b {
        TrackBreadth::LengthPercentage(LengthPercentage::Px(px)) => Min::length(*px),
        TrackBreadth::LengthPercentage(LengthPercentage::Percent(p)) => Min::percent(*p / 100.0),
        TrackBreadth::LengthPercentage(LengthPercentage::Calc {
            px,
            percent,
            non_negative,
        }) => Min::calc(calcs.handle(*px, *percent, *non_negative)),
        TrackBreadth::LengthPercentage(LengthPercentage::Expr(expr)) => {
            Min::calc(calcs.handle_expr(expr))
        }
        // Not a minimum.
        TrackBreadth::Flex(_) | TrackBreadth::Auto => Min::auto(),
        TrackBreadth::MinContent => Min::min_content(),
        TrackBreadth::MaxContent => Min::max_content(),
    };
    let max = |b: &TrackBreadth| match b {
        TrackBreadth::LengthPercentage(LengthPercentage::Px(px)) => Max::length(*px),
        TrackBreadth::LengthPercentage(LengthPercentage::Percent(p)) => Max::percent(*p / 100.0),
        TrackBreadth::LengthPercentage(LengthPercentage::Calc {
            px,
            percent,
            non_negative,
        }) => Max::calc(calcs.handle(*px, *percent, *non_negative)),
        TrackBreadth::LengthPercentage(LengthPercentage::Expr(expr)) => {
            Max::calc(calcs.handle_expr(expr))
        }
        TrackBreadth::Flex(fr) => Max::fr(*fr),
        TrackBreadth::Auto => Max::auto(),
        TrackBreadth::MinContent => Max::min_content(),
        TrackBreadth::MaxContent => Max::max_content(),
    };
    match size {
        TrackSize::Breadth(b) => taffy::MinMax {
            min: min(b),
            max: max(b),
        },
        TrackSize::MinMax(lo, hi) => taffy::MinMax {
            min: min(lo),
            max: max(hi),
        },
        TrackSize::FitContent(limit) => taffy::MinMax {
            min: Min::auto(),
            max: match limit {
                LengthPercentage::Px(px) => Max::fit_content_px(*px),
                LengthPercentage::Percent(p) => Max::fit_content_percent(*p / 100.0),
                LengthPercentage::Calc {
                    px,
                    percent,
                    non_negative,
                } => Max::fit_content_calc(calcs.handle(*px, *percent, *non_negative)),
                LengthPercentage::Expr(expr) => Max::fit_content_calc(calcs.handle_expr(expr)),
            },
        },
    }
}

/// Each line's names, for taffy: none at all, or one set per line.
fn line_names(names: &[LineNames]) -> Vec<Vec<String>> {
    names
        .iter()
        .map(|names| names.iter().map(|name| name.to_string()).collect())
        .collect()
}

/// The names of a track list's lines, for taffy. taffy reads a
/// `repeat()`'s names only while it walks the list's, so a list with names
/// only in a `repeat()` gets an empty set for each of its lines.
fn template_line_names(list: &TrackList) -> Vec<Vec<String>> {
    let repeat_names = list
        .tracks
        .iter()
        .any(|track| matches!(track, GridTrack::Repeat(_, _, names) if !names.is_empty()));
    if list.line_names.is_empty() && repeat_names {
        #[expect(clippy::arithmetic_side_effects, reason = "a Vec's length, plus one")]
        let lines = list.tracks.len() + 1;
        vec![Vec::new(); lines]
    } else {
        line_names(&list.line_names)
    }
}

/// `grid-template-areas`, for taffy, whose lines are 16-bit: a template
/// past that many saturates, and taffy takes no more tracks than its own
/// limit (10000) anyway.
fn template_areas(areas: &GridTemplateAreas) -> taffy::GridTemplateAreas<String> {
    let line = base::numerics::saturated_cast::<u16, u32>;
    taffy::GridTemplateAreas {
        areas: areas
            .areas
            .iter()
            .map(|area| taffy::GridTemplateArea {
                name: area.name.to_string(),
                row_start: line(area.row_start),
                row_end: line(area.row_end),
                column_start: line(area.column_start),
                column_end: line(area.column_end),
            })
            .collect(),
        row_count: line(areas.rows),
        column_count: line(areas.columns),
    }
}

/// A `<grid-line>` for taffy, whose lines and spans are 16-bit.
fn grid_line(line: &GridLine) -> taffy::GridPlacement<String> {
    let line_number = base::numerics::saturated_cast::<i16, i32>;
    let span = base::numerics::saturated_cast::<u16, u32>;
    match line {
        GridLine::Auto => taffy::GridPlacement::Auto,
        GridLine::Line(n) => taffy::style_helpers::line(line_number(*n)),
        GridLine::Span(n) => taffy::GridPlacement::Span(span(*n)),
        // An ident alone: an area's edge first, else the first line of that
        // name (css-grid 2, "Line-based Placement").
        GridLine::Ident(name) => taffy::GridPlacement::NamedLine(name.to_string(), 0),
        GridLine::Named(name, n) => {
            taffy::GridPlacement::NamedLine(name.to_string(), line_number(*n))
        }
        GridLine::NamedSpan(name, n) => taffy::GridPlacement::NamedSpan(name.to_string(), span(*n)),
    }
}

/// The document's size for the layer: the viewport, grown to include every
/// box and line, except what a clipping box hides, from its scroll origin
/// (`document_origin`): what is past the start of an axis (the left, but
/// the right of an `rtl` document) can't be scrolled to and isn't
/// counted. Transforms are not taken into account.
pub fn document_size(layout_view: &BoxFragment) -> SizeF {
    document_rect(layout_view).size()
}

/// Where the document starts: how far it reaches left of the viewport's
/// origin, in an `rtl` document (Blink's `LayoutView` scroll origin, from
/// the direction the root element gives the viewport). The viewport's
/// scroll offset is from there (`scrollX`: negative toward the left).
pub fn document_origin(layout_view: &BoxFragment) -> PointF {
    if !rtl_document(layout_view) {
        return PointF::new(0.0, 0.0);
    }
    let rect = document_rect(layout_view);
    PointF::new(-rect.x, -rect.y)
}

/// Whether the viewport takes `rtl` from the root element (Blink's
/// `Document::PropagateStyleToViewport`).
fn rtl_document(layout_view: &BoxFragment) -> bool {
    root_element(layout_view)
        .is_some_and(|root| root.style.rare_inherited.direction == computed_style::Direction::Rtl)
}

/// The root element's box, if it has one: what the viewport has its
/// scrolling's properties from (`scroll-padding`, `overscroll-behavior`:
/// not `<body>`, whose `overflow` may be the viewport's).
pub fn root_element(layout_view: &BoxFragment) -> Option<&BoxFragment> {
    let root = &*layout_view.children.first()?.fragment;
    (root.role == BoxRole::RootElement).then_some(root)
}

/// What the document of `layout_view` says of its viewport's scrollbars, on
/// its root element and its `<body>`.
pub fn viewport_scrollbars(layout_view: &BoxFragment) -> Option<Arc<gfx::ScrollbarStyle>> {
    let root = root_element(layout_view)?;
    let body = root
        .children
        .iter()
        .find(|child| child.fragment.role == BoxRole::Body)
        .map(|child| &*child.fragment.style);
    ComputedStyle::viewport_scrollbars(&root.style, body)
}

/// The document's rect, from the viewport's origin (`document_size`).
fn document_rect(layout_view: &BoxFragment) -> gfx::RectF {
    let mut reach = Reach::of(PointF::new(0.0, 0.0), layout_view.size);
    extend_overflow(layout_view, PointF::new(0.0, 0.0), &mut reach);
    if rtl_document(layout_view) {
        reach.right = reach.right.min(layout_view.size.width);
    } else {
        reach.left = reach.left.max(0.0);
    }
    reach.top = reach.top.max(0.0);
    gfx::RectF::new(
        reach.left,
        reach.top,
        reach.right - reach.left,
        reach.bottom - reach.top,
    )
}

/// How far something reaches on each side, from some origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Reach {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Reach {
    /// Reaching nowhere: adding it grows nothing, wherever it is moved to.
    pub(crate) const NOWHERE: Self = Self {
        left: f32::INFINITY,
        top: f32::INFINITY,
        right: f32::NEG_INFINITY,
        bottom: f32::NEG_INFINITY,
    };

    pub(crate) fn of(at: PointF, size: SizeF) -> Self {
        Self {
            left: at.x,
            top: at.y,
            right: at.x + size.width,
            bottom: at.y + size.height,
        }
    }

    /// How far a box fragment of these reaches for the boxes around it,
    /// from its border box's origin (see [`BoxFragment::reach`]): its
    /// border box, and its lines and what its children reach, as far as it
    /// doesn't clip them. Each child has its own already, so this looks one
    /// level down, not at the whole subtree.
    pub(crate) fn of_box(
        size: SizeF,
        fixed_to_viewport: bool,
        style: &ComputedStyle,
        border: Sides<f32>,
        padding: Sides<f32>,
        lines: &[LineFragment],
        children: &[FragmentLink],
    ) -> Self {
        let mut reach = Self::NOWHERE;
        if fixed_to_viewport {
            return reach;
        }
        if size.width > 0.0 || size.height > 0.0 {
            reach.add(Self::of(PointF::new(0.0, 0.0), size));
        }
        if Self::keeps_contents(style) {
            return reach;
        }
        let mut contents = Self::NOWHERE;
        for line in lines {
            contents.add(Self::of(
                PointF::new(line.rect.x, line.rect.y),
                line.rect.size(),
            ));
        }
        for child in children {
            contents.add(child.fragment.reach.moved(child.offset));
        }
        reach.add(contents.clipped(size, style, border, padding));
        reach
    }

    /// Whether nothing in a box of `style` reaches outside it: it clips it,
    /// or with layout containment holds it as ink overflow (css-contain 2).
    fn keeps_contents(style: &ComputedStyle) -> bool {
        (clips_both_axes(style) && used_clip_margin(style, false).is_none())
            || applied_containment(style).contains(computed_style::Contain::LAYOUT)
    }

    /// This, how far the contents of a box of these reach, cut where the box
    /// clips them: on one axis to its border box; on both, with what they and
    /// the box span together, to where its `overflow-clip-margin` puts the
    /// clip (Blink's `ScrollableOverflowForPropagation`).
    fn clipped(
        mut self,
        size: SizeF,
        style: &ComputedStyle,
        border: Sides<f32>,
        padding: Sides<f32>,
    ) -> Self {
        if let Some(margin) = used_clip_margin(style, false) {
            let edge = clip_edge(size, border, padding, margin);
            let edge = Self::of(PointF::new(edge.x, edge.y), edge.size());
            self.add(Self::of(PointF::new(0.0, 0.0), size));
            self.left = self.left.max(edge.left);
            self.top = self.top.max(edge.top);
            self.right = self.right.min(edge.right);
            self.bottom = self.bottom.min(edge.bottom);
            // A negative margin may leave nothing.
            let shows = self.left <= self.right && self.top <= self.bottom;
            return if shows { self } else { Self::NOWHERE };
        }
        if style.overflow_x != Overflow::Visible {
            (self.left, self.right) = (0.0, size.width);
        }
        if style.overflow_y != Overflow::Visible {
            (self.top, self.bottom) = (0.0, size.height);
        }
        self
    }

    /// The same from an origin `by` before this one's.
    fn moved(self, by: PointF) -> Self {
        Self {
            left: by.x + self.left,
            top: by.y + self.top,
            right: by.x + self.right,
            bottom: by.y + self.bottom,
        }
    }

    fn add(&mut self, other: Self) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
    }
}

/// Which of the axes of `style`'s box have its scroll origin at their
/// end, horizontal first: its content overflows toward their start, and
/// what is past their end can't be scrolled to (Blink's
/// `LayoutBox::HasLeftOverflow`, `HasTopOverflow`): an `rtl` box's
/// horizontal axis; a flex container's main axis if reversed and its cross
/// axis if it wraps in reverse, the horizontal one mirrored again by `rtl`
/// (`LayoutFlexibleBox`'s).
pub fn reversed_axes(style: &ComputedStyle) -> (bool, bool) {
    let rtl = style.rare_inherited.direction == computed_style::Direction::Rtl;
    // Horizontal, reversed, wrapped in reverse.
    let flex = if style.display.is_webkit_box() {
        Some((
            style.rare.box_orient == computed_style::BoxOrient::Horizontal,
            style.rare.box_direction == computed_style::BoxDirection::Reverse,
            false,
        ))
    } else if style.display.is_flex() {
        use computed_style::FlexDirection;
        Some((
            matches!(
                style.flex.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            ),
            matches!(
                style.flex.flex_direction,
                FlexDirection::RowReverse | FlexDirection::ColumnReverse
            ),
            style.flex.flex_wrap == computed_style::FlexWrap::WrapReverse,
        ))
    } else {
        None
    };
    match flex {
        None => (rtl, false),
        Some((row, reversed, wrap_reversed)) => (
            (if row { reversed } else { wrap_reversed }) != rtl,
            if row { wrap_reversed } else { reversed },
        ),
    }
}

/// A box's scrollable overflow (css-overflow 3), from its padding box's
/// origin, as Blink's `ScrollableOverflowCalculator` computes it: the
/// padding box, grown to include its children's border boxes (and what
/// overflows them, unless they clip it) and its in-flow content (the lines
/// and the children's margin boxes) with the padding at its end around it
/// (at its start on an axis whose scroll origin is at the end,
/// `reversed_axes`): a child's negative margin takes the padding in. What
/// is past an axis's start (its end, if reversed) can't be scrolled to and
/// is left out. Transforms are not taken into account.
pub fn scrollable_overflow(fragment: &BoxFragment) -> gfx::RectF {
    let (b, p) = (&fragment.border, &fragment.padding);
    let padding_box = SizeF::new(
        fragment.size.width - b.left - b.right,
        fragment.size.height - b.top - b.bottom,
    );
    let mut overflow = Reach::of(PointF::new(0.0, 0.0), padding_box);
    // A box of auto height ends where its content does: a child's margin
    // box sticks out of it only if its block-end margin collapsed through
    // (margin collapsing), and is then this box's own margin, outside it.
    // Blink carries that on in the margin strut, not the in-flow bounds.
    let padding_end = (fragment.style.box_data.height == computed_style::Size::Auto)
        .then_some(padding_box.height);
    // The in-flow content's bounds (Blink's `AddInflowBounds`), from the
    // padding box's origin.
    let origin = PointF::new(-b.left, -b.top);
    let mut inflow: Option<Reach> = None;
    let mut add_inflow = |reach: Reach| match &mut inflow {
        Some(inflow) => inflow.add(reach),
        None => inflow = Some(reach),
    };
    for line in &fragment.lines {
        let mut size = line.rect.size();
        if fragment.is_inner_editor {
            // Reserve 1 CSS px for a caret painted at the end of the line so
            // horizontal scrolling in `<input>` reveals the trailing caret.
            size.width += 1.0;
        }
        add_inflow(Reach::of(
            PointF::new(origin.x + line.rect.x, origin.y + line.rect.y),
            size,
        ));
    }
    for child in &fragment.children {
        let at = PointF::new(origin.x + child.offset.x, origin.y + child.offset.y);
        let child = &child.fragment;
        // Fixed to the viewport: it doesn't scroll with the document, so
        // it is no part of what can be scrolled to.
        if child.fixed_to_viewport {
            continue;
        }
        // An out-of-flow box reaches as far as its border box and what
        // overflows it, but isn't in-flow content: the end padding isn't
        // added after it (Blink's `ScrollableOverflowCalculator` adds it to
        // the in-flow bounds only).
        if child.style.is_out_of_flow() {
            extend_overflow(child, at, &mut overflow);
            continue;
        }
        // A box with no area at all doesn't reach anywhere of its own
        // (Blink's `ScrollableOverflowCalculator` skips an empty rect);
        // one that is flat on an axis still reaches along the other. What
        // is inside it counts either way, through `extend_overflow`.
        if child.size.width <= 0.0 && child.size.height <= 0.0 {
            extend_overflow(child, at, &mut overflow);
            continue;
        }
        let border_end = at.y + child.size.height;
        let mut margin_end = border_end + child.margin.bottom;
        if let Some(end) = padding_end {
            margin_end = margin_end.min(end.max(border_end));
        }
        add_inflow(Reach {
            left: at.x - child.margin.left,
            top: at.y - child.margin.top,
            right: at.x + child.size.width + child.margin.right,
            bottom: margin_end,
        });
        extend_overflow(child, at, &mut overflow);
    }
    let (left_reversed, top_reversed) = reversed_axes(&fragment.style);
    if let Some(mut inflow) = inflow {
        if left_reversed {
            inflow.left -= p.left;
        } else {
            inflow.right += p.right;
        }
        if top_reversed {
            inflow.top -= p.top;
        } else {
            inflow.bottom += p.bottom;
        }
        overflow.add(inflow);
    }
    // What can't be scrolled to.
    if left_reversed {
        overflow.right = overflow.right.min(padding_box.width);
    } else {
        overflow.left = overflow.left.max(0.0);
    }
    if top_reversed {
        overflow.bottom = overflow.bottom.min(padding_box.height);
    } else {
        overflow.top = overflow.top.max(0.0);
    }
    gfx::RectF::new(
        overflow.left,
        overflow.top,
        overflow.right - overflow.left,
        overflow.bottom - overflow.top,
    )
}

/// Where a scroll container's content starts: how far its scrollable
/// overflow reaches left and up past its padding box (Blink's
/// `ScrollableArea::ScrollOrigin`). Its scroll offset is from there
/// (`scrollLeft`, `scrollTop`: negative toward the start, from an origin
/// at the end); the compositor's position, from the overflow's left and
/// top, is the offset and the origin. None but on an axis whose scroll
/// origin is at the end.
pub fn scroll_origin(fragment: &BoxFragment) -> PointF {
    let (left_reversed, top_reversed) = reversed_axes(&fragment.style);
    if !left_reversed && !top_reversed {
        return PointF::new(0.0, 0.0);
    }
    let overflow = scrollable_overflow(fragment);
    PointF::new(-overflow.x, -overflow.y)
}

/// Grows `reach` (from some origin) to include `fragment`'s border box at
/// `origin`, and its lines and descendants unless it clips them: what the
/// fragment was made with ([`BoxFragment::reach`]), so asking doesn't walk
/// what is below it.
fn extend_overflow(fragment: &BoxFragment, origin: PointF, reach: &mut Reach) {
    #[cfg(debug_assertions)]
    assert_reach_as_walked(fragment);
    reach.add(fragment.reach.moved(origin));
}

/// Checks `fragment`'s [`BoxFragment::reach`] against a walk of everything
/// below it, each box and line from where the walk has come to: a box that
/// clips some of its contents starts over, for them to be cut by its own
/// coordinates, as they were. The two add the offsets up in a different
/// order, so they may differ by the rounding of the largest coordinate on
/// the way, and no more.
#[cfg(debug_assertions)]
fn assert_reach_as_walked(fragment: &BoxFragment) {
    fn add(part: Reach, reach: &mut Reach, largest: &mut f32) {
        for edge in [part.left, part.top, part.right, part.bottom] {
            *largest = largest.max(edge.abs());
        }
        reach.add(part);
    }
    fn walk(fragment: &BoxFragment, origin: PointF, reach: &mut Reach, largest: &mut f32) {
        if fragment.fixed_to_viewport {
            return;
        }
        if fragment.size.width > 0.0 || fragment.size.height > 0.0 {
            add(Reach::of(origin, fragment.size), reach, largest);
        }
        let style = &fragment.style;
        if Reach::keeps_contents(style) {
            return;
        }
        if clips_content(style) {
            let mut contents = Reach::NOWHERE;
            walk_contents(fragment, PointF::new(0.0, 0.0), &mut contents, largest);
            let (border, padding) = (fragment.border, fragment.padding);
            let shown = contents.clipped(fragment.size, style, border, padding);
            reach.add(shown.moved(origin));
        } else {
            walk_contents(fragment, origin, reach, largest);
        }
    }
    fn walk_contents(fragment: &BoxFragment, origin: PointF, reach: &mut Reach, largest: &mut f32) {
        for line in &fragment.lines {
            let at = PointF::new(origin.x + line.rect.x, origin.y + line.rect.y);
            add(Reach::of(at, line.rect.size()), reach, largest);
        }
        for child in &fragment.children {
            let offset = PointF::new(origin.x + child.offset.x, origin.y + child.offset.y);
            walk(&child.fragment, offset, reach, largest);
        }
    }
    let (mut walked, mut largest) = (Reach::NOWHERE, 1.0f32);
    walk(fragment, PointF::new(0.0, 0.0), &mut walked, &mut largest);
    let kept = fragment.reach;
    // Far more than the rounding of a deep tree's offsets, far less than
    // any box or line left out.
    let slack = largest * 1e-4;
    let same = |a: f32, b: f32| a == b || (a - b).abs() <= slack;
    assert!(
        same(kept.left, walked.left)
            && same(kept.top, walked.top)
            && same(kept.right, walked.right)
            && same(kept.bottom, walked.bottom),
        "a fragment's reach is what a walk of it finds: {kept:?}, {walked:?}"
    );
}

/// Border widths `widths` as taffy has them.
pub(crate) fn border_rect(widths: Sides<f32>) -> taffy::Rect<taffy::LengthPercentage> {
    taffy::Rect {
        top: taffy::LengthPercentage::length(widths.top),
        right: taffy::LengthPercentage::length(widths.right),
        bottom: taffy::LengthPercentage::length(widths.bottom),
        left: taffy::LengthPercentage::length(widths.left),
    }
}

/// `style`'s `float` and `clear` as taffy has them, in a containing block
/// with `direction`.
fn taffy_float(
    style: &ComputedStyle,
    direction: computed_style::Direction,
) -> (taffy::Float, taffy::Clear) {
    let float = match style.float.physical(direction) {
        Float::Left => taffy::Float::Left,
        Float::Right => taffy::Float::Right,
        Float::None | Float::InlineStart | Float::InlineEnd => taffy::Float::None,
    };
    let clear = match style.clear.physical(direction) {
        Clear::Left => taffy::Clear::Left,
        Clear::Right => taffy::Clear::Right,
        Clear::Both => taffy::Clear::Both,
        Clear::None | Clear::InlineStart | Clear::InlineEnd => taffy::Clear::None,
    };
    (float, clear)
}

/// See [`LayoutBox::block_item_style`].
fn block_item_style(
    style: &ComputedStyle,
    taffy_style: &taffy::Style,
) -> Option<Box<taffy::Style>> {
    if table::TablePart::of(style.display) != Some(table::TablePart::Table)
        || style.is_out_of_flow()
    {
        return None;
    }
    let mut taffy_style = taffy_style.clone();
    taffy_style.size.width = taffy::Dimension::auto();
    taffy_style.min_size.width = taffy::Dimension::auto();
    taffy_style.max_size.width = taffy::Dimension::auto();
    Some(Box::new(taffy_style))
}

/// What an item of `-webkit-box` `container` goes by instead of the flex
/// longhands (Blink's `ResolvedFlexGrow`, `ResolvedFlexShrink`,
/// `ShouldApplyAutoMinSize` and `FlexLayoutAlgorithm`'s flex base size):
/// `-webkit-box-flex` grows and shrinks it, the box's `-webkit-box-align`
/// aligns it whatever its `align-self`, a `min-width` or `min-height` of
/// `auto` is 0, and in a horizontal box an `auto` width is `fit-content`:
/// its text wraps in the box rather than run past it. (In a vertical one
/// that is its content's height anyway; `-webkit-box-ordinal-group` orders
/// it: `order_children`.)
fn webkit_box_item(
    style: &ComputedStyle,
    container: &ComputedStyle,
    taffy_style: &mut taffy::Style,
) {
    if container.rare.box_orient == computed_style::BoxOrient::Horizontal
        && style.box_data.width == Size::Auto
    {
        taffy_style.flex_basis = taffy::Dimension::fit_content();
    }
    let flex = style.rare.box_flex.max(0.0);
    taffy_style.flex_grow = flex;
    taffy_style.flex_shrink = flex;
    taffy_style.align_self = None;
    let zero = |min: &mut taffy::Dimension| {
        if min.is_auto() {
            *min = taffy::Dimension::length(0.0);
        }
    };
    zero(&mut taffy_style.min_size.width);
    zero(&mut taffy_style.min_size.height);
}

/// [`taffy_style`] for a box of `role`. The root element's box establishes
/// a block formatting context (CSS 2.2 §8.3.1: the root's margins don't
/// collapse), so `<body>`'s margin stays inside it, as in Chrome; paint
/// containment is how taffy says so (its other effect, on taffy's own
/// overflow, machopo doesn't read).
fn role_taffy_style(style: &ComputedStyle, role: BoxRole, calcs: &CalcValues) -> taffy::Style {
    let mut taffy_style = taffy_style(style, calcs);
    if role == BoxRole::RootElement {
        taffy_style.contain = taffy::Contain::PAINT;
    }
    taffy_style
}

/// [`role_taffy_style`] for a button: a flow root (paint containment, as
/// the root element's), and in a block (not `in_flex_or_grid`) an `auto`
/// width is fit-content, as for a float (Blink's
/// `LayoutBox::AutoWidthShouldFitContent`). Out of flow it is sized as any
/// box: taffy's absolute layout takes fit-content as `auto`, the insets'
/// width.
fn button_taffy_style(
    style: &ComputedStyle,
    role: BoxRole,
    in_flex_or_grid: bool,
    calcs: &CalcValues,
) -> taffy::Style {
    let mut taffy_style = role_taffy_style(style, role, calcs);
    taffy_style.contain = taffy::Contain::PAINT;
    if !in_flex_or_grid && style.box_data.width == Size::Auto {
        taffy_style.size.width = taffy::Dimension::fit_content();
    }
    taffy_style
}

fn taffy_style(style: &ComputedStyle, calcs: &CalcValues) -> taffy::Style {
    use taffy::{Dimension, LengthPercentageAuto as Lpa};

    let lp = |v: &LengthPercentage| match v {
        LengthPercentage::Px(px) => taffy::LengthPercentage::length(*px),
        LengthPercentage::Percent(p) => taffy::LengthPercentage::percent(*p / 100.0),
        LengthPercentage::Calc {
            px,
            percent,
            non_negative,
        } => taffy::LengthPercentage::calc(calcs.handle(*px, *percent, *non_negative)),
        LengthPercentage::Expr(expr) => taffy::LengthPercentage::calc(calcs.handle_expr(expr)),
    };
    let lpa = |v: &LengthPercentageOrAuto| match v {
        LengthPercentageOrAuto::Auto => Lpa::auto(),
        LengthPercentageOrAuto::LengthPercentage(v) => lp(v).into(),
    };
    let fit_content_limit = |v: &LengthPercentage| match v {
        LengthPercentage::Px(px) => Dimension::fit_content_px(*px),
        LengthPercentage::Percent(p) => Dimension::fit_content_percent(*p / 100.0),
        LengthPercentage::Calc {
            px,
            percent,
            non_negative,
        } => Dimension::fit_content_calc(calcs.handle(*px, *percent, *non_negative)),
        LengthPercentage::Expr(expr) => Dimension::fit_content_calc(calcs.handle_expr(expr)),
    };
    let sized = |v: &Size| match v {
        Size::Auto => Dimension::auto(),
        Size::Px(px) => Dimension::length(*px),
        Size::Percent(percent) => Dimension::percent(*percent / 100.0),
        Size::Calc {
            px,
            percent,
            non_negative,
        } => Dimension::calc(calcs.handle(*px, *percent, *non_negative)),
        Size::Expr(expr) => Dimension::calc(calcs.handle_expr(expr)),
        Size::MinContent => Dimension::min_content(),
        Size::MaxContent => Dimension::max_content(),
        Size::FitContent => Dimension::fit_content(),
        Size::FitContentLimit(v) => fit_content_limit(v),
        Size::Stretch => Dimension::stretch(),
    };
    // taffy spells `none` as `auto` here.
    let max = |v: &MaxSize| match v {
        MaxSize::None => Dimension::auto(),
        MaxSize::Px(px) => Dimension::length(*px),
        MaxSize::Percent(percent) => Dimension::percent(*percent / 100.0),
        MaxSize::Calc {
            px,
            percent,
            non_negative,
        } => Dimension::calc(calcs.handle(*px, *percent, *non_negative)),
        MaxSize::Expr(expr) => Dimension::calc(calcs.handle_expr(expr)),
        MaxSize::MinContent => Dimension::min_content(),
        MaxSize::MaxContent => Dimension::max_content(),
        MaxSize::FitContent => Dimension::fit_content(),
        MaxSize::FitContentLimit(v) => fit_content_limit(v),
        MaxSize::Stretch => Dimension::stretch(),
    };
    let direction = taffy_direction(style);
    let rtl = direction == taffy::Direction::Rtl;
    let safety = |v: OverflowAlignment| match v {
        OverflowAlignment::Default => taffy::AlignmentSafety::Default,
        OverflowAlignment::Unsafe => taffy::AlignmentSafety::Unsafe,
        OverflowAlignment::Safe => taffy::AlignmentSafety::Safe,
    };
    // `left` and `right` are the container's start and end along its inline
    // axis; along a column flex container's main axis both are `start`
    // (css-align 3 § 4.1).
    let column = matches!(style.display, Display::Flex | Display::InlineFlex)
        && matches!(
            style.flex.flex_direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
    let content_alignment = |v: ContentAlignment| {
        use taffy::AlignContent as A;
        let position = match v.position {
            ContentPosition::Normal => A::NORMAL,
            ContentPosition::Start => A::START,
            ContentPosition::End => A::END,
            ContentPosition::FlexStart | ContentPosition::FlowStart => A::FLEX_START,
            ContentPosition::FlexEnd | ContentPosition::FlowEnd => A::FLEX_END,
            ContentPosition::Center => A::CENTER,
            ContentPosition::Left | ContentPosition::Right if column => A::START,
            ContentPosition::Left if rtl => A::END,
            ContentPosition::Left => A::START,
            ContentPosition::Right if rtl => A::START,
            ContentPosition::Right => A::END,
            ContentPosition::Stretch => A::STRETCH,
            ContentPosition::SpaceBetween => A::SPACE_BETWEEN,
            ContentPosition::SpaceAround => A::SPACE_AROUND,
            ContentPosition::SpaceEvenly => A::SPACE_EVENLY,
        };
        position.with_safety(safety(v.overflow))
    };
    // In a block container what overflows starts at the start, unless
    // `unsafe` (css-align 3 § 5.1.1; Blink's `ComputeContentAlignment`),
    // where a flex or grid container's goes both ways, as taffy has it.
    let mut align_content = style.flex.align_content;
    if !style.display.is_flexible_or_grid() && align_content.overflow == OverflowAlignment::Default
    {
        align_content.overflow = OverflowAlignment::Safe;
    }
    // `left` and `right` are the start and end of the box whose style this
    // is, in its direction: the container's own for its `justify-items`,
    // the item's (`self-start`, `self-end`) for a `justify-self`, as its
    // style doesn't know its container's.
    let item_alignment = |v: ItemAlignment, start: taffy::AlignItems, end: taffy::AlignItems| {
        use taffy::AlignItems as A;
        let position = match v.position {
            ItemPosition::Normal => A::NORMAL,
            ItemPosition::Stretch => A::STRETCH,
            ItemPosition::Start => A::START,
            ItemPosition::End => A::END,
            ItemPosition::SelfStart => A::SELF_START,
            ItemPosition::SelfEnd => A::SELF_END,
            ItemPosition::FlexStart | ItemPosition::FlowStart => A::FLEX_START,
            ItemPosition::FlexEnd | ItemPosition::FlowEnd => A::FLEX_END,
            ItemPosition::Center => A::CENTER,
            ItemPosition::Left => {
                if rtl {
                    end
                } else {
                    start
                }
            }
            ItemPosition::Right => {
                if rtl {
                    start
                } else {
                    end
                }
            }
            ItemPosition::Baseline => A::BASELINE,
        };
        position.with_safety(safety(v.overflow))
    };
    let items_alignment = |v| item_alignment(v, taffy::AlignItems::START, taffy::AlignItems::END);
    let self_alignment = |v| {
        item_alignment(
            v,
            taffy::AlignItems::SELF_START,
            taffy::AlignItems::SELF_END,
        )
    };
    let (float, clear) = taffy_float(style, style.rare_inherited.direction);
    let mut taffy_style = taffy::Style {
        direction,
        display: match style.display {
            Display::Flex | Display::InlineFlex | Display::WebkitBox | Display::WebkitInlineBox => {
                taffy::Display::Flex
            }
            Display::Grid | Display::InlineGrid => taffy::Display::Grid,
            _ => taffy::Display::Block,
        },
        grid_template_columns: style
            .rare
            .grid_template_columns
            .tracks
            .iter()
            .map(|track| grid_track(track, calcs))
            .collect(),
        grid_template_rows: style
            .rare
            .grid_template_rows
            .tracks
            .iter()
            .map(|track| grid_track(track, calcs))
            .collect(),
        grid_template_column_names: template_line_names(&style.rare.grid_template_columns),
        grid_template_row_names: template_line_names(&style.rare.grid_template_rows),
        grid_template_areas: style
            .rare
            .grid_template_areas
            .as_deref()
            .map(template_areas),
        grid_auto_columns: style
            .rare
            .grid_auto_columns
            .iter()
            .map(|size| track_size(size, calcs))
            .collect(),
        grid_auto_rows: style
            .rare
            .grid_auto_rows
            .iter()
            .map(|size| track_size(size, calcs))
            .collect(),
        grid_auto_flow: match style.rare.grid_auto_flow {
            GridAutoFlow::Row => taffy::GridAutoFlow::Row,
            GridAutoFlow::Column => taffy::GridAutoFlow::Column,
            GridAutoFlow::RowDense => taffy::GridAutoFlow::RowDense,
            GridAutoFlow::ColumnDense => taffy::GridAutoFlow::ColumnDense,
        },
        grid_row: taffy::Line {
            start: grid_line(&style.rare.grid_row_start),
            end: grid_line(&style.rare.grid_row_end),
        },
        grid_column: taffy::Line {
            start: grid_line(&style.rare.grid_column_start),
            end: grid_line(&style.rare.grid_column_end),
        },
        justify_items: items_alignment(style.flex.justify_items),
        justify_self: style.flex.justify_self.map(self_alignment),
        flex_direction: match style.flex.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
            FlexDirection::Column => taffy::FlexDirection::Column,
            FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
        },
        flex_wrap: match style.flex.flex_wrap {
            FlexWrap::Nowrap => taffy::FlexWrap::NoWrap,
            FlexWrap::Wrap => taffy::FlexWrap::Wrap,
            FlexWrap::WrapReverse => taffy::FlexWrap::WrapReverse,
        },
        flex_grow: style.flex.flex_grow,
        flex_shrink: style.flex.flex_shrink,
        flex_basis: match &style.flex.flex_basis {
            FlexBasis::Content => Dimension::content(),
            FlexBasis::Size(size) => sized(size),
        },
        justify_content: content_alignment(style.flex.justify_content),
        align_content: content_alignment(align_content),
        align_items: items_alignment(style.flex.align_items),
        align_self: style.flex.align_self.map(self_alignment),
        gap: taffy::Size {
            width: lp(&style.flex.column_gap),
            height: lp(&style.flex.row_gap),
        },
        box_sizing: match style.box_data.box_sizing {
            BoxSizing::ContentBox => taffy::BoxSizing::ContentBox,
            BoxSizing::BorderBox => taffy::BoxSizing::BorderBox,
        },
        // Internal table boxes (rows, row groups, columns, column groups,
        // cells) ignore `aspect-ratio` (css-sizing 4 §4.1).
        aspect_ratio: if matches!(
            table::TablePart::of(style.display),
            Some(part) if part != table::TablePart::Table && part != table::TablePart::Caption
        ) {
            None
        } else {
            style.rare.aspect_ratio.layout_ratio()
        },
        aspect_ratio_uses_content_box: style.rare.aspect_ratio.uses_content_box(),
        size: taffy::Size {
            width: sized(&style.box_data.width),
            height: sized(&style.box_data.height),
        },
        min_size: taffy::Size {
            width: sized(&style.box_data.min_width),
            height: sized(&style.box_data.min_height),
        },
        max_size: taffy::Size {
            width: max(&style.box_data.max_width),
            height: max(&style.box_data.max_height),
        },
        margin: taffy::Rect {
            top: lpa(&style.surround.margin.top),
            right: lpa(&style.surround.margin.right),
            bottom: lpa(&style.surround.margin.bottom),
            left: lpa(&style.surround.margin.left),
        },
        // An out-of-flow box goes up to its containing block, which taffy
        // lays it out against; a static one's inset is ignored. A sticky
        // one is laid out where the flow puts it, unmoved: its inset
        // moves it as its scrollport scrolls, after layout.
        position: match style.position {
            Position::Static => taffy::Position::Static,
            Position::Relative | Position::Sticky => taffy::Position::Relative,
            Position::Absolute => taffy::Position::Absolute,
            Position::Fixed => taffy::Position::Fixed,
        },
        inset: if style.position == Position::Sticky {
            taffy::Rect::auto()
        } else {
            taffy::Rect {
                top: lpa(&style.surround.inset.top),
                right: lpa(&style.surround.inset.right),
                bottom: lpa(&style.surround.inset.bottom),
                left: lpa(&style.surround.inset.left),
            }
        },
        // Read by taffy's block layout only: a flex or grid item doesn't
        // float.
        float,
        clear,
        padding: taffy::Rect {
            top: lp(&style.surround.padding.top),
            right: lp(&style.surround.padding.right),
            bottom: lp(&style.surround.padding.bottom),
            left: lp(&style.surround.padding.left),
        },
        overflow: taffy_overflow(style),
        border: border_rect(style.border.width),
        ..taffy::Style::DEFAULT
    };
    // A `-webkit-box` is a flex container that goes by its own longhands
    // (Blink's `FlexLayoutAlgorithm` for `IsDeprecatedFlexbox`): on one
    // line, in the direction of `-webkit-box-orient` and
    // `-webkit-box-direction`, packed as `-webkit-box-pack` says, with every
    // item aligned as `-webkit-box-align` says (`webkit_box_item`).
    if style.display.is_webkit_box() {
        use computed_style::{BoxAlign, BoxDirection, BoxOrient, BoxPack};
        let rare = &style.rare;
        taffy_style.flex_direction = match (rare.box_orient, rare.box_direction) {
            (BoxOrient::Horizontal, BoxDirection::Normal) => taffy::FlexDirection::Row,
            (BoxOrient::Horizontal, BoxDirection::Reverse) => taffy::FlexDirection::RowReverse,
            (BoxOrient::Vertical, BoxDirection::Normal) => taffy::FlexDirection::Column,
            (BoxOrient::Vertical, BoxDirection::Reverse) => taffy::FlexDirection::ColumnReverse,
        };
        taffy_style.flex_wrap = taffy::FlexWrap::NoWrap;
        taffy_style.justify_content = match rare.box_pack {
            BoxPack::Start => taffy::JustifyContent::FLEX_START,
            BoxPack::Center => taffy::JustifyContent::CENTER,
            BoxPack::End => taffy::JustifyContent::FLEX_END,
            BoxPack::Justify => taffy::JustifyContent::SPACE_BETWEEN,
        };
        taffy_style.align_items = match rare.box_align {
            BoxAlign::Stretch => taffy::AlignItems::STRETCH,
            BoxAlign::Start => taffy::AlignItems::FLEX_START,
            BoxAlign::Center => taffy::AlignItems::CENTER,
            BoxAlign::End => taffy::AlignItems::FLEX_END,
            BoxAlign::Baseline => taffy::AlignItems::BASELINE,
        };
    }
    // A `flow-root` or eligible size query container establishes an
    // independent formatting context: paint containment is how taffy says so,
    // as for the root element's box (without implying `Contain::LAYOUT` so
    // abspos/fixedpos, baselines, and scrollable overflow propagate per
    // CSSWG #10544).
    let contain = applied_containment(style);
    if style.display == Display::FlowRoot
        || (style.rare.container_type.is_size_container()
            && contain.contains(computed_style::Contain::INLINE_SIZE))
    {
        taffy_style.contain = taffy::Contain::PAINT;
    }
    // Layout and paint containment: an independent formatting context,
    // and with layout containment no baseline (size containment is
    // `BoxTree::lay_out_box`'s; taffy hasn't it).
    if contain.contains(computed_style::Contain::LAYOUT) {
        taffy_style.contain = taffy_style.contain.union(taffy::Contain::LAYOUT);
    }
    if contain.contains(computed_style::Contain::PAINT) {
        taffy_style.contain = taffy_style.contain.union(taffy::Contain::PAINT);
    }
    // taffy's block layout neither stretches a table nor puts it in its
    // block formatting context: the table works its width out, no smaller
    // than its content. Nor does taffy size an out-of-flow table by its
    // own sizes, which would be final there: the table works them out. (A
    // flex or grid item's are its basis and the like, as taffy has them.)
    // (Its parts but its captions have no margins, nor its rows and row
    // groups padding: the table places them, never taffy.) A cell is as
    // tall as its content, whatever its `max-height` (Blink's).
    match table::TablePart::of(style.display) {
        Some(table::TablePart::Table) => {
            taffy_style.item_is_table = true;
            // Collapsed borders: a table has no padding (css-tables 3).
            if style.rare_inherited.border_collapse == BorderCollapse::Collapse {
                taffy_style.padding = taffy::Rect::zero();
            }
            if style.is_out_of_flow() {
                taffy_style.size = taffy::Size::auto();
                taffy_style.min_size = taffy::Size::auto();
                taffy_style.max_size = taffy::Size::auto();
            }
        }
        Some(table::TablePart::Cell) => {
            taffy_style.max_size.height = taffy::Dimension::auto();
        }
        _ => {}
    }
    taffy_style
}

/// An inline formatting context's atomic inlines and floats, as the box
/// tree lays them out, its floats placed in the block formatting context
/// `ctx` (Blink's `ExclusionSpace`, which `LineBreaker::HandleFloat`
/// positions them in): from the border box of the box it is for, its
/// content box `inset` into it.
struct InlineChildren<'t, 'c, 'b, D: LayoutDriver> {
    tree: &'t mut D,
    ctx: &'c mut BlockContext<'b>,
    inset: taffy::Rect<f32>,
}

impl<'t, 'c, 'b, D: LayoutDriver> InlineChildren<'t, 'c, 'b, D> {
    fn new(tree: &'t mut D, ctx: &'c mut BlockContext<'b>, inset: taffy::Rect<f32>) -> Self {
        // A float's containing block is the content box.
        ctx.apply_content_box_inset(taffy::FloatInsets::new(inset.left, inset.right));
        Self { tree, ctx, inset }
    }
}

impl<D: LayoutDriver> AtomicInlines for InlineChildren<'_, '_, '_, D> {
    fn count_line_break(&mut self) {
        self.tree.count_line_break();
    }

    fn count_content_widths(&mut self) {
        self.tree.count_content_widths();
    }

    fn count_line_broken_again(&mut self) {
        self.tree.count_line_broken_again();
    }

    fn lay_out_in(
        &mut self,
        id: taffy::NodeId,
        space: AvailableSpace,
        height: Option<f32>,
        run_mode: RunMode,
    ) -> AtomicLayout {
        self.tree.lay_out_in(id, space, height, run_mode)
    }

    fn width(&mut self, id: taffy::NodeId, space: AvailableSpace, height: Option<f32>) -> f32 {
        self.tree.width(id, space, height)
    }

    fn float_widths(
        &mut self,
        floats: &[taffy::NodeId],
        space: AvailableSpace,
        height: Option<f32>,
    ) -> f32 {
        self.tree.float_widths(floats, space, height)
    }

    fn places_floats(&self) -> bool {
        true
    }

    fn place_float(&mut self, id: taffy::NodeId, size: SizeF, top: f32) -> PointF {
        let style = &self.tree.tree().boxes[usize::from(id)].taffy_style;
        let direction = style.float.float_direction().expect("a float's box floats");
        let at = self.ctx.place_floated_box(
            u64::from(id),
            taffy::Size {
                width: size.width,
                height: size.height,
            },
            self.inset.top + top,
            direction,
            style.clear,
            false,
        );
        PointF::new(at.x - self.inset.left, at.y - self.inset.top)
    }

    fn float_bands(&self) -> FloatBands {
        float_bands(self.ctx, self.inset)
    }
}

/// The width an atomic inline is measured in: the room it has, or the
/// intrinsic size its `width` names (`min-content`, `max-content`,
/// `fit-content(<lp>)`; as taffy's block layout sizes a float, and Blink's
/// `ComputeInlineSizeFromKeyword`). `fit-content` is the room, as `auto`
/// is: the shrink-to-fit width.
fn keyword_space(style: &ComputedStyle, space: AvailableSpace) -> AvailableSpace {
    match &style.box_data.width {
        Size::MinContent => AvailableSpace::MinContent,
        Size::MaxContent => AvailableSpace::MaxContent,
        Size::FitContentLimit(v) => match (v.px(), space) {
            (Some(px), _) => AvailableSpace::Definite(px),
            (None, AvailableSpace::Definite(room)) => AvailableSpace::Definite(v.resolve(room)),
            (None, _) => space,
        },
        _ => space,
    }
}

/// Resolves a sizing keyword on an atomic inline's `min-width` or `max-width`
/// (which has no enclosing taffy parent to resolve keyword bounds for it).
fn atomic_keyword_width_bound<D: LayoutDriver>(
    tree: &mut D,
    id: taffy::NodeId,
    bound: taffy::Dimension,
    stretch_width: Option<f32>,
    parent_width: Option<f32>,
    parent_height: Option<f32>,
) -> Option<f32> {
    use taffy::ExpandedDimension;
    let available = match bound.expand() {
        ExpandedDimension::MinContent => AvailableSpace::MinContent,
        ExpandedDimension::MaxContent => AvailableSpace::MaxContent,
        ExpandedDimension::FitContent => AvailableSpace::Definite(stretch_width?),
        ExpandedDimension::FitContentPx(px) => AvailableSpace::Definite(px),
        ExpandedDimension::FitContentPercent(p) => AvailableSpace::Definite(parent_width? * p),
        ExpandedDimension::FitContentCalc(h) => {
            AvailableSpace::Definite(tree.resolve_calc_value(h, parent_width?))
        }
        ExpandedDimension::Stretch => return stretch_width,
        _ => return None,
    };
    Some(
        tree.compute_child_layout(
            id,
            LayoutInput {
                known_dimensions: taffy::Size::NONE,
                known_dimensions_are_definite: taffy::Size {
                    width: true,
                    height: true,
                },
                parent_size: taffy::Size {
                    width: parent_width,
                    height: parent_height,
                },
                available_space: taffy::Size {
                    width: available,
                    height: AvailableSpace::MaxContent,
                },
                sizing_mode: SizingMode::ContentSize,
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                vertical_margins_are_collapsible: taffy::Line::FALSE,
            },
        )
        .size
        .width,
    )
}

macro_rules! impl_layout_driver_traits {
    ($ty:ty) => {
        impl AtomicInlines for $ty {
            fn count_line_break(&mut self) {
                let update = &mut self.tree_mut().last_layout;
                update.lines_broken = update.lines_broken.wrapping_add(1);
            }

            fn count_content_widths(&mut self) {
                let update = &mut self.tree_mut().last_layout;
                update.content_widths_measured = update.content_widths_measured.wrapping_add(1);
            }

            fn count_line_broken_again(&mut self) {
                let update = &mut self.tree_mut().last_layout;
                update.lines_broken_again_beside_floats =
                    update.lines_broken_again_beside_floats.wrapping_add(1);
            }

            fn float_widths(
                &mut self,
                floats: &[taffy::NodeId],
                space: AvailableSpace,
                height: Option<f32>,
            ) -> f32 {
                let mut widths = FloatIntrinsicWidthCalculator::new(space);
                for &float in floats {
                    let width = self.width(float, space, height);
                    let style = &self.tree().boxes[usize::from(float)].taffy_style;
                    if let Some(direction) = style.float.float_direction() {
                        widths.add_float(width, direction, style.clear);
                    }
                }
                widths.result()
            }

            fn width(
                &mut self,
                id: taffy::NodeId,
                space: AvailableSpace,
                height: Option<f32>,
            ) -> f32 {
                let index = usize::from(id);
                let style = self.tree().boxes[index].style.clone();
                let edge = Edge::of(&style, 0.0);
                let margins = edge.margin.left + edge.margin.right;
                let b = &self.tree().boxes[index];
                let sizing = b
                    .replaced
                    .as_ref()
                    .or(b.control.as_ref().and_then(|c| c.sizing.as_ref()));
                if let Some(replaced) = sizing {
                    let percent_base = b.percent_base(space, None);
                    return edge
                        .outset(replaced.content_size(&style, percent_base, height), true)
                        .width;
                }
                let output = self.compute_child_layout(
                    id,
                    LayoutInput {
                        known_dimensions: taffy::Size::NONE,
                        known_dimensions_are_definite: taffy::Size {
                            width: true,
                            height: true,
                        },
                        parent_size: taffy::Size {
                            width: None,
                            height,
                        },
                        available_space: taffy::Size {
                            width: keyword_space(&style, space),
                            height: AvailableSpace::MaxContent,
                        },
                        sizing_mode: SizingMode::InherentSize,
                        run_mode: RunMode::ComputeSize,
                        axis: RequestedAxis::Horizontal,
                        vertical_margins_are_collapsible: taffy::Line::FALSE,
                    },
                );
                let mut measured_width = output.size.width;
                let taffy_min = self.tree().boxes[index].taffy_style.min_size.width;
                let taffy_max = self.tree().boxes[index].taffy_style.max_size.width;
                if taffy_min.is_sizing_keyword() || taffy_max.is_sizing_keyword() {
                    let pb = edge.padding.left
                        + edge.padding.right
                        + edge.border.left
                        + edge.border.right;
                    let adj = if style.box_data.box_sizing == BoxSizing::ContentBox {
                        pb
                    } else {
                        0.0
                    };
                    let min_w = atomic_keyword_width_bound(self, id, taffy_min, None, None, height)
                        .or_else(|| {
                            taffy_min
                                .maybe_resolve(None, |h, b| self.resolve_calc_value(h, b))
                                .map(|w| w + adj)
                        });
                    let max_w = atomic_keyword_width_bound(self, id, taffy_max, None, None, height)
                        .or_else(|| {
                            taffy_max
                                .maybe_resolve(None, |h, b| self.resolve_calc_value(h, b))
                                .map(|w| w + adj)
                        });
                    measured_width = measured_width.maybe_clamp(min_w, max_w).max(pb);
                }
                measured_width + margins
            }

            fn lay_out_in(
                &mut self,
                id: taffy::NodeId,
                space: AvailableSpace,
                height: Option<f32>,
                run_mode: RunMode,
            ) -> AtomicLayout {
                let perform = run_mode == RunMode::PerformLayout;
                let index = usize::from(id);
                let width = match space {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                };
                let style = self.tree().boxes[index].style.clone();
                let edge = Edge::of(&style, width.unwrap_or(0.0));
                let m = edge.margin;
                let with_margin = |border_box: SizeF| {
                    SizeF::new(
                        border_box.width + m.left + m.right,
                        border_box.height + m.top + m.bottom,
                    )
                };
                if perform {
                    self.tree_mut().boxes[index].oof_candidates = OofCandidates::NONE;
                }
                if let Some(replaced) = &self.tree().boxes[index].replaced {
                    let content = if replaced.fills_block() {
                        SizeF::new(width.unwrap_or(0.0), height.unwrap_or(0.0))
                    } else {
                        replaced.content_size(&style, width, height)
                    };
                    let baseline = replaced.baseline();
                    let border_box = edge.outset(content, false);
                    if perform {
                        self.tree_mut().set_atomic_layout(index, border_box, &edge);
                    }
                    if perform && !self.tree().boxes[index].children.is_empty() {
                        let size = taffy::Size {
                            width: border_box.width,
                            height: border_box.height,
                        };
                        self.lay_out_in_replaced(id, size);
                    }
                    return AtomicLayout {
                        margin_box: with_margin(border_box),
                        // A symbol's box has no margin, border or padding.
                        baseline,
                    };
                }
                let margins = m.left + m.right;
                let stretch_width = width.map(|room| (room - margins).max(0.0));
                let input = |known_width, run_mode, axis| LayoutInput {
                    known_dimensions: taffy::Size {
                        width: known_width,
                        height: None,
                    },
                    known_dimensions_are_definite: taffy::Size {
                        width: true,
                        height: true,
                    },
                    parent_size: taffy::Size { width, height },
                    available_space: taffy::Size {
                        width: match style.box_data.width {
                            Size::FitContentLimit(_) => keyword_space(&style, space),
                            _ => match keyword_space(&style, space) {
                                AvailableSpace::Definite(room) => {
                                    AvailableSpace::Definite((room - margins).max(0.0))
                                }
                                intrinsic => intrinsic,
                            },
                        },
                        height: AvailableSpace::MaxContent,
                    },
                    sizing_mode: SizingMode::InherentSize,
                    run_mode,
                    axis,
                    vertical_margins_are_collapsible: taffy::Line::FALSE,
                };
                let is_table = table::TablePart::of(style.display) == Some(table::TablePart::Table);
                let base_width = if style.box_data.width == Size::Stretch && !is_table {
                    stretch_width.unwrap_or_else(|| {
                        self.compute_child_layout(
                            id,
                            input(None, RunMode::ComputeSize, RequestedAxis::Horizontal),
                        )
                        .size
                        .width
                    })
                } else {
                    self.compute_child_layout(
                        id,
                        input(None, RunMode::ComputeSize, RequestedAxis::Horizontal),
                    )
                    .size
                    .width
                };
                let taffy_min = self.tree().boxes[index].taffy_style.min_size.width;
                let taffy_max = self.tree().boxes[index].taffy_style.max_size.width;
                let final_width = if !is_table
                    && (style.box_data.width == Size::Stretch
                        || taffy_min.is_sizing_keyword()
                        || taffy_max.is_sizing_keyword())
                {
                    let pb = edge.padding.left
                        + edge.padding.right
                        + edge.border.left
                        + edge.border.right;
                    let adj = if style.box_data.box_sizing == BoxSizing::ContentBox {
                        pb
                    } else {
                        0.0
                    };
                    let min_w = atomic_keyword_width_bound(
                        self,
                        id,
                        taffy_min,
                        stretch_width,
                        width,
                        height,
                    )
                    .or_else(|| {
                        taffy_min
                            .maybe_resolve(width, |h, b| self.resolve_calc_value(h, b))
                            .map(|w| w + adj)
                    });
                    let max_w = atomic_keyword_width_bound(
                        self,
                        id,
                        taffy_max,
                        stretch_width,
                        width,
                        height,
                    )
                    .or_else(|| {
                        taffy_max
                            .maybe_resolve(width, |h, b| self.resolve_calc_value(h, b))
                            .map(|w| w + adj)
                    });
                    base_width.maybe_clamp(min_w, max_w).max(pb)
                } else {
                    base_width
                };
                let mut output = self.compute_child_layout(
                    id,
                    input(Some(final_width), run_mode, RequestedAxis::Both),
                );
                let border_box = SizeF::new(output.size.width, output.size.height);
                if !perform {
                    return AtomicLayout {
                        margin_box: with_margin(border_box),
                        baseline: None,
                    };
                }
                self.tree_mut().boxes[index].oof_candidates = output.oof_candidates.take();
                self.tree_mut().set_atomic_layout(index, border_box, &edge);
                let button = self.tree().boxes[index].button;
                // A fieldset's, by how its contents are laid out.
                let holder = self.tree().content_holder(index);
                let flexible = self.tree().boxes[holder]
                    .style
                    .display
                    .is_flexible_or_grid();
                let baseline = if let Some(control) = &self.tree().boxes[index].control {
                    control.baseline(border_box, &edge)
                } else if flexible
                    || table::TablePart::of(style.display) == Some(table::TablePart::Table)
                {
                    output.baselines.first
                } else if button {
                    // Without a line, or one that layout containment
                    // keeps to itself, it stands on its content box's
                    // bottom edge (Blink's `LayoutButton`).
                    let contained =
                        applied_containment(&style).contains(computed_style::Contain::LAYOUT);
                    (!contained)
                        .then(|| self.tree().last_baseline(index))
                        .flatten()
                        .or(Some(
                            border_box.height - edge.border.bottom - edge.padding.bottom,
                        ))
                } else if style.is_scroll_container()
                    || applied_containment(&style).contains(computed_style::Contain::LAYOUT)
                {
                    None
                } else {
                    self.tree().last_baseline(index)
                };
                let baseline =
                    self.tree().boxes[index].keep_baseline_within(baseline, border_box.height);
                AtomicLayout {
                    margin_box: with_margin(border_box),
                    baseline: baseline.map(|baseline| m.top + baseline),
                }
            }
        }

        impl TraversePartialTree for $ty {
            type ChildIter<'a>
                = std::iter::Copied<std::slice::Iter<'a, taffy::NodeId>>
            where
                Self: 'a;

            #[inline]
            fn child_ids(&self, parent: taffy::NodeId) -> Self::ChildIter<'_> {
                self.tree()
                    .layout_children(usize::from(parent))
                    .iter()
                    .copied()
            }

            #[inline]
            fn child_count(&self, parent: taffy::NodeId) -> usize {
                self.tree().layout_children(usize::from(parent)).len()
            }

            #[inline]
            fn get_child_id(&self, parent: taffy::NodeId, index: usize) -> taffy::NodeId {
                self.tree().layout_children(usize::from(parent))[index]
            }
        }

        impl LayoutPartialTree for $ty {
            type CoreContainerStyle<'a>
                = ContainerStyle<'a>
            where
                Self: 'a;
            type CustomIdent = String;

            #[inline]
            fn get_core_container_style(&self, id: taffy::NodeId) -> ContainerStyle<'_> {
                let boxes = &self.tree().boxes;
                let b = &boxes[usize::from(id)];
                // A fieldset's contents are contained in their own box, with
                // which they scroll, if the fieldset is what contains them.
                let container = match b.parent {
                    Some(fieldset) if matches!(b.role, BoxRole::FieldsetContent(_)) => {
                        &boxes[fieldset]
                    }
                    _ => b,
                };
                let root = container.role == BoxRole::RootElement;
                ContainerStyle {
                    style: &b.taffy_style,
                    contains_out_of_flow: contains_out_of_flow(&container.style, root),
                    contains_absolute: contains_absolute(&container.style, root),
                }
            }

            #[inline]
            fn set_unrounded_layout(&mut self, id: taffy::NodeId, layout: &Layout) {
                self.tree_mut().boxes[usize::from(id)].layout = *layout;
            }

            #[inline]
            fn resolve_calc_value(&self, handle: taffy::CalcHandle, basis: f32) -> f32 {
                self.tree().calcs.resolve(handle, basis)
            }

            #[inline]
            fn compute_child_layout(
                &mut self,
                id: taffy::NodeId,
                inputs: LayoutInput,
            ) -> LayoutOutput {
                self.compute_box(id, inputs, None)
            }
        }

        impl CacheTree for $ty {
            #[inline]
            fn cache_get(&self, id: taffy::NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
                self.tree().cached(usize::from(id), input)
            }

            #[inline]
            fn cache_store(
                &mut self,
                id: taffy::NodeId,
                input: &LayoutInput,
                output: LayoutOutput,
            ) {
                self.tree_mut().cache(usize::from(id), input, output);
            }

            #[inline]
            fn cache_clear(&mut self, id: taffy::NodeId) {
                self.tree_mut().boxes[usize::from(id)].clear_cache();
            }
        }

        impl LayoutBlockContainer for $ty {
            type BlockContainerStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;
            type BlockItemStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;

            #[inline]
            fn get_block_container_style(&self, id: taffy::NodeId) -> &taffy::Style {
                &self.tree().boxes[usize::from(id)].taffy_style
            }

            #[inline]
            fn get_block_child_style(&self, id: taffy::NodeId) -> &taffy::Style {
                let tree = self.tree();
                let b = &tree.boxes[usize::from(id)];
                match &b.block_item_style {
                    Some(style) if tree.measuring_width => style,
                    _ => &b.taffy_style,
                }
            }

            #[inline]
            fn compute_block_child_layout(
                &mut self,
                id: taffy::NodeId,
                inputs: LayoutInput,
                block_ctx: Option<&mut BlockContext<'_>>,
            ) -> LayoutOutput {
                self.compute_box(id, inputs, block_ctx)
            }
        }

        impl LayoutGridContainer for $ty {
            type GridContainerStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;
            type GridItemStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;

            #[inline]
            fn get_grid_container_style(&self, id: taffy::NodeId) -> &taffy::Style {
                &self.tree().boxes[usize::from(id)].taffy_style
            }

            #[inline]
            fn get_grid_child_style(&self, id: taffy::NodeId) -> &taffy::Style {
                &self.tree().boxes[usize::from(id)].taffy_style
            }

            #[inline]
            fn set_detailed_grid_info(
                &mut self,
                id: taffy::NodeId,
                info: DetailedGridInfo<String>,
            ) {
                self.tree_mut().boxes[usize::from(id)].grid_info =
                    DetailedLayoutInfo::Grid(Box::new(info));
            }
        }

        impl LayoutContainingBlock for $ty {
            type OofItemStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;

            #[inline]
            fn get_oof_item_style(&self, id: taffy::NodeId) -> &taffy::Style {
                &self.tree().boxes[usize::from(id)].taffy_style
            }

            #[inline]
            fn clear_hoisted_children(&mut self, id: taffy::NodeId) {
                self.tree_mut().boxes[usize::from(id)].absolute.clear();
            }

            #[inline]
            fn add_hoisted_children(&mut self, id: taffy::NodeId, hoisted: &[taffy::NodeId]) {
                self.tree_mut().boxes[usize::from(id)]
                    .absolute
                    .extend_from_slice(hoisted);
            }

            #[inline]
            fn get_detailed_layout_info(&self, id: taffy::NodeId) -> &DetailedLayoutInfo<String> {
                &self.tree().boxes[usize::from(id)].grid_info
            }
        }

        impl LayoutFlexboxContainer for $ty {
            type FlexboxContainerStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;
            type FlexboxItemStyle<'a>
                = &'a taffy::Style
            where
                Self: 'a;

            #[inline]
            fn get_flexbox_container_style(&self, id: taffy::NodeId) -> &taffy::Style {
                &self.tree().boxes[usize::from(id)].taffy_style
            }

            #[inline]
            fn get_flexbox_child_style(&self, id: taffy::NodeId) -> &taffy::Style {
                &self.tree().boxes[usize::from(id)].taffy_style
            }
        }
    };
}

impl_layout_driver_traits!(BoxTree);
impl_layout_driver_traits!(LayoutRunner<'_, '_, '_>);

#[cfg(test)]
mod style_difference_tests {
    use super::*;

    fn diff_after(mutate: impl FnOnce(&mut ComputedStyle)) -> StyleDifference {
        let old = ComputedStyle::initial();
        let mut new = old.clone();
        mutate(&mut new);
        StyleDifference::between(&old, &new)
    }

    #[test]
    fn style_difference_classifies_reattach_paint_and_layout() {
        // Reattach triggers.
        assert_eq!(
            diff_after(|s| s.display = Display::Block),
            StyleDifference::Reattach
        );
        assert_eq!(
            diff_after(|s| s.position = Position::Absolute),
            StyleDifference::Reattach
        );
        assert_eq!(
            diff_after(|s| s.float = Float::Left),
            StyleDifference::Reattach
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().clip_path = computed_style::ClipPath::Url("clip".into())),
            StyleDifference::Reattach
        );

        // Paint-only inline fields and groups.
        assert_eq!(
            diff_after(
                |s| s.background_color = computed_style::StyleColor::Rgba(gfx::Color::rgb(1, 2, 3))
            ),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(9, 8, 7))),
            StyleDifference::Paint
        );
        assert_eq!(diff_after(|s| s.opacity = 0.5), StyleDifference::Paint);
        assert_eq!(
            diff_after(|s| s.text_decoration_line.underline = true),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_inherited_mut().text_decoration_skip_ink =
                computed_style::TextDecorationSkipInk::All),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.inside_blocking_wheel_event_handler = true),
            StyleDifference::Paint
        );
        assert_eq!(diff_after(|s| s.is_inert = true), StyleDifference::Paint);
        assert_eq!(
            diff_after(|s| s.unit_flags = computed_style::UnitFlags::VIEWPORT),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.explicit_inheritance = true),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.backgrounds_mut().background_clip =
                Arc::new([computed_style::BackgroundClip::Text])),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.box_data_mut().z_index = Some(5)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.box_data_mut().effective_z_index = Some(5)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.border_mut().style.top = computed_style::BorderStyle::Solid),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_inherited_mut().image_rendering =
                computed_style::ImageRendering::Pixelated),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.border_mut().color.left =
                computed_style::StyleColor::Rgba(gfx::Color::rgb(10, 20, 30))),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.effects_mut().transform =
                Arc::new([computed_style::TransformOperation::Rotate(1.0)])),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.set_translate(Some(computed_style::Translate {
                x: LengthPercentage::Px(10.0),
                y: LengthPercentage::Px(0.0),
                z: 0.0,
            }))),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.effects_mut().backface_visibility =
                computed_style::BackfaceVisibility::Hidden),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(
                |s| s.effects_mut().transform_style = computed_style::TransformStyle::Preserve3d
            ),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().perspective = Some(500.0)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().overflow_clip_margin.margin = 5.0),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().perspective_origin.x.offset = LengthPercentage::Px(20.0)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.effects_mut().transform_origin.x = LengthPercentage::Px(10.0)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.effects_mut().transform_box = computed_style::TransformBox::FillBox),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(
                |s| s.effects_mut().box_shadow = Arc::new([computed_style::BoxShadow {
                    inset: false,
                    x: 2.0,
                    y: 2.0,
                    blur: 0.0,
                    spread: 0.0,
                    color: computed_style::StyleColor::CurrentColor,
                }])
            ),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.font_mut().smoothing = computed_style::FontSmoothing::Antialiased),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_inherited_mut().user_select = computed_style::UserSelect::None),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().outline_width = 8.0),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().outline_style =
                computed_style::OutlineStyle::Line(computed_style::BorderStyle::Solid)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().outline_color =
                computed_style::StyleColor::Rgba(gfx::Color::rgb(5, 5, 5))),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().outline_offset = 4.0),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().border_radius.top_left.x = LengthPercentage::Px(6.0)),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().overflow_anchor = computed_style::OverflowAnchor::None),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.scroll_insets_mut().margin.top = 5.0),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.scroll_insets_mut().padding.top =
                LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(5.0))),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().overscroll_behavior_x =
                computed_style::OverscrollBehavior::Contain),
            StyleDifference::Paint
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().overscroll_behavior_y =
                computed_style::OverscrollBehavior::Contain),
            StyleDifference::Paint
        );

        // Sticky inset change is paint-only; relative inset change triggers layout.
        let mut sticky_old = ComputedStyle::initial();
        sticky_old.position = Position::Sticky;
        let mut sticky_new = sticky_old.clone();
        sticky_new.surround_mut().inset.top =
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(12.0));
        assert_eq!(
            StyleDifference::between(&sticky_old, &sticky_new),
            StyleDifference::Paint
        );
        let mut rel_old = ComputedStyle::initial();
        rel_old.position = Position::Relative;
        let mut rel_new = rel_old.clone();
        rel_new.surround_mut().inset.top =
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(12.0));
        assert_eq!(
            StyleDifference::between(&rel_old, &rel_new),
            StyleDifference::Layout
        );

        // Layout-affecting fields across every group.
        assert_eq!(
            diff_after(|s| s.position = Position::Relative),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.box_data_mut().width = computed_style::Size::Px(50.0)),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.box_data_mut().box_sizing = BoxSizing::BorderBox),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.box_data_mut().vertical_align = computed_style::VerticalAlign::Middle),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.surround_mut().margin.top =
                LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(5.0))),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.surround_mut().padding.left = LengthPercentage::Px(5.0)),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.border_mut().width.top = 2.0),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.flex_mut().flex_grow = 1.0),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.font_mut().size = 20.0),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.rare_inherited_mut().list_style_position =
                computed_style::ListStylePosition::Inside),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.rare_inherited_mut().border_collapse =
                computed_style::BorderCollapse::Collapse),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(
                |s| s.rare_inherited_mut().caption_side = computed_style::CaptionSide::Bottom
            ),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.rare_inherited_mut().empty_cells = computed_style::EmptyCells::Hide),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.rare_mut().grid_row_start = computed_style::GridLine::Span(2)),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.svg_mut().stroke_width = LengthPercentage::Px(3.0)),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.svg_non_inherited_mut().x = LengthPercentage::Px(7.0)),
            StyleDifference::Layout
        );
        assert_eq!(
            diff_after(|s| s.transitions_mut().duration = Arc::new([0.5])),
            StyleDifference::Layout
        );
    }

    #[test]
    fn disables_scroll_anchoring_detects_suppression_triggers_only() {
        let base = ComputedStyle::initial();
        assert!(!disables_scroll_anchoring(&base, &base));

        // Non-triggers in the same groups do not disable anchoring.
        let mut s = base.clone();
        s.box_data_mut().z_index = Some(3);
        s.box_data_mut().box_sizing = BoxSizing::BorderBox;
        s.effects_mut().transform_origin.x = LengthPercentage::Px(8.0);
        assert!(!disables_scroll_anchoring(&base, &s));

        // Triggers across surround, box_data sizes, position, and transform.
        let mut s = base.clone();
        s.surround_mut().margin.top =
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(4.0));
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.surround_mut().padding.bottom = LengthPercentage::Px(4.0);
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.surround_mut().inset.left =
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(4.0));
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.box_data_mut().width = computed_style::Size::Px(20.0);
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.box_data_mut().max_height = MaxSize::Px(20.0);
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.position = Position::Relative;
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.effects_mut().transform = Arc::new([computed_style::TransformOperation::Rotate(1.0)]);
        assert!(disables_scroll_anchoring(&base, &s));

        let mut s = base.clone();
        s.set_translate(Some(computed_style::Translate {
            x: LengthPercentage::Px(10.0),
            y: LengthPercentage::Px(0.0),
            z: 0.0,
        }));
        assert!(disables_scroll_anchoring(&base, &s));
    }
}

#[cfg(test)]
mod reach_tests {
    use super::*;

    /// A box of `size` holding `children`, reaching `reach`.
    fn boxed(size: SizeF, children: Vec<FragmentLink>, reach: Reach) -> Arc<BoxFragment> {
        let none = Sides {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        };
        let stacked_below = crate::fragment::stacked_below(&children, &[]);
        Arc::new(BoxFragment {
            reach,
            ink: gfx::RectF::default(),
            node: None,
            pseudo: None,
            layout_box: 0,
            role: BoxRole::Other,
            style: Arc::new(ComputedStyle::initial()),
            floating: false,
            size,
            padding: none,
            border: none,
            margin: none,
            children,
            out_of_flow: Vec::new(),
            top_layer: Vec::new(),
            top_layer_box: false,
            lines: Vec::new(),
            inline_lines: Default::default(),
            image: None,
            gradient: None,
            symbol: None,
            canvas: false,
            video: false,
            svg: None,
            svg_image: None,
            object_rect: None,
            columns: Vec::new(),
            hidden: false,
            fixed_to_viewport: false,
            inside_inline: false,
            sticky_below: false,
            fixed_background_on_lines: false,
            stacked: false,
            stacking_context: false,
            stacked_below,
            blends_below: false,
            blends: false,
            clip_path: None,
            border_collapsed: false,
            background_inside_border: false,
            collapsed_borders: None,
            rare: None,
            control_state: None,
            is_inner_editor: false,
        })
    }

    /// A 10×10 box holding `child` at `offset`, reaching what it does.
    fn around(child: Arc<BoxFragment>, offset: PointF) -> Arc<BoxFragment> {
        let size = SizeF::new(10.0, 10.0);
        let children = vec![FragmentLink {
            offset,
            fragment: child,
        }];
        let none = Sides::all(0.0);
        let initial = ComputedStyle::initial();
        let reach = Reach::of_box(size, false, &initial, none, none, &[], &children);
        boxed(size, children, reach)
    }

    fn leaf() -> Arc<BoxFragment> {
        let size = SizeF::new(10.0, 10.7);
        boxed(size, Vec::new(), Reach::of(PointF::new(0.0, 0.0), size))
    }

    /// Offsets that don't add up exactly: the reach kept, added up from
    /// the leaf, and the walk's, added up from the root, differ in their
    /// last bits and are taken as the same.
    #[test]
    fn a_reach_differs_from_a_walk_by_rounding_only() {
        let mut fragment = leaf();
        let mut exact = true;
        for level in 0..200u16 {
            let offset = PointF::new(0.1, 1000.3 + f32::from(level) * 0.37);
            fragment = around(fragment, offset);
            let mut walked = Reach::NOWHERE;
            extend_overflow(&fragment, PointF::new(7.7, 0.3), &mut walked);
            let kept = fragment.reach.moved(PointF::new(7.7, 0.3));
            assert_eq!(walked, kept);
            // The walk from the root, as the check does it.
            let mut from_root = 0.0f32;
            let mut at = 0.0f32;
            let mut f = &fragment;
            while let Some(child) = f.children.first() {
                at += child.offset.y;
                from_root = from_root.max(at + child.fragment.size.height);
                f = &child.fragment;
            }
            exact &= from_root == fragment.reach.bottom;
        }
        assert!(!exact, "the offsets were to round differently");
        // 200 offsets of 1000.3px and 0.37px more each level, and the leaf.
        assert!((fragment.reach.bottom - 207_433.7).abs() < 1.0);
    }

    /// A reach that leaves a box out is not a rounding of the walk's.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "a fragment's reach is what a walk of it finds")]
    fn a_reach_that_leaves_a_box_out_fails_the_check() {
        let size = SizeF::new(100.0, 100.0);
        let children = vec![FragmentLink {
            offset: PointF::new(0.0, 95.0),
            fragment: leaf(),
        }];
        // To 105.7px down with the child; the box's own 100px without.
        let fragment = boxed(size, children, Reach::of(PointF::new(0.0, 0.0), size));
        extend_overflow(
            &fragment,
            PointF::new(0.0, 0.0),
            &mut Reach::NOWHERE.clone(),
        );
    }
}
