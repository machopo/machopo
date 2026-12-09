//! XML parser (Blink's `core/xml/parser`, `XMLDocumentParser`): `xml5ever`
//! does the tokenizing and tree construction into the same sink as HTML's
//! (`next::parse_xml_document`), for the SVG files images are made of.
//!
//! Chrome parses XML with libxml2, which stops at the first error; an SVG
//! image with one is broken. `xml5ever` follows XML5 instead, recovering
//! from errors, and machopo draws what it builds. libxml2 reads the entities a
//! DOCTYPE declares, which `xml5ever` doesn't (Illustrator writes
//! `xmlns="&ns_svg;"`), so [`prepare`] expands them first.

use std::borrow::Cow;
use std::collections::HashMap;

/// How deep entities may refer to entities (libxml2's `xmlParserMaxDepth`
/// for them, 40).
const MAX_DEPTH: usize = 40;

/// How much expanding may add to the input, past which references are left
/// as they are: what keeps an entity defined as ten of another, ten levels
/// deep ("billion laughs"), from growing without end (libxml2 stops such a
/// file with an error).
const MAX_GROWTH: usize = 1 << 20;

/// The input as libxml2 reads it before its tree is built: without a byte
/// order mark or the XML declaration (which isn't a node), and without the
/// DOCTYPE's internal subset, the general entities it declares with a value
/// expanded where content and attribute values refer to them (not in
/// comments, CDATA sections or processing instructions). External and
/// parameter entities aren't read.
/// Extracts the `encoding` pseudo-attribute label from a leading ASCII-compatible
/// XML declaration (`<?xml ... encoding="..." ?>`), skipping an optional UTF-8 BOM.
pub fn declaration_encoding(bytes: &[u8]) -> Option<String> {
    let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let after_open = rest.strip_prefix(b"<?xml")?;
    if !after_open
        .first()
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return None;
    }
    let head = after_open.get(..after_open.len().min(512))?;
    let end = head.windows(2).position(|w| w == b"?>")?;
    let decl = std::str::from_utf8(head.get(..end)?).ok()?;
    let mut cursor = decl;
    while let Some(pos) = cursor.find("encoding") {
        let before = cursor.get(..pos).unwrap_or("");
        let after = cursor.get(pos.saturating_add("encoding".len())..)?;
        let boundary_ok = before.is_empty()
            || before
                .as_bytes()
                .last()
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
        if !boundary_ok {
            cursor = after;
            continue;
        }
        let after_eq = after
            .trim_start_matches([' ', '\t', '\r', '\n'])
            .strip_prefix('=')?;
        let val = after_eq.trim_start_matches([' ', '\t', '\r', '\n']);
        let quote = val.chars().next().filter(|&c| c == '"' || c == '\'')?;
        let rest_val = val.get(1..)?;
        let close = rest_val.find(quote)?;
        let label = rest_val.get(..close)?.trim();
        return (!label.is_empty()).then(|| label.to_owned());
    }
    None
}

/// Checks XML prolog invariants required by [`crate::parser::parse_xml_document_checked_in`]
/// (no unclosed `<?xml` declaration and no misplaced `<?xml` declaration after
/// leading whitespace), then delegates to [`prepare`].
pub(crate) fn prepare_checked(input: &str) -> Option<Cow<'_, str>> {
    let rest = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let is_xml_decl = |s: &str| {
        s.strip_prefix("<?xml").is_some_and(|after| {
            after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_whitespace() || c == '?')
        })
    };
    if is_xml_decl(rest) {
        rest.split_once("?>")?;
    } else if is_xml_decl(rest.trim_start_matches([' ', '\t', '\r', '\n'])) {
        // XML 1.0 §2.8: XMLDecl may only appear at the very start of the document.
        return None;
    }
    Some(prepare(input))
}

