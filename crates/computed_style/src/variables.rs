//! Custom properties' computed values (Blink's `StyleVariables`): a
//! persistent hash array-mapped trie from name to value.
//!
//! Inherited custom properties (unregistered properties and properties
//! registered with `inherits: true`) live in `ComputedStyle::variables`, so an
//! element's map starts as its parent's: copying one is copying the root `Arc`,
//! and setting a value copies only the nodes on the way to it (a node shared
//! with another map is copied, one this map owns is changed in place).
//! Non-inherited registered properties (`inherits: false`) live separately in
//! `RareNonInherited::non_inherited_variables` (Blink's
//! `StyleInheritedVariables` / `StyleNonInheritedVariables`).
//!
//! Each node has 16 slots, chosen by the next 4 bits of the name's hash,
//! and only the used ones are stored (a bitmap says which). A slot is
//! either entries (more than one only if their whole hashes are equal)
//! or a child node. The map also keeps the XOR of every entry's hash, so
//! that two maps that differ mostly compare unequal without a walk.
//!
//! There is no removal: a property that is invalid at computed-value time
//! is stored with no value, which `get` treats as absent but the names
//! still list (as Blink's map stores a null value).

use std::fmt;
use std::sync::Arc;

use crate::{BackgroundImage, ImageUrl, LengthPercentage, StyleColor, TransformOperation, arc_eq};

#[inline]
fn f32_eq(a: f32, b: f32) -> bool {
    (a.is_nan() && b.is_nan()) || a == b
}

/// CSS transform function spelling preserved on a registered
/// `<transform-function>` / `<transform-list>` custom property so interpolated
/// values serialize with the canonical function name (`translateX(...)`,
/// `scale(...)`, `rotate3d(...)`, etc.) per CSS Transforms 2 § 2.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformFunctionKind {
    Translate,
    TranslateX,
    TranslateY,
    TranslateZ,
    Translate3d,
    Scale,
    ScaleX,
    ScaleY,
    ScaleZ,
    Scale3d,
    Rotate,
    RotateZ,
    RotateX,
    RotateY,
    Rotate3d,
    Skew,
    SkewX,
    SkewY,
    Perspective,
    Matrix,
    Matrix3d,
}

/// One computed transform function stored in a registered custom property:
/// pairs the numeric [`TransformOperation`] with its original CSS function
/// [`TransformFunctionKind`].
#[derive(Debug, Clone, PartialEq)]
pub struct CustomTransformOp {
    pub kind: TransformFunctionKind,
    pub op: TransformOperation,
}

/// Strongly typed computed value of a registered non-universal custom property
/// (CSS Properties and Values API Level 1; corresponds to Blink's computed
/// `CSSValue` held alongside `CSSVariableData`).
///
/// Plain data only (`Send + Sync + 'static`, no GC pointers, no custom `Drop`):
/// stored inside `ComputedStyle` (`elise::External`).
#[derive(Debug, Clone)]
pub enum ComputedCustomValue {
    /// `<length>`: absolute length in CSS px (clamped to `MAX_CSS_LENGTH`).
    Length(f32),
    /// `<number>`: computed numeric value.
    Number(f32),
    /// `<percentage>`: computed percentage value (`50%` is `50.0`).
    Percentage(f32),
    /// `<length-percentage>`: computed length, percentage, or `calc()`/`Expr`.
    LengthPercentage(LengthPercentage),
    /// `<color>`: computed `StyleColor` (`currentcolor` preserved for
    /// consumer-time resolution).
    Color(StyleColor),
    /// `<image>`: computed CSS `<image>` (`Url`, `Gradient`, or `Set`; never
    /// `None`).
    Image(BackgroundImage),
    /// `<url>`: computed resolved URL with referrer metadata.
    Url(ImageUrl),
    /// `<integer>`: computed integer value.
    Integer(i32),
    /// `<angle>`: canonical degrees (`deg`).
    Angle(f32),
    /// `<time>`: canonical seconds (`s`).
    Time(f32),
    /// `<resolution>`: canonical `dppx` (`>= 0`).
    Resolution(f32),
    /// `<transform-function>`: single computed transform operation with its
    /// CSS function kind.
    TransformFunction(CustomTransformOp),
    /// `<transform-list>`: one or more computed transform operations.
    TransformList(Arc<[CustomTransformOp]>),
    /// `<custom-ident>` or literal custom identifier syntax component
    /// (unescaped identifier text).
    CustomIdent(Arc<str>),
    /// `<string>`: unescaped string content.
    String(Arc<str>),
    /// `+` space-separated list of computed items.
    SpaceList(Arc<[ComputedCustomValue]>),
    /// `#` comma-separated list of computed items.
    CommaList(Arc<[ComputedCustomValue]>),
}

