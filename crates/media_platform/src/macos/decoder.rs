//! A decoder, by the interface that codecs have (`AudioCodec.h`).

use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};

use objc2_audio_toolbox::{
    AudioCodecAppendInputDataProc, AudioCodecInitializeProc, AudioCodecProduceOutputPacketsProc,
    AudioCodecResetProc, AudioComponentDescription, AudioComponentMethod,
    AudioComponentPlugInInterface, kAudioCodecAppendInputDataSelect, kAudioCodecInitializeSelect,
    kAudioCodecProduceOutputDataSelect, kAudioCodecProduceOutputPacketSuccess,
    kAudioCodecProduceOutputPacketSuccessConcealed, kAudioCodecResetSelect,
    kAudioDecoderComponentType,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, AudioStreamPacketDescription, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, kAudioFormatMPEG4AAC, kAudioFormatMPEG4AAC_HE,
    kAudioFormatMPEG4AAC_HE_V2,
};

use super::library::factory;
use crate::sbr::has_sbr;
use crate::{AacFormat, AacKind, Error};

/// 'appl': who made the decoders.
const APPLE: u32 = u32::from_be_bytes(*b"appl");

/// The most channels and frames that there are of a packet.
const MOST_CHANNELS: usize = 8;
const MOST_FRAMES: usize = 2_048;
/// How long a sample is.
const SAMPLE_BITS: u32 = 32;
/// Room for them. A decoder is given all of it, whatever its sound needs: it goes
/// by what it was told of the channels and doesn't look at how much room there is.
const ROOM: usize = MOST_CHANNELS * MOST_FRAMES;
const ROOM_BYTES: u32 = 65_536;
const _: () = assert!(ROOM_BYTES as usize == ROOM * size_of::<f32>());

/// The types that `AudioCodec.h` has for them, of those that aren't null.
type AppendInputDataProc = unsafe extern "C-unwind" fn(
    NonNull<c_void>,
    NonNull<c_void>,
    NonNull<u32>,
    NonNull<u32>,
    *const AudioStreamPacketDescription,
) -> i32;
type ProduceOutputPacketsProc = unsafe extern "C-unwind" fn(
    NonNull<c_void>,
    NonNull<c_void>,
    NonNull<u32>,
    NonNull<u32>,
    *mut AudioStreamPacketDescription,
    NonNull<u32>,
) -> i32;
type ResetProc = unsafe extern "C-unwind" fn(NonNull<c_void>) -> i32;

/// An open codec of the system's.
struct Codec(NonNull<AudioComponentPlugInInterface>);

// SAFETY: an instance is a C++ object of its own that has nothing of the thread it
// was made on, and may be used on one thread after another (A3). Nothing here
// hands it out, and each call to it takes `&mut` of what has it.
unsafe impl Send for Codec {}

