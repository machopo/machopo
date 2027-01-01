//! Style on the DOM (`dom`; Blink's `core/css` resolver): the sheets
//! applied, selectors matched and the cascade, each element's computed
//! style written on it. What doesn't read the DOM is `style_resolver`'s:
//! the cascade of declaration blocks into a computed style
//! (`style_resolver::cascade`), the presentational hints' parsing, the UA
//! stylesheet.
//!
//! Sources, in cascade order: the UA stylesheet, every `<style>` and
//! `<link>` in tree order, the adopted sheets (`adoptedStyleSheets`, after
//! them; a disabled one kept, its rules none), and each element's `style`
//! attribute. An adopted sheet whose contents or `disabled` changed has
//! the scopes that adopted it collected again (the DOM's list of changed
//! sheets: a sheet doesn't know its scopes). [`StyleEngine::recalc_style`]
//! goes down from the document through the nodes the DOM's style flags say
//! something below them changed. A new or moved element is styled again
//! with its subtree; one whose attributes changed, and what the
//! invalidation sets (`invalidation`) find of its descendants and later
//! siblings; one whose siblings changed if a selector matches by position;
//! children whose parent's style changes what they inherit. The sheets
//! are collected again when the document's flags say they may have
//! changed, and what the rules that came and went may match is styled
//! again (`rule_set_invalidation`). Each element's visit has two halves:
//! what its changes, and what it was handed, style again (`Walk::
//! invalidate`), then its cascade. An element's style is written with the
//! thread's token (`dom::LocalToken`), and read by others with it
//! shared.
//!
//! Names compare as numbers: each rule index (`rule_index`) numbers its
//! selectors' names on this thread as it is made, elements hold theirs.
//!
//! An HTML element's presentational hints are `style_resolver`'s
//! (`hints`). The
//! `<style>`s' and `<link>`s' sheets are the DOM's (`dom::Cx::
//! owner_sheet`): the renderer loads the `<link>`s' (`dom::Cx::
//! set_link_sheet`, and `stylesheet_link_href` for what to).
//!
//! Shadow trees: the walk is the flat tree's (`dom::Cx::flat_tree_children`:
//! a host's shadow root's children, a slot's assigned nodes, which inherit
//! from it; then a host's children assigned to no slot, which inherit from
//! the host and have no box), the slots' assignment made fresh first. A shadow tree's own
//! sheets (`shadow_sheets`) are its elements' (the document's match none
//! of them), its host's by `:host` and what its slots are assigned by
//! `::slotted()`, each tree's rules in the shadow-including tree order of
//! css-scoping's cascade (`Walk::sources`); collected before the walk
//! where the DOM says they may have changed, what the rules that came and
//! went may match styled again (`rule_set_invalidation`: in the tree, its
//! host for `:host`, what its slots are assigned for `::slotted()`).
//!
//! An SVG element's presentation attributes are `style_resolver`'s too
//! (`hints`).
//!
//! Not yet: animations; and what the DOM doesn't have
//! (forms).

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod bloom;
mod container;
mod has_arguments;
mod hints;
mod invalidation;
mod matcher;
mod parallel;
mod pool;
mod query;
mod rule_index;
mod rule_set_invalidation;
mod scope;
mod scrollbar_parts;
mod selector;
mod shadow_sheets;
mod sheets;

use std::borrow::Cow;
use std::cell::OnceCell;
use std::sync::Arc;

use base::memory::{self, Part};
use computed_style::{
    AspectRatio, ComputedStyle, Content, ContentItem, Display, ImageUrl, PseudoId, PseudoStyles,
    Size, UnitFlags,
};
use css::container::ContainerQuerySize;
use css::media::{MediaEnvironment, MediaQueryList};
use css::properties::LonghandId;
use css::rule_set::{ActiveRule, ActiveRuleOrigin, CascadeLayerMap, RuleSet};
use css::selector::{PseudoElement, name_hash};
use css::stylesheet::{Origin, ParseLog, Stylesheet};
use css::values::ContainerUnitAxes;
use css::{
    CssPropertyValueSet, FontMetricsCell, FontMetricsLookup, FontRelativeMetrics, RootFontMetrics,
    StyleSheetContents,
};
use dom::{
    Cx, HostLook, LocalToken, NodeId, NodeIdHashSet, NodeKind, NodeRef, QuirksMode, StyleFlags,
    names,
};
use gfx::SizeF;
use selectors::context::SelectorCaches;
use selectors::matching::{
    ElementSelectorFlags, MatchingContext, MatchingForInvalidation, MatchingMode,
    NeedsSelectorFlags, QuirksMode as SelectorsQuirksMode, matches_selector,
};
use style_resolver::animation_style::{self, Recascade, Restyle, StyleChange, Timeline};
use style_resolver::cascade::{
    Block, BlockSource, Blocks, CascadeFonts, CascadePriority, Environment, MatchedPropertiesCache,
    all_longhands, cascade_highlight, push_block, push_presentational_hints,
};

use crate::bloom::StyleBloom;
use crate::invalidation::{Invalidated, InvalidationFeatures, SiblingInvalidation};
use crate::matcher::{
    MatchCaches, MatchContext, MatchElement, MatchMode, MatchSink, NoopSink, match_compiled,
};
use crate::rule_index::{
    BucketProbe, ElementKeys, Features, HotEntry, PinnedRuleIndex, RuleIndex, attr_bloom_bits,
    attr_key_bit,
};
use crate::rule_set_invalidation::{
    Found, RuleSetInvalidation, ScopeSheetRules, SheetsChange, changed_rules,
};
use crate::scope::{ImplicitScopeRoot, ScopeFrame};
use crate::selector::{DomMatchElement, DomSink, StyleElement};
use crate::shadow_sheets::ShadowScopes;

pub use crate::pool::StylePool;
pub use crate::query::{SelectorQuery, compound_elements_for_testing, full_matches_for_testing};
pub use css::FontMetricsProvider;

/// Outcome of [`StyleEngine::recalc_container_subtree`]: whether any
/// descendant or pseudo-element changed and any newly deferred nested size
/// containers that layout must visit.
#[derive(Debug, Default)]
pub struct ContainerRecalcOutcome {
    pub changed: bool,
    pub newly_pending: Vec<NodeId>,
}

/// What an element's own style is cascaded from (`StyleEngine::explain`).
pub struct Explained {
    /// The rules it matches, in cascade order: the UA's, then the author's,
    /// each by specificity, then where it comes; the winner last.
    pub rules: Vec<ExplainedRule>,
    /// The rules its pseudo-elements match, the same way: its `::before`,
    /// `::after`, `::marker`, `::backdrop` and `::selection`, in that order.
    pub pseudo: [Vec<ExplainedRule>; 5],
    /// Its presentational hints (HTML's attributes and SVG's presentation
    /// attributes, one block, as Blink's `attributesStyle`).
    pub presentation: Option<Arc<CssPropertyValueSet>>,
    /// Its `style` attribute's declarations.
    pub inline: Option<Arc<CssPropertyValueSet>>,
}

/// A rule an element matches, and how.
pub struct ExplainedRule {
    /// The style rule providing the selector list (itself, or the nearest
    /// enclosing style rule when [`Self::nested_declarations`] is `Some`;
    /// `None` for bare `CSSNestedDeclarations` directly inside `@scope`, which
    /// match `:where(:scope)`).
    pub rule: Option<Arc<css::StyleRule>>,
    /// Set when the matched declaration block is a `CSSNestedDeclarations` rule
    /// nested inside [`Self::rule`] or directly inside an `@scope` rule.
    pub nested_declarations: Option<Arc<css::NestedDeclarationsRule>>,
    pub origin: Origin,
    /// The id of the sheet it is of (`dom::Cx::style_sheet_id`); none for
    /// the UA's.
    pub sheet: Option<u64>,
    /// How many times the sheet has the same rule before: sheets it imports
    /// from one URL, by different `@import`s, are of the same rules.
    pub before: usize,
    /// The indexes of its selectors the element matches.
    pub matching_selectors: Vec<usize>,
}

impl ExplainedRule {
    /// Serialized selector list for display (`":where(:scope)"` for bare
    /// declarations directly inside `@scope`).
    pub fn selector_text(&self) -> String {
        self.rule.as_deref().map_or_else(
            || String::from(":where(:scope)"),
            css::StyleRule::selector_text,
        )
    }
}

/// Sentinel `Environment::font_generation` used while a document has no
/// font-metric or root-font-metric unit usage (`ch`/`ex`/`cap`/`ic`/`lh` under
/// `normal`, or `r*`), so lazy font loading during layout/paint never flushes
/// `MatchedPropertiesCache` or `KeyframeSource` on pages without those units.
const UNUSED_FONT_GENERATION: (u64, u64) = (u64::MAX, u64::MAX);

/// An image that an element's style, or a pseudo-element's of it, shows
/// (`StyleEngine::take_images`).
#[derive(Debug, Clone, PartialEq)]
pub struct StyledImage {
    pub element: NodeId,
    pub url: ImageUrl,
    pub shown_as: ImageUse,
}

/// What an element shows an image as, which says what is done again once it
/// comes, or fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageUse {
    /// Its background, its border or those of its pseudo-elements: painted.
    Painted,
    /// Its mask, or a pseudo-element's: painted, and nothing of what it masks
    /// shows until it comes. Fetched with CORS (css-masking 1).
    Mask,
    /// The `content` of its `::before`, `::after` or `::marker`, or its
    /// marker's `list-style-image`: a box of its own, as big as the image.
    Generated,
    /// Its own `content`, which it is replaced by.
    Content,
    /// A `list-style-image` for the list items in it, if any: Blink loads
    /// it for whichever element's style has it.
    Inherited,
}

/// A document's style (Blink's `StyleEngine` and `StyleResolver`): its
/// sheets, what the cascade shares between elements, and the frame's
/// environment. One a document, on the thread of its DOM.
pub struct StyleEngine {
    /// The thread's serial: what its selectors' numbers are of.
    serial: u32,
    ua: PinnedRuleIndex,
    author: Option<AuthorSheets>,
    /// The document's large sheets' indexes by their contents' address
    /// (the `Arc`, held, keeps it), whether they apply now or not: a large
    /// sheet's media coming to match again takes its index again (the
    /// engine before cached it in the contents).
    large_indexes: rustc_hash::FxHashMap<usize, (Arc<StyleSheetContents>, PinnedRuleIndex)>,
    viewport: SizeF,
    device_pixel_ratio: f32,
    system_colors: gfx::SystemColors,
    /// The document's link colors as last styled (`<body link alink>`).
    link_colors: css::values::TextLinkColors,
    /// The preferred style sheet set's name: the title of the first sheet
    /// with one that isn't an alternate `<link>`, the document's once
    /// found (HTML's; Blink's `preferred_stylesheet_set_name_`).
    preferred: Option<String>,
    /// What cascading sets of declaration blocks gave.
    matched_properties: MatchedPropertiesCache,
    /// Initial style, but for the document's content language
    /// (`-webkit-locale`), reused as the root parent across every recalc so
    /// each recalc avoids allocating a fresh `Arc<ComputedStyle>`.
    initial: Arc<ComputedStyle>,
    /// Ancestor bloom filter retained across recalcs (empty between walks) so
    /// each recalc avoids allocating and zeroing its 4 KiB counting array.
    bloom: Option<StyleBloom>,
    /// Reusable scratch buffer for merging multi-selector rules that match the
    /// same element within one `RuleIndex` (`(target_index, rule, specificity, proximity)`).
    matched_multi: Vec<(u8, u32, u32, u16)>,
    /// Reusable per-recalc `:nth-*` and `:has()` caches for the bytecode matcher
    /// (cleared at the end of each recalc; allocates nothing when unused).
    match_caches: MatchCaches<usize>,
    /// Reusable per-recalc `@scope` activation cache (cleared at the end of
    /// each recalc; allocates nothing when sheets have no `@scope`).
    scope_frame: ScopeFrame<usize>,
    /// SVG presentation attributes' declarations by attribute and value
    /// (`hints`): moved into each recalc's walk and back.
    presentation_attributes: style_resolver::PresentationAttributeCache<dom::NameId>,
    /// Whole-element SVG presentation attribute cache (`hints`): shares one
    /// `Arc<CssPropertyValueSet>` across elements with identical presentation
    /// attributes so new elements allocate nothing and hit MPC via `Arc::ptr_eq`.
    whole_presentation: hints::WholeElementPresentationCache,
    /// The images that the styles worked out since the host last took them
    /// show (`take_images`).
    images: Vec<StyledImage>,
    /// What the `url()`s of the document's own sheets (its `<style>`s and
    /// its shadow trees') resolve against: its URL (`set_url_context`).
    url_context: Option<css::UrlContext>,
    /// The elements the last recalc styled again (the debug build's, for
    /// the tests of what invalidation styles).
    #[cfg(debug_assertions)]
    restyled: Vec<gfx::NodeId>,
    /// Whether the debug build checks what the sets pass over (on, but
    /// for the tests of what the walk goes down into without it).
    #[cfg(debug_assertions)]
    verify: bool,
    /// Some media query the author index was made with may come out
    /// otherwise: it is made again at the next recalc.
    environment_changed: bool,
    /// The viewport's size changed with every media query coming out the
    /// same: the elements whose styles use viewport units are styled
    /// again, if some ever did (`viewport_used`).
    viewport_changed: bool,
    viewport_used: bool,
    /// Lazily resolved font metrics for the initial CSS font (`16px`,
    /// `line-height: normal`), populated only when a stylesheet uses a
    /// font-metric `@media` query so normal pages incur zero font lookups.
    initial_root_font: Option<RootFontMetrics>,
    /// Last seen [`FontMetricsProvider::generation`] pair, detecting font or
    /// `@font-face` snapshot changes even when `invalidate_font_metrics` was
    /// not called explicitly.
    last_font_generation: (u64, u64),
    /// Resolved font metrics changed (e.g. a `@font-face` loaded or failed):
    /// restyle elements whose styles use font-relative units.
    font_metrics_invalidated: bool,
    /// Some element (or pseudo-element / keyframe) in the document uses
    /// element-relative font metrics (`ex`, `cap`, `ch`, `ic`, `lh` under
    /// `normal`).
    font_metrics_used: bool,
    /// Some element (or pseudo-element / keyframe) in the document uses
    /// root-relative font metrics (`rex`, `rcap`, `rch`, `ric`, `rlh`).
    root_font_metrics_used: bool,
    /// The document it styled last (none before the first).
    document: Option<NodeId>,
    /// Whether the page had the system's focus at the last recalc (none
    /// before the first): `:window-inactive` matched as it said.
    page_focused: Option<bool>,
    /// The attributes `attr()` has read of the document's elements, so
    /// far: the DOM notes their changes (`dom::StyleNames`).
    attr_names: rustc_hash::FxHashSet<dom::NameId>,
    /// What the DOM was last given of the names style reads is stale: the
    /// sheets changed, or `attr()` read another.
    names_stale: bool,
    /// Counts the collections of its document's and its shadow roots'
    /// sheets: DevTools lists the sheets again only once it moves
    /// (`sheets_version`).
    sheets_version: u64,
    /// The shadow trees' own sheets.
    shadow: ShadowScopes,
    /// What the change of a shadow tree's sheets styles again, by its
    /// root, for the next walk (one whose host the DOM marked: the walk
    /// goes there).
    shadow_changes: rustc_hash::FxHashMap<dom::NodeId, RuleSetInvalidation>,
    /// Optional per-renderer style worker pool (`None` runs single-threaded).
    pool: Option<Arc<StylePool>>,
    /// Reusable SoA arena and per-worker L1 caches for parallel `FlatTree`
    /// style recalculation.
    flat_arena: parallel::FlatTreeArena,
    /// Per-container query sizes, evaluator caches, `cq*` unit dependencies,
    /// and deferred walk state (empty on pages with no query containers).
    containers: rustc_hash::FxHashMap<NodeId, container::ContainerState>,
    /// Merged active custom property registry (`@property` across document and
    /// connected shadow trees, overridden by `CSS.registerProperty()`).
    property_registry: Arc<css::PropertyRegistry>,
    /// Monotonic generation assigned to each distinct non-empty registry.
    next_property_registry_generation: u64,
    /// Last seen `cx.registered_properties_version(document)`.
    last_js_properties_version: u64,
    /// Whether any connected shadow root contributed `@property` rules on the
    /// last registry build (so shadow-host removal triggers a registry refresh).
    shadow_has_properties: bool,
    /// What the tests read of the work done, and the modes they compare
    /// the optimizations with (`*_for_testing`).
    testing: Testing,
}

/// The engine's counts of its work so far, and the modes that turn an
/// optimization off for a test to compare the styles with: plain numbers
/// and flags, each a statistic (wrapping only miscounts).
struct Testing {
    /// Selectors matched in full against an element (past the buckets
    /// and the bloom filter).
    matched_selectors: usize,
    /// Selectors that fell back to `selectors::matching::matches_selector` in
    /// non-linear mode (expected 0 when bytecode compiles everything).
    fallback_selectors: usize,
    /// Tree scopes whose sheets were collected (their tree walked for
    /// them): the document's and shadow roots'.
    collected_tree_scopes: usize,
    /// Rules put in the document's rule indexes, and the indexes made.
    document_rules_indexed: usize,
    document_indexes_made: usize,
    /// Every selector matched against every element, as if there were no
    /// buckets.
    linear_matching: bool,
    /// Every tree scope's sheets collected at each recalc, as if the DOM
    /// had marked them all.
    collect_every_tree_scope: bool,
    /// Recalc passes that started directly at `document`'s style recalc root
    /// rather than walking from `document`.
    recalc_root_walks: usize,
    /// Recalc subtrees dispatched through parallel `FlatTree` workers.
    parallel_walks: usize,
    /// Elements styled by parallel `FlatTree` workers.
    parallel_elements: usize,
    /// Minimum dirty element count to trigger parallel `FlatTree` dispatch.
    parallel_threshold: usize,
    /// Container size updates skipped in O(1) by `ContainerQueryEvaluator`
    /// without restyling descendants.
    container_evaluator_skips: usize,
}

impl Default for Testing {
    fn default() -> Self {
        Self {
            matched_selectors: 0,
            fallback_selectors: 0,
            collected_tree_scopes: 0,
            document_rules_indexed: 0,
            document_indexes_made: 0,
            linear_matching: false,
            collect_every_tree_scope: false,
            recalc_root_walks: 0,
            parallel_walks: 0,
            parallel_elements: 0,
            parallel_threshold: parallel::DEFAULT_PARALLEL_THRESHOLD,
            container_evaluator_skips: 0,
        }
    }
}

/// One active rule index in a TreeScope (document or shadow root), paired with
/// its first rule's cascade order offset and its optional
/// `local_layer -> scope_layer_order` table (`None` when the index declares no
/// `@layer` rules).
pub(crate) struct ScopedIndex {
    pub(crate) index: PinnedRuleIndex,
    pub(crate) first: usize,
    pub(crate) layer_map: Option<Arc<[u16]>>,
    /// Per-sheet implicit `@scope` root table indexed by `ScopeNode::sheet`,
    /// populated only when `index.set.has_implicit_scope()` is true.
    pub(crate) implicit_roots: Option<Arc<[ImplicitScopeRoot<NodeId>]>>,
}

/// The document's `<style>` sheets as last collected, in runs (`SheetGroup`)
/// each with its rule index; the indexes in order with how many rules come
/// before each (as a shadow scope's) and their merged cascade layer map, and
/// what their selectors ask of siblings and of what is below an element, all of
/// them together.
struct AuthorSheets {
    sheets: Vec<Sheet>,
    groups: Vec<SheetGroup>,
    indexes: Vec<ScopedIndex>,
    layers: CascadeLayerMap,
    features: rule_index::Features,
}

/// How many rules make a document's sheet large: its rules are an index
/// of their own, made again only when it changes; the smaller ones between
/// two large ones are one index. An element looks in each index's buckets,
/// so a page of hundreds of `<style>`s must not be hundreds of indexes
/// (the engine before measured an index at about 30 ns an element for a
/// full recalc, against 0.15 to 0.2 µs a rule to make one again).
const LARGE_SHEET_RULES: usize = 512;

/// Whether `rules` (including rules nested inside grouping rules such as
/// `@layer`, `@media`, and `@supports`, and those of sheets imported) reaches
/// `limit` rules. Short-circuits whenever a single slice already satisfies
/// the remaining budget so large `@layer` stylesheets qualify for
/// `large_indexes` caching.
fn is_large_rule_list(rules: &[css::CssRule], limit: usize) -> bool {
    fn count(rules: &[css::CssRule], remaining: &mut usize) -> bool {
        if rules.len() >= *remaining {
            return true;
        }
        *remaining = remaining.saturating_sub(rules.len());
        for rule in rules {
            let children = match rule {
                css::CssRule::Style(r) => &r.rules[..],
                css::CssRule::Import(r) => r.rules(),
                css::CssRule::Media(r) => &r.rules[..],
                css::CssRule::Supports(r) => &r.rules[..],
                css::CssRule::Container(r) => &r.rules[..],
                css::CssRule::Scope(r) => &r.rules[..],
                css::CssRule::LayerBlock(r) => &r.rules[..],
                _ => continue,
            };
            if count(children, remaining) {
                return true;
            }
        }
        false
    }
    let mut remaining = limit;
    count(rules, &mut remaining)
}

/// A run of `AuthorSheets::sheets` with one rule index: a large sheet
/// (whose index a change of another sheet leaves alone), or the small ones
/// between two large ones (made again when one of them changes).
struct SheetGroup {
    sheets: std::ops::Range<usize>,
    /// A large sheet's media: whether it applied when its index was taken
    /// (`None` for a run of small ones, whose index evaluated theirs).
    matched: Option<bool>,
    /// Its index; `None` for a large sheet that doesn't apply.
    index: Option<PinnedRuleIndex>,
}

impl SheetGroup {
    /// Whether some media query that decided its rules comes out otherwise
    /// in `environment`.
    fn media_changed(&self, sheets: &[Sheet], environment: &MediaEnvironment) -> bool {
        self.matched
            .is_some_and(|matched| sheets[self.sheets.start].applies(environment) != matched)
            || self
                .index
                .as_ref()
                .is_some_and(|index| index.set.did_media_query_results_change(environment))
    }
}

impl AuthorSheets {
    fn media_changed(&self, environment: &MediaEnvironment) -> bool {
        self.groups
            .iter()
            .any(|group| group.media_changed(&self.sheets, environment))
    }
}

/// A `<style>`'s or `<link>`'s sheet, or an adopted one: its rules and
/// its media.
struct Sheet {
    contents: Arc<StyleSheetContents>,
    media: Arc<MediaQueryList>,
    /// Its `CssStyleSheet`'s id (`dom::Cx::style_sheet_id`), for DevTools
    /// (`StyleEngine::explain`): a `<style>` made again of the same text is
    /// the same sheet to style, another object.
    id: u64,
    /// An adopted sheet's number (`dom::Cx::style_sheet_id`).
    adopted: Option<u64>,
    /// A sheet that is disabled: kept (it may be enabled, and its scope
    /// collected again then), its rules none.
    disabled: bool,
    /// Implicit `@scope` scoping root for this sheet (CSS Cascade 6 § 2.5.1),
    /// kept outside `RuleIndex` so identical sheets share one compiled index.
    implicit_scope_root: ImplicitScopeRoot<NodeId>,
}

impl Sheet {
    /// What style keeps of `sheet`, owned by `<style>` or `<link>` `owner`.
    fn of_owner<'gc>(
        cx: &Cx<'_, 'gc>,
        owner: NodeRef<'gc>,
        sheet: elise::Gc<'gc, dom::CssStyleSheet>,
    ) -> Self {
        let implicit_scope_root = match cx.parent(owner) {
            Some(parent) => match cx.kind(parent) {
                NodeKind::Element => ImplicitScopeRoot::Node(cx.node_id(parent)),
                NodeKind::Document => ImplicitScopeRoot::DocumentRoot,
                _ if cx.is_shadow_root(parent) => cx
                    .shadow_host(parent)
                    .map_or(ImplicitScopeRoot::None, |host| {
                        ImplicitScopeRoot::Node(cx.node_id(host))
                    }),
                _ => ImplicitScopeRoot::None,
            },
            None => ImplicitScopeRoot::None,
        };
        Self {
            contents: cx.style_sheet_contents(sheet).clone(),
            media: cx.style_sheet_media(sheet).1.clone(),
            id: cx.style_sheet_id(sheet),
            adopted: None,
            disabled: cx.style_sheet_disabled(sheet),
            implicit_scope_root,
        }
    }

    /// Whether its rules apply in `environment`.
    fn applies(&self, environment: &MediaEnvironment) -> bool {
        !self.disabled && self.media.matches(environment)
    }

    /// Whether this sheet's `<style media>` attribute or any `@media` rule
    /// inside it uses font-metric units (`ex`/`cap`/`ch`/`ic`/`lh` or root
    /// variants).
    pub(crate) fn uses_font_metric_media(&self) -> bool {
        self.media.uses_font_metrics()
            || css::stylesheet::rules_use_font_metric_media(self.contents.rules())
    }

    /// `scope`'s (a document's or a shadow root's) adopted sheets, after
    /// its own (CSSOM's order).
    fn adopted<'gc>(cx: &Cx<'_, 'gc>, scope: NodeRef<'gc>) -> impl Iterator<Item = Self> {
        let implicit_scope_root = if cx.is_shadow_root(scope) {
            cx.shadow_host(scope)
                .map_or(ImplicitScopeRoot::None, |host| {
                    ImplicitScopeRoot::Node(cx.node_id(host))
                })
        } else {
            ImplicitScopeRoot::DocumentRoot
        };
        cx.adopted_style_sheets(scope)
            .into_iter()
            .map(move |sheet| Self {
                contents: cx.style_sheet_contents(sheet).clone(),
                media: cx.style_sheet_media(sheet).1.clone(),
                id: cx.style_sheet_id(sheet),
                adopted: Some(cx.style_sheet_id(sheet)),
                disabled: cx.style_sheet_disabled(sheet),
                implicit_scope_root,
            })
    }
}

const MAX_RETAINED_MATCHED_MULTI: usize = 256;

fn return_matched_multi(mut buf: Vec<(u8, u32, u32, u16)>) -> Vec<(u8, u32, u32, u16)> {
    buf.clear();
    if buf.capacity() > MAX_RETAINED_MATCHED_MULTI {
        buf.shrink_to(MAX_RETAINED_MATCHED_MULTI);
    }
    buf
}

thread_local! {
    /// The UA stylesheet's index, made once on a thread (its names are
    /// numbered on it) and shared by its engines.
    static USER_AGENT: OnceCell<PinnedRuleIndex> = const { OnceCell::new() };
}

fn user_agent(serial: u32) -> PinnedRuleIndex {
    USER_AGENT.with(|ua| {
        ua.get_or_init(|| {
            let mut log = ParseLog::default();
            let sheet = Stylesheet::parse(style_resolver::UA_CSS, Origin::UserAgent, &mut log);
            let mut set = RuleSet::default();
            // It has no `@media`: one set for every environment.
            set.add_rules(
                &sheet.rules,
                &media_environment(SizeF::default(), 1.0, RootFontMetrics::INITIAL_FALLBACK),
                0,
            );
            PinnedRuleIndex::new(set, serial)
        })
        .clone()
    })
}

fn media_environment(
    viewport: SizeF,
    device_pixel_ratio: f32,
    initial_font: RootFontMetrics,
) -> MediaEnvironment {
    MediaEnvironment::new(viewport.width, viewport.height, device_pixel_ratio)
        .with_initial_font(initial_font)
}

fn compute_root_font(
    root_style: &ComputedStyle,
    font_metrics: Option<&dyn FontMetricsLookup>,
) -> RootFontMetrics {
    let metrics = match font_metrics {
        Some(provider) => provider.lookup_font_metrics(&root_style.font),
        None => FontRelativeMetrics::fallback(root_style.font.size),
    };
    RootFontMetrics::from_font(root_style.font.size, root_style.line_height, metrics)
}

impl Default for StyleEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl StyleEngine {
    pub fn new() -> Self {
        let _part = memory::part(Part::Style);
        let serial = names::thread_serial();
        Self {
            serial,
            ua: user_agent(serial),
            author: None,
            large_indexes: rustc_hash::FxHashMap::default(),
            viewport: SizeF::default(),
            device_pixel_ratio: 1.0,
            system_colors: gfx::SystemColors::DEFAULT,
            link_colors: css::values::TextLinkColors::DEFAULT,
            preferred: None,
            matched_properties: MatchedPropertiesCache::default(),
            initial: Arc::new(ComputedStyle::initial()),
            bloom: None,
            matched_multi: Vec::new(),
            match_caches: MatchCaches::default(),
            scope_frame: ScopeFrame::default(),
            presentation_attributes: style_resolver::PresentationAttributeCache::default(),
            whole_presentation: hints::WholeElementPresentationCache::default(),
            images: Vec::new(),
            url_context: None,
            #[cfg(debug_assertions)]
            restyled: Vec::new(),
            #[cfg(debug_assertions)]
            verify: true,
            environment_changed: false,
            viewport_changed: false,
            viewport_used: false,
            initial_root_font: None,
            last_font_generation: (0, 0),
            font_metrics_invalidated: false,
            font_metrics_used: false,
            root_font_metrics_used: false,
            page_focused: None,
            document: None,
            attr_names: rustc_hash::FxHashSet::default(),
            names_stale: true,
            sheets_version: 0,
            shadow: ShadowScopes::default(),
            shadow_changes: rustc_hash::FxHashMap::default(),
            pool: None,
            flat_arena: parallel::FlatTreeArena::default(),
            containers: rustc_hash::FxHashMap::default(),
            property_registry: css::PropertyRegistry::empty(),
            next_property_registry_generation: 0,
            last_js_properties_version: 0,
            shadow_has_properties: false,
            testing: Testing::default(),
        }
    }

    /// Active merged custom property registry (`@property` + `CSS.registerProperty()`).
    #[inline]
    pub fn property_registry(&self) -> &Arc<css::PropertyRegistry> {
        &self.property_registry
    }

    /// Attaches a per-renderer [`StylePool`] (or `None` to stay strictly
    /// single-threaded).
    pub fn set_pool(&mut self, pool: Option<Arc<StylePool>>) {
        self.pool = pool;
    }

    /// The attached [`StylePool`], if any.
    pub fn pool(&self) -> Option<&Arc<StylePool>> {
        self.pool.as_ref()
    }

    /// What the `url()`s of the document's `<style>` sheets resolve
    /// against: set before the first
    /// recalc, as the document's URL doesn't change.
    pub fn set_url_context(&mut self, context: Option<css::UrlContext>) {
        self.url_context = context;
    }

    /// Whether `set_url_context` was given one.
    pub fn has_url_context(&self) -> bool {
        self.url_context.is_some()
    }

    /// The frame's viewport, in px, and its device pixel ratio: what
    /// viewport units and media queries see. A change styles everything
    /// again at the next recalc.
    pub fn set_viewport(&mut self, viewport: SizeF, device_pixel_ratio: f32) {
        if (viewport, device_pixel_ratio) == (self.viewport, self.device_pixel_ratio) {
            return;
        }
        let new_viewport = viewport != self.viewport;
        let new_ratio = device_pixel_ratio != self.device_pixel_ratio;
        self.viewport = viewport;
        self.device_pixel_ratio = device_pixel_ratio;
        // A media query that comes out otherwise, or another device pixel
        // ratio (an `image-set()` chooses by it; it seldom changes): the
        // sheets collected again, everything styled again (Blink's
        // `MediaQueryAffectingValueChanged`); else the viewport units alone
        // (Blink's `ViewportUnitFlags`).
        let environment = media_environment(
            viewport,
            device_pixel_ratio,
            self.initial_root_font
                .unwrap_or(RootFontMetrics::INITIAL_FALLBACK),
        );
        if new_ratio
            || self.ua.set.did_media_query_results_change(&environment)
            || self
                .author
                .as_ref()
                .is_some_and(|author| author.media_changed(&environment))
            || self.shadow.media_changed(&environment)
        {
            self.environment_changed = true;
        } else if new_viewport {
            self.viewport_changed = true;
        }
    }

    /// Notifies the engine that resolved font metrics may have changed (for
    /// instance, a `@font-face` finished loading, failed, or was mutated).
    /// Marks font-relative-unit elements for restyle on the next
    /// [`recalc_style`](Self::recalc_style) when any element in the document
    /// depends on font metrics, returning whether a style recalc is needed.
    pub fn invalidate_font_metrics(&mut self) -> bool {
        if self.font_metrics_used || self.root_font_metrics_used {
            self.font_metrics_invalidated = true;
            true
        } else {
            false
        }
    }

    /// Turns the debug build's check of what the invalidation sets pass
    /// over off (`false`): for a test of what the walk goes down into of
    /// itself, which the check's walk would hide.
    #[cfg(debug_assertions)]
    pub fn set_verify_for_testing(&mut self, verify: bool) {
        self.verify = verify;
    }

    /// How many rule indexes the shadow trees' sheets have (one each
    /// contents, shared).
    pub fn shadow_indexes_for_testing(&self) -> usize {
        self.shadow.all_indexes().count()
    }

    /// How many shadow roots' sheets the engine keeps.
    pub fn shadow_scopes_for_testing(&self) -> usize {
        self.shadow.scope_count()
    }

    /// How many selectors the engine has matched in full against an
    /// element, so far (those the buckets and the bloom filter left; not
    /// the debug build's checks').
    pub fn matched_selectors_for_testing(&self) -> usize {
        self.testing.matched_selectors
    }

    /// How many selectors fell back to `selectors::matching::matches_selector`
    /// outside linear testing mode, so far.
    pub fn fallback_selectors_for_testing(&self) -> usize {
        self.testing.fallback_selectors
    }

    /// Matches every selector of every sheet against each element, as if
    /// there were no buckets (`linear`): the styles must come out the same.
    pub fn set_linear_matching_for_testing(&mut self, linear: bool) {
        self.testing.linear_matching = linear;
    }

    /// Collects every tree scope's sheets again at each recalc (`every`),
    /// as if the DOM had marked them all: the styles must come out the
    /// same as with only those it marked.
    pub fn set_collect_every_tree_scope_for_testing(&mut self, every: bool) {
        self.testing.collect_every_tree_scope = every;
    }

    /// How many times the engine has collected a tree scope's sheets (the
    /// document's or a shadow root's), so far.
    pub fn collected_tree_scopes_for_testing(&self) -> usize {
        self.testing.collected_tree_scopes
    }

    /// How many `recalc_style` passes started directly at `document`'s style
    /// recalc root rather than walking from `document`, so far.
    pub fn recalc_root_walks_for_testing(&self) -> usize {
        self.testing.recalc_root_walks
    }

    /// How many subtrees were dispatched to parallel `FlatTree` workers, so far.
    pub fn parallel_walks_for_testing(&self) -> usize {
        self.testing.parallel_walks
    }

    /// How many elements were styled by parallel `FlatTree` workers, so far.
    pub fn parallel_elements_for_testing(&self) -> usize {
        self.testing.parallel_elements
    }

    /// Overrides the dirty-element count threshold that triggers parallel
    /// `FlatTree` dispatch (for testing edge cases on small DOM trees).
    pub fn set_parallel_threshold_for_testing(&mut self, threshold: usize) {
        self.testing.parallel_threshold = threshold;
    }

    /// Whether any connected element in the document currently establishes a
    /// size query container (`container-type: inline-size` or `size`).
    #[inline]
    pub fn has_size_containers(&self) -> bool {
        !self.containers.is_empty()
            && self
                .containers
                .values()
                .any(container::ContainerState::is_size_container)
    }

    /// Whether any active stylesheet (UA, document, or shadow tree) contains
    /// an `@container` rule with a `style(...)` query.
    #[inline]
    fn has_style_container_queries(&self) -> bool {
        self.ua.set.has_style_container_queries()
            || self.author.as_ref().is_some_and(|author| {
                author
                    .indexes
                    .iter()
                    .any(|entry| entry.index.set.has_style_container_queries())
            })
            || self
                .shadow
                .all_indexes()
                .any(|index| index.set.has_style_container_queries())
    }

    /// Whether any active stylesheet contains an `@container style(...)` rule
    /// using `inherit` or `unset`.
    #[inline]
    fn has_style_inherit_queries(&self) -> bool {
        self.ua.set.has_style_inherit_queries()
            || self.author.as_ref().is_some_and(|author| {
                author
                    .indexes
                    .iter()
                    .any(|entry| entry.index.set.has_style_inherit_queries())
            })
            || self
                .shadow
                .all_indexes()
                .any(|index| index.set.has_style_inherit_queries())
    }

    /// Whether any size query container has deferred style work awaiting
    /// interleaved layout.
    #[inline]
    pub fn has_pending_containers(&self) -> bool {
        !self.containers.is_empty()
            && self
                .containers
                .values()
                .any(container::ContainerState::is_pending)
    }

    /// Whether `element` is a size container with deferred style work awaiting
    /// layout (`restyle_pending`).
    #[inline]
    pub fn is_container_pending(&self, element: NodeId) -> bool {
        self.containers
            .get(&element)
            .is_some_and(container::ContainerState::is_pending)
    }

    /// Whether `element` is currently tracked as a size query container
    /// (`container-type: inline-size` or `size`).
    #[inline]
    pub fn is_size_container(&self, element: NodeId) -> bool {
        self.containers
            .get(&element)
            .is_some_and(container::ContainerState::is_size_container)
    }

    /// All container `NodeId`s currently awaiting interleaved layout.
    pub fn pending_container_ids(&self) -> Vec<NodeId> {
        self.containers
            .iter()
            .filter_map(|(&id, state)| state.is_pending().then_some(id))
            .collect()
    }

    /// How many container layout callbacks skipped subtree restyle in O(1) via
    /// `ContainerQueryEvaluator`.
    pub fn container_evaluator_skips_for_testing(&self) -> usize {
        self.testing.container_evaluator_skips
    }

