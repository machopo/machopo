//! Where an element's boxes are, for script (Blink's
//! `LayoutObject::AbsoluteQuads` / `LocalToAbsolute`): its border box, or
//! an inline element's box on each line, mapped from the fragment tree
//! through transforms and the scroll containers' offsets, and to the
//! viewport through the page's scroll, which moves all but what is fixed
//! to it.
//!
//! Pre-paint builds the same mapping into its property trees for paint and
//! hit testing (`paint::pre_paint`, which takes `box_transform` from here);
//! script reads geometry right after a layout it forced, which, as in
//! Chrome, goes no further than layout.
//!
//! [`BoxTree::geometry`] finds an element from its boxes and goes down only
//! the way to them, as Blink climbs from the `LayoutObject`; the free
//! functions walk the tree from the root to find it, which is what it is
//! checked against, and what queries of a pseudo-element still do.

use std::cell::Cell;
use std::sync::Arc;

use computed_style::{LengthPercentageOrAuto, TransformBox};
use gfx::{BlockBox, ElementBox, NodeId, NodeIdHashMap};
use gfx::{PointF, RectF, SizeF, Transform};

use crate::caret::CaretTargets;
use crate::{
    BoxFragment, BoxRole, BoxTree, FragmentLink, LAYOUT_VIEW, LineFragment, StickyOffsets,
};

/// Each scroll container's scroll offset, by element: how far its content
/// is moved up and left. Containers not in it are at the origin.
pub type ScrollOffsets = NodeIdHashMap<PointF>;

/// Accumulated 4×4 transform to the root fragment's space plus the flattening
/// state inherited by descendants (Blink's `TransformState` /
/// `should_flatten_inherited_transform`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Space {
    pub(crate) to_root: Transform,
    pub(crate) flatten_inherited: bool,
}

impl Space {
    pub(crate) const IDENTITY: Self = Self {
        to_root: Transform::IDENTITY,
        flatten_inherited: true,
    };

    pub(crate) fn map_rect(&self, rect: RectF) -> RectF {
        self.to_root.map_rect(rect)
    }
}

/// The step into `fragment`, at `offset` in `space`: returns the box's offset
/// (moved by how far it sticks, or zeroed once folded into `space`), the box's
/// own space (with its transform), and its contents' space (flattened, then
/// with its `perspective` and scroll offset).
pub(crate) fn step(
    fragment: &BoxFragment,
    offset: PointF,
    mut space: Space,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
) -> (PointF, Space, Space) {
    let mut offset = stuck(fragment, offset, sticky);
    let own_transform = box_transform(fragment);
    let perspective = box_perspective(fragment);
    let preserves_3d = fragment.style.preserves_3d();
    if let Some(transform) = own_transform {
        if space.flatten_inherited {
            space.to_root = space.to_root.flatten();
        }
        space.to_root = space
            .to_root
            .then(&Transform::translate(
                f64::from(offset.x),
                f64::from(offset.y),
            ))
            .then(&transform);
        offset = PointF::new(0.0, 0.0);
        space.flatten_inherited = !preserves_3d;
    } else if perspective.is_some() {
        // Fold the box's offset into `space` so `perspective` applies about
        // the box's border-box origin while `offset` stays consistent for
        // both the box and its contents.
        if space.flatten_inherited {
            space.to_root = space.to_root.flatten();
        }
        space.to_root = space.to_root.then(&Transform::translate(
            f64::from(offset.x),
            f64::from(offset.y),
        ));
        offset = PointF::new(0.0, 0.0);
        space.flatten_inherited = !preserves_3d;
    } else if preserves_3d {
        // Starting a new 3D rendering context under a flat ancestor still
        // flattens the inherited transform before keeping 3D for descendants.
        if space.flatten_inherited {
            space.to_root = space.to_root.flatten();
        }
        space.flatten_inherited = false;
    } else if fragment.node.is_some() {
        // `perspective` applies only to direct children (CSS Transforms 2 §3):
        // any non-anonymous flat element box flattens its parent's 3D space
        // for its own descendants.
        space.flatten_inherited = true;
    }

    let mut contents = space;
    if let Some(perspective) = perspective {
        if !preserves_3d {
            contents.to_root = contents.to_root.flatten();
        }
        contents.to_root = contents.to_root.then(&perspective);
        contents.flatten_inherited = false;
    }
    // A scroll container's content (its lines and children) moves by its
    // offset. The element whose `overflow` went to the viewport has
    // `visible` here: the viewport's offset is the root's.
    if let Some(element) = fragment.scroll_element() {
        let at = scroll
            .get(&element)
            .copied()
            .unwrap_or(PointF::new(0.0, 0.0));
        contents.to_root = contents
            .to_root
            .then(&Transform::translate(f64::from(-at.x), f64::from(-at.y)));
        if perspective.is_none() {
            contents.flatten_inherited = true;
        }
    } else if perspective.is_none() && fragment.style.clips_overflow() {
        contents.flatten_inherited = true;
    }
    (offset, space, contents)
}

/// From a space in the fragment tree to the viewport (Blink's
/// `TransformState`, as `MapLocalToAncestor` leaves it): through `space`
/// to the root fragment's space, then less `scrolled`, how far the page's
/// scroll moves what is in it. That isn't composed into the transform: a
/// rect's size would be rounded otherwise the further the page scrolls.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mapping {
    pub(crate) space: Space,
    pub(crate) scrolled: PointF,
}

impl Mapping {
    fn then(&self, transform: &Transform) -> Self {
        Self {
            space: Space {
                to_root: self.space.to_root.then(transform),
                flatten_inherited: self.space.flatten_inherited,
            },
            scrolled: self.scrolled,
        }
    }

    fn map_point(&self, point: PointF) -> PointF {
        let at = self
            .space
            .to_root
            .map_point_2d(point)
            .unwrap_or(PointF::new(0.0, 0.0));
        PointF::new(at.x - self.scrolled.x, at.y - self.scrolled.y)
    }

    fn map_rect(&self, rect: RectF) -> RectF {
        let rect = self.space.to_root.map_rect(rect);
        rect.offset(-self.scrolled.x, -self.scrolled.y)
    }

    fn unmap_point(&self, point: PointF) -> Option<PointF> {
        let in_root = PointF::new(point.x + self.scrolled.x, point.y + self.scrolled.y);
        self.space.to_root.project_point_2d(in_root)
    }
}

/// `fragment`'s transform reference box (`transform-box`: the content box for
/// `content-box` and `fill-box`, else the border box; Blink's
/// `TransformHelper::ComputeReferenceBox` for a CSS box).
fn reference_box(fragment: &BoxFragment) -> RectF {
    let size = fragment.size;
    match fragment.style.effects.transform_box {
        TransformBox::ContentBox | TransformBox::FillBox => {
            let (border, padding) = (&fragment.border, &fragment.padding);
            let (left, top) = (border.left + padding.left, border.top + padding.top);
            RectF::new(
                left,
                top,
                (size.width - left - border.right - padding.right).max(0.0),
                (size.height - top - border.bottom - padding.bottom).max(0.0),
            )
        }
        TransformBox::BorderBox | TransformBox::StrokeBox | TransformBox::ViewBox => {
            RectF::new(0.0, 0.0, size.width, size.height)
        }
    }
}

/// `fragment`'s combined 4×4 transform (`translate * rotate * scale *
/// transform`) from its border box's origin, about its `transform-origin` in
/// its reference box; `None` without one.
pub fn box_transform(fragment: &BoxFragment) -> Option<Transform> {
    fragment
        .style
        .transform_about_origin(reference_box(fragment))
}

