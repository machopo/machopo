//! Default `ReadableStream`, `ReadableStreamDefaultReader`,
//! `ReadableStreamDefaultController`, `ReadableStreamDefaultTee`, asynchronous
//! iteration (`values()` / `[Symbol.asyncIterator]`), and
//! `ReadableStream.from()` (WHATWG Streams Standard §4).

use super::common::{
    Brand, InterfaceId, REALM_ASYNC_ITER_PROTO, REALM_RS_ASYNC_ITER_PROTO, base_interface_template,
    clear_field, convert_enforce_range_u64, convert_queuing_strategy, create_iter_result,
    define_getter, define_method, dequeue_value, enqueue_value_with_size, ensure_realm_record,
    extract_high_water_mark, fifo_is_empty, fifo_len, fifo_pop, fifo_push, get_bool, get_f64,
    get_field, get_i32, get_method, get_opt_field, get_opt_obj, get_optional_callback, has_brand,
    make_closure, mark_stored_handled, new_branded_instance, new_fifo, new_promise_pair,
    new_record, promise_rejected_handled, promise_rejected_with, promise_resolve,
    promise_resolved_undefined, reject_record, reject_stored, relevant_context, require_brand,
    reset_queue, resolve_record, resolve_stored, set_array_index, set_bool, set_brand, set_f64,
    set_field, set_i32, throw_range_error, throw_type_error, type_error, upon_promise,
    upon_rejection,
};
use crate::templates::string as v8_str;

// --- ReadableStream internal slots ---
const RS_STATE: usize = 0;
const RS_CONTROLLER: usize = 1;
const RS_READER: usize = 2;
const RS_STORED_ERROR: usize = 3;
const RS_DISTURBED: usize = 4;
pub(crate) const RS_FIELDS: usize = 5;

pub(crate) const STATE_READABLE: i32 = 0;
pub(crate) const STATE_CLOSED: i32 = 1;
pub(crate) const STATE_ERRORED: i32 = 2;

// --- ReadableStream reader shared internal slots ---
pub(crate) const READER_STREAM: usize = 0;
pub(crate) const READER_CLOSED_RESOLVER: usize = 1;
pub(crate) const READER_CLOSED_PROMISE: usize = 2;
pub(crate) const READER_READ_REQUESTS: usize = 3;
pub(crate) const READER_FIELDS: usize = 4;

// --- ReadableStreamDefaultController internal slots ---
const CTRL_STREAM: usize = 0;
const CTRL_STARTED: usize = 1;
const CTRL_PULL_ALGO: usize = 2;
const CTRL_CANCEL_ALGO: usize = 3;
const CTRL_SIZE_ALGO: usize = 4;
const CTRL_HWM: usize = 5;
const CTRL_QUEUE: usize = 6;
const CTRL_QUEUE_TOTAL_SIZE: usize = 7;
const CTRL_CLOSE_REQUESTED: usize = 8;
const CTRL_PULL_AGAIN: usize = 9;
const CTRL_PULLING: usize = 10;
const CTRL_FIELDS: usize = 11;

// --- Tagged underlying source algorithm records ---
const ALGO_KIND: usize = 0;
const ALGO_SLOT_1: usize = 1;
const ALGO_SLOT_2: usize = 2;
const ALGO_FIELDS: usize = 3;

const ALGO_JS_METHOD: i32 = 1;
const ALGO_TEE_PULL: i32 = 2;
const ALGO_TEE_CANCEL_1: i32 = 3;
const ALGO_TEE_CANCEL_2: i32 = 4;
const ALGO_FROM_PULL: i32 = 5;
const ALGO_FROM_CANCEL: i32 = 6;
const ALGO_TRANSFORM_PULL: i32 = 7;
const ALGO_TRANSFORM_CANCEL: i32 = 8;
pub(super) const ALGO_HOST_PULL: i32 = 9;
pub(super) const ALGO_HOST_CANCEL: i32 = 10;
const ALGO_TRANSFER_PULL: i32 = 11;
const ALGO_TRANSFER_CANCEL: i32 = 12;

// --- Tagged ReadRequest records ---
const REQ_KIND: usize = 0;
const REQ_DATA: usize = 1;
const REQ_FIELDS: usize = 2;

const READ_REQ_DEFAULT: i32 = 0;
const READ_REQ_TEE: i32 = 1;
const READ_REQ_ASYNC_ITER: i32 = 2;
pub(crate) const READ_REQ_PIPE: i32 = 3;
pub(crate) const READ_REQ_BYTE_TEE: i32 = 4;
pub(super) const READ_REQ_COLLECT_BYTES: i32 = 5;

// --- ReadableStreamDefaultTee shared state record ---
const TEE_STREAM: usize = 0;
const TEE_READER: usize = 1;
const TEE_READING: usize = 2;
const TEE_READ_AGAIN: usize = 3;
const TEE_CANCELED_1: usize = 4;
const TEE_CANCELED_2: usize = 5;
const TEE_REASON_1: usize = 6;
const TEE_REASON_2: usize = 7;
const TEE_BRANCH_1: usize = 8;
const TEE_BRANCH_2: usize = 9;
const TEE_CANCEL_RESOLVER: usize = 10;
const TEE_CANCEL_PROMISE: usize = 11;
const TEE_FIELDS: usize = 12;

// --- Microtask payload for tee chunk steps ---
const TEE_CHUNK_STATE: usize = 0;
const TEE_CHUNK_VALUE: usize = 1;
const TEE_CHUNK_FIELDS: usize = 2;

// --- ReadableStream async iterator internal slots ---
const ITER_READER: usize = 0;
const ITER_PREVENT_CANCEL: usize = 1;
const ITER_ONGOING_PROMISE: usize = 2;
const ITER_FINISHED: usize = 3;
const ITER_FIELDS: usize = 4;

// --- Async iterator read request payload ---
const ITER_REQ_ITER: usize = 0;
const ITER_REQ_RESOLVER: usize = 1;
const ITER_REQ_PROMISE: usize = 2;
const ITER_REQ_VALUE: usize = 3;
const ITER_REQ_DONE: usize = 4;
const ITER_REQ_FIELDS: usize = 5;

// --- Async iterator serialized return payload ---
const ITER_RET_ITER: usize = 0;
const ITER_RET_VALUE: usize = 1;
const ITER_RET_PROMISE: usize = 2;
const ITER_RET_FIELDS: usize = 3;

// --- ReadableStream.from() iterator state ---
const FROM_ITERATOR: usize = 0;
const FROM_NEXT_METHOD: usize = 1;
const FROM_IS_SYNC: usize = 2;
const FROM_FIELDS: usize = 3;

// --- Continuation payload for ReadableStream.from() ---
const FROM_CONT_CTRL: usize = 0;
const FROM_CONT_STATE: usize = 1;
const FROM_CONT_DONE: usize = 2;
const FROM_CONT_FIELDS: usize = 3;

// ============================================================================
// Templates and interface wiring
// ============================================================================

pub(crate) fn make_readable_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(scope, "ReadableStream", 0, RS_FIELDS, construct_rs)
}

pub(crate) fn populate_readable_stream(
    scope: &mut v8::PinScope<'_, '_>,
    ctor: v8::Local<'_, v8::Function>,
    proto: v8::Local<'_, v8::Object>,
) {
    let _ = define_method(scope, ctor.into(), "from", 1, rs_from);
    define_getter(scope, proto, "locked", rs_get_locked);
    let _ = define_method(scope, proto, "cancel", 0, rs_cancel);
    let _ = define_method(scope, proto, "getReader", 0, rs_get_reader);
    let _ = define_method(scope, proto, "pipeThrough", 1, super::pipe::rs_pipe_through);
    let _ = define_method(scope, proto, "pipeTo", 1, super::pipe::rs_pipe_to);
    let _ = define_method(scope, proto, "tee", 0, rs_tee);
    if let Some(values_fn) = define_method(scope, proto, "values", 0, rs_values) {
        let sym = v8::Symbol::get_async_iterator(scope);
        let _ = proto.define_own_property(
            scope,
            sym.into(),
            values_fn.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(crate) fn make_default_reader_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "ReadableStreamDefaultReader",
        1,
        READER_FIELDS,
        construct_default_reader,
    )
}

pub(crate) fn populate_default_reader_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "closed", reader_get_closed);
    let _ = define_method(scope, proto, "cancel", 0, reader_cancel);
    let _ = define_method(scope, proto, "read", 0, reader_read);
    let _ = define_method(scope, proto, "releaseLock", 0, reader_release_lock);
}

pub(crate) fn make_default_controller_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "ReadableStreamDefaultController",
        0,
        CTRL_FIELDS,
        construct_illegal_controller,
    )
}

pub(crate) fn populate_default_controller_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "desiredSize", ctrl_get_desired_size);
    let _ = define_method(scope, proto, "close", 0, ctrl_close);
    let _ = define_method(scope, proto, "enqueue", 0, ctrl_enqueue);
    let _ = define_method(scope, proto, "error", 0, ctrl_error);
}

fn ensure_async_iter_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = ensure_realm_record(scope)?;
    if let Some(existing) = get_opt_obj(scope, realm, REALM_RS_ASYNC_ITER_PROTO) {
        return Some(existing);
    }
    let proto = v8::Object::new(scope);
    if let Some(base) = get_opt_obj(scope, realm, REALM_ASYNC_ITER_PROTO) {
        let _ = proto.set_prototype(scope, base.into());
    }
    let _ = define_method(scope, proto, "next", 0, async_iter_next);
    let _ = define_method(scope, proto, "return", 1, async_iter_return);
    set_field(realm, REALM_RS_ASYNC_ITER_PROTO, proto.into());
    Some(proto)
}

// ============================================================================
// Algorithm helper dispatch
// ============================================================================

