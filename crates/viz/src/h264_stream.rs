//! Which streams of H.264 the system's decoders here are given, and how.

use gfx::Size;
use media_base::H264Rules;
use media_base::h264::Sps;
#[cfg(any(windows, target_os = "macos"))]
use protocol::video_decoder::DecodedPictureInfo;
use protocol::video_decoder::{DecodedBy, VideoCodec};

/// The system's software fails with any whose pictures are cropped to less than a block.
const LEAST_CROPPED_TO: u32 = 16;

/// What is decoded by that.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules(pub(crate) DecodedBy);

impl H264Rules for Rules {
    fn check(&self, sps: &Sps) -> Result<(), &'static str> {
        let Self(by) = *self;
        if !sps.samples.is_8_bit_420() {
            return Err("samples that aren't 4:2:0 of 8 bits");
        }
        // What the hardware makes of them wasn't tried.
        if sps.has_fields && by == DecodedBy::Hardware {
            return Err("pictures that may be of two fields");
        }
        let visible_size = Size::new(sps.visible_rect.width, sps.visible_rect.height);
        let is_for_it = |size| by.is_for(VideoCodec::H264, size);
        if !is_for_it(sps.coded_size) || !is_for_it(visible_size) {
            return Err("its pictures are too small, or too large");
        }
        Ok(())
    }

    fn is_uncropped(&self, sps: &Sps) -> bool {
        sps.visible_rect.width.min(sps.visible_rect.height) < LEAST_CROPPED_TO
    }
}

/// What a picture is that `sps` is of.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn info_of(sps: &Sps) -> DecodedPictureInfo {
    DecodedPictureInfo {
        size: Size::new(sps.visible_rect.width, sps.visible_rect.height),
        pixel_aspect: sps.pixel_aspect,
        matrix: sps.matrix,
        is_full_range: sps.is_full_range,
    }
}

#[cfg(test)]
mod tests {
    use gfx::Rect;
    use media_base::h264::ParameterSets;
    use protocol::video_decoder::DecodedBy::{Hardware, Software};

    use super::*;
    use crate::test_decoder::Track;

    macro_rules! sps {
        ($name:literal) => {{
            let file = include_bytes!(concat!(
                "../../media_ffmpeg/tests/samples/",
                $name,
                ".packets"
            ));
            let track = Track::read(Size::default(), file).unwrap();
            let sets = ParameterSets::of_record(track.extra_data).unwrap();
            Sps::read(sets.sps[0]).unwrap()
        }};
    }

    #[test]
    fn what_no_gpu_is_to_decode_is_an_error() {
        assert_eq!(Rules(Hardware).check(&sps!("h264_large")), Ok(()));
        let expected = Err("samples that aren't 4:2:0 of 8 bits");
        for by in [Hardware, Software] {
            assert_eq!(Rules(by).check(&sps!("h264_10bit")), expected);
        }
        let interlaced = sps!("h264_interlaced");
        let expected = Err("pictures that may be of two fields");
        assert_eq!(Rules(Hardware).check(&interlaced), expected);
        assert_eq!(Rules(Software).check(&interlaced), Ok(()));
        let small = sps!("h264_cropped");
        let expected = Err("its pictures are too small, or too large");
        assert_eq!(Rules(Hardware).check(&small), expected);
        assert_eq!(Rules(Software).check(&small), Ok(()));
    }

    /// One whose pictures are of `coded` pixels, without the `cropped` ones at the right
    /// and the bottom.
    fn cropped(coded: (u32, u32), cropped: (u32, u32)) -> Sps {
        Sps {
            coded_size: Size::new(coded.0, coded.1),
            visible_rect: Rect::new(0, 0, coded.0 - cropped.0, coded.1 - cropped.1),
            ..sps!("h264_large")
        }
    }

    /// What is seen of them and what is decoded alike: what is cropped takes as much
    /// of the GPU's memory.
    #[test]
    fn both_sizes_are_to_be_for_a_gpu() {
        // Where this program has a decoder of its own for those.
        let small = !cfg!(target_os = "macos");
        for (coded, less, is) in [
            ((640, 368), (0, 8), true),
            ((640, 368), (0, 10), !small),
            ((640, 352), (0, 0), !small),
            ((640, 80), (0, 18), false),
            ((640, 48), (0, 0), false),
            ((8192, 368), (0, 0), true),
            ((8208, 368), (0, 0), false),
            ((8208, 368), (16, 0), false),
            ((640, 8208), (0, 16), false),
        ] {
            let sps = cropped(coded, less);
            let is_taken = Rules(Hardware).check(&sps).is_ok();
            assert_eq!(is_taken, is, "{coded:?} without {less:?}");
            let is_drawn = coded.0 <= 8192 && coded.1 <= 8192;
            let is_taken = Rules(Software).check(&sps).is_ok();
            assert_eq!(is_taken, is_drawn, "{coded:?} without {less:?}");
        }
    }

    /// Only what has them so: the system crops the others by itself.
    #[test]
    fn what_is_cropped_to_less_than_a_block_isnt_for_the_system_to_crop() {
        for (less, is) in [
            ((0, 0), false),
            ((16, 16), false),
            ((18, 0), true),
            ((0, 18), true),
            ((30, 30), true),
        ] {
            let sps = cropped((32, 32), less);
            assert_eq!(Rules(Software).is_uncropped(&sps), is, "{less:?}");
        }
    }
}