/// Whether `child` in `parent.children` is a direct DOM child of `parent`
/// eligible to inherit `parent`'s `perspective` (CSS Transforms 2 §3).
/// Out-of-flow descendants hoisted from an inner DOM parent and block-in-inline
/// children split out of an inline ancestor flatten `parent`'s perspective.
pub fn child_inherits_perspective(
    parent: &BoxFragment,
    child: &std::sync::Arc<BoxFragment>,
) -> bool {
    if child.inside_inline {
        return false;
    }
    if child.style.is_out_of_flow() {
        return parent
            .out_of_flow
            .iter()
            .any(|place| std::sync::Arc::ptr_eq(&place.fragment, child));
    }
    true
}

/// `fragment`'s `perspective` projection matrix about its `perspective-origin`
/// in its border box; `None` when `perspective` is `none`.
pub fn box_perspective(fragment: &BoxFragment) -> Option<Transform> {
    fragment
        .style
        .perspective_matrix(RectF::from_size(fragment.size))
}

/// `element`'s boxes in the viewport, the page scrolled to
/// `viewport_scroll` (zero gives the document's coordinates), in tree
/// order: its border box, or an inline element's box on each line (CSSOM
/// View's `getClientRects`), each the bounding rect of the box as
/// transformed, moved by the offsets of the scroll containers around it
/// (`scroll`) and by the page's unless it is in a box fixed to the
/// viewport, not cut by clips. Empty if it has no box.
pub fn client_rects(
    layout_view: &BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
) -> Vec<RectF> {
    let mut rects = Vec::new();
    walk(
        layout_view,
        viewport_scroll,
        scroll,
        sticky,
        &mut |fragment, offset, mapping, contents| {
            let lines = &fragment.lines;
            client_rects_in(
                fragment, lines, offset, mapping, contents, element, &mut rects,
            );
            true
        },
    );
    rects
}

/// `client_rects`' of `element` that `fragment` has, at `offset` (as `walk`
/// gives them): its border box if it is the element's box, and the
/// element's boxes on `lines` (its lines, or those of them the element is
/// on).
fn client_rects_in(
    fragment: &BoxFragment,
    lines: &[LineFragment],
    offset: PointF,
    mapping: &Mapping,
    contents: &Mapping,
    element: NodeId,
    rects: &mut Vec<RectF>,
) {
    if fragment.node == Some(element) && fragment.pseudo.is_none() {
        let border_box = RectF::new(
            offset.x,
            offset.y,
            fragment.size.width,
            fragment.size.height,
        );
        rects.push(mapping.map_rect(border_box));
    }
    for line in lines {
        for inline_box in line
            .boxes
            .iter()
            .filter(|b| b.node == element && b.pseudo.is_none())
        {
            rects.push(contents.map_rect(inline_box.rect.offset(offset.x, offset.y)));
        }
    }
}

/// A box's four corners, clockwise from the top left as laid out, wherever
/// transforms took them (Blink's `gfx::QuadF`).
pub type Quad = [PointF; 4];

/// An element's content, padding, border and margin boxes as quads, for
/// DevTools' box model and highlight (Blink's
/// `InspectorHighlightBase::BuildNodeQuads`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxQuads {
    pub content: Quad,
    pub padding: Quad,
    pub border: Quad,
    pub margin: Quad,
}

fn quad(rect: RectF, to: &Mapping) -> Quad {
    [
        to.map_point(PointF::new(rect.x, rect.y)),
        to.map_point(PointF::new(rect.x + rect.width, rect.y)),
        to.map_point(PointF::new(rect.x + rect.width, rect.y + rect.height)),
        to.map_point(PointF::new(rect.x, rect.y + rect.height)),
    ]
}

/// `rect` less `sides`, never of a negative size.
fn contract(rect: RectF, sides: &computed_style::Sides<f32>) -> RectF {
    RectF::new(
        rect.x + sides.left,
        rect.y + sides.top,
        (rect.width - sides.left - sides.right).max(0.0),
        (rect.height - sides.top - sides.bottom).max(0.0),
    )
}

/// `element`'s box model in the viewport (as `client_rects` has it),
/// through transforms and the scroll offsets (Blink's
/// `BuildNodeQuads`): a box's content, padding, border and margin boxes
/// (the margins clamped to no negative size); an inline element's around
/// its boxes on the lines (Blink's `PhysicalLinesBoundingBox`), its border
/// and padding its first box's at the start and top and its last's at the
/// end and bottom, its margin box its border box (machopo's inline boxes
/// keep no margins; Blink's has the horizontal ones). None without a box.
pub fn box_quads(
    layout_view: &BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
) -> Option<BoxQuads> {
    pseudo_box_quads(layout_view, viewport_scroll, scroll, sticky, element, None)
}

/// `box_quads` of `element`'s pseudo-element `pseudo` (its own, if none):
/// its boxes are those of the element's marked as its (DevTools'
/// `getBoxModel` of a `::before`).
pub fn pseudo_box_quads(
    layout_view: &BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
    pseudo: Option<computed_style::PseudoId>,
) -> Option<BoxQuads> {
    let found = box_of(
        layout_view,
        viewport_scroll,
        scroll,
        sticky,
        element,
        pseudo,
    );
    let mut boxes = Vec::new();
    if found.is_none() {
        walk(
            layout_view,
            viewport_scroll,
            scroll,
            sticky,
            &mut |fragment, offset, _, contents| {
                let lines = &fragment.lines;
                inline_boxes_in(lines, offset, contents, element, pseudo, &mut boxes);
                true
            },
        );
    }
    quads_of(found, &boxes)
}

/// An inline element's box on a line, as `box_quads` adds them up: its
/// rect in the root's space, its border and padding, and how far the
/// page's scroll moves it.
type InlineQuadBox = (
    RectF,
    computed_style::Sides<f32>,
    computed_style::Sides<f32>,
    PointF,
);

/// `element`'s (or its `pseudo`'s) boxes on `fragment`'s lines, at `offset`
/// in the space `contents` maps from.
fn inline_boxes_in(
    lines: &[LineFragment],
    offset: PointF,
    contents: &Mapping,
    element: NodeId,
    pseudo: Option<computed_style::PseudoId>,
    boxes: &mut Vec<InlineQuadBox>,
) {
    for line in lines {
        for inline_box in line
            .boxes
            .iter()
            .filter(|b| b.node == element && b.pseudo == pseudo)
        {
            // Added up in the root's space, scrolled once added.
            let rect = inline_box.rect.offset(offset.x, offset.y);
            boxes.push((
                contents.space.to_root.map_rect(rect),
                inline_box.border,
                inline_box.padding,
                contents.scrolled,
            ));
        }
    }
}

