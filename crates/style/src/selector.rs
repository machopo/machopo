//! `selectors::Element` on the DOM's elements, for the selectors `css`
//! parses: names compare as numbers (a selector's numbered as its rule
//! index was made, `css::IdentAtom`; an element's as it holds them), ids
//! as text.
//!
//! No link counts as visited. The walk passes over selectors by the
//! ancestor bloom filter (`bloom`) before it matches them here. The new
//! DOM has no shadow trees, forms, focus or hover yet: the pseudo-classes
//! of those match nothing.

use css::selector::{CssIdent, CssString, Impl, LangRange, PseudoClass, PseudoElement};
use dom::{Cx, HostLook, NameId, NodeKind, NodeRef, QualifiedName, names};
use selectors::attr::{
    AttrSelectorOperation, AttrSelectorOperator, CaseSensitivity, NamespaceConstraint,
};
use selectors::bloom::BloomFilter;
use selectors::matching::{ElementSelectorFlags, MatchingContext};
use selectors::{Element, OpaqueElement};

use crate::matcher::{MatchElement, MatchSink, SimplePseudoClass};

/// `selectors::Element` for an element of the DOM, in an operation,
/// with the thread's serial (what its selectors' numbers are of).
#[derive(Clone, Copy)]
pub(crate) struct StyleElement<'a, 'gc> {
    pub(crate) cx: &'a Cx<'a, 'gc>,
    pub(crate) node: NodeRef<'gc>,
    pub(crate) serial: u32,
    /// Matched as its host's pseudo-element (an element of a UA shadow
    /// tree, by its shadow pseudo id): what is before the pseudo-element
    /// matches the host.
    pub(crate) shadow_pseudo: bool,
    /// Matched as its own `::selection` (a highlight's originating element
    /// is the element itself): the `::selection` selectors, and what is
    /// before the pseudo-element matches it.
    pub(crate) selection: bool,
    /// Debug-only flag for pure cross-check calls that must not record state
    /// dependencies on DOM elements.
    #[cfg(debug_assertions)]
    pub(crate) verify_only: bool,
}

impl std::fmt::Debug for StyleElement<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StyleElement")
            .field(&self.cx.element_name(self.node))
            .finish()
    }
}

impl<'a, 'gc> StyleElement<'a, 'gc> {
    fn with(&self, node: NodeRef<'gc>) -> Self {
        Self {
            node,
            shadow_pseudo: false,
            selection: false,
            ..*self
        }
    }

    pub(crate) fn name(&self) -> QualifiedName {
        self.cx.qualified_name(self.node).expect("an element")
    }

    /// `ident`'s number on this thread: the one its rule index gave it, or
    /// (a selector no index of this thread numbered) the table's, if it
    /// has one (none: no element has the name).
    fn number(&self, ident: &CssIdent) -> Option<NameId> {
        ident.1.get(self.serial).or_else(|| names::find(&ident.0))
    }

    fn element(&self, node: Option<NodeRef<'gc>>) -> Option<Self> {
        node.filter(|node| self.cx.kind(*node) == NodeKind::Element)
            .map(|node| self.with(node))
    }

    /// `node` and its siblings in one direction, elements only.
    fn first_element(
        &self,
        mut node: Option<NodeRef<'gc>>,
        next: impl Fn(NodeRef<'gc>) -> Option<NodeRef<'gc>>,
    ) -> Option<Self> {
        while let Some(at) = node {
            if self.cx.kind(at) == NodeKind::Element {
                return Some(self.with(at));
            }
            node = next(at);
        }
        None
    }

    /// Whether it has the attribute `local` in the null namespace.
    fn has_attr(&self, local: NameId) -> bool {
        (0..self.cx.attribute_count(self.node)).any(|at| {
            self.cx
                .attribute_name_at(self.node, at)
                .is_some_and(|name| name.is(names::NONE, local))
        })
    }

    fn is_html(&self, local: NameId) -> bool {
        self.name() == QualifiedName::html(local)
    }

    /// Its `id` attribute's value, where it is.
    pub(crate) fn id(&self) -> Option<dom::StrRef<'gc>> {
        self.cx.attribute_value_by_id(self.node, names::ID)
    }

