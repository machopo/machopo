//! How a page has pixels in its arrays, and as what they go to the GPU process: row after
//! row with nothing between them (Blink's `WebGLImageConversion`).

use std::ops::Range;

use base::numerics::clamp_round;
use bytemuck::NoUninit;
use half::f16;
use protocol::webgl::{MAX_DATA_BYTES, PixelStoreParams};

use crate::gl;

/// Where a page has rows of pixels, of one layer after another: as many layers as it means,
/// and of each as many rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    /// How many bytes one has.
    pub(crate) row: usize,
    /// From one row's beginning to the next one's.
    pub(crate) stride: usize,
    /// The same of layers.
    layer: usize,
    height: usize,
    depth: usize,
    /// Where the first row of the first layer begins.
    first: usize,
    /// All after it is before it, and not behind.
    is_backwards: bool,
    /// Till the end of the one that is the farthest.
    pub(crate) len: usize,
}

impl Layout {
    /// Of `width`, `height` and `depth` pixels of so many bytes each, which are as `params`
    /// says. None if they aren't: more of a row or of a layer is meant than it has, or no
    /// memory is so large.
    pub(crate) fn new(
        pixel: usize,
        [width, height, depth]: [usize; 3],
        params: &PixelStoreParams,
    ) -> Option<Self> {
        let of = |number| usize::try_from(number).ok();
        // Each has as much as is meant of it, if the page says nothing else.
        let or = |number, all| match of(number)? {
            0 => Some(all),
            number => Some(number),
        };
        let row_length = or(params.row_length, width)?;
        let image_height = or(params.image_height, height)?;
        let (skip_pixels, skip_rows) = (of(params.skip_pixels)?, of(params.skip_rows)?);
        if skip_pixels.checked_add(width)? > row_length {
            return None;
        }
        let stride = pixel
            .checked_mul(row_length)?
            .checked_next_multiple_of(of(params.alignment)?)?;
        let layer = stride.checked_mul(image_height)?;
        let first = layer
            .checked_mul(of(params.skip_images)?)?
            .checked_add(stride.checked_mul(skip_rows)?)?
            .checked_add(pixel.checked_mul(skip_pixels)?)?;
        let row = pixel.checked_mul(width)?;
        let len = if row == 0 || height == 0 || depth == 0 {
            // Nothing is read, whatever comes before.
            0
        } else {
            layer
                .checked_mul(depth.saturating_sub(1))?
                .checked_add(stride.checked_mul(height.saturating_sub(1))?)?
                .checked_add(first)?
                .checked_add(row)?
        };
        Some(Self {
            row,
            stride,
            layer,
            height,
            depth,
            first,
            is_backwards: false,
            len,
        })
    }

    /// Of `wanted` pixels of an image that has `size`, of four bytes each with nothing between
    /// them: `params` says from where on, and how many rows a layer is after another. The
    /// image's last row is the first if it `is_flipped`. None if it isn't as large.
    pub(crate) fn of_source(
        size: [usize; 2],
        wanted: [usize; 3],
        params: &PixelStoreParams,
        is_flipped: bool,
    ) -> Option<Self> {
        const PIXEL: usize = 4;
        let ([width, height], [.., depth]) = (size, wanted);
        let params = PixelStoreParams {
            alignment: 1,
            row_length: i32::try_from(width).ok()?,
            skip_images: 0,
            ..*params
        };
        let mut layout = Self::new(PIXEL, wanted, &params)?;
        if layout.len > layout.stride.checked_mul(height)? || depth == 0 {
            return None;
        }
        if is_flipped {
            // The first is as far from the end as it was from the beginning.
            let skipped = usize::try_from(params.skip_rows).ok()?;
            let first = height.checked_sub(1)?.checked_sub(skipped)?;
            let within_row = usize::try_from(params.skip_pixels).ok()?;
            layout.first = first
                .checked_mul(layout.stride)?
                .checked_add(within_row.checked_mul(PIXEL)?)?;
            layout.is_backwards = true;
        }
        Some(layout)
    }

    /// The same with the last row first, which only one layer may have.
    pub(crate) fn flipped(self) -> Self {
        let last = self.stride.saturating_mul(self.height.saturating_sub(1));
        Self {
            // No later than `len`, which there is.
            first: self.first.saturating_add(last),
            is_backwards: true,
            ..self
        }
    }

    /// Where a row of a layer begins.
    pub(crate) fn start(&self, layer: usize, row: usize) -> usize {
        // Within `len`, which there is.
        let on = self.layer.saturating_mul(layer);
        let on = on.saturating_add(self.stride.saturating_mul(row));
        if self.is_backwards {
            self.first.saturating_sub(on)
        } else {
            self.first.saturating_add(on)
        }
    }

