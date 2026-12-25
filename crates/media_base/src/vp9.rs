//! What VP9 says of its pictures before any is decoded (Chromium's
//! `media::Vp9Parser`): which of them others are made from, how large they are, and
//! how they are colors. By the names of the VP9 bitstream specification's sections.

use gfx::Size;

use crate::BitReader;

/// The frames of `packet`, in the order that they are decoded in: one, mostly; or
/// several, of which one is shown, and the others are only there for others to be
/// made from them (`superframe`, annex B). None in place of one that the packet
/// hasn't all of.
pub fn frames(packet: &[u8]) -> impl Iterator<Item = Option<&[u8]>> {
    let index = index(packet);
    let only = index.is_none().then_some(Some(packet));
    let (sizes, bytes) = index.unwrap_or((&[], 1));
    let mut rest = packet;
    let several = sizes.chunks(bytes).map(move |size| {
        let bytes = size.iter().rev();
        let size = bytes.fold(0_usize, |size, byte| size << 8 | usize::from(*byte));
        rest.split_off(..size)
    });
    only.into_iter().chain(several)
}

/// How long each of the frames of `packet` is, and how many bytes each of those
/// numbers has, the lowest first; none if it has but one.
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

/// What the header of a frame starts with (`uncompressed_header`, 6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// Of what kind its samples are, from 0 to 3: 0 is 4:2:0 of 8 bits.
    pub profile: u8,
    /// It is made from no other, and neither is any after it from one before it.
    pub is_key: bool,
    /// It isn't only there for others to be made from it.
    pub is_shown: bool,
}

impl FrameHeader {
    /// Of `frame`, or of the first one that a packet has; none if that is none of
    /// VP9's.
    pub fn read(frame: &[u8]) -> Option<Self> {
        Self::read_from(&mut BitReader::new(frame))
    }

    fn read_from(bits: &mut BitReader<'_>) -> Option<Self> {
        if bits.bits(2)? != 0b10 {
            return None;
        }
        let [low, high] = [bits.flag()?, bits.flag()?].map(u8::from);
        let profile = high << 1 | low;
        // There may be more some day.
        if profile == 3 {
            bits.flag()?;
        }
        // One that was made before is shown now, and nothing else is said.
        if bits.flag()? {
            return Some(Self {
                profile,
                is_key: false,
                is_shown: true,
            });
        }
        let is_key = !bits.flag()?;
        let is_shown = bits.flag()?;
        Some(Self {
            profile,
            is_key,
            is_shown,
        })
    }
}

/// Whether `frame` is made from no other though it is no key: those after it may be
/// made from others of before it, too (`intra_only`).
pub fn is_intra_only(frame: &[u8]) -> bool {
    let read = || {
        let mut bits = BitReader::new(frame);
        let header = FrameHeader::read_from(&mut bits)?;
        // Whether what goes wrong in one is kept from the next ones.
        bits.flag()?;
        // Of one that is shown, that isn't said.
        Some(!header.is_key && !header.is_shown && bits.flag()?)
    };
    read().unwrap_or(false)
}

/// What a key says of its picture, and of those that are made from it, till another
/// does or one says that it is of another size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyFrame {
    /// Of all that is seen: what is coded besides is never given.
    pub size: Size,
    /// How the planes are colors, by H.273's number: 2 if that isn't said.
    pub matrix: u8,
    /// Whether black is 0 and white 255, not 16 and 235.
    pub is_full_range: bool,
}

