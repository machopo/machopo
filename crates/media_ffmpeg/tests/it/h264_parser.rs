//! What `media_base` reads out of H.264 is what FFmpeg makes of the same: it is
//! what the pictures of a decoder that doesn't say so itself are taken for.

use media_base::h264::{ParameterSets, Sps};

use crate::clip::{clip, decoded};

/// How many pictures at most were decoded before one that is shown before all of
/// them, where each is shown at such a place.
fn depth(places: &[u8]) -> usize {
    let after = |(at, place): (usize, &u8)| {
        let before = places[..at].iter();
        before.filter(|other| *other > place).count()
    };
    places.iter().enumerate().map(after).max().unwrap()
}

/// What FFmpeg says of each clip: how wide a picture is and how high, the same of a
/// pixel, the colors' matrix and whether they are of the full range.
type Said = ((u32, u32), (u32, u32), u8, bool);

#[test]
fn a_set_says_what_ffmpeg_does() {
    macro_rules! both {
        ($name:literal) => {
            ($name, clip!($name), decoded!($name).extradata)
        };
    }
    let square = (1, 1);
    // The last is how many pictures it holds back at most.
    let clips: [(_, Said, usize); 8] = [
        (both!("h264"), ((178, 146), square, 2, false), 2),
        (both!("h264_colors"), ((64, 64), square, 1, true), 2),
        (both!("h264_cropped"), ((92, 58), square, 2, false), 2),
        (both!("h264_full_range"), ((502, 374), (4, 3), 6, true), 2),
        (both!("h264_grays"), ((640, 360), square, 1, false), 0),
        (both!("h264_interlaced"), ((96, 64), square, 2, false), 1),
        (both!("h264_large"), ((636, 362), square, 2, false), 2),
        (both!("h264_narrow"), ((6, 130), square, 2, false), 2),
    ];
    for ((name, clip, places), said, reorder_depth) in clips {
        let sets = ParameterSets::of_record(&clip.extradata).unwrap();
        let sps = Sps::read(sets.sps[0]).unwrap();
        let read = (
            (sps.visible_rect.width, sps.visible_rect.height),
            sps.pixel_aspect.unwrap(),
            sps.matrix,
            sps.is_full_range,
        );
        assert_eq!(read, said, "{name}");
        assert!(sps.samples.is_8_bit_420(), "{name}");
        assert_eq!(sps.has_fields, name == "h264_interlaced", "{name}");
        assert_eq!(sps.reorder_depth, reorder_depth, "{name}");
        assert!(depth(&places) <= reorder_depth, "{name}");
    }
    let clip = clip!("h264_10bit");
    let sets = ParameterSets::of_record(&clip.extradata).unwrap();
    assert!(!Sps::read(sets.sps[0]).unwrap().samples.is_8_bit_420());
}
