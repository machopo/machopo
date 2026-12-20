//! What a request's entry is kept under (Chromium's
//! `HttpCache::GenerateCacheKey`, with the cache split by
//! `NetworkIsolationKey` as Chrome has it): the top-level frame's site, the
//! frame's site and the URL, so that a page can't tell from the cache what
//! another site's pages loaded.
//!
//! The key is Chromium's string: `1/0/_dk_`, then `s_` for a child frame's
//! document and `cn_` for a main frame's navigation another site started,
//! then the two sites and the URL, each after a space. The first field is
//! whether the hop sends credentials, `1/` or `0/` (Chromium's
//! `SplitCacheByIncludeCredentials`, behind a feature it doesn't turn on by
//! default; machopo does): what a request without them gets mustn't be
//! what one with them stored, a page of `Cross-Origin-Embedder-Policy:
//! credentialless` the user's own answer from another origin. The second
//! is `0/`, no upload (only `GET`s and `HEAD`s are read from it).
//! A navigation's sites are its URL's at each hop: a main frame's both, a
//! child frame's its own.

use protocol::network::{RequestDestination, ResourceRequest, TrustedParams};
use site::Site;
use url::{Origin, Url};

/// The network partition a cache entry belongs to: top-level site, frame site,
/// and whether a cross-site ancestor sits between them (`A -> B -> A` double
/// partitioning, encoded as `x_` in the cache key).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CachePartition {
    pub(crate) top_site: String,
    pub(crate) frame_site: String,
    pub(crate) cross_site_ancestor: bool,
}

/// Whether `trusted.site_for_cookies` matches `top_site` (first-party chain
/// without a cross-site ancestor).
fn trusted_site_for_cookies_matches(trusted: &TrustedParams, top_site: &str) -> bool {
    trusted
        .site_for_cookies
        .as_deref()
        .and_then(|site| Url::parse(site).ok())
        .is_some_and(|url| Site::of_url(&url).serialize() == top_site)
}

/// The network partition of `request`'s hop to `url`; `None` when it has no
/// site to be kept under (an opaque top-level frame or frame, or a request
/// without trusted params).
pub(crate) fn partition_for(request: &ResourceRequest, url: &Url) -> Option<CachePartition> {
    let trusted = request.trusted.as_ref()?;
    let url_site = Site::of_url(url);
    if url_site.is_opaque() {
        return None;
    }
    let (top_site, frame_site) = match request.destination {
        RequestDestination::Document => (url_site.serialize(), url_site.serialize()),
        RequestDestination::Iframe => (trusted.top_frame_site.clone()?, url_site.serialize()),
        _ => (trusted.top_frame_site.clone()?, trusted.frame_site.clone()?),
    };
    let cross_site_ancestor = request.destination != RequestDestination::Document
        && top_site == frame_site
        && !trusted_site_for_cookies_matches(trusted, &top_site);
    Some(CachePartition {
        top_site,
        frame_site,
        cross_site_ancestor,
    })
}

/// The key of `request`'s hop to `url`, sent with credentials or without;
/// `None` when it has no site to be kept under (an opaque top-level frame
/// or frame, or a request the browser gave no trusted params): such a load
/// goes past the cache, as Chromium's transient keys do.
pub(crate) fn cache_key(request: &ResourceRequest, url: &Url, credentials: bool) -> Option<String> {
    let partition = partition_for(request, url)?;
    let trusted = request.trusted.as_ref()?;
    let url_site = Site::of_url(url);
    let subframe_document = request.destination == RequestDestination::Iframe;
    // A main frame's navigation another site asked for (its initiator: none
    // for the browser's own, the address typed).
    let cross_site_navigation = request.destination == RequestDestination::Document
        && trusted
            .initiator
            .as_deref()
            .is_some_and(|initiator| !same_site(initiator, &url_site));
    let mut spec = url.clone();
    spec.set_fragment(None);
    // A URL with a host always takes these.
    let _ = spec.set_username("");
    let _ = spec.set_password(None);
    Some(format!(
        "{}/0/_dk_{}{}{}{} {} {spec}",
        u8::from(credentials),
        if subframe_document { "s_" } else { "" },
        if cross_site_navigation { "cn_" } else { "" },
        if partition.cross_site_ancestor {
            "x_"
        } else {
            ""
        },
        partition.top_site,
        partition.frame_site,
    ))
}

