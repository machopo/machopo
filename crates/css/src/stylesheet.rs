//! Parsing stylesheets and declaration blocks with `cssparser`.
//!
//! Style rules, the conditional group rules `@media` and `@supports` with
//! the rules in them, `@layer` block and statement rules, `@import`s where
//! one may be, `@keyframes` with its keyframes, and `@font-face` rules are
//! kept; every other at-rule (`@namespace`, ...) is dropped, as is a rule
//! whose selector we can't parse.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use cssparser::{
    AtRuleParser, BasicParseErrorKind, CowRcStr, DeclarationParser, ParseError, ParseErrorKind,
    Parser, ParserInput, ParserState, QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser,
    StyleSheetParser, ToCss, match_ignore_ascii_case,
};
use selectors::SelectorList;
use selectors::parser::{ParseRelative, SelectorParseErrorKind};

use computed_style::AnimationName;

use crate::animation::{animation_name_to_css, is_reserved};
use crate::container::ContainerQueryList;
use crate::css_url_data::UrlContext;
use crate::font_face::FontFaceRule;
use crate::import::{
    ImportPrelude, ImportRule, ImportedSheet, can_insert, imports_of, parse_import_prelude,
};
use crate::inspector::{Recorder, SourceRule, SourceRuleKind};
use crate::media::{MediaEnvironment, MediaQueryList};
use crate::properties::{DeclarationError, LonghandId, Shorthand};
use crate::property_registry::{PropertyRule, is_valid_custom_property_name};
use crate::property_set::{CssPropertyValueSet, PropertyValue, parse_property};
use crate::rule_set::RuleSet;
use crate::selector::{Impl, SelectorParser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    UserAgent,
    Author,
}

/// The declarations of a block or a `style` attribute.
pub(crate) fn parse_declaration_list(
    input: &mut Parser<'_, '_>,
    log: &mut ParseLog,
) -> CssPropertyValueSet {
    let mut parser = DeclarationListParser {
        parsed: Vec::new(),
        log,
        keyframe: false,
    };
    // Errors are already logged; the invalid declaration is dropped.
    for _ in RuleBodyParser::new(input, &mut parser) {}
    CssPropertyValueSet::from_parsed(parser.parsed)
}

/// A rule of a sheet or of a group rule (Blink's `StyleRuleBase`).
#[derive(Clone)]
pub enum CssRule {
    Style(Arc<StyleRule>),
    NestedDeclarations(Arc<NestedDeclarationsRule>),
    /// Only ever a sheet's own, before all but `@layer` statements.
    Import(Arc<ImportRule>),
    Media(Arc<MediaRule>),
    Supports(Arc<SupportsRule>),
    Container(Arc<ContainerRule>),
    Scope(Arc<ScopeRule>),
    LayerBlock(Arc<LayerBlockRule>),
    LayerStatement(Arc<LayerStatementRule>),
    Keyframes(Arc<KeyframesRule>),
    /// Only ever one of a `@keyframes`' rules.
    Keyframe(Arc<KeyframeRule>),
    FontFace(Arc<FontFaceRule>),
    Property(Arc<PropertyRule>),
}

/// Closest enclosing style-rule or `@scope` context controlling relative
/// selector parsing (`ParseRelative`) and bare `CSSNestedDeclarations`
/// ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeContext {
    None,
    StyleRule,
    Scope,
}

impl ScopeContext {
    /// The `selectors` relative-parsing mode for style rules and `<scope-start>`
    /// preludes directly inside this context.
    #[inline]
    pub const fn selector_relative(self) -> ParseRelative {
        match self {
            Self::None => ParseRelative::No,
            Self::StyleRule => ParseRelative::ForNesting,
            Self::Scope => ParseRelative::ForScope,
        }
    }
}

/// Dual-axis nesting context passed through stylesheet parsing, `insertRule`,
/// and `selectorText` mutation:
/// - `scope`: closest enclosing `StyleRule` or `@scope` ancestor;
/// - `in_style_rule`: whether any ancestor is a `StyleRule` (controls whether
///   statement `@layer` and name-defining at-rules like `@keyframes` /
///   `@font-face` / `@property` are allowed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NestingContext {
    pub scope: ScopeContext,
    pub in_style_rule: bool,
}

impl NestingContext {
    pub const NONE: Self = Self {
        scope: ScopeContext::None,
        in_style_rule: false,
    };
    pub const STYLE_RULE: Self = Self {
        scope: ScopeContext::StyleRule,
        in_style_rule: true,
    };
    pub const TOP_LEVEL_SCOPE: Self = Self {
        scope: ScopeContext::Scope,
        in_style_rule: false,
    };
}

/// Whether any `@media` rule in `rules` (including nested rules) evaluates a
/// font-metric length unit (`ex`/`cap`/`ch`/`ic`/`lh` or root variants).
pub fn rules_use_font_metric_media(rules: &[CssRule]) -> bool {
    rules.iter().any(|rule| match rule {
        CssRule::Import(import) => {
            import.media.uses_font_metrics() || rules_use_font_metric_media(import.rules())
        }
        CssRule::Media(media) => {
            media.media.uses_font_metrics() || rules_use_font_metric_media(&media.rules)
        }
        CssRule::Supports(supports) => rules_use_font_metric_media(&supports.rules),
        CssRule::Container(container) => rules_use_font_metric_media(&container.rules),
        CssRule::Scope(scope) => rules_use_font_metric_media(&scope.rules),
        CssRule::LayerBlock(layer) => rules_use_font_metric_media(&layer.rules),
        CssRule::Style(style) => rules_use_font_metric_media(&style.rules),
        CssRule::NestedDeclarations(_)
        | CssRule::LayerStatement(_)
        | CssRule::Keyframes(_)
        | CssRule::Keyframe(_)
        | CssRule::FontFace(_)
        | CssRule::Property(_) => false,
    })
}

/// Bare declarations appearing after a child rule in a style rule, or inside a
/// conditional / `@layer` rule nested within a style rule (CSS Nesting 1 § 4;
/// Blink's `StyleRuleNestedDeclarations`).
pub struct NestedDeclarationsRule {
    pub block: Arc<CssPropertyValueSet>,
}

impl NestedDeclarationsRule {
    /// `cssText`: its serialized declaration list (empty when cleared; parent
    /// rules omit empty `CSSNestedDeclarations` items from their own `cssText`).
    pub fn css_text(&self) -> String {
        self.block.css_text()
    }

    /// Its declarations, for `CSSNestedDeclarations.style`.
    pub fn style(&self) -> &CssPropertyValueSet {
        &self.block
    }

    /// This rule with `block` as its declarations.
    pub fn with_style(&self, block: CssPropertyValueSet) -> Self {
        Self {
            block: Arc::new(block),
        }
    }
}

/// A dot-separated `<layer-name>`: `<ident> [ '.' <ident> ]*` (CSS Cascade 5
/// § 6.4.1). Each segment is stored unescaped as parsed; serialization escapes
/// each segment as a CSS identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LayerName(Box<[Arc<str>]>);

impl LayerName {
    pub fn segments(&self) -> &[Arc<str>] {
        &self.0
    }

    pub fn write_css(&self, out: &mut String) {
        for (i, segment) in self.0.iter().enumerate() {
            if i > 0 {
                out.push('.');
            }
            let _ = cssparser::serialize_identifier(segment, out);
        }
    }

    pub fn to_css_string(&self) -> String {
        let mut out = String::new();
        self.write_css(&mut out);
        out
    }
}

/// `@layer <name>? { ... }` (Blink's `StyleRuleLayerBlock`).
pub struct LayerBlockRule {
    /// `None` for an anonymous `@layer { ... }` block.
    pub name: Option<LayerName>,
    pub rules: Vec<CssRule>,
}

impl LayerBlockRule {
    /// `CSSLayerBlockRule.name`: serialized layer name, or `""` for an
    /// anonymous layer.
    pub fn name_text(&self) -> String {
        self.name
            .as_ref()
            .map_or_else(String::new, LayerName::to_css_string)
    }
}

/// `@layer <name>, ...;` (Blink's `StyleRuleLayerStatement`).
pub struct LayerStatementRule {
    pub names: Box<[LayerName]>,
}

impl LayerStatementRule {
    /// `CSSLayerStatementRule.nameList`: each layer name serialized in order.
    pub fn name_list(&self) -> Vec<String> {
        self.names.iter().map(LayerName::to_css_string).collect()
    }
}

/// `@media` (Blink's `StyleRuleMedia`): its rules apply while its queries
/// match.
pub struct MediaRule {
    pub media: Arc<MediaQueryList>,
    pub rules: Vec<CssRule>,
}

/// `@supports` (Blink's `StyleRuleSupports`): its rules apply if its
/// condition holds, which is worked out as it is parsed (it never changes).
pub struct SupportsRule {
    /// The condition as written, white space simplified (Blink's
    /// `condition_text_`).
    pub condition: String,
    pub supported: bool,
    pub rules: Vec<CssRule>,
}

/// `@container` (Blink's `StyleRuleContainer`): its rules apply dynamically
/// against each element's selected ancestor query container(s).
pub struct ContainerRule {
    pub query: Arc<ContainerQueryList>,
    pub rules: Vec<CssRule>,
}

/// `@scope [ (<scope-start>) ]? [ to (<scope-end>) ]? { ... }` (CSS Cascade 6;
/// Blink's `StyleRuleScope`).
pub struct ScopeRule {
    /// `<scope-start>` selector list, or `None` for an implicit (prelude-less)
    /// `@scope`.
    pub start: Option<SelectorList<Impl>>,
    /// `<scope-end>` selector list (parsed under `ParseRelative::ForScope`),
    /// or `None` when omitted.
    pub end: Option<SelectorList<Impl>>,
    pub rules: Vec<CssRule>,
}

impl ScopeRule {
    /// `CSSScopeRule.start`: serialized `<scope-start>`, or `None` (`null`)
    /// when omitted.
    pub fn start_text(&self) -> Option<String> {
        self.start.as_ref().map(ToCss::to_css_string)
    }

    /// `CSSScopeRule.end`: serialized `<scope-end>`, or `None` (`null`) when
    /// omitted.
    pub fn end_text(&self) -> Option<String> {
        self.end.as_ref().map(ToCss::to_css_string)
    }
}

/// `@keyframes` (Blink's `StyleRuleKeyframes`): a name, and its keyframes
/// in the order written.
pub struct KeyframesRule {
    /// As written: names match case-sensitively.
    pub name: Arc<str>,
    /// Each a [`CssRule::Keyframe`].
    pub rules: Vec<CssRule>,
}

impl KeyframesRule {
    pub fn keyframes(&self) -> impl Iterator<Item = &Arc<KeyframeRule>> {
        self.rules.iter().filter_map(|rule| match rule {
            CssRule::Keyframe(keyframe) => Some(keyframe),
            _ => None,
        })
    }
}

/// One keyframe of a `@keyframes` (Blink's `StyleRuleKeyframe`): where it
/// is in the animation and its declarations, none `!important` and none
/// of `animation-*` but `animation-timing-function` (css-animations 1).
pub struct KeyframeRule {
    /// From 0 to 1 (`from` is 0, `to` 1), in the order written.
    pub offsets: Vec<f32>,
    pub block: CssPropertyValueSet,
}

impl KeyframeRule {
    /// `keyText`: each offset a percentage, `from` and `to` too (Blink's
    /// `StyleRuleKeyframe::KeyText`).
    pub fn key_text(&self) -> String {
        let mut out = String::new();
        for (i, offset) in self.offsets.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            crate::values::write_number(&mut out, f64::from(*offset) * 100.0);
            out.push('%');
        }
        out
    }

    /// `cssText`: `0% { top: 0px; }`, and `0% { }` with no declarations.
    pub fn css_text(&self) -> String {
        let declarations = self.block.css_text();
        if declarations.is_empty() {
            format!("{} {{ }}", self.key_text())
        } else {
            format!("{} {{ {declarations} }}", self.key_text())
        }
    }
}

