//! Finding out that a sound has more to it than its file says.
//!
//! AAC whose upper half is made from the lower one (SBR) has what that takes where
//! the first decoders look for nothing: in fill elements, between or after those of
//! the sound itself. A file of nothing but AAC has no way to say so.

/// The number of a fill element (`id_syn_ele`), which takes three bits.
const FILL: u32 = 6;
/// What one has that the upper half is made from, without a checksum or with one
/// (`extension_type`).
const SBR: [u32; 2] = [13, 14];

/// The longest packet: 6,144 bits for each of 8 channels.
const MOST_BYTES: usize = 6_144;
/// How many places in a packet are asked about. Of what is anything else, one in 64
/// looks right.
const MOST_ASKED: usize = 1_000;

/// How far a sample may be from the same one decoded again: its last bit is rounded by
/// where on the stack the decoder happens to be.
const ROUNDED: f32 = 1e-6;

/// Whether `packet`, of AAC of the first kind as far as its file says, has what the
/// upper half of its sound is made from. `sound` decodes a packet as that kind, by a
/// decoder that doesn't know of any such thing.
///
/// Where an element starts only shows by decoding all that is before it. So whatever
/// looks like one with the upper half is taken out, and then has something else in it:
/// if the sound is the same without it, and whatever it has, it was one. Either alone
/// happens to what is only heard a little.
pub(crate) fn has_sbr(packet: &[u8], mut sound: impl FnMut(&[u8]) -> Option<Vec<f32>>) -> bool {
    if packet.len() > MOST_BYTES {
        return false;
    }
    let Some(whole) = sound(packet) else {
        return false;
    };
    let mut is_the_same = |packet: &[u8]| {
        sound(packet).is_some_and(|sound| {
            let mut both = whole.iter().zip(&sound);
            both.all(|(one, other)| (one - other).abs() < ROUNDED)
        })
    };
    (0..packet.len().saturating_mul(8))
        .filter_map(|start| Element::at(packet, start))
        .take(MOST_ASKED)
        .any(|element| {
            is_the_same(&element.taken_out(packet)) && is_the_same(&element.changed(packet))
        })
}

/// What looks like a fill element with the upper half: where its bits are.
struct Element {
    start: usize,
    /// Where what it has starts, after what that is.
    data: usize,
    end: usize,
}

impl Element {
    fn at(packet: &[u8], start: usize) -> Option<Self> {
        if bits(packet, start, 3)? != FILL {
            return None;
        }
        // How many bytes it has, and from 15 on, how many more than 14.
        let (count, kind) = match bits(packet, start.checked_add(3)?, 4)? {
            15 => {
                let more = bits(packet, start.checked_add(7)?, 8)?;
                (more.checked_add(14)?, start.checked_add(15)?)
            }
            count => (count, start.checked_add(7)?),
        };
        let end = kind.checked_add(usize::try_from(count).ok()?.checked_mul(8)?)?;
        let is_one = count > 0
            && SBR.contains(&bits(packet, kind, 4)?)
            && end <= packet.len().checked_mul(8)?;
        is_one.then_some(Self {
            start,
            data: kind.checked_add(4)?,
            end,
        })
    }

    /// `packet` without it, and with 0s to the end of a byte.
    fn taken_out(&self, packet: &[u8]) -> Vec<u8> {
        let whole = self.start / 8;
        let mut rest = packet.get(..whole).unwrap_or_default().to_vec();
        let (mut byte, mut left) = (0_u8, 8_u32);
        let before = whole.saturating_mul(8)..self.start;
        for at in before.chain(self.end..packet.len().saturating_mul(8)) {
            let is_set = bits(packet, at, 1) == Some(1);
            left = left.saturating_sub(1);
            byte |= u8::from(is_set).wrapping_shl(left);
            if left == 0 {
                rest.push(byte);
                (byte, left) = (0, 8);
            }
        }
        if left < 8 {
            rest.push(byte);
        }
        rest
    }

    /// `packet` with every bit that it has another one.
    fn changed(&self, packet: &[u8]) -> Vec<u8> {
        let mut changed = packet.to_vec();
        for at in self.data..self.end {
            if let Some(byte) = changed.get_mut(at / 8) {
                *byte ^= 0x80 >> (at % 8);
            }
        }
        changed
    }
}

