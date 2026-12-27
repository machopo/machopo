//! What each kind is decoded to is what FFmpeg decodes it to.

use media_platform::{AacDecoder, AacFormat, AacKind, Error, has_aac, load};

use crate::clip::{
    HIGH_EFFICIENCY, HIGH_EFFICIENCY_V2, LOW_COMPLEXITY, apart, clip, decode, decode_some,
    own_packets,
};

#[test]
fn the_decoders_are_there() {
    load();
    assert!(has_aac());
    #[cfg(windows)]
    assert!(media_platform::has_h264());
}

#[test]
fn it_is_as_ffmpeg_decodes_it() {
    for (name, format, (packets, expected), most) in [
        // Some of its noise is only said to be noise: each decoder makes its own.
        ("aac", LOW_COMPLEXITY, clip!("aac"), 0.1),
        ("he_aac", HIGH_EFFICIENCY, clip!("he_aac"), 0.0001),
        ("he_aac_v2", HIGH_EFFICIENCY_V2, clip!("he_aac_v2"), 0.0001),
    ] {
        let mut decoder = AacDecoder::new(format).unwrap();
        assert_eq!(decoder.format(), &format);
        let decoded = decode(&mut decoder, &packets);
        // Each packet gives as much, the first too.
        let len = format.frames() * 2;
        assert_eq!(decoded.len(), packets.len() * len, "{name}");
        let apart = apart(&decoded, &expected);
        assert!(apart < most, "{name}: {apart}");
        assert!(expected.iter().any(|sample| sample.abs() > 0.1), "{name}");
    }
}

/// A sound that starts anew has nothing in it of the one before.
#[test]
fn it_starts_anew() {
    for (format, (packets, _)) in [
        (HIGH_EFFICIENCY, clip!("he_aac")),
        (HIGH_EFFICIENCY_V2, clip!("he_aac_v2")),
    ] {
        let from = |decoder: &mut AacDecoder| decode(decoder, &packets[5..]);
        let fresh = from(&mut AacDecoder::new(format).unwrap());
        let mut decoder = AacDecoder::new(format).unwrap();
        decode_some(&mut decoder, &packets[..3]);
        decoder.reset();
        let again = from(&mut decoder);
        assert!(apart(&fresh, &again) < 0.000_001, "{format:?}");
        // Without it, it does.
        let mut decoder = AacDecoder::new(format).unwrap();
        decode_some(&mut decoder, &packets[..3]);
        // Of what came before, too, there may be some left.
        let on = from(&mut decoder);
        let on = &on[on.len() - fresh.len()..];
        assert!(apart(&fresh, on) > 0.01, "{format:?}");
    }
}

/// What a decoder for `packet` is of, whose file says `kind`.
fn shown(format: AacFormat, kind: AacKind, packet: &[u8]) -> Result<AacFormat, Error> {
    let said = AacFormat { kind, ..format };
    AacDecoder::of_packet(said, packet).map(|decoder| *decoder.format())
}

#[test]
fn a_packet_shows_what_it_is() {
    let own = |clip: &[u8], format, arrangement| {
        let format = AacFormat {
            arrangement,
            ..format
        };
        (format, own_packets(clip))
    };
    for (format, packets) in [
        (LOW_COMPLEXITY, clip!("aac").0),
        (HIGH_EFFICIENCY, clip!("he_aac").0),
        (HIGH_EFFICIENCY_V2, clip!("he_aac_v2").0),
        own(
            include_bytes!("../samples/channels_3.packets"),
            LOW_COMPLEXITY,
            3,
        ),
        own(
            include_bytes!("../samples/channels_6.packets"),
            LOW_COMPLEXITY,
            6,
        ),
        // Where it starts, half of a packet is only heard with the next one.
        (
            AacFormat {
                core_rate: 32_000,
                arrangement: 1,
                ..LOW_COMPLEXITY
            },
            own_packets(include_bytes!("../samples/starts.packets")),
        ),
        // Each two channels have their own upper half, and that of the low tones, which
        // has none, comes last.
        own(
            include_bytes!("../samples/channels_6_sbr.packets"),
            HIGH_EFFICIENCY,
            6,
        ),
    ] {
        for packet in &packets {
            // All that is said is of the first kind.
            assert_eq!(shown(format, AacKind::LowComplexity, packet), Ok(format));
        }
    }
}

