//! Unified pure-safe-Rust bytecode selector matcher (`MatchElement` +
//! `MatchSink`), shared across single-threaded style recalc, `SelectorQuery`,
//! and parallel flat-tree matching.
//!
//! Compiles `selectors::parser::Selector<Impl>` into a compact flat array of
//! [`Op`] instructions stored inside [`BytecodeStore`] (no GC handles or
//! thread-local references, so the compiled bytecode is `Send + Sync`).
//! Identifiers compare as pre-interned `(exact, lower)` `NameId` pairs and
//! `#id` / `[attr=val]` compare via interned string addresses, avoiding
//! byte-by-byte string comparisons in hot matching loops.

use css::selector::{CssIdent, Impl, LangRange, PseudoClass, PseudoElement};
use dom::{AttributeChanges, NameId, names};
use rustc_hash::FxHashMap;
use selectors::attr::{
    AttrSelectorOperator, CaseSensitivity, NamespaceConstraint, ParsedAttrSelectorOperation,
    ParsedCaseSensitivity,
};
use selectors::matching::ElementSelectorFlags;
use selectors::parser::{
    Combinator, Component, NthSelectorData, RelativeSelectorMatchHint, Selector,
};

use crate::invalidation::pseudo_class_state;
use crate::rule_index::ElementKeys;

/// Bit on [`Op::SimplePseudo::flags`] indicating this `:hover` / `:active`
/// component belongs to a compound whose components are exclusively `:hover`
/// and/or `:active` (used to evaluate the WHATWG quirks-mode `:hover`/`:active`
/// quirk in O(1) without rescanning the compound).
const PSEUDO_FLAG_QUIRKS_HOVER_ACTIVE_ONLY: u8 = 1 << 0;

/// Sentinel value in [`Op::Host`] for bare `:host` (without a selector argument).
const HOST_NO_SELECTOR: u32 = u32::MAX;

/// Which matching mode a compiled selector runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MatchMode {
    /// Normal element matching.
    Normal,
    /// Tree-abiding stateless pseudo-element (`::before`, `::after`, `::marker`):
    /// the pseudo-element compound and `Combinator::PseudoElement` were stripped
    /// at compile time, and the quirks `:hover`/`:active` quirk does not apply
    /// to the rightmost originating-element compound.
    ForStatelessPseudoElement,
    /// `::selection` highlight matching: `SelectionPseudo` matches and crossing
    /// `Combinator::PseudoElement` stays on the same element in `Normal` mode.
    Selection,
    /// UA shadow tree part (`::placeholder`, `::-webkit-*`, `::-internal-*`):
    /// `ShadowPseudoId` matches the part and crossing `Combinator::PseudoElement`
    /// moves to `containing_shadow_host()` in `Normal` mode.
    ShadowPart,
}

/// All non-parameterized `css::selector::PseudoClass` variants packed into 1 byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum SimplePseudoClass {
    Link,
    AnyLink,
    Visited,
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    Checked,
    Indeterminate,
    Disabled,
    Enabled,
    Default,
    PlaceholderShown,
    ReadOnly,
    ReadWrite,
    Required,
    Optional,
    Valid,
    Invalid,
    UserValid,
    UserInvalid,
    InRange,
    OutOfRange,
    Defined,
    Target,
    Open,
    Modal,
    PopoverOpen,
    Fullscreen,
    WindowInactive,
    Scrollbar(css::selector::ScrollbarState),
    InternalListBox,
    InternalMultiSelectFocus,
    InternalDetailsSummary,
    InternalHostHasNativeLook,
    InternalImageIsSized,
    InternalImageIsBroken,
}

impl SimplePseudoClass {
    /// Converts back to the corresponding `PseudoClass` for cold DevTools
    /// `CSS.forcePseudoState` queries.
    #[cold]
    pub(crate) fn to_pseudo_class(self) -> PseudoClass {
        match self {
            Self::Link => PseudoClass::Link,
            Self::AnyLink => PseudoClass::AnyLink,
            Self::Visited => PseudoClass::Visited,
            Self::Hover => PseudoClass::Hover,
            Self::Active => PseudoClass::Active,
            Self::Focus => PseudoClass::Focus,
            Self::FocusVisible => PseudoClass::FocusVisible,
            Self::FocusWithin => PseudoClass::FocusWithin,
            Self::Checked => PseudoClass::Checked,
            Self::Indeterminate => PseudoClass::Indeterminate,
            Self::Disabled => PseudoClass::Disabled,
            Self::Enabled => PseudoClass::Enabled,
            Self::Default => PseudoClass::Default,
            Self::PlaceholderShown => PseudoClass::PlaceholderShown,
            Self::ReadOnly => PseudoClass::ReadOnly,
            Self::ReadWrite => PseudoClass::ReadWrite,
            Self::Required => PseudoClass::Required,
            Self::Optional => PseudoClass::Optional,
            Self::Valid => PseudoClass::Valid,
            Self::Invalid => PseudoClass::Invalid,
            Self::UserValid => PseudoClass::UserValid,
            Self::UserInvalid => PseudoClass::UserInvalid,
            Self::InRange => PseudoClass::InRange,
            Self::OutOfRange => PseudoClass::OutOfRange,
            Self::Defined => PseudoClass::Defined,
            Self::Target => PseudoClass::Target,
            Self::Open => PseudoClass::Open,
            Self::Modal => PseudoClass::Modal,
            Self::PopoverOpen => PseudoClass::PopoverOpen,
            Self::Fullscreen => PseudoClass::Fullscreen,
            Self::WindowInactive => PseudoClass::WindowInactive,
            Self::Scrollbar(state) => PseudoClass::Scrollbar(state),
            Self::InternalListBox => PseudoClass::InternalListBox,
            Self::InternalMultiSelectFocus => PseudoClass::InternalMultiSelectFocus,
            Self::InternalDetailsSummary => PseudoClass::InternalDetailsSummary,
            Self::InternalHostHasNativeLook => PseudoClass::InternalHostHasNativeLook,
            Self::InternalImageIsSized => PseudoClass::InternalImageIsSized,
            Self::InternalImageIsBroken => PseudoClass::InternalImageIsBroken,
        }
    }
}

/// Element abstraction monomorphized by the bytecode interpreter (zero vtables,
/// no `'gc` bound in the trait itself so parallel `FlatNode` implements it too).
pub(crate) trait MatchElement: Copy + Eq {
    type Id: Copy + Eq + std::hash::Hash;

    fn id(self) -> Self::Id;
    fn local_name(self) -> NameId;
    fn namespace(self) -> NameId;

    #[inline(always)]
    fn is_html_in_html_doc(self, is_html_document: bool) -> bool {
        is_html_document && self.namespace() == names::HTML_NAMESPACE
    }

    #[inline(always)]
    fn is_same_type(self, other: Self) -> bool {
        self.local_name() == other.local_name() && self.namespace() == other.namespace()
    }

    /// Matches `#id`. In standards mode (`!ascii_ci`), compares the interned
    /// string address `addr` in O(1); in quirks mode, compares ASCII
    /// case-insensitively against `text`.
    fn matches_id(self, addr: usize, text: &str, ascii_ci: bool) -> bool;

    /// Matches `.class`: `lower` in quirks mode (`ascii_ci`), `exact` in
    /// standards mode.
    fn has_class(self, exact: NameId, lower: NameId, ascii_ci: bool) -> bool;

    /// Attribute existence check (`ns == None` means any namespace `[*|attr]`,
    /// `Some(names::NONE)` means null namespace `[attr]`).
    fn has_attr(self, ns: Option<NameId>, local: NameId) -> bool;

    /// Attribute value match (`val_addr` is the interned `DomString::addr()`
    /// for O(1) case-sensitive `=` matching when `val_addr != 0`).
    fn attr_matches(
        self,
        ns: Option<NameId>,
        local: NameId,
        op: AttrSelectorOperator,
        val: &str,
        val_addr: usize,
        case: CaseSensitivity,
    ) -> bool;

    // Light-DOM element-only traversal (skips text/comment nodes).
    fn parent_element(self) -> Option<Self>;
    fn prev_sibling_element(self) -> Option<Self>;
    fn next_sibling_element(self) -> Option<Self>;
    fn first_element_child(self) -> Option<Self>;
    fn is_root(self) -> bool;
    fn is_empty(self) -> bool;

    // Shadow DOM / UA shadow parts.
    fn parent_node_is_shadow_root(self) -> bool;
    fn containing_shadow_host(self) -> Option<Self>;
    fn is_html_slot_element(self) -> bool;
    fn assigned_slot(self) -> Option<Self>;
    fn matches_shadow_pseudo_id(self, id: &str) -> bool;

    // Link and non-tree-structural pseudo-classes.
    fn is_link(self) -> bool;
    fn matches_simple_pseudo_class(self, pc: SimplePseudoClass) -> bool;
    /// Only invoked when `MatchContext::has_forced_pseudo_classes` is `true`.
    fn forced_pseudo_class(self, pc: &PseudoClass) -> Option<bool>;
    fn matches_lang(self, ranges: &[LangRange]) -> bool;
    fn matches_dir(self, rtl: bool) -> bool;

    /// Optional O(1) `(1-based index from start, 1-based index from end)` among
    /// element siblings (used by flat-tree nodes to bypass `NthIndexCache`).
    #[inline(always)]
    fn sibling_element_index(self) -> Option<(i32, i32)> {
        None
    }
}

/// Side-effect sink for `ElementSelectorFlags` and `state_dependencies`.
/// Compile-time booleans let `NoopSink` eliminate every dependency branch.
pub(crate) trait MatchSink<E: MatchElement> {
    const NEEDS_FLAGS: bool;
    const NEEDS_STATE_DEPS: bool;

    fn apply_selector_flags(&mut self, element: E, flags: ElementSelectorFlags);
    fn record_state_dep(&mut self, element: E, state_bits: u32);
}

