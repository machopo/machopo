//! Which VP9 can be played, and what of it is shown (Chromium's
//! `ParseNewStyleVp9CodecID` and `media::Vp9Parser`).

use media_base::vp9::{FrameHeader, frames};

use crate::mime::CanPlay;

/// Whether that of `profile` is such as is decoded: 4:2:0 of 8 bits.
pub(crate) fn is_supported(profile: u8) -> bool {
    profile == 0
}

/// Whether anything of `packet` is shown. It may have several pictures, of which
/// one is, mostly; or one that others will be made from.
pub(crate) fn is_shown(packet: &[u8]) -> bool {
    // What can't be read is a decoder's to judge.
    let is_shown = |frame: &[u8]| FrameHeader::read(frame).is_none_or(|header| header.is_shown);
    frames(packet).any(|frame| frame.is_none_or(is_shown))
}

/// Whether VP9 that a type's `codecs` parameter calls `codec` can be played:
/// `vp09`, then its profile, its level and how many bits its samples have; after
/// which may come where its colors are, and what those are.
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

    /// One that is only there for others to be made from it, and one that is shown.
    const HIDDEN: &[u8] = &[0x84, 7, 7];
    const SHOWN: &[u8] = &[0x86, 7, 7, 7];

    #[test]
    fn one_of_several_may_be_shown() {
        // The frames, and the length of each, in a byte.
        let together = |frames: &[&[u8]]| {
            let mark = 0b1100_0000 | (frames.len() as u8 - 1);
            let sizes = frames.iter().map(|frame| frame.len() as u8).collect();
            [frames.concat(), vec![mark], sizes, vec![mark]].concat()
        };
        for (packet, is) in [
            (HIDDEN.to_vec(), false),
            (SHOWN.to_vec(), true),
            (together(&[HIDDEN, SHOWN]), true),
            (together(&[SHOWN, HIDDEN]), true),
            (together(&[HIDDEN, HIDDEN]), false),
            (together(&[HIDDEN]), false),
        ] {
            assert_eq!(is_shown(&packet), is, "{packet:x?}");
        }
        // What can't be read may be: a decoder says what is wrong with it. As one that
        // says it is longer than all of it.
        let mut long = together(&[HIDDEN, HIDDEN]);
        let at = long.len() - 2;
        long[at] = 0xff;
        for packet in [&[][..], &[0xc0], &[0x42], &long] {
            assert!(is_shown(packet), "{packet:x?}");
        }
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
