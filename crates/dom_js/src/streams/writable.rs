//! `WritableStream`, `WritableStreamDefaultWriter`, and
//! `WritableStreamDefaultController` (WHATWG Streams Standard §5, corresponding
//! to Chromium's `writable_stream.cc`).

use super::common::{
    Brand, InterfaceId, abort_signal_with_reason, base_interface_template, clear_field,
    convert_queuing_strategy, create_abort_signal, define_getter, define_method, dequeue_value,
    enqueue_value_with_size, extract_high_water_mark, fifo_is_empty, fifo_pop, fifo_push, get_bool,
    get_f64, get_field, get_i32, get_opt_field, get_opt_obj, get_optional_callback, has_brand,
    make_closure, mark_stored_handled, new_branded_instance, new_fifo, new_promise_pair,
    new_record, peek_queue_value, promise_rejected_handled, promise_rejected_with, promise_resolve,
    promise_resolved_undefined, reject_record, reject_stored, require_brand, reset_queue,
    resolve_stored, set_bool, set_brand, set_f64, set_field, set_i32, throw_range_error,
    throw_type_error, type_error, upon_promise,
};
use crate::templates::string as v8_str;

// --- WritableStream internal slots ---
const WS_STATE: usize = 0;
const WS_STORED_ERROR: usize = 1;
const WS_WRITER: usize = 2;
const WS_CONTROLLER: usize = 3;
const WS_IN_FLIGHT_WRITE_RESOLVER: usize = 4;
const WS_CLOSE_REQUEST_RESOLVER: usize = 5;
const WS_IN_FLIGHT_CLOSE_RESOLVER: usize = 6;
const WS_PENDING_ABORT: usize = 7;
const WS_WRITE_REQUESTS: usize = 8;
const WS_BACKPRESSURE: usize = 9;
const WS_FIELDS: usize = 10;

const STATE_WRITABLE: i32 = 0;
const STATE_CLOSED: i32 = 1;
const STATE_ERRORING: i32 = 2;
const STATE_ERRORED: i32 = 3;

// --- Pending abort request internal slots ---
const PA_RESOLVER: usize = 0;
const PA_PROMISE: usize = 1;
const PA_REASON: usize = 2;
const PA_WAS_ALREADY_ERRORING: usize = 3;
const PA_FIELDS: usize = 4;

// --- WritableStreamDefaultWriter internal slots ---
const WRITER_STREAM: usize = 0;
const WRITER_CLOSED_RESOLVER: usize = 1;
const WRITER_CLOSED_PROMISE: usize = 2;
const WRITER_READY_RESOLVER: usize = 3;
const WRITER_READY_PROMISE: usize = 4;
const WRITER_FIELDS: usize = 5;

// --- WritableStreamDefaultController internal slots ---
const WCTRL_STREAM: usize = 0;
const WCTRL_SIGNAL: usize = 1;
const WCTRL_QUEUE: usize = 2;
const WCTRL_QUEUE_TOTAL_SIZE: usize = 3;
const WCTRL_STARTED: usize = 4;
const WCTRL_SIZE_ALGO: usize = 5;
const WCTRL_HWM: usize = 6;
const WCTRL_WRITE_ALGO: usize = 7;
const WCTRL_CLOSE_ALGO: usize = 8;
const WCTRL_ABORT_ALGO: usize = 9;
const WCTRL_CLOSE_SENTINEL: usize = 10;
const WCTRL_FIELDS: usize = 11;

// --- Tagged underlying sink algorithm records ---
const WALGO_KIND: usize = 0;
const WALGO_SLOT_1: usize = 1;
const WALGO_SLOT_2: usize = 2;
const WALGO_FIELDS: usize = 3;

const WALGO_JS_METHOD: i32 = 1;
const WALGO_TRANSFORM_WRITE: i32 = 2;
const WALGO_TRANSFORM_CLOSE: i32 = 3;
const WALGO_TRANSFORM_ABORT: i32 = 4;
const WALGO_TRANSFER_WRITE: i32 = 5;
const WALGO_TRANSFER_CLOSE: i32 = 6;
const WALGO_TRANSFER_ABORT: i32 = 7;

// ============================================================================
// Interface templates and prototype population
// ============================================================================

pub(crate) fn make_writable_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(scope, "WritableStream", 0, WS_FIELDS, construct_ws)
}

pub(crate) fn make_default_writer_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "WritableStreamDefaultWriter",
        1,
        WRITER_FIELDS,
        construct_default_writer,
    )
}

pub(crate) fn make_default_controller_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "WritableStreamDefaultController",
        0,
        WCTRL_FIELDS,
        construct_illegal_controller,
    )
}

pub(crate) fn populate_writable_stream_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "locked", ws_get_locked);
    let _ = define_method(scope, proto, "abort", 0, ws_abort);
    let _ = define_method(scope, proto, "close", 0, ws_close);
    let _ = define_method(scope, proto, "getWriter", 0, ws_get_writer);
}

pub(crate) fn populate_default_writer_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "closed", writer_get_closed);
    define_getter(scope, proto, "desiredSize", writer_get_desired_size);
    define_getter(scope, proto, "ready", writer_get_ready);
    let _ = define_method(scope, proto, "abort", 0, writer_abort);
    let _ = define_method(scope, proto, "close", 0, writer_close);
    let _ = define_method(scope, proto, "releaseLock", 0, writer_release_lock);
    let _ = define_method(scope, proto, "write", 0, writer_write);
}

pub(crate) fn populate_default_controller_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "signal", wctrl_get_signal);
    let _ = define_method(scope, proto, "error", 0, wctrl_error);
}

// ============================================================================
// Internal cross-module helpers for TransformStream
// ============================================================================

pub(crate) fn ws_controller<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_opt_obj(scope, stream, WS_CONTROLLER)
}

pub(crate) fn ws_stored_error_if_erroring<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    (get_i32(scope, stream, WS_STATE) == STATE_ERRORING)
        .then(|| get_field(scope, stream, WS_STORED_ERROR))
}

pub(crate) fn ws_is_writable(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_i32(scope, stream, WS_STATE) == STATE_WRITABLE
}

