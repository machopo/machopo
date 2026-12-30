//! Presentational hints (HTML's "Rendering" section): attributes that map
//! to CSS. They cascade as author declarations with specificity 0, before
//! every author rule, so any stylesheet or `style` attribute overrides
//! them.
//!
//! HTML's: `<img>`'s and `<iframe>`'s `width` and `height` ("maps to the
//! dimension property"), `<iframe frameborder>`, the lists' (`<ol
//! start>`, `reversed`, `<li value>` and the `type`s), and the tables'
//! (`<table width>`, `border`, `cellspacing`, `cellpadding`, `align`; the
//! cells' and rows' `width`, `height`, `nowrap`, `valign`, `align`; `<col
//! width>`; the parts' `bgcolor` and `background`, `<table bordercolor>`).
//! The legacy ones Chrome has besides: `<body>`'s colors, background and
//! margins, `<font>`'s and `<hr>`'s, as Chrome maps them (Blink's
//! `CollectStyleForPresentationAttribute`). SVG's
//! presentation attributes are these too (SVG 2, "Presentation
//! attributes"; Blink's `SVGElement::CollectStyleForPresentationAttribute`).

use std::hash::{Hash, Hasher};

use cssparser::{Parser, ParserInput};
use rustc_hash::FxHasher;

use css::font::FontSize as FontSizeValue;
use css::properties::{Declaration, LonghandId, SizeValue, Value, parse_declaration};
use css::svg::{SpecifiedPaint, parse_d_attribute, parse_transform_attribute};
use css::values::{Length, LengthPercentage, LengthUnit, LineWidth, parse_simple_color};

/// Number of sets in the 2-way LRU per-attribute cache (512 × 2 = 1,024 entries).
const ATTR_CACHE_SETS: usize = 512;

struct AttrCacheEntry<K> {
    hash: u64,
    name: K,
    value: Box<str>,
    declarations: Box<[Declaration]>,
}

/// Slow-parsed SVG presentation attributes' declarations by attribute name and
/// value: fixed 2-way LRU set-associative cache (`512 × 2` by default, lazily
/// allocated so HTML-only documents allocate nothing) with zero whole-table
/// clears so unique values can never evict hot shared attributes.
pub struct PresentationAttributeCache<K> {
    buckets: Vec<[Option<AttrCacheEntry<K>>; 2]>,
    set_mask: usize,
    len: usize,
}

impl<K> Default for PresentationAttributeCache<K> {
    fn default() -> Self {
        Self::with_sets(ATTR_CACHE_SETS)
    }
}

#[inline]
#[expect(
    clippy::cast_possible_truncation,
    reason = "masked with `set_mask` (`sets - 1`), always < `sets`"
)]
fn attr_set_index(hash: u64, set_mask: usize) -> usize {
    ((hash ^ hash.wrapping_shr(32)) as usize) & set_mask
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PresentationAttributeCache<u32>>();
};

impl<K> PresentationAttributeCache<K> {
    /// Creates an empty cache with `sets` 2-way sets (`sets` must be a non-zero
    /// power of two; smaller values such as `64` fit parallel worker L1 caches).
    pub fn with_sets(sets: usize) -> Self {
        assert!(
            sets.is_power_of_two(),
            "PresentationAttributeCache set count must be a non-zero power of two"
        );
        Self {
            buckets: Vec::new(),
            set_mask: sets.saturating_sub(1),
            len: 0,
        }
    }

    #[inline]
    fn set_count(&self) -> usize {
        self.set_mask.saturating_add(1)
    }

    /// Clears stored entries while keeping bucket capacity for reuse.
    pub fn reset_entries(&mut self) {
        if self.len > 0 {
            for bucket in &mut self.buckets {
                bucket[0] = None;
                bucket[1] = None;
            }
            self.len = 0;
        }
    }
}

impl<K: Clone + Eq + Hash> PresentationAttributeCache<K> {
    #[inline]
    fn hash_entry(name: &K, value: &str) -> u64 {
        let mut hasher = FxHasher::default();
        name.hash(&mut hasher);
        value.hash(&mut hasher);
        hasher.finish()
    }

    /// Lock-free read-only lookup without updating LRU order: for parallel
    /// style workers querying a shared main-thread cache snapshot.
    pub fn get_readonly(&self, name: &K, value: &str) -> Option<&[Declaration]> {
        let hash = Self::hash_entry(name, value);
        let bucket = self.buckets.get(attr_set_index(hash, self.set_mask))?;
        for entry in bucket.iter().flatten() {
            if entry.hash == hash && entry.name == *name && &*entry.value == value {
                return Some(&entry.declarations);
            }
        }
        None
    }

    /// Inserts parsed declarations for `(name, value)` at the MRU slot.
    pub fn insert(&mut self, name: K, value: &str, declarations: Box<[Declaration]>) {
        let hash = Self::hash_entry(&name, value);
        self.insert_hashed(hash, name, value, declarations);
    }

    /// Merges entries from a worker-private L1 cache into `self`, preserving
    /// MRU priority within each set.
    pub fn merge_from(&mut self, other: &Self) {
        if other.len == 0 {
            return;
        }
        for bucket in &other.buckets {
            for way in [1, 0] {
                if let Some(entry) = &bucket[way] {
                    self.insert_hashed(
                        entry.hash,
                        entry.name.clone(),
                        &entry.value,
                        entry.declarations.clone(),
                    );
                }
            }
        }
    }

    fn insert_hashed(&mut self, hash: u64, name: K, value: &str, declarations: Box<[Declaration]>) {
        if self.buckets.is_empty() {
            let count = self.set_count();
            self.buckets = std::iter::repeat_with(|| [None, None])
                .take(count)
                .collect();
        }
        let bucket = &mut self.buckets[attr_set_index(hash, self.set_mask)];
        let evicted = bucket[1].take();
        bucket[1] = bucket[0].take();
        bucket[0] = Some(AttrCacheEntry {
            hash,
            name,
            value: value.into(),
            declarations,
        });
        if evicted.is_none() {
            self.len = self.len.saturating_add(1);
        }
    }

    /// Appends attribute `name`'s declarations with `value` to `out`, parsing
    /// via `parse` on a cache miss. Single flat bucket lookup on hit with LRU
    /// promotion and no whole-table clears.
    pub fn extend_declarations(
        &mut self,
        name: &K,
        value: &str,
        parse: impl FnOnce() -> Vec<Declaration>,
        out: &mut Vec<Declaration>,
    ) {
        let hash = Self::hash_entry(name, value);
        let set = attr_set_index(hash, self.set_mask);

        if let Some(bucket) = self.buckets.get_mut(set) {
            if let Some(entry) = &bucket[0]
                && entry.hash == hash
                && entry.name == *name
                && &*entry.value == value
            {
                out.extend_from_slice(&entry.declarations);
                return;
            }
            if let Some(entry) = &bucket[1]
                && entry.hash == hash
                && entry.name == *name
                && &*entry.value == value
            {
                out.extend_from_slice(&entry.declarations);
                bucket.swap(0, 1);
                return;
            }
        }

        let declarations: Box<[Declaration]> = parse().into_boxed_slice();
        out.extend_from_slice(&declarations);
        self.insert_hashed(hash, name.clone(), value, declarations);
    }

    /// L1/L2 variant of [`extend_declarations`](Self::extend_declarations) for
    /// parallel workers: probes thread-private `self` then lock-free read-only
    /// `l2`, inserting misses only into `self`.
    pub fn extend_declarations_l1_l2(
        &mut self,
        l2: &Self,
        name: &K,
        value: &str,
        parse: impl FnOnce() -> Vec<Declaration>,
        out: &mut Vec<Declaration>,
    ) {
        let hash = Self::hash_entry(name, value);
        let set = attr_set_index(hash, self.set_mask);

        if let Some(bucket) = self.buckets.get_mut(set) {
            if let Some(entry) = &bucket[0]
                && entry.hash == hash
                && entry.name == *name
                && &*entry.value == value
            {
                out.extend_from_slice(&entry.declarations);
                return;
            }
            if let Some(entry) = &bucket[1]
                && entry.hash == hash
                && entry.name == *name
                && &*entry.value == value
            {
                out.extend_from_slice(&entry.declarations);
                bucket.swap(0, 1);
                return;
            }
        }

        if let Some(bucket) = l2.buckets.get(attr_set_index(hash, l2.set_mask)) {
            for entry in bucket.iter().flatten() {
                if entry.hash == hash && entry.name == *name && &*entry.value == value {
                    out.extend_from_slice(&entry.declarations);
                    return;
                }
            }
        }

        let declarations: Box<[Declaration]> = parse().into_boxed_slice();
        out.extend_from_slice(&declarations);
        self.insert_hashed(hash, name.clone(), value, declarations);
    }

    /// For tests: how many values it keeps.
    pub fn len_for_testing(&self) -> usize {
        self.len
    }
}

/// An HTML element whose attributes may be presentational hints, by its
/// local name.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HintElement {
    Ol,
    Ul,
    Li,
    Table,
    Td,
    Th,
    Tr,
    Thead,
    Tbody,
    Tfoot,
    Col,
    Colgroup,
    Body,
    Font,
    Hr,
    Img,
    Iframe,
    Canvas,
    Video,
    Input,
}

