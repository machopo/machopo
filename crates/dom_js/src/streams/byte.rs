//! Readable Byte Streams (`ReadableByteStreamController`,
//! `ReadableStreamBYOBReader`, `ReadableStreamBYOBRequest`) and
//! `ReadableByteStreamTee` (WHATWG Streams Standard §4.3.10 & §4.5–§4.7,
//! corresponding to Chromium's `readable_byte_stream_controller.cc`,
//! `readable_stream_byob_reader.cc`, and `readable_stream_byob_request.cc`).
//!
//! Buffer ownership transitions reuse V8's zero-copy `BackingStore` transfer
//! (`get_backing_store()` -> `detach(None)` ->
//! `v8::ArrayBuffer::with_backing_store()`) and `bindings::buffer` safe
//! helpers for classification and byte copies.

use super::common::{
    Brand, InterfaceId, REALM_ARRAY_BUFFER_CTOR, REALM_FLOAT16_ARRAY_CTOR, base_interface_template,
    clear_field, convert_enforce_range_u64, create_iter_result, define_getter, define_method,
    ensure_realm_record, fifo_clear, fifo_is_empty, fifo_len, fifo_peek, fifo_pop, fifo_push,
    get_bool, get_f64, get_field, get_i32, get_opt_field, get_opt_obj, has_brand, make_closure,
    new_branded_instance, new_fifo, new_promise_pair, new_record, promise_rejected_with,
    promise_resolve, promise_resolved_undefined, range_error, reject_record, reject_stored,
    relevant_context, require_brand, resolve_record, resolve_stored, set_array_index, set_bool,
    set_brand, set_f64, set_field, set_i32, throw_range_error, throw_type_error, type_error,
    upon_promise, upon_rejection,
};
use super::readable::{
    READ_REQ_BYTE_TEE, READER_CLOSED_PROMISE, READER_FIELDS, READER_READ_REQUESTS, READER_STREAM,
    RS_FIELDS, STATE_CLOSED, STATE_ERRORED, STATE_READABLE, acquire_default_reader,
    add_read_request, default_reader_read, default_reader_release, fulfill_read_request,
    get_num_read_requests, initialize_readable_stream, is_readable_stream_locked,
    make_read_request, readable_stream_cancel, readable_stream_close, readable_stream_error,
    reader_generic_cancel, reader_generic_initialize, reader_generic_release, rs_controller,
    rs_reader, rs_set_controller, rs_set_disturbed, rs_state, rs_stored_error,
    run_read_request_chunk, run_read_request_error, shift_read_request,
};
use crate::templates::string as v8_str;

// --- ReadableByteStreamController internal slots ---
const BCTRL_STREAM: usize = 0;
const BCTRL_STARTED: usize = 1;
const BCTRL_PULL_ALGO: usize = 2;
const BCTRL_CANCEL_ALGO: usize = 3;
const BCTRL_AUTO_ALLOC_LO: usize = 4;
const BCTRL_AUTO_ALLOC_HI: usize = 5;
const BCTRL_BYOB_REQUEST: usize = 6;
const BCTRL_CLOSE_REQUESTED: usize = 7;
const BCTRL_PULL_AGAIN: usize = 8;
const BCTRL_PULLING: usize = 9;
const BCTRL_PENDING_PULL_INTOS: usize = 10;
const BCTRL_QUEUE: usize = 11;
const BCTRL_QUEUE_TOTAL_SIZE: usize = 12;
const BCTRL_HWM: usize = 13;
const BCTRL_FIELDS: usize = 14;

// --- Tagged byte underlying source algorithm records ---
const BALGO_KIND: usize = 0;
const BALGO_SLOT_1: usize = 1;
const BALGO_SLOT_2: usize = 2;
const BALGO_FIELDS: usize = 3;

const BALGO_JS_METHOD: i32 = 1;
const BALGO_TEE_PULL_1: i32 = 2;
const BALGO_TEE_PULL_2: i32 = 3;
const BALGO_TEE_CANCEL_1: i32 = 4;
const BALGO_TEE_CANCEL_2: i32 = 5;
pub(super) const BALGO_HOST_PULL: i32 = 6;
pub(super) const BALGO_HOST_CANCEL: i32 = 7;

// --- PullIntoDescriptor internal slots ---
const PID_BUFFER: usize = 0;
const PID_BUFFER_BYTE_LENGTH: usize = 1;
const PID_BYTE_OFFSET: usize = 2;
const PID_BYTE_LENGTH: usize = 3;
const PID_BYTES_FILLED: usize = 4;
const PID_MINIMUM_FILL: usize = 5;
const PID_ELEMENT_SIZE: usize = 6;
const PID_VIEW_KIND: usize = 7;
const PID_READER_TYPE: usize = 8;
const PID_REALM_GLOBAL: usize = 9;
const PID_FIELDS: usize = 10;

const READER_TYPE_DEFAULT: i32 = 0;
const READER_TYPE_BYOB: i32 = 1;
const READER_TYPE_NONE: i32 = 2;

// --- ByteQueueEntry internal slots ---
const BQE_BUFFER: usize = 0;
const BQE_BYTE_OFFSET: usize = 1;
const BQE_BYTE_LENGTH: usize = 2;
const BQE_FIELDS: usize = 3;

// --- ReadableStreamBYOBRequest internal slots ---
const BREQ_CONTROLLER: usize = 0;
const BREQ_VIEW: usize = 1;
const BREQ_FIELDS: usize = 2;

// --- ReadIntoRequest internal slots ---
const RIREQ_KIND: usize = 0;
const RIREQ_DATA: usize = 1;
const RIREQ_FIELDS: usize = 2;

const RIREQ_BYOB_READ: i32 = 0;
const RIREQ_BYTE_TEE: i32 = 1;

// --- ReadableByteStreamTee state record ---
const BTEE_STREAM: usize = 0;
const BTEE_READER: usize = 1;
const BTEE_READING: usize = 2;
const BTEE_READ_AGAIN_1: usize = 3;
const BTEE_READ_AGAIN_2: usize = 4;
const BTEE_CANCELED_1: usize = 5;
const BTEE_CANCELED_2: usize = 6;
const BTEE_REASON_1: usize = 7;
const BTEE_REASON_2: usize = 8;
const BTEE_BRANCH_1: usize = 9;
const BTEE_BRANCH_2: usize = 10;
const BTEE_CANCEL_RESOLVER: usize = 11;
const BTEE_CANCEL_PROMISE: usize = 12;
const BTEE_FOR_BRANCH_2: usize = 13;
const BTEE_FIELDS: usize = 14;

// --- Microtask payloads for ReadableByteStreamTee ---
const BTEE_CHUNK_STATE: usize = 0;
const BTEE_CHUNK_VALUE: usize = 1;
const BTEE_CHUNK_FOR_BRANCH_2: usize = 2;
const BTEE_CHUNK_FIELDS: usize = 3;

const BTEE_FWD_STATE: usize = 0;
const BTEE_FWD_READER: usize = 1;
const BTEE_FWD_FIELDS: usize = 2;

// --- ArrayBufferView kind tags ---
const VIEW_UINT8: i32 = 0;
const VIEW_UINT8_CLAMPED: i32 = 1;
const VIEW_INT8: i32 = 2;
const VIEW_UINT16: i32 = 3;
const VIEW_INT16: i32 = 4;
const VIEW_UINT32: i32 = 5;
const VIEW_INT32: i32 = 6;
const VIEW_FLOAT16: i32 = 7;
const VIEW_FLOAT32: i32 = 8;
const VIEW_FLOAT64: i32 = 9;
const VIEW_BIG_UINT64: i32 = 10;
const VIEW_BIG_INT64: i32 = 11;
const VIEW_DATA_VIEW: i32 = 12;

// ============================================================================
// Templates and interface wiring
// ============================================================================

pub(crate) fn make_byte_controller_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "ReadableByteStreamController",
        0,
        BCTRL_FIELDS,
        construct_illegal,
    )
}

pub(crate) fn populate_byte_controller_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "byobRequest", bctrl_get_byob_request);
    define_getter(scope, proto, "desiredSize", bctrl_get_desired_size);
    let _ = define_method(scope, proto, "close", 0, bctrl_close);
    let _ = define_method(scope, proto, "enqueue", 1, bctrl_enqueue);
    let _ = define_method(scope, proto, "error", 0, bctrl_error);
}

pub(crate) fn make_byob_reader_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "ReadableStreamBYOBReader",
        1,
        READER_FIELDS,
        construct_byob_reader,
    )
}

pub(crate) fn populate_byob_reader_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "closed", byob_reader_get_closed);
    let _ = define_method(scope, proto, "cancel", 0, byob_reader_cancel);
    let _ = define_method(scope, proto, "read", 1, byob_reader_read);
    let _ = define_method(scope, proto, "releaseLock", 0, byob_reader_release_lock);
}

pub(crate) fn make_byob_request_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "ReadableStreamBYOBRequest",
        0,
        BREQ_FIELDS,
        construct_illegal,
    )
}

pub(crate) fn populate_byob_request_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "view", breq_get_view);
    let _ = define_method(scope, proto, "respond", 1, breq_respond);
    let _ = define_method(
        scope,
        proto,
        "respondWithNewView",
        1,
        breq_respond_with_new_view,
    );
}

// ============================================================================
// Integer slot, ArrayBuffer transfer, and view construction helpers
// ============================================================================

fn set_usize(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    slot: usize,
    v: usize,
) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "V8 ArrayBuffer lengths are strictly below 2^53 so f64 represents them losslessly"
    )]
    set_f64(scope, obj, slot, v as f64);
}

fn get_usize(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    slot: usize,
) -> usize {
    let raw = get_f64(scope, obj, slot);
    if !raw.is_finite() || raw <= 0.0 {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "values originate from V8 ArrayBuffer lengths strictly below 2^53"
    )]
    (raw as usize)
}

fn store_auto_alloc(scope: &mut v8::PinScope<'_, '_>, ctrl: v8::Local<'_, v8::Object>, size: u64) {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "intentional split of u64 into low and high 32-bit internal-field words"
    )]
    let (lo_u32, hi_u32) = (size as u32, (size >> 32) as u32);
    let lo = i32::from_ne_bytes(lo_u32.to_ne_bytes());
    let hi = i32::from_ne_bytes(hi_u32.to_ne_bytes());
    set_i32(scope, ctrl, BCTRL_AUTO_ALLOC_LO, lo);
    set_i32(scope, ctrl, BCTRL_AUTO_ALLOC_HI, hi);
}

fn load_auto_alloc(
    scope: &mut v8::PinScope<'_, '_>,
    ctrl: v8::Local<'_, v8::Object>,
) -> Option<u64> {
    let lo = u32::from_ne_bytes(get_i32(scope, ctrl, BCTRL_AUTO_ALLOC_LO).to_ne_bytes());
    let hi = u32::from_ne_bytes(get_i32(scope, ctrl, BCTRL_AUTO_ALLOC_HI).to_ne_bytes());
    let value = u64::from(lo) | (u64::from(hi) << 32);
    (value != 0).then_some(value)
}

fn classify_view_type(value: v8::Local<'_, v8::Value>) -> (i32, usize) {
    if value.is_data_view() {
        (VIEW_DATA_VIEW, 1)
    } else if value.is_uint8_array() {
        (VIEW_UINT8, 1)
    } else if value.is_uint8_clamped_array() {
        (VIEW_UINT8_CLAMPED, 1)
    } else if value.is_int8_array() {
        (VIEW_INT8, 1)
    } else if value.is_uint16_array() {
        (VIEW_UINT16, 2)
    } else if value.is_int16_array() {
        (VIEW_INT16, 2)
    } else if value.is_uint32_array() {
        (VIEW_UINT32, 4)
    } else if value.is_int32_array() {
        (VIEW_INT32, 4)
    } else if value.is_float16_array() {
        (VIEW_FLOAT16, 2)
    } else if value.is_float32_array() {
        (VIEW_FLOAT32, 4)
    } else if value.is_float64_array() {
        (VIEW_FLOAT64, 8)
    } else if value.is_big_uint64_array() {
        (VIEW_BIG_UINT64, 8)
    } else {
        (VIEW_BIG_INT64, 8)
    }
}

