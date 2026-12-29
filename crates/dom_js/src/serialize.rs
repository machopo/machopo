//! HTML's structured clone of a message (`StructuredSerializeWithTransfer`
//! and `StructuredDeserializeWithTransfer`) with V8's `ValueSerializer`,
//! as Blink's `SerializedScriptValue`:
//! JS values V8 clones itself; a transferred `MessagePort` is written as
//! its place among the message's ports and read back as the port at that
//! place; a transferred `ArrayBuffer` is V8's own transfer, its backing
//! store taken from the buffer (then detached) and given to a new one
//! where it is read. A `SharedArrayBuffer` is shared, from a realm with the
//! cross-origin isolated capability alone (not for storage): its backing
//! store goes with the message, which only a realm of the sender's agent
//! cluster reads (another's: a `messageerror`), as a new
//! `SharedArrayBuffer` of the same memory. A `DOMException` (WebIDL's `[Serializable]`) is
//! written as its name and message, a `QuotaExceededError` as its message,
//! quota and amount requested, and a `CryptoKey` as a length-prefixed versioned
//! binary payload produced by `webcrypto::encode_key_data` (re-validated on
//! read by `webcrypto::decode_key_data`), each read back as a new one of the
//! realm where it is read (Blink's). Any other platform object is
//! a `DataCloneError`.

use std::any::Any;
use std::cell::Cell;

use dom::{EventTargetImpl, SerializedMessage};
use elise::Persistent;
use v8::{ValueDeserializerHelper, ValueSerializerHelper};

use crate::state::{self, Scope};
use crate::streams::common::Brand;

/// The tags host objects are written after: a transferred port, a transferred
/// `ReadableStream`, `WritableStream`, or `TransformStream`, a `DOMException`,
/// a `QuotaExceededError`, an inline serialized `CryptoKey`, inline serialized
/// Geometry Interfaces (`DOMPoint*`, `DOMRect*`, `DOMQuad`, `DOMMatrix*`), a
/// serialized `Blob` or `File` (indexed into the out-of-band side table), a
/// serialized or transferred `ImageBitmap`, and a transferred `OffscreenCanvas`.
const PORT_TAG: u32 = b'M' as u32;
const READABLE_STREAM_TAG: u32 = b'r' as u32;
const WRITABLE_STREAM_TAG: u32 = b'w' as u32;
const TRANSFORM_STREAM_TAG: u32 = b't' as u32;
const DOM_EXCEPTION_TAG: u32 = b'x' as u32;
const QUOTA_EXCEEDED_ERROR_TAG: u32 = b'q' as u32;
const CRYPTO_KEY_TAG: u32 = b'K' as u32;
const DOM_POINT_TAG: u32 = b'P' as u32;
const DOM_RECT_TAG: u32 = b'R' as u32;
const DOM_QUAD_TAG: u32 = b'Q' as u32;
const DOM_MATRIX_TAG: u32 = b'X' as u32;
const BLOB_INDEX_TAG: u32 = b'b' as u32;
const IMAGE_BITMAP_TAG: u32 = b'B' as u32;
const OFFSCREEN_CANVAS_TAG: u32 = b'O' as u32;

/// Leading wire discriminant byte framing internal transferable-stream control
/// frames (`PackAndPostMessage`, WHATWG Streams §3.6.1). Keeping framing out of
/// JS objects leaves control traffic immune to `Object.prototype` tampering.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum StreamControlKind {
    Pull = 1,
    Chunk = 2,
    Close = 3,
    Error = 4,
}

impl StreamControlKind {
    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Pull),
            2 => Some(Self::Chunk),
            3 => Some(Self::Close),
            4 => Some(Self::Error),
            _ => None,
        }
    }
}

/// Decoded internal transferable-stream control frame.
pub(crate) enum StreamControl<'s> {
    Pull,
    Chunk(v8::Local<'s, v8::Value>),
    Close,
    Error(v8::Local<'s, v8::Value>),
}

#[derive(Clone, Copy)]
enum StreamTransferKind {
    Readable,
    Writable,
    Transform,
}

/// Writes `object` if it is a `DOMException` of either kind, and says
/// whether it was.
fn write_dom_exception(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    out: &dyn ValueSerializerHelper,
) -> bool {
    use crate::exception::{self, Brand};
    let Some(brand) = exception::brand(scope, object) else {
        return false;
    };
    let (name, message) = exception::name_and_message(scope, object);
    match brand {
        Brand::DomException => {
            out.write_uint32(DOM_EXCEPTION_TAG);
            write_string(out, &name);
            write_string(out, &message);
        }
        Brand::QuotaExceededError => {
            let (quota, requested) = exception::quota_and_requested(scope, object);
            out.write_uint32(QUOTA_EXCEEDED_ERROR_TAG);
            write_string(out, &message);
            write_number(out, quota);
            write_number(out, requested);
        }
    }
    true
}

fn write_string(out: &dyn ValueSerializerHelper, string: &str) {
    out.write_uint32(u32::try_from(string.len()).unwrap_or(u32::MAX));
    out.write_raw_bytes(string.as_bytes());
}

/// A nullable `double`: whether there is one, then it.
fn write_number(out: &dyn ValueSerializerHelper, number: Option<f64>) {
    out.write_uint32(u32::from(number.is_some()));
    if let Some(number) = number {
        out.write_double(number);
    }
}

fn read_string(input: &dyn ValueDeserializerHelper) -> Option<String> {
    let mut length = 0;
    if !input.read_uint32(&mut length) {
        return None;
    }
    let bytes = input.read_raw_bytes(usize::try_from(length).ok()?)?;
    String::from_utf8(bytes.to_vec()).ok()
}

fn read_number(input: &dyn ValueDeserializerHelper) -> Option<Option<f64>> {
    let mut present = 0;
    if !input.read_uint32(&mut present) {
        return None;
    }
    if present == 0 {
        return Some(None);
    }
    let mut number = 0.0;
    input.read_double(&mut number).then_some(Some(number))
}

/// A `DOMException` of either kind (`tag` says which), read back as a new
/// one of the current realm. `None` if the bytes are cut short.
fn read_dom_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tag: u32,
    input: &dyn ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut scope = state::scope(scope)?;
    if tag == DOM_EXCEPTION_TAG {
        let name = read_string(input)?;
        let message = read_string(input)?;
        crate::exception::new_dom_exception(&mut scope, &name, &message)
    } else {
        let message = read_string(input)?;
        let quota = read_number(input)?;
        let requested = read_number(input)?;
        crate::exception::new_quota_exceeded_error(&mut scope, &message, quota, requested)
    }
}

/// Writes `object` if it is a `CryptoKey` (`[Serializable]`), returning
/// `Some(true)` on success, `Some(false)` for any other object, or `None`
/// after throwing `DataCloneError` when encoding fails.
fn write_crypto_key(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    out: &dyn ValueSerializerHelper,
) -> Option<bool> {
    if !bindings::is_wrapper::<dom::CryptoKey>(scope, object.into()) {
        return Some(false);
    }
    let data = state::scope(scope).and_then(|mut dom_scope| {
        let (state, mut no_gc) = dom_scope.state();
        state.dom.read(|cx| {
            let key = no_gc.unwrap::<dom::CryptoKey>(cx.gc, object)?;
            Some(cx.crypto_key_data(key))
        })
    });
    let Some(encoded) = data.as_deref().and_then(webcrypto::encode_key_data) else {
        throw_data_clone_error(scope, "A CryptoKey object could not be cloned.");
        return None;
    };
    let Ok(length) = u32::try_from(encoded.as_ref().len()) else {
        throw_data_clone_error(scope, "A CryptoKey object is too large to clone.");
        return None;
    };
    out.write_uint32(CRYPTO_KEY_TAG);
    out.write_uint32(length);
    out.write_raw_bytes(encoded.as_ref());
    Some(true)
}

/// Reads an inline serialized `CryptoKey`, rejecting truncated or tampered
/// payloads with `None` and wrapping valid keys in the current realm.
fn read_crypto_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: &dyn ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut length = 0;
    if !input.read_uint32(&mut length) {
        return None;
    }
    let bytes = input.read_raw_bytes(usize::try_from(length).ok()?)?;
    let data = webcrypto::decode_key_data(bytes)?;
    let mut scope = state::scope(scope)?;
    Some(crate::crypto::wrap_key_data(
        &mut scope,
        std::sync::Arc::new(data),
    ))
}

