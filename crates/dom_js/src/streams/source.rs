//! Reusable host-backed readable stream sources for `dom_js` (corresponding to
//! Blink's `BlobBytesConsumer` / `DataPipeBytesConsumer` bridge into
//! `core/streams/`).
//!
//! Each stream holds only a numeric `source_id` split across two V8 internal
//! fields on a tagged state record. Rust stores the backing state (byte slice,
//! pull-driven remote blob handle, or optional streaming UTF-8 decoder) inside
//! [`HostByteSources`] on [`super::StreamsCache`]. A `v8::Weak::with_finalizer`
//! handle records collected stream state IDs into a deferred `dead` queue
//! (mirroring `crate::strings::StringCache`), while strong `v8::Global` roots
//! exist solely during an in-flight asynchronous pull.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dom_api::{BlobPullResult, BlobReadEvent, BlobReadSink};
use rustc_hash::FxHashMap;

use super::byte::{
    BALGO_HOST_CANCEL, BALGO_HOST_PULL, byob_request_view, byte_controller_close,
    byte_controller_enqueue, byte_controller_error, byte_controller_get_byob_request,
    byte_controller_pending_byob_len, byte_controller_respond, create_byte_stream_internal,
    make_byte_tagged_algo,
};
use super::common::{
    Brand, get_i32, has_brand, new_promise_pair, new_record, promise_resolved_undefined,
    relevant_context, resolve_record, set_i32, type_error,
};
use super::readable::{
    ALGO_HOST_CANCEL, ALGO_HOST_PULL, create_readable_stream_internal, default_controller_close,
    default_controller_enqueue, default_controller_error, make_tagged_algo,
};
use crate::state;
use crate::templates::string as v8_str;

/// Maximum bytes pulled per underlying-source `pull()` call (matches
/// `protocol::blob::BLOB_READ_CHUNK_BYTES`).
pub(super) const HOST_CHUNK_BYTES: usize = 64 * 1024;

// --- V8 state record holding the 64-bit host source identifier ---
const HSRC_ID_LO: usize = 0;
const HSRC_ID_HI: usize = 1;
const HSRC_FIELDS: usize = 2;

const NOT_READABLE_NAME: &str = "NotReadableError";
const NOT_READABLE_MESSAGE: &str = "The requested file could not be read.";

/// Underlying byte source owned by [`HostByteSources`]. Future host stream
/// producers (such as streaming Fetch response bodies) attach additional
/// variants here to share pull/cancel dispatch, BYOB writing, and GC cleanup.
pub(super) enum HostByteSource {
    Memory {
        bytes: Arc<[u8]>,
        cursor: usize,
        end: usize,
    },
    RemoteBlob {
        /// Kept until the first `pull()` lazily opens the remote read so
        /// unconsumed streams issue no IPC and occupy no concurrent-read slot.
        handle: Option<dom::RemoteBlob>,
        offset: u64,
        len: u64,
        read_id: Option<u64>,
    },
    Broken,
}

impl HostByteSource {
    pub(super) fn from_blob_data(data: &dom::BlobData) -> Self {
        match data.backing() {
            dom::BlobBacking::InMemory { bytes, range } => Self::Memory {
                bytes: Arc::clone(bytes),
                cursor: range.start,
                end: range.end.min(bytes.len()),
            },
            dom::BlobBacking::Remote { handle, range } => Self::RemoteBlob {
                handle: Some(handle.clone()),
                offset: range.start,
                len: data.size(),
                read_id: None,
            },
            dom::BlobBacking::Broken => Self::Broken,
        }
    }

    pub(super) fn from_body_data(data: &dom::BodyData) -> Self {
        Self::from_blob_data(&data.to_blob_data(String::new()))
    }

