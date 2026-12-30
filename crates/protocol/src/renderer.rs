//! Browser <-> Renderer messages.

use crate::BigBuffer;
use crate::MaxWireLen;
use gfx::{Color, PointF, RectF, Size, SizeF};
use serde::{Deserialize, Serialize};

use crate::input::{ClipboardToken, InputEvent};
use crate::network::{
    CompletionStatus, LoadResult, LoadTiming, RedirectInfo, ResourceRequest, ResponseHead,
};

/// Text input and IME state reported by a local root (`ui::TextInputState` /
/// `WidgetHost::TextInputStateChanged`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct TextInputState {
    /// `true` when focus is inside a mutable text control (`<input>` text types
    /// including `password`, `email`, `number`, or `<textarea>`).
    pub editable: bool,
    /// `true` when OS IME input should be allowed (`false` for
    /// `<input type="password">` and non-editable elements).
    pub ime_enabled: bool,
    /// Caret bounding rect in the reporting local root's viewport CSS px.
    pub caret_rect: Option<RectF>,
}

impl TextInputState {
    /// Returns a copy with `ime_enabled` forced off when `!editable` and any
    /// non-finite or negative `caret_rect` extents sanitized away.
    pub fn sanitized(self) -> Self {
        let ime_enabled = self.editable && self.ime_enabled;
        let caret_rect = if self.editable {
            self.caret_rect.and_then(|rect| {
                let finite = rect.x.is_finite()
                    && rect.y.is_finite()
                    && rect.width.is_finite()
                    && rect.height.is_finite();
                (finite && rect.width >= 0.0 && rect.height >= 0.0).then_some(rect)
            })
        } else {
            None
        };
        Self {
            editable: self.editable,
            ime_enabled,
            caret_rect,
        }
    }
}

/// Inline threshold for plain-text clipboard payloads (64 KiB): payloads up to
/// this byte length ride inline in a [`crate::BoundedString`].
pub const MAX_CLIPBOARD_INLINE_BYTES: usize = 64 * 1024;

/// Hard upper bound for plain-text clipboard payloads crossing IPC (16 MiB):
/// payloads above [`MAX_CLIPBOARD_INLINE_BYTES`] ride in a
/// [`crate::BoundedBigBuffer`] (transferred via zero-copy `ipc::shared_buffer`
/// when shared-memory regions are available).
pub const MAX_CLIPBOARD_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// Bounded plain-text clipboard payload shared across Browser <-> Renderer IPC
/// (`RendererMsg::DeliverClipboardPaste` and `RendererHostMsg::WriteClipboard`,
/// and `navigator.clipboard`'s `RendererMsg::ClipboardText` and
/// `RendererHostMsg::WriteClipboardText`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ClipboardPayload {
    /// UTF-8 text of at most [`MAX_CLIPBOARD_INLINE_BYTES`] bytes carried
    /// inline on the control channel.
    Inline(crate::BoundedString<MAX_CLIPBOARD_INLINE_BYTES>),
    /// UTF-8 bytes of at most [`MAX_CLIPBOARD_TOTAL_BYTES`] bytes carried in a
    /// `BigBuffer` (shared memory above the codec's region threshold).
    Large(crate::BoundedBigBuffer<MAX_CLIPBOARD_TOTAL_BYTES>),
}

impl ClipboardPayload {
    /// Packs `text` into a bounded [`ClipboardPayload`], truncating cleanly at
    /// a UTF-8 character boundary if `text` exceeds [`MAX_CLIPBOARD_TOTAL_BYTES`].
    pub fn from_utf8_capped(text: &str) -> Self {
        if let Ok(inline) = crate::BoundedString::<MAX_CLIPBOARD_INLINE_BYTES>::try_new(text) {
            return Self::Inline(inline);
        }
        let mut end = text.len().min(MAX_CLIPBOARD_TOTAL_BYTES);
        while end > 0 && !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let capped = text.get(..end).unwrap_or("");
        if let Ok(large) = crate::BoundedBigBuffer::<MAX_CLIPBOARD_TOTAL_BYTES>::try_copy_from_slice(
            capped.as_bytes(),
        ) {
            return Self::Large(large);
        }
        Self::Inline(crate::BoundedString::new())
    }

    /// All of `text`, or none if it is longer than
    /// [`MAX_CLIPBOARD_TOTAL_BYTES`]: for script, which can be told.
    pub fn try_from_utf8(text: &str) -> Option<Self> {
        (text.len() <= MAX_CLIPBOARD_TOTAL_BYTES).then(|| Self::from_utf8_capped(text))
    }

    /// Extracts the UTF-8 string, returning `Err` if a [`Self::Large`] payload
    /// from an untrusted peer contains invalid UTF-8.
    pub fn into_utf8(self) -> Result<String, std::string::FromUtf8Error> {
        match self {
            Self::Inline(text) => Ok(text.into_inner()),
            Self::Large(bytes) => String::from_utf8(bytes.as_bytes().to_vec()),
        }
    }

    /// Length in bytes of the carried UTF-8 payload.
    pub fn len(&self) -> usize {
        match self {
            Self::Inline(text) => text.len(),
            Self::Large(bytes) => bytes.len(),
        }
    }

    /// Whether the carried payload is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What became of a `RendererHostMsg::ReadClipboardText`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ClipboardReadResult {
    /// The clipboard's text, empty if it has none; cut off at
    /// [`MAX_CLIPBOARD_TOTAL_BYTES`], as a paste's is.
    Text(ClipboardPayload),
    /// The browser refused, or the user didn't give it.
    Denied,
    /// The operating system doesn't let the browser have it.
    DeniedBySystem,
}

/// The longest `Server-Timing` a document's renderer is given.
pub const MAX_SERVER_TIMING_BYTES: usize = 64 * 1024;

/// What a navigation's load took, as far as its head (Chromium's
/// `URLResponseHead`, the part DevTools' `Network.responseReceived` tells):
/// the bytes its head took on the wire, and its status, which the page's
/// log tells of when it is 400 or more. With what Navigation Timing reads
/// of it (Chromium's `NavigationTiming` in `CommitNavigationParams`). The
/// bytes its body took and when it ended come once it has
/// ([`CompletionStatus`], `URLLoaderCompletionStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct NavigationLoad {
    pub status: u16,
    #[wire_len(legacy_unbounded)]
    pub status_text: String,
    pub encoded_headers_length: u64,
    /// Whether the HTTP cache answered, and how.
    pub cache_state: crate::network::CacheState,
    /// When the parts of the last request happened (after the redirects).
    pub timing: Option<LoadTiming>,
    /// Filtered Navigation Timing summary of redirects followed before commit.
    pub redirects: RedirectSummary,
    /// How it came (`ResourceResponse::protocol`): `http/1.1`, `h2`...
    #[wire_len(legacy_unbounded)]
    pub protocol: String,
    /// The response's `Content-Encoding`, as sent, if any.
    #[wire_len(legacy_unbounded)]
    pub content_encoding: Option<String>,
    /// The response's `Server-Timing`, as sent, if any that long.
    pub server_timing: Option<crate::BoundedString<MAX_SERVER_TIMING_BYTES>>,
    /// How it ended, if it had by the time it committed; else
    /// [`RendererMsg::NavigationLoadCompleted`] tells later.
    #[wire_len(legacy_unbounded)]
    pub end: Option<CompletionStatus>,
}

/// The longest MIME type or `Content-Encoding` that a document is told of
/// ([`FrameLoadResponse`]): the longest type there is (RFC 6838) fits.
pub const MAX_FRAME_LOAD_TOKEN_BYTES: usize = 256;

/// How the document that an `<iframe>` asked its frame to load came, as the
/// document the `<iframe>` is in may know it (Blink's
/// `mojom::ResourceTimingInfo`): the browser tells of it only if each server
/// on its way lets that document's origin know (Fetch's "TAO check").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct FrameLoadTiming {
    /// When the parts of the last request happened, its `response_end` that of
    /// the whole body.
    pub timing: LoadTiming,
    /// When the last redirect on the way had come, if there was one.
    pub redirect_end: Option<ipc::TimeTicks>,
    /// Whether the last request went over TLS.
    pub is_secure: bool,
    /// [`NavigationLoad::protocol`].
    pub protocol: crate::BoundedString<MAX_FRAME_LOAD_TOKEN_BYTES>,
    /// Whether the HTTP cache answered, and how.
    pub cache_state: crate::network::CacheState,
    /// [`NavigationLoad::server_timing`].
    pub server_timing: Option<crate::BoundedString<MAX_SERVER_TIMING_BYTES>>,
    /// [`CompletionStatus::encoded_body_length`].
    pub encoded_body_length: u64,
    /// [`CompletionStatus::decoded_body_length`].
    pub decoded_body_length: u64,
    /// What the answer was: none if another origin's server had a part in it,
    /// whatever that server lets know.
    pub response: Option<FrameLoadResponse>,
}

/// What the document that an `<iframe>` asked for is ([`FrameLoadTiming`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct FrameLoadResponse {
    pub status: u16,
    /// The essence of its MIME type.
    pub mime_type: crate::BoundedString<MAX_FRAME_LOAD_TOKEN_BYTES>,
    /// Its `Content-Encoding`, as sent; empty for one that has none.
    pub content_encoding: crate::BoundedString<MAX_FRAME_LOAD_TOKEN_BYTES>,
}

/// Navigation Timing redirect summary computed by the browser for the
/// committing document's origin (`PerformanceNavigationTiming.redirectCount`,
/// `redirectStart`, `redirectEnd`, and Fetch's `has_cross_origin_redirects`).
/// Cross-origin redirect URLs, intermediate timings, and `Timing-Allow-Origin`
/// headers are filtered out before crossing into the renderer process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct RedirectSummary {
    /// Whether any redirect hop had an origin different from the committing
    /// document's origin (hides the previous document's `unload` timing even
    /// when `Timing-Allow-Origin` opts in).
    pub has_cross_origin_redirects: bool,
    /// Exposed redirect count (`0` when there were no redirects or when a
    /// cross-origin redirect chain did not opt in via `Timing-Allow-Origin`).
    pub count: u32,
    /// `request_start` of the first redirect hop when redirects are exposed.
    pub start: Option<ipc::TimeTicks>,
    /// `response_end` of the last redirect hop when redirects are exposed.
    pub end: Option<ipc::TimeTicks>,
}

/// Default display color depth reported when the platform does not expose one,
/// or reports an invalid zero depth (CSSOM View `Screen.colorDepth`).
pub const DEFAULT_SCREEN_COLOR_DEPTH: u8 = 24;

/// Compact monitor display metrics carried alongside window screen bounds
/// (matching the subset of Chromium's `display::ScreenInfo` exposed by
/// `window.screen`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct ScreenInfo {
    /// Display bounds in CSS pixels (DIPs).
    pub rect: RectF,
    /// Display color depth in bits excluding alpha.
    pub color_depth: u8,
}

impl ScreenInfo {
    /// Returns a copy with non-finite coordinates cleared to `0.0`, non-finite
    /// or negative extents clamped to `0.0`, and a `0` color depth replaced
    /// with [`DEFAULT_SCREEN_COLOR_DEPTH`].
    pub fn sanitized(self) -> Self {
        let coord = |v: f32| if v.is_finite() { v } else { 0.0 };
        let extent = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        let color_depth = if self.color_depth == 0 {
            DEFAULT_SCREEN_COLOR_DEPTH
        } else {
            self.color_depth
        };
        Self {
            rect: RectF::new(
                coord(self.rect.x),
                coord(self.rect.y),
                extent(self.rect.width),
                extent(self.rect.height),
            ),
            color_depth,
        }
    }

    /// Whether the display height strictly exceeds its width (`portrait-primary`).
    pub fn is_portrait(self) -> bool {
        self.rect.height > self.rect.width
    }
}

/// Normalizes a platform video mode bit depth to CSSOM View's color depth
/// excluding alpha (mapping `0`, `32`, and out-of-range widths to `24`, matching
/// Chromium's `depth_per_component * 3` for standard 8-bit RGBA displays).
pub fn normalize_screen_color_depth(bits: u16) -> u8 {
    if bits == 0 || bits == 32 {
        return DEFAULT_SCREEN_COLOR_DEPTH;
    }
    u8::try_from(bits).unwrap_or(DEFAULT_SCREEN_COLOR_DEPTH)
}

/// How a navigation came about (Blink's `WebFrameLoadType`): what
/// Navigation Timing tells (`PerformanceNavigationTiming.type`: both reloads
/// are `reload`), and how the load and the document's subresources use the
/// HTTP cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum FrameLoadType {
    /// A new document: a link, a URL typed, `location`.
    Standard,
    /// Back or forward: what is in the cache is used, stale or not.
    BackForward,
    /// The document loaded again: validated with the server.
    Reload,
    /// Loaded again past the HTTP cache (Shift+Reload, DevTools'
    /// `ignoreCache`): its subresources too, until its `load`.
    ReloadBypassingCache,
}
use crate::viz::{BeginFrameArgs, LocalSurfaceId, SurfaceId};
use crate::webdriver::{WebDriverCommand, WebDriverError, WebDriverValue};

/// Widget geometry pushed from the browser (`blink::VisualProperties`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct VisualProperties {
    /// Viewport size in physical pixels.
    pub viewport_size: Size,
    pub device_scale_factor: f32,
    /// Allocated by the embedder (the browser for top-level frames, the parent
    /// renderer for out-of-process subframes) for every geometry or scale
    /// change; the renderer tags the frames it produces for this geometry with
    /// it.
    pub local_surface_id: LocalSurfaceId,
    /// Visible slice of an out-of-process subframe in its own physical pixels
    /// (`None` for a main frame or before the embedder reports an
    /// intersection).
    pub viewport_intersection: Option<RectF>,
    /// Whether an out-of-process subframe is throttled offscreen or hidden by
    /// its embedder (`RenderWidgetHostViewChildFrame` /
    /// `LocalFrameView::UpdateRenderThrottlingStatus`).
    pub throttled: bool,
    /// Whether the embedder's `<iframe>` disables user scrolling (e.g.
    /// `scrolling="no"` / `"noscroll"` / `"off"`), leaving the subframe
    /// viewport non-user-scrollable so wheel deltas bubble to the parent.
    pub scrolling_disabled: bool,
}

impl Default for VisualProperties {
    fn default() -> Self {
        Self {
            viewport_size: Size::new(800, 600),
            device_scale_factor: 1.0,
            local_surface_id: LocalSurfaceId::default(),
            viewport_intersection: None,
            throttled: false,
            scrolling_disabled: false,
        }
    }
}

/// What the session history has of the entry a commit shows, and where it
/// is (Chromium's `CommitNavigationParams`: the entry's `PageState`,
/// `current_history_list_offset` and `current_history_list_length`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct HistoryEntryParams {
    /// The classic history API's state, as the renderer's engine serialized
    /// it; `None` is `null`.
    pub state: Option<crate::BoundedHistoryState>,
    /// Serialized `Blob` / `File` side-table entries indexed by `state`
    /// (`SerializedBlob` still carries legacy-unbounded fields; element count
    /// is capped by `BoundedHistoryBlobs`).
    #[wire_len(legacy_unbounded)]
    pub blobs: crate::BoundedHistoryBlobs,
    /// Its scroll restoration mode is `"manual"`.
    pub manual_scroll_restoration: bool,
    /// Persisted viewport scroll offset (CSS px) to restore when traversing
    /// to or reloading this entry with `"auto"` scroll restoration.
    pub scroll_offset: Option<gfx::PointF>,
    /// The entry's index, and how many entries there are.
    pub index: u32,
    pub length: u32,
    /// A commit's (`CommitNavigation`): how many of the renderer's own new
    /// entries the browser had heard of as it worked `index` and `length`
    /// out, as `SetHistoryOffsetAndLength` says. A traversal within the
    /// document takes its place as it is: the new entries the browser hears
    /// of before it is in come before it, and the browser says where things
    /// are once it is.
    pub entries_heard: u64,
}

/// Decoded payload of [`DevToolsSessionState`]: each renderer agent's JSON
/// settings keyed by domain name plus the script engine inspector's opaque
/// session state bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsSessionStatePayload {
    /// The renderer's own agents' (`Page`, `Network`, `Log`, `DOM`, `CSS`,
    /// `Overlay`), each by its domain, as JSON.
    pub agents: Vec<(String, String)>,
    /// The script engine's inspector's, as the engine wrote it (V8's
    /// session state).
    pub engine: Option<BigBuffer>,
}

impl DevToolsSessionStatePayload {
    /// The bytes it takes, as counted against
    /// [`DevToolsSessionState::MAX_BYTES`].
    pub fn bytes(&self) -> usize {
        self.agents
            .iter()
            .map(|(domain, state)| domain.len().saturating_add(state.len()))
            .fold(0, usize::saturating_add)
            .saturating_add(self.engine.as_ref().map_or(0, |engine| engine.len()))
    }

    /// Whether the entry count and byte total both stay within
    /// [`DevToolsSessionState`]'s limits.
    pub fn is_within_limits(&self) -> bool {
        self.agents.len() <= DevToolsSessionState::MAX_AGENTS
            && self.bytes() <= DevToolsSessionState::MAX_BYTES
    }
}

/// Pre-encoded wire budget for [`DevToolsSessionState`]:
/// [`DevToolsSessionState::MAX_BYTES`] plus framing overhead for agent entries
/// and postcard length prefixes.
pub const MAX_DEVTOOLS_SESSION_STATE_WIRE_BYTES: usize =
    DevToolsSessionState::MAX_BYTES.saturating_add(64 * 1024);

/// What a DevTools session has on in a renderer, as the renderer wrote it
/// (Chromium's `blink::mojom::DevToolsSessionState`, the session's state
/// cookie): the browser checks its size and agent-entry limits without
/// interpreting agent/engine internals, and gives it to the next renderer
/// the session is attached to, which goes on from there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct DevToolsSessionState {
    payload: crate::BoundedWire<DevToolsSessionStatePayload, MAX_DEVTOOLS_SESSION_STATE_WIRE_BYTES>,
}

impl DevToolsSessionState {
    /// The most bytes a renderer may give for one: far more than its
    /// agents' switches and settings and V8's take.
    pub const MAX_BYTES: usize = 1 << 20;

    /// Maximum number of `(domain, state_json)` agent entries permitted in a
    /// single session state snapshot.
    pub const MAX_AGENTS: usize = 64;

    /// Encodes `payload` into a wire-bounded [`DevToolsSessionState`].
    pub fn try_encode(
        payload: &DevToolsSessionStatePayload,
    ) -> Result<Self, crate::WireBudgetError> {
        let payload = crate::BoundedWire::try_encode(payload)?;
        Ok(Self { payload })
    }

    /// Decodes the inner payload without checking logical size/entry limits.
    pub fn decode(&self) -> Result<DevToolsSessionStatePayload, ipc::core::frame::BadMessage> {
        self.payload.decode()
    }

    /// Decodes the inner payload and verifies both [`Self::MAX_AGENTS`] and
    /// [`Self::MAX_BYTES`]. Returns `None` if decoding fails or either limit is
    /// exceeded.
    pub fn decode_validated(&self) -> Option<DevToolsSessionStatePayload> {
        let decoded = self.decode().ok()?;
        decoded.is_within_limits().then_some(decoded)
    }

    /// Length in bytes of the pre-encoded wire payload.
    pub fn wire_len(&self) -> usize {
        self.payload.wire_len()
    }
}

/// Maximum pre-encoded wire byte length for the initial `(key, value)` list in
/// [`OpenedStorageArea`] (20 MiB: accommodates `PER_STORAGE_AREA_QUOTA` +
/// `PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE` with worst-case UTF-8 expansion and
/// postcard framing overhead).
pub const MAX_STORAGE_AREA_WIRE_BYTES: usize = 20 * 1024 * 1024;

/// Pre-encoded initial items of a storage area capped at
/// [`MAX_STORAGE_AREA_WIRE_BYTES`].
pub type BoundedStorageAreaItems =
    crate::BoundedWire<Vec<(String, String)>, MAX_STORAGE_AREA_WIRE_BYTES>;

/// A storage area as the browser opens it for a renderer: its number
/// (each renderer's own, one for each storage key it has opened), and its
/// items, if the renderer didn't have the area already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct OpenedStorageArea {
    pub area: u64,
    pub items: Option<BoundedStorageAreaItems>,
}

/// How many bytes an area's items may take (`kPerStorageAreaQuota`),
/// counted as `storage_quota_for` counts them: what the renderer allows
/// script.
pub const PER_STORAGE_AREA_QUOTA: usize = 10 * 1024 * 1024;

/// How many bytes more the browser allows an area
/// (`kPerStorageAreaOverQuotaAllowance`): renderers that wrote at once, each
/// within the quota as it saw the area.
pub const PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE: usize = 100 * 1024;

/// What an item of `key` and `value` takes of its area's quota: 2 bytes a
/// UTF-16 code unit of each (Blink's `QuotaForString`).
pub fn storage_quota_for(key: &str, value: &str) -> usize {
    key.encode_utf16()
        .count()
        .saturating_add(value.encode_utf16().count())
        .saturating_mul(2)
}

/// A console message's level (`blink::mojom::ConsoleMessageLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ConsoleMessageLevel {
    Verbose,
    Info,
    Warning,
    Error,
}

impl ConsoleMessageLevel {
    /// DevTools' `Log.LogEntry`'s `level`.
    pub fn devtools_name(self) -> &'static str {
        match self {
            Self::Verbose => "verbose",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// A console message's source (`blink::mojom::ConsoleMessageSource`), carried
/// on [`RendererMsg::AddMessageToConsole`] so browser-emitted Mixed Content
/// diagnostics appear under `"security"` while existing browser notices keep
/// `"other"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ConsoleMessageSource {
    Other,
    Security,
}

impl ConsoleMessageSource {
    /// DevTools' `Log.LogEntry`'s `source`.
    pub fn devtools_name(self) -> &'static str {
        match self {
            Self::Other => "other",
            Self::Security => "security",
        }
    }
}

/// Which storage an area is of: `localStorage`'s (the profile's) or
/// `sessionStorage`'s (the tab's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum StorageKind {
    Local,
    Session,
}

/// A change a renderer made to a storage area (`StorageArea::Put`,
/// `Delete`, `DeleteAll`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum StorageChange {
    Set {
        key: crate::BoundedStorageString,
        value: crate::BoundedStorageString,
    },
    Remove {
        key: crate::BoundedStorageString,
    },
    Clear,
}

/// The URL an error page's document has (Chromium's
/// `kUnreachableWebDataURL`): a scheme no one loads, so its origin is
/// opaque, and no other document is of it. The browser's address bar and
/// session history keep the URL that failed.
pub const ERROR_PAGE_URL: &str = "chrome-error://chromewebdata/";

/// Frame state replicated by the browser to every process that holds a
/// remote proxy for the frame (subset of Chromium's
/// `blink::mojom::FrameReplicationState`): only what the documents of other
/// sites are to know of it, never its origin or sandbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct FrameReplicationState {
    /// Its browsing context's name, for synchronous `frames[name]` and
    /// named-target lookups within the same browsing instance.
    pub name: crate::BoundedFrameName,
    /// The user has acted in it (Chromium's `has_active_user_gesture` and
    /// `has_received_user_gesture_before_nav`): media in the frames it
    /// allows `autoplay` may play for it.
    pub user_activated: bool,
}

/// The proxy a main frame leaves in a renderer process as its document
/// goes to another (`RendererMsg::DestroyLocalRoot`'s `swap`): of the
/// local root's page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct RemoteMainFrame {
    pub token: crate::RemoteFrameToken,
    pub devtools_frame_token: crate::DevToolsFrameToken,
    pub replication: FrameReplicationState,
    pub opener: Option<crate::FrameToken>,
    pub permitted_sandboxed_navigator: Option<crate::FrameToken>,
}

/// Maximum combined length (1 GiB) of the contents of a single
/// cross-process message ([`TransferableMessage`], or a
/// `BroadcastChannel`'s [`CloneableMessage`]): its serialization, the
/// `ArrayBuffer`s and `ImageBitmap`s it carries. Chromium has none: one
/// message can have its receiver's renderer killed. This is a fixed number
/// (as the renderer's collected body's), past V8's longest string, so a
/// page under it sees what Chromium's does; a sender over it has its
/// receiver fire `messageerror`, and a renderer that sends one anyway
/// isn't ours.
pub const MAX_MESSAGE_CONTENT_BYTES: u64 = 1 << 30;

/// The most bytes (64 MiB) of one cross-process message
/// ([`TransferableMessage`], [`CloneableMessage`]) that are in the
/// message itself, together: what its sender writes in it
/// ([`CloneableMessage::inline_len`]) and, at the browser, what it holds
/// of it as it arrives ([`CloneableMessage::held_len`]). Its buffers as
/// long as a region cross in one or are pulled, named by a few bytes,
/// whatever their length; what is left can't make the message too long
/// for the channel (an ipc message's 128 MiB), which would refuse it. Chromium has none (a mojo message is as long as it is). A sender
/// over it has its receiver fire `messageerror`, and a renderer that
/// sends one anyway isn't ours.
pub const MAX_MESSAGE_INLINE_BYTES: usize = 64 << 20;

