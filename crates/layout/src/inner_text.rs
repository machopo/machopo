//! HTML § 3.2.6.1 rendered text collection for `HTMLElement.innerText` and
//! `HTMLElement.outerText` (Blink's `ElementInnerTextCollector`).
//!
//! Reads the whitespace-collapsed, `text-transform`-applied text directly from
//! [`BoxTree`], [`InlineContent`], and [`SvgSource`] so `innerText` stays in
//! lockstep with actual CSS Text 3 phase-I processing instead of duplicating
//! collapsing rules.

use std::sync::Arc;

use computed_style::{ComputedStyle, Display, TableDisplay, Visibility};
use dom::names::{self, NameId, QualifiedName, local};
use dom::{Cx, LocalToken, NodeKind, NodeRef};

use crate::BoxTree;
use crate::inline::{InlineItem, collapsed_visible_text};
use crate::tree_builder::{contents_is_none, is_svg_root};

/// An item produced by HTML § 3.2.6.1's rendered text collection steps.
enum Item {
    /// Rendered text (including explicit `"\n"` from `<br>` or table rows, and
    /// `"\t"` from table cells).
    Text(String),
    /// A required line break count (`1` for block-level elements, `2` for `<p>`).
    RequiredLineBreak(u8),
}

impl BoxTree {
    /// Computes the rendered text of `element` per HTML § 3.2.6.1
    /// (`HTMLElement.innerText` / `outerText` getter).
    ///
    /// Returns `None` when `element` is not being rendered (disconnected,
    /// `display: none`, inside a non-rendering ancestor, or unslotted in a
    /// shadow host), signalling the caller to fall back to `textContent`.
    pub fn rendered_text<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        token: &LocalToken,
        element: NodeRef<'gc>,
    ) -> Option<String> {
        if !is_being_rendered(cx, token, element) {
            return None;
        }
        if is_non_traversing_replaced_html(cx, element) {
            return Some(String::new());
        }
        let mut items = Vec::new();
        if is_html(cx, element, local::SELECT) {
            self.collect_select_descendants(cx, token, element, false, &mut items);
        } else if is_html(cx, element, local::OPTGROUP) && has_select_ancestor(cx, element) {
            self.collect_select_descendants(cx, token, element, true, &mut items);
        } else if is_html(cx, element, local::OPTION)
            && !self.elements.contains_key(&cx.node_id(element))
            && has_select_ancestor(cx, element)
        {
            collect_unboxed_children(cx, token, element, &mut items);
        } else {
            let mut child = cx.first_child(element);
            while let Some(node) = child {
                self.collect_node(cx, token, node, &mut items);
                child = cx.next_sibling(node);
            }
        }
        Some(finalize_items(items))
    }

    /// Runs HTML § 3.2.6.1's rendered text collection steps for `node` and
    /// appends the resulting items to `out`.
    fn collect_node<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        token: &LocalToken,
        node: NodeRef<'gc>,
        out: &mut Vec<Item>,
    ) {
        match cx.kind(node) {
            NodeKind::Text => {
                let id = cx.node_id(node);
                let Some(&box_idx) = self.texts.get(&id) else {
                    return;
                };
                let Some(inline) = self.boxes[box_idx].inline.as_ref() else {
                    return;
                };
                let mut text = String::new();
                inline.rendered_text_for_node(id, &mut text);
                if !text.is_empty() {
                    out.push(Item::Text(text));
                }
            }
            NodeKind::Element => {
                self.collect_element(cx, token, node, out);
            }
            _ => {}
        }
    }

    fn collect_element<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        token: &LocalToken,
        element: NodeRef<'gc>,
        out: &mut Vec<Item>,
    ) {
        // Outermost `<svg>`: rendered text comes from captured `SvgSource`
        // `<text>` elements rather than raw light-DOM text inside `<defs>` or
        // non-rendered elements such as `<stop>`.
        if is_svg_element(cx, element) {
            if is_svg_root(cx, element) {
                self.collect_svg_root(cx, token, element, out);
            }
            return;
        }

        // Skip unslotted light-DOM children of shadow hosts (other than
        // `<select>`, whose options are collected via
        // `collect_select_descendants`).
        if cx
            .parent(element)
            .is_some_and(|parent| cx.is_shadow_host(parent) && !is_html(cx, parent, local::SELECT))
            && cx.flat_tree_parent(element).is_none()
        {
            return;
        }

        let Some(style) = cx.computed_style(element, token) else {
            return;
        };
        if is_display_none(cx, element, style) {
            return;
        }

        // HTML `<br>`: ignores children; emits a hard line break if visible.
        if is_html(cx, element, local::BR) {
            if style.visibility == Visibility::Visible {
                out.push(Item::Text("\n".to_owned()));
            }
            return;
        }

        // Step 1: collect items from children (replaced/embedded elements skip
        // light-DOM children; `<select>` collects descendant `<option>` and
        // `<optgroup>` elements).
        let mut child_items = Vec::new();
        if is_html(cx, element, local::SELECT) {
            self.collect_select_descendants(cx, token, element, false, &mut child_items);
        } else if !is_non_traversing_replaced_html(cx, element) {
            let mut child = cx.first_child(element);
            while let Some(node) = child {
                self.collect_node(cx, token, node, &mut child_items);
                child = cx.next_sibling(node);
            }
        }

        // Step 2: if computed `visibility` is not `visible`, return child items
        // without applying element-level breaks or table delimiters.
        if style.visibility != Visibility::Visible {
            out.extend(child_items);
            return;
        }

        let id = cx.node_id(element);
        // Step 6: `table-cell` followed by another cell in the same row.
        if style.display == Display::Table(TableDisplay::Cell)
            && let Some(&box_idx) = self.elements.get(&id)
            && !self.is_last_table_cell(box_idx)
        {
            child_items.push(Item::Text("\t".to_owned()));
        }

        // Step 7: `table-row` followed by another row in the same table (in
        // DOM order, not visually reordered thead/tbody/tfoot order).
        if style.display == Display::Table(TableDisplay::Row)
            && let Some(&box_idx) = self.elements.get(&id)
            && !self.is_last_table_row(box_idx)
        {
            child_items.push(Item::Text("\n".to_owned()));
        }

        // Step 8 & 9: `<p>` induces a blank line (`RequiredLineBreak(2)`)
        // regardless of `display`; other block-level elements induce a single
        // line break (`RequiredLineBreak(1)`).
        let required_break = if is_html(cx, element, local::P) {
            Some(2)
        } else if is_block_level_for_inner_text(style.display) {
            Some(1)
        } else {
            None
        };

        if let Some(count) = required_break {
            out.push(Item::RequiredLineBreak(count));
            out.extend(child_items);
            out.push(Item::RequiredLineBreak(count));
        } else {
            out.extend(child_items);
        }
    }

    fn collect_svg_root<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        token: &LocalToken,
        element: NodeRef<'gc>,
        out: &mut Vec<Item>,
    ) {
        let Some(style) = cx.computed_style(element, token) else {
            return;
        };
        if is_display_none(cx, element, style) {
            return;
        }
        let id = cx.node_id(element);
        let mut svg_text = String::new();
        if let Some(&box_idx) = self.elements.get(&id)
            && let Some(svg) = self.boxes[box_idx]
                .replaced
                .as_ref()
                .and_then(|replaced| replaced.svg.as_ref())
        {
            svg.collect_rendered_text(&mut svg_text);
        }
        if style.visibility != Visibility::Visible {
            if !svg_text.is_empty() {
                out.push(Item::Text(svg_text));
            }
            return;
        }
        let block = is_block_level_for_inner_text(style.display);
        if block {
            out.push(Item::RequiredLineBreak(1));
        }
        if !svg_text.is_empty() {
            out.push(Item::Text(svg_text));
        }
        if block {
            out.push(Item::RequiredLineBreak(1));
        }
    }

    /// Walks descendants of `<select>` (or `<optgroup>` when `in_optgroup` is
    /// true) in tree order, collecting rendered text only from `<option>` and
    /// `<optgroup>` descendants (HTML § 3.2.6.1).
    ///
    /// Menu-list `<select>` elements use a UA shadow tree without a `<slot>`,
    /// so their `<option>` children have computed styles but no `BoxTree`
    /// boxes; those options fall back to [`collect_unboxed_children`], which
    /// still runs `inline::collect::collapsed_visible_text`.
    fn collect_select_descendants<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        token: &LocalToken,
        container: NodeRef<'gc>,
        in_optgroup: bool,
        out: &mut Vec<Item>,
    ) {
        let mut child = cx.first_child(container);
        while let Some(node) = child {
            if cx.kind(node) == NodeKind::Element
                && let Some(style) = cx.computed_style(node, token)
                && !is_display_none(cx, node, style)
            {
                if is_html(cx, node, local::OPTION) {
                    let mut option_items = Vec::new();
                    if self.elements.contains_key(&cx.node_id(node)) {
                        let mut opt_child = cx.first_child(node);
                        while let Some(inner) = opt_child {
                            self.collect_node(cx, token, inner, &mut option_items);
                            opt_child = cx.next_sibling(inner);
                        }
                    } else {
                        collect_unboxed_children(cx, token, node, &mut option_items);
                    }
                    if style.visibility == Visibility::Visible
                        && is_block_level_for_inner_text(style.display)
                    {
                        out.push(Item::RequiredLineBreak(1));
                        out.extend(option_items);
                        out.push(Item::RequiredLineBreak(1));
                    } else {
                        out.extend(option_items);
                    }
                } else if is_html(cx, node, local::OPTGROUP) {
                    if !in_optgroup {
                        let mut group_items = Vec::new();
                        self.collect_select_descendants(cx, token, node, true, &mut group_items);
                        if style.visibility == Visibility::Visible
                            && is_block_level_for_inner_text(style.display)
                        {
                            out.push(Item::RequiredLineBreak(1));
                            out.extend(group_items);
                            out.push(Item::RequiredLineBreak(1));
                        } else {
                            out.extend(group_items);
                        }
                    }
                } else if !is_non_traversing_replaced_html(cx, node) && !is_svg_element(cx, node) {
                    // Wrapper elements inside `<select>` (e.g. `<div>`) do not
                    // produce text or breaks themselves, but their descendant
                    // `<option>` and `<optgroup>` elements are still collected.
                    self.collect_select_descendants(cx, token, node, in_optgroup, out);
                }
            }
            child = cx.next_sibling(node);
        }
    }

    /// Whether `cell_idx` is the last `table-cell` child of its enclosing
    /// `table-row` box (real or anonymous).
    fn is_last_table_cell(&self, cell_idx: usize) -> bool {
        let Some(row_idx) = self.boxes[cell_idx].parent else {
            return true;
        };
        if self.boxes[row_idx].style.display != Display::Table(TableDisplay::Row) {
            return true;
        }
        let last_cell = self.boxes[row_idx]
            .children
            .iter()
            .rev()
            .map(|&child_id| usize::from(child_id))
            .find(|&idx| self.boxes[idx].style.display == Display::Table(TableDisplay::Cell));
        last_cell == Some(cell_idx)
    }

    /// Whether `row_idx` is the last `table-row` box inside its nearest
    /// ancestor `table` / `inline-table` box in DOM (`BoxTree::children`) order.
    fn is_last_table_row(&self, row_idx: usize) -> bool {
        let mut cur = self.boxes[row_idx].parent;
        let table_idx = loop {
            let Some(idx) = cur else {
                return true;
            };
            match self.boxes[idx].style.display {
                Display::Table(TableDisplay::Table) | Display::InlineTable => break idx,
                Display::Table(
                    TableDisplay::RowGroup | TableDisplay::HeaderGroup | TableDisplay::FooterGroup,
                ) => cur = self.boxes[idx].parent,
                _ => return true,
            }
        };
        let mut last_row = None;
        for &child_id in &self.boxes[table_idx].children {
            let child_idx = usize::from(child_id);
            match self.boxes[child_idx].style.display {
                Display::Table(TableDisplay::Row) => last_row = Some(child_idx),
                Display::Table(
                    TableDisplay::RowGroup | TableDisplay::HeaderGroup | TableDisplay::FooterGroup,
                ) => {
                    for &grandchild_id in &self.boxes[child_idx].children {
                        let grandchild_idx = usize::from(grandchild_id);
                        if self.boxes[grandchild_idx].style.display
                            == Display::Table(TableDisplay::Row)
                        {
                            last_row = Some(grandchild_idx);
                        }
                    }
                }
                _ => {}
            }
        }
        last_row == Some(row_idx)
    }
}