/// The attributes HTML elements' presentational hints are of.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HintAttribute {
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
}

/// What an HTML element's presentational hints read of it
/// ([`html_hints`]): its attributes, and a cell's table.
#[doc(hidden)]
pub trait HintSource: Sized {
    fn attribute(&self, name: HintAttribute) -> Option<String>;
    /// The values of those of `names` it has, in its attributes' order.
    fn in_order(&self, names: &[HintAttribute]) -> Vec<(HintAttribute, String)>;
    /// The `<table>` whose cell it is, by HTML's table model: its `<tr>`'s
    /// parent, or its row group's. Chrome takes the nearest `<table>`
    /// ancestor in the flat tree (`HTMLTablePartElement::FindParentTable`),
    /// the same one except in markup HTML's model has no cell for.
    fn cell_table(&self) -> Option<Self>;
}

/// HTML element `element`'s presentational hints, as `source` has its
/// attributes: the lists', the tables', the legacy ones, and `<img>`'s,
/// `<video>`'s and `<iframe>`'s.
#[doc(hidden)]
pub fn html_hints(element: HintElement, source: &impl HintSource) -> Vec<Declaration> {
    let mut out = Vec::new();
    list_declarations(element, source, &mut out);
    table_declarations(element, source, &mut out);
    legacy_declarations(element, source, &mut out);
    let iframe = element == HintElement::Iframe;
    // The two have the same.
    let img = matches!(element, HintElement::Img | HintElement::Video);
    let image_input = element == HintElement::Input
        && source
            .attribute(HintAttribute::Type)
            .is_some_and(|ty| ty.eq_ignore_ascii_case("image"));
    let canvas = element == HintElement::Canvas;
    if !img && !iframe && !image_input && !canvas {
        return out;
    }
    // HTML §15.4.4: `<img>`, `<video>` and `<input type=image>` map non-percentage
    // `width` + `height` dimension attributes to `aspect-ratio: auto w / h`;
    // `<canvas>` maps valid non-negative integer `width` + `height` without
    // mapping CSS `width` / `height`. `<iframe>` never maps `aspect-ratio`.
    if img || image_input {
        if let (Some((w, false)), Some((h, false))) = (
            source
                .attribute(HintAttribute::Width)
                .and_then(|v| dimension_parts(&v)),
            source
                .attribute(HintAttribute::Height)
                .and_then(|v| dimension_parts(&v)),
        ) {
            out.push(Declaration {
                id: LonghandId::AspectRatio,
                value: Value::AspectRatio(computed_style::AspectRatio::AutoAndRatio(
                    computed_style::AspectRatio::normalize(w),
                    computed_style::AspectRatio::normalize(h),
                )),
            });
        }
    } else if canvas {
        if let (Some(w), Some(h)) = (
            source
                .attribute(HintAttribute::Width)
                .and_then(|v| html_non_negative_integer(&v)),
            source
                .attribute(HintAttribute::Height)
                .and_then(|v| html_non_negative_integer(&v)),
        ) {
            out.push(Declaration {
                id: LonghandId::AspectRatio,
                value: Value::AspectRatio(computed_style::AspectRatio::AutoAndRatio(w, h)),
            });
        }
        return out;
    }
    if !img && !iframe && !image_input {
        return out;
    }
    // Blink's `HTMLIFrameElement::CollectStyleForPresentationAttribute`:
    // `frameborder` other than a nonzero integer takes the UA stylesheet's
    // border off (its width; the HTML standard has `0` and `no` only).
    if iframe
        && let Some(value) = source.attribute(HintAttribute::Frameborder)
        && value.trim().parse::<i32>().unwrap_or(0) == 0
    {
        for id in [
            LonghandId::BorderTopWidth,
            LonghandId::BorderRightWidth,
            LonghandId::BorderBottomWidth,
            LonghandId::BorderLeftWidth,
        ] {
            out.push(Declaration {
                id,
                value: Value::LineWidth(LineWidth::Length(Length::px(0.0))),
            });
        }
    }
    for (attribute, id) in [
        (HintAttribute::Width, LonghandId::Width),
        (HintAttribute::Height, LonghandId::Height),
    ] {
        if let Some(value) = source.attribute(attribute).and_then(|v| dimension(&v)) {
            out.push(Declaration {
                id,
                value: Value::Size(SizeValue::LengthPercentage(value)),
            });
        }
    }
    out
}

/// `<body>`'s, `<font>`'s and `<hr>`'s presentational hints, as Chrome has
/// them (Blink's `CollectStyleForPresentationAttribute` of
/// `HTMLBodyElement`, `HTMLFontElement` and `HTMLHRElement`): `<body>`'s
/// background, text color and margins (its `link` and `alink` are the
/// document's link colors, `-webkit-link`'s); `<font>`'s color, face and
/// legacy size; `<hr>`'s alignment, width, color, `noshade` and size, which
/// Chrome maps otherwise than HTML (`color` the border's and the
/// background's, `size` a height).
fn legacy_declarations(element: HintElement, source: &impl HintSource, out: &mut Vec<Declaration>) {
    let attribute = |name| source.attribute(name);
    if element == HintElement::Body {
        background_declarations(source, out);
        if let Some(color) = legacy_color(source, HintAttribute::Text) {
            push_color(out, &[LonghandId::Color], color);
        }
        // In the attributes' order, a later one winning (Blink collects
        // them so).
        let margins = source.in_order(&[
            HintAttribute::Marginwidth,
            HintAttribute::Leftmargin,
            HintAttribute::Marginheight,
            HintAttribute::Topmargin,
        ]);
        for (name, value) in margins {
            let sides: &[LonghandId] =
                if matches!(name, HintAttribute::Marginwidth | HintAttribute::Leftmargin) {
                    &[LonghandId::MarginRight, LonghandId::MarginLeft]
                } else {
                    &[LonghandId::MarginBottom, LonghandId::MarginTop]
                };
            if let Some(length) = dimension(&value) {
                for &id in sides {
                    out.push(Declaration {
                        id,
                        value: Value::AutoOr(Some(length.clone())),
                    });
                }
            }
        }
        return;
    }
    if element == HintElement::Font {
        if let Some(color) = legacy_color(source, HintAttribute::Color) {
            push_color(out, &[LonghandId::Color], color);
        }
        if let Some(face) = attribute(HintAttribute::Face).filter(|face| !face.is_empty()) {
            out.extend(property_declarations("font-family", &face));
        }
        if let Some(size) = attribute(HintAttribute::Size).and_then(|size| legacy_font_size(&size))
        {
            out.extend(property_declarations("font-size", size));
        }
        return;
    }
    if element != HintElement::Hr {
        return;
    }
    if let Some(align) = attribute(HintAttribute::Align) {
        let auto = Value::AutoOr(None);
        let zero = Value::AutoOr(Some(LengthPercentage::Length(Length::px(0.0))));
        let (left, right) = if align.eq_ignore_ascii_case("left") {
            (zero, auto)
        } else if align.eq_ignore_ascii_case("right") {
            (auto, zero)
        } else {
            (auto.clone(), auto)
        };
        out.push(Declaration {
            id: LonghandId::MarginLeft,
            value: left,
        });
        out.push(Declaration {
            id: LonghandId::MarginRight,
            value: right,
        });
    }
    if let Some(width) = attribute(HintAttribute::Width).and_then(|width| dimension(&width)) {
        out.push(Declaration {
            id: LonghandId::Width,
            value: Value::Size(SizeValue::LengthPercentage(width)),
        });
    }
    if attribute(HintAttribute::Color).is_some() {
        push_border_style(out, computed_style::BorderStyle::Solid);
        if let Some(color) = legacy_color(source, HintAttribute::Color) {
            push_color(out, &BORDER_COLOR, color);
            push_color(out, &[LonghandId::BackgroundColor], color);
        }
    } else if attribute(HintAttribute::Noshade).is_some() {
        push_border_style(out, computed_style::BorderStyle::Solid);
        let gray = gfx::Color::rgb(128, 128, 128);
        push_color(out, &BORDER_COLOR, gray);
        push_color(out, &[LonghandId::BackgroundColor], gray);
    }
    if let Some(size) = attribute(HintAttribute::Size) {
        // Its integer (`5px` is 5), none being 0.
        let size = parse_integer(&size).unwrap_or(0);
        if size <= 1 {
            out.push(Declaration {
                id: LonghandId::BorderBottomWidth,
                value: Value::LineWidth(LineWidth::Length(Length::px(0.0))),
            });
        } else {
            #[expect(clippy::arithmetic_side_effects, reason = "size > 1")]
            let height = size - 2;
            out.push(Declaration {
                id: LonghandId::Height,
                value: Value::Size(SizeValue::LengthPercentage(LengthPercentage::Length(
                    Length::px(height as f32),
                ))),
            });
        }
    }
}