    /// What of it goes in one command each: as many layers as that has room for, or else as
    /// many rows of one. None if there are no pixels.
    pub(crate) fn pieces(&self) -> Vec<Piece> {
        if self.len == 0 {
            return Vec::new();
        }
        let of_layer = self.row.saturating_mul(self.height);
        let at_a_time = |bytes| MAX_DATA_BYTES.checked_div(bytes).unwrap_or(0);
        if let layers @ 1.. = at_a_time(of_layer) {
            let all = split(self.depth, layers);
            let all = all.map(|layers| Piece {
                layers,
                rows: 0..self.height,
            });
            return all.collect();
        }
        let rows = at_a_time(self.row).max(1);
        let of_each = |layer: usize| {
            split(self.height, rows).map(move |rows| Piece {
                layers: layer..layer.saturating_add(1),
                rows,
            })
        };
        (0..self.depth).flat_map(of_each).collect()
    }
}

/// `0..end`, `at_a_time`, which isn't 0.
fn split(end: usize, at_a_time: usize) -> impl Iterator<Item = Range<usize>> {
    (0..end)
        .step_by(at_a_time)
        .map(move |start| start..start.saturating_add(at_a_time).min(end))
}

/// Some of a texture's pixels: `rows` of each of `layers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Piece {
    pub(crate) layers: Range<usize>,
    pub(crate) rows: Range<usize>,
}

/// What a page has for a texture, as `pixelStorei` says that it is to be taken.
pub(crate) struct Rows<'a> {
    /// As long as `layout` says.
    pub(crate) bytes: &'a [u8],
    pub(crate) layout: Layout,
    pub(crate) change: Change,
}

/// What becomes of pixels before a texture has them.
#[derive(Clone, Copy)]
pub(crate) enum Change {
    Nothing,
    /// They are multiplied by their alpha.
    Premultiply(fn(&mut [u8])),
    /// They are of four bytes, and appended as the texture's format has them.
    Pack(Pack),
}

type Pack = fn(&[u8], &mut Vec<u8>);

impl Rows<'_> {
    /// Those of `piece`, one after another as they go: in `scratch`, unless the page has
    /// them just so.
    pub(crate) fn get<'b>(&'b self, piece: &Piece, scratch: &'b mut Vec<u8>) -> &'b [u8] {
        let Piece { layers, rows } = piece;
        let layout = &self.layout;
        let of_layer = layout.row.saturating_mul(rows.len());
        let is_one_run = !layout.is_backwards
            && (rows.len() == 1 || layout.stride == layout.row)
            && (layers.len() == 1 || layout.layer == of_layer);
        if is_one_run && matches!(self.change, Change::Nothing) {
            let start = layout.start(layers.start, rows.start);
            return self.of(start, of_layer.saturating_mul(layers.len()));
        }
        scratch.clear();
        for layer in layers.clone() {
            for row in rows.clone() {
                let row = self.of(layout.start(layer, row), layout.row);
                match self.change {
                    Change::Pack(pack) => pack(row, scratch),
                    Change::Nothing | Change::Premultiply(_) => scratch.extend_from_slice(row),
                }
            }
        }
        if let Change::Premultiply(premultiply) = self.change {
            premultiply(scratch);
        }
        scratch
    }

    fn of(&self, start: usize, len: usize) -> &[u8] {
        let from = self.bytes.get(start..).unwrap_or_default();
        from.get(..len).unwrap_or(from)
    }
}

/// How pixels of four bytes, RGBA, are had as `format` and `kind`, as a page may have them:
/// gray is their red, and each part has its first bits (Blink's and Firefox').
pub(crate) fn from_rgba(format: u32, kind: u32) -> Change {
    Change::Pack(match kind {
        gl::UNSIGNED_BYTE if matches!(format, gl::RGBA | gl::RGBA_INTEGER | gl::SRGB_ALPHA) => {
            return Change::Nothing;
        }
        gl::FLOAT => parts_of::<f32>(format),
        gl::HALF_FLOAT | gl::HALF_FLOAT_OES => parts_of::<Half>(format),
        gl::UNSIGNED_SHORT_5_6_5 => |from, to| {
            pack(from, to, |[red, green, blue, _]| {
                [first(red, 5) << 11 | first(green, 6) << 5 | first(blue, 5)]
            });
        },
        gl::UNSIGNED_SHORT_4_4_4_4 => |from, to| {
            pack(from, to, |pixel| {
                let [red, green, blue, alpha] = pixel.map(|part| first(part, 4));
                [red << 12 | green << 8 | blue << 4 | alpha]
            });
        },
        gl::UNSIGNED_SHORT_5_5_5_1 => |from, to| {
            pack(from, to, |[red, green, blue, alpha]| {
                let [red, green, blue] = [red, green, blue].map(|part| first(part, 5));
                [red << 11 | green << 6 | blue << 1 | first(alpha, 1)]
            });
        },
        // It has more bits than a byte: that is no less than the byte is.
        gl::UNSIGNED_INT_2_10_10_10_REV => |from, to| {
            pack(from, to, |[red, green, blue, alpha]| {
                let of = |part: u8, most: u32| u32::from(part).saturating_mul(most) / 255;
                let [red, green, blue] = [red, green, blue].map(|part| of(part, 1023));
                [red | green << 10 | blue << 20 | of(alpha, 3) << 30]
            });
        },
        _ => parts_of::<u8>(format),
    })
}