fn construct_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: i32,
    buffer: v8::Local<'s, v8::ArrayBuffer>,
    byte_offset: usize,
    element_length: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    match kind {
        VIEW_DATA_VIEW => {
            Some(v8::DataView::new(scope, buffer, byte_offset, element_length).into())
        }
        VIEW_UINT8 => {
            v8::Uint8Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_UINT8_CLAMPED => {
            v8::Uint8ClampedArray::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_INT8 => v8::Int8Array::new(scope, buffer, byte_offset, element_length).map(Into::into),
        VIEW_UINT16 => {
            v8::Uint16Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_INT16 => {
            v8::Int16Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_UINT32 => {
            v8::Uint32Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_INT32 => {
            v8::Int32Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_FLOAT16 => construct_float16_array(scope, buffer, byte_offset, element_length),
        VIEW_FLOAT32 => {
            v8::Float32Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_FLOAT64 => {
            v8::Float64Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_BIG_UINT64 => {
            v8::BigUint64Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        VIEW_BIG_INT64 => {
            v8::BigInt64Array::new(scope, buffer, byte_offset, element_length).map(Into::into)
        }
        _ => None,
    }
}

/// Constructs a `Float16Array` through the realm's snapshotted intrinsic
/// constructor because `rusty_v8` exposes `TryFrom<Value>` without the reverse
/// `From<Local<Float16Array>> for Local<Value>` upcast.
fn construct_float16_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffer: v8::Local<'s, v8::ArrayBuffer>,
    byte_offset: usize,
    element_length: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    let realm = ensure_realm_record(scope)?;
    let ctor_val = get_opt_field(scope, realm, REALM_FLOAT16_ARRAY_CTOR)?;
    let ctor = v8::Local::<v8::Function>::try_from(ctor_val).ok()?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "V8 ArrayBuffer offsets and lengths are strictly below 2^53"
    )]
    let (offset_arg, len_arg) = (
        v8::Number::new(scope, byte_offset as f64).into(),
        v8::Number::new(scope, element_length as f64).into(),
    );
    ctor.new_instance(scope, &[buffer.into(), offset_arg, len_arg])
        .map(Into::into)
}

/// Allocates a new `ArrayBuffer` through the realm's snapshotted intrinsic
/// `%ArrayBuffer%` so huge requests throw `RangeError` instead of aborting V8.
fn allocate_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    byte_length: u64,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    let realm = ensure_realm_record(scope)?;
    let ctor_val = get_opt_field(scope, realm, REALM_ARRAY_BUFFER_CTOR)?;
    let ctor = v8::Local::<v8::Function>::try_from(ctor_val).ok()?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "values above 2^53 still exceed V8's ArrayBuffer limit and cleanly throw RangeError"
    )]
    let arg: v8::Local<'_, v8::Value> = v8::Number::new(scope, byte_length as f64).into();
    let instance = ctor.new_instance(scope, &[arg])?;
    v8::Local::<v8::ArrayBuffer>::try_from(v8::Local::<v8::Value>::from(instance)).ok()
}

/// Validates WebIDL `ArrayBufferView` conversion (neither `[AllowShared]` nor
/// `[AllowResizable]`), throwing `TypeError` on failure.
fn convert_array_buffer_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'_, v8::Value>,
    context_msg: &str,
) -> Option<v8::Local<'s, v8::ArrayBufferView>> {
    let value = v8::Local::new(scope, value);
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
        throw_type_error(
            scope,
            &format!("{context_msg}: value is not of type 'ArrayBufferView'."),
        );
        return None;
    };
    let kind = bindings::classify_view(scope, &view);
    if kind.shared {
        throw_type_error(
            scope,
            &format!("{context_msg}: the provided ArrayBufferView value must not be shared."),
        );
        return None;
    }
    if kind.resizable {
        throw_type_error(
            scope,
            &format!("{context_msg}: the provided ArrayBufferView value must not be resizable."),
        );
        return None;
    }
    Some(view)
}

/// Zero-copy `TransferArrayBuffer` (ECMA-262 / WHATWG Streams): rejects
/// detached or non-detachable (e.g. WebAssembly memory) buffers with
/// `TypeError`.
fn transfer_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffer: v8::Local<'_, v8::ArrayBuffer>,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    let kind = bindings::classify_array_buffer(buffer);
    if kind.detached {
        throw_type_error(scope, "Cannot transfer a detached ArrayBuffer.");
        return None;
    }
    if !buffer.is_detachable() {
        throw_type_error(scope, "Cannot transfer a non-detachable ArrayBuffer.");
        return None;
    }
    let store = buffer.get_backing_store();
    buffer.detach(None);
    Some(v8::ArrayBuffer::with_backing_store(scope, &store))
}

fn copy_ab_bytes(
    src: v8::Local<'_, v8::ArrayBuffer>,
    src_offset: usize,
    dst: v8::Local<'_, v8::ArrayBuffer>,
    dst_offset: usize,
    len: usize,
) -> bool {
    if len == 0 {
        return true;
    }
    let src_store = src.get_backing_store();
    let Some(bytes) = bindings::copy_backing_store_bytes(&src_store, src_offset, len) else {
        return false;
    };
    let dst_store = dst.get_backing_store();
    bindings::write_backing_store_bytes(&dst_store, dst_offset, &bytes)
}

/// WHATWG Streams `CloneAsUint8Array(O)`.
fn clone_as_uint8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    view: v8::Local<'_, v8::ArrayBufferView>,
) -> Option<v8::Local<'s, v8::ArrayBufferView>> {
    let byte_offset = view.byte_offset();
    let byte_length = view.byte_length();
    let src_buf = view.buffer(scope)?;
    let byte_len_u64 = u64::try_from(byte_length).unwrap_or(u64::MAX);
    let clone_buf = allocate_array_buffer(scope, byte_len_u64)?;
    if !copy_ab_bytes(src_buf, byte_offset, clone_buf, 0, byte_length) {
        throw_range_error(scope, "Failed to copy ArrayBuffer bytes.");
        return None;
    }
    let cloned = v8::Uint8Array::new(scope, clone_buf, 0, byte_length)?;
    Some(cloned.into())
}

fn has_default_reader(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) -> bool {
    rs_reader(scope, stream)
        .is_some_and(|r| has_brand(scope, r.into(), Brand::ReadableStreamDefaultReader))
}

fn has_byob_reader(scope: &mut v8::PinScope<'_, '_>, stream: v8::Local<'_, v8::Object>) -> bool {
    rs_reader(scope, stream)
        .is_some_and(|r| has_brand(scope, r.into(), Brand::ReadableStreamBYOBReader))
}

fn get_num_read_into_requests(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> usize {
    let Some(reader) = rs_reader(scope, stream) else {
        return 0;
    };
    if !has_brand(scope, reader.into(), Brand::ReadableStreamBYOBReader) {
        return 0;
    }
    get_opt_obj(scope, reader, READER_READ_REQUESTS).map_or(0, |q| fifo_len(scope, q))
}

fn add_read_into_request(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    request: v8::Local<'_, v8::Object>,
) {
    if let Some(queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) {
        fifo_push(scope, queue, request.into());
    }
}

fn make_read_into_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: i32,
    data: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let req = new_record(scope, RIREQ_FIELDS)?;
    set_i32(scope, req, RIREQ_KIND, kind);
    set_field(req, RIREQ_DATA, data);
    Some(req)
}

fn run_read_into_request_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    req: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    let data = get_field(scope, req, RIREQ_DATA);
    match get_i32(scope, req, RIREQ_KIND) {
        RIREQ_BYOB_READ => {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(data) {
                let result = create_iter_result(scope, chunk, false);
                resolve_record(scope, resolver, result);
            }
        }
        RIREQ_BYTE_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                byte_tee_byob_chunk(scope, tee_state, chunk);
            }
        }
        _ => {}
    }
}

fn run_read_into_request_close(
    scope: &mut v8::PinScope<'_, '_>,
    req: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    let data = get_field(scope, req, RIREQ_DATA);
    match get_i32(scope, req, RIREQ_KIND) {
        RIREQ_BYOB_READ => {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(data) {
                let result = create_iter_result(scope, chunk, true);
                resolve_record(scope, resolver, result);
            }
        }
        RIREQ_BYTE_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                byte_tee_byob_close(scope, tee_state, chunk);
            }
        }
        _ => {}
    }
}

fn run_read_into_request_error(
    scope: &mut v8::PinScope<'_, '_>,
    req: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let data = get_field(scope, req, RIREQ_DATA);
    match get_i32(scope, req, RIREQ_KIND) {
        RIREQ_BYOB_READ => {
            if let Ok(resolver) = v8::Local::<v8::Object>::try_from(data) {
                reject_record(scope, resolver, error);
            }
        }
        RIREQ_BYTE_TEE => {
            if let Ok(tee_state) = v8::Local::<v8::Object>::try_from(data) {
                set_bool(scope, tee_state, BTEE_READING, false);
            }
        }
        _ => {}
    }
}

fn fulfill_read_into_request(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
    done: bool,
) {
    let Some(reader) = rs_reader(scope, stream) else {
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
        run_read_into_request_close(scope, req, chunk);
    } else {
        run_read_into_request_chunk(scope, req, chunk);
    }
}

pub(crate) fn error_read_into_requests(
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
            run_read_into_request_error(scope, req, error);
        }
    }
}

pub(crate) fn close_read_into_requests_with_undefined(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
) {
    let Some(old_queue) = get_opt_obj(scope, reader, READER_READ_REQUESTS) else {
        return;
    };
    if let Some(fresh) = new_fifo(scope) {
        set_field(reader, READER_READ_REQUESTS, fresh.into());
    }
    let undef = v8::undefined(scope).into();
    while let Some(req_val) = fifo_pop(scope, old_queue) {
        if let Ok(req) = v8::Local::<v8::Object>::try_from(req_val) {
            run_read_into_request_close(scope, req, undef);
        }
    }
}

// ============================================================================
// Underlying byte source algorithm wrappers
// ============================================================================

fn make_byte_js_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this_obj: v8::Local<'_, v8::Object>,
    func: v8::Local<'_, v8::Function>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rec = new_record(scope, BALGO_FIELDS)?;
    set_i32(scope, rec, BALGO_KIND, BALGO_JS_METHOD);
    set_field(rec, BALGO_SLOT_1, this_obj.into());
    set_field(rec, BALGO_SLOT_2, func.into());
    Some(rec.into())
}

pub(super) fn make_byte_tagged_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: i32,
    state: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rec = new_record(scope, BALGO_FIELDS)?;
    set_i32(scope, rec, BALGO_KIND, kind);
    set_field(rec, BALGO_SLOT_1, state.into());
    Some(rec.into())
}

fn invoke_byte_pull_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'_, v8::Value>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, BALGO_KIND) {
        BALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, BALGO_SLOT_1);
            let func_val = get_field(scope, rec, BALGO_SLOT_2);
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
        BALGO_TEE_PULL_1 => {
            let state = get_opt_obj(scope, rec, BALGO_SLOT_1)?;
            byte_tee_pull(scope, state, false)
        }
        BALGO_TEE_PULL_2 => {
            let state = get_opt_obj(scope, rec, BALGO_SLOT_1)?;
            byte_tee_pull(scope, state, true)
        }
        BALGO_HOST_PULL => {
            let state = get_opt_obj(scope, rec, BALGO_SLOT_1)?;
            super::source::host_stream_pull(scope, state, controller)
        }
        _ => promise_resolved_undefined(scope),
    }
}

