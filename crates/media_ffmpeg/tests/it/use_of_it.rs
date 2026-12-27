//! What a caller may do with a decoder, in whatever order.

use media_ffmpeg::{
    AudioCodec, AudioDecoder, AudioFrame, Error, VideoCodec, VideoDecoder, VideoFrame, VideoLimits,
};

use crate::clip::{Clip, LIMITS, bytes, clip, pictures, sounds};

fn decoder(clip: &Clip, limits: VideoLimits, threads: u32) -> VideoDecoder {
    VideoDecoder::new(VideoCodec::H264, &clip.extradata, limits, threads).unwrap()
}

/// As it is built for this program (one built without is `Unsupported`, as `new` says).
#[test]
fn it_says_what_it_decodes() {
    for codec in [VideoCodec::H264, VideoCodec::Vp9] {
        assert!(codec.has_decoder(), "{codec:?}");
    }
    for codec in [AudioCodec::Aac, AudioCodec::Opus] {
        assert!(codec.has_decoder(), "{codec:?}");
    }
}

#[test]
fn a_frame_outlives_its_decoder_on_another_thread() {
    let clip = clip!("h264");
    let mut decoder = decoder(&clip, LIMITS, 4);
    let frames = pictures(&mut decoder, &clip).unwrap();
    let was: Vec<_> = frames.iter().map(bytes).collect();
    drop(decoder);
    let is = std::thread::spawn(move || frames.iter().map(bytes).collect::<Vec<_>>());
    assert!(was == is.join().unwrap());

    let clip = clip!("aac");
    let mut decoder = AudioDecoder::new(AudioCodec::Aac, &clip.extradata).unwrap();
    let samples = |frames: &[AudioFrame]| -> Vec<f32> {
        frames
            .iter()
            .flat_map(|frame| frame.samples(1).unwrap())
            .copied()
            .collect()
    };
    let frames = sounds(&mut decoder, &clip).unwrap();
    let was = samples(&frames);
    drop(decoder);
    assert!(was == std::thread::spawn(move || samples(&frames)).join().unwrap());
}

#[test]
fn after_a_flush_it_decodes_from_the_start() {
    let clip = clip!("h264");
    for threads in [1, 4] {
        let mut decoder = decoder(&clip, LIMITS, threads);
        let all: Vec<_> = pictures(&mut decoder, &clip)
            .unwrap()
            .iter()
            .map(bytes)
            .collect();
        // Finished, and with a flush not.
        assert_eq!(decoder.send(&clip.packets[0], 0), Err(Error::Finished));
        decoder.flush();
        // Some packets, and the pictures of them forgotten.
        for packet in &clip.packets[..7] {
            decoder.send(packet, 0).unwrap();
            while decoder.receive().unwrap().is_some() {}
        }
        decoder.flush();
        assert!(
            decoder.receive().unwrap().is_none(),
            "a picture from before the flush"
        );
        let again: Vec<_> = pictures(&mut decoder, &clip)
            .unwrap()
            .iter()
            .map(bytes)
            .collect();
        assert!(all == again, "{threads} threads");
    }
}

#[test]
fn a_packet_waits_for_the_frames_before_it() {
    let clip = clip!("aac");
    let mut decoder = AudioDecoder::new(AudioCodec::Aac, &clip.extradata).unwrap();
    let whole = sounds(&mut decoder, &clip).unwrap().len();
    decoder.flush();
    let mut frames = 0;
    let mut waited = false;
    // Received only when there is no other way.
    for packet in &clip.packets {
        while let Err(error) = decoder.send(packet, 0) {
            assert_eq!(error, Error::FramesWaiting);
            waited = true;
            while decoder.receive().unwrap().is_some() {
                frames += 1;
            }
        }
    }
    decoder.finish();
    while decoder.receive().unwrap().is_some() {
        frames += 1;
    }
    assert!(waited);
    assert_eq!(
        frames, whole,
        "a packet that waited was lost, or taken twice"
    );
}

#[test]
fn an_empty_packet_is_not_the_end() {
    let clip = clip!("h264");
    let mut decoder = decoder(&clip, LIMITS, 1);
    assert_eq!(decoder.send(&[], 0), Err(Error::InvalidData));
    assert_eq!(
        pictures(&mut decoder, &clip).unwrap().len(),
        clip.packets.len()
    );
}

/// 178 by 146, which FFmpeg counts as 192 by 146; VP9's is 177 by 145.
#[test]
fn a_picture_over_the_limits_is_unsupported() {
    let clips = [
        (VideoCodec::H264, clip!("h264"), 178, 192 * 146),
        (VideoCodec::Vp9, clip!("vp9"), 177, 192 * 145),
    ];
    for (codec, clip, side, pixels) in clips {
        for threads in [1, 4] {
            let decode = |max_side, max_pixels| {
                let limits = VideoLimits {
                    max_side,
                    max_pixels,
                };
                let mut decoder =
                    VideoDecoder::new(codec, &clip.extradata, limits, threads).unwrap();
                pictures(&mut decoder, &clip).map(|frames| frames.len())
            };
            let what = format!("{codec:?}, {threads} threads");
            assert_eq!(
                decode(side, pixels),
                Ok(clip.packets.len()),
                "{what}: at the limits"
            );
            assert_eq!(
                decode(side - 1, pixels),
                Err(Error::Unsupported),
                "{what}: a side"
            );
            assert_eq!(
                decode(side, pixels - 1),
                Err(Error::Unsupported),
                "{what}: the whole"
            );
            assert_eq!(
                decode(0, 0),
                Err(Error::Unsupported),
                "{what}: nothing is allowed"
            );
        }
    }
}

