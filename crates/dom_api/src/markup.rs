//! Markup in and out of the tree (HTML's "DOM parsing and serialization"):
//! `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `setHTMLUnsafe`, `getHTML`,
//! and `Document.parseHTMLUnsafe`. HTML parsing and serializing and strict XML
//! 1.0 fragment parsing and W3C DOM Parsing XML serializing live in `html`;
//! this is the DOM side (Blink's `Element` members and
//! `editing/serializers/serialization.cc`).

use dom::{NewFragment, NodeKind, NodeRef, QualName, names};
use elise::Gc;
use html::parser::InScopeNamespaces;

use crate::exception::{DomException, ExceptionName};
use crate::typed::DomStr;
use crate::{ApiCx, ApiError};

/// HTML's "scripting is enabled" for `node`: its document has a window (a
/// browsing context) and isn't sandboxed without `allow-scripts`. It
/// decides whether `<noscript>` holds markup or raw text, both ways.
fn scripting_enabled<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let document = cx.document_of(node);
    cx.window_of(document).is_some()
        && !crate::frame::document_sandbox(cx, document)
            .contains(protocol::sandbox::SandboxFlags::SCRIPTS)
}

fn error(name: ExceptionName, message: String) -> ApiError {
    ApiError::Dom(DomException { name, message })
}

/// Collects in-scope namespace declarations along `context` and its ancestors
/// for XML fragment parsing (W3C DOM Parsing §3.2.2).
pub(crate) fn collect_in_scope_namespaces<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: NodeRef<'gc>,
) -> InScopeNamespaces {
    let mut chain = Vec::new();
    let mut cur = Some(context);
    while let Some(at) = cur {
        if cx.kind(at) == NodeKind::Element {
            chain.push(at);
        }
        cur = cx.parent(at);
    }
    let mut default_namespace: Option<String> = None;
    let mut prefixes: Vec<(String, String)> = Vec::new();
    for el in chain.into_iter().rev() {
        let mut explicit_default = None;
        for idx in 0..cx.attribute_count(el) {
            let Some(attr) = cx.attribute_at(el, idx) else {
                continue;
            };
            if attr.name.namespace != names::XMLNS_NAMESPACE {
                continue;
            }
            let local = names::get(attr.name.local);
            let value = attr.value.to_str().into_owned();
            if attr.name.prefix == names::NONE && &*local == "xmlns" {
                explicit_default = Some(value);
            } else if attr.name.prefix != names::NONE
                && &*names::get(attr.name.prefix) == "xmlns"
                && !value.is_empty()
                && &*local != "xml"
                && &*local != "xmlns"
            {
                prefixes.push((local.to_string(), value));
            }
        }
        if let Some(val) = explicit_default {
            default_namespace = (!val.is_empty()).then_some(val);
        } else if let Some(name) = cx.element_name(el) {
            if name.prefix == names::NONE {
                default_namespace =
                    (name.namespace != names::NONE).then(|| names::get(name.namespace).to_string());
            } else if name.namespace != names::NONE {
                let p = names::get(name.prefix).to_string();
                let u = names::get(name.namespace).to_string();
                if p != "xml" && p != "xmlns" {
                    prefixes.push((p, u));
                }
            }
        }
    }
    InScopeNamespaces {
        default_namespace,
        prefixes,
    }
}

/// Parses an XML fragment in `document`, optionally inheriting namespaces from
/// `context`, mapping any well-formedness error to `SyntaxError`.
pub(crate) fn parse_xml_fragment<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    context: Option<NodeRef<'gc>>,
    markup: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    let in_scope = context
        .map(|el| collect_in_scope_namespaces(cx, el))
        .unwrap_or_default();
    html::parser::parse_xml_fragment_in(cx, document, &in_scope, markup).map_err(|err| {
        error(
            ExceptionName::Syntax,
            format!("XML fragment parse error: {err}"),
        )
    })
}

/// HTML's fragment parsing algorithm with `context`, into a new fragment
/// of `context`'s node document; its `<script>`s never run.
pub(crate) fn parse_fragment<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: NodeRef<'gc>,
    markup: &str,
) -> NodeRef<'gc> {
    html::parser::parse_fragment_in(cx, context, markup, scripting_enabled(cx, context))
}

/// `parse_fragment` for a fragment whose children are moved into a tree at
/// once, by the `Cx` methods that take it.
fn parse_new_fragment<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: NodeRef<'gc>,
    markup: &str,
) -> NewFragment<'gc> {
    html::parser::parse_new_fragment_in(cx, context, markup, scripting_enabled(cx, context))
}