/// HTML's rules for parsing a legacy font size (`<font size>`): 1 to 7, or
/// relative to 3 with a sign, held to that range; the keyword of that size
/// (Blink's `HTMLFontElement::CssValueFromFontSizeNumber`).
fn legacy_font_size(value: &str) -> Option<&'static str> {
    let value = value.trim_start_matches(HTML_WHITESPACE);
    let (sign, rest) = match value.as_bytes().first()? {
        b'+' => (1, &value[1..]),
        b'-' => (-1, &value[1..]),
        _ => (0, value),
    };
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let number: i64 = rest[..end].parse().unwrap_or(i64::MAX);
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "number is of digits, not negative: 3 less up to 3 of it"
    )]
    let size = match sign {
        1 => number.saturating_add(3),
        -1 => 3 - number.min(3),
        _ => number,
    };
    const SIZES: [&str; 7] = [
        "x-small",
        "small",
        "medium",
        "large",
        "x-large",
        "xx-large",
        "xxx-large",
    ];
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::cast_sign_loss,
        reason = "clamped to 1 to 7"
    )]
    let index = size.clamp(1, 7) as usize - 1;
    Some(SIZES[index])
}

/// The list elements' presentational hints (HTML, "Lists"): `<ol start>`
/// and `reversed` reset the `list-item` counter (to one before the start,
/// or a reversed one from one after it, or from its items' count), `<li
/// value>` sets it, and `type` is the `list-style-type` (`<ol>`'s and
/// `<li>`'s numbering ones case-sensitive, `<ul>`'s and `<li>`'s bullets
/// not).
fn list_declarations(element: HintElement, source: &impl HintSource, out: &mut Vec<Declaration>) {
    use computed_style::{CounterChange, CounterReset, ListStyleType};
    let (ol, ul, li) = (
        element == HintElement::Ol,
        element == HintElement::Ul,
        element == HintElement::Li,
    );
    if ol {
        let start = source
            .attribute(HintAttribute::Start)
            .and_then(|value| parse_integer(&value));
        let reversed = source.attribute(HintAttribute::Reversed).is_some();
        let reset = match (reversed, start) {
            (true, start) => Some(CounterReset {
                name: "list-item".into(),
                value: start.map(|start| start.saturating_add(1)),
                reversed: true,
            }),
            (false, Some(start)) => Some(CounterReset {
                name: "list-item".into(),
                value: Some(start.saturating_sub(1)),
                reversed: false,
            }),
            (false, None) => None,
        };
        if let Some(reset) = reset {
            out.push(Declaration {
                id: LonghandId::CounterReset,
                value: Value::CounterReset([reset].into()),
            });
        }
    }
    if li
        && let Some(value) = source
            .attribute(HintAttribute::Value)
            .and_then(|value| parse_integer(&value))
    {
        out.push(Declaration {
            id: LonghandId::CounterSet,
            value: Value::CounterChanges(
                [CounterChange {
                    name: "list-item".into(),
                    value,
                }]
                .into(),
            ),
        });
    }
    if !(ol || ul || li) {
        return;
    }
    let Some(kind) = source.attribute(HintAttribute::Type) else {
        return;
    };
    let numbered = match kind.as_str() {
        "1" => Some(ListStyleType::Decimal),
        "a" => Some(ListStyleType::LowerAlpha),
        "A" => Some(ListStyleType::UpperAlpha),
        "i" => Some(ListStyleType::LowerRoman),
        "I" => Some(ListStyleType::UpperRoman),
        _ => None,
    };
    let bullet = match kind.to_ascii_lowercase().as_str() {
        "none" => Some(ListStyleType::None),
        "disc" => Some(ListStyleType::Disc),
        "circle" => Some(ListStyleType::Circle),
        "square" => Some(ListStyleType::Square),
        _ => None,
    };
    let style = if ol {
        numbered
    } else if ul {
        bullet
    } else {
        numbered.or(bullet)
    };
    if let Some(style) = style {
        out.push(Declaration {
            id: LonghandId::ListStyleType,
            value: Value::ListStyleType(Box::new(style)),
        });
    }
}

/// The table elements' presentational hints (HTML, "Tables"; Blink's
/// `CollectStyleForPresentationAttribute` of `HTMLTableElement`,
/// `HTMLTablePartElement`, `HTMLTableCellElement` and
/// `HTMLTableColElement`). A cell takes its table's `cellpadding` and
/// `border` too: the table's attribute changing styles its whole subtree
/// again, the cells with it (`for_descendants`).
fn table_declarations(element: HintElement, source: &impl HintSource, out: &mut Vec<Declaration>) {
    let attribute = |name| source.attribute(name);
    let size = |id, value: LengthPercentage| Declaration {
        id,
        value: Value::Size(SizeValue::LengthPercentage(value)),
    };
    // "Maps to the dimension property (ignoring zero)".
    let non_zero = |value: &LengthPercentage| {
        !matches!(value, LengthPercentage::Length(l) if *l == Length::px(0.0))
            && *value != LengthPercentage::Percent(0.0)
    };
    use HintElement as E;
    let table = element == E::Table;
    let cell = matches!(element, E::Td | E::Th);
    let row = element == E::Tr;
    let section = matches!(element, E::Thead | E::Tbody | E::Tfoot);
    if table {
        if let Some(width) = attribute(HintAttribute::Width)
            .and_then(|v| dimension(&v))
            .filter(non_zero)
        {
            out.push(size(LonghandId::Width, width));
        }
        if let Some(height) = attribute(HintAttribute::Height).and_then(|v| dimension(&v)) {
            out.push(size(LonghandId::Height, height));
        }
        if let Some(width) = table_border(source) {
            for id in BORDER_WIDTH {
                out.push(Declaration {
                    id,
                    value: Value::LineWidth(LineWidth::Length(Length::px(width as f32))),
                });
            }
            // Blink's `AdditionalPresentationAttributeStyle`; HTML's
            // `table[border]` rule, "only if border is not equivalent to
            // zero". With a `bordercolor`, solid (Chrome's).
            if width > 0 {
                let style = if has_border_color(source) {
                    computed_style::BorderStyle::Solid
                } else {
                    computed_style::BorderStyle::Outset
                };
                push_border_style(out, style);
            }
        }
        // `bordercolor`, which HTML doesn't map but Chrome does
        // (`HTMLTableElement`): the sections and rows inherit it (the UA
        // stylesheet's), and the cells take it (their hints).
        if let Some(color) = legacy_color(source, HintAttribute::Bordercolor) {
            push_color(out, &BORDER_COLOR, color);
        }
        background_declarations(source, out);
        // "Maps to the pixel length property": Chrome takes a dimension,
        // a fraction too, but no percentage.
        if let Some(LengthPercentage::Length(spacing)) =
            attribute(HintAttribute::Cellspacing).and_then(|v| dimension(&v))
        {
            for id in [
                LonghandId::WebkitBorderHorizontalSpacing,
                LonghandId::WebkitBorderVerticalSpacing,
            ] {
                out.push(Declaration {
                    id,
                    value: Value::Length(spacing.clone()),
                });
            }
        }
        if let Some(align) = attribute(HintAttribute::Align) {
            if align.eq_ignore_ascii_case("center") {
                for id in [LonghandId::MarginInlineStart, LonghandId::MarginInlineEnd] {
                    out.push(Declaration {
                        id,
                        value: Value::AutoOr(None),
                    });
                }
            } else {
                let float = match align.to_ascii_lowercase().as_str() {
                    "left" => Some(computed_style::Float::Left),
                    "right" => Some(computed_style::Float::Right),
                    _ => None,
                };
                if let Some(float) = float {
                    out.push(Declaration {
                        id: LonghandId::Float,
                        value: Value::Float(float),
                    });
                }
            }
        }
        return;
    }
    let column = matches!(element, E::Col | E::Colgroup);
    if !(cell || row || section || column) {
        return;
    }
    // The table parts' `bgcolor` and `background` (Blink's
    // `HTMLTablePartElement`, a column's too).
    background_declarations(source, out);
    if column {
        // `<col width>`, and `<colgroup width>`, which HTML doesn't map but
        // Chrome does (`HTMLTableColElement`; WPT's tables expect it).
        if let Some(width) = attribute(HintAttribute::Width).and_then(|v| dimension(&v)) {
            out.push(size(LonghandId::Width, width));
        }
        return;
    }
    // `valign` and `align` parsed as the property's CSS (Blink's
    // `HTMLTablePartElement`; HTML's keywords are CSS's), and `align`'s
    // `middle` and `absmiddle` centered. Chrome's `center`, `left` and
    // `right` are `-webkit-center` and its kin, which align block children
    // too: machopo has the plain keywords only.
    if let Some(valign) = attribute(HintAttribute::Valign) {
        out.extend(property_declarations("vertical-align", &valign));
    }
    if let Some(align) = attribute(HintAttribute::Align) {
        if align.eq_ignore_ascii_case("middle") || align.eq_ignore_ascii_case("absmiddle") {
            out.push(Declaration {
                id: LonghandId::TextAlign,
                value: Value::TextAlign(computed_style::TextAlign::Center),
            });
        } else {
            out.extend(property_declarations("text-align", &align));
        }
    }
    if row && let Some(height) = attribute(HintAttribute::Height).and_then(|v| dimension(&v)) {
        out.push(size(LonghandId::Height, height));
    }
    if !cell {
        return;
    }
    if attribute(HintAttribute::Nowrap).is_some() {
        out.push(Declaration {
            id: LonghandId::WhiteSpaceCollapse,
            value: Value::WhiteSpaceCollapse(computed_style::WhiteSpaceCollapse::Collapse),
        });
        out.push(Declaration {
            id: LonghandId::TextWrapMode,
            value: Value::TextWrapMode(computed_style::TextWrapMode::Nowrap),
        });
    }
    for (name, id) in [
        (HintAttribute::Width, LonghandId::Width),
        (HintAttribute::Height, LonghandId::Height),
    ] {
        if let Some(value) = attribute(name).and_then(|v| dimension(&v)).filter(non_zero) {
            out.push(size(id, value));
        }
    }
    let Some(table) = source.cell_table() else {
        return;
    };
    // The table's `border`: each cell's is `1px inset` in its own color, or
    // solid in the table's `bordercolor` (Blink's
    // `HTMLTableElement::CreateSharedCellStyle`). Not the table's
    // `border-color` from CSS, which Chrome 152's cells inherit (a bug,
    // crbug.com/40745409; WPT's `table-border-color-not-inherited`).
    if table_border(&table).is_some_and(|width| width > 0) {
        for id in BORDER_WIDTH {
            out.push(Declaration {
                id,
                value: Value::LineWidth(LineWidth::Length(Length::px(1.0))),
            });
        }
        let style = if has_border_color(&table) {
            computed_style::BorderStyle::Solid
        } else {
            computed_style::BorderStyle::Inset
        };
        push_border_style(out, style);
        if let Some(color) = legacy_color(&table, HintAttribute::Bordercolor) {
            push_color(out, &BORDER_COLOR, color);
        }
    }
    // "Maps to the pixel length property": a non-negative integer.
    if let Some(padding) = table
        .attribute(HintAttribute::Cellpadding)
        .and_then(|value| parse_integer(&value))
        .filter(|padding| *padding >= 0)
    {
        for id in [
            LonghandId::PaddingTop,
            LonghandId::PaddingRight,
            LonghandId::PaddingBottom,
            LonghandId::PaddingLeft,
        ] {
            out.push(Declaration {
                id,
                value: Value::LengthPercentage(LengthPercentage::Length(Length::px(
                    padding as f32,
                ))),
            });
        }
    }
}