/// Zero-sized sink that drops all selector flags and state dependencies (for
/// `SelectorQuery`, `StyleEngine::explain`, and debug verification).
pub(crate) struct NoopSink;

impl<E: MatchElement> MatchSink<E> for NoopSink {
    const NEEDS_FLAGS: bool = false;
    const NEEDS_STATE_DEPS: bool = false;

    #[inline(always)]
    fn apply_selector_flags(&mut self, _: E, _: ElementSelectorFlags) {}

    #[inline(always)]
    fn record_state_dep(&mut self, _: E, _: u32) {}
}

/// Reusable per-recalc caches for `:nth-*` sibling indices and `:has()` anchor
/// results. Empty maps allocate nothing, so pages without `:nth-*` or `:has()`
/// pay zero memory overhead.
#[derive(Default)]
pub(crate) struct MatchCaches<Id: Copy + Eq + std::hash::Hash> {
    /// Keyed by `(element_id, kind_bits)` where `kind_bits = is_from_end | (is_of_type << 1)`.
    nth_index: FxHashMap<(Id, u8), i32>,
    /// Keyed by `(element_id, store_addr, selector_list_idx, is_from_end)` for `:nth-*(an+b of S)`.
    nth_of_index: FxHashMap<(Id, usize, u32, bool), i32>,
    /// Keyed by `(anchor_id, store_addr, has_relative_idx)` for `:has(...)`.
    has_results: FxHashMap<(Id, usize, u32), bool>,
}

impl<Id: Copy + Eq + std::hash::Hash> MatchCaches<Id> {
    pub(crate) fn clear(&mut self) {
        if !self.nth_index.is_empty() {
            self.nth_index.clear();
        }
        if !self.nth_of_index.is_empty() {
            self.nth_of_index.clear();
        }
        if !self.has_results.is_empty() {
            self.has_results.clear();
        }
    }
}

/// Evaluation state threaded through bytecode matching.
pub(crate) struct MatchContext<'a, 'gc, Id: Copy + Eq + std::hash::Hash> {
    pub(crate) is_html_document: bool,
    pub(crate) is_quirks: bool,
    pub(crate) has_forced_pseudo_classes: bool,
    pub(crate) mode: MatchMode,
    pub(crate) current_host: Option<Id>,
    pub(crate) featureless: bool,
    pub(crate) scope_element: Option<Id>,
    /// True while evaluating an `@scope` `<scope-start>` or `<scope-end>`
    /// prelude selector: marks `:has()` anchors as non-subject so subtree
    /// invalidation runs when the `:has()` target changes.
    pub(crate) in_scope_prelude: bool,
    pub(crate) relative_anchor: Option<Id>,
    pub(crate) nesting_level: u32,
    /// Optional subject element precomputed keys (avoiding re-reading subject
    /// `local_name`, `namespace`, `classes`, and `id_addr` in hot subject ops).
    pub(crate) subject_id: Option<Id>,
    pub(crate) subject_keys: Option<&'a ElementKeys<'gc>>,
    pub(crate) caches: &'a mut MatchCaches<Id>,
}

impl<'a, 'gc, Id: Copy + Eq + std::hash::Hash> MatchContext<'a, 'gc, Id> {
    #[inline(always)]
    fn is_nested(&self) -> bool {
        self.nesting_level > 0
    }

    /// Whether what is matched isn't a `:has()`'s argument. What one depends
    /// on is left on no element (its states, its siblings' changes): the DOM
    /// looks at each change for it (`dom::HasArguments`), and finds the
    /// elements with the `:has()` by the flags of the search alone.
    #[inline(always)]
    fn outside_has(&self) -> bool {
        self.relative_anchor.is_none()
    }
}

/// Interned string entry stored in [`BytecodeStore::strings`]: carries both the
/// interned `DomString::addr()` (`0` if uninterned) and UTF-8 text for quirks
/// mode / non-`Equal` attribute operators, while staying `Send + Sync`.
#[derive(Debug, Clone)]
pub(crate) struct InternedStr {
    pub(crate) addr: usize,
    pub(crate) text: Box<str>,
}

/// Compiled data for `Component::AttributeOther` with `Exists`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AttrExistsData {
    pub(crate) ns: Option<NameId>,
    pub(crate) local: NameId,
    pub(crate) lower: NameId,
}

/// Compiled data for an attribute value comparison (`[attr=val]`, etc.).
#[derive(Clone, Copy)]
pub(crate) struct AttrMatchData {
    pub(crate) ns: Option<NameId>,
    pub(crate) local: NameId,
    pub(crate) lower: NameId,
    pub(crate) op: AttrSelectorOperator,
    pub(crate) case: ParsedCaseSensitivity,
    pub(crate) value_str_idx: u32,
}

/// Compiled data for `:nth-child`, `:nth-last-child`, `:nth-of-type`,
/// `:nth-last-of-type`, `:first-*`, `:last-*`, `:only-*`, and `of S`.
#[derive(Clone, Copy)]
pub(crate) struct NthOp {
    pub(crate) data: NthSelectorData,
    /// Index into [`BytecodeStore::lists`] when `of S` is present (`u32::MAX` otherwise).
    pub(crate) selectors_list: u32,
}

/// Compiled relative selector inside `:has(...)`.
#[derive(Clone, Copy)]
pub(crate) struct CompiledRelative {
    pub(crate) hint: RelativeSelectorMatchHint,
    pub(crate) op_start: u32,
    pub(crate) op_len: u16,
}

/// One flat bytecode instruction (12 bytes) stored in right-to-left match order
/// inside [`BytecodeStore::ops`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// Match element's local name: `lower` if HTML element in HTML doc, else `name`.
    LocalName {
        name: NameId,
        lower: NameId,
    },
    /// Match element's class: `lower` in quirks mode, `exact` in standards mode.
    Class {
        exact: NameId,
        lower: NameId,
    },
    /// Match element's `id` against `BytecodeStore::strings[index]`.
    Id(u32),
    /// Require `namespace == names::HTML_NAMESPACE`.
    HtmlNamespace,
    /// Require `namespace == ns` (`names::NONE` for `ExplicitNoNamespace`).
    Namespace(NameId),
    /// Null-namespace attribute existence (`[attr]`).
    AttrExistsNoNs {
        local: NameId,
        lower: NameId,
    },
    /// Namespaced or any-namespace attribute existence (`[*|attr]`, `[ns|attr]`).
    AttrExistsOther(u32),
    /// Attribute value match (`BytecodeStore::attr_matches[index]`).
    AttrMatch(u32),
    /// Non-parameterized pseudo-class with precomputed `AttributeChanges` mask
    /// and quirks `:hover`/`:active` quirk flag.
    SimplePseudo {
        pc: SimplePseudoClass,
        state_bits: u32,
        flags: u8,
    },
    /// `:lang(...)` referencing `BytecodeStore::langs[index]`.
    Lang(u32),
    /// `:dir(...)` pre-parsed (`valid == false` for anything other than `ltr`/`rtl`).
    Dir {
        rtl: bool,
        valid: bool,
    },
    /// `:root`
    Root,
    /// `:empty`
    Empty,
    /// `:scope` / implicit scope / `&`
    Scope,
    /// Tree-structural `:nth-*` / `:first-*` / `:last-*` / `:only-*` (`BytecodeStore::nths[index]`).
    Nth(u32),
    /// `:is(...)` or `:where(...)` (`BytecodeStore::lists[index]`).
    Is(u32),
    /// `:not(...)` (`BytecodeStore::lists[index]`).
    Not(u32),
    /// `:host` (`HOST_NO_SELECTOR`) or `:host(S)` (`BytecodeStore::sub_selectors[index]`).
    Host(u32),
    /// `::slotted(S)` (`BytecodeStore::sub_selectors[index]`).
    Slotted(u32),
    /// UA shadow part pseudo-element (`BytecodeStore::strings[index]`).
    ShadowPseudoId(u32),
    /// `::selection`
    SelectionPseudo,
    /// `:has(...)` (`BytecodeStore::has_lists[index]`).
    Has(u32),
    /// `Component::RelativeSelectorAnchor` inside `:has(...)`.
    RelativeAnchor,
    /// Emitted at the start of any compound followed by `+` or `~` so
    /// `HAS_SLOW_SELECTOR_LATER_SIBLINGS` is applied even when a later op in
    /// the compound fails (matching `selectors` semantics).
    MarkLaterSiblings,
    /// Always returns `false` (`Component::Invalid`, unsupported `::part`, etc.).
    Never,
    // --- Combinators (terminate the current compound and transition left) ---
    Child,
    Descendant,
    NextSibling,
    LaterSibling,
    SlotAssignment,
    PseudoElement,
}

impl Op {
    #[inline(always)]
    fn is_combinator(self) -> bool {
        matches!(
            self,
            Self::Child
                | Self::Descendant
                | Self::NextSibling
                | Self::LaterSibling
                | Self::SlotAssignment
                | Self::PseudoElement
        )
    }
}

/// Arena storing compiled selector bytecode and auxiliary tables for a
/// [`crate::rule_index::RuleIndex`] (or standalone `SelectorQuery`).
#[derive(Default)]
pub(crate) struct BytecodeStore {
    pub(crate) ops: Vec<Op>,
    pub(crate) strings: Vec<InternedStr>,
    pub(crate) attr_exists_other: Vec<AttrExistsData>,
    pub(crate) attr_matches: Vec<AttrMatchData>,
    pub(crate) langs: Vec<Box<[LangRange]>>,
    pub(crate) nths: Vec<NthOp>,
    /// Slices `(sub_start, sub_len)` into `sub_selectors`.
    pub(crate) lists: Vec<(u32, u16)>,
    /// Compiled sub-selectors `(op_start, op_len)` into `ops`.
    pub(crate) sub_selectors: Vec<(u32, u16)>,
    /// Slices `(rel_start, rel_len)` into `has_relatives`.
    pub(crate) has_lists: Vec<(u32, u16)>,
    pub(crate) has_relatives: Vec<CompiledRelative>,
}