/// `width` bits of `packet` from bit `at` on: at most 8. None if it has fewer.
fn bits(packet: &[u8], at: usize, width: usize) -> Option<u32> {
    if at.checked_add(width)? > packet.len().checked_mul(8)? {
        return None;
    }
    let byte = at / 8;
    let next = byte.checked_add(1).and_then(|next| packet.get(next));
    let two = u16::from_be_bytes([*packet.get(byte)?, next.copied().unwrap_or(0)]);
    let after = 16_usize.checked_sub(at % 8)?.checked_sub(width)?;
    let mask = 1_u32
        .checked_shl(u32::try_from(width).ok()?)?
        .checked_sub(1)?;
    Some(u32::from(two).checked_shr(u32::try_from(after).ok()?)? & mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bits of `text`, which may have spaces between them, and 0s to the end of a
    /// byte.
    fn packet(text: &str) -> Vec<u8> {
        let mut bits: Vec<_> = text.bytes().filter(|byte| *byte != b' ').collect();
        bits.resize(bits.len().next_multiple_of(8), b'0');
        let byte = |bits: &[u8]| bits.iter().fold(0, |byte, bit| byte << 1 | (bit - b'0'));
        bits.chunks(8).map(byte).collect()
    }

    /// Stands for a decoder that sounds as the bits are, and at bit `at` comes to an
    /// element, which it reads over if it is one that fills.
    fn sound(packet: &[u8], at: usize) -> Option<Vec<f32>> {
        let mut after = at;
        if bits(packet, at, 3) == Some(FILL) {
            let count = bits(packet, at + 3, 4)? as usize;
            after = match count {
                15 => at + 15 + 8 * (14 + bits(packet, at + 7, 8)? as usize),
                _ => at + 7 + 8 * count,
            };
        }
        let heard = (0..at).chain(after..8 * packet.len());
        let mut heard: Vec<_> = heard
            .map(|at| bits(packet, at, 1).unwrap() as f32)
            .collect();
        // However many 0s there are to the end of the byte.
        heard.resize(200, 0.0);
        Some(heard)
    }

    #[test]
    fn it_is_found_wherever_it_is() {
        let long = |kind, count: usize| {
            format!(
                "110 1111 {:08b} {kind} {}",
                count - 14,
                "0110".repeat(2 * count - 1)
            )
        };
        for before in 0..17 {
            let before = &"01101001010010010"[..before];
            for (element, is_one) in [
                ("110 0001 1101 1111".into(), true),
                ("110 0010 1110 000000000001".into(), true),
                ("110 0010 0000 000000000001".into(), false),
                ("110 0010 1100 000000000001".into(), false),
                ("110 0010 1111 000000000001".into(), false),
                ("110 0000".into(), false),
                // It would go on after the end.
                ("110 0111 1101 1111".into(), false),
                ("010 0001 1101 1111".into(), false),
                (long("1110", 15), true),
                (long("1101", 269), true),
                (long("1011", 269), false),
            ] {
                for after in ["111", "0110 01011 10 0101 0101 01 111"] {
                    let whole = packet(&format!("{before}{element}{after}"));
                    let found = has_sbr(&whole, |packet| sound(packet, before.len()));
                    assert_eq!(found, is_one, "{before} {element} {after}");
                }
            }
        }
    }

    #[test]
    fn what_does_not_decode_has_none() {
        let whole = packet("110 0001 1101 1111 111");
        assert!(has_sbr(&whole, |packet| sound(packet, 0)));
        assert!(!has_sbr(&whole, |_| None));
        assert!(!has_sbr(&whole, |packet| (packet == whole).then(Vec::new)));
        // Either alone isn't enough.
        let len = whole.len();
        for is_longer in [true, false] {
            assert!(!has_sbr(&whole, |packet| {
                (packet == whole || (packet.len() == len) == is_longer).then(Vec::new)
            }));
        }
        assert!(!has_sbr(&[], |_| Some(Vec::new())));
    }

    /// Whoever made the packet has no say in how long this takes.
    #[test]
    fn there_is_an_end_to_it() {
        let mut asked = 0;
        let looks_like_it = packet("110 0001 1 110 0001 1").repeat(MOST_BYTES / 2);
        assert!(!has_sbr(&looks_like_it, |packet| {
            asked += 1;
            Some(vec![packet.len() as f32])
        }));
        assert_eq!(asked, 1 + MOST_ASKED);
        let too_long = [0xdd; MOST_BYTES + 1];
        assert!(!has_sbr(&too_long, |_| unreachable!()));
    }
}
