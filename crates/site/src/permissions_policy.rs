//! W3C Permissions Policy core types, parsers, and §7 inheritance/query
//! algorithms (Chromium's `services/network/public/cpp/permissions_policy/`).
//!
//! Shared across `site`, `protocol`, `net`, `browser`, `dom`, `dom_api`, and
//! `renderer` so Browser-authoritative policy computation and renderer-side
//! `<iframe allow>` / `document.permissionsPolicy` reflection execute the exact
//! same logic without cross-crate duplication.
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

use url::{Host, Url};

pub use url::Origin;

use crate::structured_headers::{self, Member};

/// Maximum number of feature declarations kept in a single header or container
/// policy (matches the IPC wire bound).
pub const MAX_POLICY_DECLARATIONS: usize = 32;
/// Maximum number of origin patterns kept per feature allowlist (matches the
/// IPC wire bound).
pub const MAX_ALLOWLIST_ORIGINS: usize = 64;
/// Maximum byte length of one serialized origin pattern on the wire.
pub const MAX_ORIGIN_PATTERN_BYTES: usize = 256;

/// Policy-controlled features implemented by machopo (W3C Permissions Policy
/// registry, Chromium's `network::mojom::PermissionsPolicyFeature`).
///
/// Only features actually implemented and enforced are registered here so
/// `document.permissionsPolicy.features()` never advertises unsupported APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PermissionsPolicyFeature {
    /// Geolocation API (`"geolocation"`, default allowlist `self`).
    Geolocation = 0,
    /// Screen Wake Lock API (`"screen-wake-lock"`, default allowlist `self`).
    ScreenWakeLock = 1,
    /// Cross-Origin Isolation (`"cross-origin-isolated"`, default allowlist `self`).
    CrossOriginIsolated = 2,
    /// Synchronous `XMLHttpRequest` (`"sync-xhr"`, default allowlist `*`).
    SyncXhr = 3,
    /// `Sec-CH-UA` low-entropy User-Agent Client Hint (`"ch-ua"`, default `*`).
    ChUa = 4,
    /// `Sec-CH-UA-Mobile` low-entropy User-Agent Client Hint (`"ch-ua-mobile"`, default `*`).
    ChUaMobile = 5,
    /// `Sec-CH-UA-Platform` low-entropy User-Agent Client Hint (`"ch-ua-platform"`, default `*`).
    ChUaPlatform = 6,
    /// `Sec-CH-UA-Arch` high-entropy User-Agent Client Hint (`"ch-ua-arch"`, default `self`).
    ChUaArch = 7,
    /// `Sec-CH-UA-Bitness` high-entropy User-Agent Client Hint (`"ch-ua-bitness"`, default `self`).
    ChUaBitness = 8,
    /// `Sec-CH-UA-Full-Version` high-entropy User-Agent Client Hint (`"ch-ua-full-version"`, default `self`).
    ChUaFullVersion = 9,
    /// `Sec-CH-UA-Full-Version-List` high-entropy User-Agent Client Hint (`"ch-ua-full-version-list"`, default `self`).
    ChUaFullVersionList = 10,
    /// `Sec-CH-UA-Model` high-entropy User-Agent Client Hint (`"ch-ua-model"`, default `self`).
    ChUaModel = 11,
    /// `Sec-CH-UA-Platform-Version` high-entropy User-Agent Client Hint (`"ch-ua-platform-version"`, default `self`).
    ChUaPlatformVersion = 12,
    /// `Sec-CH-UA-WoW64` high-entropy User-Agent Client Hint (`"ch-ua-wow64"`, default `self`).
    ChUaWow64 = 13,
    /// `Sec-CH-UA-Form-Factors` high-entropy User-Agent Client Hint (`"ch-ua-form-factors"`, default `self`).
    ChUaFormFactors = 14,
    /// `navigator.userAgentData.getHighEntropyValues()` JS high-entropy UA
    /// Client Hints gate (`"ch-ua-high-entropy-values"`, default `*`).
    ChUaHighEntropyValues = 15,
    /// Fullscreen API (`"fullscreen"`, default allowlist `self`).
    Fullscreen = 16,
    /// Media that plays before the user has acted on the frame, for what they
    /// did in one around it (`"autoplay"`, default allowlist `self`).
    Autoplay = 17,
    /// `navigator.clipboard`'s reads (`"clipboard-read"`, default allowlist
    /// `self`).
    ClipboardRead = 18,
    /// `navigator.clipboard`'s writes (`"clipboard-write"`, default allowlist
    /// `self`).
    ClipboardWrite = 19,
}

/// A feature's default allowlist when neither header nor container policy
/// specifies one (W3C Permissions Policy §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultAllowlist {
    /// `*`: enabled in top-level documents and all nested frames by default.
    All,
    /// `self`: enabled in top-level documents and same-origin frames by default.
    SelfOnly,
}

