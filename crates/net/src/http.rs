//! The HTTP transport: one request out, one response back, over TCP
//! (HTTP/1.1 or HTTP/2), timed. The only module that knows about reqwest
//! (and hyper, under it).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::error::Error as _;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use ipc::TimeTicks;
use protocol::network::{CacheState, LoadTiming, NetError, NetErrorCode, TimeSpan};
use url::Url;

use crate::NetworkContextParams;
use crate::blocked_loopback::BlockedLoopbackPorts;
use crate::content_encoding;
use crate::cookies::Time;
use crate::host_mapping::{HostMapping, HostMappingRules};
use crate::http_cache;
use crate::http_cache::body::{ReadFailure, StoredBody};
use crate::http_cache::headers;
use crate::http_cache::partial::PartialBody;
use crate::request_groups::{GroupKey, MAX_REQUESTS_PER_GROUP, RequestGroups, RequestSlot};

/// Default idle read timeout applied to response headers and non-EventSource
/// response body chunks (long-lived `EventSource` streams waive body idle
/// timeouts while still enforcing connect and header timeouts).
pub(crate) const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Request body passed into [`HttpTransport::send`].
pub(crate) type OutgoingBody<'a> = &'a crate::blob_source::UploadBody;

/// A response as the wire gave it, before `URLLoader` looks at it: its
/// head, and its body to come.
pub(crate) struct RawResponse {
    pub(crate) status: u16,
    /// The status's canonical reason phrase (reqwest keeps no other), or ""
    /// over HTTP/2.
    pub(crate) status_text: String,
    /// Names lowercase, in order.
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: HttpBody,
    /// Up to the head: `response_end` is when it came.
    pub(crate) timing: LoadTiming,
    pub(crate) remote_address: Option<SocketAddr>,
    /// `http/1.1`, `h2`... (`ResourceResponse::protocol`).
    pub(crate) protocol: &'static str,
    /// The bytes the head took on the wire.
    pub(crate) encoded_headers_length: u64,
    /// Whether the HTTP cache answered it from a stored response, not the
    /// network, and how (`HttpResponseInfo::was_cached`).
    pub(crate) cache_state: CacheState,
    /// Until when it may be used again without asking its server
    /// (`ResponseHead::fresh_until`); none if it isn't to be kept.
    pub(crate) fresh_until: Option<Time>,
}

impl RawResponse {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// What a request says it takes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Accept {
    /// `Accept`, unless its headers have one.
    pub(crate) types: &'static str,
    /// `Accept-Encoding`, unless it is for a range.
    pub(crate) codings: &'static str,
}

/// Cheap to clone: reqwest's client is shared behind it, and so is its
/// connection pool.
#[derive(Clone)]
pub(crate) struct HttpTransport {
    client: Result<reqwest::Client, String>,
    /// The rules the client's resolver has, for the hosts it is never
    /// asked about.
    rules: HostMappingRules,
    /// Shared loopback port blocklist checked before cache lookup, on literal
    /// IPs, and after DNS resolution.
    blocked_loopback: BlockedLoopbackPorts,
    /// How many requests each server has at a time.
    groups: Arc<RequestGroups>,
}

impl HttpTransport {
    pub(crate) fn new(
        params: &NetworkContextParams,
        blocked_loopback: BlockedLoopbackPorts,
        groups: Arc<RequestGroups>,
    ) -> Self {
        let mut builder = reqwest::Client::builder()
            // `URLLoader` follows redirects itself.
            .redirect(reqwest::redirect::Policy::none())
            // A header line that isn't one (a control character in its
            // value, no colon) is left out, not the whole response: Chromium
            // takes it, as its `HttpResponseHeaders` are lenient, and its
            // users (cookies) refuse what they can't use.
            .http1_ignore_invalid_headers_in_responses(true)
            .connect_timeout(Duration::from_secs(30))
            // Each of a group's requests holds a connection at most, so its
            // connections in use are as many as its turns; as many idle,
            // for its next requests.
            .pool_max_idle_per_host(MAX_REQUESTS_PER_GROUP);
        if !params.user_agent.is_empty() {
            builder = builder.user_agent(params.user_agent.as_str());
        }
        // machopo's own resolver, a layer around reqwest's connector, and TLS
        // settings that say when TLS starts, all to time what opening a
        // connection takes; the resolver also maps hosts by the rules, if
        // there are any. Another layer tells the request's group whether its
        // server speaks HTTP/2.
        builder = builder
            .dns_resolver(Arc::new(MappedHostResolver {
                rules: params.host_resolver_rules.clone(),
                blocked_loopback: blocked_loopback.clone(),
            }))
            .connector_layer(ConnectTiming)
            .connector_layer(LearnHttp2);
        let tls = crate::tls::client_config(
            &params.additional_trust_anchors,
            &[b"h2".as_slice(), b"http/1.1"],
        );
        let client = tls
            .and_then(|mut tls| {
                tls.resumption = crate::tls::resumption_telling_of_handshakes(|| {
                    record(|connecting| connecting.ssl_start = Some(TimeTicks::now()));
                });
                builder
                    .tls_backend_preconfigured(tls)
                    .build()
                    .map_err(|e| e.to_string())
            })
            .inspect_err(|error| tracing::error!(%error, "can't set up the HTTP client"));
        Self {
            client,
            rules: params.host_resolver_rules.clone(),
            blocked_loopback,
            groups,
        }
    }

    /// Early check for literal loopback/unspecified IPs and `localhost` /
    /// `*.localhost` on a blocked port before HTTP cache lookup.
    pub(crate) fn blocks_url_host(&self, url: &Url) -> bool {
        self.blocked_loopback.blocks_url_host(url)
    }

