//! What is to be known of each packet of VP9 for a decoder that takes them apart by
//! itself, but has to be told what the pictures are. The frames come as they are
//! shown, and none goes back past a key: every packet is for the decoder.

use media_base::vp9::{FrameHeader, KeyFrame, frames, is_intra_only};
use protocol::video_decoder::is_for_gpu;

use crate::video_decoders::CantDecode;

/// A stream, up to the packet that is next.
#[derive(Default)]
pub(crate) struct Vp9Stream {
    /// What the last key says. None if there was none yet.
    key: Option<KeyFrame>,
}

impl Vp9Stream {
    /// What the picture of `packet`, the next one, is, and whether it takes another
    /// decoder than those before: its pictures are of another size from here on, or
    /// their samples of another range.
    ///
    /// They may be of another size without a key, too, made from others that are
    /// enlarged or reduced. Then the system's decoder says that it can't, whichever
    /// size it is told, so that isn't looked for.
    pub(crate) fn next(&mut self, packet: &[u8]) -> Result<(KeyFrame, bool), CantDecode> {
        let mut takes_another = false;
        let mut shown = 0_usize;
        for frame in frames(packet) {
            let frame = frame.ok_or("a frame that is cut short")?;
            let header = FrameHeader::read(frame).ok_or("a frame that can't be read")?;
            if header.profile != 0 {
                return Err("samples that aren't 4:2:0 of 8 bits".into());
            }
            shown = shown.saturating_add(header.is_shown.into());
            if header.is_key {
                let key = KeyFrame::read(frame).ok_or("a key that can't be read")?;
                if !is_for_gpu(key.size) {
                    return Err("its pictures are too small, or too large".into());
                }
                // What a decoder is made for.
                let made_for = |key: KeyFrame| (key.size, key.is_full_range);
                takes_another |= self.key.map(made_for) != Some(made_for(key));
                self.key = Some(key);
            } else if is_intra_only(frame) {
                // It says anew how the pictures are colors, as a key does. No encoder at
                // hand makes one to try the system's decoder with.
                return Err("a frame made from no other that is no key".into());
            }
        }
        // The system gives one for each packet, whatever is in it.
        if shown > 1 {
            return Err("several pictures in one packet".into());
        }
        Ok((self.key.ok_or("no key")?, takes_another))
    }
}

#[cfg(test)]
mod tests {
    use gfx::Size;

    use super::*;
    use crate::test_decoder::{Track, hidden, odd};

    /// Only what changes the pictures' size or range makes another decoder.
    #[test]
    fn a_decoder_is_made_when_it_has_to_be() {
        let mut stream = Vp9Stream::default();
        for (track, takes_another) in [
            (hidden(), true),
            // The same again, from a key.
            (hidden(), false),
            (odd(), true),
            (hidden(), true),
        ] {
            for (at, packet) in track.packets.iter().enumerate() {
                let (key, another) = stream.next(packet).unwrap();
                assert_eq!(another, at == 0 && takes_another, "{at}");
                assert_eq!(key.size, track.size);
            }
        }
    }

    /// The start of a key of pictures of `size`; and that of one that others are made
    /// from, shown or not.
    fn key(size: (u32, u32), is_full_range: bool) -> Vec<u8> {
        let [width, height] = [size.0 - 1, size.1 - 1];
        // The colors take four bits, after which nothing is at the start of a byte.
        let colors = 0b0100 | u64::from(is_full_range);
        let said = colors << 36 | u64::from(width) << 20 | u64::from(height) << 4;
        let start = [0x82, 0x49, 0x83, 0x42];
        [&start[..], &said.to_be_bytes()[3..]].concat()
    }
    const SHOWN: &[u8] = &[0x86, 0, 0];
    const HIDDEN: &[u8] = &[0x84, 0, 0];

    /// `frames` in one packet.
    fn together(frames: &[&[u8]]) -> Vec<u8> {
        let mark = 0b1100_0000 | (frames.len() as u8 - 1);
        let sizes = frames.iter().map(|frame| frame.len() as u8).collect();
        [frames.concat(), vec![mark], sizes, vec![mark]].concat()
    }

    fn error(stream: &mut Vp9Stream, packet: &[u8]) -> Option<String> {
        stream.next(packet).err().map(|error| error.to_string())
    }

    /// Each by itself.
    #[test]
    fn another_size_or_another_range_takes_another_decoder() {
        for (size, is_full_range, takes_another) in [
            ((640, 360), false, false),
            ((640, 360), true, true),
            ((641, 360), false, true),
            ((640, 361), false, true),
        ] {
            for is_hidden in [false, true] {
                let mut stream = Vp9Stream::default();
                assert!(stream.next(&key((640, 360), false)).unwrap().1);
                let mut packet = key(size, is_full_range);
                if is_hidden {
                    // Of two frames, the second shown.
                    packet[0] = 0x80;
                    packet = together(&[&packet, SHOWN]);
                }
                let (key, another) = stream.next(&packet).unwrap();
                assert_eq!(another, takes_another, "{size:?}, {is_full_range}");
                assert_eq!(key.size, Size::new(size.0, size.1));
                assert_eq!(key.is_full_range, is_full_range);
                // It is what those after it are, which go on by the same.
                assert_eq!(stream.next(SHOWN).unwrap(), (key, false));
                assert_eq!(stream.next(HIDDEN).unwrap(), (key, false));
            }
        }
    }

    #[test]
    fn what_no_gpu_is_to_decode_is_an_error() {
        let started = || {
            let mut stream = Vp9Stream::default();
            stream.next(&key((640, 360), false)).unwrap();
            stream
        };
        for (size, is) in [
            ((128, 360), true),
            ((127, 360), false),
            ((640, 359), false),
            ((4096, 2304), true),
            ((8193, 360), false),
        ] {
            let error = error(&mut started(), &key(size, false));
            let expected = "its pictures are too small, or too large".to_owned();
            assert_eq!(error, (!is).then_some(expected), "{size:?}");
        }
        let mut long = together(&[HIDDEN, SHOWN]);
        let at = long.len() - 2;
        long[at] = 0xff;
        for (packet, expected) in [
            (long, "a frame that is cut short"),
            (vec![], "a frame that can't be read"),
            (vec![0x42], "a frame that can't be read"),
            // The profiles 1 to 3.
            (vec![0xa6, 0, 0], "samples that aren't 4:2:0 of 8 bits"),
            (vec![0x96, 0, 0], "samples that aren't 4:2:0 of 8 bits"),
            (vec![0xb3, 0, 0], "samples that aren't 4:2:0 of 8 bits"),
            (vec![0x82, 0x49], "a key that can't be read"),
            (
                vec![0x84, 0x80, 0],
                "a frame made from no other that is no key",
            ),
            (together(&[SHOWN, SHOWN]), "several pictures in one packet"),
        ] {
            assert_eq!(error(&mut started(), &packet).as_deref(), Some(expected));
        }
        assert_eq!(error(&mut started(), &together(&[HIDDEN, SHOWN])), None);
        // Nothing to go by.
        let error = error(&mut Vp9Stream::default(), SHOWN);
        assert_eq!(error.as_deref(), Some("no key"));
    }

    #[test]
    fn the_pictures_are_as_the_key_says() {
        for (track, matrix, is_full_range) in [(hidden(), 2, false), (odd(), 6, true)] {
            let Track { size, packets, .. } = track;
            let (key, _) = Vp9Stream::default().next(packets[0]).unwrap();
            let expected = KeyFrame {
                size,
                matrix,
                is_full_range,
            };
            assert_eq!(key, expected);
        }
    }
}