impl PermissionsPolicyFeature {
    /// Every registered feature in canonical order.
    pub const ALL: &'static [Self] = &[
        Self::Geolocation,
        Self::ScreenWakeLock,
        Self::CrossOriginIsolated,
        Self::SyncXhr,
        Self::ChUa,
        Self::ChUaMobile,
        Self::ChUaPlatform,
        Self::ChUaArch,
        Self::ChUaBitness,
        Self::ChUaFullVersion,
        Self::ChUaFullVersionList,
        Self::ChUaModel,
        Self::ChUaPlatformVersion,
        Self::ChUaWow64,
        Self::ChUaFormFactors,
        Self::ChUaHighEntropyValues,
        Self::Fullscreen,
        Self::Autoplay,
        Self::ClipboardRead,
        Self::ClipboardWrite,
    ];

    /// Bitmask with every registered feature enabled.
    pub const ALL_BITS: u64 = 0xF_FFFF;

    /// Canonical lowercase feature token name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Geolocation => "geolocation",
            Self::ScreenWakeLock => "screen-wake-lock",
            Self::CrossOriginIsolated => "cross-origin-isolated",
            Self::SyncXhr => "sync-xhr",
            Self::ChUa => "ch-ua",
            Self::ChUaMobile => "ch-ua-mobile",
            Self::ChUaPlatform => "ch-ua-platform",
            Self::ChUaArch => "ch-ua-arch",
            Self::ChUaBitness => "ch-ua-bitness",
            Self::ChUaFullVersion => "ch-ua-full-version",
            Self::ChUaFullVersionList => "ch-ua-full-version-list",
            Self::ChUaModel => "ch-ua-model",
            Self::ChUaPlatformVersion => "ch-ua-platform-version",
            Self::ChUaWow64 => "ch-ua-wow64",
            Self::ChUaFormFactors => "ch-ua-form-factors",
            Self::ChUaHighEntropyValues => "ch-ua-high-entropy-values",
            Self::Fullscreen => "fullscreen",
            Self::Autoplay => "autoplay",
            Self::ClipboardRead => "clipboard-read",
            Self::ClipboardWrite => "clipboard-write",
        }
    }

    /// Parses an exact lowercase feature token name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "geolocation" => Some(Self::Geolocation),
            "screen-wake-lock" => Some(Self::ScreenWakeLock),
            "cross-origin-isolated" => Some(Self::CrossOriginIsolated),
            "sync-xhr" => Some(Self::SyncXhr),
            "ch-ua" => Some(Self::ChUa),
            "ch-ua-mobile" => Some(Self::ChUaMobile),
            "ch-ua-platform" => Some(Self::ChUaPlatform),
            "ch-ua-arch" => Some(Self::ChUaArch),
            "ch-ua-bitness" => Some(Self::ChUaBitness),
            "ch-ua-full-version" => Some(Self::ChUaFullVersion),
            "ch-ua-full-version-list" => Some(Self::ChUaFullVersionList),
            "ch-ua-model" => Some(Self::ChUaModel),
            "ch-ua-platform-version" => Some(Self::ChUaPlatformVersion),
            "ch-ua-wow64" => Some(Self::ChUaWow64),
            "ch-ua-form-factors" => Some(Self::ChUaFormFactors),
            "ch-ua-high-entropy-values" => Some(Self::ChUaHighEntropyValues),
            "fullscreen" => Some(Self::Fullscreen),
            "autoplay" => Some(Self::Autoplay),
            "clipboard-read" => Some(Self::ClipboardRead),
            "clipboard-write" => Some(Self::ClipboardWrite),
            _ => None,
        }
    }

    /// Parses a feature token name ASCII case-insensitively (for `<iframe allow>`).
    pub fn from_ascii_case_insensitive(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("geolocation") {
            Some(Self::Geolocation)
        } else if name.eq_ignore_ascii_case("screen-wake-lock") {
            Some(Self::ScreenWakeLock)
        } else if name.eq_ignore_ascii_case("cross-origin-isolated") {
            Some(Self::CrossOriginIsolated)
        } else if name.eq_ignore_ascii_case("sync-xhr") {
            Some(Self::SyncXhr)
        } else if name.eq_ignore_ascii_case("ch-ua") {
            Some(Self::ChUa)
        } else if name.eq_ignore_ascii_case("ch-ua-mobile") {
            Some(Self::ChUaMobile)
        } else if name.eq_ignore_ascii_case("ch-ua-platform") {
            Some(Self::ChUaPlatform)
        } else if name.eq_ignore_ascii_case("ch-ua-arch") {
            Some(Self::ChUaArch)
        } else if name.eq_ignore_ascii_case("ch-ua-bitness") {
            Some(Self::ChUaBitness)
        } else if name.eq_ignore_ascii_case("ch-ua-full-version") {
            Some(Self::ChUaFullVersion)
        } else if name.eq_ignore_ascii_case("ch-ua-full-version-list") {
            Some(Self::ChUaFullVersionList)
        } else if name.eq_ignore_ascii_case("ch-ua-model") {
            Some(Self::ChUaModel)
        } else if name.eq_ignore_ascii_case("ch-ua-platform-version") {
            Some(Self::ChUaPlatformVersion)
        } else if name.eq_ignore_ascii_case("ch-ua-wow64") {
            Some(Self::ChUaWow64)
        } else if name.eq_ignore_ascii_case("ch-ua-form-factors") {
            Some(Self::ChUaFormFactors)
        } else if name.eq_ignore_ascii_case("ch-ua-high-entropy-values") {
            Some(Self::ChUaHighEntropyValues)
        } else if name.eq_ignore_ascii_case("fullscreen") {
            Some(Self::Fullscreen)
        } else if name.eq_ignore_ascii_case("autoplay") {
            Some(Self::Autoplay)
        } else if name.eq_ignore_ascii_case("clipboard-read") {
            Some(Self::ClipboardRead)
        } else if name.eq_ignore_ascii_case("clipboard-write") {
            Some(Self::ClipboardWrite)
        } else {
            None
        }
    }

    /// Reconstructs a feature from its `u8` wire discriminant.
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Geolocation),
            1 => Some(Self::ScreenWakeLock),
            2 => Some(Self::CrossOriginIsolated),
            3 => Some(Self::SyncXhr),
            4 => Some(Self::ChUa),
            5 => Some(Self::ChUaMobile),
            6 => Some(Self::ChUaPlatform),
            7 => Some(Self::ChUaArch),
            8 => Some(Self::ChUaBitness),
            9 => Some(Self::ChUaFullVersion),
            10 => Some(Self::ChUaFullVersionList),
            11 => Some(Self::ChUaModel),
            12 => Some(Self::ChUaPlatformVersion),
            13 => Some(Self::ChUaWow64),
            14 => Some(Self::ChUaFormFactors),
            15 => Some(Self::ChUaHighEntropyValues),
            16 => Some(Self::Fullscreen),
            17 => Some(Self::Autoplay),
            18 => Some(Self::ClipboardRead),
            19 => Some(Self::ClipboardWrite),
            _ => None,
        }
    }

    /// Bit position inside `PermissionsPolicy::inherited_bits`.
    pub const fn bit(self) -> u64 {
        1_u64 << (self as u8)
    }

    /// Default allowlist per specification.
    pub const fn default_allowlist(self) -> DefaultAllowlist {
        match self {
            Self::Geolocation
            | Self::ScreenWakeLock
            | Self::CrossOriginIsolated
            | Self::ChUaArch
            | Self::ChUaBitness
            | Self::ChUaFullVersion
            | Self::ChUaFullVersionList
            | Self::ChUaModel
            | Self::ChUaPlatformVersion
            | Self::ChUaWow64
            | Self::ChUaFormFactors
            | Self::Fullscreen
            | Self::Autoplay
            | Self::ClipboardRead
            | Self::ClipboardWrite => DefaultAllowlist::SelfOnly,
            Self::SyncXhr
            | Self::ChUa
            | Self::ChUaMobile
            | Self::ChUaPlatform
            | Self::ChUaHighEntropyValues => DefaultAllowlist::All,
        }
    }
}

