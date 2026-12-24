//! Mixed Content Level 2 and Upgrade Insecure Requests policy primitives
//! (W3C Mixed Content Level 2, W3C Upgrade Insecure Requests; Chromium's
//! `blink::mojom::InsecureRequestPolicy` and `MixedContentChecker`).
//!
//! Shared across `browser`, `net`, `protocol`, `dom`, `dom_api`, and
//! `renderer` so every process applies the exact same classification,
//! scheme/port upgrade rules, and console diagnostic messages.
//!
//! All non-test code is strictly panic-free (`unwrap_used`, `expect_used`,
//! `indexing_slicing`, `panic`, `unreachable` warned).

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

use std::ops::{BitOr, BitOrAssign};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use url::{Host, Url};

/// Maximum number of `(host, port)` entries retained in a document's
/// `upgrade_insecure_navigations_set` (`PolicyContainer` / `LoadOptions`).
pub const MAX_UPGRADE_INSECURE_NAVIGATIONS: usize = 256;

/// Maximum UTF-8 byte length of a host stored in
/// [`UpgradeInsecureNavigationHost`] (matches `csp::MAX_SELF_HOST_BYTES`).
pub const MAX_UPGRADE_INSECURE_NAVIGATION_HOST_BYTES: usize = 255;

/// One normalized `(host, port)` entry in a document's
/// `upgrade_insecure_navigations_set` (W3C Upgrade Insecure Requests §3.1).
///
/// Default ports (`http:` port 80 and `https:` port 443) normalize to `None` so
/// `https://example.test` matches `http://example.test` and
/// `http://example.test:80`, while custom ports (such as `:8443`) are preserved
/// verbatim so unrelated ports do not collide.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UpgradeInsecureNavigationHost {
    host: String,
    port: Option<u16>,
}

impl UpgradeInsecureNavigationHost {
    /// Constructs a validated `(host, port)` entry, returning `None` if `host`
    /// is empty or exceeds [`MAX_UPGRADE_INSECURE_NAVIGATION_HOST_BYTES`].
    #[must_use]
    pub fn try_new(host: String, port: Option<u16>) -> Option<Self> {
        if host.is_empty() || host.len() > MAX_UPGRADE_INSECURE_NAVIGATION_HOST_BYTES {
            return None;
        }
        Some(Self { host, port })
    }

    /// Extracts a normalized `(host, port)` entry from an `http:` or `https:`
    /// URL (W3C Upgrade Insecure Requests §3.1: reads from the document URL so
    /// sandboxed iframes with opaque origins still record their host/port).
    #[must_use]
    pub fn from_url(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let host = url.host_str()?;
        let port = normalize_navigation_port(url.scheme(), url.port());
        Self::try_new(host.to_owned(), port)
    }

    /// Extracts a normalized `(host, port)` entry from an `http:` or `https:`
    /// tuple origin.
    #[must_use]
    pub fn from_origin(origin: &url::Origin) -> Option<Self> {
        let url::Origin::Tuple(scheme, host, port) = origin else {
            return None;
        };
        if !matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        let port = normalize_navigation_port(scheme, Some(*port));
        Self::try_new(host.to_string(), port)
    }

    /// Normalized ASCII host string (lowercase / punycode / bracketed IPv6).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Custom port, or `None` for the scheme's default port (`80`/`443`).
    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        self.port
    }
}

const fn normalize_navigation_port(scheme: &str, port: Option<u16>) -> Option<u16> {
    match (scheme.as_bytes(), port) {
        (b"http", Some(80)) | (b"https", Some(443)) => None,
        (_, other) => other,
    }
}

