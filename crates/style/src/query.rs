//! `querySelector`, `querySelectorAll`, `matches` and `closest` on the new
//! DOM (Blink's `SelectorQuery`): a selector list parsed and compiled once a
//! thread and kept (Blink's `SelectorQueryCache`), its names numbered on the
//! thread and its selectors compiled into flat bytecode ([`BytecodeStore`]).
//!
//! A lone `#id` in a connected standards-mode document resolves in O(1) via
//! `Cx::element_by_id`. Single selectors joined by descendant or child
//! combinators walk top-down compound by compound (Blink's
//! `SelectorQuery::MatchCompound`), with a zero-allocation specialized walk
//! for single-compound queries, interned address comparisons for `#id`,
//! `.class`, and `[attr="val"]`, and read-only class scanning on stale class
//! lists (`Cx::has_class_without_alloc`). All other matching (`matches`,
//! `closest`, complex combinators, pseudo-classes, and selector lists) runs
//! directly on the unified bytecode matcher with [`NoopSink`] and subject-level
//! subtree bloom pruning, avoiding `SelectorCaches` and `MatchingContext`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use css::selector::Impl;
use dom::{Cx, DomString, NameId, NodeKind, NodeRef, QuirksMode, names};
use rustc_hash::FxHashMap;
use selectors::Element as _;
use selectors::attr::{AttrSelectorOperator, ParsedCaseSensitivity};
use selectors::matching::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags,
    QuirksMode as SelectorsQuirksMode, SelectorCaches, matches_selector_list,
};
use selectors::parser::{Combinator, Component, Selector, SelectorList};
use smallvec::SmallVec;

use crate::matcher::{
    BucketKeyHint, BytecodeStore, MatchCaches, MatchContext, MatchMode, NoopSink, match_compiled,
};
use crate::selector::{DomMatchElement, StyleElement};

/// How many parsed lists a thread keeps (Blink's `SelectorQueryCache` keeps
/// 256 a document): past it, they all go.
const CACHE_SIZE: usize = 256;

thread_local! {
    /// In a `RefCell`: a thread's, reached by every query with nothing to
    /// borrow it from; borrowed only to find or keep a list, which calls
    /// out to nothing.
    static CACHE: RefCell<FxHashMap<String, Rc<SelectorQuery>>> =
        RefCell::new(FxHashMap::default());
}

/// A parsed selector list, its names numbered on its thread, compiled into
/// flat bytecode, with fast paths for lone `#id`, compound walks, and subject
/// subtree bloom pruning.
pub struct SelectorQuery {
    /// Retained for debug-build cross-checks and bytecode overflow fallback.
    list: SelectorList<Impl>,
    serial: u32,
    /// Unified compiled selector bytecode evaluated with [`NoopSink`].
    bytecode: BytecodeStore,
    /// Keeps interned `DomString` values alive while `bytecode.strings` and
    /// `compounds` reference their addresses.
    _pinned_values: Vec<DomString>,
    /// Bytecode `(start, len)` for each non-pseudo-element selector in `list`;
    /// `None` only on `u16` length overflow fallback to `selectors::matching`.
    compiled: Option<SmallVec<[(u32, u16); 2]>>,
    /// `#id` alone: in a connected standards-mode document, found by its table.
    id: Option<String>,
    /// Compound-by-compound fast walk for a single selector joined by ` ` / `>`.
    compounds: Option<Compounds>,
    /// Intersection of top-level subject-compound subtree bloom requirements
    /// `(with_classes, without_classes)` across all non-pseudo-element selectors
    /// in `list` (used by the general walk when `compounds` is `None`).
    list_bloom: (u32, u32),
    /// Whether any selector in `list` references `:valid`, `:invalid`,
    /// `:user-valid`, or `:user-invalid` (including nested selector lists), so
    /// selector APIs flush pending `<input pattern>` checks before matching.
    uses_validity: bool,
    /// How many evaluations of this query fell back to `selectors::matching`
    /// on bytecode overflow (expected 0; for tests).
    fallback_matches: Cell<u64>,
}