    fn remote_read_id(&self) -> Option<u64> {
        match self {
            Self::RemoteBlob { read_id, .. } => *read_id,
            Self::Memory { .. } | Self::Broken => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum StreamKind {
    Bytes,
    Utf8Text,
}

enum HostStreamMode {
    Bytes,
    Utf8Text { decoder: encoding_rs::Decoder },
}

struct InFlightPull {
    context: v8::Global<v8::Context>,
    controller: v8::Global<v8::Object>,
    resolver: v8::Global<v8::Object>,
}

/// Strong roots extracted when an asynchronous remote blob event resumes a
/// parked `pull()` inside the stream's creation context.
pub(crate) struct PendingRemotePull {
    source_id: u64,
    context: v8::Global<v8::Context>,
    controller: v8::Global<v8::Object>,
    resolver: v8::Global<v8::Object>,
}

impl PendingRemotePull {
    pub(crate) fn context(&self) -> &v8::Global<v8::Context> {
        &self.context
    }
}

struct HostSourceEntry {
    source: HostByteSource,
    mode: HostStreamMode,
    // Dropped only on entry removal (never from inside its own finalizer).
    _weak: v8::Weak<v8::Object>,
    in_flight: Option<InFlightPull>,
}

/// Isolate-scoped table of live host-backed stream sources.
pub(super) struct HostByteSources {
    next_id: u64,
    // `Rc<RefCell<_>>` is touched strictly when registering a weak finalizer
    // and draining finalized IDs inside `prune()` / `cancel_all()`.
    dead: Rc<RefCell<Vec<u64>>>,
    entries: FxHashMap<u64, HostSourceEntry>,
    remote_to_source: FxHashMap<u64, u64>,
}

impl Default for HostByteSources {
    fn default() -> Self {
        Self {
            next_id: 1,
            dead: Rc::new(RefCell::new(Vec::new())),
            entries: FxHashMap::default(),
            remote_to_source: FxHashMap::default(),
        }
    }
}

impl HostByteSources {
    fn remove_entry(&mut self, source_id: u64) -> Option<HostSourceEntry> {
        let entry = self.entries.remove(&source_id)?;
        if let Some(read_id) = entry.source.remote_read_id() {
            self.remote_to_source.remove(&read_id);
        }
        Some(entry)
    }

    fn prune(&mut self, sink: Option<&dyn BlobReadSink>) {
        let dead_ids: Vec<u64> = std::mem::take(&mut *self.dead.borrow_mut());
        for source_id in dead_ids {
            if let Some(entry) = self.remove_entry(source_id)
                && let Some(read_id) = entry.source.remote_read_id()
                && let Some(sink) = sink
            {
                sink.cancel_read(read_id);
            }
        }
    }

    fn alloc_id(&mut self) -> Option<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        Some(id)
    }

    pub(super) fn take_in_flight_remote(&mut self, read_id: u64) -> Option<PendingRemotePull> {
        let &source_id = self.remote_to_source.get(&read_id)?;
        let entry = self.entries.get_mut(&source_id)?;
        let in_flight = entry.in_flight.take()?;
        Some(PendingRemotePull {
            source_id,
            context: in_flight.context,
            controller: in_flight.controller,
            resolver: in_flight.resolver,
        })
    }

    pub(super) fn cancel_all(&mut self, sink: Option<&dyn BlobReadSink>) {
        self.dead.borrow_mut().clear();
        self.remote_to_source.clear();
        let entries = std::mem::take(&mut self.entries);
        if let Some(sink) = sink {
            for entry in entries.into_values() {
                if let Some(read_id) = entry.source.remote_read_id() {
                    sink.cancel_read(read_id);
                }
            }
        }
    }
}

enum ChunkBytes {
    Shared {
        bytes: Arc<[u8]>,
        start: usize,
        end: usize,
    },
    Owned(Vec<u8>),
}

impl ChunkBytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Shared { bytes, start, end } => &bytes[*start..*end],
            Self::Owned(bytes) => bytes,
        }
    }
}

enum RawPoll {
    Chunk(ChunkBytes),
    Eof,
    Error,
    Pending,
}

enum PullAction {
    BytesChunk(ChunkBytes),
    BytesEof,
    TextChunk(String),
    TextEof(Option<String>),
    Error(StreamKind),
    Pending,
    Noop,
}

pub(super) fn encode_source_id(id: u64) -> (i32, i32) {
    let [b0, b1, b2, b3, b4, b5, b6, b7] = id.to_le_bytes();
    (
        i32::from_le_bytes([b0, b1, b2, b3]),
        i32::from_le_bytes([b4, b5, b6, b7]),
    )
}