/// Whether a `<table>` has a `bordercolor` (Blink's `border_color_attr_`):
/// its border and its cells' are solid. A value that isn't a color counts.
fn has_border_color(table: &impl HintSource) -> bool {
    table
        .attribute(HintAttribute::Bordercolor)
        .is_some_and(|value| !value.is_empty())
}

/// An attribute's legacy color (`bgcolor`), if it has one (HTML's rules for
/// parsing a legacy colour value; Blink's `AddHTMLColorToStyle`).
fn legacy_color(element: &impl HintSource, name: HintAttribute) -> Option<gfx::Color> {
    element
        .attribute(name)
        .and_then(|value| css::values::parse_legacy_color(&value))
}

fn push_color(out: &mut Vec<Declaration>, ids: &[LonghandId], color: gfx::Color) {
    for &id in ids {
        out.push(Declaration {
            id,
            value: Value::Color(css::values::SpecifiedColor::Rgba(color)),
        });
    }
}

/// `bgcolor` and `background`: the background's color and image (Blink's
/// `HTMLBodyElement`, `HTMLTableElement` and `HTMLTablePartElement`). The
/// image's URL is resolved with the rest (`declarations`).
fn background_declarations(element: &impl HintSource, out: &mut Vec<Declaration>) {
    if let Some(color) = legacy_color(element, HintAttribute::Bgcolor) {
        push_color(out, &[LonghandId::BackgroundColor], color);
    }
    let image = element
        .attribute(HintAttribute::Background)
        .map(|value| value.trim_matches(HTML_WHITESPACE).to_owned())
        .filter(|value| !value.is_empty());
    if let Some(url) = image {
        let mut css = String::from("url(");
        cssparser::serialize_string(&url, &mut css).expect("writing to a String");
        css.push(')');
        out.extend(property_declarations("background-image", &css));
    }
}

/// HTML's ASCII whitespace.
const HTML_WHITESPACE: [char; 5] = [' ', '\t', '\n', '\x0c', '\r'];

const BORDER_COLOR: [LonghandId; 4] = [
    LonghandId::BorderTopColor,
    LonghandId::BorderRightColor,
    LonghandId::BorderBottomColor,
    LonghandId::BorderLeftColor,
];

const BORDER_WIDTH: [LonghandId; 4] = [
    LonghandId::BorderTopWidth,
    LonghandId::BorderRightWidth,
    LonghandId::BorderBottomWidth,
    LonghandId::BorderLeftWidth,
];

fn push_border_style(out: &mut Vec<Declaration>, style: computed_style::BorderStyle) {
    for id in [
        LonghandId::BorderTopStyle,
        LonghandId::BorderRightStyle,
        LonghandId::BorderBottomStyle,
        LonghandId::BorderLeftStyle,
    ] {
        out.push(Declaration {
            id,
            value: Value::BorderStyle(style),
        });
    }
}

/// A `<table>`'s `border` in px, `None` without one: a non-negative
/// integer, 1 if it isn't one (HTML; Blink's `ParseBorderWidthAttribute`).
fn table_border(table: &impl HintSource) -> Option<u32> {
    let value = table.attribute(HintAttribute::Border)?;
    Some(
        parse_integer(&value)
            .and_then(|width| u32::try_from(width).ok())
            .unwrap_or(1),
    )
}

/// `value` parsed as property `name`'s CSS, as declarations: none if it
/// doesn't parse.
fn property_declarations(name: &str, value: &str) -> Vec<Declaration> {
    let mut input = ParserInput::new(value);
    let mut parser = Parser::new(&mut input);
    parse_declaration(name, &mut parser)
        .map(|(_, declarations)| {
            declarations
                .into_iter()
                .map(|(declaration, _)| declaration)
                .collect()
        })
        .unwrap_or_default()
}

/// HTML's "rules for parsing integers": white space, a sign, then the
/// digits up to the first that isn't one (`10xyz` is 10), held to what an
/// `i32` holds.
#[expect(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "n is at most 2^31 before each digit, so n * 10 + 9 and -n fit an i64; \
              clamped to an i32's range before the cast"
)]
fn parse_integer(value: &str) -> Option<i32> {
    let value = value.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let (negative, rest) = match value.as_bytes().first() {
        Some(b'-') => (true, &value[1..]),
        Some(b'+') => (false, &value[1..]),
        _ => (false, value),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit);
    let mut any = false;
    let mut n: i64 = 0;
    for digit in digits {
        any = true;
        n = (n * 10 + i64::from(digit - b'0')).min(i64::from(i32::MAX) + 1);
    }
    if !any {
        return None;
    }
    let n = if negative { -n } else { n };
    Some(n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

/// The properties whose presentation attributes every SVG element has,
/// named as the property (SVG 2's list, and Chrome's), those machopo doesn't
/// support left out by the parse. `transform` and the geometry
/// properties are on some elements only ([`svg_declarations`]).
const SVG_PRESENTATION_ATTRIBUTES: [&str; 61] = [
    "alignment-baseline",
    "baseline-shift",
    "clip-path",
    "clip-rule",
    "color",
    "color-interpolation",
    "color-interpolation-filters",
    "color-rendering",
    "cursor",
    "direction",
    "display",
    "dominant-baseline",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-size-adjust",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "glyph-orientation-horizontal",
    "glyph-orientation-vertical",
    "image-rendering",
    "letter-spacing",
    "lighting-color",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "mask-type",
    "opacity",
    "overflow",
    "paint-order",
    "pointer-events",
    "shape-rendering",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
    "text-decoration",
    "text-overflow",
    "text-rendering",
    "transform-origin",
    "unicode-bidi",
    "vector-effect",
    "visibility",
    "white-space",
    "word-spacing",
    "writing-mode",
];

/// What an SVG element's attribute in no namespace gives as a
/// presentation attribute ([`svg_hint`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgHint {
    /// A `<path>`'s `d`.
    D,
    /// Its transform (`transform`, a gradient's `gradientTransform`, a
    /// pattern's `patternTransform`).
    Transform,
    /// Its `lang`, which is `-webkit-locale`.
    Language,
    /// The property of its name.
    Property,
}

/// Whether SVG element `local`'s attribute `attribute` (in no namespace)
/// is one of its presentation attributes, and of what. The style engine
/// asks this, then parses it ([`svg_hint_declarations`]).
pub fn svg_hint(local: &str, attribute: &str) -> Option<SvgHint> {
    match attribute {
        "d" => (local == "path").then_some(SvgHint::D),
        // The elements that take a transform (SVG 2's `SVGGraphicsElement`s
        // and `<clipPath>`; Chrome's, without `<textPath>` and `<tspan>`), by
        // the attribute's name on each.
        "transform" => matches!(
            local,
            "a" | "circle"
                | "clipPath"
                | "defs"
                | "ellipse"
                | "foreignObject"
                | "g"
                | "image"
                | "line"
                | "path"
                | "polygon"
                | "polyline"
                | "rect"
                | "svg"
                | "switch"
                | "symbol"
                | "text"
                | "use"
        )
        .then_some(SvgHint::Transform),
        "gradientTransform" => {
            matches!(local, "linearGradient" | "radialGradient").then_some(SvgHint::Transform)
        }
        "patternTransform" => (local == "pattern").then_some(SvgHint::Transform),
        "lang" => Some(SvgHint::Language),
        // The animation elements' `fill` is theirs, not the property.
        "fill" => (!matches!(
            local,
            "animate" | "animateMotion" | "animateTransform" | "set"
        ))
        .then_some(SvgHint::Property),
        // Where each geometry property's attribute is one, as in Chrome
        // (SVG 2 lists the same, but for `<mask>`'s).
        "cx" | "cy" => matches!(local, "circle" | "ellipse").then_some(SvgHint::Property),
        "r" => (local == "circle").then_some(SvgHint::Property),
        "rx" | "ry" => matches!(local, "ellipse" | "rect").then_some(SvgHint::Property),
        "x" | "y" => matches!(
            local,
            "foreignObject" | "image" | "mask" | "rect" | "svg" | "symbol" | "use"
        )
        .then_some(SvgHint::Property),
        "width" | "height" => matches!(
            local,
            "foreignObject" | "image" | "mask" | "rect" | "svg" | "symbol"
        )
        .then_some(SvgHint::Property),
        "alignment-baseline"
        | "baseline-shift"
        | "clip-path"
        | "clip-rule"
        | "color"
        | "color-interpolation"
        | "color-interpolation-filters"
        | "color-rendering"
        | "cursor"
        | "direction"
        | "display"
        | "dominant-baseline"
        | "fill-opacity"
        | "fill-rule"
        | "filter"
        | "flood-color"
        | "flood-opacity"
        | "font-family"
        | "font-size"
        | "font-size-adjust"
        | "font-stretch"
        | "font-style"
        | "font-variant"
        | "font-weight"
        | "glyph-orientation-horizontal"
        | "glyph-orientation-vertical"
        | "image-rendering"
        | "letter-spacing"
        | "lighting-color"
        | "marker-end"
        | "marker-mid"
        | "marker-start"
        | "mask"
        | "mask-type"
        | "opacity"
        | "overflow"
        | "paint-order"
        | "pointer-events"
        | "shape-rendering"
        | "stop-color"
        | "stop-opacity"
        | "stroke"
        | "stroke-dasharray"
        | "stroke-dashoffset"
        | "stroke-linecap"
        | "stroke-linejoin"
        | "stroke-miterlimit"
        | "stroke-opacity"
        | "stroke-width"
        | "text-anchor"
        | "text-decoration"
        | "text-overflow"
        | "text-rendering"
        | "transform-origin"
        | "unicode-bidi"
        | "vector-effect"
        | "visibility"
        | "white-space"
        | "word-spacing"
        | "writing-mode" => Some(SvgHint::Property),
        _ => None,
    }
}

/// The names of the attributes any SVG element's presentation attributes
/// may be (`svg_hint`'s): what the DOM notes changes of.
pub fn svg_hint_attribute_names() -> impl Iterator<Item = &'static str> {
    SVG_PRESENTATION_ATTRIBUTES.into_iter().chain([
        "cx",
        "cy",
        "r",
        "rx",
        "ry",
        "x",
        "y",
        "width",
        "height",
        "d",
        "transform",
        "gradientTransform",
        "patternTransform",
        "lang",
    ])
}