/// A list of one selector whose compounds are joined by descendant or
/// child combinators (Blink's `SelectorQuery::BuildCompounds`): each
/// compound's id, type, class and exact attribute, the leftmost first,
/// the subject last. A compound needs no more than what it keeps of its
/// simple selectors: what it doesn't keep (another class, a pseudo-class,
/// an attribute matched otherwise), and a child combinator taken as a
/// descendant one, leave the bytecode full match of each element they find
/// (`full`).
struct Compounds {
    compounds: SmallVec<[Compound; 4]>,
    /// What a subtree's bloom filter (`Cx::subtree_bloom`) must have for
    /// its elements to match from each compound on: the bits of the
    /// attribute names and classes of that compound and those after it
    /// (Blink's `Compound::selector_filter`); without the classes', for a
    /// document in quirks mode (whose classes match without case).
    needs: SmallVec<[(u32, u32); 4]>,
    full: bool,
}

/// One compound's simple selectors that need no matching context (Blink's
/// `SelectorQuery::Compound`), comparing pre-interned numbers and addresses.
#[derive(Default)]
struct Compound {
    /// `(interned_addr, text)` for `#id`.
    id: Option<(usize, Box<str>)>,
    /// The type as written and ASCII lowercase (an HTML element in an HTML
    /// document matches the latter).
    tag: Option<(NameId, NameId)>,
    /// `(exact, lower, text, interned_addr_without_whitespace)` for `.class`.
    class: Option<(NameId, NameId, Box<str>, usize)>,
    /// `[name="value"]`, `[name="value" i]`: `(local, val_addr, wanted, ascii_ci)`.
    attribute: Option<(NameId, usize, Box<str>, bool)>,
    /// The bloom bits of the attribute names its simple selectors need
    /// (those it keeps and the others), and of its classes.
    attribute_bits: u32,
    class_bits: u32,
}

/// The document's modes a walk matches in: its root's document's.
#[derive(Clone, Copy)]
struct Modes {
    quirks: bool,
    html: bool,
}

impl SelectorQuery {
    /// `text` parsed (a thread keeps what it parsed); `None` if it isn't a
    /// valid selector list (the DOM's `SyntaxError`).
    pub fn parse(text: &str) -> Option<Rc<Self>> {
        if let Some(kept) = CACHE.with_borrow(|cache| cache.get(text).cloned()) {
            return Some(kept);
        }
        let list = css::selector::parse_selector_list(text)?;
        let serial = names::thread_serial();
        for selector in list.slice() {
            crate::rule_index::number_names(selector, serial);
        }
        let mut pinned_values = Vec::new();
        let mut bytecode = BytecodeStore::default();
        let mut compiled: Option<SmallVec<[(u32, u16); 2]>> = Some(SmallVec::new());
        {
            let mut intern = |value: &str| pin_value(&mut pinned_values, value);
            for selector in list.slice() {
                // Pseudo-element selectors never match any DOM element in
                // `querySelector*` / `matches` / `closest`.
                if selector.pseudo_element().is_some() {
                    continue;
                }
                if let Some(ranges) = &mut compiled {
                    match bytecode.compile_selector(
                        selector,
                        serial,
                        false,
                        BucketKeyHint::None,
                        &mut intern,
                    ) {
                        Some(range) => ranges.push((range.start, range.len)),
                        None => compiled = None,
                    }
                }
            }
        }
        let id = lone_id(&list);
        let compounds = Compounds::of(&list, &mut pinned_values);
        let list_bloom = selector_list_subject_bloom(&list);
        let uses_validity = list.slice().iter().any(|selector| {
            selector.pseudo_element().is_none()
                && selector.iter_raw_match_order().any(|component| {
                    crate::invalidation::nests(component, |c| {
                        matches!(
                            c,
                            selectors::parser::Component::NonTSPseudoClass(
                                css::selector::PseudoClass::Valid
                                    | css::selector::PseudoClass::Invalid
                                    | css::selector::PseudoClass::UserValid
                                    | css::selector::PseudoClass::UserInvalid
                            )
                        )
                    })
                })
        });
        let query = Rc::new(Self {
            list,
            serial,
            bytecode,
            _pinned_values: pinned_values,
            compiled,
            id,
            compounds,
            list_bloom,
            uses_validity,
            fallback_matches: Cell::new(0),
        });
        CACHE.with_borrow_mut(|cache| {
            if cache.len() >= CACHE_SIZE {
                cache.clear();
            }
            cache.insert(text.to_owned(), query.clone());
        });
        Some(query)
    }

    /// Whether any non-pseudo-element selector in this query inspects `:valid`
    /// or `:invalid`.
    #[inline(always)]
    pub fn uses_validity(&self) -> bool {
        self.uses_validity
    }

    /// How many evaluations of this query fell back to `selectors::matching`
    /// on bytecode overflow (expected 0; for tests).
    pub fn fallback_matches_for_testing(&self) -> u64 {
        self.fallback_matches.get()
    }

