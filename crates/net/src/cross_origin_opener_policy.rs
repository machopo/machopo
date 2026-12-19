//! A response's `Cross-Origin-Opener-Policy` (HTML's opener policy):
//! whether the top-level document it brings keeps the browsing context
//! group it is navigated in, or takes one of its own.

use url::Url;

/// What a response's `Cross-Origin-Opener-Policy` says (Chromium's
/// `network::mojom::CrossOriginOpenerPolicyValue`), with its
/// `Cross-Origin-Embedder-Policy` (`same-origin-plus-COEP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CrossOriginOpenerPolicy {
    /// None asked for: the document stays with its openers and openees.
    #[default]
    UnsafeNone,
    /// Away from an opener of another origin, but with the popups it
    /// opens that ask for none.
    SameOriginAllowPopups,
    /// Away from any document of another origin or policy.
    SameOrigin,
    /// `same-origin` with an embedder policy compatible with cross-origin
    /// isolation (HTML's "obtain an opener policy"; not a value of the
    /// header): its browsing context group is cross-origin isolated.
    SameOriginPlusCoep,
    /// Away from any opener, of its origin too, but with the popups it
    /// opens that ask for none.
    NoopenerAllowPopups,
}

impl CrossOriginOpenerPolicy {
    /// Wire `effectivePolicy` string used in COOP Reporting API reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsafeNone => "unsafe-none",
            Self::SameOriginAllowPopups => "same-origin-allow-popups",
            Self::SameOrigin => "same-origin",
            Self::SameOriginPlusCoep => "same-origin-plus-coep",
            Self::NoopenerAllowPopups => "noopener-allow-popups",
        }
    }
}

/// Parsed `Cross-Origin-Opener-Policy` and
/// `Cross-Origin-Opener-Policy-Report-Only` headers for one top-level response
/// (Chromium's `network::CrossOriginOpenerPolicy`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenerPolicy {
    pub value: CrossOriginOpenerPolicy,
    pub reporting_endpoint: Option<String>,
    pub report_only_value: CrossOriginOpenerPolicy,
    pub report_only_reporting_endpoint: Option<String>,
}

fn parse_header_with_endpoint(
    headers: &[(String, String)],
    header_name: &str,
) -> (CrossOriginOpenerPolicy, Option<String>) {
    let mut values = headers
        .iter()
        .filter(|(name, _)| name == header_name)
        .map(|(_, value)| value.as_str());
    let Some(first) = values.next() else {
        return (CrossOriginOpenerPolicy::UnsafeNone, None);
    };
    let joined;
    let value = match values.next() {
        None => first,
        Some(second) => {
            joined = [first, second]
                .into_iter()
                .chain(values)
                .collect::<Vec<_>>()
                .join(", ");
            joined.as_str()
        }
    };
    let Ok(item) = sfv::Parser::new(value).parse::<sfv::Item>() else {
        return (CrossOriginOpenerPolicy::UnsafeNone, None);
    };
    let policy = match item.bare_item.as_token().map(|token| token.as_str()) {
        Some("unsafe-none") => CrossOriginOpenerPolicy::UnsafeNone,
        Some("same-origin") => CrossOriginOpenerPolicy::SameOrigin,
        Some("same-origin-allow-popups") => CrossOriginOpenerPolicy::SameOriginAllowPopups,
        Some("noopener-allow-popups") => CrossOriginOpenerPolicy::NoopenerAllowPopups,
        _ => return (CrossOriginOpenerPolicy::UnsafeNone, None),
    };
    let endpoint = item
        .params
        .get("report-to")
        .and_then(|param| param.as_string())
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty() && s.len() <= site::reporting::MAX_ENDPOINT_NAME_BYTES)
        .map(str::to_owned);
    (policy, endpoint)
}

/// Parses both `Cross-Origin-Opener-Policy` and
/// `Cross-Origin-Opener-Policy-Report-Only` (including their `report-to="..."`
/// String parameters) from `headers` (names lowercase).
#[must_use]
pub fn parse_full(headers: &[(String, String)]) -> OpenerPolicy {
    let (value, reporting_endpoint) =
        parse_header_with_endpoint(headers, "cross-origin-opener-policy");
    let (report_only_value, report_only_reporting_endpoint) =
        parse_header_with_endpoint(headers, "cross-origin-opener-policy-report-only");
    OpenerPolicy {
        value,
        reporting_endpoint,
        report_only_value,
        report_only_reporting_endpoint,
    }
}