    fn prune_disconnected_containers<'gc>(&mut self, cx: &Cx<'_, 'gc>) {
        if self.containers.is_empty() {
            return;
        }
        self.containers
            .retain(|&id, _| cx.node_by_id(id).is_some_and(|node| cx.is_connected(node)));
    }

    /// How many rule indexes the document's own sheets and its adopted
    /// ones are cascaded with as last collected: one, or none with nothing
    /// in it.
    pub fn document_sets_for_testing(&self) -> usize {
        self.author.as_ref().map_or(0, |author| {
            author
                .indexes
                .iter()
                .filter(|entry| {
                    !entry.index.set.rules().is_empty()
                        || entry.index.set.has_keyframes()
                        || entry.index.set.has_font_faces()
                        || entry.index.set.has_properties()
                })
                .count()
        })
    }

    /// How many rules the engine has put in the document's rule indexes,
    /// and how many it has made, so far.
    pub fn document_rules_indexed_for_testing(&self) -> (usize, usize) {
        (
            self.testing.document_rules_indexed,
            self.testing.document_indexes_made,
        )
    }

    /// How many cascades the matched properties cache keeps, and how many
    /// full hits it has given so far.
    pub fn matched_properties_for_testing(&self) -> (usize, usize) {
        (self.matched_properties.len(), self.matched_properties.hits)
    }

    /// How many non-inherited partial hits the matched properties cache has
    /// given so far.
    pub fn matched_properties_partial_hits_for_testing(&self) -> usize {
        self.matched_properties.partial_hits
    }

    /// How many attribute values the presentation attribute cache keeps.
    pub fn presentation_attributes_for_testing(&self) -> usize {
        self.presentation_attributes.len_for_testing()
    }

    /// How many whole-element SVG presentation cache hits have occurred so far.
    pub fn whole_presentation_hits_for_testing(&self) -> usize {
        self.whole_presentation.hits
    }

    /// How many entries the whole-element SVG presentation cache keeps.
    pub fn whole_presentation_len_for_testing(&self) -> usize {
        self.whole_presentation.len_for_testing()
    }

    /// Whether the next recalc styles everything again for what viewport
    /// units and media queries see ([`set_viewport`](Self::set_viewport),
    /// [`set_system_colors`](Self::set_system_colors)).
    pub fn environment_changed_for_testing(&self) -> bool {
        self.environment_changed
            || (self.viewport_changed && self.viewport_used)
            || self.font_metrics_invalidated
    }

    /// The images that the styles worked out since the last call show (an
    /// `image-set()`'s at the device pixel ratio), with each element: for
    /// the host to load those it hasn't (Blink's style loads them as it
    /// resolves them: `ElementStyleResources::LoadPendingResources`), set
    /// each URL's (`ImageUrl::set_image`), and paint the elements again, or
    /// make their boxes again, once they come (Blink's `ImageChanged`). Not
    /// those of an element that is `display: none` or in such a subtree,
    /// which Chrome doesn't load either: once it is shown, it is styled
    /// again.
    pub fn take_images(&mut self) -> Vec<StyledImage> {
        std::mem::take(&mut self.images)
    }

    /// The elements the last recalc styled again, in the order it did
    /// (the debug build's).
    #[cfg(debug_assertions)]
    pub fn restyled_for_testing(&self) -> &[gfx::NodeId] {
        &self.restyled
    }

    pub fn system_colors(&self) -> gfx::SystemColors {
        self.system_colors
    }

    pub fn set_system_colors(&mut self, colors: gfx::SystemColors) {
        if colors != self.system_colors {
            self.system_colors = colors;
            self.environment_changed = true;
        }
    }

    /// Styles again what changed of `document`'s tree since the last
    /// recalc (its style flags say where), each element's style written
    /// with `token`, every flag it went past cleared. When `font_metrics` is
    /// given (e.g. `layout::TextContext`), font-relative units (`ex`, `cap`,
    /// `ch`, `ic`, `lh` under `normal`, and root variants) resolve against
    /// concrete font metrics; `None` falls back to CSS Values 4 synthetic
    /// metrics.
    pub fn recalc_style<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        token: &mut LocalToken,
        document: NodeRef<'gc>,
        font_metrics: Option<&mut dyn FontMetricsProvider>,
    ) {
        let _part = memory::part(Part::Style);
        #[cfg(debug_assertions)]
        self.restyled.clear();
        // An engine is its document's (Blink's `StyleEngine`): one given
        // another document has none of its sheets or styles, and collects
        // and styles everything.
        let id = cx.node_id(document);
        if self.document.replace(id).is_some_and(|was| was != id) {
            self.environment_changed = true;
        }
        // The root element inherits the document's language (Blink's
        // `StyleResolver::InitialStyleForElement`, `Document::
        // SetContentLanguage`), which styles it again as it changes.
        let content_language = cx.content_language(document);
        if self.initial.font.locale.as_deref() != content_language.as_deref() {
            let initial = Arc::make_mut(&mut self.initial);
            initial.font_mut().locale = content_language.map(Arc::from);
        }
        let font_generation = font_metrics
            .as_deref()
            .map_or((0, 0), FontMetricsProvider::generation);
        if font_generation != self.last_font_generation {
            self.last_font_generation = font_generation;
            if self.font_metrics_used || self.root_font_metrics_used {
                self.font_metrics_invalidated = true;
            }
        }
        // The page took or lost the focus: every element `:window-inactive`
        // may match otherwise (Blink's `StyleEngine::PageFocusChanged`
        // restyles where a rule asks for it). Evaluated once here so the O(1)
        // noop check and the full recalc share the same transition.
        let focused = cx
            .window_of(document)
            .is_some_and(|window| cx.page_focused(window));
        let focus_affects_style = self
            .page_focused
            .replace(focused)
            .is_some_and(|was| was != focused)
            && [
                Some(&self.ua.features),
                self.author.as_ref().map(|author| &author.features),
                Some(&self.shadow.features),
            ]
            .into_iter()
            .flatten()
            .any(|features| features.window_inactive);
        #[cfg(debug_assertions)]
        let has_passed_over = cx.has_passed_over_changes(document);
        #[cfg(not(debug_assertions))]
        let has_passed_over = false;
        let js_props_changed =
            cx.registered_properties_version(document) != self.last_js_properties_version;
        if !self.environment_changed
            && !(self.viewport_changed && self.viewport_used)
            && !self.font_metrics_invalidated
            && self.author.is_some()
            && !self.names_stale
            && !self.testing.collect_every_tree_scope
            && self.shadow_changes.is_empty()
            && !js_props_changed
            && cx.style_flags(document) == StyleFlags::CLEAN
            && !focus_affects_style
            && !has_passed_over
            && !cx.has_changed_style_sheets(document)
        {
            self.viewport_changed = false;
            #[cfg(debug_assertions)]
            {
                debug_assert!(
                    cx.style_recalc_root(document).is_none(),
                    "clean document must not have a pending style_recalc_root"
                );
                debug_assert!(
                    cx.sheet_changed_roots(document)
                        .iter()
                        .all(|&root| !cx.is_connected(root)),
                    "connected shadow root sheet changed without marking document style flags"
                );
                debug_assert_eq!(
                    hints::text_link_colors(cx, document),
                    self.link_colors,
                    "body link/alink changed without marking document style flags"
                );
            }
            return;
        }
        let font_metrics_cell = font_metrics.map(FontMetricsCell::new);
        let font_lookup = font_metrics_cell.as_ref().map(FontMetricsCell::as_lookup);
        // What the walk reads of the flat tree, made fresh first.
        cx.recalc_slot_assignments();
        // Adopted sheets whose contents or `disabled` changed: the scopes
        // that adopted them, as last collected, collected again (the sheet
        // doesn't know them).
        let changed_sheets: Vec<u64> = cx
            .take_changed_style_sheets(document)
            .into_iter()
            .map(|sheet| cx.style_sheet_id(sheet))
            .collect();
        let mut adopted_changed = false;
        if !changed_sheets.is_empty() {
            adopted_changed = self.author.as_ref().is_some_and(|author| {
                author
                    .sheets
                    .iter()
                    .any(|sheet| sheet.adopted.is_some_and(|id| changed_sheets.contains(&id)))
            });
            for root in self.shadow.roots_adopting(&changed_sheets) {
                if let Some(root) = cx.node_by_id(root) {
                    cx.mark_shadow_sheets_changed(root);
                }
            }
        }
        let shadow_collected = self.collect_shadow_sheets(
            cx,
            document,
            self.environment_changed || self.testing.collect_every_tree_scope,
            font_lookup,
        );
        let shadow_changes = std::mem::take(&mut self.shadow_changes);
        let flags = cx.style_flags(document);
        let mut force = std::mem::take(&mut self.environment_changed) || focus_affects_style;
        let viewport_changed =
            std::mem::take(&mut self.viewport_changed) && self.viewport_used && !force;
        let font_metrics_changed = std::mem::take(&mut self.font_metrics_invalidated)
            && (self.font_metrics_used || self.root_font_metrics_used)
            && !force;
        let mut change = SheetsChange::Unchanged;
        let mut sheets_collected = false;
        if self.author.is_none()
            || flags.contains(StyleFlags::STYLE_SHEETS_CHANGED)
            || adopted_changed
            || force
            || self.testing.collect_every_tree_scope
        {
            change = self.collect_sheets(cx, document, font_lookup);
            sheets_collected = true;
        }
        let prev_property_registry = Arc::clone(&self.property_registry);
        let should_rebuild_registry = sheets_collected
            || shadow_collected
            || self.shadow_has_properties
            || cx.registered_properties_version(document) != self.last_js_properties_version;
        let registry_changed =
            should_rebuild_registry && self.rebuild_property_registry(cx, document);
        if !matches!(change, SheetsChange::Unchanged) || self.names_stale {
            self.give_names(cx, document);
        }
        if !matches!(change, SheetsChange::Unchanged)
            || !shadow_changes.is_empty()
            || registry_changed
        {
            for state in self.containers.values_mut() {
                state.evaluator_cache.clear();
            }
        }
        self.prune_disconnected_containers(cx);
        force |= matches!(change, SheetsChange::Everything) || registry_changed;
        let recalc_root = cx.take_style_recalc_root(document);
        cx.clear_style_flags(document);
        // The `<body>`'s `link` or `alink` changed: every style that has
        // `-webkit-link` or `-webkit-activelink` (every link's) changes
        // (Blink marks the links only).
        let link_colors = hints::text_link_colors(cx, document);
        force |= std::mem::replace(&mut self.link_colors, link_colors) != link_colors;
        // What the DOM didn't note since (the debug build's, checked after
        // the walk: one with nothing else to style still walks).
        #[cfg(debug_assertions)]
        let passed_over = cx.take_passed_over_changes(document);
        #[cfg(not(debug_assertions))]
        let passed_over: [(); 0] = [];
        if !force
            && !flags.contains(StyleFlags::CHILD_NEEDS_STYLE_RECALC)
            && !matches!(change, SheetsChange::Rules(_))
            && passed_over.is_empty()
            && !viewport_changed
            && !font_metrics_changed
        {
            return;
        }
        // What is below an element, or after it, decides what its `:has()`
        // matches: the DOM looked at each change for what the arguments ask
        // (`dom::HasArguments`), and noted those that count of the elements
        // whose `:has()` looked there (`dom::AttributeChanges::HAS`).
        let has_has_selector = [
            Some(&self.ua.features),
            self.author.as_ref().map(|author| &author.features),
            Some(&self.shadow.features),
        ]
        .into_iter()
        .flatten()
        .any(|features| features.has);
        let has_fallback_selectors = self.ua.has_fallback_selectors
            || self.author.as_ref().is_some_and(|author| {
                author
                    .indexes
                    .iter()
                    .any(|entry| entry.index.has_fallback_selectors)
            });
        let has_style_container_queries = self.has_style_container_queries();
        let has_style_inherit_queries = self.has_style_inherit_queries();
        // The document's rules changed: what each element of its tree has
        // of their features styles it again, or its subtree.
        let rules = match &change {
            SheetsChange::Rules(rules) if !force => Some(rules),
            _ => None,
        };
        let initial = &self.initial;
        let initial_root_font = self.initial_root_font.unwrap_or_else(|| {
            if font_lookup.is_some() {
                RootFontMetrics::unresolved(initial.font.size)
            } else {
                RootFontMetrics::INITIAL_FALLBACK
            }
        });
        // What `rem`/`rex`/`rcap`/`rch`/`ric`/`rlh` are: keep glyph metrics
        // unresolved (`RootFontMetrics::unresolved`) until a rule actually
        // evaluates `rex`/`rcap`/`rch`/`ric`/`rlh` so pages without root
        // font-metric units never trigger font loading during style.
        let existing_root =
            std::iter::successors(cx.first_child(document), |node| cx.next_sibling(*node))
                .find_map(|node| cx.computed_style(node, token).cloned());
        let root_font = match (&existing_root, self.root_font_metrics_used, font_lookup) {
            (Some(root_style), true, _) => compute_root_font(root_style, font_lookup),
            (Some(root_style), false, Some(_)) => RootFontMetrics::unresolved(root_style.font.size),
            (Some(root_style), false, None) => RootFontMetrics::fallback(root_style.font.size),
            (None, _, _) => initial_root_font,
        };
        let was_font_metrics_used = self.font_metrics_used || self.root_font_metrics_used;
        let env = Environment {
            viewport: self.viewport,
            system_colors: self.system_colors,
            link_colors,
            root_font,
            font_generation: if was_font_metrics_used {
                font_generation
            } else {
                UNUSED_FONT_GENERATION
            },
            property_registry_generation: self.property_registry.generation(),
        };
        self.matched_properties.sync_environment(&env);
        let cache = std::mem::take(&mut self.matched_properties);
        let bloom = self.bloom.take().unwrap_or_else(StyleBloom::new);
        debug_assert!(bloom.is_empty());
        let matched_multi = std::mem::take(&mut self.matched_multi);
        let mut match_caches = std::mem::take(&mut self.match_caches);
        match_caches.clear();
        let mut scope_frame = std::mem::take(&mut self.scope_frame);
        scope_frame.clear();
        let flat_arena = std::mem::take(&mut self.flat_arena);
        let mut walk = Walk {
            cx,
            document,
            serial: self.serial,
            ua: &self.ua,
            author: self
                .author
                .as_ref()
                .map_or(&[][..], |author| &author.indexes[..]),
            author_features: self.author.as_ref().map(|author| &author.features),
            shadow: &self.shadow,
            shadow_changes: &shadow_changes,
            rules,
            env,
            font_metrics: font_lookup,
            root_style: existing_root,
            quirks: cx.quirks_mode(document) == QuirksMode::Quirks,
            is_html_document: cx.is_html_document(document),
            has_forced_pseudo_classes: cx.has_forced_pseudo_classes(),
            has_has_selector,
            has_fallback_selectors,
            pool: self.pool.as_deref(),
            flat_arena,
            parallel_threshold: self.testing.parallel_threshold,
            parallel_walks: 0,
            parallel_elements: 0,
            cache,
            matched_multi,
            matched_rules: [
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
            bloom,
            match_caches,
            verify_caches: MatchCaches::default(),
            scope_frame,
            fallback_caches: None,
            initial,
            initial_root_font,
            attr_names: Vec::new(),
            device_pixel_ratio: self.device_pixel_ratio,
            images: Vec::new(),
            url_context: self.url_context.as_ref(),
            presentation: std::mem::take(&mut self.presentation_attributes),
            whole_presentation: std::mem::take(&mut self.whole_presentation),
            now: cx.animation_time(document),
            has_animated_elements: cx.has_animated_elements(document),
            met: Vec::new(),
            linear: self.testing.linear_matching,
            matched: 0,
            fallback_matched: 0,
            selector_flags: NeedsSelectorFlags::Yes,
            matched_selectors: None,
            #[cfg(debug_assertions)]
            restyled: Vec::new(),
            #[cfg(debug_assertions)]
            verify: self.verify,
            #[cfg(debug_assertions)]
            passed_over: Vec::new(),
            #[cfg(debug_assertions)]
            verify_nodes: NodeIdHashSet::default(),
            #[cfg(debug_assertions)]
            verify_ancestors: NodeIdHashSet::default(),
            pass1_root: None,
            pass1_earlier_at_root: false,
            pass1_marked_outside: false,
            viewport_changed,
            viewport_used: self.viewport_used,
            font_metrics_changed,
            font_metrics_used: self.font_metrics_used,
            root_font_metrics_used: self.root_font_metrics_used,
            containers: &mut self.containers,
            active_containers: Vec::new(),
            pseudo_self_container: None,
            has_style_container_queries,
            has_style_inherit_queries,
            anon_style_cache: None,
            record_container_cache: true,
            allow_defer_containers: true,
            outside_dirty: true,
            walk_root_id: None,
            newly_pending_containers: Vec::new(),
            before_property_registry: &prev_property_registry,
            property_registry: &self.property_registry,
        };
        let parents = Parents {
            element: None,
            style: initial,
            layout: initial,
            rendered: true,
            moved: false,
            changed: false,
        };
        // Pass 1 (invalidation) + Pass 2 (pure restyle): Blink's
        // `StyleInvalidator` followed by `StyleEngine::RecalcStyle`.
        // `force == true` restyles the whole document in `Mode::Subtree`, so
        // Pass 1 is skipped entirely.
        let mut used_recalc_root = false;
        if force {
            walk.restyle_children(document, parents, Mode::Subtree, true, token);
        } else {
            let root_ancestors = if !viewport_changed
                && !font_metrics_changed
                && rules.is_none()
                && shadow_changes.is_empty()
                && passed_over.is_empty()
                && flags == StyleFlags::CHILD_NEEDS_STYLE_RECALC
                && let Some(root) = recalc_root
                && cx.kind(root) == NodeKind::Element
                && cx.is_connected(root)
                && ::elise::Gc::ptr_eq(cx.document_of(root), document)
            {
                walk.recalc_root_ancestors(document, root, token)
            } else {
                None
            };
            if let Some(ancestors) = root_ancestors {
                let root = recalc_root.expect("verified above");
                let scope = walk.invalidate_from_root(document, root, ancestors.first().copied());
                match scope {
                    Pass1Scope::RootOnly => {
                        walk.walk_root_id = Some(cx.node_id(root));
                        walk.restyle_from_root(document, root, &ancestors, None, initial, token);
                        used_recalc_root = true;
                    }
                    Pass1Scope::FromSibling(last) => {
                        walk.walk_root_id = None;
                        walk.restyle_from_root(
                            document,
                            root,
                            &ancestors,
                            Some(last),
                            initial,
                            token,
                        );
                        used_recalc_root = true;
                    }
                    Pass1Scope::Parent(flat_parent) => {
                        walk.walk_root_id = Some(cx.node_id(flat_parent));
                        walk.restyle_from_root(
                            document,
                            flat_parent,
                            &ancestors[1..],
                            None,
                            initial,
                            token,
                        );
                        used_recalc_root = true;
                    }
                    Pass1Scope::Document => {
                        walk.walk_root_id = None;
                        walk.restyle_children(document, parents, Mode::Clean, true, token);
                    }
                }
            } else {
                walk.walk_root_id = if !viewport_changed
                    && !font_metrics_changed
                    && rules.is_none()
                    && shadow_changes.is_empty()
                {
                    recalc_root.map(|r| cx.node_id(r))
                } else {
                    None
                };
                walk.invalidate_children(document, Down::CLEAN);
                walk.restyle_children(document, parents, Mode::Clean, true, token);
            }
        }
        if used_recalc_root {
            self.testing.recalc_root_walks = self.testing.recalc_root_walks.wrapping_add(1);
        }
        self.testing.parallel_walks = self
            .testing
            .parallel_walks
            .wrapping_add(walk.parallel_walks);
        self.testing.parallel_elements = self
            .testing
            .parallel_elements
            .wrapping_add(walk.parallel_elements);
        cx.forget_removed(&walk.met);
        #[cfg(debug_assertions)]
        assert_tree_style_clean(cx, document, walk.containers);
        self.viewport_used |= walk.viewport_used;
        self.font_metrics_used |= walk.font_metrics_used;
        self.root_font_metrics_used |= walk.root_font_metrics_used;
        for name in std::mem::take(&mut walk.attr_names) {
            self.names_stale |= self.attr_names.insert(name);
        }
        self.images.append(&mut walk.images);
        self.presentation_attributes = std::mem::take(&mut walk.presentation);
        self.whole_presentation = std::mem::take(&mut walk.whole_presentation);
        // Before the debug build's checks below, which match again.
        self.testing.matched_selectors = self.testing.matched_selectors.wrapping_add(walk.matched);
        self.testing.fallback_selectors = self
            .testing
            .fallback_selectors
            .wrapping_add(walk.fallback_matched);
        #[cfg(debug_assertions)]
        check_passed_over(
            &mut walk,
            document,
            passed_over,
            initial,
            !matches!(change, SheetsChange::Unchanged) || shadow_collected,
            token,
        );
        #[cfg(debug_assertions)]
        {
            let restyled: rustc_hash::FxHashSet<gfx::NodeId> =
                walk.restyled.iter().copied().collect();
            if has_has_selector && !force {
                check_not_restyled(&mut walk, document, &restyled, initial, token);
            }
            let quirks = if walk.quirks {
                SelectorsQuirksMode::Quirks
            } else {
                SelectorsQuirksMode::NoQuirks
            };
            for &(id, root) in walk
                .passed_over
                .iter()
                .filter(|(id, _)| !restyled.contains(id))
            {
                let node = cx.node_by_id(id).expect("an element the walk passed");
                // The document's rules, or a shadow tree's (its host
                // theirs).
                let (changed, host) = match root {
                    None => (rules, None),
                    Some(root) => (
                        shadow_changes.get(&root),
                        cx.node_by_id(root).and_then(|root| cx.shadow_host(root)),
                    ),
                };
                if let Some(changed) = changed {
                    changed.assert_unmatched(
                        &StyleElement {
                            cx,
                            node,
                            serial: self.serial,
                            shadow_pseudo: false,
                            selection: false,
                            #[cfg(debug_assertions)]
                            verify_only: false,
                        },
                        quirks,
                        host.map(|host| selectors::OpaqueElement::new(host.into_ref())),
                    );
                }
            }
            self.restyled = std::mem::take(&mut walk.restyled);
        }
        debug_assert!(walk.bloom.is_empty());
        walk.bloom.shrink_if_large();
        self.bloom = Some(walk.bloom);
        self.matched_multi = return_matched_multi(walk.matched_multi);
        walk.match_caches.clear();
        self.match_caches = walk.match_caches;
        walk.scope_frame.clear();
        walk.scope_frame.shrink_if_large();
        self.scope_frame = walk.scope_frame;
        self.matched_properties = walk.cache;
        if !was_font_metrics_used && (self.font_metrics_used || self.root_font_metrics_used) {
            self.matched_properties
                .adopt_font_generation(font_generation);
        }
        self.flat_arena = walk.flat_arena;
        if self.names_stale {
            self.give_names(cx, document);
        }
    }

    /// Interleaved container subtree recalculation called synchronously from
    /// layout once an eligible size container resolves its content-box
    /// dimensions (Blink's `StyleEngine::UpdateStyleAndLayoutTreeForContainer`).
    ///
    /// Performs an O(1) `ContainerQueryEvaluator` check when the container is
    /// not pending, skipping all descendant style work if no cached
    /// `@container` query flipped and no referenced `cq*` axis changed.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors recalc_style context plus resolved container dimensions"
    )]
    pub fn recalc_container_subtree<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        token: &mut LocalToken,
        document: NodeRef<'gc>,
        element_id: NodeId,
        inline_size: f32,
        block_size: Option<f32>,
        font_metrics: Option<&mut dyn FontMetricsProvider>,
    ) -> ContainerRecalcOutcome {
        let _part = memory::part(Part::Style);
        let new_size = ContainerQuerySize::Sized {
            width: inline_size,
            height: block_size,
        };
        let font_metrics_cell = font_metrics.map(FontMetricsCell::new);
        self.recalc_container_subtree_inner(
            cx,
            token,
            document,
            element_id,
            new_size,
            true,
            font_metrics_cell.as_ref(),
        )
    }

    /// Post-layout safety drain: completes style recalculation for any
    /// remaining pending containers that never entered `lay_out_box` (for
    /// instance, replaced elements or unlaid-out branches), resolving them as
    /// `Ineligible` so the style tree is guaranteed clean.
    pub fn drain_pending_containers<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        token: &mut LocalToken,
        document: NodeRef<'gc>,
        font_metrics: Option<&mut dyn FontMetricsProvider>,
    ) -> bool {
        self.prune_disconnected_containers(cx);
        let font_metrics_cell = font_metrics.map(FontMetricsCell::new);
        let mut drained_any = false;
        while self.has_pending_containers() {
            // Drain shallowest (outermost) pending containers first so outer
            // container state settles before nested inner ones.
            let mut pending: Vec<(usize, NodeId)> = self
                .containers
                .iter()
                .filter_map(|(&id, state)| {
                    if !state.is_pending() {
                        return None;
                    }
                    let node = cx.node_by_id(id)?;
                    let depth = std::iter::successors(cx.flat_tree_parent(node), |&n| {
                        cx.flat_tree_parent(n)
                    })
                    .count();
                    Some((depth, id))
                })
                .collect();
            if pending.is_empty() {
                break;
            }
            pending.sort_unstable_by_key(|&(depth, _)| depth);
            let (_, next_id) = pending[0];
            drained_any = true;
            self.recalc_container_subtree_inner(
                cx,
                token,
                document,
                next_id,
                ContainerQuerySize::Ineligible,
                false,
                font_metrics_cell.as_ref(),
            );
        }
        #[cfg(debug_assertions)]
        if self.document == Some(cx.node_id(document)) {
            assert_tree_style_clean(cx, document, &self.containers);
        }
        drained_any
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared implementation for interleaved container recalc and post-layout drain"
    )]
    fn recalc_container_subtree_inner<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        token: &mut LocalToken,
        document: NodeRef<'gc>,
        element_id: NodeId,
        new_size: ContainerQuerySize,
        allow_defer_containers: bool,
        font_metrics_cell: Option<&FontMetricsCell<'_>>,
    ) -> ContainerRecalcOutcome {
        let Some(element) = cx.node_by_id(element_id) else {
            self.containers.remove(&element_id);
            return ContainerRecalcOutcome::default();
        };
        if !cx.is_connected(element) || cx.kind(element) != NodeKind::Element {
            self.containers.remove(&element_id);
            return ContainerRecalcOutcome::default();
        }
        let Some(elem_style) = cx.computed_style(element, token).cloned() else {
            return ContainerRecalcOutcome::default();
        };
        // Collect flat-tree element ancestors (nearest-first) to rebuild bloom
        // and `active_containers` accurately across Shadow DOM boundaries.
        let mut ancestors: smallvec::SmallVec<[NodeRef<'gc>; 16]> = smallvec::SmallVec::new();
        let mut at = cx.flat_tree_parent(element);
        while let Some(node) = at {
            if cx.kind(node) == NodeKind::Element {
                ancestors.push(node);
            }
            at = cx.flat_tree_parent(node);
        }
        let mut ancestors_above: Vec<container::ActiveContainer> = Vec::new();
        let mut parent_rendered = true;
        let mut parent_layout_style: Arc<ComputedStyle> = self.initial.clone();
        for &anc in ancestors.iter().rev() {
            if let Some(st) = cx.computed_style(anc, token) {
                parent_rendered &= st.display != Display::None;
                if st.display != Display::Contents {
                    parent_layout_style = st.clone();
                }
            }
            let anc_id = cx.node_id(anc);
            if let Some(anc_state) = self.containers.get(&anc_id) {
                ancestors_above.push(anc_state.to_active(anc_id));
            }
        }
        let parent_style = ancestors
            .first()
            .and_then(|&p| cx.computed_style(p, token).cloned())
            .unwrap_or_else(|| self.initial.clone());

        let font_generation = self.last_font_generation;
        let font_lookup = font_metrics_cell.map(FontMetricsCell::as_lookup);
        let existing_root =
            std::iter::successors(cx.first_child(document), |node| cx.next_sibling(*node))
                .find_map(|node| cx.computed_style(node, token).cloned());
        let initial_root_font = self.initial_root_font.unwrap_or_else(|| {
            if font_lookup.is_some() {
                RootFontMetrics::unresolved(self.initial.font.size)
            } else {
                RootFontMetrics::INITIAL_FALLBACK
            }
        });
        let root_font = match (&existing_root, self.root_font_metrics_used, font_lookup) {
            (Some(rs), true, _) => compute_root_font(rs, font_lookup),
            (Some(rs), false, Some(_)) => RootFontMetrics::unresolved(rs.font.size),
            (Some(rs), false, None) => RootFontMetrics::fallback(rs.font.size),
            (None, _, _) => initial_root_font,
        };
        let was_font_metrics_used = self.font_metrics_used || self.root_font_metrics_used;
        let env = Environment {
            viewport: self.viewport,
            system_colors: self.system_colors,
            link_colors: self.link_colors,
            root_font,
            font_generation: if was_font_metrics_used {
                font_generation
            } else {
                UNUSED_FONT_GENERATION
            },
            property_registry_generation: self.property_registry.generation(),
        };

        let mut vp_used = self.viewport_used;
        let mut fm_used = self.font_metrics_used;
        let mut rfm_used = self.root_font_metrics_used;
        let has_style_container_queries = self.has_style_container_queries();
        let has_style_inherit_queries = self.has_style_inherit_queries();
        let (pending, eval_changed) = {
            let state = self.containers.entry(element_id).or_insert_with(|| {
                container::ContainerState::new(
                    elem_style.rare.container_type,
                    elem_style.rare.container_name.clone(),
                    None,
                    Arc::clone(&elem_style),
                )
            });
            let pending = state.pending.take();
            let mut eval_cx = container::EvalContext {
                cx,
                token: Some(&*token),
                env: &env,
                font_metrics: font_lookup,
                root_style: existing_root.as_deref(),
                property_registry: &self.property_registry,
                viewport_used: &mut vp_used,
                font_metrics_used: &mut fm_used,
                root_font_metrics_used: &mut rfm_used,
            };
            let changed = pending.is_some_and(|p| p.force_subtree)
                || container::container_evaluator_changed(
                    state,
                    element_id,
                    Some(new_size),
                    &elem_style,
                    pending.is_some_and(|p| p.inherit_parent_changed),
                    &ancestors_above,
                    &mut eval_cx,
                );
            state.query_size = Some(new_size);
            state.style = Arc::clone(&elem_style);
            if changed {
                state.clear_cache();
            }
            (pending, changed)
        };
        self.viewport_used |= vp_used;
        self.font_metrics_used |= fm_used;
        self.root_font_metrics_used |= rfm_used;

        // O(1) evaluator fast path: container wasn't pending and no cached
        // `@container` query flipped or referenced `cq*` axis changed.
        if pending.is_none() && !eval_changed {
            self.testing.container_evaluator_skips =
                self.testing.container_evaluator_skips.wrapping_add(1);
            return ContainerRecalcOutcome::default();
        }

        let (
            below_mode,
            moved,
            changed_flag,
            restyle_pseudos,
            pending_viewport_changed,
            pending_font_metrics_changed,
        ) = match pending {
            Some(p) => {
                let mode = if eval_changed || p.force_subtree {
                    Mode::Subtree
                } else {
                    p.below_mode
                };
                let pseudos = eval_changed
                    || p.force_subtree
                    || p.own_restyled
                    || mode != Mode::Clean
                    || p.viewport_changed
                    || p.font_metrics_changed;
                (
                    mode,
                    p.moved,
                    p.changed || eval_changed,
                    pseudos,
                    p.viewport_changed,
                    p.font_metrics_changed,
                )
            }
            None => (Mode::Subtree, false, true, true, false, false),
        };

        let elem_active = self
            .containers
            .get(&element_id)
            .expect("just inserted")
            .to_active(element_id);

        let initial = &self.initial;
        self.matched_properties.sync_environment(&env);
        let cache = std::mem::take(&mut self.matched_properties);
        let bloom = self.bloom.take().unwrap_or_else(StyleBloom::new);
        debug_assert!(bloom.is_empty());
        let matched_multi = std::mem::take(&mut self.matched_multi);
        let mut match_caches = std::mem::take(&mut self.match_caches);
        match_caches.clear();
        let mut scope_frame = std::mem::take(&mut self.scope_frame);
        scope_frame.clear();
        let flat_arena = std::mem::take(&mut self.flat_arena);
        let shadow_changes = rustc_hash::FxHashMap::default();
        let mut walk = Walk {
            cx,
            document,
            serial: self.serial,
            ua: &self.ua,
            author: self
                .author
                .as_ref()
                .map_or(&[][..], |author| &author.indexes[..]),
            author_features: self.author.as_ref().map(|author| &author.features),
            shadow: &self.shadow,
            shadow_changes: &shadow_changes,
            rules: None,
            env,
            font_metrics: font_lookup,
            root_style: existing_root,
            quirks: cx.quirks_mode(document) == QuirksMode::Quirks,
            is_html_document: cx.is_html_document(document),
            has_forced_pseudo_classes: cx.has_forced_pseudo_classes(),
            has_has_selector: false,
            has_fallback_selectors: false,
            pool: None,
            flat_arena,
            parallel_threshold: usize::MAX,
            parallel_walks: 0,
            parallel_elements: 0,
            cache,
            matched_multi,
            matched_rules: [
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
            bloom,
            match_caches,
            verify_caches: MatchCaches::default(),
            scope_frame,
            fallback_caches: None,
            initial,
            initial_root_font,
            attr_names: Vec::new(),
            device_pixel_ratio: self.device_pixel_ratio,
            images: Vec::new(),
            url_context: self.url_context.as_ref(),
            presentation: std::mem::take(&mut self.presentation_attributes),
            whole_presentation: std::mem::take(&mut self.whole_presentation),
            now: cx.animation_time(document),
            has_animated_elements: cx.has_animated_elements(document),
            met: Vec::new(),
            linear: self.testing.linear_matching,
            matched: 0,
            fallback_matched: 0,
            selector_flags: NeedsSelectorFlags::Yes,
            matched_selectors: None,
            #[cfg(debug_assertions)]
            restyled: Vec::new(),
            #[cfg(debug_assertions)]
            verify: false,
            #[cfg(debug_assertions)]
            passed_over: Vec::new(),
            #[cfg(debug_assertions)]
            verify_nodes: NodeIdHashSet::default(),
            #[cfg(debug_assertions)]
            verify_ancestors: NodeIdHashSet::default(),
            pass1_root: None,
            pass1_earlier_at_root: false,
            pass1_marked_outside: false,
            viewport_changed: pending_viewport_changed,
            viewport_used: self.viewport_used,
            font_metrics_changed: pending_font_metrics_changed,
            font_metrics_used: self.font_metrics_used,
            root_font_metrics_used: self.root_font_metrics_used,
            containers: &mut self.containers,
            active_containers: ancestors_above,
            pseudo_self_container: None,
            has_style_container_queries,
            has_style_inherit_queries,
            anon_style_cache: None,
            record_container_cache: true,
            allow_defer_containers,
            outside_dirty: true,
            walk_root_id: None,
            newly_pending_containers: Vec::new(),
            before_property_registry: &self.property_registry,
            property_registry: &self.property_registry,
        };
        for &anc in ancestors.iter().rev() {
            walk.bloom.push(cx, anc);
        }
        walk.active_containers.push(elem_active);

        let mut pseudos_changed = false;
        if restyle_pseudos {
            pseudos_changed = walk.restyle_container_pseudos(
                element,
                &elem_style,
                &parent_style,
                &parent_layout_style,
                parent_rendered,
                moved,
                token,
            );
        }
        // Reload `elem_style` in case `::selection` highlight updated it.
        let elem_style = cx
            .computed_style(element, token)
            .cloned()
            .unwrap_or(elem_style);

        let has_dirty_children = cx.flat_tree_children(element).any(|c| {
            !cx.style_flags(c).is_clean()
                || (cx.kind(c) == NodeKind::Element && cx.animations_moved_on(c))
        }) || (cx.is_shadow_host(element)
            && cx
                .shadow_root(element)
                .is_some_and(|sr| cx.style_flags(sr).contains(StyleFlags::CHILDREN_CHANGED)));
        let animated_children = changed_flag && walk.has_animated_elements;
        let visit_children = below_mode != Mode::Clean
            || animated_children
            || has_dirty_children
            || pending_viewport_changed
            || pending_font_metrics_changed;

        if visit_children {
            let child_parents = Parents {
                element: Some(element_id),
                style: &elem_style,
                layout: &elem_style,
                rendered: parent_rendered && elem_style.display != Display::None,
                moved,
                changed: changed_flag,
            };
            walk.bloom.push(cx, element);
            walk.restyle_children(element, child_parents, below_mode, false, token);
            walk.bloom.pop();
        }

        walk.active_containers.pop();
        for _ in 0..ancestors.len() {
            walk.bloom.pop();
        }
        let newly_pending = std::mem::take(&mut walk.newly_pending_containers);
        let did_any_work = pseudos_changed || visit_children;
        self.viewport_used |= walk.viewport_used;
        self.font_metrics_used |= walk.font_metrics_used;
        self.root_font_metrics_used |= walk.root_font_metrics_used;
        for name in std::mem::take(&mut walk.attr_names) {
            self.names_stale |= self.attr_names.insert(name);
        }
        self.images.append(&mut walk.images);
        self.presentation_attributes = std::mem::take(&mut walk.presentation);
        self.whole_presentation = std::mem::take(&mut walk.whole_presentation);
        cx.forget_removed(&walk.met);
        self.testing.matched_selectors = self.testing.matched_selectors.wrapping_add(walk.matched);
        self.testing.fallback_selectors = self
            .testing
            .fallback_selectors
            .wrapping_add(walk.fallback_matched);
        if !did_any_work {
            self.testing.container_evaluator_skips =
                self.testing.container_evaluator_skips.wrapping_add(1);
        }
        debug_assert!(walk.bloom.is_empty());
        walk.bloom.shrink_if_large();
        self.bloom = Some(walk.bloom);
        self.matched_multi = return_matched_multi(walk.matched_multi);
        walk.match_caches.clear();
        self.match_caches = walk.match_caches;
        walk.scope_frame.clear();
        walk.scope_frame.shrink_if_large();
        self.scope_frame = walk.scope_frame;
        self.matched_properties = walk.cache;
        if !was_font_metrics_used && (self.font_metrics_used || self.root_font_metrics_used) {
            self.matched_properties
                .adopt_font_generation(font_generation);
        }
        self.flat_arena = walk.flat_arena;
        if self.names_stale {
            self.give_names(cx, document);
        }
        ContainerRecalcOutcome {
            changed: did_any_work,
            newly_pending,
        }
    }

    /// What `element`'s own style is cascaded from, for DevTools' `CSS`
    /// agent (Blink's `InspectorCSSAgent::getMatchedStylesForNode`, which
    /// collects with `ElementRuleCollector`'s `kCollectingCSSRules`): the
    /// rules it matches, in cascade order, the winner last; its
    /// presentational hints; its `style` attribute's declarations. As the
    /// last `recalc_style` matched them (its sheets): its rules matched
    /// again as the walk matches them, with nothing kept or changed (no
    /// selector flags set, caches of its own). None for a node that isn't
    /// an element of this engine's document's.
    pub fn explain<'gc>(&mut self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<Explained> {
        self.explain_inner(cx, element, None)
    }

    /// Like [`Self::explain`], additionally using `token` to read non-container
    /// ancestor and element computed styles for unnamed `@container style(...)`
    /// and `inherit`/`unset` queries.
    pub fn explain_with_token<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        token: &LocalToken,
    ) -> Option<Explained> {
        self.explain_inner(cx, element, Some(token))
    }

    fn explain_inner<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        token: Option<&LocalToken>,
    ) -> Option<Explained> {
        let document = cx.document_of(element);
        if cx.kind(element) != NodeKind::Element
            || self.document != Some(cx.node_id(document))
            || !cx.is_connected(element)
        {
            return None;
        }
        let initial = &self.initial;
        let initial_root_font = self
            .initial_root_font
            .unwrap_or(RootFontMetrics::INITIAL_FALLBACK);
        let existing_root = token.and_then(|token| {
            std::iter::successors(cx.first_child(document), |node| cx.next_sibling(*node))
                .find_map(|node| cx.computed_style(node, token).cloned())
        });
        let root_font = match &existing_root {
            Some(rs) => compute_root_font(rs, None),
            None => initial_root_font,
        };
        let env = Environment {
            viewport: self.viewport,
            system_colors: self.system_colors,
            link_colors: self.link_colors,
            root_font,
            font_generation: self.last_font_generation,
            property_registry_generation: self.property_registry.generation(),
        };
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);
        let shadow_changes = rustc_hash::FxHashMap::default();
        let bloom = self.bloom.take().unwrap_or_else(StyleBloom::new);
        debug_assert!(bloom.is_empty());
        let matched_multi = std::mem::take(&mut self.matched_multi);
        let mut containers = std::mem::take(&mut self.containers);
        // What only cascading reads (the environment, `rem`, animations)
        // is left as it comes: the blocks are all it asks for.
        let mut walk = Walk {
            cx,
            document,
            serial: self.serial,
            ua: &self.ua,
            author: self
                .author
                .as_ref()
                .map_or(&[][..], |author| &author.indexes[..]),
            author_features: self.author.as_ref().map(|author| &author.features),
            shadow: &self.shadow,
            shadow_changes: &shadow_changes,
            rules: None,
            env,
            font_metrics: None,
            root_style: existing_root,
            quirks: cx.quirks_mode(document) == QuirksMode::Quirks,
            is_html_document: cx.is_html_document(document),
            has_forced_pseudo_classes: cx.has_forced_pseudo_classes(),
            has_has_selector: false,
            has_fallback_selectors: false,
            pool: None,
            flat_arena: parallel::FlatTreeArena::default(),
            parallel_threshold: usize::MAX,
            parallel_walks: 0,
            parallel_elements: 0,
            cache,
            matched_multi,
            matched_rules: [
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
            bloom,
            match_caches: MatchCaches::default(),
            verify_caches: MatchCaches::default(),
            scope_frame: ScopeFrame::default(),
            fallback_caches: None,
            initial,
            initial_root_font,
            attr_names: Vec::new(),
            device_pixel_ratio: self.device_pixel_ratio,
            images: Vec::new(),
            url_context: self.url_context.as_ref(),
            presentation: std::mem::take(&mut self.presentation_attributes),
            whole_presentation: std::mem::take(&mut self.whole_presentation),
            now: 0.0,
            has_animated_elements: false,
            met: Vec::new(),
            linear: self.testing.linear_matching,
            matched: 0,
            fallback_matched: 0,
            selector_flags: NeedsSelectorFlags::No,
            matched_selectors: Some(Vec::new()),
            #[cfg(debug_assertions)]
            restyled: Vec::new(),
            #[cfg(debug_assertions)]
            verify: false,
            #[cfg(debug_assertions)]
            passed_over: Vec::new(),
            #[cfg(debug_assertions)]
            verify_nodes: NodeIdHashSet::default(),
            #[cfg(debug_assertions)]
            verify_ancestors: NodeIdHashSet::default(),
            pass1_root: None,
            pass1_earlier_at_root: false,
            pass1_marked_outside: false,
            viewport_changed: false,
            viewport_used: false,
            font_metrics_changed: false,
            font_metrics_used: false,
            root_font_metrics_used: false,
            containers: &mut containers,
            active_containers: Vec::new(),
            pseudo_self_container: None,
            has_style_container_queries: false,
            has_style_inherit_queries: false,
            anon_style_cache: None,
            record_container_cache: false,
            allow_defer_containers: false,
            outside_dirty: false,
            walk_root_id: None,
            newly_pending_containers: Vec::new(),
            before_property_registry: &self.property_registry,
            property_registry: &self.property_registry,
        };
        // The bloom filter and active container stack have its flat-tree
        // ancestors, as in the walk.
        let ancestors: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.flat_tree_parent(element), |&node| {
                cx.flat_tree_parent(node)
            })
            .filter(|&node| cx.kind(node) == NodeKind::Element)
            .collect();
        for &ancestor in ancestors.iter().rev() {
            walk.bloom.push(cx, ancestor);
            let anc_id = cx.node_id(ancestor);
            if let Some(state) = walk.containers.get(&anc_id) {
                walk.active_containers.push(state.to_active(anc_id));
            }
        }
        let elem_id = cx.node_id(element);
        walk.pseudo_self_container = walk
            .containers
            .get(&elem_id)
            .map(|state| state.to_active(elem_id));
        let direct_parent_style = ancestors.first().and_then(|&parent| {
            let pid = cx.node_id(parent);
            token
                .and_then(|t| cx.computed_style(parent, t).cloned())
                .or_else(|| walk.containers.get(&pid).map(|s| Arc::clone(&s.style)))
                .map(|style| (pid, style))
        });
        let pseudo_self_style = token
            .and_then(|t| cx.computed_style(element, t).cloned())
            .or_else(|| walk.containers.get(&elem_id).map(|s| Arc::clone(&s.style)))
            .map(|style| (elem_id, style));
        let inline = cx.inline_style(element);
        let presentation = hints::declarations(
            cx,
            element,
            walk.url_context,
            &mut walk.presentation,
            &mut walk.whole_presentation,
        );
        let mut provenance = Vec::new();
        walk.collect_rule_blocks(
            element,
            Some(&mut provenance),
            true,
            true,
            direct_parent_style.as_ref().map(|(id, s)| (*id, &**s)),
            pseudo_self_style.as_ref().map(|(id, s)| (*id, &**s)),
            token,
        );
        let matched = walk.matched_selectors.take().unwrap_or_default();
        self.presentation_attributes = std::mem::take(&mut walk.presentation);
        self.whole_presentation = std::mem::take(&mut walk.whole_presentation);
        let matched_rules = std::mem::take(&mut walk.matched_rules);
        walk.bloom.clear();
        let bloom_back = walk.bloom;
        let matched_multi_back = walk.matched_multi;
        self.bloom = Some(bloom_back);
        self.matched_multi = return_matched_multi(matched_multi_back);
        // Each target's rules: the element's own, then its pseudo-elements'.
        let mut explained = matched_rules.iter().enumerate().map(|(target, blocks)| {
            // Each block once, at its normal declarations' place (its
            // `!important` ones' is another); already sorted by priority.
            let rules: Vec<CascadePriority> = blocks
                .iter()
                .filter(|(_, _, important, _)| !important)
                .filter_map(|(priority, _, _, source)| match source {
                    BlockSource::Rule(_) => Some(*priority),
                    BlockSource::Hints(..) | BlockSource::Own => None,
                })
                .collect();
            rules
                .into_iter()
                .filter_map(|priority| {
                    let origin =
                        if priority.level == CascadePriority::level(Origin::UserAgent, false) {
                            Origin::UserAgent
                        } else {
                            Origin::Author
                        };
                    // The sheet and original rule it came from: where it
                    // was matched from, a document's index's sheets or a
                    // shadow root's.
                    let from = provenance
                        .iter()
                        .find(|from| from.tree == priority.tree && from.order == priority.order)?;
                    let (rule, nested_declarations) = match from.index.set.rule_origin(from.rule) {
                        ActiveRuleOrigin::Style(style) => (Some(Arc::clone(style)), None),
                        ActiveRuleOrigin::NestedDeclarations { rule, owner } => {
                            (Some(Arc::clone(owner)), Some(Arc::clone(rule)))
                        }
                        ActiveRuleOrigin::ScopedDeclarations { rule } => {
                            (None, Some(Arc::clone(rule)))
                        }
                    };
                    let sheet = self.sheet_of(from);
                    let set = &from.index.set;
                    let before = (0..from.rule)
                        .filter(|&earlier| {
                            set.rules()[earlier].sheet == set.rules()[from.rule].sheet
                                && set.rule_origin(earlier).is_same(set.rule_origin(from.rule))
                        })
                        .count();
                    let mut matching_selectors: Vec<usize> = matched
                        .iter()
                        .filter(|(matched_index, matched_rule, _, of)| {
                            *of == target
                                && std::ptr::eq(*matched_index, from.index)
                                && *matched_rule == from.rule
                        })
                        .map(|&(_, _, index, _)| index)
                        .collect();
                    matching_selectors.sort_unstable();
                    matching_selectors.dedup();
                    Some(ExplainedRule {
                        rule,
                        nested_declarations,
                        origin,
                        sheet,
                        before,
                        matching_selectors,
                    })
                })
                .collect::<Vec<_>>()
        });
        let rules = explained.next().unwrap_or_default();
        let pseudo = [(); 5].map(|()| explained.next().unwrap_or_default());
        drop(explained);
        drop(provenance);
        drop(matched_rules);
        self.containers = containers;
        Some(Explained {
            rules,
            pseudo,
            presentation: presentation.map(|(hints, _)| hints),
            inline,
        })
    }

    /// Computes `element`'s `::backdrop` style on demand (for
    /// `getComputedStyle(element, "::backdrop")` on elements not currently in
    /// the top layer, whose `::backdrop` is skipped during normal style recalc).
    pub fn backdrop_style_for<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        token: &LocalToken,
        font_metrics: Option<&mut dyn FontMetricsProvider>,
    ) -> Option<Arc<ComputedStyle>> {
        let document = cx.document_of(element);
        if cx.kind(element) != NodeKind::Element
            || self.document != Some(cx.node_id(document))
            || !cx.is_connected(element)
        {
            return None;
        }
        let existing = cx.element_style(element, token)?;
        if let Some(backdrop) = existing
            .pseudo
            .as_ref()
            .and_then(|pseudo| pseudo.backdrop.as_ref())
        {
            return Some(backdrop.clone());
        }
        let parent = existing.computed.as_ref()?;
        let initial = &self.initial;
        let initial_root_font = self
            .initial_root_font
            .unwrap_or(RootFontMetrics::INITIAL_FALLBACK);
        let font_generation = font_metrics
            .as_deref()
            .map_or((0, 0), FontMetricsProvider::generation);
        let font_metrics_cell = font_metrics.map(FontMetricsCell::new);
        let font_lookup = font_metrics_cell.as_ref().map(FontMetricsCell::as_lookup);
        let existing_root =
            std::iter::successors(cx.first_child(document), |node| cx.next_sibling(*node))
                .find_map(|node| cx.computed_style(node, token).cloned());
        let root_font = match (&existing_root, font_lookup) {
            (Some(rs), Some(_)) => RootFontMetrics::unresolved(rs.font.size),
            (Some(rs), None) => RootFontMetrics::fallback(rs.font.size),
            (None, _) => initial_root_font,
        };
        let env = Environment {
            viewport: self.viewport,
            system_colors: self.system_colors,
            link_colors: self.link_colors,
            root_font,
            font_generation,
            property_registry_generation: self.property_registry.generation(),
        };
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);
        let shadow_changes = rustc_hash::FxHashMap::default();
        let bloom = self.bloom.take().unwrap_or_else(StyleBloom::new);
        debug_assert!(bloom.is_empty());
        let matched_multi = std::mem::take(&mut self.matched_multi);
        let mut walk = Walk {
            cx,
            document,
            serial: self.serial,
            ua: &self.ua,
            author: self
                .author
                .as_ref()
                .map_or(&[][..], |author| &author.indexes[..]),
            author_features: self.author.as_ref().map(|author| &author.features),
            shadow: &self.shadow,
            shadow_changes: &shadow_changes,
            rules: None,
            env,
            font_metrics: font_lookup,
            root_style: existing_root,
            quirks: cx.quirks_mode(document) == QuirksMode::Quirks,
            is_html_document: cx.is_html_document(document),
            has_forced_pseudo_classes: cx.has_forced_pseudo_classes(),
            has_has_selector: false,
            has_fallback_selectors: false,
            pool: None,
            flat_arena: parallel::FlatTreeArena::default(),
            parallel_threshold: usize::MAX,
            parallel_walks: 0,
            parallel_elements: 0,
            cache,
            matched_multi,
            matched_rules: [
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
            bloom,
            match_caches: MatchCaches::default(),
            verify_caches: MatchCaches::default(),
            scope_frame: ScopeFrame::default(),
            fallback_caches: None,
            initial,
            initial_root_font,
            attr_names: Vec::new(),
            device_pixel_ratio: self.device_pixel_ratio,
            images: Vec::new(),
            url_context: self.url_context.as_ref(),
            presentation: std::mem::take(&mut self.presentation_attributes),
            whole_presentation: std::mem::take(&mut self.whole_presentation),
            now: 0.0,
            has_animated_elements: false,
            met: Vec::new(),
            linear: self.testing.linear_matching,
            matched: 0,
            fallback_matched: 0,
            selector_flags: NeedsSelectorFlags::No,
            matched_selectors: None,
            #[cfg(debug_assertions)]
            restyled: Vec::new(),
            #[cfg(debug_assertions)]
            verify: false,
            #[cfg(debug_assertions)]
            passed_over: Vec::new(),
            #[cfg(debug_assertions)]
            verify_nodes: NodeIdHashSet::default(),
            #[cfg(debug_assertions)]
            verify_ancestors: NodeIdHashSet::default(),
            pass1_root: None,
            pass1_earlier_at_root: false,
            pass1_marked_outside: false,
            viewport_changed: false,
            viewport_used: false,
            font_metrics_changed: false,
            font_metrics_used: false,
            root_font_metrics_used: false,
            containers: &mut self.containers,
            active_containers: Vec::new(),
            pseudo_self_container: None,
            has_style_container_queries: false,
            has_style_inherit_queries: false,
            anon_style_cache: None,
            record_container_cache: false,
            allow_defer_containers: false,
            outside_dirty: false,
            walk_root_id: None,
            newly_pending_containers: Vec::new(),
            before_property_registry: &self.property_registry,
            property_registry: &self.property_registry,
        };
        let ancestors: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.flat_tree_parent(element), |&node| {
                cx.flat_tree_parent(node)
            })
            .filter(|&node| cx.kind(node) == NodeKind::Element)
            .collect();
        for &ancestor in ancestors.iter().rev() {
            walk.bloom.push(cx, ancestor);
            let anc_id = cx.node_id(ancestor);
            if let Some(state) = walk.containers.get(&anc_id) {
                walk.active_containers.push(state.to_active(anc_id));
            }
        }
        let elem_id = cx.node_id(element);
        walk.pseudo_self_container = walk
            .containers
            .get(&elem_id)
            .map(|state| state.to_active(elem_id));
        let (backdrop_cq_sizes, _, _) = container::resolve_container_unit_sizes(
            &walk.active_containers,
            walk.pseudo_self_container.as_ref(),
        );
        let direct_parent_style = ancestors
            .first()
            .and_then(|&p| cx.computed_style(p, token).map(|s| (cx.node_id(p), &**s)));
        walk.collect_rule_blocks(
            element,
            None,
            false,
            true,
            direct_parent_style,
            Some((elem_id, &**parent)),
            Some(token),
        );
        let backdrop_cascade = Recascade {
            blocks: &walk.matched_rules[4],
            parent,
            layout_parent: initial,
            is_root: false,
            env: &env,
            control: None,
            applies: all_longhands,
            shared_parent: None,
            blocking_wheel: cx.has_own_blocking_wheel_listener(element),
            inert: None,
            in_top_layer: cx.is_in_top_layer(element),
            pseudo: Some(PseudoId::Backdrop),
            fonts: CascadeFonts {
                provider: font_lookup,
                root_source: walk
                    .root_style
                    .as_deref()
                    .map(|s| (&*s.font, s.line_height)),
                container_sizes: backdrop_cq_sizes,
                property_registry: walk.active_property_registry(),
                ..CascadeFonts::default()
            },
        };
        let style = backdrop_cascade.cascade(None, None, Some(&mut walk.cache));
        self.presentation_attributes = std::mem::take(&mut walk.presentation);
        self.whole_presentation = std::mem::take(&mut walk.whole_presentation);
        walk.bloom.clear();
        self.bloom = Some(walk.bloom);
        self.matched_multi = return_matched_multi(walk.matched_multi);
        Some(style)
    }

    /// The id of the sheet (`dom::Cx::style_sheet_id`) the rule matched from
    /// `from` is of: of the document's sheets, the one its index's rules
    /// say (an index has the rules of a run of sheets, each rule numbered
    /// by its sheet in the run); of a shadow root's, the one of the index
    /// (an index a sheet, among those that applied). None for the UA's.
    fn sheet_of(&self, from: &Provenance<'_>) -> Option<u64> {
        let rule = from.index.set.rules().get(from.rule)?;
        let at = usize::try_from(rule.sheet).ok()?;
        match from.scope {
            None => {
                let author = self.author.as_ref()?;
                let group = author.groups.iter().find(|group| {
                    group
                        .index
                        .as_ref()
                        .is_some_and(|index| std::ptr::eq(&**index, from.index))
                })?;
                let at = group.sheets.start.checked_add(at)?;
                author.sheets.get(at).map(|sheet| sheet.id)
            }
            Some(root) => self.shadow.get(root)?.sheet_of(from.index),
        }
    }

    /// The `@keyframes` named `name` that `element`'s `animation-name`
    /// finds, as its last recalc found it (DevTools' `cssKeyframesRules`).
    pub fn keyframes_rule<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        name: &str,
    ) -> Option<Arc<css::KeyframesRule>> {
        let author = self
            .author
            .as_ref()
            .map_or(&[][..], |author| &author.indexes[..]);
        find_keyframes(cx, &self.ua, &self.shadow, author, element, name)
    }

    /// Active valid `@font-face` rules for the document scope in ascending
    /// cascade order (cascade layer post-order, then sheet order, then
    /// declaration order).
    pub fn document_font_faces(&self) -> Vec<Arc<css::FontFaceRule>> {
        let Some(author) = self.author.as_ref() else {
            return Vec::new();
        };
        let mut collected: Vec<(u16, usize, usize, Arc<css::FontFaceRule>)> = Vec::new();
        for (index_pos, entry) in author.indexes.iter().enumerate() {
            let map = entry.layer_map.as_deref();
            for (decl_pos, active) in entry.index.set.font_faces().iter().enumerate() {
                let layer = CascadeLayerMap::map_layer(map, active.local_layer);
                collected.push((layer, index_pos, decl_pos, Arc::clone(&active.rule)));
            }
        }
        collected.sort_by_key(|&(layer, index_pos, decl_pos, _)| (layer, index_pos, decl_pos));
        collected.into_iter().map(|(_, _, _, rule)| rule).collect()
    }

    /// How many times it collected its document's or a shadow root's sheets
    /// (the sheets may have changed since the last count, or not): what
    /// DevTools' `CSS` lists the sheets again by.
    pub fn sheets_version(&self) -> u64 {
        self.sheets_version
    }

    /// Collects again the sheets of the shadow roots the DOM says may have
    /// changed (and of every one known, `all`: a `<link>`'s sheet came, or
    /// what media queries see changed): what the change of each whose
    /// changed styles again, for the walk.
    fn ensure_initial_root_font(
        &mut self,
        font_lookup: Option<&dyn FontMetricsLookup>,
    ) -> RootFontMetrics {
        if let Some(metrics) = self.initial_root_font {
            return metrics;
        }
        match font_lookup {
            Some(provider) => {
                let metrics = provider.lookup_font_metrics(&self.initial.font);
                let resolved = RootFontMetrics::from_font(
                    self.initial.font.size,
                    self.initial.line_height,
                    metrics,
                );
                self.initial_root_font = Some(resolved);
                resolved
            }
            None => RootFontMetrics::INITIAL_FALLBACK,
        }
    }

    fn collect_shadow_sheets<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        all: bool,
        font_lookup: Option<&dyn FontMetricsLookup>,
    ) -> bool {
        let mut roots = cx.take_sheet_changed_roots(document);
        if all {
            roots.extend(
                self.shadow
                    .roots()
                    .into_iter()
                    .filter_map(|id| cx.node_by_id(id)),
            );
        }
        if roots.is_empty() {
            return false;
        }
        let mut any_collected = false;
        let initial_style = &self.initial;
        let viewport = self.viewport;
        let device_pixel_ratio = self.device_pixel_ratio;
        let mut resolved_initial = self.initial_root_font;
        for root in roots {
            if !cx.is_connected(root) {
                continue;
            }
            self.testing.collected_tree_scopes = self.testing.collected_tree_scopes.wrapping_add(1);
            self.sheets_version = self.sheets_version.wrapping_add(1);
            any_collected = true;
            let base_environment =
                MediaEnvironment::new(viewport.width, viewport.height, device_pixel_ratio)
                    .with_initial_font(
                        resolved_initial.unwrap_or(RootFontMetrics::INITIAL_FALLBACK),
                    );
            let Some(change) = self.shadow.collect(
                cx,
                root,
                base_environment,
                &mut || {
                    if let Some(m) = resolved_initial {
                        return m;
                    }
                    if let Some(provider) = font_lookup {
                        let m = provider.lookup_font_metrics(&initial_style.font);
                        let resolved = RootFontMetrics::from_font(
                            initial_style.font.size,
                            initial_style.line_height,
                            m,
                        );
                        resolved_initial = Some(resolved);
                        resolved
                    } else {
                        RootFontMetrics::INITIAL_FALLBACK
                    }
                },
                self.serial,
            ) else {
                continue;
            };
            self.names_stale = true;
            let Some(host) = cx.shadow_host(root) else {
                continue;
            };
            // The DOM marked the host (the walk goes there and below it):
            // what the change finds; else (a `<link>`'s sheet came, the
            // environment changed) the host's subtree.
            if cx
                .style_flags(host)
                .contains(StyleFlags::STYLE_SHEETS_CHANGED)
            {
                self.shadow_changes.insert(cx.node_id(root), change);
            } else {
                cx.set_needs_style_recalc(host);
            }
        }
        self.initial_root_font = resolved_initial;
        any_collected
    }

    /// Rebuilds the document's merged [`css::PropertyRegistry`] from active
    /// `@property` rules (document scope first, then connected shadow trees in
    /// shadow-including tree order, each scope sorted by cascade layer -> sheet
    /// -> declaration order) overridden by `CSS.registerProperty()`. Returns
    /// `true` when the active registrations structurally changed.
    fn rebuild_property_registry<'gc>(&mut self, cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> bool {
        let js_version = cx.registered_properties_version(document);
        self.last_js_properties_version = js_version;

        let doc_has_props = self.author.as_ref().is_some_and(|author| {
            author
                .indexes
                .iter()
                .any(|entry| entry.index.set.has_properties())
        });
        let connected_shadow_roots: Vec<NodeId> = {
            let candidates: Vec<NodeId> = self
                .shadow
                .scopes_with_properties()
                .filter_map(|(id, _)| {
                    cx.node_by_id(id)
                        .is_some_and(|node| cx.is_connected(node))
                        .then_some(id)
                })
                .collect();
            if candidates.len() <= 1 {
                candidates
            } else {
                order_shadow_roots_in_tree_order(cx, document, &candidates)
            }
        };
        self.shadow_has_properties = !connected_shadow_roots.is_empty();
        let has_js = cx.has_registered_properties(document);

        if !doc_has_props && connected_shadow_roots.is_empty() && !has_js {
            if self.property_registry.is_empty() {
                return false;
            }
            self.property_registry = css::PropertyRegistry::empty();
            return true;
        }

        let mut at_props: Vec<Arc<css::PropertyRegistration>> = Vec::new();
        if let Some(author) = self.author.as_ref()
            && doc_has_props
        {
            collect_scoped_properties(&author.indexes, &mut at_props);
        }
        for root_id in connected_shadow_roots {
            if let Some(scope) = self.shadow.get(root_id) {
                collect_scoped_properties(&scope.indexes, &mut at_props);
            }
        }
        let js_regs = if has_js {
            cx.registered_properties(document)
        } else {
            Vec::new()
        };

        let candidate = css::PropertyRegistry::build(
            at_props.iter(),
            js_regs.iter(),
            self.property_registry.generation(),
        );
        if self.property_registry.entries_equal(&candidate) {
            return false;
        }
        if candidate.is_empty() {
            self.property_registry = css::PropertyRegistry::empty();
        } else {
            self.next_property_registry_generation = self
                .next_property_registry_generation
                .wrapping_add(1)
                .max(1);
            self.property_registry = css::PropertyRegistry::build(
                at_props.iter(),
                js_regs.iter(),
                self.next_property_registry_generation,
            );
        }
        true
    }

    /// Gives the DOM the names style reads of `document`'s elements: those
    /// the UA's and the author's selectors use, the attributes the hints
    /// are of, `style`, `lang` and `dir` (what the ancestors' decide below
    /// them), `<body>`'s `link` and `alink`, and what `attr()` has read;
    /// and what the arguments of `:has()` ask.
    fn give_names<'gc>(&mut self, cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) {
        self.names_stale = false;
        let mut given = self.ua.names.clone();
        let author = self
            .author
            .iter()
            .flat_map(|author| author.indexes.iter().map(|entry| &*entry.index));
        for index in author.chain(self.shadow.all_indexes()) {
            let names = &index.names;
            given.attributes.extend(names.attributes.iter().copied());
            given.classes.extend(names.classes.iter().copied());
            given.ids.extend(names.ids.iter().cloned());
            given.states |= names.states;
        }
        // Whose tree each sheet's `:has()`s look at: the UA's rules match
        // in every one, and a host may be in another's shadow tree.
        given.has.extend(&self.ua.has);
        given.shadow_has.extend(&self.ua.has);
        for entry in self.author.iter().flat_map(|author| &author.indexes) {
            given.has.extend(&entry.index.has);
        }
        for index in self.shadow.all_indexes() {
            given.shadow_has.extend(&index.has);
            given.has.extend(&index.host_has);
            given.shadow_has.extend(&index.host_has);
        }
        given.attributes.extend(hints::attribute_names());
        given
            .attributes
            .extend(style_resolver::svg_hint_attribute_names().map(names::intern));
        given.attributes.extend([
            names::local::STYLE,
            names::local::LANG,
            names::local::DIR,
            names::local::LINK,
            names::local::ALINK,
            names::local::INERT,
        ]);
        given.attributes.extend(self.attr_names.iter().copied());
        cx.set_style_names(document, given);
    }

    /// Collects `document`'s `<style>` and `<link>` sheets again (the
    /// DOM's, made when first asked for), in tree order: what styles again
    /// that they differ from the last collected, the rules of those that
    /// came and went (or everything, if the environment their media queries
    /// see changed or those kept are in another order).
    fn collect_sheets<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        font_lookup: Option<&dyn FontMetricsLookup>,
    ) -> SheetsChange {
        self.sheets_version = self.sheets_version.wrapping_add(1);
        self.testing.collected_tree_scopes = self.testing.collected_tree_scopes.wrapping_add(1);
        let mut owners = Vec::new();
        let mut walk = std::iter::successors(cx.first_child(document), |node| {
            next_in_tree_order(cx, *node, document)
        });
        for node in &mut walk {
            if cx.owns_sheet(node) {
                owners.push(node);
            }
        }
        let old = self.author.take();
        let mut sheets = Vec::with_capacity(owners.len());
        for owner in owners {
            if !sheets::of_preferred_set(cx, owner, &mut self.preferred) {
                continue;
            }
            let Some(sheet) = cx.owner_sheet(owner) else {
                continue;
            };
            sheets.push(Sheet::of_owner(cx, owner, sheet));
        }
        sheets.extend(Sheet::adopted(cx, document));
        let initial_font = if sheets.iter().any(Sheet::uses_font_metric_media) {
            self.ensure_initial_root_font(font_lookup)
        } else {
            self.initial_root_font
                .unwrap_or(RootFontMetrics::INITIAL_FALLBACK)
        };
        let environment = media_environment(self.viewport, self.device_pixel_ratio, initial_font);
        let same = old.as_ref().is_some_and(|old| {
            old.sheets.len() == sheets.len()
                && old.sheets.iter().zip(&sheets).all(|(a, b)| {
                    Arc::ptr_eq(&a.contents, &b.contents)
                        && Arc::ptr_eq(&a.media, &b.media)
                        && a.disabled == b.disabled
                        && a.implicit_scope_root == b.implicit_scope_root
                })
                && !old.media_changed(&environment)
        });
        if same {
            let mut old = old;
            // The same sheets, which may be other objects now.
            if let Some(old) = &mut old {
                for (kept, now) in old.sheets.iter_mut().zip(&sheets) {
                    kept.id = now.id;
                }
            }
            self.author = old;
            return SheetsChange::Unchanged;
        }
        // What the old sheets' rules gave isn't asked for again: let go of
        // them.
        self.matched_properties.clear();
        let groups = self.group_sheets(&sheets, old.as_ref(), &environment);
        let mut raw_indexes = Vec::new();
        let mut features = rule_index::Features::default();
        let mut first = 0usize;
        for group in &groups {
            let Some(index) = group.index.as_ref() else {
                continue;
            };
            features.add_flags(&index.features);
            let implicit_roots = index.set.has_implicit_scope().then(|| {
                Arc::from(
                    sheets[group.sheets.clone()]
                        .iter()
                        .map(|sheet| sheet.implicit_scope_root)
                        .collect::<Vec<_>>(),
                )
            });
            raw_indexes.push((index.clone(), first, implicit_roots));
            first = first.saturating_add(index.set.rules().len());
        }
        let layers =
            CascadeLayerMap::build(raw_indexes.iter().map(|(index, _, _)| index.set.layers()));
        let indexes: Vec<ScopedIndex> = raw_indexes
            .into_iter()
            .enumerate()
            .map(|(pos, (index, first, implicit_roots))| ScopedIndex {
                index,
                first,
                layer_map: layers.map_for(pos),
                implicit_roots,
            })
            .collect();
        let layers_changed = old.as_ref().is_some_and(|old| old.layers != layers);
        let change = if layers_changed {
            SheetsChange::Everything
        } else {
            match &old {
                Some(old) if !old.media_changed(&environment) => {
                    match sheets_change(&old.sheets, &sheets, &environment) {
                        SheetsChange::Rules(rules) => {
                            SheetsChange::Rules(rules.with_gone(&old.indexes, &indexes))
                        }
                        change => change,
                    }
                }
                _ => SheetsChange::Everything,
            }
        };
        self.author = Some(AuthorSheets {
            sheets,
            groups,
            indexes,
            layers,
            features,
        });
        change
    }

    /// `sheets` in runs (`SheetGroup`): each large one alone, its index the
    /// old one of its contents if its media came out the same; the small
    /// ones between them together, with the index of the same run of
    /// `old`'s if their media come out the same, or a new one.
    fn group_sheets(
        &mut self,
        sheets: &[Sheet],
        old: Option<&AuthorSheets>,
        environment: &MediaEnvironment,
    ) -> Vec<SheetGroup> {
        let large = |sheet: &Sheet| is_large_rule_list(sheet.contents.rules(), LARGE_SHEET_RULES);
        let old_groups = old.map_or(&[][..], |old| &old.groups[..]);
        let old_sheets = old.map_or(&[][..], |old| &old.sheets[..]);
        let same = |a: &Sheet, b: &Sheet| {
            Arc::ptr_eq(&a.contents, &b.contents)
                && Arc::ptr_eq(&a.media, &b.media)
                && a.disabled == b.disabled
        };
        let mut groups = Vec::new();
        let mut start = 0;
        while let Some(sheet) = sheets.get(start) {
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "start < sheets.len(), and so is any index found after it"
            )]
            let end = if large(sheet) {
                start + 1
            } else {
                sheets[start..]
                    .iter()
                    .position(large)
                    .map_or(sheets.len(), |found| start + found)
            };
            let run = &sheets[start..end];
            // The old group of the same sheets, if its media came out the
            // same: its index taken again; a large sheet's that applies,
            // the one made for its contents before if theirs did.
            let known = old_groups
                .iter()
                .find(|group| {
                    let had = &old_sheets[group.sheets.clone()];
                    had.len() == run.len()
                        && had.iter().zip(run).all(|(a, b)| same(a, b))
                        && !group.media_changed(old_sheets, environment)
                })
                .map(|group| group.index.clone())
                .or_else(|| {
                    let (_, index) = self
                        .large_indexes
                        .get(&Arc::as_ptr(&sheet.contents).addr())
                        .filter(|_| large(sheet) && sheet.applies(environment))?;
                    (!index.set.did_media_query_results_change(environment))
                        .then(|| Some(index.clone()))
                });
            let index = match known {
                Some(index) => index,
                // A large sheet that doesn't apply has none.
                None if large(sheet) && !sheet.applies(environment) => None,
                None => {
                    let mut set = RuleSet::default();
                    for (at, sheet) in (0u32..).zip(run) {
                        // A sheet's own `media` (its element's), remembered
                        // with the rest for when the environment changes.
                        // Its rules numbered by where it is in the run.
                        if !sheet.disabled && set.match_media(&sheet.media, environment) {
                            set.add_rules(sheet.contents.rules(), environment, at);
                        }
                    }
                    self.testing.document_rules_indexed = self
                        .testing
                        .document_rules_indexed
                        .wrapping_add(set.rules().len());
                    self.testing.document_indexes_made =
                        self.testing.document_indexes_made.wrapping_add(1);
                    let index = PinnedRuleIndex::new(set, self.serial);
                    if large(sheet) {
                        self.large_indexes.insert(
                            Arc::as_ptr(&sheet.contents).addr(),
                            (sheet.contents.clone(), index.clone()),
                        );
                    }
                    Some(index)
                }
            };
            groups.push(SheetGroup {
                sheets: start..end,
                matched: large(sheet).then(|| sheet.applies(environment)),
                index,
            });
            start = end;
        }
        // Those of contents the document has no more let go of.
        self.large_indexes.retain(|key, _| {
            sheets
                .iter()
                .any(|sheet| Arc::as_ptr(&sheet.contents).addr() == *key)
        });
        groups
    }
}

