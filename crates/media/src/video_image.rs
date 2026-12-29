//! A video's picture as an image, for whoever draws it into something else than
//! the page (Chromium's `VideoImageGenerator`, of its
//! `media::PaintCanvasVideoRenderer`). On the page Viz draws it, on the GPU.
//!
//! It is made RGB on the CPU, where canvases are drawn. Two by two pixels have one
//! sample of each color difference, which is taken for all four of them as it is
//! (Chromium's `kFilterNone`).

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use base::numerics::clamp_round;
use gfx::{ImageData, ImageGenerator, Size, VideoRotation};
use protocol::viz::{YuvColorSpace, chroma_size};

use crate::video_frame::{PictureOnGpu, VideoFrame};
use crate::video_planes::VideoPlane;

/// How many pixels of a row are made at a time: loops of so many turns the compiler
/// makes of what the processor does at once.
const LANES: usize = 16;

type Rgba = [u8; 4];

/// The rows of Y, U and V.
type Planes<'a> = [Vec<&'a [u8]>; 3];

/// A video's picture as its decoder left it, for who has the GPU make it RGB.
pub struct LeftPicture<'a> {
    /// In pixels, before it is turned.
    pub size: Size,
    pub rotation: VideoRotation,
    pub color_space: YuvColorSpace,
    pub pixels: LeftPixels<'a>,
}

pub enum LeftPixels<'a> {
    /// Its brightness and its two colors.
    InMemory([VideoPlane<'a>; 3]),
    OnGpu(Arc<dyn PictureOnGpu>),
}

/// The picture that `image` is of, if [`VideoFrame::image`] gave it. None that was to be
/// copied and couldn't be.
pub fn left_picture(image: &ImageData) -> Option<LeftPicture<'_>> {
    let generator = image.generator()?;
    if let Some(frame) = generator.downcast_ref::<VideoFrame>() {
        return Some(LeftPicture {
            size: frame.size,
            rotation: frame.rotation,
            color_space: frame.color_space,
            pixels: LeftPixels::InMemory(frame.planes()?),
        });
    }
    let image = generator.downcast_ref::<GpuImage>()?;
    let picture = image.picture().clone();
    let pixels = match picture {
        Some(picture) => LeftPixels::OnGpu(picture),
        // It is copied, or being copied, which this waits for.
        None => LeftPixels::InMemory(planes(image.copy()?, image.size)?),
    };
    Some(LeftPicture {
        size: image.size,
        rotation: image.rotation,
        color_space: image.color_space,
        pixels,
    })
}

impl VideoFrame {
    /// The picture, turned upright, with its pixels as they are: how large it is
    /// shown is for whoever draws it to see to.
    ///
    /// Its pixels are made as they are needed. Raster keeps them for as long as
    /// anybody has the picture, so that they are made once, however often this is
    /// called. If it is on the GPU they are copied from there then: it has none if
    /// that fails.
    pub fn image(self: &Arc<Self>) -> ImageData {
        let size = self.rotation.turned(self.size);
        let generator: Arc<dyn ImageGenerator> = match &self.gpu_image {
            Some(image) => Arc::clone(image) as _,
            None => Arc::clone(self) as _,
        };
        ImageData::generated(size, self.image_id, generator)
    }
}

/// A picture on the GPU, for who draws it into something else than the page.
///
/// Script may keep that for as long as it likes, and draw it later or never (a
/// canvas's pattern, or what was drawn into a canvas that nobody has seen yet), while
/// a decoder has only so many pictures. So this has the picture no longer than until
/// it is copied, which whoever has the decoder does if script has too many.
pub(crate) struct GpuImage {
    size: Size,
    rotation: VideoRotation,
    color_space: YuvColorSpace,
    /// Till it is copied.
    picture: Mutex<Option<Arc<dyn PictureOnGpu>>>,
    /// What came of that: several threads draw into canvases, and each keeps what it
    /// made of it.
    copied: OnceLock<Option<Box<[u8]>>>,
}

