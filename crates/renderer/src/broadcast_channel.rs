//! Renderer-side `BroadcastChannel` transport, shared process-local
//! attachment table, and wire codec (Blink's `BroadcastChannel` Mojo glue).
//!
//! All `BroadcastChannel` instances in a renderer process share:
//! - one per-renderer `channel_id` counter on [`RendererBlobTransport`];
//! - one process-wide [`LocalBroadcastAttachments`] table storing the
//!   `Arc<dom::BroadcastMessageData>` for each in-flight broadcast so
//!   same-renderer recipients (sibling frames and dedicated workers) clone it
//!   in O(1) without redundant IPC byte copies or blob grant churn, while
//!   preserving same-`AgentCluster` `SharedArrayBuffer` / `WebAssembly.Module`
//!   sharing. The browser echoes `local_token` to same-renderer targets and
//!   appends `ReleaseLocalAttachment` on the same FIFO control channel so the
//!   control-channel receiver thread resolves every `Deliver` before releasing
//!   the entry.
//!
//! Another renderer's channels get one message for them all, whose contents
//! cross as a `postMessage`'s do (in shared memory, or pulled from the
//! sender when there is none free).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use base::AtomicSequenceNumber;
use dom::{
    BroadcastChannelCloseHook, BroadcastChannelCommand, BroadcastChannelSubmitter,
    BroadcastMessageData, ImageBitmapData, RemoteBlob,
};
use protocol::broadcast_channel::{BroadcastChannelHostRequest, ChannelName};
use protocol::control_channel::{BrowserSender, SendError};
use protocol::renderer::{
    CloneableMessage, MAX_MESSAGE_CONTENT_BYTES, MAX_MESSAGE_INLINE_BYTES, MAX_MESSAGE_OBJECTS,
    MAX_TRANSFERRED_IMAGE_BITMAP_BYTES, MAX_TRANSFERRED_IMAGE_BITMAP_SIDE, RendererHostMsg,
    TransferredImageBitmap,
};
use protocol::{RelayBuffer, WorkerToken};

use crate::blob::{RendererBlobTransport, from_serialized_blobs, to_serialized_blobs};

/// Decoded inbound `BroadcastChannel` delivery ready to queue on either the
/// renderer main thread (`MainThreadTask::BroadcastChannel`) or a worker
/// thread (`WorkerTask::BroadcastChannel`).
pub(crate) struct DeliveredBroadcast {
    pub(crate) target_channel_id: u64,
    pub(crate) origin: String,
    pub(crate) payload: Arc<BroadcastMessageData>,
}

/// Process-wide table keeping `BroadcastMessageData` alive between sending
/// `PostMessage { local_token: Some(tok) }` and receiving the matching
/// `ReleaseLocalAttachment { local_token: tok }` on the FIFO control channel.
pub(crate) struct LocalBroadcastAttachments {
    next_token: AtomicSequenceNumber<u64>,
    entries: Mutex<HashMap<u64, Arc<BroadcastMessageData>>>,
}

