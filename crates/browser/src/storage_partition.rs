//! A profile's storage, which each of its tabs shares (Chromium's
//! `StoragePartition`): its network context (the cookies, the blob URLs),
//! its `localStorage`, and its per-origin content settings.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::time::Instant;

use base::AtomicSequenceNumber;
use base::budget::Budget;
use blob_storage::{BlobLease, BlobStorageContext, CapabilityError, RendererId};
use bytes::Bytes;
use ipc::data_pipe::Consumer;
use net::{
    BlobSource, ClearSiteDataDelegate, NetworkContext, NetworkContextParams, UploadBody,
    UploadBodyPart,
};
use protocol::BigBuffer;
use protocol::blob::{
    BlobDataWire, BlobError, MAX_BLOB_BYTE_LENGTH, MAX_BLOB_ITEMS, MAX_INLINE_BLOB_UPLOAD_BYTES,
    SerializedBlob, WireBlobId, WireFileInfo, serialized_blobs_valid,
};
use protocol::control_channel::SendError;
use protocol::network::{BodyPart, RequestBody, RequestBodyPart, request_body_inline_bytes_total};
use protocol::renderer::RendererMsg;
use renderer::RendererSender;
use site::StorageKey;
use url::Origin;

/// Maximum inline byte size kept directly inside a [`ResolvedBlob`] for
/// `postMessage`, `MessagePort`, and `history.state` (single IPC hop without
/// opening a `data_pipe` on readback). Larger inline blobs are registered in
/// [`BlobStorageContext`] so they stay bounded by the partition memory budget.
pub(crate) const MAX_INLINE_RESOLVED_BLOB_BYTES: usize = 64 * 1024;

use crate::indexed_db::IndexedDbHost;
use crate::{ContentSettings, DomStorageContext, Profile, shutdown};

/// Unique identifier for a [`StoragePartition`] instance, used to keep
/// per-partition browser services (such as `SharedWorkerService`) isolated
/// inside the global [`RenderProcessHosts`](crate::RenderProcessHosts) table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct StoragePartitionId(u64);

static STORAGE_PARTITION_IDS: AtomicSequenceNumber<u64> =
    AtomicSequenceNumber::<u64>::starting_at(1);

/// The HTTP cache's folder in the profile's cache folder (Chromium's
/// `chrome::kCacheDirname`).
const CACHE_DIRNAME: &str = "Cache";

#[derive(Clone)]
pub(crate) struct TestBlobFixture {
    pub(crate) lease: BlobLease,
    pub(crate) mime_type: String,
}

/// Partition-scoped registry of named test fixture blobs exported solely to
/// renderers launched with `RendererFlags::web_tests`.
#[derive(Clone, Default)]
pub(crate) struct TestBlobRegistry {
    entries: Arc<Mutex<HashMap<String, TestBlobFixture>>>,
}

impl TestBlobRegistry {
    fn insert(&self, name: String, fixture: TestBlobFixture) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name, fixture);
    }

    pub(crate) fn get(&self, name: &str) -> Option<TestBlobFixture> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    fn clear(&self) {
        let drained: Vec<_> = self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .collect();
        drop(drained);
    }
}

/// Outcome of resolving a structured navigation `POST` body on the IO thread:
/// `Ok(upload)` streams cleanly, whereas `Err(())` records a locally broken
/// blob part that should fail the navigation as a network error.
pub(crate) type ResolvedPostBody = Result<UploadBody, ()>;

/// Browser-internal handoff table bridging `IoThreadHost` (which validates and
/// pins `BlobLease`s in FIFO order with `BlobHostRequest::Drop`) and UI-thread
/// `WebContents::start_navigation`.
#[derive(Clone)]
pub(crate) struct ResolvedPostBodies {
    next_id: Arc<AtomicSequenceNumber<u64>>,
    entries: Arc<Mutex<HashMap<u64, (u64, ResolvedPostBody)>>>,
}

impl Default for ResolvedPostBodies {
    fn default() -> Self {
        Self {
            next_id: Arc::new(AtomicSequenceNumber::<u64>::starting_at(1)),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl ResolvedPostBodies {
    pub(crate) fn insert(&self, renderer_id: u64, body: ResolvedPostBody) -> u64 {
        let token = self.next_id.get_next();
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(token, (renderer_id, body));
        token
    }

    pub(crate) fn take(&self, token: u64) -> Option<ResolvedPostBody> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&token)
            .map(|(_, body)| body)
    }

    pub(crate) fn forget_renderer(&self, renderer_id: u64) {
        let mut removed = Vec::new();
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|_, entry| {
            if entry.0 == renderer_id {
                removed.push(entry.1.clone());
                false
            } else {
                true
            }
        });
        drop(guard);
        drop(removed);
    }

    fn clear(&self) {
        let drained: Vec<_> = self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .collect();
        drop(drained);
    }
}

/// Browser-owned backing for one structured-cloned `Blob` / `File` in transit
/// across processes or held inside session history.
#[derive(Debug, Clone)]
pub(crate) enum ResolvedBlobData {
    Inline(Bytes),
    Lease {
        lease: BlobLease,
        offset: u64,
        len: u64,
    },
    Broken,
}

impl ResolvedBlobData {
    /// The bytes it holds itself: not a lease's, which the partition's
    /// memory budget counts.
    fn inline_len(&self) -> usize {
        match self {
            Self::Inline(bytes) => bytes.len(),
            Self::Lease { .. } | Self::Broken => 0,
        }
    }
}

impl PartialEq for ResolvedBlobData {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Inline(left), Self::Inline(right)) => left == right,
            (
                Self::Lease {
                    lease: left_lease,
                    offset: left_offset,
                    len: left_len,
                },
                Self::Lease {
                    lease: right_lease,
                    offset: right_offset,
                    len: right_len,
                },
            ) => {
                left_lease.id() == right_lease.id()
                    && left_offset == right_offset
                    && left_len == right_len
            }
            (Self::Broken, Self::Broken) => true,
            _ => false,
        }
    }
}

impl Eq for ResolvedBlobData {}

