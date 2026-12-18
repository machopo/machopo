//! Cross-node caret navigation engine shared by `Selection.modify()` (W3C
//! Selection API; Blink's `SelectionModifier` and `NGInlineCursor`) and
//! `contenteditable` keyboard navigation (`EventHandler::handle_key`).
//!
//! Layout provides per-line visual clusters, atomic items, forced breaks, and
//! viewport rects ([`crate::VisualLine`]); this module maps DOM boundary points
//! into visual and logical grapheme slots, handles bidi visual stepping
//! (`left`/`right`) vs logical stepping (`forward`/`backward`), UAX #29 word
//! and sentence segmentation, multi-block / flex / grid vertical navigation
//! with preserved `preferred_x`, editing-host clamping, and a safe DOM-only
//! fallback when no layout engine is attached (`NoLayout`).

use std::cmp::Ordering;

use dom::{BoundaryPoint, FlatBoundary, NodeKind, NodeRef, NodeRoot, Selection};
use elise::Gc;
use gfx::{CaretAffinity, ScrollAlignment, ScrollIntoViewParams};
use icu_segmenter::options::{SentenceBreakInvariantOptions, WordBreakInvariantOptions};
use icu_segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};

use crate::ApiCx;
use crate::editing::EditCommand;
use crate::layout::{VisualLine, VisualLineEnd, VisualLineItem};
use crate::typed::ScriptHost;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModifyAlter {
    Move,
    Extend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModifyDirection {
    Forward,
    Backward,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModifyGranularity {
    Character,
    Word,
    Sentence,
    Line,
    Paragraph,
    LineBoundary,
    SentenceBoundary,
    ParagraphBoundary,
    DocumentBoundary,
}

fn parse_alter(s: &str) -> Option<ModifyAlter> {
    if s.eq_ignore_ascii_case("move") {
        Some(ModifyAlter::Move)
    } else if s.eq_ignore_ascii_case("extend") {
        Some(ModifyAlter::Extend)
    } else {
        None
    }
}

fn parse_direction(s: &str) -> Option<ModifyDirection> {
    if s.eq_ignore_ascii_case("forward") {
        Some(ModifyDirection::Forward)
    } else if s.eq_ignore_ascii_case("backward") {
        Some(ModifyDirection::Backward)
    } else if s.eq_ignore_ascii_case("left") {
        Some(ModifyDirection::Left)
    } else if s.eq_ignore_ascii_case("right") {
        Some(ModifyDirection::Right)
    } else {
        None
    }
}

fn parse_granularity(s: &str) -> Option<ModifyGranularity> {
    if s.eq_ignore_ascii_case("character") {
        Some(ModifyGranularity::Character)
    } else if s.eq_ignore_ascii_case("word") {
        Some(ModifyGranularity::Word)
    } else if s.eq_ignore_ascii_case("sentence") {
        Some(ModifyGranularity::Sentence)
    } else if s.eq_ignore_ascii_case("line") {
        Some(ModifyGranularity::Line)
    } else if s.eq_ignore_ascii_case("paragraph") {
        Some(ModifyGranularity::Paragraph)
    } else if s.eq_ignore_ascii_case("lineboundary") {
        Some(ModifyGranularity::LineBoundary)
    } else if s.eq_ignore_ascii_case("sentenceboundary") {
        Some(ModifyGranularity::SentenceBoundary)
    } else if s.eq_ignore_ascii_case("paragraphboundary") {
        Some(ModifyGranularity::ParagraphBoundary)
    } else if s.eq_ignore_ascii_case("documentboundary") {
        Some(ModifyGranularity::DocumentBoundary)
    } else {
        None
    }
}

/// WebIDL `Selection.modify(alter, direction, granularity)` entry point.
pub(crate) fn modify_selection<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    alter: Option<&str>,
    direction: Option<&str>,
    granularity: Option<&str>,
) {
    let (Some(alter), Some(direction), Some(granularity)) = (
        alter.and_then(parse_alter),
        direction.and_then(parse_direction),
        granularity.and_then(parse_granularity),
    ) else {
        return;
    };
    let vertical_x = cx.selection_vertical_arrow_x(selection);
    let _ = apply_modify(
        cx,
        selection,
        alter,
        direction,
        granularity,
        vertical_x,
        None,
    );
}

/// Computes the ordered `(start, end)` boundary points that extending
/// `selection` by `(direction, granularity)` would cover, without mutating
/// `selection` (used by `content_editable` deletion to compute `beforeinput`
/// `targetRanges` and grapheme / word / line deletion spans). When
/// `layout_only` is `true`, returns `None` if no layout visual lines are
/// available so the caller can run its structural DOM-step fallback.
pub(crate) fn compute_extend_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    direction: ModifyDirection,
    granularity: ModifyGranularity,
    layout_only: bool,
) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
    if layout_only {
        let (anchor, _) = crate::selection::composed_anchor_and_focus(cx, selection)?;
        let doc = cx.selection_document(selection);
        let scope = cx.editing_host_of(anchor.0);
        let has_lines = cx
            .with_layout(doc, |layout| layout.visual_lines(cx, doc, scope))
            .flatten()
            .is_some_and(|lines| !lines.is_empty());
        if !has_lines {
            return None;
        }
    }
    let (s, e, _, _, _) = compute_modify(
        cx,
        selection,
        ModifyAlter::Extend,
        direction,
        granularity,
        None,
        None,
    )?;
    Some((s, e))
}