#[test]
fn what_a_file_says_is_believed() {
    let (packets, _) = clip!("aac");
    let said = shown(LOW_COMPLEXITY, AacKind::HighEfficiency, &packets[0]).unwrap();
    assert_eq!(said.kind, AacKind::HighEfficiency);
    // It says nothing of whether the second channel is made from the first.
    let (packets, _) = clip!("he_aac_v2");
    let said = shown(HIGH_EFFICIENCY_V2, AacKind::HighEfficiency, &packets[0]);
    assert_eq!(said, Ok(HIGH_EFFICIENCY_V2));
    // Where macOS has no decoder of all of it, there is one of the lower half.
    let three = AacFormat {
        arrangement: 3,
        ..LOW_COMPLEXITY
    };
    let packets = own_packets(include_bytes!("../samples/channels_3.packets"));
    let said = shown(three, AacKind::HighEfficiency, &packets[0]).unwrap();
    let is_whole = said.kind == AacKind::HighEfficiency;
    assert_eq!(is_whole, cfg!(windows));

    // Broken ones say nothing, nor does a rate that there is no decoder of.
    for packet in [&[][..], &[0xff; 300], &[0; 9_000]] {
        let said = shown(HIGH_EFFICIENCY, AacKind::HighEfficiency, packet);
        assert_eq!(said, Err(Error::InvalidData));
    }
    let slow = AacFormat {
        core_rate: 7_350,
        ..LOW_COMPLEXITY
    };
    let said = shown(slow, AacKind::LowComplexity, &packets[0]);
    assert_eq!(said, Err(Error::NotSupported));
}

/// It has decoded nothing yet.
#[test]
fn a_decoder_by_a_packet_is_a_new_one() {
    let (packets, expected) = clip!("he_aac");
    let mut decoder = AacDecoder::of_packet(HIGH_EFFICIENCY, &packets[0]).unwrap();
    assert!(apart(&decode(&mut decoder, &packets), &expected) < 0.0001);
}

/// Of the first kind, decoded as a later one: nothing is made up for it.
#[test]
fn a_kind_that_it_is_not() {
    #[cfg(target_os = "macos")]
    {
        let (packets, _) = clip!("he_aac_v2");
        let mut decoder = AacDecoder::new(AacFormat {
            kind: AacKind::HighEfficiency,
            ..HIGH_EFFICIENCY_V2
        })
        .unwrap();
        let one = decode(&mut decoder, &packets);
        assert_eq!(one.len(), packets.len() * 2_048);
    }
    let (packets, _) = clip!("aac");
    let as_later = AacFormat {
        kind: AacKind::HighEfficiency,
        ..LOW_COMPLEXITY
    };
    assert_eq!(as_later.sample_rate(), 96_000);
    let decoded = decode(&mut AacDecoder::new(as_later).unwrap(), &packets);
    assert_eq!(decoded.len(), packets.len() * 2_048 * 2);
}

#[test]
fn what_there_is_a_decoder_of() {
    use AacKind::*;
    let is_there = |kind, core_rate, arrangement| {
        let format = AacFormat {
            kind,
            core_rate,
            arrangement,
        };
        match AacDecoder::new(format) {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error, Error::NotSupported);
                false
            }
        }
    };
    for rate in [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 12_345,
    ] {
        for arrangement in 0..=9 {
            let what = format!("{rate}, {arrangement}");
            // Windows has none of eight channels.
            let is_one = (1..=if cfg!(windows) { 6 } else { 7 }).contains(&arrangement);
            assert_eq!(is_there(LowComplexity, rate, arrangement), is_one, "{what}");
            // Of three and five channels, macOS has none; and Windows' go up to 96,000 Hz.
            let is_too_fast = rate > 48_000;
            let is_one = is_one
                && if cfg!(windows) {
                    !is_too_fast
                } else {
                    !matches!(arrangement, 3 | 5)
                };
            assert_eq!(
                is_there(HighEfficiency, rate, arrangement),
                is_one,
                "{what}"
            );
            let is_one = is_one && arrangement == 1;
            assert_eq!(
                is_there(HighEfficiencyV2, rate, arrangement),
                is_one,
                "{what}"
            );
        }
    }
    for rate in [0, 1, 7_350, 7_999, 96_001, 192_000, 1 << 24, u32::MAX] {
        assert!(!is_there(LowComplexity, rate, 2), "{rate}");
        assert!(!is_there(HighEfficiency, rate, 2), "{rate}");
    }
}

/// They share nothing, and none is of the thread that made it.
#[test]
fn they_are_used_on_any_thread() {
    let (packets, expected) = clip!("he_aac");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..4 {
                    let mut decoder = AacDecoder::new(HIGH_EFFICIENCY).unwrap();
                    let (first, second) = packets.split_at(4);
                    let mut decoded = decode_some(&mut decoder, first);
                    let rest = scope.spawn(move || decode(&mut decoder, second));
                    decoded.extend(rest.join().unwrap());
                    assert!(apart(&decoded, &expected) < 0.0001);
                }
            });
        }
    });
}
