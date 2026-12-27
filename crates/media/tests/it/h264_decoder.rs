//! The system's decoder of H.264, where this process has one.

use std::time::Duration;

use gfx::Size;
use media::{
    Error, PlayerEvent, Ready, Received, Sent, VideoCodec, VideoConfig, VideoDecoder,
    VideoDecoderError, VideoFrame, VideoInfo, VideoPacket, VideoRotation,
};
use media_base::h264::ParameterSets;
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::files::{clip, decoded_clip};
use crate::h264::Gray;
use crate::mp4::{Index, RATE, mp4_box};
use crate::mp4_pictures::{Movie, look, picture_entry};
use crate::player_video::{FRAMES, Parts, times};
use crate::video_decoder::{content, decode_vp9, is_a_little_off, is_same};

/// Of a track that says no more than that it is of `size`.
fn config(size: (u32, u32), said: Vec<u8>) -> VideoConfig {
    VideoConfig {
        codec: VideoCodec::H264,
        size: Size::new(size.0, size.1),
        pixel_aspect: None,
        rotation: VideoRotation::None,
        color_space: None,
        is_pushed: false,
        extra_data: said.into(),
    }
}

/// The one shown at the second `at`.
fn packet(at: u32, data: Vec<u8>) -> VideoPacket {
    VideoPacket {
        data: data.into(),
        time: Some(Duration::from_secs(at.into())),
        duration: Duration::from_secs(1),
        is_key: true,
    }
}

/// What becomes of `packets`, each a picture of its own.
fn decode(config: &VideoConfig, packets: &[VideoPacket]) -> Result<Vec<VideoFrame>, Error> {
    let of_file = |error| match error {
        VideoDecoderError::File(error) => error,
        VideoDecoderError::Lost | VideoDecoderError::Gone => panic!("lost"),
    };
    let mut decoder = media::video_decoder(config)?;
    let mut frames = Vec::new();
    let mut receive = |decoder: &mut Box<dyn VideoDecoder>| {
        while let Received::Picture(frame) = decoder.receive().map_err(of_file)? {
            frames.push(frame);
        }
        Ok(())
    };
    for packet in packets {
        assert_eq!(decoder.send(packet).map_err(of_file)?, Sent::Taken);
        receive(&mut decoder)?;
    }
    decoder.finish();
    receive(&mut decoder)?;
    Ok(frames)
}

#[test]
fn a_picture_is_what_its_stream_says() {
    let decoded = |gray: &Gray| {
        let config = config(gray.size, gray.record());
        let mut frames = decode(&config, &[packet(3, gray.packet(0))]).unwrap();
        assert_eq!(frames.len(), 1);
        frames.remove(0)
    };
    let plain = Gray::new(178, 146);
    let frame = decoded(&plain);
    assert_eq!(frame.time, Duration::from_secs(3));
    assert_eq!(frame.size, Size::new(178, 146));
    let planes = frame.planes().unwrap();
    let sizes = planes.map(|plane| (plane.width(), plane.height()));
    assert_eq!(sizes, [(178, 146), (89, 73), (89, 73)]);
    assert!(content(&frame).iter().all(|byte| *byte == 128));

    let natural = |aspect| {
        let gray = Gray {
            aspect,
            ..plain.clone()
        };
        decoded(&gray).natural_size
    };
    assert_eq!(natural(None), Size::new(178, 146));
    assert_eq!(natural(Some((2, 1))), Size::new(356, 146));
    assert_eq!(natural(Some((1, 3))), Size::new(178, 438));
    assert_eq!(natural(Some((0, 3))), Size::new(178, 146));

    let (sd, hd) = (YuvMatrix::Bt601, YuvMatrix::Bt709);
    let (limited, full) = (YuvRange::Limited, YuvRange::Full);
    for (said, matrix, range) in [
        (None, sd, limited),
        (Some((false, None)), sd, limited),
        (Some((true, None)), sd, full),
        (Some((false, Some([1, 1, 1]))), hd, limited),
        (Some((true, Some([1, 13, 1]))), hd, full),
        (Some((true, Some([1, 13, 0]))), hd, limited),
        // Of its matrix alone.
        (Some((false, Some([2, 2, 1]))), hd, limited),
        (Some((false, Some([1, 1, 6]))), sd, limited),
        (Some((true, Some([1, 1, 2]))), sd, full),
    ] {
        let gray = Gray {
            colors: said,
            ..plain.clone()
        };
        let expected = YuvColorSpace { matrix, range };
        assert_eq!(decoded(&gray).color_space, expected, "{said:?}");
    }
}