/// Collects rendered text from the children of an unboxed element (an `<option>`
/// inside a menu-list `<select>` whose light DOM is not slotted into `BoxTree`),
/// reusing `inline::collect::collapsed_visible_text` for CSS Text 3 phase-I
/// whitespace collapsing and `text-transform`.
fn collect_unboxed_children<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    parent: NodeRef<'gc>,
    out: &mut Vec<Item>,
) {
    let parent_style = cx
        .computed_style(parent, token)
        .cloned()
        .unwrap_or_else(|| Arc::new(ComputedStyle::initial()));
    let mut inline_items: Vec<InlineItem> = Vec::new();
    let mut child = cx.first_child(parent);
    while let Some(node) = child {
        collect_unboxed_node(cx, token, node, &parent_style, &mut inline_items, out);
        child = cx.next_sibling(node);
    }
    flush_unboxed_inline(&mut inline_items, out);
}

fn flush_unboxed_inline(inline_items: &mut Vec<InlineItem>, out: &mut Vec<Item>) {
    if inline_items.is_empty() {
        return;
    }
    let text = collapsed_visible_text(inline_items);
    inline_items.clear();
    if !text.is_empty() {
        out.push(Item::Text(text));
    }
}

fn collect_unboxed_node<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    node: NodeRef<'gc>,
    parent_style: &Arc<ComputedStyle>,
    inline_items: &mut Vec<InlineItem>,
    out: &mut Vec<Item>,
) {
    match cx.kind(node) {
        NodeKind::Text => {
            if let Some(data) = cx.data(node) {
                inline_items.push(InlineItem::Text(
                    data.to_str().into_owned(),
                    Arc::clone(parent_style),
                    None,
                    Some(cx.node_id(node)),
                ));
            }
        }
        NodeKind::Element => {
            if is_svg_element(cx, node) {
                return;
            }
            let Some(style) = cx.computed_style(node, token).cloned() else {
                return;
            };
            if is_display_none(cx, node, &style) {
                return;
            }
            if is_html(cx, node, local::BR) {
                inline_items.push(InlineItem::Break(style, cx.node_id(node)));
                return;
            }
            if is_non_traversing_replaced_html(cx, node) {
                if style.visibility == Visibility::Visible
                    && is_block_level_for_inner_text(style.display)
                {
                    flush_unboxed_inline(inline_items, out);
                    out.push(Item::RequiredLineBreak(1));
                    out.push(Item::RequiredLineBreak(1));
                }
                return;
            }
            let required_break = if style.visibility != Visibility::Visible {
                None
            } else if is_html(cx, node, local::P) {
                Some(2)
            } else if is_block_level_for_inner_text(style.display) {
                Some(1)
            } else {
                None
            };
            if let Some(count) = required_break {
                flush_unboxed_inline(inline_items, out);
                out.push(Item::RequiredLineBreak(count));
                collect_unboxed_children(cx, token, node, out);
                out.push(Item::RequiredLineBreak(count));
            } else {
                let mut child = cx.first_child(node);
                while let Some(inner) = child {
                    collect_unboxed_node(cx, token, inner, &style, inline_items, out);
                    child = cx.next_sibling(inner);
                }
            }
        }
        _ => {}
    }
}

