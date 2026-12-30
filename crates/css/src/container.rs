//! CSS Container Queries (https://drafts.csswg.org/css-conditional-5/#container-queries):
//! `@container` prelude parsing, serialization, and size-feature evaluation
//! (Blink's `ContainerQuery`, `ContainerSelector`, `ContainerQueryParser`).

use std::borrow::Cow;
use std::sync::Arc;

use computed_style::{
    ComputedCustomValue, ComputedStyle, ContainerType,
    LengthPercentage as ComputedLengthPercentage, VariableValue,
};
use cssparser::{
    Delimiter, Parser, ParserInput, Token, match_ignore_ascii_case, parse_important,
    serialize_identifier,
};

use crate::calc::{self, Calc, Kind as CalcKind};
use crate::css_url_data::UrlContext;
use crate::properties::{CssWideKeyword, is_valid_container_name};
use crate::property_registry::{PropertyRegistry, SpecifiedCustomValue};
use crate::property_set::{
    is_css_white_space, is_custom_property_name, parse_custom_property_value,
};
use crate::values::{
    ComputeContext, Length, LengthUnit, ParseResult, parse_number_at_least, write_number,
};
use crate::variables::{
    VarLookup, check_declaration_value, check_env, check_var, has_substitution,
    substitute_var_lookup,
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

/// Lazy or pre-resolved lookup for the queried container's flat-tree parent
/// style (consulted only when a `style()` query evaluates `inherit` or `unset`
/// on an inherited custom property).
pub enum ParentStyleLookup<'a> {
    Resolved(Option<&'a ComputedStyle>),
    Lazy(&'a mut dyn FnMut() -> Option<Arc<ComputedStyle>>),
}

/// Container-side context required to evaluate `@container style(...)` queries
/// (CSS Conditional 5 § 2.4; Blink's `ContainerQueryEvaluator`).
pub struct StyleEvalContext<'a> {
    pub style: &'a ComputedStyle,
    pub parent_style: ParentStyleLookup<'a>,
    pub registry: &'a PropertyRegistry,
}

impl ParentStyleLookup<'_> {
    fn resolve(&mut self) -> Option<Cow<'_, ComputedStyle>> {
        match self {
            Self::Resolved(opt) => opt.map(Cow::Borrowed),
            Self::Lazy(f) => f().map(|arc| Cow::Owned((*arc).clone())),
        }
    }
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

    /// Whether any query contains a `style(...)` feature.
    pub fn has_style_feature(&self) -> bool {
        self.queries.iter().any(ContainerQuery::has_style_feature)
    }

    /// Whether any `style(...)` query uses `inherit` or `unset` keywords.
    pub fn uses_inherit_keyword(&self) -> bool {
        self.queries
            .iter()
            .any(ContainerQuery::uses_inherit_keyword)
    }

    /// Whether any `style(...)` declaration carries unresolved relative `url()`.
    pub(crate) fn has_unresolved_urls(&self) -> bool {
        self.queries.iter().any(ContainerQuery::has_unresolved_urls)
    }

    /// Captures the enclosing stylesheet's `base` URL context onto any
    /// `style(...)` declarations that may contain relative `url()` values.
    pub(crate) fn resolve_urls(&mut self, base: &UrlContext) {
        for query in &mut self.queries {
            query.resolve_urls(base);
        }
    }
}

