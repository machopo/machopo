//! MIME types: parsing `Content-Type`, and guessing when there is none.

/// `text/HTML; Charset="UTF-8"` -> `("text/html", Some("UTF-8"))`. `None`
/// if there is no `type/subtype` essence.
pub(crate) fn parse_content_type(value: &str) -> Option<(String, Option<String>)> {
    let mut parts = value.split(';');
    let essence = parts.next()?.trim().to_ascii_lowercase();
    let (kind, subtype) = essence.split_once('/')?;
    if kind.is_empty() || subtype.is_empty() || essence.contains(char::is_whitespace) {
        return None;
    }
    let charset = parts.find_map(|param| {
        let (name, value) = param.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        let value = value.trim().trim_matches('"').trim();
        (!value.is_empty()).then(|| value.to_owned())
    });
    Some((essence, charset))
}

/// A header's value split at its commas, but those in a quoted string
/// (Fetch's "get, decode, and split"), each part trimmed.
pub(crate) fn split_header_values(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(value[start..i].trim());
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "i is the index of a byte of the string, below its length"
                )]
                {
                    start = i + 1;
                }
            }
            _ => {}
        }
    }
    parts.push(value[start..].trim());
    parts
}

/// A server sent no usable `Content-Type`. Chromium sniffs the body
/// (`net::SniffMimeType`); we only tell markup from text.
pub(crate) fn sniff(body: &[u8]) -> &'static str {
    let start = body.trim_ascii_start();
    if start.starts_with(b"<") {
        "text/html"
    } else {
        "text/plain"
    }
}

/// By file extension, as `net::GetMimeTypeFromFile` does.
pub(crate) fn for_extension(extension: Option<&str>) -> &'static str {
    if let Some(ext) = extension
        && let Some(image_mime) = site::image_mime::image_mime_for_extension(ext)
    {
        return image_mime;
    }
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html",
        Some("xht" | "xhtml") => "application/xhtml+xml",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("wasm") => "application/wasm",
        _ => "text/plain",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type() {
        assert_eq!(
            parse_content_type("text/HTML; Charset=\"UTF-8\""),
            Some(("text/html".into(), Some("UTF-8".into())))
        );
        assert_eq!(
            parse_content_type("text/css;foo=bar; charset=windows-1252"),
            Some(("text/css".into(), Some("windows-1252".into())))
        );
        assert_eq!(
            parse_content_type("image/png"),
            Some(("image/png".into(), None))
        );
        assert_eq!(parse_content_type("html"), None);
        assert_eq!(parse_content_type(""), None);
        assert_eq!(parse_content_type("text /html"), None);
    }

    #[test]
    fn header_values_split_outside_quotes() {
        assert_eq!(
            split_header_values(r#"a/b; c="d,\"e,", f/g ,h"#),
            [r#"a/b; c="d,\"e,""#, "f/g", "h"]
        );
        assert_eq!(split_header_values(""), [""]);
    }

    #[test]
    fn sniffing_and_extensions() {
        assert_eq!(sniff(b"  \n<!DOCTYPE html>"), "text/html");
        assert_eq!(sniff(b"hello"), "text/plain");
        assert_eq!(for_extension(Some("HTM")), "text/html");
        assert_eq!(for_extension(Some("css")), "text/css");
        assert_eq!(for_extension(Some("wasm")), "application/wasm");
        assert_eq!(for_extension(Some("webp")), "image/webp");
        assert_eq!(for_extension(Some("avif")), "image/avif");
        assert_eq!(for_extension(Some("bmp")), "image/bmp");
        assert_eq!(for_extension(Some("ico")), "image/x-icon");
        assert_eq!(for_extension(Some("apng")), "image/apng");
        assert_eq!(for_extension(None), "text/plain");
    }
}
