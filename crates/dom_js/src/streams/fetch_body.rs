//! Fetch `Request` and `Response` `Body` mixin stream integration (Blink's
//! `core/fetch/body_stream_buffer.cc` paired with native
//! `ReadableStreamDefaultReader::Read` collection in `core/streams/`).
//!
//! Static `BodyData` payloads stay unmaterialized until script reads `.body`,
//! at which point a `type: "bytes"` `ReadableStream` backed by [`HostByteSource`]
//! is stored into the DOM object's `body_stream` `elise::JsEdge`. Native byte
//! collection (`READ_REQ_COLLECT_BYTES`) drives the internal default reader
//! directly with an iterative pump (avoiding script-visible `getReader()`,
//! `read()`, and `Promise.prototype.then` lookups) and tracks in-progress byte
//! buffers via `v8::Weak::with_finalizer` so abandoned pending reads release
//! both their `Vec<u8>` and unreachable promise resolver without creating GC
//! reference cycles.

use std::cell::RefCell;
use std::rc::Rc;

use dom::{ObjectRef, ObjectRoot};
use dom_api::BlobReadKind;
use dom_api::typed::BodyStreamState;
use elise::Persistent;
use rustc_hash::FxHashMap;

use super::byte::{byte_controller_close, byte_controller_error, create_byte_stream_internal};
use super::common::{
    Brand, clear_field, get_bool, get_opt_obj, has_brand, new_record, relevant_context, set_bool,
    set_field, set_i32, type_error,
};
use super::readable::{
    READ_REQ_COLLECT_BYTES, acquire_default_reader, create_readable_stream_internal,
    default_controller_close, default_reader_read, is_readable_stream_disturbed,
    is_readable_stream_locked, make_read_request, mark_readable_stream_disturbed,
    mark_reader_closed_handled, reader_generic_cancel, rs_controller, tee_readable_stream,
};
use super::source::{
    HostByteSource, StreamKind, create_host_stream, decode_source_id, encode_source_id,
};
use crate::state;
use crate::templates::string as v8_str;

// Internal fields on the V8 collector state record driving `READ_REQ_COLLECT_BYTES`.
const COL_ID_LO: usize = 0;
const COL_ID_HI: usize = 1;
const COL_READER: usize = 2;
const COL_IN_PUMP: usize = 3;
const COL_CONTINUE: usize = 4;
const COL_FIELDS: usize = 5;

const _: () = assert!(COL_ID_LO == 0 && COL_ID_HI == 1);

struct BodyCollectorEntry {
    sink: BodySink,
    _weak: v8::Weak<v8::Object>,
}

/// Where a body goes as it is read.
enum BodySink {
    /// All of it together, once it is over, to the `kind` of read whose
    /// promise is `promise_id`.
    Promise {
        promise_id: u64,
        kind: BlobReadKind,
        bytes: Vec<u8>,
    },
    /// Each piece to V8, which compiles it as it comes (Blink's
    /// `FetchDataLoaderForWasmStreaming`). None while V8 takes one: nothing
    /// of the isolate's state is borrowed then.
    Wasm(Option<v8::WasmStreaming<false>>),
}

impl BodySink {
    /// The body can't be read: a `TypeError` that says so for who waits for
    /// it, and for the stream `reader` reads, if it had one already.
    fn fail(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        reader: Option<v8::Local<'_, v8::Object>>,
        message: &str,
    ) {
        let promise = match self {
            Self::Promise { promise_id, .. } => state::scope(scope).and_then(|mut dom_scope| {
                let (st, mut no_gc) = dom_scope.state();
                let resolver = st.when_defined.get(&promise_id)?;
                Some(no_gc.local(resolver))
            }),
            Self::Wasm(_) => None,
        };
        let realm = match promise {
            Some(resolver) => {
                let promise = resolver.get_promise(scope);
                relevant_context(scope, promise.into())
            }
            None => scope.get_current_context(),
        };
        let cs = &mut v8::ContextScope::new(scope, realm);
        let err = type_error(cs, message);
        if let Some(reader) = reader
            && let Some(cancel) = reader_generic_cancel(cs, reader, err)
        {
            cancel.mark_as_handled();
        }
        self.reject(cs, err);
    }

