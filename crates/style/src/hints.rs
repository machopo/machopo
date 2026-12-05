//! An HTML element's presentational hints in the DOM, and an SVG
//! element's presentation attributes: `style_resolver`'s
//! (`style_resolver::html_hints`, `style_resolver::svg_hint`, which parse
//! them), its attributes read here. They
//! cascade as author declarations with specificity 0, before every author
//! rule. An SVG attribute's declarations are kept by its name and value
//! (`style_resolver::PresentationAttributeCache`), so elements alike parse each
//! once; a path's `d` isn't (rarely the same twice).

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use css::CssPropertyValueSet;
use dom::{ContentEditable, Cx, NameId, NodeRef, QualifiedName, names};
use style_resolver::{HintAttribute, HintElement, HintSource};

/// An element of the DOM as its hints read it.
struct Source<'c, 'a, 'gc> {
    cx: &'c Cx<'a, 'gc>,
    element: NodeRef<'gc>,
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
fn hint_element_local(local: NameId) -> Option<HintElement> {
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

/// `element`'s presentational hints, as declarations, and a digest of the
/// attributes they are of (the matched properties cache's key); `None` if
/// it has none. Worked out each time it is styled, as few elements have
/// them (a cell's are its table's too).
pub(crate) fn declarations<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    base: Option<&css::UrlContext>,
    cache: &mut style_resolver::PresentationAttributeCache<NameId>,
) -> Option<(Arc<CssPropertyValueSet>, u64)> {
    let name = cx.qualified_name(element)?;
    let (hints, hints_digest) = match name.namespace() {
        names::HTML_NAMESPACE => {
            let local = name.local();
            let kind = hint_element_local(local);
            let seen_editing = cx.has_seen_content_editable();
            let seen_dir = cx.has_seen_dir();
            if kind.is_none() && !seen_editing && !seen_dir {
                return None;
            }
            let attr_count = cx.attribute_count(element);
            let run_html = kind
                .is_some_and(|k| attr_count > 0 || matches!(k, HintElement::Td | HintElement::Th));
            let has_editing = seen_editing && attr_count > 0;
            let has_dir = seen_dir && (attr_count > 0 || local == names::local::BDI);
            if !run_html && !has_editing && !has_dir {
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
            if hints.is_empty() {
                return None;
            }
            (hints, digest(cx, element, name, attr_count))
        }
        names::SVG_NAMESPACE => {
            let attr_count = cx.attribute_count(element);
            if attr_count == 0 {
                return None;
            }
            svg_declarations(cx, element, name, attr_count, cache)?
        }
        _ => return None,
    };
    let mut set = CssPropertyValueSet::from_declarations(hints);
    // A `background`'s `url()` against the document's URL.
    if set.has_unresolved_urls()
        && let Some(base) = base
    {
        set.resolve_urls(base);
    }
    Some((Arc::new(set), hints_digest))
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

/// An SVG element's presentation attributes as declarations together with
/// their attribute digest (computed in the same single attribute pass), or
/// `None` if the element has no presentation attributes.
fn svg_declarations<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    name: QualifiedName,
    attr_count: usize,
    cache: &mut style_resolver::PresentationAttributeCache<NameId>,
) -> Option<(Vec<css::properties::Declaration>, u64)> {
    let local_owned;
    let local: &str = match names::fixed_text(name.local()) {
        Some(text) => text,
        None => {
            local_owned = names::get(name.local());
            &local_owned
        }
    };
    let mut out = Vec::new();
    let mut hasher = rustc_hash::FxHasher::default();
    Some(name).hash(&mut hasher);
    for at in 0..attr_count {
        let Some(attribute) = cx.attribute_name_at(element, at) else {
            continue;
        };
        if is_non_hint_plain_attribute(attribute) {
            continue;
        }
        attribute.hash(&mut hasher);
        let Some(value) = cx.attribute_value_at(element, at) else {
            continue;
        };
        let borrowed = value.borrow();
        let text = borrowed.to_str();
        text.hash(&mut hasher);
        if attribute.namespace() != names::NONE {
            continue;
        }
        let attr_owned;
        let attribute_name: &str = match names::fixed_text(attribute.local()) {
            Some(text) => text,
            None => {
                attr_owned = names::get(attribute.local());
                &attr_owned
            }
        };
        let Some(hint) = style_resolver::svg_hint(local, attribute_name) else {
            continue;
        };
        let parse = || style_resolver::svg_hint_declarations(hint, attribute_name, &text);
        if hint == style_resolver::SvgHint::D {
            out.extend(parse());
        } else {
            cache.extend_declarations(&attribute.local(), &text, parse, &mut out);
        }
    }
    if out.is_empty() {
        return None;
    }
    let result_digest = hasher.finish();
    debug_assert_eq!(result_digest, digest(cx, element, name, attr_count));
    Some((out, result_digest))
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
