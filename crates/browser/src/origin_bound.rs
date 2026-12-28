//! Browser-side wrappers that bind cross-navigation data to an authoritative
//! [`url::Origin`] or filter multi-hop data before it crosses into a renderer.
//!
//! Holding data inside [`OriginBound`] or [`RedirectChain`] makes forgetting
//! the origin filter before sending IPC or exporting capabilities (such as
//! `Blob` grants) a compile error rather than a runtime cross-origin leak.

use protocol::network::{LoadTiming, RedirectInfo};
use protocol::renderer::RedirectSummary;

use crate::site_info::SiteInfo;

/// Memory-accounting byte size of an [`OriginBound`] payload, exposed without
/// revealing the payload's contents across origins.
pub(crate) trait AccountedBytes {
    fn accounted_bytes(&self) -> usize;

    /// Evicts bulk memory-accounted payloads while preserving small fixed
    /// metadata (such as scroll restoration mode and scroll offset). Returns
    /// `true` when the remaining value is completely empty and the enclosing
    /// [`OriginBound`] wrapper itself can be dropped.
    fn evict_accounted_bytes(&mut self) -> bool;
}

/// A value authored by a specific [`url::Origin`] that must not cross into a
/// renderer (or trigger capability grants) without an explicit origin or
/// process-lock check.
///
/// Both fields are private and no `Deref`, `AsRef`, or unconditional unwrap is
/// exposed: callers must pass the target [`url::Origin`] or [`SiteInfo`] lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginBound<T> {
    origin: url::Origin,
    value: T,
}

impl<T> OriginBound<T> {
    /// Binds `value` to its authoritative authoring `origin`.
    pub(crate) fn new(origin: url::Origin, value: T) -> Self {
        Self { origin, value }
    }

    /// Returns the authoring origin without exposing the wrapped value.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "authoring origin accessor for callers inspecting ownership without unwrapping"
        )
    )]
    pub(crate) fn origin(&self) -> &url::Origin {
        &self.origin
    }

    /// Returns the memory-accounting byte size of the wrapped value without
    /// exposing its contents across origins.
    pub(crate) fn accounted_bytes(&self) -> usize
    where
        T: AccountedBytes,
    {
        self.value.accounted_bytes()
    }

    /// Evicts bulk memory-accounted payloads from the wrapped value without
    /// exposing its contents across origins. Returns `true` when nothing
    /// remains and the wrapper itself may be dropped.
    pub(crate) fn evict_accounted_bytes(&mut self) -> bool
    where
        T: AccountedBytes,
    {
        self.value.evict_accounted_bytes()
    }

    /// Consumes the wrapper and returns the value iff `target` is the exact
    /// same origin.
    ///
    /// For tuple origins this checks `(scheme, host, port)`; for opaque origins
    /// only clones of the same unique opaque origin match, while any freshly
    /// minted opaque origin (error page, newly sandboxed frame, `data:` reload)
    /// returns `None`.
    pub(crate) fn into_for_origin(self, target: &url::Origin) -> Option<T> {
        (self.origin == *target).then_some(self.value)
    }

    /// Borrows the value iff `target` is the exact same origin.
    pub(crate) fn as_for_origin(&self, target: &url::Origin) -> Option<&T> {
        (self.origin == *target).then_some(&self.value)
    }

    /// Mutably borrows the value iff `target` is the exact same origin.
    pub(crate) fn as_mut_for_origin(&mut self, target: &url::Origin) -> Option<&mut T> {
        (self.origin == *target).then_some(&mut self.value)
    }

    /// Consumes the wrapper and returns the value iff a renderer locked to
    /// `lock` is permitted to read site-scoped data for this value's tuple
    /// origin.
    ///
    /// Opaque origins are rejected even though `site_info::allows_origin`
    /// allows any process to *host* an opaque document: data authored by one
    /// opaque document must never leak to another document sharing the same
    /// site lock. Use [`Self::into_for_origin`] for opaque-origin data.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "site-level origin-bound filter for process-lock callers"
        )
    )]
    pub(crate) fn into_for_lock(self, lock: &SiteInfo) -> Option<T> {
        (self.origin.is_tuple() && crate::site_info::allows_origin(Some(lock), &self.origin))
            .then_some(self.value)
    }

    /// Borrows the value iff a renderer locked to `lock` is permitted to read
    /// site-scoped data for this value's tuple origin.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "site-level origin-bound filter for process-lock callers"
        )
    )]
    pub(crate) fn as_for_lock(&self, lock: &SiteInfo) -> Option<&T> {
        (self.origin.is_tuple() && crate::site_info::allows_origin(Some(lock), &self.origin))
            .then_some(&self.value)
    }
}