    /// The body broke off with `error`.
    fn reject(self, scope: &mut v8::PinScope<'_, '_>, error: v8::Local<'_, v8::Value>) {
        match self {
            Self::Promise { promise_id, .. } => {
                let resolver = state::scope(scope).and_then(|mut dom_scope| {
                    dom_scope.state_mut().0.when_defined.remove(&promise_id)
                });
                if let Some(resolver) = resolver {
                    let _ = v8::Local::new(scope, resolver).reject(scope, error);
                }
            }
            Self::Wasm(Some(streaming)) => streaming.abort(Some(error)),
            Self::Wasm(None) => {}
        }
    }
}

/// Isolate-scoped table of active native `READ_REQ_COLLECT_BYTES` buffers.
///
/// Strong references to the stream and reader stay solely inside the V8 read
/// request queue and collector state record; Rust holds only a weak finalizer
/// handle so unreachable pending reads are reclaimed cleanly.
pub(super) struct BodyCollectors {
    next_id: u64,
    entries: FxHashMap<u64, BodyCollectorEntry>,
    dead: Rc<RefCell<Vec<u64>>>,
}

impl Default for BodyCollectors {
    fn default() -> Self {
        Self {
            next_id: 1,
            entries: FxHashMap::default(),
            dead: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl BodyCollectors {
    fn alloc_id(&mut self) -> Option<u64> {
        let start = self.next_id;
        loop {
            let candidate = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if !self.entries.contains_key(&candidate) {
                return Some(candidate);
            }
            if self.next_id == start {
                return None;
            }
        }
    }

    /// Lets go of the reads nothing can go on with any more. V8 has yet to
    /// be told, once nothing of the state is borrowed, that what it compiles
    /// of those returned won't be all there.
    fn prune(
        &mut self,
        when_defined: &mut FxHashMap<u64, v8::Global<v8::PromiseResolver>>,
    ) -> Vec<v8::WasmStreaming<false>> {
        let dead: Vec<u64> = self.dead.borrow_mut().drain(..).collect();
        let mut compiling = Vec::new();
        for id in dead {
            match self.entries.remove(&id).map(|entry| entry.sink) {
                Some(BodySink::Promise { promise_id, .. }) => {
                    when_defined.remove(&promise_id);
                }
                Some(BodySink::Wasm(streaming)) => compiling.extend(streaming),
                None => {}
            }
        }
        compiling
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.dead.borrow_mut().clear();
    }
}

/// Installs the JS-only WebIDL `body` getter on `Request.prototype`.
pub(crate) fn install_request_body_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
) {
    install_body_getter(scope, prototype, signature, request_body_getter_cb);
}

/// Installs the JS-only WebIDL `body` getter on `Response.prototype`.
pub(crate) fn install_response_body_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
) {
    install_body_getter(scope, prototype, signature, response_body_getter_cb);
}

fn install_body_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let getter = v8::FunctionTemplate::builder(callback)
        .signature(signature)
        .length(0)
        .build(scope);
    getter.remove_prototype();
    getter.set_class_name(v8_str(scope, "get body"));
    prototype.set_accessor_property(
        v8_str(scope, "body").into(),
        Some(getter),
        None,
        v8::PropertyAttribute::NONE,
    );
}

fn request_body_getter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_>,
) {
    open_body_getter(scope, args.this(), rv, true);
}

fn response_body_getter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_>,
) {
    open_body_getter(scope, args.this(), rv, false);
}

enum LazyBody<'s> {
    Existing(v8::Local<'s, v8::Value>),
    Null,
    Materialize {
        target: ObjectRoot,
        data: dom::BodyData,
        body_used: bool,
        abort_reason: Option<Option<v8::Local<'s, v8::Value>>>,
    },
    Invalid,
}

