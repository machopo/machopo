//! HTML's form owner of the listed elements
//! (https://html.spec.whatwg.org/#form-owner): Blink's `ListedElement`
//! and the list of them an `HTMLFormElement` keeps. A listed element's
//! owner is in its data, reset in the DOM's operations as each change
//! happens (Blink's `InsertedInto`, `RemovedFrom` and `ParseAttribute`): a
//! subtree inserted or removed, a `form` or `id` attribute changed. A
//! form's elements in tree order are found when asked and kept until an
//! owner changes (Blink's `listed_elements_` and
//! `listed_elements_are_dirty_`).
//!
//! Until a form is made, or a listed element given a `form` attribute, no
//! element can have an owner: a subtree inserted or removed reads one flag
//! (`FormState::seen`) and does nothing more. The same flag says whether a
//! fieldset or a radio button was made, for what they need of an
//! insertion.
//!
//! A form control is disabled by its `disabled` attribute, or by a
//! disabled fieldset ancestor (Blink's `ListedElement::IsActuallyDisabled`):
//! what its ancestors say is found once and kept in its data until a
//! subtree with it comes or goes, a fieldset's `disabled` or `<legend>`
//! children change (Blink's `ancestor_disabled_state_` and
//! `AncestorDisabledStateWasChanged`).
//!
//! A `<label>`'s labeled control, and a labelable element's `labels`, are
//! found at each ask (a walk of the element's tree; Blink's
//! `LabelsNodeList` keeps its place until the tree's version changes): the
//! DOM's operations keep nothing for them.

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, LocalExternal, Member};
use gfx::NodeId;

use crate::{
    Cx, DomString, HtmlCollection, InputKind, NameId, Node, NodeList, NodeRef, PARSER_INSERTED,
    QualifiedName, names, sites,
};

/// What an HTML element is to forms (`Cx::form_kind`, by its local name
/// from the names' table): a listed element (HTML's: a form's `elements`,
/// and the only ones machopo gives an owner; `<img>` is form-associated but
/// not listed), a labelable one, a form.
pub(crate) const LISTED: u8 = 1 << 0;
pub(crate) const LABELABLE: u8 = 1 << 1;
pub(crate) const FORM: u8 = 1 << 2;
pub(crate) const INPUT: u8 = 1 << 3;
pub(crate) const FIELDSET: u8 = 1 << 4;
/// An attribute's name's (the same table): a form element's state follows
/// the attribute (`form`, `type`, `checked`, `name`, `disabled`), or an
/// `<img>`'s image data (`src`, `srcset`, `sizes`, `crossorigin`,
/// `referrerpolicy`: `image`'s relevant mutations).
pub(crate) const CONTROL_ATTRIBUTE: u8 = 1 << 5;
/// A form control that a `disabled` attribute disables (HTML's `button`,
/// `fieldset`, `input`, `select`, `textarea`).
pub(crate) const DISABLABLE: u8 = 1 << 6;
pub(crate) const TEXTAREA: u8 = 1 << 7;

/// `FormState::seen`'s: a form was made, or a listed element given a `form`
/// attribute, or the parser associated one; a fieldset was made; an input
/// became a radio button. An input or a textarea was made: connected
/// subtrees are looked at for controls whose UA shadow tree is to be built
/// (`ua_shadow`; not a bit `form_inserted` reads).
const FORMS_SEEN: u32 = 1 << 0;
pub(crate) const FIELDSETS_SEEN: u32 = 1 << 1;
pub(crate) const RADIOS_SEEN: u32 = 1 << 2;
pub(crate) const CONTROLS_SEEN: u32 = 1 << 3;
/// A select was made: subtrees inserted and removed are looked at for
/// options (`select`).
pub(crate) const SELECTS_SEEN: u32 = 1 << 4;
/// A `<picture>` was made: what is inserted into and removed from one is
/// looked at for `<img>`s and `<source>`s (`image`, out of line in
/// `form_inserted` and `form_removed`).
pub(crate) const PICTURES_SEEN: u32 = 1 << 5;
/// An `<iframe>` was made: what is connected, removed and changed is
/// looked at for iframes (`frame`; the word insertion reads for
/// `CONTROLS_SEEN` already).
pub(crate) const IFRAMES_SEEN: u32 = 1 << 6;
/// A live range or a node iterator was made: inserting, removing and
/// changing data look at their document's (`range`, `traversal`).
pub(crate) const LIVE_SEEN: u32 = 1 << 7;
/// A script element was made that may run as it is inserted (not
/// parser-inserted, not already started: script made it, or the parser
/// left one unprepared): what is connected is looked at for script
/// elements, what is inserted into a connected one too (`script`; the
/// word insertion reads for `IFRAMES_SEEN` already, one test for both).
/// The parser's scripts don't set it.
pub(crate) const SCRIPTS_SEEN: u32 = 1 << 8;
/// A `<link>` was given a `rel` with `modulepreload`: what is connected,
/// and its attributes changed while connected, are looked at for such
/// links (`script`; the word the iframes' checks read, one test for all).
pub(crate) const PRELOADS_SEEN: u32 = 1 << 9;
/// A `<base>` was made: what is connected, removed and changed is looked
/// at for them (`base`; the word the iframes' checks read).
pub(crate) const BASES_SEEN: u32 = 1 << 10;
/// An HTML `embed`, `form`, `iframe`, `img` or `object` was given a
/// `name`: what is connected and removed is looked at for their names
/// (`ids`' tables for the window's named access).
pub(crate) const NAMES_SEEN: u32 = 1 << 11;
/// An element was given an `autofocus` attribute: what is connected is
/// looked at for it (`frame`'s connection steps; the word they read).
pub(crate) const AUTOFOCUS_SEEN: u32 = 1 << 12;
/// An element was given an `http-equiv` attribute: what is connected, and
/// its attributes changed while connected, are looked at for a
/// `<meta http-equiv="content-language">` (`language`; few pages have one,
/// most a `<meta>`).
pub(crate) const PRAGMAS_SEEN: u32 = 1 << 13;
/// An element was given a `dir` attribute, or a `<bdi>` was made: what is
/// inserted, removed and changed is looked at for directionality
/// (`directionality`); until then every element's is `ltr`.
pub(crate) const DIRS_SEEN: u32 = 1 << 14;
/// An element was given a `contenteditable` attribute: until then every HTML
/// element's editability is `Inherit` and no node is editable (`editing`).
pub(crate) const EDITING_SEEN: u32 = 1 << 15;
/// An element was given a `link` or `alink` attribute: until then every
/// document's text link colors are the defaults (`TextLinkColors::DEFAULT`).
pub(crate) const LINK_COLORS_SEEN: u32 = 1 << 16;
/// A `<datalist>` was made: subtrees inserted and removed invalidate listed
/// descendants' cached constraint validity (elements inside `<datalist>` are
/// barred from constraint validation).
pub(crate) const DATALISTS_SEEN: u32 = 1 << 17;
/// An `<input>` was given a `pattern` attribute: inserted subtrees and value
/// mutations enqueue non-empty candidates for deferred regexp evaluation.
pub(crate) const PATTERNS_SEEN: u32 = 1 << 18;
/// An element was given an `inert` attribute: until then no element carries
/// the HTML `inert` attribute.
pub(crate) const INERT_SEEN: u32 = 1 << 19;
/// An element has entered a document's top layer (modal `<dialog>` or popover):
/// until then no element is in the top layer, modal, or popover-open.
pub(crate) const TOP_LAYER_SEEN: u32 = 1 << 20;
/// An element was given a non-empty `nonce` attribute: what is connected to
/// a document with a policy from its response is looked at for one to hide,
/// and what is cloned for a nonce to copy (`csp`).
pub(crate) const NONCES_SEEN: u32 = 1 << 21;
/// A `style` attribute was refused by its document's policies: what is
/// cloned, and parsed for its declarations, is looked at for the refusal
/// (`csp`).
pub(crate) const STYLE_ATTRIBUTES_BLOCKED_SEEN: u32 = 1 << 22;
/// A listed element was given a `form` attribute: until then
/// `inserted_connected` skips `form` attribute bloom checks.
pub(crate) const FORM_ATTR_SEEN: u32 = 1 << 23;
/// An `<audio>` was made: what is inserted into and removed from one is
/// looked at for `<source>`s and `<track>`s, and what is taken out of a
/// document for media elements (`media`).
pub(crate) const MEDIA_SEEN: u32 = 1 << 24;
/// A document's style has a `:has()`: what is inserted, removed and changed
/// is looked at for what its argument asks (`has_arguments`).
pub(crate) const HAS_ARGUMENTS_SEEN: u32 = 1 << 25;
/// A listener was added that a `<style>`'s `load` may reach: one at a
/// `<style>`, or a capturing one at any node (Blink's
/// `kLoadListenerAtCapturePhaseOrAtStyleElement`). Most pages have none,
/// and may put in thousands of `<style>`s.
pub(crate) const STYLE_LOAD_LISTENERS_SEEN: u32 = 1 << 26;
/// A `<details>` had an `open` attribute: what is inserted is looked at for
/// open ones whose name group has another (`details`).
pub(crate) const OPEN_DETAILS_SEEN: u32 = 1 << 27;

