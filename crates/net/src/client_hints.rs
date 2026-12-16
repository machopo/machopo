//! User-Agent Client Hints (`Sec-CH-UA*`), bounded in-memory `Accept-CH`
//! storage, and `Accept-Language` request header attachment (WICG UA-CH,
//! RFC 8942, Chromium's `content/browser/client_hints/client_hints.cc`).
//!
//! All `Accept-CH` persistence and Permissions Policy delegation checks happen
//! on the browser/network side without trusting renderer-supplied headers or
//! adding IPC wire fields to `ResourceRequest`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use protocol::network::{RequestDestination, RequestMode, ResourceRequest};
use site::permissions_policy::{ParsedDeclaration, PermissionsPolicy, PermissionsPolicyFeature};
use site::user_agent::{ClientHint, ClientHintMask, UserAgentMetadata, parse_accept_ch_response};
use url::{Origin, Url};

/// Maximum number of tuple origins retained in one [`NetworkContext`]'s
/// in-memory `Accept-CH` store before evicting the least recently used entry.
pub const MAX_ACCEPT_CH_ORIGINS: usize = 1_024;

#[derive(Default)]
struct AcceptChStoreInner {
    entries: HashMap<Origin, (ClientHintMask, u64)>,
    tick: u64,
}

impl AcceptChStoreInner {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    fn hints_for_origin(&mut self, origin: &Origin) -> ClientHintMask {
        if !origin.is_tuple() {
            return ClientHintMask::EMPTY;
        }
        let next = self.next_tick();
        if let Some((mask, last_used)) = self.entries.get_mut(origin) {
            *last_used = next;
            *mask
        } else {
            ClientHintMask::EMPTY
        }
    }

    fn update_from_response(&mut self, url: &Url, headers: &[(String, String)]) {
        if !site::is_potentially_trustworthy_url(url) {
            return;
        }
        let origin = url.origin();
        if !origin.is_tuple() {
            return;
        }
        let Some(parsed) = parse_accept_ch_response(headers) else {
            return;
        };
        let high_entropy = parsed.high_entropy_only();
        if high_entropy.is_empty() {
            self.entries.remove(&origin);
            return;
        }
        let next = self.next_tick();
        if let Some(slot) = self.entries.get_mut(&origin) {
            *slot = (high_entropy, next);
            return;
        }
        if self.entries.len() >= MAX_ACCEPT_CH_ORIGINS
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(origin, (high_entropy, next));
    }
}

/// Partition-scoped, bounded in-memory `Accept-CH` opt-in store (Chromium's
/// `ClientHintsControllerDelegate`, memory-only).
#[derive(Clone, Default)]
pub(crate) struct AcceptChStore {
    inner: Arc<Mutex<AcceptChStoreInner>>,
}

impl AcceptChStore {
    /// Returns the high-entropy `Accept-CH` mask persisted for `origin`,
    /// touching its LRU recency when present.
    pub(crate) fn hints_for_origin(&self, origin: &Origin) -> ClientHintMask {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .hints_for_origin(origin)
    }

    /// Updates `url`'s origin entry if `url` is potentially trustworthy and
    /// `headers` contains at least one `Accept-CH` header line.
    pub(crate) fn update_from_response(&self, url: &Url, headers: &[(String, String)]) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .update_from_response(url, headers);
    }

    /// Clears persisted `Accept-CH` opt-ins for `origin` (invoked on
    /// `Clear-Site-Data: "clientHints"`, `"cookies"`, `"cache"`, or `"*"`).
    pub(crate) fn clear_origin(&self, origin: &Origin) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .remove(origin);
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

