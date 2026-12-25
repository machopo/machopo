//! What `media_base` reads out of VP9 is what FFmpeg makes of the same: it is what
//! the pictures of a decoder that doesn't say so itself are taken for.

use media_base::vp9::{FrameHeader, KeyFrame, frames};
use media_ffmpeg::{ColorSpace, VideoCodec, VideoDecoder};

use crate::clip::{Clip, LIMITS, clip, pictures};

#[test]
fn a_key_says_what_ffmpeg_does() {
    // Each clip, where its keys are, and how many of its frames aren't shown.
    let clips: [(&str, Clip, &[usize], usize); 3] = [
        ("vp9", clip!("vp9"), &[0], 0),
        ("vp9_hidden", clip!("vp9_hidden"), &[0, 12], 8),
        ("vp9_full_range", clip!("vp9_full_range"), &[0], 2),
    ];
    for (name, clip, keys, hidden) in clips {
        let mut decoder = VideoDecoder::new(VideoCodec::Vp9, &clip.extradata, LIMITS, 1).unwrap();
        let pictures = pictures(&mut decoder, &clip).unwrap();
        assert_eq!(pictures.len(), clip.packets.len(), "{name}");
        let (mut last, mut keys_found, mut not_shown) = (None, Vec::new(), 0);
        for (at, (packet, picture)) in clip.packets.iter().zip(&pictures).enumerate() {
            let mut shown = 0;
            for frame in frames(packet) {
                let frame = frame.unwrap();
                let header = FrameHeader::read(frame).unwrap();
                assert_eq!(header.profile, 0, "{name}, {at}");
                if header.is_key {
                    keys_found.push(at);
                    last = Some(KeyFrame::read(frame).unwrap());
                }
                shown += usize::from(header.is_shown);
                not_shown += usize::from(!header.is_shown);
            }
            assert_eq!(shown, 1, "{name}, {at}");
            let last = last.unwrap();
            let size = (last.size.width, last.size.height);
            assert_eq!(size, (picture.width(), picture.height()), "{name}, {at}");
            let ColorSpace {
                matrix, full_range, ..
            } = picture.color_space();
            let colors = (last.matrix, last.is_full_range);
            assert_eq!(colors, (matrix, full_range), "{name}, {at}");
            assert_eq!(picture.pixel_aspect(), None, "{name}, {at}");
        }
        assert_eq!(keys_found, keys, "{name}");
        assert_eq!(not_shown, hidden, "{name}");
    }
}
