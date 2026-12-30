//! `blob:` URLs (Chromium's `storage/browser/blob`: the `BlobUrlRegistry`
//! and `BlobURLLoader`): what each URL a renderer registered stands for,
//! and the response to a load of one (Fetch's "scheme fetch" of a `blob:`
//! URL). Chromium serves them in the browser process, not the network
//! service; machopo's network runs in the browser process, so here.
//!
//! A subresource load or revoke is authorised by [`BlobPartition`] (W3C File
//! API's partitioned blob URL store, Chromium's `BlobUrlRegistry` storage key):
//! tuple origins share by `site::StorageKey` across contexts and renderer
//! processes, while opaque origins are confined to their creating context.
//! Lifetime cleanup tracks the creating renderer and optional worker token. A
//! navigation may load any registered URL that has not yet been forgotten. A
//! load is answered at once, as it is asked for: a URL revoked after a load
//! was asked for still gave it the blob. Revoking takes two steps, as the
//! renderer's loads and its navigations reach the browser on different
//! threads: the IO thread marks the URL revoked for loads in order with them,
//! and the UI thread forgets it in order with the navigations asked for
//! before.
//!
//! A blob the renderer keeps is pulled into the browser as its URL is
//! registered: until it is here, the URL stands for a blob still coming,
//! which a load waits for (Chromium's `BlobReader` waits for a blob still
//! being built). The pull goes on while anyone wants the blob: a URL
//! standing for it, or a load waiting for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use tokio::sync::watch;

use ipc::data_pipe::Consumer;
use protocol::WorkerToken;
use protocol::network::{
    NetError, NetErrorCode, ResourceRequest, ResponseHead, ResponseTainting, parse_single_range,
};
use site::StorageKey;
use url::Url;

use crate::blob_source::BlobSource;
use crate::mime;
use crate::policy_container::PolicyContainer;

/// Who may resolve (`load`) or revoke a `blob:` URL (Chromium's storage-key
/// partitioning in `BlobUrlRegistry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobPartition {
    /// A tuple origin's partitioned store: any document or worker sharing the
    /// same `StorageKey` (within or across renderer processes) may load and
    /// revoke URLs registered here.
    StorageKey(StorageKey),
    /// An opaque origin's store (sandboxed frame without `allow-same-origin`,
    /// or `data:` worker): scoped to its creating environment and never shared
    /// across unrelated contexts or processes. `worker` identifies the root
    /// `data:` worker for a `data:` worker and its nested non-`data:` workers,
    /// or `None` for a document and its inherited-origin workers.
    Opaque {
        renderer: u64,
        loader: u64,
        worker: Option<WorkerToken>,
    },
}

/// Backing payload stored for a registered `blob:` URL entry.
#[derive(Clone)]
pub enum BlobContent {
    /// Purely inline immutable bytes.
    Bytes(Bytes),
    /// Slice of a browser-managed immutable blob streamed lazily on fetch.
    Source {
        source: Arc<dyn BlobSource>,
        offset: u64,
        len: u64,
    },
    /// Entry representing a broken blob whose fetches always fail as a network
    /// error.
    Broken,
}

impl BlobContent {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            Self::Source { len, .. } => *len,
            Self::Broken => 0,
        }
    }
}

/// What a registered URL has of its blob.
#[derive(Clone)]
pub(crate) enum Stored {
    Ready(BlobContent),
    /// Still coming: `Some` once it came. The entry holds a receiver, and
    /// so does each load waiting for it; once none does, its pull stops.
    Coming(watch::Receiver<Option<BlobContent>>),
}

impl Stored {
    /// The blob, once it came: broken if its pull went without it.
    pub(crate) async fn arrived(self) -> BlobContent {
        match self {
            Self::Ready(content) => content,
            Self::Coming(mut coming) => coming
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|content| content.clone())
                .unwrap_or(BlobContent::Broken),
        }
    }
}

