//! `Clear-Site-Data` response header parsing and per-hop clearing
//! (W3C Clear Site Data, Chromium's `content::ClearSiteDataHandlerImpl` /
//! `services::network::ClearSiteDataHeader`).
//!
//! Parsing uses the panic-free RFC 8941 Structured List parser in
//! [`site::structured_headers`]. Per-hop clearing runs inside `url_loader`
//! after `Set-Cookie` headers are processed and before following redirects or
//! delivering the response to callers, so same-response `Set-Cookie` and
//! cacheable responses never survive a clear and subsequent hops/scripts
//! observe the cleared state immediately.

use std::sync::{Arc, OnceLock};

use protocol::network::{ResourceRequest, TrustedParams};
use site::structured_headers::{Item, Member, ParameterizedItem, join_header_values, parse_list};
use site::{AncestorChainBit, StorageKey};
use tokio::sync::oneshot;
use url::{Origin, Url};

use crate::client_hints::ClientHintConfig;
use crate::cookies::{
    CookieJar, is_potentially_trustworthy, site_for_cookies_at, top_frame_site_at,
};
use crate::cors_preflight_cache::CorsPreflightCache;
use crate::http_cache::{HttpCache, key::partition_for};

/// Browser-side hook invoked by [`crate::NetworkContext`] when a response
/// carries `Clear-Site-Data`.
pub trait ClearSiteDataDelegate: Send + Sync {
    /// Clears DOM storage (`localStorage`, `sessionStorage`) and IndexedDB for
    /// `storage_key` and invokes `done` once all storage backends have finished.
    fn clear_storage(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>);

    /// Notifies live renderers in this partition to evict loaded in-memory
    /// resource caches (`ImageCache`, `FontResourceCache`) for `origin`.
    /// Dispatched onto each renderer's FIFO control channel before the
    /// response continues so subsequent loads observe the evicted state.
    fn clear_memory_cache(&self, origin: Origin);
}

/// The parsed data types requested by one response's `Clear-Site-Data`
/// header(s).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ClearSiteDataTypes {
    pub(crate) cookies: bool,
    pub(crate) cache: bool,
    pub(crate) storage: bool,
    pub(crate) client_hints: bool,
}

impl ClearSiteDataTypes {
    pub(crate) fn is_empty(self) -> bool {
        !(self.cookies || self.cache || self.storage || self.client_hints)
    }
}

/// Parses all `Clear-Site-Data` response headers as an RFC 8941 Structured
/// List (W3C Clear Site Data §3.1, Chromium's `ParseClearSiteDataHeader`).
///
/// Only quoted string items (`Item::String`, case-sensitive) are recognized:
/// - `"cookies"` clears cookies and client hints;
/// - `"cache"` clears HTTP/memory caches and client hints;
/// - `"storage"` clears DOM storage and IndexedDB;
/// - `"clientHints"` clears `Accept-CH` opt-ins;
/// - `"*"` clears all of the above.
///
/// Unknown quoted strings (including `"executionContexts"`), unquoted tokens,
/// inner lists, and item parameters are silently ignored without invalidating
/// other valid items in the same header. A syntactically malformed header
/// list is rejected as a whole and clears nothing.
pub(crate) fn parse_clear_site_data(headers: &[(String, String)]) -> ClearSiteDataTypes {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("clear-site-data"))
        .map(|(_, value)| value.as_str())
        .collect();
    if values.is_empty() {
        return ClearSiteDataTypes::default();
    }
    let combined = join_header_values(values);
    let Some(members) = parse_list(&combined) else {
        return ClearSiteDataTypes::default();
    };
    let mut types = ClearSiteDataTypes::default();
    for member in members {
        let Member::Item(ParameterizedItem {
            item: Item::String(token),
            ..
        }) = member
        else {
            continue;
        };
        match token.as_str() {
            "cookies" => {
                types.cookies = true;
                types.client_hints = true;
            }
            "cache" => {
                types.cache = true;
                types.client_hints = true;
            }
            "storage" => {
                types.storage = true;
            }
            "clientHints" => {
                types.client_hints = true;
            }
            "*" => {
                types.cookies = true;
                types.cache = true;
                types.storage = true;
                types.client_hints = true;
            }
            _ => {}
        }
    }
    types
}