/// `box_quads` of a box (`found`, as `box_of` gives it), or else of an
/// inline element's boxes on the lines, in tree order.
fn quads_of(found: Option<(&BoxFragment, Mapping)>, boxes: &[InlineQuadBox]) -> Option<BoxQuads> {
    if let Some((fragment, mapping)) = found {
        let border = RectF::new(0.0, 0.0, fragment.size.width, fragment.size.height);
        let padding = contract(border, &fragment.border);
        let content = contract(padding, &fragment.padding);
        let margins = &fragment.margin;
        let margin = RectF::new(
            -margins.left,
            -margins.top,
            (border.width + margins.left + margins.right).max(0.0),
            (border.height + margins.top + margins.bottom).max(0.0),
        );
        return Some(BoxQuads {
            content: quad(content, &mapping),
            padding: quad(padding, &mapping),
            border: quad(border, &mapping),
            margin: quad(margin, &mapping),
        });
    }
    let (first, last) = (boxes.first()?, boxes.last()?);
    let border = bounding_rect(&boxes.iter().map(|(rect, ..)| *rect).collect::<Vec<_>>());
    let border_sides = computed_style::Sides {
        top: first.1.top,
        right: last.1.right,
        bottom: last.1.bottom,
        left: first.1.left,
    };
    let padding_sides = computed_style::Sides {
        top: first.2.top,
        right: last.2.right,
        bottom: last.2.bottom,
        left: first.2.left,
    };
    let padding = contract(border, &border_sides);
    let content = contract(padding, &padding_sides);
    let from_root = Mapping {
        space: Space::IDENTITY,
        scrolled: first.3,
    };
    Some(BoxQuads {
        content: quad(content, &from_root),
        padding: quad(padding, &from_root),
        border: quad(border, &from_root),
        margin: quad(border, &from_root),
    })
}

/// `element`'s border boxes as quads in the viewport, in tree order, as
/// `client_rects` finds them but not made rects: a box's border
/// box through its transforms, an inline element's box on each line
/// (DevTools' `getContentQuads`; Blink's `CollectQuads` goes into an
/// inline element's children instead). Empty without a box.
pub fn border_quads(
    layout_view: &BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
) -> Vec<Quad> {
    let mut quads = Vec::new();
    walk(
        layout_view,
        viewport_scroll,
        scroll,
        sticky,
        &mut |fragment, offset, mapping, contents| {
            let lines = &fragment.lines;
            border_quads_in(
                fragment, lines, offset, mapping, contents, element, &mut quads,
            );
            true
        },
    );
    quads
}

/// `border_quads`' of `element` that `fragment` has, as `client_rects_in`.
fn border_quads_in(
    fragment: &BoxFragment,
    lines: &[LineFragment],
    offset: PointF,
    mapping: &Mapping,
    contents: &Mapping,
    element: NodeId,
    quads: &mut Vec<Quad>,
) {
    if fragment.node == Some(element) && fragment.pseudo.is_none() {
        let border = RectF::new(
            offset.x,
            offset.y,
            fragment.size.width,
            fragment.size.height,
        );
        quads.push(quad(border, mapping));
    }
    for line in lines {
        for inline_box in line
            .boxes
            .iter()
            .filter(|b| b.node == element && b.pseudo.is_none())
        {
            quads.push(quad(inline_box.rect.offset(offset.x, offset.y), contents));
        }
    }
}

/// The boxes of text node `text`'s data from `start` to `end` (UTF-16 code
/// units), in the space and order of `client_rects`'s (Blink's
/// `LayoutText::AbsoluteQuadsForRange`): one for each of its runs on a
/// line that the range is in, from where the range starts in the run to
/// where it ends, as tall as the run's font (its ascent and descent around
/// the baseline, not the line). A point inside a cluster (in a surrogate
/// pair, a grapheme, a ligature) takes all of it, as Chrome's; one in
/// white space that collapsed away is where the next character is. A
/// collapsed range has one box, of no width, in the run it is in, else
/// (at the end of the data) the last. Empty if the text has no box.
pub fn text_rects(
    layout_view: &BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    text: NodeId,
    start: u32,
    end: u32,
) -> Vec<RectF> {
    let mut found = TextRects::new(text, start, end);
    walk(
        layout_view,
        viewport_scroll,
        scroll,
        sticky,
        &mut |fragment, offset, _, contents| found.on(&fragment.lines, offset, contents),
    );
    found.rects()
}

/// `text_rects` as it goes through the lines.
struct TextRects {
    text: NodeId,
    start: u32,
    end: u32,
    rects: Vec<RectF>,
    /// A collapsed range at the end of a run: the last such, if no run
    /// holds it.
    at_end: Option<RectF>,
}

impl TextRects {
    fn new(text: NodeId, start: u32, end: u32) -> Self {
        Self {
            text,
            start,
            end,
            rects: Vec::new(),
            at_end: None,
        }
    }

    /// The text's boxes on `lines` (a fragment's, at `offset`, or those of
    /// them the text is on), its contents mapped by `contents`: whether to
    /// go on (a collapsed range has one box).
    fn on(&mut self, lines: &[LineFragment], offset: PointF, contents: &Mapping) -> bool {
        let (start, end) = (self.start, self.end);
        for run in lines.iter().flat_map(|line| &line.runs) {
            let Some((node, source)) = &run.source else {
                continue;
            };
            if *node != self.text {
                continue;
            }
            let ends_here = start == end && start == source.end;
            let holds = if start == end {
                source.start <= start && start < source.end
            } else {
                start < source.end && source.start < end
            };
            if !holds && !ends_here {
                continue;
            }
            let (left, right) = run.x_range(start, end);
            let rect = RectF::new(
                left + offset.x,
                run.baseline - run.ascent() + offset.y,
                right - left,
                run.ascent() + run.descent(),
            );
            let rect = contents.map_rect(rect);
            if !holds {
                self.at_end = Some(rect);
                continue;
            }
            self.rects.push(rect);
            if start == end {
                return false;
            }
        }
        true
    }

    fn rects(mut self) -> Vec<RectF> {
        if self.rects.is_empty() {
            self.rects.extend(self.at_end);
        }
        self.rects
    }
}

/// Pre-paint's walk, mapping instead of recording: `visit` sees each
/// fragment under the `LayoutView` with where its border box is in the
/// space the first mapping maps from, and the mapping of its contents (its
/// lines and children, moved by its scroll offset); it returns whether to
/// go on.
///
/// The page's scroll, `viewport_scroll`, is the root's step: its children
/// are moved by it but the ones fixed to the viewport, which are all among
/// them, and what is in a child goes with it (Blink's
/// `OffsetFromScrollableContainer`: nothing from the `LayoutView` for a
/// fixed box).
fn walk<'a>(
    layout_view: &'a BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    visit: &mut dyn FnMut(&'a BoxFragment, PointF, &Mapping, &Mapping) -> bool,
) {
    fn go<'a>(
        fragment: &'a BoxFragment,
        offset: PointF,
        mapping: Mapping,
        scroll: &ScrollOffsets,
        sticky: &StickyOffsets,
        visit: &mut dyn FnMut(&'a BoxFragment, PointF, &Mapping, &Mapping) -> bool,
    ) -> bool {
        let (offset, mapping, contents) = enter(fragment, offset, mapping, scroll, sticky);
        if !visit(fragment, offset, &mapping, &contents) {
            return false;
        }
        for child in &fragment.children {
            let at = PointF::new(offset.x + child.offset.x, offset.y + child.offset.y);
            let mut child_contents = contents;
            if !child_inherits_perspective(fragment, &child.fragment) {
                child_contents.space.flatten_inherited = true;
            }
            if !go(&child.fragment, at, child_contents, scroll, sticky, visit) {
                return false;
            }
        }
        true
    }
    // Not the `LayoutView` itself, which is no node's and has no lines.
    for child in &layout_view.children {
        let mapping = from_root(child, viewport_scroll);
        if !go(
            &child.fragment,
            child.offset,
            mapping,
            scroll,
            sticky,
            visit,
        ) {
            return;
        }
    }
}

/// The mapping the `LayoutView`'s `child` starts from: the page's scroll,
/// unless it is fixed to the viewport.
fn from_root(child: &FragmentLink, viewport_scroll: PointF) -> Mapping {
    let scrolled = if child.fragment.fixed_to_viewport {
        PointF::new(0.0, 0.0)
    } else {
        viewport_scroll
    };
    Mapping {
        space: Space::IDENTITY,
        scrolled,
    }
}

