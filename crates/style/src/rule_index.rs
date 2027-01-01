//! A rule set's selectors by bucket, keyed by numbers (Blink's `RuleSet`,
//! whose buckets are by `AtomicString`): a tag's, a class's and an attribute's
//! name's number in the thread's names, an id's string in the thread's values
//! table by its address (ids aren't names: the names table keeps every
//! name it has until the thread ends, and a list whose items each have an
//! id would grow it for good). Made on the thread that matches with it,
//! which numbers each selector's names as it is made (`css::IdentAtom`),
//! so that matching compares numbers.
//!
//! Each bucket stores compact 24-byte [`HotEntry`] records carrying a 64-bit
//! `subject_bloom`, packed `ancestor_hashes`, namespace filter bits, and a
//! cold table index; 20-byte [`ColdEntry`] metadata and compiled selector
//! bytecode live out-of-line so rejected candidates never load cold fields.
//! Tree buckets are guarded by 64-bit `id_bits`, `class_bits`, `tag_bits`,
//! and `attr_bits` summaries, while `::marker` and `::selection` live in
//! dedicated pseudo-element buckets.

use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

use css::rule_set::RuleSet;
use css::selector::{CssIdent, Impl, PseudoClass, PseudoElement, element_components, name_hash};
use dom::{DomString, NameId, names};
use rustc_hash::FxHashMap;
use selectors::attr::NamespaceConstraint;
use selectors::matching::QuirksMode as SelectorsQuirksMode;
use selectors::parser::{AncestorHashes, Combinator, Component, Selector};

use crate::has_arguments;
use crate::invalidation::nests;
use crate::matcher::{BucketKeyHint, BytecodeStore, SkipKey};
use crate::scope::CompiledScope;
use crate::scrollbar_parts::ScrollbarRule;

/// Sentinel `ColdEntry::target` for a selector that cannot match in its
/// bucket (e.g. a shadow part pseudo-element placed on `:host` or `::slotted`,
/// or an unreachable top-level `:visited` selector).
const TARGET_SKIP: u8 = u8::MAX;

/// Hot flag bits packed into the top 8 bits of [`HotEntry::meta`].
const HOT_COLD_IDX_MASK: u32 = (1 << 24) - 1;
const HOT_REQUIRES_HTML_NS: u32 = 1 << 24;
const HOT_REQUIRES_SVG_NS: u32 = 1 << 25;

/// Packed bit layout of [`ColdEntry::flags`].
const COLD_COVERED_MASK: u8 = 0b0000_0111;
const COLD_MULTI_SELECTOR: u8 = 1 << 3;
const COLD_SKIP_KEY_SHIFT: u8 = 4;
const COLD_SKIP_KEY_MASK: u8 = 0b0011_0000;
const COLD_REQUIRES_HTML_NS: u8 = 1 << 6;
const COLD_REQUIRES_SVG_NS: u8 = 1 << 7;

/// Domain-separation salts for 64-bit subject bloom bits so tag, class, id,
/// and attribute names with identical spelling (`div`, `.div`, `#div`, `[div]`)
/// map to distinct bit pairs.
const TAG_BLOOM_SALT: u32 = 0x1357_9BDF;
const CLASS_BLOOM_SALT: u32 = 0x2468_ACE1;
const ID_BLOOM_SALT: u32 = 0x55AA_33CC;
const ATTR_BLOOM_SALT: u32 = 0x9E37_5A5A;

/// Whether hitting a tree bucket (plus cheap tag/class/namespace checks)
/// proves the entire selector matches without running bytecode or
/// `selectors::matching`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Covered {
    None = 0,
    /// Single `#id` in standards mode (exact `DomString::addr()` bucket hit).
    Id = 1,
    /// Single `.class` (`code_or_name` is the selector's exact `NameId`).
    Class = 2,
    /// Single ASCII-lowercase `tag` (`name == lower_name`, bucket hit proves tag).
    TagLower = 3,
    /// Single mixed-case `tag` (`name != lower_name`, `code_or_name` is `name`).
    TagMixed = 4,
    /// Universal `*` (or bare `::before` / `::after` / `::marker`).
    Universal = 5,
}

impl Covered {
    #[inline(always)]
    fn from_bits(bits: u8) -> Self {
        match bits & COLD_COVERED_MASK {
            1 => Self::Id,
            2 => Self::Class,
            3 => Self::TagLower,
            4 => Self::TagMixed,
            5 => Self::Universal,
            _ => Self::None,
        }
    }
}

/// Which bucket is currently being probed during [`RuleIndex::for_each_tree_bucket`],
/// used for [`Covered`] checks and O(1) bucket-key bytecode op skipping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BucketProbe {
    Id,
    Class { exact: NameId, is_lower: bool },
    Tag,
    Other,
}

/// Hot portion of an indexed selector stored inline in bucket `Vec`s (24 bytes).
/// Rejected candidates (subject bloom, namespace, or ancestor bloom miss)
/// touch only `HotEntry` and never load [`ColdEntry`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct HotEntry {
    /// 64-bit bloom mask of top-level tag, classes, id, and attributes in the
    /// subject compound (`0` for non-tree buckets such as `:host`, `::slotted`,
    /// and UA shadow parts).
    pub(crate) subject_bloom: u64,
    pub(crate) ancestor_hashes: [u32; 3],
    /// Low 24 bits: index into [`RuleIndex::cold`]; high bits: namespace filter.
    meta: u32,
}

impl HotEntry {
    #[inline(always)]
    fn new(
        cold_idx: u32,
        subject_bloom: u64,
        ancestor_hashes: [u32; 3],
        requires_html_ns: bool,
        requires_svg_ns: bool,
    ) -> Self {
        debug_assert!(
            cold_idx <= HOT_COLD_IDX_MASK,
            "RuleIndex exceeds 2^24 indexed selectors"
        );
        let mut meta = cold_idx & HOT_COLD_IDX_MASK;
        if requires_html_ns {
            meta |= HOT_REQUIRES_HTML_NS;
        }
        if requires_svg_ns {
            meta |= HOT_REQUIRES_SVG_NS;
        }
        Self {
            subject_bloom,
            ancestor_hashes,
            meta,
        }
    }

    #[inline(always)]
    pub(crate) fn cold_idx(self) -> usize {
        (self.meta & HOT_COLD_IDX_MASK) as usize
    }

    #[inline(always)]
    pub(crate) fn matches_namespace(self, keys: &ElementKeys<'_>) -> bool {
        if self.meta & HOT_REQUIRES_HTML_NS != 0 && !keys.is_html_ns {
            return false;
        }
        if self.meta & HOT_REQUIRES_SVG_NS != 0 && !keys.is_svg_ns {
            return false;
        }
        true
    }
}

/// Cold metadata for an indexed selector (20 bytes), loaded only after
/// [`HotEntry`]'s subject bloom, namespace, and ancestor bloom filters pass.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ColdEntry {
    pub(crate) rule: u32,
    pub(crate) selector: u32,
    pub(crate) specificity: u32,
    /// Exact `NameId` for [`Covered::Class`] / [`Covered::TagMixed`], or start
    /// offset into [`RuleIndex::bytecode`]'s `ops` when `code_len > 0`.
    pub(crate) code_or_name: u32,
    /// Length of the compiled bytecode slice (`0` when `covered != None` or
    /// on overflow fallback to `selectors::matching`).
    pub(crate) code_len: u16,
    /// Precomputed `TARGETS` index (`0` = Element, `1` = Before, `2` = After,
    /// `3` = Marker, `4` = Selection).
    pub(crate) target: u8,
    flags: u8,
}

impl ColdEntry {
    #[inline(always)]
    pub(crate) fn covered(self) -> Covered {
        Covered::from_bits(self.flags)
    }

    #[inline(always)]
    pub(crate) fn is_multi_selector(self) -> bool {
        self.flags & COLD_MULTI_SELECTOR != 0
    }

    #[inline(always)]
    pub(crate) fn requires_html_ns(self) -> bool {
        self.flags & COLD_REQUIRES_HTML_NS != 0
    }

    #[inline(always)]
    pub(crate) fn requires_svg_ns(self) -> bool {
        self.flags & COLD_REQUIRES_SVG_NS != 0
    }

    #[inline(always)]
    pub(crate) fn skip_key(self) -> SkipKey {
        match (self.flags & COLD_SKIP_KEY_MASK) >> COLD_SKIP_KEY_SHIFT {
            1 => SkipKey::LowerClass,
            2 => SkipKey::Id,
            3 => SkipKey::LowerTag,
            _ => SkipKey::None,
        }
    }

    #[inline(always)]
    pub(crate) fn has_bytecode(self) -> bool {
        self.code_len != 0
    }

    #[inline(always)]
    pub(crate) fn bytecode_range(self) -> (usize, usize) {
        let start = self.code_or_name as usize;
        let end = start.saturating_add(usize::from(self.code_len));
        (start, end)
    }

    /// Whether a keyed bucket lookup already verified `ops[start]` so bytecode
    /// execution can start at `start + 1`.
    #[inline(always)]
    pub(crate) fn can_skip_first_op(self, probe: BucketProbe, quirks: bool) -> bool {
        match (self.skip_key(), probe) {
            (SkipKey::LowerTag, BucketProbe::Tag) => true,
            (SkipKey::LowerClass, BucketProbe::Class { is_lower, .. }) => quirks || is_lower,
            (SkipKey::Id, BucketProbe::Id) => !quirks,
            _ => false,
        }
    }

    /// Whether hitting this entry's bucket determines whether the entire
    /// selector matches an element with `keys` in `quirks` mode without running
    /// bytecode or `selectors::matching`. Returns `None` when `covered == None`.
    #[inline(always)]
    pub(crate) fn eval_covered(
        self,
        keys: &ElementKeys<'_>,
        quirks: bool,
        probe: BucketProbe,
        quirks_id_matches: impl FnOnce(u32) -> bool,
    ) -> Option<bool> {
        let covered = self.covered();
        if covered == Covered::None {
            return None;
        }
        if self.requires_html_ns() && !keys.is_html_ns {
            return Some(false);
        }
        if self.requires_svg_ns() && !keys.is_svg_ns {
            return Some(false);
        }
        Some(match covered {
            Covered::None => unreachable!(),
            Covered::Id => !quirks || quirks_id_matches(self.code_or_name),
            Covered::Class => match probe {
                BucketProbe::Class { exact, .. } => {
                    quirks
                        || exact == self.code_or_name
                        || keys.classes.iter().any(|c| c.name == self.code_or_name)
                }
                _ => false,
            },
            Covered::TagLower => true,
            // Mixed-case `LocalName` (`name != lower_name`) lives in both
            // `tags[name]` and `tags[lower]`. An HTML element in an HTML
            // document matches `lower_name` (`local != name`), whereas any
            // other element matches `name` (`local == name`).
            Covered::TagMixed => (keys.local == self.code_or_name) != keys.is_html_in_html_doc,
            Covered::Universal => true,
        })
    }
}

