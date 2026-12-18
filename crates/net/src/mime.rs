//! Fallback MIME guessing when a navigation has no usable `Content-Type`
//! and file-extension mapping for `file:` loads (`Content-Type` and `nosniff`
//! header parsing live in [`site::mime`]).

/// A server sent no usable `Content-Type` on a navigation without `nosniff`.
/// Chromium sniffs the body (`net::SniffMimeType`); we only tell markup from text.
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