/// Handles keyboard navigation keys (`Arrow*`, `Home`, `End`, `PageUp`,
/// `PageDown` with platform modifiers) when focus is inside a `contenteditable`
/// region (reusing the same `EditCommand` table as `<textarea>`).
pub(crate) fn handle_contenteditable_keydown<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    key: &str,
    modifiers: u16,
    mac: bool,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) -> bool {
    let Some(command) = crate::editing::navigation_command_for(key, modifiers, mac) else {
        return false;
    };
    let host_root = host.read(|cx| {
        let doc = document.get(cx.gc);
        let focused = cx.focused_element(doc)?;
        if cx.is_text_editable(focused) || cx.is_inert(focused) || !cx.is_editable(focused) {
            return None;
        }
        let eh = cx.editing_host_of(focused)?;
        Some(cx.root(eh))
    });
    let Some(eh_root) = host_root else {
        return false;
    };

    let is_vertical = matches!(
        command,
        EditCommand::MoveUp { .. }
            | EditCommand::MoveDown { .. }
            | EditCommand::MovePageUp { .. }
            | EditCommand::MovePageDown { .. }
    );
    let current_pref_x = if is_vertical {
        preferred_x.as_ref().and_then(|(node, x)| {
            host.read(|cx| Gc::ptr_eq(node.get(cx.gc), eh_root.get(cx.gc)).then_some(*x))
        })
    } else {
        *preferred_x = None;
        None
    };

    let extend = matches!(
        command,
        EditCommand::MoveLeft { extend: true }
            | EditCommand::MoveRight { extend: true }
            | EditCommand::MoveWordLeft { extend: true }
            | EditCommand::MoveWordRight { extend: true }
            | EditCommand::MoveLineStart { extend: true }
            | EditCommand::MoveLineEnd { extend: true }
            | EditCommand::MoveDocStart { extend: true }
            | EditCommand::MoveDocEnd { extend: true }
            | EditCommand::MoveUp { extend: true }
            | EditCommand::MoveDown { extend: true }
            | EditCommand::MovePageUp { extend: true }
            | EditCommand::MovePageDown { extend: true }
    );

    enum KeyPlan {
        Nothing,
        Apply {
            fire_selectstart_on: Option<NodeRoot>,
            start: (NodeRoot, u32),
            end: (NodeRoot, u32),
            backward: bool,
            affinity: CaretAffinity,
            out_x: Option<f32>,
        },
    }

    let plan = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let eh = eh_root.get(cx.gc);
        if cx.window_of(doc).is_none() || cx.is_discarded(doc) {
            return KeyPlan::Nothing;
        }
        let selection = cx.document_selection(doc);
        // Ensure selection starts inside this editing host.
        let inside =
            crate::selection::composed_anchor_and_focus(cx, selection).is_some_and(|(a, f)| {
                cx.is_inclusive_ancestor(eh, a.0) && cx.is_inclusive_ancestor(eh, f.0)
            });
        if !inside {
            let point = cx
                .with_layout(eh, |layout| layout.first_caret_position(cx, eh))
                .unwrap_or((eh, 0));
            crate::selection::set_modified(
                cx,
                selection,
                point,
                point,
                false,
                CaretAffinity::Downstream,
                None,
            );
        }

        let Some((anchor, focus)) = crate::selection::composed_anchor_and_focus(cx, selection)
        else {
            return KeyPlan::Nothing;
        };
        let was_collapsed = same_bp(anchor, focus);

        let computed = match command {
            EditCommand::MoveLeft { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Left,
                ModifyGranularity::Character,
                None,
                None,
            ),
            EditCommand::MoveRight { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Right,
                ModifyGranularity::Character,
                None,
                None,
            ),
            EditCommand::MoveWordLeft { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Left,
                ModifyGranularity::Word,
                None,
                None,
            ),
            EditCommand::MoveWordRight { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Right,
                ModifyGranularity::Word,
                None,
                None,
            ),
            EditCommand::MoveLineStart { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Left,
                ModifyGranularity::LineBoundary,
                None,
                None,
            ),
            EditCommand::MoveLineEnd { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Right,
                ModifyGranularity::LineBoundary,
                None,
                None,
            ),
            EditCommand::MoveDocStart { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Backward,
                ModifyGranularity::DocumentBoundary,
                None,
                None,
            ),
            EditCommand::MoveDocEnd { .. } => compute_modify(
                cx,
                selection,
                alter_of(extend),
                ModifyDirection::Forward,
                ModifyGranularity::DocumentBoundary,
                None,
                None,
            ),
            EditCommand::MoveUp { .. } => {
                compute_vertical_key(cx, selection, eh, extend, true, false, mac, current_pref_x)
            }
            EditCommand::MoveDown { .. } => {
                compute_vertical_key(cx, selection, eh, extend, false, false, mac, current_pref_x)
            }
            EditCommand::MovePageUp { .. } => {
                compute_vertical_key(cx, selection, eh, extend, true, true, mac, current_pref_x)
            }
            EditCommand::MovePageDown { .. } => {
                compute_vertical_key(cx, selection, eh, extend, false, true, mac, current_pref_x)
            }
            _ => None,
        };

        let Some((new_start, new_end, new_backward, new_affinity, out_x)) = computed else {
            return KeyPlan::Nothing;
        };

        // When extending a collapsed selection to a boundary visually identical
        // to the existing collapsed anchor (e.g. Shift+Home at `(<div ce>, 0)`
        // before `#text`), leave it collapsed without firing `selectstart`.
        if extend
            && was_collapsed
            && (same_bp(new_start, new_end) || visually_equivalent(cx, new_start, new_end))
        {
            return KeyPlan::Nothing;
        }

        let fire_selectstart_on =
            (extend && was_collapsed && !same_bp(new_start, new_end)).then(|| cx.root(anchor.0));

        KeyPlan::Apply {
            fire_selectstart_on,
            start: (cx.root(new_start.0), new_start.1),
            end: (cx.root(new_end.0), new_end.1),
            backward: new_backward,
            affinity: new_affinity,
            out_x,
        }
    });

    let new_pref_x = match plan {
        KeyPlan::Nothing => None,
        KeyPlan::Apply {
            fire_selectstart_on,
            start,
            end,
            backward,
            affinity,
            out_x,
        } => {
            if let Some(target_node) = fire_selectstart_on
                && !crate::page_selection::fire_selectstart(host, &target_node)
            {
                return true;
            }
            host.mutate(|cx| {
                let doc = document.get(cx.gc);
                if cx.window_of(doc).is_none() || cx.is_discarded(doc) {
                    return;
                }
                let s_node = start.0.get(cx.gc);
                let e_node = end.0.get(cx.gc);
                if !Gc::ptr_eq(cx.root_node(s_node, true), doc)
                    || !Gc::ptr_eq(cx.root_node(e_node, true), doc)
                {
                    return;
                }
                let s = (s_node, start.1.min(cx.node_length(s_node)));
                let e = (e_node, end.1.min(cx.node_length(e_node)));
                let selection = cx.document_selection(doc);
                crate::selection::set_modified(cx, selection, s, e, backward, affinity, out_x);
                let params = ScrollIntoViewParams {
                    block: ScrollAlignment::Nearest,
                    inline: ScrollAlignment::Nearest,
                    nearest_only: false,
                    behavior: gfx::ScrollBehaviorOption::Instant,
                };
                let _ = cx.with_layout(doc, |layout| {
                    layout.update_style_and_layout_for_selected(cx);
                    layout.scroll_selection_focus_into_view(cx, doc, params)
                });
            });
            out_x
        }
    };

    if is_vertical {
        *preferred_x = new_pref_x.map(|x| (eh_root, x));
    }
    true
}

fn alter_of(extend: bool) -> ModifyAlter {
    if extend {
        ModifyAlter::Extend
    } else {
        ModifyAlter::Move
    }
}

type ComputedSelection<'gc> = (
    BoundaryPoint<'gc>,
    BoundaryPoint<'gc>,
    bool,
    CaretAffinity,
    Option<f32>,
);

#[expect(
    clippy::too_many_arguments,
    reason = "keyboard vertical navigation carries selection, editing host, direction/page/extend/mac flags, and preferred_x"
)]
fn compute_vertical_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    eh: NodeRef<'gc>,
    extend: bool,
    up: bool,
    by_page: bool,
    mac: bool,
    preferred_x: Option<f32>,
) -> Option<ComputedSelection<'gc>> {
    let dir = if up {
        ModifyDirection::Backward
    } else {
        ModifyDirection::Forward
    };
    let page_height = by_page.then(|| page_step_height(cx, eh));
    let before = crate::selection::seen(cx, selection);
    let collapsed = before.is_some_and(|(a, f)| same_bp(a, f));
    if let Some(res) = compute_modify(
        cx,
        selection,
        alter_of(extend),
        dir,
        ModifyGranularity::Line,
        preferred_x,
        page_height,
    ) {
        return Some(res);
    }
    // At the first/last visual line, mirror `<textarea>` fallback behavior:
    // Shift+Up/Down extends to document boundary; non-collapsed Up/Down
    // collapses to start/end; macOS plain Up/Down moves to document boundary.
    let should_doc_boundary = extend || (!by_page && mac && collapsed);
    if should_doc_boundary {
        return compute_modify(
            cx,
            selection,
            alter_of(extend),
            dir,
            ModifyGranularity::DocumentBoundary,
            None,
            None,
        );
    }
    if !collapsed && let Some((start, end)) = cx.selection_composed_endpoints(selection) {
        let target = if up { start } else { end };
        return Some((target, target, false, CaretAffinity::Downstream, None));
    }
    None
}

fn page_step_height<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> f32 {
    let doc = cx.document_of(element);
    let mut cur = Some(element);
    while let Some(node) = cur {
        if cx.kind(node) == NodeKind::Element
            && let Some(style) = cx
                .peek_layout(doc, |layout| layout.computed_style(cx, node))
                .flatten()
            && matches!(
                style.overflow_y,
                computed_style::Overflow::Auto | computed_style::Overflow::Scroll
            )
            && let Some(eb) = cx
                .peek_layout(doc, |layout| layout.element_box(cx.node_id(node)))
                .flatten()
        {
            let border_v = eb.block.map_or(0.0, |b| b.border[0] + b.border[2]);
            let client_h = (eb.border_box.height - border_v).max(0.0);
            if client_h > 0.0 {
                return (client_h - 16.0).max(20.0);
            }
        }
        cur = cx.flat_tree_parent(node);
    }
    cx.peek_layout(doc, |layout| layout.viewport().size.height)
        .map_or(200.0, |h| (h - 16.0).max(20.0))
}

/// Applies a modification step directly to `selection` (used by WebIDL
/// `Selection.modify`).
fn apply_modify<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    alter: ModifyAlter,
    direction: ModifyDirection,
    granularity: ModifyGranularity,
    preferred_x: Option<f32>,
    page_height: Option<f32>,
) -> Option<f32> {
    let (s, e, backward, affinity, out_x) = compute_modify(
        cx,
        selection,
        alter,
        direction,
        granularity,
        preferred_x,
        page_height,
    )?;
    crate::selection::set_modified(cx, selection, s, e, backward, affinity, out_x);
    out_x
}