/// The step into `fragment`, at `offset` in the space `mapping` maps from,
/// that the walk and the way down to one box both take, so that they add
/// up the same, to the bit: where its border box is (moved by how far it
/// sticks), its mapping (through its transform), and its contents' (through
/// its perspective and scroll offset).
fn enter(
    fragment: &BoxFragment,
    offset: PointF,
    mapping: Mapping,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
) -> (PointF, Mapping, Mapping) {
    let (offset, own, contents) = step(fragment, offset, mapping.space, scroll, sticky);
    (
        offset,
        Mapping {
            space: own,
            scrolled: mapping.scrolled,
        },
        Mapping {
            space: contents,
            scrolled: mapping.scrolled,
        },
    )
}

/// `offset`, where `fragment` is, moved by how far it sticks (Blink's
/// `OffsetFromContainer` adds `StickyPositionOffset`).
pub(crate) fn stuck(fragment: &BoxFragment, offset: PointF, sticky: &StickyOffsets) -> PointF {
    match fragment.node {
        Some(node) if fragment.style.position == computed_style::Position::Sticky => {
            let by = sticky
                .get(&(node, fragment.pseudo))
                .copied()
                .unwrap_or_default();
            PointF::new(offset.x + by.x, offset.y + by.y)
        }
        _ => offset,
    }
}

/// `element`'s box (the first, if it has several), and the mapping from
/// its border box's space (its origin at the border box's) to the
/// viewport, as `client_rects` maps it.
pub(crate) fn box_to_viewport<'a>(
    layout_view: &'a BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
) -> Option<(&'a BoxFragment, Mapping)> {
    box_of(layout_view, viewport_scroll, scroll, sticky, element, None)
}

/// `box_to_viewport` of `element`'s pseudo-element `pseudo`'s box (its
/// own, if none).
fn box_of<'a>(
    layout_view: &'a BoxFragment,
    viewport_scroll: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
    pseudo: Option<computed_style::PseudoId>,
) -> Option<(&'a BoxFragment, Mapping)> {
    let mut found = None;
    walk(
        layout_view,
        viewport_scroll,
        scroll,
        sticky,
        &mut |fragment, offset, mapping, _| {
            if fragment.node == Some(element)
                && fragment.pseudo == pseudo
                && fragment.role != BoxRole::GeneratedImage
            {
                let to_box = Transform::translate(f64::from(offset.x), f64::from(offset.y));
                found = Some((fragment, mapping.then(&to_box)));
                return false;
            }
            true
        },
    );
    found
}

/// `element`'s box for `offset*`, `client*` and `scroll*`, in the root
/// fragment's space before transforms and scroll offsets: positions add
/// up each box's offset in its parent, as Blink's `PhysicalLocation`s do.
/// A scroll container's offset is `scroll`'s. `None` if it has no box.
pub fn element_box(
    layout_view: &BoxFragment,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
) -> Option<ElementBox> {
    let mut inline = Vec::new();
    let found = find_box(
        layout_view,
        PointF::new(0.0, 0.0),
        scroll,
        sticky,
        element,
        &mut inline,
        None,
    );
    if found.is_some() {
        return found;
    }
    inline_element_box(&inline)
}

/// The box of `element` if it is `fragment` or below it, `fragment` being
/// at `offset`; an inline element's boxes on the lines go into `inline`.
fn find_box(
    fragment: &BoxFragment,
    offset: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    element: NodeId,
    inline: &mut Vec<RectF>,
    parent: Option<(&BoxFragment, PointF)>,
) -> Option<ElementBox> {
    let offset = stuck(fragment, offset, sticky);
    let lines = &fragment.lines;
    if let Some(found) = box_in(fragment, lines, offset, scroll, element, inline, parent) {
        return Some(found);
    }
    fragment.children.iter().find_map(|child| {
        let at = PointF::new(offset.x + child.offset.x, offset.y + child.offset.y);
        find_box(
            &child.fragment,
            at,
            scroll,
            sticky,
            element,
            inline,
            Some((fragment, child.offset)),
        )
    })
}

/// `element`'s box if it is `fragment`, at `offset` (moved by how far it
/// sticks), as `element_box` has it; otherwise the element's boxes on
/// `lines` (as `client_rects_in`'s) go into `inline`.
fn box_in(
    fragment: &BoxFragment,
    lines: &[LineFragment],
    offset: PointF,
    scroll: &ScrollOffsets,
    element: NodeId,
    inline: &mut Vec<RectF>,
    parent: Option<(&BoxFragment, PointF)>,
) -> Option<ElementBox> {
    if fragment.node == Some(element) && fragment.pseudo.is_none() {
        let (b, p, m) = (&fragment.border, &fragment.padding, &fragment.margin);
        let border_box = RectF::new(
            offset.x,
            offset.y,
            fragment.size.width,
            fragment.size.height,
        );
        let scroll = fragment.scroller().scroll_element().map(|element| {
            scroll
                .get(&element)
                .copied()
                .unwrap_or(PointF::new(0.0, 0.0))
        });
        return Some(ElementBox {
            border_box,
            start: offset,
            block: Some(BlockBox {
                border: [b.top, b.right, b.bottom, b.left],
                padding: [p.top, p.right, p.bottom, p.left],
                margin: [m.top, m.right, m.bottom, m.left],
                inset: used_inset(fragment, parent),
                scroll,
            }),
        });
    }
    for line in lines {
        for inline_box in line
            .boxes
            .iter()
            .filter(|b| b.node == element && b.pseudo.is_none())
        {
            inline.push(inline_box.rect.offset(offset.x, offset.y));
        }
    }
    None
}

/// An element box from an inline element's boxes on the lines, in tree
/// order; none without one.
fn inline_element_box(inline: &[RectF]) -> Option<ElementBox> {
    let first = *inline.first()?;
    Some(ElementBox {
        border_box: inline[1..].iter().fold(first, |a, b| a.union(b)),
        start: PointF::new(first.x, first.y),
        block: None,
    })
}

/// `element`'s scrollable overflow, from its padding box's origin, at least
/// the padding box (`scrollWidth`, `scrollHeight`; Blink's
/// `LayoutBox::ScrollWidth`); `None` without a box of its own. Worked out
/// when asked: `element_box` leaves it out, as Blink's `OffsetWidth()`
/// doesn't touch it.
pub fn scroll_size(layout_view: &BoxFragment, element: NodeId) -> Option<SizeF> {
    fn find(fragment: &BoxFragment, element: NodeId) -> Option<&BoxFragment> {
        if fragment.node == Some(element) && fragment.pseudo.is_none() {
            return Some(fragment);
        }
        fragment
            .children
            .iter()
            .find_map(|child| find(&child.fragment, element))
    }
    let fragment = find(layout_view, element)?;
    Some(crate::scrollable_overflow(fragment.scroller()).size())
}