fn invoke_byte_cancel_algo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algo_val: v8::Local<'_, v8::Value>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reason = v8::Local::new(scope, reason);
    let Ok(rec) = v8::Local::<v8::Object>::try_from(algo_val) else {
        return promise_resolved_undefined(scope);
    };
    match get_i32(scope, rec, BALGO_KIND) {
        BALGO_JS_METHOD => {
            let this_obj = get_field(scope, rec, BALGO_SLOT_1);
            let func_val = get_field(scope, rec, BALGO_SLOT_2);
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
        BALGO_TEE_CANCEL_1 => {
            let state = get_opt_obj(scope, rec, BALGO_SLOT_1)?;
            byte_tee_cancel(scope, state, true, reason)
        }
        BALGO_TEE_CANCEL_2 => {
            let state = get_opt_obj(scope, rec, BALGO_SLOT_1)?;
            byte_tee_cancel(scope, state, false, reason)
        }
        BALGO_HOST_CANCEL => {
            let state = get_opt_obj(scope, rec, BALGO_SLOT_1)?;
            super::source::host_stream_cancel(scope, state)
        }
        _ => promise_resolved_undefined(scope),
    }
}

// ============================================================================
// ReadableByteStreamController setup and abstract operations (§4.7)
// ============================================================================

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors WHATWG Streams SetUpReadableByteStreamControllerFromUnderlyingSource directly"
)]
pub(crate) fn set_up_byte_controller_from_source(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    underlying_source: v8::Local<'_, v8::Object>,
    start_fn: Option<v8::Local<'_, v8::Function>>,
    pull_fn: Option<v8::Local<'_, v8::Function>>,
    cancel_fn: Option<v8::Local<'_, v8::Function>>,
    hwm: f64,
    auto_allocate_chunk_size: Option<u64>,
) -> Option<()> {
    if auto_allocate_chunk_size == Some(0) {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStream': autoAllocateChunkSize cannot be 0.",
        );
        return None;
    }
    let pull_algo = match pull_fn {
        Some(f) => make_byte_js_algo(scope, underlying_source, f)?,
        None => v8::undefined(scope).into(),
    };
    let cancel_algo = match cancel_fn {
        Some(f) => make_byte_js_algo(scope, underlying_source, f)?,
        None => v8::undefined(scope).into(),
    };
    let controller = new_branded_instance(
        scope,
        InterfaceId::ReadableByteStreamController,
        Brand::ReadableByteStreamController,
        BCTRL_FIELDS,
    )?;
    set_up_byte_controller(
        scope,
        stream,
        controller,
        start_fn.map(|_| underlying_source),
        start_fn,
        pull_algo,
        cancel_algo,
        hwm,
        auto_allocate_chunk_size,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors WHATWG Streams SetUpReadableByteStreamController directly"
)]
fn set_up_byte_controller(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    controller: v8::Local<'_, v8::Object>,
    start_this: Option<v8::Local<'_, v8::Object>>,
    start_fn: Option<v8::Local<'_, v8::Function>>,
    pull_algo: v8::Local<'_, v8::Value>,
    cancel_algo: v8::Local<'_, v8::Value>,
    hwm: f64,
    auto_allocate_chunk_size: Option<u64>,
) -> Option<()> {
    set_field(controller, BCTRL_STREAM, stream.into());
    set_bool(scope, controller, BCTRL_PULL_AGAIN, false);
    set_bool(scope, controller, BCTRL_PULLING, false);
    clear_field(scope, controller, BCTRL_BYOB_REQUEST);
    let queue = new_fifo(scope)?;
    set_field(controller, BCTRL_QUEUE, queue.into());
    set_f64(scope, controller, BCTRL_QUEUE_TOTAL_SIZE, 0.0);
    set_bool(scope, controller, BCTRL_CLOSE_REQUESTED, false);
    set_bool(scope, controller, BCTRL_STARTED, false);
    set_f64(scope, controller, BCTRL_HWM, hwm);
    set_field(controller, BCTRL_PULL_ALGO, pull_algo);
    set_field(controller, BCTRL_CANCEL_ALGO, cancel_algo);
    let pending = new_fifo(scope)?;
    set_field(controller, BCTRL_PENDING_PULL_INTOS, pending.into());
    store_auto_alloc(scope, controller, auto_allocate_chunk_size.unwrap_or(0));
    rs_set_controller(stream, controller);

    let start_result: v8::Local<'_, v8::Value> =
        if let (Some(this_obj), Some(func)) = (start_this, start_fn) {
            let arg: v8::Local<'_, v8::Value> = controller.into();
            func.call(scope, this_obj.into(), &[arg])?
        } else {
            v8::undefined(scope).into()
        };
    let start_promise = promise_resolve(scope, start_result)?;
    let on_ok = make_closure(scope, controller.into(), bctrl_start_fulfilled_cb)?;
    let on_err = make_closure(scope, controller.into(), bctrl_start_rejected_cb)?;
    upon_promise(scope, start_promise, on_ok, on_err);
    Some(())
}

pub(super) fn create_byte_stream_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pull_algo: v8::Local<'_, v8::Value>,
    cancel_algo: v8::Local<'_, v8::Value>,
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
        InterfaceId::ReadableByteStreamController,
        Brand::ReadableByteStreamController,
        BCTRL_FIELDS,
    )?;
    set_up_byte_controller(
        scope,
        stream,
        controller,
        None,
        None,
        pull_algo,
        cancel_algo,
        0.0,
        None,
    )?;
    Some(stream)
}

fn bctrl_start_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    set_bool(scope, controller, BCTRL_STARTED, true);
    set_bool(scope, controller, BCTRL_PULLING, false);
    set_bool(scope, controller, BCTRL_PULL_AGAIN, false);
    call_pull_if_needed(scope, controller);
}

fn bctrl_start_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    byte_controller_error(scope, controller, args.get(0));
}

fn clear_algorithms(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    clear_field(scope, controller, BCTRL_PULL_ALGO);
    clear_field(scope, controller, BCTRL_CANCEL_ALGO);
}

fn reset_byte_queue(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    if let Some(queue) = get_opt_obj(scope, controller, BCTRL_QUEUE) {
        fifo_clear(scope, queue);
    }
    set_f64(scope, controller, BCTRL_QUEUE_TOTAL_SIZE, 0.0);
}

fn queue_total_size(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> usize {
    get_usize(scope, controller, BCTRL_QUEUE_TOTAL_SIZE)
}

fn set_queue_total_size(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    total: usize,
) {
    set_usize(scope, controller, BCTRL_QUEUE_TOTAL_SIZE, total);
}

fn invalidate_byob_request(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) {
    if let Some(req) = get_opt_obj(scope, controller, BCTRL_BYOB_REQUEST) {
        clear_field(scope, req, BREQ_CONTROLLER);
        clear_field(scope, req, BREQ_VIEW);
        clear_field(scope, controller, BCTRL_BYOB_REQUEST);
    }
}

fn clear_pending_pull_intos(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) {
    invalidate_byob_request(scope, controller);
    if let Some(pending) = get_opt_obj(scope, controller, BCTRL_PENDING_PULL_INTOS) {
        fifo_clear(scope, pending);
    }
}

fn peek_pending_pull_into<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let pending = get_opt_obj(scope, controller, BCTRL_PENDING_PULL_INTOS)?;
    let val = fifo_peek(scope, pending)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

fn shift_pending_pull_into<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let pending = get_opt_obj(scope, controller, BCTRL_PENDING_PULL_INTOS)?;
    let val = fifo_pop(scope, pending)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

fn push_pending_pull_into(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    desc: v8::Local<'_, v8::Object>,
) {
    if let Some(pending) = get_opt_obj(scope, controller, BCTRL_PENDING_PULL_INTOS) {
        fifo_push(scope, pending, desc.into());
    }
}

fn pending_pull_intos_empty(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> bool {
    get_opt_obj(scope, controller, BCTRL_PENDING_PULL_INTOS).is_none_or(|p| fifo_is_empty(scope, p))
}

fn pid_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    desc: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    v8::Local::<v8::ArrayBuffer>::try_from(get_field(scope, desc, PID_BUFFER)).ok()
}

fn pid_element_size(scope: &mut v8::PinScope<'_, '_>, desc: v8::Local<'_, v8::Object>) -> usize {
    usize::try_from(get_i32(scope, desc, PID_ELEMENT_SIZE))
        .unwrap_or(1)
        .max(1)
}

#[expect(
    clippy::too_many_arguments,
    reason = "initializes every field of WHATWG Streams pull-into descriptor"
)]
fn new_pull_into_descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffer: v8::Local<'_, v8::ArrayBuffer>,
    buffer_byte_length: usize,
    byte_offset: usize,
    byte_length: usize,
    minimum_fill: usize,
    element_size: usize,
    view_kind: i32,
    reader_type: i32,
    realm_global: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let desc = new_record(scope, PID_FIELDS)?;
    set_field(desc, PID_BUFFER, buffer.into());
    set_usize(scope, desc, PID_BUFFER_BYTE_LENGTH, buffer_byte_length);
    set_usize(scope, desc, PID_BYTE_OFFSET, byte_offset);
    set_usize(scope, desc, PID_BYTE_LENGTH, byte_length);
    set_usize(scope, desc, PID_BYTES_FILLED, 0);
    set_usize(scope, desc, PID_MINIMUM_FILL, minimum_fill);
    set_i32(
        scope,
        desc,
        PID_ELEMENT_SIZE,
        i32::try_from(element_size).unwrap_or(1),
    );
    set_i32(scope, desc, PID_VIEW_KIND, view_kind);
    set_i32(scope, desc, PID_READER_TYPE, reader_type);
    set_field(desc, PID_REALM_GLOBAL, realm_global.into());
    Some(desc)
}

fn get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<f64> {
    let stream = get_opt_obj(scope, controller, BCTRL_STREAM)?;
    match rs_state(scope, stream) {
        STATE_ERRORED => None,
        STATE_CLOSED => Some(0.0),
        _ => Some(
            get_f64(scope, controller, BCTRL_HWM)
                - get_f64(scope, controller, BCTRL_QUEUE_TOTAL_SIZE),
        ),
    }
}

fn should_call_pull(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> bool {
    let Some(stream) = get_opt_obj(scope, controller, BCTRL_STREAM) else {
        return false;
    };
    if rs_state(scope, stream) != STATE_READABLE
        || get_bool(scope, controller, BCTRL_CLOSE_REQUESTED)
        || !get_bool(scope, controller, BCTRL_STARTED)
    {
        return false;
    }
    if has_default_reader(scope, stream) && get_num_read_requests(scope, stream) > 0 {
        return true;
    }
    if has_byob_reader(scope, stream) && get_num_read_into_requests(scope, stream) > 0 {
        return true;
    }
    get_desired_size(scope, controller).is_some_and(|ds| ds > 0.0)
}

fn call_pull_if_needed(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    if !should_call_pull(scope, controller) {
        return;
    }
    if get_bool(scope, controller, BCTRL_PULLING) {
        set_bool(scope, controller, BCTRL_PULL_AGAIN, true);
        return;
    }
    set_bool(scope, controller, BCTRL_PULLING, true);
    let algo = get_field(scope, controller, BCTRL_PULL_ALGO);
    let Some(pull_promise) = invoke_byte_pull_algo(scope, algo, controller) else {
        return;
    };
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, controller.into(), bctrl_pull_fulfilled_cb),
        make_closure(scope, controller.into(), bctrl_pull_rejected_cb),
    ) {
        upon_promise(scope, pull_promise, on_ok, on_err);
    }
}

