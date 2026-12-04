//! A rule set's selectors by bucket, keyed by numbers (Blink's `RuleSet`,
//! whose buckets are by `AtomicString`): a tag's and a class's name's
//! number in the thread's names, an id's string in the thread's values
//! table by its address (ids aren't names: the names table keeps every
//! name it has until the thread ends, and a list whose items each have an
//! id would grow it for good). Made on the thread that matches with it,
//! which numbers each selector's names as it is made (`css::IdentAtom`),
//! so that matching compares numbers.
//!
//! Each bucket stores pre-analyzed [`BucketEntry`] records carrying a 64-bit
//! `subject_bloom`, static `covered` proof, precomputed `target`, and
//! `multi_selector` flag, while the index tracks 64-bit `id_bits`,
//! `class_bits`, and `tag_bits` summaries so `Walk::matching` scans hit
//! buckets directly without copying or sorting candidate lists.

use css::rule_set::RuleSet;
use css::selector::{CssIdent, Impl, PseudoElement, name_hash};
use dom::{DomString, NameId, names};
use rustc_hash::FxHashMap;
use selectors::attr::NamespaceConstraint;
use selectors::matching::QuirksMode as SelectorsQuirksMode;
use selectors::parser::{AncestorHashes, Combinator, Component, Selector};

/// Sentinel `BucketEntry::target` for a selector that cannot match in its
/// bucket (e.g. a shadow part pseudo-element placed on `:host` or `::slotted`).
const TARGET_SKIP: u8 = u8::MAX;

/// Bit flags on [`BucketEntry::flags`].
const FLAG_MULTI_SELECTOR: u8 = 1 << 0;
const FLAG_REQUIRES_HTML_NS: u8 = 1 << 1;

/// Domain-separation salts for 64-bit subject bloom bits so tag, class, id,
/// and attribute names with identical spelling (`div`, `.div`, `#div`, `[div]`)
/// map to distinct bit pairs.
const TAG_BLOOM_SALT: u32 = 0x1357_9BDF;
const CLASS_BLOOM_SALT: u32 = 0x2468_ACE1;
const ID_BLOOM_SALT: u32 = 0x55AA_33CC;
const ATTR_BLOOM_SALT: u32 = 0x9E37_5A5A;

/// One flat matching instruction for simple non-`covered` selectors (Blink's
/// `EasySelectorChecker`), stored in right-to-left match order inside
/// [`RuleIndex::easy_ops`].
///
/// Only side-effect-free components (`LocalName`, `Class`, `ID`, HTML default
/// namespace, `*`, plain `::before`/`::after`/`::marker`) and `Child`/
/// `Descendant` combinators are compiled here, so matching needs neither
/// `state_dependencies` nor `ElementSelectorFlags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EasyOp {
    /// Match the element's local name: `lower` if HTML element in an HTML
    /// document, else `name`.
    LocalName { name: NameId, lower: NameId },
    /// Match one of the element's classes: `lower` in quirks mode, `exact` in
    /// standards mode.
    Class { exact: NameId, lower: NameId },
    /// Match the element's `id` against `RuleIndex::id_strings[index]`.
    Id(u32),
    /// Require `namespace == names::HTML_NAMESPACE` (`DefaultNamespace(HTML)`).
    HtmlNamespace,
    /// Move to parent element (`>`).
    Child,
    /// Move to any ancestor element (` `).
    Descendant,
}

/// Whether hitting a [`BucketEntry`]'s bucket (plus cheap tag/class/namespace
/// checks) proves the entire selector matches without invoking
/// `selectors::matching`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Covered {
    None = 0,
    /// Single `#id` in standards mode (exact `DomString::addr()` bucket hit).
    Id = 1,
    /// Single `.class` (`covered_or_easy` is the selector's exact `NameId`).
    Class = 2,
    /// Single ASCII-lowercase `tag` (`name == lower_name`, bucket hit proves tag).
    TagLower = 3,
    /// Single mixed-case `tag` (`name != lower_name`, `covered_or_easy` is `name`).
    TagMixed = 4,
    /// Universal `*` (or bare `::before` / `::after` / `::marker`).
    Universal = 5,
}

