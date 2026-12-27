//! What is said of AAC before any of its sound (ISO/IEC 14496-3's
//! `AudioSpecificConfig`; Chromium's `media::mp4::AAC`).

use media_base::BitReader;

/// The sample rates that have a number.
const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// How many channels each arrangement has, from the first one on.
const CHANNELS: [u8; 7] = [1, 2, 3, 4, 5, 6, 8];

/// Sound whose upper half is made from its lower one, and such whose two channels
/// are made from one, too.
const SBR: u32 = 5;
const PS: u32 = 29;

/// The highest rate that is doubled to.
const MOST_DOUBLED: u32 = 48_000;

/// What a packet of AAC is decoded to. Its header may say of it only what a
/// decoder of the first kind of AAC makes of it, at half the rate or in one
/// channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AacForm {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    /// How many frames.
    pub(crate) frames: u32,
}

/// What a config says.
#[cfg_attr(
    not(any(target_os = "macos", windows)),
    expect(
        dead_code,
        reason = "FFmpeg reads the config itself, so only the systems' decoders ask all of it"
    )
)]
pub(crate) struct SpecificConfig {
    /// Main, low complexity, scalable sample rate or long-term prediction: 1 to 4.
    pub(crate) kind: u32,
    /// The sample rate of the lower half.
    pub(crate) lower: u32,
    /// That of all of it, if it says that there is more.
    pub(crate) whole: Option<u32>,
    pub(crate) has_ps: bool,
    /// By its number, 1 to 7.
    pub(crate) arrangement: u8,
    /// How many there are without PS.
    pub(crate) channels: u8,
    /// Its frames are of 960 samples, not of 1,024.
    pub(crate) has_short_frames: bool,
}

impl SpecificConfig {
    /// None if it is of a kind that nobody has.
    pub(crate) fn parse(config: &[u8]) -> Option<Self> {
        let mut bits = BitReader::new(config);
        let mut kind = bits.bits(5)?;
        let lower = rate(&mut bits)?;
        let arrangement = bits.bits(4)?;
        let mut has_ps = kind == PS;
        let mut whole = None;
        if matches!(kind, SBR | PS) {
            whole = Some(rate(&mut bits)?);
            kind = bits.bits(5)?;
        }
        if !matches!(kind, 1..=4) {
            return None;
        }
        let has_short_frames = bits.flag().unwrap_or(false);
        if whole.is_none()
            && let Some((rate, is_ps)) = said_after(&mut bits)
        {
            (whole, has_ps) = (Some(rate), is_ps);
        }
        let index = usize::try_from(arrangement).ok()?.checked_sub(1)?;
        Some(Self {
            kind,
            lower,
            whole,
            has_ps,
            arrangement: u8::try_from(arrangement).ok()?,
            channels: *CHANNELS.get(index)?,
            has_short_frames,
        })
    }
}

/// The sample rate and the channels of what sound with this `config` is decoded
/// to; none if it is of a kind that nobody has. A `config` may be only of the lower
/// half, with nothing that says so but the type that the page has for it:
/// `has_sbr`.
pub(crate) fn form(config: &[u8], has_sbr: bool) -> Option<(u32, u8)> {
    let config = SpecificConfig::parse(config)?;
    let rate = match config.whole {
        Some(rate) => rate,
        None if has_sbr => config.lower.saturating_mul(2).min(MOST_DOUBLED),
        None => config.lower,
    };
    let channels = match config.channels {
        // If they aren't made from it after all, both are that one.
        1 if config.has_ps || has_sbr => 2,
        channels => channels,
    };
    (rate != 0).then_some((rate, channels))
}

fn rate(bits: &mut BitReader<'_>) -> Option<u32> {
    match bits.bits(4)? {
        15 => bits.bits(24),
        number => RATES.get(usize::try_from(number).ok()?).copied(),
    }
}

