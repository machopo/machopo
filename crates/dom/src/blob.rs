//! File API's `Blob` (Blink's `core/fileapi/blob.cc`): immutable byte contents
//! and a normalized MIME type, unbound to any realm. A `File` shares the same
//! GC type and attaches [`FileInfo`] (`name` and `last_modified`).
//!
//! Purely local blobs stay in memory ([`BlobBacking::InMemory`]) without
//! issuing browser IPC; browser-managed and composite remote blobs hold a
//! thread-safe reference-counted [`RemoteBlob`] handle plus a local byte sub-range
//! so `slice()` needs zero IPC and dropping the final clone releases the grant
//! directly over the process-wide browser channel from whichever thread drops it.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use elise::{External, Gc, GcObject, JsEdge};

use crate::{Cx, sites};

/// Mirror of `protocol::blob::MAX_BLOB_BYTE_LENGTH` (`2^53 - 1`), kept here so
/// `dom` stays decoupled from `protocol`. Checked by a compile-time assertion
/// in `renderer`.
pub const MAX_REMOTE_BLOB_BYTE_LENGTH: u64 = (1_u64 << 53) - 1;

/// Mirror of `protocol::blob::MAX_INLINE_BLOB_UPLOAD_BYTES` (64 MiB), checked
/// by a compile-time assertion in `renderer`.
pub const MAX_REMOTE_INLINE_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Mirror of `protocol::blob::MAX_BLOB_ITEMS` (4,096), checked by a
/// compile-time assertion in `renderer`.
pub const MAX_REMOTE_BLOB_ITEMS: usize = 4_096;

/// What a blob read resolves its promise with (`Cx::queue_blob_read`):
/// `text()`'s string, or `arrayBuffer()`'s bytes (`bytes()`'s, a
/// `Uint8Array` of them if `view`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobRead {
    Text(crate::DomString),
    Json(crate::DomString),
    Bytes {
        bytes: Vec<u8>,
        view: bool,
    },
    /// Reading a locally broken blob failed (`NotReadableError`).
    Error,
}

impl<'gc> Cx<'_, 'gc> {
    /// A blob read of `context`'s realm (File API's "read the blob" of
    /// `text()`, `arrayBuffer()`, `bytes()`): its promise, of the number
    /// this gives, resolved with `read` in a task of `context`'s (Blink's
    /// `FileReaderLoader` answers in a task), after the microtasks queued
    /// before it.
    pub fn queue_blob_read(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        read: BlobRead,
    ) -> u64 {
        let promise = self.new_promise_number();
        let cell = context.into_ref().blob_reads.get();
        let mut reads = cell.take();
        reads.push((promise, read));
        cell.set(reads);
        self.push_context_task(context, crate::window::BLOB_READ, promise);
        promise
    }

    /// The blob read whose promise is numbered `promise`, taken (its task
    /// runs).
    pub fn take_blob_read(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        promise: u64,
    ) -> Option<BlobRead> {
        let cell = context.into_ref().blob_reads.get();
        let mut reads = cell.take();
        let index = reads.iter().position(|(number, _)| *number == promise);
        let read = index.map(|index| reads.remove(index).1);
        cell.set(reads);
        read
    }
}

/// Per-renderer capability identifier mirroring `protocol::blob::WireBlobId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteBlobId {
    /// Grant exported by the browser process to this renderer.
    Host(u64),
    /// Alias minted by this renderer for a fire-and-forget composite register.
    Client(u64),
}

/// One serialized part sent through [`RemoteBlobTransport::register_composite`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBlobPart {
    /// Coalesced inline bytes uploaded alongside remote blob references.
    Data(Vec<u8>),
    /// Sub-range of an existing browser-managed blob granted to this renderer.
    Blob {
        id: RemoteBlobId,
        offset: u64,
        len: u64,
    },
}