/// One item in an `@container` rule prelude: `[ <container-name>? <container-query>? ]!`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerQuery {
    name: Option<Arc<str>>,
    condition: Option<ContainerCondition>,
    required_axes: ContainerQueryAxes,
    has_style_feature: bool,
    uses_inherit_keyword: bool,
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
        let has_style_feature = condition
            .as_ref()
            .is_some_and(ContainerCondition::has_style_feature);
        let uses_inherit_keyword = condition
            .as_ref()
            .is_some_and(ContainerCondition::uses_inherit_keyword);
        let has_unknown_feature = condition
            .as_ref()
            .is_some_and(ContainerCondition::has_unknown_feature);
        Ok(Self {
            name,
            condition,
            required_axes,
            has_style_feature,
            uses_inherit_keyword,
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

    /// Whether this query contains any `style(...)` feature.
    #[inline]
    pub const fn has_style_feature(&self) -> bool {
        self.has_style_feature
    }

    /// Whether this query is an unnamed, pure-style query (`name.is_none()`,
    /// no size axes, and contains `style(...)`), which targets the direct
    /// flat-tree parent (or originating element for pseudo-elements).
    #[inline]
    pub const fn is_unnamed_pure_style(&self) -> bool {
        self.name.is_none() && self.required_axes.is_empty() && self.has_style_feature
    }

    /// Whether any `style(...)` feature inside this query uses `inherit` or
    /// `unset`.
    #[inline]
    pub const fn uses_inherit_keyword(&self) -> bool {
        self.uses_inherit_keyword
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
                let _ = serialize_identifier(name, &mut out);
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
            let _ = serialize_identifier(name, out);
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

    fn has_unresolved_urls(&self) -> bool {
        self.condition
            .as_ref()
            .is_some_and(ContainerCondition::has_unresolved_urls)
    }

    fn resolve_urls(&mut self, base: &UrlContext) {
        if let Some(condition) = &mut self.condition {
            condition.resolve_urls(base);
        }
    }

    /// Evaluates this query against a selected container's `size` and `cx`
    /// (without style-query context; `style(...)` evaluates to `unknown`).
    pub fn evaluate(&self, size: ContainerQuerySize, cx: &ComputeContext<'_>) -> bool {
        self.evaluate_with_style(size, cx, None)
    }

    /// Evaluates this query against a selected container's `size`, `cx` (where
    /// element font metrics and color scheme are the queried container's, root
    /// font metrics are the document root's, and `container_sizes` are the
    /// queried container's own ancestor containers), and optional `style_cx`.
    pub fn evaluate_with_style(
        &self,
        size: ContainerQuerySize,
        cx: &ComputeContext<'_>,
        style_cx: Option<&mut StyleEvalContext<'_>>,
    ) -> bool {
        if self.has_unknown_feature {
            return false;
        }
        match &self.condition {
            None => true,
            Some(condition) => condition.evaluate(size, cx, style_cx) == Some(true),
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
    Style(StyleQuery),
    /// `<general-enclosed>`: well-formed unknown condition or function (e.g.
    /// `scroll-state(...)`, `(asdf)`), kept with original text for serialization.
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
        let fn_state = input.state();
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
            Token::Function(name) if name.eq_ignore_ascii_case("style") => {
                if let Ok(query) = input.try_parse(|i| {
                    i.parse_nested_block(|nested| {
                        let query = StyleQuery::parse(nested)?;
                        nested.expect_exhausted()?;
                        Ok::<_, cssparser::ParseError<'i, ()>>(query)
                    })
                }) {
                    return Ok(Self::Style(query));
                }
                // Invalid `<style-query>` inside `style(...)` falls back to
                // `<general-enclosed>` preserving original casing and tokens.
                input.reset(&fn_state);
                let _ = input.next();
                input.parse_nested_block(any_value)?;
                Ok(Self::Unknown(input.slice_from(outer).to_owned()))
            }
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
            Self::Style(_) | Self::Unknown(_) => ContainerQueryAxes::NONE,
        }
    }

    fn has_style_feature(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.has_style_feature(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::has_style_feature),
            Self::Style(_) => true,
            Self::Feature(_) | Self::Unknown(_) => false,
        }
    }

    fn uses_inherit_keyword(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.uses_inherit_keyword(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::uses_inherit_keyword),
            Self::Style(style) => style.uses_inherit_keyword(),
            Self::Feature(_) | Self::Unknown(_) => false,
        }
    }

    fn has_unknown_feature(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.has_unknown_feature(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::has_unknown_feature),
            Self::Style(style) => style.has_unknown_feature(),
            Self::Feature(_) => false,
            Self::Unknown(_) => true,
        }
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.uses_font_metrics(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::uses_font_metrics),
            Self::Feature(feature) => feature.uses_font_metrics(),
            Self::Style(style) => style.uses_font_metrics(),
            Self::Unknown(_) => false,
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.uses_container_units(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::uses_container_units),
            Self::Feature(feature) => feature.uses_container_units(),
            Self::Style(style) => style.uses_container_units(),
            Self::Unknown(_) => false,
        }
    }

    fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.has_unresolved_urls(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::has_unresolved_urls),
            Self::Style(style) => style.has_unresolved_urls(),
            Self::Feature(_) | Self::Unknown(_) => false,
        }
    }

    fn resolve_urls(&mut self, base: &UrlContext) {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.resolve_urls(base),
            Self::And(terms) | Self::Or(terms) => {
                for term in terms {
                    term.resolve_urls(base);
                }
            }
            Self::Style(style) => style.resolve_urls(base),
            Self::Feature(_) | Self::Unknown(_) => {}
        }
    }

    fn evaluate(
        &self,
        size: ContainerQuerySize,
        cx: &ComputeContext<'_>,
        mut style_cx: Option<&mut StyleEvalContext<'_>>,
    ) -> Option<bool> {
        match self {
            Self::Not(inner) => inner.evaluate(size, cx, style_cx).map(|b| !b),
            Self::And(terms) => {
                let mut result = Some(true);
                for term in terms {
                    result = and3(result, term.evaluate(size, cx, style_cx.as_deref_mut()));
                }
                result
            }
            Self::Or(terms) => {
                let mut result = Some(false);
                for term in terms {
                    result = or3(result, term.evaluate(size, cx, style_cx.as_deref_mut()));
                }
                result
            }
            Self::Group(inner) => inner.evaluate(size, cx, style_cx),
            Self::Feature(feature) => feature.evaluate(size, cx),
            Self::Style(style) => match style_cx {
                Some(scx) => style.evaluate(cx, scx),
                None => None,
            },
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
            Self::Style(style) => format!("style({})", style.to_css()),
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
pub enum RangeComparison {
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

// --- Style Container Queries (`style(...)`, CSS Conditional 5 § 2.4) --------

fn parse_css_wide_keyword(ident: &str) -> Option<CssWideKeyword> {
    Some(match_ignore_ascii_case! { ident,
        "initial" => CssWideKeyword::Initial,
        "inherit" => CssWideKeyword::Inherit,
        "unset" => CssWideKeyword::Unset,
        "revert" => CssWideKeyword::Revert,
        "revert-layer" => CssWideKeyword::RevertLayer,
        _ => return None,
    })
}

fn css_wide_keyword_str(keyword: CssWideKeyword) -> &'static str {
    match keyword {
        CssWideKeyword::Initial => "initial",
        CssWideKeyword::Inherit => "inherit",
        CssWideKeyword::Unset => "unset",
        CssWideKeyword::Revert => "revert",
        CssWideKeyword::RevertLayer => "revert-layer",
    }
}

fn parse_single_css_wide_keyword(raw: &str) -> Option<CssWideKeyword> {
    let mut input = ParserInput::new(raw);
    let mut parser = Parser::new(&mut input);
    let ident = parser.expect_ident().ok()?.clone();
    parser.expect_exhausted().ok()?;
    parse_css_wide_keyword(&ident)
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn contains_font_metric_hint(text: &str) -> bool {
    contains_ascii_ignore_case(text, "ex")
        || contains_ascii_ignore_case(text, "cap")
        || contains_ascii_ignore_case(text, "ch")
        || contains_ascii_ignore_case(text, "ic")
        || contains_ascii_ignore_case(text, "lh")
}

/// Scans a math function's argument block for CSS substitution functions
/// (`var()`, `env()`, `attr()`), rejecting invalid token structures.
/// Returns whether it has a `var()` or `env()`, and whether an `attr()`,
/// which isn't substituted.
fn scan_math_substitutions<'i>(
    input: &mut Parser<'i, '_>,
    top_level: bool,
) -> ParseResult<'i, (bool, bool)> {
    let mut has_substitution = false;
    let mut has_unsupported = false;
    while let Ok(token) = input.next_including_whitespace_and_comments() {
        let token = token.clone();
        match token {
            Token::BadString(_)
            | Token::BadUrl(_)
            | Token::CloseParenthesis
            | Token::CloseSquareBracket
            | Token::CloseCurlyBracket => return invalid(input),
            Token::Semicolon | Token::Delim('!') if top_level => return invalid(input),
            Token::Function(ref name) if name.eq_ignore_ascii_case("var") => {
                input.parse_nested_block(check_var)?;
                has_substitution = true;
            }
            Token::Function(ref name) if name.eq_ignore_ascii_case("env") => {
                input.parse_nested_block(check_env)?;
                has_substitution = true;
            }
            Token::Function(ref name) if name.eq_ignore_ascii_case("attr") => {
                input.parse_nested_block(|nested| {
                    nested.skip_whitespace();
                    if nested.is_exhausted() {
                        return invalid(nested);
                    }
                    check_declaration_value(nested, true).map(|_| ())
                })?;
                has_unsupported = true;
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                let (s, u) =
                    input.parse_nested_block(|nested| scan_math_substitutions(nested, false))?;
                has_substitution |= s;
                has_unsupported |= u;
            }
            _ => {}
        }
    }
    Ok((has_substitution, has_unsupported))
}

/// A `<style-query>` boolean expression tree inside `style(...)`.
#[derive(Debug, Clone, PartialEq)]
pub enum StyleQuery {
    Not(Box<StyleQuery>),
    And(Vec<StyleQuery>),
    Or(Vec<StyleQuery>),
    /// Explicit parenthesized group `( ... )`, preserved verbatim for CSSOM
    /// `conditionText` serialization.
    Group(Box<StyleQuery>),
    Feature(StyleFeature),
    /// `<general-enclosed>` inside `style(...)` (e.g. `( prop: val  )` or
    /// nested `style(...)`): preserves exact raw text and causes container
    /// selection to fail per CSS Conditional 5 § 2.2.
    Unknown(String),
}

impl StyleQuery {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        if input.try_parse(|i| i.expect_ident_matching("not")).is_ok() {
            return Ok(Self::Not(Box::new(Self::parse_in_parens(input)?)));
        }
        // Try a bare `<style-feature>` consuming the whole expression before
        // `<style-in-parens>` so math/substitution functions starting a range
        // (e.g. `calc(10em + 20em) < 10px`, `var(--p) < 10px`) are not eaten
        // as `<general-enclosed>` functions.
        if let Ok(feature) = input.try_parse(|i| {
            let f = StyleFeature::parse(i)?;
            i.expect_exhausted()?;
            Ok::<_, cssparser::ParseError<'i, ()>>(f)
        }) {
            return Ok(Self::Feature(feature));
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
            Token::ParenthesisBlock => input.parse_nested_block(|nested| {
                let raw_start = nested.position();
                let start_state = nested.state();
                if let Ok(query) = nested.try_parse(|i| {
                    let q = Self::parse(i)?;
                    i.expect_exhausted()?;
                    Ok::<_, cssparser::ParseError<'i, ()>>(q)
                }) {
                    return Ok(Self::Group(Box::new(query)));
                }
                nested.reset(&start_state);
                any_value(nested)?;
                // Preserve exact raw inner text (including leading/trailing
                // whitespace) per WPT `at-container-style-serialization.html`.
                Ok(Self::Unknown(format!("({})", nested.slice_from(raw_start))))
            }),
            Token::Function(_) => {
                input.parse_nested_block(any_value)?;
                Ok(Self::Unknown(input.slice_from(outer).to_owned()))
            }
            _ => invalid(input),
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

    fn uses_inherit_keyword(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.uses_inherit_keyword(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::uses_inherit_keyword),
            Self::Feature(feature) => feature.uses_inherit_keyword(),
            Self::Unknown(_) => false,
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

    fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.has_unresolved_urls(),
            Self::And(terms) | Self::Or(terms) => terms.iter().any(Self::has_unresolved_urls),
            Self::Feature(feature) => feature.has_unresolved_urls(),
            Self::Unknown(_) => false,
        }
    }

    fn resolve_urls(&mut self, base: &UrlContext) {
        match self {
            Self::Not(inner) | Self::Group(inner) => inner.resolve_urls(base),
            Self::And(terms) | Self::Or(terms) => {
                for term in terms {
                    term.resolve_urls(base);
                }
            }
            Self::Feature(feature) => feature.resolve_urls(base),
            Self::Unknown(_) => {}
        }
    }

    fn evaluate(
        &self,
        cx: &ComputeContext<'_>,
        style_cx: &mut StyleEvalContext<'_>,
    ) -> Option<bool> {
        match self {
            Self::Not(inner) => inner.evaluate(cx, style_cx).map(|b| !b),
            Self::And(terms) => {
                let mut result = Some(true);
                for term in terms {
                    result = and3(result, term.evaluate(cx, style_cx));
                }
                result
            }
            Self::Or(terms) => {
                let mut result = Some(false);
                for term in terms {
                    result = or3(result, term.evaluate(cx, style_cx));
                }
                result
            }
            Self::Group(inner) => inner.evaluate(cx, style_cx),
            Self::Feature(feature) => Some(feature.evaluate(cx, style_cx)),
            Self::Unknown(_) => None,
        }
    }

    pub fn to_css(&self) -> String {
        match self {
            Self::Not(inner) => format!("not {}", inner.to_css()),
            Self::And(terms) => join_style_queries(terms, " and "),
            Self::Or(terms) => join_style_queries(terms, " or "),
            Self::Group(inner) => format!("({})", inner.to_css()),
            Self::Feature(feature) => feature.to_css(),
            Self::Unknown(text) => text.clone(),
        }
    }
}

fn join_style_queries(terms: &[StyleQuery], sep: &str) -> String {
    let mut out = String::new();
    for (i, term) in terms.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        out.push_str(&term.to_css());
    }
    out
}

