//! General web page mouse text selection, `user-select` enforcement,
//! cancelable `selectstart` dispatch, cross-inline word (double-click) and
//! paragraph (triple-click) selection, and general-page `SelectAll` (Blink's
//! `SelectionController` and `FrameSelection` user-interaction path).

use std::cmp::Ordering;

use computed_style::{Display, Float, TableDisplay, UserSelect};
use dom::names::{event, local};
use dom::{BoundaryPoint, EventFlags, NodeKind, NodeRef, NodeRoot, TargetRef, TargetRoot};
use elise::{Gc, Persistent};
use gfx::{CaretAffinity, PointF};

use crate::layout::PageCaretHit;
use crate::typed::ScriptHost;
use crate::{ApiCx, dispatch};

/// Selection granularity of an active mouse drag on general page content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageDragGranularity {
    Character,
    Word,
    Paragraph,
}

/// Active primary-button text-selection drag on general page content
/// (`FrameMouse::page_drag`). Supports crossing author open/closed shadow
/// boundaries while excluding UA shadow trees and staying clamped inside an
/// enclosing `contenteditable` editing host.
pub(crate) struct PageSelectionDrag {
    pub(crate) document: NodeRoot,
    /// Enclosing editing host when the drag started inside `contenteditable`,
    /// keeping drag endpoints clamped within that host.
    editing_host: Option<NodeRoot>,
    /// Anchor span `[anchor_start, anchor_end]` (in shadow-including tree
    /// order): collapsed for single/Shift click, initial word for double-click,
    /// initial paragraph for triple-click, or atomic `user-select: all`
    /// element contents.
    anchor_start: (NodeRoot, u32),
    anchor_end: (NodeRoot, u32),
    granularity: PageDragGranularity,
    /// Last pointer position in `document`'s viewport CSS px (used by the
    /// 50 ms drag-autoscroll timer).
    pub(crate) last_point: PointF,
}

impl PageSelectionDrag {
    /// Returns the anchor node used to locate scrollable ancestors for
    /// drag-autoscroll.
    pub(crate) fn autoscroll_anchor(&self) -> &NodeRoot {
        &self.anchor_start.0
    }
}

/// Clears selections in sibling local frames within the same local root and
/// notifies the browser (`RendererHostMsg::SelectionFocusClaimed`) so any other
/// local root (OOPIF) clears its active selection.
pub(crate) fn claim_selection_focus<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let top = cx.top_document(doc);
        crate::selection::clear_selection_in_tree(cx, top, Some(doc));
    });
    host.with_frames(|frames, dom| frames.selection_focus_claimed(dom, document));
}
/// Dispatches a trusted, bubbling, cancelable, non-composed `selectstart`
/// event at `target` (W3C Selection API § 5.1; Blink's `DispatchSelectStart`),
/// followed by a microtask checkpoint. Returns `true` if not canceled.
pub(crate) fn fire_selectstart<H: ScriptHost>(host: &mut H, target: &NodeRoot) -> bool {
    let event = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let event = cx.create_event(
            event::SELECTSTART,
            EventFlags {
                bubbles: true,
                cancelable: true,
                composed: false,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        Persistent::new(cx.gc, event)
    });
    let not_canceled = dispatch(host, &TargetRoot::Node(target.clone()), &event);
    host.perform_microtask_checkpoint();
    not_canceled
}