/// The most objects (65,536) one cross-process message
/// ([`TransferableMessage`], [`CloneableMessage`]) carries, together:
/// `ArrayBuffer`s, `ImageBitmap`s, `OffscreenCanvas`es and ports (its
/// blobs have their own, [`crate::blob::MAX_BLOB_ITEMS`]).
/// A few bytes in the message name each, whatever its length: this is
/// what bounds them. Far past what a page transfers (Chromium's legacy
/// mojo channel counted a message's handles in 16 bits). A sender over it
/// has its receiver fire `messageerror` (the ports, too many to send,
/// closed), and a renderer that sends one anyway isn't ours.
pub const MAX_MESSAGE_OBJECTS: usize = 1 << 16;

/// Maximum combined `max_byte_length` (1 GiB) across all resizable
/// `ArrayBuffer`s in a single cross-process [`TransferableMessage`], as
/// much as its contents may be ([`MAX_MESSAGE_CONTENT_BYTES`]).
///
/// Guards receivers against virtual-address exhaustion because V8's public
/// `ArrayBuffer::NewResizableBackingStore` has no fallible return path.
pub const MAX_RESIZABLE_ARRAY_BUFFER_BYTES: u64 = MAX_MESSAGE_CONTENT_BYTES;

/// Maximum combined RGBA8 pixel byte count (64 MiB) across all serialized or
/// transferred `ImageBitmap`s in a single cross-process [`TransferableMessage`],
/// aligned with the per-port queue limit.
pub const MAX_TRANSFERRED_IMAGE_BITMAP_BYTES: u64 = 64 << 20;

/// Maximum `width` or `height` (65535 px) accepted for a cross-process
/// `ImageBitmap`, matching `canvas::is_valid_bitmap_size`.
pub const MAX_TRANSFERRED_IMAGE_BITMAP_SIDE: u32 = 65535;

/// Maximum `width` or `height` (`2^53 - 1`, IEEE-754 exact integer range)
/// accepted for a cross-process `OffscreenCanvas`.
pub const MAX_OFFSCREEN_CANVAS_DIMENSION: u64 = (1u64 << 53) - 1;

/// One serialized or transferred `ImageBitmap` on the wire (always
/// origin-clean: tainted bitmaps fail serialization with `DataCloneError`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferredImageBitmap {
    pub width: u32,
    pub height: u32,
    pub premultiplied: bool,
    pub data: crate::RelayBuffer,
}

/// One alone with all a message's bytes in the message in its pixels:
/// [`TransferableMessage::check`]'s limits are the message's.
impl MaxWireLen for TransferredImageBitmap {
    const MAX_WIRE_LEN: usize = crate::bounded::checked_add(
        IMAGE_BITMAP_MAX_WIRE_LEN_BUT_BYTES,
        MAX_MESSAGE_INLINE_BYTES,
    );
}

/// One transferred unattached (no placeholder) `OffscreenCanvas` on the wire.
/// Because transferable canvases have `context mode == none`, only their
/// dimensions cross the process boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct TransferredOffscreenCanvas {
    pub width: u64,
    pub height: u64,
}

/// One transferred `ArrayBuffer` on the wire (Blink's
/// `SerializedArrayBufferContents`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferredArrayBuffer {
    pub data: crate::RelayBuffer,
    /// `Some(max)` for a user-resizable `ArrayBuffer` (`max >= data.len()`),
    /// `None` for a fixed-length `ArrayBuffer`.
    pub max_byte_length: Option<u64>,
}

/// One alone with all a message's bytes in the message in it:
/// [`TransferableMessage::check`]'s limits are the message's.
impl MaxWireLen for TransferredArrayBuffer {
    const MAX_WIRE_LEN: usize = crate::bounded::checked_add(
        ARRAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES,
        MAX_MESSAGE_INLINE_BYTES,
    );
}

/// The longest a buffer of a message's is on the wire but its bytes in
/// the message: the bytes to come that name it (the browser's id, a
/// `u64`, and its length, within [`MAX_MESSAGE_CONTENT_BYTES`]), longer
/// than its region's or its getter's number (a `u32`) and length, and
/// than the length that comes before its bytes when they are in the
/// message (they are counted in [`MAX_MESSAGE_INLINE_BYTES`]).
const RELAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES: usize = {
    use crate::bounded::{checked_add, const_max, varint_max_len};
    #[expect(
        clippy::cast_possible_truncation,
        reason = "1 GiB fits a usize on every target the workspace builds for (64-bit)"
    )]
    let content = varint_max_len(MAX_MESSAGE_CONTENT_BYTES as usize);
    let named = checked_add(1, checked_add(u64::MAX_WIRE_LEN, content));
    const_max(
        named,
        checked_add(1, varint_max_len(MAX_MESSAGE_INLINE_BYTES)),
    )
};

/// A transferred `ArrayBuffer` on the wire but its bytes in the message.
const ARRAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES: usize = crate::bounded::checked_add(
    RELAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES,
    <Option<u64>>::MAX_WIRE_LEN,
);

/// An `ImageBitmap` on the wire but its pixels in the message.
const IMAGE_BITMAP_MAX_WIRE_LEN_BUT_BYTES: usize = {
    use crate::bounded::checked_add;
    let size = checked_add(
        u32::MAX_WIRE_LEN,
        checked_add(u32::MAX_WIRE_LEN, bool::MAX_WIRE_LEN),
    );
    checked_add(size, RELAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES)
};

/// A blob on the wire but its type, its name and its bytes in the
/// message (the lengths before them as long as the message's bytes can
/// make them): its bytes in the message, or the browser's blob it is.
const BLOB_MAX_WIRE_LEN_BUT_BYTES: usize = {
    use crate::bounded::{checked_add, const_max, varint_max_len};
    let length = varint_max_len(MAX_MESSAGE_INLINE_BYTES);
    let file = checked_add(1, checked_add(length, i64::MAX_WIRE_LEN));
    let elsewhere = checked_add(
        crate::blob::WireBlobId::MAX_WIRE_LEN,
        checked_add(u64::MAX_WIRE_LEN, u64::MAX_WIRE_LEN),
    );
    let data = checked_add(1, const_max(length, elsewhere));
    checked_add(
        u64::MAX_WIRE_LEN,
        checked_add(length, checked_add(file, data)),
    )
};

/// The longest of the objects a message carries on the wire but their
/// bytes in the message, one as long as another kind's.
const OBJECT_MAX_WIRE_LEN_BUT_BYTES: usize = {
    use crate::bounded::const_max;
    const_max(
        const_max(
            ARRAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES,
            IMAGE_BITMAP_MAX_WIRE_LEN_BUT_BYTES,
        ),
        const_max(
            TransferredOffscreenCanvas::MAX_WIRE_LEN,
            crate::PortId::MAX_WIRE_LEN,
        ),
    )
};

impl TransferredArrayBuffer {
    /// A fixed-length transferred `ArrayBuffer`.
    pub fn fixed(data: crate::RelayBuffer) -> Self {
        Self {
            data,
            max_byte_length: None,
        }
    }
}

/// Maximum byte total the browser's port router queues for one in-transit
/// `MessagePort` end before gracefully closing both ends (`64 MiB`), each
/// message as [`TransferableMessage::queued_len`] counts it. Shared
/// between the browser router and the renderer's `PortBridge::export` so
/// pre-queued bursts stop early instead of flooding the control channel.
/// A message alone is taken past it ([`port_queue_takes`]).
pub const PORT_QUEUE_LIMIT: usize = 64 << 20;

/// Whether a port's queue that holds `queued` takes a message of `size`
/// ([`TransferableMessage::queued_len`]) and stays within `limit`: a
/// message alone always, for what the browser lets through goes however
/// many objects it carries, the limit bounding what piles up behind it.
/// Saturates.
pub fn port_queue_takes(queued: usize, size: usize, limit: usize) -> bool {
    queued == 0 || queued.saturating_add(size) <= limit
}

/// A message as it crosses processes but what it transfers (Blink's
/// `CloneableMessage`): its serialization, its `ImageBitmap`s and blobs,
/// and whether only its own agent cluster may deserialize it (it shares
/// memory: `messageerror` elsewhere). What a `BroadcastChannel` posts,
/// and what a `postMessage`'s message is with what it transfers besides
/// ([`TransferableMessage`]). The browser routes it without looking
/// inside: what it checks is beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneableMessage {
    pub data: crate::RelayBuffer,
    /// Serialized and transferred `ImageBitmap`s (transferred first, then
    /// cloned, matching the indices written after the bitmap host-object
    /// tag). One table, as the serialization numbers them, though only a
    /// `postMessage` transfers (Blink writes the cloned ones in the
    /// serialization, and has the transferred in `TransferableMessage`).
    pub image_bitmaps: Vec<TransferredImageBitmap>,
    /// Serialized `Blob` / `File` side-table entries matching the indices
    /// written after the blob host-object tag.
    pub blobs: Vec<crate::blob::SerializedBlob>,
    pub locked_to_agent_cluster: bool,
}

/// A `postMessage`'s message as it crosses processes (Blink's
/// `TransferableMessage`): the message, the contents of each
/// `ArrayBuffer` it transfers, and the ports it ships (no pipe follows
/// them yet: the receiver makes as many, entangled with nothing).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferableMessage {
    pub message: CloneableMessage,
    pub array_buffers: Vec<TransferredArrayBuffer>,
    /// Transferred unattached `OffscreenCanvas` dimensions, in transfer-list
    /// order. Placeholder-linked canvases stay in-process (`messageerror` if
    /// they cross a process boundary).
    pub offscreen_canvases: Vec<TransferredOffscreenCanvas>,
    /// Browser-internal handoff token assigned by the IO thread after resolving
    /// `blobs` against the sender's capability table; renderers must always
    /// leave this `None`.
    pub resolved_blobs_token: Option<u64>,
    /// The ports it ships, by the ends the router knows: each one its
    /// sender exported (`ExportPort`) or released (`ReleasePort`) just
    /// before, the receiver's once the message reaches it.
    pub ports: Vec<crate::PortId>,
    /// Number of trailing entries in `ports` carrying internal hidden stream
    /// transfer channels that must stay omitted from `MessageEvent.ports`.
    pub internal_port_count: u32,
}

/// A [`CloneableMessage`] on the wire but its `ImageBitmap`s: the list's
/// length as long as [`MAX_MESSAGE_OBJECTS`] makes it, its blobs as many
/// as [`crate::blob::MAX_BLOB_ITEMS`], and all its bytes in the message.
const CLONEABLE_MAX_WIRE_LEN_BUT_BITMAPS: usize = {
    use crate::bounded::{checked_add, checked_mul, varint_max_len};
    let blobs = checked_add(
        varint_max_len(crate::blob::MAX_BLOB_ITEMS),
        checked_mul(crate::blob::MAX_BLOB_ITEMS, BLOB_MAX_WIRE_LEN_BUT_BYTES),
    );
    let len = checked_add(
        RELAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES,
        checked_add(varint_max_len(MAX_MESSAGE_OBJECTS), blobs),
    );
    checked_add(
        checked_add(len, bool::MAX_WIRE_LEN),
        MAX_MESSAGE_INLINE_BYTES,
    )
};

/// Its `ImageBitmap`s and blobs as many as [`CloneableMessage::check`]
/// lets through, and all its bytes in the message: each buffer named or
/// with its bytes, and each blob's type, name and bytes, counted in
/// [`MAX_MESSAGE_INLINE_BYTES`] together.
impl MaxWireLen for CloneableMessage {
    const MAX_WIRE_LEN: usize = crate::bounded::checked_add(
        CLONEABLE_MAX_WIRE_LEN_BUT_BITMAPS,
        crate::bounded::checked_mul(MAX_MESSAGE_OBJECTS, IMAGE_BITMAP_MAX_WIRE_LEN_BUT_BYTES),
    );
}

/// Its objects as many as [`TransferableMessage::check`] lets through
/// (`ImageBitmap`s among them), all of the longest kind, and its message
/// but those as [`CloneableMessage`]'s bound has it.
impl MaxWireLen for TransferableMessage {
    const MAX_WIRE_LEN: usize = {
        use crate::bounded::{checked_add, checked_mul, varint_max_len};
        let objects = checked_add(
            checked_mul(3, varint_max_len(MAX_MESSAGE_OBJECTS)),
            checked_mul(MAX_MESSAGE_OBJECTS, OBJECT_MAX_WIRE_LEN_BUT_BYTES),
        );
        let rest = checked_add(<Option<u64>>::MAX_WIRE_LEN, u32::MAX_WIRE_LEN);
        checked_add(
            CLONEABLE_MAX_WIRE_LEN_BUT_BITMAPS,
            checked_add(objects, rest),
        )
    };
}

/// Whether a message of contents `content_len` long, holding `held_len`
/// in itself and carrying `objects`, is within the limits a message has.
fn within_message_limits(content_len: u64, held_len: usize, objects: usize) -> bool {
    content_len <= MAX_MESSAGE_CONTENT_BYTES
        && held_len <= MAX_MESSAGE_INLINE_BYTES
        && objects <= MAX_MESSAGE_OBJECTS
}

/// The combined length of `contents`. Saturates.
fn content_len<'a>(contents: impl Iterator<Item = &'a crate::RelayBuffer>) -> u64 {
    contents
        .map(|content| u64::try_from(content.len()).unwrap_or(u64::MAX))
        .fold(0, u64::saturating_add)
}

impl CloneableMessage {
    /// One its receiver can't deserialize, which carries nothing (it
    /// fires `messageerror`): what a sender sends in place of one it
    /// can't send another process.
    pub fn message_error() -> Self {
        Self {
            locked_to_agent_cluster: true,
            ..Self::default()
        }
    }

    /// Its contents, in a fixed order: the serialization, then each
    /// `ImageBitmap`'s.
    pub fn contents(&self) -> impl Iterator<Item = &crate::RelayBuffer> {
        std::iter::once(&self.data).chain(self.image_bitmaps.iter().map(|bitmap| &bitmap.data))
    }

    /// As [`contents`](Self::contents), to fill those still to come.
    pub fn contents_mut(&mut self) -> impl Iterator<Item = &mut crate::RelayBuffer> {
        std::iter::once(&mut self.data)
            .chain(self.image_bitmaps.iter_mut().map(|bitmap| &mut bitmap.data))
    }

    /// The combined length of its contents, here or to come: what
    /// [`MAX_MESSAGE_CONTENT_BYTES`] bounds. Saturates.
    pub fn content_len(&self) -> u64 {
        content_len(self.contents())
    }

    /// What of it the renderer that sends it writes in the message: each
    /// buffer's [`RelayBuffer::inline_len`](crate::RelayBuffer::inline_len)
    /// and its [`blob_bytes`](Self::blob_bytes). What
    /// [`MAX_MESSAGE_INLINE_BYTES`] bounds as it is sent. Saturates.
    pub fn inline_len(&self) -> usize {
        self.contents()
            .map(crate::RelayBuffer::inline_len)
            .fold(self.blob_bytes(), usize::saturating_add)
    }

    /// What of it is in this process's own memory: each buffer's
    /// [`RelayBuffer::own_len`](crate::RelayBuffer::own_len) and its
    /// [`blob_bytes`](Self::blob_bytes). At the browser, what the message
    /// had in it, and what it holds of it while it waits: what
    /// [`MAX_MESSAGE_INLINE_BYTES`] bounds as it arrives. Saturates.
    pub fn held_len(&self) -> usize {
        self.contents()
            .map(crate::RelayBuffer::own_len)
            .fold(self.blob_bytes(), usize::saturating_add)
    }

    /// Its blobs' types and names, and the bytes of those whose bytes it
    /// carries: in the message, or in a region the receiving end can't
    /// tell from it (they are copied out of it as it arrives). Saturates.
    pub fn blob_bytes(&self) -> usize {
        self.blobs.iter().fold(0, |total, blob| {
            let name = blob.file.as_ref().map_or(0, |file| file.name.len());
            let data = match &blob.data {
                crate::blob::BlobDataWire::Data(bytes) => bytes.len(),
                crate::blob::BlobDataWire::Blob { .. } | crate::blob::BlobDataWire::Broken => 0,
            };
            total
                .saturating_add(blob.content_type.len())
                .saturating_add(name)
                .saturating_add(data)
        })
    }

    /// How many objects it carries (its `ImageBitmap`s): what
    /// [`MAX_MESSAGE_OBJECTS`] bounds.
    pub fn object_count(&self) -> usize {
        self.image_bitmaps.len()
    }

    /// Checks wire invariants for untrusted renderer messages: its
    /// contents, what it holds in the message and its objects within a
    /// message's limits ([`MAX_MESSAGE_CONTENT_BYTES`],
    /// [`MAX_MESSAGE_INLINE_BYTES`], [`MAX_MESSAGE_OBJECTS`]), and its
    /// `ImageBitmap`s and blobs as [`attachments_valid`](Self::attachments_valid)
    /// has them.
    pub fn check(&self) -> bool {
        within_message_limits(self.content_len(), self.held_len(), self.object_count())
            && self.attachments_valid()
    }

    /// Whether its `ImageBitmap`s and blobs are as a renderer sends them:
    /// - every `ImageBitmap` has non-zero dimensions within
    ///   [`MAX_TRANSFERRED_IMAGE_BITMAP_SIDE`], `data.len() == width * height * 4`,
    ///   and combined pixel bytes within [`MAX_TRANSFERRED_IMAGE_BITMAP_BYTES`];
    /// - its blobs are valid within [`crate::blob::MAX_INLINE_BLOB_UPLOAD_BYTES`].
    fn attachments_valid(&self) -> bool {
        let mut total_bitmap_bytes: u64 = 0;
        for bitmap in &self.image_bitmaps {
            if bitmap.width == 0
                || bitmap.height == 0
                || bitmap.width > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
                || bitmap.height > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
            {
                return false;
            }
            let Some(expected) = u64::from(bitmap.width)
                .checked_mul(u64::from(bitmap.height))
                .and_then(|pixels| pixels.checked_mul(4))
            else {
                return false;
            };
            let Ok(len) = u64::try_from(bitmap.data.len()) else {
                return false;
            };
            if len != expected {
                return false;
            }
            let Some(sum) = total_bitmap_bytes.checked_add(expected) else {
                return false;
            };
            if sum > MAX_TRANSFERRED_IMAGE_BITMAP_BYTES {
                return false;
            }
            total_bitmap_bytes = sum;
        }
        crate::blob::serialized_blobs_valid(&self.blobs, crate::blob::MAX_INLINE_BLOB_UPLOAD_BYTES)
    }
}

impl TransferableMessage {
    /// Its contents, in a fixed order: the serialization, then each
    /// `ArrayBuffer`'s, then each `ImageBitmap`'s.
    pub fn contents(&self) -> impl Iterator<Item = &crate::RelayBuffer> {
        std::iter::once(&self.message.data)
            .chain(self.array_buffers.iter().map(|buffer| &buffer.data))
            .chain(self.message.image_bitmaps.iter().map(|bitmap| &bitmap.data))
    }

    /// As [`contents`](Self::contents), to fill those still to come.
    pub fn contents_mut(&mut self) -> impl Iterator<Item = &mut crate::RelayBuffer> {
        let CloneableMessage {
            data,
            image_bitmaps,
            ..
        } = &mut self.message;
        std::iter::once(data)
            .chain(self.array_buffers.iter_mut().map(|buffer| &mut buffer.data))
            .chain(image_bitmaps.iter_mut().map(|bitmap| &mut bitmap.data))
    }

    /// The combined length of its contents (the serialization, and each
    /// `ArrayBuffer`'s and `ImageBitmap`'s bytes), here or to come:
    /// what [`MAX_MESSAGE_CONTENT_BYTES`] bounds. Saturates.
    pub fn content_len(&self) -> u64 {
        content_len(self.contents())
    }

    /// As [`CloneableMessage::inline_len`], its `ArrayBuffer`s too.
    pub fn inline_len(&self) -> usize {
        self.contents()
            .map(crate::RelayBuffer::inline_len)
            .fold(self.message.blob_bytes(), usize::saturating_add)
    }

    /// As [`CloneableMessage::held_len`], its `ArrayBuffer`s too.
    pub fn held_len(&self) -> usize {
        self.contents()
            .map(crate::RelayBuffer::own_len)
            .fold(self.message.blob_bytes(), usize::saturating_add)
    }

    /// How many objects it carries: what [`MAX_MESSAGE_OBJECTS`] bounds.
    /// Saturates.
    pub fn object_count(&self) -> usize {
        self.message
            .object_count()
            .saturating_add(self.array_buffers.len())
            .saturating_add(self.offscreen_canvases.len())
            .saturating_add(self.ports.len())
    }

    /// What it holds of memory while it waits for a port in transit, which
    /// [`PORT_QUEUE_LIMIT`] bounds: `bytes` of its own and `blobs` blobs
    /// (the browser's: what it held of it as it arrived and the blobs it
    /// took out of it; before it is sent: [`inline_len`](Self::inline_len)
    /// and its own blobs), and itself, as long as it and each object it
    /// carries are in memory. Not what is in a region, nor what is to be
    /// pulled: the sender's pool, and the sender's memory, hold those.
    /// Never 0, so that no number of messages, however empty, is free.
    /// Saturates.
    pub fn queued_len(&self, bytes: usize, blobs: usize) -> usize {
        use std::mem::size_of;
        [
            self.array_buffers
                .len()
                .saturating_mul(size_of::<TransferredArrayBuffer>()),
            self.message
                .image_bitmaps
                .len()
                .saturating_mul(size_of::<TransferredImageBitmap>()),
            self.offscreen_canvases
                .len()
                .saturating_mul(size_of::<TransferredOffscreenCanvas>()),
            self.ports.len().saturating_mul(size_of::<crate::PortId>()),
            blobs.saturating_mul(size_of::<crate::blob::SerializedBlob>()),
        ]
        .into_iter()
        .fold(
            bytes.saturating_add(size_of::<Self>()),
            usize::saturating_add,
        )
    }

    /// Checks wire invariants for untrusted renderer messages:
    /// - its contents, what it holds in the message and its objects are
    ///   within a message's limits, as [`CloneableMessage::check`] has
    ///   them with its `ArrayBuffer`s, `OffscreenCanvas`es and ports;
    /// - its message's `ImageBitmap`s and blobs are valid (as
    ///   [`CloneableMessage::check`] has them);
    /// - every resizable buffer has `max_byte_length >= data.len()`, and the
    ///   combined `max_byte_length` does not exceed
    ///   [`MAX_RESIZABLE_ARRAY_BUFFER_BYTES`];
    /// - every `OffscreenCanvas` dimension is within
    ///   [`MAX_OFFSCREEN_CANVAS_DIMENSION`];
    /// - `internal_port_count` does not exceed `ports.len()`.
    pub fn check(&self) -> bool {
        if !within_message_limits(self.content_len(), self.held_len(), self.object_count())
            || !self.message.attachments_valid()
        {
            return false;
        }
        let mut total_max: u64 = 0;
        for buffer in &self.array_buffers {
            let Some(max) = buffer.max_byte_length else {
                continue;
            };
            let Ok(len) = u64::try_from(buffer.data.len()) else {
                return false;
            };
            if max < len {
                return false;
            }
            let Some(sum) = total_max.checked_add(max) else {
                return false;
            };
            if sum > MAX_RESIZABLE_ARRAY_BUFFER_BYTES {
                return false;
            }
            total_max = sum;
        }
        for canvas in &self.offscreen_canvases {
            if canvas.width > MAX_OFFSCREEN_CANVAS_DIMENSION
                || canvas.height > MAX_OFFSCREEN_CANVAS_DIMENSION
            {
                return false;
            }
        }
        let Ok(internal_ports) = usize::try_from(self.internal_port_count) else {
            return false;
        };
        internal_ports <= self.ports.len() && self.resolved_blobs_token.is_none()
    }
}