impl CssRule {
    /// Whether `self` and `other` are the same rule: rules never change, so
    /// the same `Arc`.
    pub fn same(&self, other: &CssRule) -> bool {
        match (self, other) {
            (Self::Style(a), Self::Style(b)) => Arc::ptr_eq(a, b),
            (Self::NestedDeclarations(a), Self::NestedDeclarations(b)) => Arc::ptr_eq(a, b),
            (Self::Import(a), Self::Import(b)) => Arc::ptr_eq(a, b),
            (Self::Media(a), Self::Media(b)) => Arc::ptr_eq(a, b),
            (Self::Supports(a), Self::Supports(b)) => Arc::ptr_eq(a, b),
            (Self::Container(a), Self::Container(b)) => Arc::ptr_eq(a, b),
            (Self::Scope(a), Self::Scope(b)) => Arc::ptr_eq(a, b),
            (Self::LayerBlock(a), Self::LayerBlock(b)) => Arc::ptr_eq(a, b),
            (Self::LayerStatement(a), Self::LayerStatement(b)) => Arc::ptr_eq(a, b),
            (Self::Keyframes(a), Self::Keyframes(b)) => Arc::ptr_eq(a, b),
            (Self::Keyframe(a), Self::Keyframe(b)) => Arc::ptr_eq(a, b),
            (Self::FontFace(a), Self::FontFace(b)) => Arc::ptr_eq(a, b),
            (Self::Property(a), Self::Property(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The style rule it is; `None` for any other rule.
    pub fn as_style(&self) -> Option<&Arc<StyleRule>> {
        match self {
            Self::Style(rule) => Some(rule),
            _ => None,
        }
    }

    /// The nested declarations rule it is; `None` for any other rule.
    pub fn as_nested_declarations(&self) -> Option<&Arc<NestedDeclarationsRule>> {
        match self {
            Self::NestedDeclarations(rule) => Some(rule),
            _ => None,
        }
    }

    /// The `@import` it is; `None` for any other rule.
    pub fn as_import(&self) -> Option<&Arc<ImportRule>> {
        match self {
            Self::Import(rule) => Some(rule),
            _ => None,
        }
    }

    /// The layer block rule it is; `None` for any other rule.
    pub fn as_layer_block(&self) -> Option<&Arc<LayerBlockRule>> {
        match self {
            Self::LayerBlock(rule) => Some(rule),
            _ => None,
        }
    }

    /// The layer statement rule it is; `None` for any other rule.
    pub fn as_layer_statement(&self) -> Option<&Arc<LayerStatementRule>> {
        match self {
            Self::LayerStatement(rule) => Some(rule),
            _ => None,
        }
    }

    /// The `@container` rule it is; `None` for any other rule.
    pub fn as_container(&self) -> Option<&Arc<ContainerRule>> {
        match self {
            Self::Container(rule) => Some(rule),
            _ => None,
        }
    }

    /// The `@scope` rule it is; `None` for any other rule.
    pub fn as_scope(&self) -> Option<&Arc<ScopeRule>> {
        match self {
            Self::Scope(rule) => Some(rule),
            _ => None,
        }
    }

    /// The `@property` rule it is; `None` for any other rule.
    pub fn as_property(&self) -> Option<&Arc<PropertyRule>> {
        match self {
            Self::Property(rule) => Some(rule),
            _ => None,
        }
    }

    /// `cssText` (CSSOM's "serialize a CSS rule", as Blink writes it).
    pub fn css_text(&self) -> String {
        match self {
            Self::Style(rule) => rule.css_text(),
            Self::NestedDeclarations(rule) => rule.css_text(),
            Self::Import(rule) => rule.css_text(),
            Self::Media(rule) => {
                let mut out = format!("@media {}", rule.media.to_css());
                write_child_rules(&rule.rules, &mut out);
                out
            }
            Self::Supports(rule) => {
                let mut out = format!("@supports {}", rule.condition);
                write_child_rules(&rule.rules, &mut out);
                out
            }
            Self::Container(rule) => {
                let mut out = format!("@container {}", rule.query.to_css());
                write_child_rules(&rule.rules, &mut out);
                out
            }
            Self::Scope(rule) => {
                let mut out = String::from("@scope");
                write_scope_boundaries(rule.start.as_ref(), rule.end.as_ref(), &mut out);
                write_child_rules(&rule.rules, &mut out);
                out
            }
            Self::LayerBlock(rule) => {
                let mut out = String::from("@layer");
                if let Some(name) = &rule.name {
                    out.push(' ');
                    name.write_css(&mut out);
                }
                write_child_rules(&rule.rules, &mut out);
                out
            }
            Self::LayerStatement(rule) => {
                let mut out = String::from("@layer ");
                for (i, name) in rule.names.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    name.write_css(&mut out);
                }
                out.push(';');
                out
            }
            // Blink's `CSSKeyframesRule::cssText`: ` { ` and a line break,
            // then each keyframe on a line of its own.
            Self::Keyframes(rule) => {
                let mut out = String::from("@keyframes ");
                animation_name_to_css(&AnimationName::Name(rule.name.clone()), &mut out);
                out.push_str(" { \n");
                for keyframe in rule.keyframes() {
                    out.push_str("  ");
                    out.push_str(&keyframe.css_text());
                    out.push('\n');
                }
                out.push('}');
                out
            }
            Self::Keyframe(rule) => rule.css_text(),
            Self::FontFace(rule) => rule.css_text(),
            Self::Property(rule) => rule.css_text(),
        }
    }

    /// A conditional group rule's `conditionText`; `None` for any other.
    pub fn condition_text(&self) -> Option<String> {
        match self {
            Self::Style(_)
            | Self::NestedDeclarations(_)
            | Self::Import(_)
            | Self::Scope(_)
            | Self::LayerBlock(_)
            | Self::LayerStatement(_)
            | Self::Keyframes(_)
            | Self::Keyframe(_)
            | Self::FontFace(_)
            | Self::Property(_) => None,
            Self::Media(rule) => Some(rule.media.to_css()),
            Self::Supports(rule) => Some(rule.condition.clone()),
            Self::Container(rule) => Some(rule.query.to_css()),
        }
    }

    /// A grouping rule's rules (including a style rule's nested rules), or a
    /// `@keyframes`' keyframes; `None` for nested declarations, a layer
    /// statement rule, or a keyframe, and for an `@import`: those of the
    /// sheet it imported are that sheet's.
    pub fn child_rules(&self) -> Option<&[CssRule]> {
        match self {
            Self::NestedDeclarations(_)
            | Self::Import(_)
            | Self::LayerStatement(_)
            | Self::Keyframe(_)
            | Self::FontFace(_)
            | Self::Property(_) => None,
            Self::Style(rule) => Some(&rule.rules),
            Self::Media(rule) => Some(&rule.rules),
            Self::Supports(rule) => Some(&rule.rules),
            Self::Container(rule) => Some(&rule.rules),
            Self::Scope(rule) => Some(&rule.rules),
            Self::LayerBlock(rule) => Some(&rule.rules),
            Self::Keyframes(rule) => Some(&rule.rules),
        }
    }

    /// This grouping rule (or `@keyframes`) with `rules` as its rules.
    ///
    /// # Panics
    ///
    /// If it is not a grouping rule or `@keyframes`.
    pub fn with_child_rules(&self, rules: Vec<CssRule>) -> CssRule {
        match self {
            Self::NestedDeclarations(_)
            | Self::Import(_)
            | Self::LayerStatement(_)
            | Self::Keyframe(_)
            | Self::FontFace(_)
            | Self::Property(_) => {
                panic!("rule has no child rules")
            }
            Self::Style(rule) => Self::Style(Arc::new(StyleRule {
                selectors: rule.selectors.clone(),
                block: rule.block.clone(),
                rules,
            })),
            Self::Keyframes(rule) => Self::Keyframes(Arc::new(KeyframesRule {
                name: rule.name.clone(),
                rules,
            })),
            Self::Media(rule) => Self::Media(Arc::new(MediaRule {
                media: rule.media.clone(),
                rules,
            })),
            Self::Supports(rule) => Self::Supports(Arc::new(SupportsRule {
                condition: rule.condition.clone(),
                supported: rule.supported,
                rules,
            })),
            Self::Container(rule) => Self::Container(Arc::new(ContainerRule {
                query: rule.query.clone(),
                rules,
            })),
            Self::Scope(rule) => Self::Scope(Arc::new(ScopeRule {
                start: rule.start.clone(),
                end: rule.end.clone(),
                rules,
            })),
            Self::LayerBlock(rule) => Self::LayerBlock(Arc::new(LayerBlockRule {
                name: rule.name.clone(),
                rules,
            })),
        }
    }

    /// This `@keyframes` named `name` (`CSSKeyframesRule.name`: any
    /// string, written as a string when it isn't an identifier).
    ///
    /// # Panics
    ///
    /// If it isn't a `@keyframes`.
    pub fn with_keyframes_name(&self, name: &str) -> CssRule {
        let Self::Keyframes(rule) = self else {
            panic!("only a @keyframes has a name");
        };
        Self::Keyframes(Arc::new(KeyframesRule {
            name: Arc::from(name),
            rules: rule.rules.clone(),
        }))
    }

    /// `CSSKeyframesRule.appendRule(rule)`: this `@keyframes` with `rule`
    /// parsed as a keyframe and put last; `None` if it isn't exactly one
    /// keyframe (nothing happens, css-animations 1).
    ///
    /// # Panics
    ///
    /// If it isn't a `@keyframes`.
    pub fn append_keyframe(&self, rule: &str) -> Option<CssRule> {
        let Self::Keyframes(keyframes) = self else {
            panic!("only a @keyframes has keyframes");
        };
        let keyframe = parse_keyframe(rule)?;
        let mut rules = keyframes.rules.clone();
        rules.push(keyframe);
        Some(self.with_child_rules(rules))
    }

    /// The index of the last keyframe of this `@keyframes` whose selectors
    /// are `key` (`findRule()`, `deleteRule()`: `25%, 75%` matches only
    /// those two, in that order); `None` if none is or `key` doesn't parse.
    pub fn find_keyframe(&self, key: &str) -> Option<usize> {
        let Self::Keyframes(keyframes) = self else {
            return None;
        };
        let offsets = parse_key_text(key)?;
        keyframes.rules.iter().rposition(|rule| match rule {
            CssRule::Keyframe(keyframe) => keyframe.offsets == offsets,
            _ => false,
        })
    }

    /// This keyframe with `key` as its selectors (`keyText`); `None` if
    /// they don't parse (a `SyntaxError`).
    ///
    /// # Panics
    ///
    /// If it isn't a keyframe.
    pub fn with_key_text(&self, key: &str) -> Option<CssRule> {
        let Self::Keyframe(keyframe) = self else {
            panic!("only a keyframe has a key");
        };
        Some(Self::Keyframe(Arc::new(KeyframeRule {
            offsets: parse_key_text(key)?,
            block: keyframe.block.clone(),
        })))
    }

    /// This keyframe with `block` as its declarations (its `style`
    /// changed).
    ///
    /// # Panics
    ///
    /// If it isn't a keyframe.
    pub fn with_keyframe_block(&self, block: CssPropertyValueSet) -> CssRule {
        let Self::Keyframe(keyframe) = self else {
            panic!("only a keyframe has a block of its own here");
        };
        Self::Keyframe(Arc::new(KeyframeRule {
            offsets: keyframe.offsets.clone(),
            block,
        }))
    }

    /// This media rule or `@import` with `media` as its queries.
    ///
    /// # Panics
    ///
    /// If it is neither.
    pub fn with_media(&self, media: MediaQueryList) -> CssRule {
        let media = Arc::new(media);
        match self {
            Self::Media(rule) => Self::Media(Arc::new(MediaRule {
                media,
                rules: rule.rules.clone(),
            })),
            Self::Import(rule) => Self::Import(Arc::new(ImportRule {
                prelude: rule.prelude.clone(),
                media,
                sheet: rule.sheet.clone(),
            })),
            _ => panic!("only a media rule and an @import have media"),
        }
    }

    /// The grouping rule's `insertRule(rule, index)`: this rule with
    /// `rule` parsed and put at `index` (CSSOM's "insert a CSS rule").
    pub fn insert_rule(&self, rule: &str, index: usize) -> Result<CssRule, InsertRuleError> {
        let context = match self {
            Self::Style(_) => NestingContext::STYLE_RULE,
            Self::Scope(_) => NestingContext::TOP_LEVEL_SCOPE,
            _ => NestingContext::NONE,
        };
        self.insert_rule_in_context(rule, index, context, None)
    }

    /// The grouping rule's `insertRule(rule, index)` with explicit dual-axis
    /// [`NestingContext`] and optional `url_context` so `url()`s on the
    /// inserted rule are resolved before constructing the returned `Arc` chain
    /// (preserving `Arc::ptr_eq` with cached CSSOM rule wrappers).
    pub fn insert_rule_in_context(
        &self,
        rule: &str,
        index: usize,
        context: NestingContext,
        url_context: Option<&UrlContext>,
    ) -> Result<CssRule, InsertRuleError> {
        let existing = self.child_rules().unwrap_or_default();
        if index > existing.len() {
            return Err(InsertRuleError::IndexSize);
        }
        let mut parsed = parse_rule_in_context(rule, context)?;
        if let Some(context) = url_context {
            resolve_rule_urls(std::slice::from_mut(&mut parsed), context);
        }
        let mut rules = existing.to_vec();
        rules.insert(index, parsed);
        Ok(self.with_child_rules(rules))
    }

    /// The grouping rule's `deleteRule(index)`: this rule without the rule
    /// at `index`; `None` if there is none (`IndexSizeError`).
    pub fn delete_rule(&self, index: usize) -> Option<CssRule> {
        let rules = delete_rule(self.child_rules().unwrap_or_default(), index)?;
        Some(self.with_child_rules(rules))
    }

    /// This grouping rule with `new` where `old` (the same rule) was;
    /// `None` if `old` isn't one of its rules.
    pub fn replace_rule(&self, old: &CssRule, new: CssRule) -> Option<CssRule> {
        let rules = replace_rule(self.child_rules()?, old, new)?;
        Some(self.with_child_rules(rules))
    }
}

/// A grouping rule's block as Blink's `AppendCSSTextForItems` writes it:
/// ` {`, each rule on a line of its own indented by two spaces, `}`.
fn write_child_rules(rules: &[CssRule], out: &mut String) {
    out.push_str(" {\n");
    for rule in rules {
        let text = rule.css_text();
        if !text.is_empty() {
            out.push_str("  ");
            out.push_str(&text);
            out.push('\n');
        }
    }
    out.push('}');
}

/// An `@scope`'s boundaries, those there are, each after a space:
/// ` (<scope-start>) to (<scope-end>)`.
pub(crate) fn write_scope_boundaries(
    start: Option<&SelectorList<Impl>>,
    end: Option<&SelectorList<Impl>>,
    out: &mut String,
) {
    if let Some(start) = start {
        out.push_str(" (");
        out.push_str(&start.to_css_string());
        out.push(')');
    }
    if let Some(end) = end {
        out.push_str(" to (");
        out.push_str(&end.to_css_string());
        out.push(')');
    }
}

/// A sheet's `rules` with `rule` parsed and put at `index`, the index
/// checked first as Blink does.
fn insert_rule(
    rules: &[CssRule],
    rule: &str,
    index: usize,
    imports: ImportRules,
) -> Result<Vec<CssRule>, InsertRuleError> {
    if index > rules.len() {
        return Err(InsertRuleError::IndexSize);
    }
    let rule = parse_rule(rule, imports).ok_or(InsertRuleError::Syntax)?;
    if !can_insert(rules, index, &rule) {
        return Err(InsertRuleError::HierarchyRequest);
    }
    let mut rules = rules.to_vec();
    rules.insert(index, rule);
    Ok(rules)
}

fn delete_rule(rules: &[CssRule], index: usize) -> Option<Vec<CssRule>> {
    if index >= rules.len() {
        return None;
    }
    let mut rules = rules.to_vec();
    rules.remove(index);
    Some(rules)
}

fn replace_rule(rules: &[CssRule], old: &CssRule, new: CssRule) -> Option<Vec<CssRule>> {
    let index = rules.iter().position(|rule| rule.same(old))?;
    let mut rules = rules.to_vec();
    rules[index] = new;
    Some(rules)
}

/// A style rule: its selectors, its leading declarations, and its nested child
/// rules (Blink's `StyleRule`). A `CSSStyleRule` holds one, and keeps it when
/// it is taken out of its sheet; changing it makes another (rules are shared,
/// never changed in place).
pub struct StyleRule {
    pub selectors: SelectorList<Impl>,
    pub block: Arc<CssPropertyValueSet>,
    pub rules: Vec<CssRule>,
}

impl StyleRule {
    /// `selectorText`: its selector list, serialized.
    pub fn selector_text(&self) -> String {
        self.selectors.to_css_string()
    }

    /// Each selector of its list, serialized, with its specificity as
    /// (ids, classes and the like, elements): DevTools' `SelectorList`
    /// (Blink's `InspectorStyleSheet::BuildObjectForSelectorList`).
    pub fn selectors_for_inspector(&self) -> Vec<(String, [u32; 3])> {
        // How `selectors` packs a specificity: ten bits each, the ids
        // highest.
        const TEN_BITS: u32 = (1 << 10) - 1;
        self.selectors
            .slice()
            .iter()
            .map(|selector| {
                let specificity = selector.specificity();
                (
                    selector.to_css_string(),
                    [
                        specificity >> 20,
                        (specificity >> 10) & TEN_BITS,
                        specificity & TEN_BITS,
                    ],
                )
            })
            .collect()
    }

    /// `cssText` (CSSOM "serialize a CSS rule", matching Blink's
    /// `CSSStyleRule::cssText`): single-line `.a { color: red; }` / `.a { }`
    /// when there are no non-empty child rules, and multi-line with two-space
    /// indentation per item when nested child rules are present.
    pub fn css_text(&self) -> String {
        let declarations = self.block.css_text();
        let serialized_children: Vec<String> = self
            .rules
            .iter()
            .map(CssRule::css_text)
            .filter(|text| !text.is_empty())
            .collect();
        if serialized_children.is_empty() {
            if declarations.is_empty() {
                return format!("{} {{ }}", self.selector_text());
            }
            return format!("{} {{ {declarations} }}", self.selector_text());
        }
        let mut out = format!("{} {{\n", self.selector_text());
        if !declarations.is_empty() {
            out.push_str("  ");
            out.push_str(&declarations);
            out.push('\n');
        }
        for child in serialized_children {
            out.push_str("  ");
            out.push_str(&child);
            out.push('\n');
        }
        out.push('}');
        out
    }

    /// Its declarations, for `CSSStyleRule.style`.
    pub fn style(&self) -> &CssPropertyValueSet {
        &self.block
    }

    /// The rule with `text` as its top-level selectors; `None` if `text` isn't
    /// a valid selector list (setting `selectorText` then does nothing).
    pub fn with_selector_text(&self, text: &str) -> Option<Self> {
        self.with_selector_text_in_context(text, ScopeContext::None)
    }

    /// The rule with `text` as its selectors, parsed under `context`
    /// (`ParseRelative::No`, `ParseRelative::ForNesting`, or
    /// `ParseRelative::ForScope`).
    pub fn with_selector_text_in_context(&self, text: &str, context: ScopeContext) -> Option<Self> {
        let selectors = match context {
            ScopeContext::None => crate::selector::parse_selector_list(text)?,
            ScopeContext::StyleRule => crate::selector::parse_nested_selector_list(text)?,
            ScopeContext::Scope => crate::selector::parse_scoped_selector_list(text)?,
        };
        Some(Self {
            selectors,
            block: self.block.clone(),
            rules: self.rules.clone(),
        })
    }

    /// The rule with `block` as its leading declarations (preserving nested
    /// child rules).
    pub fn with_style(&self, block: CssPropertyValueSet) -> Self {
        Self {
            selectors: self.selectors.clone(),
            block: Arc::new(block),
            rules: self.rules.clone(),
        }
    }
}

/// A stylesheet's rules, parsed (Blink's `StyleSheetContents`): what a
/// `CSSStyleSheet` that script made carries, and what `style`'s
/// `StyleEngine` cascades when the sheet is adopted. Never changed in place: an edit
/// makes new contents, sharing the rules it didn't touch, so another `Arc`
/// is another version.
///
/// Plain data, and it must stay so: no GC pointers or roots, no `Drop` of
/// its own, no global or thread-local caches. `dom` keeps it type-erased in
/// a GC object, whose finalizer drops it.
pub struct StyleSheetContents {
    rules: Vec<CssRule>,
    /// What its `url()`s resolved in as they were parsed (a constructed
    /// sheet's `baseURL`, a `<style>`'s document's base URL), and those of
    /// rules script puts in it later; `None` if there was none, which
    /// leaves them as written.
    url_context: Option<UrlContext>,
    /// Whether it keeps `@import`s: a constructed sheet's rules have none,
    /// nor may script put one in.
    imports: ImportRules,
    /// Which text it was parsed from ([`Self::source`]).
    source: Arc<()>,
    /// The rules whose conditions held by bucket, made the first time a
    /// document cascades it, and shared by every document that adopts it;
    /// made again when one cascades it in an environment where one of its
    /// media queries comes out otherwise (Blink's
    /// `StyleSheetContents::EnsureRuleSet`). Locked only to look at it or
    /// put a new one in, never while dropping.
    rule_set: Mutex<Option<Arc<RuleSet>>>,
}

// `dom` holds it across threads' reach (the GC's marker), and may drop it
// from a finalizer: no `Rc`, `Cell`, raw pointers or roots anywhere inside.
const _: () = {
    const fn plain_data<T: Send + Sync + 'static>() {}
    plain_data::<StyleSheetContents>();
};

/// Why `insertRule` failed (CSSOM's "insert a CSS rule").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertRuleError {
    /// The index is past the end (`IndexSizeError`).
    IndexSize,
    /// A valid rule cannot be placed inside this parent rule
    /// (`HierarchyRequestError`), e.g. `@import`/`@namespace` inside a
    /// grouping rule or `@font-face`/`@keyframes`/`@layer a, b;` inside a
    /// nested style rule; or not there in its sheet: an `@import` after
    /// other rules, another rule before an `@import`.
    HierarchyRequest,
    /// Not exactly one rule (or, in nesting context, one non-empty run of
    /// declarations) machopo parses (`SyntaxError`).
    Syntax,
}

/// What a sheet does with the `@import`s in its text (Blink's
/// `CSSImportRules`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportRules {
    /// Keeps those where one may be: an element's sheet, an imported one.
    Allow,
    /// Drops them: a constructed sheet (`new CSSStyleSheet()`, a CSS module
    /// script), and the user agent's.
    Ignore,
}

impl StyleSheetContents {
    /// Every rule of `css`, an element's sheet or an imported one. At-rules
    /// machopo doesn't know are dropped, as are rules whose selector doesn't
    /// parse.
    pub fn parse(css: &str, url_context: Option<UrlContext>) -> Self {
        Self::parse_with(css, url_context, ImportRules::Allow)
    }