/// The enforced `Cross-Origin-Opener-Policy` of a response with `headers`
/// (names lowercase).
pub fn parse(headers: &[(String, String)]) -> CrossOriginOpenerPolicy {
    parse_header_with_endpoint(headers, "cross-origin-opener-policy").0
}

/// Full enforce and report-only opener policy of a top-level response at `url`
/// with `headers` (Chromium's `SanitizeCoopHeaders` + `AugmentCoopWithCoep`):
/// enforced `same-origin` upgrades to `same-origin-plus-coep` when enforced
/// COEP is compatible with cross-origin isolation; report-only `same-origin`
/// upgrades when either enforced or report-only COEP is compatible.
#[must_use]
pub fn of_response_full(url: &Url, headers: &[(String, String)]) -> OpenerPolicy {
    if !crate::cookies::is_potentially_trustworthy(url) {
        return OpenerPolicy::default();
    }
    let mut parsed = parse_full(headers);
    let coep = crate::cross_origin_embedder_policy::parse_full(headers);
    let enforce_coi = coep.value.compatible_with_cross_origin_isolation();
    let report_only_coi = enforce_coi
        || coep
            .report_only_value
            .compatible_with_cross_origin_isolation();
    if parsed.value == CrossOriginOpenerPolicy::SameOrigin && enforce_coi {
        parsed.value = CrossOriginOpenerPolicy::SameOriginPlusCoep;
    }
    if parsed.report_only_value == CrossOriginOpenerPolicy::SameOrigin && report_only_coi {
        parsed.report_only_value = CrossOriginOpenerPolicy::SameOriginPlusCoep;
    }
    parsed
}