    /// Builds a `reqwest::Request` mirroring [`Self::send`] parameters so a
    /// pooled keep-alive close retry can reconstruct an immutable streaming
    /// [`crate::blob_source::UploadBody`] without buffering it.
    fn build_request(
        client: &reqwest::Client,
        method: reqwest::Method,
        url: &Url,
        accept: Accept,
        headers: &[(String, String)],
        body: Option<OutgoingBody<'_>>,
    ) -> reqwest::RequestBuilder {
        let empty_body = matches!(method, reqwest::Method::POST | reqwest::Method::PUT);
        let mut request = client.request(method, url.as_str());
        match body {
            // Bytes at hand go as they are, not copied, and in one piece
            // with the head, as a stream's first piece may not.
            Some(upload) if let Some(bytes) = upload.single_bytes() => {
                request = request.body(bytes.clone());
            }
            Some(upload) if !upload.is_empty() => {
                request = request
                    .header(reqwest::header::CONTENT_LENGTH, upload.len().to_string())
                    .body(reqwest::Body::wrap(upload.stream()));
            }
            // Hyper omits `Content-Length` for an empty body (`None` or
            // `Some(&[])`). Per Fetch §4.5 ("HTTP-network-or-cache fetch"),
            // explicit empty bodies (`send("")`) and bodiless `POST`/`PUT`
            // carry `Content-Length: 0`.
            Some(_) | None if body.is_some() || empty_body => {
                request = request
                    .header(reqwest::header::CONTENT_LENGTH, "0")
                    .body(Vec::new());
            }
            Some(_) | None => {}
        }
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("accept"))
        {
            request = request.header(reqwest::header::ACCEPT, accept.types);
        }
        // The codings the body may come in, which `net` undoes; none for a
        // range (`URLRequestHttpJob::AddExtraHeaders`: a server could
        // compress just the range).
        let ranged = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("range"));
        request = request.header(
            reqwest::header::ACCEPT_ENCODING,
            if ranged {
                content_encoding::IDENTITY
            } else {
                accept.codings
            },
        );
        for (name, value) in headers {
            // A `ByteString`: each character a byte.
            let value: Vec<u8> = value.chars().map(|c| c as u8).collect();
            request = request.header(name.as_str(), value);
        }
        request
    }

    /// what `accept` says, and `body`. A `POST` or
    /// `PUT` without a body says `Content-Length: 0` (Fetch's
    /// "HTTP-network-or-cache fetch"). Answers once the response's head has
    /// come; its body comes as it is read. It goes out once its group
    /// (its server) has a turn, which its body holds till its end.
    pub(crate) async fn send(
        &self,
        method: &str,
        url: &Url,
        accept: Accept,
        headers: &[(String, String)],
        body: Option<OutgoingBody<'_>>,
        body_read_timeout: Option<Duration>,
    ) -> Result<RawResponse, NetError> {
        let client = self
            .client
            .as_ref()
            .map_err(|e| NetError::new(NetErrorCode::Failed, e.clone()))?;
        // A host written as an address is never resolved, so the resolver's
        // rules don't see it: one they map to nothing is refused here, as a
        // name is there (Chromium's rules take either). With `MAP *
        // ^NOTFOUND` nothing is connected to at all.
        if let Some(host) = url.host_str()
            && self.rules.map(host) == Some(HostMapping::NotFound)
        {
            return Err(NetError::new(
                NetErrorCode::NameNotResolved,
                format!("{host}: not found (host mapping rules)"),
            ));
        }
        // Literal IP hosts bypass `MappedHostResolver` in reqwest/hyper; check
        // blocked loopback ports explicitly before connecting.
        if self.blocked_loopback.blocks_literal_ip(url) {
            return Err(NetError::new(
                NetErrorCode::BlockedByClient,
                format!("{url}: blocked loopback port"),
            ));
        }
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| NetError::new(NetErrorCode::Failed, format!("{method}: {e}")))?;
        let request_start = TimeTicks::now();
        // Waited for before reqwest has the request, so its timeouts don't
        // count the wait (Chromium's `ConnectJob` starts as its socket has
        // a place in the pool). A request sent again holds the same turn.
        let key = GroupKey::of(url);
        let slot = match &key {
            Some(key) => Some(self.groups.acquire(key.clone()).await),
            None => None,
        };
        let turn = TimeTicks::now();
        let group = key.clone().map(|key| (self.groups.clone(), key));
        let initial_connecting = Connecting {
            target_port: url.port_or_known_default(),
            ..Connecting::default()
        };
        let (response, connecting) = GROUP
            .scope(
                group,
                CONNECTING.scope(RefCell::new(initial_connecting), async {
                    loop {
                        let request =
                            Self::build_request(client, method.clone(), url, accept, headers, body);
                        let response = match tokio::time::timeout(
                            DEFAULT_READ_TIMEOUT,
                            request.send(),
                        )
                        .await
                        {
                            Ok(response) => response,
                            Err(_) => {
                                return Err(NetError::new(
                                    NetErrorCode::TimedOut,
                                    format!("{url}: timed out waiting for response headers"),
                                ));
                            }
                        };
                        let used = match &response {
                            Ok(response) => local_address(response.extensions()),
                            Err(err) => error_connection(err),
                        };
                        let connecting = CONNECTING
                            .with(|connecting| *connecting.borrow())
                            .on_connection(used);
                        // A connection kept alive that the server closed as the
                        // request went out on it: sent again, on another from
                        // the pool (which may be closing too) or a new one
                        // (Chromium's `HttpNetworkTransaction::
                        // ShouldResendRequest`: a reused connection, no head
                        // yet). One the request opened itself isn't: the
                        // server closed it on purpose. So it ends, as
                        // Chromium's does, once the pool runs out of the
                        // connections it kept alive (each that failed is
                        // dropped). Rebuilding re-opens immutable `UploadBody`
                        // streams cleanly without buffering bytes in memory.
                        //
                        // Or one whose answer's head couldn't be read: bytes
                        // a server left on the connection after an answer
                        // with no body (a body sent with a `304`) came
                        // first. hyper closes such a connection only once
                        // it sits idle, and a request waiting for its
                        // group's turn takes it back at once (Chromium
                        // doesn't reuse it: `HttpStreamParser::
                        // CanReuseConnection`). The server read this
                        // request and answered, so only a safe method's
                        // goes out again.
                        match response {
                            Err(err)
                                if connecting.connect.is_none()
                                    && (closed_before_answering(&err)
                                        || (method.is_safe() && unreadable_head(&err))) =>
                            {
                                tracing::debug!(%url, error = %error_chain(&err), "sent again");
                            }
                            response => break Ok((response, connecting)),
                        }
                    }
                }),
            )
            .await?;
        let response = response.map_err(|e| net_error(url, &e))?;
        // The response says too: it may have come on a connection whose
        // handshake was before the group was forgotten, or told no group.
        if let Some(key) = &key {
            self.groups
                .learn(key, response.version() == reqwest::Version::HTTP_2);
        }
        let receive_headers_end = TimeTicks::now();
        let remote_address = response.remote_addr();
        let protocol = protocol_name(response.version());
        let status = response.status().as_u16();
        // HTTP/2 and later have no reason phrase. For HTTP/1.x, hyper attaches
        // `ReasonPhrase` when the wire phrase differs from the status code's
        // canonical one (including an empty phrase); decode bytes isomorphically.
        let status_text = if response.version() >= reqwest::Version::HTTP_2 {
            String::new()
        } else if let Some(phrase) = response.extensions().get::<hyper::ext::ReasonPhrase>() {
            phrase.as_bytes().iter().map(|&b| char::from(b)).collect()
        } else {
            response
                .status()
                .canonical_reason()
                .unwrap_or_default()
                .to_owned()
        };
        // HTTP/1 with neither a length nor chunks: the body ends where the
        // connection does.
        let close_delimited = response.version() <= reqwest::Version::HTTP_11
            && !response
                .headers()
                .contains_key(reqwest::header::CONTENT_LENGTH)
            && !response
                .headers()
                .contains_key(reqwest::header::TRANSFER_ENCODING);
        // Fetch's "isomorphic decode": each byte a character, as script
        // reads a header's value (a `ByteString`).
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.as_bytes().iter().map(|&b| char::from(b)).collect(),
                )
            })
            .collect();
        let decoder =
            content_encoding::Decoder::new(headers_value(&headers, "content-encoding").as_deref());
        let wire_length = response.content_length();
        let body = HttpBody {
            source: Some(Source::Wire(Wire {
                response,
                _turn: slot,
                close_delimited,
                read_timeout: body_read_timeout,
            })),
            url: url.clone(),
            decoder,
            wire_length,
            encoded_length: 0,
            recorder: None,
            ahead: VecDeque::new(),
        };
        let encoded_headers_length = head_length(&status_text, &headers);
        let (dns, connect, ssl_start) = connection_timing(connecting);
        let timing = LoadTiming {
            request_start,
            dns,
            connect,
            ssl_start,
            send_start: connect.map_or(turn, |connect| connect.end),
            receive_headers_end,
            response_end: receive_headers_end,
        };
        let response_time = Time::now();
        let took = receive_headers_end.saturating_since(request_start);
        let took = i64::try_from(took.as_micros()).unwrap_or(i64::MAX);
        let request_time = response_time.saturating_add_micros(took.saturating_neg());
        let fresh_until = headers::fresh_until(status, &headers, request_time, response_time);
        Ok(RawResponse {
            status,
            status_text,
            headers,
            body,
            timing,
            remote_address,
            protocol,
            encoded_headers_length,
            cache_state: CacheState::NotCached,
            fresh_until,
        })
    }
}

