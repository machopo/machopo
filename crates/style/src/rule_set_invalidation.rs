//! Which elements a change of the document's sheets styles again, rather
//! than all of them (Blink's `StyleEngine::InvalidateForRuleSetChanges`,
//! with the `RuleInvalidationData` of the rule sets that changed; as
//! `style`'s, which this follows).
//!
//! What a changed rule's selector needs of the elements it matches tells
//! which may match it: its subject's compound's id, class, attribute or
//! local name (`InvalidationFeatures::of`), whose elements are styled
//! again (Blink's self invalidation). A subject with none takes the
//! nearest compound to its left that has one: the subtrees of its elements
//! (an ancestor's, `.a *`), or their later siblings (`.a + *`: a sibling
//! set). A selector with none anywhere, or one with `:has()`, and an
//! `@keyframes` rule, change what any element may be: everything is styled
//! again.
//!
//! A shadow tree's `:host` rules style its host again, and its
//! `::slotted()` rules what is assigned to its slots; one whose rules may
//! match anything, each element of its tree, its host and what its slots
//! are assigned (Blink's for a tree scope's sheets that changed in full).
//!
//! The rules that changed are those of the sheets that came and went, less
//! those both had (the same `Arc`): Blink's `CompareActiveStyleSheets`,
//! with `RuleSetDiff`. Of an `@import` both had whose sheet changed (it
//! came, or script edited it), those of its sheet, compared so too.
//!
//! Its elements are found as they are now, though, and a rule that went
//! matched them as they were: what changed of the document in the same
//! update is asked of the indexes that went as well (`gone`). Blink has no
//! such case: it invalidates for a change of an element as it is made, by
//! the rules there are then.

use std::sync::Arc;

use css::CssRule;
use css::media::MediaEnvironment;
use css::selector::{Impl, PseudoElement, element_components};
use css::{ImportLayer, ImportPrelude, ImportRule, ImportedSheet};
use dom::{Cx, NameId, NodeRef, names};
use rustc_hash::{FxHashMap, FxHashSet};
use selectors::SelectorList;
use selectors::parser::{Combinator, Component, Selector};

use crate::ScopedIndex;
use crate::invalidation::{InvalidationFeatures, SiblingInvalidation, nests};
use crate::rule_index::PinnedRuleIndex;
use crate::scope::ImplicitScopeRoot;

/// What a change of the document's sheets styles again.
#[expect(
    clippy::large_enum_variant,
    reason = "one a style update whose sheets changed, moved once to where it is used"
)]
pub(crate) enum SheetsChange {
    Unchanged,
    /// The elements this finds, and what they change for their children
    /// to inherit.
    Rules(RuleSetInvalidation),
    /// Every element.
    Everything,
}

/// The ids (ASCII lowercase), classes (by their names ASCII lowercase),
/// attribute names and local names (as written and ASCII lowercase) an
/// element may have one of, to look its own up in (Blink's
/// `RuleInvalidationData` maps: a sheet's worth of rules, not a list to
/// scan for each element).
#[derive(Debug, Default)]
struct FeatureLookup {
    ids: FxHashSet<String>,
    classes: FxHashSet<NameId>,
    attributes: FxHashSet<NameId>,
    names: FxHashSet<NameId>,
}

impl FeatureLookup {
    /// Adds `features`, which name some (not `any`).
    fn add(&mut self, features: &InvalidationFeatures) {
        debug_assert!(!features.any);
        self.ids.extend(features.ids.iter().cloned());
        self.classes.extend(features.classes.iter().copied());
        self.attributes.extend(features.attributes.iter().copied());
        self.names.extend(features.names.iter().copied());
    }

    /// Whether `element` has one of them.
    fn matches<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
        if !self.ids.is_empty()
            && cx
                .attribute_value_by_id(element, names::ID)
                .is_some_and(|id| {
                    let id = id.borrow();
                    let id = id.to_str();
                    if id.bytes().any(|byte| byte.is_ascii_uppercase()) {
                        self.ids.contains(&id.to_ascii_lowercase())
                    } else {
                        self.ids.contains(&*id)
                    }
                })
        {
            return true;
        }
        if !self.classes.is_empty()
            && cx
                .class_names(element)
                .iter()
                .any(|class| self.classes.contains(&class.lower))
        {
            return true;
        }
        if !self.attributes.is_empty()
            && (0..cx.attribute_count(element)).any(|index| {
                cx.attribute_name_at(element, index)
                    .is_some_and(|name| self.attributes.contains(&name.local()))
            })
        {
            return true;
        }
        !self.names.is_empty()
            && cx
                .element_name(element)
                .is_some_and(|name| self.names.contains(&name.local))
    }
}