/// How a texture has a part of a pixel that is a byte in an image.
trait Part: NoUninit {
    fn of(byte: u8) -> Self;
}

impl Part for u8 {
    fn of(byte: u8) -> Self {
        byte
    }
}

impl Part for f32 {
    fn of(byte: u8) -> Self {
        Self::from(byte) / 255.0
    }
}

/// A float of 16 bits.
#[derive(Clone, Copy, NoUninit)]
#[repr(transparent)]
struct Half([u8; 2]);

impl Part for Half {
    fn of(byte: u8) -> Self {
        Self(f16::from_f32(f32::of(byte)).to_ne_bytes())
    }
}

/// Those that `format` has, each as `P`.
fn parts_of<P: Part>(format: u32) -> Pack {
    match format {
        gl::ALPHA => |from, to| pack(from, to, |[.., alpha]| [P::of(alpha)]),
        gl::LUMINANCE | gl::RED | gl::RED_INTEGER => {
            |from, to| pack(from, to, |[red, ..]| [P::of(red)])
        }
        gl::LUMINANCE_ALPHA => {
            |from, to| pack(from, to, |[red, .., alpha]| [red, alpha].map(P::of))
        }
        gl::RG | gl::RG_INTEGER => {
            |from, to| pack(from, to, |[red, green, ..]| [red, green].map(P::of))
        }
        gl::RGB | gl::RGB_INTEGER | gl::SRGB => |from, to| {
            pack(from, to, |[red, green, blue, _]| {
                [red, green, blue].map(P::of)
            })
        },
        _ => |from, to| pack(from, to, |pixel| pixel.map(P::of)),
    }
}

/// The first `bits` of `byte`.
fn first(byte: u8, bits: u32) -> u16 {
    u16::from(byte) >> 8_u32.saturating_sub(bits)
}

/// Appends each of the pixels that `from` are to `to`, as `of` has it.
fn pack<T: NoUninit, const N: usize>(
    from: &[u8],
    to: &mut Vec<u8>,
    of: impl Fn([u8; 4]) -> [T; N],
) {
    let pixels = from.as_chunks().0;
    let start = to.len();
    let size = size_of::<[T; N]>();
    to.resize(start.saturating_add(pixels.len().saturating_mul(size)), 0);
    let packed = to.get_mut(start..).unwrap_or_default();
    for (to, from) in packed.chunks_exact_mut(size).zip(pixels) {
        to.copy_from_slice(bytemuck::cast_slice(&of(*from)));
    }
}

/// What multiplies pixels by their alpha, if they have both.
pub(crate) fn premultiply(format: u32, kind: u32) -> Change {
    let of_all = match format {
        gl::RGBA | gl::RGBA_INTEGER | gl::SRGB_ALPHA => by_alpha_of::<4>(kind),
        gl::LUMINANCE_ALPHA => by_alpha_of::<2>(kind),
        _ => None,
    };
    let of_all = of_all.or(match kind {
        gl::UNSIGNED_SHORT_4_4_4_4 => Some(|pixels| {
            numbers(pixels, |bytes| {
                let pixel = u16::from_ne_bytes(bytes);
                let alpha = pixel & 0xF;
                let colors = [12, 8, 4].map(|shift| {
                    let color = scaled((pixel >> shift & 0xF).into(), alpha.into(), 0xF);
                    u16::try_from(color).unwrap_or(0xF) << shift
                });
                colors
                    .into_iter()
                    .fold(alpha, |all, color| all | color)
                    .to_ne_bytes()
            });
        }),
        gl::UNSIGNED_SHORT_5_5_5_1 => Some(|pixels| {
            numbers(pixels, |bytes| {
                let is_there = u16::from_ne_bytes(bytes) & 1 != 0;
                if is_there { bytes } else { [0; 2] }
            });
        }),
        gl::UNSIGNED_INT_2_10_10_10_REV => Some(|pixels| {
            numbers(pixels, |bytes| {
                let pixel = u32::from_ne_bytes(bytes);
                let alpha = pixel >> 30;
                let colors =
                    [0, 10, 20].map(|shift| scaled(pixel >> shift & 0x3FF, alpha, 3) << shift);
                colors
                    .into_iter()
                    .fold(alpha << 30, |all, color| all | color)
                    .to_ne_bytes()
            });
        }),
        _ => None,
    });
    of_all.map_or(Change::Nothing, Change::Premultiply)
}