/// Computes the resulting `(start, end, backward, affinity, vertical_arrow_x)`
/// for a modification step without mutating `selection`.
fn compute_modify<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    alter: ModifyAlter,
    direction: ModifyDirection,
    granularity: ModifyGranularity,
    preferred_x: Option<f32>,
    page_height: Option<f32>,
) -> Option<ComputedSelection<'gc>> {
    let (anchor, focus) = crate::selection::composed_anchor_and_focus(cx, selection)?;
    let (sel_start, sel_end) = cx.selection_composed_endpoints(selection)?;
    let collapsed = same_bp(sel_start, sel_end);
    let doc = cx.selection_document(selection);
    let affinity = cx.selection_caret_affinity(selection);
    let scope = cx.editing_host_of(anchor.0);

    let raw_lines = cx
        .with_layout(doc, |layout| layout.visual_lines(cx, doc, scope))
        .flatten();

    let nav_lines = match raw_lines {
        Some(lines) if !lines.is_empty() => build_nav_lines(cx, &lines),
        _ => {
            return compute_dom_fallback(
                cx,
                doc,
                scope,
                anchor,
                focus,
                sel_start,
                sel_end,
                alter,
                direction,
                granularity,
            );
        }
    };

    if nav_lines.is_empty() {
        return None;
    }

    // For `move` on a non-collapsed selection with `character` granularity,
    // collapse directly to the logical/visual end of the existing selection
    // without stepping an extra character (Blink's `SelectionModifier::Modify`).
    if alter == ModifyAlter::Move && !collapsed && granularity == ModifyGranularity::Character {
        let start_loc = locate_position(cx, doc, &nav_lines, sel_start, CaretAffinity::Downstream);
        let block_rtl = start_loc.is_some_and(|l| nav_lines[l.line].block_rtl);
        let to_end = match direction {
            ModifyDirection::Forward => true,
            ModifyDirection::Backward => false,
            ModifyDirection::Right => !block_rtl,
            ModifyDirection::Left => block_rtl,
        };
        let target = if to_end { sel_end } else { sel_start };
        return Some((target, target, false, CaretAffinity::Downstream, None));
    }

    // Determine the starting endpoint for movement: `focus` when extending,
    // collapsed, or moving vertically by `line`/`paragraph` (matching Blink's
    // `SelectionModifier::PositionForPlatform`); otherwise `sel_start` /
    // `sel_end` for horizontal non-collapsed moves.
    let origin_bp = if alter == ModifyAlter::Extend
        || collapsed
        || matches!(
            granularity,
            ModifyGranularity::Line | ModifyGranularity::Paragraph
        ) {
        focus
    } else {
        let block_rtl = locate_position(cx, doc, &nav_lines, focus, affinity)
            .is_some_and(|l| nav_lines[l.line].block_rtl);
        let forwardish = match direction {
            ModifyDirection::Forward => true,
            ModifyDirection::Backward => false,
            ModifyDirection::Right => !block_rtl,
            ModifyDirection::Left => block_rtl,
        };
        if forwardish { sel_end } else { sel_start }
    };
    let origin_affinity = if same_bp(origin_bp, focus) {
        affinity
    } else {
        CaretAffinity::Downstream
    };

    let loc = locate_position(cx, doc, &nav_lines, origin_bp, origin_affinity)?;
    let (target_bp, target_affinity, out_vertical_x) = match granularity {
        ModifyGranularity::Character => {
            let (bp, aff) = step_character(cx, &nav_lines, loc, direction)?;
            (bp, aff, None)
        }
        ModifyGranularity::LineBoundary => {
            let (bp, aff) = line_boundary(&nav_lines[loc.line], direction);
            (bp, aff, None)
        }
        ModifyGranularity::Line => {
            let (bp, aff, px) =
                step_vertical_line(&nav_lines, loc, direction, preferred_x, page_height)?;
            (bp, aff, Some(px))
        }
        ModifyGranularity::Word => {
            let (bp, aff) = step_word(cx, &nav_lines, loc, direction)?;
            (bp, aff, None)
        }
        ModifyGranularity::Sentence => {
            let (bp, aff) = step_sentence(cx, &nav_lines, loc, direction, false)?;
            (bp, aff, None)
        }
        ModifyGranularity::SentenceBoundary => {
            let (bp, aff) = step_sentence(cx, &nav_lines, loc, direction, true)?;
            (bp, aff, None)
        }
        ModifyGranularity::Paragraph => {
            let (bp, aff, px) = step_paragraph(&nav_lines, loc, direction, false, preferred_x);
            (bp, aff, px)
        }
        ModifyGranularity::ParagraphBoundary => {
            let (bp, aff, _) = step_paragraph(&nav_lines, loc, direction, true, None);
            (bp, aff, None)
        }
        ModifyGranularity::DocumentBoundary => {
            let (bp, aff) = document_boundary(&nav_lines, loc, direction);
            (bp, aff, None)
        }
    };

    // Enforce editing host containment when anchored inside an editing host.
    if let Some(eh) = scope
        && !cx.is_inclusive_ancestor(eh, target_bp.0)
    {
        return None;
    }

    match alter {
        ModifyAlter::Move => Some((target_bp, target_bp, false, target_affinity, out_vertical_x)),
        ModifyAlter::Extend => {
            let (new_start, new_end, new_backward) = order_points(cx, anchor, target_bp);
            Some((
                new_start,
                new_end,
                new_backward,
                target_affinity,
                out_vertical_x,
            ))
        }
    }
}

/// One resolved caret stop (boundary point, affinity, and viewport X).
#[derive(Clone, Copy)]
struct CaretPos<'gc> {
    bp: BoundaryPoint<'gc>,
    affinity: CaretAffinity,
    x: f32,
}

/// One visual grapheme cluster or atomic element box on a [`NavLine`].
#[derive(Clone)]
struct VisualBox<'gc> {
    /// Visual left edge boundary (landed on when stepping left across this box).
    left: CaretPos<'gc>,
    /// Visual right edge boundary (landed on when stepping right across this box).
    right: CaretPos<'gc>,
    /// Logical start boundary (always <= `logical_end` in DOM order).
    logical_start: BoundaryPoint<'gc>,
    /// Logical end boundary.
    logical_end: BoundaryPoint<'gc>,
    /// Rendered UTF-8 text of this box (`"\u{FFFC}"` for atomic elements).
    text: String,
}

/// One laid-out line enriched with grapheme-split visual and logical boxes.
struct NavLine<'gc> {
    block_rtl: bool,
    rect: gfx::RectF,
    /// Visual boxes ordered left-to-right in viewport X.
    visual_boxes: Vec<VisualBox<'gc>>,
    /// Indices into `visual_boxes` sorted in logical flat-tree order.
    logical_order: Vec<usize>,
    /// Logical start boundary of this line (for empty lines or line start).
    logical_start: BoundaryPoint<'gc>,
    /// Logical end boundary of this line (before any forced break).
    logical_end: BoundaryPoint<'gc>,
    end: VisualLineEnd,
    starts_block: bool,
}

impl<'gc> NavLine<'gc> {
    fn visual_x_of_slot(&self, slot: usize) -> f32 {
        if self.visual_boxes.is_empty() {
            return if self.block_rtl {
                self.rect.right()
            } else {
                self.rect.x
            };
        }
        if slot == 0 {
            self.visual_boxes[0].left.x
        } else if let Some(prev) = self.visual_boxes.get(slot.saturating_sub(1)) {
            prev.right.x
        } else {
            self.rect.x
        }
    }

    fn caret_for_x(&self, target_x: f32) -> (BoundaryPoint<'gc>, CaretAffinity) {
        if self.visual_boxes.is_empty() {
            return (self.logical_start, CaretAffinity::Downstream);
        }
        if target_x <= self.visual_boxes[0].left.x {
            let p = self.visual_boxes[0].left;
            return (p.bp, p.affinity);
        }
        for b in &self.visual_boxes {
            if target_x <= b.right.x {
                let mid = b.left.x + (b.right.x - b.left.x) * 0.5;
                let p = if target_x < mid { b.left } else { b.right };
                return (p.bp, p.affinity);
            }
        }
        let last = &self.visual_boxes[self.visual_boxes.len().saturating_sub(1)];
        (last.right.bp, last.right.affinity)
    }
}

