//! An HTML element's presentational hints in the DOM, and an SVG
//! element's presentation attributes: `style_resolver`'s
//! (`style_resolver::html_hints`, `style_resolver::svg_hint`, which parse
//! them), its attributes read here. They
//! cascade as author declarations with specificity 0, before every author
//! rule. An SVG attribute's declarations are kept by its name and value
//! (`style_resolver::PresentationAttributeCache`), so elements alike parse each
//! once; a path's `d` isn't (rarely the same twice).

use std::hash::{Hash, Hasher};
use std::num::NonZeroU64;
use std::sync::Arc;

use css::CssPropertyValueSet;
use dom::{ContentEditable, Cx, NameId, NodeRef, QualifiedName, StrRef, names};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use style_resolver::{HintAttribute, HintElement, HintSource, SvgHint};

/// An element of the DOM as its hints read it.
struct Source<'c, 'a, 'gc> {
    cx: &'c Cx<'a, 'gc>,
    element: NodeRef<'gc>,
}

/// Pre-resolved non-fixed HTML presentational hint attribute names captured
/// once on the main thread so parallel workers evaluate HTML hints without
/// touching the thread-local `dom::names` table.
#[derive(Clone, Copy)]
pub(crate) struct HtmlHintNames {
    bordercolor: Option<NameId>,
    leftmargin: Option<NameId>,
    topmargin: Option<NameId>,
}

impl HtmlHintNames {
    pub(crate) fn capture() -> Self {
        Self {
            bordercolor: names::find("bordercolor"),
            leftmargin: names::find("leftmargin"),
            topmargin: names::find("topmargin"),
        }
    }

    #[inline]
    fn resolve(self, attribute: HintAttribute) -> Option<NameId> {
        use names::local;
        Some(match attribute {
            HintAttribute::Align => local::ALIGN,
            HintAttribute::Background => local::BACKGROUND,
            HintAttribute::Bgcolor => local::BGCOLOR,
            HintAttribute::Border => local::BORDER,
            HintAttribute::Bordercolor => return self.bordercolor,
            HintAttribute::Cellpadding => local::CELLPADDING,
            HintAttribute::Cellspacing => local::CELLSPACING,
            HintAttribute::Color => local::COLOR,
            HintAttribute::Face => local::FACE,
            HintAttribute::Frameborder => local::FRAMEBORDER,
            HintAttribute::Height => local::HEIGHT,
            HintAttribute::Leftmargin => return self.leftmargin,
            HintAttribute::Marginheight => local::MARGINHEIGHT,
            HintAttribute::Marginwidth => local::MARGINWIDTH,
            HintAttribute::Noshade => local::NOSHADE,
            HintAttribute::Nowrap => local::NOWRAP,
            HintAttribute::Reversed => local::REVERSED,
            HintAttribute::Size => local::SIZE,
            HintAttribute::Start => local::START,
            HintAttribute::Text => local::TEXT,
            HintAttribute::Topmargin => return self.topmargin,
            HintAttribute::Type => local::TYPE,
            HintAttribute::Valign => local::VALIGN,
            HintAttribute::Value => local::VALUE,
            HintAttribute::Width => local::WIDTH,
        })
    }
}

/// An attribute's local name: those not among the fixed names are found
/// in the thread's names, none if no element has had one.
fn name(attribute: HintAttribute) -> Option<NameId> {
    use names::local;
    Some(match attribute {
        HintAttribute::Align => local::ALIGN,
        HintAttribute::Background => local::BACKGROUND,
        HintAttribute::Bgcolor => local::BGCOLOR,
        HintAttribute::Border => local::BORDER,
        HintAttribute::Bordercolor => return names::find("bordercolor"),
        HintAttribute::Cellpadding => local::CELLPADDING,
        HintAttribute::Cellspacing => local::CELLSPACING,
        HintAttribute::Color => local::COLOR,
        HintAttribute::Face => local::FACE,
        HintAttribute::Frameborder => local::FRAMEBORDER,
        HintAttribute::Height => local::HEIGHT,
        HintAttribute::Leftmargin => return names::find("leftmargin"),
        HintAttribute::Marginheight => local::MARGINHEIGHT,
        HintAttribute::Marginwidth => local::MARGINWIDTH,
        HintAttribute::Noshade => local::NOSHADE,
        HintAttribute::Nowrap => local::NOWRAP,
        HintAttribute::Reversed => local::REVERSED,
        HintAttribute::Size => local::SIZE,
        HintAttribute::Start => local::START,
        HintAttribute::Text => local::TEXT,
        HintAttribute::Topmargin => return names::find("topmargin"),
        HintAttribute::Type => local::TYPE,
        HintAttribute::Valign => local::VALIGN,
        HintAttribute::Value => local::VALUE,
        HintAttribute::Width => local::WIDTH,
    })
}

/// The attributes any element's hints are of (each as `name` finds it,
/// interned, and `contenteditable`, any HTML element's): what the DOM
/// notes changes of whatever the rules.
pub(crate) fn attribute_names() -> impl Iterator<Item = NameId> {
    use HintAttribute::*;
    [
        Align,
        Background,
        Bgcolor,
        Border,
        Bordercolor,
        Cellpadding,
        Cellspacing,
        Color,
        Face,
        Frameborder,
        Height,
        Leftmargin,
        Marginheight,
        Marginwidth,
        Noshade,
        Nowrap,
        Reversed,
        Size,
        Start,
        Text,
        Topmargin,
        Type,
        Valign,
        Value,
        Width,
    ]
    .into_iter()
    .map(|attribute| match attribute {
        Bordercolor => names::intern("bordercolor"),
        Leftmargin => names::intern("leftmargin"),
        Topmargin => names::intern("topmargin"),
        other => name(other).expect("a fixed name"),
    })
    .chain([names::local::CONTENTEDITABLE])
}

impl HintSource for Source<'_, '_, '_> {
    fn attribute(&self, attribute: HintAttribute) -> Option<String> {
        self.cx
            .attribute_value_by_id(self.element, name(attribute)?)
            .map(|value| value.borrow().to_string())
    }

    fn in_order(&self, attributes: &[HintAttribute]) -> Vec<(HintAttribute, String)> {
        let wanted: Vec<_> = attributes
            .iter()
            .filter_map(|&attribute| Some((QualifiedName::plain(name(attribute)?), attribute)))
            .collect();
        (0..self.cx.attribute_count(self.element))
            .filter_map(|at| {
                let name = self.cx.attribute_name_at(self.element, at)?;
                let &(_, attribute) = wanted.iter().find(|(wanted, _)| *wanted == name)?;
                let value = self.cx.attribute_value_at(self.element, at)?;
                Some((attribute, value.borrow().to_string()))
            })
            .collect()
    }

    fn cell_table(&self) -> Option<Self> {
        use names::local;
        let cx = self.cx;
        let is = |node, locals: &[NameId]| {
            locals
                .iter()
                .any(|&local| cx.qualified_name(node) == Some(QualifiedName::html(local)))
        };
        let row = cx
            .parent(self.element)
            .filter(|&row| is(row, &[local::TR]))?;
        let mut parent = cx.parent(row)?;
        if is(parent, &[local::THEAD, local::TBODY, local::TFOOT]) {
            parent = cx.parent(parent)?;
        }
        is(parent, &[local::TABLE]).then_some(Self {
            cx,
            element: parent,
        })
    }
}

