//! A stylesheet's selectors sorted into buckets by what the rightmost
//! compound of each needs (Blink's `RuleSet`): an element looks only in the
//! buckets of its id, its classes and its name, and in the one for the
//! rest, and matches only the selectors there.
//!
//! The buckets only narrow down: every selector found is still matched in
//! full, so a bucket may hold selectors an element doesn't match, never
//! leave out one it does.
//!
//! A shadow tree's sheets' `:host` rules (whose rightmost compound is the
//! featureless host) and `::slotted()` rules are in no bucket but lists of
//! their own: only the shadow tree's host matches the former, and only the
//! elements assigned to its slots the latter (Blink's
//! `shadow_host_rules_` and `slotted_pseudo_element_rules_`). So are the
//! rules for an element of a UA shadow tree (`::placeholder`): only that
//! element matches them, with its host's tree's sheets (Blink's
//! `ua_shadow_pseudo_element_rules_`).
//!
//! A set holds the style rules whose `@media` and `@supports` held when it
//! was made, and remembers each media query it evaluated with its result:
//! when the environment changes, it is made again only if one of them
//! comes out otherwise (Blink's `RuleSet::DidMediaQueryResultsChange`).

use std::sync::Arc;

use rustc_hash::FxHashMap;
use selectors::SelectorList;
use selectors::context::QuirksMode;
use selectors::parser::{AncestorHashes, Combinator, Component, Selector};

use crate::font_face::FontFaceRule;
use crate::import::{ImportLayer, ImportRule, ImportedSheet};
use crate::media::{MediaEnvironment, MediaQueryList};
use crate::property_registry::PropertyRule;
use crate::property_set::CssPropertyValueSet;
use crate::selector::{Impl, name_hash};
use crate::stylesheet::{CssRule, KeyframesRule, NestedDeclarationsRule, StyleRule};

thread_local! {
    /// How many style rules were put in sets. Counted in debug builds
    /// only.
    static RULES_ADDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many style rules, on this thread, were put in sets: what making
/// sets again costs. `None` in release builds. For tests.
pub fn rules_added_for_testing() -> Option<usize> {
    cfg!(debug_assertions).then(|| RULES_ADDED.get())
}

/// A selector of a set (Blink's `RuleData`): its rule's index in the set's
/// rules, its own in the rule's selector list, its specificity, and the
/// hashes of names its element's ancestors must have (`selectors`'
/// `AncestorHashes`, packed; Blink's `descendant_selector_identifier_hashes_`),
/// for the ancestor bloom filter. Sorts in the set's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RuleData {
    pub rule: u32,
    pub selector: u32,
    pub specificity: u32,
    pub ancestor_hashes: [u32; 3],
}

/// Unlayered rules sit above every explicit `@layer` in normal cascade order
/// (and below every explicit `@layer` in `!important` cascade order via
/// bitwise inversion). Matches `CascadePriority::UNLAYERED_LAYER`.
pub const UNLAYERED_LAYER: u16 = u16::MAX;

/// Highest explicit cascade layer order (`1..=65534`), leaving `u16::MAX` for
/// [`UNLAYERED_LAYER`].
pub const MAX_EXPLICIT_LAYER: u16 = u16::MAX - 1;

/// One node in a local or TreeScope-merged cascade layer tree (Blink's
/// `RuleSet::CascadeLayer`). Node `0` is always the implicit root representing
/// unlayered rules; explicit layers occupy `1..=MAX_EXPLICIT_LAYER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CascadeLayerNode {
    /// `None` for the implicit root (node `0`) and for anonymous
    /// `@layer { ... }` blocks; `Some(segment)` for a named segment.
    pub name: Option<Arc<str>>,
    /// Direct child layer node indices in first-declaration order.
    pub children: Vec<u16>,
}

/// Tree of cascade layers declared in a single [`RuleSet`] (local) or merged
/// across a TreeScope's active rule sets (Blink's `CascadeLayer` tree).
///
/// Allocates nothing (`nodes.is_empty()`) when no `@layer` rule is present.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CascadeLayerTree {
    nodes: Vec<CascadeLayerNode>,
}

impl CascadeLayerTree {
    /// Whether any explicit `@layer` block or statement was registered.
    pub fn has_layers(&self) -> bool {
        self.nodes.len() > 1
    }

    /// Number of nodes (0 when empty, otherwise implicit root plus explicit
    /// layers).
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn ensure_root(&mut self) {
        if self.nodes.is_empty() {
            self.nodes.push(CascadeLayerNode {
                name: None,
                children: Vec::new(),
            });
        }
    }

    fn push_child(&mut self, parent: u16, name: Option<Arc<str>>) -> u16 {
        let Ok(id) = u16::try_from(self.nodes.len()) else {
            return parent;
        };
        if id > MAX_EXPLICIT_LAYER {
            return parent;
        }
        self.nodes.push(CascadeLayerNode {
            name,
            children: Vec::new(),
        });
        self.nodes[usize::from(parent)].children.push(id);
        id
    }

    fn get_or_add_child(&mut self, parent: u16, segment: &Arc<str>) -> u16 {
        self.ensure_root();
        if let Some(&existing) = self.nodes[usize::from(parent)]
            .children
            .iter()
            .find(|&&child| self.nodes[usize::from(child)].name.as_deref() == Some(&**segment))
        {
            return existing;
        }
        self.push_child(parent, Some(Arc::clone(segment)))
    }

    /// Finds or registers the dot-separated layer path `segments` under
    /// `parent` in declaration order.
    pub fn get_or_add_named(&mut self, parent: u16, segments: &[Arc<str>]) -> u16 {
        let mut current = parent;
        for segment in segments {
            current = self.get_or_add_child(current, segment);
        }
        current
    }

    /// Registers a fresh anonymous child layer under `parent` (anonymous layers
    /// never merge with any other layer).
    pub fn add_anonymous(&mut self, parent: u16) -> u16 {
        self.ensure_root();
        self.push_child(parent, None)
    }
}

/// TreeScope-wide cascade layer ordering built by merging the local
/// [`CascadeLayerTree`]s of each active rule index in cascade order (Blink's
/// `CascadeLayerMap`).
///
/// Produces one optional `Arc<[u16]>` per active rule index mapping
/// `local_layer -> scope_layer_order` (with `[0] == UNLAYERED_LAYER`, and
/// `None` for indexes with no `@layer` rules). Structural equality detects any
/// layer order change across sheets for conservative invalidation.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CascadeLayerMap {
    merged: CascadeLayerTree,
    maps: Vec<Option<Arc<[u16]>>>,
}

