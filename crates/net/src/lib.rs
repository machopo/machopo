//! Network (`//services/network`): loads `http:`, `https:`, `file:` and `data:`
//! URLs for the browser (navigations) and, through it, the renderer
//! (subresources); and the `blob:` URLs renderers register (`blob`).
//!
//! Everything runs on one thread, `NetworkService`, with a tokio runtime on
//! it, so neither the UI thread nor a renderer ever waits on the network.
//! [`NetworkContext`] is the handle callers keep. Its [`load`] tells a
//! [`UrlLoaderClient`] of the load as it goes (Chromium's
//! `URLLoaderClient`): the response's head with a data pipe its body comes
//! through, then how it ended. Its [`fetch`] answers once, with the whole
//! body, for those who take it in one piece. Its [`load_buffered`] is
//! between the two: a body that ends within a pipe's capacity comes whole,
//! a longer one as its head, its first part and a pipe for the rest. All
//! call back on that thread, and give a [`LoadHandle`] that can cancel the
//! load.
//!
//! Two layers, as in Chromium's `//net`:
//! - [`url_loader`] (`URLRequest`): the scheme, following redirects, and
//!   turning the result into `protocol::network` types;
//! - [`http`] (`HttpStreamFactory` and the streams under it): sends one
//!   HTTP request and returns the response. reqwest lives only here; no
//!   reqwest type leaves the crate, so another transport can replace it
//!   without changing callers.
//!
//! [`cookies`] (`//net/cookies`) is the cookie jar and the rules it keeps;
//! each hop of a load sends and keeps cookies through the context's jar,
//! whose persistent cookies are in the profile's `Cookies` database.
//! [`http_cache`] (`//net/http`'s `HttpCache`) sits between each hop and
//! the transport: in memory, or, for a profile in a folder, in a SQLite
//! database in its cache folder.
//!
//! [`NetworkContextParams`] has the profile's folder and its HTTP cache's,
//! and, for web tests, host mapping rules and extra trusted roots, so WPT's
//! domains reach the local wptserve over HTTPS.
//!
//! [`load`]: NetworkContext::load
//! [`fetch`]: NetworkContext::fetch
//! [`load_buffered`]: NetworkContext::load_buffered

// What the network answers reaches this crate's code in the browser's process, where a
// panic ends every tab: each place that can panic says why it doesn't
// (`#[expect(..., reason)]`, as integer overflow does; `crates/base/README.md`).
#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        reason = "tests"
    )
)]

mod blob;
mod blob_source;
mod buffered;
pub mod client_hints;
mod content_encoding;
pub mod cookies;
mod corp;
mod cors;
pub mod cross_origin_embedder_policy;
pub mod cross_origin_opener_policy;
mod csp;
mod data;
mod database_thread;
mod file;
pub mod frame_ancestors;
mod host_mapping;
mod http;
mod http_cache;
mod mime;
mod orb;
pub mod origin_agent_cluster;
pub mod policy_container;
pub mod referrer;
mod sec_fetch;
mod security;
pub mod test_server;
mod url_loader;
mod websocket;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use base::budget::{Budget, Charge};
use bytes::Bytes;
use ipc::TimeTicks;
use ipc::data_pipe;
use protocol::network::{
    CompletionStatus, LoadResult, NetError, NetErrorCode, RedirectInfo, ResourceRequest,
    ResourceResponse, ResponseHead, TrustedParams,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

pub use blob::{
    BlobContent, BlobPartition, BlobUrlTaken, StreamingBlobBody, StreamingBlobResponse,
};
pub use blob_source::{
    BlobSource, UploadBody, UploadBodyPart, drain_consumer_exact, relay_consumer_exact,
};
pub use client_hints::{ClientHintContext, ClientHintPolicy, MAX_ACCEPT_CH_ORIGINS};
pub use cookies::{
    CanonicalCookie, CookieInclusionStatus, CookieMonster, CookieOptions, CookieSameSite,
    CookieSourceType, ExclusionReason, ParsedCookie, SameSiteCookieContext,
    is_potentially_trustworthy,
};
pub use corp::blocks_navigation;
pub use file::{file_path, file_url};
pub use host_mapping::{HostMapping, HostMappingRules};
pub use url_loader::concat;
pub use websocket::{
    WebSocketEvents, WebSocketHandle, WebSocketOpenParams, is_blocked_port,
    is_mixed_content_websocket,
};

/// The most of a response's body written and not yet read: Chromium's
/// default (`network::features::GetDataPipeDefaultAllocationSize`).
pub const BODY_PIPE_CAPACITY: usize = 512 * 1024;

/// The most of a body the browser takes whole for a load that hands it on
/// in one message (a renderer's script, image or synchronous XHR, a
/// `blob:` URL's): what one message carries. Past it the load fails as it
/// gets there, rather than once all of it is in and the message is
/// refused.
pub const MAX_WHOLE_BODY_BYTES: usize = protocol::bounded::MAX_MESSAGE_WIRE_LEN;

type Done = Box<dyn FnOnce(LoadResult) + Send>;
type OnRedirect = Box<dyn FnMut(RedirectInfo) + Send>;

/// `network::mojom::URLLoaderClient`: what hears of a load started with
/// [`NetworkContext::load`], on the `NetworkService` thread, in order: the
/// redirects it waits at (if it does), then the response's head and the
/// body's data pipe, then how it ended; or, for a load that produced no
/// response, only how it ended. A cancelled load tells nothing more.
pub trait UrlLoaderClient: Send {
    /// A redirect the load waits at (`OnReceiveRedirect`), for a load that
    /// waits at redirects ([`AtRedirects::Wait`]), until its handle's
    /// [`follow_redirect`](LoadHandle::follow_redirect).
    fn on_receive_redirect(&mut self, redirect: RedirectInfo);
    /// The response's head (`OnReceiveResponse`), filtered for its
    /// initiator, and the data pipe its body comes through: the body is
    /// over when the pipe is ([`data_pipe::Read::Done`]). Dropping `body`
    /// stops the load.
    fn on_receive_response(&mut self, head: ResponseHead, body: data_pipe::Consumer);
    /// How it ended (`OnComplete`): after the body's pipe was closed, with
    /// an error if the body didn't all come; or instead of a response.
    fn on_complete(&mut self, status: CompletionStatus);
}

/// What hears of a load started with [`NetworkContext::load_buffered`], on
/// the `NetworkService` thread, in order: the redirects it waits at (if it
/// does); then either [`on_whole`](Self::on_whole) and nothing more, or
/// [`on_receive_response`](Self::on_receive_response) and then
/// [`on_complete`](Self::on_complete). A cancelled load tells nothing more.
///
/// Chromium's network service hands every body through a data pipe, an
/// empty one too; here a body that ends within one pipe's capacity comes
/// whole, which costs the browser no more than a pipe would hold and saves
/// a small body the pipe's messages.
pub trait BufferedLoaderClient: Send {
    /// A redirect the load waits at, as
    /// [`UrlLoaderClient::on_receive_redirect`].
    fn on_receive_redirect(&mut self, redirect: RedirectInfo);
    /// The whole response: its body ended within [`BODY_PIPE_CAPACITY`].
    /// Or the load failed before its body went past that, or had no
    /// response.
    fn on_whole(&mut self, result: LoadResult);
    /// The body went past [`BODY_PIPE_CAPACITY`] before it ended: the
    /// response's head, as [`UrlLoaderClient::on_receive_response`]'s, the
    /// first [`BODY_PIPE_CAPACITY`] bytes of the body, and the pipe the rest
    /// comes through. Dropping `rest` stops the load.
    fn on_receive_response(&mut self, head: ResponseHead, first: Bytes, rest: data_pipe::Consumer);
    /// How a load told of with [`on_receive_response`](Self::on_receive_response)
    /// ended, as [`UrlLoaderClient::on_complete`].
    fn on_complete(&mut self, status: CompletionStatus);
}

/// What a load does at a redirect it would follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtRedirects {
    /// Follows it, telling no one.
    Follow,
    /// Tells of it and waits until its handle follows it.
    Wait,
}

