//! Streaming RFC 6455 WebSocket frame codec and minimal HTTP/1.1 `101`
//! handshake (Chromium's `net/websockets/websocket_frame_parser.cc` and
//! `websocket_basic_handshake_stream.cc`).
//!
//! All inbound reading uses a single fixed [`READ_BUFFER_BYTES`] buffer and
//! never reserves memory proportional to the wire frame length. Text payloads
//! are validated incrementally (RFC 6455 §8.1 fail-fast) across slice and
//! fragment boundaries without buffering the full message.

use std::io;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use bytes::Bytes;
use protocol::websocket::{
    MAX_WEBSOCKET_CLOSE_REASON_BYTES, MAX_WEBSOCKET_PIPE_SLICE_BYTES, WEBSOCKET_PIPE_HEADER_BYTES,
    WebSocketMessageKind, encode_pipe_record_header, is_valid_wire_close_code,
};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::http::HeaderMap;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};

/// Fixed per-connection read buffer size (64 KiB) used for both the HTTP/1.1
/// `101` response and subsequent RFC 6455 frame streaming.
pub(crate) const READ_BUFFER_BYTES: usize = 64 * 1024;

/// Maximum byte length accepted for the HTTP/1.1 `101` response head
/// (including the terminating `\r\n\r\n`).
pub(crate) const MAX_HANDSHAKE_RESPONSE_BYTES: usize = READ_BUFFER_BYTES;

/// Maximum number of HTTP response header lines accepted during handshake.
pub(crate) const MAX_HANDSHAKE_HEADERS: usize = 256;

/// RFC 6455 §5.5 maximum payload length of any control frame (`Close`, `Ping`,
/// `Pong`).
pub(crate) const MAX_CONTROL_PAYLOAD_BYTES: usize = 125;

/// Upper bound on consecutive zero-byte non-final data fragments (`fin = false,
/// payload_len = 0`) to prevent a malicious peer from spinning the reader
/// without making progress.
pub(crate) const MAX_CONSECUTIVE_EMPTY_FRAGMENTS: u32 = 1_024;

/// Maximum 63-bit payload length allowed by RFC 6455 §5.2 (MSB must be 0).
const MAX_FRAME_LEN_U64: u64 = (1_u64 << 63) - 1;

const OPCODE_CONTINUATION: u8 = 0x0;
const OPCODE_TEXT: u8 = 0x1;
const OPCODE_BINARY: u8 = 0x2;
const OPCODE_CLOSE: u8 = 0x8;
const OPCODE_PING: u8 = 0x9;
const OPCODE_PONG: u8 = 0xA;

/// Minimum remaining tail room before compacting [`FrameReader`]'s fixed buffer
/// prior to calling `poll_read`.
const COMPACT_LOW_WATERMARK: usize = 4096;

/// Outcome of an HTTP/1.1 WebSocket opening handshake.
pub(crate) struct HandshakeSuccess {
    pub(crate) headers: HeaderMap,
    pub(crate) reader: FrameReader,
}

/// Why an HTTP/1.1 WebSocket opening handshake failed.
#[derive(Debug)]
pub(crate) enum HandshakeError {
    /// Server returned a syntactically valid HTTP response with a status code
    /// other than `101`; its headers are returned so `Set-Cookie` can still be
    /// processed by the caller.
    Http(HeaderMap),
    /// Malformed HTTP response, unsupported version, header limit exceeded, or
    /// invalid `Sec-WebSocket-Accept`.
    Protocol,
    /// Underlying socket write/read failed or hit EOF before headers finished.
    Transport,
}

/// Wire protocol or UTF-8 violation detected while streaming inbound frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodecError {
    /// RFC 6455 framing/state violation (`Close(1002)`).
    Protocol,
    /// Invalid UTF-8 in a `Text` data message (`Close(1007)`).
    InvalidUtf8,
    /// Peer sent a malformed `Close` frame (1-byte body, forbidden close code,
    /// or non-UTF-8 close reason). Carries the RFC 6455 close code (`1002` or
    /// `1007`) to send back when failing the connection.
    InvalidClose(u16),
}

impl CodecError {
    /// RFC 6455 status code to transmit in the client's best-effort fail close.
    #[must_use]
    pub(crate) const fn close_code(self) -> u16 {
        match self {
            Self::Protocol => 1002,
            Self::InvalidUtf8 => 1007,
            Self::InvalidClose(code) => code,
        }
    }

    /// Whether this error represents a malformed peer `Close` frame that must
    /// always surface as a failed close even after a client-initiated close.
    #[must_use]
    pub(crate) const fn is_invalid_close(self) -> bool {
        matches!(self, Self::InvalidClose(_))
    }
}

/// An inbound frame slice or control frame yielded by [`FrameReader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IncomingEvent {
    /// A streaming slice of a `Text` or `Binary` message (`bytes.len()` is at
    /// most `max_data_bytes` and at most [`READ_BUFFER_BYTES`]). `fin == true`
    /// marks the final slice of the message.
    Data {
        kind: WebSocketMessageKind,
        fin: bool,
        bytes: Bytes,
    },
    /// Peer `Ping` payload (`len <= 125`).
    Ping(Vec<u8>),
    /// Peer `Pong` payload (`len <= 125`).
    Pong(Vec<u8>),
    /// Validated peer `Close` frame (`code == 1005` when the peer sent an empty
    /// close body).
    Close { code: u16, reason: String },
}

/// Synchronous result of [`FrameReader::next_buffered`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PollBuffered {
    Event(IncomingEvent),
    NeedMore,
    Error(CodecError),
}

/// An inbound pipe-ready batch of in-band records or a control frame yielded
/// by [`FrameReader::poll_next_pipe_or_control`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PipeOrControl {
    /// One or more consecutive `[4-byte header][payload]` records encoded
    /// straight from the fixed read buffer (total length `<= 64 KiB + 4` so
    /// each batch fits comfortably inside a `128 KiB` data pipe).
    DataBatch(Bytes),
    /// Peer `Ping` payload (`len <= 125`).
    Ping(Vec<u8>),
    /// Peer `Pong` payload (`len <= 125`).
    Pong(Vec<u8>),
    /// Validated peer `Close` frame (`code == 1005` when empty).
    Close { code: u16, reason: String },
}

enum BatchStep {
    Appended,
    Control(PipeOrControl),
    NeedMore,
    Error(CodecError),
}

/// Asynchronous error returned by [`FrameReader::poll_next`].
#[derive(Debug)]
pub(crate) enum ReadError {
    Codec(CodecError),
    Io,
}

/// RFC 6455 §8.1 fail-fast incremental UTF-8 validator holding at most 3 bytes
/// of an incomplete scalar value across slice and fragment boundaries.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct IncrementalUtf8 {
    tail: [u8; 3],
    tail_len: usize,
}

impl IncrementalUtf8 {
    /// Validates `input` appended to any incomplete multi-byte prefix from
    /// earlier slices. Fails immediately on any invalid byte sequence.
    pub(crate) fn push(&mut self, mut input: &[u8]) -> Result<(), ()> {
        if input.is_empty() {
            return Ok(());
        }
        if self.tail_len > 0 {
            let need = 4_usize.saturating_sub(self.tail_len);
            let take = need.min(input.len());
            let mut combined = [0_u8; 4];
            if let (Some(dst_tail), Some(src_tail)) = (
                combined.get_mut(..self.tail_len),
                self.tail.get(..self.tail_len),
            ) {
                dst_tail.copy_from_slice(src_tail);
            } else {
                return Err(());
            }
            let Some(total) = self.tail_len.checked_add(take) else {
                return Err(());
            };
            if let (Some(dst_in), Some(src_in)) =
                (combined.get_mut(self.tail_len..total), input.get(..take))
            {
                dst_in.copy_from_slice(src_in);
            } else {
                return Err(());
            }
            let Some(window) = combined.get(..total) else {
                return Err(());
            };
            match std::str::from_utf8(window) {
                Ok(_) => {
                    self.tail_len = 0;
                    input = input.get(take..).unwrap_or(&[]);
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        // `self.tail[..self.tail_len]` was a strictly incomplete
                        // prefix, so any valid prefix must cross into `input`.
                        let Some(consumed) = valid.checked_sub(self.tail_len) else {
                            return Err(());
                        };
                        self.tail_len = 0;
                        input = input.get(consumed..).unwrap_or(&[]);
                    } else if err.error_len().is_some() {
                        return Err(());
                    } else {
                        // Still a valid incomplete prefix; `total <= 3`.
                        if let Some(dst) = self.tail.get_mut(..total) {
                            dst.copy_from_slice(window);
                            self.tail_len = total;
                            return Ok(());
                        }
                        return Err(());
                    }
                }
            }
        }

