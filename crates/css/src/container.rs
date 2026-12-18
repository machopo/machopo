//! CSS Container Queries (https://drafts.csswg.org/css-conditional-5/#container-queries):
//! `@container` prelude parsing, serialization, and size-feature evaluation
//! (Blink's `ContainerQuery`, `ContainerSelector`, `ContainerQueryParser`).

use std::sync::Arc;

use computed_style::ContainerType;
use cssparser::{Parser, ParserInput, Token, match_ignore_ascii_case};

use crate::properties::is_valid_container_name;
use crate::values::{
    ComputeContext, Length, LengthUnit, ParseResult, parse_number_at_least, write_number,
};

fn invalid<'i, T>(input: &Parser<'i, '_>) -> ParseResult<'i, T> {
    Err(input.new_custom_error(()))
}

/// Which size axes a `<container-query>` queries (Blink's `PhysicalAxes` /
/// `LogicalAxes` projected for `horizontal-tb`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ContainerQueryAxes(u8);

impl ContainerQueryAxes {
    pub const NONE: Self = Self(0);
    pub const INLINE: Self = Self(1 << 0);
    pub const BLOCK: Self = Self(1 << 1);
    pub const BOTH: Self = Self(Self::INLINE.0 | Self::BLOCK.0);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn has_inline(self) -> bool {
        self.0 & Self::INLINE.0 != 0
    }

    #[inline]
    pub const fn has_block(self) -> bool {
        self.0 & Self::BLOCK.0 != 0
    }

    /// Whether a container with `kind` establishes containment on every axis
    /// required by this query.
    #[inline]
    pub const fn matches_type(self, kind: ContainerType) -> bool {
        if self.has_block() {
            kind.queries_block()
        } else if self.has_inline() {
            kind.queries_inline()
        } else {
            true
        }
    }
}

/// Size state of a selected query container when evaluating `@container`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContainerQuerySize {
    /// Selected container generates no eligible size-contained principal box
    /// (e.g. `display: none`, `display: contents`, `display: inline`, table
    /// part): all size features evaluate to `unknown`.
    Ineligible,
    /// Eligible principal box content-box dimensions in CSS px (`height` is
    /// `Some` for `container-type: size`, `None` for `inline-size`).
    Sized { width: f32, height: Option<f32> },
}

/// Comma-separated list of `<container-condition>` items in an `@container`
/// prelude (CSS Conditional 5 § 2.2): matches if any item matches.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerQueryList {
    queries: Vec<ContainerQuery>,
}

impl ContainerQueryList {
    /// Parses an `@container` prelude from a string.
    pub fn parse(text: &str) -> Option<Self> {
        let mut input = ParserInput::new(text);
        let mut parser = Parser::new(&mut input);
        let list = Self::parse_from(&mut parser).ok()?;
        parser.expect_exhausted().ok()?;
        Some(list)
    }

    /// Parses an `@container` prelude from `input`. Rejects empty lists and
    /// trailing/double commas.
    pub fn parse_from<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        let queries = input.parse_comma_separated(ContainerQuery::parse)?;
        if queries.is_empty() {
            return invalid(input);
        }
        Ok(Self { queries })
    }

    pub fn queries(&self) -> &[ContainerQuery] {
        &self.queries
    }

    /// `CSSConditionRule.conditionText`: comma-separated serialized items.
    pub fn to_css(&self) -> String {
        let mut out = String::new();
        for (i, query) in self.queries.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            query.write_css(&mut out);
        }
        out
    }

    /// `CSSContainerRule.containerName`: serialized name when there is exactly
    /// one condition with a name, else `""`.
    pub fn container_name(&self) -> String {
        match self.queries.as_slice() {
            [single] => single.name_to_css(),
            _ => String::new(),
        }
    }

    /// `CSSContainerRule.containerQuery`: serialized query condition when there
    /// is exactly one condition with a query, else `""`.
    pub fn container_query(&self) -> String {
        match self.queries.as_slice() {
            [single] => single.query_to_css(),
            _ => String::new(),
        }
    }

    /// `CSSContainerRule.conditions`: `(name, query)` pairs in written order.
    pub fn conditions(&self) -> Vec<(String, String)> {
        self.queries
            .iter()
            .map(|q| (q.name_to_css(), q.query_to_css()))
            .collect()
    }

    /// Whether any query references element- or root-relative font-metric units
    /// (`ex`, `cap`, `ch`, `ic`, `lh` or `r*` variants).
    pub fn uses_font_metrics(&self) -> bool {
        self.queries.iter().any(ContainerQuery::uses_font_metrics)
    }

    /// Whether any query references `cq*` length units (resolved against the
    /// queried container's ancestor container).
    pub fn uses_container_units(&self) -> bool {
        self.queries
            .iter()
            .any(ContainerQuery::uses_container_units)
    }
}

/// One item in an `@container` rule prelude: `[ <container-name>? <container-query>? ]!`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerQuery {
    name: Option<Arc<str>>,
    condition: Option<ContainerCondition>,
    required_axes: ContainerQueryAxes,
    has_unknown_feature: bool,
}

