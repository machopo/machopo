//! Messages exchanged between Browser, Renderer and Viz.
//!
//! This crate plays the role of Chromium's `.mojom` files: it only defines
//! data. Each module corresponds to one mojom interface family. Everything is
//! `serde`-serialisable so that, once the renderer is its own process, the
//! same messages can go over IPC instead of the in-process
//! `crossbeam-channel` channels without touching the payloads.
//!
//! | Module | Chromium counterpart |
//! | --- | --- |
//! | [`control_channel`] | the pipe a `mojo::core::Channel` is, and its `mojo::Remote`s |
//! | [`audio`] | `media/mojo/mojom/audio_output_stream.mojom` |
//! | [`automation`] | the DevTools protocol (`browser_protocol.pdl`), between the browser and what drives it |
//! | [`blob`] | `third_party/blink/public/mojom/blob/` shared blob handle IDs, part descriptors, and errors |
//! | [`broadcast_channel`] | `third_party/blink/public/mojom/broadcastchannel/` same-storage-key channel registration and message delivery |
//! | [`frame_sink_channel`] | the `CompositorFrameSink` and `CompositorFrameSinkClient` pipes between a renderer and the GPU process |
//! | [`prescan`] | HTML `<meta>` prescan for charset and script engine kind |
//! | [`renderer`] | `content/common/{widget,frame}.mojom`, `blink.mojom.Widget` |
//! | [`request`] | (Firefox's IPDL resolvers) what makes a request that waits for an answer end in one result |
//! | [`viz`] | `services/viz/public/mojom/compositing/*.mojom` |
//! | [`network`] | `services/network/public/mojom` |
//! | [`header_list`] | HTTP header list shared between browser and renderer |
//! | [`indexed_db`] | `blink/public/common/indexeddb/` shared keys, key ranges, key paths, and metadata |
//! | [`input`] | `blink.mojom.WidgetInputHandler`, `blink::WebInputEvent` |
//! | [`message_name`] | a mojo message's name in the trace (its interface and method) |
//! | [`webdriver`] | (chromedriver's injected JS) WebDriver's work in the renderer |
//! | [`websocket`] | `services/network/public/mojom/websocket.mojom` chunked WebSocket messages and flow-control credits |

#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable,
    clippy::let_underscore_must_use
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        clippy::let_underscore_must_use,
        reason = "tests"
    )
)]

extern crate self as protocol;

pub mod audio;
pub mod automation;
mod big_buffer;
pub mod blob;
pub mod bounded;
pub mod broadcast_channel;
pub mod content_security_policy;
pub mod control_channel;
pub mod devtools_network;
pub mod font;
pub mod frame_sink_channel;
pub mod gpu_channel;
pub mod gpu_raster;
pub mod header_list;
pub mod indexed_db;
pub mod input;
pub mod memory_instrumentation;
pub mod message_name;
pub mod network;
pub mod permissions_policy;
pub mod prescan;
mod relay_buffer;
pub mod renderer;
pub mod reporting;
pub mod request;
pub mod retirement;
pub mod sandbox;
pub mod unverified;
pub mod video_decoder;
pub mod viz;
pub mod webdriver;
pub mod webgl;
pub mod websocket;

pub use big_buffer::BigBuffer;
pub use bounded::{
    BLOCKED_URL, BoundedBigBuffer, BoundedDialogText, BoundedFrameName, BoundedHistoryBlobs,
    BoundedHistoryState, BoundedRelayBuffer, BoundedSharedBuffer, BoundedSrcdoc,
    BoundedStorageString, BoundedString, BoundedTitle, BoundedUrl, BoundedVec, BoundedWire,
    FailedSubresourceList, MAX_DIALOG_TEXT_UTF16_UNITS, MAX_FAILED_SUBRESOURCE_URL_BYTES,
    MAX_FAILED_SUBRESOURCES, MAX_FRAME_NAME_BYTES, MAX_HISTORY_STATE_BLOBS,
    MAX_HISTORY_STATE_BYTES, MAX_SESSION_HISTORY_ENTRIES, MAX_SRCDOC_BYTES,
    MAX_STORAGE_ENTRY_UTF8_BYTES, MAX_TITLE_UTF8_BYTES, MAX_TITLE_UTF16_UNITS, MAX_URL_BYTES,
    MaxWireLen, TooLong, WireBudgetError, blocked_url, bounded_dialog_text,
    bounded_failed_subresources, bounded_frame_name, bounded_same_document_url,
    truncate_utf8_bytes, truncate_utf16_units, utf16_len_within,
};
pub use ipc::shared_buffer::{RegionBuffer, SharedBuffer, Writer as SharedBufferWriter};
pub use network::BoundedReferrerUrl;
pub use protocol_macros::MaxWireLen;
pub use relay_buffer::RelayBuffer;
use serde::{Deserialize, Serialize};
pub use unverified::Unverified;