/// HTML § 3.2.6.1 steps 4–7: drop empty strings, strip leading/trailing
/// required line breaks, collapse each internal run of required line breaks to
/// `max(count)` `'\n'` characters, and concatenate.
fn finalize_items(items: Vec<Item>) -> String {
    let filtered: Vec<Item> = items
        .into_iter()
        .filter(|item| match item {
            Item::Text(s) => !s.is_empty(),
            Item::RequiredLineBreak(_) => true,
        })
        .collect();
    let start = filtered
        .iter()
        .position(|item| matches!(item, Item::Text(_)))
        .unwrap_or(filtered.len());
    let end = filtered
        .iter()
        .rposition(|item| matches!(item, Item::Text(_)))
        .map_or(start, |last| last.saturating_add(1));

    let mut out = String::new();
    let mut pending_breaks: u8 = 0;
    for item in &filtered[start..end] {
        match item {
            Item::RequiredLineBreak(count) => {
                pending_breaks = pending_breaks.max(*count);
            }
            Item::Text(text) => {
                for _ in 0..pending_breaks {
                    out.push('\n');
                }
                pending_breaks = 0;
                out.push_str(text);
            }
        }
    }
    out
}

/// Whether `element` is "being rendered" per HTML § 3.2.6.1 (step 1).
fn is_being_rendered<'gc>(cx: &Cx<'_, 'gc>, token: &LocalToken, element: NodeRef<'gc>) -> bool {
    if !cx.is_connected(element) {
        return false;
    }
    let Some(style) = cx.computed_style(element, token) else {
        return false;
    };
    if is_display_none(cx, element, style) {
        return false;
    }

    let mut passed_select_item =
        is_html(cx, element, local::OPTION) || is_html(cx, element, local::OPTGROUP);
    let mut cur = element;
    loop {
        let next = match cx.flat_tree_parent(cur) {
            Some(parent) => parent,
            None => match cx.parent(cur) {
                Some(parent) if is_html(cx, parent, local::SELECT) && passed_select_item => parent,
                _ => return false,
            },
        };
        match cx.kind(next) {
            NodeKind::Document => return true,
            NodeKind::Element => {
                let Some(anc_style) = cx.computed_style(next, token) else {
                    return false;
                };
                if is_display_none(cx, next, anc_style) {
                    return false;
                }
                if is_non_traversing_replaced_html(cx, next) || is_svg_element(cx, next) {
                    return false;
                }
                if is_html(cx, next, local::OPTION) || is_html(cx, next, local::OPTGROUP) {
                    passed_select_item = true;
                }
                cur = next;
            }
            _ => return false,
        }
    }
}