impl CascadeLayerMap {
    /// Merges `trees` (one per active rule index in a TreeScope, in cascade
    /// order) and computes post-order layer priorities (`1..=MAX_EXPLICIT_LAYER`,
    /// sublayers before their parent layer, implicit root = `UNLAYERED_LAYER`).
    pub fn build<'a>(trees: impl IntoIterator<Item = &'a CascadeLayerTree>) -> Self {
        let trees: Vec<&CascadeLayerTree> = trees.into_iter().collect();
        if trees.iter().all(|tree| !tree.has_layers()) {
            return Self::default();
        }
        let mut merged = CascadeLayerTree::default();
        merged.ensure_root();
        let mut per_index: Vec<Option<Vec<u16>>> = Vec::with_capacity(trees.len());
        for local in trees {
            if !local.has_layers() {
                per_index.push(None);
                continue;
            }
            let mut local_to_merged = vec![0u16; local.nodes.len()];
            merge_subtree(local, 0, &mut merged, 0, &mut local_to_merged);
            per_index.push(Some(local_to_merged));
        }
        // CSS Cascade 5 § 6.4.2: a parent layer's direct rules have higher
        // priority than its sublayers' rules, which is post-order DFS over the
        // merged tree.
        let mut merged_order = vec![0u16; merged.nodes.len()];
        let mut next_order: u16 = 1;
        assign_post_order(&merged, 0, &mut merged_order, &mut next_order);
        let maps = per_index
            .into_iter()
            .map(|local_to_merged| {
                local_to_merged.map(|ids| {
                    ids.into_iter()
                        .map(|merged_id| merged_order[usize::from(merged_id)])
                        .collect::<Arc<[u16]>>()
                })
            })
            .collect();
        Self { merged, maps }
    }

    /// Whether any active index in the TreeScope declared an `@layer`.
    pub fn has_layers(&self) -> bool {
        self.merged.has_layers()
    }

    /// The `local_layer -> scope_layer_order` table for the `index`-th active
    /// rule index, or `None` if that index has no `@layer` rules.
    pub fn map_for(&self, index: usize) -> Option<Arc<[u16]>> {
        self.maps.get(index).and_then(Clone::clone)
    }

    /// Translates `local_layer` through an optional index map, defaulting to
    /// [`UNLAYERED_LAYER`] when unlayered or no map is present.
    #[inline]
    pub fn map_layer(map: Option<&[u16]>, local_layer: u16) -> u16 {
        match map {
            Some(map) => map
                .get(usize::from(local_layer))
                .copied()
                .unwrap_or(UNLAYERED_LAYER),
            None => UNLAYERED_LAYER,
        }
    }
}

fn merge_subtree(
    local: &CascadeLayerTree,
    local_id: u16,
    merged: &mut CascadeLayerTree,
    merged_id: u16,
    local_to_merged: &mut [u16],
) {
    local_to_merged[usize::from(local_id)] = merged_id;
    for &child_local in &local.nodes[usize::from(local_id)].children {
        let child_merged = match &local.nodes[usize::from(child_local)].name {
            Some(name) => merged.get_or_add_child(merged_id, name),
            None => merged.add_anonymous(merged_id),
        };
        merge_subtree(local, child_local, merged, child_merged, local_to_merged);
    }
}

fn assign_post_order(tree: &CascadeLayerTree, id: u16, out: &mut [u16], next: &mut u16) {
    for &child in &tree.nodes[usize::from(id)].children {
        assign_post_order(tree, child, out, next);
    }
    if id == 0 {
        out[0] = UNLAYERED_LAYER;
    } else {
        out[usize::from(id)] = *next;
        if *next < MAX_EXPLICIT_LAYER {
            *next = next.saturating_add(1);
        }
    }
}

/// An active declaration block in a set, with the index of the sheet it came
/// from (of those the set was made of), for what its `url()`s resolve against,
/// its local cascade layer index (`0` = unlayered implicit root), and its
/// enclosing `@container` query chain handle (`0` = none, `1..=u16::MAX-1` =
/// 1-based index into `RuleSet::container_queries`, `u16::MAX` = lookup in
/// `RuleSet::container_query_overflow`).
///
/// Holds [`CssPropertyValueSet`] directly rather than [`StyleRule`] so both
/// style rules and `CSSNestedDeclarations` share one 16-byte hot-path entry;
/// `container_query` occupies the existing 2-byte struct tail padding.
pub struct ActiveRule {
    pub block: Arc<CssPropertyValueSet>,
    pub sheet: u32,
    pub local_layer: u16,
    pub container_query: u16,
}

const _: () = assert!(std::mem::size_of::<ActiveRule>() == 16);

/// Sentinel in [`ActiveRule::container_query`] indicating that the 1-based
/// index into [`RuleSet::container_queries`] is stored in
/// `RuleSet::container_query_overflow` keyed by `rule_index`.
const CONTAINER_QUERY_OVERFLOW: u16 = u16::MAX;

/// One node in a linked `@container` ancestor chain stored on [`RuleSet`].
/// Nested `@container` blocks share outer prefixes via `parent` (`0` = root).
#[derive(Clone)]
pub struct ContainerQueryNode {
    /// 1-based index of the enclosing `@container` node, or `0` if outermost.
    pub parent: u32,
    pub query: Arc<crate::container::ContainerQueryList>,
}

/// One node in a linked `@scope` ancestor chain stored on [`RuleSet`].
/// Nested `@scope` blocks share outer prefixes via `parent` (`0` = root).
#[derive(Clone)]
pub struct ScopeNode {
    /// 1-based index of the enclosing `@scope` node, or `0` if outermost.
    pub parent: u32,
    /// Index of the sheet in this [`RuleSet`] that owns this `@scope` rule,
    /// used to look up the sheet's implicit scoping root when `start` is `None`.
    pub sheet: u32,
    /// `<scope-start>` selector list (with any enclosing `StyleRule`'s `&`
    /// already expanded), or `None` for an implicit (prelude-less) `@scope`.
    pub start: Option<Arc<SelectorList<Impl>>>,
    /// `<scope-end>` selector list (parsed under `ParseRelative::ForScope`),
    /// or `None` when omitted.
    pub end: Option<Arc<SelectorList<Impl>>>,
}

/// Which stylesheet rule produced an [`ActiveRule`], for `explain()` and
/// DevTools (`CSS.getMatchedStylesForNode`). Kept parallel to `RuleSet::rules`
/// so [`ActiveRule`] stays 16 bytes on the matching hot path.
#[derive(Clone)]
pub enum ActiveRuleOrigin {
    /// A style rule's own leading declaration block (top-level or nested).
    Style(Arc<StyleRule>),
    /// A `CSSNestedDeclarations` rule nested inside a [`StyleRule`], paired
    /// with its nearest enclosing [`StyleRule`] whose expanded selector list
    /// it inherits directly (without wrapping in `:is()`).
    NestedDeclarations {
        rule: Arc<NestedDeclarationsRule>,
        owner: Arc<StyleRule>,
    },
    /// A `CSSNestedDeclarations` rule whose nearest enclosing style/scope
    /// ancestor is an `@scope` rule: matched against `:where(:scope)` (zero
    /// specificity) on the `@scope` root.
    ScopedDeclarations { rule: Arc<NestedDeclarationsRule> },
}

impl ActiveRuleOrigin {
    /// Whether `other` is the same rule, not one that says the same.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Style(rule), Self::Style(other)) => Arc::ptr_eq(rule, other),
            (
                Self::NestedDeclarations { rule, .. } | Self::ScopedDeclarations { rule },
                Self::NestedDeclarations { rule: other, .. }
                | Self::ScopedDeclarations { rule: other },
            ) => Arc::ptr_eq(rule, other),
            _ => false,
        }
    }

    /// The style rule providing the selector list, or `None` for bare
    /// declarations directly inside `@scope` (which match `:where(:scope)`).
    pub fn style_rule(&self) -> Option<&Arc<StyleRule>> {
        match self {
            Self::Style(rule) => Some(rule),
            Self::NestedDeclarations { owner, .. } => Some(owner),
            Self::ScopedDeclarations { .. } => None,
        }
    }
}

