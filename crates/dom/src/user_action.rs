//! A document's user action states (Blink's `Document::hover_element_`,
//! `active_element_`, `focused_element_` and `UserActionElementSet`): the
//! element the pointer is over, the one a button went down on and the one
//! with the focus, each with its ancestors a chain that `:hover`,
//! `:active` and `:focus-within` match (`:focus` and `:focus-visible` the
//! focused element alone, while the page has the system's focus). Each element of a chain has
//! its bit (`HOVERED`, `ACTIVE`), so that matching reads one bit; moving a
//! chain changes the bits, and notes the change for the style phase, only
//! where the old and the new chains differ.

use std::cell::Cell;

use elise::{Gc, GcObject, Member};

use crate::sites;
use crate::style::{
    ACTIVE, FOCUS_BITS, FOCUS_CHAIN, FOCUS_VISIBLE, FOCUS_WITHIN, FOCUSED, HOVERED,
};
use crate::{AttributeChanges, Cx, Node, NodeKind, NodeRef};

/// Fixed `pointerId` for the mouse pointer (Blink's `PointerEventFactory::kMouseId`).
pub const MOUSE_POINTER_ID: i32 = 1;

/// Failure reasons for `Element.setPointerCapture()` and
/// `Element.releasePointerCapture()` (Pointer Events Level 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerCaptureError {
    /// `pointerId` does not match an active pointer.
    NotFound,
    /// Target element is not connected to a document tree.
    InvalidState,
}