impl Codec {
    fn open(kind: AacKind) -> Option<Self> {
        let factory = factory(kind)?;
        let description = AudioComponentDescription {
            componentType: kAudioDecoderComponentType,
            componentSubType: format_id(kind),
            componentManufacturer: APPLE,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        // SAFETY: a factory reads the description during the call, and gives an instance
        // that is ours, or null (A1).
        let codec = NonNull::new(unsafe { factory(NonNull::from(&description)) })?;
        // SAFETY: an instance starts with its interface (A1). `Open` comes before any
        // other call, once. There is no `AudioComponentInstance` for it to know, as
        // there is where the system's list of components makes it: it is null.
        let status = unsafe { (codec.as_ref().Open)(codec.cast(), null_mut()) };
        // One that doesn't open has let itself go (A2).
        (status == 0).then_some(Self(codec))
    }

    fn this(&self) -> NonNull<c_void> {
        self.0.cast()
    }

    fn method(&self, selector: u32) -> AudioComponentMethod {
        let selector = i16::try_from(selector).ok()?;
        // SAFETY: the instance is open. `Lookup` only looks in a table.
        unsafe { (self.0.as_ref().Lookup)(selector) }
    }
}

impl Drop for Codec {
    fn drop(&mut self) {
        // SAFETY: it is open, and this is the last that is done with it: `Close` lets
        // go of its memory (A2). It has no way to fail that leaves anything to do.
        unsafe { (self.0.as_ref().Close)(self.this()) };
    }
}

/// Decodes a sound of AAC. It may be moved between threads.
pub struct AacDecoder {
    codec: Codec,
    append: AppendInputDataProc,
    produce: ProduceOutputPacketsProc,
    reset: ResetProc,
    format: AacFormat,
    channels: usize,
    /// Where a packet is decoded to. All of it is always written to: 0s at first.
    room: Box<[f32; ROOM]>,
}

impl AacDecoder {
    /// One for sound of `format`, that has decoded nothing.
    pub fn new(format: AacFormat) -> Result<Self, Error> {
        let channels = format.channels().ok_or(Error::NotSupported)?;
        if !format.has_known_rate() {
            return Err(Error::NotSupported);
        }
        let codec = Codec::open(format.kind).ok_or(Error::NotSupported)?;
        let initialize = codec.method(kAudioCodecInitializeSelect);
        let append = codec.method(kAudioCodecAppendInputDataSelect);
        let produce = codec.method(kAudioCodecProduceOutputDataSelect);
        let reset = codec.method(kAudioCodecResetSelect);
        // SAFETY: the function of a selector has the type that `AudioCodec.h` says for
        // it (A1). They are null as one, `None`.
        let (initialize, append, produce, reset) = unsafe {
            (
                std::mem::transmute::<AudioComponentMethod, AudioCodecInitializeProc>(initialize),
                std::mem::transmute::<AudioComponentMethod, AudioCodecAppendInputDataProc>(append),
                std::mem::transmute::<AudioComponentMethod, AudioCodecProduceOutputPacketsProc>(
                    produce,
                ),
                std::mem::transmute::<AudioComponentMethod, AudioCodecResetProc>(reset),
            )
        };
        let initialize = initialize.ok_or(Error::NotSupported)?;

        let (coded, decoded) = descriptions(&format, channels);
        let cookie = cookie(&format);
        // SAFETY: the instance is open and this is the first call after that. It reads
        // the two descriptions and the cookie, as long as is said, during the call (A4).
        let status = unsafe {
            initialize(
                codec.this(),
                &coded,
                &decoded,
                cookie.as_ptr().cast(),
                u32::from(COOKIE_LEN),
            )
        };
        if status != 0 {
            return Err(Error::NotSupported);
        }
        Ok(Self {
            append: append.ok_or(Error::NotSupported)?,
            produce: produce.ok_or(Error::NotSupported)?,
            reset: reset.ok_or(Error::NotSupported)?,
            codec,
            format,
            channels,
            room: vec![0.0; ROOM]
                .try_into()
                .map_err(|_| Error::NotSupported)?,
        })
    }

    /// One for the sound that `packet` is of, whose file says `format` of it: a file may
    /// say no more than what a decoder of the first kind makes of it, at half the rate or
    /// in one channel. An error if the packet is broken. It has decoded nothing.
    pub fn of_packet(format: AacFormat, packet: &[u8]) -> Result<Self, Error> {
        let first = AacFormat {
            kind: AacKind::LowComplexity,
            ..format
        };
        Self::new(first)?.decode(packet)?;
        // Each by another decoder: what is only said to be noise is the same only from
        // new ones.
        let sound = |packet: &[u8]| {
            let mut decoder = Self::new(first).ok()?;
            // The second half of a packet is only heard with the next one.
            let mut sound = decoder.decode(packet).ok()?.to_vec();
            sound.extend_from_slice(decoder.decode(packet).ok()?);
            Some(sound)
        };
        let has_sbr = format.kind != AacKind::LowComplexity || has_sbr(packet, sound);
        let later = AacFormat {
            // What may be made of one channel are two, and if they aren't, both are it.
            kind: match format.arrangement {
                1 => AacKind::HighEfficiencyV2,
                _ => AacKind::HighEfficiency,
            },
            ..format
        };
        if has_sbr && let Ok(decoder) = Self::new(later) {
            return Ok(decoder);
        }
        // Of some arrangements there is only the lower half to be had.
        Self::new(first)
    }

    pub fn format(&self) -> &AacFormat {
        &self.format
    }

    /// The sound of the next packet: a sample of each channel for each of
    /// [`AacFormat::frames`], the channels in the order that WAVE has them. None of
    /// them is infinite or no number.
    ///
    /// The first packet, or the first after [`reset`](Self::reset), has less of a
    /// sound whose upper half is made from the lower one: what isn't there yet, at
    /// its start, is silent.
    pub fn decode(&mut self, packet: &[u8]) -> Result<&[f32], Error> {
        let frames = self.send(packet)?;
        let whole = self.format.frames();
        if frames > whole {
            return Err(Error::InvalidData);
        }
        // At most `ROOM`: `whole` is at most `MOST_FRAMES`, and `channels` at most
        // `MOST_CHANNELS`.
        let came = frames.saturating_mul(self.channels);
        let len = whole.saturating_mul(self.channels);
        let samples = &mut self.room[..len];
        let missing = len.saturating_sub(came);
        samples.copy_within(..came, missing);
        samples[..missing].fill(0.0);
        tidy(samples, self.channels);
        Ok(samples)
    }

