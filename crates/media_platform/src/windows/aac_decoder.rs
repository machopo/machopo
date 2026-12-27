//! The decoder of AAC.

use std::ptr::null_mut;

use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
    MFAudioFormat_AAC, MFAudioFormat_Float, MFMediaType_Audio,
};
use windows::core::GUID;

use super::library::library;
use super::transform::{Output, Room, Transform};
use crate::{AacFormat, AacKind, Error};

/// The most channels and frames that there are of a packet.
const MOST_CHANNELS: u32 = 8;
const MOST_FRAMES: u32 = 2_048;
/// Room for them, in bytes: a decoder is given at least that, whatever it asks for, and
/// not more than a few times as much.
const ROOM: u32 = MOST_CHANNELS * MOST_FRAMES * 4;
const MOST_ROOM: u32 = 16 * ROOM;

/// A packet has 768 bytes for each channel at most. What is much longer is none, and the
/// system's decoder, which may not get to the end of it, must not see it.
const MOST_BYTES: usize = 8_192;

/// How many sounds may come at once before it is given up on: there is to be one.
const MOST_SOUNDS: usize = 4;

/// The most that a sample may be. What is made of a broken packet may be as large as
/// numbers get; a sound that isn't stays well below this, even if it was too loud.
const LOUDEST: f32 = 8.0;

/// What a decoder makes of a sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    /// At twice the rate that its AAC has.
    has_sbr: bool,
    channels: usize,
}

/// The samples of a sound whose AAC is at `core_rate`.
struct Samples {
    core_rate: u32,
}

impl Output for Samples {
    type Shape = Shape;
    type Room = Room;

    const SUBTYPE: GUID = MFAudioFormat_Float;

    fn shape(&self, kind: &IMFMediaType) -> Option<Shape> {
        // SAFETY: they only read, and what they read is copied.
        let (sample_rate, channels) = unsafe {
            (
                kind.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).ok()?,
                kind.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).ok()?,
            )
        };
        Some(Shape {
            has_sbr: match sample_rate.checked_sub(self.core_rate)? {
                0 => false,
                more if more == self.core_rate => true,
                _ => return None,
            },
            channels: usize::try_from(channels).ok()?,
        })
    }

    fn room(&self, asks_for: Option<u32>) -> Option<Room> {
        let len = asks_for?.max(ROOM);
        (len <= MOST_ROOM).then(|| Room::new(len))?
    }
}

/// Decodes a sound of AAC. It may be moved between threads.
///
/// What it gives for a packet is the sound of the one before it: the system's decoder
/// keeps the last one until it sees what follows.
pub struct AacDecoder {
    transform: Transform<Samples>,
    format: AacFormat,
    channels: usize,
    /// There is a packet whose sound hasn't come yet.
    is_late: bool,
    /// The last sound that came.
    sound: Vec<f32>,
}

/// Has in `sound` what was written to `room`, no more than there is room for.
fn read(room: &Room, sound: &mut Vec<f32>) -> Option<()> {
    let (mut start, mut len) = (null_mut(), 0);
    // SAFETY: the two are ours to write to. It is unlocked below.
    unsafe { room.buffer.Lock(&mut start, None, Some(&mut len)) }.ok()?;
    let len = usize::try_from(len.min(room.len)).unwrap_or(0);
    // SAFETY: until it is unlocked, `room.len` bytes from there on are the buffer's (W4), all
    // written to as it was made, and only we have it: no call is going on.
    let bytes = unsafe { std::slice::from_raw_parts(start.cast_const(), len) };
    let samples = bytes.as_chunks().0.iter().copied();
    sound.clear();
    sound.extend(samples.map(f32::from_le_bytes));
    // SAFETY: it is locked, and nothing of it is used from here on.
    unsafe { room.buffer.Unlock() }.ok()
}