/// Element-level matching keys and bloom summaries computed once per element
/// and reused across all [`RuleIndex`] sources (UA, author, shadow).
pub(crate) struct ElementKeys<'gc> {
    pub(crate) local: NameId,
    pub(crate) local_hash: u32,
    pub(crate) is_html_ns: bool,
    pub(crate) is_svg_ns: bool,
    pub(crate) is_html_in_html_doc: bool,
    pub(crate) id_addr: Option<usize>,
    pub(crate) id_bit: u64,
    pub(crate) classes: &'gc [dom::ClassName],
    pub(crate) classes_bits: u64,
    pub(crate) attr_bits: u64,
    pub(crate) element_bloom: u64,
}

impl<'gc> ElementKeys<'gc> {
    pub(crate) fn new(
        local: NameId,
        namespace: NameId,
        is_html_document: bool,
        id: Option<(usize, u32)>,
        classes: &'gc [dom::ClassName],
        attr_bloom: u64,
        attr_bits: u64,
    ) -> Self {
        Self::new_with_hash(
            local,
            names::lower_hash(local),
            namespace,
            is_html_document,
            id,
            classes,
            attr_bloom,
            attr_bits,
        )
    }

    /// Variant taking a precomputed `local_hash` (for parallel style workers
    /// that must not touch the thread-local `dom::names` table).
    #[expect(
        clippy::too_many_arguments,
        reason = "precomputed element-key fields constructed once per element"
    )]
    pub(crate) fn new_with_hash(
        local: NameId,
        local_hash: u32,
        namespace: NameId,
        is_html_document: bool,
        id: Option<(usize, u32)>,
        classes: &'gc [dom::ClassName],
        attr_bloom: u64,
        attr_bits: u64,
    ) -> Self {
        let is_html_ns = namespace == names::HTML_NAMESPACE;
        let is_svg_ns = namespace == names::SVG_NAMESPACE;
        let is_html_in_html_doc = is_html_ns && is_html_document;
        let mut element_bloom = tag_bloom_bits(local_hash) | attr_bloom;
        let (id_addr, id_bit) = match id {
            Some((addr, id_hash)) => {
                element_bloom |= id_bloom_bits(id_hash);
                (Some(addr), id_key_bit(addr))
            }
            None => (None, 0),
        };
        let mut classes_bits = 0u64;
        for class in classes {
            classes_bits |= class_key_bit(class.hash);
            element_bloom |= class_bloom_bits(class.hash);
        }
        Self {
            local,
            local_hash,
            is_html_ns,
            is_svg_ns,
            is_html_in_html_doc,
            id_addr,
            id_bit,
            classes,
            classes_bits,
            attr_bits,
            element_bloom,
        }
    }
}

/// Whether the UA style sheet has rules that ask about an element's attribute
/// `local`: others needn't be hashed for it.
#[inline(always)]
pub(crate) fn is_ua_subject_attribute(local: NameId) -> bool {
    matches!(
        local,
        names::local::HIDDEN
            | names::local::ALIGN
            | names::local::DIR
            | names::local::TYPE
            | names::local::POPOVER
            | names::local::PSEUDO
    )
}

#[inline(always)]
fn bloom_bits(hash: u32, salt: u32) -> u64 {
    let mixed = hash.wrapping_add(salt).wrapping_mul(0x9E37_79B1);
    (1u64 << (mixed & 63)) | (1u64 << ((mixed >> 26) & 63))
}

#[inline(always)]
pub(crate) fn tag_bloom_bits(lower_hash: u32) -> u64 {
    bloom_bits(lower_hash, TAG_BLOOM_SALT)
}

#[inline(always)]
pub(crate) fn class_bloom_bits(lower_hash: u32) -> u64 {
    bloom_bits(lower_hash, CLASS_BLOOM_SALT)
}

#[inline(always)]
pub(crate) fn id_bloom_bits(lower_hash: u32) -> u64 {
    bloom_bits(lower_hash, ID_BLOOM_SALT)
}

#[inline(always)]
pub(crate) fn attr_bloom_bits(lower_hash: u32) -> u64 {
    bloom_bits(lower_hash, ATTR_BLOOM_SALT)
}

