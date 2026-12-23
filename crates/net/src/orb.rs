//! Opaque response blocking, following WHATWG Fetch's ORB algorithm without
//! the full JavaScript parser step (`services/network/public/cpp/orb/`): a
//! renderer's `no-cors` request's opaque response that is plainly HTML, XML,
//! JSON, never-sniffed, non-ok, unexpected partial content, or unconfirmed
//! under `nosniff` doesn't reach the renderer, which may not read it but
//! would hold it in its memory. Blocked responses become a network error,
//! `ERR_BLOCKED_BY_ORB`, across all destinations including `fetch()`.
//!
//! What isn't matched as image/audio/video magic bytes or blocked by headers
//! or confirmation sniffing is allowed ("fail open"): full ORB's final
//! JavaScript parse step is intentionally omitted.

use protocol::network::{NetError, NetErrorCode, RequestMode, ResourceRequest, ResponseTainting};

use crate::MediaUrls;
use crate::url_loader::Response;

/// How many of the body's first bytes are sniffed (MIME Sniffing §6).
const SNIFF_LENGTH: usize = 1445;

/// Read one byte past [`SNIFF_LENGTH`] so `ahead.len() <= SNIFF_LENGTH`
/// proves the entire response body ended within the sniff window.
const READ_AHEAD_LENGTH: usize = SNIFF_LENGTH + 1;

/// Why a response was blocked (Chromium's `BlockingDecisionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Blocked {
    NeverSniffedMimeType,
    NonOkStatus,
    NoSniffHeader,
    UnexpectedRangeResponse,
    SniffedAsHtml,
    SniffedAsXml,
    SniffedAsJson,
}

/// What the headers alone decide (Chromium's `Decision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Allow,
    Block(Blocked),
    /// It is of the middle of something, so its first bytes tell nothing:
    /// allowed if an earlier response from the same URL was sound or video.
    AllowIfMedia,
    SniffMore,
}

/// A MIME type's kind, as ORB sorts them (`GetCanonicalMimeType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Html,
    Xml,
    Json,
    Plain,
    NeverSniffed,
    Others,
}

/// Types the body is never sniffed for: blocked as they come (Fetch ORB
/// opaque-blocklisted-never-sniffed MIME types and Chromium's
/// `IsNeverSniffedMimeType`).
const NEVER_SNIFFED: &[&str] = &[
    "application/dash+xml",
    "application/gzip",
    "application/x-gzip",
    "application/zip",
    "text/event-stream",
    "application/msexcel",
    "application/mspowerpoint",
    "application/msword",
    "application/msword-template",
    "application/pdf",
    "application/vnd.apple.mpegurl",
    "application/vnd.ces-quickpoint",
    "application/vnd.ces-quicksheet",
    "application/vnd.ces-quickword",
    "application/vnd.ms-excel",
    "application/vnd.ms-excel.sheet.macroenabled.12",
    "application/vnd.ms-powerpoint",
    "application/vnd.ms-powerpoint.presentation.macroenabled.12",
    "application/vnd.ms-word",
    "application/vnd.ms-word.document.12",
    "application/vnd.ms-word.document.macroenabled.12",
    "application/vnd.msword",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.openxmlformats-officedocument.presentationml.template",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
    "application/vnd.presentation-openxml",
    "application/vnd.presentation-openxmlm",
    "application/vnd.spreadsheet-openxml",
    "application/vnd.wordprocessing-openxml",
    "audio/mpegurl",
    "audio/x-mpegurl",
    "text/csv",
    "text/pdf",
    "text/vtt",
    "application/proto",
    "application/rtf",
    "application/x-7z-compressed",
    "text/calendar",
    "text/rtf",
    "text/tab-separated-values",
    "text/vcard",
    "text/x-vcard",
    "multipart/signed",
    "multipart/byteranges",
];

/// `mime_type` (an essence, lowercase) as ORB sorts it: SVG stays out of XML,
/// and never-sniffed types (including `application/dash+xml` and `font/*`)
/// match before `+xml` / generic fallback.
fn kind(mime_type: &str) -> Kind {
    if mime_type == "image/svg+xml" {
        return Kind::Others;
    }
    if NEVER_SNIFFED.contains(&mime_type)
        || mime_type.starts_with("font/")
        || ["opendocument", "protobuf", "yaml"]
            .iter()
            .any(|part| mime_type.contains(part))
        || mime_type.ends_with("+proto")
    {
        return Kind::NeverSniffed;
    }
    match mime_type {
        "text/html" => Kind::Html,
        "application/json" | "text/json" | "application/json+protobuf" => Kind::Json,
        _ if mime_type.ends_with("+json") => Kind::Json,
        "application/xml" | "text/xml" => Kind::Xml,
        _ if mime_type.ends_with("+xml") => Kind::Xml,
        "text/plain" => Kind::Plain,
        _ => Kind::Others,
    }
}

/// Types an opaque response of is allowed whatever its body (Fetch ORB's
/// "opaque-safelisted MIME type"): stylesheets, SVG images, and raw audio or
/// video streams (excluding HLS playlists).
fn safelisted(mime_type: &str) -> bool {
    matches!(mime_type, "text/css" | "image/svg+xml" | "application/ogg")
        || (mime_type.starts_with("audio/")
            && !matches!(mime_type, "audio/mpegurl" | "audio/x-mpegurl"))
        || mime_type.starts_with("video/")
}

