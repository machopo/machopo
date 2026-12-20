//! Shared Fetch / MIME Sniffing parsers used by both the network service and
//! the renderer (Chromium's `//net/http/http_util.cc` and
//! `//services/network/public/cpp/header_util.cc`):
//!
//! - [`get_decode_and_split`] & [`split_header_values`]: Fetch §2.2.2
//!   "get, decode, and split".
//! - [`is_nosniff`]: Fetch §4.9 "determine nosniff".
//! - [`parse_mime_type`] & [`ParsedMimeType::serialize`]: MIME Sniffing §4.4
//!   and §4.6.
//! - [`extract_mime_type`] & [`extract_mime_type_from_headers`]: Fetch §2.2.5
//!   "extract a MIME type".
//!
//! All non-test code is strictly panic-free (`unwrap_used`, `expect_used`,
//! `indexing_slicing`, `panic`, `unreachable` warned): inputs come straight
//! from untrusted HTTP responses.

#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
    )
)]

/// HTTP whitespace (Fetch / Infra): HTAB, LF, CR, SP.
#[inline]
pub fn is_http_whitespace_byte(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\r' | b' ')
}

/// HTTP tab or space (Fetch / Infra): HTAB, SP.
#[inline]
pub fn is_http_tab_or_space(c: char) -> bool {
    matches!(c, '\t' | ' ')
}

/// Trims leading and trailing HTTP whitespace (`\t`, `\n`, `\r`, `' '`) only —
/// never Unicode whitespace, VT (`\x0B`), or FF (`\x0C`).
#[inline]
pub fn trim_http_whitespace(s: &str) -> &str {
    s.trim_matches(['\t', '\n', '\r', ' '])
}

/// Trims leading and trailing HTTP tab or space (`\t`, `' '`) only.
#[inline]
pub fn trim_http_tab_or_space(s: &str) -> &str {
    s.trim_matches(['\t', ' '])
}

/// RFC 9110 §5.6.2 `tchar` / MIME Sniffing §4.1 HTTP token code point.
#[inline]
pub fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Whether `s` is non-empty and consists solely of HTTP token code points.
#[inline]
pub fn is_http_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_http_token_byte)
}

/// MIME Sniffing §4.1 HTTP quoted-string token code point: HTAB, `0x20..=0x7E`,
/// or `0x80..=0xFF` (isomorphic Latin-1 bytes; rejects C0 controls, DEL, and
/// code points above U+00FF).
#[inline]
pub fn is_http_quoted_string_token_value(s: &str) -> bool {
    s.chars()
        .all(|c| matches!(c, '\t' | '\u{20}'..='\u{7E}' | '\u{80}'..='\u{FF}'))
}

/// Fetch Standard §2.2.2 "get, decode, and split" over a pre-combined header
/// value string (as produced by `Headers.get()`, joining values with `", "`).
///
/// Splits at commas outside HTTP quoted strings (keeping quoted strings and
/// backslash escapes verbatim) and strips only leading/trailing HTTP tab or
/// space (`\t`, `' '`) from each item.
pub fn split_header_values(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let mut values = Vec::new();
    let mut temp = String::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        // Step 5.1: collect code points that are not `"` or `,`.
        let seg_start = pos;
        while let Some(&b) = bytes.get(pos) {
            if b == b'"' || b == b',' {
                break;
            }
            pos = pos.saturating_add(1);
        }
        if let Some(seg) = input.get(seg_start..pos) {
            temp.push_str(seg);
        }

        // Step 5.2: if at `"`, collect an HTTP quoted string with
        // `extract-value` = false (keep quotes and escapes verbatim).
        if bytes.get(pos) == Some(&b'"') {
            let quote_start = pos;
            pos = pos.saturating_add(1);
            while let Some(&b) = bytes.get(pos) {
                if b == b'"' {
                    pos = pos.saturating_add(1);
                    break;
                }
                if b == b'\\' {
                    pos = pos.saturating_add(1);
                    if let Some(rest) = input.get(pos..)
                        && let Some(ch) = rest.chars().next()
                    {
                        pos = pos.saturating_add(ch.len_utf8());
                    }
                    continue;
                }
                if let Some(rest) = input.get(pos..)
                    && let Some(ch) = rest.chars().next()
                {
                    pos = pos.saturating_add(ch.len_utf8());
                } else {
                    break;
                }
            }
            if let Some(quoted) = input.get(quote_start..pos) {
                temp.push_str(quoted);
            }
            if pos < bytes.len() {
                continue;
            }
        }

        // Step 5.3–5.5: trim HTTP tab/space and emit the item.
        values.push(trim_http_tab_or_space(&temp).to_owned());
        temp.clear();

        // Step 5.6: advance past the `,` delimiter if present.
        if bytes.get(pos) == Some(&b',') {
            pos = pos.saturating_add(1);
        }
    }

    values
}

