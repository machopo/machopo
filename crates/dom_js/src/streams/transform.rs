//! `TransformStream` and `TransformStreamDefaultController` (WHATWG Streams
//! Standard §6, corresponding to Chromium's `transform_stream.cc`).

use super::common::{
    Brand, InterfaceId, base_interface_template, clear_field, convert_queuing_strategy,
    define_getter, define_method, extract_high_water_mark, get_bool, get_opt_field, get_opt_obj,
    get_optional_callback, make_closure, new_branded_instance, new_promise_pair, new_record,
    promise_rejected_with, promise_resolve, promise_resolved_undefined, reject_stored,
    require_brand, resolve_record, resolve_stored, set_bool, set_brand, set_field,
    throw_range_error, throw_type_error, type_error, upon_promise,
};
use super::readable::{
    can_close_or_enqueue, create_transform_readable_stream, default_controller_close,
    default_controller_enqueue, default_controller_error, get_desired_size as rs_get_desired_size,
    rs_controller, rs_stored_error_if_errored,
};
use super::writable::{
    create_transform_writable_stream, wctrl_error_if_needed, ws_controller,
    ws_stored_error_if_errored, ws_stored_error_if_erroring,
};
use crate::templates::string as v8_str;

// --- TransformStream internal slots ---
const TS_WRITABLE: usize = 0;
const TS_READABLE: usize = 1;
const TS_BACKPRESSURE: usize = 2;
const TS_BACKPRESSURE_CHANGE_RESOLVER: usize = 3;
const TS_BACKPRESSURE_CHANGE_PROMISE: usize = 4;
const TS_CONTROLLER: usize = 5;
const TS_FIELDS: usize = 6;

// --- TransformStreamDefaultController internal slots ---
const TCTRL_STREAM: usize = 0;
const TCTRL_TRANSFORMER: usize = 1;
const TCTRL_TRANSFORM_FN: usize = 2;
const TCTRL_FLUSH_FN: usize = 3;
const TCTRL_CANCEL_FN: usize = 4;
const TCTRL_FINISH_RESOLVER: usize = 5;
const TCTRL_FINISH_PROMISE: usize = 6;
const TCTRL_FIELDS: usize = 7;

// ============================================================================
// Interface templates and prototype population
// ============================================================================

pub(crate) fn make_transform_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(scope, "TransformStream", 0, TS_FIELDS, construct_ts)
}

pub(crate) fn make_default_controller_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "TransformStreamDefaultController",
        0,
        TCTRL_FIELDS,
        construct_illegal_controller,
    )
}

pub(crate) fn populate_transform_stream_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "readable", ts_get_readable);
    define_getter(scope, proto, "writable", ts_get_writable);
}

pub(crate) fn populate_default_controller_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "desiredSize", tctrl_get_desired_size);
    let _ = define_method(scope, proto, "enqueue", 0, tctrl_enqueue);
    let _ = define_method(scope, proto, "error", 0, tctrl_error);
    let _ = define_method(scope, proto, "terminate", 0, tctrl_terminate);
}

// ============================================================================
// TransformStream abstract operations (§6.3)
// ============================================================================

fn set_backpressure(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    backpressure: bool,
) -> Option<()> {
    if get_opt_field(scope, stream, TS_BACKPRESSURE_CHANGE_PROMISE).is_some() {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, stream, TS_BACKPRESSURE_CHANGE_RESOLVER, undef);
        clear_field(scope, stream, TS_BACKPRESSURE_CHANGE_RESOLVER);
    }
    let (resolver, promise) = new_promise_pair(scope)?;
    set_field(stream, TS_BACKPRESSURE_CHANGE_RESOLVER, resolver.into());
    set_field(stream, TS_BACKPRESSURE_CHANGE_PROMISE, promise.into());
    set_bool(scope, stream, TS_BACKPRESSURE, backpressure);
    Some(())
}

fn unblock_write(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) {
    if get_bool(scope, stream, TS_BACKPRESSURE) {
        let _ = set_backpressure(scope, stream, false);
    }
}