/// Merges `extra` entries into `existing` while deduplicating and enforcing
/// [`MAX_UPGRADE_INSECURE_NAVIGATIONS`]. Returns an empty `Arc` without
/// allocation when both inputs are empty.
#[must_use]
pub fn merge_upgrade_insecure_navigations(
    existing: &[UpgradeInsecureNavigationHost],
    extra: impl IntoIterator<Item = UpgradeInsecureNavigationHost>,
) -> Arc<[UpgradeInsecureNavigationHost]> {
    let mut extra = extra.into_iter().peekable();
    if existing.is_empty() && extra.peek().is_none() {
        return Arc::from([]);
    }
    let mut merged: Vec<UpgradeInsecureNavigationHost> = existing
        .iter()
        .take(MAX_UPGRADE_INSECURE_NAVIGATIONS)
        .cloned()
        .collect();
    for entry in extra {
        if merged.len() >= MAX_UPGRADE_INSECURE_NAVIGATIONS {
            break;
        }
        if !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    Arc::from(merged)
}

/// Whether `url`'s normalized `(host, port)` is present in `set`.
#[must_use]
pub fn navigations_set_contains_url(set: &[UpgradeInsecureNavigationHost], url: &Url) -> bool {
    if set.is_empty() {
        return false;
    }
    let Some(target) = UpgradeInsecureNavigationHost::from_url(url) else {
        return false;
    };
    set.contains(&target)
}

/// Bitmask of insecure-request policies active on a document or worker
/// (Chromium's `blink::mojom::InsecureRequestPolicy`): propagated across
/// frames (including cross-origin OOPIFs), local schemes, history entries,
/// and dedicated workers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InsecureRequestPolicy(u8);

impl InsecureRequestPolicy {
    /// Default policy: neither `block-all-mixed-content` nor
    /// `upgrade-insecure-requests` is enforced.
    pub const LEAVE_INSECURE_REQUESTS_ALONE: Self = Self(0);
    /// Enforced `Content-Security-Policy: block-all-mixed-content`: propagated
    /// across frames and workers alongside `upgrade-insecure-requests`
    /// (Mixed Content Level 2 §5 obsoletes disabling autoupgrade; the directive
    /// remains parsed and reported on mixed-content blocks).
    pub const BLOCK_ALL_MIXED_CONTENT: Self = Self(1 << 0);
    /// Enforced `Content-Security-Policy: upgrade-insecure-requests`: rewrites
    /// insecure `http:` / `ws:` requests to `https:` / `wss:` before CSP and
    /// Mixed Content checks.
    pub const UPGRADE_INSECURE_REQUESTS: Self = Self(1 << 1);

    const ALL_BITS: u8 = Self::BLOCK_ALL_MIXED_CONTENT.0 | Self::UPGRADE_INSECURE_REQUESTS.0;

    /// Raw bitmask representation.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Reconstructs a policy, masking off unknown bits.
    #[must_use]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL_BITS)
    }

    /// Whether no insecure-request directives are active.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Bitwise union of two policies.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self((self.0 | other.0) & Self::ALL_BITS)
    }

    /// Whether `block-all-mixed-content` is enforced.
    #[must_use]
    pub const fn blocks_all_mixed_content(self) -> bool {
        self.contains(Self::BLOCK_ALL_MIXED_CONTENT)
    }

    /// Whether `upgrade-insecure-requests` is enforced.
    #[must_use]
    pub const fn upgrades_insecure_requests(self) -> bool {
        self.contains(Self::UPGRADE_INSECURE_REQUESTS)
    }
}

impl BitOr for InsecureRequestPolicy {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitOrAssign for InsecureRequestPolicy {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

/// Request category used for Mixed Content Level 2 autoupgrade eligibility and
/// Chromium-compatible console messages (`blink::mojom::RequestContextType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Image,
    /// `<picture>` or `<img srcset>` (`RequestContextType::IMAGE_SET`):
    /// blockable rather than upgradeable under Mixed Content Level 2 §4.1.
    ImageSet,
    Audio,
    Video,
    Style,
    Script,
    Font,
    Fetch,
    Xhr,
    Beacon,
    EventSource,
    WebSocket,
    Worker,
    SharedWorker,
    Iframe,
    Report,
}

impl ResourceKind {
    /// Whether Mixed Content Level 2 classifies this destination as
    /// upgradeable (`image` excluding `imageset`, `audio` and `video`).
    #[must_use]
    pub const fn is_upgradeable(self) -> bool {
        matches!(self, Self::Image | Self::Audio | Self::Video)
    }

