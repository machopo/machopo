//! A response's `Cross-Origin-Embedder-Policy` (HTML's embedder policy):
//! whether what the document or worker it brings embeds of other origins
//! has to say it may be embedded, or comes without credentials.

use protocol::network::CrossOriginEmbedderPolicy;
use url::Url;

/// Parsed `Cross-Origin-Embedder-Policy` and
/// `Cross-Origin-Embedder-Policy-Report-Only` headers for one document or
/// worker (Chromium's `network::CrossOriginEmbedderPolicy`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmbedderPolicy {
    pub value: CrossOriginEmbedderPolicy,
    pub reporting_endpoint: Option<String>,
    pub report_only_value: CrossOriginEmbedderPolicy,
    pub report_only_reporting_endpoint: Option<String>,
}

fn parse_header_with_endpoint(
    headers: &[(String, String)],
    header_name: &str,
) -> (CrossOriginEmbedderPolicy, Option<String>) {
    let mut values = headers
        .iter()
        .filter(|(name, _)| name == header_name)
        .map(|(_, value)| value.as_str());
    let Some(first) = values.next() else {
        return (CrossOriginEmbedderPolicy::UnsafeNone, None);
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
        return (CrossOriginEmbedderPolicy::UnsafeNone, None);
    };
    let policy = match item.bare_item.as_token().map(|token| token.as_str()) {
        Some("require-corp") => CrossOriginEmbedderPolicy::RequireCorp,
        Some("credentialless") => CrossOriginEmbedderPolicy::Credentialless,
        _ => return (CrossOriginEmbedderPolicy::UnsafeNone, None),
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

/// Parses both `Cross-Origin-Embedder-Policy` and
/// `Cross-Origin-Embedder-Policy-Report-Only` (including their RFC 8941
/// `report-to="..."` String parameters) from `headers` (names lowercase).
#[must_use]
pub fn parse_full(headers: &[(String, String)]) -> EmbedderPolicy {
    let (value, reporting_endpoint) =
        parse_header_with_endpoint(headers, "cross-origin-embedder-policy");
    let (report_only_value, report_only_reporting_endpoint) =
        parse_header_with_endpoint(headers, "cross-origin-embedder-policy-report-only");
    EmbedderPolicy {
        value,
        reporting_endpoint,
        report_only_value,
        report_only_reporting_endpoint,
    }
}

/// The `Cross-Origin-Embedder-Policy` enforced value of a response with
/// `headers` (names lowercase).
pub fn parse(headers: &[(String, String)]) -> CrossOriginEmbedderPolicy {
    parse_header_with_endpoint(headers, "cross-origin-embedder-policy").0
}

/// The full enforce and report-only embedder policy of a response with
/// `headers` whose top-level creation URL is `top_level_url`. Returns default
/// (`unsafe-none` with no endpoints) in non-secure contexts.
#[must_use]
pub fn of_response_full(top_level_url: &Url, headers: &[(String, String)]) -> EmbedderPolicy {
    if !crate::cookies::is_potentially_trustworthy(top_level_url) {
        return EmbedderPolicy::default();
    }
    parse_full(headers)
}

/// The enforced policy a document or worker from a response with `headers` has,
/// whose top-level document is at `top_level_url` (HTML's top-level
/// creation URL: the document's own for a top-level one): its header's if
/// that is a secure context's (potentially trustworthy), else none (HTML's
/// "obtain an embedder policy": "If environment is a non-secure context,
/// then return policy"; Chromium's
/// `NavigationRequest::ComputeCrossOriginEmbedderPolicy`).
pub fn of_response(top_level_url: &Url, headers: &[(String, String)]) -> CrossOriginEmbedderPolicy {
    of_response_full(top_level_url, headers).value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(values: &[&str]) -> CrossOriginEmbedderPolicy {
        let headers: Vec<(String, String)> = values
            .iter()
            .map(|value| {
                (
                    "cross-origin-embedder-policy".to_owned(),
                    (*value).to_owned(),
                )
            })
            .collect();
        parse(&headers)
    }

    #[test]
    fn each_token_is_its_policy() {
        assert_eq!(
            of(&["require-corp"]),
            CrossOriginEmbedderPolicy::RequireCorp
        );
        assert_eq!(
            of(&["credentialless"]),
            CrossOriginEmbedderPolicy::Credentialless
        );
        assert_eq!(of(&["unsafe-none"]), CrossOriginEmbedderPolicy::UnsafeNone);
        assert_eq!(of(&[]), CrossOriginEmbedderPolicy::UnsafeNone);
    }

    #[test]
    fn parameters_are_ignored_and_whitespace_trimmed() {
        assert_eq!(
            of(&["require-corp; report-to=\"endpoint\""]),
            CrossOriginEmbedderPolicy::RequireCorp
        );
        assert_eq!(
            of(&["  credentialless  "]),
            CrossOriginEmbedderPolicy::Credentialless
        );
    }

    #[test]
    fn anything_else_is_none() {
        // Tokens are case sensitive; a string isn't a token; a list isn't
        // an item.
        for value in [
            "Require-Corp",
            "\"require-corp\"",
            "require-corp, credentialless",
            "same-origin",
            "require-corp;",
            "",
        ] {
            assert_eq!(
                of(&[value]),
                CrossOriginEmbedderPolicy::UnsafeNone,
                "{value:?}"
            );
        }
        assert_eq!(
            of(&["require-corp", "require-corp"]),
            CrossOriginEmbedderPolicy::UnsafeNone,
            "two headers"
        );
    }

    /// A secure context's response has its policy, an insecure one's
    /// none: by the top-level document's URL, not the response's.
    #[test]
    fn only_a_secure_contexts_response_has_one() {
        let headers = vec![(
            "cross-origin-embedder-policy".to_owned(),
            "require-corp".to_owned(),
        )];
        let of = |top: &str| of_response(&Url::parse(top).unwrap(), &headers);
        assert_eq!(
            of("https://a.example/"),
            CrossOriginEmbedderPolicy::RequireCorp
        );
        assert_eq!(
            of("http://localhost:8000/"),
            CrossOriginEmbedderPolicy::RequireCorp
        );
        assert_eq!(
            of("http://a.example/"),
            CrossOriginEmbedderPolicy::UnsafeNone
        );
    }

    #[test]
    fn report_only_and_report_to_parameters_are_parsed() {
        let headers = vec![
            (
                "cross-origin-embedder-policy".to_owned(),
                r#"require-corp; report-to="ep""#.to_owned(),
            ),
            (
                "cross-origin-embedder-policy-report-only".to_owned(),
                r#"credentialless; report-to="ro-ep""#.to_owned(),
            ),
        ];
        let parsed = parse_full(&headers);
        assert_eq!(parsed.value, CrossOriginEmbedderPolicy::RequireCorp);
        assert_eq!(parsed.reporting_endpoint.as_deref(), Some("ep"));
        assert_eq!(
            parsed.report_only_value,
            CrossOriginEmbedderPolicy::Credentialless
        );
        assert_eq!(
            parsed.report_only_reporting_endpoint.as_deref(),
            Some("ro-ep")
        );

        // Non-string report-to parameters are ignored.
        let token_param = vec![(
            "cross-origin-embedder-policy".to_owned(),
            "require-corp; report-to=not-a-string".to_owned(),
        )];
        let parsed = parse_full(&token_param);
        assert_eq!(parsed.value, CrossOriginEmbedderPolicy::RequireCorp);
        assert_eq!(parsed.reporting_endpoint, None);

        // Non-secure contexts drop both enforce and report-only COEP.
        assert_eq!(
            of_response_full(&Url::parse("http://a.example/").unwrap(), &headers),
            EmbedderPolicy::default()
        );
    }

    #[test]
    fn the_report_only_header_is_not_read() {
        let headers = vec![(
            "cross-origin-embedder-policy-report-only".to_owned(),
            "require-corp".to_owned(),
        )];
        assert_eq!(parse(&headers), CrossOriginEmbedderPolicy::UnsafeNone);
    }
}