/// Who hears of a load.
enum Listener {
    /// [`NetworkContext::fetch`]'s and `fetch_with_redirects`': once, with
    /// the whole body, charged to `budget` (if it has one) until `done` is
    /// over.
    Whole {
        on_redirect: Option<OnRedirect>,
        budget: Option<Arc<Budget>>,
        done: Done,
    },
    /// [`NetworkContext::load`]'s.
    Client {
        client: Box<dyn UrlLoaderClient>,
        at_redirects: AtRedirects,
    },
    /// [`NetworkContext::load_buffered`]'s: the body it holds before
    /// telling is charged to `budget` (if it has one) until it is told.
    Buffered {
        client: Box<dyn BufferedLoaderClient>,
        at_redirects: AtRedirects,
        budget: Option<Arc<Budget>>,
    },
}

/// What the `NetworkService` thread is given to do.
enum Job {
    Load(Load),
    Cookies(cookies::ScriptCookies),
    Manager(cookies::CookieManagerCall),
    /// Drop every stored response (`NetworkContext::ClearHttpCache`), then
    /// tell `done`.
    ClearHttpCache(Box<dyn FnOnce() + Send>),
    /// Open a client WebSocket connection (`NetworkContext::CreateWebSocket`).
    WebSocket(websocket::WebSocketJob),
}

/// Browser-internal per-request options supplied alongside a
/// [`ResourceRequest`] (never serialized over IPC).
#[derive(Default)]
pub struct LoadOptions {
    pub upload_body: Option<UploadBody>,
    pub client_hints: ClientHintContext,
}

struct Load {
    request: ResourceRequest,
    upload_body: Option<UploadBody>,
    client_hints: ClientHintContext,
    listener: Listener,
    state: Arc<Mutex<LoadState>>,
}

/// What a load's handle and the `NetworkService` thread share.
#[derive(Default)]
struct LoadState {
    cancelled: bool,
    /// The load's task, once the `NetworkService` thread started it.
    task: Option<AbortHandle>,
    /// While the load waits at a redirect: what lets it go on.
    follow: Option<oneshot::Sender<()>>,
    /// Its handle was detached: it waits at no redirect.
    detached: bool,
}

/// Where a load that waits at redirects tells of one.
struct Redirects<'a> {
    tell: &'a mut (dyn FnMut(RedirectInfo) + Send),
    state: Arc<Mutex<LoadState>>,
}

impl Redirects<'_> {
    /// Tells of `redirect` and waits until the load's handle follows it.
    async fn wait_at(&mut self, redirect: RedirectInfo) {
        let (follow, followed) = oneshot::channel();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // No one is there to follow it: it goes on.
            if state.detached {
                return;
            }
            // Before telling, so a follow that comes at once finds it.
            state.follow = Some(follow);
        }
        (self.tell)(redirect);
        // The state keeps the sender until the handle follows: this only
        // ends when it does (or the task is aborted).
        let _ = followed.await;
    }
}

/// A load in flight (Chromium's `URLLoader` remote): cancelling it drops
/// the load, which never calls back; dropping the handle without
/// cancelling leaves it running (or, at a redirect, waiting for good).
pub struct LoadHandle {
    state: Arc<Mutex<LoadState>>,
}

impl LoadHandle {
    /// Lets a load waiting at a redirect go on to where it leads
    /// (`URLLoader::FollowRedirect`). Nothing if it isn't waiting at one.
    pub fn follow_redirect(&self) {
        let follow = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .follow
            .take();
        if let Some(follow) = follow {
            let _ = follow.send(());
        }
    }

    /// Leaves the load to go on with no one to hear of it or to follow its
    /// redirects, which it follows itself from here (the one it waits at
    /// too): a keepalive request whose client has gone (Chromium's
    /// `KeepAliveURLLoader` taking over as its renderer disconnects).
    pub fn detach(self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.detached = true;
        if let Some(follow) = state.follow.take() {
            let _ = follow.send(());
        }
    }