/// What of an HTML element its hints are of, by its local name.
pub(crate) fn hint_element_local(local: NameId) -> Option<HintElement> {
    use names::local;
    Some(match local {
        local::OL => HintElement::Ol,
        local::UL => HintElement::Ul,
        local::LI => HintElement::Li,
        local::TABLE => HintElement::Table,
        local::TD => HintElement::Td,
        local::TH => HintElement::Th,
        local::TR => HintElement::Tr,
        local::THEAD => HintElement::Thead,
        local::TBODY => HintElement::Tbody,
        local::TFOOT => HintElement::Tfoot,
        local::COL => HintElement::Col,
        local::COLGROUP => HintElement::Colgroup,
        local::BODY => HintElement::Body,
        local::FONT => HintElement::Font,
        local::HR => HintElement::Hr,
        local::IMG => HintElement::Img,
        local::IFRAME => HintElement::Iframe,
        local::CANVAS => HintElement::Canvas,
        local::VIDEO => HintElement::Video,
        local::INPUT => HintElement::Input,
        _ => return None,
    })
}

/// What of `element` its hints are of, if it is an HTML element that may
/// have some.
fn hint_element<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<HintElement> {
    let name = cx.qualified_name(element)?;
    if name.namespace() != names::HTML_NAMESPACE {
        return None;
    }
    hint_element_local(name.local())
}

/// Number of sets in the 2-way LRU whole-element presentation cache
/// (`512 × 2 = 1,024` entries by default).
const WHOLE_CACHE_SETS: usize = 512;
/// Size of the 2-sighting admission filter (8 KiB, lazily allocated): unique
/// per-bar SVG elements (`<rect x="12.5" y="40.2" ...>`) never allocate cache
/// keys or evict hot shared elements (`<line stroke="currentColor">`).
const RECENT_HASH_SLOTS: usize = 1024;
const RECENT_HASH_MASK: usize = RECENT_HASH_SLOTS - 1;
/// `<path d>` longer than this skips hashing `d`, whole-element caching, and
/// MPC caching (still cached per-element in `ElementStyle::presentation`).
const LONG_D_THRESHOLD: usize = 64;
/// Maximum presentation attributes cached as a whole-element entry.
const WHOLE_MAX_ATTRS: usize = 8;

#[inline]
fn nonzero_hash(hash: u64) -> NonZeroU64 {
    NonZeroU64::new(hash).unwrap_or(NonZeroU64::MIN)
}

#[inline]
#[expect(
    clippy::cast_possible_truncation,
    reason = "masked with `set_mask` (`sets - 1`), always < `sets`"
)]
fn whole_set_index(hash: u64, set_mask: usize) -> usize {
    ((hash ^ hash.wrapping_shr(32)) as usize) & set_mask
}

#[inline]
#[expect(
    clippy::cast_possible_truncation,
    reason = "masked with RECENT_HASH_MASK (10 bits), always < RECENT_HASH_SLOTS"
)]
fn recent_hash_index(hash: u64) -> usize {
    ((hash ^ hash.wrapping_shr(32)) as usize) & RECENT_HASH_MASK
}

struct WholeEntry {
    digest: NonZeroU64,
    attrs: SmallVec<[(NameId, Box<str>); 4]>,
    declarations: Arc<CssPropertyValueSet>,
}

/// Whole-element SVG presentation cache (Blink's `PresentationAttributeCache`):
/// elements whose presentation attributes match share one `Arc<CssPropertyValueSet>`
/// so new elements allocate nothing and hit `MatchedPropertiesCache` via `Arc::ptr_eq`.
/// Guarded by a 2-sighting filter so unique geometry elements never thrash it.
pub(crate) struct WholeElementPresentationCache {
    buckets: Vec<[Option<WholeEntry>; 2]>,
    set_mask: usize,
    recent_hashes: Vec<u64>,
    svg_table: Option<SvgHintTable>,
    len: usize,
    pub(crate) hits: usize,
}

impl Default for WholeElementPresentationCache {
    fn default() -> Self {
        Self::with_sets(WHOLE_CACHE_SETS)
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<WholeElementPresentationCache>();
    assert_send_sync::<SvgHintTable>();
};

impl WholeElementPresentationCache {
    pub(crate) fn with_sets(sets: usize) -> Self {
        assert!(
            sets.is_power_of_two(),
            "WholeElementPresentationCache set count must be a non-zero power of two"
        );
        Self {
            buckets: Vec::new(),
            set_mask: sets.saturating_sub(1),
            recent_hashes: Vec::new(),
            svg_table: None,
            len: 0,
            hits: 0,
        }
    }

    #[inline]
    fn set_count(&self) -> usize {
        self.set_mask.saturating_add(1)
    }