/// What a change of the document's sheets from `old` to `new` styles
/// again: the rules of the sheets that came and went (Blink's
/// `CompareActiveStyleSheets`), those whose media match (the others match
/// nothing either way). Cascaded in another order, the ones kept may give
/// an element another value: everything.
fn sheets_change(old: &[Sheet], new: &[Sheet], environment: &MediaEnvironment) -> SheetsChange {
    let mut taken = vec![false; old.len()];
    let mut kept_order = Vec::new();
    let kept: Vec<bool> = new
        .iter()
        .map(|sheet| {
            let found = (0..old.len()).find(|&at| {
                !taken[at]
                    && Arc::ptr_eq(&old[at].contents, &sheet.contents)
                    && Arc::ptr_eq(&old[at].media, &sheet.media)
                    && old[at].disabled == sheet.disabled
                    && old[at].implicit_scope_root == sheet.implicit_scope_root
            });
            if let Some(at) = found {
                taken[at] = true;
                kept_order.push(at);
            }
            found.is_some()
        })
        .collect();
    if !kept_order.is_sorted() {
        return SheetsChange::Everything;
    }
    fn rules<'a>(
        sheets: &'a [Sheet],
        kept: &[bool],
        environment: &MediaEnvironment,
    ) -> Vec<ScopeSheetRules<'a>> {
        sheets
            .iter()
            .zip(kept)
            .map(|(sheet, &kept)| ScopeSheetRules {
                rules: sheet.applies(environment).then(|| sheet.contents.rules()),
                kept,
                scope_root: sheet.implicit_scope_root,
            })
            .collect()
    }
    changed_rules(
        &rules(old, &taken, environment),
        &rules(new, &kept, environment),
        environment,
    )
    .and_then(|rules| RuleSetInvalidation::of(rules, environment))
    .map_or(SheetsChange::Everything, SheetsChange::Rules)
}

/// The debug build's check of the changes of `document`'s elements the
/// DOM didn't note (`dom::StyleNames` passed over them): none is one
/// a set finds others by (unless the sheets changed since: what the new
/// rules find the change of rules styled again), and each element, still
/// styled, cascades as its style is (with its flat-tree ancestors in the
/// bloom filter, as the walk has them).
#[cfg(debug_assertions)]
fn check_passed_over<'gc>(
    walk: &mut Walk<'_, '_, 'gc>,
    document: NodeRef<'gc>,
    passed_over: Vec<(gfx::NodeId, dom::AttributeChanges)>,
    initial: &Arc<ComputedStyle>,
    sheets_changed: bool,
    token: &mut LocalToken,
) {
    let cx = walk.cx;
    for (id, changes) in passed_over {
        let Some(element) = cx.node_by_id(id) else {
            continue;
        };
        for index in walk.all_indexes().filter(|_| !sheets_changed) {
            let mut invalidated = Invalidated::default();
            index.sets.invalidated(&changes, &mut invalidated);
            assert!(
                !invalidated.subtree
                    && invalidated.below.is_empty()
                    && invalidated.siblings.is_empty()
                    && !invalidated.later
                    && !index.features.touched_by(&changes)
                    && !hints::for_descendants(cx, element, &changes),
                "a change the DOM didn't note styles others again: {changes:?}"
            );
        }
        // Its flat-tree ancestors, the nearest first, if they reach the
        // document (it is shown).
        let mut ancestors = Vec::new();
        let mut at = cx.flat_tree_parent(element);
        let shown = loop {
            match at {
                Some(node) if cx.kind(node) == NodeKind::Document => {
                    break ::elise::Gc::ptr_eq(node, document);
                }
                Some(node) => {
                    ancestors.push(node);
                    at = cx.flat_tree_parent(node);
                }
                None => break false,
            }
        };
        let Some(style) = cx.computed_style(element, token).cloned() else {
            continue;
        };
        if !shown {
            continue;
        }
        let styles: Vec<Arc<ComputedStyle>> = ancestors
            .iter()
            .filter_map(|&ancestor| cx.computed_style(ancestor, token).cloned())
            .collect();
        let parent = styles.first().unwrap_or(initial).clone();
        let layout = styles
            .iter()
            .find(|style| style.display != Display::Contents)
            .unwrap_or(initial)
            .clone();
        if ancestors.iter().any(|&anc| {
            walk.containers
                .get(&cx.node_id(anc))
                .is_some_and(container::ContainerState::is_pending)
        }) {
            continue;
        }
        let saved_containers = walk.active_containers.len();
        for &ancestor in ancestors.iter().rev() {
            walk.bloom.push(cx, ancestor);
            let anc_id = cx.node_id(ancestor);
            if let Some(state) = walk.containers.get(&anc_id) {
                walk.active_containers.push(state.to_active(anc_id));
            }
        }
        walk.verify(
            element,
            Parents {
                element: ancestors.first().map(|&p| cx.node_id(p)),
                style: &parent,
                layout: &layout,
                rendered: true,
                moved: false,
                changed: false,
            },
            &style,
            token,
        );
        walk.active_containers.truncate(saved_containers);
        for _ in &ancestors {
            walk.bloom.pop();
        }
    }
}

/// The debug build's check of a document whose sheets have a `:has()`: each
/// element the walk didn't style again (it is not in `restyled`) cascades as
/// its style is. A change the DOM didn't count (`dom::HasArguments`) is in no
/// other check: nothing was marked.
#[cfg(debug_assertions)]
fn check_not_restyled<'gc>(
    walk: &mut Walk<'_, '_, 'gc>,
    document: NodeRef<'gc>,
    restyled: &rustc_hash::FxHashSet<gfx::NodeId>,
    initial: &Arc<ComputedStyle>,
    token: &mut LocalToken,
) {
    /// An element whose flat tree children are being checked, in the bloom
    /// filter with its ancestors.
    struct Frame<'gc> {
        element: Option<gfx::NodeId>,
        children: std::vec::IntoIter<NodeRef<'gc>>,
        style: Arc<ComputedStyle>,
        layout: Arc<ComputedStyle>,
        /// The containers its ancestors are.
        containers: usize,
    }
    let cx = walk.cx;
    let children = |node| cx.flat_tree_children(node).collect::<Vec<_>>().into_iter();
    let mut stack = vec![Frame {
        element: None,
        children: children(document),
        style: initial.clone(),
        layout: initial.clone(),
        containers: walk.active_containers.len(),
    }];
    while let Some(frame) = stack.last_mut() {
        let Some(child) = frame.children.next() else {
            let frame = stack.pop().expect("the last");
            if frame.element.is_some() {
                walk.bloom.pop();
                walk.active_containers.truncate(frame.containers);
            }
            continue;
        };
        let Some(style) = cx.computed_style(child, token).cloned() else {
            continue;
        };
        let id = cx.node_id(child);
        if !restyled.contains(&id) {
            let parents = Parents {
                element: frame.element,
                style: &frame.style,
                layout: &frame.layout,
                rendered: true,
                moved: false,
                changed: false,
            };
            walk.verify(child, parents, &style, token);
        }
        // What is below one whose size isn't known yet is styled later.
        let container = walk.containers.get(&id);
        if container.is_some_and(container::ContainerState::is_pending) {
            continue;
        }
        let containers = walk.active_containers.len();
        if let Some(state) = container {
            walk.active_containers.push(state.to_active(id));
        }
        walk.bloom.push(cx, child);
        let layout = if style.display == Display::Contents {
            frame.layout.clone()
        } else {
            style.clone()
        };
        stack.push(Frame {
            element: Some(id),
            children: children(child),
            style,
            layout,
            containers,
        });
    }
}

