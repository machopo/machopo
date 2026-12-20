//! Strict XML 1.0 (Fifth Edition) + Namespaces in XML 1.0 parser
//! (Blink's `core/xml/parser`).

pub(crate) mod char_class;
mod entities;
mod namespace;
mod parser;
mod xhtml_entities;

pub use namespace::InScopeNamespaces;
pub use parser::{
    XmlParseError, XmlParser, XmlParserState, declaration_encoding, parse_xml_document_checked_in,
    parse_xml_document_in, parse_xml_fragment_in, parse_xml_image_document,
};