    /// Human-readable resource noun for Chromium-style Mixed Content console
    /// diagnostics.
    #[must_use]
    pub const fn console_label(self) -> &'static str {
        match self {
            Self::Image | Self::ImageSet => "image",
            Self::Audio => "audio file",
            Self::Video => "video",
            Self::Style => "stylesheet",
            Self::Script => "script",
            Self::Font => "font",
            Self::Fetch | Self::Beacon => "resource",
            Self::Xhr => "XMLHttpRequest endpoint",
            Self::EventSource => "EventSource",
            Self::WebSocket => "WebSocket endpoint",
            Self::Worker | Self::SharedWorker => "worker script",
            Self::Iframe => "frame",
            Self::Report => "CSP report",
        }
    }
}

/// Whether a non-local-scheme document committed at `url` itself constitutes a
/// context that prohibits mixed security contexts (Chromium's
/// `DoesOriginSchemeRestrictMixedContent` / Blink's
/// `SchemeRegistry::ShouldTreatURLSchemeAsRestrictingMixedContent`).
///
/// Matches Chromium, Firefox, and WebKit (`w3c/webappsec-mixed-content#73`):
/// only cryptographic schemes (`https:` / `wss:`) initiate mixed-content
/// restrictions on the requesting context. Plain `http://localhost` /
/// `http://127.0.0.1` and `file:` pages do not restrict mixed content, while
/// `http://localhost` / loopback URLs remain exempted as potentially
/// trustworthy *targets* inside `https:` pages.
#[must_use]
pub fn prohibits_mixed_security_contexts_for_url(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "wss")
}

/// Origin counterpart of [`prohibits_mixed_security_contexts_for_url`]
/// (Chromium's `DoesOriginSchemeRestrictMixedContent`): `true` only for
/// cryptographic tuple origins (`https:` / `wss:`).
#[must_use]
pub fn prohibits_mixed_security_contexts_for_origin(origin: &url::Origin) -> bool {
    matches!(
        origin,
        url::Origin::Tuple(scheme, _, _) if matches!(scheme.as_str(), "https" | "wss")
    )
}

/// Whether `url`'s host is a raw IPv4 or IPv6 literal (`url::Host::Ipv4` or
/// `url::Host::Ipv6`), excluded from Mixed Content Level 2 autoupgrading
/// because public TLS certificates rarely bind raw IP addresses.
#[must_use]
pub fn is_ip_address_host(url: &Url) -> bool {
    matches!(url.host(), Some(Host::Ipv4(_) | Host::Ipv6(_)))
}

/// Rewrites an insecure `http:` URL to `https:` or `ws:` URL to `wss:` per W3C
/// Upgrade Insecure Requests §4.1 and Mixed Content Level 2 §4.2.
///
/// Explicit port `80` becomes the default secure port (`None`, i.e. 443); any
/// other explicit port (such as `:8000` or `:8443`) is preserved verbatim.
/// Returns `None` for any scheme other than `http` or `ws`.
#[must_use]
pub fn upgrade_insecure_url(url: &Url) -> Option<Url> {
    let new_scheme = match url.scheme() {
        "http" => "https",
        "ws" => "wss",
        _ => return None,
    };
    let mut upgraded = url.clone();
    if upgraded.port() == Some(80) {
        upgraded.set_port(None).ok()?;
    }
    upgraded.set_scheme(new_scheme).ok()?;
    Some(upgraded)
}

