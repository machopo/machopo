//! A document's or worker's policy container (HTML's; Chromium's
//! `PolicyContainerPolicies`): the policies it has from its response, or
//! from the document it inherits them from (an `about:blank`'s or a
//! `data:` URL's initiator, an `about:srcdoc`'s parent, a blob URL's
//! maker), copied whole. Sandbox flags are kept apart.

use std::sync::Arc;

use protocol::network::{CrossOriginEmbedderPolicy, ReferrerPolicy};
use site::csp::Policy;

use crate::cross_origin_opener_policy::CrossOriginOpenerPolicy;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolicyContainer {
    /// Its `Cross-Origin-Opener-Policy`: a top-level document's (a child
    /// frame's document has none, whatever it says).
    pub opener_policy: CrossOriginOpenerPolicy,
    /// Its `Cross-Origin-Opener-Policy-Report-Only`: a top-level document's.
    pub opener_policy_report_only: CrossOriginOpenerPolicy,
    /// Parsed `report-to` endpoint on `Cross-Origin-Opener-Policy`.
    pub opener_policy_reporting_endpoint: Option<String>,
    /// Parsed `report-to` endpoint on `Cross-Origin-Opener-Policy-Report-Only`.
    pub opener_policy_report_only_reporting_endpoint: Option<String>,
    /// Its `Cross-Origin-Embedder-Policy`: a secure context's response's.
    pub embedder_policy: CrossOriginEmbedderPolicy,
    /// Its `Cross-Origin-Embedder-Policy-Report-Only`: a secure context's response's.
    pub embedder_policy_report_only: CrossOriginEmbedderPolicy,
    /// Parsed `report-to` endpoint on `Cross-Origin-Embedder-Policy`.
    pub embedder_policy_reporting_endpoint: Option<String>,
    /// Parsed `report-to` endpoint on `Cross-Origin-Embedder-Policy-Report-Only`.
    pub embedder_policy_report_only_reporting_endpoint: Option<String>,
    /// Its `Referrer-Policy` (Chromium's `PolicyContainerPolicies::
    /// referrer_policy`). [`ReferrerPolicy::Default`] resolves to
    /// `strict-origin-when-cross-origin` when computing a `Referer`.
    pub referrer_policy: ReferrerPolicy,
    /// It is a secure context (Chromium's `is_web_secure_context`): its
    /// top-level document's URL is potentially trustworthy, as it commits.
    /// A dedicated worker's is its owner's.
    pub is_web_secure_context: bool,
    /// Whether this context prohibits mixed security contexts (W3C Mixed
    /// Content Level 2 §3.1; Chromium's `DoesOriginSchemeRestrictMixedContent`):
    /// true when the document/worker itself or any ancestor frame uses a
    /// cryptographic scheme (`https:` / `wss:`; ancestor chain OR, unlike
    /// [`Self::is_web_secure_context`] which is an ancestor AND).
    pub prohibits_mixed_security_contexts: bool,
    /// Active enforced insecure-request policy (`block-all-mixed-content` /
    /// `upgrade-insecure-requests`; Chromium's
    /// `blink::mojom::InsecureRequestPolicy`), inherited across child frames
    /// (including cross-origin OOPIFs), local schemes, and dedicated workers.
    pub insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Normalized `(host, port)` set for top-level / popup navigation upgrading
    /// (W3C Upgrade Insecure Requests §3.1; Chromium's
    /// `insecure_navigations_set`), inherited across child frames (including
    /// cross-origin OOPIFs) and local schemes. Empty by default (zero
    /// allocation), capped at `site::mixed_content::MAX_UPGRADE_INSECURE_NAVIGATIONS`.
    pub upgrade_insecure_navigations_set: Arc<[site::mixed_content::UpgradeInsecureNavigationHost]>,
    /// Its Content Security Policies (Chromium's `PolicyContainerPolicies::
    /// content_security_policies`), within the limits a document carries
    /// (`site::csp::fit`). The list never changes: a `<meta>`'s policy
    /// makes a new one. It is shared, not owned by one holder: a frame's
    /// node, each of its loaders, the blob URLs it made, its history entry
    /// and its workers all have it, the blob URLs and the entry for longer
    /// than the document, and the loaders' and the blob URLs' tables are
    /// read on the IO thread.
    pub content_security_policies: Arc<[Policy]>,
}
