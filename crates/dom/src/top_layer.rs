//! Document top layer stack (Fullscreen / CSS Position 4 / HTML `<dialog>` and
//! Popover API, Blink's `Document::top_layer_elements_`), per-document
//! inertness (`inert` attribute and modal dialog blocking, Blink's
//! `Document::ActiveModalDialog`), `ToggleEventData`, and the internal close
//! request stack (HTML §6.6.7 close watcher manager, Blink's
//! `CloseWatcher::WatcherStack`).

use std::cell::{Cell, RefCell};

use elise::{Gc, GcObject, HeapVector, LocalExternal, Member};

use crate::style::AttributeChanges;
use crate::{Cx, DomString, Event, Node, NodeId, NodeKind, NodeRef, names, sites};

/// Toggle state reported by `ToggleEvent` (`"closed"` / `"open"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleState {
    Closed,
    Open,
}

/// Kind of event queued in a document's pending fullscreen events list
/// (WHATWG Fullscreen "run the fullscreen steps").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenEventKind {
    Change,
    Error,
}

/// One queued entry in `DocumentData::pending_fullscreen_events`.
pub(crate) type PendingFullscreenEvent = (FullscreenEventKind, NodeId);

impl ToggleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Closed => 1,
            Self::Open => 2,
        }
    }

    fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Closed),
            2 => Some(Self::Open),
            _ => None,
        }
    }
}

/// Computed `closedby` state of an HTML `<dialog>` element (HTML §4.11.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogClosedBy {
    Any,
    CloseRequest,
    None,
}

impl DialogClosedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::CloseRequest => "closerequest",
            Self::None => "none",
        }
    }
}

/// Computed `popover` attribute state of an HTML element (HTML §6.12.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverState {
    None,
    Auto,
    Manual,
}

impl PopoverState {
    pub fn from_attribute(value: Option<&str>) -> Self {
        match value {
            None => Self::None,
            Some(v) if v.is_empty() || v.eq_ignore_ascii_case("auto") => Self::Auto,
            // Invalid value default is "manual" (HTML §6.12.1).
            Some(_) => Self::Manual,
        }
    }

    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Auto => Some("auto"),
            Self::Manual => Some("manual"),
        }
    }
}

/// Computed `popovertargetaction` attribute state (HTML §6.12.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverTargetAction {
    Toggle,
    Show,
    Hide,
}

impl PopoverTargetAction {
    pub fn from_attribute(value: Option<&str>) -> Self {
        match value {
            Some(v) if v.eq_ignore_ascii_case("show") => Self::Show,
            Some(v) if v.eq_ignore_ascii_case("hide") => Self::Hide,
            _ => Self::Toggle,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Show => "show",
            Self::Hide => "hide",
        }
    }
}

/// Readonly payload attached to `Event::data` for `ToggleEvent` (HTML §6.1.3 /
/// Blink's `ToggleEvent`).
#[derive(GcObject)]
pub struct ToggleEventData {
    old_state: LocalExternal<DomString>,
    new_state: LocalExternal<DomString>,
    source: Member<Node>,
}

/// Element kind tracked by an entry in [`CloseWatcherStack`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseWatcherTarget {
    Dialog(NodeId),
    Popover(NodeId),
}

/// Snapshot of a single close-watcher entry: `(watcher_id, target, enabled)`.
pub type CloseWatcherEntryInfo = (u64, CloseWatcherTarget, bool);

#[derive(Debug, Clone, Copy)]
struct CloseWatcherEntry {
    id: u64,
    target: CloseWatcherTarget,
    enabled: bool,
}

/// Per-document internal close-request stack implementing HTML §6.6.7 close
/// watcher grouping and user-activation abuse prevention without exposing
/// `window.CloseWatcher` to script.
pub(crate) struct CloseWatcherStack {
    groups: Vec<Vec<CloseWatcherEntry>>,
    allowed_groups: usize,
    next_user_interaction_allows_group: bool,
    next_id: u64,
}

impl CloseWatcherStack {
    pub(crate) fn new() -> Self {
        Self {
            groups: Vec::new(),
            allowed_groups: 1,
            next_user_interaction_allows_group: true,
            next_id: 0,
        }
    }

    fn notify_user_activation(&mut self) {
        if self.next_user_interaction_allows_group {
            self.allowed_groups = self.allowed_groups.saturating_add(1);
            self.next_user_interaction_allows_group = false;
        }
    }

    fn establish(&mut self, target: CloseWatcherTarget, enabled: bool) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let id = self.next_id;
        let entry = CloseWatcherEntry {
            id,
            target,
            enabled,
        };
        if self.groups.len() < self.allowed_groups {
            self.groups.push(vec![entry]);
        } else if let Some(last) = self.groups.last_mut() {
            last.push(entry);
        } else {
            self.groups.push(vec![entry]);
        }
        self.next_user_interaction_allows_group = true;
        id
    }

    fn set_enabled(&mut self, id: u64, enabled: bool) {
        for group in &mut self.groups {
            for entry in group {
                if entry.id == id {
                    entry.enabled = enabled;
                    return;
                }
            }
        }
    }

    fn destroy(&mut self, id: u64) {
        for group_idx in 0..self.groups.len() {
            if let Some(pos) = self.groups[group_idx].iter().position(|e| e.id == id) {
                self.groups[group_idx].remove(pos);
                if self.groups[group_idx].is_empty() {
                    self.groups.remove(group_idx);
                }
                return;
            }
        }
    }

    fn is_live(&self, id: u64) -> bool {
        self.groups
            .iter()
            .any(|group| group.iter().any(|entry| entry.id == id))
    }

    /// Consumes a user close request (`Escape` or light dismiss) against the
    /// topmost group, returning `(entries_in_reverse_order, can_prevent_close)`.
    fn begin_close_request(&mut self) -> Option<(Vec<CloseWatcherEntryInfo>, bool)> {
        let top = self.groups.last()?;
        let can_prevent_close = self.groups.len() < self.allowed_groups;
        let entries: Vec<CloseWatcherEntryInfo> = top
            .iter()
            .rev()
            .map(|entry| (entry.id, entry.target, entry.enabled))
            .collect();
        if self.allowed_groups > 1 {
            self.allowed_groups = self.allowed_groups.saturating_sub(1);
        }
        self.next_user_interaction_allows_group = true;
        Some((entries, can_prevent_close))
    }

    /// Returns the topmost dialog entry in the topmost group if there is one
    /// (used by `<dialog closedby="any">` light dismiss so an inner
    /// `closedby="none"` dialog blocks an outer `closedby="any"` dialog).
    fn topmost_entry(&self) -> Option<CloseWatcherEntryInfo> {
        self.groups
            .last()
            .and_then(|group| group.last())
            .map(|entry| (entry.id, entry.target, entry.enabled))
    }

    /// Returns the topmost `Dialog` entry in the stack, skipping over any
    /// `Popover` entries above it (used on `pointerdown` so a dialog under an
    /// auto popover can still be light-dismissed once that popover dismisses
    /// on `pointerup`, while an inner `closedby="none"` dialog still blocks an
    /// outer `closedby="any"` dialog).
    fn topmost_dialog_entry(&self) -> Option<CloseWatcherEntryInfo> {
        for group in self.groups.iter().rev() {
            for entry in group.iter().rev() {
                if matches!(entry.target, CloseWatcherTarget::Dialog(_)) {
                    return Some((entry.id, entry.target, entry.enabled));
                }
            }
        }
        None
    }
}