pub(crate) fn ws_is_closed(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_i32(scope, stream, WS_STATE) == STATE_CLOSED
}

pub(crate) fn writer_closed_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let val = get_opt_field(scope, writer, WRITER_CLOSED_PROMISE)?;
    v8::Local::<v8::Promise>::try_from(val).ok()
}

pub(crate) fn writer_ready_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let val = get_opt_field(scope, writer, WRITER_READY_PROMISE)?;
    v8::Local::<v8::Promise>::try_from(val).ok()
}

/// WHATWG Streams §5.4.4 `WritableStreamDefaultWriterCloseWithErrorPropagation`.
pub(crate) fn writer_close_with_error_propagation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let stream = get_opt_obj(scope, writer, WRITER_STREAM)?;
    let state = get_i32(scope, stream, WS_STATE);
    if close_queued_or_in_flight(scope, stream) || state == STATE_CLOSED {
        return promise_resolved_undefined(scope);
    }
    if state == STATE_ERRORED {
        let stored = get_field(scope, stream, WS_STORED_ERROR);
        return promise_rejected_with(scope, stored);
    }
    writable_stream_close(scope, stream)
}

pub(crate) fn ws_stored_error_if_errored<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    (get_i32(scope, stream, WS_STATE) == STATE_ERRORED)
        .then(|| get_field(scope, stream, WS_STORED_ERROR))
}

/// Allocates an uninitialized branded `WritableStream` wrapper in the current
/// realm without executing JavaScript (safe inside V8 `ValueDeserializer`
/// host-object callbacks once interfaces are prewarmed).
pub(super) fn alloc_writable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    new_branded_instance(
        scope,
        InterfaceId::WritableStream,
        Brand::WritableStream,
        WS_FIELDS,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared initializer parameterized by tagged sink algorithm ids"
)]
fn init_tagged_writable_stream(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    write_kind: i32,
    close_kind: i32,
    abort_kind: i32,
    state: v8::Local<'_, v8::Object>,
    start_promise: v8::Local<'_, v8::Promise>,
    hwm: f64,
    size_algo: Option<v8::Local<'_, v8::Function>>,
) -> Option<()> {
    initialize_writable_stream(scope, stream)?;
    let controller = new_branded_instance(
        scope,
        InterfaceId::WritableStreamDefaultController,
        Brand::WritableStreamDefaultController,
        WCTRL_FIELDS,
    )?;
    let write_algo = make_tagged_algo(scope, write_kind, state)?;
    let close_algo = make_tagged_algo(scope, close_kind, state)?;
    let abort_algo = make_tagged_algo(scope, abort_kind, state)?;
    init_default_controller_fields(
        scope, controller, stream, write_algo, close_algo, abort_algo, hwm, size_algo,
    )?;
    attach_controller_start(scope, controller, start_promise);
    Some(())
}

/// WHATWG Streams `CreateWritableStream` wired to a `TransformStream`'s shared
/// `startPromise` and sink write/close/abort callbacks.
pub(crate) fn create_transform_writable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform: v8::Local<'_, v8::Object>,
    start_promise: v8::Local<'_, v8::Promise>,
    hwm: f64,
    size_algo: Option<v8::Local<'_, v8::Function>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let stream = alloc_writable_stream(scope)?;
    init_tagged_writable_stream(
        scope,
        stream,
        WALGO_TRANSFORM_WRITE,
        WALGO_TRANSFORM_CLOSE,
        WALGO_TRANSFORM_ABORT,
        transform,
        start_promise,
        hwm,
        size_algo,
    )?;
    Some(stream)
}

/// Initializes a pre-allocated `WritableStream` as the `highWaterMark = 1`
/// endpoint of a transferred stream (WHATWG Streams §3.6.4).
pub(super) fn init_transfer_writable_stream(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    state: v8::Local<'_, v8::Object>,
) -> Option<()> {
    let start_promise = promise_resolved_undefined(scope)?;
    init_tagged_writable_stream(
        scope,
        stream,
        WALGO_TRANSFER_WRITE,
        WALGO_TRANSFER_CLOSE,
        WALGO_TRANSFER_ABORT,
        state,
        start_promise,
        1.0,
        None,
    )
}

// ============================================================================
// Algorithm record helpers
// ============================================================================

fn make_js_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this_obj: v8::Local<'_, v8::Object>,
    func: v8::Local<'_, v8::Function>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rec = new_record(scope, WALGO_FIELDS)?;
    set_i32(scope, rec, WALGO_KIND, WALGO_JS_METHOD);
    set_field(rec, WALGO_SLOT_1, this_obj.into());
    set_field(rec, WALGO_SLOT_2, func.into());
    Some(rec.into())
}

fn make_tagged_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: i32,
    state: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rec = new_record(scope, WALGO_FIELDS)?;
    set_i32(scope, rec, WALGO_KIND, kind);
    set_field(rec, WALGO_SLOT_1, state.into());
    Some(rec.into())
}

fn invoke_write_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'_, v8::Value>,
    chunk: v8::Local<'_, v8::Value>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, WALGO_KIND) {
        WALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, WALGO_SLOT_1);
            let func_val = get_field(scope, rec, WALGO_SLOT_2);
            let Ok(func) = v8::Local::<v8::Function>::try_from(func_val) else {
                return promise_resolved_undefined(scope);
            };
            v8::tc_scope!(let tc, scope);
            let chunk = v8::Local::new(tc, chunk);
            let ctrl: v8::Local<'_, v8::Value> = v8::Local::new(tc, controller).into();
            match func.call(tc, this_obj, &[chunk, ctrl]) {
                Some(ret) => promise_resolve(tc, ret),
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    promise_rejected_with(tc, exc)
                }
            }
        }
        WALGO_TRANSFORM_WRITE => {
            let transform = get_opt_obj(scope, rec, WALGO_SLOT_1)?;
            super::transform::transform_writable_write(scope, transform, chunk)
        }
        WALGO_TRANSFER_WRITE => {
            let state = get_opt_obj(scope, rec, WALGO_SLOT_1)?;
            super::transfer::transfer_writable_write(scope, state, chunk)
        }
        _ => promise_resolved_undefined(scope),
    }
}

