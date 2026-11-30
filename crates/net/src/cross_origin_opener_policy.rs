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

/// The `Cross-Origin-Opener-Policy` of a response with `headers` (names
/// lowercase), as Chromium's `ParseCrossOriginOpenerPolicy` reads it: a
/// structured field item that is one of the four tokens, its parameters
/// ignored (`report-to` among them: no reporting); any other is none
/// (`unsafe-none`). Several headers are their values joined with `", "`
/// (as Chromium's `GetNormalizedHeader` has them), which is a list, not an
/// item: none. `Cross-Origin-Opener-Policy-Report-Only` isn't read.
pub fn parse(headers: &[(String, String)]) -> CrossOriginOpenerPolicy {
    let mut values = headers
        .iter()
        .filter(|(name, _)| name == "cross-origin-opener-policy")
        .map(|(_, value)| value.as_str());
    let Some(first) = values.next() else {
        return CrossOriginOpenerPolicy::UnsafeNone;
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
        return CrossOriginOpenerPolicy::UnsafeNone;
    };
    match item.bare_item.as_token().map(|token| token.as_str()) {
        Some("same-origin") => CrossOriginOpenerPolicy::SameOrigin,
        Some("same-origin-allow-popups") => CrossOriginOpenerPolicy::SameOriginAllowPopups,
        Some("noopener-allow-popups") => CrossOriginOpenerPolicy::NoopenerAllowPopups,
        _ => CrossOriginOpenerPolicy::UnsafeNone,
    }
}

/// The policy a top-level document from the response at `url` with
/// `headers` has: its header's if `url` is a secure context's (potentially
/// trustworthy), else none (HTML's "obtain an opener policy": "If
/// reservedEnvironment is a non-secure context, then return
/// "unsafe-none""; Chromium's `SanitizeCoopHeaders`); `same-origin` with
/// the response's embedder policy compatible with cross-origin isolation
/// is `same-origin-plus-COEP` (Chromium's `AugmentCoopWithCoep`, as the
/// network service parses a response's headers, a redirect's too). A child
/// frame's document has none whatever it says: that is its caller's to
/// know.
pub fn of_response(url: &Url, headers: &[(String, String)]) -> CrossOriginOpenerPolicy {
    if !crate::cookies::is_potentially_trustworthy(url) {
        return CrossOriginOpenerPolicy::UnsafeNone;
    }
    match parse(headers) {
        CrossOriginOpenerPolicy::SameOrigin
            if crate::cross_origin_embedder_policy::parse(headers)
                .compatible_with_cross_origin_isolation() =>
        {
            CrossOriginOpenerPolicy::SameOriginPlusCoep
        }
        policy => policy,
    }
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
}