/// Attribute `attribute` with `value` as the presentation attribute
/// `hint` says it is: a value is parsed as the property's in CSS, but a
/// plain number is a length in user units (Blink's `kSVGAttributeMode`);
/// one that doesn't parse gives none.
pub fn svg_hint_declarations(hint: SvgHint, attribute: &str, value: &str) -> Vec<Declaration> {
    match hint {
        SvgHint::D => parse_d_attribute(value)
            .map(|segments| Declaration {
                id: LonghandId::D,
                value: Value::AbsolutePath(segments),
            })
            .into_iter()
            .collect(),
        SvgHint::Transform => parse_transform_attribute(value)
            .map(|functions| Declaration {
                id: LonghandId::Transform,
                value: Value::Transform(functions),
            })
            .into_iter()
            .collect(),
        SvgHint::Language => vec![language_declaration(value)],
        SvgHint::Property => svg_attribute_declarations(attribute, value),
    }
}

/// An element's `lang` as the language its text is in (Blink's
/// `Element::MapLanguageAttributeToLocale`): empty, no one says.
pub fn language_declaration(lang: &str) -> Declaration {
    Declaration {
        id: LonghandId::WebkitLocale,
        value: Value::WebkitLocale((!lang.is_empty()).then(|| lang.into())),
    }
}

#[inline]
fn trim_css_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if !matches!(first, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r') {
            break;
        }
        bytes = rest;
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if !matches!(last, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r') {
            break;
        }
        bytes = rest;
    }
    bytes
}

/// Parses an ASCII CSS `<number>` (CSS Syntax 3 §4.3.3, optional sign,
/// integer/fraction with no trailing dot, optional exponent) as `f64` without
/// opening `cssparser`. Returns `None` on anything invalid, non-finite, or
/// outside plain `<number>` syntax so callers fall back to `cssparser`.
fn parse_ascii_css_number_f64(bytes: &[u8]) -> Option<f64> {
    if bytes.is_empty() {
        return None;
    }
    let mut i = usize::from(matches!(bytes[0], b'+' | b'-'));
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i = i.saturating_add(1);
    }
    let has_int = i > int_start;
    let mut has_frac = false;
    if i < bytes.len() && bytes[i] == b'.' {
        i = i.saturating_add(1);
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i = i.saturating_add(1);
        }
        has_frac = i > frac_start;
        // CSS rejects a trailing dot with no fractional digits (`1.`).
        if !has_frac {
            return None;
        }
    }
    if !has_int && !has_frac {
        return None;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i = i.saturating_add(1);
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i = i.saturating_add(1);
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i = i.saturating_add(1);
        }
        if i == exp_start {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let value = text.parse::<f64>().ok()?;
    base::numerics::f32_from_f64(value)
        .is_finite()
        .then_some(value)
}

fn parse_ascii_css_number(bytes: &[u8]) -> Option<f32> {
    parse_ascii_css_number_f64(bytes).map(base::numerics::f32_from_f64)
}

/// Parses a plain ASCII `<number>`, `<number>px`, or `<number>%` SVG length.
/// `plain_as_px`: `true` for CSS properties that don't accept unitless numbers
/// (`width`, `height`, `font-size`), where SVG presentation attributes map
/// plain numbers to `px`; `false` for SVG length properties that keep
/// `LengthUnit::Number`.
fn parse_ascii_svg_length_percentage(
    bytes: &[u8],
    negative: bool,
    plain_as_px: bool,
) -> Option<LengthPercentage> {
    if let Some(num) = bytes.strip_suffix(b"%") {
        let value = parse_ascii_css_number_f64(num)?;
        // Match `cssparser`'s `Token::Percentage { unit_value }` + `* 100.0`.
        let unit_value = base::numerics::f32_from_f64(value / 100.0);
        let percent = unit_value * 100.0;
        if !negative && percent < 0.0 {
            return None;
        }
        return Some(LengthPercentage::Percent(percent));
    }
    if bytes.len() >= 2 && bytes[bytes.len().saturating_sub(2)..].eq_ignore_ascii_case(b"px") {
        let value = parse_ascii_css_number(&bytes[..bytes.len().saturating_sub(2)])?;
        if !negative && value < 0.0 {
            return None;
        }
        return Some(LengthPercentage::Length(Length::px(value)));
    }
    let value = parse_ascii_css_number(bytes)?;
    if !negative && value < 0.0 {
        return None;
    }
    let unit = if plain_as_px {
        LengthUnit::Px
    } else {
        LengthUnit::Number
    };
    Some(LengthPercentage::Length(Length::Dimension { value, unit }))
}

fn parse_ascii_font_size(bytes: &[u8]) -> Option<FontSizeValue> {
    if bytes.len() >= 3 && bytes[bytes.len().saturating_sub(3)..].eq_ignore_ascii_case(b"rem") {
        let value = parse_ascii_css_number(&bytes[..bytes.len().saturating_sub(3)])?;
        if value < 0.0 {
            return None;
        }
        return Some(FontSizeValue::LengthPercentage(LengthPercentage::Length(
            Length::Dimension {
                value,
                unit: LengthUnit::Rem,
            },
        )));
    }
    if bytes.len() >= 2 && bytes[bytes.len().saturating_sub(2)..].eq_ignore_ascii_case(b"em") {
        let value = parse_ascii_css_number(&bytes[..bytes.len().saturating_sub(2)])?;
        if value < 0.0 {
            return None;
        }
        return Some(FontSizeValue::LengthPercentage(LengthPercentage::Length(
            Length::Dimension {
                value,
                unit: LengthUnit::Em,
            },
        )));
    }
    parse_ascii_svg_length_percentage(bytes, false, true).map(FontSizeValue::LengthPercentage)
}

fn parse_ascii_alpha(bytes: &[u8]) -> Option<f32> {
    if let Some(num) = bytes.strip_suffix(b"%") {
        let percent = parse_ascii_css_number_f64(num)?;
        // Match `cssparser`'s `Token::Percentage::unit_value` (`(value / 100.0) as f32`).
        return Some(base::numerics::f32_from_f64(percent / 100.0));
    }
    parse_ascii_css_number(bytes)
}

