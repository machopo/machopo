//! Where a caret can first be in an editing host, as laid out: the first
//! of Blink's visually equivalent candidates (`IsVisuallyEquivalentCandidate`)
//! going forward from its start (`FirstPositionInOrBeforeNode`, made
//! canonical by `CanonicalPositionOf`), what `Element::UpdateSelectionOnFocus`
//! collapses the selection at. A candidate is, in tree order: before the
//! first character of a visible text that didn't collapse away (or a line
//! break its style keeps), before a `<br>`, before an element whose content
//! a caret can't be in (`EditingIgnoresContent`) or a table, or at the
//! start of a box with height and no candidate in it. Something not
//! editable ends the search at the start of its parent (Chrome passes the
//! empty inline elements before it back to there), as the candidate must
//! stay in the host's editable content.

use computed_style::{Display, TableDisplay, UserSelect};
use dom::{Cx, NodeKind, NodeRef, names};
use gfx::{CaretAffinity, NodeId, PointF};

use crate::{
    BoxFragment, BoxTree, LineEndKind, LineFragment, NodeIdHashMap, NodeIdHashSet, ScrollOffsets,
    StickyOffsets, TextFragment,
};

/// A text of the host as laid out: its first character on a line, and
/// whether it is visible and keeps its line breaks.
struct LaidOutText {
    first: Option<u32>,
    visible: bool,
    keeps_newlines: bool,
}

/// An element of the host with a box: the height of its block box (0 for
/// an inline box), whether it is a table (Blink's `IsDisplayInsideTable`:
/// a caret goes before it, not into its cells), and whether its visible
/// style keeps line breaks (what a text of only line breaks in it, which
/// lays out no run, shows).
#[derive(Default)]
struct LaidOutElement {
    height: f32,
    table: bool,
    keeps_newlines: bool,
}

/// What the fragments say of the host's nodes.
#[derive(Default)]
struct LaidOut {
    texts: NodeIdHashMap<LaidOutText>,
    elements: NodeIdHashMap<LaidOutElement>,
}

impl LaidOut {
    fn find(layout_view: &BoxFragment, wanted: &NodeIdHashSet) -> Self {
        let mut out = Self::default();
        out.add(layout_view, wanted);
        out
    }

    fn add(&mut self, fragment: &BoxFragment, wanted: &NodeIdHashSet) {
        if let Some(node) = fragment.node
            && wanted.contains(&node)
            && fragment.pseudo.is_none()
        {
            let element = self.elements.entry(node).or_default();
            element.height = element.height.max(fragment.size.height);
            element.table |= matches!(
                fragment.style.display,
                Display::Table(TableDisplay::Table) | Display::InlineTable
            );
            element.keeps_newlines |= keeps_newlines(&fragment.style);
        }
        for line in &fragment.lines {
            for inline in &line.boxes {
                if wanted.contains(&inline.node) && inline.pseudo.is_none() {
                    self.elements.entry(inline.node).or_default().keeps_newlines |=
                        keeps_newlines(&inline.style);
                }
            }
            for run in &line.runs {
                let Some((node, _)) = &run.source else {
                    continue;
                };
                if !wanted.contains(node) {
                    continue;
                }
                let first = run.first_cluster_start();
                let text = self.texts.entry(*node).or_insert(LaidOutText {
                    first: None,
                    visible: false,
                    keeps_newlines: false,
                });
                text.first = match (text.first, first) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                text.visible |= run.style().is_visible();
                text.keeps_newlines |= run.style().white_space_collapse.preserves_newlines();
            }
        }
        for child in &fragment.children {
            self.add(&child.fragment, wanted);
        }
    }
}

/// The first place a caret can be in `host`, laid out as `layout_view`
/// (`box_tree` its boxes): a text and an offset in it, or a parent and the
/// index of a child it is before (its children's count: after them); the
/// host's start if there is none.
pub fn first_caret_position<'gc>(
    cx: &Cx<'_, 'gc>,
    box_tree: &BoxTree,
    layout_view: &BoxFragment,
    host: NodeRef<'gc>,
) -> (NodeRef<'gc>, u32) {
    let mut wanted = NodeIdHashSet::default();
    let mut stack = vec![host];
    while let Some(node) = stack.pop() {
        wanted.insert(cx.node_id(node));
        stack.extend(std::iter::successors(cx.first_child(node), |child| {
            cx.next_sibling(*child)
        }));
    }
    let laid_out = LaidOut::find(layout_view, &wanted);
    let search = Search {
        cx,
        box_tree,
        laid_out: &laid_out,
    };
    search.within(host).unwrap_or((host, 0))
}

