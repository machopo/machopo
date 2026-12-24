//! What VP9 says of itself before anything of it is decoded (Chromium's
//! `media::Vp9Parser`).

use crate::fields::Fields;
use crate::mime::CanPlay;

/// What the header of a picture starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    /// Of what kind its samples are, from 0 to 3.
    profile: u8,
    /// It is made from no other.
    pub(crate) is_key: bool,
    /// It isn't only there for others to be made from it.
    is_shown: bool,
}

impl FrameHeader {
    /// Of the first picture that `packet` has; none if that is none of VP9's.
    pub(crate) fn read(packet: &[u8]) -> Option<Self> {
        let first = *packet.first()?;
        if first >> 6 != 0b10 {
            return None;
        }
        let profile = first >> 5 & 1 | first >> 3 & 2;
        // The last one has a bit more before the others.
        let flags = if profile == 3 { first } else { first >> 1 };
        let [is_another, is_made_from_others, is_shown] = [4, 2, 1].map(|bit| flags & bit != 0);
        Some(Self {
            profile,
            is_key: !is_another && !is_made_from_others,
            is_shown: is_another || is_shown,
        })
    }

    /// Whether it is such as is decoded: 4:2:0 of 8 bits.
    pub(crate) fn is_supported(self) -> bool {
        is_supported(self.profile)
    }
}

pub(crate) fn is_supported(profile: u8) -> bool {
    profile == 0
}

/// Whether anything of `packet` is shown. It may have several pictures, of which
/// one is, mostly; or one that others will be made from.
pub(crate) fn is_shown(packet: &[u8]) -> bool {
    // What can't be read is a decoder's to judge.
    let is_shown = |frame: &[u8]| FrameHeader::read(frame).is_none_or(|header| header.is_shown);
    let Some((sizes, bytes)) = index(packet) else {
        return is_shown(packet);
    };
    let mut frames = Fields(packet);
    sizes.chunks(bytes).any(|size| {
        let bytes = size.iter().rev();
        let size = bytes.fold(0_usize, |size, byte| size << 8 | usize::from(*byte));
        frames.take(size).is_none_or(is_shown)
    })
}

/// How long each of the pictures of `packet` is, and how many bytes each of those
/// numbers has; none if it has but one.
fn index(packet: &[u8]) -> Option<(&[u8], usize)> {
    let mark = *packet.last()?;
    if mark >> 5 != 0b110 {
        return None;
    }
    let count = usize::from(mark & 7).saturating_add(1);
    let bytes = usize::from(mark >> 3 & 3).saturating_add(1);
    let len = count.saturating_mul(bytes).saturating_add(1);
    let start = packet.len().checked_sub(len.saturating_add(1))?;
    let index = packet.get(start..)?;
    // It starts as it ends.
    let (first, sizes) = index.split_first()?;
    let sizes = sizes.get(..len.saturating_sub(1))?;
    (*first == mark).then_some((sizes, bytes))
}

