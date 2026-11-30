//! `Cross-Origin-Resource-Policy` (Fetch's "cross-origin resource policy
//! check", Chromium's `CrossOriginResourcePolicy::IsBlocked`): a server's
//! say that its response is for its own origin or site alone, which a
//! `no-cors` request of another's doesn't get. Each hop's response is
//! checked, a redirect's too, as Fetch's "HTTP fetch" checks each.
//!
//! The embedder policy of the request's client is an input of the check:
//! `require-corp` takes a missing (or unknown) header for `same-origin`,
//! and so does `credentialless` for a request that goes with credentials.

use protocol::network::{BlockedByResponseReason, CrossOriginEmbedderPolicy};
use url::{Host, Origin, Url};

/// The header's name (lowercase, as the response's headers are kept).
const HEADER: &str = "cross-origin-resource-policy";

/// What a response's header says (Fetch's ABNF: those three, case
/// sensitive; any other value is as none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    SameOrigin,
    SameSite,
    CrossOrigin,
}

fn policy(headers: &[(String, String)]) -> Option<Policy> {
    // More than one is as none (a list isn't a value of the ABNF);
    // Chromium joins them with ", ", which parses as none too.
    let mut values = headers
        .iter()
        .filter(|(name, _)| name == HEADER)
        .map(|(_, value)| value.trim_matches([' ', '\t']));
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    match value {
        "same-origin" => Some(Policy::SameOrigin),
        "same-site" => Some(Policy::SameSite),
        "cross-origin" => Some(Policy::CrossOrigin),
        _ => None,
    }
}

/// HTML's "schemelessly same site", as Chromium's `ShouldAllowSameSite`
/// has it: of the same registrable domain (or host, where there is none),
/// whatever the scheme; never for an IP address, which serves many sites
/// ("Different sites might be served from the same IP address - they
/// should still be considered to be different sites"), nor an opaque
/// origin.
fn schemelessly_same_site(initiator: &Origin, url: &Url) -> bool {
    let Origin::Tuple(_, initiator_host, _) = initiator else {
        return false;
    };
    let (Host::Domain(initiator_name), Some(Host::Domain(name))) = (initiator_host, url.host())
    else {
        return false;
    };
    let domain = |name: &str| {
        site::Site::of(&Origin::Tuple(
            "https".to_owned(),
            Host::Domain(name.to_owned()),
            443,
        ))
        .registrable_domain_or_host()
        .map(str::to_owned)
    };
    domain(initiator_name) == domain(name)
}

/// Why the response at `url` with `headers` is blocked for a `no-cors`
/// request from `initiator` (serialized; `null` for an opaque origin) of a
/// client of `embedder` policy, which went `with_credentials` or not, if
/// it is (Fetch's "cross-origin resource policy internal check", not for
/// a navigation; Chromium's `CrossOriginResourcePolicy::IsBlocked`, which
/// gives the reason).
pub(crate) fn blocks(
    initiator: &str,
    url: &Url,
    headers: &[(String, String)],
    embedder: CrossOriginEmbedderPolicy,
    with_credentials: bool,
) -> Option<BlockedByResponseReason> {
    // Fetch: "If policy is neither `same-origin`, `same-site`, nor
    // `cross-origin`, then set policy to null"; then `require-corp`, or
    // `credentialless` with credentials, takes null for `same-origin`.
    let defaulted = match embedder {
        CrossOriginEmbedderPolicy::UnsafeNone => false,
        CrossOriginEmbedderPolicy::RequireCorp => true,
        CrossOriginEmbedderPolicy::Credentialless => with_credentials,
    };
    let (policy, by_embedder) = match policy(headers) {
        None if defaulted => (Some(Policy::SameOrigin), true),
        policy => (policy, false),
    };
    let initiator = match Url::parse(initiator) {
        Ok(initiator) if initiator.origin().is_tuple() => initiator.origin(),
        _ => Origin::new_opaque(),
    };
    match policy {
        None | Some(Policy::CrossOrigin) => None,
        Some(_) if initiator == url.origin() => None,
        Some(Policy::SameOrigin) if by_embedder => {
            Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep)
        }
        Some(Policy::SameOrigin) => Some(BlockedByResponseReason::CorpNotSameOrigin),
        Some(Policy::SameSite) => {
            let secure = |scheme: &str| scheme == "https";
            let initiator_secure =
                matches!(&initiator, Origin::Tuple(scheme, ..) if secure(scheme));
            (!(schemelessly_same_site(&initiator, url)
                && (initiator_secure || !secure(url.scheme()))))
            .then_some(BlockedByResponseReason::CorpNotSameSite)
        }
    }
}

