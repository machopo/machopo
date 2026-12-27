//! Packets that nobody would make.

use media_platform::{AacDecoder, AacFormat, AacKind, Error};

use crate::clip::{HIGH_EFFICIENCY, HIGH_EFFICIENCY_V2, LOW_COMPLEXITY, clip, next, own_packets};
#[cfg(target_os = "macos")]
use crate::clip::{apart, decode};

/// Numbers that look random and are the same each run (xorshift).
pub struct Random(pub u64);

impl Random {
    /// Under `end`.
    pub fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as usize % end
    }
}

/// A few of its bytes others, or its end cut off or made longer.
pub fn broken(packet: &[u8], random: &mut Random) -> Vec<u8> {
    let mut packet = packet.to_vec();
    match random.below(8) {
        0 => packet.truncate(random.below(packet.len())),
        1 => packet.resize(packet.len() + random.below(9_000), random.below(256) as u8),
        2 => packet.fill_with(|| random.below(256) as u8),
        3 => packet.fill(random.below(256) as u8),
        _ => {
            for _ in 0..=random.below(8) {
                let at = random.below(packet.len());
                packet[at] = random.below(256) as u8;
            }
        }
    }
    packet
}

/// Whatever they hold, and whatever they are said to be: an error, or as much sound
/// as from any other, all of it numbers.
#[test]
fn nothing_comes_of_them_but_sound_or_an_error() {
    let eight = own_packets(include_bytes!("../samples/channels_7.packets"));
    let six = own_packets(include_bytes!("../samples/channels_6_sbr.packets"));
    let clips = [
        (LOW_COMPLEXITY, clip!("aac").0),
        (HIGH_EFFICIENCY, clip!("he_aac").0),
        (HIGH_EFFICIENCY_V2, clip!("he_aac_v2").0),
        (arranged(LOW_COMPLEXITY, 7), eight),
        (arranged(HIGH_EFFICIENCY, 6), six),
    ];
    let clips = &clips;
    let kinds = [
        AacKind::LowComplexity,
        AacKind::HighEfficiency,
        AacKind::HighEfficiencyV2,
    ];
    let one_of_them = |seed: u64| {
        let mut random = Random(seed * 2 + 1);
        let (mut sounds, mut errors) = (0, 0);
        for _ in 0..200 {
            let (format, clip) = &clips[random.below(clips.len())];
            let format = match random.below(2) {
                0 => *format,
                _ => AacFormat {
                    kind: kinds[random.below(3)],
                    core_rate: [8_000, 24_000, 48_000, 96_000, 12_345][random.below(5)],
                    arrangement: 1 + random.below(7) as u8,
                },
            };
            let Ok(mut decoder) = AacDecoder::new(format) else {
                continue;
            };
            for _ in 0..30 {
                let packet = &clip[random.below(clip.len())];
                let packet = match random.below(4) {
                    0 => packet.clone(),
                    _ => broken(packet, &mut random),
                };
                match next(&mut decoder, &packet) {
                    None => {}
                    Some(Ok(samples)) => {
                        sounds += 1;
                        let len = format.frames() * format.channels().unwrap();
                        assert_eq!(samples.len(), len);
                        assert!(samples.iter().all(|sample| sample.is_finite()));
                        // Windows' has some that are far too loud.
                        let is_loud = samples.iter().any(|sample| sample.abs() > 8.0);
                        assert!(!(cfg!(windows) && is_loud));
                    }
                    Some(Err(error)) => {
                        errors += 1;
                        // Windows' decoder makes of a packet what shows as it is decoded.
                        let is_other = cfg!(windows) && error == Error::NotSupported;
                        assert!(is_other || error == Error::InvalidData);
                    }
                }
                if random.below(16) == 0 {
                    decoder.reset();
                }
                if let Ok(decoder) = AacDecoder::of_packet(format, &packet) {
                    assert_eq!(decoder.format().core_rate, format.core_rate);
                }
            }
        }
        // Both happened.
        assert!(sounds > 100 && errors > 100, "{sounds}, {errors}");
    };
    std::thread::scope(|scope| {
        for seed in 0..4 {
            scope.spawn(move || one_of_them(seed));
        }
    });
}

fn arranged(format: AacFormat, arrangement: u8) -> AacFormat {
    AacFormat {
        arrangement,
        ..format
    }
}

/// A sound goes on after a broken one as it would if it started there.
#[cfg(target_os = "macos")]
#[test]
fn it_goes_on_after_a_broken_packet() {
    for (format, (packets, _)) in [
        (LOW_COMPLEXITY, clip!("aac")),
        (HIGH_EFFICIENCY, clip!("he_aac")),
        (HIGH_EFFICIENCY_V2, clip!("he_aac_v2")),
    ] {
        let fresh = decode(&mut AacDecoder::new(format).unwrap(), &packets[6..]);
        // The first kind's has noise that is made anew each time. What ends as the
        // broken one comes rings on a little.
        let most = match format.kind {
            AacKind::LowComplexity => 0.1,
            _ => 0.001,
        };
        for bad in [&[0xff; 300][..], &[0; 100_000]] {
            let mut decoder = AacDecoder::new(format).unwrap();
            decode(&mut decoder, &packets[..5]);
            assert_eq!(decoder.decode(bad), Err(Error::InvalidData));
            let rest = decode(&mut decoder, &packets[6..]);
            assert!(apart(&rest, &fresh) < most, "{format:?}");
        }
        // One without anything in it isn't the end, nor does the sound start anew.
        let whole = decode(&mut AacDecoder::new(format).unwrap(), &packets);
        let mut decoder = AacDecoder::new(format).unwrap();
        let mut decoded = Vec::new();
        for packet in &packets {
            decoded.extend_from_slice(decoder.decode(packet).unwrap());
            assert_eq!(decoder.decode(&[]), Err(Error::InvalidData));
        }
        assert!(apart(&decoded, &whole) < 0.000_01, "{format:?}");
    }
}

/// A decoder that only ever had broken ones is as good as a new one.
#[cfg(target_os = "macos")]
#[test]
fn broken_ones_come_first() {
    let (packets, expected) = clip!("he_aac");
    let mut decoder = AacDecoder::new(HIGH_EFFICIENCY).unwrap();
    for _ in 0..50 {
        assert_eq!(decoder.decode(&[0xff; 64]), Err(Error::InvalidData));
    }
    let decoded = decode(&mut decoder, &packets);
    assert!(apart(&decoded, &expected) < 0.0001);
}