/// Its track may have been put together from several.
#[test]
fn a_picture_may_be_of_another_size_than_the_last() {
    let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
    let packets = [
        one.packet(0),
        one.packet(1),
        other.packet_after_others(0),
        other.packet(1),
        one.packet_after_others(0),
    ];
    let packets: Vec<_> = (0..)
        .zip(packets)
        .map(|(at, data)| packet(at, data))
        .collect();
    let frames = decode(&config(one.size, one.record()), &packets).unwrap();
    let found: Vec<_> = frames
        .iter()
        .map(|frame| (frame.time.as_secs(), (frame.size.width, frame.size.height)))
        .collect();
    let (one, other) = (one.size, other.size);
    let expected = [(0, one), (1, one), (2, other), (3, other), (4, one)];
    assert_eq!(found, expected);
}

#[test]
fn what_can_be_drawn_can_be_decoded() {
    for (size, is) in [
        ((4_096, 2_304), true),
        ((2_304, 4_096), true),
        ((8_192, 1_152), true),
        ((1_152, 8_192), true),
        // A row of these is longer in memory than those have pixels.
        ((4_082, 2_310), true),
        ((1_026, 8_192), true),
        ((34, 18), true),
        ((32, 18), true),
        ((34, 16), true),
        ((2, 2), true),
        ((4_098, 2_304), false),
        ((4_096, 2_306), false),
        ((8_194, 16), false),
        ((16, 8_194), false),
        ((8_192, 8_192), false),
    ] {
        let gray = Gray::new(size.0, size.1);
        // Though the file says that it is small.
        let config = config((320, 240), gray.record());
        let decoded = decode(&config, &[packet(0, gray.packet(0))]).map(|frames| {
            let sizes = frames.iter().map(|frame| frame.size);
            sizes.collect::<Vec<_>>()
        });
        // Windows' decoder gives none that are of fewer blocks than 3 by 2.
        let is_too_small = cfg!(windows) && (size.0 <= 32 || size.1 <= 16);
        // OpenH264 doesn't know the level that has as many blocks as these.
        if is_a_little_off() && size == (4_082, 2_310) {
            assert_eq!(decoded, Err(Error::Malformed));
            continue;
        }
        let expected = if is && !is_too_small {
            Ok(vec![Size::new(size.0, size.1)])
        } else {
            Err(Error::NotSupported)
        };
        assert_eq!(decoded, expected, "{size:?}");
    }
}

#[test]
fn a_file_may_be_one_that_no_decoder_makes_anything_of() {
    let error = |said, packets: Vec<Vec<u8>>| {
        let packets: Vec<_> = (0..)
            .zip(packets)
            .map(|(at, data)| packet(at, data))
            .collect();
        decode(&config((320, 240), said), &packets).err()
    };
    let (said, packets) = clip("h264");
    // One that is empty is as good as none.
    let mut with_none = packets.clone();
    with_none.insert(3, Vec::new());
    assert_eq!(error(said.clone(), with_none), None);
    // One that has no slice of a picture, and one that nothing is known of.
    let broken = vec![b"\0\0\0\x02\x0c\xff".to_vec()];
    assert_eq!(error(said, broken), Some(Error::Malformed));
    assert_eq!(error(vec![1, 2, 3], packets), Some(Error::Malformed));
    let (said, packets) = clip("h264_10bit");
    assert_eq!(error(said, packets), Some(Error::NotSupported));
}

/// What is known of a clip but for its pixels: how large its pictures are, and how large
/// they are to be seen, and what its colors are.
type Said = ((u32, u32), (u32, u32), YuvMatrix, YuvRange);

