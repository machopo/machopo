//! Input events the browser forwards to a renderer (`blink::WebInputEvent`,
//! through `blink.mojom.WidgetInputHandler`). Coordinates are the web
//! contents' CSS px.

use gfx::PointF;
use serde::{Deserialize, Serialize};

use crate::MaxWireLen;

/// Maximum UTF-8 byte length of a single IME preedit or commit string sent from
/// browser to renderer (`InputEvent::ImePreedit` / `InputEvent::ImeCommit`).
pub const MAX_IME_TEXT_BYTES: usize = 4_096;

/// Packs `text` into a [`crate::BoundedString<MAX_IME_TEXT_BYTES>`], truncating
/// cleanly at a UTF-8 character boundary if it exceeds [`MAX_IME_TEXT_BYTES`].
pub fn bounded_ime_text(text: &str) -> crate::BoundedString<MAX_IME_TEXT_BYTES> {
    if let Ok(bounded) = crate::BoundedString::<MAX_IME_TEXT_BYTES>::try_new(text) {
        return bounded;
    }
    let mut end = text.len().min(MAX_IME_TEXT_BYTES);
    while end > 0 && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    let capped = text.get(..end).unwrap_or("");
    crate::BoundedString::<MAX_IME_TEXT_BYTES>::try_new(capped)
        .unwrap_or_else(|_| crate::BoundedString::new())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum InputEvent {
    /// `WebMouseEvent` of type `kMouseMove`: the pointer moved to `x`, `y`,
    /// with `buttons` (the DOM's bits) down and `modifiers` held.
    MouseMove {
        x: f32,
        y: f32,
        buttons: u16,
        modifiers: Modifiers,
    },
    /// `kMouseDown`: `button` went down with the pointer at `x`, `y`, the
    /// `click_count`th press in a row (`WebMouseEvent::click_count`, which
    /// the platform layer counts); `buttons` are those down after it.
    MouseDown {
        x: f32,
        y: f32,
        button: MouseButton,
        buttons: u16,
        modifiers: Modifiers,
        click_count: u32,
    },
    /// `kMouseUp`: as `MouseDown`, with its press's `click_count`;
    /// `buttons` are those still down.
    MouseUp {
        x: f32,
        y: f32,
        button: MouseButton,
        buttons: u16,
        modifiers: Modifiers,
        click_count: u32,
    },
    /// `WebMouseWheelEvent`, from a wheel or a touchpad. `x` / `y`: where
    /// the pointer is, in the web contents' CSS px; `phase` carries the OS
    /// touch/trackpad gesture lifecycle when reported (`WheelPhase::None` for
    /// discrete wheels or automation); with `buttons` down and `modifiers` held.
    MouseWheel {
        x: f32,
        y: f32,
        delta: ScrollDelta,
        phase: WheelPhase,
        buttons: u16,
        modifiers: Modifiers,
    },
    /// Unconsumed wheel scroll delta bubbled from a cross-process child local
    /// root to its ancestor (`CrossProcessFrameConnector::BubbleScrollEvent`).
    /// Skips ancestor `wheel` event listeners and `wheel_event_handler_region`,
    /// scrolling ancestor containers and the viewport on the compositor fast
    /// path (or main thread for non-composited containers).
    BubbledScroll { x: f32, y: f32, delta: PointF },
    /// `WebMouseEvent` of type `kMouseLeave`: the pointer left this local
    /// root's viewport (into a child OOPIF, its parent, browser chrome, or
    /// outside the window). Clears `:hover`, `under_mouse`, and cached pointer
    /// position without dispatching a move or stealing the active cursor.
    MouseLeave,
    /// A key went down or up (`WebKeyboardEvent`); the page gets it unless
    /// it is one of the browser's shortcuts.
    Key(#[wire_len(legacy_unbounded)] KeyboardEvent),
    /// Unconsumed keyboard scroll bubbled from a cross-process child local
    /// root to its ancestor (`CrossProcessFrameConnector::BubbleScrollEvent`).
    /// Skips ancestor DOM `keydown` and scrolls along the ancestor chain
    /// starting at the remote `<iframe>` identified by `source`.
    BubbledKeyScroll {
        source: crate::RemoteFrameToken,
        key: KeyScrollKey,
        shift: bool,
    },
    /// Ongoing OS IME composition update (`Ime::Preedit`): `text` is the
    /// current preedit string (empty cancels active composition), and `cursor`
    /// is the optional UTF-8 byte range `(start, end)` within `text` marking
    /// the active clause or caret.
    ImePreedit {
        text: crate::BoundedString<MAX_IME_TEXT_BYTES>,
        cursor: Option<(u32, u32)>,
    },
    /// Finalized OS IME text (`Ime::Commit`): commits an active composition or
    /// inserts text directly when no composition is active.
    ImeCommit {
        text: crate::BoundedString<MAX_IME_TEXT_BYTES>,
    },
}

/// A scrolling key when nothing else consumes it (Blink's
/// `KeyboardEventManager::DefaultKeyboardEventHandler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum KeyScrollKey {
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    PageUp,
    PageDown,
    Space,
    Home,
    End,
}

impl KeyScrollKey {
    /// The scrolling key of a DOM `KeyboardEvent.key`, if it is one.
    pub fn from_dom_key(key: &str) -> Option<Self> {
        Some(match key {
            "ArrowUp" => Self::ArrowUp,
            "ArrowDown" => Self::ArrowDown,
            "ArrowLeft" => Self::ArrowLeft,
            "ArrowRight" => Self::ArrowRight,
            "PageUp" => Self::PageUp,
            "PageDown" => Self::PageDown,
            " " => Self::Space,
            "Home" => Self::Home,
            "End" => Self::End,
            _ => return None,
        })
    }

    /// The DOM `KeyboardEvent.key` string corresponding to this scrolling key.
    pub fn as_dom_key(self) -> &'static str {
        match self {
            Self::ArrowUp => "ArrowUp",
            Self::ArrowDown => "ArrowDown",
            Self::ArrowLeft => "ArrowLeft",
            Self::ArrowRight => "ArrowRight",
            Self::PageUp => "PageUp",
            Self::PageDown => "PageDown",
            Self::Space => " ",
            Self::Home => "Home",
            Self::End => "End",
        }
    }
}

