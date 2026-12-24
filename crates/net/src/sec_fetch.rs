//! Fetch Metadata request headers (`Sec-Fetch-Site`, `Sec-Fetch-Mode`,
//! `Sec-Fetch-Dest`, `Sec-Fetch-User`; W3C Fetch Metadata Request Headers,
//! Chromium's `services/network/sec_header_helpers.cc`).
//!
//! Headers are only attached when the target URL is potentially trustworthy
//! (`https:`, or `http:` to loopback / `localhost` / `*.localhost`). On
//! redirects, `Sec-Fetch-Site` takes the worst relationship between the target
//! URL and the initiator plus every prior URL in the redirect chain, except for
//! browser-initiated navigations (no initiator), which stay `none`.

use protocol::network::{RequestDestination, RequestMode, ResourceRequest};
use url::{Origin, Url};

use crate::cookies::{StorageAccessStatus, is_potentially_trustworthy};

/// The relation between a request's initiator / prior hops and the target URL
/// (`Sec-Fetch-Site`, ordered from strictest to loosest).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SiteRelation {
    SameOrigin,
    SameSite,
    CrossSite,
}

fn parse_origin(serialized: &str) -> Origin {
    Url::parse(serialized).map_or_else(|_| Origin::new_opaque(), |url| url.origin())
}

/// Relation between `candidate` and `target` (HTML's same-origin and schemeful
/// same-site, `net::SchemefulSite`). An opaque origin matches nothing.
fn relation(candidate: &Origin, target: &Origin) -> SiteRelation {
    if candidate == target {
        SiteRelation::SameOrigin
    } else if site::Site::of(candidate) == site::Site::of(target) {
        SiteRelation::SameSite
    } else {
        SiteRelation::CrossSite
    }
}

/// The request's authoritative initiator: the browser's `TrustedParams`'s when
/// present (which is `None` for a browser-initiated navigation and `Some("null")`
/// for an opaque context), falling back to `request.initiator` only when no
/// `TrustedParams` were given (standalone `net` tests).
fn effective_initiator(request: &ResourceRequest) -> Option<&str> {
    match &request.trusted {
        Some(trusted) => trusted.initiator.as_deref(),
        None => request.initiator.as_deref(),
    }
}

/// `Sec-Fetch-Site` for a request from `initiator` (`None`: browser-initiated)
/// whose previous hops are `url_chain` and whose current hop is `target`
/// (`SetSecFetchSiteHeader`).
fn site_value(initiator: Option<&str>, url_chain: &[Url], target: &Url) -> &'static str {
    let Some(initiator) = initiator else {
        return "none";
    };
    let target_origin = target.origin();
    let initiator_origin = parse_origin(initiator);
    let mut worst = relation(&initiator_origin, &target_origin);
    for prior in url_chain {
        if worst == SiteRelation::CrossSite {
            break;
        }
        match relation(&prior.origin(), &target_origin) {
            SiteRelation::SameOrigin => {}
            SiteRelation::SameSite => worst = SiteRelation::SameSite,
            SiteRelation::CrossSite => worst = SiteRelation::CrossSite,
        }
    }
    match worst {
        SiteRelation::SameOrigin => "same-origin",
        SiteRelation::SameSite => "same-site",
        SiteRelation::CrossSite => "cross-site",
    }
}

/// `Sec-Fetch-Mode` (`SetSecFetchModeHeader`).
fn mode_value(mode: RequestMode) -> &'static str {
    match mode {
        RequestMode::SameOrigin => "same-origin",
        RequestMode::NoCors => "no-cors",
        RequestMode::Cors => "cors",
        RequestMode::Navigate => "navigate",
    }
}

/// `Sec-Fetch-Dest` (`SetSecFetchDestHeader`).
fn dest_value(destination: RequestDestination) -> &'static str {
    match destination {
        RequestDestination::Document => "document",
        RequestDestination::Iframe => "iframe",
        RequestDestination::Style => "style",
        RequestDestination::Image => "image",
        RequestDestination::Font => "font",
        RequestDestination::Audio => "audio",
        RequestDestination::Video => "video",
        RequestDestination::Script => "script",
        RequestDestination::Json => "json",
        RequestDestination::Worker => "worker",
        RequestDestination::SharedWorker => "sharedworker",
        RequestDestination::Report => "report",
        RequestDestination::Empty => "empty",
    }
}