/// The MIME type ORB goes by: Fetch §2.2.5 "extract a MIME type", returning
/// the lowercase essence or `None` when `Content-Type` is absent or invalid.
fn mime_type(headers: &[(String, String)]) -> Option<String> {
    site::mime::extract_mime_type_from_headers(headers).map(|parsed| parsed.essence)
}

/// A `206` of the middle of a resource: its `Content-Range` starts after
/// its first byte.
fn range_from_the_middle(status: u16, headers: &[(String, String)]) -> bool {
    status == 206
        && headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
            .and_then(|(_, value)| value.trim().strip_prefix("bytes"))
            .and_then(|rest| rest.trim_start().split('-').next())
            .and_then(|first| first.trim().parse::<u64>().ok())
            .is_some_and(|first| first > 0)
}

/// What the response's head decides before inspecting the body (Fetch ORB
/// steps 3–4 and Chromium's `Init`).
fn decide(
    mime_type: Option<&str>,
    status: u16,
    nosniff: bool,
    headers: &[(String, String)],
) -> Decision {
    if !(200..300).contains(&status) {
        return Decision::Block(Blocked::NonOkStatus);
    }
    if let Some(mime_type) = mime_type {
        if safelisted(mime_type) {
            return Decision::Allow;
        }
        match kind(mime_type) {
            Kind::NeverSniffed => return Decision::Block(Blocked::NeverSniffedMimeType),
            Kind::Html | Kind::Json | Kind::Xml if status == 206 => {
                return Decision::Block(Blocked::UnexpectedRangeResponse);
            }
            Kind::Html | Kind::Json | Kind::Plain | Kind::Xml if nosniff => {
                return Decision::Block(Blocked::NoSniffHeader);
            }
            _ => {}
        }
    }
    if range_from_the_middle(status, headers) {
        return Decision::AllowIfMedia;
    }
    Decision::SniffMore
}

/// A sniffer's answer: the body starts with it, doesn't, or is too short
/// to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sniffed {
    Yes,
    No,
    Maybe,
}

fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data)
}

fn trim_leading_whitespace(data: &[u8]) -> &[u8] {
    let start = data
        .iter()
        .position(|byte| !b"\t\n\x0C\r ".contains(byte))
        .unwrap_or(data.len());
    data.get(start..).unwrap_or_default()
}

