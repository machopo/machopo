//! What a document of the DOM draws as selected (Blink's
//! `LayoutSelection`, which `FrameSelection` commits before paint): its
//! `Selection`'s range's text, by text node and part of the data
//! (`paint::TextSelection`), and the `<br>`s the range has, in flat tree
//! order (shadow trees' text too). A text the range goes on past, to
//! something laid out, is selected to `u32::MAX` (the end of a line it
//! ends draws as selected); paint clips that to each run. A focused text
//! control draws its own selection instead (`FrameView`). Where the
//! selection is collapsed in the editing host that has the focus, its
//! caret (`caret`).

use std::cmp::Ordering;
use std::collections::HashMap;

use dom::{Cx, FlatBoundary, FlatChildren, LocalToken, NodeId, NodeKind, NodeRef, names};
use paint::TextSelection;

/// Adds what `document`'s selection draws as selected to `out`, in the
/// active colors if `active`; `is_rendered` says which nodes have a box.
pub(crate) fn add_document<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    active: bool,
    is_rendered: &dyn Fn(NodeId) -> bool,
    out: &mut HashMap<NodeId, TextSelection>,
) {
    let Some((start, end)) = cx.document_selection_composed_endpoints(document) else {
        return;
    };
    if NodeRef::ptr_eq(start.0, end.0) && start.1 == end.1 {
        return;
    }
    let mut b_start = cx.to_flat_boundary(start, document);
    let mut b_end = cx.to_flat_boundary(end, document);
    match cx.flat_boundary_cmp(b_start, b_end) {
        Ordering::Equal => return,
        Ordering::Greater => std::mem::swap(&mut b_start, &mut b_end),
        Ordering::Less => {}
    }
    let mut selected = Vec::new();
    for_each_selected(cx, b_start, b_end, |node, range| {
        selected.push((node, range));
    });
    // The last node laid out is where the selection ends (Blink's `kEnd`
    // state): a text before it goes on past its data, it doesn't.
    if let Some((node, range)) = selected
        .iter_mut()
        .rev()
        .find(|(node, _)| is_rendered(cx.node_id(*node)))
        && range.end == u32::MAX
    {
        range.end = cx.node_length(*node);
    }
    out.extend(selected.into_iter().filter_map(|(node, range)| {
        let selected = cx.kind(node) == NodeKind::Text || is_br(cx, node);
        selected.then(|| (cx.node_id(node), TextSelection { range, active }))
    }));
}

fn is_br<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.element_name(node).is_some_and(|name| {
        name.namespace == names::HTML_NAMESPACE && name.local == names::local::BR
    })
}

/// Each node from resolved flat-tree boundary `start` to `end` in flat-tree
/// preorder (Blink's `LayoutSelection`), with the part of each `#text`'s data
/// in the range: from the start's offset in the start's text node (else 0) to
/// the end's in the end's (else `u32::MAX`, past the data); `0..1` for others.
fn for_each_selected<'gc>(
    cx: &Cx<'_, 'gc>,
    start: FlatBoundary<'gc>,
    end: FlatBoundary<'gc>,
    mut each: impl FnMut(NodeRef<'gc>, std::ops::Range<u32>),
) {
    let (first, start_text) = match start {
        FlatBoundary::TextPoint(node, offset) => (node, Some((node, offset))),
        FlatBoundary::BeforeNode(node) => (node, None),
        FlatBoundary::EndOfDocument => return,
    };
    let (stop, end_text) = match end {
        FlatBoundary::TextPoint(node, offset) => (None, Some((node, offset))),
        FlatBoundary::BeforeNode(node) => (Some(node), None),
        FlatBoundary::EndOfDocument => (None, None),
    };
    flat_tree_from(cx, first, |node| {
        if stop.is_some_and(|stop| NodeRef::ptr_eq(stop, node)) {
            return false;
        }
        let from = match start_text {
            Some((sn, off)) if NodeRef::ptr_eq(sn, node) => off,
            _ => 0,
        };
        if let Some((en, off)) = end_text
            && NodeRef::ptr_eq(en, node)
        {
            each(node, from..off);
            return false;
        }
        if cx.kind(node) == NodeKind::Text {
            each(node, from..u32::MAX);
        } else {
            each(node, 0..1);
        }
        true
    });
}

/// Each node in flat tree order from `first` on (its subtree, then what
/// comes after it), until `visit` says to stop.
fn flat_tree_from<'a, 'b, 'gc>(
    cx: &'a Cx<'b, 'gc>,
    first: NodeRef<'gc>,
    mut visit: impl FnMut(NodeRef<'gc>) -> bool,
) {
    // The children left to go through of each of its flat tree ancestors,
    // outermost first, then of each node gone into.
    let mut ancestors = Vec::new();
    let mut child = first;
    while let Some(parent) = cx.flat_tree_parent(child) {
        ancestors.push((parent, child));
        child = parent;
    }
    let mut rest: Vec<FlatChildren<'a, 'b, 'gc>> = ancestors
        .into_iter()
        .rev()
        .map(|(parent, child)| {
            let mut children = cx.flat_tree_children(parent);
            for sibling in children.by_ref() {
                if NodeRef::ptr_eq(sibling, child) {
                    break;
                }
            }
            children
        })
        .collect();
    let mut next = Some(first);
    while let Some(node) = next {
        if !visit(node) {
            return;
        }
        rest.push(cx.flat_tree_children(node));
        next = loop {
            let Some(children) = rest.last_mut() else {
                return;
            };
            if let Some(child) = children.next() {
                break Some(child);
            }
            rest.pop();
        };
    }
}

