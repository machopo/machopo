//! WHATWG HTML Server-Sent Events DOM backing (`EventSource`; Blink's
//! `modules/eventsource/event_source.cc` and `event_source_parser.cc`).
//!
//! `EventSource` is backed by [`EventTargetImpl`] with a GC-traced
//! [`EventSourceData`] payload whose plain state lives in a boxed
//! [`EventSourceState`] moved out during updates (`with_event_source_state`).
//! Outbound host commands are delivered immediately via
//! [`Dom::set_event_source_submitter`] (falling back to an in-DOM queue
//! drained by [`Dom::take_event_source_commands`] when no submitter is
//! attached in tests). Active connections remain strongly rooted on
//! [`ExecutionContext::event_sources`] until they reach `CLOSED` or their
//! owning document/worker is discarded.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use base::SequenceNumber;
use elise::{Gc, GcObject, HeapVector, LocalExternal, Member, Persistent};
use encoding_rs::{CoderResult, Decoder, UTF_8};
use gfx::NodeId;

use crate::{
    Cx, Dom, EventTargetImpl, ExecutionContext, NativeAction, NodeRef, ReferrerPolicy, sites,
};

/// Default reconnection time in milliseconds (WHATWG HTML §9.2.2).
pub const DEFAULT_EVENT_SOURCE_RECONNECTION_TIME_MS: u64 = 3_000;

/// Maximum UTF-8 byte length permitted for an `EventSource` `id:` value
/// (mirrors `protocol::network::MAX_LAST_EVENT_ID_BYTES`).
pub const MAX_EVENT_SOURCE_LAST_EVENT_ID_BYTES: usize = 64 * 1024;

/// Maximum total buffered parser memory per stream (`current_line` +
/// `data_buffer` + `event_type_buffer` + `last_event_id_buffer`).
pub const MAX_EVENT_SOURCE_BUFFER_BYTES: usize = 64 * 1024 * 1024;

/// Maximum input chunk size decoded per iteration inside [`EventSourceParser`]
/// so transient scratch buffers stay small even on large transport reads.
const DECODE_SLICE_BYTES: usize = 8 * 1024;

/// Shrink reusable line/data buffers back to a modest capacity after handling
/// an unusually large single event.
const RETAINED_BUFFER_CAP_BYTES: usize = 64 * 1024;

/// Per-`Dom` monotonically increasing `EventSource` connection identifier source.
pub(crate) struct EventSourceIdSource(pub(crate) RefCell<SequenceNumber<u64>>);

impl Default for EventSourceIdSource {
    fn default() -> Self {
        Self(RefCell::new(SequenceNumber::starting_at(1)))
    }
}

/// Host callback receiving validated `EventSource` commands synchronously when
/// script constructs an `EventSource`, calls `close()`, reconnects, calls
/// `window.stop()`, or discards a document/worker.
pub type EventSourceSubmitter = Box<dyn Fn(EventSourceCommand)>;

/// `EventSource.readyState` constants (WHATWG HTML §9.2.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u16)]
pub enum EventSourceReadyState {
    #[default]
    Connecting = 0,
    Open = 1,
    Closed = 2,
}

/// Engine- and IPC-agnostic outbound command emitted by the DOM `EventSource` layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventSourceCommand {
    Connect {
        connection_id: u64,
        /// Owning document's node id for window realms (used for DevTools
        /// frame association), or `None` for worker realms.
        document: Option<NodeId>,
        /// Owning document's committed loader id for window realms (resolved
        /// through ancestor frames for `about:blank`), or `None` when
        /// discarded, loaderless, or originating in a worker realm.
        loader: Option<u64>,
        url: String,
        with_credentials: bool,
        last_event_id: String,
        initiator: String,
        referrer: Option<String>,
        referrer_policy: ReferrerPolicy,
        upgrade_if_insecure: bool,
    },
    Cancel {
        connection_id: u64,
    },
    /// A connection its document's CSP or Mixed Content policy refused (told
    /// to its console as it was asked for): never made, it fails as one the
    /// network refused would, and isn't tried again.
    Refused {
        connection_id: u64,
        reason: crate::RefusalReason,
    },
}

