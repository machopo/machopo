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

/// Strips credentials (username, password) and fragment from `url` for COEP
/// report `blockedURL` fields (HTML COEP reporting / Chromium's
/// `CrossOriginEmbedderPolicyReporter::SanitizeURLForReport`), preserving
/// non-HTTP(S) schemes such as `about:blank`, `data:`, and `blob:`.
#[must_use]
pub fn sanitize_coep_blocked_url(url: &Url) -> String {
    let mut stripped = url.clone();
    stripped.set_fragment(None);
    if !stripped.cannot_be_a_base() && stripped.has_host() {
        stripped.set_username("").ok();
        stripped.set_password(None).ok();
    }
    stripped.into()
}

/// String wrapper around [`sanitize_coep_blocked_url`] that strips any
/// `#fragment` fallback if `raw` does not parse as a URL.
#[must_use]
pub fn sanitize_coep_blocked_url_str(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(parsed) => sanitize_coep_blocked_url(&parsed),
        Err(_) => raw.split('#').next().unwrap_or(raw).to_owned(),
    }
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

/// Report disposition shared by COEP and COOP reports (`"enforce"` or
/// `"reporting"`, per HTML COEP/COOP reporting specifications).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportDisposition {
    Enforce,
    Reporting,
}

impl ReportDisposition {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforce => "enforce",
            Self::Reporting => "reporting",
        }
    }
}

/// Violation subtype inside a `type: "coep"` report body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoepReportType {
    /// Cross-Origin-Resource-Policy check failure defaulted by COEP (`"corp"`).
    Corp,
    /// Child navigation response missing compatible COEP (`"navigation"`).
    Navigation,
    /// Dedicated worker script response missing compatible COEP (`"worker initialization"`).
    WorkerInitialization,
}

impl CoepReportType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Corp => "corp",
            Self::Navigation => "navigation",
            Self::WorkerInitialization => "worker initialization",
        }
    }
}

/// Structured fields of a `type: "coep"` report body shared by
/// `Reporting-Endpoints` delivery and `COEPReportBody` on `ReportingObserver`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoepReportFields {
    pub report_type: CoepReportType,
    pub blocked_url: String,
    /// Fetch request destination string (`""`, `"iframe"`, `"script"`, etc.)
    /// present on `corp` reports and absent (`None`) on `navigation` and
    /// `worker initialization` reports.
    pub destination: Option<String>,
    pub disposition: ReportDisposition,
}

impl CoepReportFields {
    /// Serializes this COEP report body as a JSON object for Reporting API
    /// `application/reports+json` delivery.
    #[must_use]
    pub fn to_reporting_api_json(&self) -> String {
        let mut out = String::with_capacity(128);
        out.push_str(r#"{"type":"#);
        push_json_string(&mut out, self.report_type.as_str());
        out.push_str(r#","blockedURL":"#);
        push_json_string(&mut out, &self.blocked_url);
        if let Some(destination) = &self.destination {
            out.push_str(r#","destination":"#);
            push_json_string(&mut out, destination);
        }
        out.push_str(r#","disposition":"#);
        push_json_string(&mut out, self.disposition.as_str());
        out.push('}');
        out
    }
}

/// Navigation breakage report subtype inside a `type: "coop"` report body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoopReportType {
    /// Sent to the outgoing document's COOP reporting endpoint.
    NavigationFromResponse,
    /// Sent to the incoming document's COOP reporting endpoint.
    NavigationToResponse,
}

impl CoopReportType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NavigationFromResponse => "navigation-from-response",
            Self::NavigationToResponse => "navigation-to-response",
        }
    }
}

/// Structured fields of a `type: "coop"` navigation report body (HTML COOP
/// reporting / Chromium's `CrossOriginOpenerPolicyReporter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoopNavigationReportFields {
    pub report_type: CoopReportType,
    pub disposition: ReportDisposition,
    pub effective_policy: String,
    /// Present (`Some`) on `navigation-from-response` reports.
    pub next_response_url: Option<String>,
    /// Present (`Some`) on `navigation-to-response` reports.
    pub previous_response_url: Option<String>,
    /// Present (`Some`) on `navigation-to-response` reports.
    pub referrer: Option<String>,
}