/// Handles a non-canceled primary-button `mousedown` on general page content
/// (when not already claimed by a `<select>`, spin button, or text control):
/// respects `user-select` (`none`/`all`), dispatches cancelable `selectstart`,
/// updates the document's `Selection` for single-click, `Shift+click`,
/// double-click (cross-inline word), or triple-click (paragraph), claims
/// cross-frame selection focus, and returns drag state for subsequent
/// `mousemove` and autoscroll ticks.
pub(crate) fn mouse_down<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    target: &NodeRoot,
    point: PointF,
    click_count: i32,
    modifiers: u16,
) -> Option<PageSelectionDrag> {
    crate::content_editable::finalize_document_composition(host, document);
    let shift = modifiers & dom::modifiers::SHIFT != 0;

    enum DownPlan {
        /// Clicked on `user-select: none` or non-selectable form control: keep
        /// existing selection untouched and start no drag.
        Ignore,
        /// Clicked selectable background with no selectable text/content: clear
        /// any existing selection without starting a drag.
        ClearOnly,
        /// Start or extend selection (firing `selectstart` on `event_target`
        /// when `fire_selectstart_event` is true).
        Select {
            event_target: NodeRoot,
            fire_selectstart_event: bool,
            editing_host: Option<NodeRoot>,
            anchor_start: (NodeRoot, u32),
            anchor_end: (NodeRoot, u32),
            range_start: (NodeRoot, u32),
            range_end: (NodeRoot, u32),
            backward: bool,
            affinity: CaretAffinity,
            granularity: PageDragGranularity,
        },
    }

    let plan = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let target_node = target.get(cx.gc);
        if !cx.is_connected(target_node) || cannot_start_selection_on(cx, target_node) {
            return DownPlan::Ignore;
        }
        let Some(pos) = cx
            .with_layout(doc, |layout| layout.page_position_for_point(cx, doc, point))
            .flatten()
        else {
            return DownPlan::Ignore;
        };
        if pos.hit_user_select_none {
            return DownPlan::Ignore;
        }
        if let Some(hit_el_id) = pos.hit_element
            && let Some(hit_el) = cx.node_by_id(hit_el_id)
            && cannot_start_selection_on(cx, hit_el)
        {
            return DownPlan::Ignore;
        }

        // `user-select: all` (outside editing hosts, where used value is `contain`):
        // single-clicking selects the outermost contiguous `user-select: all` element.
        if !shift
            && click_count <= 1
            && let Some(hit_el) = pos
                .hit_element
                .and_then(|id| cx.node_by_id(id))
                .or(Some(target_node))
            && let Some(all_el) = outermost_user_select_all(cx, hit_el)
        {
            let tree_root = cx.root_node(all_el, false);
            if !is_ua_shadow_root(cx, tree_root) {
                let (start_bp, end_bp) = user_select_all_bounds(cx, all_el);
                let start_root = root_bp(cx, start_bp);
                let end_root = root_bp(cx, end_bp);
                return DownPlan::Select {
                    event_target: cx.root(all_el),
                    fire_selectstart_event: true,
                    editing_host: None,
                    anchor_start: start_root.clone(),
                    anchor_end: end_root.clone(),
                    range_start: start_root,
                    range_end: end_root,
                    backward: false,
                    affinity: CaretAffinity::Downstream,
                    granularity: PageDragGranularity::Character,
                };
            }
        }

        let Some(caret) = pos.caret else {
            return DownPlan::ClearOnly;
        };
        let point_affinity = caret_hit_affinity(caret);
        let Some(point_bp) = caret_hit_to_boundary(cx, doc, caret) else {
            return DownPlan::ClearOnly;
        };
        let editing_host = cx.editing_host_of(point_bp.0);

        if click_count >= 3 {
            let (p_start, p_end) = paragraph_bounds_at(cx, doc, point_bp, editing_host);
            let start_root = root_bp(cx, p_start);
            let end_root = root_bp(cx, p_end);
            return DownPlan::Select {
                event_target: start_root.0.clone(),
                fire_selectstart_event: true,
                editing_host: editing_host.map(|h| cx.root(h)),
                anchor_start: start_root.clone(),
                anchor_end: end_root.clone(),
                range_start: start_root,
                range_end: end_root,
                backward: false,
                affinity: CaretAffinity::Downstream,
                granularity: PageDragGranularity::Paragraph,
            };
        }

        if click_count == 2 {
            let (w_start, w_end) = word_bounds_at(cx, doc, point_bp, editing_host);
            let start_root = root_bp(cx, w_start);
            let end_root = root_bp(cx, w_end);
            return DownPlan::Select {
                event_target: start_root.0.clone(),
                fire_selectstart_event: true,
                editing_host: editing_host.map(|h| cx.root(h)),
                anchor_start: start_root.clone(),
                anchor_end: end_root.clone(),
                range_start: start_root,
                range_end: end_root,
                backward: false,
                affinity: CaretAffinity::Downstream,
                granularity: PageDragGranularity::Word,
            };
        }

        if shift
            && let Some(existing_anchor) = crate::selection::current_anchor(cx, doc)
            && !is_ua_shadow_root(cx, cx.root_node(existing_anchor.0, false))
        {
            let existing_host = cx.editing_host_of(existing_anchor.0);
            let (clamped_focus, clamped_affinity) = if let Some(eh) = existing_host {
                if editing_host.is_some_and(|h| Gc::ptr_eq(h, eh)) {
                    (point_bp, point_affinity)
                } else {
                    cx.peek_layout(doc, |layout| {
                        layout.page_position_for_point_in_element(cx, doc, eh, point)
                    })
                    .flatten()
                    .and_then(|hit| {
                        caret_hit_to_boundary(cx, doc, hit).map(|bp| (bp, caret_hit_affinity(hit)))
                    })
                    .unwrap_or((existing_anchor, CaretAffinity::Downstream))
                }
            } else {
                (point_bp, point_affinity)
            };
            let (start, end, backward) = order_points(cx, existing_anchor, clamped_focus);
            let anchor_root = root_bp(cx, existing_anchor);
            let fire = crate::selection::is_empty_or_collapsed(cx, doc);
            return DownPlan::Select {
                event_target: anchor_root.0.clone(),
                fire_selectstart_event: fire,
                editing_host: existing_host.map(|h| cx.root(h)),
                anchor_start: anchor_root.clone(),
                anchor_end: anchor_root,
                range_start: root_bp(cx, start),
                range_end: root_bp(cx, end),
                backward,
                affinity: clamped_affinity,
                granularity: PageDragGranularity::Character,
            };
        }

        let point_root = root_bp(cx, point_bp);
        DownPlan::Select {
            event_target: point_root.0.clone(),
            fire_selectstart_event: true,
            editing_host: editing_host.map(|h| cx.root(h)),
            anchor_start: point_root.clone(),
            anchor_end: point_root.clone(),
            range_start: point_root.clone(),
            range_end: point_root,
            backward: false,
            affinity: point_affinity,
            granularity: PageDragGranularity::Character,
        }
    });

    match plan {
        DownPlan::Ignore => None,
        DownPlan::ClearOnly => {
            let cleared = host
                .mutate(|cx| crate::selection::clear_document_selection(cx, document.get(cx.gc)));
            if cleared {
                claim_selection_focus(host, document);
            }
            None
        }
        DownPlan::Select {
            event_target,
            fire_selectstart_event,
            editing_host,
            anchor_start,
            anchor_end,
            range_start,
            range_end,
            backward,
            affinity,
            granularity,
        } => {
            if fire_selectstart_event && !fire_selectstart(host, &event_target) {
                return None;
            }
            let applied = host.mutate(|cx| {
                let doc = document.get(cx.gc);
                let Some(start) = clamp_bp_in_document(cx, doc, &range_start) else {
                    return false;
                };
                let Some(end) = clamp_bp_in_document(cx, doc, &range_end) else {
                    return false;
                };
                let (start, end, dir_back) = if backward {
                    order_points(cx, end, start)
                } else {
                    order_points(cx, start, end)
                };
                crate::selection::set_user_selection(cx, doc, start, end, dir_back, affinity);
                true
            });
            if !applied {
                return None;
            }
            claim_selection_focus(host, document);
            Some(PageSelectionDrag {
                document: document.clone(),
                editing_host,
                anchor_start,
                anchor_end,
                granularity,
                last_point: point,
            })
        }
    }
}