    /// Whether every selector in this query targets a pseudo-element and can
    /// therefore never match any DOM element.
    #[inline(always)]
    fn never_matches(&self) -> bool {
        self.compiled.as_ref().is_some_and(SmallVec::is_empty)
    }

    /// `querySelector`: the first element in tree order in `root`'s
    /// subtree (not `root` itself) that matches.
    pub fn query_first<'gc>(&self, cx: &Cx<'_, 'gc>, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if self.never_matches() {
            return None;
        }
        if let Some(id) = &self.id
            && cx.kind(root) == NodeKind::Document
            && cx.is_connected(root)
            && !modes(cx, root).quirks
        {
            return cx.element_by_id(root, id);
        }
        let mut found = None;
        self.walk(cx, root, |element| {
            found = Some(element);
            false
        });
        found
    }

    /// `querySelectorAll`: every element `query_first` would find first,
    /// in tree order.
    pub fn query_all<'gc>(&self, cx: &Cx<'_, 'gc>, root: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        if self.never_matches() {
            return Vec::new();
        }
        let mut found = Vec::new();
        self.walk(cx, root, |element| {
            found.push(element);
            true
        });
        found
    }

    /// `matches`: whether `element` matches, `:scope` being it.
    pub fn matches<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
        if self.never_matches() {
            return false;
        }
        let modes = modes(cx, element);
        if let Some(compounds) = &self.compounds
            && !compounds.full
            && compounds.compounds.len() == 1
        {
            let matched = compounds.compounds[0].matches(cx, element, modes);
            #[cfg(debug_assertions)]
            debug_assert_eq!(
                matched,
                self.debug_matches_list(cx, element, Some(element), modes),
                "single-compound matches() diverged from matches_selector_list"
            );
            return matched;
        }
        let mut caches = MatchCaches::default();
        let mut ctx = self.match_context(cx, Some(element), modes, &mut caches);
        self.eval_compiled(cx, element, Some(element), modes, &mut ctx)
    }

    /// `closest`: `element` or its nearest ancestor element that matches,
    /// `:scope` being `element`.
    pub fn closest<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if self.never_matches() {
            return None;
        }
        let modes = modes(cx, element);
        if let Some(compounds) = &self.compounds
            && !compounds.full
            && compounds.compounds.len() == 1
        {
            let compound = &compounds.compounds[0];
            let mut at = Some(element);
            while let Some(node) = at.filter(|node| cx.kind(*node) == NodeKind::Element) {
                let matched = compound.matches(cx, node, modes);
                #[cfg(debug_assertions)]
                debug_assert_eq!(
                    matched,
                    self.debug_matches_list(cx, node, Some(element), modes),
                    "single-compound closest() diverged from matches_selector_list"
                );
                if matched {
                    return Some(node);
                }
                at = cx.parent(node);
            }
            return None;
        }
        let mut caches = MatchCaches::default();
        let mut ctx = self.match_context(cx, Some(element), modes, &mut caches);
        let mut at = Some(element);
        while let Some(node) = at.filter(|node| cx.kind(*node) == NodeKind::Element) {
            if self.eval_compiled(cx, node, Some(element), modes, &mut ctx) {
                return Some(node);
            }
            at = cx.parent(node);
        }
        None
    }

    /// Each element below `root` in tree order that matches, to `found`
    /// until it says to stop.
    fn walk<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        root: NodeRef<'gc>,
        mut found: impl FnMut(NodeRef<'gc>) -> bool,
    ) {
        let modes = modes(cx, root);
        let scope = (cx.kind(root) == NodeKind::Element).then_some(root);
        if let Some(compounds) = &self.compounds {
            if compounds.compounds.len() == 1 {
                let compound = &compounds.compounds[0];
                let need = compounds.need_at(0, modes);
                if !compounds.full {
                    self.walk_single_compound(
                        cx,
                        root,
                        scope,
                        modes,
                        compound,
                        need,
                        false,
                        |_| true,
                        found,
                    );
                } else {
                    let mut caches = MatchCaches::default();
                    let mut ctx = self.match_context(cx, scope, modes, &mut caches);
                    self.walk_single_compound(
                        cx,
                        root,
                        scope,
                        modes,
                        compound,
                        need,
                        true,
                        |node| {
                            record_full_match();
                            self.eval_compiled(cx, node, scope, modes, &mut ctx)
                        },
                        found,
                    );
                }
                return;
            }
            if !compounds.full {
                self.walk_multi_compound(cx, root, scope, modes, compounds, |_| true, found);
            } else {
                let mut caches = MatchCaches::default();
                let mut ctx = self.match_context(cx, scope, modes, &mut caches);
                self.walk_multi_compound(
                    cx,
                    root,
                    scope,
                    modes,
                    compounds,
                    |node| {
                        record_full_match();
                        self.eval_compiled(cx, node, scope, modes, &mut ctx)
                    },
                    found,
                );
            }
            return;
        }

        // General walk for sibling combinators (`+`, `~`) and multi-selector
        // lists: prune subtrees via the subject bloom intersection (`list_bloom`)
        // and evaluate compiled bytecode with `NoopSink`.
        let need = if modes.quirks {
            self.list_bloom.1
        } else {
            self.list_bloom.0
        };
        if need != 0 && cx.kind(root) == NodeKind::Element && !has(cx.subtree_bloom(root), need) {
            self.check_skipped(cx, root, root, scope, modes);
            return;
        }
        let mut caches = MatchCaches::default();
        let mut ctx = self.match_context(cx, scope, modes, &mut caches);
        let mut at = cx.first_child(root);
        while let Some(node) = at {
            if cx.kind(node) == NodeKind::Element {
                let skip = need != 0 && !has(cx.subtree_bloom(node), need);
                if skip {
                    self.check_skipped(cx, node, root, scope, modes);
                } else {
                    record_full_match();
                    let matched = self.eval_compiled(cx, node, scope, modes, &mut ctx);
                    if matched && !found(node) {
                        return;
                    }
                    if let Some(child) = cx.first_child(node) {
                        at = Some(child);
                        continue;
                    }
                }
            }
            at = next_sibling_or_ancestor(cx, node, root);
        }
    }

    /// Zero-allocation iterative walk for a single-compound selector (no
    /// `levels` stack, no `matched_above` ancestor walk, skips non-elements).
    #[expect(
        clippy::too_many_arguments,
        reason = "internal walk threads query state, compound filter, bloom mask, and callbacks"
    )]
    fn walk_single_compound<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        root: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
        compound: &Compound,
        need: u32,
        full: bool,
        mut match_full: impl FnMut(NodeRef<'gc>) -> bool,
        mut found: impl FnMut(NodeRef<'gc>) -> bool,
    ) {
        if need != 0 && cx.kind(root) == NodeKind::Element && !has(cx.subtree_bloom(root), need) {
            self.check_skipped(cx, root, root, scope, modes);
            return;
        }
        let mut at = cx.first_child(root);
        while let Some(node) = at {
            if cx.kind(node) == NodeKind::Element {
                let skip = need != 0 && !has(cx.subtree_bloom(node), need);
                if skip {
                    self.check_skipped(cx, node, root, scope, modes);
                } else {
                    if cfg!(debug_assertions) {
                        COMPOUND_ELEMENTS.set(COMPOUND_ELEMENTS.get().wrapping_add(1));
                    }
                    let matched = compound.matches(cx, node, modes) && (!full || match_full(node));
                    #[cfg(debug_assertions)]
                    debug_assert_eq!(
                        matched,
                        self.debug_matches_list(cx, node, scope, modes),
                        "single-compound walk diverged from matches_selector_list"
                    );
                    if matched && !found(node) {
                        return;
                    }
                    if let Some(child) = cx.first_child(node) {
                        at = Some(child);
                        continue;
                    }
                }
            }
            at = next_sibling_or_ancestor(cx, node, root);
        }
    }

    /// Top-down compound-by-compound walk for a multi-compound selector joined
    /// by descendant/child combinators (Blink's `SelectorQuery::MatchCompound`),
    /// using stack-allocated `SmallVec`s for ancestor/level tracking.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal walk threads query state, compounds, and callbacks"
    )]
    fn walk_multi_compound<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        root: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
        compounds: &Compounds,
        mut match_full: impl FnMut(NodeRef<'gc>) -> bool,
        mut found: impl FnMut(NodeRef<'gc>) -> bool,
    ) {
        let subject = compounds.compounds.len().saturating_sub(1);
        let mut next = compounds.matched_above(cx, root, modes);
        let root_need = compounds.need_at(next, modes);
        if root_need != 0
            && cx.kind(root) == NodeKind::Element
            && !has(cx.subtree_bloom(root), root_need)
        {
            self.check_skipped(cx, root, root, scope, modes);
            return;
        }
        let mut levels: SmallVec<[usize; 32]> = SmallVec::new();
        let mut at = cx.first_child(root);
        while let Some(node) = at {
            if cx.kind(node) == NodeKind::Element {
                let need = compounds.need_at(next, modes);
                let skip = need != 0 && !has(cx.subtree_bloom(node), need);
                if skip {
                    self.check_skipped(cx, node, root, scope, modes);
                } else {
                    if cfg!(debug_assertions) {
                        COMPOUND_ELEMENTS.set(COMPOUND_ELEMENTS.get().wrapping_add(1));
                    }
                    let mut below = next;
                    let compound = &compounds.compounds[next];
                    let matched = if next == subject {
                        compound.matches(cx, node, modes) && (!compounds.full || match_full(node))
                    } else {
                        if compound.matches(cx, node, modes) {
                            below = next.saturating_add(1);
                        }
                        false
                    };
                    #[cfg(debug_assertions)]
                    debug_assert_eq!(
                        matched,
                        self.debug_matches_list(cx, node, scope, modes),
                        "multi-compound walk diverged from matches_selector_list"
                    );
                    if matched && !found(node) {
                        return;
                    }
                    if let Some(child) = cx.first_child(node) {
                        levels.push(next);
                        next = below;
                        at = Some(child);
                        continue;
                    }
                }
            }
            let mut from = node;
            at = loop {
                if let Some(sibling) = cx.next_sibling(from) {
                    break Some(sibling);
                }
                match cx.parent(from) {
                    Some(parent) if !elise::Gc::ptr_eq(parent, root) => {
                        from = parent;
                        next = levels
                            .pop()
                            .expect("a level for each element gone down from");
                    }
                    _ => break None,
                }
            };
        }
    }

    #[inline]
    fn match_context<'a, 'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
        caches: &'a mut MatchCaches<usize>,
    ) -> MatchContext<'a, 'gc, usize> {
        MatchContext {
            is_html_document: modes.html,
            is_quirks: modes.quirks,
            has_forced_pseudo_classes: cx.has_forced_pseudo_classes(),
            mode: MatchMode::Normal,
            current_host: None,
            featureless: false,
            scope_element: scope.map(DomMatchElement::node_id_addr),
            in_scope_prelude: false,
            relative_anchor: None,
            nesting_level: 0,
            subject_id: None,
            subject_keys: None,
            caches,
        }
    }

    /// Evaluates compiled bytecode for every non-pseudo-element selector in
    /// `self.list` against `element` using [`NoopSink`], falling back to
    /// `selectors::matching::matches_selector_list` only on `u16` bytecode
    /// overflow.
    #[inline]
    fn eval_compiled<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
        ctx: &mut MatchContext<'_, 'gc, usize>,
    ) -> bool {
        let matched = if let Some(ranges) = &self.compiled {
            let dom_elem = DomMatchElement::new(cx, element);
            let mut sink = NoopSink;
            ranges.iter().any(|&(start, len)| {
                let s = start as usize;
                let e = s.saturating_add(usize::from(len));
                match_compiled(&self.bytecode, s, e, false, dom_elem, ctx, &mut sink)
            })
        } else {
            self.eval_fallback(cx, element, scope, modes)
        };
        #[cfg(debug_assertions)]
        debug_assert_eq!(
            matched,
            self.debug_matches_list(cx, element, scope, modes),
            "SelectorQuery bytecode diverged from matches_selector_list"
        );
        matched
    }

    #[cold]
    #[inline(never)]
    fn eval_fallback<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
    ) -> bool {
        self.fallback_matches
            .set(self.fallback_matches.get().wrapping_add(1));
        let quirks = if modes.quirks {
            SelectorsQuirksMode::Quirks
        } else {
            SelectorsQuirksMode::NoQuirks
        };
        let mut caches = SelectorCaches::default();
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut caches,
            quirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        let style_elem = StyleElement {
            cx,
            node: element,
            serial: self.serial,
            shadow_pseudo: false,
            selection: false,
            #[cfg(debug_assertions)]
            verify_only: false,
        };
        context.scope_element = scope.map(|s| {
            StyleElement {
                node: s,
                ..style_elem
            }
            .opaque()
        });
        matches_selector_list(&self.list, &style_elem, &mut context)
    }

    /// Pure debug-only cross-check against `selectors::matching::matches_selector_list`
    /// (records no selector flags or state dependencies).
    #[cfg(debug_assertions)]
    fn debug_matches_list<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
    ) -> bool {
        let quirks = if modes.quirks {
            SelectorsQuirksMode::Quirks
        } else {
            SelectorsQuirksMode::NoQuirks
        };
        let mut caches = SelectorCaches::default();
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut caches,
            quirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        let style_elem = StyleElement {
            cx,
            node: element,
            serial: self.serial,
            shadow_pseudo: false,
            selection: false,
            verify_only: true,
        };
        context.scope_element = scope.map(|s| {
            StyleElement {
                node: s,
                ..style_elem
            }
            .opaque()
        });
        matches_selector_list(&self.list, &style_elem, &mut context)
    }

    /// In debug builds, verifies that no element in a bloom-skipped subtree
    /// (`node`'s descendants if `node == root`, else `node` and its descendants)
    /// matches `self.list` (Blink's `VerifyBloomFilterTreeConsistencyIncludingChildren`).
    fn check_skipped<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        node: NodeRef<'gc>,
        root: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
        modes: Modes,
    ) {
        #[cfg(debug_assertions)]
        {
            let mut at = if elise::Gc::ptr_eq(node, root) {
                cx.first_child(node)
            } else {
                Some(node)
            };
            while let Some(element) = at {
                if cx.kind(element) == NodeKind::Element {
                    assert!(
                        !self.debug_matches_list(cx, element, scope, modes),
                        "a subtree its bloom filter skipped has a match"
                    );
                }
                at = crate::next_in_tree_order(cx, element, node);
            }
        }
        #[cfg(not(debug_assertions))]
        let _ = (cx, node, root, scope, modes);
    }
}

