//! A decoded picture, and how it is shown by what its file and its stream say.

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use base::numerics::clamp_round;
use gfx::{ImageData, Size, VideoRotation};
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::video::{VideoConfig, color_space};
use crate::video_image::GpuImage;
use crate::video_planes::{PictureInMemory, VideoPlane};

/// A decoded picture (Chromium's `media::VideoFrame`). It may be kept for as long
/// as it takes, on any thread, and after its decoder is gone. Dropped, it goes
/// back to the decoder, which may be waiting for that
/// ([`most_held`](crate::VideoDecoder::most_held)).
pub struct VideoFrame {
    /// When it is shown, since the start of the file.
    pub time: Duration,
    /// In pixels, before it is turned.
    pub size: Size,
    /// How large it is shown if nothing else says so, before it is turned:
    /// another than `size` if its pixels aren't square.
    pub natural_size: Size,
    /// How it is turned to be shown.
    pub rotation: VideoRotation,
    pub color_space: YuvColorSpace,
    pub pixels: VideoPixels,
    /// How many of its player's there were to be seen until it came, it too: 0 for one
    /// that none has.
    pub number: u32,
    /// How long the decoder had it: from when it got the packet until it came, too.
    pub decoding: Duration,
    /// What it is known by as an image ([`image`](Self::image)).
    pub(crate) image_id: u64,
    /// That image, if the picture is on the GPU.
    pub(crate) gpu_image: Option<Arc<GpuImage>>,
}

/// Where a picture's pixels are.
pub enum VideoPixels {
    /// In memory.
    InMemory(PictureInMemory),
    /// On the GPU, and nowhere else.
    // The image has it too, for as long as it needs it.
    OnGpu(Arc<dyn PictureOnGpu>),
}

/// What the decoder knows a picture by that is only on the GPU: what that is, only
/// those know who made that decoder. It gives the picture back as it is dropped.
pub trait PictureOnGpu: Any + Send + Sync {
    /// Its pixels, copied from there: the rows of Y, then those of U and of V,
    /// nothing between them. `None` if they can't be had, or not any more.
    ///
    /// This takes as long as it takes. It is for what is drawn into a canvas, and
    /// called on the thread that draws that, which may be the main thread and waits
    /// for it, or on the one that has the decoder: nothing that has to happen first
    /// may be left to those. Several may be asked at once, each by another thread.
    /// Each picture is asked once at most, whatever comes of it.
    fn copy(&self) -> Option<Box<[u8]>>;
}

impl dyn PictureOnGpu {
    pub fn downcast_ref<T: PictureOnGpu>(&self) -> Option<&T> {
        (self as &dyn Any).downcast_ref()
    }
}

/// What a stream says of one of its pictures, which is known once that is
/// decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedInfo {
    /// In pixels, without those that it says to crop.
    pub size: Size,
    /// How wide a pixel is, and how high, if that is said.
    pub pixel_aspect: Option<(u32, u32)>,
    /// How its planes are colors, by H.273's number: 2 if that isn't said.
    pub matrix: u8,
    /// Whether black is 0 and white 255, not 16 and 235.
    pub is_full_range: bool,
}

impl VideoFrame {
    /// A picture of a track like `config`, whose stream says `info` of it. All
    /// decoders make theirs here, so that a video looks the same whichever
    /// decodes it.
    pub fn new(
        config: &VideoConfig,
        time: Duration,
        info: &DecodedInfo,
        pixels: VideoPixels,
    ) -> Self {
        // The file's word goes before the stream's (as in Chromium's
        // `FFmpegVideoDecoder`, whose authors wonder why).
        let aspect = config.pixel_aspect.or(info.pixel_aspect);
        let natural_size = |size| aspect.map_or(size, |aspect| natural_size(size, aspect));
        let color_space = color_space(info.matrix.into(), info.is_full_range)
            .or(config.color_space)
            .unwrap_or_else(|| {
                let height = natural_size(config.size).height;
                guess(info.is_full_range, config.is_pushed, height)
            });
        let gpu_image = match &pixels {
            VideoPixels::InMemory(_) => None,
            VideoPixels::OnGpu(picture) => Some(Arc::new(GpuImage::new(
                Arc::clone(picture),
                info.size,
                config.rotation,
                color_space,
            ))),
        };
        Self {
            time,
            size: info.size,
            natural_size: natural_size(info.size),
            rotation: config.rotation,
            color_space,
            pixels,
            number: 0,
            decoding: Duration::ZERO,
            image_id: ImageData::next_id(),
            gpu_image,
        }
    }