    /// Its language (HTML's): its own or its nearest ancestor's `lang`
    /// attribute, a shadow tree's host's among them; else its document's
    /// content language (`Content-Language`, or a `<meta>`'s); empty if
    /// none.
    fn language(&self) -> String {
        let lang = names::local::LANG;
        let mut at = Some(self.node);
        while let Some(node) = at {
            if self.cx.kind(node) == NodeKind::Element
                && let Some(value) = self.cx.attribute_value_by_id(node, lang)
            {
                return value.borrow().to_str().into_owned();
            }
            at = self.cx.parent(node).or_else(|| self.cx.shadow_host(node));
        }
        self.cx
            .content_language(self.cx.document_of(self.node))
            .unwrap_or_default()
    }
}

impl Element for StyleElement<'_, '_> {
    type Impl = Impl;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(self.node.into_ref())
    }

    fn parent_element(&self) -> Option<Self> {
        self.element(self.cx.parent(self.node))
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        self.cx
            .parent(self.node)
            .is_some_and(|parent| self.cx.is_shadow_root(parent))
    }

    /// The host of the shadow tree it is in, if it is in one.
    fn containing_shadow_host(&self) -> Option<Self> {
        let root = self.cx.containing_shadow_root(self.node)?;
        self.element(self.cx.shadow_host(root))
    }

    fn is_pseudo_element(&self) -> bool {
        self.shadow_pseudo
    }

    /// As its host's pseudo-element, the host.
    fn pseudo_element_originating_element(&self) -> Option<Self> {
        // Its own `::selection`'s originating element is itself.
        if self.selection {
            return Some(Self {
                selection: false,
                ..*self
            });
        }
        if self.shadow_pseudo {
            return self.containing_shadow_host();
        }
        self.parent_element()
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.first_element(self.cx.previous_sibling(self.node), |node| {
            self.cx.previous_sibling(node)
        })
    }

    fn next_sibling_element(&self) -> Option<Self> {
        self.first_element(self.cx.next_sibling(self.node), |node| {
            self.cx.next_sibling(node)
        })
    }

    fn first_element_child(&self) -> Option<Self> {
        self.first_element(self.cx.first_child(self.node), |node| {
            self.cx.next_sibling(node)
        })
    }

    fn is_html_element_in_html_document(&self) -> bool {
        self.name().namespace() == names::HTML_NAMESPACE
            && self.cx.is_html_document(self.cx.document_of(self.node))
    }

    fn has_local_name(&self, local_name: &CssIdent) -> bool {
        self.number(local_name) == Some(self.name().local())
    }

    fn has_namespace(&self, ns: &CssIdent) -> bool {
        self.number(ns) == Some(self.name().namespace())
    }

    fn is_same_type(&self, other: &Self) -> bool {
        let (a, b) = (self.name().ids(), other.name().ids());
        a.local == b.local && a.namespace == b.namespace
    }

    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&CssIdent>,
        local_name: &CssIdent,
        operation: &AttrSelectorOperation<&CssString>,
    ) -> bool {
        let Some(local) = self.number(local_name) else {
            return false;
        };
        let namespace = match ns {
            NamespaceConstraint::Any => None,
            NamespaceConstraint::Specific(url) => match self.number(url) {
                Some(namespace) => Some(namespace),
                None => return false,
            },
        };
        (0..self.cx.attribute_count(self.node)).any(|at| {
            let Some(name) = self.cx.attribute_name_at(self.node, at) else {
                return false;
            };
            let name = name.ids();
            name.local == local
                && namespace.is_none_or(|namespace| name.namespace == namespace)
                && self
                    .cx
                    .attribute_value_at(self.node, at)
                    .is_some_and(|value| operation.eval_str(&value.borrow().to_str()))
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        pc: &PseudoClass,
        _: &mut MatchingContext<'_, Impl>,
    ) -> bool {
        // A state looked at: its change may change what matches here (the
        // engine before kept these; Blink's pseudo-class invalidation sets
        // invalidate any element whose state changed).
        let state = crate::invalidation::pseudo_class_state(pc);
        #[cfg(debug_assertions)]
        let record_state = !self.verify_only;
        #[cfg(not(debug_assertions))]
        let record_state = true;
        if record_state && state != 0 {
            self.cx.add_state_dependencies(self.node, state);
        }
        // DevTools' (`CSS.forcePseudoState`): a flag's read while none is
        // forced, after the dependency is kept, so that its change
        // restyles what it matched.
        if let Some(forced) = self.cx.forced_pseudo_class(self.node, pc) {
            return forced;
        }
        match pc {
            PseudoClass::Link | PseudoClass::AnyLink => self.is_link(),
            // The form's (`:read-write` an editable element's too).
            PseudoClass::Checked => self.cx.matches_checked(self.node),
            PseudoClass::Indeterminate => self.cx.matches_indeterminate(self.node),
            PseudoClass::Disabled => self.cx.matches_disabled(self.node),
            PseudoClass::Enabled => self.cx.matches_enabled(self.node),
            PseudoClass::Required => self.cx.matches_required(self.node) == Some(true),
            PseudoClass::Optional => self.cx.matches_required(self.node) == Some(false),
            PseudoClass::Valid => self.cx.matches_valid(self.node) == Some(true),
            PseudoClass::Invalid => self.cx.matches_valid(self.node) == Some(false),
            PseudoClass::UserValid => self.cx.matches_user_valid(self.node) == Some(true),
            PseudoClass::UserInvalid => self.cx.matches_user_valid(self.node) == Some(false),
            PseudoClass::InRange => self.cx.matches_in_range(self.node) == Some(true),
            PseudoClass::OutOfRange => self.cx.matches_in_range(self.node) == Some(false),
            PseudoClass::ReadWrite => self.cx.matches_read_write(self.node),
            PseudoClass::ReadOnly => !self.cx.matches_read_write(self.node),
            PseudoClass::PlaceholderShown => self.cx.matches_placeholder_shown(self.node),
            PseudoClass::Default => self.cx.matches_default(self.node),
            PseudoClass::InternalListBox => {
                self.is_html(names::local::SELECT) && !self.cx.select_uses_menu_list(self.node)
            }
            PseudoClass::InternalDetailsSummary => self.cx.details_of_summary(self.node).is_some(),
            PseudoClass::InternalHostHasNativeLook => {
                self.cx.is_in_host_with(self.node, HostLook::NATIVE)
            }
            PseudoClass::InternalImageIsSized => {
                self.cx.is_in_host_with(self.node, HostLook::SIZED_IMAGE)
            }
            PseudoClass::InternalImageIsBroken => {
                self.cx.is_in_host_with(self.node, HostLook::BROKEN_IMAGE)
            }
            PseudoClass::Open
                if self.is_html(names::local::DETAILS) || self.is_html(names::local::DIALOG) =>
            {
                self.has_attr(names::local::OPEN) || self.cx.is_popover_open(self.node)
            }
            PseudoClass::Open => {
                self.cx.select_popup_open(self.node) || self.cx.is_popover_open(self.node)
            }
            PseudoClass::Modal => {
                self.cx.is_modal_dialog(self.node) || self.cx.is_fullscreen(self.node)
            }
            PseudoClass::PopoverOpen => self.cx.is_popover_open(self.node),
            PseudoClass::Fullscreen => self.cx.is_fullscreen(self.node),
            PseudoClass::InternalMultiSelectFocus => self.cx.matches_multi_select_focus(self.node),
            PseudoClass::Lang(ranges) => {
                let language = self.language();
                ranges.iter().any(|range| range.matches(&language))
            }
            PseudoClass::Dir(direction) => {
                let ours = match self.cx.directionality(self.node) {
                    computed_style::Direction::Ltr => "ltr",
                    computed_style::Direction::Rtl => "rtl",
                };
                direction.eq_ignore_ascii_case(ours)
            }
            PseudoClass::Hover => self.cx.is_hovered(self.node),
            PseudoClass::Active => self.cx.is_active(self.node),
            PseudoClass::Focus => self.cx.is_focused(self.node),
            PseudoClass::FocusWithin => self.cx.has_focus_within(self.node),
            PseudoClass::FocusVisible => self.cx.is_focus_visible(self.node),
            PseudoClass::Defined => self.cx.is_defined_element(self.node),
            PseudoClass::Target => self.cx.is_target(self.node),
            // The page doesn't have the system's focus (Chrome's, on any
            // element; a document with no window has none).
            PseudoClass::WindowInactive => !self
                .cx
                .window_of(self.cx.document_of(self.node))
                .is_some_and(|window| self.cx.page_focused(window)),
            // The rest are states the DOM doesn't keep yet: the
            // validity ones, `:visited` (never).
            _ => false,
        }
    }

    /// The pseudo-element its shadow pseudo id is, matched as one.
    fn match_pseudo_element(
        &self,
        pseudo: &PseudoElement,
        _: &mut MatchingContext<'_, Impl>,
    ) -> bool {
        if self.selection {
            return *pseudo == PseudoElement::Selection;
        }
        self.shadow_pseudo
            && pseudo
                .shadow_pseudo_id()
                .is_some_and(|id| self.cx.is_part(self.node, id))
    }

    /// What matching found it, or its parent, depends on: kept on the
    /// nodes (`Cx::add_selector_flags`), for the style phase to tell which
    /// children a change among them styles again.
    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        let bits = |flags: ElementSelectorFlags| {
            u16::try_from(flags.bits()).expect("the flags kept fit in 16 bits")
        };
        let own = flags.for_self();
        if !own.is_empty() {
            self.cx.add_selector_flags(self.node, bits(own));
        }
        let parent = flags.for_parent();
        if !parent.is_empty()
            && let Some(node) = self.cx.parent(self.node)
        {
            self.cx.add_selector_flags(node, bits(parent));
        }
    }

    /// An `<a>` or `<area>` with an `href` (HTML's `:link` / `:any-link`).
    fn is_link(&self) -> bool {
        (self.is_html(names::local::A) || self.is_html(names::local::AREA))
            && self.has_attr(names::local::HREF)
    }

    fn is_html_slot_element(&self) -> bool {
        self.cx.is_slot(self.node)
    }

    /// The slot it is assigned to, as last worked out (style works stale
    /// assignments out first).
    fn assigned_slot(&self) -> Option<Self> {
        self.element(self.cx.assigned_slot(self.node))
    }

    fn has_id(&self, id: &CssIdent, case_sensitivity: CaseSensitivity) -> bool {
        self.id().is_some_and(|value| {
            case_sensitivity.eq(value.borrow().to_str().as_bytes(), id.0.as_bytes())
        })
    }

    fn has_class(&self, name: &CssIdent, case_sensitivity: CaseSensitivity) -> bool {
        let ascii_ci = case_sensitivity == CaseSensitivity::AsciiCaseInsensitive;
        if self.cx.classes_are_stale_for_testing(self.node) {
            return self
                .cx
                .has_class_without_alloc(self.node, 0, 0, Some(&name.0), 0, ascii_ci);
        }
        let exact = match self.number(name) {
            Some(n) => n,
            None if !ascii_ci => return false,
            None => 0,
        };
        let lower = if ascii_ci {
            match names::find(&name.0.to_ascii_lowercase()) {
                Some(l) => l,
                None => return false,
            }
        } else {
            exact
        };
        self.cx
            .has_class_without_alloc(self.node, exact, lower, Some(&name.0), 0, ascii_ci)
    }

    fn has_custom_state(&self, _: &CssIdent) -> bool {
        false
    }

    fn imported_part(&self, _: &CssIdent) -> Option<CssIdent> {
        None
    }

    fn is_part(&self, _: &CssIdent) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        let mut child = self.cx.first_child(self.node);
        while let Some(node) = child {
            match self.cx.kind(node) {
                NodeKind::Element => return false,
                NodeKind::Text
                    if self
                        .cx
                        .text_data(node)
                        .is_some_and(|data| !data.borrow().to_str().is_empty()) =>
                {
                    return false;
                }
                _ => {}
            }
            child = self.cx.next_sibling(node);
        }
        true
    }

    fn is_root(&self) -> bool {
        self.cx
            .parent(self.node)
            .is_some_and(|parent| self.cx.kind(parent) == NodeKind::Document)
    }

    /// Its names for `:has()`'s filter of a subtree, as the ancestor bloom
    /// filter has them.
    fn add_element_unique_hashes(&self, filter: &mut BloomFilter) -> bool {
        crate::bloom::each_hash(self.cx, self.node, |hash| filter.insert_hash(hash));
        true
    }
}

