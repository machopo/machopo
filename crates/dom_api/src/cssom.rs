//! A sheet's rules' objects (https://drafts.csswg.org/cssom/#the-cssrule-interface,
//! css-conditional's `CSSMediaRule` and `CSSSupportsRule`, css-animations'
//! `CSSKeyframesRule` and `CSSKeyframeRule`), their `cssRules`
//! (`CSSRuleList`) and the media lists (`MediaList`): Blink's `CSSRule` and
//! its subclasses, `CSSRuleList` and `MediaList`. `css` parses and edits
//! the rules; `dom` keeps them and their objects in step.

use std::sync::Arc;

use css::CssRule as Rule;
use css::media::MediaQueryList;
use dom::{
    CssRule, CssRuleList, CssStyleDeclaration, CssStyleSheet, DomString, MediaList, MediaOwner,
    RuleKind, RuleParent, Rules,
};
use elise::Gc;

use crate::css_style_sheet::{delete_rule_error, dom_error, insert_rule_error};
use crate::exception::ExceptionName;
use crate::typed::DomStr;
use crate::{ApiCx, ApiError};

fn index_of(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// The `CSSRuleList`'s `length`: its parent's rules.
pub(crate) fn rule_list_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRuleList>,
) -> Result<u32, ApiError> {
    Ok(count(cx.rule_count(cx.rule_list_parent(this))))
}

/// `item(index)` (and `cssRules[index]`): the object of the parent's rule
/// at `index`, the same each time; `null` past the end.
pub(crate) fn rule_list_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRuleList>,
    index: u32,
) -> Result<Option<Gc<'gc, CssRule>>, ApiError> {
    Ok(cx.rule_at(cx.rule_list_parent(this), index_of(index)))
}

/// `CSSRule.cssText`: the rule serialized (`.a { color: red; }`, a group
/// rule over lines).
pub(crate) fn css_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.css_rule(this).css_text()))
}

/// Setting `CSSRule.cssText` does nothing (CSSOM).
pub(crate) fn set_css_text<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, CssRule>,
    _: &str,
) -> Result<(), ApiError> {
    Ok(())
}

/// `parentRule`: the group rule it is in; `null` in a sheet, or once
/// taken out.
pub(crate) fn parent_rule<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<Gc<'gc, CssRule>>, ApiError> {
    Ok(cx.css_rule_parent(this))
}

/// `parentStyleSheet`: the sheet it is in, through its group rules;
/// `null` once it, or one of them, was taken out.
pub(crate) fn parent_style_sheet<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<Gc<'gc, CssStyleSheet>>, ApiError> {
    Ok(cx.css_rule_sheet(this))
}

/// `type`: `STYLE_RULE`, `IMPORT_RULE`, `MEDIA_RULE`, `FONT_FACE_RULE`, `SUPPORTS_RULE`,
/// `KEYFRAMES_RULE`, `KEYFRAME_RULE`, or `0` for rules with no legacy constant
/// (`CSSLayerBlockRule`, `CSSLayerStatementRule`, `CSSNestedDeclarations`).
pub(crate) fn rule_type<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, CssRule>) -> Result<u32, ApiError> {
    Ok(match cx.css_rule_kind(this) {
        RuleKind::Style => 1,
        RuleKind::Import => 3,
        RuleKind::Media => 4,
        RuleKind::FontFace => 5,
        RuleKind::Keyframes => 7,
        RuleKind::Keyframe => 8,
        RuleKind::Supports => 12,
        RuleKind::Container
        | RuleKind::Scope
        | RuleKind::LayerBlock
        | RuleKind::LayerStatement
        | RuleKind::NestedDeclarations
        | RuleKind::Property => 0,
    })
}

/// Closest enclosing `StyleRule` or `@scope` ancestor of `rule` (excluding
/// `rule` itself), for parsing `CSSStyleRule.selectorText`.
fn ancestor_scope_context<'gc>(
    cx: &ApiCx<'_, 'gc>,
    mut rule: Gc<'gc, CssRule>,
) -> css::ScopeContext {
    while let Some(parent) = cx.css_rule_parent(rule) {
        match cx.css_rule_kind(parent) {
            RuleKind::Style => return css::ScopeContext::StyleRule,
            RuleKind::Scope => return css::ScopeContext::Scope,
            _ => rule = parent,
        }
    }
    css::ScopeContext::None
}