fn make_js_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this_obj: v8::Local<'_, v8::Object>,
    func: v8::Local<'_, v8::Function>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rec = new_record(scope, ALGO_FIELDS)?;
    set_i32(scope, rec, ALGO_KIND, ALGO_JS_METHOD);
    set_field(rec, ALGO_SLOT_1, this_obj.into());
    set_field(rec, ALGO_SLOT_2, func.into());
    Some(rec.into())
}

pub(super) fn make_tagged_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: i32,
    state: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rec = new_record(scope, ALGO_FIELDS)?;
    set_i32(scope, rec, ALGO_KIND, kind);
    set_field(rec, ALGO_SLOT_1, state.into());
    Some(rec.into())
}

fn invoke_pull_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'_, v8::Value>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, ALGO_KIND) {
        ALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, ALGO_SLOT_1);
            let func_val = get_field(scope, rec, ALGO_SLOT_2);
            let Ok(func) = v8::Local::<v8::Function>::try_from(func_val) else {
                return promise_resolved_undefined(scope);
            };
            v8::tc_scope!(let tc, scope);
            let arg: v8::Local<'_, v8::Value> = controller.into();
            match func.call(tc, this_obj, &[arg]) {
                Some(ret) => promise_resolve(tc, ret),
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    promise_rejected_with(tc, exc)
                }
            }
        }
        ALGO_TEE_PULL => {
            let Some(tee_state) = get_opt_obj(scope, rec, ALGO_SLOT_1) else {
                return promise_resolved_undefined(scope);
            };
            tee_pull(scope, tee_state)
        }
        ALGO_FROM_PULL => {
            let Some(from_state) = get_opt_obj(scope, rec, ALGO_SLOT_1) else {
                return promise_resolved_undefined(scope);
            };
            from_pull(scope, from_state, controller)
        }
        ALGO_TRANSFORM_PULL => {
            let Some(transform) = get_opt_obj(scope, rec, ALGO_SLOT_1) else {
                return promise_resolved_undefined(scope);
            };
            super::transform::transform_readable_pull(scope, transform)
        }
        ALGO_HOST_PULL => {
            let Some(state) = get_opt_obj(scope, rec, ALGO_SLOT_1) else {
                return promise_resolved_undefined(scope);
            };
            super::source::host_stream_pull(scope, state, controller)
        }
        ALGO_TRANSFER_PULL => {
            let Some(state) = get_opt_obj(scope, rec, ALGO_SLOT_1) else {
                return promise_resolved_undefined(scope);
            };
            super::transfer::transfer_readable_pull(scope, state)
        }
        _ => promise_resolved_undefined(scope),
    }
}

fn invoke_cancel_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'s, v8::Value>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, ALGO_KIND) {
        ALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, ALGO_SLOT_1);
            let func_val = get_field(scope, rec, ALGO_SLOT_2);
            let Ok(func) = v8::Local::<v8::Function>::try_from(func_val) else {
                return promise_resolved_undefined(scope);
            };
            v8::tc_scope!(let tc, scope);
            match func.call(tc, this_obj, &[reason]) {
                Some(ret) => promise_resolve(tc, ret),
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    promise_rejected_with(tc, exc)
                }
            }
        }
        ALGO_TEE_CANCEL_1 => {
            let tee_state = get_opt_obj(scope, rec, ALGO_SLOT_1)?;
            tee_cancel(scope, tee_state, true, reason)
        }
        ALGO_TEE_CANCEL_2 => {
            let tee_state = get_opt_obj(scope, rec, ALGO_SLOT_1)?;
            tee_cancel(scope, tee_state, false, reason)
        }
        ALGO_FROM_CANCEL => {
            let from_state = get_opt_obj(scope, rec, ALGO_SLOT_1)?;
            from_cancel(scope, from_state, reason)
        }
        ALGO_TRANSFORM_CANCEL => {
            let transform = get_opt_obj(scope, rec, ALGO_SLOT_1)?;
            super::transform::transform_readable_cancel(scope, transform, reason)
        }
        ALGO_HOST_CANCEL => {
            let state = get_opt_obj(scope, rec, ALGO_SLOT_1)?;
            super::source::host_stream_cancel(scope, state)
        }
        ALGO_TRANSFER_CANCEL => {
            let state = get_opt_obj(scope, rec, ALGO_SLOT_1)?;
            super::transfer::transfer_readable_cancel(scope, state, reason)
        }
        _ => promise_resolved_undefined(scope),
    }
}

// ============================================================================
// ReadableStream abstract operations (§4.3)
// ============================================================================

pub(crate) fn initialize_readable_stream(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    let undef = v8::undefined(scope);
    for idx in 0..RS_FIELDS {
        stream.set_internal_field(idx, undef.into());
    }
    set_brand(scope, stream, Brand::ReadableStream);
    set_i32(scope, stream, RS_STATE, STATE_READABLE);
    set_bool(scope, stream, RS_DISTURBED, false);
}

pub(super) fn create_readable_stream_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pull_algo: v8::Local<'s, v8::Value>,
    cancel_algo: v8::Local<'s, v8::Value>,
    hwm: f64,
    size_algo: Option<v8::Local<'s, v8::Function>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let stream = new_branded_instance(
        scope,
        InterfaceId::ReadableStream,
        Brand::ReadableStream,
        RS_FIELDS,
    )?;
    initialize_readable_stream(scope, stream);
    let controller = new_branded_instance(
        scope,
        InterfaceId::ReadableStreamDefaultController,
        Brand::ReadableStreamDefaultController,
        CTRL_FIELDS,
    )?;
    set_up_default_controller(
        scope,
        stream,
        controller,
        None,
        None,
        pull_algo,
        cancel_algo,
        hwm,
        size_algo,
    )?;
    Some(stream)
}

pub(crate) fn is_readable_stream_locked(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_opt_obj(scope, stream, RS_READER).is_some()
}

pub(super) fn is_readable_stream_disturbed(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_bool(scope, stream, RS_DISTURBED)
}

pub(super) fn mark_readable_stream_disturbed(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    set_bool(scope, stream, RS_DISTURBED, true);
}

pub(super) fn mark_reader_closed_handled(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
) {
    mark_stored_handled(scope, reader, READER_CLOSED_PROMISE);
}

/// Tees `stream` with `cloneForBranch2 = false` (dispatching to byte or default
/// tee based on controller brand) without allocating an exposed JS array.
pub(super) fn tee_readable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let controller = rs_controller(scope, stream)?;
    if has_brand(
        scope,
        controller.into(),
        Brand::ReadableByteStreamController,
    ) {
        super::byte::readable_byte_stream_tee_branches(scope, stream)
    } else {
        readable_stream_default_tee_branches(scope, stream)
    }
}

pub(crate) fn get_num_read_requests(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> usize {
    let Some(reader) = get_opt_obj(scope, stream, RS_READER) else {
        return 0;
    };
    if !has_brand(scope, reader.into(), Brand::ReadableStreamDefaultReader) {
        return 0;
    }
    let Some(queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) else {
        return 0;
    };
    fifo_len(scope, queue)
}

pub(crate) fn add_read_request(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    request: v8::Local<'_, v8::Object>,
) {
    if let Some(queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) {
        fifo_push(scope, queue, request.into());
    }
}

pub(crate) fn shift_read_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let reader = get_opt_obj(scope, stream, RS_READER)?;
    let queue = get_opt_obj(scope, reader, READER_READ_REQUESTS)?;
    let val = fifo_pop(scope, queue)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

pub(crate) fn make_read_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: i32,
    data: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let req = new_record(scope, REQ_FIELDS)?;
    set_i32(scope, req, REQ_KIND, kind);
    set_field(req, REQ_DATA, data);
    Some(req)
}

pub(crate) fn run_read_request_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    req: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    let data = get_field(scope, req, REQ_DATA);
    match get_i32(scope, req, REQ_KIND) {
        READ_REQ_DEFAULT => {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(data) {
                // Per WHATWG Streams §4.4.3, the `{ value, done }` result
                // object is created in the current realm where chunk delivery runs.
                let result = create_iter_result(scope, chunk, false);
                resolve_record(scope, resolver, result);
            }
        }
        READ_REQ_TEE => {
            if let Some(payload) = new_record(scope, TEE_CHUNK_FIELDS) {
                set_field(payload, TEE_CHUNK_STATE, data);
                set_field(payload, TEE_CHUNK_VALUE, chunk);
                if let Some(task) = make_closure(scope, payload.into(), tee_chunk_microtask) {
                    scope.enqueue_microtask(task);
                }
            }
        }
        READ_REQ_ASYNC_ITER => {
            if let Ok(payload) = v8::Local::<v8::Object>::try_from(data) {
                // Store raw chunk in an internal slot and resolve the inner
                // promise with `undefined` so promise chunks are never
                // unwrapped and patched `Object.prototype.then` is skipped.
                set_field(payload, ITER_REQ_VALUE, chunk);
                set_bool(scope, payload, ITER_REQ_DONE, false);
                let undef = v8::undefined(scope).into();
                resolve_stored(scope, payload, ITER_REQ_RESOLVER, undef);
            }
        }
        READ_REQ_PIPE => {
            if let Ok(pipe_state) = v8::Local::<v8::Object>::try_from(data) {
                super::pipe::pipe_on_chunk(scope, pipe_state, chunk);
            }
        }
        READ_REQ_BYTE_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                super::byte::byte_tee_read_chunk(scope, tee_state, chunk);
            }
        }
        READ_REQ_COLLECT_BYTES => {
            if let Ok(collect_state) = v8::Local::<v8::Object>::try_from(data) {
                super::fetch_body::collect_on_chunk(scope, collect_state, chunk);
            }
        }
        _ => {}
    }
}