/// A response's body, read from the wire a piece at a time as it comes,
/// its codings undone (`HttpStreamParser::ReadResponseBody`, then the
/// `SourceStream`s). Dropping it before its end closes the connection
/// (HTTP/1) or the stream (HTTP/2): a preflight's and a redirect's aren't
/// read. One the HTTP cache answers has the body it stored instead, still
/// in its codings, which it undoes the same way.
pub(crate) struct HttpBody {
    /// Until the body is over.
    source: Option<Source>,
    url: Url,
    decoder: content_encoding::Decoder,
    /// How many bytes it takes on the wire, before decoding, if that is
    /// known ahead (`Content-Length`, or a stored body's).
    wire_length: Option<u64>,
    /// How many bytes came on the wire so far, before decoding.
    encoded_length: u64,
    /// What keeps the pieces as they come, for the HTTP cache.
    recorder: Option<http_cache::Recorder>,
    /// What came before it was asked for, still in its codings, and how it
    /// ended, if it did.
    ahead: VecDeque<Result<Option<Bytes>, NetError>>,
}

enum Source {
    Wire(Wire),
    Stored(StoredBody),
    /// Some of it stored, the rest from the wire.
    Partial(Box<PartialBody>),
}

/// A body as the wire has it, not decoded.
pub(crate) struct Wire {
    response: reqwest::Response,
    /// The turn of its group it holds: given back with the response, at the
    /// body's end or as the body is dropped, as hyper gives its connection
    /// back or closes it.
    _turn: Option<RequestSlot>,
    /// HTTP/1 with neither a length nor chunks: the body ends where the
    /// connection does.
    close_delimited: bool,
    /// Per-chunk idle read timeout (`None` for long-lived `EventSource` streams).
    read_timeout: Option<Duration>,
}

