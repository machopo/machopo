//! `URLRequest`: one load from start to finish. Picks the scheme, follows
//! redirects (for a load that waits at them, once told to), fills in the
//! MIME type, and goes by CORS (`cors`) for a request with an initiator.
//! It answers with the response's head; the body comes after, as it is
//! read.

use std::convert::Infallible;
use std::time::Instant;

use bytes::{Bytes, BytesMut};
use ipc::TimeTicks;
use protocol::network::{
    CacheState, LoadTiming, NetError, NetErrorCode, RedirectInfo, RedirectMode, RequestDestination,
    ResourceRequest, ResourceResponse, ResponseHead, ResponseTainting, is_forbidden_method,
    is_forbidden_request_header,
};
use url::Url;

use crate::Redirects;
use crate::blob::StreamingBlobBody;
use crate::blob_source::BlobSourceBody;
use crate::cors::Cors;
use crate::cors_preflight_cache::{CorsPreflightCache, PreflightCacheKey};
use crate::file::FileBody;
use crate::http::{Accept, HttpBody, HttpTransport, RawResponse};
use crate::http_cache::range::ByteRange;
use crate::{content_encoding, data, file, mime};

/// `kMaxRedirects` in Chromium's `URLRequest`.
const MAX_REDIRECTS: usize = 20;

/// How much of a body without a `Content-Type` is read before its head is
/// given, to sniff its type (`net::kMaxBytesToSniff`).
const SNIFF_LENGTH: usize = 1024;

/// A response as a load gives it: its head, and its body to come.
pub(crate) struct Response {
    pub(crate) head: ResponseHead,
    pub(crate) body: Body,
}

impl Response {
    /// `response`, its body already all there.
    pub(crate) fn whole(response: ResourceResponse) -> Self {
        Self {
            head: response.head,
            body: Body::whole(response.body.into_bytes()),
        }
    }
}

/// A response's body, read a piece at a time (`URLRequest::Read`).
pub(crate) struct Body {
    /// Read already: the part sniffed, or all of a body that came whole.
    ahead: Option<Bytes>,
    source: Source,
    /// Read to its end, but none of it given (a `HEAD`'s, an opaque
    /// `fetch()`'s).
    discarded: bool,
    /// How much of it was read, given or not.
    decoded_length: u64,
}

enum Source {
    Over,
    /// Boxed: much bigger than the others, and one per load.
    Http(Box<HttpBody>),
    File(FileBody),
    /// A `blob:` URL's blob in the browser's blob storage, and its URL.
    Blob(BlobSourceBody, String),
}

impl Body {
    pub(crate) fn whole(bytes: Bytes) -> Self {
        Self {
            decoded_length: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            ahead: (!bytes.is_empty()).then_some(bytes),
            source: Source::Over,
            discarded: false,
        }
    }

    pub(crate) fn file(file: FileBody) -> Self {
        Self {
            ahead: None,
            source: Source::File(file),
            discarded: false,
            decoded_length: 0,
        }
    }

    /// A `blob:` URL's (`url`'s) body: its blob's bytes, `len` of them.
    pub(crate) fn blob(url: &str, body: StreamingBlobBody, len: u64) -> Self {
        match body {
            StreamingBlobBody::Bytes(bytes) => Self::whole(bytes),
            StreamingBlobBody::Pipe(consumer) => Self {
                ahead: None,
                source: Source::Blob(BlobSourceBody::new(consumer, len), url.to_owned()),
                discarded: false,
                decoded_length: 0,
            },
        }
    }

    fn http(body: HttpBody) -> Self {
        Self {
            ahead: None,
            source: Source::Http(Box::new(body)),
            discarded: false,
            decoded_length: 0,
        }
    }

    /// Reads it to its end, but gives none of it.
    pub(crate) fn discard(&mut self) {
        self.ahead = None;
        self.discarded = true;
    }

    /// The next piece; `None` once it is over.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, NetError> {
        if self.discarded {
            while self.read().await?.is_some() {}
            return Ok(None);
        }
        match self.ahead.take() {
            Some(ahead) => Ok(Some(ahead)),
            None => self.read().await,
        }
    }

    /// What to do while who reads it has no room for more, never over: what
    /// other loads wait for goes on ([`HttpBody::read_on_for_others`]).
    pub(crate) async fn read_on_for_others(&mut self) -> Infallible {
        match &mut self.source {
            Source::Http(body) => body.read_on_for_others().await,
            Source::Over | Source::File(_) | Source::Blob(..) => std::future::pending().await,
        }
    }

    /// How many bytes it gives in all, if that is known ahead: what its
    /// data pipe's ring across processes is sized by.
    pub(crate) fn expected_len(&self) -> Option<u64> {
        if self.discarded {
            return Some(0);
        }
        match &self.source {
            Source::Over => u64::try_from(self.ahead.as_ref().map_or(0, Bytes::len)).ok(),
            // What was read ahead is the start of the same body.
            Source::Http(body) => body.expected_len(),
            Source::Blob(body, _) => Some(body.total_len()),
            Source::File(_) => None,
        }
    }

    /// The bytes it took on the wire so far, before `Content-Encoding` was
    /// undone: none but over the network.
    pub(crate) fn encoded_length(&self) -> u64 {
        match &self.source {
            Source::Http(body) => body.encoded_length(),
            Source::Over | Source::File(_) | Source::Blob(..) => 0,
        }
    }

    /// The bytes it was so far, `Content-Encoding` undone, one that is given to
    /// nobody too.
    pub(crate) fn decoded_length(&self) -> u64 {
        self.decoded_length
    }

    /// Its first `length` bytes, or all of it if it is shorter, read ahead:
    /// they still come from [`next`](Self::next).
    pub(crate) async fn read_ahead(&mut self, length: usize) -> Result<Bytes, NetError> {
        let mut pieces: Vec<Bytes> = self.ahead.take().into_iter().collect();
        let mut read = pieces.first().map_or(0, Bytes::len);
        while read < length {
            let Some(piece) = self.read().await? else {
                break;
            };
            read = read.saturating_add(piece.len());
            pieces.push(piece);
        }
        let ahead = concat(pieces);
        self.ahead = (!ahead.is_empty()).then(|| ahead.clone());
        Ok(ahead)
    }

    async fn read(&mut self) -> Result<Option<Bytes>, NetError> {
        let piece = match &mut self.source {
            Source::Over => None,
            Source::Http(body) => body.next().await?,
            Source::File(body) => body.next().await?,
            Source::Blob(body, url) => body
                .next()
                .await
                .map_err(|err| NetError::new(NetErrorCode::Failed, format!("{url}: {err}")))?,
        };
        let length = piece.as_ref().map_or(0, Bytes::len);
        self.decoded_length = self
            .decoded_length
            .saturating_add(u64::try_from(length).unwrap_or(u64::MAX));
        Ok(piece)
    }
}

/// `pieces` as one, copying only if there is more than one.
pub fn concat(mut pieces: Vec<Bytes>) -> Bytes {
    match pieces.len() {
        0 => Bytes::new(),
        1 => pieces.swap_remove(0),
        _ => {
            let length = pieces.iter().map(Bytes::len).fold(0, usize::saturating_add);
            let mut all = BytesMut::with_capacity(length);
            for piece in &pieces {
                all.extend_from_slice(piece);
            }
            all.freeze()
        }
    }
}

