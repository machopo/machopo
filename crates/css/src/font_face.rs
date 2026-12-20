//! `@font-face` rule representation, descriptor parsing, serialization, and
//! source format/technology support checks (CSS Fonts 4 § 4; Blink's
//! `StyleRuleFontFace` and `AtRuleDescriptorParser`).

use std::fmt::Write as _;
use std::sync::Arc;

use computed_style::FontFamily;
use cssparser::{
    AtRuleParser, BasicParseErrorKind, CowRcStr, DeclarationParser, Delimiter, ParseError, Parser,
    ParserInput, QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, Token,
    match_ignore_ascii_case, serialize_string,
};

use crate::background::Angle;
use crate::css_url_data::{CssUrlData, UrlContext};
use crate::font::{
    FontWeight, font_family_to_css, is_css_wide_or_default, is_reserved_family_word,
};
use crate::font_features::{SpecifiedFontStretch, parse_stretch_value, stretch_to_css};
use crate::values::{ParseResult, write_number};

const MAX_UNICODE_CODE_POINT: u32 = 0x10_FFFF;
const MAX_DESCRIPTORS: usize = 7;

/// Dashed descriptor attribute names exposed on `CSSFontFaceDescriptors`
/// alongside its explicit camelCase WebIDL attributes.
const DASHED_DESCRIPTOR_ATTRIBUTES: [&str; 7] = [
    "font-family",
    "font-style",
    "font-weight",
    "font-stretch",
    "font-width",
    "unicode-range",
    "font-display",
];

/// ASCII whitespace per CSS Syntax 3 § 4.2 (used when `setProperty` treats a
/// whitespace-only value as removal).
fn is_css_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn invalid<'i, T>(input: &Parser<'i, '_>) -> ParseResult<'i, T> {
    Err(input.new_custom_error(()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontFaceDescriptor {
    Family,
    Src,
    Style,
    Weight,
    Stretch,
    UnicodeRange,
    Display,
}

impl FontFaceDescriptor {
    fn from_name(name: &str) -> Option<Self> {
        match_ignore_ascii_case! { name,
            "font-family" => Some(Self::Family),
            "src" => Some(Self::Src),
            "font-style" => Some(Self::Style),
            "font-weight" => Some(Self::Weight),
            // `font-width` aliases the `font-stretch` descriptor slot (CSS Fonts 4).
            "font-stretch" | "font-width" => Some(Self::Stretch),
            "unicode-range" => Some(Self::UnicodeRange),
            "font-display" => Some(Self::Display),
            _ => None,
        }
    }

    fn canonical_name(self) -> &'static str {
        match self {
            Self::Family => "font-family",
            Self::Src => "src",
            Self::Style => "font-style",
            Self::Weight => "font-weight",
            Self::Stretch => "font-stretch",
            Self::UnicodeRange => "unicode-range",
            Self::Display => "font-display",
        }
    }
}

/// CSS Fonts 4 `<font-format>` identifier keywords accepted inside `format()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFormatKeyword {
    Collection,
    OpenType,
    TrueType,
    Woff,
    Woff2,
    EmbeddedOpenType,
    Svg,
}

impl FontFormatKeyword {
    fn parse(ident: &str) -> Option<Self> {
        match_ignore_ascii_case! { ident,
            "collection" => Some(Self::Collection),
            "opentype" => Some(Self::OpenType),
            "truetype" => Some(Self::TrueType),
            "woff" => Some(Self::Woff),
            "woff2" => Some(Self::Woff2),
            "embedded-opentype" => Some(Self::EmbeddedOpenType),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collection => "collection",
            Self::OpenType => "opentype",
            Self::TrueType => "truetype",
            Self::Woff => "woff",
            Self::Woff2 => "woff2",
            Self::EmbeddedOpenType => "embedded-opentype",
            Self::Svg => "svg",
        }
    }

    pub fn is_supported(self) -> bool {
        matches!(
            self,
            Self::Collection | Self::OpenType | Self::TrueType | Self::Woff | Self::Woff2
        )
    }
}

/// A syntactically valid `format(...)` hint on a `@font-face` `url()` source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FontFormat {
    Keyword(FontFormatKeyword),
    String(Arc<str>),
}

impl FontFormat {
    /// Whether machopo's font decoder supports this format hint.
    ///
    /// Legacy quoted `*-variations` format strings remain accepted alongside
    /// the standard CSS Fonts 4 identifiers for compatibility with Chromium
    /// and existing stylesheets.
    pub fn is_supported(&self) -> bool {
        match self {
            Self::Keyword(keyword) => keyword.is_supported(),
            Self::String(raw) => match_ignore_ascii_case! { raw,
                "collection"
                    | "opentype"
                    | "truetype"
                    | "woff"
                    | "woff2"
                    | "opentype-variations"
                    | "truetype-variations"
                    | "woff-variations"
                    | "woff2-variations" => true,
                _ => false,
            },
        }
    }

    fn to_css(&self, dest: &mut String) {
        dest.push_str("format(");
        match self {
            Self::Keyword(keyword) => dest.push_str(keyword.as_str()),
            Self::String(raw) => {
                let _ = serialize_string(raw, dest);
            }
        }
        dest.push(')');
    }
}

/// CSS Fonts 4 `<font-tech>` keywords accepted inside `tech(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontTech {
    FeaturesOpenType,
    FeaturesAat,
    FeaturesGraphite,
    ColorColrV0,
    ColorColrV1,
    ColorSvg,
    ColorSbix,
    ColorCbdt,
    Variations,
    Palettes,
    Incremental,
}

impl FontTech {
    fn parse(ident: &str) -> Option<Self> {
        match_ignore_ascii_case! { ident,
            "features-opentype" => Some(Self::FeaturesOpenType),
            "features-aat" => Some(Self::FeaturesAat),
            "features-graphite" => Some(Self::FeaturesGraphite),
            "color-colrv0" => Some(Self::ColorColrV0),
            "color-colrv1" => Some(Self::ColorColrV1),
            "color-svg" => Some(Self::ColorSvg),
            "color-sbix" => Some(Self::ColorSbix),
            "color-cbdt" => Some(Self::ColorCbdt),
            "variations" => Some(Self::Variations),
            "palettes" => Some(Self::Palettes),
            "incremental" => Some(Self::Incremental),
            _ => None,
        }
    }

    /// Canonical ASCII-lowercase keyword spelling for CSSOM serialization.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FeaturesOpenType => "features-opentype",
            Self::FeaturesAat => "features-aat",
            Self::FeaturesGraphite => "features-graphite",
            Self::ColorColrV0 => "color-colrv0",
            Self::ColorColrV1 => "color-colrv1",
            Self::ColorSvg => "color-svg",
            Self::ColorSbix => "color-sbix",
            Self::ColorCbdt => "color-cbdt",
            Self::Variations => "variations",
            Self::Palettes => "palettes",
            Self::Incremental => "incremental",
        }
    }

    /// Whether shaping (`harfrust`) and rasterization (`vello_cpu` with PNG
    /// bitmap support) implement this technology.
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            Self::FeaturesOpenType
                | Self::FeaturesAat
                | Self::ColorColrV0
                | Self::ColorColrV1
                | Self::ColorSbix
                | Self::ColorCbdt
                | Self::Variations
        )
    }
}

/// One candidate entry in a `@font-face` `src` descriptor (Blink's
/// `CSSFontFaceSrcValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum FontFaceSource {
    Url {
        url: CssUrlData,
        format: Option<FontFormat>,
        tech: Box<[FontTech]>,
    },
    Local(Arc<str>),
}

impl FontFaceSource {
    /// Whether this candidate should be considered during font loading.
    /// Syntactically valid unsupported entries stay preserved for CSSOM and
    /// are skipped only when selecting a source to fetch.
    pub fn is_supported(&self) -> bool {
        match self {
            Self::Local(_) => true,
            Self::Url { format, tech, .. } => {
                format.as_ref().is_none_or(FontFormat::is_supported)
                    && tech.iter().copied().all(FontTech::is_supported)
            }
        }
    }