impl ContainerQuery {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        let start = input.state();
        let name = match input.next() {
            Ok(Token::Ident(ident)) if is_valid_container_name(ident) => {
                Some(Arc::from(ident.as_ref()))
            }
            _ => {
                input.reset(&start);
                None
            }
        };
        let condition = if name.is_some() && input.is_exhausted() {
            None
        } else {
            let cond = ContainerCondition::parse(input)?;
            input.expect_exhausted()?;
            Some(cond)
        };
        let required_axes = condition
            .as_ref()
            .map_or(ContainerQueryAxes::NONE, ContainerCondition::required_axes);
        let has_unknown_feature = condition
            .as_ref()
            .is_some_and(ContainerCondition::has_unknown_feature);
        Ok(Self {
            name,
            condition,
            required_axes,
            has_unknown_feature,
        })
    }

    #[inline]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    #[inline]
    pub fn condition(&self) -> Option<&ContainerCondition> {
        self.condition.as_ref()
    }

    #[inline]
    pub const fn required_axes(&self) -> ContainerQueryAxes {
        self.required_axes
    }

    /// Whether this query contains any unknown feature / `<general-enclosed>`
    /// (CSS Conditional 5 § 2.2: causes container selection to fail so the
    /// query never matches even inside `or`).
    #[inline]
    pub const fn has_unknown_feature(&self) -> bool {
        self.has_unknown_feature
    }

    pub fn name_to_css(&self) -> String {
        match &self.name {
            Some(name) => {
                let mut out = String::new();
                let _ = cssparser::serialize_identifier(name, &mut out);
                out
            }
            None => String::new(),
        }
    }

    pub fn query_to_css(&self) -> String {
        match &self.condition {
            Some(condition) => condition.to_css(),
            None => String::new(),
        }
    }

    pub fn write_css(&self, out: &mut String) {
        if let Some(name) = &self.name {
            let _ = cssparser::serialize_identifier(name, out);
            if self.condition.is_some() {
                out.push(' ');
            }
        }
        if let Some(condition) = &self.condition {
            out.push_str(&condition.to_css());
        }
    }

    pub fn uses_font_metrics(&self) -> bool {
        self.condition
            .as_ref()
            .is_some_and(ContainerCondition::uses_font_metrics)
    }

    pub fn uses_container_units(&self) -> bool {
        self.condition
            .as_ref()
            .is_some_and(ContainerCondition::uses_container_units)
    }

    /// Evaluates this query against a selected container's `size` and `cx`
    /// (where element font metrics are the queried container's, root font
    /// metrics are the document root's, and `container_sizes` are the queried
    /// container's own ancestor containers).
    pub fn evaluate(&self, size: ContainerQuerySize, cx: &ComputeContext<'_>) -> bool {
        if self.has_unknown_feature {
            return false;
        }
        match &self.condition {
            None => true,
            Some(condition) => condition.evaluate(size, cx) == Some(true),
        }
    }
}

/// Three-valued `and` (Media Queries 4 / CSS Conditional 5): false wins over unknown.
fn and3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// Three-valued `or`: true wins over unknown.
fn or3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

/// A `<container-query>` boolean condition tree.
#[derive(Debug, Clone, PartialEq)]
pub enum ContainerCondition {
    Not(Box<ContainerCondition>),
    And(Vec<ContainerCondition>),
    Or(Vec<ContainerCondition>),
    Group(Box<ContainerCondition>),
    Feature(SizeFeature),
    /// `<general-enclosed>`: well-formed unknown condition or function (e.g.
    /// `style(...)`, `(asdf)`), kept with original text for serialization.
    Unknown(String),
}