fn bctrl_pull_fulfilled_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    set_bool(scope, controller, BCTRL_PULLING, false);
    if get_bool(scope, controller, BCTRL_PULL_AGAIN) {
        set_bool(scope, controller, BCTRL_PULL_AGAIN, false);
        call_pull_if_needed(scope, controller);
    }
}

fn bctrl_pull_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    byte_controller_error(scope, controller, args.get(0));
}

pub(super) fn byte_controller_pending_byob_len(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<usize> {
    let first = peek_pending_pull_into(scope, controller)?;
    let bytes_filled = get_usize(scope, first, PID_BYTES_FILLED);
    let byte_length = get_usize(scope, first, PID_BYTE_LENGTH);
    Some(byte_length.saturating_sub(bytes_filled))
}

pub(super) fn byob_request_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::ArrayBufferView>> {
    let view_val = get_field(scope, req, BREQ_VIEW);
    v8::Local::<v8::ArrayBufferView>::try_from(view_val).ok()
}

pub(super) fn byte_controller_get_byob_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_opt_obj(scope, controller, BCTRL_BYOB_REQUEST) {
        return Some(existing);
    }
    let first = peek_pending_pull_into(scope, controller)?;
    let buffer = pid_buffer(scope, first)?;
    let byte_offset = get_usize(scope, first, PID_BYTE_OFFSET);
    let bytes_filled = get_usize(scope, first, PID_BYTES_FILLED);
    let byte_length = get_usize(scope, first, PID_BYTE_LENGTH);
    let view_offset = byte_offset.checked_add(bytes_filled)?;
    let view_len = byte_length.checked_sub(bytes_filled)?;
    let view = v8::Uint8Array::new(scope, buffer, view_offset, view_len)?;
    let req = new_branded_instance(
        scope,
        InterfaceId::ReadableStreamBYOBRequest,
        Brand::ReadableStreamBYOBRequest,
        BREQ_FIELDS,
    )?;
    set_field(req, BREQ_CONTROLLER, controller.into());
    set_field(req, BREQ_VIEW, view.into());
    set_field(controller, BCTRL_BYOB_REQUEST, req.into());
    Some(req)
}

fn enqueue_chunk_to_queue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    buffer: v8::Local<'_, v8::ArrayBuffer>,
    byte_offset: usize,
    byte_length: usize,
) {
    let Some(queue) = get_opt_obj(scope, controller, BCTRL_QUEUE) else {
        return;
    };
    let Some(entry) = new_record(scope, BQE_FIELDS) else {
        return;
    };
    set_field(entry, BQE_BUFFER, buffer.into());
    set_usize(scope, entry, BQE_BYTE_OFFSET, byte_offset);
    set_usize(scope, entry, BQE_BYTE_LENGTH, byte_length);
    fifo_push(scope, queue, entry.into());
    let total = queue_total_size(scope, controller).saturating_add(byte_length);
    set_queue_total_size(scope, controller, total);
}

fn enqueue_cloned_chunk_to_queue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    buffer: v8::Local<'_, v8::ArrayBuffer>,
    byte_offset: usize,
    byte_length: usize,
) -> Option<()> {
    let byte_len_u64 = u64::try_from(byte_length).unwrap_or(u64::MAX);
    let clone = {
        v8::tc_scope!(let tc, scope);
        match allocate_array_buffer(tc, byte_len_u64) {
            Some(buf) => buf,
            None => {
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                byte_controller_error(tc, controller, exc);
                tc.rethrow();
                return None;
            }
        }
    };
    let clone = v8::Local::new(scope, clone);
    if !copy_ab_bytes(buffer, byte_offset, clone, 0, byte_length) {
        let err = range_error(scope, "Failed to copy ArrayBuffer bytes.");
        byte_controller_error(scope, controller, err);
        scope.throw_exception(err);
        return None;
    }
    enqueue_chunk_to_queue(scope, controller, clone, 0, byte_length);
    Some(())
}

fn enqueue_detached_pull_into_to_queue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    first: v8::Local<'_, v8::Object>,
) -> Option<()> {
    let bytes_filled = get_usize(scope, first, PID_BYTES_FILLED);
    if bytes_filled > 0 {
        let buffer = pid_buffer(scope, first)?;
        let byte_offset = get_usize(scope, first, PID_BYTE_OFFSET);
        enqueue_cloned_chunk_to_queue(scope, controller, buffer, byte_offset, bytes_filled)?;
    }
    let _ = shift_pending_pull_into(scope, controller);
    Some(())
}

fn fill_head_pull_into_descriptor(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    size: usize,
    desc: v8::Local<'_, v8::Object>,
) {
    debug_assert!(get_opt_obj(scope, controller, BCTRL_BYOB_REQUEST).is_none());
    let filled = get_usize(scope, desc, PID_BYTES_FILLED).saturating_add(size);
    set_usize(scope, desc, PID_BYTES_FILLED, filled);
}

fn fill_pull_into_descriptor_from_queue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    desc: v8::Local<'_, v8::Object>,
) -> bool {
    let total_size = queue_total_size(scope, controller);
    let byte_length = get_usize(scope, desc, PID_BYTE_LENGTH);
    let bytes_filled = get_usize(scope, desc, PID_BYTES_FILLED);
    let byte_offset = get_usize(scope, desc, PID_BYTE_OFFSET);
    let minimum_fill = get_usize(scope, desc, PID_MINIMUM_FILL);
    let element_size = pid_element_size(scope, desc);
    let Some(dst_buf) = pid_buffer(scope, desc) else {
        return false;
    };
    let max_bytes_to_copy = total_size.min(byte_length.saturating_sub(bytes_filled));
    let max_bytes_filled = bytes_filled.saturating_add(max_bytes_to_copy);
    let remainder_bytes = max_bytes_filled.checked_rem(element_size).unwrap_or(0);
    let max_aligned_bytes = max_bytes_filled.saturating_sub(remainder_bytes);
    let (mut remaining, ready) = if max_aligned_bytes >= minimum_fill {
        (max_aligned_bytes.saturating_sub(bytes_filled), true)
    } else {
        (max_bytes_to_copy, false)
    };
    let Some(queue) = get_opt_obj(scope, controller, BCTRL_QUEUE) else {
        return false;
    };
    while remaining > 0 {
        let Some(head_val) = fifo_peek(scope, queue) else {
            break;
        };
        let Ok(head) = v8::Local::<v8::Object>::try_from(head_val) else {
            break;
        };
        let Ok(src_buf) =
            v8::Local::<v8::ArrayBuffer>::try_from(get_field(scope, head, BQE_BUFFER))
        else {
            break;
        };
        let head_offset = get_usize(scope, head, BQE_BYTE_OFFSET);
        let head_len = get_usize(scope, head, BQE_BYTE_LENGTH);
        let bytes_to_copy = remaining.min(head_len);
        let cur_filled = get_usize(scope, desc, PID_BYTES_FILLED);
        let dest_start = byte_offset.saturating_add(cur_filled);
        let _ = copy_ab_bytes(src_buf, head_offset, dst_buf, dest_start, bytes_to_copy);
        if head_len == bytes_to_copy {
            let _ = fifo_pop(scope, queue);
        } else {
            set_usize(
                scope,
                head,
                BQE_BYTE_OFFSET,
                head_offset.saturating_add(bytes_to_copy),
            );
            set_usize(
                scope,
                head,
                BQE_BYTE_LENGTH,
                head_len.saturating_sub(bytes_to_copy),
            );
        }
        let next_total = queue_total_size(scope, controller).saturating_sub(bytes_to_copy);
        set_queue_total_size(scope, controller, next_total);
        fill_head_pull_into_descriptor(scope, controller, bytes_to_copy, desc);
        remaining = remaining.saturating_sub(bytes_to_copy);
    }
    ready
}

fn process_pull_into_descriptors_using_queue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    debug_assert!(!get_bool(scope, controller, BCTRL_CLOSE_REQUESTED));
    let filled = new_fifo(scope)?;
    let queue = get_opt_obj(scope, controller, BCTRL_QUEUE)?;
    while !fifo_is_empty(scope, queue) {
        let Some(desc) = peek_pending_pull_into(scope, controller) else {
            break;
        };
        if fill_pull_into_descriptor_from_queue(scope, controller, desc) {
            let _ = shift_pending_pull_into(scope, controller);
            fifo_push(scope, filled, desc.into());
        } else {
            break;
        }
    }
    Some(filled)
}

fn commit_filled_descriptors(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    filled: v8::Local<'_, v8::Object>,
) {
    while let Some(desc_val) = fifo_pop(scope, filled) {
        if let Ok(desc) = v8::Local::<v8::Object>::try_from(desc_val) {
            commit_pull_into_descriptor(scope, stream, desc);
        }
    }
}

fn convert_pull_into_descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    desc: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let bytes_filled = get_usize(scope, desc, PID_BYTES_FILLED);
    let element_size = pid_element_size(scope, desc);
    let byte_offset = get_usize(scope, desc, PID_BYTE_OFFSET);
    let view_kind = get_i32(scope, desc, PID_VIEW_KIND);
    let buffer = pid_buffer(scope, desc)?;
    let realm_global = get_opt_obj(scope, desc, PID_REALM_GLOBAL)?;
    let ctx = relevant_context(scope, realm_global);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let transferred = transfer_array_buffer(cs, buffer)?;
    let element_len = bytes_filled.checked_div(element_size).unwrap_or(0);
    construct_view(cs, view_kind, transferred, byte_offset, element_len)
}

fn commit_pull_into_descriptor(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    desc: v8::Local<'_, v8::Object>,
) {
    let done = rs_state(scope, stream) == STATE_CLOSED;
    let Some(filled_view) = convert_pull_into_descriptor(scope, desc) else {
        return;
    };
    if get_i32(scope, desc, PID_READER_TYPE) == READER_TYPE_DEFAULT {
        fulfill_read_request(scope, stream, filled_view, done);
    } else {
        fulfill_read_into_request(scope, stream, filled_view, done);
    }
}

fn handle_queue_drain(scope: &mut v8::PinScope<'_, '_>, controller: v8::Local<'_, v8::Object>) {
    let Some(stream) = get_opt_obj(scope, controller, BCTRL_STREAM) else {
        return;
    };
    if queue_total_size(scope, controller) == 0
        && get_bool(scope, controller, BCTRL_CLOSE_REQUESTED)
    {
        clear_algorithms(scope, controller);
        readable_stream_close(scope, stream);
    } else {
        call_pull_if_needed(scope, controller);
    }
}

fn fill_read_request_from_queue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    read_request: v8::Local<'_, v8::Object>,
) {
    let Some(queue) = get_opt_obj(scope, controller, BCTRL_QUEUE) else {
        return;
    };
    let Some(entry_val) = fifo_pop(scope, queue) else {
        return;
    };
    let Ok(entry) = v8::Local::<v8::Object>::try_from(entry_val) else {
        return;
    };
    let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(get_field(scope, entry, BQE_BUFFER))
    else {
        return;
    };
    let byte_offset = get_usize(scope, entry, BQE_BYTE_OFFSET);
    let byte_length = get_usize(scope, entry, BQE_BYTE_LENGTH);
    let next_total = queue_total_size(scope, controller).saturating_sub(byte_length);
    set_queue_total_size(scope, controller, next_total);
    handle_queue_drain(scope, controller);
    let Some(view) = v8::Uint8Array::new(scope, buffer, byte_offset, byte_length) else {
        return;
    };
    run_read_request_chunk(scope, read_request, view.into());
}

