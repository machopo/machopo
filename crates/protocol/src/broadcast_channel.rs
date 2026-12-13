//! `BroadcastChannel` IPC messages exchanged over the per-renderer control
//! channel (Chromium's `third_party/blink/public/mojom/broadcastchannel/`).
//!
//! All `BroadcastChannel` instances in a renderer multiplex over the existing
//! per-renderer control channel using per-renderer `u64` `channel_id`s rather
//! than opening per-instance OS pipes. Multiplexing onto the single FIFO
//! control channel preserves strict ordering across `Register`, `PostMessage`,
//! and `Unregister` without cross-pipe races, while `BigBuffer` automatically
//! promotes large cross-process payloads to shared memory.

use serde::{Deserialize, Serialize};

use crate::blob::{MAX_INLINE_BLOB_UPLOAD_BYTES, SerializedBlob, serialized_blobs_valid};
use crate::renderer::{MAX_TRANSFERRED_IMAGE_BITMAP_BYTES, MAX_TRANSFERRED_IMAGE_BITMAP_SIDE};
use crate::{BigBuffer, MaxWireLen, WorkerToken};

/// Maximum concurrently registered `BroadcastChannel` instances accepted for a
/// single renderer process.
pub const MAX_CHANNELS_PER_RENDERER: usize = 4_096;

/// Maximum UTF-8 byte length of a `BroadcastChannel` name accepted across IPC.
pub const MAX_CHANNEL_NAME_BYTES: usize = 64 * 1024;

/// Maximum serialized V8 payload byte length (64 MiB) accepted for a single
/// cross-process `BroadcastChannel` message, aligned with `REGION_LIMIT` and
/// `MAX_IPC_PAYLOAD_BYTES`.
pub const MAX_BROADCAST_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// One serialized (cloned) `ImageBitmap` carried across processes by a
/// `BroadcastChannel` message (always origin-clean: tainted bitmaps fail
/// `StructuredSerialize` with `DataCloneError`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ClonedImageBitmap {
    pub width: u32,
    pub height: u32,
    pub premultiplied: bool,
    #[wire_len(legacy_unbounded)]
    pub pixels: BigBuffer,
}

/// A `BroadcastChannel` payload as it crosses renderer processes (Blink's
/// `BlinkCloneableMessage` for `BroadcastChannel`).
///
/// Unlike `TransferableMessage`, `BroadcastChannel.postMessage()` takes no
/// transfer list: `Blob`/`File` and `ImageBitmap` are cloned, while
/// `SharedArrayBuffer` and `WebAssembly.Module` stay in-process via the
/// sender renderer's local attachment table and set
/// `locked_to_agent_cluster = true` so other processes dispatch `messageerror`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BroadcastWireMessage {
    /// Serialized V8 payload bytes (`<= MAX_BROADCAST_MESSAGE_BYTES`). Empty
    /// when `locked_to_agent_cluster` is `true` because no other process can
    /// deserialize it.
    #[wire_len(legacy_unbounded)]
    pub data: BigBuffer,
    /// Serialized `Blob` / `File` side-table entries matching the blob indices
    /// written into `data`.
    #[wire_len(legacy_unbounded)]
    pub blobs: Vec<SerializedBlob>,
    /// Cloned `ImageBitmap` side-table entries matching the bitmap indices
    /// written into `data`.
    #[wire_len(legacy_unbounded)]
    pub image_bitmaps: Vec<ClonedImageBitmap>,
    /// Whether any recipient outside the sender's agent cluster (in particular
    /// every other renderer process) must fail deserialization with
    /// `messageerror`. Also set when a normal page's payload exceeds
    /// cross-process byte limits so other processes receive `messageerror`
    /// without violating wire caps.
    pub locked_to_agent_cluster: bool,
}

impl BroadcastWireMessage {
    /// Validates wire invariants on untrusted renderer input:
    /// - `data.len() <= MAX_BROADCAST_MESSAGE_BYTES`;
    /// - every `ClonedImageBitmap` has non-zero dimensions within
    ///   [`MAX_TRANSFERRED_IMAGE_BITMAP_SIDE`], `pixels.len() == width * height * 4`,
    ///   and combined pixel bytes within [`MAX_TRANSFERRED_IMAGE_BITMAP_BYTES`];
    /// - `blobs` satisfy [`serialized_blobs_valid`] within
    ///   [`MAX_INLINE_BLOB_UPLOAD_BYTES`];
    /// - when `locked_to_agent_cluster` is `true`, cross-process payload
    ///   attachments (`data`, `blobs`, `image_bitmaps`) must be empty.
    pub fn check(&self) -> bool {
        if self.data.len() > MAX_BROADCAST_MESSAGE_BYTES {
            return false;
        }
        if self.locked_to_agent_cluster
            && (!self.data.is_empty() || !self.blobs.is_empty() || !self.image_bitmaps.is_empty())
        {
            return false;
        }
        let mut total_bitmap_bytes: u64 = 0;
        for bitmap in &self.image_bitmaps {
            if bitmap.width == 0
                || bitmap.height == 0
                || bitmap.width > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
                || bitmap.height > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
            {
                return false;
            }
            let Some(expected) = u64::from(bitmap.width)
                .checked_mul(u64::from(bitmap.height))
                .and_then(|pixels| pixels.checked_mul(4))
            else {
                return false;
            };
            let Ok(len) = u64::try_from(bitmap.pixels.len()) else {
                return false;
            };
            if len != expected {
                return false;
            }
            let Some(sum) = total_bitmap_bytes.checked_add(expected) else {
                return false;
            };
            if sum > MAX_TRANSFERRED_IMAGE_BITMAP_BYTES {
                return false;
            }
            total_bitmap_bytes = sum;
        }
        serialized_blobs_valid(&self.blobs, MAX_INLINE_BLOB_UPLOAD_BYTES)
    }
}