/// One redirect hop recorded by the browser while a navigation is in flight.
/// Kept private inside [`RedirectChain`] so raw cross-origin URLs, timings,
/// and `Timing-Allow-Origin` headers never leave the browser.
#[derive(Debug, Clone)]
struct RedirectHopRecord {
    origin: Option<url::Origin>,
    timing: Option<LoadTiming>,
    /// Its headers named `Timing-Allow-Origin`.
    timing_allow_origin: Vec<(String, String)>,
}

/// Ordered redirect hops recorded during a navigation (Chromium's
/// `NavigationRequest` redirect chain). Only its filtered [`RedirectSummary`]
/// crosses into the committing renderer.
#[derive(Debug, Clone, Default)]
pub(crate) struct RedirectChain {
    hops: Vec<RedirectHopRecord>,
}

impl RedirectChain {
    /// Records one redirect hop as the network layer reports it.
    pub(crate) fn push(&mut self, redirect: &RedirectInfo) {
        self.push_parts(
            &redirect.response.url,
            redirect.response.timing,
            redirect
                .response
                .headers
                .iter()
                .filter(|(name, _)| name == "timing-allow-origin")
                .cloned()
                .collect(),
        );
    }

    fn push_parts(
        &mut self,
        url: &str,
        timing: Option<LoadTiming>,
        timing_allow_origin: Vec<(String, String)>,
    ) {
        let origin = url::Url::parse(url).ok().map(|parsed| parsed.origin());
        self.hops.push(RedirectHopRecord {
            origin,
            timing,
            timing_allow_origin,
        });
    }

