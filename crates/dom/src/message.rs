//! HTML's messages (Blink's `PostMessageHelper`, `MessagePort` and
//! `MessageEvent`): a message posted to a window (`window.postMessage`) or
//! through a port (`MessageChannel`) waits in a queue, its data serialized
//! by the engine (structured clone: the bytes and what the engine
//! transfers with them, which only it reads), until the host runs it as a
//! task of its own (the posted message task source).
//!
//! A message port is an event target that is nothing else
//! (`EventTargetImpl`) with a port's data: the execution context it
//! belongs to, its end of the pipe it shares with the port it is entangled
//! with (`message_pipe`: its port message queue is there), whether its
//! queue is enabled (by `start()` or `onmessage`), and whether it was
//! closed or shipped (transferred in a message: its end goes with the
//! message, and a new port takes its place where it is delivered, its
//! messages still waiting). One enabled with its end, and messages still
//! to come, is in its context's list of ports, which keeps it alive (Blink's
//! `MessagePort::HasPendingActivity`).

use std::any::Any;
use std::cell::Cell;

use elise::{Erased, External, Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::message_pipe::{Home, PortEnd};
use crate::{Cx, DomString, Event, EventTargetImpl, TargetRef, Window, sites};

/// A message's serialization: the engine's bytes (V8's `ValueSerializer`'s),
/// what it transfers or shares with them (`ArrayBuffer`s' backing stores,
/// `SharedArrayBuffer`s'), which only the engine reads, and the ends of the
/// ports shipped with it, in the order the serialization numbers them; the
/// agent cluster of the memory it shares, the only one whose realms it
/// deserializes in (Blink's `SerializedScriptValue::IsLockedToAgentCluster`;
/// none for a message that shares none; boxed, as few do, so that a
/// message stays small). All of it may go to another thread.
pub struct SerializedMessage {
    pub bytes: Vec<u8>,
    pub transferred: Option<Box<dyn Any + Send>>,
    pub ports: Vec<PortEnd>,
    /// Number of trailing entries in `ports` backing internal hidden stream
    /// transfer channels (kept out of `MessageEvent.ports`).
    pub internal_port_count: usize,
    pub agent_cluster: Option<Box<crate::AgentCluster>>,
}

/// A value serialized for storage or single-document retention (HTML's
/// `StructuredSerializeForStorage`, Blink's `SerializedScriptValue` without
/// transferred ports or agent-cluster-locked entries): raw engine bytes paired
/// with any cloned `Blob` / `File` side-table entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredSerializedValue {
    pub bytes: Vec<u8>,
    pub blobs: Vec<crate::BlobData>,
}

impl StoredSerializedValue {
    /// Wraps serialized engine `bytes` carrying no `Blob` / `File` entries.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            blobs: Vec::new(),
        }
    }
}

/// A message waiting to be delivered (HTML's message of a posted message
/// task, or of a port message queue).
#[derive(GcObject)]
pub struct PostedMessage {
    /// Taken as it is delivered.
    payload: External<Cell<Option<SerializedMessage>>>,
    /// The poster's origin, serialized (a `MessageEvent`'s `origin`); empty
    /// for a port's.
    origin: LocalExternal<DomString>,
    /// The poster's window (a `MessageEvent`'s `source`); none for a port's.
    source: Member<Window>,
    /// The poster's window, of another process: the `source` instead.
    remote_source: Member<crate::RemoteWindow>,
    /// The window of another process it is for, with the target origin its
    /// poster gave (none: any): one waiting in its poster's own queue, to
    /// be handed to the host as its task runs, not dispatched here (Blink's
    /// `RemoteDOMWindow::SchedulePostMessage`).
    forward_to: Member<crate::RemoteWindow>,
    target_origin: LocalExternal<Cell<Option<String>>>,
    /// The `Worker` it is for, from its worker; none: for the global of the
    /// execution context whose queue it is in.
    target: Member<EventTargetImpl>,
    /// When it was posted (the DOM's clock) and its task's number
    /// (`tasks`).
    queued: Cell<f64>,
    number: Cell<u64>,
}