/// The blob of a URL registered still to come ([`BlobUrlRegistry::register_coming`]):
/// whoever pulls it gives it here. Its [`unwanted`](Self::unwanted) says
/// once nothing wants it.
pub(crate) struct Coming(watch::Sender<Option<BlobContent>>);

impl Coming {
    /// It came: to the loads waiting for it, and those to come.
    pub(crate) fn arrived(self, content: BlobContent) {
        self.0.send_replace(Some(content));
    }

    /// Once no URL stands for the blob and no load waits for it.
    pub(crate) async fn unwanted(&self) {
        self.0.closed().await;
    }
}

/// Body produced when opening a `blob:` URL without forcing remote sources into
/// memory on the caller's thread.
pub enum StreamingBlobBody {
    /// Entire response (or slice) already resident in memory.
    Bytes(Bytes),
    /// Streaming pipe yielding strictly `expected_len` bytes before EOF.
    Pipe(Consumer),
}

/// Opened `blob:` URL response head and payload source.
pub struct StreamingBlobResponse {
    pub head: ResponseHead,
    pub expected_len: u64,
    pub body: StreamingBlobBody,
}

/// A registered URL's blob, its creating owner (for lifetime cleanup), and
/// its authorisation partition.
struct Entry {
    owner_renderer: u64,
    owner_worker: Option<WorkerToken>,
    partition: BlobPartition,
    mime_type: String,
    content: Stored,
    /// The policy container of the document or worker that made it, which a
    /// document or worker of it inherits (a top-level document its opener
    /// policy too).
    policy_container: PolicyContainer,
    /// Revoked for subresource loads; still there for a navigation asked for
    /// before the revoke reached the UI thread.
    revoked: bool,
}

/// The blob URLs registered, by URL without its fragment. Every renderer
/// and navigation shares one.
#[derive(Clone, Default)]
pub(crate) struct BlobUrlRegistry {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
}

/// `url` without its fragment, as the registry keys it for registration and
/// fetch resolution; `None` if it doesn't parse.
fn key(url: &str) -> Option<String> {
    let mut url = Url::parse(url).ok()?;
    url.set_fragment(None);
    Some(url.into())
}

/// Exact serialization of `url` for revocation (`URL.revokeObjectURL`): per
/// W3C File API ("remove an entry from the Blob URL Store"), a URL carrying a
/// `#fragment` does not match any stored entry and revokes nothing.
fn exact_key(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    if url.fragment().is_some() {
        return None;
    }
    Some(url.into())
}

/// A blob URL another renderer registered, which keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobUrlTaken;