fn clear_algorithms(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    clear_field(scope, controller, TCTRL_TRANSFORMER);
    clear_field(scope, controller, TCTRL_TRANSFORM_FN);
    clear_field(scope, controller, TCTRL_FLUSH_FN);
    clear_field(scope, controller, TCTRL_CANCEL_FN);
}

fn transform_error(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) {
    if let Some(readable) = get_opt_obj(scope, stream, TS_READABLE)
        && let Some(rctrl) = rs_controller(scope, readable)
    {
        default_controller_error(scope, rctrl, reason);
    }
    error_writable_and_unblock_write(scope, stream, reason);
}

fn error_writable_and_unblock_write(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) {
    if let Some(controller) = get_opt_obj(scope, stream, TS_CONTROLLER) {
        clear_algorithms(scope, controller);
    }
    if let Some(writable) = get_opt_obj(scope, stream, TS_WRITABLE)
        && let Some(wctrl) = ws_controller(scope, writable)
    {
        wctrl_error_if_needed(scope, wctrl, reason);
    }
    unblock_write(scope, stream);
}

fn tctrl_enqueue_impl(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<()> {
    let stream = get_opt_obj(scope, controller, TCTRL_STREAM)?;
    let readable = get_opt_obj(scope, stream, TS_READABLE)?;
    let rctrl = rs_controller(scope, readable)?;
    if !can_close_or_enqueue(scope, rctrl) {
        throw_type_error(
            scope,
            "The readable side is not in a state that permits enqueue.",
        );
        return None;
    }
    let mut throw_stored = false;
    {
        v8::tc_scope!(let tc, scope);
        if default_controller_enqueue(tc, rctrl, chunk).is_none() {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            error_writable_and_unblock_write(tc, stream, exc);
            if rs_stored_error_if_errored(tc, readable).is_some() {
                // Per WHATWG Streams §6.3.4 step 5.2, throw `readable.[[storedError]]`
                // so an earlier `controller.error()` inside `size()` wins over a
                // subsequently thrown exception.
                throw_stored = true;
            } else {
                tc.rethrow();
                return None;
            }
        }
    }
    if throw_stored {
        if let Some(stored) = rs_stored_error_if_errored(scope, readable) {
            scope.throw_exception(stored);
        }
        return None;
    }
    let backpressure = rs_get_desired_size(scope, rctrl).is_some_and(|s| s <= 0.0);
    if backpressure && !get_bool(scope, stream, TS_BACKPRESSURE) {
        let _ = set_backpressure(scope, stream, true);
    }
    Some(())
}

fn tctrl_terminate_impl(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    let Some(stream) = get_opt_obj(scope, controller, TCTRL_STREAM) else {
        return;
    };
    if let Some(readable) = get_opt_obj(scope, stream, TS_READABLE)
        && let Some(rctrl) = rs_controller(scope, readable)
    {
        default_controller_close(scope, rctrl);
    }
    let error = type_error(scope, "TransformStream has been terminated.");
    error_writable_and_unblock_write(scope, stream, error);
}

fn invoke_transform_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if let Some(fn_val) = get_opt_field(scope, controller, TCTRL_TRANSFORM_FN)
        && let Ok(func) = v8::Local::<v8::Function>::try_from(fn_val)
    {
        let this_val = get_opt_field(scope, controller, TCTRL_TRANSFORMER)
            .unwrap_or_else(|| v8::undefined(scope).into());
        v8::tc_scope!(let tc, scope);
        let chunk = v8::Local::new(tc, chunk);
        let ctrl: v8::Local<'_, v8::Value> = v8::Local::new(tc, controller).into();
        return match func.call(tc, this_val, &[chunk, ctrl]) {
            Some(ret) => promise_resolve(tc, ret),
            None => {
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                promise_rejected_with(tc, exc)
            }
        };
    }
    // Identity default transform algorithm (§6.3.2).
    v8::tc_scope!(let tc, scope);
    if tctrl_enqueue_impl(tc, controller, chunk).is_none() {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        return promise_rejected_with(tc, exc);
    }
    promise_resolved_undefined(tc)
}

