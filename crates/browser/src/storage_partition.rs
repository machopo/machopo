//! A profile's storage, which each of its tabs shares (Chromium's
//! `StoragePartition`): its network context (the cookies, the blob URLs),
//! its `localStorage`, and its per-origin content settings.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use base::AtomicSequenceNumber;
use blob_storage::{BlobLease, BlobStorageContext, CapabilityError, RendererId};
use bytes::Bytes;
use ipc::data_pipe::Consumer;
use net::{BlobSource, NetworkContext, NetworkContextParams, UploadBody, UploadBodyPart};
use protocol::blob::{BlobError, MAX_BLOB_ITEMS};
use protocol::network::{RequestBodyPart, request_body_inline_bytes_total};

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
                let lease = blobs.acquire_from_renderer(renderer, *id)?;
                let Some(end) = offset.checked_add(*len) else {
                    return Err(CapabilityError::OutOfRange);
                };
                if end > lease.len() {
                    return Err(CapabilityError::OutOfRange);
                }
                resolved.push(UploadBodyPart::Blob {
                    source: blob_source_from_lease(blobs, lease),
                    offset: *offset,
                    len: *len,
                });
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

#[derive(Clone)]
pub struct StoragePartition {
    id: StoragePartitionId,
    network: NetworkContext,
    blobs: BlobStorageContext,
    test_blobs: TestBlobRegistry,
    resolved_post_bodies: ResolvedPostBodies,
    dom_storage: DomStorageContext,
    indexed_db: IndexedDbHost,
    /// The router of the message pipes between its renderers.
    ports: crate::port_router::PortRouting,
    content_settings: ContentSettings,
}

impl StoragePartition {
    /// `profile`'s: its network context started with `network`'s params
    /// (`StoragePartitionImpl::InitNetworkContext`), its cookies kept in
    /// the profile's folder if it has one, its HTTP cache in the profile's
    /// cache folder (`ProfileImpl`'s `GetUserCacheDirectory`).
    pub fn new(profile: &Profile, network: NetworkContextParams) -> std::io::Result<Self> {
        let network = NetworkContext::start(NetworkContextParams {
            data_directory: profile.dir().map(std::path::Path::to_path_buf),
            http_cache_directory: profile.cache_dir().map(|dir| dir.join(CACHE_DIRNAME)),
            ..network
        })?;
        let blobs = BlobStorageContext::new(network.runtime_handle());
        Ok(Self {
            id: StoragePartitionId(STORAGE_PARTITION_IDS.get_next()),
            network,
            blobs,
            test_blobs: TestBlobRegistry::default(),
            resolved_post_bodies: ResolvedPostBodies::default(),
            dom_storage: DomStorageContext::new(profile)?,
            indexed_db: IndexedDbHost::new(profile),
            ports: crate::port_router::PortRouting::default(),
            content_settings: ContentSettings::new(profile)?,
        })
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

    pub(crate) fn resolved_post_bodies(&self) -> &ResolvedPostBodies {
        &self.resolved_post_bodies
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

    pub fn content_settings(&self) -> &ContentSettings {
        &self.content_settings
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