impl Wire {
    /// The next piece of `url`'s body; none once it is over.
    pub(crate) async fn next(&mut self, url: &Url) -> Result<Option<Bytes>, NetError> {
        let next = match self.read_timeout {
            Some(limit) => match tokio::time::timeout(limit, self.response.chunk()).await {
                Ok(result) => result,
                Err(_) => {
                    return Err(NetError::new(
                        NetErrorCode::TimedOut,
                        format!("{url}: timed out reading response body"),
                    ));
                }
            },
            None => self.response.chunk().await,
        };
        match next {
            Ok(chunk) => Ok(chunk),
            // Servers that end such a body by closing the connection
            // without TLS's close_notify (Python's `ssl`, so wptserve)
            // are common; Chromium takes the body as complete, and so
            // do we. A body with a length still has to have all of it.
            Err(e) if self.close_delimited && is_unexpected_eof(&e) => Ok(None),
            Err(e) => Err(net_error(url, &e)),
        }
    }
}

impl HttpBody {
    /// A stored body, as it came on the wire, in `content_encoding`.
    pub(crate) fn stored(url: Url, body: StoredBody, content_encoding: Option<&str>) -> Self {
        let wire_length = Some(body.length());
        Self {
            source: Some(Source::Stored(body)),
            url,
            decoder: content_encoding::Decoder::new(content_encoding),
            wire_length,
            encoded_length: 0,
            recorder: None,
            ahead: VecDeque::new(),
        }
    }

    /// A body only some of which is stored: in no coding.
    pub(crate) fn partial(url: Url, body: PartialBody) -> Self {
        let wire_length = Some(body.length());
        Self {
            source: Some(Source::Partial(Box::new(body))),
            url,
            decoder: content_encoding::Decoder::new(None),
            wire_length,
            encoded_length: 0,
            recorder: None,
            ahead: VecDeque::new(),
        }
    }

    /// The wire it comes on, to be read as it is; none if it is over, or
    /// stored.
    pub(crate) fn into_wire(self) -> Option<Wire> {
        match self.source? {
            Source::Wire(wire) => Some(wire),
            Source::Stored(_) | Source::Partial(_) => None,
        }
    }

    /// Has each piece kept by `recorder` as it comes, and told once it is
    /// all there.
    pub(crate) fn record(&mut self, recorder: http_cache::Recorder) {
        self.recorder = Some(recorder);
    }

    /// The rest won't be read (a redirect's): what was kept so far is all
    /// of it (`HttpTransaction::DoneReading`).
    pub(crate) fn done_reading(&mut self) {
        if let Some(recorder) = self.recorder.take() {
            recorder.finish();
        }
    }

    /// The next piece of the body, decoded; `None` once it is over.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, NetError> {
        loop {
            let chunk = match self.ahead.pop_front() {
                Some(read) => read?,
                None if self.source.is_none() => return Ok(None),
                None => self.read().await?,
            };
            let is_over = chunk.is_none();
            let decoded = match chunk {
                Some(chunk) => self.decoder.push(chunk),
                None => self.decoder.finish(),
            };
            let decoded = decoded.map_err(|e| {
                self.source = None;
                self.ahead.clear();
                NetError::new(
                    NetErrorCode::ContentDecodingFailed,
                    format!("{}: {e}", self.url),
                )
            })?;
            if is_over {
                self.source = None;
                self.done_reading();
            }
            if !decoded.is_empty() {
                return Ok(Some(decoded));
            }
        }
    }

    /// The next piece as the wire has it, kept for the HTTP cache; `None`
    /// at its end. Given up on, it loses nothing: what comes, comes next
    /// time.
    async fn read(&mut self) -> Result<Option<Bytes>, NetError> {
        let chunk = match &mut self.source {
            None => return Ok(None),
            Some(Source::Wire(wire)) => {
                let chunk = wire.next(&self.url).await;
                if let Ok(Some(chunk)) = &chunk {
                    self.encoded_length = self
                        .encoded_length
                        .saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
                }
                chunk
            }
            // A stored body didn't come over the network.
            Some(Source::Stored(body)) => body.next().await.map_err(|ReadFailure| {
                NetError::new(
                    NetErrorCode::Failed,
                    format!("{}: the HTTP cache couldn't read the body on", self.url),
                )
            }),
            Some(Source::Partial(body)) => {
                let chunk = body.next().await;
                self.encoded_length = body.received();
                chunk
            }
        };
        // Not all of it, if it fails: the recorder never finishes.
        let chunk = chunk.inspect_err(|_| self.source = None)?;
        if let (Some(chunk), Some(recorder)) = (&chunk, &mut self.recorder) {
            recorder.push(chunk);
        }
        Ok(chunk)
    }

    /// What to do while who reads the body has no room for more, never over:
    /// as long as another load waits for all of it to be in the HTTP cache,
    /// the rest of it is read, and kept until it is asked for. Else that one
    /// would wait as long as this one's reader likes, for ever if it wants
    /// no more of it (Chromium's `HttpCache::Writers` lets the later one
    /// read the wire on). A load that keeps others waiting has a short body,
    /// so there is never much of it here.
    pub(crate) async fn read_on_for_others(&mut self) -> Infallible {
        loop {
            std::future::poll_fn(|cx| self.poll_awaited(cx)).await;
            let read = self.read().await;
            if !matches!(read, Ok(Some(_))) {
                // Over, or failed: either way the others are let go.
                self.source = None;
                match read {
                    Ok(_) => self.done_reading(),
                    Err(_) => self.recorder = None,
                }
            }
            self.ahead.push_back(read);
        }
    }

    /// Ready while another load waits for all of the body to be here; never
    /// if none does.
    fn poll_awaited(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match (&self.source, &self.recorder) {
            (Some(Source::Wire(_)), Some(recorder)) => recorder.poll_awaited(cx),
            (Some(Source::Partial(body)), _) => body.poll_awaited(cx),
            _ => Poll::Pending,
        }
    }

    /// The bytes the body took on the wire so far (before `Content-Encoding`
    /// was undone): all of them, once it is over; none for a stored one.
    pub(crate) fn encoded_length(&self) -> u64 {
        self.encoded_length
    }

    /// How long the body is on the wire, if that is known ahead.
    pub(crate) fn wire_length(&self) -> Option<u64> {
        self.wire_length
    }

    /// How long the body will be once decoded, if that is known ahead:
    /// its length on the wire, when nothing is to decode (a coded body's
    /// `Content-Length` is the coded length, which says nothing of it).
    pub(crate) fn expected_len(&self) -> Option<u64> {
        if self.decoder.decodes() {
            return None;
        }
        self.wire_length
    }
}