/// Writes `object` if it is one of the 7 `[Serializable]` Geometry Interfaces
/// (`DOMPointReadOnly`, `DOMPoint`, `DOMRectReadOnly`, `DOMRect`, `DOMQuad`,
/// `DOMMatrixReadOnly`, `DOMMatrix`), reading internal DOM slots directly so
/// JS property getters are never invoked (W3C Geometry §5).
fn write_geometry_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    out: &dyn ValueSerializerHelper,
) -> bool {
    if bindings::is_wrapper::<dom::DomPoint>(scope, object.into()) {
        let Some((values, read_only)) = state::scope(scope).and_then(|mut dom_scope| {
            let (state, mut no_gc) = dom_scope.state();
            state.dom.read(|cx| {
                let point = no_gc.unwrap::<dom::DomPoint>(cx.gc, object)?;
                Some((cx.point(point), cx.is_read_only_point(point)))
            })
        }) else {
            return false;
        };
        out.write_uint32(DOM_POINT_TAG);
        out.write_uint32(u32::from(read_only));
        for v in values {
            out.write_double(v);
        }
        return true;
    }
    if bindings::is_wrapper::<dom::DomRect>(scope, object.into()) {
        let Some((values, read_only)) = state::scope(scope).and_then(|mut dom_scope| {
            let (state, mut no_gc) = dom_scope.state();
            state.dom.read(|cx| {
                let rect = no_gc.unwrap::<dom::DomRect>(cx.gc, object)?;
                Some((cx.rect(rect), cx.is_read_only_rect(rect)))
            })
        }) else {
            return false;
        };
        out.write_uint32(DOM_RECT_TAG);
        out.write_uint32(u32::from(read_only));
        for v in values {
            out.write_double(v);
        }
        return true;
    }
    if bindings::is_wrapper::<dom::DomQuad>(scope, object.into()) {
        let Some(points) = state::scope(scope).and_then(|mut dom_scope| {
            let (state, mut no_gc) = dom_scope.state();
            state.dom.read(|cx| {
                let quad = no_gc.unwrap::<dom::DomQuad>(cx.gc, object)?;
                Some(cx.quad_points(quad).map(|p| cx.point(p)))
            })
        }) else {
            return false;
        };
        out.write_uint32(DOM_QUAD_TAG);
        for p in points {
            for v in p {
                out.write_double(v);
            }
        }
        return true;
    }
    if bindings::is_wrapper::<dom::DomMatrix>(scope, object.into()) {
        let Some((entries, is_2d, read_only)) = state::scope(scope).and_then(|mut dom_scope| {
            let (state, mut no_gc) = dom_scope.state();
            state.dom.read(|cx| {
                let matrix = no_gc.unwrap::<dom::DomMatrix>(cx.gc, object)?;
                let (entries, is_2d) = cx.matrix(matrix);
                Some((entries, is_2d, cx.is_read_only_matrix(matrix)))
            })
        }) else {
            return false;
        };
        out.write_uint32(DOM_MATRIX_TAG);
        out.write_uint32(u32::from(read_only));
        out.write_uint32(u32::from(is_2d));
        if is_2d {
            // Geometry §5: serialize only the 6 2D components so deserializing
            // restores canonical +0.0 / 1.0 for 3D entries.
            for v in [
                entries[0],
                entries[1],
                entries[4],
                entries[5],
                entries[12],
                entries[13],
            ] {
                out.write_double(v);
            }
        } else {
            for v in entries {
                out.write_double(v);
            }
        }
        return true;
    }
    false
}

fn read_doubles<const N: usize>(input: &dyn ValueDeserializerHelper) -> Option<[f64; N]> {
    let mut out = [0.0; N];
    for slot in &mut out {
        if !input.read_double(slot) {
            return None;
        }
    }
    Some(out)
}

fn read_bool_flag(input: &dyn ValueDeserializerHelper) -> Option<bool> {
    let mut flag = 0;
    if !input.read_uint32(&mut flag) {
        return None;
    }
    match flag {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Reads an inline serialized Geometry Interface object into the current realm.
fn read_geometry_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tag: u32,
    input: &dyn ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    match tag {
        DOM_POINT_TAG => {
            let read_only = read_bool_flag(input)?;
            let values = read_doubles::<4>(input)?;
            let mut scope = state::scope(scope)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let point = cx.new_point_of(values, read_only);
                    let obj = dom::ObjectRef::DomPoint(point);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            Some(crate::front::wrapper_of(&mut scope, &root, interface))
        }
        DOM_RECT_TAG => {
            let read_only = read_bool_flag(input)?;
            let values = read_doubles::<4>(input)?;
            let mut scope = state::scope(scope)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let rect = cx.new_rect_of(values, read_only);
                    let obj = dom::ObjectRef::DomRect(rect);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            Some(crate::front::wrapper_of(&mut scope, &root, interface))
        }
        DOM_QUAD_TAG => {
            let p1 = read_doubles::<4>(input)?;
            let p2 = read_doubles::<4>(input)?;
            let p3 = read_doubles::<4>(input)?;
            let p4 = read_doubles::<4>(input)?;
            let mut scope = state::scope(scope)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let quad = cx.new_quad([p1, p2, p3, p4]);
                    let obj = dom::ObjectRef::DomQuad(quad);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            Some(crate::front::wrapper_of(&mut scope, &root, interface))
        }
        DOM_MATRIX_TAG => {
            let read_only = read_bool_flag(input)?;
            let is_2d = read_bool_flag(input)?;
            let entries = if is_2d {
                let [a, b, c, d, e, f] = read_doubles::<6>(input)?;
                [
                    a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0,
                ]
            } else {
                read_doubles::<16>(input)?
            };
            let mut scope = state::scope(scope)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let matrix = cx.new_matrix_of(entries, is_2d, read_only);
                    let obj = dom::ObjectRef::DomMatrix(matrix);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            Some(crate::front::wrapper_of(&mut scope, &root, interface))
        }
        _ => None,
    }
}

/// One transferred `ArrayBuffer` held inside a [`SerializedMessage`]:
/// same-process transfers keep the live `v8::BackingStore` zero-copy;
/// cross-process transfers stay as raw bytes + optional `max_byte_length`
/// until `deserialize_message` runs inside an entered `v8::Isolate` (avoiding
/// V8 allocation on bridge/IO threads and skipping virtual-address reservation
/// for unconsumed messages).
enum TransferredBuffer {
    Store(v8::SharedRef<v8::BackingStore>),
    Pending(dom_api::TransferredArrayBuffer),
}

impl TransferredBuffer {
    fn resizable_max_byte_length(&self) -> Option<u64> {
        match self {
            Self::Store(store) => store
                .is_resizable_by_user_javascript()
                .then(|| u64::try_from(store.max_byte_length()).unwrap_or(u64::MAX)),
            Self::Pending(buffer) => buffer.max_byte_length,
        }
    }

    fn byte_len(&self) -> Option<u64> {
        let len = match self {
            Self::Store(store) => store.byte_length(),
            Self::Pending(buffer) => buffer.bytes.len(),
        };
        u64::try_from(len).ok()
    }
}

/// Checks whether the resizable buffers in `buffers` satisfy
/// `max_byte_length >= byte_len` and combined `max_byte_length <=
/// MAX_RESIZABLE_ARRAY_BUFFER_BYTES`.
fn transferred_resizable_within_limit(buffers: &[TransferredBuffer]) -> bool {
    let mut total_max: u64 = 0;
    for buffer in buffers {
        let Some(max) = buffer.resizable_max_byte_length() else {
            continue;
        };
        let Some(len) = buffer.byte_len() else {
            return false;
        };
        if max < len {
            return false;
        }
        let Some(sum) = total_max.checked_add(max) else {
            return false;
        };
        if sum > dom_api::MAX_RESIZABLE_ARRAY_BUFFER_BYTES {
            return false;
        }
        total_max = sum;
    }
    true
}

/// The backing stores of the `ArrayBuffer`s a message transfers, the
/// `SharedArrayBuffer`s it shares, the compiled `WebAssembly.Module`s it
/// clones, the `ImageBitmap`s it transfers or clones (transferred indices
/// first, then cloned), and the `OffscreenCanvas`es it transfers, each in
/// order (`SerializedMessage::transferred`, which only this engine reads).
struct Transferred {
    buffers: Vec<TransferredBuffer>,
    shared: Vec<v8::SharedRef<v8::BackingStore>>,
    wasm_modules: Vec<v8::CompiledWasmModule>,
    bitmaps: Vec<dom::ImageBitmapData>,
    offscreen_canvases: Vec<dom::TransferredOffscreenCanvas>,
    blobs: Vec<dom::BlobData>,
}

/// Checks `bitmaps` dimensions and combined RGBA8 byte size against
/// `MAX_TRANSFERRED_IMAGE_BITMAP_BYTES` before waiting on pending snapshots or
/// copying pixels for cross-process transfer.
fn encode_image_bitmaps(
    bitmaps: Vec<dom::ImageBitmapData>,
) -> Option<Vec<dom_api::TransferredImageBitmap>> {
    let mut total: u64 = 0;
    let mut expected_sizes = Vec::with_capacity(bitmaps.len());
    for bitmap in &bitmaps {
        let (width, height) = bitmap.size;
        if width == 0
            || height == 0
            || width > dom_api::MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
            || height > dom_api::MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
        {
            return None;
        }
        let expected = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))?;
        let sum = total.checked_add(expected)?;
        if sum > dom_api::MAX_TRANSFERRED_IMAGE_BITMAP_BYTES {
            return None;
        }
        total = sum;
        expected_sizes.push(usize::try_from(expected).ok()?);
    }
    let mut out = Vec::with_capacity(bitmaps.len());
    for (bitmap, expected) in bitmaps.into_iter().zip(expected_sizes) {
        let bytes = bitmap.copy_rgba8_bytes(expected)?;
        out.push(dom_api::TransferredImageBitmap {
            width: bitmap.size.0,
            height: bitmap.size.1,
            premultiplied: bitmap.premultiplied,
            bytes,
        });
    }
    Some(out)
}

fn clamp_wire_internal_port_count(count: usize, port_len: usize) -> u32 {
    u32::try_from(count.min(port_len)).unwrap_or(u32::MAX)
}

fn clamp_local_internal_port_count(count: u32, port_len: usize) -> usize {
    usize::try_from(count).unwrap_or(port_len).min(port_len)
}

fn locked_message(
    ports: Vec<dom_api::PortId>,
    internal_port_count: u32,
) -> dom_api::TransferableMessage {
    dom_api::TransferableMessage {
        ports,
        internal_port_count,
        locked_to_agent_cluster: true,
        ..Default::default()
    }
}

/// The engine's messages for the host's port bridge
/// (`dom_api::MessageCodec`): neither way needs an isolate, so it works on
/// whichever thread the bridge passes a port's message on.
pub(crate) struct Codec;

impl dom_api::MessageCodec for Codec {
    fn encode(
        &self,
        message: SerializedMessage,
        bridge: &dyn dom_api::PortBridge,
    ) -> dom_api::TransferableMessage {
        into_transferable(message, bridge)
    }

