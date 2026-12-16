//! Client-side RFC 6455 WebSocket transport (Chromium's `//net/websockets/`),
//! built on a pure safe Rust streaming RFC 6455 codec ([`codec`]),
//! `tokio-rustls`, and `rustls-platform-verifier` using `aws-lc-rs`.
//!
//! Each connection executes on the owning `NetworkContext`'s Tokio runtime:
//! - enforces Fetch §2.9 bad-port blocking and Mixed Content Level 2 checks,
//! - resolves hostnames through [`HostMappingRules`],
//! - wraps `wss:` streams via `rustls` with OS trust roots merged with
//!   `additional_trust_anchors` and ALPN pinned to `http/1.1`,
//! - reads and writes cookies on the shared [`CookieJar`] (including `Set-Cookie`
//!   returned on non-`101` HTTP responses) using the `http:`/`https:`-mapped URL,
//! - emits `Origin`, `User-Agent`, `Cache-Control`, `Pragma`, and `Sec-Fetch-*`,
//! - rejects HTTP redirects and validates `Sec-WebSocket-Protocol` and
//!   unsolicited `Sec-WebSocket-Extensions` strictly on `101`,
//! - streams inbound frames through a fixed 64 KiB read buffer with incremental
//!   RFC 6455 §8.1 UTF-8 validation and enforces credit-based flow control of
//!   [`WEBSOCKET_FLOW_WINDOW_BYTES`] bytes by pausing reads whenever the budget
//!   reaches zero.

mod codec;

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use protocol::BigBuffer;
use protocol::network::TrustedParams;
use protocol::websocket::{
    WEBSOCKET_CHUNK_BYTES, WEBSOCKET_FLOW_WINDOW_BYTES, WebSocketClientEvent, WebSocketMessageKind,
    is_valid_subprotocol_list,
};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio::time::Sleep;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::{self, HeaderMap};
use url::{Origin, Url};

use self::codec::{FrameWriter, HandshakeError, IncomingEvent, ReadError};
use crate::NetworkContextParams;
use crate::cookies::CookieJar;
use crate::host_mapping::{HostMapping, HostMappingRules};
use crate::sec_fetch;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
use crate::security::BLOCKED_PORTS;
pub use crate::security::is_blocked_port;

/// Whether opening a WebSocket to `target` from `(origin, top_frame_origin)`
/// violates Mixed Content Level 2: any potentially trustworthy context or
/// ancestor blocks insecure `ws:` targets unless the target itself is
/// potentially trustworthy (e.g. `localhost`, `*.localhost`, loopback).
#[must_use]
pub fn is_mixed_content_websocket(
    origin: &Origin,
    top_frame_origin: Option<&Origin>,
    target: &Url,
) -> bool {
    crate::security::is_mixed_content(origin, top_frame_origin, target)
}

/// Shared, lazily initialized WebSocket transport configuration cloned into
/// each connection task on the `NetworkService` thread.
#[derive(Clone)]
pub(crate) struct WebSocketContext {
    inner: Arc<WebSocketContextInner>,
}

type HandshakeLockMap = HashMap<(String, u16), Weak<AsyncMutex<()>>>;

struct WebSocketContextInner {
    rules: HostMappingRules,
    user_agent: String,
    additional_trust_anchors: Vec<Vec<u8>>,
    tls_config: OnceLock<Result<Arc<rustls::ClientConfig>, String>>,
    /// Per-`(host, port)` locks serializing in-flight RFC 6455 opening
    /// handshakes (RFC 6455 §4.1; Chromium's `WebSocketEndpointLockManager`).
    handshake_locks: StdMutex<HandshakeLockMap>,
}

impl WebSocketContext {
    pub(crate) fn new(params: &NetworkContextParams) -> Self {
        Self {
            inner: Arc::new(WebSocketContextInner {
                rules: params.host_resolver_rules.clone(),
                user_agent: params.user_agent.clone(),
                additional_trust_anchors: params.additional_trust_anchors.clone(),
                tls_config: OnceLock::new(),
                handshake_locks: StdMutex::new(HashMap::new()),
            }),
        }
    }

    fn host_handshake_lock(&self, host: &str, port: u16) -> Arc<AsyncMutex<()>> {
        let mut locks = self
            .inner
            .handshake_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, entry| entry.strong_count() > 0);
        let key = (host.to_ascii_lowercase(), port);
        if let Some(existing) = locks.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        let created = Arc::new(AsyncMutex::new(()));
        locks.insert(key, Arc::downgrade(&created));
        created
    }

    fn tls_config(&self) -> Result<Arc<rustls::ClientConfig>, String> {
        self.inner
            .tls_config
            .get_or_init(|| build_websocket_tls_config(&self.inner.additional_trust_anchors))
            .clone()
    }
}