#[derive(Clone, Copy)]
struct CaretLocation {
    line: usize,
    /// Visual slot in `0..=nav_lines[line].visual_boxes.len()`.
    visual_slot: usize,
    /// Logical slot in `0..=nav_lines[line].logical_order.len()`.
    logical_slot: usize,
}

fn build_nav_lines<'gc>(cx: &ApiCx<'_, 'gc>, raw: &[VisualLine]) -> Vec<NavLine<'gc>> {
    let grapheme = GraphemeClusterSegmenter::new();
    let mut out: Vec<NavLine<'gc>> = Vec::with_capacity(raw.len());
    let mut prev_newline_after: Option<BoundaryPoint<'gc>> = None;

    for vl in raw {
        let mut visual_boxes: Vec<VisualBox<'gc>> = Vec::new();
        for item in &vl.items {
            match item {
                VisualLineItem::Text {
                    node,
                    is_rtl,
                    clusters,
                } => {
                    let Some(text_node) = cx.node_by_id(*node) else {
                        continue;
                    };
                    let Some(data_cell) = cx.text_data(text_node) else {
                        continue;
                    };
                    let data_ref = data_cell.borrow();
                    let data = data_ref.to_str();
                    for c in clusters {
                        let b_start = utf16_to_byte(&data, c.start);
                        let b_end = utf16_to_byte(&data, c.end);
                        if b_start >= b_end {
                            continue;
                        }
                        let slice = &data[b_start..b_end];
                        let segs: Vec<usize> = grapheme.segment_str(slice).collect();
                        let count = segs.len().saturating_sub(1);
                        if count <= 1 {
                            let width_l = c.x_left;
                            let width_r = c.x_right;
                            let (left, right) = if *is_rtl {
                                (
                                    CaretPos {
                                        bp: (text_node, c.end),
                                        affinity: CaretAffinity::Upstream,
                                        x: width_l,
                                    },
                                    CaretPos {
                                        bp: (text_node, c.start),
                                        affinity: CaretAffinity::Downstream,
                                        x: width_r,
                                    },
                                )
                            } else {
                                (
                                    CaretPos {
                                        bp: (text_node, c.start),
                                        affinity: CaretAffinity::Downstream,
                                        x: width_l,
                                    },
                                    CaretPos {
                                        bp: (text_node, c.end),
                                        affinity: CaretAffinity::Upstream,
                                        x: width_r,
                                    },
                                )
                            };
                            visual_boxes.push(VisualBox {
                                left,
                                right,
                                logical_start: (text_node, c.start),
                                logical_end: (text_node, c.end),
                                text: slice.to_owned(),
                            });
                        } else {
                            // Split ligature cluster into individual grapheme
                            // boxes with linearly interpolated X spans.
                            let span_w = (c.x_right - c.x_left).max(0.0);
                            #[expect(
                                clippy::cast_precision_loss,
                                reason = "grapheme count within a single ligature cluster is tiny"
                            )]
                            let step_w = span_w / (count as f32);
                            let mut parts: Vec<(u32, u32, &str)> = Vec::with_capacity(count);
                            let mut cur_u16 = c.start;
                            for w in segs.windows(2) {
                                let part = &slice[w[0]..w[1]];
                                let len_u16 = utf16_len(part);
                                let next_u16 = cur_u16.saturating_add(len_u16);
                                parts.push((cur_u16, next_u16, part));
                                cur_u16 = next_u16;
                            }
                            if *is_rtl {
                                parts.reverse();
                            }
                            for (i, (gs, ge, part)) in parts.into_iter().enumerate() {
                                #[expect(
                                    clippy::cast_precision_loss,
                                    reason = "ligature index is tiny"
                                )]
                                let xl = c.x_left + step_w * (i as f32);
                                let xr = xl + step_w;
                                let (left, right) = if *is_rtl {
                                    (
                                        CaretPos {
                                            bp: (text_node, ge),
                                            affinity: CaretAffinity::Upstream,
                                            x: xl,
                                        },
                                        CaretPos {
                                            bp: (text_node, gs),
                                            affinity: CaretAffinity::Downstream,
                                            x: xr,
                                        },
                                    )
                                } else {
                                    (
                                        CaretPos {
                                            bp: (text_node, gs),
                                            affinity: CaretAffinity::Downstream,
                                            x: xl,
                                        },
                                        CaretPos {
                                            bp: (text_node, ge),
                                            affinity: CaretAffinity::Upstream,
                                            x: xr,
                                        },
                                    )
                                };
                                visual_boxes.push(VisualBox {
                                    left,
                                    right,
                                    logical_start: (text_node, gs),
                                    logical_end: (text_node, ge),
                                    text: part.to_owned(),
                                });
                            }
                        }
                    }
                }
                VisualLineItem::Atomic {
                    node,
                    x_left,
                    x_right,
                } => {
                    let Some(el) = cx.node_by_id(*node) else {
                        continue;
                    };
                    let Some(parent) = cx.parent(el) else {
                        continue;
                    };
                    let idx = child_index(cx, el);
                    let before = (parent, idx);
                    let after = match cx.next_sibling(el) {
                        Some(next) if cx.kind(next) == NodeKind::Text => (next, 0),
                        _ => (parent, idx.saturating_add(1)),
                    };
                    let (left, right) = if vl.block_rtl {
                        (
                            CaretPos {
                                bp: after,
                                affinity: CaretAffinity::Upstream,
                                x: *x_left,
                            },
                            CaretPos {
                                bp: before,
                                affinity: CaretAffinity::Downstream,
                                x: *x_right,
                            },
                        )
                    } else {
                        (
                            CaretPos {
                                bp: before,
                                affinity: CaretAffinity::Downstream,
                                x: *x_left,
                            },
                            CaretPos {
                                bp: after,
                                affinity: CaretAffinity::Upstream,
                                x: *x_right,
                            },
                        )
                    };
                    visual_boxes.push(VisualBox {
                        left,
                        right,
                        logical_start: before,
                        logical_end: after,
                        text: "\u{FFFC}".to_owned(),
                    });
                }
            }
        }

        let mut logical_order: Vec<usize> = (0..visual_boxes.len()).collect();
        logical_order.sort_by(|&a, &b| {
            cx.shadow_including_position(
                visual_boxes[a].logical_start,
                visual_boxes[b].logical_start,
            )
        });

        let (logical_start, logical_end) =
            if let (Some(&first), Some(&last)) = (logical_order.first(), logical_order.last()) {
                (
                    visual_boxes[first].logical_start,
                    visual_boxes[last].logical_end,
                )
            } else if let Some(empty_id) = vl.empty_block
                && let Some(el) = cx.node_by_id(empty_id)
            {
                ((el, 0), (el, 0))
            } else if let VisualLineEnd::Newline { node, offset } = vl.end
                && let Some(text) = cx.node_by_id(node)
            {
                ((text, offset), (text, offset))
            } else if let Some(after_nl) = prev_newline_after {
                (after_nl, after_nl)
            } else if let VisualLineEnd::Break(br_id) = vl.end
                && let Some(br) = cx.node_by_id(br_id)
                && let Some(parent) = cx.parent(br)
            {
                let p = (parent, child_index(cx, br));
                (p, p)
            } else {
                prev_newline_after = None;
                continue;
            };

        prev_newline_after = match vl.end {
            VisualLineEnd::Newline { node, offset } => cx
                .node_by_id(node)
                .map(|t| (t, offset.saturating_add(1).min(cx.node_length(t)))),
            _ => None,
        };

        out.push(NavLine {
            block_rtl: vl.block_rtl,
            rect: vl.rect,
            visual_boxes,
            logical_order,
            logical_start,
            logical_end,
            end: vl.end,
            starts_block: vl.starts_block,
        });
    }

    out
}

