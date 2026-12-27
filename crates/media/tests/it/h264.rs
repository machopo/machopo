//! H.264 that says of its pictures whatever a test has it say, written here a
//! bit at a time.

/// Gray pictures, each made from no other.
#[derive(Debug, Clone, Default)]
pub(crate) struct Gray {
    /// In pixels, by twos.
    pub(crate) size: (u32, u32),
    /// How wide a pixel is, and how high, if it is said.
    pub(crate) aspect: Option<(u16, u16)>,
    /// Whether they are of the full range, if it is said, and if more is, H.273's
    /// numbers for what the colors are, for how bright they are, and for how the
    /// planes are made of them.
    pub(crate) colors: Option<(bool, Option<[u8; 3]>)>,
}

/// Those of a unit, each a `0` or a `1`.
#[derive(Default)]
struct Bits(String);

impl Bits {
    fn of(mut self, value: u32, count: usize) -> Self {
        self.0 += &format!("{value:0count$b}");
        self
    }

    /// One written the shorter the smaller it is: `ue(v)`, or `se(v)` of 0.
    fn number(mut self, value: u32) -> Self {
        let bits = format!("{:b}", value + 1);
        self.0 += &"0".repeat(bits.len() - 1);
        self.0 += &bits;
        self
    }

    /// The unit of them, in which nothing looks like a start code.
    fn unit(mut self, header: u8) -> Vec<u8> {
        self.0.push('1');
        while !self.0.len().is_multiple_of(8) {
            self.0.push('0');
        }
        let mut unit = vec![header];
        for bits in self.0.as_bytes().chunks(8) {
            let byte = u8::from_str_radix(str::from_utf8(bits).unwrap(), 2).unwrap();
            if byte <= 3 && unit.ends_with(&[0, 0]) {
                unit.push(3);
            }
            unit.push(byte);
        }
        unit
    }
}

impl Gray {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            size: (width, height),
            ..Self::default()
        }
    }

    fn blocks(&self) -> (u32, u32) {
        (self.size.0.div_ceil(16), self.size.1.div_ceil(16))
    }

    /// What says how all of them are decoded, and how each is.
    fn sets(&self) -> [Vec<u8>; 2] {
        let (wide, high) = self.blocks();
        // The highest level that all decoders know, unless they are larger than it has them.
        let level = if wide * high <= 36_864 { 52 } else { 62 };
        let mut sequence = Bits::default()
            // The simplest profile.
            .of(66, 8)
            .of(0, 8)
            .of(level, 8)
            .number(0)
            // Pictures are numbered with 4 bits, and shown as they are decoded.
            .number(0)
            .number(2)
            // They are made from none.
            .number(0)
            .of(0, 1)
            .number(wide - 1)
            .number(high - 1)
            .of(0b11, 2)
            // What isn't shown on the left, on the right, above and below, by twos.
            .of(1, 1)
            .number(0)
            .number((wide * 16 - self.size.0) / 2)
            .number(0)
            .number((high * 16 - self.size.1) / 2)
            // How they are to be shown.
            .of(1, 1)
            .of(self.aspect.is_some().into(), 1);
        if let Some((width, height)) = self.aspect {
            sequence = sequence
                .of(255, 8)
                .of(width.into(), 16)
                .of(height.into(), 16);
        }
        sequence = sequence.of(0, 1).of(self.colors.is_some().into(), 1);
        if let Some((is_full_range, numbers)) = self.colors {
            sequence = sequence
                .of(5, 3)
                .of(is_full_range.into(), 1)
                .of(numbers.is_some().into(), 1);
            for number in numbers.into_iter().flatten() {
                sequence = sequence.of(number.into(), 8);
            }
        }
        sequence = sequence.of(0, 6);
        let picture = Bits::default()
            .number(0)
            .number(0)
            .of(0, 2)
            .number(0)
            .number(0)
            .number(0)
            .of(0, 3)
            .number(0)
            .number(0)
            .number(0)
            // A picture says itself whether its blocks' edges are made smooth.
            .of(0b100, 3);
        [sequence.unit(0x67), picture.unit(0x68)]
    }

    /// What MP4 has for the decoder.
    pub(crate) fn record(&self) -> Vec<u8> {
        let [sequence, picture] = self.sets();
        let mut record = vec![1];
        record.extend(&sequence[1..4]);
        // Lengths are of 4 bytes.
        record.push(0xff);
        for (count, set) in [(0xe1, sequence), (1, picture)] {
            record.push(count);
            record.extend((set.len() as u16).to_be_bytes());
            record.extend(set);
        }
        record
    }

    /// One of them, as MP4 has it. Two that follow each other have not the same
    /// `number`.
    pub(crate) fn packet(&self, number: u32) -> Vec<u8> {
        let mut slice = Bits::default()
            .number(0)
            .number(7)
            .number(0)
            .of(0, 4)
            .number(number)
            .of(0, 2)
            .number(0)
            // They aren't.
            .number(1);
        let (wide, high) = self.blocks();
        for _ in 0..wide * high {
            // It is as what is around it, and there is nothing around the first.
            slice = slice.number(3).number(0).number(0).number(0);
        }
        with_len(&slice.unit(0x65))
    }

    /// The same, for a track that was of others before.
    pub(crate) fn packet_after_others(&self, number: u32) -> Vec<u8> {
        let mut packet: Vec<_> = self.sets().iter().flat_map(|set| with_len(set)).collect();
        packet.extend(self.packet(number));
        packet
    }
}

fn with_len(unit: &[u8]) -> Vec<u8> {
    [&(unit.len() as u32).to_be_bytes(), unit].concat()
}
