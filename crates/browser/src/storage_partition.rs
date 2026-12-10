//! A profile's storage, which each of its tabs shares (Chromium's
//! `StoragePartition`): its network context (the cookies, the blob URLs),
//! its `localStorage`, and its per-origin content settings.

use std::time::Instant;

use base::AtomicSequenceNumber;
use blob_storage::BlobStorageContext;
use net::{NetworkContext, NetworkContextParams};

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
pub struct StoragePartition {
    id: StoragePartitionId,
    network: NetworkContext,
    blobs: BlobStorageContext,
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
        // Abort blob stream reads first so external file handles release before
        // profile databases finish closing on Windows.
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