struct Search<'a, 'b, 'gc> {
    cx: &'a Cx<'b, 'gc>,
    box_tree: &'a BoxTree,
    laid_out: &'a LaidOut,
}

impl<'gc> Search<'_, '_, 'gc> {
    /// The first candidate in `parent`'s content, in tree order.
    fn within(&self, parent: NodeRef<'gc>) -> Option<(NodeRef<'gc>, u32)> {
        let cx = self.cx;
        let mut index = 0u32;
        let mut child = cx.first_child(parent);
        while let Some(node) = child {
            if let Some(found) = self.at(parent, index, node) {
                return Some(found);
            }
            child = cx.next_sibling(node);
            index = index.saturating_add(1);
        }
        None
    }

    /// The first candidate at `node`, `parent`'s child at `index`, or in it.
    fn at(
        &self,
        parent: NodeRef<'gc>,
        index: u32,
        node: NodeRef<'gc>,
    ) -> Option<(NodeRef<'gc>, u32)> {
        let cx = self.cx;
        let id = cx.node_id(node);
        match cx.kind(node) {
            NodeKind::Text => {
                let Some(text) = self.laid_out.texts.get(&id) else {
                    // Only line breaks its parent's style keeps: a line of
                    // its own, though no run.
                    let parent = self.laid_out.elements.get(&cx.node_id(parent))?;
                    return parent
                        .keeps_newlines
                        .then(|| first_newline(cx, node))
                        .flatten()
                        .map(|first| (node, first));
                };
                let text = Some(text).filter(|text| text.visible)?;
                // A line break the style keeps is a character laid out
                // (before the first run's clusters, on a line of its own).
                let newline = text
                    .keeps_newlines
                    .then(|| first_newline(cx, node))
                    .flatten();
                let first = match (text.first, newline) {
                    (Some(a), Some(b)) => a.min(b),
                    (a, b) => a.or(b)?,
                };
                Some((node, first))
            }
            NodeKind::Element => {
                let is_br = cx.qualified_name(node).is_some_and(|name| {
                    name.namespace() == names::HTML_NAMESPACE && name.local() == names::local::BR
                });
                if is_br {
                    return self.box_tree.is_rendered(id).then_some((parent, index));
                }
                let element = self.laid_out.elements.get(&id)?;
                if !cx.is_editable(node) {
                    return Some((parent, 0));
                }
                if cx.editing_ignores_content(node) || element.table {
                    return Some((parent, index));
                }
                if let Some(found) = self.within(node) {
                    return Some(found);
                }
                // A box with height and nothing laid out in it (Blink's
                // `HasRenderedNonAnonymousDescendantsWithHeight`).
                (element.height > 0.0).then_some((node, 0))
            }
            _ => None,
        }
    }
}

/// Whether `style` is visible and keeps line breaks.
fn keeps_newlines(style: &computed_style::ComputedStyle) -> bool {
    style.is_visible() && style.white_space_collapse.preserves_newlines()
}

/// The offset of `text`'s first line feed, if it has one.
fn first_newline<'gc>(cx: &Cx<'_, 'gc>, text: NodeRef<'gc>) -> Option<u32> {
    let data = cx.text_data(text)?;
    let data = data.borrow();
    let data = data.to_str();
    let byte = data.find('\n')?;
    Some(u32::try_from(data[..byte].encode_utf16().count()).unwrap_or(u32::MAX))
}