/// Builds a `rustls::ClientConfig` matching `reqwest`'s trust roots (the OS
/// platform verifier plus any DER `additional_trust_anchors`) with `aws-lc-rs`
/// and ALPN restricted to `http/1.1` for RFC 6455 Upgrade handshakes.
fn build_websocket_tls_config(
    additional_trust_anchors: &[Vec<u8>],
) -> Result<Arc<rustls::ClientConfig>, String> {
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
    .map_err(|err| format!("failed to initialize WebSocket TLS verifier: {err}"))?;
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| format!("failed to configure WebSocket TLS versions: {err}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Authoritative connection request constructed by the browser IO thread.
#[derive(Debug, Clone)]
pub struct WebSocketOpenParams {
    pub socket_id: u64,
    pub url: Url,
    pub protocols: Vec<String>,
    /// Authoritative caller origin serialized into the HTTP `Origin` header.
    pub origin: Origin,
    /// Authoritative top-level document origin, when known, used for Mixed
    /// Content Level 2 ancestor checks.
    pub top_frame_origin: Option<Origin>,
    /// Trusted cookie and initiator isolation metadata from the caller's loader.
    pub trusted: TrustedParams,
}

/// Lock-free cross-thread accounting shared between [`WebSocketHandle`] (owned
/// on the browser IO thread) and the active connection task running on the
/// `NetworkService` thread.
///
/// The task updates each flag/counter with `Ordering::Release` strictly before
/// emitting the matching [`WebSocketClientEvent`] to the renderer, so the IO
/// thread's `Ordering::Acquire` observations never lag behind messages sent by
/// an honest renderer in reaction to those events.
#[derive(Debug, Default)]
pub(crate) struct SharedFlowState {
    opened: AtomicBool,
    terminated: AtomicBool,
    send_inflight: AtomicU32,
    receive_inflight: AtomicU32,
}

/// Browser-side handle to one in-flight or open WebSocket connection hosted on
/// the `NetworkService` runtime.
pub struct WebSocketHandle {
    commands: mpsc::UnboundedSender<NetWsCommand>,
    flow: Arc<SharedFlowState>,
}

impl WebSocketHandle {
    pub(crate) fn new(
        commands: mpsc::UnboundedSender<NetWsCommand>,
        flow: Arc<SharedFlowState>,
    ) -> Self {
        Self { commands, flow }
    }

    /// Whether `Opened` has already been handed off toward the renderer.
    #[must_use]
    pub fn is_opened(&self) -> bool {
        self.flow.opened.load(Ordering::Acquire)
    }

    /// Whether the terminal `Closed` event has already been handed off.
    #[must_use]
    pub fn is_terminated(&self) -> bool {
        self.flow.terminated.load(Ordering::Acquire)
    }

    /// Attempts to reserve `len` bytes inside [`WEBSOCKET_FLOW_WINDOW_BYTES`]
    /// for an outbound chunk and forwards it when permitted. Returns `false`
    /// if the reservation would overflow or exceed the flow window.
    pub fn try_send_chunk(
        &self,
        kind: WebSocketMessageKind,
        first: bool,
        fin: bool,
        data: Bytes,
    ) -> bool {
        let Ok(len) = u32::try_from(data.len()) else {
            return false;
        };
        if len > 0
            && self
                .flow
                .send_inflight
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    let next = current.checked_add(len)?;
                    (next <= WEBSOCKET_FLOW_WINDOW_BYTES).then_some(next)
                })
                .is_err()
        {
            return false;
        }
        let _ = self.commands.send(NetWsCommand::SendChunk {
            kind,
            first,
            fin,
            data,
        });
        true
    }

    /// Requests an RFC 6455 closing handshake after previously queued chunks.
    pub fn close(&self, code: Option<u16>, reason: String) {
        let _ = self.commands.send(NetWsCommand::Close { code, reason });
    }

    /// Attempts to release `bytes` of previously dispatched inbound payload
    /// back to the connection task. Returns `false` if `bytes == 0` or exceeds
    /// the unacknowledged inbound byte count.
    pub fn try_add_receive_quota(&self, bytes: u32) -> bool {
        if bytes == 0 {
            return false;
        }
        if self
            .flow
            .receive_inflight
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_sub(bytes)
            })
            .is_err()
        {
            return false;
        }
        let _ = self.commands.send(NetWsCommand::AddReceiveQuota(bytes));
        true
    }

    /// Immediately aborts the handshake or underlying socket.
    pub fn abort(&self) {
        let _ = self.commands.send(NetWsCommand::Abort);
    }

    /// Creates a pending handle backed by an in-memory channel without opening
    /// an OS socket so callers' unit tests can exercise the 255-connection cap
    /// even when `RLIMIT_NOFILE` is 256. Drop the returned guard to release the
    /// channel.
    #[doc(hidden)]
    #[must_use]
    pub fn pending_for_test() -> (Self, impl Send + 'static) {
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        (
            Self::new(commands_tx, Arc::new(SharedFlowState::default())),
            commands_rx,
        )
    }
}

pub(crate) enum NetWsCommand {
    SendChunk {
        kind: WebSocketMessageKind,
        first: bool,
        fin: bool,
        data: Bytes,
    },
    Close {
        code: Option<u16>,
        reason: String,
    },
    AddReceiveQuota(u32),
    Abort,
}

/// Where a connection's events go: to the renderer that opened it, as the
/// parts of its answer, `Closed` the last (Chromium's `WebSocket` holds its
/// `WebSocketClient` remote the same way).
pub trait WebSocketEvents: Send {
    /// The connection's next event.
    fn event(&mut self, event: WebSocketClientEvent);

    /// The connection ended without its `Closed`, as its owner aborted it
    /// or let go of its handle: no one waits for the rest.
    fn aborted(&mut self) {}
}

impl<F: FnMut(WebSocketClientEvent) + Send> WebSocketEvents for F {
    fn event(&mut self, event: WebSocketClientEvent) {
        self(event);
    }
}

pub(crate) struct WebSocketJob {
    pub(crate) open: WebSocketOpenParams,
    pub(crate) commands: mpsc::UnboundedReceiver<NetWsCommand>,
    pub(crate) flow: Arc<SharedFlowState>,
    pub(crate) on_event: Box<dyn WebSocketEvents>,
}

enum MaybeTlsStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for MaybeTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_shutdown(cx),
        }
    }
}

pub(crate) fn emit_closed(
    flow: &SharedFlowState,
    on_event: &mut dyn WebSocketEvents,
    socket_id: u64,
    failed: bool,
    was_clean: bool,
    code: u16,
    reason: String,
) {
    on_event.event(WebSocketClientEvent::Closed {
        socket_id,
        failed,
        was_clean,
        code,
        reason,
        retire_epoch: 0,
    });
    flow.terminated.store(true, Ordering::Release);
}

fn header_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            // Decode HTTP field values isomorphically (one byte to one Unicode
            // scalar value), matching Fetch and `http.rs`.
            let text: String = value.as_bytes().iter().map(|&b| char::from(b)).collect();
            (name.as_str().to_ascii_lowercase(), text)
        })
        .collect()
}