impl BlobUrlRegistry {
    /// `url` for `owner_renderer` (and `owner_worker`, if a worker made it) in
    /// `partition`: replaces a previous entry from the same renderer and
    /// partition, but never one belonging to another renderer or partition
    /// (revoked or not, a navigation may still take that one's).
    #[expect(
        clippy::too_many_arguments,
        reason = "separates lifetime ownership (renderer/worker), partition authorisation, and blob payload"
    )]
    pub(crate) fn register(
        &self,
        owner_renderer: u64,
        owner_worker: Option<WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        bytes: Bytes,
        policy_container: PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        self.register_content(
            owner_renderer,
            owner_worker,
            partition,
            url,
            mime_type,
            BlobContent::Bytes(bytes),
            policy_container,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "separates lifetime ownership (renderer/worker), partition authorisation, and blob payload"
    )]
    pub(crate) fn register_content(
        &self,
        owner_renderer: u64,
        owner_worker: Option<WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        content: BlobContent,
        policy_container: PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        self.register_stored(
            owner_renderer,
            owner_worker,
            partition,
            url,
            mime_type,
            Stored::Ready(content),
            policy_container,
        )
    }

    /// [`Self::register_content`] of a blob still to come, which whoever
    /// pulls it gives the [`Coming`]: `None` for a URL that doesn't parse,
    /// which nothing stands for.
    pub(crate) fn register_coming(
        &self,
        owner_renderer: u64,
        owner_worker: Option<WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        policy_container: PolicyContainer,
    ) -> Result<Option<Coming>, BlobUrlTaken> {
        if key(url).is_none() {
            return Ok(None);
        }
        let (coming, stored) = watch::channel(None);
        self.register_stored(
            owner_renderer,
            owner_worker,
            partition,
            url,
            mime_type,
            Stored::Coming(stored),
            policy_container,
        )?;
        Ok(Some(Coming(coming)))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "separates lifetime ownership (renderer/worker), partition authorisation, and blob payload"
    )]
    fn register_stored(
        &self,
        owner_renderer: u64,
        owner_worker: Option<WorkerToken>,
        partition: BlobPartition,
        url: &str,
        mime_type: String,
        content: Stored,
        policy_container: PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        let Some(key) = key(url) else {
            return Ok(());
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.get(&key).is_some_and(|entry| {
            entry.owner_renderer != owner_renderer || entry.partition != partition
        }) {
            return Err(BlobUrlTaken);
        }
        let entry = Entry {
            owner_renderer,
            owner_worker,
            partition,
            mime_type,
            content,
            policy_container,
            revoked: false,
        };
        entries.insert(key, entry);
        Ok(())
    }

    /// The policy container of the document or worker that made `url`, for a
    /// navigation or worker script load (revoked or not, as `load` has it for
    /// a navigation): an empty one for a URL no renderer registered.
    pub(crate) fn policy_container(&self, url: &str) -> PolicyContainer {
        let Some(key) = key(url) else {
            return PolicyContainer::default();
        };
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .get(&key)
            .map_or_else(PolicyContainer::default, |entry| {
                entry.policy_container.clone()
            })
    }

    /// Revokes `url` for subresource loads if `requester` matches its
    /// partition and `url` matches an entry exactly (no `#fragment`).
    pub(crate) fn revoke(&self, requester: &BlobPartition, url: &str) {
        let Some(key) = exact_key(url) else {
            return;
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries
            .get_mut(&key)
            .filter(|entry| entry.partition == *requester)
        {
            entry.revoked = true;
        }
    }

    /// Removes `url` for navigations too if `requester` matches its partition
    /// and `url` matches an entry exactly (no `#fragment`).
    pub(crate) fn forget(&self, requester: &BlobPartition, url: &str) {
        let Some(key) = exact_key(url) else {
            return;
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries
            .get(&key)
            .is_some_and(|entry| entry.partition == *requester)
        {
            entries.remove(&key);
        }
    }

    /// Marks every blob URL registered by `worker` in `owner_renderer` as
    /// revoked for subresource loads, returning the revoked keys so the UI
    /// thread can forget them in navigation order.
    pub(crate) fn revoke_of_worker(&self, owner_renderer: u64, worker: WorkerToken) -> Vec<String> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut revoked = Vec::new();
        for (url, entry) in entries.iter_mut() {
            if entry.owner_renderer == owner_renderer && entry.owner_worker == Some(worker) {
                entry.revoked = true;
                revoked.push(url.clone());
            }
        }
        revoked
    }

    /// Takes out every URL `owner_renderer` registered: it has gone.
    pub(crate) fn revoke_all_of(&self, owner_renderer: u64) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entry| entry.owner_renderer != owner_renderer);
    }

    /// The blob `request`'s URL stands for, and its type, looked up now (a
    /// revoke after this doesn't reach it): for `requester` (a subresource:
    /// only a URL in the same partition, and not revoked if
    /// `check_revoked`), or for a navigation (`None`). A network error
    /// unless it is a `GET` of a matching URL.
    pub(crate) fn look_up(
        &self,
        request: &ResourceRequest,
        requester: Option<&BlobPartition>,
        check_revoked: bool,
    ) -> Result<(String, Stored), NetError> {
        let not_found = || NetError::new(NetErrorCode::FileNotFound, request.url.clone());
        let key = key(&request.url).ok_or_else(not_found)?;
        let found = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .get(&key)
                .filter(|entry| {
                    requester.is_none_or(|requester| {
                        entry.partition == *requester && (!check_revoked || !entry.revoked)
                    })
                })
                .ok_or_else(not_found)?;
            (entry.mime_type.clone(), entry.content.clone())
        };
        if request.method != "GET" {
            return Err(NetError::new(
                NetErrorCode::Failed,
                format!("{}: a blob URL takes only GET", request.url),
            ));
        }
        Ok(found)
    }
}