impl GpuImage {
    pub(crate) fn new(
        picture: Arc<dyn PictureOnGpu>,
        size: Size,
        rotation: VideoRotation,
        color_space: YuvColorSpace,
    ) -> Self {
        Self {
            size,
            rotation,
            color_space,
            picture: Mutex::new(Some(picture)),
            copied: OnceLock::new(),
        }
    }

    fn picture(&self) -> MutexGuard<'_, Option<Arc<dyn PictureOnGpu>>> {
        self.picture.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Its samples, copied from the GPU if they aren't yet.
    pub(crate) fn copy(&self) -> Option<&[u8]> {
        let copied = self.copied.get_or_init(|| {
            // Nothing waits for the lock meanwhile.
            let picture = self.picture().take()?;
            picture.copy()
        });
        copied.as_deref()
    }

    pub(crate) fn is_copied(&self) -> bool {
        self.picture().is_none()
    }

    /// Whether it is all that keeps the picture from its decoder.
    pub(crate) fn is_last(&self) -> bool {
        let picture = self.picture();
        picture
            .as_ref()
            .is_some_and(|picture| Arc::strong_count(picture) == 1)
    }
}

/// The planes of a picture of `size`, which `bytes` are one after the other: `None` if they
/// aren't as many.
fn planes(mut bytes: &[u8], size: Size) -> Option<[VideoPlane<'_>; 3]> {
    if size.is_empty() {
        return None;
    }
    let colors = chroma_size(size);
    let mut next = |size: Size| {
        let width = usize::try_from(size.width).ok()?;
        let len = width.checked_mul(usize::try_from(size.height).ok()?)?;
        let (rows, rest) = bytes.split_at_checked(len)?;
        bytes = rest;
        Some(VideoPlane::packed(rows, width))
    };
    let planes = [next(size)?, next(colors)?, next(colors)?];
    bytes.is_empty().then_some(planes)
}

fn rows_of(planes: [VideoPlane<'_>; 3]) -> Planes<'_> {
    planes.map(|plane| plane.rows().collect())
}

impl ImageGenerator for VideoFrame {
    fn pixels(&self) -> Option<Vec<u8>> {
        let planes = rows_of(self.planes()?);
        let to_rgb = ToRgb::new(self.color_space);
        upright(&planes, self.size, self.rotation, &to_rgb)
    }
}

impl ImageGenerator for GpuImage {
    fn pixels(&self) -> Option<Vec<u8>> {
        let planes = rows_of(planes(self.copy()?, self.size)?);
        let to_rgb = ToRgb::new(self.color_space);
        upright(&planes, self.size, self.rotation, &to_rgb)
    }
}

/// All pixels of a picture of `size`, once it is turned. None without the memory.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "each is a place among so many: none is less than 0 or more than there are"
)]
fn upright(
    planes: &Planes<'_>,
    size: Size,
    rotation: VideoRotation,
    to_rgb: &ToRgb,
) -> Option<Vec<u8>> {
    if size.is_empty() {
        return None;
    }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(size.checked_byte_size()?).ok()?;
    let width = usize::try_from(size.width).ok()?;
    let height = usize::try_from(size.height).ok()?;
    // Turned by a quarter, what was its first column from the bottom up is its first
    // row; by three, that is its last column from the top down.
    let (is_sideways, last_row_first, last_column_first) = match rotation {
        VideoRotation::None => (false, false, false),
        VideoRotation::Quarter => (true, true, false),
        VideoRotation::Half => (false, true, true),
        VideoRotation::ThreeQuarters => (true, false, true),
    };
    let row_at = |at| if last_row_first { height - 1 - at } else { at };

    if !is_sideways {
        let mut row = vec![[[0; 4]; LANES]; width.div_ceil(LANES)];
        for at in 0..height {
            for (block, made) in row.iter_mut().enumerate() {
                to_rgb.make(planes, row_at(at), block, made);
            }
            let row = row.as_flattened_mut().get_mut(..width)?;
            if last_column_first {
                row.reverse();
            }
            pixels.extend_from_slice(row.as_flattened());
        }
        return Some(pixels);
    }

    // So many columns at a time, each of which becomes a row.
    let mut rows = vec![[0; 4]; height.checked_mul(LANES)?];
    let mut made = [[0; 4]; LANES];
    let blocks = width.div_ceil(LANES);
    for at in 0..blocks {
        let block = if last_column_first {
            blocks - 1 - at
        } else {
            at
        };
        for at in 0..height {
            to_rgb.make(planes, row_at(at), block, &mut made);
            let places = rows.iter_mut().skip(at).step_by(height);
            places.zip(made).for_each(|(place, pixel)| *place = pixel);
        }
        // Of the last ones there may be fewer.
        let count = (width - block * LANES).min(LANES);
        let mut take = |row: &[Rgba]| pixels.extend_from_slice(row.as_flattened());
        let rows = rows.chunks_exact(height).take(count);
        if last_column_first {
            rows.rev().for_each(&mut take);
        } else {
            rows.for_each(&mut take);
        }
    }
    Some(pixels)
}