impl ContainerCondition {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        if input.try_parse(|i| i.expect_ident_matching("not")).is_ok() {
            return Ok(Self::Not(Box::new(Self::parse_in_parens(input)?)));
        }
        let first = Self::parse_in_parens(input)?;
        let state = input.state();
        let keyword = match input.next() {
            Ok(Token::Ident(ident)) => ident.clone(),
            _ => {
                input.reset(&state);
                return Ok(first);
            }
        };
        let is_and = keyword.eq_ignore_ascii_case("and");
        let is_or = keyword.eq_ignore_ascii_case("or");
        if !is_and && !is_or {
            input.reset(&state);
            return Ok(first);
        }
        let mut terms = vec![first, Self::parse_in_parens(input)?];
        let expected = if is_and { "and" } else { "or" };
        while input
            .try_parse(|i| i.expect_ident_matching(expected))
            .is_ok()
        {
            terms.push(Self::parse_in_parens(input)?);
        }
        Ok(if is_and {
            Self::And(terms)
        } else {
            Self::Or(terms)
        })
    }

    fn parse_in_parens<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        input.skip_whitespace();
        let outer = input.position();
        match input.next()?.clone() {
            Token::ParenthesisBlock => input.parse_nested_block(|input| {
                let start = input.state();
                if let Ok(condition) = input.try_parse(|i| {
                    let condition = Self::parse(i)?;
                    i.expect_exhausted()?;
                    Ok::<_, cssparser::ParseError<'i, ()>>(condition)
                }) {
                    return Ok(Self::Group(Box::new(condition)));
                }
                input.reset(&start);
                if let Ok(feature) = input.try_parse(|i| {
                    let feature = SizeFeature::parse(i)?;
                    i.expect_exhausted()?;
                    Ok::<_, cssparser::ParseError<'i, ()>>(feature)
                }) {
                    return Ok(Self::Feature(feature));
                }
                input.reset(&start);
                any_value(input)?;
                Ok(Self::Unknown(format!(
                    "({})",
                    input.slice_from(start.position()).trim()
                )))
            }),
            Token::Function(_) => {
                input.parse_nested_block(any_value)?;
                Ok(Self::Unknown(input.slice_from(outer).to_owned()))
            }
            _ => invalid(input),
        }
    }

    fn required_axes(&self) -> ContainerQueryAxes {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.required_axes(),
            Self::And(terms) | Self::Or(terms) => {
                terms.iter().fold(ContainerQueryAxes::NONE, |acc, t| {
                    acc.union(t.required_axes())
                })
            }
            Self::Feature(feature) => feature.name.required_axes(),
            Self::Unknown(_) => ContainerQueryAxes::NONE,
        }
    }

    fn has_unknown_feature(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.has_unknown_feature(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::has_unknown_feature),
            Self::Feature(_) => false,
            Self::Unknown(_) => true,
        }
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.uses_font_metrics(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::uses_font_metrics),
            Self::Feature(feature) => feature.uses_font_metrics(),
            Self::Unknown(_) => false,
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.uses_container_units(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::uses_container_units),
            Self::Feature(feature) => feature.uses_container_units(),
            Self::Unknown(_) => false,
        }
    }

    fn evaluate(&self, size: ContainerQuerySize, cx: &ComputeContext<'_>) -> Option<bool> {
        match self {
            Self::Not(inner) => inner.evaluate(size, cx).map(|b| !b),
            Self::And(terms) => {
                let mut result = Some(true);
                for term in terms {
                    result = and3(result, term.evaluate(size, cx));
                }
                result
            }
            Self::Or(terms) => {
                let mut result = Some(false);
                for term in terms {
                    result = or3(result, term.evaluate(size, cx));
                }
                result
            }
            Self::Group(inner) => inner.evaluate(size, cx),
            Self::Feature(feature) => feature.evaluate(size, cx),
            Self::Unknown(_) => None,
        }
    }

    pub fn to_css(&self) -> String {
        match self {
            Self::Not(inner) => format!("not {}", inner.to_css()),
            Self::And(terms) => join_conditions(terms, " and "),
            Self::Or(terms) => join_conditions(terms, " or "),
            Self::Group(inner) => format!("({})", inner.to_css()),
            Self::Feature(feature) => feature.text.clone(),
            Self::Unknown(text) => text.clone(),
        }
    }
}

fn join_conditions(terms: &[ContainerCondition], sep: &str) -> String {
    let mut out = String::new();
    for (i, term) in terms.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        out.push_str(&term.to_css());
    }
    out
}