    /// How large it is shown, turned upright, if nothing else says so.
    pub fn shown_size(&self) -> Size {
        self.rotation.turned(self.natural_size)
    }

    /// Its brightness and its two colors, if it was decoded into memory. They are to be
    /// copied, and taken for nothing else than colors: those of a broken stream
    /// may be others when they are read again.
    pub fn planes(&self) -> Option<[VideoPlane<'_>; 3]> {
        match &self.pixels {
            VideoPixels::InMemory(picture) => Some(picture.planes()),
            VideoPixels::OnGpu(_) => None,
        }
    }
}

/// How large a picture of `size` is shown whose pixels are so wide and so high.
/// It grows one way or the other, and never shrinks, so that none is lost
/// (Chromium's `media::VideoAspectRatio::GetNaturalSize`). It stays as it is if
/// that would be too large, or if there are no such pixels.
pub(crate) fn natural_size(size: Size, (width, height): (u32, u32)) -> Size {
    let aspect = f64::from(width) / f64::from(height);
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let (width, height) = if aspect >= 1.0 {
        (width * aspect, height)
    } else {
        (width, height / aspect)
    };
    let most = f64::from(i32::MAX);
    if width <= most && height <= most {
        Size::new(clamp_round(width), clamp_round(height))
    } else {
        size
    }
}