/// Fetch's "scheme fetch" of a `blob:` URL ([`BlobUrlRegistry::look_up`]'s
/// result): the response to `request` of the blob `content`, of
/// `mime_type`: the blob, or the range of it a `Range` header asks for.
pub(crate) fn respond(
    request: &ResourceRequest,
    mime_type: String,
    content: BlobContent,
) -> Result<StreamingBlobResponse, NetError> {
    if matches!(content, BlobContent::Broken) {
        return Err(NetError::new(
            NetErrorCode::Failed,
            format!("{}: blob is unreadable", request.url),
        ));
    }
    // The response shares or streams the blob's bytes, whole or sliced.
    let full_length = content.len();
    let range = request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("range"))
        .map(|(_, value)| value.as_str());
    let (status, status_text, start, slice_len, content_range) = match range {
        None => (200, "OK", 0_u64, full_length, None),
        Some(value) => {
            let invalid = || {
                NetError::new(
                    NetErrorCode::Failed,
                    format!("{}: unsatisfiable range {value}", request.url),
                )
            };
            let value: String = value.chars().filter(|c| !matches!(c, ' ' | '\t')).collect();
            let (start, end) = match parse_single_range(&value).ok_or_else(invalid)? {
                // The last `end` bytes.
                (None, Some(suffix)) => (
                    full_length.saturating_sub(suffix),
                    full_length.saturating_sub(1),
                ),
                (Some(start), end) => {
                    if start >= full_length {
                        return Err(invalid());
                    }
                    // Not 0: `start` is below it (exact).
                    let last = full_length.saturating_sub(1);
                    (start, end.map_or(last, |end| end.min(last)))
                }
                (None, None) => return Err(invalid()),
            };
            if full_length == 0 {
                return Err(invalid());
            }
            let slice_len = end
                .checked_sub(start)
                .and_then(|d| d.checked_add(1))
                .ok_or_else(invalid)?;
            (
                206,
                "Partial Content",
                start,
                slice_len,
                Some(format!("bytes {start}-{end}/{full_length}")),
            )
        }
    };
    let (body, sniff_sample) = match content {
        BlobContent::Bytes(bytes) => {
            let end_exclusive = start.checked_add(slice_len).ok_or_else(|| {
                NetError::new(
                    NetErrorCode::Failed,
                    format!("{}: range overflow", request.url),
                )
            })?;
            let start_usize = usize::try_from(start).unwrap_or(bytes.len());
            let end_usize = usize::try_from(end_exclusive).unwrap_or(bytes.len());
            let sliced = bytes.slice(start_usize..end_usize);
            let sample = sliced.clone();
            (StreamingBlobBody::Bytes(sliced), Some(sample))
        }
        BlobContent::Source { source, offset, .. } => {
            let read_offset = offset.checked_add(start).ok_or_else(|| {
                NetError::new(
                    NetErrorCode::Failed,
                    format!("{}: range overflow", request.url),
                )
            })?;
            let consumer = source.open_range(read_offset, slice_len).map_err(|err| {
                NetError::new(NetErrorCode::Failed, format!("{}: {err}", request.url))
            })?;
            (StreamingBlobBody::Pipe(consumer), None)
        }
        BlobContent::Broken => {
            return Err(NetError::new(
                NetErrorCode::Failed,
                format!("{}: blob is unreadable", request.url),
            ));
        }
    };
    let mut headers = vec![
        ("content-length".to_owned(), slice_len.to_string()),
        ("content-type".to_owned(), mime_type.clone()),
    ];
    if let Some(content_range) = content_range {
        headers.push(("content-range".to_owned(), content_range));
    }
    // A navigation to a blob of no usable type is sniffed inline when already
    // resident; non-navigation loads leave `mime_type` empty so strict MIME
    // checks (e.g. `importScripts`) see the absence of a valid MIME type.
    let is_navigation = matches!(
        request.destination,
        protocol::network::RequestDestination::Document
            | protocol::network::RequestDestination::Iframe
    );
    let (essence, charset) = site::mime::parse_mime_type(&mime_type)
        .map(|parsed| {
            let charset = parsed.charset().map(str::to_owned);
            (parsed.essence, charset)
        })
        .unwrap_or_else(|| {
            if is_navigation {
                let sample = sniff_sample.as_deref().unwrap_or(&[]);
                (mime::sniff(sample).to_owned(), None)
            } else {
                (String::new(), None)
            }
        });
    let effective_referrer = request
        .trusted
        .as_ref()
        .and_then(|trusted| trusted.referrer.as_deref())
        .and_then(|src| url::Url::parse(src).ok())
        .zip(url::Url::parse(&request.url).ok())
        .and_then(|(src, dst)| {
            let policy = request.referrer_policy.or_fallback(
                request
                    .trusted
                    .as_ref()
                    .map_or(Default::default(), |trusted| trusted.referrer_policy),
            );
            crate::referrer::determine_referrer(&src, &dst, policy)
        });
    Ok(StreamingBlobResponse {
        head: ResponseHead {
            url: request.url.as_str().to_owned(),
            status,
            status_text: status_text.to_owned(),
            redirected: false,
            tainting: ResponseTainting::Basic,
            mime_type: essence,
            charset,
            headers,
            // Timed by whoever loaded it.
            timing: None,
            remote_address: None,
            protocol: "blob".to_owned(),
            encoded_headers_length: 0,
            cache_state: protocol::network::CacheState::NotCached,
            // Its URL may be revoked.
            fresh_until: None,
            timing_allow_passed: false,
            effective_referrer,
            permanent_redirect_url: None,
            activate_storage_access_load: false,
        },
        expected_len: slice_len,
        body,
    })
}

