//! What a document's data is kept by, for the browser, the network service
//! and the renderer alike (the part of Chromium's `//net/base` and
//! `blink/public/common` both sides link): a host's registrable domain, by
//! the public suffix list, an origin's [`Site`] (HTML's "obtain a site",
//! `net::SchemefulSite`), and the [`StorageKey`] a frame's storage is kept
//! by (`blink::StorageKey`).

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

pub mod csp;
pub mod hsts;
pub mod image_mime;
pub mod mime;
pub mod mixed_content;
pub mod permissions;
pub mod permissions_policy;
mod referrer_policy;
pub mod reporting;
pub mod sandbox;
pub mod server_timing;
pub mod sri;
pub mod structured_headers;
pub mod timing_allow_origin;
pub mod user_agent;

pub use permissions::{PermissionName, PermissionState};
pub use permissions_policy::{PermissionsPolicy, PermissionsPolicyFeature};
pub use referrer_policy::ReferrerPolicy;

use url::{Host, Origin, Url};

/// `host`'s registrable domain (its public suffix and one label more, its
/// "eTLD+1"), if it has one: none for an IP address, a public suffix itself
/// (`co.uk`, `github.io`), a single label (`localhost`) or a name with an
/// empty label in it. The list's private part counts (`alice.github.io` is
/// its own), and so does a top-level domain the list doesn't know, as a
/// suffix (`b.test` of `a.b.test`): Chromium's `GetDomainAndRegistry` with
/// `INCLUDE_PRIVATE_REGISTRIES`. A name's last dot stays.
///
/// `host` is as a URL has it: lowercase ASCII, an internationalized name
/// in punycode.
pub fn registrable_domain<'a>(host: &Host<&'a str>) -> Option<&'a str> {
    let Host::Domain(name) = *host else {
        return None;
    };
    // The list's lookup takes labels as they come: an empty one (but after
    // the last dot) isn't a name's.
    let labels = name.strip_suffix('.').unwrap_or(name);
    if labels.split('.').any(str::is_empty) {
        return None;
    }
    let length = psl::domain(name.as_bytes())?.as_bytes().len();
    // The domain is the end of the name.
    name.get(name.len().checked_sub(length)?..)
}

/// A site (HTML's "site", Chromium's `net::SchemefulSite`): what "same
/// site" compares. An opaque origin's is that origin's alone; a tuple
/// origin's is its scheme and its host's registrable domain, or its host
/// if it has none (an IP address, `localhost`), whatever its port.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Site(Repr);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Repr {
    /// The opaque origin it is of: the same site as itself only.
    Opaque(url::OpaqueOrigin),
    /// The host as a URL writes it (an IPv6 address in brackets).
    Tuple { scheme: Box<str>, host: Box<str> },
}

impl Site {
    /// `origin`'s site (HTML's "obtain a site").
    pub fn of(origin: &Origin) -> Self {
        match origin {
            Origin::Opaque(opaque) => Self(Repr::Opaque(opaque.clone())),
            Origin::Tuple(scheme, host, _) => {
                // Fold WebSocket schemes to HTTP(S) before forming the site,
                // matching Chromium's `net::SchemefulSite`.
                let scheme = match scheme.as_str() {
                    "ws" => "http",
                    "wss" => "https",
                    other => other,
                };
                let host = match host {
                    Host::Domain(name) => registrable_domain(&Host::Domain(name.as_str()))
                        .unwrap_or(name)
                        .into(),
                    address => address.to_string().into_boxed_str(),
                };
                Self(Repr::Tuple {
                    scheme: scheme.into(),
                    host,
                })
            }
        }
    }

    /// The site of `url`'s origin.
    pub fn of_url(url: &Url) -> Self {
        Self::of(&url.origin())
    }

    /// Whether it is an opaque origin's: the same site as nothing else.
    pub fn is_opaque(&self) -> bool {
        matches!(self.0, Repr::Opaque(_))
    }

    /// Its scheme, if it isn't opaque.
    pub fn scheme(&self) -> Option<&str> {
        match &self.0 {
            Repr::Opaque(_) => None,
            Repr::Tuple { scheme, .. } => Some(scheme),
        }
    }

    /// Its registrable domain, or its host if that has none; none for an
    /// opaque one (`SchemefulSite::registrable_domain_or_host`).
    pub fn registrable_domain_or_host(&self) -> Option<&str> {
        match &self.0 {
            Repr::Opaque(_) => None,
            Repr::Tuple { host, .. } => Some(host),
        }
    }