/// Inbound `EventSource` task queued onto the owning [`ExecutionContext`] task
/// queue as `ElementTaskKind::EventSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventSourceTaskEvent {
    /// Transitions `CONNECTING -> OPEN` and fires trusted `Event("open")`.
    Open,
    /// Dispatches a trusted `MessageEvent` with `event_type`, `data`,
    /// `last_event_id`, and `origin`.
    Message {
        event_type: String,
        data: String,
        last_event_id: String,
        origin: String,
    },
    /// Transitions to `CONNECTING`, fires trusted `Event("error")`, and if not
    /// closed by the error listener schedules a reconnect timer.
    Reconnect,
    /// Transitions to `CLOSED`, fires trusted `Event("error")`, and unroots
    /// the `EventSource`.
    FailConnection,
}

/// Fatal local parser failure conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSourceParseError {
    BufferLimitExceeded,
    LastEventIdTooLong,
}

/// Item emitted incrementally by [`EventSourceParser::feed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventSourceParsed {
    /// Updates the `EventSource`'s persistent last event ID string (emitted
    /// even when a blank line has an empty `data` buffer per HTML §9.2.6).
    LastEventId(String),
    /// Dispatches a completed event (with `data` already stripped of its single
    /// trailing `\n` and `event_type` defaulted to `"message"`).
    Event {
        event_type: String,
        data: String,
        last_event_id: String,
    },
    /// Updates the `EventSource`'s reconnection time in milliseconds.
    Retry(u64),
}

/// Incremental WHATWG HTML §9.2.6 `text/event-stream` parser (Blink's
/// `EventSourceParser`).
pub struct EventSourceParser {
    decoder: Decoder,
    pending_cr: bool,
    current_line: String,
    data_buffer: String,
    event_type_buffer: String,
    last_event_id_buffer: String,
    max_buffer_bytes: usize,
    max_last_event_id_bytes: usize,
}

impl EventSourceParser {
    /// Creates a new stream parser initialized with the `EventSource`'s
    /// current persistent `last_event_id` string.
    pub fn new(initial_last_event_id: String) -> Self {
        Self::new_with_limits(
            initial_last_event_id,
            MAX_EVENT_SOURCE_BUFFER_BYTES,
            MAX_EVENT_SOURCE_LAST_EVENT_ID_BYTES,
        )
    }

    /// Creates a stream parser with custom byte caps (for tests).
    pub fn new_with_limits(
        initial_last_event_id: String,
        max_buffer_bytes: usize,
        max_last_event_id_bytes: usize,
    ) -> Self {
        Self {
            decoder: UTF_8.new_decoder_with_bom_removal(),
            pending_cr: false,
            current_line: String::new(),
            data_buffer: String::new(),
            event_type_buffer: String::new(),
            last_event_id_buffer: initial_last_event_id,
            max_buffer_bytes,
            max_last_event_id_bytes,
        }
    }

    /// Total bytes currently held across all four parser buffers.
    pub fn buffered_bytes(&self) -> usize {
        self.current_line
            .len()
            .saturating_add(self.data_buffer.len())
            .saturating_add(self.event_type_buffer.len())
            .saturating_add(self.last_event_id_buffer.len())
    }