/// Next sibling of `node`, or of its nearest ancestor strictly below `root`.
#[inline(always)]
fn next_sibling_or_ancestor<'gc>(
    cx: &Cx<'_, 'gc>,
    mut from: NodeRef<'gc>,
    root: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    loop {
        if let Some(sibling) = cx.next_sibling(from) {
            return Some(sibling);
        }
        match cx.parent(from) {
            Some(parent) if !elise::Gc::ptr_eq(parent, root) => from = parent,
            _ => return None,
        }
    }
}

fn pin_value(pinned: &mut Vec<DomString>, text: &str) -> usize {
    let interned = dom::intern_value(text);
    let addr = interned.addr();
    if !pinned.iter().any(|existing| existing.addr() == addr) {
        pinned.push(interned);
    }
    addr
}

thread_local! {
    /// How many elements queries' walks matched in full (not counting the
    /// debug build's checks), on this thread. Counted in debug builds only.
    static FULL_MATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many elements compound walks matched a compound against (not
    /// those a bloom filter skipped), on this thread. Debug builds only.
    static COMPOUND_ELEMENTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline(always)]
fn record_full_match() {
    if cfg!(debug_assertions) {
        FULL_MATCHES.set(FULL_MATCHES.get().wrapping_add(1));
    }
}

/// How many elements, on this thread, walks of selectors of compounds
/// matched a compound against: what tells a subtree whose bloom filter
/// misses what a selector needs is skipped. `None` in release builds. For
/// tests.
pub fn compound_elements_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| COMPOUND_ELEMENTS.get())
}