    fn to_css(&self, dest: &mut String) {
        match self {
            Self::Url { url, format, tech } => {
                dest.push_str("url(");
                let _ = serialize_string(url.specified(), dest);
                dest.push(')');
                if let Some(format) = format {
                    dest.push(' ');
                    format.to_css(dest);
                }
                if !tech.is_empty() {
                    dest.push_str(" tech(");
                    for (i, item) in tech.iter().enumerate() {
                        if i > 0 {
                            dest.push_str(", ");
                        }
                        dest.push_str(item.as_str());
                    }
                    dest.push(')');
                }
            }
            Self::Local(name) => {
                dest.push_str("local(");
                let _ = serialize_string(name, dest);
                dest.push(')');
            }
        }
    }
}

/// One endpoint of a `@font-face` `font-weight` descriptor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontFaceWeightValue {
    Normal,
    Bold,
    Number(f32),
}

impl FontFaceWeightValue {
    pub fn to_number(self) -> f32 {
        match self {
            Self::Normal => 400.0,
            Self::Bold => 700.0,
            Self::Number(value) => value,
        }
    }

    fn to_css(self, dest: &mut String) {
        match self {
            Self::Normal => dest.push_str("normal"),
            Self::Bold => dest.push_str("bold"),
            Self::Number(value) => write_number(dest, f64::from(value)),
        }
    }
}

/// `@font-face` `font-weight`: `auto | <font-weight-absolute>{1,2}`.
/// Reversed bounds stay in specified order for CSSOM serialization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontFaceWeight {
    Auto,
    Single(FontFaceWeightValue),
    Range(FontFaceWeightValue, FontFaceWeightValue),
}

impl FontFaceWeight {
    /// Returns ascending `(min, max)` weight bounds, or `None` for `auto`.
    pub fn normalized_range(self) -> Option<(f32, f32)> {
        match self {
            Self::Auto => None,
            Self::Single(value) => {
                let n = value.to_number();
                Some((n, n))
            }
            Self::Range(first, second) => {
                let a = first.to_number();
                let b = second.to_number();
                Some((a.min(b), a.max(b)))
            }
        }
    }

    fn to_css(self, dest: &mut String) {
        match self {
            Self::Auto => dest.push_str("auto"),
            Self::Single(value) => value.to_css(dest),
            Self::Range(first, second) => {
                first.to_css(dest);
                dest.push(' ');
                second.to_css(dest);
            }
        }
    }
}

/// `@font-face` `font-style`: `auto | normal | italic | oblique [ <angle>{1,2} ]`.
/// Reversed oblique angles stay in specified order for CSSOM serialization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontFaceStyle {
    Auto,
    Normal,
    Italic,
    Oblique,
    ObliqueAngle(f32),
    ObliqueRange(f32, f32),
}

impl FontFaceStyle {
    /// Returns ascending oblique angle bounds in degrees when specified as an
    /// explicit angle or range.
    pub fn normalized_oblique_range(self) -> Option<(f32, f32)> {
        match self {
            Self::ObliqueAngle(angle) => Some((angle, angle)),
            Self::ObliqueRange(first, second) => Some((first.min(second), first.max(second))),
            Self::Auto | Self::Normal | Self::Italic | Self::Oblique => None,
        }
    }

    fn to_css(self, dest: &mut String) {
        match self {
            Self::Auto => dest.push_str("auto"),
            Self::Normal => dest.push_str("normal"),
            Self::Italic => dest.push_str("italic"),
            Self::Oblique => dest.push_str("oblique"),
            Self::ObliqueAngle(angle) => {
                dest.push_str("oblique ");
                write_angle_deg(angle, dest);
            }
            Self::ObliqueRange(first, second) => {
                dest.push_str("oblique ");
                write_angle_deg(first, dest);
                dest.push(' ');
                write_angle_deg(second, dest);
            }
        }
    }
}

/// `@font-face` `font-stretch` / `font-width`: `auto | <font-stretch-absolute>{1,2}`.
/// Reversed bounds stay in specified order for CSSOM serialization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontFaceStretch {
    Auto,
    Single(SpecifiedFontStretch),
    Range(SpecifiedFontStretch, SpecifiedFontStretch),
}

fn stretch_percentage(value: SpecifiedFontStretch) -> f32 {
    match value {
        SpecifiedFontStretch::Keyword(keyword) => keyword.percentage(),
        SpecifiedFontStretch::Percent(percent) => percent,
    }
}

impl FontFaceStretch {
    /// Returns ascending `(min, max)` percentage bounds, or `None` for `auto`.
    pub fn normalized_range(self) -> Option<(f32, f32)> {
        match self {
            Self::Auto => None,
            Self::Single(value) => {
                let pct = stretch_percentage(value);
                Some((pct, pct))
            }
            Self::Range(first, second) => {
                let a = stretch_percentage(first);
                let b = stretch_percentage(second);
                Some((a.min(b), a.max(b)))
            }
        }
    }

    fn to_css(self, dest: &mut String) {
        match self {
            Self::Auto => dest.push_str("auto"),
            Self::Single(value) => stretch_to_css(value, dest),
            Self::Range(first, second) => {
                stretch_to_css(first, dest);
                dest.push(' ');
                stretch_to_css(second, dest);
            }
        }
    }
}

/// An inclusive Unicode scalar/code-point range (`0 <= start <= end <= 0x10FFFF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnicodeRange {
    pub start: u32,
    pub end: u32,
}

impl UnicodeRange {
    /// Full Unicode code-point span (`U+0-10FFFF`), used when `unicode-range`
    /// is omitted from `@font-face`.
    pub const ALL: Self = Self {
        start: 0,
        end: MAX_UNICODE_CODE_POINT,
    };

    fn to_css(self, dest: &mut String) {
        if self.start == self.end {
            let _ = write!(dest, "U+{:X}", self.start);
        } else {
            let _ = write!(dest, "U+{:X}-{:X}", self.start, self.end);
        }
    }
}

/// `@font-face` `font-display` strategy (CSS Font Display / CSS Fonts 4 § 4.10).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FontDisplay {
    #[default]
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

impl FontDisplay {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Block => "block",
            Self::Swap => "swap",
            Self::Fallback => "fallback",
            Self::Optional => "optional",
        }
    }
}

/// `@font-face { ... }` (Blink's `StyleRuleFontFace`).
///
/// Rules missing `font-family` or `src` remain in the stylesheet for CSSOM
/// inspection and mutation, and are filtered out when building a `RuleSet`.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFaceRule {
    pub family: Option<Arc<str>>,
    pub src: Option<Arc<[FontFaceSource]>>,
    pub style: Option<FontFaceStyle>,
    pub weight: Option<FontFaceWeight>,
    pub stretch: Option<FontFaceStretch>,
    pub unicode_range: Option<Arc<[UnicodeRange]>>,
    pub display: Option<FontDisplay>,
    /// Declaration order of the currently populated descriptor slots.
    order: [FontFaceDescriptor; MAX_DESCRIPTORS],
    order_len: u8,
}

impl Default for FontFaceRule {
    fn default() -> Self {
        Self {
            family: None,
            src: None,
            style: None,
            weight: None,
            stretch: None,
            unicode_range: None,
            display: None,
            order: [FontFaceDescriptor::Family; MAX_DESCRIPTORS],
            order_len: 0,
        }
    }
}

enum ParsedDescriptor {
    Family(Arc<str>),
    Src(Arc<[FontFaceSource]>),
    Style(FontFaceStyle),
    Weight(FontFaceWeight),
    Stretch(FontFaceStretch),
    UnicodeRange(Arc<[UnicodeRange]>),
    Display(FontDisplay),
}

impl FontFaceRule {
    /// Parses the declaration body inside `@font-face { ... }`.
    pub(crate) fn parse_block(input: &mut Parser<'_, '_>) -> Self {
        let mut rule = Self::default();
        let mut parser = FontFaceBodyParser;
        for parsed in RuleBodyParser::new(input, &mut parser).flatten() {
            rule.apply_parsed(parsed);
        }
        rule
    }

    /// Parses a semicolon-separated descriptor list for `CSSFontFaceDescriptors.cssText`.
    pub fn parse_declarations(css: &str) -> Self {
        let mut input = ParserInput::new(css);
        let mut parser = Parser::new(&mut input);
        Self::parse_block(&mut parser)
    }