fn invoke_flush_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Some(fn_val) = get_opt_field(scope, controller, TCTRL_FLUSH_FN) else {
        return promise_resolved_undefined(scope);
    };
    let Ok(func) = v8::Local::<v8::Function>::try_from(fn_val) else {
        return promise_resolved_undefined(scope);
    };
    let this_val = get_opt_field(scope, controller, TCTRL_TRANSFORMER)
        .unwrap_or_else(|| v8::undefined(scope).into());
    v8::tc_scope!(let tc, scope);
    let ctrl: v8::Local<'_, v8::Value> = v8::Local::new(tc, controller).into();
    match func.call(tc, this_val, &[ctrl]) {
        Some(ret) => promise_resolve(tc, ret),
        None => {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            promise_rejected_with(tc, exc)
        }
    }
}

fn invoke_cancel_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Some(fn_val) = get_opt_field(scope, controller, TCTRL_CANCEL_FN) else {
        return promise_resolved_undefined(scope);
    };
    let Ok(func) = v8::Local::<v8::Function>::try_from(fn_val) else {
        return promise_resolved_undefined(scope);
    };
    let this_val = get_opt_field(scope, controller, TCTRL_TRANSFORMER)
        .unwrap_or_else(|| v8::undefined(scope).into());
    v8::tc_scope!(let tc, scope);
    let reason = v8::Local::new(tc, reason);
    match func.call(tc, this_val, &[reason]) {
        Some(ret) => promise_resolve(tc, ret),
        None => {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            promise_rejected_with(tc, exc)
        }
    }
}

fn perform_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let stream = get_opt_obj(scope, controller, TCTRL_STREAM)?;
    let promise = invoke_transform_fn(scope, controller, chunk)?;
    let undef = v8::undefined(scope).into();
    let on_ok = make_closure(scope, undef, return_undefined_cb)?;
    let on_err = make_closure(scope, stream.into(), perform_transform_rejected_cb)?;
    promise.then2(scope, on_ok, on_err)
}

fn return_undefined_cb(
    _: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    rv.set_undefined();
}

fn perform_transform_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let reason = args.get(0);
    if let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) {
        transform_error(scope, stream, reason);
    }
    scope.throw_exception(reason);
}

// ============================================================================
// Sink & source callbacks invoked by WritableStream / ReadableStream
// ============================================================================

pub(crate) fn transform_writable_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let controller = get_opt_obj(scope, stream, TS_CONTROLLER)?;
    if get_bool(scope, stream, TS_BACKPRESSURE)
        && let Some(bcp_val) = get_opt_field(scope, stream, TS_BACKPRESSURE_CHANGE_PROMISE)
        && let Ok(bcp) = v8::Local::<v8::Promise>::try_from(bcp_val)
    {
        let payload = new_record(scope, 2)?;
        set_field(payload, 0, stream.into());
        set_field(payload, 1, chunk);
        let on_ok = make_closure(scope, payload.into(), sink_write_after_backpressure_cb)?;
        return bcp.then(scope, on_ok);
    }
    perform_transform(scope, controller, chunk)
}

fn sink_write_after_backpressure_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(stream) = get_opt_obj(scope, payload, 0) else {
        return;
    };
    let chunk = super::common::get_field(scope, payload, 1);
    if let Some(writable) = get_opt_obj(scope, stream, TS_WRITABLE)
        && let Some(stored) = ws_stored_error_if_erroring(scope, writable)
    {
        if let Some(rej) = promise_rejected_with(scope, stored) {
            rv.set(rej.into());
        }
        return;
    }
    if let Some(controller) = get_opt_obj(scope, stream, TS_CONTROLLER)
        && let Some(p) = perform_transform(scope, controller, chunk)
    {
        rv.set(p.into());
    }
}

