//! The Selection API's `Selection` (Blink's `DOMSelection`, over its
//! frame's `FrameSelection`): a document's selection is at most one live
//! `Range` and whether it was made backward. The range is an ordinary
//! live range (`range`), on its document's list, so the tree's changes
//! move the selection with it; `getRangeAt` hands script that very range,
//! which knows it is the selection's (`Range::selection`) so that script
//! setting it sets the selection. A document makes its selection the first
//! time it is asked for (`DocumentData::selection`). The algorithms (the
//! checks, which range replaces which, the direction) are
//! `dom_api`'s.
//!
//! A change to a selection schedules `selectionchange`, once until its
//! task runs (the Selection API's "has scheduled selectionchange event"):
//! at the document for its selection (`dom_api` when its methods
//! change it; the character data changes when they move its range, as
//! Chrome's, not insertions and removals), at a text control for its own
//! (`text_control`). The event is an element task of the target's window.

use std::cell::Cell;

use elise::{Gc, GcObject, JsEdge, Member};

use crate::{BoundaryPoint, Cx, Node, NodeKind, NodeRef, Range, names, sites};

#[derive(GcObject)]
pub struct Selection {
    document: Member<Node>,
    /// Legacy single-tree live `Range`; none for an empty selection.
    range: Member<Range>,
    /// Cross-shadow composed start endpoint (collapsed live `Range`), present
    /// only when the selection crosses shadow boundaries; same-tree selections
    /// keep this `None` and use `range` directly.
    composed_start: Member<Range>,
    /// Cross-shadow composed end endpoint (collapsed live `Range`), present
    /// iff `composed_start` is.
    composed_end: Member<Range>,
    /// Whether its anchor is its end (made backward); meaningless while empty.
    backward: Cell<bool>,
    /// Whether the caret / focus attaches upstream at a soft-wrap boundary
    /// (`CaretAffinity::Upstream`).
    upstream: Cell<bool>,
    /// Remembered horizontal viewport CSS px for consecutive vertical
    /// `Selection.modify(..., "line")` steps (Blink's
    /// `FrameSelection::x_pos_for_vertical_arrow_navigation_`).
    vertical_arrow_x: Cell<Option<f32>>,
    /// Whether `selectionchange` is scheduled at its document, its task
    /// not run yet.
    change_scheduled: Cell<bool>,
    wrapper: JsEdge,
}