impl Default for LocalBroadcastAttachments {
    fn default() -> Self {
        Self {
            next_token: AtomicSequenceNumber::<u64>::starting_at(1),
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl LocalBroadcastAttachments {
    pub(crate) fn insert(&self, payload: Arc<BroadcastMessageData>) -> u64 {
        let token = self.next_token.get_next();
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(token, payload);
        token
    }

    pub(crate) fn get(&self, token: u64) -> Option<Arc<BroadcastMessageData>> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&token)
            .cloned()
    }

    pub(crate) fn release(&self, token: u64) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&token);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// Converts a DOM [`BroadcastMessageData`] into the cross-process wire format
/// plus keep-alive [`RemoteBlob`] guards that must outlive the channel send.
///
/// Messages locked to the sender's agent cluster (`SharedArrayBuffer`,
/// `WebAssembly.Module`) or past a message's limits (its contents together,
/// what it writes in itself together, its `ImageBitmap`s, their pixels, its
/// blobs) encode as [`CloneableMessage::message_error`] so other processes
/// fire `messageerror` cleanly without violating wire caps, while
/// same-renderer recipients still read the full payload via `local_token`.
pub(crate) fn to_wire_message(
    payload: &BroadcastMessageData,
) -> (CloneableMessage, Vec<RemoteBlob>) {
    let locked = || (CloneableMessage::message_error(), Vec::new());
    if payload.is_locked_to_agent_cluster() || payload.image_bitmaps.len() > MAX_MESSAGE_OBJECTS {
        return locked();
    }
    let Some(bitmap_lens) = cloned_bitmap_lens(&payload.image_bitmaps) else {
        return locked();
    };
    if !contents_within_limit(payload.bytes.len(), &bitmap_lens) {
        return locked();
    }
    let Some((blobs, guards)) = to_serialized_blobs(&payload.blobs) else {
        return locked();
    };
    let Some(image_bitmaps) = encode_cloned_bitmaps(&payload.image_bitmaps, bitmap_lens) else {
        return locked();
    };
    let message = CloneableMessage {
        data: RelayBuffer::copy_from_slice(&payload.bytes),
        image_bitmaps,
        blobs,
        locked_to_agent_cluster: false,
    };
    if message.inline_len() > MAX_MESSAGE_INLINE_BYTES {
        return locked();
    }
    (message, guards)
}

/// Whether a serialization `data` long and bitmaps `bitmaps` long are, all
/// together, as long as a message may carry to another process.
fn contents_within_limit(data: usize, bitmaps: &[usize]) -> bool {
    let total = bitmaps
        .iter()
        .chain(std::iter::once(&data))
        .fold(0u64, |total, &len| {
            total.saturating_add(u64::try_from(len).unwrap_or(u64::MAX))
        });
    total <= MAX_MESSAGE_CONTENT_BYTES
}

/// Sends `message` by `send`. One the channel refuses for what it carries
/// (it had no getter left for its long bytes: [`to_wire_message`] lets
/// through none past the limits) goes again as one past a limit does.
/// What the last send says.
fn send_or_degrade(
    message: CloneableMessage,
    mut send: impl FnMut(CloneableMessage) -> Result<(), SendError>,
) -> Result<(), SendError> {
    match send(message) {
        Err(SendError::Refused) => send(CloneableMessage::message_error()),
        sent => sent,
    }
}

/// How long each of `bitmaps` is as RGBA8 pixels: `None` for one of no
/// pixels or past a side's limit, or for all of them past their limit.
fn cloned_bitmap_lens(bitmaps: &[ImageBitmapData]) -> Option<Vec<usize>> {
    let mut total: u64 = 0;
    let mut expected_sizes = Vec::with_capacity(bitmaps.len());
    for bitmap in bitmaps {
        let (width, height) = bitmap.size;
        if width == 0
            || height == 0
            || width > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
            || height > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
        {
            return None;
        }
        let expected = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))?;
        let sum = total.checked_add(expected)?;
        if sum > MAX_TRANSFERRED_IMAGE_BITMAP_BYTES {
            return None;
        }
        total = sum;
        expected_sizes.push(usize::try_from(expected).ok()?);
    }
    Some(expected_sizes)
}

/// `bitmaps`' pixels, each as long as `lens` says ([`cloned_bitmap_lens`]).
fn encode_cloned_bitmaps(
    bitmaps: &[ImageBitmapData],
    lens: Vec<usize>,
) -> Option<Vec<TransferredImageBitmap>> {
    bitmaps
        .iter()
        .zip(lens)
        .map(|(bitmap, len)| {
            Some(TransferredImageBitmap {
                width: bitmap.size.0,
                height: bitmap.size.1,
                premultiplied: bitmap.premultiplied,
                data: RelayBuffer::from(bitmap.copy_rgba8_bytes(len)?),
            })
        })
        .collect()
}

/// Decodes a cross-process [`CloneableMessage`] into an engine-agnostic
/// [`BroadcastMessageData`], immediately adopting every browser-exported
/// `WireBlobId::Host` grant into an RAII [`RemoteBlob`] so early drops release
/// the host reference automatically.
pub(crate) fn from_wire_message(
    transport: Option<&Arc<RendererBlobTransport>>,
    wire: CloneableMessage,
) -> BroadcastMessageData {
    if wire.locked_to_agent_cluster {
        // Defensively adopt and drop any unexpected blobs so host refs can
        // never leak even on malformed messages.
        let _ = from_serialized_blobs(transport, wire.blobs);
        return BroadcastMessageData::message_error();
    }
    let blobs = from_serialized_blobs(transport, wire.blobs);
    let image_bitmaps: Vec<ImageBitmapData> = wire
        .image_bitmaps
        .into_iter()
        .map(|bitmap| {
            ImageBitmapData::from_rgba8(
                (bitmap.width, bitmap.height),
                bitmap.data.to_vec(),
                bitmap.premultiplied,
                true,
            )
        })
        .collect();
    BroadcastMessageData {
        bytes: Arc::from(wire.data.to_vec()),
        blobs: Arc::from(blobs),
        image_bitmaps: Arc::from(image_bitmaps),
        engine_shared: None,
        agent_cluster: None,
        message_error: false,
    }
}

