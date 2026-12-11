//! `ReadableStream.prototype.pipeTo()` and `pipeThrough()` (WHATWG Streams
//! Standard §4.2.4 & §4.3.7, corresponding to Chromium's
//! `readable_stream.cc` `PipeToEngine`).
//!
//! All internal Promise chaining uses native `PerformPromiseThen`
//! (`upon_promise` / `upon_rejection`) with callbacks that always return
//! `undefined` so user overrides on `Promise.prototype.then`,
//! `Object.prototype.then`, or `Promise.all` are never invoked.

use super::common::{
    Brand, abort_signal_reason_if_aborted, add_abort_callback, clear_field, get_bool, get_field,
    get_i32, get_opt_obj, has_brand, is_abort_signal_obj, make_closure, new_promise_pair,
    new_record, promise_rejected_with, promise_resolved_undefined, reject_stored,
    remove_abort_callback, require_brand, resolve_stored, set_bool, set_field, set_i32,
    throw_type_error, type_error, upon_promise, upon_rejection,
};
use super::readable::{
    READ_REQ_PIPE, acquire_default_reader, default_reader_read, is_readable_stream_locked,
    make_read_request, readable_stream_cancel, reader_closed_promise, reader_generic_release,
    rs_is_closed, rs_is_readable, rs_set_disturbed, rs_stored_error_if_errored,
};
use super::writable::{
    acquire_default_writer, close_queued_or_in_flight, is_writable_stream_locked,
    writable_stream_abort, writer_close_with_error_propagation, writer_closed_promise,
    writer_ready_promise, writer_release, writer_write_impl, ws_is_closed, ws_is_writable,
    ws_stored_error_if_errored,
};
use crate::templates::string as v8_str;

// --- PipeTo state record internal slots ---
const PIPE_SOURCE: usize = 0;
const PIPE_DEST: usize = 1;
const PIPE_READER: usize = 2;
const PIPE_WRITER: usize = 3;
const PIPE_PREVENT_CLOSE: usize = 4;
const PIPE_PREVENT_ABORT: usize = 5;
const PIPE_PREVENT_CANCEL: usize = 6;
const PIPE_SIGNAL: usize = 7;
const PIPE_ABORT_ID_LO: usize = 8;
const PIPE_ABORT_ID_HI: usize = 9;
const PIPE_CURRENT_WRITE: usize = 10;
const PIPE_SHUTTING_DOWN: usize = 11;
const PIPE_RESOLVER: usize = 12;
const PIPE_FIELDS: usize = 13;

// --- Shutdown continuation payload ---
const SHUT_STATE: usize = 0;
const SHUT_ACTION: usize = 1;
const SHUT_IS_ERROR: usize = 2;
const SHUT_ERROR: usize = 3;
const SHUT_WAITED_WRITE: usize = 4;
const SHUT_FIELDS: usize = 5;

// --- Queued chunk write payload ---
const CHUNK_STATE: usize = 0;
const CHUNK_VALUE: usize = 1;
const CHUNK_FIELDS: usize = 2;

const ACTION_NONE: i32 = 0;
const ACTION_ABORT_DEST: i32 = 1;
const ACTION_CANCEL_SOURCE: i32 = 2;
const ACTION_CLOSE_DEST: i32 = 3;
const ACTION_SIGNAL_ABORT: i32 = 4;

// --- Native two-promise wait-for-all state ---
const ALL_RESOLVER: usize = 0;
const ALL_REMAINING: usize = 1;
const ALL_REJECTED: usize = 2;
const ALL_FIELDS: usize = 3;

struct PipeOptions<'s> {
    prevent_close: bool,
    prevent_abort: bool,
    prevent_cancel: bool,
    signal: Option<v8::Local<'s, v8::Object>>,
}