impl InputEvent {
    /// The pointer moving to `x`, `y` with no button down.
    pub fn mouse_move(x: f32, y: f32) -> Self {
        Self::MouseMove {
            x,
            y,
            buttons: 0,
            modifiers: Modifiers::NONE,
        }
    }

    /// A wheel at `x`, `y`, no button down nor key held.
    pub fn wheel(x: f32, y: f32, delta: ScrollDelta) -> Self {
        Self::wheel_with_phase(x, y, delta, WheelPhase::None)
    }

    /// A wheel at `x`, `y` with an explicit gesture `phase`.
    pub fn wheel_with_phase(x: f32, y: f32, delta: ScrollDelta, phase: WheelPhase) -> Self {
        Self::MouseWheel {
            x,
            y,
            delta,
            phase,
            buttons: 0,
            modifiers: Modifiers::NONE,
        }
    }

    /// `button` going down alone, the first press of a series.
    pub fn mouse_down(x: f32, y: f32, button: MouseButton, modifiers: Modifiers) -> Self {
        Self::MouseDown {
            x,
            y,
            button,
            buttons: button.buttons_bit(),
            modifiers,
            click_count: 1,
        }
    }

    /// `button` going up with none left down, after `mouse_down`.
    pub fn mouse_up(x: f32, y: f32, button: MouseButton, modifiers: Modifiers) -> Self {
        Self::MouseUp {
            x,
            y,
            button,
            buttons: 0,
            modifiers,
            click_count: 1,
        }
    }
}

/// Single-use capability token minted by the browser for one trusted
/// clipboard shortcut (`Copy`, `Cut`, or `Paste`), bound in the browser's
/// `InputRouter` to the target `(RendererId, LocalFrameToken)` and revoked on
/// acknowledgment, consumption, timeout, or renderer loss. It is a number of
/// the browser's requests of that renderer (`RequestIds`, which start at
/// 1): a paste's is the number of its `DeliverClipboardPaste`, which the
/// renderer's failure of it names. `0` is never minted by the browser and
/// is rejected as `BadMessageReason::InvalidClipboardRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct ClipboardToken(pub u64);

/// Trusted clipboard shortcut recognized by both the browser (`InputRouter`)
/// and the renderer (`dom_api::editing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardAction {
    Copy,
    Cut,
    Paste,
}

