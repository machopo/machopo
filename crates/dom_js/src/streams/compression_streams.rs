//! WHATWG Compression Standard transform streams (`CompressionStream` and
//! `DecompressionStream`, corresponding to Blink's
//! `//third_party/blink/renderer/modules/compression/compression_stream.cc` and
//! `decompression_stream.cc`).
//!
//! Container framing is validated strictly here (`deflate` RFC 1950 rejecting
//! `FDICT`, `deflate-raw` RFC 1951, single-member `gzip` RFC 1952 with full
//! header/CRC32/ISIZE checks, and standard RFC 7932 `brotli` with
//! `large_window = false`), intentionally isolated from the lenient HTTP
//! `Content-Encoding` decoder in `net`.

use std::io::{self, Write};

use brotli::{BrotliDecompressStream, BrotliResult, BrotliState, CompressorWriter, HeapAlloc};
use flate2::{Compress, Compression, Crc, Decompress, FlushCompress, FlushDecompress, Status};

use super::common::{
    Brand, base_interface_template, copy_buffer_source, define_generic_transform_getters,
    make_closure, make_uint8_array, range_error, relevant_context, set_brand, set_field,
    throw_type_error, type_error,
};
use super::encoding_streams::{
    NativeCodec, codec_cancel_cb, register_codec, remove_codec, try_read_utf16, with_codec_mut,
};
use super::source::decode_source_id;
use super::transform::{create_transform_stream_internal, transform_controller_enqueue};

// Internal field index reserved for the wrapped `TransformStream` expected by
// `define_generic_transform_getters`.
const STREAM_TRANSFORM: usize = 0;
const STREAM_FIELDS: usize = 1;

const OUTPUT_STEP: usize = 32 * 1024;
const BROTLI_BUFFER_SIZE: usize = 16 * 1024;
// Balanced streaming quality: keeps pure-Rust compression responsive on large
// inputs while shrinking compressible payloads reliably.
const BROTLI_QUALITY: u32 = 5;
const BROTLI_LGWIN: u32 = 22;

const GZIP_HEADER: [u8; 10] = [0x1F, 0x8B, 0x08, 0, 0, 0, 0, 0, 0, 0xFF];
const GZIP_ID1: u8 = 0x1F;
const GZIP_ID2: u8 = 0x8B;
const GZIP_METHOD_DEFLATE: u8 = 0x08;
const GZIP_FLAG_FHCRC: u8 = 0x02;
const GZIP_FLAG_FEXTRA: u8 = 0x04;
const GZIP_FLAG_FNAME: u8 = 0x08;
const GZIP_FLAG_FCOMMENT: u8 = 0x10;
const GZIP_FLAG_RESERVED: u8 = 0xE0;

#[derive(Clone, Copy)]
enum CompressionFormat {
    Deflate,
    DeflateRaw,
    Gzip,
    Brotli,
}

enum CodecError {
    Corrupt(&'static str),
    ExtraInput,
    Allocation,
}

struct StepOutput {
    bytes: Vec<u8>,
    error: Option<CodecError>,
}

impl StepOutput {
    fn ok(bytes: Vec<u8>) -> Self {
        Self { bytes, error: None }
    }

    fn err(error: CodecError) -> Self {
        Self {
            bytes: Vec::new(),
            error: Some(error),
        }
    }
}

/// Sink wrapping a `Vec<u8>` that reports allocation exhaustion as
/// `io::ErrorKind::OutOfMemory` instead of aborting.
pub(super) struct TryReserveVec(Vec<u8>);

impl Write for TryReserveVec {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .try_reserve(buf.len())
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Streaming native compressor state held inside [`NativeCodec::Compress`].
pub(super) enum Compressor {
    Deflate(Compress),
    DeflateRaw(Compress),
    Gzip {
        inner: Compress,
        crc: Crc,
        header_written: bool,
    },
    Brotli(Box<CompressorWriter<TryReserveVec>>),
}

impl Compressor {
    fn new(format: CompressionFormat) -> Self {
        match format {
            CompressionFormat::Deflate => {
                Self::Deflate(Compress::new(Compression::default(), true))
            }
            CompressionFormat::DeflateRaw => {
                Self::DeflateRaw(Compress::new(Compression::default(), false))
            }
            CompressionFormat::Gzip => Self::Gzip {
                inner: Compress::new(Compression::default(), false),
                crc: Crc::new(),
                header_written: false,
            },
            CompressionFormat::Brotli => Self::Brotli(Box::new(CompressorWriter::new(
                TryReserveVec(Vec::new()),
                BROTLI_BUFFER_SIZE,
                BROTLI_QUALITY,
                BROTLI_LGWIN,
            ))),
        }
    }