/// The value of header `name` (lowercase), the values of every such header
/// joined with ", ".
pub(crate) fn headers_value(headers: &[(String, String)], name: &str) -> Option<String> {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// How many bytes a response's head takes as HTTP/1 writes it: the status
/// line, each header's line and the blank line.
fn head_length(status_text: &str, headers: &[(String, String)]) -> u64 {
    // "HTTP/1.1 200 OK\r\n", each "name: value\r\n", and the final "\r\n".
    // `status_text` is isomorphic-decoded Latin-1: one `char` per wire byte.
    let status_line = "HTTP/1.1 200 \r\n"
        .len()
        .saturating_add(status_text.chars().count());
    let lines = headers
        .iter()
        .map(|(name, value)| name.len().saturating_add(value.len()).saturating_add(4))
        .fold(status_line.saturating_add(2), usize::saturating_add);
    u64::try_from(lines).unwrap_or(u64::MAX)
}

/// What opening a connection took, for the request that opened it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Connecting {
    dns: Option<TimeSpan>,
    connect: Option<TimeSpan>,
    /// When its TLS handshake started, if it has one.
    ssl_start: Option<TimeTicks>,
    target_port: Option<u16>,
    /// The local address of the connection opened: which one it is.
    opened: Option<SocketAddr>,
}

impl Connecting {
    /// What of this is the request's, which went out on the connection
    /// whose local address is `used`: nothing of a connection if it isn't
    /// the one opened (the port asked for is the request's own).
    /// hyper-util races the connection it opens for a request with the
    /// pool, and once one comes back idle there the request takes it,
    /// leaving the new one to finish in the background, which it may do
    /// after its connector (and so this record) is done: its handshake is
    /// still to come. Either address unknown, it is taken for the one.
    fn on_connection(self, used: Option<SocketAddr>) -> Self {
        match (used, self.opened) {
            (Some(used), Some(opened)) if used != opened => Self {
                target_port: self.target_port,
                ..Self::default()
            },
            _ => self,
        }
    }
}

/// The local address of the connection whose `extensions` (a response's,
/// or a connection's) these are, as hyper-util's connector tells it.
fn local_address(extensions: &hyper::http::Extensions) -> Option<SocketAddr> {
    extensions
        .get::<hyper_util::client::legacy::connect::HttpInfo>()
        .map(hyper_util::client::legacy::connect::HttpInfo::local_addr)
}

/// The local address of the connection `err` came on, if it came on one
/// (hyper-util tells the connection a request failed on).
fn error_connection(err: &reqwest::Error) -> Option<SocketAddr> {
    let mut source = err.source();
    while let Some(e) = source {
        if let Some(connected) = e
            .downcast_ref::<hyper_util::client::legacy::Error>()
            .and_then(hyper_util::client::legacy::Error::connect_info)
        {
            let mut extensions = hyper::http::Extensions::new();
            connected.get_extras(&mut extensions);
            return local_address(&extensions);
        }
        source = next_source(e);
    }
    None
}

tokio::task_local! {
    /// The group of the request this task sends, if its URL has one: the
    /// connections opened for it tell the group the HTTP their server
    /// speaks. hyper-util opens them in the request's task, as below.
    static GROUP: Option<(Arc<RequestGroups>, GroupKey)>;

    /// The `Connecting` of the request this task sends. hyper-util opens
    /// a new connection in the task of the request that asked for it, so
    /// the resolver and the connector layer record into that request's;
    /// a connection it finishes in the background (the request went out
    /// on one that came back idle first) records nowhere, unless its
    /// connector was done first (`Connecting::on_connection`).
    static CONNECTING: RefCell<Connecting>;
}

/// Records into the `Connecting` of the request this task sends, if any.
fn record(f: impl FnOnce(&mut Connecting)) {
    let _ = CONNECTING.try_with(|connecting| f(&mut connecting.borrow_mut()));
}

/// What a request reports of opening its connection: nothing unless it
/// opened the one it went out on. A lookup without a connection was for a
/// connection it didn't use (one finished in the background), so it isn't
/// the request's either. The connection is timed from where resolving
/// ended: the connector resolves before it connects.
fn connection_timing(
    connecting: Connecting,
) -> (Option<TimeSpan>, Option<TimeSpan>, Option<TimeTicks>) {
    let Some(connect) = connecting.connect else {
        return (None, None, None);
    };
    let start = connecting.dns.map_or(connect.start, |dns| dns.end);
    (
        connecting.dns,
        Some(TimeSpan {
            start,
            end: connect.end,
        }),
        connecting.ssl_start,
    )
}