/// Maps a DOM `keydown` (`key`, `modifiers`) to a clipboard shortcut for the
/// target platform (`mac`: macOS `Cmd` shortcuts vs Windows/Linux `Ctrl`/CUA
/// shortcuts). Shared across browser and renderer so token minting and
/// consumption always agree.
pub fn clipboard_shortcut(key: &str, modifiers: Modifiers, mac: bool) -> Option<ClipboardAction> {
    if mac {
        if modifiers.meta && !modifiers.ctrl && !modifiers.alt {
            if !modifiers.shift {
                if key.eq_ignore_ascii_case("c") {
                    return Some(ClipboardAction::Copy);
                }
                if key.eq_ignore_ascii_case("x") {
                    return Some(ClipboardAction::Cut);
                }
            }
            if key.eq_ignore_ascii_case("v") {
                return Some(ClipboardAction::Paste);
            }
        }
        return None;
    }

    if modifiers.ctrl && !modifiers.alt && !modifiers.meta {
        if !modifiers.shift {
            if key.eq_ignore_ascii_case("c") || key == "Insert" {
                return Some(ClipboardAction::Copy);
            }
            if key.eq_ignore_ascii_case("x") {
                return Some(ClipboardAction::Cut);
            }
        }
        if key.eq_ignore_ascii_case("v") {
            return Some(ClipboardAction::Paste);
        }
    }
    if modifiers.shift && !modifiers.ctrl && !modifiers.alt && !modifiers.meta {
        if key == "Delete" {
            return Some(ClipboardAction::Cut);
        }
        if key == "Insert" {
            return Some(ClipboardAction::Paste);
        }
    }
    None
}

/// `blink::WebKeyboardEvent` (Chromium's `NativeWebKeyboardEvent`, which the
/// platform layer fills in the browser process): what the page's
/// `KeyboardEvent` has, worked out from the platform's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct KeyboardEvent {
    /// Down (`kRawKeyDown`) or up (`kKeyUp`).
    pub down: bool,
    /// The DOM `key`: the character it types (`"a"`, `" "`), or the key's
    /// name (`"Enter"`, `"ArrowUp"`), `"Unidentified"` for one the platform
    /// doesn't name.
    #[wire_len(legacy_unbounded)]
    pub key: String,
    /// The DOM `code`: the physical key (`"KeyA"`, `"Space"`).
    #[wire_len(legacy_unbounded)]
    pub code: String,
    /// `windows_key_code`: the legacy `keyCode` (65 for A, 13 for Enter).
    pub key_code: u16,
    /// What it types, if anything (a `keypress`); empty for none.
    #[wire_len(legacy_unbounded)]
    pub text: String,
    /// `KeyboardEvent.location`: 0 standard, 1 left, 2 right, 3 numpad.
    pub location: u8,
    /// Held down and repeating.
    pub repeat: bool,
    pub modifiers: Modifiers,
    /// Single-use capability token minted by `browser::InputRouter` when this
    /// trusted `keydown` matches a clipboard shortcut (`Copy`/`Cut`/`Paste`);
    /// always `None` on non-clipboard keys and `keyup`.
    pub clipboard_token: Option<ClipboardToken>,
    /// Whether macOS shortcut conventions (`Cmd` primary / `Option` word)
    /// apply to this key event (stamped by `browser::InputRouter` from
    /// `BrowserView::set_mac`, defaulting to the host OS).
    pub mac_shortcuts: bool,
}

/// `WebInputEvent::Modifiers`: the keys held, as the platform reports
/// them (Cmd is `meta`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
        meta: false,
    };
}

/// `WebPointerProperties::Button`. Back and forward are the browser's
/// (they go through history), so they never reach the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum MouseButton {
    /// The primary button, usually the left one.
    Left,
    Middle,
    Right,
}

impl MouseButton {
    /// Its bit in `MouseEvent.buttons`: 1 the primary, 2 the secondary
    /// (right), 4 the auxiliary (middle).
    pub fn buttons_bit(self) -> u16 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
        }
    }
}

/// Lifecycle phase of a wheel or trackpad gesture (`blink::WebMouseWheelEvent::Phase`,
/// mapped from `winit::event::TouchPhase`). Fixed 1-byte wire representation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum WheelPhase {
    /// Discrete wheel or automation/test event without OS gesture phases.
    #[default]
    None,
    /// Touchpad gesture started (`TouchPhase::Started`).
    Started,
    /// Ongoing gesture or discrete wheel step (`TouchPhase::Moved`).
    Moved,
    /// Gesture ended normally (`TouchPhase::Ended`).
    Ended,
    /// Gesture cancelled (`TouchPhase::Cancelled`).
    Cancelled,
}

/// How far to scroll: positive is down and right, the way the content's
/// scroll offset grows.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum ScrollDelta {
    /// CSS px (touchpads).
    Pixels { x: f32, y: f32 },
    /// Lines (wheels); converted via [`PIXELS_PER_LINE`].
    Lines { x: f32, y: f32 },
}

/// How far a wheel line, or an arrow key, scrolls (Chromium's
/// `kPixelsPerLineStep`).
pub const PIXELS_PER_LINE: f32 = 40.0;

impl ScrollDelta {
    /// Resolves this delta to CSS pixels.
    pub fn to_pixels(self) -> PointF {
        match self {
            Self::Pixels { x, y } => PointF::new(x, y),
            Self::Lines { x, y } => PointF::new(x * PIXELS_PER_LINE, y * PIXELS_PER_LINE),
        }
    }
}