/// Startup payload for a classic `SharedWorker` launched inside a
/// worker-only renderer (`RendererMsg::CreateSharedWorker`).
/// Not `Clone`: it carries its script's body's data pipe.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
pub struct SharedWorkerInit {
    pub worker: crate::SharedWorkerToken,
    /// The browser's number for its start (its one count for this
    /// renderer), which the renderer's failure of it names
    /// (`RendererHostMsg::RequestFailed`).
    pub browser_request_id: u64,
    /// Constructor request URL before redirects (used as the root key in the
    /// worker's module map for `type: "module"`).
    #[wire_len(legacy_unbounded)]
    pub request_url: String,
    /// Worker name (`self.name`).
    #[wire_len(legacy_unbounded)]
    pub name: String,
    /// Serialized origin (`"null"` when `opaque` is `true`).
    #[wire_len(legacy_unbounded)]
    pub origin: String,
    /// Serialized creator ("outside settings object") origin, used as the
    /// initiator for static module imports from opaque `data:` shared workers.
    #[wire_len(legacy_unbounded)]
    pub owner_origin: String,
    /// Whether the worker executes with a unique opaque origin (`data:` URL or
    /// opaque creator context).
    pub opaque: bool,
    /// Whether the worker was created with `type: "module"`.
    pub module: bool,
    /// `WorkerOptions.credentials` (used for descendant static module fetches).
    pub credentials: crate::network::CredentialsMode,
    /// The main script's response (classic or module root), which the
    /// worker's thread checks and decodes as a dedicated worker's (status,
    /// MIME type, `nosniff`; Chromium's `WorkerClassicScriptLoader`): its
    /// head, its body empty, the body in `body_pipe`; or a failure, the
    /// body not all come. Its URL, after redirects, is the worker's
    /// (`self.location.href`).
    #[wire_len(legacy_unbounded)]
    pub result: crate::network::LoadResult,
    /// The pipe the main script's body comes by, then
    /// [`RendererMsg::ResourceComplete`] (`browser_request_id`'s, the
    /// worker's): the renderer's IO thread collects it and hands the start
    /// over whole, without a pipe (Chromium's `WorkerMainScriptLoadParams`
    /// carries the head and the body's pipe).
    pub body_pipe: Option<ipc::data_pipe::Consumer>,
    /// Whether the worker global scope has `crossOriginIsolated == true`.
    pub cross_origin_isolated: bool,
    /// Whether the worker global scope is a secure context
    /// (`self.isSecureContext`; W3C Secure Contexts).
    pub is_secure_context: bool,
    /// Whether the worker prohibits mixed security contexts (W3C Mixed Content
    /// Level 2 §4.2).
    pub prohibits_mixed_security_contexts: bool,
    /// Active enforced insecure-request policy (`block-all-mixed-content` /
    /// `upgrade-insecure-requests`; Chromium's
    /// `blink::mojom::InsecureRequestPolicy`).
    pub insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Creator ("outside settings object") enforced insecure-request policy,
    /// used for static module-graph fetches (`worker-src` outside settings)
    /// when a cross-origin creator inherited `upgrade-insecure-requests`
    /// without inheriting its parent's CSP list.
    pub owner_insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Effective referrer policy of the worker's policy container (HTML's
    /// "create a policy container from a fetch response" / "run a worker").
    pub referrer_policy: crate::network::ReferrerPolicy,
    /// Creator ("outside settings object") referrer policy, inherited by static
    /// module-graph descendants when the worker script itself carries no
    /// `Referrer-Policy` response header.
    pub owner_referrer_policy: crate::network::ReferrerPolicy,
    /// Parsed `Referrer-Policy` response header from the worker's main HTTP(S)
    /// script, if any (`None` when absent/invalid or for local schemes).
    pub response_referrer_policy: Option<crate::network::ReferrerPolicy>,
    /// The worker's Content Security Policies, of its policy container: its
    /// script's response's, or for a local scheme's script the ones it
    /// inherits.
    pub content_security_policies: crate::content_security_policy::WireContentSecurityPolicies,
    /// The Content Security Policies of the document that made it (HTML's
    /// outside settings), which its module worker's static imports are
    /// asked of (`worker-src`); what they find goes back by
    /// [`RendererHostMsg::SharedWorkerContentSecurityPolicyViolations`].
    pub owner_content_security_policies:
        crate::content_security_policy::WireContentSecurityPolicies,
}

/// A message routed to or from a single local root instance inside a
/// renderer process (`Some(token)`), or belonging to the renderer process
/// itself (`None`): the routing envelope over the fixed 2-destination
/// control channel (`to_renderer::{MAIN, COMPOSITOR}` and
/// `to_browser::HOST`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Routed<M> {
    pub local_root: Option<crate::LocalFrameToken>,
    pub msg: M,
}

