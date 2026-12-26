//! What there is to say of AAC to a decoder (ISO/IEC 14496-3).

/// The sample rates that have a number.
const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// The number that says that the rate itself follows.
const RATE_FOLLOWS: u32 = 15;

/// The lowest and the highest rate of the AAC itself.
const CORE_RATES: std::ops::RangeInclusive<u32> = 8_000..=96_000;

/// Which later part of the format a sound needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AacKind {
    LowComplexity,
    /// The upper half of its sound is made from the lower one (SBR), so it is
    /// decoded at twice the rate that its AAC has.
    HighEfficiency,
    /// Its two channels are made from one, too (PS).
    HighEfficiencyV2,
}

/// What a decoder has to know of a sound: what an `AudioSpecificConfig` says,
/// as whoever has read it understood it. A decoder is only ever told this, not
/// the bytes that a file had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AacFormat {
    pub kind: AacKind,
    /// The rate of the AAC itself: half of what is heard, of the later kinds.
    pub core_rate: u32,
    /// How its channels are arranged, by the number that the format has for it: 1 to
    /// 7. With [`AacKind::HighEfficiencyV2`] it is 1, though there are two.
    pub arrangement: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The system has no decoder of it.
    NotSupported,
    /// A packet is broken. Those after it may be decoded.
    InvalidData,
}

impl AacFormat {
    /// Of what is decoded, frames a second.
    pub fn sample_rate(&self) -> u32 {
        match self.kind {
            AacKind::LowComplexity => self.core_rate,
            AacKind::HighEfficiency | AacKind::HighEfficiencyV2 => self.core_rate.saturating_mul(2),
        }
    }

    /// How many channels are decoded; none if there is no such arrangement.
    pub fn channels(&self) -> Option<usize> {
        match (self.kind, self.arrangement) {
            (AacKind::HighEfficiencyV2, 1) => Some(2),
            (AacKind::HighEfficiencyV2, _) => None,
            (_, 7) => Some(8),
            (_, count @ 1..=6) => Some(usize::from(count)),
            _ => None,
        }
    }

    /// How many frames each packet is decoded to.
    pub fn frames(&self) -> usize {
        match self.kind {
            AacKind::LowComplexity => 1_024,
            AacKind::HighEfficiency | AacKind::HighEfficiencyV2 => 2_048,
        }
    }

    pub(crate) fn has_known_rate(&self) -> bool {
        CORE_RATES.contains(&self.core_rate)
    }

    /// Its `AudioSpecificConfig`, and 0s after it.
    pub(crate) fn specific_config(&self) -> [u8; 16] {
        let (mut bits, mut left) = (0_u128, u128::BITS);
        let mut say = |value: u32, width: u32| {
            left = left.saturating_sub(width);
            bits |= u128::from(value).wrapping_shl(left);
        };
        let say_rate = |rate: u32, say: &mut dyn FnMut(u32, u32)| match (0..)
            .zip(RATES)
            .find(|(_, known)| *known == rate)
        {
            Some((number, _)) => say(number, 4),
            None => {
                say(RATE_FOLLOWS, 4);
                say(rate, 24);
            }
        };
        let later = match self.kind {
            AacKind::LowComplexity => None,
            AacKind::HighEfficiency => Some(5),
            AacKind::HighEfficiencyV2 => Some(29),
        };
        const LOW_COMPLEXITY: u32 = 2;
        say(later.unwrap_or(LOW_COMPLEXITY), 5);
        say_rate(self.core_rate, &mut say);
        say(u32::from(self.arrangement), 4);
        if later.is_some() {
            say_rate(self.sample_rate(), &mut say);
            say(LOW_COMPLEXITY, 5);
        }
        // Its frames are of 1,024, it goes by no other codec's, and nothing follows:
        // the 0s that are there.
        bits.to_be_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn format(kind: AacKind, core_rate: u32, arrangement: u8) -> AacFormat {
        AacFormat {
            kind,
            core_rate,
            arrangement,
        }
    }

    #[test]
    fn what_a_decoder_is_told() {
        use AacKind::*;
        for (format, bits) in [
            (format(LowComplexity, 44_100, 2), "00010 0100 0010 000"),
            (
                format(LowComplexity, 12_345, 1),
                "00010 1111 000000000011000000111001 0001 000",
            ),
            (
                format(HighEfficiency, 24_000, 6),
                "00101 0110 0110 0011 00010 000",
            ),
            (
                format(HighEfficiencyV2, 22_050, 1),
                "11101 0111 0001 0100 00010 000",
            ),
            (
                format(HighEfficiency, 48_000, 2),
                "00101 0011 0010 0000 00010 000",
            ),
            (
                format(HighEfficiency, 12_345, 2),
                "00101 1111 000000000011000000111001 0010 1111 000000000110000001110010 00010 000",
            ),
        ] {
            let bits: String = bits.split(' ').collect();
            let said: String = format
                .specific_config()
                .iter()
                .map(|byte| format!("{byte:08b}"))
                .collect();
            assert_eq!(said, format!("{bits:0<128}"), "{format:?}");
        }
    }
}