/// Thread-safe process channel hook used by [`RemoteBlob`] to register
/// composite blobs synchronously into the ordered outbound IPC queue (before
/// returning the new handle) and release grants on final `Drop`.
pub trait RemoteBlobTransport: Send + Sync {
    /// Mints a fresh non-zero client alias, enqueues the asynchronous register
    /// message before returning so FIFO ordering precedes any later read or
    /// drop from any thread, and returns the bound [`RemoteBlobId::Client`],
    /// or `None` if registration could not be sent (over limit or channel gone).
    fn register_composite(&self, parts: Vec<RemoteBlobPart>) -> Option<RemoteBlobId>;

    /// Releases the single browser capability reference owned by `id`.
    fn drop_blob(&self, id: RemoteBlobId);
}

struct RemoteBlobInner {
    id: RemoteBlobId,
    transport: Arc<dyn RemoteBlobTransport>,
}

impl Drop for RemoteBlobInner {
    fn drop(&mut self) {
        self.transport.drop_blob(self.id);
    }
}

/// Shared RAII handle representing one capability grant in the browser's
/// `BlobStorageContext` (mirrors Chromium's thread-safe `BlobDataHandle`).
#[derive(Clone)]
pub struct RemoteBlob(Arc<RemoteBlobInner>);

impl RemoteBlob {
    /// Wraps a browser capability grant `id` whose single reference is released
    /// through `transport` once every clone in this process has been dropped.
    pub fn new(id: RemoteBlobId, transport: Arc<dyn RemoteBlobTransport>) -> Self {
        Self(Arc::new(RemoteBlobInner { id, transport }))
    }

    /// Underlying per-renderer capability identifier.
    pub fn id(&self) -> RemoteBlobId {
        self.0.id
    }

    /// Process transport backing this grant.
    pub fn transport(&self) -> &Arc<dyn RemoteBlobTransport> {
        &self.0.transport
    }

    /// Returns `true` when both handles share the exact same underlying grant.
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }
}

impl PartialEq for RemoteBlob {
    fn eq(&self, other: &Self) -> bool {
        Self::ptr_eq(self, other)
    }
}

impl Eq for RemoteBlob {}

/// One segment inside a structured [`BodyData`] payload (used by Fetch
/// `Request`/`Response`, `XMLHttpRequest`, and `multipart/form-data` form
/// submissions so browser-managed blobs stream without round-tripping bytes
/// back into the renderer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyPart {
    Bytes(Arc<[u8]>),
    Remote {
        handle: RemoteBlob,
        range: Range<u64>,
    },
}

/// Structured immutable HTTP/Fetch entity body retaining [`RemoteBlob`] slices
/// separately from inline bytes (analogous to Blink's `EncodedFormData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyData {
    /// Purely renderer-local bytes (fast path with zero extra wrapping).
    Bytes(Arc<[u8]>),
    /// Non-empty sequence containing at least one [`BodyPart::Remote`] segment.
    Parts {
        parts: Vec<BodyPart>,
        total_len: u64,
    },
    /// Contains a locally broken blob; consumers reject or fail cleanly with a
    /// network/read error without emitting an invalid blob capability ID.
    Broken,
}

impl BodyData {
    /// Wraps a purely in-memory byte buffer.
    pub fn from_bytes(bytes: Arc<[u8]>) -> Self {
        Self::Bytes(bytes)
    }

    /// Creates a body referencing `data` without materialising remote bytes.
    pub fn from_blob(data: &BlobData) -> Self {
        match data.backing() {
            BlobBacking::InMemory { .. } => Self::Bytes(data.shared_bytes()),
            BlobBacking::Remote { handle, range } => {
                if data.size() == 0 {
                    Self::Bytes(Arc::from([]))
                } else {
                    Self::Parts {
                        parts: vec![BodyPart::Remote {
                            handle: handle.clone(),
                            range: range.clone(),
                        }],
                        total_len: data.size(),
                    }
                }
            }
            BlobBacking::Broken => Self::Broken,
        }
    }