/// Converts WebIDL `StreamPipeOptions` dictionary members in strict
/// lexicographical order: `preventAbort`, `preventCancel`, `preventClose`,
/// `signal`.
fn convert_pipe_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<PipeOptions<'s>> {
    if value.is_undefined() || value.is_null() {
        return Some(PipeOptions {
            prevent_close: false,
            prevent_abort: false,
            prevent_cancel: false,
            signal: None,
        });
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(value) else {
        throw_type_error(
            scope,
            "The provided value is not of type 'StreamPipeOptions'.",
        );
        return None;
    };
    let pa_key = v8_str(scope, "preventAbort");
    let prevent_abort = obj.get(scope, pa_key.into())?.boolean_value(scope);
    let pc_key = v8_str(scope, "preventCancel");
    let prevent_cancel = obj.get(scope, pc_key.into())?.boolean_value(scope);
    let pcl_key = v8_str(scope, "preventClose");
    let prevent_close = obj.get(scope, pcl_key.into())?.boolean_value(scope);
    let sig_key = v8_str(scope, "signal");
    let sig_val = obj.get(scope, sig_key.into())?;
    let signal = if sig_val.is_undefined() {
        None
    } else if let Some(sig_obj) = is_abort_signal_obj(scope, sig_val) {
        Some(sig_obj)
    } else {
        throw_type_error(
            scope,
            "Failed to read the 'signal' property from 'StreamPipeOptions': Failed to convert value to 'AbortSignal'.",
        );
        return None;
    };
    Some(PipeOptions {
        prevent_close,
        prevent_abort,
        prevent_cancel,
        signal,
    })
}

fn store_abort_id(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>, id: u64) {
    let bytes = id.to_le_bytes();
    let lo = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let hi = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    set_i32(scope, state, PIPE_ABORT_ID_LO, lo);
    set_i32(scope, state, PIPE_ABORT_ID_HI, hi);
}

fn load_abort_id(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) -> u64 {
    let lo = get_i32(scope, state, PIPE_ABORT_ID_LO).to_le_bytes();
    let hi = get_i32(scope, state, PIPE_ABORT_ID_HI).to_le_bytes();
    u64::from_le_bytes([lo[0], lo[1], lo[2], lo[3], hi[0], hi[1], hi[2], hi[3]])
}

// ============================================================================
// JS methods on ReadableStream.prototype
// ============================================================================

pub(crate) fn rs_pipe_to(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(scope, args.this().into(), Brand::ReadableStream) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        let err = type_error(
            scope,
            "Failed to execute 'pipeTo' on 'ReadableStream': 1 argument required, but only 0 present.",
        );
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let dest_val = args.get(0);
    if !has_brand(scope, dest_val, Brand::WritableStream) {
        let err = type_error(
            scope,
            "Failed to execute 'pipeTo' on 'ReadableStream': parameter 1 is not of type 'WritableStream'.",
        );
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    let Ok(dest) = v8::Local::<v8::Object>::try_from(dest_val) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let Some(opts) = convert_pipe_options(tc, args.get(1)) else {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        if let Some(p) = promise_rejected_with(tc, exc) {
            rv.set(p.into());
        }
        return;
    };
    let source = args.this();
    if is_readable_stream_locked(tc, source) {
        let err = type_error(
            tc,
            "Cannot pipe from a readable stream that is locked to a reader.",
        );
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    if is_writable_stream_locked(tc, dest) {
        let err = type_error(
            tc,
            "Cannot pipe to a writable stream that is locked to a writer.",
        );
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = readable_stream_pipe_to(tc, source, dest, opts) {
        rv.set(p.into());
    }
}

pub(crate) fn rs_pipe_through(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(source) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStream,
        "Illegal invocation",
    ) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'pipeThrough' on 'ReadableStream': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(pair) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'pipeThrough' on 'ReadableStream': The provided value is not of type 'ReadableWritablePair'.",
        );
        return;
    };
    // Read `ReadableWritablePair` members in WebIDL lexicographical order:
    // `readable`, then `writable`.
    let readable_key = v8_str(scope, "readable");
    let Some(readable_val) = pair.get(scope, readable_key.into()) else {
        return;
    };
    let Some(readable) = require_brand(
        scope,
        readable_val,
        Brand::ReadableStream,
        "Failed to execute 'pipeThrough' on 'ReadableStream': Failed to read the 'readable' property from 'ReadableWritablePair': Failed to convert value to 'ReadableStream'.",
    ) else {
        return;
    };
    let writable_key = v8_str(scope, "writable");
    let Some(writable_val) = pair.get(scope, writable_key.into()) else {
        return;
    };
    let Some(writable) = require_brand(
        scope,
        writable_val,
        Brand::WritableStream,
        "Failed to execute 'pipeThrough' on 'ReadableStream': Failed to read the 'writable' property from 'ReadableWritablePair': Failed to convert value to 'WritableStream'.",
    ) else {
        return;
    };
    let Some(opts) = convert_pipe_options(scope, args.get(1)) else {
        return;
    };
    if is_readable_stream_locked(scope, source) {
        throw_type_error(
            scope,
            "Failed to execute 'pipeThrough' on 'ReadableStream': Cannot pipe a locked stream.",
        );
        return;
    }
    if is_writable_stream_locked(scope, writable) {
        throw_type_error(
            scope,
            "Failed to execute 'pipeThrough' on 'ReadableStream': Cannot pipe to a locked stream.",
        );
        return;
    }
    if let Some(promise) = readable_stream_pipe_to(scope, source, writable, opts) {
        promise.mark_as_handled();
    }
    rv.set(readable.into());
}