/// Visual line UTF-16 span of `text_node` on `line`: `(start, end, ends_with_newline)`,
/// where `end` stops before a trailing preserved `\n` so `Home`/`End` and clicks
/// on a newline-terminated line stay on that line.
fn line_span(line: &LineFragment, text_node: NodeId, text_len: u32) -> (u32, u32, bool) {
    let mut start = u32::MAX;
    let mut end = 0u32;
    let mut any = false;
    for run in &line.runs {
        if let Some((node, source)) = &run.source
            && *node == text_node
        {
            start = start.min(source.start);
            end = end.max(source.end);
            any = true;
        }
    }
    if !any {
        return (text_len, text_len, false);
    }
    if let Some(LineEndKind::Newline { text, offset }) =
        line.end.as_ref().map(|e| e.kind(&line.runs))
        && text == text_node
    {
        return (start.min(offset), offset.min(text_len), true);
    }
    (start.min(text_len), end.min(text_len), false)
}

/// Horizontal hit-test on `line` for `text_node` at border-box local X `x`.
fn line_offset_for_x(
    line: &LineFragment,
    text_node: NodeId,
    text_len: u32,
    x: f32,
) -> (u32, CaretAffinity) {
    let runs: Vec<&TextFragment> = line
        .runs
        .iter()
        .filter(|run| run.source.as_ref().is_some_and(|(n, _)| *n == text_node))
        .collect();
    if runs.is_empty() {
        return (text_len, CaretAffinity::Downstream);
    }
    let chosen = runs
        .iter()
        .copied()
        .find(|run| x >= run.x && x <= run.x + run.advance)
        .unwrap_or_else(|| {
            if x <= runs[0].x {
                runs[0]
            } else if let Some(&last) = runs.last()
                && x >= last.x + last.advance
            {
                last
            } else {
                runs.iter()
                    .copied()
                    .min_by(|a, b| {
                        let dist = |run: &TextFragment| {
                            let end = run.x + run.advance;
                            if x < run.x {
                                run.x - x
                            } else if x > end {
                                x - end
                            } else {
                                0.0
                            }
                        };
                        dist(a).total_cmp(&dist(b))
                    })
                    .unwrap_or(runs[0])
            }
        });
    let (mut offset, mut affinity) = chosen
        .offset_for_x(x)
        .unwrap_or((0, CaretAffinity::Downstream));
    if let Some(LineEndKind::Newline { text, offset: nl }) =
        line.end.as_ref().map(|e| e.kind(&line.runs))
        && text == text_node
        && offset > nl
    {
        offset = nl;
        affinity = CaretAffinity::Upstream;
    }
    (offset.min(text_len), affinity)
}

/// Border-box local X coordinate of `offset` on `line` for `text_node`.
fn caret_x_on_line(line: &LineFragment, text_node: NodeId, offset: u32) -> f32 {
    let mut ending: Option<&TextFragment> = None;
    let mut last: Option<&TextFragment> = None;
    for run in &line.runs {
        let Some((node, source)) = &run.source else {
            continue;
        };
        if *node != text_node {
            continue;
        }
        last = Some(run);
        if source.start <= offset && offset < source.end {
            return run.x_range(offset, offset).0;
        }
        if offset == source.end {
            ending = Some(run);
        }
    }
    if let Some(run) = ending.or(last) {
        return run.x_range(offset, offset).0;
    }
    line.rect.x
}

/// Finds which visible visual line `(index, start, end)` contains `(offset, affinity)`.
fn find_visual_line(
    lines: &[&LineFragment],
    text_node: NodeId,
    text_len: u32,
    offset: u32,
    affinity: CaretAffinity,
) -> Option<(usize, u32, u32)> {
    let last_idx = lines.len().checked_sub(1)?;
    let offset = offset.min(text_len);
    for (idx, line) in lines.iter().enumerate() {
        let (start, end, ends_with_newline) = line_span(line, text_node, text_len);
        let matches = match affinity {
            CaretAffinity::Upstream => start <= offset && offset <= end,
            CaretAffinity::Downstream => {
                start <= offset
                    && (offset < end || (offset == end && (ends_with_newline || idx == last_idx)))
            }
        };
        if matches {
            return Some((idx, start, end));
        }
    }
    let (start, end, _) = line_span(lines[last_idx], text_node, text_len);
    Some((last_idx, start, end))
}