fn locate_position<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    lines: &[NavLine<'gc>],
    raw_bp: BoundaryPoint<'gc>,
    affinity: CaretAffinity,
) -> Option<CaretLocation> {
    // Normalize a boundary collapsed directly inside a `<br>` element (e.g.
    // `selection.collapse(br, 0)`) to the boundary immediately before `<br>`.
    let bp = if is_br(cx, raw_bp.0)
        && let Some(parent) = cx.parent(raw_bp.0)
    {
        (parent, child_index(cx, raw_bp.0))
    } else {
        raw_bp
    };

    // Pass 1: exact `(bp, affinity)` match on visual box edges (disambiguates
    // bidi run boundaries and soft-wrap line ends cleanly).
    for (li, line) in lines.iter().enumerate() {
        for slot in 0..=line.visual_boxes.len() {
            let left_match = slot > 0
                && same_bp(line.visual_boxes[slot.saturating_sub(1)].right.bp, bp)
                && line.visual_boxes[slot.saturating_sub(1)].right.affinity == affinity;
            let right_match = slot < line.visual_boxes.len()
                && same_bp(line.visual_boxes[slot].left.bp, bp)
                && line.visual_boxes[slot].left.affinity == affinity;
            if left_match || right_match {
                let logical_slot = logical_slot_for_bp(cx, doc, line, bp, Some(slot));
                return Some(CaretLocation {
                    line: li,
                    visual_slot: slot,
                    logical_slot,
                });
            }
        }
    }

    // Pass 2: exact `bp` match ignoring affinity (e.g. fresh script `collapse`
    // at end of line, before `<br>`, or on an empty line).
    for (li, line) in lines.iter().enumerate() {
        if line.visual_boxes.is_empty() {
            let matches_br = match line.end {
                VisualLineEnd::Break(br_id) => cx
                    .node_by_id(br_id)
                    .and_then(|br| cx.parent(br).map(|p| (p, child_index(cx, br))))
                    .is_some_and(|br_bp| same_bp(br_bp, bp)),
                _ => false,
            };
            if matches_br
                || same_bp(line.logical_start, bp)
                || same_flat_boundary(cx, doc, line.logical_start, bp)
            {
                return Some(CaretLocation {
                    line: li,
                    visual_slot: 0,
                    logical_slot: 0,
                });
            }
            continue;
        }
        for slot in 0..=line.visual_boxes.len() {
            let left_match =
                slot > 0 && same_bp(line.visual_boxes[slot.saturating_sub(1)].right.bp, bp);
            let right_match =
                slot < line.visual_boxes.len() && same_bp(line.visual_boxes[slot].left.bp, bp);
            if left_match || right_match {
                let logical_slot = logical_slot_for_bp(cx, doc, line, bp, Some(slot));
                return Some(CaretLocation {
                    line: li,
                    visual_slot: slot,
                    logical_slot,
                });
            }
        }
    }

    // Pass 3: flat-tree order snap (collapsed whitespace, element-level
    // `collapse(div, 0)`, or position before `<br>`).
    let target_fb = cx.to_flat_boundary(bp, doc);
    for (li, line) in lines.iter().enumerate() {
        let effective_end = match line.end {
            VisualLineEnd::Break(br_id) if line.visual_boxes.is_empty() => cx
                .node_by_id(br_id)
                .and_then(|br| cx.parent(br).map(|p| (p, child_index(cx, br))))
                .unwrap_or(line.logical_end),
            _ => line.logical_end,
        };
        let end_fb = cx.to_flat_boundary(effective_end, doc);
        let cmp_end = cx.flat_boundary_cmp(target_fb, end_fb);
        if cmp_end == Ordering::Greater {
            continue;
        }
        if line.visual_boxes.is_empty() {
            return Some(CaretLocation {
                line: li,
                visual_slot: 0,
                logical_slot: 0,
            });
        }
        let logical_slot = logical_slot_from_flat(cx, doc, line, target_fb);
        let visual_slot = visual_slot_from_logical(line, logical_slot);
        return Some(CaretLocation {
            line: li,
            visual_slot,
            logical_slot,
        });
    }

    // Past the very last rendered position: snap to end of last line.
    let last_idx = lines.len().checked_sub(1)?;
    let last = &lines[last_idx];
    let logical_slot = last.logical_order.len();
    let visual_slot = visual_slot_from_logical(last, logical_slot);
    Some(CaretLocation {
        line: last_idx,
        visual_slot,
        logical_slot,
    })
}

fn logical_slot_for_bp<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    line: &NavLine<'gc>,
    bp: BoundaryPoint<'gc>,
    hint_visual: Option<usize>,
) -> usize {
    if line.logical_order.is_empty() {
        return 0;
    }
    for lslot in 0..=line.logical_order.len() {
        let prev_ok = lslot > 0
            && same_bp(
                line.visual_boxes[line.logical_order[lslot.saturating_sub(1)]].logical_end,
                bp,
            );
        let next_ok = lslot < line.logical_order.len()
            && same_bp(
                line.visual_boxes[line.logical_order[lslot]].logical_start,
                bp,
            );
        if prev_ok || next_ok {
            return lslot;
        }
    }
    if let Some(vs) = hint_visual
        && vs < line.visual_boxes.len()
        && let Some(pos) = line.logical_order.iter().position(|&idx| idx == vs)
    {
        return pos;
    }
    let fb = cx.to_flat_boundary(bp, doc);
    logical_slot_from_flat(cx, doc, line, fb)
}

fn logical_slot_from_flat<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    line: &NavLine<'gc>,
    target_fb: FlatBoundary<'gc>,
) -> usize {
    for (lslot, &vi) in line.logical_order.iter().enumerate() {
        let start_fb = cx.to_flat_boundary(line.visual_boxes[vi].logical_start, doc);
        if cx.flat_boundary_cmp(target_fb, start_fb) != Ordering::Greater {
            return lslot;
        }
        let end_fb = cx.to_flat_boundary(line.visual_boxes[vi].logical_end, doc);
        if cx.flat_boundary_cmp(target_fb, end_fb) == Ordering::Less {
            return lslot;
        }
    }
    line.logical_order.len()
}

fn visual_slot_from_logical(line: &NavLine<'_>, logical_slot: usize) -> usize {
    if line.visual_boxes.is_empty() {
        return 0;
    }
    if let Some(&vi) = line.logical_order.get(logical_slot) {
        let b = &line.visual_boxes[vi];
        return if same_bp(b.left.bp, b.logical_start) {
            vi
        } else {
            vi.saturating_add(1)
        };
    }
    if let Some(&vi) = line.logical_order.get(logical_slot.saturating_sub(1)) {
        let b = &line.visual_boxes[vi];
        return if same_bp(b.right.bp, b.logical_end) {
            vi.saturating_add(1)
        } else {
            vi
        };
    }
    0
}

fn has_explicit_break_between(prev: &NavLine<'_>, next: &NavLine<'_>) -> bool {
    matches!(
        prev.end,
        VisualLineEnd::Break(_) | VisualLineEnd::Newline { .. }
    ) || next.starts_block
}