pub(crate) fn run_read_request_close(
    scope: &mut v8::PinScope<'_, '_>,
    req: v8::Local<'_, v8::Object>,
) {
    let data = get_field(scope, req, REQ_DATA);
    match get_i32(scope, req, REQ_KIND) {
        READ_REQ_DEFAULT => {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(data) {
                let undef = v8::undefined(scope).into();
                let result = create_iter_result(scope, undef, true);
                resolve_record(scope, resolver, result);
            }
        }
        READ_REQ_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                tee_handle_close(scope, tee_state);
            }
        }
        READ_REQ_ASYNC_ITER => {
            if let Ok(payload) = v8::Local::<v8::Object>::try_from(data)
                && let Some(iter) = get_opt_obj(scope, payload, ITER_REQ_ITER)
            {
                set_bool(scope, iter, ITER_FINISHED, true);
                if let Some(reader) = get_opt_obj(scope, iter, ITER_READER)
                    && get_opt_obj(scope, reader, READER_STREAM).is_some()
                {
                    reader_generic_release(scope, reader);
                }
                clear_field(scope, payload, ITER_REQ_VALUE);
                set_bool(scope, payload, ITER_REQ_DONE, true);
                let undef = v8::undefined(scope).into();
                resolve_stored(scope, payload, ITER_REQ_RESOLVER, undef);
            }
        }
        READ_REQ_BYTE_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                super::byte::byte_tee_read_close(scope, tee_state);
            }
        }
        READ_REQ_COLLECT_BYTES => {
            if let Ok(collect_state) = v8::Local::<v8::Object>::try_from(data) {
                super::fetch_body::collect_on_close(scope, collect_state);
            }
        }
        _ => {}
    }
}

pub(crate) fn run_read_request_error(
    scope: &mut v8::PinScope<'_, '_>,
    req: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let data = get_field(scope, req, REQ_DATA);
    match get_i32(scope, req, REQ_KIND) {
        READ_REQ_DEFAULT => {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(data) {
                reject_record(scope, resolver, error);
            }
        }
        READ_REQ_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                set_bool(scope, tee_state, TEE_READING, false);
            }
        }
        READ_REQ_ASYNC_ITER => {
            if let Ok(payload) = v8::Local::<v8::Object>::try_from(data)
                && let Some(iter) = get_opt_obj(scope, payload, ITER_REQ_ITER)
            {
                set_bool(scope, iter, ITER_FINISHED, true);
                if let Some(reader) = get_opt_obj(scope, iter, ITER_READER)
                    && get_opt_obj(scope, reader, READER_STREAM).is_some()
                {
                    reader_generic_release(scope, reader);
                }
                reject_stored(scope, payload, ITER_REQ_RESOLVER, error);
            }
        }
        READ_REQ_BYTE_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                super::byte::byte_tee_read_error(scope, tee_state);
            }
        }
        READ_REQ_COLLECT_BYTES => {
            if let Ok(collect_state) = v8::Local::<v8::Object>::try_from(data) {
                super::fetch_body::collect_on_error(scope, collect_state, error);
            }
        }
        _ => {}
    }
}

pub(crate) fn fulfill_read_request(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
    done: bool,
) {
    let Some(reader) = get_opt_obj(scope, stream, RS_READER) else {
        return;
    };
    let Some(queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) else {
        return;
    };
    let Some(req_val) = fifo_pop(scope, queue) else {
        return;
    };
    let Ok(req) = v8::Local::<v8::Object>::try_from(req_val) else {
        return;
    };
    if done {
        run_read_request_close(scope, req);
    } else {
        run_read_request_chunk(scope, req, chunk);
    }
}

fn error_read_requests(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let Some(old_queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) else {
        return;
    };
    if let Some(fresh) = new_fifo(scope) {
        set_field(reader, READER_READ_REQUESTS, fresh.into());
    }
    while let Some(req_val) = fifo_pop(scope, old_queue) {
        if let Ok(req) = v8::Local::<v8::Object>::try_from(req_val) {
            run_read_request_error(scope, req, error);
        }
    }
}

pub(crate) fn readable_stream_close(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    set_i32(scope, stream, RS_STATE, STATE_CLOSED);
    let Some(reader) = get_opt_obj(scope, stream, RS_READER) else {
        return;
    };
    let undef = v8::undefined(scope).into();
    resolve_stored(scope, reader, READER_CLOSED_RESOLVER, undef);
    clear_field(scope, reader, READER_CLOSED_RESOLVER);
    if !has_brand(scope, reader.into(), Brand::ReadableStreamDefaultReader) {
        return;
    }
    let Some(old_queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) else {
        return;
    };
    if let Some(fresh) = new_fifo(scope) {
        set_field(reader, READER_READ_REQUESTS, fresh.into());
    }
    while let Some(req_val) = fifo_pop(scope, old_queue) {
        if let Ok(req) = v8::Local::<v8::Object>::try_from(req_val) {
            run_read_request_close(scope, req);
        }
    }
}

pub(crate) fn readable_stream_error(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    set_i32(scope, stream, RS_STATE, STATE_ERRORED);
    set_field(stream, RS_STORED_ERROR, error);
    let Some(reader) = get_opt_obj(scope, stream, RS_READER) else {
        return;
    };
    reject_stored(scope, reader, READER_CLOSED_RESOLVER, error);
    clear_field(scope, reader, READER_CLOSED_RESOLVER);
    mark_stored_handled(scope, reader, READER_CLOSED_PROMISE);
    if has_brand(scope, reader.into(), Brand::ReadableStreamBYOBReader) {
        super::byte::error_read_into_requests(scope, reader, error);
    } else {
        error_read_requests(scope, reader, error);
    }
}

pub(crate) fn readable_stream_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    set_bool(scope, stream, RS_DISTURBED, true);
    match get_i32(scope, stream, RS_STATE) {
        STATE_CLOSED => promise_resolved_undefined(scope),
        STATE_ERRORED => {
            let err = get_field(scope, stream, RS_STORED_ERROR);
            promise_rejected_with(scope, err)
        }
        _ => {
            readable_stream_close(scope, stream);
            if let Some(reader) = get_opt_obj(scope, stream, RS_READER)
                && has_brand(scope, reader.into(), Brand::ReadableStreamBYOBReader)
            {
                super::byte::close_read_into_requests_with_undefined(scope, reader);
            }
            let controller = get_opt_obj(scope, stream, RS_CONTROLLER)?;
            let source_cancel_promise = if has_brand(
                scope,
                controller.into(),
                Brand::ReadableByteStreamController,
            ) {
                super::byte::byte_controller_cancel_steps(scope, controller, reason)?
            } else {
                default_controller_cancel_steps(scope, controller, reason)?
            };
            let return_undef =
                make_closure(scope, v8::undefined(scope).into(), return_undefined_cb)?;
            source_cancel_promise.then(scope, return_undef)
        }
    }
}

fn return_undefined_cb(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    rv.set_undefined();
    let _ = scope;
}

// ============================================================================
// ReadableStreamDefaultReader abstract operations (§4.4–§4.5)
// ============================================================================

pub(crate) fn reader_generic_initialize(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<()> {
    set_field(reader, READER_STREAM, stream.into());
    set_field(stream, RS_READER, reader.into());
    match get_i32(scope, stream, RS_STATE) {
        STATE_READABLE => {
            let (resolver, promise) = new_promise_pair(scope)?;
            set_field(reader, READER_CLOSED_RESOLVER, resolver.into());
            set_field(reader, READER_CLOSED_PROMISE, promise.into());
        }
        STATE_CLOSED => {
            let promise = promise_resolved_undefined(scope)?;
            clear_field(scope, reader, READER_CLOSED_RESOLVER);
            set_field(reader, READER_CLOSED_PROMISE, promise.into());
        }
        _ => {
            let err = get_field(scope, stream, RS_STORED_ERROR);
            let promise = promise_rejected_handled(scope, err)?;
            clear_field(scope, reader, READER_CLOSED_RESOLVER);
            set_field(reader, READER_CLOSED_PROMISE, promise.into());
        }
    }
    Some(())
}

fn set_up_default_reader(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<()> {
    if is_readable_stream_locked(scope, stream) {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamDefaultReader': ReadableStreamDefaultReader constructor can only accept readable streams that are not yet locked to a reader.",
        );
        return None;
    }
    let undef = v8::undefined(scope);
    for idx in 0..READER_FIELDS {
        reader.set_internal_field(idx, undef.into());
    }
    set_brand(scope, reader, Brand::ReadableStreamDefaultReader);
    reader_generic_initialize(scope, reader, stream)?;
    let queue = new_fifo(scope)?;
    set_field(reader, READER_READ_REQUESTS, queue.into());
    Some(())
}

pub(crate) fn acquire_default_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if is_readable_stream_locked(scope, stream) {
        throw_type_error(scope, "ReadableStream is locked to a reader.");
        return None;
    }
    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let reader = new_branded_instance(
        cs,
        InterfaceId::ReadableStreamDefaultReader,
        Brand::ReadableStreamDefaultReader,
        READER_FIELDS,
    )?;
    set_up_default_reader(cs, reader, stream)?;
    Some(reader)
}

pub(crate) fn reader_generic_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let stream = get_opt_obj(scope, reader, READER_STREAM)?;
    readable_stream_cancel(scope, stream, reason)
}

pub(crate) fn reader_generic_release(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
) {
    let Some(stream) = get_opt_obj(scope, reader, READER_STREAM) else {
        return;
    };
    let err = type_error(
        scope,
        "Reader was released and can no longer be used to monitor the stream's closedness.",
    );
    if get_i32(scope, stream, RS_STATE) == STATE_READABLE {
        reject_stored(scope, reader, READER_CLOSED_RESOLVER, err);
        clear_field(scope, reader, READER_CLOSED_RESOLVER);
    } else if let Some(rejected) = promise_rejected_with(scope, err) {
        clear_field(scope, reader, READER_CLOSED_RESOLVER);
        set_field(reader, READER_CLOSED_PROMISE, rejected.into());
    }
    mark_stored_handled(scope, reader, READER_CLOSED_PROMISE);
    if let Some(controller) = get_opt_obj(scope, stream, RS_CONTROLLER)
        && has_brand(
            scope,
            controller.into(),
            Brand::ReadableByteStreamController,
        )
    {
        super::byte::byte_controller_release_steps(scope, controller);
    }
    clear_field(scope, stream, RS_READER);
    clear_field(scope, reader, READER_STREAM);
}

