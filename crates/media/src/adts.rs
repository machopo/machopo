//! The frames of an AAC file that has nothing around them (ADTS, ISO/IEC
//! 13818-7; Chromium's `media::ADTSStreamParser`).

/// How a frame starts.
#[derive(Clone, Copy)]
pub(crate) struct AdtsHeader {
    /// Which kind of AAC, which of the rates there are, and how many channels, as
    /// a decoder is told (`AudioSpecificConfig`). All of a file have the same.
    pub(crate) config: [u8; 2],
    /// How long the header is, and all of the frame.
    pub(crate) header: usize,
    pub(crate) len: usize,
}

impl AdtsHeader {
    /// The longest one, but for a checksum.
    pub(crate) const LEN: usize = 7;

    /// The one `bytes` start with, if they do. Not one of several pieces of
    /// sound, which hardly a file has, and the decoder doesn't know either.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let [0xff, kind, form, channels, len, fullness, pieces, ..] = *bytes else {
            return None;
        };
        let rate = form >> 2 & 0xf;
        let count = u16::from(form & 1) << 2 | u16::from(channels >> 6);
        if kind & 0xf6 != 0xf0 || pieces & 3 != 0 {
            return None;
        }
        let header = if kind & 1 == 0 { 9 } else { Self::LEN };
        let len =
            usize::from(channels & 3) << 11 | usize::from(len) << 3 | usize::from(fullness >> 5);
        let object = u16::from(form >> 6).saturating_add(1);
        let config = object << 11 | u16::from(rate) << 7 | count << 3;
        (len > header).then_some(Self {
            config: config.to_be_bytes(),
            header,
            len,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_header_says() {
        for object in 1..=4_u8 {
            for rate in 0..13_u8 {
                for channels in 1..=7_u8 {
                    for (checked, len) in [(false, 8), (true, 10), (false, 0x1abc), (true, 0x1fff)]
                    {
                        let frame = [
                            0xff,
                            // Of MPEG-4, or of MPEG-2.
                            0xf0 | (rate & 1) << 3 | u8::from(!checked),
                            // What is private to who made it.
                            (object - 1) << 6 | rate << 2 | (rate & 1) << 1 | channels >> 2,
                            channels << 6 | 0x3c | (len >> 11) as u8,
                            (len >> 3) as u8,
                            (len << 5) as u8 | 0x1f,
                            0xfc,
                        ];
                        let header = AdtsHeader::parse(&frame).unwrap();
                        assert_eq!(header.config[0], object << 3 | rate >> 1);
                        assert_eq!(header.config[1], rate << 7 | channels << 3);
                        assert_eq!(header.header, if checked { 9 } else { 7 });
                        assert_eq!(header.len, len);
                    }
                }
            }
        }
    }
}