/// Compact 16-byte DOM handle implementing [`MatchElement`] for the unified
/// bytecode selector matcher (zero `serial` lookup, zero `document_of` calls
/// for `is_html_document`).
#[derive(Clone, Copy)]
pub(crate) struct DomMatchElement<'a, 'gc> {
    pub(crate) cx: &'a Cx<'a, 'gc>,
    pub(crate) node: NodeRef<'gc>,
}

impl PartialEq for DomMatchElement<'_, '_> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        elise::Gc::ptr_eq(self.node, other.node)
    }
}

impl Eq for DomMatchElement<'_, '_> {}

impl<'a, 'gc> DomMatchElement<'a, 'gc> {
    #[inline(always)]
    pub(crate) fn new(cx: &'a Cx<'a, 'gc>, node: NodeRef<'gc>) -> Self {
        Self { cx, node }
    }

    #[inline(always)]
    pub(crate) fn node_id_addr(node: NodeRef<'gc>) -> usize {
        std::ptr::from_ref(node.into_ref()).addr()
    }

    #[inline(always)]
    fn with(self, node: NodeRef<'gc>) -> Self {
        Self { cx: self.cx, node }
    }

    #[inline(always)]
    fn name(self) -> QualifiedName {
        self.cx.qualified_name(self.node).expect("an element")
    }