/// Maps `local_point` (in a text control's inner-editor border-box coordinates)
/// to the nearest UTF-16 offset and [`CaretAffinity`] in `text_node` (Blink's
/// `PositionForPoint` on a text control).
pub fn text_control_offset_for_local_point(
    fragment: &BoxFragment,
    text_node: NodeId,
    text_len: u32,
    local_point: PointF,
    single_line: bool,
) -> (u32, CaretAffinity) {
    let lines: Vec<&LineFragment> = fragment.lines.iter().filter(|l| !l.hidden).collect();
    if lines.is_empty() {
        return (0, CaretAffinity::Downstream);
    }
    if single_line {
        return line_offset_for_x(lines[0], text_node, text_len, local_point.x);
    }
    if local_point.y < lines[0].rect.y {
        return (0, CaretAffinity::Downstream);
    }
    if let Some(last) = lines.last()
        && local_point.y >= last.rect.bottom()
    {
        return (text_len, CaretAffinity::Upstream);
    }
    let line = lines
        .iter()
        .copied()
        .find(|line| local_point.y >= line.rect.y && local_point.y < line.rect.bottom())
        .unwrap_or_else(|| {
            lines
                .iter()
                .copied()
                .min_by(|a, b| {
                    let dist = |l: &LineFragment| {
                        let center = l.rect.y + l.rect.height / 2.0;
                        (local_point.y - center).abs()
                    };
                    dist(a).total_cmp(&dist(b))
                })
                .unwrap_or(lines[0])
        });
    line_offset_for_x(line, text_node, text_len, local_point.x)
}

/// Returns the visual line's UTF-16 `[start, end)` bounds (excluding any
/// trailing `\n`) containing `(offset, affinity)` in `fragment`.
pub fn text_control_visual_line_bounds(
    fragment: &BoxFragment,
    text_node: NodeId,
    text_len: u32,
    offset: u32,
    affinity: CaretAffinity,
) -> Option<(u32, u32)> {
    let lines: Vec<&LineFragment> = fragment.lines.iter().filter(|l| !l.hidden).collect();
    let (_, start, end) = find_visual_line(&lines, text_node, text_len, offset, affinity)?;
    Some((start, end))
}

/// Moves vertically by `line_delta` visual lines (negative = up, positive =
/// down) from `(offset, affinity)` inside `fragment`, preserving `preferred_x`
/// across consecutive vertical moves (Blink's `SelectionModifier::Modify`).
///
/// Returns `Some((new_offset, new_affinity, target_x))` when movement lands on
/// a different visual line, or `None` when already at the first/last line.
pub fn text_control_move_vertical(
    fragment: &BoxFragment,
    text_node: NodeId,
    text_len: u32,
    offset: u32,
    affinity: CaretAffinity,
    preferred_x: Option<f32>,
    line_delta: i32,
) -> Option<(u32, CaretAffinity, f32)> {
    if line_delta == 0 {
        return None;
    }
    let lines: Vec<&LineFragment> = fragment.lines.iter().filter(|l| !l.hidden).collect();
    let last_idx = lines.len().checked_sub(1)?;
    let (cur_idx, _, _) = find_visual_line(&lines, text_node, text_len, offset, affinity)?;
    let steps = usize::try_from(line_delta.unsigned_abs()).unwrap_or(usize::MAX);
    let dest = if line_delta < 0 {
        cur_idx.saturating_sub(steps)
    } else {
        cur_idx.saturating_add(steps).min(last_idx)
    };
    if dest == cur_idx {
        return None;
    }
    let target_x =
        preferred_x.unwrap_or_else(|| caret_x_on_line(lines[cur_idx], text_node, offset));
    let (new_offset, new_affinity) = line_offset_for_x(lines[dest], text_node, text_len, target_x);
    Some((new_offset, new_affinity, target_x))
}

/// A DOM boundary position resolved by layout hit-testing (Blink's
/// `PositionWithAffinity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaretHit {
    /// Inside a DOM `#text` node at UTF-16 `offset`.
    Text {
        node: NodeId,
        offset: u32,
        affinity: CaretAffinity,
    },
    /// Immediately before (`after == false`) or after (`after == true`) a DOM
    /// element such as `<img>`, `<br>`, or an atomic replaced box.
    ElementEdge { node: NodeId, after: bool },
    /// At offset 0 of an empty container element (e.g. an empty editing host).
    EmptyContainer { node: NodeId },
}