    fn get(
        &mut self,
        digest: NonZeroU64,
        attrs: &[(NameId, SvgAttrSpec, StrRef<'_>)],
    ) -> Option<Arc<CssPropertyValueSet>> {
        let bucket = self
            .buckets
            .get_mut(whole_set_index(digest.get(), self.set_mask))?;
        let matches = |entry: &WholeEntry| {
            entry.digest == digest
                && entry.attrs.len() == attrs.len()
                && entry
                    .attrs
                    .iter()
                    .zip(attrs)
                    .all(|((k1, v1), (k2, _, v2))| k1 == k2 && *v2.borrow() == **v1)
        };
        if let Some(entry) = &bucket[0]
            && matches(entry)
        {
            self.hits = self.hits.wrapping_add(1);
            return Some(entry.declarations.clone());
        }
        if let Some(entry) = &bucket[1]
            && matches(entry)
        {
            self.hits = self.hits.wrapping_add(1);
            let declarations = entry.declarations.clone();
            bucket.swap(0, 1);
            return Some(declarations);
        }
        None
    }

    fn get_strs(
        &mut self,
        digest: NonZeroU64,
        attrs: &[(NameId, &str)],
    ) -> Option<Arc<CssPropertyValueSet>> {
        let bucket = self
            .buckets
            .get_mut(whole_set_index(digest.get(), self.set_mask))?;
        let matches = |entry: &WholeEntry| {
            entry.digest == digest
                && entry.attrs.len() == attrs.len()
                && entry
                    .attrs
                    .iter()
                    .zip(attrs)
                    .all(|((k1, v1), (k2, v2))| k1 == k2 && &**v1 == *v2)
        };
        if let Some(entry) = &bucket[0]
            && matches(entry)
        {
            self.hits = self.hits.wrapping_add(1);
            return Some(entry.declarations.clone());
        }
        if let Some(entry) = &bucket[1]
            && matches(entry)
        {
            self.hits = self.hits.wrapping_add(1);
            let declarations = entry.declarations.clone();
            bucket.swap(0, 1);
            return Some(declarations);
        }
        None
    }

    /// Lock-free read-only lookup without mutating LRU order or hit counts:
    /// for parallel style workers querying a shared cache snapshot.
    pub(crate) fn get_readonly(
        &self,
        digest: NonZeroU64,
        attrs: &[(NameId, &str)],
    ) -> Option<Arc<CssPropertyValueSet>> {
        let bucket = self
            .buckets
            .get(whole_set_index(digest.get(), self.set_mask))?;
        for entry in bucket.iter().flatten() {
            if entry.digest == digest
                && entry.attrs.len() == attrs.len()
                && entry
                    .attrs
                    .iter()
                    .zip(attrs)
                    .all(|((k1, v1), (k2, v2))| k1 == k2 && &**v1 == *v2)
            {
                return Some(entry.declarations.clone());
            }
        }
        None
    }

    fn record_and_should_admit(&mut self, digest: NonZeroU64) -> bool {
        if self.recent_hashes.is_empty() {
            self.recent_hashes = vec![0; RECENT_HASH_SLOTS];
        }
        let slot = &mut self.recent_hashes[recent_hash_index(digest.get())];
        if *slot == digest.get() {
            true
        } else {
            *slot = digest.get();
            false
        }
    }

    fn insert(
        &mut self,
        digest: NonZeroU64,
        attrs: &[(NameId, SvgAttrSpec, StrRef<'_>)],
        declarations: Arc<CssPropertyValueSet>,
    ) {
        let key: SmallVec<[(NameId, Box<str>); 4]> = attrs
            .iter()
            .map(|(local, _, value)| (*local, Box::<str>::from(&*value.borrow().to_str())))
            .collect();
        self.insert_key(digest, key, declarations);
    }

    /// Inserts an entry keyed by `(NameId, &str)` pairs (for merging parallel
    /// worker entries back into the main-thread cache).
    pub(crate) fn insert_strs(
        &mut self,
        digest: NonZeroU64,
        attrs: &[(NameId, &str)],
        declarations: Arc<CssPropertyValueSet>,
    ) {
        let key: SmallVec<[(NameId, Box<str>); 4]> = attrs
            .iter()
            .map(|(local, value)| (*local, Box::<str>::from(*value)))
            .collect();
        self.insert_key(digest, key, declarations);
    }

    /// Merges entries and hit counts from a parallel worker's L1 cache into
    /// `self`, preserving MRU order within each set.
    pub(crate) fn merge_from(&mut self, other: &Self) {
        if other.len > 0 {
            for bucket in &other.buckets {
                for way in [1, 0] {
                    if let Some(entry) = &bucket[way] {
                        self.insert_key(
                            entry.digest,
                            entry.attrs.clone(),
                            entry.declarations.clone(),
                        );
                    }
                }
            }
        }
        self.hits = self.hits.wrapping_add(other.hits);
    }

    /// Clears stored entries and hit counters while retaining bucket storage
    /// for worker reuse across parallel recalcs.
    pub(crate) fn reset_entries(&mut self) {
        if self.len > 0 {
            for bucket in &mut self.buckets {
                bucket[0] = None;
                bucket[1] = None;
            }
            self.len = 0;
        }
        if !self.recent_hashes.is_empty() {
            self.recent_hashes.fill(0);
        }
        self.hits = 0;
    }

    fn insert_key(
        &mut self,
        digest: NonZeroU64,
        key: SmallVec<[(NameId, Box<str>); 4]>,
        declarations: Arc<CssPropertyValueSet>,
    ) {
        if self.buckets.is_empty() {
            let count = self.set_count();
            self.buckets = std::iter::repeat_with(|| [None, None])
                .take(count)
                .collect();
        }
        let bucket = &mut self.buckets[whole_set_index(digest.get(), self.set_mask)];
        let evicted = bucket[1].take();
        bucket[1] = bucket[0].take();
        bucket[0] = Some(WholeEntry {
            digest,
            attrs: key,
            declarations,
        });
        if evicted.is_none() {
            self.len = self.len.saturating_add(1);
        }
    }

    /// Pre-builds the `SvgHintTable` on the main thread (so worker threads can
    /// read it lock-free via [`svg_table_ref`](Self::svg_table_ref) without
    /// calling `names::intern`).
    pub(crate) fn ensure_svg_table(&mut self) -> &SvgHintTable {
        self.svg_table.get_or_insert_with(SvgHintTable::new)
    }

    /// Read-only access to the pre-built `SvgHintTable` (returns `None` until
    /// [`ensure_svg_table`](Self::ensure_svg_table) has been called).
    pub(crate) fn svg_table_ref(&self) -> Option<&SvgHintTable> {
        self.svg_table.as_ref()
    }

    fn svg_table(&mut self) -> &SvgHintTable {
        self.ensure_svg_table()
    }

    pub(crate) fn len_for_testing(&self) -> usize {
        self.len
    }
}

const TAG_PATH: u16 = 1 << 0;
const TAG_TRANSFORM: u16 = 1 << 1;
const TAG_GRADIENT: u16 = 1 << 2;
const TAG_PATTERN: u16 = 1 << 3;
const TAG_ANIMATION: u16 = 1 << 4;
const TAG_CX_CY: u16 = 1 << 5;
const TAG_CIRCLE: u16 = 1 << 6;
const TAG_RX_RY: u16 = 1 << 7;
const TAG_XY: u16 = 1 << 8;
const TAG_WH: u16 = 1 << 9;

#[derive(Clone, Copy)]
struct SvgAttrSpec {
    hint: SvgHint,
    name: &'static str,
    required_tag_bit: u16,
    forbid_tag_bit: u16,
}

/// Per-`StyleEngine` `NameId` lookup table for SVG presentation attributes, built once
/// from `style_resolver::svg_hint_attribute_names()` so non-presentation SVG
/// attributes (`x1`, `y1`, `dx`, `dy`, `points`, `id`, `class`, `style`) are
/// skipped by integer comparison without touching strings or reading values.
pub(crate) struct SvgHintTable {
    tag_masks: FxHashMap<NameId, u16>,
    attrs: FxHashMap<NameId, SvgAttrSpec>,
}

impl SvgHintTable {
    fn new() -> Self {
        let mut tag_masks: FxHashMap<NameId, u16> = FxHashMap::default();
        let mut add = |tags: &[&str], bit: u16| {
            for &tag in tags {
                *tag_masks.entry(names::intern(tag)).or_insert(0) |= bit;
            }
        };
        add(&["path"], TAG_PATH);
        add(
            &[
                "a",
                "circle",
                "clipPath",
                "defs",
                "ellipse",
                "foreignObject",
                "g",
                "image",
                "line",
                "path",
                "polygon",
                "polyline",
                "rect",
                "svg",
                "switch",
                "symbol",
                "text",
                "use",
            ],
            TAG_TRANSFORM,
        );
        add(&["linearGradient", "radialGradient"], TAG_GRADIENT);
        add(&["pattern"], TAG_PATTERN);
        add(
            &["animate", "animateMotion", "animateTransform", "set"],
            TAG_ANIMATION,
        );
        add(&["circle", "ellipse"], TAG_CX_CY);
        add(&["circle"], TAG_CIRCLE);
        add(&["ellipse", "rect"], TAG_RX_RY);
        add(
            &[
                "foreignObject",
                "image",
                "mask",
                "rect",
                "svg",
                "symbol",
                "use",
            ],
            TAG_XY,
        );
        add(
            &["foreignObject", "image", "mask", "rect", "svg", "symbol"],
            TAG_WH,
        );

        let mut attrs: FxHashMap<NameId, SvgAttrSpec> = FxHashMap::default();
        for attr in style_resolver::svg_hint_attribute_names() {
            let (hint, required_tag_bit, forbid_tag_bit) = match attr {
                "d" => (SvgHint::D, TAG_PATH, 0),
                "transform" => (SvgHint::Transform, TAG_TRANSFORM, 0),
                "gradientTransform" => (SvgHint::Transform, TAG_GRADIENT, 0),
                "patternTransform" => (SvgHint::Transform, TAG_PATTERN, 0),
                "lang" => (SvgHint::Language, 0, 0),
                "fill" => (SvgHint::Property, 0, TAG_ANIMATION),
                "cx" | "cy" => (SvgHint::Property, TAG_CX_CY, 0),
                "r" => (SvgHint::Property, TAG_CIRCLE, 0),
                "rx" | "ry" => (SvgHint::Property, TAG_RX_RY, 0),
                "x" | "y" => (SvgHint::Property, TAG_XY, 0),
                "width" | "height" => (SvgHint::Property, TAG_WH, 0),
                _ => (SvgHint::Property, 0, 0),
            };
            attrs.insert(
                names::intern(attr),
                SvgAttrSpec {
                    hint,
                    name: attr,
                    required_tag_bit,
                    forbid_tag_bit,
                },
            );
        }
        Self { tag_masks, attrs }
    }

    #[inline]
    pub(crate) fn tag_mask(&self, local: NameId) -> u16 {
        self.tag_masks.get(&local).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn is_presentation_attr(&self, tag_mask: u16, attr_local: NameId) -> bool {
        self.lookup(tag_mask, attr_local).is_some()
    }

    #[inline]
    fn lookup(&self, tag_mask: u16, attr_local: NameId) -> Option<SvgAttrSpec> {
        let spec = *self.attrs.get(&attr_local)?;
        if (spec.required_tag_bit == 0 || tag_mask & spec.required_tag_bit != 0)
            && tag_mask & spec.forbid_tag_bit == 0
        {
            Some(spec)
        } else {
            None
        }
    }
}

/// Whether `element`'s presentation hints depend only on its own attributes
/// (and directionality), so `ElementStyle::presentation` can be cached across
/// restyles via `PRESENTATION_VALID`. HTML `<td>` and `<th>` also read their
/// ancestor `<table>`'s `cellpadding`/`border`/`bordercolor` and stay uncached.
pub(crate) fn can_cache_on_element<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    let Some(name) = cx.qualified_name(element) else {
        return false;
    };
    can_cache_on_element_parts(name.namespace(), name.local())
}

#[inline]
pub(crate) fn can_cache_on_element_parts(namespace: NameId, local: NameId) -> bool {
    !(namespace == names::HTML_NAMESPACE && matches!(local, names::local::TD | names::local::TH))
}

/// Attribute slice view passed from `FlatTree` into thread-safe HTML/SVG hint
/// computation without touching DOM GC or thread-local tables.
#[derive(Clone, Copy)]
pub(crate) struct FlatHintAttr<'a> {
    pub(crate) qname: QualifiedName,
    pub(crate) ns: NameId,
    pub(crate) local: NameId,
    pub(crate) value: &'a str,
}

struct FlatHintSource<'a> {
    names: HtmlHintNames,
    attrs: &'a [FlatHintAttr<'a>],
    table_attrs: Option<&'a [FlatHintAttr<'a>]>,
}

impl HintSource for FlatHintSource<'_> {
    fn attribute(&self, attribute: HintAttribute) -> Option<String> {
        let local = self.names.resolve(attribute)?;
        self.attrs
            .iter()
            .find(|attr| attr.ns == names::NONE && attr.local == local)
            .map(|attr| attr.value.to_owned())
    }