/// The rate, of those that the system knows, by whose tables a sound of `rate` is coded
/// (ISO/IEC 14496-3, table 4.82). Nothing else about it is by its rate.
fn coded_as(rate: u32) -> u32 {
    const FROM: [(u32, u32); 11] = [
        (92_017, 96_000),
        (75_132, 88_200),
        (55_426, 64_000),
        (46_009, 48_000),
        (37_566, 44_100),
        (27_713, 32_000),
        (23_004, 24_000),
        (18_783, 22_050),
        (13_856, 16_000),
        (11_502, 12_000),
        (9_391, 11_025),
    ];
    let found = FROM.into_iter().find(|(from, _)| rate >= *from);
    found.map_or(8_000, |(_, rate)| rate)
}

/// What a decoder is told of a sound: what was understood of its file, not the bytes
/// that the file has.
fn input_type(format: &AacFormat, channels: u32) -> Option<IMFMediaType> {
    // What a `HEAACWAVEINFO` has after its `WAVEFORMATEX`: raw packets, of a profile that
    // isn't said. The `AudioSpecificConfig` follows.
    let mut said = vec![0, 0, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    said.extend(format.specific_config());
    let kind = library()?.media_type()?;
    // SAFETY: it only copies what it is given, during the calls.
    let set = || unsafe {
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, format.core_rate)?;
        kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        kind.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        kind.SetBlob(&MF_MT_USER_DATA, &said)
    };
    set().ok()?;
    Some(kind)
}

/// One for sound of `format`, that has decoded nothing.
fn open(format: &AacFormat) -> Option<Transform<Samples>> {
    let channels = u32::from(match format.arrangement {
        count @ 1..=6 => count,
        // It has no decoder of the others, and must not be asked for one.
        _ => return None,
    });
    let core_rate = coded_as(format.core_rate);
    let format = AacFormat {
        core_rate,
        ..*format
    };
    let input = input_type(&format, channels)?;
    Transform::open(library()?.aac_decoder()?, &input, Samples { core_rate })
}

impl Transform<Samples> {
    /// Whether it took `packet`.
    fn send_packet(&mut self, packet: &[u8]) -> bool {
        // To a decoder nothing is an error that it doesn't get over.
        !packet.is_empty() && packet.len() <= MOST_BYTES && self.send(packet, None)
    }

    /// Has the sound that comes in `sound`, and says what it is. None if there wasn't that
    /// of one packet, or something went wrong.
    fn receive_sound(&mut self, sound: &mut Vec<f32>) -> Option<Shape> {
        let mut came = 0_u32;
        for _ in 0..MOST_SOUNDS {
            if self.receive()? {
                read(&self.room, sound)?;
                came = came.saturating_add(1);
            } else {
                return (came == 1).then_some(self.shape);
            }
        }
        None
    }

    /// Nothing follows what it was sent: as [`receive_sound`](Self::receive_sound), of what
    /// it has left. The next packet is from elsewhere.
    fn finish_sound(&mut self, sound: &mut Vec<f32>) -> Option<Shape> {
        let came = self.finish().and_then(|()| self.receive_sound(sound));
        self.reset();
        came
    }
}

impl AacDecoder {
    /// One for sound of `format`, that has decoded nothing.
    pub fn new(format: AacFormat) -> Result<Self, Error> {
        let channels = format.channels().ok_or(Error::NotSupported)?;
        if !format.has_known_rate() {
            return Err(Error::NotSupported);
        }
        Ok(Self {
            transform: open(&format).ok_or(Error::NotSupported)?,
            format,
            channels,
            is_late: false,
            sound: Vec::new(),
        })
    }