fn invoke_close_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, WALGO_KIND) {
        WALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, WALGO_SLOT_1);
            let func_val = get_field(scope, rec, WALGO_SLOT_2);
            let Ok(func) = v8::Local::<v8::Function>::try_from(func_val) else {
                return promise_resolved_undefined(scope);
            };
            v8::tc_scope!(let tc, scope);
            match func.call(tc, this_obj, &[]) {
                Some(ret) => promise_resolve(tc, ret),
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    promise_rejected_with(tc, exc)
                }
            }
        }
        WALGO_TRANSFORM_CLOSE => {
            let transform = get_opt_obj(scope, rec, WALGO_SLOT_1)?;
            super::transform::transform_writable_close(scope, transform)
        }
        WALGO_TRANSFER_CLOSE => {
            let state = get_opt_obj(scope, rec, WALGO_SLOT_1)?;
            super::transfer::transfer_writable_close(scope, state)
        }
        _ => promise_resolved_undefined(scope),
    }
}

fn invoke_abort_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'_, v8::Value>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, WALGO_KIND) {
        WALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, WALGO_SLOT_1);
            let func_val = get_field(scope, rec, WALGO_SLOT_2);
            let Ok(func) = v8::Local::<v8::Function>::try_from(func_val) else {
                return promise_resolved_undefined(scope);
            };
            v8::tc_scope!(let tc, scope);
            let reason = v8::Local::new(tc, reason);
            match func.call(tc, this_obj, &[reason]) {
                Some(ret) => promise_resolve(tc, ret),
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    promise_rejected_with(tc, exc)
                }
            }
        }
        WALGO_TRANSFORM_ABORT => {
            let transform = get_opt_obj(scope, rec, WALGO_SLOT_1)?;
            super::transform::transform_writable_abort(scope, transform, reason)
        }
        WALGO_TRANSFER_ABORT => {
            let state = get_opt_obj(scope, rec, WALGO_SLOT_1)?;
            super::transfer::transfer_writable_abort(scope, state, reason)
        }
        _ => promise_resolved_undefined(scope),
    }
}

// ============================================================================
// WritableStream abstract operations (§5.3)
// ============================================================================

fn initialize_writable_stream(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<()> {
    let undef = v8::undefined(scope);
    for idx in 0..WS_FIELDS {
        stream.set_internal_field(idx, undef.into());
    }
    set_brand(scope, stream, Brand::WritableStream);
    set_i32(scope, stream, WS_STATE, STATE_WRITABLE);
    let queue = new_fifo(scope)?;
    set_field(stream, WS_WRITE_REQUESTS, queue.into());
    set_bool(scope, stream, WS_BACKPRESSURE, false);
    Some(())
}

pub(crate) fn is_writable_stream_locked(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_opt_obj(scope, stream, WS_WRITER).is_some()
}

pub(crate) fn close_queued_or_in_flight(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_opt_obj(scope, stream, WS_CLOSE_REQUEST_RESOLVER).is_some()
        || get_opt_obj(scope, stream, WS_IN_FLIGHT_CLOSE_RESOLVER).is_some()
}

fn has_operation_marked_in_flight(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    get_opt_obj(scope, stream, WS_IN_FLIGHT_WRITE_RESOLVER).is_some()
        || get_opt_obj(scope, stream, WS_IN_FLIGHT_CLOSE_RESOLVER).is_some()
}

fn mark_close_request_in_flight(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    let req = get_field(scope, stream, WS_CLOSE_REQUEST_RESOLVER);
    set_field(stream, WS_IN_FLIGHT_CLOSE_RESOLVER, req);
    clear_field(scope, stream, WS_CLOSE_REQUEST_RESOLVER);
}

fn mark_first_write_request_in_flight(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    if let Some(q) = get_opt_obj(scope, stream, WS_WRITE_REQUESTS)
        && let Some(req) = fifo_pop(scope, q)
    {
        set_field(stream, WS_IN_FLIGHT_WRITE_RESOLVER, req);
    }
}

pub(crate) fn writable_stream_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let state = get_i32(scope, stream, WS_STATE);
    if state == STATE_CLOSED || state == STATE_ERRORED {
        return promise_resolved_undefined(scope);
    }
    // WHATWG Streams §5.3.4 step 3: signal abort before creating the pending
    // abort request so reentrant `abort()` / `close()` inside an `"abort"`
    // listener takes effect and is observed on re-reading `state` below.
    if let Some(controller) = get_opt_obj(scope, stream, WS_CONTROLLER)
        && let Some(signal) = get_opt_obj(scope, controller, WCTRL_SIGNAL)
    {
        abort_signal_with_reason(scope, signal, reason);
    }
    let state = get_i32(scope, stream, WS_STATE);
    if state == STATE_CLOSED || state == STATE_ERRORED {
        return promise_resolved_undefined(scope);
    }
    if let Some(pending) = get_opt_obj(scope, stream, WS_PENDING_ABORT)
        && let Some(val) = get_opt_field(scope, pending, PA_PROMISE)
        && let Ok(promise) = v8::Local::<v8::Promise>::try_from(val)
    {
        return Some(promise);
    }
    let (was_already_erroring, abort_reason) = if state == STATE_ERRORING {
        (true, v8::undefined(scope).into())
    } else {
        (false, v8::Local::new(scope, reason))
    };
    let (resolver, promise) = new_promise_pair(scope)?;
    let pending = new_record(scope, PA_FIELDS)?;
    set_field(pending, PA_RESOLVER, resolver.into());
    set_field(pending, PA_PROMISE, promise.into());
    set_field(pending, PA_REASON, abort_reason);
    set_bool(
        scope,
        pending,
        PA_WAS_ALREADY_ERRORING,
        was_already_erroring,
    );
    set_field(stream, WS_PENDING_ABORT, pending.into());
    if !was_already_erroring {
        start_erroring(scope, stream, abort_reason);
    }
    Some(promise)
}