/// Whether `selector`'s subject element compound contains `:host` / `:host()`,
/// directly or inside any branch of a subject `:is()` / `:where()` (such as
/// `:host { &::before {} }` expanded to `:is(:host)::before`).
pub fn subject_has_host(selector: &Selector<Impl>) -> bool {
    let mut iter = selector.iter();
    loop {
        for component in &mut iter {
            match component {
                Component::Host(_) => return true,
                Component::Is(list) | Component::Where(list)
                    if list.slice().iter().any(subject_has_host) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        if iter.next_sequence() != Some(Combinator::PseudoElement) {
            return false;
        }
    }
}

/// Whether `selector`'s subject element compound can *only* match a shadow host
/// (either a direct `:host` / `:host()` or a subject `:is()` / `:where()` in
/// which every branch requires `:host`).
pub fn subject_only_host(selector: &Selector<Impl>) -> bool {
    let mut iter = selector.iter();
    loop {
        for component in &mut iter {
            match component {
                Component::Host(_) => return true,
                Component::Is(list) | Component::Where(list) => {
                    let slice = list.slice();
                    if !slice.is_empty() && slice.iter().all(subject_only_host) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        if iter.next_sequence() != Some(Combinator::PseudoElement) {
            return false;
        }
    }
}

/// Enclosing style rule context while flattening nested rules into a
/// [`RuleSet`].
struct NestingParent<'a> {
    owner: &'a Arc<StyleRule>,
    /// Expanded selector list of `owner`, or `None` when `owner` is top-level
    /// (whose `owner.selectors` is already expanded).
    expanded: Option<Arc<SelectorList<Impl>>>,
}

/// A `@keyframes` rule active in a set, tagged with its sheet index and local
/// cascade layer (`0` = unlayered implicit root) so the TreeScope can resolve
/// conflicts by cascade layer order (CSS Cascade 5 § 6.4.4).
pub struct ActiveKeyframes {
    pub rule: Arc<KeyframesRule>,
    pub sheet: u32,
    pub local_layer: u16,
}

/// A valid `@font-face` rule active in a set, tagged with its sheet index and
/// local cascade layer (`0` = unlayered implicit root) in declaration order
/// (Blink's `RuleSet::font_face_rules_`).
#[derive(Clone)]
pub struct ActiveFontFace {
    pub rule: Arc<FontFaceRule>,
    pub sheet: u32,
    pub local_layer: u16,
}

/// A valid `@property` rule active in a set, tagged with its sheet index and
/// local cascade layer (`0` = unlayered implicit root) in declaration order
/// (Blink's `RuleSet::property_rules_`).
#[derive(Clone)]
pub struct ActiveProperty {
    pub rule: Arc<PropertyRule>,
    pub sheet: u32,
    pub local_layer: u16,
}

/// The selectors of one or more sheets by bucket. Ids and classes are
/// keyed by their `name_hash`, which is ASCII case-insensitive, whatever
/// the sheet's case: one sheet may be cascaded in a quirks mode document,
/// where they match ASCII case-insensitively, and in a standards mode one,
/// where the extra selectors found don't match.
#[derive(Default)]
pub struct RuleSet {
    /// The active declaration blocks whose conditions held, in order.
    rules: Vec<ActiveRule>,
    /// Cold parallel provenance for each entry in `rules`.
    origins: Vec<ActiveRuleOrigin>,
    /// Expanded selector lists for nested rules (and nested declarations under
    /// a nested style rule), keyed by `rule_index`. Empty (zero heap
    /// allocation) for stylesheets without CSS nesting.
    expanded_selectors: FxHashMap<u32, Arc<SelectorList<Impl>>>,
    /// Each media query list evaluated in making it, with its result
    /// (Blink's `media_query_set_results_`).
    media_results: Vec<(Arc<MediaQueryList>, bool)>,
    ids: NameBuckets,
    classes: NameBuckets,
    /// By the name as written and, when it differs, ASCII lowercase: an
    /// HTML element in an HTML document matches the lowercase one, any
    /// other element the name as written (`clipPath`), as `selectors` does.
    tags: FxHashMap<Box<str>, Vec<RuleData>>,
    /// Whatever has none of those in its rightmost compound: `*`,
    /// attributes, pseudo-classes, `:is()`.
    other: Vec<RuleData>,
    /// The selectors whose rightmost compound is `:host` or `:host()`.
    host: Vec<RuleData>,
    /// The selectors with `::slotted()`.
    slotted: Vec<RuleData>,
    /// The selectors whose pseudo-element is an element of a UA shadow
    /// tree.
    shadow_pseudo: Vec<RuleData>,
    /// The `@keyframes` whose conditions held, by name, keeping the last
    /// declaration per `local_layer` so the TreeScope resolves cross-layer
    /// priority after merging its [`CascadeLayerMap`] (Blink's
    /// `RuleSet::keyframes_rules_`).
    keyframes: FxHashMap<Arc<str>, Vec<ActiveKeyframes>>,
    /// Active valid `@font-face` rules whose conditions held, in declaration
    /// order. Multiple entries for the same `font-family` coexist.
    font_faces: Vec<ActiveFontFace>,
    /// Active valid `@property` rules whose conditions held (excluding those
    /// inside `@container`), in declaration order.
    properties: Vec<ActiveProperty>,
    /// Local cascade layer tree for `@layer` rules active in this set.
    layers: CascadeLayerTree,
    /// Linked `@container` query chains referenced by [`ActiveRule::container_query`].
    /// Empty (zero allocation) for stylesheets without `@container` rules.
    container_queries: Vec<ContainerQueryNode>,
    /// Overflow map when a sheet has `>= u16::MAX` distinct `@container` blocks,
    /// mapping `rule_index` to its 1-based index into `container_queries`.
    container_query_overflow: FxHashMap<u32, u32>,
    /// Whether any `@container` query in this set contains a `style(...)`
    /// feature (allows zero-overhead fast paths on pages without style queries).
    has_style_container_queries: bool,
    /// Whether any `style(...)` query in this set uses `inherit` or `unset`
    /// keywords (which depend on the queried container's parent element).
    has_style_inherit_queries: bool,
    /// Linked `@scope` ancestor chains referenced by `rule_scopes`.
    /// Empty (zero allocation) for stylesheets without `@scope` rules.
    scopes: Vec<ScopeNode>,
    /// Per-rule 1-based index into `scopes` (`0` = unscoped), parallel to
    /// `rules`. Lazily allocated only when `scopes` is non-empty so sheets
    /// without `@scope` pay zero allocation and [`ActiveRule`] stays 16 bytes.
    rule_scopes: Vec<u32>,
    /// Common outermost `@scope` ID (`parent == 0`) shared by every active rule
    /// in this set: `0` when no rules added yet, `1..u32::MAX` when all rules
    /// live under that single outermost scope, `u32::MAX` if mixed or unscoped.
    common_outer_scope: u32,
    /// Lazily instantiated `:where(:scope)` (`Component::ImplicitScope`, zero
    /// specificity) selector list shared by bare `CSSNestedDeclarations` rules
    /// directly inside `@scope` within this [`RuleSet`].
    implicit_scope_selectors: Option<SelectorList<Impl>>,
}

impl RuleSet {
    /// A set of `rules`, which have no conditions.
    pub fn new<'a>(rules: impl IntoIterator<Item = &'a Arc<StyleRule>>) -> Self {
        let mut set = Self::default();
        for rule in rules {
            set.add_style_rule(rule, 0, 0, 0, 0, 0, None);
        }
        set
    }

    /// Adds `rules`, of sheet `sheet`: the style rules, nested rules, nested
    /// declaration runs, and those of the group rules whose conditions hold in
    /// `environment` (Blink's `RuleSet::AddChildRules`).
    pub fn add_rules(&mut self, rules: &[CssRule], environment: &MediaEnvironment, sheet: u32) {
        self.add_rules_in_layer(rules, environment, sheet, 0, 0, 0, 0, None);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "recursive RuleSet builder threads active layer, container, scope, and nesting parent state"
    )]
    fn add_rules_in_layer(
        &mut self,
        rules: &[CssRule],
        environment: &MediaEnvironment,
        sheet: u32,
        current_layer: u16,
        current_container: u32,
        current_scope: u32,
        outer_scope: u32,
        parent: Option<&NestingParent<'_>>,
    ) {
        for rule in rules {
            match rule {
                CssRule::Style(rule) => {
                    let expanded = self.add_style_rule(
                        rule,
                        sheet,
                        current_layer,
                        current_container,
                        current_scope,
                        outer_scope,
                        parent,
                    );
                    if !rule.rules.is_empty() {
                        let child_parent = NestingParent {
                            owner: rule,
                            expanded,
                        };
                        self.add_rules_in_layer(
                            &rule.rules,
                            environment,
                            sheet,
                            current_layer,
                            current_container,
                            current_scope,
                            outer_scope,
                            Some(&child_parent),
                        );
                    }
                }
                CssRule::NestedDeclarations(decl) => {
                    if let Some(parent) = parent {
                        self.add_nested_declarations(
                            decl,
                            sheet,
                            current_layer,
                            current_container,
                            current_scope,
                            outer_scope,
                            parent,
                        );
                    } else if current_scope != 0 {
                        self.add_scoped_declarations(
                            decl,
                            sheet,
                            current_layer,
                            current_container,
                            current_scope,
                            outer_scope,
                        );
                    }
                }
                CssRule::Import(import) => self.add_imported_rules(
                    import,
                    environment,
                    sheet,
                    current_layer,
                    current_container,
                    current_scope,
                    outer_scope,
                ),
                CssRule::Media(media) => {
                    if self.match_media(&media.media, environment) {
                        self.add_rules_in_layer(
                            &media.rules,
                            environment,
                            sheet,
                            current_layer,
                            current_container,
                            current_scope,
                            outer_scope,
                            parent,
                        );
                    }
                }
                CssRule::Supports(supports) => {
                    if supports.supported {
                        self.add_rules_in_layer(
                            &supports.rules,
                            environment,
                            sheet,
                            current_layer,
                            current_container,
                            current_scope,
                            outer_scope,
                            parent,
                        );
                    }
                }
                CssRule::Container(container) => {
                    if container.query.has_style_feature() {
                        self.has_style_container_queries = true;
                        if container.query.uses_inherit_keyword() {
                            self.has_style_inherit_queries = true;
                        }
                    }
                    self.container_queries.push(ContainerQueryNode {
                        parent: current_container,
                        query: container.query.clone(),
                    });
                    let sub_container =
                        u32::try_from(self.container_queries.len()).unwrap_or(u32::MAX);
                    self.add_rules_in_layer(
                        &container.rules,
                        environment,
                        sheet,
                        current_layer,
                        sub_container,
                        current_scope,
                        outer_scope,
                        parent,
                    );
                }
                CssRule::Scope(scope) => {
                    let start = scope.start.as_ref().map(|start| match parent {
                        Some(parent) => {
                            let parent_list = parent
                                .expanded
                                .as_deref()
                                .unwrap_or(&parent.owner.selectors);
                            Arc::new(start.replace_parent_selector(parent_list))
                        }
                        None => Arc::new(start.clone()),
                    });
                    let end = scope.end.as_ref().map(|end| Arc::new(end.clone()));
                    let (sub_scope, sub_outer) =
                        self.push_scope(sheet, start, end, current_scope, outer_scope);
                    // Inside `@scope`, the nearest style/scope ancestor is this
                    // `@scope`, so `parent` resets to `None`: direct child
                    // style rules keep `&` as `:where(:scope)` and bare
                    // declarations become `ScopedDeclarations`.
                    self.add_rules_in_layer(
                        &scope.rules,
                        environment,
                        sheet,
                        current_layer,
                        current_container,
                        sub_scope,
                        sub_outer,
                        None,
                    );
                }
                CssRule::LayerStatement(statement) => {
                    for name in statement.names.iter() {
                        let _ = self.layers.get_or_add_named(current_layer, name.segments());
                    }
                }
                CssRule::LayerBlock(layer) => {
                    let sub_layer = match &layer.name {
                        Some(name) => self.layers.get_or_add_named(current_layer, name.segments()),
                        None => self.layers.add_anonymous(current_layer),
                    };
                    self.add_rules_in_layer(
                        &layer.rules,
                        environment,
                        sheet,
                        sub_layer,
                        current_container,
                        current_scope,
                        outer_scope,
                        parent,
                    );
                }
                CssRule::Keyframes(keyframes) => {
                    let entries = self.keyframes.entry(keyframes.name.clone()).or_default();
                    let active = ActiveKeyframes {
                        rule: keyframes.clone(),
                        sheet,
                        local_layer: current_layer,
                    };
                    if let Some(existing) = entries
                        .iter_mut()
                        .find(|entry| entry.local_layer == current_layer)
                    {
                        *existing = active;
                    } else {
                        entries.push(active);
                    }
                }
                CssRule::Keyframe(_) => {}
                CssRule::FontFace(font_face) => {
                    if font_face.is_valid() {
                        self.font_faces.push(ActiveFontFace {
                            rule: font_face.clone(),
                            sheet,
                            local_layer: current_layer,
                        });
                    }
                }
                CssRule::Property(property) => {
                    // CSS Conditional 5 § 4: `@property` inside `@container`
                    // does not register globally.
                    if current_container == 0 {
                        self.properties.push(ActiveProperty {
                            rule: property.clone(),
                            sheet,
                            local_layer: current_layer,
                        });
                    }
                }
            }
        }
    }

    /// Adds the rules `import` imported, if its conditions hold, as though
    /// they were where it is (Blink's `RuleSet::AddRulesFromSheet` of a
    /// child sheet): in its layer, which is there whether its sheet came or
    /// not, and in its scope, inside those `import` is in itself. They are
    /// `sheet`'s too, the outermost sheet's: its element's parent is the
    /// root of a scope with no start.
    #[expect(
        clippy::too_many_arguments,
        reason = "recursive RuleSet builder threads active layer, container, and scope state"
    )]
    fn add_imported_rules(
        &mut self,
        import: &ImportRule,
        environment: &MediaEnvironment,
        sheet: u32,
        current_layer: u16,
        current_container: u32,
        current_scope: u32,
        outer_scope: u32,
    ) {
        if matches!(import.sheet, ImportedSheet::Refused) {
            return;
        }
        if !import.media.is_empty() && !self.match_media(&import.media, environment) {
            return;
        }
        let layer = match &import.prelude.layer {
            None => current_layer,
            Some(ImportLayer::Anonymous) => self.layers.add_anonymous(current_layer),
            Some(ImportLayer::Named(name)) => {
                self.layers.get_or_add_named(current_layer, name.segments())
            }
        };
        let rules = import.rules();
        if rules.is_empty() {
            return;
        }
        let (scope, outer) = match &import.prelude.scope {
            None => (current_scope, outer_scope),
            Some(scope) => self.push_scope(
                sheet,
                scope.start.clone(),
                scope.end.clone(),
                current_scope,
                outer_scope,
            ),
        };
        self.add_rules_in_layer(
            rules,
            environment,
            sheet,
            layer,
            current_container,
            scope,
            outer,
            None,
        );
    }

    /// Adds a scope inside `current` (`0`: none): its ID, and that of the
    /// outermost scope it is in, `outer` (`0`: itself).
    fn push_scope(
        &mut self,
        sheet: u32,
        start: Option<Arc<SelectorList<Impl>>>,
        end: Option<Arc<SelectorList<Impl>>>,
        current: u32,
        outer: u32,
    ) -> (u32, u32) {
        self.scopes.push(ScopeNode {
            parent: current,
            sheet,
            start,
            end,
        });
        let scope = u32::try_from(self.scopes.len()).unwrap_or(u32::MAX);
        (scope, if outer == 0 { scope } else { outer })
    }

    /// Local cascade layer tree built from active `@layer` rules in this set.
    pub fn layers(&self) -> &CascadeLayerTree {
        &self.layers
    }

    /// Whether `media` matches in `environment`, remembered with the result
    /// (Blink's `RuleSet::MatchMediaForAddRules`): a sheet's own `media`
    /// is evaluated here too.
    pub fn match_media(
        &mut self,
        media: &Arc<MediaQueryList>,
        environment: &MediaEnvironment,
    ) -> bool {
        let matches = media.matches(environment);
        self.media_results.push((media.clone(), matches));
        matches
    }

    /// Whether some media query evaluated in making it comes out otherwise
    /// in `environment`: it must be made again.
    pub fn did_media_query_results_change(&self, environment: &MediaEnvironment) -> bool {
        self.media_results
            .iter()
            .any(|(media, matched)| media.matches(environment) != *matched)
    }

    /// Whether some media query was evaluated in making it.
    pub fn depends_on_media(&self) -> bool {
        !self.media_results.is_empty()
    }

    /// Its active rules, in order: `RuleData::rule` indexes them.
    pub fn rules(&self) -> &[ActiveRule] {
        &self.rules
    }

    /// The provenance (original `StyleRule` or `NestedDeclarationsRule`) for
    /// active rule `rule_index`.
    #[inline]
    pub fn rule_origin(&self, rule_index: usize) -> &ActiveRuleOrigin {
        &self.origins[rule_index]
    }

    /// The effective selector list used to match active rule `rule_index`
    /// (desugared via `replace_parent_selector` for nested style rules, or
    /// inherited directly from the enclosing style rule for
    /// `CSSNestedDeclarations`).
    #[inline]
    pub fn rule_selectors(&self, rule_index: usize) -> &SelectorList<Impl> {
        if !self.expanded_selectors.is_empty()
            && let Ok(key) = u32::try_from(rule_index)
            && let Some(expanded) = self.expanded_selectors.get(&key)
        {
            return expanded;
        }
        match self.origins[rule_index].style_rule() {
            Some(style) => &style.selectors,
            None => self
                .implicit_scope_selectors
                .as_ref()
                .expect("ScopedDeclarations initializes implicit_scope_selectors"),
        }
    }

    /// The active `@keyframes` rules named `name` (case-sensitively), one per
    /// distinct local cascade layer.
    pub fn keyframes_for(&self, name: &str) -> &[ActiveKeyframes] {
        self.keyframes.get(name).map_or(&[], Vec::as_slice)
    }

    /// Whether it has a `@keyframes`.
    pub fn has_keyframes(&self) -> bool {
        !self.keyframes.is_empty()
    }

    /// Active valid `@font-face` rules in declaration order.
    pub fn font_faces(&self) -> &[ActiveFontFace] {
        &self.font_faces
    }

    /// Whether it has at least one valid `@font-face`.
    pub fn has_font_faces(&self) -> bool {
        !self.font_faces.is_empty()
    }

    /// Active valid `@property` rules in declaration order.
    pub fn properties(&self) -> &[ActiveProperty] {
        &self.properties
    }

    /// Whether it has at least one active `@property`.
    pub fn has_properties(&self) -> bool {
        !self.properties.is_empty()
    }

    /// Whether any rule in this set is enclosed in an `@container` block.
    #[inline]
    pub fn has_container_queries(&self) -> bool {
        !self.container_queries.is_empty()
    }

    /// Whether any `@container` block in this set contains a `style(...)` query.
    #[inline]
    pub fn has_style_container_queries(&self) -> bool {
        self.has_style_container_queries
    }

    /// Whether any `style(...)` query in this set uses `inherit` or `unset`.
    #[inline]
    pub fn has_style_inherit_queries(&self) -> bool {
        self.has_style_inherit_queries
    }

    /// Returns the 1-based [`ContainerQueryNode`] index for `rule_index`, or
    /// `None` if that rule has no enclosing `@container` block.
    #[inline]
    pub fn container_query_id(&self, rule_index: usize) -> Option<u32> {
        let raw = self.rules[rule_index].container_query;
        if raw == 0 {
            None
        } else if raw == CONTAINER_QUERY_OVERFLOW {
            u32::try_from(rule_index)
                .ok()
                .and_then(|key| self.container_query_overflow.get(&key).copied())
        } else {
            Some(u32::from(raw))
        }
    }

    /// Returns the [`ContainerQueryNode`] for 1-based `id`.
    #[inline]
    pub fn container_query_node(&self, id: u32) -> &ContainerQueryNode {
        &self.container_queries[id.saturating_sub(1) as usize]
    }

    /// Whether any active `@scope` rule was encountered while building this set.
    #[inline]
    pub fn has_scopes(&self) -> bool {
        !self.scopes.is_empty()
    }

    /// Whether any active `@scope` rule in this set omits `<scope-start>`
    /// (implicit scoping root).
    #[inline]
    pub fn has_implicit_scope(&self) -> bool {
        self.scopes.iter().any(|scope| scope.start.is_none())
    }

    /// All [`ScopeNode`] entries (1-based indexing in `rule_scopes` and
    /// `ScopeNode::parent`).
    #[inline]
    pub fn scopes(&self) -> &[ScopeNode] {
        &self.scopes
    }

    /// Returns the [`ScopeNode`] for 1-based `id`.
    #[inline]
    pub fn scope_node(&self, id: u32) -> &ScopeNode {
        &self.scopes[id.saturating_sub(1) as usize]
    }

    /// Returns the 1-based [`ScopeNode`] index for `rule_index`, or `0` if that
    /// rule is not enclosed in any `@scope`.
    #[inline]
    pub fn rule_scope_id(&self, rule_index: usize) -> u32 {
        self.rule_scopes.get(rule_index).copied().unwrap_or(0)
    }

    /// If every active rule in this set lies under one outermost `@scope`
    /// (`parent == 0`), returns its 1-based ID for whole-index early rejection
    /// (generalizing Blink's `RuleSet::SingleScope()`).
    #[inline]
    pub fn single_outer_scope(&self) -> Option<u32> {
        (!self.rules.is_empty()
            && self.common_outer_scope != 0
            && self.common_outer_scope != u32::MAX)
            .then_some(self.common_outer_scope)
    }

    fn record_rule_scope(&mut self, rule_index: u32, current_scope: u32, outer_scope: u32) {
        if !self.scopes.is_empty() {
            let target = rule_index as usize;
            if self.rule_scopes.len() < target {
                self.rule_scopes.resize(target, 0);
            }
            self.rule_scopes.push(current_scope);
        }
        if outer_scope == 0 {
            self.common_outer_scope = u32::MAX;
        } else if self.common_outer_scope == 0 {
            self.common_outer_scope = outer_scope;
        } else if self.common_outer_scope != outer_scope {
            self.common_outer_scope = u32::MAX;
        }
    }

    /// Encodes a 1-based `container_id` (`0` = none) into `ActiveRule::container_query`,
    /// spilling into `container_query_overflow` if `container_id >= u16::MAX`.
    fn encode_container_query(&mut self, rule_index: u32, container_id: u32) -> u16 {
        if container_id == 0 {
            0
        } else if container_id < u32::from(CONTAINER_QUERY_OVERFLOW) {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "checked strictly less than u16::MAX"
            )]
            {
                container_id as u16
            }
        } else {
            self.container_query_overflow
                .insert(rule_index, container_id);
            CONTAINER_QUERY_OVERFLOW
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::too_many_arguments,
        reason = "rules and a rule's selectors are parsed from text in memory: fewer than \
                  2^32 of either"
    )]
    fn add_style_rule(
        &mut self,
        rule: &Arc<StyleRule>,
        sheet: u32,
        local_layer: u16,
        current_container: u32,
        current_scope: u32,
        outer_scope: u32,
        parent: Option<&NestingParent<'_>>,
    ) -> Option<Arc<SelectorList<Impl>>> {
        if cfg!(debug_assertions) {
            RULES_ADDED.set(RULES_ADDED.get().wrapping_add(1));
        }
        let rule_index = self.rules.len() as u32;
        let expanded = parent.map(|parent| {
            let parent_list = parent
                .expanded
                .as_deref()
                .unwrap_or(&parent.owner.selectors);
            Arc::new(rule.selectors.replace_parent_selector(parent_list))
        });
        let selectors = expanded.as_deref().unwrap_or(&rule.selectors);
        self.index_selectors(rule_index, selectors);
        if let Some(expanded) = &expanded {
            self.expanded_selectors.insert(rule_index, expanded.clone());
        }
        let container_query = self.encode_container_query(rule_index, current_container);
        self.rules.push(ActiveRule {
            block: rule.block.clone(),
            sheet,
            local_layer,
            container_query,
        });
        self.origins.push(ActiveRuleOrigin::Style(rule.clone()));
        self.record_rule_scope(rule_index, current_scope, outer_scope);
        expanded
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::too_many_arguments,
        reason = "rules and a rule's selectors are parsed from text in memory: fewer than \
                  2^32 of either"
    )]
    fn add_nested_declarations(
        &mut self,
        decl: &Arc<NestedDeclarationsRule>,
        sheet: u32,
        local_layer: u16,
        current_container: u32,
        current_scope: u32,
        outer_scope: u32,
        parent: &NestingParent<'_>,
    ) {
        if cfg!(debug_assertions) {
            RULES_ADDED.set(RULES_ADDED.get().wrapping_add(1));
        }
        let rule_index = self.rules.len() as u32;
        let selectors = parent
            .expanded
            .as_deref()
            .unwrap_or(&parent.owner.selectors);
        self.index_selectors(rule_index, selectors);
        if let Some(expanded) = &parent.expanded {
            self.expanded_selectors.insert(rule_index, expanded.clone());
        }
        let container_query = self.encode_container_query(rule_index, current_container);
        self.rules.push(ActiveRule {
            block: decl.block.clone(),
            sheet,
            local_layer,
            container_query,
        });
        self.origins.push(ActiveRuleOrigin::NestedDeclarations {
            rule: decl.clone(),
            owner: parent.owner.clone(),
        });
        self.record_rule_scope(rule_index, current_scope, outer_scope);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "rules are parsed from text in memory: fewer than 2^32"
    )]
    fn add_scoped_declarations(
        &mut self,
        decl: &Arc<NestedDeclarationsRule>,
        sheet: u32,
        local_layer: u16,
        current_container: u32,
        current_scope: u32,
        outer_scope: u32,
    ) {
        if cfg!(debug_assertions) {
            RULES_ADDED.set(RULES_ADDED.get().wrapping_add(1));
        }
        let rule_index = self.rules.len() as u32;
        let selectors = self
            .implicit_scope_selectors
            .get_or_insert_with(SelectorList::implicit_scope)
            .clone();
        self.index_selectors(rule_index, &selectors);
        let container_query = self.encode_container_query(rule_index, current_container);
        self.rules.push(ActiveRule {
            block: decl.block.clone(),
            sheet,
            local_layer,
            container_query,
        });
        self.origins
            .push(ActiveRuleOrigin::ScopedDeclarations { rule: decl.clone() });
        self.record_rule_scope(rule_index, current_scope, outer_scope);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a rule's selectors are parsed from text in memory: fewer than 2^32"
    )]
    fn index_selectors(&mut self, rule_index: u32, list: &SelectorList<Impl>) {
        for (selector_index, selector) in list.slice().iter().enumerate() {
            let data = RuleData {
                rule: rule_index,
                selector: selector_index as u32,
                specificity: selector.specificity(),
                // In a standards mode document's terms: `name_hash` is
                // case-insensitive, so they hold in a quirks mode one too.
                ancestor_hashes: AncestorHashes::new(selector, QuirksMode::NoQuirks).packed_hashes,
            };
            self.add(selector, data);
        }
    }

    /// Puts `selector` in one bucket, the one fewest elements look in:
    /// its id's, else its class's, else its name's (Blink's
    /// `RuleSet::FindBestRuleSetAndAdd`).
    fn add(&mut self, selector: &Selector<Impl>, data: RuleData) {
        let mut id = None;
        let mut class = None;
        let mut tag = None;
        let mut host = false;
        let mut slotted = false;
        let mut shadow_pseudo = false;
        // The rightmost compound only: `iter` stops at its combinator.
        // What is inside `:is()`, `:where()`, `:not()` and `:has()` doesn't
        // count (`:not(.a)` matches what has no class `a`). A pseudo-element
        // is a compound of its own, after its element's: that one is the
        // element's (`.a::before` is in `a`'s bucket, as in Blink).
        let mut iter = selector.iter();
        loop {
            for component in &mut iter {
                match component {
                    Component::ID(name) => id = Some(&name.0),
                    Component::Class(name) => class = class.or(Some(&name.0)),
                    Component::LocalName(name) => tag = Some((&name.name.0, &name.lower_name.0)),
                    Component::Host(_) => host = true,
                    Component::Slotted(_) => slotted = true,
                    Component::PseudoElement(pseudo) => {
                        shadow_pseudo |= pseudo.shadow_pseudo_id().is_some();
                    }
                    _ => {}
                }
            }
            if iter.next_sequence() != Some(Combinator::PseudoElement) {
                break;
            }
        }
        let has_host = host || subject_has_host(selector);
        let only_host = host || subject_only_host(selector);
        if slotted {
            self.slotted.push(data);
        } else if shadow_pseudo {
            self.shadow_pseudo.push(data);
        } else if only_host {
            self.host.push(data);
        } else {
            if has_host {
                self.host.push(data);
            }
            if let Some(id) = id {
                self.ids.push(id, data);
            } else if let Some(class) = class {
                self.classes.push(class, data);
            } else if let Some((name, lower)) = tag {
                push(&mut self.tags, name.as_str().into(), data);
                if lower != name {
                    push(&mut self.tags, lower.as_str().into(), data);
                }
            } else {
                self.other.push(data);
            }
        }
    }

    /// Adds to `out` the selectors an element with this `id`, these
    /// `classes` (each with its `name_hash`) and this `local_name` may
    /// match, in no particular order and maybe more than once (an element's
    /// `Foo` and `foo` classes look in the same bucket).
    pub fn collect(
        &self,
        id: Option<(&str, u32)>,
        classes: impl IntoIterator<Item = (impl AsRef<str>, u32)>,
        local_name: &str,
        out: &mut Vec<RuleData>,
    ) {
        if let Some((id, hash)) = id {
            out.extend_from_slice(self.ids.get(id, hash));
        }
        for (class, hash) in classes {
            out.extend_from_slice(self.classes.get(class.as_ref(), hash));
        }
        if let Some(found) = self.tags.get(local_name) {
            out.extend_from_slice(found);
        }
        out.extend_from_slice(&self.other);
    }
}