/// A new `<body>` of `node`'s document: the context of markup inserted
/// where there is no element to be its context.
pub(crate) fn body_of<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> NodeRef<'gc> {
    cx.create_element(cx.document_of(node), QualName::html("body"))
}

/// `innerHTML`'s getter: HTML fragment serialization in an HTML document, or
/// strict W3C DOM Parsing XML fragment serialization (`InvalidStateError` if
/// not well-formed XML) in an XML document.
pub(crate) fn inner_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let doc = cx.document_of(this);
    let markup = if cx.is_html_document(doc) {
        html::parser::serialize_children(cx, this, scripting_enabled(cx, this))
    } else {
        html::parser::serialize_xml_children(cx, this, true)
            .map_err(|err| error(ExceptionName::InvalidState, err.to_string()))?
    };
    Ok(DomStr::fresh(markup))
}

/// `innerHTML`'s setter: `value` parsed with `this` as the context, and
/// `this`'s children (a `<template>`'s contents) replaced with it.
pub(crate) fn set_inner_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    let doc = cx.document_of(this);
    let fragment = if cx.is_html_document(doc) {
        parse_new_fragment(cx, this, value)
    } else {
        NewFragment::inserted(parse_xml_fragment(cx, doc, Some(this), value)?)
    };
    let parent = cx.template_content(this).unwrap_or(this);
    cx.replace_all_new(parent, fragment);
    Ok(())
}

/// `ShadowRoot`'s `innerHTML` setter: `value` parsed with its host as
/// the context, and `root`'s children replaced with it.
pub(crate) fn set_shadow_inner_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    root: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    let host = cx.shadow_host(root).expect("a shadow root has its host");
    let doc = cx.document_of(host);
    let fragment = if cx.is_html_document(doc) {
        parse_new_fragment(cx, host, value)
    } else {
        NewFragment::inserted(parse_xml_fragment(cx, doc, Some(host), value)?)
    };
    cx.replace_all_new(root, fragment);
    Ok(())
}

/// `outerHTML`'s getter: HTML or strict XML serialization of `this` itself.
pub(crate) fn outer_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let doc = cx.document_of(this);
    let markup = if cx.is_html_document(doc) {
        html::parser::serialize_node(cx, this, scripting_enabled(cx, this))
    } else {
        html::parser::serialize_xml_node(cx, this, true)
            .map_err(|err| error(ExceptionName::InvalidState, err.to_string()))?
    };
    Ok(DomStr::fresh(markup))
}

/// `outerHTML`'s setter: nothing with no parent; a document parent is a
/// `NoModificationAllowedError`; else `value` parsed with the parent as
/// the context (a new `<body>` for a fragment in HTML, or empty namespaces in
/// XML) replaces `this`.
pub(crate) fn set_outer_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    let Some(parent) = cx.parent(this) else {
        return Ok(());
    };
    if cx.kind(parent) == NodeKind::Document {
        return Err(error(
            ExceptionName::NoModificationAllowed,
            "outerHTML: the element's parent is a document".to_owned(),
        ));
    }
    let doc = cx.document_of(this);
    let fragment = if cx.is_html_document(doc) {
        let context = if cx.kind(parent) == NodeKind::DocumentFragment {
            body_of(cx, this)
        } else {
            parent
        };
        parse_new_fragment(cx, context, value)
    } else {
        let context = (cx.kind(parent) == NodeKind::Element).then_some(parent);
        NewFragment::inserted(parse_xml_fragment(cx, doc, context, value)?)
    };
    cx.replace_with_new(this, fragment);
    Ok(())
}

/// Where `insertAdjacentHTML` puts what it parses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    BeforeBegin,
    AfterBegin,
    BeforeEnd,
    AfterEnd,
}