pub(crate) fn default_reader_release(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
) {
    reader_generic_release(scope, reader);
    let err = type_error(scope, "Reader was released.");
    error_read_requests(scope, reader, err);
}

pub(crate) fn default_reader_read(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    request: v8::Local<'_, v8::Object>,
) {
    let Some(stream) = get_opt_obj(scope, reader, READER_STREAM) else {
        return;
    };
    set_bool(scope, stream, RS_DISTURBED, true);
    match get_i32(scope, stream, RS_STATE) {
        STATE_CLOSED => run_read_request_close(scope, request),
        STATE_ERRORED => {
            let err = get_field(scope, stream, RS_STORED_ERROR);
            run_read_request_error(scope, request, err);
        }
        _ => {
            if let Some(controller) = get_opt_obj(scope, stream, RS_CONTROLLER) {
                if has_brand(
                    scope,
                    controller.into(),
                    Brand::ReadableByteStreamController,
                ) {
                    super::byte::byte_controller_pull_steps(scope, controller, request);
                } else {
                    default_controller_pull_steps(scope, controller, request);
                }
            }
        }
    }
}

// ============================================================================
// ReadableStreamDefaultController abstract operations (§4.5.3)
// ============================================================================

pub(crate) fn rs_controller<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_opt_obj(scope, stream, RS_CONTROLLER)
}

pub(crate) fn rs_set_controller(
    stream: v8::Local<'_, v8::Object>,
    controller: v8::Local<'_, v8::Object>,
) {
    set_field(stream, RS_CONTROLLER, controller.into());
}

pub(crate) fn rs_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_opt_obj(scope, stream, RS_READER)
}

pub(crate) fn rs_state(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) -> i32 {
    get_i32(scope, stream, RS_STATE)
}

pub(crate) fn rs_stored_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    get_field(scope, stream, RS_STORED_ERROR)
}

pub(crate) fn rs_set_disturbed(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    set_bool(scope, stream, RS_DISTURBED, true);
}

pub(crate) fn rs_is_readable(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_i32(scope, stream, RS_STATE) == STATE_READABLE
}

pub(crate) fn rs_is_closed(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_i32(scope, stream, RS_STATE) == STATE_CLOSED
}

pub(crate) fn reader_closed_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let val = get_opt_field(scope, reader, READER_CLOSED_PROMISE)?;
    v8::Local::<v8::Promise>::try_from(val).ok()
}

pub(crate) fn rs_stored_error_if_errored<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    (get_i32(scope, stream, RS_STATE) == STATE_ERRORED)
        .then(|| get_field(scope, stream, RS_STORED_ERROR))
}

pub(crate) fn can_close_or_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> bool {
    let Some(stream) = get_opt_obj(scope, controller, CTRL_STREAM) else {
        return false;
    };
    !get_bool(scope, controller, CTRL_CLOSE_REQUESTED)
        && get_i32(scope, stream, RS_STATE) == STATE_READABLE
}

pub(crate) fn get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<f64> {
    let stream = get_opt_obj(scope, controller, CTRL_STREAM)?;
    match get_i32(scope, stream, RS_STATE) {
        STATE_ERRORED => None,
        STATE_CLOSED => Some(0.0),
        _ => {
            let hwm = get_f64(scope, controller, CTRL_HWM);
            let total = get_f64(scope, controller, CTRL_QUEUE_TOTAL_SIZE);
            Some(hwm - total)
        }
    }
}

fn clear_algorithms(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    clear_field(scope, controller, CTRL_PULL_ALGO);
    clear_field(scope, controller, CTRL_CANCEL_ALGO);
    clear_field(scope, controller, CTRL_SIZE_ALGO);
}

fn should_call_pull(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> bool {
    if !can_close_or_enqueue(scope, controller) {
        return false;
    }
    if !get_bool(scope, controller, CTRL_STARTED) {
        return false;
    }
    if let Some(stream) = get_opt_obj(scope, controller, CTRL_STREAM)
        && is_readable_stream_locked(scope, stream)
        && get_num_read_requests(scope, stream) > 0
    {
        return true;
    }
    get_desired_size(scope, controller).is_some_and(|ds| ds > 0.0)
}

fn call_pull_if_needed(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    if !should_call_pull(scope, controller) {
        return;
    }
    if get_bool(scope, controller, CTRL_PULLING) {
        set_bool(scope, controller, CTRL_PULL_AGAIN, true);
        return;
    }
    set_bool(scope, controller, CTRL_PULLING, true);
    let algo = get_field(scope, controller, CTRL_PULL_ALGO);
    let Some(pull_promise) = invoke_pull_algo(scope, algo, controller) else {
        return;
    };
    let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, controller.into(), pull_fulfilled_cb),
        make_closure(scope, controller.into(), pull_or_start_rejected_cb),
    ) else {
        return;
    };
    upon_promise(scope, pull_promise, on_ok, on_err);
}

fn pull_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    set_bool(scope, controller, CTRL_PULLING, false);
    if get_bool(scope, controller, CTRL_PULL_AGAIN) {
        set_bool(scope, controller, CTRL_PULL_AGAIN, false);
        call_pull_if_needed(scope, controller);
    }
}

fn start_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    set_bool(scope, controller, CTRL_STARTED, true);
    set_bool(scope, controller, CTRL_PULLING, false);
    set_bool(scope, controller, CTRL_PULL_AGAIN, false);
    call_pull_if_needed(scope, controller);
}

fn pull_or_start_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    default_controller_error(scope, controller, args.get(0));
}

pub(crate) fn default_controller_close(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) {
    if !can_close_or_enqueue(scope, controller) {
        return;
    }
    let Some(stream) = get_opt_obj(scope, controller, CTRL_STREAM) else {
        return;
    };
    set_bool(scope, controller, CTRL_CLOSE_REQUESTED, true);
    let empty = get_opt_obj(scope, controller, CTRL_QUEUE).is_none_or(|q| fifo_is_empty(scope, q));
    if empty {
        clear_algorithms(scope, controller);
        readable_stream_close(scope, stream);
    }
}

pub(crate) fn default_controller_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<()> {
    if !can_close_or_enqueue(scope, controller) {
        return Some(());
    }
    let stream = get_opt_obj(scope, controller, CTRL_STREAM)?;
    if is_readable_stream_locked(scope, stream) && get_num_read_requests(scope, stream) > 0 {
        fulfill_read_request(scope, stream, chunk, false);
    } else {
        let chunk_size: v8::Local<'_, v8::Value> = if let Some(size_val) =
            get_opt_field(scope, controller, CTRL_SIZE_ALGO)
            && let Ok(size_fn) = v8::Local::<v8::Function>::try_from(size_val)
        {
            v8::tc_scope!(let tc, scope);
            let undef = v8::undefined(tc).into();
            match size_fn.call(tc, undef, &[chunk]) {
                Some(res) => res,
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    default_controller_error(tc, controller, exc);
                    tc.rethrow();
                    return None;
                }
            }
        } else {
            v8::Integer::new(scope, 1).into()
        };
        {
            v8::tc_scope!(let tc, scope);
            if enqueue_value_with_size(
                tc,
                controller,
                CTRL_QUEUE,
                CTRL_QUEUE_TOTAL_SIZE,
                chunk,
                chunk_size,
            )
            .is_none()
            {
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                default_controller_error(tc, controller, exc);
                tc.rethrow();
                return None;
            }
        }
    }
    call_pull_if_needed(scope, controller);
    Some(())
}

pub(crate) fn default_controller_error(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let Some(stream) = get_opt_obj(scope, controller, CTRL_STREAM) else {
        return;
    };
    if get_i32(scope, stream, RS_STATE) != STATE_READABLE {
        return;
    }
    reset_queue(scope, controller, CTRL_QUEUE, CTRL_QUEUE_TOTAL_SIZE);
    clear_algorithms(scope, controller);
    readable_stream_error(scope, stream, error);
}

fn default_controller_pull_steps(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    read_request: v8::Local<'_, v8::Object>,
) {
    let Some(stream) = get_opt_obj(scope, controller, CTRL_STREAM) else {
        return;
    };
    let has_queued =
        get_opt_obj(scope, controller, CTRL_QUEUE).is_some_and(|q| !fifo_is_empty(scope, q));
    if has_queued {
        let Some(chunk) = dequeue_value(scope, controller, CTRL_QUEUE, CTRL_QUEUE_TOTAL_SIZE)
        else {
            return;
        };
        let now_empty =
            get_opt_obj(scope, controller, CTRL_QUEUE).is_none_or(|q| fifo_is_empty(scope, q));
        if get_bool(scope, controller, CTRL_CLOSE_REQUESTED) && now_empty {
            clear_algorithms(scope, controller);
            readable_stream_close(scope, stream);
        } else {
            call_pull_if_needed(scope, controller);
        }
        run_read_request_chunk(scope, read_request, chunk);
    } else if let Some(reader) = get_opt_obj(scope, stream, RS_READER) {
        add_read_request(scope, reader, read_request);
        call_pull_if_needed(scope, controller);
    }
}