/// Extends an active general-page selection drag to viewport `point`.
/// Preserves the last valid endpoint when the pointer crosses `user-select: none`
/// (unless anchored inside an editing host, in which case it clamps within that
/// editing host) or a non-selectable control; allows crossing author open and
/// closed shadow boundaries.
pub(crate) fn mouse_drag<H: ScriptHost>(
    host: &mut H,
    drag: &mut PageSelectionDrag,
    point: PointF,
) -> bool {
    drag.last_point = point;
    host.mutate(|cx| {
        let doc = drag.document.get(cx.gc);
        let Some(anchor_start) = clamp_bp_in_document(cx, doc, &drag.anchor_start) else {
            return false;
        };
        let Some(anchor_end) = clamp_bp_in_document(cx, doc, &drag.anchor_end) else {
            return false;
        };
        let editing_host = drag.editing_host.as_ref().map(|h| h.get(cx.gc));

        let (focus_start, focus_end, focus_affinity) = if let Some(eh) = editing_host {
            if !cx.is_connected(eh) || !Gc::ptr_eq(cx.document_of(eh), doc) {
                return false;
            }
            let Some(caret) = cx
                .with_layout(doc, |layout| {
                    layout.page_position_for_point_in_element(cx, doc, eh, point)
                })
                .flatten()
            else {
                return false;
            };
            let affinity = if drag.granularity == PageDragGranularity::Character {
                caret_hit_affinity(caret)
            } else {
                CaretAffinity::Downstream
            };
            let Some(bp) = caret_hit_to_boundary(cx, doc, caret) else {
                return false;
            };
            if !cx.is_inclusive_ancestor(eh, bp.0) {
                return false;
            }
            let (s, e) = expand_for_granularity(cx, doc, bp, drag.granularity, Some(eh));
            (s, e, affinity)
        } else {
            let Some(pos) = cx
                .with_layout(doc, |layout| layout.page_position_for_point(cx, doc, point))
                .flatten()
            else {
                return false;
            };
            if pos.hit_user_select_none {
                return false;
            }
            if let Some(hit_el_id) = pos.hit_element
                && let Some(hit_el) = cx.node_by_id(hit_el_id)
                && is_non_selectable_control(cx, hit_el)
            {
                return false;
            }
            // Dragging into a `user-select: all` element expands to include the
            // entire element atomically.
            if drag.granularity == PageDragGranularity::Character
                && let Some(hit_el) = pos.hit_element.and_then(|id| cx.node_by_id(id))
                && let Some(all_el) = outermost_user_select_all(cx, hit_el)
                && !is_ua_shadow_root(cx, cx.root_node(all_el, false))
            {
                let (s, e) = user_select_all_bounds(cx, all_el);
                (s, e, CaretAffinity::Downstream)
            } else {
                let Some(caret) = pos.caret else {
                    return false;
                };
                let affinity = if drag.granularity == PageDragGranularity::Character {
                    caret_hit_affinity(caret)
                } else {
                    CaretAffinity::Downstream
                };
                let Some(bp) = caret_hit_to_boundary(cx, doc, caret) else {
                    return false;
                };
                let (s, e) = expand_for_granularity(cx, doc, bp, drag.granularity, None);
                (s, e, affinity)
            }
        };

        let (start, end, backward) =
            combine_anchor_and_focus(cx, (anchor_start, anchor_end), (focus_start, focus_end));
        crate::selection::set_user_selection(cx, doc, start, end, backward, focus_affinity);
        true
    })
}

