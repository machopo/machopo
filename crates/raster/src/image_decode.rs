//! Image files into pixels (Blink's `ImageDecoder`s): PNG, JPEG, GIF (its
//! first frame), WebP (its first frame), BMP and ICO, told by their content.
//!
//! The decoders are the `image` crate's, which says of itself that many of
//! them panic on malicious input: every call into it is under
//! `catch_unwind`, a panic one more way of not being an image. That needs
//! the workspace to unwind on panics.

use std::io::Cursor;

use gfx::Size;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

/// An image's pixels: RGBA8, premultiplied, rows tightly packed, turned
/// as its EXIF orientation says.
pub(crate) struct Decoded {
    pub size: Size,
    pub pixels: Vec<u8>,
}

/// The most pixels an image may have: its RGBA8 bytes stay below 2^31
/// (Blink's `ImageDecoder::SizeCalculationMayOverflow`). A header that
/// claims more isn't an image, so nothing is allocated for it.
const MAX_PIXELS: u64 = (1 << 29) - 1;

/// What the decoders may allocate for one image, on top of its pixels'
/// own limit: twice its largest RGBA8 (a decoder's own rows and tables,
/// then the pixels).
const MAX_ALLOC: u64 = MAX_PIXELS * 4 * 2;

/// An encoded image's size in pixels, from its header: no decoding. As it
/// is shown: a JPEG whose EXIF orientation turns it a quarter has its
/// width and height swapped (CSS's `image-orientation: from-image`).
/// `None` if it isn't a format read here, or claims more pixels than an
/// image may have.
pub fn image_size(bytes: &[u8]) -> Option<Size> {
    std::panic::catch_unwind(|| {
        let mut decoder = decoder(bytes)?;
        let size = stored_size(&decoder)?;
        Some(oriented(size, orientation(&mut decoder)))
    })
    .ok()
    .flatten()
}

/// Resampling filter for [`resize_rgba8`], corresponding to HTML
/// `ResizeQuality` (`image::imageops::FilterType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeFilter {
    Nearest,
    Low,
    Medium,
    High,
}

/// Decodes `bytes` to tightly packed **unpremultiplied** RGBA8 pixels, applying
/// embedded EXIF orientation only when `apply_exif` is `true`
/// (`ImageBitmapOptions.imageOrientation`). Returns `None` on unsupported or
/// invalid images, headers past `MAX_PIXELS`, or decoder panics.
pub fn decode_rgba8(bytes: &[u8], apply_exif: bool) -> Option<(Size, Vec<u8>)> {
    std::panic::catch_unwind(|| {
        let mut decoder = decoder(bytes)?;
        stored_size(&decoder)?;
        let orientation = if apply_exif {
            orientation(&mut decoder)
        } else {
            Orientation::NoTransforms
        };
        let mut image = DynamicImage::from_decoder(decoder).ok()?;
        if apply_exif {
            image.apply_orientation(orientation);
        }
        let image = image.into_rgba8();
        let size = Size::new(image.width(), image.height());
        if size.width == 0 || size.height == 0 {
            return None;
        }
        Some((size, image.into_raw()))
    })
    .ok()
    .flatten()
}