    /// Stops the load (closing the `URLLoader` pipe): it stops at its next
    /// wait, without calling back; one that called back already is over.
    pub fn cancel(self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cancelled = true;
        if let Some(task) = state.task.take() {
            task.abort();
        }
    }
}

/// `network::mojom::NetworkContextParams`, the part of it machopo has: the
/// user agent, Client Hints metadata, default `Accept-Language`, and what only
/// web tests set.
#[derive(Debug, Clone)]
pub struct NetworkContextParams {
    /// What requests send as `User-Agent`: the browser's, the one
    /// `navigator.userAgent` answers too. Empty: none.
    pub user_agent: String,
    /// Structured User-Agent Client Hints metadata sent as `Sec-CH-UA*` on
    /// potentially trustworthy HTTP requests (Chromium's
    /// `blink::UserAgentMetadata`). `None` disables `Sec-CH-UA*` attachment.
    pub user_agent_metadata: Option<site::user_agent::UserAgentMetadata>,
    /// Default `Accept-Language` header attached to non-preflight HTTP requests
    /// that did not specify one (Chromium's `NetworkContextParams::accept_language`).
    /// Empty disables default attachment.
    pub accept_language: String,
    /// Which hosts resolve to a fixed address, or not at all, instead of
    /// asking the system (`--host-resolver-rules`).
    pub host_resolver_rules: HostMappingRules,
    /// Root certificates (DER) trusted on top of the system's, for HTTPS
    /// (`CertVerifierCreationParams`' additional trust anchors).
    /// Certificates are still verified: their chain has to reach one of
    /// these or a system root, and their name has to match.
    pub additional_trust_anchors: Vec<Vec<u8>>,
    /// The profile's folder (`NetworkContextFilePaths::data_directory`):
    /// persistent cookies are kept in its `Cookies` database. None: in
    /// memory alone.
    pub data_directory: Option<std::path::PathBuf>,
    /// The HTTP cache's folder (`NetworkContextFilePaths::
    /// http_cache_directory`): responses are kept in its `Cache` database,
    /// made with the folder if it isn't there. None: in memory alone.
    pub http_cache_directory: Option<std::path::PathBuf>,
    /// The most the HTTP cache on disk keeps, in bytes
    /// (`NetworkContextParams::http_cache_max_size`); 0: as Chromium's
    /// `PreferredCacheSize` makes of what its disk has free.
    pub http_cache_max_size: u64,
}

impl Default for NetworkContextParams {
    fn default() -> Self {
        Self {
            user_agent: String::new(),
            user_agent_metadata: Some(site::user_agent::UserAgentMetadata::default_for_platform()),
            accept_language: site::user_agent::default_accept_language(),
            host_resolver_rules: HostMappingRules::default(),
            additional_trust_anchors: Vec::new(),
            data_directory: None,
            http_cache_directory: None,
            http_cache_max_size: 0,
        }
    }
}

impl NetworkContextParams {
    /// Adds every certificate of a PEM file to
    /// [`additional_trust_anchors`](Self::additional_trust_anchors); an
    /// error if it has none, or one doesn't parse.
    pub fn add_trust_anchors_pem(&mut self, pem: &[u8]) -> Result<(), String> {
        use rustls::pki_types::CertificateDer;
        use rustls::pki_types::pem::PemObject;
        let certificates = CertificateDer::pem_slice_iter(pem)
            .map(|c| c.map(|c| c.to_vec()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("bad PEM: {e}"))?;
        if certificates.is_empty() {
            return Err("no certificate in the PEM".into());
        }
        self.additional_trust_anchors.extend(certificates);
        Ok(())
    }
}

/// `network::mojom::NetworkContext`: where requests go. Cheap to clone;
/// the `NetworkService` thread exits once every clone is dropped (loads
/// still in flight are then abandoned, without calling back).
#[derive(Clone)]
pub struct NetworkContext {
    jobs: mpsc::UnboundedSender<Job>,
    runtime_handle: tokio::runtime::Handle,
    blob_urls: blob::BlobUrlRegistry,
    /// The cookie database's thread: the last handle to go closes it, its
    /// changes written, whether or not the `NetworkService` thread has let
    /// the jar go by then; or [`close`](Self::close) does.
    cookie_store: Option<Arc<cookies::sqlite_persistent_cookie_store::CookieStoreThread>>,
    /// The HTTP cache's database's thread, the same.
    http_cache_store: Option<Arc<http_cache::sql_store::SqlStoreThread>>,
}

impl NetworkContext {
    /// Starts the `NetworkService` thread.
    pub fn start(params: NetworkContextParams) -> std::io::Result<Self> {
        let (jobs, mut rx) = mpsc::unbounded_channel::<Job>();
        let (store, cookie_store) = match &params.data_directory {
            Some(dir) => {
                let (store, thread, loaded) = cookies::sqlite_persistent_cookie_store::open(
                    dir,
                    cookies::sqlite_persistent_cookie_store::CommitOptions::default(),
                    None,
                )?;
                let store: Box<dyn cookies::PersistentCookieStore> = Box::new(store);
                (Some((store, loaded)), Some(Arc::new(thread)))
            }
            None => (None, None),
        };
        let (cache, http_cache_store) = match &params.http_cache_directory {
            Some(dir) => {
                let max_size = match params.http_cache_max_size {
                    0 => http_cache::disk::preferred_size_for(dir),
                    max_size => max_size,
                };
                let (cache, thread) = http_cache::HttpCache::on_disk(dir, max_size)?;
                (cache, Some(Arc::new(thread)))
            }
            None => (http_cache::HttpCache::default(), None),
        };
        let (handle_tx, handle_rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("NetworkService".into())
            .spawn(move || {
                #[expect(
                    clippy::expect_used,
                    reason = "made once, as the network service starts, before any page: it \
                              fails only when the system has no threads or descriptors left"
                )]
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime for the network service");
                let _ = handle_tx.send(runtime.handle().clone());
                runtime.block_on(async move {
                    let transport = http::HttpTransport::new(&params);
                    let websockets = websocket::WebSocketContext::new(&params);
                    let client_hints_config = client_hints::ClientHintConfig::new(&params);
                    // The context's cookies and HTTP cache, which its
                    // loads share.
                    let cookies = cookies::CookieJar::new(store);
                    while let Some(job) = rx.recv().await {
                        let job = match job {
                            Job::Load(load) => load,
                            Job::WebSocket(ws_job) => {
                                let websockets = websockets.clone();
                                let cookies = cookies.clone();
                                tokio::spawn(websocket::run_connection(
                                    websockets, cookies, ws_job,
                                ));
                                continue;
                            }
                            // Script's cookies here, in the order they
                            // came with the loads: a load after a write
                            // sends it, as the page expects. Until the
                            // profile's cookies are in, this waits, and the
                            // jobs after it too (just after the start).
                            Job::Cookies(call) => {
                                cookies.wait_for_load().await;
                                cookies.answer_script(call);
                                continue;
                            }
                            // The browser's, the same.
                            Job::Manager(call) => {
                                cookies.wait_for_load().await;
                                cookies.answer_manager(call);
                                continue;
                            }
                            // The loads after it find nothing stored before.
                            Job::ClearHttpCache(done) => {
                                cache.wait_for_load().await;
                                cache.clear(done);
                                continue;
                            }
                        };
                        let transport = transport.clone();
                        let cookies = cookies.clone();
                        let cache = cache.clone();
                        let client_hints_config = client_hints_config.clone();
                        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
                        if state.cancelled {
                            continue;
                        }
                        let task = tokio::spawn(run(
                            transport,
                            cookies,
                            cache,
                            client_hints_config,
                            job.request,
                            job.upload_body,
                            job.client_hints,
                            job.listener,
                            job.state.clone(),
                        ));
                        state.task = Some(task.abort_handle());
                    }
                });
            })?;
        let runtime_handle = handle_rx.recv().map_err(|_| {
            std::io::Error::other("network service thread exited before creating tokio runtime")
        })?;
        Ok(Self {
            jobs,
            runtime_handle,
            blob_urls: blob::BlobUrlRegistry::default(),
            cookie_store,
            http_cache_store,
        })
    }