/// One browser-owned `Blob` / `File` side-table entry paired with its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedBlob {
    pub(crate) size: u64,
    pub(crate) content_type: String,
    pub(crate) file: Option<WireFileInfo>,
    pub(crate) data: ResolvedBlobData,
}

/// Shared immutable list of [`ResolvedBlob`] entries queued in `PortRouter` or
/// stored on `FrameNavigationEntry`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ResolvedBlobs(Arc<[ResolvedBlob]>);

impl ResolvedBlobs {
    pub(crate) fn from_vec(entries: Vec<ResolvedBlob>) -> Option<Self> {
        (!entries.is_empty()).then(|| Self(entries.into()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn as_slice(&self) -> &[ResolvedBlob] {
        &self.0
    }

    /// What they hold of the browser's memory: each one's type and name,
    /// and the bytes held inline (not those of entries backed by
    /// `BlobStorageContext` leases, which the partition's memory budget
    /// counts). Saturates.
    pub(crate) fn held_bytes(&self) -> usize {
        self.0.iter().fold(0usize, |total, entry| {
            let name = entry.file.as_ref().map_or(0, |file| file.name.len());
            total
                .saturating_add(entry.content_type.len())
                .saturating_add(name)
                .saturating_add(entry.data.inline_len())
        })
    }

    /// Total bytes held inline (excluding entries backed by `BlobStorageContext`
    /// leases, which are already counted against the partition memory budget).
    pub(crate) fn inline_bytes(&self) -> usize {
        self.0.iter().fold(0usize, |total, entry| {
            total.saturating_add(entry.data.inline_len())
        })
    }
}

/// Validates and converts wire [`SerializedBlob`] entries from `renderer` into
/// browser-owned [`ResolvedBlobs`] in FIFO order on the IO thread.
///
/// Inline payloads up to [`MAX_INLINE_RESOLVED_BLOB_BYTES`] stay inline for
/// single-hop delivery; larger inline payloads are registered in `blobs` (and
/// downgrade cleanly to [`ResolvedBlobData::Broken`] if the partition memory
/// budget is exhausted or the context is closing).
pub(crate) fn resolve_serialized_blobs(
    blobs: &BlobStorageContext,
    renderer: RendererId,
    charge_to: &Arc<Budget>,
    wire: &[SerializedBlob],
) -> Result<Option<ResolvedBlobs>, CapabilityError> {
    if wire.is_empty() {
        return Ok(None);
    }
    if !serialized_blobs_valid(wire, MAX_INLINE_BLOB_UPLOAD_BYTES) {
        return Err(CapabilityError::InlinePayloadTooLarge);
    }
    let mut resolved = Vec::with_capacity(wire.len());
    for entry in wire {
        if entry.size > MAX_BLOB_BYTE_LENGTH {
            return Err(CapabilityError::OutOfRange);
        }
        let data = match &entry.data {
            BlobDataWire::Data(buf) => {
                if u64::try_from(buf.len()) != Ok(entry.size) {
                    return Err(CapabilityError::OutOfRange);
                }
                let bytes = buf.clone().into_bytes();
                if bytes.len() <= MAX_INLINE_RESOLVED_BLOB_BYTES {
                    ResolvedBlobData::Inline(bytes)
                } else {
                    match blobs.register_bytes_for(bytes, charge_to) {
                        Ok(lease) => ResolvedBlobData::Lease {
                            lease,
                            offset: 0,
                            len: entry.size,
                        },
                        Err(_) => ResolvedBlobData::Broken,
                    }
                }
            }
            BlobDataWire::Blob { id, offset, len } => {
                if *len != entry.size {
                    return Err(CapabilityError::OutOfRange);
                }
                let lease = blobs.acquire_from_renderer(renderer, *id)?;
                let Some(end) = offset.checked_add(*len) else {
                    return Err(CapabilityError::OutOfRange);
                };
                if lease.broken_error().is_some() {
                    // Asynchronous composite registration may record a 0-byte
                    // broken entry (e.g. over partition memory budget) while
                    // the sender still holds the precomputed logical size.
                    ResolvedBlobData::Broken
                } else if end > lease.len() {
                    return Err(CapabilityError::OutOfRange);
                } else if *len == 0 {
                    ResolvedBlobData::Inline(Bytes::new())
                } else {
                    ResolvedBlobData::Lease {
                        lease,
                        offset: *offset,
                        len: *len,
                    }
                }
            }
            BlobDataWire::Broken => ResolvedBlobData::Broken,
        };
        resolved.push(ResolvedBlob {
            size: entry.size,
            content_type: entry.content_type.clone(),
            file: entry.file.clone(),
            data,
        });
    }
    Ok(ResolvedBlobs::from_vec(resolved))
}

/// Browser-internal handoff table bridging `IoThreadHost` and UI-thread
/// `WebContents` for `RouteMessageEvent` and `DidCommitSameDocumentNavigation`.
#[derive(Clone)]
pub(crate) struct ResolvedBlobStore {
    next_id: Arc<AtomicSequenceNumber<u64>>,
    entries: Arc<Mutex<HashMap<u64, (u64, ResolvedBlobs)>>>,
}

impl Default for ResolvedBlobStore {
    fn default() -> Self {
        Self {
            next_id: Arc::new(AtomicSequenceNumber::<u64>::starting_at(1)),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl ResolvedBlobStore {
    pub(crate) fn insert(&self, renderer_id: u64, blobs: ResolvedBlobs) -> u64 {
        let token = self.next_id.get_next();
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(token, (renderer_id, blobs));
        token
    }

    pub(crate) fn take(&self, token: u64) -> Option<ResolvedBlobs> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&token)
            .map(|(_, blobs)| blobs)
    }

    pub(crate) fn forget_renderer(&self, renderer_id: u64) {
        let mut removed = Vec::new();
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|_, entry| {
            if entry.0 == renderer_id {
                removed.push(entry.1.clone());
                false
            } else {
                true
            }
        });
        drop(guard);
        drop(removed);
    }

    fn clear(&self) {
        let drained: Vec<_> = self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .collect();
        drop(drained);
    }
}

/// Synchronizes cross-thread `BlobStorageContext::export_to_renderer` calls
/// with `IoThreadHost::on_channel_closed` so background or UI threads can never
/// recreate capability entries for a renderer after `forget_renderer` ran.
///
/// Global lock order: `PortRouting` / `BroadcastChannelService` ->
/// `LiveRendererGate` -> `BlobStorageContext`.
#[derive(Clone, Default)]
pub(crate) struct LiveRendererGate(Arc<RwLock<HashMap<u64, RendererSender>>>);

impl LiveRendererGate {
    pub(crate) fn register(&self, renderer_id: u64, to_renderer: RendererSender) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(renderer_id, to_renderer);
    }

    pub(crate) fn unregister_and_forget(&self, renderer_id: u64, blobs: &BlobStorageContext) {
        let mut guard = self.0.write().unwrap_or_else(PoisonError::into_inner);
        guard.remove(&renderer_id);
        blobs.forget_renderer(RendererId(renderer_id));
    }

    /// Sends a message produced by `make_msg` onto every live renderer's FIFO
    /// control channel outside the lock (used by `Clear-Site-Data: "cache"` /
    /// `"*"` before the response continues).
    pub(crate) fn broadcast(&self, mut make_msg: impl FnMut() -> RendererMsg) {
        let senders: Vec<RendererSender> = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for sender in senders {
            match sender.send(None, make_msg()) {
                Ok(()) | Err(SendError::Gone) => {}
                Err(SendError::Refused) => {
                    tracing::debug!("broadcast message refused by renderer control channel");
                }
            }
        }
    }

    /// Exports `resolved` to `renderer_id` while pinning its membership in the
    /// live set across `send`. Returns `None` without calling `send` or minting
    /// any host grants if `resolved` is non-empty and `renderer_id` has already
    /// disconnected.
    pub(crate) fn export_blobs_and_send<R>(
        &self,
        renderer_id: u64,
        blobs: &BlobStorageContext,
        resolved: Option<&ResolvedBlobs>,
        send: impl FnOnce(Vec<SerializedBlob>) -> R,
    ) -> Option<R> {
        let Some(resolved) = resolved.filter(|list| !list.is_empty()) else {
            return Some(send(Vec::new()));
        };
        let guard = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if !guard.contains_key(&renderer_id) {
            return None;
        }
        let target = RendererId(renderer_id);
        let mut wire = Vec::with_capacity(resolved.as_slice().len());
        for entry in resolved.as_slice() {
            let data = match &entry.data {
                ResolvedBlobData::Inline(bytes) => {
                    BlobDataWire::Data(BigBuffer::from(bytes.clone()))
                }
                ResolvedBlobData::Lease { lease, offset, len } => {
                    match blobs.export_to_renderer(target, lease) {
                        Ok(id) => BlobDataWire::Blob {
                            id,
                            offset: *offset,
                            len: *len,
                        },
                        Err(_) => BlobDataWire::Broken,
                    }
                }
                ResolvedBlobData::Broken => BlobDataWire::Broken,
            };
            wire.push(SerializedBlob {
                size: entry.size,
                content_type: entry.content_type.clone(),
                file: entry.file.clone(),
                data,
            });
        }
        let out = send(wire);
        drop(guard);
        Some(out)
    }

    /// [`export_blobs_and_send`](Self::export_blobs_and_send) for a message
    /// whose send may fail (`send` says whether it went): the grants minted
    /// for one that didn't are taken back, as no renderer will let them go
    /// (Chromium's message, dropped, lets go of the blob handles it
    /// carried). False if it didn't go, or `renderer_id` had disconnected.
    pub(crate) fn send_with_blobs(
        &self,
        renderer_id: u64,
        blobs: &BlobStorageContext,
        resolved: Option<&ResolvedBlobs>,
        send: impl FnOnce(Vec<SerializedBlob>) -> bool,
    ) -> bool {
        self.export_blobs_and_send(renderer_id, blobs, resolved, |wire| {
            let granted: Vec<WireBlobId> = wire
                .iter()
                .filter_map(|blob| match blob.data {
                    BlobDataWire::Blob { id, .. } => Some(id),
                    _ => None,
                })
                .collect();
            let sent = send(wire);
            if !sent {
                for id in granted {
                    if let Err(error) = blobs.drop_renderer_blob(RendererId(renderer_id), id) {
                        tracing::debug!(?error, "a grant of a message not sent was gone");
                    }
                }
            }
            sent
        })
        .unwrap_or(false)
    }
}

struct LeaseBlobSource {
    blobs: BlobStorageContext,
    lease: BlobLease,
}

impl BlobSource for LeaseBlobSource {
    fn len(&self) -> u64 {
        self.lease.len()
    }

    fn open_range(&self, offset: u64, len: u64) -> Result<Consumer, BlobError> {
        self.blobs
            .read_range(&self.lease, offset, len)
            .map(|stream| stream.consumer)
    }
}

/// Adapts a browser-owned [`BlobLease`] into `net`'s narrow [`BlobSource`].
pub(crate) fn blob_source_from_lease(
    blobs: &BlobStorageContext,
    lease: BlobLease,
) -> Arc<dyn BlobSource> {
    Arc::new(LeaseBlobSource {
        blobs: blobs.clone(),
        lease,
    })
}

/// Resolves renderer-supplied structured request body segments against
/// `renderer`'s capability table on the IO thread.
///
/// Returns `Err(CapabilityError)` when the message violates protocol invariants
/// (caller reports `BadMessageReason::InvalidBlobRequest`), `Ok(Err(()))` when
/// a valid message contains [`RequestBodyPart::Broken`], and `Ok(Ok(body))`
/// when ready to stream over `net`.
pub(crate) fn resolve_request_body_parts(
    blobs: &BlobStorageContext,
    renderer: RendererId,
    parts: &[RequestBodyPart],
    inline_limit: usize,
) -> Result<ResolvedPostBody, CapabilityError> {
    if parts.len() > MAX_BLOB_ITEMS
        || request_body_inline_bytes_total(parts, inline_limit).is_none()
    {
        return Err(CapabilityError::InlinePayloadTooLarge);
    }
    let mut resolved = Vec::with_capacity(parts.len());
    let mut broken = false;
    for part in parts {
        match part {
            RequestBodyPart::Data(buf) => {
                if !buf.is_empty() {
                    resolved.push(UploadBodyPart::Bytes(buf.clone().into_bytes()));
                }
            }
            RequestBodyPart::Blob { id, offset, len } => {
                match resolve_blob_part(blobs, renderer, *id, *offset, *len)? {
                    Some(part) => resolved.push(part),
                    None => broken = true,
                }
            }
            RequestBodyPart::Broken => broken = true,
        }
    }
    if broken {
        return Ok(Err(()));
    }
    let upload = UploadBody::from_parts(resolved).ok_or(CapabilityError::OutOfRange)?;
    Ok(Ok(upload))
}

/// The slice `offset..offset + len` of the blob `id` the renderer was
/// granted, to upload; `None` for a blob that broke.
fn resolve_blob_part(
    blobs: &BlobStorageContext,
    renderer: RendererId,
    id: WireBlobId,
    offset: u64,
    len: u64,
) -> Result<Option<UploadBodyPart>, CapabilityError> {
    let lease = blobs.acquire_from_renderer(renderer, id)?;
    if lease.broken_error().is_some() {
        return Ok(None);
    }
    let Some(end) = offset.checked_add(len) else {
        return Err(CapabilityError::OutOfRange);
    };
    if end > lease.len() {
        return Err(CapabilityError::OutOfRange);
    }
    Ok(Some(UploadBodyPart::Blob {
        source: blob_source_from_lease(blobs, lease),
        offset,
        len,
    }))
}

/// The upload of a renderer's request body (Chromium's network service
/// turning a `ResourceRequestBody` into its upload stream): its bytes in
/// the message as they are, not copied; its getters, pulled from the
/// renderer each attempt; its blobs' slices, from blob storage. As
/// [`resolve_request_body_parts`] answers. How many parts and how many
/// bytes in the message the body has is bounded by its type.
pub(crate) fn resolve_request_body(
    blobs: &BlobStorageContext,
    renderer: RendererId,
    body: &RequestBody,
) -> Result<ResolvedPostBody, CapabilityError> {
    let mut resolved = Vec::new();
    let mut broken = false;
    for part in body.parts() {
        match part {
            BodyPart::Data(bytes) => resolved.push(UploadBodyPart::Bytes(bytes.into_bytes())),
            BodyPart::Getter(getter) => resolved.push(UploadBodyPart::Blob {
                source: Arc::new(getter.clone()),
                offset: 0,
                len: getter.len(),
            }),
            BodyPart::Blob { id, offset, len } => {
                match resolve_blob_part(blobs, renderer, id, offset, len)? {
                    Some(part) => resolved.push(part),
                    None => broken = true,
                }
            }
            BodyPart::Broken => broken = true,
        }
    }
    if broken {
        return Ok(Err(()));
    }
    let upload = UploadBody::from_parts(resolved).ok_or(CapabilityError::OutOfRange)?;
    Ok(Ok(upload))
}

#[derive(Clone)]
pub struct StoragePartition {
    id: StoragePartitionId,
    network: NetworkContext,
    blobs: BlobStorageContext,
    live_renderers: LiveRendererGate,
    test_blobs: TestBlobRegistry,
    resolved_post_bodies: ResolvedPostBodies,
    resolved_blobs: ResolvedBlobStore,
    dom_storage: DomStorageContext,
    indexed_db: IndexedDbHost,
    /// The router of the message pipes between its renderers.
    ports: crate::port_router::PortRouting,
    /// The partition-scoped `BroadcastChannel` broker shared by its renderers.
    broadcast_channels: crate::broadcast_channel::BroadcastChannelService,
    /// The contents its renderers send one another that come after their
    /// messages.
    relays: crate::relay_contents::RelayContents,
    content_settings: ContentSettings,
    clipboard_source: crate::ClipboardSource,
    /// What its renderers' sound comes out of: not the profile's, but the
    /// browser's, which each of its profiles has a handle to.
    audio: crate::AudioService,
    /// Kept alive with the partition; `NetworkContext` holds only a weak view
    /// so the detached `NetworkService` thread never keeps `DomStorageContext`
    /// (and its `Profile` lock) or `IndexedDbHost` alive past partition drop.
    _clear_site_data: Arc<PartitionClearSiteDataDelegate>,
}

impl StoragePartition {
    /// `profile`'s: its network context started with `network`'s params
    /// (`StoragePartitionImpl::InitNetworkContext`), its cookies kept in
    /// the profile's folder if it has one, its HTTP cache in the profile's
    /// cache folder (`ProfileImpl`'s `GetUserCacheDirectory`).
    pub fn new(profile: &Profile, network: NetworkContextParams) -> std::io::Result<Self> {
        let content_settings = ContentSettings::new(profile)?;
        let storage_access_policy = network
            .storage_access_policy
            .or_else(|| Some(content_settings.weak_storage_access_policy()));
        let network = NetworkContext::start(NetworkContextParams {
            data_directory: profile.dir().map(std::path::Path::to_path_buf),
            http_cache_directory: profile.cache_dir().map(|dir| dir.join(CACHE_DIRNAME)),
            storage_access_policy,
            ..network
        })?;
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let live_renderers = LiveRendererGate::default();
        let ports = crate::port_router::PortRouting::new(blobs.clone(), live_renderers.clone());
        let broadcast_channels = crate::broadcast_channel::BroadcastChannelService::new(
            blobs.clone(),
            live_renderers.clone(),
        );
        let dom_storage = DomStorageContext::new(profile)?;
        let indexed_db = IndexedDbHost::new(profile, blobs.clone(), live_renderers.clone());
        let clear_site_data = Arc::new(PartitionClearSiteDataDelegate {
            dom_storage: dom_storage.clone(),
            indexed_db: indexed_db.clone(),
            live_renderers: live_renderers.clone(),
        });
        network.set_clear_site_data_delegate(Arc::new(WeakClearSiteDataDelegate(Arc::downgrade(
            &clear_site_data,
        ))));
        let relays = crate::relay_contents::RelayContents::new(network.runtime_handle());
        Ok(Self {
            id: StoragePartitionId(STORAGE_PARTITION_IDS.get_next()),
            network,
            blobs,
            live_renderers,
            test_blobs: TestBlobRegistry::default(),
            resolved_post_bodies: ResolvedPostBodies::default(),
            resolved_blobs: ResolvedBlobStore::default(),
            dom_storage,
            indexed_db,
            ports,
            broadcast_channels,
            relays,
            content_settings,
            clipboard_source: crate::ClipboardSource::default(),
            audio: crate::AudioService::silent(),
            _clear_site_data: clear_site_data,
        })
    }

    /// With its renderers' sound coming out of `audio`: nobody hears it
    /// otherwise.
    #[must_use]
    pub fn with_audio(self, audio: crate::AudioService) -> Self {
        Self { audio, ..self }
    }

    pub(crate) fn id(&self) -> StoragePartitionId {
        self.id
    }

    pub fn network(&self) -> &NetworkContext {
        &self.network
    }

    pub fn blobs(&self) -> &BlobStorageContext {
        &self.blobs
    }

    pub(crate) fn test_blobs(&self) -> &TestBlobRegistry {
        &self.test_blobs
    }

    pub(crate) fn live_renderers(&self) -> &LiveRendererGate {
        &self.live_renderers
    }

    pub(crate) fn resolved_post_bodies(&self) -> &ResolvedPostBodies {
        &self.resolved_post_bodies
    }

    pub(crate) fn resolved_blobs(&self) -> &ResolvedBlobStore {
        &self.resolved_blobs
    }

    pub(crate) fn export_blobs_and_send<R>(
        &self,
        renderer_id: u64,
        resolved: Option<&ResolvedBlobs>,
        send: impl FnOnce(Vec<SerializedBlob>) -> R,
    ) -> Option<R> {
        self.live_renderers
            .export_blobs_and_send(renderer_id, &self.blobs, resolved, send)
    }

    /// [`LiveRendererGate::send_with_blobs`] with this partition's blobs.
    pub(crate) fn send_with_blobs(
        &self,
        renderer_id: u64,
        resolved: Option<&ResolvedBlobs>,
        send: impl FnOnce(Vec<SerializedBlob>) -> bool,
    ) -> bool {
        self.live_renderers
            .send_with_blobs(renderer_id, &self.blobs, resolved, send)
    }

    /// Registers a named in-memory blob fixture reachable exclusively via
    /// `testRunner.createTestRemoteBlob(name)` under `RendererFlags::web_tests`.
    #[doc(hidden)]
    pub fn register_test_blob_bytes(
        &self,
        name: impl Into<String>,
        bytes: impl Into<Bytes>,
        mime_type: impl Into<String>,
    ) -> Result<(), BlobError> {
        let lease = self.blobs.register_bytes(bytes.into())?;
        self.test_blobs.insert(
            name.into(),
            TestBlobFixture {
                lease,
                mime_type: mime_type.into(),
            },
        );
        Ok(())
    }

    /// Registers a named file-backed blob fixture reachable exclusively via
    /// `testRunner.createTestRemoteBlob(name)` under `RendererFlags::web_tests`.
    #[doc(hidden)]
    pub fn register_test_blob_file(
        &self,
        name: impl Into<String>,
        path: PathBuf,
        offset: u64,
        len: u64,
        expected_file_size: Option<u64>,
        mime_type: impl Into<String>,
    ) -> Result<(), BlobError> {
        let lease = self
            .blobs
            .register_file(path, offset, len, expected_file_size, None)?;
        self.test_blobs.insert(
            name.into(),
            TestBlobFixture {
                lease,
                mime_type: mime_type.into(),
            },
        );
        Ok(())
    }

    pub fn dom_storage(&self) -> &DomStorageContext {
        &self.dom_storage
    }

    pub fn indexed_db(&self) -> &IndexedDbHost {
        &self.indexed_db
    }

    pub(crate) fn ports(&self) -> &crate::port_router::PortRouting {
        &self.ports
    }

    pub(crate) fn broadcast_channels(&self) -> &crate::broadcast_channel::BroadcastChannelService {
        &self.broadcast_channels
    }

    pub(crate) fn audio(&self) -> &crate::AudioService {
        &self.audio
    }

    pub(crate) fn relays(&self) -> &crate::relay_contents::RelayContents {
        &self.relays
    }

    pub fn content_settings(&self) -> &ContentSettings {
        &self.content_settings
    }

    /// Which of its origins wrote what is on the clipboard.
    pub fn clipboard_source(&self) -> &crate::ClipboardSource {
        &self.clipboard_source
    }

    /// Closes the profile's databases as machopo ends, whichever handles
    /// are still about (each tab's, the IO thread's): what they were told
    /// is written, all at once, each waited for until [`PROFILE_LIMIT`] has
    /// passed; one that hasn't closed by then is let go, with a line
    /// (`shutdown::gave_up`), and its last writes may be lost. Called once
    /// the renderers have ended: what is told after is not written.
    /// (Chromium's profile is written as its `ProfileImpl` and services go
    /// in `ShutdownThreadsAndCleanUp`, with no limit of their own; its
    /// `ShutdownWatcherHelper` crashes the browser if that takes very long.)
    ///
    /// [`PROFILE_LIMIT`]: crate::shutdown::PROFILE_LIMIT
    pub fn close(&self) {
        let start = Instant::now();
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "seconds from now: within any clock's range"
        )]
        let deadline = start + shutdown::PROFILE_LIMIT;
        // Drop partition-owned fixture/pending-upload leases and abort blob
        // stream reads first so external file handles release before profile
        // databases finish closing on Windows.
        self.test_blobs.clear();
        self.resolved_post_bodies.clear();
        self.resolved_blobs.clear();
        self.ports.clear();
        self.broadcast_channels.clear();
        self.indexed_db.clear_staging();
        self.blobs.close();
        self.content_settings.close();
        self.dom_storage.close();
        self.indexed_db.close();
        self.network.close();
        let mut late = Vec::new();
        if !self.blobs.closed_by(deadline) {
            late.push("the blob stream readers");
        }
        late.extend(self.network.closed_by(deadline));
        if !self.dom_storage.closed_by(deadline) {
            late.push("the localStorage database");
        }
        if !self.indexed_db.closed_by(deadline) {
            late.push("the IndexedDB databases");
        }
        if !self.content_settings.closed_by(deadline) {
            late.push("the content settings database");
        }
        for what in late {
            shutdown::gave_up(what, "being written", start.elapsed());
        }
    }
}

