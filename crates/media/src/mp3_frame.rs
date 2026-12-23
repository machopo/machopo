//! The frames of an MP3 file, and what the first of them may have in place of
//! sound.

/// How long a frame's header is.
pub(crate) const HEADER: usize = 4;

/// What encoders add before the sound, by how their decoder works: it isn't in
/// what they say of it.
const DECODER_DELAY: u32 = 529;

/// How an MPEG audio frame of layer III starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    /// Of MPEG 1, not of 2 or 2.5.
    mpeg1: bool,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    /// Two bytes after the header are its checksum.
    checked: bool,
    /// How long the frame is, with its header.
    pub(crate) len: usize,
}

impl FrameHeader {
    /// The one `bytes` start with, if they do. Not one that leaves its bit rate
    /// open: hardly a file has them, and the decoder doesn't know them either.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let [0xff, kind, rates, mode, ..] = *bytes else {
            return None;
        };
        let (mpeg1, slower) = match kind & 0xfe {
            0xfa => (true, 1),
            0xf2 => (false, 2),
            0xe2 => (false, 4),
            _ => return None,
        };
        let kilobits: [u32; 14] = if mpeg1 {
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ]
        } else {
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
        };
        let kilobits = kilobits.get(usize::from(rates >> 4).checked_sub(1)?)?;
        let sample_rate = [44_100_u32, 48_000, 32_000]
            .get(usize::from(rates >> 2 & 3))?
            .checked_div(slower)?;
        let padding = u32::from(rates >> 1 & 1);
        let scale = if mpeg1 { 144_000 } else { 72_000 };
        let len = kilobits
            .saturating_mul(scale)
            .checked_div(sample_rate)?
            .saturating_add(padding);
        Some(Self {
            mpeg1,
            sample_rate,
            channels: if mode >> 6 == 3 { 1 } else { 2 },
            checked: kind & 1 == 0,
            len: usize::try_from(len).ok()?,
        })
    }

    /// Whether a file of frames like this one may have `other`.
    pub(crate) fn is_like(&self, other: &Self) -> bool {
        (self.mpeg1, self.sample_rate, self.channels)
            == (other.mpeg1, other.sample_rate, other.channels)
    }

    /// How many frames of sound it is decoded to.
    pub(crate) fn frames(&self) -> u64 {
        if self.mpeg1 { 1_152 } else { 576 }
    }

    /// Where its sound starts: after what says how that is coded.
    fn sound(&self) -> usize {
        match (self.mpeg1, self.channels) {
            (true, 2) => const { HEADER + 32 },
            (false, 1) => const { HEADER + 9 },
            _ => const { HEADER + 17 },
        }
    }
}

/// Where in a file a moment of its sound is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    /// How many frames of sound are before it, of those that are decoded.
    pub(crate) frame: u64,
    /// How many bytes.
    pub(crate) byte: u64,
}

/// What the first frame says of the file (Xing's tag, which LAME writes and
/// adds to, or that of Fraunhofer's encoder, VBRI).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Info {
    /// How many MPEG frames come after this one. One that is written as it is
    /// sent says none, as it can't know.
    pub(crate) mpeg_frames: Option<u32>,
    /// How many bytes there are, from this frame's start on.
    pub(crate) bytes: Option<u32>,
    /// How many frames of sound the encoder added, before and after.
    pub(crate) delay: u32,
    pub(crate) padding: u32,
    /// Some of its places from the start on, each at a later moment, but for
    /// what bytes are before this frame.
    pub(crate) places: Vec<Place>,
}

impl Info {
    /// What `frame`, all of it, says, if it isn't sound. It has no sound in
    /// front of what it says, which is what tells one from sound that happens
    /// to look like it.
    pub(crate) fn parse(frame: &[u8], header: &FrameHeader) -> Option<Self> {
        let coding = if header.checked {
            const { HEADER + 2 }
        } else {
            HEADER
        };
        let after = |empty: usize| {
            let empty = frame.get(coding..empty)?;
            let rest = frame.get(coding.saturating_add(empty.len())..)?;
            empty.iter().all(|byte| *byte == 0).then_some(rest)
        };
        after(header.sound())
            .and_then(|tag| Self::xing(tag, header.frames()))
            .or_else(|| after(HEADER + 32).and_then(|tag| Self::vbri(tag, header.frames())))
    }