/// Browser -> Renderer (`content.mojom.Frame`, `blink.mojom.Widget`).
/// Not `Clone`: a commit carries its body's data pipe.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum RendererMsg {
    /// Creates a new local root widget inside this renderer process
    /// (Chromium's `AgentSchedulingGroup::CreateView` / `CreateFrame`): used
    /// uniformly for every local root, including the first one after launch.
    /// Process-level (`local_root: None`).
    /// @boundary size=bounded(64KiB); retain=renderer-root; auth=browser->renderer
    CreateLocalRoot {
        /// Fresh, never-reused instance token for all IPC and compositor
        /// routing of this local root.
        local_root: crate::LocalFrameToken,
        /// Stable DevTools/WebDriver frame id (equals the tab's `targetId`
        /// for a main frame).
        devtools_frame_token: crate::DevToolsFrameToken,
        /// Page identity shared by all local roots of the same tab inside
        /// this renderer process.
        page: crate::PageToken,
        /// Whether this local root is the tab's main frame (rather than a
        /// subframe local root).
        is_main_frame: bool,
        /// Parent proxy in this renderer process when `is_main_frame` is
        /// `false` (`None` for a top-level main frame).
        parent: Option<crate::RemoteFrameToken>,
        /// Initial replicated state (`name`, `origin`, `sandbox`) for this
        /// local root.
        replication: FrameReplicationState,
        /// The proxy of this frame in this renderer process, which the local
        /// root takes the place of as its first document commits (Chromium's
        /// `CreateFrameParams::previous_frame_token`: a provisional frame
        /// swaps in for its `RemoteFrame`): its place among its parent's
        /// children, and its window's global proxy. Until then the proxy
        /// stands; a local root destroyed before leaves it.
        replaces: Option<crate::RemoteFrameToken>,
        /// The frame that opened this one's browsing context, as this
        /// renderer process knows it (Chromium's
        /// `CreateFrameParams::opener_frame_token`): its window's `opener`.
        /// None for a subframe, and for a main frame with none here.
        opener: Option<crate::FrameToken>,
        /// The sandboxed frame permitted to navigate this auxiliary top-level
        /// browsing context (HTML's "one permitted sandboxed navigator"), as
        /// this renderer process knows it; unaffected by `window.opener = null`.
        permitted_sandboxed_navigator: Option<crate::FrameToken>,
        /// Whether script opened its page (Chromium's
        /// `window_was_opened_by_another_window`): a main frame's window
        /// that script may close whatever its session history's length.
        opened_by_script: bool,
        /// Viz frame sink bound to this local root.
        frame_sink_id: crate::viz::FrameSinkId,
        visual_properties: VisualProperties,
        /// Whether the page starts hidden (`WasHidden`).
        hidden: bool,
        /// Whether the page starts with system focus (`SetFocus`).
        focused: bool,
        /// Whether this local root starts as the tab's focused frame
        /// (`SetFocusedFrame`): `true` for the main frame (or a newly committed
        /// focused subframe) and `false` for newly created unfocused OOPIFs.
        is_focused_frame: bool,
    },
    /// Destroys a local root widget in this renderer process while the
    /// process stays alive for other local roots. With `swap`, a main
    /// frame whose document went to another process leaves that proxy in
    /// its place (Chromium's `LocalFrame::Unload` with a
    /// `new_remote_frame_token`): the windows here that reach it (what it
    /// opened, what opened it) keep the same window. Process-level
    /// (`local_root: None`).
    /// @boundary size=bounded(64KiB); auth=browser->renderer
    DestroyLocalRoot {
        local_root: crate::LocalFrameToken,
        swap: Option<Box<RemoteMainFrame>>,
        /// Per-renderer monotonic frame lifecycle retirement epoch (`0` when no
        /// retirement barrier applies).
        retire_epoch: u64,
    },
    /// Creates a remote frame proxy in this renderer process for a frame
    /// whose active document lives in another process (Chromium's
    /// `AgentSchedulingGroup::CreateRemoteMainFrame` /
    /// `CreateRemoteChildFrame`). Process-level (`local_root: None`).
    /// @boundary size=bounded(64KiB); retain=renderer-proxy; auth=browser->renderer
    CreateRemoteFrame {
        page: crate::PageToken,
        token: crate::RemoteFrameToken,
        devtools_frame_token: crate::DevToolsFrameToken,
        /// Parent frame in this renderer process (`None` for the tab's main
        /// frame).
        parent: Option<crate::FrameToken>,
        /// The frame before it among its parent's children, in this renderer
        /// process (Chromium's `previous_sibling_frame_token`); `None` for
        /// the first. What `window.frames` of the parent's proxy orders by:
        /// the parent's document isn't here to give its tree's order.
        previous_sibling: Option<crate::FrameToken>,
        is_main_frame: bool,
        replication: FrameReplicationState,
        /// The frame that opened its browsing context, as this renderer
        /// process knows it (Chromium's `opener_frame_token`): what its
        /// window's `opener` answers. None for a child frame's.
        opener: Option<crate::FrameToken>,
        /// The sandboxed frame permitted to navigate this auxiliary top-level
        /// browsing context (HTML's "one permitted sandboxed navigator"), as
        /// this renderer process knows it; unaffected by `window.opener = null`.
        permitted_sandboxed_navigator: Option<crate::FrameToken>,
    },
    /// Replaces a local frame in this local root with a remote frame proxy
    /// without destroying its owning `<iframe>` element (Blink's
    /// `Frame::Swap`). Routed to the owning `local_root`.
    /// @boundary size=bounded(64KiB); retain=renderer-proxy; auth=browser->renderer
    SwapLocalToRemote {
        frame: crate::LocalFrameToken,
        remote: crate::RemoteFrameToken,
        replication: FrameReplicationState,
        /// Per-renderer monotonic frame lifecycle retirement epoch.
        retire_epoch: u64,
    },
    /// Replaces a remote frame proxy attached to an `<iframe>` in this local
    /// root with a fresh local child frame (`new_local`), followed
    /// immediately by `CommitNavigation` for `new_local` (Blink's
    /// `Frame::Swap`). Routed to the owning `local_root`.
    SwapRemoteToLocal {
        remote: crate::RemoteFrameToken,
        new_local: crate::LocalFrameToken,
        devtools_frame_token: crate::DevToolsFrameToken,
        sandbox: crate::sandbox::SandboxFlags,
        /// Per-renderer monotonic frame lifecycle retirement epoch.
        retire_epoch: u64,
    },
    /// A message for the port whose end here is `to`, from the port it is
    /// entangled with in another process: the port router's. The ports it
    /// ships are this renderer's from now on. Process-level
    /// (`local_root: None`).
    /// @boundary size=bounded(66MiB); auth=browser->renderer
    PortMessage {
        to: crate::PortId,
        message: TransferableMessage,
    },
    /// The port entangled with the one whose end here is `port` is closed
    /// (its renderer gone, or the pipe over its limit): no message comes
    /// again. When `retire_epoch > 0`, the browser retired `port` in this
    /// renderer's `RetiredSet` at `retire_epoch` until acknowledged via
    /// `RendererHostMsg::AckPortEpoch`. Process-level (`local_root: None`).
    PortClosed {
        port: crate::PortId,
        retire_epoch: u64,
    },
    /// The contents an earlier message said were to come in the message
    /// numbered `id` (a [`TransferableMessage`]'s or a `BroadcastChannel`
    /// message's [`RelayBuffer::pending`](crate::RelayBuffer::pending)), in a pipe
    /// of their own; none if they won't come (their sender went): that
    /// message fires `messageerror`. The browser sends one for each number
    /// it gave, after the message that names it, and pulls them only
    /// then, so its pipe holds no more than its ring. For the IO thread,
    /// which holds the message, and what comes after it for the same
    /// window, port or channel, till they came. Process-level (`local_root: None`).
    /// @boundary size=pipe; auth=browser->renderer
    RelayContent {
        id: u64,
        pipe: Option<ipc::data_pipe::Consumer>,
    },
    /// The answer to `RendererHostMsg::RequestAudioChannel`: the renderer's
    /// end of the channel its sound goes by ([`crate::audio`]); none if there
    /// is none to be had. Never posted to the main thread: sound doesn't
    /// wait for its script. Process-level (`local_root: None`).
    /// @boundary size=fixed; reply=for RendererHostMsg::RequestAudioChannel; auth=browser->renderer
    AudioChannel {
        end: Option<ipc::channel_end::ChannelEnd<ipc::platform::Channel>>,
    },
    /// The router sends this renderer no more of `port`'s messages
    /// (`ReleasePort`): those that came before this did, which it gives
    /// back (`PortReleaseMessage`, then `PortReleaseDone`). Process-level
    /// (`local_root: None`).
    PortReleased {
        port: crate::PortId,
        /// The browser's number for the request (its one count for this
        /// renderer), which the renderer's failure of it names
        /// (`RendererHostMsg::RequestFailed`).
        browser_request_id: u64,
    },
    /// What this renderer posts through the port whose end here is `port`
    /// goes in `lane` from now on (`BrowserSender::send_in_lane`): shared
    /// memory the renderer the other end is with reads, and nobody else.
    /// None: in no lane (that end is leaving its renderer, or is with
    /// none), which the renderer answers (`PortLaneLeft`, with
    /// `browser_request_id`) once nothing more of its goes in the lane it
    /// had. Process-level (`local_root: None`).
    PortLane {
        port: crate::PortId,
        lane: Option<u32>,
        /// The browser's number for the request (its one count for this
        /// renderer), which the renderer's failure of it names
        /// (`RendererHostMsg::RequestFailed`).
        browser_request_id: u64,
    },
    /// The frame that opened `frame`'s browsing context is `opener` now
    /// (Chromium's `RemoteFrame::UpdateOpener`; none: script disowned it),
    /// both as this renderer process knows them. Process-level
    /// (`local_root: None`).
    UpdateOpener {
        frame: crate::FrameToken,
        opener: Option<crate::FrameToken>,
    },
    /// Of the page whose main frame is proxy `remote` here: whether script
    /// opened it, and how long its session history is (what Chromium gives
    /// every `blink::Page` of a tab: `SetOpenedByDOM`, and
    /// `SetHistoryOffsetAndLength` to each of its views). Script here
    /// decides by them whether it may close that window. Process-level
    /// (`local_root: None`).
    RemoteMainFrameState {
        remote: crate::RemoteFrameToken,
        opened_by_script: bool,
        history_length: u32,
    },
    /// Removes a remote frame proxy from this renderer process when the
    /// frame is detached or this process no longer needs the proxy.
    /// Process-level (`local_root: None`).
    DeleteRemoteFrame {
        remote: crate::RemoteFrameToken,
        /// Per-renderer monotonic frame lifecycle retirement epoch (`0` when no
        /// retirement barrier applies).
        retire_epoch: u64,
    },
    /// Advances the renderer's frame lifecycle retirement epoch barrier when a
    /// browser-side frame token retirement (such as detaching a subtree or
    /// absorbing a `DidCreateChildFrame` under a retired parent) does not carry
    /// a dedicated swap or proxy deletion message. Process-level
    /// (`local_root: None`).
    RetireFrameEpoch { retire_epoch: u64 },
    /// Updates the replicated state (`name`, `origin`, `sandbox`) of a
    /// remote frame proxy in this renderer process (Chromium's `RemoteFrame`
    /// replication updates); also clears any crashed flag on the proxy when
    /// a live document commits. Process-level (`local_root: None`).
    /// @boundary size=bounded(64KiB); retain=renderer-proxy; auth=browser->renderer
    DidUpdateReplicationState {
        remote: crate::RemoteFrameToken,
        replication: FrameReplicationState,
    },
    /// Tells the parent process that the out-of-process child frame
    /// represented by `remote` has crashed (Chromium's
    /// `RemoteFrame::ChildProcessGone`). `embed_epoch` is the parent sink's
    /// latest embed-revocation barrier to echo back in the next committed
    /// `CompositorFrameMetadata`. Routed to the parent's `local_root`.
    ChildFrameCrashed {
        remote: crate::RemoteFrameToken,
        embed_epoch: u64,
    },
    /// A `postMessage` from a window of another process, for frame
    /// `target`'s window (Chromium's `LocalFrame::PostMessageEvent`):
    /// `source` is the poster's frame's proxy in this renderer process
    /// (none if the frame is no more), `source_origin` the poster's origin
    /// as it posted, which the browser checked its process may speak for;
    /// `target_origin` the origin it is for (none: any), which the browser
    /// compared with the frame's as it routed and the renderer compares
    /// again. Routed to the target's `local_root`.
    /// @boundary size=bounded(70MiB); auth=browser->renderer
    PostMessageEvent {
        target: crate::LocalFrameToken,
        source: Option<crate::RemoteFrameToken>,
        source_origin: crate::BoundedUrl,
        target_origin: Option<crate::BoundedUrl>,
        message: TransferableMessage,
    },
    /// Tells the parent process that the out-of-process child frame `remote`
    /// is loading, or no longer (Chromium's `RemoteFrame::DidStartLoading`
    /// and `DidStopLoading`): while it is, the document its `<iframe>` is in
    /// doesn't fire `load`. A proxy swapped in for a local frame starts as
    /// loading; the browser tells whenever what it last told is no longer
    /// so. Routed to the parent's `local_root`.
    RemoteFrameLoading {
        remote: crate::RemoteFrameToken,
        loading: bool,
    },
    /// The out-of-process child frame `remote` fired its window's `load`:
    /// its `<iframe>` fires `load` in the parent process (Chromium's
    /// `RemoteFrame::DispatchLoadEventForFrameOwner`). Sent before the
    /// `RemoteFrameLoading` that says it stopped loading, so the parent's
    /// own `load` comes after its iframe's. Routed to the parent's
    /// `local_root`.
    DispatchLoadEventForFrameOwner { remote: crate::RemoteFrameToken },
    /// Tells the parent process which Viz [`SurfaceId`] (including its 128-bit
    /// `EmbedToken`) represents the out-of-process child frame `remote`
    /// (`None` clears the embedded surface without marking the frame crashed),
    /// carrying the parent sink's latest `embed_epoch` revocation barrier.
    /// Routed to the parent's `local_root`.
    SetRemoteFrameSurface {
        remote: crate::RemoteFrameToken,
        surface_id: Option<SurfaceId>,
        embed_epoch: u64,
    },
    /// Advances a parent local root's embed-revocation barrier `embed_epoch`
    /// after an embedded child sink was detached or swapped back to local, so
    /// the next committed `CompositorFrame` reclaims the retired grant in
    /// Viz. Routed to the parent's `local_root`.
    SetEmbedEpoch { embed_epoch: u64 },
    /// `CommitNavigation`: the browser has the response's head and the
    /// start of its body, and frame `frame` should show it.
    /// @boundary size=legacy-unbounded+pipe; reply=RendererHostMsg::DidCommitNavigation; auth=browser->renderer
    CommitNavigation {
        frame: crate::LocalFrameToken,
        /// The browser's number for the request (its one count for this
        /// renderer), which the renderer's failure of it names
        /// (`RendererHostMsg::RequestFailed`).
        browser_request_id: u64,
        /// The loader the document's subresources go through (Chromium's
        /// `subresource_loader_factories`, bound with the browser's params
        /// for the document): its number, for each `FetchResource` of it.
        loader: u64,
        /// Increases with every navigation the browser starts. Responses
        /// arrive in any order, so the renderer drops a commit older than
        /// the one it shows.
        navigation_id: u64,
        /// The renderer's own number for it (`BeginNavigation`'s), if the
        /// renderer asked for it: a frame that asked again since takes
        /// only the later one's.
        begin_id: Option<u64>,
        /// The final URL, after redirects; a failed navigation's URL, for
        /// an error page.
        url: crate::BoundedUrl,
        /// The document is the browser's error page for `url`: it commits
        /// at `ERROR_PAGE_URL` (an opaque origin, so that no other document
        /// may read why the load failed), and tells the browser of `url`.
        error_page: bool,
        #[wire_len(legacy_unbounded)]
        mime_type: String,
        /// The `charset` of the response's `Content-Type`, if any.
        #[wire_len(legacy_unbounded)]
        charset: Option<String>,
        /// The response's `Content-Language`, as sent, if any (Chromium's
        /// `ResourceResponse::HttpContentLanguage`): the document's content
        /// language comes from it.
        #[wire_len(legacy_unbounded)]
        content_language: Option<String>,
        /// The body's first bytes (1024, or all of it if it is shorter),
        /// or the whole body if it has no `body_pipe`.
        #[wire_len(legacy_unbounded)]
        body: BigBuffer,
        /// The rest of the body, as it comes (Chromium's `response_body`,
        /// a data pipe's consumer handle): a document that `net` loaded (a
        /// `blob:` URL's too) has one, which may be over already; a page of
        /// the browser's own or an error page comes whole. To a
        /// renderer in a process of its own the pipe crosses with the
        /// message: its bytes go as messages of the channel's, into a pipe
        /// of that process, whose consumer is what is read here.
        body_pipe: Option<ipc::data_pipe::Consumer>,
        /// The entry it commits to, as the navigation started.
        #[wire_len(legacy_unbounded)]
        history: HistoryEntryParams,
        /// When the navigation started (`CommonNavigationParams::
        /// navigation_start`), on the clock both processes read, as the load's
        /// times are: the document's time origin. (How long ago when the
        /// message was sent would put it later by as long as the commit waits
        /// in the renderer's queue.)
        navigation_start: ipc::TimeTicks,
        /// What its load took, for DevTools and Navigation Timing, if the
        /// document came over the network (not a page of the browser's
        /// own, or an error page).
        /// Boxed: most messages are far smaller.
        #[wire_len(legacy_unbounded)]
        loaded: Option<Box<NavigationLoad>>,
        /// How the navigation came about.
        navigation_type: FrameLoadType,
        /// For the main frame's: the page before may stay shown until this
        /// one can be drawn (Chromium's `allow_main_frame_paint_holding`,
        /// which the browser decides): it is of the same origin, the user
        /// acted on it, or it was the tab's first, empty one. Otherwise the
        /// document shows at once, empty until it is drawn: a page that
        /// navigates to another origin and has it draw nothing keeps none
        /// of its own drawing up under another URL.
        paint_holding: bool,
        /// The document's sandbox flags, as the browser worked them out
        /// (Chromium's `PolicyContainerPolicies::sandbox_flags` of the
        /// commit): with the origin flag, its origin is a new opaque one.
        sandbox_flags: crate::sandbox::SandboxFlags,
        /// The script engine this renderer's documents run in, decided by
        /// the browser before committing (`protocol::prescan`).
        script_engine: crate::prescan::ScriptEngineKind,
        /// The main frame's browsing context's name (`window.name`), as
        /// the browser keeps it: its new window has it, in a renderer that
        /// may not know it (Chromium's `FrameReplicationState::name`).
        /// None for a child frame's document.
        frame_name: Option<crate::BoundedFrameName>,
        /// The document's realm has the cross-origin isolated capability
        /// (HTML's; Blink's `CrossOriginIsolatedCapability`), as the
        /// browser worked it out: its browsing instance is cross-origin
        /// isolated and it may use `cross-origin-isolated` (by the
        /// feature's default allowlist, `self`: it and each frame above it
        /// are of the top-level document's origin).
        cross_origin_isolated: bool,
        /// Whether the document's realm is a secure context
        /// (`window.isSecureContext`; W3C Secure Contexts, Chromium's
        /// `PolicyContainerPolicies::is_web_secure_context`), computed by the
        /// browser from its URL (or inherited policy container for local
        /// schemes) and every ancestor frame in the tree.
        is_secure_context: bool,
        /// Whether the document prohibits mixed security contexts (W3C Mixed
        /// Content Level 2 §3.1; Chromium's `DoesOriginSchemeRestrictMixedContent`:
        /// the document itself or any ancestor frame uses a cryptographic scheme
        /// `https:` / `wss:`, computed browser-side as an ancestor OR).
        prohibits_mixed_security_contexts: bool,
        /// Active enforced insecure-request policy (`block-all-mixed-content` /
        /// `upgrade-insecure-requests`), inherited across frames including
        /// cross-origin OOPIFs and unioned with the document's own enforced CSP.
        insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
        /// The document's agent cluster is origin-keyed (`window.originAgentCluster`;
        /// HTML's `originAgentCluster`, Blink's `GetAgentClusterKey().IsOriginKeyed()`),
        /// as the browser decided for its browsing instance from its origin,
        /// cross-origin isolation, and `Origin-Agent-Cluster` response header.
        origin_agent_cluster: bool,
        /// An `about:blank`'s: the frame of this renderer whose script
        /// asked for it, whose document's origin it has (HTML's: its
        /// initiator's). The browser says, for a commit in a renderer that
        /// didn't ask for the navigation of this frame itself (the frame
        /// was another renderer's till now) and so has no record of who
        /// did; Chromium's browser gives the origin to commit.
        origin_source: Option<crate::LocalFrameToken>,
        /// The committed document's referrer (`Document.referrer`), determined
        /// by the network service / browser; empty string when omitted.
        #[wire_len(legacy_unbounded)]
        referrer: String,
        /// The committed document's initial referrer policy from its
        /// `PolicyContainer` (Chromium's `PolicyContainerPolicies::referrer_policy`).
        referrer_policy: crate::network::ReferrerPolicy,
        /// The committed document's browser-authoritative Permissions Policy
        /// (`inherited_bits` + document's own parsed HTTP `Permissions-Policy`
        /// header declarations; Chromium's `PolicyContainerPolicies` /
        /// `CommitNavigationParams`).
        permissions_policy: crate::permissions_policy::WirePermissionsPolicy,
        /// The committed document's Content Security Policies from its
        /// `PolicyContainer` (Chromium's `PolicyContainerPolicies::
        /// content_security_policies`): its response's, or for a local
        /// scheme's document the ones it inherits, each with the `'self'`
        /// it was delivered with.
        content_security_policies: crate::content_security_policy::WireContentSecurityPolicies,
        /// The user acted on the page before, of the same site, which went on
        /// to this one itself (Chromium's `CommitNavigationParams::
        /// was_activated`): media in it may play as if they had acted on it.
        user_activated: bool,
    },
    /// `URLLoaderClient::OnComplete` of the load of the document navigation
    /// `navigation_id` committed in `frame`, which hadn't ended when it
    /// committed: its body is all in its pipe, or stopped short with an
    /// error. Chromium's network service tells the renderer directly; here
    /// the browser, which keeps the load, passes it on.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    NavigationLoadCompleted {
        frame: crate::LocalFrameToken,
        navigation_id: u64,
        #[wire_len(legacy_unbounded)]
        status: CompletionStatus,
    },
    /// The document that an `<iframe>` of `frame`'s asked for, as navigation
    /// `id` (`BeginNavigation`'s), has all come, or was an answer that shows
    /// none (a `204`), as `timing` says: for `frame`'s `performance`
    /// (Chromium's `LocalFrame::AddResourceTimingFromChild`). Sent before what
    /// makes the `<iframe>` fire `load`, which stands in for it where the
    /// browser doesn't tell: the load failed, or a server doesn't let `frame`'s
    /// origin know.
    /// @boundary size=struct-bounded; auth=browser->renderer
    AddResourceTimingFromChild {
        frame: crate::LocalFrameToken,
        id: u64,
        timing: Box<FrameLoadTiming>,
    },
    /// `NavigationClient`'s disconnection, as Chromium's renderer hears it
    /// (`RenderFrameImpl::OnDroppedNavigation`): the navigation of `frame`
    /// the renderer asked for as `id` (`BeginNavigation`'s) won't commit,
    /// the browser didn't take it. The frame no longer waits for it.
    NavigationDropped { frame: crate::FrameToken, id: u64 },
    /// A message the browser has for `frame`'s console (Chromium's
    /// `RenderFrameHost::AddMessageToConsole`, which
    /// `blink::mojom::LocalFrame::AddMessageToConsole` carries): written
    /// into the page's log as of the frame's document (its URL, line 0, and
    /// `source`). The browser sends one about a navigation after
    /// its commit, so it is of the document that committed. One for a
    /// frame the renderer no longer has is dropped.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    AddMessageToConsole {
        frame: crate::LocalFrameToken,
        source: ConsoleMessageSource,
        level: ConsoleMessageLevel,
        #[wire_len(legacy_unbounded)]
        text: String,
    },
    /// `CommitSameDocumentNavigation` of a history traversal: back or
    /// forward to an entry of the document `frame` shows, `document` (the
    /// `navigation_id` that committed it). The renderer changes the URL,
    /// the state and its place in the session history, and fires
    /// `popstate`, and `hashchange` if the fragment changed; answered with
    /// `DidCommitSameDocumentNavigation` carrying `navigation_id`, or
    /// `SameDocumentNavigationFailed` if it shows another document by then
    /// (Chromium's `CommitResult::RestartCrossDocument`).
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::DidCommitSameDocumentNavigation/SameDocumentNavigationFailed; auth=browser->renderer
    CommitSameDocumentNavigation {
        frame: crate::LocalFrameToken,
        navigation_id: u64,
        /// The browser's number for the request (its one count for this
        /// renderer), which the renderer's failure of it names
        /// (`RendererHostMsg::RequestFailed`).
        browser_request_id: u64,
        document: u64,
        url: crate::BoundedUrl,
        #[wire_len(legacy_unbounded)]
        history: HistoryEntryParams,
    },
    /// `SetHistoryOffsetAndLength`: where the document's entry is in the
    /// session history now, and how many entries there are, once its
    /// commit is in. `entries_heard`: how many of the renderer's own new
    /// entries (each a `DidCommitSameDocumentNavigation` neither `replace`
    /// nor a traversal: `pushState`, a fragment's navigation) the browser
    /// had heard of then; those it hadn't come after, and the renderer
    /// counts them on (a place it takes as it is would drop them, those
    /// script made as the place was on its way).
    SetHistoryOffsetAndLength {
        index: u32,
        length: u32,
        entries_heard: u64,
    },
    /// A `FetchResource`'s load reached a redirect and waits there
    /// (`URLLoaderClient::OnReceiveRedirect`) until the renderer answers
    /// `FollowRedirect`.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::FollowRedirect; auth=browser->renderer
    ReceivedRedirect {
        request_id: u64,
        /// The worker whose request it is (`FetchResource`'s);
        /// none: the main thread's.
        worker: Option<crate::WorkerToken>,
        /// Boxed: a response's head, much bigger than the other messages.
        #[wire_len(legacy_unbounded)]
        redirect: Box<RedirectInfo>,
    },
    /// What the browser found of the Content Security Policy of the one
    /// that made the `FetchResource` (a document or a worker), at a
    /// redirect it follows itself (an `EventSource`'s), before it went on
    /// or ended the load: the renderer finds them as it follows its other
    /// loads' (Blink's `ResourceLoader::WillFollowRedirect`). Or of the one
    /// that made a dedicated worker, at a redirect of its script
    /// (`DedicatedWorkerCreated`'s), which goes to the worker's thread,
    /// which waits for its script, for it to tell its creator. A part of
    /// the load, before how it ended; the renderer tells them as of
    /// whoever made the request, and drops them for one it no longer has.
    /// @boundary size=bounded(69MiB); reply=part of RendererHostMsg::FetchResource/DedicatedWorkerCreated's; auth=browser->renderer
    ContentSecurityPolicyViolations {
        request_id: u64,
        /// The worker whose request it is (`FetchResource`'s), or which
        /// waits for its script (`DedicatedWorkerCreated`'s); none: the
        /// main thread's.
        worker: Option<crate::WorkerToken>,
        violations: crate::content_security_policy::WireCspViolations,
    },
    /// What the browser found of the Content Security Policy of local
    /// frame `frame`'s document at a navigation it checks (Chromium's
    /// `ReportCSPViolation` to that frame): a child frame's of its parent's
    /// (`frame-src`), a form's of the document that submitted it
    /// (`form-action`). The renderer tells them as of the frame's document;
    /// the browser sends none once that document is not the one it asked
    /// of, and drops them for a frame it no longer has.
    /// @boundary size=bounded(69MiB); auth=browser->renderer
    FrameContentSecurityPolicyViolations {
        frame: crate::LocalFrameToken,
        violations: crate::content_security_policy::WireCspViolations,
    },
    /// The answer to a `FetchResource` (`URLLoaderClient::OnComplete`).
    /// @boundary size=legacy-unbounded; reply=for RendererHostMsg::FetchResource; auth=browser->renderer
    ResourceResponse {
        request_id: u64,
        /// As `ReceivedRedirect`'s.
        worker: Option<crate::WorkerToken>,
        #[wire_len(legacy_unbounded)]
        result: LoadResult,
    },
    /// Response headers and body pipe for a streaming `FetchResource`
    /// (`ResourceRequest::stream_response == true`;
    /// `URLLoaderClient::OnReceiveResponse`): the body, a `blob:` URL's
    /// too, streams through `body_pipe` until `Read::Done`. Followed by
    /// [`Self::ResourceComplete`].
    ///
    /// With `collect`, the start of the answer to one that doesn't stream:
    /// its body comes through `body_pipe` (Chromium's network service gives
    /// every body a pipe). The renderer's IO thread
    /// collects the body and hands the thread that asked one
    /// [`Self::ResourceResponse`], as for a body that came whole: no other
    /// thread sees this, or its end (Chromium's `BackgroundURLLoader` reads
    /// a script's or a font's body off the main thread and hands it over in
    /// one task).
    /// @boundary size=legacy-unbounded+pipe; reply=for RendererHostMsg::FetchResource; auth=browser->renderer
    ResourceResponseHead {
        request_id: u64,
        worker: Option<crate::WorkerToken>,
        #[wire_len(legacy_unbounded)]
        head: Box<ResponseHead>,
        body_pipe: ipc::data_pipe::Consumer,
        /// The body is for the renderer's IO thread to collect.
        collect: bool,
    },
    /// End of a streaming `FetchResource` (`URLLoaderClient::OnComplete`):
    /// sent after `body_pipe` is closed, or instead of
    /// [`Self::ResourceResponseHead`] if the load failed before a response;
    /// and of one whose body the IO thread collects (a `FetchResource`'s, a
    /// `FetchResourceSync`'s, a `DedicatedWorkerCreated`'s script's, a
    /// `CreateSharedWorker`'s script's: its `browser_request_id`, the
    /// worker's token).
    /// @boundary size=legacy-unbounded; reply=for RendererHostMsg::FetchResource/FetchResourceSync/DedicatedWorkerCreated and RendererMsg::CreateSharedWorker; auth=browser->renderer
    ResourceComplete {
        request_id: u64,
        worker: Option<crate::WorkerToken>,
        #[wire_len(legacy_unbounded)]
        status: CompletionStatus,
    },
    /// Asynchronous IndexedDB reply or lifecycle event routed directly to the
    /// worker thread when `worker` is `Some`, or to the main thread indexed by
    /// `scope_id` otherwise.
    /// @boundary size=bounded(68MiB); auth=sub-protocol
    IndexedDb {
        worker: Option<crate::WorkerToken>,
        scope_id: u64,
        event: crate::indexed_db::IdbClientEvent,
    },
    /// Answer to `RendererHostMsg::EstimateStorage`, to `worker`'s thread or
    /// the main thread's; none if the browser couldn't tell.
    /// @boundary size=fixed; reply=for RendererHostMsg::EstimateStorage; auth=browser->renderer
    StorageEstimate {
        request_id: u64,
        worker: Option<crate::WorkerToken>,
        estimate: Option<crate::StorageEstimate>,
    },
    /// Asynchronous Blob registry stream reply routed directly to the worker
    /// thread when `worker` is `Some`, or to the renderer main thread otherwise.
    /// @boundary size=legacy-unbounded; auth=sub-protocol
    Blob {
        worker: Option<crate::WorkerToken>,
        #[wire_len(legacy_unbounded)]
        event: crate::blob::BlobClientEvent,
    },
    /// Asynchronous WebSocket lifecycle notification routed directly to the
    /// worker thread when `worker` is `Some`, or to the renderer main thread
    /// otherwise. Inbound payloads stream through the data pipe on `Opened`.
    /// @boundary size=bounded(128KiB+pipe); auth=sub-protocol
    WebSocket {
        worker: Option<crate::WorkerToken>,
        event: crate::websocket::WebSocketClientEvent,
    },
    /// Asynchronous `BroadcastChannel` delivery or local-attachment release,
    /// which the renderer's IO thread gives the threads its channels are on.
    /// @boundary size=bounded(69MiB); auth=sub-protocol
    BroadcastChannel(crate::broadcast_channel::BroadcastChannelEvent),
    /// The answer to `RendererHostMsg::FetchResourceSync` (a renderer main
    /// thread synchronous `XMLHttpRequest`; Blink's `SyncLoadContext`).
    /// Redirects are followed on the browser side so the blocked main thread
    /// never has to round-trip `FollowRedirect`, and are returned in hop order
    /// for DevTools reporting. Routed directly to the main thread's sync reply
    /// waiter rather than queued as a task.
    ///
    /// With a `body_pipe`, the start of the answer: `result` is the
    /// response's head (its body empty), the body comes through the pipe,
    /// and [`Self::ResourceComplete`] follows. The renderer's IO thread
    /// collects the body and hands the waiting main thread this message
    /// whole, without a pipe, as for a body that came whole (Chromium's
    /// `SyncLoadContext` reads a sync load's body pipe on a thread of its
    /// own and wakes the main thread once).
    /// @boundary size=legacy-unbounded+pipe; reply=for RendererHostMsg::FetchResourceSync (sync); auth=browser->renderer
    SyncResourceResponse {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        redirects: Vec<RedirectInfo>,
        /// What the browser found of the document's Content Security
        /// Policy at the redirects it followed (a report-only policy's at
        /// each, and the one that ended the load), told before the call
        /// returns; the latest ones, past the bound.
        violations: crate::content_security_policy::WireCspViolations,
        #[wire_len(legacy_unbounded)]
        result: LoadResult,
        body_pipe: Option<ipc::data_pipe::Consumer>,
    },
    /// The main script of the dedicated worker `worker`
    /// (`DedicatedWorkerCreated`'s), loaded, or why it wasn't (Chromium's
    /// `DedicatedWorkerHost`'s `WorkerScriptFetcher`).
    ///
    /// With a `body_pipe`, the start of the answer: `result` is the
    /// response's head (its body empty), the body comes through the pipe,
    /// and [`Self::ResourceComplete`] follows. The renderer's IO thread
    /// collects the body and hands the worker's thread this message whole,
    /// without a pipe (Chromium's `WorkerMainScriptLoadParams` carries the
    /// head and the body's pipe).
    /// @boundary size=legacy-unbounded+pipe; reply=for RendererHostMsg::DedicatedWorkerCreated; auth=browser->renderer
    DedicatedWorkerScript {
        request_id: u64,
        worker: crate::DedicatedWorkerToken,
        #[wire_len(legacy_unbounded)]
        result: LoadResult,
        body_pipe: Option<ipc::data_pipe::Consumer>,
    },
    /// Launches a classic `SharedWorker` thread inside this renderer process
    /// (Chromium's `blink::mojom::SharedWorkerFactory::CreateSharedWorker`).
    /// Process-level (`local_root: None`).
    /// @boundary size=legacy-unbounded+pipe; reply=RendererHostMsg::SharedWorkerStarted/SharedWorkerScriptFailed; auth=browser->renderer
    CreateSharedWorker(#[wire_len(legacy_unbounded)] Box<SharedWorkerInit>),
    /// Delivers a newly connected client's `MessagePort` end to `worker`,
    /// firing a trusted `connect` `MessageEvent` on its
    /// `SharedWorkerGlobalScope`. Process-level (`local_root: None`).
    SharedWorkerConnect {
        worker: crate::SharedWorkerToken,
        port: crate::PortId,
    },
    /// Terminates `worker` immediately (all owner documents have gone).
    /// Process-level (`local_root: None`).
    TerminateSharedWorker { worker: crate::SharedWorkerToken },
    /// Dispatches a plain trusted `error` `Event` on the `SharedWorker` client
    /// handle `client_id` owned by this local root: its connection failed.
    SharedWorkerError { client_id: u64 },
    /// The `SharedWorker` client handle `client_id` owned by this local
    /// root is connected: the worker runs and has its port (or closed
    /// itself before, its port closed with it, as no `error` says).
    /// Chromium's `SharedWorkerClient::OnConnected`.
    SharedWorkerConnected { client_id: u64 },
    /// What the browser found of the Content Security Policy of the
    /// document whose `SharedWorker` client handle `client_id` made the
    /// worker, at a redirect of the worker's script it follows: a part of
    /// the connection, before how it ended; the renderer tells them as of
    /// the handle's document, and drops them for a handle it no longer
    /// has.
    /// @boundary size=bounded(69MiB); reply=part of RendererHostMsg::ConnectSharedWorker's; auth=browser->renderer
    SharedWorkerContentSecurityPolicyViolations {
        client_id: u64,
        violations: crate::content_security_policy::WireCspViolations,
    },
    /// The answer to `RendererHostMsg::OpenStorageArea` (`StorageArea`'s
    /// binding and its `GetAll`): the frame's area, or none if its
    /// document may have none (an opaque origin's) or the frame has gone.
    /// Not a task of the main thread's: it waits for it alone, every other
    /// task left queued in order (a `[Sync]` call's reply).
    /// @boundary size=bounded(20MiB); reply=for RendererHostMsg::OpenStorageArea (sync); auth=browser->renderer
    StorageAreaOpened {
        request_id: u64,
        area: Option<OpenedStorageArea>,
    },
    /// The answer to `RendererHostMsg::CreateNewWindow` (`[Sync]`
    /// CreateNewWindow`'s `CreateNewWindowStatus` and reply). Not a task,
    /// as `StorageAreaOpened`.
    /// @boundary size=fixed; reply=for RendererHostMsg::CreateNewWindow (sync); auth=browser->renderer
    NewWindowCreated {
        request_id: u64,
        reply: CreateNewWindowReply,
    },
    /// The answer to `RendererHostMsg::RunModalDialog` (the reply of
    /// `[Sync]` `RunModalAlertDialog` and the other two): how the dialog
    /// was closed. Not a task, as `StorageAreaOpened`.
    /// @boundary size=bounded(30KiB); reply=for RendererHostMsg::RunModalDialog (sync); auth=browser->renderer
    ModalDialogClosed {
        request_id: u64,
        reply: JavaScriptDialogReply,
    },
    /// The answer to `RendererHostMsg::GetCookies` (`[Sync]
    /// GetCookiesString`): the `Cookie` string script sees, empty for none.
    /// Not a task: the main thread waits for it alone, as for
    /// `StorageAreaOpened`.
    /// @boundary size=legacy-unbounded; reply=for RendererHostMsg::GetCookies (sync); auth=browser->renderer
    Cookies {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        cookies: String,
    },
    /// The answer to `RendererHostMsg::CookiesEnabled` (`[Sync]
    /// CookiesEnabledFor`). Not a task, as `Cookies`.
    /// @boundary size=fixed; reply=for RendererHostMsg::CookiesEnabled (sync); auth=browser->renderer
    CookiesEnabled { request_id: u64, enabled: bool },
    /// The answer to `RendererHostMsg::GetFontFamily`: the family's faces,
    /// none if it has none the browser could give. Not a task, as
    /// `Cookies`.
    /// @boundary size=legacy-unbounded; reply=for RendererHostMsg::GetFontFamily (sync); auth=browser->renderer
    FontFamily {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        faces: Option<crate::font::FontFamilyFaces>,
    },
    /// The answer to `RendererHostMsg::GetFontFallback`: the families, by
    /// number. Not a task, as `Cookies`.
    /// @boundary size=legacy-unbounded; reply=for RendererHostMsg::GetFontFallback (sync); auth=browser->renderer
    FontFallback {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        families: Vec<u32>,
    },
    /// The answer to `RendererHostMsg::GetFontFiles`: each file asked for,
    /// open to read, in order; none for one the browser couldn't open. Not
    /// a task, as `Cookies`.
    /// @boundary size=legacy-unbounded+files; reply=for RendererHostMsg::GetFontFiles (sync); auth=browser->renderer
    FontFiles {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        files: Vec<Option<ipc::file::ReadOnlyFile>>,
    },
    /// The answer to `RendererHostMsg::GetFontUniqueName`: `(file, index)` of
    /// the matched system face, or none if no indexed face matched. Not a task,
    /// as `Cookies`.
    /// @boundary size=fixed; reply=for RendererHostMsg::GetFontUniqueName (sync); auth=browser->renderer
    FontUniqueName {
        request_id: u64,
        face: Option<(u32, u32)>,
    },
    /// The renderer's request `id` (`RendererHostMsg`'s, numbered from the
    /// renderer's one count) failed for `reason`, in its answer's place:
    /// the browser let it go unanswered, or the channel refused its answer
    /// (`protocol::request::Responder`). Of `worker`'s thread if a worker
    /// waits for it. A sync call's waiter takes it as it takes an answer.
    /// @boundary size=fixed; reply=for any RendererHostMsg request, in its answer's place; auth=browser->renderer
    RequestFailed {
        id: u64,
        worker: Option<crate::WorkerToken>,
        reason: crate::request::RequestFailure,
    },
    /// A change to the `localStorage` area `area`, which this renderer
    /// opened (`StorageAreaObserver::KeyChanged`, `KeyDeleted`,
    /// `AllDeleted`), in the order the browser made them: the value before
    /// (none for `Clear`, or a key that had none), whether it changed
    /// anything, and the URL of the document that made it. `source`: the
    /// renderer's own number for the `Storage` that made it, if this
    /// renderer did (`ChangeStorage`'s, which it has made in its copy
    /// already). `acked_pending`: how many queued mutations from the writing
    /// renderer were coalesced into this event (`1` when uncoalesced or sent
    /// to another renderer).
    /// @boundary size=bounded(48MiB); auth=browser->renderer
    StorageAreaChanged {
        area: u64,
        change: StorageChange,
        old_value: Option<crate::BoundedStorageString>,
        changed: bool,
        url: crate::BoundedUrl,
        source: Option<u64>,
        acked_pending: u32,
    },
    /// The browser refused this renderer's change to the `localStorage`
    /// area `area` (`ChangeStorage`'s): the item would have grown past the
    /// area's quota and allowance (another renderer filled it meanwhile), or
    /// the renderer's pending write queue was full. `key` is `value` in the
    /// browser's area (`StorageAreaObserver::KeyChangeFailed`);
    /// `acked_pending` counts how many coalesced mutations this failure
    /// settles.
    /// @boundary size=bounded(32MiB); auth=browser->renderer
    StorageAreaChangeFailed {
        area: u64,
        key: crate::BoundedStorageString,
        value: Option<crate::BoundedStorageString>,
        acked_pending: u32,
    },
    /// Clears loaded in-memory resource caches (`ImageCache`, `FontResourceCache`)
    /// for `origin` in response to `Clear-Site-Data: "cache"` / `"*"`.
    /// @boundary size=bounded(2MiB); auth=browser->renderer
    ClearMemoryCache { origin: crate::BoundedUrl },
    /// `UpdateVisualProperties`.
    UpdateVisualProperties(VisualProperties),
    /// Instructs an out-of-process descendant local root to stop loading its
    /// local subtree after an ancestor frame called `window.stop()`. Must not
    /// echo `RendererHostMsg::StopLoading` back to the browser.
    StopFrameLoading { frame: crate::LocalFrameToken },
    /// `blink.mojom.Widget::UpdateScreenRects`: where the web view
    /// (`view_screen_rect`) and browser window (`window_screen_rect`) are on
    /// the screen and how big, in CSS px / DIPs, paired with compact display
    /// metrics for `window.screen` when a platform monitor is available.
    UpdateScreenRects {
        view_screen_rect: RectF,
        window_screen_rect: RectF,
        screen_info: Option<ScreenInfo>,
    },
    /// Answer with `VisualStateReady` once a frame showing what the
    /// document has changed so far has gone to Viz (Chromium's
    /// `VisualStateRequest`: whoever in the browser asks, an automation's
    /// capture or a web test's read back). The renderer asks for a
    /// main frame and answers once it has swapped, even with nothing new to
    /// draw: the last commit may not have reached Viz yet.
    /// @boundary size=fixed; reply=RendererHostMsg::VisualStateReady; auth=browser->renderer
    RequestVisualState { request_id: u64 },
    /// With `RendererFlags::web_tests`: once the main thread has no task
    /// and wants no frame (what the input before ran, and the tasks it
    /// left), answer with `IdleFrameReady` once a main frame asked for
    /// then has gone to Viz. A frame that shows what input led to, for the
    /// test harness: its ack's frame may come before tasks the input
    /// queued (a link's `hashchange`), as a main frame is asked for as a
    /// task ends. A renderer without the flag lets the request go
    /// unanswered (the browser hears it failed).
    /// @boundary size=fixed; reply=RendererHostMsg::IdleFrameReady; auth=browser->renderer
    RequestIdleFrame { request_id: u64 },
    /// With `RendererFlags::automation`: WebDriver's work in a frame of the
    /// tab (`frame`, a frame id `WebDriverCommand::SwitchToFrame` gave; the
    /// top-level one if none), answered with `WebDriverReply` (a script
    /// once it settles). Ignored otherwise, so no page can learn of it.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    WebDriver {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        frame: Option<String>,
        #[wire_len(legacy_unbounded)]
        command: WebDriverCommand,
    },
    /// A DevTools session of the browser's for the page (Blink's
    /// `DevToolsAgent::AttachDevToolsSession`): its commands go to the
    /// script engine's inspector (V8's), which answers through
    /// `RendererHostMsg::DevToolsMessage`. Whatever the flags: a window a
    /// person uses has DevTools too. With `state`, the session goes on
    /// where it was in the renderer before (the tab has another: Blink's
    /// `reattach_session_state`), as that one told it.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    DevToolsAttach {
        #[wire_len(legacy_unbounded)]
        session: String,
        state: Option<DevToolsSessionState>,
    },
    /// The browser's `session` has gone.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    DevToolsDetach {
        #[wire_len(legacy_unbounded)]
        session: String,
    },
    /// A DevTools command, as JSON, for the browser's `session`: one the
    /// browser doesn't answer itself (`Runtime.evaluate`...). With
    /// `interrupt`, the renderer takes it while script runs, as soon as it
    /// can (`Debugger.pause`; Chromium's `DevToolsSession::ShouldSendOnIO`);
    /// else once script is done, or paused.
    /// @boundary size=legacy-unbounded; auth=browser->renderer
    DevToolsMessage {
        #[wire_len(legacy_unbounded)]
        session: String,
        #[wire_len(legacy_unbounded)]
        message: String,
        interrupt: bool,
    },
    /// `blink.mojom.Widget::WasHidden`: the tab isn't shown (another tab is
    /// the current one). The compositor asks for no `BeginFrame`s, so there
    /// are no main frames and no animation frame callbacks.
    WasHidden,
    /// `blink.mojom.Widget::WasShown`: the tab is shown again; it draws.
    WasShown,
    /// `blink.mojom.WidgetInputHandler::SetFocus`: the page took (`true`)
    /// or lost the system's focus: its window became the active one or
    /// not, its tab was selected or not, the address field let go of the
    /// keys or took them. The renderer starts without it.
    SetFocus(bool),
    /// `blink.mojom.RemoteFrame::ScrollRectToVisible`: the frame whose
    /// proxy here is `remote`, a child's of this local root, scrolled
    /// something into view, which is at `rect` of its viewport (CSS px)
    /// now. That part of its iframe is scrolled into view here as `params`
    /// say, and on in the frames around (this local root's embedder too).
    ScrollRectToVisible {
        remote: crate::RemoteFrameToken,
        rect: RectF,
        params: gfx::ScrollIntoViewParams,
    },
    /// `blink.mojom.RemoteFrame::UpdateUserActivationState`, for the frames
    /// of this local root: what user input did in a frame of another
    /// renderer's. `Notify`: `frame`'s window is activated (the browser
    /// names each frame around the one the user acted in, and each below it
    /// of its origin). `Consume`: every window under this local root loses
    /// its transient activation.
    UpdateUserActivationState {
        frame: Option<crate::LocalFrameToken>,
        update: UserActivationUpdate,
    },
    /// `content::FrameTree::SetFocusedFrame` / `blink::FocusController::SetFocusedFrame`:
    /// updates how the tab's single authoritative focused frame relates to this
    /// local root's subtree (`Local`, `Remote` ancestor proxy, or `Elsewhere`).
    SetFocusedFrame { target: FocusedFrameTarget },
    /// `blink.mojom.Frame::ClearSelection`: clears user text selection across
    /// every document in this local root because another local root in the same
    /// tab claimed active user selection.
    /// @boundary size=fixed; reply=none; auth=browser->renderer
    ClearSelection,
    /// `blink.mojom.LocalFrame::AdvanceFocus` / `SetInitialFocus`: sequential
    /// focus traversal (`Tab` / `Shift+Tab`) entering this local root from
    /// its parent/browser chrome (`Parent`) or resuming past/before a remote
    /// child (`Child(remote)`). Answered with `RendererHostMsg::DidAdvanceFocus`
    /// or `RendererHostMsg::AdvanceFocusIntoRemote`; `request_id` is its
    /// number among the browser's requests of this renderer, which one of a
    /// local root not here fails (`RequestFailed`). Nothing waits on it: the
    /// browser goes on with the traversal as it hears.
    /// @boundary size=fixed; reply=RendererHostMsg::DidAdvanceFocus/AdvanceFocusIntoRemote; auth=browser->renderer
    AdvanceFocus {
        request_id: u64,
        from: AdvanceFocusFrom,
        reverse: bool,
    },
    /// `blink.mojom.PopupMenuClient`'s `DidAcceptIndices` and `DidCancel`:
    /// the dropdown the renderer asked for (`RendererHostMsg::
    /// ShowPopupMenu` `id`) closed, with its result.
    PopupMenuClosed { id: u64, result: PopupMenuResult },
    /// Asks this local root to perform an exact `paint::hit_test` at `point`
    /// (in its viewport CSS px) because the compositor's `HitTestRegion` had
    /// `HitTestFlags::ASK` set (irregular clip or overlapping local content).
    /// Answered with `RendererHostMsg::HitTestResult`.
    /// @boundary size=fixed; reply=RendererHostMsg::HitTestResult; auth=browser->renderer
    HitTestAt { request_id: u64, point: PointF },
    /// Delivers plain-text clipboard contents in response to a validated
    /// `RendererHostMsg::RequestClipboardPaste { token }`. Answered with
    /// `RendererHostMsg::ClipboardPasteAck { token }` once the `paste` event
    /// and any default text-control insertion finish so the browser's
    /// `InputRouter` can release queued trailing inputs (`keyup`, `Enter`).
    /// @boundary size=bounded; reply=RendererHostMsg::ClipboardPasteAck; auth=browser->renderer
    DeliverClipboardPaste {
        token: ClipboardToken,
        payload: Option<ClipboardPayload>,
    },
    /// Authorizes `frame` to enter fullscreen under browser-assigned monotonic
    /// `generation` (`WebContentsImpl::EnterFullscreenModeForTab` ->
    /// `blink::Fullscreen::DidEnterFullscreen`). `target` names either the
    /// element saved under `request_id` on the requesting frame or the
    /// `<iframe>` owning a fullscreen descendant frame.
    /// @boundary size=fixed; reply=none; auth=browser->renderer
    EnterFullscreen {
        generation: u64,
        frame: crate::LocalFrameToken,
        target: FullscreenEnterTarget,
    },
    /// Rejects a pending `RendererHostMsg::RequestFullscreen` identified by
    /// `request_id` on `frame` (tab hidden, `Permissions-Policy: fullscreen`
    /// denied, or ancestor crashed).
    /// @boundary size=fixed; reply=none; auth=browser->renderer
    FullscreenRejected {
        request_id: u64,
        frame: crate::LocalFrameToken,
    },
    /// Instructs `frame` to exit fullscreen under browser `generation`
    /// (`WebContentsImpl::ExitFullscreenMode`). When `clear_all` is `true`,
    /// every fullscreen element in `frame`'s document is unfullscreened
    /// (browser-initiated exit or descendant teardown); when `false`, only the
    /// topmost fullscreen element is popped.
    /// @boundary size=fixed; reply=none; auth=browser->renderer
    ExitFullscreen {
        request_id: Option<u64>,
        generation: u64,
        frame: crate::LocalFrameToken,
        clear_all: bool,
    },
    /// Answer to `RendererHostMsg::HasStorageAccess` or
    /// `RendererHostMsg::RequestStorageAccess` for `frame`. When
    /// `consume_activation` is true, the renderer consumes transient user
    /// activation on the frame's page before settling the promise.
    /// @boundary size=fixed; reply=for RendererHostMsg::HasStorageAccess/RequestStorageAccess; auth=browser->renderer
    StorageAccessResult {
        request_id: u64,
        frame: crate::LocalFrameToken,
        granted: bool,
        consume_activation: bool,
    },
    /// Answer to `RendererHostMsg::QueryPermission` for `frame`.
    /// @boundary size=fixed; reply=for RendererHostMsg::QueryPermission; auth=browser->renderer
    PermissionStatus {
        request_id: u64,
        frame: crate::LocalFrameToken,
        state: site::PermissionState,
    },
    /// Answer to `RendererHostMsg::WriteClipboardText` for `frame`: whether
    /// the text is on the clipboard.
    /// @boundary size=fixed; reply=for RendererHostMsg::WriteClipboardText; auth=browser->renderer
    ClipboardTextWritten {
        request_id: u64,
        frame: crate::LocalFrameToken,
        written: bool,
    },
    /// Answer to `RendererHostMsg::ReadClipboardText` for `frame`.
    /// @boundary size=bounded; reply=for RendererHostMsg::ReadClipboardText; auth=browser->renderer
    ClipboardText {
        request_id: u64,
        frame: crate::LocalFrameToken,
        result: ClipboardReadResult,
    },
    /// `frame`'s permission `name` may have changed, and is `state` now: what
    /// its document's `PermissionStatus`es of the name say, those that said
    /// another firing `change` (Chromium's `PermissionObserver`). Every frame
    /// a change is of hears it, whether or not its document ever asked.
    /// @boundary size=fixed; reply=none; auth=browser->renderer
    PermissionChanged {
        frame: crate::LocalFrameToken,
        name: site::PermissionName,
        state: site::PermissionState,
    },
    /// Delivers a browser-originated report (such as WebDriver's
    /// `generate_test_report`, or browser-side security reports) to a frame's
    /// or worker's `ReportingObserver`s (Chromium's
    /// `blink.mojom.ReportingObserver::Notify`). When `request_id` is `Some`,
    /// the renderer acknowledges buffering and observer queuing via
    /// `RendererHostMsg::ReportDelivered`.
    /// @boundary size=bounded(24KiB); reply=RendererHostMsg::ReportDelivered; auth=browser->renderer
    DeliverReport {
        request_id: Option<u64>,
        target: crate::reporting::ReportTarget,
        report: crate::reporting::WireDeliveredReport,
    },
    /// Orderly shutdown of the renderer main thread.
    Shutdown,
    /// The tab's next document commits in another renderer (a navigation
    /// to another site): the document this one shows is unloaded, its
    /// `pagehide` and `unload` dispatched, and the renderer shuts down
    /// (Blink's `LocalFrame::Unload` as its frame swaps out, the process
    /// going with its last frame). The browser ends it if it takes long.
    Unload,
    /// The renderer is to crash (`chrome://crash`, which has the renderer
    /// crash itself): only to a renderer in a process of its own, which
    /// ends itself abnormally as soon as it reads this. One that is the
    /// browser's threads can't, and isn't sent it.
    Crash,
}

