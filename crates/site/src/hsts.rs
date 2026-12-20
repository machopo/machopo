//! HTTP Strict Transport Security (HSTS) header parsing and host matching
//! (RFC 6797 §6.1, §8.1, §8.3; Chromium's `net::ParseHSTSHeader` and
//! `TransportSecurityState` host canonicalization).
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

/// Parsed directives from a valid `Strict-Transport-Security` header
/// (RFC 6797 §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HstsDirective {
    /// Value of the required `max-age` directive in seconds (saturated at
    /// `u64::MAX` on very large decimal inputs; callers clamp to their policy
    /// maximum). `0` directs the user agent to remove the host's known HSTS
    /// policy immediately.
    pub max_age: u64,
    /// Whether the optional valueless `includeSubDomains` directive was
    /// present.
    pub include_sub_domains: bool,
}

/// Extracts and parses the first `Strict-Transport-Security` header from
/// `headers` (RFC 6797 §8.1: when multiple STS header fields appear in one
/// response, only the first is processed).
#[must_use]
pub fn parse_strict_transport_security(headers: &[(String, String)]) -> Option<HstsDirective> {
    let (_, value) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("strict-transport-security"))?;
    parse_hsts_header_value(value)
}

/// Parses a single `Strict-Transport-Security` header field value per
/// RFC 6797 §6.1 (`[ directive ] *( ";" [ directive ] )`).
#[must_use]
pub fn parse_hsts_header_value(value: &str) -> Option<HstsDirective> {
    let bytes = value.as_bytes();
    let mut i = 0usize;
    let mut max_age: Option<u64> = None;
    let mut include_sub_domains = false;

    loop {
        skip_ows(bytes, &mut i);
        let Some(&b) = bytes.get(i) else {
            break;
        };
        if b == b';' {
            i = i.saturating_add(1);
            continue;
        }

        let name_start = i;
        while bytes.get(i).is_some_and(|&ch| is_tchar(ch)) {
            i = i.saturating_add(1);
        }
        if i == name_start {
            return None;
        }
        let name = value.get(name_start..i)?;

        skip_ows(bytes, &mut i);
        let parsed_value = if bytes.get(i) == Some(&b'=') {
            i = i.saturating_add(1);
            skip_ows(bytes, &mut i);
            let val = if bytes.get(i) == Some(&b'"') {
                parse_quoted_string(bytes, &mut i)?
            } else {
                let val_start = i;
                while bytes.get(i).is_some_and(|&ch| is_tchar(ch)) {
                    i = i.saturating_add(1);
                }
                if i == val_start {
                    return None;
                }
                bytes.get(val_start..i)?.to_vec()
            };
            Some(val)
        } else {
            None
        };

        skip_ows(bytes, &mut i);
        match bytes.get(i) {
            None => {}
            Some(&b';') => {
                i = i.saturating_add(1);
            }
            Some(_) => return None,
        }

        if name.eq_ignore_ascii_case("max-age") {
            if max_age.is_some() {
                return None;
            }
            let raw_digits = parsed_value?;
            max_age = Some(parse_delta_seconds(&raw_digits)?);
        } else if name.eq_ignore_ascii_case("includesubdomains") {
            if include_sub_domains || parsed_value.is_some() {
                return None;
            }
            include_sub_domains = true;
        }
        // Unknown directives (such as `preload`) whose syntax passed validation
        // above are ignored per RFC 6797 §6.1.
    }

    Some(HstsDirective {
        max_age: max_age?,
        include_sub_domains,
    })
}

