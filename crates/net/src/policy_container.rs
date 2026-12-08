//! A document's or worker's policy container (HTML's; Chromium's
//! `PolicyContainerPolicies`): the policies it has from its response, or
//! from the document it inherits them from (an `about:blank`'s or a
//! `data:` URL's initiator, an `about:srcdoc`'s parent, a blob URL's
//! maker), copied whole. Sandbox flags are kept apart, and CSP is not yet
//! stored here.

use protocol::network::{CrossOriginEmbedderPolicy, ReferrerPolicy};

use crate::cross_origin_opener_policy::CrossOriginOpenerPolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PolicyContainer {
    /// Its `Cross-Origin-Opener-Policy`: a top-level document's (a child
    /// frame's document has none, whatever it says).
    pub opener_policy: CrossOriginOpenerPolicy,
    /// Its `Cross-Origin-Embedder-Policy`: a secure context's response's.
    pub embedder_policy: CrossOriginEmbedderPolicy,
    /// Its `Referrer-Policy` (Chromium's `PolicyContainerPolicies::
    /// referrer_policy`). [`ReferrerPolicy::Default`] resolves to
    /// `strict-origin-when-cross-origin` when computing a `Referer`.
    pub referrer_policy: ReferrerPolicy,
    /// It is a secure context (Chromium's `is_web_secure_context`): its
    /// top-level document's URL is potentially trustworthy, as it commits.
    /// A dedicated worker's is its owner's.
    pub is_web_secure_context: bool,
}