    /// Builds a body from `parts`, staying [`Self::Bytes`] when no remote
    /// segment is present and returning [`Self::Broken`] on `u64` length
    /// overflow.
    pub fn from_parts(parts: Vec<BodyPart>) -> Self {
        let mut total_len: u64 = 0;
        let mut has_remote = false;
        for part in &parts {
            let part_len = match part {
                BodyPart::Bytes(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                BodyPart::Remote { range, .. } => {
                    let len = range.end.saturating_sub(range.start);
                    if len > 0 {
                        has_remote = true;
                    }
                    len
                }
            };
            let Some(next) = total_len
                .checked_add(part_len)
                .filter(|&sum| sum <= MAX_REMOTE_BLOB_BYTE_LENGTH)
            else {
                return Self::Broken;
            };
            total_len = next;
        }
        if !has_remote {
            let Ok(cap) = usize::try_from(total_len) else {
                return Self::Broken;
            };
            let mut out = Vec::with_capacity(cap);
            for part in parts {
                if let BodyPart::Bytes(bytes) = part {
                    out.extend_from_slice(&bytes);
                }
            }
            return Self::Bytes(out.into());
        }
        let filtered: Vec<BodyPart> = parts
            .into_iter()
            .filter(|part| match part {
                BodyPart::Bytes(bytes) => !bytes.is_empty(),
                BodyPart::Remote { range, .. } => range.end > range.start,
            })
            .collect();
        Self::Parts {
            parts: filtered,
            total_len,
        }
    }

    /// Logical total byte length (`0` for [`Self::Broken`]).
    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            Self::Parts { total_len, .. } => *total_len,
            Self::Broken => 0,
        }
    }

    /// Returns `true` when the logical byte length is zero (excluding
    /// [`Self::Broken`]).
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Bytes(bytes) => bytes.is_empty(),
            Self::Parts { total_len, .. } => *total_len == 0,
            Self::Broken => false,
        }
    }

    /// Returns the inline byte slice when purely renderer-local.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::Parts { .. } | Self::Broken => None,
        }
    }

    /// Number of IPC wire segments this body expands to.
    pub fn part_count(&self) -> usize {
        match self {
            Self::Bytes(_) | Self::Broken => 1,
            Self::Parts { parts, .. } => parts.len(),
        }
    }

    /// Total length of inline byte segments only (`None` on `usize` overflow).
    pub fn inline_bytes_len(&self) -> Option<usize> {
        match self {
            Self::Bytes(bytes) => Some(bytes.len()),
            Self::Parts { parts, .. } => {
                let mut total: usize = 0;
                for part in parts {
                    if let BodyPart::Bytes(bytes) = part {
                        total = total.checked_add(bytes.len())?;
                    }
                }
                Some(total)
            }
            Self::Broken => Some(0),
        }
    }

    /// Wraps this body as a [`BlobData`] with `content_type`: zero-copy and
    /// zero-IPC for purely inline payloads or a single remote blob slice.
    pub fn to_blob_data(&self, content_type: String) -> BlobData {
        match self {
            Self::Bytes(bytes) => BlobData::from_shared(bytes.clone(), content_type),
            Self::Broken => BlobData::broken(0, content_type),
            Self::Parts { parts, .. } => {
                if let [BodyPart::Remote { handle, range }] = parts.as_slice() {
                    return BlobData::from_remote_range(
                        handle.clone(),
                        range.clone(),
                        content_type,
                    );
                }
                let staged: Vec<Option<BlobData>> = parts
                    .iter()
                    .map(|part| match part {
                        BodyPart::Bytes(_) => None,
                        BodyPart::Remote { handle, range } => Some(BlobData::from_remote_range(
                            handle.clone(),
                            range.clone(),
                            String::new(),
                        )),
                    })
                    .collect();
                let compose_parts: Vec<BlobComposePart<'_>> = parts
                    .iter()
                    .zip(staged.iter())
                    .map(|(part, blob)| match (part, blob) {
                        (BodyPart::Bytes(bytes), _) => BlobComposePart::Bytes(bytes),
                        (_, Some(blob)) => BlobComposePart::Blob(blob),
                        (BodyPart::Remote { .. }, None) => BlobComposePart::Bytes(&[]),
                    })
                    .collect();
                BlobData::compose_default(&compose_parts, content_type)
            }
        }
    }
}

impl fmt::Debug for RemoteBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteBlob")
            .field("id", &self.0.id)
            .finish_non_exhaustive()
    }
}

