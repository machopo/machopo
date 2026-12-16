//! WebSocket IPC messages exchanged over the per-renderer control channel and
//! per-connection inbound [`ipc::data_pipe`] (Chromium's
//! `services/network/public/mojom/websocket.mojom`).
//!
//! All network sockets remain inside `net` / the browser process. Outbound
//! payloads are sliced into chunks of at most [`WEBSOCKET_CHUNK_BYTES`] bytes
//! and governed by a [`WEBSOCKET_FLOW_WINDOW_BYTES`] credit window (`SendChunk`
//! / `SendAck`). Inbound payloads stream directly through a dedicated
//! [`WEBSOCKET_DATA_PIPE_BYTES`] shared-memory `ipc::data_pipe` attached to
//! [`WebSocketClientEvent::Opened`] with a 4-byte in-band record header so
//! inbound bytes never queue on the control channel.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{BoundedBigBuffer, BoundedString, BoundedWire, MaxWireLen, WorkerToken};

/// Maximum live WebSocket connections permitted concurrently for a single
/// renderer process (matches Chromium's `kMaxWebSocketsPerRenderProcess`).
pub const MAX_WEBSOCKETS_PER_RENDERER: usize = 255;

/// Maximum payload byte length carried by a single
/// [`WebSocketHostRequest::SendChunk`] IPC message.
pub const WEBSOCKET_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum reassembled payload byte length of a single outbound WebSocket
/// message (`ws.send`).
pub const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum reassembled payload byte length of a single inbound WebSocket
/// message assembled inside the renderer (matches the subresource renderer
/// limit).
pub const MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES: usize = 1024 * 1024 * 1024;

/// Per-connection in-flight byte budget enforced for outbound
/// (`SendChunk` / `SendAck`) traffic.
pub const WEBSOCKET_FLOW_WINDOW_BYTES: u32 = 2 * 1024 * 1024;

/// Shared-memory ring capacity for each WebSocket's inbound `ipc::data_pipe`
/// (256 KiB, power-of-2 ring class holding four full 64 KiB framed batches so
/// producer and consumer stay pipelined without ping-pong stalls).
pub const WEBSOCKET_DATA_PIPE_BYTES: usize = 256 * 1024;

/// Maximum payload byte length carried by one in-band record written by `net`
/// into an inbound WebSocket `ipc::data_pipe` (64 KiB fixed read buffer).
pub const MAX_WEBSOCKET_PIPE_SLICE_BYTES: usize = 64 * 1024;

/// Byte length of the little-endian in-band record header preceding every
/// payload slice inside an inbound WebSocket `ipc::data_pipe`.
pub const WEBSOCKET_PIPE_HEADER_BYTES: usize = 4;

/// Maximum UTF-8 byte length of an RFC 6455 close frame reason payload (125
/// control-frame bytes minus the 2-byte status code).
pub const MAX_WEBSOCKET_CLOSE_REASON_BYTES: usize = 123;

/// Defensive upper bound on the serialized byte length of the comma-separated
/// `Sec-WebSocket-Protocol` request header accepted across IPC.
pub const MAX_WEBSOCKET_PROTOCOLS_BYTES: usize = 64 * 1024;

/// Wire byte budget for [`BoundedWebSocketProtocols`] (covers any valid
/// `Sec-WebSocket-Protocol` list whose joined header fits within
/// [`MAX_WEBSOCKET_PROTOCOLS_BYTES`], including per-element postcard length
/// prefixes).
pub const MAX_WEBSOCKET_PROTOCOLS_WIRE_BYTES: usize = 128 * 1024;

/// Bounded pre-encoded `Sec-WebSocket-Protocol` list sent once during `Open`.
pub type BoundedWebSocketProtocols = BoundedWire<Vec<String>, MAX_WEBSOCKET_PROTOCOLS_WIRE_BYTES>;

/// Bounded outbound payload chunk (`<= WEBSOCKET_CHUNK_BYTES`).
pub type BoundedWebSocketChunk = BoundedBigBuffer<WEBSOCKET_CHUNK_BYTES>;

/// Bounded RFC 6455 close reason (`<= 123` UTF-8 bytes).
pub type BoundedWebSocketCloseReason = BoundedString<MAX_WEBSOCKET_CLOSE_REASON_BYTES>;