/// A tuple origin or HTTP-header subdomain wildcard origin such as
/// `"https://*.example.com:8443"` (Chromium's `network::OriginWithPossibleWildcards`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OriginWithPossibleWildcards {
    scheme: String,
    host: Host<String>,
    port: u16,
    has_subdomain_wildcard: bool,
}

impl OriginWithPossibleWildcards {
    /// Parses `input` as a tuple origin, optionally accepting a single leftmost
    /// `*.` subdomain wildcard when `allow_wildcard` is `true` (HTTP
    /// `Permissions-Policy` header only; `<iframe allow>` passes `false`).
    pub fn parse(input: &str, allow_wildcard: bool) -> Option<Self> {
        if input.is_empty() || input.len() > MAX_ORIGIN_PATTERN_BYTES {
            return None;
        }
        let (scheme_raw, after_sep) = input.split_once("://")?;
        if scheme_raw.is_empty() || !is_valid_scheme(scheme_raw) {
            return None;
        }
        if let Some(after_wildcard) = after_sep.strip_prefix("*.") {
            if !allow_wildcard {
                return None;
            }
            // Reject `*.*.` or any remaining wildcard character in the host/authority.
            let authority = after_wildcard
                .split(['/', '?', '#'])
                .next()
                .unwrap_or(after_wildcard);
            if authority.is_empty() || authority.contains('*') || authority.starts_with('.') {
                return None;
            }
            let reconstructed = format!("{scheme_raw}://{after_wildcard}");
            let parsed = Url::parse(&reconstructed).ok()?;
            // Wildcard origins may not carry userinfo, non-root path, query, or fragment.
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.path() != "/"
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return None;
            }
            let Origin::Tuple(scheme, host, port) = parsed.origin() else {
                return None;
            };
            // Subdomain wildcards only apply to domain hosts, never IP literals.
            let Host::Domain(ref domain) = host else {
                return None;
            };
            if domain.is_empty() || domain.contains('*') {
                return None;
            }
            let out = Self {
                scheme,
                host,
                port,
                has_subdomain_wildcard: true,
            };
            if out.serialize().len() > MAX_ORIGIN_PATTERN_BYTES {
                return None;
            }
            return Some(out);
        }

        // Non-wildcard origin: reject any `*` in the authority (e.g. `example.*.test`).
        let authority = after_sep.split(['/', '?', '#']).next().unwrap_or(after_sep);
        if authority.contains('*') {
            return None;
        }
        let parsed = Url::parse(input).ok()?;
        let Origin::Tuple(scheme, host, port) = parsed.origin() else {
            return None;
        };
        if let Host::Domain(ref domain) = host
            && domain.contains('*')
        {
            return None;
        }
        let out = Self {
            scheme,
            host,
            port,
            has_subdomain_wildcard: false,
        };
        if out.serialize().len() > MAX_ORIGIN_PATTERN_BYTES {
            return None;
        }
        Some(out)
    }

    /// Constructs an exact-match entry from a tuple [`Origin`], returning `None`
    /// for opaque origins or origins whose serialization exceeds the wire limit.
    pub fn from_tuple_origin(origin: &Origin) -> Option<Self> {
        let Origin::Tuple(scheme, host, port) = origin else {
            return None;
        };
        let out = Self {
            scheme: scheme.clone(),
            host: host.clone(),
            port: *port,
            has_subdomain_wildcard: false,
        };
        if out.serialize().len() > MAX_ORIGIN_PATTERN_BYTES {
            return None;
        }
        Some(out)
    }

    /// Whether this pattern carries a `*.` subdomain wildcard.
    pub const fn has_subdomain_wildcard(&self) -> bool {
        self.has_subdomain_wildcard
    }

    /// Whether `origin` matches this exact origin or strict subdomain wildcard.
    /// Opaque origins never match.
    pub fn matches(&self, origin: &Origin) -> bool {
        let Origin::Tuple(scheme, host, port) = origin else {
            return false;
        };
        if scheme != &self.scheme || *port != self.port {
            return false;
        }
        if !self.has_subdomain_wildcard {
            return host == &self.host;
        }
        let (Host::Domain(pattern), Host::Domain(candidate)) = (&self.host, host) else {
            return false;
        };
        candidate.len() > pattern.len()
            && candidate
                .strip_suffix(pattern.as_str())
                .is_some_and(|prefix| prefix.ends_with('.'))
    }

    /// Canonical ASCII serialization (e.g. `"https://example.com"` or
    /// `"https://*.example.com:8443"`).
    pub fn serialize(&self) -> String {
        let default_port = default_port_for_scheme(&self.scheme);
        let host_str = match &self.host {
            Host::Domain(d) => d.clone(),
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => format!("[{ip}]"),
        };
        let prefix = if self.has_subdomain_wildcard {
            "*."
        } else {
            ""
        };
        if default_port == Some(self.port) {
            format!("{}://{prefix}{host_str}", self.scheme)
        } else {
            format!("{}://{prefix}{host_str}:{}", self.scheme, self.port)
        }
    }
}

fn is_valid_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Four-field allowlist matching Chromium's `ParsedPermissionsPolicyDeclaration`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Allowlist {
    /// `*`: matches every origin, including opaque origins.
    pub matches_all: bool,
    /// Container-policy `'src'` shorthand targeting an opaque origin
    /// (`data:` or sandboxed without `allow-same-origin`).
    pub matches_opaque_src: bool,
    /// `self` token bound to the declaring document's origin (works for both
    /// tuple and unique opaque origins).
    pub self_if_matches: Option<Origin>,
    /// Explicit origins (and, in HTTP headers only, subdomain wildcards).
    pub allowed_origins: Vec<OriginWithPossibleWildcards>,
}

impl Allowlist {
    /// Empty allowlist (`()` / `'none'`): denies every origin.
    pub fn none() -> Self {
        Self::default()
    }

    /// Wildcard allowlist (`*`): allows every origin including opaque origins.
    pub fn all() -> Self {
        Self {
            matches_all: true,
            ..Self::default()
        }
    }

    /// Allowlist matching only the declaring document's own origin (`self`).
    pub fn self_origin(origin: Origin) -> Self {
        Self {
            self_if_matches: Some(origin),
            ..Self::default()
        }
    }