    fn decode(
        &self,
        message: dom_api::TransferableMessage,
        bridge: &dyn dom_api::PortBridge,
    ) -> SerializedMessage {
        from_transferable(message, bridge)
    }
}

/// `payload` as it crosses to another process: the contents of the
/// buffers it transfers copied out of their backing stores (which this
/// process then drops: the buffers are detached here), its ports' ends
/// the bridge's (which ships each by an id), and marked if it shares
/// memory (which nothing outside its agent cluster may read).
pub(crate) fn into_transferable(
    payload: SerializedMessage,
    bridge: &dyn dom_api::PortBridge,
) -> dom_api::TransferableMessage {
    let (buffers, shared, wasm_modules, bitmaps, offscreen_canvases, blobs) = payload
        .transferred
        .and_then(|transferred| transferred.downcast::<Transferred>().ok())
        .map_or_else(
            || {
                (
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                )
            },
            |transferred| {
                (
                    transferred.buffers,
                    transferred.shared,
                    transferred.wasm_modules,
                    transferred.bitmaps,
                    transferred.offscreen_canvases,
                    transferred.blobs,
                )
            },
        );
    let ports: Vec<_> = payload
        .ports
        .into_iter()
        .map(|end| bridge.export(end))
        .collect();
    let internal_port_count =
        clamp_wire_internal_port_count(payload.internal_port_count, ports.len());
    if !transferred_resizable_within_limit(&buffers)
        || offscreen_canvases.iter().any(|canvas| {
            canvas.placeholder.is_some()
                || canvas.width > dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION
                || canvas.height > dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION
        })
    {
        return locked_message(ports, internal_port_count);
    }
    let Some(image_bitmaps) = encode_image_bitmaps(bitmaps) else {
        return locked_message(ports, internal_port_count);
    };
    let wire_canvases: Vec<_> = offscreen_canvases
        .into_iter()
        .map(|canvas| dom_api::TransferredOffscreenCanvas {
            width: canvas.width,
            height: canvas.height,
        })
        .collect();
    let array_buffers = buffers
        .into_iter()
        .map(|buffer| match buffer {
            TransferredBuffer::Store(store) => {
                let max_byte_length = store
                    .is_resizable_by_user_javascript()
                    .then(|| u64::try_from(store.max_byte_length()).unwrap_or(u64::MAX));
                let bytes = bindings::copy_backing_store_bytes(&store, 0, store.byte_length())
                    .unwrap_or_default();
                dom_api::TransferredArrayBuffer {
                    bytes,
                    max_byte_length,
                }
            }
            TransferredBuffer::Pending(pending) => pending,
        })
        .collect();
    dom_api::TransferableMessage {
        data: payload.bytes,
        array_buffers,
        image_bitmaps,
        offscreen_canvases: wire_canvases,
        blobs,
        ports,
        internal_port_count,
        locked_to_agent_cluster: !shared.is_empty()
            || !wasm_modules.is_empty()
            || payload.agent_cluster.is_some(),
    }
}

/// A message from another process, as this one's: transferred `ArrayBuffer`s
/// remain pending until `deserialize_message` runs inside an entered isolate,
/// `ImageBitmap`s are re-wrapped into `gfx::ImageData` without touching V8,
/// its ports' ends the bridge's (the pipes it keeps to them), and, if it shares
/// memory, carried a placeholder `OffscreenCanvas`, or exceeded a cross-process
/// limit, an agent cluster no realm is of (its deserialization fails:
/// `messageerror`).
pub(crate) fn from_transferable(
    message: dom_api::TransferableMessage,
    bridge: &dyn dom_api::PortBridge,
) -> SerializedMessage {
    let ports: Vec<_> = message
        .ports
        .into_iter()
        .map(|id| bridge.import(id))
        .collect();
    let internal_port_count =
        clamp_local_internal_port_count(message.internal_port_count, ports.len());
    if message.locked_to_agent_cluster
        || !dom_api::image_bitmaps_within_limit(&message.image_bitmaps)
        || !dom_api::offscreen_canvases_within_limit(&message.offscreen_canvases)
    {
        return SerializedMessage {
            bytes: Vec::new(),
            transferred: None,
            ports,
            internal_port_count,
            agent_cluster: Some(Box::new(dom::AgentCluster::unique())),
        };
    }
    let buffers: Vec<_> = message
        .array_buffers
        .into_iter()
        .map(TransferredBuffer::Pending)
        .collect();
    let bitmaps: Vec<_> = message
        .image_bitmaps
        .into_iter()
        .map(|bitmap| {
            dom::ImageBitmapData::from_rgba8(
                (bitmap.width, bitmap.height),
                bitmap.bytes,
                bitmap.premultiplied,
                true,
            )
        })
        .collect();
    let offscreen_canvases: Vec<_> = message
        .offscreen_canvases
        .into_iter()
        .map(|canvas| dom::TransferredOffscreenCanvas {
            width: canvas.width,
            height: canvas.height,
            placeholder: None,
            dirty: false,
        })
        .collect();
    let blobs = message.blobs;
    let has_transferred = !buffers.is_empty()
        || !bitmaps.is_empty()
        || !offscreen_canvases.is_empty()
        || !blobs.is_empty();
    SerializedMessage {
        bytes: message.data,
        transferred: has_transferred.then(|| {
            Box::new(Transferred {
                buffers,
                shared: Vec::new(),
                wasm_modules: Vec::new(),
                bitmaps,
                offscreen_canvases,
                blobs,
            }) as Box<dyn std::any::Any + Send>
        }),
        ports,
        internal_port_count,
        agent_cluster: None,
    }
}

/// The agent cluster of `context`'s realm (`Cx::context_agent_cluster`):
/// one of its own for a context whose global isn't the DOM's.
fn agent_cluster_of(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> dom::AgentCluster {
    let own = dom::AgentCluster::unique;
    let Some(mut scope) = state::scope(scope) else {
        return own();
    };
    let Some(global) = crate::window::global_of(&mut scope, context) else {
        return own();
    };
    let (state, _) = scope.state();
    state
        .dom
        .read(|cx| cx.context_agent_cluster(cx.global_context(global.get(cx.gc))))
}

/// Throws a `DOMException` named `name` with `message`.
fn throw_dom_exception(scope: &mut v8::PinScope<'_, '_>, name: &str, message: &str) {
    if let Some(mut scope) = state::scope(scope) {
        crate::exception::throw_dom_exception(&mut scope, name, message);
    }
}

/// Throws a `DataCloneError` with `message`.
fn throw_data_clone_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    throw_dom_exception(scope, "DataCloneError", message);
}

/// The serializer's delegate: transferred ports, `ImageBitmap`s, and
/// `OffscreenCanvas`es (their wrappers, in order) are written as their places;
/// non-transferred `ImageBitmap`s are cloned into `cloned_bitmaps` (when not
/// for storage); any other platform object is a `DataCloneError`, as V8's own
/// refusals (a function) are. `SharedArrayBuffer`s and `WebAssembly.Module`s
/// are collected in `shared` and `wasm_modules`; all three side lists are
/// `None` for storage.
struct ForMessage<'a> {
    ports: Vec<v8::Global<v8::Object>>,
    transferred_bitmaps: Vec<v8::Global<v8::Object>>,
    offscreen_canvases: Vec<v8::Global<v8::Object>>,
    streams: Vec<(StreamTransferKind, v8::Global<v8::Object>, u32, u32)>,
    cloned_bitmaps: Option<&'a Cell<Vec<dom::ImageBitmapData>>>,
    cloned_blobs: Option<&'a Cell<Vec<dom::BlobData>>>,
    shared: Option<&'a Cell<Vec<v8::SharedRef<v8::BackingStore>>>>,
    wasm_modules: Option<&'a Cell<Vec<v8::CompiledWasmModule>>>,
}