#[derive(Debug, Clone, Copy)]
struct ScoredHit {
    hit: CaretHit,
    dy: f32,
    dx: f32,
    center_dy: f32,
}

impl ScoredHit {
    fn is_better_than(&self, other: &Self) -> bool {
        (self.dy, self.dx, self.center_dy)
            .partial_cmp(&(other.dy, other.dx, other.center_dy))
            .is_some_and(|ord| ord.is_lt())
    }
}

/// Whether a box or text run with `style` for `node` can be selected by page
/// pointer hit-testing. Per CSS UI 4, editable elements (`contenteditable`)
/// compute used `user-select: contain` and remain selectable even when
/// `user-select: none` is authored.
pub(crate) fn is_selectable_node(
    style: &computed_style::ComputedStyle,
    node: NodeId,
    is_editable: &dyn Fn(NodeId) -> bool,
) -> bool {
    style.is_visible()
        && (style.rare_inherited.user_select != UserSelect::None || is_editable(node))
}

pub(crate) fn is_replaced_leaf(fragment: &BoxFragment) -> bool {
    fragment.image.is_some()
        || fragment.canvas
        || fragment.svg.is_some()
        || fragment.svg_image.is_some()
}

fn axis_distance(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min - value
    } else if value > max {
        value - max
    } else {
        0.0
    }
}

/// Resolves the best selectable caret position on a single visible `line` of
/// `fragment` at border-box local coordinates `local_point`.
fn score_line(
    fragment: &BoxFragment,
    line: &LineFragment,
    local_point: PointF,
    is_atomic: &dyn Fn(NodeId) -> bool,
    is_editable: &dyn Fn(NodeId) -> bool,
) -> Option<ScoredHit> {
    if line.hidden {
        return None;
    }
    let dy = axis_distance(local_point.y, line.rect.y, line.rect.bottom());
    let center_dy = (local_point.y - (line.rect.y + line.rect.height * 0.5)).abs();

    let mut best: Option<(f32, CaretHit)> = None;
    let mut consider = |dx: f32, hit: CaretHit| {
        if best
            .as_ref()
            .is_none_or(|(best_dx, _)| dx.total_cmp(best_dx).is_lt())
        {
            best = Some((dx, hit));
        }
    };

    let newline_end = match line.end.as_ref().map(|e| e.kind(&line.runs)) {
        Some(LineEndKind::Newline { text, offset }) => Some((text, offset)),
        _ => None,
    };

    for run in &line.runs {
        let Some((text_node, _)) = &run.source else {
            continue;
        };
        if !is_selectable_node(run.style(), *text_node, is_editable) {
            continue;
        }
        let left = run.x;
        let right = run.x + run.advance;
        let dx = axis_distance(local_point.x, left, right);
        let clamped_x = local_point.x.clamp(left, right);
        if let Some((mut offset, mut affinity)) = run.offset_for_x(clamped_x) {
            if let Some((nl_node, nl_offset)) = newline_end
                && *text_node == nl_node
                && offset > nl_offset
            {
                offset = nl_offset;
                affinity = CaretAffinity::Upstream;
            }
            consider(
                dx,
                CaretHit::Text {
                    node: *text_node,
                    offset,
                    affinity,
                },
            );
        }
    }

    for ai in &line.atomic_inlines {
        if ai.hidden {
            continue;
        }
        let Some(link) = fragment.children.get(ai.child) else {
            continue;
        };
        let child = &link.fragment;
        if child.hidden || child.pseudo.is_some() {
            continue;
        }
        let Some(id) = child.node else {
            continue;
        };
        if !(is_atomic(id) || is_replaced_leaf(child))
            || !is_selectable_node(&child.style, id, is_editable)
        {
            continue;
        }
        let left = link.offset.x;
        let right = left + child.size.width;
        let dx = axis_distance(local_point.x, left, right);
        let after = local_point.x > left + child.size.width * 0.5;
        consider(dx, CaretHit::ElementEdge { node: id, after });
    }

    if let Some((dx, hit)) = best {
        return Some(ScoredHit {
            hit,
            dy,
            dx,
            center_dy,
        });
    }

    // Line with only a `<br>` (no selectable runs or atomic inlines).
    if let Some(end) = &line.end
        && let LineEndKind::Break(br) = end.kind(&line.runs)
        && is_selectable_node(&end.style, br, is_editable)
    {
        let br_x = end.x(&line.runs);
        let dx = (local_point.x - br_x).abs();
        return Some(ScoredHit {
            hit: CaretHit::ElementEdge {
                node: br,
                after: false,
            },
            dy,
            dx,
            center_dy,
        });
    }

    None
}