    fn push(&mut self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        match self {
            Self::Deflate(inner) | Self::DeflateRaw(inner) => {
                deflate_step(inner, input, FlushCompress::None, &mut out)?;
            }
            Self::Gzip {
                inner,
                crc,
                header_written,
            } => {
                if !*header_written {
                    try_extend(&mut out, &GZIP_HEADER)?;
                    *header_written = true;
                }
                crc.update(input);
                deflate_step(inner, input, FlushCompress::None, &mut out)?;
            }
            Self::Brotli(writer) => {
                writer.write_all(input).map_err(map_brotli_write_error)?;
                out = std::mem::take(&mut writer.get_mut().0);
            }
        }
        Ok(out)
    }

    fn finish(self) -> Result<Vec<u8>, CodecError> {
        let mut out = Vec::new();
        match self {
            Self::Deflate(mut inner) | Self::DeflateRaw(mut inner) => {
                deflate_step(&mut inner, &[], FlushCompress::Finish, &mut out)?;
            }
            Self::Gzip {
                mut inner,
                crc,
                header_written,
            } => {
                if !header_written {
                    try_extend(&mut out, &GZIP_HEADER)?;
                }
                deflate_step(&mut inner, &[], FlushCompress::Finish, &mut out)?;
                try_extend(&mut out, &crc.sum().to_le_bytes())?;
                try_extend(&mut out, &crc.amount().to_le_bytes())?;
            }
            Self::Brotli(writer) => {
                let sink = writer.finish().map_err(map_brotli_write_error)?;
                out = sink.0;
            }
        }
        Ok(out)
    }
}

/// Streaming native decompressor state held inside [`NativeCodec::Decompress`].
pub(super) enum Decompressor {
    Deflate(DeflateDecompressor),
    Gzip(GzipDecompressor),
    Brotli(Box<BrotliDecompressor>),
}

impl Decompressor {
    fn new(format: CompressionFormat) -> Self {
        match format {
            CompressionFormat::Deflate => Self::Deflate(DeflateDecompressor::new(true)),
            CompressionFormat::DeflateRaw => Self::Deflate(DeflateDecompressor::new(false)),
            CompressionFormat::Gzip => Self::Gzip(GzipDecompressor::new()),
            CompressionFormat::Brotli => Self::Brotli(Box::new(BrotliDecompressor::new())),
        }
    }

    fn push(&mut self, input: &[u8]) -> StepOutput {
        if input.is_empty() {
            return StepOutput::ok(Vec::new());
        }
        match self {
            Self::Deflate(state) => state.push(input),
            Self::Gzip(state) => state.push(input),
            Self::Brotli(state) => state.push(input),
        }
    }

    fn finish(self) -> Result<(), CodecError> {
        let finished = match self {
            Self::Deflate(state) => state.finished,
            Self::Gzip(state) => matches!(state.phase, GzipPhase::Done),
            Self::Brotli(state) => state.finished,
        };
        if finished {
            Ok(())
        } else {
            Err(CodecError::Corrupt(
                "The compressed data was truncated or empty.",
            ))
        }
    }
}

pub(super) struct DeflateDecompressor {
    inner: Decompress,
    finished: bool,
}

impl DeflateDecompressor {
    fn new(zlib_header: bool) -> Self {
        Self {
            // `flate2::Decompress::new(true)` strictly rejects zlib headers
            // with `FDICT` set as soon as the second header byte arrives.
            inner: Decompress::new(zlib_header),
            finished: false,
        }
    }