/// The node after `node` in tree order, within `root`'s subtree.
fn next_in_tree_order<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    root: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    if let Some(child) = cx.first_child(node) {
        return Some(child);
    }
    let mut at = node;
    loop {
        if ::elise::Gc::ptr_eq(at, root) {
            return None;
        }
        if let Some(next) = cx.next_sibling(at) {
            return Some(next);
        }
        at = cx.parent(at)?;
    }
}

/// What an element's visit hands its later siblings: whether it came or
/// moved (`positional`), its sibling sets, whether every later sibling is
/// to be styled again (`later`: what the sets don't say), and whether the
/// debug build checks them (`verify_later`).
#[derive(Default)]
struct Visited<'s> {
    positional: bool,
    siblings: Vec<&'s SiblingInvalidation>,
    later: bool,
    verify_later: bool,
}

/// What a walk hands an element down from its ancestors: what it styles
/// again of it whatever its flags (`mode`; from its earlier siblings' too),
/// the descendant sets it is under (`below`), whether the debug build
/// cascades it again to check what the sets passed over (`verify`), and
/// whether it is below a host whose shadow tree's rules changed (`look`:
/// each element looks its features up); for a parent's children, those a
/// change among them styles again by position (`chosen`).
#[derive(Clone, Copy)]
struct Down<'p> {
    mode: Mode,
    below: Option<&'p InvalidationFeatures>,
    verify: bool,
    look: bool,
    chosen: Option<&'p NodeIdHashSet>,
}

impl Down<'_> {
    const CLEAN: Self = Self {
        mode: Mode::Clean,
        below: None,
        verify: false,
        look: false,
        chosen: None,
    };
}

/// Where Pass 2 (restyle) should enter after a `StyleRecalcRoot`-rooted Pass 1.
enum Pass1Scope<'gc> {
    /// Only `root` (and/or its descendants) was invalidated.
    RootOnly,
    /// `root` and following flat-tree siblings up to and including the node
    /// were invalidated (`+` / `~` / positional).
    FromSibling(NodeRef<'gc>),
    /// Earlier siblings under `root`'s element `flat_parent` were invalidated
    /// (e.g. `:nth-last-child(... of S)`), so Pass 2 starts at `flat_parent`.
    Parent(NodeRef<'gc>),
    /// Nodes outside `root`'s `flat_parent` were invalidated (e.g. slotted
    /// siblings across shadow slots, or root directly under `document`).
    Document,
}

/// An element's parent's style, and that of what lays it out (its nearest
/// ancestor that isn't `display: contents`); and what its animations need
/// of its flat-tree ancestors.
#[derive(Clone, Copy)]
struct Parents<'p> {
    /// Flat-tree parent element's `NodeId` (`None` for `:root` or unassigned
    /// light-DOM children), targeted by unnamed pure `style()` queries.
    element: Option<NodeId>,
    style: &'p Arc<ComputedStyle>,
    layout: &'p Arc<ComputedStyle>,
    /// None is `display: none`: else its animations are canceled.
    rendered: bool,
    /// One was removed from its tree since it was styled and is back: its
    /// style is from before (`Cx::removed_since_styled`).
    moved: bool,
    /// The parent's style changed: its children with animations are
    /// styled again (their keyframes may take its values).
    changed: bool,
}

/// An element's style change event as its restyle has it: its style and
/// its pseudo-elements' as of the last one, whether its ancestors are
/// rendered, whether it moved (`Parents`).
struct StyleChangeOf<'o> {
    old: Option<&'o Arc<ComputedStyle>>,
    old_pseudo: Option<&'o PseudoStyles>,
    rendered: bool,
    moved: bool,
}

/// One target's (an element's, or a pseudo-element's of it) style change
/// event: its style as of the last one, whether it is rendered (it and its
/// ancestors not `display: none`, a pseudo-element with a box), whether it
/// moved.
struct TargetChange<'o> {
    pseudo: Option<PseudoId>,
    old: Option<&'o Arc<ComputedStyle>>,
    rendered: bool,
    moved: bool,
}

/// What a walk of a parent's children carries from one to the next: every
/// later sibling styled again (`later`: a `~`, or what the sets don't
/// say), the sibling sets of earlier children's changes with how many more
/// elements each reaches (`None`: all), and whether the debug build checks
/// the later siblings (`verify_later`).
struct Siblings<'s> {
    later: Mode,
    pending: Vec<(&'s SiblingInvalidation, Option<u8>)>,
    verify_later: bool,
}

impl Default for Siblings<'_> {
    fn default() -> Self {
        Self {
            later: Mode::Clean,
            pending: Vec::new(),
            verify_later: false,
        }
    }
}

impl<'s> Siblings<'s> {
    #[inline]
    fn is_empty(&self) -> bool {
        self.later == Mode::Clean && self.pending.is_empty() && !self.verify_later
    }

    /// What the earlier children's changes make of `node`, the next: what
    /// is styled again of it (at least `mode`), and the descendant sets
    /// for its children.
    #[inline]
    fn next<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        node: NodeRef<'gc>,
        mode: Mode,
    ) -> (Mode, Option<InvalidationFeatures>) {
        if self.pending.is_empty() {
            return (mode.max(self.later), None);
        }
        self.next_with_pending(cx, node, mode)
    }

    #[cold]
    #[inline(never)]
    fn next_with_pending<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        node: NodeRef<'gc>,
        mode: Mode,
    ) -> (Mode, Option<InvalidationFeatures>) {
        let mut own = mode.max(self.later);
        let mut below: Option<InvalidationFeatures> = None;
        self.pending.retain_mut(|(set, left)| {
            if *left == Some(0) {
                return false;
            }
            if set.siblings.matches(cx, node) {
                if set.restyle {
                    own = own.max(Mode::Element);
                }
                if !set.descendants.is_empty() {
                    below.get_or_insert_default().add(&set.descendants);
                }
            }
            if let Some(left) = left {
                *left = left.saturating_sub(1);
                return *left > 0;
            }
            true
        });
        (own, below)
    }
}

/// What an element's changes, and what it was handed, style again (the
/// invalidation half of its visit, before its cascade): it (`own`), its
/// subtree, each of its children (`structural`: they match by position,
/// and they changed), the elements below it that have its own descendant
/// sets' features (`below`); what it hands its later siblings (whether it
/// came or `moved`, its sibling sets, `later`); and what the debug build
/// checks below it and after it.
struct Invalidation<'s> {
    own: bool,
    /// It hosts a shadow tree whose rules changed: what is below it looks
    /// its features up.
    hosts_change: bool,
    subtree: bool,
    structural: bool,
    below: InvalidationFeatures,
    moved: bool,
    siblings: Vec<&'s SiblingInvalidation>,
    later: bool,
    verify_below: bool,
    verify_later: bool,
}

/// What a walk styles again of an element, whatever its own flags:
/// nothing, it alone (what it inherits changed, or a sibling's change may
/// change what matches it), it and what the rules that ask an ancestor its
/// place find below it (its place among its siblings changed: the
/// invalidation walk's alone), or it and its subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    Clean,
    Element,
    Place,
    Subtree,
}

/// What a pseudo-element's or the element's matched rules are for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Element,
    Pseudo(PseudoId),
    /// Its `::selection`'s (`cascade_highlight`).
    Selection,
}

/// Which of an index's rules an element matches: those of its own tree,
/// the `:host` ones (of its shadow tree, for a host), the `::slotted()`
/// ones (of a slot's tree, for an element assigned to it), the parts'
/// ones (of its host's tree, for an element of a UA shadow tree with a
/// shadow pseudo id, matched as the host's pseudo-element).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Tree,
    /// Deferred `::marker` pass for elements whose own cascade yielded
    /// `display: list-item`.
    MarkerOnly,
    Host,
    Slotted,
    Part,
}

/// An index an element matches (Blink's `ElementRuleCollector` collects
/// from each `ScopedStyleResolver`): which of its rules, the host of the
/// shadow tree they are for (none for the UA's and the document's), where
/// that tree is in the shadow-including tree order among the element's
/// (css-scoping's "Shadow Trees and the Cascade": its own first, 0, then
/// the trees of the slots it is assigned through, then its own shadow
/// tree), and its first rule's order after the UA's.
#[derive(Clone, Copy)]
struct Source<'s, 'gc> {
    index: &'s RuleIndex,
    which: Which,
    host: Option<NodeRef<'gc>>,
    /// Assigned `<slot>` element in the shadow tree for `Which::Slotted`
    /// (`None` for other `Which` variants), used as the `@scope` evaluation
    /// starting element at 1 hop.
    slot: Option<NodeRef<'gc>>,
    tree_order: u32,
    first: usize,
    layer_map: Option<&'s [u16]>,
    implicit_roots: Option<&'s [ImplicitScopeRoot<NodeId>]>,
    /// The shadow root whose sheets the index is of (none: the document's,
    /// or the UA's), which `StyleEngine::explain` finds a rule's sheet in.
    scope: Option<gfx::NodeId>,
}

/// Where `StyleEngine::explain` matched a rule from: its cascade place
/// (the block's `CascadePriority`'s `tree` and `order`), the index and its
/// number there, and the shadow root whose sheets the index is of.
pub(crate) struct Provenance<'s> {
    tree: u32,
    order: usize,
    index: &'s RuleIndex,
    rule: usize,
    scope: Option<gfx::NodeId>,
}

/// The form control `element` is to its native look (`style_resolver`'s
/// `theme::Control`): an HTML control by its name (an input by its type, a
/// select by whether it is a menu list), or a part of a control's UA shadow
/// tree by its shadow pseudo id.
fn form_control<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
) -> Option<style_resolver::FormControl> {
    use dom::names::local;
    if let Some(id) = cx.shadow_pseudo_id(element) {
        return style_resolver::FormControl::for_part(&id.to_str());
    }
    let name = cx.qualified_name(element)?;
    if name.namespace() != dom::names::HTML_NAMESPACE {
        return None;
    }
    let local = match name.local() {
        local::INPUT => {
            return style_resolver::FormControl::for_element(
                "input",
                cx.input_kind(element)?.keyword(),
                false,
            );
        }
        local::SELECT => {
            return style_resolver::FormControl::for_element(
                "select",
                "",
                cx.select_uses_menu_list(element),
            );
        }
        local::BUTTON => "button",
        local::TEXTAREA => "textarea",
        local::METER => "meter",
        local::PROGRESS => "progress",
        _ => return None,
    };
    style_resolver::FormControl::for_element(local, "", false)
}

/// How `host`, of `style`, looks to its UA shadow tree's parts.
fn host_look<'gc>(cx: &Cx<'_, 'gc>, host: NodeRef<'gc>, style: &ComputedStyle) -> HostLook {
    let native = style.effective_appearance != computed_style::EffectiveAppearance::None;
    let look = HostLook::default().with(HostLook::NATIVE, native);
    if cx.is_img(host) {
        missing_image_look(cx, host, style, look)
    } else {
        look
    }
}

/// How `image`, an `<img>` of `style` without its image, shows that (HTML's
/// "Images"; Blink's `HTMLImageFallbackHelper`): in its size if it has one and
/// has no `alt` (or, in quirks mode, even so), else as its text is; with an
/// icon but where it stands for nothing, or is too small for one.
fn missing_image_look<'gc>(
    cx: &Cx<'_, 'gc>,
    image: NodeRef<'gc>,
    style: &ComputedStyle,
    look: HostLook,
) -> HostLook {
    /// The icon's 16px, and the frame's border and padding on one side
    /// of it (Blink's).
    const ROOM_FOR_ICON: f32 = 18.0;
    use dom::names::local;
    let is_empty = |name| {
        cx.attribute_value_by_id(image, name)
            .is_none_or(|value| value.borrow().is_empty())
    };
    let quirks = cx.quirks_mode(cx.document_of(image)) == dom::QuirksMode::Quirks;
    let sizes = [&style.box_data.width, &style.box_data.height];
    let given = sizes.iter().filter(|size| ***size != Size::Auto).count();
    // One of its sizes gives it both in quirks mode, as a ratio does.
    let one_is_enough = quirks || style.rare.aspect_ratio != AspectRatio::Auto;
    let has_size = given == 2 || (given == 1 && one_is_enough);
    let sized = has_size && (quirks || is_empty(local::ALT));
    let icon = if sized {
        !sizes
            .iter()
            .any(|size| matches!(size, Size::Px(px) if *px < ROOM_FOR_ICON))
    } else {
        cx.image_alt_text(image)
            .map_or(!is_empty(local::SRC), |text| !text.is_empty())
    };
    look.with(HostLook::SIZED_IMAGE, sized)
        .with(HostLook::BROKEN_IMAGE, icon)
}

fn target_index(target: Target) -> usize {
    match target {
        Target::Element => 0,
        Target::Pseudo(PseudoId::Before) => 1,
        Target::Pseudo(PseudoId::After) => 2,
        Target::Pseudo(PseudoId::Marker) => 3,
        Target::Pseudo(PseudoId::Backdrop) => 4,
        Target::Selection => 5,
    }
}

const TARGETS: [Target; 6] = [
    Target::Element,
    Target::Pseudo(PseudoId::Before),
    Target::Pseudo(PseudoId::After),
    Target::Pseudo(PseudoId::Marker),
    Target::Pseudo(PseudoId::Backdrop),
    Target::Selection,
];

/// Computes the per-element `Position::inert` override for `element` given the
/// document's active topmost modal `<dialog>`.
#[inline]
pub(crate) fn inert_override<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    is_root: bool,
    modal: Option<NodeRef<'gc>>,
) -> Option<bool> {
    if !cx.has_seen_inert() && modal.is_none() {
        return None;
    }
    if modal.is_some_and(|m| ::elise::Gc::ptr_eq(m, element)) {
        return Some(cx.has_html_inert_attribute(element));
    }
    if (is_root && modal.is_some()) || cx.has_html_inert_attribute(element) {
        return Some(true);
    }
    None
}

/// One recalc's walk down the tree: what every element's cascade shares.
struct Walk<'s, 'a, 'gc> {
    cx: &'a Cx<'a, 'gc>,
    document: NodeRef<'gc>,
    serial: u32,
    ua: &'s RuleIndex,
    /// The document's indexes, with how many rules come before each and their
    /// cascade layer maps.
    author: &'s [ScopedIndex],
    author_features: Option<&'s rule_index::Features>,
    shadow: &'s ShadowScopes,
    /// What the change of a shadow tree's sheets styles again, by root.
    shadow_changes: &'s rustc_hash::FxHashMap<dom::NodeId, RuleSetInvalidation>,
    /// What finds the elements the document's changed rules may match.
    rules: Option<&'s RuleSetInvalidation>,
    env: Environment,
    font_metrics: Option<&'s dyn FontMetricsLookup>,
    /// Root element's computed style, kept so `rex`/`rcap`/`rch`/`ric`/`rlh`
    /// can lazily resolve `env.root_font` on first use.
    root_style: Option<Arc<ComputedStyle>>,
    quirks: bool,
    is_html_document: bool,
    has_forced_pseudo_classes: bool,
    has_has_selector: bool,
    has_fallback_selectors: bool,
    pool: Option<&'s StylePool>,
    flat_arena: parallel::FlatTreeArena,
    parallel_threshold: usize,
    parallel_walks: usize,
    parallel_elements: usize,
    cache: MatchedPropertiesCache,
    /// Reusable buffer for merging matched multi-selector rules within one
    /// `RuleIndex` (`(target_index, rule, specificity, proximity)`).
    matched_multi: Vec<(u8, u32, u32, u16)>,
    /// Matched rule blocks per target (`TARGETS` order), reused across every
    /// element in this walk so cascading avoids moving `[Blocks; 6]` by value
    /// on the stack.
    matched_rules: [Vec<Block<'s>>; 6],
    bloom: StyleBloom,
    match_caches: MatchCaches<usize>,
    /// The debug build's checks' (`verify`).
    verify_caches: MatchCaches<usize>,
    scope_frame: ScopeFrame<usize>,
    /// Lazily allocated `selectors` caches used only in linear testing mode or
    /// if a selector overflows bytecode compilation.
    fallback_caches: Option<(SelectorCaches, SelectorCaches)>,
    /// Document's initial style (used as `::backdrop`'s layout parent, since
    /// backdrops lay out directly in the initial containing block).
    initial: &'s ComputedStyle,
    /// What `rem`/`r*` are for the root itself during `font-size` and `lh`
    /// during `line-height`: the initial font's metrics.
    initial_root_font: RootFontMetrics,
    /// The attributes `attr()` read of the elements it styled (what the
    /// DOM notes changes of from now on: `StyleEngine::attr_names`).
    attr_names: Vec<dom::NameId>,
    /// The device pixel ratio an `image-set()` picks its image by, and the
    /// images the styles it worked out show (`StyleEngine::take_images`).
    device_pixel_ratio: f32,
    images: Vec<StyledImage>,
    /// What the `url()` of a `background` attribute's hint resolves
    /// against (`StyleEngine::set_url_context`).
    url_context: Option<&'s css::UrlContext>,
    /// `StyleEngine::presentation_attributes`, for the walk.
    presentation: style_resolver::PresentationAttributeCache<dom::NameId>,
    /// `StyleEngine::whole_presentation`, for the walk.
    whole_presentation: hints::WholeElementPresentationCache,
    /// The document timeline's time, whether `document` currently has any
    /// element with active animations (avoids descending into children of
    /// style-changed elements when no element in the document is animated),
    /// and the roots of removed subtrees back in the document the walk came
    /// to (`Cx::forget_removed` once they are styled).
    now: f64,
    has_animated_elements: bool,
    met: Vec<gfx::NodeId>,
    /// `StyleEngine::set_linear_matching_for_testing`'s mode, and the
    /// selectors matched in full (`matched_selectors_for_testing`).
    linear: bool,
    matched: usize,
    fallback_matched: usize,
    /// Whether matching sets the elements' selector flags (what a change of
    /// them restyles): not for `StyleEngine::explain`, which changes
    /// nothing.
    selector_flags: NeedsSelectorFlags,
    /// For `StyleEngine::explain`: each selector the element matched, by its
    /// rule index (`(&RuleIndex, rule_idx)`), its index in the rule's list and
    /// what it matched as (its `target_index`).
    matched_selectors: Option<Vec<(&'s RuleIndex, usize, usize, usize)>>,
    #[cfg(debug_assertions)]
    restyled: Vec<gfx::NodeId>,
    #[cfg(debug_assertions)]
    verify: bool,
    /// Only the viewport's size changed: every element whose style (or a
    /// pseudo-element's) uses viewport units is styled again, the walk
    /// going down everywhere.
    viewport_changed: bool,
    /// A style it made uses viewport units.
    viewport_used: bool,
    /// Resolved font metrics changed: every element whose style (or a
    /// pseudo-element's / keyframe's) uses font-metric or root-font-metric
    /// units is styled again.
    font_metrics_changed: bool,
    /// A style it made uses element-relative font metrics.
    font_metrics_used: bool,
    /// A style it made uses root-relative font metrics.
    root_font_metrics_used: bool,
    /// The elements a change of their tree's rules passed over, with their
    /// shadow root (none: the document's), for the debug build to check
    /// once the walks are done (a sibling's in another slot may mark one
    /// after it was passed).
    #[cfg(debug_assertions)]
    passed_over: Vec<(gfx::NodeId, Option<gfx::NodeId>)>,
    /// Debug build: elements Pass 1 passed over under `verify == true` whose
    /// computed styles Pass 2 cross-checks if they remain un-restyled.
    #[cfg(debug_assertions)]
    verify_nodes: NodeIdHashSet,
    /// Debug build: flat-tree element ancestors leading down to `verify_nodes`
    /// so Pass 2 reaches them without mutating DOM `StyleFlags`.
    #[cfg(debug_assertions)]
    verify_ancestors: NodeIdHashSet,
    /// Active `StyleRecalcRoot` during Pass 1 (`None` during full-document
    /// Pass 1 or Pass 2).
    pass1_root: Option<NodeRef<'gc>>,
    /// Pass 1 marked earlier non-slotted siblings of `pass1_root` (widen Pass 2
    /// to `flat_parent`).
    pass1_earlier_at_root: bool,
    /// Pass 1 marked nodes outside `pass1_root`'s `flat_parent` (slotted
    /// siblings across slots; widen Pass 2 to `document`).
    pass1_marked_outside: bool,
    /// Per-container state borrowed mutably from `StyleEngine`.
    containers: &'s mut rustc_hash::FxHashMap<NodeId, container::ContainerState>,
    /// Flat-tree ancestor query containers currently in scope.
    active_containers: Vec<container::ActiveContainer>,
    /// Optional container entry for the element itself when evaluating its own
    /// pseudo-elements (`explain`, `backdrop_style_for`, `verify`).
    pseudo_self_container: Option<container::ActiveContainer>,
    /// Whether any active stylesheet in this walk contains `@container style(...)`.
    has_style_container_queries: bool,
    /// Whether any active stylesheet in this walk contains `@container style(...)`
    /// with `inherit` or `unset`.
    has_style_inherit_queries: bool,
    /// Single-slot per-parent cache for unnamed pure `style()` queries during
    /// this walk.
    anon_style_cache: container::AnonStyleCache,
    /// Whether `@container` evaluations and `cq*` reads populate container
    /// caches (`false` during read-only `explain`/`backdrop_style_for`/`verify`).
    record_container_cache: bool,
    /// Whether eligible size containers defer subtree restyle to layout.
    allow_defer_containers: bool,
    /// Whether changes in this pass may have affected layout outside the
    /// current container (used with `walk_root_id` to preserve single style
    /// change event under sibling/ancestor layout mutations).
    outside_dirty: bool,
    /// The Pass 2 entry root (`style_recalc_root`) when changes are strictly
    /// confined to that subtree.
    walk_root_id: Option<NodeId>,
    /// Nested eligible size containers newly marked `pending` during this walk.
    newly_pending_containers: Vec<NodeId>,
    /// Merged document custom property registry prior to this style update
    /// (for detecting `@property` `initial-value` changes in transitions).
    before_property_registry: &'s Arc<css::PropertyRegistry>,
    /// Active merged document custom property registry.
    property_registry: &'s Arc<css::PropertyRegistry>,
}

/// Collects active `@property` registrations from one TreeScope's rule indexes
/// in ascending cascade order (cascade layer post-order, then sheet/index
/// order, then declaration order).
fn collect_scoped_properties(
    indexes: &[ScopedIndex],
    out: &mut Vec<Arc<css::PropertyRegistration>>,
) {
    let mut collected: Vec<(u16, usize, usize, Arc<css::PropertyRegistration>)> = Vec::new();
    for (index_pos, entry) in indexes.iter().enumerate() {
        if !entry.index.set.has_properties() {
            continue;
        }
        let map = entry.layer_map.as_deref();
        for (decl_pos, active) in entry.index.set.properties().iter().enumerate() {
            let layer = CascadeLayerMap::map_layer(map, active.local_layer);
            collected.push((
                layer,
                index_pos,
                decl_pos,
                Arc::clone(&active.rule.registration),
            ));
        }
    }
    collected.sort_by_key(|&(layer, index_pos, decl_pos, _)| (layer, index_pos, decl_pos));
    out.extend(collected.into_iter().map(|(_, _, _, reg)| reg));
}

/// Orders connected shadow roots containing `@property` rules in deterministic
/// shadow-including tree order under `document`.
fn order_shadow_roots_in_tree_order<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    targets: &[NodeId],
) -> Vec<NodeId> {
    let mut ordered = Vec::with_capacity(targets.len());
    let mut stack = vec![document];
    while let Some(node) = stack.pop() {
        let mut children = Vec::new();
        let mut child = cx.first_child(node);
        while let Some(c) = child {
            children.push(c);
            child = cx.next_sibling(c);
        }
        for c in children.into_iter().rev() {
            stack.push(c);
        }
        if let Some(root) = cx.shadow_root(node) {
            let id = cx.node_id(root);
            if targets.contains(&id) {
                ordered.push(id);
            }
            stack.push(root);
        }
    }
    ordered
}

