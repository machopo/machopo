//! The user agent string and structured Client Hints metadata (Chromium's
//! `embedder_support::GetUserAgent` / `GetUserAgentMetadata`), delegated to
//! `site::user_agent` as the single source shared by HTTP headers and DOM.

pub use site::user_agent::{UserAgentMetadata, user_agent};

/// Structured UA Client Hints metadata for this platform.
#[must_use]
pub fn user_agent_metadata() -> UserAgentMetadata {
    UserAgentMetadata::default_for_platform()
}