    /// Container-policy allowlist matching an opaque `'src'` target.
    pub fn opaque_src() -> Self {
        Self {
            matches_opaque_src: true,
            ..Self::default()
        }
    }

    /// Inserts `pattern` if not already present and within [`MAX_ALLOWLIST_ORIGINS`].
    pub fn push_origin(&mut self, pattern: OriginWithPossibleWildcards) {
        if self.matches_all || self.allowed_origins.len() >= MAX_ALLOWLIST_ORIGINS {
            return;
        }
        if !self.allowed_origins.contains(&pattern) {
            self.allowed_origins.push(pattern);
        }
    }

    /// Whether `origin` is matched by this allowlist.
    pub fn matches(&self, origin: &Origin) -> bool {
        if self.matches_all {
            return true;
        }
        if self.self_if_matches.as_ref().is_some_and(|s| s == origin) {
            return true;
        }
        if matches!(origin, Origin::Opaque(_)) {
            return self.matches_opaque_src;
        }
        self.allowed_origins.iter().any(|p| p.matches(origin))
    }

    /// Serializes the allowlist entries for `PermissionsPolicy.getAllowlistForFeature()`.
    pub fn serialize_origins(&self) -> Vec<String> {
        if self.matches_all {
            return vec!["*".to_owned()];
        }
        let mut out = Vec::new();
        if let Some(self_origin) = &self.self_if_matches
            && self_origin.is_tuple()
        {
            out.push(self_origin.ascii_serialization());
        }
        for pattern in &self.allowed_origins {
            let s = pattern.serialize();
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out.sort();
        out
    }
}

/// One feature's parsed allowlist declaration in a header or container policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDeclaration {
    pub feature: PermissionsPolicyFeature,
    pub allowlist: Allowlist,
}

impl ParsedDeclaration {
    pub fn matches(&self, origin: &Origin) -> bool {
        self.allowlist.matches(origin)
    }
}

/// Parses all `Permissions-Policy` response headers in `headers` for a document
/// at `document_origin` (W3C Permissions Policy §6.3, Chromium's
/// `PermissionsPolicyParser::ParseHeader`).
pub fn parse_header(
    headers: &[(String, String)],
    document_origin: &Origin,
) -> Vec<ParsedDeclaration> {
    let values = headers.iter().filter_map(|(name, value)| {
        if name.eq_ignore_ascii_case("permissions-policy") {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        } else {
            None
        }
    });
    let combined = structured_headers::join_header_values(values);
    if combined.is_empty() {
        return Vec::new();
    }
    parse_header_value(&combined, document_origin)
}

/// Parses one combined `Permissions-Policy` header string for `document_origin`.
pub fn parse_header_value(value: &str, document_origin: &Origin) -> Vec<ParsedDeclaration> {
    let Some(dict) = structured_headers::parse_dictionary(value) else {
        return Vec::new();
    };
    let mut declarations: Vec<ParsedDeclaration> = Vec::new();
    for (key, member) in dict {
        let Some(feature) = PermissionsPolicyFeature::from_name(&key) else {
            continue;
        };
        let allowlist = match member {
            Member::Item(item) if item.item.as_token() == Some("*") => Allowlist::all(),
            Member::Item(item) => parse_header_allowlist_items(&[item], document_origin),
            Member::InnerList { items, .. } => {
                parse_header_allowlist_items(&items, document_origin)
            }
        };
        if let Some(existing) = declarations.iter_mut().find(|d| d.feature == feature) {
            existing.allowlist = allowlist;
        } else if declarations.len() < MAX_POLICY_DECLARATIONS {
            declarations.push(ParsedDeclaration { feature, allowlist });
        }
    }
    declarations
}

fn parse_header_allowlist_items(
    items: &[structured_headers::ParameterizedItem],
    document_origin: &Origin,
) -> Allowlist {
    let mut list = Allowlist::none();
    for entry in items {
        if entry.item.as_token() == Some("self") {
            list.self_if_matches = Some(document_origin.clone());
        } else if let Some(raw) = entry.item.as_string()
            && let Some(pattern) = OriginWithPossibleWildcards::parse(raw, true)
        {
            list.push_origin(pattern);
        }
    }
    list
}

/// Parses an `<iframe allow="...">` attribute value into a container policy
/// (W3C Permissions Policy §6.4, Chromium's `PermissionsPolicyParser::ParseAttribute`).
///
/// `parent_origin` is the embedding document's origin (`'self'`).
/// `container_origin` is the iframe's target origin (`'src'`, resolved from
/// `src`/`srcdoc`/`sandbox`; `None` or opaque means `'src'` sets
/// `matches_opaque_src`).
pub fn parse_allow_attribute(
    allow: &str,
    parent_origin: &Origin,
    container_origin: Option<&Origin>,
) -> Vec<ParsedDeclaration> {
    let mut declarations: Vec<ParsedDeclaration> = Vec::new();
    for item in allow.split(';') {
        let mut tokens = item.split_ascii_whitespace();
        let Some(feature_token) = tokens.next() else {
            continue;
        };
        let Some(feature) = PermissionsPolicyFeature::from_ascii_case_insensitive(feature_token)
        else {
            continue;
        };
        // First occurrence of a feature in `allow` wins (W3C §6.4).
        if declarations.iter().any(|d| d.feature == feature) {
            continue;
        }
        let target_tokens: Vec<&str> = tokens.collect();
        let allowlist = if target_tokens.is_empty() {
            allowlist_for_src(container_origin)
        } else if target_tokens.len() == 1
            && target_tokens
                .first()
                .is_some_and(|t| t.eq_ignore_ascii_case("'none'"))
        {
            Allowlist::none()
        } else {
            let mut list = Allowlist::none();
            for token in target_tokens {
                if token == "*" {
                    list = Allowlist::all();
                    break;
                }
                if token.eq_ignore_ascii_case("'none'") {
                    continue;
                }
                if token.eq_ignore_ascii_case("'self'") {
                    if let Some(p) = OriginWithPossibleWildcards::from_tuple_origin(parent_origin) {
                        list.push_origin(p);
                    } else {
                        list.self_if_matches = Some(parent_origin.clone());
                    }
                    continue;
                }
                if token.eq_ignore_ascii_case("'src'") {
                    match container_origin {
                        Some(origin) if origin.is_tuple() => {
                            if let Some(p) = OriginWithPossibleWildcards::from_tuple_origin(origin)
                            {
                                list.push_origin(p);
                            }
                        }
                        _ => list.matches_opaque_src = true,
                    }
                    continue;
                }
                // Wildcards are forbidden in `<iframe allow>` (W3C §6.4).
                if let Some(p) = OriginWithPossibleWildcards::parse(token, false) {
                    list.push_origin(p);
                }
            }
            list
        };
        if declarations.len() < MAX_POLICY_DECLARATIONS {
            declarations.push(ParsedDeclaration { feature, allowlist });
        }
    }
    declarations
}