/// Finds the closest selectable position inside `fragment` (directly on its
/// lines or recursively within non-atomic descendant boxes) to `local_point`
/// in `fragment`'s border-box content coordinates.
pub(crate) fn position_for_point_in_subtree(
    fragment: &BoxFragment,
    local_point: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    is_atomic: &dyn Fn(NodeId) -> bool,
    is_editable: &dyn Fn(NodeId) -> bool,
) -> Option<CaretHit> {
    let mut best: Option<ScoredHit> = None;
    search_subtree(
        fragment,
        local_point,
        scroll,
        sticky,
        is_atomic,
        is_editable,
        &mut best,
    );
    best.map(|s| s.hit)
}

fn search_subtree(
    fragment: &BoxFragment,
    local_point: PointF,
    scroll: &ScrollOffsets,
    sticky: &StickyOffsets,
    is_atomic: &dyn Fn(NodeId) -> bool,
    is_editable: &dyn Fn(NodeId) -> bool,
    best: &mut Option<ScoredHit>,
) {
    if fragment.hidden || fragment.pseudo.is_some() {
        return;
    }

    if let Some(id) = fragment.node
        && (is_atomic(id) || is_replaced_leaf(fragment))
    {
        if is_selectable_node(&fragment.style, id, is_editable) {
            let dy = axis_distance(local_point.y, 0.0, fragment.size.height);
            let dx = axis_distance(local_point.x, 0.0, fragment.size.width);
            let center_dy = (local_point.y - fragment.size.height * 0.5).abs();
            let candidate = ScoredHit {
                hit: CaretHit::ElementEdge {
                    node: id,
                    after: local_point.x > fragment.size.width * 0.5,
                },
                dy,
                dx,
                center_dy,
            };
            if best.as_ref().is_none_or(|b| candidate.is_better_than(b)) {
                *best = Some(candidate);
            }
        }
        // Never descend into UA shadow children of form controls / replaced elements.
        return;
    }

    for line in &fragment.lines {
        if let Some(candidate) = score_line(fragment, line, local_point, is_atomic, is_editable)
            && best.as_ref().is_none_or(|b| candidate.is_better_than(b))
        {
            *best = Some(candidate);
        }
    }

    for link in &fragment.children {
        let child = &link.fragment;
        if child.hidden || child.pseudo.is_some() {
            continue;
        }
        let mut child_origin = link.offset;
        if let Some(id) = child.node
            && let Some(delta) = sticky.get(&(id, child.pseudo))
        {
            child_origin = PointF::new(child_origin.x + delta.x, child_origin.y + delta.y);
        }
        let child_scroll = child
            .node
            .and_then(|id| scroll.get(&id).copied())
            .unwrap_or(PointF::new(0.0, 0.0));
        let child_point = PointF::new(
            local_point.x - child_origin.x + child_scroll.x,
            local_point.y - child_origin.y + child_scroll.y,
        );
        search_subtree(
            child,
            child_point,
            scroll,
            sticky,
            is_atomic,
            is_editable,
            best,
        );
    }
}

/// Resolves the closest selectable position directly on `fragment`'s lines
/// (used for direct text-run hits).
pub(crate) fn position_for_point_in_lines(
    fragment: &BoxFragment,
    local_point: PointF,
    is_atomic: &dyn Fn(NodeId) -> bool,
    is_editable: &dyn Fn(NodeId) -> bool,
) -> Option<CaretHit> {
    let mut best: Option<ScoredHit> = None;
    for line in &fragment.lines {
        if let Some(candidate) = score_line(fragment, line, local_point, is_atomic, is_editable)
            && best.as_ref().is_none_or(|b| candidate.is_better_than(b))
        {
            best = Some(candidate);
        }
    }
    best.map(|s| s.hit)
}