fn process_read_requests_using_queue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
) {
    while get_num_read_requests(scope, stream) > 0 {
        if queue_total_size(scope, controller) == 0 {
            return;
        }
        let Some(req) = shift_read_request(scope, stream) else {
            return;
        };
        fill_read_request_from_queue(scope, controller, req);
    }
}

pub(super) fn byte_controller_close(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) -> Option<()> {
    let stream = get_opt_obj(scope, controller, BCTRL_STREAM)?;
    if get_bool(scope, controller, BCTRL_CLOSE_REQUESTED)
        || rs_state(scope, stream) != STATE_READABLE
    {
        return Some(());
    }
    if queue_total_size(scope, controller) > 0 {
        set_bool(scope, controller, BCTRL_CLOSE_REQUESTED, true);
        return Some(());
    }
    if let Some(first) = peek_pending_pull_into(scope, controller) {
        let bytes_filled = get_usize(scope, first, PID_BYTES_FILLED);
        let element_size = pid_element_size(scope, first);
        if !bytes_filled.is_multiple_of(element_size) {
            let err = type_error(
                scope,
                "Insufficient bytes to fill elements in the given buffer.",
            );
            byte_controller_error(scope, controller, err);
            scope.throw_exception(err);
            return None;
        }
    }
    clear_algorithms(scope, controller);
    readable_stream_close(scope, stream);
    Some(())
}

pub(super) fn byte_controller_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::ArrayBufferView>,
) -> Option<()> {
    let stream = get_opt_obj(scope, controller, BCTRL_STREAM)?;
    if get_bool(scope, controller, BCTRL_CLOSE_REQUESTED)
        || rs_state(scope, stream) != STATE_READABLE
    {
        return Some(());
    }
    let byte_offset = chunk.byte_offset();
    let byte_length = chunk.byte_length();
    let Some(buffer) = chunk.buffer(scope) else {
        throw_type_error(scope, "Cannot enqueue a view without an ArrayBuffer.");
        return None;
    };
    let transferred_buffer = transfer_array_buffer(scope, buffer)?;
    if let Some(first) = peek_pending_pull_into(scope, controller) {
        let first_buf = pid_buffer(scope, first)?;
        if bindings::classify_array_buffer(first_buf).detached {
            throw_type_error(
                scope,
                "The BYOB request's buffer has been detached and so cannot be used as a response.",
            );
            return None;
        }
        invalidate_byob_request(scope, controller);
        let new_first_buf = transfer_array_buffer(scope, first_buf)?;
        set_field(first, PID_BUFFER, new_first_buf.into());
        if get_i32(scope, first, PID_READER_TYPE) == READER_TYPE_NONE {
            enqueue_detached_pull_into_to_queue(scope, controller, first)?;
        }
    }
    if has_default_reader(scope, stream) {
        process_read_requests_using_queue(scope, controller, stream);
        if get_num_read_requests(scope, stream) == 0 {
            enqueue_chunk_to_queue(
                scope,
                controller,
                transferred_buffer,
                byte_offset,
                byte_length,
            );
        } else {
            if !pending_pull_intos_empty(scope, controller) {
                let _ = shift_pending_pull_into(scope, controller);
            }
            let view = v8::Uint8Array::new(scope, transferred_buffer, byte_offset, byte_length)?;
            fulfill_read_request(scope, stream, view.into(), false);
        }
    } else if has_byob_reader(scope, stream) {
        enqueue_chunk_to_queue(
            scope,
            controller,
            transferred_buffer,
            byte_offset,
            byte_length,
        );
        let filled = process_pull_into_descriptors_using_queue(scope, controller)?;
        commit_filled_descriptors(scope, stream, filled);
    } else {
        enqueue_chunk_to_queue(
            scope,
            controller,
            transferred_buffer,
            byte_offset,
            byte_length,
        );
    }
    call_pull_if_needed(scope, controller);
    Some(())
}

pub(super) fn byte_controller_error(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    error: v8::Local<'_, v8::Value>,
) {
    let Some(stream) = get_opt_obj(scope, controller, BCTRL_STREAM) else {
        return;
    };
    if rs_state(scope, stream) != STATE_READABLE {
        return;
    }
    clear_pending_pull_intos(scope, controller);
    reset_byte_queue(scope, controller);
    clear_algorithms(scope, controller);
    readable_stream_error(scope, stream, error);
}

pub(super) fn byte_controller_respond(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    bytes_written: u64,
) -> Option<()> {
    let first = peek_pending_pull_into(scope, controller)?;
    let stream = get_opt_obj(scope, controller, BCTRL_STREAM)?;
    let bytes_written_usize = if rs_state(scope, stream) == STATE_CLOSED {
        if bytes_written != 0 {
            throw_type_error(
                scope,
                "bytesWritten must be 0 when calling respond() on a closed stream.",
            );
            return None;
        }
        0
    } else {
        if bytes_written == 0 {
            throw_type_error(
                scope,
                "bytesWritten must be greater than 0 when calling respond() on a readable stream.",
            );
            return None;
        }
        let bytes_filled = get_usize(scope, first, PID_BYTES_FILLED);
        let byte_length = get_usize(scope, first, PID_BYTE_LENGTH);
        let Ok(written) = usize::try_from(bytes_written) else {
            throw_range_error(scope, "bytesWritten is out of range.");
            return None;
        };
        if bytes_filled
            .checked_add(written)
            .is_none_or(|sum| sum > byte_length)
        {
            throw_range_error(
                scope,
                "bytesWritten exceeds the remaining view byte length.",
            );
            return None;
        }
        written
    };
    let first_buf = pid_buffer(scope, first)?;
    let transferred = transfer_array_buffer(scope, first_buf)?;
    set_field(first, PID_BUFFER, transferred.into());
    byte_controller_respond_internal(scope, controller, bytes_written_usize)
}

fn byte_controller_respond_with_new_view(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    view: v8::Local<'_, v8::ArrayBufferView>,
) -> Option<()> {
    let first = peek_pending_pull_into(scope, controller)?;
    let stream = get_opt_obj(scope, controller, BCTRL_STREAM)?;
    let view_byte_length = view.byte_length();
    let view_byte_offset = view.byte_offset();
    let Some(view_buf) = view.buffer(scope) else {
        throw_type_error(scope, "Cannot respond with a view without an ArrayBuffer.");
        return None;
    };
    if rs_state(scope, stream) == STATE_CLOSED {
        if view_byte_length != 0 {
            throw_type_error(
                scope,
                "The view's byteLength must be 0 when calling respondWithNewView() on a closed stream.",
            );
            return None;
        }
    } else if view_byte_length == 0 {
        throw_type_error(
            scope,
            "The view's byteLength must be greater than 0 when calling respondWithNewView() on a readable stream.",
        );
        return None;
    }
    let first_offset = get_usize(scope, first, PID_BYTE_OFFSET);
    let first_filled = get_usize(scope, first, PID_BYTES_FILLED);
    let first_len = get_usize(scope, first, PID_BYTE_LENGTH);
    let first_buf_len = get_usize(scope, first, PID_BUFFER_BYTE_LENGTH);
    if first_offset.checked_add(first_filled) != Some(view_byte_offset) {
        throw_range_error(
            scope,
            "The region specified by view does not match byobRequest.",
        );
        return None;
    }
    if view_buf.byte_length() != first_buf_len {
        throw_range_error(
            scope,
            "The buffer of view has different capacity than byobRequest.",
        );
        return None;
    }
    if first_filled
        .checked_add(view_byte_length)
        .is_none_or(|sum| sum > first_len)
    {
        throw_range_error(
            scope,
            "The region specified by view is larger than byobRequest.",
        );
        return None;
    }
    let transferred = transfer_array_buffer(scope, view_buf)?;
    set_field(first, PID_BUFFER, transferred.into());
    byte_controller_respond_internal(scope, controller, view_byte_length)
}

fn byte_controller_respond_internal(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    bytes_written: usize,
) -> Option<()> {
    let first = peek_pending_pull_into(scope, controller)?;
    invalidate_byob_request(scope, controller);
    let stream = get_opt_obj(scope, controller, BCTRL_STREAM)?;
    if rs_state(scope, stream) == STATE_CLOSED {
        respond_in_closed_state(scope, controller, stream, first);
    } else {
        respond_in_readable_state(scope, controller, stream, bytes_written, first)?;
    }
    call_pull_if_needed(scope, controller);
    Some(())
}

fn respond_in_closed_state(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
    first: v8::Local<'_, v8::Object>,
) {
    if get_i32(scope, first, PID_READER_TYPE) == READER_TYPE_NONE {
        let _ = shift_pending_pull_into(scope, controller);
    }
    if has_byob_reader(scope, stream) {
        while get_num_read_into_requests(scope, stream) > 0 {
            let Some(pulled) = shift_pending_pull_into(scope, controller) else {
                break;
            };
            commit_pull_into_descriptor(scope, stream, pulled);
        }
    }
}

fn respond_in_readable_state(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
    bytes_written: usize,
    first: v8::Local<'_, v8::Object>,
) -> Option<()> {
    fill_head_pull_into_descriptor(scope, controller, bytes_written, first);
    if get_i32(scope, first, PID_READER_TYPE) == READER_TYPE_NONE {
        enqueue_detached_pull_into_to_queue(scope, controller, first)?;
        let filled = process_pull_into_descriptors_using_queue(scope, controller)?;
        commit_filled_descriptors(scope, stream, filled);
        return Some(());
    }
    let bytes_filled = get_usize(scope, first, PID_BYTES_FILLED);
    let minimum_fill = get_usize(scope, first, PID_MINIMUM_FILL);
    if bytes_filled < minimum_fill {
        return Some(());
    }
    let _ = shift_pending_pull_into(scope, controller);
    let element_size = pid_element_size(scope, first);
    let remainder_size = bytes_filled.checked_rem(element_size).unwrap_or(0);
    if remainder_size > 0 {
        let buffer = pid_buffer(scope, first)?;
        let byte_offset = get_usize(scope, first, PID_BYTE_OFFSET);
        let end = byte_offset.saturating_add(bytes_filled);
        let start = end.saturating_sub(remainder_size);
        enqueue_cloned_chunk_to_queue(scope, controller, buffer, start, remainder_size)?;
    }
    set_usize(
        scope,
        first,
        PID_BYTES_FILLED,
        bytes_filled.saturating_sub(remainder_size),
    );
    let filled = process_pull_into_descriptors_using_queue(scope, controller)?;
    commit_pull_into_descriptor(scope, stream, first);
    commit_filled_descriptors(scope, stream, filled);
    Some(())
}