/// `insertAdjacentHTML(position, string)`: `string` parsed with `this`
/// (`afterbegin`, `beforeend`) or its parent (`beforebegin`, `afterend`;
/// none or a document is a `NoModificationAllowedError`) as the context; then
/// inserted there (DOM's "pre-insert": it may throw). Any other position is a
/// `SyntaxError`.
pub(crate) fn insert_adjacent_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    position: &str,
    string: &str,
) -> Result<(), ApiError> {
    let position = match position.to_ascii_lowercase().as_str() {
        "beforebegin" => Position::BeforeBegin,
        "afterbegin" => Position::AfterBegin,
        "beforeend" => Position::BeforeEnd,
        "afterend" => Position::AfterEnd,
        _ => {
            return Err(error(
                ExceptionName::Syntax,
                format!("insertAdjacentHTML: '{position}' is not a valid position"),
            ));
        }
    };
    let context = if matches!(position, Position::BeforeBegin | Position::AfterEnd) {
        match cx.parent(this) {
            Some(parent) if cx.kind(parent) != NodeKind::Document => parent,
            _ => {
                return Err(error(
                    ExceptionName::NoModificationAllowed,
                    "insertAdjacentHTML: the element has no parent element".to_owned(),
                ));
            }
        }
    } else {
        this
    };
    let doc = cx.document_of(this);
    let fragment = if cx.is_html_document(doc) {
        let is_html_root = cx.element_name(context).is_some_and(|name| {
            name.namespace == names::HTML_NAMESPACE && name.local == names::local::HTML
        });
        let context = if cx.kind(context) != NodeKind::Element || is_html_root {
            body_of(cx, this)
        } else {
            context
        };
        parse_new_fragment(cx, context, string)
    } else {
        let context = (cx.kind(context) == NodeKind::Element).then_some(context);
        NewFragment::inserted(parse_xml_fragment(cx, doc, context, string)?)
    };
    let parent = cx.parent(this);
    match position {
        Position::BeforeBegin => {
            cx.pre_insert_new(parent.expect("checked"), fragment, Some(this))?;
        }
        Position::AfterBegin => {
            cx.pre_insert_new(this, fragment, cx.first_child(this))?;
        }
        Position::BeforeEnd => {
            cx.pre_insert_new(this, fragment, None)?;
        }
        Position::AfterEnd => {
            cx.pre_insert_new(parent.expect("checked"), fragment, cx.next_sibling(this))?;
        }
    }
    Ok(())
}

/// `setHTMLUnsafe(html)` (HTML's "unsafely set HTML"): always uses the HTML
/// fragment parser (even in XML documents per HTML §8.8.1), attaching
/// declarative shadow roots, replacing `this`'s children (a `<template>`'s
/// contents).
pub(crate) fn set_html_unsafe<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    html: &str,
) -> Result<(), ApiError> {
    let fragment =
        html::parser::parse_fragment_unsafe_in(cx, this, html, scripting_enabled(cx, this));
    let parent = cx.template_content(this).unwrap_or(this);
    cx.replace_all(parent, Some(fragment));
    Ok(())
}

/// `ShadowRoot`'s `setHTMLUnsafe(html)`: as `Element`'s, its host the
/// context, its own children replaced.
pub(crate) fn set_shadow_html_unsafe<'gc>(
    cx: &ApiCx<'_, 'gc>,
    root: NodeRef<'gc>,
    html: &str,
) -> Result<(), ApiError> {
    let host = cx.shadow_host(root).expect("a shadow root has its host");
    let fragment =
        html::parser::parse_fragment_unsafe_in(cx, host, html, scripting_enabled(cx, host));
    cx.replace_all(root, Some(fragment));
    Ok(())
}

/// `Document.parseHTMLUnsafe(html)`: a new HTML document parsed from
/// `html`, scripting disabled (it has no browsing context), its
/// `<template shadowrootmode>`s attaching declarative shadow roots; of the
/// origin of the document whose script made it.
pub(crate) fn parse_html_unsafe<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, dom::Window>>,
    html: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    let document = html::parser::parse_document_unsafe_in(cx, html);
    cx.set_document_relevant_window(document, window);
    crate::frame::commit_document(
        cx,
        document,
        None,
        protocol::sandbox::SandboxFlags::NONE,
        window.map(|window| cx.window_document(window)),
    );
    Ok(document)
}

/// `getHTML(options)`: always uses the HTML fragment serializer (even in XML
/// documents per HTML §8.8.1), writing `this`'s children (a `<template>`'s
/// contents) and requested shadow roots as `<template shadowrootmode>`.
pub(crate) fn get_html<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    options: crate::typed::GetHtmlOptions<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let context = cx.shadow_host(this).unwrap_or(this);
    let shadows = html::parser::ShadowRoots {
        serializable: options.serializable_shadow_roots,
        listed: &options.shadow_roots,
    };
    let markup =
        html::parser::serialize_children_with(cx, this, scripting_enabled(cx, context), shadows);
    Ok(DomStr::fresh(markup))
}
