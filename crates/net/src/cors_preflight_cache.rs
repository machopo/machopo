//! In-memory CORS-preflight cache (Fetch §4.9, Chromium's
//! `services/network/public/cpp/cors/preflight_cache.cc` and
//! `preflight_result.cc`).
//!
//! Entries are keyed by `(CachePartition, origin, url_without_fragment,
//! credentials)` so cross-site embeddings never share preflight state and
//! tainted / opaque (`"null"`) origins never hit or populate the cache.
//! Capacity is bounded at [`MAX_PREFLIGHT_CACHE_ENTRIES`] (4,096) with
//! expired-first then LRU eviction.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use protocol::network::{
    CredentialsMode, ResourceRequest, cors_unsafe_request_header_names, is_cors_safelisted_method,
};
use url::{Origin, Url};

use crate::cors::ParsedPreflight;
use crate::http_cache::key::{CachePartition, partition_for};

/// Maximum number of entries retained in one [`crate::NetworkContext`]'s CORS
/// preflight cache (Chromium's `kMaxCacheEntries = 4096`).
pub(crate) const MAX_PREFLIGHT_CACHE_ENTRIES: usize = 4_096;

/// Default lifetime when `Access-Control-Max-Age` is absent or empty
/// (Fetch §4.9, Chromium's `kDefaultTimeout`).
pub(crate) const DEFAULT_PREFLIGHT_MAX_AGE: Duration = Duration::from_secs(5);

/// Maximum lifetime allowed for `Access-Control-Max-Age` (Chromium's 2-hour
/// `kMaxTimeout` cap).
pub(crate) const MAX_PREFLIGHT_MAX_AGE: Duration = Duration::from_secs(7_200);

/// Parses `Access-Control-Max-Age` per Fetch §4.9 and Chromium's
/// `PreflightResult::ParseMaxAge`:
/// - Absent or blank value → [`DEFAULT_PREFLIGHT_MAX_AGE`] (5 s).
/// - Non-negative ASCII integer → clamped to [`MAX_PREFLIGHT_MAX_AGE`] (7,200 s),
///   with `0` returning `None` (do not cache and evict any existing entry).
/// - Negative or malformed non-empty value (e.g. `"-1"`, `"10, 20"`, `"abc"`) →
///   `None` (do not cache).
pub(crate) fn parse_max_age(raw: Option<&str>) -> Option<Duration> {
    let Some(raw) = raw else {
        return Some(DEFAULT_PREFLIGHT_MAX_AGE);
    };
    let trimmed = raw.trim_matches(|c| matches!(c, ' ' | '\t'));
    if trimmed.is_empty() {
        return Some(DEFAULT_PREFLIGHT_MAX_AGE);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match trimmed.parse::<u64>() {
        Ok(0) => None,
        Ok(secs) => Some(Duration::from_secs(
            secs.min(MAX_PREFLIGHT_MAX_AGE.as_secs()),
        )),
        // All bytes were verified to be ASCII digits, so parse failure means
        // overflow beyond `u64::MAX`: clamp to the maximum cap.
        Err(_) => Some(MAX_PREFLIGHT_MAX_AGE),
    }
}

/// Serializes `url` without its `#fragment` component.
fn url_without_fragment(url: &Url) -> String {
    let text = url.as_str();
    match text.find('#') {
        Some(idx) => text.get(..idx).unwrap_or(text).to_owned(),
        None => text.to_owned(),
    }
}

/// Partitioned lookup key for a cached CORS preflight result.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PreflightCacheKey {
    partition: CachePartition,
    origin: String,
    url: String,
    credentials: bool,
}

impl PreflightCacheKey {
    /// Builds a cache key for `request` targeting `url` from `request_origin`.
    ///
    /// Returns `None` when the initiator origin is opaque or tainted (`"null"`)
    /// or when the request has no network partition (`TrustedParams` absent or
    /// opaque frame/top-level site), ensuring opaque origins never alias and
    /// unpartitioned/transient contexts bypass the cache.
    pub(crate) fn for_request(
        request: &ResourceRequest,
        url: &Url,
        request_origin: &str,
    ) -> Option<Self> {
        if request_origin == "null" {
            return None;
        }
        let partition = partition_for(request, url)?;
        Some(Self {
            partition,
            origin: request_origin.to_owned(),
            url: url_without_fragment(url),
            credentials: request.credentials == CredentialsMode::Include,
        })
    }
}

struct PreflightCacheEntry {
    target_origin: Origin,
    methods: HashSet<String>,
    allow_all_methods: bool,
    headers: HashSet<String>,
    allow_all_headers: bool,
    expiry: Instant,
    last_used: u64,
}