// ============================================================================
// ReadableStreamPipeTo (§4.3.7)
// ============================================================================

/// Internal `ReadableStreamPipeTo` with all `prevent*` flags cleared and no
/// abort signal (used when wiring transferred stream endpoints).
pub(super) fn pipe_to_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'_, v8::Object>,
    dest: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    readable_stream_pipe_to(
        scope,
        source,
        dest,
        PipeOptions {
            prevent_close: false,
            prevent_abort: false,
            prevent_cancel: false,
            signal: None,
        },
    )
}

fn readable_stream_pipe_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'_, v8::Object>,
    dest: v8::Local<'_, v8::Object>,
    opts: PipeOptions<'_>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reader = acquire_default_reader(scope, source)?;
    let writer = acquire_default_writer(scope, dest)?;
    rs_set_disturbed(scope, source);
    let current_write = promise_resolved_undefined(scope)?;
    let (resolver, promise) = new_promise_pair(scope)?;
    let state = new_record(scope, PIPE_FIELDS)?;
    set_field(state, PIPE_SOURCE, source.into());
    set_field(state, PIPE_DEST, dest.into());
    set_field(state, PIPE_READER, reader.into());
    set_field(state, PIPE_WRITER, writer.into());
    set_bool(scope, state, PIPE_PREVENT_CLOSE, opts.prevent_close);
    set_bool(scope, state, PIPE_PREVENT_ABORT, opts.prevent_abort);
    set_bool(scope, state, PIPE_PREVENT_CANCEL, opts.prevent_cancel);
    store_abort_id(scope, state, 0);
    set_field(state, PIPE_CURRENT_WRITE, current_write.into());
    set_bool(scope, state, PIPE_SHUTTING_DOWN, false);
    set_field(state, PIPE_RESOLVER, resolver.into());

    if let Some(signal) = opts.signal {
        if let Some(reason) = abort_signal_reason_if_aborted(scope, signal) {
            begin_shutdown(scope, state, ACTION_SIGNAL_ABORT, true, reason);
            return Some(promise);
        }
        set_field(state, PIPE_SIGNAL, signal.into());
        let abort_cb = make_closure(scope, state.into(), pipe_abort_signal_cb)?;
        if let Some(id) = add_abort_callback(scope, signal, abort_cb) {
            store_abort_id(scope, state, id);
        }
    }

    let reader_closed = reader_closed_promise(scope, reader)?;
    let writer_closed = writer_closed_promise(scope, writer)?;

    // 1. Errors must be propagated forward.
    if let Some(err) = rs_stored_error_if_errored(scope, source) {
        on_source_errored(scope, state, err);
    } else if let Some(cb) = make_closure(scope, state.into(), source_errored_cb) {
        upon_rejection(scope, reader_closed, cb);
    }

    // 2. Errors must be propagated backward.
    if let Some(err) = ws_stored_error_if_errored(scope, dest) {
        on_dest_errored(scope, state, err);
    } else if let Some(cb) = make_closure(scope, state.into(), dest_errored_cb) {
        upon_rejection(scope, writer_closed, cb);
    }

    // 3. Closing must be propagated forward.
    if rs_is_closed(scope, source) {
        on_source_closed(scope, state);
    } else if let (Some(on_ok), Some(noop)) = (
        make_closure(scope, state.into(), source_closed_cb),
        make_closure(scope, state.into(), noop_cb),
    ) {
        upon_promise(scope, reader_closed, on_ok, noop);
    }

    // 4. Closing must be propagated backward.
    if close_queued_or_in_flight(scope, dest) || ws_is_closed(scope, dest) {
        let dest_closed = type_error(
            scope,
            "Cannot pipe into a closing or closed writable stream.",
        );
        on_dest_errored(scope, state, dest_closed);
    }

    if !get_bool(scope, state, PIPE_SHUTTING_DOWN) {
        pipe_loop(scope, state);
    }
    Some(promise)
}