/// Loads `request` up to its response's head; at each redirect it would
/// follow, asking `redirects`' check, and (one that waits at them)
/// telling of it and waiting there until it may.
#[expect(
    clippy::too_many_arguments,
    reason = "single-entry URL loader receiving network service state and per-load options"
)]
pub(crate) async fn load(
    transport: &HttpTransport,
    cookies: &crate::cookies::CookieJar,
    cache: &crate::http_cache::HttpCache,
    preflight_cache: &CorsPreflightCache,
    transport_security: &crate::transport_security::TransportSecurityState,
    client_hints_config: &crate::client_hints::ClientHintConfig,
    clear_site_data_delegate: &std::sync::OnceLock<
        std::sync::Arc<dyn crate::clear_site_data::ClearSiteDataDelegate>,
    >,
    reporting_internal: &tokio::sync::mpsc::Sender<crate::reporting::ReportingInternalEvent>,
    client_hints: &crate::client_hints::ClientHintContext,
    coep_reporting: Option<&crate::reporting::CoepReportingContext>,
    prohibits_mixed_security_contexts: bool,
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    upgrade_insecure_navigations: &[site::mixed_content::UpgradeInsecureNavigationHost],
    media_urls: Option<&crate::MediaUrls>,
    request: &ResourceRequest,
    mut upload_body: Option<crate::blob_source::UploadBody>,
    mut redirects: Redirects<'_>,
) -> Result<Response, NetError> {
    let mut url = Url::parse(&request.url)
        .map_err(|e| NetError::new(NetErrorCode::InvalidUrl, format!("{}: {e}", request.url)))?;
    // The renderer checked these too; a renderer isn't trusted.
    if let Some((name, _)) = request
        .headers
        .iter()
        .find(|(name, value)| is_forbidden_request_header(name, value))
    {
        return Err(NetError::new(
            NetErrorCode::Failed,
            format!("{}: forbidden request header {name}", request.url),
        ));
    }
    if !is_token(&request.method) || is_forbidden_method(&request.method) {
        return Err(NetError::new(
            NetErrorCode::Failed,
            format!(
                "{}: method {:?} may not be sent",
                request.url, request.method
            ),
        ));
    }
    let mut cors = Cors::new(request);
    if let Some(cors) = &mut cors {
        cors.start(&url)?;
    }
    // Fetch's "main fetch": a `HEAD`'s response has no body, whatever the
    // scheme; tainting is applied before ORB so `orb::check` can inspect an
    // opaque `fetch()` body before it is discarded.
    let apply_tainting = |cors: &Option<Cors<'_>>, response: Response| match cors {
        Some(cors) => cors.apply_tainting(response),
        None => response,
    };
    let head = |response: Result<Response, NetError>| {
        response.map(|mut response| {
            if request.method == "HEAD" {
                response.body.discard();
            }
            let mut response = apply_tainting(&cors, response);
            if let Some(cors) = &cors {
                cors.discard_opaque_fetch_body(&mut response);
            }
            response
        })
    };
    // A local scheme's response: no connection, its head as it starts.
    let start = TimeTicks::now();
    let local = |response: Result<Response, NetError>| {
        response.map(|mut response| {
            response.head.timing = Some(local_timing(start));
            response
        })
    };
    let trusted_policy = request
        .trusted
        .as_ref()
        .map_or(Default::default(), |trusted| trusted.referrer_policy);
    let mut current_policy = request.referrer_policy.or_fallback(trusted_policy);
    let mut current_referrer = request
        .trusted
        .as_ref()
        .and_then(|trusted| trusted.referrer.as_deref())
        .and_then(|value| Url::parse(value).ok());
    match url.scheme() {
        "file" => {
            let mut headers = request.headers.iter();
            let range = headers.find(|(name, _)| name.eq_ignore_ascii_case("range"));
            let range = range.and_then(|(_, value)| ByteRange::parse(value));
            return head(local(file::load(url, range).await));
        }
        "data" => {
            let effective_referrer = current_referrer.as_ref().and_then(|source| {
                crate::referrer::determine_referrer(source, &url, current_policy)
            });
            return head(local(data::load(&url).map(|mut response| {
                response.head.effective_referrer = effective_referrer;
                Response::whole(response)
            })));
        }
        "http" | "https" => {}
        _ => {
            return Err(NetError::new(
                NetErrorCode::UnknownUrlScheme,
                request.url.clone(),
            ));
        }
    }
    let accept = accept_for(request.destination);
    // What a redirect may change of the request.
    let mut method = request.method.clone();
    let mut headers = request.headers.clone();
    // Prior hops, for Fetch Metadata's `Sec-Fetch-Site` across redirects.
    let mut url_chain: Vec<Url> = Vec::new();
    // Initial request URL before redirects, reported as `blockedURL` (stripped
    // of credentials and fragment) if a redirect hop fails COEP CORP checks so
    // cross-origin redirect targets are never leaked.
    let initial_url = url.clone();
    // The client's, as the browser gave its loader: none for the browser's
    // own requests.
    let embedder = request
        .trusted
        .as_ref()
        .map_or_else(Default::default, |trusted| trusted.embedder_policy);
    let is_event_source = request.event_source.is_some();
    let mut still_permanent = true;
    let mut permanent_redirect_url: Option<String> = None;
    let mut sa_retry_active = false;
    let mut sa_origin_sent = false;
    let sa_hop_kind = if request.mode == protocol::network::RequestMode::Navigate {
        crate::cookies::StorageAccessHopKind::Navigate
    } else {
        crate::cookies::StorageAccessHopKind::Subresource
    };
    // Following redirects here, not in the transport, keeps every hop in
    // one place whatever the transport is.
    for hops in 0..=MAX_REDIRECTS {
        // Extract URL userinfo for a single HTTP Basic 401 challenge retry on
        // this hop, then strip it from the URL passed to caches, cookies, the
        // HTTP transport, and `ResponseHead.url` so credentials never leak.
        let hop_basic_auth = basic_auth_header(&url);
        let wire_url = strip_credentials(&url);
        // Fetch §2.9 "block a bad port" (Chromium's `IsPortAllowedForScheme`):
        // reject restricted TCP ports on every HTTP(S) request and redirect hop
        // before consulting the HTTP cache, cookies, or CORS preflight.
        if wire_url
            .port_or_known_default()
            .is_some_and(crate::security::is_blocked_port)
        {
            return Err(NetError::new(
                NetErrorCode::UnsafePort,
                format!("{wire_url}: unsafe port"),
            ));
        }
        // Mixed Content Level 2 §4.3: block insecure HTTP hops when the
        // requesting context prohibits mixed security contexts (after any
        // redirect upgrade and CSP redirect check on the previous hop).
        if crate::security::is_mixed_content_for_context(
            prohibits_mixed_security_contexts,
            &wire_url,
        ) {
            return Err(NetError::new(
                NetErrorCode::BlockedByMixedContent,
                format!("{wire_url}: mixed content"),
            ));
        }
        if is_event_source {
            check_event_source_security(request, &wire_url)?;
        }
        // Reject blocked local control-server ports before checking the HTTP
        // cache (covers initial loads and redirects alike).
        if transport.blocks_url_host(&wire_url) {
            return Err(NetError::new(
                NetErrorCode::BlockedByClient,
                format!("{wire_url}: blocked loopback port"),
            ));
        }
        // RFC 6797 §8.3 / Chromium `URLRequestHttpJob::ShouldUpgradeToSSL`:
        // upgrade eligible plaintext `http:` hops via a synthetic `307 Internal
        // Redirect` before computing `hop_referer` / overwriting
        // `current_referrer` (preserving an `https:` initiator's `Referer` for
        // the upgraded `https:` hop) and before HTTP cache, cookies, or CORS
        // preflight.
        let hsts_allowed =
            crate::transport_security::allows_hsts_for_trusted(&wire_url, request.trusted.as_ref());
        let hsts_redirect = if wire_url.scheme() == "http" && hsts_allowed {
            transport_security.wait_for_load().await;
            if transport_security.should_upgrade(&wire_url) {
                match site::mixed_content::upgrade_insecure_url(&wire_url) {
                    Some(upgraded) if upgraded.as_str().len() > protocol::MAX_URL_BYTES => {
                        return Err(NetError::new(
                            NetErrorCode::InvalidUrl,
                            "upgraded HSTS URL exceeds maximum length",
                        ));
                    }
                    Some(upgraded) => Some(synthetic_hsts_redirect(&wire_url, &upgraded)),
                    None => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        let (raw, hop_referer, credentials, sa_status, hsts_synthetic) = if let Some(synthetic) =
            hsts_redirect
        {
            (synthetic, None, false, None, true)
        } else {
            let hop_referer = current_referrer.as_ref().and_then(|source| {
                crate::referrer::determine_referrer(source, &wire_url, current_policy)
            });
            // Update the candidate referrer immediately so subsequent
            // redirects can only keep or further strip it, never restore
            // stripped path/query components after a looser
            // `Referrer-Policy` redirect header.
            current_referrer = hop_referer
                .as_deref()
                .and_then(|value| Url::parse(value).ok());
            // Fetch's "append a request `Origin` header", afresh for each
            // hop: the tainting, the origin, and the referrer policy may
            // change on a redirect.
            let mut sent = headers.clone();
            // Fetch's "include credentials" for this hop: `include`, or
            // `same-origin` while the response would be basic (of the
            // initiator's origin, or the browser's own request).
            let credentials =
                match request.credentials {
                    protocol::network::CredentialsMode::Include => true,
                    protocol::network::CredentialsMode::SameOrigin => cors
                        .as_ref()
                        .is_none_or(|cors| cors.tainting == ResponseTainting::Basic),
                    protocol::network::CredentialsMode::Omit => false,
                } && embedder_policy_allows_credentials(request, embedder, &url_chain, &wire_url);
            if credentials {
                // The profile's cookies first.
                cookies.wait_for_load().await;
            }
            let sa_status = if credentials {
                cookies.storage_access_status(
                    &wire_url,
                    request.trusted.as_ref(),
                    &url_chain,
                    sa_retry_active,
                    sa_hop_kind,
                )
            } else {
                None
            };
            if credentials
                && let Some(cookie) = cookies.cookie_header(
                    &wire_url,
                    request.trusted.as_ref(),
                    &method,
                    &url_chain,
                    sa_retry_active,
                    sa_hop_kind,
                )
            {
                sent.push(("cookie".to_owned(), cookie));
            }
            if let Some(cors) = &cors {
                cors.add_origin(&method, &wire_url, current_policy, &mut sent);
                // Fetch's "CORS-preflight fetch" backed by
                // `CorsPreflightCache` (Chromium's `PreflightController`):
                // skip `OPTIONS` when an unexpired partitioned entry covers
                // the method and unsafe headers and load flags do not
                // bypass the cache.
                if let Some(mut preflight) = cors.preflight(&method, &headers) {
                    let cache_key =
                        PreflightCacheKey::for_request(request, &wire_url, cors.request_origin());
                    let cache_hit = !CorsPreflightCache::should_bypass_lookup(request)
                        && cache_key.as_ref().is_some_and(|key| {
                            preflight_cache.allows(key, &method, &headers, Instant::now())
                        });
                    if !cache_hit {
                        if let Some(referer) = &hop_referer {
                            preflight.push(("referer".to_owned(), referer.clone()));
                        }
                        crate::sec_fetch::add_preflight_headers(
                            request,
                            &url_chain,
                            &wire_url,
                            &mut preflight,
                        );
                        // Its body isn't read (Chromium's isn't either):
                        // one that never ends mustn't stall the request.
                        let answer = match transport
                            .send(
                                "OPTIONS",
                                &wire_url,
                                accept_for(RequestDestination::Empty),
                                &preflight,
                                None,
                                Some(crate::http::DEFAULT_READ_TIMEOUT),
                            )
                            .await
                        {
                            Ok(answer) => answer,
                            Err(err) => {
                                if let Some(key) = &cache_key {
                                    preflight_cache.remove(key);
                                }
                                return Err(err);
                            }
                        };
                        let parsed =
                            match cors.check_preflight(&wire_url, &answer, &method, &headers) {
                                Ok(parsed) => parsed,
                                Err(err) => {
                                    if let Some(key) = &cache_key {
                                        preflight_cache.remove(key);
                                    }
                                    return Err(err);
                                }
                            };
                        if !CorsPreflightCache::should_skip_store(request)
                            && let Some(key) = cache_key
                        {
                            preflight_cache.insert(key, wire_url.origin(), parsed, Instant::now());
                        }
                    }
                }
            } else if request.mode == protocol::network::RequestMode::Navigate
                && !matches!(method.as_str(), "GET" | "HEAD")
            {
                let initiator = request
                    .trusted
                    .as_ref()
                    .and_then(|trusted| trusted.initiator.as_deref())
                    .or(request.initiator.as_deref())
                    .unwrap_or("null");
                let tainted = is_redirect_tainted_origin(initiator, &url_chain, &wire_url);
                crate::cors::append_non_cors_origin(
                    initiator,
                    tainted,
                    &method,
                    &wire_url,
                    current_policy,
                    &mut sent,
                );
            }
            // Attach `Origin` for Storage Access Headers (W3C Storage
            // Access Headers §3.1) when `Sec-Fetch-Storage-Access` is
            // `inactive` or `active`, and maintain Fetch's tainted
            // `Origin: null` across any subsequent cross-origin redirect
            // after `Origin` was attached.
            let sa_initiator = request
                .trusted
                .as_ref()
                .and_then(|trusted| trusted.initiator.as_deref())
                .or(request.initiator.as_deref());
            let sa_tainted = sa_initiator.is_some_and(|initiator| {
                is_redirect_tainted_origin(initiator, &url_chain, &wire_url)
            });
            if (matches!(
                sa_status,
                Some(
                    crate::cookies::StorageAccessStatus::Inactive
                        | crate::cookies::StorageAccessStatus::Active
                )
            ) || sa_origin_sent)
                && let Some(initiator) = sa_initiator
                && !sent
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("origin"))
            {
                let value = if sa_tainted { "null" } else { initiator };
                sent.push(("origin".to_owned(), value.to_owned()));
                sa_origin_sent = true;
            }
            // Attach `Referer`, Fetch Metadata (`Sec-Fetch-*`),
            // `Accept-Language`, and `Sec-CH-UA*` after CORS preflight
            // evaluation and before the HTTP cache so `Vary` matching sees
            // the exact hop headers.
            if let Some(referer) = &hop_referer {
                sent.push(("referer".to_owned(), referer.clone()));
            }
            crate::sec_fetch::add_headers(request, &url_chain, &wire_url, sa_status, &mut sent);
            crate::client_hints::add_headers(
                client_hints_config,
                client_hints,
                request,
                &wire_url,
                &mut sent,
            );
            // W3C Upgrade Insecure Requests §3.1 (Chromium's
            // `navigation_request.cc`): attach
            // `Upgrade-Insecure-Requests: 1` to navigation requests before
            // the HTTP cache so `Vary: Upgrade-Insecure-Requests` matches
            // cleanly.
            if request.mode == protocol::network::RequestMode::Navigate
                && !sent
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("upgrade-insecure-requests"))
            {
                sent.push(("upgrade-insecure-requests".to_owned(), "1".to_owned()));
            }
            if let Some(id) = request
                .event_source
                .as_ref()
                .and_then(|es| es.last_event_id.as_deref())
                .filter(|id| !id.is_empty())
            {
                // Appended after CORS preflight evaluation per HTML §9.2.2
                // (Chromium's `CorsPreflightPolicy::kPreventPreflight`);
                // UTF-8 octets are isomorphic-encoded as a `ByteString`
                // for wire output.
                let encoded: String = id.as_bytes().iter().map(|&b| char::from(b)).collect();
                sent.push(("last-event-id".to_owned(), encoded));
            }
            let hop_body = upload_body.as_ref();
            let mut raw = crate::http_cache::transaction::send(
                cache,
                transport,
                request,
                crate::http_cache::transaction::Hop {
                    credentials,
                    method: &method,
                    url: &wire_url,
                    accept,
                    headers: &sent,
                    body: hop_body,
                    bypass_cache: sa_retry_active,
                },
            )
            .await?;
            if wire_url.scheme() == "https" && !raw.cache_state.is_cached() && hsts_allowed {
                transport_security.update_from_response(&wire_url, &raw.headers);
            }
            // A redirect's or 401 challenge's cookies are kept too, before
            // it is followed, retried, or refused by CORS (Chromium's
            // `URLRequestHttpJob` keeps them before its checks).
            // `Clear-Site-Data` runs immediately after `Set-Cookie` and
            // before any redirect/retry/response delivery so same-response
            // cookies and cacheable entries never survive a clear.
            if credentials {
                cookies.set_from_response(
                    &wire_url,
                    request.trusted.as_ref(),
                    &raw.headers,
                    &url_chain,
                    sa_retry_active,
                    sa_hop_kind,
                );
            }
            crate::clear_site_data::apply(
                request,
                &wire_url,
                credentials,
                &url_chain,
                sa_retry_active,
                &raw.headers,
                cookies,
                cache,
                preflight_cache,
                client_hints_config,
                clear_site_data_delegate,
                reporting_internal,
            )
            .await;
            // W3C Storage Access Headers: when a third-party request with
            // an unexpired grant was sent with
            // `Sec-Fetch-Storage-Access: inactive` and the server replies
            // with `Activate-Storage-Access: retry` matching the request's
            // initiator, retry this hop at most once with
            // `Sec-Fetch-Storage-Access: active` and unpartitioned
            // cookies.
            let effective_sa_initiator = (!sa_tainted)
                .then_some(
                    request
                        .trusted
                        .as_ref()
                        .and_then(|t| t.initiator.as_deref()),
                )
                .flatten();
            if credentials
                && !sa_retry_active
                && sa_status == Some(crate::cookies::StorageAccessStatus::Inactive)
                && let Some(trusted) = request.trusted.as_ref()
                && let Some(crate::cookies::ActivateStorageAccess::Retry { allowed_origin }) =
                    crate::cookies::parse_activate_storage_access(&raw.headers)
                && allowed_origin.matches(effective_sa_initiator, &wire_url)
            {
                drop(raw);
                sa_retry_active = true;
                sent.retain(|(name, _)| {
                    !name.eq_ignore_ascii_case("cookie")
                        && !name.eq_ignore_ascii_case("sec-fetch-storage-access")
                });
                if let Some(cookie) = cookies.cookie_header(
                    &wire_url,
                    Some(trusted),
                    &method,
                    &url_chain,
                    true,
                    sa_hop_kind,
                ) {
                    sent.push(("cookie".to_owned(), cookie));
                }
                sent.push((
                    "Sec-Fetch-Storage-Access".to_owned(),
                    crate::cookies::StorageAccessStatus::Active
                        .header_value()
                        .to_owned(),
                ));
                raw = crate::http_cache::transaction::send(
                    cache,
                    transport,
                    request,
                    crate::http_cache::transaction::Hop {
                        credentials,
                        method: &method,
                        url: &wire_url,
                        accept,
                        headers: &sent,
                        body: hop_body,
                        bypass_cache: true,
                    },
                )
                .await?;
                if wire_url.scheme() == "https" && !raw.cache_state.is_cached() && hsts_allowed {
                    transport_security.update_from_response(&wire_url, &raw.headers);
                }
                cookies.set_from_response(
                    &wire_url,
                    Some(trusted),
                    &raw.headers,
                    &url_chain,
                    true,
                    sa_hop_kind,
                );
                crate::clear_site_data::apply(
                    request,
                    &wire_url,
                    credentials,
                    &url_chain,
                    true,
                    &raw.headers,
                    cookies,
                    cache,
                    preflight_cache,
                    client_hints_config,
                    clear_site_data_delegate,
                    reporting_internal,
                )
                .await;
            }
            // Per Fetch §4.5 ("HTTP-network-or-cache fetch"), URL
            // credentials are only turned into `Authorization: Basic` in
            // response to a `401` Basic challenge, never preemptively, and
            // an explicit author `Authorization` header always takes
            // precedence. Retry at most once per hop so wrong credentials
            // return the second `401` rather than looping.
            let author_has_authorization = headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
            let same_origin_hop = cors
                .as_ref()
                .is_none_or(|cors| cors.tainting == ResponseTainting::Basic);
            if raw.status == 401
                && same_origin_hop
                && credentials
                && !author_has_authorization
                && let Some(auth_value) = hop_basic_auth
                && has_basic_auth_challenge(&raw.headers)
            {
                drop(raw);
                let mut retry_headers = sent;
                // Refresh `Cookie` after the 401 response's `Set-Cookie`
                // and `Clear-Site-Data` processing before re-sending the
                // hop.
                retry_headers.retain(|(name, _)| !name.eq_ignore_ascii_case("cookie"));
                if let Some(cookie) = cookies.cookie_header(
                    &wire_url,
                    request.trusted.as_ref(),
                    &method,
                    &url_chain,
                    sa_retry_active,
                    sa_hop_kind,
                ) {
                    retry_headers.push(("cookie".to_owned(), cookie));
                }
                retry_headers.push(("authorization".to_owned(), auth_value));
                raw = crate::http_cache::transaction::send(
                    cache,
                    transport,
                    request,
                    crate::http_cache::transaction::Hop {
                        credentials,
                        method: &method,
                        url: &wire_url,
                        accept,
                        headers: &retry_headers,
                        body: hop_body,
                        bypass_cache: sa_retry_active,
                    },
                )
                .await?;
                if wire_url.scheme() == "https" && !raw.cache_state.is_cached() && hsts_allowed {
                    transport_security.update_from_response(&wire_url, &raw.headers);
                }
                if credentials {
                    cookies.set_from_response(
                        &wire_url,
                        request.trusted.as_ref(),
                        &raw.headers,
                        &url_chain,
                        sa_retry_active,
                        sa_hop_kind,
                    );
                }
                crate::clear_site_data::apply(
                    request,
                    &wire_url,
                    credentials,
                    &url_chain,
                    sa_retry_active,
                    &raw.headers,
                    cookies,
                    cache,
                    preflight_cache,
                    client_hints_config,
                    clear_site_data_delegate,
                    reporting_internal,
                )
                .await;
            }
            (raw, hop_referer, credentials, sa_status, false)
        };
        let mut raw = raw;
        url = wire_url;
        if !hsts_synthetic && let Some(cors) = &mut cors {
            cors.check(&url, &raw)?;
            cors.check_timing_allow(&raw);
        }
        // A renderer's `no-cors` request (one with an initiator: the
        // browser's own have none), each hop's response.
        if request.mode == protocol::network::RequestMode::NoCors
            && let Some(initiator) = request.initiator.as_deref()
        {
            // Report-only COEP is evaluated before enforced COEP so observers
            // receive the `reporting` report first when both policies match.
            if let Some(ctx) = coep_reporting
                && ctx.report_only_value != protocol::network::CrossOriginEmbedderPolicy::UnsafeNone
                && crate::corp::blocks(
                    initiator,
                    &url,
                    &raw.headers,
                    ctx.report_only_value,
                    credentials,
                ) == Some(
                    protocol::network::BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep,
                )
            {
                emit_coep_corp_report(
                    request,
                    &initial_url,
                    ctx,
                    site::reporting::ReportDisposition::Reporting,
                    reporting_internal,
                )
                .await;
            }
            if let Some(reason) =
                crate::corp::blocks(initiator, &url, &raw.headers, embedder, credentials)
            {
                if reason
                    == protocol::network::BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep
                    && let Some(ctx) = coep_reporting
                {
                    emit_coep_corp_report(
                        request,
                        &initial_url,
                        ctx,
                        site::reporting::ReportDisposition::Enforce,
                        reporting_internal,
                    )
                    .await;
                }
                return Err(NetError::blocked_by_response(
                    reason,
                    format!("{url}: its Cross-Origin-Resource-Policy isn't for {initiator}"),
                ));
            }
        }
        if is_redirect_status(raw.status) {
            match request.redirect {
                RedirectMode::Follow => {}
                RedirectMode::Error => {
                    return Err(NetError::new(
                        NetErrorCode::Failed,
                        format!("{url}: redirected, and the request says that's an error"),
                    ));
                }
                // The redirect itself, which the renderer filters.
                RedirectMode::Manual => {
                    let mut response = apply_tainting(
                        &cors,
                        respond(url, raw, false, hop_referer, None, false, false).await?,
                    );
                    if let Some(cors) = &cors {
                        cors.discard_opaque_fetch_body(&mut response);
                    }
                    return Ok(response);
                }
            }
        }
        match redirect_target(&url, &raw, |next| redirects.may_leave_for(next))? {
            Some(mut next) => {
                // Followed, so its body isn't read: the cache keeps it as it
                // is (`DoneReading`).
                raw.body.done_reading();
                // Fetch §4.1 steps 2-3: upgrade insecure redirect targets
                // before CORS tainting, browser CSP redirect checks, or
                // notifying the renderer so every downstream check sees the
                // effective target URL.
                let mut insecure_scheme_was_upgraded = false;
                let mut pre_upgrade_next: Option<Url> = None;
                if let Some(upgraded) = maybe_upgrade_redirect_url(
                    request,
                    prohibits_mixed_security_contexts,
                    insecure_requests_policy,
                    upgrade_insecure_navigations,
                    &next,
                )? {
                    if upgraded.by_upgrade_insecure_requests {
                        pre_upgrade_next = Some(next);
                        insecure_scheme_was_upgraded = true;
                    }
                    next = upgraded.url;
                }
                if still_permanent && matches!(raw.status, 301 | 308) {
                    permanent_redirect_url = Some(next.to_string());
                } else {
                    still_permanent = false;
                }
                if !hsts_synthetic && let Some(cors) = &mut cors {
                    cors.redirect(&url, &next)?;
                }
                // Fetch's "HTTP-redirect fetch": a 301 or 302 of a `POST`,
                // and a 303 of anything but `GET` or `HEAD`, go on as a
                // `GET` without the body and the headers about it.
                if (matches!(raw.status, 301 | 302) && method == "POST")
                    || (raw.status == 303 && !matches!(method.as_str(), "GET" | "HEAD"))
                {
                    method = "GET".to_owned();
                    upload_body = None;
                    headers.retain(|(name, _)| !is_request_body_header_name(name));
                }
                // Credentials and Storage Access retry activation stay with
                // their origin across redirects.
                if next.origin() != url.origin() {
                    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
                    sa_retry_active = false;
                }
                // Apply the redirect response's `Referrer-Policy` header (if
                // any valid token is present) before computing the next hop's
                // `Referer` (Fetch "HTTP-redirect fetch" step 10).
                if let Some(next_policy) = crate::referrer::parse_header(&raw.headers) {
                    current_policy = next_policy;
                }
                // Persist `Accept-CH` from trustworthy main-frame navigation
                // redirects before the next hop so same-origin redirects receive
                // newly requested high-entropy hints immediately.
                if crate::client_hints::is_main_frame_navigation(request) {
                    client_hints_config
                        .accept_ch
                        .update_from_response(&url, &raw.headers);
                }
                // Asked as the client would be told of it, where a client
                // that follows it asks the same (Blink's
                // `ResourceLoader::WillFollowRedirect`).
                redirects.check(&next, pre_upgrade_next.as_ref())?;
                // Its body isn't read: dropping it closes the connection,
                // and gives its group's turn back, before waiting for the
                // client.
                if redirects.waits() {
                    let mime = content_type(&raw.headers).unwrap_or_else(|| (String::new(), None));
                    let (response, body) =
                        split(url.clone(), raw, hops > 0, mime, hop_referer, false);
                    drop(body);
                    redirects
                        .wait_at(
                            RedirectInfo {
                                new_url: next.to_string(),
                                new_method: method.clone(),
                                response,
                                insecure_scheme_was_upgraded,
                            },
                            &next,
                            pre_upgrade_next.as_ref(),
                        )
                        .await?;
                }
                // Its client was to end it there.
                if !is_http(&next) {
                    return Err(unsafe_redirect(&url, &next));
                }
                url_chain.push(url);
                url = next;
                if let Some(cors) = &mut cors {
                    cors.start(&url)?;
                }
            }
            None => {
                // Update `Accept-CH` on committed trustworthy main-frame
                // navigation responses (204/205 do not commit a document).
                if crate::client_hints::is_main_frame_navigation(request)
                    && !matches!(raw.status, 204 | 205)
                {
                    client_hints_config
                        .accept_ch
                        .update_from_response(&url, &raw.headers);
                }
                let effective_sa_status = if sa_retry_active {
                    Some(crate::cookies::StorageAccessStatus::Active)
                } else {
                    sa_status
                };
                let activate_storage_access_load = credentials
                    && request.destination == protocol::network::RequestDestination::Iframe
                    && matches!(
                        effective_sa_status,
                        Some(
                            crate::cookies::StorageAccessStatus::Inactive
                                | crate::cookies::StorageAccessStatus::Active
                        )
                    )
                    && !matches!(raw.status, 204 | 205)
                    && crate::cookies::parse_activate_storage_access(&raw.headers)
                        == Some(crate::cookies::ActivateStorageAccess::Load);
                let is_navigation = matches!(
                    request.destination,
                    RequestDestination::Document | RequestDestination::Iframe
                );
                let response = apply_tainting(
                    &cors,
                    respond(
                        url,
                        raw,
                        hops > 0,
                        hop_referer,
                        permanent_redirect_url,
                        is_navigation,
                        activate_storage_access_load,
                    )
                    .await?,
                );
                let mut response = crate::orb::check(request, media_urls, response).await?;
                if let Some(cors) = &cors {
                    cors.discard_opaque_fetch_body(&mut response);
                }
                return Ok(response);
            }
        }
    }
    Err(NetError::new(
        NetErrorCode::TooManyRedirects,
        request.url.clone(),
    ))
}

