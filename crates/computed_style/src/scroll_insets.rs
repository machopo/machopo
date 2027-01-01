//! How a scroll container and what it scrolls to keep away from its edges
//! (css-scroll-snap 1's `scroll-padding` and `scroll-margin`), and whether
//! what it can't scroll goes on to the one around it (css-overscroll-behavior
//! 1).

use std::sync::Arc;

use gfx::{RectF, SizeF};

use crate::{ComputedStyle, LengthPercentageOrAuto, Sides};

/// `overscroll-behavior-x` and `-y`: whether scrolling past an edge goes on
/// to the scroll container around this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverscrollBehavior {
    Auto,
    /// `auto`, said by name.
    Chain,
    /// It doesn't go on; the container's own effect at the edge stays.
    Contain,
    /// Nor is there an effect at the edge. machopo has none: as `contain`.
    None,
}

impl OverscrollBehavior {
    /// Whether what this container can't scroll goes on to the one around it
    /// (cc's `OverscrollBehavior::PropagatesXScroll`).
    pub fn propagates(self) -> bool {
        match self {
            Self::Auto | Self::Chain => true,
            Self::Contain | Self::None => false,
        }
    }
}

/// The `scroll-margin-*` and `scroll-padding-*` longhands: few elements have
/// any.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollInsets {
    /// How much larger the element is to what scrolls it into view, in px;
    /// smaller where negative.
    pub margin: Sides<f32>,
    /// How much of the container's port, from each edge, something is in the
    /// way of: percentages are of the port; `auto` is 0.
    pub padding: Sides<LengthPercentageOrAuto>,
}

impl ScrollInsets {
    pub fn initial() -> Self {
        Self {
            margin: Sides::all(0.0),
            padding: Sides {
                top: LengthPercentageOrAuto::Auto,
                right: LengthPercentageOrAuto::Auto,
                bottom: LengthPercentageOrAuto::Auto,
                left: LengthPercentageOrAuto::Auto,
            },
        }
    }

    /// `port` without the `scroll-padding`: where what is scrolled into view
    /// should be (css-scroll-snap's optimal viewing region, Blink's
    /// `VisibleScrollSnapportRect`). Where there is more padding than port,
    /// the top and the left have theirs first, and nothing is left between.
    pub fn optimal_viewing_region(&self, port: RectF) -> RectF {
        let inset = |padding: &LengthPercentageOrAuto, basis: f32, left: f32| match padding {
            LengthPercentageOrAuto::Auto => 0.0,
            LengthPercentageOrAuto::LengthPercentage(padding) => {
                padding.resolve(basis).clamp(0.0, left.max(0.0))
            }
        };
        let SizeF { width, height } = port.size();
        let top = inset(&self.padding.top, height, height);
        let bottom = inset(&self.padding.bottom, height, height - top);
        let left = inset(&self.padding.left, width, width);
        let right = inset(&self.padding.right, width, width - left);
        RectF::new(
            port.x + left,
            port.y + top,
            width - left - right,
            height - top - bottom,
        )
    }

    /// `rect`, the element's, with its `scroll-margin` around it: what is
    /// scrolled into view (css-scroll-snap's scroll snap area).
    pub fn outset(&self, rect: RectF) -> RectF {
        let margin = &self.margin;
        RectF::new(
            rect.x - margin.left,
            rect.y - margin.top,
            rect.width + margin.left + margin.right,
            rect.height + margin.top + margin.bottom,
        )
    }
}

impl ComputedStyle {
    /// `scroll-margin` and `scroll-padding`, to set one: this style's own
    /// copy.
    pub fn scroll_insets_mut(&mut self) -> &mut ScrollInsets {
        Arc::make_mut(&mut self.rare_mut().scroll_insets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LengthPercentage;

    fn padding(top: f32, right: f32, bottom: f32, left: f32) -> ScrollInsets {
        let px = |v| LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(v));
        ScrollInsets {
            padding: Sides {
                top: px(top),
                right: px(right),
                bottom: px(bottom),
                left: px(left),
            },
            ..ScrollInsets::initial()
        }
    }

    #[test]
    fn contain_and_none_keep_what_is_left() {
        let goes_on = [
            (OverscrollBehavior::Auto, true),
            (OverscrollBehavior::Chain, true),
            (OverscrollBehavior::Contain, false),
            (OverscrollBehavior::None, false),
        ];
        for (behavior, propagates) in goes_on {
            assert_eq!(behavior.propagates(), propagates, "{behavior:?}");
        }
    }

    #[test]
    fn scroll_padding_leaves_what_is_between() {
        let port = RectF::new(5.0, 7.0, 100.0, 200.0);
        assert_eq!(ScrollInsets::initial().optimal_viewing_region(port), port);
        assert_eq!(
            padding(10.0, 20.0, 30.0, 40.0).optimal_viewing_region(port),
            RectF::new(45.0, 17.0, 40.0, 160.0)
        );
    }

    #[test]
    fn percentages_are_of_their_own_axis() {
        let percent = LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Percent(10.0));
        let insets = ScrollInsets {
            padding: Sides {
                top: percent.clone(),
                right: percent.clone(),
                bottom: percent.clone(),
                left: percent,
            },
            ..ScrollInsets::initial()
        };
        assert_eq!(
            insets.optimal_viewing_region(RectF::new(0.0, 0.0, 100.0, 200.0)),
            RectF::new(10.0, 20.0, 80.0, 160.0)
        );
    }

    #[test]
    fn the_top_and_the_left_have_theirs_first() {
        let port = RectF::new(0.0, 0.0, 100.0, 200.0);
        // 150 and then 50 of the bottom's 150; 60 and then 40 of 60.
        assert_eq!(
            padding(150.0, 60.0, 150.0, 60.0).optimal_viewing_region(port),
            RectF::new(60.0, 150.0, 0.0, 0.0)
        );
        // More than all of it by themselves.
        assert_eq!(
            padding(500.0, 10.0, 10.0, 500.0).optimal_viewing_region(port),
            RectF::new(100.0, 200.0, 0.0, 0.0)
        );
    }

    #[test]
    fn scroll_margin_is_around_the_element() {
        let insets = ScrollInsets {
            margin: Sides {
                top: 1.0,
                right: 2.0,
                bottom: 3.0,
                left: -4.0,
            },
            ..ScrollInsets::initial()
        };
        assert_eq!(
            insets.outset(RectF::new(10.0, 20.0, 30.0, 40.0)),
            RectF::new(14.0, 19.0, 28.0, 44.0)
        );
    }
}