impl PreflightCacheEntry {
    fn matches(&self, method: &str, headers: &[(String, String)]) -> bool {
        if !self.allow_all_methods
            && !is_cors_safelisted_method(method)
            && !self.methods.contains(method)
        {
            return false;
        }
        // Fetch §4.9: `Authorization` is never CORS-safelisted and is never
        // covered by a wildcard `*` entry — it must be allowed explicitly.
        for name in cors_unsafe_request_header_names(headers) {
            if !self.headers.contains(&name) && (!self.allow_all_headers || name == "authorization")
            {
                return false;
            }
        }
        true
    }
}

struct CorsPreflightCacheInner {
    entries: HashMap<PreflightCacheKey, PreflightCacheEntry>,
    max_entries: usize,
    tick: u64,
}

impl CorsPreflightCacheInner {
    fn with_capacity_limit(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries,
            tick: 0,
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    fn allows(
        &mut self,
        key: &PreflightCacheKey,
        method: &str,
        headers: &[(String, String)],
        now: Instant,
    ) -> bool {
        let Some(expired) = self.entries.get(key).map(|entry| entry.expiry <= now) else {
            return false;
        };
        if expired {
            self.entries.remove(key);
            return false;
        }
        let next = self.next_tick();
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        if entry.matches(method, headers) {
            entry.last_used = next;
            true
        } else {
            false
        }
    }

    fn insert(
        &mut self,
        key: PreflightCacheKey,
        target_origin: Origin,
        parsed: ParsedPreflight,
        now: Instant,
    ) {
        let Some(max_age) = parsed.max_age else {
            self.entries.remove(&key);
            return;
        };
        let Some(expiry) = now.checked_add(max_age) else {
            return;
        };
        let last_used = self.next_tick();
        let entry = PreflightCacheEntry {
            target_origin,
            methods: parsed.methods,
            allow_all_methods: parsed.allow_all_methods,
            headers: parsed.headers,
            allow_all_headers: parsed.allow_all_headers,
            expiry,
            last_used,
        };
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = entry;
            return;
        }
        if self.max_entries == 0 {
            return;
        }
        if self.entries.len() >= self.max_entries {
            self.entries.retain(|_, existing| existing.expiry > now);
        }
        if self.entries.len() >= self.max_entries
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, existing)| existing.last_used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, entry);
    }

    fn remove(&mut self, key: &PreflightCacheKey) {
        self.entries.remove(key);
    }

    fn clear_for_origin_and_partition(&mut self, origin: &Origin, partition: &CachePartition) {
        let origin_serialized = origin.ascii_serialization();
        self.entries.retain(|key, entry| {
            !(key.partition == *partition
                && (entry.target_origin == *origin || key.origin == origin_serialized))
        });
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Partition-scoped, bounded in-memory CORS preflight cache shared across
/// requests in a single [`crate::NetworkContext`] (Chromium's `PreflightCache`).
#[derive(Clone)]
pub(crate) struct CorsPreflightCache {
    inner: Arc<Mutex<CorsPreflightCacheInner>>,
}

impl Default for CorsPreflightCache {
    fn default() -> Self {
        Self::with_capacity_limit(MAX_PREFLIGHT_CACHE_ENTRIES)
    }
}

impl CorsPreflightCache {
    fn with_capacity_limit(max_entries: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CorsPreflightCacheInner::with_capacity_limit(
                max_entries,
            ))),
        }
    }

    /// Whether `request`'s load flags require bypassing preflight cache lookup
    /// (Chromium's `PreflightController::RetrieveCacheFlags`:
    /// `LOAD_VALIDATE_CACHE | LOAD_BYPASS_CACHE | LOAD_DISABLE_CACHE`).
    pub(crate) fn should_bypass_lookup(request: &ResourceRequest) -> bool {
        request.load_flags.validate_cache
            || request.load_flags.bypass_cache
            || request.load_flags.disable_cache
    }

    /// Whether `request`'s load flags disallow storing a preflight result
    /// (`LOAD_DISABLE_CACHE`, e.g. `fetch({ cache: "no-store" })`).
    pub(crate) fn should_skip_store(request: &ResourceRequest) -> bool {
        request.load_flags.disable_cache
    }

    /// Returns `true` if a non-expired cached entry for `key` authorizes
    /// `method` and `headers` at `now`.
    pub(crate) fn allows(
        &self,
        key: &PreflightCacheKey,
        method: &str,
        headers: &[(String, String)],
        now: Instant,
    ) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allows(key, method, headers, now)
    }

    /// Stores `parsed` under `key` (replacing any prior entry for `key`), or
    /// removes `key` when `parsed.max_age` is `None`.
    pub(crate) fn insert(
        &self,
        key: PreflightCacheKey,
        target_origin: Origin,
        parsed: ParsedPreflight,
        now: Instant,
    ) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, target_origin, parsed, now);
    }

    /// Evicts any cached entry for `key` (called when a fresh preflight fails).
    pub(crate) fn remove(&self, key: &PreflightCacheKey) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    /// Clears entries matching `origin` (as either target or requester origin)
    /// within `partition` (invoked on `Clear-Site-Data: "cache"` / `"*"`).
    pub(crate) fn clear_for_origin_and_partition(
        &self,
        origin: &Origin,
        partition: &CachePartition,
    ) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear_for_origin_and_partition(origin, partition);
    }

    /// Clears every entry in the cache (invoked on `Network.clearBrowserCache`).
    pub(crate) fn clear(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .len()
    }
}

