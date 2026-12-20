//! HTML's fragment serializing (`innerHTML`, `outerHTML`): html5ever's
//! serializer does the escaping and the rules for raw text and void
//! elements; this walks the tree for it, in an operation of the DOM.
//! Blink's counterpart is `MarkupAccumulator` with an HTML
//! `MarkupFormatter`.

use std::collections::HashMap;
use std::io;

use dom::{Cx, NameIds, NodeKind, NodeRef, names};
use html5ever::serialize::{
    AttrRef, Serialize, SerializeOpts, Serializer, TraversalScope, serialize,
};
use html5ever::{LocalName, Namespace, QualName as ParserQualName, ns};

use crate::xml::char_class::{is_pubid_char, is_xml_char, is_xml_name};

const HTML: &str = "http://www.w3.org/1999/xhtml";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

/// The elements HTML serializes as void: no end tag and no contents.
const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// HTML's "HTML fragment serialization algorithm" of `node`'s children (a
/// `<template>`'s contents): `innerHTML`. An element that serializes as
/// void gives the empty string, whatever it holds. `scripting_enabled` is
/// whether scripting is enabled for `node` (whether `<noscript>` contents
/// are raw text).
pub fn serialize_children<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    scripting_enabled: bool,
) -> String {
    serialize_children_with(cx, node, scripting_enabled, ShadowRoots::default())
}

/// The shadow roots a serialization writes (HTML's `getHTML` options:
/// `serializableShadowRoots`, `shadowRoots`): its hosts' serializable ones
/// if `serializable`, and those `listed`; each as a `<template
/// shadowrootmode>` first in its host. None by default (`innerHTML`).
#[derive(Clone, Copy, Default)]
pub struct ShadowRoots<'a, 'gc> {
    pub serializable: bool,
    pub listed: &'a [NodeRef<'gc>],
}

/// `serialize_children` that writes the shadow roots `shadows` says
/// (`getHTML`), `node`'s own too if it is a host.
pub fn serialize_children_with<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    scripting_enabled: bool,
    shadows: ShadowRoots<'_, 'gc>,
) -> String {
    if is_void(cx, node) {
        return String::new();
    }
    // The node's own name only matters for its text children: raw in an
    // HTML `<style>` and the like. html5ever takes any element's local name
    // for that, so only an HTML element's is passed.
    let parent = cx
        .element_name(node)
        .filter(|name| name.namespace == names::HTML_NAMESPACE)
        .map(|name| element_name(&name));
    run(
        &Children(cx, node, shadows),
        SerializeOpts {
            scripting_enabled,
            traversal_scope: TraversalScope::ChildrenOnly(parent),
            ..Default::default()
        },
    )
}

/// The serialization of `node` itself and what it holds: `outerHTML`
/// (HTML's algorithm on a fictional parent of `node` alone), so a void
/// element is its start tag. `node` is one that can be a child: not a
/// document or a fragment.
pub fn serialize_node<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    scripting_enabled: bool,
) -> String {
    run(
        &Node(cx, node, ShadowRoots::default()),
        SerializeOpts {
            scripting_enabled,
            traversal_scope: TraversalScope::IncludeNode,
            ..Default::default()
        },
    )
}

fn run(what: &impl Serialize, opts: SerializeOpts) -> String {
    let mut out = Vec::new();
    serialize(&mut out, what, opts).expect("writing to a Vec doesn't fail");
    String::from_utf8(out).expect("the serializer writes the DOM's UTF-8 strings")
}

fn is_void<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.element_name(node).is_some_and(|name| {
        name.namespace == names::HTML_NAMESPACE && VOID.contains(&&*names::get(name.local))
    })
}

fn atom_namespace(namespace: names::NameId) -> Namespace {
    Namespace::from(&*names::get(namespace))
}

/// An element's name for the serializer. The HTML spec writes the local
/// name of an HTML, SVG or MathML element and the qualified name of any
/// other; html5ever writes the local name (and warns) for every namespace.
/// So another namespace's element goes as an SVG one with its qualified
/// name as the local name: SVG is like any non-HTML namespace for the
/// serializer's other rules (raw text, void elements).
fn element_name(name: &NameIds) -> ParserQualName {
    match name.namespace {
        names::HTML_NAMESPACE | names::SVG_NAMESPACE | names::MATHML_NAMESPACE => {
            ParserQualName::new(
                None,
                atom_namespace(name.namespace),
                LocalName::from(&*names::get(name.local)),
            )
        }
        _ => ParserQualName::new(None, ns!(svg), LocalName::from(qualified(name))),
    }
}