/// Builds the immediate DOM command submitter for a renderer main thread
/// (`worker_binding: None`) or a dedicated/shared worker thread
/// (`worker_binding: Some((token, creator_loader))`).
pub(crate) fn submitter(
    to_browser: BrowserSender,
    transport: Arc<RendererBlobTransport>,
    worker_binding: Option<(WorkerToken, u64)>,
) -> BroadcastChannelSubmitter {
    Box::new(move |command| match command {
        BroadcastChannelCommand::Register {
            channel_id,
            loader,
            opaque_scope,
            name,
        } => {
            let (worker, resolved_loader, resolved_opaque_scope) = match worker_binding {
                Some((token, creator_loader)) => (Some(token), creator_loader, None),
                None => match loader {
                    Some(l) if l != 0 => (None, l, opaque_scope),
                    _ => return,
                },
            };
            // The engine registers none with a longer name.
            let Ok(name) = ChannelName::try_new(name) else {
                return;
            };
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_browser.send(RendererHostMsg::BroadcastChannel(
                BroadcastChannelHostRequest::Register {
                    channel_id,
                    loader: resolved_loader,
                    worker,
                    opaque_scope: resolved_opaque_scope,
                    name,
                },
            ));
        }
        BroadcastChannelCommand::PostMessage {
            channel_id,
            payload,
        } => {
            let local_token = transport
                .broadcast_attachments()
                .insert(Arc::clone(&payload));
            let (message, keep_alive) = to_wire_message(&payload);
            let post = |message| {
                to_browser.send(RendererHostMsg::BroadcastChannel(
                    BroadcastChannelHostRequest::PostMessage {
                        channel_id,
                        local_token: Some(local_token),
                        message,
                    },
                ))
            };
            let sent = send_or_degrade(message, post);
            // Drop remote-blob keep-alive guards strictly AFTER sending on the
            // ordered browser channel so browser resolves them first.
            drop(keep_alive);
            if sent.is_err() {
                transport.broadcast_attachments().release(local_token);
            }
        }
        BroadcastChannelCommand::Unregister { channel_id } => {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_browser.send(RendererHostMsg::BroadcastChannel(
                BroadcastChannelHostRequest::Unregister { channel_id },
            ));
        }
    })
}

/// Builds the GC-free thread-safe unregister hook invoked from
/// `BroadcastChannelState::drop` when a listener-less channel is collected.
pub(crate) fn close_hook(to_browser: BrowserSender) -> BroadcastChannelCloseHook {
    Arc::new(move |channel_id| {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = to_browser.send(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Unregister { channel_id },
        ));
    })
}

#[cfg(test)]
mod tests {
    use dom::BlobData;

    use super::*;

    #[test]
    fn wire_codec_round_trips_blobs_and_bitmaps_and_downgrades_locked_or_oversized() {
        let bitmap = ImageBitmapData::from_rgba8((2, 1), vec![1, 2, 3, 4, 5, 6, 7, 8], true, true);
        let blob = BlobData::new(b"hello-blob".to_vec(), "text/plain".to_owned());
        let payload = BroadcastMessageData {
            bytes: Arc::from(b"v8-bytes".as_slice()),
            blobs: Arc::from([blob]),
            image_bitmaps: Arc::from([bitmap]),
            engine_shared: None,
            agent_cluster: None,
            message_error: false,
        };
        let (wire, guards) = to_wire_message(&payload);
        assert!(guards.is_empty());
        assert!(!wire.locked_to_agent_cluster);
        assert!(wire.check());
        assert_eq!(wire.blobs.len(), 1);
        assert_eq!(wire.image_bitmaps.len(), 1);

        let decoded = from_wire_message(None, wire);
        assert!(!decoded.message_error);
        assert_eq!(&*decoded.bytes, b"v8-bytes");
        assert_eq!(decoded.blobs.len(), 1);
        assert_eq!(decoded.blobs[0].size(), 10);
        assert_eq!(decoded.image_bitmaps.len(), 1);
        assert_eq!(decoded.image_bitmaps[0].size, (2, 1));
        assert!(decoded.image_bitmaps[0].premultiplied);

        // Agent-cluster-locked payloads downgrade to empty wire payload with
        // `locked_to_agent_cluster = true`, decoding as `message_error`.
        let locked_payload = BroadcastMessageData {
            bytes: Arc::from(b"secret-sab".as_slice()),
            blobs: Arc::from([] as [BlobData; 0]),
            image_bitmaps: Arc::from([] as [ImageBitmapData; 0]),
            engine_shared: None,
            agent_cluster: Some(Arc::new(dom::AgentCluster::unique())),
            message_error: false,
        };
        let (locked_wire, _) = to_wire_message(&locked_payload);
        assert!(locked_wire.locked_to_agent_cluster);
        assert!(locked_wire.data.is_empty());
        assert!(locked_wire.check());
        let decoded_locked = from_wire_message(None, locked_wire);
        assert!(decoded_locked.message_error);
    }