impl<'s, 'a, 'gc> Walk<'s, 'a, 'gc> {
    #[inline]
    fn active_property_registry(&self) -> Option<&'s css::PropertyRegistry> {
        (!self.property_registry.is_empty()).then_some(self.property_registry.as_ref())
    }

    #[inline]
    fn registry_changed(&self) -> bool {
        self.before_property_registry.generation() != self.property_registry.generation()
    }
    /// Verifies that all strict flat-tree ancestors of `root` up to `document`
    /// are styled elements with `StyleFlags::CHILD_NEEDS_STYLE_RECALC` only,
    /// returning them nearest-first (`ancestors[0]` is `root`'s `flat_parent`).
    fn recalc_root_ancestors(
        &self,
        document: NodeRef<'gc>,
        root: NodeRef<'gc>,
        token: &LocalToken,
    ) -> Option<smallvec::SmallVec<[NodeRef<'gc>; 16]>> {
        let cx = self.cx;
        let mut ancestors: smallvec::SmallVec<[NodeRef<'gc>; 16]> = smallvec::SmallVec::new();
        let mut at = cx.flat_tree_parent(root);
        let mut reached_document = false;
        while let Some(ancestor) = at {
            if ::elise::Gc::ptr_eq(ancestor, document) {
                reached_document = true;
                break;
            }
            if cx.kind(ancestor) != NodeKind::Element {
                return None;
            }
            if cx.style_flags(ancestor) != StyleFlags::CHILD_NEEDS_STYLE_RECALC {
                return None;
            }
            if let Some(sr) = cx.shadow_root(ancestor)
                && cx.style_flags(sr).contains(StyleFlags::CHILDREN_CHANGED)
            {
                return None;
            }
            if cx.computed_style(ancestor, token).is_none()
                || cx.animations_moved_on(ancestor)
                || cx.removed_since_styled(ancestor)
                || self
                    .containers
                    .get(&cx.node_id(ancestor))
                    .is_some_and(container::ContainerState::is_pending)
            {
                return None;
            }
            ancestors.push(ancestor);
            at = cx.flat_tree_parent(ancestor);
        }
        reached_document.then_some(ancestors)
    }

    /// Pass 1 (invalidation) rooted at `root` (`document`'s `StyleRecalcRoot`):
    /// expands invalidation sets, structural child marks, earlier/slotted
    /// sibling marks, and following sibling propagations, returning the minimal
    /// entry scope for Pass 2.
    fn invalidate_from_root(
        &mut self,
        document: NodeRef<'gc>,
        root: NodeRef<'gc>,
        flat_parent: Option<NodeRef<'gc>>,
    ) -> Pass1Scope<'gc> {
        // Pure animation-tick fast path: `root` has no `StyleFlags` at all,
        // only `animations_moved_on`, so Pass 1 has nothing to expand.
        if self.cx.style_flags(root).is_clean() {
            return Pass1Scope::RootOnly;
        }
        self.pass1_root = Some(root);
        self.pass1_earlier_at_root = false;
        self.pass1_marked_outside = false;
        let visited = self.invalidate_element(root, Down::CLEAN, None);
        let mut siblings = Siblings::default();
        self.record_visited_siblings(visited, &mut siblings);
        let last_sibling = if !siblings.is_empty() {
            let parent = flat_parent.unwrap_or(document);
            self.invalidate_siblings_after(parent, root, &mut siblings)
        } else {
            None
        };
        let marked_outside = self.pass1_marked_outside;
        let earlier_at_root = self.pass1_earlier_at_root;
        self.pass1_root = None;
        self.pass1_earlier_at_root = false;
        self.pass1_marked_outside = false;
        if marked_outside {
            Pass1Scope::Document
        } else if earlier_at_root {
            match flat_parent {
                Some(parent) => Pass1Scope::Parent(parent),
                None => Pass1Scope::Document,
            }
        } else if let Some(last) = last_sibling {
            Pass1Scope::FromSibling(last)
        } else {
            Pass1Scope::RootOnly
        }
    }

    /// Pass 1 sibling propagation after `root` under `flat_parent`, returning
    /// the furthest following element sibling marked for Pass 2 (or debug
    /// verification).
    #[cold]
    #[inline(never)]
    fn invalidate_siblings_after(
        &mut self,
        flat_parent: NodeRef<'gc>,
        root: NodeRef<'gc>,
        siblings: &mut Siblings<'s>,
    ) -> Option<NodeRef<'gc>> {
        let cx = self.cx;
        let mut last_marked: Option<NodeRef<'gc>> = None;
        let mut visit_one = |walk: &mut Self, node: NodeRef<'gc>, siblings: &mut Siblings<'s>| {
            let (mode, siblings_below) = siblings.next(cx, node, Mode::Clean);
            let visited = walk.invalidate_element(
                node,
                Down {
                    mode,
                    below: None,
                    verify: siblings.verify_later,
                    look: false,
                    chosen: None,
                },
                siblings_below,
            );
            walk.record_visited_siblings(visited, siblings);
            let node_flags = cx.style_flags(node);
            if node_flags.intersects(
                StyleFlags::LOCAL_STYLE_RECALC
                    | StyleFlags::NEEDS_STYLE_RECALC
                    | StyleFlags::CHILD_NEEDS_STYLE_RECALC,
            ) || walk.has_debug_verify(node)
                || walk.has_debug_verify_ancestor(node)
            {
                last_marked = Some(node);
            }
        };
        if !cx.is_slot(flat_parent) {
            let mut next = cx.next_sibling(root);
            while let Some(node) = next {
                next = cx.next_sibling(node);
                if cx.kind(node) != NodeKind::Element {
                    continue;
                }
                visit_one(self, node, siblings);
                if siblings.is_empty() {
                    break;
                }
            }
            return last_marked;
        }
        let mut past_root = false;
        for node in cx.flat_tree_children(flat_parent) {
            if !past_root {
                past_root = ::elise::Gc::ptr_eq(node, root);
                continue;
            }
            if cx.kind(node) != NodeKind::Element {
                continue;
            }
            visit_one(self, node, siblings);
            if siblings.is_empty() {
                break;
            }
        }
        last_marked
    }

    /// Pass 1 (invalidation) over `parent`'s children.
    fn invalidate_children(&mut self, parent: NodeRef<'gc>, down: Down<'_>) {
        let frame = self.build_invalidate_frame(
            parent,
            down.mode,
            match down.below {
                Some(below) => InvalidateBelow::Borrowed(below),
                None => InvalidateBelow::None,
            },
            down.verify,
            down.look,
            down.chosen.cloned(),
        );
        self.drain_invalidate_stack(frame);
    }

    fn build_invalidate_frame<'b>(
        &mut self,
        parent: NodeRef<'gc>,
        mode: Mode,
        below: InvalidateBelow<'b>,
        verify: bool,
        look: bool,
        chosen: Option<NodeIdHashSet>,
    ) -> InvalidateFrame<'s, 'b, 'gc> {
        let cx = self.cx;
        if !cx.is_shadow_host(parent) && !cx.is_slot(parent) {
            InvalidateFrame {
                mode,
                below,
                verify,
                look,
                chosen,
                siblings: Siblings::default(),
                children: InvalidateChildren::Direct {
                    next: cx.first_child(parent),
                },
            }
        } else {
            self.build_invalidate_frame_flat(parent, mode, below, verify, look, chosen)
        }
    }

    #[cold]
    fn build_invalidate_frame_flat<'b>(
        &mut self,
        parent: NodeRef<'gc>,
        mode: Mode,
        below: InvalidateBelow<'b>,
        verify: bool,
        look: bool,
        chosen: Option<NodeIdHashSet>,
    ) -> InvalidateFrame<'s, 'b, 'gc> {
        let cx = self.cx;
        let is_host = cx.is_shadow_host(parent);
        let unassigned = is_host
            .then(|| std::iter::successors(cx.first_child(parent), |&node| cx.next_sibling(node)))
            .into_iter()
            .flatten()
            .filter(|&node| cx.assigned_slot(node).is_none())
            .map(|node| (node, true));
        let root_chosen = is_host
            .then(|| cx.shadow_root(parent))
            .flatten()
            .filter(|&root| cx.style_flags(root).contains(StyleFlags::CHILDREN_CHANGED))
            .map(|root| {
                let chosen = self.children_to_restyle(root);
                cx.clear_style_flags(root);
                chosen
            });
        let children: Vec<(NodeRef<'gc>, bool)> = cx
            .flat_tree_children(parent)
            .map(|node| (node, false))
            .chain(unassigned)
            .collect();
        InvalidateFrame {
            mode,
            below,
            verify,
            look,
            chosen,
            siblings: Siblings::default(),
            children: InvalidateChildren::Flat {
                children,
                pos: 0,
                in_flat_tree: true,
                root_chosen,
            },
        }
    }

    /// Pass 1 (invalidation) visit of `element` and its subtree: expands
    /// attribute/child/rule changes into `LOCAL_STYLE_RECALC` or
    /// `NEEDS_STYLE_RECALC` marks on the DOM, clears invalidation-input flags,
    /// and descends iteratively so deep trees cannot overflow the call stack.
    fn invalidate_element(
        &mut self,
        element: NodeRef<'gc>,
        down: Down<'_>,
        siblings_below: Option<InvalidationFeatures>,
    ) -> Visited<'s> {
        let down_below_ref = match down.below {
            Some(below) => InvalidateBelow::Borrowed(below),
            None => InvalidateBelow::None,
        };
        let (visited, child_frame) = self.invalidate_single_element(
            element,
            down.mode,
            down.below,
            down_below_ref,
            down.verify,
            down.look,
            siblings_below,
        );
        if let Some(frame) = child_frame {
            self.drain_invalidate_stack(frame);
        }
        visited
    }

    fn drain_invalidate_stack<'b>(&mut self, first: InvalidateFrame<'s, 'b, 'gc>) {
        let mut stack: smallvec::SmallVec<[InvalidateFrame<'s, 'b, 'gc>; 32]> =
            smallvec::smallvec![first];
        while let Some(parent_idx) = stack.len().checked_sub(1) {
            let next_item = {
                let cx = self.cx;
                let frame = &mut stack[parent_idx];
                match &mut frame.children {
                    InvalidateChildren::Direct { next } => {
                        let mut found = None;
                        while let Some(cand) = *next {
                            *next = cx.next_sibling(cand);
                            if cx.kind(cand) != NodeKind::Element {
                                cx.clear_style_flags(cand);
                                continue;
                            }
                            found = Some(cand);
                            break;
                        }
                        found.map(|node| {
                            let mode = if frame
                                .chosen
                                .as_ref()
                                .is_some_and(|chosen| chosen.contains(&cx.node_id(node)))
                            {
                                frame.mode.max(Mode::Place)
                            } else {
                                frame.mode
                            };
                            let (mode, siblings_below) = frame.siblings.next(cx, node, mode);
                            let verify = frame.verify || frame.siblings.verify_later;
                            (node, mode, verify, frame.look, siblings_below)
                        })
                    }
                    InvalidateChildren::Flat {
                        children,
                        pos,
                        in_flat_tree,
                        root_chosen,
                    } => {
                        let mut found = None;
                        while *pos < children.len() {
                            let (cand, assigned_to_none) = children[*pos];
                            *pos = pos.saturating_add(1);
                            if assigned_to_none && *in_flat_tree {
                                *in_flat_tree = false;
                                frame.siblings = Siblings::default();
                            }
                            if cx.kind(cand) != NodeKind::Element {
                                cx.clear_style_flags(cand);
                                continue;
                            }
                            found = Some((cand, assigned_to_none));
                            break;
                        }
                        found.map(|(node, assigned_to_none)| {
                            let chosen = frame
                                .chosen
                                .as_ref()
                                .is_some_and(|chosen| chosen.contains(&cx.node_id(node)));
                            let by_root = !assigned_to_none
                                && root_chosen.as_ref().is_some_and(|chosen| {
                                    chosen
                                        .as_ref()
                                        .is_none_or(|chosen| chosen.contains(&cx.node_id(node)))
                                });
                            let mode = if chosen || by_root {
                                frame.mode.max(Mode::Place)
                            } else {
                                frame.mode
                            };
                            let (mode, siblings_below) = frame.siblings.next(cx, node, mode);
                            let verify = frame.verify || frame.siblings.verify_later;
                            (node, mode, verify, frame.look, siblings_below)
                        })
                    }
                }
            };
            let Some((node, mode, verify, look, siblings_below)) = next_item else {
                stack.pop();
                continue;
            };
            let down_below_ref = match &stack[parent_idx].below {
                InvalidateBelow::None => InvalidateBelow::None,
                InvalidateBelow::Borrowed(r) => InvalidateBelow::Borrowed(r),
                InvalidateBelow::Inherited(owner) => InvalidateBelow::Inherited(*owner),
                InvalidateBelow::Owned(_) => InvalidateBelow::Inherited(parent_idx),
            };
            let down_below: Option<&InvalidationFeatures> = match &stack[parent_idx].below {
                InvalidateBelow::None => None,
                InvalidateBelow::Borrowed(r) => Some(*r),
                InvalidateBelow::Inherited(owner) => match &stack[*owner].below {
                    InvalidateBelow::Owned(f) => Some(f),
                    _ => unreachable!("Inherited always points to an Owned frame"),
                },
                InvalidateBelow::Owned(f) => Some(f),
            };
            let (visited, child_frame) = self.invalidate_single_element(
                node,
                mode,
                down_below,
                down_below_ref,
                verify,
                look,
                siblings_below,
            );
            self.record_visited_siblings(visited, &mut stack[parent_idx].siblings);
            if let Some(frame) = child_frame {
                stack.push(frame);
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "single-element Pass 1 step receives resolved down/sibling invalidation inputs"
    )]
    fn invalidate_single_element<'b>(
        &mut self,
        element: NodeRef<'gc>,
        down_mode: Mode,
        down_below: Option<&InvalidationFeatures>,
        down_below_ref: InvalidateBelow<'b>,
        down_verify: bool,
        down_look: bool,
        siblings_below: Option<InvalidationFeatures>,
    ) -> (Visited<'s>, Option<InvalidateFrame<'s, 'b, 'gc>>) {
        let flags = self.cx.style_flags(element);
        if flags.is_clean()
            && down_mode == Mode::Clean
            && down_below.is_none()
            && siblings_below.is_none()
            && !down_verify
            && !down_look
            && self.rules.is_none()
            && self.shadow_changes.is_empty()
        {
            return (Visited::default(), None);
        }
        let down = Down {
            mode: down_mode,
            below: down_below,
            verify: down_verify,
            look: down_look,
            chosen: None,
        };
        let invalidation = self.invalidate(element, flags, down);
        let own = invalidation.own;
        let subtree = invalidation.subtree;
        if subtree {
            if !flags.contains(StyleFlags::NEEDS_STYLE_RECALC) {
                self.cx.mark_style_recalc_subtree(element);
            }
        } else if own
            && !flags.contains(StyleFlags::LOCAL_STYLE_RECALC)
            && !flags.contains(StyleFlags::NEEDS_STYLE_RECALC)
        {
            self.cx.mark_style_recalc_local(element);
        }
        #[cfg(debug_assertions)]
        if down_verify && !own {
            self.record_debug_verify(element);
        }
        // Compute `children_to_restyle` while children still hold their
        // `FOLLOWS_CHANGE` / `PRECEDES_CHANGE` / `NEEDS_STYLE_RECALC` flags.
        let mut chosen = if invalidation.structural && !subtree {
            self.children_to_restyle(element)
        } else {
            None
        };
        if invalidation.structural && !subtree && self.cx.shadow_root(element).is_some() {
            let cx = self.cx;
            let mut at = cx.first_child(element);
            while let Some(child) = at {
                if cx.kind(child) == NodeKind::Element
                    && chosen
                        .as_ref()
                        .is_none_or(|chosen| chosen.contains(&cx.node_id(child)))
                {
                    cx.mark_style_recalc_subtree(child);
                }
                at = cx.next_sibling(child);
            }
            chosen = Some(NodeIdHashSet::default());
        }
        self.cx.clear_invalidation_flags(element);

        let below_mode = if subtree {
            Mode::Subtree
        } else if invalidation.structural && chosen.is_none() {
            Mode::Place
        } else if own
            && self.cx.is_slot(element)
            && self
                .element_indexes(element)
                .any(|index| !index.slotted.is_empty())
        {
            // A `<slot>` invalidated in a shadow tree that has `::slotted()`
            // rules (e.g. `.x ~ slot::slotted(span)`) can change what
            // `::slotted()` matches on its directly assigned elements even if
            // `<slot>`'s own computed style is unchanged.
            Mode::Element
        } else {
            Mode::Clean
        };
        let has_own_below = !invalidation.below.is_empty();
        let has_children_below = down_below.is_some() || siblings_below.is_some() || has_own_below;
        let verify_children = down_verify || invalidation.verify_below;
        let look = down_look || invalidation.hosts_change;
        let descend = if subtree {
            // Every descendant will already be restyled in Pass 2 (`Mode::Subtree`),
            // so Pass 1 only descends when a descendant carries its own dirty
            // flags (which could emit cross-slot sibling marks) or a shadow root
            // has pending `CHILDREN_CHANGED`.
            flags.contains(StyleFlags::CHILD_NEEDS_STYLE_RECALC)
                || (self.cx.is_shadow_host(element)
                    && self.cx.shadow_root(element).is_some_and(|sr| {
                        self.cx
                            .style_flags(sr)
                            .contains(StyleFlags::CHILDREN_CHANGED)
                    }))
        } else {
            below_mode != Mode::Clean
                || chosen.as_ref().is_some_and(|c| !c.is_empty())
                || flags.contains(StyleFlags::CHILD_NEEDS_STYLE_RECALC)
                || has_children_below
                || verify_children
                || self.rules.is_some()
                || look
        };
        let visited = Visited {
            positional: own && invalidation.moved,
            siblings: invalidation.siblings,
            later: invalidation.later,
            verify_later: invalidation.verify_later,
        };
        if !descend {
            return (visited, None);
        }
        if !self.cx.is_shadow_host(element) && !self.cx.is_slot(element) {
            match self.cx.first_child(element) {
                None => return (visited, None),
                Some(first)
                    if self.cx.kind(first) != NodeKind::Element
                        && self.cx.next_sibling(first).is_none() =>
                {
                    self.cx.clear_style_flags(first);
                    return (visited, None);
                }
                Some(_) => {}
            }
        }
        let own_below = has_own_below.then_some(invalidation.below);
        let children_below = match (down_below, siblings_below, own_below) {
            (None, None, None) => InvalidateBelow::None,
            (Some(_), None, None) => down_below_ref,
            (None, Some(one), None) | (None, None, Some(one)) => InvalidateBelow::Owned(one),
            (d, s, o) => {
                let mut all = InvalidationFeatures::default();
                if let Some(d) = d {
                    all.add(d);
                }
                if let Some(s) = &s {
                    all.add(s);
                }
                if let Some(o) = &o {
                    all.add(o);
                }
                InvalidateBelow::Owned(all)
            }
        };
        let frame = self.build_invalidate_frame(
            element,
            below_mode,
            children_below,
            verify_children,
            look,
            chosen,
        );
        (visited, Some(frame))
    }

    #[cfg(debug_assertions)]
    fn record_debug_verify(&mut self, element: NodeRef<'gc>) {
        let cx = self.cx;
        self.verify_nodes.insert(cx.node_id(element));
        let mut at = cx.style_parent(element);
        while let Some(ancestor) = at {
            if cx.kind(ancestor) == NodeKind::Document {
                break;
            }
            if !self.verify_ancestors.insert(cx.node_id(ancestor)) {
                break;
            }
            at = cx.style_parent(ancestor);
        }
    }

    #[inline]
    fn has_debug_verify(&self, element: NodeRef<'gc>) -> bool {
        #[cfg(debug_assertions)]
        {
            !self.verify_nodes.is_empty() && self.verify_nodes.contains(&self.cx.node_id(element))
        }
        #[cfg(not(debug_assertions))]
        {
            let _ = element;
            false
        }
    }

    #[inline]
    fn has_debug_verify_ancestor(&self, element: NodeRef<'gc>) -> bool {
        #[cfg(debug_assertions)]
        {
            !self.verify_ancestors.is_empty()
                && self.verify_ancestors.contains(&self.cx.node_id(element))
        }
        #[cfg(not(debug_assertions))]
        {
            let _ = element;
            false
        }
    }

    /// Pass 2 (pure restyle) rooted directly at `root` using its pre-verified
    /// `ancestors` (nearest-first). When `last_sibling` is `Some`, also visits
    /// following flat-tree element siblings of `root` up to and including
    /// `last_sibling`.
    fn restyle_from_root(
        &mut self,
        document: NodeRef<'gc>,
        root: NodeRef<'gc>,
        ancestors: &[NodeRef<'gc>],
        last_sibling: Option<NodeRef<'gc>>,
        initial: &Arc<ComputedStyle>,
        token: &mut LocalToken,
    ) {
        let cx = self.cx;
        let mut rendered = true;
        let mut layout_node: Option<NodeRef<'gc>> = None;
        let saved_containers = self.active_containers.len();
        for &ancestor in ancestors.iter().rev() {
            let ancestor_style = cx
                .computed_style(ancestor, token)
                .expect("verified styled ancestor");
            rendered &= ancestor_style.display != Display::None;
            if ancestor_style.display != Display::Contents {
                layout_node = Some(ancestor);
            }
            self.bloom.push(cx, ancestor);
            let anc_id = cx.node_id(ancestor);
            if let Some(state) = self.containers.get(&anc_id) {
                self.active_containers.push(state.to_active(anc_id));
            }
            cx.clear_style_flags(ancestor);
        }
        let parent_style = ancestors
            .first()
            .and_then(|&parent| cx.computed_style(parent, token).cloned())
            .unwrap_or_else(|| initial.clone());
        let layout_style = match layout_node {
            Some(node)
                if ancestors
                    .first()
                    .is_some_and(|&p| ::elise::Gc::ptr_eq(p, node)) =>
            {
                parent_style.clone()
            }
            Some(node) => cx
                .computed_style(node, token)
                .expect("verified styled ancestor")
                .clone(),
            None => initial.clone(),
        };
        let parents = Parents {
            element: ancestors.first().map(|&p| cx.node_id(p)),
            style: &parent_style,
            layout: &layout_style,
            rendered,
            moved: false,
            changed: false,
        };
        self.restyle_element(root, parents, Mode::Clean, true, token);
        if let Some(last) = last_sibling {
            let flat_parent = ancestors.first().copied().unwrap_or(document);
            self.restyle_siblings_through(flat_parent, root, last, parents, token);
        }
        self.active_containers.truncate(saved_containers);
        for _ in 0..ancestors.len() {
            self.bloom.pop();
        }
    }

    #[cold]
    #[inline(never)]
    fn restyle_siblings_through(
        &mut self,
        flat_parent: NodeRef<'gc>,
        root: NodeRef<'gc>,
        last: NodeRef<'gc>,
        parents: Parents<'_>,
        token: &mut LocalToken,
    ) {
        let cx = self.cx;
        if !cx.is_slot(flat_parent) {
            let mut next = cx.next_sibling(root);
            while let Some(node) = next {
                next = cx.next_sibling(node);
                if cx.kind(node) != NodeKind::Element {
                    continue;
                }
                self.restyle_element(node, parents, Mode::Clean, false, token);
                if ::elise::Gc::ptr_eq(node, last) {
                    break;
                }
            }
            return;
        }
        let mut past_root = false;
        for node in cx.flat_tree_children(flat_parent) {
            if !past_root {
                past_root = ::elise::Gc::ptr_eq(node, root);
                continue;
            }
            if cx.kind(node) != NodeKind::Element {
                continue;
            }
            self.restyle_element(node, parents, Mode::Clean, false, token);
            if ::elise::Gc::ptr_eq(node, last) {
                break;
            }
        }
    }

    #[inline]
    fn record_visited_siblings(&self, visited: Visited<'s>, siblings: &mut Siblings<'s>) {
        if visited.later
            || (visited.positional && self.features().any(|features| features.later_siblings))
        {
            siblings.later = siblings.later.max(Mode::Place);
        }
        if !visited.siblings.is_empty() {
            siblings
                .pending
                .extend(visited.siblings.into_iter().map(|set| (set, set.reach)));
        }
        siblings.verify_later |= visited.verify_later;
    }

    /// Pass 2 (pure restyle) over `parent`'s children.
    fn restyle_children(
        &mut self,
        parent: NodeRef<'gc>,
        parents: Parents<'_>,
        mode: Mode,
        may_parallelize: bool,
        token: &mut LocalToken,
    ) {
        let owned = RestyleOwnedParents {
            element_id: parents.element,
            style: parents.style.clone(),
            layout: parents.layout.clone(),
            rendered: parents.rendered,
            moved: parents.moved,
            changed: parents.changed,
        };
        if let Some(frame) = self.prepare_restyle_children_frame(
            parent,
            owned,
            mode,
            may_parallelize,
            false,
            false,
            token,
        ) {
            self.drain_restyle_stack(frame, token);
        }
    }

    #[inline]
    fn can_parallelize_under(&self, parent: NodeRef<'gc>, moved: bool) -> bool {
        self.pool.is_some_and(|p| p.num_threads() > 1)
            && self.active_containers.is_empty()
            && !self.has_style_container_queries
            && !moved
            && !self.linear
            && !self.has_has_selector
            && !self.has_fallback_selectors
            && !self.viewport_changed
            && !self.font_metrics_changed
            && !self.has_forced_pseudo_classes
            && !self.has_debug_verify_ancestor(parent)
            && self.cx.kind(parent) == NodeKind::Element
            && self.cx.containing_shadow_root(parent).is_none()
            && self.cx.outermost_use(parent).is_none()
    }

    /// Prepares a Pass 2 child-iteration frame for `parent`, dispatching large
    /// light-DOM subtrees to `StylePool` via on-demand `FlatTree` when enabled
    /// and above threshold. Pops `bloom` / `active_containers` if the parallel
    /// path completes the subtree without needing a sequential frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "prepares an iterative restyle stack frame and tracks bloom/container cleanup flags"
    )]
    fn prepare_restyle_children_frame(
        &mut self,
        parent: NodeRef<'gc>,
        parents: RestyleOwnedParents,
        mode: Mode,
        may_parallelize: bool,
        pushed_bloom: bool,
        pushed_container: bool,
        token: &mut LocalToken,
    ) -> Option<RestyleFrame<'gc>> {
        if !self.cx.is_shadow_host(parent) && !self.cx.is_slot(parent) {
            let mut child_may_parallelize = may_parallelize;
            if may_parallelize && self.can_parallelize_under(parent, parents.moved) {
                let probe = parallel::reaches_parallel_threshold(
                    self.cx,
                    parent,
                    mode,
                    self.parallel_threshold,
                );
                if probe.reached {
                    let borrowed = Parents {
                        element: parents.element_id,
                        style: &parents.style,
                        layout: &parents.layout,
                        rendered: parents.rendered,
                        moved: parents.moved,
                        changed: parents.changed,
                    };
                    if self.restyle_children_parallel(parent, borrowed, mode, token) {
                        if pushed_bloom {
                            self.bloom.pop();
                        }
                        if pushed_container {
                            self.active_containers.pop();
                        }
                        return None;
                    }
                    child_may_parallelize = false;
                } else {
                    // Ordinary subtrees below threshold cannot reach it deeper down;
                    // if an animated/removed light-DOM wrapper with children was
                    // skipped, keep probing along the dirty path so its
                    // non-animated subtree can still parallelize.
                    child_may_parallelize = probe.skipped_light_delegate;
                }
            }
            Some(RestyleFrame {
                element_id: parents.element_id,
                style: parents.style,
                layout: parents.layout,
                rendered: parents.rendered,
                moved: parents.moved,
                changed: parents.changed,
                mode,
                children: RestyleChildren::Direct {
                    next: self.cx.first_child(parent),
                    may_parallelize: child_may_parallelize,
                },
                pushed_bloom,
                pushed_container,
            })
        } else {
            Some(self.prepare_restyle_children_frame_flat(
                parent,
                parents,
                mode,
                pushed_bloom,
                pushed_container,
            ))
        }
    }

    #[cold]
    fn prepare_restyle_children_frame_flat(
        &self,
        parent: NodeRef<'gc>,
        parents: RestyleOwnedParents,
        mode: Mode,
        pushed_bloom: bool,
        pushed_container: bool,
    ) -> RestyleFrame<'gc> {
        let cx = self.cx;
        let is_host = cx.is_shadow_host(parent);
        if is_host && let Some(root) = cx.shadow_root(parent) {
            // Also clears `CHILDREN_CHANGED` when Pass 1 was skipped (`force`
            // or newly inserted subtree).
            cx.clear_style_flags(root);
            // A UA one's parts are matched by it (`InternalHostHasNativeLook`
            // and the others).
            cx.set_host_look(root, host_look(cx, parent, &parents.style));
        }
        let unassigned = is_host
            .then(|| std::iter::successors(cx.first_child(parent), |&node| cx.next_sibling(node)))
            .into_iter()
            .flatten()
            .filter(|&node| cx.assigned_slot(node).is_none())
            .map(|node| (node, true));
        let children: Vec<(NodeRef<'gc>, bool)> = cx
            .flat_tree_children(parent)
            .map(|node| (node, false))
            .chain(unassigned)
            .collect();
        RestyleFrame {
            element_id: parents.element_id,
            style: parents.style,
            layout: parents.layout,
            rendered: parents.rendered,
            moved: parents.moved,
            changed: parents.changed,
            mode,
            children: RestyleChildren::Flat { children, pos: 0 },
            pushed_bloom,
            pushed_container,
        }
    }

    fn drain_restyle_stack(&mut self, first: RestyleFrame<'gc>, token: &mut LocalToken) {
        let mut stack: smallvec::SmallVec<[RestyleFrame<'gc>; 32]> = smallvec::smallvec![first];
        while let Some(parent_idx) = stack.len().checked_sub(1) {
            let next_item = {
                let cx = self.cx;
                let frame = &mut stack[parent_idx];
                match &mut frame.children {
                    RestyleChildren::Direct {
                        next,
                        may_parallelize,
                    } => {
                        let mut found = None;
                        while let Some(cand) = *next {
                            *next = cx.next_sibling(cand);
                            if cx.kind(cand) != NodeKind::Element {
                                cx.clear_style_flags(cand);
                                continue;
                            }
                            found = Some((cand, false, *may_parallelize));
                            break;
                        }
                        found
                    }
                    RestyleChildren::Flat { children, pos } => {
                        let mut found = None;
                        while *pos < children.len() {
                            let (cand, assigned_to_none) = children[*pos];
                            *pos = pos.saturating_add(1);
                            if cx.kind(cand) != NodeKind::Element {
                                cx.clear_style_flags(cand);
                                continue;
                            }
                            found = Some((cand, assigned_to_none, false));
                            break;
                        }
                        found
                    }
                }
            };
            let Some((node, assigned_to_none, may_parallelize)) = next_item else {
                let finished = stack.pop().expect("non-empty restyle stack");
                if finished.pushed_bloom {
                    self.bloom.pop();
                }
                if finished.pushed_container {
                    self.active_containers.pop();
                }
                continue;
            };
            let next_frame = {
                let frame = &stack[parent_idx];
                let parents = Parents {
                    element: if assigned_to_none {
                        None
                    } else {
                        frame.element_id
                    },
                    style: &frame.style,
                    layout: &frame.layout,
                    rendered: frame.rendered && !assigned_to_none,
                    moved: frame.moved,
                    changed: frame.changed,
                };
                self.restyle_single_element(node, parents, frame.mode, may_parallelize, token)
            };
            if let Some(child_frame) = next_frame {
                stack.push(child_frame);
            }
        }
    }

    /// On-demand parallel `FlatTree` Pass 2 for `parent`'s light-DOM children:
    /// Phase 1 flattens into the reusable `FlatTreeArena`, Phase 2 runs
    /// DFS-preorder `split_at_mut` matching/hints/cascade on `StylePool` with
    /// lock-free L2 + private L1 caches, and Phase 3 writes styles, atomic
    /// dependency flags, L1->L2 merges, `content: attr()`, and inline delegates
    /// back in deterministic DFS preorder.
    #[cold]
    fn restyle_children_parallel(
        &mut self,
        parent: NodeRef<'gc>,
        parents: Parents<'_>,
        mode: Mode,
        token: &mut LocalToken,
    ) -> bool {
        let Some(pool) = self.pool else {
            return false;
        };
        let Some(rayon_pool) = pool.get_or_init() else {
            return false;
        };
        let num_threads = pool.num_threads();

        // Pre-build `SvgHintTable` once on the main thread so flattening and
        // workers read it lock-free without touching `names::intern`.
        self.whole_presentation.ensure_svg_table();
        let svg_table = self.whole_presentation.svg_table_ref();

        let mut arena = std::mem::take(&mut self.flat_arena);
        let has_seen_animations = self.cx.has_seen_animations();
        let nodes = parallel::flatten_for_parallel(
            self.cx,
            token,
            self.document,
            parent,
            mode,
            parallel::FlattenConfig {
                ua: self.ua,
                author: self.author,
                svg_table,
                has_seen_animations,
                has_containers: !self.containers.is_empty(),
                moved: parents.moved,
            },
            &mut arena,
        );
        let Some(nodes) = nodes else {
            self.flat_arena = arena;
            return false;
        };

        let work_start = arena.tree.work_start as usize;
        let work_len = arena.tree.work_len();
        if work_len == 0 {
            arena.clear_and_shrink();
            self.flat_arena = arena;
            return true;
        }

        if !self.env.root_font.resolved
            && self.root_font_metrics_used
            && let Some(root_style) = &self.root_style
        {
            self.env.root_font = compute_root_font(root_style, self.font_metrics);
            self.cache.sync_environment(&self.env);
        }
        arena.prepare_scratches(num_threads, &self.env);
        let name_snapshot = names::snapshot();
        let flat_implicit_roots: smallvec::SmallVec<[Option<Vec<ImplicitScopeRoot<u32>>>; 8]> =
            if self
                .author
                .iter()
                .any(|entry| entry.implicit_roots.is_some())
            {
                let id_to_flat: rustc_hash::FxHashMap<NodeId, u32> = nodes
                    .iter()
                    .enumerate()
                    .map(|(i, &node)| {
                        (
                            self.cx.node_id(node),
                            u32::try_from(i).expect("FlatTree under 2^32 nodes"),
                        )
                    })
                    .collect();
                self.author
                    .iter()
                    .map(|entry| {
                        entry.implicit_roots.as_deref().map(|roots| {
                            roots
                                .iter()
                                .map(|&root| match root {
                                    ImplicitScopeRoot::Node(id) => id_to_flat
                                        .get(&id)
                                        .copied()
                                        .map_or(ImplicitScopeRoot::None, ImplicitScopeRoot::Node),
                                    ImplicitScopeRoot::DocumentRoot => {
                                        ImplicitScopeRoot::DocumentRoot
                                    }
                                    ImplicitScopeRoot::None => ImplicitScopeRoot::None,
                                })
                                .collect()
                        })
                    })
                    .collect()
            } else {
                smallvec::smallvec![None; self.author.len()]
            };
        let author_refs: smallvec::SmallVec<[parallel::ParallelAuthorIndex<'_>; 8]> = self
            .author
            .iter()
            .zip(&flat_implicit_roots)
            .map(|(entry, roots)| {
                (
                    &*entry.index,
                    entry.first,
                    entry.layer_map.as_deref(),
                    roots.as_deref(),
                )
            })
            .collect();
        let shared = parallel::ParallelShared {
            ua: self.ua,
            author: &author_refs,
            env: &self.env,
            initial: self.initial,
            is_html_document: self.is_html_document,
            quirks: self.quirks,
            has_seen_animations,
            has_animated_elements: self.has_animated_elements,
            url_context: self.url_context,
            name_snapshot: &name_snapshot,
            svg_table,
            l2_mpc: &self.cache,
            l2_pres: &self.presentation,
            l2_whole: &self.whole_presentation,
            property_registry: self.property_registry.as_ref(),
            registry_changed: self.registry_changed(),
        };

        parallel::run_parallel_style(
            rayon_pool,
            num_threads,
            &shared,
            &mut arena,
            parents.style.clone(),
            parents.layout.clone(),
            parents.rendered,
            parents.changed,
            mode,
        );

        // Phase 3a: write back non-zero atomic selector flags & state deps.
        let cx = self.cx;
        for (i, &node) in nodes.iter().enumerate() {
            let sf = *arena.tree.selector_flags[i].get_mut();
            if sf != 0 {
                cx.add_selector_flags(node, sf);
            }
            let sd = *arena.tree.state_deps[i].get_mut();
            if sd != 0 {
                cx.add_state_dependencies(node, sd);
            }
        }
        let doc_sf = *arena.tree.doc_selector_flags.get_mut();
        if doc_sf != 0 {
            cx.add_selector_flags(self.document, doc_sf);
        }

        // Phase 3b: deterministically merge worker L1 caches back into L2.
        arena.merge_and_reset_scratches(
            num_threads,
            &mut self.cache,
            &mut self.presentation,
            &mut self.whole_presentation,
            &mut self.matched,
        );

        self.parallel_walks = self.parallel_walks.wrapping_add(1);

        // Phase 3c: deterministic DFS-preorder writeback + inline delegates.
        let mut outputs = std::mem::take(&mut arena.outputs);
        let scope_parent_idx = arena.tree.scope_parent_idx;
        #[cfg(debug_assertions)]
        let mut verify_cache = {
            let mut c = MatchedPropertiesCache::default();
            c.sync_environment(&self.env);
            c
        };
        let mut w = 0usize;
        let mut styled_count = 0usize;
        while w < work_len {
            let output = std::mem::replace(&mut outputs[w], parallel::StyleOutput::Skipped);
            let idx_usize = work_start.saturating_add(w);
            let idx = u32::try_from(idx_usize).expect("FlatTree under 2^32");
            let node = nodes[idx_usize];
            match output {
                parallel::StyleOutput::Skipped => {
                    w = w.saturating_add(1);
                }
                parallel::StyleOutput::CleanContainer => {
                    cx.clear_style_flags(node);
                    w = w.saturating_add(1);
                }
                parallel::StyleOutput::Delegate {
                    parent_style,
                    layout_parent,
                    rendered,
                    parent_changed,
                    mode: del_mode,
                } => {
                    let pushed =
                        self.push_flat_ancestors(&arena.tree, &nodes, scope_parent_idx, idx);
                    let parent_elem_id = arena
                        .tree
                        .parent_of(idx)
                        .map(|p| cx.node_id(nodes[p as usize]))
                        .or(parents.element);
                    self.restyle_element(
                        node,
                        Parents {
                            element: parent_elem_id,
                            style: &parent_style,
                            layout: &layout_parent,
                            rendered,
                            moved: parents.moved,
                            changed: parent_changed,
                        },
                        del_mode,
                        false,
                        token,
                    );
                    for _ in 0..pushed {
                        self.bloom.pop();
                    }
                    let size = arena.tree.subtree_size[idx_usize] as usize;
                    w = w.saturating_add(size.max(1));
                }
                parallel::StyleOutput::Styled {
                    mut style,
                    mut pseudo,
                    presentation,
                    out_flags,
                } => {
                    styled_count = styled_count.saturating_add(1);
                    if self.sets_webkit_scrollbars(node, &mut style, token) {
                        cx.set_style_changed(node);
                    }
                    #[cfg(debug_assertions)]
                    self.restyled.push(cx.node_id(node));

                    if out_flags & parallel::OUT_NEEDS_CONTENT_ATTR != 0
                        && let Some(ps) = pseudo.as_deref_mut()
                    {
                        for slot in [
                            &mut ps.before,
                            &mut ps.after,
                            &mut ps.marker,
                            &mut ps.backdrop,
                        ] {
                            if let Some(p_style) = slot.as_mut() {
                                self.resolve_pseudo_content_attr(node, p_style);
                            }
                        }
                    }

                    #[cfg(debug_assertions)]
                    if self.verify {
                        self.verify_parallel_styled(
                            &arena.tree,
                            &nodes,
                            scope_parent_idx,
                            idx,
                            parents,
                            &style,
                            pseudo.as_deref(),
                            &mut verify_cache,
                            token,
                        );
                    }

                    if out_flags & parallel::OUT_STYLE_CHANGED != 0 {
                        cx.set_style_changed(node);
                    }
                    if out_flags & parallel::OUT_VIEWPORT_USED != 0 {
                        self.viewport_used = true;
                    }
                    if out_flags & parallel::OUT_FONT_METRIC_USED != 0 {
                        self.font_metrics_used = true;
                    }
                    if out_flags & parallel::OUT_ROOT_FONT_METRIC_USED != 0 {
                        self.root_font_metrics_used = true;
                    }
                    if out_flags & parallel::OUT_CLEAR_EXPLICIT_INHERITANCE != 0 {
                        cx.clear_child_has_explicit_inheritance(node);
                    }
                    let inline = arena.tree.inline_style[idx_usize].take();
                    let written = cx.element_style_mut(node, token);
                    if written.pseudo != pseudo {
                        written.pseudo = pseudo;
                        cx.set_pseudo_styles_changed(node);
                    }
                    written.inline = inline;
                    written.presentation = presentation;
                    if arena.tree.node_flags[idx_usize] & parallel::NODE_CAN_CACHE_PRESENTATION != 0
                    {
                        cx.set_presentation_valid(node);
                    }
                    if style.explicit_inheritance
                        && let Some(p) = cx.style_parent(node)
                    {
                        cx.set_child_has_explicit_inheritance(p);
                    }
                    written.computed = Some(style.clone());
                    if out_flags & parallel::OUT_RENDERED != 0 {
                        self.note_images(node, &style, written.pseudo.as_deref());
                    }
                    cx.clear_style_flags(node);

                    let delegate_child_mode =
                        if out_flags & parallel::OUT_DELEGATE_CHILDREN_SUBTREE != 0 {
                            Some((Mode::Subtree, out_flags & parallel::OUT_STYLE_CHANGED != 0))
                        } else if out_flags & parallel::OUT_DELEGATE_CHILDREN_ELEMENT != 0 {
                            Some((Mode::Element, out_flags & parallel::OUT_STYLE_CHANGED != 0))
                        } else if out_flags & parallel::OUT_DELEGATE_CHILDREN_ANIMATED != 0 {
                            Some((Mode::Clean, true))
                        } else {
                            None
                        };
                    if let Some((child_mode, style_changed)) = delegate_child_mode {
                        let child_layout = if style.display == Display::Contents {
                            self.flat_layout_parent(
                                &arena.tree,
                                &nodes,
                                scope_parent_idx,
                                idx,
                                parents.layout,
                                token,
                            )
                        } else {
                            style.clone()
                        };
                        let pushed =
                            self.push_flat_ancestors(&arena.tree, &nodes, scope_parent_idx, idx);
                        self.bloom.push(cx, node);
                        self.restyle_children(
                            node,
                            Parents {
                                element: Some(cx.node_id(node)),
                                style: &style,
                                layout: &child_layout,
                                rendered: out_flags & parallel::OUT_RENDERED != 0,
                                moved: parents.moved,
                                changed: style_changed,
                            },
                            child_mode,
                            false,
                            token,
                        );
                        self.bloom.pop();
                        for _ in 0..pushed {
                            self.bloom.pop();
                        }
                    }
                    w = w.saturating_add(1);
                }
            }
        }

        self.parallel_elements = self.parallel_elements.wrapping_add(styled_count);
        arena.outputs = outputs;
        arena.clear_and_shrink();
        self.flat_arena = arena;
        true
    }

    /// Pushes `FlatTree` ancestors strictly between `scope_parent_idx` and
    /// `idx` onto `self.bloom` in outer-to-inner order, returning how many were
    /// pushed.
    fn push_flat_ancestors(
        &mut self,
        tree: &parallel::FlatTree,
        nodes: &[NodeRef<'gc>],
        scope_parent_idx: u32,
        idx: u32,
    ) -> usize {
        let mut chain: smallvec::SmallVec<[u32; 16]> = smallvec::SmallVec::new();
        let mut at = tree.parent_of(idx);
        while let Some(p) = at {
            if p == scope_parent_idx {
                break;
            }
            chain.push(p);
            at = tree.parent_of(p);
        }
        let count = chain.len();
        for &anc_idx in chain.iter().rev() {
            self.bloom.push(self.cx, nodes[anc_idx as usize]);
        }
        count
    }

    /// Finds the nearest non-`display: contents` ancestor style above `idx`
    /// (falling back to `scope_layout_parent` at `scope_parent_idx`).
    fn flat_layout_parent(
        &self,
        tree: &parallel::FlatTree,
        nodes: &[NodeRef<'gc>],
        scope_parent_idx: u32,
        idx: u32,
        scope_layout_parent: &Arc<ComputedStyle>,
        token: &LocalToken,
    ) -> Arc<ComputedStyle> {
        let mut at = tree.parent_of(idx);
        while let Some(p) = at {
            if p == scope_parent_idx {
                break;
            }
            if let Some(style) = self.cx.computed_style(nodes[p as usize], token)
                && style.display != Display::Contents
            {
                return style.clone();
            }
            at = tree.parent_of(p);
        }
        scope_layout_parent.clone()
    }

    fn resolve_pseudo_content_attr(
        &mut self,
        element: NodeRef<'gc>,
        pseudo_style: &mut Arc<ComputedStyle>,
    ) {
        if let Content::Items { items, alt } = &pseudo_style.rare.content
            && items
                .iter()
                .any(|item| matches!(item, ContentItem::Attr { .. }))
        {
            let items = resolve_content_attr_items(self.cx, element, items, &mut self.attr_names);
            let alt = alt.clone();
            Arc::make_mut(pseudo_style).rare_mut().content = Content::Items { items, alt };
        }
    }

    /// Debug-build cross-check verifying that a parallel-styled element's
    /// computed style and pseudo-element styles match single-threaded
    /// `Walk::cascade` bit-for-bit without mutating engine counters, caches,
    /// `attr_names`, or DOM selector/state dependency flags.
    #[cfg(debug_assertions)]
    #[expect(
        clippy::too_many_arguments,
        reason = "debug cross-check compares parallel output against single-threaded cascade"
    )]
    fn verify_parallel_styled(
        &mut self,
        tree: &parallel::FlatTree,
        nodes: &[NodeRef<'gc>],
        scope_parent_idx: u32,
        idx: u32,
        scope_parents: Parents<'_>,
        parallel_style: &Arc<ComputedStyle>,
        parallel_pseudo: Option<&PseudoStyles>,
        verify_cache: &mut MatchedPropertiesCache,
        token: &LocalToken,
    ) {
        let node = nodes[idx as usize];
        let parent_style = match tree.parent_of(idx) {
            Some(p) if p != scope_parent_idx => self
                .cx
                .computed_style(nodes[p as usize], token)
                .expect("parent already written in DFS preorder")
                .clone(),
            _ => scope_parents.style.clone(),
        };
        let layout_parent = self.flat_layout_parent(
            tree,
            nodes,
            scope_parent_idx,
            idx,
            scope_parents.layout,
            token,
        );
        let pushed = self.push_flat_ancestors(tree, nodes, scope_parent_idx, idx);
        let saved_matched = self.matched;
        let saved_fallback = self.fallback_matched;
        let saved_whole_hits = self.whole_presentation.hits;
        let saved_attr_names_len = self.attr_names.len();
        let saved_flags = self.selector_flags;
        self.selector_flags = NeedsSelectorFlags::No;
        // A delegated sibling earlier in Phase 3c may have lazily resolved
        // `self.env.root_font` (switching `resolved: false -> true`). Sync
        // `verify_cache` before swapping it in.
        verify_cache.sync_environment(&self.env);
        std::mem::swap(&mut self.cache, verify_cache);

        let inline = self.cx.inline_style(node);
        let presentation = hints::declarations(
            self.cx,
            node,
            self.url_context,
            &mut self.presentation,
            &mut self.whole_presentation,
        );
        let parent_elem_id = tree
            .parent_of(idx)
            .map(|p| self.cx.node_id(nodes[p as usize]))
            .or(scope_parents.element);
        let (expected_style, expected_pseudo) = self.cascade(
            node,
            Parents {
                element: parent_elem_id,
                style: &parent_style,
                layout: &layout_parent,
                rendered: scope_parents.rendered,
                moved: false,
                changed: false,
            },
            false,
            inline.as_ref(),
            presentation.as_ref(),
            None,
            false,
            None,
            Some(token),
        );

        std::mem::swap(&mut self.cache, verify_cache);
        self.selector_flags = saved_flags;
        self.matched = saved_matched;
        self.fallback_matched = saved_fallback;
        self.whole_presentation.hits = saved_whole_hits;
        self.attr_names.truncate(saved_attr_names_len);
        for _ in 0..pushed {
            self.bloom.pop();
        }

        assert!(
            **parallel_style == *expected_style,
            "parallel FlatTree computed style diverged from single-threaded Walk on node #{}",
            self.cx.node_id(node).get()
        );
        let expected_pseudo_opt =
            (expected_pseudo != PseudoStyles::default()).then_some(expected_pseudo);
        assert!(
            parallel_pseudo == expected_pseudo_opt.as_ref(),
            "parallel FlatTree pseudo styles diverged from single-threaded Walk on node #{}",
            self.cx.node_id(node).get()
        );
    }

    /// Whether a child of `element` in the flat tree (or one assigned to
    /// no slot) took a value that doesn't inherit with `inherit`, as last
    /// styled. Guarded by the per-parent `CHILD_HAS_EXPLICIT_INHERITANCE` bit
    /// so elements without explicit-inherit children skip scanning children.
    fn a_child_inherits_explicitly(&self, element: NodeRef<'gc>, token: &LocalToken) -> bool {
        if !self.cx.child_has_explicit_inheritance(element) {
            debug_assert!(
                !self.scan_child_inherits_explicitly(element, token, true),
                "parent missing CHILD_HAS_EXPLICIT_INHERITANCE bit for styled child"
            );
            return false;
        }
        let found = self.scan_child_inherits_explicitly(element, token, false);
        if !found {
            self.cx.clear_child_has_explicit_inheritance(element);
        }
        found
    }

    fn scan_child_inherits_explicitly(
        &self,
        element: NodeRef<'gc>,
        token: &LocalToken,
        clean_only: bool,
    ) -> bool {
        let cx = self.cx;
        let explicit = |node| {
            (!clean_only
                || !cx
                    .style_flags(node)
                    .contains(StyleFlags::NEEDS_STYLE_RECALC))
                && cx
                    .computed_style(node, token)
                    .is_some_and(|style| style.explicit_inheritance)
        };
        cx.flat_tree_children(element).any(explicit)
            || (cx.is_shadow_host(element)
                && std::iter::successors(cx.first_child(element), |&node| cx.next_sibling(node))
                    .any(|node| cx.assigned_slot(node).is_none() && explicit(node)))
    }

    /// The indexes whose rules `element` matches or may hand a change of on:
    /// the UA's, its tree scope's (the document's, or its shadow tree's
    /// sheets'), and, a host, its shadow tree's (`:host`); with those of
    /// its tree scope's whose rules went in this update, which matched
    /// before it (a `:host` rule that goes finds what it matched by what is
    /// below the host, or styles the whole tree again).
    fn element_indexes(
        &self,
        element: NodeRef<'gc>,
    ) -> impl Iterator<Item = &'s RuleIndex> + use<'s, 'a, 'gc> {
        let cx = self.cx;
        let scope = |root| {
            self.shadow
                .get(cx.node_id(root))
                .map_or(&[][..], |scope| &scope.indexes[..])
        };
        let (own, change) = match cx.containing_shadow_root(element) {
            None => (self.author, self.rules),
            Some(root) => (scope(root), self.shadow_changes.get(&cx.node_id(root))),
        };
        let hosted = cx.shadow_root(element).map_or(&[][..], scope);
        let gone = change.map_or(&[][..], |change| &change.gone[..]);
        std::iter::once(self.ua)
            .chain(own.iter().chain(hosted).map(|entry| &*entry.index))
            .chain(gone.iter().map(|index| &**index))
    }

    /// Every index the walk's rules are in (the debug build's checks).
    #[cfg(debug_assertions)]
    fn all_indexes(&self) -> impl Iterator<Item = &'s RuleIndex> + use<'s, 'a, 'gc> {
        std::iter::once(self.ua)
            .chain(self.author.iter().map(|entry| &*entry.index))
            .chain(self.shadow.all_indexes())
    }

    /// What the UA's, the document's and the shadow trees' selectors ask
    /// of siblings and of what is below an element (the shadow trees', all
    /// of theirs together), and those did that went in this update.
    fn features(&self) -> impl Iterator<Item = &'s rule_index::Features> + use<'s, 'a, 'gc> {
        [
            Some(&self.ua.features),
            self.author_features,
            Some(&self.shadow.features),
        ]
        .into_iter()
        .flatten()
        .chain(
            self.rules
                .into_iter()
                .chain(self.shadow_changes.values())
                .flat_map(|change| &change.gone)
                .map(|index| &index.features),
        )
    }

    /// Pass 2 (pure restyle) visit of `element` and its subtree: consumes
    /// `LOCAL_STYLE_RECALC` and `NEEDS_STYLE_RECALC` marks left by Pass 1 (or
    /// `Mode::Subtree` on `force`), restyles or samples animations, propagates
    /// inherited/layout style changes to children iteratively, and clears
    /// `element`'s style flags.
    fn restyle_element(
        &mut self,
        element: NodeRef<'gc>,
        parents: Parents<'_>,
        mode: Mode,
        may_parallelize: bool,
        token: &mut LocalToken,
    ) {
        if let Some(frame) =
            self.restyle_single_element(element, parents, mode, may_parallelize, token)
        {
            self.drain_restyle_stack(frame, token);
        }
    }

    fn restyle_single_element(
        &mut self,
        element: NodeRef<'gc>,
        parents: Parents<'_>,
        mode: Mode,
        may_parallelize: bool,
        token: &mut LocalToken,
    ) -> Option<RestyleFrame<'gc>> {
        let flags = self.cx.style_flags(element);
        // O(1) clean-sibling fast path: skip untouched siblings without
        // cloning `Arc<ComputedStyle>` or touching `clear_style_flags`.
        if flags.is_clean()
            && mode == Mode::Clean
            && !self.viewport_changed
            && !self.font_metrics_changed
            && !parents.moved
            && (!parents.changed
                || (!self.cx.element_has_animations(element) && !self.has_style_inherit_queries))
            && !self.has_debug_verify(element)
            && !self.has_debug_verify_ancestor(element)
            && let Some(_existing) = self.cx.computed_style(element, token)
            && !self.cx.animations_moved_on(element)
        {
            debug_assert!(
                self.viewport_used || !self.uses_viewport(element, Some(_existing), token),
                "clean element uses viewport units or animations without engine viewport_used"
            );
            debug_assert!(
                (self.font_metrics_used
                    || !self
                        .element_unit_flags(element, Some(_existing), token)
                        .has_font_metric())
                    && (self.root_font_metrics_used
                        || !self
                            .element_unit_flags(element, Some(_existing), token)
                            .has_root_font_metric()),
                "clean element uses font-metric units without engine tracking flags"
            );
            debug_assert!(
                !self.cx.removed_since_styled(element),
                "clean element was removed since last styled"
            );
            debug_assert!(
                self.cx.take_attribute_changes(element).is_none(),
                "clean element must not have pending attribute changes"
            );
            return None;
        }
        let existing = self.cx.computed_style(element, token).cloned();
        // Its animations: moved on since (a frame's time), which their
        // values are sampled for, or, when they need the cascade, styled
        // again; its parent's style changed, which their keyframes may take.
        let moved_on = self.cx.take_animations_moved_on(element);
        let animations_restyle = (moved_on || parents.changed)
            && self
                .cx
                .read_animations(element, |targets| {
                    let own = targets[0].as_ref().map(|target| &target.animations);
                    (moved_on
                        && animation_style::needs_cascade(
                            own,
                            targets
                                .iter()
                                .flatten()
                                .map(|target| (&target.animations, &target.base)),
                            self.property_registry.generation(),
                        ))
                        || (parents.changed && animation_style::animated(own))
                })
                .unwrap_or(false);
        // Removed and back: its style and its subtree's are from before. One
        // that is inside another such is noted as well, or it would count as
        // removed for ever.
        let removed = self.cx.removed_since_styled(element);
        if removed {
            self.met.push(self.cx.node_id(element));
        }
        let moved = parents.moved || removed;
        let mut subtree = mode == Mode::Subtree || flags.contains(StyleFlags::NEEDS_STYLE_RECALC);
        let own = subtree
            || mode == Mode::Element
            || flags.contains(StyleFlags::LOCAL_STYLE_RECALC)
            || existing.is_none()
            || animations_restyle
            || (self.viewport_changed
                && (self.has_style_container_queries
                    || self.uses_viewport(element, existing.as_ref(), token)))
            || (self.font_metrics_changed
                && (self.has_style_container_queries
                    || self.uses_font_metrics(element, existing.as_ref(), token)));
        // A control styled again: its UA shadow tree's parts too, whose
        // rules match it as their originating element.
        if own && self.cx.user_agent_shadow_root(element).is_some() {
            subtree = true;
        }
        // What it had: whether its style changes (the same `Arc` if not).
        let before = existing.as_ref().map(Arc::as_ptr);
        let (mut style, inherited, old_for_container) = match existing {
            Some(style) if !own && moved_on => {
                let sampled = self.sample_animations(element, style, token);
                (sampled, false, None)
            }
            Some(style) if !own => {
                if self.has_debug_verify(element)
                    && !moved_on
                    && !self.cx.element_has_animations(element)
                {
                    self.verify(element, parents, &style, token);
                }
                (style, false, None)
            }
            existing => {
                let is_root = element_is_root(self.cx, element);
                let old_root_font = self.env.root_font;
                let old = existing.clone();
                let style = self.restyle(element, parents, moved, is_root, existing, token);
                // What its children inherit, or how they are laid out in
                // it (blockified in a flex container), changed; or, a
                // `display: contents` element styled again with its
                // parent, how they are laid out in its parent.
                let differs = old.as_ref().is_none_or(|old| {
                    !Arc::ptr_eq(old, &style)
                        && (!old.same_inherited(&style)
                            || old.display != style.display
                            // Non-inherited `@property` changes on an element
                            // can flip unnamed `style()` queries on its direct
                            // children.
                            || (self.has_style_container_queries
                                && old.rare.non_inherited_variables
                                    != style.rare.non_inherited_variables)
                            // A child's `inherit` of a value that doesn't
                            // inherit takes the rest too (Blink's
                            // `HasExplicitInheritance`).
                            || (**old != *style
                                && self.a_child_inherits_explicitly(element, token)))
                }) || (style.display == Display::Contents && mode != Mode::Clean);
                // `rem` or root font metrics (`rex`/`rcap`/`rch`/`ric`/`rlh`)
                // changed: restyle everything below.
                if is_root
                    && old.as_ref().is_some_and(|old| {
                        old.font.size != style.font.size
                            || (self.root_font_metrics_used
                                && !old_root_font.bits_eq(self.env.root_font))
                    })
                {
                    subtree = true;
                }
                // `display: none` came or went, once there are animations:
                // whether every element below has a box, and so whether
                // its animations run.
                if self.cx.has_seen_animations()
                    && old.as_ref().is_some_and(|old| {
                        (old.display == Display::None) != (style.display == Display::None)
                    })
                {
                    subtree = true;
                }
                (style, differs, old)
            }
        };
        self.cx.clear_style_flags(element);
        let unit_flags = self.element_unit_flags(element, Some(&style), token);
        if unit_flags.has_viewport() {
            self.viewport_used = true;
        }
        if unit_flags.has_font_metric() {
            self.font_metrics_used = true;
        }
        if unit_flags.has_root_font_metric() {
            self.root_font_metrics_used = true;
        }
        let id = self.cx.node_id(element);
        let is_container = container::is_container_style(&style);
        let was_container = !self.containers.is_empty() && self.containers.contains_key(&id);
        if !is_container && was_container {
            self.containers.remove(&id);
            subtree = true;
        }
        let mut below_mode = if subtree {
            Mode::Subtree
        } else if inherited || (self.has_style_inherit_queries && parents.changed) {
            Mode::Element
        } else {
            Mode::Clean
        };
        if !is_container && self.has_style_container_queries && own {
            let before_highlight = old_for_container
                .as_ref()
                .map(|o| o.rare_inherited.highlight.clone());
            self.restyle_container_pseudos(
                element,
                &style,
                parents.style,
                parents.layout,
                parents.rendered,
                moved,
                token,
            );
            if let Some(updated) = self.cx.computed_style(element, token).cloned() {
                style = updated;
            }
            if before_highlight
                .as_ref()
                .is_some_and(|h| *h != style.rare_inherited.highlight)
            {
                below_mode = below_mode.max(Mode::Element);
            }
        }
        // Its style changed, while the document has active animations: its
        // children with animations look (their keyframes may take its values).
        let changed = before != Some(Arc::as_ptr(&style));
        let animated_children = changed && self.has_animated_elements;
        let has_subtree_work = below_mode != Mode::Clean
            || animated_children
            || flags.contains(StyleFlags::CHILD_NEEDS_STYLE_RECALC)
            || self.viewport_changed
            || self.font_metrics_changed
            || self.has_debug_verify_ancestor(element);
        if is_container {
            let eligible =
                container::is_eligible_size_container(self.cx, element, &style, parents.rendered);
            let kind = style.rare.container_type;
            let name = style.rare.container_name.clone();
            let (
                prev_kind,
                container_props_changed,
                was_eligible_sized,
                was_pending,
                env_invalidated,
                inherit_parent_changed,
            ) = match self.containers.get(&id) {
                Some(prev) => (
                    Some(prev.kind),
                    prev.kind != kind || prev.name != name,
                    matches!(prev.query_size, Some(ContainerQuerySize::Sized { .. })),
                    prev.is_pending(),
                    prev.evaluator_cache.values().any(|c| {
                        (self.viewport_changed && c.uses_viewport)
                            || (self.font_metrics_changed
                                && (c.uses_font_metrics || c.uses_root_font_metrics))
                    }),
                    parents.changed
                        && prev
                            .evaluator_cache
                            .values()
                            .any(|c| c.uses_inherit_keyword),
                ),
                None => (None, true, false, false, false, false),
            };
            let own_layout_changed = own
                && old_for_container
                    .as_ref()
                    .is_none_or(|o| container::layout_affecting_diff(o, &style));
            let font_changed = own
                && old_for_container
                    .as_ref()
                    .is_some_and(|o| o.font != style.font || o.line_height != style.line_height);
            let style_changed = own
                && old_for_container
                    .as_ref()
                    .is_some_and(|o| container::style_query_inputs_differ(o, &style));
            if eligible {
                let state = self.containers.entry(id).or_insert_with(|| {
                    container::ContainerState::new(kind, name.clone(), None, style.clone())
                });
                if container_props_changed {
                    state.kind = kind;
                    state.name = name;
                    state.clear_cache();
                    if prev_kind != Some(kind) {
                        state.query_size = None;
                    }
                    subtree = true;
                    below_mode = Mode::Subtree;
                }
                if env_invalidated || subtree {
                    state.clear_cache();
                    subtree = true;
                    below_mode = Mode::Subtree;
                }
                let has_cached_size =
                    matches!(state.query_size, Some(ContainerQuerySize::Sized { .. }));
                let is_outside_dirty = self.outside_dirty && self.walk_root_id != Some(id);
                let font_query_dirty = font_changed && !state.evaluator_cache.is_empty();
                let defer = self.allow_defer_containers
                    && (!has_cached_size
                        || was_pending
                        || container_props_changed
                        || env_invalidated
                        || font_query_dirty
                        || (own && own_layout_changed)
                        || (has_subtree_work
                            && (is_outside_dirty
                                || self.viewport_changed
                                || self.font_metrics_changed)));
                if defer {
                    let force_subtree =
                        subtree || !has_cached_size || container_props_changed || env_invalidated;
                    let next = container::PendingContainerWalk {
                        below_mode,
                        moved,
                        changed,
                        own_restyled: own,
                        force_subtree,
                        viewport_changed: self.viewport_changed,
                        font_metrics_changed: self.font_metrics_changed,
                        inherit_parent_changed,
                    };
                    state.pending = Some(match state.pending {
                        Some(prev) => container::PendingContainerWalk {
                            below_mode: prev.below_mode.max(next.below_mode),
                            moved: prev.moved || next.moved,
                            changed: prev.changed || next.changed,
                            own_restyled: prev.own_restyled || next.own_restyled,
                            force_subtree: prev.force_subtree || next.force_subtree,
                            viewport_changed: prev.viewport_changed || next.viewport_changed,
                            font_metrics_changed: prev.font_metrics_changed
                                || next.font_metrics_changed,
                            inherit_parent_changed: prev.inherit_parent_changed
                                || next.inherit_parent_changed,
                        },
                        None => next,
                    });
                    self.newly_pending_containers.push(id);
                    return None;
                }
                if !subtree && (style_changed || inherit_parent_changed) {
                    let eval_changed = self.containers.get(&id).is_some_and(|prev| {
                        if prev.evaluator_cache.is_empty() {
                            return false;
                        }
                        let mut eval_cx = container::EvalContext {
                            cx: self.cx,
                            token: Some(&*token),
                            env: &self.env,
                            font_metrics: self.font_metrics,
                            root_style: self.root_style.as_deref(),
                            property_registry: self.property_registry,
                            viewport_used: &mut self.viewport_used,
                            font_metrics_used: &mut self.font_metrics_used,
                            root_font_metrics_used: &mut self.root_font_metrics_used,
                        };
                        container::container_evaluator_changed(
                            prev,
                            id,
                            prev.query_size,
                            &style,
                            inherit_parent_changed,
                            &self.active_containers,
                            &mut eval_cx,
                        )
                    });
                    if eval_changed {
                        subtree = true;
                        below_mode = Mode::Subtree;
                    }
                }
                let state = self.containers.get_mut(&id).expect("inserted above");
                if subtree {
                    state.clear_cache();
                }
                if own {
                    state.style = style.clone();
                }
                let active = state.to_active(id);
                self.active_containers.push(active);
                if own || subtree {
                    self.restyle_container_pseudos(
                        element,
                        &style,
                        parents.style,
                        parents.layout,
                        parents.rendered,
                        moved,
                        token,
                    );
                    if let Some(updated) = self.cx.computed_style(element, token).cloned() {
                        style = updated;
                    }
                }
                if has_subtree_work || subtree {
                    let rendered = parents.rendered && style.display != Display::None;
                    let layout = style.clone();
                    self.bloom.push(self.cx, element);
                    return self.prepare_restyle_children_frame(
                        element,
                        RestyleOwnedParents {
                            element_id: Some(id),
                            style,
                            layout,
                            rendered,
                            moved,
                            changed,
                        },
                        below_mode,
                        false,
                        true,
                        true,
                        token,
                    );
                }
                self.active_containers.pop();
                return None;
            }
            // Ineligible size container (`display: none`/`contents`/`inline`/table-part/inner-SVG)
            // or name-only container (`container-type: normal` + `container-name`):
            // never deferred to layout; update state and continue walking immediately.
            let new_query_size = kind
                .is_size_container()
                .then_some(ContainerQuerySize::Ineligible);
            if was_eligible_sized || was_pending || container_props_changed || env_invalidated {
                subtree = true;
                below_mode = Mode::Subtree;
            }
            if !subtree && (style_changed || inherit_parent_changed) {
                let eval_changed = self.containers.get(&id).is_some_and(|prev| {
                    if prev.evaluator_cache.is_empty() {
                        return false;
                    }
                    let mut eval_cx = container::EvalContext {
                        cx: self.cx,
                        token: Some(&*token),
                        env: &self.env,
                        font_metrics: self.font_metrics,
                        root_style: self.root_style.as_deref(),
                        property_registry: self.property_registry,
                        viewport_used: &mut self.viewport_used,
                        font_metrics_used: &mut self.font_metrics_used,
                        root_font_metrics_used: &mut self.root_font_metrics_used,
                    };
                    container::container_evaluator_changed(
                        prev,
                        id,
                        new_query_size,
                        &style,
                        inherit_parent_changed,
                        &self.active_containers,
                        &mut eval_cx,
                    )
                });
                if eval_changed {
                    subtree = true;
                    below_mode = Mode::Subtree;
                }
            }
            let state = self.containers.entry(id).or_insert_with(|| {
                container::ContainerState::new(kind, name.clone(), new_query_size, style.clone())
            });
            state.kind = kind;
            state.name = name;
            state.query_size = new_query_size;
            state.style = style.clone();
            state.pending = None;
            if subtree {
                state.clear_cache();
            }
            let active = state.to_active(id);
            self.active_containers.push(active);
            if own || subtree {
                self.restyle_container_pseudos(
                    element,
                    &style,
                    parents.style,
                    parents.layout,
                    parents.rendered,
                    moved,
                    token,
                );
                if let Some(updated) = self.cx.computed_style(element, token).cloned() {
                    style = updated;
                }
            }
            if has_subtree_work || subtree {
                let rendered = parents.rendered && style.display != Display::None;
                let layout = if style.display == Display::Contents {
                    parents.layout.clone()
                } else {
                    style.clone()
                };
                self.bloom.push(self.cx, element);
                return self.prepare_restyle_children_frame(
                    element,
                    RestyleOwnedParents {
                        element_id: Some(id),
                        style,
                        layout,
                        rendered,
                        moved,
                        changed,
                    },
                    below_mode,
                    false,
                    true,
                    true,
                    token,
                );
            }
            self.active_containers.pop();
            return None;
        }
        if has_subtree_work {
            if !self.cx.is_shadow_host(element) && !self.cx.is_slot(element) {
                match self.cx.first_child(element) {
                    None => {
                        // Leaf element: no children to visit, skip `StyleBloom`
                        // push/pop and `ComputedStyle` cloning.
                    }
                    Some(first)
                        if self.cx.kind(first) != NodeKind::Element
                            && self.cx.next_sibling(first).is_none() =>
                    {
                        // Single non-element child (typically a lone `Text` node):
                        // clear its flags directly without pushing `StyleBloom`.
                        self.cx.clear_style_flags(first);
                    }
                    Some(_) => {
                        let rendered = parents.rendered && style.display != Display::None;
                        let layout = if style.display == Display::Contents {
                            parents.layout.clone()
                        } else {
                            style.clone()
                        };
                        self.bloom.push(self.cx, element);
                        return self.prepare_restyle_children_frame(
                            element,
                            RestyleOwnedParents {
                                element_id: Some(id),
                                style,
                                layout,
                                rendered,
                                moved,
                                changed,
                            },
                            below_mode,
                            may_parallelize,
                            true,
                            false,
                            token,
                        );
                    }
                }
            } else {
                let rendered = parents.rendered && style.display != Display::None;
                let layout = if style.display == Display::Contents {
                    parents.layout.clone()
                } else {
                    style.clone()
                };
                self.bloom.push(self.cx, element);
                return self.prepare_restyle_children_frame(
                    element,
                    RestyleOwnedParents {
                        element_id: Some(id),
                        style,
                        layout,
                        rendered,
                        moved,
                        changed,
                    },
                    below_mode,
                    false,
                    true,
                    false,
                    token,
                );
            }
        }
        None
    }

    /// The invalidation half of `element`'s visit, before its cascade:
    /// what its changes (its attributes', its children's, the document's
    /// rules') and what it was handed (`down`) style again of it, below it
    /// and after it, by the sets. Those of one assigned to a slot reach
    /// its later siblings at once, marked.
    fn invalidate(
        &mut self,
        element: NodeRef<'gc>,
        flags: StyleFlags,
        down: Down<'_>,
    ) -> Invalidation<'s> {
        let changes = if flags.contains(StyleFlags::ATTRIBUTES_CHANGED) {
            self.cx.take_attribute_changes(element)
        } else {
            None
        };
        let mut invalidated = Invalidated::default();
        if let Some(changes) = changes.as_deref() {
            // The states matching looked at of it alone: a rule's state of
            // an ancestor or a sibling that isn't this one's (a list box's
            // focus, not a menu list's) styles nothing else again.
            let looked_at = changes.states & self.states_looked_at(element);
            let masked;
            let changes = if looked_at == changes.states {
                changes
            } else {
                masked = dom::AttributeChanges {
                    states: looked_at,
                    ..changes.clone()
                };
                &masked
            };
            for index in self.element_indexes(element) {
                index.sets.invalidated(changes, &mut invalidated);
            }
        }
        if flags.contains(StyleFlags::CHILDREN_CHANGED) || flags.contains(StyleFlags::EMPTY_CHANGED)
        {
            for index in self.element_indexes(element) {
                index.sets.empty_changed(&mut invalidated);
            }
        }
        // The document's changed rules match its own tree's elements alone,
        // a shadow tree's its own tree's, its host and what its slots are
        // assigned.
        let tree = self.cx.containing_shadow_root(element);
        let mut found = match self.rules {
            Some(rules) if tree.is_none() => {
                rules.find(self.cx, element, &mut invalidated.siblings)
            }
            _ => Found::default(),
        };
        let mut hosts_change = false;
        let mut changed_tree = None;
        if !self.shadow_changes.is_empty() {
            let cx = self.cx;
            let change = |root| self.shadow_changes.get(&cx.node_id(root));
            if let Some(root) = tree
                && let Some(change) = change(root)
            {
                let of_tree = change.find(cx, element, &mut invalidated.siblings);
                found.own |= of_tree.own;
                found.subtree |= of_tree.subtree;
                changed_tree = Some(cx.node_id(root));
            }
            if let Some(change) = cx.shadow_root(element).and_then(change) {
                hosts_change = true;
                found.own |= change.host;
            }
            let mut at = element;
            while let Some(slot) = cx.assigned_slot(at) {
                found.own |= cx
                    .containing_shadow_root(slot)
                    .and_then(change)
                    .is_some_and(|change| change.slotted);
                at = slot;
            }
        }
        let selector_flags =
            ElementSelectorFlags::from_bits_truncate(self.cx.selector_flags(element).into());
        let moved = flags.contains(StyleFlags::FOLLOWS_CHANGE)
            || flags.contains(StyleFlags::PRECEDES_CHANGE);
        let new = flags.contains(StyleFlags::NEEDS_STYLE_RECALC);
        // A table's cells take what changed as their hints.
        let hinted = changes
            .as_deref()
            .is_some_and(|changes| hints::for_descendants(self.cx, element, changes));
        let subtree =
            down.mode == Mode::Subtree || new || invalidated.subtree || found.subtree || hinted;
        // Its children changed (or a child text toggled empty/non-empty): its `:empty`.
        let empty = (flags.contains(StyleFlags::CHILDREN_CHANGED)
            || flags.contains(StyleFlags::EMPTY_CHANGED))
            && selector_flags.contains(ElementSelectorFlags::HAS_EMPTY_SELECTOR);
        // Its place among its siblings changed, as its parent's change has it
        // (`children_to_restyle`), or it is empty now, or no more. The
        // document's one element is always the first and the last.
        let placed = down.mode == Mode::Place
            || (empty && (self.cx.is_shadow_host(element) || self.cx.is_slot(element)));
        if placed && !subtree {
            for index in self.element_indexes(element) {
                index
                    .sets
                    .place_changed(self.cx, element, &mut invalidated.below);
            }
        }
        // An attribute, class or id that changed is one some rule reads
        // (the DOM notes no other); a state, one matching looked at of it
        // (`Cx::state_dependencies`): a focus a rule asks of `input`s
        // alone styles no `<div>` again.
        let noted = flags.contains(StyleFlags::ATTRIBUTES_CHANGED)
            && changes.as_deref().is_none_or(|changes| {
                !changes.attributes.is_empty()
                    || !changes.classes.is_empty()
                    || !changes.ids.is_empty()
                    || changes.states & self.states_looked_at(element) != 0
            });
        let own = subtree
            || down.mode == Mode::Element
            || placed
            || noted
            || empty
            || found.own
            || down
                .below
                .is_some_and(|below| below.matches(self.cx, element));
        // A control styled again: its UA shadow tree's parts too, whose
        // rules match it as their originating element (Blink invalidates
        // its custom pseudo-elements; a part is a few elements).
        let subtree = subtree || (own && self.cx.user_agent_shadow_root(element).is_some());
        // What the sets passed over matches none of the changed rules: the
        // debug build checks once the walks are done.
        #[cfg(debug_assertions)]
        if !own {
            if self.rules.is_some() && tree.is_none() {
                self.passed_over.push((self.cx.node_id(element), None));
            }
            if changed_tree.is_some() {
                self.passed_over
                    .push((self.cx.node_id(element), changed_tree));
            }
        }
        #[cfg(not(debug_assertions))]
        let _ = changed_tree;
        // The debug build's check: what the coarser rules before the sets
        // styled again, these pass over.
        #[cfg(debug_assertions)]
        let (verify_below, mut verify_later) = match changes.as_deref() {
            Some(changes) if self.verify => (
                !subtree
                    && self.element_indexes(element).any(|index| {
                        index.sets.all_ancestors.uses(changes) || index.features.touched_by(changes)
                    }),
                !invalidated.later
                    && self.element_indexes(element).any(|index| {
                        index.sets.all_siblings.uses(changes) || index.features.sibling
                    }),
            ),
            _ => (false, false),
        };
        #[cfg(debug_assertions)]
        let verify_below = verify_below
            || (self.verify
                && (moved || placed)
                && !subtree
                && self
                    .element_indexes(element)
                    .any(|index| index.features.ancestor_positional));
        #[cfg(not(debug_assertions))]
        let (verify_below, mut verify_later) = (false, false);
        // Its children came or went: what matches them by position, if a
        // selector found they depend on it.
        let structural = flags.contains(StyleFlags::CHILDREN_CHANGED)
            && selector_flags.intersects(ElementSelectorFlags::all().for_parent());
        // Assigned to a slot: its siblings are its host's children, which
        // other slots may show, before this one in the walk or after. The
        // sets mark those they reach at once, with their subtrees (Blink's
        // invalidator marks the elements its sets find, but in a pass of
        // its own, before the recalc).
        // A position counted from the end among siblings matching a list:
        // the earlier siblings, which the walk went past, are marked for
        // the walk down the marked paths after it.
        if invalidated.earlier {
            self.mark_earlier_siblings(element);
        }
        if (!invalidated.siblings.is_empty() || invalidated.later)
            && self
                .cx
                .parent(element)
                .is_some_and(|parent| self.cx.shadow_root(parent).is_some())
        {
            self.mark_siblings(element, &invalidated);
            invalidated.siblings.clear();
            invalidated.later = false;
            verify_later = false;
        }
        Invalidation {
            own,
            subtree,
            structural,
            below: invalidated.below,
            moved: new || moved,
            siblings: invalidated.siblings,
            later: invalidated.later,
            hosts_change,
            verify_below,
            verify_later,
        }
    }

    /// The states matching looked at of `element`; its `:has()`s, which the
    /// DOM notes of one that matching looked at alone.
    fn states_looked_at(&self, element: NodeRef<'gc>) -> u32 {
        self.cx.state_dependencies(element) | dom::AttributeChanges::HAS
    }

    /// Marks to be styled again the later siblings of `element` (one
    /// assigned to a slot) that `invalidated`'s sibling sets reach and find
    /// (every one, for `later`), those a slot shows.
    fn mark_siblings(&mut self, element: NodeRef<'gc>, invalidated: &Invalidated<'s>) {
        let cx = self.cx;
        let mut after = 0usize;
        let siblings =
            std::iter::successors(cx.next_sibling(element), |node| cx.next_sibling(*node))
                .filter(|node| cx.kind(*node) == NodeKind::Element);
        let mut marked_any = false;
        for sibling in siblings {
            after = after.saturating_add(1);
            let reached = invalidated.later
                || invalidated.siblings.iter().any(|set| {
                    set.reach.is_none_or(|reach| after <= usize::from(reach))
                        && set.siblings.matches(cx, sibling)
                });
            if reached && cx.flat_tree_parent(sibling).is_some() {
                cx.mark_style_recalc_subtree(sibling);
                marked_any = true;
            }
        }
        if marked_any && self.pass1_root.is_some() {
            self.pass1_marked_outside = true;
        }
    }

    /// Which of `parent`'s children a change among them styles again
    /// (Blink's `CheckForSiblingStyleChanges`, with the selector flags):
    /// from what matching found its children depend on (all of them, those
    /// after the change, the first and the last), how far after a change
    /// the rules see (`Features::sibling_reach`), and where the change was
    /// (the children's `FOLLOWS_CHANGE` and `PRECEDES_CHANGE`, a new one's
    /// own flag). `None`: every one.
    fn children_to_restyle(&self, parent: NodeRef<'gc>) -> Option<NodeIdHashSet> {
        use ElementSelectorFlags as Flags;
        let cx = self.cx;
        let flags = Flags::from_bits_truncate(cx.selector_flags(parent).into());
        if flags.intersects(Flags::HAS_SLOW_SELECTOR | Flags::MAY_HAVE_TREE_COUNTING_FUNCTION) {
            return None;
        }
        let children: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.first_child(parent), |&node| cx.next_sibling(node)).collect();
        let changed = |child: NodeRef<'gc>, also: StyleFlags| {
            let flags = cx.style_flags(child);
            flags.contains(StyleFlags::FOLLOWS_CHANGE)
                || (also != StyleFlags::CLEAN && flags.contains(also))
        };
        let mut restyle = NodeIdHashSet::default();
        if flags.intersects(Flags::HAS_SLOW_SELECTOR_LATER_SIBLINGS) {
            // A host's shadow tree's rules (`:host(:nth-child(2))`) may
            // reach further than its parent's tree's.
            let host = children
                .iter()
                .any(|&child| cx.shadow_root(child).is_some());
            let reach = self
                .features()
                .map(Features::sibling_reach)
                .try_fold(0u8, |most, reach| reach.map(|reach| most.max(reach)));
            match reach.filter(|_| !host) {
                // From the first changed position on.
                None => {
                    if let Some(first) = children
                        .iter()
                        .position(|&child| changed(child, StyleFlags::NEEDS_STYLE_RECALC))
                    {
                        restyle.extend(children[first..].iter().map(|&child| cx.node_id(child)));
                    }
                }
                // `n` elements from each.
                Some(n) => {
                    let mut left = 0;
                    for &child in &children {
                        if changed(child, StyleFlags::CLEAN) {
                            left = n;
                        }
                        if let Some(rest) = left.checked_sub(1)
                            && cx.kind(child) == NodeKind::Element
                        {
                            restyle.insert(cx.node_id(child));
                            left = rest;
                        }
                    }
                }
            }
        }
        // What becomes the first or the last, or stops being it, is next to
        // what came or went.
        if flags.intersects(Flags::HAS_EDGE_CHILD_SELECTOR) {
            restyle.extend(
                children
                    .iter()
                    .filter(|&&child| changed(child, StyleFlags::PRECEDES_CHANGE))
                    .map(|&child| cx.node_id(child)),
            );
        }
        Some(restyle)
    }

    /// Union of environment-dependent unit flags across `element`'s style,
    /// its scrollbars' parts' and its pseudo-elements' styles.
    fn element_unit_flags(
        &self,
        element: NodeRef<'gc>,
        style: Option<&Arc<ComputedStyle>>,
        token: &LocalToken,
    ) -> UnitFlags {
        let mut flags = style.map_or(UnitFlags::NONE, |style| {
            style.unit_flags.union(style.rare.webkit_scrollbar_units)
        });
        if let Some(pseudo) = self
            .cx
            .element_style(element, token)
            .and_then(|styles| styles.pseudo.as_deref())
        {
            for p in [
                &pseudo.before,
                &pseudo.after,
                &pseudo.marker,
                &pseudo.backdrop,
            ]
            .into_iter()
            .flatten()
            {
                flags = flags.union(p.unit_flags);
            }
        }
        flags
    }

    /// Whether `style` (`element`'s), its pseudo-elements', or its animations'
    /// keyframes/transitions use viewport units.
    fn uses_viewport(
        &self,
        element: NodeRef<'gc>,
        style: Option<&Arc<ComputedStyle>>,
        token: &LocalToken,
    ) -> bool {
        self.element_unit_flags(element, style, token)
            .has_viewport()
    }

    /// Whether `style` (`element`'s), its pseudo-elements', or its animations'
    /// keyframes/transitions use font-metric or root-font-metric units.
    fn uses_font_metrics(
        &self,
        element: NodeRef<'gc>,
        style: Option<&Arc<ComputedStyle>>,
        token: &LocalToken,
    ) -> bool {
        let flags = self.element_unit_flags(element, style, token);
        flags.has_font_metric() || flags.has_root_font_metric()
    }

    /// Marks to be styled again every earlier element sibling of
    /// `element`.
    fn mark_earlier_siblings(&mut self, element: NodeRef<'gc>) {
        let cx = self.cx;
        let mut at = cx.previous_sibling(element);
        let mut marked_any = false;
        while let Some(sibling) = at {
            if cx.kind(sibling) == NodeKind::Element {
                cx.mark_style_recalc_subtree(sibling);
                marked_any = true;
            }
            at = cx.previous_sibling(sibling);
        }
        if marked_any && let Some(root) = self.pass1_root {
            if cx.parent(element).is_some_and(|p| cx.is_shadow_host(p)) {
                // Slotted light-DOM element: earlier light siblings may live
                // under a different slot outside `root`'s flat parent.
                self.pass1_marked_outside = true;
            } else if ::elise::Gc::ptr_eq(element, root) {
                self.pass1_earlier_at_root = true;
            }
        }
    }

    /// The debug build's check of an element the sets passed over: it
    /// cascades as its style is.
    fn verify(
        &mut self,
        element: NodeRef<'gc>,
        parents: Parents<'_>,
        style: &Arc<ComputedStyle>,
        token: &LocalToken,
    ) {
        let id = self.cx.node_id(element);
        if self
            .containers
            .get(&id)
            .is_some_and(container::ContainerState::is_pending)
        {
            return;
        }
        // The check's work isn't the walk's: the counts as they were.
        let (matched, hits, partial_hits, whole_hits) = (
            self.matched,
            self.cache.hits,
            self.cache.partial_hits,
            self.whole_presentation.hits,
        );
        let saved_record = self.record_container_cache;
        let saved_self_c = self.pseudo_self_container.take();
        self.record_container_cache = false;
        // Nor what matching leaves on the elements it looks at, which other
        // builds' don't have from here; so what it caches is apart too.
        let saved_flags = std::mem::replace(&mut self.selector_flags, NeedsSelectorFlags::No);
        std::mem::swap(&mut self.match_caches, &mut self.verify_caches);
        let saved_fallback_caches = self.fallback_caches.take();
        self.pseudo_self_container = self.containers.get(&id).map(|state| state.to_active(id));
        let inline = self.cx.inline_style(element);
        let presentation = hints::declarations(
            self.cx,
            element,
            self.url_context,
            &mut self.presentation,
            &mut self.whole_presentation,
        );
        let (again, _) = self.cascade(
            element,
            parents,
            element_is_root(self.cx, element),
            inline.as_ref(),
            presentation.as_ref(),
            None,
            false,
            Some((id, &**style)),
            Some(token),
        );
        self.record_container_cache = saved_record;
        self.pseudo_self_container = saved_self_c;
        self.selector_flags = saved_flags;
        std::mem::swap(&mut self.match_caches, &mut self.verify_caches);
        self.fallback_caches = saved_fallback_caches;
        // One with animations: its cascade's is the base its animations'
        // values went on.
        let base = self.cx.style_change_animations(element, None, |slot, _| {
            slot.as_ref().map(|animated| animated.base.clone())
        });
        assert!(
            *again == **base.as_ref().unwrap_or(style),
            "an element the invalidation sets passed over styles otherwise: #{}",
            self.cx.node_id(element).get()
        );
        self.matched = matched;
        self.cache.hits = hits;
        self.cache.partial_hits = partial_hits;
        self.whole_presentation.hits = whole_hits;
    }

    /// `element`'s style worked out again and written: its old one kept
    /// (the same `Arc`) if it comes out the same, else layout told.
    fn restyle(
        &mut self,
        element: NodeRef<'gc>,
        parents: Parents<'_>,
        moved: bool,
        is_root: bool,
        old: Option<Arc<ComputedStyle>>,
        token: &mut LocalToken,
    ) -> Arc<ComputedStyle> {
        #[cfg(debug_assertions)]
        self.restyled.push(self.cx.node_id(element));
        // The element's one copy (the DOM's: CSSOM's, or parsed from the
        // attribute the first time and kept).
        let inline = self.cx.inline_style(element);
        let existing = self.cx.element_style(element, token);
        let cached_presentation = (!moved && self.cx.has_valid_presentation(element))
            .then(|| existing.and_then(|written| written.presentation.clone()));
        // Its style change event: its animations' and its
        // pseudo-elements' start, change or stop, and give their values.
        let old_pseudo = existing.and_then(|written| written.pseudo.as_deref());
        let presentation = match cached_presentation {
            Some(cached) => {
                #[cfg(debug_assertions)]
                {
                    let whole_hits = self.whole_presentation.hits;
                    let fresh = hints::declarations(
                        self.cx,
                        element,
                        self.url_context,
                        &mut self.presentation,
                        &mut self.whole_presentation,
                    );
                    self.whole_presentation.hits = whole_hits;
                    let same = match (&cached, &fresh) {
                        (None, None) => true,
                        (Some((a, da)), Some((b, db))) => {
                            da == db
                                && (Arc::ptr_eq(a, b)
                                    || a.with_urls_as_written() == b.with_urls_as_written())
                        }
                        _ => false,
                    };
                    debug_assert!(
                        same,
                        "stale cached ElementStyle::presentation on node #{}",
                        self.cx.node_id(element).get()
                    );
                }
                cached
            }
            None => hints::declarations(
                self.cx,
                element,
                self.url_context,
                &mut self.presentation,
                &mut self.whole_presentation,
            ),
        };
        let (style, pseudo) = self.cascade(
            element,
            parents,
            is_root,
            inline.as_ref(),
            presentation.as_ref(),
            Some(StyleChangeOf {
                old: old.as_ref(),
                old_pseudo,
                rendered: parents.rendered,
                moved,
            }),
            true,
            None,
            Some(&*token),
        );
        let defer_pseudos =
            container::is_container_style(&style) || self.has_style_container_queries;
        let style = match old {
            Some(old) if Arc::ptr_eq(&old, &style) || *old == *style => old,
            _ => {
                self.cx.set_style_changed(element);
                style
            }
        };
        let cx = self.cx;
        let written = cx.element_style_mut(element, token);
        if !defer_pseudos {
            let pseudo = (pseudo != PseudoStyles::default()).then(|| Box::new(pseudo));
            if written.pseudo != pseudo {
                written.pseudo = pseudo;
                self.cx.set_pseudo_styles_changed(element);
            }
        }
        written.inline = inline;
        written.presentation = presentation;
        if hints::can_cache_on_element(self.cx, element) {
            self.cx.set_presentation_valid(element);
        }
        if style.explicit_inheritance
            && let Some(parent) = self.cx.style_parent(element)
        {
            self.cx.set_child_has_explicit_inheritance(parent);
        }
        written.computed = Some(style.clone());
        // Not in a `display: none` subtree: Blink doesn't style one, so
        // loads none of its images.
        if parents.rendered {
            let pseudo = written.pseudo.as_deref().filter(|_| !defer_pseudos);
            self.note_images(element, &style, pseudo);
        }
        style
    }

    /// Recomputes a query container `element`'s own `::selection` highlight
    /// and pseudo-elements (`::before`, `::after`, `::marker`, `::backdrop`)
    /// with `element` itself pushed on top of `self.active_containers` so they
    /// can query the container itself (CSS Conditional 5).
    ///
    /// Returns `true` if `::selection` highlight or any pseudo-element changed.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors container restyle context without allocating a temporary struct"
    )]
    fn restyle_container_pseudos(
        &mut self,
        element: NodeRef<'gc>,
        style: &Arc<ComputedStyle>,
        parent_style: &ComputedStyle,
        parent_layout: &ComputedStyle,
        parent_rendered: bool,
        moved: bool,
        token: &mut LocalToken,
    ) -> bool {
        let id = self.cx.node_id(element);
        let in_top_layer = self.cx.is_in_top_layer(element);
        let blocking_wheel = self.cx.has_own_blocking_wheel_listener(element);
        let element_rendered = parent_rendered && style.display != Display::None;
        let (keys, sources) = self.collect_rule_blocks(
            element,
            None,
            false,
            in_top_layer,
            None,
            Some((id, &**style)),
            Some(&*token),
        );
        let mut matched = std::mem::take(&mut self.matched_rules);
        let (cq_sizes, cq_inline_owner, cq_block_owner) =
            container::resolve_container_unit_sizes(&self.active_containers, None);
        let cq_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let mut any_changed = false;

        // `::selection` highlight: recompute from `matched[5]` or revert to
        // inherited parent highlight if `@container` stopped matching.
        let selection = &matched[5];
        let (next_highlight, next_variables) = if !selection.is_empty() {
            let inherited = parent_style.rare_inherited.highlight.as_deref();
            let selection_fonts = CascadeFonts {
                provider: self.font_metrics,
                root_source: (!self.env.root_font.resolved)
                    .then(|| {
                        self.root_style
                            .as_deref()
                            .map(|s| (&*s.font, s.line_height))
                    })
                    .flatten(),
                container_sizes: cq_sizes,
                container_units_used: Some(&cq_used),
                property_registry: self.active_property_registry(),
            };
            let (highlight, variables) =
                cascade_highlight(selection, style, inherited, &self.env, selection_fonts);
            (Some(Arc::new(highlight)), variables)
        } else {
            (parent_style.rare_inherited.highlight.clone(), None)
        };
        if style.rare_inherited.highlight != next_highlight
            || style.rare.highlight_variables != next_variables
        {
            let mut updated = (**style).clone();
            updated.rare_inherited_mut().highlight = next_highlight;
            updated.rare_mut().highlight_variables = next_variables;
            let written = self.cx.element_style_mut(element, token);
            written.computed = Some(Arc::new(updated));
            self.cx.set_style_changed(element);
            any_changed = true;
        }

        let mut pseudo_styles = PseudoStyles::default();
        let list_item = style.display == Display::ListItem;
        if list_item && !self.linear {
            self.collect_marker_blocks(
                element,
                &keys,
                &sources,
                &mut matched[3],
                Some((id, &**style)),
                Some(&*token),
            );
        }
        let old_pseudo = self
            .cx
            .element_style(element, token)
            .and_then(|written| written.pseudo.as_deref().cloned());
        for (pseudo, blocks) in [
            (PseudoId::Before, matched[1].as_slice()),
            (PseudoId::After, matched[2].as_slice()),
            (PseudoId::Marker, matched[3].as_slice()),
            (PseudoId::Backdrop, matched[4].as_slice()),
        ] {
            let marker = pseudo == PseudoId::Marker;
            let backdrop = pseudo == PseudoId::Backdrop;
            if if marker {
                !list_item
            } else if backdrop {
                !in_top_layer
            } else {
                blocks.is_empty()
            } {
                continue;
            }
            let applies: fn(LonghandId) -> bool = if marker {
                LonghandId::applies_to_marker
            } else {
                all_longhands
            };
            let pseudo_layout_parent = if backdrop {
                self.initial
            } else if style.display == Display::Contents {
                parent_layout
            } else {
                &**style
            };
            let pseudo_root_source = (!self.env.root_font.resolved)
                .then(|| {
                    self.root_style
                        .as_ref()
                        .map(|s| (Arc::clone(&s.font), s.line_height))
                })
                .flatten();
            let pseudo_fonts = CascadeFonts {
                provider: self.font_metrics,
                root_source: pseudo_root_source.as_ref().map(|(f, lh)| (&**f, *lh)),
                container_sizes: cq_sizes,
                container_units_used: Some(&cq_used),
                property_registry: self.active_property_registry(),
            };
            let pseudo_cascade = Recascade {
                blocks,
                parent: style,
                layout_parent: pseudo_layout_parent,
                is_root: false,
                env: &self.env,
                control: None,
                applies,
                shared_parent: None,
                blocking_wheel,
                inert: None,
                in_top_layer: backdrop,
                pseudo: Some(pseudo),
                fonts: pseudo_fonts,
            };
            let mut pseudo_style = pseudo_cascade.cascade(None, None, Some(&mut self.cache));
            if let Content::Items { items, alt } = &pseudo_style.rare.content
                && items
                    .iter()
                    .any(|item| matches!(item, ContentItem::Attr { .. }))
            {
                let items =
                    resolve_content_attr_items(self.cx, element, items, &mut self.attr_names);
                let alt = alt.clone();
                Arc::make_mut(&mut pseudo_style).rare_mut().content = Content::Items { items, alt };
            }
            let rendered = element_rendered
                && pseudo_style.display != Display::None
                && (marker || backdrop || pseudo_style.rare.content != Content::None);
            let old = old_pseudo.as_ref().and_then(|old| old.get(pseudo));
            let animated_now = self.cx.element_has_pseudo_animations(element)
                || animation_style::may_start_change(
                    old,
                    &pseudo_style,
                    rendered,
                    moved,
                    self.registry_changed(),
                    !self.property_registry.is_empty(),
                );
            if animated_now {
                pseudo_style = self.animate(
                    element,
                    TargetChange {
                        pseudo: Some(pseudo),
                        old,
                        rendered,
                        moved,
                    },
                    pseudo_style,
                    &pseudo_cascade,
                );
            }
            if animated_now
                && !self.has_animated_elements
                && self.cx.element_has_animations(element)
            {
                self.has_animated_elements = true;
            }
            if !self.env.root_font.resolved
                && pseudo_style.has_root_font_metric_units()
                && let Some(root_style) = &self.root_style
            {
                self.env.root_font = compute_root_font(root_style, self.font_metrics);
                self.cache.sync_environment(&self.env);
            }
            if pseudo_style.unit_flags.has_viewport() {
                self.viewport_used = true;
            }
            if pseudo_style.unit_flags.has_font_metric() {
                self.font_metrics_used = true;
            }
            if pseudo_style.unit_flags.has_root_font_metric() {
                self.root_font_metrics_used = true;
            }
            let slot = match pseudo {
                PseudoId::Before => &mut pseudo_styles.before,
                PseudoId::After => &mut pseudo_styles.after,
                PseudoId::Marker => &mut pseudo_styles.marker,
                PseudoId::Backdrop => &mut pseudo_styles.backdrop,
            };
            *slot = Some(pseudo_style);
        }
        if self.cx.element_has_pseudo_animations(element) {
            for pseudo in [
                PseudoId::Before,
                PseudoId::After,
                PseudoId::Marker,
                PseudoId::Backdrop,
            ] {
                if pseudo_styles.get(pseudo).is_none() {
                    self.forget_pseudo_animations(element, pseudo);
                }
            }
        }
        self.record_container_unit_usage(cq_used.get(), cq_inline_owner, cq_block_owner);
        self.matched_rules = matched;
        let pseudo = (pseudo_styles != PseudoStyles::default()).then(|| Box::new(pseudo_styles));
        let cx = self.cx;
        let written = cx.element_style_mut(element, token);
        if written.pseudo != pseudo {
            written.pseudo = pseudo;
            cx.set_pseudo_styles_changed(element);
            any_changed = true;
        }
        if element_rendered && let Some(pseudo) = &written.pseudo {
            self.note_pseudo_images(element, pseudo);
        }
        any_changed
    }

    /// Notes for the host the images that `element` shows: by its `style`,
    /// as it was written (the old one's if it came out the same, which has
    /// what was set of its images), and by its pseudo-elements'.
    fn note_images(
        &mut self,
        element: NodeRef<'gc>,
        style: &ComputedStyle,
        pseudo: Option<&PseudoStyles>,
    ) {
        if style.display == Display::None {
            return;
        }
        self.note_images_of(element, style, ImageUse::Content);
        if let Some(pseudo) = pseudo {
            self.note_pseudo_images(element, pseudo);
        }
    }

    /// [`Self::note_images`] of the pseudo-elements that `element`
    /// generates.
    fn note_pseudo_images(&mut self, element: NodeRef<'gc>, pseudo: &PseudoStyles) {
        let PseudoStyles {
            before,
            after,
            marker,
            backdrop,
        } = pseudo;
        // A backdrop is there whatever its `content`.
        let of_content = [before, after, marker]
            .into_iter()
            .flatten()
            .filter(|style| style.rare.content != Content::None);
        for style in of_content.chain(backdrop) {
            if style.display != Display::None {
                self.note_images_of(element, style, ImageUse::Generated);
            }
        }
    }

    /// Those of `style`, `element`'s or a pseudo-element's of it, which
    /// shows its `content`'s as `content`. Not one that is set and came or
    /// failed: the style is laid out and painted with it.
    fn note_images_of(&mut self, element: NodeRef<'gc>, style: &ComputedStyle, content: ImageUse) {
        let ratio = self.device_pixel_ratio;
        let element = self.cx.node_id(element);
        let images = &mut self.images;
        let mut note = |url: &ImageUrl, shown_as: ImageUse| {
            let awaited = match url.image() {
                Some(image) => image.is_loading() && shown_as != ImageUse::Inherited,
                None => true,
            };
            if awaited {
                images.push(StyledImage {
                    element,
                    url: url.clone(),
                    shown_as,
                });
            }
        };
        for url in style.painted_image_urls(ratio) {
            note(url, ImageUse::Painted);
        }
        for url in style.mask_image_urls(ratio) {
            note(url, ImageUse::Mask);
        }
        for image in style.rare.content.images() {
            if let Some(url) = image.shown_url(ratio) {
                note(url, content);
            }
        }
        if let Some(url) = style.rare_inherited.list_style_image.shown_url(ratio) {
            let is_marker = content == ImageUse::Generated;
            note(
                url,
                if is_marker {
                    ImageUse::Generated
                } else {
                    ImageUse::Inherited
                },
            );
        }
    }

    fn record_container_unit_usage(
        &mut self,
        axes: ContainerUnitAxes,
        inline_owner: Option<NodeId>,
        block_owner: Option<NodeId>,
    ) {
        if !self.record_container_cache || axes.is_empty() {
            return;
        }
        if axes.has_inline()
            && let Some(owner) = inline_owner
            && let Some(state) = self.containers.get_mut(&owner)
        {
            state.referenced_units = state.referenced_units.union(ContainerUnitAxes::INLINE);
        }
        if axes.has_block()
            && let Some(owner) = block_owner
            && let Some(state) = self.containers.get_mut(&owner)
        {
            state.referenced_units = state.referenced_units.union(ContainerUnitAxes::BLOCK);
        }
    }

    /// `target` of `element` (it, or a pseudo-element of it) at its style
    /// change event, `base` by the cascade (`restyle` cascades it again):
    /// its style with its animations' values (`animation_style`), their
    /// events queued in its document. The animations that leave it
    /// (canceled, replaced, done) stay off it while script holds them.
    fn animate(
        &self,
        element: NodeRef<'gc>,
        target: TargetChange<'_>,
        base: Arc<ComputedStyle>,
        restyle: &dyn Restyle,
    ) -> Arc<ComputedStyle> {
        let cx = self.cx;
        let (style, sent, removed) = {
            let find = |name: &str| self.find_keyframes(element, name);
            cx.style_change_animations(element, target.pseudo, |slot, order| {
                if slot.is_none() && !animation_style::may_start(&base) {
                    return (base, Vec::new(), Vec::new());
                }
                let (mut sent, mut removed) = (Vec::new(), Vec::new());
                let style = animation_style::style_change(
                    slot,
                    StyleChange {
                        old: target.old,
                        base,
                        rendered: target.rendered,
                        moved: target.moved,
                        restyle,
                        find: &find,
                        before_registry: self.before_property_registry,
                        after_registry: self.property_registry,
                    },
                    &mut Timeline {
                        now: self.now,
                        order,
                        sent: &mut sent,
                        removed: &mut removed,
                    },
                );
                (style, sent, removed)
            })
        };
        if !sent.is_empty() {
            cx.queue_animation_events(element, target.pseudo, sent);
        }
        if !removed.is_empty() {
            cx.keep_detached_animations(cx.document_of(element), removed);
        }
        style
    }

    /// `element`'s pseudo-element `pseudo` is gone: its animations are
    /// canceled.
    fn forget_pseudo_animations(&self, element: NodeRef<'gc>, pseudo: PseudoId) {
        let now = self.now;
        let (sent, removed) = self
            .cx
            .style_change_animations(element, Some(pseudo), |slot, _| {
                let mut sent = Vec::new();
                let mut removed = Vec::new();
                if let Some(mut gone) = slot.take() {
                    gone.animations.cancel_all(now, &mut sent);
                    removed = gone.animations.take_removed();
                }
                (sent, removed)
            });
        if !sent.is_empty() {
            self.cx.queue_animation_events(element, Some(pseudo), sent);
        }
        if !removed.is_empty() {
            self.cx
                .keep_detached_animations(self.cx.document_of(element), removed);
        }
    }

    /// `element` at a frame where only its animations moved on (and they
    /// don't need the cascade): its base style and its pseudo-elements',
    /// with their values now; what changed written.
    fn sample_animations(
        &mut self,
        element: NodeRef<'gc>,
        old: Arc<ComputedStyle>,
        token: &mut LocalToken,
    ) -> Arc<ComputedStyle> {
        let now = self.now;
        let Some(sampled) = self.cx.read_animations(element, |targets| {
            targets.each_ref().map(|target| {
                target
                    .as_ref()
                    .map(|target| target.animations.apply(now, &target.base))
            })
        }) else {
            return old;
        };
        let [own, before, after, marker, backdrop] = sampled;
        let cx = self.cx;
        let written = cx.element_style_mut(element, token);
        let style = match own {
            Some(style) if style != *old => {
                let style = Arc::new(style);
                written.computed = Some(style.clone());
                // A keyframe's image is asked for once it is shown.
                self.note_images_of(element, &style, ImageUse::Content);
                Some(style)
            }
            _ => None,
        };
        let mut pseudo_changed = false;
        if let Some(pseudo) = written.pseudo.as_deref_mut() {
            for (slot, new) in [
                (&mut pseudo.before, before),
                (&mut pseudo.after, after),
                (&mut pseudo.marker, marker),
                (&mut pseudo.backdrop, backdrop),
            ] {
                if let (Some(old), Some(new)) = (slot.as_ref(), new)
                    && **old != new
                {
                    self.note_images_of(element, &new, ImageUse::Generated);
                    *slot = Some(Arc::new(new));
                    pseudo_changed = true;
                }
            }
        }
        if pseudo_changed {
            self.cx.set_pseudo_styles_changed(element);
        }
        match style {
            Some(style) => {
                self.cx.set_style_changed(element);
                style
            }
            None => old,
        }
    }

    /// The `@keyframes` named `name` that `element`'s `animation-name`
    /// finds (`find_keyframes`).
    fn find_keyframes(&self, element: NodeRef<'gc>, name: &str) -> Option<Arc<css::KeyframesRule>> {
        find_keyframes(self.cx, self.ua, self.shadow, self.author, element, name)
    }

    /// Collects the rule declaration blocks `element` matches (Blink's
    /// `ElementRuleCollector`'s matched rules) into `self.matched_rules` in
    /// `TARGETS`' order, each non-empty target sorted by `CascadePriority`.
    /// When `include_marker` is `false` (normal cascade), tree `::marker`
    /// buckets are deferred until `display == Display::ListItem` is known;
    /// `StyleEngine::explain` passes `include_marker = true`.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal collector threads provenance, pseudo flags, and style container targets"
    )]
    fn collect_rule_blocks(
        &mut self,
        element: NodeRef<'gc>,
        mut provenance: Option<&mut Vec<Provenance<'s>>>,
        include_marker: bool,
        include_backdrop: bool,
        direct_parent: Option<(NodeId, &ComputedStyle)>,
        pseudo_self_style: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
    ) -> (ElementKeys<'gc>, smallvec::SmallVec<[Source<'s, 'gc>; 4]>) {
        let mut matched_rules = std::mem::take(&mut self.matched_rules);
        for target in &mut matched_rules {
            target.clear();
        }
        let qname = self.cx.qualified_name(element).expect("an element");
        let qids = qname.ids();
        debug_assert_eq!(
            self.is_html_document,
            self.cx.is_html_document(self.cx.document_of(element))
        );
        let id = self
            .cx
            .attribute_value_by_id(element, names::ID)
            .map(|value| {
                let borrowed = value.borrow();
                (borrowed.addr(), name_hash(&borrowed.to_str()))
            });
        let classes = self.cx.class_names(element);
        let sources = self.sources(element);
        let any_author_attr = sources
            .iter()
            .any(|s| !std::ptr::eq(s.index, self.ua) && s.index.has_attr_selectors);
        let mut attr_bloom = 0u64;
        let mut attr_bits = 0u64;
        self.cx.for_each_attribute_local(element, |local| {
            // Skip hashing dynamic `data-*`/`aria-*`/etc. attributes when no
            // author/shadow index has subject attribute rules.
            if any_author_attr || rule_index::is_ua_subject_attribute(local) {
                let hash = names::lower_hash(local);
                attr_bloom |= attr_bloom_bits(hash);
                attr_bits |= attr_key_bit(hash);
            }
        });
        let keys = ElementKeys::new(
            qids.local,
            qids.namespace,
            self.is_html_document,
            id,
            classes,
            attr_bloom,
            attr_bits,
        );
        let ua_rules = self.ua.set.rules().len();
        let needs_flags = self.selector_flags == NeedsSelectorFlags::Yes;
        if needs_flags {
            let mut sink = DomSink::new(self.cx, element);
            for &source in &sources {
                let Source {
                    index,
                    which,
                    host,
                    slot,
                    tree_order,
                    first,
                    layer_map,
                    implicit_roots,
                    scope,
                } = source;
                let origin = if std::ptr::eq(index, self.ua) {
                    Origin::UserAgent
                } else {
                    Origin::Author
                };
                let first = if origin == Origin::UserAgent {
                    0
                } else {
                    ua_rules.saturating_add(first)
                };
                self.matching_with_sink(
                    element,
                    &keys,
                    index,
                    which,
                    host,
                    slot,
                    implicit_roots,
                    include_marker,
                    include_backdrop,
                    direct_parent,
                    pseudo_self_style,
                    token,
                    &mut sink,
                    |target, order, specificity, proximity, active| {
                        let target_blocks = &mut matched_rules[target_index(target)];
                        let layer_order = CascadeLayerMap::map_layer(layer_map, active.local_layer);
                        push_block(
                            |block| target_blocks.push(block),
                            origin,
                            tree_order,
                            false,
                            layer_order,
                            specificity,
                            proximity,
                            first.saturating_add(order),
                            &active.block,
                            BlockSource::Rule(&active.block),
                        );
                        if let Some(provenance) = provenance.as_deref_mut() {
                            provenance.push(Provenance {
                                tree: CascadePriority::tree(tree_order, false),
                                order: first.saturating_add(order),
                                index,
                                rule: order,
                                scope,
                            });
                        }
                    },
                );
            }
            sink.flush();
        } else {
            let mut sink = NoopSink;
            for &source in &sources {
                let Source {
                    index,
                    which,
                    host,
                    slot,
                    tree_order,
                    first,
                    layer_map,
                    implicit_roots,
                    scope,
                } = source;
                let origin = if std::ptr::eq(index, self.ua) {
                    Origin::UserAgent
                } else {
                    Origin::Author
                };
                let first = if origin == Origin::UserAgent {
                    0
                } else {
                    ua_rules.saturating_add(first)
                };
                self.matching_with_sink(
                    element,
                    &keys,
                    index,
                    which,
                    host,
                    slot,
                    implicit_roots,
                    include_marker,
                    include_backdrop,
                    direct_parent,
                    pseudo_self_style,
                    token,
                    &mut sink,
                    |target, order, specificity, proximity, active| {
                        let target_blocks = &mut matched_rules[target_index(target)];
                        let layer_order = CascadeLayerMap::map_layer(layer_map, active.local_layer);
                        push_block(
                            |block| target_blocks.push(block),
                            origin,
                            tree_order,
                            false,
                            layer_order,
                            specificity,
                            proximity,
                            first.saturating_add(order),
                            &active.block,
                            BlockSource::Rule(&active.block),
                        );
                        if let Some(provenance) = provenance.as_deref_mut() {
                            provenance.push(Provenance {
                                tree: CascadePriority::tree(tree_order, false),
                                order: first.saturating_add(order),
                                index,
                                rule: order,
                                scope,
                            });
                        }
                    },
                );
            }
        }
        for target in &mut matched_rules {
            if target.len() > 1 {
                target.sort_by_key(|(priority, ..)| *priority);
            }
        }
        self.matched_rules = matched_rules;
        (keys, sources)
    }

    /// Deferred `::marker` matching for elements whose own cascade produced
    /// `display: list-item`.
    fn collect_marker_blocks(
        &mut self,
        element: NodeRef<'gc>,
        keys: &ElementKeys<'gc>,
        sources: &[Source<'s, 'gc>],
        marker_blocks: &mut Vec<Block<'s>>,
        pseudo_self_style: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
    ) {
        let ua_rules = self.ua.set.rules().len();
        let needs_flags = self.selector_flags == NeedsSelectorFlags::Yes;
        if needs_flags {
            let mut sink = DomSink::new(self.cx, element);
            for &source in sources {
                if source.which != Which::Tree || source.index.marker.is_empty() {
                    continue;
                }
                let origin = if std::ptr::eq(source.index, self.ua) {
                    Origin::UserAgent
                } else {
                    Origin::Author
                };
                let first = if origin == Origin::UserAgent {
                    0
                } else {
                    ua_rules.saturating_add(source.first)
                };
                self.matching_with_sink(
                    element,
                    keys,
                    source.index,
                    Which::MarkerOnly,
                    source.host,
                    source.slot,
                    source.implicit_roots,
                    true,
                    false,
                    None,
                    pseudo_self_style,
                    token,
                    &mut sink,
                    |_target, order, specificity, proximity, active| {
                        let layer_order =
                            CascadeLayerMap::map_layer(source.layer_map, active.local_layer);
                        push_block(
                            |block| marker_blocks.push(block),
                            origin,
                            source.tree_order,
                            false,
                            layer_order,
                            specificity,
                            proximity,
                            first.saturating_add(order),
                            &active.block,
                            BlockSource::Rule(&active.block),
                        );
                    },
                );
            }
            sink.flush();
        } else {
            let mut sink = NoopSink;
            for &source in sources {
                if source.which != Which::Tree || source.index.marker.is_empty() {
                    continue;
                }
                let origin = if std::ptr::eq(source.index, self.ua) {
                    Origin::UserAgent
                } else {
                    Origin::Author
                };
                let first = if origin == Origin::UserAgent {
                    0
                } else {
                    ua_rules.saturating_add(source.first)
                };
                self.matching_with_sink(
                    element,
                    keys,
                    source.index,
                    Which::MarkerOnly,
                    source.host,
                    source.slot,
                    source.implicit_roots,
                    true,
                    false,
                    None,
                    pseudo_self_style,
                    token,
                    &mut sink,
                    |_target, order, specificity, proximity, active| {
                        let layer_order =
                            CascadeLayerMap::map_layer(source.layer_map, active.local_layer);
                        push_block(
                            |block| marker_blocks.push(block),
                            origin,
                            source.tree_order,
                            false,
                            layer_order,
                            specificity,
                            proximity,
                            first.saturating_add(order),
                            &active.block,
                            BlockSource::Rule(&active.block),
                        );
                    },
                );
            }
        }
        if marker_blocks.len() > 1 {
            marker_blocks.sort_by_key(|(priority, ..)| *priority);
        }
    }

    /// `element`'s computed style and its pseudo-elements' (Blink's
    /// `StyleResolver::ResolveStyle`): its rules matched once, each one
    /// counting for what it is for.
    #[expect(
        clippy::too_many_arguments,
        reason = "adds defer_container_pseudos and style container context without restructuring existing cascade callers"
    )]
    fn cascade(
        &mut self,
        element: NodeRef<'gc>,
        parents: Parents<'_>,
        is_root: bool,
        inline: Option<&Arc<CssPropertyValueSet>>,
        presentation: Option<&(Arc<CssPropertyValueSet>, Option<std::num::NonZeroU64>)>,
        change: Option<StyleChangeOf<'_>>,
        defer_container_pseudos: bool,
        pseudo_self_style: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
    ) -> (Arc<ComputedStyle>, PseudoStyles) {
        let (parent, layout_parent) = (parents.style, &**parents.layout);
        let in_top_layer = self.cx.is_in_top_layer(element);
        let inert = inert_override(
            self.cx,
            element,
            is_root,
            self.cx.topmost_modal_dialog(self.document),
        );
        let direct_parent = parents.element.map(|pid| (pid, &**parent));
        let (keys, sources) = self.collect_rule_blocks(
            element,
            None,
            false,
            in_top_layer,
            direct_parent,
            pseudo_self_style,
            token,
        );
        let mut matched = std::mem::take(&mut self.matched_rules);
        let mut merged_own: Blocks<'_>;
        let own_blocks: &[Block<'_>] = if inline.is_some() || presentation.is_some() {
            // `matched[0]` is already sorted by `CascadePriority`
            // (`collect_rule_blocks`). Collect the 1–3 element-own blocks in
            // ascending priority order and splice them directly without sorting.
            let mut extra: smallvec::SmallVec<[Block<'_>; 3]> = smallvec::SmallVec::new();
            // Author level, specificity 0, and before every rule: order 0 is a
            // UA rule's at most, and those are a level below.
            if let Some((hints, digest)) = presentation {
                let source = match digest {
                    Some(digest) => BlockSource::Hints(hints, digest.get()),
                    None => BlockSource::Own,
                };
                push_presentational_hints(|block| extra.push(block), hints, source);
            }
            if let Some(inline) = inline {
                push_block(
                    |block| extra.push(block),
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    CascadePriority::UNSCOPED_PROXIMITY,
                    0,
                    inline,
                    BlockSource::Own,
                );
            }
            debug_assert!(extra.is_sorted_by_key(|(priority, ..)| *priority));
            let base = &matched[0];
            merged_own = Blocks::with_capacity(base.len().saturating_add(extra.len()));
            let mut cursor = 0;
            for block in extra {
                let offset = base[cursor..].partition_point(|(priority, ..)| *priority < block.0);
                let next = cursor.saturating_add(offset);
                merged_own.extend_from_slice(&base[cursor..next]);
                merged_own.push(block);
                cursor = next;
            }
            merged_own.extend_from_slice(&base[cursor..]);
            debug_assert!(merged_own.is_sorted_by_key(|(priority, ..)| *priority));
            &merged_own
        } else {
            &matched[0]
        };
        // Its pseudo-elements inherit its own.
        let blocking_wheel = self.cx.has_own_blocking_wheel_listener(element);
        // The root's own `rem`/`r*` in `font-size` and `rlh` in `line-height`
        // must see the initial font metrics, never its previous computed style
        // (a root of `2rem` would double on every restyle).
        let own_env = if is_root {
            Environment {
                root_font: self.initial_root_font,
                ..self.env
            }
        } else {
            self.env
        };
        let own_root_source = (!is_root && !self.env.root_font.resolved)
            .then(|| {
                self.root_style
                    .as_ref()
                    .map(|s| (Arc::clone(&s.font), s.line_height))
            })
            .flatten();
        let (own_cq_sizes, own_cq_inline, own_cq_block) =
            container::resolve_container_unit_sizes(&self.active_containers, None);
        let own_cq_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let own_fonts = CascadeFonts {
            provider: self.font_metrics,
            root_source: own_root_source.as_ref().map(|(f, lh)| (&**f, *lh)),
            container_sizes: own_cq_sizes,
            container_units_used: Some(&own_cq_used),
            property_registry: self.active_property_registry(),
        };
        let own_cascade = Recascade {
            blocks: own_blocks,
            parent,
            layout_parent,
            is_root,
            env: &own_env,
            control: form_control(self.cx, element),
            applies: all_longhands,
            shared_parent: Some(parent),
            blocking_wheel,
            inert,
            in_top_layer,
            pseudo: None,
            fonts: own_fonts,
        };
        // With its animations' values, which its pseudo-elements inherit.
        let mut style = own_cascade.cascade(None, None, Some(&mut self.cache));
        // Its scrollbars' parts', before its animations, which are applied
        // to what it has without them at each frame to come.
        let scrollbars = self.webkit_scrollbars(element, &style, &sources, direct_parent, token);
        scrollbar_parts::set(&mut style, scrollbars.clone());
        // Neither it nor an ancestor is `display: none`.
        let element_rendered = change
            .as_ref()
            .is_some_and(|change| change.rendered && style.display != Display::None);
        let mut animated_own = false;
        let style = match &change {
            Some(change)
                if self.cx.element_has_animations(element)
                    || animation_style::may_start_change(
                        change.old,
                        &style,
                        element_rendered,
                        change.moved,
                        self.registry_changed(),
                        !self.property_registry.is_empty(),
                    ) =>
            {
                animated_own = true;
                self.animate(
                    element,
                    TargetChange {
                        pseudo: None,
                        old: change.old,
                        rendered: element_rendered,
                        moved: change.moved,
                    },
                    style,
                    &own_cascade,
                )
            }
            _ => style,
        };
        if animated_own && !self.has_animated_elements && self.cx.element_has_animations(element) {
            self.has_animated_elements = true;
        }
        let mut style = style;
        if animated_own && scrollbars.is_some() {
            scrollbar_parts::set(&mut style, scrollbars);
        }
        self.record_container_unit_usage(own_cq_used.get(), own_cq_inline, own_cq_block);
        // Once `:root` has its final style (including animations), update the
        // walk's `root_style` and `env.root_font`. Keep `env.root_font`
        // unresolved until a rule actually uses `rex`/`rcap`/`rch`/`ric`/`rlh`
        // so normal pages never trigger font loading during style.
        let root_pseudo_env;
        let pseudo_env: &Environment = if is_root {
            if change.is_some() {
                self.root_style = Some(style.clone());
            }
            let next_root_font = if self.root_font_metrics_used
                || self.env.root_font.resolved
                || style.has_root_font_metric_units()
            {
                compute_root_font(&style, self.font_metrics)
            } else if self.font_metrics.is_some() {
                RootFontMetrics::unresolved(style.font.size)
            } else {
                RootFontMetrics::fallback(style.font.size)
            };
            root_pseudo_env = Environment {
                root_font: next_root_font,
                ..self.env
            };
            if change.is_some() && self.env != root_pseudo_env {
                self.env = root_pseudo_env;
                self.cache.sync_environment(&self.env);
            }
            &root_pseudo_env
        } else {
            if change.is_some()
                && !self.env.root_font.resolved
                && style.has_root_font_metric_units()
                && let Some(root_style) = &self.root_style
            {
                self.env.root_font = compute_root_font(root_style, self.font_metrics);
                self.cache.sync_environment(&self.env);
            }
            &self.env
        };
        // If this element establishes a query container, or stylesheets contain
        // `@container style(...)` queries, its pseudo-elements (including
        // `::selection`) must query the element itself after its own computed
        // style is finalized; `restyle_element` handles them either immediately
        // or inside `recalc_container_subtree` after layout resolves its size.
        if defer_container_pseudos
            && (container::is_container_style(&style) || self.has_style_container_queries)
        {
            self.matched_rules = matched;
            return (style, PseudoStyles::default());
        }
        // Its `::selection`'s, from its own rules and its parent's (which it
        // has inherited); one no rule matches shares the parent's (Blink's
        // `ResolveHighlightStyles`).
        let mut style = style;
        let (pseudo_cq_sizes, pseudo_cq_inline, pseudo_cq_block) =
            container::resolve_container_unit_sizes(
                &self.active_containers,
                self.pseudo_self_container.as_ref(),
            );
        let pseudo_cq_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let selection = &matched[5];
        if !selection.is_empty() {
            let inherited = style.rare_inherited.highlight.clone();
            let selection_fonts = CascadeFonts {
                provider: self.font_metrics,
                root_source: (!pseudo_env.root_font.resolved)
                    .then(|| {
                        self.root_style
                            .as_deref()
                            .map(|s| (&*s.font, s.line_height))
                    })
                    .flatten(),
                container_sizes: pseudo_cq_sizes,
                container_units_used: Some(&pseudo_cq_used),
                property_registry: self.active_property_registry(),
            };
            let (highlight, variables) = cascade_highlight(
                selection,
                &style,
                inherited.as_deref(),
                pseudo_env,
                selection_fonts,
            );
            let style = Arc::make_mut(&mut style);
            style.rare_inherited_mut().highlight = Some(Arc::new(highlight));
            if variables.is_some() {
                style.rare_mut().highlight_variables = variables;
            }
        }
        let root_pseudo_env_opt = is_root.then_some(*pseudo_env);
        let mut pseudo_styles = PseudoStyles::default();
        let list_item = style.display == Display::ListItem;
        if list_item && !self.linear {
            let marker_self =
                pseudo_self_style.or_else(|| Some((self.cx.node_id(element), &*style)));
            self.collect_marker_blocks(
                element,
                &keys,
                &sources,
                &mut matched[3],
                marker_self,
                token,
            );
        }
        for (pseudo, blocks) in [
            (PseudoId::Before, matched[1].as_slice()),
            (PseudoId::After, matched[2].as_slice()),
            (PseudoId::Marker, matched[3].as_slice()),
            (PseudoId::Backdrop, matched[4].as_slice()),
        ] {
            let marker = pseudo == PseudoId::Marker;
            let backdrop = pseudo == PseudoId::Backdrop;
            if if marker {
                !list_item
            } else if backdrop {
                !in_top_layer
            } else {
                blocks.is_empty()
            } {
                continue;
            }
            let applies: fn(LonghandId) -> bool = if marker {
                LonghandId::applies_to_marker
            } else {
                all_longhands
            };
            // A `display: contents` element's pseudo-elements' boxes go where
            // its own would; `::backdrop` lives directly in the initial
            // containing block rather than its originating element's flex/grid
            // container.
            let pseudo_layout_parent = if backdrop {
                self.initial
            } else if style.display == Display::Contents {
                layout_parent
            } else {
                &*style
            };
            let current_pseudo_env: &Environment =
                root_pseudo_env_opt.as_ref().unwrap_or(&self.env);
            let use_pseudo_cache = root_pseudo_env_opt.as_ref().is_none_or(|e| *e == self.env);
            let pseudo_root_source = (!current_pseudo_env.root_font.resolved)
                .then(|| {
                    self.root_style
                        .as_ref()
                        .map(|s| (Arc::clone(&s.font), s.line_height))
                })
                .flatten();
            let pseudo_fonts = CascadeFonts {
                provider: self.font_metrics,
                root_source: pseudo_root_source.as_ref().map(|(f, lh)| (&**f, *lh)),
                container_sizes: pseudo_cq_sizes,
                container_units_used: Some(&pseudo_cq_used),
                property_registry: self.active_property_registry(),
            };
            let pseudo_cascade = Recascade {
                blocks,
                parent: &style,
                layout_parent: pseudo_layout_parent,
                is_root: false,
                env: current_pseudo_env,
                control: None,
                applies,
                shared_parent: None,
                blocking_wheel,
                inert: None,
                in_top_layer: backdrop,
                pseudo: Some(pseudo),
                fonts: pseudo_fonts,
            };
            let pseudo_cache = use_pseudo_cache.then_some(&mut self.cache);
            let mut pseudo_style = pseudo_cascade.cascade(None, None, pseudo_cache);
            // `attr()`'s values are the element's: after the matched
            // properties cache, which shares the rest.
            if let Content::Items { items, alt } = &pseudo_style.rare.content
                && items
                    .iter()
                    .any(|item| matches!(item, ContentItem::Attr { .. }))
            {
                let items =
                    resolve_content_attr_items(self.cx, element, items, &mut self.attr_names);
                let alt = alt.clone();
                Arc::make_mut(&mut pseudo_style).rare_mut().content = Content::Items { items, alt };
            }
            // A `::before` or `::after` with no `content` has no box: as if
            // it were not there.
            let mut animated_pseudo = false;
            if let Some(change) = &change {
                let rendered = element_rendered
                    && pseudo_style.display != Display::None
                    && (marker || backdrop || pseudo_style.rare.content != Content::None);
                let old = change.old_pseudo.and_then(|old| old.get(pseudo));
                if self.cx.element_has_pseudo_animations(element)
                    || animation_style::may_start_change(
                        old,
                        &pseudo_style,
                        rendered,
                        change.moved,
                        self.registry_changed(),
                        !self.property_registry.is_empty(),
                    )
                {
                    animated_pseudo = true;
                    pseudo_style = self.animate(
                        element,
                        TargetChange {
                            pseudo: Some(pseudo),
                            old,
                            rendered,
                            moved: change.moved,
                        },
                        pseudo_style,
                        &pseudo_cascade,
                    );
                }
            }
            if animated_pseudo
                && !self.has_animated_elements
                && self.cx.element_has_animations(element)
            {
                self.has_animated_elements = true;
            }
            if change.is_some()
                && !self.env.root_font.resolved
                && pseudo_style.has_root_font_metric_units()
                && let Some(root_style) = &self.root_style
            {
                self.env.root_font = compute_root_font(root_style, self.font_metrics);
                self.cache.sync_environment(&self.env);
            }
            let slot = match pseudo {
                PseudoId::Before => &mut pseudo_styles.before,
                PseudoId::After => &mut pseudo_styles.after,
                PseudoId::Marker => &mut pseudo_styles.marker,
                PseudoId::Backdrop => &mut pseudo_styles.backdrop,
            };
            *slot = Some(pseudo_style);
        }
        // A pseudo-element no longer there: its animations are canceled.
        if change.is_some() && self.cx.element_has_pseudo_animations(element) {
            for pseudo in [
                PseudoId::Before,
                PseudoId::After,
                PseudoId::Marker,
                PseudoId::Backdrop,
            ] {
                if pseudo_styles.get(pseudo).is_none() {
                    self.forget_pseudo_animations(element, pseudo);
                }
            }
        }
        self.record_container_unit_usage(pseudo_cq_used.get(), pseudo_cq_inline, pseudo_cq_block);
        self.matched_rules = matched;
        (style, pseudo_styles)
    }

    /// The indexes `element` matches, in cascade order: the UA's; its tree
    /// scope's (the document's, or its shadow tree's sheets', for which
    /// the host is that tree's; a `<use>`'s copy's, its `<use>`'s); the `::slotted()` rules of each slot's
    /// tree it is assigned through, the nearest first; a host's own shadow
    /// tree's `:host` rules.
    fn sources(&self, element: NodeRef<'gc>) -> smallvec::SmallVec<[Source<'s, 'gc>; 4]> {
        let cx = self.cx;
        let scope = |root| {
            self.shadow
                .get(cx.node_id(root))
                .map_or(&[][..], |scope| &scope.indexes[..])
        };
        let mut sources = smallvec::smallvec![Source {
            index: self.ua,
            which: Which::Tree,
            host: None,
            slot: None,
            tree_order: 0,
            first: 0,
            layer_map: None,
            implicit_roots: None,
            scope: None,
        }];
        let tree = |index: &'s RuleIndex,
                    first,
                    layer_map: Option<&'s [u16]>,
                    implicit_roots: Option<&'s [ImplicitScopeRoot<NodeId>]>,
                    which,
                    host,
                    slot,
                    tree_order,
                    root: Option<NodeRef<'gc>>| {
            Source {
                index,
                which,
                host,
                slot,
                tree_order,
                first,
                layer_map,
                implicit_roots,
                scope: root.map(|root| cx.node_id(root)),
            }
        };
        // An element of a `<use>`'s copy matches the rules of the tree of
        // the `<use>` outside any copy, as itself (Blink's
        // `ScopedStyleResolverFor`, its corresponding element's tree).
        let scoped = cx.outermost_use(element).unwrap_or(element);
        match cx.containing_shadow_root(scoped) {
            None => sources.extend(self.author.iter().map(|entry| {
                tree(
                    &entry.index,
                    entry.first,
                    entry.layer_map.as_deref(),
                    entry.implicit_roots.as_deref(),
                    Which::Tree,
                    None,
                    None,
                    0,
                    None,
                )
            })),
            Some(root) => {
                let host = cx.shadow_host(root);
                sources.extend(scope(root).iter().map(|entry| {
                    tree(
                        &entry.index,
                        entry.first,
                        entry.layer_map.as_deref(),
                        entry.implicit_roots.as_deref(),
                        Which::Tree,
                        host,
                        None,
                        0,
                        Some(root),
                    )
                }));
                // A part of a UA shadow tree: its host's tree's rules for
                // it, the UA's and the author's (css-scoping: the host's
                // tree's context, before its own).
                if let Some(control) = host.filter(|_| cx.shadow_pseudo_id(element).is_some()) {
                    sources.push(tree(
                        self.ua,
                        0,
                        None,
                        None,
                        Which::Part,
                        None,
                        None,
                        0,
                        None,
                    ));
                    match cx.containing_shadow_root(control) {
                        None => sources.extend(self.author.iter().map(|entry| {
                            tree(
                                &entry.index,
                                entry.first,
                                entry.layer_map.as_deref(),
                                entry.implicit_roots.as_deref(),
                                Which::Part,
                                None,
                                None,
                                0,
                                None,
                            )
                        })),
                        Some(outer) => {
                            let outer_host = cx.shadow_host(outer);
                            sources.extend(scope(outer).iter().map(|entry| {
                                tree(
                                    &entry.index,
                                    entry.first,
                                    entry.layer_map.as_deref(),
                                    entry.implicit_roots.as_deref(),
                                    Which::Part,
                                    outer_host,
                                    None,
                                    0,
                                    Some(outer),
                                )
                            }));
                        }
                    }
                }
            }
        }
        let mut tree_order = 1u32;
        let mut at = element;
        while let Some(slot) = cx.assigned_slot(at) {
            if let Some(root) = cx.containing_shadow_root(slot) {
                let host = cx.shadow_host(root);
                sources.extend(scope(root).iter().map(|entry| {
                    tree(
                        &entry.index,
                        entry.first,
                        entry.layer_map.as_deref(),
                        entry.implicit_roots.as_deref(),
                        Which::Slotted,
                        host,
                        Some(slot),
                        tree_order,
                        Some(root),
                    )
                }));
            }
            tree_order = tree_order.saturating_add(1);
            at = slot;
        }
        if let Some(root) = cx.shadow_root(element) {
            sources.extend(scope(root).iter().map(|entry| {
                tree(
                    &entry.index,
                    entry.first,
                    entry.layer_map.as_deref(),
                    entry.implicit_roots.as_deref(),
                    Which::Host,
                    Some(element),
                    None,
                    tree_order,
                    Some(root),
                )
            }));
        }
        sources
    }

    /// The value of `element`'s attribute `name` in no namespace, empty if
    /// it has none (`attr()`).
    /// The attribute `attr(name)` reads of `element`: `name` in ASCII
    /// lowercase for an HTML element in an HTML document, as attribute
    /// names are there (Blink's `CSSAttrValue` lookup). Not an XHTML one,
    /// which machopo parses as HTML but Chrome as XML (`text/html` alone).
    /// Each rule of `index` that `element` matches, for the element itself
    /// or one of its pseudo-elements: what it is for, its order in the
    /// index, its most specific matching selector's specificity and the
    /// rule (Blink's `ElementRuleCollector`). `which` of its rules: those
    /// of the element's own tree (`Tree` / deferred `MarkerOnly`), the `:host`
    /// ones (`element` is `host`, featureless to them: no ancestors or siblings
    /// there), the `::slotted()` ones, or UA shadow parts (`Part`); `host` is
    /// that of the shadow tree whose rules they are.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal collector threads element keys, source metadata, scope roots, and generic MatchSink"
    )]
    fn matching_with_sink<S: MatchSink<DomMatchElement<'a, 'gc>>>(
        &mut self,
        element: NodeRef<'gc>,
        keys: &ElementKeys<'gc>,
        index: &'s RuleIndex,
        which: Which,
        host: Option<NodeRef<'gc>>,
        slot: Option<NodeRef<'gc>>,
        implicit_roots: Option<&'s [ImplicitScopeRoot<NodeId>]>,
        include_marker: bool,
        include_backdrop: bool,
        direct_parent: Option<(NodeId, &ComputedStyle)>,
        pseudo_self_style: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
        sink: &mut S,
        mut found: impl FnMut(Target, usize, u32, u16, &'s ActiveRule),
    ) {
        let is_quirks = self.quirks;
        let quirks = if is_quirks {
            SelectorsQuirksMode::Quirks
        } else {
            SelectorsQuirksMode::NoQuirks
        };
        let current_host = host.map(|host| selectors::OpaqueElement::new(host.into_ref()));
        let rules = index.set.rules();
        let implicit_key = implicit_roots.map_or(0, |r| r.as_ptr().addr());

        // Linear testing mode: evaluate every selector of every rule in full.
        if which == Which::Tree && self.linear {
            let cx = self.cx;
            let serial = self.serial;
            let host_id = host.map(DomMatchElement::node_id_addr);
            let dom_elem = DomMatchElement::new(cx, element);
            let resolve_implicit = |sheet_idx: u32| -> ImplicitScopeRoot<usize> {
                resolve_dom_implicit_root(cx, implicit_roots, sheet_idx)
            };
            let matched = StyleElement {
                cx,
                node: element,
                serial,
                shadow_pseudo: false,
                selection: false,
                #[cfg(debug_assertions)]
                verify_only: false,
            };
            for (rule_index, active) in rules.iter().enumerate() {
                let scope_id = index.set.rule_scope_id(rule_index);
                let scope_acts: smallvec::SmallVec<[scope::ScopeActivation<usize>; 4]> =
                    if scope_id != 0 {
                        let mut scope_match_ctx = MatchContext {
                            is_html_document: self.is_html_document,
                            is_quirks,
                            has_forced_pseudo_classes: self.has_forced_pseudo_classes,
                            mode: MatchMode::Normal,
                            current_host: host_id,
                            featureless: false,
                            scope_element: None,
                            in_scope_prelude: false,
                            relative_anchor: None,
                            nesting_level: 0,
                            subject_id: Some(DomMatchElement::node_id_addr(element)),
                            subject_keys: Some(keys),
                            caches: &mut self.match_caches,
                        };
                        let selector_flags = self.selector_flags;
                        let fallback_caches = &mut self.fallback_caches;
                        let acts = self.scope_frame.activations(
                            dom_elem,
                            0,
                            false,
                            index,
                            scope_id,
                            implicit_key,
                            &resolve_implicit,
                            &mut scope_match_ctx,
                            sink,
                            |list, cand_elem, s_id, feat| {
                                fallback_match_prelude(
                                    cx,
                                    serial,
                                    quirks,
                                    selector_flags,
                                    current_host,
                                    fallback_caches,
                                    list,
                                    cand_elem.node,
                                    s_id,
                                    feat,
                                )
                            },
                        );
                        if acts.is_empty() {
                            continue;
                        }
                        acts.iter().copied().collect()
                    } else {
                        smallvec::SmallVec::new()
                    };
                let (caches, pseudo_caches) = self
                    .fallback_caches
                    .get_or_insert_with(|| (SelectorCaches::default(), SelectorCaches::default()));
                let mut context = MatchingContext::new(
                    MatchingMode::Normal,
                    None,
                    caches,
                    quirks,
                    self.selector_flags,
                    MatchingForInvalidation::No,
                );
                let mut pseudo_context = MatchingContext::new(
                    MatchingMode::ForStatelessPseudoElement,
                    None,
                    pseudo_caches,
                    quirks,
                    self.selector_flags,
                    MatchingForInvalidation::No,
                );
                for context in [&mut context, &mut pseudo_context] {
                    context.current_host = current_host;
                    context.featureless = false;
                }
                let query_id = index.set.container_query_id(rule_index);
                let mut best: [Option<(u32, u16)>; 6] = [None; 6];
                let mut pending_sels: smallvec::SmallVec<[(usize, usize); 4]> =
                    smallvec::SmallVec::new();
                for (at, selector) in index
                    .set
                    .rule_selectors(rule_index)
                    .slice()
                    .iter()
                    .enumerate()
                {
                    let target = match selector.pseudo_element() {
                        None => Target::Element,
                        Some(pseudo) if pseudo.shadow_pseudo_id().is_some() => continue,
                        Some(PseudoElement::Selection) => Target::Selection,
                        Some(pseudo) => match pseudo.id() {
                            Some(id) => Target::Pseudo(id),
                            None => continue,
                        },
                    };
                    let (ctx, matched_as) = match target {
                        Target::Element => (&mut context, matched),
                        Target::Selection => (
                            &mut context,
                            StyleElement {
                                selection: true,
                                ..matched
                            },
                        ),
                        Target::Pseudo(_) => (&mut pseudo_context, matched),
                    };
                    let matched_prox = if scope_id == 0 {
                        ctx.scope_element = None;
                        self.matched = self.matched.wrapping_add(1);
                        matches_selector(selector, 0, None, &matched_as, ctx)
                            .then_some(CascadePriority::UNSCOPED_PROXIMITY)
                    } else {
                        let mut found_prox = None;
                        for act in &scope_acts {
                            ctx.scope_element = opaque_in_chain(cx, element, act.root);
                            self.matched = self.matched.wrapping_add(1);
                            if matches_selector(selector, 0, None, &matched_as, ctx) {
                                found_prox = Some(CascadePriority::proximity(act.hops));
                                break;
                            }
                        }
                        ctx.scope_element = None;
                        found_prox
                    };
                    if let Some(proximity) = matched_prox {
                        let slot_best = &mut best[target_index(target)];
                        *slot_best = (*slot_best).max(Some((selector.specificity(), proximity)));
                        if self.matched_selectors.is_some() {
                            pending_sels.push((at, target_index(target)));
                        }
                    }
                }
                for (target, entry) in TARGETS.into_iter().zip(best) {
                    if let Some((specificity, proximity)) = entry {
                        let container_ok = match query_id {
                            None => true,
                            Some(qid) => {
                                let (self_c, direct_style) = if target == Target::Element {
                                    (None, direct_parent)
                                } else {
                                    (self.pseudo_self_container.as_ref(), pseudo_self_style)
                                };
                                let mut eval_cx = container::EvalContext {
                                    cx: self.cx,
                                    token,
                                    env: &self.env,
                                    font_metrics: self.font_metrics,
                                    root_style: self.root_style.as_deref(),
                                    property_registry: self.property_registry,
                                    viewport_used: &mut self.viewport_used,
                                    font_metrics_used: &mut self.font_metrics_used,
                                    root_font_metrics_used: &mut self.root_font_metrics_used,
                                };
                                container::evaluate_container_chain(
                                    &index.set,
                                    qid,
                                    &self.active_containers,
                                    self_c,
                                    direct_style,
                                    self.containers,
                                    &mut self.anon_style_cache,
                                    self.record_container_cache,
                                    &mut eval_cx,
                                )
                            }
                        };
                        if container_ok {
                            if let Some(found_sels) = &mut self.matched_selectors {
                                let t_idx = target_index(target);
                                for &(at, sel_target) in &pending_sels {
                                    if sel_target == t_idx {
                                        found_sels.push((index, rule_index, at, sel_target));
                                    }
                                }
                            }
                            found(target, rule_index, specificity, proximity, active);
                        }
                    }
                }
            }
            return;
        }

        // Split borrows so the bucket visitor can read `bloom` and update
        // `matched_count`, `fallback_count`, `matched_selectors`,
        // `matched_multi`, `scope_frame`, and `match_ctx` without copying
        // candidates.
        let cx = self.cx;
        let serial = self.serial;
        let bloom = &self.bloom;
        let selector_flags = self.selector_flags;
        let mut matched_count = self.matched;
        let mut fallback_count = self.fallback_matched;
        let mut matched_selectors = self.matched_selectors.take();
        let mut matched_multi = std::mem::take(&mut self.matched_multi);
        matched_multi.clear();
        let mut needs_merge = false;
        let active_containers = &self.active_containers;
        let pseudo_self_container = self.pseudo_self_container.as_ref();
        let record_container_cache = self.record_container_cache;
        let eval_env = &self.env;
        let eval_font_metrics = self.font_metrics;
        let eval_root_style = self.root_style.as_deref();
        let eval_property_registry = self.property_registry;
        let mut viewport_used = self.viewport_used;
        let mut font_metrics_used = self.font_metrics_used;
        let mut root_font_metrics_used = self.root_font_metrics_used;
        let containers = &mut *self.containers;
        let anon_style_cache = &mut self.anon_style_cache;
        let scope_frame = &mut self.scope_frame;

        let dom_elem = DomMatchElement::new(cx, element);
        let host_id = host.map(DomMatchElement::node_id_addr);
        let scope_start: Option<(DomMatchElement<'a, 'gc>, u32, bool)> = match which {
            Which::Tree | Which::MarkerOnly => Some((dom_elem, 0, false)),
            Which::Host => Some((dom_elem, 0, true)),
            Which::Slotted => slot.map(|s| (DomMatchElement::new(cx, s), 1, false)),
            Which::Part => dom_elem.containing_shadow_host().map(|h| (h, 0, false)),
        };
        let resolve_implicit = |sheet_idx: u32| -> ImplicitScopeRoot<usize> {
            resolve_dom_implicit_root(cx, implicit_roots, sheet_idx)
        };
        let mut match_ctx = MatchContext {
            is_html_document: self.is_html_document,
            is_quirks,
            has_forced_pseudo_classes: self.has_forced_pseudo_classes,
            mode: MatchMode::Normal,
            current_host: host_id,
            featureless: which == Which::Host,
            scope_element: None,
            in_scope_prelude: false,
            relative_anchor: None,
            nesting_level: 0,
            subject_id: Some(DomMatchElement::node_id_addr(element)),
            subject_keys: Some(keys),
            caches: &mut self.match_caches,
        };
        let fallback_caches = &mut self.fallback_caches;
        let is_tree_or_marker = matches!(which, Which::Tree | Which::MarkerOnly);
        let style_elem = StyleElement {
            cx,
            node: element,
            serial,
            shadow_pseudo: which == Which::Part,
            selection: false,
            #[cfg(debug_assertions)]
            verify_only: false,
        };

        // Whole-index early rejection: when every rule in `index` lives under
        // one common outermost `@scope`, skip all bucket lookups if this
        // element is outside that scope (Blink's `StyleScopeFrame` fast reject).
        if let Some(outer_scope_id) = index.set.single_outer_scope() {
            let active = scope_start.is_some_and(|(start_el, init_hops, init_feat)| {
                !scope_frame
                    .activations(
                        start_el,
                        init_hops,
                        init_feat,
                        index,
                        outer_scope_id,
                        implicit_key,
                        &resolve_implicit,
                        &mut match_ctx,
                        sink,
                        |list, cand_elem, s_id, feat| {
                            fallback_match_prelude(
                                cx,
                                serial,
                                quirks,
                                selector_flags,
                                current_host,
                                fallback_caches,
                                list,
                                cand_elem.node,
                                s_id,
                                feat,
                            )
                        },
                    )
                    .is_empty()
            });
            if !active {
                self.matched = matched_count;
                self.fallback_matched = fallback_count;
                self.matched_selectors = matched_selectors;
                self.matched_multi = matched_multi;
                self.viewport_used = viewport_used;
                self.font_metrics_used = font_metrics_used;
                self.root_font_metrics_used = root_font_metrics_used;
                return;
            }
        }

        let missing_bloom = !keys.element_bloom;
        let mut offer_bucket = |entries: &[HotEntry], probe: BucketProbe| {
            for &hot in entries {
                if hot.subject_bloom & missing_bloom != 0 {
                    #[cfg(debug_assertions)]
                    {
                        let cold = index.cold(hot);
                        let selector = &index.set.rule_selectors(cold.rule as usize).slice()
                            [cold.selector as usize];
                        let target = TARGETS[usize::from(cold.target)];
                        let dbg_scope = (index.set.rule_scope_id(cold.rule as usize) != 0)
                            .then(|| selectors::OpaqueElement::new(element.into_ref()));
                        debug_assert!(
                            !debug_matches_selector(
                                style_elem,
                                selector,
                                target,
                                quirks,
                                current_host,
                                which == Which::Host,
                                dbg_scope,
                            ),
                            "subject_bloom falsely rejected a matching selector"
                        );
                    }
                    continue;
                }
                if is_tree_or_marker && !hot.matches_namespace(keys) {
                    #[cfg(debug_assertions)]
                    {
                        let cold = index.cold(hot);
                        let selector = &index.set.rule_selectors(cold.rule as usize).slice()
                            [cold.selector as usize];
                        let target = TARGETS[usize::from(cold.target)];
                        let dbg_scope = (index.set.rule_scope_id(cold.rule as usize) != 0)
                            .then(|| selectors::OpaqueElement::new(element.into_ref()));
                        debug_assert!(
                            !debug_matches_selector(
                                style_elem,
                                selector,
                                target,
                                quirks,
                                current_host,
                                false,
                                dbg_scope,
                            ),
                            "HotEntry namespace check falsely rejected a matching selector"
                        );
                    }
                    continue;
                }
                // The filter has the element's ancestors in the flat tree:
                // more than its tree's, never fewer, and those a slot's tree
                // (`::slotted()`) or a host's (`:host`) asks of too.
                if !bloom.might_contain_all(hot.ancestor_hashes) {
                    continue;
                }
                let cold = index.cold(hot);
                let target = TARGETS[usize::from(cold.target)];
                let scope_id = index.set.rule_scope_id(cold.rule as usize);
                let matched_proximity: Option<u16> = if scope_id == 0 {
                    let did_match = if is_tree_or_marker
                        && let Some(covered_match) =
                            cold.eval_covered(keys, is_quirks, probe, |str_idx| {
                                let expected = &index.bytecode.strings[str_idx as usize].text;
                                cx.attribute_value_by_id(element, names::ID)
                                    .is_some_and(|v| {
                                        v.borrow().to_str().eq_ignore_ascii_case(expected)
                                    })
                            }) {
                        #[cfg(debug_assertions)]
                        {
                            let selector = &index.set.rule_selectors(cold.rule as usize).slice()
                                [cold.selector as usize];
                            debug_assert_eq!(
                                covered_match,
                                debug_matches_selector(
                                    style_elem,
                                    selector,
                                    target,
                                    quirks,
                                    current_host,
                                    false,
                                    None,
                                ),
                                "covered shortcut diverged from matches_selector"
                            );
                        }
                        covered_match
                    } else if cold.has_bytecode() {
                        let (start, end) = cold.bytecode_range();
                        let skip_first =
                            which == Which::Tree && cold.can_skip_first_op(probe, is_quirks);
                        match_ctx.mode = if which == Which::Part {
                            MatchMode::ShadowPart
                        } else {
                            match target {
                                Target::Element => MatchMode::Normal,
                                Target::Selection => MatchMode::Selection,
                                Target::Pseudo(_) => MatchMode::ForStatelessPseudoElement,
                            }
                        };
                        match_ctx.featureless = which == Which::Host;
                        match_ctx.scope_element = None;
                        matched_count = matched_count.wrapping_add(1);
                        let bytecode_matched = match_compiled(
                            &index.bytecode,
                            start,
                            end,
                            skip_first,
                            dom_elem,
                            &mut match_ctx,
                            sink,
                        );
                        #[cfg(debug_assertions)]
                        {
                            let selector = &index.set.rule_selectors(cold.rule as usize).slice()
                                [cold.selector as usize];
                            debug_assert_eq!(
                                bytecode_matched,
                                debug_matches_selector(
                                    style_elem,
                                    selector,
                                    target,
                                    quirks,
                                    current_host,
                                    which == Which::Host,
                                    None,
                                ),
                                "bytecode matcher diverged from matches_selector"
                            );
                        }
                        bytecode_matched
                    } else {
                        // Cold fallback (e.g. a selector exceeding u16 bytecode length).
                        fallback_count = fallback_count.wrapping_add(1);
                        matched_count = matched_count.wrapping_add(1);
                        let (caches, pseudo_caches) = fallback_caches.get_or_insert_with(|| {
                            (SelectorCaches::default(), SelectorCaches::default())
                        });
                        let selector = &index.set.rule_selectors(cold.rule as usize).slice()
                            [cold.selector as usize];
                        let (mode, sel_caches, matched_as) = match target {
                            Target::Element => (MatchingMode::Normal, caches, style_elem),
                            Target::Selection => (
                                MatchingMode::Normal,
                                caches,
                                StyleElement {
                                    selection: true,
                                    ..style_elem
                                },
                            ),
                            Target::Pseudo(_) => (
                                MatchingMode::ForStatelessPseudoElement,
                                pseudo_caches,
                                style_elem,
                            ),
                        };
                        let mut ctx = MatchingContext::new(
                            mode,
                            None,
                            sel_caches,
                            quirks,
                            selector_flags,
                            MatchingForInvalidation::No,
                        );
                        ctx.current_host = current_host;
                        ctx.featureless = which == Which::Host;
                        matches_selector(selector, 0, None, &matched_as, &mut ctx)
                    };
                    did_match.then_some(CascadePriority::UNSCOPED_PROXIMITY)
                } else {
                    // Scoped rule: evaluate active scoping roots closest-first
                    // and stop at the first activation where the selector matches.
                    let Some((start_el, init_hops, init_feat)) = scope_start else {
                        continue;
                    };
                    let acts = scope_frame.activations(
                        start_el,
                        init_hops,
                        init_feat,
                        index,
                        scope_id,
                        implicit_key,
                        &resolve_implicit,
                        &mut match_ctx,
                        sink,
                        |list, cand_elem, s_id, feat| {
                            fallback_match_prelude(
                                cx,
                                serial,
                                quirks,
                                selector_flags,
                                current_host,
                                fallback_caches,
                                list,
                                cand_elem.node,
                                s_id,
                                feat,
                            )
                        },
                    );
                    if acts.is_empty() {
                        continue;
                    }
                    let mut found_prox = None;
                    if cold.has_bytecode() {
                        let (start, end) = cold.bytecode_range();
                        let skip_first =
                            which == Which::Tree && cold.can_skip_first_op(probe, is_quirks);
                        match_ctx.mode = if which == Which::Part {
                            MatchMode::ShadowPart
                        } else {
                            match target {
                                Target::Element => MatchMode::Normal,
                                Target::Selection => MatchMode::Selection,
                                Target::Pseudo(_) => MatchMode::ForStatelessPseudoElement,
                            }
                        };
                        match_ctx.featureless = which == Which::Host;
                        for act in acts {
                            match_ctx.scope_element = Some(act.root);
                            matched_count = matched_count.wrapping_add(1);
                            let bytecode_matched = match_compiled(
                                &index.bytecode,
                                start,
                                end,
                                skip_first,
                                dom_elem,
                                &mut match_ctx,
                                sink,
                            );
                            #[cfg(debug_assertions)]
                            {
                                let selector =
                                    &index.set.rule_selectors(cold.rule as usize).slice()
                                        [cold.selector as usize];
                                let dbg_scope = opaque_in_chain(cx, start_el.node, act.root);
                                debug_assert_eq!(
                                    bytecode_matched,
                                    debug_matches_selector(
                                        style_elem,
                                        selector,
                                        target,
                                        quirks,
                                        current_host,
                                        which == Which::Host,
                                        dbg_scope,
                                    ),
                                    "scoped bytecode matcher diverged from matches_selector"
                                );
                            }
                            if bytecode_matched {
                                found_prox = Some(CascadePriority::proximity(act.hops));
                                break;
                            }
                        }
                        match_ctx.scope_element = None;
                    } else {
                        let (caches, pseudo_caches) = fallback_caches.get_or_insert_with(|| {
                            (SelectorCaches::default(), SelectorCaches::default())
                        });
                        let selector = &index.set.rule_selectors(cold.rule as usize).slice()
                            [cold.selector as usize];
                        let (mode, sel_caches, matched_as) = match target {
                            Target::Element => (MatchingMode::Normal, caches, style_elem),
                            Target::Selection => (
                                MatchingMode::Normal,
                                caches,
                                StyleElement {
                                    selection: true,
                                    ..style_elem
                                },
                            ),
                            Target::Pseudo(_) => (
                                MatchingMode::ForStatelessPseudoElement,
                                pseudo_caches,
                                style_elem,
                            ),
                        };
                        let mut ctx = MatchingContext::new(
                            mode,
                            None,
                            sel_caches,
                            quirks,
                            selector_flags,
                            MatchingForInvalidation::No,
                        );
                        ctx.current_host = current_host;
                        ctx.featureless = which == Which::Host;
                        for act in acts {
                            fallback_count = fallback_count.wrapping_add(1);
                            matched_count = matched_count.wrapping_add(1);
                            ctx.scope_element = opaque_in_chain(cx, start_el.node, act.root);
                            if matches_selector(selector, 0, None, &matched_as, &mut ctx) {
                                found_prox = Some(CascadePriority::proximity(act.hops));
                                break;
                            }
                        }
                    }
                    found_prox
                };
                let Some(proximity) = matched_proximity else {
                    continue;
                };
                let container_ok =
                    if let Some(qid) = index.set.container_query_id(cold.rule as usize) {
                        let (self_c, direct_style) = if target == Target::Element {
                            (None, direct_parent)
                        } else {
                            (pseudo_self_container, pseudo_self_style)
                        };
                        let mut eval_cx = container::EvalContext {
                            cx,
                            token,
                            env: eval_env,
                            font_metrics: eval_font_metrics,
                            root_style: eval_root_style,
                            property_registry: eval_property_registry,
                            viewport_used: &mut viewport_used,
                            font_metrics_used: &mut font_metrics_used,
                            root_font_metrics_used: &mut root_font_metrics_used,
                        };
                        container::evaluate_container_chain(
                            &index.set,
                            qid,
                            active_containers,
                            self_c,
                            direct_style,
                            containers,
                            anon_style_cache,
                            record_container_cache,
                            &mut eval_cx,
                        )
                    } else {
                        true
                    };
                if container_ok {
                    if let Some(found_sels) = &mut matched_selectors {
                        found_sels.push((
                            index,
                            cold.rule as usize,
                            cold.selector as usize,
                            usize::from(cold.target),
                        ));
                    }
                    if !cold.is_multi_selector() {
                        found(
                            target,
                            cold.rule as usize,
                            cold.specificity,
                            proximity,
                            &rules[cold.rule as usize],
                        );
                    } else if !needs_merge {
                        if let Some(existing) = matched_multi
                            .iter_mut()
                            .find(|(t, r, _, _)| *t == cold.target && *r == cold.rule)
                        {
                            if (cold.specificity, proximity) > (existing.2, existing.3) {
                                existing.2 = cold.specificity;
                                existing.3 = proximity;
                            }
                        } else {
                            matched_multi.push((
                                cold.target,
                                cold.rule,
                                cold.specificity,
                                proximity,
                            ));
                            if matched_multi.len() > 16 {
                                needs_merge = true;
                            }
                        }
                    } else {
                        matched_multi.push((cold.target, cold.rule, cold.specificity, proximity));
                    }
                }
            }
        };

        match which {
            Which::Tree => {
                index.for_each_tree_bucket(
                    keys,
                    is_quirks,
                    |visit_attr| cx.for_each_attribute_local(element, visit_attr),
                    &mut offer_bucket,
                );
                if !index.selection.is_empty() {
                    offer_bucket(&index.selection, BucketProbe::Other);
                }
                if include_marker && !index.marker.is_empty() {
                    offer_bucket(&index.marker, BucketProbe::Other);
                }
                if include_backdrop && !index.backdrop.is_empty() {
                    offer_bucket(&index.backdrop, BucketProbe::Other);
                }
                if !index.fullscreen.is_empty() && cx.is_fullscreen(element) {
                    offer_bucket(&index.fullscreen, BucketProbe::Other);
                }
            }
            Which::MarkerOnly => {
                if !index.marker.is_empty() {
                    offer_bucket(&index.marker, BucketProbe::Other);
                }
            }
            Which::Host => offer_bucket(&index.host, BucketProbe::Other),
            Which::Slotted => offer_bucket(&index.slotted, BucketProbe::Other),
            Which::Part => {
                let rules = cx
                    .shadow_pseudo_id(element)
                    .and_then(|id| index.parts.get(&*id.to_str()));
                if let Some(rules) = rules {
                    offer_bucket(rules, BucketProbe::Other);
                }
            }
        }

        if !matched_multi.is_empty() {
            if needs_merge {
                matched_multi.sort_unstable_by_key(|&(t, r, _, _)| (r, t));
                let mut write = 0usize;
                for read in 0..matched_multi.len() {
                    let item = matched_multi[read];
                    if let Some(prev_idx) = write.checked_sub(1)
                        && matched_multi[prev_idx].0 == item.0
                        && matched_multi[prev_idx].1 == item.1
                    {
                        if (item.2, item.3) > (matched_multi[prev_idx].2, matched_multi[prev_idx].3)
                        {
                            matched_multi[prev_idx].2 = item.2;
                            matched_multi[prev_idx].3 = item.3;
                        }
                    } else {
                        matched_multi[write] = item;
                        write = write.saturating_add(1);
                    }
                }
                matched_multi.truncate(write);
            }
            for &(target_idx, rule_idx, specificity, proximity) in &matched_multi {
                found(
                    TARGETS[usize::from(target_idx)],
                    rule_idx as usize,
                    specificity,
                    proximity,
                    &rules[rule_idx as usize],
                );
            }
        }

        self.matched = matched_count;
        self.fallback_matched = fallback_count;
        self.matched_selectors = matched_selectors;
        self.matched_multi = matched_multi;
        self.viewport_used = viewport_used;
        self.font_metrics_used = font_metrics_used;
        self.root_font_metrics_used = root_font_metrics_used;
    }
}