    /// Handle to the `NetworkService` thread's single-threaded Tokio runtime,
    /// shared with sibling browser-side storage services in the same
    /// `StoragePartition` (such as `blob_storage`) to avoid spawning an extra
    /// runtime per partition. Callers must never invoke `block_on` on it from
    /// inside runtime tasks.
    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime_handle.clone()
    }

    /// Closes the profile's databases as machopo ends, whichever handles
    /// are still about (each tab's, the IO thread's): tells both threads to
    /// end, what they were told written (what loads tell them after is
    /// not), without waiting; [`closed_by`](Self::closed_by) waits.
    pub fn close(&self) {
        if let Some(store) = &self.cookie_store {
            store.close();
        }
        if let Some(store) = &self.http_cache_store {
            store.close();
        }
    }

    /// Waits until `deadline` for the databases [`close`](Self::close)
    /// closes: the names of those that haven't closed by then.
    pub fn closed_by(&self, deadline: Instant) -> Vec<&'static str> {
        let mut late = Vec::new();
        if let Some(store) = &self.cookie_store
            && !store.ended_by(deadline)
        {
            late.push("the cookie database");
        }
        if let Some(store) = &self.http_cache_store
            && !store.ended_by(deadline)
        {
            late.push("the HTTP cache's database");
        }
        late
    }

    /// Loads `request`, telling `client` of it as it goes (Chromium's
    /// `URLLoaderFactory::CreateLoaderAndStart`), on the `NetworkService`
    /// thread, unless the handle cancels it first. Never blocks.
    pub fn load(
        &self,
        request: ResourceRequest,
        at_redirects: AtRedirects,
        client: impl UrlLoaderClient + 'static,
    ) -> LoadHandle {
        self.load_with_body(request, None, at_redirects, client)
    }

    /// Like [`load`](Self::load), attaching a browser-resolved streaming
    /// [`UploadBody`] instead of an inline `request.body`.
    pub fn load_with_body(
        &self,
        request: ResourceRequest,
        upload_body: Option<UploadBody>,
        at_redirects: AtRedirects,
        client: impl UrlLoaderClient + 'static,
    ) -> LoadHandle {
        self.load_with_options(
            request,
            LoadOptions {
                upload_body,
                client_hints: ClientHintContext::default(),
            },
            at_redirects,
            client,
        )
    }

    /// Like [`load`](Self::load), attaching browser-internal [`LoadOptions`]
    /// (streaming upload body and Client Hints delegation context).
    pub fn load_with_options(
        &self,
        request: ResourceRequest,
        options: LoadOptions,
        at_redirects: AtRedirects,
        client: impl UrlLoaderClient + 'static,
    ) -> LoadHandle {
        self.start_load(
            request,
            options,
            Listener::Client {
                client: Box::new(client),
                at_redirects,
            },
        )
    }

    /// Loads `request`, telling `client` of it as it goes, on the
    /// `NetworkService` thread, unless the handle cancels it first: its
    /// body whole if it ends within [`BODY_PIPE_CAPACITY`], else its first
    /// part and a data pipe for the rest ([`BufferedLoaderClient`]). What
    /// it holds of the body before telling, no more than
    /// [`BODY_PIPE_CAPACITY`], is charged to `budget` until it is told;
    /// past the budget the load fails with `ERR_INSUFFICIENT_RESOURCES`.
    /// Never blocks.
    pub fn load_buffered(
        &self,
        request: ResourceRequest,
        options: LoadOptions,
        budget: Option<Arc<Budget>>,
        at_redirects: AtRedirects,
        client: impl BufferedLoaderClient + 'static,
    ) -> LoadHandle {
        self.start_load(
            request,
            options,
            Listener::Buffered {
                client: Box::new(client),
                at_redirects,
                budget,
            },
        )
    }

    /// Loads `request` and calls `done` with the result, on the
    /// `NetworkService` thread, unless the handle cancels it first. Never
    /// blocks. It follows redirects by itself.
    pub fn fetch(
        &self,
        request: ResourceRequest,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) -> LoadHandle {
        self.fetch_with_body(request, None, None, done)
    }

    /// Like [`fetch`](Self::fetch), attaching a browser-resolved streaming
    /// [`UploadBody`]; the body, as it comes, is charged to `budget` (what
    /// the browser keeps for the renderer that asked) until `done` has
    /// handed it on. Past it, or past [`MAX_WHOLE_BODY_BYTES`], the load
    /// fails with `ERR_INSUFFICIENT_RESOURCES`.
    pub fn fetch_with_body(
        &self,
        request: ResourceRequest,
        upload_body: Option<UploadBody>,
        budget: Option<Arc<Budget>>,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) -> LoadHandle {
        self.fetch_with_options(
            request,
            LoadOptions {
                upload_body,
                client_hints: ClientHintContext::default(),
            },
            budget,
            done,
        )
    }

    /// Like [`fetch_with_body`](Self::fetch_with_body), attaching
    /// browser-internal [`LoadOptions`].
    pub fn fetch_with_options(
        &self,
        request: ResourceRequest,
        options: LoadOptions,
        budget: Option<Arc<Budget>>,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) -> LoadHandle {
        self.start_load(
            request,
            options,
            Listener::Whole {
                on_redirect: None,
                budget,
                done: Box::new(done),
            },
        )
    }

    /// Like [`fetch`](Self::fetch), but the load stops at each redirect it
    /// would follow: `on_redirect` hears of it (on the `NetworkService`
    /// thread), and the load waits there until the handle's
    /// [`follow_redirect`](LoadHandle::follow_redirect)
    /// (`URLLoaderClient::OnReceiveRedirect`).
    pub fn fetch_with_redirects(
        &self,
        request: ResourceRequest,
        on_redirect: impl FnMut(RedirectInfo) + Send + 'static,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) -> LoadHandle {
        self.fetch_with_redirects_and_body(request, None, None, on_redirect, done)
    }

    /// Like [`fetch_with_redirects`](Self::fetch_with_redirects), attaching a
    /// browser-resolved streaming [`UploadBody`], and charging the body to
    /// `budget` as [`fetch_with_body`](Self::fetch_with_body) does.
    pub fn fetch_with_redirects_and_body(
        &self,
        request: ResourceRequest,
        upload_body: Option<UploadBody>,
        budget: Option<Arc<Budget>>,
        on_redirect: impl FnMut(RedirectInfo) + Send + 'static,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) -> LoadHandle {
        self.fetch_with_redirects_and_options(
            request,
            LoadOptions {
                upload_body,
                client_hints: ClientHintContext::default(),
            },
            budget,
            on_redirect,
            done,
        )
    }

    /// Like [`fetch_with_redirects_and_body`](Self::fetch_with_redirects_and_body),
    /// attaching browser-internal [`LoadOptions`].
    pub fn fetch_with_redirects_and_options(
        &self,
        request: ResourceRequest,
        options: LoadOptions,
        budget: Option<Arc<Budget>>,
        on_redirect: impl FnMut(RedirectInfo) + Send + 'static,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) -> LoadHandle {
        self.start_load(
            request,
            options,
            Listener::Whole {
                on_redirect: Some(Box::new(on_redirect)),
                budget,
                done: Box::new(done),
            },
        )
    }

    fn start_load(
        &self,
        request: ResourceRequest,
        options: LoadOptions,
        listener: Listener,
    ) -> LoadHandle {
        let state = Arc::new(Mutex::new(LoadState::default()));
        let job = Job::Load(Load {
            request,
            upload_body: options.upload_body,
            client_hints: options.client_hints,
            listener,
            state: state.clone(),
        });
        if self.jobs.send(job).is_err() {
            tracing::warn!("network service is gone; dropping request");
        }
        LoadHandle { state }
    }

    /// The cookies of `url` script sees (`document.cookie`'s getter,
    /// `RestrictedCookieManager::GetCookiesString`), from where `trusted`
    /// (a document's loader's) says, given to `done` on the
    /// `NetworkService` thread, once the profile's cookies are in; an
    /// empty string for none, or if the network service has gone.
    pub fn get_cookies_for_script(
        &self,
        url: url::Url,
        trusted: TrustedParams,
        done: impl FnOnce(String) + Send + 'static,
    ) {
        self.send_cookies(cookies::ScriptCookies::Get {
            url,
            trusted,
            done: Box::new(done),
        });
    }

    /// Sets `line` as script sets it at `url` (`document.cookie`'s setter,
    /// `SetCookieFromString`), from where `trusted` says: after the calls
    /// before it, before those after.
    pub fn set_cookie_from_script(&self, url: url::Url, trusted: TrustedParams, line: String) {
        self.send_cookies(cookies::ScriptCookies::Set { url, trusted, line });
    }

    /// Whether the cookie policy lets a document at `url`, where `trusted`
    /// says, have every cookie, not partitioned ones alone
    /// (`navigator.cookieEnabled`, `CookiesEnabledFor`), given to `done` as
    /// [`get_cookies_for_script`](Self::get_cookies_for_script)'s.
    pub fn cookies_enabled_for(
        &self,
        url: url::Url,
        trusted: TrustedParams,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        self.send_cookies(cookies::ScriptCookies::Enabled {
            url,
            trusted,
            done: Box::new(done),
        });
    }

    /// The cookies each of `urls` could get in any context (`HttpOnly`
    /// ones too), in the partition of a frame of it in a top-level frame
    /// at `top_frame` too, each once (`CookieManager::GetCookieList`, as
    /// DevTools asks): given to `done` on the `NetworkService` thread,
    /// once the profile's cookies are in; none if the network service has
    /// gone.
    pub fn get_cookie_list(
        &self,
        urls: Vec<url::Url>,
        top_frame: Option<url::Url>,
        done: impl FnOnce(Vec<cookies::CanonicalCookie>) + Send + 'static,
    ) {
        self.send_manager(cookies::CookieManagerCall::GetList {
            urls,
            top_frame,
            done: Box::new(done),
        });
    }

    /// Every cookie (`CookieManager::GetAllCookies`), as
    /// [`get_cookie_list`](Self::get_cookie_list)'s.
    pub fn get_all_cookies(
        &self,
        done: impl FnOnce(Vec<cookies::CanonicalCookie>) + Send + 'static,
    ) {
        self.send_manager(cookies::CookieManagerCall::GetAll {
            done: Box::new(done),
        });
    }

    /// Sets each of `cookies`, as from its own `https:` URL, in any context
    /// (`SetCanonicalCookie`, as DevTools sets one): whether each was, to
    /// `done`.
    pub fn set_canonical_cookies(
        &self,
        cookies: Vec<cookies::CanonicalCookie>,
        done: impl FnOnce(Vec<bool>) + Send + 'static,
    ) {
        self.send_manager(cookies::CookieManagerCall::Set {
            cookies,
            done: Box::new(done),
        });
    }

    /// Deletes the cookies `filter` takes (`CookieManager::DeleteCookies`):
    /// how many, to `done`.
    pub fn delete_cookies(
        &self,
        filter: cookies::CookieDeletionFilter,
        done: impl FnOnce(usize) + Send + 'static,
    ) {
        self.send_manager(cookies::CookieManagerCall::Delete {
            filter,
            done: Box::new(done),
        });
    }

    /// Drops every response the HTTP cache keeps
    /// (`NetworkContext::ClearHttpCache`), then calls `done` on the
    /// `NetworkService` thread: a load asked for after this finds none of
    /// them.
    pub fn clear_http_cache(&self, done: impl FnOnce() + Send + 'static) {
        if self.jobs.send(Job::ClearHttpCache(Box::new(done))).is_err() {
            tracing::warn!("network service is gone; dropping the browser's clearing its cache");
        }
    }

    fn send_manager(&self, call: cookies::CookieManagerCall) {
        if self.jobs.send(Job::Manager(call)).is_err() {
            tracing::warn!("network service is gone; dropping the browser's cookie call");
        }
    }

    /// Opens an RFC 6455 WebSocket connection on the `NetworkService` thread,
    /// delivering ordered [`protocol::websocket::WebSocketClientEvent`] values
    /// to `on_event`.
    pub fn connect_websocket(
        &self,
        open: WebSocketOpenParams,
        on_event: Box<dyn WebSocketEvents>,
    ) -> WebSocketHandle {
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let flow = Arc::new(Default::default());
        let handle = WebSocketHandle::new(commands_tx, Arc::clone(&flow));
        let socket_id = open.socket_id;
        let job = websocket::WebSocketJob {
            open,
            commands: commands_rx,
            flow,
            on_event,
        };
        if let Err(mpsc::error::SendError(Job::WebSocket(mut rejected))) =
            self.jobs.send(Job::WebSocket(job))
        {
            websocket::emit_closed(
                &rejected.flow,
                &mut *rejected.on_event,
                socket_id,
                true,
                false,
                1006,
                String::new(),
            );
        }
        handle
    }

    fn send_cookies(&self, call: cookies::ScriptCookies) {
        if self.jobs.send(Job::Cookies(call)).is_err() {
            tracing::warn!("network service is gone; dropping script's cookies");
        }
    }

    /// `URL.createObjectURL`'s `url` stands for a blob of `bytes` and
    /// `mime_type`, owned by `owner_renderer` (and `owner_worker` when a
    /// worker created it) and authorised by `partition`: unless another
    /// renderer or partition already registered it, which keeps it.
    #[expect(
        clippy::too_many_arguments,
        reason = "separates lifetime ownership (renderer/worker), partition authorisation, and blob payload"
    )]
    pub fn register_blob_url(
        &self,
        owner_renderer: u64,
        owner_worker: Option<protocol::WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        bytes: bytes::Bytes,
        policy_container: policy_container::PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        self.blob_urls.register(
            owner_renderer,
            owner_worker,
            partition,
            url,
            mime_type,
            bytes,
            policy_container,
        )
    }

    /// Registers a `blob:` URL backed by arbitrary [`BlobContent`] (inline
    /// bytes, a lazy browser-managed [`BlobSource`], or [`BlobContent::Broken`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "separates lifetime ownership (renderer/worker), partition authorisation, and blob payload"
    )]
    pub fn register_blob_url_content(
        &self,
        owner_renderer: u64,
        owner_worker: Option<protocol::WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        content: BlobContent,
        policy_container: policy_container::PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        self.blob_urls.register_content(
            owner_renderer,
            owner_worker,
            partition,
            url,
            mime_type,
            content,
            policy_container,
        )
    }

    /// The policy container of the document or worker that made the `blob:`
    /// URL `url` (`register_blob_url`'s), which a document or worker of it
    /// inherits: an empty one for one no renderer registered.
    pub fn blob_url_policy_container(&self, url: &str) -> policy_container::PolicyContainer {
        self.blob_urls.policy_container(url)
    }

    /// `url` no longer stands for its blob for subresource loads if
    /// `requester` matches its partition: on the thread its loads come
    /// through, in order with them.
    pub fn revoke_blob_url(&self, requester: &BlobPartition, url: &str) {
        self.blob_urls.revoke(requester, url);
    }

    /// `url` no longer stands for its blob for navigations either if
    /// `requester` matches its partition: on the thread its navigations are
    /// handled on, in order with them.
    pub fn forget_blob_url(&self, requester: &BlobPartition, url: &str) {
        self.blob_urls.forget(requester, url);
    }

    /// Marks every blob URL registered by `worker` in `owner_renderer` as
    /// revoked for subresource loads, returning their normalized URLs for the
    /// UI thread to forget in navigation order.
    pub fn revoke_blob_urls_of_worker(
        &self,
        owner_renderer: u64,
        worker: protocol::WorkerToken,
    ) -> Vec<String> {
        self.blob_urls.revoke_of_worker(owner_renderer, worker)
    }

    /// Every blob URL renderer `owner` registered goes: it has gone.
    pub fn revoke_blob_urls_of(&self, owner: u64) {
        self.blob_urls.revoke_all_of(owner);
    }

    /// Loads the `blob:` URL `request` is for, now, on the calling thread:
    /// for `requester` (a subresource: only a URL in the same partition and
    /// not revoked), or for a navigation (`None`).
    pub fn load_blob_url(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
    ) -> LoadResult {
        let start = ipc::TimeTicks::now();
        self.blob_urls.load(request, requester).map(|mut response| {
            response.head.timing = Some(url_loader::local_timing(start));
            response
        })
    }

    /// Opens the `blob:` URL `request` synchronously on the calling thread
    /// (preserving revoke ordering), returning either inline bytes or a lazy
    /// streaming `ipc::data_pipe::Consumer`.
    pub fn open_blob_url(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
    ) -> Result<StreamingBlobResponse, NetError> {
        let start = ipc::TimeTicks::now();
        self.blob_urls
            .open(request, requester, true)
            .map(|mut response| {
                response.head.timing = Some(url_loader::local_timing(start));
                response
            })
    }

    /// Loads the `blob:` URL `request`, resolving authorization synchronously on
    /// the calling thread; inline blobs invoke `done` immediately, while
    /// streaming sources drain asynchronously on the shared tokio runtime,
    /// into a buffer charged to `budget` (what the browser keeps for the
    /// renderer that asked) until `done` has handed it on. One past the
    /// budget, or past [`MAX_WHOLE_BODY_BYTES`], fails at once with
    /// `ERR_INSUFFICIENT_RESOURCES`.
    pub fn load_blob_url_async(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
        budget: Option<&Arc<Budget>>,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) {
        self.load_blob_url_async_inner(request, requester, true, budget, done);
    }

    /// UI-thread-ordered variant of [`Self::load_blob_url_async`] for
    /// consumers governed by [`Self::forget_blob_url`].
    pub fn load_blob_url_ui_ordered_async(
        &self,
        request: &ResourceRequest,
        requester: &BlobPartition,
        budget: Option<&Arc<Budget>>,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) {
        self.load_blob_url_async_inner(request, Some(requester), false, budget, done);
    }

    fn load_blob_url_async_inner(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
        check_revoked: bool,
        budget: Option<&Arc<Budget>>,
        done: impl FnOnce(LoadResult) + Send + 'static,
    ) {
        let start = ipc::TimeTicks::now();
        match self.blob_urls.open(request, requester, check_revoked) {
            Err(err) => done(Err(err)),
            Ok(mut opened) => {
                opened.head.timing = Some(url_loader::local_timing(start));
                match opened.body {
                    StreamingBlobBody::Bytes(bytes) => done(Ok(ResourceResponse {
                        head: opened.head,
                        encoded_body_length: 0,
                        body: bytes.into(),
                    })),
                    StreamingBlobBody::Pipe(consumer) => {
                        let url = request.url.clone();
                        let head = opened.head;
                        let expected_len = opened.expected_len;
                        let charge = match charge_whole_body(&url, expected_len, budget) {
                            Ok(charge) => charge,
                            Err(err) => return done(Err(err)),
                        };
                        drop(self.runtime_handle.spawn(async move {
                            let result = match drain_consumer_exact(consumer, expected_len).await {
                                Ok(bytes) => Ok(ResourceResponse {
                                    head,
                                    encoded_body_length: 0,
                                    body: bytes.into(),
                                }),
                                Err(err) => Err(NetError::new(
                                    NetErrorCode::Failed,
                                    format!("{url}: {err}"),
                                )),
                            };
                            done(result);
                            // Handed on, or gone.
                            drop(charge);
                        }));
                    }
                }
            }
        }
    }

    /// Loads the `blob:` URL `request` within `requester`'s partition for a
    /// UI-thread-ordered consumer (such as `SharedWorker` script resolution):
    /// still enforces partition ownership, while relying on UI-thread
    /// [`Self::forget_blob_url`] ordering rather than the earlier IO-thread
    /// `revoked` flag.
    pub fn load_blob_url_ui_ordered(
        &self,
        request: &ResourceRequest,
        requester: &BlobPartition,
    ) -> LoadResult {
        let start = ipc::TimeTicks::now();
        self.blob_urls
            .load_ui_ordered(request, requester)
            .map(|mut response| {
                response.head.timing = Some(url_loader::local_timing(start));
                response
            })
    }
}