    #[test]
    fn what_a_broadcast_carries_to_another_renderer_is_bounded_as_a_post_is() {
        let payload =
            |bytes: Vec<u8>, blobs: Vec<BlobData>, image_bitmaps: Vec<ImageBitmapData>| {
                BroadcastMessageData {
                    bytes: Arc::from(bytes),
                    blobs: Arc::from(blobs),
                    image_bitmaps: Arc::from(image_bitmaps),
                    engine_shared: None,
                    agent_cluster: None,
                    message_error: false,
                }
            };
        let crosses = |payload: &BroadcastMessageData| {
            let (wire, _) = to_wire_message(payload);
            assert!(wire.locked_to_agent_cluster || wire.blobs.len() == payload.blobs.len());
            !wire.locked_to_agent_cluster
        };
        // Longer than a message holds in itself: it crosses apart.
        let (wire, _) = to_wire_message(&payload(vec![1; 65 << 20], vec![], vec![]));
        assert!(!wire.locked_to_agent_cluster);
        assert_eq!((wire.data.len(), wire.inline_len()), (65 << 20, 0));

        // Its contents together, 1 GiB.
        let content = usize::try_from(MAX_MESSAGE_CONTENT_BYTES).unwrap();
        assert!(contents_within_limit(content - 8, &[4, 4]));
        assert!(!contents_within_limit(content - 7, &[4, 4]));
        assert!(!contents_within_limit(content + 1, &[]));
        let pixel = || ImageBitmapData::from_rgba8((1, 1), vec![0; 4], true, true);
        assert!(!crosses(&payload(
            vec![0; content - 3],
            vec![],
            vec![pixel()]
        )));

        // What it holds in itself: here, a blob's bytes.
        let in_itself = |data: usize| {
            payload(
                vec![0; data],
                vec![BlobData::new(
                    vec![0; MAX_MESSAGE_INLINE_BYTES - 1],
                    String::new(),
                )],
                vec![],
            )
        };
        assert!(crosses(&in_itself(1)));
        assert!(!crosses(&in_itself(2)));

        // Its objects.
        assert!(crosses(&payload(
            vec![],
            vec![],
            vec![pixel(); MAX_MESSAGE_OBJECTS]
        )));
        assert!(!crosses(&payload(
            vec![],
            vec![],
            vec![pixel(); MAX_MESSAGE_OBJECTS + 1]
        )));
    }

    #[test]
    fn a_broadcast_the_channel_refuses_goes_again_as_messageerror() {
        let message = CloneableMessage {
            data: RelayBuffer::copy_from_slice(b"long"),
            ..Default::default()
        };
        let mut tried = Vec::new();
        let sent = send_or_degrade(message.clone(), |message| {
            let refused = tried.is_empty();
            tried.push(message);
            if refused {
                Err(SendError::Refused)
            } else {
                Ok(())
            }
        });
        assert_eq!(sent, Ok(()));
        assert_eq!(tried, [message.clone(), CloneableMessage::message_error()]);
        // Once: what the second send says.
        let mut tries = 0;
        let sent = send_or_degrade(message.clone(), |_| {
            tries += 1;
            Err(SendError::Refused)
        });
        assert_eq!((sent, tries), (Err(SendError::Refused), 2));
        // Gone, it isn't sent again.
        let mut tries = 0;
        let sent = send_or_degrade(message, |_| {
            tries += 1;
            Err(SendError::Gone)
        });
        assert_eq!((sent, tries), (Err(SendError::Gone), 1));
    }

    #[test]
    fn local_attachments_insert_get_and_release_cleanly() {
        let table = LocalBroadcastAttachments::default();
        let payload = Arc::new(BroadcastMessageData::message_error());
        let tok = table.insert(Arc::clone(&payload));
        assert_ne!(tok, 0);
        assert_eq!(table.len(), 1);
        let fetched = table.get(tok).expect("present before release");
        assert!(Arc::ptr_eq(&fetched, &payload));
        table.release(tok);
        assert_eq!(table.len(), 0);
        assert!(table.get(tok).is_none());
    }
}