/// Resizes tightly packed RGBA8 `pixels` from `src` to `dst` using `filter`.
/// When `clamp_premultiplied` is `true`, clamps `r, g, b <= a` after cubic /
/// Lanczos filters so overshoot cannot break premultiplied RGBA invariants.
pub fn resize_rgba8(
    pixels: Vec<u8>,
    src: Size,
    dst: Size,
    filter: ResizeFilter,
    clamp_premultiplied: bool,
) -> Option<Vec<u8>> {
    if src.width == 0 || src.height == 0 || dst.width == 0 || dst.height == 0 {
        return None;
    }
    let dst_pixels = u64::from(dst.width).checked_mul(u64::from(dst.height))?;
    if dst_pixels > MAX_PIXELS {
        return None;
    }
    dst.checked_byte_size()?;
    if src == dst {
        return (pixels.len() == src.checked_byte_size()?).then_some(pixels);
    }
    let filter_type = match filter {
        ResizeFilter::Nearest => image::imageops::FilterType::Nearest,
        ResizeFilter::Low => image::imageops::FilterType::Triangle,
        ResizeFilter::Medium => image::imageops::FilterType::CatmullRom,
        ResizeFilter::High => image::imageops::FilterType::Lanczos3,
    };
    let mut out = std::panic::catch_unwind(move || {
        let buffer = image::RgbaImage::from_raw(src.width, src.height, pixels)?;
        Some(image::imageops::resize(&buffer, dst.width, dst.height, filter_type).into_raw())
    })
    .ok()
    .flatten()?;
    if clamp_premultiplied && matches!(filter, ResizeFilter::Medium | ResizeFilter::High) {
        for pixel in out.as_chunks_mut::<4>().0 {
            let alpha = pixel[3];
            pixel[0] = pixel[0].min(alpha);
            pixel[1] = pixel[1].min(alpha);
            pixel[2] = pixel[2].min(alpha);
        }
    }
    Some(out)
}

/// `bytes` decoded; `None` if they aren't an image read here, are broken,
/// or the decoder panicked on them.
pub(crate) fn decode(bytes: &[u8]) -> Option<Decoded> {
    let (size, mut pixels) = decode_rgba8(bytes, true)?;
    premultiply(&mut pixels);
    Some(Decoded { size, pixels })
}

/// The decoder for `bytes`' format, their header read.
fn decoder(bytes: &[u8]) -> Option<impl ImageDecoder + '_> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    reader.into_decoder().ok()
}

/// The size of the image as the file stores it; `None` for one past
/// `MAX_PIXELS`. (The decoders take no header of an empty image.)
fn stored_size(decoder: &impl ImageDecoder) -> Option<Size> {
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    (pixels <= MAX_PIXELS).then_some(Size::new(width, height))
}

/// How the image is turned to be shown; as it is for metadata that can't
/// be read.
fn orientation(decoder: &mut impl ImageDecoder) -> Orientation {
    decoder.orientation().unwrap_or(Orientation::NoTransforms)
}

/// `size` once turned by `orientation`: swapped by a quarter turn.
fn oriented(size: Size, orientation: Orientation) -> Size {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => Size::new(size.height, size.width),
        Orientation::NoTransforms
        | Orientation::Rotate180
        | Orientation::FlipHorizontal
        | Orientation::FlipVertical => size,
    }
}

/// RGBA8 pixels premultiplied in place, each channel rounded as Skia
/// rounds it.
fn premultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = mul_div_255(*channel, alpha);
        }
    }
}