fn writable_stream_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let state = get_i32(scope, stream, WS_STATE);
    if state == STATE_CLOSED || state == STATE_ERRORED {
        let err = type_error(
            scope,
            "Cannot close a writable stream that has already been closed or is errored.",
        );
        return promise_rejected_with(scope, err);
    }
    let (resolver, promise) = new_promise_pair(scope)?;
    set_field(stream, WS_CLOSE_REQUEST_RESOLVER, resolver.into());
    if let Some(writer) = get_opt_obj(scope, stream, WS_WRITER)
        && get_bool(scope, stream, WS_BACKPRESSURE)
        && state == STATE_WRITABLE
    {
        writer_resolve_ready(scope, writer);
    }
    if let Some(controller) = get_opt_obj(scope, stream, WS_CONTROLLER) {
        wctrl_close(scope, controller);
    }
    Some(promise)
}

fn deal_with_rejection(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    if get_i32(scope, stream, WS_STATE) == STATE_WRITABLE {
        start_erroring(scope, stream, error);
        return;
    }
    finish_erroring(scope, stream);
}

fn start_erroring(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) {
    let Some(controller) = get_opt_obj(scope, stream, WS_CONTROLLER) else {
        return;
    };
    set_i32(scope, stream, WS_STATE, STATE_ERRORING);
    set_field(stream, WS_STORED_ERROR, reason);
    if let Some(writer) = get_opt_obj(scope, stream, WS_WRITER) {
        writer_ensure_ready_rejected(scope, writer, reason);
    }
    if !has_operation_marked_in_flight(scope, stream) && get_bool(scope, controller, WCTRL_STARTED)
    {
        finish_erroring(scope, stream);
    }
}

fn finish_erroring(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) {
    let Some(controller) = get_opt_obj(scope, stream, WS_CONTROLLER) else {
        return;
    };
    set_i32(scope, stream, WS_STATE, STATE_ERRORED);
    reset_queue(scope, controller, WCTRL_QUEUE, WCTRL_QUEUE_TOTAL_SIZE);
    let stored_error = get_field(scope, stream, WS_STORED_ERROR);
    if let Some(q) = get_opt_obj(scope, stream, WS_WRITE_REQUESTS) {
        while let Some(req_val) = fifo_pop(scope, q) {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(req_val) {
                reject_record(scope, resolver, stored_error);
            }
        }
    }
    let Some(abort_req) = get_opt_obj(scope, stream, WS_PENDING_ABORT) else {
        reject_close_and_closed_if_needed(scope, stream);
        return;
    };
    clear_field(scope, stream, WS_PENDING_ABORT);
    if get_bool(scope, abort_req, PA_WAS_ALREADY_ERRORING) {
        reject_stored(scope, abort_req, PA_RESOLVER, stored_error);
        reject_close_and_closed_if_needed(scope, stream);
        return;
    }
    let abort_reason = get_field(scope, abort_req, PA_REASON);
    let abort_algo = get_field(scope, controller, WCTRL_ABORT_ALGO);
    clear_algorithms(scope, controller);
    let Some(promise) = invoke_abort_algo(scope, abort_algo, abort_reason) else {
        return;
    };
    let Some(payload) = new_record(scope, 2) else {
        return;
    };
    set_field(payload, 0, stream.into());
    set_field(payload, 1, abort_req.into());
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, payload.into(), abort_finish_fulfilled_cb),
        make_closure(scope, payload.into(), abort_finish_rejected_cb),
    ) {
        upon_promise(scope, promise, on_ok, on_err);
    }
}

fn abort_finish_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data())
        && let (Some(stream), Some(abort_req)) = (
            get_opt_obj(scope, payload, 0),
            get_opt_obj(scope, payload, 1),
        )
    {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, abort_req, PA_RESOLVER, undef);
        reject_close_and_closed_if_needed(scope, stream);
    }
}

fn abort_finish_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data())
        && let (Some(stream), Some(abort_req)) = (
            get_opt_obj(scope, payload, 0),
            get_opt_obj(scope, payload, 1),
        )
    {
        reject_stored(scope, abort_req, PA_RESOLVER, args.get(0));
        reject_close_and_closed_if_needed(scope, stream);
    }
}

fn finish_in_flight_close(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) {
    let undef = v8::undefined(scope).into();
    resolve_stored(scope, stream, WS_IN_FLIGHT_CLOSE_RESOLVER, undef);
    clear_field(scope, stream, WS_IN_FLIGHT_CLOSE_RESOLVER);
    if get_i32(scope, stream, WS_STATE) == STATE_ERRORING {
        clear_field(scope, stream, WS_STORED_ERROR);
        if let Some(abort_req) = get_opt_obj(scope, stream, WS_PENDING_ABORT) {
            resolve_stored(scope, abort_req, PA_RESOLVER, undef);
            clear_field(scope, stream, WS_PENDING_ABORT);
        }
    }
    set_i32(scope, stream, WS_STATE, STATE_CLOSED);
    if let Some(writer) = get_opt_obj(scope, stream, WS_WRITER) {
        writer_resolve_closed(scope, writer);
    }
}

fn finish_in_flight_close_with_error(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    reject_stored(scope, stream, WS_IN_FLIGHT_CLOSE_RESOLVER, error);
    clear_field(scope, stream, WS_IN_FLIGHT_CLOSE_RESOLVER);
    if let Some(abort_req) = get_opt_obj(scope, stream, WS_PENDING_ABORT) {
        reject_stored(scope, abort_req, PA_RESOLVER, error);
        clear_field(scope, stream, WS_PENDING_ABORT);
    }
    deal_with_rejection(scope, stream, error);
}

fn finish_in_flight_write(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) {
    let undef = v8::undefined(scope).into();
    resolve_stored(scope, stream, WS_IN_FLIGHT_WRITE_RESOLVER, undef);
    clear_field(scope, stream, WS_IN_FLIGHT_WRITE_RESOLVER);
}

fn finish_in_flight_write_with_error(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    reject_stored(scope, stream, WS_IN_FLIGHT_WRITE_RESOLVER, error);
    clear_field(scope, stream, WS_IN_FLIGHT_WRITE_RESOLVER);
    deal_with_rejection(scope, stream, error);
}