/// Joins header values matching `name` (ASCII case-insensitive) with `", "`
/// after Fetch header value normalization (trimming HTTP whitespace), then
/// applies [`split_header_values`] (Fetch §2.2.2 "get, decode, and split").
///
/// Returns `None` when no header named `name` is present.
pub fn get_decode_and_split(headers: &[(String, String)], name: &str) -> Option<Vec<String>> {
    let mut combined = String::new();
    let mut found = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(name) {
            if found {
                combined.push_str(", ");
            }
            combined.push_str(trim_http_whitespace(v));
            found = true;
        }
    }
    found.then(|| split_header_values(&combined))
}

/// Fetch Standard §4.9 "determine nosniff" (Chromium's
/// `ParseContentTypeOptionsHeader`): whether `headers` include an
/// `X-Content-Type-Options` header whose first split value is ASCII
/// case-insensitively `"nosniff"`.
pub fn is_nosniff(headers: &[(String, String)]) -> bool {
    get_decode_and_split(headers, "x-content-type-options")
        .and_then(|values| values.into_iter().next())
        .is_some_and(|first| first.eq_ignore_ascii_case("nosniff"))
}

/// A parsed MIME type (MIME Sniffing §4.2): lowercase `type/subtype` essence
/// and ordered `(name, value)` parameters with unique lowercase names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMimeType {
    pub essence: String,
    pub params: Vec<(String, String)>,
}

impl ParsedMimeType {
    /// Returns the value of parameter `name` (lowercase ASCII), if present.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Returns the `boundary` parameter value, if present.
    pub fn boundary(&self) -> Option<&str> {
        self.param("boundary")
    }

    /// Returns the `charset` parameter value, if present.
    pub fn charset(&self) -> Option<&str> {
        self.param("charset")
    }