/// Value part of a custom-property declaration style feature (`--foo: <value>`).
#[derive(Debug, Clone, PartialEq)]
pub enum StyleFeatureValue {
    /// Empty / whitespace-only value (`style(--foo:)` or `style(--foo: )`).
    Empty,
    /// Top-level CSS-wide keyword (`initial`, `inherit`, `unset`, `revert`,
    /// `revert-layer`).
    CssWide(CssWideKeyword),
    /// Non-empty raw token stream trimmed of leading/trailing ASCII whitespace
    /// (preserving internal whitespace and original spelling).
    Raw {
        text: Arc<str>,
        has_substitution: bool,
        url_context: Option<UrlContext>,
    },
}

impl StyleFeatureValue {
    fn from_parsed(raw: String) -> Self {
        if raw.is_empty() {
            return Self::Empty;
        }
        if let Some(kw) = parse_single_css_wide_keyword(&raw) {
            return Self::CssWide(kw);
        }
        let has_substitution = has_substitution(&raw);
        Self::Raw {
            text: Arc::from(raw),
            has_substitution,
            url_context: None,
        }
    }

    fn write_css(&self, out: &mut String) {
        match self {
            Self::Empty => {}
            Self::CssWide(kw) => out.push_str(css_wide_keyword_str(*kw)),
            Self::Raw { text, .. } => out.push_str(text),
        }
    }

    fn uses_inherit_keyword(&self) -> bool {
        matches!(
            self,
            Self::CssWide(CssWideKeyword::Inherit | CssWideKeyword::Unset)
        )
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Raw {
                text,
                has_substitution,
                ..
            } => *has_substitution || contains_font_metric_hint(text),
            Self::Empty | Self::CssWide(_) => false,
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Raw {
                text,
                has_substitution,
                ..
            } => *has_substitution || contains_ascii_ignore_case(text, "cq"),
            Self::Empty | Self::CssWide(_) => false,
        }
    }

    fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::Raw {
                text,
                has_substitution,
                url_context,
            } => {
                url_context.is_none()
                    && (*has_substitution || contains_ascii_ignore_case(text, "url("))
            }
            Self::Empty | Self::CssWide(_) => false,
        }
    }

    fn resolve_urls(&mut self, base: &UrlContext) {
        if let Self::Raw { url_context, .. } = self
            && url_context.is_none()
        {
            *url_context = Some(base.clone());
        }
    }
}

/// Concrete scalar or math value inside a `<style-range>` operand.
#[derive(Debug, Clone, PartialEq)]
pub enum StyleRangeValue {
    /// Unitless `0`, compatible with both `<number>` and `<length>` (e.g.
    /// `0 = 0px` and `0 < 3px` are true; `0 = 0deg` is false).
    BareZero,
    Number(f32),
    Percentage(f32),
    Length(Length),
    /// Canonical degrees (`deg`).
    Angle(f32),
    /// Canonical seconds (`s`).
    Time(f32),
    /// Canonical `dppx` (`>= 0`).
    Resolution(f32),
    Calc(Arc<Calc>),
}

impl StyleRangeValue {
    fn parse_str(text: &str) -> Option<Self> {
        let mut input = ParserInput::new(text);
        let mut parser = Parser::new(&mut input);
        let value = Self::parse_from(&mut parser).ok()?;
        parser.expect_exhausted().ok()?;
        Some(value)
    }

    fn parse_from<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        let token = input.next()?.clone();
        match token {
            Token::Number { value, .. } => {
                if value == 0.0 {
                    Ok(Self::BareZero)
                } else {
                    Ok(Self::Number(value))
                }
            }
            Token::Percentage { unit_value, .. } => Ok(Self::Percentage(unit_value * 100.0)),
            Token::Dimension { value, unit, .. } => {
                if let Some(len_unit) = LengthUnit::from_name(&unit) {
                    Ok(Self::Length(Length::Dimension {
                        value,
                        unit: len_unit,
                    }))
                } else if let Some(deg) = calc::angle_degrees(value, &unit) {
                    Ok(Self::Angle(deg))
                } else if let Some(sec) = calc::time_seconds(value, &unit) {
                    Ok(Self::Time(sec))
                } else if value >= 0.0
                    && let Some(dppx) = calc::resolution_dppx(value, &unit)
                {
                    Ok(Self::Resolution(dppx))
                } else {
                    invalid(input)
                }
            }
            Token::Function(name) if calc::is_math_function(&name) => {
                let calc = calc::parse_range_calc(&name, input)?;
                Ok(Self::Calc(Arc::new(calc)))
            }
            _ => invalid(input),
        }
    }

    fn write_css(&self, out: &mut String) {
        match self {
            Self::BareZero => out.push('0'),
            Self::Number(v) => write_number(out, f64::from(*v)),
            Self::Percentage(v) => {
                write_number(out, f64::from(*v));
                out.push('%');
            }
            Self::Length(len) => len.to_css(out),
            Self::Angle(deg) => {
                write_number(out, f64::from(*deg));
                out.push_str("deg");
            }
            Self::Time(sec) => {
                write_number(out, f64::from(*sec));
                out.push('s');
            }
            Self::Resolution(dppx) => {
                write_number(out, f64::from(*dppx));
                out.push_str("dppx");
            }
            Self::Calc(calc) => calc.to_css(out),
        }
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Length(len) => length_uses_font_metrics(len),
            Self::Calc(calc) => calc.uses_any_font_metric(),
            Self::BareZero
            | Self::Number(_)
            | Self::Percentage(_)
            | Self::Angle(_)
            | Self::Time(_)
            | Self::Resolution(_) => false,
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Length(len) => length_uses_container_units(len),
            Self::Calc(calc) => calc.uses_container_units(),
            Self::BareZero
            | Self::Number(_)
            | Self::Percentage(_)
            | Self::Angle(_)
            | Self::Time(_)
            | Self::Resolution(_) => false,
        }
    }

    fn evaluate(&self, cx: &ComputeContext<'_>) -> Option<ResolvedRangeValue> {
        match self {
            Self::BareZero => Some(ResolvedRangeValue::BareZero),
            Self::Number(v) => (!v.is_nan()).then(|| ResolvedRangeValue::Number(f64::from(*v))),
            Self::Percentage(v) => {
                (!v.is_nan()).then(|| ResolvedRangeValue::Percentage(f64::from(*v)))
            }
            Self::Length(len) => {
                let px = len.unclamped_px(cx);
                (!px.is_nan()).then(|| ResolvedRangeValue::Length(f64::from(px)))
            }
            Self::Angle(deg) => (!deg.is_nan()).then(|| ResolvedRangeValue::Angle(f64::from(*deg))),
            Self::Time(sec) => (!sec.is_nan()).then(|| ResolvedRangeValue::Time(f64::from(*sec))),
            Self::Resolution(dppx) => {
                (!dppx.is_nan()).then(|| ResolvedRangeValue::Resolution(f64::from(*dppx)))
            }
            Self::Calc(calc) => {
                let lin = calc.evaluate(cx);
                match calc.kind {
                    CalcKind::Number => (!lin.number.is_nan())
                        .then(|| ResolvedRangeValue::Number(f64::from(lin.number))),
                    CalcKind::Length => {
                        (!lin.px.is_nan()).then(|| ResolvedRangeValue::Length(f64::from(lin.px)))
                    }
                    CalcKind::Percent => (!lin.percent.is_nan())
                        .then(|| ResolvedRangeValue::Percentage(f64::from(lin.percent))),
                    CalcKind::Angle => (!lin.number.is_nan())
                        .then(|| ResolvedRangeValue::Angle(f64::from(lin.number))),
                    CalcKind::Time => (!lin.number.is_nan())
                        .then(|| ResolvedRangeValue::Time(f64::from(lin.number))),
                    CalcKind::Resolution => (!lin.number.is_nan())
                        .then(|| ResolvedRangeValue::Resolution(f64::from(lin.number))),
                    CalcKind::LengthPercent | CalcKind::AnglePercent => None,
                }
            }
        }
    }
}