fn parse_ascii_svg_paint(bytes: &[u8], text: &str) -> Option<SpecifiedPaint> {
    if bytes.eq_ignore_ascii_case(b"none") {
        return Some(SpecifiedPaint::None);
    }
    parse_simple_color(text).map(SpecifiedPaint::Color)
}

/// Fast, allocation-free ASCII parser for common SVG presentation attributes
/// (Blink's `CSSParserFastPaths` for SVG attributes): avoids opening
/// `cssparser` and eliminates the double-parse + `format!`/`Vec`/`join` path
/// for unitless lengths (`width`, `height`, `font-size`). Returns `None` for
/// complex/unsupported syntax so callers fall back to `cssparser` (and the
/// per-attribute cache).
pub fn try_fast_svg_property(name: &str, value: &str) -> Option<Declaration> {
    let bytes = trim_css_whitespace(value.as_bytes());
    if bytes.is_empty() {
        return None;
    }
    let declaration = match name {
        "x" => Declaration {
            id: LonghandId::X,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, true, false)?),
        },
        "y" => Declaration {
            id: LonghandId::Y,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, true, false)?),
        },
        "cx" => Declaration {
            id: LonghandId::Cx,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, true, false)?),
        },
        "cy" => Declaration {
            id: LonghandId::Cy,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, true, false)?),
        },
        "r" => Declaration {
            id: LonghandId::R,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, false, false)?),
        },
        "stroke-width" => Declaration {
            id: LonghandId::StrokeWidth,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, false, false)?),
        },
        "stroke-dashoffset" => Declaration {
            id: LonghandId::StrokeDashoffset,
            value: Value::LengthPercentage(parse_ascii_svg_length_percentage(bytes, true, false)?),
        },
        "rx" => Declaration {
            id: LonghandId::Rx,
            value: Value::AutoOr(if bytes.eq_ignore_ascii_case(b"auto") {
                None
            } else {
                Some(parse_ascii_svg_length_percentage(bytes, false, false)?)
            }),
        },
        "ry" => Declaration {
            id: LonghandId::Ry,
            value: Value::AutoOr(if bytes.eq_ignore_ascii_case(b"auto") {
                None
            } else {
                Some(parse_ascii_svg_length_percentage(bytes, false, false)?)
            }),
        },
        "width" => Declaration {
            id: LonghandId::Width,
            value: Value::Size(if bytes.eq_ignore_ascii_case(b"auto") {
                SizeValue::Auto
            } else {
                SizeValue::LengthPercentage(parse_ascii_svg_length_percentage(bytes, false, true)?)
            }),
        },
        "height" => Declaration {
            id: LonghandId::Height,
            value: Value::Size(if bytes.eq_ignore_ascii_case(b"auto") {
                SizeValue::Auto
            } else {
                SizeValue::LengthPercentage(parse_ascii_svg_length_percentage(bytes, false, true)?)
            }),
        },
        "font-size" => Declaration {
            id: LonghandId::FontSize,
            value: Value::FontSize(parse_ascii_font_size(bytes)?),
        },
        "opacity" => Declaration {
            id: LonghandId::Opacity,
            value: Value::Opacity(parse_ascii_alpha(bytes)?),
        },
        "fill-opacity" => Declaration {
            id: LonghandId::FillOpacity,
            value: Value::Opacity(parse_ascii_alpha(bytes)?),
        },
        "stroke-opacity" => Declaration {
            id: LonghandId::StrokeOpacity,
            value: Value::Opacity(parse_ascii_alpha(bytes)?),
        },
        "stop-opacity" => Declaration {
            id: LonghandId::StopOpacity,
            value: Value::Opacity(parse_ascii_alpha(bytes)?),
        },
        "stroke-miterlimit" => {
            let v = parse_ascii_css_number(bytes)?;
            if v < 0.0 {
                return None;
            }
            Declaration {
                id: LonghandId::StrokeMiterlimit,
                value: Value::Number(v),
            }
        }
        "fill" => Declaration {
            id: LonghandId::Fill,
            value: Value::Paint(parse_ascii_svg_paint(bytes, value)?),
        },
        "stroke" => Declaration {
            id: LonghandId::Stroke,
            value: Value::Paint(parse_ascii_svg_paint(bytes, value)?),
        },
        "stop-color" => Declaration {
            id: LonghandId::StopColor,
            value: Value::Color(parse_simple_color(value)?),
        },
        "color" => Declaration {
            id: LonghandId::Color,
            value: Value::Color(parse_simple_color(value)?),
        },
        "text-anchor" => {
            let anchor = if bytes.eq_ignore_ascii_case(b"start") {
                computed_style::TextAnchor::Start
            } else if bytes.eq_ignore_ascii_case(b"middle") {
                computed_style::TextAnchor::Middle
            } else if bytes.eq_ignore_ascii_case(b"end") {
                computed_style::TextAnchor::End
            } else {
                return None;
            };
            Declaration {
                id: LonghandId::TextAnchor,
                value: Value::TextAnchor(anchor),
            }
        }
        "fill-rule" | "clip-rule" => {
            let rule = if bytes.eq_ignore_ascii_case(b"nonzero") {
                gfx::FillRule::NonZero
            } else if bytes.eq_ignore_ascii_case(b"evenodd") {
                gfx::FillRule::EvenOdd
            } else {
                return None;
            };
            Declaration {
                id: if name == "fill-rule" {
                    LonghandId::FillRule
                } else {
                    LonghandId::ClipRule
                },
                value: Value::FillRule(rule),
            }
        }
        "stroke-linecap" => {
            let cap = if bytes.eq_ignore_ascii_case(b"butt") {
                computed_style::StrokeLinecap::Butt
            } else if bytes.eq_ignore_ascii_case(b"round") {
                computed_style::StrokeLinecap::Round
            } else if bytes.eq_ignore_ascii_case(b"square") {
                computed_style::StrokeLinecap::Square
            } else {
                return None;
            };
            Declaration {
                id: LonghandId::StrokeLinecap,
                value: Value::StrokeLinecap(cap),
            }
        }
        "stroke-linejoin" => {
            let join = if bytes.eq_ignore_ascii_case(b"miter") {
                computed_style::StrokeLinejoin::Miter
            } else if bytes.eq_ignore_ascii_case(b"round") {
                computed_style::StrokeLinejoin::Round
            } else if bytes.eq_ignore_ascii_case(b"bevel") {
                computed_style::StrokeLinejoin::Bevel
            } else {
                return None;
            };
            Declaration {
                id: LonghandId::StrokeLinejoin,
                value: Value::StrokeLinejoin(join),
            }
        }
        "display" => {
            let display = if bytes.eq_ignore_ascii_case(b"none") {
                computed_style::Display::None
            } else if bytes.eq_ignore_ascii_case(b"inline") {
                computed_style::Display::Inline
            } else if bytes.eq_ignore_ascii_case(b"block") {
                computed_style::Display::Block
            } else {
                return None;
            };
            Declaration {
                id: LonghandId::Display,
                value: Value::Display(display),
            }
        }
        "visibility" => {
            let vis = if bytes.eq_ignore_ascii_case(b"visible") {
                computed_style::Visibility::Visible
            } else if bytes.eq_ignore_ascii_case(b"hidden") {
                computed_style::Visibility::Hidden
            } else if bytes.eq_ignore_ascii_case(b"collapse") {
                computed_style::Visibility::Collapse
            } else {
                return None;
            };
            Declaration {
                id: LonghandId::Visibility,
                value: Value::Visibility(vis),
            }
        }
        "pointer-events" => {
            use computed_style::PointerEvents::*;
            let pe = if bytes.eq_ignore_ascii_case(b"none") {
                None
            } else if bytes.eq_ignore_ascii_case(b"auto") {
                Auto
            } else if bytes.eq_ignore_ascii_case(b"all") {
                All
            } else if bytes.eq_ignore_ascii_case(b"visiblepainted") {
                VisiblePainted
            } else if bytes.eq_ignore_ascii_case(b"visiblefill") {
                VisibleFill
            } else if bytes.eq_ignore_ascii_case(b"visiblestroke") {
                VisibleStroke
            } else if bytes.eq_ignore_ascii_case(b"visible") {
                Visible
            } else if bytes.eq_ignore_ascii_case(b"painted") {
                Painted
            } else if bytes.eq_ignore_ascii_case(b"fill") {
                Fill
            } else if bytes.eq_ignore_ascii_case(b"stroke") {
                Stroke
            } else if bytes.eq_ignore_ascii_case(b"bounding-box") {
                BoundingBox
            } else {
                return Option::None;
            };
            Declaration {
                id: LonghandId::PointerEvents,
                value: Value::PointerEvents(pe),
            }
        }
        _ => return None,
    };
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        vec![declaration.clone()],
        svg_attribute_declarations_slow(name, value),
        "fast SVG parser diverged from cssparser for {name}={value:?}"
    );
    Some(declaration)
}

/// Attribute `name`'s value parsed as the property of that name's, each
/// plain number taken as px where the property's CSS has no numbers
/// (`transform-origin="75 center"`).
fn svg_attribute_declarations(name: &str, value: &str) -> Vec<Declaration> {
    if let Some(declaration) = try_fast_svg_property(name, value) {
        return vec![declaration];
    }
    svg_attribute_declarations_slow(name, value)
}