pub(crate) fn transform_writable_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let controller = get_opt_obj(scope, stream, TS_CONTROLLER)?;
    if let Some(fp_val) = get_opt_field(scope, controller, TCTRL_FINISH_PROMISE)
        && let Ok(fp) = v8::Local::<v8::Promise>::try_from(fp_val)
    {
        return Some(fp);
    }
    let (finish_resolver, finish_promise) = new_promise_pair(scope)?;
    set_field(controller, TCTRL_FINISH_RESOLVER, finish_resolver.into());
    set_field(controller, TCTRL_FINISH_PROMISE, finish_promise.into());
    let abort_promise = invoke_cancel_fn(scope, controller, reason)?;
    clear_algorithms(scope, controller);
    let payload = new_record(scope, 2)?;
    set_field(payload, 0, stream.into());
    set_field(payload, 1, reason);
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, payload.into(), sink_abort_fulfilled_cb),
        make_closure(scope, stream.into(), sink_abort_rejected_cb),
    ) {
        upon_promise(scope, abort_promise, on_ok, on_err);
    }
    Some(finish_promise)
}

fn sink_abort_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let (Some(stream), reason) = (
        get_opt_obj(scope, payload, 0),
        super::common::get_field(scope, payload, 1),
    ) else {
        return;
    };
    let (Some(readable), Some(controller)) = (
        get_opt_obj(scope, stream, TS_READABLE),
        get_opt_obj(scope, stream, TS_CONTROLLER),
    ) else {
        return;
    };
    if let Some(stored) = rs_stored_error_if_errored(scope, readable) {
        reject_stored(scope, controller, TCTRL_FINISH_RESOLVER, stored);
    } else {
        if let Some(rctrl) = rs_controller(scope, readable) {
            default_controller_error(scope, rctrl, reason);
        }
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, controller, TCTRL_FINISH_RESOLVER, undef);
    }
}

fn sink_abort_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let reason = args.get(0);
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(readable) = get_opt_obj(scope, stream, TS_READABLE)
        && let Some(rctrl) = rs_controller(scope, readable)
    {
        default_controller_error(scope, rctrl, reason);
    }
    if let Some(controller) = get_opt_obj(scope, stream, TS_CONTROLLER) {
        reject_stored(scope, controller, TCTRL_FINISH_RESOLVER, reason);
    }
}

pub(crate) fn transform_writable_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let controller = get_opt_obj(scope, stream, TS_CONTROLLER)?;
    if let Some(fp_val) = get_opt_field(scope, controller, TCTRL_FINISH_PROMISE)
        && let Ok(fp) = v8::Local::<v8::Promise>::try_from(fp_val)
    {
        return Some(fp);
    }
    let (finish_resolver, finish_promise) = new_promise_pair(scope)?;
    set_field(controller, TCTRL_FINISH_RESOLVER, finish_resolver.into());
    set_field(controller, TCTRL_FINISH_PROMISE, finish_promise.into());
    let flush_promise = invoke_flush_fn(scope, controller)?;
    clear_algorithms(scope, controller);
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, stream.into(), sink_close_fulfilled_cb),
        make_closure(scope, stream.into(), sink_close_rejected_cb),
    ) {
        upon_promise(scope, flush_promise, on_ok, on_err);
    }
    Some(finish_promise)
}

fn sink_close_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let (Some(readable), Some(controller)) = (
        get_opt_obj(scope, stream, TS_READABLE),
        get_opt_obj(scope, stream, TS_CONTROLLER),
    ) else {
        return;
    };
    if let Some(stored) = rs_stored_error_if_errored(scope, readable) {
        reject_stored(scope, controller, TCTRL_FINISH_RESOLVER, stored);
    } else {
        if let Some(rctrl) = rs_controller(scope, readable) {
            default_controller_close(scope, rctrl);
        }
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, controller, TCTRL_FINISH_RESOLVER, undef);
    }
}

fn sink_close_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let reason = args.get(0);
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    transform_error(scope, stream, reason);
    if let Some(controller) = get_opt_obj(scope, stream, TS_CONTROLLER) {
        reject_stored(scope, controller, TCTRL_FINISH_RESOLVER, reason);
    }
}

pub(crate) fn transform_readable_pull<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    set_backpressure(scope, stream, false)?;
    let bcp_val = get_opt_field(scope, stream, TS_BACKPRESSURE_CHANGE_PROMISE)?;
    v8::Local::<v8::Promise>::try_from(bcp_val).ok()
}

