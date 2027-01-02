//! Network (`//services/network`): loads `http:`, `https:`, `file:` and `data:`
//! URLs for the browser (navigations) and, through it, the renderer
//! (subresources); and the `blob:` URLs renderers register (`blob`).
//!
//! Everything runs on one thread, `NetworkService`, with a tokio runtime on
//! it, so neither the UI thread nor a renderer ever waits on the network.
//! [`NetworkContext`] is the handle callers keep. Its [`load`] tells a
//! [`UrlLoaderClient`] of the load as it goes (Chromium's
//! `URLLoaderClient`): the response's head with a data pipe its body comes
//! through, then how it ended, on that thread; and gives a [`LoadHandle`]
//! that can cancel the load. One who takes the body in one piece reads the
//! pipe to its end (Chromium's network service gives every body a pipe); a
//! `blob:` URL's is loaded so too ([`NetworkContext::load_blob_url`]).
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
mod blocked_loopback;
mod clear_site_data;
pub mod client_hints;
mod content_encoding;
pub mod cookies;
mod corp;
mod cors;
mod cors_preflight_cache;
pub mod cross_origin_embedder_policy;
pub mod cross_origin_opener_policy;
mod data;
mod database_thread;
mod file;
pub mod frame_ancestors;
mod host_mapping;
mod http;
mod http_cache;
mod idle_memory;
mod keepalive;
mod media_urls;
mod mime;
mod orb;
pub mod origin_agent_cluster;
pub mod policy_container;
pub mod referrer;
pub mod reporting;
mod request_groups;
mod sec_fetch;
mod security;
pub mod test_server;
mod tls;
mod transport_security;
mod url_loader;
mod websocket;

use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use base::AtomicSequenceNumber;
use base::memory::{self, Part};

use ipc::TimeTicks;
use ipc::data_pipe;
use protocol::network::{
    CompletionStatus, LoadResult, NetError, NetErrorCode, RedirectInfo, ResourceRequest,
    ResourceResponse, ResponseHead, TrustedParams,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

pub use blob::{BlobContent, BlobPartition, BlobUrlTaken};
pub use blob_source::{BlobSource, UploadBody, UploadBodyPart};
pub use clear_site_data::ClearSiteDataDelegate;
pub use client_hints::{ClientHintContext, ClientHintPolicy, MAX_ACCEPT_CH_ORIGINS};
pub use cookies::{
    CanonicalCookie, CookieCryptoDelegate, CookieCryptoInit, CookieInclusionStatus, CookieMonster,
    CookieOptions, CookiePriority, CookieSameSite, CookieSourceType, CookieValueCrypto,
    ExclusionReason, ParsedCookie, SameSiteCookieContext, StorageAccessPolicy,
    is_potentially_trustworthy,
};
pub use corp::blocks_navigation;
pub use file::{file_path, file_url};
pub use host_mapping::{HostMapping, HostMappingRules};
pub use keepalive::{MAX_KEEPALIVE_LOADS, MAX_KEEPALIVE_LOADS_PER_TOP_FRAME, TopFrameId};
pub use media_urls::MediaUrls;
pub use reporting::{
    CoepReportingContext, CspReportUriRequest, QueuedReport, ReportingSourceId,
    ReportingSourceRegistration, encode_test_report_body,
};
#[doc(hidden)]
pub use request_groups::GroupState;
pub use url_loader::concat;
pub use websocket::{
    WebSocketEvents, WebSocketHandle, WebSocketOpenParams, is_blocked_port,
    is_mixed_content_websocket,
};

/// The most of a response's body written and not yet read, and so the
/// longest ring its pipe takes across a channel: Chromium's on ChromeOS
/// and 32-bit platforms (`GetDataPipeDefaultAllocationSize`). Its 64-bit
/// desktops' 2 MiB loaded large bodies no faster here, and a renderer's
/// rings would hold a quarter as many bodies of unknown length at once.
pub const BODY_PIPE_CAPACITY: usize = 512 * 1024;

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

/// What a load asks of each redirect before it goes on to it, or tells of
/// it: the browser's check of a redirect it follows itself, which the
/// renderer doesn't see (Chromium's `KeepAliveURLLoader::
/// IsRedirectAllowedByCSP` for one: the request's Content Security
/// Policy). One it refuses ends the load with the error it gives, as a
/// load that failed there; called on the `NetworkService` thread.
pub type RedirectCheck =
    Box<dyn FnMut(&url::Url, Option<&url::Url>) -> Result<(), NetError> + Send>;

/// What a load does at a redirect it would follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtRedirects {
    /// Follows it, telling no one.
    Follow,
    /// Tells of it and waits until its handle follows it.
    Wait,
}

/// Who hears of a load ([`NetworkContext::load`]'s client), and what the
/// load does at redirects.
struct Listener {
    client: Box<dyn UrlLoaderClient>,
    at_redirects: AtRedirects,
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
    /// Reporting API v1 source lifecycle and report queuing.
    Reporting(reporting::ReportingCommand),
}