/// What finds the elements that the rules of a change may match: those it
/// styles again, those whose subtrees it does, and those whose later
/// siblings it does (Blink's self, descendant and sibling invalidation
/// sets of the changed rule sets' features).
#[derive(Default)]
pub(crate) struct RuleSetInvalidation {
    /// A `:host` rule changed: the host is styled again.
    pub(crate) host: bool,
    /// A `::slotted()` rule changed: what is assigned to the tree's slots
    /// is styled again (Blink's `InvalidateSlottedElements`).
    pub(crate) slotted: bool,
    /// Every element of the tree is styled again, each for itself (what
    /// their children inherit decides about those below).
    all: bool,
    own: FeatureLookup,
    subtree: FeatureLookup,
    siblings: Vec<(FeatureLookup, SiblingInvalidation)>,
    /// The indexes the rules that went were in, for this update.
    pub(crate) gone: Vec<PinnedRuleIndex>,
    /// The changed rules' selectors, for the debug build to check that an
    /// element none of the sets found matches none of them.
    #[cfg(debug_assertions)]
    selectors: Vec<Selector<Impl>>,
}

/// What an element's features make of a change of rules: whether it is
/// styled again, and its whole subtree.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Found {
    pub(crate) own: bool,
    pub(crate) subtree: bool,
}

impl RuleSetInvalidation {
    /// What styles again each element of a shadow tree whose rules may
    /// match anything now, its host and what is assigned to its slots.
    pub(crate) fn every_element() -> Self {
        Self {
            host: true,
            slotted: true,
            all: true,
            ..Self::default()
        }
    }

    /// With those of the indexes `old` that aren't in `new`.
    pub(crate) fn with_gone(mut self, old: &[ScopedIndex], new: &[ScopedIndex]) -> Self {
        self.gone = old
            .iter()
            .filter(|old| !new.iter().any(|new| new.index.ptr_eq(&old.index)))
            .map(|old| old.index.clone())
            .collect();
        self
    }