impl ComputedCustomValue {
    fn discriminant_tag(&self) -> u64 {
        match self {
            Self::Length(_) => 1,
            Self::Number(_) => 2,
            Self::Percentage(_) => 3,
            Self::LengthPercentage(_) => 4,
            Self::Color(_) => 5,
            Self::Image(_) => 6,
            Self::Url(_) => 7,
            Self::Integer(_) => 8,
            Self::Angle(_) => 9,
            Self::Time(_) => 10,
            Self::Resolution(_) => 11,
            Self::TransformFunction(_) => 12,
            Self::TransformList(_) => 13,
            Self::CustomIdent(_) => 14,
            Self::String(_) => 15,
            Self::SpaceList(_) => 16,
            Self::CommaList(_) => 17,
        }
    }

    /// Compares two computed custom property values for `@container style(...)`
    /// equality (uses CSS Color 4 § 12 color equivalence for `<color>` items).
    pub fn style_query_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Color(a), Self::Color(b)) => a.style_query_eq(b),
            (Self::SpaceList(a), Self::SpaceList(b)) | (Self::CommaList(a), Self::CommaList(b)) => {
                Arc::ptr_eq(a, b)
                    || (a.len() == b.len()
                        && a.iter().zip(b.iter()).all(|(x, y)| x.style_query_eq(y)))
            }
            _ => self == other,
        }
    }
}

impl PartialEq for ComputedCustomValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Length(a), Self::Length(b))
            | (Self::Number(a), Self::Number(b))
            | (Self::Percentage(a), Self::Percentage(b))
            | (Self::Angle(a), Self::Angle(b))
            | (Self::Time(a), Self::Time(b))
            | (Self::Resolution(a), Self::Resolution(b)) => f32_eq(*a, *b),
            (Self::LengthPercentage(a), Self::LengthPercentage(b)) => a == b,
            (Self::Color(a), Self::Color(b)) => a == b,
            (Self::Image(a), Self::Image(b)) => a == b,
            (Self::Url(a), Self::Url(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::TransformFunction(a), Self::TransformFunction(b)) => a == b,
            (Self::TransformList(a), Self::TransformList(b)) => arc_eq(a, b),
            (Self::CustomIdent(a), Self::CustomIdent(b)) | (Self::String(a), Self::String(b)) => {
                a == b
            }
            (Self::SpaceList(a), Self::SpaceList(b)) | (Self::CommaList(a), Self::CommaList(b)) => {
                arc_eq(a, b)
            }
            _ => false,
        }
    }
}

/// Dual representation of a registered non-universal custom property's
/// computed value: strongly typed value for exact animation interpolation and
/// cached canonical CSS serialization for O(1) `var()` substitution and
/// `getComputedStyle()`.
#[derive(Debug, Clone)]
pub struct TypedCustomValue {
    pub value: ComputedCustomValue,
    pub css: Arc<str>,
}

impl TypedCustomValue {
    pub fn new(value: ComputedCustomValue, css: Arc<str>) -> Self {
        Self { value, css }
    }

    fn mix(&self) -> u64 {
        let tag = self
            .value
            .discriminant_tag()
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
        hash(&self.css) ^ tag.rotate_left(17)
    }
}