impl v8::ValueSerializerImpl for ForMessage<'_> {
    fn throw_data_clone_error<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        message: v8::Local<'s, v8::String>,
    ) {
        let message = message.to_rust_string_lossy(scope);
        throw_data_clone_error(scope, &message);
    }

    // A DOM object's wrapper is an API wrapper, which V8 would otherwise
    // clone as a plain object.
    fn has_custom_host_object(&self, _isolate: &v8::Isolate) -> bool {
        true
    }

    fn is_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<bool> {
        Some(
            object.is_api_wrapper()
                || (object.internal_field_count() > 0
                    && crate::streams::common::stream_brand(scope, object.into()).is_some()),
        )
    }

    fn write_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        value_serializer: &dyn ValueSerializerHelper,
    ) -> Option<bool> {
        if write_dom_exception(scope, object, value_serializer) {
            return Some(true);
        }
        if write_crypto_key(scope, object, value_serializer)? {
            return Some(true);
        }
        if write_geometry_object(scope, object, value_serializer) {
            return Some(true);
        }
        let place = self
            .ports
            .iter()
            .position(|port| v8::Local::new(scope, port).strict_equals(object.into()));
        if let Some(place) = place {
            value_serializer.write_uint32(PORT_TAG);
            value_serializer.write_uint32(u32::try_from(place).unwrap_or(u32::MAX));
            return Some(true);
        }
        if let Some(place) = self
            .transferred_bitmaps
            .iter()
            .position(|bitmap| v8::Local::new(scope, bitmap).strict_equals(object.into()))
        {
            value_serializer.write_uint32(IMAGE_BITMAP_TAG);
            value_serializer.write_uint32(u32::try_from(place).unwrap_or(u32::MAX));
            return Some(true);
        }
        if let Some(place) = self
            .offscreen_canvases
            .iter()
            .position(|canvas| v8::Local::new(scope, canvas).strict_equals(object.into()))
        {
            value_serializer.write_uint32(OFFSCREEN_CANVAS_TAG);
            value_serializer.write_uint32(u32::try_from(place).unwrap_or(u32::MAX));
            return Some(true);
        }
        if let Some((kind, _, first, second)) = self
            .streams
            .iter()
            .find(|(_, stream, _, _)| v8::Local::new(scope, stream).strict_equals(object.into()))
        {
            match kind {
                StreamTransferKind::Readable => {
                    value_serializer.write_uint32(READABLE_STREAM_TAG);
                    value_serializer.write_uint32(*first);
                }
                StreamTransferKind::Writable => {
                    value_serializer.write_uint32(WRITABLE_STREAM_TAG);
                    value_serializer.write_uint32(*first);
                }
                StreamTransferKind::Transform => {
                    value_serializer.write_uint32(TRANSFORM_STREAM_TAG);
                    value_serializer.write_uint32(*first);
                    value_serializer.write_uint32(*second);
                }
            }
            return Some(true);
        }
        if bindings::is_wrapper::<dom::ImageBitmap>(scope, object.into()) {
            let Some(cloned_bitmaps) = self.cloned_bitmaps else {
                throw_data_clone_error(scope, "An ImageBitmap can not be serialized for storage.");
                return None;
            };
            enum CloneState {
                Detached,
                Tainted,
                Ok(dom::ImageBitmapData),
            }
            let clone_state = state::scope(scope).map_or(CloneState::Detached, |mut dom_scope| {
                let (state, mut no_gc) = dom_scope.state();
                state.dom.read(|cx| {
                    let Some(bitmap) = no_gc.unwrap::<dom::ImageBitmap>(cx.gc, object) else {
                        return CloneState::Detached;
                    };
                    cx.with_image_bitmap_data(bitmap, |data| {
                        if !data.origin_clean {
                            CloneState::Tainted
                        } else {
                            CloneState::Ok(data.clone())
                        }
                    })
                    .unwrap_or(CloneState::Detached)
                })
            });
            let data = match clone_state {
                CloneState::Detached => {
                    throw_data_clone_error(
                        scope,
                        "An ImageBitmap is detached and could not be cloned.",
                    );
                    return None;
                }
                CloneState::Tainted => {
                    throw_data_clone_error(
                        scope,
                        "The ImageBitmap could not be cloned because it is not origin-clean.",
                    );
                    return None;
                }
                CloneState::Ok(data) => data,
            };
            let mut list = cloned_bitmaps.take();
            let id = self
                .transferred_bitmaps
                .len()
                .checked_add(list.len())
                .and_then(|index| u32::try_from(index).ok());
            if let Some(id) = id {
                list.push(data);
                cloned_bitmaps.set(list);
                value_serializer.write_uint32(IMAGE_BITMAP_TAG);
                value_serializer.write_uint32(id);
                return Some(true);
            }
            cloned_bitmaps.set(list);
            throw_data_clone_error(scope, "Too many ImageBitmaps to clone.");
            return None;
        }
        if bindings::is_wrapper::<dom::Blob>(scope, object.into())
            && let Some(cloned_blobs) = self.cloned_blobs
        {
            let data = state::scope(scope).and_then(|mut dom_scope| {
                let (state, mut no_gc) = dom_scope.state();
                state.dom.read(|cx| {
                    let blob = no_gc.unwrap::<dom::Blob>(cx.gc, object)?;
                    Some(cx.blob_data(blob).clone())
                })
            });
            let Some(data) = data else {
                throw_data_clone_error(scope, "A Blob object could not be cloned.");
                return None;
            };
            let mut list = cloned_blobs.take();
            let id = u32::try_from(list.len()).ok();
            if let Some(id) = id {
                list.push(data);
                cloned_blobs.set(list);
                value_serializer.write_uint32(BLOB_INDEX_TAG);
                value_serializer.write_uint32(id);
                return Some(true);
            }
            cloned_blobs.set(list);
            throw_data_clone_error(scope, "Too many Blobs to clone.");
            return None;
        }
        let message = match crate::streams::common::stream_brand(scope, object.into()) {
            Some(Brand::ReadableStream) => {
                "A ReadableStream could not be cloned because it was not transferred.".to_owned()
            }
            Some(Brand::WritableStream) => {
                "A WritableStream could not be cloned because it was not transferred.".to_owned()
            }
            Some(Brand::TransformStream) => {
                "A TransformStream could not be cloned because it was not transferred.".to_owned()
            }
            _ => {
                let name = object.get_constructor_name().to_rust_string_lossy(scope);
                if name == "MessagePort" {
                    // Blink's message.
                    "A MessagePort could not be cloned because it was not transferred.".to_owned()
                } else if name == "OffscreenCanvas" {
                    "An OffscreenCanvas could not be cloned because it was not transferred."
                        .to_owned()
                } else {
                    format!("{name} object could not be cloned.")
                }
            }
        };
        throw_data_clone_error(scope, &message);
        None
    }

    /// HTML's `StructuredSerializeInternal` of a `SharedArrayBuffer`: not
    /// for storage, and from a realm with the cross-origin isolated
    /// capability alone (the current one's: Blink's
    /// `V8ScriptValueSerializer::GetSharedArrayBufferId`, its messages).
    fn get_shared_array_buffer_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        shared_array_buffer: v8::Local<'s, v8::SharedArrayBuffer>,
    ) -> Option<u32> {
        let Some(shared) = self.shared else {
            throw_data_clone_error(
                scope,
                "A SharedArrayBuffer can not be serialized for storage.",
            );
            return None;
        };
        let context = scope.get_current_context();
        if !crate::conditional_features::shared_array_buffer_allowed(scope, context) {
            throw_data_clone_error(
                scope,
                "SharedArrayBuffer transfer requires self.crossOriginIsolated.",
            );
            return None;
        }
        let mut stores = shared.take();
        let id = u32::try_from(stores.len()).ok();
        if id.is_some() {
            stores.push(shared_array_buffer.get_backing_store());
        }
        shared.set(stores);
        // More than a `u32` numbers: the rest can't be told apart.
        if id.is_none() {
            throw_data_clone_error(scope, "Too many SharedArrayBuffers to clone.");
        }
        id
    }

    /// WebAssembly JS API's serialization steps for `WebAssembly.Module`:
    /// not for storage, and locked to the sender's agent cluster (Blink's
    /// `V8ScriptValueSerializer::GetWasmModuleTransferId`).
    fn get_wasm_module_transfer_id(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        module: v8::Local<v8::WasmModuleObject>,
    ) -> Option<u32> {
        let Some(wasm_modules) = self.wasm_modules else {
            throw_data_clone_error(
                scope,
                "A WebAssembly.Module can not be serialized for storage.",
            );
            return None;
        };
        let mut modules = wasm_modules.take();
        let id = u32::try_from(modules.len()).ok();
        if id.is_some() {
            modules.push(module.get_compiled_module());
        }
        wasm_modules.set(modules);
        if id.is_none() {
            throw_data_clone_error(scope, "Too many WebAssembly.Module objects to clone.");
        }
        id
    }
}

/// The deserializer's delegate: a host object is a transferred port, a
/// serialized/transferred `ImageBitmap`, a transferred `OffscreenCanvas`, or a
/// `DOMException`; a `SharedArrayBuffer` or `WebAssembly.Module`, by its id,
/// from `shared` or `wasm_modules`.
enum PendingReceiveStream {
    Readable(v8::Global<v8::Object>, Persistent<EventTargetImpl>),
    Writable(v8::Global<v8::Object>, Persistent<EventTargetImpl>),
}

impl PendingReceiveStream {
    fn into_port(self) -> Persistent<EventTargetImpl> {
        match self {
            Self::Readable(_, port) | Self::Writable(_, port) => port,
        }
    }
}

struct FromMessage<'a> {
    ports: Vec<v8::Global<v8::Object>>,
    hidden_ports: &'a Cell<Vec<Option<Persistent<EventTargetImpl>>>>,
    pending_streams: &'a Cell<Vec<PendingReceiveStream>>,
    shared: &'a [v8::SharedRef<v8::BackingStore>],
    wasm_modules: &'a [v8::CompiledWasmModule],
    bitmaps: Cell<Vec<Option<dom::ImageBitmapData>>>,
    offscreen_canvases: Cell<Vec<Option<dom::TransferredOffscreenCanvas>>>,
    blobs: &'a [dom::BlobData],
}

impl FromMessage<'_> {
    fn push_pending_stream(&self, entry: PendingReceiveStream) {
        let mut list = self.pending_streams.take();
        list.push(entry);
        self.pending_streams.set(list);
    }
}

fn close_hidden_ports(
    scope: &mut v8::PinScope<'_, '_>,
    ports: impl IntoIterator<Item = Persistent<EventTargetImpl>>,
) {
    let mut iter = ports.into_iter().peekable();
    if iter.peek().is_none() {
        return;
    }
    if let Some(st) = bindings::isolate_state_mut::<state::State>(scope) {
        st.dom.mutate(|cx| {
            for port in iter {
                cx.close_message_port(port.get(cx.gc));
            }
        });
    }
}

fn take_slot<T>(cell: &Cell<Vec<Option<T>>>, place: u32) -> Option<T> {
    let index = usize::try_from(place).ok()?;
    let mut items = cell.take();
    let taken = items.get_mut(index).and_then(Option::take);
    cell.set(items);
    taken
}