/// Which subject-compound key op was placed at `ops[start]` so a keyed tree
/// bucket lookup can skip it in O(1) when the bucket key already proved it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum SkipKey {
    None = 0,
    LowerClass = 1,
    Id = 2,
    LowerTag = 3,
}

/// Result of compiling one selector into [`BytecodeStore`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CompiledRange {
    pub(crate) start: u32,
    pub(crate) len: u16,
    pub(crate) skip_key: SkipKey,
}

/// Which bucket key (if any) the subject compound can hoist to index 0 for
/// O(1) bucket-key op skipping.
#[derive(Debug, Clone, Copy)]
pub(crate) enum BucketKeyHint {
    None,
    /// Lowercase tag bucket (`name == lower`).
    LowerTag(NameId),
    /// Lowercase class bucket (`exact == lower`).
    LowerClass(NameId),
    /// `#id` bucket (interned `addr`).
    Id(usize),
}

impl BytecodeStore {
    pub(crate) fn intern_str(&mut self, text: &str, intern: &mut impl FnMut(&str) -> usize) -> u32 {
        let addr = intern(text);
        if addr != 0
            && let Some(pos) = self.strings.iter().position(|s| s.addr == addr)
        {
            return u32::try_from(pos).expect("fewer than 2^32 selector strings");
        }
        if let Some(pos) = self
            .strings
            .iter()
            .position(|s| s.addr == addr && &*s.text == text)
        {
            return u32::try_from(pos).expect("fewer than 2^32 selector strings");
        }
        let pos = u32::try_from(self.strings.len()).expect("fewer than 2^32 selector strings");
        self.strings.push(InternedStr {
            addr,
            text: text.into(),
        });
        pos
    }

    /// Compiles a full `Selector<Impl>` into `self`. When `strip_stateless_pseudo`
    /// is `true` (for `::before`, `::after`, `::marker`), strips the leading
    /// `PseudoElement` compound and `Combinator::PseudoElement` just like
    /// `selectors`'s `MatchingMode::ForStatelessPseudoElement`.
    ///
    /// Returns `None` only if the compiled bytecode exceeds `u16::MAX` ops
    /// (in which case the caller falls back to `selectors::matching`).
    pub(crate) fn compile_selector(
        &mut self,
        selector: &Selector<Impl>,
        serial: u32,
        strip_stateless_pseudo: bool,
        bucket_key: BucketKeyHint,
        intern: &mut impl FnMut(&str) -> usize,
    ) -> Option<CompiledRange> {
        let mut draft = smallvec::SmallVec::<[Op; 16]>::new();
        let mut skip_key = SkipKey::None;
        let mut iter = selector.iter();

        if strip_stateless_pseudo {
            // `PseudoElement::accepts_state_pseudo_classes` is `false` for
            // `::before`, `::after`, and `::marker`, so a valid selector has
            // only the single `PseudoElement` component before `Combinator::PseudoElement`.
            let valid_pseudo = matches!(iter.next(), Some(Component::PseudoElement(_)))
                && iter.next().is_none()
                && iter.next_sequence() == Some(Combinator::PseudoElement);
            if !valid_pseudo {
                draft.push(Op::Never);
                return self.commit_ops(&draft, SkipKey::None);
            }
        }

        let mut is_subject = true;
        loop {
            let compound_iter = iter.clone();
            // Peek ahead across this compound to inspect its components and
            // the combinator immediately to its left.
            let mut components = smallvec::SmallVec::<[&Component<Impl>; 8]>::new();
            for component in &mut iter {
                components.push(component);
            }
            let next_combinator = iter.next_sequence();
            let only_hover_active = !components.is_empty()
                && components.iter().all(|c| {
                    matches!(
                        c,
                        Component::NonTSPseudoClass(PseudoClass::Hover | PseudoClass::Active)
                    )
                });
            let _ = compound_iter;

            let compound_start = draft.len();
            // Emit subject bucket-key op first if eligible so keyed bucket
            // scans can skip index 0 without reordering side-effecting ops
            // (all hoisted ops — `LocalName`, `Class`, `ID` — are pure).
            let mut hoisted_idx: Option<usize> = None;
            if is_subject {
                match bucket_key {
                    BucketKeyHint::LowerTag(expected) => {
                        if let Some((idx, comp)) = components.iter().enumerate().find(|(_, c)| {
                            matches!(c, Component::LocalName(l)
                                if ident_id(&l.name, serial) == expected
                                && ident_id(&l.lower_name, serial) == expected)
                        }) {
                            self.compile_component(
                                comp,
                                serial,
                                only_hover_active,
                                intern,
                                &mut draft,
                            );
                            hoisted_idx = Some(idx);
                            skip_key = SkipKey::LowerTag;
                        }
                    }
                    BucketKeyHint::LowerClass(expected) => {
                        if let Some((idx, comp)) = components.iter().enumerate().find(|(_, c)| {
                            matches!(c, Component::Class(cls)
                                if ident_id(cls, serial) == expected
                                && names::intern(&cls.0.to_ascii_lowercase()) == expected)
                        }) {
                            self.compile_component(
                                comp,
                                serial,
                                only_hover_active,
                                intern,
                                &mut draft,
                            );
                            hoisted_idx = Some(idx);
                            skip_key = SkipKey::LowerClass;
                        }
                    }
                    BucketKeyHint::Id(expected_addr) => {
                        if let Some((idx, comp)) = components.iter().enumerate().find(|(_, c)| {
                            matches!(c, Component::ID(id) if intern(&id.0) == expected_addr)
                        }) {
                            self.compile_component(
                                comp,
                                serial,
                                only_hover_active,
                                intern,
                                &mut draft,
                            );
                            hoisted_idx = Some(idx);
                            skip_key = SkipKey::Id;
                        }
                    }
                    BucketKeyHint::None => {}
                }
            }

            if matches!(
                next_combinator,
                Some(Combinator::NextSibling | Combinator::LaterSibling)
            ) {
                draft.push(Op::MarkLaterSiblings);
            }

            for (idx, component) in components.iter().enumerate() {
                if Some(idx) == hoisted_idx {
                    continue;
                }
                self.compile_component(component, serial, only_hover_active, intern, &mut draft);
            }
            let _ = compound_start;
            is_subject = false;

            match next_combinator {
                None => break,
                Some(Combinator::Child) => draft.push(Op::Child),
                Some(Combinator::Descendant) => draft.push(Op::Descendant),
                Some(Combinator::NextSibling) => draft.push(Op::NextSibling),
                Some(Combinator::LaterSibling) => draft.push(Op::LaterSibling),
                Some(Combinator::SlotAssignment) => draft.push(Op::SlotAssignment),
                Some(Combinator::PseudoElement) => draft.push(Op::PseudoElement),
                Some(Combinator::Part) => {
                    draft.push(Op::Never);
                    break;
                }
            }
        }

        self.commit_ops(&draft, skip_key)
    }

    /// How many of the ops of `range`, a relative selector, are for the
    /// search to match. An element a lone compound (`~ .a`) is asked of is
    /// where its combinator says from the anchor, as the search came from
    /// there: going back over a long list to see to it takes as long as the
    /// search.
    fn len_searched(&self, range: &CompiledRange) -> u16 {
        let start = range.start as usize;
        let ops = &self.ops[start..start.saturating_add(usize::from(range.len))];
        match ops {
            [compound @ .., combinator, Op::RelativeAnchor]
                if combinator.is_combinator() && !compound.iter().any(|op| op.is_combinator()) =>
            {
                range.len.saturating_sub(2)
            }
            _ => range.len,
        }
    }

    fn commit_ops(&mut self, draft: &[Op], skip_key: SkipKey) -> Option<CompiledRange> {
        let start = u32::try_from(self.ops.len()).ok()?;
        let len = u16::try_from(draft.len()).ok()?;
        self.ops.extend_from_slice(draft);
        Some(CompiledRange {
            start,
            len,
            skip_key,
        })
    }

    fn compile_sub_selector(
        &mut self,
        selector: &Selector<Impl>,
        serial: u32,
        intern: &mut impl FnMut(&str) -> usize,
    ) -> u32 {
        let range = self
            .compile_selector(selector, serial, false, BucketKeyHint::None, intern)
            .expect("nested selector fits in u16 ops");
        let idx = u32::try_from(self.sub_selectors.len()).expect("fewer than 2^32 sub-selectors");
        self.sub_selectors.push((range.start, range.len));
        idx
    }

    fn compile_selector_list(
        &mut self,
        selectors: &[Selector<Impl>],
        serial: u32,
        intern: &mut impl FnMut(&str) -> usize,
    ) -> u32 {
        // Compile all inner selectors first so their `sub_selectors` entries
        // occupy one contiguous slice even when selectors nest `:is`/`:not`.
        let mut ranges = smallvec::SmallVec::<[(u32, u16); 4]>::with_capacity(selectors.len());
        for sel in selectors {
            let range = self
                .compile_selector(sel, serial, false, BucketKeyHint::None, intern)
                .expect("nested selector fits in u16 ops");
            ranges.push((range.start, range.len));
        }
        let sub_start =
            u32::try_from(self.sub_selectors.len()).expect("fewer than 2^32 sub-selectors");
        let sub_len = u16::try_from(ranges.len()).expect("fewer than 2^16 selectors in list");
        self.sub_selectors.extend_from_slice(&ranges);
        let list_idx = u32::try_from(self.lists.len()).expect("fewer than 2^32 selector lists");
        self.lists.push((sub_start, sub_len));
        list_idx
    }

