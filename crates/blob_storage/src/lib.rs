//! Browser-side immutable Blob registry, per-renderer capability refcounting,
//! and streaming range reader (Chromium's `storage/browser/blob/`).
//!
//! Callers inside the browser process hold RAII [`BlobLease`] handles;
//! renderers hold per-process capability grants identified by
//! [`WireBlobId::Host`] (browser-exported) or [`WireBlobId::Client`]
//! (renderer-minted for asynchronous composite registration). Reclaimed item
//! lists—and any external file leases attached to them—are always dropped
//! strictly outside the internal registry mutex.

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

mod stream;

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use base::budget::{Budget, Charge};
use bytes::Bytes;
use ipc::data_pipe::{self, Consumer, Read, ReadInto};
use protocol::blob::{
    BLOB_PIPE_CAPACITY_BYTES, BLOB_READ_CHUNK_BYTES, BlobError, BlobPartWire,
    DEFAULT_PARTITION_MEMORY_BUDGET_BYTES, MAX_BLOB_BYTE_LENGTH, MAX_BLOB_ITEMS,
    MAX_CONCURRENT_READS_PER_RENDERER, MAX_INLINE_BLOB_UPLOAD_BYTES, WireBlobId,
    inline_bytes_total,
};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;

/// Default maximum number of concurrent `spawn_blocking` file-chunk reads per
/// [`BlobStorageContext`] so shared runtime blocking threads cannot be starved.
pub const DEFAULT_MAX_CONCURRENT_FILE_READS: usize = 4;

/// Opaque browser-internal identifier for a registered immutable blob entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlobId(u64);

impl BlobId {
    /// Returns the raw non-zero numeric identifier.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Drops a background task spawned on `BlobStorageContext`'s shared Tokio
/// runtime by aborting it immediately.
pub struct TaskAbort(AbortHandle);

impl Drop for TaskAbort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Identifies a renderer process owning capability grants in a
/// [`BlobStorageContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RendererId(pub u64);

/// Opaque RAII lease kept alive as long as any blob entry or active streaming
/// read references an underlying external file (for example, an IndexedDB
/// active blob reader guard).
pub type BlobExternalLease = Arc<dyn Any + Send + Sync>;

/// Random-access synchronous byte reader backing [`BlobItem::Reader`].
///
/// Invoked on `BlobStorageContext`'s blocking pool under the file-read
/// concurrency semaphore. Returning `Ok(0)`, a count exceeding `dst.len()`, or
/// `Err(_)` before the requested byte range finishes terminates the stream
/// short of `expected_len`.
pub trait BlobChunkReader: Send + Sync {
    /// Reads at least one byte starting at `offset` into `dst`.
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, BlobError>;
}

/// One immutable segment inside a flattened browser blob entry.
#[derive(Clone)]
pub enum BlobItem {
    /// Immutable in-memory byte slice shared via reference count.
    Bytes(Bytes),
    /// Slice of an immutable file opened exclusively inside the browser
    /// process. Never populated directly from an untrusted renderer path.
    File {
        path: PathBuf,
        offset: u64,
        len: u64,
        expected_file_size: Option<u64>,
        lease: Option<BlobExternalLease>,
    },
    /// Slice of an immutable browser-managed random-access stream (such as an
    /// IndexedDB SQLite blob row read via incremental `sqlite3_blob_read`).
    Reader {
        reader: Arc<dyn BlobChunkReader>,
        offset: u64,
        len: u64,
        lease: Option<BlobExternalLease>,
    },
}

impl BlobItem {
    /// Logical byte length contributed by this segment.
    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(data) => u64::try_from(data.len()).unwrap_or(u64::MAX),
            Self::File { len, .. } | Self::Reader { len, .. } => *len,
        }
    }

    /// Returns `true` if this segment carries zero bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl fmt::Debug for BlobItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes(data) => f
                .debug_struct("BlobItem::Bytes")
                .field("len", &data.len())
                .finish(),
            Self::File {
                path,
                offset,
                len,
                expected_file_size,
                lease,
            } => f
                .debug_struct("BlobItem::File")
                .field("path", path)
                .field("offset", offset)
                .field("len", len)
                .field("expected_file_size", expected_file_size)
                .field("has_lease", &lease.is_some())
                .finish(),
            Self::Reader {
                reader: _,
                offset,
                len,
                lease,
            } => f
                .debug_struct("BlobItem::Reader")
                .field("offset", offset)
                .field("len", len)
                .field("has_lease", &lease.is_some())
                .finish(),
        }
    }
}

/// Resource and streaming configuration for a [`BlobStorageContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobStorageConfig {
    pub partition_memory_budget_bytes: u64,
    pub max_inline_upload_bytes: usize,
    pub max_blob_items: usize,
    pub max_blob_byte_length: u64,
    pub max_concurrent_reads_per_renderer: usize,
    pub max_concurrent_file_reads: usize,
    pub pipe_capacity_bytes: usize,
    pub read_chunk_bytes: usize,
}

impl Default for BlobStorageConfig {
    fn default() -> Self {
        Self {
            partition_memory_budget_bytes: DEFAULT_PARTITION_MEMORY_BUDGET_BYTES,
            max_inline_upload_bytes: MAX_INLINE_BLOB_UPLOAD_BYTES,
            max_blob_items: MAX_BLOB_ITEMS,
            max_blob_byte_length: MAX_BLOB_BYTE_LENGTH,
            max_concurrent_reads_per_renderer: MAX_CONCURRENT_READS_PER_RENDERER,
            max_concurrent_file_reads: DEFAULT_MAX_CONCURRENT_FILE_READS,
            pipe_capacity_bytes: BLOB_PIPE_CAPACITY_BYTES,
            read_chunk_bytes: BLOB_READ_CHUNK_BYTES,
        }
    }
}