/// Lazily allocated per-element top layer / dialog / popover state attached to
/// `ElementData::top_layer`.
#[derive(GcObject)]
pub(crate) struct TopLayerData {
    pub(crate) in_top_layer: Cell<bool>,
    pub(crate) is_modal: Cell<bool>,
    pub(crate) popover_open: Cell<bool>,
    pub(crate) is_fullscreen: Cell<bool>,
    /// Whether `element.requestFullscreen()` directly entered fullscreen on
    /// this element (as opposed to solely acting as an ancestor `<iframe>` for
    /// a descendant fullscreen frame).
    pub(crate) is_direct_fullscreen: Cell<bool>,
    /// Whether this element is currently hosting a descendant fullscreen frame
    /// (WHATWG Fullscreen "iframe fullscreen flag").
    pub(crate) is_ancestor_fullscreen: Cell<bool>,
    /// Whether the currently open popover was opened in `"auto"` state (tracked
    /// independently of live attribute value so attribute mutations still hide
    /// from `DocumentData::auto_popover_list`).
    pub(crate) popover_opened_as_auto: Cell<bool>,
    /// Re-entrancy guard while a popover is running `showPopover`/`hidePopover`
    /// `beforetoggle` steps.
    pub(crate) popover_showing_or_hiding: Cell<bool>,
    /// Invoker element (`source` or button) that opened this popover.
    pub(crate) popover_invoker: Member<Node>,
    /// Explicitly set IDL `popoverTargetElement` reference (HTML §2.6.1.1).
    pub(crate) explicit_popover_target: Member<Node>,
    /// Guard so setting `popovertarget=""` from `set_explicit_popover_target`
    /// does not clear `explicit_popover_target`.
    pub(crate) setting_explicit_popover_target: Cell<bool>,
    /// `<dialog>`'s `returnValue` (HTML §4.11.4).
    pub(crate) return_value: LocalExternal<RefCell<DomString>>,
    /// Element focused before `<dialog>` opened (cleared on close or
    /// disconnect).
    pub(crate) previously_focused: Member<Node>,
    /// Element focused before popover opened (kept separate from `<dialog>` so
    /// a `<dialog popover>` does not clobber its dialog focus target).
    pub(crate) popover_previously_focused: Member<Node>,
    /// Original `oldState` of a queued coalesced `<dialog>` `toggle` event task
    /// (0 = none, 1 = Closed, 2 = Open).
    pub(crate) pending_toggle_old_state: Cell<u8>,
    /// Latest `newState` of a queued coalesced `<dialog>` `toggle` event task
    /// (0 = none, 1 = Closed, 2 = Open).
    pub(crate) pending_toggle_new_state: Cell<u8>,
    /// Latest `source` element of a queued coalesced `<dialog>` `toggle` task.
    pub(crate) pending_toggle_source: Member<Node>,
    /// Monotonic generation identifying the latest queued `<dialog>` `toggle` task.
    pub(crate) pending_toggle_generation: Cell<u64>,
    /// Original `oldState` of a queued coalesced popover `toggle` event task
    /// (kept separate from `<dialog>` per HTML §6.12.2 / §4.11.4).
    pub(crate) pending_popover_toggle_old_state: Cell<u8>,
    /// Latest `newState` of a queued coalesced popover `toggle` event task.
    pub(crate) pending_popover_toggle_new_state: Cell<u8>,
    /// Latest `source` element of a queued coalesced popover `toggle` task.
    pub(crate) pending_popover_toggle_source: Member<Node>,
    /// Monotonic generation identifying the latest queued popover `toggle` task.
    pub(crate) pending_popover_toggle_generation: Cell<u64>,
    /// Active `<dialog>` close-watcher entry ID in `DocumentData::close_watchers` (0 = none).
    pub(crate) close_watcher_id: Cell<u64>,
    /// Active popover close-watcher entry ID in `DocumentData::close_watchers` (0 = none).
    pub(crate) popover_close_watcher_id: Cell<u64>,
    /// Re-entrancy guard while `<dialog>.requestClose()` is dispatching `cancel`.
    pub(crate) requesting_close: Cell<bool>,
}