/// Whether `data` starts with one of `signatures` (Yes), might once more
/// of it comes (Maybe: it is a prefix of one), or doesn't (No).
fn matches_signature(data: &[u8], signatures: &[&[u8]], ignore_case: bool) -> Sniffed {
    let same = |a: &[u8], b: &[u8]| {
        if ignore_case {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let mut maybe = false;
    for signature in signatures {
        match data.get(..signature.len()) {
            Some(start) if same(start, signature) => return Sniffed::Yes,
            None if signature
                .get(..data.len())
                .is_some_and(|start| same(start, data)) =>
            {
                maybe = true;
            }
            _ => {}
        }
    }
    if maybe { Sniffed::Maybe } else { Sniffed::No }
}

/// Matches an ISO BMFF `ftyp` box whose major brand or any compatible brand
/// satisfies `matches_brand` (MIME Sniffing §6.2.1).
fn has_iso_bmff_brand(data: &[u8], matches_brand: impl Fn(&[u8; 4]) -> bool) -> bool {
    let Some(size_bytes) = data.get(..4).and_then(|s| <[u8; 4]>::try_from(s).ok()) else {
        return false;
    };
    let Ok(box_size) = usize::try_from(u32::from_be_bytes(size_bytes)) else {
        return false;
    };
    if box_size < 12 || box_size % 4 != 0 || data.len() < box_size {
        return false;
    }
    if data.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let Some(major) = data.get(8..12).and_then(|s| <[u8; 4]>::try_from(s).ok()) else {
        return false;
    };
    if matches_brand(&major) {
        return true;
    }
    let mut offset = 16usize;
    while let Some(end) = offset.checked_add(4) {
        if end > box_size {
            break;
        }
        if let Some(brand) = data
            .get(offset..end)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            && matches_brand(&brand)
        {
            return true;
        }
        offset = end;
    }
    false
}

/// WHATWG MIME Sniffing §6.1 image type pattern matching, plus AVIF ISO BMFF.
fn is_image_magic(data: &[u8]) -> bool {
    // ICO / CUR, BMP, GIF87a / GIF89a, PNG, JPEG.
    if data.starts_with(b"\x00\x00\x01\x00")
        || data.starts_with(b"\x00\x00\x02\x00")
        || data.starts_with(b"BM")
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || data.starts_with(b"\x89PNG\x0D\x0A\x1A\x0A")
        || data.starts_with(b"\xFF\xD8\xFF")
    {
        return true;
    }
    // WebP: `RIFF` + 4-byte size + `WEBPVP`.
    if data.get(..4) == Some(b"RIFF") && data.get(8..14) == Some(b"WEBPVP") {
        return true;
    }
    // AVIF / animated AVIF (`ftyp` box carrying `avif` or `avis`).
    has_iso_bmff_brand(data, |brand| brand == b"avif" || brand == b"avis")
}

/// WHATWG MIME Sniffing §6.2.2 WebM signature (`EBML` header + `DocType` `"webm"`).
fn matches_webm_signature(data: &[u8]) -> bool {
    if data.get(..4) != Some(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return false;
    }
    let limit = data.len().min(38);
    let mut iter = 4usize;
    while iter < limit {
        if data.get(iter..iter.saturating_add(2)) == Some(&[0x42, 0x82]) {
            let vint_pos = iter.saturating_add(2);
            if let Some(&first) = data.get(vint_pos)
                && first != 0
                && let Ok(leading) = usize::try_from(first.leading_zeros())
                && let Some(number_size) = leading.checked_add(1)
                && let Some(doc_start) = vint_pos.checked_add(number_size)
                && let Some(doc_end) = doc_start.checked_add(4)
                && data.get(doc_start..doc_end) == Some(b"webm")
            {
                return true;
            }
        }
        iter = iter.saturating_add(1);
    }
    false
}

/// Matches a single MPEG Layer III frame header at offset `s` (MIME Sniffing
/// §6.2.3), returning `(version, bitrate_idx, sample_rate_idx, pad)`.
fn match_mp3_header(data: &[u8], s: usize) -> Option<(u8, usize, usize, usize)> {
    let b0 = *data.get(s)?;
    let b1 = *data.get(s.checked_add(1)?)?;
    let b2 = *data.get(s.checked_add(2)?)?;
    let _ = data.get(s.checked_add(3)?)?;
    if b0 != 0xFF || (b1 & 0xE0) != 0xE0 {
        return None;
    }
    let layer = (b1 & 0x06) >> 1;
    if layer == 0 {
        return None;
    }
    let bit_rate = (b2 & 0xF0) >> 4;
    if bit_rate == 15 {
        return None;
    }
    let sample_rate = (b2 & 0x0C) >> 2;
    if sample_rate == 3 {
        return None;
    }
    // `final_layer = 4 - layer`; require Layer III (`(final_layer & 3) == 3`).
    let final_layer = 4u8.saturating_sub(layer);
    if (final_layer & 3) != 3 {
        return None;
    }
    let version = (b1 & 0x18) >> 3;
    let pad = (b2 & 0x02) >> 1;
    Some((
        version,
        usize::from(bit_rate),
        usize::from(sample_rate),
        usize::from(pad),
    ))
}

/// WHATWG MIME Sniffing §6.2.3 MP3 without ID3 signature: a valid Layer III
/// frame header at offset 0 followed by another valid header after its frame.
fn matches_mp3_without_id3(data: &[u8]) -> bool {
    const MP25_RATES: [u32; 15] = [
        0, 8_000, 16_000, 24_000, 32_000, 40_000, 48_000, 56_000, 64_000, 80_000, 96_000, 112_000,
        128_000, 144_000, 160_000,
    ];
    const MP3_RATES: [u32; 15] = [
        0, 32_000, 40_000, 48_000, 56_000, 64_000, 80_000, 96_000, 112_000, 128_000, 160_000,
        192_000, 224_000, 256_000, 320_000,
    ];
    const FREQS: [u32; 3] = [44_100, 48_000, 32_000];

    let Some((version, bitrate_idx, sample_rate_idx, pad)) = match_mp3_header(data, 0) else {
        return false;
    };
    let rates = if version == 1 {
        &MP25_RATES
    } else {
        &MP3_RATES
    };
    let scale: u32 = if version == 1 { 72 } else { 144 };
    let Some(&bitrate) = rates.get(bitrate_idx) else {
        return false;
    };
    let Some(&freq) = FREQS.get(sample_rate_idx) else {
        return false;
    };
    // `bitrate <= 320_000` and `scale <= 144`, so `bitrate * scale <= 46_080_000`
    // and `freq` is in `{44_100, 48_000, 32_000}` (nonzero).
    let Some(scaled) = bitrate.checked_mul(scale) else {
        return false;
    };
    let Some(frame_bytes) = scaled.checked_div(freq) else {
        return false;
    };
    let Ok(frame_len) = usize::try_from(frame_bytes) else {
        return false;
    };
    let Some(skip) = frame_len.checked_add(pad) else {
        return false;
    };
    skip >= 4 && match_mp3_header(data, skip).is_some()
}

/// WHATWG MIME Sniffing §6.2 audio or video type pattern matching, plus FLAC.
fn is_audio_or_video_magic(data: &[u8]) -> bool {
    if data.starts_with(b"ID3")
        || data.starts_with(b"OggS\x00")
        || data.starts_with(b"MThd\x00\x00\x00\x06")
        || data.starts_with(b"fLaC")
    {
        return true;
    }
    if data.get(..4) == Some(b"FORM") && data.get(8..12) == Some(b"AIFF") {
        return true;
    }
    if data.get(..4) == Some(b"RIFF") && matches!(data.get(8..12), Some(b"AVI ") | Some(b"WAVE")) {
        return true;
    }
    has_iso_bmff_brand(data, |brand| brand.starts_with(b"mp4"))
        || matches_webm_signature(data)
        || matches_mp3_without_id3(data)
}

/// Whether `data` matches a known image or audio/video magic-byte signature
/// (Fetch ORB step 8 / MIME Sniffing §6.1–6.2).
fn is_image_or_media_magic(data: &[u8]) -> bool {
    is_image_magic(data) || is_audio_or_video_magic(data)
}

/// HTML: one of the tags HTML documents start with, any case, after
/// whitespace and HTML comments (`<!--` alone isn't a signature: it is
/// valid JavaScript too). A comment skipped, scanning goes on at the end
/// of its line, as JavaScript would.
fn sniff_html(data: &[u8]) -> Sniffed {
    const SIGNATURES: &[&[u8]] = &[
        b"<!doctype html",
        b"<script",
        b"<html",
        b"<head",
        b"<iframe",
        b"<h1",
        b"<div",
        b"<font",
        b"<table",
        b"<a",
        b"<style",
        b"<title",
        b"<b",
        b"<p",
    ];
    let mut data = strip_bom(data);
    while !data.is_empty() {
        data = trim_leading_whitespace(data);
        let found = matches_signature(data, SIGNATURES, true);
        if found != Sniffed::No {
            return found;
        }
        match skip_html_comment(data) {
            Some(rest) => data = rest,
            None if b"<!--".starts_with(data) || data.starts_with(b"<!--") => {
                return Sniffed::Maybe;
            }
            None => return Sniffed::No,
        }
    }
    Sniffed::Maybe
}

/// `data` past the HTML comment it starts with, at the line terminator
/// after it (`\n`, `\r`, U+2028, U+2029); none if it doesn't start with
/// one, or the comment or its line doesn't end in `data`.
fn skip_html_comment(data: &[u8]) -> Option<&[u8]> {
    let inside = data.strip_prefix(b"<!--")?;
    let end = inside.windows(3).position(|three| three == b"-->")?;
    let after = inside.get(end.checked_add(3)?..)?;
    let line_end = (0..after.len()).find(|&i| {
        let rest = after.get(i..).unwrap_or_default();
        rest.starts_with(b"\n")
            || rest.starts_with(b"\r")
            || rest.starts_with("\u{2028}".as_bytes())
            || rest.starts_with("\u{2029}".as_bytes())
    })?;
    after.get(line_end..)
}

/// XML: `<?xml`, after whitespace, case sensitive.
fn sniff_xml(data: &[u8]) -> Sniffed {
    matches_signature(trim_leading_whitespace(strip_bom(data)), &[b"<?xml"], false)
}

/// JSON: an object's first key and its colon (`{ "key":`), whitespace
/// outside the string aside.
fn sniff_json(data: &[u8]) -> Sniffed {
    #[derive(Clone, Copy)]
    enum State {
        Start,
        LeftBrace,
        LeftQuote,
        Escape,
        RightQuote,
    }
    let mut state = State::Start;
    for &byte in data {
        let in_string = matches!(state, State::LeftQuote | State::Escape);
        if !in_string && b"\t\n\x0C\r ".contains(&byte) {
            continue;
        }
        state = match (state, byte) {
            (State::Start, b'{') => State::LeftBrace,
            (State::LeftBrace, b'"') => State::LeftQuote,
            (State::LeftQuote, b'"') => State::RightQuote,
            (State::LeftQuote, b'\\') => State::Escape,
            (State::LeftQuote, _) | (State::Escape, _) => State::LeftQuote,
            (State::RightQuote, b':') => return Sniffed::Yes,
            _ => return Sniffed::No,
        };
    }
    Sniffed::Maybe
}

/// What only `fetch()` can read: a prefix that keeps a script from running
/// (what JSON APIs put before their data), or JSON.
fn sniff_fetch_only(data: &[u8]) -> Sniffed {
    const PREFIXES: &[&[u8]] = &[
        b")]}'",
        b"{}&&",
        b"{} &&",
        b"for(;;);",
        b"while(1);",
        b"for (;;);",
        b"while (1);",
    ];
    let data = strip_bom(data);
    let found = matches_signature(data, PREFIXES, false);
    if found != Sniffed::No {
        return found;
    }
    sniff_json(data)
}

fn skip_json_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&byte) = bytes.get(*pos) {
        if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
}

fn consume_json_string(bytes: &[u8], pos: &mut usize) -> bool {
    if bytes.get(*pos) != Some(&b'"') {
        return false;
    }
    *pos = pos.saturating_add(1);
    while let Some(&byte) = bytes.get(*pos) {
        match byte {
            b'"' => {
                *pos = pos.saturating_add(1);
                return true;
            }
            b'\\' => {
                *pos = pos.saturating_add(1);
                let Some(&escaped) = bytes.get(*pos) else {
                    return false;
                };
                match escaped {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        *pos = pos.saturating_add(1);
                    }
                    b'u' => {
                        *pos = pos.saturating_add(1);
                        let Some(end) = pos.checked_add(4) else {
                            return false;
                        };
                        let Some(hex) = bytes.get(*pos..end) else {
                            return false;
                        };
                        if !hex.iter().all(u8::is_ascii_hexdigit) {
                            return false;
                        }
                        *pos = end;
                    }
                    _ => return false,
                }
            }
            0x00..=0x1F => return false,
            _ => {
                *pos = pos.saturating_add(1);
            }
        }
    }
    false
}