    /// Compiles an `@scope` `<scope-start>` or `<scope-end>` selector list
    /// into a contiguous slice of `sub_selectors`, returning `None` if any
    /// selector overflows the `u16` bytecode length (signaling fallback to
    /// `selectors::matching`).
    pub(crate) fn compile_scope_selector_list(
        &mut self,
        selectors: &[Selector<Impl>],
        serial: u32,
        intern: &mut impl FnMut(&str) -> usize,
    ) -> Option<(u32, u16)> {
        let mut ranges = smallvec::SmallVec::<[(u32, u16); 4]>::with_capacity(selectors.len());
        for sel in selectors {
            let range = self.compile_selector(sel, serial, false, BucketKeyHint::None, intern)?;
            ranges.push((range.start, range.len));
        }
        let sub_start = u32::try_from(self.sub_selectors.len()).ok()?;
        let sub_len = u16::try_from(ranges.len()).ok()?;
        self.sub_selectors.extend_from_slice(&ranges);
        Some((sub_start, sub_len))
    }

    fn compile_component(
        &mut self,
        component: &Component<Impl>,
        serial: u32,
        only_hover_active: bool,
        intern: &mut impl FnMut(&str) -> usize,
        out: &mut smallvec::SmallVec<[Op; 16]>,
    ) {
        match component {
            Component::LocalName(local) => {
                out.push(Op::LocalName {
                    name: ident_id(&local.name, serial),
                    lower: ident_id(&local.lower_name, serial),
                });
            }
            Component::Class(class) => {
                let exact = ident_id(class, serial);
                let lower = names::intern(&class.0.to_ascii_lowercase());
                out.push(Op::Class { exact, lower });
            }
            Component::ID(id) => {
                let idx = self.intern_str(&id.0, intern);
                out.push(Op::Id(idx));
            }
            Component::ExplicitUniversalType | Component::ExplicitAnyNamespace => {}
            Component::ExplicitNoNamespace => out.push(Op::Namespace(names::NONE)),
            Component::DefaultNamespace(url) | Component::Namespace(_, url) => {
                let ns = ident_id(url, serial);
                if ns == names::HTML_NAMESPACE {
                    out.push(Op::HtmlNamespace);
                } else {
                    out.push(Op::Namespace(ns));
                }
            }
            Component::AttributeInNoNamespaceExists {
                local_name,
                local_name_lower,
            } => {
                out.push(Op::AttrExistsNoNs {
                    local: ident_id(local_name, serial),
                    lower: ident_id(local_name_lower, serial),
                });
            }
            Component::AttributeInNoNamespace {
                local_name,
                operator,
                value,
                case_sensitivity,
            } => {
                let local = ident_id(local_name, serial);
                let value_str_idx = self.intern_str(value.as_ref(), intern);
                let idx =
                    u32::try_from(self.attr_matches.len()).expect("fewer than 2^32 attr matches");
                self.attr_matches.push(AttrMatchData {
                    ns: Some(names::NONE),
                    local,
                    lower: local,
                    op: *operator,
                    case: *case_sensitivity,
                    value_str_idx,
                });
                out.push(Op::AttrMatch(idx));
            }
            Component::AttributeOther(attr) => {
                let ns = match &attr.namespace {
                    None => Some(names::NONE),
                    Some(NamespaceConstraint::Any) => None,
                    Some(NamespaceConstraint::Specific((_, url))) => Some(ident_id(url, serial)),
                };
                let local = ident_id(&attr.local_name, serial);
                let lower = ident_id(&attr.local_name_lower, serial);
                match &attr.operation {
                    ParsedAttrSelectorOperation::Exists => {
                        if ns == Some(names::NONE) {
                            out.push(Op::AttrExistsNoNs { local, lower });
                        } else {
                            let idx = u32::try_from(self.attr_exists_other.len())
                                .expect("fewer than 2^32 attr exists");
                            self.attr_exists_other
                                .push(AttrExistsData { ns, local, lower });
                            out.push(Op::AttrExistsOther(idx));
                        }
                    }
                    ParsedAttrSelectorOperation::WithValue {
                        operator,
                        case_sensitivity,
                        value,
                    } => {
                        let value_str_idx = self.intern_str(value.as_ref(), intern);
                        let idx = u32::try_from(self.attr_matches.len())
                            .expect("fewer than 2^32 attr matches");
                        self.attr_matches.push(AttrMatchData {
                            ns,
                            local,
                            lower,
                            op: *operator,
                            case: *case_sensitivity,
                            value_str_idx,
                        });
                        out.push(Op::AttrMatch(idx));
                    }
                }
            }
            Component::NonTSPseudoClass(pc) => match pc {
                PseudoClass::Lang(ranges) => {
                    let idx = u32::try_from(self.langs.len()).expect("fewer than 2^32 :lang()");
                    self.langs.push(ranges.clone());
                    out.push(Op::Lang(idx));
                }
                PseudoClass::Dir(dir) => {
                    let (rtl, valid) = if dir.eq_ignore_ascii_case("ltr") {
                        (false, true)
                    } else if dir.eq_ignore_ascii_case("rtl") {
                        (true, true)
                    } else {
                        (false, false)
                    };
                    out.push(Op::Dir { rtl, valid });
                }
                _ => {
                    let simple = match pc {
                        PseudoClass::Link => SimplePseudoClass::Link,
                        PseudoClass::AnyLink => SimplePseudoClass::AnyLink,
                        PseudoClass::Visited => SimplePseudoClass::Visited,
                        PseudoClass::Hover => SimplePseudoClass::Hover,
                        PseudoClass::Active => SimplePseudoClass::Active,
                        PseudoClass::Focus => SimplePseudoClass::Focus,
                        PseudoClass::FocusVisible => SimplePseudoClass::FocusVisible,
                        PseudoClass::FocusWithin => SimplePseudoClass::FocusWithin,
                        PseudoClass::Checked => SimplePseudoClass::Checked,
                        PseudoClass::Indeterminate => SimplePseudoClass::Indeterminate,
                        PseudoClass::Disabled => SimplePseudoClass::Disabled,
                        PseudoClass::Enabled => SimplePseudoClass::Enabled,
                        PseudoClass::Default => SimplePseudoClass::Default,
                        PseudoClass::PlaceholderShown => SimplePseudoClass::PlaceholderShown,
                        PseudoClass::ReadOnly => SimplePseudoClass::ReadOnly,
                        PseudoClass::ReadWrite => SimplePseudoClass::ReadWrite,
                        PseudoClass::Required => SimplePseudoClass::Required,
                        PseudoClass::Optional => SimplePseudoClass::Optional,
                        PseudoClass::Valid => SimplePseudoClass::Valid,
                        PseudoClass::Invalid => SimplePseudoClass::Invalid,
                        PseudoClass::UserValid => SimplePseudoClass::UserValid,
                        PseudoClass::UserInvalid => SimplePseudoClass::UserInvalid,
                        PseudoClass::InRange => SimplePseudoClass::InRange,
                        PseudoClass::OutOfRange => SimplePseudoClass::OutOfRange,
                        PseudoClass::Defined => SimplePseudoClass::Defined,
                        PseudoClass::Target => SimplePseudoClass::Target,
                        PseudoClass::Open => SimplePseudoClass::Open,
                        PseudoClass::Modal => SimplePseudoClass::Modal,
                        PseudoClass::PopoverOpen => SimplePseudoClass::PopoverOpen,
                        PseudoClass::Fullscreen => SimplePseudoClass::Fullscreen,
                        PseudoClass::WindowInactive => SimplePseudoClass::WindowInactive,
                        PseudoClass::Scrollbar(state) => SimplePseudoClass::Scrollbar(*state),
                        PseudoClass::InternalListBox => SimplePseudoClass::InternalListBox,
                        PseudoClass::InternalMultiSelectFocus => {
                            SimplePseudoClass::InternalMultiSelectFocus
                        }
                        PseudoClass::InternalHostHasNativeLook => {
                            SimplePseudoClass::InternalHostHasNativeLook
                        }
                        PseudoClass::InternalImageIsSized => {
                            SimplePseudoClass::InternalImageIsSized
                        }
                        PseudoClass::InternalImageIsBroken => {
                            SimplePseudoClass::InternalImageIsBroken
                        }
                        PseudoClass::InternalDetailsSummary => {
                            SimplePseudoClass::InternalDetailsSummary
                        }
                        PseudoClass::Lang(_) | PseudoClass::Dir(_) => unreachable!(),
                    };
                    let flags = if only_hover_active
                        && matches!(simple, SimplePseudoClass::Hover | SimplePseudoClass::Active)
                    {
                        PSEUDO_FLAG_QUIRKS_HOVER_ACTIVE_ONLY
                    } else {
                        0
                    };
                    out.push(Op::SimplePseudo {
                        pc: simple,
                        state_bits: pseudo_class_state(pc),
                        flags,
                    });
                }
            },
            Component::Root => out.push(Op::Root),
            Component::Empty => out.push(Op::Empty),
            Component::Scope | Component::ImplicitScope | Component::ParentSelector => {
                out.push(Op::Scope);
            }
            Component::Nth(nth_data) => {
                let idx = u32::try_from(self.nths.len()).expect("fewer than 2^32 :nth-*");
                self.nths.push(NthOp {
                    data: *nth_data,
                    selectors_list: u32::MAX,
                });
                out.push(Op::Nth(idx));
            }
            Component::NthOf(nth_of) => {
                let list_idx = self.compile_selector_list(nth_of.selectors(), serial, intern);
                let idx = u32::try_from(self.nths.len()).expect("fewer than 2^32 :nth-*");
                self.nths.push(NthOp {
                    data: *nth_of.nth_data(),
                    selectors_list: list_idx,
                });
                out.push(Op::Nth(idx));
            }
            Component::Is(list) | Component::Where(list) => {
                let list_idx = self.compile_selector_list(list.slice(), serial, intern);
                out.push(Op::Is(list_idx));
            }
            Component::Negation(list) => {
                let list_idx = self.compile_selector_list(list.slice(), serial, intern);
                out.push(Op::Not(list_idx));
            }
            Component::Host(inner) => {
                let sub = match inner {
                    None => HOST_NO_SELECTOR,
                    Some(sel) => self.compile_sub_selector(sel, serial, intern),
                };
                out.push(Op::Host(sub));
            }
            Component::Slotted(inner) => {
                let sub = self.compile_sub_selector(inner, serial, intern);
                out.push(Op::Slotted(sub));
            }
            Component::PseudoElement(pseudo) => match pseudo {
                PseudoElement::Selection => out.push(Op::SelectionPseudo),
                _ => match pseudo.shadow_pseudo_id() {
                    Some(id) => {
                        let idx = self.intern_str(id, intern);
                        out.push(Op::ShadowPseudoId(idx));
                    }
                    None => out.push(Op::Never),
                },
            },
            Component::Has(relatives) => {
                let mut compiled =
                    smallvec::SmallVec::<[CompiledRelative; 2]>::with_capacity(relatives.len());
                for rel in relatives {
                    let range = self
                        .compile_selector(&rel.selector, serial, false, BucketKeyHint::None, intern)
                        .expect(":has() selector fits in u16 ops");
                    compiled.push(CompiledRelative {
                        hint: rel.match_hint,
                        op_start: range.start,
                        op_len: self.len_searched(&range),
                    });
                }
                let rel_start = u32::try_from(self.has_relatives.len())
                    .expect("fewer than 2^32 :has() relatives");
                let rel_len =
                    u16::try_from(compiled.len()).expect("fewer than 2^16 relatives in :has()");
                self.has_relatives.extend_from_slice(&compiled);
                let has_idx =
                    u32::try_from(self.has_lists.len()).expect("fewer than 2^32 :has() lists");
                self.has_lists.push((rel_start, rel_len));
                out.push(Op::Has(has_idx));
            }
            Component::RelativeSelectorAnchor => out.push(Op::RelativeAnchor),
            Component::Part(_) | Component::Invalid(_) => out.push(Op::Never),
            Component::Combinator(_) => unreachable!("combinators are handled between compounds"),
        }
    }
}