/// Of pixels of `N` parts of `kind`, the last of which is the alpha.
fn by_alpha_of<const N: usize>(kind: u32) -> Option<fn(&mut [u8])> {
    Some(match kind {
        gl::BYTE => by_alpha::<i8, 1, N>,
        gl::UNSIGNED_BYTE => by_alpha::<u8, 1, N>,
        gl::SHORT => by_alpha::<i16, 2, N>,
        gl::UNSIGNED_SHORT => by_alpha::<u16, 2, N>,
        gl::INT => by_alpha::<i32, 4, N>,
        gl::UNSIGNED_INT => by_alpha::<u32, 4, N>,
        gl::HALF_FLOAT | gl::HALF_FLOAT_OES => by_alpha::<f16, 2, N>,
        gl::FLOAT => by_alpha::<f32, 4, N>,
        _ => return None,
    })
}

fn by_alpha<T: Scaled<S>, const S: usize, const N: usize>(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<S>().0.as_chunks_mut::<N>().0 {
        if let Some((alpha, colors)) = pixel.split_last_mut() {
            let alpha = T::from_ne_bytes(*alpha);
            for color in colors {
                *color = T::from_ne_bytes(*color).by(alpha).to_ne_bytes();
            }
        }
    }
}

/// A part of a pixel, of `S` bytes, that can be multiplied by its alpha.
trait Scaled<const S: usize>: Copy {
    fn from_ne_bytes(bytes: [u8; S]) -> Self;
    fn to_ne_bytes(self) -> [u8; S];
    fn by(self, alpha: Self) -> Self;
}

/// `$type`, whose product with an alpha is what `$by` has it as.
macro_rules! can_be_scaled {
    ($($type:ty: $size:literal, $by:expr;)*) => {$(
        impl Scaled<$size> for $type {
            fn from_ne_bytes(bytes: [u8; $size]) -> Self {
                Self::from_ne_bytes(bytes)
            }
            fn to_ne_bytes(self) -> [u8; $size] {
                self.to_ne_bytes()
            }
            fn by(self, alpha: Self) -> Self {
                $by(self, alpha)
            }
        }
    )*};
}

can_be_scaled! {
    // Most pages' pixels are of these.
    u8: 1, |color: u8, alpha: u8| {
        u8::try_from(scaled(color.into(), alpha.into(), 0xFF)).unwrap_or(u8::MAX)
    };
    u16: 2, |color, alpha| clamp_round(share(color, alpha, u16::MAX));
    u32: 4, |color, alpha| clamp_round(share(color, alpha, u32::MAX));
    // The least one is as far from 0 as the greatest.
    i8: 1, |color: i8, alpha: i8| {
        clamp_round(share(color.max(-i8::MAX), alpha.max(-i8::MAX), i8::MAX))
    };
    i16: 2, |color: i16, alpha: i16| {
        clamp_round(share(color.max(-i16::MAX), alpha.max(-i16::MAX), i16::MAX))
    };
    i32: 4, |color: i32, alpha: i32| {
        clamp_round(share(color.max(-i32::MAX), alpha.max(-i32::MAX), i32::MAX))
    };
    f16: 2, |color: f16, alpha: f16| f16::from_f32(color.to_f32() * alpha.to_f32());
    f32: 4, |color, alpha| color * alpha;
}

/// `color` by `alpha`, of which `most` is all.
fn share<T: Into<f64>>(color: T, alpha: T, most: T) -> f64 {
    color.into() * alpha.into() / most.into()
}

/// The same of whole numbers of few bits: the nearest there is.
fn scaled(color: u32, alpha: u32, most: u32) -> u32 {
    let nearest = color.saturating_mul(alpha).saturating_add(most / 2);
    nearest.checked_div(most).unwrap_or(0)
}

/// `f` of each of the numbers that `pixels` are, as the machine has them.
fn numbers<const S: usize>(pixels: &mut [u8], f: impl Fn([u8; S]) -> [u8; S]) {
    for pixel in pixels.as_chunks_mut().0 {
        *pixel = f(*pixel);
    }
}