fn consume_json_number(bytes: &[u8], pos: &mut usize) -> bool {
    if bytes.get(*pos) == Some(&b'-') {
        *pos = pos.saturating_add(1);
    }
    match bytes.get(*pos).copied() {
        Some(b'0') => {
            *pos = pos.saturating_add(1);
        }
        Some(b'1'..=b'9') => {
            *pos = pos.saturating_add(1);
            while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
                *pos = pos.saturating_add(1);
            }
        }
        _ => return false,
    }
    if bytes.get(*pos) == Some(&b'.') {
        *pos = pos.saturating_add(1);
        if !bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            return false;
        }
        while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos = pos.saturating_add(1);
        }
    }
    if matches!(bytes.get(*pos), Some(b'e' | b'E')) {
        *pos = pos.saturating_add(1);
        if matches!(bytes.get(*pos), Some(b'+' | b'-')) {
            *pos = pos.saturating_add(1);
        }
        if !bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            return false;
        }
        while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos = pos.saturating_add(1);
        }
    }
    true
}

/// Returns `true` when the entire `data` slice (after an optional UTF-8 BOM)
/// is a single valid RFC 8259 JSON value with only optional JSON whitespace
/// around it. Runs iteratively without recursion.
fn is_valid_json_document(data: &[u8]) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Container {
        Array,
        Object,
    }
    #[derive(Clone, Copy)]
    enum Expect {
        Value,
        ArrayValueOrEnd,
        ObjectKeyOrEnd,
        ObjectKey,
        Colon,
        AfterValue,
    }

    let Ok(text) = std::str::from_utf8(strip_bom(data)) else {
        return false;
    };
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut stack: Vec<Container> = Vec::new();
    let mut expect = Expect::Value;

    loop {
        skip_json_ws(bytes, &mut pos);
        match expect {
            Expect::Value | Expect::ArrayValueOrEnd => {
                let Some(&byte) = bytes.get(pos) else {
                    return false;
                };
                if matches!(expect, Expect::ArrayValueOrEnd) && byte == b']' {
                    pos = pos.saturating_add(1);
                    if stack.pop() != Some(Container::Array) {
                        return false;
                    }
                    expect = Expect::AfterValue;
                    continue;
                }
                match byte {
                    b'{' => {
                        pos = pos.saturating_add(1);
                        stack.push(Container::Object);
                        expect = Expect::ObjectKeyOrEnd;
                    }
                    b'[' => {
                        pos = pos.saturating_add(1);
                        stack.push(Container::Array);
                        expect = Expect::ArrayValueOrEnd;
                    }
                    b'"' => {
                        if !consume_json_string(bytes, &mut pos) {
                            return false;
                        }
                        expect = Expect::AfterValue;
                    }
                    b'-' | b'0'..=b'9' => {
                        if !consume_json_number(bytes, &mut pos) {
                            return false;
                        }
                        expect = Expect::AfterValue;
                    }
                    b't' if bytes.get(pos..pos.saturating_add(4)) == Some(b"true") => {
                        pos = pos.saturating_add(4);
                        expect = Expect::AfterValue;
                    }
                    b'f' if bytes.get(pos..pos.saturating_add(5)) == Some(b"false") => {
                        pos = pos.saturating_add(5);
                        expect = Expect::AfterValue;
                    }
                    b'n' if bytes.get(pos..pos.saturating_add(4)) == Some(b"null") => {
                        pos = pos.saturating_add(4);
                        expect = Expect::AfterValue;
                    }
                    _ => return false,
                }
            }
            Expect::ObjectKeyOrEnd | Expect::ObjectKey => {
                let Some(&byte) = bytes.get(pos) else {
                    return false;
                };
                if matches!(expect, Expect::ObjectKeyOrEnd) && byte == b'}' {
                    pos = pos.saturating_add(1);
                    if stack.pop() != Some(Container::Object) {
                        return false;
                    }
                    expect = Expect::AfterValue;
                    continue;
                }
                if !consume_json_string(bytes, &mut pos) {
                    return false;
                }
                expect = Expect::Colon;
            }
            Expect::Colon => {
                if bytes.get(pos) != Some(&b':') {
                    return false;
                }
                pos = pos.saturating_add(1);
                expect = Expect::Value;
            }
            Expect::AfterValue => match stack.last().copied() {
                None => return pos == bytes.len(),
                Some(Container::Array) => match bytes.get(pos).copied() {
                    Some(b',') => {
                        pos = pos.saturating_add(1);
                        expect = Expect::Value;
                    }
                    Some(b']') => {
                        pos = pos.saturating_add(1);
                        let _ = stack.pop();
                        expect = Expect::AfterValue;
                    }
                    _ => return false,
                },
                Some(Container::Object) => match bytes.get(pos).copied() {
                    Some(b',') => {
                        pos = pos.saturating_add(1);
                        expect = Expect::ObjectKey;
                    }
                    Some(b'}') => {
                        pos = pos.saturating_add(1);
                        let _ = stack.pop();
                        expect = Expect::AfterValue;
                    }
                    _ => return false,
                },
            },
        }
    }
}