#[inline(always)]
fn ident_id(ident: &CssIdent, serial: u32) -> NameId {
    ident
        .1
        .get(serial)
        .unwrap_or_else(|| names::intern(&ident.0))
}

/// Result of matching a complex bytecode sequence (mirrors `selectors`'s
/// `SelectorMatchingResult` without the unused `Unknown` state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComplexResult {
    Matched,
    RestartFromLaterSibling,
    RestartFromDescendant,
    NotMatchedGlobally,
}

/// Whether a compiled selector or compound can match a featureless `:host`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeaturelessMatch {
    Never,
    Yes,
    Only,
}

/// Evaluates compiled bytecode `ops[start..end]` against `element`.
/// Pass `skip_first = true` when a keyed tree bucket lookup has already verified
/// `ops[start]` (`SkipKey::LowerTag`, `SkipKey::LowerClass`, or `SkipKey::Id`).
#[inline]
pub(crate) fn match_compiled<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    start: usize,
    end: usize,
    skip_first: bool,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
) -> bool {
    let pos = if skip_first {
        start.saturating_add(1)
    } else {
        start
    };
    match_complex(store, pos, end, element, ctx, sink, true) == ComplexResult::Matched
}

/// Evaluates a compiled selector list stored at
/// `store.sub_selectors[sub_start..sub_start + sub_len]` against `element`.
#[inline]
pub(crate) fn match_compiled_list<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    sub_start: u32,
    sub_len: u16,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
) -> bool {
    for offset in 0..usize::from(sub_len) {
        let (s_start, s_len) = store.sub_selectors[(sub_start as usize).saturating_add(offset)];
        let s_end = (s_start as usize).saturating_add(usize::from(s_len));
        if match_complex(store, s_start as usize, s_end, element, ctx, sink, true)
            == ComplexResult::Matched
        {
            return true;
        }
    }
    false
}

/// Core right-to-left complex selector evaluator over `store.ops[pos..end]`.
fn match_complex<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    mut pos: usize,
    end: usize,
    mut element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    mut rightmost: bool,
) -> ComplexResult {
    'outer: loop {
        // Match the current compound up to the next combinator or `end`.
        let Some(comb_pos) = match_compound(store, pos, end, element, ctx, sink, rightmost) else {
            // Even when the compound failed, a sibling combinator immediately
            // left of this compound is handled via `Op::MarkLaterSiblings`
            // emitted before the failing op (when not featureless).
            return ComplexResult::RestartFromLaterSibling;
        };
        if comb_pos >= end {
            return ComplexResult::Matched;
        }
        let combinator = store.ops[comb_pos];
        let is_pseudo = combinator == Op::PseudoElement;
        if ctx.featureless && !is_pseudo {
            return ComplexResult::NotMatchedGlobally;
        }
        let next_pos = comb_pos.saturating_add(1);
        if !is_pseudo {
            rightmost = false;
        }

        match combinator {
            Op::Child => {
                let (next_el, next_featureless) = parent_or_shadow_host(element);
                let Some(parent) = next_el else {
                    return ComplexResult::NotMatchedGlobally;
                };
                if next_featureless {
                    let prev_f = ctx.featureless;
                    ctx.featureless = true;
                    let res = match_complex(store, next_pos, end, parent, ctx, sink, rightmost);
                    ctx.featureless = prev_f;
                    return match res {
                        ComplexResult::Matched => ComplexResult::Matched,
                        ComplexResult::NotMatchedGlobally => ComplexResult::NotMatchedGlobally,
                        _ => ComplexResult::RestartFromDescendant,
                    };
                }
                // Tail-loop on non-featureless `Child`: avoids recursion on
                // long `a > b > c` chains while upgrading failure to
                // `RestartFromDescendant` so an outer `~` stops retrying.
                let res = match_complex(store, next_pos, end, parent, ctx, sink, rightmost);
                return match res {
                    ComplexResult::Matched => ComplexResult::Matched,
                    ComplexResult::NotMatchedGlobally => ComplexResult::NotMatchedGlobally,
                    _ => ComplexResult::RestartFromDescendant,
                };
            }
            Op::Descendant => {
                let mut cur = element;
                let mut scan_pos = next_pos;
                loop {
                    let (next_el, next_featureless) = parent_or_shadow_host(cur);
                    let Some(ancestor) = next_el else {
                        return ComplexResult::NotMatchedGlobally;
                    };
                    if next_featureless {
                        let prev_f = ctx.featureless;
                        ctx.featureless = true;
                        let res =
                            match_complex(store, scan_pos, end, ancestor, ctx, sink, rightmost);
                        ctx.featureless = prev_f;
                        return match res {
                            ComplexResult::Matched => ComplexResult::Matched,
                            _ => ComplexResult::NotMatchedGlobally,
                        };
                    }
                    // Fast greedy path: if the next compound matches `ancestor`
                    // and ends with another `Descendant` (or `end`), advance in
                    // place without recursion because `ancestor`'s ancestors are
                    // a superset of any higher candidate's.
                    if let Some(after_comb) =
                        match_compound(store, scan_pos, end, ancestor, ctx, sink, rightmost)
                    {
                        if after_comb >= end {
                            return ComplexResult::Matched;
                        }
                        if store.ops[after_comb] == Op::Descendant {
                            cur = ancestor;
                            scan_pos = after_comb.saturating_add(1);
                            continue;
                        }
                        let res = match_after_combinator(
                            store, after_comb, end, ancestor, ctx, sink, rightmost,
                        );
                        match res {
                            ComplexResult::Matched | ComplexResult::NotMatchedGlobally => {
                                return res;
                            }
                            ComplexResult::RestartFromLaterSibling
                            | ComplexResult::RestartFromDescendant => {}
                        }
                    }
                    cur = ancestor;
                }
            }
            Op::NextSibling => {
                let Some(prev) = element.prev_sibling_element() else {
                    return ComplexResult::RestartFromDescendant;
                };
                element = prev;
                pos = next_pos;
                continue 'outer;
            }
            Op::LaterSibling => {
                let mut cur = element;
                while let Some(prev) = cur.prev_sibling_element() {
                    let res = match_complex(store, next_pos, end, prev, ctx, sink, rightmost);
                    match res {
                        ComplexResult::Matched
                        | ComplexResult::RestartFromDescendant
                        | ComplexResult::NotMatchedGlobally => return res,
                        ComplexResult::RestartFromLaterSibling => {}
                    }
                    cur = prev;
                }
                return ComplexResult::RestartFromDescendant;
            }
            Op::SlotAssignment => {
                let Some(slot) = assigned_slot_in_scope(element, ctx.current_host) else {
                    return ComplexResult::NotMatchedGlobally;
                };
                element = slot;
                pos = next_pos;
                continue 'outer;
            }
            Op::PseudoElement => {
                let (originating, next_mode) = match ctx.mode {
                    MatchMode::Selection => (Some(element), MatchMode::Normal),
                    MatchMode::ShadowPart => (element.containing_shadow_host(), MatchMode::Normal),
                    MatchMode::Normal | MatchMode::ForStatelessPseudoElement => {
                        (element.parent_element(), ctx.mode)
                    }
                };
                let Some(orig) = originating else {
                    return ComplexResult::NotMatchedGlobally;
                };
                let prev_mode = ctx.mode;
                ctx.mode = next_mode;
                let res = match_complex(store, next_pos, end, orig, ctx, sink, rightmost);
                ctx.mode = prev_mode;
                return res;
            }
            _ => unreachable!("combinator expected"),
        }
    }
}

