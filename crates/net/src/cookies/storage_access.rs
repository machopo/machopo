//! Storage Access policy abstraction and Storage Access HTTP Headers
//! (`Sec-Fetch-Storage-Access`, `Activate-Storage-Access`; W3C Storage Access
//! Headers, Chromium's `services/network/cookie_settings.cc` and
//! `services/network/storage_access_headers/`).

use site::Site;
use site::structured_headers::{Item, Member, ParameterizedItem, join_header_values, parse_list};
use url::{Origin, Url};

/// Read-only lookup for persisted Storage Access grants
/// (`ContentSettingsType::STORAGE_ACCESS`), injected by `browser` into
/// [`crate::NetworkContextParams::storage_access_policy`].
pub trait StorageAccessPolicy: Send + Sync {
    /// Returns whether `embedded_site` currently has an unexpired Allow grant
    /// under `top_frame_site`. Both sites must be non-opaque.
    fn is_storage_access_allowed(&self, embedded_site: &Site, top_frame_site: &Site) -> bool;
}

/// Per-hop Storage Access status for a third-party request under a non-opaque
/// top-level site (Chromium's `net::cookie_util::StorageAccessStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageAccessStatus {
    /// No unexpired grant exists for `(hop_site, top_frame_site)`.
    None,
    /// An unexpired grant exists, but this request does not carry an active
    /// per-document grant for `hop_site` (and is not a retry).
    Inactive,
    /// An unexpired grant exists and this request is actively using it (either
    /// from an eligible same-site document/worker or a single `retry` hop).
    Active,
}