    #[inline(always)]
    fn is_html(self, local: NameId) -> bool {
        self.name() == QualifiedName::html(local)
    }

    #[inline]
    fn first_element(
        self,
        mut node: Option<NodeRef<'gc>>,
        next: impl Fn(NodeRef<'gc>) -> Option<NodeRef<'gc>>,
    ) -> Option<Self> {
        while let Some(at) = node {
            if self.cx.kind(at) == NodeKind::Element {
                return Some(self.with(at));
            }
            node = next(at);
        }
        None
    }

    fn language(self) -> String {
        let lang = names::local::LANG;
        let mut at = Some(self.node);
        while let Some(node) = at {
            if self.cx.kind(node) == NodeKind::Element
                && let Some(value) = self.cx.attribute_value_by_id(node, lang)
            {
                return value.borrow().to_str().into_owned();
            }
            at = self.cx.parent(node).or_else(|| self.cx.shadow_host(node));
        }
        self.cx
            .content_language(self.cx.document_of(self.node))
            .unwrap_or_default()
    }
}

impl MatchElement for DomMatchElement<'_, '_> {
    type Id = usize;

    #[inline(always)]
    fn id(self) -> usize {
        Self::node_id_addr(self.node)
    }

    #[inline(always)]
    fn local_name(self) -> NameId {
        self.name().local()
    }

