//! What H.264 says of itself before anything of it is decoded (Chromium's
//! `media::H264Parser`).

use crate::fields::Fields;
use crate::mime::CanPlay;

/// The profiles that say of what kind their samples are. In the others there is
/// only one: 4:2:0 of 8 bits.
const SAYS_ITS_SAMPLES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// Whether pictures with this `AVCDecoderConfigurationRecord`, which is what
/// MP4 has for the decoder, are such as are decoded: 4:2:0 of 8 bits. One that
/// doesn't say is taken for that.
pub(crate) fn is_supported(record: &[u8]) -> bool {
    // Of version 1.
    record.first() == Some(&1) && says_so(record).unwrap_or(true)
}

/// What its first sequence parameter set says of that; none if it doesn't.
fn says_so(record: &[u8]) -> Option<bool> {
    let mut fields = Fields(record);
    // Which profile and level, and how long a length is.
    fields.take(5)?;
    // How many such sets there are.
    if fields.u8()? & 0x1f == 0 {
        return None;
    }
    let len = fields.u16()?;
    let mut set = Fields(fields.take(usize::from(len))?);
    // What kind of unit this is.
    set.u8()?;
    let profile = set.u8()?;
    // Which limits it keeps.
    set.u16()?;
    if !SAYS_ITS_SAMPLES.contains(&profile) {
        return Some(true);
    }
    let mut bits = Bits { data: set.0, at: 0 };
    // Its number.
    bits.number()?;
    // 0 is of no colors, which are decoded to gray ones.
    if bits.number()? > 1 {
        return Some(false);
    }
    // How many bits more than 8 the brightness has, and the colors.
    Some(bits.number()? == 0 && bits.number()? == 0)
}

/// Whether H.264 that a type's `codecs` parameter calls `codec` can be played
/// (Chromium's `ParseAVCCodecId`): `avc1.` or `avc3.`, then its profile, which
/// limits it keeps and its level, each in two hexadecimal digits.
pub(crate) fn can_play(codec: &str) -> CanPlay {
    let named = codec.strip_prefix("avc1").or(codec.strip_prefix("avc3"));
    let said = match named {
        // It doesn't say which kind.
        Some("") => return CanPlay::Maybe,
        Some(said) => said.strip_prefix('.'),
        None => None,
    };
    let said = said.filter(|said| said.len() == 6);
    let Some(said) = said.and_then(|said| u32::from_str_radix(said, 16).ok()) else {
        return CanPlay::No;
    };
    let [_, profile, limits, level] = said.to_be_bytes();
    // Those two are for later.
    if limits & 0b11 != 0 {
        return CanPlay::No;
    }
    // Those of the Baseline, the Main and the Extended profile.
    let (baseline, main, extended) = (0x80, 0x40, 0x20);
    let profile = match profile {
        66 | 77 => CanPlay::Probably,
        83 | 86 | 88 | 100 | 110 | 118 | 122 | 128 | 244 if limits & (baseline | main) != 0 => {
            CanPlay::Probably
        }
        100 | 110 | 122 | 244 if limits & extended != 0 => CanPlay::Maybe,
        100 => CanPlay::Probably,
        // Such as few make, or of which more than this is needed for all of it.
        83 | 86 | 88 | 118 | 128 => CanPlay::Maybe,
        // Of more bits or colors than are decoded, or none that there is.
        _ => CanPlay::No,
    };
    let is_level = matches!(level, 10..=13 | 20..=22 | 30..=32 | 40..=42 | 50..=52 | 60..=62);
    let level = if is_level {
        CanPlay::Probably
    } else {
        CanPlay::Maybe
    };
    profile.min(level)
}