/// Fast single-pass XML 1.0 lexical / tag-stack well-formedness check run on
/// prepared XML input before `xml5ever` builds the tree (since `xml5ever`
/// implements XML5 error recovery and silently closes open tags at EOF or
/// accepts duplicate attributes and disallowed control characters).
pub(crate) fn is_well_formed(input: &str) -> bool {
    if input.chars().any(|c| {
        matches!(c, '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}' | '\u{FFFE}' | '\u{FFFF}')
    }) {
        return false;
    }
    let mut stack: Vec<&str> = Vec::new();
    let mut seen_root = false;
    let mut rest = input;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if stack.is_empty() && rest.chars().any(|c| !matches!(c, ' ' | '\t' | '\r' | '\n')) {
                return false;
            }
            break;
        };
        let text = rest.get(..lt).unwrap_or("");
        if stack.is_empty() && text.chars().any(|c| !matches!(c, ' ' | '\t' | '\r' | '\n')) {
            return false;
        }
        if !has_valid_references(text) || text.contains("]]>") {
            return false;
        }
        rest = rest.get(lt..).unwrap_or("");
        if let Some(after) = rest.strip_prefix("<!--") {
            let Some((body, tail)) = after.split_once("-->") else {
                return false;
            };
            if body.contains("--") || body.ends_with('-') {
                return false;
            }
            rest = tail;
        } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
            if stack.is_empty() {
                return false;
            }
            let Some((_, tail)) = after.split_once("]]>") else {
                return false;
            };
            rest = tail;
        } else if let Some(after) = rest.strip_prefix("<?") {
            let Some((body, tail)) = after.split_once("?>") else {
                return false;
            };
            let target_end = body.find([' ', '\t', '\r', '\n']).unwrap_or(body.len());
            let target = body.get(..target_end).unwrap_or("");
            if target.is_empty() || target.eq_ignore_ascii_case("xml") {
                return false;
            }
            rest = tail;
        } else if let Some(after) = rest.strip_prefix("<!DOCTYPE") {
            if !stack.is_empty() || seen_root {
                return false;
            }
            let Some(end) = find_tag_end(after) else {
                return false;
            };
            rest = after.get(end.saturating_add(1)..).unwrap_or("");
        } else if let Some(after) = rest.strip_prefix("</") {
            let Some((inside, tail)) = after.split_once('>') else {
                return false;
            };
            let name = inside.trim_end_matches([' ', '\t', '\r', '\n']);
            if name.is_empty()
                || name.contains([' ', '\t', '\r', '\n', '<', '/'])
                || stack.pop() != Some(name)
            {
                return false;
            }
            rest = tail;
        } else if let Some(after) = rest.strip_prefix('<') {
            if stack.is_empty() {
                if seen_root {
                    return false;
                }
                seen_root = true;
            }
            let Some(end) = find_tag_end(after) else {
                return false;
            };
            let raw_inside = after.get(..end).unwrap_or("");
            let (inside, self_closing) = match raw_inside.strip_suffix('/') {
                Some(stripped) => (stripped, true),
                None => (raw_inside, false),
            };
            let name_end = inside.find([' ', '\t', '\r', '\n']).unwrap_or(inside.len());
            let name = inside.get(..name_end).unwrap_or("");
            if !is_xml_name(name) {
                return false;
            }
            let mut attrs_rest = inside.get(name_end..).unwrap_or("");
            let mut seen_attrs: Vec<&str> = Vec::new();
            loop {
                let had_ws = attrs_rest
                    .chars()
                    .next()
                    .is_some_and(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
                attrs_rest = attrs_rest.trim_start_matches([' ', '\t', '\r', '\n']);
                if attrs_rest.is_empty() {
                    break;
                }
                if !had_ws {
                    return false;
                }
                let Some(attr_end) = attrs_rest.find(['=', ' ', '\t', '\r', '\n']) else {
                    return false;
                };
                let attr_name = attrs_rest.get(..attr_end).unwrap_or("");
                if !is_xml_name(attr_name) || seen_attrs.contains(&attr_name) {
                    return false;
                }
                seen_attrs.push(attr_name);
                attrs_rest = attrs_rest
                    .get(attr_end..)
                    .unwrap_or("")
                    .trim_start_matches([' ', '\t', '\r', '\n']);
                let Some(after_eq) = attrs_rest.strip_prefix('=') else {
                    return false;
                };
                attrs_rest = after_eq.trim_start_matches([' ', '\t', '\r', '\n']);
                let Some(quote) = attrs_rest.chars().next().filter(|&c| c == '"' || c == '\'')
                else {
                    return false;
                };
                let val_rest = attrs_rest.get(1..).unwrap_or("");
                let Some(close) = val_rest.find(quote) else {
                    return false;
                };
                let val = val_rest.get(..close).unwrap_or("");
                if val.contains('<') || !has_valid_references(val) {
                    return false;
                }
                attrs_rest = val_rest.get(close.saturating_add(1)..).unwrap_or("");
            }
            if !self_closing {
                stack.push(name);
            }
            rest = after.get(end.saturating_add(1)..).unwrap_or("");
        } else {
            return false;
        }
    }
    seen_root && stack.is_empty()
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), c) if q == c => quote = None,
            (None, b'>') => return Some(idx),
            (None, b'<') => return None,
            _ => {}
        }
    }
    None
}

fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let start_ok = first.is_ascii_alphabetic() || matches!(first, '_' | ':') || !first.is_ascii();
    start_ok
        && chars.all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-' | '.') || !c.is_ascii()
        })
}

fn has_valid_references(text: &str) -> bool {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        let after = rest.get(amp.saturating_add(1)..).unwrap_or("");
        let Some((name, tail)) = after.split_once(';') else {
            return false;
        };
        if let Some(num) = name.strip_prefix('#') {
            let code = if let Some(hex) = num.strip_prefix('x') {
                (!hex.is_empty()).then(|| u32::from_str_radix(hex, 16).ok())
            } else {
                (!num.is_empty()).then(|| num.parse::<u32>().ok())
            };
            let Some(Some(cp)) = code else {
                return false;
            };
            let valid = matches!(
                cp,
                0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
            );
            if !valid {
                return false;
            }
        } else if !matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") {
            // Any declared internal DOCTYPE entity was already expanded by `prepare`.
            return false;
        }
        rest = tail;
    }
    true
}

pub(crate) fn prepare(input: &str) -> Cow<'_, str> {
    let mut rest = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut out = String::new();
    let mut changed = rest.len() != input.len();
    if rest.starts_with("<?xml")
        && rest[5..].starts_with(|c: char| c.is_ascii_whitespace() || c == '?')
        && let Some((_, after)) = rest.split_once("?>")
    {
        rest = after;
        changed = true;
    }
    let mut entities = HashMap::new();
    if let Some((before, doctype, after)) = split_doctype(rest) {
        out.push_str(before);
        out.push_str(&doctype.head);
        out.push('>');
        if let Some(subset) = doctype.subset {
            entities = declared_entities(subset);
        }
        rest = after;
        changed = true;
    }
    if entities.is_empty() {
        if !changed {
            return Cow::Borrowed(input);
        }
        out.push_str(rest);
        return Cow::Owned(out);
    }
    // Only compared with what is taken from it: saturating doesn't change
    // that.
    let mut budget = rest.len().saturating_add(MAX_GROWTH);
    expand(rest, &entities, &mut out, &mut budget, 0);
    Cow::Owned(out)
}

/// A DOCTYPE: what comes before its internal subset (without the closing
/// `>`), and the subset, if it has one.
struct Doctype<'a> {
    head: String,
    subset: Option<&'a str>,
}

/// The text before the DOCTYPE, the DOCTYPE, and the text after it; `None`
/// if the prolog (white space, comments and processing instructions) ends
/// without one.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "offsets into `input`, from its own `find`s and what they found: within its length"
)]
fn split_doctype(input: &str) -> Option<(&str, Doctype<'_>, &str)> {
    let mut at = 0;
    loop {
        let rest = &input[at..];
        let trimmed = rest.trim_start();
        at += rest.len() - trimmed.len();
        if trimmed.starts_with("<!--") {
            at += trimmed.find("-->")? + 3;
        } else if trimmed.starts_with("<?") {
            at += trimmed.find("?>")? + 2;
        } else if trimmed.starts_with("<!DOCTYPE") {
            break;
        } else {
            return None;
        }
    }
    let start = at;
    // To the subset's `[` or the end's `>`, past quoted literals.
    let bytes = input.as_bytes();
    let mut i = start + "<!DOCTYPE".len();
    let mut quote = None;
    while i < bytes.len() {
        match (quote, bytes[i]) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b @ (b'"' | b'\'')) => quote = Some(b),
            (None, b'>') => {
                let head = input[start..i].to_owned();
                return Some((
                    &input[..start],
                    Doctype { head, subset: None },
                    &input[i + 1..],
                ));
            }
            (None, b'[') => break,
            (None, _) => {}
        }
        i += 1;
    }
    let head = input[start..i].trim_end().to_owned();
    let subset_start = i + 1;
    let subset_end = subset_end(input, subset_start)?;
    let after = &input[subset_end + 1..];
    let close = after.find('>')?;
    Some((
        &input[..start],
        Doctype {
            head,
            subset: Some(&input[subset_start..subset_end]),
        },
        &after[close + 1..],
    ))
}