pub(super) fn decode_source_id(
    scope: &mut v8::PinScope<'_, '_>,
    record: v8::Local<'_, v8::Object>,
) -> u64 {
    let [b0, b1, b2, b3] = get_i32(scope, record, HSRC_ID_LO).to_le_bytes();
    let [b4, b5, b6, b7] = get_i32(scope, record, HSRC_ID_HI).to_le_bytes();
    u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
}

/// Installs WebIDL `stream()` and `textStream()` operations directly on
/// `Blob.prototype` (inherited by `File`; JS-only so engine-neutral DOM
/// interfaces stay unchanged).
pub(crate) fn install_blob_methods<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
) {
    install_blob_method(scope, prototype, signature, "stream", blob_stream_cb);
    install_blob_method(
        scope,
        prototype,
        signature,
        "textStream",
        blob_text_stream_cb,
    );
}

fn install_blob_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
    name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let func = v8::FunctionTemplate::builder(callback)
        .signature(signature)
        .length(0)
        .build(scope);
    func.remove_prototype();
    let key = v8_str(scope, name);
    prototype.set_with_attr(key.into(), func.into(), v8::PropertyAttribute::NONE);
}

fn blob_stream_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<'_>,
) {
    blob_open_stream(scope, args, rv, StreamKind::Bytes);
}

fn blob_text_stream_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<'_>,
) {
    blob_open_stream(scope, args, rv, StreamKind::Utf8Text);
}

fn blob_open_stream(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
    kind: StreamKind,
) {
    let this_obj = args.this();
    let data = state::scope(scope).and_then(|mut dom_scope| {
        let (state, mut no_gc) = dom_scope.state();
        state.dom.read(|cx| {
            let blob = no_gc.unwrap::<dom::Blob>(cx.gc, this_obj)?;
            Some(cx.blob_data(blob).clone())
        })
    });
    let Some(data) = data else {
        let err = type_error(scope, "Illegal invocation");
        scope.throw_exception(err);
        return;
    };
    // Construct the returned stream in `this`'s relevant realm (so methods
    // borrowed from a detached frame still target the receiver's realm).
    let realm = relevant_context(scope, this_obj);
    let cs = &mut v8::ContextScope::new(scope, realm);
    if let Some(stream) = create_host_stream(cs, HostByteSource::from_blob_data(&data), kind) {
        rv.set(stream.into());
    }
}

pub(super) fn create_host_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: HostByteSource,
    kind: StreamKind,
) -> Option<v8::Local<'s, v8::Object>> {
    let state_rec = new_record(scope, HSRC_FIELDS)?;
    let (source_id, dead_weak) = {
        let mut dom_scope = state::scope(scope)?;
        let (st, _) = dom_scope.state_mut();
        let sink = st.caches.blob_reads.sink.as_deref();
        st.caches.streams.host_sources.prune(sink);
        let id = st.caches.streams.host_sources.alloc_id()?;
        let dead = Rc::downgrade(&st.caches.streams.host_sources.dead);
        (id, dead)
    };
    let (lo, hi) = encode_source_id(source_id);
    set_i32(scope, state_rec, HSRC_ID_LO, lo);
    set_i32(scope, state_rec, HSRC_ID_HI, hi);
    let weak = v8::Weak::with_finalizer(
        scope,
        state_rec,
        Box::new(move |_| {
            if let Some(dead) = dead_weak.upgrade() {
                dead.borrow_mut().push(source_id);
            }
        }),
    );
    let mode = match kind {
        StreamKind::Bytes => HostStreamMode::Bytes,
        StreamKind::Utf8Text => HostStreamMode::Utf8Text {
            decoder: encoding_rs::UTF_8.new_decoder(),
        },
    };
    {
        let mut dom_scope = state::scope(scope)?;
        let (st, _) = dom_scope.state_mut();
        st.caches.streams.host_sources.entries.insert(
            source_id,
            HostSourceEntry {
                source,
                mode,
                _weak: weak,
                in_flight: None,
            },
        );
    }
    let stream = match kind {
        StreamKind::Bytes => {
            let pull = make_byte_tagged_algo(scope, BALGO_HOST_PULL, state_rec);
            let cancel = make_byte_tagged_algo(scope, BALGO_HOST_CANCEL, state_rec);
            match (pull, cancel) {
                (Some(pull), Some(cancel)) => create_byte_stream_internal(scope, pull, cancel),
                _ => None,
            }
        }
        StreamKind::Utf8Text => {
            let pull = make_tagged_algo(scope, ALGO_HOST_PULL, state_rec);
            let cancel = make_tagged_algo(scope, ALGO_HOST_CANCEL, state_rec);
            match (pull, cancel) {
                (Some(pull), Some(cancel)) => {
                    create_readable_stream_internal(scope, pull, cancel, 0.0, None)
                }
                _ => None,
            }
        }
    };
    if stream.is_none()
        && let Some(mut dom_scope) = state::scope(scope)
    {
        let (st, _) = dom_scope.state_mut();
        st.caches.streams.host_sources.remove_entry(source_id);
    }
    stream
}