/// Maps `ScopedIndex::implicit_roots[sheet_idx]` (`NodeId`) to a DOM address
/// (`usize`) matching [`DomMatchElement::id`].
fn resolve_dom_implicit_root<'gc>(
    cx: &Cx<'_, 'gc>,
    implicit_roots: Option<&[ImplicitScopeRoot<NodeId>]>,
    sheet_idx: u32,
) -> ImplicitScopeRoot<usize> {
    let Some(roots) = implicit_roots else {
        return ImplicitScopeRoot::None;
    };
    match roots.get(sheet_idx as usize).copied() {
        Some(ImplicitScopeRoot::Node(id)) => {
            cx.node_by_id(id).map_or(ImplicitScopeRoot::None, |node| {
                ImplicitScopeRoot::Node(DomMatchElement::node_id_addr(node))
            })
        }
        Some(ImplicitScopeRoot::DocumentRoot) => ImplicitScopeRoot::DocumentRoot,
        Some(ImplicitScopeRoot::None) | None => ImplicitScopeRoot::None,
    }
}

/// Resolves an element address `target_addr` along `start`'s DOM TreeScope
/// ancestor chain (up to and including its shadow host) back to an
/// [`selectors::OpaqueElement`] without unsafe pointer casts.
fn opaque_in_chain<'gc>(
    cx: &Cx<'_, 'gc>,
    start: NodeRef<'gc>,
    target_addr: usize,
) -> Option<selectors::OpaqueElement> {
    let mut cur = start;
    loop {
        if DomMatchElement::node_id_addr(cur) == target_addr {
            return Some(selectors::OpaqueElement::new(cur.into_ref()));
        }
        if let Some(parent) = cx.parent(cur) {
            if cx.kind(parent) == NodeKind::Element {
                cur = parent;
                continue;
            }
            if cx.is_shadow_root(parent)
                && let Some(host) = cx.shadow_host(parent)
                && DomMatchElement::node_id_addr(host) == target_addr
            {
                return Some(selectors::OpaqueElement::new(host.into_ref()));
            }
        }
        return None;
    }
}