/// One indexed selector inside a [`RuleIndex`] bucket (40 bytes).
#[derive(Debug, Clone, Copy)]
pub(crate) struct BucketEntry {
    pub(crate) rule: u32,
    pub(crate) selector: u32,
    pub(crate) specificity: u32,
    pub(crate) ancestor_hashes: [u32; 3],
    /// 64-bit bloom mask of top-level tag, classes, id, and attributes in the
    /// subject compound (0 for non-tree buckets such as `:host`, `::slotted`,
    /// and UA shadow parts).
    pub(crate) subject_bloom: u64,
    /// Exact `NameId` for [`Covered::Class`] / [`Covered::TagMixed`], or start
    /// offset into [`RuleIndex::easy_ops`] when `covered == Covered::None` and
    /// `easy_len > 0` (`0` otherwise).
    covered_or_easy: u32,
    /// Precomputed `target_index` (`0` = Element, `1` = Before, `2` = After,
    /// `3` = Marker, `4` = Selection).
    pub(crate) target: u8,
    pub(crate) covered: Covered,
    flags: u8,
    /// Length of the compiled [`EasyOp`] slice (`0` when `covered != None` or
    /// the selector requires full `selectors::matching`).
    easy_len: u8,
}

impl BucketEntry {
    #[inline(always)]
    pub(crate) fn is_multi_selector(self) -> bool {
        self.flags & FLAG_MULTI_SELECTOR != 0
    }

    #[inline(always)]
    pub(crate) fn requires_html_ns(self) -> bool {
        self.flags & FLAG_REQUIRES_HTML_NS != 0
    }

    #[inline(always)]
    pub(crate) fn has_easy(self) -> bool {
        self.easy_len != 0
    }

    #[inline(always)]
    pub(crate) fn easy_range(self) -> std::ops::Range<usize> {
        let start = self.covered_or_easy as usize;
        let end = start.saturating_add(usize::from(self.easy_len));
        start..end
    }

    /// Whether hitting this entry's bucket proves the entire selector matches
    /// an element with `keys` in `quirks` mode (`class_name` is the exact
    /// `NameId` of the class being probed when scanning a class bucket).
    #[inline(always)]
    pub(crate) fn is_covered(
        self,
        keys: &ElementKeys<'_>,
        quirks: bool,
        class_name: Option<NameId>,
    ) -> bool {
        if self.covered == Covered::None {
            return false;
        }
        if self.requires_html_ns() && !keys.is_html_ns {
            return false;
        }
        match self.covered {
            Covered::None => false,
            Covered::Id => !quirks,
            Covered::Class => quirks || class_name.is_some_and(|name| name == self.covered_or_easy),
            Covered::TagLower => true,
            // Mixed-case `LocalName` (`name != lower_name`) lives in both
            // `tags[name]` and `tags[lower]`. An HTML element in an HTML
            // document matches `lower_name` (`local != name`), whereas any
            // other element matches `name` (`local == name`).
            Covered::TagMixed => (keys.local == self.covered_or_easy) != keys.is_html_in_html_doc,
            Covered::Universal => true,
        }
    }
}

/// Element-level matching keys and bloom summaries computed once per element
/// and reused across all [`RuleIndex`] sources (UA, author, shadow).
pub(crate) struct ElementKeys<'gc> {
    pub(crate) local: NameId,
    pub(crate) local_hash: u32,
    pub(crate) is_html_ns: bool,
    pub(crate) is_html_in_html_doc: bool,
    pub(crate) id_addr: Option<usize>,
    pub(crate) id_bit: u64,
    pub(crate) classes: &'gc [dom::ClassName],
    pub(crate) classes_bits: u64,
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
    ) -> Self {
        let local_hash = names::lower_hash(local);
        let is_html_ns = namespace == names::HTML_NAMESPACE;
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
            is_html_in_html_doc,
            id_addr,
            id_bit,
            classes,
            classes_bits,
            element_bloom,
        }
    }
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