    /// `replace` / `replaceSync`'s parse, and a CSS module script's: as
    /// [`Self::parse`], but for `@import`s, which are dropped.
    pub fn parse_constructed(css: &str, url_context: Option<UrlContext>) -> Self {
        Self::parse_with(css, url_context, ImportRules::Ignore)
    }

    fn parse_with(css: &str, url_context: Option<UrlContext>, imports: ImportRules) -> Self {
        let mut log = ParseLog::default();
        let mut input = ParserInput::new(css);
        let mut rules =
            parse_rule_list(&mut Parser::new(&mut input), &mut log, false, imports, None);
        log.report();
        if let Some(context) = &url_context {
            resolve_rule_urls(&mut rules, context);
        }
        Self {
            rules,
            url_context,
            imports,
            source: Arc::new(()),
            rule_set: Mutex::new(None),
        }
    }

    pub fn rules(&self) -> &[CssRule] {
        &self.rules
    }

    pub fn base_url(&self) -> Option<&url::Url> {
        self.url_context.as_ref().map(|context| &context.base)
    }

    pub fn url_context(&self) -> Option<&UrlContext> {
        self.url_context.as_ref()
    }

    /// Which text it was parsed from, no other contents' unless they are a
    /// version of these: a sheet came to one of its `@import`s, or script
    /// edited its rules. DevTools keeps the text a sheet came as by it.
    pub fn source(&self) -> &Arc<()> {
        &self.source
    }

    /// What it does with `@import`s.
    pub fn import_rules(&self) -> ImportRules {
        self.imports
    }

    /// Its rules whose conditions hold in `environment` by bucket, for the
    /// cascade: the set made last time, unless one of its media queries
    /// comes out otherwise in `environment`.
    pub fn rule_set(&self, environment: &MediaEnvironment) -> Arc<RuleSet> {
        let mut cached = self.rule_set.lock().unwrap_or_else(|e| e.into_inner());
        match &*cached {
            Some(set) if !set.did_media_query_results_change(environment) => set.clone(),
            _ => {
                let mut set = RuleSet::default();
                set.add_rules(&self.rules, environment, 0);
                let set = Arc::new(set);
                *cached = Some(set.clone());
                set
            }
        }
    }

    /// `insertRule(rule, index)`: these contents with `rule` parsed and put
    /// at `index`. The index is checked first, as Blink does.
    pub fn insert_rule(&self, rule: &str, index: usize) -> Result<Self, InsertRuleError> {
        let rules = insert_rule(&self.rules, rule, index, self.imports)?;
        Ok(self.with_rules(rules, Some(index)))
    }

    /// `deleteRule(index)`: these contents without the rule at `index`;
    /// `None` if there is none (`IndexSizeError`).
    pub fn delete_rule(&self, index: usize) -> Option<Self> {
        Some(self.with_rules(delete_rule(&self.rules, index)?, None))
    }

    /// These contents with `new` where `old` (the same rule) was: a rule
    /// changed. `None` if `old` isn't one of its rules.
    pub fn replace_rule(&self, old: &CssRule, new: CssRule) -> Option<Self> {
        let index = self.rules.iter().position(|rule| rule.same(old))?;
        let mut rules = self.rules.clone();
        rules[index] = new;
        Some(self.with_rules(rules, Some(index)))
    }

    /// These contents with `sheet` as the sheet of the `@import` of
    /// `prelude`, one of these or, at any depth, of a sheet they imported;
    /// `None` if it isn't there any more, or its `supports()` doesn't hold.
    pub fn with_import(&self, prelude: &Arc<ImportPrelude>, sheet: &ImportedSheet) -> Option<Self> {
        let (index, import) = imports_of(&self.rules).find_map(|(index, import)| {
            let import = if Arc::ptr_eq(&import.prelude, prelude) {
                if matches!(import.sheet, ImportedSheet::Refused) {
                    return None;
                }
                import.with_sheet(sheet.clone())
            } else {
                import.with_contents(Arc::new(import.contents()?.with_import(prelude, sheet)?))
            };
            Some((index, import))
        })?;
        let mut rules = self.rules.clone();
        rules[index] = CssRule::Import(Arc::new(import));
        Some(self.with_rules(rules, None))
    }

    /// [`Self::with_import`] of a sheet that loaded.
    pub fn with_imported(
        &self,
        prelude: &Arc<ImportPrelude>,
        contents: &Arc<StyleSheetContents>,
    ) -> Option<Self> {
        self.with_import(prelude, &ImportedSheet::Loaded(contents.clone()))
    }

