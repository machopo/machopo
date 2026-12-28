//! CSS Properties and Values API Level 1 (`@property`, `CSS.registerProperty()`,
//! syntax grammar parsing, computation-independent initial value validation,
//! typed custom property computation, and document-wide [`PropertyRegistry`];
//! Blink's `CSSSyntaxDefinition`, `StyleRuleProperty`, `PropertyRegistration`,
//! and `PropertyRegistry`).

use std::sync::Arc;

use base::numerics::clamp_floor;
use computed_style::{
    BackgroundImage, ComputedCustomValue, ComputedStyle, CustomTransformOp, GradientItem, ImageUrl,
    LengthPercentage as ComputedLengthPercentage, StyleColor, TypedCustomValue, VariableValue,
};
use cssparser::{
    AtRuleParser, BasicParseErrorKind, CowRcStr, DeclarationParser, ParseError, Parser,
    ParserInput, QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, Token,
    match_ignore_ascii_case, serialize_identifier, serialize_string,
};
use rustc_hash::FxHashMap;

use crate::background::{Angle, Resolution, SpecifiedImage, parse_image_value, url_to_css};
use crate::calc::{Calc, Kind as CalcKind, parse_scalar_calc};
use crate::css_url_data::{CssUrlData, UrlContext};
use crate::effects::{TransformFunction, parse_function as parse_transform_function};
use crate::values::{
    ComputeContext, Length, LengthPercentage as SpecifiedLengthPercentage, LengthUnit, ParseResult,
    SpecifiedColor, parse_style_color, write_number,
};

/// ASCII whitespace per CSS Syntax 3 § 4.2.
#[inline]
const fn is_css_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0C')
}

/// Strips leading and trailing CSS ASCII whitespace.
fn trim_css_whitespace(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0;
    while start < bytes.len() && is_css_whitespace(bytes[start]) {
        start = start.saturating_add(1);
    }
    let mut end = bytes.len();
    while end > start && is_css_whitespace(bytes[end.saturating_sub(1)]) {
        end = end.saturating_sub(1);
    }
    &text[start..end]
}

/// Whether `ident` is a CSS-wide keyword (`initial`, `inherit`, `unset`,
/// `revert`, `revert-layer`).
pub(crate) fn is_css_wide_keyword(ident: &str) -> bool {
    match_ignore_ascii_case! { ident,
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" => true,
        _ => false,
    }
}

/// Whether `ident` is forbidden as a `<custom-ident>` in CSS Properties and
/// Values API Level 1 (CSS-wide keywords plus `default`).
fn is_excluded_custom_ident(ident: &str) -> bool {
    is_css_wide_keyword(ident) || ident.eq_ignore_ascii_case("default")
}

/// Whether `name` is a valid `<custom-property-name>` string (`--` followed by
/// at least one character; CSS Custom Properties 1 § 2).
#[inline]
pub fn is_valid_custom_property_name(name: &str) -> bool {
    name.len() > 2 && name.starts_with("--")
}

// --- Syntax grammar ---------------------------------------------------------

/// The 15 supported CSS Properties and Values API Level 1 `<syntax-type-name>`
/// data types (including `<custom-ident>` and `<string>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxDataType {
    Length,
    Number,
    Percentage,
    LengthPercentage,
    Color,
    Image,
    Url,
    Integer,
    Angle,
    Time,
    Resolution,
    TransformFunction,
    TransformList,
    CustomIdent,
    String,
}

impl SyntaxDataType {
    /// Exact ASCII-case-sensitive lookup per CSS Properties and Values 1 § 2.1.
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "length" => Some(Self::Length),
            "number" => Some(Self::Number),
            "percentage" => Some(Self::Percentage),
            "length-percentage" => Some(Self::LengthPercentage),
            "color" => Some(Self::Color),
            "image" => Some(Self::Image),
            "url" => Some(Self::Url),
            "integer" => Some(Self::Integer),
            "angle" => Some(Self::Angle),
            "time" => Some(Self::Time),
            "resolution" => Some(Self::Resolution),
            "transform-function" => Some(Self::TransformFunction),
            "transform-list" => Some(Self::TransformList),
            "custom-ident" => Some(Self::CustomIdent),
            "string" => Some(Self::String),
            _ => None,
        }
    }
}

/// Repetition multiplier on a syntax component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxMultiplier {
    /// Single value.
    None,
    /// `+`: one or more space-separated values.
    Space,
    /// `#`: one or more comma-separated values.
    Comma,
}

/// Name part of one `<syntax-component>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SyntaxComponentName {
    DataType(SyntaxDataType),
    /// Literal `<custom-ident>` matched case-sensitively (stored unescaped).
    Ident(Arc<str>),
}

/// One `|`-separated branch of a non-universal [`PropertySyntax`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SyntaxComponent {
    pub name: SyntaxComponentName,
    pub multiplier: SyntaxMultiplier,
}

/// Parsed syntax definition for a registered custom property (Blink's
/// `CSSSyntaxDefinition`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PropertySyntax {
    /// Universal syntax `"*"`.
    Universal,
    /// One or more `|`-separated components tried in declaration order.
    Components(Arc<[SyntaxComponent]>),
}

impl PropertySyntax {
    /// Parses a CSS Properties and Values 1 syntax string (CSS Properties and
    /// Values API Level 1 § 2.1.1).
    pub fn parse(text: &str) -> Option<Self> {
        let trimmed = trim_css_whitespace(text);
        if trimmed == "*" {
            return Some(Self::Universal);
        }
        if trimmed.is_empty() {
            return None;
        }

        let mut components = Vec::new();
        let mut rest = trimmed;
        loop {
            rest = strip_leading_whitespace(rest);
            if rest.is_empty() {
                return None;
            }
            let (name, after_name) = if let Some(after_lt) = rest.strip_prefix('<') {
                let close = after_lt.find('>')?;
                let type_name = &after_lt[..close];
                let data_type = SyntaxDataType::from_name(type_name)?;
                (
                    SyntaxComponentName::DataType(data_type),
                    &after_lt[close.saturating_add(1)..],
                )
            } else {
                // Comments are not valid inside syntax strings.
                if rest.starts_with("/*") {
                    return None;
                }
                let (ident, consumed) = consume_syntax_ident(rest)?;
                if is_excluded_custom_ident(&ident) {
                    return None;
                }
                (SyntaxComponentName::Ident(ident), &rest[consumed..])
            };

            // Multiplier must immediately follow the component name with no
            // intervening whitespace.
            let (multiplier, after_mult) = if let Some(tail) = after_name.strip_prefix('+') {
                (SyntaxMultiplier::Space, tail)
            } else if let Some(tail) = after_name.strip_prefix('#') {
                (SyntaxMultiplier::Comma, tail)
            } else {
                (SyntaxMultiplier::None, after_name)
            };

            // CSS Properties and Values 1 § 2.1: `<transform-list>` cannot be
            // multiplied (`+` or `#`).
            if multiplier != SyntaxMultiplier::None
                && matches!(
                    name,
                    SyntaxComponentName::DataType(SyntaxDataType::TransformList)
                )
            {
                return None;
            }

            components.push(SyntaxComponent { name, multiplier });

            rest = strip_leading_whitespace(after_mult);
            if rest.is_empty() {
                break;
            }
            rest = rest.strip_prefix('|')?;
        }

        Some(Self::Components(components.into()))
    }

    /// Whether this syntax is the universal `*` syntax.
    #[inline]
    pub fn is_universal(&self) -> bool {
        matches!(self, Self::Universal)
    }

    /// The components of a non-universal syntax, or `None` for `*`.
    #[inline]
    pub fn components(&self) -> Option<&[SyntaxComponent]> {
        match self {
            Self::Universal => None,
            Self::Components(items) => Some(items),
        }
    }
}

fn strip_leading_whitespace(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && is_css_whitespace(bytes[i]) {
        i = i.saturating_add(1);
    }
    &text[i..]
}

/// Consumes a single CSS `<ident-token>` at the start of `text`, returning its
/// unescaped string and byte length consumed.
fn consume_syntax_ident(text: &str) -> Option<(Arc<str>, usize)> {
    let mut input = ParserInput::new(text);
    let mut parser = Parser::new(&mut input);
    let ident = match parser.next_including_whitespace_and_comments().ok()? {
        Token::Ident(ident) => Arc::<str>::from(ident.as_ref()),
        _ => return None,
    };
    let consumed = parser.position().byte_index();
    Some((ident, consumed))
}

// --- Specified & computed typed custom property values ----------------------