fn default_controller_cancel_steps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reason = v8::Local::new(scope, reason);
    reset_queue(scope, controller, CTRL_QUEUE, CTRL_QUEUE_TOTAL_SIZE);
    let algo = get_field(scope, controller, CTRL_CANCEL_ALGO);
    let result = invoke_cancel_algo(scope, algo, reason)?;
    clear_algorithms(scope, controller);
    Some(result)
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors WHATWG Streams SetUpReadableStreamDefaultController parameters directly"
)]
fn set_up_default_controller(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    controller: v8::Local<'_, v8::Object>,
    start_this: Option<v8::Local<'_, v8::Object>>,
    start_fn: Option<v8::Local<'_, v8::Function>>,
    pull_algo: v8::Local<'_, v8::Value>,
    cancel_algo: v8::Local<'_, v8::Value>,
    hwm: f64,
    size_algo: Option<v8::Local<'_, v8::Function>>,
) -> Option<()> {
    set_field(controller, CTRL_STREAM, stream.into());
    let queue = new_fifo(scope)?;
    set_field(controller, CTRL_QUEUE, queue.into());
    set_f64(scope, controller, CTRL_QUEUE_TOTAL_SIZE, 0.0);
    set_bool(scope, controller, CTRL_STARTED, false);
    set_bool(scope, controller, CTRL_CLOSE_REQUESTED, false);
    set_bool(scope, controller, CTRL_PULL_AGAIN, false);
    set_bool(scope, controller, CTRL_PULLING, false);
    if let Some(size_fn) = size_algo {
        set_field(controller, CTRL_SIZE_ALGO, size_fn.into());
    } else {
        clear_field(scope, controller, CTRL_SIZE_ALGO);
    }
    set_f64(scope, controller, CTRL_HWM, hwm);
    set_field(controller, CTRL_PULL_ALGO, pull_algo);
    set_field(controller, CTRL_CANCEL_ALGO, cancel_algo);
    set_field(stream, RS_CONTROLLER, controller.into());

    let start_result: v8::Local<'_, v8::Value> =
        if let (Some(this_obj), Some(func)) = (start_this, start_fn) {
            let arg: v8::Local<'_, v8::Value> = controller.into();
            func.call(scope, this_obj.into(), &[arg])?
        } else {
            v8::undefined(scope).into()
        };
    let start_promise = promise_resolve(scope, start_result)?;
    attach_default_controller_start(scope, controller, start_promise);
    Some(())
}

fn attach_default_controller_start(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    start_promise: v8::Local<'_, v8::Promise>,
) {
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, controller.into(), start_fulfilled_cb),
        make_closure(scope, controller.into(), pull_or_start_rejected_cb),
    ) {
        upon_promise(scope, start_promise, on_ok, on_err);
    }
}

/// Allocates an uninitialized branded `ReadableStream` wrapper in the current
/// realm without executing JavaScript (safe inside V8 `ValueDeserializer`
/// host-object callbacks once interfaces are prewarmed).
pub(super) fn alloc_readable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    new_branded_instance(
        scope,
        InterfaceId::ReadableStream,
        Brand::ReadableStream,
        RS_FIELDS,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared initializer parameterized by tagged source algorithm ids"
)]
fn init_tagged_readable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    pull_kind: i32,
    cancel_kind: i32,
    state: v8::Local<'s, v8::Object>,
    start_promise: v8::Local<'_, v8::Promise>,
    hwm: f64,
    size_algo: Option<v8::Local<'_, v8::Function>>,
) -> Option<()> {
    initialize_readable_stream(scope, stream);
    let controller = new_branded_instance(
        scope,
        InterfaceId::ReadableStreamDefaultController,
        Brand::ReadableStreamDefaultController,
        CTRL_FIELDS,
    )?;
    let pull_algo = make_tagged_algo(scope, pull_kind, state)?;
    let cancel_algo = make_tagged_algo(scope, cancel_kind, state)?;
    set_field(controller, CTRL_STREAM, stream.into());
    let queue = new_fifo(scope)?;
    set_field(controller, CTRL_QUEUE, queue.into());
    set_f64(scope, controller, CTRL_QUEUE_TOTAL_SIZE, 0.0);
    set_bool(scope, controller, CTRL_STARTED, false);
    set_bool(scope, controller, CTRL_CLOSE_REQUESTED, false);
    set_bool(scope, controller, CTRL_PULL_AGAIN, false);
    set_bool(scope, controller, CTRL_PULLING, false);
    if let Some(size_fn) = size_algo {
        set_field(controller, CTRL_SIZE_ALGO, size_fn.into());
    } else {
        clear_field(scope, controller, CTRL_SIZE_ALGO);
    }
    set_f64(scope, controller, CTRL_HWM, hwm);
    set_field(controller, CTRL_PULL_ALGO, pull_algo);
    set_field(controller, CTRL_CANCEL_ALGO, cancel_algo);
    set_field(stream, RS_CONTROLLER, controller.into());
    attach_default_controller_start(scope, controller, start_promise);
    Some(())
}

/// WHATWG Streams `CreateReadableStream` wired to a `TransformStream`'s shared
/// `startPromise`, pull algorithm, and cancel algorithm.
pub(crate) fn create_transform_readable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform: v8::Local<'s, v8::Object>,
    start_promise: v8::Local<'_, v8::Promise>,
    hwm: f64,
    size_algo: Option<v8::Local<'_, v8::Function>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let stream = alloc_readable_stream(scope)?;
    init_tagged_readable_stream(
        scope,
        stream,
        ALGO_TRANSFORM_PULL,
        ALGO_TRANSFORM_CANCEL,
        transform,
        start_promise,
        hwm,
        size_algo,
    )?;
    Some(stream)
}

/// Initializes a pre-allocated `ReadableStream` as the `highWaterMark = 0`
/// endpoint of a transferred stream (WHATWG Streams §3.6.3).
pub(super) fn init_transfer_readable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    state: v8::Local<'s, v8::Object>,
) -> Option<()> {
    let start_promise = promise_resolved_undefined(scope)?;
    init_tagged_readable_stream(
        scope,
        stream,
        ALGO_TRANSFER_PULL,
        ALGO_TRANSFER_CANCEL,
        state,
        start_promise,
        0.0,
        None,
    )
}

// ============================================================================
// ReadableStreamDefaultTee (§4.8.2)
// ============================================================================

fn readable_stream_default_tee<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let (branch_1, branch_2) = readable_stream_default_tee_branches(scope, stream)?;
    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let out = v8::Array::new(cs, 2);
    set_array_index(cs, out, 0, branch_1.into());
    set_array_index(cs, out, 1, branch_2.into());
    Some(out)
}

fn readable_stream_default_tee_branches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let reader = acquire_default_reader(scope, stream)?;
    let tee_state = new_record(scope, TEE_FIELDS)?;
    let (cancel_resolver, cancel_promise) = new_promise_pair(scope)?;
    set_field(tee_state, TEE_STREAM, stream.into());
    set_field(tee_state, TEE_READER, reader.into());
    set_bool(scope, tee_state, TEE_READING, false);
    set_bool(scope, tee_state, TEE_READ_AGAIN, false);
    set_bool(scope, tee_state, TEE_CANCELED_1, false);
    set_bool(scope, tee_state, TEE_CANCELED_2, false);
    set_field(tee_state, TEE_CANCEL_RESOLVER, cancel_resolver.into());
    set_field(tee_state, TEE_CANCEL_PROMISE, cancel_promise.into());

    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let pull_algo = make_tagged_algo(cs, ALGO_TEE_PULL, tee_state)?;
    let cancel_1 = make_tagged_algo(cs, ALGO_TEE_CANCEL_1, tee_state)?;
    let cancel_2 = make_tagged_algo(cs, ALGO_TEE_CANCEL_2, tee_state)?;
    let branch_1 = create_readable_stream_internal(cs, pull_algo, cancel_1, 1.0, None)?;
    let branch_2 = create_readable_stream_internal(cs, pull_algo, cancel_2, 1.0, None)?;
    set_field(tee_state, TEE_BRANCH_1, branch_1.into());
    set_field(tee_state, TEE_BRANCH_2, branch_2.into());

    if let Some(closed_val) = get_opt_field(cs, reader, READER_CLOSED_PROMISE)
        && let Ok(closed_promise) = v8::Local::<v8::Promise>::try_from(closed_val)
        && let Some(on_reject) = make_closure(cs, tee_state.into(), tee_closed_rejected_cb)
    {
        upon_rejection(cs, closed_promise, on_reject);
    }

    Some((branch_1, branch_2))
}

fn tee_pull<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tee_state: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if get_bool(scope, tee_state, TEE_READING) {
        set_bool(scope, tee_state, TEE_READ_AGAIN, true);
        return promise_resolved_undefined(scope);
    }
    set_bool(scope, tee_state, TEE_READING, true);
    let reader = get_opt_obj(scope, tee_state, TEE_READER)?;
    let req = make_read_request(scope, READ_REQ_TEE, tee_state.into())?;
    default_reader_read(scope, reader, req);
    promise_resolved_undefined(scope)
}

fn tee_chunk_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(tee_state) = get_opt_obj(scope, payload, TEE_CHUNK_STATE) else {
        return;
    };
    let chunk = get_field(scope, payload, TEE_CHUNK_VALUE);
    set_bool(scope, tee_state, TEE_READ_AGAIN, false);
    if !get_bool(scope, tee_state, TEE_CANCELED_1)
        && let Some(b1) = get_opt_obj(scope, tee_state, TEE_BRANCH_1)
        && let Some(c1) = get_opt_obj(scope, b1, RS_CONTROLLER)
    {
        let _ = default_controller_enqueue(scope, c1, chunk);
    }
    if !get_bool(scope, tee_state, TEE_CANCELED_2)
        && let Some(b2) = get_opt_obj(scope, tee_state, TEE_BRANCH_2)
        && let Some(c2) = get_opt_obj(scope, b2, RS_CONTROLLER)
    {
        let _ = default_controller_enqueue(scope, c2, chunk);
    }
    set_bool(scope, tee_state, TEE_READING, false);
    if get_bool(scope, tee_state, TEE_READ_AGAIN) {
        let _ = tee_pull(scope, tee_state);
    }
}