fn byte_controller_pull_into(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    view: v8::Local<'_, v8::ArrayBufferView>,
    min: u64,
    read_into_request: v8::Local<'_, v8::Object>,
) {
    let Some(stream) = get_opt_obj(scope, controller, BCTRL_STREAM) else {
        return;
    };
    let (view_kind, element_size) = classify_view_type(view.into());
    let byte_offset = view.byte_offset();
    let byte_length = view.byte_length();
    let Some(min_usize) = usize::try_from(min).ok() else {
        let err = range_error(scope, "min option exceeds the view length.");
        run_read_into_request_error(scope, read_into_request, err);
        return;
    };
    let Some(minimum_fill) = min_usize.checked_mul(element_size) else {
        let err = range_error(scope, "min option exceeds the view byte length.");
        run_read_into_request_error(scope, read_into_request, err);
        return;
    };
    let Some(raw_buffer) = view.buffer(scope) else {
        let err = type_error(scope, "Cannot read into a view without an ArrayBuffer.");
        run_read_into_request_error(scope, read_into_request, err);
        return;
    };
    let buffer_byte_length = raw_buffer.byte_length();
    let transferred = {
        v8::tc_scope!(let tc, scope);
        match transfer_array_buffer(tc, raw_buffer) {
            Some(buf) => buf,
            None => {
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                run_read_into_request_error(tc, read_into_request, exc);
                return;
            }
        }
    };
    let realm_global = scope.get_current_context().global(scope);
    let Some(desc) = new_pull_into_descriptor(
        scope,
        transferred,
        buffer_byte_length,
        byte_offset,
        byte_length,
        minimum_fill,
        element_size,
        view_kind,
        READER_TYPE_BYOB,
        realm_global,
    ) else {
        return;
    };
    let Some(reader) = rs_reader(scope, stream) else {
        return;
    };
    if !pending_pull_intos_empty(scope, controller) {
        push_pending_pull_into(scope, controller, desc);
        add_read_into_request(scope, reader, read_into_request);
        return;
    }
    if rs_state(scope, stream) == STATE_CLOSED {
        if let Some(empty_view) = construct_view(scope, view_kind, transferred, byte_offset, 0) {
            run_read_into_request_close(scope, read_into_request, empty_view);
        }
        return;
    }
    if queue_total_size(scope, controller) > 0 {
        if fill_pull_into_descriptor_from_queue(scope, controller, desc) {
            if let Some(filled_view) = convert_pull_into_descriptor(scope, desc) {
                handle_queue_drain(scope, controller);
                run_read_into_request_chunk(scope, read_into_request, filled_view);
            }
            return;
        }
        if get_bool(scope, controller, BCTRL_CLOSE_REQUESTED) {
            let err = type_error(
                scope,
                "Insufficient bytes to fill elements in the given buffer.",
            );
            byte_controller_error(scope, controller, err);
            run_read_into_request_error(scope, read_into_request, err);
            return;
        }
    }
    push_pending_pull_into(scope, controller, desc);
    add_read_into_request(scope, reader, read_into_request);
    call_pull_if_needed(scope, controller);
}

// --- Controller internal hooks called from `readable.rs` ---

pub(crate) fn byte_controller_pull_steps(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
    read_request: v8::Local<'_, v8::Object>,
) {
    let Some(stream) = get_opt_obj(scope, controller, BCTRL_STREAM) else {
        return;
    };
    if queue_total_size(scope, controller) > 0 {
        fill_read_request_from_queue(scope, controller, read_request);
        return;
    }
    if let Some(auto_size) = load_auto_alloc(scope, controller) {
        let buffer = {
            v8::tc_scope!(let tc, scope);
            match allocate_array_buffer(tc, auto_size) {
                Some(buf) => buf,
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    run_read_request_error(tc, read_request, exc);
                    return;
                }
            }
        };
        let alloc_len = buffer.byte_length();
        let realm_global = relevant_context(scope, stream).global(scope);
        if let Some(desc) = new_pull_into_descriptor(
            scope,
            buffer,
            alloc_len,
            0,
            alloc_len,
            1,
            1,
            VIEW_UINT8,
            READER_TYPE_DEFAULT,
            realm_global,
        ) {
            push_pending_pull_into(scope, controller, desc);
        }
    }
    if let Some(reader) = rs_reader(scope, stream) {
        add_read_request(scope, reader, read_request);
        call_pull_if_needed(scope, controller);
    }
}

pub(crate) fn byte_controller_cancel_steps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    clear_pending_pull_intos(scope, controller);
    reset_byte_queue(scope, controller);
    let algo = get_field(scope, controller, BCTRL_CANCEL_ALGO);
    let result = invoke_byte_cancel_algo(scope, algo, reason)?;
    clear_algorithms(scope, controller);
    Some(result)
}

pub(crate) fn byte_controller_release_steps(
    scope: &mut v8::PinScope<'_, '_>,
    controller: v8::Local<'_, v8::Object>,
) {
    let Some(first) = peek_pending_pull_into(scope, controller) else {
        return;
    };
    set_i32(scope, first, PID_READER_TYPE, READER_TYPE_NONE);
    if let Some(fresh) = new_fifo(scope) {
        fifo_push(scope, fresh, first.into());
        set_field(controller, BCTRL_PENDING_PULL_INTOS, fresh.into());
    }
}

// ============================================================================
// ReadableStreamBYOBReader abstract operations (§4.5)
// ============================================================================

fn set_up_byob_reader(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<()> {
    if is_readable_stream_locked(scope, stream) {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamBYOBReader': ReadableStreamBYOBReader constructor can only accept readable streams that are not yet locked to a reader.",
        );
        return None;
    }
    if !rs_controller(scope, stream)
        .is_some_and(|c| has_brand(scope, c.into(), Brand::ReadableByteStreamController))
    {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamBYOBReader': ReadableStreamBYOBReader constructor can only accept readable streams with a readable byte stream controller.",
        );
        return None;
    }
    let undef = v8::undefined(scope);
    for idx in 0..READER_FIELDS {
        reader.set_internal_field(idx, undef.into());
    }
    set_brand(scope, reader, Brand::ReadableStreamBYOBReader);
    reader_generic_initialize(scope, reader, stream)?;
    let queue = new_fifo(scope)?;
    set_field(reader, READER_READ_REQUESTS, queue.into());
    Some(())
}

pub(crate) fn acquire_byob_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if is_readable_stream_locked(scope, stream) {
        throw_type_error(scope, "ReadableStream is locked to a reader.");
        return None;
    }
    if !rs_controller(scope, stream)
        .is_some_and(|c| has_brand(scope, c.into(), Brand::ReadableByteStreamController))
    {
        throw_type_error(
            scope,
            "Cannot acquire a BYOB reader for a non-byte readable stream.",
        );
        return None;
    }
    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let reader = new_branded_instance(
        cs,
        InterfaceId::ReadableStreamBYOBReader,
        Brand::ReadableStreamBYOBReader,
        READER_FIELDS,
    )?;
    set_up_byob_reader(cs, reader, stream)?;
    Some(reader)
}

fn byob_reader_read_internal(
    scope: &mut v8::PinScope<'_, '_>,
    reader: v8::Local<'_, v8::Object>,
    view: v8::Local<'_, v8::ArrayBufferView>,
    min: u64,
    read_into_request: v8::Local<'_, v8::Object>,
) {
    let Some(stream) = get_opt_obj(scope, reader, READER_STREAM) else {
        return;
    };
    rs_set_disturbed(scope, stream);
    if rs_state(scope, stream) == STATE_ERRORED {
        let err = rs_stored_error(scope, stream);
        run_read_into_request_error(scope, read_into_request, err);
    } else if let Some(controller) = rs_controller(scope, stream) {
        byte_controller_pull_into(scope, controller, view, min, read_into_request);
    }
}

fn byob_reader_release(scope: &mut v8::PinScope<'_, '_>, reader: v8::Local<'_, v8::Object>) {
    reader_generic_release(scope, reader);
    let err = type_error(scope, "Reader was released.");
    error_read_into_requests(scope, reader, err);
}

// ============================================================================
// ReadableByteStreamTee (§4.3.10)
// ============================================================================

pub(crate) fn readable_byte_stream_tee<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let (branch_1, branch_2) = readable_byte_stream_tee_branches(scope, stream)?;
    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let out = v8::Array::new(cs, 2);
    set_array_index(cs, out, 0, branch_1.into());
    set_array_index(cs, out, 1, branch_2.into());
    Some(out)
}

pub(super) fn readable_byte_stream_tee_branches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let reader = acquire_default_reader(scope, stream)?;
    let state = new_record(scope, BTEE_FIELDS)?;
    let (cancel_resolver, cancel_promise) = new_promise_pair(scope)?;
    set_field(state, BTEE_STREAM, stream.into());
    set_field(state, BTEE_READER, reader.into());
    set_bool(scope, state, BTEE_READING, false);
    set_bool(scope, state, BTEE_READ_AGAIN_1, false);
    set_bool(scope, state, BTEE_READ_AGAIN_2, false);
    set_bool(scope, state, BTEE_CANCELED_1, false);
    set_bool(scope, state, BTEE_CANCELED_2, false);
    set_field(state, BTEE_CANCEL_RESOLVER, cancel_resolver.into());
    set_field(state, BTEE_CANCEL_PROMISE, cancel_promise.into());
    set_bool(scope, state, BTEE_FOR_BRANCH_2, false);

    let ctx = relevant_context(scope, stream);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let pull_1 = make_byte_tagged_algo(cs, BALGO_TEE_PULL_1, state)?;
    let pull_2 = make_byte_tagged_algo(cs, BALGO_TEE_PULL_2, state)?;
    let cancel_1 = make_byte_tagged_algo(cs, BALGO_TEE_CANCEL_1, state)?;
    let cancel_2 = make_byte_tagged_algo(cs, BALGO_TEE_CANCEL_2, state)?;
    let branch_1 = create_byte_stream_internal(cs, pull_1, cancel_1)?;
    let branch_2 = create_byte_stream_internal(cs, pull_2, cancel_2)?;
    set_field(state, BTEE_BRANCH_1, branch_1.into());
    set_field(state, BTEE_BRANCH_2, branch_2.into());

    forward_reader_error(cs, state, reader);

    Some((branch_1, branch_2))
}

fn forward_reader_error(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    this_reader: v8::Local<'_, v8::Object>,
) {
    let Some(closed_val) = get_opt_field(scope, this_reader, READER_CLOSED_PROMISE) else {
        return;
    };
    let Ok(closed_promise) = v8::Local::<v8::Promise>::try_from(closed_val) else {
        return;
    };
    let Some(payload) = new_record(scope, BTEE_FWD_FIELDS) else {
        return;
    };
    set_field(payload, BTEE_FWD_STATE, state.into());
    set_field(payload, BTEE_FWD_READER, this_reader.into());
    if let Some(on_reject) = make_closure(scope, payload.into(), byte_tee_closed_rejected_cb) {
        upon_rejection(scope, closed_promise, on_reject);
    }
}

fn byte_tee_closed_rejected_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let (Some(state), Some(this_reader)) = (
        get_opt_obj(scope, payload, BTEE_FWD_STATE),
        get_opt_obj(scope, payload, BTEE_FWD_READER),
    ) else {
        return;
    };
    let Some(current_reader) = get_opt_obj(scope, state, BTEE_READER) else {
        return;
    };
    if !this_reader.same_value(current_reader.into()) {
        return;
    }
    let reason = args.get(0);
    if let Some(b1) = get_opt_obj(scope, state, BTEE_BRANCH_1)
        && let Some(c1) = rs_controller(scope, b1)
    {
        byte_controller_error(scope, c1, reason);
    }
    if let Some(b2) = get_opt_obj(scope, state, BTEE_BRANCH_2)
        && let Some(c2) = rs_controller(scope, b2)
    {
        byte_controller_error(scope, c2, reason);
    }
    if !get_bool(scope, state, BTEE_CANCELED_1) || !get_bool(scope, state, BTEE_CANCELED_2) {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, state, BTEE_CANCEL_RESOLVER, undef);
    }
}