#[inline(always)]
pub(crate) fn id_key_bit(addr: usize) -> u64 {
    let mixed = (addr as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    1u64 << (mixed >> 58)
}

#[inline(always)]
pub(crate) fn class_key_bit(lower_hash: u32) -> u64 {
    1u64 << (lower_hash & 63)
}

#[inline(always)]
pub(crate) fn tag_key_bit(lower_hash: u32) -> u64 {
    1u64 << (lower_hash & 63)
}

#[inline(always)]
pub(crate) fn attr_key_bit(lower_hash: u32) -> u64 {
    1u64 << (lower_hash & 63)
}

/// A rule set (`css::RuleSet`: its rules and the media queries it was
/// made with), its selectors by bucket, and compiled bytecode.
///
/// `Send + Sync`: all interned `DomString` values whose addresses live in
/// `ids` and `bytecode.strings` are pinned on the main thread by the owning
/// [`PinnedRuleIndex`].
pub(crate) struct RuleIndex {
    pub(crate) set: RuleSet,
    /// Cold metadata table indexed by [`HotEntry::cold_idx`].
    cold: Vec<ColdEntry>,
    /// Unified compiled selector bytecode for this index (`Send + Sync`).
    pub(crate) bytecode: BytecodeStore,
    /// Compiled `<scope-start>` / `<scope-end>` bytecode ranges parallel to
    /// `RuleSet::scopes()` (empty when `!set.has_scopes()`).
    pub(crate) scopes: Vec<CompiledScope>,
    /// By the address of the id's string in the values table.
    ids: FxHashMap<usize, Vec<HotEntry>>,
    /// By the class's name ASCII lowercase (a quirks mode document matches
    /// classes ASCII case-insensitively; matching then checks the case).
    classes: FxHashMap<NameId, Vec<HotEntry>>,
    /// By the tag's name as written and ASCII lowercase: an HTML element
    /// in an HTML document matches the lowercase one, any other the name
    /// as written (`clipPath`), as `selectors` does.
    tags: FxHashMap<NameId, Vec<HotEntry>>,
    /// Bare attribute selectors (`[hidden]`, `[dir=ltr i]`, `[data-id="99"]`),
    /// keyed by attribute local name as written and ASCII lowercase.
    attrs: FxHashMap<NameId, Vec<HotEntry>>,
    /// Whatever has none of those in its rightmost compound.
    other: Vec<HotEntry>,
    /// 64-bit union of all non-empty keys in `ids`, `classes`, `tags`, and
    /// `attrs` (Ladybird's `Buckets::key_bits`).
    id_bits: u64,
    class_bits: u64,
    tag_bits: u64,
    attr_bits: u64,
    /// Dedicated `::marker` bucket (from tree buckets): only scanned when an
    /// element has `display: list-item` (or during `StyleEngine::explain`).
    pub(crate) marker: Vec<HotEntry>,
    /// Dedicated `::backdrop` bucket (from tree buckets): only scanned when an
    /// element is in its document's top layer (or during `StyleEngine::explain`
    /// / `backdrop_style_for`).
    pub(crate) backdrop: Vec<HotEntry>,
    /// Dedicated subject `:fullscreen` bucket (from `Bucket::Other` fallback):
    /// only scanned when an element currently has its fullscreen flag set.
    pub(crate) fullscreen: Vec<HotEntry>,
    /// Dedicated `::selection` bucket (from tree buckets): skipped in O(1)
    /// when empty.
    pub(crate) selection: Vec<HotEntry>,
    /// The `:host` selectors, which only the host of the shadow tree whose
    /// sheets these are matches (Blink's `RuleSet::shadow_host_rules_`),
    /// and the `::slotted()` ones, which only what is assigned to its
    /// slots does (`slotted_pseudo_element_rules_`).
    pub(crate) host: Vec<HotEntry>,
    pub(crate) slotted: Vec<HotEntry>,
    /// The rules of a UA shadow tree's parts (`::placeholder`,
    /// `::-internal-inner-editor`: a shadow pseudo id's pseudo-element),
    /// matched against an element of a UA shadow tree as its host's
    /// pseudo-element: by the id, as a part has few and there are many
    /// (Blink's `RuleSet::ua_shadow_pseudo_element_rules_`).
    pub(crate) parts: FxHashMap<Box<str>, Vec<HotEntry>>,
    /// Those for a part of an element's scrollbars
    /// (`::-webkit-scrollbar-thumb:hover`), `:host`'s too: matched against
    /// the elements that have some, apart from their other rules.
    pub(crate) scrollbars: Vec<ScrollbarRule>,
    /// Whether ANY selector in this index has a subject-level attribute test
    /// (allowing `collect_rule_blocks` to skip hashing non-UA attributes when
    /// author stylesheets contain no attribute selectors).
    pub(crate) has_attr_selectors: bool,
    /// Whether ANY selector in this index fell back out of bytecode
    /// compilation (e.g. exceeded `u16` op length), requiring single-threaded
    /// `selectors::matching` evaluation.
    pub(crate) has_fallback_selectors: bool,
    pub(crate) features: Features,
    /// Its invalidation sets.
    pub(crate) sets: crate::invalidation::FeatureSets,
    /// The names its selectors use of an element, anywhere in them (what
    /// the DOM notes changes of: `dom::StyleNames`).
    pub(crate) names: dom::StyleNames,
    /// What the arguments of its `:has()`s ask of the elements of its
    /// sheet's own tree, and of its host's (`:host(:has(...))`).
    pub(crate) has: dom::HasArguments,
    pub(crate) host_has: dom::HasArguments,
}

/// What the selectors of an index ask of elements other than the one they
/// match (Blink's `RuleFeatureSet`, coarser: no invalidation sets): the
/// names of the compounds left of a combinator (and in `:is()` and the
/// like), so that a change of one on an element styles its subtree again,
/// and a change of another only itself; and whether siblings' positions
/// count.
#[derive(Default)]
pub(crate) struct Features {
    /// Classes, by their names ASCII lowercase.
    classes: rustc_hash::FxHashSet<NameId>,
    /// Ids, ASCII lowercase.
    ids: rustc_hash::FxHashSet<String>,
    /// Attributes' local names, as written and ASCII lowercase.
    attributes: rustc_hash::FxHashSet<NameId>,
    /// The user action states (`dom::AttributeChanges::HOVER`,
    /// `ACTIVE`) a selector asks of another element.
    states: u32,
    /// `:has()`: what is below an element decides what it matches, or
    /// what is after it.
    pub(crate) has: bool,
    /// `+` or `~`: a sibling's change may change what its later siblings
    /// match.
    pub(crate) sibling: bool,
    /// `~`: every later sibling's, not only the next.
    pub(crate) later_siblings: bool,
    /// Any positional pseudo-class (`:first-child`, `:last-child`, `:only-child`,
    /// `:nth-child`, `:nth-last-child`, `:*-of-type`, `of S`) or sibling
    /// combinator left of a descendant or child combinator (so parallel
    /// `FlatTree` computes sibling indices for context ancestors above the
    /// parallel root).
    pub(crate) ancestor_positional: bool,
    /// Any sibling combinator (`+`, `~`), `:*-of-type`, or `:nth-*(of S)` left
    /// of a descendant or child combinator (so parallel `FlatTree` materializes
    /// shallow sibling context nodes for ancestors above the parallel root).
    pub(crate) ancestor_sibling_or_type: bool,
    /// `:window-inactive`: the page taking or losing the focus styles the
    /// document again.
    pub(crate) window_inactive: bool,
    /// How many siblings after a change among them the selectors see it
    /// from: the longest run of `+` (`reach`), or any number
    /// (`reach_any`: `~`, a position, `+` left of one).
    pub(crate) reach: u8,
    pub(crate) reach_any: bool,
}

impl Features {
    /// Takes on `other`'s flags (what it asks of siblings and of what is
    /// below an element), not its names.
    pub(crate) fn add_flags(&mut self, other: &Self) {
        self.has |= other.has;
        self.sibling |= other.sibling;
        self.later_siblings |= other.later_siblings;
        self.ancestor_positional |= other.ancestor_positional;
        self.ancestor_sibling_or_type |= other.ancestor_sibling_or_type;
        self.window_inactive |= other.window_inactive;
        self.reach = self.reach.max(other.reach);
        self.reach_any |= other.reach_any;
    }

    /// How far after a change among siblings the selectors see it (`None`:
    /// any number).
    pub(crate) fn sibling_reach(&self) -> Option<u8> {
        (!self.reach_any).then_some(self.reach)
    }

    fn add_name(set: &mut rustc_hash::FxHashSet<NameId>, name: &str) {
        set.insert(names::intern(name));
        set.insert(names::intern(&name.to_ascii_lowercase()));
    }

    /// The names of `selector` past its rightmost compound (`outer`: all
    /// of them, a selector inside another's pseudo-class), and its
    /// combinators.
    fn add(&mut self, selector: &Selector<Impl>, outer: bool) {
        self.add_with_depth(selector, outer, false, false);
    }

    fn add_with_depth(
        &mut self,
        selector: &Selector<Impl>,
        outer: bool,
        outer_descended: bool,
        in_scope_prelude: bool,
    ) {
        let mut left = outer;
        let mut descended = outer_descended;
        for component in element_components(selector) {
            match component {
                Component::Combinator(combinator) => {
                    match combinator {
                        Combinator::NextSibling | Combinator::LaterSibling => {
                            self.sibling = true;
                            self.later_siblings |= *combinator == Combinator::LaterSibling;
                            if descended {
                                self.ancestor_positional = true;
                                self.ancestor_sibling_or_type = true;
                            }
                        }
                        Combinator::Descendant | Combinator::Child => descended = true,
                        _ => {}
                    }
                    left |= !matches!(combinator, Combinator::PseudoElement);
                }
                Component::Class(name) if left => Self::add_name(&mut self.classes, &name.0),
                Component::ID(name) if left => {
                    self.ids.insert(name.0.to_ascii_lowercase());
                }
                Component::AttributeInNoNamespaceExists { local_name, .. }
                | Component::AttributeInNoNamespace { local_name, .. }
                    if left =>
                {
                    Self::add_name(&mut self.attributes, &local_name.0);
                }
                Component::AttributeOther(attribute) if left => {
                    Self::add_name(&mut self.attributes, &attribute.local_name.0);
                }
                Component::NonTSPseudoClass(PseudoClass::WindowInactive) => {
                    self.window_inactive = true;
                }
                Component::NonTSPseudoClass(
                    class @ (PseudoClass::Lang(_) | PseudoClass::Dir(_)),
                ) => {
                    // An ancestor's `lang` or `dir` decides it.
                    self.attributes
                        .extend(crate::invalidation::pseudo_class_attributes(class));
                }
                Component::NonTSPseudoClass(class) if left => {
                    self.states |= crate::invalidation::pseudo_class_state(class);
                    self.attributes
                        .extend(crate::invalidation::pseudo_class_attributes(class));
                }
                Component::Nth(data) if descended => {
                    self.ancestor_positional = true;
                    if data.ty.is_of_type() {
                        self.ancestor_sibling_or_type = true;
                    }
                }
                Component::Negation(list) | Component::Is(list) | Component::Where(list) => {
                    for selector in list.slice() {
                        self.add_with_depth(selector, true, descended, in_scope_prelude);
                    }
                }
                Component::NthOf(data) => {
                    if in_scope_prelude {
                        self.sibling = true;
                        self.later_siblings = true;
                    }
                    if descended {
                        self.ancestor_positional = true;
                        self.ancestor_sibling_or_type = true;
                    }
                    for selector in data.selectors() {
                        self.add_with_depth(selector, true, descended, in_scope_prelude);
                    }
                }
                // What it asks of other elements is the DOM's to look at
                // (`has_arguments`), but for this.
                Component::Has(_) | Component::Host(Some(_)) | Component::Slotted(_) => {
                    self.has |= nests(component, |c| matches!(c, Component::Has(_)));
                    self.window_inactive |= nests(component, |c| {
                        matches!(c, Component::NonTSPseudoClass(PseudoClass::WindowInactive))
                    });
                }
                _ => {}
            }
        }
    }

    /// Whether `changes` touch a name these selectors ask of other
    /// elements: what styled the changed element's subtree again before
    /// the invalidation sets (the debug build's, to check them).
    #[cfg(debug_assertions)]
    pub(crate) fn touched_by(&self, changes: &dom::AttributeChanges) -> bool {
        changes.states & self.states != 0
            || changes
                .attributes
                .iter()
                .any(|name| self.attributes.contains(name))
            || changes.classes.iter().any(|class| {
                names::find(&class.to_ascii_lowercase())
                    .is_some_and(|name| self.classes.contains(&name))
            })
            || changes
                .ids
                .iter()
                .any(|id| self.ids.contains(&id.to_ascii_lowercase()))
    }
}

/// Adds the names `selector` uses of an element, anywhere in it (in a
/// nested list too): its classes, ids, attributes and states, the
/// attributes the pseudo-classes it has read. Not a `:has()`'s argument's
/// (`has_arguments`).
fn add_names(names: &mut dom::StyleNames, selector: &Selector<Impl>) {
    let both = |name: &str| {
        [
            names::intern(name),
            names::intern(&name.to_ascii_lowercase()),
        ]
    };
    for component in element_components(selector) {
        match component {
            Component::Class(class) => {
                names
                    .classes
                    .insert(names::intern(&class.0.to_ascii_lowercase()));
            }
            Component::ID(id) => {
                names.ids.insert(id.0.to_ascii_lowercase().into());
            }
            Component::AttributeInNoNamespaceExists { local_name, .. }
            | Component::AttributeInNoNamespace { local_name, .. } => {
                names.attributes.extend(both(&local_name.0));
            }
            Component::AttributeOther(attribute) => {
                names.attributes.extend(both(&attribute.local_name.0));
            }
            Component::NonTSPseudoClass(class) => {
                names.states |= crate::invalidation::pseudo_class_state(class);
                names
                    .attributes
                    .extend(crate::invalidation::pseudo_class_attributes(class));
            }
            Component::Negation(list) | Component::Is(list) | Component::Where(list) => {
                for selector in list.slice() {
                    add_names(names, selector);
                }
            }
            Component::NthOf(data) => {
                for selector in data.selectors() {
                    add_names(names, selector);
                }
            }
            Component::Host(Some(inner)) | Component::Slotted(inner) => add_names(names, inner),
            _ => {}
        }
    }
}

/// Records `selector`'s subject invalidation features onto `scope_id` and
/// every enclosing `ScopeNode` in `set` so changes to any outer `<scope-start>`
/// or `<scope-end>` only restyle descendants matching inner rules' subjects.
fn record_scope_subject_targets(
    set: &RuleSet,
    scope_id: u32,
    selector: &Selector<Impl>,
    scope_targets: &mut [crate::invalidation::InvalidationFeatures],
) {
    let mut subject: smallvec::SmallVec<[&Component<Impl>; 8]> = smallvec::SmallVec::new();
    for component in element_components(selector) {
        match component {
            Component::Combinator(Combinator::PseudoElement) => {}
            Component::Combinator(_) => break,
            component => subject.push(component),
        }
    }
    let features = crate::invalidation::InvalidationFeatures::of_compound(&subject);
    let mut cur = scope_id;
    while cur != 0 {
        let idx = cur.saturating_sub(1) as usize;
        match &features {
            Some(feats) => scope_targets[idx].add(feats),
            None => scope_targets[idx].any = true,
        }
        cur = set.scope_node(cur).parent;
    }
}

/// Maps a selector's pseudo-element to `TARGETS`' index (`0..=5`), or
/// `TARGET_SKIP` for shadow-part pseudo-elements matched outside `Which::Part`
/// and for a scrollbar's parts (`RuleIndex::scrollbars`).
fn selector_target(selector: &Selector<Impl>, is_part_bucket: bool) -> u8 {
    match selector.pseudo_element() {
        None => 0,
        Some(pseudo) if pseudo.shadow_pseudo_id().is_some() => {
            if is_part_bucket {
                0
            } else {
                TARGET_SKIP
            }
        }
        Some(PseudoElement::Selection) => 5,
        Some(pseudo) => match pseudo.id() {
            Some(computed_style::PseudoId::Before) => 1,
            Some(computed_style::PseudoId::After) => 2,
            Some(computed_style::PseudoId::Marker) => 3,
            Some(computed_style::PseudoId::Backdrop) => 4,
            None => TARGET_SKIP,
        },
    }
}

fn pin_value(pinned: &mut Vec<DomString>, text: &str) -> usize {
    let string = dom::intern_value(text);
    let addr = string.addr();
    if !pinned.iter().any(|s| DomString::ptr_eq(s, &string)) {
        pinned.push(string);
    }
    addr
}

/// Main-thread owner of a `Send + Sync` [`RuleIndex`] paired with the
/// `DomString` pins that keep its interned `usize` addresses alive.
///
/// Workers receive `&RuleIndex` or `Arc<RuleIndex>` strictly while the owning
/// `StyleEngine` / `ShadowScopes` keeps the `PinnedRuleIndex` alive on the
/// main thread.
#[derive(Clone)]
pub(crate) struct PinnedRuleIndex {
    index: Arc<RuleIndex>,
    _pins: Rc<[DomString]>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RuleIndex>();
};

impl PinnedRuleIndex {
    /// Builds `set`'s [`RuleIndex`] on the current thread (`serial`) and pins
    /// every interned `DomString` whose address is referenced by the index.
    pub(crate) fn new(set: RuleSet, serial: u32) -> Self {
        let (index, pins) = RuleIndex::build(set, serial);
        Self {
            index: Arc::new(index),
            _pins: Rc::from(pins),
        }
    }

    /// Shared `Send + Sync` handle for read-only cross-thread testing.
    #[cfg(test)]
    pub(crate) fn arc(&self) -> &Arc<RuleIndex> {
        &self.index
    }

    /// Whether two handles point to the exact same [`RuleIndex`].
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.index, &other.index)
    }
}

impl Deref for PinnedRuleIndex {
    type Target = RuleIndex;

    #[inline]
    fn deref(&self) -> &RuleIndex {
        &self.index
    }
}