    /// Contents of `rules`, the `url()`s of the one at `changed` (just put
    /// in) resolved: the others' were when they came in, so an edit of a
    /// large sheet doesn't look through each of its rules again.
    fn with_rules(&self, mut rules: Vec<CssRule>, changed: Option<usize>) -> Self {
        if let (Some(context), Some(index)) = (&self.url_context, changed) {
            resolve_rule_urls(&mut rules[index..=index], context);
        }
        Self {
            rules,
            url_context: self.url_context.clone(),
            imports: self.imports,
            source: self.source.clone(),
            rule_set: Mutex::new(None),
        }
    }
}

thread_local! {
    /// How many rules `resolve_rule_urls` looked at (those in group rules
    /// whose `url()`s it resolved too). Counted in debug builds only.
    static RULES_RESOLVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many rules, on this thread, had their `url()`s looked at to be
/// resolved: those of a sheet parsed, then only the one an edit puts in.
/// `None` in release builds. For tests.
pub fn rules_resolved_for_testing() -> Option<usize> {
    cfg!(debug_assertions).then(|| RULES_RESOLVED.get())
}

/// Resolves the `url()`s of `rules` against `base`, those not resolved
/// yet: a rule with none keeps its `Arc` (rules are shared between
/// versions of a sheet).
fn resolve_rule_urls(rules: &mut [CssRule], base: &UrlContext) {
    if cfg!(debug_assertions) {
        RULES_RESOLVED.set(RULES_RESOLVED.get().wrapping_add(rules.len()));
    }
    for rule in rules {
        match rule {
            CssRule::Style(style)
                if style.block.has_unresolved_urls() || has_unresolved_urls(&style.rules) =>
            {
                let block = if style.block.has_unresolved_urls() {
                    let mut block = (*style.block).clone();
                    block.resolve_urls(base);
                    Arc::new(block)
                } else {
                    style.block.clone()
                };
                let rules = if has_unresolved_urls(&style.rules) {
                    let mut rules = style.rules.clone();
                    resolve_rule_urls(&mut rules, base);
                    rules
                } else {
                    style.rules.clone()
                };
                *style = Arc::new(StyleRule {
                    selectors: style.selectors.clone(),
                    block,
                    rules,
                });
            }
            CssRule::NestedDeclarations(decl) if decl.block.has_unresolved_urls() => {
                let mut block = (*decl.block).clone();
                block.resolve_urls(base);
                *decl = Arc::new(NestedDeclarationsRule {
                    block: Arc::new(block),
                });
            }
            CssRule::Keyframe(keyframe) if keyframe.block.has_unresolved_urls() => {
                let mut block = keyframe.block.clone();
                block.resolve_urls(base);
                *rule = rule.with_keyframe_block(block);
            }
            CssRule::Media(media) if has_unresolved_urls(&media.rules) => {
                let mut rules = media.rules.clone();
                resolve_rule_urls(&mut rules, base);
                *rule = rule.with_child_rules(rules);
            }
            CssRule::Supports(supports) if has_unresolved_urls(&supports.rules) => {
                let mut rules = supports.rules.clone();
                resolve_rule_urls(&mut rules, base);
                *rule = rule.with_child_rules(rules);
            }
            CssRule::Container(container)
                if container.query.has_unresolved_urls()
                    || has_unresolved_urls(&container.rules) =>
            {
                let mut query = (*container.query).clone();
                if query.has_unresolved_urls() {
                    query.resolve_urls(base);
                }
                let mut rules = container.rules.clone();
                if has_unresolved_urls(&rules) {
                    resolve_rule_urls(&mut rules, base);
                }
                *rule = CssRule::Container(Arc::new(ContainerRule {
                    query: Arc::new(query),
                    rules,
                }));
            }
            CssRule::Scope(scope) if has_unresolved_urls(&scope.rules) => {
                let mut rules = scope.rules.clone();
                resolve_rule_urls(&mut rules, base);
                *rule = rule.with_child_rules(rules);
            }
            CssRule::LayerBlock(layer) if has_unresolved_urls(&layer.rules) => {
                let mut rules = layer.rules.clone();
                resolve_rule_urls(&mut rules, base);
                *rule = rule.with_child_rules(rules);
            }
            CssRule::Keyframes(keyframes) if has_unresolved_urls(&keyframes.rules) => {
                let mut rules = keyframes.rules.clone();
                resolve_rule_urls(&mut rules, base);
                *rule = rule.with_child_rules(rules);
            }
            CssRule::FontFace(font_face) if font_face.has_unresolved_urls() => {
                let mut updated = (**font_face).clone();
                updated.resolve_urls(base);
                *font_face = Arc::new(updated);
            }
            CssRule::Property(property) if property.has_unresolved_urls() => {
                let mut updated = (**property).clone();
                updated.resolve_urls(base);
                *property = Arc::new(updated);
            }
            _ => {}
        }
    }
}

/// Whether some rule of `rules` has a `url()` not resolved yet.
fn has_unresolved_urls(rules: &[CssRule]) -> bool {
    rules.iter().any(|rule| match rule {
        CssRule::Style(style) => {
            style.block.has_unresolved_urls() || has_unresolved_urls(&style.rules)
        }
        CssRule::NestedDeclarations(decl) => decl.block.has_unresolved_urls(),
        // Its sheet's are that sheet's, and its own is resolved when it is
        // fetched.
        CssRule::Import(_) => false,
        CssRule::Keyframe(keyframe) => keyframe.block.has_unresolved_urls(),
        CssRule::Media(media) => has_unresolved_urls(&media.rules),
        CssRule::Supports(supports) => has_unresolved_urls(&supports.rules),
        CssRule::Container(container) => {
            container.query.has_unresolved_urls() || has_unresolved_urls(&container.rules)
        }
        CssRule::Scope(scope) => has_unresolved_urls(&scope.rules),
        CssRule::LayerBlock(layer) => has_unresolved_urls(&layer.rules),
        CssRule::LayerStatement(_) => false,
        CssRule::Keyframes(keyframes) => has_unresolved_urls(&keyframes.rules),
        CssRule::FontFace(font_face) => font_face.has_unresolved_urls(),
        CssRule::Property(property) => property.has_unresolved_urls(),
    })
}

/// CSS's "parse a rule": exactly one rule, white space around it allowed;
/// `None` for anything else, at-rules machopo drops included.
fn parse_rule(css: &str, imports: ImportRules) -> Option<CssRule> {
    let mut log = ParseLog::default();
    let mut input = ParserInput::new(css);
    let mut input = Parser::new(&mut input);
    let rule = cssparser::parse_one_rule(
        &mut input,
        &mut TopLevelParser {
            log: &mut log,
            user_agent: false,
            imports: ImportPlace::first(imports),
            recorder: None,
        },
    )
    .ok();
    log.report();
    rule
}

/// Parses one rule for a grouping rule's `insertRule`, enforcing
/// grouping-rule, `@scope`, and CSS Nesting constraints (CSSOM "insert a CSS
/// rule" + CSS Nesting 1 § 4 + CSS Cascade 6 § 2.5).
fn parse_rule_in_context(css: &str, context: NestingContext) -> Result<CssRule, InsertRuleError> {
    if context.scope == ScopeContext::None {
        if let Some(rule) = parse_rule(css, ImportRules::Ignore) {
            return Ok(rule);
        }
        if is_disallowed_at_rule(css, false) {
            return Err(InsertRuleError::HierarchyRequest);
        }
        return Err(InsertRuleError::Syntax);
    }

    if is_disallowed_at_rule(css, context.in_style_rule) {
        return Err(InsertRuleError::HierarchyRequest);
    }

    let mut log = ParseLog::default();
    let mut input = ParserInput::new(css);
    let mut input = Parser::new(&mut input);
    let mut parser = NestedBodyParser {
        log: &mut log,
        user_agent: false,
        context,
        recorder: None,
    };
    let mut decls = Vec::new();
    let mut rules = Vec::new();
    let mut had_error = false;
    let mut had_rule_error = false;
    for result in RuleBodyParser::new(&mut input, &mut parser) {
        match result {
            Ok(NestedItem::Declaration(values)) => decls.extend(values),
            Ok(NestedItem::Rule(rule)) => rules.push(rule),
            Err((_, source)) => {
                had_error = true;
                if source.contains('{') || source.starts_with('@') {
                    had_rule_error = true;
                }
            }
        }
    }
    log.report();

    if rules.len() == 1 && decls.is_empty() && !had_error {
        let trimmed = css.trim();
        let is_statement = matches!(rules[0], CssRule::LayerStatement(_));
        if trimmed.starts_with(';')
            || (!is_statement && trimmed.ends_with(';'))
            || (is_statement
                && trimmed
                    .strip_suffix(';')
                    .is_some_and(|rest| rest.trim_end().ends_with(';')))
        {
            return Err(InsertRuleError::Syntax);
        }
        return Ok(rules.remove(0));
    }
    if rules.is_empty() && !decls.is_empty() && !had_rule_error {
        return Ok(CssRule::NestedDeclarations(Arc::new(
            NestedDeclarationsRule {
                block: Arc::new(CssPropertyValueSet::from_parsed(decls)),
            },
        )));
    }
    Err(InsertRuleError::Syntax)
}

/// Whether `css` is a syntactically single at-rule whose kind is valid in CSS
/// at top level but forbidden in a grouping rule (`@import`, `@namespace`) or
/// inside a nested style rule (`@font-face`, `@keyframes`, `@page`,
/// `@counter-style`, `@property`, `@charset`, and statement `@layer a, b;`).
fn is_disallowed_at_rule(css: &str, nested: bool) -> bool {
    let mut input = ParserInput::new(css);
    let mut input = Parser::new(&mut input);
    let Ok(cssparser::Token::AtKeyword(name)) = input.next() else {
        return false;
    };
    let name = name.clone();
    if nested && name.eq_ignore_ascii_case("layer") {
        let ok = input
            .parse_until_before(cssparser::Delimiter::Semicolon, |input| {
                input.parse_comma_separated(parse_layer_name)
            })
            .is_ok_and(|names| !names.is_empty());
        if !ok {
            return false;
        }
        let _ = input.try_parse(Parser::expect_semicolon);
        return input.expect_exhausted().is_ok();
    }
    let expect_block = match_ignore_ascii_case! { &name,
        "import" | "namespace" => Some(false),
        "charset" if nested => Some(false),
        "font-face" | "keyframes" | "page" | "counter-style" | "property" if nested => Some(true),
        _ => None,
    };
    let Some(expect_block) = expect_block else {
        return false;
    };
    let mut has_prelude = false;
    let mut saw_block = false;
    loop {
        match input.next() {
            Ok(cssparser::Token::CurlyBracketBlock) => {
                saw_block = true;
                break;
            }
            Ok(cssparser::Token::Semicolon) | Err(_) => break,
            Ok(_) => has_prelude = true,
        }
    }
    if saw_block != expect_block {
        return false;
    }
    if !expect_block && !has_prelude {
        return false;
    }
    input.expect_exhausted().is_ok()
}

pub struct Stylesheet {
    pub origin: Origin,
    pub rules: Vec<CssRule>,
    /// What its `url()`s resolved against (`resolve_urls`): its own URL,
    /// for a linked sheet; the document's base URL as it was parsed, for
    /// one in the document; `None` for the user agent's.
    pub base_url: Option<url::Url>,
}

impl Stylesheet {
    /// Its `@import`s are dropped: only a [`StyleSheetContents`] has any.
    pub fn parse(css: &str, origin: Origin, log: &mut ParseLog) -> Self {
        let mut input = ParserInput::new(css);
        let mut input = Parser::new(&mut input);
        Self {
            origin,
            rules: parse_rule_list(
                &mut input,
                log,
                origin == Origin::UserAgent,
                ImportRules::Ignore,
                None,
            ),
            base_url: None,
        }
    }

    /// Resolves its `url()`s in `context`, as it was parsed.
    pub fn resolve_urls(&mut self, context: UrlContext) {
        resolve_rule_urls(&mut self.rules, &context);
        self.base_url = Some(context.base);
    }

    /// Its style rules, and those of its group rules, in order, whatever
    /// their conditions.
    pub fn style_rules(&self) -> impl Iterator<Item = &Arc<StyleRule>> {
        let mut stack = vec![self.rules.iter()];
        std::iter::from_fn(move || {
            loop {
                let rule = match stack.last_mut()?.next() {
                    Some(rule) => rule,
                    None => {
                        stack.pop();
                        continue;
                    }
                };
                match rule {
                    CssRule::Style(rule) => {
                        if !rule.rules.is_empty() {
                            stack.push(rule.rules.iter());
                        }
                        return Some(rule);
                    }
                    CssRule::Import(import) => stack.push(import.rules().iter()),
                    CssRule::Media(media) => stack.push(media.rules.iter()),
                    CssRule::Supports(supports) => stack.push(supports.rules.iter()),
                    CssRule::Container(container) => stack.push(container.rules.iter()),
                    CssRule::Scope(scope) => stack.push(scope.rules.iter()),
                    CssRule::LayerBlock(layer) => stack.push(layer.rules.iter()),
                    CssRule::NestedDeclarations(_)
                    | CssRule::LayerStatement(_)
                    | CssRule::Keyframes(_)
                    | CssRule::Keyframe(_)
                    | CssRule::FontFace(_)
                    | CssRule::Property(_) => {}
                }
            }
        })
    }
}

/// The rules of a sheet, or of a group rule's block (the UA
/// stylesheet's, if `user_agent`), and what becomes of the `@import`s in
/// it (a group rule may have none); where each one kept is in the text told
/// `recorder`, if given.
pub(crate) fn parse_rule_list(
    input: &mut Parser<'_, '_>,
    log: &mut ParseLog,
    user_agent: bool,
    imports: ImportRules,
    recorder: Option<&mut Recorder>,
) -> Vec<CssRule> {
    let mut parser = TopLevelParser {
        log,
        user_agent,
        imports: ImportPlace::first(imports),
        recorder,
    };
    let mut rules = Vec::new();
    let mut dropped = 0;
    let mut sheet = StyleSheetParser::new(input, &mut parser);
    while let Some(result) = sheet.next() {
        match result {
            Ok(rule) => {
                sheet.parser.imports = sheet.parser.imports.after(&rule);
                rules.push(rule);
                // Where it is: what its block's parse left.
                if let Some(recorder) = sheet.parser.recorder.as_deref_mut()
                    && let Some(source) = recorder.done.take()
                {
                    recorder.rules.push(source);
                }
            }
            Err((_, source)) => {
                let what = if source.starts_with('@') {
                    "at-rule"
                } else {
                    "rule with an unsupported selector"
                };
                tracing::debug!(source, "dropped {what}");
                dropped = u32::saturating_add(dropped, 1);
            }
        }
    }
    // A count for the log: saturating is as good as exact.
    parser.log.dropped_rules = parser.log.dropped_rules.saturating_add(dropped);
    rules
}

/// What parsing dropped, logged at debug level after each style recalc: a
/// reftest that fails may be using something we don't support.
#[derive(Debug, Default)]
pub struct ParseLog {
    /// By property name.
    pub unsupported_properties: BTreeMap<String, u32>,
    /// Supported properties with values we can't parse, by property name.
    pub invalid_values: BTreeMap<String, u32>,
    pub dropped_rules: u32,
}

impl ParseLog {
    pub fn report(&self) {
        for (property, count) in &self.unsupported_properties {
            tracing::debug!(property, count, "unsupported CSS property ignored");
        }
        for (property, count) in &self.invalid_values {
            tracing::debug!(property, count, "unsupported or invalid CSS value ignored");
        }
        if self.dropped_rules > 0 {
            tracing::debug!(count = self.dropped_rules, "CSS rules dropped");
        }
    }
}

/// Whether an `@import` may come next in a list of rules, going by those
/// kept before it (Blink's `CSSParserImpl::AllowedRulesType`): one dropped
/// changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportPlace {
    /// One may: nothing but `@layer` statements yet.
    Before,
    /// One may, right after another: an `@layer` statement ends them now.
    Among,
    /// None from here on.
    Past,
}

impl ImportPlace {
    /// At the start of a list.
    fn first(imports: ImportRules) -> Self {
        match imports {
            ImportRules::Allow => Self::Before,
            ImportRules::Ignore => Self::Past,
        }
    }

    /// Past `rule`, which was kept.
    fn after(self, rule: &CssRule) -> Self {
        match (self, rule) {
            (Self::Before, CssRule::LayerStatement(_)) => Self::Before,
            (Self::Before | Self::Among, CssRule::Import(_)) => Self::Among,
            _ => Self::Past,
        }
    }
}

struct TopLevelParser<'a> {
    log: &'a mut ParseLog,
    /// Whether it parses the UA stylesheet.
    user_agent: bool,
    /// Whether it keeps an `@import` it comes to.
    imports: ImportPlace,
    /// What is told where the rules are, for DevTools: none but when it
    /// asks.
    recorder: Option<&'a mut Recorder>,
}

impl<'i> QualifiedRuleParser<'i> for TopLevelParser<'_> {
    type Prelude = SelectorList<Impl>;
    type QualifiedRule = CssRule;
    type Error = SelectorParseErrorKind<'i>;

    fn parse_prelude<'t>(
        &mut self,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, Self::Error>> {
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.prelude_start = input.position().byte_index();
        }
        let parser = if self.user_agent {
            SelectorParser::USER_AGENT
        } else {
            SelectorParser::AUTHOR
        };
        crate::selector::parse_list(&parser, input)
    }

    fn parse_block<'t>(
        &mut self,
        selectors: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::QualifiedRule, ParseError<'i, Self::Error>> {
        Ok(parse_style_rule_block(
            selectors,
            input,
            self.log,
            self.user_agent,
            self.recorder.as_deref_mut(),
        ))
    }
}