fn byte_tee_pull<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    for_branch_2: bool,
) -> Option<v8::Local<'s, v8::Promise>> {
    if get_bool(scope, state, BTEE_READING) {
        let flag = if for_branch_2 {
            BTEE_READ_AGAIN_2
        } else {
            BTEE_READ_AGAIN_1
        };
        set_bool(scope, state, flag, true);
        return promise_resolved_undefined(scope);
    }
    set_bool(scope, state, BTEE_READING, true);
    let branch_slot = if for_branch_2 {
        BTEE_BRANCH_2
    } else {
        BTEE_BRANCH_1
    };
    let byob_view = get_opt_obj(scope, state, branch_slot)
        .and_then(|b| rs_controller(scope, b))
        .and_then(|c| byte_controller_get_byob_request(scope, c))
        .and_then(|req| get_opt_field(scope, req, BREQ_VIEW))
        .and_then(|v| v8::Local::<v8::ArrayBufferView>::try_from(v).ok());
    if let Some(view) = byob_view {
        pull_with_byob_reader(scope, state, view, for_branch_2);
    } else {
        pull_with_default_reader(scope, state);
    }
    promise_resolved_undefined(scope)
}

fn pull_with_default_reader(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) {
    let Some(stream) = get_opt_obj(scope, state, BTEE_STREAM) else {
        return;
    };
    let Some(mut reader) = get_opt_obj(scope, state, BTEE_READER) else {
        return;
    };
    if has_brand(scope, reader.into(), Brand::ReadableStreamBYOBReader) {
        byob_reader_release(scope, reader);
        let Some(fresh) = acquire_default_reader(scope, stream) else {
            return;
        };
        set_field(state, BTEE_READER, fresh.into());
        forward_reader_error(scope, state, fresh);
        reader = fresh;
    }
    let state = v8::Local::new(scope, state);
    if let Some(req) = make_read_request(scope, READ_REQ_BYTE_TEE, state.into()) {
        default_reader_read(scope, reader, req);
    }
}

fn pull_with_byob_reader(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    view: v8::Local<'_, v8::ArrayBufferView>,
    for_branch_2: bool,
) {
    let Some(stream) = get_opt_obj(scope, state, BTEE_STREAM) else {
        return;
    };
    let Some(mut reader) = get_opt_obj(scope, state, BTEE_READER) else {
        return;
    };
    if has_brand(scope, reader.into(), Brand::ReadableStreamDefaultReader) {
        default_reader_release(scope, reader);
        let Some(fresh) = acquire_byob_reader(scope, stream) else {
            return;
        };
        set_field(state, BTEE_READER, fresh.into());
        forward_reader_error(scope, state, fresh);
        reader = fresh;
    }
    set_bool(scope, state, BTEE_FOR_BRANCH_2, for_branch_2);
    if let Some(req) = make_read_into_request(scope, RIREQ_BYTE_TEE, state.into()) {
        byob_reader_read_internal(scope, reader, view, 1, req);
    }
}

fn byte_tee_abort_on_clone_error(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    exc: v8::Local<'_, v8::Value>,
) {
    if let Some(b1) = get_opt_obj(scope, state, BTEE_BRANCH_1)
        && let Some(c1) = rs_controller(scope, b1)
    {
        byte_controller_error(scope, c1, exc);
    }
    if let Some(b2) = get_opt_obj(scope, state, BTEE_BRANCH_2)
        && let Some(c2) = rs_controller(scope, b2)
    {
        byte_controller_error(scope, c2, exc);
    }
    if let Some(stream) = get_opt_obj(scope, state, BTEE_STREAM)
        && let Some(cancel_p) = readable_stream_cancel(scope, stream, exc)
    {
        resolve_cancel_promise_from(scope, state, cancel_p);
    }
}

fn byte_tee_finish_pull(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) {
    set_bool(scope, state, BTEE_READING, false);
    if get_bool(scope, state, BTEE_READ_AGAIN_1) {
        let _ = byte_tee_pull(scope, state, false);
    } else if get_bool(scope, state, BTEE_READ_AGAIN_2) {
        let _ = byte_tee_pull(scope, state, true);
    }
}

pub(crate) fn byte_tee_read_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    let Some(payload) = new_record(scope, BTEE_CHUNK_FIELDS) else {
        return;
    };
    set_field(payload, BTEE_CHUNK_STATE, state.into());
    set_field(payload, BTEE_CHUNK_VALUE, chunk);
    if let Some(task) = make_closure(scope, payload.into(), byte_tee_default_chunk_microtask) {
        scope.enqueue_microtask(task);
    }
}

fn byte_tee_default_chunk_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(state) = get_opt_obj(scope, payload, BTEE_CHUNK_STATE) else {
        return;
    };
    let Ok(chunk) =
        v8::Local::<v8::ArrayBufferView>::try_from(get_field(scope, payload, BTEE_CHUNK_VALUE))
    else {
        byte_tee_finish_pull(scope, state);
        return;
    };
    set_bool(scope, state, BTEE_READ_AGAIN_1, false);
    set_bool(scope, state, BTEE_READ_AGAIN_2, false);
    let canceled_1 = get_bool(scope, state, BTEE_CANCELED_1);
    let canceled_2 = get_bool(scope, state, BTEE_CANCELED_2);
    let chunk_2 = if !canceled_1 && !canceled_2 {
        v8::tc_scope!(let tc, scope);
        match clone_as_uint8_array(tc, chunk) {
            Some(cloned) => cloned,
            None => {
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                byte_tee_abort_on_clone_error(tc, state, exc);
                return;
            }
        }
    } else {
        v8::Local::new(scope, chunk)
    };
    if !canceled_1
        && let Some(b1) = get_opt_obj(scope, state, BTEE_BRANCH_1)
        && let Some(c1) = rs_controller(scope, b1)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_enqueue(tc, c1, chunk);
    }
    if !canceled_2
        && let Some(b2) = get_opt_obj(scope, state, BTEE_BRANCH_2)
        && let Some(c2) = rs_controller(scope, b2)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_enqueue(tc, c2, chunk_2);
    }
    byte_tee_finish_pull(scope, state);
}

pub(crate) fn byte_tee_read_close(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
) {
    set_bool(scope, state, BTEE_READING, false);
    let canceled_1 = get_bool(scope, state, BTEE_CANCELED_1);
    let canceled_2 = get_bool(scope, state, BTEE_CANCELED_2);
    let b1 = get_opt_obj(scope, state, BTEE_BRANCH_1);
    let b2 = get_opt_obj(scope, state, BTEE_BRANCH_2);
    if !canceled_1
        && let Some(branch) = b1
        && let Some(ctrl) = rs_controller(scope, branch)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_close(tc, ctrl);
    }
    if !canceled_2
        && let Some(branch) = b2
        && let Some(ctrl) = rs_controller(scope, branch)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_close(tc, ctrl);
    }
    if !canceled_1
        && let Some(branch) = b1
        && rs_state(scope, branch) == STATE_CLOSED
        && let Some(ctrl) = rs_controller(scope, branch)
        && !pending_pull_intos_empty(scope, ctrl)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_respond(tc, ctrl, 0);
    }
    if !canceled_2
        && let Some(branch) = b2
        && rs_state(scope, branch) == STATE_CLOSED
        && let Some(ctrl) = rs_controller(scope, branch)
        && !pending_pull_intos_empty(scope, ctrl)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_respond(tc, ctrl, 0);
    }
    if !canceled_1 || !canceled_2 {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, state, BTEE_CANCEL_RESOLVER, undef);
    }
}

pub(crate) fn byte_tee_read_error(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
) {
    set_bool(scope, state, BTEE_READING, false);
}

fn byte_tee_byob_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    let Some(payload) = new_record(scope, BTEE_CHUNK_FIELDS) else {
        return;
    };
    set_field(payload, BTEE_CHUNK_STATE, state.into());
    set_field(payload, BTEE_CHUNK_VALUE, chunk);
    let for_branch_2 = get_bool(scope, state, BTEE_FOR_BRANCH_2);
    set_bool(scope, payload, BTEE_CHUNK_FOR_BRANCH_2, for_branch_2);
    if let Some(task) = make_closure(scope, payload.into(), byte_tee_byob_chunk_microtask) {
        scope.enqueue_microtask(task);
    }
}

fn byte_tee_byob_chunk_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(state) = get_opt_obj(scope, payload, BTEE_CHUNK_STATE) else {
        return;
    };
    let Ok(chunk) =
        v8::Local::<v8::ArrayBufferView>::try_from(get_field(scope, payload, BTEE_CHUNK_VALUE))
    else {
        byte_tee_finish_pull(scope, state);
        return;
    };
    let for_branch_2 = get_bool(scope, payload, BTEE_CHUNK_FOR_BRANCH_2);
    set_bool(scope, state, BTEE_READ_AGAIN_1, false);
    set_bool(scope, state, BTEE_READ_AGAIN_2, false);
    let (byob_slot, other_slot, byob_canceled, other_canceled) = if for_branch_2 {
        (
            BTEE_BRANCH_2,
            BTEE_BRANCH_1,
            get_bool(scope, state, BTEE_CANCELED_2),
            get_bool(scope, state, BTEE_CANCELED_1),
        )
    } else {
        (
            BTEE_BRANCH_1,
            BTEE_BRANCH_2,
            get_bool(scope, state, BTEE_CANCELED_1),
            get_bool(scope, state, BTEE_CANCELED_2),
        )
    };
    let byob_ctrl = get_opt_obj(scope, state, byob_slot).and_then(|b| rs_controller(scope, b));
    let other_ctrl = get_opt_obj(scope, state, other_slot).and_then(|b| rs_controller(scope, b));
    if !other_canceled {
        let cloned = {
            v8::tc_scope!(let tc, scope);
            match clone_as_uint8_array(tc, chunk) {
                Some(c) => c,
                None => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    byte_tee_abort_on_clone_error(tc, state, exc);
                    return;
                }
            }
        };
        if !byob_canceled && let Some(ctrl) = byob_ctrl {
            v8::tc_scope!(let tc, scope);
            let _ = byte_controller_respond_with_new_view(tc, ctrl, chunk);
        }
        if let Some(ctrl) = other_ctrl {
            v8::tc_scope!(let tc, scope);
            let _ = byte_controller_enqueue(tc, ctrl, cloned);
        }
    } else if !byob_canceled && let Some(ctrl) = byob_ctrl {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_respond_with_new_view(tc, ctrl, chunk);
    }
    byte_tee_finish_pull(scope, state);
}

fn byte_tee_byob_close(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) {
    set_bool(scope, state, BTEE_READING, false);
    let for_branch_2 = get_bool(scope, state, BTEE_FOR_BRANCH_2);
    let (byob_slot, other_slot, byob_canceled, other_canceled) = if for_branch_2 {
        (
            BTEE_BRANCH_2,
            BTEE_BRANCH_1,
            get_bool(scope, state, BTEE_CANCELED_2),
            get_bool(scope, state, BTEE_CANCELED_1),
        )
    } else {
        (
            BTEE_BRANCH_1,
            BTEE_BRANCH_2,
            get_bool(scope, state, BTEE_CANCELED_1),
            get_bool(scope, state, BTEE_CANCELED_2),
        )
    };
    let byob_branch = get_opt_obj(scope, state, byob_slot);
    let other_branch = get_opt_obj(scope, state, other_slot);
    if !byob_canceled
        && let Some(branch) = byob_branch
        && let Some(ctrl) = rs_controller(scope, branch)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_close(tc, ctrl);
    }
    if !other_canceled
        && let Some(branch) = other_branch
        && let Some(ctrl) = rs_controller(scope, branch)
    {
        v8::tc_scope!(let tc, scope);
        let _ = byte_controller_close(tc, ctrl);
    }
    if let Ok(chunk_view) = v8::Local::<v8::ArrayBufferView>::try_from(chunk) {
        if !byob_canceled
            && let Some(branch) = byob_branch
            && rs_state(scope, branch) == STATE_CLOSED
            && let Some(ctrl) = rs_controller(scope, branch)
            && !pending_pull_intos_empty(scope, ctrl)
        {
            v8::tc_scope!(let tc, scope);
            let _ = byte_controller_respond_with_new_view(tc, ctrl, chunk_view);
        }
        if !other_canceled
            && let Some(branch) = other_branch
            && rs_state(scope, branch) == STATE_CLOSED
            && let Some(ctrl) = rs_controller(scope, branch)
            && !pending_pull_intos_empty(scope, ctrl)
        {
            v8::tc_scope!(let tc, scope);
            let _ = byte_controller_respond(tc, ctrl, 0);
        }
    }
    if !byob_canceled || !other_canceled {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, state, BTEE_CANCEL_RESOLVER, undef);
    }
}