    /// Decodes a raw transport byte chunk as UTF-8 (stripping only a single
    /// leading BOM across the stream) and returns all parsed items emitted by
    /// complete lines in this chunk.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<EventSourceParsed>, EventSourceParseError> {
        let mut out = Vec::new();
        let mut scratch = String::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = offset.saturating_add(DECODE_SLICE_BYTES).min(bytes.len());
            let mut slice = &bytes[offset..end];
            offset = end;
            while !slice.is_empty() {
                scratch.clear();
                let needed = self
                    .decoder
                    .max_utf8_buffer_length(slice.len())
                    .unwrap_or(slice.len().saturating_mul(3).saturating_add(4));
                if scratch.capacity() < needed {
                    scratch.reserve(needed.saturating_sub(scratch.capacity()));
                }
                let (result, read, _) = self.decoder.decode_to_string(slice, &mut scratch, false);
                if !scratch.is_empty() {
                    self.consume_decoded(&scratch, &mut out)?;
                }
                slice = &slice[read..];
                if result == CoderResult::InputEmpty {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Discards any incomplete trailing event or line upon EOF (HTML §9.2.6).
    pub fn finish(&mut self) {
        self.pending_cr = false;
        self.current_line.clear();
        self.data_buffer.clear();
        self.event_type_buffer.clear();
    }

    fn consume_decoded(
        &mut self,
        decoded: &str,
        out: &mut Vec<EventSourceParsed>,
    ) -> Result<(), EventSourceParseError> {
        let bytes = decoded.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if self.pending_cr {
                self.pending_cr = false;
                if bytes[i] == b'\n' {
                    i = i.saturating_add(1);
                    continue;
                }
            }
            let start = i;
            while i < bytes.len() && bytes[i] != b'\r' && bytes[i] != b'\n' {
                i = i.saturating_add(1);
            }
            if i > start {
                let segment = &decoded[start..i];
                if self.buffered_bytes().saturating_add(segment.len()) > self.max_buffer_bytes {
                    return Err(EventSourceParseError::BufferLimitExceeded);
                }
                self.current_line.push_str(segment);
            }
            if i < bytes.len() {
                let terminator = bytes[i];
                i = i.saturating_add(1);
                if terminator == b'\r' {
                    self.pending_cr = true;
                }
                self.process_line(out)?;
            }
        }
        Ok(())
    }

    fn process_line(
        &mut self,
        out: &mut Vec<EventSourceParsed>,
    ) -> Result<(), EventSourceParseError> {
        let line = std::mem::take(&mut self.current_line);
        if line.is_empty() {
            self.dispatch_event(out);
            return Ok(());
        }
        if line.starts_with(':') {
            self.restore_line_buffer(line);
            return Ok(());
        }
        let (field, value) = match line.split_once(':') {
            Some((name, rest)) => (name, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line.as_str(), ""),
        };
        let result = match field {
            "event" => {
                let next_total = self
                    .buffered_bytes()
                    .saturating_sub(self.event_type_buffer.len())
                    .saturating_add(value.len());
                if next_total > self.max_buffer_bytes {
                    Err(EventSourceParseError::BufferLimitExceeded)
                } else {
                    self.event_type_buffer.clear();
                    self.event_type_buffer.push_str(value);
                    Ok(())
                }
            }
            "data" => {
                let added = value.len().saturating_add(1);
                if self.buffered_bytes().saturating_add(added) > self.max_buffer_bytes {
                    Err(EventSourceParseError::BufferLimitExceeded)
                } else {
                    self.data_buffer.push_str(value);
                    self.data_buffer.push('\n');
                    Ok(())
                }
            }
            "id" => {
                if value.contains('\0') {
                    Ok(())
                } else if value.len() > self.max_last_event_id_bytes {
                    Err(EventSourceParseError::LastEventIdTooLong)
                } else {
                    let next_total = self
                        .buffered_bytes()
                        .saturating_sub(self.last_event_id_buffer.len())
                        .saturating_add(value.len());
                    if next_total > self.max_buffer_bytes {
                        Err(EventSourceParseError::BufferLimitExceeded)
                    } else {
                        self.last_event_id_buffer.clear();
                        self.last_event_id_buffer.push_str(value);
                        Ok(())
                    }
                }
            }
            "retry" => {
                if let Some(ms) = parse_retry_ms(value) {
                    out.push(EventSourceParsed::Retry(ms));
                }
                Ok(())
            }
            _ => Ok(()),
        };
        self.restore_line_buffer(line);
        result
    }

    fn restore_line_buffer(&mut self, mut line: String) {
        line.clear();
        if line.capacity() <= RETAINED_BUFFER_CAP_BYTES {
            self.current_line = line;
        }
    }

    fn dispatch_event(&mut self, out: &mut Vec<EventSourceParsed>) {
        // HTML §9.2.6 step 1: commit `last_event_id_buffer` to the EventSource's
        // persistent last event ID string BEFORE checking if `data` is empty.
        let last_event_id = self.last_event_id_buffer.clone();
        if self.data_buffer.is_empty() {
            self.event_type_buffer.clear();
            out.push(EventSourceParsed::LastEventId(last_event_id));
            return;
        }
        let mut data = std::mem::take(&mut self.data_buffer);
        if data.ends_with('\n') {
            data.pop();
        }
        let event_type = if self.event_type_buffer.is_empty() {
            "message".to_owned()
        } else {
            std::mem::take(&mut self.event_type_buffer)
        };
        out.push(EventSourceParsed::Event {
            event_type,
            data,
            last_event_id,
        });
    }
}

fn parse_retry_ms(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut ms: u64 = 0;
    for byte in value.bytes() {
        let digit = u64::from(byte.saturating_sub(b'0'));
        ms = ms.saturating_mul(10).saturating_add(digit);
    }
    Some(ms)
}

/// Non-GC mutable state owned exclusively by [`EventSourceData`].
pub struct EventSourceState {
    /// Immutable serialized URL exposed by `EventSource.url`.
    pub url: String,
    /// Target URL used for subsequent reconnect requests (updated only by
    /// leading permanent `301`/`308` redirects).
    pub current_url: String,
    /// Serialized origin of the current stream's final URL (after redirects),
    /// stamped onto dispatched `MessageEvent`s.
    pub response_origin: String,
    pub with_credentials: bool,
    pub ready_state: EventSourceReadyState,
    /// Active transport connection id, or `None` while waiting to reconnect or closed.
    pub active_connection: Option<u64>,
    /// Whether the active connection already received a valid `200 text/event-stream` head.
    pub opened_current: bool,
    /// Whether a fatal error or `window.stop()` has already queued `FailConnection`.
    pub failing: bool,
    /// Persistent last event ID string (WHATWG HTML §9.2.2).
    pub last_event_id: String,
    /// Reconnection delay in milliseconds (defaults to `3000`).
    pub reconnection_time_ms: u64,
    /// Monotonic token invalidating cancelled/stale reconnect timers.
    pub reconnect_token: u64,
    /// Active incremental stream parser for an open `200 text/event-stream` response.
    pub parser: Option<EventSourceParser>,
    pub pending_events: VecDeque<EventSourceTaskEvent>,
}

/// GC-traced payload for `EventSource` (attached to [`EventTargetImpl::event_source`]).
#[derive(GcObject)]
pub struct EventSourceData {
    context: Member<ExecutionContext>,
    state: LocalExternal<Cell<Option<Box<EventSourceState>>>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// Allocates the next per-`Dom` `EventSource` connection identifier.
    pub fn next_event_source_connection_id(&self) -> u64 {
        self.changes.event_source_ids.0.borrow_mut().get_next()
    }