/// Where the internal subset that starts at `start` ends: its `]`, past
/// quoted literals, comments and processing instructions.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "offsets into `input`, from its own `find`s and what they found: within its length"
)]
fn subset_end(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut i = start;
    let mut quote = None;
    while i < bytes.len() {
        let rest = &input[i..];
        match quote {
            Some(q) if bytes[i] == q => quote = None,
            Some(_) => {}
            None if rest.starts_with("<!--") => {
                i += rest.find("-->")? + 3;
                continue;
            }
            None if rest.starts_with("<?") => {
                i += rest.find("?>")? + 2;
                continue;
            }
            None if bytes[i] == b'"' || bytes[i] == b'\'' => quote = Some(bytes[i]),
            None if bytes[i] == b']' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

/// The general entities `subset` declares with a value (`<!ENTITY name
/// "value">`), the first declaration of a name winning, as in XML; not
/// parameter entities (`<!ENTITY % name ...>`) or external ones (`SYSTEM`,
/// `PUBLIC`).
#[expect(
    clippy::arithmetic_side_effects,
    reason = "offsets into `subset`, from its own `find`s, past one-byte quotes: within its length"
)]
fn declared_entities(subset: &str) -> HashMap<String, String> {
    let mut entities = HashMap::new();
    let mut rest = subset;
    while let Some(at) = rest.find("<!ENTITY") {
        rest = &rest[at + "<!ENTITY".len()..];
        // A parameter entity's `%` comes where the name would, and what
        // follows it isn't a value: it isn't read.
        let declaration = rest.trim_start();
        let name_end = declaration
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(declaration.len());
        let name = &declaration[..name_end];
        let value = declaration[name_end..].trim_start();
        let Some(quote) = value.chars().next().filter(|&c| c == '"' || c == '\'') else {
            continue;
        };
        let Some(len) = value[1..].find(quote) else {
            break;
        };
        if !name.is_empty() {
            entities
                .entry(name.to_owned())
                .or_insert_with(|| value[1..1 + len].to_owned());
        }
        rest = &value[1 + len + 1..];
    }
    entities
}

/// Appends `text` to `out` with the references to `entities` expanded, their
/// values expanded in turn, `depth` levels down; markup sections that don't
/// take references (comments, CDATA sections, processing instructions) are
/// copied. A reference left as it is: one to an entity not declared, one
/// too deep, and one whose value would take more than the `budget` left.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "offsets into `text`, from its own `find`s; the budget is taken from only when \
              it holds the value; depth < MAX_DEPTH"
)]
fn expand(
    text: &str,
    entities: &HashMap<String, String>,
    out: &mut String,
    budget: &mut usize,
    depth: usize,
) {
    let mut rest = text;
    while let Some(at) = rest.find(['&', '<']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('<') {
            let end = if rest.starts_with("<!--") {
                rest.find("-->").map(|i| i + 3)
            } else if rest.starts_with("<![CDATA[") {
                rest.find("]]>").map(|i| i + 3)
            } else if rest.starts_with("<?") {
                rest.find("?>").map(|i| i + 2)
            } else {
                None
            };
            let end = end.unwrap_or(1);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let reference = rest[1..]
            .find(';')
            .map(|end| &rest[1..1 + end])
            .filter(|name| !name.is_empty());
        let value = reference.and_then(|name| entities.get(name));
        match (reference, value) {
            (Some(name), Some(value)) if depth < MAX_DEPTH && value.len() <= *budget => {
                *budget -= value.len();
                expand(value, entities, out, budget, depth + 1);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}