fn byte_tee_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    is_branch_1: bool,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if is_branch_1 {
        set_bool(scope, state, BTEE_CANCELED_1, true);
        set_field(state, BTEE_REASON_1, reason);
    } else {
        set_bool(scope, state, BTEE_CANCELED_2, true);
        set_field(state, BTEE_REASON_2, reason);
    }
    let both_canceled =
        get_bool(scope, state, BTEE_CANCELED_1) && get_bool(scope, state, BTEE_CANCELED_2);
    if both_canceled {
        let r1 = get_field(scope, state, BTEE_REASON_1);
        let r2 = get_field(scope, state, BTEE_REASON_2);
        let composite = v8::Array::new(scope, 2);
        set_array_index(scope, composite, 0, r1);
        set_array_index(scope, composite, 1, r2);
        if let Some(stream) = get_opt_obj(scope, state, BTEE_STREAM)
            && let Some(cancel_p) = readable_stream_cancel(scope, stream, composite.into())
        {
            resolve_cancel_promise_from(scope, state, cancel_p);
        }
    }
    v8::Local::<v8::Promise>::try_from(get_field(scope, state, BTEE_CANCEL_PROMISE)).ok()
}

fn resolve_cancel_promise_from(
    scope: &mut v8::PinScope<'_, '_>,
    state: v8::Local<'_, v8::Object>,
    source: v8::Local<'_, v8::Promise>,
) {
    if let (Some(on_ok), Some(on_err)) = (
        make_closure(scope, state.into(), byte_tee_cancel_ok_cb),
        make_closure(scope, state.into(), byte_tee_cancel_err_cb),
    ) {
        upon_promise(scope, source, on_ok, on_err);
    }
}

fn byte_tee_cancel_ok_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) {
        resolve_stored(scope, state, BTEE_CANCEL_RESOLVER, args.get(0));
    }
}

fn byte_tee_cancel_err_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(state) = v8::Local::<v8::Object>::try_from(args.data()) {
        reject_stored(scope, state, BTEE_CANCEL_RESOLVER, args.get(0));
    }
}

// ============================================================================
// JS entry points
// ============================================================================

fn construct_illegal(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn bctrl_get_byob_request(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableByteStreamController,
        "Illegal invocation",
    ) else {
        return;
    };
    match byte_controller_get_byob_request(scope, controller) {
        Some(req) => rv.set(req.into()),
        None => rv.set_null(),
    }
}

fn bctrl_get_desired_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableByteStreamController,
        "Illegal invocation",
    ) else {
        return;
    };
    match get_desired_size(scope, controller) {
        Some(ds) => rv.set_double(ds),
        None => rv.set_null(),
    }
}

fn bctrl_close(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableByteStreamController,
        "Illegal invocation",
    ) else {
        return;
    };
    if get_bool(scope, controller, BCTRL_CLOSE_REQUESTED) {
        throw_type_error(
            scope,
            "Cannot close a readable byte stream that has already been requested to be closed.",
        );
        return;
    }
    if get_opt_obj(scope, controller, BCTRL_STREAM)
        .is_none_or(|s| rs_state(scope, s) != STATE_READABLE)
    {
        throw_type_error(
            scope,
            "Cannot close a readable byte stream that is not in a readable state.",
        );
        return;
    }
    let _ = byte_controller_close(scope, controller);
}

fn bctrl_enqueue(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableByteStreamController,
        "Illegal invocation",
    ) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'enqueue' on 'ReadableByteStreamController': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(chunk) = convert_array_buffer_view(
        scope,
        args.get(0),
        "Failed to execute 'enqueue' on 'ReadableByteStreamController'",
    ) else {
        return;
    };
    if chunk.byte_length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'enqueue' on 'ReadableByteStreamController': chunk byteLength cannot be 0.",
        );
        return;
    }
    let Some(buffer) = chunk.buffer(scope) else {
        throw_type_error(
            scope,
            "Failed to execute 'enqueue' on 'ReadableByteStreamController': chunk has no backing ArrayBuffer.",
        );
        return;
    };
    if buffer.byte_length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'enqueue' on 'ReadableByteStreamController': chunk buffer byteLength cannot be 0.",
        );
        return;
    }
    if get_bool(scope, controller, BCTRL_CLOSE_REQUESTED) {
        throw_type_error(
            scope,
            "Cannot enqueue a chunk into a readable byte stream that has been requested to be closed.",
        );
        return;
    }
    if get_opt_obj(scope, controller, BCTRL_STREAM)
        .is_none_or(|s| rs_state(scope, s) != STATE_READABLE)
    {
        throw_type_error(
            scope,
            "Cannot enqueue a chunk into a readable byte stream that is not in a readable state.",
        );
        return;
    }
    let _ = byte_controller_enqueue(scope, controller, chunk);
}

fn bctrl_error(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(controller) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableByteStreamController,
        "Illegal invocation",
    ) else {
        return;
    };
    byte_controller_error(scope, controller, args.get(0));
}

fn construct_byob_reader(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamBYOBReader': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'ReadableStreamBYOBReader': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(stream) = require_brand(
        scope,
        args.get(0),
        Brand::ReadableStream,
        "Failed to construct 'ReadableStreamBYOBReader': parameter 1 is not of type 'ReadableStream'.",
    ) else {
        return;
    };
    let _ = set_up_byob_reader(scope, args.this(), stream);
}

fn byob_reader_get_closed(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(scope, args.this().into(), Brand::ReadableStreamBYOBReader) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    rv.set(get_field(scope, args.this(), READER_CLOSED_PROMISE));
}

fn byob_reader_cancel(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(scope, args.this().into(), Brand::ReadableStreamBYOBReader) {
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

fn convert_read_into_options(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    if value.is_undefined() || value.is_null() {
        return Some(1);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(value) else {
        throw_type_error(
            scope,
            "Failed to execute 'read' on 'ReadableStreamBYOBReader': The provided value is not of type 'ReadableStreamBYOBReaderReadOptions'.",
        );
        return None;
    };
    let min_key = v8_str(scope, "min");
    let min_val = obj.get(scope, min_key.into())?;
    if min_val.is_undefined() {
        return Some(1);
    }
    convert_enforce_range_u64(scope, min_val)
}

fn byob_reader_read(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if !has_brand(scope, args.this().into(), Brand::ReadableStreamBYOBReader) {
        let err = type_error(scope, "Illegal invocation");
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        let err = type_error(
            scope,
            "Failed to execute 'read' on 'ReadableStreamBYOBReader': 1 argument required, but only 0 present.",
        );
        if let Some(p) = promise_rejected_with(scope, err) {
            rv.set(p.into());
        }
        return;
    }
    v8::tc_scope!(let tc, scope);
    let Some(view) = convert_array_buffer_view(
        tc,
        args.get(0),
        "Failed to execute 'read' on 'ReadableStreamBYOBReader'",
    ) else {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        if let Some(p) = promise_rejected_with(tc, exc) {
            rv.set(p.into());
        }
        return;
    };
    let Some(min) = convert_read_into_options(tc, args.get(1)) else {
        let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
        if let Some(p) = promise_rejected_with(tc, exc) {
            rv.set(p.into());
        }
        return;
    };
    if view.byte_length() == 0 {
        let err = type_error(tc, "Cannot read into a view with byteLength 0.");
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    let Some(buffer) = view.buffer(tc) else {
        let err = type_error(tc, "Cannot read into a view without an ArrayBuffer.");
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    };
    if buffer.byte_length() == 0 || bindings::classify_array_buffer(buffer).detached {
        let err = type_error(
            tc,
            "Cannot read into a view backed by a detached or empty ArrayBuffer.",
        );
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    if min == 0 {
        let err = type_error(tc, "options.min must be greater than 0.");
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    let (_, element_size) = classify_view_type(view.into());
    let max_elements =
        u64::try_from(view.byte_length().checked_div(element_size).unwrap_or(0)).unwrap_or(0);
    if min > max_elements {
        let err = range_error(tc, "options.min exceeds the length of the provided view.");
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    let reader = args.this();
    if get_opt_obj(tc, reader, READER_STREAM).is_none() {
        let err = type_error(tc, "Cannot read from a stream using a released reader.");
        if let Some(p) = promise_rejected_with(tc, err) {
            rv.set(p.into());
        }
        return;
    }
    let Some((resolver, promise)) = new_promise_pair(tc) else {
        return;
    };
    if let Some(req) = make_read_into_request(tc, RIREQ_BYOB_READ, resolver.into()) {
        byob_reader_read_internal(tc, reader, view, min, req);
    }
    rv.set(promise.into());
}

fn byob_reader_release_lock(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(reader) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamBYOBReader,
        "Illegal invocation",
    ) else {
        return;
    };
    if get_opt_obj(scope, reader, READER_STREAM).is_none() {
        return;
    }
    byob_reader_release(scope, reader);
}

fn breq_get_view(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(req) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamBYOBRequest,
        "Illegal invocation",
    ) else {
        return;
    };
    match get_opt_field(scope, req, BREQ_VIEW) {
        Some(view) => rv.set(view),
        None => rv.set_null(),
    }
}

fn breq_respond(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(req) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamBYOBRequest,
        "Illegal invocation",
    ) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'respond' on 'ReadableStreamBYOBRequest': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(bytes_written) = convert_enforce_range_u64(scope, args.get(0)) else {
        return;
    };
    let Some(controller) = get_opt_obj(scope, req, BREQ_CONTROLLER) else {
        throw_type_error(
            scope,
            "Failed to execute 'respond' on 'ReadableStreamBYOBRequest': This BYOB request has been invalidated.",
        );
        return;
    };
    let Some(view_val) = get_opt_field(scope, req, BREQ_VIEW) else {
        throw_type_error(scope, "The BYOB request's view is unavailable.");
        return;
    };
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(view_val) else {
        return;
    };
    if bindings::classify_view(scope, &view).detached {
        throw_type_error(scope, "The BYOB request's buffer has been detached.");
        return;
    }
    if view.buffer(scope).is_none_or(|b| b.byte_length() == 0) {
        throw_type_error(scope, "The BYOB request's buffer has zero byte length.");
        return;
    }
    let _ = byte_controller_respond(scope, controller, bytes_written);
}

fn breq_respond_with_new_view(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(req) = require_brand(
        scope,
        args.this().into(),
        Brand::ReadableStreamBYOBRequest,
        "Illegal invocation",
    ) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'respondWithNewView' on 'ReadableStreamBYOBRequest': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(view) = convert_array_buffer_view(
        scope,
        args.get(0),
        "Failed to execute 'respondWithNewView' on 'ReadableStreamBYOBRequest'",
    ) else {
        return;
    };
    let Some(controller) = get_opt_obj(scope, req, BREQ_CONTROLLER) else {
        throw_type_error(
            scope,
            "Failed to execute 'respondWithNewView' on 'ReadableStreamBYOBRequest': This BYOB request has been invalidated.",
        );
        return;
    };
    if bindings::classify_view(scope, &view).detached {
        throw_type_error(scope, "The provided view's buffer has been detached.");
        return;
    }
    let _ = byte_controller_respond_with_new_view(scope, controller, view);
}