/// Dual-axis nesting context for rules inserted directly into grouping rule
/// `group` (walking `group` and all of its ancestors).
fn container_nesting_context<'gc>(
    cx: &ApiCx<'_, 'gc>,
    group: Gc<'gc, CssRule>,
) -> css::NestingContext {
    let mut scope = css::ScopeContext::None;
    let mut in_style_rule = false;
    let mut current = Some(group);
    while let Some(rule) = current {
        match cx.css_rule_kind(rule) {
            RuleKind::Style => {
                if scope == css::ScopeContext::None {
                    scope = css::ScopeContext::StyleRule;
                }
                in_style_rule = true;
            }
            RuleKind::Scope if scope == css::ScopeContext::None => {
                scope = css::ScopeContext::Scope;
            }
            _ => {}
        }
        current = cx.css_rule_parent(rule);
    }
    css::NestingContext {
        scope,
        in_style_rule,
    }
}

/// The `@import` `this` is: the front end calls its members only on one's
/// object.
fn import_rule<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, CssRule>) -> Arc<css::ImportRule> {
    cx.css_rule(this)
        .as_import()
        .expect("an import rule's member on an import rule")
        .clone()
}

/// `CSSImportRule.href`: as written, not resolved.
pub(crate) fn import_href<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let import = import_rule(cx, this);
    Ok(DomStr::fresh(import.prelude.href.to_string()))
}

/// `CSSImportRule.styleSheet` (`[SameObject]`): `null` until it is loaded,
/// and for good if its `supports()` doesn't hold.
pub(crate) fn import_style_sheet<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<Gc<'gc, CssStyleSheet>>, ApiError> {
    Ok(cx.imported_sheet(this))
}

/// `CSSImportRule.layerName`: `""` for an anonymous layer, `null` for none.
pub(crate) fn import_layer_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    Ok(import_rule(cx, this).layer_name().map(DomStr::fresh))
}

/// `CSSImportRule.supportsText`: what is in its `supports()`, as written;
/// `null` without one.
pub(crate) fn import_supports_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let import = import_rule(cx, this);
    let supports = import.prelude.supports.as_ref();
    Ok(supports.map(|supports| DomStr::fresh(supports.text.to_string())))
}

/// `CSSScopeRule.start`: serialized `<scope-start>` selector list, or `null`
/// for an implicit (prelude-less) `@scope` rule.
pub(crate) fn scope_start<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let start = cx
        .css_rule(this)
        .as_scope()
        .expect("a scope rule's member on a scope rule")
        .start_text()
        .map(DomStr::fresh);
    Ok(start)
}

/// `CSSScopeRule.end`: serialized `<scope-end>` selector list, or `null` when
/// omitted.
pub(crate) fn scope_end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let end = cx
        .css_rule(this)
        .as_scope()
        .expect("a scope rule's member on a scope rule")
        .end_text()
        .map(DomStr::fresh);
    Ok(end)
}

/// `CSSLayerBlockRule.name`: the serialized layer name, or `""` for an
/// anonymous `@layer { ... }` block.
pub(crate) fn layer_block_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let name = cx
        .css_rule(this)
        .as_layer_block()
        .expect("a layer block rule's member on a layer block rule")
        .name_text();
    Ok(DomStr::fresh(name))
}

/// `CSSLayerStatementRule.nameList`: frozen array of serialized layer names.
pub(crate) fn layer_statement_name_list<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Vec<DomString>, ApiError> {
    let names = cx
        .css_rule(this)
        .as_layer_statement()
        .expect("a layer statement rule's member on a layer statement rule")
        .name_list();
    Ok(names.iter().map(|name| DomString::new(name)).collect())
}

/// `CSSContainerRule.containerName`: serialized name for a single-condition
/// rule, else `""`.
pub(crate) fn container_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let name = cx
        .css_rule(this)
        .as_container()
        .expect("a container rule's member on a container rule")
        .query
        .container_name();
    Ok(DomStr::fresh(name))
}