/// Why a child frame's navigation response at `url` with `headers` is
/// blocked for a parent of origin `parent` (serialized; `null` for an
/// opaque one) and embedder policy `embedder`, if it is (HTML's
/// "cross-origin resource policy check" of a child navigable's response,
/// each step of its redirects too; Chromium's `IsNavigationBlocked`, from
/// `NavigationRequest::EnforceCOEP`): none checked for a parent of
/// `unsafe-none`, as Chromium's; a navigation goes with credentials, so
/// `credentialless` takes no header for `same-origin` too.
pub fn blocks_navigation(
    parent: &str,
    url: &Url,
    headers: &[(String, String)],
    embedder: CrossOriginEmbedderPolicy,
) -> Option<BlockedByResponseReason> {
    if embedder == CrossOriginEmbedderPolicy::UnsafeNone {
        return None;
    }
    blocks(parent, url, headers, embedder, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `blocks` for a client of `embedder` policy, with or without
    /// credentials.
    fn reason_for(
        embedder: CrossOriginEmbedderPolicy,
        with_credentials: bool,
        initiator: &str,
        url: &str,
        value: Option<&str>,
    ) -> Option<BlockedByResponseReason> {
        let headers: Vec<(String, String)> = value
            .map(|value| (HEADER.to_owned(), value.to_owned()))
            .into_iter()
            .collect();
        blocks(
            initiator,
            &Url::parse(url).unwrap(),
            &headers,
            embedder,
            with_credentials,
        )
    }

    /// `require-corp` takes no header, or one that says nothing, for
    /// `same-origin`, whether the request had credentials or not: blocked
    /// from another origin, with its own reason; a header that says
    /// something is as it says.
    #[test]
    fn require_corp_takes_no_header_for_same_origin() {
        let require = CrossOriginEmbedderPolicy::RequireCorp;
        let defaulted =
            Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep);
        for with_credentials in [true, false] {
            for value in [None, Some("Same-Origin"), Some("")] {
                assert_eq!(
                    reason_for(
                        require,
                        with_credentials,
                        "https://b.example",
                        "https://a.example/x",
                        value
                    ),
                    defaulted,
                    "{value:?}"
                );
            }
        }
        assert_eq!(
            reason_for(
                require,
                true,
                "https://a.example",
                "https://a.example/x",
                None
            ),
            None,
            "its own origin's"
        );
        assert_eq!(
            reason_for(require, true, "null", "https://a.example/x", None),
            defaulted,
            "an opaque initiator's"
        );
        assert_eq!(
            reason_for(
                require,
                true,
                "https://b.example",
                "https://a.example/x",
                Some("cross-origin")
            ),
            None
        );
        assert_eq!(
            reason_for(
                require,
                true,
                "https://b.example",
                "https://a.example/x",
                Some("same-origin")
            ),
            Some(BlockedByResponseReason::CorpNotSameOrigin),
            "a header's own reason"
        );
        assert_eq!(
            reason_for(
                require,
                true,
                "https://www.a.example",
                "https://a.example/x",
                Some("same-site")
            ),
            None
        );
    }

    /// `credentialless` takes no header for `same-origin` only for a
    /// request that went with credentials (one without has nothing of the
    /// user's to leak).
    #[test]
    fn credentialless_takes_no_header_for_same_origin_with_credentials() {
        let credentialless = CrossOriginEmbedderPolicy::Credentialless;
        assert_eq!(
            reason_for(
                credentialless,
                false,
                "https://b.example",
                "https://a.example/x",
                None
            ),
            None
        );
        assert_eq!(
            reason_for(
                credentialless,
                true,
                "https://b.example",
                "https://a.example/x",
                None
            ),
            Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep)
        );
        assert_eq!(
            reason_for(
                credentialless,
                false,
                "https://b.example",
                "https://a.example/x",
                Some("same-origin")
            ),
            Some(BlockedByResponseReason::CorpNotSameOrigin),
            "a header still says what it says"
        );
    }

    /// A child frame's response is checked for its parent of an embedder
    /// policy (`credentialless` as `require-corp`: a navigation has
    /// credentials); for one of none, not even its header.
    #[test]
    fn a_child_frames_response_is_checked_for_its_parents_policy() {
        let navigation = |embedder, value: Option<&str>| {
            let headers: Vec<(String, String)> = value
                .map(|value| (HEADER.to_owned(), value.to_owned()))
                .into_iter()
                .collect();
            blocks_navigation(
                "https://b.example",
                &Url::parse("https://a.example/frame").unwrap(),
                &headers,
                embedder,
            )
        };
        let defaulted =
            Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep);
        assert_eq!(
            navigation(CrossOriginEmbedderPolicy::RequireCorp, None),
            defaulted
        );
        assert_eq!(
            navigation(CrossOriginEmbedderPolicy::Credentialless, None),
            defaulted
        );
        assert_eq!(
            navigation(CrossOriginEmbedderPolicy::RequireCorp, Some("cross-origin")),
            None
        );
        assert_eq!(
            navigation(CrossOriginEmbedderPolicy::UnsafeNone, Some("same-origin")),
            None,
            "not checked"
        );
    }

    /// `unsafe-none` takes no header for anything.
    #[test]
    fn unsafe_none_takes_no_header_for_nothing() {
        assert_eq!(
            reason_for(
                CrossOriginEmbedderPolicy::UnsafeNone,
                true,
                "https://b.example",
                "https://a.example/x",
                None
            ),
            None
        );
    }

    fn blocked(initiator: &str, url: &str, value: Option<&str>) -> bool {
        let headers: Vec<(String, String)> = value
            .map(|value| (HEADER.to_owned(), value.to_owned()))
            .into_iter()
            .collect();
        let reason = blocks(
            initiator,
            &Url::parse(url).unwrap(),
            &headers,
            CrossOriginEmbedderPolicy::UnsafeNone,
            true,
        );
        // Each policy's own.
        let expected = match value.map(str::trim) {
            Some("same-site") => BlockedByResponseReason::CorpNotSameSite,
            _ => BlockedByResponseReason::CorpNotSameOrigin,
        };
        assert!(reason.is_none_or(|reason| reason == expected), "{reason:?}");
        reason.is_some()
    }

    /// No header, `cross-origin`, and any value that isn't one of the
    /// three (case and all): allowed, from anywhere.
    #[test]
    fn what_says_nothing_allows_anyone() {
        for value in [
            None,
            Some("cross-origin"),
            Some("Same-Origin"),
            Some("same-origin, same-site"),
            Some(""),
        ] {
            assert!(
                !blocked("https://b.example", "https://a.example/x", value),
                "{value:?}"
            );
        }
    }

    #[test]
    fn same_origin_is_for_the_origin_alone() {
        let url = "https://a.example/x";
        assert!(!blocked("https://a.example", url, Some("same-origin")));
        assert!(!blocked("https://a.example", url, Some(" same-origin\t")));
        for initiator in [
            "https://www.a.example",
            "http://a.example",
            "https://a.example:444",
            "null",
        ] {
            assert!(blocked(initiator, url, Some("same-origin")), "{initiator}");
        }
    }

    /// The same site whatever the scheme, but an `https:` response not for
    /// an `http:` initiator; never an IP address's other origins, nor an
    /// opaque initiator.
    #[test]
    fn same_site_is_for_the_site_alone() {
        let value = Some("same-site");
        assert!(!blocked(
            "https://www.a.example",
            "https://a.example/x",
            value
        ));
        assert!(!blocked(
            "https://a.example",
            "http://shop.a.example/x",
            value
        ));
        assert!(blocked(
            "http://a.example",
            "https://shop.a.example/x",
            value
        ));
        assert!(!blocked(
            "http://a.example",
            "http://shop.a.example/x",
            value
        ));
        assert!(blocked("https://b.example", "https://a.example/x", value));
        assert!(blocked(
            "http://127.0.0.1:8000",
            "http://127.0.0.1:8001/x",
            value
        ));
        assert!(!blocked(
            "http://127.0.0.1:8000",
            "http://127.0.0.1:8000/x",
            value
        ));
        assert!(blocked("null", "https://a.example/x", value));
        // `localhost` has no registrable domain: its host is its site.
        assert!(!blocked(
            "http://localhost:1",
            "http://localhost:2/x",
            value
        ));
        assert!(blocked(
            "http://a.localhost:1",
            "http://localhost:2/x",
            value
        ));
    }

    /// Two of the header are as none: allowed.
    #[test]
    fn more_than_one_is_none() {
        let headers = vec![
            (HEADER.to_owned(), "same-origin".to_owned()),
            (HEADER.to_owned(), "same-origin".to_owned()),
        ];
        assert_eq!(
            blocks(
                "https://b.example",
                &Url::parse("https://a.example/").unwrap(),
                &headers,
                CrossOriginEmbedderPolicy::UnsafeNone,
                true,
            ),
            None
        );
    }
}