/// How Permissions Policy governs Client Hints delegation for a single load.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ClientHintPolicy {
    /// Top-level navigation or browser-internal request without an embedding
    /// document policy: low-entropy hints are allowed on trustworthy origins,
    /// and high-entropy hints follow the target origin's `Accept-CH` opt-in.
    #[default]
    TopLevel,
    /// Subresource or worker request governed by the requesting document's (or
    /// worker's) authoritative [`PermissionsPolicy`].
    Document(Arc<PermissionsPolicy>),
    /// Child frame (`<iframe>`) navigation governed by its parent document's
    /// [`PermissionsPolicy`] combined with the `<iframe>`'s snapshotted
    /// container policy (`allow` attribute) and `sandbox` opaque-origin flag.
    ChildNavigation {
        parent: Arc<PermissionsPolicy>,
        container: Arc<[ParsedDeclaration]>,
        opaque_origin: bool,
    },
}

impl ClientHintPolicy {
    /// Whether `feature` is permitted for an outgoing request to `target_origin`.
    #[must_use]
    pub fn allows_feature(
        &self,
        feature: PermissionsPolicyFeature,
        target_origin: &Origin,
    ) -> bool {
        match self {
            Self::TopLevel => true,
            Self::Document(policy) => policy.is_feature_enabled_for_origin(feature, target_origin),
            Self::ChildNavigation {
                parent,
                container,
                opaque_origin,
            } => {
                if !parent.inherited_enabled(feature) {
                    return false;
                }
                let opaque;
                let effective_origin = if *opaque_origin {
                    opaque = Origin::new_opaque();
                    &opaque
                } else {
                    target_origin
                };
                if let Some(parent_decl) = parent.header_declaration(feature)
                    && !parent_decl.matches(effective_origin)
                {
                    return false;
                }
                if let Some(container_decl) = container.iter().find(|d| d.feature == feature) {
                    return container_decl.matches(effective_origin);
                }
                parent.is_feature_enabled_for_origin(feature, effective_origin)
            }
        }
    }
}

/// Browser-internal Client Hints context passed alongside a `ResourceRequest`
/// into [`crate::NetworkContext`] (never serialized over IPC).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientHintContext {
    /// Committed top-level document origin for looking up top-level `Accept-CH`
    /// opt-ins on subframe, subresource, and worker requests.
    pub top_level_origin: Option<Origin>,
    /// Authoritative Permissions Policy governing delegation on this load.
    pub policy: ClientHintPolicy,
}

impl ClientHintContext {
    /// Context for a top-level document navigation.
    #[must_use]
    pub fn top_level() -> Self {
        Self::default()
    }
}

/// Per-[`crate::NetworkContext`] immutable configuration plus shared
/// [`AcceptChStore`].
#[derive(Clone)]
pub(crate) struct ClientHintConfig {
    pub(crate) metadata: Option<Arc<UserAgentMetadata>>,
    pub(crate) accept_language: Arc<str>,
    pub(crate) accept_ch: AcceptChStore,
}

impl ClientHintConfig {
    pub(crate) fn new(params: &crate::NetworkContextParams) -> Self {
        Self {
            metadata: params.user_agent_metadata.clone().map(Arc::new),
            accept_language: Arc::from(params.accept_language.as_str()),
            accept_ch: AcceptChStore::default(),
        }
    }
}

/// Whether `request` represents a top-level document navigation whose responses
/// may update `Accept-CH` and whose own origin supplies its high-entropy opt-in.
#[must_use]
pub(crate) fn is_main_frame_navigation(request: &ResourceRequest) -> bool {
    request.mode == RequestMode::Navigate
        && request.destination == RequestDestination::Document
        && request
            .trusted
            .as_ref()
            .is_none_or(|trusted| trusted.is_main_frame_navigation)
}