    fn xing(mut tag: &[u8], frames: u64) -> Option<Self> {
        let tag = &mut tag;
        if !matches!(&take(tag)?, b"Xing" | b"Info") {
            return None;
        }
        let has = u32::from_be_bytes(take(tag)?);
        let mpeg_frames = field(tag, has & 1 != 0)?.map(u32::from_be_bytes);
        let bytes = field(tag, has & 2 != 0)?.map(u32::from_be_bytes);
        let places = field::<100>(tag, has & 4 != 0)?;
        let _quality = field::<4>(tag, has & 8 != 0)?;
        let mut info = Self {
            mpeg_frames,
            bytes,
            ..Self::default()
        };
        if let (Some(mpeg_frames), Some(bytes), Some(places)) = (mpeg_frames, bytes, places)
            && places.is_sorted()
            && places.last() != Some(&0)
        {
            // At each hundredth of its time, which of 256 parts of its bytes
            // it is in: most likely in the middle of that.
            let hundredth = u64::from(mpeg_frames).saturating_mul(frames) / 100;
            let middle = |part: u8| u64::from(part) << 1 | 1;
            info.places = (0..)
                .zip(places)
                .map(|(at, place)| Place {
                    frame: hundredth.saturating_mul(at),
                    byte: middle(place).saturating_mul(u64::from(bytes)) >> 9,
                })
                .collect();
        }
        // Who made it, and 12 bytes later what was added, 12 bits for each.
        if let Some(
            [b'L', b'A', b'M', b'E', rest @ ..] | [b'L', b'a', b'v', b'f' | b'c', rest @ ..],
        ) = field::<24>(tag, tag.len() >= 24)?
        {
            let [.., a, b, c] = rest;
            let [a, b, c] = [a, b, c].map(u32::from);
            info.delay = DECODER_DELAY.saturating_add(a << 4 | b >> 4);
            info.padding = ((b & 0xf) << 8 | c).saturating_sub(DECODER_DELAY);
        }
        Some(info)
    }

    fn vbri(mut tag: &[u8], frames: u64) -> Option<Self> {
        let tag = &mut tag;
        let version = [0, 1];
        if &take(tag)? != b"VBRI" || take(tag)? != version {
            return None;
        }
        let [_delay, _quality] = [take::<2>(tag)?, take::<2>(tag)?];
        let bytes = u32::from_be_bytes(take(tag)?);
        let mpeg_frames = u32::from_be_bytes(take(tag)?);
        let mut short = || take(tag).map(u16::from_be_bytes);
        let [count, scale, size, step] = [short()?, short()?, short()?, short()?];
        let step = u64::from(step).saturating_mul(frames);
        let mut place = Place { frame: 0, byte: 0 };
        let mut places = vec![place];
        for _ in 0..count {
            // How many bytes the next step has.
            let Some(bytes) = tag.split_off(..usize::from(size.clamp(1, 4))) else {
                break;
            };
            let bytes = bytes
                .iter()
                .fold(0_u64, |bytes, byte| bytes << 8 | u64::from(*byte));
            let bytes = bytes.saturating_mul(u64::from(scale));
            place.frame = place.frame.saturating_add(step);
            place.byte = place.byte.saturating_add(bytes);
            places.push(place);
        }
        Some(Self {
            mpeg_frames: Some(mpeg_frames),
            bytes: Some(bytes),
            places,
            ..Self::default()
        })
    }
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (first, rest) = bytes.split_first_chunk()?;
    *bytes = rest;
    Some(*first)
}

/// What is next, if it is `there`; none at all if that is cut short.
fn field<const N: usize>(bytes: &mut &[u8], there: bool) -> Option<Option<[u8; N]>> {
    if there {
        take(bytes).map(Some)
    } else {
        Some(None)
    }
}
