//! The renderer's side of the message pipes that cross processes: what
//! stands, in this process, for a `MessagePort` in another. A pipe here
//! has two ends as any does; when one leaves the process in a message,
//! the bridge takes its place (`dom_api::PortBridge::export`), sends the
//! browser's port router what is posted to it, and posts what the router
//! sends for it to the end that stayed. A port that comes in a message
//! is a new pipe, one end the page's and the other the bridge's (`import`).
//!
//! No thread is the bridge's own. What a port posts wakes it on the
//! poster's thread (a window's, a worker's), which converts the message
//! and sends it; what the router sends arrives on the thread the
//! browser's messages do, before the main thread sees any. So a worker's
//! port doesn't wait on the main thread, as Blink's (each `MessagePort`
//! bound to its own thread's pipe) doesn't.
//!
//! What this file does is modeled by `crates/protocol/tla/Ports.tla`, with
//! the browser's router, which names them with their SHA-256: a change here
//! is a change to the model.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use dom::{PortEnd, RemoteBlob};
use dom_api::{MessageCodec, PortId};
use protocol::control_channel::{BrowserSender, SendError};
use protocol::renderer::{CloneableMessage, RendererHostMsg, RendererMsg, TransferableMessage};
use protocol::request::{RequestOwner, Responder};

use crate::blob::RendererBlobTransport;

/// Wire message paired with keep-alive [`RemoteBlob`] handles pinning its
/// referenced grants until the message is enqueued back toward the browser.
type GuardedWireMessage = (TransferableMessage, Vec<RemoteBlob>);

/// An end the bridge holds for a port in another process.
struct Bridged {
    end: PortEnd,
    /// Held while what is posted to it is taken and sent, so that two
    /// threads posting through one port send in the order they posted.
    /// Not the map's lock: converting a message may export the ports it
    /// ships.
    sending: Mutex<()>,
    /// The lane what is posted through it is sent in: shared memory the
    /// renderer the other end is with reads. Held for each send, and as
    /// the lane is taken away and the router answered: nothing is sent
    /// in a lane after the answer that says nothing more will be. (Not
    /// `sending`: whoever tells the lane doesn't wait for a message to be
    /// serialized.)
    lane: Mutex<Option<u32>>,
}

#[derive(Default)]
struct Ports {
    /// By the id the router has each with this renderer.
    bridged: HashMap<PortId, Arc<Bridged>>,
    /// The page's ends of the ports a message just brought, till the
    /// message is deserialized (`import`).
    arriving: HashMap<PortId, PortEnd>,
    /// The ports this renderer is giving back (`ReleasePort`), queued in FIFO
    /// order so a boomerang transfer (`A -> B -> A -> C`) before the first
    /// `PortReleased` never overwrites the earlier release's pending messages.
    releasing: HashMap<PortId, VecDeque<Vec<GuardedWireMessage>>>,
}

#[derive(Default)]
struct RetireAckState {
    /// Highest `retire_epoch` received via `RendererMsg::PortClosed`.
    pending_epoch: u64,
    /// Highest epoch already acknowledged via `RendererHostMsg::AckPortEpoch`.
    acked_epoch: u64,
    /// True while a [`PortEpochBarrier`] is traversing the main thread and
    /// active worker threads.
    barrier_in_flight: bool,
}

/// RAII barrier token posted to the main thread and every active worker thread
/// when `RendererMsg::PortClosed` carries a non-zero `retire_epoch`.
///
/// Dropping the last clone proves every thread in the renderer process has
/// finished whichever task was running when the IO thread removed the port from
/// `bridged`, so no thread can still emit a `PostPortMessage`, `ClosePort`,
/// `ReleasePort`, `RouteMessageEvent`, or `ConnectSharedWorker` naming a port
/// retired at or before `epoch`.
pub(crate) struct PortEpochBarrier {
    bridge: Weak<PortBridge>,
    epoch: u64,
}

impl Drop for PortEpochBarrier {
    fn drop(&mut self) {
        if let Some(bridge) = self.bridge.upgrade() {
            bridge.finish_retire_barrier(self.epoch);
        }
    }
}

pub(crate) struct PortBridge {
    /// None once the renderer has ended (`close`): the browser hears the
    /// renderer is gone as the last sender to it is dropped, and the
    /// bridge outlives the main thread (whoever sends the renderer
    /// messages holds its scheduler, which holds the bridge).
    to_browser: Mutex<Option<BrowserSender>>,
    /// The renderer's single outbound blob registry transport, shared with
    /// `RenderThread` and every worker thread so `Client` aliases never
    /// collide. Cleared in `close()` alongside `to_browser` so in-process
    /// teardown does not keep the channel sender alive.
    blobs: Mutex<Option<Arc<RendererBlobTransport>>>,
    /// The engine's, once there is one: no port exists before.
    codec: OnceLock<Arc<dyn MessageCodec>>,
    /// Weak link to the renderer's scheduler for dispatching
    /// [`PortEpochBarrier`] waves across the main thread and active workers.
    scheduler: OnceLock<Weak<crate::task_queue::MainThreadScheduler>>,
    ports: Mutex<Ports>,
    retire_state: Mutex<RetireAckState>,
    /// Sender-side cap on the initial pre-queued burst drained in
    /// [`PortBridge::export`], matching `protocol::renderer::PORT_QUEUE_LIMIT`.
    export_queue_limit: usize,
    /// Itself, for the wakers it gives its ends.
    this: Weak<PortBridge>,
    /// The lane each port's message was sent in, in order (a test's: a
    /// browser in this process takes no lane).
    #[cfg(test)]
    sent_in: Mutex<Vec<Option<u32>>>,
}

const _: () = assert!(
    protocol::renderer::MAX_RESIZABLE_ARRAY_BUFFER_BYTES
        == dom_api::MAX_RESIZABLE_ARRAY_BUFFER_BYTES
);
const _: () = assert!(
    protocol::renderer::MAX_TRANSFERRED_IMAGE_BITMAP_BYTES
        == dom_api::MAX_TRANSFERRED_IMAGE_BITMAP_BYTES
);
const _: () = assert!(
    protocol::renderer::MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
        == dom_api::MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
);
const _: () = assert!(
    protocol::renderer::MAX_OFFSCREEN_CANVAS_DIMENSION == dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION
);

/// Whether the message's contents together are within what one message
/// may carry to another process (`MAX_MESSAGE_CONTENT_BYTES`).
fn contents_within_limit(message: &dom_api::TransferableMessage) -> bool {
    let lens = std::iter::once(message.data.len())
        .chain(
            message
                .array_buffers
                .iter()
                .map(|buffer| buffer.bytes.len()),
        )
        .chain(
            message
                .image_bitmaps
                .iter()
                .map(|bitmap| bitmap.bytes.len()),
        );
    let total = lens.fold(0u64, |total, len| {
        total.saturating_add(u64::try_from(len).unwrap_or(u64::MAX))
    });
    total <= protocol::renderer::MAX_MESSAGE_CONTENT_BYTES
}

fn degraded_internal_port_count(count: u32, port_len: usize) -> u32 {
    if usize::try_from(count).is_ok_and(|n| n <= port_len) {
        count
    } else {
        0
    }
}

/// A message as the engine has it outside the process, for the channel,
/// together with keep-alive [`RemoteBlob`] handles that must stay alive until
/// the wire message has been enqueued onto the browser channel.
///
/// If a legitimate sender exceeds any cross-process transfer limit (contents
/// together, what it writes in the message together, its objects, resizable
/// buffers, `ImageBitmap` pixels, `OffscreenCanvas` bounds, or serialized
/// blob count/inline-byte limits), strips the payload and marks the message
/// `locked_to_agent_cluster` so the receiver fires `messageerror` without
/// terminating the sender as a bad message (exported ports stay attached so
/// the browser router accounts for them cleanly; [`PortBridge::to_wire`]
/// closes them when they are too many for a message).
pub(crate) fn to_protocol(message: dom_api::TransferableMessage) -> GuardedWireMessage {
    let degraded = |ports: Vec<protocol::PortId>, count: u32| {
        let internal_port_count = degraded_internal_port_count(count, ports.len());
        (
            TransferableMessage {
                message: CloneableMessage::message_error(),
                ports,
                internal_port_count,
                ..Default::default()
            },
            Vec::new(),
        )
    };
    if !usize::try_from(message.internal_port_count).is_ok_and(|n| n <= message.ports.len())
        || !contents_within_limit(&message)
        || !dom_api::resizable_buffers_within_limit(&message.array_buffers)
        || !dom_api::image_bitmaps_within_limit(&message.image_bitmaps)
        || !dom_api::offscreen_canvases_within_limit(&message.offscreen_canvases)
    {
        return degraded(message.ports, message.internal_port_count);
    }
    let Some((blobs, guards)) = crate::blob::to_serialized_blobs(&message.blobs) else {
        return degraded(message.ports, message.internal_port_count);
    };
    let wire = TransferableMessage {
        message: CloneableMessage {
            data: message.data.into(),
            image_bitmaps: message
                .image_bitmaps
                .into_iter()
                .map(|bitmap| protocol::renderer::TransferredImageBitmap {
                    width: bitmap.width,
                    height: bitmap.height,
                    premultiplied: bitmap.premultiplied,
                    data: bitmap.bytes.into(),
                })
                .collect(),
            blobs,
            locked_to_agent_cluster: message.locked_to_agent_cluster,
        },
        array_buffers: message
            .array_buffers
            .into_iter()
            .map(|buffer| protocol::renderer::TransferredArrayBuffer {
                data: buffer.bytes.into(),
                max_byte_length: buffer.max_byte_length,
            })
            .collect(),
        offscreen_canvases: message
            .offscreen_canvases
            .into_iter()
            .map(|canvas| protocol::renderer::TransferredOffscreenCanvas {
                width: canvas.width,
                height: canvas.height,
            })
            .collect(),
        resolved_blobs_token: None,
        ports: message.ports,
        internal_port_count: message.internal_port_count,
    };
    if wire.inline_len() > protocol::renderer::MAX_MESSAGE_INLINE_BYTES
        || wire.object_count() > protocol::renderer::MAX_MESSAGE_OBJECTS
    {
        drop(guards);
        return degraded(wire.ports, wire.internal_port_count);
    }
    (wire, guards)
}

