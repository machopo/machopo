//! WHATWG WebSockets DOM backing (`WebSocket` and `CloseEvent`; Blink's
//! `modules/websockets/dom_websocket.cc` and `close_event.cc`).
//!
//! `WebSocket` is backed by [`EventTargetImpl`] with a GC-traced
//! [`WebSocketData`] payload whose plain state lives in a boxed
//! [`WebSocketState`] moved out during updates (`with_websocket_state`).
//! Outbound host commands are delivered immediately via
//! [`Dom::set_websocket_submitter`] (falling back to an in-DOM queue drained
//! by [`Dom::take_websocket_commands`] when no submitter is attached in
//! tests). Active connections remain strongly rooted on
//! [`ExecutionContext::websockets`] until their `close` event finishes
//! dispatching or their owning document/worker is discarded.

use std::cell::Cell;
use std::collections::VecDeque;

use base::AtomicSequenceNumber;
use elise::{Gc, GcObject, HeapVector, LocalExternal, Member, Persistent};

use crate::{BlobData, Cx, Dom, Event, EventTargetImpl, ExecutionContext, NodeRef, sites};

/// Where a new socket's id comes from: the renderer's count of the requests
/// it waits on the browser for, which its main thread and worker threads
/// share, so sibling contexts never collide on the browser control channel
/// and the browser tells a socket failed by its id alone.
pub type WebSocketIds = Box<dyn Fn() -> u64>;

/// The [`WebSocketIds`] of a `Dom` (one of its own from 1 until the
/// renderer installs the renderer's).
pub(crate) struct WebSocketIdSource(pub(crate) WebSocketIds);

impl Default for WebSocketIdSource {
    fn default() -> Self {
        let ids = AtomicSequenceNumber::<u64>::starting_at(1);
        Self(Box::new(move || ids.get_next()))
    }
}

/// Host callback receiving validated WebSocket commands synchronously when
/// script calls `new WebSocket()`, `send()`, `close()`, when an inbound
/// `message` task releases receive quota, or when a document is discarded.
pub type WebSocketSubmitter = Box<dyn Fn(WebSocketCommand)>;

/// `WebSocket.readyState` constants (WHATWG WebSockets §9.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u16)]
pub enum WebSocketReadyState {
    #[default]
    Connecting = 0,
    Open = 1,
    Closing = 2,
    Closed = 3,
}

/// `BinaryType` (WHATWG WebSockets §9.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WebSocketBinaryType {
    #[default]
    Blob,
    ArrayBuffer,
}

impl WebSocketBinaryType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blob => "blob",
            Self::ArrayBuffer => "arraybuffer",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "blob" => Some(Self::Blob),
            "arraybuffer" => Some(Self::ArrayBuffer),
            _ => None,
        }
    }
}

/// Outbound payload handed from the DOM to the host transport for
/// `WebSocket.prototype.send()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketSendPayload {
    /// Valid UTF-8 text (lone surrogates already replaced per WebIDL `USVString`).
    Text(String),
    /// Binary bytes copied synchronously from an `ArrayBuffer` or `ArrayBufferView`.
    Binary(Vec<u8>),
    /// Immutable `Blob` snapshot; the renderer streams remote-backed blobs in FIFO order.
    Blob(BlobData),
}