/// Canonicalizes `url`'s host for HSTS storage and lookup (RFC 6797 §8.1.1,
/// §8.3):
/// - rejects non-domain hosts (raw IPv4 and IPv6 literals, missing hosts),
/// - strips at most one trailing dot,
/// - rejects empty hosts or hosts containing empty labels (`".a"`, `"a..b"`),
/// - lowercases ASCII characters (punycode is already normalized by `url`).
#[must_use]
pub fn canonicalize_hsts_host(url: &Url) -> Option<String> {
    if crate::mixed_content::is_ip_address_host(url) {
        return None;
    }
    let Host::Domain(raw_host) = url.host()? else {
        return None;
    };
    let trimmed = raw_host.strip_suffix('.').unwrap_or(raw_host);
    if trimmed.is_empty() || trimmed.split('.').any(str::is_empty) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Iterates a canonicalized HSTS host followed by each dot-separated parent
/// superdomain (for example, `"a.b.example.test"` yields `"a.b.example.test"`,
/// `"b.example.test"`, `"example.test"`, `"test"`), per RFC 6797 §8.3.
pub fn hsts_host_ancestors(canonical_host: &str) -> impl Iterator<Item = &str> {
    HstsAncestors {
        next: (!canonical_host.is_empty()).then_some(canonical_host),
    }
}

struct HstsAncestors<'a> {
    next: Option<&'a str>,
}

impl<'a> Iterator for HstsAncestors<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.next?;
        self.next = current
            .find('.')
            .and_then(|dot| current.get(dot.saturating_add(1)..))
            .filter(|rest| !rest.is_empty());
        Some(current)
    }
}

fn skip_ows(bytes: &[u8], i: &mut usize) {
    while bytes.get(*i).is_some_and(|&b| matches!(b, b' ' | b'\t')) {
        *i = i.saturating_add(1);
    }
}

fn parse_quoted_string(bytes: &[u8], i: &mut usize) -> Option<Vec<u8>> {
    if bytes.get(*i) != Some(&b'"') {
        return None;
    }
    *i = i.saturating_add(1);
    let mut out = Vec::new();
    loop {
        let &b = bytes.get(*i)?;
        *i = i.saturating_add(1);
        if b == b'"' {
            return Some(out);
        }
        if b == b'\\' {
            let &escaped = bytes.get(*i)?;
            if !is_quoted_pair_char(escaped) {
                return None;
            }
            *i = i.saturating_add(1);
            out.push(escaped);
        } else if is_qdtext(b) {
            out.push(b);
        } else {
            return None;
        }
    }
}