/// Handles `Cmd/Ctrl+A` (`SelectAll`) on general page content (outside text
/// controls): fires cancelable `selectstart`, selects all contents of the
/// focused editing host (or `document.body` / `document.documentElement`), and
/// claims cross-frame selection focus.
pub(crate) fn select_all<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    target: &NodeRoot,
) -> bool {
    let Some((container, should_fire_selectstart)) = host.read(|cx| {
        let doc = document.get(cx.gc);
        let target_node = target.get(cx.gc);
        let container = cx
            .editing_host_of(target_node)
            .or_else(|| crate::geometry::body(cx, doc))
            .or_else(|| crate::geometry::document_element(cx, doc))?;
        let should_fire = crate::selection::is_empty_or_collapsed(cx, doc);
        Some((cx.root(container), should_fire))
    }) else {
        return false;
    };
    if should_fire_selectstart && !fire_selectstart(host, &container) {
        return true;
    }
    let applied = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let node = container.get(cx.gc);
        if !cx.is_connected(node) || !Gc::ptr_eq(cx.document_of(node), doc) {
            return false;
        }
        let end = child_count(cx, node);
        crate::selection::set_user_selection(
            cx,
            doc,
            (node, 0),
            (node, end),
            false,
            CaretAffinity::Downstream,
        );
        true
    });
    if applied {
        claim_selection_focus(host, document);
    }
    true
}

fn user_select_all_bounds<'gc>(
    cx: &ApiCx<'_, 'gc>,
    all_el: NodeRef<'gc>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>) {
    if cx.is_shadow_host(all_el)
        && let Some(sr) = cx.shadow_root(all_el)
        && !is_ua_shadow_root(cx, sr)
    {
        return ((sr, 0), (sr, child_count(cx, sr)));
    }
    ((all_el, 0), (all_el, child_count(cx, all_el)))
}