    fn in_order(&self, attributes: &[HintAttribute]) -> Vec<(HintAttribute, String)> {
        let wanted: SmallVec<[(NameId, HintAttribute); 8]> = attributes
            .iter()
            .filter_map(|&attribute| Some((self.names.resolve(attribute)?, attribute)))
            .collect();
        self.attrs
            .iter()
            .filter_map(|attr| {
                if attr.ns != names::NONE {
                    return None;
                }
                let &(_, attribute) = wanted.iter().find(|&&(local, _)| local == attr.local)?;
                Some((attribute, attr.value.to_owned()))
            })
            .collect()
    }

    fn cell_table(&self) -> Option<Self> {
        self.table_attrs.map(|table_attrs| Self {
            names: self.names,
            attrs: table_attrs,
            table_attrs: None,
        })
    }
}

/// Thread-safe HTML presentational hint computation over `FlatTree` snapshots
/// (zero DOM / TLS access; produces bit-for-bit identical declarations and
/// MPC digest as [`declarations`]).
#[expect(
    clippy::too_many_arguments,
    reason = "flat-tree HTML hints pass pre-snapshotted flags and attribute slices"
)]
pub(crate) fn flat_html_declarations(
    qname: QualifiedName,
    local: NameId,
    attrs: &[FlatHintAttr<'_>],
    table_attrs: Option<&[FlatHintAttr<'_>]>,
    hint_names: HtmlHintNames,
    editable_wrap: bool,
    seen_dir: bool,
    is_dir_auto: bool,
    directionality: computed_style::Direction,
    base: Option<&css::UrlContext>,
) -> Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)> {
    let kind = hint_element_local(local);
    let attr_count = attrs.len();
    let run_html =
        kind.is_some_and(|k| attr_count > 0 || matches!(k, HintElement::Td | HintElement::Th));
    let has_dir = seen_dir && (attr_count > 0 || local == names::local::BDI);
    let lang = attrs
        .iter()
        .find(|attr| attr.ns == names::NONE && attr.local == names::local::LANG);
    if !run_html && !editable_wrap && !has_dir && lang.is_none() {
        return None;
    }
    let mut hints = match kind {
        Some(kind) if run_html => style_resolver::html_hints(
            kind,
            &FlatHintSource {
                names: hint_names,
                attrs,
                table_attrs,
            },
        ),
        _ => Vec::new(),
    };
    if editable_wrap {
        hints.push(css::properties::Declaration {
            id: css::properties::LonghandId::OverflowWrap,
            value: css::properties::Value::OverflowWrap(computed_style::OverflowWrap::BreakWord),
        });
    }
    if has_dir {
        flat_dir_declarations(attrs, local, is_dir_auto, directionality, &mut hints);
    }
    if let Some(lang) = lang {
        hints.push(style_resolver::language_declaration(lang.value));
    }
    if hints.is_empty() {
        return None;
    }
    let mut set = CssPropertyValueSet::from_declarations(hints);
    if set.has_unresolved_urls()
        && let Some(base) = base
    {
        set.resolve_urls(base);
    }
    let mut hasher = rustc_hash::FxHasher::default();
    Some(qname).hash(&mut hasher);
    for attr in attrs {
        if is_non_hint_plain_attribute(attr.qname) {
            continue;
        }
        attr.qname.hash(&mut hasher);
        attr.value.hash(&mut hasher);
    }
    Some((Arc::new(set), Some(nonzero_hash(hasher.finish()))))
}

fn flat_dir_declarations(
    attrs: &[FlatHintAttr<'_>],
    local: NameId,
    is_dir_auto: bool,
    directionality: computed_style::Direction,
    out: &mut Vec<css::properties::Declaration>,
) {
    use computed_style::{Direction, UnicodeBidi};
    use css::properties::{Declaration, LonghandId, Value};
    use names::local as l;
    let direction = |direction| Declaration {
        id: LonghandId::Direction,
        value: Value::Direction(direction),
    };
    if is_dir_auto {
        out.push(direction(directionality));
    }
    let Some(dir) = attrs
        .iter()
        .find(|attr| attr.ns == names::NONE && attr.local == l::DIR)
        .map(|attr| attr.value)
    else {
        return;
    };
    if dir.eq_ignore_ascii_case("auto") {
        if [l::BDO, l::TEXTAREA, l::PRE].contains(&local) {
            return;
        }
        let plaintext = local == l::INPUT
            && attrs
                .iter()
                .find(|attr| attr.ns == names::NONE && attr.local == l::TYPE)
                .is_some_and(|attr| {
                    ["search", "tel", "url", "email"]
                        .iter()
                        .any(|text| attr.value.eq_ignore_ascii_case(text))
                });
        out.push(Declaration {
            id: LonghandId::UnicodeBidi,
            value: Value::UnicodeBidi(if plaintext {
                UnicodeBidi::Plaintext
            } else {
                UnicodeBidi::Isolate
            }),
        });
    } else if dir.eq_ignore_ascii_case("ltr") {
        out.push(direction(Direction::Ltr));
    } else if dir.eq_ignore_ascii_case("rtl") {
        out.push(direction(Direction::Rtl));
    } else if local == l::BODY {
        out.push(direction(Direction::Ltr));
    }
}

/// Thread-safe SVG presentation attribute computation over `FlatTree` snapshots
/// using L1 worker-private + L2 read-only shared caches (zero DOM / TLS access).
#[expect(
    clippy::too_many_arguments,
    reason = "flat-tree SVG hints thread prebuilt SvgHintTable, NameSnapshot, and L1/L2 caches"
)]
pub(crate) fn flat_svg_declarations(
    local: NameId,
    attrs_in: &[FlatHintAttr<'_>],
    svg_table: &SvgHintTable,
    name_snapshot: &names::NameSnapshot,
    base: Option<&css::UrlContext>,
    l1_pres: &mut style_resolver::PresentationAttributeCache<NameId>,
    l2_pres: &style_resolver::PresentationAttributeCache<NameId>,
    l1_whole: &mut WholeElementPresentationCache,
    l2_whole: &WholeElementPresentationCache,
) -> Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)> {
    if attrs_in.is_empty() {
        return None;
    }
    let tag_mask = svg_table.tag_mask(local);
    let mut specs: SmallVec<[(NameId, SvgAttrSpec, &str); 8]> = SmallVec::new();
    let mut key_pairs: SmallVec<[(NameId, &str); 8]> = SmallVec::new();
    let mut has_long_d = false;
    for attr in attrs_in {
        if attr.ns != names::NONE {
            continue;
        }
        let spec = svg_table.lookup(tag_mask, attr.local);
        #[cfg(debug_assertions)]
        {
            let local_str = name_snapshot
                .get(local)
                .expect("SVG local name present in snapshot");
            let attr_str = name_snapshot
                .get(attr.local)
                .expect("SVG attribute name present in snapshot");
            debug_assert_eq!(
                spec.map(|s| s.hint),
                style_resolver::svg_hint(local_str, attr_str),
                "SvgHintTable diverged for <{local_str} {attr_str}>"
            );
        }
        #[cfg(not(debug_assertions))]
        let _ = name_snapshot;
        let Some(spec) = spec else {
            continue;
        };
        if spec.hint == SvgHint::D && attr.value.len() > LONG_D_THRESHOLD {
            has_long_d = true;
        }
        specs.push((attr.local, spec, attr.value));
        key_pairs.push((attr.local, attr.value));
    }
    if specs.is_empty() {
        return None;
    }

    let hints_digest = if has_long_d {
        None
    } else {
        let mut hasher = rustc_hash::FxHasher::default();
        for &(attr_local, text) in &key_pairs {
            attr_local.hash(&mut hasher);
            text.hash(&mut hasher);
        }
        Some(nonzero_hash(hasher.finish()))
    };

    if let Some(digest) = hints_digest {
        if let Some(cached) = l1_whole.get_strs(digest, &key_pairs) {
            return Some((cached, Some(digest)));
        }
        if let Some(cached) = l2_whole.get_readonly(digest, &key_pairs) {
            l1_whole.hits = l1_whole.hits.wrapping_add(1);
            return Some((cached, Some(digest)));
        }
    }

    let mut out = Vec::with_capacity(specs.len());
    for &(attr_local, spec, text) in &specs {
        match spec.hint {
            SvgHint::D => {
                if let Some(segments) = css::parse_d_attribute(text) {
                    out.push(css::properties::Declaration {
                        id: css::properties::LonghandId::D,
                        value: css::properties::Value::AbsolutePath(segments),
                    });
                }
            }
            SvgHint::Transform => {
                if let Some(functions) = css::svg::parse_transform_attribute(text) {
                    out.push(css::properties::Declaration {
                        id: css::properties::LonghandId::Transform,
                        value: css::properties::Value::Transform(functions),
                    });
                }
            }
            SvgHint::Language => out.push(style_resolver::language_declaration(text)),
            SvgHint::Property => {
                if let Some(declaration) = style_resolver::try_fast_svg_property(spec.name, text) {
                    out.push(declaration);
                } else {
                    l1_pres.extend_declarations_l1_l2(
                        l2_pres,
                        &attr_local,
                        text,
                        || {
                            style_resolver::svg_hint_declarations(
                                SvgHint::Property,
                                spec.name,
                                text,
                            )
                        },
                        &mut out,
                    );
                }
            }
        }
    }
    if out.is_empty() {
        return None;
    }
    let mut set = CssPropertyValueSet::from_declarations(out);
    let had_unresolved_urls = set.has_unresolved_urls();
    if had_unresolved_urls && let Some(base) = base {
        set.resolve_urls(base);
    }
    let declarations = Arc::new(set);
    if let Some(digest) = hints_digest
        && !had_unresolved_urls
        && key_pairs.len() <= WHOLE_MAX_ATTRS
        && l1_whole.record_and_should_admit(digest)
    {
        l1_whole.insert_strs(digest, &key_pairs, declarations.clone());
    }
    Some((declarations, hints_digest))
}