/// Browser-internal per-request options supplied alongside a
/// [`ResourceRequest`] (never serialized over IPC).
#[derive(Default)]
pub struct LoadOptions {
    pub upload_body: Option<UploadBody>,
    pub client_hints: ClientHintContext,
    /// The top-level document a keepalive request is counted under (the
    /// loader's: Chromium's factory's `top_frame_id`); none, in the total
    /// alone.
    pub top_frame: Option<TopFrameId>,
    /// Asked of each of its redirects.
    pub redirect_check: Option<RedirectCheck>,
    /// Which URLs that nothing here loads it may be redirected to, as a
    /// navigation may to another program's (`slack:`; Chromium's
    /// `IsSafeRedirectTarget`): a client that waits at redirects is told of
    /// one as of any, and is to end the load there, which fails if it goes
    /// on. None: a redirect to anything but HTTP is an error.
    pub external_redirects: Option<fn(&url::Url) -> bool>,
    /// Browser-internal COEP CORP reporting metadata for subresource loads
    /// initiated by a document or worker with enforced or report-only COEP.
    pub coep_reporting: Option<Box<CoepReportingContext>>,
    /// Whether the requesting context prohibits mixed security contexts
    /// (Mixed Content Level 2 §3.1, OR'd across ancestors).
    pub prohibits_mixed_security_contexts: bool,
    /// Authoritative `block-all-mixed-content` / `upgrade-insecure-requests`
    /// policy for redirect upgrading in `url_loader`.
    pub insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Initiator's `upgrade_insecure_navigations_set` for upgrading insecure
    /// redirect hops of navigation requests whose target `(host, port)` is in
    /// the set (W3C Upgrade Insecure Requests §4.1).
    pub upgrade_insecure_navigations: Arc<[site::mixed_content::UpgradeInsecureNavigationHost]>,
    /// What opaque response blocking knows from the earlier requests of the
    /// document that makes this one. None: nothing, and it isn't to learn.
    pub media_urls: Option<MediaUrls>,
}

struct Load {
    request: ResourceRequest,
    upload_body: Option<UploadBody>,
    client_hints: ClientHintContext,
    top_frame: Option<TopFrameId>,
    redirect_check: Option<RedirectCheck>,
    external_redirects: Option<fn(&url::Url) -> bool>,
    coep_reporting: Option<Box<CoepReportingContext>>,
    prohibits_mixed_security_contexts: bool,
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    upgrade_insecure_navigations: Arc<[site::mixed_content::UpgradeInsecureNavigationHost]>,
    media_urls: Option<MediaUrls>,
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
    /// What it asks of its redirects from its detach on, till the load
    /// takes it.
    detached_check: Option<RedirectCheck>,
}

/// What a load does at the redirects it would follow: asks its check, and
/// (one that waits at them) tells of each and waits.
struct Redirects<'a> {
    /// None: it follows them itself.
    tell: Option<&'a mut (dyn FnMut(RedirectInfo) + Send)>,
    check: Option<RedirectCheck>,
    /// [`LoadOptions::external_redirects`].
    external: Option<fn(&url::Url) -> bool>,
    state: Arc<Mutex<LoadState>>,
}

impl Redirects<'static> {
    /// Redirect handling for internal loads (`ReportingService` uploads) that
    /// follow redirects without waiting on a client or custom redirect check.
    pub(crate) fn follow() -> Self {
        Self {
            tell: None,
            check: None,
            external: None,
            state: Arc::new(Mutex::new(LoadState::default())),
        }
    }
}

impl Redirects<'_> {
    /// Whether it tells of a redirect and waits.
    fn waits(&self) -> bool {
        self.tell.is_some()
    }

    /// Whether a redirect may lead to `next`, which nothing here loads.
    fn may_leave_for(&self, next: &url::Url) -> bool {
        self.external.is_some_and(|is_external| is_external(next))
    }

    /// Its check's answer for a redirect to `next` (with `pre_upgrade` set
    /// when `upgrade-insecure-requests` rewrote its scheme), as it is about to
    /// be told of or followed. A load detached since asks the check its detach
    /// brought.
    fn check(&mut self, next: &url::Url, pre_upgrade: Option<&url::Url>) -> Result<(), NetError> {
        if let Some(check) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detached_check
            .take()
        {
            self.check = Some(check);
        }
        match &mut self.check {
            Some(check) => check(next, pre_upgrade),
            None => Ok(()),
        }
    }

    /// Tells of `redirect`, to `next`, and waits until the load's handle
    /// follows it; one detached as it waits is followed by no one, and its
    /// detach's check is asked of it.
    async fn wait_at(
        &mut self,
        redirect: RedirectInfo,
        next: &url::Url,
        pre_upgrade: Option<&url::Url>,
    ) -> Result<(), NetError> {
        let Some(tell) = self.tell.as_mut() else {
            return Ok(());
        };
        let (follow, followed) = oneshot::channel();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // No one is there to follow it: it goes on.
            if state.detached {
                return Ok(());
            }
            // Before telling, so a follow that comes at once finds it.
            state.follow = Some(follow);
        }
        tell(redirect);
        // The state keeps the sender until the handle follows: this only
        // ends when it does (or the task is aborted).
        let _ = followed.await;
        let detached = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detached;
        if detached {
            return self.check(next, pre_upgrade);
        }
        Ok(())
    }
}