    /// One for the sound that `packet` is of, whose file says `format` of it: a file may
    /// say no more than what a decoder of the first kind makes of it, at half the rate or
    /// in one channel. An error if the packet is broken. It has decoded nothing.
    pub fn of_packet(format: AacFormat, packet: &[u8]) -> Result<Self, Error> {
        // It finds out by itself, and says so with the sound.
        let mut decoder = Self::new(format)?;
        let transform = &mut decoder.transform;
        transform.send_packet(packet);
        let came = transform.finish_sound(&mut decoder.sound);
        let Shape { has_sbr, channels } = came.ok_or(Error::InvalidData)?;
        let kind = match (has_sbr, format.arrangement, channels) {
            (false, ..) => AacKind::LowComplexity,
            (true, 1, 2) => AacKind::HighEfficiencyV2,
            (true, ..) => AacKind::HighEfficiency,
        };
        Self::new(AacFormat { kind, ..format })
    }

    pub fn format(&self) -> &AacFormat {
        &self.format
    }

    /// Takes the next packet, and gives the sound of the one before it: a sample of each
    /// channel for each of [`AacFormat::frames`], the channels in the order that WAVE has
    /// them. None of them is no number, or louder than any sound.
    ///
    /// None if there is none before it: it is the first, or the first after
    /// [`finish`](Self::finish) or [`reset`](Self::reset). An error is of the one before
    /// it, too: [`Error::InvalidData`] if nothing came of it, and
    /// [`Error::NotSupported`] if it isn't of the format.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Option<&[f32]>, Error> {
        self.transform.send_packet(packet);
        let mut came = self.transform.receive_sound(&mut self.sound);
        if !std::mem::replace(&mut self.is_late, true) {
            return Ok(None);
        }
        if came.is_none() {
            // One of the two is broken, and what the decoder has left is the other one's. If
            // this one has a sound by itself, it isn't the broken one. And the decoder may
            // have nothing from here on, whatever follows, so it starts anew with this one.
            let left = self.transform.finish_sound(&mut self.sound);
            self.transform.send_packet(packet);
            let own = self.transform.finish_sound(&mut Vec::new());
            came = left.filter(|_| own.is_none());
            self.transform.send_packet(packet);
            self.transform.receive_sound(&mut Vec::new());
        }
        self.give(came)
    }

    /// Nothing follows the last packet: its sound, as [`decode`](Self::decode) has it. The
    /// next one is from elsewhere.
    pub fn finish(&mut self) -> Result<Option<&[f32]>, Error> {
        if !std::mem::take(&mut self.is_late) {
            return Ok(None);
        }
        let came = self.transform.finish_sound(&mut self.sound);
        self.give(came)
    }

    /// What it was sent is forgotten: the next packet is from elsewhere.
    pub fn reset(&mut self) {
        self.transform.reset();
        self.is_late = false;
    }

    /// The sound of a packet, if it `came`.
    fn give(&mut self, came: Option<Shape>) -> Result<Option<&[f32]>, Error> {
        let shape = came.ok_or(Error::InvalidData)?;
        let said = Shape {
            has_sbr: self.format.kind != AacKind::LowComplexity,
            channels: self.channels,
        };
        if shape != said {
            return Err(Error::NotSupported);
        }
        if self.sound.len() != self.format.frames().saturating_mul(self.channels) {
            return Err(Error::InvalidData);
        }
        tidy(&mut self.sound);
        Ok(Some(&self.sound))
    }
}