/// Cold `selectors::matching` fallback for `@scope` prelude selector lists
/// whose bytecode exceeded `u16` length.
#[expect(
    clippy::too_many_arguments,
    reason = "cold fallback helper threads DOM context, quirks, caches, and scope metadata"
)]
fn fallback_match_prelude<'gc>(
    cx: &Cx<'_, 'gc>,
    serial: u32,
    quirks: SelectorsQuirksMode,
    selector_flags: NeedsSelectorFlags,
    current_host: Option<selectors::OpaqueElement>,
    fallback_caches: &mut Option<(SelectorCaches, SelectorCaches)>,
    list: &selectors::SelectorList<css::selector::Impl>,
    cand_node: NodeRef<'gc>,
    scope_id: Option<usize>,
    featureless: bool,
) -> bool {
    let (caches, _) = fallback_caches
        .get_or_insert_with(|| (SelectorCaches::default(), SelectorCaches::default()));
    let mut ctx = MatchingContext::new(
        MatchingMode::Normal,
        None,
        caches,
        quirks,
        selector_flags,
        MatchingForInvalidation::No,
    );
    ctx.current_host = current_host;
    ctx.featureless = featureless;
    ctx.scope_element = scope_id.and_then(|id| opaque_in_chain(cx, cand_node, id));
    let matched = StyleElement {
        cx,
        node: cand_node,
        serial,
        shadow_pseudo: false,
        selection: false,
        #[cfg(debug_assertions)]
        verify_only: false,
    };
    list.slice()
        .iter()
        .any(|sel| matches_selector(sel, 0, None, &matched, &mut ctx))
}