impl RuleSet {
    /// The `:host` and `:host()` selectors, which only a shadow host
    /// matches (with its shadow tree's sheets).
    pub fn host_rules(&self) -> &[RuleData] {
        &self.host
    }

    /// The `::slotted()` selectors, which only elements assigned to a slot
    /// of the sheets' shadow tree match.
    pub fn slotted_rules(&self) -> &[RuleData] {
        &self.slotted
    }

    /// The selectors for an element of a UA shadow tree, which only that
    /// element matches (with its host's tree's sheets).
    pub fn shadow_pseudo_rules(&self) -> &[RuleData] {
        &self.shadow_pseudo
    }
}

fn push(map: &mut FxHashMap<Box<str>, Vec<RuleData>>, key: Box<str>, data: RuleData) {
    map.entry(key).or_default().push(data);
}

/// Buckets by an id's or a class's `name_hash`, each with its name ASCII
/// lowercase: an element looks one up by its own name's hash, worked out
/// once (`dom` keeps it), with no string hashed or lowercased again.
#[derive(Default)]
struct NameBuckets(FxHashMap<u32, Vec<NamedRules>>);

/// A name ASCII lowercase, and its bucket.
type NamedRules = (Box<str>, Vec<RuleData>);

impl NameBuckets {
    fn push(&mut self, name: &str, data: RuleData) {
        let names = self.0.entry(name_hash(name)).or_default();
        match names
            .iter_mut()
            .find(|(other, _)| other.eq_ignore_ascii_case(name))
        {
            Some((_, rules)) => rules.push(data),
            None => names.push((name.to_ascii_lowercase().into(), vec![data])),
        }
    }