/// An attribute's name for the serializer: html5ever writes the `xml:`,
/// `xmlns:` and `xlink:` ones as HTML says, but `unknown_namespace:` and
/// the local name for any other namespace, where HTML writes the qualified
/// name. That one goes as a name in no namespace.
fn attribute_name(name: &NameIds) -> ParserQualName {
    match name.namespace {
        names::NONE | names::XML_NAMESPACE | names::XMLNS_NAMESPACE | names::XLINK_NAMESPACE => {
            ParserQualName::new(
                None,
                atom_namespace(name.namespace),
                LocalName::from(&*names::get(name.local)),
            )
        }
        _ => ParserQualName::new(None, ns!(), LocalName::from(qualified(name))),
    }
}

fn qualified(name: &NameIds) -> String {
    match name.prefix {
        names::NONE => names::get(name.local).to_string(),
        prefix => format!("{}:{}", names::get(prefix), names::get(name.local)),
    }
}

/// A node's children, or a `<template>`'s contents: what HTML serializes
/// inside an element, each given to `f` until it fails.
fn for_each_content<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    mut f: impl FnMut(NodeRef<'gc>) -> io::Result<()>,
) -> io::Result<()> {
    let mut child = cx.first_child(cx.template_content(node).unwrap_or(node));
    while let Some(at) = child {
        f(at)?;
        child = cx.next_sibling(at);
    }
    Ok(())
}

struct Children<'a, 'b, 'gc>(&'a Cx<'b, 'gc>, NodeRef<'gc>, ShadowRoots<'a, 'gc>);

impl Serialize for Children<'_, '_, '_> {
    fn serialize<S: Serializer>(&self, s: &mut S, _: TraversalScope) -> io::Result<()> {
        write_shadow(self.0, s, self.1, self.2)?;
        for_each_content(self.0, self.1, |child| write_node(self.0, s, child, self.2))
    }
}

struct Node<'a, 'b, 'gc>(&'a Cx<'b, 'gc>, NodeRef<'gc>, ShadowRoots<'a, 'gc>);

impl Serialize for Node<'_, '_, '_> {
    fn serialize<S: Serializer>(&self, s: &mut S, _: TraversalScope) -> io::Result<()> {
        write_node(self.0, s, self.1, self.2)
    }
}