impl RuleIndex {
    /// `set`'s selectors by bucket, their names numbered on this thread
    /// (`serial`'s), and compiled into flat selector bytecode, returning the
    /// `Send + Sync` index together with the main-thread `DomString` pins.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a set's rules and a rule's selectors are parsed from text in memory: fewer \
                  than 2^32 of either, as `ColdEntry` numbers them"
    )]
    fn build(set: RuleSet, serial: u32) -> (Self, Vec<DomString>) {
        let mut pinned_values = Vec::new();
        let mut index = Self {
            set,
            cold: Vec::new(),
            bytecode: BytecodeStore::default(),
            scopes: Vec::new(),
            ids: FxHashMap::default(),
            classes: FxHashMap::default(),
            tags: FxHashMap::default(),
            attrs: FxHashMap::default(),
            other: Vec::new(),
            id_bits: 0,
            class_bits: 0,
            tag_bits: 0,
            attr_bits: 0,
            marker: Vec::new(),
            backdrop: Vec::new(),
            fullscreen: Vec::new(),
            selection: Vec::new(),
            host: Vec::new(),
            slotted: Vec::new(),
            parts: FxHashMap::default(),
            scrollbars: Vec::new(),
            has_attr_selectors: false,
            has_fallback_selectors: false,
            features: Features::default(),
            sets: crate::invalidation::FeatureSets::default(),
            names: dom::StyleNames::default(),
            has: dom::HasArguments::default(),
            host_has: dom::HasArguments::default(),
        };
        let mut scope_host_eligible: Vec<bool> = Vec::new();
        let mut scope_targets: Vec<crate::invalidation::InvalidationFeatures> = Vec::new();
        if index.set.has_scopes() {
            let scope_count = index.set.scopes().len();
            index.scopes.reserve(scope_count);
            scope_host_eligible.reserve(scope_count);
            scope_targets.resize_with(scope_count, Default::default);
            let mut intern = |text: &str| pin_value(&mut pinned_values, text);
            for sid in 1..=scope_count {
                let node = index.set.scope_node(sid as u32);
                let mut fallback = false;
                let start = match node.start.as_deref() {
                    Some(list) => {
                        for sel in list.slice() {
                            number_names(sel, serial);
                        }
                        match index.bytecode.compile_scope_selector_list(
                            list.slice(),
                            serial,
                            &mut intern,
                        ) {
                            Some(range) => Some(range),
                            None => {
                                fallback = true;
                                None
                            }
                        }
                    }
                    None => None,
                };
                let end = match node.end.as_deref() {
                    Some(list) => {
                        for sel in list.slice() {
                            number_names(sel, serial);
                        }
                        match index.bytecode.compile_scope_selector_list(
                            list.slice(),
                            serial,
                            &mut intern,
                        ) {
                            Some(range) => Some(range),
                            None => {
                                fallback = true;
                                None
                            }
                        }
                    }
                    None => None,
                };
                if fallback {
                    index.has_fallback_selectors = true;
                }
                index.scopes.push(CompiledScope {
                    start,
                    end,
                    fallback,
                });
                let parent_ok =
                    node.parent == 0 || scope_host_eligible[node.parent.saturating_sub(1) as usize];
                let own_ok = match node.start.as_deref() {
                    None => true,
                    Some(list) => list.slice().iter().any(|sel| {
                        css::rule_set::subject_has_host(sel)
                            || (node.parent != 0 && subject_can_match_scope(sel))
                    }),
                };
                scope_host_eligible.push(parent_ok && own_ok);
            }
        }
        let mut found = Vec::new();
        for rule in 0..index.set.rules().len() {
            let scope_id = index.set.rule_scope_id(rule);
            let is_scoped = scope_id != 0;
            let scope_host = is_scoped
                && scope_host_eligible
                    .get(scope_id.saturating_sub(1) as usize)
                    .copied()
                    .unwrap_or(false);
            let selectors = index.set.rule_selectors(rule).slice();
            let mut analyzed = smallvec::SmallVec::<[Analyzed; 4]>::with_capacity(selectors.len());
            for selector in selectors {
                number_names(selector, serial);
                index.features.add(selector, false);
                match crate::invalidation::SiblingReach::of(selector).0 {
                    Some(run) => index.features.reach = index.features.reach.max(run),
                    None => index.features.reach_any = true,
                }
                index.sets.add_selector(selector);
                add_names(&mut index.names, selector);
                has_arguments::add_selector(&mut index.has, &mut index.host_has, selector);
                if is_scoped {
                    record_scope_subject_targets(
                        &index.set,
                        scope_id,
                        selector,
                        &mut scope_targets,
                    );
                }
                let info = analyze(
                    selector,
                    serial,
                    is_scoped,
                    scope_host,
                    &mut pinned_values,
                    &mut index.bytecode,
                );
                index.has_attr_selectors |= info.has_subject_attr;
                analyzed.push(info);
            }
            for (at, selector) in selectors.iter().enumerate() {
                index
                    .scrollbars
                    .extend(ScrollbarRule::of(selector, rule as u32, at as u32));
                let info = &analyzed[at];
                if info.target == TARGET_SKIP {
                    continue;
                }
                // Only set `COLD_MULTI_SELECTOR` if another active selector in
                // the same rule for the same target is not mutually exclusive
                // with this selector (or if this selector lives in mixed-case
                // attribute buckets where one element could hold both spellings).
                let multi = info.force_multi
                    || analyzed.iter().enumerate().any(|(other_idx, other)| {
                        other_idx != at
                            && other.target == info.target
                            && !mutually_exclusive(info, other)
                    });
                let mut flags = (info.covered as u8) & COLD_COVERED_MASK;
                if multi {
                    flags |= COLD_MULTI_SELECTOR;
                }
                flags |= ((info.skip_key as u8) << COLD_SKIP_KEY_SHIFT) & COLD_SKIP_KEY_MASK;
                if info.requires_html_ns {
                    flags |= COLD_REQUIRES_HTML_NS;
                }
                if info.requires_svg_ns {
                    flags |= COLD_REQUIRES_SVG_NS;
                }
                let cold_idx =
                    u32::try_from(index.cold.len()).expect("fewer than 2^32 indexed selectors");
                if info.code_len == 0 && info.covered == Covered::None {
                    index.has_fallback_selectors = true;
                }
                index.cold.push(ColdEntry {
                    rule: rule as u32,
                    selector: at as u32,
                    specificity: selector.specificity(),
                    code_or_name: info.code_or_name,
                    code_len: info.code_len,
                    target: info.target,
                    flags,
                });
                let hot = HotEntry::new(
                    cold_idx,
                    info.subject_bloom,
                    // `name_hash` is ASCII case-insensitive: they hold in a
                    // quirks mode document too.
                    AncestorHashes::new(selector, SelectorsQuirksMode::NoQuirks).packed_hashes,
                    info.requires_html_ns,
                    info.requires_svg_ns,
                );
                found.push((info.bucket.clone(), info.also_host, info.target, hot));
            }
        }
        for (bucket, also_host, target, entry) in found {
            if also_host {
                let mut host_entry = entry;
                host_entry.subject_bloom = 0;
                index.host.push(host_entry);
            }
            match bucket {
                Bucket::Host => index.host.push(entry),
                Bucket::Slotted => index.slotted.push(entry),
                Bucket::ShadowPart(id) => index.parts.entry(id).or_default().push(entry),
                _ if target == 3 => index.marker.push(entry),
                _ if target == 4 => index.backdrop.push(entry),
                _ if target == 5 => index.selection.push(entry),
                Bucket::Id(addr) => {
                    index.id_bits |= id_key_bit(addr);
                    index.ids.entry(addr).or_default().push(entry);
                }
                Bucket::Class(lower) => {
                    index.class_bits |= class_key_bit(names::lower_hash(lower));
                    index.classes.entry(lower).or_default().push(entry);
                }
                Bucket::Tag(name, lower) => {
                    index.tag_bits |= tag_key_bit(names::lower_hash(lower));
                    index.tags.entry(name).or_default().push(entry);
                    if lower != name {
                        index.tags.entry(lower).or_default().push(entry);
                    }
                }
                Bucket::Tags(pairs) => {
                    let mut inserted = smallvec::SmallVec::<[NameId; 8]>::new();
                    for (name, lower) in pairs {
                        index.tag_bits |= tag_key_bit(names::lower_hash(lower));
                        if !inserted.contains(&name) {
                            inserted.push(name);
                            index.tags.entry(name).or_default().push(entry);
                        }
                        if lower != name && !inserted.contains(&lower) {
                            inserted.push(lower);
                            index.tags.entry(lower).or_default().push(entry);
                        }
                    }
                }
                Bucket::Attr(name, lower) => {
                    index.attr_bits |= attr_key_bit(names::lower_hash(lower));
                    index.attrs.entry(name).or_default().push(entry);
                    if lower != name {
                        index.attrs.entry(lower).or_default().push(entry);
                    }
                }
                Bucket::Fullscreen => index.fullscreen.push(entry),
                Bucket::Other => index.other.push(entry),
            }
        }
        if index.set.has_scopes() {
            for sid in 1..=index.set.scopes().len() {
                let targets = &scope_targets[sid.saturating_sub(1)];
                if targets.is_empty() {
                    continue;
                }
                let node = index.set.scope_node(sid as u32);
                for list in [node.start.as_deref(), node.end.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    for sel in list.slice() {
                        index.features.add_with_depth(sel, true, true, true);
                        match crate::invalidation::SiblingReach::of(sel).0 {
                            Some(run) => index.features.reach = index.features.reach.max(run),
                            None => index.features.reach_any = true,
                        }
                        index.sets.add_scope_selector(sel, targets);
                        add_names(&mut index.names, sel);
                        has_arguments::add_selector(&mut index.has, &mut index.host_has, sel);
                    }
                }
            }
        }
        (index, pinned_values)
    }

    #[inline(always)]
    pub(crate) fn cold(&self, entry: HotEntry) -> ColdEntry {
        self.cold[entry.cold_idx()]
    }

    /// Visits every tree-bucket slice that an element with `keys` may match
    /// (excluding `::marker` and `::selection`, which live in their own
    /// dedicated buckets). `for_each_attr` is only called when `self.attr_bits`
    /// intersects `keys.attr_bits`.
    pub(crate) fn for_each_tree_bucket(
        &self,
        keys: &ElementKeys<'_>,
        quirks: bool,
        for_each_attr: impl FnOnce(&mut dyn FnMut(NameId)),
        mut visit: impl FnMut(&[HotEntry], BucketProbe),
    ) {
        if self.id_bits != 0 {
            if quirks {
                for rules in self.ids.values() {
                    visit(rules, BucketProbe::Id);
                }
            } else if (self.id_bits & keys.id_bit) != 0
                && let Some(id) = keys.id_addr
                && let Some(rules) = self.ids.get(&id)
            {
                visit(rules, BucketProbe::Id);
            } else {
                #[cfg(debug_assertions)]
                if let Some(id) = keys.id_addr {
                    debug_assert!(
                        !self.ids.contains_key(&id),
                        "id_bits missed an existing id bucket"
                    );
                }
            }
        }
        if (self.class_bits & keys.classes_bits) != 0 {
            for (i, class) in keys.classes.iter().enumerate() {
                if (self.class_bits & class_key_bit(class.hash)) == 0 {
                    #[cfg(debug_assertions)]
                    debug_assert!(
                        !self.classes.contains_key(&class.lower),
                        "class_bits missed an existing class bucket"
                    );
                    continue;
                }
                // Classes that differ only in ASCII case map to the same
                // lowercase bucket; scan each lowercase bucket at most once.
                if i > 0
                    && keys.classes[..i]
                        .iter()
                        .any(|prev| prev.lower == class.lower)
                {
                    continue;
                }
                if let Some(rules) = self.classes.get(&class.lower) {
                    visit(
                        rules,
                        BucketProbe::Class {
                            exact: class.name,
                            is_lower: class.name == class.lower,
                        },
                    );
                }
            }
        } else {
            #[cfg(debug_assertions)]
            for class in keys.classes {
                debug_assert!(
                    !self.classes.contains_key(&class.lower),
                    "class_bits missed an existing class bucket"
                );
            }
        }
        if (self.tag_bits & tag_key_bit(keys.local_hash)) != 0 {
            if let Some(rules) = self.tags.get(&keys.local) {
                visit(rules, BucketProbe::Tag);
            }
        } else {
            #[cfg(debug_assertions)]
            debug_assert!(
                !self.tags.contains_key(&keys.local),
                "tag_bits missed an existing tag bucket"
            );
        }
        if (self.attr_bits & keys.attr_bits) != 0 {
            let mut seen = smallvec::SmallVec::<[NameId; 8]>::new();
            for_each_attr(&mut |local| {
                if seen.contains(&local) {
                    return;
                }
                seen.push(local);
                if let Some(rules) = self.attrs.get(&local) {
                    visit(rules, BucketProbe::Other);
                }
            });
        }
        if !self.other.is_empty() {
            visit(&self.other, BucketProbe::Other);
        }
    }
}