    #[inline(always)]
    fn namespace(self) -> NameId {
        self.name().namespace()
    }

    #[inline]
    fn matches_id(self, addr: usize, text: &str, ascii_ci: bool) -> bool {
        let Some(value) = self.cx.attribute_value_by_id(self.node, names::ID) else {
            return false;
        };
        let borrowed = value.borrow();
        if !ascii_ci && addr != 0 {
            return borrowed.addr() == addr;
        }
        if ascii_ci {
            borrowed.to_str().eq_ignore_ascii_case(text)
        } else {
            &*borrowed.to_str() == text
        }
    }

    #[inline]
    fn has_class(self, exact: NameId, lower: NameId, ascii_ci: bool) -> bool {
        self.cx
            .has_class_without_alloc(self.node, exact, lower, None, 0, ascii_ci)
    }

    #[inline]
    fn has_attr(self, ns: Option<NameId>, local: NameId) -> bool {
        if ns == Some(names::NONE) {
            return self.cx.attribute_value_by_id(self.node, local).is_some();
        }
        (0..self.cx.attribute_count(self.node)).any(|at| {
            self.cx
                .attribute_name_at(self.node, at)
                .is_some_and(|name| {
                    let ids = name.ids();
                    ids.local == local && ns.is_none_or(|want| ids.namespace == want)
                })
        })
    }

