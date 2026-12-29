//! How the pictures of a video are turned.

use serde::{Deserialize, Serialize};

use crate::{Size, SizeF, Transform};

/// How far a video's picture is to be turned to be upright, clockwise: a phone
/// writes them as its camera has them, however it is held (Chromium's
/// `media::VideoRotation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VideoRotation {
    #[default]
    None,
    Quarter,
    Half,
    ThreeQuarters,
}

impl VideoRotation {
    /// How large a picture of `size` is once it is turned.
    pub fn turned(self, size: Size) -> Size {
        match self {
            Self::None | Self::Half => size,
            Self::Quarter | Self::ThreeQuarters => Size::new(size.height, size.width),
        }
    }

    /// The size of a picture that fills `size` once it is turned.
    pub fn before(self, size: SizeF) -> SizeF {
        match self {
            Self::None | Self::Half => size,
            Self::Quarter | Self::ThreeQuarters => SizeF::new(size.height, size.width),
        }
    }

    /// What turns a picture, with its corner at the origin, so that it fills `size`
    /// from there.
    pub fn to_fill(self, size: SizeF) -> Transform {
        let (width, height) = (f64::from(size.width), f64::from(size.height));
        let (matrix, x, y) = match self {
            Self::None => return Transform::IDENTITY,
            Self::Quarter => ([0.0, 1.0, -1.0, 0.0], width, 0.0),
            Self::Half => ([-1.0, 0.0, 0.0, -1.0], width, height),
            Self::ThreeQuarters => ([0.0, -1.0, 1.0, 0.0], 0.0, height),
        };
        let [a, b, c, d] = matrix;
        Transform::from_2d_f64(a, b, c, d, x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PointF;

    /// Turned to fill a place of 60 by 40: each corner of the picture, from its top left
    /// clockwise, is at that of the place so many quarters on.
    #[test]
    fn a_picture_is_turned_to_fill_its_place() {
        use VideoRotation::{Half, None, Quarter, ThreeQuarters};
        let place = SizeF::new(60.0, 40.0);
        let corners = |size: SizeF| {
            [
                PointF::new(0.0, 0.0),
                PointF::new(size.width, 0.0),
                PointF::new(size.width, size.height),
                PointF::new(0.0, size.height),
            ]
        };
        for (quarters, rotation) in [None, Quarter, Half, ThreeQuarters].into_iter().enumerate() {
            let before = rotation.before(place);
            let is_turned = quarters % 2 == 1;
            let expected = if is_turned {
                SizeF::new(40.0, 60.0)
            } else {
                place
            };
            assert_eq!(before, expected, "{rotation:?}");
            let turn = rotation.to_fill(place);
            for (corner, point) in corners(before).into_iter().enumerate() {
                let at = turn.map_point_2d(point).unwrap();
                let expected = corners(place)[(corner + quarters) % 4];
                assert_eq!(at, expected, "{rotation:?}, corner {corner}");
            }
            let size = Size::new(3, 2);
            let turned = if is_turned { Size::new(2, 3) } else { size };
            assert_eq!(rotation.turned(size), turned, "{rotation:?}");
        }
    }
}
