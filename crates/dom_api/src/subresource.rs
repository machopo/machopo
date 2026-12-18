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

/// A classic script's response as HTML's "fetch a classic script" and Fetch's
/// "should response to request be blocked due to nosniff?" take it: none for
/// a failed load, a status that isn't ok, a MIME type no script is
/// (`is_blocked_as_script`), or a non-JavaScript MIME type under `nosniff`;
/// else its text decoded (a BOM, the response's charset, the `charset`
/// attribute's label, the document's encoding, in that order), its URL after
/// redirects, and whether its errors are muted (another origin's, `no-cors`).
#[must_use]
pub fn script_loaded(
    result: &SubresourceResult<'_>,
    charset: Option<&str>,
    document_encoding: &'static encoding_rs::Encoding,
) -> Option<dom::LoadedScript> {
    let response = result.as_ref().ok()?;
    if !(200..300).contains(&response.status)
        || is_blocked_as_script(response.mime_type)
        || (response.nosniff && !crate::is_javascript_mime_type(response.mime_type))
    {
        return None;
    }
    let fallback = charset
        .and_then(|label| encoding_rs::Encoding::for_label(label.trim().as_bytes()))
        .unwrap_or(document_encoding);
    Some(dom::LoadedScript {
        source: crate::encoding::decode_script(response.charset, response.body, fallback),
        url: response.url.to_owned(),
        muted: response.opaque,
    })
}

/// A wasm script's response: none for a failed load, a status that isn't
/// ok, or a MIME type that isn't `application/wasm` (as
/// `WebAssembly.compileStreaming` asks); else its bytes and its URL after
/// redirects.
#[must_use]
pub fn wasm_loaded(result: &SubresourceResult<'_>) -> Option<(Vec<u8>, String)> {
    let response = result.as_ref().ok()?;
    if !(200..300).contains(&response.status) || response.mime_type != "application/wasm" {
        return None;
    }
    Some((response.body.to_vec(), response.url.to_owned()))
}

/// A module's response as HTML's "fetch a single module script" takes it:
/// none for a failed load, a status that isn't ok, or a MIME type that
/// isn't JavaScript's; else its text, UTF-8, and its URL after redirects
/// (its base URL).
#[must_use]
pub fn module_loaded(result: &SubresourceResult<'_>) -> Option<crate::module::FetchedModule> {
    let response = result.as_ref().ok()?;
    if !(200..300).contains(&response.status) || !crate::is_javascript_mime_type(response.mime_type)
    {
        return None;
    }
    let (source, _) = encoding_rs::UTF_8.decode_with_bom_removal(response.body);
    Some(crate::module::FetchedModule {
        url: url::Url::parse(response.url).ok()?,
        source: source.into_owned(),
        referrer_policy: response.referrer_policy,
    })
}

/// A sheet's text, decoded (a BOM, the response's charset, the document's
/// encoding): none for a failed load, an error status, or a MIME type that
/// isn't `text/css` unless the document is in quirks mode and the response is
/// CORS-same-origin (`!opaque`) without `X-Content-Type-Options: nosniff`
/// (HTML "link type `stylesheet`" and Fetch §4.9).
#[must_use]
pub fn stylesheet_text(
    result: &SubresourceResult<'_>,
    quirks: bool,
    document_encoding: &'static encoding_rs::Encoding,
) -> Option<String> {
    let response = result.as_ref().ok()?;
    let quirks_fallback = quirks && !response.opaque && !response.nosniff;
    if !(200..300).contains(&response.status)
        || (response.mime_type != "text/css" && !quirks_fallback)
    {
        return None;
    }
    Some(crate::encoding::decode_stylesheet(
        response.charset,
        response.body,
        document_encoding,
    ))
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
        })
    }

    #[test]
    fn script_loaded_enforces_nosniff_and_blocked_mime_types() {
        // Without nosniff, non-blocked types run while image/audio/video/csv are rejected.
        assert!(
            script_loaded(
                &response(200, "text/plain", false, false),
                None,
                encoding_rs::UTF_8
            )
            .is_some()
        );
        assert!(
            script_loaded(&response(200, "", false, false), None, encoding_rs::UTF_8).is_some()
        );
        for blocked in ["image/png", "audio/mpeg", "video/mp4", "text/csv"] {
            assert!(
                script_loaded(
                    &response(200, blocked, false, false),
                    None,
                    encoding_rs::UTF_8
                )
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
                    encoding_rs::UTF_8
                )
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
                    encoding_rs::UTF_8
                )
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
                encoding_rs::UTF_8
            )
            .is_some()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/plain", false, false),
                false,
                encoding_rs::UTF_8
            )
            .is_none()
        );

        // Quirks mode allows non-text/css only when CORS-same-origin (!opaque) and !nosniff.
        assert!(
            stylesheet_text(
                &response(200, "text/plain", false, false),
                true,
                encoding_rs::UTF_8
            )
            .is_some()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/plain", true, false),
                true,
                encoding_rs::UTF_8
            )
            .is_none()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/plain", false, true),
                true,
                encoding_rs::UTF_8
            )
            .is_none()
        );
        assert!(
            stylesheet_text(
                &response(200, "text/css", false, true),
                true,
                encoding_rs::UTF_8
            )
            .is_some()
        );
        assert!(
            stylesheet_text(
                &response(404, "text/css", false, false),
                true,
                encoding_rs::UTF_8
            )
            .is_none()
        );
    }
}
