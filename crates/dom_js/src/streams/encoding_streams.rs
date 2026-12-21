//! WHATWG Encoding Standard transform streams (`TextDecoderStream` and
//! `TextEncoderStream`, corresponding to Blink's
//! `//third_party/blink/renderer/modules/encoding/text_decoder_stream.cc` and
//! `text_encoder_stream.cc`), plus the shared weak-finalized side table storing
//! native transform codec state inside [`super::common::StreamsCache`].

use std::cell::RefCell;
use std::rc::Rc;

use dom_api::{DecodeChunkError, decode_text_chunk};
use encoding_rs::Encoding;
use rustc_hash::FxHashMap;

use super::common::{
    Brand, base_interface_template, copy_buffer_source, define_generic_transform_getters,
    define_getter, get_bool, get_opt_field, make_closure, make_uint8_array, new_record,
    range_error, relevant_context, require_brand, set_bool, set_brand, set_field, set_i32,
    throw_type_error, type_error,
};
use super::source::{decode_source_id, encode_source_id};
use super::transform::{create_transform_stream_internal, transform_controller_enqueue};
use crate::state;
use crate::templates::string as v8_str;

// Internal field indices on `TextDecoderStream` (slot 0 is reserved for the
// wrapped `TransformStream` expected by `define_generic_transform_getters`).
const TDS_TRANSFORM: usize = 0;
const TDS_ENCODING: usize = 1;
const TDS_FATAL: usize = 2;
const TDS_IGNORE_BOM: usize = 3;
const TDS_FIELDS: usize = 4;

// Internal field indices on `TextEncoderStream`.
const TES_TRANSFORM: usize = 0;
const TES_FIELDS: usize = 1;

// Internal field indices on the hidden closure data token carrying `codec_id`
// (matches `source::decode_source_id`).
const CODEC_ID_LO: usize = 0;
const CODEC_ID_HI: usize = 1;
const CODEC_TOKEN_FIELDS: usize = 2;

const UTF8_REPLACEMENT: [u8; 3] = [0xEF, 0xBF, 0xBD];

/// Native state owned by a built-in JS `TransformStream` wrapper.
pub(super) enum NativeCodec {
    TextDecoder {
        decoder: encoding_rs::Decoder,
        encoding: &'static Encoding,
        fatal: bool,
    },
    TextEncoder {
        pending_high_surrogate: Option<u16>,
    },
    Compress(Box<super::compression_streams::Compressor>),
    Decompress(Box<super::compression_streams::Decompressor>),
}

struct CodecEntry {
    codec: NativeCodec,
    // Keeps the V8 weak callback armed until either explicit removal on
    // flush/cancel/error or collection of the token record.
    _weak: v8::Weak<v8::Object>,
}

/// Isolate-scoped table of live native transform stream codecs. Entries are
/// removed eagerly when a stream flushes, cancels, or errors, and pruned lazily
/// via `v8::Weak::with_finalizer` when an unfinished wrapper is garbage
/// collected. Holds no strong `v8::Global` references so cycles cannot leak.
pub(super) struct TransformCodecs {
    next_id: u64,
    entries: FxHashMap<u64, CodecEntry>,
    dead: Rc<RefCell<Vec<u64>>>,
}