/// A rule set (`css::RuleSet`: its rules and the media queries it was
/// made with), and its selectors by bucket.
pub(crate) struct RuleIndex {
    pub(crate) set: RuleSet,
    /// By the address of the id's string in the values table, which
    /// `id_strings` holds (no other string has the address while it
    /// lives).
    ids: FxHashMap<usize, Vec<BucketEntry>>,
    id_strings: Vec<DomString>,
    /// By the class's name ASCII lowercase (a quirks mode document matches
    /// classes ASCII case-insensitively; matching then checks the case).
    classes: FxHashMap<NameId, Vec<BucketEntry>>,
    /// By the tag's name as written and ASCII lowercase: an HTML element
    /// in an HTML document matches the lowercase one, any other the name
    /// as written (`clipPath`), as `selectors` does.
    tags: FxHashMap<NameId, Vec<BucketEntry>>,
    /// Whatever has none of those in its rightmost compound.
    other: Vec<BucketEntry>,
    /// 64-bit union of all non-empty keys in `ids`, `classes`, and `tags`
    /// (Ladybird's `Buckets::key_bits`).
    id_bits: u64,
    class_bits: u64,
    tag_bits: u64,
    /// The `:host` selectors, which only the host of the shadow tree whose
    /// sheets these are matches (Blink's `RuleSet::shadow_host_rules_`),
    /// and the `::slotted()` ones, which only what is assigned to its
    /// slots does (`slotted_pseudo_element_rules_`).
    pub(crate) host: Vec<BucketEntry>,
    pub(crate) slotted: Vec<BucketEntry>,
    /// The rules of a UA shadow tree's parts (`::placeholder`,
    /// `::-internal-inner-editor`: a shadow pseudo id's pseudo-element),
    /// matched against an element of a UA shadow tree as its host's
    /// pseudo-element.
    pub(crate) parts: Vec<BucketEntry>,
    /// Flat instruction stream for non-`covered` simple selectors matched
    /// without `selectors::matching`.
    easy_ops: Vec<EasyOp>,
    pub(crate) features: Features,
    /// Its invalidation sets.
    pub(crate) sets: crate::invalidation::FeatureSets,
    /// The names its selectors use of an element, anywhere in them (what
    /// the DOM notes changes of: `dom::StyleNames`).
    pub(crate) names: dom::StyleNames,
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
    states: u16,
    /// `:has()`: what is below an element decides what it matches; a
    /// change anywhere styles the document again.
    pub(crate) has: bool,
    /// `+` or `~`: a sibling's change may change what its later siblings
    /// match.
    pub(crate) sibling: bool,
    /// `~`: every later sibling's, not only the next.
    pub(crate) later_siblings: bool,
    /// A sibling combinator left of a descendant or child one (`.a + .b
    /// .c`): what matches below the later siblings too.
    pub(crate) sibling_then_descendant: bool,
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
        self.sibling_then_descendant |= other.sibling_then_descendant;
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
        let mut left = outer;
        let mut descended = false;
        for component in selector.iter_raw_match_order() {
            match component {
                Component::Combinator(combinator) => {
                    match combinator {
                        Combinator::NextSibling | Combinator::LaterSibling => {
                            self.sibling = true;
                            self.later_siblings |= *combinator == Combinator::LaterSibling;
                            self.sibling_then_descendant |= descended;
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
                Component::NonTSPseudoClass(css::selector::PseudoClass::WindowInactive) => {
                    self.window_inactive = true;
                }
                Component::NonTSPseudoClass(
                    class @ (css::selector::PseudoClass::Lang(_)
                    | css::selector::PseudoClass::Dir(_)),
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
                Component::Negation(list) | Component::Is(list) | Component::Where(list) => {
                    for selector in list.slice() {
                        self.add(selector, true);
                    }
                }
                Component::NthOf(data) => {
                    for selector in data.selectors() {
                        self.add(selector, true);
                    }
                }
                Component::Has(_) => self.has = true,
                _ => {}
            }
        }
    }

    /// Whether `changes` touch a name these selectors ask of other
    /// elements: what styled the changed element's subtree again before
    /// the invalidation sets (the debug build's, to check them).
    #[cfg(debug_assertions)]
    pub(crate) fn touched_by(&self, changes: &dom::AttributeChanges) -> bool {
        self.has
            || changes.states & self.states != 0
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
/// attributes the pseudo-classes it has read; `:has()`, every one.
fn add_names(names: &mut dom::StyleNames, selector: &Selector<Impl>) {
    let both = |name: &str| {
        [
            names::intern(name),
            names::intern(&name.to_ascii_lowercase()),
        ]
    };
    for component in selector.iter_raw_match_order() {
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
            Component::Has(_) => names.everything = true,
            _ => {}
        }
    }
}

/// Maps a selector's pseudo-element to `TARGETS`' index (`0..=4`), or
/// `TARGET_SKIP` for shadow-part pseudo-elements matched outside `Which::Part`.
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
        Some(PseudoElement::Selection) => 4,
        Some(pseudo) => match pseudo.id() {
            Some(computed_style::PseudoId::Before) => 1,
            Some(computed_style::PseudoId::After) => 2,
            Some(computed_style::PseudoId::Marker) => 3,
            None => TARGET_SKIP,
        },
    }
}

impl RuleIndex {
    /// `set`'s selectors by bucket, their names numbered on this thread
    /// (`serial`'s). A `:host` selector and a `::slotted()` one are in
    /// lists of their own, a UA shadow tree's pseudo-element's in none
    /// (the DOM has no UA shadow trees).
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a set's rules and a rule's selectors are parsed from text in memory: fewer \
                  than 2^32 of either, as `BucketEntry` numbers them"
    )]
    pub(crate) fn new(set: RuleSet, serial: u32) -> Self {
        let mut index = Self {
            set,
            ids: FxHashMap::default(),
            id_strings: Vec::new(),
            classes: FxHashMap::default(),
            tags: FxHashMap::default(),
            other: Vec::new(),
            id_bits: 0,
            class_bits: 0,
            tag_bits: 0,
            host: Vec::new(),
            slotted: Vec::new(),
            parts: Vec::new(),
            easy_ops: Vec::new(),
            features: Features::default(),
            sets: crate::invalidation::FeatureSets::default(),
            names: dom::StyleNames::default(),
        };
        let mut found = Vec::new();
        for (rule, active) in index.set.rules().iter().enumerate() {
            let selectors = active.rule.selectors.slice();
            let mut target_counts = [0u16; 5];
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
                let info = analyze(selector, serial, &mut index.id_strings, &mut index.easy_ops);
                if (info.target as usize) < target_counts.len() {
                    let count = &mut target_counts[info.target as usize];
                    *count = count.saturating_add(1);
                }
                analyzed.push(info);
            }
            for ((at, selector), info) in selectors.iter().enumerate().zip(analyzed) {
                if info.target == TARGET_SKIP {
                    continue;
                }
                let mut flags = 0u8;
                if target_counts[info.target as usize] > 1 {
                    flags |= FLAG_MULTI_SELECTOR;
                }
                if info.requires_html_ns {
                    flags |= FLAG_REQUIRES_HTML_NS;
                }
                let entry = BucketEntry {
                    rule: rule as u32,
                    selector: at as u32,
                    specificity: selector.specificity(),
                    // `name_hash` is ASCII case-insensitive: they hold in
                    // a quirks mode document too.
                    ancestor_hashes: AncestorHashes::new(selector, SelectorsQuirksMode::NoQuirks)
                        .packed_hashes,
                    subject_bloom: info.subject_bloom,
                    covered_or_easy: info.covered_or_easy,
                    target: info.target,
                    covered: info.covered,
                    flags,
                    easy_len: info.easy_len,
                };
                found.push((info.bucket, entry));
            }
        }
        for (bucket, entry) in found {
            match bucket {
                Bucket::Host => index.host.push(entry),
                Bucket::Slotted => index.slotted.push(entry),
                Bucket::ShadowPart => index.parts.push(entry),
                Bucket::Id(id) => {
                    let pos = intern_id_string(&mut index.id_strings, &id);
                    let addr = index.id_strings[pos as usize].addr();
                    index.id_bits |= id_key_bit(addr);
                    index.ids.entry(addr).or_default().push(entry);
                }
                Bucket::Class(class) => {
                    let lower = names::intern(&class.to_ascii_lowercase());
                    index.class_bits |= class_key_bit(names::lower_hash(lower));
                    index.classes.entry(lower).or_default().push(entry);
                }
                Bucket::Tag(name, lower) => {
                    let (name, lower) = (names::intern(&name), names::intern(&lower));
                    index.tag_bits |= tag_key_bit(names::lower_hash(lower));
                    index.tags.entry(name).or_default().push(entry);
                    if lower != name {
                        index.tags.entry(lower).or_default().push(entry);
                    }
                }
                Bucket::Other => index.other.push(entry),
            }
        }
        index
    }

    #[inline(always)]
    pub(crate) fn easy_ops(&self, entry: BucketEntry) -> &[EasyOp] {
        &self.easy_ops[entry.easy_range()]
    }

    #[inline(always)]
    pub(crate) fn id_strings(&self) -> &[DomString] {
        &self.id_strings
    }

    /// Visits every tree-bucket slice that an element with `keys` may match,
    /// invoking `visit(entries, class_name)` directly without copying or
    /// sorting candidates (`class_name` is `Some(exact_name)` when scanning a
    /// class bucket, `None` for id, tag, and other buckets).
    pub(crate) fn for_each_tree_bucket(
        &self,
        keys: &ElementKeys<'_>,
        quirks: bool,
        mut visit: impl FnMut(&[BucketEntry], Option<NameId>),
    ) {
        if self.id_bits != 0 {
            if quirks {
                for rules in self.ids.values() {
                    visit(rules, None);
                }
            } else if (self.id_bits & keys.id_bit) != 0
                && let Some(id) = keys.id_addr
                && let Some(rules) = self.ids.get(&id)
            {
                visit(rules, None);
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
                    visit(rules, Some(class.name));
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
                visit(rules, None);
            }
        } else {
            #[cfg(debug_assertions)]
            debug_assert!(
                !self.tags.contains_key(&keys.local),
                "tag_bits missed an existing tag bucket"
            );
        }
        if !self.other.is_empty() {
            visit(&self.other, None);
        }
    }
}