#[cfg(test)]
mod tests {
    use protocol::network::{RequestDestination, RequestMode, TrustedParams};

    use super::*;

    fn req_with_partition(url: &str, top: &str, frame: &str, include: bool) -> ResourceRequest {
        let mut req = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
        req.mode = RequestMode::Cors;
        req.credentials = if include {
            CredentialsMode::Include
        } else {
            CredentialsMode::SameOrigin
        };
        req.trusted = Some(TrustedParams {
            site_for_cookies: (top == frame).then(|| top.to_owned()),
            top_frame_site: Some(top.to_owned()),
            frame_site: Some(frame.to_owned()),
            initiator: Some(frame.to_owned()),
            is_main_frame_navigation: false,
            has_user_activation: false,
            has_storage_access: false,
            embedder_policy: Default::default(),
            referrer: None,
            referrer_policy: Default::default(),
        });
        req
    }

    fn parsed(
        methods: &[&str],
        allow_all_methods: bool,
        headers: &[&str],
        allow_all_headers: bool,
        max_age: Option<Duration>,
    ) -> ParsedPreflight {
        ParsedPreflight {
            methods: methods.iter().map(|s| (*s).to_owned()).collect(),
            allow_all_methods,
            headers: headers.iter().map(|s| s.to_ascii_lowercase()).collect(),
            allow_all_headers,
            max_age,
        }
    }

    #[test]
    fn parse_max_age_handles_default_cap_zero_and_invalid() {
        assert_eq!(parse_max_age(None), Some(Duration::from_secs(5)));
        assert_eq!(parse_max_age(Some("")), Some(Duration::from_secs(5)));
        assert_eq!(parse_max_age(Some(" \t ")), Some(Duration::from_secs(5)));
        assert_eq!(parse_max_age(Some("0")), None);
        assert_eq!(parse_max_age(Some("000")), None);
        assert_eq!(parse_max_age(Some("-1")), None);
        assert_eq!(parse_max_age(Some("+10")), None);
        assert_eq!(parse_max_age(Some("10, 20")), None);
        assert_eq!(parse_max_age(Some("abc")), None);
        assert_eq!(parse_max_age(Some("1.5")), None);
        assert_eq!(parse_max_age(Some(" 600 ")), Some(Duration::from_secs(600)));
        assert_eq!(
            parse_max_age(Some("7200")),
            Some(Duration::from_secs(7_200))
        );
        assert_eq!(
            parse_max_age(Some("86400")),
            Some(Duration::from_secs(7_200))
        );
        assert_eq!(
            parse_max_age(Some("99999999999999999999999999999")),
            Some(Duration::from_secs(7_200))
        );
    }

    #[test]
    fn key_excludes_opaque_tainted_and_unpartitioned_requests() {
        let url = Url::parse("https://api.example/v1#frag").unwrap();
        let req = req_with_partition(
            url.as_str(),
            "https://app.example",
            "https://app.example",
            false,
        );
        assert!(PreflightCacheKey::for_request(&req, &url, "null").is_none());
        let key = PreflightCacheKey::for_request(&req, &url, "https://app.example").unwrap();
        assert_eq!(key.url, "https://api.example/v1");

        let mut no_trusted = req.clone();
        no_trusted.trusted = None;
        assert!(PreflightCacheKey::for_request(&no_trusted, &url, "https://app.example").is_none());
    }

