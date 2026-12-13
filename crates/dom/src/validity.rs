//! HTML's constraint validation state
//! (https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constraints;
//! Blink's `ListedElement` validity methods and `ValidityState`).
//!
//! Each form element's `ValidityState` is created lazily on its
//! `FormAssociation` (`[SameObject]`) and computes individual flags on demand
//! from live DOM state. Only the aggregate `valid` outcome is cached alongside
//! a dirty flag (`VALIDITY_DIRTY`) and cleared lazily on read; mutations only
//! mark the flag dirty (stopping immediately once dirty).

use elise::{Gc, GcObject, JsEdge, LocalExternal, Member};
use url::Url;

use crate::form::{DATALISTS_SEEN, FIELDSET, FIELDSETS_SEEN, FORM, LISTED, PATTERNS_SEEN};
use crate::form_state::takes_readonly;
use crate::numbers::{number_to_string, parse_non_negative};
use crate::{
    AttributeChanges, ConsoleLevel, ConsoleNote, ConsoleSource, Cx, DomString, InputKind,
    Microtasks, Node, NodeId, NodeIdHashSet, NodeRef, QualifiedName, StyleFlags, names, sites,
};

/// `FormAssociation::validity_flags`: cached `VALIDITY_VALID` is absent or stale.
pub(crate) const VALIDITY_DIRTY: u8 = 1 << 0;
/// `FormAssociation::validity_flags`: last computed `ValidityFlags::valid()`.
const VALIDITY_VALID: u8 = 1 << 1;
/// `FormAssociation::validity_flags`: the text control's value was last changed
/// by a user edit rather than by script or reset (Blink's
/// `last_change_was_user_edit_`), required for `tooLong` and `tooShort`.
const LAST_CHANGE_WAS_USER_EDIT: u8 = 1 << 2;
/// `FormAssociation::validity_flags`: cached `PATTERN_MISMATCH` reflects the
/// control's current `pattern`, value, type, and `multiple` attribute.
const PATTERN_RESULT_CACHED: u8 = 1 << 3;
/// `FormAssociation::validity_flags`: last `patternMismatch` outcome (meaningful
/// only while `PATTERN_RESULT_CACHED` is set).
const PATTERN_MISMATCH: u8 = 1 << 4;
/// `FormAssociation::validity_flags`: `FormAssociation::compiled_pattern` holds
/// the compiled engine regexp for the current `pattern` attribute value.
const PATTERN_COMPILED_OK: u8 = 1 << 5;
/// `FormAssociation::validity_flags`: the current `pattern` attribute failed to
/// compile (already logged to the console; treated as matched until changed).
const PATTERN_COMPILED_INVALID: u8 = 1 << 6;
/// `FormAssociation::validity_flags`: HTML's user validity flag (set once the
/// user commits a change to the control or attempts interactive submission of
/// its owning form, and cleared on form reset).
const USER_VALID: u8 = 1 << 7;
/// `FormAssociation::validity_flags`: bits cleared when the `pattern` attribute
/// itself changes or is removed.
const PATTERN_COMPILED_MASK: u8 = PATTERN_COMPILED_OK | PATTERN_COMPILED_INVALID;

/// An `<input>`'s cached compiled `pattern` regexp (engine-opaque `JsEdge`),
/// allocated only once a valid `pattern` is actually evaluated.
#[derive(GcObject)]
pub struct CompiledPattern {
    source: LocalExternal<DomString>,
    regexp: JsEdge,
}

/// Inputs passed to the script engine's regexp hook when evaluating an
/// `<input pattern>` constraint whose result is not yet cached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPattern {
    /// Raw value of the element's `pattern` attribute.
    pub pattern: String,
    /// Full-string subjects that must each match `pattern` (a single value, or
    /// the comma-separated items for `<input type="email" multiple>`).
    pub subjects: Vec<String>,
    /// `true` when no compiled regexp is cached for `pattern` yet.
    pub compile: bool,
}

/// Result returned by the script engine when evaluating a `PendingPattern`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternOutcome {
    /// Every subject matched (or the engine has no JS regexp evaluator).
    Matched,
    /// At least one subject failed to match the full anchored pattern.
    Mismatched,
    /// The raw `pattern` is not a valid Unicode-sets JS regular expression.
    InvalidPattern(String),
}

/// A form element's `validity` object (Blink's `ValidityState`).
#[derive(GcObject)]
pub struct ValidityState {
    element: Member<Node>,
    wrapper: JsEdge,
}

/// Snapshot of a form element's constraint validation flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ValidityFlags {
    pub value_missing: bool,
    pub type_mismatch: bool,
    pub pattern_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
    pub bad_input: bool,
    pub custom_error: bool,
}

impl ValidityFlags {
    /// Whether none of the constraint validation error flags is set.
    pub const fn valid(self) -> bool {
        !(self.value_missing
            || self.type_mismatch
            || self.pattern_mismatch
            || self.too_long
            || self.too_short
            || self.range_underflow
            || self.range_overflow
            || self.step_mismatch
            || self.bad_input
            || self.custom_error)
    }
}

/// `(too_long, too_short)` pairs carrying `(limit, current_utf16_len)`.
type LengthBounds = (Option<(u64, u64)>, Option<(u64, u64)>);