/// Builds Chromium's synthetic `307 Internal Redirect` response for an HSTS
/// upgrade from `original` (`http:`) to `upgraded` (`https:`), carrying
/// `Non-Authoritative-Reason: HSTS` and `Cross-Origin-Resource-Policy:
/// cross-origin` so COEP `require-corp` contexts never block the internal hop.
fn synthetic_hsts_redirect(original: &Url, upgraded: &Url) -> RawResponse {
    RawResponse {
        status: 307,
        status_text: "Internal Redirect".to_owned(),
        headers: vec![
            ("location".to_owned(), upgraded.to_string()),
            ("non-authoritative-reason".to_owned(), "HSTS".to_owned()),
            (
                "cross-origin-resource-policy".to_owned(),
                "cross-origin".to_owned(),
            ),
        ],
        body: HttpBody::stored(original.clone(), [].into(), None),
        timing: local_timing(TimeTicks::now()),
        remote_address: None,
        protocol: "",
        encoded_headers_length: 0,
        cache_state: CacheState::NotCached,
        fresh_until: None,
    }
}

/// Encodes percent-decoded URL userinfo as an HTTP Basic `Authorization` header
/// value (`RFC 7617`), returning `None` when `url` carries neither username nor
/// password.
fn basic_auth_header(url: &Url) -> Option<String> {
    if url.username().is_empty() && url.password().is_none() {
        return None;
    }
    let mut raw: Vec<u8> = percent_encoding::percent_decode_str(url.username()).collect();
    raw.push(b':');
    if let Some(password) = url.password() {
        raw.extend(percent_encoding::percent_decode_str(password));
    }
    let encoded = encode_base64(&raw);
    Some(format!("Basic {encoded}"))
}