/// Whether `cache_key` belongs to `origin` in `partition` (for selective
/// `Clear-Site-Data: "cache"` eviction): covers both credentialed (`1/`) and
/// uncredentialed (`0/`) variants as well as `s_` and `cn_` prefixes, while
/// isolating different origins (including subdomains) and partitions
/// (including `x_` cross-site ancestor double partitioning).
pub(crate) fn key_matches(cache_key: &str, origin: &Origin, partition: &CachePartition) -> bool {
    let Some(rest) = cache_key
        .strip_prefix("1/0/_dk_")
        .or_else(|| cache_key.strip_prefix("0/0/_dk_"))
    else {
        return false;
    };
    let rest = rest.strip_prefix("s_").unwrap_or(rest);
    let rest = rest.strip_prefix("cn_").unwrap_or(rest);
    let (cross_site_ancestor, rest) = match rest.strip_prefix("x_") {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    if cross_site_ancestor != partition.cross_site_ancestor {
        return false;
    }
    let Some((top, rest)) = rest.split_once(' ') else {
        return false;
    };
    let Some((frame, spec)) = rest.split_once(' ') else {
        return false;
    };
    top == partition.top_site
        && frame == partition.frame_site
        && Url::parse(spec).is_ok_and(|url| url.origin() == *origin)
}

/// Whether the serialized origin `initiator` is of `site`, which isn't
/// opaque (`SchemefulSite::IsSameSite`): an opaque one, `null`, doesn't
/// parse, so is of no site.
fn same_site(initiator: &str, site: &Site) -> bool {
    Url::parse(initiator).is_ok_and(|initiator| Site::of(&initiator.origin()) == *site)
}

#[cfg(test)]
mod tests {
    use protocol::network::TrustedParams;

    use super::*;

    fn request(destination: RequestDestination, trusted: Option<TrustedParams>) -> ResourceRequest {
        let mut request =
            ResourceRequest::try_new("https://c.example/x", destination).expect("valid test url");
        request.trusted = trusted;
        request
    }

    fn subresource(top: &str, frame: &str) -> Option<TrustedParams> {
        Some(TrustedParams {
            site_for_cookies: (top == frame).then(|| top.to_owned()),
            top_frame_site: Some(top.to_owned()),
            frame_site: Some(frame.to_owned()),
            ..TrustedParams::default()
        })
    }

    fn url(spec: &str) -> Url {
        Url::parse(spec).expect("a URL")
    }

    #[test]
    fn a_subresource_is_kept_under_its_top_level_and_frame_sites() {
        let image = request(
            RequestDestination::Image,
            subresource("https://a.example", "https://x.example"),
        );
        assert_eq!(
            cache_key(&image, &url("https://img.c.example/i.png"), true).as_deref(),
            Some("1/0/_dk_https://a.example https://x.example https://img.c.example/i.png")
        );
        // Another frame site, another entry.
        let other = request(
            RequestDestination::Image,
            subresource("https://a.example", "https://y.example"),
        );
        assert_ne!(
            cache_key(&image, &url("https://c.example/i.png"), true),
            cache_key(&other, &url("https://c.example/i.png"), true)
        );
    }

    #[test]
    fn the_fragment_and_credentials_dont_count() {
        let script = request(
            RequestDestination::Script,
            subresource("https://a.example", "https://a.example"),
        );
        assert_eq!(
            cache_key(&script, &url("https://u:p@c.example/s.js#top"), true),
            cache_key(&script, &url("https://c.example/s.js"), true)
        );
    }

    #[test]
    fn no_site_no_key() {
        let url = url("https://c.example/i.png");
        assert_eq!(
            cache_key(&request(RequestDestination::Image, None), &url, true),
            None
        );
        let opaque_top = TrustedParams {
            frame_site: Some("https://a.example".to_owned()),
            ..TrustedParams::default()
        };
        assert_eq!(
            cache_key(
                &request(RequestDestination::Image, Some(opaque_top)),
                &url,
                true
            ),
            None
        );
        let opaque_frame = TrustedParams {
            top_frame_site: Some("https://a.example".to_owned()),
            ..TrustedParams::default()
        };
        assert_eq!(
            cache_key(
                &request(RequestDestination::Image, Some(opaque_frame)),
                &url,
                true
            ),
            None
        );
    }

    /// A hop without credentials is kept apart from one with them: `0/`
    /// for it, `1/` for the other.
    #[test]
    fn a_hop_without_credentials_is_kept_apart() {
        let image = request(
            RequestDestination::Image,
            subresource("https://a.example", "https://a.example"),
        );
        let url = url("https://c.example/i.png");
        assert_eq!(
            cache_key(&image, &url, false).as_deref(),
            Some("0/0/_dk_https://a.example https://a.example https://c.example/i.png")
        );
        assert_eq!(
            cache_key(&image, &url, true).as_deref(),
            Some("1/0/_dk_https://a.example https://a.example https://c.example/i.png")
        );
    }

    #[test]
    fn a_main_frames_navigation_is_its_urls_both_and_cn_from_another_site() {
        let navigation = |initiator: Option<&str>| {
            request(
                RequestDestination::Document,
                Some(TrustedParams {
                    top_frame_site: Some("https://elsewhere.example".to_owned()),
                    initiator: initiator.map(str::to_owned),
                    is_main_frame_navigation: true,
                    ..TrustedParams::default()
                }),
            )
        };
        let to = url("https://www.c.example/page");
        let expected = "https://c.example https://c.example https://www.c.example/page";
        assert_eq!(
            cache_key(&navigation(None), &to, true),
            Some(format!("1/0/_dk_{expected}"))
        );
        assert_eq!(
            cache_key(&navigation(Some("https://c.example")), &to, true),
            Some(format!("1/0/_dk_{expected}"))
        );
        for other in ["https://a.example", "http://c.example", "null"] {
            assert_eq!(
                cache_key(&navigation(Some(other)), &to, true),
                Some(format!("1/0/_dk_cn_{expected}")),
                "{other}"
            );
        }
    }

    #[test]
    fn a_child_frames_document_is_its_own_with_s() {
        let iframe = request(
            RequestDestination::Iframe,
            Some(TrustedParams {
                top_frame_site: Some("https://a.example".to_owned()),
                initiator: Some("https://b.example".to_owned()),
                ..TrustedParams::default()
            }),
        );
        assert_eq!(
            cache_key(&iframe, &url("https://x.example/f.html"), true).as_deref(),
            Some("1/0/_dk_s_https://a.example https://x.example https://x.example/f.html")
        );
    }

    #[test]
    fn aba_cross_site_ancestor_is_partitioned_and_key_matches_isolates_origin_and_partition() {
        let first_party = request(
            RequestDestination::Image,
            subresource("https://a.example", "https://a.example"),
        );
        // A -> B -> A: top == frame == https://a.example, but site_for_cookies is None.
        let aba_image = request(
            RequestDestination::Image,
            Some(TrustedParams {
                site_for_cookies: None,
                top_frame_site: Some("https://a.example".to_owned()),
                frame_site: Some("https://a.example".to_owned()),
                ..TrustedParams::default()
            }),
        );
        let aba_iframe = request(
            RequestDestination::Iframe,
            Some(TrustedParams {
                site_for_cookies: None,
                top_frame_site: Some("https://a.example".to_owned()),
                ..TrustedParams::default()
            }),
        );
        let res = url("https://a.example/r.png");
        let fp_key = cache_key(&first_party, &res, true).unwrap();
        let fp_uncred = cache_key(&first_party, &res, false).unwrap();
        let aba_key = cache_key(&aba_image, &res, true).unwrap();
        let aba_iframe_key =
            cache_key(&aba_iframe, &url("https://a.example/f.html"), true).unwrap();
        assert_eq!(
            fp_key,
            "1/0/_dk_https://a.example https://a.example https://a.example/r.png"
        );
        assert_eq!(
            aba_key,
            "1/0/_dk_x_https://a.example https://a.example https://a.example/r.png"
        );
        assert_eq!(
            aba_iframe_key,
            "1/0/_dk_s_x_https://a.example https://a.example https://a.example/f.html"
        );

        let origin_a = res.origin();
        let fp_part = partition_for(&first_party, &res).unwrap();
        let aba_part = partition_for(&aba_image, &res).unwrap();
        assert!(!fp_part.cross_site_ancestor);
        assert!(aba_part.cross_site_ancestor);

        assert!(key_matches(&fp_key, &origin_a, &fp_part));
        assert!(key_matches(&fp_uncred, &origin_a, &fp_part));
        assert!(key_matches(
            "1/0/_dk_cn_https://a.example https://a.example https://a.example/doc",
            &origin_a,
            &fp_part
        ));
        assert!(key_matches(
            "1/0/_dk_s_https://a.example https://a.example https://a.example/frame",
            &origin_a,
            &fp_part
        ));
        // Cross-site ancestor partition does not match first-party partition, and vice versa.
        assert!(!key_matches(&aba_key, &origin_a, &fp_part));
        assert!(!key_matches(&aba_iframe_key, &origin_a, &fp_part));
        assert!(key_matches(&aba_key, &origin_a, &aba_part));
        assert!(key_matches(&aba_iframe_key, &origin_a, &aba_part));
        assert!(!key_matches(&fp_key, &origin_a, &aba_part));
        // Subdomains and other origins in the same partition are not matched.
        assert!(!key_matches(
            "1/0/_dk_https://a.example https://a.example https://sub.a.example/r.png",
            &origin_a,
            &fp_part
        ));
        assert!(!key_matches(
            "1/0/_dk_https://a.example https://a.example https://b.example/r.png",
            &origin_a,
            &fp_part
        ));
        // Other top-level/frame partitions are not matched.
        assert!(!key_matches(
            "1/0/_dk_https://b.example https://a.example https://a.example/r.png",
            &origin_a,
            &fp_part
        ));
    }
}