    #[test]
    fn wildcard_headers_never_match_authorization_and_expiry_evicts() {
        let cache = CorsPreflightCache::default();
        let url = Url::parse("https://api.example/v1").unwrap();
        let req = req_with_partition(
            url.as_str(),
            "https://app.example",
            "https://app.example",
            false,
        );
        let key = PreflightCacheKey::for_request(&req, &url, "https://app.example").unwrap();
        let t0 = Instant::now();
        cache.insert(
            key.clone(),
            url.origin(),
            parsed(
                &["POST"],
                false,
                &["*"],
                true,
                Some(Duration::from_secs(10)),
            ),
            t0,
        );

        assert!(cache.allows(
            &key,
            "POST",
            &[("x-custom".into(), "1".into())],
            t0 + Duration::from_secs(5),
        ));
        assert!(
            !cache.allows(
                &key,
                "POST",
                &[("Authorization".into(), "Bearer tok".into())],
                t0 + Duration::from_secs(5),
            ),
            "wildcard header cache entry must not authorize Authorization"
        );
        assert!(
            !cache.allows(
                &key,
                "POST",
                &[("x-custom".into(), "1".into())],
                t0 + Duration::from_secs(10),
            ),
            "entry at exact expiry timestamp must be treated as expired"
        );
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn bounded_eviction_prefers_expired_entries_then_lru() {
        let cache = CorsPreflightCache::with_capacity_limit(2);
        let t0 = Instant::now();
        let make = |path: &str| {
            let url = Url::parse(&format!("https://api.example/{path}")).unwrap();
            let req = req_with_partition(
                url.as_str(),
                "https://app.example",
                "https://app.example",
                false,
            );
            let key = PreflightCacheKey::for_request(&req, &url, "https://app.example").unwrap();
            (url, key)
        };
        let (u1, k1) = make("1");
        let (u2, k2) = make("2");
        let (u3, k3) = make("3");
        let (u4, k4) = make("4");

        cache.insert(
            k1.clone(),
            u1.origin(),
            parsed(&["PUT"], false, &[], false, Some(Duration::from_secs(5))),
            t0,
        );
        cache.insert(
            k2.clone(),
            u2.origin(),
            parsed(&["PUT"], false, &[], false, Some(Duration::from_secs(60))),
            t0,
        );
        // At t0 + 10s, k1 is expired so inserting k3 purges k1 and keeps k2.
        cache.insert(
            k3.clone(),
            u3.origin(),
            parsed(&["PUT"], false, &[], false, Some(Duration::from_secs(60))),
            t0 + Duration::from_secs(10),
        );
        assert_eq!(cache.len(), 2);
        assert!(cache.allows(&k2, "PUT", &[], t0 + Duration::from_secs(11)));
        // Touching k2 made k3 the LRU entry, so inserting k4 evicts k3.
        cache.insert(
            k4.clone(),
            u4.origin(),
            parsed(&["PUT"], false, &[], false, Some(Duration::from_secs(60))),
            t0 + Duration::from_secs(12),
        );
        assert_eq!(cache.len(), 2);
        assert!(cache.allows(&k2, "PUT", &[], t0 + Duration::from_secs(13)));
        assert!(!cache.allows(&k3, "PUT", &[], t0 + Duration::from_secs(13)));
        assert!(cache.allows(&k4, "PUT", &[], t0 + Duration::from_secs(13)));
    }

    #[test]
    fn clear_for_origin_and_partition_isolates_other_partitions() {
        let cache = CorsPreflightCache::default();
        let url = Url::parse("https://api.example/data").unwrap();
        let req_a = req_with_partition(
            url.as_str(),
            "https://site-a.example",
            "https://site-a.example",
            false,
        );
        let req_b = req_with_partition(
            url.as_str(),
            "https://site-b.example",
            "https://site-b.example",
            false,
        );
        let key_a = PreflightCacheKey::for_request(&req_a, &url, "https://site-a.example").unwrap();
        let key_b = PreflightCacheKey::for_request(&req_b, &url, "https://site-b.example").unwrap();
        let t0 = Instant::now();
        cache.insert(
            key_a.clone(),
            url.origin(),
            parsed(&["PUT"], false, &[], false, Some(Duration::from_secs(60))),
            t0,
        );
        cache.insert(
            key_b.clone(),
            url.origin(),
            parsed(&["PUT"], false, &[], false, Some(Duration::from_secs(60))),
            t0,
        );
        let part_a = partition_for(&req_a, &url).unwrap();
        cache.clear_for_origin_and_partition(&url.origin(), &part_a);
        assert!(!cache.allows(&key_a, "PUT", &[], t0));
        assert!(cache.allows(&key_b, "PUT", &[], t0));
    }
}