    /// The bucket of `name`, whose `name_hash` is `hash`, ASCII
    /// case-insensitively.
    fn get(&self, name: &str, hash: u32) -> &[RuleData] {
        debug_assert_eq!(hash, name_hash(name));
        self.0
            .get(&hash)
            .and_then(|names| {
                names
                    .iter()
                    .find(|(other, _)| other.eq_ignore_ascii_case(name))
            })
            .map_or(&[], |(_, rules)| rules.as_slice())
    }
}

#[cfg(test)]
mod layer_tests {
    use super::*;
    use crate::StyleSheetContents;

    fn set_of(css: &str, width: f32) -> RuleSet {
        let contents = StyleSheetContents::parse(css, None);
        let env = MediaEnvironment::new(width, 600.0, 1.0);
        let mut set = RuleSet::default();
        set.add_rules(contents.rules(), &env, 0);
        set
    }

    #[test]
    fn empty_when_no_layers_and_post_order_across_sheets() {
        let plain = set_of(".a { color: red; }", 800.0);
        assert!(!plain.layers().has_layers());
        assert!(plain.layers().is_empty());
        let empty_map = CascadeLayerMap::build([plain.layers()]);
        assert!(!empty_map.has_layers());
        assert!(empty_map.map_for(0).is_none());
        assert_eq!(CascadeLayerMap::map_layer(None, 0), UNLAYERED_LAYER);

        // Split nested named + anonymous layers across two sheets.
        let s1 = set_of(
            "@layer a { @layer b { .ab {} } .a {} }\n\
             @layer { .anon1 {} }",
            800.0,
        );
        let s2 = set_of(
            "@layer a.c { .ac {} }\n\
             @layer a.b { .ab2 {} }\n\
             @layer { .anon2 {} }\n\
             .unlayered {}",
            800.0,
        );
        let map = CascadeLayerMap::build([s1.layers(), s2.layers()]);
        assert!(map.has_layers());
        let m1 = map.map_for(0).unwrap();
        let m2 = map.map_for(1).unwrap();
        let order = |m: &[u16], set: &RuleSet, idx: usize| {
            CascadeLayerMap::map_layer(Some(m), set.rules()[idx].local_layer)
        };
        let ab = order(&m1, &s1, 0);
        let a = order(&m1, &s1, 1);
        let anon1 = order(&m1, &s1, 2);
        let ac = order(&m2, &s2, 0);
        let ab2 = order(&m2, &s2, 1);
        let anon2 = order(&m2, &s2, 2);
        let unlayered = order(&m2, &s2, 3);

        // Post-order: a.b (1) < a.c (2) < a (3) < anon1 (4) < anon2 (5) < unlayered (u16::MAX).
        assert_eq!(ab, ab2);
        assert!(ab < ac);
        assert!(ac < a);
        assert!(a < anon1);
        assert!(anon1 < anon2);
        assert_eq!(unlayered, UNLAYERED_LAYER);
        assert!(anon2 < unlayered);

        // Duplicate adoption `[s_anon, s_mid, s_anon]` yields distinct orders for first vs second.
        let s_anon = set_of("@layer { .x {} }", 800.0);
        let s_mid = set_of("@layer { .y {} }", 800.0);
        let dup = CascadeLayerMap::build([s_anon.layers(), s_mid.layers(), s_anon.layers()]);
        let first =
            CascadeLayerMap::map_layer(dup.map_for(0).as_deref(), s_anon.rules()[0].local_layer);
        let mid =
            CascadeLayerMap::map_layer(dup.map_for(1).as_deref(), s_mid.rules()[0].local_layer);
        let second =
            CascadeLayerMap::map_layer(dup.map_for(2).as_deref(), s_anon.rules()[0].local_layer);
        assert!(first < mid && mid < second);
    }