fn allowlist_for_src(container_origin: Option<&Origin>) -> Allowlist {
    match container_origin {
        Some(origin) if origin.is_tuple() => {
            let mut list = Allowlist::none();
            if let Some(p) = OriginWithPossibleWildcards::from_tuple_origin(origin) {
                list.push_origin(p);
            }
            list
        }
        _ => Allowlist::opaque_src(),
    }
}

/// A document's evaluated Permissions Policy (W3C Permissions Policy §7,
/// Chromium's `network::PermissionsPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionsPolicy {
    origin: Origin,
    inherited_bits: u64,
    header_policy: Vec<ParsedDeclaration>,
}

impl PermissionsPolicy {
    /// Default top-level policy for an opaque origin with no header restrictions.
    pub fn default_for_opaque() -> Self {
        Self::create_from_parent(None, &[], Vec::new(), Origin::new_opaque())
    }

    /// Computes a document's authoritative [`PermissionsPolicy`] from its
    /// optional parent's policy, its container's `<iframe allow>` policy, its
    /// own HTTP `Permissions-Policy` header declarations, and its committed
    /// `origin` (W3C §7.3, Chromium's `PermissionsPolicy::CreateFromParentPolicy`).
    pub fn create_from_parent(
        parent: Option<&Self>,
        container_policy: &[ParsedDeclaration],
        header_policy: Vec<ParsedDeclaration>,
        origin: Origin,
    ) -> Self {
        let mut inherited_bits: u64 = 0;
        for &feature in PermissionsPolicyFeature::ALL {
            if inherited_value_for_feature(parent, feature, container_policy, &origin) {
                inherited_bits |= feature.bit();
            }
        }
        Self {
            origin,
            inherited_bits,
            header_policy,
        }
    }

    /// Reconstructs a document's [`PermissionsPolicy`] from wire components
    /// (`inherited_bits` + document's own `header_policy`) on the renderer side.
    pub fn from_parts(
        origin: Origin,
        inherited_bits: u64,
        header_policy: Vec<ParsedDeclaration>,
    ) -> Self {
        Self {
            origin,
            inherited_bits: inherited_bits & PermissionsPolicyFeature::ALL_BITS,
            header_policy,
        }
    }

    /// Evaluates the container policy view exposed by `HTMLIFrameElement.permissionsPolicy`
    /// for a target `origin` inside `parent` (empty header policy).
    pub fn for_iframe(
        parent: &Self,
        container_policy: &[ParsedDeclaration],
        container_origin: Origin,
    ) -> Self {
        Self::create_from_parent(Some(parent), container_policy, Vec::new(), container_origin)
    }

    /// This policy's own origin.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// Bitmask of features enabled by this document's inherited policy.
    pub const fn inherited_bits(&self) -> u64 {
        self.inherited_bits
    }

    /// This document's own parsed HTTP `Permissions-Policy` header declarations.
    pub fn header_policy(&self) -> &[ParsedDeclaration] {
        &self.header_policy
    }

    /// Whether `feature` is enabled in this document's inherited policy.
    pub const fn inherited_enabled(&self, feature: PermissionsPolicyFeature) -> bool {
        (self.inherited_bits & feature.bit()) != 0
    }

    /// Looks up this document's explicit HTTP header declaration for `feature`.
    pub fn header_declaration(
        &self,
        feature: PermissionsPolicyFeature,
    ) -> Option<&ParsedDeclaration> {
        self.header_policy.iter().find(|d| d.feature == feature)
    }

    /// Whether `feature` is enabled for this document's own origin.
    pub fn is_feature_enabled(&self, feature: PermissionsPolicyFeature) -> bool {
        self.is_feature_enabled_for_origin(feature, &self.origin)
    }

    /// Whether `feature` is enabled for `target_origin` under this policy
    /// (W3C Permissions Policy §9.1 `allowsFeature(feature, origin)`).
    pub fn is_feature_enabled_for_origin(
        &self,
        feature: PermissionsPolicyFeature,
        target_origin: &Origin,
    ) -> bool {
        if !self.inherited_enabled(feature) {
            return false;
        }
        if let Some(decl) = self.header_declaration(feature) {
            return decl.matches(target_origin);
        }
        match feature.default_allowlist() {
            DefaultAllowlist::All => true,
            DefaultAllowlist::SelfOnly => *target_origin == self.origin,
        }
    }

    /// Evaluates `HTMLIFrameElement.permissionsPolicy.allowsFeature(feature, target_origin)`
    /// against `parent` and `container_policy` for an arbitrary `target_origin`
    /// (defaulting to the iframe's container origin when omitted by JS).
    pub fn iframe_allows_feature_for_origin(
        parent: &Self,
        container_policy: &[ParsedDeclaration],
        feature: PermissionsPolicyFeature,
        target_origin: &Origin,
    ) -> bool {
        inherited_value_for_feature(Some(parent), feature, container_policy, target_origin)
    }