/// Underlying byte storage for a [`BlobData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobBacking {
    /// Purely renderer-local bytes shared via `Arc` across slices and clones.
    InMemory {
        bytes: Arc<[u8]>,
        range: Range<usize>,
    },
    /// Browser-managed immutable blob slice identified by capability handle.
    Remote {
        handle: RemoteBlob,
        range: Range<u64>,
    },
    /// Blob whose composition hit a local limit (inline bytes cap, maximum safe
    /// length, or a broken input); holds zero backing bytes and reports a read
    /// failure when consumed.
    Broken,
}

/// One input fragment passed to [`BlobData::compose`].
#[derive(Clone, Copy)]
pub enum BlobComposePart<'a> {
    Bytes(&'a [u8]),
    Blob(&'a BlobData),
}

/// A `Blob`: its immutable data handle and JS wrapper edge.
#[derive(GcObject)]
pub struct Blob {
    data: External<BlobData>,
    wrapper: JsEdge,
}

/// A blob's cached logical length, normalized MIME type, optional `File`
/// metadata, and backing storage (Blink's `BlobDataHandle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobData {
    size: u64,
    type_: String,
    /// A `File`'s.
    file: Option<FileInfo>,
    backing: BlobBacking,
}

/// What a `File` has beside its bytes and type: its name and its last
/// modification, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub name: String,
    pub last_modified: i64,
}

impl BlobData {
    /// Of all of `bytes`, of type `type_` (normalized already).
    pub fn new(bytes: Vec<u8>, type_: String) -> Self {
        let len = bytes.len();
        Self {
            size: u64::try_from(len).unwrap_or(u64::MAX),
            type_,
            file: None,
            backing: BlobBacking::InMemory {
                bytes: bytes.into(),
                range: 0..len,
            },
        }
    }

    /// Of all of `bytes`, shared (a fetch's body's), of type `type_`
    /// (normalized already).
    pub fn from_shared(bytes: Arc<[u8]>, type_: String) -> Self {
        let len = bytes.len();
        Self {
            size: u64::try_from(len).unwrap_or(u64::MAX),
            type_,
            file: None,
            backing: BlobBacking::InMemory {
                bytes,
                range: 0..len,
            },
        }
    }

    /// Wraps a browser-managed [`RemoteBlob`] sub-range `range`.
    pub fn from_remote_range(handle: RemoteBlob, range: Range<u64>, type_: String) -> Self {
        let size = range.end.saturating_sub(range.start);
        if size == 0 {
            return Self::new(Vec::new(), type_);
        }
        Self {
            size,
            type_,
            file: None,
            backing: BlobBacking::Remote { handle, range },
        }
    }

    /// Wraps a browser-managed [`RemoteBlob`] of logical length `size`.
    pub fn from_remote(handle: RemoteBlob, size: u64, type_: String) -> Self {
        Self {
            size,
            type_,
            file: None,
            backing: BlobBacking::Remote {
                handle,
                range: 0..size,
            },
        }
    }

    /// Creates a locally broken blob carrying logical length `size` and zero
    /// backing bytes (issues no browser IPC).
    pub fn broken(size: u64, type_: String) -> Self {
        Self {
            size,
            type_,
            file: None,
            backing: BlobBacking::Broken,
        }
    }