    /// Has `packet` decoded into the room, and says how many frames there are.
    fn send(&mut self, packet: &[u8]) -> Result<usize, Error> {
        // To a decoder nothing is the end of it.
        let size = u32::try_from(packet.len()).map_err(|_| Error::InvalidData)?;
        if size == 0 {
            return Err(Error::InvalidData);
        }
        let description = AudioStreamPacketDescription {
            mStartOffset: 0,
            mVariableFramesInPacket: 0,
            mDataByteSize: size,
        };
        let (mut taken, mut packets) = (size, 1);
        // SAFETY: the instance is initialized. It copies `size` bytes of `packet`, and
        // reads the description of the one packet, during the call, and writes to
        // neither: its type says otherwise, its documentation doesn't (A5). The two
        // counts are ours to write to.
        let status = unsafe {
            (self.append)(
                self.codec.this(),
                NonNull::from(packet).cast(),
                NonNull::from(&mut taken),
                NonNull::from(&mut packets),
                &description,
            )
        };
        if status != 0 || taken != size || packets != 1 {
            // It may have some of it, which mustn't be taken for the next one's.
            self.reset();
            return Err(Error::InvalidData);
        }

        let whole = self.format.frames();
        let (mut bytes, mut status) = (ROOM_BYTES, 0);
        let mut frames = u32::try_from(whole).unwrap_or(0);
        // SAFETY: the instance is initialized. The room has `ROOM_BYTES`, as is said, of
        // initialized floats, which any bits are, and is ours alone through `&mut self`.
        // It writes at most as many frames as a packet of its kind has, whatever is asked
        // for, which are at most `MOST_FRAMES`, of as many channels as the cookie said,
        // which are at most `MOST_CHANNELS` (A6). No descriptions are asked for. The
        // counts are ours.
        let result = unsafe {
            (self.produce)(
                self.codec.this(),
                NonNull::from(&mut *self.room).cast(),
                NonNull::from(&mut bytes),
                NonNull::from(&mut frames),
                null_mut(),
                NonNull::from(&mut status),
            )
        };
        if result != 0 {
            // The packet is gone; the next one goes on from the one before it.
            return Err(Error::InvalidData);
        }
        if status != kAudioCodecProduceOutputPacketSuccess
            && status != kAudioCodecProduceOutputPacketSuccessConcealed
        {
            // It wants more than a packet, or has more than one.
            self.reset();
            return Err(Error::InvalidData);
        }
        usize::try_from(frames).map_err(|_| Error::InvalidData)
    }

