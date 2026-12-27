//! What each decoder gives is what `ffmpeg` gives.

use media_ffmpeg::{AudioCodec, AudioDecoder, ColorSpace, VideoDecoder};

use crate::clip::{Clip, LIMITS, bytes, clip, decoded, pictures, sounds};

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

/// VP9 says every decoder's pictures are the same to the byte.
fn check_pictures(name: &str, clip: &Clip, size: (u32, u32)) {
    let (count, wanted) = expected(name);
    for threads in [1, 4] {
        let mut decoder = VideoDecoder::new(LIMITS, threads).unwrap();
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
        let times = frames.iter().map(|frame| frame.timestamp());
        assert!(times.eq((0..count as i64).map(|at| at * 10)), "{name}");
    }
}

#[test]
fn vp9_is_as_ffmpeg_decodes_it() {
    check_pictures("vp9", &clip!("vp9"), (177, 145));
}

/// Several of its frames are only there for others, or are shown long after they were
/// decoded.
#[test]
fn vp9_that_hides_frames_is_as_ffmpeg_decodes_it() {
    check_pictures("vp9_hidden", &clip!("vp9_hidden"), (640, 360));
    check_pictures("vp9_full_range", &clip!("vp9_full_range"), (501, 363));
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

#[cfg(target_os = "linux")]
#[test]
fn aac_is_as_ffmpeg_decodes_it() {
    check_sound!("aac", AudioCodec::Aac, 1024);
}

/// Twice the samples of a packet of plain AAC's, at twice the rate the first
/// numbers of its header say; and the second version makes two channels of
/// its one.
#[cfg(target_os = "linux")]
#[test]
fn he_aac_is_as_ffmpeg_decodes_it() {
    check_sound!("he_aac", AudioCodec::Aac, 2048);
    check_sound!("he_aac_v2", AudioCodec::Aac, 2048);
}

#[test]
fn opus_is_as_ffmpeg_decodes_it() {
    check_sound!("opus", AudioCodec::Opus, 960);
}

/// By which any system's decoder can be held to it, as the program has none of H.264.
#[test]
fn what_h264_decodes_to_is_here_too() {
    for (name, clip) in [
        ("h264", decoded!("h264")),
        ("h264_colors", decoded!("h264_colors")),
        ("h264_cropped", decoded!("h264_cropped")),
        ("h264_full_range", decoded!("h264_full_range")),
        ("h264_grays", decoded!("h264_grays")),
        ("h264_interlaced", decoded!("h264_interlaced")),
        ("h264_large", decoded!("h264_large")),
        ("h264_narrow", decoded!("h264_narrow")),
    ] {
        let (count, wanted) = expected(name);
        let mut decoder = VideoDecoder::new(LIMITS, 1).unwrap();
        let frames = pictures(&mut decoder, &clip).unwrap();
        assert_eq!(frames.len(), count, "{name}");
        let found = hash(frames.iter().flat_map(bytes));
        assert_eq!(Some(found), wanted, "{name}");
        let mut places = clip.extradata;
        places.sort_unstable();
        assert!(places.into_iter().map(usize::from).eq(0..count), "{name}");
    }
}

#[test]
fn colors_are_what_the_stream_says() {
    let first = |clip: Clip| {
        let mut decoder = VideoDecoder::new(LIMITS, 1).unwrap();
        pictures(&mut decoder, &clip).unwrap()[0].color_space()
    };
    let nothing_said = ColorSpace {
        primaries: 2,
        transfer: 2,
        matrix: 2,
        full_range: false,
    };
    assert_eq!(first(clip!("vp9")), nothing_said);
    // BT.601's matrix.
    let said = ColorSpace {
        matrix: 6,
        full_range: true,
        ..nothing_said
    };
    assert_eq!(first(clip!("vp9_full_range")), said);
}