fn step_character<'gc>(
    cx: &ApiCx<'_, 'gc>,
    lines: &[NavLine<'gc>],
    loc: CaretLocation,
    direction: ModifyDirection,
) -> Option<(BoundaryPoint<'gc>, CaretAffinity)> {
    let line = &lines[loc.line];
    match direction {
        ModifyDirection::Forward => {
            if loc.logical_slot < line.logical_order.len() {
                let b = &line.visual_boxes[line.logical_order[loc.logical_slot]];
                return Some((b.logical_end, CaretAffinity::Upstream));
            }
            // If this line ends with `<br>` followed directly by a `#text` node
            // starting with a preserved `\n` whose empty line emitted no run,
            // stepping forward over `<br>` lands at `(next_text, 0)`.
            if let VisualLineEnd::Break(br_id) = line.end
                && let Some(br) = cx.node_by_id(br_id)
                && let Some(next_sib) = cx.next_sibling(br)
                && cx.kind(next_sib) == NodeKind::Text
                && let Some(data) = cx.text_data(next_sib)
                && data.borrow().to_str().starts_with('\n')
            {
                return Some(((next_sib, 0), CaretAffinity::Downstream));
            }
            // At end of line: cross into next line.
            if let Some(next_idx) = loc.line.checked_add(1).filter(|&i| i < lines.len()) {
                let next = &lines[next_idx];
                if has_explicit_break_between(line, next) {
                    return Some((next.logical_start, CaretAffinity::Downstream));
                }
                // Soft wrap: step across first grapheme on the next line.
                if let Some(&vi) = next.logical_order.first() {
                    return Some((next.visual_boxes[vi].logical_end, CaretAffinity::Upstream));
                }
                return Some((next.logical_start, CaretAffinity::Downstream));
            }
            // Trailing newline with no following visual line in layout: step
            // right past the newline character.
            if let VisualLineEnd::Newline { node, offset } = line.end
                && let Some(prev_node) = Some(line.logical_end.0)
                && matches!(line.logical_end, (_, off) if off <= offset)
            {
                let _ = node;
                return Some((
                    (prev_node, offset.saturating_add(1)),
                    CaretAffinity::Downstream,
                ));
            }
            None
        }
        ModifyDirection::Backward => {
            if loc.logical_slot > 0 {
                let b = &line.visual_boxes[line.logical_order[loc.logical_slot.saturating_sub(1)]];
                return Some((b.logical_start, CaretAffinity::Downstream));
            }
            if let Some(prev_idx) = loc.line.checked_sub(1) {
                let prev = &lines[prev_idx];
                if has_explicit_break_between(prev, line) {
                    return Some((prev.logical_end, CaretAffinity::Upstream));
                }
                if let Some(&vi) = prev.logical_order.last() {
                    return Some((
                        prev.visual_boxes[vi].logical_start,
                        CaretAffinity::Downstream,
                    ));
                }
                return Some((prev.logical_end, CaretAffinity::Upstream));
            }
            None
        }
        ModifyDirection::Right => {
            if loc.visual_slot < line.visual_boxes.len() {
                let p = line.visual_boxes[loc.visual_slot].right;
                return Some((p.bp, p.affinity));
            }
            // Past visual right edge of line: advance to adjacent line in the
            // block's base direction (LTR -> next line, RTL -> previous line).
            if line.block_rtl {
                step_to_previous_line_visual(lines, loc.line, false)
            } else {
                step_to_next_line_visual(lines, loc.line, true)
            }
        }
        ModifyDirection::Left => {
            if loc.visual_slot > 0 {
                let p = line.visual_boxes[loc.visual_slot.saturating_sub(1)].left;
                return Some((p.bp, p.affinity));
            }
            if line.block_rtl {
                step_to_next_line_visual(lines, loc.line, false)
            } else {
                step_to_previous_line_visual(lines, loc.line, true)
            }
        }
    }
}

fn step_to_next_line_visual<'gc>(
    lines: &[NavLine<'gc>],
    cur_idx: usize,
    enter_from_left: bool,
) -> Option<(BoundaryPoint<'gc>, CaretAffinity)> {
    let next_idx = cur_idx.checked_add(1).filter(|&i| i < lines.len())?;
    let cur = &lines[cur_idx];
    let next = &lines[next_idx];
    if has_explicit_break_between(cur, next) || next.visual_boxes.is_empty() {
        return Some((next.logical_start, CaretAffinity::Downstream));
    }
    let p = if enter_from_left {
        next.visual_boxes[0].right
    } else {
        next.visual_boxes[next.visual_boxes.len().saturating_sub(1)].left
    };
    Some((p.bp, p.affinity))
}

fn step_to_previous_line_visual<'gc>(
    lines: &[NavLine<'gc>],
    cur_idx: usize,
    enter_from_right: bool,
) -> Option<(BoundaryPoint<'gc>, CaretAffinity)> {
    let prev_idx = cur_idx.checked_sub(1)?;
    let prev = &lines[prev_idx];
    let cur = &lines[cur_idx];
    if has_explicit_break_between(prev, cur) || prev.visual_boxes.is_empty() {
        return Some((prev.logical_end, CaretAffinity::Upstream));
    }
    let p = if enter_from_right {
        prev.visual_boxes[prev.visual_boxes.len().saturating_sub(1)].left
    } else {
        prev.visual_boxes[0].right
    };
    Some((p.bp, p.affinity))
}

fn line_boundary<'gc>(
    line: &NavLine<'gc>,
    direction: ModifyDirection,
) -> (BoundaryPoint<'gc>, CaretAffinity) {
    let to_end = match direction {
        ModifyDirection::Forward => true,
        ModifyDirection::Backward => false,
        ModifyDirection::Right => !line.block_rtl,
        ModifyDirection::Left => line.block_rtl,
    };
    if to_end {
        (line.logical_end, CaretAffinity::Upstream)
    } else {
        (line.logical_start, CaretAffinity::Downstream)
    }
}

fn step_vertical_line<'gc>(
    lines: &[NavLine<'gc>],
    loc: CaretLocation,
    direction: ModifyDirection,
    preferred_x: Option<f32>,
    page_height: Option<f32>,
) -> Option<(BoundaryPoint<'gc>, CaretAffinity, f32)> {
    let down = matches!(direction, ModifyDirection::Forward | ModifyDirection::Right);
    let cur = &lines[loc.line];
    let target_x = preferred_x.unwrap_or_else(|| cur.visual_x_of_slot(loc.visual_slot));

    let dest_idx = if let Some(page_h) = page_height {
        let cur_y = cur.rect.y;
        if down {
            let mut best = None;
            for (i, line) in lines.iter().enumerate().skip(loc.line.saturating_add(1)) {
                if line.rect.y > cur_y + 1.0 {
                    best = Some(i);
                    if line.rect.y - cur_y >= page_h {
                        break;
                    }
                }
            }
            best.or_else(|| {
                (loc.line.saturating_add(1) < lines.len()).then_some(lines.len().saturating_sub(1))
            })?
        } else {
            let mut best = None;
            for i in (0..loc.line).rev() {
                if lines[i].rect.y < cur_y - 1.0 {
                    best = Some(i);
                    if cur_y - lines[i].rect.y >= page_h {
                        break;
                    }
                }
            }
            best.or_else(|| (loc.line > 0).then_some(0))?
        }
    } else if down {
        // Prefer the first subsequent visual line strictly below the current
        // line's Y (handling flex-row/grid columns cleanly), falling back to
        // immediate next line.
        let mut found = None;
        for (i, line) in lines.iter().enumerate().skip(loc.line.saturating_add(1)) {
            if line.rect.y > cur.rect.y + 1.0 {
                found = Some(i);
                break;
            }
        }
        found.or_else(|| {
            let next = loc.line.saturating_add(1);
            (next < lines.len()).then_some(next)
        })?
    } else {
        let mut found = None;
        for i in (0..loc.line).rev() {
            if lines[i].rect.bottom() < cur.rect.bottom() - 1.0 {
                found = Some(i);
                break;
            }
        }
        found.or_else(|| loc.line.checked_sub(1))?
    };

    if dest_idx == loc.line {
        return None;
    }
    let (bp, affinity) = lines[dest_idx].caret_for_x(target_x);
    Some((bp, affinity, target_x))
}

/// Flattened rendered text stream over all `lines` for UAX #29 word and
/// sentence segmentation, mapping every UTF-8 byte boundary back to its exact
/// DOM boundary point.
struct LogicalTextStream<'gc> {
    text: String,
    /// `(byte_offset, bp, affinity)` ordered by ascending `byte_offset`.
    stops: Vec<(usize, BoundaryPoint<'gc>, CaretAffinity)>,
    focus_byte: usize,
}

fn build_logical_stream<'gc>(lines: &[NavLine<'gc>], loc: CaretLocation) -> LogicalTextStream<'gc> {
    let mut text = String::new();
    let mut stops: Vec<(usize, BoundaryPoint<'gc>, CaretAffinity)> = Vec::new();
    let mut focus_byte = 0usize;

    for (li, line) in lines.iter().enumerate() {
        if li > 0 && has_explicit_break_between(&lines[li.saturating_sub(1)], line) {
            text.push('\n');
            stops.push((text.len(), line.logical_start, CaretAffinity::Downstream));
        } else if stops.is_empty() {
            stops.push((0, line.logical_start, CaretAffinity::Downstream));
        }

        if line.logical_order.is_empty() {
            if li == loc.line {
                focus_byte = text.len();
            }
            continue;
        }

        for (lslot, &vi) in line.logical_order.iter().enumerate() {
            if li == loc.line && lslot == loc.logical_slot {
                focus_byte = text.len();
            }
            let b = &line.visual_boxes[vi];
            if stops.last().is_none_or(|(off, _, _)| *off != text.len()) {
                stops.push((text.len(), b.logical_start, CaretAffinity::Downstream));
            } else if let Some(last) = stops.last_mut() {
                // Prefer the start of the upcoming text box at a boundary so
                // word/sentence starts land cleanly on the word's text node.
                if lslot == 0 || !same_bp(last.1, b.logical_start) {
                    // Only overwrite when we are starting a new word/non-space
                    // token or at line start.
                    if !b.text.chars().all(char::is_whitespace) {
                        last.1 = b.logical_start;
                        last.2 = CaretAffinity::Downstream;
                    }
                }
            }
            text.push_str(&b.text);
            stops.push((text.len(), b.logical_end, CaretAffinity::Upstream));
        }
        if li == loc.line && loc.logical_slot >= line.logical_order.len() {
            focus_byte = text.len();
        }
    }

    LogicalTextStream {
        text,
        stops,
        focus_byte,
    }
}