fn svg_attribute_declarations_slow(name: &str, value: &str) -> Vec<Declaration> {
    let parse = |value: &str| {
        let mut input = ParserInput::new(value);
        let mut parser = Parser::new(&mut input);
        parse_declaration(name, &mut parser)
            .ok()
            .map(|(_, declarations)| {
                declarations
                    .into_iter()
                    .map(|(declaration, _)| declaration)
                    .collect::<Vec<_>>()
            })
    };
    if let Some(declarations) = parse(value) {
        return declarations;
    }
    let mut numbers = false;
    let in_px: Vec<String> = value
        .split_ascii_whitespace()
        .map(|word| {
            if word.parse::<f32>().is_ok() {
                numbers = true;
                format!("{word}px")
            } else {
                word.to_owned()
            }
        })
        .collect();
    if numbers {
        return parse(&in_px.join(" ")).unwrap_or_default();
    }
    Vec::new()
}

/// HTML's "rules for parsing dimension values": leading white space, then
/// digits with an optional fraction, then optionally `%`; whatever follows
/// is ignored. `None` if there are no digits.
fn dimension_parts(value: &str) -> Option<(f32, bool)> {
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let (number, rest) = value.split_at(digits);
    // "1." is 1, ".5" is nothing: the number starts with a digit.
    if !number.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let number = number.split('.').take(2).collect::<Vec<_>>();
    let number: f32 = match number.as_slice() {
        [whole] => whole.parse().ok()?,
        [whole, ""] => whole.parse().ok()?,
        [whole, fraction] => format!("{whole}.{fraction}").parse().ok()?,
        _ => return None,
    };
    number
        .is_finite()
        .then_some((number, rest.starts_with('%')))
}

fn dimension(value: &str) -> Option<LengthPercentage> {
    let (number, is_percent) = dimension_parts(value)?;
    Some(if is_percent {
        LengthPercentage::Percent(number)
    } else {
        LengthPercentage::Length(Length::px(number))
    })
}

/// HTML "rules for parsing non-negative integers", used by `<canvas>`'s
/// `width` / `height` `aspect-ratio` presentational hint.
fn html_non_negative_integer(value: &str) -> Option<f32> {
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let value = value.strip_prefix('+').unwrap_or(value);
    let digits_len = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let digits = value.get(..digits_len)?;
    if digits.is_empty() {
        return None;
    }
    let parsed: u32 = digits.parse().ok()?;
    (parsed <= i32::MAX as u32).then_some(parsed as f32)
}

#[cfg(test)]
mod tests {
    use css::values::{Length, LengthPercentage};

    use super::{
        PresentationAttributeCache, SVG_PRESENTATION_ATTRIBUTES, SvgHint, dimension, svg_hint,
        svg_hint_declarations,
    };

    #[test]
    fn dimension_values() {
        let px = |v| Some(LengthPercentage::Length(Length::px(v)));
        assert_eq!(dimension("40"), px(40.0));
        assert_eq!(dimension("  12.5px"), px(12.5));
        assert_eq!(dimension("7."), px(7.0));
        assert_eq!(dimension("50%"), Some(LengthPercentage::Percent(50.0)));
        assert_eq!(dimension("3.2.1"), px(3.2));
        assert_eq!(dimension(".5"), None);
        assert_eq!(dimension("auto"), None);
        assert_eq!(dimension(""), None);
    }

    #[test]
    fn svg_hint_dispatch_covers_all_presentation_and_element_specific_attributes() {
        for &attr in &SVG_PRESENTATION_ATTRIBUTES {
            assert_eq!(
                svg_hint("rect", attr),
                Some(SvgHint::Property),
                "missing presentation attribute {attr}"
            );
        }
        assert_eq!(svg_hint("animate", "fill"), None);
        assert_eq!(svg_hint("animate", "stroke"), Some(SvgHint::Property));
        assert_eq!(svg_hint("path", "d"), Some(SvgHint::D));
        assert_eq!(svg_hint("rect", "d"), None);
        assert_eq!(svg_hint("g", "transform"), Some(SvgHint::Transform));
        assert_eq!(
            svg_hint("linearGradient", "gradientTransform"),
            Some(SvgHint::Transform)
        );
        assert_eq!(svg_hint("linearGradient", "transform"), None);
        assert_eq!(
            svg_hint("pattern", "patternTransform"),
            Some(SvgHint::Transform)
        );
        assert_eq!(svg_hint("circle", "r"), Some(SvgHint::Property));
        assert_eq!(svg_hint("rect", "r"), None);
        assert_eq!(svg_hint("rect", "x1"), None);
        assert_eq!(svg_hint("rect", "class"), None);

        let mut cache = PresentationAttributeCache::default();
        let mut parses = 0;
        let mut out = Vec::new();
        for _ in 0..2 {
            cache.extend_declarations(
                &"fill",
                "red",
                || {
                    parses += 1;
                    svg_hint_declarations(SvgHint::Property, "fill", "red")
                },
                &mut out,
            );
        }
        assert_eq!(parses, 1);
        assert_eq!(out.len(), 2);
        assert_eq!(cache.len_for_testing(), 1);
    }

    #[test]
    fn fast_svg_property_matches_cssparser_and_declines_complex_or_invalid() {
        use super::{svg_attribute_declarations_slow, try_fast_svg_property};
        let fast_cases = [
            ("x", "0"),
            ("x", "-0"),
            ("x", "12.5"),
            ("x", " -12.5 "),
            ("x", ".5"),
            ("x", "+.25"),
            ("x", "1.23e-16"),
            ("x", "123.45678901234567"),
            ("x", "10px"),
            ("x", "10PX"),
            ("x", "50%"),
            ("y", "-3.5%"),
            ("cx", "42"),
            ("cy", "42.25px"),
            ("r", "0"),
            ("r", "3.5"),
            ("r", "50%"),
            ("rx", "auto"),
            ("rx", "AUTO"),
            ("rx", "4"),
            ("ry", "4px"),
            ("width", "auto"),
            ("width", "0"),
            ("width", "12.5"),
            ("width", "100%"),
            ("width", "80px"),
            ("height", "200"),
            ("stroke-width", "1.5"),
            ("stroke-width", "2px"),
            ("stroke-dashoffset", "-4"),
            ("font-size", "10"),
            ("font-size", "12.5px"),
            ("font-size", "0.8em"),
            ("font-size", "1.2rem"),
            ("font-size", "120%"),
            ("opacity", "0.5"),
            ("opacity", "50%"),
            ("opacity", "33%"),
            ("opacity", "7%"),
            ("fill-opacity", "0"),
            ("stroke-opacity", "1"),
            ("stop-opacity", "0.25"),
            ("stroke-miterlimit", "4"),
            ("fill", "none"),
            ("fill", "NONE"),
            ("fill", "currentColor"),
            ("fill", "steelblue"),
            ("fill", "#1f77b4"),
            ("fill", "rgb(31, 119, 180)"),
            ("stroke", "none"),
            ("stroke", "currentColor"),
            ("stop-color", "#fff"),
            ("color", "red"),
            ("text-anchor", "start"),
            ("text-anchor", "MIDDLE"),
            ("text-anchor", "end"),
            ("fill-rule", "evenodd"),
            ("clip-rule", "nonzero"),
            ("stroke-linecap", "round"),
            ("stroke-linejoin", "bevel"),
            ("display", "none"),
            ("display", "inline"),
            ("display", "block"),
            ("visibility", "hidden"),
            ("visibility", "collapse"),
            ("pointer-events", "none"),
            ("pointer-events", "bounding-box"),
            ("pointer-events", "visiblePainted"),
        ];
        for (name, value) in fast_cases {
            let decl = try_fast_svg_property(name, value)
                .unwrap_or_else(|| panic!("expected fast path for {name}={value:?}"));
            assert_eq!(
                vec![decl],
                svg_attribute_declarations_slow(name, value),
                "fast path diverged for {name}={value:?}"
            );
        }

        let fallback_cases = [
            ("width", "-5"),
            ("height", "-1px"),
            ("r", "-2"),
            ("rx", "-1"),
            ("stroke-width", "-1"),
            ("font-size", "-10"),
            ("font-size", "-1em"),
            ("font-size", "-1rem"),
            ("font-size", "large"),
            ("stroke-miterlimit", "-1"),
            ("x", ""),
            ("x", "   "),
            ("x", "1."),
            ("x", "1e"),
            ("x", "1e+"),
            ("x", "inf"),
            ("x", "NaN"),
            ("x", "1e50"),
            ("x", "10 px"),
            ("x", "10em"),
            ("x", "calc(10px + 5px)"),
            ("x", "var(--x)"),
            ("x", "inherit"),
            ("width", "10px /* comment */"),
            ("fill", "url(#grad)"),
            ("fill", "inherit"),
            ("display", "flex"),
            ("stroke-dasharray", "4 2"),
            ("font-family", "sans-serif"),
        ];
        for (name, value) in fallback_cases {
            assert_eq!(
                try_fast_svg_property(name, value),
                None,
                "expected fallback for {name}={value:?}"
            );
        }

        // Single-pass `<path d>` produces `Value::AbsolutePath` with all segments absolute.
        let d = svg_hint_declarations(SvgHint::D, "d", "m 10 20 l 5 -5 h 3 v 4 z");
        assert_eq!(d.len(), 1);
        match &d[0].value {
            css::properties::Value::AbsolutePath(segments) => {
                assert!(segments.iter().all(|&s| computed_style::segment_is_abs(s)));
                assert_eq!(segments.len(), 5);
            }
            other => panic!("expected AbsolutePath, got {other:?}"),
        }
    }