/// `host`'s shadow root, if `shadows` takes it: a `<template>` with its
/// mode and settings (HTML's order: `shadowrootmode`,
/// `shadowrootdelegatesfocus`, `shadowrootserializable`,
/// `shadowrootclonable`), its children inside.
fn write_shadow<'gc, S: Serializer>(
    cx: &Cx<'_, 'gc>,
    s: &mut S,
    host: NodeRef<'gc>,
    shadows: ShadowRoots<'_, 'gc>,
) -> io::Result<()> {
    let Some(root) = cx.shadow_root(host) else {
        return Ok(());
    };
    let Some(init) = cx.shadow_root_init(root) else {
        return Ok(());
    };
    let mode = match init.mode {
        dom::ShadowRootMode::Open => "open",
        dom::ShadowRootMode::Closed => "closed",
        dom::ShadowRootMode::UserAgent => return Ok(()),
    };
    let listed = shadows.listed.iter().any(|at| elise::Gc::ptr_eq(*at, root));
    if !(listed || shadows.serializable && init.serializable) {
        return Ok(());
    }
    let attribute = |local: &str| ParserQualName::new(None, ns!(), LocalName::from(local));
    let mut attrs = vec![(attribute("shadowrootmode"), mode)];
    for (on, name) in [
        (init.delegates_focus, "shadowrootdelegatesfocus"),
        (init.serializable, "shadowrootserializable"),
        (init.clonable, "shadowrootclonable"),
    ] {
        if on {
            attrs.push((attribute(name), ""));
        }
    }
    let template = ParserQualName::new(None, ns!(html), LocalName::from("template"));
    s.start_elem(
        template.clone(),
        attrs
            .iter()
            .map(|(name, value)| -> AttrRef<'_> { (name, value) }),
    )?;
    let mut child = cx.first_child(root);
    while let Some(at) = child {
        write_node(cx, s, at, shadows)?;
        child = cx.next_sibling(at);
    }
    s.end_elem(template)
}

fn write_node<'gc, S: Serializer>(
    cx: &Cx<'_, 'gc>,
    s: &mut S,
    node: NodeRef<'gc>,
    shadows: ShadowRoots<'_, 'gc>,
) -> io::Result<()> {
    let data = || {
        cx.data(node)
            .map(|data| data.to_str().into_owned())
            .unwrap_or_default()
    };
    match cx.kind(node) {
        NodeKind::Element => {
            let name = element_name(&cx.element_name(node).expect("an element"));
            let attrs: Vec<(ParserQualName, String)> = (0..cx.attribute_count(node))
                .filter_map(|index| cx.attribute_at(node, index))
                .map(|attr| (attribute_name(&attr.name), attr.value.to_str().into_owned()))
                .collect();
            s.start_elem(
                name.clone(),
                attrs
                    .iter()
                    .map(|(name, value)| -> AttrRef<'_> { (name, value) }),
            )?;
            // HTML writes nothing of what a void element holds (script can
            // give it children). html5ever leaves out the end tag and child
            // elements, but not text, so the contents aren't walked at all.
            if !is_void(cx, node) {
                write_shadow(cx, s, node, shadows)?;
                for_each_content(cx, node, |child| write_node(cx, s, child, shadows))?;
            }
            s.end_elem(name)
        }
        NodeKind::Text => s.write_text(&data()),
        NodeKind::Comment => s.write_comment(&data()),
        NodeKind::ProcessingInstruction => {
            let target = cx
                .target(node)
                .map(|target| target.to_str().into_owned())
                .unwrap_or_default();
            s.write_processing_instruction(&target, &data())
        }
        NodeKind::DocumentType => {
            s.write_doctype(&cx.doctype(node).expect("a doctype").name.to_str())
        }
        // `serialize_node` takes neither, and they are no node's child; an
        // `Attr` is in no tree.
        NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Attr => {
            unreachable!("a document, a fragment or an attr is no node's child")
        }
    }
}

/// Error returned by XML serialization when `require_well_formed` is `true`
/// (XML `innerHTML` / `outerHTML` getters → `InvalidStateError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlSerializeError(pub &'static str);

impl std::fmt::Display for XmlSerializeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// W3C DOM Parsing §3.1 XML serialization of `node` (`XMLSerializer.serializeToString`
/// with `require_well_formed = false`, XML `outerHTML` getter with
/// `require_well_formed = true`).
pub fn serialize_xml_node<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    require_well_formed: bool,
) -> Result<String, XmlSerializeError> {
    let mut map = NamespacePrefixMap::new();
    let mut prefix_index: u32 = 1;
    let mut out = String::new();
    xml_serialize_node(
        cx,
        node,
        None,
        &mut map,
        &mut prefix_index,
        require_well_formed,
        &mut out,
    )?;
    Ok(out)
}

/// W3C DOM Parsing §3.1 XML fragment serialization of `node`'s children (for
/// XML `Element.innerHTML` and `ShadowRoot.innerHTML`, with
/// `require_well_formed = true`).
///
/// Per the spec's XML fragment serialization algorithm, each top-level child
/// starts with a fresh namespace prefix map and `inherited_ns = None` so
/// serialized children carry their own namespace declarations.
pub fn serialize_xml_children<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    require_well_formed: bool,
) -> Result<String, XmlSerializeError> {
    let mut map = NamespacePrefixMap::new();
    let mut prefix_index: u32 = 1;
    let mut out = String::new();
    let container = cx.template_content(node).unwrap_or(node);
    let mut child = cx.first_child(container);
    while let Some(at) = child {
        xml_serialize_node(
            cx,
            at,
            None,
            &mut map,
            &mut prefix_index,
            require_well_formed,
            &mut out,
        )?;
        child = cx.next_sibling(at);
    }
    Ok(out)
}

/// Convenience XML serialization of a whole `Document` with
/// `require_well_formed = false` (used by `XMLHttpRequest.send(xmlDoc)`).
pub fn serialize_xml_document<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> String {
    serialize_xml_node(cx, document, false).unwrap_or_default()
}

