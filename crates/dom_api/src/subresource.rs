//! A subresource's response as its host hands it to the engine's side
//! (the network service's, filtered for its request's origin; the host's
//! own type is its transport's), and what HTML takes of it for each kind:
//! a classic script's text, a module's, a wasm component's bytes, a
//! sheet's text. Each is none for a failed load (a network error, a CORS
//! failure) or a response of no use, which the DOM notes as failed by
//! what `failed_url` names it.

/// A response that came.
pub struct SubresourceResponse<'a> {
    pub status: u16,
    /// Its MIME type's essence.
    pub mime_type: &'a str,
    /// Its MIME type's `charset`, if it says one.
    pub charset: Option<&'a str>,
    /// Where it came from, after redirects.
    pub url: &'a str,
    /// Another origin's, fetched `no-cors`: script may read nothing of it
    /// (a script's errors muted, a sheet's rules unreadable).
    pub opaque: bool,
    /// Whether the response carries `X-Content-Type-Options: nosniff`
    /// (Fetch §4.9 "determine nosniff").
    pub nosniff: bool,
    pub body: &'a [u8],
    /// Parsed `Referrer-Policy` HTTP response header, if present and valid.
    pub referrer_policy: Option<protocol::network::ReferrerPolicy>,
    /// `protocol::network::ResponseHead::fresh_until`.
    pub fresh_until: Option<i64>,
}

/// A response, or a load that failed, named (`Err`) by the URL asked for,
/// else its error's detail.
pub type SubresourceResult<'a> = Result<SubresourceResponse<'a>, &'a str>;

/// What a subresource that failed (or was of no use) is named by, in its
/// document's failed loads (`Cx::note_load_failed`): where its response
/// came from, or what the failure is named by.
#[must_use]
pub fn failed_url(result: &SubresourceResult<'_>) -> String {
    match result {
        Ok(response) => response.url.to_owned(),
        Err(name) => (*name).to_owned(),
    }
}

/// Whether a response of MIME type `essence` is blocked as a script
/// (Blink's `AllowedByNosniff::MimeTypeAsScript`: `image/`, `audio/`,
/// `video/`, `text/csv`).
#[must_use]
pub fn is_blocked_as_script(essence: &str) -> bool {
    ["image/", "audio/", "video/"]
        .iter()
        .any(|prefix| essence.starts_with(prefix))
        || essence == "text/csv"
}

/// Converts a [`site::sri::HashAlgorithm`] to [`webcrypto::HashAlgorithm`].
const fn webcrypto_algorithm(algorithm: site::sri::HashAlgorithm) -> webcrypto::HashAlgorithm {
    match algorithm {
        site::sri::HashAlgorithm::Sha256 => webcrypto::HashAlgorithm::Sha256,
        site::sri::HashAlgorithm::Sha384 => webcrypto::HashAlgorithm::Sha384,
        site::sri::HashAlgorithm::Sha512 => webcrypto::HashAlgorithm::Sha512,
    }
}

/// Verifies `bytes` against W3C Subresource Integrity `integrity` metadata
/// (shared between subresource elements and `fetch()`). Empty or
/// unrecognized-only metadata passes without hashing; opaque responses fail
/// with [`site::sri::IntegrityFailure::Ineligible`].
pub fn verify_integrity(
    bytes: &[u8],
    opaque: bool,
    integrity: &str,
) -> Result<(), site::sri::IntegrityFailure> {
    if integrity.is_empty() {
        return Ok(());
    }
    let metadata = site::sri::parse_metadata(integrity);
    site::sri::check_integrity(&metadata, opaque, |algorithm| {
        webcrypto::digest(webcrypto_algorithm(algorithm), bytes)
    })
}

/// Verifies `response` against `integrity`, returning a Chromium-formatted
/// console error message when blocked.
fn check_subresource_integrity(
    response: &SubresourceResponse<'_>,
    integrity: &str,
) -> Result<(), String> {
    verify_integrity(response.body, response.opaque, integrity)
        .map_err(|failure| site::sri::console_error_message(response.url, &failure))
}

/// A classic script's response as HTML's "fetch a classic script", Fetch's
/// "should response to request be blocked due to nosniff?" and W3C SRI take
/// it: `Ok(None)` for a failed load, a status that isn't ok, a MIME type no
/// script is (`is_blocked_as_script`), or a non-JavaScript MIME type under
/// `nosniff`; `Err(console_message)` when blocked by Subresource Integrity;
/// else its text decoded (a BOM, the response's charset, the `charset`
/// attribute's label, the document's encoding, in that order), its URL after
/// redirects, and whether its errors are muted (another origin's, `no-cors`).
pub fn script_loaded(
    result: &SubresourceResult<'_>,
    charset: Option<&str>,
    document_encoding: &'static encoding_rs::Encoding,
    integrity: &str,
) -> Result<Option<dom::LoadedScript>, String> {
    let Ok(response) = result.as_ref() else {
        return Ok(None);
    };
    if !(200..300).contains(&response.status)
        || is_blocked_as_script(response.mime_type)
        || (response.nosniff && !crate::is_javascript_mime_type(response.mime_type))
    {
        return Ok(None);
    }
    check_subresource_integrity(response, integrity)?;
    let fallback = charset
        .and_then(|label| encoding_rs::Encoding::for_label(label.trim().as_bytes()))
        .unwrap_or(document_encoding);
    Ok(Some(dom::LoadedScript {
        source: crate::encoding::decode_script(response.charset, response.body, fallback),
        url: response.url.to_owned(),
        muted: response.opaque,
    }))
}