    /// Composes `parts` using the default remote blob size and inline upload
    /// limits.
    pub fn compose_default(parts: &[BlobComposePart<'_>], type_: String) -> Self {
        Self::compose(
            parts,
            type_,
            MAX_REMOTE_INLINE_UPLOAD_BYTES,
            MAX_REMOTE_BLOB_BYTE_LENGTH,
        )
    }

    /// Composes `parts` into a single [`BlobData`].
    ///
    /// Inputs without any `Remote` or `Broken` part stay purely in memory with
    /// zero IPC. When a `Remote` part is present, consecutive inline fragments
    /// are coalesced and submitted via `register_composite` before the returned
    /// handle escapes. Broken inputs, mismatched transports, inline bytes above
    /// `max_inline_bytes`, or totals exceeding `max_byte_length` yield
    /// [`BlobBacking::Broken`] locally without sending an invalid IPC message.
    pub fn compose(
        parts: &[BlobComposePart<'_>],
        type_: String,
        max_inline_bytes: usize,
        max_byte_length: u64,
    ) -> Self {
        let mut total_size: u64 = 0;
        let mut overflowed = false;
        let mut has_broken = false;
        let mut transport: Option<&Arc<dyn RemoteBlobTransport>> = None;

        for part in parts {
            let part_len = match part {
                BlobComposePart::Bytes(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                BlobComposePart::Blob(data) => {
                    match &data.backing {
                        BlobBacking::InMemory { .. } => {}
                        BlobBacking::Remote { handle, .. } => {
                            if let Some(first) = transport {
                                if !Arc::ptr_eq(first, handle.transport()) {
                                    has_broken = true;
                                }
                            } else {
                                transport = Some(handle.transport());
                            }
                        }
                        BlobBacking::Broken => has_broken = true,
                    }
                    data.size
                }
            };
            match total_size
                .checked_add(part_len)
                .filter(|&sum| sum <= max_byte_length)
            {
                Some(next) => total_size = next,
                None => {
                    total_size = u64::MAX;
                    overflowed = true;
                }
            }
        }

        if has_broken || overflowed {
            return Self::broken(total_size, type_);
        }

        let Some(transport) = transport else {
            let Ok(capacity) = usize::try_from(total_size) else {
                return Self::broken(total_size, type_);
            };
            let mut out = Vec::with_capacity(capacity);
            for part in parts {
                match part {
                    BlobComposePart::Bytes(bytes) => out.extend_from_slice(bytes),
                    BlobComposePart::Blob(data) => {
                        if let Some(bytes) = data.as_in_memory_bytes() {
                            out.extend_from_slice(bytes);
                        }
                    }
                }
            }
            return Self::new(out, type_);
        };

        let mut wire_parts = Vec::new();
        let mut pending_inline = Vec::new();
        let mut inline_total: usize = 0;
        let mut has_non_empty_remote = false;

        for part in parts {
            match part {
                BlobComposePart::Bytes(bytes) => {
                    let Some(next) = inline_total
                        .checked_add(bytes.len())
                        .filter(|&sum| sum <= max_inline_bytes)
                    else {
                        return Self::broken(total_size, type_);
                    };
                    inline_total = next;
                    pending_inline.extend_from_slice(bytes);
                }
                BlobComposePart::Blob(data) => match &data.backing {
                    BlobBacking::InMemory { bytes, range } => {
                        let slice = &bytes[range.clone()];
                        let Some(next) = inline_total
                            .checked_add(slice.len())
                            .filter(|&sum| sum <= max_inline_bytes)
                        else {
                            return Self::broken(total_size, type_);
                        };
                        inline_total = next;
                        pending_inline.extend_from_slice(slice);
                    }
                    BlobBacking::Remote { handle, range } => {
                        if data.size == 0 {
                            continue;
                        }
                        if !pending_inline.is_empty() {
                            wire_parts
                                .push(RemoteBlobPart::Data(std::mem::take(&mut pending_inline)));
                        }
                        has_non_empty_remote = true;
                        wire_parts.push(RemoteBlobPart::Blob {
                            id: handle.id(),
                            offset: range.start,
                            len: data.size,
                        });
                    }
                    BlobBacking::Broken => return Self::broken(total_size, type_),
                },
            }
        }

        if !has_non_empty_remote {
            return Self::new(pending_inline, type_);
        }
        if !pending_inline.is_empty() {
            wire_parts.push(RemoteBlobPart::Data(pending_inline));
        }
        if wire_parts.len() > MAX_REMOTE_BLOB_ITEMS {
            return Self::broken(total_size, type_);
        }
        let Some(id) = transport.register_composite(wire_parts) else {
            return Self::broken(total_size, type_);
        };
        Self::from_remote(
            RemoteBlob::new(id, Arc::clone(transport)),
            total_size,
            type_,
        )
    }

    /// Logical byte length of this blob (always available without IPC).
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// Underlying backing representation.
    pub const fn backing(&self) -> &BlobBacking {
        &self.backing
    }

    /// A `File`'s: these bytes and type, with `file`'s name and time.
    pub fn with_file(self, file: FileInfo) -> Self {
        Self {
            file: Some(file),
            ..self
        }
    }

    /// A `File`'s name and time; none for a blob that isn't one.
    pub fn file(&self) -> Option<&FileInfo> {
        self.file.as_ref()
    }

    /// Inline bytes if this blob is purely renderer-local; `None` for remote
    /// or broken blobs.
    pub fn as_in_memory_bytes(&self) -> Option<&[u8]> {
        match &self.backing {
            BlobBacking::InMemory { bytes, range } => Some(&bytes[range.clone()]),
            BlobBacking::Remote { .. } | BlobBacking::Broken => None,
        }
    }

    /// Its bytes, as a buffer of their own to share (the whole buffer, if
    /// they are all of it). Returns an empty buffer for remote or broken
    /// backings; callers supporting browser-backed blobs inspect `backing()`.
    pub fn shared_bytes(&self) -> Arc<[u8]> {
        match &self.backing {
            BlobBacking::InMemory { bytes, range } => {
                if *range == (0..bytes.len()) {
                    bytes.clone()
                } else {
                    bytes[range.clone()].into()
                }
            }
            BlobBacking::Remote { .. } | BlobBacking::Broken => Arc::from([]),
        }
    }

    /// Returns the inline byte slice for renderer-local blobs, or an empty
    /// slice for remote or broken backings; callers supporting browser-backed
    /// blobs inspect `backing()` instead.
    pub fn bytes(&self) -> &[u8] {
        self.as_in_memory_bytes().unwrap_or(&[])
    }

    pub fn type_(&self) -> &str {
        &self.type_
    }

    /// The bytes from `start` to `end` of this blob (clamped to its logical
    /// length, empty if `end <= start`), without issuing IPC; of type `type_`.
    pub fn slice(&self, start: u64, end: u64, type_: String) -> Self {
        let start = start.min(self.size);
        let end = end.min(self.size).max(start);
        let new_len = end.saturating_sub(start);
        // A slice of a `File` is always a `Blob`.
        match &self.backing {
            BlobBacking::InMemory { bytes, range } => {
                let start_off = usize::try_from(start).unwrap_or(range.len());
                let end_off = usize::try_from(end).unwrap_or(range.len());
                Self {
                    size: new_len,
                    type_,
                    file: None,
                    backing: BlobBacking::InMemory {
                        bytes: bytes.clone(),
                        range: range.start.saturating_add(start_off)
                            ..range.start.saturating_add(end_off),
                    },
                }
            }
            BlobBacking::Remote { handle, range } => {
                if new_len == 0 {
                    // Avoid pinning a remote lease for an empty slice.
                    return Self::new(Vec::new(), type_);
                }
                let new_start = range.start.saturating_add(start);
                Self {
                    size: new_len,
                    type_,
                    file: None,
                    backing: BlobBacking::Remote {
                        handle: handle.clone(),
                        range: new_start..new_start.saturating_add(new_len),
                    },
                }
            }
            BlobBacking::Broken => Self::broken(new_len, type_),
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// A new `Blob` of `data`.
    pub fn create_blob(&self, data: BlobData) -> Gc<'gc, Blob> {
        self.gc.alloc_in(
            &sites::OTHER,
            BlobInit {
                data: External::new(data),
                wrapper: (),
            },
        )
    }

    pub fn blob_data(&self, blob: Gc<'gc, Blob>) -> &'gc BlobData {
        blob.into_ref().data.get()
    }

    pub(crate) fn blob_wrapper_edge(&self, blob: Gc<'gc, Blob>) -> &'gc JsEdge {
        &blob.into_ref().wrapper
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MockTransport {
        events: Mutex<Vec<String>>,
        next_id: Mutex<u64>,
    }

    impl RemoteBlobTransport for MockTransport {
        fn register_composite(&self, parts: Vec<RemoteBlobPart>) -> Option<RemoteBlobId> {
            let mut next = self.next_id.lock().unwrap();
            *next += 1;
            let id = RemoteBlobId::Client(*next);
            self.events
                .lock()
                .unwrap()
                .push(format!("register:{id:?}:{parts:?}"));
            Some(id)
        }

        fn drop_blob(&self, id: RemoteBlobId) {
            self.events.lock().unwrap().push(format!("drop:{id:?}"));
        }
    }

    /// A slice's range is within its blob's, which a slice of it is
    /// within in turn.
    #[test]
    fn slices_share_their_bytes() {
        let data = BlobData::new(b"abcdef".to_vec(), String::new());
        let slice = data.slice(1, 5, "x".into());
        assert_eq!(slice.bytes(), b"bcde");
        let (BlobBacking::InMemory { bytes: a, .. }, BlobBacking::InMemory { bytes: b, .. }) =
            (data.backing(), slice.backing())
        else {
            panic!("expected in-memory backings");
        };
        assert!(Arc::ptr_eq(a, b));
        assert_eq!(slice.slice(2, 10, String::new()).bytes(), b"de");
        assert_eq!(slice.slice(3, 1, String::new()).bytes(), b"");
    }

    #[test]
    fn remote_slice_is_local_zero_ipc_and_empty_releases_handle() {
        let transport = Arc::new(MockTransport::default());
        let handle = RemoteBlob::new(RemoteBlobId::Host(7), transport.clone());
        let blob = BlobData::from_remote(handle, 100, "application/octet-stream".into()).with_file(
            FileInfo {
                name: "big.bin".into(),
                last_modified: 42,
            },
        );
        let sub = blob.slice(10, 60, "text/plain".into());
        assert_eq!(sub.size(), 50);
        assert!(sub.file().is_none());
        assert!(sub.as_in_memory_bytes().is_none());
        let sub2 = sub.slice(5, 200, String::new());
        assert_eq!(sub2.size(), 45);
        match (blob.backing(), sub2.backing()) {
            (BlobBacking::Remote { handle: h1, .. }, BlobBacking::Remote { handle: h2, range }) => {
                assert!(RemoteBlob::ptr_eq(h1, h2));
                assert_eq!(*range, 15..60);
            }
            _ => panic!("expected remote backing"),
        }
        // Empty slice drops its reference to the remote handle immediately.
        let empty = sub2.slice(20, 10, String::new());
        assert_eq!(empty.size(), 0);
        assert_eq!(empty.as_in_memory_bytes(), Some(&[][..]));
        assert!(transport.events.lock().unwrap().is_empty());

        drop(blob);
        drop(sub);
        assert!(transport.events.lock().unwrap().is_empty());
        drop(sub2);
        assert_eq!(*transport.events.lock().unwrap(), vec!["drop:Host(7)"]);
    }

    #[test]
    fn remote_compose_coalesces_inline_and_marks_over_limit_broken_without_ipc() {
        let transport = Arc::new(MockTransport::default());
        let remote = BlobData::from_remote(
            RemoteBlob::new(RemoteBlobId::Host(3), transport.clone()),
            20,
            String::new(),
        );
        let sub = remote.slice(4, 10, String::new());
        let local = BlobData::new(b"cd".to_vec(), String::new());

        let composed = BlobData::compose(
            &[
                BlobComposePart::Bytes(b"ab"),
                BlobComposePart::Blob(&local),
                BlobComposePart::Blob(&sub),
                BlobComposePart::Bytes(b"!"),
            ],
            "text/plain".into(),
            10,
            100,
        );
        assert_eq!(composed.size(), 11);
        assert!(matches!(
            composed.backing(),
            BlobBacking::Remote { handle, range } if handle.id() == RemoteBlobId::Client(1) && *range == (0..11)
        ));
        assert_eq!(
            transport.events.lock().unwrap().as_slice(),
            &[format!(
                "register:Client(1):{:?}",
                vec![
                    RemoteBlobPart::Data(b"abcd".to_vec()),
                    RemoteBlobPart::Blob {
                        id: RemoteBlobId::Host(3),
                        offset: 4,
                        len: 6,
                    },
                    RemoteBlobPart::Data(b"!".to_vec()),
                ]
            )]
        );

        // Inline upload exceeding `max_inline_bytes` stays locally broken with zero extra IPC.
        let over_inline = BlobData::compose(
            &[
                BlobComposePart::Bytes(b"12345"),
                BlobComposePart::Blob(&sub),
            ],
            String::new(),
            4,
            100,
        );
        assert_eq!(over_inline.size(), 11);
        assert!(matches!(over_inline.backing(), BlobBacking::Broken));
        assert!(matches!(
            over_inline.slice(0, 0, String::new()).backing(),
            BlobBacking::Broken
        ));
        assert_eq!(transport.events.lock().unwrap().len(), 1);

        // Exceeding `max_byte_length` or referencing a broken part stays broken with zero extra IPC.
        let over_len = BlobData::compose(
            &[BlobComposePart::Blob(&remote), BlobComposePart::Blob(&sub)],
            String::new(),
            10,
            25,
        );
        assert!(matches!(over_len.backing(), BlobBacking::Broken));
        let from_broken = BlobData::compose(
            &[
                BlobComposePart::Blob(&over_len),
                BlobComposePart::Blob(&sub),
            ],
            String::new(),
            10,
            100,
        );
        assert!(matches!(from_broken.backing(), BlobBacking::Broken));
        assert_eq!(transport.events.lock().unwrap().len(), 1);

        // Mismatched transports produce a broken blob without issuing IPC.
        let other_transport = Arc::new(MockTransport::default());
        let other_remote = BlobData::from_remote(
            RemoteBlob::new(RemoteBlobId::Host(9), other_transport),
            5,
            String::new(),
        );
        let mixed = BlobData::compose(
            &[
                BlobComposePart::Blob(&sub),
                BlobComposePart::Blob(&other_remote),
            ],
            String::new(),
            10,
            100,
        );
        assert!(matches!(mixed.backing(), BlobBacking::Broken));
        assert_eq!(transport.events.lock().unwrap().len(), 1);
    }

    #[test]
    fn compose_enforces_max_items_and_handles_failed_register_composite() {
        struct FailingTransport;
        impl RemoteBlobTransport for FailingTransport {
            fn register_composite(&self, _parts: Vec<RemoteBlobPart>) -> Option<RemoteBlobId> {
                None
            }
            fn drop_blob(&self, _id: RemoteBlobId) {}
        }

        let transport = Arc::new(MockTransport::default());
        let remote = BlobData::from_remote(
            RemoteBlob::new(RemoteBlobId::Host(1), transport.clone()),
            1,
            String::new(),
        );
        let too_many: Vec<_> = (0..=MAX_REMOTE_BLOB_ITEMS)
            .map(|_| BlobComposePart::Blob(&remote))
            .collect();
        let over_items = BlobData::compose(
            &too_many,
            "application/octet-stream".into(),
            MAX_REMOTE_INLINE_UPLOAD_BYTES,
            MAX_REMOTE_BLOB_BYTE_LENGTH,
        );
        assert!(matches!(over_items.backing(), BlobBacking::Broken));
        assert_eq!(over_items.size(), (MAX_REMOTE_BLOB_ITEMS as u64) + 1);
        assert!(
            transport.events.lock().unwrap().is_empty(),
            "over-item compose must not invoke register_composite"
        );

        let failing: Arc<dyn RemoteBlobTransport> = Arc::new(FailingTransport);
        let failing_remote = BlobData::from_remote(
            RemoteBlob::new(RemoteBlobId::Host(2), failing),
            4,
            String::new(),
        );
        let failed = BlobData::compose(
            &[
                BlobComposePart::Bytes(b"hi"),
                BlobComposePart::Blob(&failing_remote),
            ],
            "text/plain".into(),
            MAX_REMOTE_INLINE_UPLOAD_BYTES,
            MAX_REMOTE_BLOB_BYTE_LENGTH,
        );
        assert!(matches!(failed.backing(), BlobBacking::Broken));
        assert_eq!(failed.size(), 6);
    }
}
