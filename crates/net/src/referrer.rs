//! `Referrer-Policy` header parsing and per-hop `Referer` calculation (W3C
//! Referrer Policy §8, Chromium's `net::URLRequestJob::ComputeReferrerForPolicy`
//! and `URLRequest::SetReferrer`).

use protocol::network::ReferrerPolicy;
use url::Url;

/// Maximum serialized byte length of a full referrer URL before it is truncated
/// to its origin (W3C Referrer Policy §8.3 step 6; Chromium's
/// `kMaxReferrerLength`).
pub const MAX_REFERRER_LENGTH: usize = 4096;

/// Parses a `Referrer-Policy` response header list (W3C Referrer Policy §8.1):
/// splits every `Referrer-Policy` field value on `,`, trims HTTP whitespace,
/// ignores empty or unrecognized tokens, and returns the **last** valid policy.
/// Returns `None` if no valid token is present so callers preserve any existing
/// policy.
pub fn parse_header(headers: &[(String, String)]) -> Option<ReferrerPolicy> {
    let mut parsed = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("referrer-policy") {
            continue;
        }
        for part in value.split(',') {
            let token = part.trim_matches(|ch: char| matches!(ch, '\t' | '\n' | '\r' | ' '));
            if let Some(policy) = ReferrerPolicy::parse_token(token) {
                parsed = Some(policy);
            }
        }
    }
    parsed
}

/// Strips `url` for use as a referrer (W3C Referrer Policy §8.4):
/// - returns `None` for non-HTTP(S) schemes (including local `about:`, `blob:`,
///   `data:`, and `file:`),
/// - clears username, password, and fragment, and
/// - serializes `origin + "/"` when `origin_only` is `true`.
pub fn strip_url(url: &Url, origin_only: bool) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let origin = url.origin();
    if !origin.is_tuple() {
        return None;
    }
    if origin_only {
        return Some(format!("{}/", origin.ascii_serialization()));
    }
    let mut stripped = url.clone();
    let _ = stripped.set_username("");
    let _ = stripped.set_password(None);
    stripped.set_fragment(None);
    Some(stripped.into())
}