#[cfg(test)]
mod tests {
    use protocol::network::{
        CrossOriginEmbedderPolicy, LoadResult, RequestDestination, ResourceResponse,
    };

    use super::*;
    use crate::cross_origin_opener_policy::CrossOriginOpenerPolicy;

    impl BlobUrlRegistry {
        /// [`Self::look_up`] and [`respond`], now, of a blob registered at
        /// hand.
        fn open(
            &self,
            request: &ResourceRequest,
            requester: Option<&BlobPartition>,
            check_revoked: bool,
        ) -> Result<StreamingBlobResponse, NetError> {
            let (mime_type, stored) = self.look_up(request, requester, check_revoked)?;
            let Stored::Ready(content) = stored else {
                panic!("{}: the blob is still coming", request.url)
            };
            respond(request, mime_type, content)
        }

        /// [`Self::open`] of a blob in memory, the whole response.
        fn load(&self, request: &ResourceRequest, requester: Option<&BlobPartition>) -> LoadResult {
            let opened = self.open(request, requester, true)?;
            match opened.body {
                StreamingBlobBody::Bytes(bytes) => Ok(ResourceResponse {
                    head: opened.head,
                    encoded_body_length: 0,
                    body: bytes.into(),
                }),
                StreamingBlobBody::Pipe(_) => panic!("{}: not in memory", request.url),
            }
        }
    }