/// The bucket fewest elements look in: the rightmost compound's id, else
/// its class, else its name (Blink's `RuleSet::FindBestRuleSetAndAdd`).
enum Bucket {
    Host,
    Slotted,
    /// A UA shadow tree's element's (`::placeholder`): the DOM has
    /// none.
    ShadowPart,
    Id(String),
    Class(String),
    Tag(String, String),
    Other,
}

struct Analyzed {
    bucket: Bucket,
    subject_bloom: u64,
    covered: Covered,
    covered_or_easy: u32,
    easy_len: u8,
    target: u8,
    requires_html_ns: bool,
}

fn intern_id_string(id_strings: &mut Vec<DomString>, id: &str) -> u32 {
    let string = dom::intern_value(id);
    if let Some(pos) = id_strings
        .iter()
        .position(|s| DomString::ptr_eq(s, &string))
    {
        return u32::try_from(pos).expect("fewer than 2^32 distinct selector ids");
    }
    let pos = u32::try_from(id_strings.len()).expect("fewer than 2^32 distinct selector ids");
    id_strings.push(string);
    pos
}

/// Compiles one selector component into an [`EasyOp`] if it is side-effect-free
/// and handled by the flat matcher; returns `Ok(None)` for `*` (no-op) and
/// `Err(())` for anything requiring full `selectors::matching`.
fn compile_easy_component(
    component: &Component<Impl>,
    serial: u32,
    id_strings: &mut Vec<DomString>,
) -> Result<Option<EasyOp>, ()> {
    match component {
        Component::LocalName(local) => {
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
            Ok(Some(EasyOp::LocalName { name, lower }))
        }
        Component::Class(class) => {
            let exact = class
                .1
                .get(serial)
                .unwrap_or_else(|| names::intern(&class.0));
            let lower = names::intern(&class.0.to_ascii_lowercase());
            Ok(Some(EasyOp::Class { exact, lower }))
        }
        Component::ID(id) => {
            let idx = intern_id_string(id_strings, &id.0);
            Ok(Some(EasyOp::Id(idx)))
        }
        Component::DefaultNamespace(url) => {
            if url.1.get(serial) == Some(names::HTML_NAMESPACE) {
                Ok(Some(EasyOp::HtmlNamespace))
            } else {
                Err(())
            }
        }
        Component::ExplicitUniversalType => Ok(None),
        _ => Err(()),
    }
}