impl KeyFrame {
    /// What `frame` says, if it is a key of profile 0; none if it isn't, or says what
    /// can't be.
    pub fn read(frame: &[u8]) -> Option<Self> {
        let mut bits = BitReader::new(frame);
        let header = FrameHeader::read_from(&mut bits)?;
        if !header.is_key || header.profile != 0 {
            return None;
        }
        // Whether what goes wrong in one is kept from the next ones.
        bits.flag()?;
        if bits.bits(24)? != 0x49_83_42 {
            return None;
        }
        // `color_config`, 6.2.2, whose numbers are its own (7.2.2).
        let matrix = match bits.bits(3)? {
            1 => 5,
            2 => 1,
            3 => 6,
            4 => 7,
            5 => 9,
            // Red, green and blue as they are take a profile that has all of their
            // samples.
            7 => return None,
            _ => 2,
        };
        let is_full_range = bits.flag()?;
        // `frame_size`, 6.2.3. How large it is to be shown (`render_size`) comes after,
        // which FFmpeg, and so the CPU's decoder, takes no notice of.
        let mut side = || bits.bits(16)?.checked_add(1);
        let size = Size::new(side()?, side()?);
        Some(Self {
            size,
            matrix,
            is_full_range,
        })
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
                let expected = FrameHeader {
                    profile,
                    is_key,
                    is_shown,
                };
                let frame = [header(profile, flags), 0x49];
                assert_eq!(FrameHeader::read(&frame), Some(expected));
                assert_eq!(FrameHeader::read(&frame[..1]), Some(expected));
            }
        }
        for none in [&[][..], &[0x00], &[0x42], &[0xc2]] {
            assert_eq!(FrameHeader::read(none), None);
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

    fn all(packet: &[u8]) -> Vec<Option<&[u8]>> {
        frames(packet).collect()
    }

    #[test]
    fn a_packet_may_have_several_frames() {
        let (short, long) = (&[7; 300][..], &[8; 600][..]);
        for bytes in 2..=4 {
            for frames in [&[short, long][..], &[long, short], &[short], &[long; 8]] {
                let mut packet = together(frames, bytes);
                let expected: Vec<_> = frames.iter().copied().map(Some).collect();
                assert_eq!(all(&packet), expected, "{bytes}, {}", frames.len());
                // It is all one if it doesn't start as it ends.
                let start = packet.len() - (frames.len() * bytes + 2);
                packet[start] ^= 1;
                assert_eq!(all(&packet), [Some(&*packet)]);
                // And if that isn't the mark of an index.
                let end = packet.len() - 1;
                packet[end] ^= 0b1000_0000;
                packet[start] = packet[end];
                assert_eq!(all(&packet), [Some(&*packet)]);
            }
        }
        // The lengths of a byte.
        assert_eq!(
            all(&together(&[&[7; 3], &[8; 255]], 1)),
            [Some(&[7; 3][..]), Some(&[8; 255])]
        );
        // One that is said to be longer than all of it.
        let mut packet = together(&[short, long], 2);
        let at = packet.len() - 2;
        packet[at] = 0xff;
        assert_eq!(all(&packet), [Some(short), None]);
        // What says that there are more than there is room for.
        for packet in [&[][..], &[0x82, 0xc7], &[0xc0]] {
            assert_eq!(all(packet), [Some(packet)]);
        }
    }

    /// The start of a key: `bits`, and 0s to the end of the last byte.
    fn key(bits: &[(u32, u32)]) -> Vec<u8> {
        let bits = bits.iter().flat_map(|(number, count)| {
            let bit = move |at: u32| (number >> at & 1) as u8;
            (0..*count).rev().map(bit)
        });
        let bits: Vec<u8> = bits.collect();
        let byte = |byte: &[u8]| {
            let bits = byte.iter().enumerate();
            bits.map(|(at, bit)| bit << (7 - at)).sum()
        };
        bits.chunks(8).map(byte).collect()
    }

    /// What a key says up to its colors, and how large it is, a pixel less.
    const START: [(u32, u32); 5] = [(0b10, 2), (0, 2), (0b001, 3), (0, 1), (0x49_83_42, 24)];
    const SIZE: [(u32, u32); 2] = [(1919, 16), (0, 16)];

    #[test]
    fn a_key_says_how_its_pictures_look() {
        for (said, matrix) in [
            (0, Some(2)),
            (1, Some(5)),
            (2, Some(1)),
            (3, Some(6)),
            (4, Some(7)),
            (5, Some(9)),
            (6, Some(2)),
            (7, None),
        ] {
            for is_full_range in [false, true] {
                let colors = [(said, 3), (is_full_range.into(), 1)];
                let frame = key(&[&START[..], &colors, &SIZE].concat());
                let expected = matrix.map(|matrix| KeyFrame {
                    size: Size::new(1920, 1),
                    matrix,
                    is_full_range,
                });
                assert_eq!(KeyFrame::read(&frame), expected, "{said}");
                // Cut short anywhere.
                for length in 0..frame.len() {
                    assert_eq!(KeyFrame::read(&frame[..length]), None, "{length}");
                }
            }
        }
        // The largest that there may be.
        let largest = [&START[..], &[(0, 4)], &[(0xffff, 16); 2]].concat();
        let size = KeyFrame::read(&key(&largest)).unwrap().size;
        assert_eq!(size, Size::new(65536, 65536));
    }

    #[test]
    fn only_a_key_is_read() {
        let read = |at: usize, other: (u32, u32)| {
            let mut bits = [&START[..], &[(0, 4)], &SIZE].concat();
            bits[at] = other;
            KeyFrame::read(&key(&bits))
        };
        let expected = read(0, START[0]);
        assert!(expected.is_some());
        // Hidden, or with what goes wrong kept to itself, it is one too.
        assert_eq!(read(2, (0b000, 3)), expected);
        assert_eq!(read(3, (1, 1)), expected);
        // No frame of VP9's; of other samples; made from others; shown again.
        for (at, other) in [
            (0, (0b11, 2)),
            (1, (0b10, 2)),
            (1, (0b01, 2)),
            (2, (0b011, 3)),
            (2, (0b101, 3)),
            // Without what tells a key from anything else.
            (4, (0x49_83_43, 24)),
        ] {
            assert_eq!(read(at, other), None, "{at}, {other:?}");
        }
    }

    #[test]
    fn one_made_from_no_other_may_be_no_key() {
        // What it starts with; whether errors are kept to it, and that it is one.
        for (flags, next, is) in [
            ([0, 1, 0], 0b0100_0000, true),
            ([0, 1, 0], 0b1100_0000, true),
            ([0, 1, 0], 0b1000_0000, false),
            // What is there says something else.
            ([0, 1, 1], 0b0100_0000, false),
            ([0, 0, 0], 0b0100_0000, false),
            ([1, 1, 0], 0b0100_0000, false),
        ] {
            // The last bit of the first byte is the first of the two.
            let first = header(0, flags) & 0xfe | next >> 7;
            assert_eq!(
                is_intra_only(&[first, next << 1]),
                is,
                "{flags:?}, {next:b}"
            );
            assert!(!is_intra_only(&[first]));
        }
        assert!(!is_intra_only(&[]));
    }

    /// Whatever the bytes are, it says something or nothing.
    #[test]
    fn no_bytes_are_too_much_for_it() {
        let whole = key(&[&START[..], &[(0b0100, 4)], &SIZE].concat());
        let whole = together(&[&whole, &whole[..5], &[9; 40]], 2);
        let mut random = 1_u32;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random
        };
        for _ in 0..200_000 {
            let mut packet = whole.clone();
            for _ in 0..=next() % 4 {
                let at = next() as usize % packet.len();
                packet[at] = next() as u8;
            }
            packet.truncate(next() as usize % (packet.len() + 1));
            for frame in frames(&packet).flatten() {
                assert!(frame.len() <= packet.len());
                let key = KeyFrame::read(frame);
                let header = FrameHeader::read(frame);
                assert!(key.is_none() || header.is_some_and(|header| header.is_key));
            }
        }
    }
}