    fn push(&mut self, input: &[u8]) -> StepOutput {
        let mut scratch = match try_alloc_scratch() {
            Ok(buf) => buf,
            Err(err) => return StepOutput::err(err),
        };
        let mut out = Vec::new();
        // Once completed, `flate2::Decompress` stays latched at `StreamEnd`
        // consuming 0 bytes, so subsequent non-empty chunks also trigger
        // `CodecError::ExtraInput` below.
        let outcome = match inflate_step(&mut self.inner, input, &mut scratch, &mut out, None) {
            Ok(outcome) => outcome,
            Err(err) => return StepOutput::err(err),
        };
        if outcome.stream_end {
            self.finished = true;
            if outcome.consumed < input.len() {
                return StepOutput {
                    bytes: out,
                    error: Some(CodecError::ExtraInput),
                };
            }
        }
        StepOutput::ok(out)
    }
}

enum GzipPhase {
    FixedHeader { buf: [u8; 10], len: usize },
    ExtraLen { buf: [u8; 2], len: usize },
    ExtraData { remaining: usize },
    Name,
    Comment,
    HeaderCrc { buf: [u8; 2], len: usize },
    Body,
    Trailer { buf: [u8; 8], len: usize },
    Done,
}

pub(super) struct GzipDecompressor {
    phase: GzipPhase,
    flags: u8,
    header_crc: Crc,
    body: Decompress,
    body_crc: Crc,
}

impl GzipDecompressor {
    fn new() -> Self {
        Self {
            phase: GzipPhase::FixedHeader {
                buf: [0; 10],
                len: 0,
            },
            flags: 0,
            header_crc: Crc::new(),
            body: Decompress::new(false),
            body_crc: Crc::new(),
        }
    }

    fn next_header_phase(&self, after_stage: u8) -> GzipPhase {
        // Use explicit RFC 1952 wire order rather than numeric flag bit values
        // because `FHCRC` (0x02) follows `FEXTRA` (0x04), `FNAME` (0x08), and
        // `FCOMMENT` (0x10) on the wire.
        if after_stage < 1 && self.flags & GZIP_FLAG_FEXTRA != 0 {
            return GzipPhase::ExtraLen {
                buf: [0; 2],
                len: 0,
            };
        }
        if after_stage < 2 && self.flags & GZIP_FLAG_FNAME != 0 {
            return GzipPhase::Name;
        }
        if after_stage < 3 && self.flags & GZIP_FLAG_FCOMMENT != 0 {
            return GzipPhase::Comment;
        }
        if after_stage < 4 && self.flags & GZIP_FLAG_FHCRC != 0 {
            return GzipPhase::HeaderCrc {
                buf: [0; 2],
                len: 0,
            };
        }
        GzipPhase::Body
    }

    fn maybe_hash_header(&mut self, slice: &[u8]) {
        if self.flags & GZIP_FLAG_FHCRC != 0 {
            self.header_crc.update(slice);
        }
    }