/// How the tab's authoritative focused frame relates to a local root's
/// subtree (`RendererMsg::SetFocusedFrame`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum FocusedFrameTarget {
    /// The focused frame is this local frame inside the receiving local root.
    Local(crate::LocalFrameToken),
    /// The focused frame is a descendant of this remote child proxy owned by
    /// the receiving local root.
    Remote(crate::RemoteFrameToken),
    /// The focused frame is outside the receiving local root's subtree.
    Elsewhere,
}

/// Which element enters fullscreen in a receiving local frame
/// (`RendererMsg::EnterFullscreen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum FullscreenEnterTarget {
    /// The element saved on the renderer under `request_id` when script called
    /// `Element.requestFullscreen()`.
    PendingRequest { request_id: u64 },
    /// The `<iframe>` element owning child frame `child` (same-process local or
    /// cross-process remote), entered as an ancestor of a descendant fullscreen
    /// frame.
    ChildFrame(crate::FrameToken),
}

/// A `<select>`'s dropdown, as the renderer asks the browser to show it
/// (Blink's `ExternalPopupMenu`, `PopupMenuHelper::ShowPopupMenu`'s
/// arguments): the select's list items and where the select is. The
/// browser draws the list itself, in the select's font size and color.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct PopupMenu {
    /// The select's border box, CSS px of the page's viewport: the list
    /// goes below it, or above.
    pub bounds: RectF,
    pub font_size: f32,
    /// The select's text color.
    pub color: Color,
    #[wire_len(legacy_unbounded)]
    pub items: Vec<MenuItem>,
    /// The item of the option selected now, if any.
    pub selected: Option<u32>,
    /// The select's direction is right to left: the list is aligned to
    /// its right edge.
    pub right_aligned: bool,
}

/// One of a dropdown's items (`blink.mojom.MenuItem`): an option, an
/// optgroup's label, or an `<hr>`'s line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct MenuItem {
    #[wire_len(legacy_unbounded)]
    pub label: String,
    pub kind: MenuItemKind,
    /// An option that can be picked (one disabled, or in a disabled
    /// optgroup, can't).
    pub enabled: bool,
    /// Its `direction` is right to left (`blink.mojom.MenuItem`'s
    /// `text_direction`): its label goes from the right, as a paragraph of
    /// that direction.
    pub rtl: bool,
}

/// `blink.mojom.MenuItem::Type`, the kinds a select's list has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum MenuItemKind {
    Option,
    /// An optgroup's label: the options after it, up to the next group,
    /// are in it.
    Group,
    Separator,
}

/// How a dropdown closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum PopupMenuResult {
    /// The user picked the item at `index`, with a key (Enter, Tab) or
    /// the mouse.
    Accepted { index: u32, by_keyboard: bool },
    /// It closed without a pick: Escape, a wheel, the window or the tab
    /// changing, or a press outside it (`by_press`), which goes on to the
    /// page and doesn't open the same list again (Blink's
    /// `WebViewImpl::HandleMouseDown`).
    Canceled { by_press: bool },
}

/// Where cross-process sequential focus navigation (`RendererMsg::AdvanceFocus`)
/// enters or resumes in a local root (Blink's `FocusController::AdvanceFocus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum AdvanceFocusFrom {
    /// Entering from the browser toolbar or a parent frame: start at the first
    /// focusable element (or last if `reverse`).
    Parent,
    /// Returning from a remote child `<iframe>` represented by this token:
    /// continue immediately after (or before if `reverse`) that `<iframe>`.
    Child(crate::RemoteFrameToken),
}

/// Unconsumed keyboard scroll reported in [`RendererHostMsg::InputEventAck`]
/// so the browser can bubble [`InputEvent::BubbledKeyScroll`] up to the parent
/// local root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct KeyScrollBubble {
    pub key: crate::input::KeyScrollKey,
    pub shift: bool,
}

/// Outcome of a `MouseWheel` or `BubbledScroll` event reported in
/// [`RendererHostMsg::InputEventAck`], driving cross-process scroll bubbling
/// (`CrossProcessFrameConnector::BubbleScrollEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum WheelScrollOutcome {
    /// Fully consumed (scrolled the entire delta, or canceled by a blocking
    /// `wheel` listener's `preventDefault()`): do not bubble to parent.
    Consumed,
    /// Some or all of the scroll delta (CSS px) was not consumed in this local
    /// root and may bubble up to the parent local root.
    Unconsumed { remaining: PointF },
}

impl WheelScrollOutcome {
    /// Converts a remaining CSS-pixel scroll delta into [`Self::Consumed`]
    /// (when effectively zero) or [`Self::Unconsumed`].
    pub fn from_remaining(remaining: PointF) -> Self {
        const EPSILON: f32 = 1e-3;
        let rx = if remaining.x.is_finite() && remaining.x.abs() > EPSILON {
            remaining.x
        } else {
            0.0
        };
        let ry = if remaining.y.is_finite() && remaining.y.abs() > EPSILON {
            remaining.y
        } else {
            0.0
        };
        if rx == 0.0 && ry == 0.0 {
            Self::Consumed
        } else {
            Self::Unconsumed {
                remaining: PointF::new(rx, ry),
            }
        }
    }
}

/// Result of an exact main-thread hit test (`RendererMsg::HitTestAt`) when a
/// compositor hit-test region carried `HitTestFlags::ASK`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum RemoteHitTestResult {
    /// The point landed on local content of the queried frame (for example an
    /// overlapping DOM overlay, a clipped-out corner of a rounded or
    /// `clip-path` iframe, or an `<iframe>`'s border or padding).
    Local,
    /// The point landed inside the content box of the live out-of-process
    /// child `<iframe>` identified by `remote`, at `point` in that child's CSS
    /// pixel space (verified/clamped by the browser against the child's known
    /// viewport bounds).
    Remote {
        remote: crate::RemoteFrameToken,
        point: crate::Unverified<PointF>,
    },
}

/// Blink's `UserActivationUpdateType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum UserActivationUpdate {
    Notify,
    Consume,
}

/// What a renderer's navigation is (`BeginNavigation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum BeginNavigationKind {
    /// To `url` (a link followed, `location`), its entry taking the
    /// current one's place in the session history if `replace`
    /// (`location.replace`; Chromium's `should_replace_current_entry`).
    To {
        url: crate::BoundedUrl,
        replace: bool,
        /// Optional HTTP(S) `POST` body from HTML form submission.
        #[wire_len(legacy_unbounded)]
        post_data: Option<crate::network::PostData>,
        /// A form submitted it, `GET` or `POST` (Chromium's
        /// `BeginNavigationParams::is_form_submission`): the browser asks
        /// it of its initiator's `form-action`. The renderer's say: one
        /// that says no only spares its own document's policies.
        form_submission: bool,
    },
    /// The frame's document loaded again (`location.reload()`), as the
    /// browser's own reload does.
    Reload,
}

/// What the browser made of a new window script asked for
/// (`RendererHostMsg::CreateNewWindow`; content's `CreateNewWindowStatus`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum CreateNewWindowReply {
    /// None opens (`kBlocked`): the popup blocker's (no user activation),
    /// or an embedder that opens no tabs. `window.open` returns null.
    Blocked,
    /// It opened in a browsing context group of its own, its navigation
    /// the browser's (`kIgnore`: `noopener`, `noreferrer`, or a cross-site
    /// iframe whose initial site violates the current process lock).
    /// `window.open` returns null.
    Ignored,
    /// It opened in this renderer (`kSuccess`): the renderer makes its
    /// page, local root widget and initial `about:blank` synchronously
    /// (content's `CreateWebView` after the reply, without a separate
    /// `CreateLocalRoot`), using `initial_loader` for subresources,
    /// cookies and blob URLs until the first `CommitNavigation`.
    Created {
        page: crate::PageToken,
        local_root: crate::LocalFrameToken,
        devtools_frame_token: crate::DevToolsFrameToken,
        frame_sink_id: crate::viz::FrameSinkId,
        visual_properties: VisualProperties,
        hidden: bool,
        focused: bool,
        initial_loader: u64,
    },
}

/// A dialog script opens (`RendererHostMsg::RunModalDialog`): what it says,
/// and which of the three it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct JavaScriptDialog {
    pub message: crate::BoundedDialogText,
    pub kind: JavaScriptDialogType,
}

/// Which dialog script opens (content's `JavaScriptDialogType`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum JavaScriptDialogType {
    /// `alert()`: told, not asked.
    Alert,
    /// `confirm()`: OK or Cancel.
    Confirm,
    /// `prompt()`: text to enter, `default_value` to begin with.
    Prompt {
        default_value: crate::BoundedDialogText,
    },
}

/// How a dialog script opened was closed (`RendererMsg::ModalDialogClosed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum JavaScriptDialogReply {
    /// Cancel, or it was closed with no answer (the tab was closed, it
    /// navigated away), or it wasn't shown at all: `confirm()` returns
    /// false, `prompt()` null.
    Canceled,
    /// OK, with what the user entered in `prompt()`'s (empty of the others').
    Accepted {
        user_input: crate::BoundedDialogText,
    },
}

/// `WindowOpenDisposition`: where a followed link opens, out of its tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum WindowOpenDisposition {
    /// A new tab, shown.
    NewForegroundTab,
    /// A new tab, behind the one shown.
    NewBackgroundTab,
}

/// Viz and the browser -> the renderer's compositor thread. Chromium binds
/// these interfaces' pipes on the compositor thread, so they reach it while
/// the main thread is busy: `viz.mojom.CompositorFrameSinkClient` (here) and
/// `blink.mojom.WidgetInputHandler` (here). One channel carries both.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum CompositorMsg {
    /// Viz has put the pixels of the shared image `mailbox` on the GPU and
    /// holds their buffer no more (the client's `CreateSharedImage`): the
    /// compositor draws another tile into it.
    SharedImagePixelsReturned { mailbox: crate::viz::Mailbox },
    /// `CompositorFrameSinkClient::OnBeginFrame`: a frame is due, if the
    /// renderer asked for one. The compositor answers through its frame
    /// sink, with a frame or `DidNotProduceFrame`, after starting a main
    /// frame if the main thread wants one.
    BeginFrame(BeginFrameArgs),
    /// `WidgetInputHandler::DispatchEvent`. The compositor handles what it
    /// can and hands the rest to the main thread; either way the renderer
    /// answers with `RendererHostMsg::InputEventAck`.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::InputEventAck; auth=browser->renderer
    HandleInputEvent(#[wire_len(legacy_unbounded)] InputEvent),
    /// The GPU the compositor's tiles were put on (`SharedImageInterface`)
    /// was lost and Viz has a new one: every shared image made before is
    /// gone, and the compositor makes new ones (cc's
    /// `DidLoseLayerTreeFrameSink`, as the GPU channel reports it to the
    /// renderer). Viz tells it as it tells the sink's client anything.
    /// Routed to no local root, it is every local root's: a GPU process was
    /// started in place of one gone, and every frame sink went with it.
    ContextLost,
    /// The pictures the local root's videos show since the frame Viz just
    /// drew. The one of these the compositor thread doesn't take: whoever
    /// posts it to the thread hands it to the videos' players instead, so
    /// that they hear of it while the thread is busy.
    /// @boundary size=bounded(21KiB)
    VideoFramesShown(crate::viz::VideoFramesShown),
}

/// What Viz told a sink's client, as the sink's compositor takes it.
impl From<crate::viz::CompositorFrameSinkClientMsg> for CompositorMsg {
    fn from(msg: crate::viz::CompositorFrameSinkClientMsg) -> Self {
        use crate::viz::CompositorFrameSinkClientMsg as Client;
        match msg {
            Client::OnBeginFrame(args) => Self::BeginFrame(args),
            Client::SharedImagePixelsReturned(mailbox) => {
                Self::SharedImagePixelsReturned { mailbox }
            }
            Client::ContextLost => Self::ContextLost,
            Client::VideoFramesShown(shown) => Self::VideoFramesShown(shown),
        }
    }
}

/// `ui::mojom::CursorType`: what the pointer looks like, as CSS `cursor`
/// asks (Blink's `EventHandler::SelectCursor`), but for custom images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum CursorType {
    /// The arrow (Chromium's name for it): `default`.
    Pointer,
    Cross,
    /// The pointing hand: `pointer`, and over a link.
    Hand,
    /// `text`, and over text that can be selected.
    IBeam,
    Wait,
    Help,
    EastResize,
    NorthResize,
    NorthEastResize,
    NorthWestResize,
    SouthResize,
    SouthEastResize,
    SouthWestResize,
    WestResize,
    NorthSouthResize,
    EastWestResize,
    NorthEastSouthWestResize,
    NorthWestSouthEastResize,
    ColumnResize,
    RowResize,
    /// `move` and `all-scroll`.
    Move,
    VerticalText,
    Cell,
    ContextMenu,
    Alias,
    Progress,
    NoDrop,
    Copy,
    /// No pointer shown.
    None,
    NotAllowed,
    ZoomIn,
    ZoomOut,
    Grab,
    Grabbing,
}

/// The navigation id a document the renderer committed itself (a child
/// frame's `javascript:` `src`'s) is told by (`DidCommitNavigation`): none
/// of the browser's, which count from 1.
pub const RENDERER_COMMIT: u64 = 0;