fn body_edge<'gc>(cx: &dom::Cx<'_, 'gc>, target: ObjectRef<'gc>) -> Option<&'gc elise::JsEdge> {
    match target {
        ObjectRef::Request(req) => Some(cx.request_body_stream_edge(req)),
        ObjectRef::Response(res) => Some(cx.response_body_stream_edge(res)),
        _ => None,
    }
}

fn load_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: &ObjectRoot,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut dom_scope = state::scope(scope)?;
    let (st, mut no_gc) = dom_scope.state();
    let value = st
        .dom
        .read(|cx| body_edge(cx, target.get(cx.gc)).and_then(|edge| no_gc.strong_value(edge)))?;
    v8::Local::<v8::Object>::try_from(value).ok()
}

fn store_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: &ObjectRoot,
    stream: v8::Local<'_, v8::Object>,
) {
    let stream = v8::Local::new(scope, stream);
    let Some(mut dom_scope) = state::scope(scope) else {
        return;
    };
    let (st, mut no_gc) = dom_scope.state_mut();
    st.dom.mutate(|cx| {
        if let Some(edge) = body_edge(cx, target.get(cx.gc)) {
            no_gc.set_strong(edge, stream);
        }
    });
}

fn open_body_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this_obj: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_>,
    is_request: bool,
) {
    let plan = match state::scope(scope) {
        None => LazyBody::Invalid,
        Some(mut dom_scope) => {
            let (st, mut no_gc) = dom_scope.state();
            st.dom.read(|cx| {
                if is_request {
                    let Some(req) = no_gc.unwrap::<dom::Request>(cx.gc, this_obj) else {
                        return LazyBody::Invalid;
                    };
                    if let Some(existing) = no_gc.strong_value(cx.request_body_stream_edge(req)) {
                        return LazyBody::Existing(existing);
                    }
                    let (body, body_used) =
                        cx.with_request_data(req, |d| (d.body.clone(), d.body_used));
                    let Some(data) = body else {
                        return LazyBody::Null;
                    };
                    LazyBody::Materialize {
                        target: cx.root_object(ObjectRef::Request(req)),
                        data,
                        body_used,
                        abort_reason: None,
                    }
                } else {
                    let Some(res) = no_gc.unwrap::<dom::Response>(cx.gc, this_obj) else {
                        return LazyBody::Invalid;
                    };
                    if let Some(existing) = no_gc.strong_value(cx.response_body_stream_edge(res)) {
                        return LazyBody::Existing(existing);
                    }
                    let (body, body_used) =
                        cx.with_response_data(res, |d| (d.body.clone(), d.body_used));
                    let Some(data) = body else {
                        return LazyBody::Null;
                    };
                    let abort_reason = cx
                        .response_signal(res)
                        .and_then(|signal| cx.abort_reason(signal))
                        .map(|edge| no_gc.strong_value(edge));
                    LazyBody::Materialize {
                        target: cx.root_object(ObjectRef::Response(res)),
                        data,
                        body_used,
                        abort_reason,
                    }
                }
            })
        }
    };

    match plan {
        LazyBody::Existing(existing) => rv.set(existing),
        LazyBody::Null => rv.set_null(),
        LazyBody::Invalid => {
            let err = type_error(scope, "Illegal invocation");
            scope.throw_exception(err);
        }
        LazyBody::Materialize {
            target,
            data,
            body_used,
            abort_reason,
        } => {
            let realm = relevant_context(scope, this_obj);
            let cs = &mut v8::ContextScope::new(scope, realm);
            let undef: v8::Local<'_, v8::Value> = v8::undefined(cs).into();
            let stream = if body_used {
                let s = create_byte_stream_internal(cs, undef, undef);
                if let Some(s) = s {
                    if let Some(ctrl) = rs_controller(cs, s) {
                        v8::tc_scope!(let tc, cs);
                        let _ = byte_controller_close(tc, ctrl);
                    }
                    // Fetch's consume-body acquires a reader on the stream without releasing it.
                    if let Some(reader) = acquire_default_reader(cs, s) {
                        mark_reader_closed_handled(cs, reader);
                    }
                    mark_readable_stream_disturbed(cs, s);
                }
                s
            } else if let Some(reason) = abort_reason {
                let reason = reason.unwrap_or(undef);
                let s = create_byte_stream_internal(cs, undef, undef);
                if let Some(s) = s
                    && let Some(ctrl) = rs_controller(cs, s)
                {
                    byte_controller_error(cs, ctrl, reason);
                }
                s
            } else {
                create_host_stream(cs, HostByteSource::from_body_data(&data), StreamKind::Bytes)
            };
            if let Some(stream) = stream {
                store_body_stream(cs, &target, stream);
                rv.set(stream.into());
            }
        }
    }
}