/// Whatever the stream says, and wherever it says it: what comes is what FFmpeg makes of it,
/// to the byte.
#[test]
fn each_clip_is_what_is_known_of_it() {
    let said = |name| -> Said {
        let (sd, limited) = (YuvMatrix::Bt601, YuvRange::Limited);
        let plain = |size| (size, size, sd, limited);
        match name {
            "h264" => plain((178, 146)),
            "h264_colors" => ((64, 64), (64, 64), YuvMatrix::Bt709, YuvRange::Full),
            "h264_cropped" => plain((92, 58)),
            "h264_full_range" => ((502, 374), (669, 374), sd, YuvRange::Full),
            "h264_interlaced" => plain((96, 64)),
            "h264_large" => plain((636, 362)),
            _ => panic!("{name}"),
        }
    };
    for names in [
        &["h264"][..],
        &["h264_colors"],
        &["h264_cropped"],
        &["h264_full_range"],
        &["h264_interlaced"],
        &["h264_large"],
        &[
            "h264_large",
            "h264_cropped",
            "h264",
            "h264_full_range",
            "h264_colors",
            "h264",
        ],
    ] {
        // One after the other, each with its sets before its first packet.
        let (mut packets, mut expected) = (Vec::new(), Vec::new());
        for name in names {
            let first = packets.len();
            let (places, known) = decoded_clip(name);
            let mut shown: Vec<_> = places.iter().zip(first as u64..).collect();
            shown.sort_unstable();
            let times = shown.into_iter().map(|(_, at)| Duration::from_secs(at));
            let known = decode_vp9(&known).into_iter();
            expected.extend(times.zip(known).map(|its| (its, said(name))));
            packets.extend(
                (first as u32..)
                    .zip(with_sets(name))
                    .map(|(at, data)| packet(at, data)),
            );
        }
        let config = config((320, 240), clip(names[0]).0);
        let frames = decode(&config, &packets);
        // It has none of two fields, and nobody is to wait for it to say so.
        if is_a_little_off() && names.contains(&"h264_interlaced") {
            assert_eq!(frames.err(), Some(Error::NotSupported));
            continue;
        }
        let frames = frames.unwrap();
        assert_eq!(expected.len(), packets.len());
        assert_eq!(frames.len(), packets.len());
        for (at, (frame, ((time, known), said))) in frames.iter().zip(&expected).enumerate() {
            let (width, height) = (frame.size.width, frame.size.height);
            let natural = (frame.natural_size.width, frame.natural_size.height);
            let YuvColorSpace { matrix, range } = frame.color_space;
            let found = ((width, height), natural, matrix, range);
            assert_eq!((frame.time, found), (*time, *said), "{names:?}, {at}");
            assert_eq!(frame.rotation, VideoRotation::None);
            assert!(is_same(&content(frame), known), "{names:?}, {at}");
        }
    }
}

/// The packets of `name`, the first with the sets of all.
fn with_sets(name: &str) -> Vec<Vec<u8>> {
    let (said, mut packets) = clip(name);
    let sets = ParameterSets::of_record(&said).unwrap();
    let sets = sets.sps.iter().chain(&sets.pps).map(|set| {
        let len = u32::try_from(set.len()).unwrap().to_be_bytes();
        [&len, *set].concat()
    });
    let sets: Vec<_> = sets.flatten().collect();
    packets[0].splice(0..0, sets);
    packets
}

/// When that is shown, and how large it is.
fn size_of(received: Received) -> Option<(u64, u32, u32)> {
    match received {
        Received::Picture(frame) => {
            Some((frame.time.as_secs(), frame.size.width, frame.size.height))
        }
        _ => None,
    }
}