/// Protocol-level capability violation returned when a renderer submits an
/// invalid, unauthorized, duplicate, or out-of-range IPC blob request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityError {
    /// Numeric identifier was `0` (reserved as invalid).
    InvalidId,
    /// Calling renderer holds no live grant for the supplied [`WireBlobId`].
    UnknownBlob,
    /// Calling renderer already holds a live registration for `client_id`.
    DuplicateClientId,
    /// Slice bounds overflowed `u64` or exceeded the source blob's logical size.
    OutOfRange,
    /// Combined inline `Bytes` in `register_from_renderer` exceeded the cap.
    InlinePayloadTooLarge,
    /// Reference count or monotonic identifier space exhausted `u64::MAX`.
    RefCountOverflow,
}

impl fmt::Display for CapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId => f.write_str("blob id must be non-zero"),
            Self::UnknownBlob => f.write_str("renderer does not hold a grant for this blob id"),
            Self::DuplicateClientId => f.write_str("client blob alias is already registered"),
            Self::OutOfRange => f.write_str("blob slice range is out of bounds"),
            Self::InlinePayloadTooLarge => {
                f.write_str("inline blob registration payload too large")
            }
            Self::RefCountOverflow => f.write_str("blob reference count or id overflowed"),
        }
    }
}

impl std::error::Error for CapabilityError {}

/// Failure returned by [`BlobStorageContext::read_range_for_renderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Untrusted renderer broke IPC capability or range invariants (`BadMessage`).
    Capability(CapabilityError),
    /// Operational failure that should surface cleanly without killing the renderer.
    Blob(BlobError),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Capability(err) => err.fmt(f),
            Self::Blob(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {}

/// Handle returned when a streaming range read begins.
///
/// Consumers treat `Read::Done` as complete only when strictly `expected_len`
/// bytes were received; receiving fewer bytes indicates an I/O error, expected
/// file size mismatch, cancellation, or registry shutdown (`NotReadable`).
pub struct BlobReadStream {
    pub expected_len: u64,
    pub consumer: Consumer,
}

impl fmt::Debug for BlobReadStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobReadStream")
            .field("expected_len", &self.expected_len)
            .finish_non_exhaustive()
    }
}

/// Browser-internal RAII reference keeping a registered blob entry alive
/// (analogous to Chromium's `storage::BlobDataHandle`).
pub struct BlobLease {
    inner: Arc<Shared>,
    id: BlobId,
    logical_len: u64,
    broken_error: Option<BlobError>,
}

impl BlobLease {
    /// Internal identifier for this blob entry.
    pub const fn id(&self) -> BlobId {
        self.id
    }

    /// Logical byte length of the blob (preserved even for broken entries).
    pub const fn len(&self) -> u64 {
        self.logical_len
    }

    /// Returns `true` if the blob has zero logical bytes.
    pub const fn is_empty(&self) -> bool {
        self.logical_len == 0
    }

    /// Returns the recorded operational error when this entry is broken.
    pub const fn broken_error(&self) -> Option<BlobError> {
        self.broken_error
    }
}

impl Clone for BlobLease {
    fn clone(&self) -> Self {
        let mut state = self.inner.lock();
        if let Some(entry) = state.entries.get_mut(&self.id)
            && entry.total_refs < u64::MAX
        {
            // Pinning at `u64::MAX` matches `Arc`'s immortality strategy:
            // `release_refs` refuses to decrement a pinned entry, preventing
            // premature reclamation without introducing a panic path.
            entry.total_refs = entry.total_refs.saturating_add(1);
        }
        Self {
            inner: Arc::clone(&self.inner),
            id: self.id,
            logical_len: self.logical_len,
            broken_error: self.broken_error,
        }
    }
}

impl Drop for BlobLease {
    fn drop(&mut self) {
        let reclaimed = {
            let mut state = self.inner.lock();
            release_refs(&mut state, self.id, 1)
        };
        drop(reclaimed);
    }
}

/// Room in a [`BlobStorageContext`] for bytes still to come
/// ([`BlobStorageContext::reserve_bytes_for`]): charged to a renderer's
/// budget and to its partition's until the blob it is filled with takes the
/// charge over, or until it is dropped.
pub struct BytesReservation {
    inner: Arc<Shared>,
    len: u64,
    /// The renderer's; `None` once a blob took it over, and with it the
    /// partition's.
    charge: Option<Charge>,
}

impl BytesReservation {
    pub const fn len(&self) -> u64 {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// A blob of the bytes `consumer` gives, which are to be as many as
    /// were reserved: read into room taken for all of them at once, so
    /// copied once. [`BlobError::NotReadable`] if fewer or more come,
    /// [`BlobError::OutOfMemory`] if the room can't be had. Dropped before
    /// it is done (no one wants the blob), it lets `consumer` and the
    /// reservation go.
    pub async fn fill_from(self, mut consumer: Consumer) -> Result<BlobLease, BlobError> {
        let len = usize::try_from(self.len).map_err(|_| BlobError::OutOfMemory)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| BlobError::OutOfMemory)?;
        let readable = Arc::new(tokio::sync::Notify::new());
        let wake = Arc::clone(&readable);
        consumer.watch(move || wake.notify_one());
        loop {
            // Enabled before the read: what comes after it wakes the wait
            // below.
            let notified = readable.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let remaining = len.saturating_sub(bytes.len());
            // No more than the room left goes into it, so it never grows
            // (and copies what it has); a byte past it is a giver that
            // gives more than it said.
            let read = if remaining == 0 {
                match consumer.read(1) {
                    Read::Data(_) => return Err(BlobError::NotReadable),
                    Read::Empty => ReadInto::Empty,
                    Read::Done => ReadInto::Done,
                }
            } else {
                consumer
                    .read_into(&mut bytes, remaining)
                    .map_err(|_| BlobError::OutOfMemory)?
            };
            match read {
                ReadInto::Data(_) => {}
                ReadInto::Empty => notified.await,
                ReadInto::Done => break,
            }
        }
        if bytes.len() != len {
            return Err(BlobError::NotReadable);
        }
        self.fill(Bytes::from(bytes))
    }