/// `ResourceResponse::protocol` for an HTTP version, as Chromium's
/// `HttpConnectionInfoToString` names them.
fn protocol_name(version: reqwest::Version) -> &'static str {
    match version {
        reqwest::Version::HTTP_09 => "http/0.9",
        reqwest::Version::HTTP_10 => "http/1.0",
        reqwest::Version::HTTP_2 => "h2",
        reqwest::Version::HTTP_3 => "h3",
        _ => "http/1.1",
    }
}

/// A layer around reqwest's connector (which resolves, connects and does
/// TLS) that times each connection it opens.
#[derive(Clone)]
struct ConnectTiming;

impl<S> tower_layer::Layer<S> for ConnectTiming {
    type Service = TimedConnect<S>;

    fn layer(&self, inner: S) -> Self::Service {
        TimedConnect(inner)
    }
}

#[derive(Clone)]
struct TimedConnect<S>(S);

impl<S, R> tower_service::Service<R> for TimedConnect<S>
where
    S: tower_service::Service<R>,
    S::Future: Send + 'static,
    S::Response: hyper_util::client::legacy::connect::Connection + Send,
    S::Error: Send,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: R) -> Self::Future {
        let start = TimeTicks::now();
        let connecting = self.0.call(request);
        Box::pin(async move {
            use hyper_util::client::legacy::connect::Connection as _;
            let connection = connecting.await?;
            let end = TimeTicks::now();
            let mut extensions = hyper::http::Extensions::new();
            connection.connected().get_extras(&mut extensions);
            let opened = local_address(&extensions);
            record(|connecting| {
                connecting.connect = Some(TimeSpan { start, end });
                connecting.opened = opened;
            });
            Ok(connection)
        })
    }
}

/// A layer around reqwest's connector that tells the group of the
/// request a connection opens for whether its server speaks HTTP/2, as
/// its handshake (ALPN) says: its requests then go out without waiting
/// for a turn (Chromium's `SpdySessionPool` records it in
/// `HttpServerProperties`). One opened for no request's task (none does
/// today) tells nothing: the response says, a little later.
///
/// The requests it lets go find the connection in hyper-util's pool, not
/// opening one each: hyper-util's HTTP/2 handshake only writes, so the
/// connection is pooled in the same poll as this layer's future ends, and
/// they run after it on the network thread.
#[derive(Clone)]
struct LearnHttp2;

impl<S> tower_layer::Layer<S> for LearnHttp2 {
    type Service = LearningConnect<S>;

    fn layer(&self, inner: S) -> Self::Service {
        LearningConnect(inner)
    }
}

#[derive(Clone)]
struct LearningConnect<S>(S);

impl<S, R> tower_service::Service<R> for LearningConnect<S>
where
    S: tower_service::Service<R>,
    S::Future: Send + 'static,
    S::Response: hyper_util::client::legacy::connect::Connection + Send,
    S::Error: Send,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: R) -> Self::Future {
        use hyper_util::client::legacy::connect::Connection as _;
        // Read now, in the request's task: the connection may finish
        // opening in another, once the request went out on one that came
        // back idle first.
        let group = GROUP.try_with(Clone::clone).ok().flatten();
        let connecting = self.0.call(request);
        Box::pin(async move {
            let connection = connecting.await?;
            if let Some((groups, key)) = group {
                groups.learn(&key, connection.connected().is_negotiated_h2());
            }
            Ok(connection)
        })
    }
}

/// Whether the connection ended, or was reset, before the response's head
/// came (Chromium's `ERR_EMPTY_RESPONSE`, `ERR_CONNECTION_CLOSED`,
/// `ERR_CONNECTION_RESET`, `ERR_CONNECTION_ABORTED` and
/// `ERR_SOCKET_NOT_CONNECTED`, which `HandleIOError` sends again on a
/// reused connection). A server may close a connection it kept alive at
/// any time, without saying so (wptserve does after a response without a
/// length), while the client's pool still holds it.
/// Whether `err` is an answer whose head hyper couldn't read.
fn unreadable_head(err: &reqwest::Error) -> bool {
    let mut source = err.source();
    while let Some(e) = source {
        if e.downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_parse)
        {
            return true;
        }
        source = next_source(e);
    }
    false
}

fn closed_before_answering(err: &reqwest::Error) -> bool {
    if err.is_timeout() || err.is_connect() {
        return false;
    }
    let mut source = err.source();
    while let Some(e) = source {
        if e.downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_incomplete_message)
        {
            return true;
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind as K;
            if matches!(
                io.kind(),
                K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe | K::NotConnected
            ) {
                return true;
            }
        }
        source = next_source(e);
    }
    false
}

/// Whether the connection ended without TLS's close_notify (rustls reports
/// it as an `UnexpectedEof`).
fn is_unexpected_eof(err: &reqwest::Error) -> bool {
    let mut source = err.source();
    while let Some(e) = source {
        if e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::UnexpectedEof)
        {
            return true;
        }
        source = next_source(e);
    }
    false
}

/// Marker error returned by [`MappedHostResolver`] when a domain resolves to a
/// loopback or unspecified address on a blocked port so [`code_from_sources`]
/// maps it to [`NetErrorCode::BlockedByClient`].
#[derive(Debug)]
struct BlockedLoopbackPortError {
    host: String,
    port: u16,
}

impl std::fmt::Display for BlockedLoopbackPortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: blocked loopback port", self.host, self.port)
    }
}

impl std::error::Error for BlockedLoopbackPortError {}