impl<'gc> LogicalTextStream<'gc> {
    fn resolve(
        &self,
        byte_pos: usize,
        prefer_end: bool,
    ) -> Option<(BoundaryPoint<'gc>, CaretAffinity)> {
        if self.stops.is_empty() {
            return None;
        }
        let idx = self.stops.partition_point(|&(off, _, _)| off < byte_pos);
        if let Some(&(off, bp, aff)) = self.stops.get(idx)
            && off == byte_pos
        {
            if prefer_end && idx > 0 && self.stops[idx.saturating_sub(1)].0 == byte_pos {
                let prev = self.stops[idx.saturating_sub(1)];
                return Some((prev.1, prev.2));
            }
            return Some((bp, aff));
        }
        let fallback = idx
            .saturating_sub(1)
            .min(self.stops.len().saturating_sub(1));
        let (_, bp, aff) = self.stops[fallback];
        Some((bp, aff))
    }
}

fn resolve_logical_forward(direction: ModifyDirection, block_rtl: bool) -> bool {
    match direction {
        ModifyDirection::Forward => true,
        ModifyDirection::Backward => false,
        ModifyDirection::Right => !block_rtl,
        ModifyDirection::Left => block_rtl,
    }
}

fn step_word<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    lines: &[NavLine<'gc>],
    loc: CaretLocation,
    direction: ModifyDirection,
) -> Option<(BoundaryPoint<'gc>, CaretAffinity)> {
    let forward = resolve_logical_forward(direction, lines[loc.line].block_rtl);
    let stream = build_logical_stream(lines, loc);
    if stream.text.is_empty() {
        return Some((lines[loc.line].logical_start, CaretAffinity::Downstream));
    }
    let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(&stream.text).collect();
    let target_byte = if forward {
        let mut idx = boundaries.partition_point(|&b| b <= stream.focus_byte);
        let mut chosen = stream.text.len();
        while idx < boundaries.len() {
            let end = boundaries[idx];
            let start = idx
                .checked_sub(1)
                .map_or(stream.focus_byte, |p| boundaries[p].max(stream.focus_byte));
            if start < end {
                let piece = &stream.text[start..end];
                if !piece.chars().all(char::is_whitespace) {
                    chosen = end;
                    break;
                }
            }
            idx = idx.saturating_add(1);
        }
        chosen
    } else {
        let mut idx = boundaries.partition_point(|&b| b < stream.focus_byte);
        let mut chosen = 0usize;
        while idx > 0 {
            idx = idx.saturating_sub(1);
            let start = boundaries[idx];
            let end = boundaries
                .get(idx.saturating_add(1))
                .copied()
                .unwrap_or(stream.focus_byte)
                .min(stream.focus_byte);
            if start < end {
                let piece = &stream.text[start..end];
                if !piece.chars().all(char::is_whitespace) {
                    chosen = start;
                    break;
                }
            }
        }
        chosen
    };
    stream.resolve(target_byte, forward)
}

