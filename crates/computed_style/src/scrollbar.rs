//! The scrollbars of a scroll container: css-scrollbars 1's
//! `scrollbar-width` and `scrollbar-color`, css-overflow 3's
//! `scrollbar-gutter`, and what its `::-webkit-scrollbar` rules come to.

use std::sync::Arc;

use gfx::{ScrollbarBarStyle, ScrollbarStyle, ScrollbarThickness, ScrollbarThumbStyle};

use crate::{ComputedStyle, StyleColor};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarWidth {
    Auto,
    Thin,
    /// None is drawn; the container scrolls all the same.
    None,
}

/// `scrollbar-color`, but for `auto`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollbarColor {
    pub thumb: StyleColor,
    pub track: StyleColor,
}

/// Parsed and read back. machopo's scrollbars lie over the content, which
/// leaves no gutter to keep (as in the other browsers, with such).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarGutter {
    Auto,
    Stable,
    StableBothEdges,
}

impl ComputedStyle {
    /// What it says of its scrollbars: `None` for the browser's own. The
    /// standard properties count whenever one isn't `auto`, and then the
    /// `::-webkit-scrollbar` rules don't, whatever they say (Blink's
    /// `UsesStandardScrollbarStyle`).
    pub fn scrollbars(&self) -> Option<Arc<ScrollbarStyle>> {
        if self.uses_standard_scrollbar_style() {
            Some(Arc::new(self.standard_scrollbars()))
        } else {
            self.rare.webkit_scrollbars.clone()
        }
    }

    /// What `root`, a document's root element, and `body`, its `<body>`, say
    /// of the viewport's scrollbars. The standard properties are the root
    /// element's alone; of the `::-webkit-scrollbar` rules, `<body>`'s come
    /// first (Blink's `PaintLayerScrollableArea`'s
    /// `ScrollbarStyleSource`).
    pub fn viewport_scrollbars(root: &Self, body: Option<&Self>) -> Option<Arc<ScrollbarStyle>> {
        if root.uses_standard_scrollbar_style() {
            return Some(Arc::new(root.standard_scrollbars()));
        }
        body.filter(|body| !body.uses_standard_scrollbar_style())
            .and_then(|body| body.rare.webkit_scrollbars.clone())
            .or_else(|| root.rare.webkit_scrollbars.clone())
    }

    /// Whether the standard properties say how its scrollbars look.
    pub fn uses_standard_scrollbar_style(&self) -> bool {
        self.rare.scrollbar_width != ScrollbarWidth::Auto
            || self.rare_inherited.scrollbar_color.is_some()
    }

    fn standard_scrollbars(&self) -> ScrollbarStyle {
        let colors = self.rare_inherited.scrollbar_color.as_deref();
        ScrollbarStyle::uniform(ScrollbarBarStyle {
            thickness: match self.rare.scrollbar_width {
                ScrollbarWidth::Auto => ScrollbarThickness::Auto,
                ScrollbarWidth::Thin => ScrollbarThickness::Thin,
                ScrollbarWidth::None => ScrollbarThickness::None,
            },
            thumb: colors.map(|colors| {
                ScrollbarThumbStyle::of_color(colors.thumb.resolve_srgb(&self.color))
            }),
            track: colors.map(|colors| colors.track.resolve_srgb(&self.color)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(width: ScrollbarWidth, webkit: f32) -> ComputedStyle {
        let mut style = ComputedStyle::initial();
        let rare = style.rare_mut();
        rare.scrollbar_width = width;
        rare.webkit_scrollbars = Some(Arc::new(ScrollbarStyle::uniform(ScrollbarBarStyle {
            thickness: ScrollbarThickness::Px(webkit),
            ..Default::default()
        })));
        style
    }

    /// An animation may have given `<body>` a standard property beside what
    /// its rules come to.
    #[test]
    fn the_viewports_scrollbars() {
        use ScrollbarThickness::{None as Hidden, Px, Thin};
        use ScrollbarWidth::{self as Width, Auto};
        let initial = ComputedStyle::initial();
        let thickness = |root: &ComputedStyle, body: Option<&ComputedStyle>| {
            ComputedStyle::viewport_scrollbars(root, body).map(|style| style.vertical.thickness)
        };
        let root = with(Auto, 1.0);
        assert_eq!(thickness(&initial, Some(&initial)), None);
        assert_eq!(thickness(&root, None), Some(Px(1.0)));
        assert_eq!(thickness(&root, Some(&initial)), Some(Px(1.0)));
        assert_eq!(thickness(&root, Some(&with(Auto, 2.0))), Some(Px(2.0)));
        assert_eq!(
            thickness(&root, Some(&with(Width::Thin, 2.0))),
            Some(Px(1.0))
        );
        assert_eq!(
            thickness(&with(Width::None, 1.0), Some(&with(Auto, 2.0))),
            Some(Hidden)
        );
        assert_eq!(
            thickness(&with(Width::Thin, 1.0), Some(&with(Width::None, 2.0))),
            Some(Thin)
        );
    }
}