fn reject_close_and_closed_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) {
    let stored_error = get_field(scope, stream, WS_STORED_ERROR);
    if get_opt_obj(scope, stream, WS_CLOSE_REQUEST_RESOLVER).is_some() {
        reject_stored(scope, stream, WS_CLOSE_REQUEST_RESOLVER, stored_error);
        clear_field(scope, stream, WS_CLOSE_REQUEST_RESOLVER);
    }
    if let Some(writer) = get_opt_obj(scope, stream, WS_WRITER) {
        writer_reject_closed(scope, writer, stored_error);
        mark_stored_handled(scope, writer, WRITER_CLOSED_PROMISE);
    }
}

fn update_backpressure(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    backpressure: bool,
) {
    if let Some(writer) = get_opt_obj(scope, stream, WS_WRITER)
        && backpressure != get_bool(scope, stream, WS_BACKPRESSURE)
    {
        if backpressure {
            if let Some((resolver, promise)) = new_promise_pair(scope) {
                set_field(writer, WRITER_READY_RESOLVER, resolver.into());
                set_field(writer, WRITER_READY_PROMISE, promise.into());
            }
        } else {
            writer_resolve_ready(scope, writer);
        }
    }
    set_bool(scope, stream, WS_BACKPRESSURE, backpressure);
}

// ============================================================================
// WritableStreamDefaultWriter abstract operations (§5.4)
// ============================================================================

fn writer_resolve_ready(scope: &mut v8::PinScope<'_, '_>, writer: v8::Local<'_, v8::Object>) {
    let undef = v8::undefined(scope).into();
    resolve_stored(scope, writer, WRITER_READY_RESOLVER, undef);
    clear_field(scope, writer, WRITER_READY_RESOLVER);
}

fn writer_resolve_closed(scope: &mut v8::PinScope<'_, '_>, writer: v8::Local<'_, v8::Object>) {
    let undef = v8::undefined(scope).into();
    resolve_stored(scope, writer, WRITER_CLOSED_RESOLVER, undef);
    clear_field(scope, writer, WRITER_CLOSED_RESOLVER);
}

fn writer_reject_closed(
    scope: &mut v8::PinScope<'_, '_>,
    writer: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) {
    reject_stored(scope, writer, WRITER_CLOSED_RESOLVER, reason);
    clear_field(scope, writer, WRITER_CLOSED_RESOLVER);
}

fn writer_ensure_ready_rejected(
    scope: &mut v8::PinScope<'_, '_>,
    writer: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    if get_opt_obj(scope, writer, WRITER_READY_RESOLVER).is_some() {
        reject_stored(scope, writer, WRITER_READY_RESOLVER, error);
        clear_field(scope, writer, WRITER_READY_RESOLVER);
    } else if let Some(rejected) = promise_rejected_with(scope, error) {
        set_field(writer, WRITER_READY_PROMISE, rejected.into());
    }
    mark_stored_handled(scope, writer, WRITER_READY_PROMISE);
}

fn writer_ensure_closed_rejected(
    scope: &mut v8::PinScope<'_, '_>,
    writer: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    if get_opt_obj(scope, writer, WRITER_CLOSED_RESOLVER).is_some() {
        reject_stored(scope, writer, WRITER_CLOSED_RESOLVER, error);
        clear_field(scope, writer, WRITER_CLOSED_RESOLVER);
    } else if let Some(rejected) = promise_rejected_with(scope, error) {
        set_field(writer, WRITER_CLOSED_PROMISE, rejected.into());
    }
    mark_stored_handled(scope, writer, WRITER_CLOSED_PROMISE);
}

fn set_up_default_writer(
    scope: &mut v8::PinScope<'_, '_>,
    writer: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<()> {
    if is_writable_stream_locked(scope, stream) {
        throw_type_error(
            scope,
            "Cannot create writer for a writable stream that is locked to another writer.",
        );
        return None;
    }
    set_brand(scope, writer, Brand::WritableStreamDefaultWriter);
    set_field(writer, WRITER_STREAM, stream.into());
    set_field(stream, WS_WRITER, writer.into());
    match get_i32(scope, stream, WS_STATE) {
        STATE_WRITABLE => {
            if !close_queued_or_in_flight(scope, stream) && get_bool(scope, stream, WS_BACKPRESSURE)
            {
                let (r_res, r_prom) = new_promise_pair(scope)?;
                set_field(writer, WRITER_READY_RESOLVER, r_res.into());
                set_field(writer, WRITER_READY_PROMISE, r_prom.into());
            } else {
                let r_prom = promise_resolved_undefined(scope)?;
                clear_field(scope, writer, WRITER_READY_RESOLVER);
                set_field(writer, WRITER_READY_PROMISE, r_prom.into());
            }
            let (c_res, c_prom) = new_promise_pair(scope)?;
            set_field(writer, WRITER_CLOSED_RESOLVER, c_res.into());
            set_field(writer, WRITER_CLOSED_PROMISE, c_prom.into());
        }
        STATE_ERRORING => {
            let stored = get_field(scope, stream, WS_STORED_ERROR);
            let r_prom = promise_rejected_handled(scope, stored)?;
            clear_field(scope, writer, WRITER_READY_RESOLVER);
            set_field(writer, WRITER_READY_PROMISE, r_prom.into());
            let (c_res, c_prom) = new_promise_pair(scope)?;
            set_field(writer, WRITER_CLOSED_RESOLVER, c_res.into());
            set_field(writer, WRITER_CLOSED_PROMISE, c_prom.into());
        }
        STATE_CLOSED => {
            let r_prom = promise_resolved_undefined(scope)?;
            clear_field(scope, writer, WRITER_READY_RESOLVER);
            set_field(writer, WRITER_READY_PROMISE, r_prom.into());
            let c_prom = promise_resolved_undefined(scope)?;
            clear_field(scope, writer, WRITER_CLOSED_RESOLVER);
            set_field(writer, WRITER_CLOSED_PROMISE, c_prom.into());
        }
        _ => {
            let stored = get_field(scope, stream, WS_STORED_ERROR);
            let r_prom = promise_rejected_handled(scope, stored)?;
            clear_field(scope, writer, WRITER_READY_RESOLVER);
            set_field(writer, WRITER_READY_PROMISE, r_prom.into());
            let c_prom = promise_rejected_handled(scope, stored)?;
            clear_field(scope, writer, WRITER_CLOSED_RESOLVER);
            set_field(writer, WRITER_CLOSED_PROMISE, c_prom.into());
        }
    }
    Some(())
}

pub(crate) fn acquire_default_writer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let writer = new_branded_instance(
        scope,
        InterfaceId::WritableStreamDefaultWriter,
        Brand::WritableStreamDefaultWriter,
        WRITER_FIELDS,
    )?;
    set_up_default_writer(scope, writer, stream)?;
    Some(writer)
}