    /// The policy container of the document that made `URL`.
    fn makers() -> PolicyContainer {
        let url = url::Url::parse("https://a.test/").unwrap();
        let headers = [(
            "content-security-policy".to_owned(),
            "img-src 'self'".to_owned(),
        )];
        PolicyContainer {
            opener_policy: CrossOriginOpenerPolicy::SameOrigin,
            embedder_policy: CrossOriginEmbedderPolicy::RequireCorp,
            referrer_policy: protocol::network::ReferrerPolicy::Origin,
            is_web_secure_context: true,
            content_security_policies: site::csp::of_response(&url, &headers).into(),
            ..PolicyContainer::default()
        }
    }

    const URL: &str = "blob:https://a.test/0f5c7f0e-5a1e-4c4b-9f6b-3b8a3b9c0d1e";

    fn partition_a() -> BlobPartition {
        BlobPartition::StorageKey(StorageKey::first_party(
            &Url::parse("https://a.test/").unwrap().origin(),
        ))
    }

    fn partition_b() -> BlobPartition {
        BlobPartition::StorageKey(StorageKey::first_party(
            &Url::parse("https://b.test/").unwrap().origin(),
        ))
    }

    fn partition_a_embedded_in_b() -> BlobPartition {
        let a = Url::parse("https://a.test/").unwrap().origin();
        let b = Url::parse("https://b.test/").unwrap().origin();
        BlobPartition::StorageKey(StorageKey::of_frame(&a, [&b]))
    }

    fn registry() -> BlobUrlRegistry {
        let registry = BlobUrlRegistry::default();
        registry
            .register(
                1,
                None,
                partition_a(),
                URL,
                "text/plain;charset=utf-8".into(),
                Bytes::from_static(b"hello"),
                makers(),
            )
            .unwrap();
        registry
    }

    /// A blob URL's document has the policy container of the document
    /// that made it, revoked or not; one never registered, an empty one.
    #[test]
    fn a_urls_policy_container_is_its_makers() {
        let registry = registry();
        assert_eq!(registry.policy_container(URL), makers());
        assert_eq!(
            registry.policy_container(&format!("{URL}#fragment")),
            makers()
        );
        registry.revoke(&partition_a(), URL);
        assert_eq!(registry.policy_container(URL), makers());
        assert_eq!(
            registry.policy_container("blob:https://a.test/another"),
            PolicyContainer::default()
        );
    }

    fn get(url: &str) -> ResourceRequest {
        ResourceRequest::try_new(url, RequestDestination::Empty).expect("valid test url")
    }

    fn ranged(range: &str) -> ResourceRequest {
        let mut request = get(URL);
        request.headers.push(("Range".into(), range.into()));
        request
    }

    #[test]
    fn a_blob_url_gives_its_blob() {
        let registry = registry();
        let response = registry.load(&get(URL), Some(&partition_a())).unwrap();
        assert_eq!(response.head.status, 200);
        assert_eq!(response.head.status_text, "OK");
        assert_eq!(response.body, &b"hello"[..]);
        assert_eq!(response.head.mime_type, "text/plain");
        assert_eq!(response.head.charset.as_deref(), Some("utf-8"));
        assert_eq!(
            response.head.headers,
            [
                ("content-length".to_owned(), "5".to_owned()),
                (
                    "content-type".to_owned(),
                    "text/plain;charset=utf-8".to_owned()
                ),
            ]
        );
        // Its fragment isn't the URL's; a navigation gets it whoever asks.
        let with_fragment = format!("{URL}#x");
        assert_eq!(
            registry.load(&get(&with_fragment), None).unwrap().body,
            &b"hello"[..]
        );
    }