/// Renderer -> Browser (`content.mojom.FrameHost`, `blink.mojom.WidgetHost`).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum RendererHostMsg {
    /// Renderer main thread finished initialising (V8 is up).
    RendererReady,
    /// `DidCommitNavigation`: frame `frame` shows the document of the
    /// browser's navigation `navigation_id` (`CommitNavigation`'s), at
    /// `url` (a failed one's, for an error page), or of its own
    /// (`RENDERER_COMMIT`).
    /// @boundary size=bounded(2MiB); reply=for RendererMsg::CommitNavigation; retain=frame-tree; auth=frame-owner
    DidCommitNavigation {
        frame: crate::LocalFrameToken,
        navigation_id: u64,
        url: crate::BoundedUrl,
    },
    /// `DidCommitSameDocumentNavigation`: the document frame `frame` shows
    /// navigated within itself, without loading anything (to a fragment: a
    /// link, `location.hash`; `history.pushState`); its URL is now `url`.
    /// `replace`: the session history's current entry takes it, rather
    /// than a new one (`location.replace("#x")`, the same URL again,
    /// `replaceState`). `state`: the entry's (`None` is `null`).
    /// `navigation_id`: the browser's history traversal it was
    /// (`CommitSameDocumentNavigation`), if it was one. A child frame's
    /// isn't in the session history: the browser has its URL. One neither
    /// `replace` nor a traversal is a new entry the renderer counted
    /// itself, which the browser counts too (`entries_heard`).
    /// @boundary size=legacy-unbounded; retain=session-history; auth=frame-owner
    DidCommitSameDocumentNavigation {
        frame: crate::LocalFrameToken,
        url: crate::BoundedUrl,
        replace: bool,
        state: Option<crate::BoundedHistoryState>,
        #[wire_len(legacy_unbounded)]
        blobs: crate::BoundedHistoryBlobs,
        /// Browser-internal handoff token assigned on the IO thread after
        /// resolving `blobs`; renderers must always leave this `None`.
        resolved_blobs_token: Option<u64>,
        navigation_id: Option<u64>,
    },
    /// `DidOpenDocumentInputStream`: script opened the document frame
    /// `frame` shows (`document.open()`, or a `document.write()` that
    /// opens it). Its URL is now `url`, that of the document whose script
    /// opened it, which is of its origin (none: as it was, its own script
    /// opened it); the session history's current entry takes it. What the
    /// frame's documents asked the browser to load and hasn't committed
    /// stops, as the user's stop does.
    /// @boundary size=bounded(2MiB); retain=session-history; auth=frame-owner
    DidOpenDocumentInputStream {
        frame: crate::LocalFrameToken,
        url: Option<crate::BoundedUrl>,
    },
    /// The renderer shows another document than the one the browser's
    /// `CommitSameDocumentNavigation` was for: the browser loads the entry
    /// instead.
    SameDocumentNavigationFailed { navigation_id: u64 },
    /// `FrameHost::GoToEntryAtOffset`: `history.go(offset)` (and `back`,
    /// `forward`) of `frame`'s document's `History`, within range as the
    /// renderer knew it. A frame sandboxed without `allow-top-navigation`
    /// goes only where the frames that change are it and those below it.
    GoToEntryAtOffset {
        frame: crate::LocalFrameToken,
        offset: i32,
        /// Whether the initiating frame's window had transient user activation
        /// (`Sec-Fetch-User`).
        has_user_activation: bool,
    },
    /// Coalesced acknowledgment that the renderer main thread has processed
    /// every browser-to-renderer frame lifecycle retirement (`SwapLocalToRemote`,
    /// `SwapRemoteToLocal`, `DeleteRemoteFrame`, `DestroyLocalRoot`,
    /// `RetireFrameEpoch`) up through the given monotonic epoch. Process-level
    /// (`local_root: None`), delivered to every tab sharing this renderer.
    AckFrameLifecycleEpoch(u64),
    /// `NavigationClient`'s `NotifyNavigationCancellationWindowEnded`: the
    /// task that asked for the renderer's navigations `ids`
    /// (`BeginNavigation`'s) is over, and what it asked of the browser
    /// before them has gone (the loads, the blob URLs it revoked): the
    /// browser may commit them now, which it holds till then (Chromium's
    /// `RendererCancellationThrottle`), so that one the same task replaced
    /// never commits. The renderer's, of no local root (the one that asked
    /// may have gone since): every tab hears it, and finds the navigations
    /// by the renderer and their numbers.
    /// @boundary size=legacy-unbounded; auth=renderer-scope
    NavigationCancellationWindowEnded {
        #[wire_len(legacy_unbounded)]
        ids: Vec<u64>,
    },
    /// An end of a message pipe leaves this renderer process for the first
    /// time, in the message this renderer sends next: `port` is that end,
    /// in transit; `peer` the end that stays, whose messages come here
    /// from now on. Both ids are this renderer's to draw, new to the
    /// router (one it knows already ends the renderer). The port router's,
    /// on the IO thread.
    ExportPort {
        port: crate::PortId,
        peer: crate::PortId,
    },
    /// `message`, posted through the port whose end here is `from`, for
    /// the port it is entangled with, wherever that is. The port router's.
    /// @boundary size=bounded(66MiB); retain=port-router; auth=port-owner
    PostPortMessage {
        from: crate::PortId,
        message: TransferableMessage,
    },
    /// The port whose end here is `port` leaves this renderer again, in
    /// the message it sends next: the router is to send it no more
    /// (`PortReleased` answers, after whatever it had sent).
    ReleasePort { port: crate::PortId },
    /// The answer to `PortLane` with no lane and this `serial`: whatever
    /// this renderer posts through `port` after this goes in no lane.
    PortLaneLeft {
        port: crate::PortId,
        browser_request_id: u64,
    },
    /// What `PortReleased` asks for, one at a time: one of `port`'s
    /// messages that reached this renderer and no script took, in order.
    /// They wait in the router, before any that came since, for the
    /// renderer the port goes to. As many as there are; one message
    /// holds one, which may be as long as a message may.
    /// @boundary size=bounded(66MiB); reply=part of RendererMsg::PortReleased's; retain=port-router; auth=port-owner
    PortReleaseMessage {
        port: crate::PortId,
        message: TransferableMessage,
    },
    /// The answer to `PortReleased`, after its `PortReleaseMessage`s:
    /// `port`'s messages are all given back.
    /// @boundary size=fixed; reply=for RendererMsg::PortReleased; auth=port-owner
    PortReleaseDone { port: crate::PortId },
    /// The port whose end here is `port` is closed (`close()`, collected,
    /// its document gone): the port it is entangled with is told.
    ClosePort { port: crate::PortId },
    /// Coalesced acknowledgement of `RendererMsg::PortClosed` retirement
    /// epochs up to `.0` after the main thread and every active worker thread
    /// have completed any in-flight task that could still reference retired
    /// port IDs. Routed to the browser UI thread so it orders strictly behind
    /// earlier `RouteMessageEvent` and `ConnectSharedWorker` handoffs.
    AckPortEpoch(u64),
    /// `FrameHost::DidChangeOpener` with no opener: script in main frame
    /// `frame` set its window's `opener` to null. The browser forgets who
    /// opened the tab and tells the renderers that have its proxy.
    DidChangeOpener { frame: crate::LocalFrameToken },
    /// `RemoteMainFrameHost::RouteCloseEvent`: script closed the window of
    /// another process whose proxy here is `target`, a main frame's, which
    /// it found it may close. The browser closes that tab if the sender is
    /// of its browsing instance.
    RouteCloseEvent { target: crate::RemoteFrameToken },
    /// `RemoteMainFrameHost::FocusPage`: script that opened the window of
    /// another process whose proxy here is `target`, a main frame's,
    /// called its `focus()`. The browser brings that tab to the front if
    /// the sender is of its browsing instance.
    FocusPage { target: crate::RemoteFrameToken },
    /// `RemoteFrameHost::DidFocusFrame`: script called `focus()` on the
    /// window of another process whose proxy here is `target`. If it is a
    /// frame of the sender's tab (a child frame, `parent`, `top`), the
    /// browser makes it the focused frame of the tree and tells every
    /// renderer of the tree, the sender too, which has changed nothing of
    /// its own; a window of another tab isn't this tree's to focus.
    DidFocusRemoteFrame { target: crate::RemoteFrameToken },
    /// `FrameHost::DidChangeName`: script in `frame` set its browsing
    /// context's name (`window.name`), which the browser keeps for its
    /// next documents, in this renderer or another
    /// (`FrameReplicationState::name`).
    /// @boundary size=bounded(64KiB); retain=frame-tree; auth=frame-owner
    DidChangeName {
        frame: crate::LocalFrameToken,
        name: crate::BoundedFrameName,
    },
    /// `FrameHost::UpdateState`: `frame` updated its item's scroll restoration
    /// mode (`history.scrollRestoration`) and/or persisted viewport scroll
    /// offset (`PageState`) in the current entry. `scroll_offset` is `None`
    /// when the frame is not yet ready to report an offset (e.g. before first
    /// layout or while history scroll restoration is still pending), avoiding
    /// overwriting a stored offset with `(0, 0)`.
    /// @boundary size=bounded(fixed); retain=history; auth=frame-owner
    UpdateState {
        frame: crate::LocalFrameToken,
        manual_scroll_restoration: bool,
        scroll_offset: Option<crate::Unverified<gfx::PointF>>,
    },
    /// `blink.mojom.LocalFrameHost::Stop`: script called `window.stop()` on
    /// `frame`, requesting that non-traversal pending navigations and active
    /// document body loads in `frame`'s subtree be stopped (and that any
    /// out-of-process descendant local roots stop their own local subtrees).
    StopLoading { frame: crate::LocalFrameToken },
    /// `FrameHost::BeginNavigation`: a frame of the page is to have
    /// another document, as script or a link in frame `initiator` asked
    /// (HTML's source document's; `frame` itself for a reload). The
    /// browser decides whether, loads it and has the frame commit it; `id`
    /// is the renderer's own number for the request. `devtools_initiator`:
    /// who asked, as DevTools' `Network.Initiator` (JSON), while DevTools
    /// has `Network` on in the renderer (`BeginNavigationParams::
    /// devtools_initiator`); the browser tells DevTools of the request.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::CommitNavigation/NavigationDropped; retain=nav-request; auth=frame-owner
    BeginNavigation {
        frame: crate::FrameToken,
        initiator: crate::LocalFrameToken,
        id: u64,
        #[wire_len(legacy_unbounded)]
        kind: BeginNavigationKind,
        #[wire_len(legacy_unbounded)]
        devtools_initiator: Option<String>,
        /// A new child frame's first navigation, by its iframe, while its
        /// parent's document back or forward loaded is loading (Blink's
        /// `is_history_navigation_in_new_child_frame`): the browser loads
        /// what the session history has for the frame there, if it has
        /// any, instead.
        history_in_new_child_frame: bool,
        /// How the renderer has it use the HTTP cache (Blink's, Chromium's
        /// `BeginNavigationParams::load_flags`): a child frame's by its
        /// parent's document's load (past the cache in a reload that
        /// bypasses it, stale or not back or forward), until that one's
        /// `load`. The browser adds its own by the kind of navigation
        /// (Chromium takes these cache flags of the renderer's,
        /// `kAllowedBeginParamsLoadFlags`: they only touch the frame's own
        /// entries).
        load_flags: crate::network::LoadFlags,
        /// Whether the initiating frame's window had transient user activation
        /// (`BeginNavigationParams::has_user_gesture` / `Sec-Fetch-User`).
        has_user_activation: bool,
        /// Request-level referrer policy override (e.g. element
        /// `referrerpolicy` or `no-referrer` for `rel="noreferrer"`);
        /// [`ReferrerPolicy::Default`] inherits the initiator's policy container.
        referrer_policy: crate::network::ReferrerPolicy,
    },
    /// `FrameHost::OpenURL`: a link followed to a new tab, which the
    /// browser decides whether to open, as frame `initiator` asked (its
    /// document's origin the new tab's navigation's initiator, as
    /// `OpenURLParams::initiator_origin`, by the browser's frame tree).
    /// `new_window`: a new window the page opens (a target no frame has;
    /// `FrameHost::CreateNewWindow`), which a frame sandboxed without
    /// `allow-popups` may not and whose sandbox goes to it; else one the
    /// user's keys asked for, of no sandbox.
    /// @boundary size=bounded(2MiB); auth=frame-owner
    OpenUrl {
        initiator: crate::LocalFrameToken,
        url: crate::BoundedUrl,
        disposition: WindowOpenDisposition,
        new_window: bool,
        /// Whether the initiating frame's window had transient user activation
        /// (`OpenURLParams::user_gesture` / `Sec-Fetch-User`).
        has_user_activation: bool,
        /// Request-level referrer policy override; [`ReferrerPolicy::Default`]
        /// inherits the initiator's policy container.
        referrer_policy: crate::network::ReferrerPolicy,
        /// Whether the navigation suppresses the referrer (`rel="noreferrer"`).
        noreferrer: bool,
    },
    /// `FrameHost::CreateNewWindow` (`[Sync]`): script in frame `opener`
    /// opens a new window (`window.open` with a target no window has),
    /// named `name`, to navigate to `url` (empty: it stays at its initial
    /// `about:blank`). `user_gesture`: `opener`'s window had transient
    /// activation, which the renderer consumes if the window opens (Blink's
    /// `consumes_user_activation`); without one the popup blocker blocks
    /// it. `noopener` (`noreferrer` too, which the renderer folds into it:
    /// no navigation sends a referrer): it opens in a browsing context
    /// group of its own, the browser navigating it. The browser answers
    /// `RendererMsg::NewWindowCreated` with the same `request_id`, which
    /// the main thread waits for; before it, the embedder has the new tab
    /// (`ShowCreatedWindow`). A frame sandboxed without `allow-popups` may
    /// not ask.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::NewWindowCreated (sync); retain=popup-blocker; auth=frame-owner
    CreateNewWindow {
        request_id: u64,
        opener: crate::LocalFrameToken,
        url: crate::BoundedUrl,
        name: crate::BoundedFrameName,
        user_gesture: bool,
        noopener: bool,
        /// Whether the window-open request suppresses the referrer
        /// (`noreferrer` feature or `rel="noreferrer"`).
        noreferrer: bool,
        /// Request-level referrer policy override; [`ReferrerPolicy::Default`]
        /// inherits the opener's policy container.
        referrer_policy: crate::network::ReferrerPolicy,
        /// Optional HTTP(S) `POST` body when a `<form method="post">` targets
        /// a new window (carried even when `noopener == false` because the
        /// browser may force `noopener` on process-lock or COOP mismatch).
        #[wire_len(legacy_unbounded)]
        post_data: Option<crate::network::PostData>,
        /// A form submitted it, as `BeginNavigationKind::To`'s (Chromium's
        /// `CreateNewWindowParams::is_form_submission`): the browser asks
        /// the navigation it makes of the opener's `form-action`.
        form_submission: bool,
    },
    /// `LocalFrameHost::RunModalAlertDialog`, `RunModalConfirmDialog` and
    /// `RunModalPromptDialog` (`[Sync]`): script in `frame` opened `dialog`.
    /// The browser answers `RendererMsg::ModalDialogClosed` with the same
    /// `request_id`, which the main thread waits for, once the user closed
    /// it, or at once if it shows none (or an `alert()` later). A frame
    /// sandboxed without `allow-modals` may not ask.
    /// @boundary size=bounded(60KiB); reply=RendererMsg::ModalDialogClosed (sync); retain=javascript-dialog; auth=frame-owner
    RunModalDialog {
        request_id: u64,
        frame: crate::LocalFrameToken,
        dialog: JavaScriptDialog,
    },
    /// `LocalMainFrameHost::ClosePage`: script called `window.close()` on a
    /// script-closable top-level window. Routed by `local_root` to the tab
    /// to close.
    RequestClose,
    /// The window that opened this tab's, a frame of this renderer too,
    /// called its `focus()` (Blink's `ChromeClient::Focus` of a local main
    /// frame's page): the browser brings the tab to the front.
    RequestFocus,
    /// `FrameHost::CreateChildFrame`: the renderer made child frame `frame`
    /// of `parent` (an iframe inserted), at once and on its own, as script
    /// reads its window next. The browser's frame tree takes it. `name`:
    /// its iframe's `name` then (its name from now on; empty without one);
    /// `created_by_script`: script running inserted it (not the parser).
    /// What its place in the session history goes by comes of them.
    /// @boundary size=bounded; retain=frame-tree; auth=frame-owner
    DidCreateChildFrame {
        parent: crate::LocalFrameToken,
        frame: crate::LocalFrameToken,
        name: crate::BoundedFrameName,
        created_by_script: bool,
        /// Its iframe's `sandbox` flags then (Chromium's `FramePolicy` of
        /// `CreateChildFrame`): what its documents are sandboxed by, with
        /// its parent's.
        sandbox: crate::sandbox::SandboxFlags,
        /// Its iframe's parsed `<iframe allow>` container policy then
        /// (Chromium's `FramePolicy::container_policy`), bounded and validated
        /// by the browser (`BadMessageReason::InvalidFramePolicy` on violation).
        container_policy: crate::permissions_policy::WireContainerPolicy,
    },
    /// `FrameHost::DidChangeFramePolicy`: child frame `frame`'s iframe's
    /// `sandbox` flags and parsed `<iframe allow>` container policy are now
    /// `sandbox` and `container_policy`; the browser keeps them for the
    /// frame's next navigation (HTML: a change counts from then on). A
    /// frame not in the browser's tree or an invalid container policy is a
    /// bad message.
    /// @boundary size=bounded; retain=frame-tree; auth=frame-owner
    DidChangeFramePolicy {
        frame: crate::FrameToken,
        sandbox: crate::sandbox::SandboxFlags,
        container_policy: crate::permissions_policy::WireContainerPolicy,
    },
    /// `PolicyContainerHost::SetReferrerPolicy`: `frame`'s active document
    /// applied a `<meta name="referrer">` element; the browser updates the
    /// frame's policy container and current loader params so subsequent
    /// navigations, `blob:` URLs, and workers inherit `policy`. A frame this
    /// renderer does not own is a bad message.
    DidUpdateReferrerPolicy {
        frame: crate::LocalFrameToken,
        policy: crate::network::ReferrerPolicy,
    },
    /// `PolicyContainerHost::AddContentSecurityPolicies`: `frame`'s active
    /// document's `<meta>` gave it `policies`, which it enforces from now
    /// on; the browser adds them to the frame's policy container and its
    /// loader's, for the documents and workers that inherit them. A frame
    /// this renderer does not own, and a text that is more than one
    /// policy's, is a bad message.
    /// @boundary size=bounded(2MiB); retain=frame-tree; auth=frame-owner
    DidAddContentSecurityPolicies {
        frame: crate::LocalFrameToken,
        policies: crate::content_security_policy::WireMetaContentSecurityPolicies,
    },
    /// `FrameHost::DidChangeSrcDoc`: child frame `frame`'s iframe's `srcdoc`
    /// is `srcdoc` now (empty without one), as the frame was made and as
    /// the attribute changes: the browser keeps it, for the frame's
    /// `about:srcdoc` documents to commit.
    /// @boundary size=bounded(16MiB); retain=frame-tree; auth=frame-owner
    DidChangeSrcDoc {
        frame: crate::FrameToken,
        srcdoc: crate::BoundedSrcdoc,
    },
    /// `postMessage` to a window of another process, for the browser to
    /// route (Chromium's `RemoteFrameHost::RouteMessageEvent`): `source` is
    /// the poster's frame in this renderer (none if it has no browsing
    /// context any more), `source_origin` its origin as it posted, `target`
    /// this renderer's proxy of the frame it is for, `target_origin` the
    /// origin it is for (none: any). Sent in a task after the script that
    /// posted (Blink's `RemoteDOMWindow::SchedulePostMessage`). An origin
    /// is as long as a URL may be at most: no document is of a longer
    /// one, so a message for one is for no window.
    /// @boundary size=bounded(70MiB); auth=frame-owner
    RouteMessageEvent {
        source: Option<crate::LocalFrameToken>,
        source_origin: crate::Unverified<crate::BoundedUrl>,
        target: crate::RemoteFrameToken,
        target_origin: Option<crate::BoundedUrl>,
        message: TransferableMessage,
    },
    /// `FrameHost::Detach`: child frame `frame` has gone, and the frames in
    /// it with it: its iframe was removed, or the document it was in was
    /// navigated from (once for each frame that document had). The only
    /// way the browser's frame tree loses a frame, but for a renderer that
    /// has gone.
    DidDetachFrame { frame: crate::FrameToken },
    /// `WidgetHost::SetCursor`: what the pointer looks like over the page.
    SetCursor(CursorType),
    /// `ChromeClient::OpenPopupMenu` with an `ExternalPopupMenu`: a
    /// collapsed select's list, which the browser shows over the page
    /// until it is closed (`RendererMsg::PopupMenuClosed`) or hidden. A
    /// new one replaces the one shown. `id` is the request's number.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::PopupMenuClosed; retain=popup-menu; auth=renderer-scope
    ShowPopupMenu {
        id: u64,
        #[wire_len(legacy_unbounded)]
        menu: crate::Unverified<PopupMenu>,
    },
    /// The select whose list is shown went away (lost the focus, was
    /// removed, its document went), or its list closed on a press outside
    /// it: the browser closes the list, and sends no result.
    HidePopupMenu,
    /// `LocalFrameHost::TakeFocus` (`WebContentsDelegate::TakeFocus`): Tab
    /// went past the page's last focusable element (Shift+Tab, `reverse`,
    /// past its first): the browser takes the focus back.
    TakeFocus { reverse: bool },
    /// `LocalFrameHost::DidFocusFrame`: a local frame inside this local root
    /// took focus (from an uncanceled `mousedown`, `element.focus()`,
    /// `window.focus()`, `autofocus`, or selection focusing an editing host).
    DidFocusFrame { frame: crate::LocalFrameToken },
    /// Parent frame focused a remote `<iframe>` element (`iframe.focus()` or
    /// clicking its border): asks the browser to move the tab's focused frame
    /// to the remote child represented by `target`.
    FocusRemoteFrame { target: crate::RemoteFrameToken },
    /// Sequential focus traversal (`Tab` / `Shift+Tab`) reached a visible
    /// remote `<iframe>` element (`blink.mojom.RemoteFrameHost::AdvanceFocus`).
    /// `request_id` is `Some` when continuing a browser-driven `AdvanceFocus`,
    /// or `None` when initiated locally by `InputEvent::Key(Tab)`.
    /// @boundary size=fixed; reply=for RendererMsg::AdvanceFocus; auth=frame-owner
    AdvanceFocusIntoRemote {
        request_id: Option<u64>,
        remote: crate::RemoteFrameToken,
        reverse: bool,
    },
    /// Response to [`RendererMsg::AdvanceFocus`]: `landed == true` when focus
    /// landed on a local element (following `DidFocusFrame`), or `false` when
    /// traversal ran off the end of this local root.
    /// @boundary size=fixed; reply=for RendererMsg::AdvanceFocus; auth=renderer-scope
    DidAdvanceFocus { request_id: u64, landed: bool },
    /// `HandleInputEvent`'s callback: the renderer has handled an input
    /// event. What it sent because of the event (a same-document
    /// navigation, a link to open) came before. `frame_token` is the first
    /// frame that shows what the event did, sent before this ack; `None`
    /// if the event changed nothing to draw (or was dropped, aimed at a
    /// document no longer shown). Unlike Chromium's ack, which comes as
    /// soon as the event is handled, this one waits for that frame, so a
    /// caller knows which frame to look at.
    InputEventAck {
        frame_token: Option<u64>,
        wheel_outcome: Option<WheelScrollOutcome>,
        key_scroll: Option<KeyScrollBubble>,
    },
    /// `LocalFrameHost::ScrollRectToVisibleInParentFrame`: this local root
    /// scrolled something into view, which is at `rect` of its viewport
    /// (CSS px) now; the frame that embeds it, in another renderer, is to
    /// scroll that part of its iframe into view as `params` say (script's
    /// `scrollIntoView`, `focus()`, an automated click's scroll). The
    /// browser passes it on.
    ScrollRectToVisibleInParent {
        rect: crate::Unverified<RectF>,
        params: gfx::ScrollIntoViewParams,
    },
    /// `LocalFrameHost::UpdateUserActivationState`: user input activated
    /// `frame` (`Notify`: HTML's activation notification steps, which reach
    /// the frames around it, some in other renderers), or script in it
    /// consumed the page's activation (`Consume`: every window of the page
    /// loses its transient activation). The browser passes it on to the other
    /// renderers of the frame tree, and keeps which frames were activated.
    /// @boundary size=fixed; reply=none; retain=frame-tree; auth=renderer-frame
    UpdateUserActivationState {
        frame: crate::LocalFrameToken,
        update: UserActivationUpdate,
    },
    /// Requests browser authorization to enter fullscreen on behalf of local
    /// `frame` (`blink.mojom.LocalFrameHost::EnterFullscreen`). Answered with
    /// `RendererMsg::EnterFullscreen` or `RendererMsg::FullscreenRejected`.
    /// @boundary size=fixed; reply=RendererMsg::EnterFullscreen/FullscreenRejected; retain=frame-tree; auth=renderer-frame
    RequestFullscreen {
        request_id: u64,
        frame: crate::LocalFrameToken,
    },
    /// Requests browser-coordinated exit from fullscreen initiated by
    /// `Document.exitFullscreen()` in local `frame`
    /// (`blink.mojom.LocalFrameHost::ExitFullscreen`). `exits_document` is
    /// `true` when popping the topmost fullscreen element leaves `frame`'s
    /// active document without any remaining fullscreen elements.
    /// @boundary size=fixed; reply=RendererMsg::ExitFullscreen; retain=frame-tree; auth=renderer-frame
    ExitFullscreen {
        request_id: u64,
        frame: crate::LocalFrameToken,
        exits_document: bool,
    },
    /// Notifies the browser that local `frame`'s active document no longer has
    /// any fullscreen elements (e.g., element disconnected/adopted, failed
    /// async recheck after browser grant, or ancestor pop emptied the stack)
    /// under browser `generation`. Stale generations are ignored by the browser.
    /// @boundary size=fixed; reply=none; retain=frame-tree; auth=renderer-frame
    DidExitFullscreenLocal {
        frame: crate::LocalFrameToken,
        generation: u64,
    },
    /// Queries whether `frame`'s active document currently has Storage Access
    /// (`Document.prototype.hasStorageAccess()`). Answered with
    /// `RendererMsg::StorageAccessResult`.
    /// @boundary size=fixed; reply=RendererMsg::StorageAccessResult; retain=frame-tree; auth=renderer-frame
    HasStorageAccess {
        request_id: u64,
        frame: crate::LocalFrameToken,
    },
    /// Requests unpartitioned cookie Storage Access on behalf of `frame`'s
    /// active document (`Document.prototype.requestStorageAccess()`). Answered
    /// with `RendererMsg::StorageAccessResult`.
    /// @boundary size=fixed; reply=RendererMsg::StorageAccessResult; retain=frame-tree; auth=renderer-frame
    RequestStorageAccess {
        request_id: u64,
        frame: crate::LocalFrameToken,
        has_user_activation: bool,
    },
    /// Asks for the state of `frame`'s permission `name`
    /// (`navigator.permissions.query()`, and what a feature that needs it
    /// asks first). Answered with `RendererMsg::PermissionStatus`.
    /// @boundary size=fixed; reply=RendererMsg::PermissionStatus; retain=none; auth=renderer-frame
    QueryPermission {
        request_id: u64,
        frame: crate::LocalFrameToken,
        name: site::PermissionName,
    },
    /// @boundary size=bounded(12KiB); retain=frame-tree; auth=renderer-scope
    UpdateTitle(crate::BoundedTitle),
    /// A subresource load (Blink's `ResourceFetcher` through a
    /// `URLLoaderFactory`). Answered with `RendererMsg::ResourceResponseHead`
    /// and `ResourceComplete`, after a `RendererMsg::ReceivedRedirect` for
    /// each redirect: a streaming one's body read as it comes, any other's
    /// collected by the renderer's IO thread, which hands on one
    /// `ResourceResponse`. One that doesn't stream is answered at once with
    /// `ResourceResponse` if it had no response, or is a `blob:` URL's.
    /// Handled on the IO thread; it never reaches the UI thread.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::ResourceResponse/ResourceResponseHead; retain=loader-table; auth=loader-origin
    FetchResource {
        request_id: u64,
        /// The worker that asks (its thread sends it, its answer goes to it:
        /// Chromium gives each worker a `URLLoaderFactory` of its own); none:
        /// the main thread. One the browser doesn't know as the renderer's is
        /// refused.
        worker: Option<crate::WorkerToken>,
        /// The loader it goes through: its document's (`CommitNavigation`'s
        /// `loader`), or the worker's. Its request's `initiator` is to be the
        /// loader's origin, and its cookies are the loader's site's: one the
        /// browser doesn't know as the renderer's, or that isn't the worker's,
        /// is a bad message.
        loader: u64,
        #[wire_len(legacy_unbounded)]
        request: ResourceRequest,
    },
    /// Closing the `URLLoader` of a `FetchResource` still loading (an
    /// aborted `fetch()`, a discarded document's): no answer comes. Handled
    /// on the IO thread too. `client_gone`: the document that asked has
    /// gone, as against script aborting the fetch; a keepalive request goes
    /// on then (the browser's to decide: Chromium's `KeepAliveURLLoader`
    /// outlives the disconnect, not an abort).
    /// @boundary size=fixed; reply=none; auth=renderer-scope
    CancelResource {
        request_id: u64,
        worker: Option<crate::WorkerToken>,
        client_gone: bool,
    },
    /// `URLLoader::FollowRedirect`: the load of a `FetchResource` waiting
    /// at the redirect it told of (`RendererMsg::ReceivedRedirect`) goes
    /// on. Ignored for a load that isn't there (cancelled, or answered).
    /// Handled on the IO thread too.
    /// @boundary size=fixed; reply=for RendererMsg::ReceivedRedirect; auth=renderer-scope
    FollowRedirect {
        request_id: u64,
        worker: Option<crate::WorkerToken>,
    },
    /// A synchronous subresource load from the renderer main thread
    /// (synchronous `XMLHttpRequest`). Redirects are followed automatically on
    /// the browser side and answered with `RendererMsg::SyncResourceResponse`
    /// carrying the same `request_id`: its head and body pipe, then
    /// `RendererMsg::ResourceComplete`, which the renderer's IO thread turns
    /// into one whole `SyncResourceResponse`; or that alone, a failure, if
    /// the load had no response. Handled on the IO thread; it never reaches
    /// the UI thread.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::SyncResourceResponse (sync); retain=loader-table; auth=loader-origin
    FetchResourceSync {
        request_id: u64,
        loader: u64,
        #[wire_len(legacy_unbounded)]
        request: ResourceRequest,
    },
    /// Cancels an in-flight `FetchResourceSync` after the renderer main thread
    /// stopped waiting (e.g. its local root was destroyed or the renderer is
    /// shutting down). Handled on the IO thread; ignored if already finished.
    /// @boundary size=fixed; reply=none; auth=renderer-scope
    CancelSyncResource { request_id: u64 },
    /// A dedicated worker the renderer made (`new Worker()`, Chromium's
    /// `DedicatedWorkerHostFactory::CreateWorkerHost`): the browser knows it
    /// as the renderer's from now on (its requests are let through), and
    /// loads its main script, `request`, answering
    /// `RendererMsg::DedicatedWorkerScript`: its head and body pipe, then
    /// `RendererMsg::ResourceComplete`, which the renderer's IO thread turns
    /// into one whole `DedicatedWorkerScript`; or that alone, a failure, if
    /// the load had no response or its head was refused. Handled on the IO
    /// thread.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::DedicatedWorkerScript; retain=worker-table; auth=loader-origin
    DedicatedWorkerCreated {
        /// The load's number, which its answer and a failure carry.
        request_id: u64,
        worker: crate::DedicatedWorkerToken,
        /// If a worker created this nested dedicated worker, that parent
        /// worker's token so the browser derives its policy container and
        /// opaque origin status from the parent worker rather than the
        /// outermost document (Chromium's `DedicatedWorkerHost::creator_`).
        parent_worker: Option<crate::WorkerToken>,
        /// The loader of the document (or parent worker) that made it.
        loader: u64,
        #[wire_len(legacy_unbounded)]
        request: ResourceRequest,
    },
    /// The dedicated worker `worker` is no more (terminated, closed, its
    /// document gone): its loads closed, its requests refused. Handled on
    /// the IO thread, then passed on to the UI thread after the revokes of
    /// its `blob:` URLs, which forgets its partition.
    DedicatedWorkerGone { worker: crate::DedicatedWorkerToken },
    /// Connects a `Window` document (`loader`, `client_id`) to a `SharedWorker`
    /// (Chromium's `blink::mojom::SharedWorkerConnector::Connect`), carrying
    /// the newly exported worker-side `port`. Routed to the owning `local_root`.
    /// `client_id` is the request's number.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::SharedWorkerConnected/SharedWorkerError; retain=worker-table; auth=loader-origin
    ConnectSharedWorker {
        loader: u64,
        client_id: u64,
        url: crate::BoundedUrl,
        #[wire_len(legacy_unbounded)]
        name: String,
        module: bool,
        credentials: crate::network::CredentialsMode,
        port: crate::PortId,
    },
    /// Reports that classic `SharedWorker` `worker` compiled and evaluated its
    /// main script and is ready to receive `SharedWorkerConnect` ports.
    /// Process-level (`local_root: None`).
    SharedWorkerStarted { worker: crate::SharedWorkerToken },
    /// Reports that `SharedWorker` `worker` failed top-level classic script
    /// compilation (`ParseError`) and exited without running. Process-level
    /// (`local_root: None`).
    SharedWorkerScriptFailed { worker: crate::SharedWorkerToken },
    /// Reports that `SharedWorker` `worker` closed itself (`self.close()`) and
    /// exited. Process-level (`local_root: None`).
    SharedWorkerGone { worker: crate::SharedWorkerToken },
    /// What the policies of the document that made `SharedWorker` `worker`
    /// (`SharedWorkerInit::owner_content_security_policies`) found at its
    /// module worker's static imports, before it started or failed: the
    /// browser tells that document, as a part of its connection, if it
    /// still waits for it (Blink's `OutsideSettingsCSPDelegate` reports to
    /// the creator's `OutsideSettingsCSPViolationReporter`). From the
    /// renderer that runs the worker; another's is dropped. Process-level
    /// (`local_root: None`).
    /// @boundary size=bounded(69MiB); reply=none; auth=renderer-scope
    SharedWorkerContentSecurityPolicyViolations {
        worker: crate::SharedWorkerToken,
        violations: crate::content_security_policy::WireCspViolations,
    },
    /// The renderer's script paused at a DevTools breakpoint (`true`), or
    /// ran again (`false`): what the renderer leaves unanswered meanwhile
    /// is the debugger's doing, and doesn't count it as not responding.
    /// Process-level (`local_root: None`).
    ScriptPaused { paused: bool },
    /// `BlobURLStore::Register` (`URL.createObjectURL`): `url` stands for
    /// the blob `data` of `mime_type` (its type, maybe empty), scoped to
    /// the creator's `StorageKey` (or opaque creator context) for subresources
    /// and available for navigations, until revoked or the renderer goes, or
    /// the worker that registered it (`worker`, its thread sending it; none:
    /// the main thread's) ends. Sent before any load of it, on the same
    /// channel. Handled on the IO thread. Through `loader`, the loader of the
    /// document or worker whose realm made it: `url`'s origin is to be the
    /// loader's, or opaque (`BlobURLStoreImpl`'s store is bound to its
    /// frame's origin), and no other renderer's URL. A blob the renderer
    /// keeps the browser pulls into its blob storage once, now, charged to
    /// the renderer's blob budget; its loads wait for that.
    /// @boundary size=legacy-unbounded; retain=blob-registry; auth=loader-origin
    RegisterBlobUrl {
        worker: Option<crate::WorkerToken>,
        loader: u64,
        url: crate::BoundedUrl,
        #[wire_len(legacy_unbounded)]
        mime_type: String,
        data: crate::blob::BlobUrlData,
    },
    /// `localStorage` or `sessionStorage` (`kind`) first used in frame
    /// `frame`'s document (Chromium's `StorageArea` bound for the frame's
    /// storage key, and its tab's namespace for `sessionStorage`, then
    /// `GetAll`): the browser works out the key from the frame, its
    /// document committed before this on the channel, and answers
    /// `StorageAreaOpened` with the same `request_id`, which the main
    /// thread waits for. Handled on the UI thread, which has the frames.
    /// @boundary size=fixed; reply=RendererMsg::StorageAreaOpened (sync); retain=dom-storage; auth=frame-owner
    OpenStorageArea {
        frame: crate::LocalFrameToken,
        kind: StorageKind,
        request_id: u64,
    },
    /// `document.cookie`'s getter, through the document's loader
    /// (`RestrictedCookieManager::GetCookiesString`, the frame's): the
    /// cookies of `url`, the document's cookie URL, that script sees, by
    /// the loader's trusted params. Answered with `Cookies` of the same
    /// `request_id`, which the main thread waits for. Handled on the IO
    /// thread: `url` of another origin than the loader's is a bad message.
    /// @boundary size=bounded(2MiB); reply=RendererMsg::Cookies (sync); auth=loader-origin
    GetCookies {
        loader: u64,
        url: crate::BoundedUrl,
        request_id: u64,
    },
    /// `document.cookie`'s setter (`SetCookieFromString`): `line` set as
    /// script sets it, at `url`, through `loader`, as `GetCookies`; not
    /// answered. A later `GetCookies` sees it: they go the same way.
    /// @boundary size=legacy-unbounded; retain=cookie-jar; auth=loader-origin
    SetCookie {
        loader: u64,
        url: crate::BoundedUrl,
        #[wire_len(legacy_unbounded)]
        line: String,
    },
    /// `navigator.cookieEnabled` (`CookiesEnabledFor`): whether the cookie
    /// policy lets the document at `url` have unpartitioned cookies,
    /// through `loader`, as `GetCookies`. Answered with `CookiesEnabled`.
    /// @boundary size=bounded(2MiB); reply=RendererMsg::CookiesEnabled (sync); auth=loader-origin
    CookiesEnabled {
        loader: u64,
        url: crate::BoundedUrl,
        request_id: u64,
    },
    /// The faces of the system's font family `family` (a number of the
    /// `FontNames` the renderer started with), the first time its text
    /// needs the family (`FontDataService::MatchFamilyName`). Answered with
    /// `FontFamily` of the same `request_id`, which the main thread waits
    /// for. Checked on the IO thread (a family the renderer wasn't told
    /// of is a bad message), answered by the browser's font thread.
    /// @boundary size=fixed; reply=RendererMsg::FontFamily (sync); auth=renderer-scope
    GetFontFamily { family: u32, request_id: u64 },
    /// The families text of `script` (an ISO 15924 tag) falls back to, the
    /// first time the renderer's text has a character of it
    /// (`FontDataService::MatchFamilyNameCharacter`, by script). Answered
    /// with `FontFallback`, as `GetFontFamily`.
    /// @boundary size=fixed; reply=RendererMsg::FontFallback (sync); auth=renderer-scope
    GetFontFallback {
        script: [u8; 4],
        /// Of Chinese characters alone: whose shapes they are wanted in, or
        /// else the system's language's.
        language: Option<gfx::HanLanguage>,
        request_id: u64,
    },
    /// The font files `files` (numbers of `FontFamily`'s faces, at most
    /// `font::FONT_FILES_PER_CALL`), each the first time a face in it is
    /// registered (Chromium's `MatchFamilyName` answers with the file).
    /// Answered with `FontFiles`, as `GetFontFamily`: a number no answer
    /// has given (to any renderer: every file is one any family's answer
    /// could give it), or more files, is a bad message.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::FontFiles (sync); auth=renderer-scope
    GetFontFiles {
        #[wire_len(legacy_unbounded)]
        files: Vec<u32>,
        request_id: u64,
    },
    /// Looks up a single system font face by OpenType full font name (ID 4) or
    /// PostScript name (ID 6), case-insensitively, for `@font-face` `local()`.
    /// Rejected as a bad message when empty or exceeding
    /// `font::FONT_UNIQUE_NAME_MAX_BYTES`. Answered with `FontUniqueName`.
    /// @boundary size=legacy-unbounded; reply=RendererMsg::FontUniqueName (sync); auth=renderer-scope
    GetFontUniqueName {
        #[wire_len(legacy_unbounded)]
        name: String,
        request_id: u64,
    },
    /// A change to the area `area` (`LocalStorageOpened`'s), which this
    /// renderer made to its own copy first (`StorageArea::Put`, `Delete`,
    /// `DeleteAll`): sent after the answer that gave it the area, with the
    /// renderer's number for the `Storage` that made it and its document's
    /// URL (`StorageAreaSource`), for the `storage` events. Handled on the
    /// IO thread; one of an area that isn't the renderer's changes nothing.
    /// @boundary size=bounded(34MiB); retain=dom-storage; auth=renderer-scope
    ChangeStorage {
        area: u64,
        change: StorageChange,
        source: u64,
        url: crate::Unverified<crate::BoundedUrl>,
    },
    /// The renderer has none of its areas any more (its DOM replaced by
    /// another engine's): the next `OpenLocalStorage` of a frame gives the
    /// items again. Handled on the IO thread, before any `OpenLocalStorage`
    /// after it.
    ForgetStorageAreas,
    /// Renderer-to-browser IndexedDB command authorized against trusted loader
    /// state on the IO thread and forwarded to the profile's background
    /// `indexed_db` thread without hopping through the UI thread.
    /// @boundary size=bounded(68MiB); auth=sub-protocol
    IndexedDb(crate::indexed_db::IdbHostRequest),
    /// Asks what the site of the document of `loader`, or of its `worker`,
    /// stores, and what it may (`navigator.storage.estimate()`; Blink's
    /// `QuotaManagerHost::QueryStorageUsageAndQuota`). Answered with
    /// `RendererMsg::StorageEstimate`, after what the renderer asked of
    /// IndexedDB before. Handled on the IO thread; it never reaches the UI
    /// thread.
    /// @boundary size=fixed; reply=RendererMsg::StorageEstimate; retain=none; auth=loader-origin
    EstimateStorage {
        request_id: u64,
        loader: u64,
        worker: Option<crate::WorkerToken>,
    },
    /// Renderer-to-browser Blob registry command (`Register`, `Read`, `Drop`)
    /// validated against this renderer's capability table on the IO thread
    /// without hopping through the UI thread.
    /// @boundary size=legacy-unbounded; auth=sub-protocol
    Blob(#[wire_len(legacy_unbounded)] crate::blob::BlobHostRequest),
    /// Renderer-to-browser WebSocket command authorized on the IO thread
    /// against the renderer's trusted `(loader, worker)` binding without
    /// hopping through the UI thread.
    /// @boundary size=bounded(2MiB+128KiB); auth=sub-protocol
    WebSocket(crate::websocket::WebSocketHostRequest),
    /// Renderer-to-browser `BroadcastChannel` command authorized on the IO
    /// thread against the renderer's trusted `(loader, worker)` binding
    /// without hopping through the UI thread.
    /// @boundary size=bounded(66MiB); auth=sub-protocol
    BroadcastChannel(crate::broadcast_channel::BroadcastChannelHostRequest),
    /// `BlobURLStore::Revoke`: `url`, within the partition of `loader` (and
    /// `worker`, if a worker asked), no longer stands for its blob. Sent
    /// after the loads asked for before it. Handled on the IO thread and
    /// forwarded to the UI thread to forget the URL for future navigations.
    /// @boundary size=bounded(2MiB); auth=loader-origin
    RevokeBlobUrl {
        worker: Option<crate::WorkerToken>,
        loader: u64,
        url: crate::BoundedUrl,
    },
    /// `DidFinishLoad`: the document and every subresource it asked for
    /// have loaded or failed, `load` dispatched. Sent after the task that
    /// ended the load, whatever is drawn (Chromium's, which no frame
    /// waits for): a tab hidden meanwhile draws none. Who needs the pixels
    /// asks for a frame (`RequestVisualState`).
    /// @boundary size=bounded(256KiB); auth=renderer-scope
    DidFinishLoad {
        navigation_id: u64,
        /// The subresources that failed (URLs, or the `href` / `src` as
        /// written when it didn't resolve). For logs and tests.
        failed_subresources: crate::FailedSubresourceList,
        /// With `RendererFlags::web_tests`: the root element still has the
        /// `reftest-wait` class, so the test isn't ready yet;
        /// `ReftestWaitEnded` follows once script removes it.
        reftest_wait: bool,
    },
    /// With `RendererFlags::web_tests`: the `reftest-wait` class is gone
    /// from the root element, and this is the frame (`None` if none could
    /// be drawn) that shows the document since: the one the test harness
    /// reads back (a web test's tab is always shown, so it never waits on
    /// a hidden one; asking for a frame after this one would add frames
    /// the page didn't). Once per navigation.
    ReftestWaitEnded {
        navigation_id: u64,
        frame_token: Option<u64>,
    },
    /// With `RendererFlags::web_tests`: what a test page reported
    /// (`testRunner.reportHarnessResults`), the text the end-to-end test
    /// that loaded it checks.
    /// @boundary size=legacy-unbounded; auth=web-tests-only
    TestharnessResults {
        navigation_id: u64,
        #[wire_len(legacy_unbounded)]
        results: String,
    },
    /// Answer to `RendererMsg::HitTestAt`.
    /// @boundary size=fixed; reply=for RendererMsg::HitTestAt; auth=renderer-scope
    HitTestResult {
        request_id: u64,
        result: RemoteHitTestResult,
    },
    /// Requests the browser's plain-text clipboard after a trusted paste
    /// shortcut `keydown` was not canceled by script. `token` is the
    /// single-use [`ClipboardToken`] attached by `InputRouter` to that
    /// `keydown`. Answered with `RendererMsg::DeliverClipboardPaste`.
    /// @boundary size=fixed; reply=RendererMsg::DeliverClipboardPaste; auth=clipboard-token
    RequestClipboardPaste { token: ClipboardToken },
    /// Acknowledges completion of `RendererMsg::DeliverClipboardPaste` (both
    /// `paste` dispatch and any default text insertion) so `InputRouter` can
    /// flush queued inputs (`keyup`, `Enter`).
    /// @boundary size=fixed; reply=for RendererMsg::DeliverClipboardPaste; auth=clipboard-token
    ClipboardPasteAck { token: ClipboardToken },
    /// Writes plain text to the browser's clipboard after a trusted `Copy` or
    /// `Cut` shortcut, authorized by the single-use [`ClipboardToken`]
    /// attached by `InputRouter` to that `keydown`.
    /// @boundary size=bounded; auth=clipboard-token
    WriteClipboard {
        token: ClipboardToken,
        payload: ClipboardPayload,
    },
    /// Puts plain text on the clipboard for `frame`'s script
    /// (`navigator.clipboard.writeText()`), which no shortcut's token stands
    /// behind: the browser looks for itself whether the user is at that
    /// frame, and whether they have just done something there. Answered with
    /// `RendererMsg::ClipboardTextWritten`.
    /// @boundary size=bounded; reply=RendererMsg::ClipboardTextWritten; retain=none; auth=renderer-frame
    WriteClipboardText {
        request_id: u64,
        frame: crate::LocalFrameToken,
        has_user_activation: bool,
        payload: ClipboardPayload,
    },
    /// Reads the clipboard's plain text for `frame`'s script
    /// (`navigator.clipboard.readText()`): the browser looks as at
    /// `WriteClipboardText`, and then asks the user. `focused` is the box of
    /// what has the focus, in the local root's viewport's CSS px, for the
    /// question to be beside if it was the keyboard that got here. Answered
    /// with `RendererMsg::ClipboardText`.
    /// @boundary size=fixed; reply=RendererMsg::ClipboardText; retain=tab-clipboard-read; auth=renderer-frame
    ReadClipboardText {
        request_id: u64,
        frame: crate::LocalFrameToken,
        has_user_activation: bool,
        focused: Option<crate::Unverified<RectF>>,
    },
    /// Reports the local root's current focused text-control editability, IME
    /// availability, and caret rectangle (`WidgetHost::TextInputStateChanged`),
    /// sent only when the state changes after a task or rendering update.
    /// @boundary size=fixed; retain=tab-input-state; auth=renderer-scope
    UpdateTextInputState(crate::Unverified<TextInputState>),
    /// Notifies the browser that user interaction in this local root created
    /// or extended a selection so the browser clears any active selection in
    /// other local roots of the same tab (`WebContentsImpl` single-selection
    /// coordination).
    /// @boundary size=fixed; retain=tab-selection-owner; auth=renderer-scope
    SelectionFocusClaimed,
    /// The answer to `RendererMsg::RequestIdleFrame`: the frame that went
    /// to Viz, if one did (its token, as an input's ack names its frame).
    /// @boundary size=fixed; reply=for RendererMsg::RequestIdleFrame; auth=renderer-scope
    IdleFrameReady {
        request_id: u64,
        frame_token: Option<u64>,
    },
    /// The answer to `RendererMsg::RequestVisualState`: the frame showing
    /// it has gone to Viz before this, by its token (`None` if none could
    /// be drawn, e.g. for an empty viewport), so a caller can wait for
    /// its pixels.
    /// @boundary size=fixed; reply=for RendererMsg::RequestVisualState; auth=renderer-scope
    VisualStateReady {
        request_id: u64,
        frame_token: Option<u64>,
    },
    /// The answer to `RendererMsg::WebDriver`.
    /// @boundary size=legacy-unbounded; reply=for RendererMsg::WebDriver; auth=renderer-scope
    WebDriverReply {
        request_id: u64,
        #[wire_len(legacy_unbounded)]
        result: Result<WebDriverValue, WebDriverError>,
    },
    /// An answer or event of the browser's DevTools `session`, as JSON:
    /// the browser passes it on to the session's client as it is (it
    /// doesn't read a renderer's answers), once it checked the renderer has
    /// that session.
    /// @boundary size=legacy-unbounded; auth=devtools-session
    DevToolsMessage {
        #[wire_len(legacy_unbounded)]
        session: String,
        #[wire_len(legacy_unbounded)]
        message: String,
    },
    /// What the browser's DevTools `session` has on in the renderer now, as
    /// a command changed it: the browser keeps it, for the next renderer
    /// of the tab (Blink's session state updates, sent with its answers).
    /// @boundary size=legacy-unbounded; retain=devtools-session; auth=devtools-session
    DevToolsSessionState {
        #[wire_len(legacy_unbounded)]
        session: String,
        state: DevToolsSessionState,
    },
    /// Reports an attached out-of-process child `<iframe>`'s content-box
    /// geometry, visible intersection slice (in child CSS pixels), visibility,
    /// and optional parent-allocated [`LocalSurfaceId`] from its parent
    /// renderer (`blink::RemoteFrameView::PropagateFrameRects` ->
    /// `CrossProcessFrameConnector::SynchronizeVisualProperties`). Routed to
    /// the parent's `local_root`.
    SynchronizeChildVisualProperties {
        remote: crate::RemoteFrameToken,
        /// Content box size in CSS pixels.
        size: SizeF,
        /// Visible portion of the child in the child's own CSS coordinates
        /// (empty when offscreen, clipped out, or hidden).
        viewport_intersection: RectF,
        /// Whether the `<iframe>` has a non-empty layout box and is visible.
        visible: bool,
        /// Whether the `<iframe>`'s `scrolling` attribute disables user
        /// scrolling (`"no"` / `"noscroll"` / `"off"`).
        scrolling_disabled: bool,
        /// Parent-allocated [`LocalSurfaceId`] using the browser-minted
        /// `EmbedToken` from [`RendererMsg::SetRemoteFrameSurface`], or `None`
        /// when only visibility/scroll intersection changed or the parent does
        /// not yet hold a live surface for `remote`.
        local_surface_id: Option<LocalSurfaceId>,
    },
    /// Acknowledges that `RendererMsg::DeliverReport` with `request_id` has
    /// buffered the report and queued notifications for matching
    /// `ReportingObserver`s.
    /// @boundary size=fixed; reply=for RendererMsg::DeliverReport; auth=renderer-scope
    ReportDelivered { request_id: u64 },
    /// Enqueues a report on the document's or worker's reporting source
    /// (Chromium's `network.mojom.NetworkContext::QueueReport` routed through
    /// the loader's trusted reporting source on the browser IO thread).
    /// Handled on the IO thread; it never reaches the UI thread.
    /// @boundary size=bounded(24KiB); auth=loader-origin
    QueueReport {
        worker: Option<crate::WorkerToken>,
        loader: u64,
        report: crate::Unverified<crate::reporting::WireQueuedReport>,
    },
    /// The renderer is to play its first sound: it asks for the channel
    /// that goes by ([`crate::audio`]), once.
    /// Handled on the IO thread; it never reaches the UI thread.
    /// @boundary size=fixed; reply=RendererMsg::AudioChannel; retain=audio-client; auth=renderer-scope
    RequestAudioChannel,
    /// The renderer has gone, exited or crashed. The renderer never sends
    /// it: the browser's IO thread reports it once the renderer's channel
    /// has closed (`RenderProcessHostImpl::OnChannelError`), or the browser
    /// as it lets go of a renderer no tab uses (to unload, after which it
    /// hears nothing of it), so it is the last message from that renderer.
    /// Every tab hears it: any may wait for that renderer (a navigation it
    /// began of another tab's frame).
    RendererGone,
    /// The browser's request `id` (a `RendererMsg` that waits for an
    /// answer, numbered from the browser's one count for this renderer)
    /// failed for `reason`, in its answer's place: the renderer let it go
    /// unanswered, or the channel refused its answer
    /// (`protocol::request::Responder`). `owner`: the browser's thread
    /// that keeps it, which the IO thread passes it to.
    /// @boundary size=fixed; reply=for any RendererMsg request, in its answer's place; auth=renderer-scope
    RequestFailed {
        id: u64,
        owner: crate::request::RequestOwner,
        reason: crate::request::RequestFailure,
    },
}