/// A wasm script's response: `Ok(None)` for a failed load, a status that
/// isn't ok, or a MIME type that isn't `application/wasm` (as
/// `WebAssembly.compileStreaming` asks); `Err(console_message)` when blocked
/// by Subresource Integrity; else its bytes and its URL after redirects.
pub fn wasm_loaded(
    result: &SubresourceResult<'_>,
    integrity: &str,
) -> Result<Option<(Vec<u8>, String)>, String> {
    let Ok(response) = result.as_ref() else {
        return Ok(None);
    };
    if !(200..300).contains(&response.status) || response.mime_type != "application/wasm" {
        return Ok(None);
    }
    check_subresource_integrity(response, integrity)?;
    Ok(Some((response.body.to_vec(), response.url.to_owned())))
}

/// A module's response as HTML's "fetch a single module script" and W3C SRI
/// take it: `Ok(None)` for a failed load, a status that isn't ok, or a MIME
/// type that doesn't match `module_type` (JavaScript essence, MIME Sniffing
/// §4.3 JSON MIME type, or strict `text/css`); `Err(console_message)` when
/// blocked by Subresource Integrity; else its text, decoded as UTF-8 with only
/// a leading UTF-8 BOM stripped, and its URL after redirects (its base URL).
pub fn module_loaded(
    result: &SubresourceResult<'_>,
    integrity: &str,
    module_type: dom::ModuleType,
) -> Result<Option<crate::module::FetchedModule>, String> {
    let Ok(response) = result.as_ref() else {
        return Ok(None);
    };
    let mime_ok = match module_type {
        dom::ModuleType::JavaScript => crate::is_javascript_mime_type(response.mime_type),
        dom::ModuleType::Json => site::mime::is_json_mime_type(response.mime_type),
        dom::ModuleType::Css => response.mime_type.eq_ignore_ascii_case("text/css"),
    };
    if !(200..300).contains(&response.status) || !mime_ok {
        return Ok(None);
    }
    check_subresource_integrity(response, integrity)?;
    let (source, _) = encoding_rs::UTF_8.decode_with_bom_removal(response.body);
    let Ok(url) = url::Url::parse(response.url) else {
        return Ok(None);
    };
    Ok(Some(crate::module::FetchedModule {
        url,
        source: source.into_owned(),
        referrer_policy: response.referrer_policy,
    }))
}