impl v8::ValueDeserializerImpl for FromMessage<'_> {
    fn get_shared_array_buffer_from_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        transfer_id: u32,
    ) -> Option<v8::Local<'s, v8::SharedArrayBuffer>> {
        let store = self.shared.get(usize::try_from(transfer_id).ok()?)?;
        Some(v8::SharedArrayBuffer::with_backing_store(scope, store))
    }

    fn get_wasm_module_from_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        clone_id: u32,
    ) -> Option<v8::Local<'s, v8::WasmModuleObject>> {
        let module = self.wasm_modules.get(usize::try_from(clone_id).ok()?)?;
        v8::WasmModuleObject::from_compiled_module(scope, module)
    }

    fn read_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value_deserializer: &dyn ValueDeserializerHelper,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (mut tag, mut place) = (0, 0);
        if !value_deserializer.read_uint32(&mut tag) {
            return None;
        }
        if tag == DOM_EXCEPTION_TAG || tag == QUOTA_EXCEEDED_ERROR_TAG {
            return read_dom_exception(scope, tag, value_deserializer);
        }
        if tag == CRYPTO_KEY_TAG {
            return read_crypto_key(scope, value_deserializer);
        }
        if matches!(
            tag,
            DOM_POINT_TAG | DOM_RECT_TAG | DOM_QUAD_TAG | DOM_MATRIX_TAG
        ) {
            return read_geometry_object(scope, tag, value_deserializer);
        }
        if !value_deserializer.read_uint32(&mut place) {
            return None;
        }
        if tag == PORT_TAG {
            let port = self.ports.get(usize::try_from(place).ok()?)?;
            return Some(v8::Local::new(scope, port));
        }
        if tag == READABLE_STREAM_TAG {
            let port = take_slot(self.hidden_ports, place)?;
            let Some(stream) = crate::streams::alloc_deserialized_readable(scope) else {
                close_hidden_ports(scope, [port]);
                return None;
            };
            self.push_pending_stream(PendingReceiveStream::Readable(
                v8::Global::new(scope, stream),
                port,
            ));
            return Some(stream);
        }
        if tag == WRITABLE_STREAM_TAG {
            let port = take_slot(self.hidden_ports, place)?;
            let Some(stream) = crate::streams::alloc_deserialized_writable(scope) else {
                close_hidden_ports(scope, [port]);
                return None;
            };
            self.push_pending_stream(PendingReceiveStream::Writable(
                v8::Global::new(scope, stream),
                port,
            ));
            return Some(stream);
        }
        if tag == TRANSFORM_STREAM_TAG {
            let mut writable_place = 0;
            if !value_deserializer.read_uint32(&mut writable_place) {
                return None;
            }
            let readable_port = take_slot(self.hidden_ports, place)?;
            let Some(writable_port) = take_slot(self.hidden_ports, writable_place) else {
                close_hidden_ports(scope, [readable_port]);
                return None;
            };
            let Some((readable, writable, stream)) =
                crate::streams::alloc_deserialized_transform(scope)
            else {
                close_hidden_ports(scope, [readable_port, writable_port]);
                return None;
            };
            self.push_pending_stream(PendingReceiveStream::Readable(
                v8::Global::new(scope, readable),
                readable_port,
            ));
            self.push_pending_stream(PendingReceiveStream::Writable(
                v8::Global::new(scope, writable),
                writable_port,
            ));
            return Some(stream);
        }
        if tag == BLOB_INDEX_TAG {
            let data = self.blobs.get(usize::try_from(place).ok()?)?.clone();
            let mut scope = state::scope(scope)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let blob = cx.create_blob(data);
                    let obj = dom::ObjectRef::Blob(blob);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            return Some(crate::front::wrapper_of(&mut scope, &root, interface));
        }
        if tag == IMAGE_BITMAP_TAG {
            let data = take_slot(&self.bitmaps, place)?;
            let mut scope = state::scope(scope)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let bitmap = cx.create_image_bitmap_object(data);
                    let obj = dom::ObjectRef::ImageBitmap(bitmap);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            return Some(crate::front::wrapper_of(&mut scope, &root, interface));
        }
        if tag == OFFSCREEN_CANVAS_TAG {
            let entry = take_slot(&self.offscreen_canvases, place)?;
            if entry.width > dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION
                || entry.height > dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION
            {
                return None;
            }
            let context = scope.get_current_context();
            let mut scope = state::scope(scope)?;
            let global = crate::window::global_of(&mut scope, context)?;
            let (root, interface) = {
                let (state, _) = scope.state_mut();
                state.dom.mutate(|cx| {
                    let exec = cx.global_context(global.get(cx.gc));
                    let canvas = cx.create_offscreen_canvas_from_transfer(exec, entry);
                    let obj = dom::ObjectRef::EventTarget(canvas);
                    (
                        cx.root_object(obj),
                        dom_api::interface_of(&dom_api::ApiCx::new(cx), obj),
                    )
                })
            };
            return Some(crate::front::wrapper_of(&mut scope, &root, interface));
        }
        None
    }
}

/// What a transfer list argument is (`dom_api::TransferArg`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferForm {
    Sequence,
    Options,
    SequenceOrOptions,
}

/// The items of a transfer list, `value` as `form` says: a sequence
/// of objects (undefined: none; anything else that isn't one, or an item
/// that isn't an object, a `TypeError`), or an
/// options dictionary whose `transfer` is one (undefined or null, or no
/// `transfer`: none), or either (an iterable object is the sequence, as
/// WebIDL's overload resolution has it). `None` if it threw.
fn transfer_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    form: TransferForm,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    if value.is_undefined() {
        return Some(Vec::new());
    }
    let options = match form {
        TransferForm::Sequence => false,
        TransferForm::Options => true,
        TransferForm::SequenceOrOptions => match v8::Local::<v8::Object>::try_from(value) {
            Ok(object) => {
                let iterator = v8::Symbol::get_iterator(scope);
                object.get(scope, iterator.into())?.is_undefined()
            }
            Err(_) => value.is_null(),
        },
    };
    let mut list = value;
    if options {
        let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
            // Null is the dictionary's defaults; another primitive a
            // `TypeError` as for any dictionary.
            if value.is_null() {
                return Some(Vec::new());
            }
            crate::throw_type_error(
                scope,
                "The provided value is not of type 'StructuredSerializeOptions'.",
            );
            return None;
        };
        let key = v8::String::new(scope, "transfer")?;
        list = object.get(scope, key.into())?;
        if list.is_undefined() {
            return Some(Vec::new());
        }
    }
    let mut items = Vec::new();
    crate::observable_array::for_each_item(scope, list, |scope, item| {
        // WebIDL's `sequence<object>`: each converted as it is taken, a
        // primitive (null among them) a `TypeError` then, before any is
        // looked at as a transferable.
        if !item.is_object() {
            crate::throw_type_error(
                scope,
                &format!("Value at index {} is not an object.", items.len()),
            );
            return None;
        }
        items.push(item);
        Some(())
    })?;
    Some(items)
}