/// A `<number>`, `<percentage>`, `<time>`, or `<resolution>` specified value:
/// either a literal scalar or a preserved `Calc` expression (e.g.
/// `calc(15 + (sign(100vh - 10px) * 5))`).
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedScalar {
    Value(f32),
    Calc(Arc<Calc>),
}

impl SpecifiedScalar {
    fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Value(_) => false,
            Self::Calc(calc) => calc.any_unit(pred),
        }
    }
}

/// An `<integer>` specified value: either a literal integer or a preserved
/// `Calc` expression rounded at computed-value time.
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedInteger {
    Value(i32),
    Calc(Arc<Calc>),
}

impl SpecifiedInteger {
    fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Value(_) => false,
            Self::Calc(calc) => calc.any_unit(pred),
        }
    }

    fn compute(&self, cx: &ComputeContext<'_>) -> i32 {
        match self {
            Self::Value(v) => *v,
            Self::Calc(calc) => clamp_floor(calc.compute_number(cx) + 0.5),
        }
    }
}

/// An `<angle>` specified value: either a literal `<angle>` or a preserved
/// `Calc` expression.
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedAngle {
    Angle(Angle),
    Calc(Arc<Calc>),
}

impl SpecifiedAngle {
    fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Angle(_) => false,
            Self::Calc(calc) => calc.any_unit(pred),
        }
    }

    fn compute_deg(&self, cx: &ComputeContext<'_>) -> f32 {
        match self {
            Self::Angle(angle) => angle.degrees(),
            Self::Calc(calc) => calc.compute_angle(cx),
        }
    }
}

/// One parsed item matching a [`SyntaxComponentName`].
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedCustomAtom {
    Length(Length),
    Number(SpecifiedScalar),
    Percentage(SpecifiedScalar),
    LengthPercentage(SpecifiedLengthPercentage),
    Color(SpecifiedColor),
    Image(SpecifiedImage),
    Url(CssUrlData),
    Integer(SpecifiedInteger),
    Angle(SpecifiedAngle),
    /// Canonical seconds (`s`) or preserved `Calc`.
    Time(SpecifiedScalar),
    /// Canonical `dppx` or preserved `Calc`.
    Resolution(SpecifiedScalar),
    TransformFunction(TransformFunction),
    TransformList(Arc<[TransformFunction]>),
    CustomIdent(Arc<str>),
    String(Arc<str>),
}

impl SpecifiedCustomAtom {
    /// Whether any length unit inside this atom satisfies `pred`.
    pub fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Length(len) => len.any_unit(pred),
            Self::Number(s) | Self::Percentage(s) | Self::Time(s) | Self::Resolution(s) => {
                s.any_unit(pred)
            }
            Self::LengthPercentage(lp) => lp.any_unit(pred),
            Self::Color(color) => color.any_unit(pred),
            Self::Image(image) => image.any_unit(pred),
            Self::Integer(int) => int.any_unit(pred),
            Self::Angle(angle) => angle.any_unit(pred),
            Self::TransformFunction(func) => func.any_unit(pred),
            Self::TransformList(list) => list.iter().any(|f| f.any_unit(pred)),
            Self::Url(_) | Self::CustomIdent(_) | Self::String(_) => false,
        }
    }

    /// Whether computing this atom depends on `color-scheme` or system colors.
    pub fn uses_color_scheme(&self) -> bool {
        match self {
            Self::Color(color) => color.uses_color_scheme(),
            Self::Image(image) => image.uses_color_scheme(),
            _ => false,
        }
    }

    /// Whether this atom contains an unresolved `url()`.
    pub fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::Url(url) => !url.is_resolved(),
            Self::Image(image) => image.has_unresolved_urls(),
            _ => false,
        }
    }

    /// Resolves any relative `url()` inside this atom against `context`.
    pub fn resolve_urls(&mut self, context: &UrlContext) {
        match self {
            Self::Url(url) => url.resolve(context),
            Self::Image(image) => {
                for url in image.urls_mut() {
                    url.resolve(context);
                }
            }
            _ => {}
        }
    }

    /// Computes this atom into its typed value and appends its canonical CSS
    /// computed serialization to `css`.
    fn compute_into(&self, cx: &ComputeContext<'_>, css: &mut String) -> ComputedCustomValue {
        match self {
            Self::Length(len) => {
                let px = normalize_zero(len.to_px(cx));
                crate::computed::px_to_css(px, css);
                ComputedCustomValue::Length(px)
            }
            Self::Number(scalar) => {
                let n = normalize_zero(match scalar {
                    SpecifiedScalar::Value(v) => *v,
                    SpecifiedScalar::Calc(calc) => calc.compute_number(cx),
                });
                write_number(css, n.into());
                ComputedCustomValue::Number(n)
            }
            Self::Percentage(scalar) => {
                let pct = normalize_zero(match scalar {
                    SpecifiedScalar::Value(v) => *v,
                    SpecifiedScalar::Calc(calc) => calc.compute_percent(cx),
                });
                write_number(css, pct.into());
                css.push('%');
                ComputedCustomValue::Percentage(pct)
            }
            Self::LengthPercentage(lp) => {
                let computed: ComputedLengthPercentage = lp.compute(cx);
                crate::computed::length_percentage(&computed, css);
                ComputedCustomValue::LengthPercentage(computed)
            }
            Self::Color(color) => {
                let computed: StyleColor = color.compute(cx);
                crate::color::write_style_color_computed(css, &computed);
                ComputedCustomValue::Color(computed)
            }
            Self::Image(image) => {
                let computed: BackgroundImage = image.compute(cx);
                crate::background::image_to_css(None, &computed, css);
                ComputedCustomValue::Image(computed)
            }
            Self::Url(url) => {
                let computed = ImageUrl {
                    url: url.computed(),
                    referrer: url.referrer().cloned(),
                    referrer_policy: url.referrer_policy(),
                    origin_clean: url.origin_clean(),
                };
                url_to_css(&computed.url, css);
                ComputedCustomValue::Url(computed)
            }
            Self::Integer(int) => {
                let v = int.compute(cx);
                css.push_str(&v.to_string());
                ComputedCustomValue::Integer(v)
            }
            Self::Angle(angle) => {
                let deg = normalize_zero(angle.compute_deg(cx));
                write_number(css, deg.into());
                css.push_str("deg");
                ComputedCustomValue::Angle(deg)
            }
            Self::Time(scalar) => {
                let secs = normalize_zero(match scalar {
                    SpecifiedScalar::Value(v) => *v,
                    SpecifiedScalar::Calc(calc) => calc.compute_number(cx),
                });
                write_number(css, secs.into());
                css.push('s');
                ComputedCustomValue::Time(secs)
            }
            Self::Resolution(scalar) => {
                let dppx = normalize_zero(match scalar {
                    SpecifiedScalar::Value(v) => v.max(0.0),
                    SpecifiedScalar::Calc(calc) => calc.compute_resolution(cx),
                });
                write_number(css, dppx.into());
                css.push_str("dppx");
                ComputedCustomValue::Resolution(dppx)
            }
            Self::TransformFunction(func) => {
                func.to_computed_css(cx, css);
                ComputedCustomValue::TransformFunction(CustomTransformOp {
                    kind: func.kind(),
                    op: func.compute_one(cx),
                })
            }
            Self::TransformList(list) => {
                let mut ops = Vec::with_capacity(list.len());
                for (i, func) in list.iter().enumerate() {
                    if i > 0 {
                        css.push(' ');
                    }
                    func.to_computed_css(cx, css);
                    ops.push(CustomTransformOp {
                        kind: func.kind(),
                        op: func.compute_one(cx),
                    });
                }
                ComputedCustomValue::TransformList(ops.into())
            }
            Self::CustomIdent(ident) => {
                let _ = serialize_identifier(ident, css);
                ComputedCustomValue::CustomIdent(Arc::clone(ident))
            }
            Self::String(text) => {
                let _ = serialize_string(text, css);
                ComputedCustomValue::String(Arc::clone(text))
            }
        }
    }
}

#[inline]
fn normalize_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

/// Parsed specified value matching a non-universal [`PropertySyntax`].
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedCustomValue {
    Single(SpecifiedCustomAtom),
    SpaceList(Arc<[SpecifiedCustomAtom]>),
    CommaList(Arc<[SpecifiedCustomAtom]>),
}

impl SpecifiedCustomValue {
    /// Parses `text` against a non-universal `syntax` (CSS Properties and
    /// Values 1 § 2.1).
    pub fn parse_for_syntax(text: &str, syntax: &PropertySyntax) -> Option<Self> {
        let components = syntax.components()?;
        for component in components {
            let mut input = ParserInput::new(text);
            let mut parser = Parser::new(&mut input);
            if let Ok(value) = parse_for_component(&mut parser, component)
                && parser.expect_exhausted().is_ok()
            {
                return Some(value);
            }
        }
        None
    }