/// Continues matching from a combinator at `comb_pos` after the compound to its
/// right has already matched `element`.
#[inline]
fn match_after_combinator<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    comb_pos: usize,
    end: usize,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    mut rightmost: bool,
) -> ComplexResult {
    let combinator = store.ops[comb_pos];
    let is_pseudo = combinator == Op::PseudoElement;
    if ctx.featureless && !is_pseudo {
        return ComplexResult::NotMatchedGlobally;
    }
    let next_pos = comb_pos.saturating_add(1);
    if !is_pseudo {
        rightmost = false;
    }
    match combinator {
        Op::Child => {
            let (next_el, next_featureless) = parent_or_shadow_host(element);
            let Some(parent) = next_el else {
                return ComplexResult::NotMatchedGlobally;
            };
            let prev_f = ctx.featureless;
            ctx.featureless = next_featureless;
            let res = match_complex(store, next_pos, end, parent, ctx, sink, rightmost);
            ctx.featureless = prev_f;
            match res {
                ComplexResult::Matched => ComplexResult::Matched,
                ComplexResult::NotMatchedGlobally => ComplexResult::NotMatchedGlobally,
                _ => ComplexResult::RestartFromDescendant,
            }
        }
        Op::Descendant => {
            let mut cur = element;
            let mut scan_pos = next_pos;
            loop {
                let (next_el, next_featureless) = parent_or_shadow_host(cur);
                let Some(ancestor) = next_el else {
                    return ComplexResult::NotMatchedGlobally;
                };
                if next_featureless {
                    let prev_f = ctx.featureless;
                    ctx.featureless = true;
                    let res = match_complex(store, scan_pos, end, ancestor, ctx, sink, rightmost);
                    ctx.featureless = prev_f;
                    return match res {
                        ComplexResult::Matched => ComplexResult::Matched,
                        _ => ComplexResult::NotMatchedGlobally,
                    };
                }
                if let Some(after_comb) =
                    match_compound(store, scan_pos, end, ancestor, ctx, sink, rightmost)
                {
                    if after_comb >= end {
                        return ComplexResult::Matched;
                    }
                    if store.ops[after_comb] == Op::Descendant {
                        cur = ancestor;
                        scan_pos = after_comb.saturating_add(1);
                        continue;
                    }
                    let res = match_after_combinator(
                        store, after_comb, end, ancestor, ctx, sink, rightmost,
                    );
                    match res {
                        ComplexResult::Matched | ComplexResult::NotMatchedGlobally => return res,
                        ComplexResult::RestartFromLaterSibling
                        | ComplexResult::RestartFromDescendant => {}
                    }
                }
                cur = ancestor;
            }
        }
        Op::NextSibling => {
            let Some(prev) = element.prev_sibling_element() else {
                return ComplexResult::RestartFromDescendant;
            };
            match_complex(store, next_pos, end, prev, ctx, sink, rightmost)
        }
        Op::LaterSibling => {
            let mut cur = element;
            while let Some(prev) = cur.prev_sibling_element() {
                let res = match_complex(store, next_pos, end, prev, ctx, sink, rightmost);
                match res {
                    ComplexResult::Matched
                    | ComplexResult::RestartFromDescendant
                    | ComplexResult::NotMatchedGlobally => return res,
                    ComplexResult::RestartFromLaterSibling => {}
                }
                cur = prev;
            }
            ComplexResult::RestartFromDescendant
        }
        Op::SlotAssignment => {
            let Some(slot) = assigned_slot_in_scope(element, ctx.current_host) else {
                return ComplexResult::NotMatchedGlobally;
            };
            match_complex(store, next_pos, end, slot, ctx, sink, rightmost)
        }
        Op::PseudoElement => {
            let (originating, next_mode) = match ctx.mode {
                MatchMode::Selection => (Some(element), MatchMode::Normal),
                MatchMode::ShadowPart => (element.containing_shadow_host(), MatchMode::Normal),
                MatchMode::Normal | MatchMode::ForStatelessPseudoElement => {
                    (element.parent_element(), ctx.mode)
                }
            };
            let Some(orig) = originating else {
                return ComplexResult::NotMatchedGlobally;
            };
            let prev_mode = ctx.mode;
            ctx.mode = next_mode;
            let res = match_complex(store, next_pos, end, orig, ctx, sink, rightmost);
            ctx.mode = prev_mode;
            res
        }
        _ => unreachable!("combinator expected"),
    }
}

#[inline(always)]
fn parent_or_shadow_host<E: MatchElement>(element: E) -> (Option<E>, bool) {
    if let Some(parent) = element.parent_element() {
        return (Some(parent), false);
    }
    if element.parent_node_is_shadow_root() {
        (element.containing_shadow_host(), true)
    } else {
        (None, false)
    }
}

fn assigned_slot_in_scope<E: MatchElement>(element: E, current_host: Option<E::Id>) -> Option<E> {
    let scope = current_host?;
    let mut slot = element.assigned_slot()?;
    while slot.containing_shadow_host()?.id() != scope {
        slot = slot.assigned_slot()?;
    }
    Some(slot)
}

/// Mirrors `selectors::matching::compound_matches_featureless_host` on compiled
/// bytecode; only ever entered when `ctx.featureless == true` (shadow hosts).
#[cold]
fn compound_matches_featureless(
    store: &BytecodeStore,
    mut pos: usize,
    end: usize,
) -> FeaturelessMatch {
    let mut result = FeaturelessMatch::Only;
    while pos < end {
        let op = store.ops[pos];
        if op.is_combinator() {
            break;
        }
        match op {
            Op::Scope
            | Op::Host(_)
            | Op::ShadowPseudoId(_)
            | Op::SelectionPseudo
            | Op::MarkLaterSiblings => {}
            Op::Is(list_idx) => {
                let (sub_start, sub_len) = store.lists[list_idx as usize];
                let mut any_yes = false;
                let mut any_no = false;
                for offset in 0..usize::from(sub_len) {
                    let (s_start, s_len) =
                        store.sub_selectors[(sub_start as usize).saturating_add(offset)];
                    let s_end = (s_start as usize).saturating_add(usize::from(s_len));
                    match selector_matches_featureless(store, s_start as usize, s_end) {
                        FeaturelessMatch::Never => any_no = true,
                        FeaturelessMatch::Yes => {
                            any_yes = true;
                            any_no = true;
                        }
                        FeaturelessMatch::Only => any_yes = true,
                    }
                }
                if !any_yes {
                    return FeaturelessMatch::Never;
                }
                if any_no {
                    result = FeaturelessMatch::Yes;
                }
            }
            Op::Not(list_idx) => {
                let (sub_start, sub_len) = store.lists[list_idx as usize];
                for offset in 0..usize::from(sub_len) {
                    let (s_start, s_len) =
                        store.sub_selectors[(sub_start as usize).saturating_add(offset)];
                    let s_end = (s_start as usize).saturating_add(usize::from(s_len));
                    if selector_matches_featureless(store, s_start as usize, s_end)
                        != FeaturelessMatch::Only
                    {
                        return FeaturelessMatch::Never;
                    }
                }
            }
            _ => return FeaturelessMatch::Never,
        }
        pos = pos.saturating_add(1);
    }
    result
}

#[cold]
fn selector_matches_featureless(store: &BytecodeStore, pos: usize, end: usize) -> FeaturelessMatch {
    let mut scan = pos;
    while scan < end {
        let op = store.ops[scan];
        if op.is_combinator() {
            if op == Op::PseudoElement {
                // Pseudo-element combinator is allowed on a featureless host.
                return compound_matches_featureless(store, pos, scan);
            }
            return FeaturelessMatch::Never;
        }
        scan = scan.saturating_add(1);
    }
    compound_matches_featureless(store, pos, end)
}