pub(super) fn host_stream_pull<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state_rec: v8::Local<'_, v8::Object>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let source_id = decode_source_id(scope, state_rec);
    let realm = relevant_context(scope, controller);
    let cs = &mut v8::ContextScope::new(scope, realm);
    let controller = v8::Local::new(cs, controller);
    let max_bytes = compute_max_bytes(cs, controller);
    let action = advance_source(cs, source_id, None, max_bytes);
    if matches!(action, PullAction::Pending) {
        let (resolver, promise) = new_promise_pair(cs)?;
        let context_global = v8::Global::new(cs, realm);
        let controller_global = v8::Global::new(cs, controller);
        let resolver_global = v8::Global::new(cs, resolver);
        let stored = state::scope(cs).is_some_and(|mut dom_scope| {
            let (st, _) = dom_scope.state_mut();
            let Some(entry) = st.caches.streams.host_sources.entries.get_mut(&source_id) else {
                return false;
            };
            entry.in_flight = Some(InFlightPull {
                context: context_global,
                controller: controller_global,
                resolver: resolver_global,
            });
            true
        });
        if stored {
            return Some(promise);
        }
        return promise_resolved_undefined(cs);
    }
    apply_pull_action(cs, controller, action);
    promise_resolved_undefined(cs)
}

pub(super) fn host_stream_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state_rec: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let source_id = decode_source_id(scope, state_rec);
    if let Some(mut dom_scope) = state::scope(scope) {
        let (st, _) = dom_scope.state_mut();
        let sink = st.caches.blob_reads.sink.as_deref();
        let sources = &mut st.caches.streams.host_sources;
        sources.prune(sink);
        if let Some(entry) = sources.remove_entry(source_id)
            && let Some(read_id) = entry.source.remote_read_id()
            && let Some(sink) = sink
        {
            sink.cancel_read(read_id);
        }
    }
    promise_resolved_undefined(scope)
}

/// Resumes a parked asynchronous host pull inside `pending.context()`.
pub(crate) fn finish_remote_blob_pull(
    scope: &mut v8::PinScope<'_, '_>,
    pending: PendingRemotePull,
    event: BlobReadEvent,
) {
    let initial = match event {
        BlobReadEvent::Chunk(bytes) => RawPoll::Chunk(ChunkBytes::Owned(bytes)),
        BlobReadEvent::Eof => RawPoll::Eof,
        BlobReadEvent::Error => RawPoll::Error,
        BlobReadEvent::Progress { .. } | BlobReadEvent::Complete(_) => return,
    };
    let controller = v8::Local::new(scope, &pending.controller);
    let max_bytes = compute_max_bytes(scope, controller);
    let action = advance_source(scope, pending.source_id, Some(initial), max_bytes);
    if matches!(action, PullAction::Pending) {
        // An empty decoded UTF-8 text chunk (e.g. leading BOM or split lead
        // bytes) re-armed the remote pipe; keep waiting on the same pull promise.
        if let Some(mut dom_scope) = state::scope(scope) {
            let (st, _) = dom_scope.state_mut();
            if let Some(entry) = st
                .caches
                .streams
                .host_sources
                .entries
                .get_mut(&pending.source_id)
            {
                entry.in_flight = Some(InFlightPull {
                    context: pending.context,
                    controller: pending.controller,
                    resolver: pending.resolver,
                });
                return;
            }
        }
    } else {
        apply_pull_action(scope, controller, action);
    }
    let resolver = v8::Local::new(scope, &pending.resolver);
    let undef = v8::undefined(scope).into();
    resolve_record(scope, resolver, undef);
}