/// The bucket fewest elements look in: the rightmost compound's id, else
/// its class, else its tag (or finite tag union from `:is()`/`:link`), else
/// its attribute, else `Other` (Blink's `RuleSet::FindBestRuleSetAndAdd`).
#[derive(Clone)]
enum Bucket {
    Host,
    Slotted,
    /// A UA shadow tree's element's (`::placeholder`): the DOM has none.
    ShadowPart(Box<str>),
    Id(usize),
    Class(NameId),
    Tag(NameId, NameId),
    Tags(smallvec::SmallVec<[(NameId, NameId); 6]>),
    Attr(NameId, NameId),
    Fullscreen,
    Other,
}

struct Analyzed {
    bucket: Bucket,
    /// True when the selector also contains `:host` / `:host()` inside a
    /// multi-branch subject `:is()` / `:where()` (e.g. `:is(:host, .a)`), so
    /// it must be indexed in `index.host` in addition to its tree bucket.
    also_host: bool,
    subject_bloom: u64,
    covered: Covered,
    code_or_name: u32,
    code_len: u16,
    skip_key: SkipKey,
    target: u8,
    requires_html_ns: bool,
    requires_svg_ns: bool,
    has_subject_attr: bool,
    force_multi: bool,
    /// Proven subject-level invariants for mutual-exclusivity dedup across
    /// selectors of the same rule.
    subject_tag_lower: Option<NameId>,
    subject_ns: Option<NameId>,
    subject_id_lower: Option<String>,
}

fn mutually_exclusive(a: &Analyzed, b: &Analyzed) -> bool {
    if let (Some(ta), Some(tb)) = (a.subject_tag_lower, b.subject_tag_lower)
        && ta != tb
    {
        return true;
    }
    if let (Some(na), Some(nb)) = (a.subject_ns, b.subject_ns)
        && na != nb
    {
        return true;
    }
    if let (Some(ia), Some(ib)) = (&a.subject_id_lower, &b.subject_id_lower)
        && ia != ib
    {
        return true;
    }
    false
}

/// Extracts a finite tag union from `:is(t1, t2, ...)` / `:where(t1, t2, ...)`
/// when every branch is a single compound with a `LocalName` (e.g. UA
/// `:is(dir, menu, ul)`). Returns `None` if any branch lacks a tag or is empty.
fn extract_is_tag_union(
    list: &[Selector<Impl>],
    serial: u32,
) -> Option<smallvec::SmallVec<[(NameId, NameId); 6]>> {
    if list.is_empty() || list.len() > 8 {
        return None;
    }
    let mut tags = smallvec::SmallVec::<[(NameId, NameId); 6]>::with_capacity(list.len());
    for sel in list {
        let mut iter = sel.iter();
        let mut found_tag = None;
        for component in &mut iter {
            if let Component::LocalName(local) = component {
                let name = local
                    .name
                    .1
                    .get(serial)
                    .unwrap_or_else(|| names::intern(&local.name.0));
                let lower = local
                    .lower_name
                    .1
                    .get(serial)
                    .unwrap_or_else(|| names::intern(&local.lower_name.0));
                found_tag = Some((name, lower));
            }
        }
        // Only hoist tag unions from single-compound branches (no combinators
        // that could apply the tag to a different element, wait: `iter` yields
        // the subject compound first, so even a complex branch like `div > p`
        // requires the subject to be `p`! Still keep it simple and require no
        // pseudo-element on the inner selector).
        if sel.pseudo_element().is_some() {
            return None;
        }
        tags.push(found_tag?);
    }
    Some(tags)
}

/// Extracts the best bucket key from the rightmost element compound of a
/// single-branch `:is(...)` or `:where(...)` (e.g. `.card { &:hover {} }`
/// expanded to `:is(.card):hover`), recursing through nested single-branch
/// `:is()` / `:where()` (Blink's `RuleSet::FindBestRuleSetAndAdd`).
#[expect(
    clippy::too_many_arguments,
    reason = "populates the caller's candidate bucket key slots directly without an intermediate struct"
)]
fn extract_single_is_keys<'a>(
    list: &'a [Selector<Impl>],
    serial: u32,
    id: &mut Option<&'a CssIdent>,
    class: &mut Option<&'a CssIdent>,
    tag: &mut Option<(&'a CssIdent, &'a CssIdent)>,
    attr_key: &mut Option<(NameId, NameId)>,
    has_subject_attr: &mut bool,
    subject_bloom: &mut u64,
) {
    let [inner] = list else {
        return;
    };
    if inner.pseudo_element().is_some() {
        return;
    }
    for component in inner.iter() {
        match component {
            Component::ID(name) => {
                *id = Some(name);
                *subject_bloom |= id_bloom_bits(name_hash(&name.0));
            }
            Component::Class(name) => {
                if class.is_none() {
                    *class = Some(name);
                }
                *subject_bloom |= class_bloom_bits(name_hash(&name.0));
            }
            Component::LocalName(name) => {
                *tag = Some((&name.name, &name.lower_name));
                *subject_bloom |= tag_bloom_bits(name_hash(&name.lower_name.0));
            }
            Component::AttributeInNoNamespaceExists {
                local_name,
                local_name_lower,
            } => {
                *has_subject_attr = true;
                *subject_bloom |= attr_bloom_bits(name_hash(&local_name_lower.0));
                if attr_key.is_none() {
                    let n = local_name
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&local_name.0));
                    let l = local_name_lower
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&local_name_lower.0));
                    *attr_key = Some((n, l));
                }
            }
            Component::AttributeInNoNamespace { local_name, .. } => {
                *has_subject_attr = true;
                *subject_bloom |= attr_bloom_bits(name_hash(&local_name.0));
                if attr_key.is_none() {
                    let n = local_name
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&local_name.0));
                    *attr_key = Some((n, n));
                }
            }
            Component::AttributeOther(attribute) => {
                *has_subject_attr = true;
                *subject_bloom |= attr_bloom_bits(name_hash(&attribute.local_name_lower.0));
                if attr_key.is_none() {
                    let n = attribute
                        .local_name
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&attribute.local_name.0));
                    let l = attribute
                        .local_name_lower
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&attribute.local_name_lower.0));
                    *attr_key = Some((n, l));
                }
            }
            Component::Is(nested) | Component::Where(nested) => {
                extract_single_is_keys(
                    nested.slice(),
                    serial,
                    id,
                    class,
                    tag,
                    attr_key,
                    has_subject_attr,
                    subject_bloom,
                );
            }
            _ => {}
        }
    }
}