/// `CSSContainerRule.containerQuery`: serialized condition for a
/// single-condition rule, else `""`.
pub(crate) fn container_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let query = cx
        .css_rule(this)
        .as_container()
        .expect("a container rule's member on a container rule")
        .query
        .container_query();
    Ok(DomStr::fresh(query))
}

/// `CSSContainerRule.conditions`: frozen array of `{ name, query }` entries.
pub(crate) fn container_conditions<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Vec<crate::typed::ContainerConditionItem>, ApiError> {
    let conditions = cx
        .css_rule(this)
        .as_container()
        .expect("a container rule's member on a container rule")
        .query
        .conditions();
    Ok(conditions
        .into_iter()
        .map(|(name, query)| crate::typed::ContainerConditionItem { name, query })
        .collect())
}

/// `CSSPropertyRule.name`: the registered custom property name.
pub(crate) fn property_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let name = cx
        .css_rule(this)
        .as_property()
        .expect("a property rule's member on a property rule")
        .name
        .to_string();
    Ok(DomStr::fresh(name))
}

/// `CSSPropertyRule.syntax`: the `syntax` descriptor string as written.
pub(crate) fn property_syntax<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let syntax = cx
        .css_rule(this)
        .as_property()
        .expect("a property rule's member on a property rule")
        .syntax_text
        .to_string();
    Ok(DomStr::fresh(syntax))
}

/// `CSSPropertyRule.inherits`: the `inherits` descriptor boolean.
pub(crate) fn property_inherits<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<bool, ApiError> {
    Ok(cx
        .css_rule(this)
        .as_property()
        .expect("a property rule's member on a property rule")
        .inherits)
}

/// `CSSPropertyRule.initialValue`: the `initial-value` descriptor string, or
/// `null` when omitted (universal `*` syntax).
pub(crate) fn property_initial_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let value = cx
        .css_rule(this)
        .as_property()
        .expect("a property rule's member on a property rule")
        .initial_value_text
        .as_ref()
        .map(|text| DomStr::fresh(text.to_string()));
    Ok(value)
}

/// The style rule `this` is: the front end calls a style rule's members
/// only on a style rule's object.
fn style_rule<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, CssRule>) -> Arc<css::StyleRule> {
    cx.css_rule(this)
        .as_style()
        .expect("a style rule's member on a style rule")
        .clone()
}

pub(crate) fn selector_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(style_rule(cx, this).selector_text()))
}

/// Setting `selectorText`: the rule takes the selectors if they parse,
/// and nothing changes if they don't (CSSOM). Nested style rules parse under
/// `ParseRelative::ForNesting`, and rules directly inside `@scope` parse under
/// `ParseRelative::ForScope`.
pub(crate) fn set_selector_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    value: &str,
) -> Result<(), ApiError> {
    let context = ancestor_scope_context(cx, this);
    if let Some(changed) = style_rule(cx, this).with_selector_text_in_context(value, context) {
        cx.set_css_rule(this, Rule::Style(Arc::new(changed)));
    }
    Ok(())
}

/// A style rule's or a keyframe's `style` (`[SameObject]`).
pub(crate) fn style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Gc<'gc, CssStyleDeclaration>, ApiError> {
    Ok(cx.css_rule_style(this))
}

/// `style = value` (`[PutForwards=cssText]`).
pub(crate) fn set_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    value: &str,
) -> Result<(), ApiError> {
    crate::css_style::set_css_text(cx, cx.css_rule_style(this), value)
}

/// A group rule's (and a `@keyframes`') `cssRules` (`[SameObject]`).
pub(crate) fn css_rules<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Gc<'gc, CssRuleList>, ApiError> {
    Ok(cx.css_rule_list(RuleParent::Rule(this)))
}