    /// As it is written: `https://example.com`, or `null` for an opaque
    /// one (`SchemefulSite::Serialize`), which tells no two apart.
    pub fn serialize(&self) -> String {
        match &self.0 {
            Repr::Opaque(_) => "null".to_owned(),
            Repr::Tuple { scheme, host } => format!("{scheme}://{host}"),
        }
    }
}

/// Whether a frame and every frame it is in are of its top-level site
/// (Chromium's `blink::mojom::AncestorChainBit`): `a.example` in
/// `b.example` in `a.example` is of the top-level site, but `b.example`
/// can control it, so it is a third party's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AncestorChainBit {
    SameSite,
    CrossSite,
}

/// What a frame's storage is kept by (the Storage Standard's storage key,
/// Chromium's `blink::StorageKey` with third-party storage partitioning,
/// its default): its document's origin, the site of the top-level frame
/// it is in, and whether a frame of another site is between them. A
/// frame of another site than the top-level one's has storage of its own
/// for each top-level site it is in. No nonce: machopo has no
/// credentialless iframes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StorageKey {
    origin: Origin,
    top_level_site: Site,
    ancestor_chain_bit: AncestorChainBit,
}

impl StorageKey {
    /// The key of a frame whose document is of `origin`, in frames of
    /// `ancestors`' origins, its parent's first, the top-level frame's
    /// last (none: it is the top-level frame), as Chromium's
    /// `RenderFrameHostImpl::CalculateStorageKey`. The ancestor chain bit
    /// is `SameSite` if the frame and each one it is in are of the
    /// top-level site; if its origin or the top-level site is opaque, it
    /// is `CrossSite`.
    pub fn of_frame<'a>(origin: &Origin, ancestors: impl IntoIterator<Item = &'a Origin>) -> Self {
        let ancestors: Vec<&Origin> = ancestors.into_iter().collect();
        let top = ancestors.last().copied().unwrap_or(origin);
        let top_level_site = Site::of(top);
        // The frame and each one it is in. An opaque site is no other
        // origin's: with an opaque origin or top-level site, only an opaque
        // top-level frame itself is of it, which is cross-site all the same.
        let all_of_the_top_level_site = std::iter::once(origin)
            .chain(ancestors.iter().copied())
            .all(|frame| Site::of(frame) == top_level_site);
        let ancestor_chain_bit = if origin.is_tuple() && all_of_the_top_level_site {
            AncestorChainBit::SameSite
        } else {
            AncestorChainBit::CrossSite
        };
        Self {
            origin: origin.clone(),
            top_level_site,
            ancestor_chain_bit,
        }
    }

    /// The key of a top-level frame whose document is of `origin`
    /// (`StorageKey::CreateFirstParty`).
    pub fn first_party(origin: &Origin) -> Self {
        Self::of_frame(origin, [])
    }

    /// Builds a storage key from its explicit parts (`StorageKey::Create`),
    /// enforcing [`of_frame`](Self::of_frame)'s invariant that opaque origins,
    /// opaque top-level sites, or cross-site origins always use
    /// [`AncestorChainBit::CrossSite`].
    pub fn from_parts(
        origin: Origin,
        top_level_site: Site,
        ancestor_chain_bit: AncestorChainBit,
    ) -> Self {
        let ancestor_chain_bit = if origin.is_tuple()
            && !top_level_site.is_opaque()
            && Site::of(&origin) == top_level_site
        {
            ancestor_chain_bit
        } else {
            AncestorChainBit::CrossSite
        };
        Self {
            origin,
            top_level_site,
            ancestor_chain_bit,
        }
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn top_level_site(&self) -> &Site {
        &self.top_level_site
    }

    pub fn ancestor_chain_bit(&self) -> AncestorChainBit {
        self.ancestor_chain_bit
    }

    /// Whether it is a third party's (`StorageKey::IsThirdPartyContext`):
    /// its origin isn't of the top-level site, or a frame of another site
    /// is between them, or either is opaque.
    pub fn is_third_party(&self) -> bool {
        self.ancestor_chain_bit == AncestorChainBit::CrossSite
    }

    /// As storage on disk keeps it, in Chromium's `StorageKey::Serialize`
    /// form: the origin's URL (`https://a.example/`); a third party's with
    /// `^0` and the top-level site if that is another site
    /// (`https://chat.example/^0https://a.example`), else with `^31` (a
    /// frame of another site between them). None if the origin or the
    /// top-level site is opaque: no other document is of it, and its
    /// storage goes with it.
    pub fn serialize(&self) -> Option<String> {
        if !self.origin.is_tuple() || self.top_level_site.is_opaque() {
            return None;
        }
        let origin = format!("{}/", self.origin.ascii_serialization());
        Some(if self.ancestor_chain_bit == AncestorChainBit::SameSite {
            origin
        } else if Site::of(&self.origin) == self.top_level_site {
            format!("{origin}^31")
        } else {
            format!("{origin}^0{}", self.top_level_site.serialize())
        })
    }
}

