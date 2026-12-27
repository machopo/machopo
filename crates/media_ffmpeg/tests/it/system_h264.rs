//! H.264 by the system's FFmpeg, whichever decoder that has.

use media_base::h264::{ParameterSets, length_bytes, to_annex_b};
use media_ffmpeg::{Error, SystemH264Decoder, SystemVideoFrame, VideoLimits};

use crate::bad_data::broken;
use crate::clip::{Clip, LIMITS, Random, clip};
use crate::decode::{expected, hash};

/// The packets of `clip` as the decoder takes them, the first with the sets of all.
fn annex_b(clip: &Clip) -> Vec<Vec<u8>> {
    let sets = ParameterSets::of_record(&clip.extradata);
    let mut sets = sets.map(|sets| sets.to_annex_b()).unwrap_or_default();
    let packet = |packet: &Vec<u8>| {
        let mut all = std::mem::take(&mut sets);
        all.extend(to_annex_b(packet, length_bytes(&clip.extradata)));
        all
    };
    clip.packets.iter().map(packet).collect()
}

/// Every picture of `clip`, until something fails. The number of each is its packet's.
fn pictures(decoder: &mut SystemH264Decoder, clip: &Clip) -> Result<Vec<SystemVideoFrame>, Error> {
    let mut all = Vec::new();
    for (number, packet) in (0..).zip(annex_b(clip)) {
        decoder.send(&packet, number)?;
        while let Some(frame) = decoder.receive()? {
            all.push(frame);
        }
    }
    decoder.finish();
    while let Some(frame) = decoder.receive()? {
        all.push(frame);
    }
    Ok(all)
}

fn bytes(frame: &SystemVideoFrame) -> Vec<u8> {
    let planes = frame.planes();
    let rows = planes.iter().flat_map(|plane| plane.rows());
    rows.flatten().copied().collect()
}

/// From a key midway that others go back past, which isn't an IDR: OpenH264 starts at no
/// such, and has nothing till the next that is one.
#[test]
fn it_may_start_at_a_key_that_others_go_back_past() {
    let mut clip = clip!("h264_large");
    clip.packets.drain(..9);
    let mut decoder = SystemH264Decoder::new(LIMITS, 1).unwrap();
    let found = pictures(&mut decoder, &clip);
    if SystemH264Decoder::takes_fields() {
        // Three that are shown before it are made from what isn't there.
        assert_eq!(found.unwrap().len(), clip.packets.len() - 3);
    } else {
        assert_eq!(found.err(), Some(Error::InvalidData));
    }
}

/// To the byte, by FFmpeg's own decoder. OpenH264, which some systems have in its place,
/// makes a little else of some.
#[test]
fn it_is_as_ffmpeg_decodes_it() {
    let is_ffmpegs = SystemH264Decoder::takes_fields();
    for (name, clip, size, is_a_little_off) in [
        ("h264", clip!("h264"), (178, 146), true),
        ("h264_cropped", clip!("h264_cropped"), (92, 58), false),
        ("h264_narrow", clip!("h264_narrow"), (6, 130), false),
        ("h264_colors", clip!("h264_colors"), (64, 64), false),
        ("h264_grays", clip!("h264_grays"), (640, 360), false),
        ("h264_large", clip!("h264_large"), (636, 362), true),
        (
            "h264_full_range",
            clip!("h264_full_range"),
            (502, 374),
            true,
        ),
    ] {
        let (count, wanted) = expected(name);
        for threads in [1, 4] {
            let mut decoder = SystemH264Decoder::new(LIMITS, threads).unwrap();
            let frames = pictures(&mut decoder, &clip).unwrap();
            assert_eq!(frames.len(), count, "{name}, {threads} threads");
            let is_all = |frame: &SystemVideoFrame| (frame.width(), frame.height()) == size;
            assert!(frames.iter().all(is_all), "{name}");
            if is_ffmpegs || !is_a_little_off {
                let found = hash(frames.iter().flat_map(bytes));
                assert_eq!(Some(found), wanted, "{name}, {threads} threads");
            }
            let mut numbers: Vec<_> = frames.iter().map(SystemVideoFrame::number).collect();
            numbers.sort_unstable();
            assert!(numbers.into_iter().eq(0..count as i64), "{name}");
        }
    }
}

#[test]
fn two_fields_are_decoded_or_an_error() {
    let mut decoder = SystemH264Decoder::new(LIMITS, 1).unwrap();
    let frames = pictures(&mut decoder, &clip!("h264_interlaced"));
    if SystemH264Decoder::takes_fields() {
        let found = hash(frames.unwrap().iter().flat_map(bytes));
        assert_eq!(Some(found), expected("h264_interlaced").1);
    } else {
        assert!(frames.is_err());
    }
}