/// A sheet's text and the encoding it was in (`decode_stylesheet`, that of
/// its environment `environment_encoding`): `Ok(None)` for a failed load, an error status, or a MIME type
/// that isn't `text/css` unless the document is in quirks mode and the
/// response is CORS-same-origin (`!opaque`) without
/// `X-Content-Type-Options: nosniff` (HTML "link type `stylesheet`" and
/// Fetch §4.9); `Err(console_message)` when blocked by Subresource Integrity.
pub fn stylesheet_text(
    result: &SubresourceResult<'_>,
    quirks: bool,
    environment_encoding: &'static encoding_rs::Encoding,
    integrity: &str,
) -> Result<Option<(String, &'static encoding_rs::Encoding)>, String> {
    let Ok(response) = result.as_ref() else {
        return Ok(None);
    };
    let quirks_fallback = quirks && !response.opaque && !response.nosniff;
    if !(200..300).contains(&response.status)
        || (response.mime_type != "text/css" && !quirks_fallback)
    {
        return Ok(None);
    }
    check_subresource_integrity(response, integrity)?;
    Ok(Some(crate::encoding::decode_stylesheet(
        response.charset,
        response.body,
        environment_encoding,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response<'a>(
        status: u16,
        mime_type: &'a str,
        opaque: bool,
        nosniff: bool,
    ) -> SubresourceResult<'a> {
        Ok(SubresourceResponse {
            status,
            mime_type,
            charset: None,
            url: "https://a.test/res",
            opaque,
            nosniff,
            body: b"body{}",
            referrer_policy: None,
            fresh_until: None,
        })
    }

    #[test]
    fn script_loaded_enforces_nosniff_and_blocked_mime_types() {
        // Without nosniff, non-blocked types run while image/audio/video/csv are rejected.
        assert!(
            script_loaded(
                &response(200, "text/plain", false, false),
                None,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_some()
        );
        assert!(
            script_loaded(
                &response(200, "", false, false),
                None,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_some()
        );
        for blocked in ["image/png", "audio/mpeg", "video/mp4", "text/csv"] {
            assert!(
                script_loaded(
                    &response(200, blocked, false, false),
                    None,
                    encoding_rs::UTF_8,
                    ""
                )
                .unwrap()
                .is_none(),
                "{blocked}"
            );
        }

        // Under nosniff, only JavaScript MIME types execute.
        for rejected in ["", "text/plain", "text/html", "application/json", "x/x"] {
            assert!(
                script_loaded(
                    &response(200, rejected, false, true),
                    None,
                    encoding_rs::UTF_8,
                    ""
                )
                .unwrap()
                .is_none(),
                "{rejected}"
            );
        }
        for allowed in [
            "text/javascript",
            "application/javascript",
            "text/ecmascript",
        ] {
            assert!(
                script_loaded(
                    &response(200, allowed, false, true),
                    None,
                    encoding_rs::UTF_8,
                    ""
                )
                .unwrap()
                .is_some(),
                "{allowed}"
            );
        }
    }

    #[test]
    fn stylesheet_text_enforces_nosniff_and_quirks_cors_same_origin() {
        // Standards mode always requires text/css.
        assert!(
            stylesheet_text(
                &response(200, "text/css", false, false),
                false,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_some()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/plain", false, false),
                false,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_none()
        );

        // Quirks mode allows non-text/css only when CORS-same-origin (!opaque) and !nosniff.
        assert!(
            stylesheet_text(
                &response(200, "text/plain", false, false),
                true,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_some()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/plain", true, false),
                true,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_none()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/plain", false, true),
                true,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_none()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/css", false, true),
                true,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_some()
        );
        assert!(
            stylesheet_text(
                &response(404, "text/css", false, false),
                true,
                encoding_rs::UTF_8,
                ""
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn subresource_integrity_checks_hash_strength_and_opacity() {
        use base64::Engine as _;

        let body = b"body{}";
        let sha256 = format!(
            "sha256-{}",
            base64::engine::general_purpose::STANDARD
                .encode(webcrypto::digest(webcrypto::HashAlgorithm::Sha256, body))
        );
        let sha512 = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD
                .encode(webcrypto::digest(webcrypto::HashAlgorithm::Sha512, body))
        );

        // Matching hash succeeds on script, module, wasm, and stylesheet.
        assert!(
            script_loaded(
                &response(200, "text/javascript", false, false),
                None,
                encoding_rs::UTF_8,
                &sha256
            )
            .unwrap()
            .is_some()
        );
        assert!(
            module_loaded(
                &response(200, "text/javascript", false, false),
                &sha512,
                dom::ModuleType::JavaScript
            )
            .unwrap()
            .is_some()
        );
        assert!(
            module_loaded(
                &response(200, "application/json", false, false),
                &sha512,
                dom::ModuleType::Json
            )
            .unwrap()
            .is_some()
        );
        assert!(
            module_loaded(
                &response(200, "application/vnd.api+json", false, false),
                "",
                dom::ModuleType::Json
            )
            .unwrap()
            .is_some()
        );
        assert!(
            module_loaded(
                &response(200, "text/javascript", false, false),
                "",
                dom::ModuleType::Json
            )
            .unwrap()
            .is_none()
        );
        assert!(
            module_loaded(
                &response(200, "text/css", false, false),
                &sha512,
                dom::ModuleType::Css
            )
            .unwrap()
            .is_some()
        );
        assert!(
            module_loaded(
                &response(200, "application/css", false, false),
                "",
                dom::ModuleType::Css
            )
            .unwrap()
            .is_none()
        );
        assert!(
            wasm_loaded(&response(200, "application/wasm", false, false), &sha256)
                .unwrap()
                .is_some()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/css", false, false),
                false,
                encoding_rs::UTF_8,
                &sha256
            )
            .unwrap()
            .is_some()
        );

        // Mismatch and opaque responses return descriptive console error messages.
        let mismatch = script_loaded(
            &response(200, "text/javascript", false, false),
            None,
            encoding_rs::UTF_8,
            "sha256-deadbeef",
        )
        .unwrap_err();
        assert!(mismatch.contains("Failed to find a valid digest"));

        let wasm_mismatch = wasm_loaded(
            &response(200, "application/wasm", false, false),
            "sha256-deadbeef",
        )
        .unwrap_err();
        assert!(wasm_mismatch.contains("Failed to find a valid digest"));
        assert!(wasm_loaded(&response(200, "application/wasm", true, false), &sha256).is_err());

        let opaque = stylesheet_text(
            &response(200, "text/css", true, false),
            false,
            encoding_rs::UTF_8,
            &sha256,
        )
        .unwrap_err();
        assert!(opaque.contains("requires the request to be CORS enabled"));

        // Strongest algorithm mismatch overrides weaker algorithm match.
        let stronger_bad = format!("{sha256} sha512-deadbeef");
        assert!(
            module_loaded(
                &response(200, "text/javascript", false, false),
                &stronger_bad,
                dom::ModuleType::JavaScript
            )
            .is_err()
        );

        // Unknown / malformed integrity metadata passes even on opaque responses.
        assert!(
            script_loaded(
                &response(200, "text/javascript", true, false),
                None,
                encoding_rs::UTF_8,
                "foo666-abc sha256-..."
            )
            .unwrap()
            .is_some()
        );
    }
}