impl CoopNavigationReportFields {
    /// Serializes this COOP navigation report body as a JSON object for
    /// Reporting API `application/reports+json` delivery.
    #[must_use]
    pub fn to_reporting_api_json(&self) -> String {
        let mut out = String::with_capacity(160);
        out.push_str(r#"{"disposition":"#);
        push_json_string(&mut out, self.disposition.as_str());
        out.push_str(r#","effectivePolicy":"#);
        push_json_string(&mut out, &self.effective_policy);
        if let Some(next_url) = &self.next_response_url {
            out.push_str(r#","nextResponseURL":"#);
            push_json_string(&mut out, next_url);
        }
        if let Some(prev_url) = &self.previous_response_url {
            out.push_str(r#","previousResponseURL":"#);
            push_json_string(&mut out, prev_url);
        }
        if let Some(referrer) = &self.referrer {
            out.push_str(r#","referrer":"#);
            push_json_string(&mut out, referrer);
        }
        out.push_str(r#","type":"#);
        push_json_string(&mut out, self.report_type.as_str());
        out.push('}');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn https(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn serializes_coep_and_coop_report_bodies() {
        let corp = CoepReportFields {
            report_type: CoepReportType::Corp,
            blocked_url: "https://other.test/a.js".to_owned(),
            destination: Some("script".to_owned()),
            disposition: ReportDisposition::Reporting,
        };
        assert_eq!(
            corp.to_reporting_api_json(),
            r#"{"type":"corp","blockedURL":"https://other.test/a.js","destination":"script","disposition":"reporting"}"#
        );

        let nav = CoepReportFields {
            report_type: CoepReportType::Navigation,
            blocked_url: "https://other.test/frame.html".to_owned(),
            destination: None,
            disposition: ReportDisposition::Enforce,
        };
        assert_eq!(
            nav.to_reporting_api_json(),
            r#"{"type":"navigation","blockedURL":"https://other.test/frame.html","disposition":"enforce"}"#
        );

        let coop_from = CoopNavigationReportFields {
            report_type: CoopReportType::NavigationFromResponse,
            disposition: ReportDisposition::Enforce,
            effective_policy: "same-origin-allow-popups".to_owned(),
            next_response_url: Some("https://next.test/p".to_owned()),
            previous_response_url: None,
            referrer: None,
        };
        assert_eq!(
            coop_from.to_reporting_api_json(),
            r#"{"disposition":"enforce","effectivePolicy":"same-origin-allow-popups","nextResponseURL":"https://next.test/p","type":"navigation-from-response"}"#
        );

        let coop_to = CoopNavigationReportFields {
            report_type: CoopReportType::NavigationToResponse,
            disposition: ReportDisposition::Reporting,
            effective_policy: "same-origin-plus-coep".to_owned(),
            next_response_url: None,
            previous_response_url: Some(String::new()),
            referrer: Some("https://opener.test/".to_owned()),
        };
        assert_eq!(
            coop_to.to_reporting_api_json(),
            r#"{"disposition":"reporting","effectivePolicy":"same-origin-plus-coep","previousResponseURL":"","referrer":"https://opener.test/","type":"navigation-to-response"}"#
        );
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
        assert_eq!(
            sanitize_coep_blocked_url(&https(
                "https://user:pass@example.test:8443/path/page.html?a=1#frag"
            )),
            "https://example.test:8443/path/page.html?a=1"
        );
        assert_eq!(
            sanitize_coep_blocked_url_str("about:blank#frag"),
            "about:blank"
        );
        assert_eq!(
            sanitize_coep_blocked_url_str("data:text/html,%3Cscript%3E#frag"),
            "data:text/html,%3Cscript%3E"
        );
        assert_eq!(
            sanitize_coep_blocked_url_str("blob:https://example.test/uuid#frag"),
            "blob:https://example.test/uuid"
        );
    }
}