fn pipe_abort_signal_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) {
        begin_shutdown(scope, state, ACTION_SIGNAL_ABORT, true, args.get(0));
    }
}

fn on_source_errored(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let action = if get_bool(scope, state, PIPE_PREVENT_ABORT) {
        ACTION_NONE
    } else {
        ACTION_ABORT_DEST
    };
    begin_shutdown(scope, state, action, true, error);
}

fn on_dest_errored(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let action = if get_bool(scope, state, PIPE_PREVENT_CANCEL) {
        ACTION_NONE
    } else {
        ACTION_CANCEL_SOURCE
    };
    begin_shutdown(scope, state, action, true, error);
}

fn on_source_closed(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) {
    let action = if get_bool(scope, state, PIPE_PREVENT_CLOSE) {
        ACTION_NONE
    } else {
        ACTION_CLOSE_DEST
    };
    let undef = v8::undefined(scope).into();
    begin_shutdown(scope, state, action, false, undef);
}

fn source_errored_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) {
        on_source_errored(scope, state, args.get(0));
    }
}

fn dest_errored_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) {
        on_dest_errored(scope, state, args.get(0));
    }
}

fn source_closed_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) {
        on_source_closed(scope, state);
    }
}

fn noop_cb(
    _: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
}

fn pipe_read_next(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) {
    if get_bool(scope, state, PIPE_SHUTTING_DOWN) {
        return;
    }
    let Some(reader) = get_opt_obj(scope, state, PIPE_READER) else {
        return;
    };
    let state = v8::Local::new(scope, state);
    if let Some(req) = make_read_request(scope, READ_REQ_PIPE, state.into()) {
        default_reader_read(scope, reader, req);
    }
}

fn pipe_loop(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) {
    if get_bool(scope, state, PIPE_SHUTTING_DOWN) {
        return;
    }
    let Some(writer) = get_opt_obj(scope, state, PIPE_WRITER) else {
        return;
    };
    let Some(ready) = writer_ready_promise(scope, writer) else {
        return;
    };
    // Match Blink's `PipeToEngine`: when the writer already has capacity,
    // enqueue the read request immediately instead of queuing behind the
    // source's `start` fulfillment microtask (which would observe
    // `pulling == true` and schedule a spurious second `pull()`).
    if ready.state() == v8::PromiseState::Fulfilled {
        pipe_read_next(scope, state);
        return;
    }
    if let (Some(on_ok), Some(noop)) = (
        make_closure(scope, state.into(), pipe_after_ready_cb),
        make_closure(scope, state.into(), noop_cb),
    ) {
        upon_promise(scope, ready, on_ok, noop);
    }
}

fn pipe_after_ready_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let state = v8::Local::new(scope, state);
    pipe_read_next(scope, state);
}

pub(crate) fn pipe_on_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    // Queue a microtask so `controller.enqueue()` never calls the destination
    // sink's `write()` algorithm synchronously (WHATWG Streams §4.3.7).
    let Some(payload) = new_record(scope, CHUNK_FIELDS) else {
        return;
    };
    set_field(payload, CHUNK_STATE, state.into());
    set_field(payload, CHUNK_VALUE, chunk);
    if let Some(task) = make_closure(scope, payload.into(), pipe_chunk_microtask) {
        scope.enqueue_microtask(task);
    }
}