impl PartialEq for TypedCustomValue {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value && self.css == other.css
    }
}

/// Value stored in a [`StyleVariables`] entry.
#[derive(Debug, Clone)]
pub enum VariableValue {
    /// Unregistered custom property or property registered with universal `*`
    /// syntax.
    Raw(Arc<str>),
    /// Registered non-universal custom property with typed value and cached
    /// canonical CSS string.
    Typed(Arc<TypedCustomValue>),
}

impl VariableValue {
    /// The canonical CSS string used for `var()` substitution and
    /// `getComputedStyle()`.
    #[inline]
    pub fn css_text(&self) -> &Arc<str> {
        match self {
            Self::Raw(text) => text,
            Self::Typed(typed) => &typed.css,
        }
    }

    /// The strongly typed value, or `None` for raw/universal properties.
    #[inline]
    pub fn typed(&self) -> Option<&Arc<TypedCustomValue>> {
        match self {
            Self::Raw(_) => None,
            Self::Typed(typed) => Some(typed),
        }
    }

    fn mix(&self) -> u64 {
        match self {
            Self::Raw(text) => (hash(text) & !3) | 1,
            Self::Typed(typed) => (typed.mix() & !3) | 2,
        }
    }
}

impl PartialEq for VariableValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Raw(a), Self::Raw(b)) => a == b,
            (Self::Typed(a), Self::Typed(b)) => arc_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub struct StyleVariables {
    inner: Option<Arc<VariablesInner>>,
}

#[derive(Clone)]
struct VariablesInner {
    root: Node,
    len: usize,
    /// XOR of every entry's `mix`.
    hash: u64,
}

#[derive(Clone)]
struct Node {
    /// Which of the 16 slots are used: `slots` holds them in order.
    bitmap: u16,
    slots: Vec<Slot>,
}

#[derive(Clone)]
enum Slot {
    /// Entries with the same hash (almost always one).
    Entries(Vec<Entry>),
    Child(Arc<Node>),
}

#[derive(Clone, PartialEq)]
struct Entry {
    hash: u64,
    name: Arc<str>,
    value: Option<VariableValue>,
}

impl Entry {
    /// What the map's hash keeps of this entry: its name and value.
    fn mix(&self) -> u64 {
        let value = self.value.as_ref().map_or(0, VariableValue::mix);
        self.hash ^ value.rotate_left(29)
    }
}

const BITS: u32 = 4;

/// The slot of `hash` at `shift`.
fn slot_index(hash: u64, shift: u32) -> u32 {
    ((hash >> shift) & ((1 << BITS) - 1)) as u32
}