    fn push(&mut self, input: &[u8]) -> StepOutput {
        let mut scratch: Option<Vec<u8>> = None;
        let mut out = Vec::new();
        let mut offset = 0usize;
        while offset < input.len() {
            let rest = &input[offset..];
            match &mut self.phase {
                GzipPhase::FixedHeader { buf, len } => {
                    let taken = fill_fixed(buf, len, rest);
                    let Some(next_offset) = offset.checked_add(taken) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    if (*len >= 1 && buf[0] != GZIP_ID1)
                        || (*len >= 2 && buf[1] != GZIP_ID2)
                        || (*len >= 3 && buf[2] != GZIP_METHOD_DEFLATE)
                        || (*len >= 4 && buf[3] & GZIP_FLAG_RESERVED != 0)
                    {
                        return StepOutput::err(CodecError::Corrupt("Invalid gzip header."));
                    }
                    if *len == buf.len() {
                        let header = *buf;
                        self.flags = header[3];
                        self.maybe_hash_header(&header);
                        self.phase = self.next_header_phase(0);
                    }
                }
                GzipPhase::ExtraLen { buf, len } => {
                    let taken = fill_fixed(buf, len, rest);
                    let Some(next_offset) = offset.checked_add(taken) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    let completed = (*len == buf.len()).then_some(*buf);
                    self.maybe_hash_header(&rest[..taken]);
                    if let Some(raw_len) = completed {
                        let extra_len = usize::from(u16::from_le_bytes(raw_len));
                        self.phase = if extra_len > 0 {
                            GzipPhase::ExtraData {
                                remaining: extra_len,
                            }
                        } else {
                            self.next_header_phase(1)
                        };
                    }
                }
                GzipPhase::ExtraData { remaining } => {
                    let taken = rest.len().min(*remaining);
                    *remaining = remaining.saturating_sub(taken);
                    let done = *remaining == 0;
                    let Some(next_offset) = offset.checked_add(taken) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    self.maybe_hash_header(&rest[..taken]);
                    if done {
                        self.phase = self.next_header_phase(1);
                    }
                }
                GzipPhase::Name | GzipPhase::Comment => {
                    let stage = if matches!(self.phase, GzipPhase::Name) {
                        2
                    } else {
                        3
                    };
                    let (taken, found_nul) = match rest.iter().position(|&b| b == 0) {
                        Some(pos) => match pos.checked_add(1) {
                            Some(n) => (n, true),
                            None => return StepOutput::err(CodecError::Allocation),
                        },
                        None => (rest.len(), false),
                    };
                    let Some(next_offset) = offset.checked_add(taken) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    self.maybe_hash_header(&rest[..taken]);
                    if found_nul {
                        self.phase = self.next_header_phase(stage);
                    }
                }
                GzipPhase::HeaderCrc { buf, len } => {
                    let taken = fill_fixed(buf, len, rest);
                    let Some(next_offset) = offset.checked_add(taken) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    if *len == buf.len() {
                        let expected = u16::from_le_bytes(*buf);
                        let actual = (self.header_crc.sum() & 0xFFFF) as u16;
                        if expected != actual {
                            return StepOutput::err(CodecError::Corrupt(
                                "Invalid gzip header checksum.",
                            ));
                        }
                        self.phase = GzipPhase::Body;
                    }
                }
                GzipPhase::Body => {
                    let buf = match scratch.as_mut() {
                        Some(buf) => buf,
                        None => match try_alloc_scratch() {
                            Ok(buf) => scratch.insert(buf),
                            Err(err) => return StepOutput::err(err),
                        },
                    };
                    let outcome = match inflate_step(
                        &mut self.body,
                        rest,
                        buf,
                        &mut out,
                        Some(&mut self.body_crc),
                    ) {
                        Ok(outcome) => outcome,
                        Err(err) => return StepOutput::err(err),
                    };
                    let Some(next_offset) = offset.checked_add(outcome.consumed) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    if outcome.stream_end {
                        self.phase = GzipPhase::Trailer {
                            buf: [0; 8],
                            len: 0,
                        };
                    } else if outcome.consumed == 0 {
                        break;
                    }
                }
                GzipPhase::Trailer { buf, len } => {
                    let taken = fill_fixed(buf, len, rest);
                    let Some(next_offset) = offset.checked_add(taken) else {
                        return StepOutput::err(CodecError::Allocation);
                    };
                    offset = next_offset;
                    if *len == buf.len() {
                        let expected_crc = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                        let expected_size = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                        if expected_crc != self.body_crc.sum()
                            || expected_size != self.body_crc.amount()
                        {
                            return StepOutput::err(CodecError::Corrupt(
                                "Invalid gzip trailer checksum or length.",
                            ));
                        }
                        self.phase = GzipPhase::Done;
                    }
                }
                GzipPhase::Done => {
                    // Preserve verified bytes emitted before trailing input per
                    // WHATWG Compression §5.2 before surfacing the TypeError.
                    return StepOutput {
                        bytes: out,
                        error: Some(CodecError::ExtraInput),
                    };
                }
            }
        }
        StepOutput::ok(out)
    }
}

pub(super) struct BrotliDecompressor {
    state: BrotliState<HeapAlloc<u8>, HeapAlloc<u32>, HeapAlloc<brotli::HuffmanCode>>,
    finished: bool,
}

impl BrotliDecompressor {
    fn new() -> Self {
        let mut state = BrotliState::new(
            HeapAlloc::default(),
            HeapAlloc::default(),
            HeapAlloc::default(),
        );
        // `BrotliState::new` opts into non-standard large-window brotli by
        // default; restrict decoding to RFC 7932 (`lgwin <= 24`).
        state.large_window = false;
        Self {
            state,
            finished: false,
        }
    }

