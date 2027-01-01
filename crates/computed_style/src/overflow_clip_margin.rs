//! How far from its edges a box that clips what is in it does
//! (css-overflow 4's `overflow-clip-margin`).

use crate::{BackgroundBox, Sides};

/// `overflow-clip-margin` (Blink's `StyleOverflowClipMargin`): one of the
/// box's boxes, and how far out from its edges the clip is; in from them
/// where negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverflowClipMargin {
    pub reference_box: BackgroundBox,
    pub margin: f32,
}

impl OverflowClipMargin {
    pub const fn initial() -> Self {
        Self {
            reference_box: BackgroundBox::PaddingBox,
            margin: 0.0,
        }
    }

    /// How far out from the padding box, where a box clips without it, the
    /// clip is on each side of a box with these borders and this padding.
    pub fn outsets(&self, border: Sides<f32>, padding: Sides<f32>) -> Sides<f32> {
        let side = |border: f32, padding: f32| {
            self.margin
                + match self.reference_box {
                    BackgroundBox::BorderBox => border,
                    BackgroundBox::PaddingBox => 0.0,
                    BackgroundBox::ContentBox => -padding,
                }
        };
        Sides {
            top: side(border.top, padding.top),
            right: side(border.right, padding.right),
            bottom: side(border.bottom, padding.bottom),
            left: side(border.left, padding.left),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_box_is_measured_from_the_padding_box() {
        let border = Sides {
            top: 1.0,
            right: 2.0,
            bottom: 3.0,
            left: 4.0,
        };
        let padding = Sides {
            top: 10.0,
            right: 20.0,
            bottom: 30.0,
            left: 40.0,
        };
        let outsets = |reference_box, margin| {
            let out = OverflowClipMargin {
                reference_box,
                margin,
            }
            .outsets(border, padding);
            [out.top, out.right, out.bottom, out.left]
        };
        assert_eq!(
            outsets(BackgroundBox::PaddingBox, 5.0),
            [5.0, 5.0, 5.0, 5.0]
        );
        assert_eq!(
            outsets(BackgroundBox::BorderBox, -5.0),
            [-4.0, -3.0, -2.0, -1.0]
        );
        assert_eq!(
            outsets(BackgroundBox::ContentBox, 5.0),
            [-5.0, -15.0, -25.0, -35.0]
        );
        assert_eq!(
            OverflowClipMargin::initial().outsets(border, padding),
            Sides::all(0.0)
        );
    }
}