/// FNV-1a, finished with SplitMix64's mixing so that every 4 bits of it
/// depend on the whole name.
fn hash(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

impl Node {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a slot index is below 2^BITS, so `bit` is 1 at least"
    )]
    fn position(&self, index: u32) -> Option<usize> {
        let bit = 1u16 << index;
        (self.bitmap & bit != 0).then(|| (self.bitmap & (bit - 1)).count_ones() as usize)
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "two different hashes differ in some level below 64 bits, so `shift + BITS` stays below 64"
    )]
    fn get(&self, hash: u64, name: &str, shift: u32) -> Option<&Entry> {
        let position = self.position(slot_index(hash, shift))?;
        match &self.slots[position] {
            Slot::Entries(entries) => entries.iter().find(|e| e.hash == hash && &*e.name == name),
            Slot::Child(child) => child.get(hash, name, shift + BITS),
        }
    }

    /// Sets `entry`; returns the entry it replaced.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a slot index is below 2^BITS, so `bit` is 1 at least; two different hashes \
                  differ in some level below 64 bits, so `shift + BITS` stays below 64"
    )]
    fn insert(&mut self, entry: Entry, shift: u32) -> Option<Entry> {
        let index = slot_index(entry.hash, shift);
        let Some(position) = self.position(index) else {
            let bit = 1u16 << index;
            let position = (self.bitmap & (bit - 1)).count_ones() as usize;
            self.bitmap |= bit;
            self.slots.insert(position, Slot::Entries(vec![entry]));
            return None;
        };
        match &mut self.slots[position] {
            Slot::Child(child) => Arc::make_mut(child).insert(entry, shift + BITS),
            Slot::Entries(entries) if entries[0].hash == entry.hash => {
                match entries.iter_mut().find(|e| e.name == entry.name) {
                    Some(old) => Some(std::mem::replace(old, entry)),
                    None => {
                        entries.push(entry);
                        None
                    }
                }
            }
            Slot::Entries(entries) => {
                // Another hash in this slot: both go one level down,
                // where their next bits tell them apart (the whole
                // hashes differ, so some level does).
                let mut child = Node {
                    bitmap: 0,
                    slots: Vec::new(),
                };
                for old in std::mem::take(entries) {
                    child.insert(old, shift + BITS);
                }
                child.insert(entry, shift + BITS);
                self.slots[position] = Slot::Child(Arc::new(child));
                None
            }
        }
    }

    fn for_each<'a>(&'a self, f: &mut impl FnMut(&'a Entry)) {
        for slot in &self.slots {
            match slot {
                Slot::Entries(entries) => entries.iter().for_each(&mut *f),
                Slot::Child(child) => child.for_each(f),
            }
        }
    }
}

impl StyleVariables {
    pub fn new() -> Self {
        Self::default()
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.inner.as_ref()?.root.get(hash(name), name, 0)
    }

    /// The CSS text of custom property `name`; `None` if it has none (not
    /// set, or invalid at computed-value time).
    pub fn get(&self, name: &str) -> Option<&Arc<str>> {
        self.entry(name)?
            .value
            .as_ref()
            .map(VariableValue::css_text)
    }

    /// The stored [`VariableValue`] of custom property `name`; `None` if not
    /// set or invalid at computed-value time.
    pub fn get_value(&self, name: &str) -> Option<&VariableValue> {
        self.entry(name)?.value.as_ref()
    }

    /// Three-state lookup of custom property `name`:
    /// - `None`: absent from this map (falls back to any registered initial value)
    /// - `Some(None)`: explicitly guaranteed-invalid (overrides universal `*` initial values)
    /// - `Some(Some(val))`: explicitly set or inherited value
    #[inline]
    pub fn get_state(&self, name: &str) -> Option<Option<&VariableValue>> {
        self.entry(name).map(|entry| entry.value.as_ref())
    }

    /// The strongly typed value of registered custom property `name`, or `None`
    /// if absent, invalid, or raw/universal.
    pub fn get_typed(&self, name: &str) -> Option<&Arc<TypedCustomValue>> {
        self.get_value(name)?.typed()
    }

    /// Whether `name` is in the map, even with no value.
    pub fn contains(&self, name: &str) -> bool {
        self.entry(name).is_some()
    }

    /// Sets custom property `name` to a raw CSS string, or `None` for invalid
    /// at computed-value time.
    pub fn set(&mut self, name: Arc<str>, value: Option<Arc<str>>) {
        self.set_value(name, value.map(VariableValue::Raw));
    }

    /// Sets custom property `name` to a strongly typed value.
    pub fn set_typed(&mut self, name: Arc<str>, value: Arc<TypedCustomValue>) {
        self.set_value(name, Some(VariableValue::Typed(value)));
    }

