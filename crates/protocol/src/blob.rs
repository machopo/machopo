//! Shared cross-process Blob registry data types and limits (Chromium's
//! `third_party/blink/public/mojom/blob/`).
//!
//! Internal browser entries carry monotonic `BlobId`s inside `blob_storage`;
//! over IPC each renderer references blobs solely through [`WireBlobId`],
//! separating browser-exported grants ([`WireBlobId::Host`]) from
//! renderer-minted fire-and-forget composite registrations
//! ([`WireBlobId::Client`]). Zero is reserved as invalid in both variants.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{BigBuffer, MaxWireLen, WorkerToken};

/// Maximum number of flattened items allowed in a single registered blob
/// (guards against exponential `new Blob([b, b])` expansion).
pub const MAX_BLOB_ITEMS: usize = 4_096;

/// Maximum logical byte length of a single registered blob (`2^53 - 1`,
/// matching JavaScript's `Number.MAX_SAFE_INTEGER`).
pub const MAX_BLOB_BYTE_LENGTH: u64 = (1_u64 << 53) - 1;

/// Maximum combined inline `Bytes` payload allowed inside a single
/// renderer-initiated blob registration request (64 MiB).
pub const MAX_INLINE_BLOB_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Default per-`StoragePartition` budget for in-memory blob items (1 GiB):
/// four renderers' worth of [`RENDERER_BLOB_MEMORY_BUDGET_BYTES`], so no
/// one renderer uses it all.
pub const DEFAULT_PARTITION_MEMORY_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;

/// What the in-memory blob items one renderer made may come to (256 MiB),
/// so one renderer can't use up its partition's: a blob it made stays on
/// it, wherever it went, until no one has it.
pub const RENDERER_BLOB_MEMORY_BUDGET_BYTES: u64 = 256 * 1024 * 1024;

/// Default maximum number of concurrent streaming blob reads per renderer.
pub const MAX_CONCURRENT_READS_PER_RENDERER: usize = 64;

/// Default capacity of each `ipc::data_pipe` carrying a streaming blob read
/// (512 KiB).
pub const BLOB_PIPE_CAPACITY_BYTES: usize = 512 * 1024;

/// Default chunk size emitted when streaming blob items over `ipc::data_pipe`
/// (64 KiB).
pub const BLOB_READ_CHUNK_BYTES: usize = 64 * 1024;

/// Per-renderer capability identifier referencing an immutable blob entry in
/// the browser's `BlobStorageContext`.
///
/// Separating `Host` and `Client` grants prevents renderer-allocated
/// fire-and-forget registration IDs from colliding with browser-exported IDs
/// and stops a renderer from dropping one namespace's grant through the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum WireBlobId {
    /// Grant exported by the browser to this renderer.
    Host(u64),
    /// Alias minted by this renderer for an asynchronous `RegisterBlob`.
    Client(u64),
}

impl WireBlobId {
    /// Returns `true` when the underlying numeric identifier is non-zero
    /// (`0` is reserved as invalid in both namespaces).
    pub const fn is_valid(self) -> bool {
        match self {
            Self::Host(id) | Self::Client(id) => id != 0,
        }
    }
}

/// One element supplied by a renderer when composing a new blob asynchronously.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum BlobPartWire {
    /// Fresh inline bytes uploaded with the registration message.
    Data(#[wire_len(legacy_unbounded)] BigBuffer),
    /// Slice of an existing blob already granted to the calling renderer.
    Blob {
        id: WireBlobId,
        offset: u64,
        len: u64,
    },
}

/// Sums the inline byte lengths across `parts`, returning `None` if the sum
/// overflows `usize` or exceeds `limit`.
pub fn inline_bytes_total(parts: &[BlobPartWire], limit: usize) -> Option<usize> {
    let mut total: usize = 0;
    for part in parts {
        if let BlobPartWire::Data(bytes) = part {
            total = total.checked_add(bytes.len())?;
            if total > limit {
                return None;
            }
        }
    }
    Some(total)
}

/// Operational (non-protocol-violation) error recorded on a broken blob entry
/// or returned when starting a streaming read (analogous to Chromium's
/// `BlobStatus` failure states).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum BlobError {
    /// Requested `offset..offset + len` falls outside the blob's logical size.
    OutOfRange,
    /// In-memory blob byte budget for the `StoragePartition` was exceeded.
    OutOfMemory,
    /// Flattening composite blob parts exceeded the item-count limit.
    TooManyItems,
    /// Logical byte length exceeded [`MAX_BLOB_BYTE_LENGTH`].
    SizeOverflow,
    /// Backing data could not be read or ended shorter than expected.
    NotReadable,
    /// Calling renderer reached its concurrent streaming read limit.
    TooManyConcurrentReads,
    /// `BlobStorageContext` is closing and no longer serves reads.
    ShuttingDown,
}