/// How many elements, on this thread, queries' walks matched in full:
/// what tells a selector of compounds is matched by them. `None` in
/// release builds. For tests.
pub fn full_matches_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| FULL_MATCHES.get())
}

/// The bloom bits a subtree needs for an attribute named `local`: none
/// for `style`, which the DOM writes back lazily and may not have counted
/// yet.
fn attribute_bits(local: &str) -> u32 {
    let local = names::intern(local);
    if local == names::local::STYLE {
        0
    } else {
        dom::attribute_bloom(local)
    }
}

/// Whether a bloom filter has every bit of `need`.
#[inline(always)]
fn has(bloom: u32, need: u32) -> bool {
    bloom & need == need
}

/// `node`'s document's modes.
#[inline]
fn modes<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> Modes {
    let document = cx.document_of(node);
    Modes {
        quirks: cx.quirks_mode(document) == QuirksMode::Quirks,
        html: cx.is_html_document(document),
    }
}

/// Top-level subject-compound subtree bloom bits `(with_classes, without_classes)`
/// for a single selector. Only the rightmost (subject) compound is guaranteed
/// to reside inside every matching descendant's subtree regardless of left
/// combinators (` `, `>`, `+`, `~`).
fn subject_bloom_of(selector: &Selector<Impl>) -> (u32, u32) {
    let mut attr_bits = 0u32;
    let mut class_bits = 0u32;
    for component in selector.iter() {
        match component {
            Component::ID(_) => attr_bits |= dom::attribute_bloom(names::ID),
            Component::AttributeInNoNamespace { local_name, .. } => {
                attr_bits |= attribute_bits(&local_name.0);
            }
            Component::AttributeInNoNamespaceExists {
                local_name_lower, ..
            } => {
                attr_bits |= attribute_bits(&local_name_lower.0);
            }
            Component::AttributeOther(attr) => {
                attr_bits |= attribute_bits(&attr.local_name_lower.0);
            }
            Component::Class(class) => {
                class_bits |= dom::class_bloom(&class.0);
            }
            _ => {}
        }
    }
    (attr_bits | class_bits, attr_bits)
}

