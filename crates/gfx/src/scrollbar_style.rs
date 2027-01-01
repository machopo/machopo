//! How a page has a scroller's scrollbars look (css-scrollbars 1, and what
//! of `::-webkit-scrollbar` fits a bar that lies over the content): what the
//! main thread makes of its style and the compositor draws.

use crate::Color;

/// What a page says of one scroller's scrollbars. A scroller it says nothing
/// of has none, and gets the browser's own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarStyle {
    pub vertical: ScrollbarBarStyle,
    pub horizontal: ScrollbarBarStyle,
}

/// One bar's. Where it says nothing (`None`), the browser's own.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollbarBarStyle {
    pub thickness: ScrollbarThickness,
    pub thumb: Option<ScrollbarThumbStyle>,
    /// What the track is filled with, where the bar shows one.
    pub track: Option<Color>,
}

/// How thick a bar is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ScrollbarThickness {
    /// The browser's own, thicker under the pointer.
    #[default]
    Auto,
    /// A thinner one of the browser's own (`scrollbar-width: thin`).
    Thin,
    /// No bar: neither drawn nor there for the pointer. The content scrolls
    /// all the same.
    None,
    /// This many CSS px, under the pointer too.
    Px(f32),
}

/// A bar's thumb.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarThumbStyle {
    pub color: Color,
    /// Under the pointer, and held by it.
    pub hovered: Color,
    pub active: Color,
    /// How far its corners are rounded, in CSS px; `None`: as far as they go.
    pub radius: Option<f32>,
    /// How much narrower than the bar it is, on both sides together, in CSS
    /// px.
    pub inset: f32,
}

impl ScrollbarThumbStyle {
    /// A thumb of one color, whatever the pointer does.
    pub fn of_color(color: Color) -> Self {
        Self {
            color,
            hovered: color,
            active: color,
            radius: None,
            inset: 0.0,
        }
    }
}

impl ScrollbarStyle {
    /// Both bars alike, as css-scrollbars' properties have them.
    pub fn uniform(bar: ScrollbarBarStyle) -> Self {
        Self {
            vertical: bar,
            horizontal: bar,
        }
    }
}