/// How long a load goes on once its handle is detached (Chromium's
/// `kDefaultDisconnectedKeepAliveURLLoaderTimeout`): a page's keepalive
/// request outlives it by this much at most.
pub const DETACHED_LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// A load in flight (Chromium's `URLLoader` remote): cancelling it drops
/// the load, which never calls back; dropping the handle without
/// cancelling leaves it running (or, at a redirect, waiting for good).
pub struct LoadHandle {
    state: Arc<Mutex<LoadState>>,
    /// The runtime its task is on, where it is stopped once detached for
    /// as long as it may be.
    runtime: tokio::runtime::Handle,
    detached_timeout: Duration,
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
    /// too), asking `redirect_check` of each, and stops it as
    /// [`cancel`](Self::cancel) does once its time is up
    /// ([`DETACHED_LOAD_TIMEOUT`]): a keepalive request whose client has
    /// gone (Chromium's `KeepAliveURLLoader` taking over as its renderer
    /// disconnects, checking its redirects, and deleting itself when its
    /// `disconnected_loader_timer_` fires).
    pub fn detach(self, redirect_check: Option<RedirectCheck>) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.detached = true;
            state.detached_check = redirect_check;
            if let Some(follow) = state.follow.take() {
                let _ = follow.send(());
            }
        }
        let Self {
            state,
            runtime,
            detached_timeout,
        } = self;
        // On its task's runtime, as nothing else holds it from here; one
        // over by then is stopped for nothing. A runtime that has ended
        // drops this, as it did the load.
        runtime.spawn(async move {
            tokio::time::sleep(detached_timeout).await;
            stop(&state);
        });
    }

    /// Stops the load (closing the `URLLoader` pipe): it stops at its next
    /// wait, without calling back; one that called back already is over.
    pub fn cancel(self) {
        stop(&self.state);
    }
}

/// Stops a load: one not started yet won't start.
fn stop(state: &Mutex<LoadState>) {
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    state.cancelled = true;
    if let Some(task) = state.task.take() {
        task.abort();
    }
}

/// `network::mojom::NetworkContextParams`, the part of it machopo has: the
/// user agent, Client Hints metadata, default `Accept-Language`, and what only
/// web tests set.
#[derive(Clone)]
pub struct NetworkContextParams {
    /// What requests send as `User-Agent`: the browser's, the one
    /// `navigator.userAgent` answers too. Empty: none.
    pub user_agent: String,
    /// Structured User-Agent Client Hints metadata sent as `Sec-CH-UA*` on
    /// potentially trustworthy HTTP requests (Chromium's
    /// `blink::UserAgentMetadata`). `None` disables `Sec-CH-UA*` attachment.
    pub user_agent_metadata: Option<site::user_agent::UserAgentMetadata>,
    /// `Accept-Language` of the non-preflight HTTP requests that did not specify one
    /// (Chromium's `NetworkContextParams::accept_language`): the browser's, the
    /// languages `navigator.languages` answers too. Empty: none.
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
    /// persistent cookies are kept in its `Cookies` database when
    /// [`cookie_crypto`](Self::cookie_crypto) is also set. None: in memory
    /// alone.
    pub data_directory: Option<std::path::PathBuf>,
    /// Encryptor delegate for the on-disk `Cookies` database (Chromium's
    /// `net::CookieCryptoDelegate`). When `None` with a disk
    /// `data_directory`, persistent cookies fail closed to in-memory-only so
    /// plaintext cookie values are never written to disk.
    pub cookie_crypto: Option<Arc<dyn CookieCryptoDelegate>>,
    /// Read-only Storage Access grant lookup (`ContentSettingsType::STORAGE_ACCESS`),
    /// injected by `browser`. `None` fails closed (all third-party sites are
    /// treated as ungranted).
    pub storage_access_policy: Option<Arc<dyn StorageAccessPolicy>>,
    /// The HTTP cache's folder (`NetworkContextFilePaths::
    /// http_cache_directory`): responses are kept in its `Cache` database,
    /// made with the folder if it isn't there. None: in memory alone.
    pub http_cache_directory: Option<std::path::PathBuf>,
    /// The most the HTTP cache on disk keeps, in bytes
    /// (`NetworkContextParams::http_cache_max_size`); 0: as Chromium's
    /// `PreferredCacheSize` makes of what its disk has free.
    pub http_cache_max_size: u64,
    /// How long a load waits for another of the same URL before it goes past
    /// the HTTP cache (Chromium's 20 seconds; tests make it shorter).
    pub http_cache_lock_timeout: Duration,
    /// Loopback TCP ports blocked from web-originated HTTP(S) and WebSocket
    /// requests (e.g., local DevTools or WebDriver control servers).
    pub blocked_loopback_ports: Vec<u16>,
    /// How long a load goes on once its handle is detached
    /// ([`DETACHED_LOAD_TIMEOUT`]; tests make it shorter).
    pub detached_load_timeout: Duration,
}

