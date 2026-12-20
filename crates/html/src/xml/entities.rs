//! XML 1.0 character references, predefined entities, bounded DOCTYPE
//! internal general entities, and HTML §13.3 XHTML/MathML named entities.

use std::collections::HashMap;

use super::char_class::is_xml_char;
use super::xhtml_entities::lookup_html_entity;

/// Maximum entity expansion nesting depth (matching libxml2 `xmlParserMaxDepth`).
pub(crate) const MAX_ENTITY_DEPTH: usize = 40;

/// Maximum cumulative byte growth from internal general entity expansion
/// ("billion laughs" mitigation: 1 MiB).
pub(crate) const MAX_ENTITY_GROWTH: usize = 1 << 20;

/// HTML §13.3 "The XML parser" public identifiers for which an XML parser
/// recognizes the HTML named character references (Blink `GetXHTMLEntity`).
pub(crate) fn is_xhtml_entity_public_id(public_id: &str) -> bool {
    matches!(
        public_id,
        "-//W3C//DTD XHTML 1.0 Transitional//EN"
            | "-//W3C//DTD XHTML 1.1//EN"
            | "-//W3C//DTD XHTML 1.0 Strict//EN"
            | "-//W3C//DTD XHTML 1.0 Frameset//EN"
            | "-//W3C//DTD XHTML Basic 1.0//EN"
            | "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN"
            | "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN"
            | "-//W3C//DTD MathML 2.0//EN"
            | "-//WAPFORUM//DTD XHTML Mobile 1.0//EN"
    )
}

/// The five predefined XML 1.0 general entities (§4.6).
pub(crate) fn predefined_entity(name: &str) -> Option<&'static str> {
    match name {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        _ => None,
    }
}

/// Decodes a character reference body after `&` and before `;` (e.g. `#65` or
/// `#x41`), validating that the resulting scalar is a legal XML 1.0 `Char`.
pub(crate) fn decode_char_ref(body: &str) -> Option<char> {
    let num = body.strip_prefix('#')?;
    let cp: u32 = if let Some(hex) = num.strip_prefix('x') {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()?
    } else {
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        num.parse::<u32>().ok()?
    };
    let ch = char::from_u32(cp)?;
    is_xml_char(ch).then_some(ch)
}

/// Resolution result for an `&name;` reference in XML content or attributes.
pub(crate) enum ResolvedEntity<'a> {
    /// Literal character data (never re-parsed as markup): predefined entities
    /// and HTML §13.3 XHTML named entities.
    Literal(&'static str),
    /// User-declared internal general entity from the DOCTYPE internal subset:
    /// its replacement text may contain nested entity references or (in
    /// element content) well-balanced markup.
    Internal(&'a str),
}

/// Per-document entity declarations and expansion budget.
#[derive(Default)]
pub(crate) struct EntityTable {
    /// First-wins map of internal general entities declared in the DOCTYPE
    /// internal subset.
    internal: HashMap<String, String>,
    /// Whether the DOCTYPE carried one of the nine HTML §13.3 XHTML/MathML
    /// public identifiers.
    xhtml_entities: bool,
    /// Cumulative bytes expanded from internal general entities so far.
    expanded_bytes: usize,
}

impl EntityTable {
    /// Enables the HTML §13.3 named character reference table when the
    /// document's DOCTYPE public ID matches one of the nine standard IDs.
    pub(crate) fn enable_xhtml_entities(&mut self) {
        self.xhtml_entities = true;
    }

    /// Records an internal general entity (`<!ENTITY name "value">`); per XML
    /// 1.0 §4.2 the first declaration wins.
    pub(crate) fn declare_internal(&mut self, name: String, value: String) {
        self.internal.entry(name).or_insert(value);
    }

    /// Looks up a named entity (`&name;` without `&` and `;`).
    ///
    /// Order: predefined XML entities (always available) → DOCTYPE internal
    /// general entities → HTML §13.3 XHTML named entities (if enabled).
    pub(crate) fn lookup(&self, name: &str) -> Option<ResolvedEntity<'_>> {
        if let Some(lit) = predefined_entity(name) {
            return Some(ResolvedEntity::Literal(lit));
        }
        if let Some(val) = self.internal.get(name) {
            return Some(ResolvedEntity::Internal(val.as_str()));
        }
        if self.xhtml_entities
            && let Some(lit) = lookup_html_entity(name)
        {
            return Some(ResolvedEntity::Literal(lit));
        }
        None
    }

    /// Charges `bytes` against the entity expansion budget, returning `false`
    /// if the document exceeds [`MAX_ENTITY_GROWTH`].
    pub(crate) fn charge_growth(&mut self, bytes: usize) -> bool {
        let next = self.expanded_bytes.saturating_add(bytes);
        if next > MAX_ENTITY_GROWTH {
            return false;
        }
        self.expanded_bytes = next;
        true
    }
}