pub(crate) fn writer_release(scope: &mut v8::PinScope<'_, '_>, writer: v8::Local<'_, v8::Object>) {
    let Some(stream) = get_opt_obj(scope, writer, WRITER_STREAM) else {
        return;
    };
    let released_error = type_error(
        scope,
        "Writer was released and can no longer be used to monitor the stream's closedness.",
    );
    writer_ensure_ready_rejected(scope, writer, released_error);
    writer_ensure_closed_rejected(scope, writer, released_error);
    clear_field(scope, stream, WS_WRITER);
    clear_field(scope, writer, WRITER_STREAM);
}

pub(crate) fn writer_write_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let stream = get_opt_obj(scope, writer, WRITER_STREAM)?;
    let controller = get_opt_obj(scope, stream, WS_CONTROLLER)?;
    let chunk_size = wctrl_get_chunk_size(scope, controller, chunk);
    if get_opt_obj(scope, writer, WRITER_STREAM).is_none_or(|cur| !cur.same_value(stream.into())) {
        let err = type_error(scope, "Cannot write to a stream using a released writer.");
        return promise_rejected_with(scope, err);
    }
    let state = get_i32(scope, stream, WS_STATE);
    if state == STATE_ERRORED || state == STATE_ERRORING {
        let stored = get_field(scope, stream, WS_STORED_ERROR);
        return promise_rejected_with(scope, stored);
    }
    if close_queued_or_in_flight(scope, stream) || state == STATE_CLOSED {
        let err = type_error(
            scope,
            "Cannot write to a closing or closed writable stream.",
        );
        return promise_rejected_with(scope, err);
    }
    let (resolver, promise) = new_promise_pair(scope)?;
    if let Some(q) = get_opt_obj(scope, stream, WS_WRITE_REQUESTS) {
        fifo_push(scope, q, resolver.into());
    }
    wctrl_write(scope, controller, chunk, chunk_size);
    Some(promise)
}

// ============================================================================
// WritableStreamDefaultController abstract operations (§5.5)
// ============================================================================

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors WHATWG Streams SetUpWritableStreamDefaultController parameters directly"
)]
fn init_default_controller_fields(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
    write_algo: v8::Local<'_, v8::Value>,
    close_algo: v8::Local<'_, v8::Value>,
    abort_algo: v8::Local<'_, v8::Value>,
    hwm: f64,
    size_algo: Option<v8::Local<'_, v8::Function>>,
) -> Option<()> {
    let signal = create_abort_signal(scope)?;
    let queue = new_fifo(scope)?;
    let sentinel = new_record(scope, 0)?;
    set_field(controller, WCTRL_STREAM, stream.into());
    set_field(controller, WCTRL_SIGNAL, signal.into());
    set_field(controller, WCTRL_QUEUE, queue.into());
    set_f64(scope, controller, WCTRL_QUEUE_TOTAL_SIZE, 0.0);
    set_bool(scope, controller, WCTRL_STARTED, false);
    if let Some(size_fn) = size_algo {
        set_field(controller, WCTRL_SIZE_ALGO, size_fn.into());
    } else {
        clear_field(scope, controller, WCTRL_SIZE_ALGO);
    }
    set_f64(scope, controller, WCTRL_HWM, hwm);
    set_field(controller, WCTRL_WRITE_ALGO, write_algo);
    set_field(controller, WCTRL_CLOSE_ALGO, close_algo);
    set_field(controller, WCTRL_ABORT_ALGO, abort_algo);
    set_field(controller, WCTRL_CLOSE_SENTINEL, sentinel.into());
    set_field(stream, WS_CONTROLLER, controller.into());
    let backpressure = wctrl_get_backpressure(scope, controller);
    update_backpressure(scope, stream, backpressure);
    Some(())
}

fn attach_controller_start(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    start_promise: v8::Local<'_, v8::Promise>,
) {
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, controller.into(), ws_start_fulfilled_cb),
        make_closure(scope, controller.into(), ws_start_rejected_cb),
    ) {
        upon_promise(scope, start_promise, on_ok, on_err);
    }
}

fn ws_start_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    set_bool(scope, controller, WCTRL_STARTED, true);
    wctrl_advance_queue_if_needed(scope, controller);
}

fn ws_start_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    set_bool(scope, controller, WCTRL_STARTED, true);
    if let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) {
        deal_with_rejection(scope, stream, args.get(0));
    }
}

fn clear_algorithms(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    clear_field(scope, controller, WCTRL_WRITE_ALGO);
    clear_field(scope, controller, WCTRL_CLOSE_ALGO);
    clear_field(scope, controller, WCTRL_ABORT_ALGO);
    clear_field(scope, controller, WCTRL_SIZE_ALGO);
}

fn wctrl_get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> f64 {
    get_f64(scope, controller, WCTRL_HWM) - get_f64(scope, controller, WCTRL_QUEUE_TOTAL_SIZE)
}

fn wctrl_get_backpressure(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> bool {
    wctrl_get_desired_size(scope, controller) <= 0.0
}

fn wctrl_get_chunk_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let Some(size_val) = get_opt_field(scope, controller, WCTRL_SIZE_ALGO) else {
        return v8::Integer::new(scope, 1).into();
    };
    let Ok(size_fn) = v8::Local::<v8::Function>::try_from(size_val) else {
        return v8::Integer::new(scope, 1).into();
    };
    v8::tc_scope!(let tc, scope);
    let undef = v8::undefined(tc).into();
    let chunk = v8::Local::new(tc, chunk);
    match size_fn.call(tc, undef, &[chunk]) {
        Some(res) => res,
        None => {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            wctrl_error_if_needed(tc, controller, exc);
            v8::Integer::new(tc, 1).into()
        }
    }
}