    #[inline]
    fn attr_matches(
        self,
        ns: Option<NameId>,
        local: NameId,
        op: AttrSelectorOperator,
        val: &str,
        val_addr: usize,
        case: CaseSensitivity,
    ) -> bool {
        let fast_eq = op == AttrSelectorOperator::Equal
            && case == CaseSensitivity::CaseSensitive
            && val_addr != 0;
        if ns == Some(names::NONE) {
            let Some(value) = self.cx.attribute_value_by_id(self.node, local) else {
                return false;
            };
            let borrowed = value.borrow();
            if fast_eq {
                return borrowed.addr() == val_addr;
            }
            return op.eval_str(&borrowed.to_str(), val, case);
        }
        (0..self.cx.attribute_count(self.node)).any(|at| {
            let Some(name) = self.cx.attribute_name_at(self.node, at) else {
                return false;
            };
            let ids = name.ids();
            if ids.local != local || ns.is_some_and(|want| ids.namespace != want) {
                return false;
            }
            self.cx
                .attribute_value_at(self.node, at)
                .is_some_and(|value| {
                    let borrowed = value.borrow();
                    if fast_eq {
                        borrowed.addr() == val_addr
                    } else {
                        op.eval_str(&borrowed.to_str(), val, case)
                    }
                })
        })
    }

    #[inline(always)]
    fn parent_element(self) -> Option<Self> {
        self.cx
            .parent(self.node)
            .filter(|&node| self.cx.kind(node) == NodeKind::Element)
            .map(|node| self.with(node))
    }

    #[inline]
    fn prev_sibling_element(self) -> Option<Self> {
        self.first_element(self.cx.previous_sibling(self.node), |n| {
            self.cx.previous_sibling(n)
        })
    }

    #[inline]
    fn next_sibling_element(self) -> Option<Self> {
        self.first_element(self.cx.next_sibling(self.node), |n| self.cx.next_sibling(n))
    }

    #[inline]
    fn first_element_child(self) -> Option<Self> {
        self.first_element(self.cx.first_child(self.node), |n| self.cx.next_sibling(n))
    }

    #[inline(always)]
    fn is_root(self) -> bool {
        self.cx
            .parent(self.node)
            .is_some_and(|parent| self.cx.kind(parent) == NodeKind::Document)
    }

    fn is_empty(self) -> bool {
        let mut child = self.cx.first_child(self.node);
        while let Some(node) = child {
            match self.cx.kind(node) {
                NodeKind::Element => return false,
                NodeKind::Text
                    if self
                        .cx
                        .text_data(node)
                        .is_some_and(|data| !data.borrow().to_str().is_empty()) =>
                {
                    return false;
                }
                _ => {}
            }
            child = self.cx.next_sibling(node);
        }
        true
    }

    #[inline(always)]
    fn parent_node_is_shadow_root(self) -> bool {
        self.cx
            .parent(self.node)
            .is_some_and(|parent| self.cx.is_shadow_root(parent))
    }

