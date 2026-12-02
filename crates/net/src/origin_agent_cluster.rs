//! A response's `Origin-Agent-Cluster` header (HTML's Origin-Agent-Cluster
//! structured header; Chromium's `services/network/public/cpp/origin_agent_cluster_parser.cc`):
//! whether a document opts into (`?1`) or out of (`?0`) origin-keyed agent
//! clustering.

use url::{Origin, Url};

/// The parsed value of a response's `Origin-Agent-Cluster` header (Chromium's
/// `OriginAgentClusterValue`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OriginAgentClusterValue {
    /// No header, or a malformed / non-boolean / duplicated header.
    #[default]
    Absent,
    /// `Origin-Agent-Cluster: ?1` (parameters ignored).
    True,
    /// `Origin-Agent-Cluster: ?0` (parameters ignored).
    False,
}

/// Parses `Origin-Agent-Cluster` from `headers` (lowercase names), matching
/// HTML's structured header boolean item and Chromium's
/// `ParseOriginAgentCluster`.
///
/// Multiple headers are joined with `", "` (yielding a structured field list,
/// not an item), which parses as [`OriginAgentClusterValue::Absent`]. Any
/// parameters on a valid boolean item are ignored.
pub fn parse(headers: &[(String, String)]) -> OriginAgentClusterValue {
    let mut values = headers
        .iter()
        .filter(|(name, _)| name == "origin-agent-cluster")
        .map(|(_, value)| value.as_str());
    let Some(first) = values.next() else {
        return OriginAgentClusterValue::Absent;
    };
    let joined;
    let value = match values.next() {
        None => first,
        Some(second) => {
            joined = [first, second]
                .into_iter()
                .chain(values)
                .collect::<Vec<_>>()
                .join(", ");
            joined.as_str()
        }
    };
    let Ok(item) = sfv::Parser::new(value).parse::<sfv::Item>() else {
        return OriginAgentClusterValue::Absent;
    };
    match item.bare_item.as_boolean() {
        Some(true) => OriginAgentClusterValue::True,
        Some(false) => OriginAgentClusterValue::False,
        None => OriginAgentClusterValue::Absent,
    }
}

/// Whether `origin` is eligible for `Origin-Agent-Cluster` keying (Chromium's
/// `IsValidOriginForOriginAgentClusterOptIn`): a non-opaque `http:` or `https:`
/// tuple origin that is potentially trustworthy (cryptographic `https:` or
/// loopback / `localhost`).
pub fn is_potentially_trustworthy_origin(origin: &Origin) -> bool {
    let Origin::Tuple(scheme, _, _) = origin else {
        return false;
    };
    if !matches!(scheme.as_str(), "http" | "https") {
        return false;
    }
    Url::parse(&origin.ascii_serialization())
        .is_ok_and(|url| crate::cookies::is_potentially_trustworthy(&url))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(values: &[&str]) -> OriginAgentClusterValue {
        let headers: Vec<(String, String)> = values
            .iter()
            .map(|value| ("origin-agent-cluster".to_owned(), (*value).to_owned()))
            .collect();
        parse(&headers)
    }

    #[test]
    fn parses_boolean_items_and_ignores_parameters() {
        assert_eq!(of(&[]), OriginAgentClusterValue::Absent);
        assert_eq!(of(&["?1"]), OriginAgentClusterValue::True);
        assert_eq!(of(&["?0"]), OriginAgentClusterValue::False);
        assert_eq!(of(&["  ?1  "]), OriginAgentClusterValue::True);
        assert_eq!(of(&["?1;foo=bar"]), OriginAgentClusterValue::True);
        assert_eq!(of(&["?0; param=1"]), OriginAgentClusterValue::False);
    }

    #[test]
    fn rejects_non_boolean_malformed_and_duplicate_headers() {
        for value in [
            "", "1", "0", "true", "false", "\"?1\"", "?2", "?1, ?1", "?1, ?0", "?1;",
        ] {
            assert_eq!(
                of(&[value]),
                OriginAgentClusterValue::Absent,
                "single header {value:?}"
            );
        }
        assert_eq!(of(&["?1", "?1"]), OriginAgentClusterValue::Absent);
        assert_eq!(of(&["?1", "?0"]), OriginAgentClusterValue::Absent);
        assert_eq!(of(&["?0", "?0"]), OriginAgentClusterValue::Absent);
    }

    #[test]
    fn ignores_unrelated_headers() {
        let headers = vec![
            ("content-type".to_owned(), "text/html".to_owned()),
            ("origin-agent-cluster".to_owned(), "?1".to_owned()),
            ("x-other".to_owned(), "?0".to_owned()),
        ];
        assert_eq!(parse(&headers), OriginAgentClusterValue::True);
    }

    #[test]
    fn trustworthiness_matches_http_https_secure_origins() {
        let origin = |url: &str| Url::parse(url).unwrap().origin();
        assert!(is_potentially_trustworthy_origin(&origin(
            "https://example.com/"
        )));
        assert!(is_potentially_trustworthy_origin(&origin(
            "https://sub.example.com:8443/"
        )));
        assert!(is_potentially_trustworthy_origin(&origin(
            "http://localhost:8000/"
        )));
        assert!(is_potentially_trustworthy_origin(&origin(
            "http://sub.localhost:8000/"
        )));
        assert!(is_potentially_trustworthy_origin(&origin(
            "http://127.0.0.1:8000/"
        )));
        assert!(is_potentially_trustworthy_origin(&origin(
            "http://[::1]:8000/"
        )));
        assert!(is_potentially_trustworthy_origin(&origin(
            "blob:https://example.com/uuid"
        )));

        assert!(!is_potentially_trustworthy_origin(&origin(
            "http://example.com/"
        )));
        assert!(!is_potentially_trustworthy_origin(&origin(
            "http://192.168.1.1/"
        )));
        assert!(!is_potentially_trustworthy_origin(&origin(
            "ws://localhost:8000/"
        )));
        assert!(!is_potentially_trustworthy_origin(&origin(
            "wss://example.com/"
        )));
        assert!(!is_potentially_trustworthy_origin(&origin(
            "file:///tmp/a.html"
        )));
        assert!(!is_potentially_trustworthy_origin(&Origin::new_opaque()));
    }
}
