//! Supported image MIME types shared between the network service, CSS
//! (`image-set()`) and the DOM (`<picture><source type>`), corresponding to
//! Chromium's `net::IsSupportedImageMimeType` and
//! `blink::MIMETypeRegistry::IsSupportedImageResourceMIMEType`.

/// Raster image MIME types machopo decodes (ASCII lowercase essences).
pub const SUPPORTED_RASTER_IMAGE_MIMES: &[&str] = &[
    "image/png",
    "image/apng",
    "image/x-png",
    "image/jpeg",
    "image/jpg",
    "image/pjpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
    "image/x-ms-bmp",
    "image/x-icon",
    "image/vnd.microsoft.icon",
];

/// Whether `mime` (a MIME essence without parameters) is a raster image format
/// machopo decodes (ASCII case-insensitive).
pub fn is_supported_raster_image_mime(mime: &str) -> bool {
    SUPPORTED_RASTER_IMAGE_MIMES
        .iter()
        .any(|supported| mime.eq_ignore_ascii_case(supported))
}

/// Whether `mime` (a MIME essence without parameters) is an image resource
/// machopo can display (`<img>`, `<picture><source type>`, CSS
/// `image-set(type())`), including `image/svg+xml` (ASCII case-insensitive).
pub fn is_supported_image_resource_mime(mime: &str) -> bool {
    is_supported_raster_image_mime(mime) || mime.eq_ignore_ascii_case("image/svg+xml")
}

/// Image MIME type for a file extension without leading dot (ASCII
/// case-insensitive), matching `net::GetMimeTypeFromFile`.
pub fn image_mime_for_extension(extension: &str) -> Option<&'static str> {
    if extension.eq_ignore_ascii_case("png") {
        Some("image/png")
    } else if extension.eq_ignore_ascii_case("apng") {
        Some("image/apng")
    } else if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") {
        Some("image/jpeg")
    } else if extension.eq_ignore_ascii_case("gif") {
        Some("image/gif")
    } else if extension.eq_ignore_ascii_case("webp") {
        Some("image/webp")
    } else if extension.eq_ignore_ascii_case("avif") {
        Some("image/avif")
    } else if extension.eq_ignore_ascii_case("bmp") {
        Some("image/bmp")
    } else if extension.eq_ignore_ascii_case("ico") {
        Some("image/x-icon")
    } else if extension.eq_ignore_ascii_case("svg") {
        Some("image/svg+xml")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_and_resource_mimes_are_ascii_case_insensitive() {
        for mime in [
            "image/png",
            "IMAGE/PNG",
            "image/apng",
            "image/x-png",
            "image/jpeg",
            "image/jpg",
            "image/pjpeg",
            "image/gif",
            "image/webp",
            "Image/WebP",
            "image/avif",
            "IMAGE/AVIF",
            "image/bmp",
            "image/x-ms-bmp",
            "image/x-icon",
            "image/vnd.microsoft.icon",
        ] {
            assert!(is_supported_raster_image_mime(mime), "{mime}");
            assert!(is_supported_image_resource_mime(mime), "{mime}");
        }
        assert!(!is_supported_raster_image_mime("image/svg+xml"));
        assert!(is_supported_image_resource_mime("image/svg+xml"));
        assert!(is_supported_image_resource_mime("IMAGE/SVG+XML"));

        for unsupported in ["", "image/tiff", "image/jxl", "image/x-nope", "text/html"] {
            assert!(
                !is_supported_raster_image_mime(unsupported),
                "{unsupported}"
            );
            assert!(
                !is_supported_image_resource_mime(unsupported),
                "{unsupported}"
            );
        }
    }

    #[test]
    fn extensions_map_to_canonical_image_mimes() {
        for (ext, expected) in [
            ("png", Some("image/png")),
            ("PNG", Some("image/png")),
            ("apng", Some("image/apng")),
            ("jpg", Some("image/jpeg")),
            ("JPEG", Some("image/jpeg")),
            ("gif", Some("image/gif")),
            ("webp", Some("image/webp")),
            ("WEBP", Some("image/webp")),
            ("avif", Some("image/avif")),
            ("AVIF", Some("image/avif")),
            ("bmp", Some("image/bmp")),
            ("ico", Some("image/x-icon")),
            ("svg", Some("image/svg+xml")),
            ("txt", None),
            ("", None),
        ] {
            assert_eq!(image_mime_for_extension(ext), expected, "{ext}");
        }
    }
}
