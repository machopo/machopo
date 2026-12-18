//! Messages from other renderers (a window's `postMessage`, a port's, a
//! `BroadcastChannel`'s) whose contents come after them: the browser had no region free for
//! them as it handed them on, and names each by a number instead
//! (`RelayBuffer::pending`), which a `RendererMsg::RelayContent` follows
//! with a pipe of it, or none (it won't come: `messageerror`). This holds
//! such a message where it arrives, on the IO thread, reads each pipe
//! there as it fills, and hands the message on once all its contents
//! came, as if they had come in it: the threads that take it see nothing
//! new, and a busy main thread doesn't hold the pipes up. What comes
//! after it for the same window, port or channel (or for a port it ships)
//! is held behind it, in order; for another, it isn't. Chromium has
//! nothing like it: its messages come whole.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use ipc::data_pipe::{Consumer, Read, ReadInto};
use protocol::broadcast_channel::BroadcastChannelEvent;
use protocol::renderer::{CloneableMessage, RendererMsg, Routed, TransferableMessage};
use protocol::{LocalFrameToken, PortId, RelayBuffer};

/// The messages held for their contents, and those held behind them.
#[derive(Default)]
pub(crate) struct RelayCollector {
    /// Locked, though one thread takes it (the IO thread, which reads the
    /// channel and writes what comes into the pipes): a pipe tells that
    /// it is readable from inside `ipc`, not through a message's delivery.
    /// Handed on in order by that one thread: what is released is routed
    /// after the lock, by whichever call released it.
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The messages held, by the order they came in.
    held: BTreeMap<u64, Held>,
    /// For each destination, the messages held for it, in order.
    waiting: HashMap<Destination, VecDeque<u64>>,
    /// The contents to come, by the browser's number.
    to_come: HashMap<u64, ToCome>,
    next: u64,
    /// The renderer ends: nothing is held from now on.
    closed: bool,
}

/// What a message is for, which what comes after it for the same keeps
/// the order of.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Destination {
    Window(LocalFrameToken),
    Port(PortId),
    /// One of this renderer's `BroadcastChannel`s (its number, which is
    /// the renderer's, whichever thread it is on).
    Channel(u64),
    /// What a `BroadcastChannel` message of this renderer's own leaves its
    /// channels here (`local_token`): let go of after they have it.
    Attachment(u64),
}

struct Held {
    local_root: Option<LocalFrameToken>,
    msg: RendererMsg,
    destinations: Vec<Destination>,
    /// How many of its contents are still to come.
    missing: usize,
    /// One of its contents won't come.
    failed: bool,
}

struct ToCome {
    /// The message it is of.
    held: u64,
    /// Which of its contents (`TransferableMessage::contents`, or
    /// `CloneableMessage::contents`).
    index: usize,
    len: usize,
    reading: Option<Reading>,
}

struct Reading {
    pipe: Consumer,
    bytes: Vec<u8>,
}

/// What reading a content's pipe until it is empty came to.
enum Drained {
    Pending,
    Whole(Vec<u8>),
    Failed,
}