    /// Whether any length unit inside this value satisfies `pred`.
    pub fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Single(atom) => atom.any_unit(pred),
            Self::SpaceList(items) | Self::CommaList(items) => {
                items.iter().any(|item| item.any_unit(pred))
            }
        }
    }

    /// Whether this value is computationally independent per CSS Properties and
    /// Values 1 § 2.4 (no font-relative or container-query-relative units).
    pub fn is_computationally_independent(&self) -> bool {
        !self.any_unit(|u| !u.is_computationally_independent())
    }

    /// Whether computing this value depends on `color-scheme` or system colors.
    pub fn uses_color_scheme(&self) -> bool {
        match self {
            Self::Single(atom) => atom.uses_color_scheme(),
            Self::SpaceList(items) | Self::CommaList(items) => {
                items.iter().any(SpecifiedCustomAtom::uses_color_scheme)
            }
        }
    }

    /// Whether computing this value depends on viewport dimensions.
    pub fn uses_viewport_units(&self) -> bool {
        self.any_unit(LengthUnit::is_viewport)
    }

    /// Whether computing this value depends on the element's own `font-size`
    /// (`em`, `ex`, `cap`, `ch`, `ic`, `lh`).
    pub fn uses_local_font_size(&self) -> bool {
        self.any_unit(|u| {
            matches!(
                u,
                LengthUnit::Em
                    | LengthUnit::Ex
                    | LengthUnit::Cap
                    | LengthUnit::Ch
                    | LengthUnit::Ic
                    | LengthUnit::Lh
            )
        })
    }

    /// Whether computing this value depends on the element's own
    /// `FontDescription` glyph metrics (`ex`, `cap`, `ch`, `ic`, `lh`).
    pub fn uses_local_font_metrics(&self) -> bool {
        self.any_unit(|u| {
            matches!(
                u,
                LengthUnit::Ex | LengthUnit::Cap | LengthUnit::Ch | LengthUnit::Ic | LengthUnit::Lh
            )
        })
    }

    /// Whether computing this value depends on the element's own `line-height`
    /// (`lh`).
    pub fn uses_local_line_height(&self) -> bool {
        self.any_unit(|u| matches!(u, LengthUnit::Lh))
    }

    /// Whether computing this value depends on `:root`'s `font-size`
    /// (`rem`, `rex`, `rcap`, `rch`, `ric`, `rlh`).
    pub fn uses_root_font_size(&self) -> bool {
        self.any_unit(|u| {
            matches!(
                u,
                LengthUnit::Rem
                    | LengthUnit::Rex
                    | LengthUnit::Rcap
                    | LengthUnit::Rch
                    | LengthUnit::Ric
                    | LengthUnit::Rlh
            )
        })
    }

    /// Whether computing this value depends on `:root`'s `FontDescription`
    /// glyph metrics (`rex`, `rcap`, `rch`, `ric`, `rlh`).
    pub fn uses_root_font_metrics(&self) -> bool {
        self.any_unit(|u| {
            matches!(
                u,
                LengthUnit::Rex
                    | LengthUnit::Rcap
                    | LengthUnit::Rch
                    | LengthUnit::Ric
                    | LengthUnit::Rlh
            )
        })
    }

    /// Whether computing this value depends on `:root`'s `line-height` (`rlh`).
    pub fn uses_root_line_height(&self) -> bool {
        self.any_unit(|u| matches!(u, LengthUnit::Rlh))
    }

    /// Whether this value contains any unresolved `url()`.
    pub fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::Single(atom) => atom.has_unresolved_urls(),
            Self::SpaceList(items) | Self::CommaList(items) => {
                items.iter().any(SpecifiedCustomAtom::has_unresolved_urls)
            }
        }
    }

    /// Resolves any relative `url()` inside this value against `context`.
    pub fn resolve_urls(&mut self, context: &UrlContext) {
        match self {
            Self::Single(atom) => atom.resolve_urls(context),
            Self::SpaceList(items) | Self::CommaList(items) => {
                for atom in Arc::make_mut(items) {
                    atom.resolve_urls(context);
                }
            }
        }
    }

    /// Whether this value can be statically computed and cached once at
    /// registration time without depending on viewport, `color-scheme`, or
    /// unresolved URLs.
    pub fn can_cache_statically(&self) -> bool {
        !self.uses_viewport_units() && !self.uses_color_scheme() && !self.has_unresolved_urls()
    }

    /// Computes this specified value against `cx`, returning both the strongly
    /// typed [`ComputedCustomValue`] and its cached canonical CSS string.
    pub fn compute(&self, cx: &ComputeContext<'_>) -> TypedCustomValue {
        let mut css = String::new();
        let value = match self {
            Self::Single(atom) => atom.compute_into(cx, &mut css),
            Self::SpaceList(items) => {
                let mut computed = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        css.push(' ');
                    }
                    computed.push(item.compute_into(cx, &mut css));
                }
                ComputedCustomValue::SpaceList(computed.into())
            }
            Self::CommaList(items) => {
                let mut computed = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        css.push_str(", ");
                    }
                    computed.push(item.compute_into(cx, &mut css));
                }
                ComputedCustomValue::CommaList(computed.into())
            }
        };
        TypedCustomValue::new(value, css.into())
    }
}

fn parse_for_component<'i>(
    input: &mut Parser<'i, '_>,
    component: &SyntaxComponent,
) -> ParseResult<'i, SpecifiedCustomValue> {
    match component.multiplier {
        SyntaxMultiplier::None => {
            let atom = parse_atom(input, &component.name)?;
            Ok(SpecifiedCustomValue::Single(atom))
        }
        SyntaxMultiplier::Space => {
            let mut items = vec![parse_atom(input, &component.name)?];
            while !input.is_exhausted() {
                items.push(parse_atom(input, &component.name)?);
            }
            Ok(SpecifiedCustomValue::SpaceList(items.into()))
        }
        SyntaxMultiplier::Comma => {
            let items = input.parse_comma_separated(|i| parse_atom(i, &component.name))?;
            Ok(SpecifiedCustomValue::CommaList(items.into()))
        }
    }
}

fn parse_atom<'i>(
    input: &mut Parser<'i, '_>,
    name: &SyntaxComponentName,
) -> ParseResult<'i, SpecifiedCustomAtom> {
    match name {
        SyntaxComponentName::Ident(expected) => {
            let ident = input.expect_ident()?;
            if ident.as_ref() == expected.as_ref() {
                Ok(SpecifiedCustomAtom::CustomIdent(Arc::clone(expected)))
            } else {
                Err(input.new_custom_error(()))
            }
        }
        SyntaxComponentName::DataType(data_type) => parse_data_type_atom(input, *data_type),
    }
}