/// Whether other pictures are made from that of `packet`, as its first slice says
/// (`nal_ref_idc`): it has to be decoded then, whether it is seen or not. How
/// long the lengths in it are, `record` has.
pub(crate) fn is_referred_to(record: &[u8], packet: &[u8]) -> bool {
    let len = record.get(4).map_or(3, |byte| byte & 3).saturating_add(1);
    let mut fields = Fields(packet);
    let mut unit = || {
        let len = fields.take(len.into())?;
        let len = len
            .iter()
            .fold(0_usize, |len, byte| len << 8 | usize::from(*byte));
        fields.take(len)
    };
    while let Some(unit) = unit() {
        let head = unit.first().copied().unwrap_or(0);
        match head & 0x1f {
            1 | 5 => return head & 0x60 != 0,
            // How others that follow are coded.
            7 | 8 => return true,
            _ => {}
        }
    }
    // Nothing says so.
    true
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn next(&mut self) -> Option<bool> {
        let byte = self.data.get(self.at / 8)?;
        let bit = byte << (self.at % 8) & 0x80;
        self.at = self.at.saturating_add(1);
        Some(bit != 0)
    }

    /// One written as short as it is small (`ue(v)`): as many bits after the
    /// first 1 as there are 0s before it.
    fn number(&mut self) -> Option<u32> {
        let mut zeros = 0_u32;
        while !self.next()? {
            zeros = zeros.saturating_add(1);
        }
        let mut number = 1_u32;
        for _ in 0..zeros {
            number = number.checked_mul(2)? | u32::from(self.next()?);
        }
        number.checked_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As encoders wrote them, each of pictures that `profile` says.
    const HIGH: &str = "0164000cffe1001a6764000cacd9830578888c0440000003004000000f03c50a66800100\
                        0668e97844b22cfdf8f800";
    const BASELINE: &str = "0142c01effe100176742c01e9a720283f60220000003002000000611e2c5c9";
    const MAIN: &str = "014d400dff010013274d400da918283e600d418041adb0ad7bdf01";
    const HIGH_444: &str = "01f4000cffe1001967f4000c919b28283f6022000003000200000300281e28532c";

    fn bytes(hex: &str) -> Vec<u8> {
        let digits = hex.as_bytes().chunks(2);
        let byte = |two| u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap();
        digits.map(byte).collect()
    }

    #[test]
    fn pictures_of_8_bits_and_4_2_0_are() {
        for (record, is) in [
            (HIGH, true),
            (BASELINE, true),
            (MAIN, true),
            (HIGH_444, false),
        ] {
            assert_eq!(is_supported(&bytes(record)), is, "{record}");
        }
        // Of another version, or none.
        let mut record = bytes(HIGH);
        record[0] = 2;
        assert!(!is_supported(&record));
        assert!(!is_supported(&[]));
    }

    #[test]
    fn what_a_types_parameter_names() {
        use CanPlay::{Maybe, No, Probably};

        for (codec, expected) in [
            ("avc1.42E01E", Probably),
            ("avc3.42e01e", Probably),
            ("avc1.4D401F", Probably),
            ("avc1.640028", Probably),
            // As good as the lesser one whose limits it keeps.
            ("avc1.58A01E", Probably),
            ("avc1.6E401E", Probably),
            ("avc1.F4801E", Probably),
            ("avc1.64201E", Maybe),
            ("avc1.7A201E", Maybe),
            // Extended, and those with more than one picture in each.
            ("avc1.58001E", Maybe),
            ("avc1.53001E", Maybe),
            ("avc1.56001E", Maybe),
            ("avc1.76001E", Maybe),
            ("avc1.80001E", Maybe),
            // Of 10 bits, of 4:2:2, of 4:4:4.
            ("avc1.6E001E", No),
            ("avc1.7A001E", No),
            ("avc1.F4001E", No),
            // No such profile, limits or level.
            ("avc1.43E01E", No),
            ("avc1.42E11E", No),
            ("avc1.42E21E", No),
            ("avc1.42E00E", Maybe),
            ("avc1.42E03F", Maybe),
            ("avc1.42E03E", Probably),
            ("avc1", Maybe),
            ("avc3", Maybe),
            ("avc1.", No),
            ("avc1.42E0", No),
            ("avc1.42E01E1", No),
            ("avc1.0042E01E", No),
            ("avc1.+2E01E", No),
            ("avc1.66.30", No),
            ("avc142E01E1", No),
            ("avc2.42E01E", No),
            ("AVC1.42E01E", No),
            ("", No),
        ] {
            assert_eq!(can_play(codec), expected, "{codec}");
        }
    }

    /// A record with a set of `profile` whose numbers are `bits`.
    fn record(profile: u8, bits: &str) -> Vec<u8> {
        let mut set = vec![0x67, profile, 0, 12];
        // Something is after them always.
        let bits = format!("{bits}10101010");
        for byte in bits.as_bytes().chunks(8) {
            let bit = |(at, bit): (usize, &u8)| u8::from(*bit == b'1') << (7 - at);
            set.push(byte.iter().enumerate().map(bit).sum());
        }
        let mut record = vec![1, profile, 0, 12, 0xff, 0xe1, 0, set.len() as u8];
        record.extend(set);
        record
    }

    #[test]
    fn what_they_are_is_said_in_a_few_bits() {
        // The set's number, the colors, and how many bits more than 8 there are:
        // "1" is 0, "010" is 1, "011" is 2.
        for (bits, is) in [
            ("1 010 1 1", true),
            ("00110 010 1 1", true),
            // Without colors.
            ("1 1 1 1", true),
            // 4:2:2, and 4:4:4.
            ("1 011 1 1", false),
            ("1 00100 1 1", false),
            // 10 bits, of the one or the other.
            ("1 010 011 1", false),
            ("1 010 1 011", false),
        ] {
            let bits = bits.replace(' ', "");
            for profile in SAYS_ITS_SAMPLES {
                assert_eq!(
                    is_supported(&record(profile, &bits)),
                    is,
                    "{bits}, {profile}"
                );
            }
            // The others have but one kind, and something else there.
            for profile in [66, 77, 88] {
                assert!(is_supported(&record(profile, &bits)), "{bits}, {profile}");
            }
        }
    }

    /// The pictures themselves may say it then.
    #[test]
    fn one_that_does_not_say_is_taken_for_such() {
        let whole = bytes(HIGH_444);
        for len in 1..15 {
            assert!(is_supported(&whole[..len]), "{len}");
        }
        let mut none = whole;
        none[5] = 0xe0;
        assert!(is_supported(&none));
        // A number that never ends, and one that is too large.
        assert!(is_supported(&record(100, &"0".repeat(200))));
        let large = format!("1{}1{}", "0".repeat(40), "1".repeat(40));
        assert!(is_supported(&record(100, &large)));
    }

    #[test]
    fn whether_others_are_made_from_a_picture_shows_in_its_first_slice() {
        // Lengths are of 1, 2 and 4 bytes, by the record.
        let lens = [(0xfc, 1), (0xfd, 2), (0xff, 4)];
        let packet = |bytes: usize, units: &[&[u8]]| {
            let unit = |unit: &&[u8]| {
                let len = (unit.len() as u32).to_be_bytes();
                [&len[4 - bytes..], unit].concat()
            };
            units.iter().flat_map(unit).collect::<Vec<_>>()
        };
        let referred = |units: &[&[u8]]| {
            let is = lens.map(|(byte, bytes)| {
                let record = [1, 100, 0, 12, byte, 0xe1];
                is_referred_to(&record, &packet(bytes, units))
            });
            assert!(is[0] == is[1] && is[1] == is[2], "{units:?}");
            is[0]
        };
        for (units, is) in [
            // One of a picture that is made from others, and from none.
            (&[&[0x01, 9][..]][..], false),
            (&[&[0x21, 9]], true),
            (&[&[0x61, 9]], true),
            // That bit says nothing.
            (&[&[0x81, 9]], false),
            (&[&[0x05, 9]], false),
            (&[&[0x65, 9]], true),
            // Only the first counts, and what is before it doesn't matter: where a
            // picture starts, and what else is known of it.
            (&[&[0x01, 9], &[0x61, 9]], false),
            (&[&[0x09, 0x10], &[0x06, 5, 1, 0x80], &[0x01, 9]], false),
            (&[&[0x69, 0x10], &[0x66, 5, 1, 0x80], &[0x01, 9]], false),
            (&[&[], &[0x01, 9]], false),
            // Those after it may need what it brings.
            (&[&[0x67, 100, 0, 12], &[0x01, 9]], true),
            (&[&[0x68, 9], &[0x01, 9]], true),
            // Nothing says so.
            (&[&[0x06, 5]], true),
            (&[], true),
        ] {
            assert_eq!(referred(units), is, "{units:?}");
        }
        // One that is cut short.
        let record = [1, 100, 0, 12, 0xff];
        for cut in [&[0, 0, 0, 9, 0x01, 9][..], &[0, 0, 0], &[0xff; 9]] {
            assert!(is_referred_to(&record, cut), "{cut:?}");
        }
        // A record that doesn't say is most likely as others are.
        assert!(!is_referred_to(&[], &[0, 0, 0, 2, 0x01, 9]));
        let long = [&[0, 0, 1, 1, 0x61][..], &[9; 256]].concat();
        assert!(is_referred_to(&[], &long));
    }
}