    #[test]
    fn conditional_layers_and_keyframes_per_local_layer() {
        let css = "@media (min-width: 500px) { @layer second, first; }\n\
                   @supports (not-a-prop: 1) { @layer ghost; }\n\
                   @layer first { @keyframes k { from { opacity: 0; } } @keyframes k { from { opacity: 0.5; } } }\n\
                   @layer second { @keyframes k { from { opacity: 1; } } }";
        let narrow = set_of(css, 300.0);
        let wide = set_of(css, 600.0);
        let map_narrow = CascadeLayerMap::build([narrow.layers()]);
        let map_wide = CascadeLayerMap::build([wide.layers()]);
        assert_ne!(map_narrow, map_wide);
        // Same-layer `@keyframes k` overwrites in place, while distinct layers both remain.
        let kfs = wide.keyframes_for("k");
        assert_eq!(kfs.len(), 2);
        assert_ne!(kfs[0].local_layer, kfs[1].local_layer);
        // In wide viewport, `second` precedes `first`, so `first` has higher order.
        let mw = map_wide.map_for(0).unwrap();
        let o0 = CascadeLayerMap::map_layer(Some(&mw), kfs[0].local_layer);
        let o1 = CascadeLayerMap::map_layer(Some(&mw), kfs[1].local_layer);
        assert!(o0 > o1);
    }