    /// Sets custom property `name` to `value`, `None` for invalid at
    /// computed-value time.
    pub fn set_value(&mut self, name: Arc<str>, value: Option<VariableValue>) {
        let entry = Entry {
            hash: hash(&name),
            name,
            value,
        };
        if self.entry(&entry.name) == Some(&entry) {
            return;
        }
        let mix = entry.mix();
        let inner = self.inner.get_or_insert_with(|| {
            Arc::new(VariablesInner {
                root: Node {
                    bitmap: 0,
                    slots: Vec::new(),
                },
                len: 0,
                hash: 0,
            })
        });
        let inner = Arc::make_mut(inner);
        match inner.root.insert(entry, 0) {
            Some(old) => inner.hash ^= old.mix(),
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "one per custom property set, each in memory"
            )]
            None => inner.len += 1,
        }
        inner.hash ^= mix;
    }

    /// Whether the two are copies of one map, unchanged since: they
    /// compare equal without a walk.
    pub fn same_map(&self, other: &Self) -> bool {
        match (&self.inner, &other.inner) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The number of names, with a value or not.
    pub fn len(&self) -> usize {
        self.inner.as_ref().map_or(0, |inner| inner.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every name with its CSS text (`None` for invalid at computed-value
    /// time), in no particular order.
    pub fn entries(&self) -> Vec<(&Arc<str>, Option<&Arc<str>>)> {
        let Some(inner) = &self.inner else {
            return Vec::new();
        };
        let mut entries = Vec::with_capacity(inner.len);
        inner.root.for_each(&mut |e| {
            entries.push((&e.name, e.value.as_ref().map(VariableValue::css_text)))
        });
        entries
    }

    /// Every name with its [`VariableValue`] (`None` for invalid at
    /// computed-value time), in no particular order.
    pub fn value_entries(&self) -> Vec<(&Arc<str>, Option<&VariableValue>)> {
        let Some(inner) = &self.inner else {
            return Vec::new();
        };
        let mut entries = Vec::with_capacity(inner.len);
        inner
            .root
            .for_each(&mut |e| entries.push((&e.name, e.value.as_ref())));
        entries
    }
}

impl PartialEq for StyleVariables {
    fn eq(&self, other: &Self) -> bool {
        match (&self.inner, &other.inner) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                Arc::ptr_eq(a, b)
                    || (a.len == b.len && a.hash == b.hash && Node::same(&a.root, &b.root))
            }
            _ => false,
        }
    }
}

impl Node {
    /// Whether two tries hold the same entries. Only insertions build
    /// them, so the same names make the same shape whatever the order:
    /// slot by slot, skipping the subtrees they share.
    fn same(a: &Self, b: &Self) -> bool {
        a.bitmap == b.bitmap
            && a.slots.iter().zip(&b.slots).all(|pair| match pair {
                (Slot::Child(x), Slot::Child(y)) => Arc::ptr_eq(x, y) || Self::same(x, y),
                (Slot::Entries(x), Slot::Entries(y)) => {
                    x.len() == y.len() && x.iter().all(|e| y.contains(e))
                }
                _ => false,
            })
    }
}

impl fmt::Debug for StyleVariables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut entries = self.entries();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        f.debug_map().entries(entries).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> Option<Arc<str>> {
        Some(text.into())
    }

    #[test]
    fn sets_gets_and_replaces() {
        let mut vars = StyleVariables::new();
        assert!(vars.is_empty());
        assert_eq!(vars.get("--a"), None);
        vars.set("--a".into(), value("1"));
        vars.set("--b".into(), value("2"));
        vars.set("--a".into(), value("3"));
        assert_eq!(vars.get("--a").map(|v| &**v), Some("3"));
        assert_eq!(vars.get("--b").map(|v| &**v), Some("2"));
        assert_eq!(vars.len(), 2);
        vars.set("--c".into(), None);
        assert_eq!(vars.get("--c"), None);
        assert!(vars.contains("--c"));
        assert!(!vars.contains("--d"));
        assert_eq!(vars.len(), 3);
    }

    #[test]
    fn copies_share_until_changed() {
        let mut parent = StyleVariables::new();
        for i in 0..2000 {
            parent.set(format!("--p{i}").into(), value(&i.to_string()));
        }
        let mut child = parent.clone();
        assert_eq!(child, parent);
        child.set("--p7".into(), value("seven"));
        child.set("--own".into(), value("x"));
        assert_ne!(child, parent);
        // The parent didn't change.
        assert_eq!(parent.get("--p7").map(|v| &**v), Some("7"));
        assert_eq!(parent.get("--own"), None);
        assert_eq!(child.get("--p7").map(|v| &**v), Some("seven"));
        assert_eq!(child.get("--p1999").map(|v| &**v), Some("1999"));
        assert_eq!(child.len(), 2001);
        for i in 0..2000 {
            assert!(child.contains(&format!("--p{i}")));
        }
        // The same value again changes nothing.
        let before = child.clone();
        assert!(child.same_map(&before));
        child.set("--own".into(), value("x"));
        assert!(child.same_map(&before));
        assert!(StyleVariables::new().same_map(&StyleVariables::new()));
        assert_eq!(StyleVariables::new(), StyleVariables::new());
        assert!(!StyleVariables::new().same_map(&child));
        assert_ne!(StyleVariables::new(), child);
        assert_eq!(
            std::mem::size_of::<StyleVariables>(),
            std::mem::size_of::<usize>()
        );
    }

    #[test]
    fn equality_ignores_how_a_map_was_built() {
        let mut a = StyleVariables::new();
        let mut b = StyleVariables::new();
        for i in 0..100 {
            a.set(format!("--v{i}").into(), value("1"));
        }
        for i in (0..100).rev() {
            b.set(format!("--v{i}").into(), value("1"));
        }
        assert_eq!(a, b);
        b.set("--v50".into(), value("2"));
        assert_ne!(a, b);
        b.set("--v50".into(), value("1"));
        assert_eq!(a, b);
        // A name with no value isn't the same as no name.
        let mut c = a.clone();
        c.set("--none".into(), None);
        assert_ne!(a, c);
    }

    #[test]
    fn entries_list_every_name_once() {
        let mut vars = StyleVariables::new();
        for i in 0..300 {
            vars.set(format!("--v{i}").into(), value(&i.to_string()));
        }
        vars.set("--v3".into(), None);
        let mut names: Vec<String> = vars.entries().iter().map(|(n, _)| n.to_string()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 300);
        assert_eq!(
            vars.entries()
                .iter()
                .filter(|(_, value)| value.is_none())
                .count(),
            1
        );
    }

    #[test]
    fn equal_hashes_share_a_slot() {
        // Entries with the same whole hash: inserted by hand, since no two
        // short names are known to collide.
        let mut node = Node {
            bitmap: 0,
            slots: Vec::new(),
        };
        let entry = |name: &str, v: &str| Entry {
            hash: 42,
            name: name.into(),
            value: Some(VariableValue::Raw(v.into())),
        };
        assert!(node.insert(entry("--a", "1"), 0).is_none());
        assert!(node.insert(entry("--b", "2"), 0).is_none());
        assert_eq!(
            node.get(42, "--a", 0).unwrap().value,
            Some(VariableValue::Raw("1".into()))
        );
        assert_eq!(
            node.get(42, "--b", 0).unwrap().value,
            Some(VariableValue::Raw("2".into()))
        );
        assert!(node.insert(entry("--a", "3"), 0).is_some());
        assert_eq!(
            node.get(42, "--a", 0).unwrap().value,
            Some(VariableValue::Raw("3".into()))
        );
        assert!(node.get(42, "--c", 0).is_none());
    }

    #[test]
    fn typed_values_distinguish_raw_and_variants() {
        let mut raw_map = StyleVariables::new();
        raw_map.set("--x".into(), value("10px"));

        let mut typed_len = StyleVariables::new();
        let len_val = Arc::new(TypedCustomValue::new(
            ComputedCustomValue::Length(10.0),
            "10px".into(),
        ));
        typed_len.set_typed("--x".into(), Arc::clone(&len_val));

        let mut typed_lp = StyleVariables::new();
        typed_lp.set_typed(
            "--x".into(),
            Arc::new(TypedCustomValue::new(
                ComputedCustomValue::LengthPercentage(LengthPercentage::Px(10.0)),
                "10px".into(),
            )),
        );

        // `get()` returns the canonical CSS string for both raw and typed values.
        assert_eq!(raw_map.get("--x").map(|v| &**v), Some("10px"));
        assert_eq!(typed_len.get("--x").map(|v| &**v), Some("10px"));
        assert_eq!(typed_lp.get("--x").map(|v| &**v), Some("10px"));
        assert_eq!(raw_map.get_typed("--x"), None);
        assert_eq!(typed_len.get_typed("--x"), Some(&len_val));

        // Raw vs Typed, and distinct typed variants, compare unequal even with
        // identical CSS text (both directly on `VariableValue` and via `StyleVariables`).
        assert_ne!(
            VariableValue::Raw("10px".into()),
            VariableValue::Typed(Arc::clone(&len_val))
        );
        assert_ne!(
            VariableValue::Typed(Arc::clone(&len_val)),
            VariableValue::Typed(Arc::clone(typed_lp.get_typed("--x").unwrap()))
        );
        assert_ne!(raw_map, typed_len);
        assert_ne!(typed_len, typed_lp);

        // Setting an equal typed value leaves the map pointer-identical.
        let before = typed_len.clone();
        typed_len.set_typed(
            "--x".into(),
            Arc::new(TypedCustomValue::new(
                ComputedCustomValue::Length(10.0),
                "10px".into(),
            )),
        );
        assert!(typed_len.same_map(&before));

        // SpaceList vs CommaList are distinct even with identical items.
        let space = ComputedCustomValue::SpaceList(Arc::new([ComputedCustomValue::Length(5.0)]));
        let comma = ComputedCustomValue::CommaList(Arc::new([ComputedCustomValue::Length(5.0)]));
        assert_ne!(space, comma);

        // NaN floats remain reflexively equal.
        assert_eq!(
            ComputedCustomValue::Number(f32::NAN),
            ComputedCustomValue::Number(f32::NAN)
        );
        assert_ne!(
            ComputedCustomValue::Number(f32::NAN),
            ComputedCustomValue::Number(0.0)
        );

        // Distinct canonical spellings for equivalent transform ops stay unequal.
        let rot_x = TypedCustomValue::new(
            ComputedCustomValue::TransformFunction(CustomTransformOp {
                kind: TransformFunctionKind::RotateX,
                op: TransformOperation::Rotate3d(1.0, 0.0, 0.0, 0.0),
            }),
            "rotateX(0deg)".into(),
        );
        let rot_3d = TypedCustomValue::new(
            ComputedCustomValue::TransformFunction(CustomTransformOp {
                kind: TransformFunctionKind::Rotate3d,
                op: TransformOperation::Rotate3d(1.0, 0.0, 0.0, 0.0),
            }),
            "rotate3d(1, 0, 0, 0deg)".into(),
        );
        assert_ne!(rot_x, rot_3d);

        // `style_query_eq` compares `<color>` items by CSS Color 4 equivalence,
        // including inside `+` / `#` lists.
        let black_rgba = ComputedCustomValue::Color(StyleColor::Rgba(gfx::Color::BLACK));
        let black_p3 = ComputedCustomValue::Color(StyleColor::from_css(crate::CssColor::new(
            crate::ColorSpace::DisplayP3,
            [0.0, 0.0, 0.0, 1.0],
            0,
        )));
        assert_ne!(black_rgba, black_p3);
        assert!(black_rgba.style_query_eq(&black_p3));
        let list_a = ComputedCustomValue::SpaceList(Arc::new([black_rgba.clone()]));
        let list_b = ComputedCustomValue::SpaceList(Arc::new([black_p3.clone()]));
        assert!(list_a.style_query_eq(&list_b));
        let comma_a = ComputedCustomValue::CommaList(Arc::new([black_rgba]));
        let comma_b = ComputedCustomValue::CommaList(Arc::new([black_p3]));
        assert!(comma_a.style_query_eq(&comma_b));
        assert!(!list_a.style_query_eq(&comma_a));
    }
}
