//! W3C Reporting API v1 `Reporting-Endpoints` header parser and URL stripping
//! (Chromium's `net/reporting/reporting_header_parser.cc` and
//! `services/network/public/cpp/reporting_api_endpoint_reporter.cc`).
//!
//! All non-test code is strictly panic-free (`unwrap_used`, `expect_used`,
//! `indexing_slicing`, `panic`, `unreachable` warned) because browser and
//! network layers feed untrusted HTTP header bytes into this parser.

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

use url::Url;

use crate::structured_headers::{
    Item, Member, ParameterizedItem, join_header_values, parse_dictionary,
};

/// Maximum number of reporting endpoints retained per document or worker
/// source.
pub const MAX_REPORTING_ENDPOINTS: usize = 64;
/// Maximum UTF-8 byte length of a single reporting endpoint name.
pub const MAX_ENDPOINT_NAME_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a resolved reporting endpoint URL.
pub const MAX_ENDPOINT_URL_BYTES: usize = 2048;
/// Maximum UTF-8 byte length of a report `type` string.
pub const MAX_REPORT_TYPE_BYTES: usize = 64;
/// Maximum UTF-8 byte length of a report `url` string.
pub const MAX_REPORT_URL_BYTES: usize = 4096;
/// Maximum UTF-8 byte length of a serialized JSON report body object
/// (sized to accommodate a full `MAX_POLICY_TEXT_BYTES` CSP policy plus
/// stripped report URLs and JSON escaping).
pub const MAX_REPORT_BODY_JSON_BYTES: usize = 80 * 1024;

/// A single parsed endpoint from a `Reporting-Endpoints` response header
/// (W3C Reporting API §2.2, Chromium's `net::ReportingEndpoint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportingEndpoint {
    pub name: String,
    pub url: Url,
}

/// Parses all `Reporting-Endpoints` HTTP response headers for a response
/// fetched from `response_url` (W3C Reporting API §2.2 "Process response").
///
/// Only responses from HTTP(S) potentially trustworthy origins may configure
/// endpoints. Duplicate endpoint names follow RFC 8941 Dictionary last-wins
/// semantics. Invalid, untrustworthy, or over-length entries are skipped while
/// preserving valid entries from the same dictionary, up to
/// [`MAX_REPORTING_ENDPOINTS`].
#[must_use]
pub fn parse_reporting_endpoints<'a>(
    response_url: &Url,
    header_values: impl IntoIterator<Item = &'a str>,
) -> Vec<ReportingEndpoint> {
    if !is_trustworthy_http_url(response_url) {
        return Vec::new();
    }
    let joined = join_header_values(header_values);
    if joined.trim().is_empty() {
        return Vec::new();
    }
    let Some(dictionary) = parse_dictionary(&joined) else {
        return Vec::new();
    };

    let mut endpoints = Vec::new();
    for (name, member) in dictionary {
        if endpoints.len() >= MAX_REPORTING_ENDPOINTS {
            break;
        }
        if name.is_empty() || name.len() > MAX_ENDPOINT_NAME_BYTES {
            continue;
        }
        let Member::Item(ParameterizedItem {
            item: Item::String(raw_url),
            ..
        }) = member
        else {
            continue;
        };
        let Some(url) = resolve_endpoint_url(response_url, &raw_url) else {
            continue;
        };
        if !is_trustworthy_http_url(&url) || url.as_str().len() > MAX_ENDPOINT_URL_BYTES {
            continue;
        }
        endpoints.push(ReportingEndpoint { name, url });
    }
    endpoints
}

/// Strips a URL for inclusion in a report's `url` field (W3C Reporting API
/// §3.2 "Strip URL for use in reports"): non-HTTP(S) URLs reduce to their
/// scheme; HTTP(S) URLs have fragment, username, and password removed.
#[must_use]
pub fn strip_url_for_reporting(url: &Url) -> String {
    if !matches!(url.scheme(), "http" | "https") {
        return url.scheme().to_owned();
    }
    let mut stripped = url.clone();
    stripped.set_fragment(None);
    if stripped.set_username("").is_err() || stripped.set_password(None).is_err() {
        return url.scheme().to_owned();
    }
    stripped.into()
}

/// Whether `url` is an HTTP(S) URL with a potentially trustworthy origin
/// (`https:`, or `http:` on `localhost` / loopback).
fn is_trustworthy_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && crate::is_potentially_trustworthy_origin(&url.origin())
}

/// Parses an endpoint URL string per W3C Reporting API §2.2: either an
/// absolute URL or a path-absolute URL (starting with a single `/`, not `//`
/// or `/\`) resolved against `response_url`.
fn resolve_endpoint_url(response_url: &Url, raw: &str) -> Option<Url> {
    if raw.starts_with('/') && !raw.starts_with("//") && !raw.starts_with("/\\") {
        response_url.join(raw).ok()
    } else {
        Url::parse(raw).ok()
    }
}

