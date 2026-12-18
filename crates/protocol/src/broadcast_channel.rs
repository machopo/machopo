//! `BroadcastChannel` IPC messages exchanged over the per-renderer control
//! channel (Chromium's `third_party/blink/public/mojom/broadcastchannel/`).
//!
//! All `BroadcastChannel` instances in a renderer multiplex over the existing
//! per-renderer control channel using per-renderer `u64` `channel_id`s rather
//! than opening per-instance OS pipes. Multiplexing onto the single FIFO
//! control channel preserves strict ordering across `Register`, `PostMessage`,
//! and `Unregister` without cross-pipe races. A message's contents cross as
//! a `postMessage`'s do ([`CloneableMessage`]): in shared memory, or pulled
//! from its sender when none is free.

use serde::{Deserialize, Serialize};

use crate::renderer::CloneableMessage;
use crate::{BoundedString, BoundedUrl, BoundedVec, MaxWireLen, WorkerToken};

/// Maximum concurrently registered `BroadcastChannel` instances accepted for a
/// single renderer process.
pub const MAX_CHANNELS_PER_RENDERER: usize = 4_096;

/// Maximum UTF-8 byte length of a `BroadcastChannel` name accepted across IPC.
pub const MAX_CHANNEL_NAME_BYTES: usize = 64 * 1024;

/// A `BroadcastChannel`'s name as it crosses processes.
pub type ChannelName = BoundedString<MAX_CHANNEL_NAME_BYTES>;

/// One of a renderer's channels a broadcast is for, and the thread it is
/// on: the renderer's main thread, or one of its workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BroadcastTarget {
    pub worker: Option<WorkerToken>,
    pub channel_id: u64,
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
    /// @boundary size=bounded(65KiB); retain=bc-registry; auth=loader-origin
    Register {
        channel_id: u64,
        loader: u64,
        worker: Option<WorkerToken>,
        /// Non-`None` only when an opaque document has no committed loader of
        /// its own (e.g. a sandboxed initial `about:blank` iframe borrowing
        /// its parent's tuple loader). Must be `None` when `worker.is_some()`.
        /// Non-zero when present (`0` is invalid).
        opaque_scope: Option<u64>,
        name: ChannelName,
    },
    /// Broadcasts `message` from `channel_id` to all other channels registered
    /// under the same `(StorageKey, name)` in creation order. Only its sender's
    /// agent cluster may have what a message locked to it holds: it carries
    /// none of it.
    /// @boundary size=bounded(66MiB); retain=none; auth=renderer-scope
    PostMessage {
        channel_id: u64,
        /// Renderer-local attachment token echoed back to same-renderer
        /// recipients and released by
        /// [`BroadcastChannelEvent::ReleaseLocalAttachment`] on the same FIFO
        /// control channel. Must be non-zero when present.
        local_token: Option<u64>,
        message: CloneableMessage,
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
                ..
            } => {
                *channel_id != 0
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
            } => {
                *channel_id != 0
                    && *local_token != Some(0)
                    && message.check()
                    && (!message.locked_to_agent_cluster
                        || (message.data.is_empty()
                            && message.blobs.is_empty()
                            && message.image_bitmaps.is_empty()))
            }
            Self::Unregister { channel_id } => *channel_id != 0,
        }
    }
}