/// Parses a style rule's `{ ... }` body (both top-level and nested): leading
/// declarations populate `StyleRule::block`, while child rules and any
/// subsequent declaration runs populate `StyleRule::rules` (with trailing runs
/// wrapped as [`CssRule::NestedDeclarations`]).
fn parse_style_rule_block(
    selectors: SelectorList<Impl>,
    input: &mut Parser<'_, '_>,
    log: &mut ParseLog,
    user_agent: bool,
    recorder: Option<&mut Recorder>,
) -> CssRule {
    let start = input.position().byte_index();
    let (leading, rules, source) = match recorder {
        Some(recorder) => {
            let mut source = recorder.rule(SourceRuleKind::Style, start, start);
            let outer = std::mem::take(&mut recorder.rules);
            let (leading, rules, first_child_start) = parse_nested_body(
                input,
                log,
                user_agent,
                true,
                NestingContext::STYLE_RULE,
                Some(&mut *recorder),
            );
            source.rules = std::mem::replace(&mut recorder.rules, outer);
            let end = input.position().byte_index();
            source.block.end = first_child_start.unwrap_or(end);
            (leading, rules, Some((recorder, source)))
        }
        None => {
            let (leading, rules, _) = parse_nested_body(
                input,
                log,
                user_agent,
                true,
                NestingContext::STYLE_RULE,
                None,
            );
            (leading, rules, None)
        }
    };
    if let Some((recorder, source)) = source {
        recorder.done = Some(source);
    }
    CssRule::Style(Arc::new(StyleRule {
        selectors,
        block: Arc::new(CssPropertyValueSet::from_parsed(leading)),
        rules,
    }))
}

/// Parses the body of a style rule (`allow_leading_block = true`), a
/// top-level or nested `@scope` rule, or a conditional / `@layer` rule nested
/// inside either (`allow_leading_block = false`), returning `(leading_decls,
/// child_rules, first_child_start)`.
fn parse_nested_body(
    input: &mut Parser<'_, '_>,
    log: &mut ParseLog,
    user_agent: bool,
    allow_leading_block: bool,
    context: NestingContext,
    recorder: Option<&mut Recorder>,
) -> (Vec<PropertyValue>, Vec<CssRule>, Option<usize>) {
    let mut parser = NestedBodyParser {
        log,
        user_agent,
        context,
        recorder,
    };
    let mut leading = Vec::new();
    let mut pending = Vec::new();
    let mut pending_range: Option<std::ops::Range<usize>> = None;
    let mut rules = Vec::new();
    let mut first_child_start = None;
    let mut dropped = 0u32;
    let mut body = RuleBodyParser::new(input, &mut parser);
    loop {
        let before = body.input.position().byte_index();
        let Some(result) = body.next() else {
            break;
        };
        let after = body.input.position().byte_index();
        match result {
            Ok(NestedItem::Declaration(values)) => {
                if allow_leading_block && rules.is_empty() {
                    leading.extend(values);
                } else {
                    pending.extend(values);
                    pending_range = Some(match pending_range {
                        Some(range) => range.start..after,
                        None => before..after,
                    });
                }
            }
            Ok(NestedItem::Rule(rule)) => {
                flush_nested_declarations(
                    &mut pending,
                    &mut pending_range,
                    &mut rules,
                    body.parser.recorder.as_deref_mut(),
                );
                if first_child_start.is_none() {
                    first_child_start = Some(before);
                }
                rules.push(rule);
                if let Some(recorder) = body.parser.recorder.as_deref_mut()
                    && let Some(source) = recorder.done.take()
                {
                    recorder.rules.push(source);
                }
            }
            Err((err, source)) => match err.kind {
                ParseErrorKind::Custom(NestedError::Declaration(kind, prop_name)) => {
                    let map = match kind {
                        DeclarationError::UnsupportedProperty => {
                            &mut body.parser.log.unsupported_properties
                        }
                        _ => &mut body.parser.log.invalid_values,
                    };
                    let count = map.entry(prop_name).or_default();
                    *count = count.saturating_add(1);
                }
                _ => {
                    tracing::debug!(source, "dropped nested rule or invalid declaration");
                    dropped = dropped.saturating_add(1);
                }
            },
        }
    }
    flush_nested_declarations(
        &mut pending,
        &mut pending_range,
        &mut rules,
        body.parser.recorder.as_deref_mut(),
    );
    parser.log.dropped_rules = parser.log.dropped_rules.saturating_add(dropped);
    (leading, rules, first_child_start)
}

fn flush_nested_declarations(
    pending: &mut Vec<PropertyValue>,
    pending_range: &mut Option<std::ops::Range<usize>>,
    rules: &mut Vec<CssRule>,
    recorder: Option<&mut Recorder>,
) {
    if pending.is_empty() {
        *pending_range = None;
        return;
    }
    let block = Arc::new(CssPropertyValueSet::from_parsed(std::mem::take(pending)));
    rules.push(CssRule::NestedDeclarations(Arc::new(
        NestedDeclarationsRule { block },
    )));
    if let (Some(recorder), Some(range)) = (recorder, pending_range.take()) {
        recorder.rules.push(SourceRule {
            kind: SourceRuleKind::NestedDeclarations,
            prelude: range.start..range.start,
            selectors: Vec::new(),
            block: range,
            rules: Vec::new(),
        });
    } else {
        *pending_range = None;
    }
}

enum NestedItem {
    Declaration(Vec<PropertyValue>),
    Rule(CssRule),
}

enum NestedError {
    Selector,
    Declaration(DeclarationError, String),
}

fn map_selector_error<'i>(
    err: ParseError<'i, SelectorParseErrorKind<'i>>,
) -> ParseError<'i, NestedError> {
    ParseError {
        kind: match err.kind {
            ParseErrorKind::Basic(basic) => ParseErrorKind::Basic(basic),
            ParseErrorKind::Custom(_) => ParseErrorKind::Custom(NestedError::Selector),
        },
        location: err.location,
    }
}

struct NestedBodyParser<'a> {
    log: &'a mut ParseLog,
    user_agent: bool,
    context: NestingContext,
    recorder: Option<&'a mut Recorder>,
}

impl<'i> DeclarationParser<'i> for NestedBodyParser<'_> {
    type Declaration = NestedItem;
    type Error = NestedError;

    fn parse_value<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
        _: &ParserState,
    ) -> Result<NestedItem, ParseError<'i, NestedError>> {
        // Return parsed values instead of mutating state directly so that if
        // `RuleBodyParser` backtracks (e.g. `color:hover {}`), nothing leaks.
        match parse_property(&name, input) {
            Ok(values) => Ok(NestedItem::Declaration(values)),
            Err(err) => {
                let kind = match err.kind {
                    ParseErrorKind::Custom(decl_err) => ParseErrorKind::Custom(
                        NestedError::Declaration(decl_err, name.to_ascii_lowercase()),
                    ),
                    ParseErrorKind::Basic(basic) => ParseErrorKind::Basic(basic),
                };
                Err(ParseError {
                    kind,
                    location: err.location,
                })
            }
        }
    }
}

impl<'i> QualifiedRuleParser<'i> for NestedBodyParser<'_> {
    type Prelude = SelectorList<Impl>;
    type QualifiedRule = NestedItem;
    type Error = NestedError;

    fn parse_prelude<'t>(
        &mut self,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, Self::Error>> {
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.prelude_start = input.position().byte_index();
        }
        let parser = if self.user_agent {
            SelectorParser::USER_AGENT
        } else {
            SelectorParser::AUTHOR
        };
        crate::selector::parse_list_relative(&parser, input, self.context.scope.selector_relative())
            .map_err(map_selector_error)
    }

    fn parse_block<'t>(
        &mut self,
        selectors: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::QualifiedRule, ParseError<'i, Self::Error>> {
        Ok(NestedItem::Rule(parse_style_rule_block(
            selectors,
            input,
            self.log,
            self.user_agent,
            self.recorder.as_deref_mut(),
        )))
    }
}

/// Parses nested at-rules inside a style rule or `@scope` block:
/// - Inside a style rule (`in_style_rule == true`): only nested group block
///   rules (`@media`, `@supports`, `@container`, `@scope`, `@layer <name>? {}`)
///   are valid (CSS Nesting 1 § 2.2); statement `@layer` and name-defining
///   at-rules are rejected.
/// - Inside a top-level `@scope` (`in_style_rule == false`): statement `@layer`
///   and global `@keyframes` / `@font-face` / `@property` are also allowed
///   (CSS Cascade 6 § 2.5).
impl<'i> AtRuleParser<'i> for NestedBodyParser<'_> {
    type Prelude = AtRulePrelude;
    type AtRule = NestedItem;
    type Error = NestedError;

    fn parse_prelude<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, Self::Error>> {
        let start = input.position();
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.prelude_start = start.byte_index();
        }
        match_ignore_ascii_case! { &name,
            "media" => Ok(AtRulePrelude::Media(MediaQueryList::parse_from(input))),
            "supports" => match crate::css_namespace::parse_supports_condition(input) {
                Ok(supported) => Ok(AtRulePrelude::Supports(
                    simplify_white_space(input.slice_from(start)),
                    supported,
                )),
                Err(_) => Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid)),
            },
            "container" => ContainerQueryList::parse_from(input)
                .and_then(|query| {
                    input.expect_exhausted()?;
                    Ok(query)
                })
                .map(AtRulePrelude::Container)
                .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid)),
            "scope" => parse_scope_prelude(
                input,
                self.user_agent,
                self.context.scope.selector_relative(),
            )
            .map(|(start, end)| AtRulePrelude::Scope(start, end))
            .map_err(|()| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid)),
            "layer" => {
                let names = if input.is_exhausted() {
                    Vec::new()
                } else {
                    input
                        .parse_comma_separated(parse_layer_name)
                        .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?
                };
                if self.context.in_style_rule && names.len() > 1 {
                    return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
                }
                if let Some(recorder) = self.recorder.as_deref_mut() {
                    recorder.prelude_end = input.position().byte_index();
                }
                Ok(AtRulePrelude::Layer(names))
            },
            "keyframes" if !self.context.in_style_rule => {
                let name = parse_keyframes_name(input)
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                Ok(AtRulePrelude::Keyframes(name))
            },
            "font-face" if !self.context.in_style_rule => {
                input
                    .expect_exhausted()
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                Ok(AtRulePrelude::FontFace)
            },
            "property" if !self.context.in_style_rule => {
                let Ok(name) = input.expect_ident_cloned() else {
                    return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
                };
                if !is_valid_custom_property_name(&name) {
                    return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
                }
                input
                    .expect_exhausted()
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                Ok(AtRulePrelude::Property(Arc::from(name.as_ref())))
            },
            _ => Err(input.new_error(BasicParseErrorKind::AtRuleInvalid(name))),
        }
    }

    fn rule_without_block(
        &mut self,
        prelude: Self::Prelude,
        _: &ParserState,
    ) -> Result<Self::AtRule, ()> {
        if self.context.in_style_rule {
            return Err(());
        }
        let AtRulePrelude::Layer(names) = prelude else {
            return Err(());
        };
        if names.is_empty() {
            return Err(());
        }
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.done = Some(SourceRule {
                kind: SourceRuleKind::LayerStatement,
                prelude: recorder.prelude_start..recorder.prelude_end,
                selectors: Vec::new(),
                block: recorder.prelude_end..recorder.prelude_end,
                rules: Vec::new(),
            });
        }
        Ok(NestedItem::Rule(CssRule::LayerStatement(Arc::new(
            LayerStatementRule {
                names: names.into_boxed_slice(),
            },
        ))))
    }

    fn parse_block<'t>(
        &mut self,
        prelude: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::AtRule, ParseError<'i, Self::Error>> {
        if let AtRulePrelude::Layer(names) = &prelude
            && names.len() > 1
        {
            return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
        }
        let start = input.position().byte_index();
        if let AtRulePrelude::Keyframes(name) = prelude {
            let (rules, source) = match self.recorder.as_deref_mut() {
                Some(recorder) => {
                    let mut source = recorder.rule(SourceRuleKind::Keyframes, start, start);
                    let outer = std::mem::take(&mut recorder.rules);
                    let rules = parse_keyframe_list(input, self.log, Some(&mut *recorder));
                    source.rules = std::mem::replace(&mut recorder.rules, outer);
                    source.block.end = input.position().byte_index();
                    (rules, Some(source))
                }
                None => (parse_keyframe_list(input, self.log, None), None),
            };
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = source;
            }
            return Ok(NestedItem::Rule(CssRule::Keyframes(Arc::new(
                KeyframesRule { name, rules },
            ))));
        }
        if matches!(prelude, AtRulePrelude::FontFace) {
            let rule = FontFaceRule::parse_block(input);
            let end = input.position().byte_index();
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = Some(recorder.rule(SourceRuleKind::FontFace, start, end));
            }
            return Ok(NestedItem::Rule(CssRule::FontFace(Arc::new(rule))));
        }
        if let AtRulePrelude::Property(name) = prelude {
            let Some(rule) = PropertyRule::parse_block(name, input) else {
                return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
            };
            let end = input.position().byte_index();
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = Some(recorder.rule(SourceRuleKind::Property, start, end));
            }
            return Ok(NestedItem::Rule(CssRule::Property(Arc::new(rule))));
        }
        let child_context = if matches!(prelude, AtRulePrelude::Scope(..)) {
            NestingContext {
                scope: ScopeContext::Scope,
                in_style_rule: self.context.in_style_rule,
            }
        } else {
            self.context
        };
        let (rules, sources) = match self.recorder.as_deref_mut() {
            Some(recorder) => {
                let mut source = recorder.rule(
                    match prelude {
                        AtRulePrelude::Media(_) => SourceRuleKind::Media,
                        AtRulePrelude::Supports(..) => SourceRuleKind::Supports,
                        AtRulePrelude::Container(_) => SourceRuleKind::Container,
                        AtRulePrelude::Scope(..) => SourceRuleKind::Scope,
                        AtRulePrelude::Layer(_) => SourceRuleKind::LayerBlock,
                        AtRulePrelude::Import(..) => unreachable!("none is parsed here"),
                        AtRulePrelude::Keyframes(_)
                        | AtRulePrelude::FontFace
                        | AtRulePrelude::Property(_) => {
                            unreachable!("handled above")
                        }
                    },
                    start,
                    start,
                );
                let outer = std::mem::take(&mut recorder.rules);
                let (_, rules, _) = parse_nested_body(
                    input,
                    self.log,
                    self.user_agent,
                    false,
                    child_context,
                    Some(&mut *recorder),
                );
                source.rules = std::mem::replace(&mut recorder.rules, outer);
                source.block.end = input.position().byte_index();
                (rules, Some(source))
            }
            None => {
                let (_, rules, _) =
                    parse_nested_body(input, self.log, self.user_agent, false, child_context, None);
                (rules, None)
            }
        };
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.done = sources;
        }
        Ok(NestedItem::Rule(match prelude {
            AtRulePrelude::Media(media) => CssRule::Media(Arc::new(MediaRule {
                media: Arc::new(media),
                rules,
            })),
            AtRulePrelude::Supports(condition, supported) => {
                CssRule::Supports(Arc::new(SupportsRule {
                    condition,
                    supported,
                    rules,
                }))
            }
            AtRulePrelude::Container(query) => CssRule::Container(Arc::new(ContainerRule {
                query: Arc::new(query),
                rules,
            })),
            AtRulePrelude::Scope(start, end) => {
                CssRule::Scope(Arc::new(ScopeRule { start, end, rules }))
            }
            AtRulePrelude::Layer(mut names) => CssRule::LayerBlock(Arc::new(LayerBlockRule {
                name: names.pop(),
                rules,
            })),
            AtRulePrelude::Import(..) => unreachable!("none is parsed here"),
            AtRulePrelude::Keyframes(_) | AtRulePrelude::FontFace | AtRulePrelude::Property(_) => {
                unreachable!("handled above")
            }
        }))
    }
}