/// Validates RFC 6455 §4.1 response header invariants on top of `101` and
/// `Sec-WebSocket-Accept` verification and returns the negotiated subprotocol
/// (empty when none was requested).
pub(crate) fn validate_handshake_response(
    headers: &HeaderMap,
    requested_protocols: &[String],
) -> Result<String, ()> {
    if headers
        .get_all("sec-websocket-extensions")
        .iter()
        .next()
        .is_some()
    {
        return Err(());
    }
    let upgrade_values: Vec<&[u8]> = headers
        .get_all(http::header::UPGRADE)
        .iter()
        .map(|v| v.as_bytes().trim_ascii())
        .collect();
    if upgrade_values.len() != 1
        || !upgrade_values
            .first()
            .is_some_and(|v| v.eq_ignore_ascii_case(b"websocket"))
    {
        return Err(());
    }
    let has_connection_upgrade = headers.get_all(http::header::CONNECTION).iter().any(|v| {
        v.as_bytes()
            .split(|&b| b == b',')
            .any(|token| token.trim_ascii().eq_ignore_ascii_case(b"upgrade"))
    });
    if !has_connection_upgrade {
        return Err(());
    }
    let mut proto_iter = headers.get_all("sec-websocket-protocol").iter();
    match (
        requested_protocols.is_empty(),
        proto_iter.next(),
        proto_iter.next(),
    ) {
        (true, None, _) => Ok(String::new()),
        (true, Some(_), _) | (false, None, _) | (false, Some(_), Some(_)) => Err(()),
        (false, Some(value), None) => {
            let text = value.to_str().map_err(|_| ())?.trim_matches([' ', '\t']);
            if requested_protocols
                .iter()
                .any(|candidate| candidate == text)
            {
                Ok(text.to_owned())
            } else {
                Err(())
            }
        }
    }
}

fn prepare_urls(raw: &Url) -> Option<(bool, Url, Url, String, String, u16)> {
    let is_tls = match raw.scheme() {
        "ws" => false,
        "wss" => true,
        _ => return None,
    };
    if raw.fragment().is_some() {
        return None;
    }
    let port = raw.port_or_known_default()?;
    let host_str = raw.host_str()?.to_owned();
    let unbracketed = host_str
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&host_str)
        .to_owned();
    let host_header = match raw.port() {
        Some(explicit) => format!("{host_str}:{explicit}"),
        None => host_str,
    };
    let mut ws_wire = raw.clone();
    ws_wire.set_username("").ok()?;
    ws_wire.set_password(None).ok()?;
    ws_wire.set_fragment(None);

    let mut http_url = ws_wire.clone();
    http_url
        .set_scheme(if is_tls { "https" } else { "http" })
        .ok()?;
    Some((is_tls, ws_wire, http_url, unbracketed, host_header, port))
}

async fn connect_tcp(rules: &HostMappingRules, host: &str, port: u16) -> io::Result<TcpStream> {
    let mapped = rules.map(host);
    let addrs: Vec<SocketAddr> = match mapped {
        Some(HostMapping::Address(ip)) => vec![SocketAddr::new(ip, port)],
        Some(HostMapping::NotFound) => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "host blocked by mapping rules",
            ));
        }
        None => tokio::net::lookup_host((host, port)).await?.collect(),
    };
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "no addresses")))
}

async fn wait_for_handshake_cancel(commands: &mut mpsc::UnboundedReceiver<NetWsCommand>) {
    while let Some(cmd) = commands.recv().await {
        match cmd {
            NetWsCommand::Close { .. } | NetWsCommand::Abort => return,
            NetWsCommand::SendChunk { .. } | NetWsCommand::AddReceiveQuota(_) => {}
        }
    }
}