    /// Whether the rule carries both required descriptors (`font-family` and
    /// non-empty `src`) and therefore participates in font matching.
    pub fn is_valid(&self) -> bool {
        self.family.is_some() && self.src.as_deref().is_some_and(|s| !s.is_empty())
    }

    /// Returns sorted, merged inclusive `unicode-range` spans for matching.
    /// Defaults to `[U+0-10FFFF]` when `unicode-range` is omitted.
    pub fn normalized_unicode_ranges(&self) -> Vec<UnicodeRange> {
        let Some(ranges) = self.unicode_range.as_deref() else {
            return vec![UnicodeRange::ALL];
        };
        let mut sorted = ranges.to_vec();
        sorted.sort_unstable();
        let mut merged: Vec<UnicodeRange> = Vec::with_capacity(sorted.len());
        for range in sorted {
            if let Some(last) = merged.last_mut()
                && range.start <= last.end.saturating_add(1)
            {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        merged
    }

    /// Whether any `url()` candidate in `src` has not been resolved yet.
    pub fn has_unresolved_urls(&self) -> bool {
        self.src.as_deref().is_some_and(|sources| {
            sources.iter().any(|source| match source {
                FontFaceSource::Url { url, .. } => !url.is_resolved(),
                FontFaceSource::Local(_) => false,
            })
        })
    }

    /// Resolves any unresolved `url()` candidates in `src` against `context`.
    pub fn resolve_urls(&mut self, context: &UrlContext) {
        let Some(src) = self.src.as_deref() else {
            return;
        };
        let mut resolved = src.to_vec();
        for source in &mut resolved {
            if let FontFaceSource::Url { url, .. } = source {
                url.resolve(context);
            }
        }
        self.src = Some(resolved.into());
    }

    /// Number of declared descriptors currently set on this rule.
    pub fn len(&self) -> usize {
        usize::from(self.order_len)
    }

    /// Whether no supported descriptors are set on this rule.
    pub fn is_empty(&self) -> bool {
        self.order_len == 0
    }

    /// Canonical name of the descriptor at `index`, or `None` past the end.
    pub fn item(&self, index: usize) -> Option<&'static str> {
        self.present_order()
            .get(index)
            .map(|descriptor| descriptor.canonical_name())
    }

    /// Serialized value of `name` (ASCII case-insensitive; `font-width` maps
    /// to `font-stretch`), or empty string when unset or unknown.
    pub fn descriptor_value(&self, name: &str) -> String {
        let Some(descriptor) = FontFaceDescriptor::from_name(name) else {
            return String::new();
        };
        let mut out = String::new();
        self.write_descriptor_value(descriptor, &mut out);
        out
    }

    /// Updates or removes `name` (per CSSOM `setProperty`). Returns `true`
    /// only when the stored descriptors actually change.
    ///
    /// Non-empty `priority` is ignored because `@font-face` descriptors do not
    /// accept `!important` (CSS Fonts 4 § 4.1).
    pub fn set_descriptor_resolved(
        &mut self,
        name: &str,
        value: &str,
        priority: &str,
        base: impl FnOnce() -> Option<UrlContext>,
    ) -> bool {
        if !priority.is_empty() {
            return false;
        }
        let Some(descriptor) = FontFaceDescriptor::from_name(name) else {
            return false;
        };
        if value.trim_matches(is_css_whitespace).is_empty() {
            return self.remove_descriptor_slot(descriptor).1;
        }
        let mut input = ParserInput::new(value);
        let mut parser = Parser::new(&mut input);
        let Ok(mut parsed) = parse_descriptor_value(descriptor, &mut parser) else {
            return false;
        };
        resolve_parsed_src(&mut parsed, base);
        self.apply_parsed(parsed)
    }

    /// Parses `value` strictly as `@font-face` descriptor `name`, rejecting
    /// empty or ASCII-whitespace-only strings (unlike CSSOM `setProperty`), and
    /// resolves any `url()` entries in `src` using `base`. Returns
    /// `Some(changed)` when `value` is valid, or `None` when `name` is unknown
    /// or `value` fails descriptor grammar parsing.
    pub fn parse_and_set_descriptor(
        &mut self,
        name: &str,
        value: &str,
        base: impl FnOnce() -> Option<UrlContext>,
    ) -> Option<bool> {
        let descriptor = FontFaceDescriptor::from_name(name)?;
        // Every descriptor grammar rejects empty/whitespace-only input, so
        // unlike CSSOM `setProperty` whitespace returns `None` directly.
        let mut input = ParserInput::new(value);
        let mut parser = Parser::new(&mut input);
        let mut parsed = parse_descriptor_value(descriptor, &mut parser).ok()?;
        resolve_parsed_src(&mut parsed, base);
        Some(self.apply_parsed(parsed))
    }

    /// Removes `name`, returning its previous serialized value and whether it
    /// had been present.
    pub fn remove_descriptor(&mut self, name: &str) -> (String, bool) {
        let Some(descriptor) = FontFaceDescriptor::from_name(name) else {
            return (String::new(), false);
        };
        self.remove_descriptor_slot(descriptor)
    }

    /// Serializes the rule's declaration block (`CSSFontFaceDescriptors.cssText`).
    pub fn declarations_css_text(&self) -> String {
        let mut out = String::new();
        for (i, &descriptor) in self.present_order().iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(descriptor.canonical_name());
            out.push_str(": ");
            self.write_descriptor_value(descriptor, &mut out);
            out.push(';');
        }
        out
    }

    /// Serializes the full rule (`CSSFontFaceRule.cssText`).
    pub fn css_text(&self) -> String {
        if self.is_empty() {
            return String::from("@font-face { }");
        }
        let mut out = String::from("@font-face { ");
        out.push_str(&self.declarations_css_text());
        out.push_str(" }");
        out
    }

    fn present_order(&self) -> &[FontFaceDescriptor] {
        &self.order[..usize::from(self.order_len)]
    }

    fn record_order(&mut self, descriptor: FontFaceDescriptor) {
        if self.present_order().contains(&descriptor) {
            return;
        }
        let len = usize::from(self.order_len);
        if let Some(slot) = self.order.get_mut(len) {
            *slot = descriptor;
            self.order_len = self.order_len.saturating_add(1);
        }
    }

    fn remove_order(&mut self, descriptor: FontFaceDescriptor) {
        let len = usize::from(self.order_len);
        let Some(pos) = self.order[..len]
            .iter()
            .position(|&item| item == descriptor)
        else {
            return;
        };
        self.order.copy_within(pos.saturating_add(1)..len, pos);
        self.order_len = self.order_len.saturating_sub(1);
    }

    fn apply_parsed(&mut self, parsed: ParsedDescriptor) -> bool {
        let (descriptor, changed) = match parsed {
            ParsedDescriptor::Family(value) => (
                FontFaceDescriptor::Family,
                replace_option(&mut self.family, value),
            ),
            ParsedDescriptor::Src(value) => (
                FontFaceDescriptor::Src,
                replace_option(&mut self.src, value),
            ),
            ParsedDescriptor::Style(value) => (
                FontFaceDescriptor::Style,
                replace_option(&mut self.style, value),
            ),
            ParsedDescriptor::Weight(value) => (
                FontFaceDescriptor::Weight,
                replace_option(&mut self.weight, value),
            ),
            ParsedDescriptor::Stretch(value) => (
                FontFaceDescriptor::Stretch,
                replace_option(&mut self.stretch, value),
            ),
            ParsedDescriptor::UnicodeRange(value) => (
                FontFaceDescriptor::UnicodeRange,
                replace_option(&mut self.unicode_range, value),
            ),
            ParsedDescriptor::Display(value) => (
                FontFaceDescriptor::Display,
                replace_option(&mut self.display, value),
            ),
        };
        self.record_order(descriptor);
        changed
    }

    fn remove_descriptor_slot(&mut self, descriptor: FontFaceDescriptor) -> (String, bool) {
        let mut previous = String::new();
        self.write_descriptor_value(descriptor, &mut previous);
        let removed = match descriptor {
            FontFaceDescriptor::Family => self.family.take().is_some(),
            FontFaceDescriptor::Src => self.src.take().is_some(),
            FontFaceDescriptor::Style => self.style.take().is_some(),
            FontFaceDescriptor::Weight => self.weight.take().is_some(),
            FontFaceDescriptor::Stretch => self.stretch.take().is_some(),
            FontFaceDescriptor::UnicodeRange => self.unicode_range.take().is_some(),
            FontFaceDescriptor::Display => self.display.take().is_some(),
        };
        if removed {
            self.remove_order(descriptor);
        }
        (previous, removed)
    }