    #[test]
    fn partitioned_by_storage_key_and_opaque_context() {
        let registry = registry();
        // Different origin and different top-level site are both denied.
        assert!(registry.load(&get(URL), Some(&partition_b())).is_err());
        assert!(
            registry
                .load(&get(URL), Some(&partition_a_embedded_in_b()))
                .is_err(),
            "third-party embedded storage key must not read first-party blob"
        );
        let mut post = get(URL);
        post.method = "POST".into();
        assert!(registry.load(&post, Some(&partition_a())).is_err());
        assert!(
            registry
                .load(&get("blob:https://a.test/other"), Some(&partition_a()))
                .is_err()
        );
        // Opaque partitions are confined to their creating environment.
        let w1 = WorkerToken::Dedicated(protocol::DedicatedWorkerToken([1; 16]));
        let w2 = WorkerToken::Dedicated(protocol::DedicatedWorkerToken([2; 16]));
        let op1 = BlobPartition::Opaque {
            renderer: 1,
            loader: 1,
            worker: Some(w1),
        };
        let op2 = BlobPartition::Opaque {
            renderer: 1,
            loader: 1,
            worker: Some(w2),
        };
        let doc_op = BlobPartition::Opaque {
            renderer: 1,
            loader: 1,
            worker: None,
        };
        let opaque_url = "blob:null/11111111-1111-4111-8111-111111111111";
        registry
            .register(
                1,
                Some(w1),
                op1.clone(),
                opaque_url,
                "text/plain".into(),
                Bytes::from_static(b"secret"),
                PolicyContainer::default(),
            )
            .unwrap();
        assert!(registry.load(&get(opaque_url), Some(&op1)).is_ok());
        assert!(registry.load(&get(opaque_url), Some(&op2)).is_err());
        assert!(registry.load(&get(opaque_url), Some(&doc_op)).is_err());
        registry.revoke(&op2, opaque_url);
        assert!(registry.load(&get(opaque_url), Some(&op1)).is_ok());
    }

    /// A URL another renderer or partition registered stays its, revoked or
    /// not, until it goes; its own a renderer registers again in the same
    /// partition.
    #[test]
    fn another_renderers_url_is_kept() {
        let registry = registry();
        let again = |owner, partition| {
            registry.register(
                owner,
                None,
                partition,
                &format!("{URL}#f"),
                String::new(),
                Bytes::new(),
                PolicyContainer::default(),
            )
        };
        assert_eq!(again(2, partition_a()), Err(BlobUrlTaken));
        assert_eq!(again(1, partition_b()), Err(BlobUrlTaken));
        registry.revoke(&partition_a(), URL);
        assert_eq!(
            again(2, partition_a()),
            Err(BlobUrlTaken),
            "revoked, for a navigation still"
        );
        assert_eq!(registry.load(&get(URL), None).unwrap().body, &b"hello"[..]);
        assert_eq!(again(1, partition_a()), Ok(()));
        assert!(
            registry.load(&get(URL), Some(&partition_a())).is_ok(),
            "its own again"
        );
        registry.forget(&partition_a(), URL);
        assert_eq!(again(2, partition_a()), Ok(()));
    }

    #[test]
    fn revoked_by_same_partition_and_cleaned_up_by_owner() {
        let registry = registry();
        registry.revoke(&partition_b(), URL);
        registry.forget(&partition_b(), URL);
        registry.revoke(&partition_a_embedded_in_b(), URL);
        assert!(
            registry.load(&get(URL), Some(&partition_a())).is_ok(),
            "not another partition's to revoke"
        );
        // Only exact matches revoke: a `#fragment` leaves the entry intact.
        registry.revoke(&partition_a(), &format!("{URL}#fragment"));
        assert!(
            registry.load(&get(URL), Some(&partition_a())).is_ok(),
            "revoking with a #fragment must not revoke the base blob URL"
        );
        // Any context sharing the same StorageKey (including another renderer
        // or a worker) may revoke and forget the exact URL.
        registry.revoke(&partition_a(), URL);
        assert!(registry.load(&get(URL), Some(&partition_a())).is_err());
        // A navigation asked for before gets it, until it is forgotten.
        assert!(registry.load(&get(URL), None).is_ok());
        registry.forget(&partition_a(), &format!("{URL}#fragment"));
        assert!(registry.load(&get(URL), None).is_ok());
        registry.forget(&partition_a(), URL);
        assert!(registry.load(&get(URL), None).is_err());
        // Renderer lifetime cleanup only removes URLs owned by that renderer.
        let registry = self::registry();
        registry.revoke_all_of(2);
        assert!(registry.load(&get(URL), Some(&partition_a())).is_ok());
        registry.revoke_all_of(1);
        assert!(registry.load(&get(URL), None).is_err());
        // Worker lifetime cleanup only revokes URLs created by that worker.
        let w = WorkerToken::Dedicated(protocol::DedicatedWorkerToken([9; 16]));
        let worker_url = "blob:https://a.test/worker-blob";
        let registry = self::registry();
        registry
            .register(
                1,
                Some(w),
                partition_a(),
                worker_url,
                "text/plain".into(),
                Bytes::from_static(b"w"),
                PolicyContainer::default(),
            )
            .unwrap();
        let revoked = registry.revoke_of_worker(1, w);
        assert_eq!(revoked, [worker_url]);
        assert!(
            registry
                .load(&get(worker_url), Some(&partition_a()))
                .is_err()
        );
        assert!(registry.load(&get(URL), Some(&partition_a())).is_ok());
    }