impl StorageAccessStatus {
    /// Header value for `Sec-Fetch-Storage-Access`.
    #[must_use]
    pub(crate) const fn header_value(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Inactive => "inactive",
            Self::Active => "active",
        }
    }

    /// Whether unpartitioned third-party cookies (`SameSite=None; Secure`) are
    /// unlocked on this hop.
    #[must_use]
    pub(crate) const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Parsed `allowed-origin` parameter of `Activate-Storage-Access: retry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AllowedOrigin {
    /// `allowed-origin=*`: matches any initiator.
    Any,
    /// `allowed-origin="<serialized-origin>"`: matches only that exact tuple
    /// origin.
    Origin(Origin),
    /// Parameter omitted: matches only when the initiator is same-origin with
    /// the request target URL.
    SameOriginOnly,
}

impl AllowedOrigin {
    /// Whether `initiator` (serialized origin, or `"null"` / `None`) is allowed
    /// to trigger an `Activate-Storage-Access: retry` against `target`.
    #[must_use]
    pub(crate) fn matches(&self, initiator: Option<&str>, target: &Url) -> bool {
        match self {
            Self::Any => true,
            Self::Origin(allowed) => parse_tuple_origin(initiator)
                .is_some_and(|initiator_origin| initiator_origin == *allowed),
            Self::SameOriginOnly => parse_tuple_origin(initiator).is_some_and(|initiator_origin| {
                let target_origin = target.origin();
                target_origin.is_tuple() && initiator_origin == target_origin
            }),
        }
    }
}

/// Parsed `Activate-Storage-Access` response header action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ActivateStorageAccess {
    /// `Activate-Storage-Access: load`: activate per-document storage access
    /// when committing this third-party iframe response.
    Load,
    /// `Activate-Storage-Access: retry[; allowed-origin=...]`: retry this hop
    /// once with `Sec-Fetch-Storage-Access: active` and unpartitioned cookies.
    Retry { allowed_origin: AllowedOrigin },
}

/// Parses `Activate-Storage-Access` response headers as an RFC 8941 Structured
/// Field Item using [`site::structured_headers`].
///
/// Fails closed (returns `None`) if missing, duplicated, or syntactically
/// invalid.
#[must_use]
pub(crate) fn parse_activate_storage_access(
    headers: &[(String, String)],
) -> Option<ActivateStorageAccess> {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("activate-storage-access"))
        .map(|(_, value)| value.as_str())
        .collect();
    if values.is_empty() {
        return None;
    }
    let combined = join_header_values(values);
    let trimmed = combined.trim_matches(|c| matches!(c, ' ' | '\t'));
    let members = parse_list(trimmed)?;
    if members.len() != 1 {
        return None;
    }
    let Member::Item(ParameterizedItem {
        item: Item::Token(token),
        params,
    }) = members.into_iter().next()?
    else {
        return None;
    };
    match token.as_str() {
        "load" => Some(ActivateStorageAccess::Load),
        "retry" => {
            let allowed_origin = match params
                .iter()
                .find(|(key, _)| key == "allowed-origin")
                .map(|(_, val)| val)
            {
                None => AllowedOrigin::SameOriginOnly,
                Some(val) => parse_allowed_origin_param(val)?,
            };
            Some(ActivateStorageAccess::Retry { allowed_origin })
        }
        _ => None,
    }
}

fn parse_allowed_origin_param(value: &Item) -> Option<AllowedOrigin> {
    match value {
        Item::Token(token) if token == "*" => Some(AllowedOrigin::Any),
        Item::String(s) => {
            let url = Url::parse(s).ok()?;
            let origin = url.origin();
            if !origin.is_tuple() || origin.ascii_serialization() != *s {
                return None;
            }
            Some(AllowedOrigin::Origin(origin))
        }
        _ => None,
    }
}

fn parse_tuple_origin(serialized: Option<&str>) -> Option<Origin> {
    let s = serialized?;
    let url = Url::parse(s).ok()?;
    let origin = url.origin();
    origin.is_tuple().then_some(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(v: &str) -> Vec<(String, String)> {
        vec![("activate-storage-access".to_owned(), v.to_owned())]
    }

    #[test]
    fn parses_load_and_retry_items() {
        assert_eq!(
            parse_activate_storage_access(&hdr("load")),
            Some(ActivateStorageAccess::Load)
        );
        assert_eq!(
            parse_activate_storage_access(&hdr("  load; unknown=?1  ")),
            Some(ActivateStorageAccess::Load)
        );
        assert_eq!(
            parse_activate_storage_access(&hdr("retry")),
            Some(ActivateStorageAccess::Retry {
                allowed_origin: AllowedOrigin::SameOriginOnly,
            })
        );
        assert_eq!(
            parse_activate_storage_access(&hdr("retry; allowed-origin=*")),
            Some(ActivateStorageAccess::Retry {
                allowed_origin: AllowedOrigin::Any,
            })
        );
        assert_eq!(
            parse_activate_storage_access(&hdr(
                r#"retry; allowed-origin="https://a.example:8443""#
            )),
            Some(ActivateStorageAccess::Retry {
                allowed_origin: AllowedOrigin::Origin(
                    Url::parse("https://a.example:8443").unwrap().origin()
                ),
            })
        );
        // RFC 8941 duplicate parameter last-wins.
        assert_eq!(
            parse_activate_storage_access(&hdr(r#"retry; allowed-origin="bad"; allowed-origin=*"#)),
            Some(ActivateStorageAccess::Retry {
                allowed_origin: AllowedOrigin::Any,
            })
        );
    }

    #[test]
    fn rejects_invalid_or_duplicate_headers() {
        assert_eq!(parse_activate_storage_access(&[]), None);
        for bad in [
            "",
            "   ",
            "other",
            "LOAD",
            "\"load\"",
            "(load)",
            "retry; allowed-origin=\"https://a.example/path\"",
            "retry; allowed-origin=\"https://a.example:443\"",
            "retry; allowed-origin=\"null\"",
            "retry; allowed-origin=https://a.example",
            "retry; allowed-origin",
            "retry; allowed-origin=\"unterminated",
            "load, retry",
        ] {
            assert_eq!(parse_activate_storage_access(&hdr(bad)), None, "{bad:?}");
        }
        let dup = vec![
            ("activate-storage-access".to_owned(), "load".to_owned()),
            ("activate-storage-access".to_owned(), "load".to_owned()),
        ];
        assert_eq!(parse_activate_storage_access(&dup), None);
        let dup_empty = vec![
            ("activate-storage-access".to_owned(), "load".to_owned()),
            ("activate-storage-access".to_owned(), String::new()),
        ];
        assert_eq!(parse_activate_storage_access(&dup_empty), None);
    }

    #[test]
    fn allowed_origin_matching_checks_tuple_origins() {
        let target = Url::parse("https://idp.example/api").unwrap();
        assert!(AllowedOrigin::Any.matches(None, &target));
        assert!(AllowedOrigin::Any.matches(Some("null"), &target));

        let news = Url::parse("https://news.example").unwrap().origin();
        let exact = AllowedOrigin::Origin(news);
        assert!(exact.matches(Some("https://news.example"), &target));
        assert!(!exact.matches(Some("https://other.example"), &target));
        assert!(!exact.matches(Some("null"), &target));
        assert!(!exact.matches(None, &target));

        assert!(AllowedOrigin::SameOriginOnly.matches(Some("https://idp.example"), &target));
        assert!(!AllowedOrigin::SameOriginOnly.matches(Some("https://sub.idp.example"), &target));
        assert!(!AllowedOrigin::SameOriginOnly.matches(Some("https://news.example"), &target));
        assert!(!AllowedOrigin::SameOriginOnly.matches(Some("null"), &target));
    }
}
