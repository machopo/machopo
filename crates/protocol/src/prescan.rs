//! What a document's first bytes say before it is parsed: HTML's prescan
//! walk over its `<meta>`s (the renderer finds `<meta charset>` with it),
//! and which script engine a document's scripts are of
//! (`<meta name="script" content="wasm">`), which the browser works out
//! before it commits the document and tells the renderer
//! (`RendererMsg::CommitNavigation`). No Chromium counterpart: Chromium has
//! one engine; the nearest is the browser's own MIME sniffing of a
//! response's start (`net/base/mime_sniffer.cc`).

// The browser's UI thread reads a response's start off the network with
// this module's code: a panic in it ends every tab. Nothing here indexes.
#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        reason = "tests"
    )
)]

use serde::{Deserialize, Serialize};

/// How far `<meta charset>` and `<meta name="script">` are looked for.
pub const PRESCAN_BYTES: usize = 1024;

/// The engine a renderer's documents' scripts run in. A renderer has one,
/// made at its first document: a document of the other kind goes to
/// another renderer, as one of another site does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScriptEngineKind {
    #[default]
    JavaScript,
    /// Its scripts are wasm modules.
    Wasm,
}

impl ScriptEngineKind {
    /// The kind of a main frame's document of `mime_type` whose body starts
    /// with `start` (its first `PRESCAN_BYTES`, or more), in a renderer
    /// that has a wasm engine if `wasm_engine`: wasm for HTML that declares
    /// its scripts so; JavaScript for any other, a document that declares
    /// wasm where there is no engine for it too (its wasm scripts don't
    /// run).
    pub fn of_document(mime_type: &str, start: &[u8], wasm_engine: bool) -> Self {
        if wasm_engine && mime_type == "text/html" && declares_wasm_scripts(start) {
            Self::Wasm
        } else {
            Self::JavaScript
        }
    }
}

/// Whether a document declares its scripts wasm: a
/// `<meta name="script" content="wasm">` in its first `PRESCAN_BYTES`,
/// found as the encoding's `<meta>` is (the document's engine is chosen
/// before it is parsed). The values ASCII case-insensitively.
pub fn declares_wasm_scripts(body: &[u8]) -> bool {
    prescan_metas(body.get(..PRESCAN_BYTES).unwrap_or(body), |attributes| {
        let value = |name: &[u8]| {
            attributes
                .iter()
                .find(|(attribute, _)| attribute == name)
                .map(|(_, value)| value.as_slice())
        };
        (value(b"name") == Some(b"script") && value(b"content") == Some(b"wasm")).then_some(())
    })
    .is_some()
}

/// The walk of HTML's prescan, for any `<meta>` looked for before parsing:
/// skips comments and the attributes of other tags, and gives `found` each
/// `<meta>`'s attributes in order (lowercased name and value, as HTML's
/// "get an attribute" reads them), until it returns something.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "`i` is a position in `bytes`, moved past what was found in it: at most its length (a slice's, <= isize::MAX) and a few bytes"
)]
pub fn prescan_metas<T>(
    bytes: &[u8],
    mut found: impl FnMut(&[(Vec<u8>, Vec<u8>)]) -> Option<T>,
) -> Option<T> {
    let mut i = 0;
    while let Some(rest) = bytes.get(i..).filter(|rest| !rest.is_empty()) {
        if rest.starts_with(b"<!--") {
            // The comment ends at the first `-->`, which may share its
            // dashes with the `<!--` (`<!-->`).
            i += 2 + find(rest.get(2..)?, b"-->")? + 3;
        } else if starts_with_ignore_case(rest, b"<meta")
            && rest.get(5).is_some_and(|&b| is_space(b) || b == b'/')
        {
            i += 5;
            let mut attributes = Vec::new();
            while let Some(attribute) = attribute(bytes, &mut i) {
                attributes.push(attribute);
            }
            if let Some(result) = found(&attributes) {
                return Some(result);
            }
        } else if rest.first() == Some(&b'<')
            && match rest.get(1) {
                Some(b'/') => rest.get(2).is_some_and(u8::is_ascii_alphabetic),
                Some(b) => b.is_ascii_alphabetic(),
                None => false,
            }
        {
            // Another tag: skip its name and attributes, so a `<meta` in
            // an attribute value doesn't count.
            i += 1;
            while bytes.get(i).is_some_and(|&b| !is_space(b) && b != b'>') {
                i += 1;
            }
            while attribute(bytes, &mut i).is_some() {}
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            i += find(rest, b">")? + 1;
        } else {
            i += 1;
        }
    }
    None
}

