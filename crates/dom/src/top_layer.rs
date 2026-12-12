//! Document top layer stack (Fullscreen / CSS Position 4 / HTML `<dialog>` and
//! Popover API, Blink's `Document::top_layer_elements_`) and per-document
//! inertness (`inert` attribute and modal dialog blocking, Blink's
//! `Document::ActiveModalDialog`).

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector};

use crate::style::AttributeChanges;
use crate::{Cx, Node, NodeKind, NodeRef, names, sites};

/// Lazily allocated per-element top layer / dialog / popover state attached to
/// `ElementData::top_layer`.
#[derive(GcObject)]
pub(crate) struct TopLayerData {
    pub(crate) in_top_layer: Cell<bool>,
    pub(crate) is_modal: Cell<bool>,
    pub(crate) popover_open: Cell<bool>,
}

impl<'gc> Cx<'_, 'gc> {
    fn top_layer_data(&self, element: NodeRef<'gc>) -> Gc<'gc, TopLayerData> {
        let ed = self.element_data(element);
        if let Some(data) = ed.top_layer.get(self.gc) {
            return data;
        }
        let data = self.gc.alloc_beside(
            element,
            &sites::OTHER,
            TopLayerDataInit {
                in_top_layer: Cell::new(false),
                is_modal: Cell::new(false),
                popover_open: Cell::new(false),
            },
        );
        ed.top_layer.set(self.gc, Some(data));
        data
    }

    fn existing_top_layer_data(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, TopLayerData>> {
        self.existing_element_data(element)?.top_layer.get(self.gc)
    }

    /// Whether any element in this DOM has ever carried an `inert` attribute.
    #[inline]
    pub fn has_seen_inert(&self) -> bool {
        self.has_seen(crate::form::INERT_SEEN)
    }

    /// Whether any element in this DOM has ever entered a document's top layer.
    #[inline]
    pub fn has_seen_top_layer(&self) -> bool {
        self.has_seen(crate::form::TOP_LAYER_SEEN)
    }

    /// Monotonic version bumped whenever `document`'s top layer list changes.
    #[inline]
    pub fn top_layer_version(&self, document: NodeRef<'gc>) -> u64 {
        self.document_data(document)
            .map_or(0, |data| data.top_layer_version.get())
    }

    /// Whether `document` currently has any element in its top layer.
    #[inline]
    pub fn has_top_layer(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .and_then(|data| data.top_layer.get(self.gc))
            .is_some_and(|list| !list.is_empty())
    }

    /// Elements currently in `document`'s top layer, in rendering order (first
    /// is lowest, last is highest).
    pub fn top_layer_elements(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.top_layer.get(self.gc))
        else {
            return Vec::new();
        };
        let len = list.len();
        let mut out = Vec::with_capacity(len);
        for index in 0..len {
            if let Some(node) = list.get(self.gc, index) {
                out.push(node);
            }
        }
        out
    }

    /// Whether `element` is currently in its document's top layer.
    #[inline]
    pub fn is_in_top_layer(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen_top_layer() {
            return false;
        }
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.in_top_layer.get())
    }

    /// Whether `element` is currently an open modal `<dialog>` (`:modal`).
    #[inline]
    pub fn is_modal_dialog(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen_top_layer() {
            return false;
        }
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.is_modal.get())
    }

    /// The topmost active modal `<dialog>` in `document`, if any (Blink's
    /// `Document::ActiveModalDialog`).
    #[inline]
    pub fn topmost_modal_dialog(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if !self.has_seen_top_layer() {
            return None;
        }
        self.document_data(document)?.modal_dialog.get(self.gc)
    }

    /// Whether `element` is currently open as a popover (`:popover-open`).
    #[inline]
    pub fn is_popover_open(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen_top_layer() {
            return false;
        }
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.popover_open.get())
    }

    /// Adds `element` to the end of `document`'s top layer if not already in it.
    /// Returns `true` if `element` was newly added.
    pub fn add_to_top_layer(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) -> bool {
        debug_assert_eq!(self.kind(document), NodeKind::Document);
        debug_assert_eq!(self.kind(element), NodeKind::Element);
        let data = self.top_layer_data(element);
        if data.in_top_layer.get() {
            return false;
        }
        let doc_data = self.ensure_document_data(document);
        let list = match doc_data.top_layer.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::<Node>::new(self.gc, 2);
                doc_data.top_layer.set(self.gc, Some(list));
                list
            }
        };
        list.push(self.gc, element);
        data.in_top_layer.set(true);
        self.see(crate::form::TOP_LAYER_SEEN);
        doc_data
            .top_layer_version
            .set(doc_data.top_layer_version.get().wrapping_add(1));
        self.tree_changed();
        if data.is_modal.get() {
            self.sync_topmost_modal_dialog(document);
        }
        if self.is_connected(element) {
            // Re-run style adjustment (`position`, blockification, `::backdrop`)
            // and reattach boxes into `LAYOUT_VIEW`.
            self.mark_local_style_recalc(element);
            self.set_needs_reattach(element);
        }
        true
    }

    /// Removes `element` from `document`'s top layer if present. Returns `true`
    /// if it was removed. Also clears modal status if it was a modal dialog.
    pub fn remove_from_top_layer(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) -> bool {
        if !self.is_in_top_layer(element) {
            return false;
        }
        let Some(doc_data) = self.document_data(document) else {
            return false;
        };
        let Some(list) = doc_data.top_layer.get(self.gc) else {
            return false;
        };
        let len = list.len();
        let mut found = None;
        for index in 0..len {
            if list
                .get(self.gc, index)
                .is_some_and(|node| Gc::ptr_eq(node, element))
            {
                found = Some(index);
                break;
            }
        }
        let Some(index) = found else {
            return false;
        };
        let _ = list.remove(self.gc, index);
        let was_modal = self.existing_top_layer_data(element).is_some_and(|data| {
            data.in_top_layer.set(false);
            let modal = data.is_modal.get();
            data.is_modal.set(false);
            modal
        });
        doc_data
            .top_layer_version
            .set(doc_data.top_layer_version.get().wrapping_add(1));
        self.tree_changed();
        if was_modal {
            self.state_changed(element, AttributeChanges::MODAL);
            self.sync_topmost_modal_dialog(document);
        }
        if self.is_connected(element) {
            self.mark_local_style_recalc(element);
            self.set_needs_reattach(element);
        }
        true
    }

    /// Marks `element` as modal or non-modal and synchronizes `document`'s
    /// active modal dialog (which determines document-wide inertness).
    pub fn set_modal_dialog(&self, document: NodeRef<'gc>, element: NodeRef<'gc>, modal: bool) {
        let data = self.top_layer_data(element);
        if data.is_modal.get() == modal {
            return;
        }
        data.is_modal.set(modal);
        if modal {
            self.see(crate::form::TOP_LAYER_SEEN);
        }
        self.state_changed(element, AttributeChanges::MODAL);
        self.sync_topmost_modal_dialog(document);
    }

    /// Updates `element`'s `:popover-open` (and `:open`) state.
    pub fn set_popover_open(&self, element: NodeRef<'gc>, open: bool) {
        let data = self.top_layer_data(element);
        if data.popover_open.get() == open {
            return;
        }
        data.popover_open.set(open);
        if open {
            self.see(crate::form::TOP_LAYER_SEEN);
        }
        self.state_changed(
            element,
            AttributeChanges::POPOVER_OPEN | AttributeChanges::OPEN,
        );
    }

    fn sync_topmost_modal_dialog(&self, document: NodeRef<'gc>) {
        let Some(doc_data) = self.document_data(document) else {
            return;
        };
        let old = doc_data.modal_dialog.get(self.gc);
        let new = doc_data.top_layer.get(self.gc).and_then(|list| {
            for index in (0..list.len()).rev() {
                if let Some(node) = list.get(self.gc, index)
                    && self.is_modal_dialog(node)
                {
                    return Some(node);
                }
            }
            None
        });
        let changed = match (old, new) {
            (None, None) => false,
            (Some(a), Some(b)) => !Gc::ptr_eq(a, b),
            _ => true,
        };
        if !changed {
            return;
        }
        doc_data.modal_dialog.set(self.gc, new);
        self.tree_changed();
        // Flip document root inertness when entering or leaving modal state.
        if old.is_some() != new.is_some()
            && let Some(root) = self.document_element(document)
            && self.is_connected(root)
        {
            self.mark_local_style_recalc(root);
        }
        // Always restyle the old and new topmost modal dialogs themselves so
        // nested modal dialogs (`dialog1` -> `dialog2`) flip inertness even
        // though the document root stays inert.
        if let Some(old) = old
            && self.is_connected(old)
        {
            self.mark_local_style_recalc(old);
        }
        if let Some(new) = new
            && self.is_connected(new)
        {
            self.mark_local_style_recalc(new);
        }
    }

    /// Cleans up top-layer / modal / popover state when a connected node is
    /// removed from `document`.
    pub(crate) fn top_layer_node_removed(&self, document: NodeRef<'gc>, node: NodeRef<'gc>) {
        let Some(data) = self.existing_top_layer_data(node) else {
            return;
        };
        if data.popover_open.get() {
            data.popover_open.set(false);
        }
        if data.in_top_layer.get() {
            let _ = self.remove_from_top_layer(document, node);
        } else if data.is_modal.get() {
            data.is_modal.set(false);
            self.sync_topmost_modal_dialog(document);
        }
    }

    /// Whether `element` is an HTML element carrying the `inert` content
    /// attribute (HTML §6.3: non-HTML elements such as `<svg inert>` or
    /// `<math inert>` ignore the attribute).
    #[inline]
    pub fn has_html_inert_attribute(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen_inert() {
            debug_assert!(
                self.kind(element) != NodeKind::Element
                    || self
                        .attribute_value_by_id(element, names::local::INERT)
                        .is_none(),
                "element with `inert` attribute must have INERT_SEEN set"
            );
            return false;
        }
        self.kind(element) == NodeKind::Element
            && element.qualified_name().namespace() == names::HTML_NAMESPACE
            && self
                .attribute_value_by_id(element, names::local::INERT)
                .is_some()
    }

    /// Whether `node` is inert in its document (HTML §6.3 "Inert subtrees"):
    /// true when an inclusive flat-tree HTML ancestor carries `inert`, or when
    /// `node` is connected to a document with an active modal `<dialog>` and
    /// lies outside that topmost modal dialog's inclusive flat-tree subtree.
    /// The topmost modal `<dialog>` escapes `inert` attributes on its own
    /// ancestors, while still honoring `inert` on itself or its descendants.
    /// Inertness does not cross into child `<iframe>` documents.
    pub fn is_inert(&self, node: NodeRef<'gc>) -> bool {
        let document = self.document_of(node);
        let modal = if self.is_connected(node) {
            self.topmost_modal_dialog(document)
        } else {
            None
        };
        if !self.has_seen_inert() && modal.is_none() {
            return false;
        }
        let mut current = Some(node);
        while let Some(cur) = current {
            if self.has_html_inert_attribute(cur) {
                return true;
            }
            if let Some(modal_dialog) = modal
                && Gc::ptr_eq(cur, modal_dialog)
            {
                return false;
            }
            current = self.flat_tree_parent(cur);
        }
        modal.is_some()
    }
}