impl RelayCollector {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What becomes of `msg`, a message the browser sent (not a
    /// `RelayContent`): itself, to hand on now, or none (held).
    pub(crate) fn on_message(
        &self,
        local_root: Option<LocalFrameToken>,
        mut msg: RendererMsg,
    ) -> Option<Routed<RendererMsg>> {
        let destinations = destinations(&msg);
        if destinations.is_empty() {
            return Some(Routed { local_root, msg });
        }
        let mut state = self.state();
        let to_come = message_mut(&mut msg)
            .map(|message| message.to_come())
            .unwrap_or_default();
        let behind = destinations
            .iter()
            .any(|destination| state.waiting.contains_key(destination));
        if state.closed || (to_come.is_empty() && !behind) {
            drop(state);
            // The renderer ends: what is to come won't.
            if !to_come.is_empty()
                && let Some(message) = message_mut(&mut msg)
            {
                message.fail();
            }
            return Some(Routed { local_root, msg });
        }
        // The browser gives each number once.
        let failed = to_come.iter().enumerate().any(|(i, (_, id, _))| {
            state.to_come.contains_key(id)
                || to_come
                    .get(..i)
                    .is_some_and(|before| before.iter().any(|(_, other, _)| other == id))
        });
        if failed && !behind {
            drop(state);
            if let Some(message) = message_mut(&mut msg) {
                message.fail();
            }
            return Some(Routed { local_root, msg });
        }
        let held = state.next;
        // One a message: never more than `u64::MAX` of them.
        state.next = held.saturating_add(1);
        for &(index, id, len) in &to_come {
            if failed {
                break;
            }
            state.to_come.insert(
                id,
                ToCome {
                    held,
                    index,
                    len,
                    reading: None,
                },
            );
        }
        for &destination in &destinations {
            state
                .waiting
                .entry(destination)
                .or_default()
                .push_back(held);
        }
        state.held.insert(
            held,
            Held {
                local_root,
                msg,
                destinations,
                missing: to_come.len(),
                failed,
            },
        );
        None
    }

    /// Content `id` comes by `pipe`: watched by `on_readable`, which is
    /// called (on the thread that writes the pipe) each time more of it
    /// can be read, and is to call [`read`](Self::read). What to hand on
    /// now.
    pub(crate) fn start(
        &self,
        id: u64,
        mut pipe: Consumer,
        on_readable: impl Fn() + Send + Sync + 'static,
    ) -> Vec<Routed<RendererMsg>> {
        // Watched before it is in: a pipe readable already calls at once,
        // which mustn't find the state locked (it finds nothing to read);
        // the read below takes what came, and asks for the next call.
        pipe.watch(on_readable);
        let mut state = self.state();
        let Some(to_come) = state.to_come.get_mut(&id) else {
            // Its message was let go of (failed, or the renderer ends):
            // its sender stops as it finds the pipe gone.
            drop(state);
            drop(pipe);
            return Vec::new();
        };
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(to_come.len).is_err() {
            drop(state);
            drop(pipe);
            return self.failed(id);
        }
        to_come.reading = Some(Reading { pipe, bytes });
        self.read_locked(state, id)
    }

    /// Reads what came of content `id`'s pipe: what to hand on now.
    pub(crate) fn read(&self, id: u64) -> Vec<Routed<RendererMsg>> {
        self.read_locked(self.state(), id)
    }

    /// Content `id` won't come: its message fires `messageerror`. What to
    /// hand on now.
    pub(crate) fn failed(&self, id: u64) -> Vec<Routed<RendererMsg>> {
        let mut state = self.state();
        let Some(to_come) = state.to_come.remove(&id) else {
            return Vec::new();
        };
        if let Some(held) = state.held.get_mut(&to_come.held) {
            held.failed = true;
        }
        let (released, let_go) = release(&mut state);
        drop(state);
        drop(let_go);
        released
    }

    fn read_locked(&self, mut state: MutexGuard<'_, State>, id: u64) -> Vec<Routed<RendererMsg>> {
        let Some(to_come) = state.to_come.get_mut(&id) else {
            return Vec::new();
        };
        let Some(reading) = to_come.reading.as_mut() else {
            return Vec::new();
        };
        let drained = drain(reading, to_come.len);
        let (held, index) = (to_come.held, to_come.index);
        match drained {
            Drained::Pending => Vec::new(),
            Drained::Failed => {
                drop(state);
                self.failed(id)
            }
            Drained::Whole(bytes) => {
                let to_come = state.to_come.remove(&id);
                if let Some(held) = state.held.get_mut(&held) {
                    if let Some(content) =
                        message_mut(&mut held.msg).and_then(|message| message.content_mut(index))
                    {
                        *content = RelayBuffer::from(bytes);
                    }
                    held.missing = held.missing.saturating_sub(1);
                }
                let (released, let_go) = release(&mut state);
                drop(state);
                // Its pipe, read to its end, tells its writer it is done.
                drop(to_come);
                drop(let_go);
                released
            }
        }
    }

    /// Lets go of every message held, and of each to come: no one is to
    /// be handed one (the renderer ends). Their pipes tell their writers
    /// they went.
    pub(crate) fn close(&self) {
        let (held, to_come) = {
            let mut state = self.state();
            state.closed = true;
            state.waiting.clear();
            (
                std::mem::take(&mut state.held),
                std::mem::take(&mut state.to_come),
            )
        };
        drop(held);
        drop(to_come);
    }

    #[cfg(test)]
    fn held_for_testing(&self) -> usize {
        self.state().held.len()
    }
}

/// What `msg` is for, if it is a message a held one keeps the order of:
/// a window's message, a port's message, close, release or lane, a
/// `BroadcastChannel`'s message or the release of what one of this
/// renderer's own leaves. A message's ports are among them: what comes for
/// one is held behind the message that ships it, as the bridge learns of
/// the port from it. So is what a message of this renderer's own leaves:
/// let go of before its channels here have it, they'd have nothing.
fn destinations(msg: &RendererMsg) -> Vec<Destination> {
    let (first, message) = match msg {
        RendererMsg::PostMessageEvent {
            target, message, ..
        } => (Destination::Window(*target), Some(message)),
        RendererMsg::PortMessage { to, message } => (Destination::Port(*to), Some(message)),
        RendererMsg::PortClosed { port, .. }
        | RendererMsg::PortReleased { port, .. }
        | RendererMsg::PortLane { port, .. } => (Destination::Port(*port), None),
        RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
            targets,
            local_token,
            ..
        }) => {
            return targets
                .iter()
                .map(|target| Destination::Channel(target.channel_id))
                .chain(local_token.map(Destination::Attachment))
                .collect();
        }
        RendererMsg::BroadcastChannel(BroadcastChannelEvent::ReleaseLocalAttachment {
            local_token,
        }) => return vec![Destination::Attachment(*local_token)],
        _ => return Vec::new(),
    };
    std::iter::once(first)
        .chain(
            message
                .into_iter()
                .flat_map(|message| message.ports.iter().copied().map(Destination::Port)),
        )
        .collect()
}