/// High-bit tag distinguishing popover `toggle` task tokens from `<dialog>`
/// `toggle` task tokens in `ElementTaskKind::Toggle(u64)`.
const POPOVER_TOGGLE_BIT: u64 = 1 << 63;
/// Secondary tag for a non-coalesced popover `toggle` task queued after the
/// `popover` attribute was removed (carries `(old, new)` inline so a
/// subsequent `showPopover()` task does not overwrite it).
const DETACHED_TOGGLE_BIT: u64 = 1 << 62;
const TOGGLE_GEN_MASK: u64 = !(POPOVER_TOGGLE_BIT | DETACHED_TOGGLE_BIT);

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
                is_fullscreen: Cell::new(false),
                is_direct_fullscreen: Cell::new(false),
                is_ancestor_fullscreen: Cell::new(false),
                popover_opened_as_auto: Cell::new(false),
                popover_showing_or_hiding: Cell::new(false),
                popover_invoker: None,
                explicit_popover_target: None,
                setting_explicit_popover_target: Cell::new(false),
                return_value: LocalExternal::new(RefCell::new(DomString::new(""))),
                previously_focused: None,
                popover_previously_focused: None,
                pending_toggle_old_state: Cell::new(0),
                pending_toggle_new_state: Cell::new(0),
                pending_toggle_source: None,
                pending_toggle_generation: Cell::new(0),
                pending_popover_toggle_old_state: Cell::new(0),
                pending_popover_toggle_new_state: Cell::new(0),
                pending_popover_toggle_source: None,
                pending_popover_toggle_generation: Cell::new(0),
                close_watcher_id: Cell::new(0),
                popover_close_watcher_id: Cell::new(0),
                requesting_close: Cell::new(false),
            },
        );
        ed.top_layer.set(self.gc, Some(data));
        data
    }

    fn existing_top_layer_data(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, TopLayerData>> {
        self.existing_element_data(element)?.top_layer.get(self.gc)
    }

    // --- ToggleEvent ---------------------------------------------------------

    /// Attaches `ToggleEvent` readonly fields to `event`.
    pub fn set_toggle_event_data(
        &self,
        event: Gc<'gc, Event>,
        old_state: DomString,
        new_state: DomString,
        source: Option<NodeRef<'gc>>,
    ) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            ToggleEventDataInit {
                old_state: LocalExternal::new(old_state),
                new_state: LocalExternal::new(new_state),
                source,
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Whether `event` carries [`ToggleEventData`].
    pub fn is_toggle_event(&self, event: Gc<'gc, Event>) -> bool {
        event
            .data
            .get(self.gc)
            .and_then(|data| data.downcast::<ToggleEventData>())
            .is_some()
    }

    /// `ToggleEvent.oldState`.
    pub fn toggle_event_old_state(&self, event: Gc<'gc, Event>) -> Option<DomString> {
        let data = event.data.get(self.gc)?.downcast::<ToggleEventData>()?;
        Some(data.into_ref().old_state.clone())
    }

    /// `ToggleEvent.newState`.
    pub fn toggle_event_new_state(&self, event: Gc<'gc, Event>) -> Option<DomString> {
        let data = event.data.get(self.gc)?.downcast::<ToggleEventData>()?;
        Some(data.into_ref().new_state.clone())
    }

    /// `ToggleEvent.source` (before shadow retargeting).
    pub fn toggle_event_source(&self, event: Gc<'gc, Event>) -> Option<NodeRef<'gc>> {
        let data = event.data.get(self.gc)?.downcast::<ToggleEventData>()?;
        data.source.get(self.gc)
    }

    /// Updates `ToggleEvent.source` (used for legacy post-dispatch shadow
    /// retargeting).
    pub fn set_toggle_event_source(&self, event: Gc<'gc, Event>, source: Option<NodeRef<'gc>>) {
        if let Some(data) = event
            .data
            .get(self.gc)
            .and_then(|d| d.downcast::<ToggleEventData>())
        {
            data.source.set(self.gc, source);
        }
    }

    // --- Dialog / Popover per-element state ----------------------------------

    /// `<dialog>.returnValue` (empty string if never set).
    pub fn dialog_return_value(&self, element: NodeRef<'gc>) -> DomString {
        self.existing_top_layer_data(element).map_or_else(
            || DomString::new(""),
            |data| data.return_value.borrow().clone(),
        )
    }

    /// Sets `<dialog>.returnValue`.
    pub fn set_dialog_return_value(&self, element: NodeRef<'gc>, value: DomString) {
        let data = self.top_layer_data(element);
        *data.return_value.borrow_mut() = value;
    }

    /// Whether `element` is currently dispatching `cancel` inside `requestClose`.
    pub fn is_requesting_close(&self, element: NodeRef<'gc>) -> bool {
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.requesting_close.get())
    }

    /// Updates the `requestClose` re-entrancy guard for `element`.
    pub fn set_requesting_close(&self, element: NodeRef<'gc>, requesting: bool) {
        if !requesting && self.existing_top_layer_data(element).is_none() {
            return;
        }
        self.top_layer_data(element)
            .requesting_close
            .set(requesting);
    }

    /// Returns the live previously-focused element stored on `element`, if any.
    pub fn previously_focused(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.existing_top_layer_data(element)?
            .previously_focused
            .get(self.gc)
    }

    /// Stores (or clears) the previously-focused element for `<dialog>`.
    pub fn set_previously_focused(&self, element: NodeRef<'gc>, target: Option<NodeRef<'gc>>) {
        if target.is_none() && self.existing_top_layer_data(element).is_none() {
            return;
        }
        self.top_layer_data(element)
            .previously_focused
            .set(self.gc, target);
    }

    /// Returns the live previously-focused element stored for a popover, if any.
    pub fn popover_previously_focused(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.existing_top_layer_data(element)?
            .popover_previously_focused
            .get(self.gc)
    }

    /// Stores (or clears) the previously-focused element for a popover.
    pub fn set_popover_previously_focused(
        &self,
        element: NodeRef<'gc>,
        target: Option<NodeRef<'gc>>,
    ) {
        if target.is_none() && self.existing_top_layer_data(element).is_none() {
            return;
        }
        self.top_layer_data(element)
            .popover_previously_focused
            .set(self.gc, target);
    }

    /// Starts or coalesces a queued `<dialog>` `toggle` task for `element`. If a
    /// task is already pending, preserves its original `oldState`, updates
    /// `newState` and `source`, and bumps generation so earlier queued tasks
    /// become no-ops.
    pub fn begin_toggle_task(
        &self,
        element: NodeRef<'gc>,
        old_state: ToggleState,
        new_state: ToggleState,
        source: Option<NodeRef<'gc>>,
    ) -> (ToggleState, u64) {
        let data = self.top_layer_data(element);
        let effective_old = match ToggleState::from_u8(data.pending_toggle_old_state.get()) {
            Some(existing) => existing,
            None => {
                data.pending_toggle_old_state.set(old_state.to_u8());
                old_state
            }
        };
        data.pending_toggle_new_state.set(new_state.to_u8());
        data.pending_toggle_source.set(self.gc, source);
        let generation = data.pending_toggle_generation.get().wrapping_add(1) & !POPOVER_TOGGLE_BIT;
        data.pending_toggle_generation.set(generation);
        (effective_old, generation)
    }

    /// Queues (or coalesces) a `<dialog>` element task to fire a
    /// `ToggleEvent("toggle")` on `element` in its document's window.
    pub fn queue_toggle_event_task(
        &self,
        element: NodeRef<'gc>,
        old_state: ToggleState,
        new_state: ToggleState,
        source: Option<NodeRef<'gc>>,
    ) {
        let (_, generation) = self.begin_toggle_task(element, old_state, new_state, source);
        let Some(window) = self.window_of(self.document_of(element)) else {
            return;
        };
        self.push_element_task(
            window,
            element,
            names::event::TOGGLE,
            crate::window::TOGGLE_EVENT,
            generation,
        );
    }

    /// Increments `document`'s active popover-hide `beforetoggle` nesting depth.
    pub fn enter_popover_hide(&self, document: NodeRef<'gc>) {
        let doc_data = self.ensure_document_data(document);
        doc_data
            .popover_hide_depth
            .set(doc_data.popover_hide_depth.get().saturating_add(1));
    }

    /// Decrements `document`'s active popover-hide `beforetoggle` nesting depth.
    pub fn leave_popover_hide(&self, document: NodeRef<'gc>) {
        if let Some(doc_data) = self.document_data(document) {
            doc_data
                .popover_hide_depth
                .set(doc_data.popover_hide_depth.get().saturating_sub(1));
        }
    }

    /// Whether `document` is currently firing a closing popover `beforetoggle`.
    pub fn is_hiding_popover(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|doc_data| doc_data.popover_hide_depth.get() > 0)
    }

    /// Queues (or coalesces) a popover element task to fire a
    /// `ToggleEvent("toggle")` on `element` in its document's window (tracked
    /// separately from `<dialog>`'s toggle task tracker).
    pub fn queue_popover_toggle_event_task(
        &self,
        element: NodeRef<'gc>,
        old_state: ToggleState,
        new_state: ToggleState,
        source: Option<NodeRef<'gc>>,
    ) {
        let Some(window) = self.window_of(self.document_of(element)) else {
            return;
        };
        let data = self.top_layer_data(element);
        if self.popover_state(element) == PopoverState::None {
            // Once the `popover` attribute is gone, detach this task from the
            // coalescing tracker so an outer `showPopover()` step finishing
            // after `focus_popover` still fires its own toggle event second.
            let effective_old =
                ToggleState::from_u8(data.pending_popover_toggle_old_state.replace(0))
                    .unwrap_or(old_state);
            data.pending_popover_toggle_new_state.set(0);
            data.pending_popover_toggle_source.set(self.gc, None);
            let generation =
                data.pending_popover_toggle_generation.get().wrapping_add(1) & TOGGLE_GEN_MASK;
            data.pending_popover_toggle_generation.set(generation);
            let token = POPOVER_TOGGLE_BIT
                | DETACHED_TOGGLE_BIT
                | u64::from(effective_old.to_u8())
                | (u64::from(new_state.to_u8()) << 4);
            self.push_element_task(
                window,
                element,
                names::event::TOGGLE,
                crate::window::TOGGLE_EVENT,
                token,
            );
            return;
        }
        if ToggleState::from_u8(data.pending_popover_toggle_old_state.get()).is_none() {
            data.pending_popover_toggle_old_state.set(old_state.to_u8());
        }
        data.pending_popover_toggle_new_state.set(new_state.to_u8());
        data.pending_popover_toggle_source.set(self.gc, source);
        let generation =
            data.pending_popover_toggle_generation.get().wrapping_add(1) & TOGGLE_GEN_MASK;
        data.pending_popover_toggle_generation.set(generation);
        self.push_element_task(
            window,
            element,
            names::event::TOGGLE,
            crate::window::TOGGLE_EVENT,
            generation | POPOVER_TOGGLE_BIT,
        );
    }

    /// Claims a queued `toggle` task (dialog or popover) if `token` is still
    /// the latest one for `element`, returning `(oldState, newState, source)`.
    pub fn take_toggle_task(
        &self,
        element: NodeRef<'gc>,
        token: u64,
    ) -> Option<(ToggleState, ToggleState, Option<NodeRef<'gc>>)> {
        if token & DETACHED_TOGGLE_BIT != 0 {
            let old = ToggleState::from_u8(u8::try_from(token & 0xF).ok()?)?;
            let new = ToggleState::from_u8(u8::try_from((token >> 4) & 0xF).ok()?)?;
            return Some((old, new, None));
        }
        let data = self.existing_top_layer_data(element)?;
        if token & POPOVER_TOGGLE_BIT != 0 {
            let generation = token & TOGGLE_GEN_MASK;
            if data.pending_popover_toggle_generation.get() != generation {
                return None;
            }
            let old = ToggleState::from_u8(data.pending_popover_toggle_old_state.replace(0))?;
            let new = ToggleState::from_u8(data.pending_popover_toggle_new_state.replace(0))?;
            let source = data.pending_popover_toggle_source.get(self.gc);
            data.pending_popover_toggle_source.set(self.gc, None);
            return Some((old, new, source));
        }
        if data.pending_toggle_generation.get() != token {
            return None;
        }
        let old = ToggleState::from_u8(data.pending_toggle_old_state.replace(0))?;
        let new = ToggleState::from_u8(data.pending_toggle_new_state.replace(0))?;
        let source = data.pending_toggle_source.get(self.gc);
        data.pending_toggle_source.set(self.gc, None);
        Some((old, new, source))
    }

    /// Cancels any pending queued `toggle` task for `element`.
    pub fn clear_toggle_task(&self, element: NodeRef<'gc>) {
        if let Some(data) = self.existing_top_layer_data(element) {
            data.pending_toggle_old_state.set(0);
            data.pending_toggle_new_state.set(0);
            data.pending_toggle_source.set(self.gc, None);
            data.pending_toggle_generation
                .set(data.pending_toggle_generation.get().wrapping_add(1));
        }
    }

    /// Computes `<dialog>`'s effective `closedby` state (HTML §4.11.4):
    /// explicit `"any"` / `"closerequest"` / `"none"` (ASCII case-insensitive),
    /// otherwise Auto -> `CloseRequest` while modal and `None` otherwise.
    pub fn dialog_closed_by_state(&self, element: NodeRef<'gc>) -> DialogClosedBy {
        if let Some(raw) = self.attribute_value_by_id(element, names::local::CLOSEDBY) {
            let value = raw.borrow();
            let s = value.to_str();
            if s.eq_ignore_ascii_case("any") {
                return DialogClosedBy::Any;
            }
            if s.eq_ignore_ascii_case("closerequest") {
                return DialogClosedBy::CloseRequest;
            }
            if s.eq_ignore_ascii_case("none") {
                return DialogClosedBy::None;
            }
        }
        if self.is_modal_dialog(element) {
            DialogClosedBy::CloseRequest
        } else {
            DialogClosedBy::None
        }
    }

    // --- Internal CloseWatcherStack ------------------------------------------

    /// Notifies `document`'s internal close-request stack of a user activation
    /// (HTML §6.6.7 "notify close watcher manager about user activation").
    pub(crate) fn notify_close_watcher_user_activation(&self, document: NodeRef<'gc>) {
        if let Some(doc_data) = self.document_data(document) {
            doc_data
                .close_watchers
                .borrow_mut()
                .notify_user_activation();
        }
    }

    /// Establishes a close watcher for `element` in `document` (destroying any
    /// previous one held by `element`).
    pub fn establish_close_watcher(
        &self,
        document: NodeRef<'gc>,
        element: NodeRef<'gc>,
        target: CloseWatcherTarget,
        enabled: bool,
    ) -> u64 {
        self.destroy_close_watcher(document, element);
        let doc_data = self.ensure_document_data(document);
        let id = doc_data
            .close_watchers
            .borrow_mut()
            .establish(target, enabled);
        self.top_layer_data(element).close_watcher_id.set(id);
        self.see(crate::form::TOP_LAYER_SEEN);
        id
    }

    /// Updates the `enabled` state of `element`'s active close watcher, if any.
    pub fn set_close_watcher_enabled(
        &self,
        document: NodeRef<'gc>,
        element: NodeRef<'gc>,
        enabled: bool,
    ) {
        let Some(data) = self.existing_top_layer_data(element) else {
            return;
        };
        let id = data.close_watcher_id.get();
        if id == 0 {
            return;
        }
        if let Some(doc_data) = self.document_data(document) {
            doc_data
                .close_watchers
                .borrow_mut()
                .set_enabled(id, enabled);
        }
    }

    /// Destroys `element`'s active `<dialog>` close watcher in `document`, if any.
    pub fn destroy_close_watcher(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) {
        let Some(data) = self.existing_top_layer_data(element) else {
            return;
        };
        let id = data.close_watcher_id.replace(0);
        if id == 0 {
            return;
        }
        if let Some(doc_data) = self.document_data(document) {
            doc_data.close_watchers.borrow_mut().destroy(id);
        }
    }

    /// Establishes a popover close watcher for `element` in `document` (kept
    /// separate from `<dialog>`'s close watcher on `<dialog popover>`).
    pub fn establish_popover_close_watcher(
        &self,
        document: NodeRef<'gc>,
        element: NodeRef<'gc>,
    ) -> u64 {
        self.destroy_popover_close_watcher(document, element);
        let doc_data = self.ensure_document_data(document);
        let target = CloseWatcherTarget::Popover(self.node_id(element));
        let id = doc_data.close_watchers.borrow_mut().establish(target, true);
        self.top_layer_data(element)
            .popover_close_watcher_id
            .set(id);
        self.see(crate::form::TOP_LAYER_SEEN);
        id
    }

    /// Destroys `element`'s active popover close watcher in `document`, if any.
    pub fn destroy_popover_close_watcher(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) {
        let Some(data) = self.existing_top_layer_data(element) else {
            return;
        };
        let id = data.popover_close_watcher_id.replace(0);
        if id == 0 {
            return;
        }
        if let Some(doc_data) = self.document_data(document) {
            doc_data.close_watchers.borrow_mut().destroy(id);
        }
    }

    /// Whether close watcher `id` is still live in `document`.
    pub fn is_close_watcher_live(&self, document: NodeRef<'gc>, id: u64) -> bool {
        if id == 0 {
            return false;
        }
        self.document_data(document)
            .is_some_and(|doc_data| doc_data.close_watchers.borrow().is_live(id))
    }

    /// Consumes a close request against `document`'s topmost close-watcher
    /// group, returning `(entries_in_reverse_order, can_prevent_close)`.
    pub fn begin_close_watcher_request(
        &self,
        document: NodeRef<'gc>,
    ) -> Option<(Vec<CloseWatcherEntryInfo>, bool)> {
        let doc_data = self.document_data(document)?;
        doc_data.close_watchers.borrow_mut().begin_close_request()
    }

    /// Returns the topmost close-watcher entry in `document`, if any (without
    /// consuming user activation).
    pub fn topmost_close_watcher(&self, document: NodeRef<'gc>) -> Option<CloseWatcherEntryInfo> {
        let doc_data = self.document_data(document)?;
        doc_data.close_watchers.borrow().topmost_entry()
    }

    /// Returns the topmost `Dialog` close-watcher entry in `document` (skipping
    /// any `Popover` watchers above it).
    pub fn topmost_dialog_close_watcher(
        &self,
        document: NodeRef<'gc>,
    ) -> Option<CloseWatcherEntryInfo> {
        let doc_data = self.document_data(document)?;
        doc_data.close_watchers.borrow().topmost_dialog_entry()
    }

    /// Ensures a connected open `<dialog>` has an active close watcher matching
    /// its computed `closedby` state.
    pub fn ensure_dialog_close_watcher(&self, dialog: NodeRef<'gc>) {
        if !self.is_connected(dialog) {
            return;
        }
        let document = self.document_of(dialog);
        let enabled = self.dialog_closed_by_state(dialog) != DialogClosedBy::None;
        let existing_id = self
            .existing_top_layer_data(dialog)
            .map_or(0, |data| data.close_watcher_id.get());
        if existing_id != 0 && self.is_close_watcher_live(document, existing_id) {
            self.set_close_watcher_enabled(document, dialog, enabled);
            return;
        }
        let target = CloseWatcherTarget::Dialog(self.node_id(dialog));
        self.establish_close_watcher(document, dialog, target, enabled);
    }

    /// Synchronizes an open `<dialog>`'s close watcher `enabled` flag after its
    /// `closedby` attribute or modal state changed.
    pub fn sync_dialog_close_watcher_enabled(&self, dialog: NodeRef<'gc>) {
        let document = self.document_of(dialog);
        let enabled = self.dialog_closed_by_state(dialog) != DialogClosedBy::None;
        self.set_close_watcher_enabled(document, dialog, enabled);
    }

    /// Cleans up modal / top-layer / close-watcher state when `<dialog>`'s
    /// `open` attribute is removed directly (`dialog.open = false` /
    /// `removeAttribute("open")` / `close()`). Does not fire events.
    pub(crate) fn dialog_open_attribute_removed(&self, dialog: NodeRef<'gc>) {
        let document = self.document_of(dialog);
        self.destroy_close_watcher(document, dialog);
        if let Some(data) = self.existing_top_layer_data(dialog) {
            data.previously_focused.set(self.gc, None);
            data.requesting_close.set(false);
            if data.is_modal.get() {
                if data.popover_open.get() || data.is_fullscreen.get() {
                    data.is_modal.set(false);
                    self.state_changed(dialog, AttributeChanges::MODAL);
                    self.sync_topmost_modal_dialog(document);
                } else {
                    let _ = self.remove_from_top_layer(document, dialog);
                }
            }
        }
    }

    // --- Top Layer stack -----------------------------------------------------

    /// Whether any element in this DOM has ever carried an `inert` attribute.
    #[inline]
    pub fn has_seen_inert(&self) -> bool {
        self.has_seen(crate::form::INERT_SEEN)
    }

    /// Whether any element in this DOM has ever entered a document's top layer
    /// or established a `<dialog>` close watcher.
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

    /// Whether `element` currently has its fullscreen flag set (`:fullscreen`).
    #[inline]
    pub fn is_fullscreen(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen_top_layer() {
            return false;
        }
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.is_fullscreen.get())
    }

    /// The topmost element in `document`'s top layer whose fullscreen flag is
    /// set (WHATWG Fullscreen "fullscreen element", Blink's
    /// `Fullscreen::FullscreenElementFrom`).
    pub fn fullscreen_element(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if !self.has_seen_top_layer() {
            return None;
        }
        let list = self.document_data(document)?.top_layer.get(self.gc)?;
        for index in (0..list.len()).rev() {
            if let Some(node) = list.get(self.gc, index)
                && self.is_fullscreen(node)
            {
                return Some(node);
            }
        }
        None
    }

    /// All elements in `document`'s top layer whose fullscreen flag is set,
    /// in stack order (bottom to top).
    pub fn fullscreen_elements(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        if !self.has_seen_top_layer() {
            return Vec::new();
        }
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.top_layer.get(self.gc))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for index in 0..list.len() {
            if let Some(node) = list.get(self.gc, index)
                && self.is_fullscreen(node)
            {
                out.push(node);
            }
        }
        out
    }

    /// Sets `element`'s fullscreen flag and places (or moves) it at the top of
    /// `document`'s top layer (WHATWG Fullscreen "fullscreen an element").
    /// Returns `true` if the fullscreen state or top-layer ordering changed.
    pub fn enter_fullscreen_element(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) -> bool {
        self.enter_fullscreen_element_with_role(document, element, false)
    }

    /// Sets `element`'s fullscreen flag and records whether it entered as a
    /// direct target (`is_ancestor == false`) or an ancestor `<iframe>` hosting
    /// a descendant fullscreen frame (`is_ancestor == true`).
    pub fn enter_fullscreen_element_with_role(
        &self,
        document: NodeRef<'gc>,
        element: NodeRef<'gc>,
        is_ancestor: bool,
    ) -> bool {
        debug_assert_eq!(self.kind(document), NodeKind::Document);
        debug_assert_eq!(self.kind(element), NodeKind::Element);
        let data = self.top_layer_data(element);
        let doc_data = self.ensure_document_data(document);
        let list = match doc_data.top_layer.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::<Node>::new(self.gc, 2);
                doc_data.top_layer.set(self.gc, Some(list));
                list
            }
        };
        let mut top_layer_changed = false;
        if data.in_top_layer.get() {
            let len = list.len();
            if let Some(idx) = (0..len).find(|&i| {
                list.get(self.gc, i)
                    .is_some_and(|node| Gc::ptr_eq(node, element))
            }) {
                if idx.saturating_add(1) < len {
                    let _ = list.remove(self.gc, idx);
                    list.push(self.gc, element);
                    top_layer_changed = true;
                }
            } else {
                list.push(self.gc, element);
                top_layer_changed = true;
            }
        } else {
            list.push(self.gc, element);
            data.in_top_layer.set(true);
            top_layer_changed = true;
        }
        let was_fullscreen = data.is_fullscreen.replace(true);
        if is_ancestor {
            data.is_ancestor_fullscreen.set(true);
        } else {
            data.is_direct_fullscreen.set(true);
        }
        self.see(crate::form::TOP_LAYER_SEEN);
        if top_layer_changed {
            doc_data
                .top_layer_version
                .set(doc_data.top_layer_version.get().wrapping_add(1));
            self.tree_changed();
            if self.is_connected(element) {
                self.mark_local_style_recalc(element);
                self.set_needs_reattach(element);
            }
            self.refresh_hover_chain(document);
        }
        if !was_fullscreen {
            self.state_changed(
                element,
                AttributeChanges::FULLSCREEN | AttributeChanges::MODAL,
            );
            if !top_layer_changed && self.is_connected(element) {
                self.mark_local_style_recalc(element);
            }
        }
        !was_fullscreen || top_layer_changed
    }

    /// Marks the direct or ancestor fullscreen role on an element already
    /// topmost in the fullscreen stack.
    pub fn mark_fullscreen_role(&self, element: NodeRef<'gc>, is_ancestor: bool) {
        if let Some(data) = self.existing_top_layer_data(element)
            && data.is_fullscreen.get()
        {
            if is_ancestor {
                data.is_ancestor_fullscreen.set(true);
            } else {
                data.is_direct_fullscreen.set(true);
            }
        }
    }

    /// When a descendant inside a directly-fullscreened `<iframe>` exits
    /// fullscreen, clears only the ancestor flag and returns `true` so the
    /// `<iframe>` remains directly fullscreen.
    pub fn clear_ancestor_fullscreen_if_direct(&self, element: NodeRef<'gc>) -> bool {
        let Some(data) = self.existing_top_layer_data(element) else {
            return false;
        };
        if data.is_fullscreen.get()
            && data.is_direct_fullscreen.get()
            && data.is_ancestor_fullscreen.get()
        {
            data.is_ancestor_fullscreen.set(false);
            return true;
        }
        false
    }

    /// Clears `element`'s fullscreen flag and removes it from `document`'s top
    /// layer if it is not also open as a modal dialog or popover (WHATWG
    /// Fullscreen "unfullscreen an element"). Returns `true` if `element` had
    /// its fullscreen flag set.
    pub fn exit_fullscreen_element(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) -> bool {
        if !self.is_fullscreen(element) {
            return false;
        }
        let keep_in_top_layer = self.existing_top_layer_data(element).is_some_and(|data| {
            data.is_fullscreen.set(false);
            data.is_direct_fullscreen.set(false);
            data.is_ancestor_fullscreen.set(false);
            data.is_modal.get() || data.popover_open.get()
        });
        self.state_changed(
            element,
            AttributeChanges::FULLSCREEN | AttributeChanges::MODAL,
        );
        if !keep_in_top_layer {
            let _ = self.remove_from_top_layer(document, element);
        } else if self.is_connected(element) {
            self.mark_local_style_recalc(element);
            self.set_needs_reattach(element);
        }
        true
    }

    /// Saved viewport scroll offset before entering fullscreen in `document`.
    pub fn saved_fullscreen_scroll(&self, document: NodeRef<'gc>) -> Option<(f32, f32)> {
        let data = self.document_data(document)?;
        let x = data.fullscreen_scroll_restore_x.get()?;
        Some((x, data.fullscreen_scroll_restore_y.get()))
    }

    /// Records or clears the saved viewport scroll offset for `document`.
    pub fn set_saved_fullscreen_scroll(&self, document: NodeRef<'gc>, pos: Option<(f32, f32)>) {
        let data = self.ensure_document_data(document);
        match pos {
            Some((x, y)) => {
                data.fullscreen_scroll_restore_x.set(Some(x));
                data.fullscreen_scroll_restore_y.set(y);
            }
            None => {
                data.fullscreen_scroll_restore_x.set(None);
                data.fullscreen_scroll_restore_y.set(0.0);
            }
        }
    }

    /// Takes and clears the saved viewport scroll offset for `document`.
    pub fn take_saved_fullscreen_scroll(&self, document: NodeRef<'gc>) -> Option<(f32, f32)> {
        let data = self.document_data(document)?;
        let x = data.fullscreen_scroll_restore_x.take()?;
        let y = data.fullscreen_scroll_restore_y.replace(0.0);
        Some((x, y))
    }

    /// Appends a pending fullscreen event to `document`'s queue.
    pub fn push_pending_fullscreen_event(
        &self,
        document: NodeRef<'gc>,
        kind: FullscreenEventKind,
        element: NodeId,
    ) {
        self.ensure_document_data(document)
            .pending_fullscreen_events
            .borrow_mut()
            .push((kind, element));
    }

    /// Drains `document`'s pending fullscreen events list in FIFO order.
    pub fn take_pending_fullscreen_events(
        &self,
        document: NodeRef<'gc>,
    ) -> Vec<(FullscreenEventKind, NodeId)> {
        self.document_data(document).map_or_else(Vec::new, |data| {
            std::mem::take(&mut *data.pending_fullscreen_events.borrow_mut())
        })
    }

    /// Whether `document` has queued pending fullscreen events or deferred
    /// fullscreen promises awaiting `BeginMainFrame`.
    pub fn has_pending_fullscreen_events(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document).is_some_and(|data| {
            !data.pending_fullscreen_events.borrow().is_empty()
                || !data.pending_fullscreen_promises.borrow().is_empty()
        })
    }

    /// Appends a fullscreen promise ID to resolve once `run_fullscreen_steps`
    /// dispatches `document`'s pending fullscreen events.
    pub fn push_pending_fullscreen_promise(&self, document: NodeRef<'gc>, promise: u64) {
        self.ensure_document_data(document)
            .pending_fullscreen_promises
            .borrow_mut()
            .push(promise);
    }

    /// Drains `document`'s pending fullscreen promise IDs in FIFO order.
    pub fn take_pending_fullscreen_promises(&self, document: NodeRef<'gc>) -> Vec<u64> {
        self.document_data(document).map_or_else(Vec::new, |data| {
            std::mem::take(&mut *data.pending_fullscreen_promises.borrow_mut())
        })
    }

    /// Queues a task on `document`'s window to run WHATWG Fullscreen
    /// "run the fullscreen steps".
    pub fn queue_fullscreen_steps_task(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        self.push_element_task(
            window,
            document,
            names::NONE,
            crate::window::FULLSCREEN_STEPS,
            0,
        );
    }

    /// Queues deferred local completion for `Element.requestFullscreen()` on
    /// `document`'s window.
    pub fn queue_fullscreen_request_task(
        &self,
        document: NodeRef<'gc>,
        element: NodeRef<'gc>,
        promise: u64,
    ) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        self.push_element_task(
            window,
            element,
            names::NONE,
            crate::window::FULLSCREEN_REQUEST,
            promise,
        );
    }

    /// Queues deferred local completion for `Document.exitFullscreen()` on
    /// `document`'s window.
    pub fn queue_fullscreen_exit_task(&self, document: NodeRef<'gc>, promise: u64) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        self.push_element_task(
            window,
            document,
            names::NONE,
            crate::window::FULLSCREEN_EXIT,
            promise,
        );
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
        self.refresh_hover_chain(document);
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
        let (was_modal, was_fullscreen) =
            self.existing_top_layer_data(element)
                .map_or((false, false), |data| {
                    data.in_top_layer.set(false);
                    let modal = data.is_modal.replace(false);
                    let fullscreen = data.is_fullscreen.replace(false);
                    data.is_direct_fullscreen.set(false);
                    data.is_ancestor_fullscreen.set(false);
                    (modal, fullscreen)
                });
        doc_data
            .top_layer_version
            .set(doc_data.top_layer_version.get().wrapping_add(1));
        self.tree_changed();
        if was_fullscreen {
            self.state_changed(
                element,
                AttributeChanges::FULLSCREEN | AttributeChanges::MODAL,
            );
        }
        if was_modal {
            if !was_fullscreen {
                self.state_changed(element, AttributeChanges::MODAL);
            }
            self.sync_topmost_modal_dialog(document);
        }
        if self.is_connected(element) {
            self.mark_local_style_recalc(element);
            self.set_needs_reattach(element);
        }
        self.refresh_hover_chain(document);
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
        self.sync_dialog_close_watcher_enabled(element);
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

    // --- Popover state, auto stack, and invoker reflection -------------------

    /// Computed `popover` attribute state for an HTML element (non-HTML
    /// elements always return [`PopoverState::None`]).
    pub fn popover_state(&self, element: NodeRef<'gc>) -> PopoverState {
        if self.kind(element) != NodeKind::Element
            || element.qualified_name().namespace() != names::HTML_NAMESPACE
        {
            return PopoverState::None;
        }
        let raw = self.attribute_value_by_id(element, names::local::POPOVER);
        let value = raw.map(|v| v.to_owned());
        let text = value.as_ref().map(|v| v.to_str());
        PopoverState::from_attribute(text.as_deref())
    }

    /// Computed `popovertargetaction` attribute state for `element`.
    pub fn popover_target_action(&self, element: NodeRef<'gc>) -> PopoverTargetAction {
        let raw = self.attribute_value_by_id(element, names::local::POPOVERTARGETACTION);
        let value = raw.map(|v| v.to_owned());
        let text = value.as_ref().map(|v| v.to_str());
        PopoverTargetAction::from_attribute(text.as_deref())
    }

    /// Whether `element` is currently inside a popover `beforetoggle` transition.
    pub fn is_popover_showing_or_hiding(&self, element: NodeRef<'gc>) -> bool {
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.popover_showing_or_hiding.get())
    }

    /// Sets the popover `beforetoggle` re-entrancy guard for `element`.
    pub fn set_popover_showing_or_hiding(&self, element: NodeRef<'gc>, active: bool) {
        if !active && self.existing_top_layer_data(element).is_none() {
            return;
        }
        self.top_layer_data(element)
            .popover_showing_or_hiding
            .set(active);
    }

    /// Whether `element` was opened as an `"auto"` popover.
    pub fn popover_opened_as_auto(&self, element: NodeRef<'gc>) -> bool {
        self.existing_top_layer_data(element)
            .is_some_and(|data| data.popover_opened_as_auto.get())
    }

    /// Records whether `element` was opened as an `"auto"` popover.
    pub fn set_popover_opened_as_auto(&self, element: NodeRef<'gc>, auto: bool) {
        if !auto && self.existing_top_layer_data(element).is_none() {
            return;
        }
        self.top_layer_data(element)
            .popover_opened_as_auto
            .set(auto);
    }

    /// The invoker element (`source` or invoker button) that opened `element`.
    pub fn popover_invoker(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.existing_top_layer_data(element)?
            .popover_invoker
            .get(self.gc)
    }

    /// Records (or clears) the invoker element that opened `element`.
    pub fn set_popover_invoker(&self, element: NodeRef<'gc>, invoker: Option<NodeRef<'gc>>) {
        if invoker.is_none() && self.existing_top_layer_data(element).is_none() {
            return;
        }
        self.top_layer_data(element)
            .popover_invoker
            .set(self.gc, invoker);
    }

    /// Returns currently open popovers in `document` whose `popover_invoker` is
    /// `invoker`, in top-layer order.
    pub fn popovers_invoked_by(
        &self,
        document: NodeRef<'gc>,
        invoker: NodeRef<'gc>,
    ) -> Vec<NodeRef<'gc>> {
        if !self.has_seen_top_layer() {
            return Vec::new();
        }
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.top_layer.get(self.gc))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for index in 0..list.len() {
            if let Some(node) = list.get(self.gc, index)
                && self.is_popover_open(node)
                && self
                    .popover_invoker(node)
                    .is_some_and(|inv| Gc::ptr_eq(inv, invoker))
            {
                out.push(node);
            }
        }
        out
    }

    /// Sets `element.popoverTargetElement` (HTML §2.6.1.1 element reflection):
    /// assigning `Some(target)` stores `explicit_popover_target` and sets
    /// `popovertarget=""`; assigning `None` clears `explicit_popover_target`
    /// and removes the `popovertarget` attribute.
    pub fn set_explicit_popover_target(&self, element: NodeRef<'gc>, target: Option<NodeRef<'gc>>) {
        match target {
            Some(target) => {
                let data = self.top_layer_data(element);
                data.explicit_popover_target.set(self.gc, Some(target));
                data.setting_explicit_popover_target.set(true);
                self.set_attribute(element, "popovertarget", "");
                data.setting_explicit_popover_target.set(false);
            }
            None => {
                if let Some(data) = self.existing_top_layer_data(element) {
                    data.explicit_popover_target.set(self.gc, None);
                }
                self.remove_attribute(element, "popovertarget");
            }
        }
    }

    /// Resolves `element.popoverTargetElement` per HTML §2.6.1.1 ("get the
    /// attr-associated element"): returns the explicitly set element if its
    /// tree root is a shadow-including inclusive ancestor of `element`, else
    /// resolves the `popovertarget` ID within `element`'s `Document` or
    /// `ShadowRoot`.
    pub fn resolve_popover_target_element(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if let Some(explicit) = self
            .existing_top_layer_data(element)
            .and_then(|data| data.explicit_popover_target.get(self.gc))
        {
            if self.kind(explicit) != NodeKind::Element {
                return None;
            }
            let target_root = self.tree_root_uncomposed(explicit);
            if self.is_shadow_including_inclusive_ancestor(target_root, element) {
                return Some(explicit);
            }
            return None;
        }
        let raw = self.attribute_value_by_id(element, names::local::POPOVERTARGET)?;
        let id = raw.to_owned();
        let id_str = id.to_str();
        if id_str.is_empty() {
            return None;
        }
        let root = self.tree_root_uncomposed(element);
        if self.kind(root) == NodeKind::Document || self.is_shadow_root(root) {
            return self.element_by_id(root, &id_str);
        }
        None
    }

    /// Resolves the popover element that `element` would invoke on activation
    /// (HTML §6.12.3 "get the popover target element"), returning `None` if
    /// `element` is not an eligible button/input, is disabled, submits/resets a
    /// form owner, or its target does not have a valid `popover` state.
    pub fn popover_invoker_target(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let is_eligible = match self.qualified_name(element) {
            Some(q) if q == crate::QualifiedName::html(names::local::BUTTON) => true,
            Some(q) if q == crate::QualifiedName::html(names::local::INPUT) => matches!(
                self.input_kind(element),
                Some(
                    crate::InputKind::Button
                        | crate::InputKind::Submit
                        | crate::InputKind::Reset
                        | crate::InputKind::Image
                )
            ),
            _ => false,
        };
        if !is_eligible || self.is_disabled_form_control(element) {
            return None;
        }
        // Form reset/submit takes precedence when associated with a form owner.
        if self.form_owner(element).is_some()
            && (self.resets_form(element) || self.is_submit_button(element))
        {
            return None;
        }
        let target = self.resolve_popover_target_element(element)?;
        (self.popover_state(target) != PopoverState::None).then_some(target)
    }

    /// Elements currently in `document`'s `auto popover list`, in stack order.
    pub fn auto_popover_list(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        if !self.has_seen_top_layer() {
            return Vec::new();
        }
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.auto_popover_list.get(self.gc))
        else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(list.len());
        for index in 0..list.len() {
            if let Some(node) = list.get(self.gc, index) {
                out.push(node);
            }
        }
        out
    }

    /// Whether `document` currently has any open `"auto"` popover.
    #[inline]
    pub fn has_open_auto_popovers(&self, document: NodeRef<'gc>) -> bool {
        if !self.has_seen_top_layer() {
            return false;
        }
        self.document_data(document)
            .and_then(|data| data.auto_popover_list.get(self.gc))
            .is_some_and(|list| !list.is_empty())
    }

    /// Pushes `element` onto `document`'s `auto popover list` if not already
    /// present.
    pub fn push_auto_popover(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) {
        let doc_data = self.ensure_document_data(document);
        let list = match doc_data.auto_popover_list.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::<Node>::new(self.gc, 2);
                doc_data.auto_popover_list.set(self.gc, Some(list));
                list
            }
        };
        for index in 0..list.len() {
            if list
                .get(self.gc, index)
                .is_some_and(|node| Gc::ptr_eq(node, element))
            {
                return;
            }
        }
        list.push(self.gc, element);
        self.see(crate::form::TOP_LAYER_SEEN);
    }

    /// Removes `element` from `document`'s `auto popover list` if present.
    pub fn remove_auto_popover(&self, document: NodeRef<'gc>, element: NodeRef<'gc>) -> bool {
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.auto_popover_list.get(self.gc))
        else {
            return false;
        };
        for index in 0..list.len() {
            if list
                .get(self.gc, index)
                .is_some_and(|node| Gc::ptr_eq(node, element))
            {
                let _ = list.remove(self.gc, index);
                return true;
            }
        }
        false
    }

    /// Records a pending `PopoverAttributeChanged` element change when an open
    /// popover's `popover` attribute transitions to a different state (HTML
    /// §6.12.1).
    pub(crate) fn popover_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if !self.is_popover_open(element) {
            return;
        }
        if PopoverState::from_attribute(old) != PopoverState::from_attribute(new) {
            self.record_element_change(crate::ElementChange::PopoverAttributeChanged(
                self.node_id(element),
            ));
        }
    }

    /// Clears `explicit_popover_target` when the `popovertarget` content
    /// attribute is mutated directly by script (HTML §2.6.1.1).
    pub(crate) fn popovertarget_attribute_changed(&self, element: NodeRef<'gc>) {
        if let Some(data) = self.existing_top_layer_data(element)
            && !data.setting_explicit_popover_target.get()
        {
            data.explicit_popover_target.set(self.gc, None);
        }
    }

    fn tree_root_uncomposed(&self, node: NodeRef<'gc>) -> NodeRef<'gc> {
        let mut cur = node;
        while let Some(parent) = self.parent(cur) {
            cur = parent;
        }
        cur
    }

    fn is_shadow_including_inclusive_ancestor(
        &self,
        ancestor: NodeRef<'gc>,
        node: NodeRef<'gc>,
    ) -> bool {
        let mut cur = Some(node);
        while let Some(n) = cur {
            if Gc::ptr_eq(n, ancestor) {
                return true;
            }
            cur = self.parent(n).or_else(|| self.shadow_host(n));
        }
        false
    }

    fn hide_popover_silently_on_disconnect(&self, document: NodeRef<'gc>, node: NodeRef<'gc>) {
        self.destroy_popover_close_watcher(document, node);
        let _ = self.remove_auto_popover(document, node);
        if let Some(data) = self.existing_top_layer_data(node) {
            data.popover_previously_focused.set(self.gc, None);
            data.popover_invoker.set(self.gc, None);
            data.popover_opened_as_auto.set(false);
            data.popover_showing_or_hiding.set(false);
            if data.popover_open.replace(false) {
                self.state_changed(
                    node,
                    AttributeChanges::POPOVER_OPEN | AttributeChanges::OPEN,
                );
            }
            if data.in_top_layer.get() && !data.is_modal.get() && !data.is_fullscreen.get() {
                let _ = self.remove_from_top_layer(document, node);
            }
        }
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

    /// Cleans up top-layer / modal / popover / close-watcher state when a
    /// connected node is removed from `document`.
    pub(crate) fn top_layer_node_removed(&self, document: NodeRef<'gc>, node: NodeRef<'gc>) {
        let Some(data) = self.existing_top_layer_data(node) else {
            return;
        };
        // HTML §6.12.1 removing steps: disconnecting an open `auto` popover
        // silently hides it and every `auto` popover stacked above it (without
        // firing `beforetoggle` or restoring focus).
        if data.popover_open.get() {
            let auto_list = self.auto_popover_list(document);
            if let Some(pos) = auto_list.iter().position(|&p| Gc::ptr_eq(p, node)) {
                for &above in auto_list[pos.saturating_add(1)..].iter().rev() {
                    self.hide_popover_silently_on_disconnect(document, above);
                }
            }
            self.hide_popover_silently_on_disconnect(document, node);
        }
        self.destroy_close_watcher(document, node);
        data.previously_focused.set(self.gc, None);
        data.popover_invoker.set(self.gc, None);
        data.popover_opened_as_auto.set(false);
        data.popover_showing_or_hiding.set(false);
        data.requesting_close.set(false);
        let was_fullscreen = data.is_fullscreen.get();
        let was_top = was_fullscreen
            && self
                .fullscreen_element(document)
                .is_some_and(|top| Gc::ptr_eq(top, node));
        if data.in_top_layer.get() {
            let _ = self.remove_from_top_layer(document, node);
        } else {
            if data.is_modal.replace(false) {
                self.state_changed(node, AttributeChanges::MODAL);
                self.sync_topmost_modal_dialog(document);
            }
            if data.is_fullscreen.replace(false) {
                data.is_direct_fullscreen.set(false);
                data.is_ancestor_fullscreen.set(false);
                self.state_changed(node, AttributeChanges::FULLSCREEN | AttributeChanges::MODAL);
            }
        }
        if was_fullscreen {
            self.record_element_change(crate::ElementChange::FullscreenElementRemoved {
                document: self.node_id(document),
                element: self.node_id(node),
                was_top,
            });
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

    use super::{CloseWatcherTarget, DialogClosedBy, ToggleState};
    use crate::{
        Dom, DomString, EventFlags, QualName, ShadowRootInit, ShadowRootMode, SlotAssignmentMode,
        StyleFlags, names,
    };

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

    #[test]
    fn close_watcher_grouping_abuse_prevention_and_dialog_state() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let window = cx.create_window(doc);
            let html = cx.create_element(doc, QualName::html("html"));
            let body = cx.create_element(doc, QualName::html("body"));
            let d1 = cx.create_element(doc, QualName::html("dialog"));
            let d2 = cx.create_element(doc, QualName::html("dialog"));
            let btn = cx.create_element(doc, QualName::html("button"));
            cx.append_child(doc, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.append_child(body, d1).unwrap();
            cx.append_child(body, d2).unwrap();
            cx.append_child(body, btn).unwrap();

            // `closedby` computation: auto is `none` while non-modal, `closerequest` while modal.
            assert_eq!(cx.dialog_closed_by_state(d1), DialogClosedBy::None);
            cx.add_to_top_layer(doc, d1);
            cx.set_modal_dialog(doc, d1, true);
            assert_eq!(cx.dialog_closed_by_state(d1), DialogClosedBy::CloseRequest);
            cx.set_attribute(d1, "closedby", "AnY");
            assert_eq!(cx.dialog_closed_by_state(d1), DialogClosedBy::Any);
            cx.set_attribute(d1, "closedby", "NoNe");
            assert_eq!(cx.dialog_closed_by_state(d1), DialogClosedBy::None);
            cx.remove_attribute(d1, "closedby");
            cx.remove_from_top_layer(doc, d1);

            // ToggleEventData round-trip and toggle task coalescing.
            let event = cx.create_event(names::event::TOGGLE, EventFlags::default(), None);
            assert!(!cx.is_toggle_event(event));
            cx.set_toggle_event_data(
                event,
                DomString::new("closed"),
                DomString::new("open"),
                Some(btn),
            );
            assert!(cx.is_toggle_event(event));
            assert_eq!(cx.toggle_event_old_state(event).unwrap().to_str(), "closed");
            assert_eq!(cx.toggle_event_new_state(event).unwrap().to_str(), "open");
            assert!(
                cx.toggle_event_source(event)
                    .is_some_and(|src| Gc::ptr_eq(src, btn))
            );
            let (old1, gen1) =
                cx.begin_toggle_task(d1, ToggleState::Closed, ToggleState::Open, Some(btn));
            let (old2, gen2) =
                cx.begin_toggle_task(d1, ToggleState::Open, ToggleState::Closed, None);
            assert_eq!(old1, ToggleState::Closed);
            assert_eq!(
                old2,
                ToggleState::Closed,
                "coalesced task preserves initial oldState"
            );
            assert!(cx.take_toggle_task(d1, gen1).is_none());
            let (old, new, source) = cx.take_toggle_task(d1, gen2).unwrap();
            assert_eq!(old, ToggleState::Closed);
            assert_eq!(new, ToggleState::Closed);
            assert!(source.is_none());

            // Without user activation, two watchers merge into 1 group and cannot prevent close.
            let w1 = cx.establish_close_watcher(
                doc,
                d1,
                CloseWatcherTarget::Dialog(cx.node_id(d1)),
                true,
            );
            let w2 = cx.establish_close_watcher(
                doc,
                d2,
                CloseWatcherTarget::Dialog(cx.node_id(d2)),
                true,
            );
            let (entries, can_prevent) = cx.begin_close_watcher_request(doc).unwrap();
            assert!(!can_prevent);
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].0, w2);
            assert_eq!(entries[1].0, w1);
            cx.destroy_close_watcher(doc, d1);
            cx.destroy_close_watcher(doc, d2);

            // With user activation between opens, each gets its own group and can prevent close.
            cx.notify_activation(window);
            let w1 = cx.establish_close_watcher(
                doc,
                d1,
                CloseWatcherTarget::Dialog(cx.node_id(d1)),
                true,
            );
            cx.notify_activation(window);
            let w2 = cx.establish_close_watcher(
                doc,
                d2,
                CloseWatcherTarget::Dialog(cx.node_id(d2)),
                false,
            );
            let (entries, can_prevent) = cx.begin_close_watcher_request(doc).unwrap();
            assert!(can_prevent);
            assert_eq!(entries.len(), 1);
            assert_eq!(
                entries[0],
                (w2, CloseWatcherTarget::Dialog(cx.node_id(d2)), false)
            );
            // Destroying `d2`'s watcher exposes `d1` again.
            cx.destroy_close_watcher(doc, d2);
            assert_eq!(
                cx.topmost_close_watcher(doc),
                Some((w1, CloseWatcherTarget::Dialog(cx.node_id(d1)), true))
            );

            // Removing `[open]` cleans up modal/top-layer/close-watcher state.
            cx.set_attribute(d1, "open", "");
            cx.add_to_top_layer(doc, d1);
            cx.set_modal_dialog(doc, d1, true);
            cx.set_previously_focused(d1, Some(btn));
            cx.remove_attribute(d1, "open");
            assert!(!cx.is_in_top_layer(d1));
            assert!(!cx.is_modal_dialog(d1));
            assert!(cx.previously_focused(d1).is_none());
            assert!(cx.topmost_close_watcher(doc).is_none());
        });
    }

    #[test]
    fn popover_state_auto_stack_invoker_reflection_and_disconnect_cascade() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let html = cx.create_element(doc, QualName::html("html"));
            let body = cx.create_element(doc, QualName::html("body"));
            let p1 = cx.create_element(doc, QualName::html("div"));
            let p2 = cx.create_element(doc, QualName::html("div"));
            let btn = cx.create_element(doc, QualName::html("button"));
            let svg = cx.create_element(doc, svg_name("rect"));
            cx.append_child(doc, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.append_child(body, p1).unwrap();
            cx.append_child(body, p2).unwrap();
            cx.append_child(body, btn).unwrap();
            cx.append_child(body, svg).unwrap();

            // `popover` state parsing & non-HTML rejection.
            assert_eq!(cx.popover_state(p1), super::PopoverState::None);
            cx.set_attribute(p1, "popover", "");
            assert_eq!(cx.popover_state(p1), super::PopoverState::Auto);
            cx.set_attribute(p1, "popover", "AuTo");
            assert_eq!(cx.popover_state(p1), super::PopoverState::Auto);
            cx.set_attribute(p1, "popover", "manual");
            assert_eq!(cx.popover_state(p1), super::PopoverState::Manual);
            cx.set_attribute(p1, "popover", "bogus");
            assert_eq!(cx.popover_state(p1), super::PopoverState::Manual);
            cx.set_attribute(svg, "popover", "auto");
            assert_eq!(cx.popover_state(svg), super::PopoverState::None);

            // `popoverTargetElement` IDL reflection vs `popovertarget` content attribute.
            cx.set_attribute(p1, "id", "pop1");
            cx.set_attribute(btn, "popovertarget", "pop1");
            assert!(
                cx.resolve_popover_target_element(btn)
                    .is_some_and(|n| Gc::ptr_eq(n, p1))
            );
            assert!(
                cx.popover_invoker_target(btn)
                    .is_some_and(|n| Gc::ptr_eq(n, p1))
            );
            assert!(cx.button_has_activation_behavior(btn));

            // Explicit element reflection sets `popovertarget=""` and is cleared by setAttribute.
            cx.set_attribute(p2, "popover", "auto");
            cx.set_explicit_popover_target(btn, Some(p2));
            assert_eq!(
                cx.attribute_value_by_id(btn, names::local::POPOVERTARGET)
                    .map(|v| v.to_owned().to_str().into_owned()),
                Some(String::new())
            );
            assert!(
                cx.resolve_popover_target_element(btn)
                    .is_some_and(|n| Gc::ptr_eq(n, p2))
            );
            cx.set_attribute(btn, "popovertarget", "");
            assert!(cx.resolve_popover_target_element(btn).is_none());

            // Shadow scoping: outer button cannot see explicit target inside shadow root,
            // while inner shadow button CAN see explicit target in outer document.
            let host = cx.create_element(doc, QualName::html("div"));
            cx.append_child(body, host).unwrap();
            let sr = cx.attach_shadow(
                host,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: false,
                    slot_assignment: SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: false,
                },
            );
            let shadow_pop = cx.create_element(doc, QualName::html("div"));
            let shadow_btn = cx.create_element(doc, QualName::html("button"));
            cx.set_attribute(shadow_pop, "popover", "auto");
            cx.append_child(sr, shadow_pop).unwrap();
            cx.append_child(sr, shadow_btn).unwrap();
            cx.set_explicit_popover_target(btn, Some(shadow_pop));
            assert!(cx.resolve_popover_target_element(btn).is_none());
            cx.set_explicit_popover_target(shadow_btn, Some(p2));
            assert!(
                cx.resolve_popover_target_element(shadow_btn)
                    .is_some_and(|n| Gc::ptr_eq(n, p2))
            );

            // Form submit/reset takes precedence over `popovertarget` inside a `<form>`.
            cx.set_attribute(p2, "id", "pop2");
            let form = cx.create_element(doc, QualName::html("form"));
            let submit_btn = cx.create_element(doc, QualName::html("button"));
            let plain_btn = cx.create_element(doc, QualName::html("button"));
            cx.set_attribute(submit_btn, "popovertarget", "pop2");
            cx.set_attribute(plain_btn, "type", "button");
            cx.set_attribute(plain_btn, "popovertarget", "pop2");
            cx.append_child(form, submit_btn).unwrap();
            cx.append_child(form, plain_btn).unwrap();
            cx.append_child(body, form).unwrap();
            assert!(cx.popover_invoker_target(submit_btn).is_none());
            assert!(
                cx.popover_invoker_target(plain_btn)
                    .is_some_and(|n| Gc::ptr_eq(n, p2))
            );

            // Auto stack + attribute change recording + disconnect cascade.
            cx.set_attribute(p1, "popover", "auto");
            cx.add_to_top_layer(doc, p1);
            cx.set_popover_open(p1, true);
            cx.set_popover_opened_as_auto(p1, true);
            cx.push_auto_popover(doc, p1);
            cx.add_to_top_layer(doc, p2);
            cx.set_popover_open(p2, true);
            cx.set_popover_opened_as_auto(p2, true);
            cx.push_auto_popover(doc, p2);
            cx.set_popover_invoker(p2, Some(btn));
            assert_eq!(cx.popovers_invoked_by(doc, btn).len(), 1);

            // Changing `popover` state on open popover records `PopoverAttributeChanged`.
            cx.set_attribute(p2, "popover", "manual");
            let changes = cx.take_element_changes();
            assert!(
                changes.contains(&crate::ElementChange::PopoverAttributeChanged(
                    cx.node_id(p2)
                ))
            );

            // `:hover` stops inclusively at top-layer elements and propagates
            // to outer ancestors immediately upon leaving the top layer.
            let inner = cx.create_element(doc, QualName::html("span"));
            cx.append_child(p2, inner).unwrap();
            cx.set_hover_element(doc, Some(inner));
            assert!(cx.is_hovered(inner));
            assert!(cx.is_hovered(p2));
            assert!(!cx.is_hovered(body));
            cx.remove_from_top_layer(doc, p2);
            assert!(cx.is_hovered(body));
            cx.add_to_top_layer(doc, p2);
            assert!(!cx.is_hovered(body));

            // Disconnecting `p1` silently hides `p1` AND `p2` stacked above it.
            cx.remove(p1);
            assert!(!cx.is_popover_open(p1));
            assert!(!cx.is_popover_open(p2));
            assert!(!cx.is_in_top_layer(p1));
            assert!(!cx.is_in_top_layer(p2));
            assert!(!cx.has_open_auto_popovers(doc));
        });
    }

    #[test]
    fn fullscreen_top_layer_stack_reordering_scroll_and_disconnect() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(false);
            let html = cx.create_element(doc, QualName::html("html"));
            let body = cx.create_element(doc, QualName::html("body"));
            let outer = cx.create_element(doc, QualName::html("div"));
            let inner = cx.create_element(doc, QualName::html("div"));
            cx.append_child(doc, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.append_child(body, outer).unwrap();
            cx.append_child(outer, inner).unwrap();

            assert!(!cx.is_fullscreen(outer));
            assert!(cx.fullscreen_element(doc).is_none());
            assert!(cx.fullscreen_elements(doc).is_empty());

            // Enter outer, then inner (nested fullscreen stack).
            assert!(cx.enter_fullscreen_element(doc, outer));
            assert!(cx.is_fullscreen(outer));
            assert!(cx.is_in_top_layer(outer));
            assert!(
                cx.fullscreen_element(doc)
                    .is_some_and(|n| Gc::ptr_eq(n, outer))
            );
            assert!(cx.topmost_modal_dialog(doc).is_none());
            assert!(
                !cx.is_inert(body),
                "fullscreen must not mark background inert"
            );

            assert!(cx.enter_fullscreen_element(doc, inner));
            assert!(cx.is_fullscreen(outer));
            assert!(cx.is_fullscreen(inner));
            assert!(
                cx.fullscreen_element(doc)
                    .is_some_and(|n| Gc::ptr_eq(n, inner))
            );
            let stack = cx.fullscreen_elements(doc);
            assert_eq!(stack.len(), 2);
            assert!(Gc::ptr_eq(stack[0], outer));
            assert!(Gc::ptr_eq(stack[1], inner));

            // Re-entering `inner` (already topmost) is a no-op.
            assert!(!cx.enter_fullscreen_element(doc, inner));

            // Re-entering `outer` reorders `outer` above `inner` in top layer.
            assert!(cx.enter_fullscreen_element(doc, outer));
            assert!(
                cx.fullscreen_element(doc)
                    .is_some_and(|n| Gc::ptr_eq(n, outer))
            );
            let reordered = cx.fullscreen_elements(doc);
            assert_eq!(reordered.len(), 2);
            assert!(Gc::ptr_eq(reordered[0], inner));
            assert!(Gc::ptr_eq(reordered[1], outer));

            // Saved scroll offset round-trips cleanly.
            assert_eq!(cx.saved_fullscreen_scroll(doc), None);
            cx.set_saved_fullscreen_scroll(doc, Some((12.5, 340.0)));
            assert_eq!(cx.saved_fullscreen_scroll(doc), Some((12.5, 340.0)));
            assert_eq!(cx.take_saved_fullscreen_scroll(doc), Some((12.5, 340.0)));
            assert_eq!(cx.saved_fullscreen_scroll(doc), None);

            // Pending fullscreen events drain in FIFO order.
            assert!(!cx.has_pending_fullscreen_events(doc));
            cx.push_pending_fullscreen_event(
                doc,
                super::FullscreenEventKind::Change,
                cx.node_id(outer),
            );
            cx.push_pending_fullscreen_event(
                doc,
                super::FullscreenEventKind::Error,
                cx.node_id(inner),
            );
            assert!(cx.has_pending_fullscreen_events(doc));
            let events = cx.take_pending_fullscreen_events(doc);
            assert_eq!(
                events,
                vec![
                    (super::FullscreenEventKind::Change, cx.node_id(outer)),
                    (super::FullscreenEventKind::Error, cx.node_id(inner)),
                ]
            );
            assert!(!cx.has_pending_fullscreen_events(doc));

            // Exit topmost (`outer`): leaves `inner` fullscreen and in top layer.
            assert!(cx.exit_fullscreen_element(doc, outer));
            assert!(!cx.is_fullscreen(outer));
            assert!(!cx.is_in_top_layer(outer));
            assert!(cx.is_fullscreen(inner));
            assert!(
                cx.fullscreen_element(doc)
                    .is_some_and(|n| Gc::ptr_eq(n, inner))
            );
            assert!(!cx.exit_fullscreen_element(doc, outer));

            // Disconnecting a fullscreen element clears state and records ElementChange.
            let _ = cx.take_element_changes();
            cx.remove(inner);
            assert!(!cx.is_fullscreen(inner));
            assert!(!cx.is_in_top_layer(inner));
            assert!(cx.fullscreen_element(doc).is_none());
            let changes = cx.take_element_changes();
            assert!(
                changes.contains(&crate::ElementChange::FullscreenElementRemoved {
                    document: cx.node_id(doc),
                    element: cx.node_id(inner),
                    was_top: true,
                })
            );
        });
    }
}
