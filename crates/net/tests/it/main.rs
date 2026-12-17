//! `net`'s integration tests, one binary, as every crate's: a new test file
//! joins it (a module here) instead of being a binary of its own.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod blob_loads;
mod blocked_loopback;
mod clear_site_data;
mod client;
mod client_hints;
mod content_encoding;
mod cookie_loads;
mod cookie_monster;
mod cookies;
mod embedder_policy;
mod event_source;
mod http_cache;
mod load;
mod redirects;
mod referrer;
mod resend;
mod sec_fetch;
mod timing;
mod whole;