/// Static analysis of one selector at index-build time: chooses its narrowest
/// bucket, computes its 64-bit `subject_bloom`, determines whether hitting
/// that bucket proves the entire selector matches (`covered`), and otherwise
/// compiles flat [`EasyOp`] instructions when the selector is simple and
/// side-effect-free.
fn analyze(
    selector: &Selector<Impl>,
    serial: u32,
    id_strings: &mut Vec<DomString>,
    easy_ops: &mut Vec<EasyOp>,
) -> Analyzed {
    let mut id: Option<&CssIdent> = None;
    let mut class: Option<&CssIdent> = None;
    let mut tag: Option<(&CssIdent, &CssIdent)> = None;
    let (mut id_count, mut class_count, mut tag_count) = (0u32, 0u32, 0u32);
    let (mut host, mut slotted, mut part) = (false, false, false);
    let mut pseudo_has_extra = false;
    let mut subject_has_extra = false;
    let mut requires_html_ns = false;
    let mut subject_bloom = 0u64;

    let mut iter = selector.iter();
    // A pseudo-element is its own compound right of `Combinator::PseudoElement`;
    // inspect it separately before inspecting the originating element's subject
    // compound.
    let mut has_pseudo = false;
    if selector.pseudo_element().is_some() {
        has_pseudo = true;
        let mut pseudo_components = 0u32;
        for component in &mut iter {
            pseudo_components = pseudo_components.saturating_add(1);
            match component {
                Component::PseudoElement(pseudo) => {
                    part |= pseudo.shadow_pseudo_id().is_some();
                }
                _ => pseudo_has_extra = true,
            }
        }
        if pseudo_components != 1 {
            pseudo_has_extra = true;
        }
        if iter.next_sequence() != Some(Combinator::PseudoElement) {
            // Malformed/unexpected sequence after pseudo-element; stay conservative.
            subject_has_extra = true;
        }
    }

    let mut easy_possible = !pseudo_has_extra && !subject_has_extra;
    let mut draft_ops = smallvec::SmallVec::<[EasyOp; 8]>::new();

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
                local_name_lower, ..
            } => {
                subject_bloom |= attr_bloom_bits(name_hash(&local_name_lower.0));
                subject_has_extra = true;
            }
            Component::AttributeInNoNamespace { local_name, .. } => {
                subject_bloom |= attr_bloom_bits(name_hash(&local_name.0));
                subject_has_extra = true;
            }
            Component::AttributeOther(attribute) => {
                subject_bloom |= attr_bloom_bits(name_hash(&attribute.local_name_lower.0));
                subject_has_extra = true;
            }
            Component::ExplicitUniversalType => {}
            Component::DefaultNamespace(url) => {
                if url.1.get(serial) == Some(names::HTML_NAMESPACE) {
                    requires_html_ns = true;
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
                part |= pseudo.shadow_pseudo_id().is_some();
                subject_has_extra = true;
            }
            _ => {
                subject_has_extra = true;
            }
        }
        if easy_possible {
            match compile_easy_component(component, serial, id_strings) {
                Ok(Some(op)) => draft_ops.push(op),
                Ok(None) => {}
                Err(()) => easy_possible = false,
            }
        }
    }
    let first_combinator = iter.next_sequence();
    let has_left_combinator = first_combinator.is_some();

    let bucket = if slotted {
        Bucket::Slotted
    } else if host {
        Bucket::Host
    } else if part {
        Bucket::ShadowPart
    } else if let Some(id) = id {
        Bucket::Id(id.0.clone())
    } else if let Some(class) = class {
        Bucket::Class(class.0.clone())
    } else if let Some((name, lower)) = tag {
        Bucket::Tag(name.0.clone(), lower.0.clone())
    } else {
        Bucket::Other
    };

    let is_part_bucket = matches!(bucket, Bucket::ShadowPart);
    let target = selector_target(selector, is_part_bucket);
    let is_tree_bucket = !matches!(bucket, Bucket::Host | Bucket::Slotted | Bucket::ShadowPart);
    if !is_tree_bucket {
        // Non-tree buckets match against a shadow host, slotted light-DOM node,
        // or originating host rather than `element`'s own tree keys.
        return Analyzed {
            bucket,
            subject_bloom: 0,
            covered: Covered::None,
            covered_or_easy: 0,
            easy_len: 0,
            target,
            requires_html_ns: false,
        };
    }

    // `::selection` is matched with `selection: true`; keep `covered` and
    // `EasySelector` to the element itself and tree-abiding pseudo-elements
    // (`::before`/`::after`/`::marker`).
    let plain_target = !has_pseudo || matches!(target, 1..=3);
    let can_cover = !has_left_combinator && !subject_has_extra && !pseudo_has_extra && plain_target;

    let (covered, covered_name) = if !can_cover {
        (Covered::None, 0)
    } else {
        match (&bucket, id_count, class_count, tag_count) {
            (Bucket::Id(_), 1, 0, 0) => (Covered::Id, 0),
            (Bucket::Class(_), 0, 1, 0) => {
                let exact = class
                    .and_then(|ident| ident.1.get(serial))
                    .unwrap_or_else(|| names::intern(&class.expect("class bucket").0));
                (Covered::Class, exact)
            }
            (Bucket::Tag(..), 0, 0, 1) => {
                let (name, lower) = tag.expect("tag bucket");
                let name_id = name.1.get(serial).unwrap_or_else(|| names::intern(&name.0));
                let lower_id = lower
                    .1
                    .get(serial)
                    .unwrap_or_else(|| names::intern(&lower.0));
                if name_id == lower_id {
                    (Covered::TagLower, 0)
                } else {
                    (Covered::TagMixed, name_id)
                }
            }
            (Bucket::Other, 0, 0, 0) => (Covered::Universal, 0),
            _ => (Covered::None, 0),
        }
    };

    if covered != Covered::None {
        return Analyzed {
            bucket,
            subject_bloom,
            covered,
            covered_or_easy: covered_name,
            easy_len: 0,
            target,
            requires_html_ns,
        };
    }

    // Compile remaining ancestor compounds into flat `EasyOp`s when possible.
    let (covered_or_easy, easy_len) = if easy_possible && plain_target {
        let mut combinator = first_combinator;
        while let Some(comb) = combinator {
            match comb {
                Combinator::Child => draft_ops.push(EasyOp::Child),
                Combinator::Descendant => draft_ops.push(EasyOp::Descendant),
                _ => {
                    easy_possible = false;
                    break;
                }
            }
            for component in &mut iter {
                match compile_easy_component(component, serial, id_strings) {
                    Ok(Some(op)) => draft_ops.push(op),
                    Ok(None) => {}
                    Err(()) => {
                        easy_possible = false;
                        break;
                    }
                }
            }
            if !easy_possible {
                break;
            }
            combinator = iter.next_sequence();
        }
        if easy_possible
            && !draft_ops.is_empty()
            && let Ok(len) = u8::try_from(draft_ops.len())
            && let Ok(start) = u32::try_from(easy_ops.len())
        {
            easy_ops.extend_from_slice(&draft_ops);
            (start, len)
        } else {
            (0, 0)
        }
    } else {
        (0, 0)
    };

    Analyzed {
        bucket,
        subject_bloom,
        covered: Covered::None,
        covered_or_easy,
        easy_len,
        target,
        requires_html_ns,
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

    fn index_of(css_text: &str, user_agent: bool) -> RuleIndex {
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
            &css::media::MediaEnvironment {
                width: 0.0,
                height: 0.0,
                device_pixel_ratio: 1.0,
            },
            0,
        );
        RuleIndex::new(set, 1)
    }

    #[test]
    fn covered_and_subject_bloom_classification() {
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
            ",
            false,
        );

        assert_eq!(std::mem::size_of::<BucketEntry>(), 40);
        let hero_str = dom::intern_value("hero");
        let hero_entry = idx.ids[&hero_str.addr()][0];
        assert_eq!(hero_entry.covered, Covered::Id);
        assert!(!hero_entry.has_easy());
        assert!(!hero_entry.requires_html_ns());
        assert!(!hero_entry.is_multi_selector());
        assert_eq!(hero_entry.subject_bloom, id_bloom_bits(name_hash("hero")));
        let hero_keys = ElementKeys::new(
            names::local::DIV,
            names::HTML_NAMESPACE,
            true,
            Some((hero_str.addr(), name_hash("hero"))),
            &[],
            0,
        );
        assert!(hero_entry.is_covered(&hero_keys, false, None));
        assert!(!hero_entry.is_covered(&hero_keys, true, None));

        let card_bucket = &idx.classes[&names::intern("card")];
        // .card, .card::before, div.card, .parent .card, .card:hover, .card[data-x], .card::selection
        assert_eq!(card_bucket.len(), 7);
        assert_eq!(card_bucket[0].covered, Covered::Class);
        assert_eq!(card_bucket[0].covered_or_easy, names::intern("card"));
        assert!(!card_bucket[0].has_easy());
        assert_eq!(card_bucket[0].target, 0);
        assert_eq!(card_bucket[1].covered, Covered::Class);
        assert_eq!(card_bucket[1].target, 1); // ::before
        assert_eq!(card_bucket[2].covered, Covered::None); // div.card -> easy!
        assert!(card_bucket[2].has_easy());
        assert_eq!(
            card_bucket[2].subject_bloom,
            tag_bloom_bits(name_hash("div")) | class_bloom_bits(name_hash("card"))
        );
        assert_eq!(card_bucket[3].covered, Covered::None); // .parent .card -> easy!
        assert!(card_bucket[3].has_easy());
        assert_eq!(card_bucket[4].covered, Covered::None); // .card:hover -> NOT easy
        assert!(!card_bucket[4].has_easy());
        assert_eq!(card_bucket[5].covered, Covered::None); // .card[data-x] -> NOT easy, attr bloom set
        assert!(!card_bucket[5].has_easy());
        assert_eq!(
            card_bucket[5].subject_bloom,
            class_bloom_bits(name_hash("card")) | attr_bloom_bits(name_hash("data-x"))
        );
        assert_eq!(card_bucket[6].covered, Covered::None); // .card::selection -> NOT easy
        assert!(!card_bucket[6].has_easy());
        assert_eq!(card_bucket[6].target, 4);

        let mixed = idx.classes[&names::intern("mixed")][0];
        assert_eq!(mixed.covered, Covered::Class);
        assert_eq!(mixed.covered_or_easy, names::intern("Mixed"));

        let ab = idx.classes[&names::intern("a")][0];
        assert_eq!(ab.covered, Covered::None);
        assert!(ab.has_easy());
        assert_eq!(
            ab.subject_bloom,
            class_bloom_bits(name_hash("a")) | class_bloom_bits(name_hash("b"))
        );

        let div_bucket = &idx.tags[&names::intern("div")];
        assert_eq!(div_bucket.len(), 2);
        assert_eq!(div_bucket[0].covered, Covered::TagLower);
        assert_eq!(div_bucket[1].covered, Covered::TagMixed);
        assert_eq!(div_bucket[1].covered_or_easy, names::intern("DIV"));

        assert_eq!(idx.other.len(), 1);
        assert_eq!(idx.other[0].covered, Covered::Universal);

        // `.m1, .m2` shares target 0 -> multi_selector = true
        assert!(idx.classes[&names::intern("m1")][0].is_multi_selector());
        assert!(idx.classes[&names::intern("m2")][0].is_multi_selector());
        // `.t1, .t1::before` targets 0 and 1 -> each target has count 1 -> multi_selector = false
        let t1_bucket = &idx.classes[&names::intern("t1")];
        assert_eq!(t1_bucket.len(), 2);
        assert!(!t1_bucket[0].is_multi_selector());
        assert!(!t1_bucket[1].is_multi_selector());
    }

    #[test]
    fn user_agent_default_namespace_sets_requires_html_ns() {
        let ua = index_of("div { display: block } svg|rect { display: inline }", true);
        let div = ua.tags[&names::intern("div")][0];
        assert_eq!(div.covered, Covered::TagLower);
        assert!(div.requires_html_ns());
        let rect = ua.tags[&names::intern("rect")][0];
        // Explicit `svg|` namespace is NOT DefaultNamespace(HTML) -> conservative Covered::None
        assert_eq!(rect.covered, Covered::None);
        assert!(!rect.requires_html_ns());

        // HTML element satisfies requires_html_ns; SVG element does not.
        let html_div =
            ElementKeys::new(names::local::DIV, names::HTML_NAMESPACE, true, None, &[], 0);
        let svg_div = ElementKeys::new(names::local::DIV, names::SVG_NAMESPACE, true, None, &[], 0);
        assert!(div.is_covered(&html_div, false, None));
        assert!(!div.is_covered(&svg_div, false, None));
        assert!(!rect.has_easy());
    }

    #[test]
    fn non_tree_buckets_clear_subject_bloom_and_covered() {
        let idx = index_of(
            "input::placeholder { color: red } :host(.a) { color: red } ::slotted(.b) { color: red }",
            false,
        );
        for entry in [idx.parts[0], idx.host[0], idx.slotted[0]] {
            assert_eq!(entry.subject_bloom, 0);
            assert_eq!(entry.covered, Covered::None);
            assert!(!entry.has_easy());
            assert!(!entry.requires_html_ns());
        }
    }

    #[test]
    fn attribute_subject_bloom_and_easy_selector_compilation() {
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
        assert_eq!(idx.other.len(), 3);
        assert_eq!(
            idx.other[0].subject_bloom,
            attr_bloom_bits(name_hash("hidden"))
        );
        assert_eq!(
            idx.other[1].subject_bloom,
            attr_bloom_bits(name_hash("dir"))
        );
        assert_eq!(
            idx.other[2].subject_bloom,
            attr_bloom_bits(name_hash("viewbox"))
        );

        // Non-HTML `DefaultNamespace` must be rejected by `compile_easy_component`.
        let svg_url = CssIdent::from("http://www.w3.org/2000/svg");
        svg_url.1.set(1, names::SVG_NAMESPACE);
        let mut ids = Vec::new();
        assert!(
            compile_easy_component(&Component::DefaultNamespace(svg_url), 1, &mut ids).is_err()
        );

        let c_entry = idx.classes[&names::intern("c")][0];
        assert!(c_entry.has_easy());
        assert_eq!(
            idx.easy_ops(c_entry),
            &[
                EasyOp::Class {
                    exact: names::intern("c"),
                    lower: names::intern("c"),
                },
                EasyOp::Descendant,
                EasyOp::Class {
                    exact: names::intern("b"),
                    lower: names::intern("b"),
                },
                EasyOp::Child,
                EasyOp::Class {
                    exact: names::intern("a"),
                    lower: names::intern("a"),
                },
            ]
        );
        // Sibling combinator and state pseudo-class on ancestor must NOT compile to easy ops.
        assert!(!idx.classes[&names::intern("y")][0].has_easy());
        assert!(!idx.classes[&names::intern("q")][0].has_easy());
    }

    #[test]
    fn key_bits_cover_every_inserted_bucket() {
        let idx = index_of(
            "#one { color: red } .cls { color: red } span { color: red }",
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
    }
}
