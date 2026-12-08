//! W3C Referrer Policy token enum shared across network, IPC, style, and DOM
//! crates (Chromium's `network::mojom::ReferrerPolicy`).

use serde::{Deserialize, Serialize};

/// A request's or policy container's referrer policy (W3C Referrer Policy,
/// Chromium's `network::mojom::ReferrerPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum ReferrerPolicy {
    /// Empty string (`""`): unspecified; inherits the environment policy or
    /// falls back to [`Self::StrictOriginWhenCrossOrigin`].
    #[default]
    Default = 0,
    NoReferrer = 1,
    NoReferrerWhenDowngrade = 2,
    SameOrigin = 3,
    Origin = 4,
    StrictOrigin = 5,
    OriginWhenCrossOrigin = 6,
    StrictOriginWhenCrossOrigin = 7,
    UnsafeUrl = 8,
}

impl ReferrerPolicy {
    /// All canonical referrer-policy attribute keywords in WebIDL enum order,
    /// starting with the empty default.
    pub const KEYWORDS: &'static [&'static str] = &[
        "",
        "no-referrer",
        "no-referrer-when-downgrade",
        "same-origin",
        "origin",
        "strict-origin",
        "origin-when-cross-origin",
        "strict-origin-when-cross-origin",
        "unsafe-url",
    ];

    /// Parses one non-empty referrer-policy token, ASCII case-insensitively
    /// (W3C Referrer Policy §8.1 header parsing and HTML attribute parsing).
    pub fn parse_token(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("no-referrer") {
            Some(Self::NoReferrer)
        } else if token.eq_ignore_ascii_case("no-referrer-when-downgrade") {
            Some(Self::NoReferrerWhenDowngrade)
        } else if token.eq_ignore_ascii_case("same-origin") {
            Some(Self::SameOrigin)
        } else if token.eq_ignore_ascii_case("origin") {
            Some(Self::Origin)
        } else if token.eq_ignore_ascii_case("strict-origin") {
            Some(Self::StrictOrigin)
        } else if token.eq_ignore_ascii_case("origin-when-cross-origin") {
            Some(Self::OriginWhenCrossOrigin)
        } else if token.eq_ignore_ascii_case("strict-origin-when-cross-origin") {
            Some(Self::StrictOriginWhenCrossOrigin)
        } else if token.eq_ignore_ascii_case("unsafe-url") {
            Some(Self::UnsafeUrl)
        } else {
            None
        }
    }

    /// Parses a case-sensitive WebIDL `ReferrerPolicy` enum string, including
    /// `""` (`Self::Default`).
    pub fn parse_exact(token: &str) -> Option<Self> {
        match token {
            "" => Some(Self::Default),
            "no-referrer" => Some(Self::NoReferrer),
            "no-referrer-when-downgrade" => Some(Self::NoReferrerWhenDowngrade),
            "same-origin" => Some(Self::SameOrigin),
            "origin" => Some(Self::Origin),
            "strict-origin" => Some(Self::StrictOrigin),
            "origin-when-cross-origin" => Some(Self::OriginWhenCrossOrigin),
            "strict-origin-when-cross-origin" => Some(Self::StrictOriginWhenCrossOrigin),
            "unsafe-url" => Some(Self::UnsafeUrl),
            _ => None,
        }
    }

    /// Parses a `Referrer-Policy` HTTP response header list (W3C Referrer
    /// Policy §8.1): splits every `Referrer-Policy` field value on `,`, trims
    /// HTTP whitespace, ignores empty or unrecognized tokens, and returns the
    /// **last** valid policy (`None` if no valid token is present).
    pub fn parse_header(headers: &[(String, String)]) -> Option<Self> {
        let mut parsed = None;
        for (name, value) in headers {
            if !name.eq_ignore_ascii_case("referrer-policy") {
                continue;
            }
            for part in value.split(',') {
                let token = part.trim_matches(|ch: char| matches!(ch, '\t' | '\n' | '\r' | ' '));
                if let Some(policy) = Self::parse_token(token) {
                    parsed = Some(policy);
                }
            }
        }
        parsed
    }

    /// Parses a `<meta name="referrer" content="...">` value (HTML §4.2.5.1),
    /// trimming leading and trailing ASCII whitespace and mapping legacy
    /// keywords (`never`, `always`, `default`, `origin-when-crossorigin`).
    pub fn parse_meta_token(value: &str) -> Option<Self> {
        let trimmed = value.trim_matches(|ch: char| ch.is_ascii_whitespace());
        if let Some(policy) = Self::parse_token(trimmed) {
            return Some(policy);
        }
        if trimmed.eq_ignore_ascii_case("never") {
            Some(Self::NoReferrer)
        } else if trimmed.eq_ignore_ascii_case("always") {
            Some(Self::UnsafeUrl)
        } else if trimmed.eq_ignore_ascii_case("default") {
            Some(Self::StrictOriginWhenCrossOrigin)
        } else if trimmed.eq_ignore_ascii_case("origin-when-crossorigin") {
            Some(Self::OriginWhenCrossOrigin)
        } else {
            None
        }
    }

    /// Canonical lowercase serialization (`""` for [`Self::Default`]).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::NoReferrer => "no-referrer",
            Self::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Self::SameOrigin => "same-origin",
            Self::Origin => "origin",
            Self::StrictOrigin => "strict-origin",
            Self::OriginWhenCrossOrigin => "origin-when-cross-origin",
            Self::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            Self::UnsafeUrl => "unsafe-url",
        }
    }

    /// Resolves [`Self::Default`] to the W3C default referrer policy
    /// (`strict-origin-when-cross-origin`).
    pub const fn effective(self) -> Self {
        match self {
            Self::Default => Self::StrictOriginWhenCrossOrigin,
            other => other,
        }
    }

    /// Returns `self` unless it is [`Self::Default`], in which case `fallback`
    /// is returned.
    pub const fn or_fallback(self, fallback: Self) -> Self {
        match self {
            Self::Default => fallback,
            other => other,
        }
    }
}