pub(crate) fn transform_readable_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let controller = get_opt_obj(scope, stream, TS_CONTROLLER)?;
    if let Some(fp_val) = get_opt_field(scope, controller, TCTRL_FINISH_PROMISE)
        && let Ok(fp) = v8::Local::<v8::Promise>::try_from(fp_val)
    {
        return Some(fp);
    }
    let (finish_resolver, finish_promise) = new_promise_pair(scope)?;
    set_field(controller, TCTRL_FINISH_RESOLVER, finish_resolver.into());
    set_field(controller, TCTRL_FINISH_PROMISE, finish_promise.into());
    let cancel_promise = invoke_cancel_fn(scope, controller, reason)?;
    clear_algorithms(scope, controller);
    let payload = new_record(scope, 2)?;
    set_field(payload, 0, stream.into());
    set_field(payload, 1, reason);
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, payload.into(), source_cancel_fulfilled_cb),
        make_closure(scope, stream.into(), source_cancel_rejected_cb),
    ) {
        upon_promise(scope, cancel_promise, on_ok, on_err);
    }
    Some(finish_promise)
}

fn source_cancel_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let (Some(stream), reason) = (
        get_opt_obj(scope, payload, 0),
        super::common::get_field(scope, payload, 1),
    ) else {
        return;
    };
    let (Some(writable), Some(controller)) = (
        get_opt_obj(scope, stream, TS_WRITABLE),
        get_opt_obj(scope, stream, TS_CONTROLLER),
    ) else {
        return;
    };
    if let Some(stored) = ws_stored_error_if_errored(scope, writable) {
        reject_stored(scope, controller, TCTRL_FINISH_RESOLVER, stored);
    } else {
        if let Some(wctrl) = ws_controller(scope, writable) {
            wctrl_error_if_needed(scope, wctrl, reason);
        }
        unblock_write(scope, stream);
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, controller, TCTRL_FINISH_RESOLVER, undef);
    }
}

fn source_cancel_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let reason = args.get(0);
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(writable) = get_opt_obj(scope, stream, TS_WRITABLE)
        && let Some(wctrl) = ws_controller(scope, writable)
    {
        wctrl_error_if_needed(scope, wctrl, reason);
    }
    unblock_write(scope, stream);
    if let Some(controller) = get_opt_obj(scope, stream, TS_CONTROLLER) {
        reject_stored(scope, controller, TCTRL_FINISH_RESOLVER, reason);
    }
}

/// Creates an internal `TransformStream` wired to native `transform`, `flush`,
/// and `cancel` callbacks with default strategies (`writableHwm = 1`,
/// `readableHwm = 0`, `size = 1`) and an already-fulfilled `startPromise`
/// (WHATWG Streams `CreateTransformStream`, corresponding to Blink's
/// `TransformStream::InitInternal`).
pub(super) fn create_transform_stream_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform_fn: v8::Local<'_, v8::Function>,
    flush_fn: v8::Local<'_, v8::Function>,
    cancel_fn: v8::Local<'_, v8::Function>,
) -> Option<v8::Local<'s, v8::Object>> {
    let stream = new_branded_instance(
        scope,
        InterfaceId::TransformStream,
        Brand::TransformStream,
        TS_FIELDS,
    )?;
    let start_promise = promise_resolved_undefined(scope)?;
    let undef: v8::Local<'_, v8::Value> = v8::undefined(scope).into();
    init_transform_stream(
        scope,
        stream,
        undef,
        start_promise,
        1.0,
        None,
        0.0,
        None,
        Some(transform_fn),
        Some(flush_fn),
        Some(cancel_fn),
    )?;
    Some(stream)
}

/// Reads the internal `[[readable]]` slot of a `TransformStream` without
/// touching `TransformStream.prototype.readable`.
pub(super) fn transform_stream_readable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    get_opt_field(scope, stream, TS_READABLE)
}

/// Reads the internal `[[writable]]` slot of a `TransformStream` without
/// touching `TransformStream.prototype.writable`.
pub(super) fn transform_stream_writable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    get_opt_field(scope, stream, TS_WRITABLE)
}