/// Partition-scoped [`ClearSiteDataDelegate`] bridging `NetworkContext`'s
/// `Clear-Site-Data` handling onto `DomStorageContext`, `IndexedDbHost`, and
/// live renderers' in-memory resource caches.
struct PartitionClearSiteDataDelegate {
    dom_storage: DomStorageContext,
    indexed_db: IndexedDbHost,
    live_renderers: LiveRendererGate,
}

/// Countdown barrier invoking `done` once every backend's completion guard has
/// run or dropped (guaranteeing `Clear-Site-Data` never hangs on shutdown).
struct ClearStorageBarrier {
    remaining: AtomicUsize,
    done: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

struct ClearStoragePermit(Arc<ClearStorageBarrier>);

impl Drop for ClearStoragePermit {
    fn drop(&mut self) {
        if self.0.remaining.fetch_sub(1, Ordering::AcqRel) == 1
            && let Some(done) = self
                .0
                .done
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        {
            done();
        }
    }
}

/// Weak wrapper handed to `NetworkContext`'s detached `NetworkService` thread
/// so `Clear-Site-Data` never extends storage backend lifetimes past
/// [`StoragePartition`] drop (matches Chromium's network-to-browser Mojo pipe
/// direction, where the network service does not own `StoragePartitionImpl`).
struct WeakClearSiteDataDelegate(Weak<PartitionClearSiteDataDelegate>);

impl ClearSiteDataDelegate for WeakClearSiteDataDelegate {
    fn clear_storage(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        if let Some(delegate) = self.0.upgrade() {
            delegate.clear_storage(storage_key, done);
        } else {
            done();
        }
    }