/// Appends the `Sec-Fetch-*` headers for one hop of `request` going to `target`
/// after `url_chain` (`SetFetchMetadataHeaders`), if `target` is potentially
/// trustworthy.
pub(crate) fn add_headers(
    request: &ResourceRequest,
    url_chain: &[Url],
    target: &Url,
    storage_access: Option<StorageAccessStatus>,
    headers: &mut Vec<(String, String)>,
) {
    if !is_potentially_trustworthy(target) {
        return;
    }
    let initiator = effective_initiator(request);
    headers.push((
        "Sec-Fetch-Dest".to_owned(),
        dest_value(request.destination).to_owned(),
    ));
    headers.push((
        "Sec-Fetch-Mode".to_owned(),
        mode_value(request.mode).to_owned(),
    ));
    headers.push((
        "Sec-Fetch-Site".to_owned(),
        site_value(initiator, url_chain, target).to_owned(),
    ));
    if request.mode == RequestMode::Navigate
        && request
            .trusted
            .as_ref()
            .is_some_and(|trusted| trusted.has_user_activation)
    {
        headers.push(("Sec-Fetch-User".to_owned(), "?1".to_owned()));
    }
    if let Some(status) = storage_access {
        headers.push((
            "Sec-Fetch-Storage-Access".to_owned(),
            status.header_value().to_owned(),
        ));
    }
}

/// Appends the Fetch Metadata headers for a WebSocket opening handshake whose
/// URL has already been mapped from `ws:`/`wss:` to `http:`/`https:`, when
/// `http_target` is potentially trustworthy.
pub(crate) fn add_websocket_headers(
    initiator: &Origin,
    http_target: &Url,
    storage_access: Option<StorageAccessStatus>,
    headers: &mut Vec<(String, String)>,
) {
    if !is_potentially_trustworthy(http_target) {
        return;
    }
    let site = match relation(initiator, &http_target.origin()) {
        SiteRelation::SameOrigin => "same-origin",
        SiteRelation::SameSite => "same-site",
        SiteRelation::CrossSite => "cross-site",
    };
    headers.push(("Sec-Fetch-Dest".to_owned(), "websocket".to_owned()));
    headers.push(("Sec-Fetch-Mode".to_owned(), "websocket".to_owned()));
    headers.push(("Sec-Fetch-Site".to_owned(), site.to_owned()));
    if let Some(status) = storage_access {
        headers.push((
            "Sec-Fetch-Storage-Access".to_owned(),
            status.header_value().to_owned(),
        ));
    }
}

/// Appends the `Sec-Fetch-*` headers for a CORS preflight `OPTIONS` request to
/// `target` (`PreflightController::CreatePreflightRequest` +
/// `SetFetchMetadataHeaders`): `Sec-Fetch-Dest: empty`, `Sec-Fetch-Mode: cors`,
/// `Sec-Fetch-Site` by `request`'s initiator and `url_chain` (CORS origin
/// tainting only affects `Origin: null`, not `Sec-Fetch-Site`), and never
/// `Sec-Fetch-User`.
pub(crate) fn add_preflight_headers(
    request: &ResourceRequest,
    url_chain: &[Url],
    target: &Url,
    headers: &mut Vec<(String, String)>,
) {
    if !is_potentially_trustworthy(target) {
        return;
    }
    let site = site_value(effective_initiator(request), url_chain, target);
    headers.push(("Sec-Fetch-Dest".to_owned(), "empty".to_owned()));
    headers.push(("Sec-Fetch-Mode".to_owned(), "cors".to_owned()));
    headers.push(("Sec-Fetch-Site".to_owned(), site.to_owned()));
}

#[cfg(test)]
mod tests {
    use protocol::network::TrustedParams;

    use super::*;