/// Encodes `input` with the standard RFC 4648 base64 alphabet and `=` padding.
fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let byte_at = |idx: u8| char::from(ALPHABET.get(usize::from(idx)).copied().unwrap_or(b'='));
    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    for chunk in input.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied();
        let b2 = chunk.get(2).copied();
        out.push(byte_at(b0 >> 2));
        out.push(byte_at(((b0 & 0x03) << 4) | (b1.unwrap_or(0) >> 4)));
        out.push(match b1 {
            Some(v1) => byte_at(((v1 & 0x0F) << 2) | (b2.unwrap_or(0) >> 6)),
            None => '=',
        });
        out.push(match b2 {
            Some(v2) => byte_at(v2 & 0x3F),
            None => '=',
        });
    }
    out
}

/// Returns a copy of `url` with any username and password cleared.
fn strip_credentials(url: &Url) -> Url {
    let mut stripped = url.clone();
    if !stripped.username().is_empty() {
        let _ = stripped.set_username("");
    }
    if stripped.password().is_some() {
        let _ = stripped.set_password(None);
    }
    stripped
}

/// Whether any `WWW-Authenticate` response header advertises an HTTP `Basic`
/// authentication scheme (`RFC 9110` §11.6.1), ignoring quoted-string values
/// and `name=value` parameters.
fn has_basic_auth_challenge(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
        .any(|(_, value)| header_value_has_basic_scheme(value))
}