/// Browser-to-renderer `BroadcastChannel` delivery or local-attachment release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum BroadcastChannelEvent {
    /// Delivers a broadcast message to `targets`, the renderer's channels
    /// it is for, in the order they were created: one message a renderer,
    /// which it gives each of them (WebKit's `postMessageLocally`).
    ///
    /// From the renderer's own channels, `local_token` is `Some` and
    /// `message` is `None`: the renderer resolves the shared attachment
    /// synchronously on its control-channel receiver before forwarding to
    /// main or worker threads. From another renderer's, `local_token` is
    /// `None` and `message` is `Some`.
    /// @boundary size=bounded(69MiB); retain=none; auth=browser->renderer
    Deliver {
        targets: BoundedVec<BroadcastTarget, MAX_CHANNELS_PER_RENDERER>,
        /// Authoritative ASCII serialization of the sender's origin (`"null"`
        /// for opaque origins), supplied by the browser.
        origin: BoundedUrl,
        local_token: Option<u64>,
        message: Option<CloneableMessage>,
    },
    /// Releases `local_token` from the sender renderer's local attachment
    /// table after every same-renderer [`Self::Deliver`] for that broadcast
    /// has already been queued ahead of this message on the control channel.
    ReleaseLocalAttachment { local_token: u64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RelayBuffer;
    use crate::blob::{BlobDataWire, SerializedBlob, WireBlobId};
    use crate::renderer::TransferredImageBitmap;

    fn register(channel_id: u64, worker: Option<WorkerToken>, opaque_scope: Option<u64>) -> bool {
        BroadcastChannelHostRequest::Register {
            channel_id,
            loader: 7,
            worker,
            opaque_scope,
            name: ChannelName::try_new("auth").unwrap(),
        }
        .check()
    }

    fn post(message: CloneableMessage) -> bool {
        BroadcastChannelHostRequest::PostMessage {
            channel_id: 1,
            local_token: Some(1),
            message,
        }
        .check()
    }

    #[test]
    fn validates_broadcast_channel_requests_and_wire_limits() {
        let worker = Some(WorkerToken::Dedicated(crate::DedicatedWorkerToken([1; 16])));
        assert!(register(1, None, None));
        assert!(!register(0, None, None));
        assert!(!register(1, worker, Some(2)));
        assert!(!register(1, None, Some(0)));
        assert!(register(1, None, Some(42)));
        assert!(ChannelName::try_new("a".repeat(MAX_CHANNEL_NAME_BYTES + 1)).is_err());

        let hello = CloneableMessage {
            data: RelayBuffer::copy_from_slice(b"hello"),
            ..Default::default()
        };
        assert!(post(hello.clone()));
        let zero_local_token = BroadcastChannelHostRequest::PostMessage {
            channel_id: 1,
            local_token: Some(0),
            message: hello.clone(),
        };
        assert!(!zero_local_token.check());

        // Locked to its sender's agent cluster: nothing of it crosses.
        let locked = |message: CloneableMessage| CloneableMessage {
            locked_to_agent_cluster: true,
            ..message
        };
        assert!(post(locked(CloneableMessage::default())));
        assert!(!post(locked(hello)));
        let bitmap = |len| TransferredImageBitmap {
            width: 2,
            height: 2,
            premultiplied: true,
            data: RelayBuffer::copy_from_slice(&vec![0; len]),
        };
        let with_bitmap = |len| CloneableMessage {
            image_bitmaps: vec![bitmap(len)],
            ..Default::default()
        };
        assert!(post(with_bitmap(16)));
        assert!(!post(with_bitmap(12)));
        assert!(!post(locked(with_bitmap(16))));
        let blob = SerializedBlob {
            size: 4,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Blob {
                id: WireBlobId::Client(0),
                offset: 0,
                len: 4,
            },
        };
        let with_blob = CloneableMessage {
            blobs: vec![blob],
            ..Default::default()
        };
        assert!(!post(with_blob));

        // A message's limits: what it holds in itself, its objects.
        let held = |len: usize| CloneableMessage {
            data: RelayBuffer::from(vec![0; len]),
            ..Default::default()
        };
        assert!(post(held(crate::renderer::MAX_MESSAGE_INLINE_BYTES)));
        assert!(!post(held(crate::renderer::MAX_MESSAGE_INLINE_BYTES + 1)));

        assert!(!BroadcastChannelHostRequest::Unregister { channel_id: 0 }.check());
        assert!(BroadcastChannelHostRequest::Unregister { channel_id: 9 }.check());
    }
}
