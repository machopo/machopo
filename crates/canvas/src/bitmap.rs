//! `ImageBitmap` and `createImageBitmap()` data and pixel transforms apart from
//! any DOM (`blink/renderer/core/imagebitmap/image_bitmap.cc`). Decoding and
//! resizing live in `raster` so `canvas` stays independent of `image`.

use std::sync::Arc;

use gfx::{PredefinedColorSpace, Size};

use crate::image::SvgDrawing;
use crate::is_valid_bitmap_size;
use crate::pixels::{pixel_bytes, premultiply, source_rect, unpremultiply, zeroed_pixels};

/// HTML's `ImageOrientation` (`ImageBitmapOptions.imageOrientation`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageOrientation {
    /// Apply embedded EXIF orientation (default).
    #[default]
    FromImage,
    /// Apply embedded EXIF orientation, crop/resize, then flip vertically.
    FlipY,
    /// Ignore embedded EXIF orientation (keep raw stored pixel layout).
    None,
}

/// HTML's `PremultiplyAlpha` (`ImageBitmapOptions.premultiplyAlpha`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PremultiplyAlpha {
    #[default]
    Default,
    None,
    Premultiply,
}

/// HTML's `ColorSpaceConversion` (`ImageBitmapOptions.colorSpaceConversion`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorSpaceConversion {
    #[default]
    Default,
    None,
}

/// HTML's `ResizeQuality` (`ImageBitmapOptions.resizeQuality`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResizeQuality {
    Pixelated,
    #[default]
    Low,
    Medium,
    High,
}

/// Validated options for one `createImageBitmap()` call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageBitmapOptions {
    /// Optional `[sx, sy, sw, sh]` with `sw != 0 && sh != 0`.
    pub crop: Option<[i32; 4]>,
    pub image_orientation: ImageOrientation,
    pub premultiply_alpha: PremultiplyAlpha,
    pub color_space_conversion: ColorSpaceConversion,
    /// What its colors are to stand for: of an `ImageBitmap`'s, always the same, which it is
    /// shown and read by.
    pub color_space: PredefinedColorSpace,
    /// Optional target width (guaranteed `!= Some(0)` once validated).
    pub resize_width: Option<u32>,
    /// Optional target height (guaranteed `!= Some(0)` once validated).
    pub resize_height: Option<u32>,
    pub resize_quality: ResizeQuality,
}

impl ImageBitmapOptions {
    /// Whether the resulting `ImageBitmap` stores premultiplied RGBA8 pixels.
    #[inline]
    pub const fn wants_premultiplied(self) -> bool {
        !matches!(self.premultiply_alpha, PremultiplyAlpha::None)
    }

    /// Whether embedded EXIF orientation should be applied when decoding.
    #[inline]
    pub const fn applies_exif_orientation(self) -> bool {
        !matches!(self.image_orientation, ImageOrientation::None)
    }
}

/// An `ImageBitmap`'s immutable decoded pixels and metadata (Blink's
/// `ImageBitmap` / `StaticBitmapImage` + `SkAlphaType`).
#[derive(Debug, Clone)]
pub struct ImageBitmapData {
    pub size: (u32, u32),
    /// RGBA8 rows tightly packed (`premultiplied` tells the alpha type). May be
    /// a pending `CanvasRaster` snapshot when created via
    /// `OffscreenCanvas.transferToImageBitmap()` (always premultiplied).
    pub image: gfx::ImageData,
    pub premultiplied: bool,
    /// Lazily built premultiplied copy used only when `premultiplied == false`
    /// and a 2D canvas, `ImageBitmapRenderingContext`, or encoder reads pixels.
    premultiplied_cache: Option<gfx::ImageData>,
    pub origin_clean: bool,
}

impl ImageBitmapData {
    pub fn new(
        size: (u32, u32),
        image: gfx::ImageData,
        premultiplied: bool,
        origin_clean: bool,
    ) -> Self {
        Self {
            size,
            image,
            premultiplied,
            premultiplied_cache: None,
            origin_clean,
        }
    }