/// Chromium's `MappedHostResolver`: a host the rules map resolves to their
/// address, or fails; any other goes to the system, as reqwest's default
/// resolver would (`getaddrinfo` on a blocking thread). Each lookup is
/// timed for the request whose connection asked.
struct MappedHostResolver {
    rules: HostMappingRules,
    blocked_loopback: BlockedLoopbackPorts,
}

impl reqwest::dns::Resolve for MappedHostResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let mapping = self.rules.map(name.as_str());
        let host = name.as_str().to_owned();
        let blocked_loopback = self.blocked_loopback.clone();
        // Read target port synchronously while inside the request's
        // `CONNECTING` task-local scope in case the pool polls the returned
        // future on a background task.
        let target_port = CONNECTING
            .try_with(|connecting| connecting.borrow().target_port)
            .ok()
            .flatten();
        Box::pin(async move {
            let start = TimeTicks::now();
            // Port 0: the connector puts the URL's port on each address
            // (and on one a rule gave a port, if the URL names its own).
            let resolved: Vec<SocketAddr> = match mapping {
                Some(HostMapping::Address(address)) => vec![address],
                Some(HostMapping::NotFound) => {
                    return Err(format!("{host}: not found (host mapping rules)").into());
                }
                None => tokio::net::lookup_host((host.as_str(), 0)).await?.collect(),
            };
            // Either port may be the one connected to.
            let blocked = resolved.iter().find_map(|addr| {
                [Some(addr.port()), target_port]
                    .into_iter()
                    .flatten()
                    .find(|&port| blocked_loopback.blocks_ip_port(addr.ip(), port))
            });
            if let Some(port) = blocked {
                let err: Box<dyn std::error::Error + Send + Sync> =
                    Box::new(BlockedLoopbackPortError { host, port });
                return Err(err);
            }
            let addrs: reqwest::dns::Addrs = Box::new(resolved.into_iter());
            let end = TimeTicks::now();
            record(|connecting| connecting.dns = Some(TimeSpan { start, end }));
            Ok(addrs)
        })
    }
}

/// Maps reqwest's error to Chromium's code by looking down its source
/// chain: I/O errors by kind, rustls' certificate errors by variant, and
/// DNS failures by hyper-util's message (it has no error type for them).
fn net_error(url: &Url, err: &reqwest::Error) -> NetError {
    let detail = error_chain(err);
    let code = if err.is_timeout() {
        NetErrorCode::TimedOut
    } else if let Some(code) = code_from_sources(err) {
        code
    } else if detail.contains("dns error") {
        NetErrorCode::NameNotResolved
    } else if err.is_connect() {
        NetErrorCode::ConnectionFailed
    } else {
        NetErrorCode::Failed
    };
    NetError::new(code, format!("{url}: {detail}"))
}

fn code_from_sources(err: &reqwest::Error) -> Option<NetErrorCode> {
    let mut source = err.source();
    while let Some(e) = source {
        if e.downcast_ref::<BlockedLoopbackPortError>().is_some() {
            return Some(NetErrorCode::BlockedByClient);
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            match io.kind() {
                std::io::ErrorKind::ConnectionRefused => {
                    return Some(NetErrorCode::ConnectionRefused);
                }
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted => {
                    return Some(NetErrorCode::ConnectionReset);
                }
                std::io::ErrorKind::TimedOut => return Some(NetErrorCode::TimedOut),
                _ => {}
            }
        }
        if let Some(tls) = e.downcast_ref::<rustls::Error>() {
            return Some(tls_code(tls));
        }
        source = next_source(e);
    }
    None
}

/// The error under `err`. An `io::Error`'s `source()` skips the error it
/// wraps, and TLS errors come wrapped in two of them (hyper-util's around
/// tokio-rustls'), so for those it is the wrapped error itself.
fn next_source<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> Option<&'a (dyn std::error::Error + 'static)> {
    match err.downcast_ref::<std::io::Error>() {
        Some(io) => match io.get_ref() {
            Some(inner) => Some(inner),
            None => io.source(),
        },
        None => err.source(),
    }
}

fn tls_code(err: &rustls::Error) -> NetErrorCode {
    use rustls::CertificateError as C;
    match err {
        rustls::Error::InvalidCertificate(cert) => match cert {
            C::UnknownIssuer | C::BadSignature | C::UnhandledCriticalExtension => {
                NetErrorCode::CertAuthorityInvalid
            }
            C::Expired
            | C::ExpiredContext { .. }
            | C::NotValidYet
            | C::NotValidYetContext { .. } => NetErrorCode::CertDateInvalid,
            C::NotValidForName | C::NotValidForNameContext { .. } => {
                NetErrorCode::CertCommonNameInvalid
            }
            _ => NetErrorCode::CertInvalid,
        },
        _ => NetErrorCode::SslProtocolError,
    }
}