/// A group rule's `insertRule(rule, index)`: as the sheet's, in the group
/// rule, resolving any `url()`s against the owning sheet's `UrlContext` before
/// replacing the rule chain so cached CSSOM `Arc`s stay in sync.
pub(crate) fn insert_rule<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    rule: &str,
    index: u32,
) -> Result<u32, ApiError> {
    let group = cx.css_rule(this);
    let len = group.child_rules().map_or(0, <[Rule]>::len);
    let context = container_nesting_context(cx, this);
    let url_context = cx
        .css_rule_sheet(this)
        .and_then(|sheet| cx.style_sheet_contents(sheet).url_context().cloned());
    let inserted = group
        .insert_rule_in_context(rule, index_of(index), context, url_context.as_ref())
        .map_err(|error| insert_rule_error(error, rule, index, len))?;
    cx.css_rule_inserted(
        RuleParent::Rule(this),
        Rules::Rule(inserted),
        index_of(index),
    );
    Ok(index)
}

/// A group rule's `deleteRule(index)`.
pub(crate) fn delete_rule<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    index: u32,
) -> Result<(), ApiError> {
    let group = cx.css_rule(this);
    let len = group.child_rules().map_or(0, <[Rule]>::len);
    let deleted = group
        .delete_rule(index_of(index))
        .ok_or_else(|| delete_rule_error(index, len))?;
    cx.css_rule_deleted(
        RuleParent::Rule(this),
        Rules::Rule(deleted),
        index_of(index),
    );
    Ok(())
}

/// `conditionText`: a media rule's media serialized, a supports rule's
/// condition as written.
pub(crate) fn condition_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let text = cx
        .css_rule(this)
        .condition_text()
        .expect("a condition rule");
    Ok(DomStr::fresh(text))
}

/// A media rule's or an `@import`'s `media` (`[SameObject]`).
pub(crate) fn rule_media<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<Gc<'gc, MediaList>, ApiError> {
    Ok(cx.media_list(MediaOwner::Rule(this)))
}

/// `media = value` (`[PutForwards=mediaText]`).
pub(crate) fn set_rule_media<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    value: &str,
) -> Result<(), ApiError> {
    set_media_text(cx, cx.media_list(MediaOwner::Rule(this)), value)
}

/// `CSSKeyframesRule.name`: as written, a string's without its quotes.
pub(crate) fn keyframes_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let Rule::Keyframes(rule) = cx.css_rule(this) else {
        unreachable!("a keyframes rule's member on a keyframes rule");
    };
    Ok(DomStr::fresh(rule.name.to_string()))
}

/// Setting `CSSKeyframesRule.name`: any string (`none` and the CSS-wide
/// keywords too, written as strings then).
pub(crate) fn set_keyframes_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    value: &str,
) -> Result<(), ApiError> {
    let renamed = cx.css_rule(this).with_keyframes_name(value);
    cx.set_css_rule(this, renamed);
    Ok(())
}

/// `CSSKeyframesRule.length`: its keyframes.
pub(crate) fn keyframes_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<u32, ApiError> {
    Ok(count(cx.rule_count(RuleParent::Rule(this))))
}

/// `keyframes[index]`: the keyframe's object at `index`, as `cssRules`
/// gives it.
pub(crate) fn keyframes_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    index: u32,
) -> Result<Option<Gc<'gc, CssRule>>, ApiError> {
    Ok(cx.rule_at(RuleParent::Rule(this), index_of(index)))
}

/// `appendRule(rule)`: `rule` as the last keyframe; nothing if it isn't
/// exactly one.
pub(crate) fn append_rule<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    rule: &str,
) -> Result<(), ApiError> {
    let keyframes = cx.css_rule(this);
    let len = keyframes.child_rules().map_or(0, <[Rule]>::len);
    if let Some(appended) = keyframes.append_keyframe(rule) {
        cx.css_rule_inserted(RuleParent::Rule(this), Rules::Rule(appended), len);
    }
    Ok(())
}

/// `CSSKeyframesRule.deleteRule(select)`: the last keyframe whose
/// selectors are `select`, if any.
pub(crate) fn keyframes_delete_rule<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    select: &str,
) -> Result<(), ApiError> {
    let keyframes = cx.css_rule(this);
    let Some(index) = keyframes.find_keyframe(select) else {
        return Ok(());
    };
    let deleted = keyframes
        .delete_rule(index)
        .expect("the keyframe found is there");
    cx.css_rule_deleted(RuleParent::Rule(this), Rules::Rule(deleted), index);
    Ok(())
}