/// It may take another decoder for the last packet.
#[test]
fn what_is_left_comes_after_the_last_packet() {
    let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
    let mut decoder = media::video_decoder(&config(one.size, one.record())).unwrap();
    let mut sizes = |packets: Vec<Vec<u8>>| {
        decoder.reset();
        let mut sizes = Vec::new();
        for (at, data) in (0..).zip(packets) {
            let packet = packet(at, data);
            while decoder.send(&packet).unwrap() == Sent::Full {
                sizes.extend(size_of(decoder.receive().unwrap()));
            }
        }
        decoder.finish();
        while let Some(size) = size_of(decoder.receive().unwrap()) {
            sizes.push(size);
        }
        sizes
    };
    let both = [(0, 178, 146), (1, 64, 200)];
    let packets = || vec![one.packet_after_others(0), other.packet_after_others(0)];
    assert_eq!(sizes(packets()), both);
    // It is told anew that there are no more, and not before.
    let mut more = packets();
    more.push(other.packet(1));
    assert_eq!(sizes(more), [&both[..], &[(2, 64, 200)]].concat());
    // One that isn't shown before the next is known.
    let cropped = with_sets("h264_cropped").swap_remove(0);
    let both = [(0, 178, 146), (1, 92, 58)];
    assert_eq!(sizes(vec![one.packet_after_others(0), cropped]), both);
}

#[test]
fn one_that_waits_for_its_decoder_is_forgotten_too() {
    let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
    let mut decoder = media::video_decoder(&config(one.size, one.record())).unwrap();
    for (at, data) in (0..).zip([one.packet(0), other.packet_after_others(0)]) {
        let packet = packet(at, data);
        while decoder.send(&packet).unwrap() == Sent::Full {
            decoder.receive().unwrap();
        }
    }
    decoder.reset();
    assert!(matches!(decoder.receive(), Ok(Received::NeedsPacket)));
    decoder.finish();
    assert!(matches!(decoder.receive(), Ok(Received::NeedsPacket)));
}

/// What a packet said holds for those from before it, too, once it was there.
#[test]
fn it_starts_anew_with_what_was_said_last() {
    let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
    let mut decoder = media::video_decoder(&config(one.size, one.record())).unwrap();
    let mut size = |data| {
        decoder.reset();
        assert_eq!(decoder.send(&packet(0, data)), Ok(Sent::Taken));
        decoder.finish();
        match decoder.receive() {
            Ok(Received::Picture(frame)) => (frame.size.width, frame.size.height),
            _ => panic!("no picture"),
        }
    };
    assert_eq!(size(one.packet(0)), one.size);
    assert_eq!(size(other.packet_after_others(0)), other.size);
    assert_eq!(size(other.packet(0)), other.size);
    assert_eq!(size(one.packet_after_others(0)), one.size);
}

/// A decoder may find them to be of another size than the file says, and that may
/// change. It is told as they are seen.
#[test]
fn how_large_it_is_shows_in_its_pictures() {
    let (small, mut wide) = (Gray::new(64, 32), Gray::new(96, 32));
    // Its pixels are twice as high as they are wide.
    wide.aspect = Some((1, 2));
    let mut movie = Movie::new(18);
    let mp4 = &mut movie.pictures.mp4;
    // It is a quarter turned.
    mp4.look = look([0, 1, -1, 0], (64, 48));
    let record = mp4_box(b"avcC", &[&small.record()]);
    mp4.entry = picture_entry(b"avc1", (64, 48), &record);
    mp4.edits.clear();
    for (at, (data, _)) in (0..).zip(&mut mp4.samples) {
        *data = match at {
            0..10 => small.packet(at % 2),
            10 => wide.packet_after_others(0),
            _ => wide.packet(at % 2),
        };
    }
    movie.pictures.offsets = vec![0; 18];
    movie.pictures.keys = (0..18).collect();
    let mut cinema = Parts::of(movie.file(Index::First), None).plays(times(18), RATE);
    let PlayerEvent::Metadata { video, .. } = cinema.told.next() else {
        panic!("it is told first");
    };
    let expected = VideoInfo {
        size: Size::new(48, 64),
        rotation: VideoRotation::Quarter,
    };
    assert_eq!(video, Some(expected));
    let resized = |width, height| PlayerEvent::Resized(Size::new(width, height));
    assert_eq!(cinema.told.next(), resized(32, 64));
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 9);
    // The next is ready.
    assert!(cinema.told.has_none());
    cinema.plays_to(FRAMES * 10);
    assert_eq!(cinema.told.next(), resized(64, 96));
    cinema.plays_to(FRAMES * 17);
    assert!(cinema.told.has_none());
}