        if input.is_empty() {
            return Ok(());
        }
        match std::str::from_utf8(input) {
            Ok(_) => Ok(()),
            Err(err) => {
                if err.error_len().is_some() {
                    return Err(());
                }
                let Some(rem) = input.get(err.valid_up_to()..) else {
                    return Err(());
                };
                if let Some(dst) = self.tail.get_mut(..rem.len()) {
                    dst.copy_from_slice(rem);
                    self.tail_len = rem.len();
                    Ok(())
                } else {
                    Err(())
                }
            }
        }
    }

    /// Verifies that no incomplete UTF-8 sequence remains at the end of a `Text`
    /// message and resets the validator for the next message.
    pub(crate) fn finish(&mut self) -> Result<(), ()> {
        let ok = self.tail_len == 0;
        self.tail_len = 0;
        if ok { Ok(()) } else { Err(()) }
    }
}

/// Validates and decodes an RFC 6455 `Close` control frame payload (`len <= 125`).
pub(crate) fn decode_close_payload(payload: &[u8]) -> Result<(u16, String), CodecError> {
    if payload.is_empty() {
        return Ok((1005, String::new()));
    }
    let Some((code_bytes, reason_bytes)) = payload.split_at_checked(2) else {
        return Err(CodecError::InvalidClose(1002));
    };
    let Ok(code_arr): Result<[u8; 2], _> = code_bytes.try_into() else {
        return Err(CodecError::InvalidClose(1002));
    };
    let code = u16::from_be_bytes(code_arr);
    if !is_valid_wire_close_code(code) || reason_bytes.len() > MAX_WEBSOCKET_CLOSE_REASON_BYTES {
        return Err(CodecError::InvalidClose(1002));
    }
    let Ok(reason) = std::str::from_utf8(reason_bytes) else {
        return Err(CodecError::InvalidClose(1007));
    };
    Ok((code, reason.to_owned()))
}

fn is_valid_header_value_bytes(value: &str) -> bool {
    !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
}

fn push_header(out: &mut Vec<u8>, name: &str, value: &str) -> Result<(), ()> {
    if HeaderName::from_bytes(name.as_bytes()).is_err() || !is_valid_header_value_bytes(value) {
        return Err(());
    }
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(b"\r\n");
    Ok(())
}

/// Serializes the HTTP/1.1 WebSocket Upgrade request head.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit handshake header fields"
)]
pub(crate) fn encode_handshake_request(
    request_target: &str,
    host_header: &str,
    key: &str,
    origin: &str,
    user_agent: &str,
    protocols: &[String],
    sec_fetch_headers: &[(String, String)],
    cookie_header: Option<&str>,
) -> Result<Vec<u8>, ()> {
    if !request_target.starts_with('/')
        || request_target
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b' ' | b'\t' | 0))
    {
        return Err(());
    }
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(b"GET ");
    out.extend_from_slice(request_target.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\n");
    push_header(&mut out, "Host", host_header)?;
    push_header(&mut out, "Connection", "Upgrade")?;
    push_header(&mut out, "Upgrade", "websocket")?;
    push_header(&mut out, "Sec-WebSocket-Version", "13")?;
    push_header(&mut out, "Sec-WebSocket-Key", key)?;
    push_header(&mut out, "Origin", origin)?;
    push_header(&mut out, "Cache-Control", "no-cache")?;
    push_header(&mut out, "Pragma", "no-cache")?;
    if !user_agent.is_empty() {
        push_header(&mut out, "User-Agent", user_agent)?;
    }
    if !protocols.is_empty() {
        let joined = protocols.join(", ");
        push_header(&mut out, "Sec-WebSocket-Protocol", &joined)?;
    }
    for (name, value) in sec_fetch_headers {
        push_header(&mut out, name, value)?;
    }
    if let Some(cookie) = cookie_header {
        push_header(&mut out, "Cookie", cookie)?;
    }
    out.extend_from_slice(b"\r\n");
    Ok(out)
}

fn parse_ascii_u16(bytes: &[u8]) -> Option<u16> {
    if bytes.is_empty() {
        return None;
    }
    let mut val: u16 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        let digit = u16::from(b.checked_sub(b'0')?);
        val = val.checked_mul(10)?.checked_add(digit)?;
    }
    Some(val)
}

fn parse_status_line(line: &[u8]) -> Result<u16, ()> {
    if line.iter().any(|&b| b == b'\r' || b == b'\n') {
        return Err(());
    }
    let rest = line.strip_prefix(b"HTTP/").ok_or(())?;
    let space = rest.iter().position(|&b| b == b' ').ok_or(())?;
    let version = rest.get(..space).ok_or(())?;
    let dot = version.iter().position(|&b| b == b'.').ok_or(())?;
    let major = parse_ascii_u16(version.get(..dot).ok_or(())?).ok_or(())?;
    let minor_start = dot.checked_add(1).ok_or(())?;
    let minor = parse_ascii_u16(version.get(minor_start..).ok_or(())?).ok_or(())?;
    // RFC 6455 §4.1 requires HTTP/1.1 or higher.
    if major < 1 || (major == 1 && minor < 1) {
        return Err(());
    }
    let after_space = space.checked_add(1).ok_or(())?;
    let tail = rest.get(after_space..).ok_or(())?;
    let (code_bytes, reason_part) = tail.split_at_checked(3).ok_or(())?;
    if !reason_part.is_empty() && reason_part.first() != Some(&b' ') {
        return Err(());
    }
    let status = parse_ascii_u16(code_bytes).ok_or(())?;
    if status < 100 {
        return Err(());
    }
    Ok(status)
}