/// One load's task on the `NetworkService` thread: loads `request` and tells
/// its listener.
#[expect(
    clippy::too_many_arguments,
    reason = "internal network-service task entry carrying shared handles and per-load options"
)]
async fn run(
    transport: http::HttpTransport,
    cookies: cookies::CookieJar,
    cache: http_cache::HttpCache,
    client_hints_config: client_hints::ClientHintConfig,
    request: ResourceRequest,
    upload_body: Option<UploadBody>,
    client_hints: ClientHintContext,
    listener: Listener,
    state: Arc<Mutex<LoadState>>,
) {
    match listener {
        Listener::Whole {
            mut on_redirect,
            budget,
            done,
        } => {
            let mut charge = budget.as_ref().map(Budget::empty_charge);
            let redirects = on_redirect.as_mut().map(|tell| Redirects {
                tell: &mut **tell,
                state,
            });
            let result = match url_loader::load(
                &transport,
                &cookies,
                &cache,
                &client_hints_config,
                &client_hints,
                &request,
                upload_body,
                redirects,
            )
            .await
            {
                Ok(response) => collect(response, charge.as_mut()).await,
                Err(err) => Err(err),
            };
            if let Err(err) = &result {
                log_failure(&request, err);
            }
            done(result);
            // The body is handed on (in the message `done` sent) or gone:
            // the browser keeps none of it for the renderer now.
            drop(charge);
        }
        Listener::Client {
            mut client,
            at_redirects,
        } => {
            let result = {
                let mut tell = |redirect| client.on_receive_redirect(redirect);
                let redirects = (at_redirects == AtRedirects::Wait).then(|| Redirects {
                    tell: &mut tell,
                    state,
                });
                url_loader::load(
                    &transport,
                    &cookies,
                    &cache,
                    &client_hints_config,
                    &client_hints,
                    &request,
                    upload_body,
                    redirects,
                )
                .await
            };
            let status = match result {
                Ok(response) => stream_body(response, &mut *client).await,
                Err(err) => CompletionStatus {
                    error: Some(err),
                    encoded_body_length: 0,
                    completion_time: TimeTicks::now(),
                },
            };
            if let Some(err) = &status.error {
                log_failure(&request, err);
            }
            client.on_complete(status);
        }
        Listener::Buffered {
            mut client,
            at_redirects,
            budget,
        } => {
            let result = {
                let mut tell = |redirect| client.on_receive_redirect(redirect);
                let redirects = (at_redirects == AtRedirects::Wait).then(|| Redirects {
                    tell: &mut tell,
                    state,
                });
                url_loader::load(
                    &transport,
                    &cookies,
                    &cache,
                    &client_hints_config,
                    &client_hints,
                    &request,
                    upload_body,
                    redirects,
                )
                .await
            };
            let mut charge = budget.as_ref().map(Budget::empty_charge);
            let filling = match result {
                Ok(response) => buffered::fill(response, charge.as_mut()).await,
                Err(err) => buffered::Filling::Whole(Err(err)),
            };
            match filling {
                buffered::Filling::Whole(result) => {
                    if let Err(err) = &result {
                        log_failure(&request, err);
                    }
                    client.on_whole(result);
                    // The body is handed on (in the message the client
                    // sent) or gone.
                    drop(charge);
                }
                buffered::Filling::Filled {
                    head,
                    first,
                    over,
                    mut body,
                } => {
                    let url = head.url.clone();
                    let (producer, consumer) = data_pipe::create(BODY_PIPE_CAPACITY);
                    client.on_receive_response(head, first, consumer);
                    // Its first part is handed on: of the body the browser
                    // keeps now only what the pipe holds, as for a
                    // streaming load.
                    drop(charge);
                    let status = buffered::pump(&url, over, &mut body, producer).await;
                    if let Some(err) = &status.error {
                        log_failure(&request, err);
                    }
                    client.on_complete(status);
                }
            }
        }
    }
}