fn parse_data_type_atom<'i>(
    input: &mut Parser<'i, '_>,
    data_type: SyntaxDataType,
) -> ParseResult<'i, SpecifiedCustomAtom> {
    match data_type {
        SyntaxDataType::Length => Length::parse(input, true).map(SpecifiedCustomAtom::Length),
        SyntaxDataType::Number => {
            if let Ok(calc) = input.try_parse(|i| parse_scalar_calc(i, CalcKind::Number)) {
                return Ok(SpecifiedCustomAtom::Number(SpecifiedScalar::Calc(calc)));
            }
            let value = input.expect_number()?;
            Ok(SpecifiedCustomAtom::Number(SpecifiedScalar::Value(value)))
        }
        SyntaxDataType::Percentage => {
            if let Ok(calc) = input.try_parse(|i| parse_scalar_calc(i, CalcKind::Percent)) {
                return Ok(SpecifiedCustomAtom::Percentage(SpecifiedScalar::Calc(calc)));
            }
            let location = input.current_source_location();
            match *input.next()? {
                Token::Percentage { unit_value, .. } => Ok(SpecifiedCustomAtom::Percentage(
                    SpecifiedScalar::Value(unit_value * 100.0),
                )),
                _ => Err(location.new_custom_error(())),
            }
        }
        SyntaxDataType::LengthPercentage => {
            SpecifiedLengthPercentage::parse(input, true).map(SpecifiedCustomAtom::LengthPercentage)
        }
        SyntaxDataType::Color => parse_style_color(input).map(SpecifiedCustomAtom::Color),
        SyntaxDataType::Image => parse_image_value(input, true).map(SpecifiedCustomAtom::Image),
        SyntaxDataType::Url => crate::svg::parse_url(input).map(SpecifiedCustomAtom::Url),
        SyntaxDataType::Integer => {
            if let Ok(calc) = input.try_parse(|i| parse_scalar_calc(i, CalcKind::Number)) {
                return Ok(SpecifiedCustomAtom::Integer(SpecifiedInteger::Calc(calc)));
            }
            let value = input.expect_integer()?;
            Ok(SpecifiedCustomAtom::Integer(SpecifiedInteger::Value(value)))
        }
        SyntaxDataType::Angle => {
            if let Ok(calc) = input.try_parse(|i| parse_scalar_calc(i, CalcKind::Angle)) {
                return Ok(SpecifiedCustomAtom::Angle(SpecifiedAngle::Calc(calc)));
            }
            Angle::parse(input).map(|a| SpecifiedCustomAtom::Angle(SpecifiedAngle::Angle(a)))
        }
        SyntaxDataType::Time => {
            if let Ok(calc) = input.try_parse(|i| parse_scalar_calc(i, CalcKind::Time)) {
                return Ok(SpecifiedCustomAtom::Time(SpecifiedScalar::Calc(calc)));
            }
            let location = input.current_source_location();
            match *input.next()? {
                Token::Dimension {
                    value, ref unit, ..
                } => {
                    let seconds = match_ignore_ascii_case! { unit,
                        "s" => value,
                        "ms" => value / 1000.0,
                        _ => return Err(location.new_custom_error(())),
                    };
                    Ok(SpecifiedCustomAtom::Time(SpecifiedScalar::Value(seconds)))
                }
                _ => Err(location.new_custom_error(())),
            }
        }
        SyntaxDataType::Resolution => {
            if let Ok(calc) = input.try_parse(|i| parse_scalar_calc(i, CalcKind::Resolution)) {
                return Ok(SpecifiedCustomAtom::Resolution(SpecifiedScalar::Calc(calc)));
            }
            Resolution::parse(input)
                .map(|r| SpecifiedCustomAtom::Resolution(SpecifiedScalar::Value(r.dppx())))
        }
        SyntaxDataType::TransformFunction => {
            parse_transform_function(input).map(SpecifiedCustomAtom::TransformFunction)
        }
        SyntaxDataType::TransformList => {
            let mut functions = vec![parse_transform_function(input)?];
            while let Ok(func) = input.try_parse(parse_transform_function) {
                functions.push(func);
            }
            Ok(SpecifiedCustomAtom::TransformList(functions.into()))
        }
        SyntaxDataType::CustomIdent => {
            let ident = input.expect_ident()?;
            if is_excluded_custom_ident(ident) {
                return Err(input.new_custom_error(()));
            }
            Ok(SpecifiedCustomAtom::CustomIdent(Arc::from(ident.as_ref())))
        }
        SyntaxDataType::String => {
            let s = input.expect_string()?;
            Ok(SpecifiedCustomAtom::String(Arc::from(s.as_ref())))
        }
    }
}

/// Validates a universal (`*`) `initial-value` token sequence (CSS Properties
/// and Values 1 § 2.3 & CSS Syntax 3 `<declaration-value>`): rejects
/// CSS-wide keywords, `var()` substitution functions, bad string/url tokens,
/// mismatched brackets, and top-level `;` or `!`.
pub fn is_valid_universal_initial_value(raw: &str) -> bool {
    let mut input = ParserInput::new(raw);
    let mut parser = Parser::new(&mut input);

    // Reject a standalone CSS-wide keyword (ignoring surrounding whitespace
    // and comments).
    let state = parser.state();
    if let Ok(ident) = parser.expect_ident_cloned()
        && parser.expect_exhausted().is_ok()
        && is_css_wide_keyword(&ident)
    {
        return false;
    }
    parser.reset(&state);

    validate_declaration_tokens(&mut parser, true)
}