/// Wraps already-constructed `readable` and `writable` endpoints inside a
/// branded `TransformStream` in the current realm (WHATWG Streams §6.5
/// transfer-receiving steps, bypassing the global `TransformStream` constructor).
pub(super) fn create_transform_stream_from_ends<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    readable: v8::Local<'_, v8::Object>,
    writable: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let stream = new_branded_instance(
        scope,
        InterfaceId::TransformStream,
        Brand::TransformStream,
        TS_FIELDS,
    )?;
    set_field(stream, TS_WRITABLE, writable.into());
    set_field(stream, TS_READABLE, readable.into());
    Some(stream)
}

/// Enqueues `chunk` directly through a `TransformStreamDefaultController`'s
/// internal enqueue algorithm (bypassing JS prototype properties).
pub(super) fn transform_controller_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<()> {
    tctrl_enqueue_impl(scope, controller, chunk)
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors WHATWG Streams InitializeTransformStream + SetUpTransformStreamDefaultController inputs"
)]
fn init_transform_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    transformer: v8::Local<'_, v8::Value>,
    start_promise: v8::Local<'_, v8::Promise>,
    writable_hwm: f64,
    writable_size: Option<v8::Local<'_, v8::Function>>,
    readable_hwm: f64,
    readable_size: Option<v8::Local<'_, v8::Function>>,
    transform_fn: Option<v8::Local<'_, v8::Function>>,
    flush_fn: Option<v8::Local<'_, v8::Function>>,
    cancel_fn: Option<v8::Local<'_, v8::Function>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let undef: v8::Local<'_, v8::Value> = v8::undefined(scope).into();
    for idx in 0..TS_FIELDS {
        stream.set_internal_field(idx, undef.into());
    }
    set_brand(scope, stream, Brand::TransformStream);
    let writable = create_transform_writable_stream(
        scope,
        stream,
        start_promise,
        writable_hwm,
        writable_size,
    )?;
    let readable = create_transform_readable_stream(
        scope,
        stream,
        start_promise,
        readable_hwm,
        readable_size,
    )?;
    set_field(stream, TS_WRITABLE, writable.into());
    set_field(stream, TS_READABLE, readable.into());
    set_backpressure(scope, stream, true)?;
    let controller = new_branded_instance(
        scope,
        InterfaceId::TransformStreamDefaultController,
        Brand::TransformStreamDefaultController,
        TCTRL_FIELDS,
    )?;
    set_field(controller, TCTRL_STREAM, stream.into());
    set_field(controller, TCTRL_TRANSFORMER, transformer);
    if let Some(f) = transform_fn {
        set_field(controller, TCTRL_TRANSFORM_FN, f.into());
    }
    if let Some(f) = flush_fn {
        set_field(controller, TCTRL_FLUSH_FN, f.into());
    }
    if let Some(f) = cancel_fn {
        set_field(controller, TCTRL_CANCEL_FN, f.into());
    }
    set_field(stream, TS_CONTROLLER, controller.into());
    Some(controller)
}

// ============================================================================
// JS constructors, getters, and methods
// ============================================================================

