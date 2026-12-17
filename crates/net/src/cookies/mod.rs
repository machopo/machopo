//! HTTP cookies (Chromium's `//net/cookies`, RFC 6265bis): a `Set-Cookie`
//! line taken apart ([`ParsedCookie`]), the cookie it makes for the URL
//! that set it ([`CanonicalCookie`]), and the jar that keeps them and says
//! which a request sends ([`CookieMonster`]). Where Chromium's behavior (its
//! features as they are on by default) and the draft differ, Chromium's,
//! said where.
//!
//! The network context's loads use them through its jar (`CookieJar`),
//! which works out each hop's SameSite context and partition
//! ([`CookiePartitionKey`]) from the request's trusted params and keeps to
//! the cookie policy; its persistent cookies are kept in the profile's
//! `Cookies` database (`SqlitePersistentCookieStore`).

mod canonical_cookie;
mod cookie_constants;
mod cookie_inclusion_status;
mod cookie_jar;
mod cookie_monster;
mod cookie_options;
mod cookie_partition_key;
mod cookie_util;
mod parsed_cookie;
pub(crate) mod sqlite_persistent_cookie_store;
mod storage_access;
mod time;

pub use canonical_cookie::{CanonicalCookie, LAX_ALLOW_UNSAFE_MAX_AGE_SECS, MAX_EXPIRY_DAYS};
pub use cookie_constants::{CookiePriority, CookieSameSite, CookieSourceScheme, CookieSourceType};
pub use cookie_inclusion_status::{CookieInclusionStatus, ExclusionReason};
pub use cookie_jar::{CookieDeletionFilter, PartitionFilter};
pub(crate) use cookie_jar::{
    CookieJar, CookieManagerCall, ScriptCookies, StorageAccessHopKind, site_for_cookies_at,
    top_frame_site_at,
};
pub use cookie_monster::{
    ACCESS_UPDATE_THRESHOLD_SECONDS, CookieMonster, DOMAIN_COOKIES_QUOTA_HIGH,
    DOMAIN_COOKIES_QUOTA_LOW, DOMAIN_COOKIES_QUOTA_MEDIUM, DOMAIN_MAX_COOKIES,
    DOMAIN_PURGE_COOKIES, MAX_COOKIES, PER_PARTITION_DOMAIN_MAX_COOKIE_BYTES,
    PER_PARTITION_DOMAIN_MAX_COOKIES, PURGE_COOKIES, PersistentCookieStore,
    SAFE_FROM_GLOBAL_PURGE_DAYS,
};
pub use cookie_options::{CookieOptions, SameSiteCookieContext};
pub use cookie_partition_key::CookiePartitionKey;
pub use cookie_util::is_potentially_trustworthy;
pub use cookie_util::parse_cookie_expiration_time;
pub use parsed_cookie::{
    MAX_COOKIE_ATTRIBUTE_VALUE_SIZE, MAX_COOKIE_NAME_PLUS_VALUE_SIZE, ParsedCookie,
};
pub use sqlite_persistent_cookie_store::{
    CookieCryptoDelegate, CookieCryptoInit, CookieValueCrypto,
};
pub use storage_access::StorageAccessPolicy;
pub(crate) use storage_access::{
    ActivateStorageAccess, StorageAccessStatus, parse_activate_storage_access,
};
pub use time::Time;
