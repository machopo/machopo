//! Input events the browser forwards to a renderer (`blink::WebInputEvent`,
//! through `blink.mojom.WidgetInputHandler`). Coordinates are the web
//! contents' CSS px.

use gfx::PointF;
use serde::{Deserialize, Serialize};

use crate::MaxWireLen;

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
    /// the pointer is, in the web contents' CSS px; with `buttons` down and
    /// `modifiers` held.
    MouseWheel {
        x: f32,
        y: f32,
        delta: ScrollDelta,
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
        Self::MouseWheel {
            x,
            y,
            delta,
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