/// `element`'s presentational hints, as declarations, and a digest of the
/// attributes they are of (the matched properties cache's key; `None` when
/// omitted from MPC, e.g. long `<path d>`). `None` if it has none.
pub(crate) fn declarations<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    base: Option<&css::UrlContext>,
    cache: &mut style_resolver::PresentationAttributeCache<NameId>,
    whole_cache: &mut WholeElementPresentationCache,
) -> Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)> {
    let name = cx.qualified_name(element)?;
    match name.namespace() {
        names::HTML_NAMESPACE => {
            let local = name.local();
            let kind = hint_element_local(local);
            let seen_editing = cx.has_seen_content_editable();
            let seen_dir = cx.has_seen_dir();
            // Looked for before the attributes are counted: that writes out a
            // `style` script has changed.
            let lang = cx.attribute_value_by_id(element, names::local::LANG);
            if kind.is_none() && !seen_editing && !seen_dir && lang.is_none() {
                return None;
            }
            let attr_count = cx.attribute_count(element);
            let run_html = kind
                .is_some_and(|k| attr_count > 0 || matches!(k, HintElement::Td | HintElement::Th));
            let has_editing = seen_editing && attr_count > 0;
            let has_dir = seen_dir && (attr_count > 0 || local == names::local::BDI);
            if !run_html && !has_editing && !has_dir && lang.is_none() {
                return None;
            }
            let mut hints = match kind {
                Some(kind) if run_html => style_resolver::html_hints(kind, &Source { cx, element }),
                _ => Vec::new(),
            };
            // Blink's `HTMLElement::CollectStyleForPresentationAttribute`: an
            // editing host's long words wrap (its `-webkit-user-modify` and
            // `-webkit-line-break` machopo hasn't).
            if has_editing
                && matches!(
                    cx.content_editable(element),
                    Some(ContentEditable::True | ContentEditable::PlaintextOnly)
                )
            {
                hints.push(css::properties::Declaration {
                    id: css::properties::LonghandId::OverflowWrap,
                    value: css::properties::Value::OverflowWrap(
                        computed_style::OverflowWrap::BreakWord,
                    ),
                });
            }
            if has_dir {
                dir_declarations(cx, element, local, &mut hints);
            }
            if let Some(lang) = lang {
                hints.push(style_resolver::language_declaration(
                    &lang.borrow().to_str(),
                ));
            }
            if hints.is_empty() {
                return None;
            }
            let mut set = CssPropertyValueSet::from_declarations(hints);
            // A `background`'s `url()` against the document's URL.
            if set.has_unresolved_urls()
                && let Some(base) = base
            {
                set.resolve_urls(base);
            }
            let hints_digest = nonzero_hash(digest(cx, element, name, attr_count));
            Some((Arc::new(set), Some(hints_digest)))
        }
        names::SVG_NAMESPACE => {
            let attr_count = cx.attribute_count(element);
            if attr_count == 0 {
                return None;
            }
            svg_declarations(cx, element, name, attr_count, base, cache, whole_cache)
        }
        _ => None,
    }
}