/// `value` serialized for a message with `transfer`'s ports and
/// `ArrayBuffer`s transferred (HTML's `StructuredSerializeWithTransfer`), in
/// the spec's order: the transfer list first, anything but a port or a
/// buffer, a duplicate or `source` (the posting port) a `DataCloneError`;
/// then the value; then, as serializing may have run script, a buffer
/// detached or not detachable, a port shipped or closed, a
/// `DataCloneError` too; then the buffers are detached, their backing
/// stores going with the message. The serialization and the ports' wrappers
/// (the operation ships them); `None` with the exception pending.
pub(crate) fn serialize_message<'s>(
    scope: &mut Scope<'_, 's, '_>,
    value: v8::Local<'s, v8::Value>,
    transfer: v8::Local<'s, v8::Value>,
    form: TransferForm,
    source: Option<v8::Local<'s, v8::Object>>,
) -> Option<(SerializedMessage, Vec<v8::Local<'s, v8::Object>>)> {
    let items = transfer_items(scope.scope(), transfer, form)?;
    let cloned_bitmaps = Cell::new(Vec::new());
    let cloned_blobs = Cell::new(Vec::new());
    let shared = Cell::new(Vec::new());
    let wasm_modules = Cell::new(Vec::new());
    let mut ports: Vec<(usize, v8::Local<'s, v8::Object>)> = Vec::new();
    let mut buffers: Vec<(usize, v8::Local<'s, v8::ArrayBuffer>)> = Vec::new();
    let mut bitmaps: Vec<(usize, v8::Local<'s, v8::Object>)> = Vec::new();
    let mut offscreens: Vec<(usize, v8::Local<'s, v8::Object>)> = Vec::new();
    let mut streams: Vec<(
        usize,
        StreamTransferKind,
        v8::Local<'s, v8::Object>,
        u32,
        u32,
    )> = Vec::new();
    let mut seen_stream_ends: Vec<v8::Local<'s, v8::Object>> = Vec::new();
    let mut next_hidden_port: u32 = 0;
    for (index, item) in items.into_iter().enumerate() {
        if let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(item) {
            if buffers.iter().any(|(_, other)| other.strict_equals(item)) {
                throw_data_clone_error(
                    scope.scope(),
                    &format!(
                        "ArrayBuffer at index {index} is a duplicate of an earlier ArrayBuffer."
                    ),
                );
                return None;
            }
            buffers.push((index, buffer));
            continue;
        }
        if let Some(brand) = crate::streams::common::stream_brand(scope.scope(), item)
            && let Ok(object) = v8::Local::<v8::Object>::try_from(item)
        {
            match brand {
                Brand::ReadableStream | Brand::WritableStream => {
                    let kind_name = if brand == Brand::ReadableStream {
                        "ReadableStream"
                    } else {
                        "WritableStream"
                    };
                    if seen_stream_ends
                        .iter()
                        .any(|other| other.strict_equals(item))
                    {
                        throw_data_clone_error(
                            scope.scope(),
                            &format!(
                                "{kind_name} at index {index} is a duplicate of an earlier stream."
                            ),
                        );
                        return None;
                    }
                    let Some(next) = next_hidden_port.checked_add(1) else {
                        throw_data_clone_error(scope.scope(), "Too many streams to transfer.");
                        return None;
                    };
                    let kind = if brand == Brand::ReadableStream {
                        StreamTransferKind::Readable
                    } else {
                        StreamTransferKind::Writable
                    };
                    streams.push((index, kind, object, next_hidden_port, 0));
                    next_hidden_port = next;
                    seen_stream_ends.push(object);
                    continue;
                }
                Brand::TransformStream => {
                    let Some((readable, writable)) =
                        crate::streams::transform_ends(scope.scope(), object)
                    else {
                        throw_data_clone_error(
                            scope.scope(),
                            &format!("TransformStream at index {index} could not be transferred."),
                        );
                        return None;
                    };
                    if seen_stream_ends.iter().any(|other| {
                        other.strict_equals(readable.into()) || other.strict_equals(writable.into())
                    }) {
                        throw_data_clone_error(
                            scope.scope(),
                            &format!(
                                "TransformStream at index {index} is a duplicate of an earlier stream."
                            ),
                        );
                        return None;
                    }
                    let Some(second) = next_hidden_port.checked_add(1) else {
                        throw_data_clone_error(scope.scope(), "Too many streams to transfer.");
                        return None;
                    };
                    let Some(next) = second.checked_add(1) else {
                        throw_data_clone_error(scope.scope(), "Too many streams to transfer.");
                        return None;
                    };
                    streams.push((
                        index,
                        StreamTransferKind::Transform,
                        object,
                        next_hidden_port,
                        second,
                    ));
                    next_hidden_port = next;
                    seen_stream_ends.push(readable);
                    seen_stream_ends.push(writable);
                    continue;
                }
                _ => {}
            }
        }
        if bindings::is_wrapper::<dom::ImageBitmap>(scope.scope(), item)
            && let Ok(object) = v8::Local::<v8::Object>::try_from(item)
        {
            if bitmaps.iter().any(|(_, other)| other.strict_equals(item)) {
                throw_data_clone_error(
                    scope.scope(),
                    &format!(
                        "ImageBitmap at index {index} is a duplicate of an earlier ImageBitmap."
                    ),
                );
                return None;
            }
            bitmaps.push((index, object));
            continue;
        }
        match classify_event_target(scope, item) {
            Some(TransferTarget::Port(port)) => {
                let problem = if source.is_some_and(|source| source.strict_equals(item)) {
                    Some("contains the source port")
                } else if ports.iter().any(|(_, other)| other.strict_equals(item)) {
                    Some("is a duplicate of an earlier port")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    throw_data_clone_error(
                        scope.scope(),
                        &format!("Port at index {index} {problem}."),
                    );
                    return None;
                }
                ports.push((index, port));
            }
            Some(TransferTarget::OffscreenCanvas(canvas)) => {
                if offscreens
                    .iter()
                    .any(|(_, other)| other.strict_equals(item))
                {
                    throw_data_clone_error(
                        scope.scope(),
                        &format!(
                            "OffscreenCanvas at index {index} is a duplicate of an earlier OffscreenCanvas."
                        ),
                    );
                    return None;
                }
                offscreens.push((index, canvas));
            }
            None => {
                throw_data_clone_error(
                    scope.scope(),
                    &format!("Value at index {index} does not have a transferable type."),
                );
                return None;
            }
        }
    }
    let bytes = {
        let scope = scope.scope();
        let context = scope.get_current_context();
        let port_wrappers = ports
            .iter()
            .map(|(_, port)| v8::Global::new(scope, *port))
            .collect();
        let bitmap_wrappers = bitmaps
            .iter()
            .map(|(_, bitmap)| v8::Global::new(scope, *bitmap))
            .collect();
        let canvas_wrappers = offscreens
            .iter()
            .map(|(_, canvas)| v8::Global::new(scope, *canvas))
            .collect();
        let stream_wrappers = streams
            .iter()
            .map(|(_, kind, stream, first, second)| {
                (*kind, v8::Global::new(scope, *stream), *first, *second)
            })
            .collect();
        let serializer = v8::ValueSerializer::new(
            scope,
            Box::new(ForMessage {
                ports: port_wrappers,
                transferred_bitmaps: bitmap_wrappers,
                offscreen_canvases: canvas_wrappers,
                streams: stream_wrappers,
                cloned_bitmaps: Some(&cloned_bitmaps),
                cloned_blobs: Some(&cloned_blobs),
                shared: Some(&shared),
                wasm_modules: Some(&wasm_modules),
            }),
        );
        for (place, (_, buffer)) in buffers.iter().enumerate() {
            serializer.transfer_array_buffer(u32::try_from(place).unwrap_or(u32::MAX), *buffer);
        }
        serializer.write_header();
        match serializer.write_value(context, value) {
            Some(true) => serializer.release(),
            _ => return None,
        }
    };
    let mut problems: Vec<(usize, &'static str, String)> = buffers
        .iter()
        .filter_map(|(index, buffer)| {
            let problem = if buffer.was_detached() {
                "is already detached"
            } else if !buffer.is_detachable() {
                "is not detachable"
            } else {
                return None;
            };
            Some((
                *index,
                "DataCloneError",
                format!("ArrayBuffer at index {index} {problem}."),
            ))
        })
        .collect();
    for (index, port) in &ports {
        let unusable = {
            let (state, mut no_gc) = scope.state();
            state.dom.read(|cx| {
                no_gc
                    .unwrap::<EventTargetImpl>(cx.gc, *port)
                    .is_none_or(|port| cx.message_port_unusable(port))
            })
        };
        if unusable {
            problems.push((
                *index,
                "DataCloneError",
                format!("Port at index {index} is already detached."),
            ));
        }
    }
    for (index, bitmap) in &bitmaps {
        let problem = {
            let (state, mut no_gc) = scope.state();
            state.dom.read(|cx| {
                let Some(bitmap) = no_gc.unwrap::<dom::ImageBitmap>(cx.gc, *bitmap) else {
                    return Some("is already detached");
                };
                match cx.with_image_bitmap_data(bitmap, |data| data.origin_clean) {
                    None => Some("is already detached"),
                    Some(false) => Some("is not origin-clean"),
                    Some(true) => None,
                }
            })
        };
        if let Some(problem) = problem {
            problems.push((
                *index,
                "DataCloneError",
                format!("ImageBitmap at index {index} {problem}."),
            ));
        }
    }
    for (index, canvas) in &offscreens {
        let problem = {
            let (state, mut no_gc) = scope.state();
            state.dom.read(|cx| {
                let Some(canvas) = no_gc.unwrap::<EventTargetImpl>(cx.gc, *canvas) else {
                    return Some(("DataCloneError", "is already detached"));
                };
                match cx.offscreen_canvas_mode(canvas) {
                    dom::OffscreenCanvasMode::None => None,
                    dom::OffscreenCanvasMode::Detached => {
                        Some(("DataCloneError", "is already detached"))
                    }
                    dom::OffscreenCanvasMode::Context2d
                    | dom::OffscreenCanvasMode::BitmapRenderer
                    | dom::OffscreenCanvasMode::WebGl => {
                        Some(("InvalidStateError", "already has a rendering context"))
                    }
                }
            })
        };
        if let Some((exception, reason)) = problem {
            problems.push((
                *index,
                exception,
                format!("OffscreenCanvas at index {index} {reason}."),
            ));
        }
    }
    for (index, kind, stream, _, _) in &streams {
        let locked_kind = match kind {
            StreamTransferKind::Readable => {
                crate::streams::is_readable_locked(scope.scope(), *stream)
                    .then_some("ReadableStream")
            }
            StreamTransferKind::Writable => {
                crate::streams::is_writable_locked(scope.scope(), *stream)
                    .then_some("WritableStream")
            }
            StreamTransferKind::Transform => crate::streams::transform_ends(scope.scope(), *stream)
                .is_none_or(|(readable, writable)| {
                    crate::streams::is_readable_locked(scope.scope(), readable)
                        || crate::streams::is_writable_locked(scope.scope(), writable)
                })
                .then_some("TransformStream"),
        };
        if let Some(kind_name) = locked_kind {
            problems.push((
                *index,
                "DataCloneError",
                format!("{kind_name} at index {index} is locked and cannot be transferred."),
            ));
        }
    }
    problems.sort_by_key(|(index, _, _)| *index);
    if let Some((_, exception, message)) = problems.first() {
        throw_dom_exception(scope.scope(), exception, message);
        return None;
    }
    let stores: Vec<_> = buffers
        .iter()
        .map(|(_, buffer)| {
            let store = buffer.get_backing_store();
            buffer.detach(None);
            TransferredBuffer::Store(store)
        })
        .collect();
    let mut all_bitmaps: Vec<dom::ImageBitmapData> = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            bitmaps
                .iter()
                .filter_map(|(_, bitmap)| {
                    let bitmap = no_gc.unwrap::<dom::ImageBitmap>(cx.gc, *bitmap)?;
                    cx.take_image_bitmap_data(bitmap)
                })
                .collect()
        })
    };
    all_bitmaps.extend(cloned_bitmaps.into_inner());
    let transferred_canvases: Vec<dom::TransferredOffscreenCanvas> = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            offscreens
                .iter()
                .filter_map(|(_, canvas)| {
                    let canvas = no_gc.unwrap::<EventTargetImpl>(cx.gc, *canvas)?;
                    Some(cx.take_offscreen_canvas_for_transfer(canvas))
                })
                .collect()
        })
    };
    let blobs = cloned_blobs.into_inner();
    let shared = shared.into_inner();
    let wasm_modules = wasm_modules.into_inner();
    // Shared memory and compiled WebAssembly modules stay within the sender's
    // agent cluster.
    let agent_cluster = (!shared.is_empty() || !wasm_modules.is_empty()).then(|| {
        let scope = scope.scope();
        let context = scope.get_current_context();
        Box::new(agent_cluster_of(scope, context))
    });
    let has_transferred = !stores.is_empty()
        || !shared.is_empty()
        || !wasm_modules.is_empty()
        || !all_bitmaps.is_empty()
        || !transferred_canvases.is_empty()
        || !blobs.is_empty();
    let transferred = has_transferred.then(|| {
        Box::new(Transferred {
            buffers: stores,
            shared,
            wasm_modules,
            bitmaps: all_bitmaps,
            offscreen_canvases: transferred_canvases,
            blobs,
        }) as Box<dyn Any + Send>
    });
    let mut stream_ends = Vec::with_capacity(usize::try_from(next_hidden_port).unwrap_or(0));
    for (index, kind, stream, _, _) in &streams {
        let v8_scope = scope.scope();
        match kind {
            StreamTransferKind::Readable => {
                let Some(remote_end) = crate::streams::transfer_readable(v8_scope, *stream) else {
                    throw_data_clone_error(
                        v8_scope,
                        &format!("ReadableStream at index {index} could not be transferred."),
                    );
                    return None;
                };
                stream_ends.push(remote_end);
            }
            StreamTransferKind::Writable => {
                let Some(remote_end) = crate::streams::transfer_writable(v8_scope, *stream) else {
                    throw_data_clone_error(
                        v8_scope,
                        &format!("WritableStream at index {index} could not be transferred."),
                    );
                    return None;
                };
                stream_ends.push(remote_end);
            }
            StreamTransferKind::Transform => {
                let Some((readable_end, writable_end)) =
                    crate::streams::transfer_transform(v8_scope, *stream)
                else {
                    throw_data_clone_error(
                        v8_scope,
                        &format!("TransformStream at index {index} could not be transferred."),
                    );
                    return None;
                };
                stream_ends.push(readable_end);
                stream_ends.push(writable_end);
            }
        }
    }
    let internal_port_count = stream_ends.len();
    Some((
        SerializedMessage {
            bytes,
            transferred,
            ports: stream_ends,
            internal_port_count,
            agent_cluster,
        },
        ports.into_iter().map(|(_, port)| port).collect(),
    ))
}