    fn write_descriptor_value(&self, descriptor: FontFaceDescriptor, dest: &mut String) {
        match descriptor {
            FontFaceDescriptor::Family => {
                if let Some(family) = &self.family {
                    font_family_to_css(&[FontFamily::Named(family.as_ref().into())], dest);
                }
            }
            FontFaceDescriptor::Src => {
                if let Some(sources) = self.src.as_deref() {
                    for (i, source) in sources.iter().enumerate() {
                        if i > 0 {
                            dest.push_str(", ");
                        }
                        source.to_css(dest);
                    }
                }
            }
            FontFaceDescriptor::Style => {
                if let Some(style) = self.style {
                    style.to_css(dest);
                }
            }
            FontFaceDescriptor::Weight => {
                if let Some(weight) = self.weight {
                    weight.to_css(dest);
                }
            }
            FontFaceDescriptor::Stretch => {
                if let Some(stretch) = self.stretch {
                    stretch.to_css(dest);
                }
            }
            FontFaceDescriptor::UnicodeRange => {
                if let Some(ranges) = self.unicode_range.as_deref() {
                    for (i, range) in ranges.iter().enumerate() {
                        if i > 0 {
                            dest.push_str(", ");
                        }
                        range.to_css(dest);
                    }
                }
            }
            FontFaceDescriptor::Display => {
                if let Some(display) = self.display {
                    dest.push_str(display.as_str());
                }
            }
        }
    }
}

fn replace_option<T: PartialEq>(slot: &mut Option<T>, value: T) -> bool {
    if slot.as_ref() == Some(&value) {
        return false;
    }
    *slot = Some(value);
    true
}

/// Maps a case-sensitive dashed WebIDL attribute name on
/// `CSSFontFaceDescriptors` (e.g. `"font-family"`) to its descriptor name.
pub fn font_face_dashed_descriptor(name: &str) -> Option<&'static str> {
    DASHED_DESCRIPTOR_ATTRIBUTES
        .iter()
        .copied()
        .find(|&candidate| candidate == name)
}

/// Lists the dashed descriptor attribute names exposed via the named property
/// enumerator on `CSSFontFaceDescriptors`.
pub fn font_face_dashed_descriptors() -> &'static [&'static str] {
    &DASHED_DESCRIPTOR_ATTRIBUTES
}

struct FontFaceBodyParser;

impl<'i> DeclarationParser<'i> for FontFaceBodyParser {
    type Declaration = ParsedDescriptor;
    type Error = ();

    fn parse_value<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
        _declaration_start: &cssparser::ParserState,
    ) -> Result<Self::Declaration, ParseError<'i, Self::Error>> {
        let Some(descriptor) = FontFaceDescriptor::from_name(&name) else {
            return Err(input.new_custom_error(()));
        };
        parse_descriptor_value(descriptor, input)
    }
}

impl<'i> AtRuleParser<'i> for FontFaceBodyParser {
    type Prelude = ();
    type AtRule = ParsedDescriptor;
    type Error = ();

    fn parse_prelude<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, Self::Error>> {
        Err(input.new_error(BasicParseErrorKind::AtRuleInvalid(name)))
    }
}

impl<'i> QualifiedRuleParser<'i> for FontFaceBodyParser {
    type Prelude = ();
    type QualifiedRule = ParsedDescriptor;
    type Error = ();

    fn parse_prelude<'t>(
        &mut self,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, Self::Error>> {
        Err(input.new_error(BasicParseErrorKind::QualifiedRuleInvalid))
    }
}

impl RuleBodyItemParser<'_, ParsedDescriptor, ()> for FontFaceBodyParser {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

fn resolve_parsed_src(parsed: &mut ParsedDescriptor, base: impl FnOnce() -> Option<UrlContext>) {
    if let ParsedDescriptor::Src(sources) = parsed
        && sources.iter().any(|source| match source {
            FontFaceSource::Url { url, .. } => !url.is_resolved(),
            FontFaceSource::Local(_) => false,
        })
        && let Some(context) = base()
    {
        let mut resolved = sources.to_vec();
        for source in &mut resolved {
            if let FontFaceSource::Url { url, .. } = source {
                url.resolve(&context);
            }
        }
        *sources = resolved.into();
    }
}

fn parse_descriptor_value<'i>(
    descriptor: FontFaceDescriptor,
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, ParsedDescriptor> {
    // Reject trailing `!important` before the forgiving comma-split in `src`,
    // otherwise `src: url(a.woff2), url(b.woff2) !important` would keep the
    // first component instead of discarding the invalid declaration.
    if has_trailing_important(input) {
        return invalid(input);
    }
    input.parse_entirely(|input| match descriptor {
        FontFaceDescriptor::Family => {
            parse_single_family_name(input, true).map(ParsedDescriptor::Family)
        }
        FontFaceDescriptor::Src => parse_src_list(input).map(ParsedDescriptor::Src),
        FontFaceDescriptor::Style => parse_style_descriptor(input).map(ParsedDescriptor::Style),
        FontFaceDescriptor::Weight => parse_weight_descriptor(input).map(ParsedDescriptor::Weight),
        FontFaceDescriptor::Stretch => {
            parse_stretch_descriptor(input).map(ParsedDescriptor::Stretch)
        }
        FontFaceDescriptor::UnicodeRange => {
            parse_unicode_range_list(input).map(ParsedDescriptor::UnicodeRange)
        }
        FontFaceDescriptor::Display => {
            parse_display_descriptor(input).map(ParsedDescriptor::Display)
        }
    })
}

fn has_trailing_important(input: &mut Parser<'_, '_>) -> bool {
    let start = input.state();
    let mut prev_is_bang = false;
    let mut last_is_important = false;
    while let Ok(token) = input.next() {
        match token {
            Token::Delim('!') => {
                prev_is_bang = true;
                last_is_important = false;
            }
            Token::Ident(ident) if prev_is_bang && ident.eq_ignore_ascii_case("important") => {
                prev_is_bang = false;
                last_is_important = true;
            }
            _ => {
                prev_is_bang = false;
                last_is_important = false;
            }
        }
    }
    input.reset(&start);
    last_is_important
}

/// Parses a single `<family-name>` (`<string> | <ident>+`).
///
/// Single-identifier values reject CSS-wide keywords and `default` (and generic
/// family keywords for `font-family`). Multi-identifier names such as
/// `local(default A)` remain allowed per CSS Fonts 4 § 4.2–4.3.
fn parse_single_family_name<'i>(
    input: &mut Parser<'i, '_>,
    reject_generic: bool,
) -> ParseResult<'i, Arc<str>> {
    if let Ok(name) = input.try_parse(|i| i.expect_string().map(|s| s.as_ref().to_owned())) {
        return Ok(name.into());
    }
    let first = input.expect_ident()?.as_ref().to_owned();
    let mut words = vec![first];
    while let Ok(word) = input.try_parse(|i| i.expect_ident().map(|s| s.as_ref().to_owned())) {
        words.push(word);
    }
    if let [word] = words.as_slice() {
        let forbidden = if reject_generic {
            is_reserved_family_word(word)
        } else {
            is_css_wide_or_default(word)
        };
        if forbidden {
            return invalid(input);
        }
    }
    Ok(words.join(" ").into())
}

/// Forgiving comma-separated `src` component list (CSS Fonts 4 § 4.3): an
/// invalid entry drops only itself; the descriptor fails if none survive.
fn parse_src_list<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Arc<[FontFaceSource]>> {
    let mut sources = Vec::new();
    loop {
        let parsed =
            input.parse_until_before(Delimiter::Comma, |i| i.parse_entirely(parse_src_item));
        if let Ok(source) = parsed {
            sources.push(source);
        }
        if input.is_exhausted() || input.expect_comma().is_err() {
            break;
        }
    }
    if sources.is_empty() {
        return invalid(input);
    }
    Ok(sources.into())
}