/// A message whose contents may come after it.
enum MessageMut<'a> {
    Transferable(&'a mut TransferableMessage),
    Cloneable(&'a mut CloneableMessage),
}

impl<'a> MessageMut<'a> {
    /// Its contents to come: which, the browser's number, how long.
    fn to_come(&self) -> Vec<(usize, u64, usize)> {
        let to_come = |(index, content): (usize, &RelayBuffer)| {
            content.pending().map(|id| (index, id, content.len()))
        };
        match self {
            Self::Transferable(message) => {
                message.contents().enumerate().filter_map(to_come).collect()
            }
            Self::Cloneable(message) => {
                message.contents().enumerate().filter_map(to_come).collect()
            }
        }
    }

    fn content_mut(self, index: usize) -> Option<&'a mut RelayBuffer> {
        match self {
            Self::Transferable(message) => message.contents_mut().nth(index),
            Self::Cloneable(message) => message.contents_mut().nth(index),
        }
    }

    /// Its contents won't all come: as one that can't cross (as its
    /// sender sends one past a limit), which fires `messageerror`. Its
    /// ports and blobs stay: the bridge and the blob transport take them
    /// as for any message, and let go of them.
    fn fail(self) {
        let message = match self {
            Self::Transferable(message) => {
                message.array_buffers.clear();
                message.offscreen_canvases.clear();
                &mut message.message
            }
            Self::Cloneable(message) => message,
        };
        message.data = RelayBuffer::default();
        message.image_bitmaps.clear();
        message.locked_to_agent_cluster = true;
    }
}

fn message_mut(msg: &mut RendererMsg) -> Option<MessageMut<'_>> {
    match msg {
        RendererMsg::PostMessageEvent { message, .. }
        | RendererMsg::PortMessage { message, .. } => Some(MessageMut::Transferable(message)),
        RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
            message: Some(message),
            ..
        }) => Some(MessageMut::Cloneable(message)),
        _ => None,
    }
}