    fn push(&mut self, input: &[u8]) -> StepOutput {
        let mut scratch = match try_alloc_scratch() {
            Ok(buf) => buf,
            Err(err) => return StepOutput::err(err),
        };
        // Once completed, `BrotliDecompressStream` stays latched at
        // `ResultSuccess` without consuming bytes, so subsequent non-empty
        // chunks also hit `available_in > 0` below.
        let mut out = Vec::new();
        let mut available_in = input.len();
        let mut input_offset = 0usize;
        let mut total_out = 0usize;
        loop {
            let mut available_out = scratch.len();
            let mut output_offset = 0usize;
            let result = BrotliDecompressStream(
                &mut available_in,
                &mut input_offset,
                input,
                &mut available_out,
                &mut output_offset,
                &mut scratch,
                &mut total_out,
                &mut self.state,
            );
            if output_offset > 0
                && let Err(err) = try_extend(&mut out, &scratch[..output_offset])
            {
                return StepOutput::err(err);
            }
            match result {
                BrotliResult::NeedsMoreOutput => {}
                BrotliResult::NeedsMoreInput => break,
                BrotliResult::ResultSuccess => {
                    self.finished = true;
                    if available_in > 0 {
                        return StepOutput {
                            bytes: out,
                            error: Some(CodecError::ExtraInput),
                        };
                    }
                    break;
                }
                BrotliResult::ResultFailure => {
                    return StepOutput::err(CodecError::Corrupt("The brotli input is invalid."));
                }
            }
        }
        StepOutput::ok(out)
    }
}

struct InflateOutcome {
    consumed: usize,
    stream_end: bool,
}

fn deflate_step(
    inner: &mut Compress,
    input: &[u8],
    flush: FlushCompress,
    out: &mut Vec<u8>,
) -> Result<(), CodecError> {
    let mut scratch = try_alloc_scratch()?;
    let mut offset = 0usize;
    loop {
        let slice = input.get(offset..).unwrap_or_default();
        let before_in = inner.total_in();
        let before_out = inner.total_out();
        let status = inner
            .compress(slice, &mut scratch, flush)
            .map_err(|_| CodecError::Corrupt("Compression failed."))?;
        let consumed = usize::try_from(inner.total_in().saturating_sub(before_in))
            .map_err(|_| CodecError::Allocation)?;
        let produced = usize::try_from(inner.total_out().saturating_sub(before_out))
            .map_err(|_| CodecError::Allocation)?;
        offset = offset.checked_add(consumed).ok_or(CodecError::Allocation)?;
        if produced > 0 {
            try_extend(out, &scratch[..produced])?;
        }
        match (flush, status) {
            (_, Status::StreamEnd) => break,
            (FlushCompress::Finish, Status::Ok | Status::BufError) => {
                if consumed == 0 && produced == 0 {
                    return Err(CodecError::Corrupt("Compression failed to finish."));
                }
            }
            (_, Status::Ok | Status::BufError) => {
                if offset >= input.len() && produced < scratch.len() {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn inflate_step(
    inner: &mut Decompress,
    input: &[u8],
    scratch: &mut [u8],
    out: &mut Vec<u8>,
    mut crc: Option<&mut Crc>,
) -> Result<InflateOutcome, CodecError> {
    let mut offset = 0usize;
    loop {
        let slice = input.get(offset..).unwrap_or_default();
        let before_in = inner.total_in();
        let before_out = inner.total_out();
        let status = inner
            .decompress(slice, scratch, FlushDecompress::Sync)
            .map_err(|_| CodecError::Corrupt("The compressed input is invalid."))?;
        let consumed = usize::try_from(inner.total_in().saturating_sub(before_in))
            .map_err(|_| CodecError::Allocation)?;
        let produced = usize::try_from(inner.total_out().saturating_sub(before_out))
            .map_err(|_| CodecError::Allocation)?;
        offset = offset.checked_add(consumed).ok_or(CodecError::Allocation)?;
        if produced > 0 {
            let chunk = &scratch[..produced];
            if let Some(crc) = crc.as_deref_mut() {
                crc.update(chunk);
            }
            try_extend(out, chunk)?;
        }
        match status {
            Status::StreamEnd => {
                return Ok(InflateOutcome {
                    consumed: offset,
                    stream_end: true,
                });
            }
            Status::Ok | Status::BufError => {
                if consumed == 0 && produced == 0 {
                    return Ok(InflateOutcome {
                        consumed: offset,
                        stream_end: false,
                    });
                }
            }
        }
    }
}

fn fill_fixed<const N: usize>(buf: &mut [u8; N], len: &mut usize, src: &[u8]) -> usize {
    let need = N.saturating_sub(*len);
    let take = need.min(src.len());
    let end = len.saturating_add(take);
    buf[*len..end].copy_from_slice(&src[..take]);
    *len = end;
    take
}

fn try_alloc_scratch() -> Result<Vec<u8>, CodecError> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(OUTPUT_STEP)
        .map_err(|_| CodecError::Allocation)?;
    buf.resize(OUTPUT_STEP, 0);
    Ok(buf)
}

fn try_extend(out: &mut Vec<u8>, slice: &[u8]) -> Result<(), CodecError> {
    out.try_reserve(slice.len())
        .map_err(|_| CodecError::Allocation)?;
    out.extend_from_slice(slice);
    Ok(())
}

fn map_brotli_write_error(err: io::Error) -> CodecError {
    if err.kind() == io::ErrorKind::OutOfMemory {
        CodecError::Allocation
    } else {
        CodecError::Corrupt("Brotli compression failed.")
    }
}

// ============================================================================
// Interface templates and prototypes
// ============================================================================

pub(crate) fn make_compression_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "CompressionStream",
        1,
        STREAM_FIELDS,
        construct_compression_stream,
    )
}

pub(crate) fn make_decompression_stream_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "DecompressionStream",
        1,
        STREAM_FIELDS,
        construct_decompression_stream,
    )
}

pub(crate) fn populate_compression_stream_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_generic_transform_getters(scope, proto, Brand::CompressionStream);
}

pub(crate) fn populate_decompression_stream_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_generic_transform_getters(scope, proto, Brand::DecompressionStream);
}