/// W3C DOM Parsing §3.1 "namespace prefix map": maps each namespace URI to an
/// ordered list of prefixes (`XML_NAMESPACE` pre-populated with `"xml"`).
///
/// Per W3C DOM Parsing §3.1 (`DOM-Parsing#45`), adding a prefix for a new
/// namespace does not remove it from previously mapped namespaces.
#[derive(Clone)]
struct NamespacePrefixMap {
    by_uri: HashMap<String, Vec<String>>,
}

impl NamespacePrefixMap {
    fn new() -> Self {
        let mut by_uri = HashMap::new();
        by_uri.insert(XML.to_owned(), vec!["xml".to_owned()]);
        Self { by_uri }
    }

    fn add(&mut self, uri: String, prefix: String) {
        let list = self.by_uri.entry(uri).or_default();
        if !list.iter().any(|p| p == &prefix) {
            list.push(prefix);
        }
    }

    /// W3C DOM Parsing §3.1 "retrieve a preferred prefix string": returns
    /// `hint` if listed for `uri`, otherwise the most recently added prefix
    /// mapped to `uri`, if any.
    fn preferred_prefix(&self, uri: &str, hint: Option<&str>) -> Option<&str> {
        let list = self.by_uri.get(uri)?;
        if let Some(h) = hint
            && let Some(found) = list.iter().find(|p| p.as_str() == h)
        {
            return Some(found.as_str());
        }
        list.last().map(String::as_str)
    }
}

fn generate_prefix(map: &mut NamespacePrefixMap, uri: &str, prefix_index: &mut u32) -> String {
    let generated = format!("ns{}", *prefix_index);
    *prefix_index = prefix_index.saturating_add(1);
    map.add(uri.to_owned(), generated.clone());
    generated
}