/// [`YuvColorSpace::to_rgb`] in whole numbers, for products of which the upper half
/// is taken, as all processors do for many at once: they are 32 times too large, and
/// so exact to a tenth of a byte's step.
struct ToRgb {
    /// Of Y, times 2^14.
    luma: i16,
    /// For R, G and B: of U and V, times 2^13, and what is added.
    rows: [[i16; 3]; 3],
}

impl ToRgb {
    fn new(color_space: YuvColorSpace) -> Self {
        let rows = color_space.to_rgb();
        let times = |factor: f64, by: u16| clamp_round(factor * f64::from(by));
        Self {
            luma: times(rows[0][0], 1 << 14),
            rows: rows.map(|[_, u, v, one]| {
                // With U and V of 128, which are taken from them. A half is added, so
                // that it is rounded in the end.
                let grey = one * 255.0 + (u + v) * 128.0;
                [
                    times(u, 1 << 13),
                    times(v, 1 << 13),
                    clamp_round(grey * 32.0 + 16.0),
                ]
            }),
        }
    }

    /// Makes the pixels of `row`, `at` times as many as are made at a time into it.
    /// Those that it doesn't have are of any color.
    #[inline]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a byte less 128, 256 times that, and the sums, which are from -290 to \
                  550 times 32: an i16 has all of them"
    )]
    fn make(&self, planes: &Planes<'_>, row: usize, at: usize, made: &mut [Rgba; LANES]) {
        let [y, u, v] = planes;
        let y: [u8; LANES] = samples(y, row, at);
        let u: [u8; LANES / 2] = samples(u, row / 2, at);
        let v: [u8; LANES / 2] = samples(v, row / 2, at);
        // Loops over arrays: that is what the compiler makes the most of.
        let mut yuv = [[0; LANES]; 3];
        for lane in 0..LANES {
            yuv[0][lane] = upper(i16::from(y[lane]) << 7, self.luma);
            yuv[1][lane] = (i16::from(u[lane / 2]) - 128) << 8;
            yuv[2][lane] = (i16::from(v[lane / 2]) - 128) << 8;
        }
        let [y, u, v] = yuv;
        let mut rgb = [[0; LANES]; 3];
        for (made, [of_u, of_v, one]) in rgb.iter_mut().zip(self.rows) {
            for lane in 0..LANES {
                let sum = y[lane] + one + upper(u[lane], of_u) + upper(v[lane], of_v);
                made[lane] = byte(sum >> 5);
            }
        }
        // By twos, as processors put bytes together.
        let [r, g, b] = rgb.map(|made| made.map(u16::from));
        let mut pairs = [[0; LANES]; 2];
        for lane in 0..LANES {
            pairs[0][lane] = r[lane] | g[lane] << 8;
            pairs[1][lane] = b[lane] | 0xff00;
        }
        let [rg, ba] = pairs;
        for lane in 0..LANES {
            made[lane] = (u32::from(rg[lane]) | u32::from(ba[lane]) << 16).to_le_bytes();
        }
    }
}