    /// Serialized allowlist for `PermissionsPolicy.getAllowlistForFeature(feature)`.
    pub fn allowed_origins_for_feature(&self, feature: PermissionsPolicyFeature) -> Vec<String> {
        if !self.inherited_enabled(feature) {
            return Vec::new();
        }
        if let Some(decl) = self.header_declaration(feature) {
            return decl.allowlist.serialize_origins();
        }
        match feature.default_allowlist() {
            DefaultAllowlist::All => vec!["*".to_owned()],
            DefaultAllowlist::SelfOnly => {
                if self.origin.is_tuple() {
                    vec![self.origin.ascii_serialization()]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Features enabled for this policy's own origin (`allowedFeatures()`).
    pub fn allowed_features(&self) -> Vec<&'static str> {
        PermissionsPolicyFeature::ALL
            .iter()
            .copied()
            .filter(|&f| self.is_feature_enabled(f))
            .map(PermissionsPolicyFeature::name)
            .collect()
    }
}

/// Exact W3C Permissions Policy §7.3 / Chromium `InheritedValueForFeature`.
fn inherited_value_for_feature(
    parent: Option<&PermissionsPolicy>,
    feature: PermissionsPolicyFeature,
    container_policy: &[ParsedDeclaration],
    origin: &Origin,
) -> bool {
    let Some(parent) = parent else {
        return true;
    };
    if !parent.inherited_enabled(feature) {
        return false;
    }
    if let Some(parent_header_decl) = parent.header_declaration(feature)
        && !parent_header_decl.matches(origin)
    {
        return false;
    }
    if let Some(container_decl) = container_policy.iter().find(|d| d.feature == feature) {
        return container_decl.matches(origin);
    }
    match feature.default_allowlist() {
        DefaultAllowlist::All => true,
        DefaultAllowlist::SelfOnly => *origin == parent.origin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(s: &str) -> Origin {
        Url::parse(s).unwrap().origin()
    }

    #[test]
    fn wildcard_origin_parsing_and_matching() {
        let p = OriginWithPossibleWildcards::parse("https://*.example.com", true).unwrap();
        assert!(p.has_subdomain_wildcard());
        assert_eq!(p.serialize(), "https://*.example.com");
        assert!(p.matches(&origin("https://sub.example.com")));
        assert!(p.matches(&origin("https://a.b.example.com")));
        // Strict subdomain: bare host and different suffix/scheme/port do not match.
        assert!(!p.matches(&origin("https://example.com")));
        assert!(!p.matches(&origin("https://notexample.com")));
        assert!(!p.matches(&origin("http://sub.example.com")));
        assert!(!p.matches(&origin("https://sub.example.com:8443")));
        assert!(!p.matches(&Origin::new_opaque()));

        let with_port =
            OriginWithPossibleWildcards::parse("https://*.web-platform.test:8443", true).unwrap();
        assert_eq!(with_port.serialize(), "https://*.web-platform.test:8443");
        assert!(with_port.matches(&origin("https://www.web-platform.test:8443")));
        assert!(!with_port.matches(&origin("https://www.web-platform.test")));

        // Wildcard forbidden in `<iframe allow>`.
        assert_eq!(
            OriginWithPossibleWildcards::parse("https://*.example.com", false),
            None
        );

        // Malformed wildcards rejected even in headers.
        for bad in [
            "*://example.com",
            "https://*.*.example.com",
            "https://example.*.com",
            "https://*",
            "https://*.",
            "https://*.127.0.0.1",
            "https://*.[::1]",
            "https://*.user@example.com",
            "https://user@*.example.com",
            "https://*.example.com/path",
            "https://*.example.com/?q=1",
            "https://*.example.com/#frag",
            "data:text/html,hi",
            "null",
        ] {
            assert_eq!(
                OriginWithPossibleWildcards::parse(bad, true),
                None,
                "expected rejection for {bad:?}"
            );
        }

        // Exact IPv4 / IPv6 and trailing-slash wildcard serialize canonically.
        let ipv6 = OriginWithPossibleWildcards::parse("http://[::1]:8080", false).unwrap();
        assert_eq!(ipv6.serialize(), "http://[::1]:8080");
        assert!(ipv6.matches(&origin("http://[::1]:8080")));
        assert!(!ipv6.matches(&origin("http://[::1]:8081")));
        let trailing = OriginWithPossibleWildcards::parse("https://*.example.com/", true).unwrap();
        assert_eq!(trailing.serialize(), "https://*.example.com");
    }

    #[test]
    fn header_parsing_handles_all_forms_and_multiple_headers() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        let headers = vec![
            (
                "Permissions-Policy".to_owned(),
                r#"geolocation=(self "https://*.example.com"), unknown-feature=*"#.to_owned(),
            ),
            (
                "permissions-policy".to_owned(),
                "sync-xhr=(), screen-wake-lock=*, cross-origin-isolated=self".to_owned(),
            ),
        ];
        let parsed = parse_header(&headers, &a);
        let policy = PermissionsPolicy::create_from_parent(None, &[], parsed, a.clone());

        assert!(policy.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(policy.is_feature_enabled_for_origin(
            PermissionsPolicyFeature::Geolocation,
            &origin("https://sub.example.com")
        ));
        assert!(!policy.is_feature_enabled_for_origin(PermissionsPolicyFeature::Geolocation, &b));

        assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));
        assert!(policy.is_feature_enabled(PermissionsPolicyFeature::ScreenWakeLock));
        assert!(policy.is_feature_enabled_for_origin(PermissionsPolicyFeature::ScreenWakeLock, &b));
        assert!(policy.is_feature_enabled(PermissionsPolicyFeature::CrossOriginIsolated));
        assert!(
            !policy
                .is_feature_enabled_for_origin(PermissionsPolicyFeature::CrossOriginIsolated, &b)
        );
        assert_eq!(
            policy.allowed_origins_for_feature(PermissionsPolicyFeature::Geolocation),
            vec![
                "https://*.example.com".to_owned(),
                "https://a.test".to_owned(),
            ]
        );
        assert_eq!(
            policy.allowed_origins_for_feature(PermissionsPolicyFeature::SyncXhr),
            Vec::<String>::new()
        );
        assert_eq!(
            policy.allowed_origins_for_feature(PermissionsPolicyFeature::ScreenWakeLock),
            vec!["*".to_owned()]
        );
    }

    #[test]
    fn default_delegation_and_allow_attribute_inheritance() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        let top = PermissionsPolicy::create_from_parent(None, &[], Vec::new(), a.clone());

        // Cross-origin without `allow`: `SelfOnly` denied, `All` (`sync-xhr`) allowed.
        let child_no_allow =
            PermissionsPolicy::create_from_parent(Some(&top), &[], Vec::new(), b.clone());
        assert!(!child_no_allow.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(!child_no_allow.is_feature_enabled(PermissionsPolicyFeature::ScreenWakeLock));
        assert!(!child_no_allow.is_feature_enabled(PermissionsPolicyFeature::CrossOriginIsolated));
        assert!(child_no_allow.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));

        // Cross-origin with `allow="geolocation; sync-xhr 'none'"`: overrides defaults.
        let container = parse_allow_attribute("geolocation; sync-xhr 'none'", &a, Some(&b));
        let child_allow =
            PermissionsPolicy::create_from_parent(Some(&top), &container, Vec::new(), b.clone());
        assert!(child_allow.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(!child_allow.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));

        // Grandchild cannot re-enable a feature disabled in its parent's inherited policy.
        let grand_container = parse_allow_attribute("sync-xhr *", &b, Some(&a));
        let grandchild = PermissionsPolicy::create_from_parent(
            Some(&child_allow),
            &grand_container,
            Vec::new(),
            a,
        );
        assert!(!grandchild.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));
    }