fn parse_src_item<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontFaceSource> {
    if let Ok(local) = input.try_parse(parse_local_source) {
        return Ok(FontFaceSource::Local(local));
    }
    let url = parse_url_data(input)?;
    let format = input.try_parse(parse_format_hint).ok();
    let tech = input
        .try_parse(parse_tech_hints)
        .map(Vec::into_boxed_slice)
        .unwrap_or_default();
    Ok(FontFaceSource::Url { url, format, tech })
}

fn parse_local_source<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Arc<str>> {
    input.expect_function_matching("local")?;
    input.parse_nested_block(|i| parse_single_family_name(i, false))
}

fn parse_url_data<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, CssUrlData> {
    match *input.next()? {
        Token::UnquotedUrl(ref url) => Ok(CssUrlData::new(url)),
        Token::Function(ref name) if name.eq_ignore_ascii_case("url") => {
            input.parse_nested_block(|i| Ok(CssUrlData::new(i.expect_string()?.as_ref())))
        }
        _ => invalid(input),
    }
}

fn parse_format_hint<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontFormat> {
    input.expect_function_matching("format")?;
    input.parse_nested_block(|i| match *i.next()? {
        Token::QuotedString(ref s) => Ok(FontFormat::String(s.as_ref().into())),
        Token::Ident(ref ident) => FontFormatKeyword::parse(ident)
            .map(FontFormat::Keyword)
            .ok_or_else(|| i.new_custom_error(())),
        _ => invalid(i),
    })
}

fn parse_tech_hints<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Vec<FontTech>> {
    input.expect_function_matching("tech")?;
    input.parse_nested_block(|i| {
        i.parse_comma_separated(|item| {
            let ident = item.expect_ident()?;
            FontTech::parse(ident).ok_or_else(|| item.new_custom_error(()))
        })
    })
}

fn parse_weight_value<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontFaceWeightValue> {
    match FontWeight::parse(input)? {
        FontWeight::Normal => Ok(FontFaceWeightValue::Normal),
        FontWeight::Bold => Ok(FontFaceWeightValue::Bold),
        FontWeight::Absolute(value) if value.is_finite() => Ok(FontFaceWeightValue::Number(value)),
        FontWeight::Absolute(_) | FontWeight::Bolder | FontWeight::Lighter => invalid(input),
    }
}

fn parse_weight_descriptor<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontFaceWeight> {
    if input.try_parse(|i| i.expect_ident_matching("auto")).is_ok() {
        return Ok(FontFaceWeight::Auto);
    }
    let first = parse_weight_value(input)?;
    if let Ok(second) = input.try_parse(parse_weight_value) {
        Ok(FontFaceWeight::Range(first, second))
    } else {
        Ok(FontFaceWeight::Single(first))
    }
}

fn parse_oblique_angle<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, f32> {
    if let Ok(degrees) = input.try_parse(crate::calc::parse_angle) {
        if !degrees.is_finite() {
            return invalid(input);
        }
        return Ok(degrees.clamp(-90.0, 90.0));
    }
    let degrees = Angle::parse(input)?.degrees();
    if (-90.0..=90.0).contains(&degrees) {
        Ok(degrees)
    } else {
        invalid(input)
    }
}

fn write_angle_deg(degrees: f32, dest: &mut String) {
    let normalized = if degrees == 0.0 { 0.0 } else { degrees };
    write_number(dest, f64::from(normalized));
    dest.push_str("deg");
}

fn parse_style_descriptor<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontFaceStyle> {
    let ident = input.expect_ident()?.clone();
    match_ignore_ascii_case! { &ident,
        "auto" => Ok(FontFaceStyle::Auto),
        "normal" => Ok(FontFaceStyle::Normal),
        "italic" => Ok(FontFaceStyle::Italic),
        "oblique" => {
            if let Ok(first) = input.try_parse(parse_oblique_angle) {
                if let Ok(second) = input.try_parse(parse_oblique_angle) {
                    Ok(FontFaceStyle::ObliqueRange(first, second))
                } else {
                    Ok(FontFaceStyle::ObliqueAngle(first))
                }
            } else {
                Ok(FontFaceStyle::Oblique)
            }
        },
        _ => invalid(input),
    }
}

fn parse_stretch_descriptor<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontFaceStretch> {
    if input.try_parse(|i| i.expect_ident_matching("auto")).is_ok() {
        return Ok(FontFaceStretch::Auto);
    }
    let first = parse_stretch_value(input)?;
    if let Ok(second) = input.try_parse(parse_stretch_value) {
        Ok(FontFaceStretch::Range(first, second))
    } else {
        Ok(FontFaceStretch::Single(first))
    }
}

fn next_urange_token<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, (Token<'i>, &'i str)> {
    while input
        .try_parse(|i| match i.next_including_whitespace_and_comments() {
            Ok(Token::Comment(_)) => Ok(()),
            _ => Err(()),
        })
        .is_ok()
    {}
    let start = input.position();
    let token = input.next_including_whitespace_and_comments()?.clone();
    Ok((token, input.slice_from(start)))
}

fn consume_urange_wildcards(input: &mut Parser<'_, '_>) -> usize {
    let mut count: usize = 0;
    while input
        .try_parse(|i| match next_urange_token(i) {
            Ok((Token::Delim('?'), _)) => Ok(()),
            _ => Err(()),
        })
        .is_ok()
    {
        count = count.saturating_add(1);
    }
    count
}

fn parse_urange_hex(raw: &str) -> Option<u32> {
    if !(1..=6).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(raw, 16).ok()
}

fn finish_urange_single_or_wildcard(digits: &str, wildcards: usize) -> Option<UnicodeRange> {
    let total = digits.len().checked_add(wildcards)?;
    if !(1..=6).contains(&total) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let prefix = if digits.is_empty() {
        0
    } else {
        u32::from_str_radix(digits, 16).ok()?
    };
    let shift = u32::try_from(wildcards).ok()?.checked_mul(4)?;
    let start = prefix.checked_shl(shift)?;
    let mask = 1u32.checked_shl(shift)?.wrapping_sub(1);
    Some(UnicodeRange {
        start,
        end: start | mask,
    })
}

fn parse_urange_body<'i>(
    input: &mut Parser<'i, '_>,
    after_plus: &str,
    allow_following_end: bool,
) -> ParseResult<'i, UnicodeRange> {
    if let Some((start_raw, end_raw)) = after_plus.split_once('-') {
        let (Some(start), Some(end)) = (parse_urange_hex(start_raw), parse_urange_hex(end_raw))
        else {
            return invalid(input);
        };
        return Ok(UnicodeRange { start, end });
    }
    let wildcards = consume_urange_wildcards(input);
    if wildcards == 0
        && allow_following_end
        && let Ok(end_raw) = input.try_parse(|i| match next_urange_token(i) {
            Ok((
                Token::Number { has_sign: true, .. }
                | Token::Dimension { has_sign: true, .. }
                | Token::Ident(_),
                slice,
            )) if slice.starts_with('-') => Ok(&slice[1..]),
            _ => Err(()),
        })
    {
        let (Some(start), Some(end)) = (parse_urange_hex(after_plus), parse_urange_hex(end_raw))
        else {
            return invalid(input);
        };
        return Ok(UnicodeRange { start, end });
    }
    finish_urange_single_or_wildcard(after_plus, wildcards)
        .ok_or_else(|| input.new_custom_error(()))
}

/// Parses CSS Syntax 3 § 8.1 `<urange>`, skipping comments between component
/// tokens while still forbidding whitespace.
fn parse_urange<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, UnicodeRange> {
    input.expect_ident_matching("u")?;
    let (token, slice) = next_urange_token(input)?;
    match token {
        Token::Delim('+') => {
            let (next_token, next_slice) = next_urange_token(input)?;
            match next_token {
                Token::Ident(_) => parse_urange_body(input, next_slice, false),
                Token::Delim('?') => {
                    let wildcards = consume_urange_wildcards(input).saturating_add(1);
                    finish_urange_single_or_wildcard("", wildcards)
                        .ok_or_else(|| input.new_custom_error(()))
                }
                _ => invalid(input),
            }
        }
        Token::Dimension { has_sign: true, .. } if slice.starts_with('+') => {
            parse_urange_body(input, &slice[1..], false)
        }
        Token::Number { has_sign: true, .. } if slice.starts_with('+') => {
            parse_urange_body(input, &slice[1..], true)
        }
        _ => invalid(input),
    }
}

