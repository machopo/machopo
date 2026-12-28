//! How the pixels of a page's are in its arrays, and as what they go to the GPU process and
//! come from there: row after row with nothing between them (Blink's
//! `WebGLImageConversion`).

use std::ops::Range;

use crate::gl;

/// The arrays that a page has bytes in (`ArrayBufferView`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayKind {
    Uint8,
    Uint8Clamped,
    Uint16,
    /// One that no pixels are in.
    Other,
}

impl ArrayKind {
    /// Whether a page has pixels whose parts are of `kind` in it.
    pub(crate) fn holds(self, kind: u32) -> bool {
        match kind {
            gl::UNSIGNED_BYTE => matches!(self, Self::Uint8 | Self::Uint8Clamped),
            gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 | gl::UNSIGNED_SHORT_5_6_5 => {
                self == Self::Uint16
            }
            _ => false,
        }
    }
}

/// How the parts of a pixel are, which WebGL calls its type. Whether it is one.
pub(crate) fn is_kind(kind: u32) -> bool {
    matches!(
        kind,
        gl::UNSIGNED_BYTE
            | gl::UNSIGNED_SHORT_4_4_4_4
            | gl::UNSIGNED_SHORT_5_5_5_1
            | gl::UNSIGNED_SHORT_5_6_5
    )
}

/// Whether a page may have a texture of `format`.
pub(crate) fn is_format(format: u32) -> bool {
    matches!(
        format,
        gl::ALPHA | gl::RGB | gl::RGBA | gl::LUMINANCE | gl::LUMINANCE_ALPHA
    )
}

/// How many bytes a pixel of `format` has whose parts are of `kind`: none if no pixel is so.
pub(crate) fn bytes_of_a_pixel(format: u32, kind: u32) -> Option<usize> {
    match (format, kind) {
        (gl::ALPHA | gl::LUMINANCE, gl::UNSIGNED_BYTE) => Some(1),
        (gl::LUMINANCE_ALPHA, gl::UNSIGNED_BYTE)
        | (gl::RGB, gl::UNSIGNED_SHORT_5_6_5)
        | (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1) => Some(2),
        (gl::RGB, gl::UNSIGNED_BYTE) => Some(3),
        (gl::RGBA, gl::UNSIGNED_BYTE) => Some(4),
        _ => None,
    }
}

/// Where a page has rows of pixels in an array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    /// How many bytes one has.
    pub(crate) row: usize,
    /// From one row's beginning to the next one's.
    pub(crate) stride: usize,
    pub(crate) height: usize,
    /// Till the last row's end.
    pub(crate) len: usize,
}

impl Layout {
    /// Of `width` by `height` pixels of so many bytes each, where each row begins at a
    /// multiple of `alignment`. None if no memory is so large.
    pub(crate) fn new(pixel: usize, width: usize, height: usize, alignment: usize) -> Option<Self> {
        let row = pixel.checked_mul(width)?;
        let stride = row.checked_next_multiple_of(alignment)?;
        let len = match height.checked_sub(1) {
            Some(before) if row > 0 => stride.checked_mul(before)?.checked_add(row)?,
            _ => 0,
        };
        Some(Self {
            row,
            stride,
            height,
            len,
        })
    }

    /// Where the row `row` begins, one of its own.
    pub(crate) fn start(&self, row: usize) -> usize {
        // No later than `len`, which there is.
        self.stride.saturating_mul(row)
    }
}

/// What a page has for a texture, as `pixelStorei` says that it is to be taken.
pub(crate) struct Rows<'a> {
    /// As long as `layout` says.
    pub(crate) bytes: &'a [u8],
    pub(crate) layout: Layout,
    /// The page has the last row first.
    pub(crate) is_flipped: bool,
    pub(crate) change: Change,
}

/// What becomes of pixels before a texture has them.
#[derive(Clone, Copy)]
pub(crate) enum Change {
    Nothing,
    /// They are multiplied by their alpha.
    Premultiply(fn(&mut [u8])),
    /// They are of four bytes, and appended as the texture's format has them, which is no
    /// longer.
    Pack(fn(&[u8], &mut Vec<u8>)),
}

