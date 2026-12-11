//! WHATWG Encoding API: `TextDecoder` and `TextEncoder` (Blink's
//! `modules/encoding/text_decoder.cc` and `text_encoder.cc`).

use elise::Gc;
use encoding_rs::{CoderResult, DecoderResult, Encoding};

use crate::interfaces::{TextDecodeOptions, TextDecoderOptions};
use crate::typed::{DomStr, EncodeIntoResult};
use crate::{ApiCx, ApiError};

/// `new TextDecoder(label = "utf-8", options = {})`.
///
/// Rejects unknown labels and the `replacement` encoding with `RangeError`
/// per WHATWG Encoding's `TextDecoder` constructor.
pub(crate) fn construct_decoder<'gc>(
    cx: &ApiCx<'_, 'gc>,
    label: Option<&str>,
    options: &TextDecoderOptions,
) -> Result<Gc<'gc, dom::TextDecoder>, ApiError> {
    let label = label.unwrap_or("utf-8");
    let Some(encoding) = Encoding::for_label_no_replacement(label.as_bytes()) else {
        return Err(ApiError::Range(format!(
            "Failed to construct 'TextDecoder': The encoding label provided ('{label}') is invalid."
        )));
    };
    Ok(cx.create_text_decoder(encoding, options.fatal, options.ignoreBOM))
}

/// `TextDecoder.prototype.encoding`: ASCII lowercase name of the encoding.
pub(crate) fn decoder_encoding<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::TextDecoder>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(
        cx.text_decoder_encoding(this).name().to_ascii_lowercase(),
    ))
}

/// `TextDecoder.prototype.fatal`.
pub(crate) fn decoder_fatal<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::TextDecoder>,
) -> Result<bool, ApiError> {
    Ok(cx.text_decoder_fatal(this))
}

/// `TextDecoder.prototype.ignoreBOM`.
pub(crate) fn decoder_ignore_bom<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::TextDecoder>,
) -> Result<bool, ApiError> {
    Ok(cx.text_decoder_ignore_bom(this))
}

/// Failure reported by [`decode_text_chunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeChunkError {
    /// Input bytes were invalid for the active encoding in `fatal` mode.
    Malformed,
    /// Output string buffer allocation failed.
    Allocation,
}

/// Incrementally decodes `bytes` through `decoder` (flushing pending trailing
/// state when `last` is `true`), shared between `TextDecoder.prototype.decode`
/// and `TextDecoderStream`.
pub fn decode_text_chunk(
    decoder: &mut encoding_rs::Decoder,
    fatal: bool,
    bytes: &[u8],
    last: bool,
) -> Result<String, DecodeChunkError> {
    let mut rest = bytes;
    let mut out = String::new();
    let mut min_room = 16usize;

    if fatal {
        loop {
            let room = decoder
                .max_utf8_buffer_length_without_replacement(rest.len())
                .unwrap_or(rest.len())
                .max(min_room);
            out.try_reserve(room)
                .map_err(|_| DecodeChunkError::Allocation)?;
            let (result, read) = decoder.decode_to_string_without_replacement(rest, &mut out, last);
            rest = &rest[read..];
            match result {
                DecoderResult::InputEmpty => return Ok(out),
                DecoderResult::OutputFull => {
                    if read == 0 {
                        min_room = min_room.saturating_mul(2);
                    }
                }
                DecoderResult::Malformed(_, _) => return Err(DecodeChunkError::Malformed),
            }
        }
    } else {
        loop {
            let room = decoder
                .max_utf8_buffer_length(rest.len())
                .unwrap_or(rest.len())
                .max(min_room);
            out.try_reserve(room)
                .map_err(|_| DecodeChunkError::Allocation)?;
            let (result, read, _) = decoder.decode_to_string(rest, &mut out, last);
            rest = &rest[read..];
            match result {
                CoderResult::InputEmpty => return Ok(out),
                CoderResult::OutputFull => {
                    if read == 0 {
                        min_room = min_room.saturating_mul(2);
                    }
                }
            }
        }
    }
}

/// `TextDecoder.prototype.decode(input, options = {})`.
pub(crate) fn decode<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::TextDecoder>,
    input: Option<Vec<u8>>,
    options: &TextDecodeOptions,
) -> Result<DomStr<'gc>, ApiError> {
    let encoding = cx.text_decoder_encoding(this);
    let fatal = cx.text_decoder_fatal(this);
    let ignore_bom = cx.text_decoder_ignore_bom(this);
    let bytes = input.as_deref().unwrap_or(&[]);
    let stream = options.stream;
    let last = !stream;

    cx.with_text_decoder_state(this, |state| {
        if !state.do_not_flush {
            state.decoder = dom::new_text_decoder(encoding, ignore_bom);
        }
        state.do_not_flush = stream;

        decode_text_chunk(&mut state.decoder, fatal, bytes, last)
            .map(DomStr::fresh)
            .map_err(|err| match err {
                DecodeChunkError::Malformed => ApiError::Type(format!(
                    "Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid for encoding {}.",
                    encoding.name().to_ascii_lowercase()
                )),
                DecodeChunkError::Allocation => ApiError::Range(
                    "Failed to execute 'decode' on 'TextDecoder': Decoded output exceeds available memory.".to_owned(),
                ),
            })
    })
}

/// `new TextEncoder()`.
pub(crate) fn construct_encoder<'gc>(
    cx: &ApiCx<'_, 'gc>,
) -> Result<Gc<'gc, dom::TextEncoder>, ApiError> {
    Ok(cx.create_text_encoder())
}

/// `TextEncoder.prototype.encoding`: always `"utf-8"`.
pub(crate) fn encoder_encoding<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, dom::TextEncoder>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh("utf-8"))
}

/// `TextEncoder.prototype.encode(input = "")`: returns a fresh `Uint8Array`
/// containing UTF-8 bytes of `input` (lone surrogates already replaced with
/// U+FFFD during WebIDL string conversion).
pub(crate) fn encode<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, dom::TextEncoder>,
    input: Option<&str>,
) -> Result<Vec<u8>, ApiError> {
    Ok(input.unwrap_or("").as_bytes().to_vec())
}

/// `TextEncoder.prototype.encodeInto(source, destination)`.
///
/// Computes the longest whole-scalar prefix of `source` (already converted to
/// USVString) whose UTF-8 encoding fits in `capacity` bytes, counting UTF-16
/// code units for `read` (lone surrogates were mapped to U+FFFD, whose
/// `len_utf16()` is 1, matching the original single code unit).
pub(crate) fn encode_into<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, dom::TextEncoder>,
    source: &str,
    capacity: usize,
) -> Result<EncodeIntoResult, ApiError> {
    let mut read = 0usize;
    let mut written = 0usize;
    for ch in source.chars() {
        let Some(next_written) = written.checked_add(ch.len_utf8()) else {
            break;
        };
        if next_written > capacity {
            break;
        }
        written = next_written;
        read = read.saturating_add(ch.len_utf16());
    }
    Ok(EncodeIntoResult {
        read,
        written,
        bytes: source.as_bytes()[..written].to_vec(),
    })
}