    #[test]
    fn explicit_header_declining_self_still_delegates_to_listed_cross_origin() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        let header = parse_header_value(r#"geolocation=("https://b.test")"#, &a);
        let parent = PermissionsPolicy::create_from_parent(None, &[], header, a.clone());

        // Parent declined `self`, so parent itself cannot use geolocation.
        assert!(!parent.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::Geolocation, &b));

        // Cross-origin iframe at `b` without `allow` is still denied (`SelfOnly` default).
        let child_no_allow =
            PermissionsPolicy::create_from_parent(Some(&parent), &[], Vec::new(), b.clone());
        assert!(!child_no_allow.is_feature_enabled(PermissionsPolicyFeature::Geolocation));

        // Cross-origin iframe at `b` with `allow="geolocation https://b.test"` IS allowed.
        let container = parse_allow_attribute("geolocation https://b.test", &a, Some(&b));
        let child_allow =
            PermissionsPolicy::create_from_parent(Some(&parent), &container, Vec::new(), b);
        assert!(child_allow.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
    }

    #[test]
    fn explicit_self_header_blocks_cross_origin_and_sandbox_even_with_allow() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        let opaque = Origin::new_opaque();
        let header = parse_header_value("geolocation=self", &a);
        let parent = PermissionsPolicy::create_from_parent(None, &[], header, a.clone());

        let cross_allow = parse_allow_attribute("geolocation *", &a, Some(&b));
        let cross_child =
            PermissionsPolicy::create_from_parent(Some(&parent), &cross_allow, Vec::new(), b);
        assert!(!cross_child.is_feature_enabled(PermissionsPolicyFeature::Geolocation));

        let sandbox_allow = parse_allow_attribute("geolocation", &a, Some(&opaque));
        let sandbox_child = PermissionsPolicy::create_from_parent(
            Some(&parent),
            &sandbox_allow,
            Vec::new(),
            opaque,
        );
        assert!(!sandbox_child.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
    }

    #[test]
    fn sandbox_opaque_origin_with_allow_shorthand_and_self_header() {
        let a = origin("https://a.test");
        let child_opaque = Origin::new_opaque();
        let grandchild_opaque = Origin::new_opaque();
        let parent = PermissionsPolicy::create_from_parent(None, &[], Vec::new(), a.clone());

        // Parent has no header; sandboxed child with `allow="geolocation"` gets `matches_opaque_src`.
        let container = parse_allow_attribute("geolocation", &a, Some(&child_opaque));
        let child_header = parse_header_value("geolocation=(self)", &child_opaque);
        let child = PermissionsPolicy::create_from_parent(
            Some(&parent),
            &container,
            child_header,
            child_opaque.clone(),
        );
        assert!(child.is_feature_enabled(PermissionsPolicyFeature::Geolocation));

        // Nested sandboxed grandchild has a distinct opaque origin: child's `self` does not match it.
        let grand_container =
            parse_allow_attribute("geolocation", &child_opaque, Some(&grandchild_opaque));
        let grandchild = PermissionsPolicy::create_from_parent(
            Some(&child),
            &grand_container,
            Vec::new(),
            grandchild_opaque,
        );
        assert!(!grandchild.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
    }

    #[test]
    fn allow_attribute_first_occurrence_wins_and_rejects_wildcards() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");

        let dup = parse_allow_attribute("geolocation 'none'; geolocation *", &a, Some(&b));
        assert_eq!(dup.len(), 1);
        assert!(!dup[0].matches(&b));

        let wild = parse_allow_attribute("geolocation https://*.b.test", &a, Some(&b));
        assert_eq!(wild.len(), 1);
        assert!(!wild[0].matches(&origin("https://sub.b.test")));
        assert!(!wild[0].matches(&b));
    }