/// Bounded negotiated subprotocol or extensions header string (`<= 64 KiB`).
pub type BoundedWebSocketProtocol = BoundedString<MAX_WEBSOCKET_PROTOCOLS_BYTES>;

/// RFC 6455 data message opcode exposed across IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum WebSocketMessageKind {
    Text,
    Binary,
}

/// Encodes the 4-byte little-endian in-band record header written into an
/// inbound WebSocket `ipc::data_pipe`:
/// - bit 31: `fin` (`1` marks the final slice of the WebSocket message)
/// - bit 30: `kind` (`0` = `Text`, `1` = `Binary`)
/// - bits 0..30: `chunk_len` (`0..=MAX_WEBSOCKET_PIPE_SLICE_BYTES`)
///
/// Returns `None` if `chunk_len > MAX_WEBSOCKET_PIPE_SLICE_BYTES`.
#[must_use]
pub fn encode_pipe_record_header(
    kind: WebSocketMessageKind,
    fin: bool,
    chunk_len: usize,
) -> Option<[u8; WEBSOCKET_PIPE_HEADER_BYTES]> {
    if chunk_len > MAX_WEBSOCKET_PIPE_SLICE_BYTES {
        return None;
    }
    let len_u32 = u32::try_from(chunk_len).ok()?;
    let fin_bit: u32 = if fin { 1_u32 << 31 } else { 0 };
    let kind_bit: u32 = match kind {
        WebSocketMessageKind::Text => 0,
        WebSocketMessageKind::Binary => 1_u32 << 30,
    };
    Some((fin_bit | kind_bit | len_u32).to_le_bytes())
}

/// Decodes a 4-byte little-endian in-band record header read from an inbound
/// WebSocket `ipc::data_pipe`. Returns `None` if `chunk_len` exceeds
/// [`MAX_WEBSOCKET_PIPE_SLICE_BYTES`].
#[must_use]
pub fn decode_pipe_record_header(
    raw: [u8; WEBSOCKET_PIPE_HEADER_BYTES],
) -> Option<(WebSocketMessageKind, bool, usize)> {
    let word = u32::from_le_bytes(raw);
    let fin = (word & (1_u32 << 31)) != 0;
    let kind = if (word & (1_u32 << 30)) != 0 {
        WebSocketMessageKind::Binary
    } else {
        WebSocketMessageKind::Text
    };
    let len = usize::try_from(word & 0x3FFF_FFFF).ok()?;
    if len > MAX_WEBSOCKET_PIPE_SLICE_BYTES {
        return None;
    }
    Some((kind, fin, len))
}

/// Renderer-to-browser WebSocket command authorized on the IO thread against
/// the renderer's trusted `(loader, worker)` binding. Note that `Origin` is
/// intentionally absent: the browser always supplies the authoritative origin.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebSocketHostRequest {
    /// Starts a WebSocket connection using the trusted security state bound to
    /// `(loader, worker)`. `socket_id` is the request's number: the
    /// connection's events are the parts of its answer, `Closed` the answer.
    /// @boundary size=bounded(2MiB+128KiB); reply=WebSocketClientEvent::Closed; retain=ws-conn; auth=loader-origin
    Open {
        socket_id: u64,
        loader: u64,
        worker: Option<WorkerToken>,
        url: crate::BoundedUrl,
        protocols: BoundedWebSocketProtocols,
    },
    /// Appends a payload chunk (`data.len() <= WEBSOCKET_CHUNK_BYTES`) to the
    /// current outbound message. Every chunk consumes `data.len()` bytes from
    /// the outbound flow window until released by [`WebSocketClientEvent::SendAck`].
    /// @boundary size=bounded(256KiB); retain=ws-conn; auth=renderer-scope
    SendChunk {
        socket_id: u64,
        kind: WebSocketMessageKind,
        fin: bool,
        data: BoundedWebSocketChunk,
    },
    /// Initiates the RFC 6455 closing handshake after previously queued
    /// outbound messages finish transmitting.
    /// @boundary size=bounded(123B); retain=ws-conn; auth=renderer-scope
    Close {
        socket_id: u64,
        code: Option<u16>,
        reason: BoundedWebSocketCloseReason,
    },
    /// Immediately cancels an in-flight handshake or drops an open socket
    /// without waiting for a peer close frame (e.g. document unload or worker
    /// termination).
    Abort { socket_id: u64 },
    /// Acknowledges that the thread identified by `worker` (`None` for the
    /// renderer main thread) has processed every browser-originated `Closed`
    /// notification up through `epoch`, allowing the browser to reclaim retired
    /// socket IDs from that thread's retirement barrier.
    AckEpoch {
        worker: Option<WorkerToken>,
        epoch: u64,
    },
    /// Sent by a worker thread as its final WebSocket message after draining
    /// `Abort`s on exit so the browser can reclaim all retired socket IDs
    /// belonging to that worker.
    WorkerDone { worker: WorkerToken },
}

