//! Windows' decoder gives the sound of a packet as it is sent the next one.

use media_platform::{AacDecoder, AacFormat, AacKind, Error};

use crate::clip::{
    HIGH_EFFICIENCY, HIGH_EFFICIENCY_V2, LOW_COMPLEXITY, apart, clip, decode, next, own_packets,
};

/// What comes of each of `packets`, the last one too.
fn each(decoder: &mut AacDecoder, packets: &[&[u8]]) -> Vec<Result<Vec<f32>, Error>> {
    let mut sounds = Vec::new();
    for (at, packet) in packets.iter().enumerate() {
        let sound = next(decoder, packet);
        assert_eq!(sound.is_none(), at == 0);
        sounds.extend(sound);
    }
    let last = decoder.finish().transpose();
    sounds.extend(last.map(|sound| sound.map(<[f32]>::to_vec)));
    assert_eq!(sounds.len(), packets.len());
    sounds
}

fn slices(packets: &[Vec<u8>]) -> Vec<&[u8]> {
    packets.iter().map(|packet| &packet[..]).collect()
}

#[test]
fn a_sound_comes_with_the_next_packet() {
    let (packets, expected) = clip!("he_aac");
    let mut decoder = AacDecoder::new(HIGH_EFFICIENCY).unwrap();
    assert_eq!(decoder.finish(), Ok(None));
    for _ in 0..2 {
        let sounds = each(&mut decoder, &slices(&packets));
        for (sound, expected) in sounds.iter().zip(expected.chunks(2 * 2_048)) {
            assert!(apart(sound.as_ref().unwrap(), expected) < 0.0001);
        }
        // There is nothing more, and what follows starts anew.
        assert_eq!(decoder.finish(), Ok(None));
    }
}

/// Forgotten, a packet has no sound.
#[test]
fn what_was_late_does_not_come_after_a_reset() {
    let (packets, expected) = clip!("he_aac");
    let mut decoder = AacDecoder::new(HIGH_EFFICIENCY).unwrap();
    assert_eq!(decoder.decode(&packets[3]), Ok(None));
    decoder.reset();
    assert_eq!(decoder.finish(), Ok(None));
    assert!(apart(&decode(&mut decoder, &packets), &expected) < 0.0001);
}

/// Whether nothing comes of it, or what the decoder makes up for it: those after it are
/// heard as if nothing had been, or as if the sound started there.
#[test]
fn a_broken_packet_is_got_over() {
    // The second is right, but of one channel. A decoder of the later kinds has no sound of
    // two from there on, until it starts anew.
    let bad: [&[u8]; 6] = [
        &[0xff; 300],
        &[0; 40],
        &[0xa5; 200],
        &[],
        &[0x21],
        &[0; 100_000],
    ];
    for (format, (packets, _)) in [
        (LOW_COMPLEXITY, clip!("aac")),
        (HIGH_EFFICIENCY, clip!("he_aac")),
        (HIGH_EFFICIENCY_V2, clip!("he_aac_v2")),
    ] {
        let packets = slices(&packets);
        let mut decoder = AacDecoder::new(format).unwrap();
        // All of them have some noise that is only described, which is another each time.
        let is_as = |sound: &[f32], expected: &Result<Vec<f32>, Error>| {
            apart(sound, expected.as_ref().unwrap()) < 0.1
        };
        let whole = each(&mut decoder, &packets);
        for broken in [0..1, 0..3, 3..4, 3..6, 5..packets.len()] {
            let mut fresh = AacDecoder::new(format).unwrap();
            let rest = each(&mut fresh, &packets[broken.end..]);
            for bad in bad {
                let mut packets = packets.clone();
                packets[broken.clone()].fill(bad);
                let sounds = each(&mut decoder, &packets);
                let is_made_up = sounds[broken.clone()].iter().any(Result::is_ok);
                // What there is of the last broken one isn't the sound of the one after it.
                if let [.., Ok(one), Ok(next)] = &sounds[..packets.len().min(broken.end + 1)]
                    && broken.end < packets.len()
                {
                    let what = (format.kind, &broken, bad.first(), bad.len());
                    assert!(apart(one, next) > 0.1, "{what:?}");
                }
                for (at, sound) in sounds.iter().enumerate() {
                    let what = (format.kind, &broken, bad.first(), bad.len(), at);
                    if broken.contains(&at) {
                        assert_ne!(sound, &Err(Error::NotSupported), "{what:?}");
                        continue;
                    }
                    let sound = sound.as_ref();
                    let sound = sound.unwrap_or_else(|error| panic!("{what:?}: {error:?}"));
                    let is_as_whole = is_as(sound, &whole[at]);
                    let is_right = match at.checked_sub(broken.end) {
                        // The one next to it has some of what is made up.
                        None => is_as_whole || at + 1 == broken.start && is_made_up,
                        // Where some was made up, it is the decoder's how long that is heard.
                        Some(after) => is_as_whole || is_as(sound, &rest[after]) || is_made_up,
                    };
                    assert!(is_right, "{what:?}");
                }
            }
        }
    }
}

/// Of nothing but broken ones there is no sound, however long they are.
#[test]
fn broken_ones_that_come_first_are_silent() {
    for format in [LOW_COMPLEXITY, HIGH_EFFICIENCY, HIGH_EFFICIENCY_V2] {
        for len in [64, 8_192, 8_193, 40_000, 65_535, 65_536] {
            let mut decoder = AacDecoder::new(format).unwrap();
            let packet = vec![0xff; len];
            let sounds = each(&mut decoder, &[&packet[..]; 50]);
            let is_silent = |sound| sound == Err(Error::InvalidData);
            assert!(sounds.into_iter().all(is_silent), "{format:?}, {len}");
        }
    }
}

/// What a packet is only shows as it is decoded.
#[test]
fn one_of_another_kind_is_not_taken_for_it() {
    let one_channel = AacFormat {
        kind: AacKind::HighEfficiency,
        ..HIGH_EFFICIENCY_V2
    };
    let lower = |format| AacFormat {
        kind: AacKind::LowComplexity,
        ..format
    };
    for (said, (packets, _)) in [
        (lower(HIGH_EFFICIENCY), clip!("he_aac")),
        (lower(HIGH_EFFICIENCY_V2), clip!("he_aac_v2")),
        (one_channel, clip!("he_aac_v2")),
    ] {
        let mut decoder = AacDecoder::new(said).unwrap();
        for sound in each(&mut decoder, &slices(&packets)) {
            assert_eq!(sound, Err(Error::NotSupported), "{said:?}");
        }
    }
}

/// A rate that the system doesn't know is only what it is played at.
#[test]
fn a_rate_of_its_own_changes_nothing_else() {
    let packets = own_packets(include_bytes!("../samples/channels_6.packets"));
    let sound = |core_rate| {
        let format = AacFormat {
            core_rate,
            arrangement: 6,
            ..LOW_COMPLEXITY
        };
        let decoder = AacDecoder::of_packet(format, &packets[0]);
        let mut decoder = decoder.unwrap();
        assert_eq!(decoder.format(), &format);
        decode(&mut decoder, &packets)
    };
    assert!(sound(48_000) == sound(47_999));
}