/// Intersection of subject-compound bloom requirements across all non-pseudo
/// selectors in `list`: a subtree missing any bit in this intersection cannot
/// match any branch of the selector list.
fn selector_list_subject_bloom(list: &SelectorList<Impl>) -> (u32, u32) {
    let mut iter = list
        .slice()
        .iter()
        .filter(|selector| selector.pseudo_element().is_none())
        .map(subject_bloom_of);
    let Some(mut acc) = iter.next() else {
        return (0, 0);
    };
    for (all, no_classes) in iter {
        acc.0 &= all;
        acc.1 &= no_classes;
        if acc == (0, 0) {
            break;
        }
    }
    acc
}

/// `#id`, if `list` is that alone.
fn lone_id(list: &SelectorList<Impl>) -> Option<String> {
    let [selector] = list.slice() else {
        return None;
    };
    let mut components = selector
        .iter_raw_match_order()
        .filter(|component| !matches!(component, Component::ExplicitUniversalType));
    match (components.next(), components.next()) {
        (Some(Component::ID(id)), None) => Some(id.0.clone()),
        _ => None,
    }
}

impl Compounds {
    /// `list`'s compounds, if it is one selector whose compounds are
    /// joined by descendant or child combinators.
    fn of(list: &SelectorList<Impl>, pinned_values: &mut Vec<DomString>) -> Option<Self> {
        let [selector] = list.slice() else {
            return None;
        };
        if selector.pseudo_element().is_some() {
            return None;
        }
        let mut compounds: SmallVec<[Compound; 4]> = SmallVec::new();
        let mut current = Compound::default();
        let mut full = false;
        // The subject's compound first.
        for component in selector.iter_raw_match_order() {
            current.attribute_bits |= match component {
                Component::ID(_) => dom::attribute_bloom(names::ID),
                Component::AttributeInNoNamespace { local_name, .. } => {
                    attribute_bits(&local_name.0)
                }
                Component::AttributeInNoNamespaceExists {
                    local_name_lower, ..
                } => attribute_bits(&local_name_lower.0),
                Component::AttributeOther(attr) => attribute_bits(&attr.local_name_lower.0),
                _ => 0,
            };
            if let Component::Class(class) = component {
                current.class_bits |= dom::class_bloom(&class.0);
            }
            match component {
                Component::Combinator(Combinator::Descendant) => {
                    compounds.push(std::mem::take(&mut current));
                }
                Component::Combinator(Combinator::Child) => {
                    compounds.push(std::mem::take(&mut current));
                    full = true;
                }
                // A sibling's, a pseudo-element's, a slot's or a part's.
                Component::Combinator(_) => return None,
                Component::ExplicitUniversalType => {}
                Component::ID(id) if current.id.is_none() => {
                    let addr = pin_value(pinned_values, &id.0);
                    current.id = Some((addr, id.0.as_str().into()));
                }
                Component::LocalName(name) if current.tag.is_none() => {
                    current.tag = Some((
                        names::intern(&name.name.0),
                        names::intern(&name.lower_name.0),
                    ));
                }
                Component::Class(class) if current.class.is_none() => {
                    let exact = names::intern(&class.0);
                    let lower = if class.0.bytes().any(|b| b.is_ascii_uppercase()) {
                        names::intern(&class.0.to_ascii_lowercase())
                    } else {
                        exact
                    };
                    // An escaped class containing ASCII whitespace can never
                    // match a `split_ascii_whitespace` token; disable O(1)
                    // whole-attribute address comparison for that edge case.
                    let addr = if class.0.bytes().any(|b| b.is_ascii_whitespace()) {
                        0
                    } else {
                        pin_value(pinned_values, &class.0)
                    };
                    current.class = Some((exact, lower, class.0.as_str().into(), addr));
                }
                Component::AttributeInNoNamespace {
                    local_name,
                    operator: AttrSelectorOperator::Equal,
                    value,
                    case_sensitivity,
                } if current.attribute.is_none()
                    && !matches!(
                        case_sensitivity,
                        ParsedCaseSensitivity::AsciiCaseInsensitiveIfInHtmlElementInHtmlDocument
                    ) =>
                {
                    let insensitive =
                        *case_sensitivity == ParsedCaseSensitivity::AsciiCaseInsensitive;
                    let val_str: &str = value.as_ref();
                    let val_addr = if insensitive {
                        0
                    } else {
                        pin_value(pinned_values, val_str)
                    };
                    current.attribute = Some((
                        names::intern(&local_name.0),
                        val_addr,
                        val_str.into(),
                        insensitive,
                    ));
                }
                _ => {
                    full = true;
                }
            }
        }
        compounds.push(current);
        compounds.reverse();
        let mut needs: SmallVec<[(u32, u32); 4]> = smallvec::smallvec![(0, 0); compounds.len()];
        let mut after = (0, 0);
        for (need, compound) in needs.iter_mut().zip(&compounds).rev() {
            after.0 |= compound.attribute_bits | compound.class_bits;
            after.1 |= compound.attribute_bits;
            *need = after;
        }
        Some(Self {
            compounds,
            needs,
            full,
        })
    }