impl<'i> RuleBodyItemParser<'i, NestedItem, NestedError> for NestedBodyParser<'_> {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        true
    }
}

/// An at-rule's prelude, of those kept.
enum AtRulePrelude {
    /// All but its media, and those.
    Import(Arc<ImportPrelude>, MediaQueryList),
    Media(MediaQueryList),
    /// The condition as written, and whether it holds.
    Supports(String, bool),
    Container(ContainerQueryList),
    /// Optional `<scope-start>` and `<scope-end>` selector lists.
    Scope(Option<SelectorList<Impl>>, Option<SelectorList<Impl>>),
    /// Zero names (`@layer { ... }`), one name (block or statement), or
    /// multiple names (statement only; rejected in `parse_block`).
    Layer(Vec<LayerName>),
    /// The name.
    Keyframes(Arc<str>),
    FontFace,
    /// The custom property name (`--*`).
    Property(Arc<str>),
}

type ScopePrelude = (Option<SelectorList<Impl>>, Option<SelectorList<Impl>>);

/// Parses `@scope [ (<scope-start>) ]? [ to (<scope-end>) ]?` using strict
/// (unforgiving) selector lists without pseudo-elements (CSSWG #10042).
pub(crate) fn parse_scope_prelude(
    input: &mut Parser<'_, '_>,
    user_agent: bool,
    start_relative: ParseRelative,
) -> Result<ScopePrelude, ()> {
    let parser = if user_agent {
        SelectorParser::USER_AGENT
    } else {
        SelectorParser::AUTHOR
    };
    let start = if input.try_parse(Parser::expect_parenthesis_block).is_ok() {
        let list = input
            .parse_nested_block(|nested| {
                let list =
                    crate::selector::parse_scope_prelude_list(&parser, nested, start_relative)
                        .map_err(|_| nested.new_custom_error::<(), ()>(()))?;
                nested
                    .expect_exhausted()
                    .map_err(|_| nested.new_custom_error::<(), ()>(()))?;
                Ok(list)
            })
            .map_err(|_| ())?;
        Some(list)
    } else {
        None
    };
    let end = if !input.is_exhausted() {
        input.expect_ident_matching("to").map_err(|_| ())?;
        input.expect_parenthesis_block().map_err(|_| ())?;
        let list = input
            .parse_nested_block(|nested| {
                let list = crate::selector::parse_scope_prelude_list(
                    &parser,
                    nested,
                    ParseRelative::ForScope,
                )
                .map_err(|_| nested.new_custom_error::<(), ()>(()))?;
                nested
                    .expect_exhausted()
                    .map_err(|_| nested.new_custom_error::<(), ()>(()))?;
                Ok(list)
            })
            .map_err(|_| ())?;
        Some(list)
    } else {
        None
    };
    input.expect_exhausted().map_err(|_| ())?;
    Ok((start, end))
}

/// `@import` where one may be, `@media`, `@supports`, `@container`, `@layer`,
/// `@keyframes` and `@font-face`; every other at-rule is rejected.
impl<'i> AtRuleParser<'i> for TopLevelParser<'_> {
    type Prelude = AtRulePrelude;
    type AtRule = CssRule;
    type Error = SelectorParseErrorKind<'i>;

    fn parse_prelude<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, Self::Error>> {
        let start = input.position();
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.prelude_start = start.byte_index();
        }
        match_ignore_ascii_case! { &name,
            "import" if self.imports != ImportPlace::Past => {
                let (prelude, media) = parse_import_prelude(input)
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                if let Some(recorder) = self.recorder.as_deref_mut() {
                    recorder.prelude_end = input.position().byte_index();
                }
                Ok(AtRulePrelude::Import(Arc::new(prelude), media))
            },
            // A query that doesn't parse is `not all`: the rule stays.
            "media" => Ok(AtRulePrelude::Media(MediaQueryList::parse_from(input))),
            // A condition that doesn't parse drops the rule.
            "supports" => match crate::css_namespace::parse_supports_condition(input) {
                Ok(supported) => Ok(AtRulePrelude::Supports(
                    simplify_white_space(input.slice_from(start)),
                    supported,
                )),
                Err(_) => Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid)),
            },
            "container" => ContainerQueryList::parse_from(input)
                .and_then(|query| {
                    input.expect_exhausted()?;
                    Ok(query)
                })
                .map(AtRulePrelude::Container)
                .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid)),
            "scope" => parse_scope_prelude(input, self.user_agent, ParseRelative::No)
                .map(|(start, end)| AtRulePrelude::Scope(start, end))
                .map_err(|()| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid)),
            "layer" => {
                let names = if input.is_exhausted() {
                    Vec::new()
                } else {
                    input
                        .parse_comma_separated(parse_layer_name)
                        .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?
                };
                if let Some(recorder) = self.recorder.as_deref_mut() {
                    recorder.prelude_end = input.position().byte_index();
                }
                Ok(AtRulePrelude::Layer(names))
            },
            "keyframes" => {
                let name = parse_keyframes_name(input)
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                Ok(AtRulePrelude::Keyframes(name))
            },
            "font-face" => {
                input
                    .expect_exhausted()
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                Ok(AtRulePrelude::FontFace)
            },
            "property" => {
                let Ok(name) = input.expect_ident_cloned() else {
                    return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
                };
                if !is_valid_custom_property_name(&name) {
                    return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
                }
                input
                    .expect_exhausted()
                    .map_err(|_| input.new_error(BasicParseErrorKind::AtRuleBodyInvalid))?;
                Ok(AtRulePrelude::Property(Arc::from(name.as_ref())))
            },
            _ => Err(input.new_error(BasicParseErrorKind::AtRuleInvalid(name))),
        }
    }

    fn rule_without_block(
        &mut self,
        prelude: Self::Prelude,
        _: &ParserState,
    ) -> Result<Self::AtRule, ()> {
        let (kind, rule) = match prelude {
            AtRulePrelude::Import(prelude, media) => (
                SourceRuleKind::Import,
                CssRule::Import(Arc::new(ImportRule::new(prelude, media))),
            ),
            AtRulePrelude::Layer(names) if !names.is_empty() => (
                SourceRuleKind::LayerStatement,
                CssRule::LayerStatement(Arc::new(LayerStatementRule {
                    names: names.into_boxed_slice(),
                })),
            ),
            _ => return Err(()),
        };
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.done = Some(SourceRule {
                kind,
                prelude: recorder.prelude_start..recorder.prelude_end,
                selectors: Vec::new(),
                block: recorder.prelude_end..recorder.prelude_end,
                rules: Vec::new(),
            });
        }
        Ok(rule)
    }

    fn parse_block<'t>(
        &mut self,
        prelude: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::AtRule, ParseError<'i, Self::Error>> {
        let statement = match &prelude {
            AtRulePrelude::Import(..) => true,
            AtRulePrelude::Layer(names) => names.len() > 1,
            _ => false,
        };
        if statement {
            return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
        }
        let start = input.position().byte_index();
        if let AtRulePrelude::Keyframes(name) = prelude {
            let (rules, source) = match self.recorder.as_deref_mut() {
                // Its keyframes' places, apart from those of the list it is
                // in.
                Some(recorder) => {
                    let mut source = recorder.rule(SourceRuleKind::Keyframes, start, start);
                    let outer = std::mem::take(&mut recorder.rules);
                    let rules = parse_keyframe_list(input, self.log, Some(&mut *recorder));
                    source.rules = std::mem::replace(&mut recorder.rules, outer);
                    source.block.end = input.position().byte_index();
                    (rules, Some(source))
                }
                None => (parse_keyframe_list(input, self.log, None), None),
            };
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = source;
            }
            return Ok(CssRule::Keyframes(Arc::new(KeyframesRule { name, rules })));
        }
        if matches!(prelude, AtRulePrelude::FontFace) {
            let rule = FontFaceRule::parse_block(input);
            let end = input.position().byte_index();
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = Some(recorder.rule(SourceRuleKind::FontFace, start, end));
            }
            return Ok(CssRule::FontFace(Arc::new(rule)));
        }
        if let AtRulePrelude::Property(name) = prelude {
            let Some(rule) = PropertyRule::parse_block(name, input) else {
                return Err(input.new_error(BasicParseErrorKind::AtRuleBodyInvalid));
            };
            let end = input.position().byte_index();
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = Some(recorder.rule(SourceRuleKind::Property, start, end));
            }
            return Ok(CssRule::Property(Arc::new(rule)));
        }
        if let AtRulePrelude::Scope(scope_start, scope_end) = prelude {
            let (rules, source) = match self.recorder.as_deref_mut() {
                Some(recorder) => {
                    let mut source = recorder.rule(SourceRuleKind::Scope, start, start);
                    let outer = std::mem::take(&mut recorder.rules);
                    let (_, rules, _) = parse_nested_body(
                        input,
                        self.log,
                        self.user_agent,
                        false,
                        NestingContext::TOP_LEVEL_SCOPE,
                        Some(&mut *recorder),
                    );
                    source.rules = std::mem::replace(&mut recorder.rules, outer);
                    source.block.end = input.position().byte_index();
                    (rules, Some(source))
                }
                None => {
                    let (_, rules, _) = parse_nested_body(
                        input,
                        self.log,
                        self.user_agent,
                        false,
                        NestingContext::TOP_LEVEL_SCOPE,
                        None,
                    );
                    (rules, None)
                }
            };
            if let Some(recorder) = self.recorder.as_deref_mut() {
                recorder.done = source;
            }
            return Ok(CssRule::Scope(Arc::new(ScopeRule {
                start: scope_start,
                end: scope_end,
                rules,
            })));
        }
        // Its rules' places, apart from those of the list it is in.
        let (rules, sources) = match self.recorder.as_deref_mut() {
            Some(recorder) => {
                let mut source = recorder.rule(
                    match prelude {
                        AtRulePrelude::Media(_) => SourceRuleKind::Media,
                        AtRulePrelude::Supports(..) => SourceRuleKind::Supports,
                        AtRulePrelude::Container(_) => SourceRuleKind::Container,
                        AtRulePrelude::Layer(_) => SourceRuleKind::LayerBlock,
                        AtRulePrelude::Import(..) => unreachable!("rejected above"),
                        AtRulePrelude::Scope(..)
                        | AtRulePrelude::Keyframes(_)
                        | AtRulePrelude::FontFace
                        | AtRulePrelude::Property(_) => {
                            unreachable!("parsed above")
                        }
                    },
                    start,
                    start,
                );
                let outer = std::mem::take(&mut recorder.rules);
                let rules = parse_rule_list(
                    input,
                    self.log,
                    self.user_agent,
                    ImportRules::Ignore,
                    Some(&mut *recorder),
                );
                source.rules = std::mem::replace(&mut recorder.rules, outer);
                source.block.end = input.position().byte_index();
                (rules, Some(source))
            }
            None => (
                parse_rule_list(input, self.log, self.user_agent, ImportRules::Ignore, None),
                None,
            ),
        };
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.done = sources;
        }
        Ok(match prelude {
            AtRulePrelude::Media(media) => CssRule::Media(Arc::new(MediaRule {
                media: Arc::new(media),
                rules,
            })),
            AtRulePrelude::Supports(condition, supported) => {
                CssRule::Supports(Arc::new(SupportsRule {
                    condition,
                    supported,
                    rules,
                }))
            }
            AtRulePrelude::Container(query) => CssRule::Container(Arc::new(ContainerRule {
                query: Arc::new(query),
                rules,
            })),
            AtRulePrelude::Layer(mut names) => CssRule::LayerBlock(Arc::new(LayerBlockRule {
                name: names.pop(),
                rules,
            })),
            AtRulePrelude::Import(..) => unreachable!("rejected above"),
            AtRulePrelude::Scope(..)
            | AtRulePrelude::Keyframes(_)
            | AtRulePrelude::FontFace
            | AtRulePrelude::Property(_) => {
                unreachable!("parsed above")
            }
        })
    }
}

/// `<layer-name>`: `<ident> [ '.' <ident> ]*` with no whitespace or comments
/// around `.` (CSS Cascade 5 § 6.4.1; Blink's `ConsumeLayerName`).
pub(crate) fn parse_layer_name<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<LayerName, ParseError<'i, ()>> {
    let location = input.current_source_location();
    let first = input
        .expect_ident()
        .map_err(|_| location.new_custom_error(()))?;
    let mut segments: Vec<Arc<str>> = vec![Arc::from(&**first)];
    loop {
        let state = input.state();
        match input.next_including_whitespace_and_comments() {
            Ok(cssparser::Token::Delim('.')) => {
                let seg_loc = input.current_source_location();
                match input.next_including_whitespace_and_comments() {
                    Ok(cssparser::Token::Ident(ident)) => {
                        segments.push(Arc::from(&**ident));
                    }
                    _ => return Err(seg_loc.new_custom_error(())),
                }
            }
            _ => {
                input.reset(&state);
                break;
            }
        }
    }
    Ok(LayerName(segments.into_boxed_slice()))
}