    /// Allocates a new `EventSource` bound to `context`, pins it as active
    /// until `CLOSED` or discarded, registers its initial `connection_id`, and
    /// returns `(target, connection_id)`.
    pub fn create_event_source(
        &self,
        context: Gc<'gc, ExecutionContext>,
        url: String,
        with_credentials: bool,
    ) -> (Gc<'gc, EventTargetImpl>, u64) {
        let connection_id = self.next_event_source_connection_id();
        let target = self.create_event_target();
        let state = EventSourceState {
            current_url: url.clone(),
            url,
            response_origin: String::new(),
            with_credentials,
            ready_state: EventSourceReadyState::Connecting,
            active_connection: Some(connection_id),
            opened_current: false,
            failing: false,
            last_event_id: String::new(),
            reconnection_time_ms: DEFAULT_EVENT_SOURCE_RECONNECTION_TIME_MS,
            reconnect_token: 0,
            parser: None,
            pending_events: VecDeque::new(),
        };
        let data = self.gc.alloc_in(
            &sites::OTHER,
            EventSourceDataInit {
                context: Some(context),
                state: LocalExternal::new(Cell::new(Some(Box::new(state)))),
            },
        );
        target.event_source.set(self.gc, Some(data));
        self.event_source_register_active(context, target);
        self.register_event_source_connection(connection_id, target);
        (target, connection_id)
    }

    pub fn is_event_source(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.event_source.get(self.gc).is_some()
    }

    pub fn event_source_context(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        target
            .event_source
            .get(self.gc)
            .and_then(|data| data.context.get(self.gc))
    }

    /// Returns the committed loader identifier for a non-discarded window
    /// execution context (inheriting through ancestor frames for `about:blank`),
    /// or `None` for worker contexts and discarded/loaderless documents.
    pub fn event_source_loader(&self, context: Gc<'gc, ExecutionContext>) -> Option<u64> {
        let document = self.context_document(context)?;
        if self.is_discarded(document) {
            return None;
        }
        self.document_loader(document).map(|entry| entry.loader)
    }