/// The enforced policy a top-level document from the response at `url` with
/// `headers` has.
pub fn of_response(url: &Url, headers: &[(String, String)]) -> CrossOriginOpenerPolicy {
    of_response_full(url, headers).value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(values: &[&str]) -> CrossOriginOpenerPolicy {
        let headers: Vec<(String, String)> = values
            .iter()
            .map(|value| ("cross-origin-opener-policy".to_owned(), (*value).to_owned()))
            .collect();
        parse(&headers)
    }

    #[test]
    fn the_four_tokens() {
        assert_eq!(of(&["unsafe-none"]), CrossOriginOpenerPolicy::UnsafeNone);
        assert_eq!(
            of(&["same-origin-allow-popups"]),
            CrossOriginOpenerPolicy::SameOriginAllowPopups
        );
        assert_eq!(of(&["same-origin"]), CrossOriginOpenerPolicy::SameOrigin);
        assert_eq!(
            of(&["noopener-allow-popups"]),
            CrossOriginOpenerPolicy::NoopenerAllowPopups
        );
        // Spaces around a field's value are no part of it (RFC 9651).
        assert_eq!(of(&["  same-origin "]), CrossOriginOpenerPolicy::SameOrigin);
    }

    #[test]
    fn its_parameters_are_ignored() {
        assert_eq!(
            of(&["same-origin; report-to=\"endpoint\""]),
            CrossOriginOpenerPolicy::SameOrigin
        );
        assert_eq!(
            of(&["same-origin;x;y=1"]),
            CrossOriginOpenerPolicy::SameOrigin
        );
    }

    #[test]
    fn what_isnt_one_of_them_is_none() {
        assert_eq!(of(&[]), CrossOriginOpenerPolicy::UnsafeNone);
        for value in [
            "",
            // Tokens are case-sensitive.
            "Same-Origin",
            "SAME-ORIGIN",
            "same-origin-plus-coep",
            "restrict-properties",
            "\"same-origin\"",
            "same-origin same-origin",
            "same-origin,",
            "same-origin;",
            "?1",
            "1",
        ] {
            assert_eq!(
                of(&[value]),
                CrossOriginOpenerPolicy::UnsafeNone,
                "{value:?}"
            );
        }
    }

    #[test]
    fn several_are_a_list_which_is_none() {
        assert_eq!(
            of(&["same-origin", "same-origin"]),
            CrossOriginOpenerPolicy::UnsafeNone
        );
        assert_eq!(
            of(&["same-origin, same-origin"]),
            CrossOriginOpenerPolicy::UnsafeNone
        );
    }

    #[test]
    fn other_headers_are_not_read() {
        let headers = vec![
            (
                "cross-origin-opener-policy-report-only".to_owned(),
                "same-origin".to_owned(),
            ),
            (
                "cross-origin-embedder-policy".to_owned(),
                "same-origin".to_owned(),
            ),
        ];
        assert_eq!(parse(&headers), CrossOriginOpenerPolicy::UnsafeNone);
    }

    /// `same-origin` with an embedder policy compatible with cross-origin
    /// isolation is `same-origin-plus-COEP`; with none, or any other
    /// opener policy with one, as it is; never in an insecure context.
    #[test]
    fn same_origin_with_coep_is_same_origin_plus_coep() {
        let of = |url: &str, coop: &str, coep: &str| {
            let headers = vec![
                ("cross-origin-opener-policy".to_owned(), coop.to_owned()),
                ("cross-origin-embedder-policy".to_owned(), coep.to_owned()),
            ];
            of_response(&Url::parse(url).unwrap(), &headers)
        };
        let secure = "https://a.example/";
        assert_eq!(
            of(secure, "same-origin", "require-corp"),
            CrossOriginOpenerPolicy::SameOriginPlusCoep
        );
        assert_eq!(
            of(secure, "same-origin", "credentialless"),
            CrossOriginOpenerPolicy::SameOriginPlusCoep
        );
        assert_eq!(
            of(secure, "same-origin", "unsafe-none"),
            CrossOriginOpenerPolicy::SameOrigin
        );
        assert_eq!(
            of(secure, "same-origin-allow-popups", "require-corp"),
            CrossOriginOpenerPolicy::SameOriginAllowPopups
        );
        assert_eq!(
            of("http://a.example/", "same-origin", "require-corp"),
            CrossOriginOpenerPolicy::UnsafeNone
        );
    }

    #[test]
    fn only_a_secure_contexts_response_has_one() {
        let headers = vec![(
            "cross-origin-opener-policy".to_owned(),
            "same-origin".to_owned(),
        )];
        let url = |url: &str| Url::parse(url).unwrap();
        for secure in [
            "https://a.example/",
            "http://localhost:8000/",
            "http://127.0.0.1/",
            "http://[::1]/",
        ] {
            assert_eq!(
                of_response(&url(secure), &headers),
                CrossOriginOpenerPolicy::SameOrigin,
                "{secure}"
            );
        }
        for insecure in [
            "http://a.example/",
            "http://192.0.2.1/",
            "data:text/html,a",
            "about:blank",
        ] {
            assert_eq!(
                of_response(&url(insecure), &headers),
                CrossOriginOpenerPolicy::UnsafeNone,
                "{insecure}"
            );
        }
    }

    #[test]
    fn report_only_report_to_and_coep_report_only_augmentation() {
        let secure = Url::parse("https://a.example/").unwrap();
        let headers = vec![
            (
                "cross-origin-opener-policy".to_owned(),
                r#"unsafe-none; report-to="ep""#.to_owned(),
            ),
            (
                "cross-origin-opener-policy-report-only".to_owned(),
                r#"same-origin; report-to="ro-ep""#.to_owned(),
            ),
            (
                "cross-origin-embedder-policy-report-only".to_owned(),
                "require-corp".to_owned(),
            ),
        ];
        let parsed = of_response_full(&secure, &headers);
        assert_eq!(parsed.value, CrossOriginOpenerPolicy::UnsafeNone);
        assert_eq!(parsed.reporting_endpoint.as_deref(), Some("ep"));
        assert_eq!(
            parsed.report_only_value,
            CrossOriginOpenerPolicy::SameOriginPlusCoep
        );
        assert_eq!(
            parsed.report_only_reporting_endpoint.as_deref(),
            Some("ro-ep")
        );
        assert_eq!(parsed.value.as_str(), "unsafe-none");
        assert_eq!(parsed.report_only_value.as_str(), "same-origin-plus-coep");
    }
}