impl std::fmt::Debug for NetworkContextParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkContextParams")
            .field("user_agent", &self.user_agent)
            .field("user_agent_metadata", &self.user_agent_metadata)
            .field("accept_language", &self.accept_language)
            .field("host_resolver_rules", &self.host_resolver_rules)
            .field("additional_trust_anchors", &self.additional_trust_anchors)
            .field("data_directory", &self.data_directory)
            .field(
                "cookie_crypto",
                &self
                    .cookie_crypto
                    .as_ref()
                    .map(|_| "<CookieCryptoDelegate>"),
            )
            .field(
                "storage_access_policy",
                &self
                    .storage_access_policy
                    .as_ref()
                    .map(|_| "<StorageAccessPolicy>"),
            )
            .field("http_cache_directory", &self.http_cache_directory)
            .field("http_cache_max_size", &self.http_cache_max_size)
            .field("http_cache_lock_timeout", &self.http_cache_lock_timeout)
            .field("blocked_loopback_ports", &self.blocked_loopback_ports)
            .field("detached_load_timeout", &self.detached_load_timeout)
            .finish()
    }
}

impl Default for NetworkContextParams {
    fn default() -> Self {
        Self {
            user_agent: String::new(),
            user_agent_metadata: Some(site::user_agent::UserAgentMetadata::default_for_platform()),
            accept_language: String::new(),
            host_resolver_rules: HostMappingRules::default(),
            additional_trust_anchors: Vec::new(),
            data_directory: None,
            cookie_crypto: None,
            storage_access_policy: None,
            http_cache_directory: None,
            http_cache_max_size: 0,
            http_cache_lock_timeout: http_cache::LOCK_TIMEOUT,
            blocked_loopback_ports: Vec::new(),
            detached_load_timeout: DETACHED_LOAD_TIMEOUT,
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
    /// The HSTS (`TransportSecurity`) database owner: kept on `NetworkContext`
    /// handles alone so dropping the last handle flushes and joins any active
    /// background store thread.
    transport_security_owner: Arc<transport_security::TransportSecurityOwner>,
    /// Optional browser-side delegate invoked when a response carries
    /// `Clear-Site-Data` (`"storage"` or `"cache"` / `"*"`).
    clear_site_data_delegate: Arc<OnceLock<Arc<dyn ClearSiteDataDelegate>>>,
    /// Loopback ports blocked from web-originated HTTP(S) and WebSocket
    /// requests; updated dynamically when local control servers bind port 0.
    blocked_loopback: blocked_loopback::BlockedLoopbackPorts,
    /// The HTTP transport's: kept here only for tests to look at.
    request_groups: Arc<request_groups::RequestGroups>,
    /// How long a load goes on once its handle is detached.
    detached_load_timeout: Duration,
    /// The keepalive loads going: the `NetworkService` thread's, kept here
    /// only for tests to look at.
    keepalive_loads: keepalive::KeepaliveCounts,
    /// Monotonic allocator for per-document / per-worker reporting sources.
    next_reporting_source_id: Arc<AtomicSequenceNumber<u64>>,
}

impl NetworkContext {
    /// Starts the `NetworkService` thread.
    pub fn start(params: NetworkContextParams) -> std::io::Result<Self> {
        let (jobs, mut rx) = mpsc::unbounded_channel::<Job>();
        let (store, cookie_store) = match (&params.data_directory, &params.cookie_crypto) {
            (Some(dir), Some(crypto)) => {
                let (store, thread, loaded) = cookies::sqlite_persistent_cookie_store::open(
                    dir,
                    cookies::sqlite_persistent_cookie_store::CommitOptions::default(),
                    Arc::clone(crypto),
                    None,
                )?;
                let store: Box<dyn cookies::PersistentCookieStore> = Box::new(store);
                (Some((store, loaded)), Some(Arc::new(thread)))
            }
            (Some(_), None) => {
                tracing::warn!(
                    "no cookie crypto delegate provided for disk profile: cookies kept in memory"
                );
                (None, None)
            }
            (None, _) => (None, None),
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
        let cache = cache.with_lock_timeout(params.http_cache_lock_timeout);
        let (transport_security, transport_security_owner) =
            transport_security::TransportSecurityState::open(params.data_directory.as_deref())?;
        let transport_security_owner = Arc::new(transport_security_owner);
        let clear_site_data_delegate: Arc<OnceLock<Arc<dyn ClearSiteDataDelegate>>> =
            Arc::new(OnceLock::new());
        let service_delegate = Arc::clone(&clear_site_data_delegate);
        let blocked_loopback =
            blocked_loopback::BlockedLoopbackPorts::from_ports(&params.blocked_loopback_ports);
        let service_blocked_loopback = blocked_loopback.clone();
        let request_groups = Arc::new(request_groups::RequestGroups::default());
        let transport_groups = Arc::clone(&request_groups);
        let detached_load_timeout = params.detached_load_timeout;
        let keepalive_loads = keepalive::KeepaliveCounts::default();
        let service_keepalive_loads = Arc::clone(&keepalive_loads);
        let (handle_tx, handle_rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("NetworkService".into())
            .spawn(move || {
                let _part = memory::part(Part::Network);
                #[expect(
                    clippy::expect_used,
                    reason = "made once, as the network service starts, before any page: it \
                              fails only when the system has no threads or descriptors left"
                )]
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    // Those that read files for it.
                    .on_thread_start(|| memory::thread_is(Part::Network))
                    .build()
                    .expect("tokio runtime for the network service");
                let _ = handle_tx.send(runtime.handle().clone());
                runtime.block_on(async move {
                    let transport = http::HttpTransport::new(
                        &params,
                        service_blocked_loopback.clone(),
                        transport_groups,
                    );
                    let websockets =
                        websocket::WebSocketContext::new(&params, service_blocked_loopback);
                    let client_hints_config = client_hints::ClientHintConfig::new(&params);
                    let preflight_cache = cors_preflight_cache::CorsPreflightCache::default();
                    // The context's cookies and HTTP cache, which its
                    // loads share.
                    let cookies = cookies::CookieJar::new(store, params.storage_access_policy);
                    let mut reporting = reporting::ReportingService::new(params.user_agent.clone());
                    let (reporting_internal_tx, mut reporting_internal_rx) =
                        mpsc::channel::<reporting::ReportingInternalEvent>(1024);
                    let reporting_deps = reporting::UploadDeps {
                        transport: transport.clone(),
                        cookies: cookies.clone(),
                        cache: cache.clone(),
                        preflight_cache: preflight_cache.clone(),
                        transport_security: transport_security.clone(),
                        client_hints_config: client_hints_config.clone(),
                        clear_site_data_delegate: Arc::clone(&service_delegate),
                        internal_tx: reporting_internal_tx.clone(),
                    };
                    let worked = Arc::new(tokio::sync::Notify::new());
                    tokio::spawn(idle_memory::collect_once_idle(Arc::clone(&worked)));
                    enum LoopEvent {
                        Job(Option<Box<Job>>),
                        ReportingInternal(reporting::ReportingInternalEvent),
                        ReportingTimer,
                    }
                    loop {
                        let next_deadline = reporting.next_deadline();
                        let event = {
                            let timer = next_deadline.map(tokio::time::sleep_until);
                            let mut timer = std::pin::pin!(timer);
                            std::future::poll_fn(|cx| {
                                if let Poll::Ready(Some(internal)) =
                                    reporting_internal_rx.poll_recv(cx)
                                {
                                    return Poll::Ready(LoopEvent::ReportingInternal(internal));
                                }
                                if let Poll::Ready(job) = rx.poll_recv(cx) {
                                    return Poll::Ready(LoopEvent::Job(job.map(Box::new)));
                                }
                                if let Some(sleep) = timer.as_mut().as_pin_mut()
                                    && sleep.poll(cx).is_ready()
                                {
                                    return Poll::Ready(LoopEvent::ReportingTimer);
                                }
                                Poll::Pending
                            })
                            .await
                        };
                        let job = match event {
                            LoopEvent::Job(Some(job)) => {
                                worked.notify_one();
                                *job
                            }
                            LoopEvent::Job(None) => {
                                reporting.flush_all(&reporting_deps);
                                break;
                            }
                            LoopEvent::ReportingInternal(internal) => {
                                reporting.handle_internal(internal, &reporting_deps);
                                continue;
                            }
                            LoopEvent::ReportingTimer => {
                                reporting.flush_due(tokio::time::Instant::now(), &reporting_deps);
                                continue;
                            }
                        };
                        let job = match job {
                            Job::Load(load) => load,
                            Job::Reporting(command) => {
                                reporting.handle_command(command, &reporting_deps);
                                continue;
                            }
                            Job::WebSocket(ws_job) => {
                                let websockets = websockets.clone();
                                let cookies = cookies.clone();
                                let transport_security = transport_security.clone();
                                tokio::spawn(websocket::run_connection(
                                    websockets,
                                    cookies,
                                    transport_security,
                                    ws_job,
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
                                preflight_cache.clear();
                                cache.wait_for_load().await;
                                cache.clear(done);
                                continue;
                            }
                        };
                        let transport = transport.clone();
                        let cookies = cookies.clone();
                        let cache = cache.clone();
                        let preflight_cache = preflight_cache.clone();
                        let transport_security = transport_security.clone();
                        let client_hints_config = client_hints_config.clone();
                        let clear_site_data_delegate = Arc::clone(&service_delegate);
                        let reporting_internal = reporting_internal_tx.clone();
                        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
                        if state.cancelled {
                            continue;
                        }
                        // Counted as it starts, let go of as its task ends
                        // however it ends (Chromium's `URLLoaderFactory`
                        // checks, its `URLLoader` counts while it is).
                        let counted = if job.request.keepalive {
                            let counted = keepalive::count(&service_keepalive_loads, job.top_frame);
                            if counted.is_none() {
                                drop(state);
                                // Not a warning: a page may do this thousands
                                // of times (Chromium logs nothing either).
                                tracing::debug!(
                                    url = %job.request.url,
                                    "as many keepalive requests as there may be"
                                );
                                let Listener { mut client, .. } = job.listener;
                                client.on_complete(CompletionStatus {
                                    error: Some(NetError::new(
                                        NetErrorCode::InsufficientResources,
                                        job.request.url,
                                    )),
                                    encoded_body_length: 0,
                                    decoded_body_length: 0,
                                    completion_time: TimeTicks::now(),
                                });
                                continue;
                            }
                            counted
                        } else {
                            None
                        };
                        let load = run(
                            transport,
                            cookies,
                            cache,
                            preflight_cache,
                            transport_security,
                            client_hints_config,
                            clear_site_data_delegate,
                            reporting_internal,
                            job.request,
                            job.upload_body,
                            job.client_hints,
                            job.redirect_check,
                            job.external_redirects,
                            job.coep_reporting,
                            job.prohibits_mixed_security_contexts,
                            job.insecure_requests_policy,
                            job.upgrade_insecure_navigations,
                            job.media_urls,
                            job.listener,
                            job.state.clone(),
                        );
                        let task = tokio::spawn(async move {
                            let _counted = counted;
                            load.await;
                        });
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
            transport_security_owner,
            clear_site_data_delegate,
            blocked_loopback,
            request_groups,
            detached_load_timeout,
            keepalive_loads,
            next_reporting_source_id: Arc::new(AtomicSequenceNumber::<u64>::starting_at(1)),
        })
    }

    /// Blocks web-originated HTTP(S) and WebSocket requests targeting `port`
    /// on loopback or unspecified addresses (including via DNS rebinding or
    /// IPv4-mapped IPv6). Ignores port `0`.
    pub fn block_loopback_port(&self, port: u16) {
        self.blocked_loopback.block(port);
    }

    /// What the group of `url`'s scheme, host and port is like now: its
    /// HTTP requests, and how many hold a turn. For tests.
    #[doc(hidden)]
    pub fn http_group_for_test(&self, url: &url::Url) -> GroupState {
        request_groups::GroupKey::of(url)
            .map(|key| self.request_groups.state(&key))
            .unwrap_or_default()
    }

    /// How many keepalive loads are counted now. For tests.
    #[doc(hidden)]
    pub fn keepalive_loads_for_test(&self) -> usize {
        keepalive::total(&self.keepalive_loads)
    }

    /// Forgets which servers speak HTTP/2, as if too many others had since:
    /// until a handshake or a response says again. For tests.
    #[doc(hidden)]
    pub fn forget_http2_for_test(&self) {
        self.request_groups.forget_http2();
    }

    /// Installs the browser-side [`ClearSiteDataDelegate`] invoked when a
    /// response carries `Clear-Site-Data`. Set once during partition setup;
    /// subsequent calls are ignored.
    pub fn set_clear_site_data_delegate(&self, delegate: Arc<dyn ClearSiteDataDelegate>) {
        if self.clear_site_data_delegate.set(delegate).is_err() {
            tracing::warn!("ClearSiteDataDelegate was already set on this NetworkContext");
        }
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
        self.transport_security_owner.close();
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
        if !self.transport_security_owner.ended_by(deadline) {
            late.push("the transport security database");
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

    /// Like [`load`](Self::load), with a body: the browser's, or the one it
    /// made of what a renderer sent (`request.body`, which isn't read).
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
                ..LoadOptions::default()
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
            Listener {
                client: Box::new(client),
                at_redirects,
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
            top_frame: options.top_frame,
            redirect_check: options.redirect_check,
            external_redirects: options.external_redirects,
            coep_reporting: options.coep_reporting,
            prohibits_mixed_security_contexts: options.prohibits_mixed_security_contexts,
            insecure_requests_policy: options.insecure_requests_policy,
            upgrade_insecure_navigations: options.upgrade_insecure_navigations,
            media_urls: options.media_urls,
            listener,
            state: state.clone(),
        });
        if self.jobs.send(job).is_err() {
            tracing::warn!("network service is gone; dropping request");
        }
        self.handle(state)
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

    /// Allocates a fresh [`ReportingSourceId`] unique within this
    /// [`NetworkContext`].
    pub fn allocate_reporting_source(&self) -> ReportingSourceId {
        ReportingSourceId(self.next_reporting_source_id.get_next())
    }

    /// Registers a document's or worker's parsed `Reporting-Endpoints` under
    /// `registration.source_id`.
    pub fn register_reporting_source(&self, registration: ReportingSourceRegistration) {
        if registration.endpoints.is_empty() {
            return;
        }
        if self
            .jobs
            .send(Job::Reporting(reporting::ReportingCommand::RegisterSource(
                Box::new(registration),
            )))
            .is_err()
        {
            tracing::warn!("network service is gone; dropping reporting source registration");
        }
    }

    /// Queues `report` for batched delivery to its named endpoint on
    /// `source_id`.
    pub fn queue_report(&self, source_id: ReportingSourceId, report: QueuedReport) {
        if self
            .jobs
            .send(Job::Reporting(reporting::ReportingCommand::QueueReport {
                source_id,
                report,
            }))
            .is_err()
        {
            tracing::warn!("network service is gone; dropping queued report");
        }
    }

    /// Flushes any remaining queued reports for `source_id` immediately and
    /// releases its reporting endpoints once uploads settle.
    pub fn destroy_reporting_source(&self, source_id: ReportingSourceId) {
        if self
            .jobs
            .send(Job::Reporting(reporting::ReportingCommand::DestroySource(
                source_id,
            )))
            .is_err()
        {
            tracing::warn!("network service is gone; dropping reporting source teardown");
        }
    }

    /// Fires a one-shot browser-originated legacy CSP `report-uri` POST
    /// (`application/csp-report`, `no-cors`, `same-origin` credentials,
    /// `RedirectMode::Error`).
    pub fn send_csp_report_uri(&self, request: CspReportUriRequest) {
        if self
            .jobs
            .send(Job::Reporting(
                reporting::ReportingCommand::SendCspReportUri(Box::new(request)),
            ))
            .is_err()
        {
            tracing::warn!("network service is gone; dropping browser CSP report-uri request");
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
        let (ending_tx, ending_rx) = tokio::sync::watch::channel(websocket::Ending::Open);
        let flow = Arc::new(Default::default());
        let handle = WebSocketHandle::new(commands_tx, ending_tx, Arc::clone(&flow));
        let socket_id = open.socket_id;
        let job = websocket::WebSocketJob {
            open,
            commands: commands_rx,
            ending: ending_rx,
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

    /// [`Self::register_blob_url_content`] of a blob still to come, which
    /// `pull` gives (the browser pulling it from the renderer that keeps
    /// it): a load of `url` waits for it. `pull` runs on the
    /// `NetworkService` thread while anyone wants the blob, a URL standing
    /// for it or a load waiting for it (one asked for before a revoke still
    /// gets it); dropped once no one does.
    #[expect(
        clippy::too_many_arguments,
        reason = "separates lifetime ownership (renderer/worker), partition authorisation, and blob payload"
    )]
    pub fn register_blob_url_pulled(
        &self,
        owner_renderer: u64,
        owner_worker: Option<protocol::WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        pull: impl Future<Output = BlobContent> + Send + 'static,
        policy_container: policy_container::PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        let Some(coming) = self.blob_urls.register_coming(
            owner_renderer,
            owner_worker,
            partition,
            url,
            mime_type,
            policy_container,
        )?
        else {
            return Ok(());
        };
        self.runtime_handle.spawn(async move {
            let content = {
                let mut pull = std::pin::pin!(pull);
                let mut unwanted = std::pin::pin!(coming.unwanted());
                std::future::poll_fn(|cx| {
                    if unwanted.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(None);
                    }
                    pull.as_mut().poll(cx).map(Some)
                })
                .await
            };
            if let Some(content) = content {
                coming.arrived(content);
            }
        });
        Ok(())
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

    /// Reads the `blob:` URL `request` is for, all of it, the calling
    /// thread waiting (never the `NetworkService` thread's): for `requester`
    /// (a subresource: only a URL in the same partition and not revoked as
    /// it is looked up, now), or for a navigation (`None`); a blob still
    /// coming is waited for.
    pub fn read_blob_url(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
    ) -> LoadResult {
        let start = ipc::TimeTicks::now();
        let found = self.blob_urls.look_up(request, requester, true);
        let url = request.url.clone();
        let request = request.clone();
        let (read_tx, read_rx) = std::sync::mpsc::sync_channel(1);
        self.runtime_handle.spawn(async move {
            let read = async {
                let (mime_type, stored) = found?;
                let opened = blob::respond(&request, mime_type, stored.arrived().await)?;
                let mut body =
                    url_loader::Body::blob(&request.url, opened.body, opened.expected_len);
                let mut bytes = Vec::new();
                while let Some(piece) = body.next().await? {
                    bytes.extend_from_slice(&piece);
                }
                Ok(ResourceResponse {
                    head: opened.head,
                    encoded_body_length: 0,
                    body: bytes.into(),
                })
            };
            // The caller is waiting, unless it went.
            drop(read_tx.send(read.await));
        });
        read_rx
            .recv()
            .unwrap_or_else(|_| {
                Err(NetError::new(
                    NetErrorCode::Failed,
                    format!("{url}: the network service is gone"),
                ))
            })
            .map(|mut response| {
                response.head.timing = Some(url_loader::local_timing(start));
                response
            })
    }

    /// Loads the `blob:` URL `request` is for as a load of any other scheme
    /// (Chromium's `BlobURLLoader`): `client` hears of its head with a data
    /// pipe its body comes through, a blob in memory's too, then of its
    /// end, on the `NetworkService` thread. For `requester` (a subresource:
    /// only a URL in the same partition and not revoked), or for a
    /// navigation (`None`). The URL is looked up now, on the calling
    /// thread, so a revoke after the request doesn't reach it.
    pub fn load_blob_url(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
        client: impl UrlLoaderClient + 'static,
    ) -> LoadHandle {
        self.start_blob_url_load(request, requester, true, Box::new(client))
    }

    /// [`Self::load_blob_url`] for a consumer [`Self::forget_blob_url`]
    /// governs (a shared worker's script): still only a URL in
    /// `requester`'s partition, but one the IO thread revoked after the
    /// request reached the UI thread is still there.
    pub fn load_blob_url_ui_ordered(
        &self,
        request: &ResourceRequest,
        requester: &BlobPartition,
        client: impl UrlLoaderClient + 'static,
    ) -> LoadHandle {
        self.start_blob_url_load(request, Some(requester), false, Box::new(client))
    }

    fn start_blob_url_load(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
        check_revoked: bool,
        mut client: Box<dyn UrlLoaderClient>,
    ) -> LoadHandle {
        let start = ipc::TimeTicks::now();
        // Not counted as a keepalive request: it reads what the browser
        // holds, going nowhere, and a detached one is stopped all the same.
        let found = self.blob_urls.look_up(request, requester, check_revoked);
        let request = request.clone();
        let url = request.url.clone();
        let task = self.runtime_handle.spawn(async move {
            // A blob still coming is waited for.
            let opened = match found {
                Ok((mime_type, stored)) => {
                    blob::respond(&request, mime_type, stored.arrived().await)
                }
                Err(err) => Err(err),
            }
            .map(|mut opened| {
                opened.head.timing = Some(url_loader::local_timing(start));
                opened
            });
            let status = match opened {
                Ok(opened) => {
                    let body = url_loader::Body::blob(&url, opened.body, opened.expected_len);
                    let response = url_loader::Response {
                        head: opened.head,
                        body,
                    };
                    stream_body(response, &mut *client).await
                }
                Err(err) => CompletionStatus {
                    error: Some(err),
                    encoded_body_length: 0,
                    decoded_body_length: 0,
                    completion_time: TimeTicks::now(),
                },
            };
            if let Some(err) = &status.error {
                log_failure(&url, err);
            }
            client.on_complete(status);
        });
        let state = LoadState {
            task: Some(task.abort_handle()),
            ..LoadState::default()
        };
        self.handle(Arc::new(Mutex::new(state)))
    }

    fn handle(&self, state: Arc<Mutex<LoadState>>) -> LoadHandle {
        LoadHandle {
            state,
            runtime: self.runtime_handle.clone(),
            detached_timeout: self.detached_load_timeout,
        }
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
    preflight_cache: cors_preflight_cache::CorsPreflightCache,
    transport_security: transport_security::TransportSecurityState,
    client_hints_config: client_hints::ClientHintConfig,
    clear_site_data_delegate: Arc<OnceLock<Arc<dyn ClearSiteDataDelegate>>>,
    reporting_internal: mpsc::Sender<reporting::ReportingInternalEvent>,
    request: ResourceRequest,
    upload_body: Option<UploadBody>,
    client_hints: ClientHintContext,
    redirect_check: Option<RedirectCheck>,
    external_redirects: Option<fn(&url::Url) -> bool>,
    coep_reporting: Option<Box<reporting::CoepReportingContext>>,
    prohibits_mixed_security_contexts: bool,
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    upgrade_insecure_navigations: Arc<[site::mixed_content::UpgradeInsecureNavigationHost]>,
    media_urls: Option<MediaUrls>,
    listener: Listener,
    state: Arc<Mutex<LoadState>>,
) {
    let Listener {
        mut client,
        at_redirects,
    } = listener;
    let result = {
        let mut tell = |redirect| client.on_receive_redirect(redirect);
        let redirects = Redirects {
            tell: (at_redirects == AtRedirects::Wait)
                .then_some(&mut tell as &mut (dyn FnMut(RedirectInfo) + Send)),
            check: redirect_check,
            external: external_redirects,
            state,
        };
        url_loader::load(
            &transport,
            &cookies,
            &cache,
            &preflight_cache,
            &transport_security,
            &client_hints_config,
            &clear_site_data_delegate,
            &reporting_internal,
            &client_hints,
            coep_reporting.as_deref(),
            prohibits_mixed_security_contexts,
            insecure_requests_policy,
            &upgrade_insecure_navigations,
            media_urls.as_ref(),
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
            decoded_body_length: 0,
            completion_time: TimeTicks::now(),
        },
    };
    if let Some(err) = &status.error {
        log_failure(&request.url, err);
    }
    client.on_complete(status);
}

/// Tells `client` of `response`'s head and writes its body into the pipe
/// it reads, as it comes; how that ended.
async fn stream_body(
    response: url_loader::Response,
    client: &mut dyn UrlLoaderClient,
) -> CompletionStatus {
    let url_loader::Response { head, mut body, .. } = response;
    let url = head.url.clone();
    let (mut producer, mut consumer) = data_pipe::create(BODY_PIPE_CAPACITY);
    if let Some(len) = body.expected_len() {
        consumer.set_expected_len(len);
    }
    client.on_receive_response(head, consumer);
    let error = loop {
        let piece = match body.next().await {
            Ok(Some(piece)) => piece,
            Ok(None) => break None,
            Err(err) => break Some(err),
        };
        let written = {
            let mut write = std::pin::pin!(producer.write(piece));
            let mut read_on = std::pin::pin!(body.read_on_for_others());
            std::future::poll_fn(|cx| {
                if let Poll::Ready(written) = write.as_mut().poll(cx) {
                    return Poll::Ready(written);
                }
                match read_on.as_mut().poll(cx) {
                    Poll::Ready(never) => match never {},
                    Poll::Pending => Poll::Pending,
                }
            })
            .await
        };
        // A reader that went stops the load (Chromium's `URLLoader` fails it
        // as the body's consumer closes).
        if let Err(data_pipe::Closed) = written {
            break Some(NetError::new(
                NetErrorCode::Failed,
                format!("{url}: the body's reader went"),
            ));
        }
    };
    // The body is over: the reader finds the pipe's end before the end is
    // told.
    drop(producer);
    CompletionStatus {
        error,
        encoded_body_length: body.encoded_length(),
        decoded_body_length: body.decoded_length(),
        completion_time: TimeTicks::now(),
    }
}

fn log_failure(url: &str, err: &NetError) {
    tracing::debug!(url = %url, code = err.code.name(), detail = %err.detail, "load failed");
}