impl Default for TransformCodecs {
    fn default() -> Self {
        Self {
            next_id: 1,
            entries: FxHashMap::default(),
            dead: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl TransformCodecs {
    fn alloc_id(&mut self) -> Option<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        Some(id)
    }

    pub(super) fn drain_dead(&mut self) {
        let dead_ids: Vec<u64> = self.dead.borrow_mut().drain(..).collect();
        for id in dead_ids {
            self.entries.remove(&id);
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.dead.borrow_mut().clear();
    }

    pub(crate) fn len_after_prune(&mut self) -> usize {
        self.drain_dead();
        self.entries.len()
    }
}

/// Stores `codec` in [`TransformCodecs`] bound to a freshly created 2-slot
/// hidden token record carrying `codec_id` in Smis.
pub(super) fn register_codec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    codec: NativeCodec,
) -> Option<v8::Local<'s, v8::Object>> {
    let token = new_record(scope, CODEC_TOKEN_FIELDS)?;
    let (codec_id, dead_weak) = {
        let mut dom_scope = state::scope(scope)?;
        let table = &mut dom_scope
            .state_mut()
            .0
            .caches
            .hosts
            .streams
            .transform_codecs;
        table.drain_dead();
        let id = table.alloc_id()?;
        (id, Rc::downgrade(&table.dead))
    };
    let (lo, hi) = encode_source_id(codec_id);
    set_i32(scope, token, CODEC_ID_LO, lo);
    set_i32(scope, token, CODEC_ID_HI, hi);
    let weak = v8::Weak::with_finalizer(
        scope,
        token,
        Box::new(move |_| {
            if let Some(dead) = dead_weak.upgrade() {
                dead.borrow_mut().push(codec_id);
            }
        }),
    );
    let mut dom_scope = state::scope(scope)?;
    dom_scope
        .state_mut()
        .0
        .caches
        .hosts
        .streams
        .transform_codecs
        .entries
        .insert(codec_id, CodecEntry { codec, _weak: weak });
    Some(token)
}

/// Removes and returns the codec identified by `codec_id`, draining any queued
/// GC tombstones first.
pub(super) fn remove_codec(scope: &mut v8::PinScope<'_, '_>, codec_id: u64) -> Option<NativeCodec> {
    let mut dom_scope = state::scope(scope)?;
    let table = &mut dom_scope
        .state_mut()
        .0
        .caches
        .hosts
        .streams
        .transform_codecs;
    table.drain_dead();
    table.entries.remove(&codec_id).map(|entry| entry.codec)
}

/// Runs `f` with mutable access to the live codec identified by `codec_id`.
/// Callers must never execute user JavaScript inside `f`.
pub(super) fn with_codec_mut<R>(
    scope: &mut v8::PinScope<'_, '_>,
    codec_id: u64,
    f: impl FnOnce(&mut NativeCodec) -> R,
) -> Option<R> {
    let mut dom_scope = state::scope(scope)?;
    let entry = dom_scope
        .state_mut()
        .0
        .caches
        .hosts
        .streams
        .transform_codecs
        .entries
        .get_mut(&codec_id)?;
    Some(f(&mut entry.codec))
}

/// Shared native `cancel` transformer algorithm that drops the codec entry
/// eagerly when either `readable.cancel()` or `writable.abort()` fires.
pub(super) fn codec_cancel_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(token) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let _ = remove_codec(scope, codec_id);
}

// ============================================================================
// Interface templates and prototypes
// ============================================================================

pub(crate) fn make_text_decoder_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "TextDecoderStream",
        0,
        TDS_FIELDS,
        construct_text_decoder_stream,
    )
}

pub(crate) fn make_text_encoder_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "TextEncoderStream",
        0,
        TES_FIELDS,
        construct_text_encoder_stream,
    )
}

pub(crate) fn populate_text_decoder_stream_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "encoding", tds_get_encoding);
    define_getter(scope, proto, "fatal", tds_get_fatal);
    define_getter(scope, proto, "ignoreBOM", tds_get_ignore_bom);
    define_generic_transform_getters(scope, proto, Brand::TextDecoderStream);
}

pub(crate) fn populate_text_encoder_stream_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "encoding", tes_get_encoding);
    define_generic_transform_getters(scope, proto, Brand::TextEncoderStream);
}

// ============================================================================
// Constructors and getters
// ============================================================================