#[test]
fn what_is_not_for_it_is_an_error() {
    let of = |limits, clip: &Clip| {
        let mut decoder = SystemH264Decoder::new(limits, 1).unwrap();
        pictures(&mut decoder, clip).map(|frames| frames.len())
    };
    let clip = clip!("h264");
    let at = |max_side, max_pixels| VideoLimits {
        max_side,
        max_pixels,
    };
    // Whole blocks count, up to the next 64.
    assert_eq!(of(at(178, 192 * 160), &clip), Ok(24));
    assert_eq!(of(at(177, 192 * 160), &clip), Err(Error::Unsupported));
    assert!(of(at(178, 178 * 146 - 1), &clip).is_err());
    // More than 8 bits.
    assert!(of(LIMITS, &clip!("h264_10bit")).is_err());

    let mut decoder = SystemH264Decoder::new(LIMITS, 1).unwrap();
    // It isn't taken for the end.
    assert_eq!(decoder.send(&[], 0), Err(Error::InvalidData));
    let frames = pictures(&mut decoder, &clip).unwrap();
    assert_eq!(frames.len(), 24);
    let [first, ..] = &annex_b(&clip)[..] else {
        panic!("no packets");
    };
    assert_eq!(decoder.send(first, 0), Err(Error::Finished));
}

/// Each more that FFmpeg's own decodes on puts the pictures off by a packet.
#[test]
fn it_decodes_on_as_many_threads_as_it_is_told() {
    if !SystemH264Decoder::takes_fields() {
        return;
    }
    let packets = annex_b(&clip!("h264_grays"));
    let first = |threads| {
        let mut decoder = SystemH264Decoder::new(LIMITS, threads).unwrap();
        packets.iter().position(|packet| {
            decoder.send(packet, 0).unwrap();
            decoder.receive().unwrap().is_some()
        })
    };
    assert_eq!(
        [0, 1, 2, 4].map(first),
        [Some(0), Some(0), Some(1), Some(3)]
    );
}

#[test]
fn a_picture_outlives_its_decoder_on_another_thread() {
    let clip = clip!("h264");
    let mut decoder = SystemH264Decoder::new(LIMITS, 4).unwrap();
    let frames = pictures(&mut decoder, &clip).unwrap();
    let was: Vec<_> = frames.iter().map(bytes).collect();
    // Others are decoded meanwhile.
    pictures(&mut SystemH264Decoder::new(LIMITS, 4).unwrap(), &clip).unwrap();
    drop(decoder);
    let read = std::thread::spawn(move || frames.iter().map(bytes).collect::<Vec<_>>());
    assert!(read.join().unwrap() == was);
}

/// As for this program's own: an error or a picture, and nothing worse.
#[test]
fn broken_packets_are_answered() {
    let whole = clip!("h264");
    let mut random = Random::new(3);
    let (mut count, mut errors, mut later) = (0, 0, 0);
    for round in 0..150 {
        let clip = broken(&whole, &mut random);
        let mut decoder = SystemH264Decoder::new(LIMITS, 1 + round % 4).unwrap();
        let mut kept = Vec::new();
        let packets = annex_b(&clip);
        for packet in packets.iter().map(Some).chain([None]) {
            match packet {
                Some(packet) => errors += usize::from(decoder.send(packet, 0).is_err()),
                None => decoder.finish(),
            }
            while let Some(frame) = decoder.receive().transpose() {
                match frame {
                    Ok(frame) => kept.push((bytes(&frame), frame)),
                    Err(_) => later += 1,
                }
            }
        }
        count += kept.len();
        assert!(
            kept.iter().all(|(was, frame)| *was == bytes(frame)),
            "round {round}: one changed"
        );
    }
    assert!(
        count > 500 && errors > 100,
        "{count} pictures and {errors} errors"
    );
    // What goes wrong on a thread of its own is said with a later packet.
    let has_threads = SystemH264Decoder::takes_fields();
    assert!(later > 20 || !has_threads, "{later} errors");
}

/// What it has to say of all that isn't for the browser's own output.
#[test]
fn nothing_is_printed() {
    let mut test = std::process::Command::new(std::env::current_exe().unwrap());
    let one = "system_h264::broken_packets_are_answered";
    let output = test.args(["--exact", one, "--nocapture"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}