/// Whether an outgoing subresource, WebSocket, or nested-frame request to `url`
/// must be upgraded from `http:`/`ws:` to `https:`/`wss:` under W3C Upgrade
/// Insecure Requests §4.1:
///
/// - `upgrade-insecure-requests` is enforced on the requesting context,
/// - `url` uses `http:` or `ws:`,
/// - `url` is not already potentially trustworthy (`localhost` / `*.localhost` /
///   loopback stay untouched per §4.1 step 3).
#[must_use]
pub fn should_upgrade_insecure_request(policy: InsecureRequestPolicy, url: &Url) -> bool {
    policy.upgrades_insecure_requests()
        && matches!(url.scheme(), "http" | "ws")
        && !crate::is_potentially_trustworthy_url(url)
}

/// Whether a top-level or popup navigation to `url` must be upgraded from
/// `http:` to `https:` under W3C Upgrade Insecure Requests §4.1:
///
/// - `url` uses `http:` and is not already potentially trustworthy,
/// - `url`'s normalized `(host, port)` is present in the initiator's
///   `upgrade_insecure_navigations_set`.
#[must_use]
pub fn should_upgrade_top_level_navigation(
    set: &[UpgradeInsecureNavigationHost],
    url: &Url,
) -> bool {
    url.scheme() == "http"
        && !crate::is_potentially_trustworthy_url(url)
        && navigations_set_contains_url(set, url)
}

/// Reconstructs the pre-upgrade `http:` URL from an `https:` URL that
/// `net::url_loader` upgraded during a redirect, for W3C Upgrade Insecure
/// Requests §3.4 `Content-Security-Policy-Report-Only` checks.
#[must_use]
pub fn downgrade_https_url_to_http(url: &Url) -> Option<Url> {
    if url.scheme() != "https" {
        return None;
    }
    let mut original = url.clone();
    original.set_scheme("http").ok()?;
    Some(original)
}

/// Whether a request should be automatically upgraded from `http:` to `https:`
/// under W3C Mixed Content Level 2 §4.1 (`MixedContentChecker::ShouldAutoupgrade`):
///
/// - caller context prohibits mixed security contexts,
/// - destination is upgradeable (`Audio`; `Video`; `Image`, not `ImageSet` / `<picture>` / `srcset`),
///   regardless of fetch mode (`no-cors` and `cors` both upgrade per Level 2 §4.1),
/// - target URL uses `http:` and is not already potentially trustworthy
///   (loopback / `localhost` stay untouched),
/// - target host is not a raw IP address.
///
/// Under Mixed Content Level 2 §4.1 and §5, autoupgrading runs ahead of
/// blocking and is not disabled by `block-all-mixed-content`.
#[must_use]
pub fn should_autoupgrade_mixed_content(
    prohibits_mixed: bool,
    kind: ResourceKind,
    url: &Url,
) -> bool {
    prohibits_mixed
        && kind.is_upgradeable()
        && url.scheme() == "http"
        && !crate::is_potentially_trustworthy_url(url)
        && !is_ip_address_host(url)
}

/// Whether a request to `url` (evaluated after any `upgrade-insecure-requests`
/// or Mixed Content autoupgrade step) must be blocked as mixed content
/// (W3C Mixed Content Level 2 §4.3, `MixedContentChecker::ShouldBlockFetch`).
///
/// Local in-memory schemes that never perform cleartext network transport
/// (`about:`, `javascript:`, and opaque `blob:null/...` created within the
/// caller's own opaque partition) are not treated as mixed content.
#[must_use]
pub fn is_blocked_mixed_content(prohibits_mixed: bool, url: &Url) -> bool {
    if !prohibits_mixed {
        return false;
    }
    if crate::is_potentially_trustworthy_url(url) {
        return false;
    }
    if matches!(url.scheme(), "about" | "javascript") {
        return false;
    }
    if url.scheme() == "blob" && !url.origin().is_tuple() {
        return false;
    }
    true
}