/// The used value of each of `fragment`'s insets (top, right, bottom,
/// left), what CSSOM resolves `top` and its kin to for a positioned box;
/// `parent` is the fragment it is a child of, and where in it it sits. An
/// absolutely positioned box's is where it sits in its containing block's
/// padding box — the box it is a child of is that containing block (RFC
/// 0013's decision 11) — and a relatively positioned one's is how far it
/// moved. Zero for a static box, whose resolved value is `auto` instead.
fn used_inset(fragment: &BoxFragment, parent: Option<(&BoxFragment, PointF)>) -> [f32; 4] {
    let Some((parent, at)) = parent else {
        return [0.0; 4];
    };
    let style = &fragment.style;
    if style.is_out_of_flow() {
        let (b, m) = (&parent.border, &fragment.margin);
        // Its containing block is the padding box.
        let width = parent.size.width - b.left - b.right;
        let height = parent.size.height - b.top - b.bottom;
        // An inset it was given keeps its computed value, the percentage
        // of the containing block resolved; only an `auto` one takes the
        // value layout worked out, which is where the box ended up
        // (CSSOM's resolved value, and what Chrome writes).
        let computed = |value: &LengthPercentageOrAuto, basis| match value {
            LengthPercentageOrAuto::Auto => None,
            LengthPercentageOrAuto::LengthPercentage(v) => Some(v.resolve(basis)),
        };
        let (left, top) = (at.x - m.left - b.left, at.y - m.top - b.top);
        return [
            computed(&style.surround.inset.top, height).unwrap_or(top),
            computed(&style.surround.inset.right, width)
                .unwrap_or(width - left - fragment.size.width),
            computed(&style.surround.inset.bottom, height)
                .unwrap_or(height - top - fragment.size.height),
            computed(&style.surround.inset.left, width).unwrap_or(left),
        ];
    }
    if style.position == computed_style::Position::Relative {
        // Percentages are of the containing block: its parent's content box.
        let (b, p) = (&parent.border, &parent.padding);
        let width = parent.size.width - b.left - b.right - p.left - p.right;
        let height = parent.size.height - b.top - b.bottom - p.top - p.bottom;
        let computed = |value: &LengthPercentageOrAuto, basis| match value {
            LengthPercentageOrAuto::Auto => None,
            LengthPercentageOrAuto::LengthPercentage(v) => Some(v.resolve(basis)),
        };
        // As above: an inset it was given keeps its computed value; an
        // `auto` one is the other side's, negated (CSS 2 § 9.4.3), or 0.
        let (top, bottom) = (
            computed(&style.surround.inset.top, height),
            computed(&style.surround.inset.bottom, height),
        );
        let (left, right) = (
            computed(&style.surround.inset.left, width),
            computed(&style.surround.inset.right, width),
        );
        return [
            top.unwrap_or(-bottom.unwrap_or(0.0)),
            right.unwrap_or(-left.unwrap_or(0.0)),
            bottom.unwrap_or(-top.unwrap_or(0.0)),
            left.unwrap_or(-right.unwrap_or(0.0)),
        ];
    }
    if style.position == computed_style::Position::Sticky {
        // Percentages are of its scrollport, which the sticky boxes'
        // constraints have (the caller's); its parent's content box
        // until then. An `auto` one stays `auto`.
        let (b, p) = (&parent.border, &parent.padding);
        let width = parent.size.width - b.left - b.right - p.left - p.right;
        let height = parent.size.height - b.top - b.bottom - p.top - p.bottom;
        let computed = |value: &LengthPercentageOrAuto, basis| match value {
            LengthPercentageOrAuto::Auto => 0.0,
            LengthPercentageOrAuto::LengthPercentage(v) => v.resolve(basis),
        };
        return [
            computed(&style.surround.inset.top, height),
            computed(&style.surround.inset.right, width),
            computed(&style.surround.inset.bottom, height),
            computed(&style.surround.inset.left, width),
        ];
    }
    [0.0; 4]
}

/// CSSOM View's `getBoundingClientRect` from the element's `rects`: none
/// is an empty rect at the origin; if none has both a width and a height,
/// the first; otherwise the union of those that have.
pub fn bounding_rect(rects: &[RectF]) -> RectF {
    let Some(first) = rects.first() else {
        return RectF::new(0.0, 0.0, 0.0, 0.0);
    };
    rects
        .iter()
        .filter(|r| r.width != 0.0 && r.height != 0.0)
        .copied()
        .reduce(|a, b| a.union(&b))
        .unwrap_or(*first)
}

impl BoxTree {
    /// The geometry of `layout_view`, this tree's last layout, the page
    /// scrolled to `viewport_scroll` (as the free functions take it): each
    /// query finds the element's boxes from the tree's indexes and goes
    /// down only the way to them (Blink's `LayoutObject` climbing its
    /// containers), not through the whole tree. The tree mustn't have
    /// changed since that layout, which debug builds check.
    pub fn geometry<'a>(
        &'a self,
        layout_view: &'a BoxFragment,
        viewport_scroll: PointF,
        scroll: &'a ScrollOffsets,
        sticky: &'a StickyOffsets,
    ) -> Geometry<'a> {
        self.debug_assert_last(layout_view);
        Geometry {
            tree: self,
            layout_view,
            viewport_scroll,
            scroll,
            sticky,
            entered: Cell::new(0),
            lines: Cell::new(0),
        }
    }

    /// The fragment of `element`'s own box under `layout_view`, the tree's
    /// last layout, as the first in tree order whose node it is (none of
    /// its pseudo-elements' comes before it: they are in it, or later
    /// among the out-of-flow boxes of a block around it); `None` without
    /// one (an inline element's boxes are on lines).
    pub fn fragment_of<'a>(
        &self,
        layout_view: &'a BoxFragment,
        element: NodeId,
    ) -> Option<&'a BoxFragment> {
        let path = self.own_path(layout_view, element)?;
        path.iter().try_fold(layout_view, |fragment, &child| {
            let child = fragment.children.get(usize::try_from(child).ok()?)?;
            Some(&*child.fragment)
        })
    }

    /// The path of `element`'s own box (`path`) under `layout_view`, the
    /// tree's last layout (which debug builds check); `None` without one.
    /// Never empty: that is the `LayoutView`'s, which no element has.
    pub(crate) fn own_path(&self, layout_view: &BoxFragment, element: NodeId) -> Option<Vec<u32>> {
        self.debug_assert_last(layout_view);
        let &index = self.elements.get(&element)?;
        self.path(layout_view, index)
    }

    /// That `layout_view` is this tree's last layout: the boxes' links are
    /// into it. Another (an older one, a tree changed since) would mostly
    /// find nothing, the links checked on the way down, but not always.
    fn debug_assert_last(&self, layout_view: &BoxFragment) {
        debug_assert!(
            self.boxes[LAYOUT_VIEW]
                .fragment
                .as_deref()
                .is_some_and(|last| std::ptr::eq(last, layout_view)),
            "geometry of a layout not this tree's last"
        );
    }

    /// Where box `index`'s fragment is under `layout_view`: each child's
    /// index on the way down, from the boxes' links. `None` if it isn't
    /// there: the box has no fragment, or a link on the way is stale (its
    /// fragment isn't the child there), which is what a box no longer laid
    /// out, or taken out, has.
    fn path(&self, layout_view: &BoxFragment, index: usize) -> Option<Vec<u32>> {
        let mut up = Vec::new();
        let mut at = index;
        while at != LAYOUT_VIEW {
            let (parent, child) = self.boxes.get(at)?.link?;
            up.push((at, child));
            // Each box is on the way once: a longer climb is a cycle of
            // stale links.
            if up.len() > self.boxes.len() {
                return None;
            }
            at = usize::try_from(parent).ok()?;
        }
        let mut fragment = layout_view;
        let mut path = Vec::with_capacity(up.len());
        for (at, child) in up.into_iter().rev() {
            let link = fragment.children.get(usize::try_from(child).ok()?)?;
            // The pointers alone, not the counts.
            if !Arc::ptr_eq(&link.fragment, self.boxes[at].fragment.as_ref()?) {
                return None;
            }
            fragment = &link.fragment;
            path.push(child);
        }
        Some(path)
    }

    /// The paths of the boxes that have a box of element `node`: its own,
    /// or those its inline boxes are in (an element has one or the other:
    /// an inline element is in its block's inline content instead), each
    /// once. In tree order, which is the paths' order: the walk's.
    fn paths(&self, layout_view: &BoxFragment, node: NodeId) -> Vec<Vec<u32>> {
        let mut paths: Vec<Vec<u32>> = self
            .elements
            .get(&node)
            .copied()
            .into_iter()
            .chain(
                self.inlines
                    .range((node, 0)..=(node, usize::MAX))
                    .map(|&(_, index)| index),
            )
            .filter_map(|index| self.path(layout_view, index))
            // The `LayoutView` is no node's.
            .filter(|path| !path.is_empty())
            .collect();
        paths.sort_unstable();
        paths
    }

    /// The fragments the links of the boxes in the tree find under
    /// `layout_view`, for tests: each of its fragments but itself once, if
    /// the links are right.
    pub fn linked_fragments_for_testing<'a>(
        &self,
        layout_view: &'a BoxFragment,
    ) -> Vec<&'a BoxFragment> {
        let unused: std::collections::HashSet<usize> = self.unused.iter().copied().collect();
        (0..self.boxes.len())
            .filter(|index| *index != LAYOUT_VIEW && !unused.contains(index))
            .filter_map(|index| {
                let path = self.path(layout_view, index)?;
                path.iter().try_fold(layout_view, |fragment, &child| {
                    let child = fragment.children.get(usize::try_from(child).ok()?)?;
                    Some(&*child.fragment)
                })
            })
            .collect()
    }
}

