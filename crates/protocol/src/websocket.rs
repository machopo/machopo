//! WebSocket IPC messages exchanged over the per-renderer control channel
//! (Chromium's `services/network/public/mojom/websocket.mojom`).
//!
//! All network sockets remain inside `net` / the browser process. Large
//! message payloads are sliced into chunks of at most
//! [`WEBSOCKET_CHUNK_BYTES`] bytes and governed by symmetric credit-based flow
//! windows of [`WEBSOCKET_FLOW_WINDOW_BYTES`] bytes in each direction so a
//! busy socket cannot starve other control messages or grow buffers without
//! bound.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{BigBuffer, MaxWireLen, WorkerToken};

/// Maximum live WebSocket connections permitted concurrently for a single
/// renderer process (matches Chromium's `kMaxWebSocketsPerRenderProcess`).
pub const MAX_WEBSOCKETS_PER_RENDERER: usize = 255;

/// Maximum payload byte length carried by a single [`WebSocketHostRequest::SendChunk`]
/// or [`WebSocketClientEvent::MessageChunk`] IPC message.
pub const WEBSOCKET_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum reassembled payload byte length of a single WebSocket message in
/// either direction (matches `blob::MAX_INLINE_BLOB_UPLOAD_BYTES`).
pub const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Per-connection in-flight byte budget enforced independently for outbound
/// (`SendChunk` / `SendAck`) and inbound (`MessageChunk` / `AddReceiveQuota`)
/// traffic.
pub const WEBSOCKET_FLOW_WINDOW_BYTES: u32 = 2 * 1024 * 1024;

/// Maximum UTF-8 byte length of a RFC 6455 close frame reason payload (125
/// control-frame bytes minus the 2-byte status code).
pub const MAX_WEBSOCKET_CLOSE_REASON_BYTES: usize = 123;

/// Defensive upper bound on the serialized byte length of the comma-separated
/// `Sec-WebSocket-Protocol` request header accepted across IPC.
pub const MAX_WEBSOCKET_PROTOCOLS_BYTES: usize = 64 * 1024;

/// RFC 6455 data message opcode exposed across IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum WebSocketMessageKind {
    Text,
    Binary,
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
    /// @boundary size=legacy-unbounded; reply=WebSocketClientEvent::Closed; retain=ws-conn; auth=loader-origin
    Open {
        socket_id: u64,
        loader: u64,
        worker: Option<WorkerToken>,
        url: crate::BoundedUrl,
        #[wire_len(legacy_unbounded)]
        protocols: Vec<String>,
    },
    /// Appends a payload chunk (`data.len() <= WEBSOCKET_CHUNK_BYTES`) to the
    /// current outbound message. Every chunk consumes `data.len()` bytes from
    /// the outbound flow window until released by [`WebSocketClientEvent::SendAck`].
    /// @boundary size=legacy-unbounded; retain=ws-conn; auth=renderer-scope
    SendChunk {
        socket_id: u64,
        kind: WebSocketMessageKind,
        fin: bool,
        #[wire_len(legacy_unbounded)]
        data: BigBuffer,
    },
    /// Initiates the RFC 6455 closing handshake after previously queued
    /// outbound messages finish transmitting.
    /// @boundary size=legacy-unbounded; retain=ws-conn; auth=renderer-scope
    Close {
        socket_id: u64,
        code: Option<u16>,
        #[wire_len(legacy_unbounded)]
        reason: String,
    },
    /// Returns `bytes` of consumed inbound flow-control budget to the browser.
    AddReceiveQuota { socket_id: u64, bytes: u32 },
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

/// Browser-to-renderer WebSocket lifecycle notification or inbound payload
/// chunk.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebSocketClientEvent {
    /// The opening handshake succeeded (`101 Switching Protocols`).
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    Opened {
        socket_id: u64,
        #[wire_len(legacy_unbounded)]
        protocol: String,
        #[wire_len(legacy_unbounded)]
        extensions: String,
    },
    /// Delivers a slice (`data.len() <= WEBSOCKET_CHUNK_BYTES`) of an inbound
    /// data message; `fin` marks the final slice of the message.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    MessageChunk {
        socket_id: u64,
        kind: WebSocketMessageKind,
        fin: bool,
        #[wire_len(legacy_unbounded)]
        data: BigBuffer,
    },
    /// Acknowledges that `bytes` of outbound payload were written to the
    /// underlying socket so the renderer may replenish its send window and
    /// decrement `WebSocket.bufferedAmount` on a queued task.
    SendAck { socket_id: u64, bytes: u32 },
    /// The peer sent a valid Close frame and the connection has entered the
    /// closing state.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    Closing {
        socket_id: u64,
        code: u16,
        #[wire_len(legacy_unbounded)]
        reason: String,
    },
    /// Terminal notification for `socket_id`. When `failed` is `true`, the
    /// renderer transitions `readyState` to `CLOSED`, dispatches `error`, and
    /// then dispatches `close`. `retire_epoch` is the per-thread monotonic
    /// retirement barrier epoch (`0` when no retirement barrier applies).
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    Closed {
        socket_id: u64,
        failed: bool,
        was_clean: bool,
        code: u16,
        #[wire_len(legacy_unbounded)]
        reason: String,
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
}