/// Sends `messages` by `send`, in order, till one isn't sent: the ports
/// that one and those after it ship, which go nowhere.
fn send_in_order(
    messages: Vec<TransferableMessage>,
    mut send: impl FnMut(TransferableMessage) -> bool,
) -> Vec<PortId> {
    let mut unsent = Vec::new();
    let mut sending = true;
    for message in messages {
        if !sending {
            unsent.extend(message.ports);
            continue;
        }
        let ports = message.ports.clone();
        sending = send(message);
        if !sending {
            unsent.extend(ports);
        }
    }
    unsent
}

/// Sends `message` by `send`. One the channel refuses for what it carries
/// (it had no getter left for its long bytes: [`to_protocol`] lets through
/// none past the limits) goes again degraded, as one over a limit does.
/// What the last send says.
pub(crate) fn send_or_degrade(
    message: TransferableMessage,
    mut send: impl FnMut(TransferableMessage) -> Result<(), SendError>,
) -> Result<(), SendError> {
    let fallback = degraded(&message);
    match send(message) {
        Err(SendError::Refused) => send(fallback),
        sent => sent,
    }
}

/// `message` as it goes when the channel refuses it for what it carries:
/// its ports, and nothing the receiver can deserialize (it fires
/// `messageerror`), as [`to_protocol`] sends one over a limit.
fn degraded(message: &TransferableMessage) -> TransferableMessage {
    TransferableMessage {
        message: CloneableMessage::message_error(),
        ports: message.ports.clone(),
        internal_port_count: degraded_internal_port_count(
            message.internal_port_count,
            message.ports.len(),
        ),
        ..Default::default()
    }
}

/// A message from the channel, for the engine, immediately adopting any
/// browser-exported blob capability grants against `transport`.
pub(crate) fn from_protocol(
    message: TransferableMessage,
    transport: Option<&Arc<RendererBlobTransport>>,
) -> dom_api::TransferableMessage {
    let TransferableMessage {
        message: cloneable,
        array_buffers,
        offscreen_canvases,
        ports,
        internal_port_count,
        ..
    } = message;
    dom_api::TransferableMessage {
        data: cloneable.data.to_vec(),
        array_buffers: array_buffers
            .into_iter()
            .map(|buffer| dom_api::TransferredArrayBuffer {
                bytes: buffer.data.to_vec(),
                max_byte_length: buffer.max_byte_length,
            })
            .collect(),
        image_bitmaps: cloneable
            .image_bitmaps
            .into_iter()
            .map(|bitmap| dom_api::TransferredImageBitmap {
                width: bitmap.width,
                height: bitmap.height,
                premultiplied: bitmap.premultiplied,
                bytes: bitmap.data.to_vec(),
            })
            .collect(),
        offscreen_canvases: offscreen_canvases
            .into_iter()
            .map(|canvas| dom_api::TransferredOffscreenCanvas {
                width: canvas.width,
                height: canvas.height,
            })
            .collect(),
        blobs: crate::blob::from_serialized_blobs(transport, cloneable.blobs),
        ports,
        internal_port_count,
        locked_to_agent_cluster: cloneable.locked_to_agent_cluster,
    }
}

/// What the browser will hold of `message` while it waits for the port:
/// what it carries in itself, and itself (as the router counts it).
fn wire_queue_size(message: &TransferableMessage) -> usize {
    message.queued_len(message.inline_len(), message.message.blobs.len())
}

impl PortBridge {
    /// `to_browser`: the renderer's own way to the browser (bound to no
    /// local root: the router's messages are the process's).
    /// `request_ids`: the renderer's count of requests, which numbers the
    /// blob transport's.
    pub(crate) fn new(
        to_browser: BrowserSender,
        request_ids: Arc<protocol::request::RequestIds>,
    ) -> Arc<Self> {
        Self::with_export_queue_limit(
            to_browser,
            request_ids,
            protocol::renderer::PORT_QUEUE_LIMIT,
        )
    }

    fn with_export_queue_limit(
        to_browser: BrowserSender,
        request_ids: Arc<protocol::request::RequestIds>,
        export_queue_limit: usize,
    ) -> Arc<Self> {
        let blobs = Arc::new(RendererBlobTransport::new(to_browser.clone(), request_ids));
        Arc::new_cyclic(|this| Self {
            to_browser: Mutex::new(Some(to_browser)),
            blobs: Mutex::new(Some(blobs)),
            codec: OnceLock::new(),
            scheduler: OnceLock::new(),
            ports: Mutex::new(Ports::default()),
            retire_state: Mutex::new(RetireAckState::default()),
            export_queue_limit,
            this: this.clone(),
            #[cfg(test)]
            sent_in: Mutex::new(Vec::new()),
        })
    }

    /// Attaches the renderer's scheduler so `PortClosed` retirement epochs are
    /// acknowledged only after the main thread and every active worker thread
    /// have crossed a barrier task.
    pub(crate) fn set_scheduler(&self, scheduler: Weak<crate::task_queue::MainThreadScheduler>) {
        if self.scheduler.set(scheduler).is_err() {
            tracing::warn!("the port bridge has a scheduler already");
        }
    }