fn validate_declaration_tokens(parser: &mut Parser<'_, '_>, top_level: bool) -> bool {
    while let Ok(token) = parser.next_including_whitespace_and_comments() {
        match token {
            Token::BadString(_)
            | Token::BadUrl(_)
            | Token::CloseParenthesis
            | Token::CloseSquareBracket
            | Token::CloseCurlyBracket => return false,
            Token::Semicolon | Token::Delim('!') if top_level => return false,
            Token::Function(name) if name.eq_ignore_ascii_case("var") => return false,
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                let ok = parser
                    .parse_nested_block(|nested| {
                        if validate_declaration_tokens(nested, false) {
                            Ok(())
                        } else {
                            Err(nested.new_custom_error::<(), ()>(()))
                        }
                    })
                    .is_ok();
                if !ok {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

// --- PropertyRegistration & PropertyRule ------------------------------------

/// Validation errors returned when creating a [`PropertyRegistration`] for
/// `CSS.registerProperty()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyRegistrationError {
    /// `name` is not a valid `<custom-property-name>` (`--` plus >= 1 char).
    InvalidName,
    /// `syntax` is not a valid CSS Properties and Values 1 syntax string.
    InvalidSyntax,
    /// `initialValue` was omitted for a non-universal syntax.
    MissingInitialValue,
    /// `initialValue` does not match `syntax` or is not computationally
    /// independent.
    InvalidInitialValue,
}

/// Validated initial value of a registered custom property.
#[derive(Debug, Clone, PartialEq)]
pub enum RegisteredInitialValue {
    /// Universal `*` with omitted `initial-value`: guaranteed-invalid.
    GuaranteedInvalid,
    /// Universal `*` with an explicit token sequence.
    Universal(Arc<str>),
    /// Non-universal syntax: validated specified value plus pre-cached static
    /// computed value when independent of viewport, `color-scheme`, and
    /// unresolved URLs.
    Typed {
        specified: SpecifiedCustomValue,
        static_computed: Option<Arc<TypedCustomValue>>,
    },
}

impl RegisteredInitialValue {
    /// Evaluates this initial value into a [`VariableValue`] for `cx`, using
    /// the pre-cached static `Arc` when available.
    pub fn compute(&self, cx: &ComputeContext<'_>) -> Option<VariableValue> {
        match self {
            Self::GuaranteedInvalid => None,
            Self::Universal(raw) => Some(VariableValue::Raw(Arc::clone(raw))),
            Self::Typed {
                specified,
                static_computed,
            } => {
                if let Some(cached) = static_computed {
                    Some(VariableValue::Typed(Arc::clone(cached)))
                } else {
                    Some(VariableValue::Typed(Arc::new(specified.compute(cx))))
                }
            }
        }
    }

    /// Whether this initial value contains unresolved relative URLs.
    pub fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::GuaranteedInvalid | Self::Universal(_) => false,
            Self::Typed { specified, .. } => specified.has_unresolved_urls(),
        }
    }

    /// Resolves any relative URLs against `context` and refreshes the static
    /// pre-cache when applicable.
    pub fn resolve_urls(&mut self, context: &UrlContext) {
        if let Self::Typed {
            specified,
            static_computed,
        } = self
        {
            specified.resolve_urls(context);
            *static_computed = make_static_cache(specified);
        }
    }
}

fn make_static_cache(specified: &SpecifiedCustomValue) -> Option<Arc<TypedCustomValue>> {
    specified.can_cache_statically().then(|| {
        let cx = ComputeContext::plain(16.0);
        Arc::new(specified.compute(&cx))
    })
}

/// Immutable registration record for one custom property (from either
/// `@property` or `CSS.registerProperty()`).
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyRegistration {
    pub name: Arc<str>,
    pub syntax: PropertySyntax,
    pub inherits: bool,
    pub initial_value: RegisteredInitialValue,
}

impl PropertyRegistration {
    /// Validates and constructs a [`PropertyRegistration`] from raw inputs
    /// (used by `CSS.registerProperty()` and `@property`).
    pub fn new(
        name: &str,
        syntax_text: &str,
        inherits: bool,
        initial_value: Option<&str>,
        url_context: Option<&UrlContext>,
    ) -> Result<Self, PropertyRegistrationError> {
        if !is_valid_custom_property_name(name) {
            return Err(PropertyRegistrationError::InvalidName);
        }
        let syntax =
            PropertySyntax::parse(syntax_text).ok_or(PropertyRegistrationError::InvalidSyntax)?;

        let initial_value = if syntax.is_universal() {
            match initial_value {
                None => RegisteredInitialValue::GuaranteedInvalid,
                Some(raw) => {
                    if !is_valid_universal_initial_value(raw) {
                        return Err(PropertyRegistrationError::InvalidInitialValue);
                    }
                    RegisteredInitialValue::Universal(Arc::from(raw))
                }
            }
        } else {
            let raw = initial_value.ok_or(PropertyRegistrationError::MissingInitialValue)?;
            let mut specified = SpecifiedCustomValue::parse_for_syntax(raw, &syntax)
                .ok_or(PropertyRegistrationError::InvalidInitialValue)?;
            if !specified.is_computationally_independent() {
                return Err(PropertyRegistrationError::InvalidInitialValue);
            }
            if let Some(ctx) = url_context {
                specified.resolve_urls(ctx);
            }
            let static_computed = make_static_cache(&specified);
            RegisteredInitialValue::Typed {
                specified,
                static_computed,
            }
        };

        Ok(Self {
            name: Arc::from(name),
            syntax,
            inherits,
            initial_value,
        })
    }

    /// Computes this property's registered initial value in `cx`.
    pub fn compute_initial(&self, cx: &ComputeContext<'_>) -> Option<VariableValue> {
        self.initial_value.compute(cx)
    }

    /// Whether this registration defines a non-guaranteed-invalid initial value
    /// (enumerated by `getComputedStyle()` when unset on an element).
    #[inline]
    pub fn has_initial_value(&self) -> bool {
        !matches!(
            self.initial_value,
            RegisteredInitialValue::GuaranteedInvalid
        )
    }

    /// Whether this registration's initial value depends on viewport units.
    pub fn initial_uses_viewport_units(&self) -> bool {
        matches!(
            &self.initial_value,
            RegisteredInitialValue::Typed { specified, .. } if specified.uses_viewport_units()
        )
    }

    /// Whether this registration's initial value depends on `color-scheme`.
    pub fn initial_uses_color_scheme(&self) -> bool {
        matches!(
            &self.initial_value,
            RegisteredInitialValue::Typed { specified, .. } if specified.uses_color_scheme()
        )
    }
}

/// A validated `@property <custom-property-name> { ... }` rule (CSS Properties
/// and Values API Level 1 § 3; Blink's `StyleRuleProperty`).
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyRule {
    /// Custom property name (unescaped, starts with `--`, length > 2).
    pub name: Arc<str>,
    /// Raw `syntax` descriptor string as written (unescaped string contents,
    /// preserving whitespace for `CSSPropertyRule.syntax`).
    pub syntax_text: Arc<str>,
    /// `inherits` descriptor (`true` or `false`).
    pub inherits: bool,
    /// Authored `initial-value` descriptor text for `CSSPropertyRule.initialValue`
    /// (`None` when omitted, yielding `null` in CSSOM).
    pub initial_value_text: Option<Arc<str>>,
    /// Validated registration payload.
    pub registration: Arc<PropertyRegistration>,
}

impl PropertyRule {
    /// Parses the declaration block of `@property <name> { ... }`. Returns
    /// `None` if any required descriptor is missing or invalid (causing the
    /// `@property` rule to be ignored at parse time per CSS Properties and
    /// Values 1).
    pub(crate) fn parse_block(name: Arc<str>, input: &mut Parser<'_, '_>) -> Option<Self> {
        let mut parser = PropertyDescriptorParser::default();
        for _ in RuleBodyParser::new(input, &mut parser) {}

        let syntax_text = parser.syntax?;
        let inherits = parser.inherits?;
        let initial_value_text = parser.initial_value;

        let registration = PropertyRegistration::new(
            &name,
            &syntax_text,
            inherits,
            initial_value_text.as_deref(),
            None,
        )
        .ok()?;

        Some(Self {
            name,
            syntax_text,
            inherits,
            initial_value_text,
            registration: Arc::new(registration),
        })
    }

    /// `CSSPropertyRule.cssText` per CSS Properties and Values 1 § 3.2:
    /// `@property <escaped-name> { syntax: "<escaped-syntax>"; inherits: <bool>; [initial-value: <value>; ]}`.
    pub fn css_text(&self) -> String {
        let mut out = String::from("@property ");
        let _ = serialize_identifier(&self.name, &mut out);
        out.push_str(" { syntax: ");
        let _ = serialize_string(&self.syntax_text, &mut out);
        out.push_str("; inherits: ");
        out.push_str(if self.inherits { "true" } else { "false" });
        if let Some(initial) = &self.initial_value_text {
            out.push_str("; initial-value:");
            if !initial.is_empty() {
                out.push(' ');
                out.push_str(initial);
            }
        }
        out.push_str("; }");
        out
    }

    /// Whether this rule's `initial-value` contains an unresolved `url()`.
    pub fn has_unresolved_urls(&self) -> bool {
        self.registration.initial_value.has_unresolved_urls()
    }

    /// Resolves any relative `url()` in this rule's `initial-value` against
    /// `context` (its owning stylesheet's base URL).
    pub fn resolve_urls(&mut self, context: &UrlContext) {
        if self.has_unresolved_urls() {
            Arc::make_mut(&mut self.registration)
                .initial_value
                .resolve_urls(context);
        }
    }
}

#[derive(Default)]
struct PropertyDescriptorParser {
    syntax: Option<Arc<str>>,
    inherits: Option<bool>,
    initial_value: Option<Arc<str>>,
}

impl<'i> DeclarationParser<'i> for PropertyDescriptorParser {
    type Declaration = ();
    type Error = ();

    fn parse_value<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
        _declaration_start: &cssparser::ParserState,
    ) -> Result<Self::Declaration, ParseError<'i, Self::Error>> {
        match_ignore_ascii_case! { &name,
            "syntax" => {
                let s = input.expect_string()?.clone();
                input.expect_exhausted()?;
                self.syntax = Some(Arc::from(s.as_ref()));
                Ok(())
            },
            "inherits" => {
                let ident = input.expect_ident()?.clone();
                let value = match_ignore_ascii_case! { &ident,
                    "true" => true,
                    "false" => false,
                    _ => return Err(input.new_custom_error(())),
                };
                input.expect_exhausted()?;
                self.inherits = Some(value);
                Ok(())
            },
            "initial-value" => {
                let start = input.position();
                // Reject `!important` on descriptor declarations.
                while let Ok(token) = input.next_including_whitespace_and_comments() {
                    if matches!(token, Token::Delim('!'))
                        && input
                            .try_parse(|i| {
                                i.expect_ident_matching("important")?;
                                i.expect_exhausted()
                            })
                            .is_ok()
                    {
                        return Err(input.new_custom_error(()));
                    }
                }
                let raw = trim_css_whitespace(input.slice_from(start));
                self.initial_value = Some(Arc::from(raw));
                Ok(())
            },
            _ => Err(input.new_error(BasicParseErrorKind::UnexpectedToken(Token::Ident(name)))),
        }
    }
}

impl<'i> AtRuleParser<'i> for PropertyDescriptorParser {
    type Prelude = ();
    type AtRule = ();
    type Error = ();
}

impl<'i> QualifiedRuleParser<'i> for PropertyDescriptorParser {
    type Prelude = ();
    type QualifiedRule = ();
    type Error = ();
}

impl<'i> RuleBodyItemParser<'i, (), ()> for PropertyDescriptorParser {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

// --- PropertyRegistry -------------------------------------------------------

thread_local! {
    /// Per-thread shared empty registry singleton (generation `0`, zero
    /// allocations on pages with no registered custom properties; matches
    /// `ComputedStyle::INITIAL`).
    static EMPTY_REGISTRY: Arc<PropertyRegistry> = Arc::new(PropertyRegistry {
        entries: FxHashMap::default(),
        generation: 0,
    });
}

/// Document-wide immutable custom property registry merging active `@property`
/// rules (document and Shadow DOM, in cascade layer -> sheet -> declaration
/// order) overridden by `CSS.registerProperty()` registrations (Blink's
/// `PropertyRegistry`).
///
/// `Send + Sync + 'static`, shared via `Arc<PropertyRegistry>` with
/// `MatchedPropertiesCache` and `StylePool` parallel worker threads.
#[derive(Debug, Clone)]
pub struct PropertyRegistry {
    entries: FxHashMap<Arc<str>, Arc<PropertyRegistration>>,
    generation: u64,
}

impl PropertyRegistry {
    /// Shared per-thread empty registry (generation `0`, zero allocations).
    pub fn empty() -> Arc<Self> {
        EMPTY_REGISTRY.with(Arc::clone)
    }