// ============================================================================
// Constructors and transformer callbacks (WHATWG Compression §4 and §5)
// ============================================================================

fn parse_format(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    iface_name: &str,
) -> Option<CompressionFormat> {
    if !args.is_construct_call() {
        let msg = format!(
            "Failed to construct '{iface_name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
        );
        throw_type_error(scope, &msg);
        return None;
    }
    if args.length() < 1 {
        let msg =
            format!("Failed to construct '{iface_name}': 1 argument required, but only 0 present.");
        throw_type_error(scope, &msg);
        return None;
    }
    let units = match try_read_utf16(scope, args.get(0)) {
        Ok(Some(units)) => units,
        Ok(None) => return None,
        Err(()) => {
            let msg = format!(
                "Failed to construct '{iface_name}': Format string exceeds available memory."
            );
            let err = range_error(scope, &msg);
            scope.throw_exception(err);
            return None;
        }
    };
    let name = String::from_utf16_lossy(&units);
    match name.as_str() {
        "deflate" => Some(CompressionFormat::Deflate),
        "deflate-raw" => Some(CompressionFormat::DeflateRaw),
        "gzip" => Some(CompressionFormat::Gzip),
        "brotli" => Some(CompressionFormat::Brotli),
        other => {
            let msg = format!(
                "Failed to construct '{iface_name}': Unsupported compression format: '{other}'."
            );
            throw_type_error(scope, &msg);
            None
        }
    }
}