fn header_value_has_basic_scheme(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0;
    let mut expect_scheme = true;
    while let Some(&b) = bytes.get(i) {
        if matches!(b, b' ' | b'\t') {
            i = i.saturating_add(1);
            continue;
        }
        if b == b',' {
            expect_scheme = true;
            i = i.saturating_add(1);
            continue;
        }
        if b == b'"' {
            expect_scheme = false;
            i = skip_quoted_string(bytes, i);
            continue;
        }
        let start = i;
        while let Some(&ch) = bytes.get(i) {
            if matches!(ch, b' ' | b'\t' | b',' | b'=' | b'"') {
                break;
            }
            i = i.saturating_add(1);
        }
        let token = bytes.get(start..i).unwrap_or_default();
        while let Some(&ch) = bytes.get(i) {
            if !matches!(ch, b' ' | b'\t') {
                break;
            }
            i = i.saturating_add(1);
        }
        if bytes.get(i) == Some(&b'=') {
            // `auth-param`: skip the `=` and its token or quoted-string value.
            expect_scheme = false;
            i = i.saturating_add(1);
            while let Some(&ch) = bytes.get(i) {
                if !matches!(ch, b' ' | b'\t') {
                    break;
                }
                i = i.saturating_add(1);
            }
            if bytes.get(i) == Some(&b'"') {
                i = skip_quoted_string(bytes, i);
            } else {
                while let Some(&ch) = bytes.get(i) {
                    if matches!(ch, b' ' | b'\t' | b',') {
                        break;
                    }
                    i = i.saturating_add(1);
                }
            }
            continue;
        }
        if expect_scheme && token.eq_ignore_ascii_case(b"basic") {
            return true;
        }
        expect_scheme = false;
    }
    false
}