#[cfg(test)]
mod tests {
    use elise::Gc;

    use crate::{Dom, QualName, ShadowRootInit, ShadowRootMode, SlotAssignmentMode, StyleFlags};

    fn svg_name(local: &str) -> QualName<'_> {
        QualName {
            namespace: Some("http://www.w3.org/2000/svg"),
            prefix: None,
            local,
        }
    }

    #[test]
    fn top_layer_stack_order_version_and_disconnect_cleanup() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let html = cx.create_element(doc, QualName::html("html"));
            let body = cx.create_element(doc, QualName::html("body"));
            let a = cx.create_element(doc, QualName::html("dialog"));
            let b = cx.create_element(doc, QualName::html("div"));
            let c = cx.create_element(doc, QualName::html("dialog"));
            cx.append_child(doc, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.append_child(body, a).unwrap();
            cx.append_child(body, b).unwrap();
            cx.append_child(body, c).unwrap();

            assert!(!cx.has_seen_top_layer());
            assert!(!cx.has_top_layer(doc));
            assert_eq!(cx.top_layer_version(doc), 0);

            assert!(cx.add_to_top_layer(doc, a));
            assert!(!cx.add_to_top_layer(doc, a));
            assert!(cx.add_to_top_layer(doc, b));
            assert!(cx.add_to_top_layer(doc, c));
            assert!(cx.has_seen_top_layer());
            assert!(cx.has_top_layer(doc));
            assert_eq!(cx.top_layer_version(doc), 3);
            let list = cx.top_layer_elements(doc);
            assert_eq!(list.len(), 3);
            assert!(Gc::ptr_eq(list[0], a));
            assert!(Gc::ptr_eq(list[1], b));
            assert!(Gc::ptr_eq(list[2], c));

            // Removing the middle element preserves order of remaining entries.
            cx.set_popover_open(b, true);
            assert!(cx.is_popover_open(b));
            assert!(cx.remove_from_top_layer(doc, b));
            assert!(!cx.remove_from_top_layer(doc, b));
            assert!(!cx.is_in_top_layer(b));
            assert_eq!(cx.top_layer_version(doc), 4);
            let list = cx.top_layer_elements(doc);
            assert_eq!(list.len(), 2);
            assert!(Gc::ptr_eq(list[0], a));
            assert!(Gc::ptr_eq(list[1], c));

            // Disconnecting a top-layer modal element removes it and clears modal state.
            cx.set_modal_dialog(doc, c, true);
            assert!(cx.is_modal_dialog(c));
            assert!(
                cx.topmost_modal_dialog(doc)
                    .is_some_and(|node| Gc::ptr_eq(node, c))
            );
            cx.remove(c);
            assert!(!cx.is_in_top_layer(c));
            assert!(!cx.is_modal_dialog(c));
            assert!(cx.topmost_modal_dialog(doc).is_none());
            let list = cx.top_layer_elements(doc);
            assert_eq!(list.len(), 1);
            assert!(Gc::ptr_eq(list[0], a));
        });
    }

    #[test]
    fn is_inert_handles_html_namespace_slots_and_modal_dialog_escape() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let html = cx.create_element(doc, QualName::html("html"));
            let body = cx.create_element(doc, QualName::html("body"));
            let wrapper = cx.create_element(doc, QualName::html("div"));
            let dialog1 = cx.create_element(doc, QualName::html("dialog"));
            let inside_d1 = cx.create_element(doc, QualName::html("button"));
            let dialog2 = cx.create_element(doc, QualName::html("dialog"));
            let inside_d2 = cx.create_element(doc, QualName::html("button"));
            let outside = cx.create_element(doc, QualName::html("button"));
            let svg = cx.create_element(doc, svg_name("svg"));
            let rect = cx.create_element(doc, svg_name("rect"));
            let host = cx.create_element(doc, QualName::html("div"));
            let slotted = cx.create_element(doc, QualName::html("span"));

            cx.append_child(doc, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.append_child(body, wrapper).unwrap();
            cx.append_child(wrapper, dialog1).unwrap();
            cx.append_child(dialog1, inside_d1).unwrap();
            cx.append_child(body, dialog2).unwrap();
            cx.append_child(dialog2, inside_d2).unwrap();
            cx.append_child(body, outside).unwrap();
            cx.append_child(body, svg).unwrap();
            cx.append_child(svg, rect).unwrap();
            cx.append_child(body, host).unwrap();
            cx.append_child(host, slotted).unwrap();

            let shadow = cx.attach_shadow(
                host,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: false,
                    slot_assignment: SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: false,
                },
            );
            let inert_shadow_div = cx.create_element(doc, QualName::html("div"));
            let slot = cx.create_element(doc, QualName::html("slot"));
            cx.append_child(shadow, inert_shadow_div).unwrap();
            cx.append_child(inert_shadow_div, slot).unwrap();

            assert!(!cx.has_seen_inert());
            assert!(!cx.is_inert(outside));

            // Non-HTML element's own `inert` attribute is ignored.
            cx.set_attribute(svg, "inert", "");
            assert!(cx.has_seen_inert());
            assert!(!cx.has_html_inert_attribute(svg));
            assert!(!cx.is_inert(svg));
            assert!(!cx.is_inert(rect));

            // Flat-tree inheritance through `<slot>` into an inert shadow subtree.
            cx.set_attribute(inert_shadow_div, "inert", "");
            assert!(cx.is_inert(slot));
            assert!(cx.is_inert(slotted));

            // Modal dialog escapes `inert` on an ancestor wrapper.
            cx.set_attribute(wrapper, "inert", "");
            assert!(cx.is_inert(wrapper));
            assert!(cx.is_inert(dialog1));
            assert!(cx.is_inert(inside_d1));

            cx.clear_style_flags(html);
            cx.clear_style_flags(dialog1);
            cx.add_to_top_layer(doc, dialog1);
            cx.set_modal_dialog(doc, dialog1, true);
            assert!(
                cx.style_flags(html)
                    .contains(StyleFlags::LOCAL_STYLE_RECALC)
            );
            assert!(
                cx.style_flags(dialog1)
                    .contains(StyleFlags::LOCAL_STYLE_RECALC)
            );
            assert!(cx.is_inert(outside));
            assert!(cx.is_inert(wrapper));
            assert!(!cx.is_inert(dialog1));
            assert!(!cx.is_inert(inside_d1));

            // `inert` on the modal dialog itself still makes it and its subtree inert.
            cx.set_attribute(dialog1, "inert", "");
            assert!(cx.is_inert(dialog1));
            assert!(cx.is_inert(inside_d1));
            cx.remove_attribute(dialog1, "inert");
            assert!(!cx.is_inert(inside_d1));

            // Opening a second modal dialog on top makes the first modal dialog inert
            // and marks both old and new topmost modal dialogs for restyle.
            cx.clear_style_flags(dialog1);
            cx.clear_style_flags(dialog2);
            cx.add_to_top_layer(doc, dialog2);
            cx.set_modal_dialog(doc, dialog2, true);
            assert!(
                cx.style_flags(dialog1)
                    .contains(StyleFlags::LOCAL_STYLE_RECALC)
            );
            assert!(
                cx.style_flags(dialog2)
                    .contains(StyleFlags::LOCAL_STYLE_RECALC)
            );
            assert!(cx.is_inert(dialog1));
            assert!(cx.is_inert(inside_d1));
            assert!(!cx.is_inert(dialog2));
            assert!(!cx.is_inert(inside_d2));

            // Closing the second modal dialog restores the first.
            cx.remove_from_top_layer(doc, dialog2);
            assert!(
                cx.topmost_modal_dialog(doc)
                    .is_some_and(|node| Gc::ptr_eq(node, dialog1))
            );
            assert!(!cx.is_inert(dialog1));
            assert!(!cx.is_inert(inside_d1));
            assert!(cx.is_inert(dialog2));

            // Closing the last modal dialog makes the document non-inert again.
            cx.remove_from_top_layer(doc, dialog1);
            assert!(cx.topmost_modal_dialog(doc).is_none());
            assert!(!cx.is_inert(outside));
            assert!(cx.is_inert(dialog1)); // still under `wrapper[inert]`
        });
    }
}