    /// Constructs an `ImageBitmapData` directly from tightly packed RGBA8 bytes
    /// (used when re-wrapping a validated cross-process bitmap without naming
    /// `gfx` in engine front ends).
    pub fn from_rgba8(
        size: (u32, u32),
        bytes: Vec<u8>,
        premultiplied: bool,
        origin_clean: bool,
    ) -> Self {
        Self::new(
            size,
            gfx::ImageData::decoded(Size::new(size.0, size.1), bytes),
            premultiplied,
            origin_clean,
        )
    }

    /// Waits for any pending raster snapshot and copies tightly packed RGBA8
    /// bytes when the backing buffer matches `expected` bytes (`None` on raster
    /// failure, size mismatch, or allocation failure).
    pub fn copy_rgba8_bytes(&self, expected: usize) -> Option<Vec<u8>> {
        if !self.image.wait_ready() {
            return None;
        }
        let src = self.image.as_bytes();
        if src.len() != expected {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(expected).ok()?;
        bytes.extend_from_slice(src);
        Some(bytes)
    }

    /// A solid `background` (premultiplied RGBA8) bitmap of `size`, or `None`
    /// if `size` is invalid or cannot be allocated.
    pub fn blank(size: (u32, u32), background: [u8; 4], origin_clean: bool) -> Option<Self> {
        if !is_valid_bitmap_size(size) {
            return None;
        }
        let pixels = solid_pixels(size, background)?;
        Some(Self::new(
            size,
            gfx::ImageData::decoded(Size::new(size.0, size.1), pixels),
            true,
            origin_clean,
        ))
    }

    /// Premultiplied RGBA8 `gfx::ImageData` ready for `vello_cpu` / encoders:
    /// zero-copy when `self.premultiplied`, otherwise lazily premultiplied once
    /// and cached so unpremultiplied `self.image` retains exact RGB values.
    pub fn premultiplied_for_draw(&mut self) -> Option<gfx::ImageData> {
        if self.premultiplied {
            return Some(self.image.clone());
        }
        if let Some(cached) = &self.premultiplied_cache {
            return Some(cached.clone());
        }
        let src = self.image.as_bytes();
        let expected = pixel_bytes(self.size.0, self.size.1)?;
        if src.len() != expected {
            return None;
        }
        let mut out = Vec::new();
        out.try_reserve_exact(expected).ok()?;
        for pixel in src.as_chunks::<4>().0 {
            out.extend_from_slice(&premultiply(*pixel));
        }
        let image = gfx::ImageData::decoded(Size::new(self.size.0, self.size.1), out);
        self.premultiplied_cache = Some(image.clone());
        Some(image)
    }
}

/// Immutable snapshot captured synchronously on the calling thread for
/// off-thread `createImageBitmap()` execution.
#[derive(Clone)]
pub enum ImageBitmapSourceData {
    /// Encoded image file bytes (`Blob` or undecoded `HTMLImageElement`), with
    /// the frame index to decode (`0` for still images or `Blob` sources).
    Encoded {
        bytes: Arc<dyn AsRef<[u8]> + Send + Sync>,
        frame_index: u32,
        origin_clean: bool,
    },
    /// Decoded RGBA8 pixels (`HTMLCanvasElement`, `OffscreenCanvas`,
    /// `ImageBitmap`, `ImageData`, or decoded `HTMLImageElement`). May be a
    /// pending `CanvasRaster` snapshot resolved off-thread via `wait_ready()`.
    Pixels {
        data: gfx::ImageData,
        size: (u32, u32),
        premultiplied: bool,
        /// What its colors stand for: a file's and a blank canvas's are of sRGB.
        color_space: PredefinedColorSpace,
        origin_clean: bool,
    },
    /// An SVG file, drawn `size` big, or as much larger or smaller as it is asked for: as
    /// vectors, and not from pixels of that size.
    Svg {
        drawing: SvgDrawing,
        size: (u32, u32),
        origin_clean: bool,
    },
    /// A valid-sized blank canvas whose pixels were not yet allocated.
    Blank {
        size: (u32, u32),
        background: [u8; 4],
        origin_clean: bool,
    },
}

impl ImageBitmapSourceData {
    pub fn origin_clean(&self) -> bool {
        match self {
            Self::Encoded { origin_clean, .. }
            | Self::Pixels { origin_clean, .. }
            | Self::Svg { origin_clean, .. }
            | Self::Blank { origin_clean, .. } => *origin_clean,
        }
    }
}

impl std::fmt::Debug for ImageBitmapSourceData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Encoded {
                frame_index,
                origin_clean,
                ..
            } => f
                .debug_struct("Encoded")
                .field("frame_index", frame_index)
                .field("origin_clean", origin_clean)
                .finish_non_exhaustive(),
            Self::Pixels {
                size,
                premultiplied,
                color_space,
                origin_clean,
                ..
            } => f
                .debug_struct("Pixels")
                .field("size", size)
                .field("premultiplied", premultiplied)
                .field("color_space", color_space)
                .field("origin_clean", origin_clean)
                .finish_non_exhaustive(),
            Self::Svg {
                size, origin_clean, ..
            } => f
                .debug_struct("Svg")
                .field("size", size)
                .field("origin_clean", origin_clean)
                .finish_non_exhaustive(),
            Self::Blank {
                size,
                background,
                origin_clean,
            } => f
                .debug_struct("Blank")
                .field("size", size)
                .field("background", background)
                .field("origin_clean", origin_clean)
                .finish(),
        }
    }
}