/// Appends `Accept-Language` and permitted `Sec-CH-UA*` headers for one HTTP
/// hop. Called after CORS preflight evaluation (so Client Hints and default
/// `Accept-Language` neither trigger preflight nor appear on `OPTIONS`) and
/// before the HTTP cache (so `Vary` matching operates on the final header set).
pub(crate) fn add_headers(
    config: &ClientHintConfig,
    context: &ClientHintContext,
    request: &ResourceRequest,
    wire_url: &Url,
    sent: &mut Vec<(String, String)>,
) {
    if !config.accept_language.is_empty()
        && !sent
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("accept-language"))
    {
        sent.push((
            "accept-language".to_owned(),
            config.accept_language.to_string(),
        ));
    }

    let Some(metadata) = &config.metadata else {
        return;
    };
    let target_origin = wire_url.origin();
    if !site::is_potentially_trustworthy_origin(&target_origin) {
        return;
    }

    let main_frame_nav = is_main_frame_navigation(request);

    for &hint in ClientHint::LOW_ENTROPY {
        if main_frame_nav
            || context
                .policy
                .allows_feature(hint.permissions_policy_feature(), &target_origin)
        {
            sent.push((hint.header_name().to_owned(), metadata.format_header(hint)));
        }
    }

    let opt_in_origin = if main_frame_nav {
        &target_origin
    } else if let Some(top) = &context.top_level_origin {
        top
    } else {
        &target_origin
    };
    let opt_in = config.accept_ch.hints_for_origin(opt_in_origin);
    if opt_in.is_empty() {
        return;
    }

    for &hint in ClientHint::HIGH_ENTROPY {
        if opt_in.contains(hint)
            && (main_frame_nav
                || context
                    .policy
                    .allows_feature(hint.permissions_policy_feature(), &target_origin))
        {
            sent.push((hint.header_name().to_owned(), metadata.format_header(hint)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use site::permissions_policy::{parse_allow_attribute, parse_header_value};

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn accept_ch_store_enforces_trustworthy_overwrite_clear_and_lru_bound() {
        let store = AcceptChStore::default();

        // Untrustworthy `http://a.test` is ignored.
        store.update_from_response(
            &url("http://a.test/"),
            &[("accept-ch".into(), "sec-ch-ua-arch".into())],
        );
        assert_eq!(store.len(), 0);

        // Trustworthy `https://a.test` persists high-entropy hints only.
        let a = url("https://a.test/");
        store.update_from_response(
            &a,
            &[("accept-ch".into(), "sec-ch-ua, sec-ch-ua-arch".into())],
        );
        let mask = store.hints_for_origin(&a.origin());
        assert!(mask.contains(ClientHint::UaArch));
        assert!(!mask.contains(ClientHint::Ua));

        // Response without `Accept-CH` leaves existing entry intact.
        store.update_from_response(&a, &[("content-type".into(), "text/html".into())]);
        assert!(
            store
                .hints_for_origin(&a.origin())
                .contains(ClientHint::UaArch)
        );

        // Empty `Accept-CH` clears stored opt-in.
        store.update_from_response(&a, &[("accept-ch".into(), "".into())]);
        assert!(store.hints_for_origin(&a.origin()).is_empty());
        assert_eq!(store.len(), 0);

        // LRU eviction keeps at most `MAX_ACCEPT_CH_ORIGINS` origins and evicts the oldest.
        for i in 0..MAX_ACCEPT_CH_ORIGINS {
            let u = url(&format!("https://origin-{i}.test/"));
            store.update_from_response(&u, &[("accept-ch".into(), "sec-ch-ua-bitness".into())]);
        }
        assert_eq!(store.len(), MAX_ACCEPT_CH_ORIGINS);
        // Touch origin-0 so origin-1 becomes the least recently used.
        assert!(
            store
                .hints_for_origin(&url("https://origin-0.test/").origin())
                .contains(ClientHint::UaBitness)
        );
        store.update_from_response(
            &url("https://overflow.test/"),
            &[("accept-ch".into(), "sec-ch-ua-model".into())],
        );
        assert_eq!(store.len(), MAX_ACCEPT_CH_ORIGINS);
        assert!(
            store
                .hints_for_origin(&url("https://origin-0.test/").origin())
                .contains(ClientHint::UaBitness)
        );
        assert!(
            store
                .hints_for_origin(&url("https://origin-1.test/").origin())
                .is_empty()
        );
        assert!(
            store
                .hints_for_origin(&url("https://overflow.test/").origin())
                .contains(ClientHint::UaModel)
        );
    }

    #[test]
    fn child_navigation_policy_combines_parent_header_and_container_allow() {
        let a = url("https://a.test/").origin();
        let b = url("https://b.test/").origin();
        let c = url("https://c.test/").origin();

        // Parent with no header: same-origin allowed, cross-origin denied unless `allow` grants it.
        let parent_default = Arc::new(PermissionsPolicy::create_from_parent(
            None,
            &[],
            Vec::new(),
            a.clone(),
        ));
        let allow_b: Arc<[ParsedDeclaration]> =
            parse_allow_attribute("ch-ua-platform-version", &a, Some(&b)).into();
        let child_with_allow = ClientHintPolicy::ChildNavigation {
            parent: parent_default.clone(),
            container: allow_b,
            opaque_origin: false,
        };
        assert!(child_with_allow.allows_feature(PermissionsPolicyFeature::ChUaPlatformVersion, &b));
        assert!(
            !child_with_allow.allows_feature(PermissionsPolicyFeature::ChUaPlatformVersion, &c)
        );
        assert!(!child_with_allow.allows_feature(PermissionsPolicyFeature::ChUaArch, &b));
        assert!(child_with_allow.allows_feature(PermissionsPolicyFeature::ChUaArch, &a));

        // Parent header `ch-ua-platform-version=*` delegates to cross-origin child navigation
        // unless container explicitly restricts via `'none'`.
        let parent_all = Arc::new(PermissionsPolicy::create_from_parent(
            None,
            &[],
            parse_header_value("ch-ua-platform-version=*", &a),
            a.clone(),
        ));
        let child_no_allow = ClientHintPolicy::ChildNavigation {
            parent: parent_all.clone(),
            container: Arc::from([]),
            opaque_origin: false,
        };
        assert!(child_no_allow.allows_feature(PermissionsPolicyFeature::ChUaPlatformVersion, &b));

        let allow_none: Arc<[ParsedDeclaration]> =
            parse_allow_attribute("ch-ua-platform-version 'none'", &a, Some(&b)).into();
        let child_deny = ClientHintPolicy::ChildNavigation {
            parent: parent_all,
            container: allow_none,
            opaque_origin: false,
        };
        assert!(!child_deny.allows_feature(PermissionsPolicyFeature::ChUaPlatformVersion, &b));

        // Parent header `ch-ua-platform-version=()` blocks even if iframe has `allow="*"`.
        let parent_none = Arc::new(PermissionsPolicy::create_from_parent(
            None,
            &[],
            parse_header_value("ch-ua-platform-version=()", &a),
            a.clone(),
        ));
        let allow_all: Arc<[ParsedDeclaration]> =
            parse_allow_attribute("ch-ua-platform-version *", &a, Some(&b)).into();
        let child_blocked = ClientHintPolicy::ChildNavigation {
            parent: parent_none,
            container: allow_all,
            opaque_origin: false,
        };
        assert!(!child_blocked.allows_feature(PermissionsPolicyFeature::ChUaPlatformVersion, &b));

        // Sandboxed iframe without `allow-same-origin` has an opaque origin:
        // default-`*` low-entropy hints stay allowed, while default-`self`
        // high-entropy hints are withheld even for same-origin URLs.
        let child_sandboxed = ClientHintPolicy::ChildNavigation {
            parent: parent_default,
            container: Arc::from([]),
            opaque_origin: true,
        };
        assert!(child_sandboxed.allows_feature(PermissionsPolicyFeature::ChUa, &a));
        assert!(!child_sandboxed.allows_feature(PermissionsPolicyFeature::ChUaArch, &a));
    }
}