/// A message port's data (HTML's `MessagePort`).
#[derive(GcObject)]
pub struct MessagePort {
    /// Its relevant global's execution context: the one its messages are
    /// tasks of.
    owner: Member<crate::ExecutionContext>,
    /// Its end of its pipe: none once it was shipped or closed. Dropped
    /// with it if it is collected, which closes it.
    end: External<Cell<Option<PortEnd>>>,
    /// `ENABLED`, `CLOSED`, `SHIPPED`.
    state: Cell<u8>,
    /// Non-zero when this port is a hidden internal stream transfer endpoint
    /// dispatched directly through the script host instead of `MessageEvent`.
    stream_callback_id: Cell<u64>,
}

/// A `MessageEvent`'s data (HTML's).
#[derive(GcObject)]
pub struct MessageEventData {
    /// Its `data`, the engine's value, which only it reads and writes.
    data: JsEdge,
    origin: LocalExternal<DomString>,
    last_event_id: LocalExternal<DomString>,
    /// Its `source`: a window, a port, or none.
    source: Member<Erased>,
    ports: Member<HeapVector<EventTargetImpl>>,
}

/// The port message queue is enabled (`start()`).
const ENABLED: u8 = 1 << 0;
/// `close()`d: it gets no message again.
const CLOSED: u8 = 1 << 1;
/// Transferred in a message: its end went with it.
const SHIPPED: u8 = 1 << 2;

/// A `MessageChannel` (HTML's): its two ports, entangled.
#[derive(GcObject)]
pub struct MessageChannel {
    port1: Member<EventTargetImpl>,
    port2: Member<EventTargetImpl>,
    wrapper: JsEdge,
}