    /// Borrows `es`'s boxed [`EventSourceState`] by temporarily moving it out of
    /// its `Cell`. Callers must never re-enter `es` or run script inside `f`.
    pub fn with_event_source_state<R>(
        &self,
        es: Gc<'gc, EventTargetImpl>,
        f: impl FnOnce(&mut EventSourceState) -> R,
    ) -> R {
        let data = es.event_source.get(self.gc).expect("an EventSource");
        let cell = &data.into_ref().state;
        let mut state = cell
            .take()
            .expect("EventSource state must not be re-entered");
        let out = f(&mut state);
        cell.set(Some(state));
        out
    }

    /// Hands `command` directly to the installed submitter, or appends it to
    /// the local fallback queue when running without a host submitter.
    pub fn submit_event_source_command(&self, command: EventSourceCommand) {
        if let Some(submitter) = &self.changes.event_source_submitter {
            submitter(command);
        } else {
            let mut queued = self.changes.event_source_commands.take();
            queued.push(command);
            self.changes.event_source_commands.set(queued);
        }
    }

    /// Associates `connection_id` with `es` for O(1) inbound delivery.
    pub fn register_event_source_connection(
        &self,
        connection_id: u64,
        es: Gc<'gc, EventTargetImpl>,
    ) {
        self.changes
            .event_sources_by_connection
            .borrow_mut()
            .insert(connection_id, Persistent::new(self.gc, es));
    }

    /// Removes `connection_id` from the active connection lookup map.
    pub fn unregister_event_source_connection(&self, connection_id: u64) {
        self.changes
            .event_sources_by_connection
            .borrow_mut()
            .remove(&connection_id);
    }

    /// Looks up the active `EventSource` bound to `connection_id`.
    pub fn event_source_for_connection(
        &self,
        connection_id: u64,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        let active = self.changes.event_sources_by_connection.borrow();
        let persistent = active.get(&connection_id)?;
        Some(persistent.get(self.gc))
    }

    /// `violations` of the policies of the document or the worker's
    /// global of the `EventSource` on `connection_id`, which the browser
    /// found at a redirect of its request it followed itself: told as
    /// [`Self::csp_allows_request`] tells. None for a connection no longer
    /// here.
    pub fn report_event_source_csp_violations(
        &self,
        connection_id: u64,
        violations: Vec<site::csp::Violation>,
    ) {
        let Some(at) = self
            .event_source_for_connection(connection_id)
            .and_then(|es| self.event_source_context(es))
            .and_then(|context| self.csp_context(context))
        else {
            return;
        };
        self.report_csp_violations(at, violations);
    }

    /// Enqueues an [`EventSourceTaskEvent`] for `es` and schedules an
    /// `ElementTaskKind::EventSource` task on its owning context.
    pub fn queue_event_source_task_event(
        &self,
        es: Gc<'gc, EventTargetImpl>,
        event: EventSourceTaskEvent,
    ) -> bool {
        let Some(context) = self.event_source_context(es) else {
            return false;
        };
        let closed = self.with_event_source_state(es, |state| {
            if state.ready_state == EventSourceReadyState::Closed {
                return true;
            }
            state.pending_events.push_back(event);
            false
        });
        if closed {
            return false;
        }
        self.push_target_task(context, es, crate::window::EVENT_SOURCE, 0);
        true
    }

    /// Pops the next queued [`EventSourceTaskEvent`] waiting on `es`.
    pub fn pop_event_source_task_event(
        &self,
        es: Gc<'gc, EventTargetImpl>,
    ) -> Option<EventSourceTaskEvent> {
        self.with_event_source_state(es, |state| state.pending_events.pop_front())
    }