/// One operand of a `<style-range>` comparison (`style(a <op> b [<op> c])`).
#[derive(Debug, Clone, PartialEq)]
pub enum StyleRangeOperand {
    CustomProperty(Arc<str>),
    CssWide(CssWideKeyword),
    Typed(StyleRangeValue),
    /// A `var(...)`, `env(...)` or math function containing either, substituted
    /// against the queried container before scalar parsing at evaluation time.
    Dynamic(Arc<str>),
    /// Structurally valid `attr(...)` (or math function containing it): accepted
    /// as a known `<style-range>` at parse time and evaluates to `false` until
    /// CSS Values 5 `attr()` is implemented.
    UnsupportedSubstitution(Arc<str>),
}

impl StyleRangeOperand {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        input.skip_whitespace();
        let start = input.position();
        let token = input.next()?.clone();
        match token {
            Token::Ident(ident) => {
                if is_custom_property_name(&ident) {
                    Ok(Self::CustomProperty(Arc::from(ident.as_ref())))
                } else if let Some(kw) = parse_css_wide_keyword(&ident) {
                    Ok(Self::CssWide(kw))
                } else {
                    invalid(input)
                }
            }
            Token::Number { value, .. } => Ok(Self::Typed(if value == 0.0 {
                StyleRangeValue::BareZero
            } else {
                StyleRangeValue::Number(value)
            })),
            Token::Percentage { unit_value, .. } => {
                Ok(Self::Typed(StyleRangeValue::Percentage(unit_value * 100.0)))
            }
            Token::Dimension { value, unit, .. } => {
                if let Some(len_unit) = LengthUnit::from_name(&unit) {
                    Ok(Self::Typed(StyleRangeValue::Length(Length::Dimension {
                        value,
                        unit: len_unit,
                    })))
                } else if let Some(deg) = calc::angle_degrees(value, &unit) {
                    Ok(Self::Typed(StyleRangeValue::Angle(deg)))
                } else if let Some(sec) = calc::time_seconds(value, &unit) {
                    Ok(Self::Typed(StyleRangeValue::Time(sec)))
                } else if value >= 0.0
                    && let Some(dppx) = calc::resolution_dppx(value, &unit)
                {
                    Ok(Self::Typed(StyleRangeValue::Resolution(dppx)))
                } else {
                    invalid(input)
                }
            }
            Token::Function(name) if name.eq_ignore_ascii_case("var") => {
                input.parse_nested_block(check_var)?;
                Ok(Self::Dynamic(Arc::from(input.slice_from(start).trim())))
            }
            Token::Function(name) if name.eq_ignore_ascii_case("env") => {
                input.parse_nested_block(check_env)?;
                Ok(Self::Dynamic(Arc::from(input.slice_from(start).trim())))
            }
            Token::Function(name) if name.eq_ignore_ascii_case("attr") => {
                input.parse_nested_block(|nested| {
                    nested.skip_whitespace();
                    if nested.is_exhausted() {
                        return invalid(nested);
                    }
                    check_declaration_value(nested, true).map(|_| ())
                })?;
                Ok(Self::UnsupportedSubstitution(Arc::from(
                    input.slice_from(start).trim(),
                )))
            }
            Token::Function(name) if calc::is_math_function(&name) => {
                let body_state = input.state();
                let (has_substitution, has_unsupported) =
                    input.parse_nested_block(|nested| scan_math_substitutions(nested, true))?;
                if has_unsupported {
                    Ok(Self::UnsupportedSubstitution(Arc::from(
                        input.slice_from(start).trim(),
                    )))
                } else if has_substitution {
                    Ok(Self::Dynamic(Arc::from(input.slice_from(start).trim())))
                } else {
                    input.reset(&body_state);
                    let calc = calc::parse_range_calc(&name, input)?;
                    Ok(Self::Typed(StyleRangeValue::Calc(Arc::new(calc))))
                }
            }
            _ => invalid(input),
        }
    }

    fn write_css(&self, out: &mut String) {
        match self {
            Self::CustomProperty(name) => {
                let _ = serialize_identifier(name, out);
            }
            Self::CssWide(kw) => out.push_str(css_wide_keyword_str(*kw)),
            Self::Typed(val) => val.write_css(out),
            Self::Dynamic(raw) | Self::UnsupportedSubstitution(raw) => out.push_str(raw),
        }
    }

    fn uses_inherit_keyword(&self) -> bool {
        matches!(
            self,
            Self::CssWide(CssWideKeyword::Inherit | CssWideKeyword::Unset)
        )
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Typed(val) => val.uses_font_metrics(),
            Self::CustomProperty(_) | Self::Dynamic(_) | Self::CssWide(_) => true,
            Self::UnsupportedSubstitution(_) => false,
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Typed(val) => val.uses_container_units(),
            Self::CustomProperty(_) | Self::Dynamic(_) | Self::CssWide(_) => true,
            Self::UnsupportedSubstitution(_) => false,
        }
    }

    fn custom_property_name(&self) -> Option<&str> {
        match self {
            Self::CustomProperty(name) => Some(name),
            _ => None,
        }
    }

    fn resolve(
        &self,
        peer_custom_prop: Option<&str>,
        cx: &ComputeContext<'_>,
        style_cx: &mut StyleEvalContext<'_>,
    ) -> Option<ResolvedRangeValue> {
        match self {
            Self::Typed(val) => val.evaluate(cx),
            Self::CustomProperty(name) => {
                let val =
                    resolve_container_custom_value(name, style_cx.style, style_cx.registry, cx)?;
                range_value_from_variable(&val, cx)
            }
            Self::CssWide(kw) => {
                let prop = peer_custom_prop?;
                let val = resolve_css_wide_custom_value(prop, *kw, cx, style_cx)??;
                range_value_from_variable(&val, cx)
            }
            Self::Dynamic(raw) => {
                let substituted = substitute_var_lookup(raw, &mut |var_name| {
                    lookup_var_on_container(var_name, style_cx.style, style_cx.registry, cx)
                })?;
                let parsed = StyleRangeValue::parse_str(&substituted)?;
                parsed.evaluate(cx)
            }
            Self::UnsupportedSubstitution(_) => None,
        }
    }
}

/// One CSS Conditional 5 `<style-feature>` (boolean, declaration, or range).
#[derive(Debug, Clone, PartialEq)]
pub enum StyleFeature {
    Boolean {
        name: Arc<str>,
    },
    Declaration {
        name: Arc<str>,
        value: StyleFeatureValue,
    },
    Range {
        first: StyleRangeOperand,
        first_cmp: RangeComparison,
        second: StyleRangeOperand,
        second_part: Option<(RangeComparison, StyleRangeOperand)>,
    },
}

impl StyleFeature {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        // Custom property feature (`--foo`, `--foo: value [!important]`, or
        // `--foo <op> ...`).
        let start = input.state();
        if let Ok(ident) = input.try_parse(|i| {
            let ident = i.expect_ident()?.clone();
            if !is_custom_property_name(&ident) {
                return invalid(i);
            }
            Ok::<_, cssparser::ParseError<'i, ()>>(ident)
        }) {
            let name: Arc<str> = Arc::from(ident.as_ref());
            if input.is_exhausted() {
                return Ok(Self::Boolean { name });
            }
            if input.try_parse(|i| i.expect_colon()).is_ok() {
                let raw =
                    input.parse_until_before(Delimiter::Bang, parse_custom_property_value::<()>)?;
                if !input.is_exhausted() {
                    parse_important(input)?;
                    input.expect_exhausted()?;
                }
                return Ok(Self::Declaration {
                    name,
                    value: StyleFeatureValue::from_parsed(raw),
                });
            }
            // Otherwise fall through to `<style-range>` with `name` as LHS.
            return Self::parse_range_tail(StyleRangeOperand::CustomProperty(name), input);
        }