fn parse_delta_seconds(raw: &[u8]) -> Option<u64> {
    if raw.is_empty() || !raw.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut secs = 0u64;
    for &digit in raw {
        secs = secs
            .saturating_mul(10)
            .saturating_add(u64::from(digit.saturating_sub(b'0')));
    }
    Some(secs)
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn is_qdtext(b: u8) -> bool {
    b == b'\t'
        || b == b' '
        || b == 0x21
        || (0x23..=0x5B).contains(&b)
        || (0x5D..=0x7E).contains(&b)
        || b >= 0x80
}

fn is_quoted_pair_char(b: u8) -> bool {
    b == b'\t' || (0x20..=0x7E).contains(&b) || b >= 0x80
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_hsts_directives_and_ignores_unknown_ones() {
        assert_eq!(
            parse_hsts_header_value("max-age=31536000"),
            Some(HstsDirective {
                max_age: 31_536_000,
                include_sub_domains: false,
            })
        );
        assert_eq!(
            parse_hsts_header_value("max-age=31536000; includeSubDomains"),
            Some(HstsDirective {
                max_age: 31_536_000,
                include_sub_domains: true,
            })
        );
        assert_eq!(
            parse_hsts_header_value("  MAX-AGE = \"86400\" ; ; INCLUDESUBDOMAINS ; preload ; "),
            Some(HstsDirective {
                max_age: 86_400,
                include_sub_domains: true,
            })
        );
        assert_eq!(
            parse_hsts_header_value("includeSubDomains; max-age=0"),
            Some(HstsDirective {
                max_age: 0,
                include_sub_domains: true,
            })
        );
        // Semicolons and escaped quotes inside unknown quoted-string directives
        // do not split or inject directives.
        assert_eq!(
            parse_hsts_header_value(
                r#"max-age=60; ext="a; includeSubDomains; max-age=0; \"quoted\"" ; foo=bar"#
            ),
            Some(HstsDirective {
                max_age: 60,
                include_sub_domains: false,
            })
        );
        // Quoted-pair digits inside `max-age` unescape per RFC 2616/6797.
        assert_eq!(
            parse_hsts_header_value(r#"max-age="1\23""#),
            Some(HstsDirective {
                max_age: 123,
                include_sub_domains: false,
            })
        );
        // Oversized delta-seconds saturates to `u64::MAX`.
        assert_eq!(
            parse_hsts_header_value("max-age=999999999999999999999999999999"),
            Some(HstsDirective {
                max_age: u64::MAX,
                include_sub_domains: false,
            })
        );
    }

    #[test]
    fn rejects_malformed_or_duplicate_hsts_directives() {
        for bad in [
            "",
            "   ",
            ";;;",
            "includeSubDomains",
            "preload",
            "max-age",
            "max-age=",
            "max-age=\"\"",
            "max-age=\" 60 \"",
            "max-age=-1",
            "max-age=+60",
            "max-age=60s",
            "max-age=60.5",
            "max-age=60; max-age=120",
            "max-age=60; MAX-AGE=60",
            "max-age=60; includeSubDomains; includeSubDomains",
            "max-age=60; includeSubDomains=true",
            "max-age=60; includeSubDomains=",
            "max-age=60 includeSubDomains",
            "max-age=60; foo=\"unclosed",
            "max-age=60; foo=\"bad\\",
            "max-age=60; foo=\"bad\x01\"",
            "max-age=60; foo=",
            "max-age=60; =bar",
            "max-age=60; bad@name=1",
            "max-age=60, includeSubDomains",
        ] {
            assert_eq!(parse_hsts_header_value(bad), None, "expected None: {bad:?}");
        }
    }

    #[test]
    fn processes_only_first_sts_header() {
        let valid_first = vec![
            ("content-type".to_owned(), "text/html".to_owned()),
            (
                "Strict-Transport-Security".to_owned(),
                "max-age=120".to_owned(),
            ),
            (
                "strict-transport-security".to_owned(),
                "max-age=0; includeSubDomains".to_owned(),
            ),
        ];
        assert_eq!(
            parse_strict_transport_security(&valid_first),
            Some(HstsDirective {
                max_age: 120,
                include_sub_domains: false,
            })
        );

        // If the first STS header is invalid, subsequent headers are ignored.
        let invalid_first = vec![
            (
                "strict-transport-security".to_owned(),
                "includeSubDomains".to_owned(),
            ),
            (
                "strict-transport-security".to_owned(),
                "max-age=3600".to_owned(),
            ),
        ];
        assert_eq!(parse_strict_transport_security(&invalid_first), None);
    }

    #[test]
    fn canonicalizes_domain_hosts_and_rejects_ips_and_empty_labels() {
        assert_eq!(
            canonicalize_hsts_host(&Url::parse("https://Example.TEST:8443/path").unwrap()),
            Some("example.test".to_owned())
        );
        assert_eq!(
            canonicalize_hsts_host(&Url::parse("https://Sub.Example.Test./").unwrap()),
            Some("sub.example.test".to_owned())
        );
        for rejected in [
            "https://127.0.0.1/",
            "https://192.0.2.1:8443/",
            "https://[::1]/",
            "https://[2001:db8::1]:8443/",
            "https://example.test../",
            "https://.example.test/",
            "https://a..example.test/",
            "data:text/html,hi",
            "file:///tmp/index.html",
        ] {
            assert_eq!(
                canonicalize_hsts_host(&Url::parse(rejected).unwrap()),
                None,
                "expected None for {rejected}"
            );
        }
    }

    #[test]
    fn iterates_exact_host_and_superdomains() {
        let chain: Vec<&str> = hsts_host_ancestors("a.b.example.test").collect();
        assert_eq!(
            chain,
            vec!["a.b.example.test", "b.example.test", "example.test", "test"]
        );
        let single: Vec<&str> = hsts_host_ancestors("localhost").collect();
        assert_eq!(single, vec!["localhost"]);
        let empty: Vec<&str> = hsts_host_ancestors("").collect();
        assert!(empty.is_empty());
    }
}