    /// What finds what `rules` (those added and those removed) match:
    /// those whose conditions hold in `environment`, as the rule sets have
    /// them; `None` if they may change any element.
    pub(crate) fn of<'r>(
        rules: impl IntoIterator<Item = ChangedRule<'r>>,
        environment: &MediaEnvironment,
    ) -> Option<Self> {
        let mut invalidation = Self::default();
        for ChangedRule { rule, scope } in rules {
            if !invalidation.add_rule_in_context(rule, environment, None, scope.start, scope.is_in)
            {
                return None;
            }
        }
        Some(invalidation)
    }

    fn add_rule_in_context(
        &mut self,
        rule: &CssRule,
        environment: &MediaEnvironment,
        parent: Option<&SelectorList<Impl>>,
        scope_start: Option<&SelectorList<Impl>>,
        in_scope: bool,
    ) -> bool {
        match rule {
            CssRule::Style(rule) => {
                let expanded = parent.map(|parent| rule.selectors.replace_parent_selector(parent));
                let selectors = expanded.as_ref().unwrap_or(&rule.selectors);
                selectors
                    .slice()
                    .iter()
                    .all(|selector| self.add_selector_in_scope(selector, scope_start, in_scope))
                    && rule.rules.iter().all(|child| {
                        self.add_rule_in_context(
                            child,
                            environment,
                            Some(selectors),
                            scope_start,
                            in_scope,
                        )
                    })
            }
            CssRule::NestedDeclarations(_) => match parent {
                Some(parent) => parent
                    .slice()
                    .iter()
                    .all(|selector| self.add_selector_in_scope(selector, scope_start, in_scope)),
                None if in_scope => {
                    // Bare declarations directly inside `@scope` match `:where(:scope)`:
                    // invalidate via `<scope-start>` when explicit, or fall back to
                    // full recalc for implicit `@scope`.
                    let Some(start) = scope_start else {
                        return false;
                    };
                    start
                        .slice()
                        .iter()
                        .all(|sel| self.add_selector_inner(sel, false))
                }
                None => true,
            },
            CssRule::Import(import) => {
                if matches!(import.sheet, ImportedSheet::Refused)
                    || !import.media.matches(environment)
                {
                    return true;
                }
                // As an anonymous `@layer` block, below.
                if matches!(import.prelude.layer, Some(ImportLayer::Anonymous)) {
                    return false;
                }
                let around = ImportedScope {
                    start: scope_start,
                    is_in: in_scope,
                };
                let Some(scope) = around.of_import(import) else {
                    return false;
                };
                import.rules().iter().all(|rule| {
                    self.add_rule_in_context(rule, environment, None, scope.start, scope.is_in)
                })
            }
            CssRule::Media(rule) => {
                !rule.media.matches(environment)
                    || rule.rules.iter().all(|rule| {
                        self.add_rule_in_context(rule, environment, parent, scope_start, in_scope)
                    })
            }
            CssRule::Supports(rule) => {
                !rule.supported
                    || rule.rules.iter().all(|rule| {
                        self.add_rule_in_context(rule, environment, parent, scope_start, in_scope)
                    })
            }
            CssRule::Container(rule) => rule.rules.iter().all(|rule| {
                self.add_rule_in_context(rule, environment, parent, scope_start, in_scope)
            }),
            CssRule::Scope(scope) => {
                if scope.start.as_ref().is_some_and(has_has)
                    || scope.end.as_ref().is_some_and(has_has)
                {
                    return false;
                }
                let expanded_start = scope.start.as_ref().map(|start| match parent {
                    Some(parent) => start.replace_parent_selector(parent),
                    None => start.clone(),
                });
                let child_start = expanded_start.as_ref().or(scope_start);
                scope.rules.iter().all(|child| {
                    self.add_rule_in_context(child, environment, None, child_start, true)
                })
            }
            // Anonymous `@layer { ... }` blocks and `@layer a, b;` statements
            // may shift the cascade order of unchanged rules in other sheets:
            // conservatively style everything again. Named `@layer foo { ... }`
            // blocks recurse into their child rules (tree-scope layer order
            // changes are caught separately by `CascadeLayerMap` comparison).
            CssRule::LayerBlock(rule) => {
                rule.name.is_some()
                    && rule.rules.iter().all(|rule| {
                        self.add_rule_in_context(rule, environment, parent, scope_start, in_scope)
                    })
            }
            CssRule::LayerStatement(_) => false,
            // What an animation-name, font-family, or registered custom
            // property affects, which any element may reference.
            CssRule::Keyframes(_)
            | CssRule::Keyframe(_)
            | CssRule::FontFace(_)
            | CssRule::Property(_) => false,
        }
    }

    /// Adds a selector that may live inside `@scope`: tries subject/ancestor
    /// extraction first, and if the selector has no own features (e.g. `:scope`
    /// or `*`), falls back to invalidating `<scope-start>` subtrees.
    fn add_selector_in_scope(
        &mut self,
        selector: &Selector<Impl>,
        scope_start: Option<&SelectorList<Impl>>,
        in_scope: bool,
    ) -> bool {
        if self.add_selector_inner(selector, !in_scope) {
            return true;
        }
        if !in_scope {
            return false;
        }
        let Some(start) = scope_start else {
            return false;
        };
        start
            .slice()
            .iter()
            .all(|start_sel| self.add_scope_start_subtree(start_sel))
    }

    /// Invalidates the subtrees rooted at elements matching `start_sel` (used
    /// when a scoped rule's own selector is universal or `:scope`-only).
    fn add_scope_start_subtree(&mut self, start_sel: &Selector<Impl>) -> bool {
        if css::rule_set::subject_has_host(start_sel) {
            self.host = true;
            // Descendants inside a `:host`-rooted scope can be any element in
            // the shadow tree, so conservatively restyle the tree scope.
            return false;
        }
        let mut compounds: Vec<Vec<&Component<Impl>>> = vec![Vec::new()];
        let mut combinators = Vec::new();
        for component in start_sel.iter_raw_match_order() {
            match component {
                Component::Combinator(Combinator::PseudoElement) => {}
                Component::Combinator(combinator) => {
                    combinators.push(*combinator);
                    compounds.push(Vec::new());
                }
                component => compounds.last_mut().expect("one").push(component),
            }
        }
        if !combinators.iter().all(|combinator| {
            matches!(
                combinator,
                Combinator::Descendant
                    | Combinator::Child
                    | Combinator::NextSibling
                    | Combinator::LaterSibling
            )
        }) {
            return false;
        }
        if let Some(features) = InvalidationFeatures::of_compound(&compounds[0]) {
            self.subtree.add(&features);
            return true;
        }
        false
    }

    /// Adds what finds the elements `selector` may match; false if any may.
    fn add_selector_inner(&mut self, selector: &Selector<Impl>, record_debug: bool) -> bool {
        // What matches it depends on its elements' descendants or later
        // siblings, which no set here says.
        if selector
            .iter_raw_match_order()
            .any(|component| nests(component, |c| matches!(c, Component::Has(_))))
        {
            return false;
        }
        // A host's or what is assigned to a slot (`:host(.a)`,
        // `slot::slotted(p)`): in the tree around the shadow tree (the
        // document's sheets' match neither).
        let subject: Vec<&Component<Impl>> = element_components(selector)
            .take_while(|component| {
                !matches!(component, Component::Combinator(c) if *c != Combinator::PseudoElement)
            })
            .collect();
        if subject
            .iter()
            .any(|component| matches!(component, Component::Slotted(_)))
        {
            self.slotted = true;
            return true;
        }
        if css::rule_set::subject_only_host(selector) {
            self.host = true;
            return true;
        }
        if css::rule_set::subject_has_host(selector) {
            self.host = true;
        }
        #[cfg(debug_assertions)]
        if record_debug {
            self.selectors.push(selector.clone());
        }
        #[cfg(not(debug_assertions))]
        let _ = record_debug;
        // Its compounds in match order (the subject's first, `::before`'s
        // with its element's), and the combinator right of each other.
        let mut compounds: Vec<Vec<&Component<Impl>>> = vec![Vec::new()];
        let mut combinators = Vec::new();
        for component in element_components(selector) {
            match component {
                Component::Combinator(Combinator::PseudoElement) => {}
                Component::Combinator(combinator) => {
                    combinators.push(*combinator);
                    compounds.push(Vec::new());
                }
                component => compounds.last_mut().expect("one").push(component),
            }
        }
        // A slot's or a part's: matched across tree scopes.
        if !combinators.iter().all(|combinator| {
            matches!(
                combinator,
                Combinator::Descendant
                    | Combinator::Child
                    | Combinator::NextSibling
                    | Combinator::LaterSibling
            )
        }) {
            return false;
        }
        // An element of a UA shadow tree (`input::placeholder`), whose
        // compound is its host's: the host's subtree, its shadow tree in it.
        // A `::selection` is the element's own (its highlight, which its
        // children inherit).
        let shadow_part = compounds[0].iter().any(|component| {
            matches!(component, Component::PseudoElement(p) if p.id().is_none() && *p != PseudoElement::Selection)
        });
        if let Some(features) = InvalidationFeatures::of_compound(&compounds[0]) {
            if shadow_part {
                self.subtree.add(&features);
            } else {
                self.own.add(&features);
            }
            return true;
        }
        if shadow_part {
            return false;
        }
        let Some((index, features)) =
            compounds
                .iter()
                .enumerate()
                .skip(1)
                .find_map(|(index, compound)| {
                    Some((index, InvalidationFeatures::of_compound(compound)?))
                })
        else {
            return false;
        };
        // An ancestor: the subject is in its subtree, siblings to the
        // right of a descendant staying in it.
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "index > 0: the first is skipped"
        )]
        let left = index - 1;
        if !combinators[left].is_sibling() {
            self.subtree.add(&features);
            return true;
        }
        // A sibling: the subject is one of its later siblings, at the end
        // of the run of sibling combinators, or in the subtree of one.
        let mut target = left;
        while let Some(before) = target.checked_sub(1)
            && combinators[before].is_sibling()
        {
            target = before;
        }
        let run = &combinators[target..index];
        let every = InvalidationFeatures {
            any: true,
            ..InvalidationFeatures::default()
        };
        let set = SiblingInvalidation {
            reach: run
                .iter()
                .all(|combinator| *combinator == Combinator::NextSibling)
                .then(|| u8::try_from(run.len()).unwrap_or(u8::MAX)),
            siblings: InvalidationFeatures::of(&compounds[target]),
            restyle: target == 0,
            descendants: if target == 0 {
                InvalidationFeatures::default()
            } else {
                every
            },
        };
        let mut lookup = FeatureLookup::default();
        lookup.add(&features);
        self.siblings.push((lookup, set));
        true
    }

    /// What `element` has of the features: whether it is styled again, or
    /// its subtree; the sets for its later siblings go in `siblings`.
    pub(crate) fn find<'s, 'gc>(
        &'s self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        siblings: &mut Vec<&'s SiblingInvalidation>,
    ) -> Found {
        for (features, set) in &self.siblings {
            if features.matches(cx, element) {
                siblings.push(set);
            }
        }
        Found {
            own: self.all || self.own.matches(cx, element),
            subtree: self.subtree.matches(cx, element),
        }
    }
}