fn tee_handle_close(scope: &mut v8::PinScope<'_, '_>, tee_state: v8::Local<'_, v8::Object>) {
    set_bool(scope, tee_state, TEE_READING, false);
    let c1_canceled = get_bool(scope, tee_state, TEE_CANCELED_1);
    let c2_canceled = get_bool(scope, tee_state, TEE_CANCELED_2);
    if !c1_canceled
        && let Some(b1) = get_opt_obj(scope, tee_state, TEE_BRANCH_1)
        && let Some(c1) = get_opt_obj(scope, b1, RS_CONTROLLER)
    {
        default_controller_close(scope, c1);
    }
    if !c2_canceled
        && let Some(b2) = get_opt_obj(scope, tee_state, TEE_BRANCH_2)
        && let Some(c2) = get_opt_obj(scope, b2, RS_CONTROLLER)
    {
        default_controller_close(scope, c2);
    }
    if !c1_canceled || !c2_canceled {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, tee_state, TEE_CANCEL_RESOLVER, undef);
    }
}

fn tee_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tee_state: v8::Local<'s, v8::Object>,
    is_branch_1: bool,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if is_branch_1 {
        set_bool(scope, tee_state, TEE_CANCELED_1, true);
        set_field(tee_state, TEE_REASON_1, reason);
    } else {
        set_bool(scope, tee_state, TEE_CANCELED_2, true);
        set_field(tee_state, TEE_REASON_2, reason);
    }
    let other_canceled = if is_branch_1 {
        get_bool(scope, tee_state, TEE_CANCELED_2)
    } else {
        get_bool(scope, tee_state, TEE_CANCELED_1)
    };
    if other_canceled && let Some(stream) = get_opt_obj(scope, tee_state, TEE_STREAM) {
        let r1 = get_field(scope, tee_state, TEE_REASON_1);
        let r2 = get_field(scope, tee_state, TEE_REASON_2);
        let composite = v8::Array::new(scope, 2);
        set_array_index(scope, composite, 0, r1);
        set_array_index(scope, composite, 1, r2);
        if let Some(cancel_result) = readable_stream_cancel(scope, stream, composite.into()) {
            resolve_stored(scope, tee_state, TEE_CANCEL_RESOLVER, cancel_result.into());
        }
    }
    let promise_val = get_field(scope, tee_state, TEE_CANCEL_PROMISE);
    v8::Local::<v8::Promise>::try_from(promise_val).ok()
}

fn tee_closed_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(tee_state) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let reason = args.get(0);
    if let Some(b1) = get_opt_obj(scope, tee_state, TEE_BRANCH_1)
        && let Some(c1) = get_opt_obj(scope, b1, RS_CONTROLLER)
    {
        default_controller_error(scope, c1, reason);
    }
    if let Some(b2) = get_opt_obj(scope, tee_state, TEE_BRANCH_2)
        && let Some(c2) = get_opt_obj(scope, b2, RS_CONTROLLER)
    {
        default_controller_error(scope, c2, reason);
    }
    if !get_bool(scope, tee_state, TEE_CANCELED_1) || !get_bool(scope, tee_state, TEE_CANCELED_2) {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, tee_state, TEE_CANCEL_RESOLVER, undef);
    }
}

// ============================================================================
// Asynchronous iterator (§4.2.5 / WebIDL default async iterator)
// ============================================================================

fn clear_ongoing_if_same(
    scope: &mut v8::PinScope<'_, '_>,
    iter: v8::Local<'_, v8::Object>,
    promise: v8::Local<'_, v8::Value>,
) {
    if let Some(current) = get_opt_field(scope, iter, ITER_ONGOING_PROMISE)
        && current.same_value(promise)
    {
        clear_field(scope, iter, ITER_ONGOING_PROMISE);
    }
}

/// Runs WebIDL's "get the next iteration result" step and wraps the inner
/// promise via native `then2` so the `{ value, done }` reaction observes the
/// standard extra microtask hop (allowing a queued follow-up `pull()` to run
/// before `await it.next()` resumes).
fn start_async_iter_next_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iter: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if get_bool(scope, iter, ITER_FINISHED) {
        let ctx = relevant_context(scope, iter);
        let cs = &mut v8::ContextScope::new(scope, ctx);
        let undef = v8::undefined(cs).into();
        let res = create_iter_result(cs, undef, true);
        return promise_resolve(cs, res);
    }
    let Some(reader) = get_opt_obj(scope, iter, ITER_READER) else {
        let err = type_error(
            scope,
            "Cannot read from a released ReadableStream iterator.",
        );
        return promise_rejected_with(scope, err);
    };
    let (inner_resolver, inner_promise) = new_promise_pair(scope)?;
    let payload = new_record(scope, ITER_REQ_FIELDS)?;
    set_field(payload, ITER_REQ_ITER, iter.into());
    set_field(payload, ITER_REQ_RESOLVER, inner_resolver.into());
    let on_ok = make_closure(scope, payload.into(), iter_next_wrap_ok_cb)?;
    let on_err = make_closure(scope, payload.into(), iter_next_wrap_err_cb)?;
    let outer_promise = inner_promise.then2(scope, on_ok, on_err)?;
    set_field(payload, ITER_REQ_PROMISE, outer_promise.into());
    if let Some(req) = make_read_request(scope, READ_REQ_ASYNC_ITER, payload.into()) {
        default_reader_read(scope, reader, req);
    }
    Some(outer_promise)
}

fn iter_next_wrap_ok_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let (Some(iter), Some(promise)) = (
        get_opt_obj(scope, payload, ITER_REQ_ITER),
        get_opt_field(scope, payload, ITER_REQ_PROMISE),
    ) {
        clear_ongoing_if_same(scope, iter, promise);
        let value = get_field(scope, payload, ITER_REQ_VALUE);
        let done = get_bool(scope, payload, ITER_REQ_DONE);
        clear_field(scope, payload, ITER_REQ_VALUE);
        let ctx = relevant_context(scope, iter);
        let cs = &mut v8::ContextScope::new(scope, ctx);
        rv.set(create_iter_result(cs, value, done));
    }
}

fn iter_next_wrap_err_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data())
        && let (Some(iter), Some(promise)) = (
            get_opt_obj(scope, payload, ITER_REQ_ITER),
            get_opt_field(scope, payload, ITER_REQ_PROMISE),
        )
    {
        clear_ongoing_if_same(scope, iter, promise);
    }
    scope.throw_exception(args.get(0));
}

fn async_iter_next_queued_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Ok(iter) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(next_promise) = start_async_iter_next_promise(scope, iter) {
        rv.set(next_promise.into());
    }
}

fn async_iter_next(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(iter) = (if super::common::has_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamAsyncIterator,
    ) {
        Some(args.this())
    } else {
        None
    }) else {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    };
    if let Some(ongoing_val) = get_opt_field(scope, iter, ITER_ONGOING_PROMISE)
        && let Ok(ongoing) = v8::Local::<v8::Promise>::try_from(ongoing_val)
    {
        let Some(step_fn) = make_closure(scope, iter.into(), async_iter_next_queued_cb) else {
            return;
        };
        let Some(chained) = ongoing.then2(scope, step_fn, step_fn) else {
            return;
        };
        set_field(iter, ITER_ONGOING_PROMISE, chained.into());
        attach_clear_ongoing(scope, iter, chained);
        rv.set(chained.into());
        return;
    }
    let Some(promise) = start_async_iter_next_promise(scope, iter) else {
        return;
    };
    if !get_bool(scope, iter, ITER_FINISHED) || promise.state() == v8::PromiseState::Pending {
        set_field(iter, ITER_ONGOING_PROMISE, promise.into());
    }
    rv.set(promise.into());
}

fn attach_clear_ongoing(
    scope: &mut v8::PinScope<'_, '_>,
    iter: v8::Local<'_, v8::Object>,
    promise: v8::Local<'_, v8::Promise>,
) {
    if let Some(rec) = new_record(scope, 2) {
        set_field(rec, 0, iter.into());
        set_field(rec, 1, promise.into());
        if let Some(cb) = make_closure(scope, rec.into(), clear_ongoing_cb) {
            upon_promise(scope, promise, cb, cb);
        }
    }
}

fn clear_ongoing_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(rec) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(iter) = get_opt_obj(scope, rec, 0)
    {
        let promise = get_field(scope, rec, 1);
        clear_ongoing_if_same(scope, iter, promise);
    }
}

fn run_async_iter_return_steps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iter: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let ctx = relevant_context(scope, iter);
    if get_bool(scope, iter, ITER_FINISHED) {
        let cs = &mut v8::ContextScope::new(scope, ctx);
        let res = create_iter_result(cs, value, true);
        return promise_resolve(cs, res);
    }
    set_bool(scope, iter, ITER_FINISHED, true);
    let reader = get_opt_obj(scope, iter, ITER_READER)?;
    let prevent_cancel = get_bool(scope, iter, ITER_PREVENT_CANCEL);
    if !prevent_cancel {
        let result = reader_generic_cancel(scope, reader, value)?;
        reader_generic_release(scope, reader);
        let box_rec = new_record(scope, 2)?;
        set_field(box_rec, 0, iter.into());
        set_field(box_rec, 1, value);
        let on_ok = make_closure(scope, box_rec.into(), iter_return_wrap_cb)?;
        return result.then(scope, on_ok);
    }
    reader_generic_release(scope, reader);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let res = create_iter_result(cs, value, true);
    promise_resolve(cs, res)
}

fn iter_return_wrap_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if let Ok(rec) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(iter) = get_opt_obj(scope, rec, 0)
    {
        let value = get_field(scope, rec, 1);
        let ctx = relevant_context(scope, iter);
        let cs = &mut v8::ContextScope::new(scope, ctx);
        rv.set(create_iter_result(cs, value, true));
    }
}