impl RendererHostMsg {
    /// Whether this UI-thread message belongs to the renderer process as a
    /// whole rather than a single local root: delivered to every tab using
    /// that renderer (`Route::Renderer`).
    pub fn is_process_level(&self) -> bool {
        matches!(
            self,
            Self::RendererReady
                | Self::RendererGone
                | Self::RequestFailed { .. }
                | Self::NavigationCancellationWindowEnded { .. }
                | Self::AckFrameLifecycleEpoch(_)
                | Self::RevokeBlobUrl { .. }
                | Self::DedicatedWorkerGone { .. }
                | Self::SharedWorkerStarted { .. }
                | Self::SharedWorkerScriptFailed { .. }
                | Self::SharedWorkerGone { .. }
                | Self::SharedWorkerContentSecurityPolicyViolations { .. }
                | Self::ScriptPaused { .. }
                | Self::ExportPort { .. }
                | Self::PostPortMessage { .. }
                | Self::ReleasePort { .. }
                | Self::PortReleaseMessage { .. }
                | Self::PortReleaseDone { .. }
                | Self::PortLaneLeft { .. }
                | Self::ClosePort { .. }
                | Self::AckPortEpoch(_)
        )
    }

    /// The number of the sync call (`[Sync]`) this is, whose answer the
    /// renderer's thread that sent it waits for: what one speaking for a
    /// renderer registers before it sends, as the renderer does (an answer
    /// to a call no thread waits for is dropped). Every variant whose
    /// `@boundary` has a `(sync)` reply, and no other (`sanity.py boundary`).
    pub fn sync_request_id(&self) -> Option<u64> {
        match self {
            Self::CreateNewWindow { request_id, .. }
            | Self::RunModalDialog { request_id, .. }
            | Self::FetchResourceSync { request_id, .. }
            | Self::OpenStorageArea { request_id, .. }
            | Self::GetCookies { request_id, .. }
            | Self::CookiesEnabled { request_id, .. }
            | Self::GetFontFamily { request_id, .. }
            | Self::GetFontFallback { request_id, .. }
            | Self::GetFontFiles { request_id, .. }
            | Self::GetFontUniqueName { request_id, .. } => Some(*request_id),
            _ => None,
        }
    }

