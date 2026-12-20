//! XML 1.0 (Fifth Edition) and Namespaces in XML 1.0 (Third Edition)
//! character classes and name productions.
//!
//! Shared between the strict XML parser and the W3C DOM Parsing XML serializer.

/// XML 1.0 §2.2 `Char`:
/// `#x9 | #xA | #xD | [#x20-#xD7FF] | [#xE000-#xFFFD] | [#x10000-#x10FFFF]`.
///
/// Rust `char` already excludes UTF-16 surrogates (`0xD800..=0xDFFF`).
#[inline]
pub(crate) fn is_xml_char(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000D}'
            | '\u{0020}'..='\u{D7FF}'
            | '\u{E000}'..='\u{FFFD}'
            | '\u{10000}'..='\u{10FFFF}'
    )
}

/// XML 1.0 §2.3 `S`: `(#x20 | #x9 | #xD | #xA)+`.
#[inline]
pub(crate) fn is_xml_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// XML 1.0 §2.3 `NameStartChar`.
#[inline]
pub(crate) fn is_name_start_char(c: char) -> bool {
    matches!(
        c,
        ':' | 'A'..='Z'
            | '_'
            | 'a'..='z'
            | '\u{00C0}'..='\u{00D6}'
            | '\u{00D8}'..='\u{00F6}'
            | '\u{00F8}'..='\u{02FF}'
            | '\u{0370}'..='\u{037D}'
            | '\u{037F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}'
            | '\u{2070}'..='\u{218F}'
            | '\u{2C00}'..='\u{2FEF}'
            | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}'
            | '\u{FDF0}'..='\u{FFFD}'
            | '\u{10000}'..='\u{EFFFF}'
    )
}

/// XML 1.0 §2.3 `NameChar`.
#[inline]
pub(crate) fn is_name_char(c: char) -> bool {
    is_name_start_char(c)
        || matches!(
            c,
            '-' | '.'
                | '0'..='9'
                | '\u{00B7}'
                | '\u{0300}'..='\u{036F}'
                | '\u{203F}'..='\u{2040}'
        )
}

/// Namespaces in XML 1.0 §3 `NCNameStartChar`: `NameStartChar - ':'`.
#[inline]
pub(crate) fn is_ncname_start_char(c: char) -> bool {
    c != ':' && is_name_start_char(c)
}

/// Namespaces in XML 1.0 §3 `NCNameChar`: `NameChar - ':'`.
#[inline]
pub(crate) fn is_ncname_char(c: char) -> bool {
    c != ':' && is_name_char(c)
}

/// XML 1.0 §2.3 `Name`: `NameStartChar (NameChar)*`.
pub(crate) fn is_xml_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(is_name_start_char) && chars.all(is_name_char)
}

/// Namespaces in XML 1.0 §3 `NCName`: `NCNameStartChar (NCNameChar)*`.
pub(crate) fn is_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(is_ncname_start_char) && chars.all(is_ncname_char)
}

/// Namespaces in XML 1.0 §4 `QName`: `(NCName ':')? NCName`.
///
/// Returns `(prefix, local_name)` on success; rejects empty prefixes (`:a`),
/// trailing colons (`a:`), multiple colons (`a:b:c`), and invalid start/name
/// characters.
pub(crate) fn split_qname(s: &str) -> Option<(Option<&str>, &str)> {
    match s.split_once(':') {
        Some((prefix, local)) => {
            (is_ncname(prefix) && is_ncname(local)).then_some((Some(prefix), local))
        }
        None => is_ncname(s).then_some((None, s)),
    }
}

/// XML 1.0 §2.3 `PubidChar`:
/// `#x20 | #xD | #xA | [a-zA-Z0-9] | [-'()+,./:=?;!*#@$_%]`.
#[inline]
pub(crate) fn is_pubid_char(c: char) -> bool {
    matches!(
        c,
        ' ' | '\r'
            | '\n'
            | 'a'..='z'
            | 'A'..='Z'
            | '0'..='9'
            | '-'
            | '\''
            | '('
            | ')'
            | '+'
            | ','
            | '.'
            | '/'
            | ':'
            | '='
            | '?'
            | ';'
            | '!'
            | '*'
            | '#'
            | '@'
            | '$'
            | '_'
            | '%'
    )
}

/// XML 1.0 §2.8 `VersionNum`: `'1.' [0-9]+`.
pub(crate) fn is_version_num(s: &str) -> bool {
    s.strip_prefix("1.")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// XML 1.0 §4.3.3 `EncName`: `[A-Za-z] ([A-Za-z0-9._] | '-')*`.
pub(crate) fn is_enc_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