    #[test]
    fn header_single_string_star_in_inner_list_and_invalid_item() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        // Single string item without parentheses (W3C §6.3 step 3).
        let parsed = parse_header_value(
            r#"geolocation="https://b.test", sync-xhr=(*), screen-wake-lock=invalid"#,
            &a,
        );
        let policy = PermissionsPolicy::create_from_parent(None, &[], parsed, a.clone());
        assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(policy.is_feature_enabled_for_origin(PermissionsPolicyFeature::Geolocation, &b));
        // `*` inside an inner list is ignored -> empty allowlist.
        assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));
        // Unknown bare token fails closed -> empty allowlist.
        assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::ScreenWakeLock));
    }

    #[test]
    fn from_parts_for_iframe_and_allowed_queries() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        let c = origin("https://c.test");
        let header = parse_header_value(
            r#"geolocation=("https://z.test" "https://b.test" self "https://a.test")"#,
            &a,
        );
        let parent = PermissionsPolicy::create_from_parent(None, &[], header, a.clone());

        // `allowed_origins_for_feature` is sorted and deduplicated.
        assert_eq!(
            parent.allowed_origins_for_feature(PermissionsPolicyFeature::Geolocation),
            vec![
                "https://a.test".to_owned(),
                "https://b.test".to_owned(),
                "https://z.test".to_owned(),
            ]
        );
        assert_eq!(
            parent.allowed_origins_for_feature(PermissionsPolicyFeature::SyncXhr),
            vec!["*".to_owned()]
        );
        assert_eq!(
            parent.allowed_origins_for_feature(PermissionsPolicyFeature::ScreenWakeLock),
            vec!["https://a.test".to_owned()]
        );

        // `from_parts` masks out unknown high bits.
        let restored =
            PermissionsPolicy::from_parts(a.clone(), u64::MAX, parent.header_policy().to_vec());
        assert_eq!(
            restored.inherited_bits(),
            PermissionsPolicyFeature::ALL_BITS
        );
        assert_eq!(
            restored.allowed_features(),
            PermissionsPolicyFeature::ALL
                .iter()
                .map(|f| f.name())
                .collect::<Vec<_>>()
        );

        // `for_iframe` and `iframe_allows_feature_for_origin` reflect container policy + parent.
        let container =
            parse_allow_attribute("GEOLOCATION 'self' 'src'; sync-xhr 'none'", &a, Some(&b));
        let iframe_policy = PermissionsPolicy::for_iframe(&parent, &container, b.clone());
        assert!(iframe_policy.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(!iframe_policy.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));
        assert!(!iframe_policy.is_feature_enabled(PermissionsPolicyFeature::ScreenWakeLock));
        assert!(PermissionsPolicy::iframe_allows_feature_for_origin(
            &parent,
            &container,
            PermissionsPolicyFeature::Geolocation,
            &a,
        ));
        assert!(PermissionsPolicy::iframe_allows_feature_for_origin(
            &parent,
            &container,
            PermissionsPolicyFeature::Geolocation,
            &b,
        ));
        assert!(!PermissionsPolicy::iframe_allows_feature_for_origin(
            &parent,
            &container,
            PermissionsPolicyFeature::Geolocation,
            &c,
        ));

        // Opaque origin `self` never serializes `"null"` in `allowed_origins_for_feature`.
        let opaque = Origin::new_opaque();
        let opaque_policy = PermissionsPolicy::create_from_parent(
            None,
            &[],
            parse_header_value("geolocation=self", &opaque),
            opaque,
        );
        assert!(opaque_policy.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(
            opaque_policy
                .allowed_origins_for_feature(PermissionsPolicyFeature::Geolocation)
                .is_empty()
        );
        assert!(
            opaque_policy
                .allowed_origins_for_feature(PermissionsPolicyFeature::ScreenWakeLock)
                .is_empty()
        );
    }

    #[test]
    fn ch_ua_features_defaults_and_delegation() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        let parent = PermissionsPolicy::create_from_parent(
            None,
            &[],
            parse_header_value("ch-ua-platform-version=*, ch-ua=()", &a),
            a.clone(),
        );
        // Low-entropy `ch-ua-mobile` defaults to `*`; `ch-ua` was disabled by header.
        assert!(!parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUa, &a));
        assert!(!parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUa, &b));
        assert!(parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUaMobile, &b));
        assert!(parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUaPlatform, &b));
        // High-entropy `ch-ua-arch` defaults to `self`; `ch-ua-platform-version` was delegated to `*`.
        assert!(parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUaArch, &a));
        assert!(!parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUaArch, &b));
        assert!(
            parent.is_feature_enabled_for_origin(PermissionsPolicyFeature::ChUaPlatformVersion, &b)
        );
        // Round-trip `from_u8`, `from_name`, `from_ascii_case_insensitive`, and `ALL_BITS`.
        let mut bits = 0_u64;
        for &feature in PermissionsPolicyFeature::ALL {
            assert_eq!(
                PermissionsPolicyFeature::from_u8(feature as u8),
                Some(feature)
            );
            assert_eq!(
                PermissionsPolicyFeature::from_name(feature.name()),
                Some(feature)
            );
            assert_eq!(
                PermissionsPolicyFeature::from_ascii_case_insensitive(
                    &feature.name().to_ascii_uppercase()
                ),
                Some(feature)
            );
            bits |= feature.bit();
        }
        assert_eq!(bits, PermissionsPolicyFeature::ALL_BITS);
    }

    /// A frame of another origin plays for what the user did around it, or
    /// uses the clipboard, only if its iframe says so.
    #[test]
    fn some_go_to_another_origin_only_when_delegated() {
        let (a, b) = (origin("https://a.test"), origin("https://b.test"));
        let root = PermissionsPolicy::create_from_parent(None, &[], Vec::new(), a.clone());
        for feature in [
            PermissionsPolicyFeature::Autoplay,
            PermissionsPolicyFeature::ClipboardRead,
            PermissionsPolicyFeature::ClipboardWrite,
        ] {
            let child = |container: &[ParsedDeclaration], origin: &Origin| {
                PermissionsPolicy::create_from_parent(
                    Some(&root),
                    container,
                    Vec::new(),
                    origin.clone(),
                )
                .is_feature_enabled(feature)
            };
            assert!(child(&[], &a) && !child(&[], &b));
            let allow = parse_allow_attribute(feature.name(), &a, Some(&b));
            assert!(child(&allow, &b));
        }
    }

    #[test]
    fn fullscreen_feature_default_self_and_delegation() {
        let a = origin("https://a.test");
        let b = origin("https://b.test");
        assert_eq!(
            PermissionsPolicyFeature::from_name("fullscreen"),
            Some(PermissionsPolicyFeature::Fullscreen)
        );
        assert_eq!(
            PermissionsPolicyFeature::from_ascii_case_insensitive("FULLSCREEN"),
            Some(PermissionsPolicyFeature::Fullscreen)
        );
        assert_eq!(
            PermissionsPolicyFeature::Fullscreen.default_allowlist(),
            DefaultAllowlist::SelfOnly
        );
        // Default `self`: top-level `a.test` allowed, cross-origin `b.test` denied without delegation.
        let root = PermissionsPolicy::create_from_parent(None, &[], Vec::new(), a.clone());
        assert!(root.is_feature_enabled(PermissionsPolicyFeature::Fullscreen));
        let child_denied =
            PermissionsPolicy::create_from_parent(Some(&root), &[], Vec::new(), b.clone());
        assert!(!child_denied.is_feature_enabled(PermissionsPolicyFeature::Fullscreen));
        // Container policy `fullscreen *` (e.g. `<iframe allowfullscreen>`) delegates to `b.test`.
        let delegated = vec![ParsedDeclaration {
            feature: PermissionsPolicyFeature::Fullscreen,
            allowlist: Allowlist::all(),
        }];
        let child_allowed =
            PermissionsPolicy::create_from_parent(Some(&root), &delegated, Vec::new(), b.clone());
        assert!(child_allowed.is_feature_enabled(PermissionsPolicyFeature::Fullscreen));
        // Parent header `fullscreen=()` blocks delegation even with container policy.
        let blocked_root = PermissionsPolicy::create_from_parent(
            None,
            &[],
            parse_header_value("fullscreen=()", &a),
            a,
        );
        assert!(!blocked_root.is_feature_enabled(PermissionsPolicyFeature::Fullscreen));
        let child_blocked =
            PermissionsPolicy::create_from_parent(Some(&blocked_root), &delegated, Vec::new(), b);
        assert!(!child_blocked.is_feature_enabled(PermissionsPolicyFeature::Fullscreen));
    }
}