    /// The refusal reply for a synchronous (`[Sync]`) UI-thread call that
    /// arrived from a retired local root (`Route::Retired`), so the
    /// renderer's main thread never deadlocks waiting for an answer from a
    /// local root the browser has already destroyed.
    pub fn refusal(&self) -> Option<RendererMsg> {
        match self {
            Self::OpenStorageArea { request_id, .. } => Some(RendererMsg::StorageAreaOpened {
                request_id: *request_id,
                area: None,
            }),
            Self::CreateNewWindow { request_id, .. } => Some(RendererMsg::NewWindowCreated {
                request_id: *request_id,
                reply: CreateNewWindowReply::Blocked,
            }),
            Self::RunModalDialog { request_id, .. } => Some(RendererMsg::ModalDialogClosed {
                request_id: *request_id,
                reply: JavaScriptDialogReply::Canceled,
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay_buffer::testing::{Pulled, Pulls};

    fn resizable(len: usize, max: u64) -> TransferredArrayBuffer {
        TransferredArrayBuffer {
            data: crate::RelayBuffer::copy_from_slice(&vec![0; len]),
            max_byte_length: Some(max),
        }
    }

    #[test]
    fn transferable_message_check_enforces_resizable_bounds_and_sum_cap() {
        let msg = |array_buffers| TransferableMessage {
            array_buffers,
            ..Default::default()
        };
        assert!(msg(vec![]).check());
        assert!(
            msg(vec![TransferredArrayBuffer::fixed(
                crate::RelayBuffer::copy_from_slice(&[1, 2, 3]),
            )])
            .check()
        );
        assert!(msg(vec![resizable(0, 0)]).check());
        assert!(msg(vec![resizable(4, 4)]).check());
        assert!(msg(vec![resizable(0, MAX_RESIZABLE_ARRAY_BUFFER_BYTES)]).check());
        let half = MAX_RESIZABLE_ARRAY_BUFFER_BYTES / 2;
        assert!(msg(vec![resizable(0, half), resizable(0, half)]).check());

        // `max_byte_length < data.len()` is rejected.
        assert!(!msg(vec![resizable(4, 3)]).check());
        // Single buffer over cap is rejected.
        assert!(!msg(vec![resizable(0, MAX_RESIZABLE_ARRAY_BUFFER_BYTES + 1)]).check());
        // Combined sum over cap is rejected (prevents zero-byte amplification).
        assert!(!msg(vec![resizable(0, half), resizable(0, half + 1)]).check());
        // `u64::MAX` sum overflow is rejected without panic.
        assert!(!msg(vec![resizable(0, 1), resizable(0, u64::MAX)]).check());

        // What it holds is its committed bytes, not uncommitted
        // `max_byte_length`.
        let m = msg(vec![resizable(8, 1 << 20)]);
        assert_eq!(m.held_len(), 8);
    }

    #[test]
    fn transferable_message_check_bounds_its_contents_together() {
        // At the browser, bytes this long aren't in the message: they come
        // later (or are in a region, or pulled).
        let half = usize::try_from(MAX_MESSAGE_CONTENT_BYTES / 2).unwrap();
        let later = |id: u64, len: usize| {
            crate::RelayBuffer::pending_for_testing(id, u64::try_from(len).unwrap())
        };
        let msg = |data: usize, buffer: usize, bitmap: bool| TransferableMessage {
            message: CloneableMessage {
                data: later(1, data),
                image_bitmaps: if bitmap {
                    vec![TransferredImageBitmap {
                        width: 1,
                        height: 1,
                        premultiplied: true,
                        data: crate::RelayBuffer::copy_from_slice(&[0; 4]),
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            },
            array_buffers: vec![TransferredArrayBuffer::fixed(later(2, buffer))],
            ..Default::default()
        };
        let whole = msg(half, half, false);
        assert_eq!(whole.content_len(), MAX_MESSAGE_CONTENT_BYTES);
        assert!(whole.check());
        assert_eq!(whole.contents().count(), 2);
        // A byte more anywhere is past it.
        assert!(!msg(half + 1, half, false).check());
        assert!(!msg(half, half + 1, false).check());
        let with_bitmap = msg(half, half - 4, true);
        assert_eq!(with_bitmap.content_len(), MAX_MESSAGE_CONTENT_BYTES);
        assert!(with_bitmap.check());
        assert!(!msg(half, half - 3, true).check());
        // Each, in order: the serialization, the buffers, the bitmaps.
        let mut small = msg(1, 2, true);
        let lens: Vec<usize> = small.contents_mut().map(|content| content.len()).collect();
        assert_eq!(lens, [1, 2, 4]);
        // A message without what it transfers: the serialization, the
        // bitmaps.
        let mut cloneable = small.message.clone();
        let lens: Vec<usize> = cloneable
            .contents_mut()
            .map(|content| content.len())
            .collect();
        assert_eq!(lens, [1, 4]);
        assert_eq!(cloneable.content_len(), 5);
        cloneable.data = later(1, usize::try_from(MAX_MESSAGE_CONTENT_BYTES).unwrap() - 4);
        assert!(cloneable.check());
        cloneable.data = later(1, usize::try_from(MAX_MESSAGE_CONTENT_BYTES).unwrap() - 3);
        assert!(!cloneable.check());
    }

    /// A blob with `type_len` bytes of type and no bytes.
    fn typed_blob(type_len: usize) -> crate::blob::SerializedBlob {
        crate::blob::SerializedBlob {
            size: 0,
            content_type: "t".repeat(type_len),
            file: None,
            data: crate::blob::BlobDataWire::Data(BigBuffer::new()),
        }
    }

    #[test]
    fn a_message_for_a_port_in_transit_counts_what_it_holds_and_itself() {
        use std::mem::size_of;
        let itself = size_of::<TransferableMessage>();
        assert!(itself > 0);
        assert_eq!(TransferableMessage::default().queued_len(0, 0), itself);
        let bitmap = TransferredImageBitmap {
            width: 1,
            height: 1,
            premultiplied: false,
            data: crate::RelayBuffer::from(vec![0; 4]),
        };
        let message = TransferableMessage {
            message: CloneableMessage {
                image_bitmaps: vec![bitmap; 2],
                ..Default::default()
            },
            array_buffers: vec![TransferredArrayBuffer::fixed(crate::RelayBuffer::default()); 3],
            offscreen_canvases: vec![
                TransferredOffscreenCanvas {
                    width: 1,
                    height: 1
                };
                4
            ],
            ports: vec![crate::PortId([1; 16]); 5],
            ..Default::default()
        };
        assert_eq!(
            message.queued_len(7, 6),
            7 + itself
                + 3 * size_of::<TransferredArrayBuffer>()
                + 2 * size_of::<TransferredImageBitmap>()
                + 4 * size_of::<TransferredOffscreenCanvas>()
                + 5 * size_of::<crate::PortId>()
                + 6 * size_of::<crate::blob::SerializedBlob>()
        );
        // Saturates.
        assert_eq!(message.queued_len(usize::MAX, 0), usize::MAX);
        assert_eq!(message.queued_len(0, usize::MAX), usize::MAX);
        // A queue takes what keeps it within its limit, and a message alone.
        assert!(port_queue_takes(1, 9, 10));
        assert!(!port_queue_takes(1, 10, 10));
        assert!(port_queue_takes(0, usize::MAX, 10));
        // Past `usize::MAX`, it doesn't wrap to fit.
        assert!(!port_queue_takes(usize::MAX, 1, usize::MAX - 1));
    }

    #[test]
    fn what_a_message_holds_of_itself_and_its_objects_are_bounded_together() {
        let held = |data: usize, blob_type: usize| CloneableMessage {
            data: crate::RelayBuffer::from(vec![0; data]),
            blobs: vec![typed_blob(blob_type)],
            ..Default::default()
        };
        let whole = held(MAX_MESSAGE_INLINE_BYTES - 10, 10);
        assert_eq!(whole.held_len(), MAX_MESSAGE_INLINE_BYTES);
        assert!(whole.check());
        // A byte more of its own, or of a blob's, is past it.
        assert!(!held(MAX_MESSAGE_INLINE_BYTES - 9, 10).check());
        assert!(!held(MAX_MESSAGE_INLINE_BYTES - 10, 11).check());
        // A transferred buffer's own bytes count with them.
        let transferring = |data: usize, buffer: usize| TransferableMessage {
            message: held(data, 10),
            array_buffers: vec![TransferredArrayBuffer::fixed(crate::RelayBuffer::from(
                vec![0; buffer],
            ))],
            ..Default::default()
        };
        assert_eq!(
            transferring(MAX_MESSAGE_INLINE_BYTES - 20, 10).held_len(),
            MAX_MESSAGE_INLINE_BYTES
        );
        assert!(transferring(MAX_MESSAGE_INLINE_BYTES - 20, 10).check());
        assert!(!transferring(MAX_MESSAGE_INLINE_BYTES - 20, 11).check());
        // A blob's name and bytes count as its type does.
        let named = CloneableMessage {
            data: crate::RelayBuffer::from(vec![0; MAX_MESSAGE_INLINE_BYTES - 6]),
            blobs: vec![crate::blob::SerializedBlob {
                size: 3,
                content_type: String::new(),
                file: Some(crate::blob::WireFileInfo {
                    name: "abc".to_owned(),
                    last_modified: 0,
                }),
                data: crate::blob::BlobDataWire::Data(BigBuffer::copy_from_slice(&[1, 2, 3])),
            }],
            ..Default::default()
        };
        assert_eq!(named.blob_bytes(), 6);
        assert!(named.check());
        let mut over = named.clone();
        over.blobs[0].content_type = "t".to_owned();
        assert!(!over.check());
        // Bytes still to come aren't held, however long.
        let later = CloneableMessage {
            data: crate::RelayBuffer::pending_for_testing(1, 1 << 29),
            ..Default::default()
        };
        assert_eq!(later.held_len(), 0);
        assert!(later.check());

        // Objects: buffers, bitmaps, canvases and ports together.
        let bitmap = TransferredImageBitmap {
            width: 1,
            height: 1,
            premultiplied: true,
            data: crate::RelayBuffer::copy_from_slice(&[0; 4]),
        };
        let bitmaps = |count: usize| CloneableMessage {
            image_bitmaps: vec![bitmap.clone(); count],
            ..Default::default()
        };
        assert_eq!(bitmaps(2).object_count(), 2);
        let objects = |ports: usize, buffers: usize, bitmap_count: usize, canvases: usize| {
            TransferableMessage {
                message: bitmaps(bitmap_count),
                array_buffers: vec![TransferredArrayBuffer::default(); buffers],
                offscreen_canvases: vec![TransferredOffscreenCanvas::default(); canvases],
                ports: vec![crate::PortId([0; 16]); ports],
                ..Default::default()
            }
        };
        let all = objects(MAX_MESSAGE_OBJECTS - 3, 1, 1, 1);
        assert_eq!(all.object_count(), MAX_MESSAGE_OBJECTS);
        assert!(all.check());
        assert!(objects(MAX_MESSAGE_OBJECTS, 0, 0, 0).check());
        for one_more in [
            objects(MAX_MESSAGE_OBJECTS + 1, 0, 0, 0),
            objects(MAX_MESSAGE_OBJECTS - 3, 2, 1, 1),
            objects(MAX_MESSAGE_OBJECTS - 3, 1, 2, 1),
            objects(MAX_MESSAGE_OBJECTS - 3, 1, 1, 2),
        ] {
            assert_eq!(one_more.object_count(), MAX_MESSAGE_OBJECTS + 1);
            assert!(!one_more.check());
        }
    }

    /// How long `value` is on the wire, its large bytes where `place`
    /// puts them.
    fn wire_len<T: Serialize>(value: &T, place: &mut impl ipc::codec::Place) -> usize {
        let mut wire = Vec::new();
        ipc::codec::encode(value, place, &mut wire).unwrap();
        wire.len()
    }

    #[test]
    fn a_renderer_writes_bytes_shorter_than_a_region_in_the_message_and_the_browser_holds_those() {
        use ipc::core::region::MIN_REGION_LEN;
        let message = TransferableMessage {
            message: CloneableMessage {
                data: crate::RelayBuffer::from(vec![1; MIN_REGION_LEN - 1]),
                image_bitmaps: vec![TransferredImageBitmap {
                    width: 1,
                    height: 1,
                    premultiplied: true,
                    data: crate::RelayBuffer::copy_from_slice(&[3; 4]),
                }],
                blobs: vec![typed_blob(5)],
                ..Default::default()
            },
            array_buffers: vec![TransferredArrayBuffer::fixed(crate::RelayBuffer::from(
                vec![2; MIN_REGION_LEN],
            ))],
            ..Default::default()
        };
        // The sender's own, all of them; it writes those shorter than a
        // region in the message.
        assert_eq!(message.held_len(), 2 * MIN_REGION_LEN + 4 - 1 + 5);
        assert_eq!(message.inline_len(), MIN_REGION_LEN - 1 + 4 + 5);
        // What arrives holds those it wrote, and the other is pulled.
        let mut wire = Vec::new();
        ipc::codec::encode(&message, &mut Pulled, &mut wire).unwrap();
        let arrived: TransferableMessage = ipc::codec::decode(&wire, &mut Pulls).unwrap();
        assert_eq!(arrived.held_len(), message.inline_len());
        assert_eq!(arrived.array_buffers[0].data.own_len(), 0);
        assert_eq!(arrived.array_buffers[0].data.len(), MIN_REGION_LEN);
        assert_eq!(arrived.message.data.own_len(), MIN_REGION_LEN - 1);
        assert_eq!(
            (message.message.held_len(), message.message.inline_len()),
            (MIN_REGION_LEN - 1 + 4 + 5, MIN_REGION_LEN - 1 + 4 + 5)
        );
        // Bytes to come are neither.
        let later = crate::RelayBuffer::pending_for_testing(1, 10);
        assert_eq!((later.own_len(), later.inline_len()), (0, 0));
    }

    #[test]
    fn a_message_at_every_limit_is_as_long_as_its_bound() {
        use crate::blob::{BlobDataWire, MAX_BLOB_ITEMS, SerializedBlob, WireBlobId, WireFileInfo};
        use crate::bounded::varint_max_len;
        // Bytes whose length takes as many bytes as a message's contents'
        // can, shared by every buffer: a getter names each.
        let long = crate::RelayBuffer::from(vec![0; 1 << 28]);
        let content = varint_max_len(usize::try_from(MAX_MESSAGE_CONTENT_BYTES).unwrap());
        assert_eq!(varint_max_len(1 << 28), content);
        // A getter's number is shorter than the browser's id of bytes to
        // come (written as the codec writes them: their variant, the id,
        // the length), the longest a buffer is named by.
        let getter = wire_len(&long, &mut Pulled);
        #[derive(Serialize)]
        enum Named {
            _Inline,
            _Region,
            _Getter,
            Pending(u64, u64),
        }
        let to_come = wire_len(
            &Named::Pending(u64::MAX, 1 << 28),
            &mut ipc::codec::NoRegions,
        );
        assert_eq!(to_come, RELAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES);
        let named_shorter = to_come - getter;

        let buffer = TransferredArrayBuffer {
            data: long.clone(),
            max_byte_length: Some(u64::MAX),
        };
        assert_eq!(
            wire_len(&buffer, &mut Pulled) + named_shorter,
            ARRAY_BUFFER_MAX_WIRE_LEN_BUT_BYTES
        );
        let bitmap = TransferredImageBitmap {
            width: u32::MAX,
            height: u32::MAX,
            premultiplied: true,
            data: long.clone(),
        };
        assert_eq!(
            wire_len(&bitmap, &mut Pulled) + named_shorter,
            IMAGE_BITMAP_MAX_WIRE_LEN_BUT_BYTES
        );
        // Alone, with all a message's bytes in it (the length before them
        // shorter than a name).
        let in_message = |bytes: usize| crate::RelayBuffer::from(vec![0; bytes]);
        let inline_shorter = to_come - (1 + varint_max_len(MAX_MESSAGE_INLINE_BYTES));
        let alone = TransferredArrayBuffer {
            data: in_message(MAX_MESSAGE_INLINE_BYTES),
            max_byte_length: Some(u64::MAX),
        };
        assert_eq!(
            wire_len(&alone, &mut ipc::codec::NoRegions) + inline_shorter,
            TransferredArrayBuffer::MAX_WIRE_LEN
        );
        let alone = TransferredImageBitmap {
            data: in_message(MAX_MESSAGE_INLINE_BYTES),
            ..bitmap
        };
        assert_eq!(
            wire_len(&alone, &mut ipc::codec::NoRegions) + inline_shorter,
            TransferredImageBitmap::MAX_WIRE_LEN
        );
        // A blob with a type and a name as long as the message's bytes can
        // make their lengths, and the browser's blob it is.
        let longest_length = 1 << 21;
        assert_eq!(
            varint_max_len(longest_length),
            varint_max_len(MAX_MESSAGE_INLINE_BYTES)
        );
        let blob = |type_len: usize, name_len: usize| SerializedBlob {
            size: u64::MAX,
            content_type: "t".repeat(type_len),
            file: Some(WireFileInfo {
                name: "n".repeat(name_len),
                last_modified: i64::MIN,
            }),
            data: BlobDataWire::Blob {
                id: WireBlobId::Client(u64::MAX),
                offset: u64::MAX,
                len: u64::MAX,
            },
        };
        assert_eq!(
            wire_len(
                &blob(longest_length, longest_length),
                &mut ipc::codec::NoRegions
            ),
            BLOB_MAX_WIRE_LEN_BUT_BYTES + 2 * longest_length
        );

        // Every object of the longest kind, every blob, and all the bytes
        // in the message in one blob's type.
        let mut blobs = vec![blob(0, 0); MAX_BLOB_ITEMS];
        blobs[0].content_type = "t".repeat(MAX_MESSAGE_INLINE_BYTES);
        let short_lengths = (varint_max_len(MAX_MESSAGE_INLINE_BYTES) - 1)
            * ((MAX_BLOB_ITEMS - 1) + MAX_BLOB_ITEMS);
        let cloneable = CloneableMessage {
            data: long.clone(),
            image_bitmaps: vec![bitmap; MAX_MESSAGE_OBJECTS],
            blobs,
            locked_to_agent_cluster: true,
        };
        assert_eq!(
            wire_len(&cloneable, &mut Pulled)
                + named_shorter * (1 + MAX_MESSAGE_OBJECTS)
                + short_lengths,
            CloneableMessage::MAX_WIRE_LEN
        );
        let message = TransferableMessage {
            message: CloneableMessage {
                image_bitmaps: Vec::new(),
                ..cloneable
            },
            array_buffers: vec![buffer; MAX_MESSAGE_OBJECTS],
            offscreen_canvases: Vec::new(),
            resolved_blobs_token: Some(u64::MAX),
            ports: Vec::new(),
            internal_port_count: u32::MAX,
        };
        let lists_empty = 3 * (varint_max_len(MAX_MESSAGE_OBJECTS) - 1);
        assert_eq!(
            wire_len(&message, &mut Pulled)
                + named_shorter * (1 + MAX_MESSAGE_OBJECTS)
                + lists_empty
                + short_lengths,
            TransferableMessage::MAX_WIRE_LEN
        );
    }

    #[test]
    fn transferable_message_check_enforces_bitmap_and_offscreen_bounds() {
        let bmp = |width, height, len| TransferredImageBitmap {
            width,
            height,
            premultiplied: true,
            data: crate::RelayBuffer::copy_from_slice(&vec![0; len]),
        };
        let with_bmp = |image_bitmaps| TransferableMessage {
            message: CloneableMessage {
                image_bitmaps,
                ..Default::default()
            },
            ..Default::default()
        };
        let valid = with_bmp(vec![bmp(2, 3, 24)]);
        assert!(valid.check());
        assert_eq!(valid.held_len(), 24);
        assert!(!with_bmp(vec![bmp(0, 1, 0)]).check());
        assert!(!with_bmp(vec![bmp(1, 0, 0)]).check());
        let over_side = MAX_TRANSFERRED_IMAGE_BITMAP_SIDE + 1;
        let over_side_len = (over_side as usize) * 4;
        assert!(!with_bmp(vec![bmp(over_side, 1, over_side_len)]).check());
        assert!(!with_bmp(vec![bmp(1, over_side, over_side_len)]).check());
        assert!(!with_bmp(vec![bmp(2, 2, 12)]).check());
        assert!(!with_bmp(vec![bmp(u32::MAX, u32::MAX, 0)]).check());

        let with_canvas = |width, height| TransferableMessage {
            offscreen_canvases: vec![TransferredOffscreenCanvas { width, height }],
            ..Default::default()
        };
        assert!(with_canvas(0, 0).check());
        assert!(
            with_canvas(
                MAX_OFFSCREEN_CANVAS_DIMENSION,
                MAX_OFFSCREEN_CANVAS_DIMENSION
            )
            .check()
        );
        assert!(!with_canvas(MAX_OFFSCREEN_CANVAS_DIMENSION + 1, 1).check());
        assert!(!with_canvas(1, MAX_OFFSCREEN_CANVAS_DIMENSION + 1).check());

        let with_ports = |count, internal_port_count| TransferableMessage {
            ports: (0..count).map(|i| crate::PortId([i; 16])).collect(),
            internal_port_count,
            ..Default::default()
        };
        assert!(with_ports(0, 0).check());
        assert!(with_ports(2, 1).check());
        assert!(with_ports(2, 2).check());
        assert!(!with_ports(0, 1).check());
        assert!(!with_ports(2, 3).check());
        assert!(!with_ports(2, u32::MAX).check());
    }

    #[test]
    fn screen_info_sanitizes_invalid_values_and_normalizes_color_depth() {
        let dirty = ScreenInfo {
            rect: RectF::new(f32::NAN, f32::NEG_INFINITY, -100.0, f32::INFINITY),
            color_depth: 0,
        }
        .sanitized();
        assert_eq!(dirty.rect, RectF::new(0.0, 0.0, 0.0, 0.0));
        assert_eq!(dirty.color_depth, DEFAULT_SCREEN_COLOR_DEPTH);
        assert!(!dirty.is_portrait());

        let negative_origin = ScreenInfo {
            rect: RectF::new(-1920.0, 120.0, 1080.0, 1920.0),
            color_depth: 30,
        }
        .sanitized();
        assert_eq!(
            negative_origin.rect,
            RectF::new(-1920.0, 120.0, 1080.0, 1920.0)
        );
        assert_eq!(negative_origin.color_depth, 30);
        assert!(negative_origin.is_portrait());

        let square = ScreenInfo {
            rect: RectF::new(0.0, 0.0, 800.0, 800.0),
            color_depth: 24,
        };
        assert!(!square.is_portrait());

        assert_eq!(normalize_screen_color_depth(0), 24);
        assert_eq!(normalize_screen_color_depth(16), 16);
        assert_eq!(normalize_screen_color_depth(24), 24);
        assert_eq!(normalize_screen_color_depth(30), 30);
        assert_eq!(normalize_screen_color_depth(32), 24);
        assert_eq!(normalize_screen_color_depth(300), 24);
    }

    #[test]
    fn devtools_session_state_enforces_wire_and_agent_limits() {
        const { assert!(<DevToolsSessionState as crate::MaxWireLen>::IS_FULLY_BOUNDED) };

        let valid = DevToolsSessionState::try_encode(&DevToolsSessionStatePayload {
            agents: vec![("Page".to_owned(), "{}".to_owned())],
            engine: Some(BigBuffer::from(vec![1, 2, 3])),
        })
        .expect("small payload encodes");
        let decoded = valid.decode_validated().expect("valid payload");
        assert_eq!(decoded.agents.len(), 1);
        assert_eq!(decoded.engine.as_deref(), Some(&[1, 2, 3][..]));

        // Too many agent entries (> MAX_AGENTS) fits in wire budget but fails validation.
        let too_many_agents = DevToolsSessionState::try_encode(&DevToolsSessionStatePayload {
            agents: (0..=DevToolsSessionState::MAX_AGENTS)
                .map(|i| (format!("D{i}"), "{}".to_owned()))
                .collect(),
            engine: None,
        })
        .expect("65 small entries fit in wire budget");
        assert!(too_many_agents.decode_validated().is_none());

        // Exceeding MAX_BYTES by 1 fits in wire budget (so browser can raise
        // DevToolsSessionStateTooLarge) but fails logical validation.
        let over_max_bytes = DevToolsSessionState::try_encode(&DevToolsSessionStatePayload {
            agents: vec![(
                "Overlay".to_owned(),
                "x".repeat(DevToolsSessionState::MAX_BYTES + 1),
            )],
            engine: None,
        })
        .expect("MAX_BYTES + 1 fits in wire budget");
        assert!(over_max_bytes.decode_validated().is_none());

        // Exceeding wire budget is rejected at encoding time.
        let over_wire = DevToolsSessionState::try_encode(&DevToolsSessionStatePayload {
            agents: Vec::new(),
            engine: Some(BigBuffer::from(vec![
                0u8;
                MAX_DEVTOOLS_SESSION_STATE_WIRE_BYTES
                    + 1
            ])),
        });
        assert!(over_wire.is_err());
    }
}