    /// A blob of `data`, as long as was reserved, which takes the charges
    /// over.
    fn fill(mut self, data: Bytes) -> Result<BlobLease, BlobError> {
        let items: Arc<[BlobItem]> = if data.is_empty() {
            Arc::from(Vec::new())
        } else {
            Arc::from(vec![BlobItem::Bytes(data)])
        };
        let mut state = self.inner.lock();
        if state.closed {
            drop(state);
            return Err(BlobError::ShuttingDown);
        }
        let Ok(id) = alloc_blob_id(&mut state) else {
            drop(state);
            return Err(BlobError::OutOfMemory);
        };
        state.entries.insert(
            id,
            BlobEntry {
                total_refs: 1,
                state: EntryState::Ready {
                    items,
                    logical_len: self.len,
                    memory_bytes: self.len,
                    _charge: self.charge.take(),
                },
            },
        );
        drop(state);
        Ok(BlobLease {
            inner: Arc::clone(&self.inner),
            id,
            logical_len: self.len,
            broken_error: None,
        })
    }
}

impl Drop for BytesReservation {
    fn drop(&mut self) {
        // Not filled: the partition's is given back here, the renderer's
        // as the charge goes.
        if self.charge.take().is_some() {
            let mut state = self.inner.lock();
            state.total_memory_bytes = state.total_memory_bytes.saturating_sub(self.len);
        }
    }
}

impl fmt::Debug for BytesReservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BytesReservation")
            .field("len", &self.len)
            .field("filled", &self.charge.is_none())
            .finish()
    }
}

impl fmt::Debug for BlobLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobLease")
            .field("id", &self.id)
            .field("logical_len", &self.logical_len)
            .field("broken_error", &self.broken_error)
            .finish()
    }
}

enum EntryState {
    Ready {
        items: Arc<[BlobItem]>,
        logical_len: u64,
        memory_bytes: u64,
        /// `memory_bytes`, charged to the renderer that made it until no one
        /// has it (wherever it went); none for the browser's own. Given back
        /// as the entry goes.
        _charge: Option<Charge>,
    },
    Broken {
        logical_len: u64,
        error: BlobError,
    },
}

impl EntryState {
    const fn logical_len(&self) -> u64 {
        match self {
            Self::Ready { logical_len, .. } | Self::Broken { logical_len, .. } => *logical_len,
        }
    }

    const fn broken_error(&self) -> Option<BlobError> {
        match self {
            Self::Ready { .. } => None,
            Self::Broken { error, .. } => Some(*error),
        }
    }
}

struct BlobEntry {
    /// Sum of live [`BlobLease`] instances, every renderer's `host_refs` count,
    /// and every renderer's `client_aliases` entry pointing at this blob.
    total_refs: u64,
    state: EntryState,
}

#[derive(Default)]
struct RendererTable {
    host_refs: HashMap<BlobId, u64>,
    /// Live `WireBlobId::Client` bindings, each owning exactly 1 reference.
    /// Entries are removed on `drop_renderer_blob` so long-lived tabs cannot
    /// accumulate unbounded historical alias sets.
    client_aliases: HashMap<u64, BlobId>,
    active_reads: usize,
}

impl RendererTable {
    fn is_empty(&self) -> bool {
        self.host_refs.is_empty() && self.client_aliases.is_empty() && self.active_reads == 0
    }

    fn resolve(&self, wire_id: WireBlobId) -> Result<BlobId, CapabilityError> {
        if !wire_id.is_valid() {
            return Err(CapabilityError::InvalidId);
        }
        match wire_id {
            WireBlobId::Host(raw) => {
                let id = BlobId(raw);
                self.host_refs
                    .get(&id)
                    .filter(|&&count| count > 0)
                    .map(|_| id)
                    .ok_or(CapabilityError::UnknownBlob)
            }
            WireBlobId::Client(client_id) => self
                .client_aliases
                .get(&client_id)
                .copied()
                .ok_or(CapabilityError::UnknownBlob),
        }
    }
}

struct PendingTask {
    renderer: Option<RendererId>,
    cancelled: Arc<AtomicBool>,
}

struct ActiveTask {
    renderer: Option<RendererId>,
    abort: AbortHandle,
    cancelled: Arc<AtomicBool>,
}

struct State {
    next_blob_id: u64,
    next_task_id: u64,
    closed: bool,
    total_memory_bytes: u64,
    entries: HashMap<BlobId, BlobEntry>,
    renderers: HashMap<RendererId, RendererTable>,
    /// Tasks whose slot is reserved while `runtime.spawn` runs outside the lock.
    pending_tasks: HashMap<u64, PendingTask>,
    active_tasks: HashMap<u64, ActiveTask>,
    /// Total live [`ActiveTaskGuard`] records (both pending and active, until
    /// outer future and any in-flight `spawn_blocking` closure have dropped).
    active_tasks_live: usize,
}

struct Shared {
    runtime: Handle,
    config: BlobStorageConfig,
    file_semaphore: Arc<Semaphore>,
    state: Mutex<State>,
    drained: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct ActiveTaskGuard {
    shared: Arc<Shared>,
    task_id: u64,
    renderer: Option<RendererId>,
    // Taken and dropped at the start of `Drop::drop` outside `shared.lock()` so
    // `closed_by(deadline)` cannot observe completion before any external file
    // lease held solely by this read finishes dropping.
    lease: Option<BlobLease>,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        drop(self.lease.take());
        let (removed_pending, removed_active) = {
            let mut state = self.shared.lock();
            let pending = state.pending_tasks.remove(&self.task_id);
            let active = state.active_tasks.remove(&self.task_id);
            state.active_tasks_live = state.active_tasks_live.saturating_sub(1);
            if let Some(renderer) = self.renderer
                && let Some(table) = state.renderers.get_mut(&renderer)
            {
                table.active_reads = table.active_reads.saturating_sub(1);
                if table.is_empty() {
                    state.renderers.remove(&renderer);
                }
            }
            if state.active_tasks_live == 0 {
                self.shared.drained.notify_all();
            }
            (pending, active)
        };
        drop(removed_pending);
        drop(removed_active);
    }
}