    fn clear_memory_cache(&self, origin: Origin) {
        if let Some(delegate) = self.0.upgrade() {
            delegate.clear_memory_cache(origin);
        }
    }
}

impl ClearSiteDataDelegate for PartitionClearSiteDataDelegate {
    fn clear_storage(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        let barrier = Arc::new(ClearStorageBarrier {
            remaining: AtomicUsize::new(2),
            done: Mutex::new(Some(done)),
        });
        let dom_permit = ClearStoragePermit(Arc::clone(&barrier));
        let idb_permit = ClearStoragePermit(barrier);
        self.dom_storage
            .clear_for_storage_key(storage_key.clone(), Box::new(move || drop(dom_permit)));
        self.indexed_db
            .clear_for_storage_key(storage_key, Box::new(move || drop(idb_permit)));
    }

    fn clear_memory_cache(&self, origin: Origin) {
        if !origin.is_tuple() {
            return;
        }
        if let Ok(origin) = protocol::BoundedUrl::try_new(origin.ascii_serialization()) {
            self.live_renderers
                .broadcast(|| RendererMsg::ClearMemoryCache {
                    origin: origin.clone(),
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use ::blob_storage::BlobStorageConfig;
    use protocol::blob::{BlobPartWire, WireBlobId};

    use super::*;

    fn budget() -> Arc<Budget> {
        Arc::new(Budget::new(u64::MAX))
    }

    fn test_network() -> NetworkContext {
        NetworkContext::start(NetworkContextParams::default()).unwrap()
    }

    fn inline_wire(len: usize, fill: u8) -> SerializedBlob {
        SerializedBlob {
            size: u64::try_from(len).unwrap(),
            content_type: "application/octet-stream".to_owned(),
            file: None,
            data: BlobDataWire::Data(BigBuffer::from(vec![fill; len])),
        }
    }

    #[test]
    fn resolve_serialized_blobs_threshold_budget_bounds_and_broken_client() {
        let network = test_network();
        let blobs = BlobStorageContext::with_config(
            network.runtime_handle(),
            BlobStorageConfig {
                partition_memory_budget_bytes: 80 * 1024,
                ..BlobStorageConfig::default()
            },
        );
        let rid = RendererId(1);

        // Exact 64 KiB boundary remains inline without consuming registry budget.
        let at_limit = resolve_serialized_blobs(
            &blobs,
            rid,
            &budget(),
            &[inline_wire(MAX_INLINE_RESOLVED_BLOB_BYTES, 1)],
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            at_limit.as_slice()[0].data,
            ResolvedBlobData::Inline(ref b) if b.len() == MAX_INLINE_RESOLVED_BLOB_BYTES
        ));
        assert_eq!(blobs.total_memory_bytes(), 0);

        // 64 KiB + 1 promotes into BlobStorageContext against the partition budget.
        let over_len = MAX_INLINE_RESOLVED_BLOB_BYTES + 1;
        let promoted =
            resolve_serialized_blobs(&blobs, rid, &budget(), &[inline_wire(over_len, 2)])
                .unwrap()
                .unwrap();
        assert!(matches!(
            promoted.as_slice()[0].data,
            ResolvedBlobData::Lease { offset: 0, len, .. } if len == over_len as u64
        ));
        assert_eq!(blobs.total_memory_bytes(), over_len as u64);

        // Exceeding the remaining partition budget degrades to Broken instead of a bad message.
        let oom = resolve_serialized_blobs(&blobs, rid, &budget(), &[inline_wire(over_len, 3)])
            .unwrap()
            .unwrap();
        assert_eq!(oom.as_slice()[0].data, ResolvedBlobData::Broken);
        drop(promoted);
        assert_eq!(blobs.total_memory_bytes(), 0);

        // Remote slice resolution validates bounds, folds len == 0 to empty Inline, and rejects unknown IDs.
        let backing = blobs.register_bytes(Bytes::from_static(b"abcdef")).unwrap();
        let host_id = blobs.export_to_renderer(rid, &backing).unwrap();
        let slice_wire = SerializedBlob {
            size: 3,
            content_type: "text/plain".to_owned(),
            file: Some(WireFileInfo {
                name: "a.txt".to_owned(),
                last_modified: 42,
            }),
            data: BlobDataWire::Blob {
                id: host_id,
                offset: 2,
                len: 3,
            },
        };
        let resolved_slice = resolve_serialized_blobs(&blobs, rid, &budget(), &[slice_wire])
            .unwrap()
            .unwrap();
        assert!(matches!(
            resolved_slice.as_slice()[0].data,
            ResolvedBlobData::Lease { ref lease, offset: 2, len: 3 } if lease.id() == backing.id()
        ));
        assert_eq!(
            resolved_slice.as_slice()[0]
                .file
                .as_ref()
                .map(|f| (&*f.name, f.last_modified)),
            Some(("a.txt", 42))
        );

        let zero_slice = SerializedBlob {
            size: 0,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Blob {
                id: host_id,
                offset: 6,
                len: 0,
            },
        };
        let resolved_zero = resolve_serialized_blobs(&blobs, rid, &budget(), &[zero_slice])
            .unwrap()
            .unwrap();
        assert_eq!(
            resolved_zero.as_slice()[0].data,
            ResolvedBlobData::Inline(Bytes::new())
        );

        let out_of_range = SerializedBlob {
            size: 5,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Blob {
                id: host_id,
                offset: 2,
                len: 5,
            },
        };
        assert_eq!(
            resolve_serialized_blobs(&blobs, rid, &budget(), &[out_of_range]),
            Err(CapabilityError::OutOfRange)
        );

        let unknown = SerializedBlob {
            size: 1,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Blob {
                id: WireBlobId::Host(999),
                offset: 0,
                len: 1,
            },
        };
        assert!(resolve_serialized_blobs(&blobs, rid, &budget(), &[unknown]).is_err());

        // An async composite client alias that hit OOM is stored as a 0-byte broken entry;
        // referencing it with its precomputed logical size must downgrade to Broken, not fail.
        blobs
            .register_from_renderer(
                rid,
                &budget(),
                5,
                vec![BlobPartWire::Data(BigBuffer::from(vec![9; 90 * 1024]))],
            )
            .unwrap();
        let broken_client = SerializedBlob {
            size: 90 * 1024,
            content_type: "application/octet-stream".to_owned(),
            file: None,
            data: BlobDataWire::Blob {
                id: WireBlobId::Client(5),
                offset: 0,
                len: 90 * 1024,
            },
        };
        let resolved_broken = resolve_serialized_blobs(&blobs, rid, &budget(), &[broken_client])
            .unwrap()
            .unwrap();
        assert_eq!(resolved_broken.as_slice()[0].data, ResolvedBlobData::Broken);
    }

    #[test]
    fn live_renderer_gate_blocks_export_after_unregister_and_forget() {
        let network = test_network();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let gate = LiveRendererGate::default();
        let (to_renderer, _to_compositor, _from_browser) = renderer::channel();
        gate.register(7, to_renderer);

        let lease = blobs
            .register_bytes(Bytes::from_static(b"payload"))
            .unwrap();
        let resolved = ResolvedBlobs::from_vec(vec![ResolvedBlob {
            size: 7,
            content_type: "text/plain".to_owned(),
            file: None,
            data: ResolvedBlobData::Lease {
                lease,
                offset: 0,
                len: 7,
            },
        }])
        .unwrap();

        let exported = gate
            .export_blobs_and_send(7, &blobs, Some(&resolved), |wire| wire)
            .expect("live renderer receives exported grant");
        assert!(matches!(
            exported.as_slice(),
            [SerializedBlob {
                size: 7,
                data: BlobDataWire::Blob { id: WireBlobId::Host(id), offset: 0, len: 7 },
                ..
            }] if *id != 0
        ));
        drop(resolved);
        assert_eq!(blobs.entry_count(), 1);

        gate.unregister_and_forget(7, &blobs);
        assert_eq!(blobs.entry_count(), 0);

        let fresh = blobs.register_bytes(Bytes::from_static(b"after")).unwrap();
        let resolved_after = ResolvedBlobs::from_vec(vec![ResolvedBlob {
            size: 5,
            content_type: "text/plain".to_owned(),
            file: None,
            data: ResolvedBlobData::Lease {
                lease: fresh,
                offset: 0,
                len: 5,
            },
        }])
        .unwrap();
        let mut called = false;
        let outcome = gate.export_blobs_and_send(7, &blobs, Some(&resolved_after), |_| {
            called = true;
        });
        assert!(outcome.is_none());
        assert!(!called);
        drop(resolved_after);
        assert_eq!(blobs.entry_count(), 0);
    }

    /// A renderer's request body as the browser uploads it: its bytes in
    /// the message, its getters whole, its blobs' slices; a part that broke
    /// in the renderer fails the load, and a blob it wasn't granted is a
    /// bad message.
    #[test]
    fn a_request_body_is_uploaded_as_its_parts_are() {
        use protocol::network::{RequestBody, Upload};

        let network = test_network();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let rid = blob_storage::RendererId(42);
        blobs
            .register_from_renderer(
                rid,
                &budget(),
                1,
                vec![BlobPartWire::Data(BigBuffer::from(vec![1; 10]))],
            )
            .unwrap();
        let blob = |id| Upload::Blob {
            id: WireBlobId::Client(id),
            offset: 2,
            len: 4,
        };
        let resolve = |parts: Vec<Upload>| {
            resolve_request_body(&blobs, rid, &RequestBody::of(parts).unwrap())
        };

        let whole = resolve(vec![
            Upload::Data(BigBuffer::from_static(b"head")),
            Upload::Data(BigBuffer::from(vec![2; 70 << 10])),
            blob(1),
        ]);
        let Ok(Ok(upload)) = whole else {
            panic!(
                "{:?}",
                whole.map(|resolved| resolved.map(|upload| upload.len()))
            );
        };
        assert_eq!(upload.len(), 4 + (70 << 10) + 4);

        assert!(matches!(
            resolve(vec![
                Upload::Data(BigBuffer::from_static(b"a")),
                Upload::Broken
            ]),
            Ok(Err(()))
        ));
        assert!(resolve(vec![blob(2)]).is_err());
    }

    #[test]
    fn resolve_request_body_parts_short_circuits_broken_lease() {
        let network = test_network();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let rid = blob_storage::RendererId(42);
        let small_budget = Arc::new(base::budget::Budget::new(64 * 1024));
        blobs
            .register_from_renderer(
                rid,
                &small_budget,
                1,
                vec![BlobPartWire::Data(BigBuffer::from(vec![9; 90 * 1024]))],
            )
            .expect("register budget-exceeded broken composite");
        let resolved = resolve_request_body_parts(
            &blobs,
            rid,
            &[RequestBodyPart::Blob {
                id: WireBlobId::Client(1),
                offset: 0,
                len: 90 * 1024,
            }],
            MAX_INLINE_BLOB_UPLOAD_BYTES,
        )
        .expect("broken lease must short-circuit cleanly instead of InvalidBlobRequest");
        assert!(
            resolved.is_err(),
            "broken lease must produce ResolvedPostBody Err(())"
        );
    }

    #[test]
    fn live_renderer_gate_broadcast_and_clear_site_data_delegate_deliver_and_complete() {
        let network = test_network();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let gate = LiveRendererGate::default();
        let (to_r1, _c1, from_b1) = renderer::channel();
        let (to_r2, _c2, from_b2) = renderer::channel();
        gate.register(1, to_r1);
        gate.register(2, to_r2);
        gate.unregister_and_forget(2, &blobs);

        let origin = url::Url::parse("https://clear.example/").unwrap().origin();
        let dom_storage = DomStorageContext::new(&Profile::in_memory()).unwrap();
        let indexed_db = IndexedDbHost::new(&Profile::in_memory(), blobs, gate.clone());
        let delegate = PartitionClearSiteDataDelegate {
            dom_storage: dom_storage.clone(),
            indexed_db: indexed_db.clone(),
            live_renderers: gate,
        };

        // Opaque origin does not broadcast anything.
        delegate.clear_memory_cache(url::Origin::new_opaque());
        assert!(from_b1.drain_browser_messages_for_testing().is_empty());

        // Tuple origin broadcasts `ClearMemoryCache` to live renderer 1 only.
        delegate.clear_memory_cache(origin.clone());
        let received = from_b1.drain_browser_messages_for_testing();
        assert_eq!(received.len(), 1);
        assert!(matches!(
            &received[0],
            (None, RendererMsg::ClearMemoryCache { origin }) if origin.as_str() == "https://clear.example"
        ));
        assert!(from_b2.drain_browser_messages_for_testing().is_empty());

        // `clear_storage` completes once both backends finish.
        let sk = StorageKey::first_party(&origin);
        let (tx, rx) = crossbeam_channel::bounded(1);
        delegate.clear_storage(
            sk.clone(),
            Box::new(move || {
                let _ = tx.send(());
            }),
        );
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("storage clear barrier completes");

        // Even after both backends close, the barrier still invokes `done` cleanly.
        dom_storage.close();
        indexed_db.close();
        let (tx2, rx2) = crossbeam_channel::bounded(1);
        delegate.clear_storage(
            sk,
            Box::new(move || {
                let _ = tx2.send(());
            }),
        );
        rx2.recv_timeout(std::time::Duration::from_secs(2))
            .expect("storage clear barrier completes after shutdown");
    }

    #[test]
    fn dropping_partition_releases_profile_lock_while_network_service_lives() {
        let temp = base::ScopedTempDir::new("partition-profile-lock").unwrap();
        let profile = Profile::open(temp.path()).unwrap();
        let partition = StoragePartition::new(&profile, NetworkContextParams::default()).unwrap();
        let idp = site::Site::of(&url::Url::parse("https://idp.example/").unwrap().origin());
        let news = site::Site::of(&url::Url::parse("https://news.example/").unwrap().origin());
        assert!(partition.content_settings().set_storage_access(
            &idp,
            &news,
            crate::StorageAccessDecision::Allow,
        ));
        let policy = partition.content_settings().weak_storage_access_policy();
        assert!(policy.is_storage_access_allowed(&idp, &news));
        // Keep the detached `NetworkService` thread alive past partition drop
        // so any strong reference from `NetworkService` back into
        // `DomStorageContext` (and thus `Profile`) or `ContentSettings`
        // deterministically stays alive.
        let _network = partition.network().clone();
        drop(partition);
        drop(profile);

        assert!(
            !policy.is_storage_access_allowed(&idp, &news),
            "dropping StoragePartition must drop ContentSettings even while NetworkService lives"
        );
        let reopened = Profile::open(temp.path())
            .expect("dropping StoragePartition must synchronously release the profile lock");
        drop(reopened);
    }

    #[test]
    fn weak_clear_site_data_delegate_completes_after_partition_drops() {
        let network = test_network();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let gate = LiveRendererGate::default();
        let dom_storage = DomStorageContext::new(&Profile::in_memory()).unwrap();
        let indexed_db = IndexedDbHost::new(&Profile::in_memory(), blobs, gate.clone());
        let strong = Arc::new(PartitionClearSiteDataDelegate {
            dom_storage,
            indexed_db,
            live_renderers: gate,
        });
        let weak = WeakClearSiteDataDelegate(Arc::downgrade(&strong));
        drop(strong);

        let origin = url::Url::parse("https://gone.example/").unwrap().origin();
        weak.clear_memory_cache(origin.clone());
        let (tx, rx) = crossbeam_channel::bounded(1);
        weak.clear_storage(
            StorageKey::first_party(&origin),
            Box::new(move || {
                let _ = tx.send(());
            }),
        );
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("weak delegate must still invoke done once partition has dropped");
    }
}
