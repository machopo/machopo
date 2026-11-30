//! A response's `Cross-Origin-Embedder-Policy` (HTML's embedder policy):
//! whether what the document or worker it brings embeds of other origins
//! has to say it may be embedded, or comes without credentials.

use protocol::network::CrossOriginEmbedderPolicy;
use url::Url;

/// The `Cross-Origin-Embedder-Policy` of a response with `headers` (names
/// lowercase), as Chromium's `ParseCrossOriginEmbedderPolicy` reads it: a
/// structured field item that is the token `require-corp` or
/// `credentialless`, its parameters ignored (`report-to` among them: no
/// reporting); any other is none (`unsafe-none`). Several headers are
/// their values joined with `", "`, a list, not an item: none.
/// `Cross-Origin-Embedder-Policy-Report-Only` isn't read.
pub fn parse(headers: &[(String, String)]) -> CrossOriginEmbedderPolicy {
    let mut values = headers
        .iter()
        .filter(|(name, _)| name == "cross-origin-embedder-policy")
        .map(|(_, value)| value.as_str());
    let Some(first) = values.next() else {
        return CrossOriginEmbedderPolicy::UnsafeNone;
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
        return CrossOriginEmbedderPolicy::UnsafeNone;
    };
    match item.bare_item.as_token().map(|token| token.as_str()) {
        Some("require-corp") => CrossOriginEmbedderPolicy::RequireCorp,
        Some("credentialless") => CrossOriginEmbedderPolicy::Credentialless,
        _ => CrossOriginEmbedderPolicy::UnsafeNone,
    }
}

/// The policy a document or worker from a response with `headers` has,
/// whose top-level document is at `top_level_url` (HTML's top-level
/// creation URL: the document's own for a top-level one): its header's if
/// that is a secure context's (potentially trustworthy), else none (HTML's
/// "obtain an embedder policy": "If environment is a non-secure context,
/// then return policy"; Chromium's
/// `NavigationRequest::ComputeCrossOriginEmbedderPolicy`).
pub fn of_response(top_level_url: &Url, headers: &[(String, String)]) -> CrossOriginEmbedderPolicy {
    if !crate::cookies::is_potentially_trustworthy(top_level_url) {
        return CrossOriginEmbedderPolicy::UnsafeNone;
    }
    parse(headers)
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
    fn the_report_only_header_is_not_read() {
        let headers = vec![(
            "cross-origin-embedder-policy-report-only".to_owned(),
            "require-corp".to_owned(),
        )];
        assert_eq!(parse(&headers), CrossOriginEmbedderPolicy::UnsafeNone);
    }
}