/// Returns whether a branded `ReadableStream` object is readable, locked, or
/// disturbed (`BodyStreamState::Empty` when `value` is not a `ReadableStream`).
pub(crate) fn inspect_readable_stream(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> BodyStreamState {
    if !has_brand(scope, value, Brand::ReadableStream) {
        return BodyStreamState::Empty;
    }
    let Ok(stream) = v8::Local::<v8::Object>::try_from(value) else {
        return BodyStreamState::Empty;
    };
    let locked = is_readable_stream_locked(scope, stream);
    let disturbed = is_readable_stream_disturbed(scope, stream);
    if locked || disturbed {
        BodyStreamState::Unusable { locked, disturbed }
    } else {
        BodyStreamState::Readable
    }
}

/// Inspects the `body_stream` slot of a rooted `Request` or `Response`.
pub(crate) fn body_stream_state(
    scope: &mut v8::PinScope<'_, '_>,
    target: &ObjectRoot,
) -> BodyStreamState {
    match load_body_stream(scope, target) {
        Some(stream) => inspect_readable_stream(scope, stream.into()),
        None => BodyStreamState::Empty,
    }
}

/// Replaces `request`'s `body_stream` edge with a freshly created closed,
/// locked, and disturbed dummy `ReadableStream` in `request`'s relevant realm.
pub(crate) fn install_dummy_body_stream(
    scope: &mut v8::PinScope<'_, '_>,
    request: &Persistent<dom::Request>,
) {
    let wrapper = state::scope(scope).and_then(|mut dom_scope| {
        let (st, mut no_gc) = dom_scope.state();
        st.dom.read(|cx| {
            no_gc.wrapper(cx.object_wrapper_edge(ObjectRef::Request(request.get(cx.gc))))
        })
    });
    let realm = wrapper
        .map(|w| relevant_context(scope, w))
        .unwrap_or_else(|| scope.get_current_context());
    let cs = &mut v8::ContextScope::new(scope, realm);
    let undef: v8::Local<'_, v8::Value> = v8::undefined(cs).into();
    let Some(stream) = create_readable_stream_internal(cs, undef, undef, 0.0, None) else {
        return;
    };
    if let Some(ctrl) = rs_controller(cs, stream) {
        default_controller_close(cs, ctrl);
    }
    if let Some(reader) = acquire_default_reader(cs, stream) {
        mark_reader_closed_handled(cs, reader);
    }
    mark_readable_stream_disturbed(cs, stream);
    if let Some(mut dom_scope) = state::scope(cs) {
        let (st, mut no_gc) = dom_scope.state_mut();
        st.dom.mutate(|cx| {
            no_gc.set_strong(cx.request_body_stream_edge(request.get(cx.gc)), stream);
        });
    }
}

/// Locks and marks disturbed `request`'s materialized `body_stream`, if one was
/// previously exposed to script (no-op when unmaterialized).
pub(crate) fn disturb_and_lock_body_stream(
    scope: &mut v8::PinScope<'_, '_>,
    request: &Persistent<dom::Request>,
) {
    let stream = state::scope(scope).and_then(|mut dom_scope| {
        let (st, mut no_gc) = dom_scope.state();
        let value = st
            .dom
            .read(|cx| no_gc.strong_value(cx.request_body_stream_edge(request.get(cx.gc))))?;
        v8::Local::<v8::Object>::try_from(value).ok()
    });
    let Some(stream) = stream else {
        return;
    };
    if !is_readable_stream_locked(scope, stream)
        && let Some(reader) = acquire_default_reader(scope, stream)
    {
        mark_reader_closed_handled(scope, reader);
    }
    mark_readable_stream_disturbed(scope, stream);
}

/// Tees `src`'s readable `body_stream` (`cloneForBranch2 = false`) and writes
/// branch 1 back to `src` and branch 2 to `dst`.
pub(crate) fn tee_body_stream(
    scope: &mut v8::PinScope<'_, '_>,
    src: &ObjectRoot,
    dst: &ObjectRoot,
) -> Result<(), dom_api::ApiError> {
    let Some(stream) = load_body_stream(scope, src) else {
        return Ok(());
    };
    let branches = {
        v8::tc_scope!(let tc, scope);
        tee_readable_stream(tc, stream)
    };
    let Some((branch_1, branch_2)) = branches else {
        return Err(dom_api::ApiError::type_error("Failed to clone body stream"));
    };
    let Some(mut dom_scope) = state::scope(scope) else {
        return Err(dom_api::ApiError::type_error("Failed to clone body stream"));
    };
    let (st, mut no_gc) = dom_scope.state_mut();
    st.dom.mutate(|cx| {
        if let Some(src_edge) = body_edge(cx, src.get(cx.gc)) {
            no_gc.set_strong(src_edge, branch_1);
        }
        if let Some(dst_edge) = body_edge(cx, dst.get(cx.gc)) {
            no_gc.set_strong(dst_edge, branch_2);
        }
    });
    Ok(())
}

/// Acquires an internal default reader on `target`'s `body_stream` and collects
/// `Uint8Array` chunks via `READ_REQ_COLLECT_BYTES`, bypassing JS prototype
/// methods (`getReader`, `read`, and `Promise.prototype.then`).
pub(crate) fn start_body_stream_read(
    scope: &mut v8::PinScope<'_, '_>,
    target: &ObjectRoot,
    promise_id: u64,
    kind: BlobReadKind,
) {
    let sink = BodySink::Promise {
        promise_id,
        kind,
        bytes: Vec::new(),
    };
    match load_body_stream(scope, target) {
        Some(stream) => collect(scope, stream, sink),
        None => sink.fail(scope, None, "Failed to read body"),
    }
}

/// Has V8 compile `body` as it is read, and settle the promise `streaming`
/// is for once it is over (`WebAssembly.compileStreaming()`).
pub(crate) fn stream_to_wasm(
    scope: &mut v8::PinScope<'_, '_>,
    body: dom_api::WasmBody,
    mut streaming: v8::WasmStreaming<false>,
) {
    let stream = match &body {
        dom_api::WasmBody::Static(dom::BodyData::Bytes(bytes)) => {
            streaming.on_bytes_received(bytes);
            streaming.finish();
            return;
        }
        // Read from where a `Blob`'s bytes are, as a stream of it is.
        dom_api::WasmBody::Static(data) => create_host_stream(
            scope,
            HostByteSource::from_body_data(data),
            StreamKind::Bytes,
        ),
        dom_api::WasmBody::Stream(target) => load_body_stream(scope, target),
    };
    let sink = BodySink::Wasm(Some(streaming));
    match stream {
        Some(stream) => collect(scope, stream, sink),
        None => sink.fail(scope, None, "Failed to read body"),
    }
}

/// Reads all of `stream`, which nothing else does, into `sink`.
fn collect(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>, sink: BodySink) {
    let reader = {
        v8::tc_scope!(let tc, scope);
        acquire_default_reader(tc, stream)
    };
    let Some(reader) = reader else {
        sink.fail(scope, None, "Failed to read body: stream is locked");
        return;
    };
    // Errors are surfaced on the caller's body-consumption promise, not on this
    // hidden internal reader's `closed` promise.
    mark_reader_closed_handled(scope, reader);

    let Some(state_rec) = new_record(scope, COL_FIELDS) else {
        sink.fail(scope, Some(reader), "Failed to read body");
        return;
    };
    let mut abandoned = Vec::new();
    let alloc = state::scope(scope).and_then(|mut dom_scope| {
        let (st, _) = dom_scope.state_mut();
        let collectors = &mut st.caches.hosts.streams.body_collectors;
        abandoned = collectors.prune(&mut st.when_defined);
        let id = collectors.alloc_id()?;
        Some((id, Rc::downgrade(&collectors.dead)))
    });
    for streaming in abandoned {
        // Its promise stays as it is: nothing is left that would tell.
        streaming.abort(None);
    }
    let Some((collect_id, dead_weak)) = alloc else {
        sink.fail(scope, Some(reader), "Failed to read body");
        return;
    };
    let (lo, hi) = encode_source_id(collect_id);
    set_i32(scope, state_rec, COL_ID_LO, lo);
    set_i32(scope, state_rec, COL_ID_HI, hi);
    set_field(state_rec, COL_READER, reader.into());
    set_bool(scope, state_rec, COL_IN_PUMP, false);
    set_bool(scope, state_rec, COL_CONTINUE, false);

    let weak = v8::Weak::with_finalizer(
        scope,
        state_rec,
        Box::new(move |_| {
            if let Some(dead) = dead_weak.upgrade() {
                dead.borrow_mut().push(collect_id);
            }
        }),
    );
    if let Some(mut dom_scope) = state::scope(scope) {
        dom_scope
            .state_mut()
            .0
            .caches
            .hosts
            .streams
            .body_collectors
            .entries
            .insert(collect_id, BodyCollectorEntry { sink, _weak: weak });
    }
    pump_collect_bytes(scope, state_rec);
}

fn pump_collect_bytes(scope: &mut v8::PinScope<'_, '_>, state_rec: v8::Local<'_, v8::Object>) {
    loop {
        let Some(reader) = get_opt_obj(scope, state_rec, COL_READER) else {
            return;
        };
        let state_val: v8::Local<'_, v8::Value> = v8::Local::new(scope, state_rec).into();
        let Some(req) = make_read_request(scope, READ_REQ_COLLECT_BYTES, state_val) else {
            fail_collector(scope, state_rec, "Failed to read body");
            return;
        };
        set_bool(scope, state_rec, COL_IN_PUMP, true);
        set_bool(scope, state_rec, COL_CONTINUE, false);
        default_reader_read(scope, reader, req);
        set_bool(scope, state_rec, COL_IN_PUMP, false);
        if !get_bool(scope, state_rec, COL_CONTINUE) {
            return;
        }
    }
}

fn take_collector_entry(
    scope: &mut v8::PinScope<'_, '_>,
    state_rec: v8::Local<'_, v8::Object>,
) -> Option<BodyCollectorEntry> {
    let collect_id = decode_source_id(scope, state_rec);
    state::scope(scope)?
        .state_mut()
        .0
        .caches
        .hosts
        .streams
        .body_collectors
        .entries
        .remove(&collect_id)
}

fn fail_collector(
    scope: &mut v8::PinScope<'_, '_>,
    state_rec: v8::Local<'_, v8::Object>,
    message: &str,
) {
    let Some(reader) = get_opt_obj(scope, state_rec, COL_READER) else {
        return;
    };
    clear_field(scope, state_rec, COL_READER);
    set_bool(scope, state_rec, COL_CONTINUE, false);
    if let Some(entry) = take_collector_entry(scope, state_rec) {
        entry.sink.fail(scope, Some(reader), message);
    }
}

pub(super) fn collect_on_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    state_rec: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    if get_opt_obj(scope, state_rec, COL_READER).is_none() {
        return;
    }
    // Fetch / Streams "read all bytes" strictly accepts non-detached
    // `Uint8Array` instances (excluding `Uint8ClampedArray`, other typed
    // arrays, `DataView`, `ArrayBuffer`, and primitives).
    if !chunk.is_uint8_array() {
        fail_collector(
            scope,
            state_rec,
            "Failed to read body: ReadableStream chunk is not a Uint8Array",
        );
        return;
    }
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(chunk) else {
        fail_collector(
            scope,
            state_rec,
            "Failed to read body: ReadableStream chunk is not a Uint8Array",
        );
        return;
    };
    if bindings::classify_view(scope, &view).detached {
        fail_collector(
            scope,
            state_rec,
            "Failed to read body: ReadableStream chunk buffer is detached",
        );
        return;
    }
    let collect_id = decode_source_id(scope, state_rec);
    match take_chunk(scope, collect_id, &view) {
        Some(true) => {}
        Some(false) => {
            fail_collector(scope, state_rec, "Failed to read body: allocation failed");
            return;
        }
        None => return,
    }
    if get_bool(scope, state_rec, COL_IN_PUMP) {
        set_bool(scope, state_rec, COL_CONTINUE, true);
    } else {
        pump_collect_bytes(scope, state_rec);
    }
}