/// Computes the partitioned [`StorageKey`] for a hop to `url` with `trusted`
/// params (`None` when `url`'s origin or the top-level site is opaque).
pub(crate) fn storage_key_for_hop(url: &Url, trusted: &TrustedParams) -> Option<StorageKey> {
    let origin = url.origin();
    if !origin.is_tuple() {
        return None;
    }
    if trusted.is_main_frame_navigation {
        return Some(StorageKey::first_party(&origin));
    }
    let top_site = top_frame_site_at(url, trusted)?;
    let site_for_cookies = site_for_cookies_at(url, trusted);
    let ancestor_chain_bit = if site_for_cookies.is_first_party(url) {
        AncestorChainBit::SameSite
    } else {
        AncestorChainBit::CrossSite
    };
    Some(StorageKey::from_parts(origin, top_site, ancestor_chain_bit))
}

/// Applies `Clear-Site-Data` response headers for a single hop, awaiting all
/// requested clears before returning so redirects and response consumers
/// observe the cleared state immediately.
#[expect(
    clippy::too_many_arguments,
    reason = "coordinates hop metadata with network subsystems and optional browser delegate"
)]
pub(crate) async fn apply(
    request: &ResourceRequest,
    url: &Url,
    credentials: bool,
    url_chain: &[Url],
    retry_activated: bool,
    headers: &[(String, String)],
    cookies: &CookieJar,
    cache: &HttpCache,
    preflight_cache: &CorsPreflightCache,
    client_hints_config: &ClientHintConfig,
    delegate: &OnceLock<Arc<dyn ClearSiteDataDelegate>>,
    reporting_internal: &tokio::sync::mpsc::Sender<crate::reporting::ReportingInternalEvent>,
) {
    if !credentials {
        return;
    }
    let Some(trusted) = request.trusted.as_ref() else {
        return;
    };
    if !is_potentially_trustworthy(url) {
        return;
    }
    let origin = url.origin();
    if !origin.is_tuple() {
        return;
    }
    let types = parse_clear_site_data(headers);
    if types.is_empty() {
        return;
    }
    let storage_key = storage_key_for_hop(url, trusted);
    if types.cookies {
        let hop_kind = if request.mode == protocol::network::RequestMode::Navigate {
            crate::cookies::StorageAccessHopKind::Navigate
        } else {
            crate::cookies::StorageAccessHopKind::Subresource
        };
        cookies
            .clear_site_data(url, trusted, url_chain, retry_activated, hop_kind)
            .await;
        if let Some(key) = storage_key.clone() {
            let _ = reporting_internal
                .send(crate::reporting::ReportingInternalEvent::ClearStorageKey(
                    key,
                ))
                .await;
        }
    }
    // Client Hints opt-ins are stored unpartitioned per top-level origin, so
    // only first-party contexts may clear them (matching Chromium's
    // `ClearSiteDataHandler` third-party guard).
    if types.client_hints
        && storage_key
            .as_ref()
            .is_some_and(|key| !key.is_third_party())
    {
        client_hints_config.accept_ch.clear_origin(&origin);
    }
    if types.cache {
        if let Some(partition) = partition_for(request, url) {
            preflight_cache.clear_for_origin_and_partition(&origin, &partition);
            cache.wait_for_load().await;
            let (done_tx, done_rx) = oneshot::channel();
            cache.clear_for_origin_and_partition(&origin, &partition, move || {
                let _ = done_tx.send(());
            });
            let _ = done_rx.await;
        }
        if let Some(delegate) = delegate.get() {
            delegate.clear_memory_cache(origin);
        }
    }
    if types.storage
        && let Some(delegate) = delegate.get()
        && let Some(storage_key) = storage_key
    {
        let (done_tx, done_rx) = oneshot::channel();
        delegate.clear_storage(
            storage_key,
            Box::new(move || {
                let _ = done_tx.send(());
            }),
        );
        let _ = done_rx.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(value: &str) -> Vec<(String, String)> {
        vec![("clear-site-data".to_owned(), value.to_owned())]
    }

    #[test]
    fn parses_known_quoted_tokens_and_wildcard() {
        assert_eq!(parse_clear_site_data(&[]), ClearSiteDataTypes::default());
        assert_eq!(
            parse_clear_site_data(&header("\"cookies\"")),
            ClearSiteDataTypes {
                cookies: true,
                cache: false,
                storage: false,
                client_hints: true,
            }
        );
        assert_eq!(
            parse_clear_site_data(&header("\"cache\"")),
            ClearSiteDataTypes {
                cookies: false,
                cache: true,
                storage: false,
                client_hints: true,
            }
        );
        assert_eq!(
            parse_clear_site_data(&header("\"storage\"")),
            ClearSiteDataTypes {
                cookies: false,
                cache: false,
                storage: true,
                client_hints: false,
            }
        );
        assert_eq!(
            parse_clear_site_data(&header("\"clientHints\"")),
            ClearSiteDataTypes {
                cookies: false,
                cache: false,
                storage: false,
                client_hints: true,
            }
        );
        assert_eq!(
            parse_clear_site_data(&header("\"*\"")),
            ClearSiteDataTypes {
                cookies: true,
                cache: true,
                storage: true,
                client_hints: true,
            }
        );
    }

    #[test]
    fn combines_multiple_headers_ignores_unknowns_and_rejects_malformed() {
        // Multiple headers are combined per RFC 9110 §5.3.
        let combined = vec![
            ("Clear-Site-Data".to_owned(), "\"cookies\"".to_owned()),
            (
                "clear-site-data".to_owned(),
                "\"storage\", \"executionContexts\", \"unknown\"".to_owned(),
            ),
        ];
        assert_eq!(
            parse_clear_site_data(&combined),
            ClearSiteDataTypes {
                cookies: true,
                cache: false,
                storage: true,
                client_hints: true,
            }
        );

        // Unquoted tokens, wrong-case strings, inner lists, and parameters.
        assert_eq!(
            parse_clear_site_data(&header(
                "cookies, \"Cookies\", (\"storage\"), \"cache\";a=1"
            )),
            ClearSiteDataTypes {
                cookies: false,
                cache: true,
                storage: false,
                client_hints: true,
            }
        );

        // Syntactically invalid Structured Lists clear nothing at all.
        for bad in [
            "\"cookies\",",
            "\"cookies\" \"storage\"",
            "\"unterminated",
            "\"cookies\", \"unterminated",
        ] {
            assert_eq!(
                parse_clear_site_data(&header(bad)),
                ClearSiteDataTypes::default(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn storage_key_for_hop_matches_first_party_third_party_and_aba() {
        let a = Url::parse("https://a.example/x").unwrap();
        let b = Url::parse("https://b.example/x").unwrap();

        // Main-frame navigation -> first-party StorageKey of the hop's URL.
        let main_nav = TrustedParams {
            site_for_cookies: Some("https://other.example".to_owned()),
            top_frame_site: Some("https://other.example".to_owned()),
            is_main_frame_navigation: true,
            ..TrustedParams::default()
        };
        assert_eq!(
            storage_key_for_hop(&a, &main_nav)
                .and_then(|k| k.serialize())
                .as_deref(),
            Some("https://a.example/")
        );

        // First-party subresource/iframe.
        let fp = TrustedParams {
            site_for_cookies: Some("https://a.example".to_owned()),
            top_frame_site: Some("https://a.example".to_owned()),
            frame_site: Some("https://a.example".to_owned()),
            ..TrustedParams::default()
        };
        assert_eq!(
            storage_key_for_hop(&a, &fp)
                .and_then(|k| k.serialize())
                .as_deref(),
            Some("https://a.example/")
        );

        // Third-party cross-site iframe/fetch (`b` inside top `a`).
        let tp = TrustedParams {
            site_for_cookies: None,
            top_frame_site: Some("https://a.example".to_owned()),
            frame_site: Some("https://b.example".to_owned()),
            ..TrustedParams::default()
        };
        assert_eq!(
            storage_key_for_hop(&b, &tp)
                .and_then(|k| k.serialize())
                .as_deref(),
            Some("https://b.example/^0https://a.example")
        );

        // Double-partitioned ABA (`a` inside `b` inside `a`): `top_site == a`,
        // `site_for_cookies == None` -> CrossSite -> `^31`.
        let aba = TrustedParams {
            site_for_cookies: None,
            top_frame_site: Some("https://a.example".to_owned()),
            frame_site: Some("https://a.example".to_owned()),
            ..TrustedParams::default()
        };
        assert_eq!(
            storage_key_for_hop(&a, &aba)
                .and_then(|k| k.serialize())
                .as_deref(),
            Some("https://a.example/^31")
        );

        // Opaque top-level site -> None.
        let opaque_top = TrustedParams {
            site_for_cookies: None,
            top_frame_site: None,
            frame_site: Some("https://a.example".to_owned()),
            ..TrustedParams::default()
        };
        assert_eq!(storage_key_for_hop(&a, &opaque_top), None);
    }
}