fn skip_quoted_string(bytes: &[u8], quote_start: usize) -> usize {
    let mut i = quote_start.saturating_add(1);
    while let Some(&b) = bytes.get(i) {
        i = i.saturating_add(1);
        if b == b'\\' {
            i = i.saturating_add(1);
        } else if b == b'"' {
            break;
        }
    }
    i
}

/// Queues a COEP `corp` violation report into `ReportingService` (when an
/// endpoint and source are configured) and notifies the browser observer
/// callback (`COEPReportBody`) for a `no-cors` subresource blocked because of
/// COEP defaulting a missing `Cross-Origin-Resource-Policy` header to
/// `same-origin`.
async fn emit_coep_corp_report(
    request: &ResourceRequest,
    initial_url: &Url,
    ctx: &crate::reporting::CoepReportingContext,
    disposition: site::reporting::ReportDisposition,
    reporting_internal: &tokio::sync::mpsc::Sender<crate::reporting::ReportingInternalEvent>,
) {
    if request.destination == RequestDestination::Report {
        return;
    }
    let fields = site::reporting::CoepReportFields {
        report_type: site::reporting::CoepReportType::Corp,
        blocked_url: site::reporting::sanitize_coep_blocked_url(initial_url),
        destination: Some(request.destination.as_report_str().to_owned()),
        disposition,
    };
    let endpoint = match disposition {
        site::reporting::ReportDisposition::Enforce => ctx.enforce_endpoint.as_ref(),
        site::reporting::ReportDisposition::Reporting => ctx.report_only_endpoint.as_ref(),
    };
    if let (Some(source_id), Some(endpoint)) = (ctx.reporting_source, endpoint)
        && reporting_internal
            .send(crate::reporting::ReportingInternalEvent::QueueReport {
                source_id,
                report: crate::reporting::QueuedReport {
                    endpoint: endpoint.clone(),
                    report_type: "coep".to_owned(),
                    url: ctx.context_url.clone(),
                    body_json: fields.to_reporting_api_json(),
                },
            })
            .await
            .is_err()
    {
        tracing::warn!("network service reporting channel closed; dropping COEP CORP report");
    }
    if let Some(on_report) = &ctx.on_report {
        on_report(fields);
    }
}

/// Fetch's "redirect-tainted origin": whether any redirect hop left an origin
/// different from `initiator` for another origin.
fn is_redirect_tainted_origin(initiator: &str, chain: &[Url], url: &Url) -> bool {
    let Ok(parsed) = Url::parse(initiator) else {
        return false;
    };
    let origin = parsed.origin();
    if !origin.is_tuple() {
        return false;
    }
    let urls: Vec<&Url> = chain.iter().chain([url]).collect();
    urls.iter().zip(urls.iter().skip(1)).any(|(last, next)| {
        let last = last.origin();
        next.origin() != last && origin != last
    })
}