fn compute_max_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> usize {
    if !has_brand(
        scope,
        controller.into(),
        Brand::ReadableByteStreamController,
    ) {
        return HOST_CHUNK_BYTES;
    }
    byte_controller_pending_byob_len(scope, controller)
        .filter(|&len| len > 0)
        .map_or(HOST_CHUNK_BYTES, |len| len.min(HOST_CHUNK_BYTES))
}

fn decode_utf8_chunk(
    decoder: &mut encoding_rs::Decoder,
    input: &[u8],
    last: bool,
) -> Option<String> {
    let capacity = decoder.max_utf8_buffer_length(input.len())?;
    let mut out = String::with_capacity(capacity);
    let _ = decoder.decode_to_string(input, &mut out, last);
    Some(out)
}

fn poll_entry_source(
    entry: &mut HostSourceEntry,
    blob_reads: &mut state::RemoteBlobState,
    remote_to_source: &mut FxHashMap<u64, u64>,
    source_id: u64,
    max_bytes: usize,
) -> RawPoll {
    match &mut entry.source {
        HostByteSource::Memory { bytes, cursor, end } => {
            if *cursor >= *end {
                return RawPoll::Eof;
            }
            let start = *cursor;
            let chunk_end = start.saturating_add(max_bytes).min(*end);
            *cursor = chunk_end;
            RawPoll::Chunk(ChunkBytes::Shared {
                bytes: Arc::clone(bytes),
                start,
                end: chunk_end,
            })
        }
        HostByteSource::RemoteBlob {
            handle,
            offset,
            len,
            read_id,
        } => {
            if *len == 0 {
                return RawPoll::Eof;
            }
            let id = match *read_id {
                Some(id) => id,
                None => {
                    let Some(handle) = handle.take() else {
                        return RawPoll::Error;
                    };
                    let id = blob_reads.next_id();
                    let Some(sink) = blob_reads.sink.as_deref() else {
                        return RawPoll::Error;
                    };
                    sink.start_stream_read(id, handle, *offset, *len);
                    *read_id = Some(id);
                    remote_to_source.insert(id, source_id);
                    id
                }
            };
            let Some(sink) = blob_reads.sink.as_deref() else {
                return RawPoll::Error;
            };
            match sink.pull_read(id, max_bytes) {
                BlobPullResult::Chunk(bytes) => RawPoll::Chunk(ChunkBytes::Owned(bytes)),
                BlobPullResult::Eof => RawPoll::Eof,
                BlobPullResult::Error => RawPoll::Error,
                BlobPullResult::Pending => RawPoll::Pending,
            }
        }
        HostByteSource::Broken => RawPoll::Error,
    }
}

/// Runs the shared synchronous/asynchronous poll transition without invoking V8
/// script or controller callbacks while `state` is borrowed.
fn advance_source(
    scope: &mut v8::PinScope<'_, '_>,
    source_id: u64,
    mut initial: Option<RawPoll>,
    max_bytes: usize,
) -> PullAction {
    let Some(mut dom_scope) = state::scope(scope) else {
        return PullAction::Noop;
    };
    let (st, _) = dom_scope.state_mut();
    let blob_reads = &mut *st.caches.blob_reads;
    let sources = &mut st.caches.streams.host_sources;
    sources.prune(blob_reads.sink.as_deref());
    loop {
        let Some(entry) = sources.entries.get_mut(&source_id) else {
            return PullAction::Noop;
        };
        let raw = match initial.take() {
            Some(poll) => poll,
            None => poll_entry_source(
                entry,
                blob_reads,
                &mut sources.remote_to_source,
                source_id,
                max_bytes,
            ),
        };
        let action = match (&mut entry.mode, raw) {
            (HostStreamMode::Bytes, RawPoll::Chunk(chunk)) => {
                if chunk.as_slice().is_empty() {
                    continue;
                }
                return PullAction::BytesChunk(chunk);
            }
            (HostStreamMode::Bytes, RawPoll::Eof) => PullAction::BytesEof,
            (HostStreamMode::Bytes, RawPoll::Error) => PullAction::Error(StreamKind::Bytes),
            (HostStreamMode::Bytes, RawPoll::Pending) => return PullAction::Pending,
            (HostStreamMode::Utf8Text { decoder }, RawPoll::Chunk(chunk)) => {
                match decode_utf8_chunk(decoder, chunk.as_slice(), false) {
                    Some(text) if text.is_empty() => continue,
                    Some(text) => return PullAction::TextChunk(text),
                    None => PullAction::Error(StreamKind::Utf8Text),
                }
            }
            (HostStreamMode::Utf8Text { decoder }, RawPoll::Eof) => {
                match decode_utf8_chunk(decoder, &[], true) {
                    Some(tail) => PullAction::TextEof((!tail.is_empty()).then_some(tail)),
                    None => PullAction::Error(StreamKind::Utf8Text),
                }
            }
            (HostStreamMode::Utf8Text { .. }, RawPoll::Error) => {
                PullAction::Error(StreamKind::Utf8Text)
            }
            (HostStreamMode::Utf8Text { .. }, RawPoll::Pending) => return PullAction::Pending,
        };
        sources.remove_entry(source_id);
        return action;
    }
}