/// What a site stores, and what it is told it may, in bytes
/// (`navigator.storage.estimate()`; Chromium's `QueryStorageUsageAndQuota`'s
/// answer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct StorageEstimate {
    /// What its IndexedDB databases take: all that is counted.
    pub indexed_db: u64,
    pub quota: u64,
}

/// Identifies one tab in the browser (`WebContents`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct TabId(pub u32);

/// Identifies a page (one tab's `blink::Page`) across the browser and its
/// renderers: local roots of the same tab in one renderer share a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct PageToken(pub u64);

/// A single local frame instance's id across IPC (Chromium's
/// `blink::LocalFrameToken`, a `base::UnguessableToken`): 128 random bits,
/// freshly drawn every time a local frame instance is created and never
/// reused across crashes or process swaps. Used for all Browser <-> Renderer
/// message routing (`Routed<M>`) and frame IPC.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct LocalFrameToken(pub [u8; 16]);

/// A single remote frame proxy instance's id inside one renderer process
/// (Chromium's `blink::RemoteFrameToken`, a `base::UnguessableToken`):
/// 128 random bits, freshly drawn per proxy instance and never reused.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct RemoteFrameToken(pub [u8; 16]);

/// One end of a message pipe that crosses renderer processes, as the
/// browser's port router knows it (what Mojo's port name is to its node):
/// 128 random bits its renderer draws as the end first leaves its process.
/// No capability: the router acts on one only for the renderer its table
/// has it with.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct PortId(pub [u8; 16]);

impl std::fmt::Debug for PortId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PortId(")?;
        fmt_hex_token(&self.0, f)?;
        write!(f, ")")
    }
}

/// Identifies a dedicated worker instance across IPC (Chromium's
/// `blink::DedicatedWorkerToken`, a `base::UnguessableToken`): 128 random
/// bits drawn by the renderer that creates it and never reused.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct DedicatedWorkerToken(pub [u8; 16]);

/// Identifies a shared worker instance across IPC (Chromium's
/// `blink::SharedWorkerToken`, a `base::UnguessableToken`): 128 random bits
/// drawn by the browser that creates it and never reused.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct SharedWorkerToken(pub [u8; 16]);

/// Identifies any worker instance across the browser and its renderers
/// (Chromium's `blink::WorkerToken`, a tagged multi-token). Keeping dedicated
/// and shared tokens in separate variants isolates renderer-allocated tokens
/// from browser-allocated ones at the type level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum WorkerToken {
    Dedicated(DedicatedWorkerToken),
    Shared(SharedWorkerToken),
}

impl WorkerToken {
    /// Returns the inner dedicated worker token if this is a dedicated worker.
    pub fn as_dedicated(self) -> Option<DedicatedWorkerToken> {
        match self {
            Self::Dedicated(token) => Some(token),
            Self::Shared(_) => None,
        }
    }

    /// Returns the inner shared worker token if this is a shared worker.
    pub fn as_shared(self) -> Option<SharedWorkerToken> {
        match self {
            Self::Shared(token) => Some(token),
            Self::Dedicated(_) => None,
        }
    }
}

impl From<DedicatedWorkerToken> for WorkerToken {
    fn from(token: DedicatedWorkerToken) -> Self {
        Self::Dedicated(token)
    }
}