    fn url(spec: &str) -> Url {
        Url::parse(spec).unwrap()
    }

    fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn collect(request: &ResourceRequest, chain: &[&str], target: &str) -> Vec<(String, String)> {
        let chain: Vec<Url> = chain.iter().map(|s| url(s)).collect();
        let target = url(target);
        let mut headers = Vec::new();
        add_headers(request, &chain, &target, None, &mut headers);
        headers
    }

    #[test]
    fn every_destination_and_mode_maps_to_its_token() {
        let destinations = [
            (RequestDestination::Document, "document"),
            (RequestDestination::Iframe, "iframe"),
            (RequestDestination::Style, "style"),
            (RequestDestination::Image, "image"),
            (RequestDestination::Font, "font"),
            (RequestDestination::Audio, "audio"),
            (RequestDestination::Video, "video"),
            (RequestDestination::Script, "script"),
            (RequestDestination::Json, "json"),
            (RequestDestination::Worker, "worker"),
            (RequestDestination::SharedWorker, "sharedworker"),
            (RequestDestination::Empty, "empty"),
        ];
        for (destination, expected) in destinations {
            let mut request = ResourceRequest::try_new("https://a.example/", destination).unwrap();
            request.initiator = Some("https://a.example".to_owned());
            let headers = collect(&request, &[], "https://a.example/");
            assert_eq!(header(&headers, "Sec-Fetch-Dest"), Some(expected));
        }

        let modes = [
            (RequestMode::SameOrigin, "same-origin"),
            (RequestMode::NoCors, "no-cors"),
            (RequestMode::Cors, "cors"),
            (RequestMode::Navigate, "navigate"),
        ];
        for (mode, expected) in modes {
            let mut request =
                ResourceRequest::try_new("https://a.example/", RequestDestination::Empty).unwrap();
            request.mode = mode;
            request.initiator = Some("https://a.example".to_owned());
            let headers = collect(&request, &[], "https://a.example/");
            assert_eq!(header(&headers, "Sec-Fetch-Mode"), Some(expected));
        }
    }

    #[test]
    fn only_potentially_trustworthy_targets_get_headers() {
        let mut request =
            ResourceRequest::try_new("https://a.example/", RequestDestination::Empty).unwrap();
        request.mode = RequestMode::Cors;
        request.initiator = Some("https://a.example".to_owned());

        for trustworthy in [
            "https://a.example/x",
            "http://localhost/x",
            "http://sub.localhost:8000/x",
            "http://localhost.:8000/x",
            "http://127.0.0.1:8000/x",
            "http://127.2.3.4/x",
            "http://[::1]:8000/x",
        ] {
            let headers = collect(&request, &[], trustworthy);
            assert!(
                !headers.is_empty(),
                "expected headers for trustworthy {trustworthy}"
            );
        }

        for untrustworthy in [
            "http://a.example/x",
            "http://notlocalhost/x",
            "http://192.168.1.1/x",
        ] {
            let headers = collect(&request, &[], untrustworthy);
            assert!(
                headers.is_empty(),
                "expected no headers for untrustworthy {untrustworthy}: {headers:?}"
            );
        }
    }