/// Detailed constraint evaluation used both for flag queries and formatting
/// Chrome's English `validationMessage`.
#[derive(Default)]
struct DetailedValidity {
    flags: ValidityFlags,
    too_long: Option<(u64, u64)>,
    too_short: Option<(u64, u64)>,
    range_underflow: Option<f64>,
    range_overflow: Option<f64>,
    step_nearest: Option<(Option<f64>, Option<f64>)>,
}

impl<'gc> Cx<'_, 'gc> {
    /// Number of lazy validity recomputations performed on this `Dom` in debug
    /// builds (`None` in release builds). Exposed for cache tests.
    pub fn validity_recomputations_for_testing(&self) -> Option<u64> {
        cfg!(debug_assertions).then(|| self.changes.forms.validity_recomputations.get())
    }

    /// Number of `<input pattern>` regexp compilations (valid or invalid)
    /// performed on this `Dom` in debug builds (`None` in release builds).
    pub fn pattern_compiles_for_testing(&self) -> Option<u64> {
        cfg!(debug_assertions).then(|| self.changes.forms.pattern_compiles.get())
    }

    /// `element`'s `validity` object, allocated lazily so repeat reads return
    /// the same GC object (`[SameObject]`).
    pub fn validity_state(&self, element: NodeRef<'gc>) -> Gc<'gc, ValidityState> {
        let association = self.association_or_new(element);
        if let Some(state) = association.validity.get(self.gc) {
            return state;
        }
        let state = self.gc.alloc_in(
            &sites::OTHER,
            ValidityStateInit {
                element: Some(element),
                wrapper: (),
            },
        );
        association.validity.set(self.gc, Some(state));
        state
    }

    /// The form element that owns `state`.
    pub fn validity_state_element(&self, state: Gc<'gc, ValidityState>) -> NodeRef<'gc> {
        state
            .element
            .get(self.gc)
            .expect("a ValidityState belongs to an element")
    }

    pub(crate) fn validity_state_wrapper_edge(&self, state: Gc<'gc, ValidityState>) -> &'gc JsEdge {
        &state.into_ref().wrapper
    }

    /// Custom validation error message set via `setCustomValidity()`, or `None`
    /// when empty.
    pub fn custom_validity(&self, element: NodeRef<'gc>) -> Option<DomString> {
        let association = self.association(element)?;
        let cell = association.into_ref().custom_validity.get();
        let kept = cell.take();
        cell.set(kept.clone());
        kept
    }

    /// `setCustomValidity(error)`: stores `error` (clearing the slot when
    /// empty) and marks the element's cached validity dirty if it changed.
    pub fn set_custom_validity(&self, element: NodeRef<'gc>, error: &str) {
        if error.is_empty() {
            let Some(association) = self.association(element) else {
                return;
            };
            let previous = association.into_ref().custom_validity.get().take();
            if previous.is_some() {
                self.mark_validity_dirty(element);
            }
            return;
        }
        let association = self.association_or_new(element);
        let cell = association.into_ref().custom_validity.get();
        let previous = cell.take();
        let changed = previous
            .as_ref()
            .is_none_or(|prev| *prev.to_str() != *error);
        cell.set(Some(DomString::new(error)));
        if changed {
            self.mark_validity_dirty(element);
        }
    }

    /// Marks `element`'s cached aggregate validity stale and notifies the
    /// style layer (for `element`, its form owner, and ancestor `<fieldset>`s).
    /// Style notification still fires when `element` has no `FormAssociation`
    /// yet or is already dirty so candidacy transitions (such as clearing
    /// `disabled` or `readonly`) and `:in-range` / `:out-of-range` updates are
    /// never dropped.
    pub(crate) fn mark_validity_dirty(&self, element: NodeRef<'gc>) {
        if let Some(association) = self.association(element) {
            let flags = association.validity_flags.get();
            if flags & VALIDITY_DIRTY == 0 {
                association.validity_flags.set(flags | VALIDITY_DIRTY);
            }
        }
        self.notify_validity_changed(element);
    }

    /// Notifies the style layer that `target`'s `:valid` / `:invalid` matching
    /// state may have changed (used for `<form>` owner changes and insertions).
    pub(crate) fn notify_validity_target(&self, target: NodeRef<'gc>) {
        if self.is_connected(target) {
            self.state_changed(target, AttributeChanges::VALIDITY);
        }
    }

    /// Notifies connected ancestor `<fieldset>` elements starting at `start`
    /// when a listed descendant is inserted, removed, or invalidated.
    pub(crate) fn notify_ancestor_fieldsets_validity(&self, start: NodeRef<'gc>) {
        if !self.has_seen(FIELDSETS_SEEN)
            || !self.is_connected(start)
            || !self.style_uses_state(start, AttributeChanges::VALIDITY)
        {
            return;
        }
        let mut at = Some(start);
        while let Some(node) = at {
            if self.form_kind(node) & FIELDSET != 0 {
                self.state_changed(node, AttributeChanges::VALIDITY);
            }
            at = self.parent(node);
        }
    }

    fn notify_validity_changed(&self, element: NodeRef<'gc>) {
        if !self.is_connected(element) {
            return;
        }
        self.state_changed(element, AttributeChanges::VALIDITY);
        if self.user_validity(element) {
            self.state_changed(element, AttributeChanges::USER_VALIDITY);
        }
        if self.input_kind(element).is_some() {
            self.state_changed(element, AttributeChanges::RANGE);
        }
        if let Some(form) = self.form_owner(element) {
            self.state_changed(form, AttributeChanges::VALIDITY);
        }
        if let Some(parent) = self.parent(element) {
            self.notify_ancestor_fieldsets_validity(parent);
        }
    }

    fn notify_pattern_validity_changed(&self, element: NodeRef<'gc>) {
        if !self.is_connected(element) {
            return;
        }
        self.state_changed(element, AttributeChanges::VALIDITY);
        if self.user_validity(element) {
            self.state_changed(element, AttributeChanges::USER_VALIDITY);
        }
        if let Some(form) = self.form_owner(element) {
            self.state_changed(form, AttributeChanges::VALIDITY);
        }
        if let Some(parent) = self.parent(element) {
            self.notify_ancestor_fieldsets_validity(parent);
        }
    }

    /// Marks `element`'s cached `patternMismatch` result and aggregate validity
    /// stale. Clears the compiled regexp and invalid-pattern latch only when
    /// `clear_compiled` is `true` (the `pattern` attribute changed or was
    /// removed).
    pub(crate) fn mark_pattern_dirty(&self, element: NodeRef<'gc>, clear_compiled: bool) {
        if let Some(association) = self.association(element) {
            let clear_mask = if clear_compiled {
                association.compiled_pattern.set(self.gc, None);
                PATTERN_RESULT_CACHED | PATTERN_MISMATCH | PATTERN_COMPILED_MASK
            } else {
                PATTERN_RESULT_CACHED | PATTERN_MISMATCH
            };
            let flags = association.validity_flags.get();
            let next = (flags & !clear_mask) | VALIDITY_DIRTY;
            if next != flags {
                association.validity_flags.set(next);
            }
        }
        self.notify_validity_changed(element);
        self.note_pending_pattern(element);
    }

    /// Whether any `<input pattern>` currently queued on this `Dom` may still
    /// need regexp evaluation before selector matching or style recalculation.
    #[inline(always)]
    pub fn has_pending_patterns(&self) -> bool {
        self.changes.forms.has_pending_patterns.get()
    }

    /// Schedules a post-operation pattern flush when stylesheets change while
    /// unevaluated `<input pattern>` elements are waiting.
    #[inline]
    pub(crate) fn schedule_pending_patterns_flush(&self) {
        if self.has_pending_patterns() {
            self.changes
                .microtasks
                .set(self.changes.microtasks.get() | Microtasks::PATTERNS);
        }
    }

    #[inline]
    pub(crate) fn note_pending_pattern(&self, element: NodeRef<'gc>) {
        if !self.has_seen(PATTERNS_SEEN) {
            return;
        }
        self.note_pending_pattern_slow(element);
    }

    #[inline(never)]
    pub(crate) fn note_pending_pattern_slow(&self, element: NodeRef<'gc>) {
        if self.pattern_check_inputs(element).is_none() {
            return;
        }
        let forms = &self.changes.forms;
        let mut pending = forms.pending_patterns.take();
        pending.insert(self.node_id(element));
        forms.pending_patterns.set(pending);
        forms.has_pending_patterns.set(true);
        if self.should_eagerly_flush_pattern(element) {
            self.changes
                .microtasks
                .set(self.changes.microtasks.get() | Microtasks::PATTERNS);
        }
    }

    /// Whether `element`'s document may read `:valid` / `:invalid` during a
    /// synchronous style or layout update without passing through a selector
    /// API fast path.
    fn should_eagerly_flush_pattern(&self, element: NodeRef<'gc>) -> bool {
        if !self.is_connected(element) {
            return false;
        }
        let doc = self.document_of(element);
        if self
            .style_flags(doc)
            .contains(StyleFlags::STYLE_SHEETS_CHANGED)
            || self.has_changed_style_sheets(doc)
        {
            return true;
        }
        if let Some(root) = self.containing_shadow_root(element)
            && self
                .style_flags(root)
                .contains(StyleFlags::STYLE_SHEETS_CHANGED)
        {
            return true;
        }
        match self.style_names(element) {
            Some(names) => {
                names.everything
                    || names.states & (AttributeChanges::VALIDITY | AttributeChanges::USER_VALIDITY)
                        != 0
            }
            None => true,
        }
    }

    /// Drains queued `<input pattern>` controls that still need evaluation, in
    /// ascending `NodeId` order. When `only_styled` is `true`, disconnected
    /// controls and controls in styled documents without validity selectors are
    /// retained lazily until queried by selector APIs, connected, or styled.
    pub fn take_pending_pattern_controls(&self, only_styled: bool) -> Vec<NodeRef<'gc>> {
        let forms = &self.changes.forms;
        if !forms.has_pending_patterns.get() {
            return Vec::new();
        }
        let queued = forms.pending_patterns.take();
        let mut ids: Vec<NodeId> = queued.into_iter().collect();
        ids.sort_unstable();
        let mut ready = Vec::new();
        let mut retained = NodeIdHashSet::default();
        for id in ids {
            let Some(element) = self.node_by_id(id) else {
                continue;
            };
            if self.pattern_check_inputs(element).is_none() {
                continue;
            }
            if only_styled && !self.should_eagerly_flush_pattern(element) {
                retained.insert(id);
                continue;
            }
            ready.push(element);
        }
        forms.has_pending_patterns.set(!retained.is_empty());
        forms.pending_patterns.set(retained);
        ready
    }

    /// Returns the `pattern` and subject string(s) that the script engine must
    /// match for `element`, or `None` when `pattern` does not apply, the value
    /// is empty, the current pattern already failed to compile, or the result
    /// is already cached.
    pub fn pending_pattern_check(&self, element: NodeRef<'gc>) -> Option<PendingPattern> {
        let (kind, pattern, value, compile) = self.pattern_check_inputs(element)?;
        let text = value.to_str();
        let subjects = if kind == InputKind::Email
            && self
                .attribute_value_by_id(element, names::local::MULTIPLE)
                .is_some()
        {
            text.split(',').map(str::to_owned).collect()
        } else {
            vec![text.into_owned()]
        };
        Some(PendingPattern {
            pattern,
            subjects,
            compile,
        })
    }

    fn pattern_check_inputs(
        &self,
        element: NodeRef<'gc>,
    ) -> Option<(InputKind, String, DomString, bool)> {
        let kind = self.input_kind(element)?;
        if !supports_pattern_kind(kind) {
            return None;
        }
        let attr = self.attribute_value_by_id(element, names::local::PATTERN)?;
        let value = self.input_value(element);
        if value.to_str().is_empty() {
            return None;
        }
        let association = self.association(element);
        let flags = association.map_or(VALIDITY_DIRTY, |a| a.validity_flags.get());
        if flags & (PATTERN_RESULT_CACHED | PATTERN_COMPILED_INVALID) != 0 {
            return None;
        }
        let pattern = attr.borrow().to_str().into_owned();
        let compile = flags & PATTERN_COMPILED_OK == 0;
        if !compile {
            debug_assert!(
                association
                    .and_then(|a| a.compiled_pattern.get(self.gc))
                    .is_some_and(|compiled| *compiled.source.to_str() == *pattern),
                "stale cached compiled pattern"
            );
        }
        Some((kind, pattern, value, compile))
    }

    /// Listed candidate controls owned by `form`, in tree order, whose
    /// `pattern` constraint needs evaluation through the script host before
    /// reading aggregate validity.
    pub fn form_controls_needing_pattern(&self, form: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let elements = self.form_listed_elements(form);
        let mut pending = Vec::new();
        for index in 0..elements.len() {
            if let Some(control) = elements.get(self.gc, index)
                && self.will_validate(control)
                && self.pattern_check_inputs(control).is_some()
            {
                pending.push(control);
            }
        }
        pending
    }

    /// Strong JS edge holding `element`'s cached compiled `pattern` regexp, if
    /// one has been stored.
    pub fn compiled_pattern_edge(&self, element: NodeRef<'gc>) -> Option<&'gc JsEdge> {
        let compiled = self.association(element)?.compiled_pattern.get(self.gc)?;
        Some(&compiled.into_ref().regexp)
    }

    /// Allocates and caches a `CompiledPattern` slot for `source` on `element`
    /// and returns its `JsEdge` so the script engine can attach the compiled
    /// regexp handle.
    pub fn store_compiled_pattern(&self, element: NodeRef<'gc>, source: &str) -> &'gc JsEdge {
        if cfg!(debug_assertions) {
            let count = &self.changes.forms.pattern_compiles;
            count.set(count.get().wrapping_add(1));
        }
        let compiled = self.gc.alloc_beside(
            element,
            &sites::OTHER,
            CompiledPatternInit {
                source: LocalExternal::new(DomString::new(source)),
                regexp: (),
            },
        );
        let association = self.association_or_new(element);
        association.compiled_pattern.set(self.gc, Some(compiled));
        let flags = association.validity_flags.get();
        association
            .validity_flags
            .set((flags & !PATTERN_COMPILED_INVALID) | PATTERN_COMPILED_OK);
        &compiled.into_ref().regexp
    }

    /// Latches `element`'s current `pattern` as syntactically invalid (treated
    /// as matched until the attribute changes) and queues a single console
    /// error matching Chrome's message wording.
    pub fn store_invalid_pattern(&self, element: NodeRef<'gc>, pattern: &str, error: &str) {
        if cfg!(debug_assertions) {
            let count = &self.changes.forms.pattern_compiles;
            count.set(count.get().wrapping_add(1));
        }
        let association = self.association_or_new(element);
        association.compiled_pattern.set(self.gc, None);
        let flags = association.validity_flags.get();
        let was_mismatched = flags & (PATTERN_RESULT_CACHED | PATTERN_MISMATCH)
            == (PATTERN_RESULT_CACHED | PATTERN_MISMATCH);
        let next = (flags & !(PATTERN_COMPILED_OK | PATTERN_MISMATCH))
            | PATTERN_COMPILED_INVALID
            | PATTERN_RESULT_CACHED
            | VALIDITY_DIRTY;
        association.validity_flags.set(next);
        if was_mismatched {
            self.notify_pattern_validity_changed(element);
        }
        let document = self.owner_document(element);
        let url = document
            .and_then(|doc| self.document_url(doc))
            .map(|url| url.to_string())
            .unwrap_or_default();
        self.add_console_note_at_script(ConsoleNote {
            document: document.map(|doc| self.node_id(doc)),
            source: ConsoleSource::JavaScript,
            level: ConsoleLevel::Error,
            text: format!(
                "Pattern attribute value {pattern} is not a valid regular expression: {error}"
            ),
            url,
            line: None,
        });
    }

    /// Stores the evaluated `patternMismatch` outcome for `element`'s current
    /// attribute and value state and marks cached aggregate validity dirty.
    pub fn set_pattern_result(&self, element: NodeRef<'gc>, mismatched: bool) {
        let association = self.association_or_new(element);
        let flags = association.validity_flags.get();
        let was_mismatched = flags & (PATTERN_RESULT_CACHED | PATTERN_MISMATCH)
            == (PATTERN_RESULT_CACHED | PATTERN_MISMATCH);
        let next = (flags & !PATTERN_MISMATCH)
            | PATTERN_RESULT_CACHED
            | VALIDITY_DIRTY
            | if mismatched { PATTERN_MISMATCH } else { 0 };
        association.validity_flags.set(next);
        if mismatched != was_mismatched {
            self.notify_pattern_validity_changed(element);
        }
    }

    fn cached_pattern_mismatch(&self, element: NodeRef<'gc>) -> bool {
        self.association(element).is_some_and(|association| {
            association.validity_flags.get() & (PATTERN_RESULT_CACHED | PATTERN_MISMATCH)
                == (PATTERN_RESULT_CACHED | PATTERN_MISMATCH)
        })
    }

    /// Marks `element` and every other radio button in its current group dirty.
    pub(crate) fn mark_radio_group_validity_dirty(&self, element: NodeRef<'gc>) {
        self.mark_validity_dirty(element);
        self.for_each_in_radio_group(element, |other| {
            self.mark_validity_dirty(other);
            true
        });
    }

    /// Marks every radio button in `node`'s tree dirty (used when a radio's
    /// `name`, `type`, form owner, or tree membership changes so both its old
    /// and new groups are invalidated, including in disconnected subtrees).
    pub(crate) fn mark_all_radios_validity_dirty(&self, node: NodeRef<'gc>) {
        let root = self.root_node(node, false);
        self.for_each_inclusive_descendant(root, |at| {
            if self.input_kind(at) == Some(InputKind::Radio) {
                self.mark_validity_dirty(at);
            }
        });
    }

    /// Records whether `element`'s latest value mutation came from a user edit.
    pub(crate) fn set_last_change_was_user_edit(&self, element: NodeRef<'gc>, by_user: bool) {
        if !by_user {
            let Some(association) = self.association(element) else {
                return;
            };
            let flags = association.validity_flags.get();
            if flags & LAST_CHANGE_WAS_USER_EDIT != 0 {
                association
                    .validity_flags
                    .set((flags & !LAST_CHANGE_WAS_USER_EDIT) | VALIDITY_DIRTY);
                self.notify_pattern_validity_changed(element);
            }
            return;
        }
        let association = self.association_or_new(element);
        let flags = association.validity_flags.get();
        association
            .validity_flags
            .set(flags | LAST_CHANGE_WAS_USER_EDIT | VALIDITY_DIRTY);
        if flags & LAST_CHANGE_WAS_USER_EDIT == 0 {
            self.notify_pattern_validity_changed(element);
        }
    }

    pub(crate) fn last_change_was_user_edit(&self, element: NodeRef<'gc>) -> bool {
        self.association(element)
            .is_some_and(|a| a.validity_flags.get() & LAST_CHANGE_WAS_USER_EDIT != 0)
    }

    /// Whether HTML's user validity flag is currently set on `element`.
    pub fn user_validity(&self, element: NodeRef<'gc>) -> bool {
        self.association(element)
            .is_some_and(|a| a.validity_flags.get() & USER_VALID != 0)
    }

    /// Sets or clears HTML's user validity flag on a listed form element and
    /// notifies `:user-valid` / `:user-invalid` style dependencies when it
    /// flips.
    pub fn set_user_validity(&self, element: NodeRef<'gc>, value: bool) {
        if self.form_kind(element) & LISTED == 0 {
            return;
        }
        if !value {
            if let Some(association) = self.association(element) {
                let flags = association.validity_flags.get();
                if flags & USER_VALID != 0 {
                    association.validity_flags.set(flags & !USER_VALID);
                    if self.is_connected(element) {
                        self.state_changed(element, AttributeChanges::USER_VALIDITY);
                    }
                }
            }
            return;
        }
        let association = self.association_or_new(element);
        let flags = association.validity_flags.get();
        if flags & USER_VALID == 0 {
            association.validity_flags.set(flags | USER_VALID);
            if self.is_connected(element) {
                self.state_changed(element, AttributeChanges::USER_VALIDITY);
            }
            self.schedule_pending_patterns_flush();
        }
    }

    /// Marks every listed element owned by `form` as user-interacted prior to
    /// interactive form submission validation (Blink's `ForceUserValid`).
    pub fn mark_form_controls_user_valid(&self, form: NodeRef<'gc>) {
        let elements = self.form_listed_elements(form);
        for index in 0..elements.len() {
            if let Some(control) = elements.get(self.gc, index) {
                self.set_user_validity(control, true);
            }
        }
    }

    /// Whether `element` is barred from constraint validation by a `<datalist>`
    /// tree ancestor (HTML §4.10.8). Skips walking until a `<datalist>` exists.
    fn has_datalist_ancestor(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen(DATALISTS_SEEN) {
            return false;
        }
        let datalist = QualifiedName::html(names::local::DATALIST);
        let mut at = self.parent(element);
        while let Some(node) = at {
            if self.qualified_name(node) == Some(datalist) {
                return true;
            }
            at = self.parent(node);
        }
        false
    }

    fn has_readonly(&self, element: NodeRef<'gc>) -> bool {
        self.attribute_value_by_id(element, names::local::READONLY)
            .is_some()
    }

    /// Whether an `<input>` with a text/date/number value mode is mutable
    /// (neither actually disabled nor carrying `readonly`).
    fn is_value_input_mutable(&self, element: NodeRef<'gc>) -> bool {
        !self.is_disabled_form_control(element) && !self.has_readonly(element)
    }

    /// Whether `element` matches `:valid` (`Some(true)`), `:invalid`
    /// (`Some(false)`), or neither (`None`) per HTML §4.15.3.
    pub fn matches_valid(&self, element: NodeRef<'gc>) -> Option<bool> {
        let kind = self.form_kind(element);
        if kind & FORM != 0 {
            return Some(self.form_is_valid(element));
        }
        if kind & FIELDSET != 0 {
            return Some(self.fieldset_is_valid(element));
        }
        if kind & LISTED != 0 && self.will_validate(element) {
            return Some(self.validity_valid(element));
        }
        None
    }

    fn form_is_valid(&self, form: NodeRef<'gc>) -> bool {
        let elements = self.form_listed_elements(form);
        for index in 0..elements.len() {
            if let Some(control) = elements.get(self.gc, index)
                && self.will_validate(control)
                && !self.validity_valid(control)
            {
                return false;
            }
        }
        true
    }

    fn fieldset_is_valid(&self, fieldset: NodeRef<'gc>) -> bool {
        let mut at = self.following_within(fieldset, fieldset);
        while let Some(node) = at {
            if self.form_kind(node) & LISTED != 0
                && self.will_validate(node)
                && !self.validity_valid(node)
            {
                return false;
            }
            at = self.following_within(node, fieldset);
        }
        true
    }

    /// Whether `element` matches `:user-valid` (`Some(true)`), `:user-invalid`
    /// (`Some(false)`), or neither (`None`) per HTML §4.15.3. Unlike `:valid`
    /// and `:invalid`, `<form>` and `<fieldset>` never match.
    pub fn matches_user_valid(&self, element: NodeRef<'gc>) -> Option<bool> {
        if self.form_kind(element) & LISTED != 0
            && self.will_validate(element)
            && self.user_validity(element)
        {
            return Some(self.validity_valid(element));
        }
        None
    }

    /// Whether `element` matches `:in-range` (`Some(true)`), `:out-of-range`
    /// (`Some(false)`), or neither (`None`) per HTML §4.15.3.
    pub fn matches_in_range(&self, element: NodeRef<'gc>) -> Option<bool> {
        if !self.will_validate(element) || !self.has_range_limitations(element) {
            return None;
        }
        let numeric = self.numeric_validity(element);
        Some(numeric.underflow.is_none() && numeric.overflow.is_none())
    }

    /// HTML's "candidate for constraint validation" (`willValidate`).
    pub fn will_validate(&self, element: NodeRef<'gc>) -> bool {
        if let Some(kind) = self.input_kind(element) {
            return !matches!(
                kind,
                InputKind::Hidden | InputKind::Reset | InputKind::Button
            ) && !self.is_disabled_form_control(element)
                && !self.has_readonly(element)
                && !self.has_datalist_ancestor(element);
        }
        if self.is_textarea(element) {
            return !self.is_disabled_form_control(element)
                && !self.has_readonly(element)
                && !self.has_datalist_ancestor(element);
        }
        if self.is_select(element) {
            return !self.is_disabled_form_control(element) && !self.has_datalist_ancestor(element);
        }
        if self.is_html_named(element, names::local::BUTTON) {
            return self.button_type(element) == "submit"
                && !self.is_disabled_form_control(element)
                && !self.has_datalist_ancestor(element);
        }
        false
    }

    /// Computes all individual `ValidityState` flags for `element` on demand.
    pub fn validity_flags(&self, element: NodeRef<'gc>) -> ValidityFlags {
        self.detailed_validity(element).flags
    }

    /// Cached aggregate `ValidityState.valid` (`true` when no flag is set).
    /// Recomputes lazily when marked dirty; cross-checks the cache in debug
    /// builds to catch missed invalidations.
    pub fn validity_valid(&self, element: NodeRef<'gc>) -> bool {
        let association = self.association_or_new(element);
        let flags = association.validity_flags.get();
        if flags & VALIDITY_DIRTY == 0 {
            let cached = flags & VALIDITY_VALID != 0;
            debug_assert_eq!(
                cached,
                self.detailed_validity(element).flags.valid(),
                "stale cached constraint validity"
            );
            return cached;
        }
        if cfg!(debug_assertions) {
            let count = &self.changes.forms.validity_recomputations;
            count.set(count.get().wrapping_add(1));
        }
        let valid = self.detailed_validity(element).flags.valid();
        let next =
            (flags & !(VALIDITY_DIRTY | VALIDITY_VALID)) | if valid { VALIDITY_VALID } else { 0 };
        association.validity_flags.set(next);
        valid
    }

    /// Listed elements owned by `form`, in tree order, that are candidates for
    /// constraint validation and currently fail their constraints.
    pub fn form_invalid_controls(&self, form: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let elements = self.form_listed_elements(form);
        let mut invalid = Vec::new();
        for index in 0..elements.len() {
            if let Some(control) = elements.get(self.gc, index)
                && self.will_validate(control)
                && !self.validity_valid(control)
            {
                invalid.push(control);
            }
        }
        invalid
    }

    /// HTML's `validationMessage`, using Chrome's English wording when no
    /// custom validation message is active.
    pub fn validation_message(&self, element: NodeRef<'gc>) -> String {
        if !self.will_validate(element) || self.validity_valid(element) {
            return String::new();
        }
        let detail = self.detailed_validity(element);
        if detail.flags.custom_error {
            return self
                .custom_validity(element)
                .map_or_else(String::new, |msg| msg.to_str().into_owned());
        }
        if detail.flags.bad_input {
            return "Please enter a number.".to_owned();
        }
        if detail.flags.value_missing {
            return match self.input_kind(element) {
                Some(InputKind::Checkbox) => "Please check this box if you want to proceed.",
                Some(InputKind::Radio) => "Please select one of these options.",
                Some(InputKind::File) => "Please select a file.",
                None if self.is_select(element) => "Please select an item in the list.",
                _ => "Please fill out this field.",
            }
            .to_owned();
        }
        if detail.flags.type_mismatch {
            return match self.input_kind(element) {
                Some(InputKind::Email) => "Please enter an email address.",
                Some(InputKind::Url) => "Please enter a URL.",
                _ => "",
            }
            .to_owned();
        }
        if detail.flags.pattern_mismatch {
            return "Please match the requested format.".to_owned();
        }
        if let Some((max, len)) = detail.too_long {
            let unit = if max == 1 { "character" } else { "characters" };
            let current_unit = if len == 1 { "character" } else { "characters" };
            return format!(
                "Please shorten this text to {max} {unit} or less (you are currently using {len} {current_unit})."
            );
        }
        if let Some((min, len)) = detail.too_short {
            let unit = if min == 1 { "character" } else { "characters" };
            let current_unit = if len == 1 { "character" } else { "characters" };
            return format!(
                "Please lengthen this text to {min} {unit} or more (you are currently using {len} {current_unit})."
            );
        }
        if let Some(min) = detail.range_underflow {
            return format!(
                "Value must be greater than or equal to {}.",
                number_to_string(min)
            );
        }
        if let Some(max) = detail.range_overflow {
            return format!(
                "Value must be less than or equal to {}.",
                number_to_string(max)
            );
        }
        if let Some(nearest) = detail.step_nearest {
            return match nearest {
                (Some(low), Some(high)) => format!(
                    "Please enter a valid value. The two nearest valid values are {} and {}.",
                    number_to_string(low),
                    number_to_string(high)
                ),
                (Some(only), None) | (None, Some(only)) => format!(
                    "Please select a valid value. The nearest valid value is {}.",
                    number_to_string(only)
                ),
                (None, None) => "Please enter a valid value.".to_owned(),
            };
        }
        String::new()
    }

    fn detailed_validity(&self, element: NodeRef<'gc>) -> DetailedValidity {
        let mut detail = DetailedValidity::default();
        detail.flags.custom_error = self.custom_validity(element).is_some();

        if let Some(kind) = self.input_kind(element) {
            detail.flags.bad_input = self.input_bad_input(element, kind);
            detail.flags.value_missing = self.input_value_missing(element, kind);
            detail.flags.type_mismatch = self.input_type_mismatch(element, kind);
            detail.flags.pattern_mismatch = self.cached_pattern_mismatch(element);
            let numeric = self.numeric_validity(element);
            detail.flags.range_underflow = numeric.underflow.is_some();
            detail.flags.range_overflow = numeric.overflow.is_some();
            detail.flags.step_mismatch = numeric.step_mismatch;
            detail.range_underflow = numeric.underflow;
            detail.range_overflow = numeric.overflow;
            detail.step_nearest = numeric.step_nearest;
        } else if self.is_textarea(element) {
            detail.flags.value_missing = self
                .attribute_value_by_id(element, names::local::REQUIRED)
                .is_some()
                && !self.is_disabled_form_control(element)
                && !self.has_readonly(element)
                && self.textarea_value(element).to_str().is_empty();
        } else if self.is_select(element) {
            detail.flags.value_missing = self.select_value_missing(element);
        }

        let (too_long, too_short) = self.length_validity(element);
        detail.flags.too_long = too_long.is_some();
        detail.flags.too_short = too_short.is_some();
        detail.too_long = too_long;
        detail.too_short = too_short;
        detail
    }

    fn input_value_missing(&self, element: NodeRef<'gc>, kind: InputKind) -> bool {
        if kind == InputKind::Radio {
            return self.radio_value_missing(element);
        }
        if self
            .attribute_value_by_id(element, names::local::REQUIRED)
            .is_none()
        {
            return false;
        }
        match kind {
            InputKind::Checkbox => !self.checkedness(element),
            // File selection is not implemented yet, so a required file input is always empty.
            InputKind::File => true,
            _ if takes_readonly(kind) => {
                self.is_value_input_mutable(element)
                    && !self.input_bad_input(element, kind)
                    && self.input_value(element).to_str().is_empty()
            }
            _ => false,
        }
    }

    /// HTML's "suffering from bad input": an `<input type=number>` whose
    /// user-entered inner editor text is non-empty yet not a valid
    /// floating-point number (Blink's `NumberInputType::HasBadInput`).
    fn input_bad_input(&self, element: NodeRef<'gc>, kind: InputKind) -> bool {
        kind == InputKind::Number && self.input_has_non_empty_editing_value(element)
    }

    fn radio_value_missing(&self, element: NodeRef<'gc>) -> bool {
        if self.checkedness(element) {
            return false;
        }
        // HTML's radio button group exists only for a non-empty `name`.
        let has_name = self
            .attribute_value_by_id(element, names::NAME)
            .is_some_and(|name| !name.borrow().to_str().is_empty());
        if !has_name {
            return false;
        }
        let mut any_required = self
            .attribute_value_by_id(element, names::local::REQUIRED)
            .is_some();
        let mut any_checked = false;
        self.for_each_in_radio_group(element, |other| {
            if self.checkedness(other) {
                any_checked = true;
                return false;
            }
            if !any_required
                && self
                    .attribute_value_by_id(other, names::local::REQUIRED)
                    .is_some()
            {
                any_required = true;
            }
            true
        });
        any_required && !any_checked
    }

    fn select_value_missing(&self, select: NodeRef<'gc>) -> bool {
        if self
            .attribute_value_by_id(select, names::local::REQUIRED)
            .is_none()
        {
            return false;
        }
        let can_have_placeholder =
            !self.select_is_multiple(select) && self.select_display_size(select) == 1;
        let mut first_seen = false;
        let mut selected_count: u32 = 0;
        let mut selected_placeholder = false;
        self.for_each_option(select, |option| {
            let is_first = !first_seen;
            first_seen = true;
            if self.option_selectedness(option) {
                selected_count = selected_count.saturating_add(1);
                if is_first
                    && can_have_placeholder
                    && self
                        .parent(option)
                        .is_some_and(|parent| Gc::ptr_eq(parent, select))
                    && self.option_value(option).is_empty()
                {
                    selected_placeholder = true;
                }
                return selected_count < 2;
            }
            true
        });
        selected_count == 0 || (selected_count == 1 && selected_placeholder)
    }

    fn input_type_mismatch(&self, element: NodeRef<'gc>, kind: InputKind) -> bool {
        if !matches!(kind, InputKind::Email | InputKind::Url) {
            return false;
        }
        let value = self.input_value(element);
        let text = value.to_str();
        if text.is_empty() {
            return false;
        }
        match kind {
            InputKind::Email
                if self
                    .attribute_value_by_id(element, names::local::MULTIPLE)
                    .is_some() =>
            {
                text.split(',')
                    .any(|address| !is_valid_email_address(address))
            }
            InputKind::Email => !is_valid_email_address(&text),
            InputKind::Url => Url::parse(&text).is_err(),
            _ => false,
        }
    }

    fn supports_length_constraints(&self, element: NodeRef<'gc>) -> bool {
        self.is_textarea(element) || self.input_kind(element).is_some_and(supports_pattern_kind)
    }

    fn has_dirty_value(&self, element: NodeRef<'gc>) -> bool {
        if self.is_textarea(element) {
            self.textarea_value_is_dirty(element)
        } else {
            self.input_value_is_dirty(element)
        }
    }

    fn length_validity(&self, element: NodeRef<'gc>) -> LengthBounds {
        if !self.supports_length_constraints(element)
            || !self.has_dirty_value(element)
            || !self.last_change_was_user_edit(element)
        {
            return (None, None);
        }
        let len = u64::try_from(self.text_control_value(element).utf16_len()).unwrap_or(u64::MAX);
        if len == 0 {
            return (None, None);
        }
        let max = self
            .attribute_value_by_id(element, names::local::MAXLENGTH)
            .and_then(|value| parse_non_negative(&value.borrow().to_str()));
        let min = self
            .attribute_value_by_id(element, names::local::MINLENGTH)
            .and_then(|value| parse_non_negative(&value.borrow().to_str()));
        let too_long = max.filter(|limit| len > *limit).map(|limit| (limit, len));
        let too_short = min.filter(|limit| len < *limit).map(|limit| (limit, len));
        (too_long, too_short)
    }
}

/// `<input>` states to which HTML's `pattern`, `minlength`, and `maxlength`
/// constraints apply.
const fn supports_pattern_kind(kind: InputKind) -> bool {
    matches!(
        kind,
        InputKind::Text
            | InputKind::Search
            | InputKind::Url
            | InputKind::Tel
            | InputKind::Email
            | InputKind::Password
    )
}

/// HTML's "valid e-mail address" production (ASCII local part of `atext` and
/// `.`, `@`, and dot-separated 1..=63-byte ASCII alphanumeric/hyphen labels
/// that neither begin nor end with `-`).
fn is_valid_email_address(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty() || !local.bytes().all(is_email_local_byte) {
        return false;
    }
    domain.split('.').all(is_email_domain_label)
}

fn is_email_local_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'.' | b'!'
                | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'/'
                | b'='
                | b'?'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
                | b'-'
        )
}

fn is_email_domain_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
}