/// Bits in `FormState::seen` that require walking inserted/removed subtrees
/// for form ownership, fieldset disabled state, datalist ancestry, radio
/// groups, select options, or pending `pattern` checks.
const FORM_SUBTREE_SEEN: u32 =
    FORMS_SEEN | FIELDSETS_SEEN | RADIOS_SEEN | SELECTS_SEEN | DATALISTS_SEEN | PATTERNS_SEEN;

/// `FormAssociation::ancestor_disabled`'s.
const UNKNOWN: u8 = 0;
const ENABLED: u8 = 1;
const DISABLED: u8 = 2;

thread_local! {
    /// Walks finding a form's elements, for the tests.
    static FORM_WALKS: Cell<u64> = const { Cell::new(0) };
    /// Walks finding whether a fieldset ancestor disables a form control.
    static DISABLED_WALKS: Cell<u64> = const { Cell::new(0) };
}

/// How many walks the thread made finding a form's elements (tests: a
/// form keeps them until an owner changes).
#[doc(hidden)]
pub fn form_walks() -> u64 {
    FORM_WALKS.get()
}

/// How many walks the thread made finding whether a fieldset ancestor
/// disables a form control (tests: what it found is kept until the tree or
/// a fieldset changes).
#[doc(hidden)]
pub fn disabled_walks() -> u64 {
    DISABLED_WALKS.get()
}

/// Where a form's planned navigation lands (`FormAssociation::planned_navigation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedFormTarget {
    /// An existing local document stored in `planned_target_document`.
    Document,
    /// An existing remote window stored in `planned_target_remote`.
    Remote,
    /// A new window opened when the planned navigation task executes (so a
    /// superseded submission never spawns an extra popup tab).
    NewWindow {
        name: String,
        noopener: bool,
        user_gesture: bool,
        base_url: Option<String>,
    },
}

/// Serialized entity body for an HTTP(S) `<form method="post">` submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormPostData {
    pub content_type: String,
    pub body: crate::BodyData,
}

/// Payload queued by HTML's "plan to navigate" for a `<form>` element
/// (Blink's `ScheduledFormSubmission`). GC-managed frame references live as
/// direct `Member<...>` fields on `FormAssociation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFormNavigation {
    pub url: String,
    pub replace: bool,
    pub referrer_policy: crate::ReferrerPolicy,
    pub noreferrer: bool,
    pub post_data: Option<FormPostData>,
    pub target: PlannedFormTarget,
}

/// A listed element's, a labelable element's or a form's (its data's
/// `form`, made at the first).
#[derive(GcObject)]
pub struct FormAssociation {
    /// A listed element's form owner.
    owner: Member<Node>,
    /// A form's listed elements whose owner it is, in tree order, as last
    /// found; none until asked for again (an owner changed).
    elements: Member<HeapVector<Node>>,
    /// A form's: an element out of its subtree may have it as owner (the
    /// parser associated one, or a `form` attribute names it; Blink's
    /// `has_elements_associated_by_parser_` and
    /// `has_elements_associated_by_form_attribute_`): its elements are
    /// looked for in its whole tree, and those left out when it is removed
    /// are reset. Never unset.
    outside: Cell<bool>,
    /// A form's or a fieldset's `elements`, a select's or a datalist's
    /// `options`, the same each time.
    pub(crate) collection: Member<HtmlCollection>,
    /// A select's `selectedOptions`, the same each time.
    pub(crate) selected_options: Member<HtmlCollection>,
    /// A form's `relList` or an output's `htmlFor`, the same each time.
    pub(crate) token_list: Member<crate::DomTokenList>,
    /// A labelable element's `labels`, the same each time.
    labels: Member<NodeList>,
    /// A `<textarea>`'s value and selection (`text_control`), made with
    /// the element.
    pub(crate) textarea: Member<crate::TextArea>,
    /// An `<output>`'s default value override (`select`), made with the
    /// element.
    pub(crate) output: Member<crate::Output>,
    /// A form control's: whether a fieldset ancestor disables it, if known
    /// (`UNKNOWN`, `ENABLED`, `DISABLED`).
    ancestor_disabled: Cell<u8>,
    /// A form's: HTML's locked for reset, while `reset()` resets it.
    locked_for_reset: Cell<bool>,
    /// A form's: HTML's constructing entry list flag (prevents re-entrant
    /// `new FormData(form)` or form submission inside a `formdata` listener).
    constructing_entry_list: Cell<bool>,
    /// A form's: HTML's firing submission events flag (prevents re-entrant
    /// non-`submit()` form submission while a `submit` event is firing).
    firing_submission_events: Cell<bool>,
    /// Monotonic counter identifying the active planned navigation task for
    /// this `<form>`; incremented whenever a new submission supersedes an old
    /// one so stale `ElementTaskKind::FormNavigation` tasks are skipped.
    planned_navigation_generation: Cell<u64>,
    /// Snapshot of the target local document's `stop_generation` when
    /// `planned_navigation` was queued; mismatch cancels the submission.
    planned_target_stop_generation: Cell<u64>,
    /// Non-GC payload of this `<form>`'s pending planned navigation (`Cell`,
    /// zero heap allocation when `None`).
    planned_navigation: LocalExternal<Cell<Option<Box<PlannedFormNavigation>>>>,
    /// Source document that initiated `planned_navigation`.
    planned_source_document: Member<Node>,
    /// Target local document for `PlannedFormTarget::Document`.
    planned_target_document: Member<Node>,
    /// Target remote window for `PlannedFormTarget::Remote`.
    planned_target_remote: Member<crate::RemoteWindow>,
    /// A select's: its popup is open (`select`; Blink's
    /// `popup_is_visible_`).
    pub(crate) popup_open: Cell<bool>,
    /// A list box's state between the user's events, made at the first
    /// (`select`).
    pub(crate) list_box: Member<crate::ListBox>,
    /// A form's default button (`form_state`), kept as its submit buttons
    /// change.
    default_button: Member<Node>,
    /// A form's past names map, made at its first entry.
    past_names: Member<PastNames>,
    /// A form element's `validity` object (`validity`), made on first access.
    pub(crate) validity: Member<crate::ValidityState>,
    /// Cached compiled `<input pattern>` regexp owned by the script engine
    /// (`validity`), allocated lazily when a valid pattern is compiled.
    pub(crate) compiled_pattern: Member<crate::CompiledPattern>,
    /// Custom validation message from `setCustomValidity()`; `None` when empty.
    pub(crate) custom_validity: LocalExternal<Cell<Option<DomString>>>,
    /// Bitmask of lazy constraint validation state (`validity`).
    pub(crate) validity_flags: Cell<u8>,
}

/// A form's past names map (HTML's): the names `form[name]` found one
/// element by, and the element (by id, weak: an element that stops being
/// the form's leaves the map as its owner changes).
#[derive(GcObject)]
pub struct PastNames {
    entries: LocalExternal<Cell<PastNameEntries>>,
}

/// The past names map's entries: each name and its element's id.
type PastNameEntries = Vec<(DomString, NodeId)>;

/// A `RadioNodeList`'s: the elements of a form's `elements` whose `id` or
/// `name` is its name, live.
#[derive(GcObject)]
pub struct RadioList {
    form: Member<Node>,
    name: LocalExternal<DomString>,
}

/// What `form[name]` and `elements.namedItem(name)` find: one element, or
/// a list of several.
#[derive(Clone, Copy)]
pub enum FormItem<'gc> {
    Element(NodeRef<'gc>),
    List(Gc<'gc, NodeList>),
}

/// What the DOM keeps for forms.
#[derive(Default)]
pub(crate) struct FormState {
    /// What has been seen (`FORMS_SEEN`, `FIELDSETS_SEEN`, `RADIOS_SEEN`):
    /// from then on, subtrees inserted and removed are looked at for it.
    /// Never unset.
    pub(crate) seen: Cell<u32>,
    /// Connected listed elements with a `form` attribute (by id, weak): reset
    /// when an id may name another form, as a connected subtree comes or
    /// goes or an id changes (Blink's `IdTargetObserver` finds those an id
    /// names; few pages have any, and these are few).
    attributed: Cell<Vec<NodeId>>,
    /// Fast mirror of `!attributed.is_empty()` for O(1) checks on connected
    /// tree mutations without moving the vector out of its `Cell`.
    pub(crate) has_connected_attributed: Cell<bool>,
    /// The controls connected since the last style update whose UA shadow
    /// tree is to be built then (`ua_shadow`, by id, weak): a set, as
    /// Blink's, so that scheduling one is a step, not a look at each
    /// scheduled before (a page inserting a list of checkboxes).
    pub(crate) scheduled: Cell<crate::NodeIdHashSet>,
    /// Whether a "replace all" is replacing a node's children: a select's
    /// options' steps wait for its end (`select`).
    pub(crate) replacing: Cell<bool>,
    /// What the selects asked of their popups since the host last took
    /// them (`take_popup_requests`), in order.
    pub(crate) popup_requests: Cell<Vec<crate::PopupRequest>>,
    /// How many times this `Dom` recomputed a form element's cached aggregate
    /// constraint validity after being dirty (incremented in debug builds).
    pub(crate) validity_recomputations: Cell<u64>,
    /// How many times this `Dom` compiled an `<input pattern>` regular
    /// expression (valid or invalid; incremented in debug builds).
    pub(crate) pattern_compiles: Cell<u64>,
    /// `<input pattern>` elements (by weak `NodeId`) that may need regexp
    /// evaluation before selector matching or style recalculation.
    pub(crate) pending_patterns: Cell<crate::NodeIdHashSet>,
    /// Fast mirror of `!pending_patterns.is_empty()` for O(1) checks on
    /// selector API fast paths without moving the hash set out of its `Cell`.
    pub(crate) has_pending_patterns: Cell<bool>,
}

/// Inline form-insertion state folded into `inserted_connected`'s single
/// subtree walk whenever no connected element currently holds a `form`
/// attribute (`!has_connected_attributed`). Handles all [`FORM_SUBTREE_SEEN`]
/// features without a second tree walk.
pub(crate) struct InlineFormInsert<'gc> {
    forms: bool,
    fieldsets: bool,
    radios: bool,
    selects: bool,
    datalists: bool,
    patterns: bool,
    form_attr_bloom: u32,
    above: Option<Option<NodeRef<'gc>>>,
    form_inside: bool,
    has_listed: bool,
    radio: bool,
    option: bool,
    checked_radios: Vec<NodeRef<'gc>>,
}

