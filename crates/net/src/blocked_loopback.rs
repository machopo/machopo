//! Loopback port blocklist preventing untrusted web content from reaching
//! browser-local control servers (such as DevTools HTTP/WebSocket or
//! `machopodriver`'s WebDriver HTTP server), including via DNS rebinding or
//! IPv4-mapped IPv6 addresses.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use url::{Host, Url};

/// Shared set of loopback TCP ports blocked from web-originated HTTP(S) and
/// WebSocket requests within a [`crate::NetworkContext`].
///
/// Uses an atomic `non_empty` fast path so normal browsing with no blocked
/// ports pays a single acquire load and zero lock acquisitions.
#[derive(Clone, Default)]
pub(crate) struct BlockedLoopbackPorts {
    non_empty: Arc<AtomicBool>,
    ports: Arc<RwLock<HashSet<u16>>>,
}

impl BlockedLoopbackPorts {
    pub(crate) fn from_ports(initial: &[u16]) -> Self {
        let blocklist = Self::default();
        for &port in initial {
            blocklist.block(port);
        }
        blocklist
    }

    /// Adds `port` to the blocked loopback set (ignores port `0`).
    pub(crate) fn block(&self, port: u16) {
        if port == 0 {
            return;
        }
        let mut guard = self.ports.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(port);
        self.non_empty.store(true, Ordering::Release);
    }

    pub(crate) fn contains_port(&self, port: u16) -> bool {
        if !self.non_empty.load(Ordering::Acquire) {
            return false;
        }
        self.ports
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&port)
    }

    /// Returns `true` if `ip` (after canonicalizing IPv4-mapped IPv6 addresses
    /// such as `::ffff:127.0.0.1` or `::ffff:0.0.0.0`) is loopback or
    /// unspecified AND `port` is blocked.
    pub(crate) fn blocks_ip_port(&self, ip: IpAddr, port: u16) -> bool {
        self.contains_port(port) && is_loopback_or_unspecified(ip)
    }

    /// Early check before HTTP cache lookup or transport send: returns `true`
    /// if `url` targets a blocked port on a literal loopback/unspecified IP or
    /// a `localhost` / `*.localhost` hostname (RFC 6761 §6.3).
    ///
    /// Other domain names that resolve to loopback via DNS or
    /// `HostMappingRules` are rejected at resolution time by
    /// [`Self::blocks_ip_port`].
    pub(crate) fn blocks_url_host(&self, url: &Url) -> bool {
        if !self.non_empty.load(Ordering::Acquire) {
            return false;
        }
        let Some(port) = url.port_or_known_default() else {
            return false;
        };
        if !self.contains_port(port) {
            return false;
        }
        match url.host() {
            Some(Host::Ipv4(v4)) => is_loopback_or_unspecified(IpAddr::V4(v4)),
            Some(Host::Ipv6(v6)) => is_loopback_or_unspecified(IpAddr::V6(v6)),
            Some(Host::Domain(domain)) => is_localhost_domain(domain),
            None => false,
        }
    }

    /// Check for literal IP hosts inside `HttpTransport::send`, where
    /// `reqwest` bypasses the custom DNS resolver.
    pub(crate) fn blocks_literal_ip(&self, url: &Url) -> bool {
        if !self.non_empty.load(Ordering::Acquire) {
            return false;
        }
        let Some(port) = url.port_or_known_default() else {
            return false;
        };
        if !self.contains_port(port) {
            return false;
        }
        match url.host() {
            Some(Host::Ipv4(v4)) => is_loopback_or_unspecified(IpAddr::V4(v4)),
            Some(Host::Ipv6(v6)) => is_loopback_or_unspecified(IpAddr::V6(v6)),
            Some(Host::Domain(_)) | None => false,
        }
    }
}

/// Returns `true` for loopback (`127.0.0.0/8`, `::1`) and unspecified
/// (`0.0.0.0`, `::`) addresses, including IPv4-mapped IPv6 representations
/// (`::ffff:127.0.0.1`, `::ffff:0.0.0.0`).
pub(crate) fn is_loopback_or_unspecified(ip: IpAddr) -> bool {
    let canonical = ip.to_canonical();
    canonical.is_loopback() || canonical.is_unspecified()
}

/// Matches `localhost` and `*.localhost` (case-insensitive, with optional
/// trailing dot), per RFC 6761 §6.3.
pub(crate) fn is_localhost_domain(domain: &str) -> bool {
    let stripped = domain.strip_suffix('.').unwrap_or(domain);
    stripped.eq_ignore_ascii_case("localhost")
        || stripped
            .rsplit_once('.')
            .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("localhost"))
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn canonicalizes_ipv4_mapped_ipv6_loopback_and_unspecified() {
        assert!(is_loopback_or_unspecified(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(is_loopback_or_unspecified(IpAddr::V4(Ipv4Addr::new(
            127, 0, 1, 1
        ))));
        assert!(is_loopback_or_unspecified(IpAddr::V4(
            Ipv4Addr::UNSPECIFIED
        )));
        assert!(is_loopback_or_unspecified(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(is_loopback_or_unspecified(IpAddr::V6(
            Ipv6Addr::UNSPECIFIED
        )));
        assert!(is_loopback_or_unspecified(IpAddr::V6(
            Ipv4Addr::LOCALHOST.to_ipv6_mapped()
        )));
        assert!(is_loopback_or_unspecified(IpAddr::V6(
            Ipv4Addr::UNSPECIFIED.to_ipv6_mapped()
        )));
        assert!(!is_loopback_or_unspecified(IpAddr::V4(Ipv4Addr::new(
            192, 0, 2, 1
        ))));
        assert!(!is_loopback_or_unspecified(IpAddr::V6(
            Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped()
        )));
    }

    #[test]
    fn localhost_domain_matching() {
        assert!(is_localhost_domain("localhost"));
        assert!(is_localhost_domain("LOCALHOST."));
        assert!(is_localhost_domain("foo.localhost"));
        assert!(is_localhost_domain("a.b.LocalHost."));
        assert!(!is_localhost_domain("notlocalhost"));
        assert!(!is_localhost_domain("localhost.example.test"));
    }

    #[test]
    fn blocklist_fast_path_and_url_checks() {
        let list = BlockedLoopbackPorts::default();
        let loopback = Url::parse("http://127.0.0.1:9222/json").unwrap();
        assert!(!list.blocks_url_host(&loopback));

        // Port 0 is ignored.
        list.block(0);
        assert!(!list.contains_port(0));

        list.block(9222);
        assert!(list.blocks_url_host(&loopback));
        assert!(list.blocks_url_host(&Url::parse("http://[::1]:9222/json").unwrap()));
        assert!(list.blocks_url_host(&Url::parse("http://[::ffff:127.0.0.1]:9222/").unwrap()));
        assert!(list.blocks_url_host(&Url::parse("http://0.0.0.0:9222/").unwrap()));
        assert!(list.blocks_url_host(&Url::parse("http://localhost:9222/").unwrap()));
        assert!(list.blocks_url_host(&Url::parse("http://sub.localhost:9222/").unwrap()));

        // Different port or non-loopback address is allowed.
        assert!(!list.blocks_url_host(&Url::parse("http://127.0.0.1:9223/").unwrap()));
        assert!(!list.blocks_url_host(&Url::parse("http://192.0.2.1:9222/").unwrap()));
        assert!(!list.blocks_url_host(&Url::parse("http://example.test:9222/").unwrap()));
    }
}