/// `c * a / 255`, rounded (Skia's `SkMulDiv255Round`).
#[expect(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "c, a <= 255: c * a + 128 <= 65153, plus its high byte <= 65407, \
              which shifted down is a byte"
)]
pub(crate) fn mul_div_255(c: u8, a: u8) -> u8 {
    let product = u32::from(c) * u32::from(a) + 128;
    ((product + (product >> 8)) >> 8) as u8
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const PNG: &[u8] =
        include_bytes!("../../../tests/reftests/images/resources/green-40x30.png");
    pub(crate) const JPEG: &[u8] =
        include_bytes!("../../../tests/reftests/images/resources/green-40x30.jpg");
    pub(crate) const GIF: &[u8] =
        include_bytes!("../../../tests/reftests/images/resources/green-40x30.gif");
    const GREEN_BLUE: &[u8] =
        include_bytes!("../../../tests/reftests/images/resources/green-blue-20x10.png");

    /// A 24-bit BMP of `width` × `height`, every pixel `rgb`.
    pub(crate) fn bmp(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
        let row = (width * 3).next_multiple_of(4);
        let mut out = vec![b'B', b'M'];
        out.extend((54 + row * height).to_le_bytes());
        out.extend([0; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(40u32.to_le_bytes());
        out.extend(width.to_le_bytes());
        out.extend(height.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(24u16.to_le_bytes());
        out.extend([0; 24]);
        for _ in 0..height {
            for _ in 0..width {
                out.extend([rgb[2], rgb[1], rgb[0]]);
            }
            out.extend(std::iter::repeat_n(0, (row - width * 3) as usize));
        }
        out
    }

    /// An ICO of these PNG files, each entry saying `(width, height, bits
    /// per pixel)`.
    fn ico(entries: &[(u8, u8, u16, &[u8])]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 0];
        out.extend((entries.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * entries.len() as u32;
        for (width, height, bits, png) in entries {
            out.extend([*width, *height, 0, 0, 1, 0]);
            out.extend(bits.to_le_bytes());
            out.extend((png.len() as u32).to_le_bytes());
            out.extend(offset.to_le_bytes());
            offset += png.len() as u32;
        }
        for (.., png) in entries {
            out.extend_from_slice(png);
        }
        out
    }

    /// A PNG of `width` × `height` RGBA8 `pixels` (not premultiplied).
    pub(crate) fn png_of(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        out
    }

    /// `jpeg` with an EXIF segment after its SOI that says `orientation`
    /// (1 to 8), any APP1 it had taken out.
    pub(crate) fn with_orientation(jpeg: &[u8], orientation: u8) -> Vec<u8> {
        assert_eq!(jpeg[..2], [0xff, 0xd8]);
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1, 0x00, 34];
        out.extend(b"Exif\0\0");
        // A little-endian TIFF: one IFD of one entry, tag 0x0112
        // (orientation), a SHORT.
        out.extend([0x49, 0x49, 0x2a, 0x00, 8, 0, 0, 0]);
        out.extend([1, 0]);
        out.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]);
        out.extend([0, 0, 0, 0]);
        // The rest, segment by segment up to the scan, without its APP1s.
        let mut at = 2;
        while jpeg[at] == 0xff && jpeg[at + 1] != 0xda {
            let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
            if jpeg[at + 1] != 0xe1 {
                out.extend_from_slice(&jpeg[at..at + 2 + length]);
            }
            at += 2 + length;
        }
        out.extend_from_slice(&jpeg[at..]);
        out
    }

    fn pixel(image: &Decoded, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.size.width + x) * 4) as usize;
        image.pixels[at..at + 4].try_into().unwrap()
    }

    /// Each format's size is read and its pixels decoded; JPEG's within
    /// what its compression loses.
    #[test]
    fn every_format_is_measured_and_decoded() {
        let bmp = bmp(40, 30, [0, 128, 0]);
        for (name, bytes, exact) in [
            ("png", PNG, true),
            ("jpeg", JPEG, false),
            ("gif", GIF, true),
            ("bmp", &bmp[..], true),
        ] {
            assert_eq!(image_size(bytes), Some(Size::new(40, 30)), "{name}");
            let image = decode(bytes).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(image.size, Size::new(40, 30), "{name}");
            assert_eq!(image.pixels.len(), 40 * 30 * 4, "{name}");
            for (x, y) in [(0, 0), (39, 0), (20, 15), (0, 29), (39, 29)] {
                let [r, g, b, a] = pixel(&image, x, y);
                if exact {
                    assert_eq!([r, g, b, a], [0, 128, 0, 255], "{name} at {x}, {y}");
                } else {
                    assert!(
                        r <= 3 && (125..=131).contains(&g) && b <= 3 && a == 255,
                        "{name} at {x}, {y}: {:?}",
                        [r, g, b, a]
                    );
                }
            }
        }
    }

    /// A PNG's pixels come out where they are in the file: left green,
    /// right blue.
    #[test]
    fn pixels_keep_their_places() {
        let image = decode(GREEN_BLUE).unwrap();
        assert_eq!(image.size, Size::new(20, 10));
        assert_eq!(pixel(&image, 2, 5), [0, 128, 0, 255]);
        assert_eq!(pixel(&image, 17, 5), [0, 0, 255, 255]);
    }

    /// Pixels with alpha are premultiplied, rounded as Skia rounds.
    #[test]
    fn decoded_pixels_are_premultiplied() {
        let png = png_of(3, 1, &[255, 100, 0, 128, 10, 20, 30, 0, 1, 2, 3, 255]);
        let image = decode(&png).unwrap();
        // 255 * 128 / 255 = 128; 100 * 128 / 255 = 50.2.
        assert_eq!(pixel(&image, 0, 0), [128, 50, 0, 128]);
        assert_eq!(pixel(&image, 1, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&image, 2, 0), [1, 2, 3, 255]);
        // Halves round up: 1 * 128 / 255 = 0.502, 3 * 85 / 255 = 1.
        let mut pixels = [1, 3, 127, 128, 3, 2, 1, 85];
        premultiply(&mut pixels);
        assert_eq!(pixels, [1, 2, 64, 128, 1, 1, 0, 85]);
    }

    /// An ICO is its entry of the most bits a pixel, then the largest
    /// (Blink's `ICOImageDecoder` sorts by size first; they differ only
    /// for a file whose larger icon has fewer colors). An entry that is a
    /// PNG has to be an RGBA one, as the format says; Skia read any.
    #[test]
    fn an_ico_is_its_best_entry() {
        let green = png_of(2, 4, &[0, 128, 0, 255].repeat(8));
        let blue = png_of(4, 3, &[0, 0, 255, 255].repeat(12));
        let one = ico(&[(2, 4, 32, &green)]);
        assert_eq!(image_size(&one), Some(Size::new(2, 4)));
        assert_eq!(pixel(&decode(&one).unwrap(), 1, 2), [0, 128, 0, 255]);
        for two in [
            ico(&[(2, 4, 32, &green), (4, 3, 32, &blue)]),
            ico(&[(4, 3, 32, &blue), (2, 4, 32, &green)]),
        ] {
            assert_eq!(image_size(&two), Some(Size::new(4, 3)));
            let image = decode(&two).unwrap();
            assert_eq!(image.size, Size::new(4, 3));
            assert_eq!(pixel(&image, 1, 1), [0, 0, 255, 255]);
        }
        let fewer_colors = ico(&[(2, 4, 32, &green), (4, 3, 8, &blue)]);
        assert_eq!(image_size(&fewer_colors), Some(Size::new(2, 4)));
        // A PNG without alpha in an ICO isn't read.
        let rgb = ico(&[(40, 30, 32, PNG)]);
        assert!(decode(&rgb).is_none());
    }

    /// A JPEG of 16 × 8: its left half red, its right half blue.
    fn red_blue_jpeg() -> Vec<u8> {
        let mut rgb = Vec::new();
        for _ in 0..8 {
            for x in 0..16 {
                rgb.extend(if x < 8 { [255, 0, 0] } else { [0, 0, 255] });
            }
        }
        let mut out = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, 100);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
        encoder
            .encode(&rgb, 16, 8, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        out
    }

    /// A JPEG's EXIF orientation turns its size and its pixels alike, all
    /// eight of them: where the red half (stored on the left) ends up.
    #[test]
    fn a_jpegs_orientation_turns_its_size_and_pixels() {
        let jpeg = red_blue_jpeg();
        assert_eq!(image_size(&jpeg), Some(Size::new(16, 8)));
        // (orientation, the size, a point in the red half, one in the blue).
        let wide = Size::new(16, 8);
        let tall = Size::new(8, 16);
        let cases = [
            (1, wide, (3, 4), (12, 4)),
            (2, wide, (12, 4), (3, 4)),
            (3, wide, (12, 4), (3, 4)),
            (4, wide, (3, 4), (12, 4)),
            (5, tall, (4, 3), (4, 12)),
            (6, tall, (4, 3), (4, 12)),
            (7, tall, (4, 12), (4, 3)),
            (8, tall, (4, 12), (4, 3)),
        ];
        for (orientation, size, red, blue) in cases {
            let jpeg = with_orientation(&jpeg, orientation);
            assert_eq!(image_size(&jpeg), Some(size), "orientation {orientation}");
            let image = decode(&jpeg).unwrap();
            assert_eq!(image.size, size, "orientation {orientation}");
            let [r, _, b, _] = pixel(&image, red.0, red.1);
            assert!(r > 200 && b < 50, "orientation {orientation}: red");
            let [r, _, b, _] = pixel(&image, blue.0, blue.1);
            assert!(r < 50 && b > 200, "orientation {orientation}: blue");
        }
    }

    /// What isn't an image, or is a broken one, is none: no size, no
    /// pixels, no panic.
    #[test]
    fn broken_files_are_no_image() {
        assert_eq!(image_size(b""), None);
        assert_eq!(image_size(b"not an image"), None);
        assert!(decode(b"not an image").is_none());
        // A format `image` knows the signature of but that isn't read here (TIFF).
        let tiff = b"II*\0\x08\0\0\0";
        assert_eq!(image_size(tiff), None);
        assert!(decode(tiff).is_none());
        // Truncated WebP header: no size, no panic.
        let truncated_webp = b"RIFF\x1a\0\0\0WEBPVP8 \x0e\0\0\0";
        assert_eq!(image_size(truncated_webp), None);
        assert!(decode(truncated_webp).is_none());
        let webp =
            crate::encode_webp(&[0, 128, 0, 255].repeat(40 * 30), Size::new(40, 30), true).unwrap();
        for (name, bytes) in [
            ("png", PNG),
            ("jpeg", JPEG),
            ("gif", GIF),
            ("webp", webp.as_slice()),
        ] {
            // Cut in its header: no size.
            assert_eq!(image_size(&bytes[..10]), None, "{name}");
            assert!(decode(&bytes[..10]).is_none(), "{name}");
            // Every byte after the header a different one: whatever comes
            // of it, nothing panics out of here.
            let mut garbled = bytes.to_vec();
            for byte in &mut garbled[24..] {
                *byte = byte.wrapping_mul(31).wrapping_add(7);
            }
            let _ = image_size(&garbled);
            let _ = decode(&garbled);
        }
    }

    /// `jpeg` with its frame header saying `width` × `height`.
    fn claiming(jpeg: &[u8], width: u16, height: u16) -> Vec<u8> {
        let mut out = jpeg.to_vec();
        let sof = out
            .windows(2)
            .position(|w| w == [0xff, 0xc0] || w == [0xff, 0xc2])
            .unwrap();
        // Marker, length (2), precision, then height and width.
        out[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        out[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
        out
    }

    /// A header claiming more pixels than an image may have isn't one:
    /// it has no size, and nothing is allocated to decode it. The most an
    /// image may have, 2^29 - 1, is between 23,170 and 23,171 squared.
    #[test]
    fn a_header_claiming_too_many_pixels_is_no_image() {
        let huge = claiming(JPEG, 60_000, 60_000);
        assert_eq!(image_size(&huge), None);
        assert!(decode(&huge).is_none());
        let over = claiming(JPEG, 23_171, 23_171);
        assert_eq!(image_size(&over), None);
        assert!(decode(&over).is_none());
        // Just below it is measured (decoding it would take 2 GB: not
        // here).
        let under = claiming(JPEG, 23_170, 23_170);
        assert_eq!(image_size(&under), Some(Size::new(23_170, 23_170)));
        // An image of no pixels isn't one either: the decoders say so.
        assert_eq!(image_size(&claiming(JPEG, 0, 30)), None);
        assert_eq!(image_size(&bmp(0, 30, [0, 0, 0])), None);

        // Extended WebP (VP8X) claiming 60,000 x 60,000 (> MAX_PIXELS): rejected
        // from its header without allocating pixels.
        let mut huge_vp8x = Vec::new();
        huge_vp8x.extend_from_slice(b"RIFF");
        huge_vp8x.extend_from_slice(&22u32.to_le_bytes());
        huge_vp8x.extend_from_slice(b"WEBPVP8X");
        huge_vp8x.extend_from_slice(&10u32.to_le_bytes());
        huge_vp8x.extend_from_slice(&[0u8; 4]);
        let side = 59_999u32.to_le_bytes();
        huge_vp8x.extend_from_slice(&side[..3]);
        huge_vp8x.extend_from_slice(&side[..3]);
        assert_eq!(image_size(&huge_vp8x), None);
        assert!(decode(&huge_vp8x).is_none());
    }

    /// WebP lossless (VP8L, opaque and with alpha), lossy (VP8), and EXIF
    /// orientation (swapping `image_size` and rotating pixels when applied).
    #[test]
    fn webp_lossless_lossy_alpha_and_exif_are_decoded() {
        // Lossless VP8L with premultiplied alpha round-trip: `encode_webp`
        // expects premultiplied RGBA8, unpremultiplies on encode, and `decode`
        // premultiplies back.
        let vp8l =
            crate::encode_webp(&[128, 50, 0, 128, 0, 128, 0, 255], Size::new(2, 1), false).unwrap();
        assert_eq!(image_size(&vp8l), Some(Size::new(2, 1)));
        let decoded = decode(&vp8l).unwrap();
        assert_eq!(decoded.size, Size::new(2, 1));
        assert_eq!(pixel(&decoded, 0, 0), [128, 50, 0, 128]);
        assert_eq!(pixel(&decoded, 1, 0), [0, 128, 0, 255]);

        // Lossy VP8 2x2 minimal keyframe (solid mid-gray).
        #[rustfmt::skip]
        let vp8_lossy: &[u8] = &[
            0x52, 0x49, 0x46, 0x46, 0x24, 0x00, 0x00, 0x00,
            0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x20,
            0x18, 0x00, 0x00, 0x00, 0x30, 0x01, 0x00, 0x9d,
            0x01, 0x2a, 0x02, 0x00, 0x02, 0x00, 0x02, 0x00,
            0x34, 0x25, 0xa4, 0x00, 0x03, 0x70, 0x00, 0xfe,
            0xfb, 0xfd, 0x50, 0x00,
        ];
        assert_eq!(image_size(vp8_lossy), Some(Size::new(2, 2)));
        let lossy = decode(vp8_lossy).unwrap();
        assert_eq!(lossy.size, Size::new(2, 2));
        assert_eq!(lossy.pixels.len(), 16);
        assert_eq!(pixel(&lossy, 0, 0)[3], 255);

        // WebP with EXIF orientation 6 (Rotate90): 4x2 left-red/right-blue
        // becomes 2x4 top-red/bottom-blue when EXIF is applied.
        use image::ImageEncoder;
        let mut rgba = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                rgba.extend(if x < 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                });
            }
        }
        let mut exif = Vec::new();
        exif.extend_from_slice(&[0x49, 0x49, 0x2a, 0x00, 8, 0, 0, 0]);
        exif.extend_from_slice(&[1, 0]);
        exif.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        exif.extend_from_slice(&[0, 0, 0, 0]);
        let mut webp_exif = Vec::new();
        let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut webp_exif);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(&rgba, 4, 2, image::ExtendedColorType::Rgba8)
            .unwrap();

        assert_eq!(image_size(&webp_exif), Some(Size::new(2, 4)));
        let rotated = decode(&webp_exif).unwrap();
        assert_eq!(rotated.size, Size::new(2, 4));
        assert_eq!(pixel(&rotated, 0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&rotated, 0, 3), [0, 0, 255, 255]);
        let (ignored_size, ignored_raw) = decode_rgba8(&webp_exif, false).unwrap();
        assert_eq!(ignored_size, Size::new(4, 2));
        assert_eq!(&ignored_raw[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn decode_rgba8_can_skip_exif_and_keeps_unpremultiplied_alpha() {
        let png = png_of(1, 1, &[200, 100, 50, 128]);
        let (size, raw) = decode_rgba8(&png, true).unwrap();
        assert_eq!(size, Size::new(1, 1));
        assert_eq!(raw, vec![200, 100, 50, 128]);

        let rotated = with_orientation(JPEG, 6);
        let (applied, _) = decode_rgba8(&rotated, true).unwrap();
        let (ignored, _) = decode_rgba8(&rotated, false).unwrap();
        assert_eq!((applied.width, applied.height), (30, 40));
        assert_eq!((ignored.width, ignored.height), (40, 30));
    }

    #[test]
    fn resize_rgba8_supports_four_filters_and_clamps_premultiplied_overshoot() {
        // High-contrast 4x1 premultiplied row triggers ringing/overshoot with Lanczos3.
        let src = vec![
            0, 0, 0, 0, // transparent
            255, 0, 0, 255, // opaque red
            255, 0, 0, 255, // opaque red
            0, 0, 0, 0, // transparent
        ];
        let nearest = resize_rgba8(
            src.clone(),
            Size::new(4, 1),
            Size::new(12, 1),
            ResizeFilter::Nearest,
            true,
        )
        .unwrap();
        let low = resize_rgba8(
            src.clone(),
            Size::new(4, 1),
            Size::new(12, 1),
            ResizeFilter::Low,
            true,
        )
        .unwrap();
        let medium = resize_rgba8(
            src.clone(),
            Size::new(4, 1),
            Size::new(12, 1),
            ResizeFilter::Medium,
            true,
        )
        .unwrap();
        let high = resize_rgba8(
            src,
            Size::new(4, 1),
            Size::new(12, 1),
            ResizeFilter::High,
            true,
        )
        .unwrap();
        assert_ne!(nearest, low);
        assert_ne!(nearest, medium);
        assert_ne!(nearest, high);
        for buf in [&medium, &high] {
            for px in buf.as_chunks::<4>().0 {
                assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3], "{px:?}");
            }
        }
        // Flat semi-transparent alpha with sharp RGB step: cubic/Lanczos rings
        // R above alpha=100 unless premultiplied clamping runs.
        let ringing = vec![
            0, 0, 0, 100, // semi-transparent black
            100, 0, 0, 100, // semi-transparent red
            100, 0, 0, 100, // semi-transparent red
            0, 0, 0, 100, // semi-transparent black
        ];
        for filter in [ResizeFilter::Medium, ResizeFilter::High] {
            let clamped = resize_rgba8(
                ringing.clone(),
                Size::new(4, 1),
                Size::new(16, 1),
                filter,
                true,
            )
            .unwrap();
            for px in clamped.as_chunks::<4>().0 {
                assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3], "{px:?}");
            }
        }
        let unclamped = resize_rgba8(
            ringing,
            Size::new(4, 1),
            Size::new(16, 1),
            ResizeFilter::High,
            false,
        )
        .unwrap();
        assert!(
            unclamped.as_chunks::<4>().0.iter().any(|px| px[0] > px[3]),
            "fixture must trigger Lanczos3 overshoot when clamp_premultiplied=false: {unclamped:?}"
        );
        assert!(
            resize_rgba8(
                vec![0; 4],
                Size::new(1, 1),
                Size::new(0, 1),
                ResizeFilter::Low,
                true
            )
            .is_none()
        );
        assert!(
            resize_rgba8(
                vec![0; 4],
                Size::new(1, 1),
                Size::new(30_000, 30_000),
                ResizeFilter::Low,
                true
            )
            .is_none()
        );
    }
}