    #[test]
    fn site_relations_and_redirect_chains() {
        let site = |initiator: Option<&str>, chain: &[&str], target: &str| {
            let mut request = ResourceRequest::try_new(target, RequestDestination::Empty).unwrap();
            request.mode = RequestMode::Cors;
            request.trusted = Some(TrustedParams {
                initiator: initiator.map(str::to_owned),
                ..TrustedParams::default()
            });
            let headers = collect(&request, chain, target);
            header(&headers, "Sec-Fetch-Site").unwrap().to_owned()
        };

        // Browser-initiated (no initiator) stays `none` across redirects.
        assert_eq!(site(None, &[], "https://a.example/"), "none");
        assert_eq!(
            site(
                None,
                &["https://a.example/", "http://b.example/"],
                "https://c.example/"
            ),
            "none"
        );

        // Direct relations.
        assert_eq!(
            site(Some("https://a.example"), &[], "https://a.example/x"),
            "same-origin"
        );
        assert_eq!(
            site(Some("https://a.example"), &[], "https://sub.a.example/x"),
            "same-site"
        );
        assert_eq!(
            site(Some("https://a.example"), &[], "https://a.example:8443/x"),
            "same-site"
        );
        assert_eq!(
            site(
                Some("http://127.0.0.1:8000"),
                &[],
                "http://127.0.0.1:8001/x"
            ),
            "same-site"
        );
        assert_eq!(
            site(Some("https://a.example"), &[], "https://b.example/x"),
            "cross-site"
        );
        // Trailing dot is cross-site (`trailing-dot.https.sub.any.js`).
        assert_eq!(
            site(Some("https://a.example"), &[], "https://a.example./x"),
            "cross-site"
        );
        // Scheme upgrade/mismatch is cross-site (schemeful same-site).
        assert_eq!(
            site(Some("http://a.example"), &[], "https://a.example/x"),
            "cross-site"
        );
        // Opaque initiator (`null`) is cross-site.
        assert_eq!(site(Some("null"), &[], "https://a.example/x"), "cross-site");

        // Redirect chains take the worst relation against the current target.
        assert_eq!(
            site(
                Some("https://a.example"),
                &["https://a.example/1"],
                "https://a.example/2"
            ),
            "same-origin"
        );
        assert_eq!(
            site(
                Some("https://a.example"),
                &["https://sub.a.example/1"],
                "https://a.example/2"
            ),
            "same-site"
        );
        assert_eq!(
            site(
                Some("https://a.example"),
                &["https://a.example/1", "https://b.example/2"],
                "https://a.example/3"
            ),
            "cross-site"
        );
        // Once same-site in the chain, a later same-origin hop does not upgrade it.
        assert_eq!(
            site(
                Some("https://a.example"),
                &["https://sub.a.example/1", "https://a.example/2"],
                "https://a.example/3"
            ),
            "same-site"
        );
        // Once cross-site in the chain, a later same-site hop does not upgrade it.
        assert_eq!(
            site(
                Some("https://a.example"),
                &["https://b.example/1", "https://sub.a.example/2"],
                "https://a.example/3"
            ),
            "cross-site"
        );
        // HTTPS -> HTTP -> HTTPS downgrade-upgrade is cross-site.
        assert_eq!(
            site(
                Some("https://a.example"),
                &["https://a.example/1", "http://a.example/2"],
                "https://a.example/3"
            ),
            "cross-site"
        );
    }

    #[test]
    fn trusted_initiator_takes_precedence_over_request_initiator() {
        // Browser navigation (`trusted.initiator: None`) wins even if `request.initiator` were set.
        let mut browser_nav =
            ResourceRequest::try_new("https://a.example/", RequestDestination::Document).unwrap();
        browser_nav.mode = RequestMode::Navigate;
        browser_nav.initiator = Some("https://a.example".to_owned());
        browser_nav.trusted = Some(TrustedParams {
            initiator: None,
            ..TrustedParams::default()
        });
        let headers = collect(&browser_nav, &[], "https://a.example/");
        assert_eq!(header(&headers, "Sec-Fetch-Site"), Some("none"));

        // Opaque trusted context (`Some("null")`) wins over a tuple `request.initiator`.
        let mut opaque =
            ResourceRequest::try_new("https://a.example/", RequestDestination::Empty).unwrap();
        opaque.initiator = Some("https://a.example".to_owned());
        opaque.trusted = Some(TrustedParams {
            initiator: Some("null".to_owned()),
            ..TrustedParams::default()
        });
        let headers = collect(&opaque, &[], "https://a.example/");
        assert_eq!(header(&headers, "Sec-Fetch-Site"), Some("cross-site"));
    }