/// Where `document`'s caret is (Blink's `FrameCaret`), if it shows one:
/// the collapsed selection's, in the editable content of its focused
/// element (an editing host or in one), where the user could type;
/// `box_tree` says which box it is in, and `text` the font of an empty
/// element's.
pub(crate) fn caret<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    document: NodeRef<'gc>,
    box_tree: &layout::BoxTree,
    text: &mut layout::TextContext,
) -> Option<paint::Caret> {
    caret_for_selection(cx, token, document, box_tree, text, true)
}

/// Where `document`'s selection focus caret is, even when the selection is
/// non-collapsed (used for OS IME candidate window placement and
/// `scroll_selection_focus_into_view` during Shift-extended navigation).
pub(crate) fn focus_caret<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    document: NodeRef<'gc>,
    box_tree: &layout::BoxTree,
    text: &mut layout::TextContext,
) -> Option<paint::Caret> {
    caret_for_selection(cx, token, document, box_tree, text, false)
}

fn caret_for_selection<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    document: NodeRef<'gc>,
    box_tree: &layout::BoxTree,
    text: &mut layout::TextContext,
    collapsed_only: bool,
) -> Option<paint::Caret> {
    let focused = cx.focused_element(document)?;
    let ((start_node, start_offset), (end_node, end_offset)) =
        cx.document_selection_composed_endpoints(document)?;
    let collapsed = NodeRef::ptr_eq(start_node, end_node) && start_offset == end_offset;
    if collapsed_only && !collapsed {
        return None;
    }
    let backward = cx
        .document_selection_range(document)
        .and_then(|r| cx.range_selection(r))
        .is_some_and(|sel| cx.selection_is_backward(sel));
    let (container, offset) = if backward {
        (start_node, start_offset)
    } else {
        (end_node, end_offset)
    };
    let affinity = cx.document_selection_caret_affinity(document);
    let is_text = cx.kind(container) == NodeKind::Text;
    let element = if is_text {
        cx.parent(container)?
    } else {
        container
    };
    let inside = std::iter::successors(Some(element), |n| cx.parent(*n))
        .any(|n| NodeRef::ptr_eq(n, focused));
    if !inside || !cx.is_editable(element) {
        return None;
    }
    if is_text {
        return in_text(cx, token, container, offset, affinity, box_tree, text);
    }
    // Between children: the text after it, or else before it, or a
    // `<br>` it is just before, or one it is just after at the end (which
    // ends no line of its own: its line's); in an element with nothing,
    // where its line would be.
    let child_at = |index: u32| {
        let index = usize::try_from(index).ok()?;
        std::iter::successors(cx.first_child(container), |child| cx.next_sibling(*child)).nth(index)
    };
    let after = child_at(offset);
    let before = offset.checked_sub(1).and_then(child_at);
    if let Some(node) = after.filter(|n| cx.kind(*n) == NodeKind::Text) {
        return in_text(cx, token, node, 0, affinity, box_tree, text);
    }
    if let Some(node) = before.filter(|n| cx.kind(*n) == NodeKind::Text) {
        return in_text(
            cx,
            token,
            node,
            cx.node_length(node),
            affinity,
            box_tree,
            text,
        );
    }
    if let Some(br) = after
        .filter(|n| is_br(cx, *n))
        .or(before.filter(|n| after.is_none() && is_br(cx, *n)))
    {
        let id = cx.node_id(br);
        return Some(paint::Caret {
            at: paint::CaretPosition::Break(id),
            block: box_tree.block_of(id)?,
        });
    }
    if cx.first_child(container).is_none() {
        return empty(cx, token, container, text);
    }
    None
}

/// The caret at `offset` in text node `node`; with no text laid out (an
/// empty one), where its parent's empty line would be.
fn in_text<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    node: NodeRef<'gc>,
    offset: u32,
    affinity: gfx::CaretAffinity,
    box_tree: &layout::BoxTree,
    text: &mut layout::TextContext,
) -> Option<paint::Caret> {
    let id = cx.node_id(node);
    match box_tree.block_of(id) {
        Some(block) => Some(paint::Caret {
            at: paint::CaretPosition::Text {
                text: id,
                offset,
                affinity,
            },
            block,
        }),
        None if cx.node_length(node) == 0 => empty(cx, token, cx.parent(node)?, text),
        None => None,
    }
}

/// The caret in empty editable element `element`, in its first font.
fn empty<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    element: NodeRef<'gc>,
    text: &mut layout::TextContext,
) -> Option<paint::Caret> {
    let style = cx.computed_style(element, token)?;
    let (ascent, descent, line_height) = layout::empty_caret_metrics(text, style);
    let id = cx.node_id(element);
    Some(paint::Caret {
        at: paint::CaretPosition::Empty {
            element: id,
            ascent,
            descent,
            line_height,
            color: None,
            allow_lines: false,
        },
        block: id,
    })
}
