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

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use dom::{PortEnd, RemoteBlob};
use dom_api::{MessageCodec, PortId};
use protocol::control_channel::BrowserSender;
use protocol::renderer::{RendererHostMsg, RendererMsg, TransferableMessage};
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
    ports: Mutex<Ports>,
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
/// If a legitimate sender exceeds any cross-process transfer limit (resizable
/// buffers, `ImageBitmap` pixels, `OffscreenCanvas` bounds, or serialized blob
/// count/inline-byte limits), strips the payload and marks the message
/// `locked_to_agent_cluster` so the receiver fires `messageerror` without
/// terminating the sender as a bad message (exported ports stay attached so
/// the browser router accounts for them cleanly).
pub(crate) fn to_protocol(message: dom_api::TransferableMessage) -> GuardedWireMessage {
    let degraded = |ports: Vec<protocol::PortId>, count: u32| {
        let internal_port_count = degraded_internal_port_count(count, ports.len());
        (
            TransferableMessage {
                ports,
                internal_port_count,
                locked_to_agent_cluster: true,
                ..Default::default()
            },
            Vec::new(),
        )
    };
    if !usize::try_from(message.internal_port_count).is_ok_and(|n| n <= message.ports.len())
        || !dom_api::resizable_buffers_within_limit(&message.array_buffers)
        || !dom_api::image_bitmaps_within_limit(&message.image_bitmaps)
        || !dom_api::offscreen_canvases_within_limit(&message.offscreen_canvases)
    {
        return degraded(message.ports, message.internal_port_count);
    }
    let Some((blobs, guards)) = crate::blob::to_serialized_blobs(&message.blobs) else {
        return degraded(message.ports, message.internal_port_count);
    };
    (
        TransferableMessage {
            data: message.data.into(),
            array_buffers: message
                .array_buffers
                .into_iter()
                .map(|buffer| protocol::renderer::TransferredArrayBuffer {
                    data: buffer.bytes.into(),
                    max_byte_length: buffer.max_byte_length,
                })
                .collect(),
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
            offscreen_canvases: message
                .offscreen_canvases
                .into_iter()
                .map(|canvas| protocol::renderer::TransferredOffscreenCanvas {
                    width: canvas.width,
                    height: canvas.height,
                })
                .collect(),
            blobs,
            resolved_blobs_token: None,
            ports: message.ports,
            internal_port_count: message.internal_port_count,
            locked_to_agent_cluster: message.locked_to_agent_cluster,
        },
        guards,
    )
}