impl<'gc> Cx<'_, 'gc> {
    /// `document`'s selection, made the first time.
    pub fn document_selection(&self, document: NodeRef<'gc>) -> Gc<'gc, Selection> {
        let data = self.ensure_document_data(document);
        if let Some(selection) = data.selection.get(self.gc) {
            return selection;
        }
        let selection = self.gc.alloc_in(
            &sites::OTHER,
            SelectionInit {
                document: Some(document),
                range: None,
                composed_start: None,
                composed_end: None,
                backward: Cell::new(false),
                upstream: Cell::new(false),
                vertical_arrow_x: Cell::new(None),
                change_scheduled: Cell::new(false),
                wrapper: (),
            },
        );
        data.selection.set(self.gc, Some(selection));
        selection
    }

    /// `document`'s selection's legacy single-tree range, if it was made and
    /// has one.
    pub fn document_selection_range(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, Range>> {
        self.document_data(document)?
            .selection
            .get(self.gc)?
            .range
            .get(self.gc)
    }

    /// `document`'s selection's composed `(start, end)` endpoints in
    /// shadow-including tree order, if the selection is non-empty and both
    /// endpoints still belong to `document` (shadow-including).
    pub fn document_selection_composed_endpoints(
        &self,
        document: NodeRef<'gc>,
    ) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
        let selection = self.document_data(document)?.selection.get(self.gc)?;
        let (start, end) = self.selection_composed_endpoints(selection)?;
        (Gc::ptr_eq(self.root_node(start.0, true), document)
            && Gc::ptr_eq(self.root_node(end.0, true), document))
        .then_some((start, end))
    }

    pub fn selection_document(&self, selection: Gc<'gc, Selection>) -> NodeRef<'gc> {
        selection
            .document
            .get(self.gc)
            .expect("a selection's document")
    }

    pub fn selection_range(&self, selection: Gc<'gc, Selection>) -> Option<Gc<'gc, Range>> {
        selection.range.get(self.gc)
    }

    /// `selection`'s composed `(start, end)` boundary points in
    /// shadow-including tree order: the dual-track composed endpoints when
    /// crossing shadow boundaries, otherwise the single-tree `range`'s start
    /// and end.
    pub fn selection_composed_endpoints(
        &self,
        selection: Gc<'gc, Selection>,
    ) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
        if let (Some(cs), Some(ce)) = (
            selection.composed_start.get(self.gc),
            selection.composed_end.get(self.gc),
        ) {
            return Some((self.range_start(cs), self.range_start(ce)));
        }
        let range = selection.range.get(self.gc)?;
        Some((self.range_start(range), self.range_end(range)))
    }

    pub fn selection_is_backward(&self, selection: Gc<'gc, Selection>) -> bool {
        selection.backward.get()
    }

    /// The caret affinity at soft-wrap boundaries for `selection`.
    pub fn selection_caret_affinity(&self, selection: Gc<'gc, Selection>) -> gfx::CaretAffinity {
        if selection.upstream.get() {
            gfx::CaretAffinity::Upstream
        } else {
            gfx::CaretAffinity::Downstream
        }
    }

    /// Updates `selection`'s caret affinity at soft-wrap boundaries, flagging a
    /// repaint if it changed.
    pub fn set_selection_caret_affinity(
        &self,
        selection: Gc<'gc, Selection>,
        affinity: gfx::CaretAffinity,
    ) {
        let upstream = affinity == gfx::CaretAffinity::Upstream;
        if selection.upstream.replace(upstream) != upstream {
            self.tree_changed();
        }
    }

    /// The caret affinity of `document`'s selection (defaults to `Downstream`).
    pub fn document_selection_caret_affinity(&self, document: NodeRef<'gc>) -> gfx::CaretAffinity {
        self.document_data(document)
            .and_then(|data| data.selection.get(self.gc))
            .map_or(gfx::CaretAffinity::Downstream, |sel| {
                self.selection_caret_affinity(sel)
            })
    }

    /// Remembered horizontal viewport CSS px for consecutive vertical
    /// `Selection.modify` line steps.
    pub fn selection_vertical_arrow_x(&self, selection: Gc<'gc, Selection>) -> Option<f32> {
        selection.vertical_arrow_x.get()
    }

    /// Sets or clears the remembered horizontal viewport CSS px for consecutive
    /// vertical `Selection.modify` line steps.
    pub fn set_selection_vertical_arrow_x(&self, selection: Gc<'gc, Selection>, x: Option<f32>) {
        selection.vertical_arrow_x.set(x);
    }

    fn detach_selection_ranges(&self, selection: Gc<'gc, Selection>) {
        if let Some(old) = selection.range.get(self.gc) {
            old.selection.set(self.gc, None);
        }
        if let Some(old_cs) = selection.composed_start.get(self.gc) {
            old_cs.selection.set(self.gc, None);
        }
        if let Some(old_ce) = selection.composed_end.get(self.gc) {
            old_ce.selection.set(self.gc, None);
        }
    }

    /// `selection`'s single-tree range (none: empty) and direction set; clears
    /// any cross-shadow composed endpoints. The previous ranges are detached.
    pub fn set_selection(
        &self,
        selection: Gc<'gc, Selection>,
        range: Option<Gc<'gc, Range>>,
        backward: bool,
    ) {
        self.detach_selection_ranges(selection);
        if let Some(range) = range {
            range.selection.set(self.gc, Some(selection));
        }
        selection.range.set(self.gc, range);
        selection.composed_start.set(self.gc, None);
        selection.composed_end.set(self.gc, None);
        selection.backward.set(backward);
        selection.upstream.set(false);
        selection.vertical_arrow_x.set(None);
        self.tree_changed();
    }

    /// Sets `selection` to a cross-shadow selection with composed endpoints
    /// `start..end` (in shadow-including tree order, in different tree scopes)
    /// and a collapsed single-tree `legacy_range` for `getRangeAt(0)` /
    /// `anchorNode` / `focusNode`.
    pub fn set_composed_selection(
        &self,
        selection: Gc<'gc, Selection>,
        legacy_range: Gc<'gc, Range>,
        start: BoundaryPoint<'gc>,
        end: BoundaryPoint<'gc>,
        backward: bool,
    ) {
        self.detach_selection_ranges(selection);
        let cs = self.create_range(start, start);
        let ce = self.create_range(end, end);
        legacy_range.selection.set(self.gc, Some(selection));
        cs.selection.set(self.gc, Some(selection));
        ce.selection.set(self.gc, Some(selection));
        selection.range.set(self.gc, Some(legacy_range));
        selection.composed_start.set(self.gc, Some(cs));
        selection.composed_end.set(self.gc, Some(ce));
        selection.backward.set(backward);
        selection.upstream.set(false);
        selection.vertical_arrow_x.set(None);
        self.tree_changed();
    }

    /// The selection whose public legacy range `range` is, if it is one's.
    /// Internal composed endpoint ranges are excluded.
    pub fn range_selection(&self, range: Gc<'gc, Range>) -> Option<Gc<'gc, Selection>> {
        range.selection.get(self.gc).filter(|sel| {
            sel.range
                .get(self.gc)
                .is_some_and(|primary| Gc::ptr_eq(primary, range))
        })
    }

    /// Blink's `SelectionEditor::NodeWillBeRemoved`: when `removed` is removed
    /// from `parent` at `index`, adjusts `document`'s selection if either
    /// composed endpoint sits inside a shadow tree of `removed` (or a shadow
    /// tree of one of `removed`'s descendants). Ordinary JS-held `Range`s stay
    /// untouched per DOM spec while the selection updates to `(parent, index)`.
    pub(crate) fn selection_removing(
        &self,
        document: NodeRef<'gc>,
        parent: NodeRef<'gc>,
        removed: NodeRef<'gc>,
        index: u32,
    ) {
        let Some(selection) = self
            .document_data(document)
            .and_then(|data| data.selection.get(self.gc))
        else {
            return;
        };
        let Some((start, end)) = self.selection_composed_endpoints(selection) else {
            return;
        };
        const IN_OR_IS_SHADOW: u8 = crate::shadow::IN_SHADOW_TREE | crate::shadow::SHADOW_ROOT;
        let in_removed_shadow = |node: NodeRef<'gc>| -> bool {
            node.scope.get() & IN_OR_IS_SHADOW != 0
                && !self.is_inclusive_ancestor(removed, node)
                && self.is_shadow_including_inclusive_ancestor(removed, node)
        };
        let start_in_removed_shadow = in_removed_shadow(start.0);
        let end_in_removed_shadow = if Gc::ptr_eq(start.0, end.0) {
            start_in_removed_shadow
        } else {
            in_removed_shadow(end.0)
        };
        if !start_in_removed_shadow && !end_in_removed_shadow {
            return;
        }
        let mut new_start = if start_in_removed_shadow {
            (parent, index)
        } else {
            start
        };
        let mut new_end = if end_in_removed_shadow {
            (parent, index)
        } else {
            end
        };
        if Gc::ptr_eq(
            self.root_node(new_start.0, true),
            self.root_node(new_end.0, true),
        ) && self.shadow_including_position(new_start, new_end) == std::cmp::Ordering::Greater
        {
            std::mem::swap(&mut new_start, &mut new_end);
        }
        let backward = self.selection_is_backward(selection);
        if Gc::ptr_eq(
            self.root_node(new_start.0, false),
            self.root_node(new_end.0, false),
        ) {
            let collapsed = Gc::ptr_eq(new_start.0, new_end.0) && new_start.1 == new_end.1;
            let fresh = self.create_range(new_start, new_end);
            self.set_selection(selection, Some(fresh), !collapsed && backward);
        } else {
            let legacy = self.create_range(new_end, new_end);
            self.set_composed_selection(selection, legacy, new_start, new_end, backward);
        }
    }

    pub(crate) fn selection_wrapper_edge(&self, selection: Gc<'gc, Selection>) -> &'gc JsEdge {
        &selection.into_ref().wrapper
    }

    /// `selectionchange` scheduled at `target` (a document, for its
    /// selection, or a text control, for its own), unless it is already: a
    /// task of its window's (none without one).
    pub fn schedule_selectionchange(&self, target: NodeRef<'gc>) {
        let Some(scheduled) = self.selectionchange_cell(target) else {
            return;
        };
        if scheduled.replace(true) {
            return;
        }
        self.queue_element_task(target, names::event::SELECTIONCHANGE);
    }

    /// `selectionchange`'s task ran at `target`: another change schedules
    /// it again.
    pub fn selectionchange_fired(&self, target: NodeRef<'gc>) {
        if let Some(scheduled) = self.selectionchange_cell(target) {
            scheduled.set(false);
        }
    }

    fn selectionchange_cell(&self, target: NodeRef<'gc>) -> Option<&'gc Cell<bool>> {
        if self.kind(target) == NodeKind::Document {
            let selection = self.document_data(target)?.selection.get(self.gc)?;
            return Some(&selection.into_ref().change_scheduled);
        }
        self.text_control_selectionchange_cell(target)
    }

    /// A character data change moved `range`: if it is a selection's,
    /// `selectionchange` at its document (Chrome's: not for insertions and
    /// removals).
    pub(crate) fn selection_range_moved(&self, range: Gc<'gc, Range>) {
        if let Some(selection) = range.selection.get(self.gc) {
            self.schedule_selectionchange(self.selection_document(selection));
        }
    }
}