        input.reset(&start);
        let first = StyleRangeOperand::parse(input)?;
        Self::parse_range_tail(first, input)
    }

    fn parse_range_tail<'i>(
        first: StyleRangeOperand,
        input: &mut Parser<'i, '_>,
    ) -> ParseResult<'i, Self> {
        let first_cmp = RangeComparison::parse(input)?;
        let second = StyleRangeOperand::parse(input)?;
        let second_part = if !input.is_exhausted() {
            let second_cmp = RangeComparison::parse(input)?;
            let first_lower = matches!(first_cmp, RangeComparison::Lt | RangeComparison::Le);
            let second_lower = matches!(second_cmp, RangeComparison::Lt | RangeComparison::Le);
            if first_lower != second_lower
                || first_cmp == RangeComparison::Eq
                || second_cmp == RangeComparison::Eq
            {
                return invalid(input);
            }
            let third = StyleRangeOperand::parse(input)?;
            Some((second_cmp, third))
        } else {
            None
        };
        input.expect_exhausted()?;
        Ok(Self::Range {
            first,
            first_cmp,
            second,
            second_part,
        })
    }

    fn uses_inherit_keyword(&self) -> bool {
        match self {
            Self::Boolean { .. } => false,
            Self::Declaration { value, .. } => value.uses_inherit_keyword(),
            Self::Range {
                first,
                second,
                second_part,
                ..
            } => {
                first.uses_inherit_keyword()
                    || second.uses_inherit_keyword()
                    || second_part
                        .as_ref()
                        .is_some_and(|(_, third)| third.uses_inherit_keyword())
            }
        }
    }

    fn uses_font_metrics(&self) -> bool {
        match self {
            Self::Boolean { .. } => false,
            Self::Declaration { value, .. } => value.uses_font_metrics(),
            Self::Range {
                first,
                second,
                second_part,
                ..
            } => {
                first.uses_font_metrics()
                    || second.uses_font_metrics()
                    || second_part
                        .as_ref()
                        .is_some_and(|(_, third)| third.uses_font_metrics())
            }
        }
    }

    fn uses_container_units(&self) -> bool {
        match self {
            Self::Boolean { .. } => false,
            Self::Declaration { value, .. } => value.uses_container_units(),
            Self::Range {
                first,
                second,
                second_part,
                ..
            } => {
                first.uses_container_units()
                    || second.uses_container_units()
                    || second_part
                        .as_ref()
                        .is_some_and(|(_, third)| third.uses_container_units())
            }
        }
    }

    fn has_unresolved_urls(&self) -> bool {
        match self {
            Self::Declaration { value, .. } => value.has_unresolved_urls(),
            Self::Boolean { .. } | Self::Range { .. } => false,
        }
    }

    fn resolve_urls(&mut self, base: &UrlContext) {
        if let Self::Declaration { value, .. } = self {
            value.resolve_urls(base);
        }
    }

    fn to_css(&self) -> String {
        let mut out = String::new();
        match self {
            Self::Boolean { name } => {
                let _ = serialize_identifier(name, &mut out);
            }
            Self::Declaration { name, value } => {
                let _ = serialize_identifier(name, &mut out);
                out.push_str(": ");
                value.write_css(&mut out);
            }
            Self::Range {
                first,
                first_cmp,
                second,
                second_part,
            } => {
                first.write_css(&mut out);
                out.push(' ');
                out.push_str(first_cmp.to_css());
                out.push(' ');
                second.write_css(&mut out);
                if let Some((second_cmp, third)) = second_part {
                    out.push(' ');
                    out.push_str(second_cmp.to_css());
                    out.push(' ');
                    third.write_css(&mut out);
                }
            }
        }
        out
    }

    fn evaluate(&self, cx: &ComputeContext<'_>, style_cx: &mut StyleEvalContext<'_>) -> bool {
        match self {
            Self::Boolean { name } => {
                let reg = style_cx.registry.get(name);
                let actual =
                    resolve_container_custom_value(name, style_cx.style, style_cx.registry, cx);
                let initial = reg.and_then(|r| r.compute_initial(cx));
                !variable_values_style_eq(actual.as_ref(), initial.as_ref())
            }
            Self::Declaration { name, value } => {
                let reg = style_cx.registry.get(name);
                let actual =
                    resolve_container_custom_value(name, style_cx.style, style_cx.registry, cx);
                match value {
                    StyleFeatureValue::CssWide(kw) => {
                        let Some(expected) = resolve_css_wide_custom_value(name, *kw, cx, style_cx)
                        else {
                            return false;
                        };
                        variable_values_style_eq(actual.as_ref(), expected.as_ref())
                    }
                    StyleFeatureValue::Empty => {
                        if reg.is_some_and(|r| !r.syntax.is_universal()) {
                            return false;
                        }
                        matches!(
                            actual.as_ref(),
                            Some(VariableValue::Raw(s)) if s.trim_matches(is_css_white_space).is_empty()
                        )
                    }
                    StyleFeatureValue::Raw {
                        text,
                        has_substitution,
                        url_context,
                    } => {
                        let substituted: Option<Cow<'_, str>> = if *has_substitution {
                            substitute_var_lookup(text, &mut |var_name| {
                                lookup_var_on_container(
                                    var_name,
                                    style_cx.style,
                                    style_cx.registry,
                                    cx,
                                )
                            })
                            .map(Cow::Owned)
                        } else {
                            Some(Cow::Borrowed(text.as_ref()))
                        };
                        if let Some(reg) = reg.filter(|r| !r.syntax.is_universal()) {
                            // Registered non-universal property: IACVT (failed
                            // `var()` or syntax mismatch) always evaluates to
                            // `false` rather than falling back to initial value.
                            let Some(sub) = substituted else {
                                return false;
                            };
                            let Some(mut spec) =
                                SpecifiedCustomValue::parse_for_syntax(&sub, &reg.syntax)
                            else {
                                return false;
                            };
                            if let Some(url_ctx) = url_context {
                                spec.resolve_urls(url_ctx);
                            }
                            let expected = VariableValue::Typed(Arc::new(spec.compute(cx)));
                            variable_values_style_eq(actual.as_ref(), Some(&expected))
                        } else {
                            match (actual.as_ref(), substituted) {
                                // Unregistered / `*`: two guaranteed-invalid values match.
                                (None, None) => true,
                                (Some(VariableValue::Raw(a)), Some(b)) => {
                                    a.trim_matches(is_css_white_space)
                                        == b.trim_matches(is_css_white_space)
                                }
                                _ => false,
                            }
                        }
                    }
                }
            }
            Self::Range {
                first,
                first_cmp,
                second,
                second_part,
            } => {
                let Some(a) = first.resolve(second.custom_property_name(), cx, style_cx) else {
                    return false;
                };
                let b_peer = first.custom_property_name().or_else(|| {
                    second_part
                        .as_ref()
                        .and_then(|(_, third)| third.custom_property_name())
                });
                let Some(b) = second.resolve(b_peer, cx, style_cx) else {
                    return false;
                };
                if !compare_range_values(a, *first_cmp, b) {
                    return false;
                }
                if let Some((second_cmp, third)) = second_part {
                    let Some(c) = third.resolve(second.custom_property_name(), cx, style_cx) else {
                        return false;
                    };
                    if !compare_range_values(b, *second_cmp, c) {
                        return false;
                    }
                }
                true
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ResolvedRangeValue {
    BareZero,
    Number(f64),
    Length(f64),
    Percentage(f64),
    Angle(f64),
    Time(f64),
    Resolution(f64),
}

fn compare_range_values(
    a: ResolvedRangeValue,
    cmp: RangeComparison,
    b: ResolvedRangeValue,
) -> bool {
    use ResolvedRangeValue as R;
    match (a, b) {
        (R::BareZero, R::BareZero) => cmp.holds_f64(0.0, 0.0),
        (R::BareZero, R::Number(x)) | (R::BareZero, R::Length(x)) => cmp.holds_f64(0.0, x),
        (R::Number(x), R::BareZero) | (R::Length(x), R::BareZero) => cmp.holds_f64(x, 0.0),
        (R::Number(x), R::Number(y))
        | (R::Length(x), R::Length(y))
        | (R::Percentage(x), R::Percentage(y))
        | (R::Angle(x), R::Angle(y))
        | (R::Time(x), R::Time(y))
        | (R::Resolution(x), R::Resolution(y)) => cmp.holds_f64(x, y),
        _ => false,
    }
}

fn range_value_from_variable(
    val: &VariableValue,
    cx: &ComputeContext<'_>,
) -> Option<ResolvedRangeValue> {
    match val {
        VariableValue::Raw(raw) => StyleRangeValue::parse_str(raw)?.evaluate(cx),
        VariableValue::Typed(typed) => match &typed.value {
            ComputedCustomValue::Length(px) => {
                (!px.is_nan()).then(|| ResolvedRangeValue::Length(f64::from(*px)))
            }
            ComputedCustomValue::Number(n) => {
                (!n.is_nan()).then(|| ResolvedRangeValue::Number(f64::from(*n)))
            }
            ComputedCustomValue::Integer(i) => Some(ResolvedRangeValue::Number(f64::from(*i))),
            ComputedCustomValue::Percentage(p) => {
                (!p.is_nan()).then(|| ResolvedRangeValue::Percentage(f64::from(*p)))
            }
            ComputedCustomValue::LengthPercentage(lp) => match lp {
                ComputedLengthPercentage::Px(px) => {
                    (!px.is_nan()).then(|| ResolvedRangeValue::Length(f64::from(*px)))
                }
                ComputedLengthPercentage::Percent(p) => {
                    (!p.is_nan()).then(|| ResolvedRangeValue::Percentage(f64::from(*p)))
                }
                ComputedLengthPercentage::Calc { .. } | ComputedLengthPercentage::Expr(_) => None,
            },
            ComputedCustomValue::Angle(deg) => {
                (!deg.is_nan()).then(|| ResolvedRangeValue::Angle(f64::from(*deg)))
            }
            ComputedCustomValue::Time(sec) => {
                (!sec.is_nan()).then(|| ResolvedRangeValue::Time(f64::from(*sec)))
            }
            ComputedCustomValue::Resolution(dppx) => {
                (!dppx.is_nan()).then(|| ResolvedRangeValue::Resolution(f64::from(*dppx)))
            }
            _ => None,
        },
    }
}

fn resolve_container_custom_value(
    name: &str,
    style: &ComputedStyle,
    registry: &PropertyRegistry,
    cx: &ComputeContext<'_>,
) -> Option<VariableValue> {
    let reg = registry.get(name);
    let is_inherited = reg.is_none_or(|r| r.inherits);
    let state = if is_inherited {
        style.variables.get_state(name)
    } else {
        style.rare.non_inherited_variables.get_state(name)
    };
    match state {
        Some(Some(val)) => Some(val.clone()),
        Some(None) => None,
        None => reg.and_then(|r| r.compute_initial(cx)),
    }
}

fn lookup_var_on_container(
    name: &str,
    style: &ComputedStyle,
    registry: &PropertyRegistry,
    cx: &ComputeContext<'_>,
) -> VarLookup {
    match resolve_container_custom_value(name, style, registry, cx) {
        Some(val) => VarLookup::Value(Arc::clone(val.css_text())),
        None => VarLookup::Invalid,
    }
}

/// Resolves a CSS-wide keyword (`initial`, `inherit`, `unset`, `revert`,
/// `revert-layer`) for `name` in a style query. Returns `None` when the
/// keyword always evaluates `false` (`revert`, `revert-layer`), or
/// `Some(Option<VariableValue>)` for the expected value to compare against.
fn resolve_css_wide_custom_value(
    name: &str,
    keyword: CssWideKeyword,
    cx: &ComputeContext<'_>,
    style_cx: &mut StyleEvalContext<'_>,
) -> Option<Option<VariableValue>> {
    let reg = style_cx.registry.get(name);
    let resolve_inherit = |style_cx: &mut StyleEvalContext<'_>| -> Option<VariableValue> {
        let registry = style_cx.registry;
        let parent = style_cx.parent_style.resolve();
        match parent {
            Some(parent_style) => {
                let parent_rare = cx.rare.map(|rare| crate::values::RareComputeContext {
                    root_font: rare.root_font,
                    root_font_source: rare.root_font_source,
                    root_lh_source: rare.root_lh_source,
                    resolved_root_font: std::cell::Cell::new(rare.resolved_root_font.get()),
                    font_metrics: rare.font_metrics,
                    font_for_metrics: Some(&parent_style.font),
                    cached_font_metrics: std::cell::Cell::new(None),
                    lh_line_height: parent_style.line_height,
                    lh_font_for_metrics: Some(&parent_style.font),
                    font_metric_used: rare.font_metric_used,
                    lh_used: rare.lh_used,
                    root_font_metric_used: rare.root_font_metric_used,
                    needs_font_provider: rare.needs_font_provider,
                    container_sizes: rare.container_sizes,
                    container_units_used: rare.container_units_used,
                });
                let parent_cx = ComputeContext {
                    font_size: parent_style.font.size,
                    parent_font_size: parent_style.font.size,
                    root_font_size: cx.root_font_size,
                    color_scheme: parent_style.used_color_scheme(),
                    link_colors: cx.link_colors,
                    system_colors: cx.system_colors,
                    viewport: cx.viewport,
                    em_used: cx.em_used,
                    color_scheme_used: cx.color_scheme_used,
                    rare: parent_rare.as_ref(),
                };
                resolve_container_custom_value(name, &parent_style, registry, &parent_cx)
            }
            None => reg.and_then(|r| r.compute_initial(cx)),
        }
    };
    match keyword {
        CssWideKeyword::Revert | CssWideKeyword::RevertLayer => None,
        CssWideKeyword::Initial => Some(reg.and_then(|r| r.compute_initial(cx))),
        CssWideKeyword::Inherit => Some(resolve_inherit(style_cx)),
        CssWideKeyword::Unset => {
            if reg.is_none_or(|r| r.inherits) {
                Some(resolve_inherit(style_cx))
            } else {
                Some(reg.and_then(|r| r.compute_initial(cx)))
            }
        }
    }
}

fn variable_values_style_eq(a: Option<&VariableValue>, b: Option<&VariableValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(VariableValue::Raw(x)), Some(VariableValue::Raw(y))) => {
            x.trim_matches(is_css_white_space) == y.trim_matches(is_css_white_space)
        }
        (Some(VariableValue::Typed(x)), Some(VariableValue::Typed(y))) => {
            Arc::ptr_eq(x, y) || x.value.style_query_eq(&y.value)
        }
        _ => false,
    }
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
            ("  STYLE(--foo: bar) ", "style(--foo: bar)"),
            ("  UNKNOWN(foo) ", "UNKNOWN(foo)"),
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
        let rare = crate::values::RareComputeContext {
            container_sizes: ContainerUnitSizes {
                inline: Some(400.0),
                block: Some(300.0),
            },
            ..crate::values::RareComputeContext::plain()
        };
        let mut cx = ComputeContext::plain(16.0);
        cx.rare = Some(&rare);
        assert!(cq_query.queries()[0].evaluate(box_200_100, &cx));
    }

    #[test]
    fn container_units_resolution_and_viewport_fallback() {
        let vp_used = std::cell::Cell::new(false);
        let cq_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let rare = crate::values::RareComputeContext {
            container_sizes: ContainerUnitSizes {
                inline: Some(200.0),
                block: None,
            },
            container_units_used: Some(&cq_used),
            ..crate::values::RareComputeContext::plain()
        };
        let mut cx = ComputeContext::plain(16.0);
        cx.viewport = Some((SizeF::new(800.0, 600.0), &vp_used));
        cx.rare = Some(&rare);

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
        assert!(!rules.has_style_container_queries());
        assert!(!rules.has_style_inherit_queries());
    }

    fn eval_style(
        query: &str,
        size: ContainerQuerySize,
        cx: &ComputeContext<'_>,
        style: &ComputedStyle,
        parent: Option<&ComputedStyle>,
        registry: &PropertyRegistry,
    ) -> bool {
        let list = ContainerQueryList::parse(query).expect("valid query");
        let mut style_cx = StyleEvalContext {
            style,
            parent_style: ParentStyleLookup::Resolved(parent),
            registry,
        };
        list.queries()
            .iter()
            .any(|q| q.evaluate_with_style(size, cx, Some(&mut style_cx)))
    }

    fn register_props(decls: &[&str]) -> Arc<PropertyRegistry> {
        let css = decls.join("\n");
        let sheet = StyleSheetContents::parse(&css, None);
        let env = MediaEnvironment::new(800.0, 600.0, 1.0);
        let mut rules = RuleSet::default();
        rules.add_rules(sheet.rules(), &env, 0);
        PropertyRegistry::build(
            rules.properties().iter().map(|p| &p.rule.registration),
            &[],
            1,
        )
    }

    fn set_raw_var(style: &mut ComputedStyle, name: &str, value: Option<&str>) {
        style.variables.set_value(
            Arc::from(name),
            value.map(|v| VariableValue::Raw(Arc::from(v))),
        );
    }

    fn set_typed_var(
        style: &mut ComputedStyle,
        registry: &PropertyRegistry,
        cx: &ComputeContext<'_>,
        name: &str,
        value: &str,
    ) {
        let reg = registry.get(name).expect("registered property");
        let spec =
            SpecifiedCustomValue::parse_for_syntax(value, &reg.syntax).expect("valid syntax value");
        let typed = VariableValue::Typed(Arc::new(spec.compute(cx)));
        if reg.inherits {
            style.variables.set_value(Arc::from(name), Some(typed));
        } else {
            style
                .rare_mut()
                .non_inherited_variables
                .set_value(Arc::from(name), Some(typed));
        }
    }

    #[test]
    fn style_query_parsing_and_serialization() {
        // Every known condition from WPT `at-container-style-parsing.html`.
        for known in [
            "style(--my-prop: foo)",
            "style(--my-prop: foo - bar ())",
            "style(not ((--foo: calc(10px + 2em)) and ((--foo: url(x)))))",
            "style((--foo: bar) or (--bar: 10px))",
            "style(--my-prop:)",
            "style(--my-prop: )",
            "style(--foo: bar !important)",
            "style(--foo)",
            "style(--my-prop: attr(data-foo))",
            "style(--foo >= --bar)",
            "style(--foo = --bar)",
            "style(--foo <= --bar)",
            "style(10px > 10em)",
            "style(--foo >= 10em)",
            "style(10px > --bar)",
            "style(10px = --bar)",
            "style(--foo < --bar)",
            "style(10px <= 10em)",
            "style(10px = 10em)",
            "style(10px <= calc(10em + 20em))",
            "style(calc(10em + 20em) < 10px)",
            "style(--foo < 10em)",
            "style(10px <= --bar)",
            "style(--foo < --bar <= --baz)",
            "style(--foo >= --bar > --baz)",
            "style(--foo > 10px > 10em)",
            "style(10px < --foo < 10em)",
            "style(10px < --foo <= 10em)",
            "style(10px <= --foo < 10em)",
            "style(10px > 10em > --foo)",
            "style(10px < 10em < 10)",
            "style(var(--p) < calc(100 + 200))",
            "style(attr(data-foo type(<number>)) < var(--p) < var(--q))",
            "style(--foo < initial)",
            "style(10px <= env(safe-area-inset-top) < 20px)",
            "style(10px <= calc(env(viewport-segment-width 0 1, 5px) * 2))",
        ] {
            let parsed = ContainerQueryList::parse(known)
                .unwrap_or_else(|| panic!("expected valid style query: {known}"));
            let q = &parsed.queries()[0];
            assert!(
                q.has_style_feature(),
                "expected has_style_feature for {known}"
            );
            assert!(
                !q.has_unknown_feature(),
                "expected known style query (not unknown) for {known}"
            );
            assert!(
                q.is_unnamed_pure_style(),
                "expected unnamed pure style: {known}"
            );
        }

        // Every unknown condition from WPT `at-container-style-parsing.html`.
        for unknown in [
            "style(--foo: bar;)",
            "style(style(--foo: bar))",
            "style(10px < 10em > 10)",
            "style( < 10em)",
            "style(10px < 10em !)",
            "style(10px ! < 10em)",
            "style(--foo: bar !baz)",
            "style(10px = 10em = 10px)",
            // An `env()`'s own syntax is checked, as a `var()`'s is.
            "style(env(1px) > 1px)",
            "style(calc(1px + env(a, !)) > 1px)",
        ] {
            let parsed = ContainerQueryList::parse(unknown)
                .unwrap_or_else(|| panic!("expected valid unknown rule: {unknown}"));
            let q = &parsed.queries()[0];
            assert!(
                q.has_unknown_feature(),
                "expected unknown style query for {unknown}"
            );
        }

        // Every serialization rule from WPT `at-container-style-serialization.html`
        // plus `container-rule-cssom.html`.
        for (input, expected) in [
            ("style(        --foo:bar)", "style(--foo: bar)"),
            ("STyle(--foo:    )", "style(--foo: )"),
            ("STyle(--foo:)", "style(--foo: )"),
            ("STyle(--foo)", "style(--foo)"),
            (
                "style(  ( --FOO: BAR) OR ( prop: val  ) )",
                "style((--FOO: BAR) or ( prop: val  ))",
            ),
            ("style (--foo: bar)", "style (--foo: bar)"),
            ("style(--foo: bar   baz)", "style(--foo: bar   baz)"),
            ("style(--foo:2.100  )", "style(--foo: 2.100)"),
            ("style((--foo: bar))", "style((--foo: bar))"),
            ("style(((--foo: bar)))", "style(((--foo: bar)))"),
            ("style(( (  (( (--foo )) )  )))", "style((((((--foo))))))"),
            ("style((not ((--foo: BAR))))", "style((not ((--foo: BAR))))"),
            (
                "style(((--FOO: BAR)) and (--bar: foo))",
                "style(((--FOO: BAR)) and (--bar: foo))",
            ),
            (
                "style((((--foo) or ((--bar)))) and ((--baz)) and ((not ((--xyzzy)))))",
                "style((((--foo) or ((--bar)))) and ((--baz)) and ((not ((--xyzzy)))))",
            ),
            (
                "style((((--a: b) or ((b: a)))) and ((--baz)) and ((not ((x: y)))))",
                "style((((--a: b) or ((b: a)))) and ((--baz)) and ((not ((x: y)))))",
            ),
            ("style(--\\{foo  : bar)", "style(--\\{foo: bar)"),
            (
                "style(100px  > --\\{foo >10px)",
                "style(100px > --\\{foo > 10px)",
            ),
            ("style(--x > 0)", "style(--x > 0)"),
        ] {
            let parsed = ContainerQueryList::parse(input)
                .unwrap_or_else(|| panic!("expected valid prelude: {input}"));
            assert_eq!(parsed.to_css(), expected, "prelude: {input}");
        }
    }

    #[test]
    fn style_query_declaration_evaluation() {
        let registry = register_props(&[
            "@property --reg-len { syntax: '<length>'; inherits: false; initial-value: 10px; }",
            "@property --reg-color { syntax: '<color>'; inherits: false; initial-value: red; }",
            "@property --reg-a { syntax: 'a'; inherits: true; initial-value: a; }",
        ]);
        let mut parent = ComputedStyle::initial();
        set_raw_var(&mut parent, "--inherited", Some("baz"));
        set_raw_var(&mut parent, "--overridden", Some("baz"));

        let mut style = ComputedStyle::initial();
        style.font_mut().size = 20.0;
        style.rare_inherited_mut().color_scheme = computed_style::ColorScheme::from_tokens(
            vec![computed_style::ColorSchemeToken::Dark],
            false,
        );
        set_raw_var(&mut style, "--foo", Some("bar "));
        set_raw_var(&mut style, "--num", Some("100.00"));
        set_raw_var(&mut style, "--spaces", Some("a   b"));
        set_raw_var(&mut style, "--space", Some(""));
        set_raw_var(&mut style, "--explicit-invalid", None);
        set_raw_var(&mut style, "--inherited", Some("baz"));
        set_raw_var(&mut style, "--overridden", Some("bar"));

        let rare = crate::values::RareComputeContext {
            container_sizes: ContainerUnitSizes {
                inline: Some(200.0),
                block: None,
            },
            ..crate::values::RareComputeContext::plain()
        };
        let mut cx = ComputeContext::plain(20.0);
        cx.color_scheme = computed_style::UsedColorScheme::Dark;
        cx.rare = Some(&rare);
        set_typed_var(&mut parent, &registry, &cx, "--reg-len", "100px");
        set_typed_var(&mut style, &registry, &cx, "--reg-len", "100px");
        set_typed_var(
            &mut style,
            &registry,
            &cx,
            "--reg-color",
            "light-dark(white, oklch(50% 0.000004 40))",
        );

        let no_size = ContainerQuerySize::Ineligible;
        // Trimmed outer spaces, preserved inner spaces & exact spelling, !important.
        assert!(eval_style(
            "style(--foo: bar)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--foo: bar !important)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--num: 100.00)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--num: 100.0)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--spaces: a   b)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--spaces: a b)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));

        // Empty value vs guaranteed-invalid vs boolean.
        assert!(eval_style(
            "style(--space: )",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--space)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--unset-var: )",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--unset-var)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "not style(--unset-var)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));

        // `var()` substitution (including self-reference with no cycle) & guaranteed-invalid match.
        assert!(eval_style(
            "style(--foo: var(--foo))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--foo: var(--missing, bar))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--foo: var(--missing))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--unset-var: var(--missing))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));

        // CSS-wide keywords: initial, inherit, unset (on child and on :root), revert/revert-layer.
        assert!(eval_style(
            "style(--unset-var: initial)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--explicit-invalid: initial)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--inherited: inherit)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--overridden: inherit)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--unset-var: unset)",
            no_size,
            &cx,
            &style,
            None,
            &registry
        ));
        assert!(!eval_style(
            "style(--foo: revert)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "not style(--foo: revert)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--foo: revert-layer)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        // Even when the queried custom property itself is unset (`None`),
        // `revert` and `revert-layer` must still evaluate to `false`.
        assert!(!eval_style(
            "style(--unset-var: revert)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--unset-var: revert-layer)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));

        // Registered typed values: em, cqi, light-dark, CSS Color 4 powerless hue, IACVT -> false.
        assert!(eval_style(
            "style(--reg-len: 5em)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--reg-len: 50cqi)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--reg-len)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--reg-len: initial)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--reg-len: unset)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--reg-color: oklch(50% 0.000004 200))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--reg-a: a)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(eval_style(
            "style(--reg-a: initial)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--reg-a)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        // IACVT for registered property MUST evaluate to false (not fall back to initial `a`).
        assert!(!eval_style(
            "style(--reg-a: b)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style(--reg-a: var(--missing))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));

        // Combined size (unknown on Ineligible) `or` style (true) -> true;
        // unknown feature `or` style (true) -> false (selection fails).
        assert!(eval_style(
            "(width >= 0px) or style(--foo: bar)",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
        assert!(!eval_style(
            "style((unknown) or (--foo: bar))",
            no_size,
            &cx,
            &style,
            Some(&parent),
            &registry
        ));
    }

    #[test]
    fn style_query_range_evaluation() {
        let registry = register_props(&[
            "@property --length { syntax: '<length>'; inherits: false; initial-value: 10px; }",
            "@property --number { syntax: '<number>'; inherits: true; initial-value: 0; }",
            "@property --percentage { syntax: '<percentage>'; inherits: true; initial-value: 30%; }",
            "@property --angle { syntax: '<angle>'; inherits: true; initial-value: 3deg; }",
            "@property --time { syntax: '<time>'; inherits: true; initial-value: 3s; }",
            "@property --resolution { syntax: '<resolution>'; inherits: true; initial-value: 96dpi; }",
        ]);
        let mut style = ComputedStyle::initial();
        let cx = ComputeContext::plain(16.0);
        set_raw_var(&mut style, "--x", Some("5"));
        set_raw_var(&mut style, "--y", Some("3"));
        set_raw_var(&mut style, "--z", Some("1"));
        set_raw_var(&mut style, "--px", Some("11px"));
        set_raw_var(&mut style, "--n", Some("2"));
        set_typed_var(&mut style, &registry, &cx, "--length", "5px");
        set_typed_var(&mut style, &registry, &cx, "--number", "0");
        let no_size = ContainerQuerySize::Ineligible;

        // Pure literal and calc comparisons.
        for (q, expected) in [
            ("style(5 >= calc(3 + 1))", true),
            ("style(1px <= 1em)", true),
            ("style(0 = 0px)", true),
            ("style(0 = 0deg)", false),
            ("style(0 >= 0px)", true),
            ("style(0 < 3px)", true),
            ("style(3turn > 3deg)", true),
            ("style(3% >= 3%)", true),
            ("style(3s > 3ms)", true),
            ("style(3dppx > 96dpi)", true),
            ("style(10px <= 10px < 11px)", true),
            ("style(3px > 3)", false),
            ("style(3em > 3deg)", false),
            ("style(1px >= 1%) or style(1px <= 1%)", false),
            // Custom properties & var() in ranges.
            ("style(3 < --x <= 5)", true),
            ("style(3 < --x < 5)", false),
            ("style(--x >= --y > --z)", true),
            ("style(--px > 3px)", true),
            ("style(--px <= 10em)", true),
            ("style(--px >= 3ms)", false),
            ("style(calc(var(--x) + 1) >= var(--y))", true),
            ("style(mod(var(--n), 2) = 0)", true),
            ("style(var(--unknown-prop, 20px) > 10px)", true),
            // Registered properties & CSS-wide `initial`.
            ("style(--length < initial)", true),
            ("style(--length > 3)", false),
            ("style(--number = 0)", true),
            ("style(--number = 0px)", false),
            ("style(--percentage >= 30%)", true),
            ("style(--angle < 1turn)", true),
            ("style(--time <= 3000ms)", true),
            ("style(3dppx > --resolution)", true),
            // `env()`, alone, in math and with a fallback.
            ("style(0px <= env(safe-area-inset-top))", true),
            ("style(0px < env(safe-area-inset-top))", false),
            ("style(calc(env(safe-area-inset-top) + 2px) = 2px)", true),
            ("style(env(unknown, 20px) > 10px)", true),
            ("style(env(unknown, var(--px)) = 11px)", true),
            ("style(env(unknown) >= 0px)", false),
            ("not style(env(unknown) >= 0px)", true),
            // As a declaration's value.
            ("style(--length: env(safe-area-inset-top))", false),
            ("style(--length: env(unknown, 5px))", true),
            ("style(--x: env(unknown, 5))", true),
            // Unsupported `attr()` is known and evaluates to `false` (so `not` is `true`).
            ("style(1px < attr(xyzzy type(<length>)) < 10px)", false),
            ("not style(1px < attr(xyzzy type(<length>)) < 10px)", true),
            (
                "style(calc(attr(xyzzy type(<length>)) + env(safe-area-inset-top)) >= 0px)",
                false,
            ),
        ] {
            assert_eq!(
                eval_style(q, no_size, &cx, &style, None, &registry),
                expected,
                "query: {q}"
            );
        }
    }

    #[test]
    fn rule_set_tracks_style_queries_and_resolves_query_urls() {
        let base = UrlContext::new(
            url::Url::parse("https://example.com/dir/page.html").unwrap(),
            "",
        );
        let sheet = StyleSheetContents::parse(
            "@container style(--img: url(pic.png)) { .a { color: green; } }
             @container style(--x: inherit) { .b { color: blue; } }",
            Some(base),
        );
        let env = MediaEnvironment::new(800.0, 600.0, 1.0);
        let mut rules = RuleSet::default();
        rules.add_rules(sheet.rules(), &env, 0);
        assert!(rules.has_container_queries());
        assert!(rules.has_style_container_queries());
        assert!(rules.has_style_inherit_queries());

        // Verify relative URL in `style(--img: url(pic.png))` resolves against `base`.
        let registry = register_props(&[
            "@property --img { syntax: '<url>'; inherits: false; initial-value: url(https://example.com/other.png); }",
        ]);
        let cx = ComputeContext::plain(16.0);
        let mut style = ComputedStyle::initial();
        set_typed_var(
            &mut style,
            &registry,
            &cx,
            "--img",
            "url(https://example.com/dir/pic.png)",
        );
        let qid = rules.container_query_id(0).expect("query id for .a");
        let node = rules.container_query_node(qid);
        let mut style_cx = StyleEvalContext {
            style: &style,
            parent_style: ParentStyleLookup::Resolved(None),
            registry: &registry,
        };
        assert!(node.query.queries()[0].evaluate_with_style(
            ContainerQuerySize::Ineligible,
            &cx,
            Some(&mut style_cx),
        ));
    }
}