/// `a: b: c`, for logs and error pages.
fn error_chain(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(e) = source {
        let part = e.to_string();
        if !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = e.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that never has more.
    struct Silent;

    impl hyper::body::Body for Silent {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
            Poll::Pending
        }
    }

    #[test]
    fn a_request_opened_only_the_connection_it_went_out_on() {
        let origin = TimeTicks::now();
        let opened: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let other: SocketAddr = "127.0.0.1:50001".parse().unwrap();
        let connecting = Connecting {
            dns: Some(span(origin, 0, 1)),
            connect: Some(span(origin, 1, 2)),
            ssl_start: Some(origin),
            target_port: Some(8000),
            opened: Some(opened),
        };
        assert_eq!(connecting.on_connection(Some(opened)), connecting);
        assert_eq!(
            connecting.on_connection(Some(other)),
            Connecting {
                target_port: Some(8000),
                ..Connecting::default()
            },
            "it went out on one the pool gave it: the port it asked for is still its own"
        );
        assert_eq!(
            connecting.on_connection(None),
            connecting,
            "unknown, it is taken for the one"
        );
    }

    #[test]
    fn a_connection_is_known_by_its_local_address() {
        use crate::test_server::{Route, TestServer};
        let server = TestServer::start_keep_alive(
            [
                ("/a".to_owned(), Route::ok("text/plain", "a")),
                (
                    "/b".to_owned(),
                    Route::ok("text/plain", "b").with_stray_bytes_on_reused_connection(b"TEST"),
                ),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let client = reqwest::Client::builder()
                .no_proxy()
                .connector_layer(ConnectTiming)
                .build()
                .unwrap();
            let (first, connecting) = CONNECTING
                .scope(RefCell::new(Connecting::default()), async {
                    let response = client.get(server.url("/a")).send().await.unwrap();
                    (response, CONNECTING.with(|connecting| *connecting.borrow()))
                })
                .await;
            let first_connection = local_address(first.extensions());
            assert!(
                first_connection.is_some(),
                "a response tells its connection"
            );
            assert_eq!(connecting.opened, first_connection, "the one it opened");
            assert_eq!(first.text().await.unwrap(), "a");

            // The second goes out on the first's, and reads the stray bytes.
            let err = client.get(server.url("/b")).send().await.unwrap_err();
            assert!(unreadable_head(&err), "{}", error_chain(&err));
            assert_eq!(error_connection(&err), first_connection);
        });
    }

    #[test]
    fn a_body_gives_its_turn_back_as_reading_it_times_out() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let url = Url::parse("http://a.test/").unwrap();
            let key = GroupKey::of(&url).unwrap();
            let groups = Arc::new(RequestGroups::default());
            let slot = groups.acquire(key.clone()).await;
            let mut body = HttpBody {
                source: Some(Source::Wire(Wire {
                    response: reqwest::Response::from(hyper::Response::new(reqwest::Body::wrap(
                        Silent,
                    ))),
                    _turn: Some(slot),
                    close_delimited: false,
                    read_timeout: Some(Duration::from_millis(1)),
                })),
                url,
                decoder: content_encoding::Decoder::new(None),
                wire_length: None,
                encoded_length: 0,
                recorder: None,
                ahead: VecDeque::new(),
            };
            assert_eq!(groups.state(&key).holding, 1);
            let error = body.next().await.unwrap_err();
            assert_eq!(error.code, NetErrorCode::TimedOut);
            assert_eq!(groups.state(&key).requests, 0, "the turn is given back");
        });
    }

    /// `ms` after `origin`.
    fn at(origin: TimeTicks, ms: u64) -> TimeTicks {
        origin.checked_add(Duration::from_millis(ms)).unwrap()
    }

    fn span(origin: TimeTicks, start: u64, end: u64) -> TimeSpan {
        TimeSpan {
            start: at(origin, start),
            end: at(origin, end),
        }
    }

    #[test]
    fn a_bodys_decoded_length_is_known_ahead_only_when_nothing_is_to_decode() {
        let url = Url::parse("http://a.test/").unwrap();
        let pieces = [Bytes::from_static(b"abc"), Bytes::from_static(b"de")];
        let stored = |coding| HttpBody::stored(url.clone(), pieces.clone().into(), coding);
        assert_eq!(stored(None).expected_len(), Some(5));
        assert_eq!(stored(Some("identity")).expected_len(), Some(5));
        // A coded body's length on the wire says nothing of its decoded
        // one.
        assert_eq!(stored(Some("gzip")).expected_len(), None);
    }

    #[test]
    fn a_connection_is_timed_from_where_resolving_ended() {
        let o = TimeTicks::now();
        let connecting = Connecting {
            dns: Some(span(o, 2, 5)),
            connect: Some(span(o, 1, 9)),
            ssl_start: Some(span(o, 7, 9).start),
            target_port: None,
            opened: None,
        };
        assert_eq!(
            connection_timing(connecting),
            (
                Some(span(o, 2, 5)),
                Some(span(o, 5, 9)),
                Some(span(o, 7, 9).start)
            )
        );
    }

    #[test]
    fn a_connection_without_a_lookup_is_timed_from_its_start() {
        let o = TimeTicks::now();
        let connecting = Connecting {
            dns: None,
            connect: Some(span(o, 1, 9)),
            ssl_start: None,
            target_port: None,
            opened: None,
        };
        assert_eq!(
            connection_timing(connecting),
            (None, Some(span(o, 1, 9)), None)
        );
    }

    /// The request went out on a connection that came back idle while
    /// its own was being opened: that lookup was for the other one, and so
    /// was the TLS handshake.
    #[test]
    fn a_lookup_without_a_connection_is_not_the_requests() {
        let o = TimeTicks::now();
        let connecting = Connecting {
            dns: Some(span(o, 2, 5)),
            connect: None,
            ssl_start: Some(o),
            target_port: None,
            opened: None,
        };
        assert_eq!(connection_timing(connecting), (None, None, None));
    }

    #[test]
    fn protocols_are_named_as_chromium_names_them() {
        assert_eq!(protocol_name(reqwest::Version::HTTP_09), "http/0.9");
        assert_eq!(protocol_name(reqwest::Version::HTTP_10), "http/1.0");
        assert_eq!(protocol_name(reqwest::Version::HTTP_11), "http/1.1");
        assert_eq!(protocol_name(reqwest::Version::HTTP_2), "h2");
        assert_eq!(protocol_name(reqwest::Version::HTTP_3), "h3");
    }
}