fn async_iter_return_queued_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(iter) = get_opt_obj(scope, payload, ITER_RET_ITER) else {
        return;
    };
    let value = get_field(scope, payload, ITER_RET_VALUE);
    if let Some(p) = run_async_iter_return_steps(scope, iter, value) {
        rv.set(p.into());
    }
}

fn async_iter_return(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(iter) = (if super::common::has_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamAsyncIterator,
    ) {
        Some(args.this())
    } else {
        None
    }) else {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    };
    let value = args.get(0);
    if let Some(ongoing_val) = get_opt_field(scope, iter, ITER_ONGOING_PROMISE)
        && let Ok(ongoing) = v8::Local::<v8::Promise>::try_from(ongoing_val)
    {
        let Some(payload) = new_record(scope, ITER_RET_FIELDS) else {
            return;
        };
        set_field(payload, ITER_RET_ITER, iter.into());
        set_field(payload, ITER_RET_VALUE, value);
        let Some(step_fn) = make_closure(scope, payload.into(), async_iter_return_queued_cb) else {
            return;
        };
        let Some(chained) = ongoing.then2(scope, step_fn, step_fn) else {
            return;
        };
        set_field(payload, ITER_RET_PROMISE, chained.into());
        set_field(iter, ITER_ONGOING_PROMISE, chained.into());
        attach_clear_ongoing(scope, iter, chained);
        rv.set(chained.into());
        return;
    }
    if let Some(promise) = run_async_iter_return_steps(scope, iter, value) {
        set_field(iter, ITER_ONGOING_PROMISE, promise.into());
        attach_clear_ongoing(scope, iter, promise);
        rv.set(promise.into());
    }
}

// ============================================================================
// ReadableStream.from(asyncIterable) (§4.2.4.1)
// ============================================================================

fn from_pull<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from_state: v8::Local<'_, v8::Object>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let from_state = v8::Local::new(scope, from_state);
    let controller = v8::Local::new(scope, controller);
    let iterator = get_opt_obj(scope, from_state, FROM_ITERATOR)?;
    let next_val = get_field(scope, from_state, FROM_NEXT_METHOD);
    let is_sync = get_bool(scope, from_state, FROM_IS_SYNC);
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        let err = type_error(scope, "Iterator 'next' property is not callable.");
        return promise_rejected_with(scope, err);
    };
    v8::tc_scope!(let tc, scope);
    let Some(raw_result) = next_fn.call(tc, iterator.into(), &[]) else {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        return promise_rejected_with(tc, exc);
    };
    if is_sync {
        let Ok(result_obj) = v8::Local::<v8::Object>::try_from(raw_result) else {
            let err = type_error(tc, "Iterator result is not an object.");
            return promise_rejected_with(tc, err);
        };
        let done_key = v8_str(tc, "done");
        let Some(done_val) = result_obj.get(tc, done_key.into()) else {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            return promise_rejected_with(tc, exc);
        };
        let done = done_val.boolean_value(tc);
        let value_key = v8_str(tc, "value");
        let Some(value) = result_obj.get(tc, value_key.into()) else {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            return promise_rejected_with(tc, exc);
        };
        let value_promise = promise_resolve(tc, value)?;
        let cont = new_record(tc, FROM_CONT_FIELDS)?;
        set_field(cont, FROM_CONT_CTRL, controller.into());
        set_field(cont, FROM_CONT_STATE, from_state.into());
        set_bool(tc, cont, FROM_CONT_DONE, done);
        let on_ok = make_closure(tc, cont.into(), from_sync_value_fulfilled_cb)?;
        if done {
            return value_promise.then(tc, on_ok);
        }
        let on_err = make_closure(tc, cont.into(), from_sync_value_rejected_cb)?;
        return value_promise.then2(tc, on_ok, on_err);
    }
    let next_promise = promise_resolve(tc, raw_result)?;
    let on_ok = make_closure(tc, controller.into(), from_async_next_fulfilled_cb)?;
    next_promise.then(tc, on_ok)
}

fn from_sync_value_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Ok(cont) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(controller) = get_opt_obj(scope, cont, FROM_CONT_CTRL) else {
        return;
    };
    if get_bool(scope, cont, FROM_CONT_DONE) {
        default_controller_close(scope, controller);
    } else if default_controller_enqueue(scope, controller, args.get(0)).is_none() {
        return;
    }
    rv.set_undefined();
}

fn from_sync_value_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    // ECMA-262 `AsyncFromSyncIteratorContinuation` closes the underlying sync
    // iterator while preserving the original rejection reason.
    let reason = args.get(0);
    if let Ok(cont) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(from_state) = get_opt_obj(scope, cont, FROM_CONT_STATE)
        && let Some(iterator) = get_opt_obj(scope, from_state, FROM_ITERATOR)
    {
        v8::tc_scope!(let tc, scope);
        let return_key = v8_str(tc, "return");
        if let Some(Some(ret_fn)) = get_method(tc, iterator, return_key.into()) {
            let _ = ret_fn.call(tc, iterator.into(), &[]);
        }
    }
    scope.throw_exception(reason);
}

fn from_async_next_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Ok(result_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "The promise returned by the iterator's next() method must fulfill with an object.",
        );
        return;
    };
    let done_key = v8_str(scope, "done");
    let Some(done_val) = result_obj.get(scope, done_key.into()) else {
        return;
    };
    if done_val.boolean_value(scope) {
        default_controller_close(scope, controller);
    } else {
        let value_key = v8_str(scope, "value");
        let Some(value) = result_obj.get(scope, value_key.into()) else {
            return;
        };
        if default_controller_enqueue(scope, controller, value).is_none() {
            return;
        }
    }
    rv.set_undefined();
}

fn from_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from_state: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let iterator = get_opt_obj(scope, from_state, FROM_ITERATOR)?;
    let is_sync = get_bool(scope, from_state, FROM_IS_SYNC);
    v8::tc_scope!(let tc, scope);
    let return_key = v8_str(tc, "return");
    let Some(maybe_return) = get_method(tc, iterator, return_key.into()) else {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        return promise_rejected_with(tc, exc);
    };
    let Some(return_fn) = maybe_return else {
        return promise_resolved_undefined(tc);
    };
    let Some(raw_result) = return_fn.call(tc, iterator.into(), &[reason]) else {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        return promise_rejected_with(tc, exc);
    };
    if is_sync {
        let Ok(result_obj) = v8::Local::<v8::Object>::try_from(raw_result) else {
            let err = type_error(tc, "Iterator result is not an object.");
            return promise_rejected_with(tc, err);
        };
        let done_key = v8_str(tc, "done");
        if result_obj.get(tc, done_key.into()).is_none() {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            return promise_rejected_with(tc, exc);
        }
        let value_key = v8_str(tc, "value");
        let Some(value) = result_obj.get(tc, value_key.into()) else {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            return promise_rejected_with(tc, exc);
        };
        let value_promise = promise_resolve(tc, value)?;
        let undef = v8::undefined(tc).into();
        let on_ok = make_closure(tc, undef, return_undefined_cb)?;
        return value_promise.then(tc, on_ok);
    }
    let promise = promise_resolve(tc, raw_result)?;
    let undef = v8::undefined(tc).into();
    let on_ok = make_closure(tc, undef, ensure_object_then_undef_cb)?;
    promise.then(tc, on_ok)
}

fn ensure_object_then_undef_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !args.get(0).is_object() {
        throw_type_error(
            scope,
            "The promise returned by the iterator's return() method must fulfill with an object.",
        );
        return;
    }
    rv.set_undefined();
}

// ============================================================================
// JS entry points
// ============================================================================

fn construct_rs(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStream': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let raw_source = args.get(0);
    let source_supplied = !raw_source.is_undefined();
    let underlying_source = if source_supplied {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(raw_source) else {
            throw_type_error(
                scope,
                "Failed to construct 'ReadableStream': parameter 1 is not of type 'object'.",
            );
            return;
        };
        obj
    } else {
        v8::Object::new(scope)
    };
    let Some(strategy) = convert_queuing_strategy(scope, args.get(1)) else {
        return;
    };

    // Convert `UnderlyingSource` dictionary members in WebIDL lexicographical
    // order: `autoAllocateChunkSize`, `cancel`, `pull`, `start`, `type`.
    let (auto_allocate_chunk_size, cancel_fn, pull_fn, start_fn, is_bytes) = if source_supplied {
        let aacs_key = v8_str(scope, "autoAllocateChunkSize");
        let Some(aacs_val) = underlying_source.get(scope, aacs_key.into()) else {
            return;
        };
        let auto_allocate_chunk_size = if aacs_val.is_undefined() {
            None
        } else {
            let Some(parsed) = convert_enforce_range_u64(scope, aacs_val) else {
                return;
            };
            Some(parsed)
        };
        let Some(cancel_fn) =
            get_optional_callback(scope, underlying_source, "UnderlyingSource", "cancel")
        else {
            return;
        };
        let Some(pull_fn) =
            get_optional_callback(scope, underlying_source, "UnderlyingSource", "pull")
        else {
            return;
        };
        let Some(start_fn) =
            get_optional_callback(scope, underlying_source, "UnderlyingSource", "start")
        else {
            return;
        };
        let type_key = v8_str(scope, "type");
        let Some(type_val) = underlying_source.get(scope, type_key.into()) else {
            return;
        };
        let is_bytes = if type_val.is_undefined() {
            false
        } else {
            let Some(type_str) = type_val.to_string(scope) else {
                return;
            };
            let s = type_str.to_rust_string_lossy(scope);
            if s == "bytes" {
                true
            } else {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to construct 'ReadableStream': Failed to read the 'type' property from 'UnderlyingSource': The provided value '{s}' is not a valid enum value of type ReadableStreamType."
                    ),
                );
                return;
            }
        };
        (
            auto_allocate_chunk_size,
            cancel_fn,
            pull_fn,
            start_fn,
            is_bytes,
        )
    } else {
        (None, None, None, None, false)
    };

    let this = args.this();
    initialize_readable_stream(scope, this);
    if is_bytes {
        if strategy.size.is_some() {
            throw_range_error(
                scope,
                "Failed to construct 'ReadableStream': The strategy for a readable byte stream cannot have a size function.",
            );
            return;
        }
        let Some(hwm) = extract_high_water_mark(scope, &strategy, 0.0) else {
            return;
        };
        let _ = super::byte::set_up_byte_controller_from_source(
            scope,
            this,
            underlying_source,
            start_fn,
            pull_fn,
            cancel_fn,
            hwm,
            auto_allocate_chunk_size,
        );
        return;
    }
    let Some(hwm) = extract_high_water_mark(scope, &strategy, 1.0) else {
        return;
    };
    let pull_algo = match pull_fn {
        Some(f) => match make_js_algo(scope, underlying_source, f) {
            Some(a) => a,
            None => return,
        },
        None => v8::undefined(scope).into(),
    };
    let cancel_algo = match cancel_fn {
        Some(f) => match make_js_algo(scope, underlying_source, f) {
            Some(a) => a,
            None => return,
        },
        None => v8::undefined(scope).into(),
    };
    let Some(controller) = new_branded_instance(
        scope,
        InterfaceId::ReadableStreamDefaultController,
        Brand::ReadableStreamDefaultController,
        CTRL_FIELDS,
    ) else {
        return;
    };
    let _ = set_up_default_controller(
        scope,
        this,
        controller,
        start_fn.map(|_| underlying_source),
        start_fn,
        pull_algo,
        cancel_algo,
        hwm,
        strategy.size,
    );
}