fn parse_unicode_range_list<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Arc<[UnicodeRange]>> {
    let ranges = input.parse_comma_separated(|item| {
        let range = parse_urange(item)?;
        if range.start > range.end || range.end > MAX_UNICODE_CODE_POINT {
            return invalid(item);
        }
        Ok(range)
    })?;
    Ok(ranges.into())
}

fn parse_display_descriptor<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, FontDisplay> {
    let ident = input.expect_ident()?;
    match_ignore_ascii_case! { ident,
        "auto" => Ok(FontDisplay::Auto),
        "block" => Ok(FontDisplay::Block),
        "swap" => Ok(FontDisplay::Swap),
        "fallback" => Ok(FontDisplay::Fallback),
        "optional" => Ok(FontDisplay::Optional),
        _ => invalid(input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MediaEnvironment;
    use crate::rule_set::RuleSet;
    use crate::stylesheet::{CssRule, InsertRuleError, StyleSheetContents};

    fn parse_single(css: &str, base: Option<&UrlContext>) -> Arc<FontFaceRule> {
        let sheet = StyleSheetContents::parse(css, base.cloned());
        let [CssRule::FontFace(rule)] = sheet.rules() else {
            panic!("expected one @font-face rule for {css:?}");
        };
        rule.clone()
    }

    fn base_context() -> UrlContext {
        UrlContext::of_sheet(url::Url::parse("https://example.com/assets/style.css").unwrap())
    }

    #[test]
    fn parses_all_descriptors_and_serializes_in_declaration_order() {
        let rule = parse_single(
            "@font-face {
                font-family: \"My Sans\";
                src: local(My Sans Regular), url(fonts/my.woff2) format(\"woff2\") tech(variations, features-opentype);
                font-weight: 400 700;
                font-style: oblique 10deg 20deg;
                font-stretch: 75% 125%;
                unicode-range: U+0000-00FF, U+20AC;
                font-display: swap;
                unknown-desc: ignored;
                @media all { .nested {} }
                a { color: red; }
            }",
            None,
        );
        assert!(rule.is_valid());
        assert_eq!(rule.len(), 7);
        assert_eq!(
            (0..8).map(|i| rule.item(i)).collect::<Vec<_>>(),
            [
                Some("font-family"),
                Some("src"),
                Some("font-weight"),
                Some("font-style"),
                Some("font-stretch"),
                Some("unicode-range"),
                Some("font-display"),
                None,
            ]
        );
        assert_eq!(
            rule.css_text(),
            "@font-face { font-family: My Sans; src: local(\"My Sans Regular\"), url(\"fonts/my.woff2\") format(\"woff2\") tech(variations, features-opentype); font-weight: 400 700; font-style: oblique 10deg 20deg; font-stretch: 75% 125%; unicode-range: U+0-FF, U+20AC; font-display: swap; }"
        );

        let empty = parse_single("@font-face {}", None);
        assert!(!empty.is_valid());
        assert!(empty.is_empty());
        assert_eq!(empty.css_text(), "@font-face { }");
        assert!(!parse_single("@font-face { font-family: OnlyFamily; }", None).is_valid());
        assert!(!parse_single("@font-face { src: url(only.woff2); }", None).is_valid());

        // Non-empty prelude and blockless `@font-face;` are rejected.
        assert!(
            StyleSheetContents::parse("@font-face extra {}", None)
                .rules()
                .is_empty()
        );
        assert!(
            StyleSheetContents::parse("@font-face;", None)
                .rules()
                .is_empty()
        );

        // Duplicate declarations overwrite in place without reordering; invalid
        // and `!important` declarations are ignored (including trailing
        // `!important` after a multi-item forgiving `src` list).
        let dup = parse_single(
            "@font-face {
                font-family: First;
                font-display: block;
                font-family: Second;
                font-family: Third !important;
                font-family: 123;
                src: url(a.woff2), url(b.woff2) !important;
            }",
            None,
        );
        assert_eq!(dup.item(0), Some("font-family"));
        assert_eq!(dup.item(1), Some("font-display"));
        assert_eq!(dup.descriptor_value("font-family"), "Second");
        assert_eq!(dup.descriptor_value("src"), "");

        // `!important` on an earlier component of `src` only drops that entry;
        // `!important` inside a quoted URL string stays valid.
        let bang_src = parse_single(
            "@font-face { src: url(drop.woff2) !important, url(\"keep!important.woff2\"); }",
            None,
        );
        assert_eq!(
            bang_src.descriptor_value("src"),
            "url(\"keep!important.woff2\")"
        );
    }

    #[test]
    fn font_family_and_local_reserved_keyword_rules() {
        for quoted in ["\"serif\"", "\"inherit\"", "\"default\"", "\"\""] {
            let rule = parse_single(
                &format!("@font-face {{ font-family: {quoted}; src: local({quoted}); }}"),
                None,
            );
            assert!(rule.family.is_some(), "quoted family {quoted}");
            assert!(rule.src.is_some(), "quoted local {quoted}");
        }
        for css_wide in [
            "initial",
            "inherit",
            "unset",
            "revert",
            "revert-layer",
            "revert-rule",
            "default",
        ] {
            let rule = parse_single(
                &format!("@font-face {{ font-family: {css_wide}; src: local({css_wide}); }}"),
                None,
            );
            assert!(rule.family.is_none(), "single family {css_wide}");
            assert!(rule.src.is_none(), "single local {css_wide}");

            let multi = parse_single(
                &format!(
                    "@font-face {{ font-family: {css_wide} A; src: local(  {css_wide}   A  ); }}"
                ),
                None,
            );
            assert_eq!(
                multi.family.as_deref(),
                Some(format!("{css_wide} A").as_str())
            );
            assert_eq!(
                multi.src.as_deref(),
                Some(&[FontFaceSource::Local(format!("{css_wide} A").into())][..])
            );
        }
        for generic in [
            "serif",
            "sans-serif",
            "monospace",
            "cursive",
            "fantasy",
            "system-ui",
        ] {
            let rule = parse_single(
                &format!("@font-face {{ font-family: {generic}; src: local({generic}); }}"),
                None,
            );
            assert!(rule.family.is_none(), "generic family {generic}");
            assert!(rule.src.is_some(), "local generic {generic}");
        }
        assert!(
            parse_single("@font-face { font-family: A, B; }", None)
                .family
                .is_none()
        );
    }

    #[test]
    fn src_forgiving_list_format_and_tech_support() {
        for valid in [
            "url(\"foo.ttf\")",
            "url(\"foo.ttf\") format(\"collection\")",
            "url(\"foo.ttf\") format(\"opentype\")",
            "url(\"foo.ttf\") format(\"truetype\")",
            "url(\"foo.ttf\") format(\"woff\")",
            "url(\"foo.ttf\") format(\"woff2\")",
            "url(\"foo.ttf\") format(\"woff2-variations\")",
            "url(\"foo.ttf\") format(collection)",
            "url(\"foo.ttf\") format(opentype)",
            "url(\"foo.ttf\") format(truetype)",
            "url(\"foo.ttf\") format(woff)",
            "url(\"foo.ttf\") format(woff2)",
            "url(\"foo.ttf\") format(embedded-opentype)",
            "url(\"foo.ttf\") format(svg)",
            "url(\"foo.ttf\") format(opentype) tech(features-opentype)",
            "/* empty */, local(inherit), url(foo.ttf) format(bad), url(\"ok.woff2\")",
            "url(not valid url/a.ttf), url(\"ok.woff2\")",
            "url(\"ok.woff2\"),",
        ] {
            let rule = parse_single(&format!("@font-face {{ src: {valid}; }}"), None);
            assert!(rule.src.is_some(), "expected valid src: {valid}");
        }

        for invalid in [
            "url(\"foo.ttf\") format()",
            "url(\"foo.ttf\") dummy()",
            "url(\"foo.ttf\") format(\"woff\") dummy()",
            "url(\"foo.ttf\") dummy() format(\"woff\")",
            "url(\"foo.ttf\") format(\"opentype\", \"truetype\")",
            "url(\"foo.ttf\") format(opentype, truetype)",
            "url(\"foo.ttf\") format(opentype truetype)",
            "url(\"foo.ttf\") format(woff2-variations)",
            "url(\"foo.ttf\") format(auto)",
            "url(\"foo.ttf\") format(none)",
            "url(\"foo.ttf\") format(xyzzy)",
            "url(\"foo.ttf\") tech()",
            "url(\"foo.ttf\") tech(\"variations\")",
            "url(\"foo.ttf\") tech(variations palettes)",
            "url(\"foo.ttf\") tech(xyzzy)",
            "url(\"foo.ttf\") tech(variations) format(woff2)",
            "url(\"foo.ttf\") format(woff2) format(woff)",
            "url(\"foo.ttf\") tech(variations) tech(palettes)",
            "local(\"x\") format(woff2)",
            "local(\"x\") tech(variations)",
            "local(), local(initial)",
        ] {
            let rule = parse_single(&format!("@font-face {{ src: {invalid}; }}"), None);
            assert!(rule.src.is_none(), "expected invalid src: {invalid}");
        }

        let tech_case = parse_single(
            "@font-face { src: url(\"c.woff2\") format(WOFF2) tech(color-COLRv0, color-COLRv1, color-CBDT, color-sbix); }",
            None,
        );
        assert_eq!(
            tech_case.descriptor_value("src"),
            "url(\"c.woff2\") format(woff2) tech(color-colrv0, color-colrv1, color-cbdt, color-sbix)"
        );

        for (hint, expected) in [
            ("format(collection)", true),
            ("format(opentype)", true),
            ("format(truetype)", true),
            ("format(woff)", true),
            ("format(woff2)", true),
            ("format(embedded-opentype)", false),
            ("format(svg)", false),
            ("format(\"collection\")", true),
            ("format(\"opentype\")", true),
            ("format(\"truetype\")", true),
            ("format(\"woff\")", true),
            ("format(\"woff2\")", true),
            ("format(\"opentype-variations\")", true),
            ("format(\"truetype-variations\")", true),
            ("format(\"woff-variations\")", true),
            ("format(\"WOFF2-VARIATIONS\")", true),
            ("format(\"embedded-opentype\")", false),
            ("format(\"svg\")", false),
            ("format(\"unknown\")", false),
            ("tech(features-opentype)", true),
            ("tech(features-aat)", true),
            ("tech(variations)", true),
            ("tech(color-COLRv0)", true),
            ("tech(color-COLRv1)", true),
            ("tech(color-sbix)", true),
            ("tech(color-CBDT)", true),
            ("tech(palettes)", false),
            ("tech(color-SVG)", false),
            ("tech(features-graphite)", false),
            ("tech(incremental)", false),
            ("format(woff2) tech(variations, incremental)", false),
            ("format(svg) tech(variations)", false),
        ] {
            let rule = parse_single(&format!("@font-face {{ src: url(f.woff2) {hint}; }}"), None);
            let source = &rule.src.as_deref().unwrap()[0];
            assert_eq!(
                source.is_supported(),
                expected,
                "support mismatch for {hint}"
            );
        }
        assert!(FontFaceSource::Local("Lato".into()).is_supported());
    }

    #[test]
    fn weight_style_stretch_and_font_width_alias() {
        assert_eq!(
            parse_single("@font-face { font-weight: auto; }", None)
                .weight
                .unwrap()
                .normalized_range(),
            None
        );
        assert_eq!(
            parse_single("@font-face { font-weight: normal; }", None)
                .weight
                .unwrap()
                .normalized_range(),
            Some((400.0, 400.0))
        );
        assert_eq!(
            parse_single("@font-face { font-weight: bold; }", None)
                .weight
                .unwrap()
                .normalized_range(),
            Some((700.0, 700.0))
        );
        let rev_weight = parse_single("@font-face { font-weight: 900 100; }", None);
        assert_eq!(rev_weight.descriptor_value("font-weight"), "900 100");
        assert_eq!(
            rev_weight.weight.unwrap().normalized_range(),
            Some((100.0, 900.0))
        );
        assert_eq!(
            parse_single("@font-face { font-weight: 1 1000; }", None)
                .weight
                .unwrap()
                .normalized_range(),
            Some((1.0, 1000.0))
        );
        assert_eq!(
            parse_single("@font-face { font-weight: calc(1500); }", None)
                .descriptor_value("font-weight"),
            "1000"
        );
        for bad in ["0.9", "1000.1", "lighter", "bolder", "400 500 600", "400%"] {
            assert!(
                parse_single(&format!("@font-face {{ font-weight: {bad}; }}"), None)
                    .weight
                    .is_none(),
                "bad weight {bad}"
            );
        }

        assert_eq!(
            parse_single("@font-face { font-style: auto; }", None).descriptor_value("font-style"),
            "auto"
        );
        assert_eq!(
            parse_single("@font-face { font-style: normal; }", None).descriptor_value("font-style"),
            "normal"
        );
        assert_eq!(
            parse_single("@font-face { font-style: italic; }", None).descriptor_value("font-style"),
            "italic"
        );
        let plain_oblique = parse_single("@font-face { font-style: oblique; }", None);
        assert_eq!(plain_oblique.descriptor_value("font-style"), "oblique");
        assert_eq!(
            plain_oblique.style.unwrap().normalized_oblique_range(),
            None
        );
        assert_eq!(
            parse_single("@font-face { font-style: oblique -0deg; }", None)
                .descriptor_value("font-style"),
            "oblique 0deg"
        );
        assert_eq!(
            parse_single(
                "@font-face { font-style: oblique 0.25turn -100grad; }",
                None
            )
            .descriptor_value("font-style"),
            "oblique 90deg -90deg"
        );
        assert_eq!(
            parse_single("@font-face { font-style: oblique 90deg -90deg; }", None)
                .style
                .unwrap()
                .normalized_oblique_range(),
            Some((-90.0, 90.0))
        );
        assert_eq!(
            parse_single("@font-face { font-style: oblique 14deg; }", None)
                .style
                .unwrap()
                .normalized_oblique_range(),
            Some((14.0, 14.0))
        );
        assert_eq!(
            parse_single("@font-face { font-style: oblique calc(120deg); }", None)
                .descriptor_value("font-style"),
            "oblique 90deg"
        );
        for bad in [
            "oblique 0",
            "oblique 90.1deg",
            "oblique -90.1deg",
            "oblique 1deg 2deg 3deg",
            "slanted",
        ] {
            assert!(
                parse_single(&format!("@font-face {{ font-style: {bad}; }}"), None)
                    .style
                    .is_none(),
                "bad style {bad}"
            );
        }

        for desc in ["font-width", "font-stretch"] {
            for valid in ["auto", "normal", "condensed", "0%", "125%", "75% 125%"] {
                let rule = parse_single(&format!("@font-face {{ {desc}: {valid}; }}"), None);
                assert_eq!(rule.descriptor_value("font-stretch"), valid);
                assert_eq!(rule.descriptor_value("font-width"), valid);
            }
            for bad in [
                "-1%",
                "125",
                "condensed expanded normal",
                "normal, expanded",
            ] {
                let rule = parse_single(&format!("@font-face {{ {desc}: {bad}; }}"), None);
                assert_eq!(rule.descriptor_value("font-stretch"), "");
            }
        }
        let alias = parse_single(
            "@font-face { font-stretch: condensed; font-width: expanded; }",
            None,
        );
        assert_eq!(alias.len(), 1);
        assert_eq!(alias.item(0), Some("font-stretch"));
        assert_eq!(alias.descriptor_value("font-stretch"), "expanded");
        assert_eq!(
            alias.stretch.unwrap().normalized_range(),
            Some((125.0, 125.0))
        );

        let rev_stretch = parse_single("@font-face { font-width: 200% 50%; }", None);
        assert_eq!(rev_stretch.descriptor_value("font-stretch"), "200% 50%");
        assert_eq!(
            rev_stretch.stretch.unwrap().normalized_range(),
            Some((50.0, 200.0))
        );
        assert_eq!(
            parse_single("@font-face { font-stretch: auto; }", None)
                .stretch
                .unwrap()
                .normalized_range(),
            None
        );
    }

    #[test]
    fn unicode_range_parsing_serialization_and_merging() {
        for (input, expected) in [
            ("u+abc", "U+ABC"),
            ("u/**/+/**/a/**/?", "U+A0-AF"),
            ("u/**/+0/**/-0a", "U+0-A"),
            ("u/**/+0/**/-1", "U+0-1"),
            ("u+0-ff", "U+0-FF"),
            ("u+1e9a", "U+1E9A"),
            ("u+1e3", "U+1E3"),
            ("u+1e-20", "U+1E-20"),
            ("u+4??", "U+400-4FF"),
            ("u+000000-000001", "U+0-1"),
            ("u+0-10ffff", "U+0-10FFFF"),
            ("u+?????", "U+0-FFFFF"),
        ] {
            let rule = parse_single(&format!("@font-face {{ unicode-range: {input}; }}"), None);
            assert_eq!(rule.descriptor_value("unicode-range"), expected, "{input}");
        }
        for bad in [
            "u+ff-25",
            "u+0-110000",
            "u+110000",
            "u+??????",
            "u+a?a",
            "u+a/**/b",
            "u+0+1",
            "u+0?-0a",
            "u+aaaaaaa",
            "u+efg",
            "u+ abc",
        ] {
            assert!(
                parse_single(&format!("@font-face {{ unicode-range: {bad}; }}"), None)
                    .unicode_range
                    .is_none(),
                "bad unicode-range {bad}"
            );
        }

        let default_rule = parse_single("@font-face {}", None);
        assert_eq!(
            default_rule.normalized_unicode_ranges(),
            vec![UnicodeRange::ALL]
        );

        let merged = parse_single(
            "@font-face { unicode-range: U+20-2F, U+0-10, U+11-1F, U+15-18, U+40; }",
            None,
        );
        assert_eq!(
            merged.descriptor_value("unicode-range"),
            "U+20-2F, U+0-10, U+11-1F, U+15-18, U+40"
        );
        assert_eq!(
            merged.normalized_unicode_ranges(),
            vec![
                UnicodeRange {
                    start: 0,
                    end: 0x2F
                },
                UnicodeRange {
                    start: 0x40,
                    end: 0x40
                },
            ]
        );
    }

    #[test]
    fn font_display_mutation_and_url_resolution() {
        for kw in ["auto", "block", "swap", "fallback", "optional"] {
            let rule = parse_single(
                &format!(
                    "@font-face {{ font-display: {}; }}",
                    kw.to_ascii_uppercase()
                ),
                None,
            );
            assert_eq!(rule.descriptor_value("font-display"), kw);
        }
        assert!(
            parse_single("@font-face { font-display: instant; }", None)
                .display
                .is_none()
        );

        let ctx = base_context();
        let mut rule = (*parse_single(
            "@font-face { font-family: Lato; src: local(Lato), url(fonts/lato.woff2); }",
            Some(&ctx),
        ))
        .clone();
        assert!(!rule.has_unresolved_urls());
        let FontFaceSource::Url { url, .. } = &rule.src.as_deref().unwrap()[1] else {
            panic!("expected url source");
        };
        assert_eq!(url.specified().as_ref(), "fonts/lato.woff2");
        assert_eq!(
            url.absolute().map(Arc::as_ref),
            Some("https://example.com/assets/fonts/lato.woff2")
        );

        assert!(!rule.set_descriptor_resolved("font-display", "swap", "important", || None));
        assert!(!rule.set_descriptor_resolved("unknown", "x", "", || None));
        assert!(rule.set_descriptor_resolved("font-display", "swap", "", || None));
        assert!(!rule.set_descriptor_resolved("font-display", "swap", "", || None));
        assert!(!rule.set_descriptor_resolved("font-display", "invalid", "", || None));
        assert!(rule.set_descriptor_resolved("src", "url(next.woff2)", "", || Some(ctx.clone())));
        assert!(!rule.set_descriptor_resolved("src", "url(next.woff2)", "", || Some(ctx.clone())));
        let FontFaceSource::Url { url, .. } = &rule.src.as_deref().unwrap()[0] else {
            panic!("expected resolved url source");
        };
        assert_eq!(
            url.absolute().map(Arc::as_ref),
            Some("https://example.com/assets/next.woff2")
        );

        // Whitespace-only value removes the descriptor.
        assert!(rule.set_descriptor_resolved("font-display", " \t\n", "", || None));
        assert!(!rule.set_descriptor_resolved("font-display", "", "", || None));
        assert_eq!(
            rule.remove_descriptor("src"),
            ("url(\"next.woff2\")".into(), true)
        );
        assert_eq!(rule.remove_descriptor("src"), (String::new(), false));
        assert_eq!(rule.remove_descriptor("unknown"), (String::new(), false));
        assert_eq!(rule.len(), 1);
        assert_eq!(rule.item(0), Some("font-family"));

        assert_eq!(
            font_face_dashed_descriptor("font-family"),
            Some("font-family")
        );
        assert_eq!(font_face_dashed_descriptor("FONT-FAMILY"), None);
        assert_eq!(font_face_dashed_descriptor("src"), None);
        assert_eq!(font_face_dashed_descriptors().len(), 7);
    }

    #[test]
    fn rule_set_collects_valid_font_faces_across_media_supports_and_layers() {
        let css = "
            @font-face { font-family: MissingSrc; }
            @font-face { src: url(missing-family.woff2); }
            @layer base {
                @font-face { font-family: Brand; src: url(base-400.woff2); font-weight: 400; }
            }
            @media (min-width: 600px) {
                @font-face { font-family: Brand; src: url(wide-700.woff2); font-weight: 700; }
            }
            @supports (display: grid) {
                @font-face { font-family: Icons; src: url(icons.woff2); }
            }
            @supports (not-a-prop: 1) {
                @font-face { font-family: Dropped; src: url(dropped.woff2); }
            }
            @font-face { font-family: Brand; src: url(unlayered.woff2); }
        ";
        let sheet = StyleSheetContents::parse(css, None);
        let narrow = MediaEnvironment::new(400.0, 600.0, 1.0);
        let wide = MediaEnvironment {
            width: 800.0,
            ..narrow
        };

        let mut narrow_set = RuleSet::default();
        narrow_set.add_rules(sheet.rules(), &narrow, 2);
        assert!(narrow_set.has_font_faces());
        let narrow_names: Vec<(&str, u32, bool)> = narrow_set
            .font_faces()
            .iter()
            .map(|entry| {
                (
                    entry.rule.family.as_deref().unwrap(),
                    entry.sheet,
                    entry.local_layer != 0,
                )
            })
            .collect();
        assert_eq!(
            narrow_names,
            [("Brand", 2, true), ("Icons", 2, false), ("Brand", 2, false)]
        );
        assert!(narrow_set.did_media_query_results_change(&wide));

        let mut wide_set = RuleSet::default();
        wide_set.add_rules(sheet.rules(), &wide, 0);
        assert_eq!(wide_set.font_faces().len(), 4);
        assert_eq!(
            wide_set.font_faces()[1]
                .rule
                .descriptor_value("font-weight"),
            "700"
        );

        let only_invalid = StyleSheetContents::parse("@font-face { font-family: X; }", None);
        let mut invalid_set = RuleSet::default();
        invalid_set.add_rules(only_invalid.rules(), &wide, 0);
        assert!(!invalid_set.has_font_faces());

        // Allowed at sheet top level and inside grouping rules, rejected nested inside style rules.
        let inserted = sheet
            .insert_rule("@font-face { font-family: Added; src: url(a.woff2); }", 0)
            .unwrap();
        assert!(matches!(inserted.rules()[0], CssRule::FontFace(_)));
        let media_sheet = StyleSheetContents::parse("@media all {}", None);
        assert!(
            media_sheet.rules()[0]
                .insert_rule("@font-face { font-family: M; }", 0)
                .is_ok()
        );
        let style_sheet = StyleSheetContents::parse(".a {}", None);
        assert_eq!(
            style_sheet.rules()[0]
                .insert_rule_in_context(
                    "@font-face { font-family: N; }",
                    0,
                    crate::NestingContext::STYLE_RULE,
                    None
                )
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
    }
}