    /// Returns this renderer's shared [`RendererBlobTransport`] while the
    /// bridge remains open.
    pub(crate) fn blob_transport(&self) -> Option<Arc<RendererBlobTransport>> {
        self.blobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The engine's codec, as the engine is made.
    pub(crate) fn set_codec(&self, codec: Arc<dyn MessageCodec>) {
        self.codec.get_or_init(|| codec);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ports> {
        self.ports.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, msg: RendererHostMsg) {
        let to_browser = self
            .to_browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // The browser gone, or this renderer over: so is every port's
        // other end.
        if let Some(to_browser) = to_browser {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_browser.send(msg);
        }
    }

    /// What answers the router's request `id`, which waits on this
    /// renderer: let go of unanswered, the router hears it failed. None
    /// once the renderer has ended (`close`), when nothing is sent.
    fn responder(&self, id: u64) -> Option<Responder<BrowserSender>> {
        let to_browser = self
            .to_browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        Some(Responder::new(to_browser, id, RequestOwner::Ports))
    }

    /// `message`, posted through `from`, to the router in `lane`
    /// ([`send_or_degrade`]).
    fn post_in_lane(&self, from: PortId, message: TransferableMessage, lane: Option<u32>) {
        #[cfg(test)]
        self.sent_in.lock().unwrap().push(lane);
        let to_browser = self
            .to_browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // The browser gone, or this renderer over: so is every port's
        // other end.
        let Some(to_browser) = to_browser else {
            return;
        };
        let sent = send_or_degrade(message, |message| {
            to_browser.send_in_lane(RendererHostMsg::PostPortMessage { from, message }, lane)
        });
        if let Err(error) = sent {
            tracing::debug!(?error, "a port's message was not sent");
        }
    }

    /// Closes `ports`, which a message that isn't sent was to ship.
    pub(crate) fn close_ports(&self, ports: &[PortId]) {
        self.close_aborted_exported_ports(ports);
    }

    /// [`to_protocol`], and the ports a message can't carry (more than
    /// `MAX_MESSAGE_OBJECTS`) closed rather than sent: its receiver fires
    /// `messageerror` and has none.
    pub(crate) fn to_wire(&self, message: dom_api::TransferableMessage) -> GuardedWireMessage {
        let (mut wire, guards) = to_protocol(message);
        if wire.ports.len() > protocol::renderer::MAX_MESSAGE_OBJECTS {
            let ports = std::mem::take(&mut wire.ports);
            wire.internal_port_count = 0;
            self.close_aborted_exported_ports(&ports);
        }
        (wire, guards)
    }

    /// Sends a batched `IdbHostRequest::AckResults` directly from the renderer
    /// IO thread (or in-process delivery thread) without hopping through the
    /// main thread.
    pub(crate) fn send_idb_ack(&self, bytes: u32) {
        let to_browser = self
            .to_browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(to_browser) = to_browser
            && let Err(err) = to_browser.send(RendererHostMsg::IndexedDb(
                protocol::indexed_db::IdbHostRequest::AckResults { bytes },
            ))
        {
            tracing::debug!(?err, bytes, "IndexedDB result ack was not sent");
        }
    }

    /// The renderer has ended: nothing more is sent, and the ends the
    /// bridge held are let go.
    pub(crate) fn close(&self) {
        let to_browser = self
            .to_browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(to_browser);
        let blobs = self
            .blobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(blobs);
        let ports = std::mem::take(&mut *self.lock());
        // Dropped once the lock is let go: an end dropped wakes the other and
        // releases any guarded wire messages held for pending port releases.
        drop(ports);
    }

    /// What wakes the bridge for the end bridged as `id`.
    fn waker(&self, id: PortId) -> dom::PortWaker {
        let this = self.this.clone();
        Arc::new(move || {
            if let Some(this) = this.upgrade() {
                this.flush(id);
            }
        })
    }

    /// `end` is the bridge's, for the port the router has with this
    /// renderer as `id`.
    fn hold(&self, id: PortId, end: PortEnd) {
        end.bridge(self.waker(id));
        let replaced = self.lock().bridged.insert(
            id,
            Arc::new(Bridged {
                end,
                sending: Mutex::new(()),
                lane: Mutex::new(None),
            }),
        );
        // Dropped once the lock is let go: an end dropped wakes its pipe's
        // other end, which may be the bridge's.
        drop(replaced);
    }

    /// What was posted to the end bridged as `id` is sent to the router,
    /// in order; and that the end is closed, once the port it is entangled
    /// with here is (and nothing more can be posted).
    fn flush(&self, id: PortId) {
        self.flush_with_limit(id, None);
    }

    fn flush_with_limit(&self, id: PortId, max_bytes: Option<usize>) {
        let Some(bridged) = self.lock().bridged.get(&id).cloned() else {
            return;
        };
        if !self.flush_bridged(id, &bridged, max_bytes) {
            return;
        }
        let removed = {
            let mut ports = self.lock();
            ports
                .bridged
                .get(&id)
                .is_some_and(|held| Arc::ptr_eq(held, &bridged))
                .then(|| ports.bridged.remove(&id))
        };
        if removed.is_some() {
            self.send(RendererHostMsg::ClosePort { port: id });
        }
        // Dropped once the lock is let go: an end dropped wakes the other.
        drop(removed);
    }

    /// `flush`'s sending. Returns `true` when the local end is closed or when
    /// an initial export burst exceeded `max_bytes` and must close early.
    fn flush_bridged(&self, id: PortId, bridged: &Bridged, max_bytes: Option<usize>) -> bool {
        let Some(codec) = self.codec.get() else {
            return false;
        };
        let _sending = bridged
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let closed = bridged.end.is_peer_closed();
        let mut queued_bytes: usize = 0;
        let mut over_limit = false;
        for message in bridged.end.drain() {
            if over_limit {
                // Drop remaining pre-queued messages without encoding or
                // exporting nested ports once the burst already exceeded the
                // browser's in-transit queue limit.
                drop(message);
                continue;
            }
            let (message, guards) = self.to_wire(codec.encode(message, self));
            if let Some(limit) = max_bytes {
                let size = wire_queue_size(&message);
                if !protocol::renderer::port_queue_takes(queued_bytes, size, limit) {
                    over_limit = true;
                    let nested = message.ports;
                    drop(guards);
                    self.close_aborted_exported_ports(&nested);
                    continue;
                }
                queued_bytes = queued_bytes.saturating_add(size);
            }
            let lane = bridged.lane.lock().unwrap_or_else(PoisonError::into_inner);
            self.post_in_lane(id, message, *lane);
            drop(lane);
            // Drop blob keep-alive guards strictly after enqueueing on the
            // ordered browser channel so any `BlobHostRequest::Drop` follows.
            drop(guards);
        }
        closed || over_limit
    }

    /// Closes nested ports that were exported/released while encoding an
    /// overflowing message or held inside a `releasing` batch dropped by
    /// `PortClosed`.
    fn close_aborted_exported_ports(&self, initial: &[PortId]) {
        let mut queue: VecDeque<PortId> = initial.iter().copied().collect();
        while let Some(nested) = queue.pop_front() {
            let dropped = self.lock().releasing.remove(&nested);
            if let Some(batches) = dropped {
                for batch in batches {
                    for (msg, guards) in batch {
                        queue.extend(msg.ports);
                        drop(guards);
                    }
                }
            }
            self.send(RendererHostMsg::ClosePort { port: nested });
        }
    }

    fn on_port_closed(&self, port: PortId, retire_epoch: u64) {
        let (bridged, dropped_releasing) = {
            let mut ports = self.lock();
            let bridged = ports.bridged.remove(&port);
            let dropped_releasing = if retire_epoch > 0 {
                ports.releasing.remove(&port)
            } else {
                None
            };
            (bridged, dropped_releasing)
        };
        // Dropping the bridge's end marks the peer closed while keeping any
        // messages already queued on an `arriving` page end until `import()`
        // takes it.
        drop(bridged);
        if let Some(batches) = dropped_releasing {
            let mut nested = Vec::new();
            for batch in batches {
                for (msg, guards) in batch {
                    nested.extend(msg.ports);
                    drop(guards);
                }
            }
            self.close_aborted_exported_ports(&nested);
        }
        if retire_epoch > 0 {
            self.schedule_retire_barrier(retire_epoch);
        }
    }

    fn schedule_retire_barrier(&self, retire_epoch: u64) {
        let dispatch_epoch = {
            let mut state = self
                .retire_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if retire_epoch > state.pending_epoch {
                state.pending_epoch = retire_epoch;
            }
            if state.barrier_in_flight || state.pending_epoch <= state.acked_epoch {
                None
            } else {
                state.barrier_in_flight = true;
                Some(state.pending_epoch)
            }
        };
        if let Some(epoch) = dispatch_epoch {
            self.dispatch_retire_barrier(epoch);
        }
    }

    fn dispatch_retire_barrier(&self, epoch: u64) {
        let token = Arc::new(PortEpochBarrier {
            bridge: self.this.clone(),
            epoch,
        });
        if let Some(scheduler) = self.scheduler.get().and_then(Weak::upgrade) {
            scheduler.post_port_epoch_barrier(token);
        }
    }

    fn finish_retire_barrier(&self, epoch: u64) {
        let next_epoch = {
            let mut state = self
                .retire_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if epoch > state.acked_epoch {
                state.acked_epoch = epoch;
            }
            if state.pending_epoch > state.acked_epoch {
                Some(state.pending_epoch)
            } else {
                state.barrier_in_flight = false;
                None
            }
        };
        self.send(RendererHostMsg::AckPortEpoch(epoch));
        if let Some(next) = next_epoch {
            self.dispatch_retire_barrier(next);
        }
    }

    /// A message that ships `ports` arrived: each is this renderer's from
    /// now on, a new pipe whose page's end waits for the message to be
    /// deserialized.
    pub(crate) fn expect(&self, ports: &[PortId]) {
        for &id in ports {
            if self.lock().bridged.contains_key(&id) {
                continue;
            }
            let (page, bridge) = PortEnd::pair();
            self.hold(id, bridge);
            let replaced = self.lock().arriving.insert(id, page);
            drop(replaced);
        }
    }

    /// Accepts a port `id` handed directly to this renderer by the browser
    /// (such as a `SharedWorker` connection port), installing its bridge end
    /// immediately without staging the returned local [`PortEnd`] in
    /// `arriving`. Dropping the returned end notifies the bridge to remove it
    /// and send `ClosePort`.
    pub(crate) fn accept(&self, id: PortId) -> PortEnd {
        let (page, bridge) = PortEnd::pair();
        self.hold(id, bridge);
        page
    }

    /// The router's message, as it arrives. False for one that isn't the
    /// router's.
    pub(crate) fn on_message(&self, msg: &RendererMsg) -> bool {
        match msg {
            RendererMsg::PortMessage { to, message } => {
                self.on_port_message(*to, message.clone());
            }
            RendererMsg::PortClosed { port, retire_epoch } => {
                self.on_port_closed(*port, *retire_epoch);
            }
            RendererMsg::PortLane {
                port,
                lane,
                browser_request_id,
            } => {
                // Told to write in no lane, the router waits for the answer.
                let answer = if lane.is_none() {
                    self.responder(*browser_request_id)
                } else {
                    None
                };
                let bridged = self.lock().bridged.get(port).cloned();
                let held = bridged
                    .as_ref()
                    .map(|bridged| bridged.lane.lock().unwrap_or_else(PoisonError::into_inner));
                match (held, lane) {
                    (Some(mut held), Some(_)) => *held = *lane,
                    // Answered with the lane's lock held: whatever was
                    // sent in the lane was sent before. A port that isn't
                    // here any more (closed, or given back) sends nothing.
                    (mut held, None) => {
                        if let Some(held) = held.as_mut() {
                            **held = None;
                        }
                        if let Some(answer) = answer {
                            let port = *port;
                            answer.respond(|browser_request_id| RendererHostMsg::PortLaneLeft {
                                port,
                                browser_request_id,
                            });
                        }
                    }
                    (None, Some(_)) => {}
                }
            }
            RendererMsg::PortReleased {
                port,
                browser_request_id,
            } => {
                // Unanswered (nothing of the port is being given back
                // here), or with what the channel refuses, the router
                // hears the request failed, and closes the port.
                let answer = self.responder(*browser_request_id);
                let pending = {
                    let mut ports = self.lock();
                    let next = ports.releasing.get_mut(port).and_then(VecDeque::pop_front);
                    if ports.releasing.get(port).is_some_and(VecDeque::is_empty) {
                        ports.releasing.remove(port);
                    }
                    next
                };
                if let Some(pending) = pending {
                    let port = *port;
                    // One message each (one may be as long as a message
                    // may), then the answer. Once one isn't sent, the
                    // router hears the request failed, and closes the
                    // port; the ports it and the rest ship are closed here.
                    let (messages, guards): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
                    let mut answer = answer;
                    let unsent = send_in_order(messages, |message| {
                        answer = answer.take().and_then(|sending| {
                            sending
                                .send_part(|_| RendererHostMsg::PortReleaseMessage {
                                    port,
                                    message,
                                })
                                .ok()
                        });
                        answer.is_some()
                    });
                    if let Some(answer) = answer {
                        answer.respond(|_| RendererHostMsg::PortReleaseDone { port });
                    }
                    self.close_aborted_exported_ports(&unsent);
                    // Drop adopted/outgoing blob guards only after the browser
                    // release messages are queued so host refs stay live until
                    // the IO thread re-acquires them in FIFO order.
                    drop(guards);
                }
            }
            _ => return false,
        }
        true
    }

    /// The router's message for the end bridged as `to`, as it arrives.
    /// The message is let go before the port's thread is woken: its bytes
    /// are in memory the renderer that posted it writes again once this
    /// one has read them, and that one is told before it can be answered
    /// (or it would find that memory still taken, and send its next by
    /// the slower way).
    pub(crate) fn on_port_message(&self, to: PortId, message: TransferableMessage) {
        let transport = self.blob_transport();
        // Sent before the router heard this renderer gave the port back:
        // it goes back with the rest, the ports and blob grants it ships with
        // it guarded until `PortReleaseDone` is enqueued.
        {
            let mut ports = self.lock();
            if let Some(pending) = ports.releasing.get_mut(&to).and_then(VecDeque::front_mut) {
                let guards =
                    crate::blob::adopt_wire_blob_guards(transport.as_ref(), &message.message.blobs);
                pending.push((message, guards));
                return;
            }
        }
        let bridged = self.lock().bridged.get(&to).cloned();
        let (Some(bridged), Some(codec)) = (bridged, self.codec.get()) else {
            // No such port here (closed as the message was on its way):
            // the ports and browser blob grants it ships are nobody's.
            crate::blob::drop_unadopted_blobs(transport.as_ref(), &message.message.blobs);
            for &port in &message.ports {
                self.send(RendererHostMsg::ClosePort { port });
            }
            return;
        };
        self.expect(&message.ports);
        let read = from_protocol(message, transport.as_ref());
        let message = codec.decode(read, self);
        // Its port closed: the message is dropped, and the ends of the
        // ports it ships with it (which the bridge then closes).
        drop(bridged.end.post_from_bridge(message));
    }
}

impl dom_api::PortBridge for PortBridge {
    fn export(&self, end: PortEnd) -> PortId {
        // An end whose pipe the bridge has the other end of: a port that
        // came from another process, leaving again. The router is to send
        // no more of its messages here; those that reached it go back.
        let moving = {
            let mut ports = self.lock();
            let id = ports
                .bridged
                .iter()
                .find(|(_, bridged)| bridged.end.is_entangled_with(&end))
                .map(|(&id, _)| id);
            id.and_then(|id| Some((id, ports.bridged.remove(&id)?)))
        };
        if let Some((id, bridged)) = moving {
            // What its port posted and wasn't sent yet goes first.
            self.flush_bridged(id, &bridged, None);
            let pending: Vec<_> = match self.codec.get() {
                Some(codec) => end
                    .drain()
                    .into_iter()
                    .map(|message| self.to_wire(codec.encode(message, self)))
                    .collect(),
                None => Vec::new(),
            };
            self.lock()
                .releasing
                .entry(id)
                .or_default()
                .push_back(pending);
            self.send(RendererHostMsg::ReleasePort { port: id });
            drop(end);
            drop(bridged);
            return id;
        }
        let (port, peer) = (dom_api::new_port_id(), dom_api::new_port_id());
        self.send(RendererHostMsg::ExportPort { port, peer });
        self.hold(peer, end);
        // What was posted to it before it left, capped at the browser's
        // in-transit queue limit so large pre-queued bursts close early
        // instead of flooding the control channel.
        self.flush_with_limit(peer, Some(self.export_queue_limit));
        port
    }

    fn import(&self, id: PortId) -> PortEnd {
        let arriving = self.lock().arriving.remove(&id);
        arriving.unwrap_or_else(PortEnd::closed)
    }
}

#[cfg(test)]
mod tests {
    use dom::SerializedMessage;
    use dom_api::PortBridge as _;
    use protocol::renderer::Routed;

    use super::*;

    /// Messages as bytes and the ports they ship: what an engine's codec
    /// does, with nothing of an engine's.
    struct Bytes;

    impl MessageCodec for Bytes {
        fn encode(
            &self,
            message: SerializedMessage,
            bridge: &dyn dom_api::PortBridge,
        ) -> dom_api::TransferableMessage {
            dom_api::TransferableMessage {
                data: message.bytes,
                array_buffers: Vec::new(),
                ports: message
                    .ports
                    .into_iter()
                    .map(|end| bridge.export(end))
                    .collect(),
                internal_port_count: u32::try_from(message.internal_port_count).unwrap_or(u32::MAX),
                ..Default::default()
            }
        }

        fn decode(
            &self,
            message: dom_api::TransferableMessage,
            bridge: &dyn dom_api::PortBridge,
        ) -> SerializedMessage {
            SerializedMessage {
                bytes: message.data,
                transferred: None,
                ports: message
                    .ports
                    .into_iter()
                    .map(|id| bridge.import(id))
                    .collect(),
                internal_port_count: usize::try_from(message.internal_port_count).unwrap_or(0),
                agent_cluster: None,
            }
        }
    }

    fn posted(text: &str, ports: Vec<PortEnd>) -> SerializedMessage {
        SerializedMessage {
            bytes: text.as_bytes().to_vec(),
            transferred: None,
            ports,
            internal_port_count: 0,
            agent_cluster: None,
        }
    }

    fn wire(text: &str, ports: &[PortId]) -> TransferableMessage {
        TransferableMessage {
            message: CloneableMessage {
                data: protocol::RelayBuffer::copy_from_slice(text.as_bytes()),
                ..Default::default()
            },
            ports: ports.to_vec(),
            ..Default::default()
        }
    }

    /// What `end` got, as text.
    fn got(end: &PortEnd) -> Vec<String> {
        end.drain()
            .into_iter()
            .map(|message| String::from_utf8(message.bytes).unwrap())
            .collect()
    }

    type Sent = crossbeam_channel::Receiver<Routed<RendererHostMsg>>;

    fn bridge() -> (Arc<PortBridge>, Sent) {
        let (to_browser, sent) = crossbeam_channel::unbounded();
        let bridge = PortBridge::new(to_browser.into(), Arc::default());
        bridge.set_codec(Arc::new(Bytes));
        (bridge, sent)
    }

    /// What the bridge sent the browser since last asked, each process-level.
    fn sent(sent: &Sent) -> Vec<RendererHostMsg> {
        sent.try_iter()
            .map(|routed| {
                assert_eq!(routed.local_root, None);
                routed.msg
            })
            .collect()
    }

    /// What `sent` gives back of `port` (`PortReleaseMessage`s, then
    /// `PortReleaseDone`), if that is all it is.
    fn given_back(sent: &[RendererHostMsg], port: PortId) -> Option<Vec<TransferableMessage>> {
        let (done, messages) = sent.split_last()?;
        if !matches!(done, RendererHostMsg::PortReleaseDone { port: of } if *of == port) {
            return None;
        }
        messages
            .iter()
            .map(|message| match message {
                RendererHostMsg::PortReleaseMessage { port: of, message } if *of == port => {
                    Some(message.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// A pipe one end of which left the process: the end that stayed, the
    /// ids the bridge drew (of the end that left, and of the one that
    /// stayed), after what it sent for that.
    fn exported(bridge: &PortBridge, sent_to_browser: &Sent) -> (PortEnd, PortId, PortId) {
        let (stays, leaves) = PortEnd::pair();
        let port = bridge.export(leaves);
        let [RendererHostMsg::ExportPort { port: told, peer }] = sent(sent_to_browser)[..] else {
            panic!("an export, alone");
        };
        assert_eq!(told, port);
        assert_ne!(port, peer);
        (stays, port, peer)
    }

    #[test]
    fn what_is_posted_to_an_end_that_left_goes_to_the_router_in_order() {
        let (bridge, to_browser) = bridge();
        let (stays, leaves) = PortEnd::pair();
        // Posted before it left.
        stays
            .post_from_bridge(posted("early", Vec::new()))
            .ok()
            .unwrap();
        let port = bridge.export(leaves);
        let after = sent(&to_browser);
        let [
            RendererHostMsg::ExportPort { port: told, peer },
            RendererHostMsg::PostPortMessage {
                from,
                message: early,
            },
        ] = &after[..]
        else {
            panic!("the export, then what waited: {after:?}");
        };
        assert_eq!((*told, from), (port, peer));
        assert_eq!(*early, wire("early", &[]));
        let peer = *peer;
        stays
            .post_from_bridge(posted("one", Vec::new()))
            .ok()
            .unwrap();
        stays
            .post_from_bridge(posted("two", Vec::new()))
            .ok()
            .unwrap();
        let after = sent(&to_browser);
        assert_eq!(after.len(), 2);
        for (msg, text) in after.iter().zip(["one", "two"]) {
            let RendererHostMsg::PostPortMessage { from, message } = msg else {
                panic!("a message: {msg:?}");
            };
            assert_eq!((*from, message), (peer, &wire(text, &[])));
        }
        // What the router sends for it reaches the end that stayed.
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: peer,
            message: wire("back", &[]),
        }));
        assert_eq!(got(&stays), ["back"]);
        assert!(sent(&to_browser).is_empty());
    }

    #[test]
    fn a_port_closed_here_or_there_closes_the_other() {
        let (bridge, to_browser) = bridge();
        // Here: what it posted last is sent first, then that it is closed,
        // once.
        let (stays, _, peer) = exported(&bridge, &to_browser);
        stays
            .post_from_bridge(posted("last", Vec::new()))
            .ok()
            .unwrap();
        drop(stays);
        let after = sent(&to_browser);
        let [
            RendererHostMsg::PostPortMessage { from, .. },
            RendererHostMsg::ClosePort { port },
        ] = &after[..]
        else {
            panic!("the last message, then the close: {after:?}");
        };
        assert_eq!((*from, *port), (peer, peer));
        // Nothing is its any more: a message for it has its ports closed.
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: peer,
            message: wire("late", &[PortId([9; 16])]),
        }));
        let after = sent(&to_browser);
        let [RendererHostMsg::ClosePort { port }] = &after[..] else {
            panic!("the shipped port closed: {after:?}");
        };
        assert_eq!(*port, PortId([9; 16]));
        // There: the end that stayed sees its other end closed.
        let (stays, _, peer) = exported(&bridge, &to_browser);
        assert!(!stays.is_peer_closed());
        assert!(bridge.on_message(&RendererMsg::PortClosed {
            port: peer,
            retire_epoch: 0,
        }));
        assert!(stays.is_peer_closed());
        // The bridge says nothing of an end the router closed.
        drop(stays);
        assert!(sent(&to_browser).is_empty());
    }

    #[test]
    fn a_port_that_came_in_a_message_is_a_pipe_to_the_router() {
        let (bridge, to_browser) = bridge();
        let id = PortId([3; 16]);
        // Not told of it: a closed end.
        assert!(bridge.import(PortId([4; 16])).is_peer_closed());
        bridge.expect(&[id]);
        // What the router sends before the message is deserialized waits
        // in the pipe.
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("first", &[]),
        }));
        let page = bridge.import(id);
        assert!(!page.is_peer_closed());
        assert_eq!(got(&page), ["first"]);
        page.post_from_bridge(posted("answer", Vec::new()))
            .ok()
            .unwrap();
        let after = sent(&to_browser);
        let [RendererHostMsg::PostPortMessage { from, message }] = &after[..] else {
            panic!("the answer: {after:?}");
        };
        assert_eq!((*from, message), (id, &wire("answer", &[])));
        // Taken once.
        assert!(bridge.import(id).is_peer_closed());
        // A message that ships a port through it: the port is a pipe too.
        let nested = PortId([5; 16]);
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("carrier", &[nested]),
        }));
        let mut carried = page.drain();
        let carrier = carried.pop().unwrap();
        assert_eq!(carrier.bytes, b"carrier");
        let [inner] = &carrier.ports[..] else {
            panic!("one port");
        };
        assert!(!inner.is_peer_closed());
        inner
            .post_from_bridge(posted("in", Vec::new()))
            .ok()
            .unwrap();
        let after = sent(&to_browser);
        let [RendererHostMsg::PostPortMessage { from, .. }] = &after[..] else {
            panic!("through the shipped port: {after:?}");
        };
        assert_eq!(*from, nested);
    }

    #[test]
    fn a_port_that_leaves_again_gives_back_what_no_script_took() {
        let (bridge, to_browser) = bridge();
        let id = PortId([3; 16]);
        bridge.expect(&[id]);
        let page = bridge.import(id);
        // Reached it, untaken; and posted by it, not sent yet when it left
        // (the bridge sends as it is posted, so nothing waits: sent first).
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("untaken", &[]),
        }));
        page.post_from_bridge(posted("mine", Vec::new()))
            .ok()
            .unwrap();
        let _ = sent(&to_browser);
        // It leaves again, by the same id.
        assert_eq!(bridge.export(page), id);
        let after = sent(&to_browser);
        let [RendererHostMsg::ReleasePort { port }] = &after[..] else {
            panic!("given back: {after:?}");
        };
        assert_eq!(*port, id);
        // What the router had sent before it heard goes back too, after.
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("crossed", &[PortId([8; 16])]),
        }));
        assert!(sent(&to_browser).is_empty());
        assert!(bridge.on_message(&RendererMsg::PortReleased {
            port: id,
            browser_request_id: 1,
        }));
        let after = sent(&to_browser);
        assert_eq!(
            given_back(&after, id),
            Some(vec![
                wire("untaken", &[]),
                wire("crossed", &[PortId([8; 16])])
            ]),
            "what it had: {after:?}"
        );
        // Done once; and it is no port of this renderer's now: asked
        // again, it has nothing to give back, and the router hears the
        // request failed (which closes the port).
        assert!(bridge.on_message(&RendererMsg::PortReleased {
            port: id,
            browser_request_id: 2,
        }));
        let failed = sent(&to_browser);
        assert!(
            matches!(
                failed[..],
                [RendererHostMsg::RequestFailed {
                    id: 2,
                    owner: RequestOwner::Ports,
                    reason: protocol::request::RequestFailure::Dropped,
                }]
            ),
            "{failed:?}"
        );
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("stray", &[]),
        }));
        assert!(sent(&to_browser).is_empty());
    }

    #[test]
    fn a_renderer_that_ended_sends_nothing_and_holds_nothing() {
        let (bridge, to_browser) = bridge();
        let (stays, _, _) = exported(&bridge, &to_browser);
        bridge.close();
        // Its sender is gone: the browser's end hears the channel close.
        assert!(matches!(
            to_browser.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        ));
        assert!(stays.is_peer_closed());
        stays
            .post_from_bridge(posted("x", Vec::new()))
            .err()
            .unwrap();
        // What isn't the router's is nobody's here.
        assert!(!bridge.on_message(&RendererMsg::DeleteRemoteFrame {
            remote: protocol::RemoteFrameToken([1; 16]),
            retire_epoch: 0,
        }));
    }

    /// The lanes the port's messages were sent in since last asked.
    fn lanes(bridge: &PortBridge) -> Vec<Option<u32>> {
        std::mem::take(&mut bridge.sent_in.lock().unwrap())
    }

    fn lane(port: PortId, lane: Option<u32>, serial: u64) -> RendererMsg {
        RendererMsg::PortLane {
            port,
            lane,
            browser_request_id: serial,
        }
    }

    #[test]
    fn what_is_posted_goes_in_the_lane_the_router_told_till_it_takes_it_away() {
        let (bridge, to_browser) = bridge();
        let (stays, _port, peer) = exported(&bridge, &to_browser);
        let post = |text: &str| {
            stays
                .post_from_bridge(posted(text, Vec::new()))
                .ok()
                .unwrap();
        };
        post("none yet");
        assert_eq!(lanes(&bridge), [None]);
        assert!(bridge.on_message(&lane(peer, Some(4), 1)));
        post("in the lane");
        post("and this");
        assert_eq!(lanes(&bridge), [Some(4), Some(4)]);
        assert_eq!(
            sent(&to_browser).len(),
            3,
            "a lane told is answered by nothing"
        );
        // Taken away: answered, with the telling's number, and nothing
        // goes in it after.
        assert!(bridge.on_message(&lane(peer, None, 2)));
        let answered = sent(&to_browser);
        let [
            RendererHostMsg::PortLaneLeft {
                port,
                browser_request_id: 2,
            },
        ] = answered[..]
        else {
            panic!("the answer, alone: {answered:?}");
        };
        assert_eq!(port, peer);
        post("after");
        assert_eq!(lanes(&bridge), [None]);
        // Another lane, for where the other end went.
        assert!(bridge.on_message(&lane(peer, Some(9), 3)));
        post("on");
        assert_eq!(lanes(&bridge), [Some(9)]);
    }

    #[test]
    fn a_lane_is_one_ports_and_a_port_that_isnt_here_still_answers() {
        let (bridge, to_browser) = bridge();
        let (first, _, one) = exported(&bridge, &to_browser);
        let (second, _, two) = exported(&bridge, &to_browser);
        assert!(bridge.on_message(&lane(one, Some(4), 1)));
        second
            .post_from_bridge(posted("other", Vec::new()))
            .ok()
            .unwrap();
        first
            .post_from_bridge(posted("this", Vec::new()))
            .ok()
            .unwrap();
        assert_eq!(lanes(&bridge), [None, Some(4)]);
        let _ = sent(&to_browser);
        // A port the bridge doesn't have (closed, or given back since):
        // told a lane, nothing; told none, the router still waits for the
        // answer.
        let unknown = dom_api::new_port_id();
        assert!(bridge.on_message(&lane(unknown, Some(5), 2)));
        assert!(sent(&to_browser).is_empty());
        assert!(bridge.on_message(&lane(unknown, None, 3)));
        let answered = sent(&to_browser);
        let [
            RendererHostMsg::PortLaneLeft {
                port,
                browser_request_id: 3,
            },
        ] = answered[..]
        else {
            panic!("the answer, alone: {answered:?}");
        };
        assert_eq!(port, unknown);
        // The other port's lane is as it was.
        let _ = two;
        first
            .post_from_bridge(posted("still", Vec::new()))
            .ok()
            .unwrap();
        assert_eq!(lanes(&bridge), [Some(4)]);
    }

    #[test]
    fn port_closed_before_import_keeps_queued_messages() {
        let (bridge, _to_browser) = bridge();
        let id = PortId([6; 16]);
        bridge.expect(&[id]);
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("before-close", &[]),
        }));
        assert!(bridge.on_message(&RendererMsg::PortClosed {
            port: id,
            retire_epoch: 0,
        }));
        let page = bridge.import(id);
        assert!(page.is_peer_closed());
        assert_eq!(got(&page), ["before-close"]);
        // A second import finds nothing left.
        assert!(got(&bridge.import(id)).is_empty());
    }

    #[test]
    fn install_port_bridge_sets_codec_before_any_engine_starts() {
        let (to_browser_tx, to_browser_rx) = crossbeam_channel::unbounded();
        let to_browser: BrowserSender = to_browser_tx.into();
        let (_to_main, _to_compositor, from_browser) = crate::channel();
        let factory = crate::ScriptEngineFactory {
            engine: |_| panic!("no page engine should be created"),
            wasm_engine: None,
            worker_engine: None,
            message_codec: Some(|| Arc::new(Bytes)),
            set_default_locale: None,
        };
        crate::render_thread::install_port_bridge(&from_browser.scheduler, to_browser, factory);
        let bridge = from_browser
            .scheduler
            .port_bridge()
            .expect("bridge installed");
        let id = PortId([7; 16]);
        bridge.expect(&[id]);
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("early", &[]),
        }));
        let page = bridge.import(id);
        assert_eq!(got(&page), ["early"]);
        page.post_from_bridge(posted("reply", Vec::new()))
            .ok()
            .unwrap();
        let outgoing = sent(&to_browser_rx);
        assert!(matches!(
            outgoing.as_slice(),
            [RendererHostMsg::PostPortMessage { from, .. }] if *from == id
        ));
    }

    #[test]
    fn accept_bridges_immediately_and_closes_when_dropped() {
        let (bridge, to_browser) = bridge();
        let id = PortId([8; 16]);
        let page = bridge.accept(id);
        assert!(bridge.lock().arriving.is_empty());
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("first", &[]),
        }));
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("second", &[]),
        }));
        assert_eq!(got(&page), ["first", "second"]);
        drop(page);
        assert!(bridge.lock().bridged.is_empty());
        let outgoing = sent(&to_browser);
        assert!(matches!(
            outgoing.as_slice(),
            [RendererHostMsg::ClosePort { port }] if *port == id
        ));
    }

    #[test]
    fn boomerang_release_preserves_first_release_pending_messages() {
        let (bridge, to_browser) = bridge();
        let id = PortId([9; 16]);
        let first_end = bridge.accept(id);
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("m1", &[]),
        }));
        assert_eq!(bridge.export(first_end), id);
        // Port returns before first PortReleased and is immediately re-exported.
        let second_end = bridge.accept(id);
        // In-flight message arriving before second export and another arriving
        // after second export (while two releases are queued) both belong to
        // the first release (front of queue).
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("m2", &[]),
        }));
        assert_eq!(bridge.export(second_end), id);
        assert!(bridge.on_message(&RendererMsg::PortMessage {
            to: id,
            message: wire("m3", &[]),
        }));
        let _ = sent(&to_browser);
        assert!(bridge.on_message(&RendererMsg::PortReleased {
            port: id,
            browser_request_id: 1,
        }));
        let first_done = sent(&to_browser);
        let texts: Vec<_> = given_back(&first_done, id)
            .unwrap_or_else(|| panic!("expected m1, m2, m3 given back, got {first_done:?}"))
            .iter()
            .map(|m| String::from_utf8(m.message.data.to_vec()).unwrap())
            .collect();
        assert_eq!(texts, ["m1", "m2", "m3"]);
        assert!(bridge.on_message(&RendererMsg::PortReleased {
            port: id,
            browser_request_id: 1,
        }));
        let second_done = sent(&to_browser);
        assert_eq!(given_back(&second_done, id), Some(Vec::new()));
        assert!(bridge.lock().releasing.is_empty());
    }

    #[test]
    fn a_message_the_channel_refuses_goes_again_with_only_its_ports() {
        let port = PortId([4; 16]);
        let message = TransferableMessage {
            message: CloneableMessage {
                data: protocol::RelayBuffer::copy_from_slice(b"long"),
                ..Default::default()
            },
            ports: vec![port],
            internal_port_count: 1,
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
        let degraded = TransferableMessage {
            message: CloneableMessage::message_error(),
            ports: vec![port],
            internal_port_count: 1,
            ..Default::default()
        };
        assert_eq!(tried, [message.clone(), degraded]);
        // Sent, or the browser gone: once.
        for said in [Ok(()), Err(SendError::Gone)] {
            let mut tries = 0;
            let sent = send_or_degrade(message.clone(), |_| {
                tries += 1;
                said
            });
            assert_eq!((sent, tries), (said, 1));
        }
    }

    #[test]
    fn once_a_message_given_back_isnt_sent_the_ports_it_and_the_rest_ship_go_nowhere() {
        let shipping = |port: u8| wire("m", &[PortId([port; 16])]);
        let mut sent = Vec::new();
        let unsent = send_in_order(
            vec![shipping(1), shipping(2), wire("none", &[]), shipping(3)],
            |message| {
                sent.push(message);
                sent.len() < 2
            },
        );
        assert_eq!(sent, [shipping(1), shipping(2)]);
        assert_eq!(unsent, [PortId([2; 16]), PortId([3; 16])]);
        // One that ships none stops the rest as well.
        let mut tries = 0;
        let unsent = send_in_order(vec![wire("none", &[]), shipping(3)], |_| {
            tries += 1;
            false
        });
        assert_eq!((tries, unsent), (1, vec![PortId([3; 16])]));
        assert!(send_in_order(vec![shipping(1), shipping(2)], |_| true).is_empty());
    }

    #[test]
    fn what_a_message_writes_in_itself_and_its_objects_are_bounded_as_it_is_sent() {
        use protocol::renderer::{MAX_MESSAGE_INLINE_BYTES, MAX_MESSAGE_OBJECTS};
        let short = ipc::core::region::MIN_REGION_LEN - 1;
        let port = PortId([1; 16]);
        let buffers = |count: usize, len: usize, blob_type: usize| dom_api::TransferableMessage {
            array_buffers: vec![
                dom_api::TransferredArrayBuffer {
                    bytes: vec![0; len],
                    max_byte_length: None,
                };
                count
            ],
            blobs: vec![dom::BlobData::new(Vec::new(), "t".repeat(blob_type))],
            ports: vec![port],
            ..Default::default()
        };
        // Buffers shorter than a region, and a blob's type, together as
        // much as a message holds: sent.
        let fits = MAX_MESSAGE_INLINE_BYTES / short;
        let rest = MAX_MESSAGE_INLINE_BYTES - fits * short;
        let (wire, _) = to_protocol(buffers(fits, short, rest));
        assert!(!wire.message.locked_to_agent_cluster);
        assert_eq!(wire.inline_len(), MAX_MESSAGE_INLINE_BYTES);
        // A byte more is past it: degraded, its port kept.
        for over in [buffers(fits, short, rest + 1), buffers(fits + 1, short, 0)] {
            let (wire, _) = to_protocol(over);
            assert!(wire.message.locked_to_agent_cluster);
            assert!(wire.array_buffers.is_empty() && wire.message.blobs.is_empty());
            assert_eq!(wire.ports, [port]);
        }
        // As long as a region, they go in one or are pulled.
        let (wire, _) = to_protocol(buffers(fits + 1, short + 1, 0));
        assert!(!wire.message.locked_to_agent_cluster);
        assert_eq!(wire.inline_len(), 0);

        let objects = |ports: usize, canvases: usize| dom_api::TransferableMessage {
            offscreen_canvases: vec![
                dom_api::TransferredOffscreenCanvas {
                    width: 1,
                    height: 1,
                };
                canvases
            ],
            ports: vec![port; ports],
            ..Default::default()
        };
        let (wire, _) = to_protocol(objects(MAX_MESSAGE_OBJECTS - 1, 1));
        assert!(!wire.message.locked_to_agent_cluster);
        let (wire, _) = to_protocol(objects(MAX_MESSAGE_OBJECTS - 1, 2));
        assert!(wire.message.locked_to_agent_cluster);
        assert!(wire.offscreen_canvases.is_empty());
        assert_eq!(wire.ports.len(), MAX_MESSAGE_OBJECTS - 1);

        // Ports more than a message carries: closed, and none sent.
        let (bridge, to_browser) = bridge();
        let (wire, _) = bridge.to_wire(objects(MAX_MESSAGE_OBJECTS + 1, 0));
        assert!(wire.message.locked_to_agent_cluster);
        assert!(wire.ports.is_empty());
        assert_eq!(wire.internal_port_count, 0);
        let closed = sent(&to_browser);
        assert_eq!(closed.len(), MAX_MESSAGE_OBJECTS + 1);
        assert!(
            closed
                .iter()
                .all(|msg| matches!(msg, RendererHostMsg::ClosePort { port: of } if *of == port))
        );
        // As many as a message carries go with it.
        let (wire, _) = bridge.to_wire(objects(MAX_MESSAGE_OBJECTS, 0));
        assert!(!wire.message.locked_to_agent_cluster);
        assert_eq!(wire.ports.len(), MAX_MESSAGE_OBJECTS);
        assert!(sent(&to_browser).is_empty());
    }

    #[test]
    fn to_protocol_preserves_valid_resizable_and_degrades_over_limit() {
        let port = PortId([7; 16]);
        let ok = dom_api::TransferableMessage {
            data: vec![1, 2],
            array_buffers: vec![dom_api::TransferredArrayBuffer {
                bytes: vec![3, 4],
                max_byte_length: Some(64),
            }],
            image_bitmaps: vec![dom_api::TransferredImageBitmap {
                width: 1,
                height: 2,
                premultiplied: false,
                bytes: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }],
            offscreen_canvases: vec![dom_api::TransferredOffscreenCanvas {
                width: 300,
                height: 150,
            }],
            blobs: Vec::new(),
            ports: vec![port],
            internal_port_count: 0,
            locked_to_agent_cluster: false,
        };
        let (wire, guards) = to_protocol(ok.clone());
        assert!(guards.is_empty());
        assert!(wire.check());
        assert!(!wire.message.locked_to_agent_cluster);
        assert_eq!(from_protocol(wire, None), ok);

        let over = dom_api::TransferableMessage {
            data: vec![9, 9],
            array_buffers: vec![dom_api::TransferredArrayBuffer {
                bytes: Vec::new(),
                max_byte_length: Some(dom_api::MAX_RESIZABLE_ARRAY_BUFFER_BYTES + 1),
            }],
            ports: vec![port],
            ..Default::default()
        };
        let (degraded, _) = to_protocol(over);
        assert!(degraded.check());
        assert!(degraded.message.locked_to_agent_cluster);
        assert!(degraded.message.data.is_empty());
        assert!(degraded.array_buffers.is_empty());
        assert!(degraded.message.image_bitmaps.is_empty());
        assert!(degraded.offscreen_canvases.is_empty());
        assert_eq!(degraded.ports, vec![port]);

        // Contents of 1 GiB together cross; a byte more, and the receiver
        // has `messageerror`. (Zeroed: the pages are never touched.)
        let half = usize::try_from(protocol::renderer::MAX_MESSAGE_CONTENT_BYTES / 2).unwrap();
        let contents = |extra: usize| dom_api::TransferableMessage {
            data: vec![0; half],
            array_buffers: vec![dom_api::TransferredArrayBuffer::fixed(vec![
                0;
                half + extra
            ])],
            ports: vec![port],
            ..Default::default()
        };
        assert!(contents_within_limit(&contents(0)));
        assert!(!contents_within_limit(&contents(1)));
        let (degraded, _) = to_protocol(contents(1));
        assert!(degraded.check());
        assert!(degraded.message.locked_to_agent_cluster);
        assert!(degraded.message.data.is_empty() && degraded.array_buffers.is_empty());
        assert_eq!(degraded.ports, vec![port]);

        let bad_bitmap = dom_api::TransferableMessage {
            data: vec![7],
            image_bitmaps: vec![dom_api::TransferredImageBitmap {
                width: 2,
                height: 2,
                premultiplied: true,
                bytes: vec![0; 4],
            }],
            ports: vec![port],
            ..Default::default()
        };
        let (degraded_bmp, _) = to_protocol(bad_bitmap);
        assert!(degraded_bmp.check());
        assert!(degraded_bmp.message.locked_to_agent_cluster);
        assert!(degraded_bmp.message.image_bitmaps.is_empty());
        assert_eq!(degraded_bmp.ports, vec![port]);
    }

    #[test]
    fn port_bridge_blob_grant_lifecycle_on_closed_port_release_and_close() {
        use protocol::blob::{
            BlobDataWire, BlobHostRequest, MAX_BLOB_ITEMS, SerializedBlob, WireBlobId,
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let bridge = PortBridge::new(tx.into(), Arc::default());
        bridge.set_codec(Arc::new(Bytes));
        let host_msg = |raw_id: u64| TransferableMessage {
            message: CloneableMessage {
                blobs: vec![SerializedBlob {
                    size: 4,
                    content_type: "text/plain".to_owned(),
                    file: None,
                    data: BlobDataWire::Blob {
                        id: WireBlobId::Host(raw_id),
                        offset: 0,
                        len: 4,
                    },
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        // Inbound message for a closed/unknown port drops its host grant immediately.
        let unknown = PortId([1; 16]);
        bridge.on_port_message(unknown, host_msg(11));
        assert!(matches!(
            sent(&rx).as_slice(),
            [RendererHostMsg::Blob(BlobHostRequest::Drop {
                id: WireBlobId::Host(11)
            })]
        ));

        // Inbound message arriving while a port is releasing stays pinned until
        // PortReleaseDone is enqueued, followed in FIFO order by BlobHostRequest::Drop.
        let moving = PortId([2; 16]);
        let page = bridge.accept(moving);
        assert_eq!(bridge.export(page), moving);
        assert!(matches!(
            sent(&rx).as_slice(),
            [RendererHostMsg::ReleasePort { port }] if *port == moving
        ));
        bridge.on_port_message(moving, host_msg(22));
        assert!(
            sent(&rx).is_empty(),
            "grant must stay alive until release completes"
        );

        assert!(bridge.on_message(&RendererMsg::PortReleased {
            port: moving,
            browser_request_id: 1,
        }));
        let drained = sent(&rx);
        assert_eq!(drained.len(), 3);
        assert!(matches!(
            given_back(&drained[..2], moving).as_deref(),
            Some([TransferableMessage { message: CloneableMessage { blobs, .. }, .. }])
                if matches!(
                    blobs.as_slice(),
                    [SerializedBlob {
                        data: BlobDataWire::Blob { id: WireBlobId::Host(22), .. },
                        ..
                    }]
                )
        ));
        assert!(matches!(
            &drained[2],
            RendererHostMsg::Blob(BlobHostRequest::Drop {
                id: WireBlobId::Host(22)
            })
        ));

        // Exceeding MAX_BLOB_ITEMS degrades cleanly while preserving exported ports.
        let port = PortId([9; 16]);
        let too_many = dom_api::TransferableMessage {
            blobs: vec![dom::BlobData::new(Vec::new(), String::new()); MAX_BLOB_ITEMS + 1],
            ports: vec![port],
            ..Default::default()
        };
        let (degraded, guards) = to_protocol(too_many);
        assert!(guards.is_empty());
        assert!(degraded.message.locked_to_agent_cluster);
        assert!(degraded.message.blobs.is_empty());
        assert_eq!(degraded.ports, vec![port]);

        // Closing the bridge releases RendererBlobTransport so the channel disconnects.
        assert!(bridge.blob_transport().is_some());
        bridge.close();
        assert!(bridge.blob_transport().is_none());
        assert!(matches!(
            rx.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn internal_port_count_roundtrip_and_degraded_handling() {
        let p1 = PortId([1; 16]);
        let p2 = PortId([2; 16]);
        let valid = dom_api::TransferableMessage {
            data: b"ok".to_vec(),
            ports: vec![p1, p2],
            internal_port_count: 1,
            ..Default::default()
        };
        let (wire_msg, guards) = to_protocol(valid);
        assert!(guards.is_empty());
        assert!(wire_msg.check());
        assert!(!wire_msg.message.locked_to_agent_cluster);
        assert_eq!(wire_msg.internal_port_count, 1);
        let roundtripped = from_protocol(wire_msg, None);
        assert_eq!(roundtripped.ports, vec![p1, p2]);
        assert_eq!(roundtripped.internal_port_count, 1);

        // Degrading on payload limits preserves a valid `internal_port_count`
        // so `messageerror` still hides internal stream ports from `MessageEvent.ports`.
        let over_blobs = dom_api::TransferableMessage {
            blobs: vec![
                dom::BlobData::new(Vec::new(), String::new());
                protocol::blob::MAX_BLOB_ITEMS + 1
            ],
            ports: vec![p1, p2],
            internal_port_count: 1,
            ..Default::default()
        };
        let (degraded, _) = to_protocol(over_blobs);
        assert!(degraded.check());
        assert!(degraded.message.locked_to_agent_cluster);
        assert_eq!(degraded.ports, vec![p1, p2]);
        assert_eq!(degraded.internal_port_count, 1);

        // An out-of-range `internal_port_count` degrades safely to 0 so the wire
        // message remains valid rather than tripping the browser's bad-message check.
        let bad_count = dom_api::TransferableMessage {
            ports: vec![p1],
            internal_port_count: 2,
            ..Default::default()
        };
        let (degraded_bad, _) = to_protocol(bad_count);
        assert!(degraded_bad.check());
        assert!(degraded_bad.message.locked_to_agent_cluster);
        assert_eq!(degraded_bad.ports, vec![p1]);
        assert_eq!(degraded_bad.internal_port_count, 0);
    }

    #[test]
    fn export_stops_early_and_closes_peer_past_export_queue_limit() {
        let (to_browser_tx, to_browser) = crossbeam_channel::unbounded();
        // Room for two of 4 bytes, as the browser counts them.
        let one = wire_queue_size(&wire("aaaa", &[]));
        let bridge =
            PortBridge::with_export_queue_limit(to_browser_tx.into(), Arc::default(), 2 * one);
        bridge.set_codec(Arc::new(Bytes));

        // Pre-queue 4 messages of 4 bytes each, with a nested local port on
        // the overflowing 3rd message.
        let (stays, leaves) = PortEnd::pair();
        let (nested_stays, nested_leaves) = PortEnd::pair();
        let (skipped_stays, skipped_leaves) = PortEnd::pair();
        stays
            .post_from_bridge(posted("aaaa", Vec::new()))
            .ok()
            .unwrap();
        stays
            .post_from_bridge(posted("bbbb", Vec::new()))
            .ok()
            .unwrap();
        stays
            .post_from_bridge(posted("cccc", vec![nested_leaves]))
            .ok()
            .unwrap();
        stays
            .post_from_bridge(posted("dddd", vec![skipped_leaves]))
            .ok()
            .unwrap();

        let _exported = bridge.export(leaves);
        assert!(
            stays.is_peer_closed(),
            "local staying end must see peer closed immediately after early stop"
        );
        // The 4th message's nested port was dropped without encoding, closing its local peer.
        assert!(skipped_stays.is_peer_closed());
        drop(nested_stays);

        let msgs = sent(&to_browser);
        let posted_texts: Vec<String> = msgs
            .iter()
            .filter_map(|m| match m {
                RendererHostMsg::PostPortMessage { message, .. } => {
                    Some(String::from_utf8(message.message.data.to_vec()).unwrap())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            posted_texts,
            ["aaaa", "bbbb"],
            "only messages fitting within export_queue_limit may be sent: {msgs:?}"
        );
        let close_count = msgs
            .iter()
            .filter(|m| matches!(m, RendererHostMsg::ClosePort { .. }))
            .count();
        assert!(
            close_count >= 2,
            "both the overflowing nested port and the staying peer must send ClosePort: {msgs:?}"
        );

        // Live sends after export (not pre-queued) are NOT capped by `export_queue_limit`.
        let (live_stays, live_leaves) = PortEnd::pair();
        let _live = bridge.export(live_leaves);
        let _ = sent(&to_browser);
        for chunk in ["1111", "2222", "3333", "4444"] {
            live_stays
                .post_from_bridge(posted(chunk, Vec::new()))
                .ok()
                .unwrap();
        }
        assert!(!live_stays.is_peer_closed());
        let live_sent: Vec<String> = sent(&to_browser)
            .into_iter()
            .filter_map(|m| match m {
                RendererHostMsg::PostPortMessage { message, .. } => {
                    Some(String::from_utf8(message.message.data.to_vec()).unwrap())
                }
                _ => None,
            })
            .collect();
        assert_eq!(live_sent, ["1111", "2222", "3333", "4444"]);
    }

    #[test]
    fn export_counts_what_the_browser_will_hold_and_lets_a_message_alone_go() {
        let pre_queued_and_exported = |limit: usize, texts: &[String]| {
            let (to_browser_tx, to_browser) = crossbeam_channel::unbounded();
            let bridge =
                PortBridge::with_export_queue_limit(to_browser_tx.into(), Arc::default(), limit);
            bridge.set_codec(Arc::new(Bytes));
            let (stays, leaves) = PortEnd::pair();
            for text in texts {
                stays
                    .post_from_bridge(posted(text, Vec::new()))
                    .ok()
                    .unwrap();
            }
            let _exported = bridge.export(leaves);
            let lens: Vec<usize> = sent(&to_browser)
                .into_iter()
                .filter_map(|m| match m {
                    RendererHostMsg::PostPortMessage { message, .. } => {
                        Some(message.message.data.len())
                    }
                    _ => None,
                })
                .collect();
            (lens, stays.is_peer_closed())
        };
        let one = wire_queue_size(&wire("aaaa", &[]));
        // A blob counts as itself, its type and its bytes in the message.
        let mut with_blob = wire("", &[]);
        with_blob
            .message
            .blobs
            .push(protocol::blob::SerializedBlob {
                size: 3,
                content_type: "t".to_owned(),
                file: None,
                data: protocol::blob::BlobDataWire::Data(protocol::BigBuffer::copy_from_slice(
                    b"abc",
                )),
            });
        assert_eq!(
            wire_queue_size(&with_blob),
            wire_queue_size(&wire("", &[]))
                + std::mem::size_of::<protocol::blob::SerializedBlob>()
                + 4
        );
        let short = "a".repeat(4);
        // Bytes as long as a region: the browser won't hold them (they go
        // in a region, or are pulled), so the message counts as itself.
        let long = "b".repeat(ipc::core::region::MIN_REGION_LEN);
        assert_eq!(
            wire_queue_size(&wire(&long, &[])),
            wire_queue_size(&wire("", &[]))
        );
        assert_eq!(
            pre_queued_and_exported(2 * one, &[long.clone(), short.clone(), short.clone()]),
            (vec![long.len(), 4], true)
        );
        // Bytes a little shorter are in the message, and count.
        let shorter = "c".repeat(ipc::core::region::MIN_REGION_LEN - 1);
        assert_eq!(
            pre_queued_and_exported(2 * one, &[shorter.clone(), short.clone()]),
            (vec![shorter.len()], true)
        );
        // A message alone goes past the limit; the one after it doesn't.
        assert_eq!(
            pre_queued_and_exported(1, &[short.clone(), short.clone()]),
            (vec![4], true)
        );
        assert_eq!(
            pre_queued_and_exported(2 * one, &[short.clone(), short]),
            (vec![4, 4], false)
        );
    }

    #[test]
    fn port_closed_retire_epoch_waits_for_main_and_worker_barrier_and_coalesces() {
        let (to_browser_tx, to_browser) = crossbeam_channel::unbounded();
        let (_to_main, _to_compositor, from_browser) = crate::channel();
        let scheduler = Arc::clone(&from_browser.scheduler);
        let bridge = PortBridge::new(to_browser_tx.into(), scheduler.request_ids());
        bridge.set_codec(Arc::new(Bytes));
        scheduler.set_port_bridge(Arc::clone(&bridge));

        let worker_token = protocol::WorkerToken::Dedicated(
            protocol::DedicatedWorkerToken::parse("00000000000000000000000000000011").unwrap(),
        );
        let worker_tasks = Arc::new(crate::worker_thread::WorkerScheduler::default());
        scheduler.add_worker_route(worker_token, Arc::clone(&worker_tasks));

        // Two retired `PortClosed` arrive while neither main thread nor worker
        // thread has processed its barrier task yet.
        assert!(bridge.on_message(&RendererMsg::PortClosed {
            port: PortId([1; 16]),
            retire_epoch: 3,
        }));
        assert!(bridge.on_message(&RendererMsg::PortClosed {
            port: PortId([2; 16]),
            retire_epoch: 5,
        }));
        assert!(
            sent(&to_browser).is_empty(),
            "AckPortEpoch must wait until both main and worker cross the barrier"
        );

        // Main thread finishes its barrier task first -> still waiting on worker.
        let main_task = scheduler
            .try_next(crate::task_queue::TaskQueues::ALL)
            .expect("main thread barrier task queued");
        drop(main_task);
        assert!(
            sent(&to_browser).is_empty(),
            "AckPortEpoch must still wait for the active worker thread"
        );

        // Worker finishes wave 1 -> sends AckPortEpoch(3) and dispatches wave 2 (epoch 5).
        let worker_task = worker_tasks
            .try_next(|_| true)
            .expect("worker barrier task queued");
        drop(worker_task);
        let wave1 = sent(&to_browser);
        assert!(
            matches!(wave1.as_slice(), [RendererHostMsg::AckPortEpoch(3)]),
            "expected AckPortEpoch(3), got {wave1:?}"
        );

        // Wave 2 completes after both main and worker drain it -> sends AckPortEpoch(5).
        drop(
            scheduler
                .try_next(crate::task_queue::TaskQueues::ALL)
                .expect("wave 2 main barrier task"),
        );
        assert!(sent(&to_browser).is_empty());
        drop(
            worker_tasks
                .try_next(|_| true)
                .expect("wave 2 worker barrier task"),
        );
        let wave2 = sent(&to_browser);
        assert!(
            matches!(wave2.as_slice(), [RendererHostMsg::AckPortEpoch(5)]),
            "expected AckPortEpoch(5), got {wave2:?}"
        );

        // `PortClosed` with non-zero `retire_epoch` also cleans up any orphaned
        // `releasing` entry and closes nested ports held inside it.
        let orphan = PortId([9; 16]);
        let nested = PortId([10; 16]);
        bridge
            .lock()
            .releasing
            .entry(orphan)
            .or_default()
            .push_back(vec![(wire("orphaned", &[nested]), Vec::new())]);
        assert!(bridge.on_message(&RendererMsg::PortClosed {
            port: orphan,
            retire_epoch: 7,
        }));
        assert!(!bridge.lock().releasing.contains_key(&orphan));
        let orphan_close = sent(&to_browser);
        assert!(
            matches!(
                orphan_close.as_slice(),
                [RendererHostMsg::ClosePort { port }] if *port == nested
            ),
            "expected ClosePort(nested), got {orphan_close:?}"
        );
        drop(
            scheduler
                .try_next(crate::task_queue::TaskQueues::ALL)
                .expect("wave 3 main"),
        );
        drop(worker_tasks.try_next(|_| true).expect("wave 3 worker"));
        let wave3 = sent(&to_browser);
        assert!(
            matches!(wave3.as_slice(), [RendererHostMsg::AckPortEpoch(7)]),
            "expected AckPortEpoch(7), got {wave3:?}"
        );

        scheduler.remove_worker_route(worker_token);
    }
}
