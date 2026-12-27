//! A sound's channels come in the order that WAVE has them.

use std::f32::consts::TAU;

use media_platform::{AacDecoder, AacFormat, AacKind};

use crate::clip::{decode, own_packets};

/// How many turns the tone of each channel takes in 1,024 frames, by its place in
/// WAVE's order (`samples/make.py`).
const TURNS: [f32; 8] = [8.0, 12.0, 16.0, 2.0, 20.0, 24.0, 28.0, 32.0];

/// How loud a tone of `turns` in 1,024 frames is in `samples`.
fn loudness(samples: &[f32], turns: f32) -> f32 {
    let (mut sin, mut cos) = (0.0, 0.0);
    for (at, sample) in samples.iter().enumerate() {
        let angle = TAU * turns * (at % 1_024) as f32 / 1_024.0;
        sin += sample * angle.sin();
        cos += sample * angle.cos();
    }
    f32::hypot(sin, cos) * 2.0 / samples.len() as f32
}

/// At a low rate, too, where some take for granted that there is an upper half.
#[test]
fn a_slow_one_is_what_it_is() {
    let format = AacFormat {
        kind: AacKind::LowComplexity,
        core_rate: 16_000,
        arrangement: 1,
    };
    let packets = own_packets(include_bytes!("../samples/slow.packets"));
    for packet in &packets {
        let decoder = AacDecoder::of_packet(format, packet).unwrap();
        assert_eq!(decoder.format(), &format);
    }
    let decoded = decode(&mut AacDecoder::new(format).unwrap(), &packets);
    assert_eq!(decoded.len(), packets.len() * 1_024);
    // 375 Hz, of a loudness of 1/8.
    let loudness = loudness(&decoded[2 * 1_024..], 24.0);
    assert!((0.1..0.15).contains(&loudness), "{loudness}");
}

fn check(name: &str, clip: &[u8], format: AacFormat) {
    let packets = own_packets(clip);
    assert_eq!(packets.len(), 8, "{name}");
    let count = format.channels().unwrap();
    let decoded = decode(&mut AacDecoder::new(format).unwrap(), &packets);
    // The first ones have nothing before them.
    let steady = &decoded[2 * format.frames() * count..];
    for channel in 0..count {
        let samples: Vec<_> = steady
            .iter()
            .skip(channel)
            .step_by(count)
            .copied()
            .collect();
        for (tone, turns) in TURNS.into_iter().take(count).enumerate() {
            let loudness = loudness(&samples, turns);
            let is_right = if tone == channel {
                (0.1..0.15).contains(&loudness)
            } else {
                loudness < 0.005
            };
            assert!(is_right, "{name}: {tone} is {loudness} loud in {channel}");
        }
    }
}

#[test]
fn each_channel_is_where_wave_has_it() {
    let clips = [
        (3, &include_bytes!("../samples/channels_3.packets")[..]),
        (4, include_bytes!("../samples/channels_4.packets")),
        (5, include_bytes!("../samples/channels_5.packets")),
        (6, include_bytes!("../samples/channels_6.packets")),
        #[cfg(target_os = "macos")]
        (7, include_bytes!("../samples/channels_7.packets")),
    ];
    for (arrangement, clip) in clips {
        let format = AacFormat {
            kind: AacKind::LowComplexity,
            core_rate: 48_000,
            arrangement,
        };
        check(&format!("{arrangement}"), clip, format);
    }
    let format = AacFormat {
        kind: AacKind::HighEfficiency,
        core_rate: 24_000,
        arrangement: 6,
    };
    let clip = include_bytes!("../samples/channels_6_sbr.packets");
    check("6, SBR", clip, format);
}