#[cfg(debug_assertions)]
impl RuleSetInvalidation {
    /// Panics if `element`, which the sets didn't find, matches one of the
    /// changed rules (`::before`'s as its element, as the cascade does).
    pub(crate) fn assert_unmatched(
        &self,
        element: &crate::selector::StyleElement<'_, '_>,
        quirks_mode: selectors::matching::QuirksMode,
        host: Option<selectors::OpaqueElement>,
    ) {
        use selectors::context::SelectorCaches;
        use selectors::matching::{
            MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags,
            matches_selector,
        };
        for selector in &self.selectors {
            let mode = if selector
                .pseudo_element()
                .and_then(|pseudo| pseudo.id())
                .is_some()
            {
                MatchingMode::ForStatelessPseudoElement
            } else {
                MatchingMode::Normal
            };
            let mut caches = SelectorCaches::default();
            let mut context = MatchingContext::new(
                mode,
                None,
                &mut caches,
                quirks_mode,
                NeedsSelectorFlags::No,
                MatchingForInvalidation::No,
            );
            context.current_host = host;
            // A scrollbar's part is its element's.
            let part = css::selector::scrollbar_part(selector).map_or(0, |(_, part)| part);
            assert!(
                !matches_selector(selector, part, None, element, &mut context),
                "a changed rule matches what its sets passed over: {selector:?}",
            );
        }
    }
}

/// Whether a selector of `list` has a `:has()`, at any depth.
fn has_has(list: &SelectorList<Impl>) -> bool {
    list.slice().iter().any(|selector| {
        selector
            .iter_raw_match_order()
            .any(|component| nests(component, |inner| matches!(inner, Component::Has(_))))
    })
}