    /// What it was sent is forgotten: the next packet is from elsewhere.
    pub fn reset(&mut self) {
        // SAFETY: the instance is initialized, and stays so. If it can't, it still is
        // what it was, which only shows in the sound.
        unsafe { (self.reset)(self.codec.this()) };
    }
}

fn format_id(kind: AacKind) -> u32 {
    match kind {
        AacKind::LowComplexity => kAudioFormatMPEG4AAC,
        AacKind::HighEfficiency => kAudioFormatMPEG4AAC_HE,
        AacKind::HighEfficiencyV2 => kAudioFormatMPEG4AAC_HE_V2,
    }
}

/// What it is to decode, and what to: floats, the channels' in turn.
fn descriptions(
    format: &AacFormat,
    channels: usize,
) -> (AudioStreamBasicDescription, AudioStreamBasicDescription) {
    let sample_rate = f64::from(format.sample_rate());
    // Both are small: at most 2,048 and 8.
    let frames = u32::try_from(format.frames()).unwrap_or(0);
    let channels = u32::try_from(channels).unwrap_or(0);
    let frame_bytes = channels.saturating_mul(SAMPLE_BITS / 8);
    let coded = AudioStreamBasicDescription {
        mSampleRate: sample_rate,
        mFormatID: format_id(format.kind),
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: frames,
        mBytesPerFrame: 0,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    let decoded = AudioStreamBasicDescription {
        mSampleRate: sample_rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        mBytesPerPacket: frame_bytes,
        mFramesPerPacket: 1,
        mBytesPerFrame: frame_bytes,
        mChannelsPerFrame: channels,
        mBitsPerChannel: SAMPLE_BITS,
        mReserved: 0,
    };
    (coded, decoded)
}

const SPECIFIC_LEN: u8 = 16;
/// What says how the stream is decoded, and all of it.
const DECODING_LEN: u8 = 13 + 2 + SPECIFIC_LEN;
const COOKIE_LEN: u8 = 5 + 2 + DECODING_LEN + 3;

/// What an MP4 file has for a decoder, an `ES_Descriptor` (ISO/IEC 14496-1), made
/// anew from what was understood of the file's. The decoder takes nothing shorter.
fn cookie(format: &AacFormat) -> [u8; COOKIE_LEN as usize] {
    let mut cookie = [0; COOKIE_LEN as usize];
    // The stream, without a number or anything that it may have.
    cookie[..2].copy_from_slice(&[3, COOKIE_LEN - 2]);
    // How it is decoded: AAC of MPEG-4, sound. How fast it comes isn't said.
    cookie[5..9].copy_from_slice(&[4, DECODING_LEN, 0x40, 0x15]);
    cookie[20..22].copy_from_slice(&[5, SPECIFIC_LEN]);
    cookie[22..38].copy_from_slice(&format.specific_config());
    // How it is sent: as MP4 files have it.
    cookie[38..].copy_from_slice(&[6, 1, 2]);
    cookie
}

/// Where each of WAVE's channels is among AAC's, which have the middle one first and
/// the one of low tones last, by how many there are.
fn order(channels: usize) -> &'static [usize] {
    match channels {
        3 => &[1, 2, 0],
        4 => &[1, 2, 0, 3],
        5 => &[1, 2, 0, 3, 4],
        6 => &[1, 2, 0, 5, 3, 4],
        // Those in the back are after those at the sides.
        8 => &[1, 2, 0, 7, 5, 6, 3, 4],
        _ => &[0, 1],
    }
}

/// Has each frame's channels in WAVE's order, and nothing in it that isn't a sound:
/// what is made of a broken packet may be infinite, or no number.
fn tidy(samples: &mut [f32], channels: usize) {
    for sample in &mut *samples {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
    if channels <= 2 {
        return;
    }
    for frame in samples.chunks_exact_mut(channels) {
        let mut came = [0.0; MOST_CHANNELS];
        came[..channels].copy_from_slice(frame);
        for (sample, at) in frame.iter_mut().zip(order(channels)) {
            *sample = came[*at];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// What `soundness.md` relies on: a decoder writes as many channels as it was told
    /// of, though a packet has more, and as many frames as a packet may have.
    #[test]
    fn nothing_is_written_but_what_was_said() {
        let clips = [
            packets(include_bytes!("../../tests/samples/channels_3.packets")),
            packets(include_bytes!("../../tests/samples/channels_6.packets")),
            packets(include_bytes!("../../tests/samples/channels_6_sbr.packets")),
            packets(include_bytes!("../../tests/samples/channels_7.packets")),
        ];
        let is_marked = |sample: &f32| sample.to_bits() == 0x7fc0_1234;
        let (mut written, mut random) = (0, 1_u32);
        for (kind, arrangement) in (1..=7)
            .flat_map(|at| [(AacKind::LowComplexity, at), (AacKind::HighEfficiency, at)])
            .chain([(AacKind::HighEfficiencyV2, 1)])
        {
            let format = AacFormat {
                kind,
                core_rate: 24_000,
                arrangement,
            };
            let Ok(mut decoder) = AacDecoder::new(format) else {
                assert!(kind == AacKind::HighEfficiency && matches!(arrangement, 3 | 5));
                continue;
            };
            for _ in 0..40 {
                for packet in clips.iter().flatten() {
                    // Most with a byte or two that are others.
                    let mut packet = packet.clone();
                    for _ in 0..2 {
                        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let at = (random >> 8) as usize % (2 * packet.len());
                        if let Some(byte) = packet.get_mut(at) {
                            *byte = (random >> 24) as u8;
                        }
                    }
                    decoder.room.fill(f32::from_bits(0x7fc0_1234));
                    if let Ok(frames) = decoder.send(&packet) {
                        assert!(frames <= format.frames());
                        written += frames;
                    }
                    let len = format.frames() * format.channels().unwrap();
                    assert!(decoder.room[len..].iter().all(is_marked), "{format:?}");
                }
            }
        }
        assert!(written > 1_000_000, "{written}");
    }

    #[test]
    fn what_is_no_sound_is_silent() {
        let mut two = [f32::NAN, 0.5, f32::INFINITY, -0.5, 1.5, f32::NEG_INFINITY];
        tidy(&mut two, 2);
        assert_eq!(two, [0.0, 0.5, 0.0, -0.5, 1.5, 0.0]);
        let mut three = [0.1, 0.2, f32::NAN, 0.4, 0.5, 0.6];
        tidy(&mut three, 3);
        assert_eq!(three, [0.2, 0.0, 0.1, 0.5, 0.6, 0.4]);
    }
}