impl fmt::Display for BlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange => f.write_str("blob read range is out of bounds"),
            Self::OutOfMemory => f.write_str("blob memory budget exceeded"),
            Self::TooManyItems => f.write_str("blob contains too many composite items"),
            Self::SizeOverflow => f.write_str("blob length exceeds maximum safe size"),
            Self::NotReadable => f.write_str("blob data could not be read"),
            Self::TooManyConcurrentReads => f.write_str("too many concurrent blob reads"),
            Self::ShuttingDown => f.write_str("blob storage is shutting down"),
        }
    }
}

impl std::error::Error for BlobError {}

/// Renderer-to-browser Blob registry message handled directly on the IO thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum BlobHostRequest {
    /// Fire-and-forget registration of a composite blob under the calling
    /// renderer's [`WireBlobId::Client`] namespace.
    /// @boundary size=legacy-unbounded; retain=blob-registry; auth=renderer-scope
    Register {
        client_id: u64,
        #[wire_len(legacy_unbounded)]
        parts: Vec<BlobPartWire>,
    },
    /// Starts streaming `offset..offset + len` of `id` over a fresh
    /// `ipc::data_pipe`. When `worker` is `Some`, the reply is posted straight
    /// to that worker thread bypassing the renderer main thread.
    /// @boundary size=fixed; reply=BlobClientEvent::ReadStarted; auth=renderer-scope
    Read {
        request_id: u64,
        worker: Option<WorkerToken>,
        id: WireBlobId,
        offset: u64,
        len: u64,
    },
    /// Releases one capability reference previously granted via export or
    /// `Register`.
    Drop { id: WireBlobId },
    /// Test-only request (accepted solely when the renderer runs with
    /// `web_tests` enabled) exporting a pre-registered browser fixture blob by
    /// name so cross-process integration tests exercise the real remote path
    /// without letting renderers specify filesystem paths.
    /// @boundary size=legacy-unbounded; reply=BlobClientEvent::TestBlobAcquired; auth=web-tests-only
    AcquireTestBlob {
        request_id: u64,
        worker: Option<WorkerToken>,
        #[wire_len(legacy_unbounded)]
        name: String,
    },
}

/// Wire representation of a `Blob`'s immutable byte backing when passed across
/// the process boundary (blob URL registration, structured-cloned messages,
/// history state, and IndexedDB records).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum BlobDataWire {
    /// Purely renderer-local bytes uploaded inline.
    Data(#[wire_len(legacy_unbounded)] BigBuffer),
    /// Slice of an existing browser-managed blob granted to the caller.
    Blob {
        id: WireBlobId,
        offset: u64,
        len: u64,
    },
    /// Blob marked broken locally or evicted over partition budget; reads fail
    /// as unreadable / network error.
    Broken,
}

/// The blob a `blob:` URL stands for, as `RegisterBlobUrl` names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum BlobUrlData {
    /// Bytes the renderer keeps, which the browser pulls once, as the URL
    /// is registered, into its blob storage (Chromium's blob registry pulls
    /// a renderer's blob as it is made): whatever their length, the
    /// message is small.
    Getter(ipc::getter::Getter),
    /// Slice of an existing browser-managed blob granted to the caller.
    Blob {
        id: WireBlobId,
        offset: u64,
        len: u64,
    },
    /// Blob marked broken locally: its loads fail as a network error.
    Broken,
}

/// `File`-specific metadata attached to a [`SerializedBlob`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireFileInfo {
    #[wire_len(legacy_unbounded)]
    pub name: String,
    pub last_modified: i64,
}

/// Out-of-band wire entry matching one blob index inside a V8 serialized value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct SerializedBlob {
    pub size: u64,
    #[wire_len(legacy_unbounded)]
    pub content_type: String,
    #[wire_len(legacy_unbounded)]
    pub file: Option<WireFileInfo>,
    #[wire_len(legacy_unbounded)]
    pub data: BlobDataWire,
}

impl SerializedBlob {
    /// Validates basic structural invariants without consulting capability state.
    pub fn check(&self) -> bool {
        if self.size > MAX_BLOB_BYTE_LENGTH {
            return false;
        }
        match &self.data {
            BlobDataWire::Data(bytes) => u64::try_from(bytes.len()) == Ok(self.size),
            BlobDataWire::Blob { id, offset, len } => {
                id.is_valid() && *len == self.size && offset.checked_add(*len).is_some()
            }
            BlobDataWire::Broken => true,
        }
    }
}