    /// Summarizes the chain for a document committing with `destination`
    /// origin.
    ///
    /// `has_cross_origin_redirects` is true whenever any hop's origin differs
    /// from `destination`. Redirect count and start/end timestamps are exposed
    /// only when every hop is same-origin with `destination` or every hop opts
    /// in via `Timing-Allow-Origin` (`*`, or `destination`'s ASCII
    /// serialization when `!no_referrer` and `destination` is a tuple origin).
    pub(crate) fn summarize_for(
        &self,
        destination: &url::Origin,
        no_referrer: bool,
    ) -> RedirectSummary {
        let same_origin = |hop: &RedirectHopRecord| {
            hop.origin
                .as_ref()
                .is_some_and(|origin| origin == destination)
        };
        let all_same_origin = self.hops.iter().all(same_origin);
        let has_cross_origin_redirects = !all_same_origin;
        if self.hops.is_empty() {
            return RedirectSummary::default();
        }
        // When the request carries `no-referrer` or the destination origin is
        // opaque, Fetch serializes the request origin as `"null"`, which only
        // matches `Timing-Allow-Origin: *` (never literal `"null"`).
        let destination_header =
            (!no_referrer && destination.is_tuple()).then(|| destination.ascii_serialization());
        let opted_in = |hop: &RedirectHopRecord| {
            site::timing_allow_origin::allows(
                &hop.timing_allow_origin,
                destination_header.as_deref(),
            )
        };
        let exposed = all_same_origin || self.hops.iter().all(opted_in);
        if !exposed {
            return RedirectSummary {
                has_cross_origin_redirects,
                count: 0,
                start: None,
                end: None,
            };
        }
        RedirectSummary {
            has_cross_origin_redirects,
            count: u32::try_from(self.hops.len()).unwrap_or(u32::MAX),
            start: self
                .hops
                .first()
                .and_then(|hop| hop.timing)
                .map(|timing| timing.request_start),
            end: self
                .hops
                .last()
                .and_then(|hop| hop.timing)
                .map(|timing| timing.response_end),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ipc::TimeTicks;
    use protocol::network::{LoadTiming, RedirectInfo, ResponseHead, ResponseTainting};
    use protocol::renderer::RedirectSummary;

    use super::{OriginBound, RedirectChain};
    use crate::site_info::SiteInfo;

    fn origin(url: &str) -> url::Origin {
        url::Url::parse(url).unwrap().origin()
    }

    fn site_lock(url: &str) -> SiteInfo {
        SiteInfo::Web {
            site: site::Site::of(&origin(url)),
            origin: None,
            isolation: None,
        }
    }

    fn origin_keyed_lock(url: &str) -> SiteInfo {
        let o = origin(url);
        SiteInfo::Web {
            site: site::Site::of(&o),
            origin: Some(o),
            isolation: None,
        }
    }

    fn tick(base: TimeTicks, ms: u64) -> TimeTicks {
        base.checked_add(Duration::from_millis(ms)).unwrap()
    }

    fn redirect_info(url: &str, timing: Option<LoadTiming>, tao: Option<&str>) -> RedirectInfo {
        let mut headers = Vec::new();
        if let Some(value) = tao {
            headers.push(("timing-allow-origin".to_owned(), value.to_owned()));
        }
        let head = ResponseHead {
            url: url.to_owned(),
            status: 302,
            status_text: "Found".to_owned(),
            redirected: false,
            tainting: ResponseTainting::Basic,
            mime_type: String::new(),
            charset: None,
            headers,
            timing,
            remote_address: None,
            protocol: "http/1.1".to_owned(),
            encoded_headers_length: 0,
            cache_state: protocol::network::CacheState::NotCached,
            timing_allow_passed: false,
            effective_referrer: None,
            permanent_redirect_url: None,
            activate_storage_access_load: false,
        };
        RedirectInfo {
            new_url: "https://a.test/dest".to_owned(),
            new_method: "GET".to_owned(),
            response: head,
            insecure_scheme_was_upgraded: false,
        }
    }

    fn timing_at(base: TimeTicks, start_ms: u64, end_ms: u64) -> LoadTiming {
        LoadTiming {
            request_start: tick(base, start_ms),
            dns: None,
            connect: None,
            ssl_start: None,
            send_start: tick(base, start_ms),
            receive_headers_end: tick(base, end_ms),
            response_end: tick(base, end_ms),
        }
    }

    #[test]
    fn origin_bound_matches_only_exact_origin() {
        let a = origin("https://a.test/one");
        let a_other_path = origin("https://a.test/two");
        let a_other_port = origin("https://a.test:8443/one");
        let b = origin("https://b.test/one");

        let bound = OriginBound::new(a.clone(), "secret");
        assert_eq!(bound.origin(), &a);
        assert_eq!(bound.as_for_origin(&a_other_path), Some(&"secret"));
        assert_eq!(bound.as_for_origin(&a_other_port), None);
        assert_eq!(bound.as_for_origin(&b), None);

        assert_eq!(bound.clone().into_for_origin(&b), None);
        assert_eq!(bound.into_for_origin(&a_other_path), Some("secret"));
    }

    #[test]
    fn origin_bound_mut_matches_only_exact_origin() {
        let a = origin("https://a.test/");
        let b = origin("https://b.test/");
        let mut bound = OriginBound::new(a.clone(), 1_u32);
        assert!(bound.as_mut_for_origin(&b).is_none());
        *bound.as_mut_for_origin(&a).unwrap() = 2;
        assert_eq!(bound.into_for_origin(&a), Some(2));
    }

    #[test]
    fn origin_bound_opaque_matches_only_cloned_instance() {
        let opaque_a = url::Origin::new_opaque();
        let opaque_a_clone = opaque_a.clone();
        let opaque_b = url::Origin::new_opaque();
        let tuple = origin("https://a.test/");

        let bound = OriginBound::new(opaque_a, "opaque-secret");
        assert_eq!(bound.as_for_origin(&opaque_b), None);
        assert_eq!(bound.as_for_origin(&tuple), None);
        assert_eq!(
            bound.into_for_origin(&opaque_a_clone),
            Some("opaque-secret")
        );
    }

    #[test]
    fn origin_bound_lock_checks_site_and_origin_keying_and_rejects_opaque() {
        let a_sub = origin("https://sub.a.test/");
        let a_root_lock = site_lock("https://a.test/");
        let b_lock = site_lock("https://b.test/");
        let a_origin_lock = origin_keyed_lock("https://a.test/");
        let a_sub_origin_lock = origin_keyed_lock("https://sub.a.test/");

        let bound = OriginBound::new(a_sub, "site-data");
        assert_eq!(bound.as_for_lock(&a_root_lock), Some(&"site-data"));
        assert_eq!(bound.as_for_lock(&b_lock), None);
        assert_eq!(bound.as_for_lock(&a_origin_lock), None);
        assert_eq!(bound.as_for_lock(&a_sub_origin_lock), Some(&"site-data"));
        assert_eq!(bound.clone().into_for_lock(&b_lock), None);
        assert_eq!(bound.into_for_lock(&a_root_lock), Some("site-data"));

        // Opaque-origin values must never be unwrapped by a site lock.
        let opaque = OriginBound::new(url::Origin::new_opaque(), "opaque-data");
        assert_eq!(opaque.as_for_lock(&a_root_lock), None);
        assert_eq!(opaque.into_for_lock(&a_root_lock), None);
    }

    #[test]
    fn redirect_chain_empty_returns_default_summary() {
        let chain = RedirectChain::default();
        assert_eq!(
            chain.summarize_for(&origin("https://a.test/"), false),
            RedirectSummary::default()
        );
    }

    #[test]
    fn redirect_chain_same_origin_exposes_count_and_bounds() {
        let base = TimeTicks::now();
        let mut chain = RedirectChain::default();
        chain.push(&redirect_info(
            "https://a.test/one",
            Some(timing_at(base, 10, 19)),
            None,
        ));
        chain.push(&redirect_info(
            "https://a.test/two",
            Some(timing_at(base, 20, 25)),
            None,
        ));
        let summary = chain.summarize_for(&origin("https://a.test/final"), false);
        assert_eq!(
            summary,
            RedirectSummary {
                has_cross_origin_redirects: false,
                count: 2,
                start: Some(tick(base, 10)),
                end: Some(tick(base, 25)),
            }
        );
    }

    #[test]
    fn redirect_chain_cross_origin_requires_tao_on_every_hop() {
        let base = TimeTicks::now();
        let dest = origin("https://a.test/final");

        // Cross-origin without TAO: hidden, has_cross_origin_redirects = true.
        let mut hidden = RedirectChain::default();
        hidden.push(&redirect_info(
            "https://b.test/hop",
            Some(timing_at(base, 10, 19)),
            None,
        ));
        assert_eq!(
            hidden.summarize_for(&dest, false),
            RedirectSummary {
                has_cross_origin_redirects: true,
                count: 0,
                start: None,
                end: None,
            }
        );

        // Comma-separated TAO naming destination exposes timing, but keeps
        // has_cross_origin_redirects = true (unload timing stays hidden).
        let mut named = RedirectChain::default();
        named.push(&redirect_info(
            "https://b.test/hop",
            Some(timing_at(base, 10, 19)),
            Some("https://c.test, https://a.test"),
        ));
        assert_eq!(
            named.summarize_for(&dest, false),
            RedirectSummary {
                has_cross_origin_redirects: true,
                count: 1,
                start: Some(tick(base, 10)),
                end: Some(tick(base, 19)),
            }
        );
        // Under no-referrer, named origin does not match; only `*` does.
        assert_eq!(
            named.summarize_for(&dest, true),
            RedirectSummary {
                has_cross_origin_redirects: true,
                count: 0,
                start: None,
                end: None,
            }
        );

        let mut wildcard = RedirectChain::default();
        wildcard.push(&redirect_info(
            "https://b.test/hop",
            Some(timing_at(base, 10, 19)),
            Some("*"),
        ));
        assert_eq!(wildcard.summarize_for(&dest, true).count, 1);

        // Mixed chain: a same-origin hop without TAO before a cross-origin
        // hop with TAO still hides the chain (every hop must opt in).
        let mut mixed = RedirectChain::default();
        mixed.push(&redirect_info(
            "https://a.test/one",
            Some(timing_at(base, 10, 15)),
            None,
        ));
        mixed.push(&redirect_info(
            "https://b.test/two",
            Some(timing_at(base, 20, 25)),
            Some("*"),
        ));
        assert_eq!(
            mixed.summarize_for(&dest, false),
            RedirectSummary {
                has_cross_origin_redirects: true,
                count: 0,
                start: None,
                end: None,
            }
        );

        // Once every hop opts in, count and start/end are exposed.
        let mut all_tao = RedirectChain::default();
        all_tao.push(&redirect_info(
            "https://a.test/one",
            Some(timing_at(base, 10, 15)),
            Some("https://a.test"),
        ));
        all_tao.push(&redirect_info(
            "https://b.test/two",
            Some(timing_at(base, 20, 25)),
            Some("https://a.test"),
        ));
        assert_eq!(
            all_tao.summarize_for(&dest, false),
            RedirectSummary {
                has_cross_origin_redirects: true,
                count: 2,
                start: Some(tick(base, 10)),
                end: Some(tick(base, 25)),
            }
        );
    }

    #[test]
    fn redirect_chain_opaque_destination_rejects_literal_null_tao() {
        let base = TimeTicks::now();
        let opaque = url::Origin::new_opaque();

        let mut null_tao = RedirectChain::default();
        null_tao.push(&redirect_info(
            "https://a.test/hop",
            Some(timing_at(base, 10, 19)),
            Some("null"),
        ));
        assert_eq!(
            null_tao.summarize_for(&opaque, false),
            RedirectSummary {
                has_cross_origin_redirects: true,
                count: 0,
                start: None,
                end: None,
            }
        );

        let mut wildcard = RedirectChain::default();
        wildcard.push(&redirect_info(
            "https://a.test/hop",
            Some(timing_at(base, 10, 19)),
            Some("*"),
        ));
        assert_eq!(wildcard.summarize_for(&opaque, false).count, 1);
    }
}