    #[test]
    fn ranges() {
        let registry = registry();
        let body = |range: &str| {
            registry
                .load(&ranged(range), Some(&partition_a()))
                .map(|response| {
                    (
                        response.head.status,
                        String::from_utf8(response.body.to_vec()).unwrap(),
                    )
                })
        };
        assert_eq!(body("bytes=1-3").unwrap(), (206, "ell".into()));
        assert_eq!(body("bytes=2-").unwrap(), (206, "llo".into()));
        assert_eq!(body("bytes=-2").unwrap(), (206, "lo".into()));
        assert_eq!(body("bytes=-9").unwrap(), (206, "hello".into()));
        assert_eq!(body("bytes=3-99").unwrap(), (206, "lo".into()));
        assert_eq!(body("bytes = 0 - 0").unwrap(), (206, "h".into()));
        assert!(body("bytes=5-").is_err());
        assert!(body("bytes=3-1").is_err());
        assert!(body("lines=1-2").is_err());
        let response = registry
            .load(&ranged("bytes=1-3"), Some(&partition_a()))
            .unwrap();
        assert_eq!(response.head.status_text, "Partial Content");
        assert!(
            response
                .head
                .headers
                .contains(&("content-range".to_owned(), "bytes 1-3/5".to_owned()))
        );
    }

    #[test]
    fn source_range_adds_base_offset() {
        struct RecordingSource {
            seen: Mutex<Option<(u64, u64)>>,
        }
        impl BlobSource for RecordingSource {
            fn len(&self) -> u64 {
                20
            }
            fn open_range(
                &self,
                offset: u64,
                len: u64,
            ) -> Result<Consumer, protocol::blob::BlobError> {
                *self.seen.lock().unwrap() = Some((offset, len));
                let (producer, consumer) = ipc::data_pipe::create(16);
                drop(producer);
                Ok(consumer)
            }
        }
        let source = Arc::new(RecordingSource {
            seen: Mutex::new(None),
        });
        let registry = BlobUrlRegistry::default();
        registry
            .register_content(
                1,
                None,
                partition_a(),
                "blob:https://a.test/src",
                "text/plain".into(),
                BlobContent::Source {
                    source: source.clone(),
                    offset: 5,
                    len: 10,
                },
                PolicyContainer::default(),
            )
            .unwrap();
        let mut req = ResourceRequest::try_new(
            "blob:https://a.test/src",
            protocol::network::RequestDestination::Empty,
        )
        .expect("valid test url");
        req.headers.push(("Range".into(), "bytes=2-4".into()));
        let opened = registry.open(&req, Some(&partition_a()), true).unwrap();
        assert_eq!(opened.head.status, 206);
        assert_eq!(opened.expected_len, 3);
        assert_eq!(*source.seen.lock().unwrap(), Some((7, 3)));
    }
}