/// `<keyframes-name>`: a `<custom-ident>` (not `none`) or a string, not
/// empty (`cssparser` checks that nothing follows it in the prelude).
fn parse_keyframes_name<'i>(input: &mut Parser<'i, '_>) -> Result<Arc<str>, ParseError<'i, ()>> {
    let location = input.current_source_location();
    Ok(match input.next()? {
        cssparser::Token::Ident(ident)
            if !ident.eq_ignore_ascii_case("none") && !is_reserved(ident) =>
        {
            Arc::from(&**ident)
        }
        cssparser::Token::QuotedString(name) if !name.is_empty() => Arc::from(&**name),
        _ => return Err(location.new_custom_error(())),
    })
}

/// A `@keyframes`' block: its keyframes, each a [`CssRule::Keyframe`]. A
/// keyframe whose selector doesn't parse is dropped, as are at-rules.
fn parse_keyframe_list(
    input: &mut Parser<'_, '_>,
    log: &mut ParseLog,
    recorder: Option<&mut Recorder>,
) -> Vec<CssRule> {
    let mut parser = KeyframeListParser { log, recorder };
    let mut rules = Vec::new();
    let mut dropped = 0;
    let mut list = StyleSheetParser::new(input, &mut parser);
    while let Some(result) = list.next() {
        match result {
            Ok(rule) => {
                rules.push(rule);
                if let Some(recorder) = list.parser.recorder.as_deref_mut()
                    && let Some(source) = recorder.done.take()
                {
                    recorder.rules.push(source);
                }
            }
            Err((_, source)) => {
                tracing::debug!(source, "dropped keyframe");
                dropped = u32::saturating_add(dropped, 1);
            }
        }
    }
    // A count for the log: saturating is as good as exact.
    parser.log.dropped_rules = parser.log.dropped_rules.saturating_add(dropped);
    rules
}

/// `<keyframe-selector>#`: each `from`, `to` or a percentage from 0% to
/// 100% (a math function's too), as an offset from 0 to 1.
pub(crate) fn parse_keyframe_selectors<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<f32>, ParseError<'i, ()>> {
    input.parse_comma_separated(|input| {
        let location = input.current_source_location();
        let percent = if let Ok(percent) = input.try_parse(crate::calc::parse_percentage) {
            percent
        } else {
            match input.next()? {
                cssparser::Token::Ident(ident) if ident.eq_ignore_ascii_case("from") => 0.0,
                cssparser::Token::Ident(ident) if ident.eq_ignore_ascii_case("to") => 100.0,
                cssparser::Token::Percentage { unit_value, .. } => unit_value * 100.0,
                _ => return Err(location.new_custom_error(())),
            }
        };
        if !(0.0..=100.0).contains(&percent) {
            return Err(location.new_custom_error(()));
        }
        Ok(percent / 100.0)
    })
}

/// A keyframe's text (`keyText`) parsed; `None` if it isn't valid.
pub fn parse_key_text(text: &str) -> Option<Vec<f32>> {
    let mut input = ParserInput::new(text);
    let mut input = Parser::new(&mut input);
    input.parse_entirely(parse_keyframe_selectors).ok()
}

/// One keyframe, white space around it allowed; `None` for anything else
/// (another keyframe or an at-rule after it, a selector that doesn't
/// parse).
fn parse_keyframe(css: &str) -> Option<CssRule> {
    let mut log = ParseLog::default();
    let mut input = ParserInput::new(css);
    let mut input = Parser::new(&mut input);
    let rule = cssparser::parse_one_rule(
        &mut input,
        &mut KeyframeListParser {
            log: &mut log,
            recorder: None,
        },
    )
    .ok();
    log.report();
    rule
}

struct KeyframeListParser<'a> {
    log: &'a mut ParseLog,
    /// What is told where the keyframes are, for DevTools.
    recorder: Option<&'a mut Recorder>,
}

impl<'i> QualifiedRuleParser<'i> for KeyframeListParser<'_> {
    type Prelude = Vec<f32>;
    type QualifiedRule = CssRule;
    type Error = ();

    fn parse_prelude<'t>(
        &mut self,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Prelude, ParseError<'i, ()>> {
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.prelude_start = input.position().byte_index();
        }
        parse_keyframe_selectors(input)
    }

    fn parse_block<'t>(
        &mut self,
        offsets: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::QualifiedRule, ParseError<'i, ()>> {
        let start = input.position().byte_index();
        let mut parser = DeclarationListParser {
            parsed: Vec::new(),
            log: self.log,
            keyframe: true,
        };
        for _ in RuleBodyParser::new(input, &mut parser) {}
        if let Some(recorder) = self.recorder.as_deref_mut() {
            let end = input.position().byte_index();
            recorder.done = Some(recorder.rule(SourceRuleKind::Keyframe, start, end));
        }
        Ok(CssRule::Keyframe(Arc::new(KeyframeRule {
            offsets,
            block: CssPropertyValueSet::from_parsed(parser.parsed),
        })))
    }
}

/// No at-rules in a `@keyframes` (the defaults reject them).
impl<'i> AtRuleParser<'i> for KeyframeListParser<'_> {
    type Prelude = ();
    type AtRule = CssRule;
    type Error = ();
}

/// Whether a keyframe drops `value`: the `animation-*` longhands but
/// `animation-timing-function`, and all of what the `animation` shorthand
/// sets (Blink's `CSSProperty::IsValidForKeyframe`).
fn is_invalid_for_keyframe(value: &PropertyValue) -> bool {
    use LonghandId::*;
    if value.shorthand == Some(Shorthand::Animation) {
        return true;
    }
    let crate::property_set::PropertyDeclaration::Longhand(declaration) = &value.declaration else {
        return false;
    };
    matches!(
        declaration.id,
        AnimationDuration
            | AnimationDelay
            | AnimationIterationCount
            | AnimationDirection
            | AnimationFillMode
            | AnimationPlayState
            | AnimationName
            | AnimationTimeline
            | AnimationRangeStart
            | AnimationRangeEnd
    )
}

/// `text` with each run of white space one space, none at either end
/// (Blink's `SimplifyWhiteSpace`).
fn simplify_white_space(text: &str) -> String {
    text.split(|c: char| c.is_ascii_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) struct DeclarationListParser<'a> {
    /// In source order, duplicates and all.
    pub(crate) parsed: Vec<PropertyValue>,
    pub(crate) log: &'a mut ParseLog,
    /// A keyframe's block: `!important` declarations, and those
    /// [`is_invalid_for_keyframe`], are dropped.
    pub(crate) keyframe: bool,
}

impl<'i> DeclarationParser<'i> for DeclarationListParser<'_> {
    type Declaration = ();
    type Error = DeclarationError;

    fn parse_value<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
        _: &ParserState,
    ) -> Result<(), ParseError<'i, DeclarationError>> {
        match parse_property(&name, input) {
            Ok(values) => {
                let dropped = self.keyframe
                    && values
                        .iter()
                        .any(|value| value.important || is_invalid_for_keyframe(value));
                if !dropped {
                    self.parsed.extend(values);
                }
                Ok(())
            }
            Err(e) => {
                let log = match e.kind {
                    ParseErrorKind::Custom(DeclarationError::UnsupportedProperty) => {
                        &mut self.log.unsupported_properties
                    }
                    _ => &mut self.log.invalid_values,
                };
                let count = log.entry(name.to_ascii_lowercase()).or_default();
                *count = count.saturating_add(1);
                Err(e)
            }
        }
    }
}

/// No nested rules or at-rules in a declaration list (the defaults reject
/// them).
impl<'i> AtRuleParser<'i> for DeclarationListParser<'_> {
    type Prelude = ();
    type AtRule = ();
    type Error = DeclarationError;
}

impl<'i> QualifiedRuleParser<'i> for DeclarationListParser<'_> {
    type Prelude = ();
    type QualifiedRule = ();
    type Error = DeclarationError;
}