/// Whether `selector`'s subject element compound contains `:scope`, `&`, or
/// `ImplicitScope` (directly or inside a subject `:is()` / `:where()`), so a
/// rule inside `@scope (:host)` or an implicit shadow-root `@scope` must also
/// be indexed in [`RuleIndex::host`].
fn subject_can_match_scope(selector: &Selector<Impl>) -> bool {
    let mut iter = selector.iter();
    loop {
        for component in &mut iter {
            match component {
                Component::Scope | Component::ImplicitScope | Component::ParentSelector => {
                    return true;
                }
                Component::Is(list) | Component::Where(list)
                    if list.slice().iter().any(subject_can_match_scope) =>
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

/// Static analysis of one selector at index-build time: chooses its narrowest
/// bucket, computes its 64-bit `subject_bloom`, detects unreachable top-level
/// `:visited`, determines whether hitting its bucket proves the entire
/// selector matches (`covered`), and compiles flat bytecode for everything else.
fn analyze(
    selector: &Selector<Impl>,
    serial: u32,
    is_scoped: bool,
    scope_can_match_host: bool,
    pinned_values: &mut Vec<DomString>,
    bytecode: &mut BytecodeStore,
) -> Analyzed {
    let mut id: Option<&CssIdent> = None;
    let mut class: Option<&CssIdent> = None;
    let mut tag: Option<(&CssIdent, &CssIdent)> = None;
    let mut attr_key: Option<(NameId, NameId)> = None;
    let mut is_id: Option<&CssIdent> = None;
    let mut is_class: Option<&CssIdent> = None;
    let mut is_tag: Option<(&CssIdent, &CssIdent)> = None;
    let mut is_attr_key: Option<(NameId, NameId)> = None;
    let mut is_tag_union: Option<smallvec::SmallVec<[(NameId, NameId); 6]>> = None;
    let mut has_link_pseudo = false;
    let mut has_fullscreen_pseudo = false;
    let (mut id_count, mut class_count, mut tag_count) = (0u32, 0u32, 0u32);
    let (mut host, mut slotted, mut part) = (false, false, None);
    let mut pseudo_has_extra = false;
    let mut subject_has_extra = is_scoped;
    let mut requires_html_ns = false;
    let mut requires_svg_ns = false;
    let mut subject_ns: Option<NameId> = None;
    let mut has_subject_attr = false;
    let mut subject_bloom = 0u64;
    let mut seen_side_effect = false;
    let mut unreachable_visited = false;

    let mut iter = selector.iter();
    let mut has_pseudo = false;
    if selector.pseudo_element().is_some() {
        has_pseudo = true;
        let mut pseudo_components = 0u32;
        for component in &mut iter {
            pseudo_components = pseudo_components.saturating_add(1);
            match component {
                Component::PseudoElement(pseudo) => {
                    part = part.or_else(|| pseudo.shadow_pseudo_id());
                }
                _ => pseudo_has_extra = true,
            }
        }
        if pseudo_components != 1 {
            pseudo_has_extra = true;
        }
        if iter.next_sequence() != Some(Combinator::PseudoElement) {
            subject_has_extra = true;
        }
    }

    for component in &mut iter {
        match component {
            Component::ID(name) => {
                id = Some(name);
                id_count = id_count.saturating_add(1);
                subject_bloom |= id_bloom_bits(name_hash(&name.0));
            }
            Component::Class(name) => {
                class = class.or(Some(name));
                class_count = class_count.saturating_add(1);
                subject_bloom |= class_bloom_bits(name_hash(&name.0));
            }
            Component::LocalName(name) => {
                tag = Some((&name.name, &name.lower_name));
                tag_count = tag_count.saturating_add(1);
                subject_bloom |= tag_bloom_bits(name_hash(&name.lower_name.0));
            }
            Component::AttributeInNoNamespaceExists {
                local_name,
                local_name_lower,
            } => {
                has_subject_attr = true;
                subject_bloom |= attr_bloom_bits(name_hash(&local_name_lower.0));
                if attr_key.is_none() {
                    let n = local_name
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&local_name.0));
                    let l = local_name_lower
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&local_name_lower.0));
                    attr_key = Some((n, l));
                }
                subject_has_extra = true;
            }
            Component::AttributeInNoNamespace { local_name, .. } => {
                has_subject_attr = true;
                subject_bloom |= attr_bloom_bits(name_hash(&local_name.0));
                if attr_key.is_none() {
                    let n = local_name
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&local_name.0));
                    attr_key = Some((n, n));
                }
                subject_has_extra = true;
            }
            Component::AttributeOther(attribute) => {
                has_subject_attr = true;
                subject_bloom |= attr_bloom_bits(name_hash(&attribute.local_name_lower.0));
                if attr_key.is_none() {
                    let n = attribute
                        .local_name
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&attribute.local_name.0));
                    let l = attribute
                        .local_name_lower
                        .1
                        .get(serial)
                        .unwrap_or_else(|| names::intern(&attribute.local_name_lower.0));
                    attr_key = Some((n, l));
                }
                subject_has_extra = true;
            }
            Component::ExplicitUniversalType | Component::ExplicitAnyNamespace => {}
            Component::ExplicitNoNamespace => {
                subject_ns = Some(names::NONE);
                subject_has_extra = true;
            }
            Component::DefaultNamespace(url) | Component::Namespace(_, url) => {
                let ns = url.1.get(serial).unwrap_or_else(|| names::intern(&url.0));
                subject_ns = Some(ns);
                if ns == names::HTML_NAMESPACE {
                    requires_html_ns = true;
                } else if ns == names::SVG_NAMESPACE {
                    requires_svg_ns = true;
                } else {
                    subject_has_extra = true;
                }
            }
            Component::Host(_) => {
                host = true;
                subject_has_extra = true;
            }
            Component::Slotted(_) => {
                slotted = true;
                subject_has_extra = true;
            }
            Component::PseudoElement(pseudo) => {
                part = part.or_else(|| pseudo.shadow_pseudo_id());
                subject_has_extra = true;
            }
            Component::NonTSPseudoClass(pc) => {
                match pc {
                    PseudoClass::Visited if !seen_side_effect => {
                        unreachable_visited = true;
                    }
                    PseudoClass::Link | PseudoClass::AnyLink => {
                        has_link_pseudo = true;
                    }
                    PseudoClass::Fullscreen => {
                        has_fullscreen_pseudo = true;
                    }
                    _ => {}
                }
                if crate::invalidation::pseudo_class_state(pc) != 0 {
                    seen_side_effect = true;
                }
                subject_has_extra = true;
            }
            Component::Is(list) | Component::Where(list) => {
                let slice = list.slice();
                if slice.len() == 1 {
                    extract_single_is_keys(
                        slice,
                        serial,
                        &mut is_id,
                        &mut is_class,
                        &mut is_tag,
                        &mut is_attr_key,
                        &mut has_subject_attr,
                        &mut subject_bloom,
                    );
                } else if is_tag_union.is_none() {
                    is_tag_union = extract_is_tag_union(slice, serial);
                }
                seen_side_effect = true;
                subject_has_extra = true;
            }
            Component::Empty | Component::Nth(_) | Component::NthOf(_) | Component::Has(_) => {
                seen_side_effect = true;
                subject_has_extra = true;
            }
            _ => {
                subject_has_extra = true;
            }
        }
    }
    let first_combinator = iter.next_sequence();
    let has_left_combinator = first_combinator.is_some();

    let mut intern = |text: &str| pin_value(pinned_values, text);

    let has_nested_host = !host && css::rule_set::subject_has_host(selector);
    let only_host = host || css::rule_set::subject_only_host(selector);
    let mut force_multi = false;
    let mut key_from_is = false;
    let bucket = if slotted {
        Bucket::Slotted
    } else if only_host {
        Bucket::Host
    } else if let Some(id) = part {
        Bucket::ShadowPart(id.into())
    } else if let Some(id_ident) = id.or(is_id) {
        key_from_is = id.is_none();
        Bucket::Id(intern(&id_ident.0))
    } else if let Some(class_ident) = class.or(is_class) {
        key_from_is = class.is_none();
        Bucket::Class(names::intern(&class_ident.0.to_ascii_lowercase()))
    } else if let Some((name, lower)) = tag.or(is_tag) {
        key_from_is = tag.is_none();
        let name_id = name.1.get(serial).unwrap_or_else(|| names::intern(&name.0));
        let lower_id = lower
            .1
            .get(serial)
            .unwrap_or_else(|| names::intern(&lower.0));
        Bucket::Tag(name_id, lower_id)
    } else if let Some(tags) = is_tag_union {
        key_from_is = true;
        Bucket::Tags(tags)
    } else if has_link_pseudo && !has_pseudo {
        // `:link` / `:any-link` can only ever match HTML `<a>` or `<area>`.
        requires_html_ns = true;
        subject_ns = Some(names::HTML_NAMESPACE);
        Bucket::Tags(smallvec::smallvec![
            (names::local::A, names::local::A),
            (names::local::AREA, names::local::AREA),
        ])
    } else if let Some((name, lower)) = attr_key.or(is_attr_key) {
        key_from_is = attr_key.is_none();
        if name != lower {
            force_multi = true;
        }
        Bucket::Attr(name, lower)
    } else if has_fullscreen_pseudo {
        Bucket::Fullscreen
    } else {
        Bucket::Other
    };
    let also_host = (has_nested_host
        || (scope_can_match_host && subject_can_match_scope(selector)))
        && !only_host
        && !slotted
        && part.is_none();

    let is_part_bucket = matches!(bucket, Bucket::ShadowPart(_));
    let mut target = selector_target(selector, is_part_bucket);
    // An unreachable top-level `:visited` selector with no combinators to its
    // left and no preceding side-effecting component can never match or record
    // any flags/dependencies.
    if unreachable_visited && !has_left_combinator && !pseudo_has_extra {
        target = TARGET_SKIP;
    }

    let subject_tag_lower = tag.map(|(_, lower)| {
        lower
            .1
            .get(serial)
            .unwrap_or_else(|| names::intern(&lower.0))
    });
    let subject_id_lower = id.map(|ident| ident.0.to_ascii_lowercase());

    if target == TARGET_SKIP {
        return Analyzed {
            bucket,
            also_host: false,
            subject_bloom: 0,
            covered: Covered::None,
            code_or_name: 0,
            code_len: 0,
            skip_key: SkipKey::None,
            target: TARGET_SKIP,
            requires_html_ns: false,
            requires_svg_ns: false,
            has_subject_attr,
            force_multi: false,
            subject_tag_lower,
            subject_ns,
            subject_id_lower,
        };
    }

    let is_tree_bucket = !matches!(
        bucket,
        Bucket::Host | Bucket::Slotted | Bucket::ShadowPart(_)
    );
    let strip_stateless_pseudo = has_pseudo && matches!(target, 1..=4);
    if !is_tree_bucket {
        // Compile bytecode for `:host`, `::slotted()`, and UA shadow parts too.
        let compiled = bytecode.compile_selector(
            selector,
            serial,
            strip_stateless_pseudo,
            BucketKeyHint::None,
            &mut intern,
        );
        let (code_or_name, code_len, skip_key) = match compiled {
            Some(range) => (range.start, range.len, range.skip_key),
            None => (0, 0, SkipKey::None),
        };
        return Analyzed {
            bucket,
            also_host: false,
            subject_bloom: 0,
            covered: Covered::None,
            code_or_name,
            code_len,
            skip_key,
            target,
            requires_html_ns: false,
            requires_svg_ns: false,
            has_subject_attr: false,
            force_multi: false,
            subject_tag_lower,
            subject_ns,
            subject_id_lower,
        };
    }

    // `::marker` (target 3), `::backdrop` (target 4), and `::selection`
    // (target 5) live in flat pseudo buckets rather than keyed id/class/tag
    // buckets, so only bare `::marker` / `::backdrop` (`Bucket::Other`) can be
    // `Covered::Universal` and none can skip a bucket key.
    let in_keyed_bucket = !matches!(target, 3..=5);
    let plain_target = !has_pseudo || matches!(target, 1..=4);
    let can_cover = !has_left_combinator && !subject_has_extra && !pseudo_has_extra && plain_target;

    let (covered, covered_name) = if !can_cover {
        (Covered::None, 0)
    } else if !in_keyed_bucket {
        match (&bucket, id_count, class_count, tag_count) {
            (Bucket::Other, 0, 0, 0) => (Covered::Universal, 0),
            _ => (Covered::None, 0),
        }
    } else {
        match (&bucket, id_count, class_count, tag_count) {
            (Bucket::Id(_), 1, 0, 0) => {
                let str_idx = bytecode.intern_str(&id.expect("id bucket").0, &mut intern);
                (Covered::Id, str_idx)
            }
            (Bucket::Class(_), 0, 1, 0) => {
                let exact = class
                    .and_then(|ident| ident.1.get(serial))
                    .unwrap_or_else(|| names::intern(&class.expect("class bucket").0));
                (Covered::Class, exact)
            }
            (Bucket::Tag(name_id, lower_id), 0, 0, 1) => {
                if name_id == lower_id {
                    (Covered::TagLower, 0)
                } else {
                    (Covered::TagMixed, *name_id)
                }
            }
            (Bucket::Other, 0, 0, 0) => (Covered::Universal, 0),
            _ => (Covered::None, 0),
        }
    };

    if covered != Covered::None {
        return Analyzed {
            bucket,
            also_host: false,
            subject_bloom,
            covered,
            code_or_name: covered_name,
            code_len: 0,
            skip_key: SkipKey::None,
            target,
            requires_html_ns,
            requires_svg_ns,
            has_subject_attr,
            force_multi,
            subject_tag_lower,
            subject_ns,
            subject_id_lower,
        };
    }

    // Choose bucket-key op hoist hint when the selector lives in a keyed bucket
    // derived from its direct subject compound (never skip across `:is()` /
    // `:where()` boundaries).
    let key_hint = if !in_keyed_bucket || key_from_is {
        BucketKeyHint::None
    } else {
        match &bucket {
            Bucket::Tag(name_id, lower_id) if name_id == lower_id => {
                BucketKeyHint::LowerTag(*lower_id)
            }
            Bucket::Class(lower_id) => {
                let exact = class
                    .and_then(|ident| ident.1.get(serial))
                    .unwrap_or_else(|| names::intern(&class.expect("class bucket").0));
                if exact == *lower_id {
                    BucketKeyHint::LowerClass(*lower_id)
                } else {
                    BucketKeyHint::None
                }
            }
            Bucket::Id(addr) => BucketKeyHint::Id(*addr),
            _ => BucketKeyHint::None,
        }
    };

    let compiled = bytecode.compile_selector(
        selector,
        serial,
        strip_stateless_pseudo,
        key_hint,
        &mut intern,
    );
    let (code_or_name, code_len, skip_key) = match compiled {
        Some(range) => (range.start, range.len, range.skip_key),
        None => (0, 0, SkipKey::None),
    };

    Analyzed {
        bucket,
        also_host,
        subject_bloom,
        covered: Covered::None,
        code_or_name,
        code_len,
        skip_key,
        target,
        requires_html_ns,
        requires_svg_ns,
        has_subject_attr,
        force_multi,
        subject_tag_lower,
        subject_ns,
        subject_id_lower,
    }
}