/// Serializes an internal transferable-stream control frame with an empty
/// transfer list prefixed by `kind as u8` (WHATWG Streams §3.6.1).
pub(crate) fn serialize_stream_control<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: StreamControlKind,
    value: Option<v8::Local<'_, v8::Value>>,
) -> Result<SerializedMessage, v8::Local<'s, v8::Value>> {
    let Some(value) = value else {
        return Ok(SerializedMessage {
            bytes: vec![kind as u8],
            transferred: None,
            ports: Vec::new(),
            internal_port_count: 0,
            agent_cluster: None,
        });
    };
    let cloned_bitmaps = Cell::new(Vec::new());
    let cloned_blobs = Cell::new(Vec::new());
    let shared = Cell::new(Vec::new());
    let wasm_modules = Cell::new(Vec::new());
    let context = scope.get_current_context();
    let encoded = {
        v8::tc_scope!(let tc, scope);
        let value = v8::Local::new(tc, value);
        let serializer = v8::ValueSerializer::new(
            tc,
            Box::new(ForMessage {
                ports: Vec::new(),
                transferred_bitmaps: Vec::new(),
                offscreen_canvases: Vec::new(),
                streams: Vec::new(),
                cloned_bitmaps: Some(&cloned_bitmaps),
                cloned_blobs: Some(&cloned_blobs),
                shared: Some(&shared),
                wasm_modules: Some(&wasm_modules),
            }),
        );
        serializer.write_header();
        match serializer.write_value(context, value) {
            Some(true) => Ok(serializer.release()),
            _ => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
        }
    };
    let encoded = encoded?;
    let mut bytes = Vec::with_capacity(encoded.len().saturating_add(1));
    bytes.push(kind as u8);
    bytes.extend_from_slice(&encoded);
    let bitmaps = cloned_bitmaps.into_inner();
    let blobs = cloned_blobs.into_inner();
    let shared = shared.into_inner();
    let wasm_modules = wasm_modules.into_inner();
    let agent_cluster = (!shared.is_empty() || !wasm_modules.is_empty())
        .then(|| Box::new(agent_cluster_of(scope, context)));
    let has_transferred =
        !shared.is_empty() || !wasm_modules.is_empty() || !bitmaps.is_empty() || !blobs.is_empty();
    let transferred = has_transferred.then(|| {
        Box::new(Transferred {
            buffers: Vec::new(),
            shared,
            wasm_modules,
            bitmaps,
            offscreen_canvases: Vec::new(),
            blobs,
        }) as Box<dyn Any + Send>
    });
    Ok(SerializedMessage {
        bytes,
        transferred,
        ports: Vec::new(),
        internal_port_count: 0,
        agent_cluster,
    })
}

/// Decodes an internal transferable-stream control frame produced by
/// [`serialize_stream_control`]. Returns `None` on framing corruption,
/// agent-cluster mismatch, or V8 deserialization failure (surfaced as
/// `messageerror`).
pub(crate) fn deserialize_stream_control<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: SerializedMessage,
) -> Option<StreamControl<'s>> {
    let (&kind_byte, rest) = payload.bytes.split_first()?;
    let kind = StreamControlKind::from_byte(kind_byte)?;
    match kind {
        StreamControlKind::Pull | StreamControlKind::Close => {
            if !rest.is_empty() || payload.transferred.is_some() || payload.agent_cluster.is_some()
            {
                return None;
            }
            Some(match kind {
                StreamControlKind::Pull => StreamControl::Pull,
                StreamControlKind::Close => StreamControl::Close,
                StreamControlKind::Chunk | StreamControlKind::Error => return None,
            })
        }
        StreamControlKind::Chunk => {
            let value = deserialize_message_bytes(
                scope,
                rest,
                payload.transferred,
                payload.agent_cluster,
                Vec::new(),
                Vec::new(),
            )?;
            Some(StreamControl::Chunk(value))
        }
        StreamControlKind::Error => {
            let reason = deserialize_message_bytes(
                scope,
                rest,
                payload.transferred,
                payload.agent_cluster,
                Vec::new(),
                Vec::new(),
            )?;
            Some(StreamControl::Error(reason))
        }
    }
}

/// `value` serialized for storage (HTML's `StructuredSerializeForStorage`,
/// retaining any cloned `Blob` / `File` entries in the side table): nothing
/// transferred, non-storage platform objects throw `DataCloneError`. `None`
/// with the exception pending.
pub(crate) fn serialize_for_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<dom::StoredSerializedValue> {
    let cloned_blobs = Cell::new(Vec::new());
    let context = scope.get_current_context();
    let serializer = v8::ValueSerializer::new(
        scope,
        Box::new(ForMessage {
            ports: Vec::new(),
            transferred_bitmaps: Vec::new(),
            offscreen_canvases: Vec::new(),
            streams: Vec::new(),
            cloned_bitmaps: None,
            cloned_blobs: Some(&cloned_blobs),
            shared: None,
            wasm_modules: None,
        }),
    );
    serializer.write_header();
    let bytes = match serializer.write_value(context, value) {
        Some(true) => serializer.release(),
        _ => return None,
    };
    drop(serializer);
    Some(dom::StoredSerializedValue {
        bytes,
        blobs: cloned_blobs.into_inner(),
    })
}

/// Deserializes a [`dom::StoredSerializedValue`] produced by
/// [`serialize_for_storage`] inside `scope`'s current context.
pub(crate) fn deserialize_stored<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stored: dom::StoredSerializedValue,
) -> Option<v8::Local<'s, v8::Value>> {
    let transferred = (!stored.blobs.is_empty()).then(|| {
        Box::new(Transferred {
            buffers: Vec::new(),
            shared: Vec::new(),
            wasm_modules: Vec::new(),
            bitmaps: Vec::new(),
            offscreen_canvases: Vec::new(),
            blobs: stored.blobs,
        }) as Box<dyn Any + Send>
    });
    deserialize_message(
        scope,
        SerializedMessage {
            bytes: stored.bytes,
            transferred,
            ports: Vec::new(),
            internal_port_count: 0,
            agent_cluster: None,
        },
        Vec::new(),
        Vec::new(),
    )
}

enum TransferTarget<'s> {
    Port(v8::Local<'s, v8::Object>),
    OffscreenCanvas(v8::Local<'s, v8::Object>),
}

/// Classifies `value` if it wraps a transferable `EventTargetImpl`
/// (`MessagePort` or `OffscreenCanvas`).
fn classify_event_target<'s>(
    scope: &mut Scope<'_, 's, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<TransferTarget<'s>> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    if !bindings::is_wrapper::<EventTargetImpl>(scope.scope(), value) {
        return None;
    }
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let target = no_gc.unwrap::<EventTargetImpl>(cx.gc, object)?;
        if cx.is_message_port(target) {
            Some(TransferTarget::Port(object))
        } else if cx.is_offscreen_canvas(target) {
            Some(TransferTarget::OffscreenCanvas(object))
        } else {
            None
        }
    })
}

/// `payload` deserialized in the current context, its host objects
/// `ports`' wrappers, its transferred buffers new `ArrayBuffer`s of their
/// backing stores and its shared ones new `SharedArrayBuffer`s of theirs:
/// none if it doesn't deserialize, or if it shares memory of another agent
/// cluster than the current realm's (HTML's `StructuredDeserialize` of a
/// `SharedArrayBuffer`: a `DataCloneError`, a `messageerror` for a
/// message).
pub(crate) fn deserialize_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: SerializedMessage,
    ports: Vec<v8::Global<v8::Object>>,
    hidden_ports: Vec<Persistent<EventTargetImpl>>,
) -> Option<v8::Local<'s, v8::Value>> {
    deserialize_message_bytes(
        scope,
        &payload.bytes,
        payload.transferred,
        payload.agent_cluster,
        ports,
        hidden_ports,
    )
}