/// The site a request is first party to, for its cookies' `SameSite`
/// (Chromium's `net::SiteForCookies`): a frame's is the top-level site if
/// the frame and every frame it is in are of it, else null (a third
/// party's, to no site first party).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SiteForCookies(Option<Site>);

impl SiteForCookies {
    /// A frame's whose document is of `origin`, in frames of `ancestors`'
    /// origins, its parent's first, the top-level frame's last (Chromium's
    /// `RenderFrameHostImpl::ComputeSiteForCookies`): the top-level site,
    /// null if it is opaque or the frame or one between isn't of it.
    pub fn of_frame<'a>(origin: &Origin, ancestors: impl IntoIterator<Item = &'a Origin>) -> Self {
        let ancestors: Vec<&Origin> = ancestors.into_iter().collect();
        let top = ancestors.last().copied().unwrap_or(origin);
        let site = Site::of(top);
        let first_party = !site.is_opaque()
            && std::iter::once(origin)
                .chain(ancestors.iter().copied())
                .all(|frame| Site::of(frame) == site);
        Self(first_party.then_some(site))
    }

    /// Of `site`: a top-level navigation's to it, say
    /// (`SiteForCookies::FromUrl`).
    pub fn of_site(site: Site) -> Self {
        Self((!site.is_opaque()).then_some(site))
    }

    /// The null one: first party to nothing.
    pub fn null() -> Self {
        Self(None)
    }

    pub fn is_null(&self) -> bool {
        self.0.is_none()
    }

    pub fn site(&self) -> Option<&Site> {
        self.0.as_ref()
    }

    /// Whether `url` is first party to it whatever its scheme
    /// (`IsFirstParty`, schemeless): of its registrable domain, or its host
    /// if it has none. What says whether a request is a third party's, for
    /// the cookie policy (Chromium's `CookieSettings`).
    pub fn is_first_party_schemeless(&self, url: &Url) -> bool {
        let Some(site) = &self.0 else {
            return false;
        };
        let other = Site::of_url(url);
        !other.is_opaque()
            && other.registrable_domain_or_host() == site.registrable_domain_or_host()
    }

    /// Whether `url` is first party to it, its scheme as well
    /// (`IsSchemefullyFirstParty`): of its site, `ws:` as `http:` and
    /// `wss:` as `https:`.
    pub fn is_first_party(&self, url: &Url) -> bool {
        let Some(site) = &self.0 else {
            return false;
        };
        Site::of_url(url) == *site
    }
}

/// Whether `host` refers to the local machine (`net::IsLocalhost`): an IPv4
/// (`127.0.0.0/8`) or IPv6 (`::1`) loopback address, `localhost`, or a name
/// under `.localhost` (with or without a single trailing dot, ASCII
/// case-insensitive).
fn is_localhost_host<S: AsRef<str>>(host: &Host<S>) -> bool {
    match host {
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
        Host::Domain(name) => {
            let name = name.as_ref();
            let name = name.strip_suffix('.').unwrap_or(name);
            name.eq_ignore_ascii_case("localhost")
                || name
                    .len()
                    .checked_sub(".localhost".len())
                    .filter(|&start| start > 0)
                    .and_then(|start| name.get(start..))
                    .is_some_and(|end| end.eq_ignore_ascii_case(".localhost"))
        }
    }
}

/// Whether `url` is a non-cryptographic (`http:` or `ws:`) loopback /
/// `localhost` URL (W3C Secure Contexts §3.2, Chromium's `net::IsLocalhost`
/// scoped to `http:` / `ws:`).
pub fn is_localhost_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "ws") && url.host().as_ref().is_some_and(is_localhost_host)
}