fn xml_serialize_node<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    inherited_ns: Option<&str>,
    parent_map: &mut NamespacePrefixMap,
    prefix_index: &mut u32,
    require_well_formed: bool,
    out: &mut String,
) -> Result<(), XmlSerializeError> {
    match cx.kind(node) {
        NodeKind::Document => {
            if require_well_formed {
                let mut has_root = false;
                let mut c = cx.first_child(node);
                while let Some(at) = c {
                    if cx.kind(at) == NodeKind::Element {
                        has_root = true;
                        break;
                    }
                    c = cx.next_sibling(at);
                }
                if !has_root {
                    return Err(XmlSerializeError("Document has no root element"));
                }
            }
            let mut child = cx.first_child(node);
            while let Some(at) = child {
                xml_serialize_node(
                    cx,
                    at,
                    inherited_ns,
                    parent_map,
                    prefix_index,
                    require_well_formed,
                    out,
                )?;
                child = cx.next_sibling(at);
            }
            Ok(())
        }
        NodeKind::DocumentFragment => {
            let mut child = cx.first_child(node);
            while let Some(at) = child {
                xml_serialize_node(
                    cx,
                    at,
                    inherited_ns,
                    parent_map,
                    prefix_index,
                    require_well_formed,
                    out,
                )?;
                child = cx.next_sibling(at);
            }
            Ok(())
        }
        NodeKind::Element => xml_serialize_element(
            cx,
            node,
            inherited_ns,
            parent_map,
            prefix_index,
            require_well_formed,
            out,
        ),
        NodeKind::Text => {
            let text = cx
                .data(node)
                .map(|d| d.to_str().into_owned())
                .unwrap_or_default();
            if require_well_formed && text.chars().any(|c| !is_xml_char(c)) {
                return Err(XmlSerializeError(
                    "Text node contains characters not allowed in XML 1.0",
                ));
            }
            if cx.is_cdata_section(node) {
                if require_well_formed && text.contains("]]>") {
                    return Err(XmlSerializeError("CDATASection contains ']]>'"));
                }
                out.push_str("<![CDATA[");
                out.push_str(&text);
                out.push_str("]]>");
            } else {
                push_xml_text_escaped(&text, out);
            }
            Ok(())
        }
        NodeKind::Comment => {
            let data = cx
                .data(node)
                .map(|d| d.to_str().into_owned())
                .unwrap_or_default();
            if require_well_formed {
                if data.chars().any(|c| !is_xml_char(c)) {
                    return Err(XmlSerializeError(
                        "Comment contains characters not allowed in XML 1.0",
                    ));
                }
                if data.contains("--") || data.ends_with('-') {
                    return Err(XmlSerializeError("Comment contains '--' or ends with '-'"));
                }
            }
            out.push_str("<!--");
            out.push_str(&data);
            out.push_str("-->");
            Ok(())
        }
        NodeKind::ProcessingInstruction => {
            let target = cx
                .target(node)
                .map(|t| t.to_str().into_owned())
                .unwrap_or_default();
            let data = cx
                .data(node)
                .map(|d| d.to_str().into_owned())
                .unwrap_or_default();
            if require_well_formed {
                if target.contains(':')
                    || !is_xml_name(&target)
                    || target.eq_ignore_ascii_case("xml")
                {
                    return Err(XmlSerializeError(
                        "ProcessingInstruction target is not a valid XML NCName",
                    ));
                }
                if data.chars().any(|c| !is_xml_char(c)) || data.contains("?>") {
                    return Err(XmlSerializeError(
                        "ProcessingInstruction data is not valid XML 1.0",
                    ));
                }
            }
            out.push_str("<?");
            out.push_str(&target);
            out.push(' ');
            out.push_str(&data);
            out.push_str("?>");
            Ok(())
        }
        NodeKind::DocumentType => {
            if let Some(doctype) = cx.doctype(node) {
                let name = doctype.name.to_str();
                let public_id = doctype.public_id.to_str();
                let system_id = doctype.system_id.to_str();
                if require_well_formed {
                    if !is_xml_name(&name) {
                        return Err(XmlSerializeError(
                            "DocumentType name is not a valid XML Name",
                        ));
                    }
                    if public_id.chars().any(|c| !is_pubid_char(c)) {
                        return Err(XmlSerializeError(
                            "DocumentType publicId contains invalid PubidChar",
                        ));
                    }
                    if system_id.chars().any(|c| !is_xml_char(c))
                        || (system_id.contains('"') && system_id.contains('\''))
                    {
                        return Err(XmlSerializeError(
                            "DocumentType systemId is not serializable in XML 1.0",
                        ));
                    }
                }
                out.push_str("<!DOCTYPE ");
                out.push_str(&name);
                if !public_id.is_empty() {
                    out.push_str(" PUBLIC \"");
                    out.push_str(&public_id);
                    out.push('"');
                    if !system_id.is_empty() {
                        out.push_str(" \"");
                        out.push_str(&system_id);
                        out.push('"');
                    }
                } else if !system_id.is_empty() {
                    out.push_str(" SYSTEM \"");
                    out.push_str(&system_id);
                    out.push('"');
                }
                out.push('>');
            }
            Ok(())
        }
        // Per W3C DOM Parsing §3.1 and WPT `XMLSerializer-serializeToString.html`,
        // serializing an `Attr` node produces the empty string.
        NodeKind::Attr => Ok(()),
    }
}

struct StoredAttr {
    namespace: Option<String>,
    prefix: Option<String>,
    local: String,
    value: String,
}