/// Expands character references inside a DOCTYPE `<!ENTITY name "value">`
/// literal (XML 1.0 §4.4.5: character references are expanded immediately at
/// declaration time; general entity references like `&other;` stay verbatim
/// until referenced; parameter entity references `%pe;` are rejected inside
/// internal-subset entity values per WFC: PEs in Internal Subset).
pub(crate) fn expand_entity_decl_value(raw: &str) -> Result<String, &'static str> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while !rest.is_empty() {
        if let Some(pos) = rest.find(['&', '%']) {
            let prefix = rest.get(..pos).unwrap_or("");
            if prefix.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in entity value");
            }
            out.push_str(prefix);
            let tail = rest.get(pos..).unwrap_or("");
            if tail.starts_with('%') {
                // XML 1.0 §2.8 WFC: PEs in Internal Subset — parameter-entity
                // references must not occur within markup declarations in the
                // internal DTD subset.
                return Err(
                    "Parameter entity reference not allowed in internal subset declaration",
                );
            }
            // Must be `&...;`.
            let after_amp = tail.get(1..).unwrap_or("");
            let Some((ref_body, after_semi)) = after_amp.split_once(';') else {
                return Err("Unterminated entity reference in entity declaration");
            };
            if ref_body.starts_with('#') {
                let ch = decode_char_ref(ref_body)
                    .ok_or("Invalid character reference in entity declaration")?;
                out.push(ch);
            } else {
                if !super::char_class::is_xml_name(ref_body) {
                    return Err("Invalid entity reference name in entity declaration");
                }
                out.push('&');
                out.push_str(ref_body);
                out.push(';');
            }
            rest = after_semi;
        } else {
            if rest.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in entity value");
            }
            out.push_str(rest);
            break;
        }
    }
    Ok(out)
}

/// Expands and normalizes an XML attribute value (XML 1.0 §3.3.3):
/// - Rejects literal `<` (both directly and inside expanded general entities).
/// - Normalizes literal `\t`, `\n`, `\r` (and whitespace inside expanded
///   general entities) to ASCII space `' '`.
/// - Expands character references (`&#...;`, `&#x...;`) WITHOUT normalizing
///   the resulting character (so `&#10;` stays `\n`).
/// - Recursively expands internal general entities with cycle, depth, and
///   cumulative growth limits.
pub(crate) fn expand_attribute_value(
    raw: &str,
    entities: &mut EntityTable,
) -> Result<String, &'static str> {
    let mut out = String::with_capacity(raw.len());
    let mut active: Vec<String> = Vec::new();
    expand_attr_inner(raw, entities, &mut active, &mut out)?;
    Ok(out)
}

fn expand_attr_inner(
    input: &str,
    entities: &mut EntityTable,
    active: &mut Vec<String>,
    out: &mut String,
) -> Result<(), &'static str> {
    let mut rest = input;
    while !rest.is_empty() {
        let mut chars = rest.char_indices();
        let Some((_, ch)) = chars.next() else {
            break;
        };
        match ch {
            '<' => return Err("Unescaped '<' not allowed in attribute value"),
            '\t' | '\n' | '\r' => {
                out.push(' ');
                rest = rest.get(1..).unwrap_or("");
            }
            '&' => {
                let after_amp = rest.get(1..).unwrap_or("");
                let Some((ref_body, after_semi)) = after_amp.split_once(';') else {
                    return Err("Unterminated reference in attribute value");
                };
                if ref_body.starts_with('#') {
                    let decoded = decode_char_ref(ref_body)
                        .ok_or("Invalid character reference in attribute value")?;
                    out.push(decoded);
                } else {
                    if !super::char_class::is_xml_name(ref_body) {
                        return Err("Invalid entity reference name in attribute value");
                    }
                    let resolved = entities
                        .lookup(ref_body)
                        .ok_or("Undeclared entity reference in attribute value")?;
                    match resolved {
                        ResolvedEntity::Literal(lit) => {
                            // Predefined entities (`&lt;`, `&amp;`, ...) and XHTML
                            // entities emit literal characters directly (Note:
                            // `&lt;` IS allowed in attribute values even though
                            // literal `<` is not!).
                            out.push_str(lit);
                        }
                        ResolvedEntity::Internal(replacement) => {
                            if active.len() >= MAX_ENTITY_DEPTH {
                                return Err("Entity expansion exceeded maximum depth");
                            }
                            if active.iter().any(|name| name == ref_body) {
                                return Err("Circular entity reference");
                            }
                            let replacement = replacement.to_owned();
                            if !entities.charge_growth(replacement.len()) {
                                return Err("Entity expansion exceeded size limit");
                            }
                            active.push(ref_body.to_owned());
                            let res = expand_attr_inner(&replacement, entities, active, out);
                            active.pop();
                            res?;
                        }
                    }
                }
                rest = after_semi;
            }
            c if !is_xml_char(c) => return Err("Invalid XML character in attribute value"),
            c => {
                out.push(c);
                rest = rest.get(c.len_utf8()..).unwrap_or("");
            }
        }
    }
    Ok(())
}