/// A message from the channel, for the engine, immediately adopting any
/// browser-exported blob capability grants against `transport`.
pub(crate) fn from_protocol(
    message: TransferableMessage,
    transport: Option<&Arc<RendererBlobTransport>>,
) -> dom_api::TransferableMessage {
    dom_api::TransferableMessage {
        data: message.data.to_vec(),
        array_buffers: message
            .array_buffers
            .into_iter()
            .map(|buffer| dom_api::TransferredArrayBuffer {
                bytes: buffer.data.to_vec(),
                max_byte_length: buffer.max_byte_length,
            })
            .collect(),
        image_bitmaps: message
            .image_bitmaps
            .into_iter()
            .map(|bitmap| dom_api::TransferredImageBitmap {
                width: bitmap.width,
                height: bitmap.height,
                premultiplied: bitmap.premultiplied,
                bytes: bitmap.data.to_vec(),
            })
            .collect(),
        offscreen_canvases: message
            .offscreen_canvases
            .into_iter()
            .map(|canvas| dom_api::TransferredOffscreenCanvas {
                width: canvas.width,
                height: canvas.height,
            })
            .collect(),
        blobs: crate::blob::from_serialized_blobs(transport, message.blobs),
        ports: message.ports,
        internal_port_count: message.internal_port_count,
        locked_to_agent_cluster: message.locked_to_agent_cluster,
    }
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
        let blobs = Arc::new(RendererBlobTransport::new(to_browser.clone(), request_ids));
        Arc::new_cyclic(|this| Self {
            to_browser: Mutex::new(Some(to_browser)),
            blobs: Mutex::new(Some(blobs)),
            codec: OnceLock::new(),
            ports: Mutex::new(Ports::default()),
            this: this.clone(),
            #[cfg(test)]
            sent_in: Mutex::new(Vec::new()),
        })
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
        self.send_in_lane(msg, None);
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

    fn send_in_lane(&self, msg: RendererHostMsg, lane: Option<u32>) {
        #[cfg(test)]
        if matches!(msg, RendererHostMsg::PostPortMessage { .. }) {
            self.sent_in.lock().unwrap().push(lane);
        }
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
            let _ = to_browser.send_in_lane(msg, lane);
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
        let Some(bridged) = self.lock().bridged.get(&id).cloned() else {
            return;
        };
        if !self.flush_bridged(id, &bridged) {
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

    /// `flush`'s sending. Whether the port here is closed: seen before
    /// what was posted is taken, so everything it posted has been sent.
    fn flush_bridged(&self, id: PortId, bridged: &Bridged) -> bool {
        let Some(codec) = self.codec.get() else {
            return false;
        };
        let _sending = bridged
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let closed = bridged.end.is_peer_closed();
        for message in bridged.end.drain() {
            let (message, guards) = to_protocol(codec.encode(message, self));
            let lane = bridged.lane.lock().unwrap_or_else(PoisonError::into_inner);
            self.send_in_lane(
                RendererHostMsg::PostPortMessage { from: id, message },
                *lane,
            );
            drop(lane);
            // Drop blob keep-alive guards strictly after enqueueing on the
            // ordered browser channel so any `BlobHostRequest::Drop` follows.
            drop(guards);
        }
        closed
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
            RendererMsg::PortClosed { port } => {
                let bridged = self.lock().bridged.remove(port);
                // Dropping the bridge's end marks the peer closed while
                // keeping any messages already queued on an `arriving` page
                // end until `import()` takes it.
                drop(bridged);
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
                    let (messages, guards): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
                    if let Some(answer) = answer {
                        let port = *port;
                        answer.respond(|_| RendererHostMsg::PortReleaseDone {
                            port,
                            pending: messages,
                        });
                    }
                    // Drop adopted/outgoing blob guards only after the browser
                    // release message is queued so host refs stay live until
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
                    crate::blob::adopt_wire_blob_guards(transport.as_ref(), &message.blobs);
                pending.push((message, guards));
                return;
            }
        }
        let bridged = self.lock().bridged.get(&to).cloned();
        let (Some(bridged), Some(codec)) = (bridged, self.codec.get()) else {
            // No such port here (closed as the message was on its way):
            // the ports and browser blob grants it ships are nobody's.
            crate::blob::drop_unadopted_blobs(transport.as_ref(), &message.blobs);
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
            self.flush_bridged(id, &bridged);
            let pending: Vec<_> = match self.codec.get() {
                Some(codec) => end
                    .drain()
                    .into_iter()
                    .map(|message| to_protocol(codec.encode(message, self)))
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
        // What was posted to it before it left.
        self.flush(peer);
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
            data: protocol::RelayBuffer::copy_from_slice(text.as_bytes()),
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
        assert!(bridge.on_message(&RendererMsg::PortClosed { port: peer }));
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
        let [RendererHostMsg::PortReleaseDone { port, pending }] = &after[..] else {
            panic!("what it had: {after:?}");
        };
        assert_eq!(*port, id);
        assert_eq!(
            *pending,
            [wire("untaken", &[]), wire("crossed", &[PortId([8; 16])])]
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
        assert!(bridge.on_message(&RendererMsg::PortClosed { port: id }));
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
        match first_done.as_slice() {
            [RendererHostMsg::PortReleaseDone { port, pending }] if *port == id => {
                let texts: Vec<_> = pending
                    .iter()
                    .map(|m| String::from_utf8(m.data.to_vec()).unwrap())
                    .collect();
                assert_eq!(texts, ["m1", "m2", "m3"]);
            }
            other => panic!("expected first PortReleaseDone with [m1, m2, m3], got {other:?}"),
        }
        assert!(bridge.on_message(&RendererMsg::PortReleased {
            port: id,
            browser_request_id: 1,
        }));
        let second_done = sent(&to_browser);
        assert!(matches!(
            second_done.as_slice(),
            [RendererHostMsg::PortReleaseDone { port, pending }] if *port == id && pending.is_empty()
        ));
        assert!(bridge.lock().releasing.is_empty());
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
        assert!(!wire.locked_to_agent_cluster);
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
        assert!(degraded.locked_to_agent_cluster);
        assert!(degraded.data.is_empty());
        assert!(degraded.array_buffers.is_empty());
        assert!(degraded.image_bitmaps.is_empty());
        assert!(degraded.offscreen_canvases.is_empty());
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
        assert!(degraded_bmp.locked_to_agent_cluster);
        assert!(degraded_bmp.image_bitmaps.is_empty());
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
        assert_eq!(drained.len(), 2);
        assert!(matches!(
            &drained[0],
            RendererHostMsg::PortReleaseDone { port, pending }
                if *port == moving
                    && matches!(
                        pending.as_slice(),
                        [TransferableMessage { blobs, .. }]
                            if matches!(
                                blobs.as_slice(),
                                [SerializedBlob {
                                    data: BlobDataWire::Blob { id: WireBlobId::Host(22), .. },
                                    ..
                                }]
                            )
                    )
        ));
        assert!(matches!(
            &drained[1],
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
        assert!(degraded.locked_to_agent_cluster);
        assert!(degraded.blobs.is_empty());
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
        assert!(!wire_msg.locked_to_agent_cluster);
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
        assert!(degraded.locked_to_agent_cluster);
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
        assert!(degraded_bad.locked_to_agent_cluster);
        assert_eq!(degraded_bad.ports, vec![p1]);
        assert_eq!(degraded_bad.internal_port_count, 0);
    }
}