/// `view`'s bytes go where collector `id`'s do: whether there was room for
/// them. None if there is no such collector.
fn take_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    id: u64,
    view: &v8::ArrayBufferView,
) -> Option<bool> {
    let mut streaming = {
        let mut dom_scope = state::scope(scope)?;
        let (st, _) = dom_scope.state_mut();
        let entry = st
            .caches
            .hosts
            .streams
            .body_collectors
            .entries
            .get_mut(&id)?;
        match &mut entry.sink {
            BodySink::Promise { bytes, .. } => {
                return Some(bindings::with_view_bytes(view, |slice| {
                    if bytes.try_reserve(slice.len()).is_err() {
                        return false;
                    }
                    bytes.extend_from_slice(slice);
                    true
                }));
            }
            BodySink::Wasm(streaming) => streaming.take()?,
        }
    };
    bindings::with_view_bytes(view, |slice| streaming.on_bytes_received(slice));
    let mut dom_scope = state::scope(scope)?;
    let (st, _) = dom_scope.state_mut();
    let entry = st
        .caches
        .hosts
        .streams
        .body_collectors
        .entries
        .get_mut(&id)?;
    entry.sink = BodySink::Wasm(Some(streaming));
    Some(true)
}

pub(super) fn collect_on_close(
    scope: &mut v8::PinScope<'_, '_>,
    state_rec: v8::Local<'_, v8::Object>,
) {
    if get_opt_obj(scope, state_rec, COL_READER).is_none() {
        return;
    }
    clear_field(scope, state_rec, COL_READER);
    set_bool(scope, state_rec, COL_CONTINUE, false);
    let Some(entry) = take_collector_entry(scope, state_rec) else {
        return;
    };
    let (promise_id, kind, bytes) = match entry.sink {
        BodySink::Promise {
            promise_id,
            kind,
            bytes,
        } => (promise_id, kind, bytes),
        BodySink::Wasm(streaming) => {
            if let Some(streaming) = streaming {
                streaming.finish();
            }
            return;
        }
    };
    let promise_local = state::scope(scope).and_then(|mut dom_scope| {
        let (st, mut no_gc) = dom_scope.state();
        let resolver = st.when_defined.get(&promise_id)?;
        Some(no_gc.local(resolver))
    });
    let Some(resolver) = promise_local else {
        return;
    };
    let promise = resolver.get_promise(scope);
    let realm = relevant_context(scope, promise.into());
    let cs = &mut v8::ContextScope::new(scope, realm);
    if let Some(mut dom_scope) = state::scope(cs) {
        dom_api::settle_body_read_bytes(
            &mut crate::listeners::Host {
                scope: &mut dom_scope,
            },
            promise_id,
            kind,
            bytes,
        );
    }
}

pub(super) fn collect_on_error(
    scope: &mut v8::PinScope<'_, '_>,
    state_rec: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    if get_opt_obj(scope, state_rec, COL_READER).is_none() {
        return;
    }
    clear_field(scope, state_rec, COL_READER);
    set_bool(scope, state_rec, COL_CONTINUE, false);
    let Some(entry) = take_collector_entry(scope, state_rec) else {
        return;
    };
    entry.sink.reject(scope, error);
}