/// A box tree's geometry queries of its last layout
/// ([`BoxTree::geometry`]): the free functions' answers, each the same to
/// the bit, found from the element.
pub struct Geometry<'a> {
    tree: &'a BoxTree,
    layout_view: &'a BoxFragment,
    viewport_scroll: PointF,
    scroll: &'a ScrollOffsets,
    sticky: &'a StickyOffsets,
    /// How many fragments the queries went into, and how many lines they
    /// looked at, for tests.
    entered: Cell<usize>,
    lines: Cell<usize>,
}

impl<'a> Geometry<'a> {
    /// `element_box`.
    pub fn element_box(&self, element: NodeId) -> Option<ElementBox> {
        let mut inline = Vec::new();
        for path in self.tree.paths(self.layout_view, element) {
            // As `find_box` goes down, which `walk` doesn't.
            let (mut fragment, mut offset, mut parent) =
                (self.layout_view, PointF::new(0.0, 0.0), None);
            for &child in &path {
                let from = stuck(fragment, offset, self.sticky);
                let Some(child) = usize::try_from(child)
                    .ok()
                    .and_then(|child| fragment.children.get(child))
                else {
                    break;
                };
                self.count_entered();
                parent = Some((fragment, child.offset));
                offset = PointF::new(from.x + child.offset.x, from.y + child.offset.y);
                fragment = &child.fragment;
            }
            let offset = stuck(fragment, offset, self.sticky);
            let lines = self.lines_of(fragment, element);
            if let Some(found) = box_in(
                fragment,
                lines,
                offset,
                self.scroll,
                element,
                &mut inline,
                parent,
            ) {
                return Some(found);
            }
        }
        inline_element_box(&inline)
    }

    /// `client_rects`.
    pub fn client_rects(&self, element: NodeId) -> Vec<RectF> {
        let mut rects = Vec::new();
        for path in self.tree.paths(self.layout_view, element) {
            if let Some((fragment, offset, mapping, contents)) = self.mapped(&path) {
                let lines = self.lines_of(fragment, element);
                client_rects_in(
                    fragment, lines, offset, &mapping, &contents, element, &mut rects,
                );
            }
        }
        rects
    }

    /// Maps `viewport_point` (CSS px of the viewport) into `element`'s local
    /// content space (border-box origin, accounting for `element`'s own scroll
    /// offset and all ancestor scrolls, sticky offsets, and transforms) and
    /// returns `(fragment, local_point)`.
    pub fn content_point(
        &self,
        element: NodeId,
        viewport_point: PointF,
    ) -> Option<(&'a BoxFragment, PointF)> {
        let path = self.tree.own_path(self.layout_view, element)?;
        self.path_content_point(&path, viewport_point)
    }

    fn path_content_point(
        &self,
        path: &[u32],
        viewport_point: PointF,
    ) -> Option<(&'a BoxFragment, PointF)> {
        let (fragment, offset, _, contents) = self.mapped(path)?;
        let unmapped = contents.unmap_point(viewport_point)?;
        Some((
            fragment,
            PointF::new(unmapped.x - offset.x, unmapped.y - offset.y),
        ))
    }

    /// Maps `viewport_point` (CSS px of the viewport) to the closest selectable
    /// DOM boundary point (`CaretHit`) given the `paint::hit_test` result
    /// `(hit_node, hit_text)` (Blink's `LayoutObject::PositionForPoint`).
    ///
    /// `is_atomic` identifies elements (such as form controls and replaced
    /// elements) whose descendants (e.g. UA shadow trees) must never be entered
    /// as general page selection targets.
    pub fn position_for_point(
        &self,
        viewport_point: PointF,
        hit_node: Option<NodeId>,
        hit_text: Option<NodeId>,
        is_atomic: &dyn Fn(NodeId) -> bool,
        is_editable: &dyn Fn(NodeId) -> bool,
    ) -> Option<crate::CaretHit> {
        let targets = CaretTargets {
            is_atomic,
            selection: Some(is_editable),
            out_of_flow: true,
        };
        // 1. Direct text-run hit.
        if let Some(hit) =
            hit_text.and_then(|text| self.position_in_text(text, viewport_point, targets))
        {
            return Some(hit);
        }

        // 2. Element hit (inline, block container whitespace, or replaced leaf).
        if let Some(node_id) = hit_node {
            if let Some(path) = self.tree.own_path(self.layout_view, node_id) {
                if let Some((fragment, local_point)) =
                    self.path_content_point(&path, viewport_point)
                {
                    if (is_atomic(node_id) || crate::caret::is_replaced_leaf(fragment))
                        && targets.takes(&fragment.style, node_id)
                    {
                        return Some(crate::CaretHit::ElementEdge {
                            node: node_id,
                            after: local_point.x > fragment.size.width * 0.5,
                        });
                    }
                    if let Some(hit) = self.position_in(fragment, local_point, targets) {
                        return Some(hit);
                    }
                }
                // Walk up ancestor blocks when the hit container has no
                // selectable descendants (e.g. empty spacing `<div>`).
                let mut ancestor_path = path;
                while ancestor_path.pop().is_some() {
                    let Some((anc_frag, anc_pt)) =
                        self.path_content_point(&ancestor_path, viewport_point)
                    else {
                        continue;
                    };
                    if let Some(hit) = self.position_in(anc_frag, anc_pt, targets) {
                        return Some(hit);
                    }
                }
            } else if let Some((fragment, local_point)) =
                self.closest_block_of_inline(node_id, viewport_point)
                && let Some(hit) = self.position_in(fragment, local_point, targets)
            {
                return Some(hit);
            }
        }

        // 3. Fallback to the document root (`LayoutView`), e.g. click below
        //    `<body>` or outside any element box.
        let root_point = PointF::new(
            viewport_point.x + self.viewport_scroll.x,
            viewport_point.y + self.viewport_scroll.y,
        );
        self.position_in(self.layout_view, root_point, targets)
    }