    #[inline(always)]
    fn need_at(&self, index: usize, modes: Modes) -> u32 {
        let (all, no_classes) = self.needs[index];
        if modes.quirks { no_classes } else { all }
    }

    /// The compound `root`'s descendants are to match first: past those
    /// that `root` and its ancestor elements match, from the top (Blink's
    /// `FirstCompoundNotSeenBeforeRoot`).
    fn matched_above<'gc>(&self, cx: &Cx<'_, 'gc>, root: NodeRef<'gc>, modes: Modes) -> usize {
        let subject = self.compounds.len().saturating_sub(1);
        let mut chain: SmallVec<[NodeRef<'gc>; 16]> = SmallVec::new();
        let mut at = Some(root);
        while let Some(node) = at.filter(|node| cx.kind(*node) == NodeKind::Element) {
            chain.push(node);
            at = cx.parent(node);
        }
        let mut next = 0;
        for node in chain.into_iter().rev() {
            if next < subject && self.compounds[next].matches(cx, node, modes) {
                next = next.saturating_add(1);
            }
        }
        next
    }
}

impl Compound {
    /// Whether `element` matches what the compound keeps, as `StyleElement`
    /// matches each (Blink's `SelectorQuery::MatchCompound`). Checks tag first
    /// (inline on `Node`), then `#id` (`HAS_ID` flag), then `.class` (zero-alloc
    /// on stale class lists), then exact `[attr="val"]` (interned address).
    #[inline]
    fn matches<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, modes: Modes) -> bool {
        if let Some((name, lower)) = self.tag {
            let Some(qualified) = cx.qualified_name(element) else {
                return false;
            };
            let html = modes.html && qualified.namespace() == names::HTML_NAMESPACE;
            if qualified.local() != if html { lower } else { name } {
                return false;
            }
        }
        if let Some((addr, text)) = &self.id {
            let Some(value) = cx.attribute_value_by_id(element, names::ID) else {
                return false;
            };
            let borrowed = value.borrow();
            let same = if !modes.quirks && *addr != 0 {
                borrowed.addr() == *addr
            } else if modes.quirks {
                borrowed.to_str().eq_ignore_ascii_case(text)
            } else {
                *borrowed.to_str() == **text
            };
            if !same {
                return false;
            }
        }
        if let Some((exact, lower, text, addr)) = &self.class
            && !cx.has_class_without_alloc(element, *exact, *lower, Some(text), *addr, modes.quirks)
        {
            return false;
        }
        if let Some((local, val_addr, wanted, insensitive)) = &self.attribute {
            let Some(value) = cx.attribute_value_by_id(element, *local) else {
                return false;
            };
            let borrowed = value.borrow();
            let same = if !*insensitive && *val_addr != 0 {
                borrowed.addr() == *val_addr
            } else if *insensitive {
                borrowed.to_str().eq_ignore_ascii_case(wanted)
            } else {
                *borrowed.to_str() == **wanted
            };
            if !same {
                return false;
            }
        }
        true
    }
}