/// Whether VP9 that a type's `codecs` parameter calls `codec` can be played
/// (Chromium's `ParseNewStyleVp9CodecID`): `vp09`, then its profile, its level
/// and how many bits its samples have; after which may come where its colors
/// are, and what those are.
pub(crate) fn can_play(codec: &str) -> CanPlay {
    let mut parts = codec.split('.');
    if parts.next() != Some("vp09") {
        return CanPlay::No;
    }
    let mut numbers = Vec::new();
    for part in parts {
        // `parse` takes a sign, too.
        let digits = Some(part).filter(|part| part.bytes().all(|byte| byte.is_ascii_digit()));
        let Some(number) = digits.and_then(|digits| digits.parse::<u8>().ok()) else {
            return CanPlay::No;
        };
        numbers.push(number);
    }
    let [profile, level, bits, more @ ..] = &*numbers else {
        return CanPlay::No;
    };
    let is_level = matches!(level, 10 | 11 | 20 | 21 | 30 | 31 | 40 | 41 | 50..=52 | 60..=62);
    // Whatever is said of where the colors are, the profile has them in one place.
    let are_known = more.iter().enumerate().all(|(at, number)| match at {
        0 => *number <= 3,
        1 => matches!(number, 1 | 2 | 4..=12 | 22),
        2 => matches!(number, 1 | 2 | 4..=18),
        3 => matches!(number, 0..=2 | 4..=9 | 11),
        4 => *number <= 1,
        _ => false,
    });
    if is_supported(*profile) && is_level && *bits == 8 && are_known {
        CanPlay::Probably
    } else {
        CanPlay::No
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header's first byte, of `profile`, that says `flags`: that it is one that
    /// was there before, that it is made from others, that it is shown.
    fn header(profile: u8, flags: [u8; 3]) -> u8 {
        let [again, follows, shown] = flags;
        let flags = again << 2 | follows << 1 | shown;
        let start = 0x80 | (profile & 1) << 5 | (profile & 2) << 3;
        // After them it says something else.
        start | if profile == 3 { flags } else { flags << 1 | 1 }
    }

    #[test]
    fn a_header_says_what_a_picture_is() {
        for profile in 0..4 {
            for (flags, is_key, is_shown) in [
                ([0, 0, 1], true, true),
                ([0, 0, 0], true, false),
                ([0, 1, 1], false, true),
                ([0, 1, 0], false, false),
                // What else it would say isn't there then.
                ([1, 0, 0], false, true),
                ([1, 1, 0], false, true),
            ] {
                let packet = [header(profile, flags), 0x49];
                let expected = FrameHeader {
                    profile,
                    is_key,
                    is_shown,
                };
                assert_eq!(FrameHeader::read(&packet), Some(expected));
                assert_eq!(expected.is_supported(), profile == 0);
                assert_eq!(super::is_shown(&packet), is_shown);
            }
        }
        for none in [&[][..], &[0x00], &[0x42], &[0xc2]] {
            assert_eq!(FrameHeader::read(none), None);
            // A decoder says what is wrong with it.
            assert!(is_shown(none));
        }
    }

    /// `frames` in one packet, each of whose lengths has so many `bytes`.
    fn together(frames: &[&[u8]], bytes: usize) -> Vec<u8> {
        let mark = 0b1100_0000 | (bytes as u8 - 1) << 3 | (frames.len() as u8 - 1);
        let sizes = frames.iter().flat_map(|frame| {
            let size = (frame.len() as u32).to_le_bytes();
            size.into_iter().take(bytes)
        });
        let index = [vec![mark], sizes.collect(), vec![mark]].concat();
        [frames.concat(), index].concat()
    }

    #[test]
    fn one_of_several_may_be_shown() {
        let shown = [&[header(0, [0, 1, 1])][..], &[7; 300]].concat();
        let hidden = [&[header(0, [0, 1, 0])][..], &[7; 600]].concat();
        for bytes in 2..=4 {
            for (frames, is) in [
                (&[&*hidden, &*shown][..], true),
                (&[&shown, &hidden], true),
                (&[&hidden, &hidden], false),
                (&[&hidden], false),
                (&[&shown], true),
                (&[&*hidden; 8], false),
            ] {
                let mut packet = together(frames, bytes);
                assert_eq!(is_shown(&packet), is, "{bytes}, {}", frames.len());
                // Only the first counts if it doesn't start as it ends.
                let start = packet.len() - (frames.len() * bytes + 2);
                packet[start] ^= 1;
                assert_eq!(is_shown(&packet), frames[0] == shown);
            }
        }
        // One of a byte.
        let short = [header(0, [0, 1, 0])];
        assert!(!is_shown(&together(&[&short, &short], 1)));
        // That says it is longer than all of it, or has more than there are.
        let mut long = together(&[&hidden, &hidden], 2);
        let at = long.len() - 2;
        long[at] = 0xff;
        assert!(is_shown(&long));
        assert!(!is_shown(&[header(0, [0, 1, 0]), 0xc7]));
        assert!(is_shown(&[0xc0]));
    }

    #[test]
    fn what_a_types_parameter_names() {
        use CanPlay::{No, Probably};
        for (codec, expected) in [
            ("vp09.00.10.08", Probably),
            ("vp09.00.62.08", Probably),
            ("vp09.0.52.8", Probably),
            ("vp09.00.10.08.01", Probably),
            ("vp09.00.10.08.01.01.01.01.00", Probably),
            ("vp09.00.10.08.03.22.18.11.01", Probably),
            ("vp09.00.10.08.00.09.16.09.01", Probably),
            // Of more bits, or other places of its colors.
            ("vp09.01.10.08", No),
            ("vp09.02.10.10", No),
            ("vp09.03.10.12", No),
            ("vp09.00.10.10", No),
            // No such profile, level, bits, colors or range.
            ("vp09.04.10.08", No),
            ("vp09.00.12.08", No),
            ("vp09.00.53.08", No),
            ("vp09.00.10.09", No),
            ("vp09.00.10.08.04", No),
            ("vp09.00.10.08.01.03", No),
            ("vp09.00.10.08.01.13", No),
            ("vp09.00.10.08.01.01.19", No),
            ("vp09.00.10.08.01.01.03", No),
            ("vp09.00.10.08.01.01.01.10", No),
            ("vp09.00.10.08.01.01.01.03", No),
            ("vp09.00.10.08.01.01.01.01.02", No),
            ("vp09.00.10.08.01.01.01.01.01.01", No),
            // Too little, or nothing where something is to be.
            ("vp09.00.10", No),
            ("vp09", No),
            ("vp09.", No),
            ("vp09.00.10.08.", No),
            ("vp09.00..08", No),
            ("vp09.00.10.+8", No),
            ("vp09.00.10. 08", No),
            ("vp09.00.10.264", No),
            ("vp9.00.10.08", No),
            ("VP09.00.10.08", No),
            ("", No),
        ] {
            assert_eq!(can_play(codec), expected, "{codec}");
        }
    }
}
