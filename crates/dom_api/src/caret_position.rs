//! CSSOM View's `caretPositionFromPoint()`, its `CaretPosition`, and
//! `caretRangeFromPoint()`, as Blink's `Document` has them: where a caret
//! would go at a point of the viewport, whether or not anything there can
//! be selected. A point in a text control gives the control and an offset
//! into its value; one in a shadow tree the caller doesn't have gives the
//! place of its host.

use base::numerics::f32_from_f64;
use dom::names::local;
use dom::{BoundaryPoint, CaretPosition, DomRect, NodeRef, Range};
use elise::Gc;
use gfx::{PointF, RectF};

use crate::geometry::{bounding_rect, document_element, hit_at, hit_in_document};
use crate::interfaces::CaretPositionFromPointOptions;
use crate::layout::{FrameLayout, PageCaretHit};
use crate::selection::listed_shadow_roots;
use crate::typed::OpFront;
use crate::{ApiCx, ApiError};

/// `caretPositionFromPoint(x, y, options)`; none outside the viewport, or
/// for a document no frame shows.
pub(crate) fn caret_position_from_point<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    x: f64,
    y: f64,
    options: &CaretPositionFromPointOptions<O::Node>,
) -> Result<Option<Gc<'gc, CaretPosition>>, ApiError> {
    let shadow_roots = listed_shadow_roots(
        op,
        cx,
        options.shadowRoots.as_ref(),
        || "Failed to execute 'caretPositionFromPoint' on 'Document': Failed to read the 'shadowRoots' property from 'CaretPositionFromPointOptions': Failed to convert value to 'ShadowRoot'.",
    )?;
    let point = PointF::new(f32_from_f64(x), f32_from_f64(y));
    Ok(caret_at(cx, this, point)
        .map(|at| {
            outside_shadow_trees(cx, at, |root| {
                shadow_roots.iter().any(|&listed| Gc::ptr_eq(listed, root))
            })
        })
        .map(|(node, offset)| cx.new_caret_position(node, offset)))
}

/// `caretRangeFromPoint(x, y)`: a collapsed range there. A range can't be in
/// a text control's value, so it is before the control.
pub(crate) fn caret_range_from_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    x: i32,
    y: i32,
) -> Result<Option<Gc<'gc, Range>>, ApiError> {
    let point = PointF::new(f32_from_f64(x.into()), f32_from_f64(y.into()));
    Ok(caret_at(cx, this, point)
        .and_then(|(node, offset)| {
            if cx.inner_editor(node).is_some() {
                beside(cx, node, false)
            } else {
                Some((node, offset))
            }
        })
        .map(|at| outside_shadow_trees(cx, at, |_| false))
        .map(|at| cx.create_range(at, at)))
}

/// Where a caret goes at `point` (CSS px of the viewport) of `document`: a
/// boundary point, or a text control and an offset into its value.
fn caret_at<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    point: PointF,
) -> Option<BoundaryPoint<'gc>> {
    let hit = hit_at(cx, document, point, true)?;
    let mut text = hit.text;
    let mut element = match hit.element.and_then(|id| cx.node_by_id(id)) {
        Some(found) => {
            let own = hit_in_document(cx, document, found);
            // A child frame's text isn't the page's.
            text = text.filter(|_| own.is_some_and(|own| Gc::ptr_eq(own, found)));
            own
        }
        None => None,
    }
    // Outside every box the page is the root element's.
    .or_else(|| document_element(cx, document))
    .unwrap_or(document);
    // Nor is what is in a form control or a video's controls.
    while let Some(host) = cx
        .shadow_scope(element)
        .filter(|&root| cx.is_user_agent_shadow_root(root))
        .and_then(|root| cx.shadow_host(root))
    {
        element = host;
        text = None;
    }
    let found = cx
        .peek_layout(document, |layout| {
            layout.closest_caret_position(cx, element, text, point)
        })
        .flatten()?;
    match found {
        PageCaretHit::Text { node, offset, .. } => Some((cx.node_by_id(node)?, offset)),
        PageCaretHit::EmptyContainer { node } => {
            let empty = cx.node_by_id(node)?;
            // On a page with nothing in it, the body: where its text would go.
            let body = document_element(cx, document)
                .filter(|&root| Gc::ptr_eq(root, empty))
                .and_then(|_| cx.body(document));
            Some((body.unwrap_or(empty), 0))
        }
        PageCaretHit::ElementEdge { node, after } => {
            let at = cx.node_by_id(node)?;
            let inside = Gc::ptr_eq(at, element);
            let in_value =
                |layout: &dyn FrameLayout| layout.text_control_offset_for_point(cx, at, point);
            if inside && let Some(Some((offset, _))) = cx.peek_layout(document, in_value) {
                return Some((at, offset));
            }
            edge(cx, at, after, inside)
        }
    }
}