/// An HTML element's `dir` (Blink's `HTMLElement::
/// CollectStyleForPresentationAttribute`, which the UA stylesheet's bidi
/// rules go with): `ltr` and `rtl` its `direction`, another value `ltr`
/// on a `<body>`; `auto` its `unicode-bidi`, `isolate` (`plaintext` for a
/// search, telephone, URL or email field), but a `<bdo>`'s, `<textarea>`'s
/// and `<pre>`'s, which the UA stylesheet has. An `auto` one (a `<bdi>`
/// without a valid `dir` too) has the `direction` of its directionality,
/// its text's (Blink's `StyleResolver::MatchPresentationalHints`).
fn dir_declarations<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    local: NameId,
    out: &mut Vec<css::properties::Declaration>,
) {
    use computed_style::{Direction, UnicodeBidi};
    use css::properties::{Declaration, LonghandId, Value};
    use names::local as l;
    let direction = |direction| Declaration {
        id: LonghandId::Direction,
        value: Value::Direction(direction),
    };
    if cx.is_dir_auto(element) {
        out.push(direction(cx.directionality(element)));
    }
    let Some(dir) = cx.attribute_value_by_id(element, l::DIR) else {
        return;
    };
    let dir_borrowed = dir.borrow();
    let dir = dir_borrowed.to_str();
    if dir.eq_ignore_ascii_case("auto") {
        if [l::BDO, l::TEXTAREA, l::PRE].contains(&local) {
            return;
        }
        let plaintext = local == l::INPUT
            && cx
                .attribute_value_by_id(element, l::TYPE)
                .is_some_and(|kind| {
                    let kind = kind.borrow();
                    let kind = kind.to_str();
                    ["search", "tel", "url", "email"]
                        .iter()
                        .any(|text| kind.eq_ignore_ascii_case(text))
                });
        out.push(Declaration {
            id: LonghandId::UnicodeBidi,
            value: Value::UnicodeBidi(if plaintext {
                UnicodeBidi::Plaintext
            } else {
                UnicodeBidi::Isolate
            }),
        });
    } else if dir.eq_ignore_ascii_case("ltr") {
        out.push(direction(Direction::Ltr));
    } else if dir.eq_ignore_ascii_case("rtl") {
        out.push(direction(Direction::Rtl));
    } else if local == l::BODY {
        out.push(direction(Direction::Ltr));
    }
}