/// Per-`StoragePartition` registry of browser-managed immutable blobs
/// (Chromium's `storage::BlobStorageContext`).
///
/// Cloning shares the same underlying registry. Dropping a context does not own
/// or shut down the injected Tokio `Runtime`; call [`Self::close`] and
/// [`Self::closed_by`] during partition teardown from outside the runtime.
#[derive(Clone)]
pub struct BlobStorageContext {
    inner: Arc<Shared>,
}

impl BlobStorageContext {
    /// Creates a registry executing stream reads on `runtime` with default limits.
    pub fn new(runtime: Handle) -> Self {
        Self::with_config(runtime, BlobStorageConfig::default())
    }

    /// Creates a registry with explicit resource limits (non-zero minimums are
    /// enforced on concurrency, pipe capacity, and chunk size).
    pub fn with_config(runtime: Handle, mut config: BlobStorageConfig) -> Self {
        config.max_concurrent_file_reads = config.max_concurrent_file_reads.max(1);
        config.pipe_capacity_bytes = config.pipe_capacity_bytes.max(1);
        config.read_chunk_bytes = config.read_chunk_bytes.max(1);
        config.max_blob_byte_length = config.max_blob_byte_length.min(MAX_BLOB_BYTE_LENGTH);
        Self {
            inner: Arc::new(Shared {
                runtime,
                file_semaphore: Arc::new(Semaphore::new(config.max_concurrent_file_reads)),
                config,
                state: Mutex::new(State {
                    next_blob_id: 1,
                    next_task_id: 1,
                    closed: false,
                    total_memory_bytes: 0,
                    entries: HashMap::new(),
                    renderers: HashMap::new(),
                    pending_tasks: HashMap::new(),
                    active_tasks: HashMap::new(),
                    active_tasks_live: 0,
                }),
                drained: Condvar::new(),
            }),
        }
    }

    /// Returns the effective configuration of this registry.
    pub fn config(&self) -> BlobStorageConfig {
        self.inner.config
    }