/// Validates `<any-value>` inside `<general-enclosed>` (recursing into nested
/// blocks so malformed strings/URLs inside them are rejected too).
fn any_value<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, ()> {
    while let Ok(token) = input.next() {
        match token {
            Token::CloseParenthesis
            | Token::CloseSquareBracket
            | Token::CloseCurlyBracket
            | Token::BadString(_)
            | Token::BadUrl(_) => return invalid(input),
            Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock
            | Token::Function(_) => {
                input.parse_nested_block(any_value)?;
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeComparison {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

impl RangeComparison {
    fn holds_f64(self, a: f64, b: f64) -> bool {
        match self {
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Eq => a == b,
            Self::Ge => a >= b,
            Self::Gt => a > b,
        }
    }

    fn flipped(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Eq => Self::Eq,
            Self::Ge => Self::Le,
            Self::Gt => Self::Lt,
        }
    }

    fn to_css(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Eq => "=",
            Self::Ge => ">=",
            Self::Gt => ">",
        }
    }

    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        let delim = match input.next_including_whitespace()? {
            Token::Delim(c) => *c,
            Token::WhiteSpace(_) => return Self::parse(input),
            _ => return invalid(input),
        };
        let or_equal = input
            .try_parse(|i| match i.next_including_whitespace()? {
                Token::Delim('=') => Ok(()),
                _ => Err(i.new_custom_error::<_, ()>(())),
            })
            .is_ok();
        Ok(match (delim, or_equal) {
            ('<', false) => Self::Lt,
            ('<', true) => Self::Le,
            ('>', false) => Self::Gt,
            ('>', true) => Self::Ge,
            ('=', false) => Self::Eq,
            _ => return invalid(input),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SizeFeatureName {
    Width,
    Height,
    InlineSize,
    BlockSize,
    AspectRatio,
    Orientation,
}

impl SizeFeatureName {
    fn parse(written: &str) -> Option<(Self, Option<RangeComparison>)> {
        let (prefix, base) = if let Some(base) = written.strip_prefix("min-") {
            (Some(RangeComparison::Ge), base)
        } else if let Some(base) = written.strip_prefix("max-") {
            (Some(RangeComparison::Le), base)
        } else {
            (None, written)
        };
        let name = match base {
            "width" => Self::Width,
            "height" => Self::Height,
            "inline-size" => Self::InlineSize,
            "block-size" => Self::BlockSize,
            "aspect-ratio" => Self::AspectRatio,
            "orientation" => Self::Orientation,
            _ => return None,
        };
        if prefix.is_some() && !name.is_range() {
            return None;
        }
        Some((name, prefix))
    }

    fn is_range(self) -> bool {
        !matches!(self, Self::Orientation)
    }

    const fn required_axes(self) -> ContainerQueryAxes {
        // `horizontal-tb`: width/inline-size query inline axis; height/block-size
        // query block axis; aspect-ratio/orientation require both axes.
        match self {
            Self::Width | Self::InlineSize => ContainerQueryAxes::INLINE,
            Self::Height | Self::BlockSize => ContainerQueryAxes::BLOCK,
            Self::AspectRatio | Self::Orientation => ContainerQueryAxes::BOTH,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrientationKeyword {
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, PartialEq)]
enum SizeFeatureValue {
    Length(Length),
    Ratio(f32, f32),
    Orientation(OrientationKeyword),
}

impl SizeFeatureValue {
    /// Parses a feature value when the target feature name is already known.
    fn parse_for<'i>(
        name: SizeFeatureName,
        input: &mut Parser<'i, '_>,
    ) -> ParseResult<'i, (Self, String)> {
        match name {
            SizeFeatureName::Width
            | SizeFeatureName::Height
            | SizeFeatureName::InlineSize
            | SizeFeatureName::BlockSize => {
                let len = Length::parse(input, true)?;
                let mut text = String::new();
                len.to_css(&mut text);
                Ok((Self::Length(len), text))
            }
            SizeFeatureName::AspectRatio => parse_ratio_value(input),
            SizeFeatureName::Orientation => {
                let ident = input.expect_ident()?.clone();
                let kw = match_ignore_ascii_case! { &ident,
                    "portrait" => OrientationKeyword::Portrait,
                    "landscape" => OrientationKeyword::Landscape,
                    _ => return invalid(input),
                };
                Ok((Self::Orientation(kw), ident.to_ascii_lowercase()))
            }
        }
    }

    /// Parses the leading value in `value <op> feature-name [<op> value]` before
    /// the feature name has been seen. Returns `(value, text, bare_zero)` where
    /// `bare_zero` tracks unitless `0` so it can serve as either `0px` or ratio `0`.
    fn parse_range_lhs<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, (Self, String, bool)> {
        // Explicit `a / b` ratio first (so `0 / 1` is not consumed as length `0px`).
        if let Ok((ratio, text)) = input.try_parse(parse_explicit_ratio_value) {
            return Ok((ratio, text, false));
        }
        // Track bare numeric `0` so `(0 < aspect-ratio)` and `(0 < width)` both work.
        let is_bare_zero = input
            .try_parse(|i| match i.next()? {
                Token::Number { value, .. } if *value == 0.0 => Ok(()),
                _ => invalid(i),
            })
            .is_ok();
        if is_bare_zero {
            return Ok((Self::Length(Length::px(0.0)), "0px".to_owned(), true));
        }
        if let Ok(len) = input.try_parse(|i| Length::parse(i, true)) {
            let mut text = String::new();
            len.to_css(&mut text);
            return Ok((Self::Length(len), text, false));
        }
        let num = parse_number_at_least(input, 0.0)?;
        let mut text = String::new();
        write_number(&mut text, f64::from(num));
        Ok((Self::Ratio(num, 1.0), text, false))
    }

    /// Coerces a range-LHS value once `name` is known, rejecting mismatches.
    fn validate_for_range(
        self,
        name: SizeFeatureName,
        text: String,
        bare_zero: bool,
    ) -> Option<(Self, String)> {
        match (name, self) {
            (
                SizeFeatureName::Width
                | SizeFeatureName::Height
                | SizeFeatureName::InlineSize
                | SizeFeatureName::BlockSize,
                v @ Self::Length(_),
            ) => Some((v, text)),
            (SizeFeatureName::AspectRatio, v @ Self::Ratio(..)) => Some((v, text)),
            (SizeFeatureName::AspectRatio, Self::Length(_)) if bare_zero => {
                Some((Self::Ratio(0.0, 1.0), "0".to_owned()))
            }
            _ => None,
        }
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Length(len) => length_uses_font_metrics(len),
            Self::Ratio(..) | Self::Orientation(_) => false,
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Length(len) => length_uses_container_units(len),
            Self::Ratio(..) | Self::Orientation(_) => false,
        }
    }
}

fn length_uses_font_metrics(len: &Length) -> bool {
    match len {
        Length::Dimension { unit, .. } => matches!(
            unit,
            LengthUnit::Ex
                | LengthUnit::Cap
                | LengthUnit::Ch
                | LengthUnit::Ic
                | LengthUnit::Lh
                | LengthUnit::Rex
                | LengthUnit::Rcap
                | LengthUnit::Rch
                | LengthUnit::Ric
                | LengthUnit::Rlh
        ),
        Length::Calc(calc) => calc.uses_any_font_metric(),
    }
}

fn length_uses_container_units(len: &Length) -> bool {
    match len {
        Length::Dimension { unit, .. } => unit.is_container_unit(),
        Length::Calc(calc) => calc.uses_container_units(),
    }
}

fn parse_explicit_ratio_value<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, (SizeFeatureValue, String)> {
    let num = parse_number_at_least(input, 0.0)?;
    input.expect_delim('/')?;
    let den = parse_number_at_least(input, 0.0)?;
    let mut text = String::new();
    write_number(&mut text, f64::from(num));
    text.push_str(" / ");
    write_number(&mut text, f64::from(den));
    Ok((SizeFeatureValue::Ratio(num, den), text))
}

fn parse_ratio_value<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, (SizeFeatureValue, String)> {
    if let Ok(explicit) = input.try_parse(parse_explicit_ratio_value) {
        return Ok(explicit);
    }
    let num = parse_number_at_least(input, 0.0)?;
    let mut text = String::new();
    write_number(&mut text, f64::from(num));
    Ok((SizeFeatureValue::Ratio(num, 1.0), text))
}

#[derive(Debug, Clone, PartialEq)]
enum SizeFeatureTest {
    Boolean,
    Compare(Vec<(RangeComparison, SizeFeatureValue)>),
}

/// A known CSS Conditional 5 size container feature.
#[derive(Debug, Clone, PartialEq)]
pub struct SizeFeature {
    name: SizeFeatureName,
    test: SizeFeatureTest,
    text: String,
}

impl SizeFeature {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        // `name`, `name: value`, `name <op> value`.
        if let Ok(ident) = input.try_parse(|i| i.expect_ident().cloned()) {
            let written = ident.to_ascii_lowercase();
            let Some((name, prefix)) = SizeFeatureName::parse(&written) else {
                return invalid(input);
            };
            if input.is_exhausted() {
                if prefix.is_some() {
                    return invalid(input);
                }
                return Ok(Self {
                    name,
                    test: SizeFeatureTest::Boolean,
                    text: format!("({written})"),
                });
            }
            if input.try_parse(|i| i.expect_colon()).is_ok() {
                let (value, value_text) = SizeFeatureValue::parse_for(name, input)?;
                let comparison = prefix.unwrap_or(RangeComparison::Eq);
                return Ok(Self {
                    name,
                    test: SizeFeatureTest::Compare(vec![(comparison, value)]),
                    text: format!("({written}: {value_text})"),
                });
            }
            if prefix.is_some() || !name.is_range() {
                return invalid(input);
            }
            let comparison = RangeComparison::parse(input)?;
            let (value, value_text) = SizeFeatureValue::parse_for(name, input)?;
            return Ok(Self {
                name,
                test: SizeFeatureTest::Compare(vec![(comparison, value)]),
                text: format!("({written} {} {value_text})", comparison.to_css()),
            });
        }

        // `value <op> name` or `value <op> name <op> value`.
        let (first, first_text, first_zero) = SizeFeatureValue::parse_range_lhs(input)?;
        let first_cmp = RangeComparison::parse(input)?;
        let written = input.expect_ident()?.to_ascii_lowercase();
        let Some((name, prefix)) = SizeFeatureName::parse(&written) else {
            return invalid(input);
        };
        if prefix.is_some() || !name.is_range() {
            return invalid(input);
        }
        let Some((first, first_text)) = first.validate_for_range(name, first_text, first_zero)
        else {
            return invalid(input);
        };
        let mut text = format!("({first_text} {} {written}", first_cmp.to_css());
        let mut tests = vec![(first_cmp.flipped(), first)];
        if !input.is_exhausted() {
            let second_cmp = RangeComparison::parse(input)?;
            let lower = matches!(first_cmp, RangeComparison::Lt | RangeComparison::Le);
            let second_lower = matches!(second_cmp, RangeComparison::Lt | RangeComparison::Le);
            if lower != second_lower
                || first_cmp == RangeComparison::Eq
                || second_cmp == RangeComparison::Eq
            {
                return invalid(input);
            }
            let (second, second_text) = SizeFeatureValue::parse_for(name, input)?;
            text.push_str(&format!(" {} {second_text}", second_cmp.to_css()));
            tests.push((second_cmp, second));
        }
        text.push(')');
        Ok(Self {
            name,
            test: SizeFeatureTest::Compare(tests),
            text,
        })
    }

    fn uses_font_metrics(&self) -> bool {
        match &self.test {
            SizeFeatureTest::Boolean => false,
            SizeFeatureTest::Compare(tests) => tests.iter().any(|(_, v)| v.uses_font_metrics()),
        }
    }

    fn uses_container_units(&self) -> bool {
        match &self.test {
            SizeFeatureTest::Boolean => false,
            SizeFeatureTest::Compare(tests) => tests.iter().any(|(_, v)| v.uses_container_units()),
        }
    }

    fn evaluate(&self, size: ContainerQuerySize, cx: &ComputeContext<'_>) -> Option<bool> {
        let ContainerQuerySize::Sized { width, height } = size else {
            return None;
        };
        match self.name {
            SizeFeatureName::Width | SizeFeatureName::InlineSize => {
                eval_length_feature(width, &self.test, cx)
            }
            SizeFeatureName::Height | SizeFeatureName::BlockSize => {
                eval_length_feature(height?, &self.test, cx)
            }
            SizeFeatureName::AspectRatio => {
                let height = height?;
                match &self.test {
                    SizeFeatureTest::Boolean => Some(width != 0.0 && height != 0.0),
                    SizeFeatureTest::Compare(tests) => {
                        let mut result = true;
                        for (cmp, value) in tests {
                            let SizeFeatureValue::Ratio(num, den) = *value else {
                                return None;
                            };
                            result &= compare_ratio(width, height, *cmp, num, den);
                        }
                        Some(result)
                    }
                }
            }
            SizeFeatureName::Orientation => {
                let height = height?;
                let actual = if height >= width {
                    OrientationKeyword::Portrait
                } else {
                    OrientationKeyword::Landscape
                };
                match &self.test {
                    SizeFeatureTest::Boolean => Some(true),
                    SizeFeatureTest::Compare(tests) => match tests.as_slice() {
                        [(RangeComparison::Eq, SizeFeatureValue::Orientation(expected))] => {
                            Some(actual == *expected)
                        }
                        _ => None,
                    },
                }
            }
        }
    }
}

fn eval_length_feature(
    actual_px: f32,
    test: &SizeFeatureTest,
    cx: &ComputeContext<'_>,
) -> Option<bool> {
    match test {
        SizeFeatureTest::Boolean => Some(actual_px != 0.0),
        SizeFeatureTest::Compare(tests) => {
            let mut result = true;
            for (cmp, value) in tests {
                let SizeFeatureValue::Length(len) = value else {
                    return None;
                };
                let expected = len.unclamped_px(cx);
                if expected.is_nan() {
                    return Some(false);
                }
                result &= cmp.holds_f64(f64::from(actual_px), f64::from(expected));
            }
            Some(result)
        }
    }
}

fn compare_ratio(width: f32, height: f32, cmp: RangeComparison, num: f32, den: f32) -> bool {
    if (width == 0.0 && height == 0.0) || (num == 0.0 && den == 0.0) {
        return false;
    }
    // Cross-multiply in `f64` for exact comparison without division drift
    // (both denominators are non-negative).
    cmp.holds_f64(
        f64::from(width) * f64::from(den),
        f64::from(height) * f64::from(num),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CssPropertyValueSet;
    use crate::media::{MediaEnvironment, MediaQueryList};
    use crate::rule_set::RuleSet;
    use crate::stylesheet::StyleSheetContents;
    use crate::values::{ContainerUnitAxes, ContainerUnitSizes};
    use gfx::SizeF;

    fn eval(query: &str, size: ContainerQuerySize) -> bool {
        let list = ContainerQueryList::parse(query).expect("valid query");
        let cx = ComputeContext::plain(16.0);
        list.queries().iter().any(|q| q.evaluate(size, &cx))
    }

    #[test]
    fn container_properties_parse_and_serialize() {
        for (prop, input, expected) in [
            ("container-type", "normal", "normal"),
            ("container-type", "inline-size", "inline-size"),
            ("container-type", "size", "size"),
            ("container-name", "none", "none"),
            ("container-name", "foo", "foo"),
            ("container-name", "foo bar", "foo bar"),
            ("container-name", "\\!escaped", "\\!escaped"),
            ("container-name", "normal", "normal"),
            ("container-name", "auto", "auto"),
            ("container", "none", "none"),
            ("container", "none / normal", "none"),
            ("container", "none / inline-size", "none / inline-size"),
            ("container", "foo / normal", "foo"),
            ("container", "foo bar / size", "foo bar / size"),
            ("container", "  FOO  /size", "FOO / size"),
            ("container", "inline-size", "inline-size"),
            (
                "container",
                "inline-size / inline-size",
                "inline-size / inline-size",
            ),
            ("container", "block-size / size", "block-size / size"),
        ] {
            let mut block = CssPropertyValueSet::default();
            assert!(
                block.set_property(prop, input, ""),
                "expected valid {prop}: {input}"
            );
            assert_eq!(block.property_value(prop), expected, "{prop}: {input}");
        }

        for (prop, invalid_input) in [
            ("container-type", "none"),
            ("container-type", "block-size"),
            ("container-type", "style"),
            ("container-type", "size inline-size"),
            ("container-name", "none none"),
            ("container-name", "default"),
            ("container-name", "and"),
            ("container-name", "or"),
            ("container-name", "not"),
            ("container-name", "Not"),
            ("container-name", "\"foo\""),
            ("container-name", "foo, bar"),
            ("container", "none none"),
            ("container", "none / none"),
            ("container", "none / block-size"),
            ("container", "none / style"),
            ("container", "default"),
            ("container", "10px / inline-size"),
        ] {
            let mut block = CssPropertyValueSet::default();
            assert!(
                !block.set_property(prop, invalid_input, ""),
                "expected invalid {prop}: {invalid_input}"
            );
        }
    }

    #[test]
    fn at_container_parsing_and_serialization() {
        for (input, expected) in [
            ("(  wiDTh  )", "(width)"),
            ("(width:100px)", "(width: 100px)"),
            ("(min-width:  100px)", "(min-width: 100px)"),
            ("(   MAX-WIDTH:100px  )", "(max-width: 100px)"),
            ("(width=100px)", "(width = 100px)"),
            ("(10px < width < 100px)", "(10px < width < 100px)"),
            ("(100px>WIDTH>10px)", "(100px > width > 10px)"),
            (
                "(calc(1em + 1px) >= width >= max(10em, 10px))",
                "(calc(1em + 1px) >= width >= max(10em, 10px))",
            ),
            (
                "(width),(height) ,--foo ,--bar",
                "(width), (height), --foo, --bar",
            ),
            ("  --NAMe   ", "--NAMe"),
            (
                "\\!-name (inline-size > 200px    )",
                "\\!-name (inline-size > 200px)",
            ),
            (
                "NAMe   (inline-sizE  < 1300px )",
                "NAMe (inline-size < 1300px)",
            ),
            ("  STYLE(--foo: bar) ", "STYLE(--foo: bar)"),
            ("name not (width <= 500px)", "name not (width <= 500px)"),
            ("not (width <= 500px)", "not (width <= 500px)"),
            ("(0 < aspect-ratio < 2 / 1)", "(0 < aspect-ratio < 2 / 1)"),
        ] {
            let parsed = ContainerQueryList::parse(input)
                .unwrap_or_else(|| panic!("expected valid @container prelude: {input}"));
            assert_eq!(parsed.to_css(), expected, "prelude: {input}");
        }

        // Single vs multiple conditions CSSOM accessors.
        let single = ContainerQueryList::parse("Name (width > 300px)").unwrap();
        assert_eq!(single.container_name(), "Name");
        assert_eq!(single.container_query(), "(width > 300px)");
        assert_eq!(
            single.conditions(),
            vec![("Name".to_owned(), "(width > 300px)".to_owned())]
        );

        let name_only = ContainerQueryList::parse("Name").unwrap();
        assert_eq!(name_only.container_name(), "Name");
        assert_eq!(name_only.container_query(), "");
        assert_eq!(
            name_only.queries()[0].required_axes(),
            ContainerQueryAxes::NONE
        );

        let multi = ContainerQueryList::parse("(width > 300px), Name (height < 200px)").unwrap();
        assert_eq!(multi.container_name(), "");
        assert_eq!(multi.container_query(), "");
        assert_eq!(
            multi.conditions(),
            vec![
                ("".to_owned(), "(width > 300px)".to_owned()),
                ("Name".to_owned(), "(height < 200px)".to_owned()),
            ]
        );

        // Invalid preludes.
        for bad in [
            "",
            "(width),",
            ",(width)",
            "(width),,(height)",
            "name screen",
            "name not print",
            "name screen and (width: 100px)",
            "name foo (width: 100px)",
            "and (width)",
            "or (width)",
            "none (width)",
            "default (width)",
            "name(foo) not (width)",
            "(foo \"unclosed\n\")",
            "(foo url(a b))",
        ] {
            assert!(
                ContainerQueryList::parse(bad).is_none(),
                "expected invalid @container prelude: {bad}"
            );
        }
    }

    #[test]
    fn size_feature_evaluation_and_three_valued_logic() {
        let box_200_100 = ContainerQuerySize::Sized {
            width: 200.0,
            height: Some(100.0),
        };
        let inline_200 = ContainerQuerySize::Sized {
            width: 200.0,
            height: None,
        };

        // Width/inline-size comparisons and ranges.
        assert!(eval("(width)", box_200_100));
        assert!(eval("(width: 200px)", box_200_100));
        assert!(!eval("(width: 199px)", box_200_100));
        assert!(eval("(min-width: 200px)", box_200_100));
        assert!(eval("(max-width: 200px)", box_200_100));
        assert!(eval("(100px < width <= 200px)", box_200_100));
        assert!(!eval("(100px < width < 200px)", box_200_100));
        assert!(eval("(inline-size = 200px)", inline_200));

        // Exact aspect-ratio cross-multiplication & orientation.
        assert!(eval("(aspect-ratio = 2 / 1)", box_200_100));
        assert!(eval("(aspect-ratio > 3 / 2)", box_200_100));
        assert!(!eval("(aspect-ratio < 2)", box_200_100));
        assert!(eval("(orientation: landscape)", box_200_100));
        assert!(!eval("(orientation: portrait)", box_200_100));
        let square = ContainerQuerySize::Sized {
            width: 100.0,
            height: Some(100.0),
        };
        assert!(eval("(orientation: portrait)", square));

        // Unknown / ineligible container yields unknown (not(unknown) is still unknown -> false).
        assert!(!eval("(width > 0px)", ContainerQuerySize::Ineligible));
        assert!(!eval("not (width > 0px)", ContainerQuerySize::Ineligible));
        assert!(eval("(width = 200px) or (height = 100px)", inline_200));
        assert!(!eval("(width = 200px) and (height = 100px)", inline_200));

        // Unknown feature (`<general-enclosed>`) fails container selection even with `or`.
        let unknown_or = ContainerQueryList::parse("(width > 0px) or (foo: bar)").unwrap();
        assert!(unknown_or.queries()[0].has_unknown_feature());
        assert!(!unknown_or.queries()[0].evaluate(box_200_100, &ComputeContext::plain(16.0)));

        // Required axes tracking.
        let w = ContainerQueryList::parse("(width > 10px)").unwrap();
        assert_eq!(w.queries()[0].required_axes(), ContainerQueryAxes::INLINE);
        let h = ContainerQueryList::parse("(block-size > 10px)").unwrap();
        assert_eq!(h.queries()[0].required_axes(), ContainerQueryAxes::BLOCK);
        let ar = ContainerQueryList::parse("(aspect-ratio > 1)").unwrap();
        assert_eq!(ar.queries()[0].required_axes(), ContainerQueryAxes::BOTH);

        // `cq*` units inside `@container` resolve against `cx.container_sizes`.
        let cq_query = ContainerQueryList::parse("(width = 50cqw)").unwrap();
        assert!(cq_query.uses_container_units());
        let mut cx = ComputeContext::plain(16.0);
        cx.container_sizes = ContainerUnitSizes {
            inline: Some(400.0),
            block: Some(300.0),
        };
        assert!(cq_query.queries()[0].evaluate(box_200_100, &cx));
    }

    #[test]
    fn container_units_resolution_and_viewport_fallback() {
        let vp_used = std::cell::Cell::new(false);
        let cq_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let mut cx = ComputeContext::plain(16.0);
        cx.viewport = Some((SizeF::new(800.0, 600.0), &vp_used));
        cx.container_sizes = ContainerUnitSizes {
            inline: Some(200.0),
            block: None,
        };
        cx.container_units_used = Some(&cq_used);

        // `cqw` / `cqi` use inline container (200px), not viewport.
        assert_eq!(
            Length::Dimension {
                value: 10.0,
                unit: LengthUnit::Cqw,
            }
            .unclamped_px(&cx),
            20.0
        );
        assert!(!vp_used.get());
        assert_eq!(cq_used.get(), ContainerUnitAxes::INLINE);

        // `cqh` falls back to viewport height (600px) and marks both flags.
        assert_eq!(
            Length::Dimension {
                value: 10.0,
                unit: LengthUnit::Cqh,
            }
            .unclamped_px(&cx),
            60.0
        );
        assert!(vp_used.get());
        assert_eq!(cq_used.get(), ContainerUnitAxes::BOTH);

        // `cqmin` / `cqmax` mix inline (200) and fallback block (600).
        assert_eq!(
            Length::Dimension {
                value: 10.0,
                unit: LengthUnit::Cqmin,
            }
            .unclamped_px(&cx),
            20.0
        );
        assert_eq!(
            Length::Dimension {
                value: 10.0,
                unit: LengthUnit::Cqmax,
            }
            .unclamped_px(&cx),
            60.0
        );

        // Media queries resolve `cq*` against the small viewport size.
        let mq = MediaQueryList::parse("(width = 50cqw)");
        let env = MediaEnvironment::new(400.0, 300.0, 1.0);
        assert!(!mq.matches(&env));
        let mq_eq = MediaQueryList::parse("(width = 100cqw)");
        assert!(mq_eq.matches(&env));
        let mq_min = MediaQueryList::parse("(min-width: 50cqw)");
        assert!(mq_min.matches(&env));
        let mq_gt = MediaQueryList::parse("(width > 100cqw)");
        assert!(!mq_gt.matches(&env));

        // Canvas spacing rejects `cq*` units.
        assert!(crate::parse_canvas_spacing("10cqw").is_none());
    }

    #[test]
    fn rule_set_indexes_nested_container_queries_and_inner_keyframes() {
        let contents = StyleSheetContents::parse(
            "@container outer (width > 100px) {
                @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
                @container inner (height > 50px) {
                    .box { color: green; }
                }
                .outer-only { color: blue; }
            }",
            None,
        );
        let env = MediaEnvironment::new(800.0, 600.0, 1.0);
        let mut rules = RuleSet::default();
        rules.add_rules(contents.rules(), &env, 0);
        assert!(rules.has_container_queries());
        // Inner `@keyframes` registers unconditionally per CSS Conditional 5.
        assert!(!rules.keyframes_for("fade").is_empty());

        // Inspect nested container query chain: `.box` has `inner` -> parent `outer`.
        assert_eq!(rules.rules().len(), 2);
        let inner_qid = rules.container_query_id(0).expect("inner query id");
        let inner = rules.container_query_node(inner_qid);
        assert_eq!(inner.query.container_name(), "inner");
        assert_ne!(inner.parent, 0);
        let outer_from_inner = rules.container_query_node(inner.parent);
        assert_eq!(outer_from_inner.query.container_name(), "outer");
        assert_eq!(outer_from_inner.parent, 0);

        let outer_qid = rules.container_query_id(1).expect("outer query id");
        let outer = rules.container_query_node(outer_qid);
        assert_eq!(outer.query.container_name(), "outer");
        assert_eq!(outer.parent, 0);
    }
}