impl<'gc> InlineFormInsert<'gc> {
    #[inline]
    pub(crate) fn visit(&mut self, cx: &Cx<'_, 'gc>, parent: NodeRef<'gc>, at: NodeRef<'gc>) {
        let kind = cx.form_kind(at);
        if kind & (LISTED | FORM) == 0 {
            if self.selects && cx.is_option(at) {
                self.option = true;
            }
            return;
        }
        if kind & LISTED == 0 {
            self.form_inside = true;
            return;
        }
        self.has_listed = true;
        let association = cx.association(at);
        if let Some(association) = association {
            if self.fieldsets {
                association.ancestor_disabled.set(UNKNOWN);
            }
            if self.fieldsets || self.datalists {
                let flags = association.validity_flags.get();
                if flags & crate::validity::VALIDITY_DIRTY == 0 {
                    association
                        .validity_flags
                        .set(flags | crate::validity::VALIDITY_DIRTY);
                }
            }
        }
        if self.patterns && kind & INPUT != 0 {
            cx.note_pending_pattern_slow(at);
        }
        let has_form_attr = self.form_attr_bloom != 0
            && at.bloom.get() & self.form_attr_bloom == self.form_attr_bloom
            && cx.attribute_value_by_id(at, names::local::FORM).is_some();
        if has_form_attr {
            // Defer owner resolution to `reset_attributed()` in `finish()`,
            // once all `id_added` updates for this subtree have completed.
            cx.note_connected_attributed(at);
        } else if self.forms {
            if !cx.flag(at, PARSER_INSERTED) {
                let owner = if self.form_inside {
                    cx.ancestor_form(at)
                } else {
                    *self.above.get_or_insert_with(|| {
                        if cx.is_form(parent) {
                            Some(parent)
                        } else {
                            cx.ancestor_form(parent)
                        }
                    })
                };
                if owner.is_some() || association.is_some_and(|a| a.owner.get(cx.gc).is_some()) {
                    cx.set_form_owner(at, owner);
                }
            } else if let Some(form) = association.and_then(|a| a.owner.get(cx.gc)) {
                cx.form_elements_changed(form);
                cx.notify_validity_target(form);
                if cx.is_submit_button(at) {
                    cx.default_button_changed(form);
                }
            }
        }
        if self.radios
            && kind & INPUT != 0
            && let Some(checked) = cx.radio_input_state(at)
        {
            self.radio = true;
            if checked {
                self.checked_radios.push(at);
            }
        }
    }

    pub(crate) fn finish(
        self,
        cx: &Cx<'_, 'gc>,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
    ) {
        if cx.has_seen(PICTURES_SEEN) {
            cx.picture_children_changed(parent, node, next);
        }
        if cx.has_seen(MEDIA_SEEN) {
            cx.media_children_changed(parent, node, next, true);
        }
        if self.fieldsets {
            cx.fieldset_children_changed(parent, node);
            if self.has_listed {
                cx.notify_ancestor_fieldsets_validity(parent);
            }
        }
        if self.option {
            cx.options_inserted(parent, node);
        }
        if self.selects
            && let Some(ancestor_option) = cx.nearest_option_ancestor(parent)
            && cx.has_text(node)
        {
            cx.option_shown_changed(ancestor_option);
        }
        // If a newly connected node carried a `form` attribute (in the root
        // tree or a nested shadow tree), resolve its owner now that all IDs in
        // `node` are registered.
        if self.forms && cx.has_connected_attributed() {
            cx.reset_attributed();
        }
        for radio in self.checked_radios {
            cx.uncheck_radio_group(radio);
        }
        if self.radio {
            cx.radio_groups_changed(node);
            cx.mark_all_radios_validity_dirty(node);
        }
    }
}

/// Inline form-removal state folded into `removed_connected`'s single subtree
/// walk under the same conditions as [`InlineFormInsert`].
pub(crate) struct InlineFormRemove<'gc> {
    forms: bool,
    fieldsets: bool,
    radios: bool,
    selects: bool,
    datalists: bool,
    has_listed: bool,
    radio: bool,
    option: bool,
    outside_forms: Vec<NodeRef<'gc>>,
}

impl<'gc> InlineFormRemove<'gc> {
    #[inline]
    pub(crate) fn visit(&mut self, cx: &Cx<'_, 'gc>, node: NodeRef<'gc>, at: NodeRef<'gc>) {
        let kind = cx.form_kind(at);
        if kind & (LISTED | FORM) == 0 {
            if self.selects && cx.is_option(at) {
                self.option = true;
            }
            return;
        }
        if kind & LISTED != 0 {
            self.has_listed = true;
            if self.radios && kind & INPUT != 0 && cx.radio_input_state(at).is_some() {
                self.radio = true;
            }
            if let Some(association) = cx.association(at) {
                if self.fieldsets {
                    association.ancestor_disabled.set(UNKNOWN);
                }
                if self.fieldsets || self.datalists {
                    let flags = association.validity_flags.get();
                    if flags & crate::validity::VALIDITY_DIRTY == 0 {
                        association
                            .validity_flags
                            .set(flags | crate::validity::VALIDITY_DIRTY);
                    }
                }
                if self.forms
                    && association
                        .owner
                        .get(cx.gc)
                        .is_some_and(|owner| !cx.is_within(owner, node))
                {
                    cx.reset_form_owner(at);
                }
            }
        } else if self.forms
            && cx
                .association(at)
                .is_some_and(|association| association.outside.get())
        {
            self.outside_forms.push(at);
        }
    }