/// Evaluates one compound starting at `store.ops[pos]` against `element`.
/// Returns `Some(combinator_or_end_pos)` on match, `None` on mismatch.
#[inline]
fn match_compound<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    mut pos: usize,
    end: usize,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> Option<usize> {
    if ctx.featureless && compound_matches_featureless(store, pos, end) == FeaturelessMatch::Never {
        return None;
    }
    let keys = if ctx.subject_id == Some(element.id()) {
        ctx.subject_keys
    } else {
        None
    };
    while pos < end {
        let op = store.ops[pos];
        match op {
            Op::Child
            | Op::Descendant
            | Op::NextSibling
            | Op::LaterSibling
            | Op::SlotAssignment
            | Op::PseudoElement => return Some(pos),

            Op::LocalName { name, lower } => {
                let matched = match keys {
                    Some(k) => k.local == if k.is_html_in_html_doc { lower } else { name },
                    None => {
                        let expected = if element.is_html_in_html_doc(ctx.is_html_document) {
                            lower
                        } else {
                            name
                        };
                        element.local_name() == expected
                    }
                };
                if !matched {
                    return None;
                }
            }
            Op::Class { exact, lower } => {
                let matched = match keys {
                    Some(k) => {
                        if ctx.is_quirks {
                            k.classes.iter().any(|c| c.lower == lower)
                        } else {
                            k.classes.iter().any(|c| c.name == exact)
                        }
                    }
                    None => element.has_class(exact, lower, ctx.is_quirks),
                };
                if !matched {
                    return None;
                }
            }
            Op::Id(str_idx) => {
                let target = &store.strings[str_idx as usize];
                let matched = if !ctx.is_quirks
                    && let Some(k) = keys
                {
                    target.addr != 0 && k.id_addr == Some(target.addr)
                } else {
                    element.matches_id(target.addr, &target.text, ctx.is_quirks)
                };
                if !matched {
                    return None;
                }
            }
            Op::HtmlNamespace => {
                let matched = match keys {
                    Some(k) => k.is_html_ns,
                    None => element.namespace() == names::HTML_NAMESPACE,
                };
                if !matched {
                    return None;
                }
            }
            Op::Namespace(ns) => {
                let matched = match keys {
                    Some(k) if ns == names::SVG_NAMESPACE => k.is_svg_ns,
                    _ => element.namespace() == ns,
                };
                if !matched {
                    return None;
                }
            }
            Op::AttrExistsNoNs { local, lower } => {
                let expected =
                    if local == lower || element.is_html_in_html_doc(ctx.is_html_document) {
                        lower
                    } else {
                        local
                    };
                if !element.has_attr(Some(names::NONE), expected) {
                    return None;
                }
            }
            Op::AttrExistsOther(idx) => {
                let data = store.attr_exists_other[idx as usize];
                let expected = if data.local == data.lower
                    || element.is_html_in_html_doc(ctx.is_html_document)
                {
                    data.lower
                } else {
                    data.local
                };
                if !element.has_attr(data.ns, expected) {
                    return None;
                }
            }
            Op::AttrMatch(idx) => {
                let data = store.attr_matches[idx as usize];
                let expected = if data.local == data.lower
                    || element.is_html_in_html_doc(ctx.is_html_document)
                {
                    data.lower
                } else {
                    data.local
                };
                let case = match data.case {
                    ParsedCaseSensitivity::CaseSensitive
                    | ParsedCaseSensitivity::ExplicitCaseSensitive => {
                        CaseSensitivity::CaseSensitive
                    }
                    ParsedCaseSensitivity::AsciiCaseInsensitive => {
                        CaseSensitivity::AsciiCaseInsensitive
                    }
                    ParsedCaseSensitivity::AsciiCaseInsensitiveIfInHtmlElementInHtmlDocument => {
                        if element.is_html_in_html_doc(ctx.is_html_document) {
                            CaseSensitivity::AsciiCaseInsensitive
                        } else {
                            CaseSensitivity::CaseSensitive
                        }
                    }
                };
                let value = &store.strings[data.value_str_idx as usize];
                if !element.attr_matches(data.ns, expected, data.op, &value.text, value.addr, case)
                {
                    return None;
                }
            }
            Op::SimplePseudo {
                pc,
                state_bits,
                flags,
            } => {
                // WHATWG quirks-mode `:hover` / `:active` quirk: checked before
                // recording `state_dependencies` (matching `selectors` 0.40).
                if ctx.is_quirks
                    && (flags & PSEUDO_FLAG_QUIRKS_HOVER_ACTIVE_ONLY != 0)
                    && !ctx.is_nested()
                    && !(rightmost && ctx.mode == MatchMode::ForStatelessPseudoElement)
                    && !element.is_link()
                {
                    return None;
                }
                if S::NEEDS_STATE_DEPS && state_bits != 0 && ctx.outside_has() {
                    sink.record_state_dep(element, state_bits);
                }
                let matched = if ctx.has_forced_pseudo_classes
                    && let Some(forced) = element.forced_pseudo_class(&pc.to_pseudo_class())
                {
                    forced
                } else {
                    element.matches_simple_pseudo_class(pc)
                };
                if !matched {
                    return None;
                }
            }
            Op::Lang(idx) => {
                if !element.matches_lang(&store.langs[idx as usize]) {
                    return None;
                }
            }
            Op::Dir { rtl, valid } => {
                if S::NEEDS_STATE_DEPS && ctx.outside_has() {
                    sink.record_state_dep(element, AttributeChanges::DIRECTIONALITY);
                }
                if !valid || !element.matches_dir(rtl) {
                    return None;
                }
            }
            Op::Root => {
                if !element.is_root() {
                    return None;
                }
            }
            Op::Empty => {
                if S::NEEDS_FLAGS && ctx.outside_has() {
                    sink.apply_selector_flags(element, ElementSelectorFlags::HAS_EMPTY_SELECTOR);
                }
                if !element.is_empty() {
                    return None;
                }
            }
            Op::Scope => {
                let matched = match ctx.scope_element {
                    Some(scope) => element.id() == scope,
                    None => element.is_root(),
                };
                if !matched {
                    return None;
                }
            }
            Op::Nth(idx) => {
                let nth = store.nths[idx as usize];
                if !match_nth(store, nth, element, ctx, sink, rightmost) {
                    return None;
                }
            }
            Op::Is(list_idx) => {
                ctx.nesting_level = ctx.nesting_level.saturating_add(1);
                let matched = match_selector_list(store, list_idx, element, ctx, sink, rightmost);
                ctx.nesting_level = ctx.nesting_level.saturating_sub(1);
                if !matched {
                    return None;
                }
            }
            Op::Not(list_idx) => {
                ctx.nesting_level = ctx.nesting_level.saturating_add(1);
                let matched = match_selector_list(store, list_idx, element, ctx, sink, rightmost);
                ctx.nesting_level = ctx.nesting_level.saturating_sub(1);
                if matched {
                    return None;
                }
            }
            Op::Host(sub_idx) => {
                if ctx.current_host != Some(element.id()) {
                    return None;
                }
                if sub_idx != HOST_NO_SELECTOR {
                    let (s_start, s_len) = store.sub_selectors[sub_idx as usize];
                    let s_end = (s_start as usize).saturating_add(usize::from(s_len));
                    let prev_f = ctx.featureless;
                    ctx.featureless = false;
                    ctx.nesting_level = ctx.nesting_level.saturating_add(1);
                    let matched = match_complex(
                        store,
                        s_start as usize,
                        s_end,
                        element,
                        ctx,
                        sink,
                        rightmost,
                    ) == ComplexResult::Matched;
                    ctx.nesting_level = ctx.nesting_level.saturating_sub(1);
                    ctx.featureless = prev_f;
                    if !matched {
                        return None;
                    }
                }
            }
            Op::Slotted(sub_idx) => {
                if element.is_html_slot_element() {
                    return None;
                }
                let (s_start, s_len) = store.sub_selectors[sub_idx as usize];
                let s_end = (s_start as usize).saturating_add(usize::from(s_len));
                ctx.nesting_level = ctx.nesting_level.saturating_add(1);
                let matched = match_complex(
                    store,
                    s_start as usize,
                    s_end,
                    element,
                    ctx,
                    sink,
                    rightmost,
                ) == ComplexResult::Matched;
                ctx.nesting_level = ctx.nesting_level.saturating_sub(1);
                if !matched {
                    return None;
                }
            }
            Op::ShadowPseudoId(str_idx) => {
                if ctx.mode != MatchMode::ShadowPart {
                    return None;
                }
                let id = &store.strings[str_idx as usize].text;
                if !element.matches_shadow_pseudo_id(id) {
                    return None;
                }
            }
            Op::SelectionPseudo => {
                if ctx.mode != MatchMode::Selection {
                    return None;
                }
            }
            Op::Has(has_idx) => {
                if !match_has(store, has_idx, element, ctx, sink, rightmost) {
                    return None;
                }
            }
            Op::RelativeAnchor => {
                if let Some(anchor) = ctx.relative_anchor
                    && element.id() != anchor
                {
                    return None;
                }
            }
            Op::MarkLaterSiblings => {
                if S::NEEDS_FLAGS && !ctx.featureless && ctx.outside_has() {
                    sink.apply_selector_flags(
                        element,
                        ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS,
                    );
                }
            }
            Op::Never => return None,
        }
        pos = pos.saturating_add(1);
    }
    Some(pos)
}

#[inline]
fn match_selector_list<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    list_idx: u32,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> bool {
    let (sub_start, sub_len) = store.lists[list_idx as usize];
    for offset in 0..usize::from(sub_len) {
        let (s_start, s_len) = store.sub_selectors[(sub_start as usize).saturating_add(offset)];
        let s_end = (s_start as usize).saturating_add(usize::from(s_len));
        if match_complex(
            store,
            s_start as usize,
            s_end,
            element,
            ctx,
            sink,
            rightmost,
        ) == ComplexResult::Matched
        {
            return true;
        }
    }
    false
}

fn match_nth<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    nth: NthOp,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> bool {
    let has_selectors = nth.selectors_list != u32::MAX;
    if has_selectors {
        ctx.nesting_level = ctx.nesting_level.saturating_add(1);
        let matched = match_nth_inner(
            store,
            nth.data,
            nth.selectors_list,
            element,
            ctx,
            sink,
            rightmost,
        );
        ctx.nesting_level = ctx.nesting_level.saturating_sub(1);
        matched
    } else {
        match_nth_inner(store, nth.data, u32::MAX, element, ctx, sink, rightmost)
    }
}