fn attach_codec(
    scope: &mut v8::PinScope<'_, '_>,
    this: v8::Local<'_, v8::Object>,
    brand: Brand,
    codec: NativeCodec,
    transform_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    flush_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(token) = register_codec(scope, codec) else {
        return;
    };
    let codec_id = decode_source_id(scope, token);
    let Some(transform_fn) = make_closure(scope, token.into(), transform_cb) else {
        let _ = remove_codec(scope, codec_id);
        return;
    };
    let Some(flush_fn) = make_closure(scope, token.into(), flush_cb) else {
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
    set_brand(scope, this, brand);
    set_field(this, STREAM_TRANSFORM, ts.into());
}

fn construct_compression_stream(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(format) = parse_format(scope, &args, "CompressionStream") else {
        return;
    };
    attach_codec(
        scope,
        args.this(),
        Brand::CompressionStream,
        NativeCodec::Compress(Box::new(Compressor::new(format))),
        cs_transform_cb,
        cs_flush_cb,
    );
}

fn construct_decompression_stream(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Some(format) = parse_format(scope, &args, "DecompressionStream") else {
        return;
    };
    attach_codec(
        scope,
        args.this(),
        Brand::DecompressionStream,
        NativeCodec::Decompress(Box::new(Decompressor::new(format))),
        ds_transform_cb,
        ds_flush_cb,
    );
}

fn cs_transform_cb(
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
    let Ok(bytes) = copy_buffer_source(cs, chunk, false) else {
        let _ = remove_codec(cs, codec_id);
        let err = type_error(
            cs,
            "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
        );
        cs.throw_exception(err);
        return;
    };
    let result = with_codec_mut(cs, codec_id, |codec| match codec {
        NativeCodec::Compress(compressor) => Some(compressor.push(&bytes)),
        _ => None,
    })
    .flatten();
    let Some(result) = result else {
        return;
    };
    match result {
        Ok(out) => enqueue_bytes(cs, codec_id, controller, out),
        Err(err) => {
            let _ = remove_codec(cs, codec_id);
            throw_codec_error(cs, err);
        }
    }
}

fn cs_flush_cb(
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
    let Some(NativeCodec::Compress(compressor)) = remove_codec(cs, codec_id) else {
        return;
    };
    match compressor.finish() {
        Ok(out) => enqueue_bytes(cs, codec_id, controller, out),
        Err(err) => throw_codec_error(cs, err),
    }
}

fn ds_transform_cb(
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
    let Ok(bytes) = copy_buffer_source(cs, chunk, false) else {
        let _ = remove_codec(cs, codec_id);
        let err = type_error(
            cs,
            "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
        );
        cs.throw_exception(err);
        return;
    };
    let step = with_codec_mut(cs, codec_id, |codec| match codec {
        NativeCodec::Decompress(decompressor) => Some(decompressor.push(&bytes)),
        _ => None,
    })
    .flatten();
    let Some(step) = step else {
        return;
    };
    if !enqueue_bytes_checked(cs, codec_id, controller, step.bytes) {
        return;
    }
    if let Some(err) = step.error {
        let _ = remove_codec(cs, codec_id);
        throw_codec_error(cs, err);
    }
}

fn ds_flush_cb(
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
    let Some(NativeCodec::Decompress(decompressor)) = remove_codec(cs, codec_id) else {
        return;
    };
    if let Err(err) = decompressor.finish() {
        throw_codec_error(cs, err);
    }
}

fn enqueue_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    codec_id: u64,
    controller: v8::Local<'_, v8::Object>,
    bytes: Vec<u8>,
) {
    let _ = enqueue_bytes_checked(scope, codec_id, controller, bytes);
}

fn enqueue_bytes_checked(
    scope: &mut v8::PinScope<'_, '_>,
    codec_id: u64,
    controller: v8::Local<'_, v8::Object>,
    bytes: Vec<u8>,
) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let Some(array) = make_uint8_array(scope, bytes) else {
        let _ = remove_codec(scope, codec_id);
        let err = range_error(scope, "Stream output exceeds available memory.");
        scope.throw_exception(err);
        return false;
    };
    let _ = transform_controller_enqueue(scope, controller, array.into());
    true
}

fn throw_codec_error(scope: &mut v8::PinScope<'_, '_>, err: CodecError) {
    let js_err = match err {
        CodecError::Corrupt(msg) => type_error(scope, msg),
        CodecError::ExtraInput => type_error(
            scope,
            "The input contains junk data after the end of the compressed stream.",
        ),
        CodecError::Allocation => range_error(scope, "Stream output exceeds available memory."),
    };
    scope.throw_exception(js_err);
}