/// The scope the `@import`s around a rule put it in.
#[derive(Clone, Copy, Default)]
pub(crate) struct ImportedScope<'a> {
    /// The nearest `<scope-start>`.
    start: Option<&'a SelectorList<Impl>>,
    /// Whether it is in one at all: one with no start leaves `start` as it
    /// is.
    is_in: bool,
}

impl<'a> ImportedScope<'a> {
    /// The scope of the rules `import` imported, `import` itself in this
    /// one; `None` if what is in it may depend on any element (`:has()`).
    fn of_import(self, import: &'a ImportRule) -> Option<Self> {
        let Some(scope) = &import.prelude.scope else {
            return Some(self);
        };
        if scope.start.as_deref().is_some_and(has_has) || scope.end.as_deref().is_some_and(has_has)
        {
            return None;
        }
        Some(Self {
            start: scope.start.as_deref().or(self.start),
            is_in: true,
        })
    }
}

/// A rule that came or went, and the scope its `@import`s put it in.
#[derive(Clone, Copy)]
pub(crate) struct ChangedRule<'a> {
    rule: &'a CssRule,
    scope: ImportedScope<'a>,
}

impl<'a> From<&'a CssRule> for ChangedRule<'a> {
    /// `rule`, not imported.
    fn from(rule: &'a CssRule) -> Self {
        Self {
            rule,
            scope: ImportedScope::default(),
        }
    }
}

/// One of the document's sheets, old or new, as a change compares them:
/// its rules if its condition holds (`None` if not), whether it is one
/// of those both have, and its implicit `@scope` scoping root so moving a
/// `<style>` with an identical `Arc<StyleSheetContents>` does not cancel out.
pub(crate) struct ScopeSheetRules<'a> {
    pub(crate) rules: Option<&'a [CssRule]>,
    pub(crate) kept: bool,
    pub(crate) scope_root: ImplicitScopeRoot<dom::NodeId>,
}