    #[test]
    fn nested_rules_and_declarations_flattening_and_zero_overhead() {
        // Non-nested sheet allocates no `expanded_selectors`.
        let plain = set_of(
            ".a { color: red; } @media all { .b { color: blue; } }",
            800.0,
        );
        assert!(plain.expanded_selectors.is_empty());
        assert_eq!(plain.rules().len(), 2);

        // `#id, .cls` gives `CSSNestedDeclarations` raw per-branch specificity, whereas `&` wraps in `:is()`.
        let nested = set_of(
            "#id, .cls {\n\
               color: red;\n\
               & { color: blue; }\n\
               color: green;\n\
               @layer sub { opacity: 0.5; }\n\
             }\n\
             .p::before {\n\
               content: 'a';\n\
               & { content: 'b'; }\n\
               @media all { content: 'c'; }\n\
             }\n\
             .outer { .inner { & {} z-index: 1; } }",
            800.0,
        );
        // Rule 0: `#id, .cls` leading; Rule 1: `&`; Rule 2: trailing `NestedDeclarations`; Rule 3: `@layer sub` decl.
        assert_eq!(nested.rule_selectors(0).slice().len(), 2);
        assert_ne!(
            nested.rule_selectors(0).slice()[0].specificity(),
            nested.rule_selectors(0).slice()[1].specificity()
        );
        assert_eq!(nested.rule_selectors(1).slice().len(), 1);
        assert_eq!(
            nested.rule_selectors(1).slice()[0].specificity(),
            nested.rule_selectors(0).slice()[0].specificity()
        );
        assert_eq!(nested.rule_selectors(2).slice().len(), 2);
        assert_eq!(
            nested.rule_selectors(2).slice()[1].specificity(),
            nested.rule_selectors(0).slice()[1].specificity()
        );
        assert!(matches!(
            nested.rule_origin(2),
            ActiveRuleOrigin::NestedDeclarations { .. }
        ));
        // Rule 3 lives inside sub-layer `sub`, distinct from unlayered rule 2.
        assert_ne!(nested.rules()[3].local_layer, 0);
        assert_eq!(nested.rules()[2].local_layer, 0);

        // `.p::before`: rule 4 leading, rule 5 `&` (forbidden pseudo stripped), rule 6 `@media` decl (keeps `::before`).
        assert!(
            nested.rule_selectors(4).slice()[0]
                .pseudo_element()
                .is_some()
        );
        assert!(
            nested.rule_selectors(5).slice()[0]
                .pseudo_element()
                .is_none()
        );
        assert!(
            nested.rule_selectors(6).slice()[0]
                .pseudo_element()
                .is_some()
        );

        // Doubly-nested `.outer { .inner { & {} z-index: 1; } }` shares the expanded `Arc<SelectorList>`.
        let inner_arc = nested.expanded_selectors.get(&8).unwrap();
        let inner_decl_arc = nested.expanded_selectors.get(&10).unwrap();
        assert!(Arc::ptr_eq(inner_arc, inner_decl_arc));

        // Shadow host helpers recognize `:is(:host)::before` (host-only) and `:is(:host, .a)` (mixed).
        let host_set = set_of(
            ":host { &::before { content: 'x'; } } :host, .a { & { color: red; } } :host { .child { color: blue; } }",
            800.0,
        );
        let host_before = &host_set.rule_selectors(1).slice()[0];
        assert!(subject_has_host(host_before));
        assert!(subject_only_host(host_before));
        let host_mixed = &host_set.rule_selectors(3).slice()[0];
        assert!(subject_has_host(host_mixed));
        assert!(!subject_only_host(host_mixed));
        let host_desc = &host_set.rule_selectors(5).slice()[0];
        assert!(!subject_has_host(host_desc));
        assert!(!subject_only_host(host_desc));
        // `RuleSet::host_rules` contains both `:is(:host)::before` and `:is(:host, .a)` (plus outer `:host` rules).
        assert!(host_set.host_rules().iter().any(|d| d.rule == 1));
        assert!(host_set.host_rules().iter().any(|d| d.rule == 3));
        assert!(!host_set.host_rules().iter().any(|d| d.rule == 5));
    }