    /// MIME Sniffing Standard §4.6 "serialize a MIME type".
    pub fn serialize(&self) -> String {
        let mut out = self.essence.clone();
        for (name, value) in &self.params {
            out.push(';');
            out.push_str(name);
            out.push('=');
            if value.is_empty() || !is_http_token(value) {
                out.push('"');
                for ch in value.chars() {
                    if ch == '"' || ch == '\\' {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out.push('"');
            } else {
                out.push_str(value);
            }
        }
        out
    }
}

/// MIME Sniffing Standard §4.4 "parse a MIME type".
pub fn parse_mime_type(input: &str) -> Option<ParsedMimeType> {
    let trimmed = trim_http_whitespace(input);
    let (ty, rest) = trimmed.split_once('/')?;
    if !is_http_token(ty) {
        return None;
    }
    let (subtype_raw, params_raw) = match rest.split_once(';') {
        Some((sub, params)) => (sub, params),
        None => (rest, ""),
    };
    let subtype = subtype_raw.trim_end_matches(['\t', '\n', '\r', ' ']);
    if !is_http_token(subtype) {
        return None;
    }
    let essence = format!(
        "{}/{}",
        ty.to_ascii_lowercase(),
        subtype.to_ascii_lowercase()
    );

    let mut params: Vec<(String, String)> = Vec::new();
    let bytes = params_raw.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        while bytes.get(pos).copied().is_some_and(is_http_whitespace_byte) {
            pos = pos.saturating_add(1);
        }
        let name_start = pos;
        while let Some(&b) = bytes.get(pos) {
            if b == b';' || b == b'=' {
                break;
            }
            pos = pos.saturating_add(1);
        }
        let param_name = params_raw.get(name_start..pos)?.to_ascii_lowercase();
        match bytes.get(pos).copied() {
            Some(b';') => {
                pos = pos.saturating_add(1);
                continue;
            }
            Some(b'=') => {
                pos = pos.saturating_add(1);
            }
            _ => break,
        }
        if pos >= bytes.len() {
            break;
        }
        let param_value = if bytes.get(pos) == Some(&b'"') {
            pos = pos.saturating_add(1);
            let mut val = String::new();
            while let Some(&b) = bytes.get(pos) {
                if b == b'"' {
                    pos = pos.saturating_add(1);
                    break;
                }
                if b == b'\\' {
                    pos = pos.saturating_add(1);
                    if let Some(ch) = params_raw.get(pos..).and_then(|s| s.chars().next()) {
                        val.push(ch);
                        pos = pos.saturating_add(ch.len_utf8());
                    } else {
                        val.push('\\');
                        break;
                    }
                    continue;
                }
                let ch = params_raw.get(pos..)?.chars().next()?;
                val.push(ch);
                pos = pos.saturating_add(ch.len_utf8());
            }
            while let Some(&b) = bytes.get(pos) {
                pos = pos.saturating_add(1);
                if b == b';' {
                    break;
                }
            }
            val
        } else {
            let val_start = pos;
            while let Some(&b) = bytes.get(pos) {
                if b == b';' {
                    break;
                }
                pos = pos.saturating_add(1);
            }
            let raw = params_raw.get(val_start..pos)?;
            if bytes.get(pos) == Some(&b';') {
                pos = pos.saturating_add(1);
            }
            let cleaned = raw.trim_end_matches(['\t', '\n', '\r', ' ']);
            if cleaned.is_empty() {
                continue;
            }
            cleaned.to_owned()
        };
        if is_http_token(&param_name)
            && is_http_quoted_string_token_value(&param_value)
            && !params.iter().any(|(seen, _)| seen == &param_name)
        {
            params.push((param_name, param_value));
        }
    }
    Some(ParsedMimeType { essence, params })
}

/// Fetch Standard §2.2.5 "extract a MIME type" over a list of raw
/// `Content-Type` header values (combined with `", "` and split per Fetch
/// §2.2.2).
///
/// The last valid non-`*/*` MIME type wins; when a subsequent header has the
/// same essence without a `charset` parameter, the previous `charset` is
/// preserved (step 11.4).
pub fn extract_mime_type(values: &[&str]) -> Option<ParsedMimeType> {
    if values.is_empty() {
        return None;
    }
    let mut combined = String::new();
    for (idx, v) in values.iter().enumerate() {
        if idx > 0 {
            combined.push_str(", ");
        }
        combined.push_str(trim_http_whitespace(v));
    }
    extract_mime_type_from_split(&split_header_values(&combined))
}

/// Convenience wrapper for [`extract_mime_type`] over a response's header list.
pub fn extract_mime_type_from_headers(headers: &[(String, String)]) -> Option<ParsedMimeType> {
    let split = get_decode_and_split(headers, "content-type")?;
    extract_mime_type_from_split(&split)
}

/// MIME Sniffing §4.3 JavaScript MIME type essences, ASCII case-insensitively.
pub fn is_javascript_mime_type(essence: &str) -> bool {
    const ESSENCES: &[&str] = &[
        "application/ecmascript",
        "application/javascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript",
        "text/javascript1.0",
        "text/javascript1.1",
        "text/javascript1.2",
        "text/javascript1.3",
        "text/javascript1.4",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
    ];
    ESSENCES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(essence))
}

/// MIME Sniffing §4.3 JSON MIME type essences, ASCII case-insensitively:
/// `application/json`, `text/json`, or any valid HTTP-token `*/*+json`.
pub fn is_json_mime_type(essence: &str) -> bool {
    let Some((ty, sub)) = essence.split_once('/') else {
        return false;
    };
    if !is_http_token(ty) || !is_http_token(sub) {
        return false;
    }
    ((ty.eq_ignore_ascii_case("application") || ty.eq_ignore_ascii_case("text"))
        && sub.eq_ignore_ascii_case("json"))
        || sub
            .as_bytes()
            .last_chunk::<5>()
            .is_some_and(|tail| tail.eq_ignore_ascii_case(b"+json"))
}

/// MIME Sniffing §4.3 XML MIME type essences, ASCII case-insensitively:
/// `text/xml`, `application/xml`, or any valid HTTP-token `*/*+xml`.
pub fn is_xml_mime_type(essence: &str) -> bool {
    let Some((ty, sub)) = essence.split_once('/') else {
        return false;
    };
    if !is_http_token(ty) || !is_http_token(sub) {
        return false;
    }
    ((ty.eq_ignore_ascii_case("application") || ty.eq_ignore_ascii_case("text"))
        && sub.eq_ignore_ascii_case("xml"))
        || sub
            .as_bytes()
            .last_chunk::<4>()
            .is_some_and(|tail| tail.eq_ignore_ascii_case(b"+xml"))
}