/// Whether `origin` is potentially trustworthy (W3C Secure Contexts §3.1,
/// Chromium's `network::IsOriginPotentiallyTrustworthy`): `https:` / `wss:`, or
/// `http:` / `ws:` on a loopback / `localhost` host.
pub fn is_potentially_trustworthy_origin(origin: &Origin) -> bool {
    let Origin::Tuple(scheme, host, _) = origin else {
        return false;
    };
    match scheme.as_str() {
        "https" | "wss" => true,
        "http" | "ws" => is_localhost_host(host),
        _ => false,
    }
}

/// Whether `url` is potentially trustworthy (W3C Secure Contexts §3.2,
/// Chromium's `network::IsUrlPotentiallyTrustworthy`):
/// - `about:blank` and `about:srcdoc` (callers must still check creator /
///   ancestor secure context),
/// - `data:` (callers must still check creator / ancestor secure context),
/// - `file:` (checked before `url.origin()`, because `url` gives `file:` an
///   opaque origin),
/// - otherwise [`is_potentially_trustworthy_origin`] on `url.origin()` (which
///   also unwraps `blob:` URLs' embedded tuple origin).
pub fn is_potentially_trustworthy_url(url: &Url) -> bool {
    match url.scheme() {
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        "data" | "file" => true,
        _ => is_potentially_trustworthy_origin(&url.origin()),
    }
}