/// Browser-to-renderer WebSocket lifecycle notification. Inbound message
/// payloads stream out-of-band over the [`ipc::data_pipe::Consumer`] attached
/// to [`WebSocketClientEvent::Opened`].
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebSocketClientEvent {
    /// The opening handshake succeeded (`101 Switching Protocols`). Inbound
    /// slices arrive through `data_pipe` using 4-byte in-band record headers.
    /// @boundary size=bounded(128KiB+pipe); auth=browser->renderer
    Opened {
        socket_id: u64,
        protocol: BoundedWebSocketProtocol,
        extensions: BoundedWebSocketProtocol,
        data_pipe: ipc::data_pipe::Consumer,
    },
    /// Acknowledges that `bytes` of outbound payload were written to the
    /// underlying socket so the renderer may replenish its send window and
    /// decrement `WebSocket.bufferedAmount` on a queued task.
    SendAck { socket_id: u64, bytes: u32 },
    /// The peer sent a valid Close frame and the connection has entered the
    /// closing state.
    /// @boundary size=bounded(123B); auth=browser->renderer
    Closing {
        socket_id: u64,
        code: u16,
        reason: BoundedWebSocketCloseReason,
    },
    /// Terminal notification for `socket_id`. When `failed` is `true`, the
    /// renderer transitions `readyState` to `CLOSED`, dispatches `error`, and
    /// then dispatches `close`. `retire_epoch` is the per-thread monotonic
    /// retirement barrier epoch (`0` when no retirement barrier applies).
    /// @boundary size=bounded(123B); auth=browser->renderer
    Closed {
        socket_id: u64,
        failed: bool,
        was_clean: bool,
        code: u16,
        reason: BoundedWebSocketCloseReason,
        retire_epoch: u64,
    },
}

/// Whether `protocol` is a non-empty HTTP token (RFC 9110 §5.6.2 `tchar`), as
/// required for elements of `Sec-WebSocket-Protocol` by the WHATWG WebSockets
/// Standard.
#[must_use]
pub fn is_valid_subprotocol(protocol: &str) -> bool {
    !protocol.is_empty() && protocol.bytes().all(is_http_token_byte)
}

const fn is_http_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Whether `protocols` contains only valid, distinct RFC 9110 subprotocol
/// tokens whose combined header form fits within
/// [`MAX_WEBSOCKET_PROTOCOLS_BYTES`].
#[must_use]
pub fn is_valid_subprotocol_list(protocols: &[String]) -> bool {
    let mut seen = HashSet::with_capacity(protocols.len());
    let mut total_bytes: usize = 0;
    for (index, protocol) in protocols.iter().enumerate() {
        if !is_valid_subprotocol(protocol) || !seen.insert(protocol.as_str()) {
            return false;
        }
        let separator = if index == 0 { 0 } else { 2 };
        let Some(next) = total_bytes
            .checked_add(separator)
            .and_then(|n| n.checked_add(protocol.len()))
        else {
            return false;
        };
        if next > MAX_WEBSOCKET_PROTOCOLS_BYTES {
            return false;
        }
        total_bytes = next;
    }
    true
}

/// Whether `(code, reason)` is legal for a script-initiated `WebSocket.close()`
/// sent across IPC: `code` is either absent (requiring an empty `reason`),
/// `1000`, or in `3000..=4999`, and `reason` is at most
/// [`MAX_WEBSOCKET_CLOSE_REASON_BYTES`] UTF-8 bytes.
#[must_use]
pub fn is_valid_client_close(code: Option<u16>, reason: &str) -> bool {
    let code_ok = match code {
        None => reason.is_empty(),
        Some(value) => value == 1000 || (3000..=4999).contains(&value),
    };
    code_ok && reason.len() <= MAX_WEBSOCKET_CLOSE_REASON_BYTES
}

