//! `Attr` and `NamedNodeMap` (https://dom.spec.whatwg.org/#interface-attr,
//! #interface-namednodemap), and the members that give or take them
//! (`Element`'s `attributes`, `getAttributeNode`, `setAttributeNode`,
//! `removeAttributeNode`; `Document`'s `createAttribute`): an `Attr` is the
//! DOM's (`dom::attr`), made as asked for.

use dom::{NamedNodeMap, NodeRef, QualName, StrRef, names};
use elise::Gc;

use crate::exception::ExceptionName;
use crate::names_check;
use crate::typed::DomStr;
use crate::{ApiCx, ApiError, lowercase};

pub(crate) fn namespace_uri<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let name = cx.attr_name(this);
    Ok((name.namespace != names::NONE).then_some(DomStr::Name(name.namespace)))
}

pub(crate) fn prefix<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let name = cx.attr_name(this);
    Ok((name.prefix != names::NONE).then_some(DomStr::Name(name.prefix)))
}

pub(crate) fn local_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Name(cx.attr_name(this).local))
}

/// `name`: its qualified name (`nodeName`'s).
pub(crate) fn name<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Name(cx.node_name_id(this)))
}

pub(crate) fn value<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<StrRef<'gc>, ApiError> {
    Ok(cx.attr_value(this))
}

/// Setting `value` (DOM's "set an existing attribute value"): its
/// element's attribute changes if it has one.
pub(crate) fn set_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_attr_value(this, value);
    Ok(())
}

pub(crate) fn owner_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.attr_owner(this))
}

/// `specified`: always true (historical).
pub(crate) fn specified<'gc>(_: &ApiCx<'_, 'gc>, _: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(true)
}

/// A qualified name lowercased for an HTML element in an HTML document
/// (DOM's "get an attribute by name").
fn qualified<'a, 'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
    name: &'a str,
) -> std::borrow::Cow<'a, str> {
    if cx.is_html_element_in_html_document(element) {
        lowercase(name)
    } else {
        name.into()
    }
}

/// `attributes`: the same map each time.
pub(crate) fn attributes<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, NamedNodeMap>, ApiError> {
    Ok(cx.attribute_map(this))
}

pub(crate) fn get_attribute_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    qualified_name: &str,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.attr_node(this, &qualified(cx, this, qualified_name)))
}

pub(crate) fn get_attribute_node_ns<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    namespace: Option<&str>,
    local_name: &str,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.attr_node_ns(this, namespace, local_name))
}

/// `setAttributeNode(attr)`, `setAttributeNodeNS(attr)`: the attribute of
/// its namespace and local name replaced (that one given back), else it
/// is added; an `InUseAttributeError` for another element's.
pub(crate) fn set_attribute_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    attr: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.set_attribute_node(this, attr)?)
}

/// `removeAttributeNode(attr)`: a `NotFoundError` for one not its.
pub(crate) fn remove_attribute_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    attr: NodeRef<'gc>,
) -> Result<NodeRef<'gc>, ApiError> {
    Ok(cx.remove_attribute_node(this, attr)?)
}

/// `createAttribute(localName)`: the name checked, lowercased in an HTML
/// document; no namespace.
pub(crate) fn create_attribute<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    local_name: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    if !names_check::is_valid_attribute_local_name(local_name) {
        return Err(ApiError::dom(ExceptionName::InvalidCharacter));
    }
    let local = if cx.is_html_document(this) {
        lowercase(local_name)
    } else {
        local_name.into()
    };
    Ok(cx.create_attr(this, QualName::local(&local), ""))
}

/// `createAttributeNS(namespace, qualifiedName)`: DOM's "validate and
/// extract" as an attribute's.
pub(crate) fn create_attribute_ns<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    namespace: Option<&str>,
    qualified_name: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    let name = names_check::validate_and_extract(
        namespace,
        qualified_name,
        names_check::NameContext::Attribute,
    )?;
    Ok(cx.create_attr(this, name, ""))
}

// --- NamedNodeMap ------------------------------------------------------------

/// `length`: how many attributes its element has (WebIDL `unsigned long`).
pub(crate) fn map_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
) -> Result<u32, ApiError> {
    let element = cx.attribute_map_element(this);
    Ok(u32::try_from(cx.attribute_count(element)).unwrap_or(u32::MAX))
}

/// `item(index)` and `map[index]`: the `Attr` of the attribute there.
pub(crate) fn map_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
    index: u32,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    let element = cx.attribute_map_element(this);
    Ok(usize::try_from(index)
        .ok()
        .and_then(|index| cx.attr_node_at(element, index)))
}

/// `getNamedItem(qualifiedName)` and `map[name]`.
pub(crate) fn get_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
    qualified_name: &str,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    get_attribute_node(cx, cx.attribute_map_element(this), qualified_name)
}

pub(crate) fn get_named_item_ns<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
    namespace: Option<&str>,
    local_name: &str,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    get_attribute_node_ns(cx, cx.attribute_map_element(this), namespace, local_name)
}

/// `setNamedItem(attr)`, `setNamedItemNS(attr)`: `setAttributeNode`'s.
pub(crate) fn set_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
    attr: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    set_attribute_node(cx, cx.attribute_map_element(this), attr)
}

/// `removeNamedItem(qualifiedName)`: its `Attr`, taken off; a
/// `NotFoundError` for a name it hasn't.
pub(crate) fn remove_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
    qualified_name: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    let element = cx.attribute_map_element(this);
    let attr = get_attribute_node(cx, element, qualified_name)?
        .ok_or_else(|| ApiError::dom(ExceptionName::NotFound))?;
    remove_attribute_node(cx, element, attr)
}