/// So many of `row`, after `at` times as many: what it doesn't have is 0.
#[inline]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "a place in a row, or the first after it"
)]
fn samples<const COUNT: usize>(plane: &[&[u8]], row: usize, at: usize) -> [u8; COUNT] {
    let row = plane.get(row).copied().unwrap_or_default();
    let from = row.get(at * COUNT..).unwrap_or_default();
    if let Some(all) = from.first_chunk() {
        return *all;
    }
    let mut samples = [0; COUNT];
    for (sample, from) in samples.iter_mut().zip(from) {
        *sample = *from;
    }
    samples
}

/// The upper half of `a` times `b`.
#[inline]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "an i32 has all such products"
)]
fn upper(a: i16, b: i16) -> i16 {
    ((i32::from(a) * i32::from(b)) >> 16) as i16
}

/// The nearest that a byte can be.
#[inline]
#[expect(clippy::cast_sign_loss, reason = "it isn't below 0 by then")]
fn byte(value: i16) -> u8 {
    value.clamp(0, 255) as u8
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use protocol::viz::{YuvMatrix, YuvRange};

    use super::*;
    use crate::video::{VideoCodec, VideoConfig};
    use crate::video_frame::{DecodedInfo, VideoPixels};

    const HD: YuvColorSpace = YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Limited,
    };

    /// A picture of `width` by `height` whose planes are made of what `of` says of
    /// each sample: its plane, its column and its row.
    struct Picture {
        size: Size,
        planes: [Vec<Vec<u8>>; 3],
    }

    impl Picture {
        fn new(width: usize, height: usize, of: impl Fn(usize, usize, usize) -> u8) -> Self {
            let plane = |plane, width, height| {
                let row = |y| (0..width).map(|x| of(plane, x, y)).collect();
                (0..height).map(row).collect()
            };
            let (across, down) = (width.div_ceil(2), height.div_ceil(2));
            Self {
                size: Size::new(width as u32, height as u32),
                planes: [
                    plane(0, width, height),
                    plane(1, across, down),
                    plane(2, across, down),
                ],
            }
        }

        fn pixels(&self, color_space: YuvColorSpace, rotation: VideoRotation) -> Vec<Rgba> {
            let planes = [0, 1, 2].map(|at: usize| {
                let rows = self.planes[at].iter();
                rows.map(|row| &**row).collect::<Vec<_>>()
            });
            let made = upright(&planes, self.size, rotation, &ToRgb::new(color_space));
            made.unwrap().as_chunks().0.to_vec()
        }

        /// The color of a pixel, with parts of a byte.
        fn color(&self, color_space: YuvColorSpace, x: usize, y: usize) -> [f64; 3] {
            let of = |plane: usize, x: usize, y: usize| f64::from(self.planes[plane][y][x]);
            let (luma, u, v) = (of(0, x, y), of(1, x / 2, y / 2), of(2, x / 2, y / 2));
            let to_rgb = color_space.to_rgb();
            to_rgb.map(|row| {
                let color = row[0] * luma + row[1] * u + row[2] * v + row[3] * 255.0;
                color.clamp(0.0, 255.0)
            })
        }
    }

    /// Whether they are the same but for how a half is rounded.
    fn is_near(pixel: Rgba, color: [f64; 3]) -> bool {
        let [r, g, b, a] = pixel;
        let colors = [r, g, b].map(f64::from).into_iter().zip(color);
        a == 255
            && colors
                .into_iter()
                .all(|(got, color)| (got - color).abs() < 0.6)
    }

    /// Every one of 256 lumas, each with colors all over what there is.
    #[test]
    fn samples_are_the_colors_they_stand_for() {
        for matrix in [YuvMatrix::Bt601, YuvMatrix::Bt709] {
            for range in [YuvRange::Limited, YuvRange::Full] {
                let color_space = YuvColorSpace { matrix, range };
                let picture = Picture::new(512, 512, |plane, x, y| match plane {
                    0 => (x / 2) as u8,
                    1 => (x * 37 + y * 11) as u8,
                    _ => y as u8,
                });
                let pixels = picture.pixels(color_space, VideoRotation::None);
                assert_eq!(pixels.len(), 512 * 512);
                for (at, pixel) in pixels.into_iter().enumerate() {
                    let (x, y) = (at % 512, at / 512);
                    let color = picture.color(color_space, x, y);
                    assert!(
                        is_near(pixel, color),
                        "{color_space:?}, {x} {y}: {pixel:?}, not {color:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_picture_is_turned_upright() {
        // Of more columns than are made at a time, and less; and of odd sides.
        for (width, height) in [(48, 6), (35, 20), (16, 1), (5, 37), (1, 1), (17, 3)] {
            let of = |plane, x, y| (30 + x * 5 + y * 3 + plane * 40) as u8;
            let picture = Picture::new(width, height, of);
            let is = |rotation, across: usize, from: &dyn Fn(usize, usize) -> (usize, usize)| {
                let pixels = picture.pixels(HD, rotation);
                assert_eq!(pixels.len(), width * height);
                for (at, pixel) in pixels.into_iter().enumerate() {
                    let (x, y) = from(at % across, at / across);
                    let what = format!("{width} by {height}, {rotation:?}, {x} {y}");
                    assert!(is_near(pixel, picture.color(HD, x, y)), "{what}");
                }
            };
            let (right, bottom) = (width - 1, height - 1);
            is(VideoRotation::None, width, &|x, y| (x, y));
            // Clockwise: its top left is what was at the bottom left.
            is(VideoRotation::Quarter, height, &|x, y| (y, bottom - x));
            is(VideoRotation::Half, width, &|x, y| (right - x, bottom - y));
            is(VideoRotation::ThreeQuarters, height, &|x, y| (right - y, x));
        }
    }

    /// What is copied of a picture on the GPU, and how often: whoever else has that
    /// knows by it whether the picture is still there.
    struct OnGpu(Option<Box<[u8]>>, Arc<Mutex<u32>>);

    impl PictureOnGpu for OnGpu {
        fn copy(&self) -> Option<Box<[u8]>> {
            *self.1.lock().unwrap() += 1;
            // So long that the others come meanwhile.
            std::thread::sleep(Duration::from_millis(20));
            self.0.clone()
        }
    }

    /// `picture` as one that gives `copied` as its samples, and how often it did.
    fn on_gpu(picture: &Picture, copied: Option<&[u8]>) -> (Arc<VideoFrame>, Arc<Mutex<u32>>) {
        let count = Arc::new(Mutex::new(0));
        let config = VideoConfig {
            codec: VideoCodec::H264,
            size: picture.size,
            pixel_aspect: None,
            rotation: VideoRotation::Quarter,
            color_space: Some(HD),
            is_pushed: false,
            extra_data: Box::default(),
        };
        let info = DecodedInfo {
            size: picture.size,
            pixel_aspect: None,
            matrix: 2,
            is_full_range: false,
        };
        let one = OnGpu(copied.map(Box::from), Arc::clone(&count));
        let pixels = VideoPixels::OnGpu(Arc::new(one));
        let frame = VideoFrame::new(&config, Duration::ZERO, &info, pixels);
        (Arc::new(frame), count)
    }

    #[test]
    fn one_on_the_gpu_is_copied_once() {
        let picture = Picture::new(35, 5, |plane, x, y| (30 + x * 5 + y * 3 + plane * 40) as u8);
        let all = picture.planes.concat().concat();
        let frame = |copied| on_gpu(&picture, copied);
        let (one, count) = frame(Some(&all));
        let image = one.image();
        assert_eq!(image.decoded, Some(Size::new(5, 35)));
        assert_eq!(*count.lock().unwrap(), 0, "nobody draws it yet");
        let wanted = picture.pixels(HD, VideoRotation::Quarter);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    let pixels = one.image().pixels().unwrap().into_owned();
                    assert_eq!(pixels.as_chunks().0, wanted);
                });
            }
        });
        assert_eq!(*count.lock().unwrap(), 1);
        assert_eq!(Arc::strong_count(&count), 2, "the player has it still");
        drop(one);
        assert_eq!(Arc::strong_count(&count), 1);
        assert_eq!(image.pixels().unwrap().as_chunks().0, wanted);

        // Nobody draws this one, but it is there to be drawn.
        let (one, count) = frame(Some(&all));
        let gpu_image = one.gpu_image.clone().unwrap();
        assert!(!gpu_image.is_last() && !gpu_image.is_copied());
        let image = one.image();
        drop(one);
        assert!(gpu_image.is_last() && !gpu_image.is_copied());
        assert_eq!(gpu_image.copy(), Some(&all[..]));
        assert!(!gpu_image.is_last() && gpu_image.is_copied());
        assert_eq!(Arc::strong_count(&count), 1);
        assert_eq!(image.pixels().unwrap().as_chunks().0, wanted);
        assert_eq!(*count.lock().unwrap(), 1);

        // It can't be had, or is of another size.
        let more = [&all[..], &[0]].concat();
        for copied in [None, Some(&all[1..]), Some(&more[..])] {
            let (one, count) = frame(copied);
            assert!(one.image().pixels().is_none());
            assert!(one.image().pixels().is_none());
            assert_eq!(*count.lock().unwrap(), 1);
        }
        assert!(planes(&[], Size::new(0, 5)).is_none());
    }

    /// Who has the GPU make it RGB has it from there for as long as it is there, and then as
    /// it was copied.
    #[test]
    fn a_picture_is_left_where_it_is() {
        let picture = Picture::new(35, 5, |plane, x, y| (30 + x * 5 + y * 3 + plane * 40) as u8);
        let all = picture.planes.concat().concat();
        for copied in [None, Some(&all[..])] {
            let (one, count) = on_gpu(&picture, copied);
            let image = one.image();
            let left = || {
                let left = left_picture(&image)?;
                assert_eq!((left.size, left.color_space), (picture.size, HD));
                assert_eq!(left.rotation, VideoRotation::Quarter);
                Some(left.pixels)
            };
            let Some(LeftPixels::OnGpu(its)) = left() else {
                panic!("it is on the GPU");
            };
            assert!(its.downcast_ref::<OnGpu>().is_some());
            drop(its);
            assert_eq!(*count.lock().unwrap(), 0);
            assert_eq!(image.pixels().is_some(), copied.is_some());
            assert_eq!(*count.lock().unwrap(), 1);
            match left() {
                Some(LeftPixels::InMemory(planes)) => {
                    let sizes = planes.map(|plane| (plane.width(), plane.height()));
                    assert_eq!(sizes, [(35, 5), (18, 3), (18, 3)]);
                    let rows = planes.map(|plane| plane.rows().collect::<Vec<_>>().concat());
                    assert_eq!(rows.concat(), all);
                    assert!(planes[1].row(3).is_none());
                }
                Some(LeftPixels::OnGpu(_)) => panic!("it is copied"),
                None => assert!(copied.is_none()),
            }
            assert_eq!(*count.lock().unwrap(), 1);
        }
        let other = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
        assert!(left_picture(&other).is_none());
    }

    #[test]
    fn a_picture_without_its_samples_is_as_large() {
        let made = |size| {
            let to_rgb = ToRgb::new(HD);
            upright(&Planes::default(), size, VideoRotation::Quarter, &to_rgb)
        };
        assert_eq!(made(Size::new(3, 5)).map(|made| made.len()), Some(60));
        assert_eq!(made(Size::new(0, 5)), None);
        assert_eq!(made(Size::new(5, 0)), None);
        assert_eq!(made(Size::new(u32::MAX, u32::MAX)), None);
    }
}
