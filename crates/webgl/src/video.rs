//! A video's picture as a texture: the GPU makes it RGB, and the page's thread has nothing to
//! do with its pixels (Blink's `TexImageHelperMediaVideoFrame`).

use gfx::{ImageData, PredefinedColorSpace, Size, VideoRotation};
use protocol::viz::YuvColorSpace;
use protocol::webgl::{Data, MAX_DATA_BYTES, Part, Texels, VideoConversion};

use crate::texture::command;
use crate::{By, Command, Context, Image, gl};

/// The picture that a video has now, as its decoder left it.
pub struct Video<'a> {
    /// What it is for all else that a page draws it with.
    pub image: &'a ImageData,
    /// In pixels, before it is turned.
    pub size: Size,
    pub rotation: VideoRotation,
    pub color_space: YuvColorSpace,
    /// The rows of its brightness and of its two colors. None if it is on the GPU, where
    /// [`Gpu::video`](crate::Gpu::video) finds it by the image.
    pub planes: Option<[Vec<&'a [u8]>; 3]>,
}

/// The picture that the GPU process has ready for textures: which image it is, and whether
/// its last row is its first.
type Ready = (u64, bool);

/// None, to begin with and once there is another context in the GPU process.
#[derive(Default)]
pub(crate) struct Videos(Option<Ready>);

impl Context {
    /// As [`tex_image_of`](Self::tex_image_of) of `video`, an image that may be one
    /// ([`takes_source`](Self::takes_source)). False if it can't be had so: nothing is done
    /// then, and it is an image as any other.
    ///
    /// As with WebKit, that is where a pixel is to be of a byte for each color: the drivers
    /// round others in ways of their own.
    pub fn tex_image_of_video(&mut self, image: &Image, by: By, video: &Video<'_>) -> bool {
        let store = &self.pixel_store;
        let upright = video.rotation.turned(video.size);
        let [width, height] = [upright.width, upright.height].map(i32::try_from);
        let is_whole = !image.place.is_deep
            && [width, height, Ok(1)] == image.place.size.map(Ok)
            && (store.unpack.skip_pixels, store.unpack.skip_rows) == (0, 0);
        let keeps_colors = self.color_spaces.unpack == PredefinedColorSpace::Srgb
            || store.colorspace_conversion == gl::NONE;
        let is_right = image.place.target == gl::TEXTURE_2D
            && matches!(image.format, gl::RGB | gl::RGBA)
            && image.kind == gl::UNSIGNED_BYTE
            && by.has_place().is_ok();
        if !(is_whole && keeps_colors && is_right && self.has_ready(video)) {
            return false;
        }
        self.run(&command(image, by, Part::All, Texels::Video));
        true
    }

    /// Has the GPU process have it ready, which it may be already: a page mostly draws more
    /// often than its video has another picture. False if it can't be.
    fn has_ready(&mut self, video: &Video<'_>) -> bool {
        let is_flipped = self.pixel_store.is_flipped;
        let ready = (video.image.id, is_flipped);
        if self.videos.0 == Some(ready) {
            return true;
        }
        let conversion = VideoConversion {
            color_space: video.color_space,
            rotation: video.rotation,
            is_flipped,
        };
        if let Some(planes) = &video.planes {
            for (plane, rows) in (0..).zip(planes) {
                self.send_plane(video.size, plane, rows);
            }
            self.run(&Command::Video(conversion));
        } else {
            // What it drew before is of the picture before.
            self.send();
            let is_there = self
                .gpu
                .as_ref()
                .map(|gpu| gpu.video(video.image, conversion));
            if !is_there.is_ok_and(|is_there| is_there) {
                return false;
            }
        }
        self.videos.0 = Some(ready);
        true
    }

    /// Has the GPU process have the `rows` of one of the planes of a picture of `size`, as
    /// many at a time as go in one command.
    fn send_plane(&mut self, size: Size, plane: u32, rows: &[&[u8]]) {
        let width = rows.first().map_or(1, |row| row.len());
        // No picture is wider than what one command may have.
        let many = MAX_DATA_BYTES.checked_div(width).unwrap_or(1).max(1);
        let mut samples = Vec::with_capacity(many.min(rows.len()).saturating_mul(width));
        let mut row = 0_u32;
        for rows in rows.chunks(many) {
            samples.clear();
            for row in rows {
                samples.extend_from_slice(row);
            }
            self.run(&Command::VideoRows {
                size,
                plane,
                row,
                samples: Data(&samples),
            });
            // As many as a picture has.
            row = row.saturating_add(u32::try_from(rows.len()).unwrap_or(u32::MAX));
        }
    }
}