fn step_sentence<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    lines: &[NavLine<'gc>],
    loc: CaretLocation,
    direction: ModifyDirection,
    boundary_only: bool,
) -> Option<(BoundaryPoint<'gc>, CaretAffinity)> {
    let forward = resolve_logical_forward(direction, lines[loc.line].block_rtl);
    let stream = build_logical_stream(lines, loc);
    if stream.text.is_empty() {
        return Some((lines[loc.line].logical_start, CaretAffinity::Downstream));
    }
    let seg = SentenceSegmenter::new(SentenceBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(&stream.text).collect();
    let target_byte = if forward {
        if boundary_only {
            let mut idx = boundaries.partition_point(|&b| b <= stream.focus_byte);
            if idx < boundaries.len() {
                let mut end = boundaries[idx];
                while end > stream.focus_byte
                    && stream.text[..end].ends_with(|c: char| c.is_whitespace())
                {
                    if let Some(ch) = stream.text[..end].chars().next_back() {
                        end = end.saturating_sub(ch.len_utf8());
                    } else {
                        break;
                    }
                }
                if end == stream.focus_byte && idx.saturating_add(1) < boundaries.len() {
                    idx = idx.saturating_add(1);
                    end = boundaries[idx];
                }
                end
            } else {
                stream.text.len()
            }
        } else {
            let idx = boundaries.partition_point(|&b| b <= stream.focus_byte);
            boundaries.get(idx).copied().unwrap_or(stream.text.len())
        }
    } else {
        let idx = boundaries.partition_point(|&b| b < stream.focus_byte);
        idx.checked_sub(1)
            .and_then(|p| boundaries.get(p).copied())
            .unwrap_or(0)
    };
    stream.resolve(target_byte, forward)
}

fn paragraph_bounds(lines: &[NavLine<'_>], line_idx: usize) -> (usize, usize) {
    let mut start = line_idx;
    while start > 0 && !has_explicit_break_between(&lines[start.saturating_sub(1)], &lines[start]) {
        start = start.saturating_sub(1);
    }
    let mut end = line_idx;
    while end.saturating_add(1) < lines.len()
        && !has_explicit_break_between(&lines[end], &lines[end.saturating_add(1)])
    {
        end = end.saturating_add(1);
    }
    (start, end)
}

fn step_paragraph<'gc>(
    lines: &[NavLine<'gc>],
    loc: CaretLocation,
    direction: ModifyDirection,
    boundary_only: bool,
    preferred_x: Option<f32>,
) -> (BoundaryPoint<'gc>, CaretAffinity, Option<f32>) {
    let forward = resolve_logical_forward(direction, lines[loc.line].block_rtl);
    let (p_start, p_end) = paragraph_bounds(lines, loc.line);
    if boundary_only {
        return if forward {
            (lines[p_end].logical_end, CaretAffinity::Upstream, None)
        } else {
            (
                lines[p_start].logical_start,
                CaretAffinity::Downstream,
                None,
            )
        };
    }
    let target_x = preferred_x.unwrap_or_else(|| lines[loc.line].visual_x_of_slot(loc.visual_slot));
    if forward {
        if let Some(next_start) = p_end.checked_add(1).filter(|&i| i < lines.len()) {
            let (bp, aff) = lines[next_start].caret_for_x(target_x);
            return (bp, aff, Some(target_x));
        }
        (lines[p_end].logical_end, CaretAffinity::Upstream, None)
    } else {
        if let Some(prev_end) = p_start.checked_sub(1) {
            let (bp, aff) = lines[prev_end].caret_for_x(target_x);
            return (bp, aff, Some(target_x));
        }
        (
            lines[p_start].logical_start,
            CaretAffinity::Downstream,
            None,
        )
    }
}

fn document_boundary<'gc>(
    lines: &[NavLine<'gc>],
    loc: CaretLocation,
    direction: ModifyDirection,
) -> (BoundaryPoint<'gc>, CaretAffinity) {
    let forward = resolve_logical_forward(direction, lines[loc.line].block_rtl);
    if forward {
        let last = &lines[lines.len().saturating_sub(1)];
        (last.logical_end, CaretAffinity::Upstream)
    } else {
        (lines[0].logical_start, CaretAffinity::Downstream)
    }
}

/// Safe DOM-only fallback when `NoLayout` is attached (or no visible boxes
/// exist yet), clamping within `scope` (editing host) or `doc`.
#[expect(
    clippy::too_many_arguments,
    reason = "DOM-only fallback handles the same selection endpoints and modify parameters without layout"
)]
fn compute_dom_fallback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    scope: Option<NodeRef<'gc>>,
    anchor: BoundaryPoint<'gc>,
    focus: BoundaryPoint<'gc>,
    sel_start: BoundaryPoint<'gc>,
    sel_end: BoundaryPoint<'gc>,
    alter: ModifyAlter,
    direction: ModifyDirection,
    granularity: ModifyGranularity,
) -> Option<ComputedSelection<'gc>> {
    let root = scope.unwrap_or_else(|| cx.root_node(anchor.0, false));
    let mut texts: Vec<NodeRef<'gc>> = Vec::new();
    collect_dom_texts(cx, root, scope.is_some(), &mut texts);
    if texts.is_empty() {
        return None;
    }

    let forward = matches!(direction, ModifyDirection::Forward | ModifyDirection::Right);
    let origin = if alter == ModifyAlter::Extend || same_bp(sel_start, sel_end) {
        focus
    } else if forward {
        sel_end
    } else {
        sel_start
    };

    let mut full = String::new();
    let mut stops: Vec<(usize, BoundaryPoint<'gc>)> = Vec::new();
    let origin_fb = cx.to_flat_boundary(origin, doc);
    let mut focus_byte = 0usize;
    let mut found_focus = false;

    for &t in &texts {
        let Some(data_cell) = cx.text_data(t) else {
            continue;
        };
        let data_ref = data_cell.borrow();
        let data = data_ref.to_str();
        let mut u16_off = 0u32;
        for g_start in GraphemeClusterSegmenter::new().segment_str(&data) {
            let b_off = full.len().saturating_add(g_start);
            let bp = (t, u16_off);
            if !found_focus {
                let fb = cx.to_flat_boundary(bp, doc);
                if cx.flat_boundary_cmp(fb, origin_fb) != Ordering::Less {
                    focus_byte = b_off;
                    found_focus = true;
                }
            }
            stops.push((b_off, bp));
            if g_start < data.len() {
                let next_char_end = GraphemeClusterSegmenter::new()
                    .segment_str(&data[g_start..])
                    .nth(1)
                    .map_or(data.len(), |rel| g_start.saturating_add(rel));
                u16_off = u16_off.saturating_add(utf16_len(&data[g_start..next_char_end]));
            }
        }
        full.push_str(&data);
    }
    if !found_focus {
        focus_byte = full.len();
    }
    if stops.is_empty() {
        return None;
    }

    let target_byte = match granularity {
        ModifyGranularity::Character => {
            if alter == ModifyAlter::Move && !same_bp(sel_start, sel_end) {
                let bp = if forward { sel_end } else { sel_start };
                return Some((bp, bp, false, CaretAffinity::Downstream, None));
            }
            let pos = stops.partition_point(|&(b, _)| b < focus_byte);
            if forward {
                stops
                    .get(pos.saturating_add(1))
                    .map_or(full.len(), |&(b, _)| b)
            } else {
                pos.checked_sub(1).map_or(0, |i| stops[i].0)
            }
        }
        ModifyGranularity::Word => {
            let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
            let bounds: Vec<usize> = seg.segment_str(&full).collect();
            if forward {
                let mut idx = bounds.partition_point(|&b| b <= focus_byte);
                let mut chosen = full.len();
                while idx < bounds.len() {
                    let end = bounds[idx];
                    let start = idx
                        .checked_sub(1)
                        .map_or(focus_byte, |p| bounds[p].max(focus_byte));
                    if start < end && !full[start..end].chars().all(char::is_whitespace) {
                        chosen = end;
                        break;
                    }
                    idx = idx.saturating_add(1);
                }
                chosen
            } else {
                let mut idx = bounds.partition_point(|&b| b < focus_byte);
                let mut chosen = 0usize;
                while idx > 0 {
                    idx = idx.saturating_sub(1);
                    let start = bounds[idx];
                    let end = bounds
                        .get(idx.saturating_add(1))
                        .copied()
                        .unwrap_or(focus_byte)
                        .min(focus_byte);
                    if start < end && !full[start..end].chars().all(char::is_whitespace) {
                        chosen = start;
                        break;
                    }
                }
                chosen
            }
        }
        _ => {
            if forward {
                full.len()
            } else {
                0
            }
        }
    };

    let idx = stops
        .partition_point(|&(b, _)| b < target_byte)
        .min(stops.len().saturating_sub(1));
    let target_bp = stops[idx].1;
    match alter {
        ModifyAlter::Move => Some((target_bp, target_bp, false, CaretAffinity::Downstream, None)),
        ModifyAlter::Extend => {
            let (s, e, b) = order_points(cx, anchor, target_bp);
            Some((s, e, b, CaretAffinity::Downstream, None))
        }
    }
}

fn collect_dom_texts<'gc>(
    cx: &ApiCx<'_, 'gc>,
    root: NodeRef<'gc>,
    editable_only: bool,
    out: &mut Vec<NodeRef<'gc>>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if editable_only && !cx.is_editable(node) {
            continue;
        }
        if cx.kind(node) == NodeKind::Text {
            out.push(node);
            continue;
        }
        let mut children: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.first_child(node), |&c| cx.next_sibling(c)).collect();
        children.reverse();
        stack.extend(children);
    }
}

fn order_points<'gc>(
    cx: &ApiCx<'_, 'gc>,
    anchor: BoundaryPoint<'gc>,
    focus: BoundaryPoint<'gc>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>, bool) {
    match cx.shadow_including_position(anchor, focus) {
        Ordering::Greater => (focus, anchor, true),
        Ordering::Less | Ordering::Equal => (anchor, focus, false),
    }
}

fn same_bp<'gc>(a: BoundaryPoint<'gc>, b: BoundaryPoint<'gc>) -> bool {
    Gc::ptr_eq(a.0, b.0) && a.1 == b.1
}

/// Whether `a` and `b` denote the exact same visual position with zero content
/// between them (e.g. `(div, 0)` right before `#text` and `(#text, 0)`).
fn visually_equivalent<'gc>(
    cx: &ApiCx<'_, 'gc>,
    a: BoundaryPoint<'gc>,
    b: BoundaryPoint<'gc>,
) -> bool {
    if same_bp(a, b) {
        return true;
    }
    let child_at = |parent: NodeRef<'gc>, idx: u32| -> Option<NodeRef<'gc>> {
        let i = usize::try_from(idx).ok()?;
        std::iter::successors(cx.first_child(parent), |&c| cx.next_sibling(c)).nth(i)
    };
    let normalize = |bp: BoundaryPoint<'gc>| -> BoundaryPoint<'gc> {
        if cx.kind(bp.0) == NodeKind::Element {
            if let Some(after) = child_at(bp.0, bp.1)
                && cx.kind(after) == NodeKind::Text
            {
                return (after, 0);
            }
            if let Some(prev_idx) = bp.1.checked_sub(1)
                && let Some(before) = child_at(bp.0, prev_idx)
                && cx.kind(before) == NodeKind::Text
            {
                return (before, cx.node_length(before));
            }
        }
        bp
    };
    same_bp(normalize(a), normalize(b))
}

fn is_br<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.qualified_name(node).is_some_and(|name| {
        name.namespace() == dom::names::HTML_NAMESPACE && name.local() == dom::names::local::BR
    })
}

fn same_flat_boundary<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    a: BoundaryPoint<'gc>,
    b: BoundaryPoint<'gc>,
) -> bool {
    let fa = cx.to_flat_boundary(a, doc);
    let fb = cx.to_flat_boundary(b, doc);
    cx.flat_boundary_cmp(fa, fb) == Ordering::Equal
}

fn child_index<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> u32 {
    let mut index = 0u32;
    let mut prev = cx.previous_sibling(node);
    while let Some(p) = prev {
        index = index.saturating_add(1);
        prev = cx.previous_sibling(p);
    }
    index
}

fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

fn utf16_to_byte(s: &str, unit: u32) -> usize {
    let mut units = 0u32;
    for (byte, ch) in s.char_indices() {
        if units >= unit {
            return byte;
        }
        units = units.saturating_add(u32::try_from(ch.len_utf16()).unwrap_or(2));
    }
    s.len()
}