/// Sanitizes a candidate referrer URL to fit within `max_bytes` UTF-8 bytes
/// (W3C Referrer Policy §8.3 step 6 & §8.4, Chromium's
/// `Referrer::SanitizeForRequest`):
/// - rejects unparseable URLs, non-HTTP(S) schemes, and non-tuple origins,
/// - strips username, password, and fragment,
/// - keeps the stripped full URL when its serialized byte length is at most
///   `max_bytes`,
/// - otherwise downgrades to `origin + "/"` when that fits within `max_bytes`,
///   or returns `None` if even the origin exceeds `max_bytes`.
pub fn sanitize_referrer_url(raw: &str, max_bytes: usize) -> Option<String> {
    let mut parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let origin = parsed.origin();
    if !origin.is_tuple() {
        return None;
    }
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_fragment(None);
    let stripped = String::from(parsed);
    if stripped.len() <= max_bytes {
        return Some(stripped);
    }
    let origin_referrer = format!("{}/", origin.ascii_serialization());
    (origin_referrer.len() <= max_bytes).then_some(origin_referrer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_url_requires_http_or_ws_scheme() {
        for yes in [
            "http://localhost/",
            "http://localhost.:8080/a",
            "HTTP://LOCALHOST/",
            "http://sub.localhost/",
            "http://a.b.LOCALHOST./",
            "http://127.0.0.1/",
            "http://127.42.0.1:9000/",
            "http://[::1]:8000/",
            "ws://localhost/",
            "ws://127.0.0.1/",
        ] {
            let url = Url::parse(yes).unwrap();
            assert!(is_localhost_url(&url), "expected localhost: {yes}");
        }
        for no in [
            "https://localhost/",
            "wss://localhost/",
            "ftp://localhost/",
            "custom://localhost/",
            "http://notlocalhost/",
            "http://.localhost/",
            "http://localhost../",
            "http://example.test/",
            "http://192.168.1.1/",
            "file:///localhost/a.html",
        ] {
            let url = Url::parse(no).unwrap();
            assert!(!is_localhost_url(&url), "expected non-localhost: {no}");
        }
    }

    #[test]
    fn potentially_trustworthy_origin_and_url() {
        for yes in [
            "https://example.test/",
            "wss://example.test/ws",
            "http://localhost/",
            "http://sub.localhost.:8000/",
            "http://127.0.0.1/",
            "http://[::1]/",
            "ws://localhost:9000/",
            "blob:https://example.test/1234",
            "blob:http://localhost:8000/1234",
            "about:blank",
            "about:blank#frag",
            "about:blank?q=1",
            "about:srcdoc",
            "data:text/html,hi",
            "file:///tmp/index.html",
        ] {
            let url = Url::parse(yes).unwrap();
            assert!(
                is_potentially_trustworthy_url(&url),
                "expected trustworthy URL: {yes}"
            );
        }
        for no in [
            "http://example.test/",
            "ws://example.test/",
            "ftp://localhost/",
            "ftp://example.test/",
            "about:demo",
            "about:crash",
            "blob:http://example.test/1234",
            "blob:null/1234",
        ] {
            let url = Url::parse(no).unwrap();
            assert!(
                !is_potentially_trustworthy_url(&url),
                "expected untrustworthy URL: {no}"
            );
        }
        assert!(!is_potentially_trustworthy_origin(&Origin::new_opaque()));
        assert!(!is_potentially_trustworthy_origin(
            &Url::parse("ftp://localhost/").unwrap().origin()
        ));
        assert!(is_potentially_trustworthy_origin(
            &Url::parse("https://example.test/").unwrap().origin()
        ));
        assert!(is_potentially_trustworthy_origin(
            &Url::parse("http://sub.localhost./").unwrap().origin()
        ));
    }

    #[test]
    fn sanitize_referrer_url_strips_and_downgrades_at_limit() {
        for rejected in [
            "",
            "not a url",
            "about:blank",
            "about:srcdoc",
            "data:text/html,hi",
            "blob:https://a.example/uuid",
            "file:///tmp/page.html",
            "ftp://a.example/file",
            "ws://a.example/socket",
        ] {
            assert_eq!(sanitize_referrer_url(rejected, 4096), None, "{rejected}");
        }

        // Credentials and fragment are stripped before measuring the byte limit.
        let with_long_hash = format!(
            "https://user:pass@a.example/dir/page?q=1#{}",
            "h".repeat(8192)
        );
        assert_eq!(
            sanitize_referrer_url(&with_long_hash, 4096).as_deref(),
            Some("https://a.example/dir/page?q=1")
        );

        // Exact `max_bytes` stays intact; `max_bytes + 1` downgrades to `origin + "/"`.
        let prefix = "https://a.example/";
        let exact = format!("{prefix}{}", "p".repeat(4096 - prefix.len()));
        assert_eq!(exact.len(), 4096);
        assert_eq!(
            sanitize_referrer_url(&exact, 4096).as_deref(),
            Some(exact.as_str())
        );

        let over = format!("{exact}x");
        assert_eq!(over.len(), 4097);
        assert_eq!(
            sanitize_referrer_url(&over, 4096).as_deref(),
            Some("https://a.example/")
        );

        // Origin equal to `max_bytes` stays; origin longer than `max_bytes` becomes `None`.
        let origin = "https://a.example/";
        assert_eq!(
            sanitize_referrer_url("https://a.example/longer/path", origin.len()).as_deref(),
            Some(origin)
        );
        assert_eq!(
            sanitize_referrer_url("https://a.example/longer/path", origin.len() - 1),
            None
        );
    }

    #[test]
    fn storage_key_from_parts_matches_of_frame_invariants() {
        let a = Url::parse("https://a.example/").unwrap().origin();
        let b = Url::parse("https://b.example/").unwrap().origin();
        let site_a = Site::of(&a);
        let site_b = Site::of(&b);

        assert_eq!(
            StorageKey::from_parts(a.clone(), site_a.clone(), AncestorChainBit::SameSite),
            StorageKey::first_party(&a)
        );
        assert_eq!(
            StorageKey::from_parts(a.clone(), site_a.clone(), AncestorChainBit::CrossSite),
            StorageKey::of_frame(&a, [&b, &a])
        );
        // Cross-site origin is forced to CrossSite even if SameSite is passed.
        let cross = StorageKey::from_parts(b.clone(), site_a.clone(), AncestorChainBit::SameSite);
        assert_eq!(cross, StorageKey::of_frame(&b, [&a]));
        assert_eq!(cross.ancestor_chain_bit(), AncestorChainBit::CrossSite);

        // Opaque origin or top-level site is forced to CrossSite.
        let opaque = Origin::new_opaque();
        let opaque_site = Site::of(&opaque);
        assert_eq!(
            StorageKey::from_parts(opaque, site_b, AncestorChainBit::SameSite).ancestor_chain_bit(),
            AncestorChainBit::CrossSite
        );
        assert_eq!(
            StorageKey::from_parts(a, opaque_site, AncestorChainBit::SameSite).ancestor_chain_bit(),
            AncestorChainBit::CrossSite
        );
    }
}