/// Renderer-to-browser `BroadcastChannel` command authorized on the IO thread
/// against the renderer's trusted `(loader, worker)` binding.
///
/// The sender's `origin` and `StorageKey` are never trusted from the renderer:
/// the browser derives both authoritatively from `(loader, worker)` (or a
/// browser-minted unique opaque `StorageKey` for an opaque initial
/// `about:blank` document carrying `opaque_scope`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum BroadcastChannelHostRequest {
    /// Registers an active `BroadcastChannel` instance with the partition's
    /// `BroadcastChannelService`.
    /// @boundary size=legacy-unbounded; retain=bc-registry; auth=loader-origin
    Register {
        channel_id: u64,
        loader: u64,
        worker: Option<WorkerToken>,
        /// Non-`None` only when an opaque document has no committed loader of
        /// its own (e.g. a sandboxed initial `about:blank` iframe borrowing
        /// its parent's tuple loader). Must be `None` when `worker.is_some()`.
        /// Non-zero when present (`0` is invalid).
        opaque_scope: Option<u64>,
        #[wire_len(legacy_unbounded)]
        name: String,
    },
    /// Broadcasts `message` from `channel_id` to all other channels registered
    /// under the same `(StorageKey, name)` in creation order.
    /// @boundary size=legacy-unbounded; retain=none; auth=renderer-scope
    PostMessage {
        channel_id: u64,
        /// Renderer-local attachment token echoed back to same-renderer
        /// recipients and released by
        /// [`BroadcastChannelEvent::ReleaseLocalAttachment`] on the same FIFO
        /// control channel. Must be non-zero when present.
        local_token: Option<u64>,
        #[wire_len(legacy_unbounded)]
        message: BroadcastWireMessage,
    },
    /// Removes `channel_id` from the service (explicit `close()`, GC
    /// finalizer, document discard, or worker close).
    Unregister { channel_id: u64 },
}

impl BroadcastChannelHostRequest {
    /// Validates static wire invariants before touching browser state.
    pub fn check(&self) -> bool {
        match self {
            Self::Register {
                channel_id,
                worker,
                opaque_scope,
                name,
                ..
            } => {
                *channel_id != 0
                    && name.len() <= MAX_CHANNEL_NAME_BYTES
                    && match (worker, opaque_scope) {
                        (Some(_), Some(_)) => false,
                        (_, Some(scope)) => *scope != 0,
                        (_, None) => true,
                    }
            }
            Self::PostMessage {
                channel_id,
                local_token,
                message,
            } => *channel_id != 0 && *local_token != Some(0) && message.check(),
            Self::Unregister { channel_id } => *channel_id != 0,
        }
    }
}

