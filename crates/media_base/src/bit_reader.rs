/// Numbers that aren't whole bytes, one after the other, the highest bit of each
/// first (Chromium's `media::BitReader`). None once there are no more.
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    /// How many bits were read.
    at: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    /// How many bits were read.
    pub fn position(&self) -> usize {
        self.at
    }

    pub fn flag(&mut self) -> Option<bool> {
        let byte = self.data.get(self.at / 8)?;
        let bit = byte << (self.at % 8) & 0x80;
        self.at = self.at.saturating_add(1);
        Some(bit != 0)
    }

    /// One of `count` bits, 32 at most.
    pub fn bits(&mut self, count: u32) -> Option<u32> {
        let mut number = 0_u32;
        for _ in 0..count {
            number = number.checked_mul(2)? | u32::from(self.flag()?);
        }
        Some(number)
    }

    /// One written as short as it is small (H.264's `ue(v)`): as many bits after
    /// the first 1 as there are 0s before it.
    pub fn unsigned(&mut self) -> Option<u32> {
        let mut zeros = 0_u32;
        while !self.flag()? {
            zeros = zeros.saturating_add(1);
        }
        let mut number = 1_u32;
        for _ in 0..zeros {
            number = number.checked_mul(2)? | u32::from(self.flag()?);
        }
        number.checked_sub(1)
    }

    /// As [`Self::unsigned`], for one that may be less than 0 (H.264's `se(v)`):
    /// they are counted as 0, 1, -1, 2, -2 and so on.
    pub fn signed(&mut self) -> Option<i32> {
        let count = self.unsigned()?;
        let number = i32::try_from(count.div_ceil(2)).ok()?;
        if count % 2 == 1 {
            Some(number)
        } else {
            number.checked_neg()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bits`, and 0s to the end of the last byte.
    fn bytes(bits: &str) -> Vec<u8> {
        let bits: Vec<u8> = bits.bytes().filter(|bit| *bit != b' ').collect();
        let byte = |byte: &[u8]| {
            let bit = |(at, bit): (usize, &u8)| u8::from(*bit == b'1') << (7 - at);
            byte.iter().enumerate().map(bit).sum()
        };
        bits.chunks(8).map(byte).collect()
    }

    #[test]
    fn numbers_are_read_one_after_the_other() {
        let data = bytes("1 0 101 00000001 11111111 011");
        let mut bits = BitReader::new(&data);
        assert_eq!((bits.flag(), bits.flag()), (Some(true), Some(false)));
        assert_eq!(bits.bits(3), Some(0b101));
        assert_eq!(bits.bits(0), Some(0));
        assert_eq!(bits.bits(16), Some(0x01ff));
        assert_eq!(bits.bits(3), Some(0b011));
        // There is none after the last, of any kind.
        assert_eq!(bits.bits(1), None);
        assert_eq!(
            (bits.flag(), bits.unsigned(), bits.signed()),
            (None, None, None)
        );
        let mut bits = BitReader::new(&[0xff, 0xff, 0xff, 0xfe, 0x80]);
        assert_eq!(bits.bits(32), Some(0xffff_fffe));
        assert_eq!(bits.flag(), Some(true));
        // More than there is room for, unless they are 0s.
        assert_eq!(BitReader::new(&[0xff; 5]).bits(33), None);
    }

    #[test]
    fn small_numbers_are_short() {
        let data = bytes("1 010 011 00100 00101 00110 00111 0001000 1");
        let mut bits = BitReader::new(&data);
        let numbers: Vec<_> = (0..9).map(|_| bits.unsigned().unwrap()).collect();
        assert_eq!(numbers, [0, 1, 2, 3, 4, 5, 6, 7, 0]);
        let mut bits = BitReader::new(&data);
        let numbers: Vec<_> = (0..9).map(|_| bits.signed().unwrap()).collect();
        assert_eq!(numbers, [0, 1, -1, 2, -2, 3, -3, 4, 0]);
        // The largest that there is, and one more.
        let largest = bytes(&format!("{}1{}", "0".repeat(31), "1".repeat(31)));
        assert_eq!(BitReader::new(&largest).unsigned(), Some(u32::MAX - 1));
        assert_eq!(BitReader::new(&largest).signed(), Some(-i32::MAX));
        let larger = bytes(&format!("{}1{}", "0".repeat(32), "0".repeat(32)));
        assert_eq!(BitReader::new(&larger).unsigned(), None);
        // One that ends before it says how long it is, or before it is that long.
        assert_eq!(BitReader::new(&[0; 9]).unsigned(), None);
        assert_eq!(BitReader::new(&[0b0000_1010]).unsigned(), None);
    }
}