/// Allocates `size` pixels filled with `background`, failing cleanly on
/// overflow or allocation failure.
pub fn solid_pixels(size: (u32, u32), background: [u8; 4]) -> Option<Vec<u8>> {
    let len = pixel_bytes(size.0, size.1)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).ok()?;
    if background == [0; 4] {
        out.resize(len, 0);
    } else {
        let count = len / 4;
        out.extend(std::iter::repeat_n(background, count).flatten());
    }
    Some(out)
}

/// Target `(width, height)` after applying optional `resizeWidth` and
/// `resizeHeight` (HTML's aspect-ratio-preserving ceiling division when only
/// one dimension is provided). Returns `None` if zero or past
/// [`is_valid_bitmap_size`].
pub fn target_resize_dimensions(
    src: (u32, u32),
    resize_width: Option<u32>,
    resize_height: Option<u32>,
) -> Option<(u32, u32)> {
    let (src_w, src_h) = src;
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let dst = match (resize_width, resize_height) {
        (None, None) => (src_w, src_h),
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => {
            if w == 0 {
                return None;
            }
            let num = u64::from(src_h).checked_mul(u64::from(w))?;
            let h = u32::try_from(num.div_ceil(u64::from(src_w))).ok()?;
            (w, h)
        }
        (None, Some(h)) => {
            if h == 0 {
                return None;
            }
            let num = u64::from(src_w).checked_mul(u64::from(h))?;
            let w = u32::try_from(num.div_ceil(u64::from(src_h))).ok()?;
            (w, h)
        }
    };
    is_valid_bitmap_size(dst).then_some(dst)
}

/// Converts RGBA8 pixels in place between premultiplied and unpremultiplied
/// representations when `from_premultiplied != to_premultiplied`.
pub fn convert_alpha_in_place(pixels: &mut [u8], from_premultiplied: bool, to_premultiplied: bool) {
    if from_premultiplied == to_premultiplied {
        return;
    }
    if to_premultiplied {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            if pixel[3] != 255 {
                *pixel = premultiply(*pixel);
            }
        }
    } else {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            if pixel[3] != 255 {
                *pixel = unpremultiply(*pixel);
            }
        }
    }
}