    #[test]
    fn presentation_attribute_cache_two_way_lru_promotes_and_evicts() {
        use std::hash::{Hash, Hasher};

        use super::{ATTR_CACHE_SETS, attr_set_index};
        let key_set = |val: &str| {
            let mut h = rustc_hash::FxHasher::default();
            "stroke-dasharray".hash(&mut h);
            val.hash(&mut h);
            attr_set_index(h.finish(), ATTR_CACHE_SETS - 1)
        };
        // Find 3 distinct dasharray strings that map to the same 2-way set.
        let target_set = key_set("1 1");
        let mut colliding = vec!["1 1".to_owned()];
        for i in 2..10_000 {
            let candidate = format!("{i} 1");
            if key_set(&candidate) == target_set {
                colliding.push(candidate);
                if colliding.len() == 3 {
                    break;
                }
            }
        }
        assert_eq!(colliding.len(), 3);
        let [a, b, c] = [&colliding[0], &colliding[1], &colliding[2]];

        let mut cache = PresentationAttributeCache::default();
        let mut parses = 0;
        let lookup = |cache: &mut PresentationAttributeCache<&str>, parses: &mut usize, v: &str| {
            let mut out = Vec::new();
            cache.extend_declarations(
                &"stroke-dasharray",
                v,
                || {
                    *parses += 1;
                    svg_hint_declarations(SvgHint::Property, "stroke-dasharray", v)
                },
                &mut out,
            );
            assert_eq!(out.len(), 1);
        };

        // Insert a, then b (way 0 = b, way 1 = a).
        lookup(&mut cache, &mut parses, a);
        lookup(&mut cache, &mut parses, b);
        assert_eq!(parses, 2);
        assert_eq!(cache.len_for_testing(), 2);

        // Hit way 1 (`a`), promoting `a` to MRU (way 0 = a, way 1 = b).
        lookup(&mut cache, &mut parses, a);
        assert_eq!(parses, 2);

        // Insert `c`, evicting LRU `b` while keeping promoted `a`!
        lookup(&mut cache, &mut parses, c);
        assert_eq!(parses, 3);
        assert_eq!(cache.len_for_testing(), 2);
        assert!(cache.len_for_testing() <= ATTR_CACHE_SETS * 2);

        // `a` must still hit without re-parsing; `b` was evicted and re-parses.
        lookup(&mut cache, &mut parses, a);
        assert_eq!(parses, 3);
        lookup(&mut cache, &mut parses, b);
        assert_eq!(parses, 4);
    }

    #[test]
    fn presentation_attribute_cache_readonly_preserves_lru_and_shares_across_threads() {
        use std::hash::{Hash, Hasher};

        use super::{ATTR_CACHE_SETS, attr_set_index};
        let key_set = |val: &str| {
            let mut h = rustc_hash::FxHasher::default();
            1u32.hash(&mut h);
            val.hash(&mut h);
            attr_set_index(h.finish(), ATTR_CACHE_SETS - 1)
        };
        let target_set = key_set("1 1");
        let mut colliding = vec!["1 1".to_owned()];
        for i in 2..10_000 {
            let candidate = format!("{i} 1");
            if key_set(&candidate) == target_set {
                colliding.push(candidate);
                if colliding.len() == 3 {
                    break;
                }
            }
        }
        assert_eq!(colliding.len(), 3);
        let [a, b, c] = [&colliding[0], &colliding[1], &colliding[2]];

        let mut cache: PresentationAttributeCache<u32> = PresentationAttributeCache::default();
        // Empty cache returns `None`.
        assert!(cache.get_readonly(&1, a).is_none());

        let decl_a = svg_hint_declarations(SvgHint::Property, "stroke-dasharray", a);
        let decl_b = svg_hint_declarations(SvgHint::Property, "stroke-dasharray", b);
        let decl_c = svg_hint_declarations(SvgHint::Property, "stroke-dasharray", c);
        cache.insert(1, a, decl_a.clone().into_boxed_slice());
        cache.insert(1, b, decl_b.clone().into_boxed_slice());
        // way 0 = b, way 1 = a.

        // Find a distinct attribute key whose `(other_name, a)` lands in the
        // exact same 2-way set as `(1, a)` to verify `get_readonly` checks `name`.
        let other_name = (2u32..10_000)
            .find(|&n| {
                let mut h = rustc_hash::FxHasher::default();
                n.hash(&mut h);
                a.hash(&mut h);
                attr_set_index(h.finish(), ATTR_CACHE_SETS - 1) == target_set
            })
            .expect("colliding attribute name in same set");

        // Concurrent read-only queries from worker threads hit way 0 & way 1
        // and reject wrong name (same set) / wrong value without mutating LRU order.
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    assert_eq!(cache.get_readonly(&1, b), Some(decl_b.as_slice()));
                    assert_eq!(cache.get_readonly(&1, a), Some(decl_a.as_slice()));
                    assert!(cache.get_readonly(&other_name, a).is_none());
                    assert!(cache.get_readonly(&1, c).is_none());
                });
            }
        });

        // Inserting `c` must still evict `a` (way 1), proving `get_readonly(&1, a)`
        // did not mutate LRU order.
        cache.insert(1, c, decl_c.clone().into_boxed_slice());
        assert!(cache.get_readonly(&1, a).is_none());
        assert_eq!(cache.get_readonly(&1, b), Some(decl_b.as_slice()));
        assert_eq!(cache.get_readonly(&1, c), Some(decl_c.as_slice()));
    }

    #[test]
    fn presentation_attribute_cache_l1_l2_and_merge_across_set_counts() {
        let mut l2: PresentationAttributeCache<u32> = PresentationAttributeCache::default();
        let decl_a = svg_hint_declarations(SvgHint::Property, "stroke-dasharray", "3 2");
        l2.insert(1, "3 2", decl_a.clone().into_boxed_slice());

        let mut l1: PresentationAttributeCache<u32> = PresentationAttributeCache::with_sets(16);
        let mut parses = 0usize;
        let mut out = Vec::new();
        l1.extend_declarations_l1_l2(
            &l2,
            &1,
            "3 2",
            || {
                parses += 1;
                svg_hint_declarations(SvgHint::Property, "stroke-dasharray", "3 2")
            },
            &mut out,
        );
        assert_eq!(parses, 0);
        assert_eq!(out, decl_a);
        assert_eq!(l1.len_for_testing(), 0);

        out.clear();
        l1.extend_declarations_l1_l2(
            &l2,
            &1,
            "7 4",
            || {
                parses += 1;
                svg_hint_declarations(SvgHint::Property, "stroke-dasharray", "7 4")
            },
            &mut out,
        );
        assert_eq!(parses, 1);
        assert_eq!(l1.len_for_testing(), 1);
        assert!(l2.get_readonly(&1, "7 4").is_none());

        out.clear();
        l1.extend_declarations_l1_l2(
            &l2,
            &1,
            "7 4",
            || {
                parses += 1;
                Vec::new()
            },
            &mut out,
        );
        assert_eq!(parses, 1);

        l2.merge_from(&l1);
        assert_eq!(l2.get_readonly(&1, "7 4"), Some(out.as_slice()));
        l1.reset_entries();
        assert_eq!(l1.len_for_testing(), 0);
        assert!(l1.get_readonly(&1, "7 4").is_none());
    }

    #[test]
    fn image_input_maps_width_and_height_dimensions() {
        struct MockSource<'a>(&'a [(super::HintAttribute, &'a str)]);
        impl super::HintSource for MockSource<'_> {
            fn attribute(&self, name: super::HintAttribute) -> Option<String> {
                self.0
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
            fn in_order(
                &self,
                names: &[super::HintAttribute],
            ) -> Vec<(super::HintAttribute, String)> {
                self.0
                    .iter()
                    .filter(|(k, _)| names.contains(k))
                    .map(|(k, v)| (*k, (*v).to_owned()))
                    .collect()
            }
            fn cell_table(&self) -> Option<Self> {
                None
            }
        }

        let source = MockSource(&[
            (super::HintAttribute::Type, "image"),
            (super::HintAttribute::Width, "41"),
            (super::HintAttribute::Height, "23"),
        ]);
        let decls = super::html_hints(super::HintElement::Input, &source);
        assert!(
            decls
                .iter()
                .any(|d| d.id == css::properties::LonghandId::Width),
            "input type=image must map HTML width attribute to CSS width"
        );
        assert!(
            decls
                .iter()
                .any(|d| d.id == css::properties::LonghandId::Height),
            "input type=image must map HTML height attribute to CSS height"
        );
        assert!(
            decls
                .iter()
                .any(|d| d.id == css::properties::LonghandId::AspectRatio),
            "input type=image must map HTML width/height to aspect-ratio"
        );
    }
}