/// Has nothing in it that isn't a sound.
fn tidy(samples: &mut [f32]) {
    for sample in samples {
        *sample = if sample.is_nan() {
            0.0
        } else {
            sample.clamp(-LOUDEST, LOUDEST)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::transform::fill;

    /// The packets of `clip`: each has its length before it.
    fn packets(mut clip: &[u8]) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        while let Some((len, rest)) = clip.split_first_chunk() {
            let (packet, rest) = rest.split_at(u32::from_le_bytes(*len) as usize);
            packets.push(packet.to_vec());
            clip = rest;
        }
        packets
    }

    /// What `soundness.md` relies on: a decoder writes no more than it says that it did,
    /// whatever the packets have, and looks at how much room there is.
    #[test]
    fn nothing_is_written_but_what_is_said() {
        const MARK: u8 = 0xc7;
        let clips = [
            packets(include_bytes!("../../tests/samples/channels_3.packets")),
            packets(include_bytes!("../../tests/samples/channels_6.packets")),
            packets(include_bytes!("../../tests/samples/channels_6_sbr.packets")),
        ];
        let (mut written, mut random) = (0, 1_u32);
        for (kind, arrangement, clip) in [
            (AacKind::LowComplexity, 3, &clips[0]),
            (AacKind::LowComplexity, 6, &clips[1]),
            (AacKind::HighEfficiency, 6, &clips[2]),
        ] {
            let core_rate = 24_000;
            let mut transform = open(&AacFormat {
                kind,
                core_rate,
                arrangement,
            })
            .unwrap();
            let mut is_late = false;
            for packet in std::iter::repeat_n(clip, 200).flatten() {
                // Most with a byte or two that are others.
                let mut packet = packet.clone();
                for _ in 0..2 {
                    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = (random >> 8) as usize % (4 * packet.len());
                    if let Some(byte) = packet.get_mut(at) {
                        *byte = (random >> 24) as u8;
                    }
                }
                let marks = vec![MARK; transform.room.len as usize];
                fill(&transform.room.buffer, &marks).unwrap();
                let marked = transform.room.buffer.clone();
                let mut sound = Vec::new();
                transform.send_packet(&packet);
                if transform.receive_sound(&mut sound).is_none() {
                    if is_late {
                        // It may have nothing from here on.
                        transform.finish_sound(&mut Vec::new());
                    }
                    is_late = !is_late;
                    continue;
                }
                if transform.room.buffer != marked {
                    continue;
                }
                written += sound.len();
                let room = transform.room.len;
                assert!(sound.len() * 4 < room as usize);
                // SAFETY: it only sets a number, which is how much there is room for.
                unsafe { transform.room.buffer.SetCurrentLength(room) }.unwrap();
                let mut all = Vec::new();
                read(&transform.room, &mut all).unwrap();
                // With an upper half, a 0 is left in the last byte that there is room for.
                let rest = &all[sound.len()..all.len() - 1];
                let mark = u32::from_le_bytes([MARK; 4]);
                assert!(rest.iter().all(|four| four.to_bits() == mark), "{kind:?}");
            }
        }
        assert!(written > 1_000_000, "{written}");

        // With less room than it asks for it writes nothing, and says that nothing is there.
        let clip = packets(include_bytes!("../../tests/samples/starts.packets"));
        for less in 0..2 {
            let mut transform = open(&AacFormat {
                kind: AacKind::LowComplexity,
                core_rate: 32_000,
                arrangement: 1,
            })
            .unwrap();
            // SAFETY: it only says something.
            let info = unsafe { transform.transform.GetOutputStreamInfo(0) }.unwrap();
            let len = info.cbSize - less;
            let (sample, buffer) = library().unwrap().sample(len).unwrap();
            transform.room = Room {
                sample,
                buffer,
                len,
            };
            for (at, packet) in clip.iter().enumerate() {
                assert!(transform.send_packet(packet));
                let came = transform.receive();
                assert_eq!(came, Some(less == 0 && at > 0), "{len}, {at}");
            }
        }
    }

    #[test]
    fn a_rate_is_coded_as_one_that_is_known() {
        for rate in [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000,
        ] {
            assert_eq!(coded_as(rate), rate);
        }
        for (rate, expected) in [
            (92_016, 88_200),
            (92_017, 96_000),
            (12_345, 12_000),
            (9_390, 8_000),
            (9_391, 11_025),
        ] {
            assert_eq!(coded_as(rate), expected);
        }
    }

    #[test]
    fn what_is_no_sound_is_silent() {
        let mut samples = [f32::NAN, 0.5, f32::INFINITY, -1.5, f32::NEG_INFINITY, 1e9];
        tidy(&mut samples);
        assert_eq!(samples, [0.0, 0.5, 8.0, -1.5, -8.0, 8.0]);
    }
}
