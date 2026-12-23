//! What the packets of a Vorbis track say of themselves (the Vorbis I
//! specification; FFmpeg's `vorbis_parser.c`).

use crate::fields::Fields;

/// The headers of a track, as WebM has them: one after the other, with the
/// lengths of the first two before them all.
struct Headers<'a> {
    first: &'a [u8],
    setup: &'a [u8],
}

impl<'a> Headers<'a> {
    fn read(data: &'a [u8]) -> Option<Self> {
        let mut fields = Fields(data);
        // One less than there are.
        if fields.u8()? != 2 {
            return None;
        }
        let first = laced(&mut fields)?;
        let comments = laced(&mut fields)?;
        let first = fields.take(first)?;
        fields.take(comments)?;
        Some(Self {
            first,
            setup: fields.0,
        })
    }
}

/// A length, whose bytes are added up: the last one is the first below 255.
pub(crate) fn laced(fields: &mut Fields) -> Option<usize> {
    let mut len = 0_usize;
    loop {
        let byte = fields.u8()?;
        len = len.saturating_add(usize::from(byte));
        if byte < 255 {
            return Some(len);
        }
    }
}

/// How the packets of a track are read as far as how long each is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Vorbis {
    /// Not 0.
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    /// How long its two kinds of blocks are.
    short: u32,
    long: u32,
    /// Whether a block of each mode is long, from the last mode on.
    modes: Vec<bool>,
    /// How long the last block was, if that is known.
    last: Option<u32>,
}

impl Vorbis {
    pub(crate) fn read(headers: &[u8]) -> Option<Self> {
        let headers = Headers::read(headers)?;
        let mut first = Fields(headers.first.strip_prefix(b"\x01vorbis")?);
        // Its version.
        first.take(4)?;
        let channels = first.u8()?;
        let sample_rate = first.u32()?.swap_bytes();
        // Its bit rates.
        first.take(12)?;
        let sizes = first.u8()?;
        let size = |power: u8| {
            let is_one = (6..=13).contains(&power);
            1_u32.checked_shl(power.into()).filter(|_| is_one)
        };
        Some(Self {
            sample_rate,
            channels,
            short: size(sizes & 0xf)?,
            long: size(sizes >> 4)?,
            modes: modes(headers.setup.strip_prefix(b"\x05vorbis")?)?,
            last: None,
        })
    }

    /// What is next is the first packet of the track, or some other one.
    pub(crate) fn reset(&mut self, is_first: bool) {
        // Its encoders take it that a short one was before the first.
        self.last = is_first.then_some(self.short);
    }

    /// How many frames `packet` is decoded to if what is before it was too, if
    /// that shows.
    pub(crate) fn frames(&mut self, packet: &[u8]) -> Option<u32> {
        let last = self.last.take();
        // A bit that it is sound; the mode, of as many bits as the highest one
        // needs; and if that is of long blocks, whether the last one was long.
        let bits = packet.first()?;
        let highest = u32::try_from(self.modes.len()).ok()?.checked_sub(1)?;
        let mode_bits = u32::BITS.saturating_sub(highest.leading_zeros());
        let rest = u32::from(*bits >> 1);
        let mode = rest & !u32::MAX.checked_shl(mode_bits)?;
        let was_long = rest.checked_shr(mode_bits)? & 1 != 0;
        let at = usize::try_from(highest.checked_sub(mode)?).ok()?;
        if bits & 1 != 0 {
            return None;
        }
        let is_long = *self.modes.get(at)?;
        let size = |long| if long { self.long } else { self.short };
        let len = size(is_long);
        let last = last.or(is_long.then(|| size(was_long)));
        self.last = Some(len);
        // Half of each is what they have in common.
        Some(last?.saturating_add(len) / 4)
    }
}