fn rs_from(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'from' on 'ReadableStream': 1 argument required, but only 0 present.",
        );
        return;
    }
    let iterable = args.get(0);
    let Ok(boxed) = v8::Local::<v8::Object>::try_from(iterable) else {
        throw_type_error(
            scope,
            "Failed to execute 'from' on 'ReadableStream': The provided value is not an object.",
        );
        return;
    };
    let boxed = v8::Local::new(scope, boxed);
    let async_sym = v8::Symbol::get_async_iterator(scope);
    let Some(async_method) = get_method(scope, boxed, async_sym.into()) else {
        return;
    };
    let (iterator, next_method, is_sync) = if let Some(method) = async_method {
        let Some(raw_iter) = method.call(scope, iterable, &[]) else {
            return;
        };
        let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(raw_iter) else {
            throw_type_error(
                scope,
                "Result of the Symbol.asyncIterator method is not an object.",
            );
            return;
        };
        let next_key = v8_str(scope, "next");
        let Some(next_val) = iter_obj.get(scope, next_key.into()) else {
            return;
        };
        (iter_obj, next_val, false)
    } else {
        let sync_sym = v8::Symbol::get_iterator(scope);
        let Some(maybe_sync) = get_method(scope, boxed, sync_sym.into()) else {
            return;
        };
        let Some(sync_method) = maybe_sync else {
            throw_type_error(
                scope,
                "Failed to execute 'from' on 'ReadableStream': The provided value is not iterable.",
            );
            return;
        };
        let Some(raw_iter) = sync_method.call(scope, iterable, &[]) else {
            return;
        };
        let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(raw_iter) else {
            throw_type_error(
                scope,
                "Result of the Symbol.iterator method is not an object.",
            );
            return;
        };
        let next_key = v8_str(scope, "next");
        let Some(next_val) = iter_obj.get(scope, next_key.into()) else {
            return;
        };
        (iter_obj, next_val, true)
    };
    let Some(from_state) = new_record(scope, FROM_FIELDS) else {
        return;
    };
    set_field(from_state, FROM_ITERATOR, iterator.into());
    set_field(from_state, FROM_NEXT_METHOD, next_method);
    set_bool(scope, from_state, FROM_IS_SYNC, is_sync);
    let (Some(pull_algo), Some(cancel_algo)) = (
        make_tagged_algo(scope, ALGO_FROM_PULL, from_state),
        make_tagged_algo(scope, ALGO_FROM_CANCEL, from_state),
    ) else {
        return;
    };
    if let Some(stream) = create_readable_stream_internal(scope, pull_algo, cancel_algo, 0.0, None)
    {
        rv.set(stream.into());
    }
}

fn rs_get_locked(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set_bool(is_readable_stream_locked(scope, stream));
}

fn rs_cancel(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !super::common::has_brand(scope, args.this().into(), Brand::ReadableStream) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let stream = args.this();
    if is_readable_stream_locked(scope, stream) {
        let err = type_error(scope, "Cannot cancel a locked stream.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = readable_stream_cancel(scope, stream, args.get(0)) {
        rv.set(p.into());
    }
}

fn rs_get_reader(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    let options = args.get(0);
    if !options.is_undefined() && !options.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(options) else {
            throw_type_error(
                scope,
                "Failed to execute 'getReader' on 'ReadableStream': The provided value is not of type 'ReadableStreamGetReaderOptions'.",
            );
            return;
        };
        let mode_key = v8_str(scope, "mode");
        let Some(mode_val) = obj.get(scope, mode_key.into()) else {
            return;
        };
        if !mode_val.is_undefined() {
            let Some(mode_str) = mode_val.to_string(scope) else {
                return;
            };
            let s = mode_str.to_rust_string_lossy(scope);
            if s == "byob" {
                if let Some(reader) = super::byte::acquire_byob_reader(scope, stream) {
                    rv.set(reader.into());
                }
                return;
            }
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'getReader' on 'ReadableStream': The provided mode '{s}' is not valid."
                ),
            );
            return;
        }
    }
    if let Some(reader) = acquire_default_reader(scope, stream) {
        rv.set(reader.into());
    }
}

fn rs_tee(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    let branches = if get_opt_obj(scope, stream, RS_CONTROLLER)
        .is_some_and(|c| has_brand(scope, c.into(), Brand::ReadableByteStreamController))
    {
        super::byte::readable_byte_stream_tee(scope, stream)
    } else {
        readable_stream_default_tee(scope, stream)
    };
    if let Some(branches) = branches {
        rv.set(branches.into());
    }
}

fn rs_values(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    let options = args.get(0);
    let prevent_cancel = if options.is_undefined() || options.is_null() {
        false
    } else {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(options) else {
            throw_type_error(
                scope,
                "Failed to execute 'values' on 'ReadableStream': The provided value is not of type 'ReadableStreamIteratorOptions'.",
            );
            return;
        };
        let key = v8_str(scope, "preventCancel");
        let Some(val) = obj.get(scope, key.into()) else {
            return;
        };
        val.boolean_value(scope)
    };
    let Some(reader) = acquire_default_reader(scope, stream) else {
        return;
    };
    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let Some(proto) = ensure_async_iter_proto(cs) else {
        return;
    };
    let Some(iter) = new_record(cs, ITER_FIELDS) else {
        return;
    };
    let _ = iter.set_prototype(cs, proto.into());
    set_brand(cs, iter, Brand::ReadableStreamAsyncIterator);
    set_field(iter, ITER_READER, reader.into());
    set_bool(cs, iter, ITER_PREVENT_CANCEL, prevent_cancel);
    set_bool(cs, iter, ITER_FINISHED, false);
    rv.set(iter.into());
}

fn construct_default_reader(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamDefaultReader': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamDefaultReader': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(stream) = require_brand(
        scope,
        args.get(0),
        Brand::ReadableStream,
        "Failed to construct 'ReadableStreamDefaultReader': parameter 1 is not of type 'ReadableStream'.",
    ) else {
        return;
    };
    let _ = set_up_default_reader(scope, args.this(), stream);
}

fn reader_get_closed(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !super::common::has_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultReader,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    rv.set(get_field(scope, args.this(), READER_CLOSED_PROMISE));
}

fn reader_cancel(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !super::common::has_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultReader,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let reader = args.this();
    if get_opt_obj(scope, reader, READER_STREAM).is_none() {
        let err = type_error(scope, "Cannot cancel a stream using a released reader.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = reader_generic_cancel(scope, reader, args.get(0)) {
        rv.set(p.into());
    }
}

fn reader_read(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !super::common::has_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultReader,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let reader = args.this();
    if get_opt_obj(scope, reader, READER_STREAM).is_none() {
        let err = type_error(scope, "Cannot read from a stream using a released reader.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let Some((resolver, promise)) = new_promise_pair(scope) else {
        return;
    };
    if let Some(req) = make_read_request(scope, READ_REQ_DEFAULT, resolver.into()) {
        default_reader_read(scope, reader, req);
    }
    rv.set(promise.into());
}

fn reader_release_lock(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(reader) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultReader,
        "Illegal invocation",
    ) else {
        return;
    };
    if get_opt_obj(scope, reader, READER_STREAM).is_none() {
        return;
    }
    default_reader_release(scope, reader);
}

fn construct_illegal_controller(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn ctrl_get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    match get_desired_size(scope, controller) {
        Some(size) => rv.set_double(size),
        None => rv.set_null(),
    }
}

fn ctrl_close(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    if !can_close_or_enqueue(scope, controller) {
        throw_type_error(
            scope,
            "Cannot close a readable stream that has already been requested to be closed or is not readable.",
        );
        return;
    }
    default_controller_close(scope, controller);
}

fn ctrl_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    if !can_close_or_enqueue(scope, controller) {
        throw_type_error(
            scope,
            "Cannot enqueue a chunk into a readable stream that is closed or has been requested to be closed.",
        );
        return;
    }
    let _ = default_controller_enqueue(scope, controller, args.get(0));
}

fn ctrl_error(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    default_controller_error(scope, controller, args.get(0));
}
