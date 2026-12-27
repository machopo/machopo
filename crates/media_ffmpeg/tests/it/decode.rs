//! What each decoder gives is what `ffmpeg` gives.

use media_ffmpeg::{AudioCodec, AudioDecoder, VideoCodec, VideoDecoder, VideoPlane};

use crate::clip::{Clip, LIMITS, bytes, clip, pictures, sounds};

/// Its line of `expected.txt`: how many, and the pictures' hash.
pub(crate) fn expected(name: &str) -> (usize, Option<u64>) {
    let line = include_str!("../samples/expected.txt").lines();
    let line = line
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .find(|line| line[0] == name);
    let line = line.unwrap_or_else(|| panic!("{name} isn't in expected.txt"));
    (
        line[1].parse().unwrap(),
        line.get(2)
            .map(|hash| u64::from_str_radix(hash, 16).unwrap()),
    )
}

/// That of pictures: FNV-1a 64.
pub(crate) fn hash(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// H.264 and VP9 say every decoder's pictures are the same to the byte.
fn check_pictures(name: &str, codec: VideoCodec, clip: &Clip, size: (u32, u32)) {
    let (count, wanted) = expected(name);
    for threads in [1, 4] {
        let mut decoder = VideoDecoder::new(codec, &clip.extradata, LIMITS, threads).unwrap();
        let frames = pictures(&mut decoder, clip).unwrap();
        assert_eq!(frames.len(), count, "{name}, {threads} threads");
        assert!(
            frames
                .iter()
                .all(|frame| (frame.width(), frame.height()) == size),
            "{name}"
        );
        let found = hash(frames.iter().flat_map(bytes));
        assert_eq!(Some(found), wanted, "{name}, {threads} threads");
        // Each packet's timestamp came back with its picture.
        let mut times: Vec<_> = frames.iter().map(|frame| frame.timestamp()).collect();
        times.sort_unstable();
        assert!(
            times
                .iter()
                .copied()
                .eq((0..count as i64).map(|at| at * 10)),
            "{name}: {times:?}"
        );
    }
}

#[test]
fn h264_is_as_ffmpeg_decodes_it() {
    check_pictures("h264", VideoCodec::H264, &clip!("h264"), (178, 146));
}

#[test]
fn vp9_is_as_ffmpeg_decodes_it() {
    check_pictures("vp9", VideoCodec::Vp9, &clip!("vp9"), (177, 145));
}

/// Several of its frames are only there for others, or are shown long after they were
/// decoded.
#[test]
fn vp9_that_hides_frames_is_as_ffmpeg_decodes_it() {
    let clip = clip!("vp9_hidden");
    check_pictures("vp9_hidden", VideoCodec::Vp9, &clip, (640, 360));
    let clip = clip!("vp9_full_range");
    check_pictures("vp9_full_range", VideoCodec::Vp9, &clip, (501, 363));
}

#[test]
fn h264_is_decoded_interlaced() {
    check_pictures(
        "h264_interlaced",
        VideoCodec::H264,
        &clip!("h264_interlaced"),
        (96, 64),
    );
}

/// Cropped where the stream says, two pixels in from the left.
#[test]
fn h264_is_cropped_to_the_pixel() {
    check_pictures(
        "h264_cropped",
        VideoCodec::H264,
        &clip!("h264_cropped"),
        (92, 58),
    );
}

#[test]
fn h264_may_be_cropped_to_less_than_a_block() {
    let clip = clip!("h264_narrow");
    check_pictures("h264_narrow", VideoCodec::H264, &clip, (6, 130));
}

/// What a GPU's decoder is held against is itself right.
#[test]
fn h264_in_slices_with_pictures_from_others_is_as_ffmpeg_decodes_it() {
    let clip = clip!("h264_large");
    check_pictures("h264_large", VideoCodec::H264, &clip, (636, 362));
}

#[test]
fn h264_whose_black_is_0_is_as_ffmpeg_decodes_it() {
    let clip = clip!("h264_full_range");
    check_pictures("h264_full_range", VideoCodec::H264, &clip, (502, 374));
}

/// Of one gray each: whoever sees any of a picture knows which it is.
#[test]
fn h264_grays_are_as_they_were_made() {
    let clip = clip!("h264_grays");
    check_pictures("h264_grays", VideoCodec::H264, &clip, (640, 360));
    let mut decoder = VideoDecoder::new(VideoCodec::H264, &clip.extradata, LIMITS, 1).unwrap();
    for (packet, gray) in clip.packets.iter().zip((30..).step_by(8)) {
        decoder.send(packet, 0).unwrap();
        let frame = decoder.receive().unwrap().expect("one for each packet");
        let is = |plane: VideoPlane<'_>, sample| plane.rows().flatten().all(|at| *at == sample);
        assert!(is(frame.y(), gray), "{gray}");
        assert!(is(frame.u(), 128) && is(frame.v(), 128), "{gray}");
        let colors = frame.color_space();
        assert_eq!((colors.matrix, colors.full_range), (1, false));
        assert_eq!(frame.pixel_aspect(), Some((1, 1)));
    }
}

/// A sound's samples, a channel's after the other's for each moment, are
/// within two steps of 16 bits: each platform's assembly rounds its own way.
fn check_sound(name: &str, codec: AudioCodec, clip: &Clip, want: &[u8], len: usize) {
    let (count, _) = expected(name);
    let mut decoder = AudioDecoder::new(codec, &clip.extradata).unwrap();
    let frames = sounds(&mut decoder, clip).unwrap();
    for frame in &frames {
        assert_eq!(
            (frame.sample_rate(), frame.channels(), frame.len()),
            (48000, 2, len),
            "{name}"
        );
        assert!(frame.samples(2).is_none());
    }
    let times: Vec<_> = frames.iter().map(|frame| frame.timestamp()).collect();
    assert!(times.is_sorted_by(|a, b| a < b), "{name}: {times:?}");
    let got: Vec<f32> = frames
        .iter()
        .flat_map(|frame| {
            (0..frame.len())
                .flat_map(|at| [0, 1].map(|channel| frame.samples(channel).unwrap()[at]))
        })
        .collect();
    assert_eq!((got.len(), want.len()), (count * 2, count * 4), "{name}");
    let off = want.as_chunks().0.iter().zip(&got).map(|(want, got)| {
        let want = f32::from(i16::from_le_bytes(*want));
        (want - (got * 32768.0).clamp(-32768.0, 32767.0)).abs()
    });
    let off = off.fold(0.0, f32::max);
    assert!(off <= 2.0, "{name}: off by {off} of 16 bits");
}

macro_rules! check_sound {
    ($name:literal, $codec:expr, $len:literal) => {
        check_sound(
            $name,
            $codec,
            &clip!($name),
            include_bytes!(concat!("../samples/", $name, ".s16")),
            $len,
        );
    };
}

#[test]
fn aac_is_as_ffmpeg_decodes_it() {
    check_sound!("aac", AudioCodec::Aac, 1024);
}

/// Twice the samples of a packet of plain AAC's, at twice the rate the first
/// numbers of its header say; and the second version makes two channels of
/// its one.
#[test]
fn he_aac_is_as_ffmpeg_decodes_it() {
    check_sound!("he_aac", AudioCodec::Aac, 2048);
    check_sound!("he_aac_v2", AudioCodec::Aac, 2048);
}

#[test]
fn opus_is_as_ffmpeg_decodes_it() {
    check_sound!("opus", AudioCodec::Opus, 960);
}

/// H.264 has a pixel format of its own for the full range, as well as a flag.
#[test]
fn colors_are_what_the_stream_says() {
    let first = |codec, clip: Clip| {
        let mut decoder = VideoDecoder::new(codec, &clip.extradata, LIMITS, 1).unwrap();
        pictures(&mut decoder, &clip).unwrap()[0].color_space()
    };
    let named = |space: media_ffmpeg::ColorSpace| {
        (
            space.primaries,
            space.transfer,
            space.matrix,
            space.full_range,
        )
    };
    assert_eq!(
        named(first(VideoCodec::H264, clip!("h264"))),
        (2, 2, 2, false),
        "nothing said"
    );
    // BT.2020's primaries, sRGB's transfer, BT.709's matrix.
    assert_eq!(
        named(first(VideoCodec::H264, clip!("h264_colors"))),
        (9, 13, 1, true)
    );
}