/// Sums the byte lengths of all inline [`BlobDataWire::Data`] entries in
/// `blobs`, returning `None` if `blobs.len()` exceeds [`MAX_BLOB_ITEMS`],
/// addition overflows, or the sum exceeds `limit`.
pub fn serialized_blobs_inline_bytes_total(
    blobs: &[SerializedBlob],
    limit: usize,
) -> Option<usize> {
    if blobs.len() > MAX_BLOB_ITEMS {
        return None;
    }
    let mut total: usize = 0;
    for blob in blobs {
        if let BlobDataWire::Data(bytes) = &blob.data {
            total = total.checked_add(bytes.len())?;
            if total > limit {
                return None;
            }
        }
    }
    Some(total)
}

/// Returns whether every entry in `blobs` passes [`SerializedBlob::check`] and
/// the count / inline byte sum stay within [`MAX_BLOB_ITEMS`] and `inline_limit`.
pub fn serialized_blobs_valid(blobs: &[SerializedBlob], inline_limit: usize) -> bool {
    serialized_blobs_inline_bytes_total(blobs, inline_limit).is_some()
        && blobs.iter().all(SerializedBlob::check)
}

/// Browser-to-renderer reply emitted in response to [`BlobHostRequest`].
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum BlobClientEvent {
    /// Outcome of initiating a streaming read. On `Ok(expected_len)`, `pipe`
    /// carries the stream consumer; the read succeeds iff strictly
    /// `expected_len` bytes arrive before `Read::Done`.
    /// @boundary size=pipe; reply=for BlobHostRequest::Read; auth=browser->renderer
    ReadStarted {
        request_id: u64,
        result: Result<u64, BlobError>,
        pipe: Option<ipc::data_pipe::Consumer>,
    },
    /// Outcome of [`BlobHostRequest::AcquireTestBlob`]: `Some((id, size, mime))`
    /// when a matching fixture exists in the partition, or `None` otherwise.
    /// @boundary size=legacy-unbounded; reply=for BlobHostRequest::AcquireTestBlob; auth=browser->renderer
    TestBlobAcquired {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        result: Option<(WireBlobId, u64, String)>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_blob_id_rejects_zero() {
        assert!(!WireBlobId::Host(0).is_valid());
        assert!(!WireBlobId::Client(0).is_valid());
        assert!(WireBlobId::Host(1).is_valid());
        assert!(WireBlobId::Client(1).is_valid());
        assert_ne!(WireBlobId::Host(1), WireBlobId::Client(1));
    }

    #[test]
    fn inline_bytes_total_ignores_blob_refs_and_enforces_limit() {
        let parts = vec![
            BlobPartWire::Data(BigBuffer::from(vec![1_u8; 4])),
            BlobPartWire::Blob {
                id: WireBlobId::Host(7),
                offset: 0,
                len: 1024,
            },
            BlobPartWire::Data(BigBuffer::from(vec![2_u8; 6])),
        ];
        assert_eq!(inline_bytes_total(&parts, 10), Some(10));
        assert_eq!(inline_bytes_total(&parts, 9), None);
    }

    #[test]
    fn serialized_blobs_valid_checks_lengths_ids_and_inline_cap() {
        let valid = vec![
            SerializedBlob {
                size: 4,
                content_type: "text/plain".to_owned(),
                file: Some(WireFileInfo {
                    name: "a.txt".to_owned(),
                    last_modified: 42,
                }),
                data: BlobDataWire::Data(BigBuffer::from(vec![1_u8; 4])),
            },
            SerializedBlob {
                size: 100,
                content_type: String::new(),
                file: None,
                data: BlobDataWire::Blob {
                    id: WireBlobId::Host(2),
                    offset: 10,
                    len: 100,
                },
            },
            SerializedBlob {
                size: 50,
                content_type: String::new(),
                file: None,
                data: BlobDataWire::Broken,
            },
        ];
        assert!(serialized_blobs_valid(&valid, 4));
        assert!(!serialized_blobs_valid(&valid, 3));

        let bad_len = vec![SerializedBlob {
            size: 5,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Data(BigBuffer::from(vec![1_u8; 4])),
        }];
        assert!(!serialized_blobs_valid(&bad_len, 10));

        let empty_entry = SerializedBlob {
            size: 0,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Data(BigBuffer::default()),
        };
        assert!(serialized_blobs_valid(
            &vec![empty_entry.clone(); MAX_BLOB_ITEMS],
            0
        ));
        assert!(!serialized_blobs_valid(
            &vec![empty_entry; MAX_BLOB_ITEMS + 1],
            0
        ));

        let bad_id = vec![SerializedBlob {
            size: 4,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Blob {
                id: WireBlobId::Host(0),
                offset: 0,
                len: 4,
            },
        }];
        assert!(!serialized_blobs_valid(&bad_id, 10));
    }
}