    /// Builds a merged registry from active `@property` registrations (already
    /// sorted in cascade layer -> sheet -> declaration order, later winning)
    /// overlaid by JS `CSS.registerProperty()` registrations (which always win
    /// over `@property`).
    pub fn build<'a>(
        at_property_rules: impl IntoIterator<Item = &'a Arc<PropertyRegistration>>,
        js_registrations: impl IntoIterator<Item = &'a Arc<PropertyRegistration>>,
        generation: u64,
    ) -> Arc<Self> {
        let mut entries = FxHashMap::default();
        for reg in at_property_rules {
            entries.insert(Arc::clone(&reg.name), Arc::clone(reg));
        }
        for reg in js_registrations {
            entries.insert(Arc::clone(&reg.name), Arc::clone(reg));
        }
        if entries.is_empty() {
            return Self::empty();
        }
        Arc::new(Self {
            entries,
            generation,
        })
    }

    /// Monotonic generation number used to key `MatchedPropertiesCache` and
    /// `KeyframeSource`.
    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether no custom properties are registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of registered custom properties.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Looks up the active registration for custom property `name`.
    #[inline]
    pub fn get(&self, name: &str) -> Option<&Arc<PropertyRegistration>> {
        self.entries.get(name)
    }

    /// Iterates over all active registrations in arbitrary order.
    pub fn iter(&self) -> impl Iterator<Item = (&Arc<str>, &Arc<PropertyRegistration>)> {
        self.entries.iter()
    }

    /// Whether two registries contain structurally identical registrations
    /// (ignoring their `generation` numbers).
    pub fn entries_equal(&self, other: &Self) -> bool {
        if self.entries.len() != other.entries.len() {
            return false;
        }
        self.entries.iter().all(|(name, reg)| {
            other
                .entries
                .get(name)
                .is_some_and(|other_reg| Arc::ptr_eq(reg, other_reg) || *reg == *other_reg)
        })
    }

    /// Computes a registered property's initial [`VariableValue`] for `style`
    /// against `viewport` and `system_colors`, using the pre-cached static
    /// `Arc` when available.
    pub fn initial_value_for_style(
        &self,
        name: &str,
        style: &ComputedStyle,
        viewport: gfx::SizeF,
        system_colors: &gfx::SystemColors,
    ) -> Option<VariableValue> {
        let reg = self.get(name)?;
        if let RegisteredInitialValue::Typed {
            static_computed: Some(cached),
            ..
        } = &reg.initial_value
        {
            return Some(VariableValue::Typed(Arc::clone(cached)));
        }
        let viewport_used = std::cell::Cell::new(false);
        let mut cx = ComputeContext::plain(style.font.size);
        cx.viewport = Some((viewport, &viewport_used));
        cx.system_colors = system_colors;
        cx.color_scheme = style.used_color_scheme();
        reg.compute_initial(&cx)
    }

    /// Resolves the effective [`VariableValue`] of custom property `name` on
    /// `style` under this registry: checks the inherited or non-inherited
    /// variable map per registration, falling back to the registered initial
    /// value when absent (`None`), while preserving explicit guaranteed-invalid
    /// entries (`Some(None)`) as `None`.
    pub fn effective_value_for_style(
        &self,
        name: &str,
        style: &ComputedStyle,
        viewport: (f32, f32),
        system_colors: &gfx::SystemColors,
    ) -> Option<VariableValue> {
        let reg = self.get(name);
        let inherits = reg.is_none_or(|r| r.inherits);
        match style.get_custom_property_state(name, inherits) {
            Some(Some(val)) => Some(val.clone()),
            Some(None) => None,
            None => self.initial_value_for_style(
                name,
                style,
                gfx::SizeF::new(viewport.0, viewport.1),
                system_colors,
            ),
        }
    }

    /// Computes a registered property's initial value for `getComputedStyle()`
    /// against `style`, `viewport`, and `system_colors`, resolving any
    /// `currentcolor` references against `style.color`.
    pub fn initial_css_for_style(
        &self,
        name: &str,
        style: &ComputedStyle,
        viewport: gfx::SizeF,
        system_colors: &gfx::SystemColors,
    ) -> Option<String> {
        let initial = self.initial_value_for_style(name, style, viewport, system_colors)?;
        Some(resolve_computed_custom_value_css(&initial, style))
    }
}

/// Serializes a [`ComputedCustomValue`] into its canonical CSS computed-value
/// string (preserving `currentcolor` as the keyword). Used by animation
/// interpolation to rebuild [`TypedCustomValue::css`].
pub fn serialize_computed_custom_value(value: &ComputedCustomValue) -> Arc<str> {
    let mut out = String::new();
    write_computed_custom_value(value, &mut out);
    out.into()
}

/// Appends the canonical CSS computed serialization of `value` to `dest`.
pub(crate) fn write_computed_custom_value(value: &ComputedCustomValue, dest: &mut String) {
    match value {
        ComputedCustomValue::Length(px) => crate::computed::px_to_css(normalize_zero(*px), dest),
        ComputedCustomValue::Number(n) => write_number(dest, normalize_zero(*n).into()),
        ComputedCustomValue::Percentage(pct) => {
            write_number(dest, normalize_zero(*pct).into());
            dest.push('%');
        }
        ComputedCustomValue::LengthPercentage(lp) => crate::computed::length_percentage(lp, dest),
        ComputedCustomValue::Color(color) => {
            crate::color::write_style_color_computed(dest, color);
        }
        ComputedCustomValue::Image(image) => {
            crate::background::image_to_css(None, image, dest);
        }
        ComputedCustomValue::Url(url) => url_to_css(&url.url, dest),
        ComputedCustomValue::Integer(v) => {
            use std::fmt::Write;
            let _ = write!(dest, "{v}");
        }
        ComputedCustomValue::Angle(deg) => {
            write_number(dest, normalize_zero(*deg).into());
            dest.push_str("deg");
        }
        ComputedCustomValue::Time(secs) => {
            write_number(dest, normalize_zero(*secs).into());
            dest.push('s');
        }
        ComputedCustomValue::Resolution(dppx) => {
            write_number(dest, normalize_zero(*dppx).into());
            dest.push_str("dppx");
        }
        ComputedCustomValue::TransformFunction(op) => {
            crate::effects::write_custom_transform_op(op, dest);
        }
        ComputedCustomValue::TransformList(list) => {
            for (i, op) in list.iter().enumerate() {
                if i > 0 {
                    dest.push(' ');
                }
                crate::effects::write_custom_transform_op(op, dest);
            }
        }
        ComputedCustomValue::CustomIdent(ident) => {
            let _ = serialize_identifier(ident, dest);
        }
        ComputedCustomValue::String(text) => {
            let _ = serialize_string(text, dest);
        }
        ComputedCustomValue::SpaceList(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push(' ');
                }
                write_computed_custom_value(item, dest);
            }
        }
        ComputedCustomValue::CommaList(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                write_computed_custom_value(item, dest);
            }
        }
    }
}

/// Serializes a stored [`VariableValue`] for `getComputedStyle()`, resolving
/// `currentcolor` (including inside `color-mix()`, relative colors, and
/// gradients) against `style.color` while returning the cached canonical string
/// in O(1) for all non-`currentcolor` values.
pub fn resolve_computed_custom_value_css(val: &VariableValue, style: &ComputedStyle) -> String {
    match val {
        VariableValue::Raw(text) => text.to_string(),
        VariableValue::Typed(typed) => {
            if !computed_custom_value_uses_currentcolor(&typed.value) {
                return typed.css.to_string();
            }
            let mut out = String::new();
            write_resolved_custom_value(&typed.value, style, &mut out);
            out
        }
    }
}

fn style_color_uses_current_color(color: &StyleColor) -> bool {
    match color {
        StyleColor::CurrentColor => true,
        StyleColor::Rgba(_) => false,
        StyleColor::Extended(ext) => ext.uses_current_color(),
    }
}

fn image_uses_current_color(image: &BackgroundImage) -> bool {
    match image {
        BackgroundImage::None | BackgroundImage::Url(_) => false,
        BackgroundImage::Gradient(gradient) => gradient.items.iter().any(|item| match item {
            GradientItem::Stop(color, _) => style_color_uses_current_color(color),
            GradientItem::Hint(_) => false,
        }),
        BackgroundImage::Set(options) => options
            .iter()
            .any(|option| image_uses_current_color(&option.image)),
    }
}

fn computed_custom_value_uses_currentcolor(value: &ComputedCustomValue) -> bool {
    match value {
        ComputedCustomValue::Color(color) => style_color_uses_current_color(color),
        ComputedCustomValue::Image(image) => image_uses_current_color(image),
        ComputedCustomValue::SpaceList(items) | ComputedCustomValue::CommaList(items) => {
            items.iter().any(computed_custom_value_uses_currentcolor)
        }
        _ => false,
    }
}