/// Fetch's "cross-origin embedder policy allows credentials" for the hop
/// to `url` after `chain`: only a `no-cors` request of a `credentialless`
/// client to another origin than its own (or after a redirect through one,
/// a "redirect-tainted origin") goes without (Chromium's
/// `WebPoliciesAllowCredentials`).
fn embedder_policy_allows_credentials(
    request: &ResourceRequest,
    embedder: protocol::network::CrossOriginEmbedderPolicy,
    chain: &[Url],
    url: &Url,
) -> bool {
    if request.mode != protocol::network::RequestMode::NoCors
        || embedder != protocol::network::CrossOriginEmbedderPolicy::Credentialless
    {
        return true;
    }
    let Some(initiator) = request.initiator.as_deref() else {
        // The browser's own: no client.
        return true;
    };
    let origin = match Url::parse(initiator) {
        Ok(initiator) if initiator.origin().is_tuple() => initiator.origin(),
        _ => return false,
    };
    origin == url.origin() && !is_redirect_tainted_origin(initiator, chain, url)
}

/// What Chromium's requests accept for each destination: of image formats, only
/// those machopo decodes.
fn accept_for(destination: RequestDestination) -> Accept {
    let types = match destination {
        RequestDestination::Document | RequestDestination::Iframe => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8"
        }
        RequestDestination::Style => "text/css,*/*;q=0.1",
        RequestDestination::Json => "application/json,*/*;q=0.5",
        RequestDestination::Image => {
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8"
        }
        RequestDestination::Font
        | RequestDestination::Audio
        | RequestDestination::Video
        | RequestDestination::Script
        | RequestDestination::Worker
        | RequestDestination::SharedWorker
        | RequestDestination::Report
        | RequestDestination::Empty => "*/*",
    };
    // Compressed, how long a media file is wouldn't be known, nor where to
    // seek in it (Chromium's `ResourceMultiBufferDataProvider`).
    let is_media = matches!(
        destination,
        RequestDestination::Audio | RequestDestination::Video
    );
    let codings = if is_media {
        content_encoding::IDENTITY
    } else {
        content_encoding::ACCEPT_ENCODING
    };
    Accept { types, codings }
}

/// HTTP's `token` (a method).
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Fetch's "redirect status".
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Fetch's "request-body-header name": what goes with a body that a
/// redirect drops.
fn is_request_body_header_name(name: &str) -> bool {
    [
        "content-encoding",
        "content-language",
        "content-location",
        "content-type",
    ]
    .iter()
    .any(|body_header| name.eq_ignore_ascii_case(body_header))
}