impl WebSocketSendPayload {
    /// Byte length added synchronously to `WebSocket.bufferedAmount`.
    pub fn byte_len(&self) -> u64 {
        match self {
            Self::Text(text) => u64::try_from(text.len()).unwrap_or(u64::MAX),
            Self::Binary(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            Self::Blob(blob) => blob.size(),
        }
    }
}

/// Engine- and IPC-agnostic outbound command emitted by the DOM WebSocket layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketCommand {
    Open {
        socket_id: u64,
        /// Owning document's committed loader id for window realms (resolved
        /// through ancestor frames for `about:blank`), or `None` when discarded,
        /// loaderless, or originating in a worker realm.
        loader: Option<u64>,
        url: String,
        protocols: Vec<String>,
    },
    Send {
        socket_id: u64,
        payload: WebSocketSendPayload,
    },
    Close {
        socket_id: u64,
        code: Option<u16>,
        reason: String,
    },
    /// Notifies the local `WebSocketManager` (same thread, zero IPC) that a
    /// queued inbound message task has run, releasing its pending-event
    /// watermark accounting.
    MessageDelivered {
        socket_id: u64,
        bytes: u32,
    },
    Abort {
        socket_id: u64,
    },
    /// A connection its document's Content Security Policy refused
    /// (`connect-src`, told to its console as it was asked for): never
    /// made, it fails as one the network failed would (Blink's
    /// `WebSocketCommon::Connect`, an asynchronous error).
    Refused {
        socket_id: u64,
    },
}

/// Inbound WebSocket event queued onto the owning [`ExecutionContext`] task
/// queue as `ElementTaskKind::WebSocket`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketEvent {
    Opened {
        protocol: String,
        extensions: String,
    },
    SendAck {
        bytes: u32,
    },
    TextMessage {
        data: String,
        /// Payload byte length released from pending-event backpressure when
        /// this task runs.
        byte_len: u32,
    },
    BinaryMessage {
        /// Raw frame bytes converted to `Blob` or `ArrayBuffer` at dispatch time
        /// according to the socket's live `binaryType`.
        data: Vec<u8>,
        /// Payload byte length released from pending-event backpressure when
        /// this task runs.
        byte_len: u32,
    },
    Closing {
        code: u16,
        reason: String,
    },
    Closed {
        failed: bool,
        was_clean: bool,
        code: u16,
        reason: String,
    },
}

/// Non-GC mutable state owned exclusively by [`WebSocketData`].
pub struct WebSocketState {
    pub socket_id: u64,
    pub url: String,
    /// ASCII serialization of `url`'s origin, stamped onto dispatched `MessageEvent`s.
    pub origin: String,
    pub ready_state: WebSocketReadyState,
    pub buffered_amount: u64,
    pub protocol: String,
    pub extensions: String,
    pub binary_type: WebSocketBinaryType,
    pub pending_events: VecDeque<WebSocketEvent>,
}

/// GC-traced payload for `WebSocket` (attached to [`EventTargetImpl::websocket`]).
#[derive(GcObject)]
pub struct WebSocketData {
    context: Member<ExecutionContext>,
    state: LocalExternal<Cell<Option<Box<WebSocketState>>>>,
}

/// `CloseEvent` field payload stored in `Event::data` (Blink's `CloseEvent`).
#[derive(GcObject)]
pub struct CloseEventData {
    was_clean: Cell<bool>,
    code: Cell<u16>,
    reason: LocalExternal<String>,
}

/// Plain snapshot of `CloseEvent`'s readonly attributes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseEventFields {
    pub was_clean: bool,
    pub code: u16,
    pub reason: String,
}