    pub(crate) fn finish(
        self,
        cx: &Cx<'_, 'gc>,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
    ) {
        if cx.has_seen(PICTURES_SEEN) {
            cx.picture_children_changed(parent, node, next);
        }
        if cx.has_seen(MEDIA_SEEN) {
            cx.media_children_changed(parent, node, next, false);
        }
        if self.fieldsets && self.has_listed {
            cx.notify_ancestor_fieldsets_validity(parent);
        }
        if self.option {
            cx.options_removed(parent, node);
        }
        if self.selects
            && let Some(ancestor_option) = cx.nearest_option_ancestor(parent)
            && cx.has_text(node)
        {
            cx.option_shown_changed(ancestor_option);
        }
        if self.radio {
            cx.radio_groups_changed(parent);
            cx.mark_all_radios_validity_dirty(parent);
            cx.mark_all_radios_validity_dirty(node);
        }
        if !self.outside_forms.is_empty() {
            let mut left = Vec::new();
            cx.for_each_inclusive_descendant(cx.root_node(parent, false), |at| {
                if cx.is_listed(at)
                    && let Some(owner) = cx.form_owner(at)
                    && self
                        .outside_forms
                        .iter()
                        .any(|form| Gc::ptr_eq(*form, owner))
                {
                    left.push(at);
                }
            });
            for element in left {
                cx.reset_form_owner(element);
            }
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// What `node` is to forms (`LISTED`, `LABELABLE`, `FORM`): an HTML
    /// element's of a fixed name, by its local name; 0 for others.
    #[inline]
    pub(crate) fn form_kind(&self, node: NodeRef<'gc>) -> u8 {
        // A node that isn't an element has no namespace: 0 too.
        let name = node.qualified_name().ids();
        if name.namespace != names::HTML_NAMESPACE {
            return 0;
        }
        names::form_kind(name.local)
    }

    /// Whether `element` is listed (HTML's listed elements: `button`,
    /// `fieldset`, `input`, `object`, `output`, `select`, `textarea`).
    pub fn is_listed(&self, element: NodeRef<'gc>) -> bool {
        self.form_kind(element) & LISTED != 0
    }

    /// Whether `element` is labelable (HTML's: `button`, `input` but a
    /// hidden one, `meter`, `output`, `progress`, `select`, `textarea`).
    pub fn is_labelable(&self, element: NodeRef<'gc>) -> bool {
        self.form_kind(element) & LABELABLE != 0
            && self.input_kind(element) != Some(InputKind::Hidden)
    }

    fn is_form(&self, node: NodeRef<'gc>) -> bool {
        self.form_kind(node) & FORM != 0
    }

    pub(crate) fn see(&self, seen: u32) {
        let state = &self.changes.forms.seen;
        state.set(state.get() | seen);
    }

    pub(crate) fn has_seen(&self, seen: u32) -> bool {
        self.changes.forms.seen.get() & seen != 0
    }

    /// An `<input>` in the Image Button state: not in its form's
    /// `elements`.
    fn is_image_button(&self, element: NodeRef<'gc>) -> bool {
        self.input_kind(element) == Some(InputKind::Image)
    }

    pub(crate) fn association(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, FormAssociation>> {
        self.existing_element_data(element)?.form.get(self.gc)
    }

    pub(crate) fn association_or_new(&self, element: NodeRef<'gc>) -> Gc<'gc, FormAssociation> {
        let data = self.element_data(element);
        if let Some(association) = data.form.get(self.gc) {
            return association;
        }
        let association = self.gc.alloc_beside(
            element,
            &sites::OTHER,
            FormAssociationInit {
                owner: None,
                elements: None,
                outside: Cell::new(false),
                collection: None,
                selected_options: None,
                token_list: None,
                labels: None,
                textarea: None,
                output: None,
                ancestor_disabled: Cell::new(UNKNOWN),
                popup_open: Cell::new(false),
                list_box: None,
                locked_for_reset: Cell::new(false),
                constructing_entry_list: Cell::new(false),
                firing_submission_events: Cell::new(false),
                planned_navigation_generation: Cell::new(0),
                planned_target_stop_generation: Cell::new(0),
                planned_navigation: LocalExternal::new(Cell::new(None)),
                planned_source_document: None,
                planned_target_document: None,
                planned_target_remote: None,
                default_button: None,
                past_names: None,
                validity: None,
                compiled_pattern: None,
                custom_validity: LocalExternal::new(Cell::new(None)),
                validity_flags: Cell::new(crate::validity::VALIDITY_DIRTY),
            },
        );
        data.form.set(self.gc, Some(association));
        association
    }

    /// A form, a fieldset, an input, a textarea, a select, an output or
    /// another listed or disablable element was made
    /// (`create_element_named`, with what it is to forms, `kind`): from a
    /// form, a fieldset or a select on, subtrees inserted and removed are
    /// looked at; an input has its type, a textarea and an output their
    /// state.
    #[cold]
    #[inline(never)]
    pub(crate) fn form_element_made(&self, element: NodeRef<'gc>, kind: u8) {
        if kind & FORM != 0 {
            self.see(FORMS_SEEN);
        }
        if kind & FIELDSET != 0 {
            self.see(FIELDSETS_SEEN);
        }
        if kind & INPUT != 0 {
            self.see(CONTROLS_SEEN);
            self.input_made(element);
        }
        if kind & TEXTAREA != 0 {
            self.see(CONTROLS_SEEN);
            self.textarea_made(element);
        }
        if self.is_select(element) {
            self.select_made();
        } else if self.is_html_named(element, names::local::PICTURE) {
            self.see(PICTURES_SEEN);
        } else if self.is_media(element) {
            self.see(MEDIA_SEEN);
            self.see(CONTROLS_SEEN);
        } else if self.is_html_named(element, names::local::DATALIST) {
            self.see(DATALISTS_SEEN);
        } else if self.qualified_name(element) == Some(QualifiedName::html(names::local::OUTPUT)) {
            self.output_made(element);
        }
    }

    /// `element`'s form owner (a listed element's); none for others.
    pub fn form_owner(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.association(element)?.owner.get(self.gc)
    }

    /// `element`'s owner is `form` now: the forms' elements found again
    /// when next asked for; the old one's past names forget it.
    fn set_form_owner(&self, element: NodeRef<'gc>, form: Option<NodeRef<'gc>>) {
        let old = self.form_owner(element);
        let same = match (old, form) {
            (Some(old), Some(form)) => Gc::ptr_eq(old, form),
            (old, form) => old.is_none() && form.is_none(),
        };
        if same {
            return;
        }
        if let Some(old) = old {
            self.form_elements_changed(old);
            self.forget_past_names(old, element);
            self.notify_validity_target(old);
        }
        match form {
            Some(form) => {
                self.form_elements_changed(form);
                self.association_or_new(element)
                    .owner
                    .set(self.gc, Some(form));
                self.notify_validity_target(form);
            }
            None => {
                if let Some(association) = self.association(element) {
                    association.owner.set(self.gc, None);
                }
            }
        }
        // HTML's: a checked radio button whose owner changed unchecks its
        // new group.
        self.uncheck_radio_group(element);
        if self.input_kind(element) == Some(InputKind::Radio) {
            self.radio_groups_changed(element);
            self.mark_all_radios_validity_dirty(element);
            if let Some(old_form) = old
                && !Gc::ptr_eq(
                    self.root_node(old_form, false),
                    self.root_node(element, false),
                )
            {
                self.mark_all_radios_validity_dirty(old_form);
            }
        }
        if self.is_submit_button(element) {
            for form in [old, form].into_iter().flatten() {
                self.default_button_changed(form);
            }
        }
    }

    /// `form`'s default button, as last found.
    pub fn default_button(&self, form: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.association(form)?.default_button.get(self.gc)
    }

    pub(crate) fn set_default_button(&self, form: NodeRef<'gc>, button: Option<NodeRef<'gc>>) {
        self.association_or_new(form)
            .default_button
            .set(self.gc, button);
    }

    /// `form`'s elements are found again when next asked for.
    fn form_elements_changed(&self, form: NodeRef<'gc>) {
        if let Some(association) = self.association(form) {
            association.elements.set(self.gc, None);
        }
    }

    /// HTML's "reset the form owner" of a listed `element`: its parser
    /// inserted flag unset; its owner the form its `form` attribute names,
    /// if it has one and is connected, else its nearest ancestor form.
    fn reset_form_owner(&self, element: NodeRef<'gc>) {
        self.reset_form_owner_under(element, || self.ancestor_form(element));
    }

    /// `reset_form_owner` of an `element` whose nearest ancestor form is
    /// `ancestor`'s: what the caller has found already for a subtree's
    /// elements, asked for only if no `form` attribute counts.
    fn reset_form_owner_under(
        &self,
        element: NodeRef<'gc>,
        ancestor: impl FnOnce() -> Option<NodeRef<'gc>>,
    ) {
        self.set_flag(element, PARSER_INSERTED, false);
        let form = match self.form_attribute_target(element) {
            Some(named) => named,
            None => ancestor(),
        };
        self.set_form_owner(element, form);
    }

    /// The form `element`'s `form` attribute names, where it counts (it has
    /// one, and is connected): the first element in its tree with the id,
    /// if a form (`Some(None)` if not).
    fn form_attribute_target(&self, element: NodeRef<'gc>) -> Option<Option<NodeRef<'gc>>> {
        if !self.changes.forms.has_connected_attributed.get() || !self.is_connected(element) {
            return None;
        }
        let id = self
            .attribute_value_by_id(element, names::local::FORM)?
            .to_owned();
        let root = self.root_node(element, false);
        let form = self
            .element_by_id(root, &id.to_str())
            .filter(|found| self.is_form(*found));
        if let Some(form) = form {
            self.association_or_new(form).outside.set(true);
        }
        Some(form)
    }

    /// The nearest form among `element`'s ancestors (in its tree: not
    /// through a shadow root to its host).
    fn ancestor_form(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let mut at = self.parent(element);
        while let Some(node) = at {
            if self.is_form(node) {
                return Some(node);
            }
            at = self.parent(node);
        }
        None
    }

    /// Whether `node` is `root` or one of its descendants.
    fn is_within(&self, node: NodeRef<'gc>, root: NodeRef<'gc>) -> bool {
        let mut at = Some(node);
        while let Some(current) = at {
            if Gc::ptr_eq(current, root) {
                return true;
            }
            at = self.parent(current);
        }
        false
    }

    /// The parser associated `element`, made while its form element
    /// pointer was `form`, with that form (HTML's "create an element for a
    /// token"): its parser inserted flag set, so that its insertion keeps
    /// the owner. Only a listed element: `<img>` has no owner here.
    pub fn set_parser_form_owner(&self, element: NodeRef<'gc>, form: NodeRef<'gc>) {
        if !self.is_listed(element) || !self.is_form(form) {
            return;
        }
        self.see(FORMS_SEEN);
        self.association_or_new(form).outside.set(true);
        self.set_form_owner(element, Some(form));
        self.set_flag(element, PARSER_INSERTED, true);
    }

    /// Begins inline form-insertion tracking for `inserted_connected` whenever
    /// no connected element currently has a `form` attribute. Returns `Some`
    /// when the caller handles form insertion inline (and skips
    /// `form_inserted`).
    #[inline]
    pub(crate) fn begin_inline_form_insert(&self) -> Option<InlineFormInsert<'gc>> {
        let seen = self.changes.forms.seen.get();
        let form_flags = seen & FORM_SUBTREE_SEEN;
        if form_flags == 0 || self.changes.forms.has_connected_attributed.get() {
            return None;
        }
        let form_attr_bloom = if seen & FORM_ATTR_SEEN != 0 {
            crate::bloom::attribute_bloom(names::local::FORM)
        } else {
            0
        };
        Some(InlineFormInsert {
            forms: form_flags & FORMS_SEEN != 0,
            fieldsets: form_flags & FIELDSETS_SEEN != 0,
            radios: form_flags & RADIOS_SEEN != 0,
            selects: form_flags & SELECTS_SEEN != 0,
            datalists: form_flags & DATALISTS_SEEN != 0,
            patterns: form_flags & PATTERNS_SEEN != 0,
            form_attr_bloom,
            above: None,
            form_inside: false,
            has_listed: false,
            radio: false,
            option: false,
            checked_radios: Vec::new(),
        })
    }

    /// Begins inline form-removal tracking for `removed_connected` under the
    /// same conditions as [`Self::begin_inline_form_insert`].
    #[inline]
    pub(crate) fn begin_inline_form_remove(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
    ) -> Option<InlineFormRemove<'gc>> {
        let seen = self.changes.forms.seen.get();
        let form_flags = seen & FORM_SUBTREE_SEEN;
        if form_flags == 0 || self.changes.forms.has_connected_attributed.get() {
            return None;
        }
        let fieldsets = form_flags & FIELDSETS_SEEN != 0;
        if fieldsets {
            self.fieldset_children_changed(parent, node);
        }
        Some(InlineFormRemove {
            forms: form_flags & FORMS_SEEN != 0,
            fieldsets,
            radios: form_flags & RADIOS_SEEN != 0,
            selects: form_flags & SELECTS_SEEN != 0,
            datalists: form_flags & DATALISTS_SEEN != 0,
            has_listed: false,
            radio: false,
            option: false,
            outside_forms: Vec::new(),
        })
    }

    /// `node` was inserted into `parent` (`link`): HTML's insertion steps
    /// of the listed elements among its inclusive descendants (Blink's
    /// `ListedElement::InsertedInto`). Nothing until a form, a fieldset or
    /// a radio button is seen.
    #[inline]
    pub(crate) fn form_inserted(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
    ) {
        if self.changes.forms.seen.get() & (FORM_SUBTREE_SEEN | PICTURES_SEEN | MEDIA_SEEN) != 0 {
            self.form_subtree_inserted(parent, node, next);
        }
    }

    /// `form_inserted`'s, out of line: a `<picture>`'s relevant mutations
    /// and a media element's `<source>`s too, from the first of them.
    #[inline(never)]
    fn form_subtree_inserted(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
    ) {
        if self.has_seen(PICTURES_SEEN) {
            self.picture_children_changed(parent, node, next);
        }
        if self.has_seen(MEDIA_SEEN) {
            self.media_children_changed(parent, node, next, true);
        }
        if self.changes.forms.seen.get() & FORM_SUBTREE_SEEN == 0 {
            return;
        }
        let (forms, fieldsets, radios, selects, datalists, patterns) = (
            self.has_seen(FORMS_SEEN),
            self.has_seen(FIELDSETS_SEEN),
            self.has_seen(RADIOS_SEEN),
            self.has_seen(SELECTS_SEEN),
            self.has_seen(DATALISTS_SEEN),
            self.has_seen(PATTERNS_SEEN),
        );
        let connected = self.is_connected(node);
        // The one walk of the subtree finds what the steps after it would
        // each walk it for.
        let (mut radio, mut option, mut has_listed) = (false, false, false);
        // The nearest form at or above `parent`, found once: the nearest
        // ancestor form of each of the subtree's elements, until the walk
        // has passed a form in the subtree (in tree order, an element's
        // ancestors are before it).
        let mut above = None;
        let mut form_inside = false;
        self.for_each_inclusive_descendant(node, |at| {
            let kind = self.form_kind(at);
            if kind & LISTED == 0 {
                form_inside |= kind & FORM != 0;
                option |= selects && self.is_option(at);
                return;
            }
            has_listed = true;
            if fieldsets || datalists {
                self.invalidate_subtree_form_cache(at, fieldsets);
            }
            if patterns && connected && kind & INPUT != 0 {
                self.note_pending_pattern_slow(at);
            }
            // HTML's: the parser's association stands, the flag set until
            // a reset (its removal out of its owner's tree, a `form`
            // attribute). It was associated before it was in its form's
            // tree, which a default button's search found its elements in
            // without it: they, and the default button, are found again.
            if forms && !self.flag(at, PARSER_INSERTED) {
                self.reset_form_owner_under(at, || {
                    if form_inside {
                        return self.ancestor_form(at);
                    }
                    *above.get_or_insert_with(|| {
                        if self.is_form(parent) {
                            Some(parent)
                        } else {
                            self.ancestor_form(parent)
                        }
                    })
                });
            } else if forms && let Some(form) = self.form_owner(at) {
                self.form_elements_changed(form);
                self.notify_validity_target(form);
                if self.is_submit_button(at) {
                    self.default_button_changed(form);
                }
            }
            // HTML's: a checked radio button that becomes connected
            // unchecks its group.
            if radios
                && kind & INPUT != 0
                && let Some(checked) = self.radio_input_state(at)
            {
                radio = true;
                if connected && checked {
                    self.uncheck_radio_group(at);
                }
            }
        });
        if fieldsets {
            self.fieldset_children_changed(parent, node);
            if connected && has_listed {
                self.notify_ancestor_fieldsets_validity(parent);
            }
        }
        if option {
            self.options_inserted(parent, node);
        }
        if selects
            && let Some(ancestor_option) = self.nearest_option_ancestor(parent)
            && self.has_text(node)
        {
            self.option_shown_changed(ancestor_option);
        }
        // Radio buttons came into the tree's groups.
        if radio {
            self.radio_groups_changed(node);
            self.mark_all_radios_validity_dirty(node);
        }
        // A form, or an id, may have come into a document: what `form`
        // attributes name.
        if forms && connected {
            self.reset_attributed();
        }
    }

    /// `node` was removed from `parent` (`remove_noting`), connected
    /// before if `was_connected`: HTML's removing steps of the listed
    /// elements among its inclusive descendants (Blink's
    /// `ListedElement::RemovedFrom`), and of the forms (Blink's
    /// `HTMLFormElement::RemovedFrom`).
    #[inline]
    pub(crate) fn form_removed(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
        was_connected: bool,
    ) {
        if self.changes.forms.seen.get() & (FORM_SUBTREE_SEEN | PICTURES_SEEN | MEDIA_SEEN) != 0 {
            self.form_subtree_removed(parent, node, next, was_connected);
        }
    }

    /// `form_removed`'s, out of line: a `<picture>`'s relevant mutations
    /// and a media element's `<source>`s too, from the first of them.
    #[inline(never)]
    fn form_subtree_removed(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
        was_connected: bool,
    ) {
        if self.has_seen(PICTURES_SEEN) {
            self.picture_children_changed(parent, node, next);
        }
        if self.has_seen(MEDIA_SEEN) {
            self.media_children_changed(parent, node, next, false);
        }
        if self.changes.forms.seen.get() & FORM_SUBTREE_SEEN == 0 {
            return;
        }
        let (forms_seen, fieldsets, selects, radios_seen, datalists) = (
            self.has_seen(FORMS_SEEN),
            self.has_seen(FIELDSETS_SEEN),
            self.has_seen(SELECTS_SEEN),
            self.has_seen(RADIOS_SEEN),
            self.has_seen(DATALISTS_SEEN),
        );
        if fieldsets {
            self.fieldset_children_changed(parent, node);
        }
        // The one walk of the subtree finds what the steps after it would
        // each walk it for.
        let (mut radio, mut option, mut has_listed) = (false, false, false);
        let mut forms = Vec::new();
        self.for_each_inclusive_descendant(node, |at| {
            let kind = self.form_kind(at);
            if kind & LISTED != 0 {
                has_listed = true;
                radio |= radios_seen && kind & INPUT != 0 && self.radio_input_state(at).is_some();
                if fieldsets || datalists {
                    self.invalidate_subtree_form_cache(at, fieldsets);
                }
                // Its owner left behind. (One whose `form` attribute no
                // longer counts, out of the document, is reset with the
                // others below.)
                if forms_seen
                    && self
                        .form_owner(at)
                        .is_some_and(|owner| !self.is_within(owner, node))
                {
                    self.reset_form_owner(at);
                }
            } else if kind & FORM != 0 {
                if forms_seen
                    && self
                        .association(at)
                        .is_some_and(|association| association.outside.get())
                {
                    forms.push(at);
                }
            } else {
                option |= selects && self.is_option(at);
            }
        });
        if fieldsets && was_connected && has_listed {
            self.notify_ancestor_fieldsets_validity(parent);
        }
        if option {
            self.options_removed(parent, node);
        }
        if selects
            && let Some(ancestor_option) = self.nearest_option_ancestor(parent)
            && self.has_text(node)
        {
            self.option_shown_changed(ancestor_option);
        }
        // Radio buttons left the tree's groups (`:indeterminate` only tracks
        // connected documents, while constraint validity also applies to
        // disconnected radio groups in both remaining subtrees).
        if radio {
            if was_connected {
                self.radio_groups_changed(parent);
            }
            self.mark_all_radios_validity_dirty(parent);
            self.mark_all_radios_validity_dirty(node);
        }
        // The elements outside whose owner is a form removed: no longer in
        // its tree.
        if !forms.is_empty() {
            let mut left = Vec::new();
            self.for_each_inclusive_descendant(self.root_node(parent, false), |at| {
                if self.is_listed(at)
                    && let Some(owner) = self.form_owner(at)
                    && forms.iter().any(|form| Gc::ptr_eq(*form, owner))
                {
                    left.push(at);
                }
            });
            for element in left {
                self.reset_form_owner(element);
            }
        }
        if forms_seen && was_connected {
            self.reset_attributed();
        }
    }

    /// An attribute whose name has `CONTROL_ATTRIBUTE` changed
    /// (`attribute_changed`; `local` its local name, a plain name's):
    /// what a form element's state follows of it.
    #[cold]
    #[inline(never)]
    pub(crate) fn control_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        local: NameId,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        let present = new.is_some();
        let kind = self.form_kind(element);
        if kind == 0 {
            self.image_attribute_changed(element, local, old, new);
            self.script_attribute_changed(element, local, present);
            self.link_rel_changed(element, local);
            if local == names::local::SRC {
                self.track_source_changed(element, old, new);
            }
        } else if kind == CONTROL_ATTRIBUTE {
            // An `<audio>`, by its name (`form_element_made`).
            self.media_attribute_changed(element, local, present);
        } else if kind == LABELABLE {
            self.gauge_attribute_changed(element);
        }
        match local {
            names::local::FORM => self.form_attribute_changed(element, present),
            // A button's type: its form's default button and candidacy for
            // constraint validation may change.
            names::local::TYPE if kind & INPUT == 0 => {
                if kind & DISABLABLE != 0 {
                    self.mark_validity_dirty(element);
                }
                if let Some(form) = self.form_owner(element) {
                    self.default_button_changed(form);
                }
            }
            names::local::DISABLED if kind & FIELDSET != 0 => {
                self.fieldset_disabled_changed(element)
            }
            // Disabled by its own attribute and read-only: its native look
            // shows them (a select's options are disabled with it).
            names::local::DISABLED if kind & DISABLABLE != 0 => {
                self.mark_validity_dirty(element);
                if self.is_connected(element) {
                    self.control_look_changed(element);
                }
                self.select_attribute_changed(element, local, present);
            }
            names::local::READONLY if kind & (INPUT | TEXTAREA) != 0 => {
                self.mark_validity_dirty(element);
                if self.is_connected(element) {
                    self.control_look_changed(element);
                }
            }
            names::local::REQUIRED => {
                if self.input_kind(element) == Some(InputKind::Radio) {
                    self.mark_radio_group_validity_dirty(element);
                } else if kind & (INPUT | TEXTAREA) != 0 || self.is_select(element) {
                    self.mark_validity_dirty(element);
                }
            }
            names::local::PATTERN if kind & INPUT != 0 => {
                if present {
                    self.see(PATTERNS_SEEN);
                }
                if old != new {
                    self.mark_pattern_dirty(element, true);
                }
            }
            names::local::MINLENGTH | names::local::MAXLENGTH if kind & (INPUT | TEXTAREA) != 0 => {
                self.mark_validity_dirty(element);
            }
            names::local::VALUE if self.is_option(element) => {
                if let Some(select) = self.option_select(element) {
                    self.mark_validity_dirty(select);
                }
            }
            _ if kind & INPUT != 0 => self.input_attribute_changed(element, local, present),
            // An option's, an optgroup's, a select's.
            names::local::SELECTED
            | names::local::DISABLED
            | names::local::MULTIPLE
            | names::local::SIZE
            | names::local::LABEL => {
                self.select_attribute_changed(element, local, present);
            }
            names::local::PLACEHOLDER if kind & TEXTAREA != 0 => self.shadow_tree_changed(element),
            _ => {}
        }
    }

    /// Whether at least one connected listed element currently has a `form`
    /// attribute tracked in `FormState::attributed`.
    #[inline]
    pub(crate) fn has_connected_attributed(&self) -> bool {
        self.changes.forms.has_connected_attributed.get()
    }

    /// Registers a connected listed `element` that carries a `form` attribute
    /// so subsequent ID or tree changes reset its owner.
    pub(crate) fn note_connected_attributed(&self, element: NodeRef<'gc>) {
        let state = &self.changes.forms;
        let id = self.node_id(element);
        let mut attributed = state.attributed.take();
        if !attributed.contains(&id) {
            attributed.push(id);
        }
        state.has_connected_attributed.set(true);
        state.attributed.set(attributed);
    }

    fn forget_connected_attributed(&self, element: NodeRef<'gc>) {
        let raw = element.id.get();
        if raw == 0 {
            return;
        }
        let id = NodeId::from_raw(raw);
        let state = &self.changes.forms;
        let mut attributed = state.attributed.take();
        attributed.retain(|entry| *entry != id);
        state.has_connected_attributed.set(!attributed.is_empty());
        state.attributed.set(attributed);
    }

    /// `element`'s `form` attribute was set or removed (`present`): a
    /// listed element's owner is reset (Blink's
    /// `ListedElement::FormAttributeChanged`).
    fn form_attribute_changed(&self, element: NodeRef<'gc>, present: bool) {
        if !self.is_listed(element) {
            return;
        }
        self.see(FORMS_SEEN);
        if present {
            self.see(FORM_ATTR_SEEN);
            if self.is_connected(element) {
                self.note_connected_attributed(element);
            }
        } else if self.changes.forms.has_connected_attributed.get() {
            self.forget_connected_attributed(element);
        }
        self.reset_form_owner(element);
    }

    /// An id changed in a connected tree (`attribute_changed`): what `form`
    /// attributes name may be another form.
    #[inline]
    pub(crate) fn form_id_changed(&self) {
        if self.changes.forms.has_connected_attributed.get() {
            self.reset_attributed();
        }
    }

    /// The owner of each connected listed element with a `form` attribute
    /// reset; those collected, disconnected, or with no `form` attribute
    /// since are forgotten.
    fn reset_attributed(&self) {
        if !self.changes.forms.has_connected_attributed.get() {
            return;
        }
        let state = &self.changes.forms;
        let mut attributed = state.attributed.take();
        attributed.retain(|id| match self.node_by_id(*id) {
            Some(element)
                if self
                    .attribute_value_by_id(element, names::local::FORM)
                    .is_some() =>
            {
                self.reset_form_owner(element);
                self.is_connected(element)
            }
            _ => false,
        });
        // A reset changes no `form` attribute: none were added meanwhile.
        state.has_connected_attributed.set(!attributed.is_empty());
        state.attributed.set(attributed);
    }

    /// `form`'s listed elements whose owner it is, in tree order: found in
    /// its subtree (its tree if one outside may be), and kept until an
    /// owner changes.
    pub(crate) fn form_listed_elements(&self, form: NodeRef<'gc>) -> Gc<'gc, HeapVector<Node>> {
        let association = self.association_or_new(form);
        if let Some(elements) = association.elements.get(self.gc) {
            return elements;
        }
        FORM_WALKS.set(FORM_WALKS.get().wrapping_add(1));
        let root = if association.outside.get() {
            self.root_node(form, false)
        } else {
            form
        };
        let elements = HeapVector::new(self.gc, 0);
        self.for_each_inclusive_descendant(root, |at| {
            if self.is_listed(at)
                && self
                    .form_owner(at)
                    .is_some_and(|owner| Gc::ptr_eq(owner, form))
            {
                elements.push(self.gc, at);
            }
        });
        association.elements.set(self.gc, Some(elements));
        elements
    }

    /// All listed elements whose form owner is `form` in tree order,
    /// including `<input type=image>` (used by HTML's "construct the entry list").
    pub fn form_listed_element_nodes(&self, form: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let elements = self.form_listed_elements(form);
        (0..elements.len())
            .filter_map(|index| elements.get(self.gc, index))
            .collect()
    }

    /// `f` of each element of `form`'s `elements` (its listed elements but
    /// image buttons), in tree order, until it says stop (`false`).
    pub(crate) fn for_each_form_control(
        &self,
        form: NodeRef<'gc>,
        mut f: impl FnMut(NodeRef<'gc>) -> bool,
    ) {
        let elements = self.form_listed_elements(form);
        for index in 0..elements.len() {
            if let Some(element) = elements.get(self.gc, index)
                && !self.is_image_button(element)
                && !f(element)
            {
                return;
            }
        }
    }

    /// `document.forms`: its `<form>`s, the same each time.
    pub fn document_forms(&self, document: NodeRef<'gc>) -> Gc<'gc, HtmlCollection> {
        let data = self.ensure_document_data(document);
        if let Some(forms) = data.forms.get(self.gc) {
            return forms;
        }
        let forms = self.new_collection(document, crate::collection::FORMS, None);
        data.forms.set(self.gc, Some(forms));
        forms
    }

    /// `form.elements`: the same each time.
    pub fn form_elements(&self, form: NodeRef<'gc>) -> Gc<'gc, HtmlCollection> {
        let association = self.association_or_new(form);
        if let Some(collection) = association.collection.get(self.gc) {
            return collection;
        }
        let collection = self.new_collection(form, crate::collection::FORM_ELEMENTS, None);
        association.collection.set(self.gc, Some(collection));
        collection
    }

    /// Whether `element` has `key` as its `id` or `name` (a listed
    /// element's: HTML).
    fn is_named(&self, element: NodeRef<'gc>, key: &str) -> bool {
        let has = |local| {
            self.attribute_value_by_id(element, local)
                .is_some_and(|value| *value.borrow() == key)
        };
        has(names::ID) || has(names::NAME)
    }

    /// The elements of `form`'s `elements` named `key` (`is_named`): none,
    /// one, or a list of several. None for the empty key.
    fn form_controls_named(&self, form: NodeRef<'gc>, key: &str) -> Option<FormItem<'gc>> {
        if key.is_empty() {
            return None;
        }
        let (mut first, mut several) = (None, false);
        self.for_each_form_control(form, |element| {
            if !self.is_named(element, key) {
                return true;
            }
            if first.is_some() {
                several = true;
                return false;
            }
            first = Some(element);
            true
        });
        let first = first?;
        Some(if several {
            FormItem::List(self.new_radio_node_list(form, key))
        } else {
            FormItem::Element(first)
        })
    }

    /// `HTMLFormControlsCollection`'s `namedItem(key)` (and named getter).
    pub fn form_controls_named_item(
        &self,
        collection: Gc<'gc, HtmlCollection>,
        key: &str,
    ) -> Option<FormItem<'gc>> {
        self.form_controls_named(self.collection_root(collection), key)
    }

    /// `form[name]` (HTML's named getter of a form): the elements of its
    /// `elements` named `name`, one or a list; one is kept in its past
    /// names map, which finds it by the name when none is named so (it
    /// still being the form's). `<img>`s aren't looked at: no owner here.
    pub fn form_named_item(&self, form: NodeRef<'gc>, name: &str) -> Option<FormItem<'gc>> {
        match self.form_controls_named(form, name) {
            Some(FormItem::Element(element)) => {
                self.remember_past_name(form, name, element);
                Some(FormItem::Element(element))
            }
            Some(list) => Some(list),
            None => self.past_name(form, name).map(FormItem::Element),
        }
    }

    fn remember_past_name(&self, form: NodeRef<'gc>, name: &str, element: NodeRef<'gc>) {
        let association = self.association_or_new(form);
        let past = match association.past_names.get(self.gc) {
            Some(past) => past,
            None => {
                let past = self.gc.alloc_in(
                    &sites::OTHER,
                    PastNamesInit {
                        entries: LocalExternal::new(Cell::new(Vec::new())),
                    },
                );
                association.past_names.set(self.gc, Some(past));
                past
            }
        };
        let id = self.node_id(element);
        let cell = past.into_ref().entries.get();
        let mut entries = cell.take();
        match entries.iter_mut().find(|(entry, _)| *entry == name) {
            Some(entry) => entry.1 = id,
            None => entries.push((DomString::new(name), id)),
        }
        cell.set(entries);
    }

    fn past_name(&self, form: NodeRef<'gc>, name: &str) -> Option<NodeRef<'gc>> {
        let past = self.association(form)?.past_names.get(self.gc)?;
        let cell = past.into_ref().entries.get();
        let entries = cell.take();
        let id = entries
            .iter()
            .find(|(entry, _)| *entry == name)
            .map(|(_, id)| *id);
        cell.set(entries);
        self.node_by_id(id?)
    }

    /// `element` is no longer `form`'s: out of its past names map.
    fn forget_past_names(&self, form: NodeRef<'gc>, element: NodeRef<'gc>) {
        let Some(past) = self
            .association(form)
            .and_then(|association| association.past_names.get(self.gc))
        else {
            return;
        };
        let id = self.node_id(element);
        let cell = past.into_ref().entries.get();
        let mut entries = cell.take();
        entries.retain(|(_, entry)| *entry != id);
        cell.set(entries);
    }

    /// A `RadioNodeList` of the elements of `form`'s `elements` named
    /// `name`, live.
    fn new_radio_node_list(&self, form: NodeRef<'gc>, name: &str) -> Gc<'gc, NodeList> {
        let radio = self.gc.alloc_in(
            &sites::OTHER,
            RadioListInit {
                form: Some(form),
                name: LocalExternal::new(DomString::new(name)),
            },
        );
        self.new_live_node_list(radio)
    }

    /// `radio`'s elements, each given to `f` until it says stop.
    pub(crate) fn for_each_radio_list_node(
        &self,
        radio: Gc<'gc, RadioList>,
        mut f: impl FnMut(NodeRef<'gc>) -> bool,
    ) {
        let form = radio.form.get(self.gc).expect("a radio list's form");
        let name = radio.into_ref().name.get().to_str();
        self.for_each_form_control(form, |element| !self.is_named(element, &name) || f(element));
    }

    /// `fieldset.elements`: its listed descendants, the same each time.
    pub fn fieldset_elements(&self, fieldset: NodeRef<'gc>) -> Gc<'gc, HtmlCollection> {
        let association = self.association_or_new(fieldset);
        if let Some(collection) = association.collection.get(self.gc) {
            return collection;
        }
        let collection = self.new_collection(fieldset, crate::collection::FIELDSET_ELEMENTS, None);
        association.collection.set(self.gc, Some(collection));
        collection
    }

    /// `legend.form`: its parent's form owner if a `<fieldset>`, else none.
    pub fn legend_form(&self, legend: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let parent = self.parent(legend)?;
        if self.qualified_name(parent) != Some(QualifiedName::html(names::local::FIELDSET)) {
            return None;
        }
        self.form_owner(parent)
    }

    /// A `<label>`'s labeled control (HTML's; `control`): with a `for`
    /// attribute, the first element in its tree with that id if labelable;
    /// without, its first labelable descendant.
    pub fn label_control(&self, label: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if let Some(id) = self.attribute_value_by_id(label, names::local::FOR) {
            let id = id.to_owned();
            let root = self.root_node(label, false);
            return self
                .element_by_id(root, &id.to_str())
                .filter(|found| self.is_labelable(*found));
        }
        let mut at = self.following_within(label, label);
        while let Some(node) = at {
            if self.is_labelable(node) {
                return Some(node);
            }
            at = self.following_within(node, label);
        }
        None
    }

    /// `label.form`: its labeled control's form owner (a listed one's; a
    /// labelable element that isn't listed has none).
    pub fn label_form(&self, label: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.form_owner(self.label_control(label)?)
    }

    /// A labelable element's `labels`, the same each time; none for one
    /// that isn't labelable now (a hidden `<input>`), the list kept for when
    /// it is again.
    pub fn labels(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, NodeList>> {
        if !self.is_labelable(element) {
            return None;
        }
        let association = self.association_or_new(element);
        if let Some(list) = association.labels.get(self.gc) {
            return Some(list);
        }
        let list = self.new_labels_list(element);
        association.labels.set(self.gc, Some(list));
        Some(list)
    }

    /// The `<label>`s in `element`'s tree whose labeled control it is, in
    /// tree order, each given to `f` until it says stop.
    pub(crate) fn for_each_label(
        &self,
        element: NodeRef<'gc>,
        mut f: impl FnMut(NodeRef<'gc>) -> bool,
    ) {
        let root = self.root_node(element, false);
        let label = QualifiedName::html(names::local::LABEL);
        let mut at = Some(root);
        while let Some(node) = at {
            if self.qualified_name(node) == Some(label)
                && self
                    .label_control(node)
                    .is_some_and(|control| Gc::ptr_eq(control, element))
                && !f(node)
            {
                return;
            }
            at = self.following_within(node, root);
        }
    }

    /// HTML's reset of `form`'s controls, after its `reset` event: each of
    /// its listed elements' reset algorithm (an input's, a textarea's, a
    /// select's, an output's).
    pub fn reset_form_controls(&self, form: NodeRef<'gc>) {
        let elements = self.form_listed_elements(form);
        let elements: Vec<NodeRef<'gc>> = (0..elements.len())
            .filter_map(|index| elements.get(self.gc, index))
            .collect();
        for element in elements {
            self.forget_edit(element);
            self.set_user_validity(element, false);
            self.input_reset(element);
            self.textarea_reset(element);
            self.select_reset(element);
            self.output_reset(element);
        }
    }

    /// Whether `form` is locked for reset (`reset()` is resetting it); and
    /// locks or unlocks it.
    pub fn form_locked_for_reset(&self, form: NodeRef<'gc>) -> bool {
        self.association(form)
            .is_some_and(|association| association.locked_for_reset.get())
    }

    pub fn set_form_locked_for_reset(&self, form: NodeRef<'gc>, locked: bool) {
        self.association_or_new(form).locked_for_reset.set(locked);
    }

    /// Whether `form` is currently executing HTML's "construct the entry list".
    pub fn form_constructing_entry_list(&self, form: NodeRef<'gc>) -> bool {
        self.association(form)
            .is_some_and(|association| association.constructing_entry_list.get())
    }

    pub fn set_form_constructing_entry_list(&self, form: NodeRef<'gc>, constructing: bool) {
        self.association_or_new(form)
            .constructing_entry_list
            .set(constructing);
    }

    /// Whether `form` is currently executing HTML's "firing submission events".
    pub fn form_firing_submission_events(&self, form: NodeRef<'gc>) -> bool {
        self.association(form)
            .is_some_and(|association| association.firing_submission_events.get())
    }

    pub fn set_form_firing_submission_events(&self, form: NodeRef<'gc>, firing: bool) {
        self.association_or_new(form)
            .firing_submission_events
            .set(firing);
    }

    /// Replaces `form`'s pending planned navigation, returning the generation
    /// number to store in `ElementTaskKind::FormNavigation`.
    pub fn set_form_planned_navigation(
        &self,
        form: NodeRef<'gc>,
        source_document: NodeRef<'gc>,
        target_document: Option<NodeRef<'gc>>,
        target_remote: Option<Gc<'gc, crate::RemoteWindow>>,
        plan: PlannedFormNavigation,
    ) -> u64 {
        let association = self.association_or_new(form);
        let generation = association
            .planned_navigation_generation
            .get()
            .wrapping_add(1);
        association.planned_navigation_generation.set(generation);
        association
            .into_ref()
            .planned_navigation
            .get()
            .set(Some(Box::new(plan)));
        association
            .planned_source_document
            .set(self.gc, Some(source_document));
        association
            .planned_target_document
            .set(self.gc, target_document);
        let stop_gen = target_document.map_or(0, |doc| self.document_stop_generation(doc));
        association.planned_target_stop_generation.set(stop_gen);
        association
            .planned_target_remote
            .set(self.gc, target_remote);
        generation
    }

    /// Takes `form`'s pending planned navigation if its generation still
    /// matches `generation`; otherwise returns `None` (superseded by a newer
    /// submission of the same `<form>`).
    #[expect(
        clippy::type_complexity,
        reason = "internal return grouping the non-GC plan with its GC-traced frame members"
    )]
    pub fn take_form_planned_navigation(
        &self,
        form: NodeRef<'gc>,
        generation: u64,
    ) -> Option<(
        PlannedFormNavigation,
        NodeRef<'gc>,
        Option<NodeRef<'gc>>,
        Option<Gc<'gc, crate::RemoteWindow>>,
    )> {
        let association = self.association(form)?;
        if association.planned_navigation_generation.get() != generation {
            return None;
        }
        let plan = association.into_ref().planned_navigation.get().take()?;
        let source = association.planned_source_document.get(self.gc);
        let target_doc = association.planned_target_document.get(self.gc);
        let target_remote = association.planned_target_remote.get(self.gc);
        association.planned_source_document.set(self.gc, None);
        association.planned_target_document.set(self.gc, None);
        association.planned_target_remote.set(self.gc, None);
        if target_doc.is_some_and(|doc| {
            self.document_stop_generation(doc) != association.planned_target_stop_generation.get()
        }) {
            return None;
        }
        Some((*plan, source?, target_doc, target_remote))
    }

    /// `RadioNodeList`'s `value`: the first of its radio buttons that is
    /// checked's `value`, or the empty string.
    pub fn radio_list_value(&self, list: Gc<'gc, NodeList>) -> DomString {
        let mut found = None;
        if let Some(radio) = self.node_list_radio(list) {
            self.for_each_radio_list_node(radio, |node| {
                if self.input_kind(node) == Some(InputKind::Radio) && self.checkedness(node) {
                    found = Some(node);
                    return false;
                }
                true
            });
        }
        found.map_or_else(|| DomString::new(""), |radio| self.input_value(radio))
    }

    /// Setting `RadioNodeList`'s `value`: the first of its radio buttons
    /// whose `value` attribute is the value (or, for `on`, that has none)
    /// is checked.
    pub fn set_radio_list_value(&self, list: Gc<'gc, NodeList>, value: &str) {
        let mut found = None;
        if let Some(radio) = self.node_list_radio(list) {
            self.for_each_radio_list_node(radio, |node| {
                let matches = self.input_kind(node) == Some(InputKind::Radio)
                    && match self.attribute_value_by_id(node, names::local::VALUE) {
                        Some(attribute) => *attribute.borrow() == value,
                        None => value == "on",
                    };
                if matches {
                    found = Some(node);
                }
                !matches
            });
        }
        if let Some(radio) = found {
            self.set_checked(radio, true);
        }
    }

    /// Whether `element` is a disabled form control or fieldset (HTML's: a
    /// `button`, `fieldset`, `input`, `select` or `textarea` with a
    /// `disabled` attribute, or a descendant of a fieldset with one but not
    /// of its first `<legend>` child; Blink's `IsActuallyDisabled`).
    pub fn is_disabled_form_control(&self, element: NodeRef<'gc>) -> bool {
        self.form_kind(element) & DISABLABLE != 0
            && (self
                .attribute_value_by_id(element, names::local::DISABLED)
                .is_some()
                || self.ancestor_disabled(element))
    }

    /// Whether a fieldset ancestor of `element` disables it: as kept, else
    /// found by a walk up and kept. None before a fieldset is made.
    fn ancestor_disabled(&self, element: NodeRef<'gc>) -> bool {
        if !self.has_seen(FIELDSETS_SEEN) {
            return false;
        }
        let association = self.association_or_new(element);
        match association.ancestor_disabled.get() {
            ENABLED => return false,
            DISABLED => return true,
            _ => {}
        }
        DISABLED_WALKS.set(DISABLED_WALKS.get().wrapping_add(1));
        let fieldset = QualifiedName::html(names::local::FIELDSET);
        let mut child = element;
        let mut disabled = false;
        while let Some(parent) = self.parent(child) {
            if self.qualified_name(parent) == Some(fieldset)
                && self
                    .attribute_value_by_id(parent, names::local::DISABLED)
                    .is_some()
                && self
                    .first_legend_child(parent)
                    .is_none_or(|legend| !Gc::ptr_eq(legend, child))
            {
                disabled = true;
                break;
            }
            child = parent;
        }
        association
            .ancestor_disabled
            .set(if disabled { DISABLED } else { ENABLED });
        disabled
    }

    fn first_legend_child(&self, fieldset: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let legend = QualifiedName::html(names::local::LEGEND);
        let mut at = self.first_child(fieldset);
        while let Some(child) = at {
            if self.qualified_name(child) == Some(legend) {
                return Some(child);
            }
            at = self.next_sibling(child);
        }
        None
    }

    /// Invalidates cached `ancestor_disabled` and aggregate validity on
    /// `element` without firing per-element style notifications (used during
    /// subtree insertion — whose root gets `NEEDS_STYLE_RECALC` and whose
    /// ancestor `<fieldset>`s are notified once — and subtree removal, where
    /// `element` is already disconnected).
    #[inline]
    fn invalidate_subtree_form_cache(&self, element: NodeRef<'gc>, clear_ancestor_disabled: bool) {
        if let Some(association) = self.association(element) {
            if clear_ancestor_disabled {
                association.ancestor_disabled.set(UNKNOWN);
            }
            let flags = association.validity_flags.get();
            if flags & crate::validity::VALIDITY_DIRTY == 0 {
                association
                    .validity_flags
                    .set(flags | crate::validity::VALIDITY_DIRTY);
            }
        }
    }

    /// What `element`'s ancestors say of its being disabled is found again
    /// when next asked for.
    fn ancestor_disabled_changed(&self, element: NodeRef<'gc>) {
        if let Some(association) = self.association(element) {
            association.ancestor_disabled.set(UNKNOWN);
        }
        self.mark_validity_dirty(element);
    }

    /// A fieldset's `disabled` attribute changed: its listed descendants'
    /// are found again (Blink's `HTMLFieldSetElement::DisabledAttributeChanged`).
    fn fieldset_disabled_changed(&self, fieldset: NodeRef<'gc>) {
        self.for_each_inclusive_descendant(fieldset, |at| {
            if !Gc::ptr_eq(at, fieldset) && self.is_listed(at) {
                self.ancestor_disabled_changed(at);
                self.state_changed(at, crate::AttributeChanges::DISABLED);
            } else if self.is_option(at) || self.is_optgroup(at) {
                // Disabled with their select.
                self.state_changed(at, crate::AttributeChanges::DISABLED);
            }
        });
    }

    /// `node` came into or left `parent`'s children: a `<legend>` in or out
    /// of a fieldset's may make another its first, the one whose
    /// descendants it doesn't disable (Blink's
    /// `HTMLFieldSetElement::ChildrenChanged`).
    fn fieldset_children_changed(&self, parent: NodeRef<'gc>, node: NodeRef<'gc>) {
        if self.qualified_name(parent) == Some(QualifiedName::html(names::local::FIELDSET))
            && self.qualified_name(node) == Some(QualifiedName::html(names::local::LEGEND))
        {
            self.fieldset_disabled_changed(parent);
        }
    }
}
