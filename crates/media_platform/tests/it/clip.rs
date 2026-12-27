//! The sounds that the tests decode, and what they decode them with.

use media_platform::{AacDecoder, AacFormat, AacKind, Error};

pub const LOW_COMPLEXITY: AacFormat = AacFormat {
    kind: AacKind::LowComplexity,
    core_rate: 48_000,
    arrangement: 2,
};
pub const HIGH_EFFICIENCY: AacFormat = AacFormat {
    kind: AacKind::HighEfficiency,
    core_rate: 24_000,
    arrangement: 2,
};
pub const HIGH_EFFICIENCY_V2: AacFormat = AacFormat {
    kind: AacKind::HighEfficiencyV2,
    core_rate: 24_000,
    arrangement: 1,
};

/// The packets of a clip of `media_ffmpeg`'s, whose `README.md` has its form.
pub fn packets(clip: &[u8]) -> Vec<Vec<u8>> {
    let number = |at: usize| u32::from_le_bytes(clip[at..at + 4].try_into().unwrap()) as usize;
    let mut at = 20 + number(12);
    let mut packets = Vec::new();
    while at < clip.len() {
        packets.push(clip[at + 4..][..number(at)].to_vec());
        at += 4 + number(at);
    }
    assert_eq!(packets.len(), number(16));
    packets
}

/// Those of a clip of this crate's: each has its length before it.
pub fn own_packets(mut clip: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    while let Some((len, rest)) = clip.split_first_chunk() {
        let (packet, rest) = rest.split_at(u32::from_le_bytes(*len) as usize);
        packets.push(packet.to_vec());
        clip = rest;
    }
    packets
}

/// Samples of 16 bits.
pub fn samples(s16: &[u8]) -> Vec<f32> {
    s16.chunks(2)
        .map(|two| f32::from(i16::from_le_bytes(two.try_into().unwrap())) / 32_768.0)
        .collect()
}

/// `media_ffmpeg`'s clip of this name: its packets, and what FFmpeg decodes it to.
macro_rules! clip {
    ($name:literal) => {
        (
            crate::clip::packets(include_bytes!(concat!(
                "../../../media_ffmpeg/tests/samples/",
                $name,
                ".packets"
            ))),
            crate::clip::samples(include_bytes!(concat!(
                "../../../media_ffmpeg/tests/samples/",
                $name,
                ".s16"
            ))),
        )
    };
}
pub(crate) use clip;

/// What comes as a decoder is sent `packet`: its sound, or that of the one before it.
pub fn next(decoder: &mut AacDecoder, packet: &[u8]) -> Option<Result<Vec<f32>, Error>> {
    #[cfg(target_os = "macos")]
    let sound = decoder.decode(packet).map(Some);
    #[cfg(windows)]
    let sound = decoder.decode(packet);
    sound.map(|sound| sound.map(<[f32]>::to_vec)).transpose()
}

/// What comes of `packets`, though more may follow.
pub fn decode_some(decoder: &mut AacDecoder, packets: &[Vec<u8>]) -> Vec<f32> {
    let sounds = packets.iter().filter_map(|packet| next(decoder, packet));
    sounds.flat_map(Result::unwrap).collect()
}

/// All of a sound.
pub fn decode(decoder: &mut AacDecoder, packets: &[Vec<u8>]) -> Vec<f32> {
    #[cfg_attr(target_os = "macos", expect(unused_mut, reason = "it has given all"))]
    let mut all = decode_some(decoder, packets);
    #[cfg(windows)]
    all.extend_from_slice(decoder.finish().unwrap().unwrap_or_default());
    all
}

/// The most that two sounds are apart.
pub fn apart(one: &[f32], other: &[f32]) -> f32 {
    assert_eq!(one.len(), other.len());
    let apart = one
        .iter()
        .zip(other)
        .map(|(one, other)| (one - other).abs());
    apart.fold(0.0, f32::max)
}
