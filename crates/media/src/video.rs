//! A file's pictures, between what takes the file apart and what decodes them.

use std::time::Duration;

use gfx::Size;
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

/// How a track's pictures are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
}

/// How far a picture is to be turned to be upright, clockwise: a phone writes
/// them as its camera has them, however it is held (Chromium's
/// `media::VideoRotation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoRotation {
    #[default]
    None,
    Quarter,
    Half,
    ThreeQuarters,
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
    /// What the file has for the decoder before the first packet, in the form
    /// that the codec has.
    pub extra_data: Box<[u8]>,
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
}