    /// Spawns a background task on this registry's shared Tokio runtime and
    /// returns an RAII guard that aborts the task when dropped.
    pub fn spawn_abortable(
        &self,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> TaskAbort {
        TaskAbort(self.inner.runtime.spawn(future).abort_handle())
    }

    /// Registers an immutable in-memory byte buffer for browser-internal use.
    pub fn register_bytes(&self, data: Bytes) -> Result<BlobLease, BlobError> {
        if data.is_empty() {
            return self.register_items(Vec::new());
        }
        self.register_items(vec![BlobItem::Bytes(data)])
    }

    /// Registers an immutable file slice (with optional external RAII lease)
    /// for browser-internal use. Does not charge the in-memory byte budget.
    pub fn register_file(
        &self,
        path: PathBuf,
        offset: u64,
        len: u64,
        expected_file_size: Option<u64>,
        lease: Option<BlobExternalLease>,
    ) -> Result<BlobLease, BlobError> {
        if offset.checked_add(len).is_none() {
            return Err(BlobError::SizeOverflow);
        }
        self.register_items(vec![BlobItem::File {
            path,
            offset,
            len,
            expected_file_size,
            lease,
        }])
    }

    /// Registers an immutable random-access reader slice (with optional
    /// external RAII lease) for browser-internal use. Does not charge the
    /// in-memory byte budget.
    ///
    /// Pass external resource release guards through `lease` rather than
    /// `reader`'s `Drop` impl so [`Self::closed_by`] strictly observes every
    /// lease drop even if an unpolled read task is aborted during shutdown.
    pub fn register_reader(
        &self,
        reader: Arc<dyn BlobChunkReader>,
        offset: u64,
        len: u64,
        lease: Option<BlobExternalLease>,
    ) -> Result<BlobLease, BlobError> {
        self.register_items(vec![BlobItem::Reader {
            reader,
            offset,
            len,
            lease,
        }])
    }

    /// Registers an immutable in-memory byte buffer a renderer made (sent
    /// to another), its bytes charged to `charge_to` (that renderer's) until
    /// no one has it: past that budget it fails with
    /// [`BlobError::OutOfMemory`], as past the partition's.
    pub fn register_bytes_for(
        &self,
        data: Bytes,
        charge_to: &Arc<Budget>,
    ) -> Result<BlobLease, BlobError> {
        if data.is_empty() {
            return self.register_items(Vec::new());
        }
        self.register_items_charged(vec![BlobItem::Bytes(data)], Some(charge_to))
    }

    /// Room for `len` bytes a renderer is to give (a `blob:` URL's blob it
    /// keeps, which the browser pulls), charged before they come, as
    /// [`Self::register_bytes_for`] charges what is at hand: to `charge_to`
    /// (that renderer's) and to the partition's in-memory budget, past
    /// either of which it fails with [`BlobError::OutOfMemory`] and nothing
    /// is pulled (Chromium's `BlobMemoryController::ReserveMemoryQuota`,
    /// before it asks the renderer). Given back as it is dropped, unless
    /// [filled](BytesReservation::fill_from).
    pub fn reserve_bytes_for(
        &self,
        len: u64,
        charge_to: &Arc<Budget>,
    ) -> Result<BytesReservation, BlobError> {
        if len > self.inner.config.max_blob_byte_length {
            return Err(BlobError::SizeOverflow);
        }
        let mut state = self.inner.lock();
        if state.closed {
            return Err(BlobError::ShuttingDown);
        }
        let next_memory = state
            .total_memory_bytes
            .checked_add(len)
            .filter(|&sum| sum <= self.inner.config.partition_memory_budget_bytes)
            .ok_or(BlobError::OutOfMemory)?;
        let charge = charge_to
            .try_charge(len)
            .map_err(|_| BlobError::OutOfMemory)?;
        state.total_memory_bytes = next_memory;
        Ok(BytesReservation {
            inner: Arc::clone(&self.inner),
            len,
            charge: Some(charge),
        })
    }

    /// Registers an already-flat list of browser-internal [`BlobItem`]s.
    ///
    /// Zero-length items are discarded so unused buffers, readers, or external
    /// leases are released immediately outside the registry lock.
    pub fn register_items(&self, items: Vec<BlobItem>) -> Result<BlobLease, BlobError> {
        self.register_items_charged(items, None)
    }

    fn register_items_charged(
        &self,
        items: Vec<BlobItem>,
        charge_to: Option<&Arc<Budget>>,
    ) -> Result<BlobLease, BlobError> {
        let mut kept = Vec::with_capacity(items.len());
        let mut discarded = Vec::new();
        let mut logical_len: u64 = 0;
        let mut memory_bytes: u64 = 0;
        for item in items {
            let item_len = item.len();
            if item_len == 0 {
                if let BlobItem::File { offset, len, .. } | BlobItem::Reader { offset, len, .. } =
                    &item
                    && offset.checked_add(*len).is_none()
                {
                    drop(item);
                    drop(discarded);
                    return Err(BlobError::SizeOverflow);
                }
                discarded.push(item);
                continue;
            }
            if let BlobItem::File { offset, len, .. } | BlobItem::Reader { offset, len, .. } = &item
                && offset.checked_add(*len).is_none()
            {
                return Err(BlobError::SizeOverflow);
            }
            if kept.len() >= self.inner.config.max_blob_items {
                return Err(BlobError::TooManyItems);
            }
            logical_len = logical_len
                .checked_add(item_len)
                .filter(|&sum| sum <= self.inner.config.max_blob_byte_length)
                .ok_or(BlobError::SizeOverflow)?;
            if matches!(item, BlobItem::Bytes(_)) {
                memory_bytes = memory_bytes
                    .checked_add(item_len)
                    .ok_or(BlobError::OutOfMemory)?;
            }
            kept.push(item);
        }
        let arc_items: Arc<[BlobItem]> = kept.into();
        let result = {
            let mut state = self.inner.lock();
            if state.closed {
                Err(BlobError::ShuttingDown)
            } else {
                let Some(next_memory) = state
                    .total_memory_bytes
                    .checked_add(memory_bytes)
                    .filter(|&sum| sum <= self.inner.config.partition_memory_budget_bytes)
                else {
                    drop(state);
                    drop(arc_items);
                    drop(discarded);
                    return Err(BlobError::OutOfMemory);
                };
                let charge = match charge_to.map(|budget| budget.try_charge(memory_bytes)) {
                    None => None,
                    Some(Ok(charge)) => Some(charge),
                    Some(Err(_)) => {
                        drop(state);
                        drop(arc_items);
                        drop(discarded);
                        return Err(BlobError::OutOfMemory);
                    }
                };
                let id = alloc_blob_id(&mut state).map_err(|_| BlobError::OutOfMemory)?;
                state.total_memory_bytes = next_memory;
                state.entries.insert(
                    id,
                    BlobEntry {
                        total_refs: 1,
                        state: EntryState::Ready {
                            items: Arc::clone(&arc_items),
                            logical_len,
                            memory_bytes,
                            _charge: charge,
                        },
                    },
                );
                Ok(BlobLease {
                    inner: Arc::clone(&self.inner),
                    id,
                    logical_len,
                    broken_error: None,
                })
            }
        };
        drop(arc_items);
        drop(discarded);
        result
    }

    /// Grants `renderer` one `WireBlobId::Host` capability reference for `lease`.
    ///
    /// Every call increments `renderer`'s `host_refs` count by 1 and must be
    /// matched by one [`Self::drop_renderer_blob`] (or [`Self::forget_renderer`]).
    pub fn export_to_renderer(
        &self,
        renderer: RendererId,
        lease: &BlobLease,
    ) -> Result<WireBlobId, CapabilityError> {
        if !Arc::ptr_eq(&self.inner, &lease.inner) {
            return Err(CapabilityError::UnknownBlob);
        }
        let mut state = self.inner.lock();
        let entry = state
            .entries
            .get_mut(&lease.id)
            .ok_or(CapabilityError::UnknownBlob)?;
        let next_total = entry
            .total_refs
            .checked_add(1)
            .ok_or(CapabilityError::RefCountOverflow)?;
        let current_host = state
            .renderers
            .get(&renderer)
            .and_then(|table| table.host_refs.get(&lease.id).copied())
            .unwrap_or(0);
        let next_host = current_host
            .checked_add(1)
            .ok_or(CapabilityError::RefCountOverflow)?;
        if let Some(entry_mut) = state.entries.get_mut(&lease.id) {
            entry_mut.total_refs = next_total;
        }
        state
            .renderers
            .entry(renderer)
            .or_default()
            .host_refs
            .insert(lease.id, next_host);
        Ok(WireBlobId::Host(lease.id.raw()))
    }

    /// Validates that `renderer` holds a live grant for `wire_id` and mints a
    /// browser-internal RAII [`BlobLease`] referencing the same entry.
    pub fn acquire_from_renderer(
        &self,
        renderer: RendererId,
        wire_id: WireBlobId,
    ) -> Result<BlobLease, CapabilityError> {
        let mut state = self.inner.lock();
        let blob_id = state
            .renderers
            .get(&renderer)
            .ok_or(if wire_id.is_valid() {
                CapabilityError::UnknownBlob
            } else {
                CapabilityError::InvalidId
            })?
            .resolve(wire_id)?;
        let entry = state
            .entries
            .get_mut(&blob_id)
            .ok_or(CapabilityError::UnknownBlob)?;
        entry.total_refs = entry
            .total_refs
            .checked_add(1)
            .ok_or(CapabilityError::RefCountOverflow)?;
        Ok(BlobLease {
            inner: Arc::clone(&self.inner),
            id: blob_id,
            logical_len: entry.state.logical_len(),
            broken_error: entry.state.broken_error(),
        })
    }

    /// Registers a fire-and-forget composite blob under `renderer`'s
    /// `WireBlobId::Client(client_id)` namespace.
    ///
    /// Protocol violations (invalid/unauthorized IDs, duplicate live
    /// `client_id`, out-of-range slice bounds, or inline payload above
    /// `max_inline_upload_bytes`) return `Err(CapabilityError)` without binding
    /// `client_id`. Operational limits (`max_blob_items`, `max_blob_byte_length`,
    /// partition memory budget, `charge_to` (the renderer's share of it),
    /// referencing a `Broken` source, or registry shutdown) succeed and
    /// record a zero-byte `Broken` entry so legitimate resource exhaustion
    /// fails on read instead of killing the renderer.
    pub fn register_from_renderer(
        &self,
        renderer: RendererId,
        charge_to: &Arc<Budget>,
        client_id: u64,
        parts: Vec<BlobPartWire>,
    ) -> Result<(), CapabilityError> {
        if client_id == 0 {
            return Err(CapabilityError::InvalidId);
        }
        if inline_bytes_total(&parts, self.inner.config.max_inline_upload_bytes).is_none() {
            return Err(CapabilityError::InlinePayloadTooLarge);
        }
        let mut discarded_items: Vec<BlobItem> = Vec::new();
        let result = {
            let mut state = self.inner.lock();
            if state
                .renderers
                .get(&renderer)
                .is_some_and(|table| table.client_aliases.contains_key(&client_id))
            {
                return Err(CapabilityError::DuplicateClientId);
            }
            enum ResolvedPart {
                Bytes(Bytes),
                SourceReady {
                    items: Arc<[BlobItem]>,
                    offset: u64,
                    len: u64,
                },
                SourceBroken(BlobError),
            }
            let mut resolved = Vec::with_capacity(parts.len());
            let mut logical_len: u64 = 0;
            let mut broken: Option<BlobError> = state.closed.then_some(BlobError::ShuttingDown);
            for part in parts {
                match part {
                    BlobPartWire::Data(buf) => {
                        let bytes = buf.into_bytes();
                        let part_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                        match logical_len
                            .checked_add(part_len)
                            .filter(|&sum| sum <= self.inner.config.max_blob_byte_length)
                        {
                            Some(next) => logical_len = next,
                            None => {
                                logical_len = u64::MAX;
                                broken.get_or_insert(BlobError::SizeOverflow);
                            }
                        }
                        if !bytes.is_empty() {
                            resolved.push(ResolvedPart::Bytes(bytes));
                        }
                    }
                    BlobPartWire::Blob { id, offset, len } => {
                        let blob_id = state
                            .renderers
                            .get(&renderer)
                            .ok_or(if id.is_valid() {
                                CapabilityError::UnknownBlob
                            } else {
                                CapabilityError::InvalidId
                            })?
                            .resolve(id)?;
                        let entry = state
                            .entries
                            .get(&blob_id)
                            .ok_or(CapabilityError::UnknownBlob)?;
                        let source_len = entry.state.logical_len();
                        let end = offset.checked_add(len).ok_or(CapabilityError::OutOfRange)?;
                        if end > source_len {
                            return Err(CapabilityError::OutOfRange);
                        }
                        match logical_len
                            .checked_add(len)
                            .filter(|&sum| sum <= self.inner.config.max_blob_byte_length)
                        {
                            Some(next) => logical_len = next,
                            None => {
                                logical_len = u64::MAX;
                                broken.get_or_insert(BlobError::SizeOverflow);
                            }
                        }
                        match &entry.state {
                            EntryState::Ready { items, .. } if len > 0 => {
                                resolved.push(ResolvedPart::SourceReady {
                                    items: Arc::clone(items),
                                    offset,
                                    len,
                                });
                            }
                            EntryState::Ready { .. } => {}
                            EntryState::Broken { error, .. } => {
                                resolved.push(ResolvedPart::SourceBroken(*error));
                            }
                        }
                    }
                }
            }
            let mut flat = Vec::new();
            let mut memory_bytes: u64 = 0;
            if broken.is_none() {
                for part in resolved {
                    match part {
                        ResolvedPart::Bytes(data) => {
                            if flat.len() >= self.inner.config.max_blob_items {
                                broken = Some(BlobError::TooManyItems);
                                break;
                            }
                            let part_len = u64::try_from(data.len()).unwrap_or(u64::MAX);
                            let Some(next_mem) = memory_bytes.checked_add(part_len) else {
                                broken = Some(BlobError::OutOfMemory);
                                break;
                            };
                            memory_bytes = next_mem;
                            flat.push(BlobItem::Bytes(data));
                        }
                        ResolvedPart::SourceReady { items, offset, len } => {
                            // Conservatively charge each entry for the length of its `Bytes`
                            // slices so copying a slice and dropping the parent cannot bypass
                            // the partition memory budget (sub-slices retain the parent `Arc`
                            // until all references drop).
                            if let Err(err) = stream::slice_items(
                                &items,
                                offset,
                                len,
                                self.inner.config.max_blob_items,
                                &mut flat,
                                &mut memory_bytes,
                            ) {
                                broken = Some(err);
                                break;
                            }
                        }
                        ResolvedPart::SourceBroken(err) => {
                            broken = Some(err);
                            break;
                        }
                    }
                }
            } else {
                drop(resolved);
            }
            // In the partition's budget, and in the renderer's share of it.
            let fits = || {
                let next = state
                    .total_memory_bytes
                    .checked_add(memory_bytes)
                    .filter(|&sum| sum <= self.inner.config.partition_memory_budget_bytes)?;
                Some((next, charge_to.try_charge(memory_bytes).ok()?))
            };
            let new_state = if let Some(error) = broken {
                discarded_items = flat;
                EntryState::Broken { logical_len, error }
            } else if let Some((next_total_mem, charge)) = fits() {
                state.total_memory_bytes = next_total_mem;
                EntryState::Ready {
                    items: flat.into(),
                    logical_len,
                    memory_bytes,
                    _charge: Some(charge),
                }
            } else {
                discarded_items = flat;
                EntryState::Broken {
                    logical_len,
                    error: BlobError::OutOfMemory,
                }
            };
            let new_id = alloc_blob_id(&mut state)?;
            state.entries.insert(
                new_id,
                BlobEntry {
                    total_refs: 1,
                    state: new_state,
                },
            );
            state
                .renderers
                .entry(renderer)
                .or_default()
                .client_aliases
                .insert(client_id, new_id);
            Ok(())
        };
        drop(discarded_items);
        result
    }

    /// Releases one capability reference held by `renderer` for `wire_id`.
    pub fn drop_renderer_blob(
        &self,
        renderer: RendererId,
        wire_id: WireBlobId,
    ) -> Result<(), CapabilityError> {
        if !wire_id.is_valid() {
            return Err(CapabilityError::InvalidId);
        }
        let reclaimed = {
            let mut state = self.inner.lock();
            let table = state
                .renderers
                .get_mut(&renderer)
                .ok_or(CapabilityError::UnknownBlob)?;
            let blob_id = match wire_id {
                WireBlobId::Host(raw) => {
                    let id = BlobId(raw);
                    let count = table
                        .host_refs
                        .get_mut(&id)
                        .ok_or(CapabilityError::UnknownBlob)?;
                    if *count <= 1 {
                        table.host_refs.remove(&id);
                    } else {
                        *count = count.saturating_sub(1);
                    }
                    id
                }
                WireBlobId::Client(client_id) => table
                    .client_aliases
                    .remove(&client_id)
                    .ok_or(CapabilityError::UnknownBlob)?,
            };
            if table.is_empty() {
                state.renderers.remove(&renderer);
            }
            release_refs(&mut state, blob_id, 1)
        };
        drop(reclaimed);
        Ok(())
    }

    /// Starts streaming `offset..offset + len` of a browser-owned [`BlobLease`].
    ///
    /// Not subject to `max_concurrent_reads_per_renderer`.
    pub fn read_range(
        &self,
        lease: &BlobLease,
        offset: u64,
        len: u64,
    ) -> Result<BlobReadStream, BlobError> {
        if !Arc::ptr_eq(&self.inner, &lease.inner) {
            return Err(BlobError::NotReadable);
        }
        self.start_read(None, lease.clone(), offset, len)
    }

    /// Validates `renderer`'s grant for `wire_id` and starts streaming
    /// `offset..offset + len`, enforcing `max_concurrent_reads_per_renderer`.
    pub fn read_range_for_renderer(
        &self,
        renderer: RendererId,
        wire_id: WireBlobId,
        offset: u64,
        len: u64,
    ) -> Result<BlobReadStream, ReadError> {
        let lease = self
            .acquire_from_renderer(renderer, wire_id)
            .map_err(ReadError::Capability)?;
        let end = offset
            .checked_add(len)
            .ok_or(ReadError::Capability(CapabilityError::OutOfRange))?;
        if end > lease.logical_len {
            return Err(ReadError::Capability(CapabilityError::OutOfRange));
        }
        self.start_read(Some(renderer), lease, offset, len)
            .map_err(ReadError::Blob)
    }

    fn start_read(
        &self,
        renderer: Option<RendererId>,
        lease: BlobLease,
        offset: u64,
        len: u64,
    ) -> Result<BlobReadStream, BlobError> {
        let end = offset.checked_add(len).ok_or(BlobError::OutOfRange)?;
        let (mut sliced, task_id, cancelled) = {
            let mut state = self.inner.lock();
            if state.closed {
                return Err(BlobError::ShuttingDown);
            }
            let entry = state.entries.get(&lease.id).ok_or(BlobError::NotReadable)?;
            if end > entry.state.logical_len() {
                return Err(BlobError::OutOfRange);
            }
            let items = match &entry.state {
                EntryState::Ready { items, .. } => Arc::clone(items),
                EntryState::Broken { error, .. } => return Err(*error),
            };
            if len == 0 {
                let (producer, mut consumer) = data_pipe::create(1);
                consumer.set_expected_len(0);
                drop(producer);
                return Ok(BlobReadStream {
                    expected_len: 0,
                    consumer,
                });
            }
            if let Some(renderer_id) = renderer {
                let active = state
                    .renderers
                    .get(&renderer_id)
                    .map_or(0, |table| table.active_reads);
                if active >= self.inner.config.max_concurrent_reads_per_renderer {
                    return Err(BlobError::TooManyConcurrentReads);
                }
            }
            let mut sliced = Vec::new();
            let mut ignored_mem: u64 = 0;
            // Source `items` is already flattened within `max_blob_items`.
            stream::slice_items(
                &items,
                offset,
                len,
                usize::MAX,
                &mut sliced,
                &mut ignored_mem,
            )?;
            let task_id = state.next_task_id;
            state.next_task_id = state
                .next_task_id
                .checked_add(1)
                .ok_or(BlobError::TooManyConcurrentReads)?;
            let cancelled = Arc::new(AtomicBool::new(false));
            state.active_tasks_live = state
                .active_tasks_live
                .checked_add(1)
                .ok_or(BlobError::TooManyConcurrentReads)?;
            if let Some(renderer_id) = renderer {
                let table = state.renderers.entry(renderer_id).or_default();
                table.active_reads = table.active_reads.saturating_add(1);
            }
            state.pending_tasks.insert(
                task_id,
                PendingTask {
                    renderer,
                    cancelled: Arc::clone(&cancelled),
                },
            );
            (sliced, task_id, cancelled)
        };
        // `guard.lease` retains the parent `BlobEntry` (and therefore every
        // external file lease) until after `pump_items` drops any open `File`.
        // Clearing cloned leases here outside the lock ensures an unpolled,
        // aborted task future cannot keep a lease alive past `ActiveTaskGuard`.
        for item in &mut sliced {
            if let BlobItem::File { lease, .. } | BlobItem::Reader { lease, .. } = item {
                *lease = None;
            }
        }
        let (producer, mut consumer) = data_pipe::create(self.inner.config.pipe_capacity_bytes);
        consumer.set_expected_len(len);
        let guard = Arc::new(ActiveTaskGuard {
            shared: Arc::clone(&self.inner),
            task_id,
            renderer,
            lease: Some(lease),
        });
        let future = stream::pump_items(
            guard,
            sliced,
            producer,
            self.inner.runtime.clone(),
            Arc::clone(&self.inner.file_semaphore),
            self.inner.config.read_chunk_bytes,
            Arc::clone(&cancelled),
        );
        // Spawn strictly outside `self.inner.lock()`: if the injected Tokio
        // runtime is already shut down, `Handle::spawn` drops `future` (and its
        // `ActiveTaskGuard`) synchronously on this thread.
        let abort = self.inner.runtime.spawn(future).abort_handle();
        let should_abort = {
            let mut state = self.inner.lock();
            if state.closed || state.pending_tasks.remove(&task_id).is_none() {
                true
            } else {
                state.active_tasks.insert(
                    task_id,
                    ActiveTask {
                        renderer,
                        abort: abort.clone(),
                        cancelled: Arc::clone(&cancelled),
                    },
                );
                false
            }
        };
        if should_abort {
            cancelled.store(true, Ordering::Release);
            abort.abort();
        }
        Ok(BlobReadStream {
            expected_len: len,
            consumer,
        })
    }

    /// Drops every capability grant held by `renderer` (O(grants owned by
    /// `renderer`)) and aborts its in-flight streaming reads.
    pub fn forget_renderer(&self, renderer: RendererId) {
        let mut reclaimed = Vec::new();
        let mut aborts = Vec::new();
        {
            let mut state = self.inner.lock();
            if let Some(table) = state.renderers.remove(&renderer) {
                for (blob_id, count) in table.host_refs {
                    if let Some(items) = release_refs(&mut state, blob_id, count) {
                        reclaimed.push(items);
                    }
                }
                for blob_id in table.client_aliases.into_values() {
                    if let Some(items) = release_refs(&mut state, blob_id, 1) {
                        reclaimed.push(items);
                    }
                }
            }
            state.pending_tasks.retain(|_, task| {
                if task.renderer == Some(renderer) {
                    task.cancelled.store(true, Ordering::Release);
                    false
                } else {
                    true
                }
            });
            state.active_tasks.retain(|_, task| {
                if task.renderer == Some(renderer) {
                    task.cancelled.store(true, Ordering::Release);
                    aborts.push(task.abort.clone());
                    false
                } else {
                    true
                }
            });
        }
        for abort in aborts {
            abort.abort();
        }
        drop(reclaimed);
    }

    /// Marks the registry closed so new reads fail with
    /// [`BlobError::ShuttingDown`], and cancels every in-flight streaming task.
    pub fn close(&self) {
        let mut aborts = Vec::new();
        {
            let mut state = self.inner.lock();
            state.closed = true;
            for (_, task) in state.pending_tasks.drain() {
                task.cancelled.store(true, Ordering::Release);
            }
            for (_, task) in state.active_tasks.drain() {
                task.cancelled.store(true, Ordering::Release);
                aborts.push(task.abort);
            }
        }
        for abort in aborts {
            abort.abort();
        }
    }

    /// Waits until every in-flight streaming task (including any active
    /// single-chunk `spawn_blocking` file read) has dropped its guard, or until
    /// `deadline` passes. Must not be called from inside the injected Tokio
    /// runtime thread.
    pub fn closed_by(&self, deadline: Instant) -> bool {
        let mut state = self.inner.lock();
        while state.active_tasks_live > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = deadline.saturating_duration_since(now);
            let (next, _) = self
                .inner
                .drained
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
        true
    }

    /// Returns the number of live entries currently tracked by the registry.
    pub fn entry_count(&self) -> usize {
        self.inner.lock().entries.len()
    }

    /// Returns the conservative sum of in-memory `Bytes` bytes currently charged
    /// against `partition_memory_budget_bytes`.
    pub fn total_memory_bytes(&self) -> u64 {
        self.inner.lock().total_memory_bytes
    }

    /// Returns the number of active streaming read tasks whose guards are still alive.
    pub fn active_read_count(&self) -> usize {
        self.inner.lock().active_tasks_live
    }
}

fn alloc_blob_id(state: &mut State) -> Result<BlobId, CapabilityError> {
    let id = state.next_blob_id;
    state.next_blob_id = state
        .next_blob_id
        .checked_add(1)
        .ok_or(CapabilityError::RefCountOverflow)?;
    Ok(BlobId(id))
}

fn release_refs(state: &mut State, id: BlobId, count: u64) -> Option<Arc<[BlobItem]>> {
    let entry = state.entries.get_mut(&id)?;
    if entry.total_refs == u64::MAX {
        return None;
    }
    entry.total_refs = entry.total_refs.saturating_sub(count);
    if entry.total_refs > 0 {
        return None;
    }
    let removed = state.entries.remove(&id)?;
    match removed.state {
        EntryState::Ready {
            items,
            memory_bytes,
            ..
        } => {
            state.total_memory_bytes = state.total_memory_bytes.saturating_sub(memory_bytes);
            Some(items)
        }
        EntryState::Broken { .. } => None,
    }
}