/// Appends `text` as an RFC 8259 JSON string literal to `out`.
pub fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\x08' => out.push_str(r#"\b"#),
            '\x0C' => out.push_str(r#"\f"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn https(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn parses_absolute_path_absolute_and_loopback_endpoints() {
        let base = https("https://example.test/dir/page.html?x=1");
        let parsed = parse_reporting_endpoints(
            &base,
            [
                r#"default="https://collector.test/r?id=1", rel="/reporting/report.py?id=2", local="http://127.0.0.1:8080/r", ipv6="http://[::1]:8080/r", lh="http://sub.localhost:8000/r""#,
            ],
        );
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].name, "default");
        assert_eq!(parsed[0].url.as_str(), "https://collector.test/r?id=1");
        assert_eq!(parsed[1].name, "rel");
        assert_eq!(
            parsed[1].url.as_str(),
            "https://example.test/reporting/report.py?id=2"
        );
        assert_eq!(parsed[2].name, "local");
        assert_eq!(parsed[2].url.as_str(), "http://127.0.0.1:8080/r");
        assert_eq!(parsed[3].name, "ipv6");
        assert_eq!(parsed[3].url.as_str(), "http://[::1]:8080/r");
        assert_eq!(parsed[4].name, "lh");
        assert_eq!(parsed[4].url.as_str(), "http://sub.localhost:8000/r");
    }

    #[test]
    fn rejects_untrustworthy_response_origins_and_endpoints() {
        let insecure_base = https("http://example.test/page.html");
        assert!(
            parse_reporting_endpoints(&insecure_base, [r#"default="https://collector.test/r""#])
                .is_empty()
        );
        let data_base = https("data:text/html,hi");
        assert!(
            parse_reporting_endpoints(&data_base, [r#"default="https://collector.test/r""#])
                .is_empty()
        );
        let file_base = https("file:///tmp/page.html");
        assert!(
            parse_reporting_endpoints(&file_base, [r#"default="https://collector.test/r""#])
                .is_empty()
        );

        // Trustworthy loopback HTTP response URL is accepted.
        let loopback_base = https("http://127.0.0.1:8000/page.html");
        let parsed = parse_reporting_endpoints(&loopback_base, [r#"default="/report""#]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].url.as_str(), "http://127.0.0.1:8000/report");

        // Untrustworthy or non-HTTP(S) endpoint URLs are skipped.
        let base = https("https://example.test/page.html");
        let parsed = parse_reporting_endpoints(
            &base,
            [
                r#"plain="http://example.test/r", ftp="ftp://example.test/r", data="data:text/plain,x", file="file:///etc/passwd", ok="https://ok.test/r""#,
            ],
        );
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "ok");
    }

    #[test]
    fn duplicate_names_last_wins_across_multiple_headers() {
        let base = https("https://example.test/page.html");
        let parsed = parse_reporting_endpoints(
            &base,
            [
                r#"group1="https://example.test/first""#,
                r#"group1="https://example.test/second", group2="/g2""#,
            ],
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "group1");
        assert_eq!(parsed[0].url.as_str(), "https://example.test/second");
        assert_eq!(parsed[1].name, "group2");
        assert_eq!(parsed[1].url.as_str(), "https://example.test/g2");
    }

    #[test]
    fn skips_non_strings_relative_non_path_absolute_and_malformed_headers() {
        let base = https("https://example.test/dir/page.html");
        let parsed = parse_reporting_endpoints(
            &base,
            [
                r#"tok=foo, num=123, bool=?1, list=("https://a.test/r"), rel="sub/report", scheme_rel="//other.test/r", backslash="/\\evil.test/r", with_param="https://ok.test/r";extra=1"#,
            ],
        );
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "with_param");
        assert_eq!(parsed[0].url.as_str(), "https://ok.test/r");

        // Malformed RFC 8941 syntax drops the whole header.
        assert!(parse_reporting_endpoints(&base, [r#"BAD_KEY="https://ok.test/r""#]).is_empty());
        assert!(parse_reporting_endpoints(&base, [r#"a="https://ok.test/r","#]).is_empty());
        assert!(parse_reporting_endpoints(&base, ["   "]).is_empty());
    }

    #[test]
    fn enforces_endpoint_count_name_and_url_caps() {
        let base = https("https://example.test/");
        let mut pairs = Vec::new();
        for i in 0..80 {
            pairs.push(format!(r#"ep{i}="https://collector.test/{i}""#));
        }
        let header = pairs.join(", ");
        let parsed = parse_reporting_endpoints(&base, [header.as_str()]);
        assert_eq!(parsed.len(), MAX_REPORTING_ENDPOINTS);

        let exact_name = "a".repeat(MAX_ENDPOINT_NAME_BYTES);
        let long_name = "b".repeat(MAX_ENDPOINT_NAME_BYTES + 1);
        let exact_prefix = "https://collector.test/";
        let exact_url = format!(
            "{exact_prefix}{}",
            "p".repeat(MAX_ENDPOINT_URL_BYTES - exact_prefix.len())
        );
        let long_url = format!("{exact_url}x");
        assert_eq!(exact_url.len(), MAX_ENDPOINT_URL_BYTES);
        let header = format!(
            r#"{exact_name}="{exact_url}", {long_name}="https://collector.test/ok", overurl="{long_url}""#
        );
        let parsed = parse_reporting_endpoints(&base, [header.as_str()]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, exact_name);
        assert_eq!(parsed[0].url.as_str(), exact_url);
    }

    #[test]
    fn strip_url_for_reporting_removes_credentials_and_fragment() {
        assert_eq!(
            strip_url_for_reporting(&https(
                "https://user:pass@example.test:8443/path/page.html?a=1#frag"
            )),
            "https://example.test:8443/path/page.html?a=1"
        );
        assert_eq!(
            strip_url_for_reporting(&https("http://localhost:8000/test#hash")),
            "http://localhost:8000/test"
        );
        assert_eq!(strip_url_for_reporting(&https("about:blank")), "about");
        assert_eq!(
            strip_url_for_reporting(&https("data:text/html,hello")),
            "data"
        );
        assert_eq!(
            strip_url_for_reporting(&https("blob:https://example.test/uuid")),
            "blob"
        );
        assert_eq!(
            strip_url_for_reporting(&https("file:///tmp/index.html")),
            "file"
        );
        assert_eq!(
            strip_url_for_reporting(&https("wss://example.test/socket")),
            "wss"
        );
    }
}