fn construct_text_decoder_stream(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'TextDecoderStream': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let raw_label = args.get(0);
    let label = if raw_label.is_undefined() {
        "utf-8".to_owned()
    } else {
        match try_read_utf16(scope, raw_label) {
            Ok(Some(units)) => String::from_utf16_lossy(&units),
            Ok(None) => return,
            Err(()) => {
                let err = range_error(
                    scope,
                    "Failed to construct 'TextDecoderStream': Label exceeds available memory.",
                );
                scope.throw_exception(err);
                return;
            }
        }
    };
    let raw_options = args.get(1);
    let (fatal, ignore_bom) = if raw_options.is_undefined() || raw_options.is_null() {
        (false, false)
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(raw_options) {
        // WebIDL `TextDecoderOptions` members in lexicographical order.
        let fatal_key = v8_str(scope, "fatal");
        let Some(fatal_val) = obj.get(scope, fatal_key.into()) else {
            return;
        };
        let fatal = fatal_val.boolean_value(scope);
        let ignore_bom_key = v8_str(scope, "ignoreBOM");
        let Some(ignore_bom_val) = obj.get(scope, ignore_bom_key.into()) else {
            return;
        };
        let ignore_bom = ignore_bom_val.boolean_value(scope);
        (fatal, ignore_bom)
    } else {
        throw_type_error(
            scope,
            "Failed to construct 'TextDecoderStream': The provided value is not of type 'TextDecoderOptions'.",
        );
        return;
    };
    let Some(encoding) = Encoding::for_label_no_replacement(label.as_bytes()) else {
        let msg = format!(
            "Failed to construct 'TextDecoderStream': The encoding label provided ('{label}') is invalid."
        );
        let err = range_error(scope, &msg);
        scope.throw_exception(err);
        return;
    };
    let decoder = dom::new_text_decoder(encoding, ignore_bom);
    let Some(token) = register_codec(
        scope,
        NativeCodec::TextDecoder {
            decoder,
            encoding,
            fatal,
        },
    ) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let Some(transform_fn) = make_closure(scope, token.into(), tds_transform_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(flush_fn) = make_closure(scope, token.into(), tds_flush_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(cancel_fn) = make_closure(scope, token.into(), codec_cancel_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(ts) = create_transform_stream_internal(scope, transform_fn, flush_fn, cancel_fn)
    else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let this = args.this();
    let canonical = encoding.name().to_ascii_lowercase();
    let canonical_str = v8_str(scope, &canonical);
    set_brand(scope, this, Brand::TextDecoderStream);
    set_field(this, TDS_TRANSFORM, ts.into());
    set_field(this, TDS_ENCODING, canonical_str.into());
    set_bool(scope, this, TDS_FATAL, fatal);
    set_bool(scope, this, TDS_IGNORE_BOM, ignore_bom);
}

fn construct_text_encoder_stream(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'TextEncoderStream': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let Some(token) = register_codec(
        scope,
        NativeCodec::TextEncoder {
            pending_high_surrogate: None,
        },
    ) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let Some(transform_fn) = make_closure(scope, token.into(), tes_transform_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(flush_fn) = make_closure(scope, token.into(), tes_flush_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(cancel_fn) = make_closure(scope, token.into(), codec_cancel_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(ts) = create_transform_stream_internal(scope, transform_fn, flush_fn, cancel_fn)
    else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let this = args.this();
    set_brand(scope, this, Brand::TextEncoderStream);
    set_field(this, TES_TRANSFORM, ts.into());
}

fn tds_get_encoding(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(obj) = require_brand(
        scope,
        args.this().into(),
        Brand::TextDecoderStream,
        "Illegal invocation",
    ) else {
        return;
    };
    if let Some(encoding) = get_opt_field(scope, obj, TDS_ENCODING) {
        rv.set(encoding);
    }
}

fn tds_get_fatal(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(obj) = require_brand(
        scope,
        args.this().into(),
        Brand::TextDecoderStream,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set_bool(get_bool(scope, obj, TDS_FATAL));
}

fn tds_get_ignore_bom(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(obj) = require_brand(
        scope,
        args.this().into(),
        Brand::TextDecoderStream,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set_bool(get_bool(scope, obj, TDS_IGNORE_BOM));
}

fn tes_get_encoding(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    if require_brand(
        scope,
        args.this().into(),
        Brand::TextEncoderStream,
        "Illegal invocation",
    )
    .is_none()
    {
        return;
    }
    rv.set(v8_str(scope, "utf-8").into());
}

// ============================================================================
// Transform and flush algorithms (WHATWG Encoding §6.4 and §6.5)
// ============================================================================

fn tds_transform_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let (Ok(token), Ok(controller)) = (
        v8::Local::<v8::Object>::try_from(args.data()),
        v8::Local::<v8::Object>::try_from(args.get(1)),
    ) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let realm = relevant_context(scope, controller);
    let cs = &mut v8::ContextScope::new(scope, realm);
    let controller = v8::Local::new(cs, controller);
    let chunk = v8::Local::new(cs, args.get(0));
    let Ok(bytes) = copy_buffer_source(cs, chunk, true) else {
        let _ = remove_codec(cs, codec_id);
        let err = type_error(
            cs,
            "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'",
        );
        cs.throw_exception(err);
        return;
    };
    let decoded = with_codec_mut(cs, codec_id, |codec| match codec {
        NativeCodec::TextDecoder {
            decoder,
            encoding,
            fatal,
        } => Some((decode_text_chunk(decoder, *fatal, &bytes, false), *encoding)),
        NativeCodec::TextEncoder { .. } | NativeCodec::Compress(_) | NativeCodec::Decompress(_) => {
            None
        }
    })
    .flatten();
    let Some((result, encoding)) = decoded else {
        return;
    };
    finish_tds_output(cs, codec_id, controller, result, encoding);
}

fn tds_flush_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let (Ok(token), Ok(controller)) = (
        v8::Local::<v8::Object>::try_from(args.data()),
        v8::Local::<v8::Object>::try_from(args.get(0)),
    ) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let realm = relevant_context(scope, controller);
    let cs = &mut v8::ContextScope::new(scope, realm);
    let controller = v8::Local::new(cs, controller);
    let Some(NativeCodec::TextDecoder {
        mut decoder,
        encoding,
        fatal,
    }) = remove_codec(cs, codec_id)
    else {
        return;
    };
    let result = decode_text_chunk(&mut decoder, fatal, &[], true);
    finish_tds_output(cs, codec_id, controller, result, encoding);
}

fn finish_tds_output(
    scope: &mut v8::PinScope<'_, '_>,
    codec_id: u64,
    controller: v8::Local<'_, v8::Object>,
    result: Result<String, DecodeChunkError>,
    encoding: &'static Encoding,
) {
    match result {
        Ok(text) if text.is_empty() => {}
        Ok(text) => {
            let Some(js_str) = v8::String::new(scope, &text) else {
                let _ = remove_codec(scope, codec_id);
                let err = range_error(scope, "Decoded string exceeds maximum length.");
                scope.throw_exception(err);
                return;
            };
            let _ = transform_controller_enqueue(scope, controller, js_str.into());
        }
        Err(DecodeChunkError::Malformed) => {
            let _ = remove_codec(scope, codec_id);
            let msg = format!(
                "The encoded data was not valid for encoding {}.",
                encoding.name().to_ascii_lowercase()
            );
            let err = type_error(scope, &msg);
            scope.throw_exception(err);
        }
        Err(DecodeChunkError::Allocation) => {
            let _ = remove_codec(scope, codec_id);
            let err = range_error(scope, "Decoded output exceeds available memory.");
            scope.throw_exception(err);
        }
    }
}

fn tes_transform_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let (Ok(token), Ok(controller)) = (
        v8::Local::<v8::Object>::try_from(args.data()),
        v8::Local::<v8::Object>::try_from(args.get(1)),
    ) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let realm = relevant_context(scope, controller);
    let cs = &mut v8::ContextScope::new(scope, realm);
    let controller = v8::Local::new(cs, controller);
    let chunk = v8::Local::new(cs, args.get(0));
    // Convert before borrowing `TransformCodecs` because `ToString` may invoke
    // arbitrary author code (including synchronously cancelling this stream).
    let units = match try_read_utf16(cs, chunk) {
        Ok(Some(units)) => units,
        Ok(None) => {
            if !cs.is_execution_terminating() {
                let _ = remove_codec(cs, codec_id);
            }
            return;
        }
        Err(()) => {
            let _ = remove_codec(cs, codec_id);
            let err = range_error(cs, "Encoded input exceeds available memory.");
            cs.throw_exception(err);
            return;
        }
    };
    let encoded = with_codec_mut(cs, codec_id, |codec| match codec {
        NativeCodec::TextEncoder {
            pending_high_surrogate,
        } => Some(encode_utf16_stream_chunk(&units, pending_high_surrogate)),
        NativeCodec::TextDecoder { .. } | NativeCodec::Compress(_) | NativeCodec::Decompress(_) => {
            None
        }
    })
    .flatten();
    let Some(result) = encoded else {
        return;
    };
    let Some(bytes) = result else {
        let _ = remove_codec(cs, codec_id);
        let err = range_error(cs, "Encoded output exceeds available memory.");
        cs.throw_exception(err);
        return;
    };
    if bytes.is_empty() {
        return;
    }
    if let Some(array) = make_uint8_array(cs, bytes) {
        let _ = transform_controller_enqueue(cs, controller, array.into());
    }
}

fn tes_flush_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let (Ok(token), Ok(controller)) = (
        v8::Local::<v8::Object>::try_from(args.data()),
        v8::Local::<v8::Object>::try_from(args.get(0)),
    ) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let realm = relevant_context(scope, controller);
    let cs = &mut v8::ContextScope::new(scope, realm);
    let controller = v8::Local::new(cs, controller);
    let Some(NativeCodec::TextEncoder {
        pending_high_surrogate,
    }) = remove_codec(cs, codec_id)
    else {
        return;
    };
    if pending_high_surrogate.is_some()
        && let Some(array) = make_uint8_array(cs, UTF8_REPLACEMENT.to_vec())
    {
        let _ = transform_controller_enqueue(cs, controller, array.into());
    }
}

/// Converts `value` via `ToString` in `scope`'s current realm and reads raw
/// UTF-16 code units without replacing unpaired surrogates. Returns `Ok(None)`
/// when conversion throws or execution is terminating, and `Err(())` on OOM.
pub(super) fn try_read_utf16(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Result<Option<Vec<u16>>, ()> {
    let Some(string) = value.to_string(scope) else {
        return Ok(None);
    };
    let len = string.length();
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| ())?;
    buf.resize(len, 0);
    if len > 0 {
        string.write_v2(scope, 0, &mut buf, v8::WriteFlags::empty());
    }
    Ok(Some(buf))
}

/// Encodes raw UTF-16 `units` into UTF-8 bytes per WHATWG Encoding §6.5
/// (`encode and enqueue a chunk`), carrying a trailing high surrogate across
/// chunk boundaries in `pending_high` (leaving it intact across empty chunks).
fn encode_utf16_stream_chunk(units: &[u16], pending_high: &mut Option<u16>) -> Option<Vec<u8>> {
    if units.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    out.try_reserve(units.len()).ok()?;
    let mut utf8_buf = [0u8; 4];
    let mut idx = 0usize;
    if let Some(hi_unit) = pending_high.take() {
        let first = units[0];
        if let Some(ch) = combine_surrogates(hi_unit, first) {
            let encoded = ch.encode_utf8(&mut utf8_buf).as_bytes();
            out.try_reserve(encoded.len()).ok()?;
            out.extend_from_slice(encoded);
            idx = 1;
        } else {
            out.try_reserve(UTF8_REPLACEMENT.len()).ok()?;
            out.extend_from_slice(&UTF8_REPLACEMENT);
        }
    }
    while let Some(&unit) = units.get(idx) {
        idx = idx.checked_add(1)?;
        if let Ok(byte) = u8::try_from(unit)
            && byte < 0x80
        {
            out.try_reserve(1).ok()?;
            out.push(byte);
            continue;
        }
        if (0xD800..=0xDBFF).contains(&unit) {
            if let Some(&next) = units.get(idx) {
                if let Some(ch) = combine_surrogates(unit, next) {
                    idx = idx.checked_add(1)?;
                    let encoded = ch.encode_utf8(&mut utf8_buf).as_bytes();
                    out.try_reserve(encoded.len()).ok()?;
                    out.extend_from_slice(encoded);
                } else {
                    out.try_reserve(UTF8_REPLACEMENT.len()).ok()?;
                    out.extend_from_slice(&UTF8_REPLACEMENT);
                }
            } else {
                *pending_high = Some(unit);
            }
            continue;
        }
        if let Some(ch) = char::from_u32(u32::from(unit)) {
            let encoded = ch.encode_utf8(&mut utf8_buf).as_bytes();
            out.try_reserve(encoded.len()).ok()?;
            out.extend_from_slice(encoded);
        } else {
            out.try_reserve(UTF8_REPLACEMENT.len()).ok()?;
            out.extend_from_slice(&UTF8_REPLACEMENT);
        }
    }
    Some(out)
}

fn combine_surrogates(high: u16, low: u16) -> Option<char> {
    if !(0xD800..=0xDBFF).contains(&high) || !(0xDC00..=0xDFFF).contains(&low) {
        return None;
    }
    let hi = u32::from(high).checked_sub(0xD800)?;
    let lo = u32::from(low).checked_sub(0xDC00)?;
    let cp = 0x1_0000_u32
        .checked_add(hi.checked_shl(10)?)?
        .checked_add(lo)?;
    char::from_u32(cp)
}