    #[inline]
    fn containing_shadow_host(self) -> Option<Self> {
        let root = self.cx.containing_shadow_root(self.node)?;
        self.cx
            .shadow_host(root)
            .filter(|&node| self.cx.kind(node) == NodeKind::Element)
            .map(|node| self.with(node))
    }

    #[inline(always)]
    fn is_html_slot_element(self) -> bool {
        self.cx.is_slot(self.node)
    }

    #[inline]
    fn assigned_slot(self) -> Option<Self> {
        self.cx
            .assigned_slot(self.node)
            .filter(|&node| self.cx.kind(node) == NodeKind::Element)
            .map(|node| self.with(node))
    }

    #[inline(always)]
    fn matches_shadow_pseudo_id(self, id: &str) -> bool {
        self.cx.is_part(self.node, id)
    }

    #[inline]
    fn is_link(self) -> bool {
        (self.is_html(names::local::A) || self.is_html(names::local::AREA))
            && self
                .cx
                .attribute_value_by_id(self.node, names::local::HREF)
                .is_some()
    }

    #[inline]
    fn matches_simple_pseudo_class(self, pc: SimplePseudoClass) -> bool {
        match pc {
            SimplePseudoClass::Link | SimplePseudoClass::AnyLink => self.is_link(),
            SimplePseudoClass::Visited => false,
            SimplePseudoClass::Hover => self.cx.is_hovered(self.node),
            SimplePseudoClass::Active => self.cx.is_active(self.node),
            SimplePseudoClass::Focus => self.cx.is_focused(self.node),
            SimplePseudoClass::FocusVisible => self.cx.is_focus_visible(self.node),
            SimplePseudoClass::FocusWithin => self.cx.has_focus_within(self.node),
            SimplePseudoClass::Checked => self.cx.matches_checked(self.node),
            SimplePseudoClass::Indeterminate => self.cx.matches_indeterminate(self.node),
            SimplePseudoClass::Disabled => self.cx.matches_disabled(self.node),
            SimplePseudoClass::Enabled => self.cx.matches_enabled(self.node),
            SimplePseudoClass::Default => self.cx.matches_default(self.node),
            SimplePseudoClass::PlaceholderShown => self.cx.matches_placeholder_shown(self.node),
            SimplePseudoClass::ReadOnly => !self.cx.matches_read_write(self.node),
            SimplePseudoClass::ReadWrite => self.cx.matches_read_write(self.node),
            SimplePseudoClass::Required => self.cx.matches_required(self.node) == Some(true),
            SimplePseudoClass::Optional => self.cx.matches_required(self.node) == Some(false),
            SimplePseudoClass::Valid => self.cx.matches_valid(self.node) == Some(true),
            SimplePseudoClass::Invalid => self.cx.matches_valid(self.node) == Some(false),
            SimplePseudoClass::UserValid => self.cx.matches_user_valid(self.node) == Some(true),
            SimplePseudoClass::UserInvalid => self.cx.matches_user_valid(self.node) == Some(false),
            SimplePseudoClass::InRange => self.cx.matches_in_range(self.node) == Some(true),
            SimplePseudoClass::OutOfRange => self.cx.matches_in_range(self.node) == Some(false),
            SimplePseudoClass::Defined => self.cx.is_defined_element(self.node),
            SimplePseudoClass::Target => self.cx.is_target(self.node),
            SimplePseudoClass::Open
                if self.is_html(names::local::DETAILS) || self.is_html(names::local::DIALOG) =>
            {
                self.cx
                    .attribute_value_by_id(self.node, names::local::OPEN)
                    .is_some()
                    || self.cx.is_popover_open(self.node)
            }
            SimplePseudoClass::Open => {
                self.cx.select_popup_open(self.node) || self.cx.is_popover_open(self.node)
            }
            SimplePseudoClass::Modal => {
                self.cx.is_modal_dialog(self.node) || self.cx.is_fullscreen(self.node)
            }
            SimplePseudoClass::PopoverOpen => self.cx.is_popover_open(self.node),
            SimplePseudoClass::Fullscreen => self.cx.is_fullscreen(self.node),
            SimplePseudoClass::WindowInactive => !self
                .cx
                .window_of(self.cx.document_of(self.node))
                .is_some_and(|window| self.cx.page_focused(window)),
            // No element is a part of a scrollbar.
            SimplePseudoClass::Scrollbar(_) => false,
            SimplePseudoClass::InternalListBox => {
                self.is_html(names::local::SELECT) && !self.cx.select_uses_menu_list(self.node)
            }
            SimplePseudoClass::InternalMultiSelectFocus => {
                self.cx.matches_multi_select_focus(self.node)
            }
            SimplePseudoClass::InternalDetailsSummary => {
                self.cx.details_of_summary(self.node).is_some()
            }
            SimplePseudoClass::InternalHostHasNativeLook => {
                self.cx.is_in_host_with(self.node, HostLook::NATIVE)
            }
            SimplePseudoClass::InternalImageIsSized => {
                self.cx.is_in_host_with(self.node, HostLook::SIZED_IMAGE)
            }
            SimplePseudoClass::InternalImageIsBroken => {
                self.cx.is_in_host_with(self.node, HostLook::BROKEN_IMAGE)
            }
        }
    }