    /// Where a caret goes at `viewport_point` (CSS px of the viewport), in
    /// `element`, the one hit there, and `text`, the text of it, if one was:
    /// what script asks (`caretPositionFromPoint`; Blink's
    /// `HitTestResult::GetPosition`). Unlike a selection the pointer makes
    /// (`position_for_point`), text that can't be selected counts, and an
    /// element with nothing in it is the answer itself. Floats and
    /// out-of-flow boxes only when nothing else is in `element` (Blink's
    /// `IsHitTestCandidate`): a caret beside a paragraph isn't in the menu
    /// over it.
    pub fn closest_position_for_point(
        &self,
        viewport_point: PointF,
        element: NodeId,
        text: Option<NodeId>,
        is_atomic: &dyn Fn(NodeId) -> bool,
    ) -> crate::CaretHit {
        let in_flow = CaretTargets {
            is_atomic,
            selection: None,
            out_of_flow: false,
        };
        text.and_then(|text| self.position_in_text(text, viewport_point, in_flow))
            .or_else(|| {
                let (fragment, local_point) = match self.tree.own_path(self.layout_view, element) {
                    Some(path) => self.path_content_point(&path, viewport_point),
                    None => self.closest_block_of_inline(element, viewport_point),
                }?;
                self.position_in(fragment, local_point, in_flow)
                    .or_else(|| {
                        let anywhere = CaretTargets {
                            out_of_flow: true,
                            ..in_flow
                        };
                        self.position_in(fragment, local_point, anywhere)
                    })
            })
            .unwrap_or(crate::CaretHit::EmptyContainer { node: element })
    }

    /// The position in `text`'s enclosing inline-formatting block, so 3D
    /// transforms and ancestor scrolls are unmapped accurately.
    fn position_in_text(
        &self,
        text: NodeId,
        viewport_point: PointF,
        targets: CaretTargets<'_>,
    ) -> Option<crate::CaretHit> {
        let &box_idx = self.tree.texts.get(&text)?;
        let path = self.tree.path(self.layout_view, box_idx)?;
        let (fragment, local_point) = self.path_content_point(&path, viewport_point)?;
        crate::caret::position_for_point_in_lines(fragment, local_point, targets)
    }

    fn position_in(
        &self,
        fragment: &BoxFragment,
        local_point: PointF,
        targets: CaretTargets<'_>,
    ) -> Option<crate::CaretHit> {
        crate::caret::position_for_point_in_subtree(
            fragment,
            local_point,
            self.scroll,
            self.sticky,
            targets,
        )
    }

    /// The block with `inline`'s boxes, an inline element without its own
    /// `BoxFragment`, and the point in it: the closest to `viewport_point`,
    /// if several have some.
    fn closest_block_of_inline(
        &self,
        inline: NodeId,
        viewport_point: PointF,
    ) -> Option<(&'a BoxFragment, PointF)> {
        let mut best_block: Option<(f32, &'a BoxFragment, PointF)> = None;
        for path in self.tree.paths(self.layout_view, inline) {
            let Some((fragment, local_point)) = self.path_content_point(&path, viewport_point)
            else {
                continue;
            };
            let dy = if local_point.y < 0.0 {
                -local_point.y
            } else if local_point.y > fragment.size.height {
                local_point.y - fragment.size.height
            } else {
                0.0
            };
            if best_block
                .as_ref()
                .is_none_or(|(best_dy, _, _)| dy.total_cmp(best_dy).is_lt())
            {
                best_block = Some((dy, fragment, local_point));
            }
        }
        best_block.map(|(_, fragment, local_point)| (fragment, local_point))
    }

    /// Maps `viewport_point` to the closest selectable caret position strictly
    /// within `container`'s subtree (used to clamp drag selections inside an
    /// editing host even when the pointer moves over an external or out-of-flow
    /// `user-select: none` element). Falls back to [`crate::CaretHit::EmptyContainer`]
    /// when `container` has a laid-out box with no selectable descendants.
    pub fn position_for_point_in_element(
        &self,
        viewport_point: PointF,
        container: NodeId,
        is_atomic: &dyn Fn(NodeId) -> bool,
        is_editable: &dyn Fn(NodeId) -> bool,
    ) -> Option<crate::CaretHit> {
        let path = self.tree.own_path(self.layout_view, container)?;
        let (fragment, local_point) = self.path_content_point(&path, viewport_point)?;
        let targets = CaretTargets {
            is_atomic,
            selection: Some(is_editable),
            out_of_flow: true,
        };
        self.position_in(fragment, local_point, targets)
            .or(Some(crate::CaretHit::EmptyContainer { node: container }))
    }

    /// Maps `local_rect` (in `element`'s local content space, relative to its
    /// border-box origin, accounting for `element`'s own scroll offset and all
    /// ancestor scrolls, sticky offsets, and transforms) into viewport CSS px.
    pub fn map_content_rect(&self, element: NodeId, local_rect: RectF) -> Option<RectF> {
        let path = self.tree.own_path(self.layout_view, element)?;
        let (_, offset, _, contents) = self.mapped(&path)?;
        Some(contents.map_rect(local_rect.offset(offset.x, offset.y)))
    }

    /// Collects all visible [`crate::VisualLine`]s in viewport CSS px within
    /// `scope` (starting directly at `scope`'s block box when it has one, else
    /// walking the full document tree filtered by `query`).
    pub fn visual_lines(
        &self,
        scope: Option<NodeId>,
        query: &crate::VisualLineQuery<'_>,
    ) -> Vec<crate::VisualLine> {
        let mut out = Vec::new();
        if let Some(scope_id) = scope
            && let Some(path) = self.tree.own_path(self.layout_view, scope_id)
            && let Some((fragment, offset, mapping, contents)) = self.mapped(&path)
        {
            self.collect_visual_lines_entered(
                fragment, offset, mapping, contents, None, false, query, &mut out,
            );
            return out;
        }
        for child in &self.layout_view.children {
            let mapping = from_root(child, self.viewport_scroll);
            self.collect_visual_lines(
                &child.fragment,
                child.offset,
                mapping,
                None,
                false,
                query,
                &mut out,
            );
        }
        out
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "recursive geometry walk carrying mapping, scroll context, block state, and output"
    )]
    fn collect_visual_lines(
        &self,
        fragment: &'a BoxFragment,
        offset: PointF,
        mapping: Mapping,
        parent_block: Option<NodeId>,
        parent_rtl: bool,
        query: &crate::VisualLineQuery<'_>,
        out: &mut Vec<crate::VisualLine>,
    ) {
        let (at, own, contents) = enter(fragment, offset, mapping, self.scroll, self.sticky);
        self.collect_visual_lines_entered(
            fragment,
            at,
            own,
            contents,
            parent_block,
            parent_rtl,
            query,
            out,
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "recursive geometry walk carrying entered fragment mappings, block state, and output"
    )]
    fn collect_visual_lines_entered(
        &self,
        fragment: &'a BoxFragment,
        at: PointF,
        own: Mapping,
        contents: Mapping,
        parent_block: Option<NodeId>,
        parent_rtl: bool,
        query: &crate::VisualLineQuery<'_>,
        out: &mut Vec<crate::VisualLine>,
    ) {
        if fragment.hidden || fragment.pseudo.is_some() {
            return;
        }
        let block = fragment.node.or(parent_block);
        let block_rtl = if fragment.node.is_some() {
            fragment.style.rare_inherited.direction == computed_style::Direction::Rtl
        } else {
            parent_rtl
        };

        // Block-level atomic element (e.g. `<div contenteditable="false">`,
        // `<hr>`, block `<img>`, form control): emit as single atomic line and
        // never descend into its subtree.
        if let Some(id) = fragment.node
            && ((query.is_atomic)(id) || crate::caret::is_replaced_leaf(fragment))
        {
            if fragment.style.is_visible() && (query.include_node)(id) {
                let border = RectF::new(at.x, at.y, fragment.size.width, fragment.size.height);
                let rect = own.map_rect(border);
                out.push(crate::VisualLine {
                    block: Some(id),
                    block_rtl,
                    rect,
                    items: vec![crate::VisualLineItem::Atomic {
                        node: id,
                        x_left: rect.x,
                        x_right: rect.right(),
                    }],
                    end: crate::VisualLineEnd::None,
                    empty_block: None,
                    starts_block: true,
                });
            }
            return;
        }

        if fragment.style.skips_contents() {
            return;
        }

        let before_len = out.len();
        let mut handled_atomics = Vec::new();
        let mut first_line_in_block = true;
        let mut prev_ended_newline = false;
        let map_rect = |r: RectF| contents.map_rect(r.offset(at.x, at.y));

        for line in &fragment.lines {
            if let Some(vl) = crate::caret::build_visual_line(
                fragment,
                line,
                block,
                block_rtl,
                first_line_in_block,
                prev_ended_newline,
                query,
                &map_rect,
                &mut handled_atomics,
            ) {
                prev_ended_newline = matches!(vl.end, crate::VisualLineEnd::Newline { .. });
                first_line_in_block = false;
                out.push(vl);
            } else {
                prev_ended_newline = false;
            }
        }

        for (child_idx, child) in fragment.children.iter().enumerate() {
            if handled_atomics.contains(&child_idx) {
                continue;
            }
            let child_at = PointF::new(at.x + child.offset.x, at.y + child.offset.y);
            let mut child_contents = contents;
            if !child_inherits_perspective(fragment, &child.fragment) {
                child_contents.space.flatten_inherited = true;
            }
            self.collect_visual_lines(
                &child.fragment,
                child_at,
                child_contents,
                block,
                block_rtl,
                query,
                out,
            );
        }

        if out.len() == before_len
            && let Some(id) = fragment.node
            && fragment.style.is_visible()
            && fragment.size.height > 0.0
            && (query.include_node)(id)
            && (query.is_empty_caret_block)(id)
        {
            let (b, p) = (&fragment.border, &fragment.padding);
            let content_rect = RectF::new(
                b.left + p.left,
                b.top + p.top,
                (fragment.size.width - b.left - b.right - p.left - p.right).max(0.0),
                (fragment.size.height - b.top - b.bottom - p.top - p.bottom).max(1.0),
            );
            out.push(crate::VisualLine {
                block: Some(id),
                block_rtl,
                rect: map_rect(content_rect),
                items: Vec::new(),
                end: crate::VisualLineEnd::None,
                empty_block: Some(id),
                starts_block: true,
            });
        }
    }