impl From<SharedWorkerToken> for WorkerToken {
    fn from(token: SharedWorkerToken) -> Self {
        Self::Shared(token)
    }
}

/// Identifies either a local frame or a remote frame proxy within a renderer
/// process (Chromium's `blink::FrameToken`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum FrameToken {
    Local(LocalFrameToken),
    Remote(RemoteFrameToken),
}

impl FrameToken {
    /// Returns the inner local token if this is a local frame.
    pub fn as_local(self) -> Option<LocalFrameToken> {
        match self {
            Self::Local(token) => Some(token),
            Self::Remote(_) => None,
        }
    }

    /// Returns the inner remote token if this is a remote frame proxy.
    pub fn as_remote(self) -> Option<RemoteFrameToken> {
        match self {
            Self::Remote(token) => Some(token),
            Self::Local(_) => None,
        }
    }
}

impl From<LocalFrameToken> for FrameToken {
    fn from(token: LocalFrameToken) -> Self {
        Self::Local(token)
    }
}

impl From<RemoteFrameToken> for FrameToken {
    fn from(token: RemoteFrameToken) -> Self {
        Self::Remote(token)
    }
}

/// A frame tree node's stable id for DevTools and WebDriver (Chromium's
/// `devtools_frame_token`, a `base::UnguessableToken`): 128 random bits,
/// kept across crashes and cross-site process swaps. Written as 32
/// upper-case hex digits (`Display`), as Chrome's `frameId` and `targetId`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct DevToolsFrameToken(pub [u8; 16]);

fn parse_hex_token(text: &str) -> Option<[u8; 16]> {
    let digits = text.as_bytes();
    if digits.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        let pair = std::str::from_utf8(pair).ok()?;
        // `from_str_radix` takes a sign, which isn't a digit.
        if !pair.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

fn fmt_hex_token(bytes: &[u8; 16], f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    bytes.iter().try_for_each(|byte| write!(f, "{byte:02X}"))
}

impl LocalFrameToken {
    /// The token `text` writes (`Display`'s 32 hex digits, of either
    /// case), if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        parse_hex_token(text).map(Self)
    }
}

impl std::fmt::Display for LocalFrameToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_hex_token(&self.0, f)
    }
}

impl std::fmt::Debug for LocalFrameToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LocalFrameToken({self})")
    }
}

impl RemoteFrameToken {
    /// The token `text` writes (`Display`'s 32 hex digits, of either
    /// case), if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        parse_hex_token(text).map(Self)
    }
}

impl std::fmt::Display for RemoteFrameToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_hex_token(&self.0, f)
    }
}

impl std::fmt::Debug for RemoteFrameToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RemoteFrameToken({self})")
    }
}

impl DevToolsFrameToken {
    /// The token `text` writes (`Display`'s 32 hex digits, of either
    /// case), if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        parse_hex_token(text).map(Self)
    }
}

impl std::fmt::Display for DevToolsFrameToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_hex_token(&self.0, f)
    }
}

impl std::fmt::Debug for DevToolsFrameToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DevToolsFrameToken({self})")
    }
}

impl DedicatedWorkerToken {
    /// The token `text` writes (`Display`'s 32 hex digits, of either
    /// case), if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        parse_hex_token(text).map(Self)
    }
}

impl std::fmt::Display for DedicatedWorkerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_hex_token(&self.0, f)
    }
}

impl std::fmt::Debug for DedicatedWorkerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DedicatedWorkerToken({self})")
    }
}

impl SharedWorkerToken {
    /// The token `text` writes (`Display`'s 32 hex digits, of either
    /// case), if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        parse_hex_token(text).map(Self)
    }
}

impl std::fmt::Display for SharedWorkerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_hex_token(&self.0, f)
    }
}

impl std::fmt::Debug for SharedWorkerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SharedWorkerToken({self})")
    }
}

impl std::fmt::Display for WorkerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dedicated(token) => write!(f, "{token}"),
            Self::Shared(token) => write!(f, "{token}"),
        }
    }
}