    /// Keeps `es` strongly rooted on `context` until `CLOSED` or discarded.
    fn event_source_register_active(
        &self,
        context: Gc<'gc, ExecutionContext>,
        es: Gc<'gc, EventTargetImpl>,
    ) {
        let list = match context.event_sources.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 2);
                context.event_sources.set(self.gc, Some(list));
                list
            }
        };
        list.push(self.gc, es);
    }

    /// Releases `es` from its [`ExecutionContext`]'s strong list and removes
    /// any active connection mapping.
    pub fn event_source_unregister_active(&self, es: Gc<'gc, EventTargetImpl>) {
        let conn = self.with_event_source_state(es, |state| state.active_connection.take());
        if let Some(connection_id) = conn {
            self.unregister_event_source_connection(connection_id);
        }
        let Some(context) = self.event_source_context(es) else {
            return;
        };
        let Some(list) = context.event_sources.get(self.gc) else {
            return;
        };
        let mut i = 0;
        while let Some(existing) = list.get(self.gc, i) {
            if Gc::ptr_eq(existing, es) {
                list.remove(self.gc, i);
            } else {
                i = i.saturating_add(1);
            }
        }
    }

    /// Silently aborts every active `EventSource` owned by `document` (used on
    /// navigation, discard, and frame teardown; fires no events).
    pub(crate) fn abort_document_event_sources(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        let context = self.window_context(window);
        self.abort_context_event_sources(context);
    }

    /// Silently aborts every active `EventSource` owned by `context` (cancels
    /// transport connections and reconnect timers, sets `CLOSED`, unroots).
    pub fn abort_context_event_sources(&self, context: Gc<'gc, ExecutionContext>) {
        let Some(list) = context.event_sources.get(self.gc) else {
            return;
        };
        let mut aborted_ids = Vec::with_capacity(list.len());
        while let Some(es) = list.get(self.gc, 0) {
            list.remove(self.gc, 0);
            self.cancel_target_timers(context, es, NativeAction::EventSourceReconnect);
            let conn = self.with_event_source_state(es, |state| {
                state.ready_state = EventSourceReadyState::Closed;
                state.failing = true;
                state.opened_current = false;
                state.parser = None;
                state.pending_events.clear();
                state.reconnect_token = state.reconnect_token.wrapping_add(1);
                state.active_connection.take()
            });
            if let Some(connection_id) = conn {
                aborted_ids.push(connection_id);
            }
        }
        {
            let mut active = self.changes.event_sources_by_connection.borrow_mut();
            for &connection_id in &aborted_ids {
                active.remove(&connection_id);
            }
        }
        for connection_id in aborted_ids {
            self.submit_event_source_command(EventSourceCommand::Cancel { connection_id });
        }
    }

    /// Stops all active `EventSource` connections owned by `document` for
    /// `window.stop()`: cancels active fetches and reconnect timers, discards
    /// queued events, and queues `FailConnection` on each non-closed source so
    /// each transitions to `CLOSED` and fires a trusted `error` event.
    pub fn stop_document_event_sources(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        let context = self.window_context(window);
        let Some(list) = context.event_sources.get(self.gc) else {
            return;
        };
        let mut to_cancel = Vec::new();
        let mut to_fail = Vec::new();
        let mut i = 0;
        while let Some(es) = list.get(self.gc, i) {
            i = i.saturating_add(1);
            let should_fail = self.with_event_source_state(es, |state| {
                if state.ready_state == EventSourceReadyState::Closed || state.failing {
                    return None;
                }
                state.failing = true;
                state.opened_current = false;
                state.parser = None;
                state.pending_events.clear();
                state.reconnect_token = state.reconnect_token.wrapping_add(1);
                Some(state.active_connection.take())
            });
            if let Some(conn) = should_fail {
                self.cancel_target_timers(context, es, NativeAction::EventSourceReconnect);
                if let Some(connection_id) = conn {
                    self.unregister_event_source_connection(connection_id);
                    to_cancel.push(connection_id);
                }
                to_fail.push(es);
            }
        }
        for connection_id in to_cancel {
            self.submit_event_source_command(EventSourceCommand::Cancel { connection_id });
        }
        for es in to_fail {
            let _ = self.queue_event_source_task_event(es, EventSourceTaskEvent::FailConnection);
        }
    }

    /// Number of active `EventSource` objects currently rooted by `context`.
    pub fn active_event_sources_for_testing(&self, context: Gc<'gc, ExecutionContext>) -> usize {
        context
            .event_sources
            .get(self.gc)
            .map_or(0, |list| list.len())
    }
}

impl Dom {
    /// Installs the host callback used by [`Cx::submit_event_source_command`]
    /// to hand validated `EventSource` operations straight to the renderer's
    /// `EventSourceManager`. Without one, commands accumulate for
    /// [`Self::take_event_source_commands`] (tests).
    pub fn set_event_source_submitter(&mut self, submitter: EventSourceSubmitter) {
        self.changes.event_source_submitter = Some(submitter);
    }

    /// Drains queued `EventSource` commands accumulated when no submitter is set.
    pub fn take_event_source_commands(&self) -> Vec<EventSourceCommand> {
        self.changes.event_source_commands.take()
    }
}