/// What the body's first bytes decide (Fetch ORB steps 8–14, then failing
/// open because full JS parsing is omitted).
fn sniff(
    mime_type: Option<&str>,
    nosniff: bool,
    data: &[u8],
    complete: bool,
) -> Result<(), Blocked> {
    if is_image_or_media_magic(data) {
        return Ok(());
    }
    if nosniff && !mime_type.is_some_and(site::mime::is_javascript_mime_type) {
        return Err(Blocked::NoSniffHeader);
    }
    if sniff_html(data) == Sniffed::Yes {
        return Err(Blocked::SniffedAsHtml);
    }
    if sniff_xml(data) == Sniffed::Yes {
        return Err(Blocked::SniffedAsXml);
    }
    if sniff_fetch_only(data) == Sniffed::Yes {
        return Err(Blocked::SniffedAsJson);
    }
    if complete
        && mime_type.is_some_and(|mime| kind(mime) == Kind::Json)
        && is_valid_json_document(data)
    {
        return Err(Blocked::SniffedAsJson);
    }
    Ok(())
}

/// Whether ORB looks at `request`'s response of `tainting`: any renderer's
/// (it has an initiator) `no-cors` cross-origin (opaque) response, including
/// `fetch()` (`RequestDestination::Empty`).
fn applies(request: &ResourceRequest, tainting: ResponseTainting) -> bool {
    request.mode == RequestMode::NoCors
        && request.initiator.is_some()
        && tainting == ResponseTainting::Opaque
}