impl<'i> RuleBodyItemParser<'i, (), DeclarationError> for DeclarationListParser<'_> {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod layer_tests {
    use super::*;

    #[test]
    fn layer_parsing_serialization_validation_and_urls() {
        let base = url::Url::parse("https://example.com/dir/page.html").unwrap();
        let contents = StyleSheetContents::parse(
            "@layer a, b.c;\n\
             @layer a { .x { background-image: url(bg.png); } }\n\
             @layer { .y { color: green; } }\n\
             @layer \\66 oo.bar\\ baz {}\n\
             @layer;\n\
             @layer a, b {}\n\
             @layer 123 {}\n\
             @layer foo.123 {}\n\
             @layer - {}\n\
             @layer a . b;\n\
             @layer a. b;\n\
             @layer a/*c*/.b;\n\
             @layer a./*c*/b;\n\
             @layer .a;\n\
             @layer a.;\n\
             @layer a..b;\n\
             @layer a,;\n\
             @media all;",
            Some(UrlContext::new(base, "https://example.com/dir/page.html")),
        );
        assert_eq!(contents.rules().len(), 4);
        assert_eq!(contents.rules()[0].css_text(), "@layer a, b.c;");
        assert_eq!(
            contents.rules()[0]
                .as_layer_statement()
                .unwrap()
                .name_list(),
            ["a", "b.c"]
        );
        assert!(contents.rules()[0].child_rules().is_none());
        assert!(contents.rules()[0].condition_text().is_none());

        assert_eq!(
            contents.rules()[1].as_layer_block().unwrap().name_text(),
            "a"
        );
        assert!(
            !contents.rules()[1].as_layer_block().unwrap().rules[0]
                .as_style()
                .unwrap()
                .block
                .has_unresolved_urls()
        );
        assert_eq!(
            contents.rules()[1].css_text(),
            "@layer a {\n  .x { background-image: url(\"bg.png\"); }\n}"
        );
        assert_eq!(
            contents.rules()[2].as_layer_block().unwrap().name_text(),
            ""
        );
        assert_eq!(
            contents.rules()[2].css_text(),
            "@layer {\n  .y { color: green; }\n}"
        );
        assert_eq!(
            contents.rules()[3].as_layer_block().unwrap().name_text(),
            "foo.bar\\ baz"
        );
        assert_eq!(contents.rules()[3].css_text(), "@layer foo.bar\\ baz {\n}");

        // `insert_rule` accepts statement without trailing semicolon and rejects invalid forms.
        let inserted = contents.insert_rule("@layer first, second", 0).unwrap();
        assert_eq!(inserted.rules()[0].css_text(), "@layer first, second;");
        assert!(contents.insert_rule("@layer;", 0).is_err());
        assert!(contents.insert_rule("@layer a, b {}", 0).is_err());

        // Grouping operations on `LayerBlock` work and preserve `same()`.
        let block = &contents.rules()[2];
        assert!(block.same(block));
        let edited = block.insert_rule(".z { color: red; }", 1).unwrap();
        assert_eq!(edited.child_rules().unwrap().len(), 2);
        let deleted = edited.delete_rule(0).unwrap();
        assert_eq!(deleted.child_rules().unwrap().len(), 1);

        // `Stylesheet::style_rules` descends into `LayerBlock` and skips `LayerStatement`.
        let mut log = ParseLog::default();
        let sheet = Stylesheet::parse(
            "@layer a, b; @layer a { .one {} @layer b { .two {} } }",
            Origin::Author,
            &mut log,
        );
        let sels: Vec<String> = sheet.style_rules().map(|r| r.selector_text()).collect();
        assert_eq!(sels, [".one", ".two"]);
    }

    #[test]
    fn nesting_parsing_serialization_insert_rule_and_urls() {
        let base = url::Url::parse("https://example.com/dir/page.html").unwrap();
        let ctx = UrlContext::new(base, "https://example.com/dir/page.html");
        let contents = StyleSheetContents::parse(
            ".a {\n\
               color: red;\n\
               @unknown-at { foo: bar; }\n\
               @layer s1, s2;\n\
               @keyframes k { from { opacity: 0; } }\n\
               background-image: url(lead.png);\n\
               > .b { color: green; }\n\
               xinvalid: 1;\n\
               color:hover { opacity: 0.5; }\n\
               border-top-width: 1px;\n\
               background-image: url(trail.png);\n\
               @media screen {\n\
                 margin-top: 2px;\n\
                 .c { background-image: url(deep.png); }\n\
                 padding-top: 3px;\n\
               }\n\
               &.explicit-parent { color: black; }\n\
               &div { color: blue; }\n\
             }\n\
             .no-lead-url {\n\
               .nested-url { background-image: url(child.png); }\n\
             }",
            Some(ctx.clone()),
        );
        assert!(crate::selector::supports_selector("&"));
        assert_eq!(contents.rules().len(), 2);
        let outer = contents.rules()[0].as_style().unwrap();
        // Dropped `@unknown-at`, statement `@layer`, and `@keyframes` did not split leading decls.
        assert_eq!(
            outer.block.css_text(),
            "color: red; background-image: url(\"lead.png\");"
        );
        assert!(!has_unresolved_urls(contents.rules()));
        // Kept children: `> .b`, `color:hover`, trailing `NestedDeclarations`, `@media screen`, `&.explicit-parent`.
        assert_eq!(outer.rules.len(), 5);
        assert_eq!(
            outer.rules[4].as_style().unwrap().selector_text(),
            "&.explicit-parent"
        );
        assert_eq!(outer.rules[0].as_style().unwrap().selector_text(), "& > .b");
        assert_eq!(
            outer.rules[1].as_style().unwrap().selector_text(),
            "& color:hover"
        );
        let trailing = outer.rules[2].as_nested_declarations().unwrap();
        assert_eq!(
            trailing.css_text(),
            "border-top-width: 1px; background-image: url(\"trail.png\");"
        );
        assert!(!trailing.block.has_unresolved_urls());
        assert!(outer.rules[2].child_rules().is_none());
        assert!(outer.rules[2].condition_text().is_none());
        let media_children = outer.rules[3].child_rules().unwrap();
        assert_eq!(media_children.len(), 3);
        assert_eq!(
            media_children[0]
                .as_nested_declarations()
                .unwrap()
                .css_text(),
            "margin-top: 2px;"
        );
        assert_eq!(
            media_children[1].as_style().unwrap().selector_text(),
            "& .c"
        );
        assert_eq!(
            media_children[2]
                .as_nested_declarations()
                .unwrap()
                .css_text(),
            "padding-top: 3px;"
        );

        // `cssText` skips cleared `CSSNestedDeclarations` and flattens to single-line when none remain.
        let cleared = outer.rules[2]
            .as_nested_declarations()
            .unwrap()
            .with_style(CssPropertyValueSet::default());
        assert_eq!(cleared.css_text(), "");
        let only_empty_child = StyleRule {
            selectors: outer.selectors.clone(),
            block: outer.block.clone(),
            rules: vec![CssRule::NestedDeclarations(Arc::new(cleared))],
        };
        assert_eq!(
            only_empty_child.css_text(),
            ".a { color: red; background-image: url(\"lead.png\"); }"
        );

        // `with_selector_text_in_context(StyleRule)` prepends `&` and preserves block + rules.
        let renamed = outer
            .with_selector_text_in_context(".renamed", ScopeContext::StyleRule)
            .unwrap();
        assert_eq!(renamed.selector_text(), "& .renamed");
        assert_eq!(renamed.rules.len(), 5);
        assert!(Arc::ptr_eq(&renamed.block, &outer.block));
        let restyled = outer.with_style(CssPropertyValueSet::default());
        assert_eq!(restyled.rules.len(), 5);

        // `insert_rule_in_context` handles nested rules, declarations, errors, and eager URL resolution.
        let outer_rule = &contents.rules()[0];
        let with_url = outer_rule
            .insert_rule_in_context(
                "background-image: url(ins.png); bogus: 1;",
                0,
                NestingContext::STYLE_RULE,
                Some(&ctx),
            )
            .unwrap();
        let inserted_decl = &with_url.child_rules().unwrap()[0];
        assert!(inserted_decl.same(inserted_decl));
        assert!(
            !inserted_decl
                .as_nested_declarations()
                .unwrap()
                .block
                .has_unresolved_urls()
        );
        // Replacing inside `StyleSheetContents` keeps the exact same `Arc` because URLs are resolved.
        let replaced = contents.replace_rule(outer_rule, with_url.clone()).unwrap();
        assert!(replaced.rules()[0].same(&with_url));
        assert!(replaced.rules()[0].child_rules().unwrap()[0].same(inserted_decl));

        assert_eq!(
            outer_rule
                .insert_rule_in_context("", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("bogus-prop: 1;", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context(".x {};", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("color: red; .x {}", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("color: red; % {}", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("@font-face {}", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("@keyframes k {}", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("@layer a, b;", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("@font-face {} extra", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            outer_rule
                .insert_rule_in_context("@font-face;", 0, NestingContext::STYLE_RULE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        // Top-level grouping rule rejects `@import` / `@namespace` with `HierarchyRequest`, bare decls with `Syntax`.
        let top_media = StyleSheetContents::parse("@media all {}", None);
        let media_rule = &top_media.rules()[0];
        assert_eq!(
            media_rule
                .insert_rule_in_context("@import url('a.css');", 0, NestingContext::NONE, None)
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            media_rule
                .insert_rule_in_context(
                    "@namespace svg 'http://www.w3.org/2000/svg';",
                    0,
                    NestingContext::NONE,
                    None
                )
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            media_rule
                .insert_rule_in_context("color: red;", 0, NestingContext::NONE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );
        assert_eq!(
            media_rule
                .insert_rule_in_context("@import;", 0, NestingContext::NONE, None)
                .err(),
            Some(InsertRuleError::Syntax)
        );

        // `Stylesheet::style_rules` visits nested style rules in pre-order.
        let mut log = ParseLog::default();
        let sheet = Stylesheet::parse(
            ".a { .b {} @media all { .c {} } }",
            Origin::Author,
            &mut log,
        );
        let sels: Vec<String> = sheet.style_rules().map(|r| r.selector_text()).collect();
        assert_eq!(sels, [".a", "& .b", "& .c"]);
    }

    #[test]
    fn at_scope_parsing_serialization_and_nesting_contexts() {
        // Valid preludes and canonical serialization (`at-scope-parsing.html`, `scope-cssom.html`).
        let valid_cases = [
            ("@scope (.a)", Some(".a"), None, "@scope (.a) {\n}"),
            (
                "@scope (.a + .b)",
                Some(".a + .b"),
                None,
                "@scope (.a + .b) {\n}",
            ),
            (
                "@scope (.a:hover)",
                Some(".a:hover"),
                None,
                "@scope (.a:hover) {\n}",
            ),
            (
                "@scope (.a:hover, #b, div)",
                Some(".a:hover, #b, div"),
                None,
                "@scope (.a:hover, #b, div) {\n}",
            ),
            (
                "@scope (:is(div, span))",
                Some(":is(div, span)"),
                None,
                "@scope (:is(div, span)) {\n}",
            ),
            (
                "@scope (.a) to (.b)",
                Some(".a"),
                Some(".b"),
                "@scope (.a) to (.b) {\n}",
            ),
            (
                "@scope (.a)to (.b)",
                Some(".a"),
                Some(".b"),
                "@scope (.a) to (.b) {\n}",
            ),
            (
                "@scope (.a) to (.b:hover, #c, div)",
                Some(".a"),
                Some(".b:hover, #c, div"),
                "@scope (.a) to (.b:hover, #c, div) {\n}",
            ),
            ("@scope", None, None, "@scope {\n}"),
            ("@scope to (.a)", None, Some(".a"), "@scope to (.a) {\n}"),
            (
                "@scope (.a) to (&)",
                Some(".a"),
                Some("&"),
                "@scope (.a) to (&) {\n}",
            ),
            (
                "@scope (.a) to (& > &)",
                Some(".a"),
                Some("& > &"),
                "@scope (.a) to (& > &) {\n}",
            ),
            (
                "@scope (.a) to (> .b)",
                Some(".a"),
                Some("> .b"),
                "@scope (.a) to (> .b) {\n}",
            ),
            (
                "@scope (.a) to (+ .b)",
                Some(".a"),
                Some("+ .b"),
                "@scope (.a) to (+ .b) {\n}",
            ),
            (
                "@scope (.a) to (~ .b)",
                Some(".a"),
                Some("~ .b"),
                "@scope (.a) to (~ .b) {\n}",
            ),
        ];
        for (input, exp_start, exp_end, exp_css) in valid_cases {
            let sheet = StyleSheetContents::parse(&format!("{input}{{}}"), None);
            assert_eq!(sheet.rules().len(), 1, "expected valid: {input}");
            let scope = sheet.rules()[0].as_scope().expect("ScopeRule");
            assert_eq!(scope.start_text().as_deref(), exp_start, "{input}");
            assert_eq!(scope.end_text().as_deref(), exp_end, "{input}");
            assert_eq!(sheet.rules()[0].css_text(), exp_css, "{input}");
        }

        // Invalid preludes (strict unforgiving list + no empty + no pseudo-elements).
        let invalid_cases = [
            "@scope ()",
            "@scope to ()",
            "@scope () to ()",
            "@scope (.c <> .d)",
            "@scope (.a, .c <> .d)",
            "@scope (.a <> .b, .c)",
            "@scope (div::before)",
            "@scope (div::after)",
            "@scope (:not(div::before))",
            "@scope (:host(div::before))",
            "@scope (::slotted(div))",
            "@scope (slotted(div))",
            "@scope (.a) to (div::before)",
            "@scope (> &) to (>>)",
            "@scope div",
            "@scope (.a) unknown (.c)",
            "@scope (.a) to unknown (.c)",
            "@scope (.a) 1px (.c)",
            "@scope (.a) to unknown(c)",
            "@scope unknown(.a)",
            "@scope 1px",
            "@scope creep",
            "@scope )))",
            "@scope (",
            "@scope ( {}",
            "@scope to",
            "@scope }",
            "@scope (.a",
            "@scope (.a to (.b)",
            "@scope ( to (.b)",
            "@scope (.a) from (.c)",
        ];
        for input in invalid_cases {
            let sheet = StyleSheetContents::parse(&format!("{input}{{}}"), None);
            assert!(
                sheet.rules().is_empty(),
                "expected invalid `{input}`, got {:?}",
                sheet
                    .rules()
                    .iter()
                    .map(CssRule::css_text)
                    .collect::<Vec<_>>()
            );
        }

        // Relative selector syntax inside `@scope` vs inside style rule (`at-scope-relative-syntax.html`).
        let combos = [
            ("@scope { .nest { > .foo {} } }", "& > .foo"),
            (".nest { @scope { > .foo {} } }", "> .foo"),
            (
                "@scope { .nest { @media screen { > .foo {} } } }",
                "& > .foo",
            ),
            (".nest { @scope { @media screen { > .foo {} } } }", "> .foo"),
        ];
        for (css, expected) in combos {
            let sheet = StyleSheetContents::parse(css, None);
            let mut cur = &sheet.rules()[0];
            while let Some(children) = cur.child_rules() {
                if children.is_empty() {
                    break;
                }
                cur = &children[0];
            }
            assert_eq!(
                cur.as_style().unwrap().selector_text(),
                expected,
                "string parse: {css}"
            );
        }

        // `with_selector_text_in_context(ScopeContext::Scope)` preserves relative combinators without `&`.
        let scoped_sheet = StyleSheetContents::parse("@scope (.a) { .x {} }", None);
        let inner_style = scoped_sheet.rules()[0].child_rules().unwrap()[0]
            .as_style()
            .unwrap();
        let rel = inner_style
            .with_selector_text_in_context("> .foo", ScopeContext::Scope)
            .unwrap();
        assert_eq!(rel.selector_text(), "> .foo");
        let desc = inner_style
            .with_selector_text_in_context(".bar", ScopeContext::Scope)
            .unwrap();
        assert_eq!(desc.selector_text(), ".bar");

        // Top-level `@scope` permits statement `@layer`, `@keyframes`, `@font-face`, `@property`,
        // and bare declarations; style-rule-nested `@scope` rejects statement `@layer` and
        // name-defining at-rules.
        let top_scope = StyleSheetContents::parse(
            "@scope (.a) {\n\
               color: red;\n\
               @layer base, theme;\n\
               @keyframes fade { from { opacity: 0; } to { opacity: 1; } }\n\
               @font-face { font-family: F; src: url(f.woff2); }\n\
               @property --p { syntax: '<length>'; inherits: false; initial-value: 0px; }\n\
               .b { background-image: url(bg.png); }\n\
             }",
            Some(UrlContext::new(
                url::Url::parse("https://example.test/css/app.css").unwrap(),
                "https://example.test/css/app.css",
            )),
        );
        let top_children = top_scope.rules()[0].child_rules().unwrap();
        assert_eq!(top_children.len(), 6);
        assert!(top_children[0].as_nested_declarations().is_some());
        assert!(top_children[1].as_layer_statement().is_some());
        assert!(matches!(top_children[2], CssRule::Keyframes(_)));
        assert!(matches!(top_children[3], CssRule::FontFace(_)));
        assert!(top_children[4].as_property().is_some());
        assert!(top_children[5].as_style().is_some());
        assert!(!has_unresolved_urls(top_children));

        // `insert_rule_in_context` for top-level `@scope` vs style-rule-nested `@scope`.
        let nested_scope_ctx = NestingContext {
            scope: ScopeContext::Scope,
            in_style_rule: true,
        };
        let empty_top = StyleSheetContents::parse("@scope (.a) {}", None);
        let top_rule = &empty_top.rules()[0];
        let with_layer = top_rule
            .insert_rule_in_context(
                "@layer base, theme;",
                0,
                NestingContext::TOP_LEVEL_SCOPE,
                None,
            )
            .unwrap();
        assert!(
            with_layer.child_rules().unwrap()[0]
                .as_layer_statement()
                .is_some()
        );
        let with_kf = top_rule
            .insert_rule_in_context("@keyframes k {}", 0, NestingContext::TOP_LEVEL_SCOPE, None)
            .unwrap();
        assert!(matches!(
            with_kf.child_rules().unwrap()[0],
            CssRule::Keyframes(_)
        ));
        let with_decl = top_rule
            .insert_rule_in_context("color: green;", 0, NestingContext::TOP_LEVEL_SCOPE, None)
            .unwrap();
        assert!(
            with_decl.child_rules().unwrap()[0]
                .as_nested_declarations()
                .is_some()
        );
        let with_rel = top_rule
            .insert_rule_in_context("> .foo {}", 0, NestingContext::TOP_LEVEL_SCOPE, None)
            .unwrap();
        assert_eq!(
            with_rel.child_rules().unwrap()[0]
                .as_style()
                .unwrap()
                .selector_text(),
            "> .foo"
        );
        assert_eq!(
            top_rule
                .insert_rule_in_context(
                    "@import url('a.css');",
                    0,
                    NestingContext::TOP_LEVEL_SCOPE,
                    None
                )
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            top_rule
                .insert_rule_in_context("@layer a, b;", 0, nested_scope_ctx, None)
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            top_rule
                .insert_rule_in_context("@keyframes k {}", 0, nested_scope_ctx, None)
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            top_rule
                .insert_rule_in_context(
                    "@font-face { font-family: F; src: url(a.woff2); }",
                    0,
                    nested_scope_ctx,
                    None
                )
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        assert_eq!(
            top_rule
                .insert_rule_in_context(
                    "@property --x { syntax: '*'; inherits: false; }",
                    0,
                    nested_scope_ctx,
                    None
                )
                .err(),
            Some(InsertRuleError::HierarchyRequest)
        );
        let nested_rel = top_rule
            .insert_rule_in_context("> .foo {}", 0, nested_scope_ctx, None)
            .unwrap();
        assert_eq!(
            nested_rel.child_rules().unwrap()[0]
                .as_style()
                .unwrap()
                .selector_text(),
            "> .foo"
        );

        // Style-rule-nested `@scope` drops statement `@layer` and name-defining at-rules during parse.
        let nested_scope = StyleSheetContents::parse(
            ".outer { @scope (.a) { @layer a, b; @keyframes k {} @font-face { font-family: F; src: url(a.woff2); } @property --x { syntax: '*'; inherits: false; } .kept {} } }",
            None,
        );
        let inner_scope = &nested_scope.rules()[0].child_rules().unwrap()[0];
        let kept = inner_scope.child_rules().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].as_style().unwrap().selector_text(), ".kept");

        // `Stylesheet::style_rules` descends into `@scope`.
        let mut log = ParseLog::default();
        let sheet = Stylesheet::parse(
            "@scope (.a) { .b {} @scope (.c) { > .d {} } }",
            Origin::Author,
            &mut log,
        );
        let sels: Vec<String> = sheet.style_rules().map(|r| r.selector_text()).collect();
        assert_eq!(sels, [".b", "> .d"]);
    }
}
