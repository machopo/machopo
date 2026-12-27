//! What `media_base` reads out of H.264 is what FFmpeg makes of the same: it is
//! what the pictures of a decoder that doesn't say so itself are taken for.

use media_base::h264::{ParameterSets, Sps, length_bytes};
use media_ffmpeg::{ColorSpace, VideoCodec, VideoDecoder};

use crate::clip::{Clip, LIMITS, clip, pictures};

/// How many pictures at most were decoded before one that is shown before all of
/// them, if they are shown in the order of these numbers.
fn depth(shown: &[usize]) -> usize {
    let before = |at: usize| {
        let its = shown[at];
        shown[at..].iter().filter(|other| **other < its).count()
    };
    (0..shown.len()).map(before).max().unwrap()
}

#[test]
fn a_set_says_what_ffmpeg_does() {
    let clips: [(&str, Clip, usize); 8] = [
        ("h264", clip!("h264"), 2),
        ("h264_cropped", clip!("h264_cropped"), 2),
        ("h264_narrow", clip!("h264_narrow"), 2),
        ("h264_colors", clip!("h264_colors"), 2),
        ("h264_interlaced", clip!("h264_interlaced"), 1),
        ("h264_grays", clip!("h264_grays"), 0),
        ("h264_large", clip!("h264_large"), 2),
        ("h264_full_range", clip!("h264_full_range"), 2),
    ];
    for (name, clip, reorder_depth) in clips {
        let sets = ParameterSets::of_record(&clip.extradata).unwrap();
        let sps = Sps::read(sets.sps[0]).unwrap();
        let mut decoder = VideoDecoder::new(VideoCodec::H264, &clip.extradata, LIMITS, 1).unwrap();
        let frames = pictures(&mut decoder, &clip).unwrap();
        for frame in &frames {
            let size = (sps.visible_rect.width, sps.visible_rect.height);
            assert_eq!(size, (frame.width(), frame.height()), "{name}");
            assert_eq!(sps.pixel_aspect, frame.pixel_aspect(), "{name}");
            let ColorSpace {
                matrix, full_range, ..
            } = frame.color_space();
            let colors = (sps.matrix, sps.is_full_range);
            assert_eq!(colors, (matrix, full_range), "{name}");
        }
        assert!(sps.samples.is_8_bit_420(), "{name}");
        assert_eq!(sps.has_fields, name == "h264_interlaced", "{name}");
        // Each has its packet's place for a time.
        let shown: Vec<_> = frames
            .iter()
            .map(|frame| frame.timestamp() as usize / 10)
            .collect();
        assert!(depth(&shown) <= sps.reorder_depth, "{name}, {shown:?}");
        assert_eq!(sps.reorder_depth, reorder_depth, "{name}");
        // A decoder of the record made of them gives as many.
        let record = sets.to_record(length_bytes(&clip.extradata)).unwrap();
        let mut decoder = VideoDecoder::new(VideoCodec::H264, &record, LIMITS, 1).unwrap();
        assert_eq!(pictures(&mut decoder, &clip).unwrap().len(), frames.len());
    }
    let clip = clip!("h264_10bit");
    let sets = ParameterSets::of_record(&clip.extradata).unwrap();
    assert!(!Sps::read(sets.sps[0]).unwrap().samples.is_8_bit_420());
}