fn trim_ows(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first == b' ' || first == b'\t' {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last == b' ' || last == b'\t' {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Parses an HTTP/1.1 response head (without the terminating `\r\n\r\n`) into
/// `(status_code, headers)`.
pub(crate) fn parse_handshake_response(raw_headers: &[u8]) -> Result<(u16, HeaderMap), ()> {
    let mut pos: usize = 0;
    let mut lines: Vec<&[u8]> = Vec::new();
    while pos <= raw_headers.len() {
        let rem = raw_headers.get(pos..).ok_or(())?;
        if let Some(rel) = rem.windows(2).position(|w| w == b"\r\n") {
            let line = rem.get(..rel).ok_or(())?;
            lines.push(line);
            pos = pos
                .checked_add(rel)
                .and_then(|n| n.checked_add(2))
                .ok_or(())?;
        } else {
            lines.push(rem);
            break;
        }
    }
    let (status_line, header_lines) = lines.split_first().ok_or(())?;
    let status = parse_status_line(status_line)?;
    if header_lines.len() > MAX_HANDSHAKE_HEADERS {
        return Err(());
    }
    let mut headers = HeaderMap::with_capacity(header_lines.len());
    for &line in header_lines {
        // `HeaderName::from_bytes` below also rejects obsolete line folding
        // (`SP`/`HTAB` prefix) because whitespace is not a valid token byte.
        if line.is_empty() || line.iter().any(|&b| b == b'\r' || b == b'\n') {
            return Err(());
        }
        let colon = line.iter().position(|&b| b == b':').ok_or(())?;
        let name_bytes = line.get(..colon).ok_or(())?;
        let val_start = colon.checked_add(1).ok_or(())?;
        let val_bytes = trim_ows(line.get(val_start..).ok_or(())?);
        let name = HeaderName::from_bytes(name_bytes).map_err(|_| ())?;
        let value = HeaderValue::from_bytes(val_bytes).map_err(|_| ())?;
        headers.append(name, value);
    }
    Ok((status, headers))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Performs the HTTP/1.1 `101 Switching Protocols` handshake directly on
/// `stream` and preserves any bytes already read past `\r\n\r\n` inside the
/// returned [`FrameReader`].
pub(crate) async fn perform_handshake<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    request_bytes: &[u8],
    key: &str,
) -> Result<HandshakeSuccess, HandshakeError> {
    stream
        .write_all(request_bytes)
        .await
        .map_err(|_| HandshakeError::Transport)?;
    stream
        .flush()
        .await
        .map_err(|_| HandshakeError::Transport)?;

    let mut buf = vec![0_u8; READ_BUFFER_BYTES];
    let mut filled: usize = 0;

    let (pos, header_end) = loop {
        if let Some(valid) = buf.get(..filled)
            && let Some(pos) = find_header_end(valid)
        {
            let end = pos.checked_add(4).ok_or(HandshakeError::Protocol)?;
            break (pos, end);
        }
        if filled >= MAX_HANDSHAKE_RESPONSE_BYTES {
            return Err(HandshakeError::Protocol);
        }
        let dst = buf.get_mut(filled..).ok_or(HandshakeError::Protocol)?;
        let n = stream
            .read(dst)
            .await
            .map_err(|_| HandshakeError::Transport)?;
        if n == 0 {
            return Err(HandshakeError::Transport);
        }
        filled = filled.checked_add(n).ok_or(HandshakeError::Protocol)?;
    };

    let raw_headers = buf.get(..pos).ok_or(HandshakeError::Protocol)?;
    let (status, headers) =
        parse_handshake_response(raw_headers).map_err(|()| HandshakeError::Protocol)?;
    if status != 101 {
        return Err(HandshakeError::Http(headers));
    }

    let expected_accept = derive_accept_key(key.as_bytes());
    let mut accept_iter = headers.get_all("sec-websocket-accept").iter();
    let Some(accept_val) = accept_iter.next() else {
        return Err(HandshakeError::Protocol);
    };
    if accept_iter.next().is_some() || trim_ows(accept_val.as_bytes()) != expected_accept.as_bytes()
    {
        return Err(HandshakeError::Protocol);
    }

    let reader = FrameReader::with_initial_buffer(buf, header_end, filled);
    Ok(HandshakeSuccess { headers, reader })
}

#[derive(Debug)]
enum ReaderState {
    Header,
    DataPayload {
        remaining: u64,
        frame_fin: bool,
        kind: WebSocketMessageKind,
    },
    ControlPayload {
        opcode: u8,
        expected: usize,
        buf: [u8; MAX_CONTROL_PAYLOAD_BYTES],
        filled: usize,
    },
}

/// Fixed-memory streaming RFC 6455 frame reader.
pub(crate) struct FrameReader {
    buf: Vec<u8>,
    head: usize,
    tail: usize,
    state: ReaderState,
    fragment_kind: Option<WebSocketMessageKind>,
    utf8: IncrementalUtf8,
    consecutive_empty_fragments: u32,
    pending_error: Option<CodecError>,
}

impl FrameReader {
    /// Creates a reader reusing the fixed `64 KiB` handshake buffer with any
    /// trailing post-`101` bytes at `head..tail`.
    pub(crate) fn with_initial_buffer(mut buf: Vec<u8>, head: usize, tail: usize) -> Self {
        if buf.len() != READ_BUFFER_BYTES {
            buf.resize(READ_BUFFER_BYTES, 0);
        }
        let clamped_tail = tail.min(buf.len());
        let clamped_head = head.min(clamped_tail);
        let (head, tail) = if clamped_head == clamped_tail {
            (0, 0)
        } else {
            (clamped_head, clamped_tail)
        };
        Self {
            buf,
            head,
            tail,
            state: ReaderState::Header,
            fragment_kind: None,
            utf8: IncrementalUtf8::default(),
            consecutive_empty_fragments: 0,
            pending_error: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test() -> Self {
        Self::with_initial_buffer(vec![0_u8; READ_BUFFER_BYTES], 0, 0)
    }

    /// Number of unread bytes currently held in the fixed buffer.
    #[cfg(test)]
    pub(crate) fn buffered_len(&self) -> usize {
        self.tail.saturating_sub(self.head)
    }

    /// Capacity of the internal read buffer (invariant: always
    /// [`READ_BUFFER_BYTES`]).
    #[cfg(test)]
    pub(crate) fn buffer_capacity(&self) -> usize {
        self.buf.capacity()
    }

    fn buffered(&self) -> &[u8] {
        self.buf.get(self.head..self.tail).unwrap_or(&[])
    }

    fn consume(&mut self, n: usize) {
        self.head = self.head.saturating_add(n).min(self.tail);
        if self.head == self.tail {
            self.head = 0;
            self.tail = 0;
        }
    }

    fn compact_for_read(&mut self) {
        if self.head == 0 {
            return;
        }
        let remaining_space = self.buf.len().saturating_sub(self.tail);
        if remaining_space < COMPACT_LOW_WATERMARK {
            let unread = self.tail.saturating_sub(self.head);
            self.buf.copy_within(self.head..self.tail, 0);
            self.head = 0;
            self.tail = unread;
        }
    }

    /// Appends raw wire bytes into the fixed buffer (test helper).
    #[cfg(test)]
    pub(crate) fn push_bytes_for_test(&mut self, data: &[u8]) -> usize {
        self.compact_for_read();
        let space = self.buf.len().saturating_sub(self.tail);
        let take = space.min(data.len());
        let Some(end) = self.tail.checked_add(take) else {
            return 0;
        };
        if let (Some(dst), Some(src)) = (self.buf.get_mut(self.tail..end), data.get(..take)) {
            dst.copy_from_slice(src);
            self.tail = end;
            take
        } else {
            0
        }
    }

    /// Advances the `Header` state only: returns `Some(BatchStep)` when the
    /// header itself yielded an immediate event (0-byte control/data), needed
    /// more bytes, or errored; returns `None` after transitioning into
    /// `ControlPayload` or `DataPayload` (or skipping an empty non-final
    /// fragment).
    fn advance_header(&mut self) -> Option<PollBuffered> {
        let avail = self.buffered();
        let (Some(&b0), Some(&b1)) = (avail.first(), avail.get(1)) else {
            return Some(PollBuffered::NeedMore);
        };
        let fin = (b0 & 0x80) != 0;
        let rsv = b0 & 0x70;
        let opcode = b0 & 0x0F;
        let masked = (b1 & 0x80) != 0;
        let len7 = b1 & 0x7F;
        // RFC 6455 §5.1 / §5.2: server frames must be unmasked and RSV bits
        // must be 0 without negotiated extensions.
        if rsv != 0 || masked {
            return Some(PollBuffered::Error(CodecError::Protocol));
        }
        let (header_len, payload_len) = match len7 {
            0..=125 => (2_usize, u64::from(len7)),
            126 => {
                let Some(ext) = avail.get(2..4) else {
                    return Some(PollBuffered::NeedMore);
                };
                let Ok(arr): Result<[u8; 2], _> = ext.try_into() else {
                    return Some(PollBuffered::Error(CodecError::Protocol));
                };
                let len16 = u16::from_be_bytes(arr);
                // RFC 6455 §5.2 requires minimal length encoding.
                if len16 < 126 {
                    return Some(PollBuffered::Error(CodecError::Protocol));
                }
                (4_usize, u64::from(len16))
            }
            127 => {
                let Some(ext) = avail.get(2..10) else {
                    return Some(PollBuffered::NeedMore);
                };
                let Ok(arr): Result<[u8; 8], _> = ext.try_into() else {
                    return Some(PollBuffered::Error(CodecError::Protocol));
                };
                let len64 = u64::from_be_bytes(arr);
                if !(65_536..=MAX_FRAME_LEN_U64).contains(&len64) {
                    return Some(PollBuffered::Error(CodecError::Protocol));
                }
                (10_usize, len64)
            }
            _ => return Some(PollBuffered::Error(CodecError::Protocol)),
        };

        match opcode {
            OPCODE_CLOSE | OPCODE_PING | OPCODE_PONG => {
                if !fin || payload_len > MAX_CONTROL_PAYLOAD_BYTES as u64 {
                    return Some(PollBuffered::Error(CodecError::Protocol));
                }
                let Ok(expected) = usize::try_from(payload_len) else {
                    return Some(PollBuffered::Error(CodecError::Protocol));
                };
                self.consume(header_len);
                if expected == 0 {
                    let ev = match opcode {
                        OPCODE_CLOSE => IncomingEvent::Close {
                            code: 1005,
                            reason: String::new(),
                        },
                        OPCODE_PING => IncomingEvent::Ping(Vec::new()),
                        _ => IncomingEvent::Pong(Vec::new()),
                    };
                    return Some(PollBuffered::Event(ev));
                }
                self.state = ReaderState::ControlPayload {
                    opcode,
                    expected,
                    buf: [0_u8; MAX_CONTROL_PAYLOAD_BYTES],
                    filled: 0,
                };
                None
            }
            OPCODE_CONTINUATION | OPCODE_TEXT | OPCODE_BINARY => {
                let kind = match opcode {
                    OPCODE_CONTINUATION => {
                        let Some(kind) = self.fragment_kind else {
                            return Some(PollBuffered::Error(CodecError::Protocol));
                        };
                        kind
                    }
                    OPCODE_TEXT => {
                        if self.fragment_kind.is_some() {
                            return Some(PollBuffered::Error(CodecError::Protocol));
                        }
                        WebSocketMessageKind::Text
                    }
                    _ => {
                        if self.fragment_kind.is_some() {
                            return Some(PollBuffered::Error(CodecError::Protocol));
                        }
                        WebSocketMessageKind::Binary
                    }
                };
                self.consume(header_len);
                self.fragment_kind = if fin { None } else { Some(kind) };
                if payload_len == 0 {
                    if fin {
                        self.consecutive_empty_fragments = 0;
                        if kind == WebSocketMessageKind::Text && self.utf8.finish().is_err() {
                            return Some(PollBuffered::Error(CodecError::InvalidUtf8));
                        }
                        return Some(PollBuffered::Event(IncomingEvent::Data {
                            kind,
                            fin: true,
                            bytes: Bytes::new(),
                        }));
                    }
                    let Some(next_empty) = self.consecutive_empty_fragments.checked_add(1) else {
                        return Some(PollBuffered::Error(CodecError::Protocol));
                    };
                    if next_empty > MAX_CONSECUTIVE_EMPTY_FRAGMENTS {
                        return Some(PollBuffered::Error(CodecError::Protocol));
                    }
                    self.consecutive_empty_fragments = next_empty;
                    None
                } else {
                    self.consecutive_empty_fragments = 0;
                    self.state = ReaderState::DataPayload {
                        remaining: payload_len,
                        frame_fin: fin,
                        kind,
                    };
                    None
                }
            }
            _ => Some(PollBuffered::Error(CodecError::Protocol)),
        }
    }

    /// Synchronously advances the RFC 6455 parser on already-buffered bytes.
    ///
    /// Data slices are capped at `max_data_bytes` (clamped to at least 1 when
    /// reading non-empty payload; callers pausing inbound flow must stop
    /// polling instead of passing `0`).
    pub(crate) fn next_buffered(&mut self, max_data_bytes: usize) -> PollBuffered {
        loop {
            match &mut self.state {
                ReaderState::Header => {
                    if let Some(done) = self.advance_header() {
                        return done;
                    }
                }
                ReaderState::ControlPayload {
                    opcode,
                    expected,
                    buf,
                    filled,
                } => {
                    let opcode_val = *opcode;
                    let expected_val = *expected;
                    let filled_val = *filled;
                    let need = expected_val.saturating_sub(filled_val);
                    let avail_len = self.tail.saturating_sub(self.head);
                    if avail_len == 0 {
                        return PollBuffered::NeedMore;
                    }
                    let take = need.min(avail_len);
                    let Some(src_end) = self.head.checked_add(take) else {
                        return PollBuffered::Error(CodecError::Protocol);
                    };
                    let Some(dst_end) = filled_val.checked_add(take) else {
                        return PollBuffered::Error(CodecError::Protocol);
                    };
                    let (Some(dst), Some(src)) = (
                        buf.get_mut(filled_val..dst_end),
                        self.buf.get(self.head..src_end),
                    ) else {
                        return PollBuffered::Error(CodecError::Protocol);
                    };
                    dst.copy_from_slice(src);
                    *filled = dst_end;
                    let completed = if dst_end < expected_val {
                        None
                    } else {
                        let Some(payload) = buf.get(..expected_val) else {
                            return PollBuffered::Error(CodecError::Protocol);
                        };
                        Some(match opcode_val {
                            OPCODE_CLOSE => match decode_close_payload(payload) {
                                Ok((code, reason)) => {
                                    PollBuffered::Event(IncomingEvent::Close { code, reason })
                                }
                                Err(err) => PollBuffered::Error(err),
                            },
                            OPCODE_PING => {
                                PollBuffered::Event(IncomingEvent::Ping(payload.to_vec()))
                            }
                            _ => PollBuffered::Event(IncomingEvent::Pong(payload.to_vec())),
                        })
                    };
                    self.consume(take);
                    if let Some(result) = completed {
                        self.state = ReaderState::Header;
                        return result;
                    }
                    return PollBuffered::NeedMore;
                }
                ReaderState::DataPayload {
                    remaining,
                    frame_fin,
                    kind,
                } => {
                    let remaining_val = *remaining;
                    let frame_fin_val = *frame_fin;
                    let kind_val = *kind;
                    let avail_len = self.tail.saturating_sub(self.head);
                    if avail_len == 0 {
                        return PollBuffered::NeedMore;
                    }
                    let rem_usize = usize::try_from(remaining_val).unwrap_or(usize::MAX);
                    let limit = max_data_bytes.max(1);
                    let take = avail_len.min(rem_usize).min(limit);
                    let Some(src_end) = self.head.checked_add(take) else {
                        return PollBuffered::Error(CodecError::Protocol);
                    };
                    let Some(slice) = self.buf.get(self.head..src_end) else {
                        return PollBuffered::Error(CodecError::Protocol);
                    };
                    let new_remaining =
                        remaining_val.saturating_sub(u64::try_from(take).unwrap_or(u64::MAX));
                    let chunk_fin = new_remaining == 0 && frame_fin_val;
                    if kind_val == WebSocketMessageKind::Text {
                        if self.utf8.push(slice).is_err() {
                            return PollBuffered::Error(CodecError::InvalidUtf8);
                        }
                        if chunk_fin && self.utf8.finish().is_err() {
                            return PollBuffered::Error(CodecError::InvalidUtf8);
                        }
                    }
                    let bytes = Bytes::copy_from_slice(slice);
                    self.consume(take);
                    if new_remaining == 0 {
                        self.state = ReaderState::Header;
                    } else if let ReaderState::DataPayload { remaining, .. } = &mut self.state {
                        *remaining = new_remaining;
                    }
                    return PollBuffered::Event(IncomingEvent::Data {
                        kind: kind_val,
                        fin: chunk_fin,
                        bytes,
                    });
                }
            }
        }
    }

    /// Cancellation-safe poll for the next inbound data batch (formatted with
    /// 4-byte in-band `data_pipe` record headers) or control frame.
    ///
    /// Consecutive data slices already buffered in the fixed `64 KiB` read
    /// buffer are packed into a single [`PipeOrControl::DataBatch`] up to
    /// `MAX_WEBSOCKET_PIPE_SLICE_BYTES + WEBSOCKET_PIPE_HEADER_BYTES` bytes so
    /// high-frequency small messages amortize `data_pipe` lock/wake overhead
    /// without waiting for additional socket reads or reordering control
    /// frames. Returns `Ok(None)` on clean transport EOF.
    pub(crate) fn poll_next_pipe_or_control<S: AsyncRead + Unpin>(
        &mut self,
        stream: &mut S,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Option<PipeOrControl>, ReadError>> {
        if let Some(err) = self.pending_error.take() {
            return Poll::Ready(Err(ReadError::Codec(err)));
        }
        // Allow a full 64 KiB read-buffer slice plus its 4-byte record header
        // (`65,540` bytes) in one batch so a full TCP read is never split into
        // a 65,532-byte record followed by a tiny 4-byte orphan record; three
        // full batches fit in the 256 KiB ring while `PipeRead` fires at 128 KiB.
        const MAX_BATCH_BYTES: usize = MAX_WEBSOCKET_PIPE_SLICE_BYTES + WEBSOCKET_PIPE_HEADER_BYTES;
        let mut batch: Vec<u8> = Vec::new();
        loop {
            // If we already packed at least one data record and the next
            // buffered header is a control frame (or error/incomplete), flush
            // the data batch first so wire ordering is strictly preserved.
            if !batch.is_empty() && matches!(self.state, ReaderState::Header) {
                let avail = self.buffered();
                let Some(&b0) = avail.first() else {
                    return Poll::Ready(Ok(Some(PipeOrControl::DataBatch(Bytes::from(batch)))));
                };
                let opcode = b0 & 0x0F;
                if matches!(opcode, OPCODE_CLOSE | OPCODE_PING | OPCODE_PONG) {
                    return Poll::Ready(Ok(Some(PipeOrControl::DataBatch(Bytes::from(batch)))));
                }
            }

            let max_slice = if batch.is_empty() {
                MAX_WEBSOCKET_PIPE_SLICE_BYTES
            } else {
                let room = MAX_BATCH_BYTES.saturating_sub(batch.len());
                if room <= WEBSOCKET_PIPE_HEADER_BYTES {
                    return Poll::Ready(Ok(Some(PipeOrControl::DataBatch(Bytes::from(batch)))));
                }
                room.saturating_sub(WEBSOCKET_PIPE_HEADER_BYTES)
                    .min(MAX_WEBSOCKET_PIPE_SLICE_BYTES)
            };

            match self.next_buffered_into_batch(max_slice, &mut batch) {
                BatchStep::Appended => {
                    if batch.len() >= MAX_WEBSOCKET_PIPE_SLICE_BYTES {
                        return Poll::Ready(Ok(Some(PipeOrControl::DataBatch(Bytes::from(batch)))));
                    }
                    continue;
                }
                BatchStep::Control(ctrl) => {
                    debug_assert!(batch.is_empty());
                    return Poll::Ready(Ok(Some(ctrl)));
                }
                BatchStep::Error(err) => {
                    if !batch.is_empty() {
                        // Flush already-validated slices before surfacing the
                        // following frame's error so complete preceding messages
                        // are delivered prior to `error` + `close`.
                        self.pending_error = Some(err);
                        return Poll::Ready(Ok(Some(PipeOrControl::DataBatch(Bytes::from(batch)))));
                    }
                    return Poll::Ready(Err(ReadError::Codec(err)));
                }
                BatchStep::NeedMore => {
                    if !batch.is_empty() {
                        return Poll::Ready(Ok(Some(PipeOrControl::DataBatch(Bytes::from(batch)))));
                    }
                }
            }

            self.compact_for_read();
            let Some(dst) = self.buf.get_mut(self.tail..) else {
                return Poll::Ready(Err(ReadError::Codec(CodecError::Protocol)));
            };
            if dst.is_empty() {
                return Poll::Ready(Err(ReadError::Codec(CodecError::Protocol)));
            }
            let mut read_buf = ReadBuf::new(dst);
            match Pin::new(&mut *stream).poll_read(cx, &mut read_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(_)) => return Poll::Ready(Err(ReadError::Io)),
                Poll::Ready(Ok(())) => {
                    let n = read_buf.filled().len();
                    if n == 0 {
                        return Poll::Ready(Ok(None));
                    }
                    let Some(new_tail) = self.tail.checked_add(n) else {
                        return Poll::Ready(Err(ReadError::Codec(CodecError::Protocol)));
                    };
                    self.tail = new_tail;
                }
            }
        }
    }

    fn next_buffered_into_batch(
        &mut self,
        max_data_bytes: usize,
        batch: &mut Vec<u8>,
    ) -> BatchStep {
        loop {
            match self.state {
                ReaderState::Header => {
                    if let Some(done) = self.advance_header() {
                        return match done {
                            PollBuffered::NeedMore => BatchStep::NeedMore,
                            PollBuffered::Error(err) => BatchStep::Error(err),
                            PollBuffered::Event(IncomingEvent::Data { kind, fin, bytes }) => {
                                let Some(header) =
                                    encode_pipe_record_header(kind, fin, bytes.len())
                                else {
                                    return BatchStep::Error(CodecError::Protocol);
                                };
                                if batch.is_empty() {
                                    batch.reserve(
                                        WEBSOCKET_PIPE_HEADER_BYTES.saturating_add(bytes.len()),
                                    );
                                }
                                batch.extend_from_slice(&header);
                                batch.extend_from_slice(&bytes);
                                BatchStep::Appended
                            }
                            PollBuffered::Event(IncomingEvent::Ping(payload)) => {
                                BatchStep::Control(PipeOrControl::Ping(payload))
                            }
                            PollBuffered::Event(IncomingEvent::Pong(payload)) => {
                                BatchStep::Control(PipeOrControl::Pong(payload))
                            }
                            PollBuffered::Event(IncomingEvent::Close { code, reason }) => {
                                BatchStep::Control(PipeOrControl::Close { code, reason })
                            }
                        };
                    }
                }
                ReaderState::DataPayload {
                    remaining,
                    frame_fin,
                    kind,
                } => {
                    let avail_len = self.tail.saturating_sub(self.head);
                    if avail_len == 0 {
                        return BatchStep::NeedMore;
                    }
                    let rem_usize = usize::try_from(remaining).unwrap_or(usize::MAX);
                    let limit = max_data_bytes.max(1);
                    let take = avail_len.min(rem_usize).min(limit);
                    let Some(src_end) = self.head.checked_add(take) else {
                        return BatchStep::Error(CodecError::Protocol);
                    };
                    let Some(slice) = self.buf.get(self.head..src_end) else {
                        return BatchStep::Error(CodecError::Protocol);
                    };
                    let new_remaining =
                        remaining.saturating_sub(u64::try_from(take).unwrap_or(u64::MAX));
                    let chunk_fin = new_remaining == 0 && frame_fin;
                    if kind == WebSocketMessageKind::Text {
                        if self.utf8.push(slice).is_err() {
                            return BatchStep::Error(CodecError::InvalidUtf8);
                        }
                        if chunk_fin && self.utf8.finish().is_err() {
                            return BatchStep::Error(CodecError::InvalidUtf8);
                        }
                    }
                    let Some(header) = encode_pipe_record_header(kind, chunk_fin, take) else {
                        return BatchStep::Error(CodecError::Protocol);
                    };
                    if batch.is_empty() {
                        batch.reserve(WEBSOCKET_PIPE_HEADER_BYTES.saturating_add(take));
                    }
                    batch.extend_from_slice(&header);
                    batch.extend_from_slice(slice);
                    self.consume(take);
                    if new_remaining == 0 {
                        self.state = ReaderState::Header;
                    } else if let ReaderState::DataPayload { remaining, .. } = &mut self.state {
                        *remaining = new_remaining;
                    }
                    return BatchStep::Appended;
                }
                ReaderState::ControlPayload { .. } => {
                    return match self.next_buffered(max_data_bytes) {
                        PollBuffered::NeedMore => BatchStep::NeedMore,
                        PollBuffered::Error(err) => BatchStep::Error(err),
                        PollBuffered::Event(IncomingEvent::Ping(payload)) => {
                            BatchStep::Control(PipeOrControl::Ping(payload))
                        }
                        PollBuffered::Event(IncomingEvent::Pong(payload)) => {
                            BatchStep::Control(PipeOrControl::Pong(payload))
                        }
                        PollBuffered::Event(IncomingEvent::Close { code, reason }) => {
                            BatchStep::Control(PipeOrControl::Close { code, reason })
                        }
                        PollBuffered::Event(IncomingEvent::Data { .. }) => {
                            BatchStep::Error(CodecError::Protocol)
                        }
                    };
                }
            }
        }
    }
}

fn fill_masking_key(mask: &mut [u8; 4]) -> io::Result<()> {
    static PROVIDER: OnceLock<rustls::crypto::CryptoProvider> = OnceLock::new();
    let provider = PROVIDER.get_or_init(rustls::crypto::aws_lc_rs::default_provider);
    provider
        .secure_random
        .fill(mask)
        .map_err(|_| io::Error::other("WebSocket masking CSPRNG failed"))
}

/// Fixed-memory masked client frame writer (RFC 6455 §5.3).
pub(crate) struct FrameWriter {
    scratch: Vec<u8>,
}

impl FrameWriter {
    pub(crate) fn new() -> Self {
        Self {
            scratch: Vec::new(),
        }
    }

    /// Writes a masked client data frame (`Text`, `Binary`, or `Continuation`).
    pub(crate) async fn write_data<S: AsyncWrite + Unpin>(
        &mut self,
        stream: &mut S,
        kind: WebSocketMessageKind,
        first: bool,
        fin: bool,
        payload: &[u8],
    ) -> io::Result<()> {
        let opcode = if !first {
            OPCODE_CONTINUATION
        } else {
            match kind {
                WebSocketMessageKind::Text => OPCODE_TEXT,
                WebSocketMessageKind::Binary => OPCODE_BINARY,
            }
        };
        self.write_masked_frame(stream, opcode, fin, payload).await
    }

    /// Writes a masked client `Pong` control frame (`payload.len() <= 125`).
    pub(crate) async fn write_pong<S: AsyncWrite + Unpin>(
        &mut self,
        stream: &mut S,
        payload: &[u8],
    ) -> io::Result<()> {
        let capped = payload
            .get(..payload.len().min(MAX_CONTROL_PAYLOAD_BYTES))
            .unwrap_or(&[]);
        self.write_masked_frame(stream, OPCODE_PONG, true, capped)
            .await
    }

    /// Writes a masked client `Close` control frame.
    pub(crate) async fn write_close<S: AsyncWrite + Unpin>(
        &mut self,
        stream: &mut S,
        code: Option<u16>,
        reason: &str,
    ) -> io::Result<()> {
        let mut body = [0_u8; MAX_CONTROL_PAYLOAD_BYTES];
        let len = if let Some(code_val) = code {
            let reason_bytes = reason.as_bytes();
            let reason_len = reason_bytes.len().min(MAX_WEBSOCKET_CLOSE_REASON_BYTES);
            let Some(end) = 2_usize.checked_add(reason_len) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "close reason overflow",
                ));
            };
            if let Some(dst_code) = body.get_mut(..2) {
                dst_code.copy_from_slice(&code_val.to_be_bytes());
            }
            if let (Some(dst_reason), Some(src_reason)) =
                (body.get_mut(2..end), reason_bytes.get(..reason_len))
            {
                dst_reason.copy_from_slice(src_reason);
            }
            end
        } else {
            0
        };
        let payload = body.get(..len).unwrap_or(&[]);
        self.write_masked_frame(stream, OPCODE_CLOSE, true, payload)
            .await
    }

    async fn write_masked_frame<S: AsyncWrite + Unpin>(
        &mut self,
        stream: &mut S,
        opcode: u8,
        fin: bool,
        payload: &[u8],
    ) -> io::Result<()> {
        let mut mask = [0_u8; 4];
        fill_masking_key(&mut mask)?;
        let b0 = if fin { 0x80 | opcode } else { opcode };
        let len = payload.len();
        let mut header = [0_u8; 14];
        let header_len: usize = if len < 126 {
            let len_u8 = u8::try_from(len).unwrap_or(0);
            if let Some(dst) = header.get_mut(..6) {
                dst.copy_from_slice(&[b0, 0x80 | len_u8, mask[0], mask[1], mask[2], mask[3]]);
            }
            6
        } else if let Ok(len_u16) = u16::try_from(len) {
            let len_bytes = len_u16.to_be_bytes();
            if let Some(dst) = header.get_mut(..8) {
                dst.copy_from_slice(&[
                    b0,
                    0x80 | 126,
                    len_bytes[0],
                    len_bytes[1],
                    mask[0],
                    mask[1],
                    mask[2],
                    mask[3],
                ]);
            }
            8
        } else {
            let len_bytes = (u64::try_from(len).unwrap_or(u64::MAX)).to_be_bytes();
            if let Some(dst) = header.get_mut(..14) {
                dst.copy_from_slice(&[
                    b0,
                    0x80 | 127,
                    len_bytes[0],
                    len_bytes[1],
                    len_bytes[2],
                    len_bytes[3],
                    len_bytes[4],
                    len_bytes[5],
                    len_bytes[6],
                    len_bytes[7],
                    mask[0],
                    mask[1],
                    mask[2],
                    mask[3],
                ]);
            }
            14
        };

        let header_slice = header.get(..header_len).unwrap_or(&[]);
        if payload.is_empty() {
            stream.write_all(header_slice).await?;
            stream.flush().await?;
            return Ok(());
        }

        // Mask in bounded chunks up to `READ_BUFFER_BYTES` so outbound scratch
        // memory stays capped regardless of `payload.len()`.
        let first_chunk_len = payload.len().min(READ_BUFFER_BYTES);
        self.scratch.clear();
        self.scratch
            .reserve(header_len.saturating_add(first_chunk_len));
        self.scratch.extend_from_slice(header_slice);

        let mut offset: usize = 0;
        while offset < payload.len() {
            let take = payload.len().saturating_sub(offset).min(READ_BUFFER_BYTES);
            let Some(end) = offset.checked_add(take) else {
                break;
            };
            let Some(chunk) = payload.get(offset..end) else {
                break;
            };
            for (idx, &byte) in chunk.iter().enumerate() {
                let mask_byte = match offset.wrapping_add(idx) & 3 {
                    0 => mask[0],
                    1 => mask[1],
                    2 => mask[2],
                    _ => mask[3],
                };
                self.scratch.push(byte ^ mask_byte);
            }
            stream.write_all(&self.scratch).await?;
            self.scratch.clear();
            offset = end;
        }
        stream.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(if fin { 0x80 | opcode } else { opcode });
        if payload.len() < 126 {
            out.push(payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            out.push(126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn incremental_utf8_handles_split_multibyte_and_fails_fast() {
        // 4-byte emoji split 1+1+1+1
        let mut v = IncrementalUtf8::default();
        let emoji = "😀".as_bytes();
        assert_eq!(emoji.len(), 4);
        for &b in emoji {
            assert_eq!(v.push(&[b]), Ok(()));
        }
        assert_eq!(v.finish(), Ok(()));

        // 3-byte char followed immediately by invalid byte in same second chunk
        let mut v = IncrementalUtf8::default();
        let valid_3 = "世".as_bytes();
        assert_eq!(v.push(&valid_3[..1]), Ok(()));
        assert_eq!(v.push(&[valid_3[1], valid_3[2], 0xFF]), Err(()));

        // 3-byte char completed + start of next 3-byte char in same chunk
        let mut v = IncrementalUtf8::default();
        assert_eq!(v.push(&valid_3[..1]), Ok(()));
        assert_eq!(v.push(&[valid_3[1], valid_3[2], valid_3[0]]), Ok(()));
        assert_eq!(v.push(&valid_3[1..]), Ok(()));
        assert_eq!(v.finish(), Ok(()));

        // Surrogate U+D800 (ED A0 80) fails fast on 2nd byte
        let mut v = IncrementalUtf8::default();
        assert_eq!(v.push(&[0xED]), Ok(()));
        assert_eq!(v.push(&[0xA0]), Err(()));

        // Truncated multi-byte sequence rejected at finish()
        let mut v = IncrementalUtf8::default();
        assert_eq!(v.push(&valid_3[..2]), Ok(()));
        assert_eq!(v.finish(), Err(()));
    }

    #[test]
    fn parse_handshake_response_handles_valid_101_non_101_and_rejects_malformed() {
        let raw = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: abc=\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2";
        let (status, headers) = parse_handshake_response(raw).unwrap();
        assert_eq!(status, 101);
        assert_eq!(headers.get_all("set-cookie").iter().count(), 2);

        // Omitted reason phrase is valid per RFC 9112.
        let (status, _) = parse_handshake_response(b"HTTP/1.1 101\r\nUpgrade: websocket").unwrap();
        assert_eq!(status, 101);

        // Non-101 preserves status & headers.
        let (status, headers) =
            parse_handshake_response(b"HTTP/1.1 302 Found\r\nSet-Cookie: r=1").unwrap();
        assert_eq!(status, 302);
        assert_eq!(headers.get("set-cookie").unwrap(), "r=1");

        // Reject HTTP/1.0, obs-fold, missing colon, space before colon, lone LF, bad code.
        assert!(parse_handshake_response(b"HTTP/1.0 101 OK\r\nUpgrade: websocket").is_err());
        assert!(parse_handshake_response(b"HTTP/1.1 101 OK\r\n folded: value").is_err());
        assert!(parse_handshake_response(b"HTTP/1.1 101 OK\r\nNoColon").is_err());
        assert!(parse_handshake_response(b"HTTP/1.1 101 OK\r\nBad Name: val").is_err());
        assert!(parse_handshake_response(b"HTTP/1.1 101 OK\nUpgrade: websocket").is_err());
        assert!(parse_handshake_response(b"HTTP/1.1 99 Bad\r\nUpgrade: websocket").is_err());
        assert!(parse_handshake_response(b"HTTP/1.1 101X\r\nUpgrade: websocket").is_err());
    }

    #[test]
    fn perform_handshake_preserves_post_101_tail_bytes() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let accept = derive_accept_key(key.as_bytes());
        let tail_frame = build_server_frame(true, OPCODE_TEXT, b"hello-tail");
        let mut wire = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .into_bytes();
        wire.extend_from_slice(&tail_frame);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let (mut client, mut server) = tokio::io::duplex(4096);
            let server_task = tokio::spawn(async move {
                let mut req = [0_u8; 1024];
                let n = server.read(&mut req).await.unwrap();
                assert!(n > 0);
                server.write_all(&wire).await.unwrap();
            });
            let req = encode_handshake_request(
                "/ws?x=1",
                "example.test",
                key,
                "http://example.test",
                "ua",
                &[],
                &[],
                None,
            )
            .unwrap();
            let mut ok = perform_handshake(&mut client, &req, key).await.unwrap();
            assert_eq!(ok.reader.buffered_len(), tail_frame.len());
            assert_eq!(
                ok.reader.next_buffered(READ_BUFFER_BYTES),
                PollBuffered::Event(IncomingEvent::Data {
                    kind: WebSocketMessageKind::Text,
                    fin: true,
                    bytes: Bytes::from_static(b"hello-tail"),
                })
            );
            server_task.await.unwrap();
        });
    }

    #[test]
    fn streaming_reader_handles_large_single_frame_with_fixed_64k_buffer() {
        let mut reader = FrameReader::new_for_test();
        let initial_cap = reader.buffer_capacity();
        assert_eq!(initial_cap, READ_BUFFER_BYTES);

        // Declare a single 60 MiB binary frame (like boundary server.py) and
        // feed 200 KiB of it: buffer capacity must never grow.
        let declared_len: u64 = 60 * 1024 * 1024;
        let mut header = [0_u8; 10];
        header[0] = 0x82; // fin=1, binary
        header[1] = 127;
        header[2..10].copy_from_slice(&declared_len.to_be_bytes());
        assert_eq!(reader.push_bytes_for_test(&header), 10);

        let chunk = vec![0xAB_u8; 16 * 1024];
        let mut received: usize = 0;
        for _ in 0..16 {
            assert_eq!(reader.push_bytes_for_test(&chunk), chunk.len());
            match reader.next_buffered(READ_BUFFER_BYTES) {
                PollBuffered::Event(IncomingEvent::Data {
                    kind: WebSocketMessageKind::Binary,
                    fin: false,
                    bytes,
                }) => {
                    assert_eq!(bytes.len(), chunk.len());
                    received += bytes.len();
                }
                other => panic!("expected streaming non-fin data chunk, got {other:?}"),
            }
            assert_eq!(reader.buffer_capacity(), READ_BUFFER_BYTES);
        }
        assert_eq!(received, 16 * chunk.len());
    }

    #[test]
    fn streaming_reader_handles_interleaved_controls_and_split_utf8_fragments() {
        let mut reader = FrameReader::new_for_test();
        let kanji = "世界".as_bytes(); // 6 bytes
        let mut wire = Vec::new();
        // Fragment 1: first byte of 世
        wire.extend_from_slice(&build_server_frame(false, OPCODE_TEXT, &kanji[..1]));
        // Interleaved Ping & Pong
        wire.extend_from_slice(&build_server_frame(true, OPCODE_PING, b"p1"));
        wire.extend_from_slice(&build_server_frame(true, OPCODE_PONG, b"p2"));
        // Fragment 2: remaining 5 bytes
        wire.extend_from_slice(&build_server_frame(true, OPCODE_CONTINUATION, &kanji[1..]));
        // Empty text message
        wire.extend_from_slice(&build_server_frame(true, OPCODE_TEXT, b""));
        // Clean close frame
        let mut close_body = Vec::from(1000_u16.to_be_bytes());
        close_body.extend_from_slice(b"done");
        wire.extend_from_slice(&build_server_frame(true, OPCODE_CLOSE, &close_body));

        // Feed 1 byte at a time to stress header/control/payload boundaries.
        let mut assembled_messages: Vec<(WebSocketMessageKind, Vec<u8>)> = Vec::new();
        let mut current: Option<(WebSocketMessageKind, Vec<u8>)> = None;
        let mut controls: Vec<IncomingEvent> = Vec::new();
        let mut saw_mid_message_ping = false;
        for &byte in &wire {
            assert_eq!(reader.push_bytes_for_test(&[byte]), 1);
            loop {
                match reader.next_buffered(READ_BUFFER_BYTES) {
                    PollBuffered::Event(IncomingEvent::Data { kind, fin, bytes }) => {
                        let entry = current.get_or_insert_with(|| (kind, Vec::new()));
                        assert_eq!(entry.0, kind);
                        entry.1.extend_from_slice(&bytes);
                        if fin {
                            assembled_messages.push(current.take().unwrap());
                        }
                    }
                    PollBuffered::Event(ev) => {
                        if matches!(ev, IncomingEvent::Ping(_)) && current.is_some() {
                            saw_mid_message_ping = true;
                        }
                        controls.push(ev);
                    }
                    PollBuffered::NeedMore => break,
                    PollBuffered::Error(err) => panic!("unexpected error: {err:?}"),
                }
            }
        }
        assert!(current.is_none());
        assert!(saw_mid_message_ping);
        assert_eq!(
            assembled_messages,
            vec![
                (WebSocketMessageKind::Text, kanji.to_vec()),
                (WebSocketMessageKind::Text, Vec::new()),
            ]
        );
        assert_eq!(
            controls,
            vec![
                IncomingEvent::Ping(b"p1".to_vec()),
                IncomingEvent::Pong(b"p2".to_vec()),
                IncomingEvent::Close {
                    code: 1000,
                    reason: "done".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn handshake_rejects_bad_accept_duplicates_header_limits_and_crlf_injection() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let accept = derive_accept_key(key.as_bytes());

        // Reject CRLF / NUL / invalid request-target in request builder.
        assert!(
            encode_handshake_request("no-slash", "h", key, "http://h", "", &[], &[], None).is_err()
        );
        assert!(
            encode_handshake_request("/ok\r\nEvil: 1", "h", key, "http://h", "", &[], &[], None)
                .is_err()
        );
        assert!(
            encode_handshake_request("/ok", "h\r\nX: 1", key, "http://h", "", &[], &[], None)
                .is_err()
        );

        // Reject > MAX_HANDSHAKE_HEADERS headers.
        let mut too_many = String::from("HTTP/1.1 101 OK");
        for i in 0..=MAX_HANDSHAKE_HEADERS {
            too_many.push_str(&format!("\r\nX-H-{i}: v"));
        }
        assert!(parse_handshake_response(too_many.as_bytes()).is_err());

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let req =
            encode_handshake_request("/ws", "h", key, "http://h", "", &[], &[], None).unwrap();

        for bad_resp in [
            // Missing Sec-WebSocket-Accept
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n".to_owned(),
            // Wrong Sec-WebSocket-Accept
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong==\r\n\r\n".to_owned(),
            // Duplicate Sec-WebSocket-Accept
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            ),
        ] {
            let req_clone = req.clone();
            rt.block_on(async move {
                let (mut client, mut server) = tokio::io::duplex(4096);
                let srv = tokio::spawn(async move {
                    let mut tmp = [0_u8; 512];
                    let _ = server.read(&mut tmp).await;
                    let _ = server.write_all(bad_resp.as_bytes()).await;
                });
                assert!(matches!(
                    perform_handshake(&mut client, &req_clone, key).await,
                    Err(HandshakeError::Protocol)
                ));
                let _ = srv.await;
            });
        }
    }

    #[test]
    fn streaming_reader_compacts_fixed_buffer_across_many_frames() {
        let mut reader = FrameReader::new_for_test();
        let msg = vec![b'z'; 5_000];
        let frame = build_server_frame(true, OPCODE_BINARY, &msg);
        // Push and drain 30 frames (150 KiB > 64 KiB fixed buffer) in partial
        // reads so `compact_for_read` runs repeatedly without ever growing `buf`.
        let mut completed = 0usize;
        let mut current = Vec::new();
        for _ in 0..30 {
            let mut off = 0;
            while off < frame.len() {
                let pushed = reader.push_bytes_for_test(&frame[off..]);
                assert!(pushed > 0);
                off += pushed;
                loop {
                    match reader.next_buffered(3_000) {
                        PollBuffered::Event(IncomingEvent::Data { fin, bytes, .. }) => {
                            current.extend_from_slice(&bytes);
                            if fin {
                                assert_eq!(current, msg);
                                current.clear();
                                completed += 1;
                            }
                        }
                        PollBuffered::NeedMore => break,
                        other => panic!("unexpected {other:?}"),
                    }
                }
            }
            assert_eq!(reader.buffer_capacity(), READ_BUFFER_BYTES);
        }
        assert_eq!(completed, 30);
    }

    #[test]
    fn empty_close_frame_decodes_as_1005() {
        let mut reader = FrameReader::new_for_test();
        reader.push_bytes_for_test(&[0x88, 0x00]);
        assert_eq!(
            reader.next_buffered(READ_BUFFER_BYTES),
            PollBuffered::Event(IncomingEvent::Close {
                code: 1005,
                reason: String::new(),
            })
        );
    }

    #[test]
    fn streaming_reader_rejects_protocol_and_utf8_violations() {
        let cases: &[(&str, Vec<u8>, CodecError)] = &[
            (
                "masked server frame",
                vec![0x81, 0x80, 1, 2, 3, 4],
                CodecError::Protocol,
            ),
            ("rsv1 set", vec![0xC1, 0x00], CodecError::Protocol),
            ("unknown opcode", vec![0x83, 0x00], CodecError::Protocol),
            ("fragmented ping", vec![0x09, 0x00], CodecError::Protocol),
            (
                "oversized control",
                vec![0x89, 126, 0, 126],
                CodecError::Protocol,
            ),
            (
                "non-minimal 16-bit len",
                vec![0x82, 126, 0, 125],
                CodecError::Protocol,
            ),
            (
                "non-minimal 64-bit len",
                vec![0x82, 127, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF],
                CodecError::Protocol,
            ),
            (
                "msb set in 64-bit len",
                vec![0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0],
                CodecError::Protocol,
            ),
            (
                "unexpected continuation",
                vec![0x80, 0x00],
                CodecError::Protocol,
            ),
            (
                "new text inside fragment",
                vec![0x01, 0x01, b'a', 0x81, 0x01, b'b'],
                CodecError::Protocol,
            ),
            (
                "invalid utf8 text",
                vec![0x81, 0x02, 0xFF, 0xFE],
                CodecError::InvalidUtf8,
            ),
            (
                "truncated utf8 on non-empty final text frame",
                vec![0x81, 0x02, 0xE4, 0xB8],
                CodecError::InvalidUtf8,
            ),
            (
                "truncated utf8 on empty final continuation",
                vec![0x01, 0x01, 0xE4, 0x80, 0x00],
                CodecError::InvalidUtf8,
            ),
            (
                "1-byte close body",
                vec![0x88, 0x01, 0x03],
                CodecError::InvalidClose(1002),
            ),
            (
                "forbidden close code 1005 on wire",
                vec![0x88, 0x02, 0x03, 0xED],
                CodecError::InvalidClose(1002),
            ),
            (
                "invalid utf8 in close reason",
                vec![0x88, 0x04, 0x03, 0xE8, 0xFF, 0xFE],
                CodecError::InvalidClose(1007),
            ),
        ];

        for (name, wire, expected) in cases {
            let mut reader = FrameReader::new_for_test();
            reader.push_bytes_for_test(wire);
            let mut got = None;
            for _ in 0..8 {
                match reader.next_buffered(READ_BUFFER_BYTES) {
                    PollBuffered::Event(_) => continue,
                    PollBuffered::Error(err) => {
                        got = Some(err);
                        break;
                    }
                    PollBuffered::NeedMore => break,
                }
            }
            assert_eq!(got, Some(*expected), "case {name}");
        }
    }

    #[test]
    fn streaming_reader_caps_consecutive_empty_fragments() {
        let mut reader = FrameReader::new_for_test();
        // Start with an empty non-final Text frame (count = 1).
        reader.push_bytes_for_test(&[0x01, 0x00]);
        assert_eq!(
            reader.next_buffered(READ_BUFFER_BYTES),
            PollBuffered::NeedMore
        );

        // Next 1023 empty continuations reach MAX_CONSECUTIVE_EMPTY_FRAGMENTS (1024).
        for _ in 1..MAX_CONSECUTIVE_EMPTY_FRAGMENTS {
            reader.push_bytes_for_test(&[0x00, 0x00]);
            assert_eq!(
                reader.next_buffered(READ_BUFFER_BYTES),
                PollBuffered::NeedMore
            );
        }
        // The 1025th triggers Protocol error.
        reader.push_bytes_for_test(&[0x00, 0x00]);
        assert_eq!(
            reader.next_buffered(READ_BUFFER_BYTES),
            PollBuffered::Error(CodecError::Protocol)
        );
    }

    #[test]
    fn frame_writer_masks_client_frames_for_all_length_classes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut writer = FrameWriter::new();
            for (len, expected_hdr_len) in [(0_usize, 6), (5, 6), (126, 8), (70_000, 14)] {
                let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
                let (mut client, mut server) = tokio::io::duplex(len + 64);
                let write_payload = payload.clone();
                let t = tokio::spawn(async move {
                    let mut buf = Vec::new();
                    server.read_to_end(&mut buf).await.unwrap();
                    buf
                });
                writer
                    .write_data(
                        &mut client,
                        WebSocketMessageKind::Binary,
                        true,
                        true,
                        &write_payload,
                    )
                    .await
                    .unwrap();
                drop(client);
                let wire = t.await.unwrap();
                assert_eq!(wire.len(), expected_hdr_len + len);
                assert_eq!(wire[0], 0x82);
                assert_ne!(wire[1] & 0x80, 0, "client frame must be masked");
                let mask = &wire[expected_hdr_len - 4..expected_hdr_len];
                let unmasked: Vec<u8> = wire[expected_hdr_len..]
                    .iter()
                    .enumerate()
                    .map(|(i, &b)| b ^ mask[i & 3])
                    .collect();
                assert_eq!(unmasked, payload);
            }
        });
    }

    #[test]
    fn poll_next_pipe_or_control_flushes_valid_batch_before_following_protocol_error() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // Single TCP chunk: valid Text frame "test" followed immediately by
            // reserved opcode 3 frame "LOL".
            let wire = b"\x81\x04test\x83\x03LOL";
            let mut buf = vec![0_u8; READ_BUFFER_BYTES];
            buf[..wire.len()].copy_from_slice(wire);
            let mut reader = FrameReader::with_initial_buffer(buf, 0, wire.len());
            let (mut client, _server) = tokio::io::duplex(64);

            let first =
                std::future::poll_fn(|cx| reader.poll_next_pipe_or_control(&mut client, cx))
                    .await
                    .unwrap()
                    .unwrap();
            let PipeOrControl::DataBatch(batch) = first else {
                panic!("expected DataBatch before protocol error, got {first:?}");
            };
            let hdr: [u8; WEBSOCKET_PIPE_HEADER_BYTES] =
                batch[..WEBSOCKET_PIPE_HEADER_BYTES].try_into().unwrap();
            assert_eq!(
                protocol::websocket::decode_pipe_record_header(hdr),
                Some((WebSocketMessageKind::Text, true, 4))
            );
            assert_eq!(&batch[WEBSOCKET_PIPE_HEADER_BYTES..], b"test");

            let second =
                std::future::poll_fn(|cx| reader.poll_next_pipe_or_control(&mut client, cx)).await;
            assert!(matches!(
                second,
                Err(ReadError::Codec(CodecError::Protocol))
            ));
        });
    }
}