/// The rate with the upper half, and whether there are two channels made from one,
/// where that is said so that who doesn't know of it reads over it.
fn said_after(bits: &mut BitReader<'_>) -> Option<(u32, bool)> {
    // Whether it goes by another codec's.
    if bits.flag()? {
        bits.bits(14)?;
    }
    if bits.flag()? {
        bits.flag()?;
    }
    let has_sbr = bits.bits(11)? == 0x2b7 && bits.bits(5)? == SBR && bits.flag()?;
    let rate = if has_sbr { rate(bits)? } else { return None };
    let has_ps = bits.bits(11) == Some(0x548) && bits.flag() == Some(true);
    Some((rate, has_ps))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use super::{AacForm, form};

    /// The bits of `text`, and 0s until a byte is full.
    pub(crate) fn config(text: &str) -> Vec<u8> {
        let bits: Vec<u8> = text.bytes().filter(|bit| *bit != b' ').collect();
        let byte = |bits: &[u8]| {
            let bit = |(at, bit): (usize, &u8)| u8::from(*bit == b'1') << (7 - at);
            bits.iter().enumerate().map(bit).sum()
        };
        bits.chunks(8).map(byte).collect()
    }

    #[test]
    fn what_it_is_decoded_to() {
        for (what, bits, expected) in [
            ("low complexity", "00010 0100 0010 000", (44_100, 2)),
            ("one channel", "00010 0111 0001 000", (22_050, 1)),
            ("seven and one", "00001 0011 0111 000", (48_000, 8)),
            ("five and one", "00100 0011 0110 000", (48_000, 6)),
            (
                "a rate without a number",
                "00010 1111 000000000011000000111001 0010 000",
                (12_345, 2),
            ),
            // Said first: of 24,000 Hz, with the upper half of 48,000.
            ("SBR", "00101 0110 0010 0011 00010 000", (48_000, 2)),
            ("SBR of one", "00101 0110 0001 0011 00010 000", (48_000, 1)),
            ("PS", "11101 0110 0001 0011 00010 000", (48_000, 2)),
            // Said after all else.
            (
                "SBR after",
                "00010 0110 0010 000 01010110111 00101 1 0011",
                (48_000, 2),
            ),
            (
                "SBR after more of the rest",
                "00010 0110 0010 0 1 00000000000000 1 0 01010110111 00101 1 0011",
                (48_000, 2),
            ),
            (
                "PS after",
                "00010 0110 0001 000 01010110111 00101 1 0011 10101001000 1",
                (48_000, 2),
            ),
            (
                "no PS after",
                "00010 0110 0001 000 01010110111 00101 1 0011 10101001000 0",
                (48_000, 1),
            ),
            (
                "no SBR after",
                "00010 0110 0010 000 01010110111 00101 0",
                (24_000, 2),
            ),
            (
                "something else after",
                "00010 0110 0010 000 01010110110 00101 1 0011",
                (24_000, 2),
            ),
        ] {
            assert_eq!(form(&config(bits), false), Some(expected), "{what}");
        }
    }

    #[test]
    fn it_is_what_shows_as_it_is_decoded() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media_ffmpeg/tests/samples");
        // What the last ones say of themselves is of their lower half alone.
        for (name, lower) in [
            ("aac", None),
            ("he_aac", None),
            ("he_aac_v2", None),
            ("he_aac", Some([0x13, 0x10])),
            ("he_aac_v2", Some([0x13, 0x08])),
        ] {
            let clip = std::fs::read(samples.join(name).with_extension("packets")).unwrap();
            let number = |at: usize| u32::from_le_bytes(clip[at..at + 4].try_into().unwrap());
            let start = 20 + number(12) as usize;
            let packet = &clip[start + 4..][..number(start) as usize];
            let config = lower.as_ref().map_or(&clip[20..start], |lower| &lower[..]);
            let shows = AacForm::of(config, packet).unwrap();
            let expected = Some((shows.sample_rate, shows.channels));
            assert_eq!(form(config, lower.is_some()), expected, "{name}, {lower:?}");
        }
    }

    /// Only the page may know that there is more to it.
    #[test]
    fn what_its_type_says_of_it() {
        for (what, bits, expected) in [
            ("two channels", "00010 0111 0010 000", (44_100, 2)),
            ("one channel", "00010 0110 0001 000", (48_000, 2)),
            ("no rate that is higher", "00010 0100 0010 000", (48_000, 2)),
            ("it is said", "00101 1000 0010 0111 00010 000", (22_050, 2)),
        ] {
            assert_eq!(form(&config(bits), true), Some(expected), "{what}");
        }
    }

    #[test]
    fn what_nobody_has() {
        for (what, bits) in [
            ("nothing", ""),
            ("no kind", "00000 0100 0010 000"),
            ("another kind", "00110 0100 0010 000"),
            ("another kind, with SBR", "00101 0110 0010 0011 00110 000"),
            ("a kind with a longer number", "11111 001010 0100 0010 000"),
            ("no such rate", "00010 1101 0010 000"),
            (
                "a rate of 0",
                "00010 1111 000000000000000000000000 0010 000",
            ),
            ("channels that are said elsewhere", "00010 0100 0000 000"),
            ("no such channels", "00010 0100 1000 000"),
        ] {
            assert_eq!(form(&config(bits), false), None, "{what}");
        }
    }
}
