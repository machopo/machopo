//! The TLS settings of the connections `net` opens itself: reqwest's for
//! HTTP, and the `WebSocket`s' (Chromium's `SSLClientContext`, which both
//! take theirs from).

use std::sync::Arc;

use rustls::client::{
    ClientSessionMemoryCache, ClientSessionStore, Resumption, Tls12ClientSessionValue,
    Tls13ClientSessionValue,
};
use rustls::pki_types::{CertificateDer, ServerName};

/// How many servers' sessions are kept to be resumed: rustls' own default.
const RESUMED_SERVERS: usize = 256;

/// The settings of a client that offers `protocols` (ALPN), the best first,
/// and trusts what the platform does, and `additional_trust_anchors` (DER).
/// By aws-lc-rs, in every version of TLS rustls has on: as reqwest sets
/// itself up when it isn't told.
pub(crate) fn client_config(
    additional_trust_anchors: &[Vec<u8>],
    protocols: &[&[u8]],
) -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let extra_roots: Vec<CertificateDer<'static>> = additional_trust_anchors
        .iter()
        .cloned()
        .map(CertificateDer::from)
        .collect();
    let verifier = if extra_roots.is_empty() {
        rustls_platform_verifier::Verifier::new(Arc::clone(&provider))
    } else {
        rustls_platform_verifier::Verifier::new_with_extra_roots(extra_roots, Arc::clone(&provider))
    }
    .map_err(|err| format!("failed to initialize the TLS verifier: {err}"))?;
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| format!("failed to configure the TLS versions: {err}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = protocols.iter().map(|name| name.to_vec()).collect();
    Ok(config)
}

/// Resumption as rustls has it by default, that calls `on_handshake` as each
/// handshake starts, in the task that opens the connection.
///
/// Nothing in reqwest, hyper-rustls or rustls tells when the TCP connection
/// is there and TLS starts (`LoadTimingInfo::ConnectTiming::ssl_start`), but
/// rustls looks for a session to resume first of all, once a handshake,
/// whether or not there is one: a TLS 1.3 ticket, before it writes its
/// `ClientHello`.
pub(crate) fn resumption_telling_of_handshakes(on_handshake: fn()) -> Resumption {
    Resumption::store(Arc::new(TellingSessions {
        sessions: ClientSessionMemoryCache::new(RESUMED_SERVERS),
        on_handshake,
    }))
}

#[derive(Debug)]
struct TellingSessions {
    sessions: ClientSessionMemoryCache,
    on_handshake: fn(),
}

impl ClientSessionStore for TellingSessions {
    fn set_kx_hint(&self, server_name: ServerName<'static>, group: rustls::NamedGroup) {
        self.sessions.set_kx_hint(server_name, group);
    }

    fn kx_hint(&self, server_name: &ServerName<'_>) -> Option<rustls::NamedGroup> {
        self.sessions.kx_hint(server_name)
    }

    fn set_tls12_session(&self, server_name: ServerName<'static>, value: Tls12ClientSessionValue) {
        self.sessions.set_tls12_session(server_name, value);
    }

    fn tls12_session(&self, server_name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        self.sessions.tls12_session(server_name)
    }

    fn remove_tls12_session(&self, server_name: &ServerName<'static>) {
        self.sessions.remove_tls12_session(server_name);
    }

    fn insert_tls13_ticket(
        &self,
        server_name: ServerName<'static>,
        value: Tls13ClientSessionValue,
    ) {
        self.sessions.insert_tls13_ticket(server_name, value);
    }

    fn take_tls13_ticket(
        &self,
        server_name: &ServerName<'static>,
    ) -> Option<Tls13ClientSessionValue> {
        (self.on_handshake)();
        self.sessions.take_tls13_ticket(server_name)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use rustls::HandshakeKind;
    use rustls::pki_types::PrivateKeyDer;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::version::{TLS12, TLS13};

    use super::*;

    thread_local! {
        static TOLD: Cell<u32> = const { Cell::new(0) };
    }

    fn wpt_certs() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../third_party/wpt/tools/certs")
    }

    /// A client's settings, as `HttpTransport`'s, that trusts [`server`]'s.
    fn client() -> Arc<rustls::ClientConfig> {
        let root = CertificateDer::from_pem_file(wpt_certs().join("cacert.pem")).unwrap();
        let mut config = client_config(&[root.to_vec()], &[b"h2", b"http/1.1"]).unwrap();
        config.resumption =
            resumption_telling_of_handshakes(|| TOLD.with(|told| told.set(told.get() + 1)));
        Arc::new(config)
    }

    /// The settings of a server that speaks `version`, and its keys agreed on
    /// by `provider`'s groups.
    fn server(
        version: &'static rustls::SupportedProtocolVersion,
        provider: rustls::crypto::CryptoProvider,
    ) -> rustls::ServerConfig {
        let chain = CertificateDer::pem_file_iter(wpt_certs().join("web-platform.test.pem"))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let key = PrivateKeyDer::from_pem_file(wpt_certs().join("web-platform.test.key")).unwrap();
        rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap()
    }

    /// A new connection's handshake: what kind it was, and how many times the
    /// client told of it.
    fn shake_hands(
        client: &Arc<rustls::ClientConfig>,
        server: &Arc<rustls::ServerConfig>,
    ) -> (HandshakeKind, u32) {
        let before = TOLD.get();
        let name = ServerName::try_from("web-platform.test").unwrap();
        let mut client = rustls::ClientConnection::new(client.clone(), name).unwrap();
        let mut server = rustls::ServerConnection::new(server.clone()).unwrap();
        while client.wants_write() || server.wants_write() {
            let (mut asked, mut answered) = (Vec::new(), Vec::new());
            while client.wants_write() {
                client.write_tls(&mut asked).unwrap();
            }
            let mut asked = asked.as_slice();
            while !asked.is_empty() {
                server.read_tls(&mut asked).unwrap();
                server.process_new_packets().unwrap();
            }
            while server.wants_write() {
                server.write_tls(&mut answered).unwrap();
            }
            let mut answered = answered.as_slice();
            while !answered.is_empty() {
                client.read_tls(&mut answered).unwrap();
                client.process_new_packets().unwrap();
            }
        }
        (client.handshake_kind().unwrap(), TOLD.get() - before)
    }

    /// The sessions are kept and resumed as without the layer that tells of
    /// the handshakes, and each is told of once.
    #[test]
    fn a_session_is_resumed_and_each_handshake_told_of_once() {
        for version in [&TLS12, &TLS13] {
            let provider = rustls::crypto::aws_lc_rs::default_provider();
            let (client, server) = (client(), Arc::new(server(version, provider)));
            for kind in [
                HandshakeKind::Full,
                HandshakeKind::Resumed,
                HandshakeKind::Resumed,
            ] {
                assert_eq!(shake_hands(&client, &server), (kind, 1), "{version:?}");
            }
        }
    }

    /// Which group a server took is kept too: the next handshake starts with
    /// it, not with a round trip more.
    #[test]
    fn a_servers_key_exchange_group_is_kept() {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::SECP384R1];
        let mut server = server(&TLS13, provider);
        server.send_tls13_tickets = 0;
        let (client, server) = (client(), Arc::new(server));
        let first = HandshakeKind::FullWithHelloRetryRequest;
        assert_eq!(shake_hands(&client, &server), (first, 1));
        assert_eq!(shake_hands(&client, &server), (HandshakeKind::Full, 1));
    }
}