fn deserialize_message_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
    transferred: Option<Box<dyn Any + Send>>,
    agent_cluster: Option<Box<dom::AgentCluster>>,
    ports: Vec<v8::Global<v8::Object>>,
    hidden_ports: Vec<Persistent<EventTargetImpl>>,
) -> Option<v8::Local<'s, v8::Value>> {
    let context = scope.get_current_context();
    if let Some(cluster) = &agent_cluster
        && agent_cluster_of(scope, context) != **cluster
    {
        close_hidden_ports(scope, hidden_ports);
        return None;
    }
    let (stores, shared, wasm_modules, bitmaps, offscreen_canvases, blobs) = transferred
        .and_then(|transferred| transferred.downcast::<Transferred>().ok())
        .map_or_else(
            || {
                (
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                )
            },
            |transferred| {
                (
                    transferred.buffers,
                    transferred.shared,
                    transferred.wasm_modules,
                    transferred.bitmaps,
                    transferred.offscreen_canvases,
                    transferred.blobs,
                )
            },
        );
    let mut pending_max_total: u64 = 0;
    for entry in &stores {
        let TransferredBuffer::Pending(pending) = entry else {
            continue;
        };
        let Some(max) = pending.max_byte_length else {
            continue;
        };
        let Some(len) = u64::try_from(pending.bytes.len()).ok() else {
            close_hidden_ports(scope, hidden_ports);
            return None;
        };
        if max < len || usize::try_from(max).is_err() {
            close_hidden_ports(scope, hidden_ports);
            return None;
        }
        let Some(sum) = pending_max_total
            .checked_add(max)
            .filter(|&sum| sum <= dom_api::MAX_RESIZABLE_ARRAY_BUFFER_BYTES)
        else {
            close_hidden_ports(scope, hidden_ports);
            return None;
        };
        pending_max_total = sum;
    }
    if !hidden_ports.is_empty() {
        crate::streams::prewarm_transfer_interfaces(scope);
    }
    let hidden_ports = Cell::new(hidden_ports.into_iter().map(Some).collect());
    let pending_streams = Cell::new(Vec::new());
    v8::tc_scope!(let tc, scope);
    let deserializer = v8::ValueDeserializer::new(
        tc,
        Box::new(FromMessage {
            ports,
            hidden_ports: &hidden_ports,
            pending_streams: &pending_streams,
            shared: &shared,
            wasm_modules: &wasm_modules,
            bitmaps: Cell::new(bitmaps.into_iter().map(Some).collect()),
            offscreen_canvases: Cell::new(offscreen_canvases.into_iter().map(Some).collect()),
            blobs: &blobs,
        }),
        bytes,
    );
    let mut buffers_ok = true;
    for (place, entry) in stores.into_iter().enumerate() {
        let store = match entry {
            TransferredBuffer::Store(store) => store,
            TransferredBuffer::Pending(dom_api::TransferredArrayBuffer {
                bytes,
                max_byte_length: None,
            }) => bindings::new_backing_store(tc, &bytes),
            TransferredBuffer::Pending(dom_api::TransferredArrayBuffer {
                bytes,
                max_byte_length: Some(max),
            }) => {
                let Some(max) = usize::try_from(max).ok() else {
                    buffers_ok = false;
                    break;
                };
                let Some(store) = bindings::new_resizable_backing_store(tc, &bytes, max) else {
                    buffers_ok = false;
                    break;
                };
                store
            }
        };
        let buffer = v8::ArrayBuffer::with_backing_store(tc, &store);
        deserializer.transfer_array_buffer(u32::try_from(place).unwrap_or(u32::MAX), buffer);
    }
    let mut value = if buffers_ok {
        match deserializer.read_header(context) {
            Some(true) => deserializer.read_value(context),
            _ => None,
        }
    } else {
        None
    };
    drop(deserializer);
    close_hidden_ports(tc, hidden_ports.into_inner().into_iter().flatten());
    // Complete stream transfer-receiving steps outside `ValueDeserializer`'s
    // `DisallowJavascriptExecutionScope` (matching HTML's
    // `StructuredDeserializeWithTransfer`).
    let mut pending = pending_streams.into_inner().into_iter();
    let mut claimed_stream_ids = Vec::new();
    if value.is_some() {
        for entry in pending.by_ref() {
            let id = match entry {
                PendingReceiveStream::Readable(stream, port) => {
                    let stream = v8::Local::new(tc, stream);
                    crate::streams::finish_deserialize_readable(tc, stream, port)
                }
                PendingReceiveStream::Writable(stream, port) => {
                    let stream = v8::Local::new(tc, stream);
                    crate::streams::finish_deserialize_writable(tc, stream, port)
                }
            };
            let Some(callback_id) = id else {
                value = None;
                break;
            };
            claimed_stream_ids.push(callback_id);
        }
    }
    if value.is_none() {
        close_hidden_ports(tc, pending.map(PendingReceiveStream::into_port));
        for callback_id in claimed_stream_ids {
            crate::streams::teardown_stream_port(tc, callback_id);
        }
    }
    value.map(|value| v8::Local::new(tc, value))
}

struct BroadcastSharedObjects {
    shared: Vec<v8::SharedRef<v8::BackingStore>>,
    wasm_modules: Vec<v8::CompiledWasmModule>,
}

/// Serializes `value` for `BroadcastChannel.prototype.postMessage` (HTML §9.5
/// `StructuredSerialize`, no transfer list): supports plain JS values,
/// `DOMException`, `QuotaExceededError`, `CryptoKey`, cloned `Blob`/`File`,
/// cloned origin-clean `ImageBitmap`, and same-agent-cluster
/// `SharedArrayBuffer` / `WebAssembly.Module`. Returns `None` if it threw.
pub(crate) fn serialize_broadcast_message(
    scope: &mut Scope<'_, '_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<dom::BroadcastMessageData> {
    let raw = scope.scope();
    let context = raw.get_current_context();
    let cloned_bitmaps = Cell::new(Vec::new());
    let cloned_blobs = Cell::new(Vec::new());
    let shared = Cell::new(Vec::new());
    let wasm_modules = Cell::new(Vec::new());
    let serializer = v8::ValueSerializer::new(
        raw,
        Box::new(ForMessage {
            ports: Vec::new(),
            transferred_bitmaps: Vec::new(),
            offscreen_canvases: Vec::new(),
            streams: Vec::new(),
            cloned_bitmaps: Some(&cloned_bitmaps),
            cloned_blobs: Some(&cloned_blobs),
            shared: Some(&shared),
            wasm_modules: Some(&wasm_modules),
        }),
    );
    serializer.write_header();
    let bytes = match serializer.write_value(context, value) {
        Some(true) => serializer.release(),
        _ => return None,
    };
    drop(serializer);
    let shared = shared.into_inner();
    let wasm_modules = wasm_modules.into_inner();
    let has_shared = !shared.is_empty() || !wasm_modules.is_empty();
    let agent_cluster = has_shared.then(|| std::sync::Arc::new(agent_cluster_of(raw, context)));
    let engine_shared = has_shared.then(|| {
        std::sync::Arc::new(std::sync::Mutex::new(BroadcastSharedObjects {
            shared,
            wasm_modules,
        })) as std::sync::Arc<dyn Any + Send + Sync>
    });
    Some(dom::BroadcastMessageData {
        bytes: std::sync::Arc::from(bytes),
        blobs: std::sync::Arc::from(cloned_blobs.into_inner()),
        image_bitmaps: std::sync::Arc::from(cloned_bitmaps.into_inner()),
        engine_shared,
        agent_cluster,
        message_error: false,
    })
}

/// Deserializes a shared [`dom::BroadcastMessageData`] in `scope`'s current
/// context without mutating or consuming `payload`, so one serialization can
/// fan out to multiple same-process targets. Returns `None` (`messageerror`)
/// if `payload.message_error` is set, if its agent cluster differs from the
/// receiver realm's, or if V8 deserialization fails.
pub(crate) fn deserialize_broadcast_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &dom::BroadcastMessageData,
) -> Option<v8::Local<'s, v8::Value>> {
    if payload.message_error {
        return None;
    }
    let context = scope.get_current_context();
    if let Some(cluster) = &payload.agent_cluster
        && agent_cluster_of(scope, context) != **cluster
    {
        return None;
    }
    let shared_lock = payload
        .engine_shared
        .as_ref()
        .and_then(|any| any.downcast_ref::<std::sync::Mutex<BroadcastSharedObjects>>());
    let shared_guard = shared_lock.map(|mutex| {
        mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let (shared, wasm_modules): (
        &[v8::SharedRef<v8::BackingStore>],
        &[v8::CompiledWasmModule],
    ) = match shared_guard.as_deref() {
        Some(objects) => (&objects.shared, &objects.wasm_modules),
        None => (&[], &[]),
    };
    let hidden_ports = Cell::new(Vec::new());
    let pending_streams = Cell::new(Vec::new());
    v8::tc_scope!(let tc, scope);
    let deserializer = v8::ValueDeserializer::new(
        tc,
        Box::new(FromMessage {
            ports: Vec::new(),
            hidden_ports: &hidden_ports,
            pending_streams: &pending_streams,
            shared,
            wasm_modules,
            bitmaps: Cell::new(payload.image_bitmaps.iter().cloned().map(Some).collect()),
            offscreen_canvases: Cell::new(Vec::new()),
            blobs: &payload.blobs,
        }),
        &payload.bytes,
    );
    let value = match deserializer.read_header(context) {
        Some(true) => deserializer.read_value(context),
        _ => None,
    };
    drop(deserializer);
    drop(shared_guard);
    value.map(|value| v8::Local::new(tc, value))
}