    #[test]
    fn at_scope_rule_set_nodes_single_outer_and_scoped_declarations() {
        // Non-scoped stylesheet keeps `scopes` and `rule_scopes` empty (zero overhead).
        let plain = set_of(".a { color: red; }", 800.0);
        assert!(!plain.has_scopes());
        assert!(!plain.has_implicit_scope());
        assert!(plain.rule_scopes.is_empty());
        assert_eq!(plain.rule_scope_id(0), 0);
        assert_eq!(plain.single_outer_scope(), None);

        // Single outermost `@scope` with nested `@scope` sets `single_outer_scope() == Some(1)`.
        let single = set_of(
            "@scope (.card) to (.slot) {\n\
               color: red;\n\
               .title { color: blue; }\n\
               @scope (.inner) {\n\
                 > .leaf { color: green; }\n\
               }\n\
               @keyframes k { from { opacity: 0; } to { opacity: 1; } }\n\
               @font-face { font-family: Scoped; src: url(s.woff2); }\n\
               @property --p { syntax: '<length>'; inherits: false; initial-value: 1px; }\n\
             }",
            800.0,
        );
        assert!(single.has_scopes());
        assert!(!single.has_implicit_scope());
        assert_eq!(single.scopes().len(), 2);
        assert_eq!(single.scope_node(1).parent, 0);
        assert!(single.scope_node(1).start.is_some());
        assert!(single.scope_node(1).end.is_some());
        assert_eq!(single.scope_node(2).parent, 1);
        assert_eq!(single.single_outer_scope(), Some(1));
        assert_eq!(single.rules().len(), 3);
        assert_eq!(single.rule_scope_id(0), 1);
        assert_eq!(single.rule_scope_id(1), 1);
        assert_eq!(single.rule_scope_id(2), 2);
        // Bare declaration directly inside `@scope` uses `ScopedDeclarations` with zero specificity.
        assert!(matches!(
            single.rule_origin(0),
            ActiveRuleOrigin::ScopedDeclarations { .. }
        ));
        assert!(single.rule_origin(0).style_rule().is_none());
        assert_eq!(single.rule_selectors(0).slice().len(), 1);
        assert_eq!(single.rule_selectors(0).slice()[0].specificity(), 0);
        // Global name-defining rules inside `@scope` still register on `RuleSet`.
        assert_eq!(single.keyframes_for("k").len(), 1);
        assert_eq!(single.font_faces().len(), 1);
        assert_eq!(single.properties().len(), 1);

        // Two distinct outermost `@scope` rules disable `single_outer_scope()`.
        let two_scopes = set_of(
            "@scope (.a) { .x { color: red; } } @scope (.b) { .y { color: blue; } }",
            800.0,
        );
        assert_eq!(two_scopes.single_outer_scope(), None);
        assert_eq!(two_scopes.rule_scope_id(0), 1);
        assert_eq!(two_scopes.rule_scope_id(1), 2);

        // Mixed unscoped + scoped rules disable `single_outer_scope()`, and lazy `rule_scopes`
        // backfills `0` for earlier unscoped rules.
        let mixed = set_of(
            ".unscoped { color: black; } @scope { .scoped { color: green; } }",
            800.0,
        );
        assert!(mixed.has_implicit_scope());
        assert_eq!(mixed.single_outer_scope(), None);
        assert_eq!(mixed.rule_scope_id(0), 0);
        assert_eq!(mixed.rule_scope_id(1), 1);

        // Style rule nesting an `@scope`: `<scope-start>` expands `&` against `.a`, while
        // inner rules reset nesting parent so `&` stays `:where(:scope)` (0 specificity) and
        // bare declarations become `ScopedDeclarations` (not `NestedDeclarations` inheriting `.a`).
        let nested_in_style = set_of(
            ".a {\n\
               @scope (.b) {\n\
                 z-index: 1;\n\
                 &.c { z-index: 2; }\n\
               }\n\
             }",
            800.0,
        );
        assert_eq!(nested_in_style.scopes().len(), 1);
        assert_eq!(
            cssparser::ToCss::to_css_string(
                nested_in_style.scope_node(1).start.as_deref().unwrap()
            ),
            ":is(.a) .b"
        );
        // Rule 0 is `.a` (unscoped), rule 1 is `z-index: 1` (`ScopedDeclarations`), rule 2 is `&.c`.
        assert_eq!(nested_in_style.rules().len(), 3);
        assert_eq!(nested_in_style.rule_scope_id(0), 0);
        assert_eq!(nested_in_style.rule_scope_id(1), 1);
        assert_eq!(nested_in_style.rule_scope_id(2), 1);
        assert!(matches!(
            nested_in_style.rule_origin(1),
            ActiveRuleOrigin::ScopedDeclarations { .. }
        ));
        assert_eq!(
            nested_in_style.rule_selectors(1).slice()[0].specificity(),
            0
        );
        // `&.c` keeps `&` unexpanded (zero specificity) + `.c` (`1 << 10`).
        assert_eq!(
            nested_in_style.rule_selectors(2).slice()[0].specificity(),
            1 << 10
        );
    }
}