/// Chromium-style console error message for a blocked mixed-content request.
#[must_use]
pub fn blocked_message(page_url: &str, kind: ResourceKind, target_url: &Url) -> String {
    format!(
        "Mixed Content: The page at '{page_url}' was loaded over HTTPS, but requested an insecure {} '{target_url}'. This request has been blocked; the content must be served over HTTPS.",
        kind.console_label(),
    )
}

/// Chromium-style console warning message for an autoupgraded mixed-content
/// request.
#[must_use]
pub fn autoupgraded_message(page_url: &str, kind: ResourceKind, original_url: &Url) -> String {
    format!(
        "Mixed Content: The page at '{page_url}' was loaded over HTTPS, but requested an insecure {} '{original_url}'. This request has been automatically upgraded to HTTPS.",
        kind.console_label(),
    )
}

/// Chromium-style console warning message for a top-level mixed form submission.
#[must_use]
pub fn mixed_form_warning_message(page_url: &str, action_url: &Url) -> String {
    format!(
        "Mixed Content: The page at '{page_url}' was loaded over a secure connection, but contains a form that targets an insecure endpoint '{action_url}'. This endpoint should be made available over a secure connection.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn insecure_request_policy_bitflags_union_and_truncate() {
        let none = InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE;
        let block = InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT;
        let upgrade = InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS;

        assert!(none.is_empty());
        assert!(!none.blocks_all_mixed_content());
        assert!(!none.upgrades_insecure_requests());

        let both = block | upgrade;
        assert!(!both.is_empty());
        assert!(both.blocks_all_mixed_content());
        assert!(both.upgrades_insecure_requests());
        assert!(both.contains(block));
        assert!(both.contains(upgrade));

        let mut acc = block;
        acc |= upgrade;
        assert_eq!(acc, both);
        assert_eq!(InsecureRequestPolicy::from_bits_truncate(0xFF), both);
        assert_eq!(both.bits(), 0b11);
    }

    #[test]
    fn prohibits_mixed_security_contexts_only_for_cryptographic_schemes() {
        assert!(prohibits_mixed_security_contexts_for_url(&url(
            "https://example.test/page"
        )));
        assert!(prohibits_mixed_security_contexts_for_url(&url(
            "wss://example.test/ws"
        )));
        assert!(!prohibits_mixed_security_contexts_for_url(&url(
            "http://localhost:8000/"
        )));
        assert!(!prohibits_mixed_security_contexts_for_url(&url(
            "http://sub.localhost/"
        )));
        assert!(!prohibits_mixed_security_contexts_for_url(&url(
            "http://127.0.0.1:8000/"
        )));
        assert!(!prohibits_mixed_security_contexts_for_url(&url(
            "http://[::1]:8000/"
        )));
        assert!(!prohibits_mixed_security_contexts_for_url(&url(
            "http://example.test/"
        )));
        assert!(!prohibits_mixed_security_contexts_for_url(&url(
            "file:///tmp/index.html"
        )));

        assert!(prohibits_mixed_security_contexts_for_origin(
            &url("https://example.test/").origin()
        ));
        assert!(prohibits_mixed_security_contexts_for_origin(
            &url("wss://example.test/ws").origin()
        ));
        assert!(!prohibits_mixed_security_contexts_for_origin(
            &url("http://localhost:8000/").origin()
        ));
        assert!(!prohibits_mixed_security_contexts_for_origin(
            &url::Origin::new_opaque()
        ));
    }

    #[test]
    fn upgrade_insecure_url_rewrites_http_and_ws_and_preserves_custom_ports() {
        assert_eq!(
            upgrade_insecure_url(&url("http://example.test/a?b=1#c"))
                .unwrap()
                .as_str(),
            "https://example.test/a?b=1#c"
        );
        assert_eq!(
            upgrade_insecure_url(&url("http://example.test:80/a"))
                .unwrap()
                .as_str(),
            "https://example.test/a"
        );
        assert_eq!(
            upgrade_insecure_url(&url("http://example.test:443/a"))
                .unwrap()
                .as_str(),
            "https://example.test/a"
        );
        assert_eq!(
            upgrade_insecure_url(&url("http://example.test:8443/a"))
                .unwrap()
                .as_str(),
            "https://example.test:8443/a"
        );
        assert_eq!(
            upgrade_insecure_url(&url("http://user:pass@example.test:8080/p"))
                .unwrap()
                .as_str(),
            "https://user:pass@example.test:8080/p"
        );
        assert_eq!(
            upgrade_insecure_url(&url("ws://example.test/ws"))
                .unwrap()
                .as_str(),
            "wss://example.test/ws"
        );
        assert_eq!(
            upgrade_insecure_url(&url("ws://example.test:80/ws"))
                .unwrap()
                .as_str(),
            "wss://example.test/ws"
        );
        assert_eq!(
            upgrade_insecure_url(&url("ws://example.test:9443/ws"))
                .unwrap()
                .as_str(),
            "wss://example.test:9443/ws"
        );
        assert_eq!(upgrade_insecure_url(&url("https://example.test/a")), None);
        assert_eq!(upgrade_insecure_url(&url("wss://example.test/ws")), None);
        assert_eq!(upgrade_insecure_url(&url("data:text/plain,hi")), None);
        assert_eq!(
            upgrade_insecure_url(&url("blob:https://example.test/1")),
            None
        );
    }

    #[test]
    fn autoupgrade_requires_prohibits_upgradeable_kind_and_non_ip_http() {
        let http_img = url("http://example.test/pic.png");

        assert!(should_autoupgrade_mixed_content(
            true,
            ResourceKind::Image,
            &http_img,
        ));
        assert!(should_autoupgrade_mixed_content(
            true,
            ResourceKind::Audio,
            &url("http://example.test/song.mp3"),
        ));
        assert!(should_autoupgrade_mixed_content(
            true,
            ResourceKind::Video,
            &url("http://example.test/film.mp4"),
        ));
        // Non-mixed context: never autoupgrade.
        assert!(!should_autoupgrade_mixed_content(
            false,
            ResourceKind::Image,
            &http_img,
        ));
        // `imageset` (`<picture>` / `<img srcset>`) and what is no media: blockable.
        for kind in [
            ResourceKind::ImageSet,
            ResourceKind::Script,
            ResourceKind::Style,
            ResourceKind::Font,
            ResourceKind::Fetch,
            ResourceKind::Xhr,
            ResourceKind::Beacon,
            ResourceKind::EventSource,
            ResourceKind::WebSocket,
            ResourceKind::Worker,
            ResourceKind::SharedWorker,
            ResourceKind::Iframe,
            ResourceKind::Report,
        ] {
            assert!(
                !should_autoupgrade_mixed_content(true, kind, &http_img),
                "{kind:?} must not autoupgrade"
            );
        }
        // Raw IPv4 / IPv6 hosts are excluded from autoupgrading.
        assert!(!should_autoupgrade_mixed_content(
            true,
            ResourceKind::Image,
            &url("http://192.168.1.10/pic.png"),
        ));
        assert!(!should_autoupgrade_mixed_content(
            true,
            ResourceKind::Image,
            &url("http://[2001:db8::1]/pic.png"),
        ));
        // Loopback / localhost / https are already potentially trustworthy.
        assert!(!should_autoupgrade_mixed_content(
            true,
            ResourceKind::Image,
            &url("http://localhost:8000/pic.png"),
        ));
        assert!(!should_autoupgrade_mixed_content(
            true,
            ResourceKind::Image,
            &url("https://example.test/pic.png"),
        ));
    }

    #[test]
    fn is_blocked_mixed_content_blocks_insecure_and_raw_ip_allows_trustworthy_and_local() {
        assert!(!is_blocked_mixed_content(
            false,
            &url("http://example.test/a")
        ));
        assert!(is_blocked_mixed_content(
            true,
            &url("http://example.test/a")
        ));
        assert!(is_blocked_mixed_content(
            true,
            &url("http://192.168.1.10/pic.png")
        ));
        assert!(is_blocked_mixed_content(
            true,
            &url("http://[2001:db8::1]/pic.png")
        ));
        assert!(is_blocked_mixed_content(true, &url("ws://example.test/ws")));
        assert!(is_blocked_mixed_content(
            true,
            &url("blob:http://example.test/1234")
        ));
        assert!(is_blocked_mixed_content(true, &url("ftp://example.test/f")));

        for allowed in [
            "https://example.test/a",
            "wss://example.test/ws",
            "http://localhost:8000/a",
            "http://sub.localhost/a",
            "http://127.0.0.1:8000/a",
            "http://[::1]:8000/a",
            "ws://127.0.0.1:8000/ws",
            "data:text/plain,hello",
            "about:blank",
            "about:srcdoc",
            "about:demo",
            "javascript:void(0)",
            "file:///tmp/a.png",
            "blob:https://example.test/1234",
            "blob:http://localhost:8000/1234",
            "blob:null/1234",
        ] {
            assert!(
                !is_blocked_mixed_content(true, &url(allowed)),
                "expected allowed: {allowed}"
            );
        }
    }

    #[test]
    fn console_messages_include_urls_and_labels() {
        let blocked = blocked_message(
            "https://a.test/",
            ResourceKind::Script,
            &url("http://b.test/s.js"),
        );
        assert!(blocked.contains("Mixed Content:"));
        assert!(blocked.contains("https://a.test/"));
        assert!(blocked.contains("insecure script 'http://b.test/s.js'"));
        assert!(blocked.contains("has been blocked"));

        let upgraded = autoupgraded_message(
            "https://a.test/",
            ResourceKind::Image,
            &url("http://b.test/p.png"),
        );
        assert!(upgraded.contains("Mixed Content:"));
        assert!(upgraded.contains("insecure image 'http://b.test/p.png'"));
        assert!(upgraded.contains("automatically upgraded to HTTPS"));
        let song = url("http://b.test/song.mp3");
        let upgraded = autoupgraded_message("https://a.test/", ResourceKind::Audio, &song);
        assert!(upgraded.contains("insecure audio file 'http://b.test/song.mp3'"));
        let upgraded = autoupgraded_message("https://a.test/", ResourceKind::Video, &song);
        assert!(upgraded.contains("insecure video 'http://b.test/song.mp3'"));

        let form = mixed_form_warning_message("https://a.test/", &url("http://b.test/submit"));
        assert!(form.contains("Mixed Content:"));
        assert!(form.contains("form that targets an insecure endpoint 'http://b.test/submit'"));
    }

    #[test]
    fn upgrade_insecure_navigation_host_normalizes_default_ports_and_enforces_cap() {
        let https_default = UpgradeInsecureNavigationHost::from_url(&url("https://example.test/a"))
            .expect("https default");
        let https_443 = UpgradeInsecureNavigationHost::from_url(&url("https://example.test:443/b"))
            .expect("https 443");
        let http_default = UpgradeInsecureNavigationHost::from_url(&url("http://example.test/c"))
            .expect("http default");
        let http_80 = UpgradeInsecureNavigationHost::from_url(&url("http://example.test:80/d"))
            .expect("http 80");
        assert_eq!(https_default.port(), None);
        assert_eq!(https_default, https_443);
        assert_eq!(https_default, http_default);
        assert_eq!(https_default, http_80);

        let custom =
            UpgradeInsecureNavigationHost::from_url(&url("https://web-platform.test:8443/"))
                .expect("custom port");
        assert_eq!(custom.host(), "web-platform.test");
        assert_eq!(custom.port(), Some(8443));
        assert_eq!(
            UpgradeInsecureNavigationHost::from_url(&url("http://web-platform.test:8443/p")),
            Some(custom.clone())
        );
        assert_ne!(
            UpgradeInsecureNavigationHost::from_url(&url("http://web-platform.test:8000/p")),
            Some(custom.clone())
        );
        assert_eq!(
            UpgradeInsecureNavigationHost::from_origin(&url("https://example.test/").origin()),
            Some(https_default.clone())
        );
        assert_eq!(
            UpgradeInsecureNavigationHost::from_origin(&url::Origin::new_opaque()),
            None
        );
        assert_eq!(
            UpgradeInsecureNavigationHost::from_url(&url("data:text/html,hi")),
            None
        );
        assert_eq!(
            UpgradeInsecureNavigationHost::try_new(
                "a".repeat(MAX_UPGRADE_INSECURE_NAVIGATION_HOST_BYTES + 1),
                None
            ),
            None
        );

        let empty = merge_upgrade_insecure_navigations(&[], []);
        assert!(empty.is_empty());

        let merged = merge_upgrade_insecure_navigations(
            std::slice::from_ref(&https_default),
            [https_default.clone(), custom.clone()],
        );
        assert_eq!(merged.len(), 2);
        assert!(navigations_set_contains_url(
            &merged,
            &url("http://example.test:80/next")
        ));
        assert!(navigations_set_contains_url(
            &merged,
            &url("http://web-platform.test:8443/next")
        ));
        assert!(!navigations_set_contains_url(
            &merged,
            &url("http://web-platform.test:8000/next")
        ));

        let capped = merge_upgrade_insecure_navigations(
            &[],
            (0..MAX_UPGRADE_INSECURE_NAVIGATIONS + 20).map(|i| {
                UpgradeInsecureNavigationHost::try_new(format!("h{i}.test"), None).unwrap()
            }),
        );
        assert_eq!(capped.len(), MAX_UPGRADE_INSECURE_NAVIGATIONS);
    }

    #[test]
    fn should_upgrade_insecure_request_and_top_level_navigation_skip_trustworthy() {
        let none = InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE;
        let upgrade = InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS;
        let both = upgrade | InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT;

        assert!(!should_upgrade_insecure_request(
            none,
            &url("http://example.test/a.js")
        ));
        assert!(should_upgrade_insecure_request(
            upgrade,
            &url("http://example.test/a.js")
        ));
        assert!(should_upgrade_insecure_request(
            both,
            &url("http://192.0.2.1/a.png")
        ));
        assert!(should_upgrade_insecure_request(
            upgrade,
            &url("ws://example.test/ws")
        ));
        for skipped in [
            "https://example.test/a.js",
            "wss://example.test/ws",
            "http://localhost:8000/a.js",
            "http://sub.localhost/a.js",
            "http://127.0.0.1:8000/a.js",
            "http://[::1]:8000/a.js",
            "ws://localhost:8888/ws",
            "data:text/plain,hi",
        ] {
            assert!(
                !should_upgrade_insecure_request(upgrade, &url(skipped)),
                "expected no UIR upgrade: {skipped}"
            );
        }

        let set = merge_upgrade_insecure_navigations(
            &[],
            [
                UpgradeInsecureNavigationHost::from_url(&url("https://example.test:8443/"))
                    .unwrap(),
                UpgradeInsecureNavigationHost::from_url(&url("http://localhost:8000/")).unwrap(),
            ],
        );
        assert!(should_upgrade_top_level_navigation(
            &set,
            &url("http://example.test:8443/next")
        ));
        assert!(!should_upgrade_top_level_navigation(
            &set,
            &url("http://example.test:8000/next")
        ));
        assert!(!should_upgrade_top_level_navigation(
            &set,
            &url("http://other.test:8443/next")
        ));
        assert!(!should_upgrade_top_level_navigation(
            &set,
            &url("http://localhost:8000/next")
        ));
        assert_eq!(
            downgrade_https_url_to_http(&url("https://example.test:8443/a?x=1"))
                .unwrap()
                .as_str(),
            "http://example.test:8443/a?x=1"
        );
        assert_eq!(
            downgrade_https_url_to_http(&url("http://example.test/a")),
            None
        );
    }
}