fn extract_mime_type_from_split(items: &[String]) -> Option<ParsedMimeType> {
    let mut mime_type: Option<ParsedMimeType> = None;
    let mut charset: Option<String> = None;
    for value in items {
        let Some(mut parsed) = parse_mime_type(value) else {
            continue;
        };
        if parsed.essence == "*/*" {
            continue;
        }
        let same_essence = mime_type
            .as_ref()
            .is_some_and(|prev| prev.essence == parsed.essence);
        if let Some(cs) = parsed.charset() {
            charset = Some(cs.to_owned());
        } else if same_essence && let Some(prev_cs) = charset.as_ref() {
            parsed.params.push(("charset".to_owned(), prev_cs.clone()));
        } else {
            charset = None;
        }
        mime_type = Some(parsed);
    }
    mime_type
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn nosniff_follows_fetch_get_decode_and_split_and_strict_whitespace() {
        assert!(is_nosniff(&h(&[("X-Content-Type-Options", "NOSNIFF")])));
        assert!(is_nosniff(&h(&[("x-content-type-OPTIONS", "nosniff")])));
        assert!(is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "\t nosniff \t"
        )])));
        assert!(is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "nosniff,,@#$#%%&^&^*()()11!",
        )])));
        assert!(is_nosniff(&h(&[
            ("X-Content-Type-Options", "nosniff"),
            ("X-Content-Type-Options", "no"),
        ])));
        assert!(is_nosniff(&h(&[
            ("X-Content-Type-Options", "nosniff"),
            ("X-Content-Type-Options", ""),
        ])));

        // Non-matching first values, quotes, parameters, and non-HTTP whitespace.
        assert!(!is_nosniff(&h(&[])));
        assert!(!is_nosniff(&h(&[("Content-Type-Options", "nosniff")])));
        assert!(!is_nosniff(&h(&[("X-Content-Type-Options", "")])));
        assert!(!is_nosniff(&h(&[("X-Content-Type-Options", ",nosniff")])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "@#$#%%,nosniff",
        )])));
        assert!(!is_nosniff(&h(&[
            ("X-Content-Type-Options", "no"),
            ("X-Content-Type-Options", "nosniff"),
        ])));
        assert!(!is_nosniff(&h(&[
            ("X-Content-Type-Options", ""),
            ("X-Content-Type-Options", "nosniff"),
        ])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "\"nosniFF\""
        )])));
        assert!(!is_nosniff(&h(&[("X-Content-Type-Options", "'NosniFF'")])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "nosniff;foo"
        )])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "nosniff\x0C"
        )])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "nosniff\x0B"
        )])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "nosniff\x0B,nosniff",
        )])));
        assert!(!is_nosniff(&h(&[(
            "X-Content-Type-Options",
            "\u{00A0}nosniff",
        )])));
    }

    #[test]
    fn parse_mime_type_validates_tokens_and_quoted_parameters() {
        let p = parse_mime_type("text/HTML; Charset=\"UTF-8\"").unwrap();
        assert_eq!(p.essence, "text/html");
        assert_eq!(p.charset(), Some("UTF-8"));
        assert_eq!(p.serialize(), "text/html;charset=UTF-8");

        // Semicolon inside a quoted parameter must not split out a fake charset.
        let p = parse_mime_type("text/html; foo=\"a;charset=latin1\"; charset=utf-8").unwrap();
        assert_eq!(p.param("foo"), Some("a;charset=latin1"));
        assert_eq!(p.charset(), Some("utf-8"));

        // Stray unkeyed `"` segment before `;charset=...` (WPT script-content-types).
        let p = parse_mime_type("text/javascript;\";charset=windows-1252").unwrap();
        assert_eq!(p.essence, "text/javascript");
        assert_eq!(p.charset(), Some("windows-1252"));

        // Invalid HTTP tokens and non-HTTP whitespace rejected.
        for invalid in [
            "",
            "html",
            "text /javascript",
            "text/ javascript",
            "text/plain/extra",
            "text/html(foo)",
            "\"text/javascript\"",
            "text/javascript\x0C",
            "text/javascript\x0B",
            "text/<script>",
        ] {
            assert_eq!(parse_mime_type(invalid), None, "should reject {invalid:?}");
        }
    }

    #[test]
    fn extract_mime_type_matches_fetch_content_type_vectors() {
        // Basic precedence and charset inheritance across same essence.
        let p = extract_mime_type(&["text/plain;charset=gbk", "text/plain"]).unwrap();
        assert_eq!(p.serialize(), "text/plain;charset=gbk");

        let p = extract_mime_type(&["text/plain;charset=gbk", "text/html"]).unwrap();
        assert_eq!(p.serialize(), "text/html");
        assert_eq!(p.charset(), None);

        // `*/*` is ignored without clearing prior essence or charset.
        let p = extract_mime_type(&["text/plain", "*/*;charset=gbk"]).unwrap();
        assert_eq!(p.serialize(), "text/plain");

        // Invalid value between two same-essence values preserves prior charset.
        let p = extract_mime_type(&[
            "text/javascript;charset=windows-1252",
            "error",
            "text/javascript",
        ])
        .unwrap();
        assert_eq!(p.serialize(), "text/javascript;charset=windows-1252");

        // Different valid essence between two same-essence values clears charset,
        // and a repeated subsequent different essence must not inherit the old charset.
        let p = extract_mime_type(&[
            "text/javascript;charset=windows-1252",
            "x/x",
            "text/javascript",
        ])
        .unwrap();
        assert_eq!(p.serialize(), "text/javascript");
        let p = extract_mime_type(&["text/javascript;charset=windows-1252", "x/x", "x/x"]).unwrap();
        assert_eq!(p.serialize(), "x/x");
        assert_eq!(p.charset(), None);

        // Quoted strings spanning across separate header lines (WPT content-types.json).
        let p = extract_mime_type(&["text/html;x=\"", "text/plain"]).unwrap();
        assert_eq!(p.serialize(), "text/html;x=\", text/plain\"");

        let p =
            extract_mime_type(&["text/html;\"", "\\\"", "text/plain", "\";charset=GBK"]).unwrap();
        assert_eq!(p.serialize(), "text/html;charset=GBK");

        let p = extract_mime_type(&["text/html;\"", "\"", "text/plain"]).unwrap();
        assert_eq!(p.serialize(), "text/plain");

        let p = extract_mime_type(&["text/html;charset=gbk", "text/html;x=\",text/plain"]).unwrap();
        assert_eq!(p.serialize(), "text/html;x=\",text/plain\";charset=gbk");

        // Comma-combined single header line.
        let p = extract_mime_type_from_headers(&h(&[(
            "Content-Type",
            "text/plain, text/event-stream",
        )]))
        .unwrap();
        assert_eq!(p.essence, "text/event-stream");
    }

    #[test]
    fn json_mime_type_matches_mime_sniffing_spec() {
        for valid in [
            "application/json",
            "APPLICATION/JSON",
            "text/json",
            "Text/Json",
            "text/html+json",
            "image/svg+json",
            "application/vnd.api+json",
            "text/html+xml+json",
            "application/+JSON",
        ] {
            assert!(is_json_mime_type(valid), "expected valid: {valid}");
        }
        for invalid in [
            "",
            "application/json+protobuf",
            "text/x-json",
            "text/json+blah",
            "application/blahjson",
            "image/json",
            "text+json",
            "json+json",
            "text/json/json+json",
            "text/html;+json",
            "text/html+json+xml",
            "text/javascript",
            "/vnd.api+json",
            "application/vnd api+json",
            "application/vnd\"api\"+json",
            "application/\x00vnd+json",
        ] {
            assert!(!is_json_mime_type(invalid), "expected invalid: {invalid}");
        }
    }

    #[test]
    fn xml_mime_type_matches_mime_sniffing_spec() {
        for valid in [
            "text/xml",
            "TEXT/XML",
            "application/xml",
            "Application/Xml",
            "application/xhtml+xml",
            "image/svg+xml",
            "application/rss+xml",
            "application/atom+xml",
            "text/html+json+xml",
            "application/+XML",
        ] {
            assert!(is_xml_mime_type(valid), "expected valid: {valid}");
        }
        for invalid in [
            "",
            "text/html",
            "application/xml+json",
            "text/x-xml",
            "application/blahxml",
            "image/xml",
            "text+xml",
            "xml+xml",
            "text/xml/xml+xml",
            "text/html;+xml",
            "text/xml; charset=utf-8",
            "/svg+xml",
            "image/svg +xml",
            "image/svg\"xml\"+xml",
            "image/\x00svg+xml",
        ] {
            assert!(!is_xml_mime_type(invalid), "expected invalid: {invalid}");
        }
    }
}