fn expand_for_granularity<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    bp: BoundaryPoint<'gc>,
    granularity: PageDragGranularity,
    editing_host: Option<NodeRef<'gc>>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>) {
    match granularity {
        PageDragGranularity::Character => (bp, bp),
        PageDragGranularity::Word => word_bounds_at(cx, document, bp, editing_host),
        PageDragGranularity::Paragraph => paragraph_bounds_at(cx, document, bp, editing_host),
    }
}

fn combine_anchor_and_focus<'gc>(
    cx: &ApiCx<'_, 'gc>,
    anchor: (BoundaryPoint<'gc>, BoundaryPoint<'gc>),
    focus: (BoundaryPoint<'gc>, BoundaryPoint<'gc>),
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>, bool) {
    if cx.shadow_including_position(focus.0, anchor.0) == Ordering::Less {
        (focus.0, anchor.1, true)
    } else if cx.shadow_including_position(focus.1, anchor.1) == Ordering::Greater {
        (anchor.0, focus.1, false)
    } else {
        (anchor.0, anchor.1, false)
    }
}

fn order_points<'gc>(
    cx: &ApiCx<'_, 'gc>,
    anchor: BoundaryPoint<'gc>,
    focus: BoundaryPoint<'gc>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>, bool) {
    if cx.shadow_including_position(focus, anchor) == Ordering::Less {
        (focus, anchor, true)
    } else {
        (anchor, focus, false)
    }
}

fn root_bp<'gc>(cx: &ApiCx<'_, 'gc>, bp: BoundaryPoint<'gc>) -> (NodeRoot, u32) {
    (cx.root(bp.0), bp.1)
}

fn clamp_bp_in_document<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    bp: &(NodeRoot, u32),
) -> Option<BoundaryPoint<'gc>> {
    let node = bp.0.get(cx.gc);
    if !Gc::ptr_eq(cx.root_node(node, true), document)
        || is_ua_shadow_root(cx, cx.root_node(node, false))
    {
        return None;
    }
    Some((node, bp.1.min(cx.node_length(node))))
}

fn child_count<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> u32 {
    let count =
        std::iter::successors(cx.first_child(node), |child| cx.next_sibling(*child)).count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn is_ua_shadow_root<'gc>(cx: &ApiCx<'_, 'gc>, root: NodeRef<'gc>) -> bool {
    cx.shadow_host(root).is_some_and(|host| {
        cx.user_agent_shadow_root(host)
            .is_some_and(|ua| Gc::ptr_eq(ua, root))
    })
}

fn caret_hit_affinity(hit: PageCaretHit) -> CaretAffinity {
    match hit {
        PageCaretHit::Text { affinity, .. } => affinity,
        PageCaretHit::ElementEdge { .. } | PageCaretHit::EmptyContainer { .. } => {
            CaretAffinity::Downstream
        }
    }
}

fn caret_hit_to_boundary<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    hit: PageCaretHit,
) -> Option<BoundaryPoint<'gc>> {
    match hit {
        PageCaretHit::Text { node, offset, .. } => {
            let text = cx.node_by_id(node)?;
            if cx.kind(text) != NodeKind::Text || !Gc::ptr_eq(cx.root_node(text, true), document) {
                return None;
            }
            if is_ua_shadow_root(cx, cx.root_node(text, false)) {
                return None;
            }
            Some((text, offset.min(cx.node_length(text))))
        }
        PageCaretHit::ElementEdge { node, after } => {
            let el = cx.node_by_id(node)?;
            if !Gc::ptr_eq(cx.root_node(el, true), document)
                || is_ua_shadow_root(cx, cx.root_node(el, false))
            {
                return None;
            }
            let parent = cx.parent(el)?;
            let index = cx.index(el);
            let offset = if after {
                index.saturating_add(1)
            } else {
                index
            };
            Some((parent, offset.min(cx.node_length(parent))))
        }
        PageCaretHit::EmptyContainer { node } => {
            let el = cx.node_by_id(node)?;
            if !Gc::ptr_eq(cx.root_node(el, true), document)
                || is_ua_shadow_root(cx, cx.root_node(el, false))
            {
                return None;
            }
            Some((el, 0))
        }
    }
}