    /// `border_quads`.
    pub fn border_quads(&self, element: NodeId) -> Vec<Quad> {
        let mut quads = Vec::new();
        for path in self.tree.paths(self.layout_view, element) {
            if let Some((fragment, offset, mapping, contents)) = self.mapped(&path) {
                let lines = self.lines_of(fragment, element);
                border_quads_in(
                    fragment, lines, offset, &mapping, &contents, element, &mut quads,
                );
            }
        }
        quads
    }

    /// `box_quads`.
    pub fn box_quads(&self, element: NodeId) -> Option<BoxQuads> {
        let mut boxes = Vec::new();
        for path in self.tree.paths(self.layout_view, element) {
            let Some((fragment, offset, mapping, contents)) = self.mapped(&path) else {
                continue;
            };
            if fragment.node == Some(element) && fragment.pseudo.is_none() {
                let to_box = Transform::translate(f64::from(offset.x), f64::from(offset.y));
                return quads_of(Some((fragment, mapping.then(&to_box))), &[]);
            }
            let lines = self.lines_of(fragment, element);
            inline_boxes_in(lines, offset, &contents, element, None, &mut boxes);
        }
        quads_of(None, &boxes)
    }

    /// `text_rects`.
    pub fn text_rects(&self, text: NodeId, start: u32, end: u32) -> Vec<RectF> {
        let mut found = TextRects::new(text, start, end);
        let path = self
            .tree
            .texts
            .get(&text)
            .and_then(|&index| self.tree.path(self.layout_view, index));
        if let Some((fragment, offset, _, contents)) = path.and_then(|path| self.mapped(&path)) {
            found.on(self.lines_of(fragment, text), offset, &contents);
        }
        found.rects()
    }

    /// `box_to_viewport`: `element`'s own box and the mapping of its border
    /// box.
    pub(crate) fn box_to_viewport(&self, element: NodeId) -> Option<(&'a BoxFragment, Mapping)> {
        let path = self.tree.own_path(self.layout_view, element)?;
        let (fragment, offset, mapping, _) = self.mapped(&path)?;
        let to_box = Transform::translate(f64::from(offset.x), f64::from(offset.y));
        Some((fragment, mapping.then(&to_box)))
    }

    /// `scroll_size`.
    pub fn scroll_size(&self, element: NodeId) -> Option<SizeF> {
        self.tree
            .paths(self.layout_view, element)
            .iter()
            .find_map(|path| {
                let fragment = path.iter().try_fold(self.layout_view, |fragment, &child| {
                    let child = fragment.children.get(usize::try_from(child).ok()?)?;
                    self.count_entered();
                    Some(&*child.fragment)
                })?;
                (fragment.node == Some(element) && fragment.pseudo.is_none())
                    .then(|| crate::scrollable_overflow(fragment.scroller()).size())
            })
    }

    /// How many fragments the queries so far went into, for tests: how
    /// deep the boxes are, not how many there are.
    pub fn entered_for_testing(&self) -> usize {
        self.entered.get()
    }

    fn count_entered(&self) {
        self.entered.set(self.entered.get().saturating_add(1));
    }

    /// How many lines the queries so far looked at, for tests: those of
    /// the elements, not of the paragraphs they are in.
    pub fn lines_for_testing(&self) -> usize {
        self.lines.get()
    }

    /// `fragment`'s lines `element` has boxes on.
    fn lines_of(&self, fragment: &'a BoxFragment, element: NodeId) -> &'a [LineFragment] {
        let lines = fragment.inline_lines.of(&fragment.lines, element);
        self.lines.set(self.lines.get().saturating_add(lines.len()));
        lines
    }

    /// The fragment at the end of `path`, as `walk` visits it: where its
    /// border box is in the space its mapping maps from, the mapping, and
    /// its contents'.
    fn mapped(&self, path: &[u32]) -> Option<(&'a BoxFragment, PointF, Mapping, Mapping)> {
        let (&first, rest) = path.split_first()?;
        let child = self
            .layout_view
            .children
            .get(usize::try_from(first).ok()?)?;
        let (mut fragment, mut offset) = (&*child.fragment, child.offset);
        let mut mapping = from_root(child, self.viewport_scroll);
        let mut rest = rest.iter();
        loop {
            self.count_entered();
            let (at, own, contents) = enter(fragment, offset, mapping, self.scroll, self.sticky);
            let Some(&next) = rest.next() else {
                return Some((fragment, at, own, contents));
            };
            let child = fragment.children.get(usize::try_from(next).ok()?)?;
            offset = PointF::new(at.x + child.offset.x, at.y + child.offset.y);
            mapping = contents;
            if !child_inherits_perspective(fragment, &child.fragment) {
                mapping.space.flatten_inherited = true;
            }
            fragment = &child.fragment;
        }
    }
}