fn xml_serialize_element<'gc>(
    cx: &Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    parent_inherited_ns: Option<&str>,
    parent_map: &NamespacePrefixMap,
    prefix_index: &mut u32,
    require_well_formed: bool,
    out: &mut String,
) -> Result<(), XmlSerializeError> {
    let name = cx.element_name(node).expect("an element");
    let local = names::get(name.local).to_string();
    let elem_ns: Option<String> =
        (name.namespace != names::NONE).then(|| names::get(name.namespace).to_string());
    let elem_prefix: Option<String> =
        (name.prefix != names::NONE).then(|| names::get(name.prefix).to_string());

    if require_well_formed {
        if local.contains(':') || !is_xml_name(&local) {
            return Err(XmlSerializeError(
                "Element localName is not a valid XML NCName",
            ));
        }
        if elem_prefix.as_deref() == Some("xmlns") || (elem_prefix.is_none() && local == "xmlns") {
            return Err(XmlSerializeError(
                "Element uses reserved 'xmlns' name/prefix",
            ));
        }
    }

    // Collect element attributes and record local namespace declarations
    // (W3C DOM Parsing §3.1 "record the namespace information").
    let mut map = parent_map.clone();
    let mut local_prefixes_map: HashMap<String, String> = HashMap::new();
    let mut local_default_namespace: Option<String> = None;
    let attr_count = cx.attribute_count(node);
    let mut attrs = Vec::with_capacity(attr_count);

    for idx in 0..attr_count {
        let Some(attr) = cx.attribute_at(node, idx) else {
            continue;
        };
        let a_ns = (attr.name.namespace != names::NONE)
            .then(|| names::get(attr.name.namespace).to_string());
        let a_prefix =
            (attr.name.prefix != names::NONE).then(|| names::get(attr.name.prefix).to_string());
        let a_local = names::get(attr.name.local).to_string();
        let a_value = attr.value.to_str().into_owned();

        if a_ns.as_deref() == Some(XMLNS) {
            if a_prefix.is_none() && a_local == "xmlns" {
                local_default_namespace = Some(a_value.clone());
            } else if a_prefix.as_deref() == Some("xmlns") && a_value != XML {
                local_prefixes_map.insert(a_local.clone(), a_value.clone());
                if !a_value.is_empty() {
                    map.add(a_value.clone(), a_local.clone());
                }
            }
        }
        attrs.push(StoredAttr {
            namespace: a_ns,
            prefix: a_prefix,
            local: a_local,
            value: a_value,
        });
    }

    let mut ignore_ns_def_attr = false;
    let mut inherited_ns: Option<String> = parent_inherited_ns.map(str::to_owned);
    let mut extra_ns_decl: Option<(Option<String>, String)> = None;

    let qualified_name = if inherited_ns.as_deref() == elem_ns.as_deref() {
        // W3C DOM Parsing §3.1 step 10: element namespace matches inherited default.
        if local_default_namespace.is_some() {
            ignore_ns_def_attr = true;
        }
        if elem_ns.as_deref() == Some(XML) {
            format!("xml:{local}")
        } else {
            local.clone()
        }
    } else {
        // Element namespace differs from inherited default namespace.
        let ns_str = elem_ns.as_deref();
        let candidate_prefix = ns_str
            .and_then(|uri| {
                let cp = map.preferred_prefix(uri, elem_prefix.as_deref())?;
                // If this element itself rebinds `cp` to a different namespace,
                // using `cp` on the start tag would place the element in the
                // wrong namespace.
                if local_prefixes_map.get(cp).is_some_and(|bound| bound != uri) {
                    return None;
                }
                Some(cp)
            })
            .map(str::to_owned);

        if let Some(cp) = candidate_prefix {
            // An in-scope prefix is already bound to `elem_ns` (including `xml`).
            if let Some(ldn) = &local_default_namespace {
                inherited_ns = (!ldn.is_empty()).then(|| ldn.clone());
            }
            format!("{cp}:{local}")
        } else if let Some(prefix) = &elem_prefix {
            // Element has a prefix, and `elem_ns` is not yet in `map`.
            let uri = elem_ns.clone().unwrap_or_default();
            let chosen = if local_prefixes_map.contains_key(prefix) {
                generate_prefix(&mut map, &uri, prefix_index)
            } else {
                map.add(uri.clone(), prefix.clone());
                prefix.clone()
            };
            extra_ns_decl = Some((Some(chosen.clone()), uri));
            if let Some(ldn) = &local_default_namespace {
                inherited_ns = (!ldn.is_empty()).then(|| ldn.clone());
            }
            format!("{chosen}:{local}")
        } else if let Some(uri) = &elem_ns {
            // Unprefixed element in a non-null namespace.
            inherited_ns = Some(uri.clone());
            if local_default_namespace.as_deref() != Some(uri.as_str()) {
                ignore_ns_def_attr = true;
                extra_ns_decl = Some((None, uri.clone()));
            }
            local.clone()
        } else {
            // Unprefixed element in no namespace while `inherited_ns` is non-null.
            inherited_ns = None;
            if local_default_namespace.as_deref() != Some("") {
                ignore_ns_def_attr = true;
                extra_ns_decl = Some((None, String::new()));
            }
            local.clone()
        }
    };

    out.push('<');
    out.push_str(&qualified_name);

    if let Some((decl_prefix, decl_uri)) = extra_ns_decl {
        match decl_prefix {
            Some(p) => {
                out.push_str(" xmlns:");
                out.push_str(&p);
                out.push_str("=\"");
                push_xml_attr_escaped(&decl_uri, out);
                out.push('"');
            }
            None => {
                out.push_str(" xmlns=\"");
                push_xml_attr_escaped(&decl_uri, out);
                out.push('"');
            }
        }
    }

    // Serialize attributes (W3C DOM Parsing §3.1 "XML serialization of the attributes").
    let mut emitted_names: Vec<(Option<String>, String)> = Vec::with_capacity(attrs.len());
    for attr in &attrs {
        if require_well_formed {
            if attr.local.contains(':') || !is_xml_name(&attr.local) {
                return Err(XmlSerializeError(
                    "Attribute localName is not a valid XML NCName",
                ));
            }
            if attr.value.chars().any(|c| !is_xml_char(c)) {
                return Err(XmlSerializeError(
                    "Attribute value contains characters not allowed in XML 1.0",
                ));
            }
            if attr.namespace.is_none() && attr.local == "xmlns" {
                return Err(XmlSerializeError(
                    "Attribute named 'xmlns' in no namespace is not well-formed XML",
                ));
            }
        }

        // Drop redundant or inconsistent `xmlns="..."` (both in XMLNS_NS and
        // unnamespaced `setAttribute("xmlns", ...)` per DOM-Parsing#47 & WPT).
        if attr.prefix.is_none() && attr.local == "xmlns" {
            if ignore_ns_def_attr {
                continue;
            }
            if attr.namespace.is_none()
                && (attr.value != elem_ns.as_deref().unwrap_or("")
                    || parent_inherited_ns == elem_ns.as_deref())
            {
                continue;
            }
        }

        if require_well_formed
            && emitted_names
                .iter()
                .any(|(ns, l)| ns == &attr.namespace && l == &attr.local)
        {
            return Err(XmlSerializeError("Duplicate serialized attribute name"));
        }
        emitted_names.push((attr.namespace.clone(), attr.local.clone()));

        match attr.namespace.as_deref() {
            Some(XMLNS) => {
                out.push(' ');
                if let Some(p) = &attr.prefix {
                    out.push_str(p);
                    out.push(':');
                }
                out.push_str(&attr.local);
                out.push_str("=\"");
                push_xml_attr_escaped(&attr.value, out);
                out.push('"');
            }
            None => {
                out.push(' ');
                out.push_str(&attr.local);
                out.push_str("=\"");
                push_xml_attr_escaped(&attr.value, out);
                out.push('"');
            }
            Some(XML) => {
                out.push_str(" xml:");
                out.push_str(&attr.local);
                out.push_str("=\"");
                push_xml_attr_escaped(&attr.value, out);
                out.push('"');
            }
            Some(attr_ns) => {
                let candidate = map
                    .preferred_prefix(attr_ns, attr.prefix.as_deref())
                    .map(str::to_owned);
                let attr_prefix = if let Some(cp) = candidate {
                    cp
                } else {
                    let gp = generate_prefix(&mut map, attr_ns, prefix_index);
                    out.push_str(" xmlns:");
                    out.push_str(&gp);
                    out.push_str("=\"");
                    push_xml_attr_escaped(attr_ns, out);
                    out.push('"');
                    gp
                };
                out.push(' ');
                out.push_str(&attr_prefix);
                out.push(':');
                out.push_str(&attr.local);
                out.push_str("=\"");
                push_xml_attr_escaped(&attr.value, out);
                out.push('"');
            }
        }
    }

    let container = cx.template_content(node).unwrap_or(node);
    let first_child = cx.first_child(container);
    if first_child.is_none() {
        if elem_ns.as_deref() == Some(HTML) {
            if VOID.contains(&local.as_str()) {
                out.push_str(" />");
            } else {
                out.push_str("></");
                out.push_str(&qualified_name);
                out.push('>');
            }
        } else {
            out.push_str("/>");
        }
    } else {
        out.push('>');
        let mut child = first_child;
        while let Some(at) = child {
            xml_serialize_node(
                cx,
                at,
                inherited_ns.as_deref(),
                &mut map,
                prefix_index,
                require_well_formed,
                out,
            )?;
            child = cx.next_sibling(at);
        }
        out.push_str("</");
        out.push_str(&qualified_name);
        out.push('>');
    }
    Ok(())
}

fn push_xml_text_escaped(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            other => out.push(other),
        }
    }
}

fn push_xml_attr_escaped(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            other => out.push(other),
        }
    }
}
