//! A file's pictures, between what takes the file apart and what decodes them.

use std::time::Duration;

use gfx::{Size, VideoRotation};
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::video_frame::natural_size;
use crate::{h264, vp9};

/// How a track's pictures are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Vp9,
}

/// What a decoder has to know of a track, and what the file says of how its
/// pictures are shown (Chromium's `media::VideoDecoderConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConfig {
    pub codec: VideoCodec,
    /// Of a picture, in pixels, before it is turned: one that is decoded may
    /// turn out to be of another.
    pub size: Size,
    /// How wide a pixel is, and how high, if that is said.
    pub pixel_aspect: Option<(u32, u32)>,
    pub rotation: VideoRotation,
    /// If it is said, by the file rather than in the pictures.
    pub color_space: Option<YuvColorSpace>,
    /// Whether a page gives them piece by piece, not a file: they may go on in
    /// another size.
    pub is_pushed: bool,
    /// What the file has for the decoder before the first packet, in the form
    /// that the codec has.
    pub extra_data: Box<[u8]>,
}

impl VideoConfig {
    /// How large its pictures are shown before they are turned, as far as the file
    /// says: see [`VideoFrame::natural_size`](crate::VideoFrame::natural_size).
    pub fn natural_size(&self) -> Size {
        let aspect = self.pixel_aspect;
        aspect.map_or(self.size, |aspect| natural_size(self.size, aspect))
    }

    /// Whether other pictures may be made from that of `packet`.
    pub(crate) fn is_referred_to(&self, packet: &VideoPacket) -> bool {
        match self.codec {
            VideoCodec::H264 => h264::is_referred_to(&self.extra_data, &packet.data),
            // Those that follow may go by how it was coded, even if they aren't
            // made from it.
            VideoCodec::Vp9 => true,
        }
    }

    /// Whether anything of the packet that is `data` is shown, if the file says when.
    pub(crate) fn is_shown(&self, data: &[u8]) -> bool {
        match self.codec {
            VideoCodec::H264 => true,
            VideoCodec::Vp9 => vp9::is_shown(data),
        }
    }
}

/// How a file's pictures are shown, as far as it says before one is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoInfo {
    /// How large, upright.
    pub size: Size,
    /// How far they are to be turned for that.
    pub rotation: VideoRotation,
}

impl VideoInfo {
    pub(crate) fn of(config: &VideoConfig) -> Self {
        Self {
            size: config.rotation.turned(config.natural_size()),
            rotation: config.rotation,
        }
    }
}

/// A picture, as the file has it (Chromium's `media::DecoderBuffer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPacket {
    pub data: Box<[u8]>,
    /// When it is shown, since the start of the file, in whole microseconds that
    /// have passed by then; none if it isn't, but others are made from it.
    pub time: Option<Duration>,
    /// How long it is shown, if the next one doesn't say otherwise.
    pub duration: Duration,
    /// It is made from no other: a decoder can start with it.
    pub is_key: bool,
}

/// What the pictures of a track are that says so by H.273's number for `matrix`;
/// none if that says nothing.
pub(crate) fn color_space(matrix: u16, is_full_range: bool) -> Option<YuvColorSpace> {
    let (matrix, is_full_range) = match matrix {
        // Red, green and blue, which some files say of pictures that are not
        // (crbug.com/40682932). Those are most likely HD's, as Chromium has it.
        0 => (YuvMatrix::Bt709, false),
        2 => return None,
        // FCC's, and those of PAL and NTSC, which are the same.
        4..=6 => (YuvMatrix::Bt601, is_full_range),
        // Others have no such pictures, or few, of which these are the nearest
        // that can be drawn.
        _ => (YuvMatrix::Bt709, is_full_range),
    };
    let range = if is_full_range {
        YuvRange::Full
    } else {
        YuvRange::Limited
    };
    Some(YuvColorSpace { matrix, range })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_as_h273_numbers_them() {
        let space = |matrix, range| Some(YuvColorSpace { matrix, range });
        for (matrix, expected) in [
            (1, YuvMatrix::Bt709),
            (4, YuvMatrix::Bt601),
            (5, YuvMatrix::Bt601),
            (6, YuvMatrix::Bt601),
            (7, YuvMatrix::Bt709),
            (9, YuvMatrix::Bt709),
            (u16::MAX, YuvMatrix::Bt709),
        ] {
            let found = (color_space(matrix, false), color_space(matrix, true));
            let expected = (
                space(expected, YuvRange::Limited),
                space(expected, YuvRange::Full),
            );
            assert_eq!(found, expected, "{matrix}");
        }
        assert_eq!(color_space(2, true), None);
        let was_rgb = space(YuvMatrix::Bt709, YuvRange::Limited);
        assert_eq!(
            (color_space(0, false), color_space(0, true)),
            (was_rgb, was_rgb)
        );
    }

    /// Upright, with pixels that are square.
    #[test]
    fn how_large_pictures_are_shown_is_known_before_there_is_one() {
        let shown = |pixel_aspect, rotation| {
            let info = VideoInfo::of(&VideoConfig {
                codec: VideoCodec::H264,
                size: Size::new(720, 576),
                pixel_aspect,
                rotation,
                color_space: None,
                is_pushed: false,
                extra_data: Box::default(),
            });
            assert_eq!(info.rotation, rotation);
            (info.size.width, info.size.height)
        };
        for (rotation, is_across) in [
            (VideoRotation::None, false),
            (VideoRotation::Quarter, true),
            (VideoRotation::Half, false),
            (VideoRotation::ThreeQuarters, true),
        ] {
            let turned = |size: (u32, u32)| if is_across { (size.1, size.0) } else { size };
            assert_eq!(shown(None, rotation), turned((720, 576)));
            assert_eq!(shown(Some((16, 15)), rotation), turned((768, 576)));
        }
    }

    /// A decoder of these may need any of them for the next, even one that isn't
    /// shown.
    #[test]
    fn none_of_vp9_can_be_left_out() {
        let config = VideoConfig {
            codec: VideoCodec::Vp9,
            size: Size::new(320, 240),
            pixel_aspect: None,
            rotation: VideoRotation::None,
            color_space: None,
            is_pushed: false,
            extra_data: Box::default(),
        };
        for (head, is_shown) in [(0x86, true), (0x84, false)] {
            assert_eq!(config.is_shown(&[head, 0x49]), is_shown);
            let packet = VideoPacket {
                data: [head, 0x49].into(),
                time: None,
                duration: Duration::ZERO,
                is_key: false,
            };
            assert!(config.is_referred_to(&packet));
        }
    }
}