/// The address of `rule`'s own `Arc`: the same rule in two sheets' rules
/// by its address.
fn address(rule: &CssRule) -> *const () {
    match rule {
        CssRule::Style(rule) => Arc::as_ptr(rule).cast(),
        CssRule::NestedDeclarations(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Import(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Media(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Supports(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Container(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Scope(rule) => Arc::as_ptr(rule).cast(),
        CssRule::LayerBlock(rule) => Arc::as_ptr(rule).cast(),
        CssRule::LayerStatement(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Keyframes(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Keyframe(rule) => Arc::as_ptr(rule).cast(),
        CssRule::FontFace(rule) => Arc::as_ptr(rule).cast(),
        CssRule::Property(rule) => Arc::as_ptr(rule).cast(),
    }
}

/// Where some rules of a side of a change are: those of a sheet that went
/// or came, or of one it imported.
#[derive(Clone, Copy)]
struct RuleContext<'a> {
    /// How many kept sheets come before the sheet.
    place: usize,
    root: ImplicitScopeRoot<dom::NodeId>,
    /// The `@import` they came by (null: none, they are the sheet's own).
    import: *const ImportPrelude,
    scope: ImportedScope<'a>,
}

/// An `@import` of a side: which it is, whose, and the one it came by.
type ImportKey = (
    *const ImportPrelude,
    ImplicitScopeRoot<dom::NodeId>,
    *const ImportPrelude,
);

/// A side of a change: the rules of its sheets that went or came.
#[derive(Default)]
struct ChangedSide<'a> {
    contexts: Vec<RuleContext<'a>>,
    /// In cascade order, each with its context's index.
    rules: Vec<(usize, &'a CssRule)>,
}

impl<'a> ChangedSide<'a> {
    /// `sheets`' `@import`s whose media match, those of the sheets they
    /// imported too.
    fn imports(
        sheets: &[ScopeSheetRules<'a>],
        environment: &MediaEnvironment,
    ) -> FxHashMap<ImportKey, &'a ImportRule> {
        fn add<'a>(
            rules: &'a [CssRule],
            root: ImplicitScopeRoot<dom::NodeId>,
            by: *const ImportPrelude,
            environment: &MediaEnvironment,
            found: &mut FxHashMap<ImportKey, &'a ImportRule>,
        ) {
            for (_, import) in css::imports_of(rules) {
                if !import.media.matches(environment) {
                    continue;
                }
                let prelude = Arc::as_ptr(&import.prelude);
                found.insert((prelude, root, by), import);
                add(import.rules(), root, prelude, environment, found);
            }
        }
        let mut found = FxHashMap::default();
        for sheet in sheets.iter().filter(|sheet| !sheet.kept) {
            add(
                sheet.rules.unwrap_or_default(),
                sheet.scope_root,
                std::ptr::null(),
                environment,
                &mut found,
            );
        }
        found
    }

    /// `sheets`' rules, those of an imported sheet in its `@import`'s place
    /// if `is_open` says to look in it.
    fn new(sheets: &[ScopeSheetRules<'a>], is_open: &dyn Fn(&ImportKey) -> bool) -> Self {
        let mut side = Self::default();
        let mut place = 0;
        for sheet in sheets {
            if sheet.kept {
                #[expect(clippy::arithmetic_side_effects, reason = "one per sheet: a slice's")]
                {
                    place += 1;
                }
            } else if let Some(rules) = sheet.rules {
                side.add(
                    rules,
                    RuleContext {
                        place,
                        root: sheet.scope_root,
                        import: std::ptr::null(),
                        scope: ImportedScope::default(),
                    },
                    is_open,
                );
            }
        }
        side
    }

    fn add(
        &mut self,
        rules: &'a [CssRule],
        context: RuleContext<'a>,
        is_open: &dyn Fn(&ImportKey) -> bool,
    ) {
        let index = self.contexts.len();
        self.contexts.push(context);
        self.rules.reserve(rules.len());
        for rule in rules {
            if let CssRule::Import(import) = rule {
                let prelude = Arc::as_ptr(&import.prelude);
                if is_open(&(prelude, context.root, context.import))
                    && let Some(scope) = context.scope.of_import(import)
                {
                    let inner = RuleContext {
                        import: prelude,
                        scope,
                        ..context
                    };
                    self.add(import.rules(), inner, is_open);
                    continue;
                }
            }
            self.rules.push((index, rule));
        }
    }

    fn iter(&self) -> impl Iterator<Item = (&RuleContext<'a>, &'a CssRule)> {
        self.rules
            .iter()
            .map(|&(context, rule)| (&self.contexts[context], rule))
    }
}

/// The rules of `old`'s sheets that went and `new`'s that came, in cascade
/// order (those both kept in the same order), less those of both: a rule
/// in a sheet that went and in one that came where as many kept sheets
/// come before it and in the same order as the others' (Blink's
/// `RuleSetDiff`). `None` if one is elsewhere: what it cascades with
/// changed. An `@import` of both with another sheet than it had is its
/// rules, compared the same way, if its media match in `environment`.
pub(crate) fn changed_rules<'a>(
    old: &[ScopeSheetRules<'a>],
    new: &[ScopeSheetRules<'a>],
    environment: &MediaEnvironment,
) -> Option<Vec<ChangedRule<'a>>> {
    type RuleKey = (
        *const (),
        ImplicitScopeRoot<dom::NodeId>,
        *const ImportPrelude,
    );
    // The same `@import` with another sheet: its layer and scope are where
    // they were, and its media, the same or not, match.
    let (old_imports, new_imports) = (
        ChangedSide::imports(old, environment),
        ChangedSide::imports(new, environment),
    );
    let is_open = |key: &ImportKey| match (old_imports.get(key), new_imports.get(key)) {
        (Some(old), Some(new)) => !std::ptr::eq(*old, *new),
        _ => false,
    };
    let (went, came) = (
        ChangedSide::new(old, &is_open),
        ChangedSide::new(new, &is_open),
    );
    let key = |context: &RuleContext<'a>, rule: &CssRule| -> RuleKey {
        (address(rule), context.root, context.import)
    };
    // Each once on a side: one twice isn't taken as the same rule, and a
    // rule whose implicit scoping root moved never cancels out.
    let once = |side: &ChangedSide<'a>| {
        let mut count: FxHashMap<RuleKey, (usize, usize)> = FxHashMap::default();
        for (index, (context, rule)) in side.iter().enumerate() {
            count
                .entry(key(context, rule))
                .and_modify(|entry| entry.1 = usize::MAX)
                .or_insert((context.place, index));
        }
        count
    };
    let (old_rules, new_rules) = (once(&went), once(&came));
    let both = |key: RuleKey| {
        let (old_place, old_index) = *old_rules.get(&key)?;
        let (new_place, new_index) = *new_rules.get(&key)?;
        (old_index != usize::MAX && new_index != usize::MAX)
            .then_some((old_place, old_index, new_place))
    };
    // In the same place, and the same order, as before.
    let mut last = None;
    for (context, rule) in came.iter() {
        if let Some((old_place, old_index, new_place)) = both(key(context, rule)) {
            if old_place != new_place || last.is_some_and(|last| last > old_index) {
                return None;
            }
            last = Some(old_index);
        }
    }
    Some(
        went.iter()
            .chain(came.iter())
            .filter(|(context, rule)| both(key(context, rule)).is_none())
            .map(|(context, rule)| ChangedRule {
                rule,
                scope: context.scope,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use css::stylesheet::{Origin, ParseLog, Stylesheet};
    use css::{ImportPlace, StyleSheetContents};

    /// `super::changed_rules` in a window 800 px wide.
    fn changed_rules<'a>(
        old: &[ScopeSheetRules<'a>],
        new: &[ScopeSheetRules<'a>],
    ) -> Option<Vec<ChangedRule<'a>>> {
        super::changed_rules(old, new, &MediaEnvironment::new(800.0, 600.0, 1.0))
    }

    fn rules(css: &str) -> Vec<CssRule> {
        Stylesheet::parse(css, Origin::Author, &mut ParseLog::default()).rules
    }

    fn sheet(rules: &[CssRule], kept: bool) -> ScopeSheetRules<'_> {
        ScopeSheetRules {
            rules: Some(rules),
            kept,
            scope_root: ImplicitScopeRoot::None,
        }
    }

    /// Rules both sides have in the same place cancel; a sheet kept has
    /// none; one in another place or order, or twice on a side, doesn't.
    #[test]
    fn changed_rules_leave_out_what_both_have() {
        let (a, b, c) = (rules("a {}"), rules("b {}"), rules("c {}"));
        let kept = rules("k {}");
        let ab: Vec<CssRule> = a.iter().chain(&b).cloned().collect();
        let abc: Vec<CssRule> = ab.iter().chain(&c).cloned().collect();
        let ba: Vec<CssRule> = b.iter().chain(&a).cloned().collect();
        let names = |found: Option<Vec<ChangedRule<'_>>>| {
            found.map(|found| {
                found
                    .iter()
                    .map(|changed| match changed.rule {
                        CssRule::Style(rule) => rule.selector_text(),
                        _ => unreachable!(),
                    })
                    .collect::<Vec<_>>()
            })
        };
        // Edited: `c` added after what it had.
        assert_eq!(
            names(changed_rules(
                &[sheet(&kept, true), sheet(&ab, false)],
                &[sheet(&kept, true), sheet(&abc, false)],
            )),
            Some(vec!["c".to_owned()])
        );
        // Moved past a kept sheet: what it cascades with changed.
        assert_eq!(
            names(changed_rules(
                &[sheet(&ab, false), sheet(&kept, true)],
                &[sheet(&kept, true), sheet(&abc, false)],
            )),
            None
        );
        // In another order.
        assert_eq!(
            names(changed_rules(&[sheet(&ab, false)], &[sheet(&ba, false)])),
            None
        );
        // Twice on a side: none cancel.
        assert_eq!(
            names(changed_rules(
                &[sheet(&a, false)],
                &[sheet(&a, false), sheet(&a, false)]
            )),
            Some(vec!["a".to_owned(), "a".to_owned(), "a".to_owned()])
        );
        // A condition that doesn't hold: its rules don't count.
        assert_eq!(
            names(changed_rules(
                &[ScopeSheetRules {
                    rules: None,
                    kept: false,
                    scope_root: ImplicitScopeRoot::None,
                }],
                &[sheet(&a, false)],
            )),
            Some(vec!["a".to_owned()])
        );
        // Same rule Arc with a moved implicit scoping root does not cancel out.
        assert_eq!(
            names(changed_rules(
                &[ScopeSheetRules {
                    rules: Some(&a),
                    kept: false,
                    scope_root: ImplicitScopeRoot::Node(dom::NodeId::from_raw(1)),
                }],
                &[ScopeSheetRules {
                    rules: Some(&a),
                    kept: false,
                    scope_root: ImplicitScopeRoot::Node(dom::NodeId::from_raw(2)),
                }],
            )),
            Some(vec!["a".to_owned(), "a".to_owned()])
        );
    }

    /// An `@import` both have, whose sheet came or changed, is that sheet's
    /// rules, in its place; new, or if its media don't match, it is a rule
    /// like any other.
    #[test]
    fn changed_rules_look_in_an_import_both_have() {
        fn load(contents: &StyleSheetContents, path: &[usize], css: &str) -> StyleSheetContents {
            let mut rules = contents.rules();
            let mut way = Vec::new();
            for &index in path {
                let import = rules[index].as_import().unwrap();
                way.push(import.prelude.clone());
                rules = import.rules();
            }
            let came = Arc::new(StyleSheetContents::parse(css, None));
            contents
                .with_import(&ImportPlace::new(&way), &ImportedSheet::Loaded(came))
                .unwrap()
        }
        let texts = |old: &[ScopeSheetRules<'_>], new: &[ScopeSheetRules<'_>]| {
            changed_rules(old, new).map(|found| {
                found
                    .iter()
                    .map(|changed| changed.rule.css_text())
                    .collect::<Vec<_>>()
            })
        };
        let between = |old: &StyleSheetContents, new: &StyleSheetContents| {
            texts(&[sheet(old.rules(), false)], &[sheet(new.rules(), false)])
        };
        let some = |texts: &[&str]| Some(texts.iter().map(|text| (*text).to_owned()).collect());

        let pending = StyleSheetContents::parse("@import 'a'; @import 'b'; .own {}", None);
        let first = load(&pending, &[0], "@import 'c'; .a {}");
        assert_eq!(
            between(&pending, &first),
            some(&[r#"@import url("c");"#, ".a { }"])
        );
        let nested = load(&first, &[0, 0], ".c {}");
        assert_eq!(between(&first, &nested), some(&[".c { }"]));
        assert_eq!(between(&nested, &first), some(&[".c { }"]));
        assert_eq!(between(&nested, &nested), some(&[]));
        // A rule put in an imported sheet, the others the same ones.
        let import = nested.rules()[0].as_import().unwrap();
        let edited = Arc::new(
            import
                .contents()
                .unwrap()
                .insert_rule(".new {}", 1)
                .unwrap(),
        );
        let place = ImportPlace::new(std::slice::from_ref(&import.prelude));
        let edited = nested
            .with_import(&place, &ImportedSheet::Loaded(edited))
            .unwrap();
        assert_eq!(between(&nested, &edited), some(&[".new { }"]));

        // Its media others that match too: nothing came or went.
        let screen = nested.rules()[0].with_media(css::media::MediaQueryList::parse("screen"));
        let on_screen = nested.replace_rule(&nested.rules()[0], screen).unwrap();
        assert_eq!(between(&nested, &on_screen), some(&[]));
        // Others that don't: the rule went, and another came.
        let print = nested.rules()[0].with_media(css::media::MediaQueryList::parse("print"));
        let printed = nested.replace_rule(&nested.rules()[0], print).unwrap();
        assert_eq!(
            between(&nested, &printed),
            some(&[r#"@import url("a");"#, r#"@import url("a") print;"#])
        );
        // One whose media don't match isn't looked in.
        let came = load(&printed, &[0], ".d {}");
        assert_eq!(
            between(&printed, &came),
            some(&[r#"@import url("a") print;"#, r#"@import url("a") print;"#])
        );
        // Not there before.
        let none = StyleSheetContents::parse("", None);
        assert_eq!(
            between(&none, &nested),
            some(&[r#"@import url("a");"#, r#"@import url("b");"#, ".own { }"])
        );
        // The same sheet twice on a side: neither is the other's.
        assert_eq!(
            texts(
                &[sheet(pending.rules(), false), sheet(pending.rules(), false)],
                &[sheet(first.rules(), false), sheet(first.rules(), false)],
            ),
            some(&[
                r#"@import url("b");"#,
                ".own { }",
                r#"@import url("b");"#,
                ".own { }",
                r#"@import url("c");"#,
                ".a { }",
                r#"@import url("b");"#,
                ".own { }",
                r#"@import url("c");"#,
                ".a { }",
                r#"@import url("b");"#,
                ".own { }",
            ])
        );
        // Another order in an imported sheet: what its rules cascade with
        // changed.
        let (ab, ba) = (rules("a {} b {}"), rules("b {} a {}"));
        assert_ne!(ab.len(), 0);
        let of = |rules: &[CssRule]| {
            let mut contents = StyleSheetContents::parse("", None);
            for rule in rules.iter().rev() {
                contents = contents.insert_rule("x {}", 0).unwrap();
                contents = contents
                    .replace_rule(&contents.rules()[0], rule.clone())
                    .unwrap();
            }
            Arc::new(contents)
        };
        let swapped = [ab[1].clone(), ab[0].clone()];
        let with = |rules: &[CssRule]| {
            let of = ImportedSheet::Loaded(of(rules));
            pending.with_import(&place, &of).unwrap()
        };
        assert_eq!(between(&with(&ab), &with(&swapped)), None);
        assert!(between(&with(&ab), &with(&ba)).is_some());
    }

    #[test]
    fn layer_invalidation_distinguishes_statement_anonymous_and_named() {
        let env = MediaEnvironment::new(800.0, 600.0, 1.0);
        let stmt = rules("@layer a, b;");
        assert!(RuleSetInvalidation::of(stmt.iter().map(ChangedRule::from), &env).is_none());
        let anon = rules("@layer { .x { color: red; } }");
        assert!(RuleSetInvalidation::of(anon.iter().map(ChangedRule::from), &env).is_none());
        let named = rules("@layer a { .x { color: red; } }");
        assert!(RuleSetInvalidation::of(named.iter().map(ChangedRule::from), &env).is_some());
        // An `@import`'s, on conditions that hold.
        for (css, whole) in [
            ("@import 'a' layer;", true),
            ("@import 'a' layer print;", false),
            ("@import 'a' layer supports(not (color: red));", false),
            ("@import 'a' layer(a);", false),
            ("@import 'a' scope((div:has(p)));", true),
            ("@import 'a' scope((div));", false),
        ] {
            let contents = StyleSheetContents::parse(css, None);
            let changed = contents.rules().iter().map(ChangedRule::from);
            assert_eq!(
                RuleSetInvalidation::of(changed, &env).is_none(),
                whole,
                "{css}"
            );
        }
    }
}