/// What the colors most likely are of a video that is `height` high, if neither
/// its file nor its stream says: JPEG's if it has the full range, or else those
/// of SD or of HD (as Chromium has it).
///
/// Those that a page pushes are HD's however high they are. A small one is most likely
/// made from a large one, and the colors aren't to change where the page goes
/// over from one to the other.
fn guess(is_full_range: bool, is_pushed: bool, height: u32) -> YuvColorSpace {
    let (matrix, range) = match (is_full_range, is_pushed, height) {
        (true, ..) => (YuvMatrix::Bt601, YuvRange::Full),
        (false, false, ..720) => (YuvMatrix::Bt601, YuvRange::Limited),
        (false, ..) => (YuvMatrix::Bt709, YuvRange::Limited),
    };
    YuvColorSpace { matrix, range }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::VideoCodec;

    /// Of a track of 1280 by 720, but for what `config` changes.
    fn frame(config: impl Fn(&mut VideoConfig), info: DecodedInfo) -> VideoFrame {
        let mut track = VideoConfig {
            codec: VideoCodec::H264,
            size: Size::new(1280, 720),
            pixel_aspect: None,
            rotation: VideoRotation::Quarter,
            color_space: None,
            is_pushed: false,
            extra_data: Box::default(),
        };
        config(&mut track);
        let pixels = VideoPixels::OnGpu(Arc::new(Seventh(7)));
        VideoFrame::new(&track, Duration::from_secs(1), &info, pixels)
    }

    #[derive(Debug, PartialEq)]
    struct Seventh(u32);

    impl PictureOnGpu for Seventh {
        fn copy(&self) -> Option<Box<[u8]>> {
            None
        }
    }

    const INFO: DecodedInfo = DecodedInfo {
        size: Size::new(1280, 720),
        pixel_aspect: None,
        matrix: 2,
        is_full_range: false,
    };

    #[test]
    fn it_is_shown_as_large_as_its_pixels_are() {
        let natural = |size: (u32, u32), file, stream| {
            let info = DecodedInfo {
                size: Size::new(size.0, size.1),
                pixel_aspect: stream,
                ..INFO
            };
            let frame = frame(|config| config.pixel_aspect = file, info);
            assert_eq!(frame.size, info.size);
            (frame.natural_size.width, frame.natural_size.height)
        };
        let size = (720, 576);
        assert_eq!(natural(size, None, None), size);
        // It grows one way or the other, to the nearest whole pixel.
        assert_eq!(natural(size, None, Some((16, 15))), (768, 576));
        assert_eq!(natural(size, None, Some((8, 9))), (720, 648));
        assert_eq!(natural((101, 99), None, Some((10, 11))), (101, 109));
        assert_eq!(natural((101, 99), None, Some((11, 10))), (111, 99));
        assert_eq!(natural(size, None, Some((5, 5))), size);
        // The file knows better.
        assert_eq!(natural(size, Some((2, 1)), Some((16, 15))), (1440, 576));
        assert_eq!(natural(size, Some((1, 1)), Some((16, 15))), size);
        // Larger than anything is, and nothing.
        let (most, half) = (i32::MAX as u32, 1 << 30);
        assert_eq!(natural((1, 1), None, Some((most, 1))), (most, 1));
        assert_eq!(natural((1, 1), None, Some((1, most))), (1, most));
        for none in [(half, 1), (1, half), (0, 1), (1, 0), (0, 0)] {
            assert_eq!(natural((2, 2), None, Some(none)), (2, 2), "{none:?}");
        }
    }

    #[test]
    fn its_colors_are_what_is_said_or_likely() {
        let (sd, hd) = (YuvMatrix::Bt601, YuvMatrix::Bt709);
        let (limited, full) = (YuvRange::Limited, YuvRange::Full);
        let space = |matrix, range| YuvColorSpace { matrix, range };
        let colors = |matrix, is_full_range, file| {
            let info = DecodedInfo {
                matrix,
                is_full_range,
                ..INFO
            };
            frame(|config| config.color_space = file, info).color_space
        };
        // The stream's word goes before the file's.
        let file = Some(space(sd, full));
        assert_eq!(colors(1, false, file), space(hd, limited));
        assert_eq!(colors(6, true, None), space(sd, full));
        assert_eq!(colors(2, false, file), space(sd, full));
        assert_eq!(
            colors(2, true, Some(space(hd, limited))),
            space(hd, limited)
        );
        assert_eq!(colors(2, true, None), space(sd, full));
        assert_eq!(colors(2, false, None), space(hd, limited));

        // Whether it is SD goes by how high the track is shown, and not by the
        // picture.
        let by_size = |size: (u32, u32), aspect| {
            let info = DecodedInfo {
                size: Size::new(64, 64),
                pixel_aspect: aspect,
                ..INFO
            };
            let size = Size::new(size.0, size.1);
            frame(|config| config.size = size, info).color_space
        };
        assert_eq!(by_size((720, 1280), None), space(hd, limited));
        assert_eq!(by_size((1280, 719), None), space(sd, limited));
        assert_eq!(by_size((1280, 719), Some((9, 10))), space(hd, limited));
        assert_eq!(by_size((1280, 719), Some((10, 9))), space(sd, limited));

        // One that a page pushes looks the same in all sizes, but is what is said, too.
        let pushed = |height, matrix, is_full_range, file| {
            let info = DecodedInfo {
                matrix,
                is_full_range,
                ..INFO
            };
            let track = |config: &mut VideoConfig| {
                config.size = Size::new(320, height);
                config.color_space = file;
                config.is_pushed = true;
            };
            frame(track, info).color_space
        };
        for height in [180, 719, 720] {
            assert_eq!(pushed(height, 2, false, None), space(hd, limited));
            assert_eq!(pushed(height, 2, true, None), space(sd, full));
            assert_eq!(pushed(height, 6, false, None), space(sd, limited));
            let file = Some(space(sd, limited));
            assert_eq!(pushed(height, 2, false, file), space(sd, limited));
        }
    }

    #[test]
    fn one_on_the_gpu_has_no_planes() {
        let frame = frame(|_| (), INFO);
        assert!(frame.planes().is_none());
        assert_eq!(frame.time, Duration::from_secs(1));
        let VideoPixels::OnGpu(pixels) = frame.pixels else {
            panic!("in memory");
        };
        assert_eq!(pixels.downcast_ref(), Some(&Seventh(7)));
    }
}