#[inline]
fn is_non_hint_plain_attribute(name: QualifiedName) -> bool {
    name == QualifiedName::plain(names::ID)
        || name == QualifiedName::plain(names::CLASS)
        || name == QualifiedName::plain(names::local::STYLE)
}

/// An SVG element's presentation attributes as a shared declaration set
/// together with its presentation-only digest (omitted for long `<path d>`),
/// or `None` if the element has no presentation attributes.
fn svg_declarations<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    name: QualifiedName,
    attr_count: usize,
    base: Option<&css::UrlContext>,
    cache: &mut style_resolver::PresentationAttributeCache<NameId>,
    whole_cache: &mut WholeElementPresentationCache,
) -> Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)> {
    let mut attrs: SmallVec<[(NameId, SvgAttrSpec, StrRef<'gc>); 8]> = SmallVec::new();
    let mut has_long_d = false;
    {
        let table = whole_cache.svg_table();
        let tag_mask = table.tag_mask(name.local());
        for at in 0..attr_count {
            let Some(attribute) = cx.attribute_name_at(element, at) else {
                continue;
            };
            if attribute.namespace() != names::NONE {
                continue;
            }
            let attr_local = attribute.local();
            let spec = table.lookup(tag_mask, attr_local);
            #[cfg(debug_assertions)]
            {
                let local_str = names::get(name.local());
                let attr_str = names::get(attr_local);
                debug_assert_eq!(
                    spec.map(|s| s.hint),
                    style_resolver::svg_hint(&local_str, &attr_str),
                    "SvgHintTable diverged for <{local_str} {attr_str}>"
                );
            }
            let Some(spec) = spec else {
                continue;
            };
            let Some(value) = cx.attribute_value_at(element, at) else {
                continue;
            };
            if spec.hint == SvgHint::D && value.borrow().len() > LONG_D_THRESHOLD {
                has_long_d = true;
            }
            attrs.push((attr_local, spec, value));
        }
    }
    if attrs.is_empty() {
        return None;
    }

    let hints_digest = if has_long_d {
        None
    } else {
        let mut hasher = rustc_hash::FxHasher::default();
        for &(attr_local, _, value) in &attrs {
            attr_local.hash(&mut hasher);
            value.borrow().to_str().hash(&mut hasher);
        }
        Some(nonzero_hash(hasher.finish()))
    };

    if let Some(digest) = hints_digest
        && let Some(cached) = whole_cache.get(digest, &attrs)
    {
        return Some((cached, Some(digest)));
    }

    let mut out = Vec::with_capacity(attrs.len());
    for &(attr_local, spec, value) in &attrs {
        let borrowed = value.borrow();
        let text = borrowed.to_str();
        match spec.hint {
            SvgHint::D => {
                if let Some(segments) = css::parse_d_attribute(&text) {
                    out.push(css::properties::Declaration {
                        id: css::properties::LonghandId::D,
                        value: css::properties::Value::AbsolutePath(segments),
                    });
                }
            }
            SvgHint::Transform => {
                if let Some(functions) = css::svg::parse_transform_attribute(&text) {
                    out.push(css::properties::Declaration {
                        id: css::properties::LonghandId::Transform,
                        value: css::properties::Value::Transform(functions),
                    });
                }
            }
            SvgHint::Language => out.push(style_resolver::language_declaration(&text)),
            SvgHint::Property => {
                if let Some(declaration) = style_resolver::try_fast_svg_property(spec.name, &text) {
                    out.push(declaration);
                } else {
                    cache.extend_declarations(
                        &attr_local,
                        &text,
                        || {
                            style_resolver::svg_hint_declarations(
                                SvgHint::Property,
                                spec.name,
                                &text,
                            )
                        },
                        &mut out,
                    );
                }
            }
        }
    }
    if out.is_empty() {
        return None;
    }
    let mut set = CssPropertyValueSet::from_declarations(out);
    let had_unresolved_urls = set.has_unresolved_urls();
    if had_unresolved_urls && let Some(base) = base {
        set.resolve_urls(base);
    }
    let declarations = Arc::new(set);
    if let Some(digest) = hints_digest
        && !had_unresolved_urls
        && attrs.len() <= WHOLE_MAX_ATTRS
        && whole_cache.record_and_should_admit(digest)
    {
        whole_cache.insert(digest, &attrs, declarations.clone());
    }
    Some((declarations, hints_digest))
}

/// A digest of the attributes `element`'s hints are of: all of them but
/// its `id`, `class` and `style`.
fn digest<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    name: QualifiedName,
    attr_count: usize,
) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    Some(name).hash(&mut hasher);
    for at in 0..attr_count {
        let Some(name) = cx.attribute_name_at(element, at) else {
            continue;
        };
        if is_non_hint_plain_attribute(name) {
            continue;
        }
        name.hash(&mut hasher);
        if let Some(value) = cx.attribute_value_at(element, at) {
            value.borrow().to_str().hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Whether `changes` to `element`'s attributes change the hints of
/// elements below it: a table's `cellpadding`, `border` and
/// `bordercolor`, which its cells take.
pub(crate) fn for_descendants<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    changes: &dom::AttributeChanges,
) -> bool {
    hint_element(cx, element) == Some(HintElement::Table)
        && changes.attributes.iter().any(|&changed| {
            [
                HintAttribute::Cellpadding,
                HintAttribute::Border,
                HintAttribute::Bordercolor,
            ]
            .into_iter()
            .any(|attribute| name(attribute) == Some(changed))
        })
}

/// A document's link colors: its body element's `link` and `alink`, legacy
/// colors (Blink's `HTMLBodyElement` sets `TextLinkColors` from them),
/// else the defaults. `vlink` is the visited links', which machopo never has.
pub(crate) fn text_link_colors<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
) -> css::values::TextLinkColors {
    let defaults = css::values::TextLinkColors::DEFAULT;
    if !cx.has_seen_link_colors() {
        #[cfg(debug_assertions)]
        debug_assert_eq!(
            text_link_colors_slow(cx, document),
            defaults,
            "body link/alink present without LINK_COLORS_SEEN"
        );
        return defaults;
    }
    text_link_colors_slow(cx, document)
}

fn text_link_colors_slow<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
) -> css::values::TextLinkColors {
    use names::local;
    let children =
        |node| std::iter::successors(cx.first_child(node), |&child| cx.next_sibling(child));
    let is = |node, local| cx.qualified_name(node) == Some(QualifiedName::html(local));
    let body = children(document)
        .find(|&node| is(node, local::HTML))
        .and_then(|html| children(html).find(|&node| is(node, local::BODY)));
    let defaults = css::values::TextLinkColors::DEFAULT;
    let Some(body) = body else {
        return defaults;
    };
    let color = |name| {
        cx.attribute_value_by_id(body, name)
            .and_then(|value| css::values::parse_legacy_color(&value.borrow().to_str()))
    };
    css::values::TextLinkColors {
        link: color(local::LINK).unwrap_or(defaults.link),
        active_link: color(local::ALINK).unwrap_or(defaults.active_link),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_element_cache_rejects_hash_collision_and_promotes_lru() {
        let mut dom = dom::Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let make_rect = |fill: &str| {
                let el = cx.create_element(
                    doc,
                    dom::QualName {
                        namespace: Some("http://www.w3.org/2000/svg"),
                        prefix: None,
                        local: "rect",
                    },
                );
                cx.set_attribute(el, "fill", fill);
                el
            };
            let r_red = make_rect("red");
            let r_blue = make_rect("blue");
            let r_green = make_rect("green");
            let fill_id = names::intern("fill");
            let spec = SvgAttrSpec {
                hint: SvgHint::Property,
                name: "fill",
                required_tag_bit: 0,
                forbid_tag_bit: TAG_ANIMATION,
            };
            let attr_of = |el| [(fill_id, spec, cx.attribute_value_at(el, 0).unwrap())];
            let a_red = attr_of(r_red);
            let a_blue = attr_of(r_blue);
            let a_green = attr_of(r_green);

            let set_red = Arc::new(CssPropertyValueSet::parse("fill: red;"));
            let set_blue = Arc::new(CssPropertyValueSet::parse("fill: blue;"));
            let set_green = Arc::new(CssPropertyValueSet::parse("fill: green;"));

            let mut cache = WholeElementPresentationCache::default();
            // Same digest on different values must NOT falsely hit (guards `*v1 == *v2.borrow()`).
            let d1 = NonZeroU64::new(1).unwrap();
            cache.insert(d1, &a_red, set_red.clone());
            assert!(cache.get(d1, &a_blue).is_none());
            assert!(Arc::ptr_eq(&cache.get(d1, &a_red).unwrap(), &set_red));

            // Insert `blue` into the same 2-way set (`d2 = 1 + 512`, same set index as `d1`),
            // then hit `red` (way 1) to promote `red` to MRU, then insert `green` (`d3 = 1 + 1024`)
            // which must evict LRU `blue` while preserving promoted `red`.
            let d2 = NonZeroU64::new(1 + WHOLE_CACHE_SETS as u64).unwrap();
            let d3 = NonZeroU64::new(1 + 2 * WHOLE_CACHE_SETS as u64).unwrap();
            assert_eq!(
                whole_set_index(d1.get(), WHOLE_CACHE_SETS - 1),
                whole_set_index(d2.get(), WHOLE_CACHE_SETS - 1)
            );
            assert_eq!(
                whole_set_index(d1.get(), WHOLE_CACHE_SETS - 1),
                whole_set_index(d3.get(), WHOLE_CACHE_SETS - 1)
            );
            cache.insert(d2, &a_blue, set_blue.clone());
            assert!(Arc::ptr_eq(&cache.get(d1, &a_red).unwrap(), &set_red));
            cache.insert(d3, &a_green, set_green.clone());
            assert!(Arc::ptr_eq(&cache.get(d1, &a_red).unwrap(), &set_red));
            assert!(cache.get(d2, &a_blue).is_none());
            assert!(Arc::ptr_eq(&cache.get(d3, &a_green).unwrap(), &set_green));
        });
    }

    #[test]
    fn whole_element_cache_readonly_and_svg_table_work_across_threads() {
        let mut cache = WholeElementPresentationCache::default();
        assert!(cache.svg_table_ref().is_none());
        let d1 = NonZeroU64::new(7).unwrap();
        let d2 = NonZeroU64::new(7 + WHOLE_CACHE_SETS as u64).unwrap();
        let fill_id = names::intern("fill");
        let rect_id = names::intern("rect");
        let x_id = names::intern("x");
        assert!(cache.get_readonly(d1, &[(fill_id, "red")]).is_none());

        cache.ensure_svg_table();
        assert!(cache.svg_table_ref().is_some());

        let set_red = Arc::new(CssPropertyValueSet::parse("fill: red;"));
        let set_blue = Arc::new(CssPropertyValueSet::parse("fill: blue;"));
        cache.insert_strs(d1, &[(fill_id, "red")], set_red.clone());
        cache.insert_strs(d2, &[(fill_id, "blue")], set_blue.clone());
        // way 0 = blue, way 1 = red.

        std::thread::scope(|scope| {
            scope.spawn(|| {
                let table = cache.svg_table_ref().expect("pre-built SvgHintTable");
                let rect_mask = table.tag_mask(rect_id);
                assert!(table.lookup(rect_mask, fill_id).is_some());
                assert!(table.lookup(rect_mask, x_id).is_some());

                assert!(Arc::ptr_eq(
                    &cache.get_readonly(d2, &[(fill_id, "blue")]).unwrap(),
                    &set_blue
                ));
                assert!(Arc::ptr_eq(
                    &cache.get_readonly(d1, &[(fill_id, "red")]).unwrap(),
                    &set_red
                ));
                // Same digest but wrong value or wrong length must miss.
                assert!(cache.get_readonly(d1, &[(fill_id, "green")]).is_none());
                assert!(
                    cache
                        .get_readonly(d1, &[(fill_id, "red"), (x_id, "1")])
                        .is_none()
                );
            });
        });
        // Read-only lookups must not have incremented `hits`.
        assert_eq!(cache.hits, 0);
    }
}