/// Extracts `crop` (or the full source when `None`) from `src_pixels` (or solid
/// `blank_background` when `None`), padding out-of-bounds pixels with
/// transparent black, and converting alpha to `want_premultiplied`.
/// Returns `None` if the output size is invalid, overflows, or cannot allocate.
pub fn crop_and_convert(
    src_size: (u32, u32),
    src_pixels: Option<&[u8]>,
    blank_background: [u8; 4],
    src_premultiplied: bool,
    crop: Option<[i32; 4]>,
    want_premultiplied: bool,
) -> Option<((u32, u32), Vec<u8>)> {
    let (src_w, src_h) = src_size;
    if src_w == 0 || src_h == 0 {
        return None;
    }
    if let Some(bytes) = src_pixels
        && bytes.len() != pixel_bytes(src_w, src_h)?
    {
        return None;
    }
    let (cx, cy, out_w, out_h) = match crop {
        Some([sx, sy, sw, sh]) => {
            if sw == 0 || sh == 0 {
                return None;
            }
            source_rect(sx, sy, sw, sh)
        }
        None => (0, 0, src_w, src_h),
    };
    if !is_valid_bitmap_size((out_w, out_h)) {
        return None;
    }
    let mut out = zeroed_pixels(out_w, out_h)?;

    let src_w_i = i64::from(src_w);
    let src_h_i = i64::from(src_h);
    let out_w_i = i64::from(out_w);
    let out_h_i = i64::from(out_h);

    let x_start = cx.max(0);
    let y_start = cy.max(0);
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "cx/cy are from i32 and out_w/out_h are u32, sum fits comfortably in i64"
    )]
    let x_end = (cx + out_w_i).min(src_w_i);
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "cx/cy are from i32 and out_w/out_h are u32, sum fits comfortably in i64"
    )]
    let y_end = (cy + out_h_i).min(src_h_i);

    if x_start >= x_end || y_start >= y_end {
        return Some(((out_w, out_h), out));
    }

    let copy_cols = usize::try_from(x_end.checked_sub(x_start)?).ok()?;
    let copy_bytes = copy_cols.checked_mul(4)?;
    let dst_x = usize::try_from(x_start.checked_sub(cx)?).ok()?;
    let dst_x_bytes = dst_x.checked_mul(4)?;
    let dst_stride = usize::try_from(out_w).ok()?.checked_mul(4)?;

    match src_pixels {
        Some(bytes) => {
            let src_x = usize::try_from(x_start).ok()?;
            let src_x_bytes = src_x.checked_mul(4)?;
            let src_stride = usize::try_from(src_w).ok()?.checked_mul(4)?;
            for y in y_start..y_end {
                let src_y = usize::try_from(y).ok()?;
                let dst_y = usize::try_from(y.checked_sub(cy)?).ok()?;
                let src_off = src_y.checked_mul(src_stride)?.checked_add(src_x_bytes)?;
                let dst_off = dst_y.checked_mul(dst_stride)?.checked_add(dst_x_bytes)?;
                let dst_slice = &mut out[dst_off..dst_off.checked_add(copy_bytes)?];
                dst_slice.copy_from_slice(&bytes[src_off..src_off.checked_add(copy_bytes)?]);
                convert_alpha_in_place(dst_slice, src_premultiplied, want_premultiplied);
            }
        }
        None => {
            let fill = if src_premultiplied == want_premultiplied {
                blank_background
            } else if want_premultiplied {
                premultiply(blank_background)
            } else {
                unpremultiply(blank_background)
            };
            if fill != [0; 4] {
                for y in y_start..y_end {
                    let dst_y = usize::try_from(y.checked_sub(cy)?).ok()?;
                    let dst_off = dst_y.checked_mul(dst_stride)?.checked_add(dst_x_bytes)?;
                    let dst_slice = &mut out[dst_off..dst_off.checked_add(copy_bytes)?];
                    for pixel in dst_slice.as_chunks_mut::<4>().0 {
                        *pixel = fill;
                    }
                }
            }
        }
    }
    Some(((out_w, out_h), out))
}