fn write_resolved_custom_value(
    value: &ComputedCustomValue,
    style: &ComputedStyle,
    dest: &mut String,
) {
    match value {
        ComputedCustomValue::Color(color) => {
            crate::computed::write_resolved_style_color(style, color, dest);
        }
        ComputedCustomValue::Image(image) => {
            crate::background::image_to_css(Some(style), image, dest);
        }
        ComputedCustomValue::SpaceList(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push(' ');
                }
                write_resolved_custom_value(item, style, dest);
            }
        }
        ComputedCustomValue::CommaList(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                write_resolved_custom_value(item, style, dest);
            }
        }
        _ => write_computed_custom_value(value, dest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_15_syntax_data_types_and_combinators() {
        assert_eq!(PropertySyntax::parse("*"), Some(PropertySyntax::Universal));
        assert_eq!(
            PropertySyntax::parse(" \t*\n "),
            Some(PropertySyntax::Universal)
        );

        let all_types = [
            ("<length>", SyntaxDataType::Length),
            ("<number>", SyntaxDataType::Number),
            ("<percentage>", SyntaxDataType::Percentage),
            ("<length-percentage>", SyntaxDataType::LengthPercentage),
            ("<color>", SyntaxDataType::Color),
            ("<image>", SyntaxDataType::Image),
            ("<url>", SyntaxDataType::Url),
            ("<integer>", SyntaxDataType::Integer),
            ("<angle>", SyntaxDataType::Angle),
            ("<time>", SyntaxDataType::Time),
            ("<resolution>", SyntaxDataType::Resolution),
            ("<transform-function>", SyntaxDataType::TransformFunction),
            ("<transform-list>", SyntaxDataType::TransformList),
            ("<custom-ident>", SyntaxDataType::CustomIdent),
            ("<string>", SyntaxDataType::String),
        ];
        for (raw, expected) in all_types {
            let parsed = PropertySyntax::parse(raw).unwrap_or_else(|| panic!("failed on {raw}"));
            assert_eq!(
                parsed.components(),
                Some(
                    [SyntaxComponent {
                        name: SyntaxComponentName::DataType(expected),
                        multiplier: SyntaxMultiplier::None,
                    }]
                    .as_slice()
                )
            );
        }

        // Combinators, multipliers, escaped custom idents, dashed idents.
        let union = PropertySyntax::parse(" <length>+ | <color># | --foo | banan\\61 ").unwrap();
        let comps = union.components().unwrap();
        assert_eq!(comps.len(), 4);
        assert_eq!(comps[0].multiplier, SyntaxMultiplier::Space);
        assert_eq!(comps[1].multiplier, SyntaxMultiplier::Comma);
        assert_eq!(comps[2].name, SyntaxComponentName::Ident("--foo".into()));
        assert_eq!(comps[3].name, SyntaxComponentName::Ident("banana".into()));

        // Unicode escape consuming trailing space.
        let emoji = PropertySyntax::parse("\\1F914 hmm").unwrap();
        assert_eq!(
            emoji.components().unwrap()[0].name,
            SyntaxComponentName::Ident("🤔hmm".into())
        );
    }

    #[test]
    fn rejects_invalid_syntax_strings() {
        for bad in [
            "",
            "   ",
            "<banana>",
            "<LENGTH>",
            "<Number>",
            "<\\6c ength>",
            "< length>",
            "<length >",
            "<length> +",
            "<transform-list>+",
            "<transform-list>#",
            "<length>++",
            "<length>##",
            "<length>+#",
            "<length>#+",
            "<length> | *",
            "*|banana",
            "*+",
            "|",
            "|<length>",
            "<length>|",
            "||",
            "foo bar",
            "foo, bar",
            "<length> <percentage>",
            "initial",
            "INHERIT",
            "unset",
            "revert",
            "revert-layer",
            "deFAUlt",
            "<length> | initial",
            "rgb(255, 0, 0)",
            "/* comment */ <length>",
            "foo /* comment */ | bar",
        ] {
            assert_eq!(
                PropertySyntax::parse(bad),
                None,
                "expected syntax `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn validates_computationally_independent_initial_values_and_static_cache() {
        // Static absolute length -> pre-cached.
        let reg = PropertyRegistration::new("--len", "<length>", false, Some("1in"), None).unwrap();
        assert!(matches!(
            &reg.initial_value,
            RegisteredInitialValue::Typed {
                static_computed: Some(v),
                ..
            } if &*v.css == "96px"
        ));

        // Viewport length -> computationally independent, NOT statically cached.
        let vw = PropertyRegistration::new("--vw", "<length>", true, Some("10vmin"), None).unwrap();
        assert!(vw.initial_uses_viewport_units());
        assert!(matches!(
            &vw.initial_value,
            RegisteredInitialValue::Typed {
                static_computed: None,
                ..
            }
        ));

        // `sign(100vh - 10px)` mixed arithmetic in `<number>` / `<integer>` / `<angle>`.
        for (syntax, init) in [
            ("<length>", "calc(15px + (sign(100vh - 10px) * 5px))"),
            ("<number>", "calc(15 + (sign(100vh - 10px) * 5))"),
            ("<integer>", "calc(15 + (sign(100vh - 10px) * 5))"),
            ("<angle>", "calc(15deg + (sign(100vh - 10px) * 5deg))"),
            ("<time>", "calc(15s + (sign(100vh - 10px) * 5s))"),
            ("<resolution>", "calc(15dppx + (sign(100vh - 10px) * 5dpi))"),
            ("<length>", "calc(2px * 4 + 10px)"),
        ] {
            assert!(
                PropertyRegistration::new("--x", syntax, false, Some(init), None).is_ok(),
                "expected valid initial value `{init}` for `{syntax}`"
            );
        }

        // Font-relative and container-relative units rejected in initial-value.
        for (syntax, bad) in [
            ("<length>", "10em"),
            ("<length>", "calc(4px + 3rem)"),
            ("<length>", "10ex"),
            ("<length>", "2lh"),
            ("<length>", "5cqw"),
            ("<transform-function>", "translateX(1em)"),
            ("<transform-list>", "rotate(10deg) translateY(1lh)"),
            ("<length>", "var(--x)"),
            ("<angle>", "0"),
            ("<percentage>", "0"),
            ("<integer>", "1.0"),
            ("<resolution>", "-5.3dpcm"),
            ("<image>", "none"),
            ("<string>", "foo"),
            ("<custom-ident>", "initial"),
            ("<custom-ident>", "default"),
            ("banana", "bAnAnA"),
        ] {
            assert_eq!(
                PropertyRegistration::new("--x", syntax, false, Some(bad), None),
                Err(PropertyRegistrationError::InvalidInitialValue),
                "expected invalid initial value `{bad}` for `{syntax}`"
            );
        }

        // Universal syntax validation.
        assert!(PropertyRegistration::new("--u", "*", false, None, None).is_ok());
        assert!(PropertyRegistration::new("--u", "*", false, Some(""), None).is_ok());
        assert!(PropertyRegistration::new("--u", "*", false, Some("default"), None).is_ok());
        assert!(PropertyRegistration::new("--u", "*", false, Some(":> hello"), None).is_ok());
        for bad in [
            "initial",
            "inherit",
            "unset",
            "revert",
            "revert-layer",
            ")",
            "([)]",
            "whee!",
            "semi;colon",
            "var(--foo)",
            "\"\n",
            "url(moo '')",
        ] {
            assert_eq!(
                PropertyRegistration::new("--u", "*", false, Some(bad), None),
                Err(PropertyRegistrationError::InvalidInitialValue),
                "expected invalid universal initial value `{bad}`"
            );
        }

        // Missing initial value for non-universal syntax.
        assert_eq!(
            PropertyRegistration::new("--x", "<color>", false, None, None),
            Err(PropertyRegistrationError::MissingInitialValue)
        );
        // Invalid names.
        for bad_name in ["", "foo", "-foo", "--", "\\--foo"] {
            assert_eq!(
                PropertyRegistration::new(bad_name, "*", false, None, None),
                Err(PropertyRegistrationError::InvalidName)
            );
        }
    }

    #[test]
    fn url_resolution_updates_static_cache() {
        let base = UrlContext::of_sheet(url::Url::parse("https://example.com/css/a.css").unwrap());
        let reg =
            PropertyRegistration::new("--u", "<url>", false, Some("url(img.png)"), Some(&base))
                .unwrap();
        let cx = ComputeContext::plain(16.0);
        let computed = reg.compute_initial(&cx).unwrap();
        assert_eq!(
            &**computed.css_text(),
            "url(\"https://example.com/css/img.png\")"
        );
    }

    #[test]
    fn registry_merge_prefers_later_at_property_and_js_overrides_all() {
        let at1 = Arc::new(
            PropertyRegistration::new("--x", "<length>", false, Some("1px"), None).unwrap(),
        );
        let at2 = Arc::new(
            PropertyRegistration::new("--x", "<length>", true, Some("2px"), None).unwrap(),
        );
        let js = Arc::new(
            PropertyRegistration::new("--x", "<color>", false, Some("red"), None).unwrap(),
        );

        let only_at = PropertyRegistry::build([&at1, &at2], [], 1);
        assert!(only_at.get("--x").unwrap().inherits);
        let cx = ComputeContext::plain(16.0);
        assert_eq!(
            only_at
                .get("--x")
                .unwrap()
                .compute_initial(&cx)
                .unwrap()
                .css_text()
                .as_ref(),
            "2px"
        );

        let with_js = PropertyRegistry::build([&at1, &at2], [&js], 2);
        assert!(!with_js.get("--x").unwrap().inherits);
        assert_eq!(
            with_js
                .get("--x")
                .unwrap()
                .compute_initial(&cx)
                .unwrap()
                .css_text()
                .as_ref(),
            "rgb(255, 0, 0)"
        );

        // Empty merges return the shared empty singleton.
        let empty = PropertyRegistry::build([], [], 99);
        assert!(empty.is_empty());
        assert_eq!(empty.generation(), 0);
        assert!(Arc::ptr_eq(&empty, &PropertyRegistry::empty()));
    }

    #[test]
    fn parses_at_property_rules_cssom_text_and_drops_invalid() {
        use crate::inspector::{SourceRuleKind, rules_for_inspector};
        use crate::stylesheet::{CssRule, StyleSheetContents};

        let css = r#"
            @property --valid {
                syntax: "<color> | none";
                inherits: false;
                initial-value: red;
            }
            @property --valid-reverse {
                initial-value: 0px;
                inherits: true;
                syntax: "<length>";
            }
            @property --valid-universal {
                syntax: "*";
                inherits: false;
            }
            @property --valid-whitespace {
                syntax: " <color># ";
                inherits: false;
                initial-value: red, blue;
            }
            @property --tab\9 tab {
                syntax: "*";
                inherits: true;
            }
            @property --escape-syntax {
                syntax: "I\\ dent|none";
                inherits: false;
                initial-value: I\ dent;
            }
            @property --empty-init {
                syntax: "*";
                inherits: false;
                initial-value: ;
            }
            @property --last-wins {
                syntax: "<length>";
                syntax: "<color>";
                inherits: true;
                inherits: false;
                initial-value: 10px;
                initial-value: blue;
                unknown-desc: 123;
            }
            @property --important-falls-back {
                syntax: "<length>";
                inherits: false;
                initial-value: 5px;
                initial-value: 10px !important;
            }
            @property --important-ignored {
                syntax: "<length>";
                inherits: false;
                initial-value: 10px !important;
            }
            @property --missing-syntax { inherits: false; initial-value: red; }
            @property --missing-inherits { syntax: "<color>"; initial-value: red; }
            @property --missing-init { syntax: "<color>"; inherits: false; }
            @property --bad-init-em { syntax: "<length>"; inherits: false; initial-value: 2em; }
            @property --bad-init-var { syntax: "*"; inherits: false; initial-value: var(--x); }
            @property foo { syntax: "*"; inherits: false; }
            @property -foo { syntax: "*"; inherits: false; }
            @property -- { syntax: "*"; inherits: false; }
        "#;

        let sheet = StyleSheetContents::parse(css, None);
        let rules: Vec<&PropertyRule> = sheet
            .rules()
            .iter()
            .filter_map(|r| match r {
                CssRule::Property(p) => Some(p.as_ref()),
                _ => None,
            })
            .collect();

        assert_eq!(rules.len(), 9);
        assert_eq!(
            rules[0].css_text(),
            "@property --valid { syntax: \"<color> | none\"; inherits: false; initial-value: red; }"
        );
        assert_eq!(
            rules[1].css_text(),
            "@property --valid-reverse { syntax: \"<length>\"; inherits: true; initial-value: 0px; }"
        );
        assert_eq!(
            rules[2].css_text(),
            "@property --valid-universal { syntax: \"*\"; inherits: false; }"
        );
        assert_eq!(rules[2].initial_value_text, None);
        assert_eq!(
            rules[3].css_text(),
            "@property --valid-whitespace { syntax: \" <color># \"; inherits: false; initial-value: red, blue; }"
        );
        assert_eq!(rules[3].syntax_text.as_ref(), " <color># ");
        assert_eq!(
            rules[4].css_text(),
            "@property --tab\\9 tab { syntax: \"*\"; inherits: true; }"
        );
        assert_eq!(
            rules[5].css_text(),
            "@property --escape-syntax { syntax: \"I\\\\ dent|none\"; inherits: false; initial-value: I\\ dent; }"
        );
        assert_eq!(rules[6].initial_value_text.as_deref(), Some(""));
        assert_eq!(
            rules[6].registration.initial_value,
            RegisteredInitialValue::Universal("".into())
        );
        assert_eq!(rules[7].name.as_ref(), "--last-wins");
        assert!(!rules[7].inherits);
        assert_eq!(rules[7].initial_value_text.as_deref(), Some("blue"));
        assert_eq!(rules[8].name.as_ref(), "--important-falls-back");
        assert_eq!(rules[8].initial_value_text.as_deref(), Some("5px"));

        // DevTools inspector keeps exact 1:1 parity with parsed rules.
        let inspected = rules_for_inspector(css);
        assert_eq!(inspected.len(), 9);
        assert!(inspected.iter().all(|r| r.kind == SourceRuleKind::Property));
    }

    #[test]
    fn rule_set_collects_at_property_across_media_supports_layers_and_skips_container_and_nesting()
    {
        use crate::media::MediaEnvironment;
        use crate::rule_set::RuleSet;
        use crate::stylesheet::StyleSheetContents;

        let css = r#"
            @property --top { syntax: "<length>"; inherits: false; initial-value: 1px; }
            @media (min-width: 500px) {
                @property --wide { syntax: "<length>"; inherits: false; initial-value: 2px; }
            }
            @supports (display: flex) {
                @layer base {
                    @property --layered { syntax: "<color>"; inherits: true; initial-value: green; }
                }
            }
            @supports (not (display: flex)) {
                @property --unsupported { syntax: "*"; inherits: false; }
            }
            @container (min-width: 100px) {
                @property --in-container { syntax: "<length>"; inherits: false; initial-value: 3px; }
            }
            .nested {
                @property --in-style { syntax: "<length>"; inherits: false; initial-value: 4px; }
                color: red;
            }
        "#;

        let base = UrlContext::of_sheet(url::Url::parse("https://example.com/dir/s.css").unwrap());
        let sheet = StyleSheetContents::parse(css, Some(base));

        let narrow_env = MediaEnvironment::new(300.0, 600.0, 1.0);
        let mut narrow = RuleSet::default();
        narrow.add_rules(sheet.rules(), &narrow_env, 0);
        assert!(narrow.has_properties());
        let narrow_names: Vec<&str> = narrow
            .properties()
            .iter()
            .map(|p| p.rule.name.as_ref())
            .collect();
        assert_eq!(narrow_names, vec!["--top", "--layered"]);
        assert_eq!(narrow.properties()[0].local_layer, 0);
        assert_ne!(narrow.properties()[1].local_layer, 0);

        let wide_env = MediaEnvironment::new(800.0, 600.0, 1.0);
        let mut wide = RuleSet::default();
        wide.add_rules(sheet.rules(), &wide_env, 0);
        let wide_names: Vec<&str> = wide
            .properties()
            .iter()
            .map(|p| p.rule.name.as_ref())
            .collect();
        assert_eq!(wide_names, vec!["--top", "--wide", "--layered"]);

        // URL resolution inside `@property` updates the pre-cached initial value.
        let url_sheet = StyleSheetContents::parse(
            "@property --bg { syntax: \"<url>\"; inherits: false; initial-value: url(a.png); }",
            Some(UrlContext::of_sheet(
                url::Url::parse("https://example.com/sub/style.css").unwrap(),
            )),
        );
        let prop = url_sheet.rules()[0].as_property().unwrap();
        assert!(!prop.has_unresolved_urls());
        assert_eq!(prop.initial_value_text.as_deref(), Some("url(a.png)"));
        let cx = ComputeContext::plain(16.0);
        assert_eq!(
            prop.registration
                .compute_initial(&cx)
                .unwrap()
                .css_text()
                .as_ref(),
            "url(\"https://example.com/sub/a.png\")"
        );
    }
}