/// Reads `reading`'s pipe until it is empty or over, straight onto the
/// end of its bytes. `len` long, no longer or shorter.
fn drain(reading: &mut Reading, len: usize) -> Drained {
    loop {
        // Never longer than `len`.
        let room = len.saturating_sub(reading.bytes.len());
        let read = if room == 0 {
            // All of it: one byte more is one too many.
            match reading.pipe.read(1) {
                Read::Data(_) => return Drained::Failed,
                Read::Empty => Ok(ReadInto::Empty),
                Read::Done => Ok(ReadInto::Done),
            }
        } else {
            reading.pipe.read_into(&mut reading.bytes, room)
        };
        match read {
            Ok(ReadInto::Data(_)) => {}
            Ok(ReadInto::Empty) => return Drained::Pending,
            Ok(ReadInto::Done) if reading.bytes.len() == len => {
                return Drained::Whole(std::mem::take(&mut reading.bytes));
            }
            // Over before all of it came: its sender went.
            Ok(ReadInto::Done) | Err(_) => return Drained::Failed,
        }
    }
}

/// Takes out the messages that may go: each whose contents all came (or
/// one of which won't) and that is first for each of its destinations, in
/// the order they came; and those each lets go of, a failed one's
/// contents still to come, to drop after the lock.
fn release(state: &mut State) -> (Vec<Routed<RendererMsg>>, Vec<ToCome>) {
    let mut released = Vec::new();
    let mut let_go = Vec::new();
    loop {
        let ready = state.held.iter().find_map(|(&id, held)| {
            let first = held.destinations.iter().all(|destination| {
                state
                    .waiting
                    .get(destination)
                    .and_then(VecDeque::front)
                    .is_none_or(|&front| front == id)
            });
            (first && (held.missing == 0 || held.failed)).then_some(id)
        });
        let Some(id) = ready else {
            return (released, let_go);
        };
        let Some(mut held) = state.held.remove(&id) else {
            return (released, let_go);
        };
        for destination in &held.destinations {
            if let Some(waiting) = state.waiting.get_mut(destination) {
                waiting.retain(|&waiter| waiter != id);
                if waiting.is_empty() {
                    state.waiting.remove(destination);
                }
            }
        }
        if held.failed {
            let_go.extend(
                state
                    .to_come
                    .extract_if(|_, to_come| to_come.held == id)
                    .map(|(_, to_come)| to_come),
            );
            if let Some(message) = message_mut(&mut held.msg) {
                message.fail();
            }
        }
        released.push(Routed {
            local_root: held.local_root,
            msg: held.msg,
        });
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use ipc::data_pipe::{self, Producer};
    use protocol::renderer::TransferredArrayBuffer;

    use super::*;

    fn window(n: u8) -> LocalFrameToken {
        LocalFrameToken([n; 16])
    }

    fn port(n: u64) -> PortId {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&n.to_le_bytes());
        PortId(id)
    }

    /// A content: here (`Ok`), or to come (`Err((id, len))`).
    type Content<'a> = Result<&'a [u8], (u64, u64)>;

    /// A message whose contents are `contents` (the first its data, the
    /// rest its `ArrayBuffer`s): each `Ok` here, each `Err((id, len))` to
    /// come.
    fn message(contents: &[Content<'_>], ports: &[u64]) -> TransferableMessage {
        let content = |content: &Content<'_>| match content {
            Ok(bytes) => RelayBuffer::copy_from_slice(bytes),
            Err((id, len)) => RelayBuffer::pending_for_testing(*id, *len),
        };
        let (data, buffers) = contents.split_first().expect("a serialization");
        TransferableMessage {
            message: CloneableMessage {
                data: content(data),
                ..Default::default()
            },
            array_buffers: buffers
                .iter()
                .map(|buffer| TransferredArrayBuffer {
                    data: content(buffer),
                    max_byte_length: None,
                })
                .collect(),
            ports: ports.iter().copied().map(port).collect(),
            ..Default::default()
        }
    }

    fn post(to: u8, message: TransferableMessage) -> RendererMsg {
        RendererMsg::PostMessageEvent {
            target: window(to),
            source: None,
            source_origin: protocol::BoundedUrl::try_new("https://a.test").unwrap(),
            target_origin: None,
            message,
        }
    }

    fn port_message(to: u64, message: TransferableMessage) -> RendererMsg {
        RendererMsg::PortMessage {
            to: port(to),
            message,
        }
    }

    /// A `BroadcastChannel`'s message for `channels`: another renderer's,
    /// whose contents are `contents` (its data, then each `ImageBitmap`'s,
    /// as in [`message`]), or this one's own (`Err` its `local_token`).
    fn broadcast(channels: &[u64], contents: Result<&[Content<'_>], u64>) -> RendererMsg {
        let (local_token, message) = match contents {
            Ok(contents) => {
                let message = message(contents, &[]);
                let bitmaps = message
                    .array_buffers
                    .into_iter()
                    .map(|buffer| protocol::renderer::TransferredImageBitmap {
                        width: 1,
                        height: 1,
                        premultiplied: true,
                        data: buffer.data,
                    })
                    .collect();
                (
                    None,
                    Some(CloneableMessage {
                        image_bitmaps: bitmaps,
                        ..message.message
                    }),
                )
            }
            Err(token) => (Some(token), None),
        };
        RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
            targets: protocol::BoundedVec::try_new(
                channels
                    .iter()
                    .map(|&channel_id| protocol::broadcast_channel::BroadcastTarget {
                        worker: None,
                        channel_id,
                    })
                    .collect(),
            )
            .unwrap(),
            origin: protocol::BoundedUrl::try_new("https://a.test").unwrap(),
            local_token,
            message,
        })
    }

    fn released_attachment(local_token: u64) -> RendererMsg {
        RendererMsg::BroadcastChannel(BroadcastChannelEvent::ReleaseLocalAttachment { local_token })
    }

    /// A content's pipe, with `bytes` in it.
    fn pipe(bytes: &[u8]) -> (Producer, Consumer) {
        let (mut producer, consumer) = data_pipe::create(64);
        if !bytes.is_empty() {
            producer.try_write(Bytes::copy_from_slice(bytes)).unwrap();
        }
        (producer, consumer)
    }

    /// Content `id` comes whole: `bytes`.
    fn comes(collector: &RelayCollector, id: u64, bytes: &[u8]) -> Vec<Routed<RendererMsg>> {
        let (producer, consumer) = pipe(bytes);
        drop(producer);
        collector.start(id, consumer, || {})
    }

    fn passes(collector: &RelayCollector, msg: RendererMsg) {
        assert!(
            collector.on_message(None, msg).is_some(),
            "handed on at once"
        );
    }

    fn held(collector: &RelayCollector, msg: RendererMsg) {
        assert!(collector.on_message(None, msg).is_none(), "held");
    }

    /// What `released` are, as (data, each `ArrayBuffer`, whether it
    /// fires `messageerror`) for a message's, or none for another's.
    #[expect(clippy::type_complexity, reason = "a test's summary")]
    fn contents(released: &[Routed<RendererMsg>]) -> Vec<Option<(Vec<u8>, Vec<Vec<u8>>, bool)>> {
        released
            .iter()
            .map(|routed| match &routed.msg {
                RendererMsg::PostMessageEvent { message, .. }
                | RendererMsg::PortMessage { message, .. } => Some((
                    message.message.data.to_vec(),
                    message
                        .array_buffers
                        .iter()
                        .map(|buffer| buffer.data.to_vec())
                        .collect(),
                    message.message.locked_to_agent_cluster,
                )),
                // A broadcast's bitmaps, in place of buffers.
                RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
                    message: Some(message),
                    ..
                }) => Some((
                    message.data.to_vec(),
                    message
                        .image_bitmaps
                        .iter()
                        .map(|bitmap| bitmap.data.to_vec())
                        .collect(),
                    message.locked_to_agent_cluster,
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_message_waits_for_its_contents_and_is_handed_on_whole() {
        let collector = RelayCollector::default();
        held(
            &collector,
            post(1, message(&[Err((0, 5)), Ok(b"kept"), Err((1, 3))], &[])),
        );
        assert!(comes(&collector, 0, b"hello").is_empty());
        let (mut producer, consumer) = pipe(b"ab");
        assert!(collector.start(1, consumer, || {}).is_empty());
        producer.try_write(Bytes::from_static(b"c")).unwrap();
        // All of it, but not its end yet.
        assert!(collector.read(1).is_empty());
        drop(producer);
        let released = collector.read(1);
        assert_eq!(
            contents(&released),
            [Some((
                b"hello".to_vec(),
                vec![b"kept".to_vec(), b"abc".to_vec()],
                false
            ))]
        );
        assert_eq!(collector.held_for_testing(), 0);
    }

    #[test]
    fn what_comes_after_for_the_same_window_or_port_waits_and_for_another_doesnt() {
        let collector = RelayCollector::default();
        held(&collector, post(1, message(&[Err((0, 1))], &[])));
        held(&collector, port_message(7, message(&[Err((1, 1))], &[])));
        held(&collector, post(1, message(&[Ok(b"after")], &[])));
        held(
            &collector,
            RendererMsg::PortClosed {
                port: port(7),
                retire_epoch: 0,
            },
        );
        passes(&collector, post(2, message(&[Ok(b"other")], &[])));
        passes(&collector, port_message(8, message(&[Ok(b"other")], &[])));
        // Each destination's in its own order: the port's first.
        let released = comes(&collector, 1, b"p");
        assert_eq!(
            contents(&released),
            [Some((b"p".to_vec(), vec![], false)), None]
        );
        assert!(matches!(released[1].msg, RendererMsg::PortClosed { .. }));
        let released = comes(&collector, 0, b"w");
        assert_eq!(
            contents(&released),
            [
                Some((b"w".to_vec(), vec![], false)),
                Some((b"after".to_vec(), vec![], false))
            ]
        );
        passes(&collector, post(1, message(&[Ok(b"later")], &[])));
    }

    #[test]
    fn a_broadcast_waits_for_its_contents_and_what_comes_after_for_its_channels_waits_behind_it() {
        let collector = RelayCollector::default();
        held(
            &collector,
            broadcast(&[3, 5], Ok(&[Err((0, 2)), Ok(b"px"), Err((1, 1))])),
        );
        // For one of its channels: held, this renderer's own too, and the
        // release of what that leaves behind it, which it needs.
        held(&collector, broadcast(&[5], Ok(&[Ok(b"after")])));
        held(&collector, broadcast(&[1, 3], Err(9)));
        held(&collector, released_attachment(9));
        // For another channel, or what another leaves: at once.
        passes(&collector, broadcast(&[4], Ok(&[Ok(b"other")])));
        passes(&collector, broadcast(&[4], Err(8)));
        passes(&collector, released_attachment(8));
        passes(&collector, post(1, message(&[Ok(b"a window's")], &[])));
        assert!(comes(&collector, 1, b"z").is_empty());
        let released = comes(&collector, 0, b"ab");
        assert_eq!(
            contents(&released),
            [
                Some((b"ab".to_vec(), vec![b"px".to_vec(), b"z".to_vec()], false)),
                Some((b"after".to_vec(), vec![], false)),
                None,
                None,
            ]
        );
        assert!(matches!(
            released[2].msg,
            RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
                local_token: Some(9),
                ..
            })
        ));
        assert!(matches!(
            released[3].msg,
            RendererMsg::BroadcastChannel(BroadcastChannelEvent::ReleaseLocalAttachment {
                local_token: 9
            })
        ));
        assert_eq!(collector.held_for_testing(), 0);

        // One whose content won't come: `messageerror`, its blobs kept for
        // the transport to let go of.
        let blob = protocol::blob::SerializedBlob {
            size: 1,
            content_type: String::new(),
            file: None,
            data: protocol::blob::BlobDataWire::Blob {
                id: protocol::blob::WireBlobId::Host(1),
                offset: 0,
                len: 1,
            },
        };
        let mut with_blob = broadcast(&[3], Ok(&[Err((2, 1)), Err((3, 4))]));
        if let RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
            message: Some(message),
            ..
        }) = &mut with_blob
        {
            message.blobs.push(blob.clone());
        }
        held(&collector, with_blob);
        let released = collector.failed(3);
        assert_eq!(contents(&released), [Some((Vec::new(), Vec::new(), true))]);
        assert!(matches!(
            &released[0].msg,
            RendererMsg::BroadcastChannel(BroadcastChannelEvent::Deliver {
                message: Some(message),
                ..
            }) if message.blobs == [blob]
        ));
    }

    #[test]
    fn what_comes_for_a_port_a_held_message_ships_waits_behind_it() {
        let collector = RelayCollector::default();
        held(&collector, post(1, message(&[Err((0, 1))], &[7])));
        held(&collector, port_message(7, message(&[Ok(b"to it")], &[8])));
        for msg in [
            RendererMsg::PortLane {
                port: port(7),
                lane: None,
                browser_request_id: 1,
            },
            RendererMsg::PortReleased {
                port: port(7),
                browser_request_id: 2,
            },
            // Shipped in turn by one held.
            port_message(8, message(&[Ok(b"to that")], &[])),
        ] {
            held(&collector, msg);
        }
        passes(
            &collector,
            RendererMsg::PortClosed {
                port: port(9),
                retire_epoch: 0,
            },
        );
        let released = comes(&collector, 0, b"w");
        assert_eq!(released.len(), 5);
        assert!(matches!(
            released[0].msg,
            RendererMsg::PostMessageEvent { .. }
        ));
        assert!(matches!(released[1].msg, RendererMsg::PortMessage { to, .. } if to == port(7)));
        assert!(matches!(released[2].msg, RendererMsg::PortLane { .. }));
        assert!(matches!(released[3].msg, RendererMsg::PortReleased { .. }));
        assert!(matches!(released[4].msg, RendererMsg::PortMessage { to, .. } if to == port(8)));
    }

    #[test]
    fn a_content_that_wont_come_or_comes_short_or_long_fires_messageerror() {
        let failed = Some((Vec::new(), Vec::new(), true));
        // None comes.
        let collector = RelayCollector::default();
        held(
            &collector,
            post(1, message(&[Err((0, 2)), Err((1, 2))], &[7])),
        );
        let released = collector.failed(0);
        assert_eq!(contents(&released), std::slice::from_ref(&failed));
        // Its ports go with it, for the bridge to take.
        assert!(matches!(
            &released[0].msg,
            RendererMsg::PostMessageEvent { message, .. } if message.ports == [port(7)]
        ));
        // The rest of it is nobody's: its pipe is let go of.
        let (producer, consumer) = pipe(b"ab");
        assert!(collector.start(1, consumer, || {}).is_empty());
        assert!(producer.is_closed());
        // Short, or long.
        for bytes in [&b"a"[..], b"abc"] {
            let collector = RelayCollector::default();
            held(&collector, post(1, message(&[Err((0, 2))], &[])));
            assert_eq!(
                contents(&comes(&collector, 0, bytes)),
                std::slice::from_ref(&failed)
            );
        }
    }

    #[test]
    fn a_content_that_comes_after_its_message_is_let_go_of_isnt_taken() {
        let collector = RelayCollector::default();
        let (producer, consumer) = pipe(b"a");
        assert!(collector.start(0, consumer, || {}).is_empty());
        assert!(producer.is_closed());
        assert!(collector.failed(0).is_empty());
    }

    #[test]
    fn a_number_given_twice_fails_the_message_that_has_it_again() {
        let collector = RelayCollector::default();
        let failed = Some((Vec::new(), Vec::new(), true));
        held(&collector, post(1, message(&[Err((0, 1))], &[])));
        let twice = collector.on_message(None, post(2, message(&[Err((0, 1))], &[])));
        assert_eq!(
            contents(&Vec::from_iter(twice)),
            std::slice::from_ref(&failed)
        );
        // Twice in it, behind one held.
        held(
            &collector,
            post(1, message(&[Err((1, 1)), Err((1, 1))], &[])),
        );
        let released = comes(&collector, 0, b"a");
        assert_eq!(
            contents(&released),
            [Some((b"a".to_vec(), vec![], false)), failed]
        );
        assert_eq!(collector.held_for_testing(), 0);
    }

    #[test]
    fn as_the_renderer_ends_what_is_held_goes_and_contents_to_come_never_do() {
        let collector = RelayCollector::default();
        held(&collector, post(1, message(&[Err((0, 2))], &[])));
        let (producer, consumer) = pipe(b"a");
        assert!(collector.start(0, consumer, || {}).is_empty());
        collector.close();
        assert_eq!(collector.held_for_testing(), 0);
        assert!(producer.is_closed());
        let Some(routed) = collector.on_message(None, post(1, message(&[Err((1, 2))], &[]))) else {
            panic!("handed on");
        };
        assert_eq!(contents(&[routed]), [Some((Vec::new(), Vec::new(), true))]);
    }
}