/// Whether `code` may legally appear inside an incoming RFC 6455 Close frame.
#[must_use]
pub const fn is_valid_wire_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 1016..=4999)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subprotocol_and_close_validators_enforce_rfc_rules() {
        assert!(is_valid_subprotocol("chat"));
        assert!(is_valid_subprotocol("v1.json+ws"));
        assert!(!is_valid_subprotocol(""));
        assert!(!is_valid_subprotocol("bad space"));
        assert!(!is_valid_subprotocol("bad,comma"));
        assert!(!is_valid_subprotocol("bad\r\n"));
        assert!(!is_valid_subprotocol("non-ascii-\u{00e9}"));

        assert!(is_valid_subprotocol_list(&[]));
        assert!(is_valid_subprotocol_list(&[
            "chat".to_owned(),
            "superchat".to_owned()
        ]));
        assert!(!is_valid_subprotocol_list(&[
            "chat".to_owned(),
            "chat".to_owned()
        ]));
        assert!(is_valid_subprotocol_list(&[
            "chat".to_owned(),
            "CHAT".to_owned()
        ]));

        assert!(is_valid_client_close(None, ""));
        assert!(!is_valid_client_close(None, "reason-without-code"));
        assert!(is_valid_client_close(Some(1000), &"a".repeat(123)));
        assert!(!is_valid_client_close(Some(1000), &"a".repeat(124)));
        assert!(is_valid_client_close(Some(3000), ""));
        assert!(is_valid_client_close(Some(4999), ""));
        for invalid in [0, 999, 1001, 1005, 1006, 2999, 5000, u16::MAX] {
            assert!(!is_valid_client_close(Some(invalid), ""));
        }

        assert!(is_valid_wire_close_code(1000));
        assert!(is_valid_wire_close_code(1001));
        assert!(is_valid_wire_close_code(1011));
        assert!(is_valid_wire_close_code(3000));
        assert!(is_valid_wire_close_code(4999));
        for forbidden in [0, 999, 1004, 1005, 1006, 1015, 5000] {
            assert!(!is_valid_wire_close_code(forbidden));
        }
    }

    #[test]
    fn pipe_record_header_round_trips_and_rejects_oversized_slices() {
        for kind in [WebSocketMessageKind::Text, WebSocketMessageKind::Binary] {
            for fin in [false, true] {
                for len in [0, 1, 64, 4096, MAX_WEBSOCKET_PIPE_SLICE_BYTES] {
                    let encoded = encode_pipe_record_header(kind, fin, len).unwrap();
                    assert_eq!(decode_pipe_record_header(encoded), Some((kind, fin, len)));
                }
                assert_eq!(
                    encode_pipe_record_header(kind, fin, MAX_WEBSOCKET_PIPE_SLICE_BYTES + 1),
                    None
                );
            }
        }
        let oversized = ((MAX_WEBSOCKET_PIPE_SLICE_BYTES as u32) + 1).to_le_bytes();
        assert_eq!(decode_pipe_record_header(oversized), None);
    }

    #[test]
    fn bounded_websocket_types_enforce_wire_limits() {
        let protos = vec!["chat".to_owned(), "superchat".to_owned()];
        let wire = BoundedWebSocketProtocols::try_encode(&protos).unwrap();
        assert_eq!(wire.decode().unwrap(), protos);

        // Max valid list of single-char tokens fits well within 128 KiB wire budget.
        let many: Vec<String> = (0..10_000).map(|i| format!("p{i}")).collect();
        assert!(BoundedWebSocketProtocols::try_encode(&many).is_ok());

        // Over-limit protocols rejected cleanly.
        let huge = vec!["a".repeat(MAX_WEBSOCKET_PROTOCOLS_WIRE_BYTES)];
        assert!(BoundedWebSocketProtocols::try_encode(&huge).is_err());

        // Close reason bounded at 123 bytes.
        assert!(BoundedWebSocketCloseReason::try_new("a".repeat(123)).is_ok());
        assert!(BoundedWebSocketCloseReason::try_new("a".repeat(124)).is_err());

        // Outbound chunk bounded at 256 KiB.
        assert!(BoundedWebSocketChunk::try_new(vec![0_u8; WEBSOCKET_CHUNK_BYTES]).is_ok());
        assert!(BoundedWebSocketChunk::try_new(vec![0_u8; WEBSOCKET_CHUNK_BYTES + 1]).is_err());
    }
}