fn has_select_ancestor<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let mut cur = cx.parent(node);
    while let Some(parent) = cur {
        if is_html(cx, parent, local::SELECT) {
            return true;
        }
        cur = cx.parent(parent);
    }
    false
}

fn is_display_none<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, style: &ComputedStyle) -> bool {
    style.display.generates_no_box()
        || (style.display == Display::Contents && contents_is_none(cx, element))
}

fn is_block_level_for_inner_text(display: Display) -> bool {
    matches!(
        display,
        Display::Block
            | Display::FlowRoot
            | Display::Flex
            | Display::Grid
            | Display::WebkitBox
            | Display::ListItem
            | Display::Table(TableDisplay::Table | TableDisplay::Caption)
    )
}

fn is_html<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, local: NameId) -> bool {
    cx.qualified_name(element) == Some(QualifiedName::html(local))
}

fn is_svg_element<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    cx.qualified_name(element)
        .is_some_and(|name| name.namespace() == names::SVG_NAMESPACE)
}

/// HTML replaced/embedded/form-control elements whose light-DOM children are
/// not rendered into CSS boxes (HTML § 3.2.6.1).
fn is_non_traversing_replaced_html<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    [
        local::IMG,
        local::IFRAME,
        local::CANVAS,
        local::INPUT,
        local::TEXTAREA,
        local::AUDIO,
        local::VIDEO,
        local::EMBED,
        local::OBJECT,
    ]
    .into_iter()
    .any(|name| is_html(cx, element, name))
}