/// First half of processing pending pointer capture for a document.
pub enum PointerCaptureStep<'gc> {
    /// No pending transition or deferred disconnected release in this document;
    /// holds the current active capture target override, if any.
    Unchanged(Option<NodeRef<'gc>>),
    /// A capture transition must fire `lostpointercapture` (at `lost_target`,
    /// when present), commit the latest pending target, update pointer
    /// boundaries, and fire `gotpointercapture` when a new target took capture.
    Transition { lost_target: Option<NodeRef<'gc>> },
}

/// Lazy per-local-root mouse pointer capture state hung on the root document's
/// `DocumentData` (Blink's `PointerEventManager` capture maps). Stored in the
/// GC heap so DOM methods invoked during `EventHandler::handle_mouse()` do not
/// need re-entrant mutable access to `EventHandler`.
#[derive(GcObject)]
pub struct PointerCaptureState {
    active_buttons: Cell<u16>,
    mouse_known: Cell<bool>,
    active_document: Member<Node>,
    pending_target: Member<Node>,
    active_target: Member<Node>,
    lost_document: Member<Node>,
}

impl<'gc> Cx<'_, 'gc> {
    /// `document`'s hover element (the bottom of its `:hover` chain).
    pub fn hover_element(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?.hover.get(self.gc)
    }

    /// `document`'s active element: the bottom of its `:active` chain (not
    /// `document.activeElement`, which is the focused one).
    pub fn active_element(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?.active.get(self.gc)
    }

    /// Whether `element` matches `:hover`.
    pub fn is_hovered(&self, element: NodeRef<'gc>) -> bool {
        element.flags.get() & HOVERED != 0
    }

    /// Whether `element` matches `:active`.
    pub fn is_active(&self, element: NodeRef<'gc>) -> bool {
        element.flags.get() & ACTIVE != 0
    }

    /// `document`'s hover element is `element` (one in its tree), or none.
    pub fn set_hover_element(&self, document: NodeRef<'gc>, element: Option<NodeRef<'gc>>) {
        let Some(data) = self.user_action_data(document, element.is_some()) else {
            return;
        };
        let old = data.hover.get(self.gc);
        data.hover.set(self.gc, element);
        let old_chain = self.hover_chain(old);
        let new_chain = self.hover_chain(element);
        self.move_chains(&old_chain, &new_chain, HOVERED, AttributeChanges::HOVER);
    }

    /// Recomputes `:hover` flags along `document`'s current hover chain after
    /// an element enters or leaves the top layer (where `:hover` stops).
    pub(crate) fn refresh_hover_chain(&self, document: NodeRef<'gc>) {
        let Some(hover) = self.hover_element(document) else {
            return;
        };
        let full = self.element_chain(Some(hover));
        let desired = self.hover_chain(Some(hover));
        for &element in &desired {
            let flags = element.flags.get();
            if flags & HOVERED == 0 {
                element.flags.set(flags | HOVERED);
                self.state_changed(element, AttributeChanges::HOVER);
            }
        }
        for &element in &full[desired.len().min(full.len())..] {
            let flags = element.flags.get();
            if flags & HOVERED != 0 {
                element.flags.set(flags & !HOVERED);
                self.state_changed(element, AttributeChanges::HOVER);
            }
        }
    }

    /// HTML §6.6.3 sequential focus navigation starting point of `document`.
    pub fn sequential_focus_starting_point(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?
            .sequential_focus_starting_point
            .get(self.gc)
    }

    /// Sets `document`'s sequential focus navigation starting point.
    pub fn set_sequential_focus_starting_point(
        &self,
        document: NodeRef<'gc>,
        node: Option<NodeRef<'gc>>,
    ) {
        let Some(data) = self.user_action_data(document, node.is_some()) else {
            return;
        };
        data.sequential_focus_starting_point.set(self.gc, node);
    }

    /// Clears `document`'s sequential focus navigation starting point if it is
    /// no longer connected.
    pub(crate) fn clear_disconnected_focus_starting_point(&self, document: NodeRef<'gc>) {
        let Some(data) = self.document_data(document) else {
            return;
        };
        if data
            .sequential_focus_starting_point
            .get(self.gc)
            .is_some_and(|node| !self.is_connected(node))
        {
            data.sequential_focus_starting_point.set(self.gc, None);
        }
    }

    /// `document`'s active element is `element` (one in its tree), or none.
    pub fn set_active_element(&self, document: NodeRef<'gc>, element: Option<NodeRef<'gc>>) {
        let Some(data) = self.user_action_data(document, element.is_some()) else {
            return;
        };
        let old = data.active.get(self.gc);
        data.active.set(self.gc, element);
        self.move_chain(old, element, ACTIVE, AttributeChanges::ACTIVE);
    }

    /// `document`'s focused element (none: its viewport has the focus).
    pub fn focused_element(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?.focused.get(self.gc)
    }

    /// Whether `element` matches `:focus`, `:focus-within`, `:focus-visible`.
    pub fn is_focused(&self, element: NodeRef<'gc>) -> bool {
        element.flags.get() & FOCUSED != 0
    }

    pub fn has_focus_within(&self, element: NodeRef<'gc>) -> bool {
        element.flags.get() & FOCUS_WITHIN != 0
    }

    pub fn is_focus_visible(&self, element: NodeRef<'gc>) -> bool {
        element.flags.get() & FOCUS_VISIBLE != 0
    }

    /// `document`'s focused element is `element` (one in its tree), or none
    /// (its viewport), showing a ring if `visible`; what matches as its
    /// window's page's focus says (`set_page_focused`).
    pub fn set_focused_element(
        &self,
        document: NodeRef<'gc>,
        element: Option<NodeRef<'gc>>,
        visible: bool,
    ) {
        let Some(data) = self.user_action_data(document, element.is_some()) else {
            return;
        };
        let old = data.focused.get(self.gc);
        data.focused.set(self.gc, element);
        let matching = data
            .window
            .get(self.gc)
            .is_some_and(|window| self.page_focused(window));
        self.move_focus_chain(old, element, matching, visible);
        if let Some(media) = element.and_then(|element| self.media_controls_around(element)) {
            self.media_focused(media);
        }
    }

    /// `window`'s page took or lost the system's focus: the page knows,
    /// and `window`'s document's focus states follow (no events: the
    /// API's). The page's other documents' are the caller's
    /// (`page_focus_changed` for each). Nothing for a window of no page.
    pub fn set_page_focused(&self, window: Gc<'gc, crate::Window>, focused: bool) {
        let Some(page) = self.document_page(self.window_document(window)) else {
            return;
        };
        // The same as it was: the focused element's states stay as they
        // are (shown or not).
        if self.set_page_is_focused(page, focused) {
            self.page_focus_changed(window, focused);
        }
    }

    /// `window`'s page took or lost the system's focus (the page knows
    /// already): its document's focus states follow.
    pub fn page_focus_changed(&self, window: Gc<'gc, crate::Window>, focused: bool) {
        let document = self.window_document(window);
        if let Some(element) = self.focused_element(document) {
            let visible = element.flags.get() & FOCUS_VISIBLE != 0 || self.focus_visible(window);
            self.move_focus_chain(Some(element), Some(element), focused, visible);
        }
    }

    /// The focus chain from `old` to `new`: each element of either gets the
    /// bits it should have now (the chain's; while `matching`,
    /// `:focus-within`'s, and the new one's `:focus` and, if `visible`,
    /// `:focus-visible`), and those whose matching bits changed are noted.
    fn move_focus_chain(
        &self,
        old: Option<NodeRef<'gc>>,
        new: Option<NodeRef<'gc>>,
        matching: bool,
        visible: bool,
    ) {
        let old_chain = self.element_chain(old);
        let new_chain = self.element_chain(new);
        let elements = old_chain
            .iter()
            .chain(new_chain.iter())
            .enumerate()
            .filter(|&(index, element)| {
                // Once each: the old chain's not in the new one, then the new one's.
                index >= old_chain.len()
                    || !new_chain.iter().any(|&other| Gc::ptr_eq(other, *element))
            })
            .map(|(_, &element)| element);
        for element in elements {
            let in_new = new_chain.iter().any(|&other| Gc::ptr_eq(other, element));
            let is_new = new.is_some_and(|new| Gc::ptr_eq(new, element));
            let mut bits = 0;
            if in_new {
                bits |= FOCUS_CHAIN;
                if matching {
                    bits |= FOCUS_WITHIN;
                    if is_new {
                        bits |= FOCUSED;
                        if visible {
                            bits |= FOCUS_VISIBLE;
                        }
                    }
                }
            }
            let flags = element.flags.get();
            let changed = (flags & FOCUS_BITS) ^ bits;
            if changed == 0 {
                continue;
            }
            element.flags.set((flags & !FOCUS_BITS) | bits);
            let mut states = 0;
            if changed & FOCUSED != 0 {
                states |= AttributeChanges::FOCUS;
            }
            if changed & FOCUS_WITHIN != 0 {
                states |= AttributeChanges::FOCUS_WITHIN;
            }
            if changed & FOCUS_VISIBLE != 0 {
                states |= AttributeChanges::FOCUS_VISIBLE;
            }
            if states != 0 {
                self.state_changed(element, states);
            }
        }
    }

    /// `document`'s data, made if `make` (a document of no window has none
    /// till it needs it); none for a document with none to clear.
    fn user_action_data(
        &self,
        document: NodeRef<'gc>,
        make: bool,
    ) -> Option<Gc<'gc, crate::DocumentData>> {
        if make {
            Some(self.ensure_document_data(document))
        } else {
            self.document_data(document)
        }
    }

    /// The chain of `bit` (`state` for the style phase) from `old` to
    /// `new`: the elements of the old one not in the new one lose it, those
    /// of the new one not in the old one get it.
    fn move_chain(
        &self,
        old: Option<NodeRef<'gc>>,
        new: Option<NodeRef<'gc>>,
        bit: u32,
        state: u32,
    ) {
        let old = self.element_chain(old);
        let new = self.element_chain(new);
        self.move_chains(&old, &new, bit, state);
    }

    fn move_chains(&self, old: &[NodeRef<'gc>], new: &[NodeRef<'gc>], bit: u32, state: u32) {
        // What both chains end with: the ancestors that keep the state.
        let shared = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|&(&a, &b)| Gc::ptr_eq(a, b))
            .count();
        for &element in &old[..old.len().saturating_sub(shared)] {
            element.flags.set(element.flags.get() & !bit);
            self.state_changed(element, state);
        }
        for &element in &new[..new.len().saturating_sub(shared)] {
            element.flags.set(element.flags.get() | bit);
            self.state_changed(element, state);
        }
    }

    /// `element` and its flat-tree element ancestors for `:hover`, stopping
    /// inclusively at any top-layer element (Selectors 4 / HTML top layer).
    fn hover_chain(&self, element: Option<NodeRef<'gc>>) -> Vec<NodeRef<'gc>> {
        if !self.has_seen_top_layer() {
            return self.element_chain(element);
        }
        let mut chain = Vec::new();
        let mut cur = element;
        while let Some(node) = cur {
            if self.kind(node) != NodeKind::Element {
                break;
            }
            chain.push(node);
            if self.is_in_top_layer(node) {
                break;
            }
            cur = self.flat_tree_parent(node);
        }
        chain
    }

    /// `element` and its ancestors that are elements, `element` first: in
    /// the flat tree (a host's `:hover` with what is in its shadow tree, a
    /// slot's with what is assigned to it), as Blink's chains are.
    fn element_chain(&self, element: Option<NodeRef<'gc>>) -> Vec<NodeRef<'gc>> {
        std::iter::successors(element, |&node| self.flat_tree_parent(node))
            .take_while(|&node| self.kind(node) == NodeKind::Element)
            .collect()
    }

    /// The bottom of a chain of `states` (`HOVERED`, `ACTIVE`) went with a
    /// subtree taken out of `light_parent` (whose flat-tree parent prior to
    /// detachment was `flat_parent`), whose bits are cleared: the chain ends
    /// at `flat_parent` now if it is an element holding the state (Blink's
    /// `Document::HoveredElementDetached`).
    pub(crate) fn user_action_element_removed(
        &self,
        light_parent: NodeRef<'gc>,
        flat_parent: NodeRef<'gc>,
        states: u32,
    ) {
        let Some(data) = self.document_data(self.document_of(light_parent)) else {
            return;
        };
        // The focused element went: the viewport has the focus, with no
        // events (HTML's removing steps, Blink's
        // `Document::RemoveFocusedElementOfSubtree`); the chain left above
        // loses its bits.
        if states & FOCUS_CHAIN != 0 {
            data.focused.set(self.gc, None);
            let above: Vec<NodeRef<'gc>> = self.element_chain(Some(flat_parent));
            for element in above {
                let flags = element.flags.get();
                if flags & FOCUS_BITS == 0 {
                    break;
                }
                element.flags.set(flags & !FOCUS_BITS);
                if flags & FOCUS_WITHIN != 0 {
                    self.state_changed(element, AttributeChanges::FOCUS_WITHIN);
                }
            }
        }
        let parent_el = (self.kind(flat_parent) == NodeKind::Element).then_some(flat_parent);
        if states & HOVERED != 0 {
            let next = parent_el.filter(|&el| el.flags.get() & HOVERED != 0);
            data.hover.set(self.gc, next);
        }
        if states & ACTIVE != 0 {
            let next = parent_el.filter(|&el| el.flags.get() & ACTIVE != 0);
            data.active.set(self.gc, next);
        }
    }

    #[inline]
    pub(crate) fn pointer_capture_root(&self, document: NodeRef<'gc>) -> NodeRef<'gc> {
        let mut at = document;
        let mut slow = document;
        let mut advance_slow = false;
        while let Some(parent) = self.local_parent_document(at) {
            if advance_slow && Gc::ptr_eq(parent, slow) {
                break;
            }
            at = parent;
            if advance_slow && let Some(next_slow) = self.local_parent_document(slow) {
                slow = next_slow;
            }
            advance_slow = !advance_slow;
        }
        at
    }

    #[inline]
    fn pointer_capture(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, PointerCaptureState>> {
        self.document_data(self.pointer_capture_root(document))?
            .pointer_capture
            .get(self.gc)
    }

    fn ensure_pointer_capture(&self, document: NodeRef<'gc>) -> Gc<'gc, PointerCaptureState> {
        let top = self.pointer_capture_root(document);
        let data = self.ensure_document_data(top);
        if let Some(state) = data.pointer_capture.get(self.gc) {
            return state;
        }
        let state = self.gc.alloc_in(
            &sites::OTHER,
            PointerCaptureStateInit {
                active_buttons: Cell::new(0),
                mouse_known: Cell::new(false),
                active_document: None,
                pending_target: None,
                active_target: None,
                lost_document: None,
            },
        );
        data.pointer_capture.set(self.gc, Some(state));
        state
    }

    /// Records that the mouse pointer is active inside `document` (in its local
    /// root) with button bitmask `buttons`.
    pub fn set_pointer_mouse_state(&self, document: NodeRef<'gc>, buttons: u16) {
        let state = self.ensure_pointer_capture(document);
        state.mouse_known.set(true);
        state.active_buttons.set(buttons);
        state.active_document.set(self.gc, Some(document));
    }

    /// Clears all mouse pointer activity and capture slots for `top`'s local
    /// root once the pointer leaves its viewport.
    pub fn clear_pointer_mouse_state(&self, top: NodeRef<'gc>) {
        let Some(state) = self.pointer_capture(top) else {
            return;
        };
        state.mouse_known.set(false);
        state.active_buttons.set(0);
        state.active_document.set(self.gc, None);
        state.pending_target.set(self.gc, None);
        state.active_target.set(self.gc, None);
        state.lost_document.set(self.gc, None);
    }

    /// Clears the pending pointer capture override for `document`'s local root
    /// (used for implicit release right after `pointerup`).
    pub fn clear_pending_pointer_capture(&self, document: NodeRef<'gc>) {
        if let Some(state) = self.pointer_capture(document) {
            state.pending_target.set(self.gc, None);
        }
    }

    /// `Element.setPointerCapture(pointerId)` (Pointer Events Level 3).
    pub fn set_pointer_capture(
        &self,
        element: NodeRef<'gc>,
        pointer_id: i32,
    ) -> Result<(), PointerCaptureError> {
        let document = self.document_of(element);
        let Some(state) = self
            .pointer_capture(document)
            .filter(|state| pointer_id == MOUSE_POINTER_ID && state.mouse_known.get())
        else {
            return Err(PointerCaptureError::NotFound);
        };
        if !self.is_connected(element) {
            return Err(PointerCaptureError::InvalidState);
        }
        // Elements in a different document within the same local root share the
        // known mouse pointer but silently ignore capture requests.
        if !state
            .active_document
            .get(self.gc)
            .is_some_and(|active_doc| Gc::ptr_eq(active_doc, document))
        {
            return Ok(());
        }
        if state.active_buttons.get() == 0 {
            return Ok(());
        }
        state.pending_target.set(self.gc, Some(element));
        Ok(())
    }

    /// `Element.releasePointerCapture(pointerId)` (Pointer Events Level 3).
    pub fn release_pointer_capture(
        &self,
        element: NodeRef<'gc>,
        pointer_id: i32,
    ) -> Result<(), PointerCaptureError> {
        let document = self.document_of(element);
        let Some(state) = self
            .pointer_capture(document)
            .filter(|state| pointer_id == MOUSE_POINTER_ID && state.mouse_known.get())
        else {
            return Err(PointerCaptureError::NotFound);
        };
        if state
            .pending_target
            .get(self.gc)
            .is_some_and(|pending| Gc::ptr_eq(pending, element))
        {
            state.pending_target.set(self.gc, None);
        }
        Ok(())
    }

    /// `Element.hasPointerCapture(pointerId)` (Pointer Events Level 3): checks
    /// the pending capture target override immediately.
    pub fn has_pointer_capture(&self, element: NodeRef<'gc>, pointer_id: i32) -> bool {
        pointer_id == MOUSE_POINTER_ID
            && self
                .pointer_capture(self.document_of(element))
                .and_then(|state| state.pending_target.get(self.gc))
                .is_some_and(|pending| Gc::ptr_eq(pending, element))
    }

    /// Whether `document` owns the pending or active pointer capture target
    /// override, keeping drags from descending into child iframes.
    pub fn has_pointer_capture_in(&self, document: NodeRef<'gc>) -> bool {
        let Some(state) = self.pointer_capture(document) else {
            return false;
        };
        let in_doc = |node: NodeRef<'gc>| Gc::ptr_eq(self.document_of(node), document);
        state.pending_target.get(self.gc).is_some_and(in_doc)
            || state.active_target.get(self.gc).is_some_and(in_doc)
    }

    /// The connected active pointer capture target override inside `document`.
    pub fn active_pointer_capture_in(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.pointer_capture(document)?
            .active_target
            .get(self.gc)
            .filter(|&node| self.is_connected(node) && Gc::ptr_eq(self.document_of(node), document))
    }

    /// Whether a previously active capture target in `document` was removed
    /// from the tree and still owes `lostpointercapture` at `document`.
    pub fn has_lost_pointer_capture_in(&self, document: NodeRef<'gc>) -> bool {
        self.pointer_capture(document)
            .and_then(|state| state.lost_document.get(self.gc))
            .is_some_and(|lost| Gc::ptr_eq(lost, document))
    }

    /// Inspects `document`'s capture state before dispatching a pointer event,
    /// consuming any deferred `lost_document` or clearing the outgoing active
    /// target when it differs from the pending target.
    pub fn begin_pointer_capture_transition(
        &self,
        document: NodeRef<'gc>,
    ) -> PointerCaptureStep<'gc> {
        let Some(state) = self.pointer_capture(document) else {
            return PointerCaptureStep::Unchanged(None);
        };
        let in_doc = |node: NodeRef<'gc>| Gc::ptr_eq(self.document_of(node), document);
        if let Some(lost_doc) = state
            .lost_document
            .get(self.gc)
            .filter(|&lost| Gc::ptr_eq(lost, document))
        {
            state.lost_document.set(self.gc, None);
            return PointerCaptureStep::Transition {
                lost_target: Some(lost_doc),
            };
        }
        let active = state.active_target.get(self.gc).filter(|&n| in_doc(n));
        let pending = state.pending_target.get(self.gc).filter(|&n| in_doc(n));
        let same = match (active, pending) {
            (Some(a), Some(b)) => Gc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return PointerCaptureStep::Unchanged(active);
        }
        if let Some(prev) = active {
            state.active_target.set(self.gc, None);
            debug_assert!(self.is_connected(prev));
            PointerCaptureStep::Transition {
                lost_target: Some(prev),
            }
        } else {
            PointerCaptureStep::Transition { lost_target: None }
        }
    }

    /// Promotes `document`'s pending pointer capture override (if any) to the
    /// active slot and returns it. Disconnected nodes are already cleared by
    /// `pointer_capture_subtree_removed`.
    pub fn commit_pending_pointer_capture(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let state = self.pointer_capture(document)?;
        let next = state
            .pending_target
            .get(self.gc)
            .filter(|&node| Gc::ptr_eq(self.document_of(node), document));
        debug_assert!(next.is_none_or(|node| self.is_connected(node)));
        state.active_target.set(self.gc, next);
        next
    }

    /// Clears pending/active capture references disconnected by removing a
    /// connected subtree under `parent`, queuing `lostpointercapture` at the
    /// active target's document without firing events synchronously.
    #[inline]
    pub(crate) fn pointer_capture_subtree_removed(&self, parent: NodeRef<'gc>) {
        let Some(state) = self.pointer_capture(self.document_of(parent)) else {
            return;
        };
        if state
            .pending_target
            .get(self.gc)
            .is_some_and(|target| !self.is_connected(target))
        {
            state.pending_target.set(self.gc, None);
        }
        if let Some(active) = state
            .active_target
            .get(self.gc)
            .filter(|&target| !self.is_connected(target))
        {
            let lost_doc = self.document_of(active);
            state.active_target.set(self.gc, None);
            if state.lost_document.get(self.gc).is_none() {
                state.lost_document.set(self.gc, Some(lost_doc));
            }
        }
    }

    /// Drops pointer capture references tied to `document` when its frame
    /// navigates away or detaches (`top` captured before unlinking owners).
    pub(crate) fn pointer_capture_document_detached_on(
        &self,
        top: NodeRef<'gc>,
        document: NodeRef<'gc>,
    ) {
        let Some(data) = self.document_data(top) else {
            return;
        };
        if Gc::ptr_eq(top, document) {
            data.pointer_capture.set(self.gc, None);
            return;
        }
        let Some(state) = data.pointer_capture.get(self.gc) else {
            return;
        };
        let in_doc = |node: NodeRef<'gc>| Gc::ptr_eq(self.document_of(node), document);
        if state.pending_target.get(self.gc).is_some_and(in_doc) {
            state.pending_target.set(self.gc, None);
        }
        if state.active_target.get(self.gc).is_some_and(in_doc) {
            state.active_target.set(self.gc, None);
        }
        if state
            .lost_document
            .get(self.gc)
            .is_some_and(|lost| Gc::ptr_eq(lost, document))
        {
            state.lost_document.set(self.gc, None);
        }
        if state
            .active_document
            .get(self.gc)
            .is_some_and(|active_doc| Gc::ptr_eq(active_doc, document))
        {
            state.active_document.set(self.gc, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Dom, QualName};

    #[test]
    fn frame_replace_and_detach_clear_root_pointer_capture_state() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let page = cx.create_page(None, false, false);
            let parent_doc = cx.create_document(true);
            let parent_frame = cx.create_frame(Some(page));
            cx.set_frame_document(parent_frame, parent_doc);
            let html = cx.create_element(parent_doc, QualName::html("html"));
            let body = cx.create_element(parent_doc, QualName::html("body"));
            let iframe = cx.create_element(parent_doc, QualName::html("iframe"));
            cx.append_child(parent_doc, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.append_child(body, iframe).unwrap();

            let make_child = |iframe| {
                let doc = cx.create_document(true);
                let c_html = cx.create_element(doc, QualName::html("html"));
                let c_div = cx.create_element(doc, QualName::html("div"));
                cx.append_child(doc, c_html).unwrap();
                cx.append_child(c_html, c_div).unwrap();
                let frame = cx
                    .content_frame(iframe)
                    .unwrap_or_else(|| cx.create_child_frame(iframe));
                cx.set_frame_document(frame, doc);
                (doc, c_div, frame)
            };

            let (child_doc, child_div, child_frame) = make_child(iframe);
            cx.set_pointer_mouse_state(child_doc, 1);
            cx.set_pointer_capture(child_div, 1).unwrap();
            let root_state = cx
                .document_data(parent_doc)
                .unwrap()
                .pointer_capture
                .get(cx.gc)
                .unwrap();
            assert!(root_state.pending_target.get(cx.gc).is_some());

            // Replacing the child frame's document drops the root's pointer to it.
            let replacement = cx.create_document(true);
            cx.set_frame_document(child_frame, replacement);
            assert!(root_state.pending_target.get(cx.gc).is_none());
            assert!(root_state.active_document.get(cx.gc).is_none());

            // Detaching the child frame drops the root's pointer to it as well.
            let (child_doc, child_div, child_frame) = make_child(iframe);
            cx.set_pointer_mouse_state(child_doc, 1);
            cx.set_pointer_capture(child_div, 1).unwrap();
            assert!(root_state.pending_target.get(cx.gc).is_some());
            cx.detach_frame(child_frame);
            assert!(root_state.pending_target.get(cx.gc).is_none());
            assert!(root_state.active_document.get(cx.gc).is_none());
        });
    }
}