    #[test]
    fn sec_fetch_user_only_for_user_activated_navigations() {
        let mut nav =
            ResourceRequest::try_new("https://a.example/", RequestDestination::Document).unwrap();
        nav.mode = RequestMode::Navigate;
        nav.trusted = Some(TrustedParams {
            has_user_activation: true,
            ..TrustedParams::default()
        });
        assert_eq!(
            header(&collect(&nav, &[], "https://a.example/"), "Sec-Fetch-User"),
            Some("?1")
        );

        // Without user activation: omitted.
        nav.trusted.as_mut().unwrap().has_user_activation = false;
        assert_eq!(
            header(&collect(&nav, &[], "https://a.example/"), "Sec-Fetch-User"),
            None
        );

        // Non-navigate mode: omitted even if `has_user_activation` is set.
        nav.trusted.as_mut().unwrap().has_user_activation = true;
        for mode in [
            RequestMode::Cors,
            RequestMode::NoCors,
            RequestMode::SameOrigin,
        ] {
            nav.mode = mode;
            assert_eq!(
                header(&collect(&nav, &[], "https://a.example/"), "Sec-Fetch-User"),
                None,
                "{mode:?}"
            );
        }

        // Without trusted params: omitted.
        nav.mode = RequestMode::Navigate;
        nav.trusted = None;
        assert_eq!(
            header(&collect(&nav, &[], "https://a.example/"), "Sec-Fetch-User"),
            None
        );
    }

    #[test]
    fn preflight_headers_use_cors_empty_and_respect_chain_and_trust() {
        let mut request =
            ResourceRequest::try_new("https://b.example/api", RequestDestination::Script).unwrap();
        request.mode = RequestMode::Cors;
        request.trusted = Some(TrustedParams {
            initiator: Some("https://a.example".to_owned()),
            has_user_activation: true,
            ..TrustedParams::default()
        });

        let mut headers = Vec::new();
        add_preflight_headers(
            &request,
            &[],
            &url("https://sub.a.example/api"),
            &mut headers,
        );
        assert_eq!(header(&headers, "Sec-Fetch-Dest"), Some("empty"));
        assert_eq!(header(&headers, "Sec-Fetch-Mode"), Some("cors"));
        assert_eq!(header(&headers, "Sec-Fetch-Site"), Some("same-site"));
        assert_eq!(header(&headers, "Sec-Fetch-User"), None);

        // Redirect chain through a cross-site hop downgrades the preflight too.
        let mut bounced = Vec::new();
        add_preflight_headers(
            &request,
            &[url("https://b.example/hop")],
            &url("https://a.example/api"),
            &mut bounced,
        );
        assert_eq!(header(&bounced, "Sec-Fetch-Site"), Some("cross-site"));

        // Non-trustworthy target gets no headers.
        let mut insecure = Vec::new();
        add_preflight_headers(&request, &[], &url("http://b.example/api"), &mut insecure);
        assert!(insecure.is_empty());
    }

    #[test]
    fn storage_access_header_emits_for_trustworthy_targets_only() {
        let req =
            ResourceRequest::try_new("https://idp.example/api", RequestDestination::Empty).unwrap();
        for (status, expected) in [
            (StorageAccessStatus::None, "none"),
            (StorageAccessStatus::Inactive, "inactive"),
            (StorageAccessStatus::Active, "active"),
        ] {
            let mut headers = Vec::new();
            add_headers(
                &req,
                &[],
                &url("https://idp.example/api"),
                Some(status),
                &mut headers,
            );
            assert_eq!(header(&headers, "Sec-Fetch-Storage-Access"), Some(expected));

            let mut ws = Vec::new();
            add_websocket_headers(
                &url("https://news.example").origin(),
                &url("https://idp.example/ws"),
                Some(status),
                &mut ws,
            );
            assert_eq!(header(&ws, "Sec-Fetch-Storage-Access"), Some(expected));
        }

        // Omitted when status is None or target is not potentially trustworthy.
        let mut first_party = Vec::new();
        add_headers(
            &req,
            &[],
            &url("https://idp.example/api"),
            None,
            &mut first_party,
        );
        assert_eq!(header(&first_party, "Sec-Fetch-Storage-Access"), None);

        let mut insecure = Vec::new();
        add_headers(
            &req,
            &[],
            &url("http://idp.example/api"),
            Some(StorageAccessStatus::Active),
            &mut insecure,
        );
        assert!(insecure.is_empty());
    }
}