impl<'gc> Cx<'_, 'gc> {
    /// Allocates a new `WebSocket` bound to `context`, pins it as active until
    /// closed or discarded, and returns `(target, socket_id)`.
    pub fn create_websocket(
        &self,
        context: Gc<'gc, ExecutionContext>,
        url: String,
        origin: String,
    ) -> (Gc<'gc, EventTargetImpl>, u64) {
        let socket_id = (self.changes.websocket_ids.0)();
        let target = self.create_event_target();
        let state = WebSocketState {
            socket_id,
            url,
            origin,
            ready_state: WebSocketReadyState::Connecting,
            buffered_amount: 0,
            protocol: String::new(),
            extensions: String::new(),
            binary_type: WebSocketBinaryType::Blob,
            pending_events: VecDeque::new(),
        };
        let data = self.gc.alloc_in(
            &sites::OTHER,
            WebSocketDataInit {
                context: Some(context),
                state: LocalExternal::new(Cell::new(Some(Box::new(state)))),
            },
        );
        target.websocket.set(self.gc, Some(data));
        self.websocket_register_active(context, target, socket_id);
        (target, socket_id)
    }

    pub fn is_websocket(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.websocket.get(self.gc).is_some()
    }

    pub fn websocket_context(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        target
            .websocket
            .get(self.gc)
            .and_then(|data| data.context.get(self.gc))
    }

    /// Returns the committed loader identifier for a non-discarded window
    /// execution context (inheriting through ancestor frames for `about:blank`),
    /// or `None` for worker contexts and discarded/loaderless documents.
    pub fn websocket_loader(&self, context: Gc<'gc, ExecutionContext>) -> Option<u64> {
        let document = self.context_document(context)?;
        if self.is_discarded(document) {
            return None;
        }
        self.document_loader(document).map(|entry| entry.loader)
    }

    /// Borrows `ws`'s boxed [`WebSocketState`] by temporarily moving it out of
    /// its `Cell`. Callers must never re-enter `ws` or run script inside `f`.
    pub fn with_websocket_state<R>(
        &self,
        ws: Gc<'gc, EventTargetImpl>,
        f: impl FnOnce(&mut WebSocketState) -> R,
    ) -> R {
        let data = ws.websocket.get(self.gc).expect("a WebSocket");
        let cell = &data.into_ref().state;
        let mut state = cell.take().expect("WebSocket state must not be re-entered");
        let out = f(&mut state);
        cell.set(Some(state));
        out
    }

    /// Hands `command` directly to the installed submitter, or appends it to
    /// the local fallback queue when running without a host submitter.
    pub fn submit_websocket_command(&self, command: WebSocketCommand) {
        if let Some(submitter) = &self.changes.websocket_submitter {
            submitter(command);
        } else {
            let mut queued = self.changes.websocket_commands.take();
            queued.push(command);
            self.changes.websocket_commands.set(queued);
        }
    }

    /// Enqueues an inbound [`WebSocketEvent`] for the active socket `socket_id`
    /// and schedules an `ElementTaskKind::WebSocket` task on its owning context.
    /// Returns `false` if `socket_id` is no longer active.
    pub fn queue_websocket_event(&self, socket_id: u64, event: WebSocketEvent) -> bool {
        let target = {
            let active = self.changes.websockets_active.borrow();
            let Some(persistent) = active.get(&socket_id) else {
                return false;
            };
            persistent.get(self.gc)
        };
        let Some(context) = self.websocket_context(target) else {
            return false;
        };
        let already_closed = self.with_websocket_state(target, |state| {
            if state.ready_state == WebSocketReadyState::Closed {
                return true;
            }
            state.pending_events.push_back(event);
            false
        });
        if already_closed {
            return false;
        }
        self.push_target_task(context, target, crate::window::WEBSOCKET, socket_id);
        true
    }

    /// Pops the next queued [`WebSocketEvent`] waiting on `ws`.
    pub fn pop_websocket_event(&self, ws: Gc<'gc, EventTargetImpl>) -> Option<WebSocketEvent> {
        self.with_websocket_state(ws, |state| state.pending_events.pop_front())
    }

    /// Keeps `ws` strongly rooted on `context` and indexed in the O(1) active
    /// lookup map until its close task finishes or its context is discarded.
    fn websocket_register_active(
        &self,
        context: Gc<'gc, ExecutionContext>,
        ws: Gc<'gc, EventTargetImpl>,
        socket_id: u64,
    ) {
        let list = match context.websockets.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 2);
                context.websockets.set(self.gc, Some(list));
                list
            }
        };
        list.push(self.gc, ws);
        self.changes
            .websockets_active
            .borrow_mut()
            .insert(socket_id, Persistent::new(self.gc, ws));
    }

    /// Releases `ws` from both its [`ExecutionContext`]'s strong list and the
    /// active `socket_id` map.
    pub fn websocket_unregister_active(&self, ws: Gc<'gc, EventTargetImpl>) {
        let socket_id = self.with_websocket_state(ws, |state| state.socket_id);
        self.changes
            .websockets_active
            .borrow_mut()
            .remove(&socket_id);
        let Some(context) = self.websocket_context(ws) else {
            return;
        };
        let Some(list) = context.websockets.get(self.gc) else {
            return;
        };
        let mut i = 0;
        while let Some(existing) = list.get(self.gc, i) {
            if Gc::ptr_eq(existing, ws) {
                list.remove(self.gc, i);
            } else {
                i = i.saturating_add(1);
            }
        }
    }

    /// Marks every active `WebSocket` owned by `document` as closed, unroots
    /// them, and submits [`WebSocketCommand::Abort`] for each one.
    pub(crate) fn abort_document_websockets(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        let context = self.window_context(window);
        self.abort_context_websockets(context);
    }

    /// Marks every active `WebSocket` owned by `context` as closed, unroots
    /// them, and submits [`WebSocketCommand::Abort`] for each one.
    pub fn abort_context_websockets(&self, context: Gc<'gc, ExecutionContext>) {
        let Some(list) = context.websockets.get(self.gc) else {
            return;
        };
        let mut aborted_ids = Vec::with_capacity(list.len());
        while let Some(ws) = list.get(self.gc, 0) {
            list.remove(self.gc, 0);
            let socket_id = self.with_websocket_state(ws, |state| {
                state.ready_state = WebSocketReadyState::Closed;
                state.pending_events.clear();
                state.socket_id
            });
            aborted_ids.push(socket_id);
        }
        {
            let mut active = self.changes.websockets_active.borrow_mut();
            for &socket_id in &aborted_ids {
                active.remove(&socket_id);
            }
        }
        for socket_id in aborted_ids {
            self.submit_websocket_command(WebSocketCommand::Abort { socket_id });
        }
    }

    /// Number of active `WebSocket` objects currently rooted by `context`.
    pub fn active_websockets_for_testing(&self, context: Gc<'gc, ExecutionContext>) -> usize {
        context.websockets.get(self.gc).map_or(0, |list| list.len())
    }

    /// Attaches `CloseEvent` readonly fields to `event`.
    pub fn set_close_event_data(&self, event: Gc<'gc, Event>, fields: CloseEventFields) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            CloseEventDataInit {
                was_clean: Cell::new(fields.was_clean),
                code: Cell::new(fields.code),
                reason: LocalExternal::new(fields.reason),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Whether `event` carries [`CloseEventData`].
    pub fn is_close_event(&self, event: Gc<'gc, Event>) -> bool {
        event
            .data
            .get(self.gc)
            .and_then(|data| data.downcast::<CloseEventData>())
            .is_some()
    }

    /// Returns `event`'s `CloseEvent` fields if `event` is a `CloseEvent`.
    pub fn close_event_fields(&self, event: Gc<'gc, Event>) -> Option<CloseEventFields> {
        let data = event.data.get(self.gc)?.downcast::<CloseEventData>()?;
        let data_ref = data.into_ref();
        Some(CloseEventFields {
            was_clean: data_ref.was_clean.get(),
            code: data_ref.code.get(),
            reason: data_ref.reason.clone(),
        })
    }
}

impl Dom {
    /// Numbers its sockets from `ids`, the renderer's count of requests,
    /// shared with the main thread and every worker thread on one browser
    /// control channel.
    pub fn set_websocket_ids(&mut self, ids: WebSocketIds) {
        self.changes.websocket_ids = WebSocketIdSource(ids);
    }

    /// Installs the host callback used by [`Cx::submit_websocket_command`] to
    /// hand validated WebSocket operations straight to the renderer's
    /// `WebSocketManager`. Without one, commands accumulate for
    /// [`Self::take_websocket_commands`] (tests).
    pub fn set_websocket_submitter(&mut self, submitter: WebSocketSubmitter) {
        self.changes.websocket_submitter = Some(submitter);
    }

    /// Drains queued WebSocket commands accumulated when no submitter is set.
    pub fn take_websocket_commands(&self) -> Vec<WebSocketCommand> {
        self.changes.websocket_commands.take()
    }
}