/// `response` to `request`, or the network error it is blocked as: its
/// first bytes read ahead (they still come from its body) if its head
/// doesn't decide. `media_urls` are the requesting document's.
pub(crate) async fn check(
    request: &ResourceRequest,
    media_urls: Option<&MediaUrls>,
    mut response: Response,
) -> Result<Response, NetError> {
    if !applies(request, response.head.tainting) {
        return Ok(response);
    }
    let mime_type = mime_type(&response.head.headers);
    let nosniff = site::mime::is_nosniff(&response.head.headers);
    let decided = match decide(
        mime_type.as_deref(),
        response.head.status,
        nosniff,
        &response.head.headers,
    ) {
        Decision::Allow => Ok(()),
        Decision::Block(why) => Err(why),
        // By the URL that answered, as the first time: an element asks there
        // again, and not where it was sent on from.
        Decision::AllowIfMedia => media_urls
            .is_some_and(|urls| urls.contains(&response.head.url))
            .then_some(())
            .ok_or(Blocked::UnexpectedRangeResponse),
        Decision::SniffMore => {
            let start = response.body.read_ahead(READ_AHEAD_LENGTH).await?;
            if let Some(urls) = media_urls
                && is_audio_or_video_magic(&start)
            {
                urls.insert(&response.head.url);
            }
            let complete = start.len() <= SNIFF_LENGTH;
            sniff(
                mime_type.as_deref(),
                nosniff,
                start.get(..SNIFF_LENGTH).unwrap_or(&start),
                complete,
            )
        }
    };
    match decided {
        Ok(()) => Ok(response),
        Err(why) => {
            tracing::debug!(url = %request.url, ?why, "a renderer's opaque response blocked");
            Err(NetError::new(
                NetErrorCode::BlockedByOrb,
                format!("{}: blocked by ORB ({why:?})", request.url),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use protocol::network::RequestDestination;

    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// Evaluates ORB for a 200 response with optional headers and body.
    fn verdict_with(
        mime_type: Option<&str>,
        status: u16,
        hdrs: &[(String, String)],
        body: &[u8],
        complete: bool,
    ) -> Result<(), Blocked> {
        let nosniff = site::mime::is_nosniff(hdrs);
        match decide(mime_type, status, nosniff, hdrs) {
            Decision::Allow => Ok(()),
            Decision::Block(why) => Err(why),
            Decision::AllowIfMedia => Err(Blocked::UnexpectedRangeResponse),
            Decision::SniffMore => sniff(mime_type, nosniff, body, complete),
        }
    }

    /// What `mime_type` (none: no `Content-Type`) and `body` come to, a
    /// `200` with no other headers and a complete body.
    fn verdict(mime_type: Option<&str>, body: &[u8]) -> Result<(), Blocked> {
        verdict_with(mime_type, 200, &[], body, true)
    }

    /// `Content-Type` extraction follows Fetch §2.2.5 strictly via `site::mime`.
    #[test]
    fn mime_type_uses_strict_fetch_extraction() {
        let of = |values: &[&str]| {
            let headers: Vec<(String, String)> = values
                .iter()
                .map(|value| ("content-type".to_owned(), (*value).to_owned()))
                .collect();
            mime_type(&headers)
        };
        assert_eq!(of(&["image/svg xml"]), None);
        assert_eq!(of(&["text/html(comment)"]), None);
        assert_eq!(
            of(&[" Text/HTML; charset=utf-8"]).as_deref(),
            Some("text/html")
        );
        assert_eq!(
            of(&["text/html, application/json"]).as_deref(),
            Some("application/json")
        );
        assert_eq!(of(&["text/html", "*/*"]).as_deref(), Some("text/html"));
        assert_eq!(of(&["text/"]), None);
        assert_eq!(of(&["nonsense"]), None);
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn safelisted_types_are_allowed_and_non_standard_entries_are_blocked() {
        for mime_type in [
            "text/css",
            "image/svg+xml",
            "audio/mpeg",
            "video/mp4",
            "application/ogg",
        ] {
            assert_eq!(verdict(Some(mime_type), b"<html>"), Ok(()), "{mime_type}");
        }
        for removed in [
            "application/dash+xml",
            "application/vnd.apple.mpegurl",
            "audio/mpegurl",
            "audio/x-mpegurl",
            "text/vtt",
        ] {
            assert_eq!(
                verdict(Some(removed), b"\x89PNG\x0D\x0A\x1A\x0A"),
                Err(Blocked::NeverSniffedMimeType),
                "{removed}"
            );
        }
    }

    #[test]
    fn never_sniffed_and_font_types_are_blocked() {
        for mime_type in [
            "application/pdf",
            "application/zip",
            "text/csv",
            "text/event-stream",
            "multipart/byteranges",
            "application/vnd.oasis.opendocument.text",
            "application/x-protobuf",
            "application/yaml",
            "application/x+proto",
            "font/ttf",
            "font/woff2",
        ] {
            assert_eq!(
                verdict(Some(mime_type), b"GIF89a"),
                Err(Blocked::NeverSniffedMimeType),
                "{mime_type}"
            );
        }
    }

    /// `nosniff` blocks HTML, JSON, XML and plain text up front (even when the
    /// body is a PNG), blocks missing/unknown non-JS types unless sniffed as
    /// image/media, and still allows JS MIME types and safelisted types.
    #[test]
    fn nosniff_enforces_blocklist_and_unknown_mime_rules() {
        let nosniff = headers(&[("x-content-type-options", "NoSniff, other")]);
        let png = b"\x89PNG\x0D\x0A\x1A\x0A";
        for mime_type in [
            "text/html",
            "application/json",
            "application/ld+json",
            "text/json",
            "application/xml",
            "application/atom+xml",
            "text/plain",
        ] {
            assert_eq!(
                verdict_with(Some(mime_type), 200, &nosniff, png, true),
                Err(Blocked::NoSniffHeader),
                "{mime_type}"
            );
        }
        // Unlabeled or unknown MIME with `nosniff`: allowed if magic bytes match
        // an image/media format, blocked otherwise.
        assert_eq!(verdict_with(None, 200, &nosniff, png, true), Ok(()));
        assert_eq!(
            verdict_with(None, 200, &nosniff, b"hello", true),
            Err(Blocked::NoSniffHeader)
        );
        assert_eq!(
            verdict_with(
                Some("application/octet-stream"),
                200,
                &nosniff,
                b"secret",
                true
            ),
            Err(Blocked::NoSniffHeader)
        );
        assert_eq!(
            verdict_with(Some("application/octet-stream"), 200, &nosniff, png, true),
            Ok(())
        );
        // JavaScript MIME types with `nosniff` are allowed for scripts and images,
        // while still blocking HTML payloads.
        assert_eq!(
            verdict_with(
                Some("application/javascript"),
                200,
                &nosniff,
                b"var x = 1;",
                true
            ),
            Ok(())
        );
        assert_eq!(
            verdict_with(Some("application/javascript"), 200, &nosniff, png, true),
            Ok(())
        );
        assert_eq!(
            verdict_with(
                Some("application/javascript"),
                200,
                &nosniff,
                b"<html>",
                true
            ),
            Err(Blocked::SniffedAsHtml)
        );
        // Non-first `nosniff` token is ignored.
        let second = headers(&[("x-content-type-options", "other, nosniff")]);
        assert_eq!(
            verdict_with(Some("text/html"), 200, &second, png, true),
            Ok(())
        );
    }

    #[test]
    fn non_ok_and_partial_content_statuses_are_enforced() {
        for status in [301, 302, 404, 500] {
            assert_eq!(
                verdict_with(
                    Some("image/png"),
                    status,
                    &[],
                    b"\x89PNG\x0D\x0A\x1A\x0A",
                    true
                ),
                Err(Blocked::NonOkStatus),
                "{status}"
            );
            assert_eq!(
                verdict_with(None, status, &[], b"ID3", true),
                Err(Blocked::NonOkStatus),
                "{status}"
            );
        }
        let middle = headers(&[("content-range", "bytes 10-19/100")]);
        assert_eq!(
            decide(Some("image/png"), 206, false, &middle),
            Decision::AllowIfMedia
        );
        let start = headers(&[("content-range", "bytes 0-9/100")]);
        assert_eq!(
            decide(Some("image/png"), 206, false, &start),
            Decision::SniffMore
        );
        assert_eq!(
            decide(Some("image/png"), 200, false, &middle),
            Decision::SniffMore
        );
        // Blocklisted MIME with 206 is blocked even starting at byte 0.
        for blocked_mime in ["text/html", "application/json", "application/xml"] {
            assert_eq!(
                decide(Some(blocked_mime), 206, false, &start),
                Decision::Block(Blocked::UnexpectedRangeResponse),
                "{blocked_mime}"
            );
            assert_eq!(
                decide(Some(blocked_mime), 206, false, &[]),
                Decision::Block(Blocked::UnexpectedRangeResponse),
                "{blocked_mime} without Content-Range"
            );
        }
    }

    /// HTML by its first tag, any case, after a BOM, whitespace and
    /// comments (a comment's line ends first); not `<!--` alone, which is
    /// JavaScript too.
    #[test]
    fn html_is_sniffed_by_its_first_tag() {
        for body in [
            &b"<!DOCTYPE html><p>"[..],
            b"\xEF\xBB\xBF  <HTML>",
            b"\n\t<script>x</script>",
            b"<!-- a comment -->\n<div>",
            b"<pre>",
        ] {
            assert_eq!(
                verdict(Some("application/javascript"), body),
                Err(Blocked::SniffedAsHtml),
                "{:?}",
                String::from_utf8_lossy(body)
            );
        }
        for body in [&b"<!-- a comment --> x = 1;"[..], b"x = '<html>'", b"<!--"] {
            assert_eq!(
                verdict(Some("text/html"), body),
                Ok(()),
                "{:?}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn xml_is_sniffed_by_its_declaration_case_and_all() {
        assert_eq!(
            verdict(Some("text/plain"), b" <?xml version"),
            Err(Blocked::SniffedAsXml)
        );
        assert_eq!(verdict(Some("text/plain"), b"<?XML version"), Ok(()));
    }

    /// JSON object prefixes, script-breaking prefixes, and complete RFC 8259
    /// JSON documents for `Kind::Json` responses.
    #[test]
    fn json_and_script_breaking_prefixes_are_sniffed() {
        for body in [
            &br#"{"a": 1}"#[..],
            b"{ \"a\\\"b\" :",
            b")]}'\n[1]",
            b"{}&&",
            b"for(;;);",
            b"while (1);",
        ] {
            assert_eq!(
                verdict(Some("application/javascript"), body),
                Err(Blocked::SniffedAsJson),
                "{:?}",
                String::from_utf8_lossy(body)
            );
        }
        // Complete RFC 8259 JSON documents with a JSON MIME type are blocked.
        for body in [
            &b"{}"[..],
            "[\"你好\"]".as_bytes(),
            b"[1, 2]",
            b"\xEF\xBB\xBF {\"a\": [true, false, null, -0.5e+2, \"x\\u0041\"]}",
            b"true",
            b"null",
        ] {
            assert_eq!(
                verdict(Some("application/json"), body),
                Err(Blocked::SniffedAsJson),
                "{:?}",
                String::from_utf8_lossy(body)
            );
        }
        // Truncated (incomplete) JSON array or non-JSON MIME `[1, 2]` stays allowed.
        assert_eq!(
            verdict_with(Some("application/json"), 200, &[], b"[1, 2]", false),
            Ok(())
        );
        assert_eq!(verdict(Some("text/javascript"), b"[1, 2]"), Ok(()));
        // Non-JSON / JSONP / valid JS under `application/json` stays allowed.
        for body in [
            &b"{a: 1}"[..],
            b"{\"a\"",
            b"{\"a\", 1}",
            b"WHILE(1);",
            b"callback({\"a\": 1})",
            b"[1, 2].forEach(f)",
            b"\"use strict\"; function fn() { return 1; }",
            b"function f() { \"use asm\"; return {}; }",
            b"\xFF\xFEv\x00a\x00r\x00",
            b"[\"a\nb\"]",
            b"",
        ] {
            assert_eq!(
                verdict(Some("application/json"), body),
                Ok(()),
                "{:?}",
                String::from_utf8_lossy(body)
            );
        }
    }

    /// Image and media magic bytes are recognized, and unlabeled responses are
    /// now sniffed for HTML/XML/JSON instead of blindly allowed.
    #[test]
    fn images_media_and_unlabeled_bodies_are_sniffed() {
        // Minimal valid MP3 without ID3: 2 consecutive MPEG-1 Layer III 128kbps
        // 44.1kHz frames (`frame_size = 128000 * 144 / 44100 = 417` bytes).
        let mut mp3 = vec![0u8; 421];
        mp3[0..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        mp3[417..421].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        // Minimal valid WebM EBML header with DocType "webm".
        let webm: &[u8] = &[
            0x1A, 0x45, 0xDF, 0xA3, 0x42, 0x82, 0x84, b'w', b'e', b'b', b'm',
        ];
        // Valid 24-byte MP4 and AVIF `ftyp` boxes.
        let mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom";
        let avif = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1";

        for body in [
            &b"\x89PNG\x0D\x0A\x1A\x0A"[..],
            b"GIF87a",
            b"GIF89a",
            b"\xFF\xD8\xFF\xE0",
            b"BM\x00\x00",
            b"\x00\x00\x01\x00",
            b"\x00\x00\x02\x00",
            b"RIFF\0\0\0\0WEBPVP8 ",
            avif,
            webm,
            mp4,
            b"ID3\x03\x00",
            b"OggS\x00",
            b"RIFF\0\0\0\0WAVE",
            b"RIFF\0\0\0\0AVI ",
            b"FORM\0\0\0\0AIFF",
            b"fLaC",
            &mp3,
        ] {
            assert!(is_image_or_media_magic(body), "{body:?}");
            assert_eq!(verdict(Some("text/html"), body), Ok(()), "{body:?}");
            assert_eq!(verdict(None, body), Ok(()), "{body:?}");
        }
        assert!(!is_image_or_media_magic(b"<html>"));
        assert!(!is_image_or_media_magic(b"\xFF\xFB\x90\x00"));
        // Truncated MP4 `ftyp` box (declared 24 bytes, only 12 present) and
        // non-WebM EBML (`matroska` DocType) must not match.
        assert!(!is_image_or_media_magic(b"\x00\x00\x00\x18ftypmp42"));
        assert!(!is_image_or_media_magic(&[
            0x1A, 0x45, 0xDF, 0xA3, 0x42, 0x82, 0x88, b'm', b'a', b't', b'r', b'o', b's', b'k',
            b'a',
        ]));
        assert_eq!(verdict(None, b"<html>"), Err(Blocked::SniffedAsHtml));
        assert_eq!(
            verdict(None, b"<?xml version='1.0'?>"),
            Err(Blocked::SniffedAsXml)
        );
        assert_eq!(verdict(None, br#"{"a":1}"#), Err(Blocked::SniffedAsJson));
        assert_eq!(verdict(None, b"var x = 1;"), Ok(()));
    }

    /// What can't be told, a script, or an empty body: allowed.
    #[test]
    fn what_cant_be_told_is_allowed() {
        for body in [&b"var x = 1;"[..], b"", b"   ", b"<!-- unterminated"] {
            assert_eq!(verdict(Some("text/html"), body), Ok(()), "{body:?}");
        }
    }

    #[test]
    fn applies_to_all_renderers_cross_origin_no_cors_responses_including_fetch() {
        let mut request =
            ResourceRequest::try_new("https://b.example/x", RequestDestination::Image)
                .expect("valid test url");
        request.initiator = Some("https://a.example".to_owned());
        assert!(applies(&request, ResponseTainting::Opaque));
        assert!(!applies(&request, ResponseTainting::Basic));
        let mut fetch = request.clone();
        fetch.destination = RequestDestination::Empty;
        assert!(applies(&fetch, ResponseTainting::Opaque));
        let mut cors = request.clone();
        cors.mode = RequestMode::Cors;
        assert!(!applies(&cors, ResponseTainting::Cors));
        let mut browsers = request;
        browsers.initiator = None;
        assert!(!applies(&browsers, ResponseTainting::Opaque));
    }
}