/// Whether the blocks of each mode are long, from the last one on. What is
/// before the modes in `setup` says nothing of how long it is but by all that is
/// in it; so they are read from its end.
fn modes(setup: &[u8]) -> Option<Vec<bool>> {
    let bits = setup
        .iter()
        .rev()
        .flat_map(|byte| [0x80, 0x40, 0x20, 0x10, 8, 4, 2, 1].map(|bit| byte & bit != 0));
    let mut bits = bits.fuse();
    // It ends with a bit that is set.
    bits.find(|bit| *bit)?;
    let mut modes = Vec::new();
    let mut known = 0;
    while modes.len() < 64 {
        // Which mapping it takes, and two things that can only be 0.
        let mapping = number(&mut bits, 8);
        let zeros = number(&mut bits, 32);
        let (Some(0..64), Some(0), Some(long)) = (mapping, zeros, bits.next()) else {
            break;
        };
        modes.push(long);
        // How many there are is before them, less one. It may look so by
        // chance where there are more.
        let count = number(&mut bits.clone(), 6);
        if count.and_then(|count| usize::try_from(count).ok()) == modes.len().checked_sub(1) {
            known = modes.len();
        }
    }
    modes.truncate(known);
    (known > 0).then_some(modes)
}

fn number(bits: &mut impl Iterator<Item = bool>, count: usize) -> Option<u32> {
    (0..count).try_fold(0, |number, _| Some(number << 1 | u32::from(bits.next()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits as Vorbis has them: the first in the lowest of a byte.
    #[derive(Default)]
    struct Bits(Vec<bool>);

    impl Bits {
        fn put(&mut self, value: u32, count: u32) {
            self.0.extend((0..count).map(|bit| value >> bit & 1 != 0));
        }

        fn mode(&mut self, is_long: bool, zeros: u32, mapping: u32) {
            self.put(is_long.into(), 1);
            self.put(zeros, 32);
            self.put(mapping, 8);
        }

        /// The setup that ends with them.
        fn setup(mut self) -> Vec<u8> {
            self.put(1, 1);
            let bytes = self.0.chunks(8).map(|bits| {
                let bits = bits.iter().rev();
                bits.fold(0, |byte, bit| byte << 1 | u8::from(*bit))
            });
            bytes.collect()
        }
    }

    /// Whether each of the modes is long, from the first on.
    fn setup(before: Bits, modes: &[bool]) -> Vec<u8> {
        let mut bits = before;
        bits.put(modes.len() as u32 - 1, 6);
        for (at, is_long) in modes.iter().enumerate() {
            bits.mode(*is_long, 0, at as u32 % 64);
        }
        bits.setup()
    }

    fn found(setup: &[u8]) -> Option<Vec<bool>> {
        let mut modes = modes(setup)?;
        modes.reverse();
        Some(modes)
    }

    #[test]
    fn modes_are_at_the_end_of_the_setup() {
        for count in [1, 2, 3, 5, 17, 40, 64] {
            for odd in 0..8 {
                let modes: Vec<_> = (0..count).map(|at| at * at % 7 < 3).collect();
                let mut before = Bits::default();
                before.put(0xffff_ffff, 24 + odd);
                assert_eq!(found(&setup(before, &modes)), Some(modes));
            }
        }
        assert_eq!(found(&[]), None);
        assert_eq!(found(&[0; 100]), None);
        assert_eq!(found(&[0xff; 100]), None);
    }

    /// What is before them may look as if there were one more: of a mapping that
    /// there can't be, or with something where nothing is.
    #[test]
    fn what_is_before_the_modes_is_none() {
        let modes = [true; 17];
        let mut before = Bits::default();
        before.put(17, 6);
        // The last six bits of its mapping are how many there are.
        before.put(1, 1);
        before.put(0, 32);
        before.put(0, 2);
        assert_eq!(found(&setup(before, &modes)).unwrap().len(), 17);

        let modes = [true; 3];
        let mut before = Bits::default();
        before.put(3, 6);
        before.put(1, 1);
        before.put(1 << 9, 32);
        before.put(0, 2);
        assert_eq!(found(&setup(before, &modes)).unwrap().len(), 3);
    }

    /// Two modes, of a short block and of a long one, and the headers of it.
    fn headers(sizes: u8, modes: &[bool]) -> Vec<u8> {
        let mut first = b"\x01vorbis\0\0\0\0\x02\x44\xac\0\0".to_vec();
        first.extend([9; 12]);
        first.extend([sizes, 1]);
        let mut before = Bits::default();
        before.put(0xff_ffff, 24);
        let setup = [b"\x05vorbis".to_vec(), setup(before, modes)].concat();
        let comments = [7; 256];
        [&[2, 30, 255, 1], &first[..], &comments, &setup].concat()
    }

    #[test]
    fn how_long_a_packet_is_shows_by_the_one_before() {
        let mut vorbis = Vorbis::read(&headers(0xb8, &[false, true])).unwrap();
        assert_eq!((vorbis.sample_rate, vorbis.channels), (44_100, 2));
        // As bits: whether it isn't sound, its mode, whether the one before was
        // long, and whether the one after is.
        let (short, after_short, after_long) = (0b0000, 0b1010, 0b0110);
        vorbis.reset(true);
        for (packet, frames) in [
            (short, 128),
            (short, 128),
            (after_short, 576),
            (after_long, 1_024),
            (short, 576),
            (short, 128),
        ] {
            assert_eq!(vorbis.frames(&[packet, 0xff]), Some(frames));
        }
        // Elsewhere only a long one says what was before it.
        for (packet, frames) in [
            (short, None),
            (after_short, Some(576)),
            (after_long, Some(1_024)),
        ] {
            vorbis.reset(false);
            assert_eq!(vorbis.frames(&[packet]), frames);
            assert!(vorbis.frames(&[short]).is_some());
        }
        // One that isn't sound is none, and leaves nothing for the next.
        for packet in [&[0b0001][..], &[]] {
            vorbis.reset(true);
            assert_eq!(vorbis.frames(packet), None);
            assert_eq!(vorbis.frames(&[short]), None);
        }
    }

    #[test]
    fn a_mode_has_as_many_bits_as_there_are_modes() {
        // Of five, which have three bits, the last is a short one.
        let modes = [true, true, false, true, false];
        let mut vorbis = Vorbis::read(&headers(0xb8, &modes)).unwrap();
        for (mode, is_long) in (0..).zip(modes) {
            for was_long in [0, 1] {
                vorbis.reset(true);
                let frames = if is_long { 576 } else { 128 };
                assert_eq!(vorbis.frames(&[was_long << 4 | mode << 1]), Some(frames));
                vorbis.reset(false);
                let frames = [576, 1_024][usize::from(was_long)];
                let frames = is_long.then_some(frames);
                assert_eq!(vorbis.frames(&[was_long << 4 | mode << 1]), frames);
            }
        }
        // There is no sixth.
        assert_eq!(vorbis.frames(&[5 << 1]), None);
        // And one alone has none.
        let mut vorbis = Vorbis::read(&headers(0xb8, &[true])).unwrap();
        vorbis.reset(false);
        assert_eq!(vorbis.frames(&[0b10]), Some(1_024));
    }

    #[test]
    fn headers_that_are_none() {
        let good = headers(0xb8, &[false, true]);
        assert!(Vorbis::read(&good).is_some());
        // How many there are, the first one's name, how long its blocks are, and
        // the last one's name.
        for (at, byte) in [
            (0, 1),
            (0, 3),
            (4, 3),
            (32, 0x58),
            (32, 0xe8),
            (4 + 30 + 256, 1),
        ] {
            let mut broken = good.clone();
            assert_ne!(broken[at], byte);
            broken[at] = byte;
            assert_eq!(Vorbis::read(&broken), None, "{at}");
        }
        for len in 0..good.len() - 1 {
            // It is found from the end on, which isn't there.
            let read = Vorbis::read(&good[..len]);
            assert!(read.is_none() || len > 4 + 30 + 256 + 7, "{len}");
        }
    }
}