pub(crate) fn remove_named_item_ns<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NamedNodeMap>,
    namespace: Option<&str>,
    local_name: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    let element = cx.attribute_map_element(this);
    let attr = get_attribute_node_ns(cx, element, namespace, local_name)?
        .ok_or_else(|| ApiError::dom(ExceptionName::NotFound))?;
    remove_attribute_node(cx, element, attr)
}

// --- DOMParser ---------------------------------------------------------------

/// `new DOMParser()`: of the current realm's window.
pub(crate) fn construct_dom_parser<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, dom::Window>>,
) -> Result<Gc<'gc, dom::DomParser>, ApiError> {
    Ok(cx.create_dom_parser(window))
}

/// Builds a `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">`
/// element matching Blink's `XMLDocumentParser::CreateErrorMessageBlock`, used
/// by both `DOMParser.parseFromString` and XML document navigation on fatal
/// well-formedness errors.
pub(crate) fn create_parsererror_element<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    error: &html::parser::XmlParseError,
) -> NodeRef<'gc> {
    const PARSERERROR_NS: &str = "http://www.mozilla.org/newlayout/xml/parsererror.xml";
    const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";
    const HTML_NS: &str = "http://www.w3.org/1999/xhtml";

    let root = cx.create_element(
        document,
        QualName {
            namespace: Some(PARSERERROR_NS),
            prefix: None,
            local: "parsererror",
        },
    );
    cx.set_attribute_ns(
        root,
        QualName {
            namespace: Some(XMLNS_NS),
            prefix: None,
            local: "xmlns",
        },
        PARSERERROR_NS,
    );
    cx.set_attribute(
        root,
        "style",
        "display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black",
    );

    let heading = cx.create_element(
        document,
        QualName {
            namespace: Some(HTML_NS),
            prefix: None,
            local: "h3",
        },
    );
    let heading_text = cx.create_text(document, "This page contains the following errors:");
    cx.insert(heading, heading_text, None);
    cx.insert(root, heading, None);

    let details = cx.create_element(
        document,
        QualName {
            namespace: Some(HTML_NS),
            prefix: None,
            local: "div",
        },
    );
    cx.set_attribute(details, "style", "font-family:monospace;font-size:12px");
    let details_text = cx.create_text(document, &error.to_string());
    cx.insert(details, details_text, None);
    cx.insert(root, details, None);

    let footer = cx.create_element(
        document,
        QualName {
            namespace: Some(HTML_NS),
            prefix: None,
            local: "h3",
        },
    );
    let footer_text = cx.create_text(
        document,
        "Below is a rendering of the page up to the first error.",
    );
    cx.insert(footer, footer_text, None);
    cx.insert(root, footer, None);

    root
}

/// `parseFromString(string, type)` (HTML's): `text/html` parsed into a new
/// HTML document, scripting disabled and declarative shadow roots left
/// templates; XML types (`text/xml`, `application/xml`,
/// `application/xhtml+xml`, `image/svg+xml`) parsed with the strict XML 1.0 +
/// Namespaces 1.0 parser into a non-HTML `Document` (or a `<parsererror>`
/// document on any fatal error), at the URL of its window's document with
/// `characterSet == "UTF-8"` and `location == null`. Any other `type` throws a
/// `TypeError` (WebIDL's `DOMParserSupportedType` enum).
pub(crate) fn parse_from_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::DomParser>,
    string: &str,
    mime_type: &str,
) -> Result<NodeRef<'gc>, ApiError> {
    let is_html = match mime_type {
        "text/html" => true,
        "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml" => false,
        _ => {
            return Err(ApiError::type_error(format!(
                "The provided value '{mime_type}' is not a valid enum value of type DOMParserSupportedType."
            )));
        }
    };
    let window = cx.dom_parser_window(this);
    let url = window.and_then(|window| cx.document_url(cx.window_document(window)));
    let document = if is_html {
        html::parser::parse_document_safe_in(cx, window, string)
    } else {
        let doc = match html::parser::parse_xml_document_in(cx, string) {
            Ok(doc) => doc,
            Err(error) => {
                let err_doc = cx.create_document(false);
                let parsererror = create_parsererror_element(cx, err_doc, &error);
                cx.insert(err_doc, parsererror, None);
                err_doc
            }
        };
        cx.set_document_content_type(doc, mime_type);
        cx.set_document_encoding(doc, encoding_rs::UTF_8);
        cx.set_document_relevant_window(doc, window);
        doc
    };
    // Its window's document's URL and origin.
    crate::frame::commit_document(
        cx,
        document,
        url.as_ref().map(|url| url.to_str()).as_deref(),
        protocol::sandbox::SandboxFlags::NONE,
        window.map(|window| cx.window_document(window)),
    );
    Ok(document)
}

// --- XMLSerializer -----------------------------------------------------------

/// `new XMLSerializer()`.
pub(crate) fn construct_xml_serializer<'gc>(
    cx: &ApiCx<'_, 'gc>,
) -> Result<Gc<'gc, dom::XmlSerializer>, ApiError> {
    Ok(cx.create_xml_serializer())
}

/// `XMLSerializer.prototype.serializeToString(root)`: W3C DOM Parsing §3.1
/// XML serialization with `require_well_formed = false`.
pub(crate) fn serialize_to_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, dom::XmlSerializer>,
    root: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let serialized = html::parser::serialize_xml_node(cx, root, false).unwrap_or_default();
    Ok(DomStr::fresh(serialized))
}