/// `findRule(select)`: the object of the last keyframe whose selectors are
/// `select`; `null` if none is.
pub(crate) fn find_rule<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    select: &str,
) -> Result<Option<Gc<'gc, CssRule>>, ApiError> {
    let Some(index) = cx.css_rule(this).find_keyframe(select) else {
        return Ok(None);
    };
    Ok(cx.rule_at(RuleParent::Rule(this), index))
}

/// `CSSKeyframeRule.keyText`: `0%`, `25%, 75%`.
pub(crate) fn key_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
) -> Result<DomStr<'gc>, ApiError> {
    let Rule::Keyframe(rule) = cx.css_rule(this) else {
        unreachable!("a keyframe rule's member on a keyframe rule");
    };
    Ok(DomStr::fresh(rule.key_text()))
}

/// Setting `keyText`: the selectors parsed; a `SyntaxError` (and nothing
/// changes) if they don't.
pub(crate) fn set_key_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CssRule>,
    value: &str,
) -> Result<(), ApiError> {
    let changed = cx
        .css_rule(this)
        .with_key_text(value)
        .ok_or_else(|| dom_error(ExceptionName::Syntax, "not a keyframe selector"))?;
    cx.set_css_rule(this, changed);
    Ok(())
}

/// `list`'s queries now: its sheet's, or its media rule's or `@import`'s.
fn media_of<'gc>(cx: &ApiCx<'_, 'gc>, list: Gc<'gc, MediaList>) -> Arc<MediaQueryList> {
    match cx.media_list_owner(list) {
        MediaOwner::Sheet(sheet) => cx.style_sheet_media(sheet).1.clone(),
        MediaOwner::Rule(rule) => match cx.css_rule(rule) {
            Rule::Media(media) => media.media.clone(),
            Rule::Import(import) => import.media.clone(),
            _ => unreachable!("a media list is a media rule's or an @import's"),
        },
    }
}

/// Puts `media` in as the list's owner's: a sheet's media (written as
/// they serialize), or a new media rule or `@import`.
fn set_media<'gc>(cx: &ApiCx<'_, 'gc>, list: Gc<'gc, MediaList>, media: MediaQueryList) {
    match cx.media_list_owner(list) {
        MediaOwner::Sheet(sheet) => {
            cx.set_style_sheet_media(sheet, &media.to_css(), Arc::new(media))
        }
        MediaOwner::Rule(rule) => {
            let changed = cx.css_rule(rule).with_media(media);
            cx.set_css_rule(rule, changed);
        }
    }
}

/// `mediaText`: the queries serialized.
pub(crate) fn media_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaList>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(media_of(cx, this).to_css()))
}

/// Setting `mediaText`: the queries `value` parses into (none for the
/// empty string).
pub(crate) fn set_media_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaList>,
    value: &str,
) -> Result<(), ApiError> {
    set_media(cx, this, MediaQueryList::parse(value));
    Ok(())
}

pub(crate) fn media_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaList>,
) -> Result<u32, ApiError> {
    Ok(count(media_of(cx, this).queries().count()))
}

/// `item(index)`: the query at `index`, serialized; `null` past the end.
pub(crate) fn media_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaList>,
    index: u32,
) -> Result<Option<DomString>, ApiError> {
    Ok(media_of(cx, this)
        .queries()
        .nth(index_of(index))
        .map(DomString::from))
}

/// `appendMedium(medium)`: adds the query, unless it doesn't parse or is
/// in the list already.
pub(crate) fn append_medium<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaList>,
    medium: &str,
) -> Result<(), ApiError> {
    if let Some(media) = media_of(cx, this).with_medium(medium) {
        set_media(cx, this, media);
    }
    Ok(())
}

/// `deleteMedium(medium)`: takes the query out; `NotFoundError` if it
/// isn't in the list.
pub(crate) fn delete_medium<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaList>,
    medium: &str,
) -> Result<(), ApiError> {
    let media = media_of(cx, this).without_medium(medium).ok_or_else(|| {
        dom_error(
            ExceptionName::NotFound,
            format!("deleteMedium: \"{medium}\" isn't in the list"),
        )
    })?;
    set_media(cx, this, media);
    Ok(())
}