fn pipe_chunk_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(state) = get_opt_obj(scope, payload, CHUNK_STATE) else {
        return;
    };
    let chunk = get_field(scope, payload, CHUNK_VALUE);
    let (Some(dest), Some(writer)) = (
        get_opt_obj(scope, state, PIPE_DEST),
        get_opt_obj(scope, state, PIPE_WRITER),
    ) else {
        return;
    };
    if !ws_is_writable(scope, dest) || close_queued_or_in_flight(scope, dest) {
        return;
    }
    if let Some(write_promise) = writer_write_impl(scope, writer, chunk) {
        set_field(state, PIPE_CURRENT_WRITE, write_promise.into());
        write_promise.mark_as_handled();
    }
    if !get_bool(scope, state, PIPE_SHUTTING_DOWN) {
        pipe_loop(scope, state);
    }
}

fn begin_shutdown(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    action: i32,
    is_error: bool,
    error: v8::Local<'_, v8::Value>,
) {
    if get_bool(scope, state, PIPE_SHUTTING_DOWN) {
        return;
    }
    set_bool(scope, state, PIPE_SHUTTING_DOWN, true);
    let Some(payload) = new_record(scope, SHUT_FIELDS) else {
        return;
    };
    set_field(payload, SHUT_STATE, state.into());
    set_i32(scope, payload, SHUT_ACTION, action);
    set_bool(scope, payload, SHUT_IS_ERROR, is_error);
    set_field(payload, SHUT_ERROR, error);
    let dest_needs_wait = get_opt_obj(scope, state, PIPE_DEST)
        .is_some_and(|dest| ws_is_writable(scope, dest) && !close_queued_or_in_flight(scope, dest));
    if dest_needs_wait {
        wait_for_writes_then_shutdown(scope, state, payload);
    } else {
        do_shutdown_action(scope, payload);
    }
}

fn wait_for_writes_then_shutdown(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    payload: v8::Local<'_, v8::Object>,
) {
    let current = get_field(scope, state, PIPE_CURRENT_WRITE);
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(current) else {
        do_shutdown_action(scope, payload);
        return;
    };
    set_field(payload, SHUT_WAITED_WRITE, promise.into());
    if let Some(cb) = make_closure(scope, payload.into(), wait_for_writes_cb) {
        upon_promise(scope, promise, cb, cb);
    }
}

fn wait_for_writes_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(state) = get_opt_obj(scope, payload, SHUT_STATE) else {
        return;
    };
    let waited = get_field(scope, payload, SHUT_WAITED_WRITE);
    let current = get_field(scope, state, PIPE_CURRENT_WRITE);
    if !current.same_value(waited) {
        wait_for_writes_then_shutdown(scope, state, payload);
        return;
    }
    do_shutdown_action(scope, payload);
}

fn do_shutdown_action(scope: &mut v8::PinScope<'_, '_>, payload: v8::Local<'_, v8::Object>) {
    let Some(state) = get_opt_obj(scope, payload, SHUT_STATE) else {
        return;
    };
    let (Some(source), Some(dest), Some(writer)) = (
        get_opt_obj(scope, state, PIPE_SOURCE),
        get_opt_obj(scope, state, PIPE_DEST),
        get_opt_obj(scope, state, PIPE_WRITER),
    ) else {
        return;
    };
    let action = get_i32(scope, payload, SHUT_ACTION);
    let error = get_field(scope, payload, SHUT_ERROR);
    if action == ACTION_NONE {
        let is_error = get_bool(scope, payload, SHUT_IS_ERROR);
        finalize(scope, state, is_error, error);
        return;
    }
    let action_promise = match action {
        ACTION_ABORT_DEST => writable_stream_abort(scope, dest, error),
        ACTION_CANCEL_SOURCE => readable_stream_cancel(scope, source, error),
        ACTION_CLOSE_DEST => writer_close_with_error_propagation(scope, writer),
        ACTION_SIGNAL_ABORT => run_signal_abort_actions(scope, state, source, dest, error),
        _ => {
            let is_error = get_bool(scope, payload, SHUT_IS_ERROR);
            finalize(scope, state, is_error, error);
            return;
        }
    };
    let Some(p) = action_promise else {
        return;
    };
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, payload.into(), shutdown_action_ok_cb),
        make_closure(scope, payload.into(), shutdown_action_err_cb),
    ) {
        upon_promise(scope, p, on_ok, on_err);
    }
}