/// Pure debug-only cross-check against `selectors::matching::matches_selector`
/// (records no selector flags or state dependencies).
#[cfg(debug_assertions)]
fn debug_matches_selector<'gc>(
    matched: StyleElement<'_, 'gc>,
    selector: &selectors::parser::Selector<css::selector::Impl>,
    target: Target,
    quirks: SelectorsQuirksMode,
    current_host: Option<selectors::OpaqueElement>,
    featureless: bool,
    scope_element: Option<selectors::OpaqueElement>,
) -> bool {
    let mut check_caches = SelectorCaches::default();
    let mut check_ctx = MatchingContext::new(
        match target {
            Target::Pseudo(_) => MatchingMode::ForStatelessPseudoElement,
            Target::Element | Target::Selection => MatchingMode::Normal,
        },
        None,
        &mut check_caches,
        quirks,
        NeedsSelectorFlags::No,
        MatchingForInvalidation::No,
    );
    check_ctx.current_host = current_host;
    check_ctx.featureless = featureless;
    check_ctx.scope_element = scope_element;
    let check_elem = StyleElement {
        selection: target == Target::Selection,
        verify_only: true,
        ..matched
    };
    matches_selector(selector, 0, None, &check_elem, &mut check_ctx)
}

/// The winning `@keyframes` named `name` within one TreeScope: higher cascade
/// layer order beats lower (unlayered beats all explicit layers), and within
/// the same layer the later rule wins (CSS Cascade 5 § 6.4.4; Blink's
/// `ScopedStyleResolver::AddKeyframeRules`).
fn find_keyframes_in_scope(indexes: &[ScopedIndex], name: &str) -> Option<Arc<css::KeyframesRule>> {
    let mut best: Option<(u16, usize, &Arc<css::KeyframesRule>)> = None;
    for (index_pos, entry) in indexes.iter().enumerate() {
        let map = entry.layer_map.as_deref();
        for active in entry.index.set.keyframes_for(name) {
            let layer = CascadeLayerMap::map_layer(map, active.local_layer);
            if best.is_none_or(|(best_layer, best_pos, _)| {
                (layer, index_pos) >= (best_layer, best_pos)
            }) {
                best = Some((layer, index_pos, &active.rule));
            }
        }
    }
    best.map(|(_, _, rule)| Arc::clone(rule))
}

/// The `@keyframes` named `name` that `element`'s `animation-name` finds,
/// of `shadow`'s scopes and the document's indexes (`author`): its own
/// shadow tree's (for its `:host` rules), then its tree scope's and those
/// around it, out to the document's; within each scope, by cascade layer order
/// then declaration order (css-scoping's tree-scoped names + css-cascade 5).
/// What is in a UA shadow tree finds the UA stylesheet's before the page's,
/// and nothing else does (Blink's `StyleResolver::FindKeyframesRule`).
fn find_keyframes<'gc>(
    cx: &Cx<'_, 'gc>,
    ua: &RuleIndex,
    shadow: &ShadowScopes,
    author: &[ScopedIndex],
    element: NodeRef<'gc>,
    name: &str,
) -> Option<Arc<css::KeyframesRule>> {
    let in_scope =
        |root: NodeRef<'gc>| find_keyframes_in_scope(&shadow.get(cx.node_id(root))?.indexes, name);
    if let Some(found) = cx.shadow_root(element).and_then(in_scope) {
        return Some(found);
    }
    let mut at = cx.containing_shadow_root(element);
    while let Some(root) = at {
        let found = if cx.is_user_agent_shadow_root(root) {
            let of_ua = ua.set.keyframes_for(name).last();
            of_ua.map(|active| Arc::clone(&active.rule))
        } else {
            in_scope(root)
        };
        if found.is_some() {
            return found;
        }
        at = cx
            .shadow_host(root)
            .and_then(|host| cx.containing_shadow_root(host));
    }
    find_keyframes_in_scope(author, name)
}

/// Owned `InvalidationFeatures` reference for an iterative Pass 1 frame,
/// avoiding cloning features passed unchanged down deep chains.
enum InvalidateBelow<'a> {
    None,
    Borrowed(&'a InvalidationFeatures),
    Inherited(usize),
    Owned(InvalidationFeatures),
}

enum InvalidateChildren<'gc> {
    Direct {
        next: Option<NodeRef<'gc>>,
    },
    Flat {
        children: Vec<(NodeRef<'gc>, bool)>,
        pos: usize,
        in_flat_tree: bool,
        root_chosen: Option<Option<NodeIdHashSet>>,
    },
}

struct InvalidateFrame<'s, 'a, 'gc> {
    mode: Mode,
    below: InvalidateBelow<'a>,
    verify: bool,
    look: bool,
    chosen: Option<NodeIdHashSet>,
    siblings: Siblings<'s>,
    children: InvalidateChildren<'gc>,
}

struct RestyleOwnedParents {
    element_id: Option<NodeId>,
    style: Arc<ComputedStyle>,
    layout: Arc<ComputedStyle>,
    rendered: bool,
    moved: bool,
    changed: bool,
}

enum RestyleChildren<'gc> {
    Direct {
        next: Option<NodeRef<'gc>>,
        may_parallelize: bool,
    },
    Flat {
        children: Vec<(NodeRef<'gc>, bool)>,
        pos: usize,
    },
}

struct RestyleFrame<'gc> {
    element_id: Option<NodeId>,
    style: Arc<ComputedStyle>,
    layout: Arc<ComputedStyle>,
    rendered: bool,
    moved: bool,
    changed: bool,
    mode: Mode,
    children: RestyleChildren<'gc>,
    pushed_bloom: bool,
    pushed_container: bool,
}

/// Whether `element` is its document's root element.
/// Debug-build invariant check after a `StyleRecalcRoot`-rooted recalc:
/// verifies that no reachable node in `document` (flat tree plus unassigned
/// light-DOM children of shadow hosts) still holds dirty style flags or
/// unconsumed moved-on animations, or counts as removed since it was styled.
#[cfg(debug_assertions)]
fn assert_tree_style_clean<'gc>(
    cx: &Cx<'_, 'gc>,
    root: NodeRef<'gc>,
    containers: &rustc_hash::FxHashMap<NodeId, container::ContainerState>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        assert_eq!(
            cx.style_flags(node),
            StyleFlags::CLEAN,
            "node #{} still has dirty style flags after style_recalc_root recalc",
            cx.node_id(node).get()
        );
        if cx.kind(node) == NodeKind::Element {
            assert!(
                !cx.animations_moved_on(node),
                "element #{} still has animations_moved_on after style_recalc_root recalc",
                cx.node_id(node).get()
            );
            assert!(
                !cx.removed_since_styled(node),
                "element #{} still counts as removed after style_recalc_root recalc",
                cx.node_id(node).get()
            );
            // Deferred size containers intentionally leave their descendants dirty
            // until interleaved layout (or post-layout drain) resolves their size.
            if containers
                .get(&cx.node_id(node))
                .is_some_and(container::ContainerState::is_pending)
            {
                continue;
            }
            if let Some(sr) = cx.shadow_root(node) {
                assert!(
                    !cx.style_flags(sr).contains(StyleFlags::CHILDREN_CHANGED),
                    "shadow root #{} still has CHILDREN_CHANGED after style_recalc_root recalc",
                    cx.node_id(sr).get()
                );
            }
        }
        let base = stack.len();
        for child in cx.flat_tree_children(node) {
            stack.push(child);
        }
        if cx.is_shadow_host(node) {
            let mut child = cx.first_child(node);
            while let Some(at) = child {
                child = cx.next_sibling(at);
                if cx.assigned_slot(at).is_none() {
                    stack.push(at);
                }
            }
        }
        stack[base..].reverse();
    }
}

fn element_is_root<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    cx.parent(element)
        .is_some_and(|parent| cx.kind(parent) == NodeKind::Document)
}

fn element_attribute_name<'n, 'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    name: &'n str,
) -> Cow<'n, str> {
    let document = cx.document_of(element);
    let html = cx
        .qualified_name(element)
        .is_some_and(|qualified| qualified.namespace() == names::HTML_NAMESPACE)
        && cx.is_html_document(document)
        && *cx.document_content_type(document).to_str() == *"text/html";
    if html && name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

fn element_attribute_text<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, name: &str) -> String {
    cx.attribute_value_ns(element, None, name)
        .map(|value| value.borrow().to_str().into_owned())
        .unwrap_or_default()
}

fn resolve_content_attr_items<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    items: &[ContentItem],
    attr_names: &mut Vec<dom::NameId>,
) -> Arc<[ContentItem]> {
    items
        .iter()
        .map(|item| match item {
            ContentItem::Attr { name, .. } => {
                let local = element_attribute_name(cx, element, name);
                attr_names.push(names::intern(&local));
                ContentItem::Attr {
                    name: name.clone(),
                    // Without what layout marks an image's place with.
                    value: element_attribute_text(cx, element, &local)
                        .replace('\0', "\u{FFFD}")
                        .into(),
                }
            }
            other => other.clone(),
        })
        .collect()
}
