//! The colors of one [`PredefinedColorSpace`] as those of another (what Skia does for Blink
//! as pixels of an `SkImage` are read into an `SkImageInfo` of another `SkColorSpace`).

use std::sync::LazyLock;

use base::numerics::saturated_cast;
use gfx::PredefinedColorSpace;

use crate::pixels::{premultiply, unpremultiply};

/// How light a channel is, from 0 to 1, for each of its bytes, and the byte for each of
/// [`STEPS`] and one lightnesses: both color spaces have sRGB's curve.
struct Curve {
    lightness: [f32; 256],
    byte: Vec<u8>,
}

/// So many that the darkest bytes, which are the closest together, are 20 of them apart.
const STEPS: u16 = u16::MAX;

static CURVE: LazyLock<Curve> = LazyLock::new(|| Curve {
    lightness: std::array::from_fn(|byte| {
        let value = saturated_cast::<u8, _>(byte);
        let value = f32::from(value) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }),
    byte: (0..=STEPS)
        .map(|step| {
            let lightness = f32::from(step) / f32::from(STEPS);
            let value = if lightness <= 0.003_130_8 {
                lightness * 12.92
            } else {
                1.055 * lightness.powf(1.0 / 2.4) - 0.055
            };
            saturated_cast((value * 255.0).round())
        })
        .collect(),
});

impl Curve {
    /// The nearest there is: none is darker than black, nor lighter than the lightest.
    fn byte(&self, lightness: f32) -> u8 {
        let step = (lightness * f32::from(STEPS)).round();
        self.byte[usize::from(saturated_cast::<u16, _>(step))]
    }
}

/// Of how much red, green and blue each of a color's three is, for one that is `from` a
/// color space and is to be of another: none if they are the same.
fn matrix(from: PredefinedColorSpace, to: PredefinedColorSpace) -> Option<[[f32; 3]; 3]> {
    use PredefinedColorSpace::{DisplayP3, Srgb};
    match (from, to) {
        (Srgb, Srgb) | (DisplayP3, DisplayP3) => None,
        (DisplayP3, Srgb) => Some([
            [1.224_940_2, -0.224_940_18, 0.0],
            [-0.042_056_955, 1.042_056_9, 0.0],
            [-0.019_637_555, -0.078_636_05, 1.098_273_6],
        ]),
        (Srgb, DisplayP3) => Some([
            [0.822_461_96, 0.177_538_04, 0.0],
            [0.033_194_2, 0.966_805_8, 0.0],
            [0.017_082_632, 0.072_397_44, 0.910_519_96],
        ]),
    }
}

/// `pixels`, of RGBA, a byte each, whose colors are `from` a color space, as they are in the
/// one they are `to` be of. Of one that it doesn't have, each of the three is as near as it
/// can be. `is_premultiplied` says whether they are multiplied by their alpha, which they are
/// after, too.
pub fn convert_colors(
    pixels: &mut [u8],
    is_premultiplied: bool,
    from: PredefinedColorSpace,
    to: PredefinedColorSpace,
) {
    let Some(matrix) = matrix(from, to) else {
        return;
    };
    let curve = &*CURVE;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [red, green, blue, alpha] = if is_premultiplied {
            unpremultiply(*pixel)
        } else {
            *pixel
        };
        let light = [red, green, blue].map(|byte| curve.lightness[usize::from(byte)]);
        let [red, green, blue] = matrix.map(|of| {
            let [red, green, blue] = std::array::from_fn(|at| of[at] * light[at]);
            curve.byte(red + green + blue)
        });
        let converted = [red, green, blue, alpha];
        *pixel = if is_premultiplied {
            premultiply(converted)
        } else {
            converted
        };
    }
}

#[cfg(test)]
mod tests {
    use computed_style::{ColorSpace, CssColor};

    use super::*;

    const SRGB: PredefinedColorSpace = PredefinedColorSpace::Srgb;
    const VIVID: PredefinedColorSpace = PredefinedColorSpace::DisplayP3;

    fn converted(
        pixel: [u8; 4],
        is_premultiplied: bool,
        from: PredefinedColorSpace,
        to: PredefinedColorSpace,
    ) -> [u8; 4] {
        // Two, and what is none any more.
        let mut pixels = [pixel, pixel].concat();
        pixels.push(7);
        convert_colors(&mut pixels, is_premultiplied, from, to);
        let (first, rest) = pixels.split_first_chunk().unwrap();
        assert_eq!(rest, [first.as_slice(), &[7]].concat());
        *first
    }

    /// As CSS has it, which converts one at a time.
    #[test]
    fn a_color_is_the_same_as_in_css() {
        let css = |space| match space {
            PredefinedColorSpace::Srgb => ColorSpace::Srgb,
            PredefinedColorSpace::DisplayP3 => ColorSpace::DisplayP3,
        };
        // Of the darkest a step is the most of a byte.
        let all: Vec<u8> = (0..24).chain([40, 77, 128, 200, 254, 255]).collect();
        for (from, to) in [(SRGB, VIVID), (VIVID, SRGB)] {
            for &red in &all {
                for &green in &all {
                    for &blue in &all {
                        let color = [red, green, blue].map(|byte| f32::from(byte) / 255.0);
                        let color = [color[0], color[1], color[2], 1.0];
                        let color = CssColor::new(css(from), color, 0).convert(css(to));
                        let [r, g, b, _] = color.components;
                        let wanted =
                            [r, g, b].map(|value| f64::from(value.clamp(0.0, 1.0)) * 255.0);
                        let [r, g, b, a] = converted([red, green, blue, 255], false, from, to);
                        for (is, wanted) in [r, g, b].into_iter().zip(wanted) {
                            let off = (f64::from(is) - wanted).abs();
                            assert!(
                                off < 0.53,
                                "{red} {green} {blue} {to:?}: {is}, not {wanted}"
                            );
                        }
                        assert_eq!(a, 255);
                    }
                }
            }
        }
    }

    #[test]
    fn a_color_that_there_is_not_is_the_nearest() {
        // What Chrome shows of it on a screen of sRGB.
        assert_eq!(
            converted([204, 77, 51, 255], false, VIVID, SRGB),
            [221, 64, 37, 255]
        );
        assert_eq!(
            converted([255, 0, 0, 255], false, VIVID, SRGB),
            [255, 0, 0, 255]
        );
        assert_eq!(
            converted([0, 255, 0, 255], false, VIVID, SRGB),
            [0, 255, 0, 255]
        );
        assert_eq!(
            converted([255, 0, 0, 255], false, SRGB, VIVID),
            [234, 51, 35, 255]
        );
    }

    #[test]
    fn a_gray_is_the_same_in_both() {
        for gray in 0..=255 {
            let pixel = [gray, gray, gray, 255];
            for (from, to) in [(SRGB, VIVID), (VIVID, SRGB), (SRGB, SRGB), (VIVID, VIVID)] {
                assert_eq!(converted(pixel, false, from, to), pixel);
            }
        }
    }

    #[test]
    fn what_is_multiplied_by_its_alpha_is_so_after() {
        assert_eq!(
            converted([255, 0, 0, 128], false, SRGB, VIVID),
            [234, 51, 35, 128]
        );
        // Half of each.
        assert_eq!(
            converted([128, 0, 0, 128], true, SRGB, VIVID),
            [117, 26, 18, 128]
        );
        assert_eq!(converted([9, 9, 9, 0], true, SRGB, VIVID), [0; 4]);
        // They stay as they are, though no color is so much of its alpha.
        assert_eq!(
            converted([200, 0, 0, 100], true, VIVID, VIVID),
            [200, 0, 0, 100]
        );
    }
}