fn not_readable_error<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    if let Some(mut dom_scope) = state::scope(scope)
        && let Some(exc) = crate::exception::new_dom_exception(
            &mut dom_scope,
            NOT_READABLE_NAME,
            NOT_READABLE_MESSAGE,
        )
    {
        return exc.into();
    }
    type_error(scope, NOT_READABLE_MESSAGE)
}

fn write_bytes_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    bytes: &[u8],
) {
    if let Some(req) = byte_controller_get_byob_request(scope, controller)
        && let Some(view) = byob_request_view(scope, req)
        && !bindings::classify_view(scope, &view).detached
        && view.byte_length() >= bytes.len()
        && let Some(buffer) = view.buffer(scope)
    {
        let store = buffer.get_backing_store();
        if bindings::write_backing_store_bytes(&store, view.byte_offset(), bytes) {
            let written = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            v8::tc_scope!(let tc, scope);
            let _ = byte_controller_respond(tc, controller, written);
            return;
        }
    }
    let ab = v8::ArrayBuffer::new(scope, bytes.len());
    let store = ab.get_backing_store();
    if !bindings::write_backing_store_bytes(&store, 0, bytes) {
        let err = not_readable_error(scope);
        byte_controller_error(scope, controller, err);
        return;
    }
    let Some(view) = v8::Uint8Array::new(scope, ab, 0, bytes.len()) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = byte_controller_enqueue(tc, controller, view.into());
}

fn close_byte_controller(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    // Capture the TypeError thrown by `byte_controller_close` when a partially
    // filled typed-array BYOB request is not aligned to `elementSize` (the
    // controller has already been errored). Follow File API's "get stream" by
    // calling `respond(0)` so a pending BYOB reader resolves with `done: true`.
    v8::tc_scope!(let tc, scope);
    if byte_controller_close(tc, controller).is_some()
        && byte_controller_pending_byob_len(tc, controller).is_some()
    {
        let _ = byte_controller_respond(tc, controller, 0);
    }
}

fn enqueue_text_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    text: &str,
) -> bool {
    let Some(value) = v8::String::new(scope, text) else {
        let err = not_readable_error(scope);
        default_controller_error(scope, controller, err);
        return false;
    };
    v8::tc_scope!(let tc, scope);
    let _ = default_controller_enqueue(tc, controller, value.into());
    true
}

fn apply_pull_action(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    action: PullAction,
) {
    match action {
        PullAction::BytesChunk(chunk) => write_bytes_chunk(scope, controller, chunk.as_slice()),
        PullAction::BytesEof => close_byte_controller(scope, controller),
        PullAction::TextChunk(text) => {
            let _ = enqueue_text_chunk(scope, controller, &text);
        }
        PullAction::TextEof(tail) => {
            if let Some(tail) = tail
                && !enqueue_text_chunk(scope, controller, &tail)
            {
                return;
            }
            default_controller_close(scope, controller);
        }
        PullAction::Error(StreamKind::Bytes) => {
            let err = not_readable_error(scope);
            byte_controller_error(scope, controller, err);
        }
        PullAction::Error(StreamKind::Utf8Text) => {
            let err = not_readable_error(scope);
            default_controller_error(scope, controller, err);
        }
        PullAction::Pending | PullAction::Noop => {}
    }
}
