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
use selectors::context::QuirksMode;
use selectors::parser::{AncestorHashes, Combinator, Component, Selector};

use crate::media::{MediaEnvironment, MediaQueryList};
use crate::selector::{Impl, name_hash};
use crate::stylesheet::{CssRule, KeyframesRule, StyleRule};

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

/// A style rule in a set, with the index of the sheet it came from (of
/// those the set was made of), for what its `url()`s resolve against, and its
/// local cascade layer index (`0` = unlayered implicit root).
pub struct ActiveRule {
    pub rule: Arc<StyleRule>,
    pub sheet: u32,
    pub local_layer: u16,
}

const _: () = assert!(std::mem::size_of::<ActiveRule>() == 16);

/// A `@keyframes` rule active in a set, tagged with its sheet index and local
/// cascade layer (`0` = unlayered implicit root) so the TreeScope can resolve
/// conflicts by cascade layer order (CSS Cascade 5 § 6.4.4).
pub struct ActiveKeyframes {
    pub rule: Arc<KeyframesRule>,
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
    /// The style rules whose conditions held, in order.
    rules: Vec<ActiveRule>,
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
    /// Local cascade layer tree for `@layer` rules active in this set.
    layers: CascadeLayerTree,
}

impl RuleSet {
    /// A set of `rules`, which have no conditions.
    pub fn new<'a>(rules: impl IntoIterator<Item = &'a Arc<StyleRule>>) -> Self {
        let mut set = Self::default();
        for rule in rules {
            set.add_style_rule(rule, 0, 0);
        }
        set
    }

    /// Adds `rules`, of sheet `sheet`: the style rules, and those of the
    /// group rules whose conditions hold in `environment` (Blink's
    /// `RuleSet::AddChildRules`).
    pub fn add_rules(&mut self, rules: &[CssRule], environment: &MediaEnvironment, sheet: u32) {
        self.add_rules_in_layer(rules, environment, sheet, 0);
    }

    fn add_rules_in_layer(
        &mut self,
        rules: &[CssRule],
        environment: &MediaEnvironment,
        sheet: u32,
        current_layer: u16,
    ) {
        for rule in rules {
            match rule {
                CssRule::Style(rule) => self.add_style_rule(rule, sheet, current_layer),
                CssRule::Media(media) => {
                    if self.match_media(&media.media, environment) {
                        self.add_rules_in_layer(&media.rules, environment, sheet, current_layer);
                    }
                }
                CssRule::Supports(supports) => {
                    if supports.supported {
                        self.add_rules_in_layer(&supports.rules, environment, sheet, current_layer);
                    }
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
                    self.add_rules_in_layer(&layer.rules, environment, sheet, sub_layer);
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
            }
        }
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

    /// Its style rules, in order: `RuleData::rule` indexes them.
    pub fn rules(&self) -> &[ActiveRule] {
        &self.rules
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

    #[expect(
        clippy::cast_possible_truncation,
        reason = "rules and a rule's selectors are parsed from text in memory: fewer than \
                  2^32 of either"
    )]
    fn add_style_rule(&mut self, rule: &Arc<StyleRule>, sheet: u32, local_layer: u16) {
        if cfg!(debug_assertions) {
            RULES_ADDED.set(RULES_ADDED.get().wrapping_add(1));
        }
        let rule_index = self.rules.len() as u32;
        for (selector_index, selector) in rule.selectors.slice().iter().enumerate() {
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
        self.rules.push(ActiveRule {
            rule: rule.clone(),
            sheet,
            local_layer,
        });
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
        if slotted {
            self.slotted.push(data);
        } else if shadow_pseudo {
            self.shadow_pseudo.push(data);
        } else if host {
            self.host.push(data);
        } else if let Some(id) = id {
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
        let env = MediaEnvironment {
            width,
            height: 600.0,
            device_pixel_ratio: 1.0,
        };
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
}