    #[cold]
    fn forced_pseudo_class(self, pc: &PseudoClass) -> Option<bool> {
        self.cx.forced_pseudo_class(self.node, pc)
    }

    fn matches_lang(self, ranges: &[LangRange]) -> bool {
        let language = self.language();
        ranges.iter().any(|range| range.matches(&language))
    }

    #[inline]
    fn matches_dir(self, rtl: bool) -> bool {
        matches!(
            self.cx.directionality(self.node),
            computed_style::Direction::Rtl
        ) == rtl
    }
}

/// Side-effect sink for single-threaded style recalc: accumulates the subject
/// element's `state_dependencies` in a local `u32` and writes them once after
/// all sources finish matching, avoiding per-rule `ElementData` lookups.
pub(crate) struct DomSink<'a, 'gc> {
    pub(crate) cx: &'a Cx<'a, 'gc>,
    pub(crate) subject: NodeRef<'gc>,
    pub(crate) subject_states: u32,
}

impl<'a, 'gc> DomSink<'a, 'gc> {
    #[inline(always)]
    pub(crate) fn new(cx: &'a Cx<'a, 'gc>, subject: NodeRef<'gc>) -> Self {
        Self {
            cx,
            subject,
            subject_states: 0,
        }
    }

    #[inline]
    pub(crate) fn flush(self) {
        if self.subject_states != 0 {
            self.cx
                .add_state_dependencies(self.subject, self.subject_states);
        }
    }
}

impl<'a, 'gc> MatchSink<DomMatchElement<'a, 'gc>> for DomSink<'a, 'gc> {
    const NEEDS_FLAGS: bool = true;
    const NEEDS_STATE_DEPS: bool = true;

    #[inline]
    fn apply_selector_flags(
        &mut self,
        element: DomMatchElement<'a, 'gc>,
        flags: ElementSelectorFlags,
    ) {
        let bits = |flags: ElementSelectorFlags| {
            u16::try_from(flags.bits()).expect("the flags kept fit in 16 bits")
        };
        let own = flags.for_self();
        if !own.is_empty() {
            self.cx.add_selector_flags(element.node, bits(own));
        }
        let parent = flags.for_parent();
        if !parent.is_empty()
            && let Some(node) = self.cx.parent(element.node)
        {
            self.cx.add_selector_flags(node, bits(parent));
        }
    }

    #[inline(always)]
    fn record_state_dep(&mut self, element: DomMatchElement<'a, 'gc>, state_bits: u32) {
        if elise::Gc::ptr_eq(element.node, self.subject) {
            self.subject_states |= state_bits;
        } else {
            self.cx.add_state_dependencies(element.node, state_bits);
        }
    }
}