/// Browser-to-renderer `BroadcastChannel` delivery or local-attachment release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum BroadcastChannelEvent {
    /// Delivers a broadcast message to `target_channel_id`.
    ///
    /// For same-renderer deliveries, `local_token` is `Some` and `message` is
    /// `None`; the renderer resolves the shared attachment synchronously on
    /// its control-channel receiver before forwarding to main or worker
    /// threads. For cross-process deliveries, `local_token` is `None` and
    /// `message` is `Some`.
    /// @boundary size=legacy-unbounded; retain=none; auth=browser->renderer
    Deliver {
        target_channel_id: u64,
        /// Authoritative ASCII serialization of the sender's origin (`"null"`
        /// for opaque origins), supplied by the browser.
        #[wire_len(legacy_unbounded)]
        origin: String,
        local_token: Option<u64>,
        #[wire_len(legacy_unbounded)]
        message: Option<BroadcastWireMessage>,
    },
    /// Releases `local_token` from the sender renderer's local attachment
    /// table after every same-renderer [`Self::Deliver`] for that broadcast
    /// has already been queued ahead of this message on the control channel.
    ReleaseLocalAttachment { local_token: u64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::{BlobDataWire, WireBlobId};

    fn valid_wire_message() -> BroadcastWireMessage {
        BroadcastWireMessage {
            data: BigBuffer::copy_from_slice(b"hello"),
            blobs: Vec::new(),
            image_bitmaps: Vec::new(),
            locked_to_agent_cluster: false,
        }
    }

    #[test]
    fn validates_broadcast_channel_requests_and_wire_limits() {
        let ok_register = BroadcastChannelHostRequest::Register {
            channel_id: 1,
            loader: 7,
            worker: None,
            opaque_scope: None,
            name: "auth".to_owned(),
        };
        assert!(ok_register.check());

        let zero_channel = BroadcastChannelHostRequest::Register {
            channel_id: 0,
            loader: 7,
            worker: None,
            opaque_scope: None,
            name: "auth".to_owned(),
        };
        assert!(!zero_channel.check());

        let oversized_name = BroadcastChannelHostRequest::Register {
            channel_id: 1,
            loader: 7,
            worker: None,
            opaque_scope: None,
            name: "a".repeat(MAX_CHANNEL_NAME_BYTES + 1),
        };
        assert!(!oversized_name.check());

        let worker_with_opaque_scope = BroadcastChannelHostRequest::Register {
            channel_id: 1,
            loader: 0,
            worker: Some(WorkerToken::Dedicated(crate::DedicatedWorkerToken([1; 16]))),
            opaque_scope: Some(2),
            name: "x".to_owned(),
        };
        assert!(!worker_with_opaque_scope.check());

        let zero_opaque_scope = BroadcastChannelHostRequest::Register {
            channel_id: 1,
            loader: 7,
            worker: None,
            opaque_scope: Some(0),
            name: "x".to_owned(),
        };
        assert!(!zero_opaque_scope.check());

        let ok_opaque_scope = BroadcastChannelHostRequest::Register {
            channel_id: 1,
            loader: 7,
            worker: None,
            opaque_scope: Some(42),
            name: "x".to_owned(),
        };
        assert!(ok_opaque_scope.check());

        let zero_local_token = BroadcastChannelHostRequest::PostMessage {
            channel_id: 1,
            local_token: Some(0),
            message: valid_wire_message(),
        };
        assert!(!zero_local_token.check());

        let locked_with_data = BroadcastChannelHostRequest::PostMessage {
            channel_id: 1,
            local_token: Some(1),
            message: BroadcastWireMessage {
                data: BigBuffer::copy_from_slice(b"non-empty"),
                blobs: Vec::new(),
                image_bitmaps: Vec::new(),
                locked_to_agent_cluster: true,
            },
        };
        assert!(!locked_with_data.check());

        let locked_clean = BroadcastChannelHostRequest::PostMessage {
            channel_id: 1,
            local_token: Some(1),
            message: BroadcastWireMessage {
                data: BigBuffer::new(),
                blobs: Vec::new(),
                image_bitmaps: Vec::new(),
                locked_to_agent_cluster: true,
            },
        };
        assert!(locked_clean.check());

        let bad_bitmap_len = BroadcastWireMessage {
            data: BigBuffer::new(),
            blobs: Vec::new(),
            image_bitmaps: vec![ClonedImageBitmap {
                width: 2,
                height: 2,
                premultiplied: true,
                pixels: BigBuffer::copy_from_slice(&[0u8; 12]),
            }],
            locked_to_agent_cluster: false,
        };
        assert!(!bad_bitmap_len.check());

        let ok_bitmap = BroadcastWireMessage {
            data: BigBuffer::new(),
            blobs: Vec::new(),
            image_bitmaps: vec![ClonedImageBitmap {
                width: 2,
                height: 2,
                premultiplied: true,
                pixels: BigBuffer::copy_from_slice(&[0u8; 16]),
            }],
            locked_to_agent_cluster: false,
        };
        assert!(ok_bitmap.check());

        let oversized_data = BroadcastWireMessage {
            data: BigBuffer::from(vec![0u8; MAX_BROADCAST_MESSAGE_BYTES + 1]),
            blobs: Vec::new(),
            image_bitmaps: Vec::new(),
            locked_to_agent_cluster: false,
        };
        assert!(!oversized_data.check());

        // Two 4096x2049 RGBA8 bitmaps exceed the 64 MiB combined cap while
        // each individual bitmap stays within side and byte limits.
        let half_plus = ClonedImageBitmap {
            width: 4096,
            height: 2049,
            premultiplied: true,
            pixels: BigBuffer::from(vec![0u8; 4096 * 2049 * 4]),
        };
        let oversized_bitmaps = BroadcastWireMessage {
            data: BigBuffer::new(),
            blobs: Vec::new(),
            image_bitmaps: vec![half_plus.clone(), half_plus],
            locked_to_agent_cluster: false,
        };
        assert!(!oversized_bitmaps.check());

        let bad_blob = BroadcastWireMessage {
            data: BigBuffer::new(),
            blobs: vec![SerializedBlob {
                size: 4,
                content_type: String::new(),
                file: None,
                data: BlobDataWire::Blob {
                    id: WireBlobId::Client(0),
                    offset: 0,
                    len: 4,
                },
            }],
            image_bitmaps: Vec::new(),
            locked_to_agent_cluster: false,
        };
        assert!(!bad_blob.check());

        assert!(!BroadcastChannelHostRequest::Unregister { channel_id: 0 }.check());
        assert!(BroadcastChannelHostRequest::Unregister { channel_id: 9 }.check());
    }
}