/// HTML's "get an attribute": `(lowercased name, value)`, or `None` at the
/// end of the tag. Leaves `i` after the attribute.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "`i` steps over bytes it has read from `bytes`: at most its length (a slice's, <= isize::MAX) and one"
)]
fn attribute(bytes: &[u8], i: &mut usize) -> Option<(Vec<u8>, Vec<u8>)> {
    while bytes.get(*i).is_some_and(|&b| is_space(b) || b == b'/') {
        *i += 1;
    }
    if bytes.get(*i).is_none_or(|&b| b == b'>') {
        return None;
    }
    let mut name = Vec::new();
    loop {
        let &b = bytes.get(*i)?;
        if b == b'=' && !name.is_empty() {
            break;
        }
        if is_space(b) {
            // Spaces may come before the `=`.
            while bytes.get(*i).is_some_and(|&b| is_space(b)) {
                *i += 1;
            }
            if bytes.get(*i) != Some(&b'=') {
                return Some((name, Vec::new()));
            }
            break;
        }
        if b == b'/' || b == b'>' {
            return Some((name, Vec::new()));
        }
        name.push(b.to_ascii_lowercase());
        *i += 1;
    }
    // At the `=`.
    *i += 1;
    while bytes.get(*i).is_some_and(|&b| is_space(b)) {
        *i += 1;
    }
    let mut value = Vec::new();
    match bytes.get(*i) {
        Some(&quote @ (b'"' | b'\'')) => {
            *i += 1;
            loop {
                let &b = bytes.get(*i)?;
                *i += 1;
                if b == quote {
                    return Some((name, value));
                }
                value.push(b.to_ascii_lowercase());
            }
        }
        Some(b'>') => return Some((name, value)),
        None => return None,
        _ => {}
    }
    while let Some(&b) = bytes.get(*i) {
        if is_space(b) || b == b'>' {
            break;
        }
        value.push(b.to_ascii_lowercase());
        *i += 1;
    }
    Some((name, value))
}

/// HTML's ASCII whitespace.
fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn starts_with_ignore_case(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// Where `needle` (not empty: `windows` takes no zero) first is in
/// `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meta_declares_wasm_scripts() {
        assert!(declares_wasm_scripts(
            b"<!DOCTYPE html><meta name=script content=wasm>"
        ));
        // The values in any case; the attributes in any order, among others.
        assert!(declares_wasm_scripts(
            b"<meta charset=utf-8><META id=x CONTENT='WASM' NAME=\"Script\">"
        ));
        // Another name, another content, one of the two.
        assert!(!declares_wasm_scripts(b"<meta name=scripts content=wasm>"));
        assert!(!declares_wasm_scripts(b"<meta name=script content=js>"));
        assert!(!declares_wasm_scripts(b"<meta name=script>"));
        assert!(!declares_wasm_scripts(b"<meta content=wasm>"));
        assert!(!declares_wasm_scripts(b""));
        // An unquoted value ends at a space or `>`, not at `/`.
        assert!(!declares_wasm_scripts(b"<meta name=script content=wasm/>"));
        assert!(declares_wasm_scripts(b"<meta name=script content=wasm />"));
        // Not in a comment, nor in another tag's attribute.
        assert!(!declares_wasm_scripts(
            b"<!-- <meta name=script content=wasm> -->"
        ));
        assert!(!declares_wasm_scripts(
            b"<p title='<meta name=script content=wasm>'>"
        ));
        // Past the first 1024 bytes it doesn't count.
        let late = [&[b' '; 1024][..], b"<meta name=script content=wasm>"].concat();
        assert!(!declares_wasm_scripts(&late));
        let just = [&[b' '; 993][..], b"<meta name=script content=wasm>"].concat();
        assert_eq!(just.len(), 1024);
        assert!(declares_wasm_scripts(&just));
    }

    #[test]
    fn a_document_is_wasm_only_as_html_where_there_is_its_engine() {
        let wasm = b"<meta name=script content=wasm>";
        assert_eq!(
            ScriptEngineKind::of_document("text/html", wasm, true),
            ScriptEngineKind::Wasm
        );
        assert_eq!(
            ScriptEngineKind::of_document("text/html", wasm, false),
            ScriptEngineKind::JavaScript
        );
        assert_eq!(
            ScriptEngineKind::of_document("application/xhtml+xml", wasm, true),
            ScriptEngineKind::JavaScript
        );
        assert_eq!(
            ScriptEngineKind::of_document("text/html", b"<p>", true),
            ScriptEngineKind::JavaScript
        );
    }

    #[test]
    fn cut_short_anywhere_the_walk_ends() {
        // Every start of a document cut anywhere, as the network may: the
        // walk reads nothing past the end (the lints keep it from
        // indexing; this, from an endless loop).
        let document = b"<!--x--><!-->a<!x><?y><p a='<meta' b=c / d>\
            </p><meta   name = \"script\"  content=WASM /><meta charset=utf-8>";
        for end in 0..=document.len() {
            let mut metas = 0;
            let _: Option<()> = prescan_metas(&document[..end], |_| {
                metas += 1;
                None
            });
            assert!(metas <= 2);
        }
        assert!(declares_wasm_scripts(document));
    }
}