fn wctrl_close(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    let sentinel = get_field(scope, controller, WCTRL_CLOSE_SENTINEL);
    let zero = v8::Integer::new(scope, 0).into();
    let _ = enqueue_value_with_size(
        scope,
        controller,
        WCTRL_QUEUE,
        WCTRL_QUEUE_TOTAL_SIZE,
        sentinel,
        zero,
    );
    wctrl_advance_queue_if_needed(scope, controller);
}

fn wctrl_write(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
    chunk_size: v8::Local<'_, v8::Value>,
) {
    {
        v8::tc_scope!(let tc, scope);
        if enqueue_value_with_size(
            tc,
            controller,
            WCTRL_QUEUE,
            WCTRL_QUEUE_TOTAL_SIZE,
            chunk,
            chunk_size,
        )
        .is_none()
        {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            wctrl_error_if_needed(tc, controller, exc);
            return;
        }
    }
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    if !close_queued_or_in_flight(scope, stream)
        && get_i32(scope, stream, WS_STATE) == STATE_WRITABLE
    {
        let backpressure = wctrl_get_backpressure(scope, controller);
        update_backpressure(scope, stream, backpressure);
    }
    wctrl_advance_queue_if_needed(scope, controller);
}

fn wctrl_advance_queue_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) {
    if !get_bool(scope, controller, WCTRL_STARTED) {
        return;
    }
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    if get_opt_obj(scope, stream, WS_IN_FLIGHT_WRITE_RESOLVER).is_some() {
        return;
    }
    if get_i32(scope, stream, WS_STATE) == STATE_ERRORING {
        finish_erroring(scope, stream);
        return;
    }
    if get_opt_obj(scope, controller, WCTRL_QUEUE).is_none_or(|q| fifo_is_empty(scope, q)) {
        return;
    }
    let Some(value) = peek_queue_value(scope, controller, WCTRL_QUEUE) else {
        return;
    };
    let sentinel = get_field(scope, controller, WCTRL_CLOSE_SENTINEL);
    if value.same_value(sentinel) {
        wctrl_process_close(scope, controller);
    } else {
        wctrl_process_write(scope, controller, value);
    }
}

fn wctrl_process_close(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    mark_close_request_in_flight(scope, stream);
    let _ = dequeue_value(scope, controller, WCTRL_QUEUE, WCTRL_QUEUE_TOTAL_SIZE);
    let close_algo = get_field(scope, controller, WCTRL_CLOSE_ALGO);
    clear_algorithms(scope, controller);
    let Some(promise) = invoke_close_algo(scope, close_algo) else {
        return;
    };
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, stream.into(), process_close_fulfilled_cb),
        make_closure(scope, stream.into(), process_close_rejected_cb),
    ) {
        upon_promise(scope, promise, on_ok, on_err);
    }
}

fn process_close_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) {
        finish_in_flight_close(scope, stream);
    }
}

fn process_close_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) {
        finish_in_flight_close_with_error(scope, stream, args.get(0));
    }
}

fn wctrl_process_write(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    mark_first_write_request_in_flight(scope, stream);
    let write_algo = get_field(scope, controller, WCTRL_WRITE_ALGO);
    let Some(promise) = invoke_write_algo(scope, write_algo, chunk, controller) else {
        return;
    };
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, controller.into(), process_write_fulfilled_cb),
        make_closure(scope, controller.into(), process_write_rejected_cb),
    ) {
        upon_promise(scope, promise, on_ok, on_err);
    }
}

fn process_write_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    finish_in_flight_write(scope, stream);
    let state = get_i32(scope, stream, WS_STATE);
    let _ = dequeue_value(scope, controller, WCTRL_QUEUE, WCTRL_QUEUE_TOTAL_SIZE);
    if !close_queued_or_in_flight(scope, stream) && state == STATE_WRITABLE {
        let backpressure = wctrl_get_backpressure(scope, controller);
        update_backpressure(scope, stream, backpressure);
    }
    wctrl_advance_queue_if_needed(scope, controller);
}

fn process_write_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    if get_i32(scope, stream, WS_STATE) == STATE_WRITABLE {
        clear_algorithms(scope, controller);
    }
    finish_in_flight_write_with_error(scope, stream, args.get(0));
}

pub(crate) fn wctrl_error_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    if let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM)
        && get_i32(scope, stream, WS_STATE) == STATE_WRITABLE
    {
        wctrl_error_impl(scope, controller, error);
    }
}

fn wctrl_error_impl(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let Some(stream) = get_opt_obj(scope, controller, WCTRL_STREAM) else {
        return;
    };
    clear_algorithms(scope, controller);
    start_erroring(scope, stream, error);
}

// ============================================================================
// JS constructors, getters, and methods
// ============================================================================