fn is_http(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

fn unsafe_redirect(url: &Url, next: &Url) -> NetError {
    NetError::new(NetErrorCode::UnsafeRedirect, format!("{url} -> {next}"))
}

/// Where a redirect response points, if it is one. A 3xx without a usable
/// `Location` is an ordinary response and shown as is, as in Chromium.
/// `may_leave_for`: whether it may be a URL that nothing here loads.
fn redirect_target(
    url: &Url,
    raw: &RawResponse,
    may_leave_for: impl Fn(&Url) -> bool,
) -> Result<Option<Url>, NetError> {
    if !is_redirect_status(raw.status) {
        return Ok(None);
    }
    let Some(location) = raw.header("location") else {
        return Ok(None);
    };
    // The header's bytes (a character each), as UTF-8, as a URL is; bytes
    // that aren't stay bytes, percent-encoded (as in Chrome).
    let location: Vec<u8> = location.chars().map(|c| c as u8).collect();
    let mut decoded = String::new();
    for chunk in location.utf8_chunks() {
        decoded.push_str(chunk.valid());
        for byte in chunk.invalid() {
            decoded.push_str(&format!("%{byte:02X}"));
        }
    }
    let location = decoded.as_str();
    let mut next = url.join(location).map_err(|e| {
        NetError::new(
            NetErrorCode::InvalidRedirect,
            format!("{url} -> {location}: {e}"),
        )
    })?;
    // Web pages may not redirect to local files, or anything else that
    // isn't HTTP (`URLRequestHttpJob::IsSafeRedirect`), unless who loads it
    // has something else open that.
    if !is_http(&next) && !may_leave_for(&next) {
        return Err(unsafe_redirect(url, &next));
    }
    // A redirect without a fragment keeps the original one (Fetch, step
    // "HTTP-redirect fetch").
    if next.fragment().is_none() {
        next.set_fragment(url.fragment());
    }
    if next.as_str().len() > protocol::MAX_URL_BYTES {
        return Err(NetError::new(
            NetErrorCode::InvalidUrl,
            "redirect URL exceeds maximum length",
        ));
    }
    Ok(Some(next))
}

/// The timing of a load that didn't go over the network, which started at
/// `start` and is over now.
pub(crate) fn local_timing(start: TimeTicks) -> LoadTiming {
    let end = TimeTicks::now();
    LoadTiming {
        request_start: start,
        dns: None,
        connect: None,
        ssl_start: None,
        send_start: start,
        receive_headers_end: end,
        response_end: end,
    }
}

/// `Content-Type`'s MIME type and charset, if it has a usable one (Fetch's
/// "extract a MIME type", Chromium's `GetMimeTypeAndCharset`).
fn content_type(headers: &[(String, String)]) -> Option<(String, Option<String>)> {
    site::mime::extract_mime_type_from_headers(headers).map(|parsed| {
        let charset = parsed.charset().map(str::to_owned);
        (parsed.essence, charset)
    })
}

/// Enforces Mixed Content Level 2 for an `EventSource` hop (initial URL and
/// each redirect target); Fetch §2.9 bad-port blocking runs uniformly at the
/// top of `load`'s hop loop for all HTTP(S) requests.
fn check_event_source_security(request: &ResourceRequest, target: &Url) -> Result<(), NetError> {
    let initiator_origin = request.initiator.as_deref().and_then(|s| {
        if s == "null" {
            Some(url::Origin::new_opaque())
        } else {
            Url::parse(s).ok().map(|u| u.origin())
        }
    });
    let top_frame_origin = request
        .trusted
        .as_ref()
        .and_then(|t| t.top_frame_site.as_deref())
        .and_then(|s| Url::parse(s).ok())
        .map(|u| u.origin());
    if let Some(origin) = initiator_origin
        && crate::security::is_mixed_content(&origin, top_frame_origin.as_ref(), target)
    {
        return Err(NetError::new(
            NetErrorCode::BlockedByMixedContent,
            format!("{target}: mixed content"),
        ));
    }
    Ok(())
}

struct UpgradedRedirect {
    url: Url,
    by_upgrade_insecure_requests: bool,
}

/// Applies explicit `upgrade-insecure-requests` (`request.upgrade_if_insecure`
/// or `upgrade_insecure_navigations` for navigations) or Mixed Content Level 2
/// §4.2 autoupgrading (of images and sound) to a redirect target URL.
fn maybe_upgrade_redirect_url(
    request: &ResourceRequest,
    prohibits_mixed_security_contexts: bool,
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    upgrade_insecure_navigations: &[site::mixed_content::UpgradeInsecureNavigationHost],
    next: &Url,
) -> Result<Option<UpgradedRedirect>, NetError> {
    if next.scheme() != "http" || site::is_potentially_trustworthy_url(next) {
        return Ok(None);
    }
    let by_uir_nav = request.mode == protocol::network::RequestMode::Navigate
        && site::mixed_content::should_upgrade_top_level_navigation(
            upgrade_insecure_navigations,
            next,
        );
    let mc2_kind = match request.destination {
        RequestDestination::Image => Some(site::mixed_content::ResourceKind::Image),
        RequestDestination::Audio => Some(site::mixed_content::ResourceKind::Audio),
        RequestDestination::Video => Some(site::mixed_content::ResourceKind::Video),
        _ => None,
    };
    let by_mc2 = mc2_kind.is_some_and(|kind| {
        site::mixed_content::should_autoupgrade_mixed_content(
            prohibits_mixed_security_contexts,
            kind,
            next,
        )
    });
    let should_upgrade = request.upgrade_if_insecure || by_uir_nav || by_mc2;
    if !should_upgrade {
        return Ok(None);
    }
    let by_upgrade_insecure_requests = by_uir_nav
        || (request.upgrade_if_insecure
            && (insecure_requests_policy.upgrades_insecure_requests() || !by_mc2));
    let Some(upgraded) = site::mixed_content::upgrade_insecure_url(next) else {
        return Ok(None);
    };
    if upgraded.as_str().len() > protocol::MAX_URL_BYTES {
        return Err(NetError::new(
            NetErrorCode::InvalidUrl,
            "upgraded redirect URL exceeds maximum length",
        ));
    }
    Ok(Some(UpgradedRedirect {
        url: upgraded,
        by_upgrade_insecure_requests,
    }))
}

/// The final response: its head, once its type is known from `Content-Type`.
/// Only navigations (`Document`/`Iframe`) without `X-Content-Type-Options:
/// nosniff` read ahead and sniff markup vs. plain text; navigations with
/// `nosniff` fall back to `text/plain` without sniffing, and subresources /
/// `fetch()` leave `mime_type` empty so streaming responses are never stalled
/// and downstream `nosniff`/MIME checks can distinguish missing `Content-Type`.
async fn respond(
    url: Url,
    raw: RawResponse,
    redirected: bool,
    effective_referrer: Option<String>,
    permanent_redirect_url: Option<String>,
    is_navigation: bool,
    activate_storage_access_load: bool,
) -> Result<Response, NetError> {
    let content_type = content_type(&raw.headers);
    let nosniff = site::mime::is_nosniff(&raw.headers);
    let (mut head, body) = split(
        url,
        raw,
        redirected,
        (String::new(), None),
        effective_referrer,
        activate_storage_access_load,
    );
    let mut body = Body::http(body);
    (head.mime_type, head.charset) = match content_type {
        Some(parsed) => parsed,
        None if !is_navigation => (String::new(), None),
        None if nosniff => ("text/plain".to_owned(), None),
        None => {
            let start = body.read_ahead(SNIFF_LENGTH).await?;
            let sniffed = start.get(..SNIFF_LENGTH).unwrap_or(&start);
            (mime::sniff(sniffed).to_owned(), None)
        }
    };
    head.permanent_redirect_url = permanent_redirect_url;
    Ok(Response { head, body })
}

/// `raw`'s head, of type `mime`, and its body.
fn split(
    url: Url,
    mut raw: RawResponse,
    redirected: bool,
    (mime_type, charset): (String, Option<String>),
    effective_referrer: Option<String>,
    activate_storage_access_load: bool,
) -> (ResponseHead, HttpBody) {
    // Cookies never go to a renderer, whatever the tainting (machopo keeps
    // none, and script may never read them).
    raw.headers
        .retain(|(name, _)| !matches!(name.as_str(), "set-cookie" | "set-cookie2"));
    let head = ResponseHead {
        url: url.into(),
        status: raw.status,
        status_text: raw.status_text,
        redirected,
        tainting: ResponseTainting::Basic,
        mime_type,
        charset,
        headers: raw.headers,
        timing: Some(raw.timing),
        remote_address: raw.remote_address,
        protocol: raw.protocol.to_owned(),
        encoded_headers_length: raw.encoded_headers_length,
        cache_state: raw.cache_state,
        // Each redirect's would have to be fresh too: asked for again, it is
        // the HTTP cache that knows.
        fresh_until: raw.fresh_until.map(|until| {
            if redirected {
                i64::MIN
            } else {
                until.unix_micros()
            }
        }),
        // By CORS, for a request with an initiator (`Cors::apply_tainting`).
        timing_allow_passed: false,
        effective_referrer,
        permanent_redirect_url: None,
        activate_storage_access_load,
    };
    (head, raw.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpBody;

    fn redirect_response(base: &Url, location: String) -> RawResponse {
        RawResponse {
            status: 302,
            status_text: "Found".to_owned(),
            headers: vec![("location".to_owned(), location)],
            body: HttpBody::stored(base.clone(), [].into(), None),
            timing: local_timing(TimeTicks::now()),
            remote_address: None,
            protocol: "http/1.1",
            encoded_headers_length: 0,
            cache_state: CacheState::NotCached,
            fresh_until: None,
        }
    }

    #[test]
    fn redirect_target_enforces_max_url_bytes() {
        let base = Url::parse("https://example.test/start").unwrap();
        let prefix = "https://example.test/";
        let exact_path = format!("/{}", "a".repeat(protocol::MAX_URL_BYTES - prefix.len()));
        let exact = redirect_target(&base, &redirect_response(&base, exact_path), |_| false)
            .unwrap()
            .expect("redirect at exact MAX_URL_BYTES succeeds");
        assert_eq!(exact.as_str().len(), protocol::MAX_URL_BYTES);

        let too_long_path = format!(
            "/{}",
            "a".repeat(protocol::MAX_URL_BYTES - prefix.len() + 1)
        );
        let err = redirect_target(&base, &redirect_response(&base, too_long_path), |_| false)
            .expect_err("redirect exceeding MAX_URL_BYTES must fail");
        assert_eq!(err.code, NetErrorCode::InvalidUrl);
    }

    #[test]
    fn a_bodys_length_is_known_ahead_unless_it_is_read_from_a_file() {
        let whole = Body::whole(Bytes::from_static(b"abcde"));
        assert_eq!(whole.expected_len(), Some(5));
        assert_eq!(whole.decoded_length(), 5);
        assert_eq!(Body::whole(Bytes::new()).expected_len(), Some(0));
        // A blob streamed from the browser's storage: its length, before
        // any of it arrived.
        let (_producer, consumer) = ipc::data_pipe::create(16);
        let blob = Body::blob("blob:a", StreamingBlobBody::Pipe(consumer), 700);
        assert_eq!(blob.expected_len(), Some(700));
        // One whose bytes go nowhere gives none.
        let (_producer, consumer) = ipc::data_pipe::create(16);
        let mut discarded = Body::blob("blob:a", StreamingBlobBody::Pipe(consumer), 700);
        discarded.discard();
        assert_eq!(discarded.expected_len(), Some(0));
    }

    #[test]
    fn what_a_request_accepts_goes_by_its_destination() {
        let accept_for = |destination| super::accept_for(destination).types;
        assert_eq!(
            accept_for(RequestDestination::Image),
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8"
        );
        assert_eq!(
            accept_for(RequestDestination::Document),
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8"
        );
        assert_eq!(
            accept_for(RequestDestination::Iframe),
            accept_for(RequestDestination::Document)
        );
        assert_eq!(accept_for(RequestDestination::Style), "text/css,*/*;q=0.1");
        assert_eq!(
            accept_for(RequestDestination::Json),
            "application/json,*/*;q=0.5"
        );
        assert_eq!(accept_for(RequestDestination::Script), "*/*");
        assert_eq!(accept_for(RequestDestination::Audio), "*/*");
        assert_eq!(accept_for(RequestDestination::Video), "*/*");
    }
}