pub(crate) async fn run_connection(
    ctx: WebSocketContext,
    cookies: CookieJar,
    mut job: WebSocketJob,
) {
    let socket_id = job.open.socket_id;
    let flow = job.flow;
    let on_event = &mut *job.on_event;

    if !is_valid_subprotocol_list(&job.open.protocols) {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    }
    let Some((is_tls, ws_wire, http_url, unbracketed_host, host_header, port)) =
        prepare_urls(&job.open.url)
    else {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };
    if is_blocked_port(port)
        || is_mixed_content_websocket(
            &job.open.origin,
            job.open.top_frame_origin.as_ref(),
            &job.open.url,
        )
    {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    }

    let cookie_header = {
        cookies.wait_for_load().await;
        cookies.cookie_header(&http_url, Some(&job.open.trusted), "GET")
    };
    let request_target = match ws_wire.query() {
        Some(query) => format!("{}?{query}", ws_wire.path()),
        None => ws_wire.path().to_owned(),
    };
    let key = generate_key();
    let mut fetch_metadata = Vec::new();
    sec_fetch::add_websocket_headers(&job.open.origin, &http_url, &mut fetch_metadata);
    let Ok(request_bytes) = codec::encode_handshake_request(
        &request_target,
        &host_header,
        &key,
        &job.open.origin.ascii_serialization(),
        &ctx.inner.user_agent,
        &job.open.protocols,
        &fetch_metadata,
        cookie_header.as_deref(),
    ) else {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };

    let host_lock = ctx.host_handshake_lock(&unbracketed_host, port);
    let handshake = async move {
        let _permit = host_lock.lock_owned().await;
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let tcp = connect_tcp(&ctx.inner.rules, &unbracketed_host, port)
                .await
                .map_err(|_| HandshakeError::Transport)?;
            let mut stream = if is_tls {
                let tls_cfg = ctx.tls_config().map_err(|err| {
                    tracing::error!(error = %err, "WebSocket TLS configuration failed");
                    HandshakeError::Transport
                })?;
                let server_name = ServerName::try_from(unbracketed_host.clone())
                    .map_err(|_| HandshakeError::Transport)?;
                let tls = TlsConnector::from(tls_cfg)
                    .connect(server_name, tcp)
                    .await
                    .map_err(|_| HandshakeError::Transport)?;
                MaybeTlsStream::Tls(Box::new(tls))
            } else {
                MaybeTlsStream::Plain(tcp)
            };
            let success = codec::perform_handshake(&mut stream, &request_bytes, &key).await?;
            Ok::<_, HandshakeError>((stream, success))
        })
        .await
    };

    let ws_outcome = {
        let mut cancel_fut = std::pin::pin!(wait_for_handshake_cancel(&mut job.commands));
        let mut handshake_fut = std::pin::pin!(handshake);
        std::future::poll_fn(|cx| {
            if cancel_fut.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            handshake_fut.as_mut().poll(cx).map(Some)
        })
        .await
    };

    let Some(ws_outcome) = ws_outcome else {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };

    let (mut stream, success) = match ws_outcome {
        Ok(Ok(pair)) => pair,
        Ok(Err(HandshakeError::Http(headers))) => {
            let pairs = header_pairs(&headers);
            cookies.set_from_response(&http_url, Some(&job.open.trusted), &pairs);
            emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
            return;
        }
        Ok(Err(HandshakeError::Protocol | HandshakeError::Transport)) | Err(_) => {
            emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
            return;
        }
    };

    let pairs = header_pairs(&success.headers);
    cookies.set_from_response(&http_url, Some(&job.open.trusted), &pairs);
    let Ok(protocol) = validate_handshake_response(&success.headers, &job.open.protocols) else {
        let _ = stream.shutdown().await;
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };

    flow.opened.store(true, Ordering::Release);
    on_event.event(WebSocketClientEvent::Opened {
        socket_id,
        protocol,
        extensions: String::new(),
    });

    let mut reader = success.reader;
    let mut writer = FrameWriter::new();
    let mut receive_quota = WEBSOCKET_FLOW_WINDOW_BYTES;
    let mut pending_pong: Option<Vec<u8>> = None;
    let mut client_close_sent = false;
    let mut close_deadline: Option<Pin<Box<Sleep>>> = None;

    enum LoopStep {
        Command(Option<NetWsCommand>),
        Incoming(Result<Option<IncomingEvent>, ReadError>),
        CloseTimeout,
    }

    loop {
        // RFC 6455 §5.5.2: answer the most recent pending Ping promptly before
        // blocking on further socket reads.
        if !client_close_sent
            && let Some(pong_payload) = pending_pong.take()
            && writer.write_pong(&mut stream, &pong_payload).await.is_err()
        {
            emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
            return;
        }

        let can_read = receive_quota > 0;
        let max_data_bytes = usize::try_from(receive_quota)
            .unwrap_or(usize::MAX)
            .min(WEBSOCKET_CHUNK_BYTES);
        let step = std::future::poll_fn(|cx| {
            if let Poll::Ready(cmd) = job.commands.poll_recv(cx) {
                return Poll::Ready(LoopStep::Command(cmd));
            }
            if can_read
                && let Poll::Ready(incoming) = reader.poll_next(&mut stream, max_data_bytes, cx)
            {
                return Poll::Ready(LoopStep::Incoming(incoming));
            }
            if let Some(deadline) = close_deadline.as_mut()
                && deadline.as_mut().poll(cx).is_ready()
            {
                return Poll::Ready(LoopStep::CloseTimeout);
            }
            Poll::Pending
        })
        .await;

        match step {
            LoopStep::Command(cmd) => {
                let Some(cmd) = cmd else {
                    let _ = stream.shutdown().await;
                    on_event.aborted();
                    return;
                };
                match cmd {
                    NetWsCommand::SendChunk {
                        kind,
                        first,
                        fin,
                        data,
                    } => {
                        if client_close_sent {
                            continue;
                        }
                        let len = u32::try_from(data.len()).unwrap_or(0);
                        if writer
                            .write_data(&mut stream, kind, first, fin, &data)
                            .await
                            .is_err()
                        {
                            emit_closed(
                                &flow,
                                on_event,
                                socket_id,
                                true,
                                false,
                                1006,
                                String::new(),
                            );
                            return;
                        }
                        if len > 0 {
                            let _ = flow.send_inflight.try_update(
                                Ordering::Release,
                                Ordering::Relaxed,
                                |current| Some(current.saturating_sub(len)),
                            );
                            on_event.event(WebSocketClientEvent::SendAck {
                                socket_id,
                                bytes: len,
                            });
                        }
                    }
                    NetWsCommand::Close { code, reason } => {
                        if client_close_sent {
                            continue;
                        }
                        client_close_sent = true;
                        pending_pong = None;
                        if writer
                            .write_close(&mut stream, code, &reason)
                            .await
                            .is_err()
                        {
                            emit_closed(
                                &flow,
                                on_event,
                                socket_id,
                                false,
                                false,
                                1006,
                                String::new(),
                            );
                            return;
                        }
                        close_deadline =
                            Some(Box::pin(tokio::time::sleep(CLOSE_HANDSHAKE_TIMEOUT)));
                    }
                    NetWsCommand::AddReceiveQuota(bytes) => {
                        receive_quota = receive_quota
                            .saturating_add(bytes)
                            .min(WEBSOCKET_FLOW_WINDOW_BYTES);
                    }
                    NetWsCommand::Abort => {
                        let _ = stream.shutdown().await;
                        on_event.aborted();
                        return;
                    }
                }
            }
            LoopStep::Incoming(incoming) => match incoming {
                Ok(Some(IncomingEvent::Data { kind, fin, bytes })) => {
                    let take_u32 = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                    if take_u32 > 0 {
                        receive_quota = receive_quota.saturating_sub(take_u32);
                        let _ = flow.receive_inflight.try_update(
                            Ordering::Release,
                            Ordering::Relaxed,
                            |current| Some(current.saturating_add(take_u32)),
                        );
                    }
                    on_event.event(WebSocketClientEvent::MessageChunk {
                        socket_id,
                        kind,
                        fin,
                        data: BigBuffer::from(bytes),
                    });
                }
                Ok(Some(IncomingEvent::Ping(payload))) => {
                    if !client_close_sent {
                        pending_pong = Some(payload);
                    }
                }
                Ok(Some(IncomingEvent::Pong(_))) => {}
                Ok(Some(IncomingEvent::Close { code, reason })) => {
                    if !client_close_sent {
                        on_event.event(WebSocketClientEvent::Closing {
                            socket_id,
                            code,
                            reason: reason.clone(),
                        });
                        let reply_code = (code != 1005).then_some(code);
                        let _ = writer.write_close(&mut stream, reply_code, &reason).await;
                        let _ = stream.shutdown().await;
                    }
                    emit_closed(&flow, on_event, socket_id, false, true, code, reason);
                    return;
                }
                Err(ReadError::Codec(err)) => {
                    if !client_close_sent {
                        let _ = writer
                            .write_close(&mut stream, Some(err.close_code()), "")
                            .await;
                        let _ = stream.shutdown().await;
                    }
                    let failed = !client_close_sent || err.is_invalid_close();
                    emit_closed(
                        &flow,
                        on_event,
                        socket_id,
                        failed,
                        false,
                        1006,
                        String::new(),
                    );
                    return;
                }
                Ok(None) | Err(ReadError::Io) => {
                    emit_closed(
                        &flow,
                        on_event,
                        socket_id,
                        !client_close_sent,
                        false,
                        1006,
                        String::new(),
                    );
                    return;
                }
            },
            LoopStep::CloseTimeout => {
                let _ = stream.shutdown().await;
                emit_closed(
                    &flow,
                    on_event,
                    socket_id,
                    false,
                    false,
                    1006,
                    String::new(),
                );
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;

    use futures_util::{SinkExt as _, StreamExt as _};
    use rustls::pki_types::PrivateKeyDer;
    use rustls::pki_types::pem::PemObject as _;
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
    use tokio_tungstenite::tungstenite::handshake::server::{
        Callback, ErrorResponse, Request as ServerRequest, Response as ServerResponse,
    };

    use super::*;
    use crate::NetworkContext;

    #[test]
    fn blocked_ports_and_mixed_content_match_fetch_rules() {
        assert_eq!(BLOCKED_PORTS.len(), 83);
        for pair in BLOCKED_PORTS.windows(2) {
            assert!(pair[0] < pair[1], "BLOCKED_PORTS must stay strictly sorted");
        }
        for port in [0, 1, 22, 25, 87, 465, 993, 2049, 6000, 6697, 10080] {
            assert!(is_blocked_port(port), "port {port} should be blocked");
        }
        for port in [80, 443, 8000, 8080, 8443, 8888, 8889, 10081] {
            assert!(!is_blocked_port(port), "port {port} should be allowed");
        }

        let https_origin = Url::parse("https://example.test/").unwrap().origin();
        let http_origin = Url::parse("http://example.test/").unwrap().origin();
        let localhost_http = Url::parse("http://localhost:8000/").unwrap().origin();
        let opaque = Origin::new_opaque();
        let ws_remote = Url::parse("ws://example.test:8888/ws").unwrap();
        let wss_remote = Url::parse("wss://example.test:8889/ws").unwrap();
        let ws_loopback = Url::parse("ws://127.0.0.1:8888/ws").unwrap();
        let ws_localhost = Url::parse("ws://sub.localhost:8888/ws").unwrap();

        assert!(is_mixed_content_websocket(&https_origin, None, &ws_remote));
        assert!(!is_mixed_content_websocket(
            &https_origin,
            None,
            &wss_remote
        ));
        assert!(!is_mixed_content_websocket(
            &https_origin,
            None,
            &ws_loopback
        ));
        assert!(!is_mixed_content_websocket(
            &https_origin,
            None,
            &ws_localhost
        ));
        assert!(is_mixed_content_websocket(
            &opaque,
            Some(&https_origin),
            &ws_remote
        ));
        assert!(!is_mixed_content_websocket(&http_origin, None, &ws_remote));
        assert!(is_mixed_content_websocket(
            &localhost_http,
            None,
            &ws_remote
        ));
        assert!(!is_mixed_content_websocket(
            &localhost_http,
            None,
            &ws_loopback
        ));
    }

    #[test]
    fn validate_handshake_response_enforces_subprotocol_and_extension_rules() {
        let base_headers = || {
            let mut map = HeaderMap::new();
            map.insert(http::header::UPGRADE, "websocket".parse().unwrap());
            map.insert(
                http::header::CONNECTION,
                "keep-alive, Upgrade".parse().unwrap(),
            );
            map
        };

        assert_eq!(
            validate_handshake_response(&base_headers(), &[]),
            Ok(String::new())
        );

        let mut unsolicited_proto = base_headers();
        unsolicited_proto.insert("sec-websocket-protocol", "chat".parse().unwrap());
        assert_eq!(
            validate_handshake_response(&unsolicited_proto, &[]),
            Err(())
        );

        let req = vec!["chat".to_owned(), "superchat".to_owned()];
        assert_eq!(validate_handshake_response(&base_headers(), &req), Err(()));

        let mut matched = base_headers();
        matched.insert("sec-websocket-protocol", "superchat".parse().unwrap());
        assert_eq!(
            validate_handshake_response(&matched, &req),
            Ok("superchat".to_owned())
        );

        let mut wrong_case = base_headers();
        wrong_case.insert("sec-websocket-protocol", "CHAT".parse().unwrap());
        assert_eq!(validate_handshake_response(&wrong_case, &req), Err(()));

        let mut duplicate = base_headers();
        duplicate.append("sec-websocket-protocol", "chat".parse().unwrap());
        duplicate.append("sec-websocket-protocol", "superchat".parse().unwrap());
        assert_eq!(validate_handshake_response(&duplicate, &req), Err(()));

        let mut unsolicited_ext = base_headers();
        unsolicited_ext.insert(
            "sec-websocket-extensions",
            "permessage-deflate".parse().unwrap(),
        );
        assert_eq!(validate_handshake_response(&unsolicited_ext, &[]), Err(()));

        let mut bad_upgrade = base_headers();
        bad_upgrade.insert(http::header::UPGRADE, "h2c".parse().unwrap());
        assert_eq!(validate_handshake_response(&bad_upgrade, &[]), Err(()));

        let mut no_conn = base_headers();
        no_conn.insert(http::header::CONNECTION, "keep-alive".parse().unwrap());
        assert_eq!(validate_handshake_response(&no_conn, &[]), Err(()));
    }

    #[test]
    fn outbound_and_inbound_flow_accounting_rejects_overflow_and_zero() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let flow = Arc::new(SharedFlowState::default());
        let handle = WebSocketHandle::new(tx, Arc::clone(&flow));
        let chunks = WEBSOCKET_FLOW_WINDOW_BYTES as usize / WEBSOCKET_CHUNK_BYTES;
        for i in 0..chunks {
            assert!(handle.try_send_chunk(
                WebSocketMessageKind::Binary,
                i == 0,
                false,
                Bytes::from(vec![0u8; WEBSOCKET_CHUNK_BYTES]),
            ));
        }
        assert!(!handle.try_send_chunk(
            WebSocketMessageKind::Binary,
            false,
            true,
            Bytes::from_static(b"x"),
        ));
        assert!(!handle.try_add_receive_quota(0));
        assert!(!handle.try_add_receive_quota(1));
        let _ = flow
            .receive_inflight
            .try_update(Ordering::Release, Ordering::Relaxed, |current| {
                Some(current.saturating_add(16))
            });
        assert!(!handle.try_add_receive_quota(17));
        assert!(handle.try_add_receive_quota(16));
        assert!(!handle.try_add_receive_quota(1));
    }

    #[test]
    fn ws_echo_headers_cookies_fragmented_utf8_and_clean_close() {
        struct CaptureCallback {
            seen_tx: std_mpsc::Sender<(String, String, String, String)>,
        }
        impl Callback for CaptureCallback {
            fn on_request(
                self,
                request: &ServerRequest,
                mut response: ServerResponse,
            ) -> Result<ServerResponse, ErrorResponse> {
                let get = |name: &str| {
                    request
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned()
                };
                let _ = self.seen_tx.send((
                    get("origin"),
                    get("user-agent"),
                    get("sec-websocket-protocol"),
                    get("cookie"),
                ));
                response
                    .headers_mut()
                    .insert("sec-websocket-protocol", "superchat".parse().unwrap());
                response
                    .headers_mut()
                    .insert("set-cookie", "ws_ok=1; Path=/".parse().unwrap());
                Ok(response)
            }
        }

        let network = NetworkContext::start(NetworkContextParams {
            user_agent: "machopo-ws-test".to_owned(),
            ..Default::default()
        })
        .unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (seen_tx, seen_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tcp, CaptureCallback { seen_tx })
                .await
                .unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Message::Text(text) => ws.send(Message::Text(text)).await.unwrap(),
                    Message::Close(_) => {
                        let _ = ws.flush().await;
                        break;
                    }
                    _ => {}
                }
            }
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let http_origin_url = Url::parse(&format!("http://{addr}/")).unwrap();
        let trusted = TrustedParams {
            site_for_cookies: Some(format!("http://{addr}")),
            top_frame_site: Some(format!("http://{addr}")),
            initiator: Some(format!("http://{addr}")),
            ..TrustedParams::default()
        };
        network.set_cookie_from_script(
            http_origin_url.clone(),
            trusted.clone(),
            "sid=abc; Path=/".to_owned(),
        );

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 1,
                url: Url::parse(&format!("ws://{addr}/chat")).unwrap(),
                protocols: vec!["chat".to_owned(), "superchat".to_owned()],
                origin: http_origin_url.origin(),
                top_frame_origin: Some(http_origin_url.origin()),
                trusted: trusted.clone(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            (
                format!("http://{addr}"),
                "machopo-ws-test".to_owned(),
                "chat, superchat".to_owned(),
                "sid=abc".to_owned(),
            )
        );
        match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Opened {
                socket_id: 1,
                protocol,
                extensions,
            } => {
                assert_eq!(protocol, "superchat");
                assert_eq!(extensions, "");
            }
            other => panic!("expected Opened, got {other:?}"),
        }
        let (cookie_tx, cookie_rx) = std_mpsc::channel();
        network.get_cookies_for_script(
            http_origin_url,
            trusted,
            Box::new(move |line| {
                let _ = cookie_tx.send(line);
            }),
        );
        let cookies_str = cookie_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            cookies_str.contains("ws_ok=1"),
            "got cookies: {cookies_str}"
        );

        // Send a multibyte UTF-8 text message split right across the 3-byte `世` sequence.
        let full = "héllo 世界".as_bytes();
        let split = 8;
        assert!(handle.try_send_chunk(
            WebSocketMessageKind::Text,
            true,
            false,
            Bytes::copy_from_slice(&full[..split]),
        ));
        assert!(handle.try_send_chunk(
            WebSocketMessageKind::Text,
            false,
            true,
            Bytes::copy_from_slice(&full[split..]),
        ));
        let mut acked = 0u32;
        let mut echoed = Vec::new();
        while acked < full.len() as u32 || echoed.len() < full.len() {
            match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                WebSocketClientEvent::SendAck { bytes, .. } => acked += bytes,
                WebSocketClientEvent::MessageChunk {
                    kind: WebSocketMessageKind::Text,
                    fin,
                    data,
                    ..
                } => {
                    let bytes = data.into_bytes();
                    let len = bytes.len() as u32;
                    echoed.extend_from_slice(&bytes);
                    assert!(handle.try_add_receive_quota(len));
                    if fin {
                        assert_eq!(echoed, full);
                    }
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        handle.close(Some(1000), "bye".to_owned());
        match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Closed {
                failed: false,
                was_clean: true,
                code: 1000,
                reason,
                ..
            } => assert_eq!(reason, "bye"),
            other => panic!("expected clean Closed(1000, bye), got {other:?}"),
        }
    }

    #[test]
    fn ws_stores_cookies_on_redirect_rejection_and_rejects_bad_ports_and_mixed_content() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tcp.read(&mut buf).await;
            let reply = b"HTTP/1.1 302 Found\r\nLocation: ws://127.0.0.1/other\r\nSet-Cookie: from_302=yes; Path=/\r\nContent-Length: 0\r\n\r\n";
            let _ = tcp.write_all(reply).await;
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let http_url = Url::parse(&format!("http://{addr}/")).unwrap();
        let trusted = TrustedParams {
            site_for_cookies: Some(format!("http://{addr}")),
            top_frame_site: Some(format!("http://{addr}")),
            initiator: Some(format!("http://{addr}")),
            ..TrustedParams::default()
        };
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let _handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 2,
                url: Url::parse(&format!("ws://{addr}/redir")).unwrap(),
                protocols: Vec::new(),
                origin: http_url.origin(),
                top_frame_origin: Some(http_url.origin()),
                trusted: trusted.clone(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            } => {}
            other => panic!("expected failed Closed on 302, got {other:?}"),
        }
        let (cookie_tx, cookie_rx) = std_mpsc::channel();
        network.get_cookies_for_script(
            http_url,
            trusted,
            Box::new(move |line| {
                let _ = cookie_tx.send(line);
            }),
        );
        assert!(
            cookie_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains("from_302=yes")
        );

        // Blocked port and mixed content both fail asynchronously with code 1006.
        for (origin_str, target_str) in [
            ("http://127.0.0.1/", "ws://127.0.0.1:22/ssh"),
            ("https://example.test/", "ws://example.test:8888/insecure"),
        ] {
            let (tx, rx) = std_mpsc::channel();
            let origin = Url::parse(origin_str).unwrap().origin();
            let _h = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id: 3,
                    url: Url::parse(target_str).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin),
                    trusted: TrustedParams::default(),
                },
                Box::new(move |ev| {
                    let _ = tx.send(ev);
                }),
            );
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                WebSocketClientEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            ));
        }
    }

    #[test]
    fn ws_inbound_flow_control_chunks_at_256k_and_pauses_at_window() {
        let extra: usize = 300 * 1024;
        let payload: Vec<u8> = (0..(WEBSOCKET_FLOW_WINDOW_BYTES as usize + extra))
            .map(|i| (i % 251) as u8)
            .collect();
        let server_payload = payload.clone();

        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::Binary(Bytes::from(server_payload)))
                .await
                .unwrap();
            ws.send(Message::Binary(Bytes::from_static(b"tail-msg")))
                .await
                .unwrap();
            let _ = ws.next().await;
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 4,
                url: Url::parse(&format!("ws://{addr}/big")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { .. }
        ));

        let mut received = Vec::with_capacity(payload.len());
        while received.len() < WEBSOCKET_FLOW_WINDOW_BYTES as usize {
            match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                WebSocketClientEvent::MessageChunk {
                    kind: WebSocketMessageKind::Binary,
                    fin,
                    data,
                    ..
                } => {
                    let bytes = data.into_bytes();
                    assert!(bytes.len() <= WEBSOCKET_CHUNK_BYTES);
                    assert!(!fin);
                    received.extend_from_slice(&bytes);
                }
                other => panic!("unexpected event before window full: {other:?}"),
            }
        }
        assert_eq!(received.len(), WEBSOCKET_FLOW_WINDOW_BYTES as usize);
        assert!(
            ev_rx.recv_timeout(Duration::from_millis(80)).is_err(),
            "reader must stay paused while receive quota is exhausted"
        );

        assert!(handle.try_add_receive_quota(extra as u32));
        let mut saw_fin = false;
        while !saw_fin {
            match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                WebSocketClientEvent::MessageChunk {
                    kind: WebSocketMessageKind::Binary,
                    fin,
                    data,
                    ..
                } => {
                    let bytes = data.into_bytes();
                    assert!(bytes.len() <= WEBSOCKET_CHUNK_BYTES);
                    received.extend_from_slice(&bytes);
                    saw_fin = fin;
                }
                other => panic!("unexpected event after replenishing quota: {other:?}"),
            }
        }
        assert_eq!(received, payload);
        assert!(handle.try_add_receive_quota(8));
        match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::MessageChunk {
                kind: WebSocketMessageKind::Binary,
                fin: true,
                data,
                ..
            } => assert_eq!(data.into_bytes().as_ref(), b"tail-msg"),
            other => panic!("expected follow-up tail-msg after quota resume, got {other:?}"),
        }
        handle.abort();
    }

    async fn read_ws_key_and_reply_101(tcp: &mut TcpStream) -> String {
        let mut req = Vec::new();
        let mut tmp = [0_u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tcp.read(&mut tmp).await.unwrap();
            assert!(n > 0);
            req.extend_from_slice(&tmp[..n]);
        }
        let text = String::from_utf8(req).unwrap();
        let key = text
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_owned())
            })
            .unwrap();
        let accept = derive_accept_key(key.as_bytes());
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        tcp.write_all(resp.as_bytes()).await.unwrap();
        key
    }

    async fn read_masked_client_frame(tcp: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0_u8; 2];
        tcp.read_exact(&mut head).await.unwrap();
        let opcode = head[0] & 0x0F;
        assert_ne!(head[1] & 0x80, 0, "client frame must be masked");
        let len = (head[1] & 0x7F) as usize;
        assert!(len < 126);
        let mut mask = [0_u8; 4];
        tcp.read_exact(&mut mask).await.unwrap();
        let mut payload = vec![0_u8; len];
        tcp.read_exact(&mut payload).await.unwrap();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        (opcode, payload)
    }

    #[test]
    fn ws_streams_large_single_frame_before_completion_without_buffering() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (hold_tx, hold_rx) = tokio::sync::oneshot::channel::<()>();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let _ = read_ws_key_and_reply_101(&mut tcp).await;
            // Declare a single 10 MiB binary frame, send only 256 KiB, and stall.
            let declared_len: u64 = 10 * 1024 * 1024;
            let mut frame_head = [0_u8; 10];
            frame_head[0] = 0x82;
            frame_head[1] = 127;
            frame_head[2..10].copy_from_slice(&declared_len.to_be_bytes());
            tcp.write_all(&frame_head).await.unwrap();
            let first_part = vec![0x5A_u8; 256 * 1024];
            tcp.write_all(&first_part).await.unwrap();
            tcp.flush().await.unwrap();
            let _ = hold_rx.await;
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 21,
                url: Url::parse(&format!("ws://{addr}/stalled")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { .. }
        ));
        let mut got: usize = 0;
        while got < 256 * 1024 {
            match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                WebSocketClientEvent::MessageChunk {
                    kind: WebSocketMessageKind::Binary,
                    fin,
                    data,
                    ..
                } => {
                    assert!(!fin, "incomplete 10 MiB frame must not set fin");
                    let bytes = data.into_bytes();
                    assert!(bytes.iter().all(|&b| b == 0x5A));
                    got += bytes.len();
                }
                other => panic!("expected streaming chunk, got {other:?}"),
            }
        }
        assert_eq!(got, 256 * 1024);
        let _ = hold_tx.send(());
        handle.abort();
    }

    #[test]
    fn ws_replies_to_interleaved_ping_and_fails_fast_with_1007_on_bad_utf8() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (server_obs_tx, server_obs_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let _ = read_ws_key_and_reply_101(&mut tcp).await;
            // Send first fragment of text message ("ok"), then interleaved Ping("hi").
            tcp.write_all(&[0x01, 0x02, b'o', b'k', 0x89, 0x02, b'h', b'i'])
                .await
                .unwrap();
            tcp.flush().await.unwrap();
            let pong = read_masked_client_frame(&mut tcp).await;
            // Now send an invalid UTF-8 byte in a non-final continuation frame;
            // client must fail fast with Close(1007) without waiting for fin.
            tcp.write_all(&[0x00, 0x01, 0xFF]).await.unwrap();
            tcp.flush().await.unwrap();
            let close = read_masked_client_frame(&mut tcp).await;
            let _ = server_obs_tx.send((pong, close));
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let _handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 22,
                url: Url::parse(&format!("ws://{addr}/utf8")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { .. }
        ));
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::MessageChunk {
                kind: WebSocketMessageKind::Text,
                fin: false,
                ..
            }
        ));
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            }
        ));
        let ((pong_op, pong_body), (close_op, close_body)) =
            server_obs_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(pong_op, 0xA);
        assert_eq!(pong_body, b"hi");
        assert_eq!(close_op, 0x8);
        assert_eq!(close_body, 1007_u16.to_be_bytes());
    }

    #[test]
    fn wss_handshake_uses_additional_trust_anchor_host_mapping_and_sec_fetch_headers() {
        struct SecFetchCallback {
            seen_tx: std_mpsc::Sender<(String, String, String)>,
        }
        impl Callback for SecFetchCallback {
            fn on_request(
                self,
                request: &ServerRequest,
                response: ServerResponse,
            ) -> Result<ServerResponse, ErrorResponse> {
                let get = |name: &str| {
                    request
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned()
                };
                let _ = self.seen_tx.send((
                    get("sec-fetch-dest"),
                    get("sec-fetch-mode"),
                    get("sec-fetch-site"),
                ));
                Ok(response)
            }
        }

        let certs_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../third_party/wpt/tools/certs");
        let ca = std::fs::read(certs_dir.join("cacert.pem")).unwrap();
        let leaf = std::fs::read(certs_dir.join("web-platform.test.pem")).unwrap();
        let key = std::fs::read(certs_dir.join("web-platform.test.key")).unwrap();
        let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&leaf)
            .map(|c| c.unwrap())
            .collect();
        let key = PrivateKeyDer::from_pem_slice(&key).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

        let mut params = NetworkContextParams {
            host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
            ..Default::default()
        };
        params.add_trust_anchors_pem(&ca).unwrap();
        let network = NetworkContext::start(params).unwrap();

        let (port_tx, port_rx) = std_mpsc::channel();
        let (seen_tx, seen_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = port_tx.send(listener.local_addr().unwrap().port());
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tls, SecFetchCallback { seen_tx })
                .await
                .unwrap();
            if let Some(Ok(Message::Text(text))) = ws.next().await {
                let _ = ws.send(Message::Text(text)).await;
            }
        });
        let port = port_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse("https://web-platform.test:8443/")
            .unwrap()
            .origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 5,
                url: Url::parse(&format!("wss://web-platform.test:{port}/secure")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            (
                "websocket".to_owned(),
                "websocket".to_owned(),
                "same-site".to_owned(),
            )
        );
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { .. }
        ));
        assert!(handle.try_send_chunk(
            WebSocketMessageKind::Text,
            true,
            true,
            Bytes::from_static(b"tls-ok"),
        ));
        loop {
            if let WebSocketClientEvent::MessageChunk { data, .. } =
                ev_rx.recv_timeout(Duration::from_secs(5)).unwrap()
            {
                assert_eq!(data.into_bytes().as_ref(), b"tls-ok");
                break;
            }
        }
        handle.abort();
    }

    #[test]
    fn ws_serializes_concurrent_handshakes_per_host() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (first_accepted_tx, first_accepted_rx) = std_mpsc::channel();
        let (second_accepted_tx, second_accepted_rx) = std_mpsc::channel();
        let (release_first_tx, release_first_rx) = tokio::sync::oneshot::channel::<()>();

        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());

            let (tcp1, _) = listener.accept().await.unwrap();
            let _ = first_accepted_tx.send(());
            tokio::spawn(async move {
                let _ = release_first_rx.await;
                let mut ws1 = tokio_tungstenite::accept_async(tcp1).await.unwrap();
                let _ = ws1.next().await;
            });

            let (tcp2, _) = listener.accept().await.unwrap();
            let _ = second_accepted_tx.send(());
            let mut ws2 = tokio_tungstenite::accept_async(tcp2).await.unwrap();
            let _ = ws2.next().await;
        });

        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let open = |id: u64| {
            let (tx, rx) = std_mpsc::channel();
            let handle = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id: id,
                    url: Url::parse(&format!("ws://{addr}/s{id}")).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin.clone()),
                    trusted: TrustedParams::default(),
                },
                Box::new(move |ev| {
                    let _ = tx.send(ev);
                }),
            );
            (handle, rx)
        };

        let (h1, rx1) = open(11);
        first_accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let (h2, rx2) = open(12);
        let (h3, _rx3) = open(13);
        h3.abort();
        assert!(
            second_accepted_rx
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "second handshake to the same host:port must wait for the first to finish"
        );
        let _ = release_first_tx.send(());
        assert!(matches!(
            rx1.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { socket_id: 11, .. }
        ));
        second_accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(
            rx2.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { socket_id: 12, .. }
        ));
        h1.abort();
        h2.abort();
    }

    /// What a sink is told: each event, and `None` for `aborted`.
    struct Recorder(std_mpsc::Sender<Option<WebSocketClientEvent>>);

    impl WebSocketEvents for Recorder {
        fn event(&mut self, event: WebSocketClientEvent) {
            let _ = self.0.send(Some(event));
        }

        fn aborted(&mut self) {
            let _ = self.0.send(None);
        }
    }

    /// A connection its owner aborts, or lets go of, once open ends
    /// without its `Closed`, and its sink is told so (no one waits for the
    /// rest); one aborted in its handshake ends with a failed `Closed`, and
    /// isn't told it was aborted. Then the sink goes: nothing follows.
    #[test]
    fn ws_aborted_after_open_tells_its_sink() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            for _ in 0..2 {
                let (tcp, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                    while let Some(Ok(_)) = ws.next().await {}
                });
            }
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            while tcp.read(&mut buf).await.is_ok_and(|read| read > 0) {}
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let connect = |socket_id| {
            let (tx, rx) = std_mpsc::channel();
            let handle = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id,
                    url: Url::parse(&format!("ws://{addr}/")).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin.clone()),
                    trusted: TrustedParams::default(),
                },
                Box::new(Recorder(tx)),
            );
            (handle, rx)
        };
        let next = |rx: &std_mpsc::Receiver<_>| rx.recv_timeout(Duration::from_secs(5));

        let (aborted, rx) = connect(1);
        assert!(matches!(
            next(&rx),
            Ok(Some(WebSocketClientEvent::Opened { .. }))
        ));
        aborted.abort();
        assert!(matches!(next(&rx), Ok(None)));
        assert!(matches!(
            next(&rx),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ));

        let (dropped, rx) = connect(2);
        assert!(matches!(
            next(&rx),
            Ok(Some(WebSocketClientEvent::Opened { .. }))
        ));
        drop(dropped);
        assert!(matches!(next(&rx), Ok(None)));
        assert!(matches!(
            next(&rx),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ));

        let (handshaking, rx) = connect(3);
        handshaking.abort();
        assert!(matches!(
            next(&rx),
            Ok(Some(WebSocketClientEvent::Closed {
                socket_id: 3,
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            }))
        ));
        assert!(matches!(
            next(&rx),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