/// What a `MessageEvent` is made of (`Cx::create_message_event`).
pub struct MessageEventInit<'gc> {
    pub origin: DomString,
    pub last_event_id: DomString,
    pub source: Option<TargetRef<'gc>>,
    /// Its `source`, a window of another process: instead of `source`.
    pub remote_source: Option<Gc<'gc, crate::RemoteWindow>>,
    pub ports: Vec<Gc<'gc, EventTargetImpl>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// A new `MessageEvent` of `event_type` (not bubbling, not cancelable)
    /// of `context`'s realm, its data the engine's to set (null till then).
    pub fn create_message_event(
        &self,
        event_type: crate::names::NameId,
        flags: crate::EventFlags,
        context: Option<Gc<'gc, crate::ExecutionContext>>,
        init: MessageEventInit<'gc>,
    ) -> Gc<'gc, Event> {
        let event = self.create_event(event_type, flags, context);
        self.set_message_event_data(event, init);
        event
    }

    /// A `MessageEvent`'s data made anew (`initMessageEvent`'s), its data
    /// the engine's to set again (null till then).
    pub fn set_message_event_data(&self, event: Gc<'gc, Event>, init: MessageEventInit<'gc>) {
        let ports = self.port_list(&init.ports);
        let data = self.gc.alloc_in(
            &sites::OTHER,
            MessageEventDataInit {
                data: (),
                origin: LocalExternal::new(init.origin),
                last_event_id: LocalExternal::new(init.last_event_id),
                source: match init.remote_source {
                    Some(remote) => Some(remote.erase()),
                    None => init.source.map(TargetRef::erase),
                },
                ports: Some(ports),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    fn port_list(
        &self,
        ports: &[Gc<'gc, EventTargetImpl>],
    ) -> Gc<'gc, HeapVector<EventTargetImpl>> {
        let list = HeapVector::new(self.gc, ports.len());
        for &port in ports {
            list.push(self.gc, port);
        }
        list
    }

    /// `event`'s `MessageEvent` data, if it is one.
    pub fn message_event_data(&self, event: Gc<'gc, Event>) -> Option<Gc<'gc, MessageEventData>> {
        event.data.get(self.gc)?.downcast::<MessageEventData>()
    }

    /// A `MessageEvent`'s reference to its `data`, which only the JS engine
    /// reads and writes.
    pub fn message_data_edge(&self, data: Gc<'gc, MessageEventData>) -> &'gc JsEdge {
        &data.into_ref().data
    }

    pub fn message_origin(&self, data: Gc<'gc, MessageEventData>) -> &'gc DomString {
        data.into_ref().origin.get()
    }

    pub fn message_last_event_id(&self, data: Gc<'gc, MessageEventData>) -> &'gc DomString {
        data.into_ref().last_event_id.get()
    }

    /// Its `source`, unless that is a window of another process
    /// (`message_remote_source`).
    pub fn message_source(&self, data: Gc<'gc, MessageEventData>) -> Option<TargetRef<'gc>> {
        data.source
            .get(self.gc)
            .filter(|source| source.downcast::<crate::RemoteWindow>().is_none())
            .map(TargetRef::from_erased)
    }

    /// Its `source`, if that is a window of another process.
    pub fn message_remote_source(
        &self,
        data: Gc<'gc, MessageEventData>,
    ) -> Option<Gc<'gc, crate::RemoteWindow>> {
        data.source.get(self.gc)?.downcast::<crate::RemoteWindow>()
    }

    pub fn message_ports(&self, data: Gc<'gc, MessageEventData>) -> Vec<Gc<'gc, EventTargetImpl>> {
        list_items(self, data.ports.get(self.gc))
    }

    /// Where this DOM's ports are: its thread, and what wakes it
    /// (`Dom::set_port_waker`).
    fn port_home(&self) -> Home {
        Home {
            thread: Some(std::thread::current().id()),
            waker: self.changes.port_waker.clone(),
        }
    }

    /// A new message port of `owner` (HTML's) with `end`, which is now
    /// here.
    fn new_message_port(
        &self,
        owner: Option<Gc<'gc, crate::ExecutionContext>>,
        end: PortEnd,
    ) -> Gc<'gc, EventTargetImpl> {
        end.move_to(Some(self.port_home()));
        let target = self.create_event_target();
        let port = self.gc.alloc_in(
            &sites::OTHER,
            MessagePortInit {
                owner,
                end: External::new(Cell::new(Some(end))),
                state: Cell::new(0),
                stream_callback_id: Cell::new(0),
            },
        );
        target.port.set(self.gc, Some(port));
        target
    }

    /// A new `MessageChannel` of `owner`: two new ports, entangled.
    pub fn create_message_channel(
        &self,
        owner: Option<Gc<'gc, crate::ExecutionContext>>,
    ) -> Gc<'gc, MessageChannel> {
        let (one, two) = PortEnd::pair();
        let (one, two) = (
            self.new_message_port(owner, one),
            self.new_message_port(owner, two),
        );
        self.gc.alloc_in(
            &sites::OTHER,
            MessageChannelInit {
                port1: Some(one),
                port2: Some(two),
                wrapper: (),
            },
        )
    }

    /// Creates an entangled channel for an internal stream transfer endpoint:
    /// the local hidden port is registered under `callback_id`, enabled on
    /// `owner` immediately (without a JS wrapper), and returned alongside the
    /// detached remote `PortEnd` to travel in `SerializedMessage.ports`.
    /// Returns `None` when `callback_id` is `0`.
    pub fn create_stream_port_pair(
        &self,
        owner: Option<Gc<'gc, crate::ExecutionContext>>,
        callback_id: u64,
    ) -> Option<(Gc<'gc, EventTargetImpl>, PortEnd)> {
        if callback_id == 0 {
            return None;
        }
        let (local_end, remote_end) = PortEnd::pair();
        let local_port = self.new_message_port(owner, local_end);
        let data = self.port_data(local_port)?;
        data.stream_callback_id.set(callback_id);
        self.start_message_port(local_port);
        Some((local_port, remote_end))
    }

    /// Claims an unattached, open hidden `MessagePort` for direct stream
    /// control delivery under `callback_id` and starts its queue. Returns
    /// `false` if `callback_id` is `0`, `port` is unusable, or it was already
    /// attached.
    pub fn attach_stream_port(&self, port: Gc<'gc, EventTargetImpl>, callback_id: u64) -> bool {
        if callback_id == 0 {
            return false;
        }
        let Some(data) = self.port_data(port) else {
            return false;
        };
        if data.state.get() & (SHIPPED | CLOSED) != 0 || data.stream_callback_id.get() != 0 {
            return false;
        }
        data.stream_callback_id.set(callback_id);
        self.start_message_port(port);
        true
    }

    /// Non-zero callback identifier if `port` is bound as a hidden internal
    /// stream transfer endpoint.
    pub fn stream_port_callback_id(&self, port: Gc<'gc, EventTargetImpl>) -> u64 {
        self.port_data(port)
            .map_or(0, |data| data.stream_callback_id.get())
    }

    /// Posts an internal control frame through a hidden stream port.
    pub fn post_stream_port_message(
        &self,
        port: Gc<'gc, EventTargetImpl>,
        payload: SerializedMessage,
    ) {
        self.post_port_message(port, payload);
    }

    /// Closes a hidden stream port and clears its callback binding.
    pub fn close_stream_port(&self, port: Gc<'gc, EventTargetImpl>) {
        self.close_message_port(port);
    }

    /// Closes every active hidden stream port owned by `context` and returns
    /// their callback identifiers so the script host can drop its side entries.
    pub fn drain_stream_ports(&self, context: Gc<'gc, crate::ExecutionContext>) -> Vec<u64> {
        let mut dropped = Vec::new();
        for port in list_items(self, context.message_ports.get(self.gc)) {
            let callback_id = self.stream_port_callback_id(port);
            if callback_id != 0 {
                dropped.push(callback_id);
                self.close_message_port(port);
            }
        }
        dropped
    }

    /// `channel`'s `port1` and `port2`.
    pub fn message_channel_ports(
        &self,
        channel: Gc<'gc, MessageChannel>,
    ) -> (Gc<'gc, EventTargetImpl>, Gc<'gc, EventTargetImpl>) {
        (
            channel.port1.get(self.gc).expect("a channel's port"),
            channel.port2.get(self.gc).expect("a channel's port"),
        )
    }

    pub(crate) fn message_channel_wrapper_edge(
        &self,
        channel: Gc<'gc, MessageChannel>,
    ) -> &'gc JsEdge {
        &channel.into_ref().wrapper
    }

    fn port_data(&self, target: Gc<'gc, EventTargetImpl>) -> Option<Gc<'gc, MessagePort>> {
        target.port.get(self.gc)
    }

    /// `f` of `data`'s end, if it has one.
    fn with_port_end<R>(
        &self,
        data: Gc<'gc, MessagePort>,
        f: impl FnOnce(&PortEnd) -> R,
    ) -> Option<R> {
        let cell = data.into_ref().end.get();
        let end = cell.take()?;
        let result = f(&end);
        cell.set(Some(end));
        Some(result)
    }

    /// Whether `target` is a message port.
    pub fn is_message_port(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        self.port_data(target).is_some()
    }

    /// The execution context `port`'s messages are tasks of.
    pub fn message_port_owner(
        &self,
        port: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, crate::ExecutionContext>> {
        self.port_data(port)?.owner.get(self.gc)
    }

    /// Whether `port` was shipped (transferred) or closed: it can't be
    /// transferred again.
    pub fn message_port_unusable(&self, port: Gc<'gc, EventTargetImpl>) -> bool {
        self.port_data(port)
            .is_none_or(|data| data.state.get() & (SHIPPED | CLOSED) != 0)
    }

    /// `port`'s `start()` (HTML's: its port message queue enabled): its
    /// messages come from now on.
    pub fn start_message_port(&self, port: Gc<'gc, EventTargetImpl>) {
        let Some(data) = self.port_data(port) else {
            return;
        };
        let state = data.state.get();
        if state & (ENABLED | SHIPPED) != 0 {
            return;
        }
        data.state.set(state | ENABLED);
        self.keep_port(port, data);
    }

    /// `port`, enabled, with its end, in its owner's list of ports: alive
    /// while messages may come, its queue looked at; its end running, the
    /// messages that wait for it numbered, each a token.
    fn keep_port(&self, port: Gc<'gc, EventTargetImpl>, data: Gc<'gc, MessagePort>) {
        let state = data.state.get();
        if state & ENABLED == 0
            || state & CLOSED != 0
            || self
                .with_port_end(data, |end| end.enable(|| self.stamp_task()))
                .is_none()
        {
            return;
        }
        let Some(owner) = data.owner.get(self.gc) else {
            return;
        };
        let ports = match owner.message_ports.get(self.gc) {
            Some(ports) => ports,
            None => {
                let ports = HeapVector::new(self.gc, 1);
                owner.message_ports.set(self.gc, Some(ports));
                ports
            }
        };
        if !list_items(self, Some(ports))
            .iter()
            .any(|&kept| Gc::ptr_eq(kept, port))
        {
            ports.push(self.gc, port);
        }
    }

    /// `port` out of its owner's list of ports.
    fn forget_port(&self, port: Gc<'gc, EventTargetImpl>) {
        let owner = self
            .port_data(port)
            .and_then(|data| data.owner.get(self.gc));
        let Some(ports) = owner.and_then(|owner| owner.message_ports.get(self.gc)) else {
            return;
        };
        if let Some(index) = list_items(self, Some(ports))
            .iter()
            .position(|&kept| Gc::ptr_eq(kept, port))
        {
            ports.remove(self.gc, index);
        }
    }

    /// `port`'s `close()` (HTML's: closed, disentangled): its end closed,
    /// so neither port gets a message again (the other once it took those
    /// that came before).
    pub fn close_message_port(&self, port: Gc<'gc, EventTargetImpl>) {
        let Some(data) = self.port_data(port) else {
            return;
        };
        data.stream_callback_id.set(0);
        data.state.set(data.state.get() | CLOSED);
        self.forget_port(port);
        drop(data.into_ref().end.get().take());
    }

    /// `port` shipped in a message (HTML's transfer steps): its end, for
    /// the message, its messages not delivered yet waiting there; `port`
    /// is detached. (An end of no pipe for one already shipped or closed,
    /// which the serializer turns down.)
    pub fn ship_message_port(&self, port: Gc<'gc, EventTargetImpl>) -> PortEnd {
        let Some(data) = self.port_data(port) else {
            return PortEnd::pair().0;
        };
        self.forget_port(port);
        data.state.set(data.state.get() | SHIPPED);
        let Some(end) = data.into_ref().end.get().take() else {
            return PortEnd::pair().0;
        };
        end.move_to(None);
        end
    }

    /// The ports shipped as `ends`, now `context`'s (HTML's
    /// transfer-receiving steps): new ports with them, entangled as they
    /// were.
    pub fn receive_message_ports(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        ends: Vec<PortEnd>,
    ) -> Vec<Gc<'gc, EventTargetImpl>> {
        ends.into_iter()
            .map(|end| self.new_message_port(Some(context), end))
            .collect()
    }

    /// A message posted to `window` (`window.postMessage`), from `source`
    /// of `origin`: a task of its own of the window's posted message task
    /// source.
    pub fn post_window_message(
        &self,
        window: Gc<'gc, Window>,
        payload: SerializedMessage,
        origin: DomString,
        source: Option<Gc<'gc, Window>>,
    ) {
        let message = self.posted_message(payload, origin, source);
        self.queue_posted_message(self.window_context(window), message);
    }

    /// A message posted to `window` by a window of another process, `source`
    /// (none: its frame is no more) of `origin`: as `post_window_message`.
    pub fn post_window_message_from_remote(
        &self,
        window: Gc<'gc, Window>,
        payload: SerializedMessage,
        origin: DomString,
        source: Option<Gc<'gc, crate::RemoteWindow>>,
    ) {
        let message = self.posted_message(payload, origin, None);
        message.remote_source.set(self.gc, source);
        self.queue_posted_message(self.window_context(window), message);
    }

    /// A message posted by `source` (of `origin`) to `target`, a window of
    /// another process, for `target_origin` (none: any): a task of
    /// `source`'s own posted message task source, which hands it to the
    /// host (`TakenMessage::forward`).
    pub fn post_remote_window_message(
        &self,
        source: Gc<'gc, Window>,
        target: Gc<'gc, crate::RemoteWindow>,
        payload: SerializedMessage,
        origin: DomString,
        target_origin: Option<String>,
    ) {
        let message = self.posted_message(payload, origin, Some(source));
        message.forward_to.set(self.gc, Some(target));
        message.target_origin.set(target_origin);
        self.queue_posted_message(self.window_context(source), message);
    }

    /// A message posted to the worker's global `global` by its `Worker`
    /// (HTML's dedicated worker's implicit port): a task of its posted
    /// message task source, of no origin and no source.
    pub fn post_worker_global_message(
        &self,
        global: Gc<'gc, crate::WorkerGlobalScope>,
        payload: SerializedMessage,
    ) {
        let message = self.posted_message(payload, DomString::new(""), None);
        self.queue_posted_message(self.worker_global_context(global), message);
    }

    /// A message posted to `worker` by its worker
    /// (`DedicatedWorkerGlobalScope.postMessage`): a task of the posted
    /// message task source of `worker`'s realm, for it, of no origin and no
    /// source.
    pub fn post_worker_object_message(
        &self,
        worker: Gc<'gc, EventTargetImpl>,
        payload: SerializedMessage,
    ) {
        let Some(context) = self.target_context(TargetRef::EventTarget(worker)) else {
            return;
        };
        let message = self.posted_message(payload, DomString::new(""), None);
        message.target.set(self.gc, Some(worker));
        self.queue_posted_message(context, message);
    }

    fn queue_posted_message(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        message: Gc<'gc, PostedMessage>,
    ) {
        let queue = match context.posted_messages.get(self.gc) {
            Some(queue) => queue,
            None => {
                let queue = HeapVector::new(self.gc, 1);
                context.posted_messages.set(self.gc, Some(queue));
                queue
            }
        };
        queue.push(self.gc, message);
    }

    fn posted_message(
        &self,
        payload: SerializedMessage,
        origin: DomString,
        source: Option<Gc<'gc, Window>>,
    ) -> Gc<'gc, PostedMessage> {
        let (queued, number) = self.stamp_queued_task();
        self.gc.alloc_in(
            &sites::OTHER,
            PostedMessageInit {
                payload: External::new(Cell::new(Some(payload))),
                origin: LocalExternal::new(origin),
                source,
                remote_source: None,
                forward_to: None,
                target_origin: LocalExternal::new(Cell::new(None)),
                target: None,
                queued: Cell::new(queued),
                number: Cell::new(number),
            },
        )
    }

    /// A message posted through `port` (its `postMessage`): in the pipe,
    /// for the port it is entangled with. Lost if that one is closed, if
    /// `port` has no end (closed, or shipped), or if it ships the port it
    /// is for (HTML's "doomed": the pipe closes).
    pub fn post_port_message(&self, port: Gc<'gc, EventTargetImpl>, payload: SerializedMessage) {
        let Some(data) = self.port_data(port) else {
            return;
        };
        let lost = self.with_port_end(data, |end| {
            if payload
                .ports
                .iter()
                .any(|shipped| end.is_entangled_with(shipped))
            {
                return Some(payload);
            }
            end.post(payload, || self.stamp_task()).err()
        });
        drop(lost);
    }

    /// Whether `context` has a message to deliver: one posted to it, or one
    /// in an enabled port's queue of its.
    pub fn has_posted_message(&self, context: Gc<'gc, crate::ExecutionContext>) -> bool {
        context
            .posted_messages
            .get(self.gc)
            .is_some_and(|queue| !queue.is_empty())
            || list_items(self, context.message_ports.get(self.gc))
                .into_iter()
                .any(|port| {
                    self.port_data(port)
                        .and_then(|data| self.with_port_end(data, PortEnd::has_message))
                        .unwrap_or(false)
                })
    }

    /// `context`'s message numbered `number`, taken: the one a token of the
    /// host's scheduler stands for, of those posted to it and those first
    /// in its enabled ports' queues (the port it is for, the target); its
    /// payload, origin, source and ports (new ones of `context`, with the
    /// ends it shipped).
    pub fn take_posted_message_numbered(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<TakenMessage<'gc>> {
        let port = self.find_message(context, number)?;
        let mut remote_source = None;
        let mut forward = None;
        let mut stream_callback_id = 0;
        let mut stream_port_done = false;
        let (mut payload, origin, source, target) = match port {
            None => {
                let queue = context.posted_messages.get(self.gc)?;
                let index = (0..queue.len()).find(|&index| {
                    queue
                        .get(self.gc, index)
                        .is_some_and(|message| message.number.get() == number)
                })?;
                let message = queue.remove(self.gc, index);
                remote_source = message.remote_source.get(self.gc);
                forward = message
                    .forward_to
                    .get(self.gc)
                    .map(|to| (to, message.target_origin.take()));
                let target = match message.target.get(self.gc) {
                    Some(worker) => TargetRef::EventTarget(worker),
                    None => self.context_target(context),
                };
                (
                    message.payload.get().take(),
                    message.origin.get().clone(),
                    message.source.get(self.gc),
                    target,
                )
            }
            Some(port) => {
                let data = self.port_data(port)?;
                stream_callback_id = data.stream_callback_id.get();
                let (payload, done) =
                    self.with_port_end(data, |end| (end.take(), end.is_done()))?;
                // Let go once it has no more to come (else as its other
                // end closes: `port_messages_arrived`).
                if done {
                    if stream_callback_id != 0 {
                        data.stream_callback_id.set(0);
                        stream_port_done = true;
                    }
                    self.forget_port(port);
                }
                (
                    payload,
                    DomString::new(""),
                    None,
                    TargetRef::EventTarget(port),
                )
            }
        };
        // One to hand on keeps its ports' ends: they go with it.
        let ends = if forward.is_some() {
            Vec::new()
        } else {
            payload
                .as_mut()
                .map(|payload| std::mem::take(&mut payload.ports))
                .unwrap_or_default()
        };
        Some(TakenMessage {
            target,
            payload,
            origin,
            source,
            remote_source,
            forward,
            ports: self.receive_message_ports(context, ends),
            stream_callback_id,
            stream_port_done,
        })
    }

    /// Drains any queued cross-process `window.postMessage` entries from
    /// `context` in FIFO order, leaving local messages untouched. Called
    /// before a closing top-level window emits `RequestClose` so
    /// `window.opener.postMessage(...); window.close()` delivers
    /// `RouteMessageEvent` ahead of tab teardown.
    pub fn take_forwarded_window_messages(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
    ) -> Vec<ForwardedMessage<'gc>> {
        let Some(queue) = context.posted_messages.get(self.gc) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut index = 0;
        while index < queue.len() {
            let Some(message) = queue.get(self.gc, index) else {
                break;
            };
            if let Some(target) = message.forward_to.get(self.gc) {
                let removed = queue.remove(self.gc, index);
                if let Some(payload) = removed.payload.get().take() {
                    out.push(ForwardedMessage {
                        payload,
                        origin: removed.origin.get().clone(),
                        source: removed.source.get(self.gc),
                        target,
                        target_origin: removed.target_origin.take(),
                    });
                }
            } else {
                index = index.saturating_add(1);
            }
        }
        out
    }
}

/// A queued cross-process `window.postMessage` taken to forward ahead of a
/// closing browsing context (`CxMut::take_forwarded_window_messages`).
pub struct ForwardedMessage<'gc> {
    pub payload: SerializedMessage,
    pub origin: DomString,
    pub source: Option<Gc<'gc, Window>>,
    pub target: Gc<'gc, crate::RemoteWindow>,
    pub target_origin: Option<String>,
}

impl<'gc> Cx<'_, 'gc> {
    /// The messages that came to `context`'s enabled ports from other
    /// threads, numbered now, each a token (the host's task for its port
    /// waker, `Dom::set_port_waker`); its ports that get no message again
    /// go out of its list, returning callback ids for any completed hidden
    /// stream ports so the host can release their endpoint records.
    pub fn port_messages_arrived(&self, context: Gc<'gc, crate::ExecutionContext>) -> Vec<u64> {
        let mut dropped_stream_ports = Vec::new();
        for port in list_items(self, context.message_ports.get(self.gc)) {
            let Some(data) = self.port_data(port) else {
                continue;
            };
            let done = self.with_port_end(data, |end| {
                end.arrived(|| self.stamp_task());
                end.is_done()
            });
            if done != Some(false) {
                let callback_id = data.stream_callback_id.replace(0);
                if callback_id != 0 {
                    dropped_stream_ports.push(callback_id);
                }
                self.forget_port(port);
            }
        }
        dropped_stream_ports
    }

    /// Whether one of `context`'s messages was queued by `by` (the DOM's
    /// clock): one posted to it, or one numbered in an enabled port's
    /// (`Cx::has_task_due_by`).
    pub(crate) fn has_message_by(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        by: f64,
    ) -> bool {
        let own = context.posted_messages.get(self.gc).is_some_and(|queue| {
            (0..queue.len())
                .filter_map(|index| queue.get(self.gc, index))
                .any(|message| message.queued.get() <= by)
        });
        own || list_items(self, context.message_ports.get(self.gc))
            .into_iter()
            .filter_map(|port| self.port_data(port))
            .filter_map(|data| self.with_port_end(data, PortEnd::first_stamp).flatten())
            .any(|stamp| stamp.queued() <= by)
    }

    /// Where `context`'s message numbered `number` is: in its own queue
    /// (none), or first in one of its enabled ports' (that port). A port's
    /// are numbered in its queue's order, and their tokens go in it, so the
    /// one a token stands for is its port's first.
    pub(crate) fn find_message(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<Option<Gc<'gc, EventTargetImpl>>> {
        let own = context.posted_messages.get(self.gc).is_some_and(|queue| {
            (0..queue.len())
                .filter_map(|index| queue.get(self.gc, index))
                .any(|message| message.number.get() == number)
        });
        if own {
            return Some(None);
        }
        list_items(self, context.message_ports.get(self.gc))
            .into_iter()
            .find(|&port| {
                self.port_data(port)
                    .and_then(|data| self.with_port_end(data, PortEnd::first_stamp))
                    .flatten()
                    .is_some_and(|stamp| stamp.number() == number)
            })
            .map(Some)
    }
}

/// A message taken to be delivered (`Cx::take_posted_message_numbered`).
pub struct TakenMessage<'gc> {
    /// The global, the `Worker` or the port it is for.
    pub target: TargetRef<'gc>,
    pub payload: Option<SerializedMessage>,
    pub origin: DomString,
    pub source: Option<Gc<'gc, Window>>,
    /// The poster's window of another process: the `source` instead.
    pub remote_source: Option<Gc<'gc, crate::RemoteWindow>>,
    /// The window of another process it is for and its target origin: to
    /// be handed to the host, not dispatched (`source` is its poster).
    pub forward: Option<(Gc<'gc, crate::RemoteWindow>, Option<String>)>,
    pub ports: Vec<Gc<'gc, EventTargetImpl>>,
    /// Non-zero when the message targets a hidden internal stream transfer port.
    pub stream_callback_id: u64,
    /// Whether the targeted hidden stream port has also drained its peer's
    /// closed pipe and was removed from its execution context.
    pub stream_port_done: bool,
}

fn list_items<'gc, T: elise::GcObject + 'static>(
    cx: &Cx<'_, 'gc>,
    list: Option<Gc<'gc, HeapVector<T>>>,
) -> Vec<Gc<'gc, T>> {
    list.map_or_else(Vec::new, |list| {
        (0..list.len())
            .filter_map(|index| list.get(cx.gc, index))
            .collect()
    })
}