fn match_nth_inner<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    nth_data: NthSelectorData,
    selectors_list: u32,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> bool {
    let has_selectors = selectors_list != u32::MAX;
    let selectors_match =
        !has_selectors || match_selector_list(store, selectors_list, element, ctx, sink, rightmost);

    let NthSelectorData { ty, an_plus_b, .. } = nth_data;
    let is_of_type = ty.is_of_type();
    if ty.is_only() {
        return match_nth_inner(
            store,
            NthSelectorData::first(is_of_type),
            selectors_list,
            element,
            ctx,
            sink,
            rightmost,
        ) && match_nth_inner(
            store,
            NthSelectorData::last(is_of_type),
            selectors_list,
            element,
            ctx,
            sink,
            rightmost,
        );
    }

    let is_from_end = ty.is_from_end();
    let is_edge = nth_data.is_simple_edge() && !has_selectors;

    if S::NEEDS_FLAGS && ctx.outside_has() {
        let mut flags = if is_edge {
            ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR
        } else if is_from_end {
            ElementSelectorFlags::HAS_SLOW_SELECTOR
        } else {
            ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS
        };
        flags |= if has_selectors {
            ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF
        } else {
            ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH
        };
        sink.apply_selector_flags(element, flags);
    }

    if !selectors_match {
        return false;
    }

    // O(1) precomputed sibling index fast path (for flat-tree elements),
    // covering both `:first-child`/`:last-child`/`:only-child` edge checks and
    // `:nth-child`/`:nth-last-child` without touching sibling links or caches.
    if !is_of_type
        && !has_selectors
        && let Some((from_start, from_end)) = element.sibling_element_index()
    {
        return if is_edge {
            if is_from_end {
                from_end == 1
            } else {
                from_start == 1
            }
        } else {
            an_plus_b.matches_index(if is_from_end { from_end } else { from_start })
        };
    }

    if is_edge {
        return if is_from_end {
            element.next_sibling_element()
        } else {
            element.prev_sibling_element()
        }
        .is_none();
    }

    let store_addr = std::ptr::from_ref(store).addr();
    let index = if has_selectors {
        if ctx.scope_element.is_none() {
            let key = (element.id(), store_addr, selectors_list, is_from_end);
            if let Some(&cached) = ctx.caches.nth_of_index.get(&key) {
                cached
            } else {
                let computed = nth_child_index(
                    store,
                    store_addr,
                    element,
                    selectors_list,
                    false,
                    is_from_end,
                    ctx,
                    sink,
                    rightmost,
                );
                ctx.caches.nth_of_index.insert(key, computed);
                computed
            }
        } else {
            nth_child_index(
                store,
                store_addr,
                element,
                selectors_list,
                false,
                is_from_end,
                ctx,
                sink,
                rightmost,
            )
        }
    } else {
        let kind_bits = u8::from(is_from_end) | (u8::from(is_of_type) << 1);
        let key = (element.id(), kind_bits);
        if let Some(&cached) = ctx.caches.nth_index.get(&key) {
            cached
        } else {
            let computed = nth_child_index(
                store,
                store_addr,
                element,
                u32::MAX,
                is_of_type,
                is_from_end,
                ctx,
                sink,
                rightmost,
            );
            ctx.caches.nth_index.insert(key, computed);
            computed
        }
    };

    an_plus_b.matches_index(index)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threads bytecode store identity, element, nth mode flags, and caches"
)]
fn nth_child_index<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    store_addr: usize,
    element: E,
    selectors_list: u32,
    is_of_type: bool,
    is_from_end: bool,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> i32 {
    let has_selectors = selectors_list != u32::MAX;
    let kind_bits = u8::from(is_from_end) | (u8::from(is_of_type) << 1);

    // When scanning from the right (`:nth-last-*`), try looking left for an
    // earlier sibling already in the cache (mirrors Gecko / `selectors`).
    if is_from_end {
        let cache_non_empty = if has_selectors {
            ctx.scope_element.is_none() && !ctx.caches.nth_of_index.is_empty()
        } else {
            !ctx.caches.nth_index.is_empty()
        };
        if cache_non_empty {
            let mut delta: i32 = 1;
            let mut curr = element;
            while let Some(prev) = curr.prev_sibling_element() {
                curr = prev;
                let counts = if is_of_type {
                    element.is_same_type(curr)
                } else if has_selectors {
                    match_selector_list(store, selectors_list, curr, ctx, sink, rightmost)
                } else {
                    true
                };
                if !counts {
                    continue;
                }
                let cached = if has_selectors {
                    ctx.caches
                        .nth_of_index
                        .get(&(curr.id(), store_addr, selectors_list, true))
                        .copied()
                } else {
                    ctx.caches.nth_index.get(&(curr.id(), kind_bits)).copied()
                };
                if let Some(prev_idx) = cached {
                    return prev_idx.saturating_sub(delta);
                }
                delta = delta.saturating_add(1);
            }
        }
    }

    let mut index: i32 = 1;
    let mut curr = element;
    loop {
        let next = if is_from_end {
            curr.next_sibling_element()
        } else {
            curr.prev_sibling_element()
        };
        let Some(sibling) = next else {
            break;
        };
        curr = sibling;
        let counts = if is_of_type {
            element.is_same_type(curr)
        } else if has_selectors {
            match_selector_list(store, selectors_list, curr, ctx, sink, rightmost)
        } else {
            true
        };
        if !counts {
            continue;
        }
        if !is_from_end {
            let cached = if has_selectors {
                ctx.scope_element
                    .is_none()
                    .then(|| {
                        ctx.caches
                            .nth_of_index
                            .get(&(curr.id(), store_addr, selectors_list, false))
                            .copied()
                    })
                    .flatten()
            } else {
                ctx.caches.nth_index.get(&(curr.id(), kind_bits)).copied()
            };
            if let Some(prev_idx) = cached {
                return prev_idx.saturating_add(index);
            }
        }
        index = index.saturating_add(1);
    }
    index
}

fn match_has<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    has_idx: u32,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> bool {
    if ctx.relative_anchor.is_some() {
        return false;
    }
    if S::NEEDS_FLAGS {
        let flag = if rightmost && !ctx.in_scope_prelude {
            ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
        } else {
            ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT
        };
        sink.apply_selector_flags(element, flag);
    }

    let store_addr = std::ptr::from_ref(store).addr();
    let (rel_start, rel_len) = store.has_lists[has_idx as usize];
    ctx.relative_anchor = Some(element.id());
    ctx.nesting_level = ctx.nesting_level.saturating_add(1);
    let mut matched_any = false;
    let can_cache = ctx.scope_element.is_none();
    for offset in 0..usize::from(rel_len) {
        let rel_idx = rel_start.saturating_add(u32::try_from(offset).unwrap_or(0));
        let cache_key = (element.id(), store_addr, rel_idx);
        if can_cache && let Some(&cached) = ctx.caches.has_results.get(&cache_key) {
            if cached {
                matched_any = true;
                break;
            }
            continue;
        }
        let rel = store.has_relatives[rel_idx as usize];
        let matched = match_relative_selector(store, rel, element, ctx, sink, rightmost);
        if can_cache {
            ctx.caches.has_results.insert(cache_key, matched);
        }
        if matched {
            matched_any = true;
            break;
        }
    }
    ctx.nesting_level = ctx.nesting_level.saturating_sub(1);
    ctx.relative_anchor = None;
    matched_any
}

fn match_relative_selector<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    rel: CompiledRelative,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> bool {
    let s_start = rel.op_start as usize;
    let s_end = s_start.saturating_add(usize::from(rel.op_len));
    if rel.hint.is_descendant_direction() {
        if S::NEEDS_FLAGS {
            sink.apply_selector_flags(
                element,
                ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR,
            );
        }
        let mut child = element.first_element_child();
        while let Some(el) = child {
            if S::NEEDS_FLAGS {
                sink.apply_selector_flags(
                    el,
                    ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR,
                );
            }
            let mut matched = match_complex(store, s_start, s_end, el, ctx, sink, rightmost)
                == ComplexResult::Matched;
            if !matched && rel.hint.is_subtree() {
                matched = match_relative_subtree(store, s_start, s_end, el, ctx, sink, rightmost);
            }
            if matched {
                return true;
            }
            child = el.next_sibling_element();
        }
    } else {
        if S::NEEDS_FLAGS {
            sink.apply_selector_flags(
                element,
                ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING,
            );
        }
        let sibling_flag = if rel.hint.is_subtree() {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING
        } else {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING
        };
        let mut sibling = element.next_sibling_element();
        while let Some(el) = sibling {
            if S::NEEDS_FLAGS {
                sink.apply_selector_flags(el, sibling_flag);
            }
            let matched = if rel.hint.is_subtree() {
                match_relative_subtree(store, s_start, s_end, el, ctx, sink, rightmost)
            } else {
                match_complex(store, s_start, s_end, el, ctx, sink, rightmost)
                    == ComplexResult::Matched
            };
            if matched {
                return true;
            }
            if rel.hint.is_next_sibling() {
                break;
            }
            sibling = el.next_sibling_element();
        }
    }
    false
}

fn match_relative_subtree<E: MatchElement, S: MatchSink<E>>(
    store: &BytecodeStore,
    s_start: usize,
    s_end: usize,
    element: E,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    rightmost: bool,
) -> bool {
    let mut current = element.first_element_child();
    while let Some(el) = current {
        if S::NEEDS_FLAGS {
            sink.apply_selector_flags(
                el,
                ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR,
            );
        }
        if match_complex(store, s_start, s_end, el, ctx, sink, rightmost) == ComplexResult::Matched
            || match_relative_subtree(store, s_start, s_end, el, ctx, sink, rightmost)
        {
            return true;
        }
        current = el.next_sibling_element();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_is_compact_and_bytecode_store_is_send_sync() {
        assert_eq!(std::mem::size_of::<Op>(), 12);
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<BytecodeStore>();
    }

    /// The way back to the anchor isn't walked where the search came by it.
    #[test]
    fn a_lone_compound_in_has_isnt_led_back_to_its_anchor() {
        let searched = |selector: &str| {
            let list = css::selector::parse_selector_list(selector).unwrap();
            let mut store = BytecodeStore::default();
            store
                .compile_selector(&list.slice()[0], 0, false, BucketKeyHint::None, &mut |_| 0)
                .unwrap();
            let [relative] = store.has_relatives[..] else {
                panic!("one relative selector");
            };
            let start = relative.op_start as usize;
            let ops = &store.ops[start..start + usize::from(relative.op_len)];
            ops.iter()
                .any(|op| op.is_combinator() || *op == Op::RelativeAnchor)
        };
        for lone in [
            "~ .a",
            "+ .a.b",
            "> .a",
            ".a",
            ":is(.a .b)",
            "~ :not(.a ~ .b)",
        ] {
            assert!(!searched(&format!("p:has({lone})")), "{lone}");
        }
        for more in ["~ .a .b", "~ .a ~ .b", "> .a > .b", ".a .b", "+ .a + .b"] {
            assert!(searched(&format!("p:has({more})")), "{more}");
        }
    }
}