fn construct_ws(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'WritableStream': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let raw_sink = args.get(0);
    let sink_supplied = !raw_sink.is_undefined();
    let underlying_sink = if sink_supplied {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(raw_sink) else {
            throw_type_error(
                scope,
                "Failed to construct 'WritableStream': parameter 1 is not of type 'object'.",
            );
            return;
        };
        obj
    } else {
        v8::Object::new(scope)
    };
    // Per WebIDL, `strategy` is converted before `underlyingSink` is converted
    // to `UnderlyingSink` inside the constructor body.
    let Some(strategy) = convert_queuing_strategy(scope, args.get(1)) else {
        return;
    };
    // Read `UnderlyingSink` dictionary members in lexicographical order:
    // `abort`, `close`, `start`, `type`, `write`.
    let (abort_fn, close_fn, start_fn, write_fn) = if sink_supplied {
        let Some(abort_fn) =
            get_optional_callback(scope, underlying_sink, "UnderlyingSink", "abort")
        else {
            return;
        };
        let Some(close_fn) =
            get_optional_callback(scope, underlying_sink, "UnderlyingSink", "close")
        else {
            return;
        };
        let Some(start_fn) =
            get_optional_callback(scope, underlying_sink, "UnderlyingSink", "start")
        else {
            return;
        };
        let type_key = v8_str(scope, "type");
        let Some(type_val) = underlying_sink.get(scope, type_key.into()) else {
            return;
        };
        let Some(write_fn) =
            get_optional_callback(scope, underlying_sink, "UnderlyingSink", "write")
        else {
            return;
        };
        if !type_val.is_undefined() {
            throw_range_error(
                scope,
                "Failed to construct 'WritableStream': Invalid type is specified.",
            );
            return;
        }
        (abort_fn, close_fn, start_fn, write_fn)
    } else {
        (None, None, None, None)
    };
    let Some(hwm) = extract_high_water_mark(scope, &strategy, 1.0) else {
        return;
    };
    let undef: v8::Local<'_, v8::Value> = v8::undefined(scope).into();
    let write_algo = match write_fn {
        Some(f) => match make_js_algo(scope, underlying_sink, f) {
            Some(a) => a,
            None => return,
        },
        None => undef,
    };
    let close_algo = match close_fn {
        Some(f) => match make_js_algo(scope, underlying_sink, f) {
            Some(a) => a,
            None => return,
        },
        None => undef,
    };
    let abort_algo = match abort_fn {
        Some(f) => match make_js_algo(scope, underlying_sink, f) {
            Some(a) => a,
            None => return,
        },
        None => undef,
    };
    let stream = args.this();
    if initialize_writable_stream(scope, stream).is_none() {
        return;
    }
    let Some(controller) = new_branded_instance(
        scope,
        InterfaceId::WritableStreamDefaultController,
        Brand::WritableStreamDefaultController,
        WCTRL_FIELDS,
    ) else {
        return;
    };
    if init_default_controller_fields(
        scope,
        controller,
        stream,
        write_algo,
        close_algo,
        abort_algo,
        hwm,
        strategy.size,
    )
    .is_none()
    {
        return;
    }
    let start_result: v8::Local<'_, v8::Value> = if let Some(func) = start_fn {
        let Some(ret) = func.call(scope, underlying_sink.into(), &[controller.into()]) else {
            return;
        };
        ret
    } else {
        v8::undefined(scope).into()
    };
    let Some(start_promise) = promise_resolve(scope, start_result) else {
        return;
    };
    attach_controller_start(scope, controller, start_promise);
}

fn ws_get_locked(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::WritableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set_bool(is_writable_stream_locked(scope, stream));
}

fn ws_abort(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(scope, args.this().into(), Brand::WritableStream) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let stream = args.this();
    if is_writable_stream_locked(scope, stream) {
        let err = type_error(scope, "Cannot abort a stream that already has a writer.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = writable_stream_abort(scope, stream, args.get(0)) {
        rv.set(p.into());
    }
}

fn ws_close(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(scope, args.this().into(), Brand::WritableStream) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let stream = args.this();
    if is_writable_stream_locked(scope, stream) {
        let err = type_error(scope, "Cannot close a stream that already has a writer.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if close_queued_or_in_flight(scope, stream) {
        let err = type_error(
            scope,
            "Cannot close a writable stream that has already been requested to be closed.",
        );
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = writable_stream_close(scope, stream) {
        rv.set(p.into());
    }
}

fn ws_get_writer(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::WritableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    if let Some(writer) = acquire_default_writer(scope, stream) {
        rv.set(writer.into());
    }
}

fn construct_default_writer(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'WritableStreamDefaultWriter': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'WritableStreamDefaultWriter': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(stream) = require_brand(
        scope,
        args.get(0),
        Brand::WritableStream,
        "Failed to construct 'WritableStreamDefaultWriter': parameter 1 is not of type 'WritableStream'.",
    ) else {
        return;
    };
    let _ = set_up_default_writer(scope, args.this(), stream);
}

fn writer_get_closed(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    rv.set(get_field(scope, args.this(), WRITER_CLOSED_PROMISE));
}

fn writer_get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(writer) = require_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
        "Illegal invocation",
    ) else {
        return;
    };
    let Some(stream) = get_opt_obj(scope, writer, WRITER_STREAM) else {
        throw_type_error(
            scope,
            "Cannot get desiredSize of a writer that is not locked to a stream.",
        );
        return;
    };
    match get_i32(scope, stream, WS_STATE) {
        STATE_ERRORED | STATE_ERRORING => rv.set_null(),
        STATE_CLOSED => rv.set_double(0.0),
        _ => {
            if let Some(controller) = get_opt_obj(scope, stream, WS_CONTROLLER) {
                rv.set_double(wctrl_get_desired_size(scope, controller));
            }
        }
    }
}

fn writer_get_ready(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    rv.set(get_field(scope, args.this(), WRITER_READY_PROMISE));
}

fn writer_abort(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let Some(stream) = get_opt_obj(scope, args.this(), WRITER_STREAM) else {
        let err = type_error(scope, "Cannot abort a stream using a released writer.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    };
    if let Some(p) = writable_stream_abort(scope, stream, args.get(0)) {
        rv.set(p.into());
    }
}

fn writer_close(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let Some(stream) = get_opt_obj(scope, args.this(), WRITER_STREAM) else {
        let err = type_error(scope, "Cannot close a stream using a released writer.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    };
    if close_queued_or_in_flight(scope, stream) {
        let err = type_error(
            scope,
            "Cannot close a writable stream that has already been requested to be closed.",
        );
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = writable_stream_close(scope, stream) {
        rv.set(p.into());
    }
}

fn writer_release_lock(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(writer) = require_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
        "Illegal invocation",
    ) else {
        return;
    };
    writer_release(scope, writer);
}

fn writer_write(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultWriter,
    ) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let writer = args.this();
    if get_opt_obj(scope, writer, WRITER_STREAM).is_none() {
        let err = type_error(scope, "Cannot write to a stream using a released writer.");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = writer_write_impl(scope, writer, args.get(0)) {
        rv.set(p.into());
    }
}

fn construct_illegal_controller(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn wctrl_get_signal(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set(get_field(scope, controller, WCTRL_SIGNAL));
}

fn wctrl_error(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::WritableStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    wctrl_error_if_needed(scope, controller, args.get(0));
}