fn construct_ts(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'TransformStream': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let raw_transformer = args.get(0);
    let transformer_supplied = !raw_transformer.is_undefined();
    let transformer = if transformer_supplied {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(raw_transformer) else {
            throw_type_error(
                scope,
                "Failed to construct 'TransformStream': parameter 1 is not of type 'object'.",
            );
            return;
        };
        obj
    } else {
        v8::Object::new(scope)
    };
    // Per WebIDL, `writableStrategy` and `readableStrategy` are converted
    // before converting `transformer` to `Transformer` in the constructor body.
    let Some(writable_strategy) = convert_queuing_strategy(scope, args.get(1)) else {
        return;
    };
    let Some(readable_strategy) = convert_queuing_strategy(scope, args.get(2)) else {
        return;
    };
    // Read `Transformer` dictionary members in WebIDL lexicographical order:
    // `cancel`, `flush`, `readableType`, `start`, `transform`, `writableType`.
    let (cancel_fn, flush_fn, start_fn, transform_fn) = if transformer_supplied {
        let Some(cancel_fn) = get_optional_callback(scope, transformer, "Transformer", "cancel")
        else {
            return;
        };
        let Some(flush_fn) = get_optional_callback(scope, transformer, "Transformer", "flush")
        else {
            return;
        };
        let readable_type_key = v8_str(scope, "readableType");
        let Some(readable_type) = transformer.get(scope, readable_type_key.into()) else {
            return;
        };
        let Some(start_fn) = get_optional_callback(scope, transformer, "Transformer", "start")
        else {
            return;
        };
        let Some(transform_fn) =
            get_optional_callback(scope, transformer, "Transformer", "transform")
        else {
            return;
        };
        let writable_type_key = v8_str(scope, "writableType");
        let Some(writable_type) = transformer.get(scope, writable_type_key.into()) else {
            return;
        };
        if !readable_type.is_undefined() {
            throw_range_error(
                scope,
                "Failed to construct 'TransformStream': Invalid readableType specified.",
            );
            return;
        }
        if !writable_type.is_undefined() {
            throw_range_error(
                scope,
                "Failed to construct 'TransformStream': Invalid writableType specified.",
            );
            return;
        }
        (cancel_fn, flush_fn, start_fn, transform_fn)
    } else {
        (None, None, None, None)
    };
    let Some(readable_hwm) = extract_high_water_mark(scope, &readable_strategy, 0.0) else {
        return;
    };
    let Some(writable_hwm) = extract_high_water_mark(scope, &writable_strategy, 1.0) else {
        return;
    };
    let Some((start_resolver, start_promise)) = new_promise_pair(scope) else {
        return;
    };
    let stream = v8::Local::new(scope, args.this());
    let Some(controller) = init_transform_stream(
        scope,
        stream,
        transformer.into(),
        start_promise,
        writable_hwm,
        writable_strategy.size,
        readable_hwm,
        readable_strategy.size,
        transform_fn,
        flush_fn,
        cancel_fn,
    ) else {
        return;
    };
    let start_result: v8::Local<'_, v8::Value> = if let Some(func) = start_fn {
        let Some(ret) = func.call(scope, transformer.into(), &[controller.into()]) else {
            return;
        };
        ret
    } else {
        v8::undefined(scope).into()
    };
    resolve_record(scope, start_resolver, start_result);
}

fn ts_get_readable(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::TransformStream,
        "Illegal invocation",
    ) else {
        return;
    };
    if let Some(readable) = get_opt_field(scope, stream, TS_READABLE) {
        rv.set(readable);
    }
}

fn ts_get_writable(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(stream) = require_brand(
        scope,
        args.this().into(),
        Brand::TransformStream,
        "Illegal invocation",
    ) else {
        return;
    };
    if let Some(writable) = get_opt_field(scope, stream, TS_WRITABLE) {
        rv.set(writable);
    }
}

fn construct_illegal_controller(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn tctrl_get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::TransformStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    let Some(stream) = get_opt_obj(scope, controller, TCTRL_STREAM) else {
        rv.set_null();
        return;
    };
    let Some(readable) = get_opt_obj(scope, stream, TS_READABLE) else {
        rv.set_null();
        return;
    };
    let Some(rctrl) = rs_controller(scope, readable) else {
        rv.set_null();
        return;
    };
    match rs_get_desired_size(scope, rctrl) {
        Some(v) => rv.set_double(v),
        None => rv.set_null(),
    }
}

fn tctrl_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::TransformStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    let _ = tctrl_enqueue_impl(scope, controller, args.get(0));
}

fn tctrl_error(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::TransformStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    if let Some(stream) = get_opt_obj(scope, controller, TCTRL_STREAM) {
        transform_error(scope, stream, args.get(0));
    }
}

fn tctrl_terminate(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::TransformStreamDefaultController,
        "Illegal invocation",
    ) else {
        return;
    };
    tctrl_terminate_impl(scope, controller);
}