/// A charge to `budget` for a body of `len` the browser is to take whole,
/// if there is room for it.
fn charge_whole_body(
    url: &str,
    len: u64,
    budget: Option<&Arc<Budget>>,
) -> Result<Option<Charge>, NetError> {
    if usize::try_from(len).map_or(true, |len| len > MAX_WHOLE_BODY_BYTES) {
        return Err(more_than_a_message(url));
    }
    budget
        .map(|budget| budget.try_charge(len))
        .transpose()
        .map_err(|_| past_the_budget(url))
}

fn more_than_a_message(url: &str) -> NetError {
    NetError::new(
        NetErrorCode::InsufficientResources,
        format!("{url}: the body is more than a message carries"),
    )
}

fn past_the_budget(url: &str) -> NetError {
    NetError::new(
        NetErrorCode::InsufficientResources,
        format!("{url}: the body is past what the browser keeps for the renderer"),
    )
}

/// `response` with all of its body, read into one buffer, each piece
/// charged to `charge` as it comes; a body past [`MAX_WHOLE_BODY_BYTES`] or
/// past the charge's budget fails as it gets there.
async fn collect(response: url_loader::Response, mut charge: Option<&mut Charge>) -> LoadResult {
    let url_loader::Response {
        mut head,
        mut body,
        local,
    } = response;
    let mut pieces = Vec::new();
    let mut len: usize = 0;
    while let Some(piece) = body.next().await? {
        len = len
            .checked_add(piece.len())
            .filter(|&len| len <= MAX_WHOLE_BODY_BYTES)
            .ok_or_else(|| more_than_a_message(head.url.as_str()))?;
        if let Some(charge) = charge.as_deref_mut() {
            charge
                .grow(u64::try_from(piece.len()).unwrap_or(u64::MAX))
                .map_err(|_| past_the_budget(head.url.as_str()))?;
        }
        pieces.push(piece);
    }
    let end = TimeTicks::now();
    if let Some(timing) = &mut head.timing {
        // A local scheme's response is timed whole: no head before the body.
        if local {
            timing.receive_headers_end = end;
        }
        timing.response_end = end;
    }
    Ok(ResourceResponse {
        head,
        encoded_body_length: body.encoded_length(),
        body: url_loader::concat(pieces).into(),
    })
}

/// Tells `client` of `response`'s head and writes its body into the pipe
/// it reads, as it comes; how that ended.
async fn stream_body(
    response: url_loader::Response,
    client: &mut dyn UrlLoaderClient,
) -> CompletionStatus {
    let url_loader::Response { head, mut body, .. } = response;
    let url = head.url.clone();
    let (producer, consumer) = data_pipe::create(BODY_PIPE_CAPACITY);
    client.on_receive_response(head, consumer);
    buffered::pump(&url, Bytes::new(), &mut body, producer).await
}

fn log_failure(request: &ResourceRequest, err: &NetError) {
    tracing::debug!(url = %request.url, code = err.code.name(), detail = %err.detail, "load failed");
}