fn run_signal_abort_actions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    source: v8::Local<'_, v8::Object>,
    dest: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let p_abort = if !get_bool(scope, state, PIPE_PREVENT_ABORT) && ws_is_writable(scope, dest) {
        writable_stream_abort(scope, dest, error)
    } else {
        None
    };
    // Re-check `rs_is_readable` after `writable_stream_abort` because its
    // synchronous DOM `abort` event listener may close or error `source`.
    let p_cancel = if !get_bool(scope, state, PIPE_PREVENT_CANCEL) && rs_is_readable(scope, source)
    {
        readable_stream_cancel(scope, source, error)
    } else {
        None
    };
    match (p_abort, p_cancel) {
        (None, None) => promise_resolved_undefined(scope),
        (Some(p), None) | (None, Some(p)) => Some(p),
        (Some(p1), Some(p2)) => wait_for_two_promises(scope, p1, p2),
    }
}

fn wait_for_two_promises<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    p1: v8::Local<'_, v8::Promise>,
    p2: v8::Local<'_, v8::Promise>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let (resolver, promise) = new_promise_pair(scope)?;
    let rec = new_record(scope, ALL_FIELDS)?;
    set_field(rec, ALL_RESOLVER, resolver.into());
    set_i32(scope, rec, ALL_REMAINING, 2);
    set_bool(scope, rec, ALL_REJECTED, false);
    let on_ok = make_closure(scope, rec.into(), wait_all_ok_cb)?;
    let on_err = make_closure(scope, rec.into(), wait_all_err_cb)?;
    upon_promise(scope, p1, on_ok, on_err);
    upon_promise(scope, p2, on_ok, on_err);
    Some(promise)
}

fn wait_all_ok_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if get_bool(scope, rec, ALL_REJECTED) {
        return;
    }
    let remaining = get_i32(scope, rec, ALL_REMAINING).saturating_sub(1);
    set_i32(scope, rec, ALL_REMAINING, remaining);
    if remaining == 0 {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, rec, ALL_RESOLVER, undef);
    }
}

fn wait_all_err_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if get_bool(scope, rec, ALL_REJECTED) {
        return;
    }
    set_bool(scope, rec, ALL_REJECTED, true);
    reject_stored(scope, rec, ALL_RESOLVER, args.get(0));
}

fn shutdown_action_ok_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(state) = get_opt_obj(scope, payload, SHUT_STATE) {
        let is_error = get_bool(scope, payload, SHUT_IS_ERROR);
        let error = get_field(scope, payload, SHUT_ERROR);
        finalize(scope, state, is_error, error);
    }
}

fn shutdown_action_err_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(state) = get_opt_obj(scope, payload, SHUT_STATE) {
        finalize(scope, state, true, args.get(0));
    }
}

fn finalize(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    is_error: bool,
    error: v8::Local<'_, v8::Value>,
) {
    if let Some(writer) = get_opt_obj(scope, state, PIPE_WRITER) {
        writer_release(scope, writer);
        clear_field(scope, state, PIPE_WRITER);
    }
    if let Some(reader) = get_opt_obj(scope, state, PIPE_READER) {
        reader_generic_release(scope, reader);
        clear_field(scope, state, PIPE_READER);
    }
    if let Some(signal) = get_opt_obj(scope, state, PIPE_SIGNAL) {
        let id = load_abort_id(scope, state);
        if id != 0 {
            remove_abort_callback(scope, signal, id);
            store_abort_id(scope, state, 0);
        }
        clear_field(scope, state, PIPE_SIGNAL);
    }
    if is_error {
        reject_stored(scope, state, PIPE_RESOLVER, error);
    } else {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, state, PIPE_RESOLVER, undef);
    }
}