impl Rows<'_> {
    /// The rows of `which`, one after another as they go: in `scratch`, unless the page has
    /// them just so.
    pub(crate) fn get<'b>(&'b self, which: Range<usize>, scratch: &'b mut Vec<u8>) -> &'b [u8] {
        let Layout {
            row,
            stride,
            height,
            ..
        } = self.layout;
        let is_one_run = stride == row || which.len() <= 1;
        if is_one_run && !self.is_flipped && matches!(self.change, Change::Nothing) {
            let start = self.layout.start(which.start);
            let len = row.saturating_mul(which.len());
            return self.of(start, len);
        }
        scratch.clear();
        for index in which {
            let index = if self.is_flipped {
                height.saturating_sub(index).saturating_sub(1)
            } else {
                index
            };
            let row = self.of(self.layout.start(index), row);
            match self.change {
                Change::Pack(pack) => pack(row, scratch),
                Change::Nothing | Change::Premultiply(_) => scratch.extend_from_slice(row),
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
    Change::Pack(match (format, kind) {
        (gl::ALPHA, _) => |from, to| pack(from, to, |[.., alpha]| [alpha]),
        (gl::LUMINANCE, _) => |from, to| pack(from, to, |[red, ..]| [red]),
        (gl::LUMINANCE_ALPHA, _) => |from, to| pack(from, to, |[red, .., alpha]| [red, alpha]),
        (gl::RGB, gl::UNSIGNED_BYTE) => {
            |from, to| pack(from, to, |[red, green, blue, _]| [red, green, blue])
        }
        (gl::RGB, _) => |from, to| {
            pack(from, to, |[red, green, blue, _]| {
                (first(red, 5) << 11 | first(green, 6) << 5 | first(blue, 5)).to_ne_bytes()
            });
        },
        (_, gl::UNSIGNED_SHORT_4_4_4_4) => |from, to| {
            pack(from, to, |pixel| {
                let [red, green, blue, alpha] = pixel.map(|part| first(part, 4));
                (red << 12 | green << 8 | blue << 4 | alpha).to_ne_bytes()
            });
        },
        (_, gl::UNSIGNED_SHORT_5_5_5_1) => |from, to| {
            pack(from, to, |[red, green, blue, alpha]| {
                let [red, green, blue] = [red, green, blue].map(|part| first(part, 5));
                (red << 11 | green << 6 | blue << 1 | first(alpha, 1)).to_ne_bytes()
            });
        },
        _ => return Change::Nothing,
    })
}

/// The first `bits` of `byte`.
fn first(byte: u8, bits: u32) -> u16 {
    u16::from(byte) >> 8_u32.saturating_sub(bits)
}

/// Appends each of the pixels that `from` are to `to`, as `of` has it.
fn pack<const N: usize>(from: &[u8], to: &mut Vec<u8>, of: impl Fn([u8; 4]) -> [u8; N]) {
    let pixels = from.as_chunks().0;
    let start = to.len();
    to.resize(start.saturating_add(pixels.len().saturating_mul(N)), 0);
    let packed = to.get_mut(start..).unwrap_or_default();
    for (to, from) in packed.as_chunks_mut().0.iter_mut().zip(pixels) {
        *to = of(*from);
    }
}

/// What multiplies pixels by their alpha, if they have both.
pub(crate) fn premultiply(format: u32, kind: u32) -> Change {
    Change::Premultiply(match (format, kind) {
        (gl::RGBA, gl::UNSIGNED_BYTE) => bytes_by_alpha::<4>,
        (gl::LUMINANCE_ALPHA, gl::UNSIGNED_BYTE) => bytes_by_alpha::<2>,
        (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4) => |pixels| {
            shorts(pixels, |pixel| {
                let alpha = pixel & 0xF;
                [12, 8, 4].into_iter().fold(alpha, |result, shift| {
                    result | (scaled(pixel >> shift & 0xF, alpha, 0xF) << shift)
                })
            });
        },
        (gl::RGBA, gl::UNSIGNED_SHORT_5_5_5_1) => |pixels| {
            shorts(pixels, |pixel| if pixel & 1 == 0 { 0 } else { pixel });
        },
        _ => return Change::Nothing,
    })
}

/// Of `N` bytes each, the last of which is the alpha.
fn bytes_by_alpha<const N: usize>(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<N>().0 {
        if let Some((alpha, colors)) = pixel.split_last_mut() {
            for color in colors {
                let product = scaled((*color).into(), (*alpha).into(), 0xFF);
                *color = u8::try_from(product).unwrap_or(u8::MAX);
            }
        }
    }
}

/// `f` of each of the numbers of 16 bits that `pixels` are, as the machine has them.
fn shorts(pixels: &mut [u8], f: impl Fn(u16) -> u16) {
    for pixel in pixels.as_chunks_mut().0 {
        *pixel = f(u16::from_ne_bytes(*pixel)).to_ne_bytes();
    }
}

/// `color` by `alpha`, of which `most` is all: the nearest there is.
fn scaled(color: u16, alpha: u16, most: u16) -> u16 {
    let product = u32::from(color).saturating_mul(alpha.into());
    let nearest = product.saturating_add(u32::from(most / 2));
    let scaled = nearest.checked_div(most.into()).unwrap_or(0);
    u16::try_from(scaled).unwrap_or(most)
}