fn html_local_name<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<dom::NameId> {
    let qname = cx.qualified_name(node)?;
    (qname.namespace() == dom::names::HTML_NAMESPACE).then_some(qname.local())
}

/// Whether a primary-button press directly on `node` must not start a general
/// page text selection (non-text form controls and `<canvas>`, matching
/// Blink's `Node::CanStartSelection`).
fn cannot_start_selection_on<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    is_non_selectable_control(cx, node)
        || std::iter::successors(Some(node), |&n| cx.parent(n))
            .any(|n| html_local_name(cx, n) == Some(local::CANVAS))
}

/// Whether `node` is inside a non-text form control (`<button>`, `<select>`,
/// `<option>`, `<optgroup>`, or non-text-editable `<input>`) that handles its
/// own pointer clicks instead of starting a page text selection.
fn is_non_selectable_control<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    std::iter::successors(Some(node), |&n| cx.flat_tree_parent(n)).any(|n| {
        let Some(local) = html_local_name(cx, n) else {
            return false;
        };
        match local {
            local::BUTTON | local::SELECT | local::OPTION | local::OPTGROUP => true,
            local::INPUT => !cx.is_text_editable(n),
            _ => false,
        }
    })
}

fn computed_style_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    node: NodeRef<'gc>,
) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
    let element = match cx.kind(node) {
        NodeKind::Element => node,
        _ => cx.flat_tree_parent(node)?,
    };
    let doc = cx.document_of(element);
    cx.peek_layout(doc, |layout| layout.computed_style(cx, element))
        .flatten()
}

fn is_effective_user_select_none<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.editing_host_of(node).is_none()
        && computed_style_of(cx, node)
            .is_some_and(|s| s.rare_inherited.user_select == UserSelect::None)
}

fn outermost_user_select_all<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    if cx.editing_host_of(node).is_some() {
        return None;
    }
    let start = match cx.kind(node) {
        NodeKind::Element => node,
        _ => cx.parent(node)?,
    };
    if computed_style_of(cx, start)?.rare_inherited.user_select != UserSelect::All {
        return None;
    }
    let mut outermost = start;
    while let Some(parent) = cx.parent(outermost) {
        if cx.kind(parent) != NodeKind::Element || cx.editing_host_of(parent).is_some() {
            break;
        }
        if computed_style_of(cx, parent)
            .is_some_and(|s| s.rare_inherited.user_select == UserSelect::All)
        {
            outermost = parent;
        } else {
            break;
        }
    }
    Some(outermost)
}

fn is_block_boundary<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    if cx.kind(node) != NodeKind::Element {
        return false;
    }
    if matches!(html_local_name(cx, node), Some(local::BODY | local::HTML)) {
        return true;
    }
    let Some(style) = computed_style_of(cx, node) else {
        return false;
    };
    matches!(
        style.display,
        Display::Block
            | Display::FlowRoot
            | Display::ListItem
            | Display::Flex
            | Display::Grid
            | Display::Table(
                TableDisplay::Table
                    | TableDisplay::Cell
                    | TableDisplay::Caption
                    | TableDisplay::Row
                    | TableDisplay::RowGroup
                    | TableDisplay::HeaderGroup
                    | TableDisplay::FooterGroup
            )
    )
}

fn is_hidden_element<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    if cx.is_inert(node) {
        return true;
    }
    let Some(style) = computed_style_of(cx, node) else {
        return true;
    };
    style.display == Display::None || !style.is_visible()
}

fn enclosing_block<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    start: NodeRef<'gc>,
    editing_host: Option<NodeRef<'gc>>,
) -> NodeRef<'gc> {
    let mut cur = Some(start);
    while let Some(node) = cur {
        if let Some(eh) = editing_host
            && Gc::ptr_eq(node, eh)
        {
            return eh;
        }
        if Gc::ptr_eq(node, document) {
            return document;
        }
        if is_block_boundary(cx, node) {
            return node;
        }
        cur = cx.flat_tree_parent(node);
    }
    editing_host.unwrap_or(document)
}

struct InlineTextRun<'gc> {
    node: NodeRef<'gc>,
    start_u16: u32,
    end_u16: u32,
}