/// Flips tightly packed RGBA8 rows vertically in place.
pub fn flip_y_in_place(pixels: &mut [u8], size: (u32, u32)) {
    let (width, height) = size;
    let Some(stride) = (width as usize).checked_mul(4) else {
        return;
    };
    if stride == 0 || height < 2 {
        return;
    }
    let rows = height as usize;
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "rows >= 2 and y < rows / 2 guarantees non-overlapping row ranges"
    )]
    for y in 0..(rows / 2) {
        let top = y * stride;
        let bottom = (rows - 1 - y) * stride;
        let Some((head, tail)) = pixels.split_at_mut_checked(bottom) else {
            return;
        };
        if let (Some(top_row), Some(bottom_row)) =
            (head.get_mut(top..top + stride), tail.get_mut(..stride))
        {
            top_row.swap_with_slice(bottom_row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_resize_preserves_aspect_ratio_with_ceil() {
        assert_eq!(
            target_resize_dimensions((20, 10), None, None),
            Some((20, 10))
        );
        assert_eq!(
            target_resize_dimensions((20, 10), Some(40), None),
            Some((40, 20))
        );
        assert_eq!(
            target_resize_dimensions((20, 10), None, Some(5)),
            Some((10, 5))
        );
        // Non-integer aspect ratio rounds up (and never rounds down to 0).
        assert_eq!(
            target_resize_dimensions((4, 3), Some(2), None),
            Some((2, 2))
        );
        assert_eq!(
            target_resize_dimensions((100, 1), Some(1), None),
            Some((1, 1))
        );
        assert_eq!(target_resize_dimensions((10, 10), Some(0), None), None);
        assert_eq!(target_resize_dimensions((10, 10), None, Some(0)), None);
        assert_eq!(
            target_resize_dimensions((10, 10), Some(100_000), Some(10)),
            None
        );
    }

    #[test]
    fn crop_handles_negative_size_and_out_of_bounds_padding() {
        // 2x2 image: TL red, TR green, BL blue, BR white.
        let src = [
            255, 0, 0, 255, 0, 255, 0, 255, // row 0
            0, 0, 255, 255, 255, 255, 255, 255, // row 1
        ];
        // Negative width/height: (3, 3, -2, -2) normalizes to (1, 1, 2, 2).
        let (size, out) =
            crop_and_convert((2, 2), Some(&src), [0; 4], true, Some([3, 3, -2, -2]), true).unwrap();
        assert_eq!(size, (2, 2));
        assert_eq!(
            out,
            [
                255, 255, 255, 255, 0, 0, 0, 0, // BR at (0,0), outside at (1,0)
                0, 0, 0, 0, 0, 0, 0, 0, // outside row
            ]
        );
        // Oversized crop returns None instead of panicking/allocating.
        assert!(
            crop_and_convert(
                (2, 2),
                Some(&src),
                [0; 4],
                true,
                Some([0, 0, 100_000_000, 100_000_000]),
                true,
            )
            .is_none()
        );
    }

    #[test]
    fn unpremultiplied_bitmap_preserves_rgb_and_caches_premultiplied_draw() {
        let raw = vec![200, 100, 50, 0, 255, 128, 64, 128];
        let image = gfx::ImageData::decoded(Size::new(2, 1), raw.clone());
        let mut bmp = ImageBitmapData::new((2, 1), image, false, true);
        assert_eq!(bmp.image.as_bytes(), raw.as_slice());
        let drawn1 = bmp.premultiplied_for_draw().unwrap();
        let drawn2 = bmp.premultiplied_for_draw().unwrap();
        assert_eq!(drawn1, drawn2, "cached across repeated draws");
        assert_eq!(&drawn1.as_bytes()[0..4], &[0, 0, 0, 0]);
        assert_eq!(&drawn1.as_bytes()[4..8], &[128, 64, 32, 128]);
        // Original unpremultiplied RGB (including alpha=0 pixel) untouched.
        assert_eq!(bmp.image.as_bytes(), raw.as_slice());
    }

    #[test]
    fn flip_y_reverses_rows() {
        let mut pixels = vec![
            1, 2, 3, 4, // row 0
            5, 6, 7, 8, // row 1
            9, 10, 11, 12, // row 2
        ];
        flip_y_in_place(&mut pixels, (1, 3));
        assert_eq!(
            pixels,
            vec![
                9, 10, 11, 12, // row 2
                5, 6, 7, 8, // row 1
                1, 2, 3, 4, // row 0
            ]
        );
    }
}