/// What is over them comes out only when the packets end, if the threads can
/// hold them all.
#[test]
fn over_the_limits_is_said_when_the_packets_end() {
    let clip = clip!("h264");
    let limits = VideoLimits {
        max_pixels: 100,
        ..LIMITS
    };
    let mut decoder = decoder(&clip, limits, 4);
    decoder.send(&clip.packets[0], 0).unwrap();
    assert!(decoder.receive().unwrap().is_none());
    decoder.finish();
    assert_eq!(decoder.receive().err(), Some(Error::Unsupported));
    // Other errors are what they are.
    assert_eq!(decoder.send(&clip.packets[0], 0), Err(Error::Finished));
}

#[test]
fn a_broken_packet_at_the_limits_is_broken() {
    let clip = clip!("h264");
    for limits in [
        VideoLimits {
            max_side: 178,
            ..LIMITS
        },
        VideoLimits {
            max_pixels: 192 * 146,
            ..LIMITS
        },
    ] {
        let mut decoder = decoder(&clip, limits, 1);
        decoder.send(&clip.packets[0], 0).unwrap();
        assert_eq!(decoder.send(&[0xff; 32], 0), Err(Error::InvalidData));
    }
}

#[test]
fn a_pixel_format_we_do_not_show_is_unsupported() {
    let decode = |codec, clip: Clip| {
        let mut decoder = VideoDecoder::new(codec, &clip.extradata, LIMITS, 1).unwrap();
        pictures(&mut decoder, &clip).map(|frames| frames.len())
    };
    assert_eq!(
        decode(VideoCodec::H264, clip!("h264_10bit")),
        Err(Error::Unsupported)
    );
    assert_eq!(
        decode(VideoCodec::Vp9, clip!("vp9_444")),
        Err(Error::Unsupported)
    );
}

/// Each thread more puts the first picture off by a packet.
#[test]
fn threads_are_from_one_to_sixteen() {
    let clip = clip!("vp9");
    for (threads, held) in [(0, 0), (1, 0), (2, 1), (16, 15), (17, 15), (u32::MAX, 15)] {
        let mut decoder =
            VideoDecoder::new(VideoCodec::Vp9, &clip.extradata, LIMITS, threads).unwrap();
        let first = clip.packets.iter().position(|packet| {
            decoder.send(packet, 0).unwrap();
            decoder.receive().unwrap().is_some()
        });
        assert_eq!(first, Some(held), "{threads} threads");
    }
}

#[test]
fn broken_extradata_is_an_error() {
    // An Opus header cut short.
    assert_eq!(
        AudioDecoder::new(AudioCodec::Opus, b"OpusHead").err(),
        Some(Error::InvalidData)
    );
}

#[test]
fn planes_have_the_rows_they_say() {
    let clip = clip!("vp9");
    let mut decoder = VideoDecoder::new(VideoCodec::Vp9, &clip.extradata, LIMITS, 1).unwrap();
    let frame = &pictures(&mut decoder, &clip).unwrap()[0];
    for (plane, size) in [
        (frame.y(), (177, 145)),
        (frame.u(), (89, 73)),
        (frame.v(), (89, 73)),
    ] {
        assert_eq!((plane.width(), plane.height()), size);
        assert_eq!(plane.rows().count(), size.1);
        assert!(plane.rows().all(|row| row.len() == size.0));
        assert!(plane.row(size.1).is_none());
        assert!(plane.row(usize::MAX).is_none());
    }
}

/// What the player does with them: decoders go to a thread, frames anywhere.
#[test]
fn decoders_are_send_and_frames_are_sync() {
    fn send<T: Send>() {}
    fn sync<T: Send + Sync>() {}
    send::<VideoDecoder>();
    send::<AudioDecoder>();
    sync::<VideoFrame>();
    sync::<AudioFrame>();
}

/// Libfaac starts with 1,024 samples that aren't of the sound, and says its name. How many
/// to leave out is for whoever reads the file, all the same.
#[test]
fn no_sound_is_left_out_for_who_made_it() {
    let clip = clip!("aac");
    // An element to fill up space: its type, its size of 15, the type of what is in it and
    // 13 bits that say nothing.
    let mut bits = format!("110{:04b}{:08b}{:04b}{:013b}", 15, 1, 0, 0);
    let text = b"libfaac 1.28";
    bits.extend(text.iter().map(|byte| format!("{byte:08b}")));
    bits += "0000000";
    // Then the packet as it is.
    bits.extend(clip.packets[0].iter().map(|byte| format!("{byte:08b}")));
    while bits.len() % 8 != 0 {
        bits.push('0');
    }
    let packet: Vec<_> = bits
        .as_bytes()
        .chunks(8)
        .map(|bits| u8::from_str_radix(str::from_utf8(bits).unwrap(), 2).unwrap())
        .collect();
    let first = |packet: &[u8]| {
        let mut decoder = AudioDecoder::new(AudioCodec::Aac, &clip.extradata).unwrap();
        decoder.send(packet, 0).unwrap();
        let sound = decoder.receive().unwrap().expect("sound");
        [0, 1].map(|channel| sound.samples(channel).unwrap().to_vec())
    };
    assert_eq!(first(&packet)[0].len(), 1_024);
    assert_eq!(first(&packet), first(&clip.packets[0]));
}