struct InlineRunCollector<'gc> {
    /// Whether the text goes on over a float or an out-of-flow box, with
    /// what is in it: a word's does, a paragraph's doesn't, as in Chrome.
    over_out_of_flow: bool,
    anchor: NodeRef<'gc>,
    anchor_offset: u32,
    found_anchor: bool,
    stopped: bool,
    anchor_concat_u16: u32,
    total_u16: u32,
    concat: String,
    runs: Vec<InlineTextRun<'gc>>,
}

impl<'gc> InlineRunCollector<'gc> {
    fn break_run(&mut self) {
        if self.found_anchor {
            self.stopped = true;
        } else {
            self.concat.clear();
            self.runs.clear();
            self.total_u16 = 0;
        }
    }

    /// Whether `node`, a block in what is walked, ends the text before it.
    fn breaks_at(&self, cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
        is_block_boundary(cx, node)
            && !(self.over_out_of_flow
                && computed_style_of(cx, node)
                    .is_some_and(|style| style.float != Float::None || style.is_out_of_flow()))
    }

    /// Collects the text in `container`, the block whose lines it is on or
    /// something in it.
    fn walk(&mut self, cx: &ApiCx<'_, 'gc>, container: NodeRef<'gc>) {
        if self.stopped {
            return;
        }
        if cx.is_shadow_host(container)
            && cx
                .shadow_root(container)
                .is_some_and(|sr| is_ua_shadow_root(cx, sr))
        {
            return;
        }
        let children: Vec<_> = cx.flat_tree_children(container).collect();
        for node in children {
            if self.stopped {
                return;
            }
            match cx.kind(node) {
                NodeKind::Text => {
                    if !cx.is_inert(node)
                        && !is_effective_user_select_none(cx, node)
                        && let Some(cell) = cx.text_data(node)
                    {
                        let data = cell.borrow().to_str().into_owned();
                        let len_u16 =
                            u32::try_from(data.encode_utf16().count()).unwrap_or(u32::MAX);
                        let start_u16 = self.total_u16;
                        let end_u16 = start_u16.saturating_add(len_u16);
                        if Gc::ptr_eq(node, self.anchor) {
                            self.found_anchor = true;
                            self.anchor_concat_u16 =
                                start_u16.saturating_add(self.anchor_offset.min(len_u16));
                        }
                        self.concat.push_str(&data);
                        self.runs.push(InlineTextRun {
                            node,
                            start_u16,
                            end_u16,
                        });
                        self.total_u16 = end_u16;
                    } else if Gc::ptr_eq(node, self.anchor) {
                        self.found_anchor = true;
                        self.stopped = true;
                    }
                }
                NodeKind::Element => {
                    if html_local_name(cx, node) == Some(local::BR) {
                        self.break_run();
                    } else if is_hidden_element(cx, node) {
                        // Hidden elements do not contribute text or split visible inline runs.
                    } else if cx.editing_ignores_content(node)
                        || is_non_selectable_control(cx, node)
                        || self.breaks_at(cx, node)
                    {
                        self.break_run();
                    } else if computed_style_of(cx, node)
                        .is_some_and(|style| cx.skips_contents(node, &style))
                    {
                        // Nor does an atomic inline that skips its contents (as in Chrome).
                    } else if is_effective_user_select_none(cx, node) {
                        // A `user-select: none` inline element splits adjacent words,
                        // while still allowing nested `user-select: text` spans inside it
                        // to be collected if the anchor lies inside them.
                        self.break_run();
                        self.walk(cx, node);
                        if self.found_anchor {
                            self.stopped = true;
                        } else {
                            self.break_run();
                        }
                    } else {
                        self.walk(cx, node);
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_start(&self, u16_pos: u32) -> Option<BoundaryPoint<'gc>> {
        for run in &self.runs {
            if u16_pos >= run.start_u16 && u16_pos < run.end_u16 {
                return Some((run.node, u16_pos.saturating_sub(run.start_u16)));
            }
        }
        self.runs
            .last()
            .map(|run| (run.node, run.end_u16.saturating_sub(run.start_u16)))
    }

    fn resolve_end(&self, u16_pos: u32) -> Option<BoundaryPoint<'gc>> {
        for run in &self.runs {
            if u16_pos > run.start_u16 && u16_pos <= run.end_u16 {
                return Some((run.node, u16_pos.saturating_sub(run.start_u16)));
            }
        }
        self.resolve_start(u16_pos)
    }
}

/// Computes cross-inline UAX #29 word bounds around `bp` within its enclosing
/// flat-tree block, without crossing `<br>`, block boundaries, replaced
/// elements, or `user-select: none` runs.
fn word_bounds_at<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    bp: BoundaryPoint<'gc>,
    editing_host: Option<NodeRef<'gc>>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>) {
    if cx.kind(bp.0) != NodeKind::Text {
        return (bp, bp);
    }
    let block = enclosing_block(cx, document, bp.0, editing_host);
    let mut collector = InlineRunCollector {
        over_out_of_flow: true,
        anchor: bp.0,
        anchor_offset: bp.1,
        found_anchor: false,
        stopped: false,
        anchor_concat_u16: 0,
        total_u16: 0,
        concat: String::new(),
        runs: Vec::new(),
    };
    collector.walk(cx, block);
    if !collector.found_anchor || collector.runs.is_empty() {
        return (bp, bp);
    }
    let (w_start, w_end) =
        crate::editing::word_range_at(&collector.concat, collector.anchor_concat_u16);
    if w_start == w_end {
        return (bp, bp);
    }
    match (
        collector.resolve_start(w_start),
        collector.resolve_end(w_end),
    ) {
        (Some(start), Some(end)) => {
            let (ordered_start, ordered_end, _) = order_points(cx, start, end);
            (ordered_start, ordered_end)
        }
        _ => (bp, bp),
    }
}

/// Returns whether `container` contains any `<br>`, nested block-boundary,
/// `user-select: none`, shadow host, or `<slot>` descendant (meaning triple-
/// click must select flat-tree text runs rather than `(container, 0..n)`).
fn block_has_sub_breaks<'gc>(cx: &ApiCx<'_, 'gc>, container: NodeRef<'gc>) -> bool {
    let mut child = cx.first_child(container);
    while let Some(node) = child {
        if cx.kind(node) == NodeKind::Element
            && !is_hidden_element(cx, node)
            && (html_local_name(cx, node) == Some(local::BR)
                || is_block_boundary(cx, node)
                || is_effective_user_select_none(cx, node)
                || cx.is_shadow_host(node)
                || cx.is_slot(node)
                || block_has_sub_breaks(cx, node))
        {
            return true;
        }
        child = cx.next_sibling(node);
    }
    false
}

/// Computes paragraph/block bounds for triple-click at `bp`:
/// - For a clean light/shadow block without `<br>`, nested blocks, shadow
///   hosts, `<slot>`s, or `user-select: none` subtrees, selects all children
///   of the enclosing block `(block, 0)..(block, n)`.
/// - Otherwise selects the contiguous flat-tree inline segment delimited by
///   `<br>`, nested blocks, or `user-select: none` boundaries around `bp`.
fn paragraph_bounds_at<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    bp: BoundaryPoint<'gc>,
    editing_host: Option<NodeRef<'gc>>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>) {
    let block = enclosing_block(cx, document, bp.0, editing_host);
    if cx.kind(block) == NodeKind::Element
        && !cx.is_shadow_host(block)
        && !is_effective_user_select_none(cx, block)
        && !block_has_sub_breaks(cx, block)
    {
        return ((block, 0), (block, child_count(cx, block)));
    }
    if cx.kind(bp.0) == NodeKind::Text {
        let mut collector = InlineRunCollector {
            over_out_of_flow: false,
            anchor: bp.0,
            anchor_offset: bp.1,
            found_anchor: false,
            stopped: false,
            anchor_concat_u16: 0,
            total_u16: 0,
            concat: String::new(),
            runs: Vec::new(),
        };
        collector.walk(cx, block);
        if collector.found_anchor
            && let (Some(first), Some(last)) = (collector.runs.first(), collector.runs.last())
        {
            let first_bp = (first.node, 0);
            let last_bp = (last.node, last.end_u16.saturating_sub(last.start_u16));
            let (ordered_start, ordered_end, _) = order_points(cx, first_bp, last_bp);
            return (ordered_start, ordered_end);
        }
    }
    if cx.kind(block) == NodeKind::Element
        && !cx.is_shadow_host(block)
        && !is_effective_user_select_none(cx, block)
    {
        ((block, 0), (block, child_count(cx, block)))
    } else {
        (bp, bp)
    }
}