/// The boundary point for a point before or after the middle of an element a
/// caret can't be in, the point in it or (not `inside`) somewhere around it.
/// What is hit in a form control or a video's controls is in their shadow
/// trees, and a position in those is before their host; only another
/// replaced element has a place after it too (Blink's
/// `LayoutReplaced::PositionForPoint`). A range can end in a `<canvas>`,
/// `<video>` or `<svg>` (`CanContainRangeEndPoint`), so the place before one
/// is its start.
fn edge<'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
    after: bool,
    inside: bool,
) -> Option<BoundaryPoint<'gc>> {
    let is_any = |names: &[dom::names::NameId]| {
        cx.element_name(element)
            .is_some_and(|name| names.contains(&name.local))
    };
    let holds_a_caret = is_any(&[local::CANVAS, local::SVG, local::VIDEO]);
    let is_replaced =
        holds_a_caret || is_any(&[local::EMBED, local::IFRAME, local::IMG, local::OBJECT]);
    if inside && (!is_replaced || cx.has_media_controls(element)) {
        return beside(cx, element, false);
    }
    if holds_a_caret && !after {
        return Some((element, 0));
    }
    beside(cx, element, after)
}

/// The boundary point before or after `node` in its parent.
fn beside<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>, after: bool) -> Option<BoundaryPoint<'gc>> {
    let index = cx.index(node);
    Some((
        cx.parent(node)?,
        if after {
            index.saturating_add(1)
        } else {
            index
        },
    ))
}

/// `at`, or if it is in a shadow tree, and not one `is_listed` has, the
/// place before its host.
fn outside_shadow_trees<'gc>(
    cx: &ApiCx<'_, 'gc>,
    mut at: BoundaryPoint<'gc>,
    is_listed: impl Fn(NodeRef<'gc>) -> bool,
) -> BoundaryPoint<'gc> {
    while let Some(root) = cx.shadow_scope(at.0).filter(|&root| !is_listed(root))
        && let Some(before_host) = cx
            .shadow_host(root)
            .and_then(|host| beside(cx, host, false))
    {
        at = before_host;
    }
    at
}

/// `offsetNode`.
pub(crate) fn offset_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CaretPosition>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(Some(cx.caret_position(this).0))
}

/// `offset`: as it was, whatever became of the node since.
pub(crate) fn offset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CaretPosition>,
) -> Result<u32, ApiError> {
    Ok(cx.caret_position(this).1)
}

/// `getClientRect()`: a new rect each call, of the caret as it is laid out
/// now, with no width; all zero where there is no text (a collapsed range's
/// `getBoundingClientRect()`).
pub(crate) fn get_client_rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CaretPosition>,
) -> Result<Option<Gc<'gc, DomRect>>, ApiError> {
    let (node, offset) = cx.caret_position(this);
    let text = cx.inner_editor_text(node).unwrap_or(node);
    let rects: Vec<RectF> = cx
        .with_layout(text, |layout| {
            layout.text_rects(cx.node_id(text), offset, offset)
        })
        .unwrap_or_default();
    Ok(Some(cx.new_rect(bounding_rect(&rects))))
}