/// Determines the `Referer` header value to send from candidate `source` URL to
/// `target` URL under `policy` (W3C Referrer Policy §8.3).
///
/// [`ReferrerPolicy::Default`] resolves to
/// [`ReferrerPolicy::StrictOriginWhenCrossOrigin`]. Full URLs longer than
/// [`MAX_REFERRER_LENGTH`] bytes after stripping fall back to their origin.
pub fn determine_referrer(source: &Url, target: &Url, policy: ReferrerPolicy) -> Option<String> {
    let policy = policy.effective();
    if policy == ReferrerPolicy::NoReferrer {
        return None;
    }
    let referrer_origin = strip_url(source, true)?;
    let mut referrer_url = strip_url(source, false)?;
    if referrer_url.len() > MAX_REFERRER_LENGTH {
        referrer_url.clone_from(&referrer_origin);
    }
    let same_origin = source.origin().is_tuple() && source.origin() == target.origin();
    let downgrade = site::is_potentially_trustworthy_url(source)
        && !site::is_potentially_trustworthy_url(target);
    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::NoReferrerWhenDowngrade => (!downgrade).then_some(referrer_url),
        ReferrerPolicy::SameOrigin => same_origin.then_some(referrer_url),
        ReferrerPolicy::Origin => Some(referrer_origin),
        ReferrerPolicy::StrictOrigin => (!downgrade).then_some(referrer_origin),
        ReferrerPolicy::OriginWhenCrossOrigin => Some(if same_origin {
            referrer_url
        } else {
            referrer_origin
        }),
        ReferrerPolicy::StrictOriginWhenCrossOrigin | ReferrerPolicy::Default => {
            if same_origin {
                Some(referrer_url)
            } else if downgrade {
                None
            } else {
                Some(referrer_origin)
            }
        }
        ReferrerPolicy::UnsafeUrl => Some(referrer_url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn parse_header_uses_last_valid_token_and_ignores_unknown() {
        let headers = vec![
            ("content-type".to_owned(), "text/html".to_owned()),
            (
                "Referrer-Policy".to_owned(),
                "no-referrer, origin, bogus-token".to_owned(),
            ),
        ];
        assert_eq!(parse_header(&headers), Some(ReferrerPolicy::Origin));

        let multi = vec![
            ("referrer-policy".to_owned(), "unsafe-url".to_owned()),
            (
                "referrer-policy".to_owned(),
                " \tSTRICT-ORIGIN , , unknown ".to_owned(),
            ),
        ];
        assert_eq!(parse_header(&multi), Some(ReferrerPolicy::StrictOrigin));

        let only_invalid = vec![
            ("referrer-policy".to_owned(), "".to_owned()),
            (
                "referrer-policy".to_owned(),
                "never, always, foo".to_owned(),
            ),
        ];
        assert_eq!(parse_header(&only_invalid), None);
        assert_eq!(parse_header(&[]), None);
    }

    #[test]
    fn strip_url_rejects_non_http_and_removes_credentials_and_fragment() {
        assert_eq!(strip_url(&url("about:blank"), false), None);
        assert_eq!(strip_url(&url("about:srcdoc"), false), None);
        assert_eq!(strip_url(&url("data:text/html,hi"), false), None);
        assert_eq!(strip_url(&url("blob:https://a.example/id"), false), None);
        assert_eq!(strip_url(&url("file:///tmp/a.html"), false), None);

        let full = url("https://user:pass@a.example:443/path/to?q=1#frag");
        assert_eq!(
            strip_url(&full, false).as_deref(),
            Some("https://a.example/path/to?q=1")
        );
        assert_eq!(
            strip_url(&full, true).as_deref(),
            Some("https://a.example/")
        );

        let port = url("http://a.example:8080/p");
        assert_eq!(
            strip_url(&port, true).as_deref(),
            Some("http://a.example:8080/")
        );
    }

    #[test]
    fn determine_referrer_full_policy_matrix() {
        let https_a = url("https://a.example/dir/page?x=1#h");
        let https_a2 = url("https://a.example/other");
        let https_b = url("https://b.example/other");
        let http_a = url("http://a.example/dir/page?x=1#h");
        let http_a2 = url("http://a.example/other");
        let http_b = url("http://b.example/other");

        let full_s = Some("https://a.example/dir/page?x=1".to_owned());
        let orig_s = Some("https://a.example/".to_owned());
        let full_i = Some("http://a.example/dir/page?x=1".to_owned());
        let orig_i = Some("http://a.example/".to_owned());

        let cases = [
            // (policy, same_https, cross_https, downgrade, upgrade, same_http, cross_http)
            (
                ReferrerPolicy::NoReferrer,
                None,
                None,
                None,
                None,
                None,
                None,
            ),
            (
                ReferrerPolicy::NoReferrerWhenDowngrade,
                full_s.clone(),
                full_s.clone(),
                None,
                full_i.clone(),
                full_i.clone(),
                full_i.clone(),
            ),
            (
                ReferrerPolicy::SameOrigin,
                full_s.clone(),
                None,
                None,
                None,
                full_i.clone(),
                None,
            ),
            (
                ReferrerPolicy::Origin,
                orig_s.clone(),
                orig_s.clone(),
                orig_s.clone(),
                orig_i.clone(),
                orig_i.clone(),
                orig_i.clone(),
            ),
            (
                ReferrerPolicy::StrictOrigin,
                orig_s.clone(),
                orig_s.clone(),
                None,
                orig_i.clone(),
                orig_i.clone(),
                orig_i.clone(),
            ),
            (
                ReferrerPolicy::OriginWhenCrossOrigin,
                full_s.clone(),
                orig_s.clone(),
                orig_s.clone(),
                orig_i.clone(),
                full_i.clone(),
                orig_i.clone(),
            ),
            (
                ReferrerPolicy::StrictOriginWhenCrossOrigin,
                full_s.clone(),
                orig_s.clone(),
                None,
                orig_i.clone(),
                full_i.clone(),
                orig_i.clone(),
            ),
            (
                ReferrerPolicy::Default,
                full_s.clone(),
                orig_s.clone(),
                None,
                orig_i.clone(),
                full_i.clone(),
                orig_i.clone(),
            ),
            (
                ReferrerPolicy::UnsafeUrl,
                full_s,
                Some("https://a.example/dir/page?x=1".to_owned()),
                Some("https://a.example/dir/page?x=1".to_owned()),
                full_i.clone(),
                full_i.clone(),
                full_i,
            ),
        ];

        for (policy, same_s, cross_s, down, up, same_i, cross_i) in cases {
            assert_eq!(
                determine_referrer(&https_a, &https_a2, policy),
                same_s,
                "{policy:?} same https"
            );
            assert_eq!(
                determine_referrer(&https_a, &https_b, policy),
                cross_s,
                "{policy:?} cross https"
            );
            assert_eq!(
                determine_referrer(&https_a, &http_b, policy),
                down,
                "{policy:?} downgrade"
            );
            assert_eq!(
                determine_referrer(&http_a, &https_b, policy),
                up,
                "{policy:?} upgrade"
            );
            assert_eq!(
                determine_referrer(&http_a, &http_a2, policy),
                same_i,
                "{policy:?} same http"
            );
            assert_eq!(
                determine_referrer(&http_a, &http_b, policy),
                cross_i,
                "{policy:?} cross http"
            );
        }
    }

    #[test]
    fn determine_referrer_4096_byte_boundary() {
        let prefix = "https://a.example/";
        let target = url("https://a.example/target");

        let u4095 = url(&format!("{prefix}{}", "a".repeat(4095 - prefix.len())));
        assert_eq!(u4095.as_str().len(), 4095);
        assert_eq!(
            determine_referrer(&u4095, &target, ReferrerPolicy::UnsafeUrl).as_deref(),
            Some(u4095.as_str())
        );

        let u4096 = url(&format!("{prefix}{}", "a".repeat(4096 - prefix.len())));
        assert_eq!(u4096.as_str().len(), 4096);
        assert_eq!(
            determine_referrer(&u4096, &target, ReferrerPolicy::UnsafeUrl).as_deref(),
            Some(u4096.as_str())
        );

        // Fragment is stripped before measuring length, so 4096 + fragment stays full.
        let u4096_frag = url(&format!("{u4096}#fragment"));
        assert_eq!(
            determine_referrer(&u4096_frag, &target, ReferrerPolicy::UnsafeUrl).as_deref(),
            Some(u4096.as_str())
        );

        let u4097 = url(&format!("{prefix}{}", "a".repeat(4097 - prefix.len())));
        assert_eq!(u4097.as_str().len(), 4097);
        assert_eq!(
            determine_referrer(&u4097, &target, ReferrerPolicy::UnsafeUrl).as_deref(),
            Some(prefix)
        );
    }

    #[test]
    fn determine_referrer_about_blank_and_data_targets() {
        let src = url("https://a.example/dir/page.html");
        assert_eq!(
            determine_referrer(&src, &url("about:blank"), ReferrerPolicy::Default).as_deref(),
            Some("https://a.example/")
        );
        assert_eq!(
            determine_referrer(&src, &url("about:blank"), ReferrerPolicy::UnsafeUrl).as_deref(),
            Some("https://a.example/dir/page.html")
        );
        assert_eq!(
            determine_referrer(&src, &url("about:blank"), ReferrerPolicy::SameOrigin),
            None
        );
        assert_eq!(
            determine_referrer(&src, &url("data:text/html,hi"), ReferrerPolicy::Default).as_deref(),
            Some("https://a.example/")
        );
    }
}