/// Numbers each name `selector` compares (tags, classes, namespaces,
/// attributes' local names, inside `:is()` and the like too) on the thread
/// of serial `serial`: matching then compares numbers.
pub(crate) fn number_names(selector: &Selector<Impl>, serial: u32) {
    let number = |ident: &CssIdent| {
        if ident.1.get(serial).is_none() {
            ident.1.set(serial, names::intern(&ident.0));
        }
    };
    for component in selector.iter_raw_match_order() {
        match component {
            Component::LocalName(name) => {
                number(&name.name);
                number(&name.lower_name);
            }
            Component::Class(name) => number(name),
            Component::DefaultNamespace(url) | Component::Namespace(_, url) => number(url),
            Component::AttributeInNoNamespaceExists {
                local_name,
                local_name_lower,
            } => {
                number(local_name);
                number(local_name_lower);
            }
            Component::AttributeInNoNamespace { local_name, .. } => number(local_name),
            Component::AttributeOther(attribute) => {
                number(&attribute.local_name);
                number(&attribute.local_name_lower);
                if let Some(NamespaceConstraint::Specific((_, url))) = &attribute.namespace {
                    number(url);
                }
            }
            Component::Negation(list) | Component::Is(list) | Component::Where(list) => {
                for selector in list.slice() {
                    number_names(selector, serial);
                }
            }
            Component::NthOf(data) => {
                for selector in data.selectors() {
                    number_names(selector, serial);
                }
            }
            Component::Has(relatives) => {
                for relative in relatives {
                    number_names(&relative.selector, serial);
                }
            }
            Component::Slotted(selector) | Component::Host(Some(selector)) => {
                number_names(selector, serial);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::Op;

    fn index_of(css_text: &str, user_agent: bool) -> PinnedRuleIndex {
        let mut log = css::stylesheet::ParseLog::default();
        let origin = if user_agent {
            css::stylesheet::Origin::UserAgent
        } else {
            css::stylesheet::Origin::Author
        };
        let sheet = css::stylesheet::Stylesheet::parse(css_text, origin, &mut log);
        let mut set = RuleSet::default();
        set.add_rules(
            &sheet.rules,
            &css::media::MediaEnvironment::new(0.0, 0.0, 1.0),
            0,
        );
        PinnedRuleIndex::new(set, 1)
    }

    #[test]
    fn hot_and_cold_entry_sizes_and_classification() {
        let idx = index_of(
            "
            #hero { color: red }
            .card { color: red }
            .Mixed { color: red }
            div { color: red }
            DIV { color: red }
            * { color: red }
            .card::before { content: 'x' }
            div.card { color: red }
            .a.b { color: red }
            .parent .card { color: red }
            .card:hover { color: red }
            .card[data-x] { color: red }
            .card::selection { color: red }
            .m1, .m2 { color: red }
            .t1, .t1::before { color: red }
            h1, h2, h3 { font-weight: bold }
            #id1, #id2 { color: green }
            ",
            false,
        );

        assert_eq!(std::mem::size_of::<HotEntry>(), 24);
        assert_eq!(std::mem::size_of::<ColdEntry>(), 20);
        assert!(idx.has_attr_selectors);

        let hero_str = dom::intern_value("hero");
        let hero_hot = idx.ids[&hero_str.addr()][0];
        let hero = idx.cold(hero_hot);
        assert_eq!(hero.covered(), Covered::Id);
        assert!(!hero.has_bytecode());
        assert!(!hero.requires_html_ns());
        assert!(!hero.is_multi_selector());
        assert_eq!(hero_hot.subject_bloom, id_bloom_bits(name_hash("hero")));
        let hero_keys = ElementKeys::new(
            names::local::DIV,
            names::HTML_NAMESPACE,
            true,
            Some((hero_str.addr(), name_hash("hero"))),
            &[],
            0,
            0,
        );
        assert_eq!(
            hero.eval_covered(&hero_keys, false, BucketProbe::Id, |_| false),
            Some(true)
        );
        assert_eq!(
            hero.eval_covered(&hero_keys, true, BucketProbe::Id, |str_idx| {
                idx.bytecode.strings[str_idx as usize]
                    .text
                    .eq_ignore_ascii_case("HERO")
            }),
            Some(true)
        );
        assert_eq!(
            hero.eval_covered(&hero_keys, true, BucketProbe::Id, |_| false),
            Some(false)
        );

        let card_bucket = &idx.classes[&names::intern("card")];
        // .card, .card::before, div.card, .parent .card, .card:hover, .card[data-x]
        // (`.card::selection` is routed to `idx.selection`).
        assert_eq!(card_bucket.len(), 6);
        assert_eq!(idx.cold(card_bucket[0]).covered(), Covered::Class);
        assert_eq!(idx.cold(card_bucket[0]).code_or_name, names::intern("card"));
        assert!(!idx.cold(card_bucket[0]).has_bytecode());
        assert_eq!(idx.cold(card_bucket[0]).target, 0);
        assert_eq!(idx.cold(card_bucket[1]).covered(), Covered::Class);
        assert_eq!(idx.cold(card_bucket[1]).target, 1); // ::before
        assert_eq!(idx.cold(card_bucket[2]).covered(), Covered::None); // div.card -> bytecode
        assert!(idx.cold(card_bucket[2]).has_bytecode());
        assert_eq!(idx.cold(card_bucket[2]).skip_key(), SkipKey::LowerClass);
        assert_eq!(
            card_bucket[2].subject_bloom,
            tag_bloom_bits(name_hash("div")) | class_bloom_bits(name_hash("card"))
        );
        assert!(idx.cold(card_bucket[3]).has_bytecode()); // .parent .card
        assert!(idx.cold(card_bucket[4]).has_bytecode()); // .card:hover -> bytecode!
        assert!(idx.cold(card_bucket[5]).has_bytecode()); // .card[data-x] -> bytecode!
        assert_eq!(
            card_bucket[5].subject_bloom,
            class_bloom_bits(name_hash("card")) | attr_bloom_bits(name_hash("data-x"))
        );

        // `.card::selection` lives in dedicated `selection` bucket with bytecode.
        assert_eq!(idx.selection.len(), 1);
        let sel_cold = idx.cold(idx.selection[0]);
        assert_eq!(sel_cold.target, 5);
        assert!(sel_cold.has_bytecode());
        assert_eq!(sel_cold.skip_key(), SkipKey::None);

        let mixed = idx.cold(idx.classes[&names::intern("mixed")][0]);
        assert_eq!(mixed.covered(), Covered::Class);
        assert_eq!(mixed.code_or_name, names::intern("Mixed"));

        let div_bucket = &idx.tags[&names::intern("div")];
        assert_eq!(div_bucket.len(), 2);
        assert_eq!(idx.cold(div_bucket[0]).covered(), Covered::TagLower);
        assert_eq!(idx.cold(div_bucket[1]).covered(), Covered::TagMixed);
        assert_eq!(idx.cold(div_bucket[1]).code_or_name, names::intern("DIV"));

        assert_eq!(idx.other.len(), 1);
        assert_eq!(idx.cold(idx.other[0]).covered(), Covered::Universal);

        // `.m1, .m2` shares target 0 and classes aren't mutually exclusive -> multi = true.
        assert!(
            idx.cold(idx.classes[&names::intern("m1")][0])
                .is_multi_selector()
        );
        assert!(
            idx.cold(idx.classes[&names::intern("m2")][0])
                .is_multi_selector()
        );
        // `.t1, .t1::before` targets 0 and 1 -> multi = false.
        let t1_bucket = &idx.classes[&names::intern("t1")];
        assert_eq!(t1_bucket.len(), 2);
        assert!(!idx.cold(t1_bucket[0]).is_multi_selector());
        assert!(!idx.cold(t1_bucket[1]).is_multi_selector());
        // `h1, h2, h3` and `#id1, #id2` are mutually exclusive -> multi = false!
        assert!(!idx.cold(idx.tags[&names::local::H1][0]).is_multi_selector());
        assert!(!idx.cold(idx.tags[&names::local::H2][0]).is_multi_selector());
        assert!(
            !idx.cold(idx.ids[&dom::intern_value("id1").addr()][0])
                .is_multi_selector()
        );
    }

    #[test]
    fn user_agent_default_namespace_and_svg_namespace_bits() {
        let ua = index_of("div { display: block } svg|rect { display: inline }", true);
        let div_hot = ua.tags[&names::intern("div")][0];
        let div = ua.cold(div_hot);
        assert_eq!(div.covered(), Covered::TagLower);
        assert!(div.requires_html_ns());
        let rect_hot = ua.tags[&names::intern("rect")][0];
        let rect = ua.cold(rect_hot);
        assert_eq!(rect.covered(), Covered::TagLower);
        assert!(rect.requires_svg_ns());
        assert!(!rect.requires_html_ns());

        let html_div = ElementKeys::new(
            names::local::DIV,
            names::HTML_NAMESPACE,
            true,
            None,
            &[],
            0,
            0,
        );
        let svg_div = ElementKeys::new(
            names::local::DIV,
            names::SVG_NAMESPACE,
            true,
            None,
            &[],
            0,
            0,
        );
        assert!(div_hot.matches_namespace(&html_div));
        assert!(!div_hot.matches_namespace(&svg_div));
        assert_eq!(
            div.eval_covered(&html_div, false, BucketProbe::Tag, |_| false),
            Some(true)
        );
        assert_eq!(
            div.eval_covered(&svg_div, false, BucketProbe::Tag, |_| false),
            Some(false)
        );
        assert!(rect_hot.matches_namespace(&svg_div));
        assert!(!rect_hot.matches_namespace(&html_div));
    }

    #[test]
    fn non_tree_buckets_compile_bytecode_with_zero_subject_bloom() {
        let idx = index_of(
            "input::placeholder { color: red } :host(.a) { color: red } ::slotted(.b) { color: red }",
            false,
        );
        for hot in [
            idx.parts[css::selector::PLACEHOLDER_PSEUDO_ID][0],
            idx.host[0],
            idx.slotted[0],
        ] {
            let cold = idx.cold(hot);
            assert_eq!(hot.subject_bloom, 0);
            assert_eq!(cold.covered(), Covered::None);
            assert!(cold.has_bytecode());
            assert!(!cold.requires_html_ns());
            assert!(!cold.requires_svg_ns());
        }
    }

    #[test]
    fn attribute_buckets_and_bytecode_compilation() {
        let idx = index_of(
            "
            [hidden] { display: none }
            [dir=rtl i] { direction: rtl }
            [*|viewBox] { width: 1px }
            .a > .b .c { color: red }
            .x + .y { color: blue }
            .p:hover .q { color: green }
            ",
            false,
        );
        assert!(idx.other.is_empty());
        assert_eq!(
            idx.attrs[&names::local::HIDDEN][0].subject_bloom,
            attr_bloom_bits(name_hash("hidden"))
        );
        assert_eq!(
            idx.attrs[&names::local::DIR][0].subject_bloom,
            attr_bloom_bits(name_hash("dir"))
        );
        assert_eq!(
            idx.attrs[&names::intern("viewBox")][0].subject_bloom,
            attr_bloom_bits(name_hash("viewbox"))
        );
        assert!(
            idx.cold(idx.attrs[&names::intern("viewBox")][0])
                .is_multi_selector()
        );

        let c_cold = idx.cold(idx.classes[&names::intern("c")][0]);
        assert!(c_cold.has_bytecode());
        assert_eq!(c_cold.skip_key(), SkipKey::LowerClass);
        assert!(c_cold.can_skip_first_op(
            BucketProbe::Class {
                exact: names::intern("c"),
                is_lower: true,
            },
            false
        ));
        assert!(!c_cold.can_skip_first_op(
            BucketProbe::Class {
                exact: names::intern("C"),
                is_lower: false,
            },
            false
        ));
        assert!(c_cold.can_skip_first_op(
            BucketProbe::Class {
                exact: names::intern("C"),
                is_lower: false,
            },
            true
        ));
        let (s, e) = c_cold.bytecode_range();
        assert_eq!(
            &idx.bytecode.ops[s..e],
            &[
                Op::Class {
                    exact: names::intern("c"),
                    lower: names::intern("c"),
                },
                Op::Descendant,
                Op::Class {
                    exact: names::intern("b"),
                    lower: names::intern("b"),
                },
                Op::Child,
                Op::Class {
                    exact: names::intern("a"),
                    lower: names::intern("a"),
                },
            ]
        );
        // Sibling combinators and ancestor pseudo-classes compile to bytecode too!
        let y_cold = idx.cold(idx.classes[&names::intern("y")][0]);
        assert!(y_cold.has_bytecode());
        let (ys, _ye) = y_cold.bytecode_range();
        assert_eq!(idx.bytecode.ops[ys + 1], Op::MarkLaterSiblings);
        assert!(idx.cold(idx.classes[&names::intern("q")][0]).has_bytecode());
    }

    #[test]
    fn ua_stylesheet_empties_other_and_uses_only_known_subject_attrs() {
        let mut log = css::stylesheet::ParseLog::default();
        let sheet = css::stylesheet::Stylesheet::parse(
            style_resolver::UA_CSS,
            css::stylesheet::Origin::UserAgent,
            &mut log,
        );
        let mut set = RuleSet::default();
        set.add_rules(
            &sheet.rules,
            &css::media::MediaEnvironment::new(800.0, 600.0, 1.0),
            0,
        );
        let ua = PinnedRuleIndex::new(set, 1);

        // `::marker` and `::backdrop` live in their own buckets, not `other`.
        assert_eq!(ua.marker.len(), 1);
        assert_eq!(ua.cold(ua.marker[0]).covered(), Covered::Universal);
        assert!(
            ua.backdrop
                .iter()
                .any(|h| ua.cold(*h).covered() == Covered::Universal),
            "bare `::backdrop` rule must live in ua.backdrop with Covered::Universal"
        );
        assert_eq!(
            ua.fullscreen.len(),
            1,
            "UA `:not(:root):fullscreen` rule must live in ua.fullscreen, not ua.other"
        );

        // `:visited` skipped, `:link` in `a`/`area`, `[hidden]`/`[dir]` in `attrs`,
        // `:is(dir, menu, ...)` in tag buckets: only `:focus-visible` (HTML),
        // `svg|*:focus-visible` (SVG), and `svg|*:not(svg|svg)` (SVG) remain in `other`!
        assert_eq!(ua.other.len(), 3);
        let html_other = ua
            .other
            .iter()
            .filter(|h| !ua.cold(**h).requires_svg_ns())
            .count();
        assert_eq!(
            html_other, 1,
            "only `:focus-visible` remains in ua.other for HTML elements"
        );
        // `:focus-visible` has no type/universal selector so default `@namespace`
        // does not apply to it; on an SVG element both `:focus-visible` and
        // `svg|*:focus-visible` can match, so `is_multi_selector()` must stay true!
        assert!(ua.cold(ua.other[0]).is_multi_selector());
        // `svg|*:not(svg|svg)` is a single-selector rule (`multi == false`).
        assert!(ua.other.iter().any(|h| !ua.cold(*h).is_multi_selector()));

        // Verify `collect_rule_blocks`'s UA-only attribute fast filter: it has
        // every subject attribute in `html.css`.
        for &attr_key in ua.attrs.keys() {
            assert!(
                is_ua_subject_attribute(attr_key),
                "unexpected UA subject attr bucket {attr_key:?}"
            );
        }
        for rule in 0..ua.set.rules().len() {
            for sel in ua.set.rule_selectors(rule).slice() {
                let mut iter = sel.iter();
                // A part's (`details[open]::details-content`) is matched
                // whatever attributes the part has: they are its host's.
                if sel
                    .pseudo_element()
                    .is_some_and(|pseudo| pseudo.shadow_pseudo_id().is_some())
                {
                    continue;
                }
                if sel.pseudo_element().is_some() {
                    for _ in &mut iter {}
                    let _ = iter.next_sequence();
                }
                for comp in &mut iter {
                    let local = match comp {
                        Component::AttributeInNoNamespaceExists {
                            local_name_lower, ..
                        } => Some(names::intern(&local_name_lower.0)),
                        Component::AttributeInNoNamespace { local_name, .. } => {
                            Some(names::intern(&local_name.0))
                        }
                        Component::AttributeOther(a) => Some(names::intern(&a.local_name_lower.0)),
                        _ => None,
                    };
                    if let Some(local) = local {
                        assert!(
                            is_ua_subject_attribute(local),
                            "unexpected UA subject attr {local:?} in selector {sel:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn key_bits_cover_every_inserted_bucket() {
        let idx = index_of(
            "#one { color: red } .cls { color: red } span { color: red } [data-k] { color: red }",
            false,
        );
        let one = dom::intern_value("one");
        assert_ne!(idx.id_bits & id_key_bit(one.addr()), 0);
        assert_ne!(
            idx.class_bits & class_key_bit(names::lower_hash(names::intern("cls"))),
            0
        );
        assert_ne!(
            idx.tag_bits & tag_key_bit(names::lower_hash(names::local::SPAN)),
            0
        );
        assert_ne!(
            idx.attr_bits & attr_key_bit(names::lower_hash(names::intern("data-k"))),
            0
        );
        assert!(!index_of("div { color: red }", false).has_attr_selectors);
    }

    #[test]
    fn pinned_rule_index_shares_sync_arc_across_threads() {
        let pinned = index_of(
            "#hero[data-k=\"val\"] { color: red } .card { width: 10px }",
            false,
        );
        let cloned = pinned.clone();
        assert!(pinned.ptr_eq(&cloned));
        let other = index_of(".card { width: 10px }", false);
        assert!(!pinned.ptr_eq(&other));

        let hero_addr = dom::intern_value("hero").addr();
        let shared = Arc::clone(pinned.arc());
        std::thread::spawn(move || {
            assert_ne!(shared.id_bits & id_key_bit(hero_addr), 0);
            assert!(shared.ids.contains_key(&hero_addr));
            assert!(shared.has_attr_selectors);
            assert!(!shared.bytecode.ops.is_empty());
        })
        .join()
        .expect("worker thread read RuleIndex cleanly");
    }

    #[test]
    fn single_branch_is_buckets_nested_selectors() {
        let idx = index_of(
            ".card { &:hover { color: red } }\n\
             #hero { &.active { color: red } }\n\
             .a { .b { &:hover { color: red } } }\n\
             section { &:focus { color: red } }\n\
             [data-x] { &:hover { color: red } }\n\
             :host { &::before { content: 'x' } }\n\
             :host, .mixed { & { color: red } }",
            false,
        );
        let card = names::intern("card");
        let active = names::intern("active");
        let b = names::intern("b");
        let section = names::intern("section");
        let data_x = names::intern("data-x");
        let hero_addr = dom::intern_value("hero").addr();

        // `.card { &:hover }` -> `:is(.card):hover` lands in `classes["card"]` with `SkipKey::None`.
        let card_entries = idx.classes.get(&card).expect("card bucket");
        assert!(
            card_entries
                .iter()
                .any(|e| idx.cold(*e).rule == 1 && idx.cold(*e).skip_key() == SkipKey::None),
            "nested `:is(.card):hover` should bucket under `.card` without skipping first op"
        );
        assert!(
            idx.other.iter().all(|e| idx.cold(*e).rule != 1),
            "nested `:is(.card):hover` must not fall back to `other`"
        );

        // `#hero { &.active }` -> `:is(#hero).active` prefers narrower `#hero` id bucket, no skip.
        let hero_entries = idx.ids.get(&hero_addr).expect("hero bucket");
        assert!(
            hero_entries
                .iter()
                .any(|e| idx.cold(*e).rule == 3 && idx.cold(*e).skip_key() == SkipKey::None)
        );
        assert!(
            idx.classes
                .get(&active)
                .is_none_or(|v| v.iter().all(|e| idx.cold(*e).rule != 3))
        );

        // `.a { .b { &:hover } }` -> `:is(:is(.a) .b):hover` buckets under subject `.b`.
        let b_entries = idx.classes.get(&b).expect("b bucket");
        assert!(b_entries.iter().any(|e| idx.cold(*e).rule == 6));
        assert!(idx.other.iter().all(|e| idx.cold(*e).rule != 6));

        // `section { &:focus }` -> tag bucket `section`.
        let sec_entries = idx.tags.get(&section).expect("section bucket");
        assert!(sec_entries.iter().any(|e| idx.cold(*e).rule == 8));
        assert!(idx.other.iter().all(|e| idx.cold(*e).rule != 8));

        // `[data-x] { &:hover }` -> attr bucket `data-x` with `has_attr_selectors`.
        assert!(idx.has_attr_selectors);
        let attr_entries = idx.attrs.get(&data_x).expect("data-x bucket");
        assert!(attr_entries.iter().any(|e| idx.cold(*e).rule == 10));
        assert!(idx.other.iter().all(|e| idx.cold(*e).rule != 10));

        // `:host { &::before }` -> `host` bucket only.
        assert!(idx.host.iter().any(|e| idx.cold(*e).rule == 12));
        assert!(idx.other.iter().all(|e| idx.cold(*e).rule != 12));

        // `:host, .mixed { & }` -> in BOTH `host` (with `subject_bloom == 0`) and `other`.
        let mixed_host = idx
            .host
            .iter()
            .find(|e| idx.cold(**e).rule == 14)
            .expect("mixed host entry");
        assert_eq!(mixed_host.subject_bloom, 0);
        assert!(idx.other.iter().any(|e| idx.cold(*e).rule == 14));
    }
}
