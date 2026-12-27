//! AAC and Opus. On Linux the system's FFmpeg decodes the first.

use std::ffi::c_int;
use std::ptr::NonNull;

use crate::context::{self, Context};
use crate::error::Error;
use crate::ffi;
use crate::frame::{RawFrame, Rows};
#[cfg(target_os = "linux")]
use crate::system;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCodec {
    /// LC, and HE-AAC of either version. Extradata: MP4's
    /// `AudioSpecificConfig`.
    Aac,
    /// Extradata: the `OpusHead` WebM and Ogg have. MP4's `dOps` says the same
    /// in another order, and has to be turned into one.
    Opus,
}

impl AudioCodec {
    fn id(self) -> ffi::AVCodecID::Type {
        match self {
            Self::Aac => ffi::AVCodecID::AV_CODEC_ID_AAC,
            Self::Opus => ffi::AVCodecID::AV_CODEC_ID_OPUS,
        }
    }

    /// Whether this FFmpeg decodes it: without, an [`AudioDecoder`] of it is
    /// [`Error::Unsupported`].
    pub fn has_decoder(self) -> bool {
        #[cfg(target_os = "linux")]
        if self == Self::Aac {
            return system::library().is_some_and(|library| library.has_aac());
        }
        context::has_decoder(self.id())
    }
}

pub struct AudioDecoder(Decoder);

/// Whose it is.
enum Decoder {
    Own(Context),
    #[cfg(target_os = "linux")]
    Systems(system::Context),
}

impl AudioDecoder {
    pub fn new(codec: AudioCodec, extradata: &[u8]) -> Result<Self, Error> {
        // Neither of them decodes on threads.
        #[cfg(target_os = "linux")]
        if codec == AudioCodec::Aac {
            return system::aac_decoder(extradata).map(|context| Self(Decoder::Systems(context)));
        }
        let context = Context::new(codec.id(), extradata, |context| context.thread_count = 1)?;
        Ok(Self(Decoder::Own(context)))
    }

    /// Gives the decoder a packet, as the container has it. `timestamp` comes
    /// back with its sound, in whatever unit it is.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        match &mut self.0 {
            Decoder::Own(context) => context.send(packet, timestamp),
            #[cfg(target_os = "linux")]
            Decoder::Systems(context) => context.send(packet, timestamp),
        }
    }

    /// The next piece of sound, `None` when it takes another packet to give
    /// one. After a `send`, until it gives `None`.
    ///
    /// Every sample decoded is in it: those the container or Opus's header
    /// says to leave out at the start are the caller's to leave out.
    pub fn receive(&mut self) -> Result<Option<AudioFrame>, Error> {
        match &mut self.0 {
            Decoder::Own(context) => context.receive()?.map(AudioFrame::new).transpose(),
            #[cfg(target_os = "linux")]
            Decoder::Systems(context) => {
                let Some(frame) = context.receive()? else {
                    return Ok(None);
                };
                let sample_rate = context.sample_rate().ok_or(Error::InvalidData)?;
                AudioFrame::of_system(frame, sample_rate).map(Some)
            }
        }
    }

    /// Says there are no more packets: `receive` gives what the decoder still
    /// holds.
    pub fn finish(&mut self) {
        match &mut self.0 {
            Decoder::Own(context) => context.finish(),
            #[cfg(target_os = "linux")]
            Decoder::Systems(context) => context.finish(),
        }
    }

    /// Forgets every packet sent, for a seek.
    pub fn flush(&mut self) {
        match &mut self.0 {
            Decoder::Own(context) => context.flush(),
            #[cfg(target_os = "linux")]
            Decoder::Systems(context) => context.flush(),
        }
    }
}

/// The most channels of a frame (`AV_NUM_DATA_POINTERS`): 7.1.
const MAX_CHANNELS: usize = 8;

/// A piece of sound. Its rate, its channels and how long it is may be another
/// than the last's, and than the container's: HE-AAC has twice the rate its
/// header may say.
pub struct AudioFrame {
    /// Holds what `channels` points to.
    _frame: Frame,
    /// Where each channel's `len` samples are.
    channels: [NonNull<f32>; MAX_CHANNELS],
    count: usize,
    len: usize,
    sample_rate: u32,
    timestamp: i64,
}

/// Whose decoder gave it.
enum Frame {
    Own(RawFrame),
    #[cfg(target_os = "linux")]
    Systems(system::Frame),
}

impl Frame {
    /// The `len` bytes of the channel `at`, if the frame holds them: one row of all its
    /// samples.
    fn channel(&self, at: usize, len: usize) -> Option<Rows> {
        match self {
            Self::Own(frame) => frame.rows(*frame.fields().data.get(at)?, 0, len, 1),
            #[cfg(target_os = "linux")]
            Self::Systems(frame) => frame.rows(at, 0, len, 1),
        }
    }
}

/// What a frame says of itself.
struct Said {
    /// How many samples each channel has.
    len: c_int,
    sample_rate: c_int,
    /// How many.
    channels: c_int,
    format: ffi::AVSampleFormat::Type,
    timestamp: i64,
}

// SAFETY: what `channels` points to is the frame's, which is `Send` and
// `Sync`, and is only read.
unsafe impl Send for AudioFrame {}
// SAFETY: as above.
unsafe impl Sync for AudioFrame {}

impl AudioFrame {
    fn new(frame: RawFrame) -> Result<Self, Error> {
        let fields = frame.fields();
        let said = Said {
            len: fields.nb_samples,
            sample_rate: fields.sample_rate,
            channels: fields.ch_layout.nb_channels,
            format: fields.format,
            timestamp: fields.pts,
        };
        Self::of(Frame::Own(frame), &said)
    }

    /// One of the system's decoder, which said its rate.
    #[cfg(target_os = "linux")]
    fn of_system(frame: system::Frame, sample_rate: c_int) -> Result<Self, Error> {
        let fields = frame.fields();
        // Each channel has a plane of its own. One more than there may be is enough to know.
        let planes = (0..=MAX_CHANNELS).take_while(|at| frame.has_plane(*at));
        let said = Said {
            len: fields.nb_samples,
            sample_rate,
            channels: planes.count().try_into().unwrap_or(c_int::MAX),
            format: fields.format,
            timestamp: fields.pts,
        };
        Self::of(Frame::Systems(frame), &said)
    }

    fn of(frame: Frame, said: &Said) -> Result<Self, Error> {
        let positive = |value| u32::try_from(value).ok().filter(|value| *value > 0);
        let (Some(len), Some(sample_rate), Some(count)) = (
            positive(said.len),
            positive(said.sample_rate),
            positive(said.channels),
        ) else {
            return Err(Error::InvalidData);
        };
        let (len, count) = (len as usize, count as usize);
        if count > MAX_CHANNELS || said.format != ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP {
            return Err(Error::Unsupported);
        }
        let bytes = len
            .checked_mul(size_of::<f32>())
            .ok_or(Error::InvalidData)?;
        let mut channels = [NonNull::dangling(); MAX_CHANNELS];
        for (at, channel) in channels.iter_mut().enumerate().take(count) {
            let samples = frame.channel(at, bytes).ok_or(Error::InvalidData)?;
            *channel = Some(samples.start().cast::<f32>())
                .filter(|start| start.is_aligned())
                .ok_or(Error::InvalidData)?;
        }
        Ok(Self {
            _frame: frame,
            channels,
            count,
            len,
            sample_rate,
            timestamp: said.timestamp,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// How many channels.
    pub fn channels(&self) -> usize {
        self.count
    }

    /// How many samples each channel has; never none.
    #[expect(clippy::len_without_is_empty, reason = "a frame is never empty")]
    pub fn len(&self) -> usize {
        self.len
    }

    /// The samples of the channel `at`, `None` past the last. 1 is the
    /// loudest there is to play, but a sample may be more.
    pub fn samples(&self, at: usize) -> Option<&[f32]> {
        let data = *self.channels[..self.count].get(at)?;
        // SAFETY: `of` found `len` aligned samples there, in a buffer the
        // frame holds. FFmpeg wrote all of them, any bits are a float, and it
        // writes none now that the frame is out.
        Some(unsafe { std::slice::from_raw_parts(data.as_ptr(), self.len) })
    }

    /// Its packet's.
    pub fn timestamp(&self) -> i64 {
        self.timestamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::made;

    /// Two channels of three samples, one after the other.
    fn small(set: impl FnOnce(&mut ffi::AVFrame)) -> Result<AudioFrame, Error> {
        AudioFrame::new(made(24, |frame, data| {
            for sample in 0..6_u8 {
                let bytes = f32::from(sample).to_ne_bytes();
                // SAFETY: 24 bytes are there.
                unsafe {
                    data.add(usize::from(sample) * 4)
                        .cast::<[u8; 4]>()
                        .write(bytes);
                }
            }
            frame.format = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP;
            (
                frame.nb_samples,
                frame.sample_rate,
                frame.ch_layout.nb_channels,
            ) = (3, 48000, 2);
            (frame.data[0], frame.data[1]) = (data, data.wrapping_add(12));
            set(frame);
        }))
    }

    #[test]
    fn samples_are_each_channels() {
        let frame = small(|_| {}).unwrap();
        assert_eq!(
            (frame.channels(), frame.len(), frame.sample_rate()),
            (2, 3, 48000)
        );
        assert_eq!(frame.samples(0), Some(&[0.0, 1.0, 2.0][..]));
        assert_eq!(frame.samples(1), Some(&[3.0, 4.0, 5.0][..]));
        assert_eq!(frame.samples(2), None);
    }

    #[test]
    fn samples_outside_their_memory_are_refused() {
        let error = |set: fn(&mut ffi::AVFrame)| small(set).err();
        assert_eq!(
            error(|frame| frame.nb_samples = 4),
            Some(Error::InvalidData)
        );
        assert_eq!(
            error(|frame| frame.ch_layout.nb_channels = 3),
            Some(Error::InvalidData)
        );
        // Aligned to two bytes, in the memory still.
        let misaligned = error(|frame| frame.data[0] = frame.data[0].wrapping_add(2));
        assert_eq!(misaligned, Some(Error::InvalidData));
    }

    #[test]
    fn sound_we_do_not_play_is_refused() {
        let error = |set: fn(&mut ffi::AVFrame)| small(set).err();
        for none in [0, -1] {
            assert_eq!(
                small(|frame| frame.nb_samples = none).err(),
                Some(Error::InvalidData)
            );
            assert_eq!(
                small(|frame| frame.sample_rate = none).err(),
                Some(Error::InvalidData)
            );
            let channels = small(|frame| frame.ch_layout.nb_channels = none);
            assert_eq!(channels.err(), Some(Error::InvalidData));
        }
        assert_eq!(
            error(|frame| frame.ch_layout.nb_channels = 9),
            Some(Error::Unsupported)
        );
        let format = error(|frame| frame.format = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP - 1);
        assert_eq!(format, Some(Error::Unsupported));
    }

    #[test]
    fn eight_channels_are_played() {
        let frame = small(|frame| {
            frame.nb_samples = 1;
            frame.ch_layout.nb_channels = 8;
            let data = frame.data[0];
            // The last two are the first's sample again: it holds six.
            frame.data = std::array::from_fn(|at| data.wrapping_add(at % 6 * 4));
        });
        let frame = frame.unwrap();
        let all: Vec<_> = (0..9)
            .filter_map(|at| frame.samples(at))
            .flatten()
            .collect();
        assert_eq!(all, [&0.0, &1.0, &2.0, &3.0, &4.0, &5.0, &0.0, &1.0]);
    }
    /// 1,024 of the system's, as if its decoder had `set` it so.
    #[cfg(target_os = "linux")]
    fn systems(
        rate: c_int,
        set: impl FnOnce(&mut crate::system::FrameStart),
    ) -> Result<AudioFrame, Error> {
        let clip = include_bytes!("../tests/samples/aac.packets");
        let (said, first) = system::tests::start_of(clip);
        let mut decoder = system::aac_decoder(said).unwrap();
        decoder.send(first, 7).unwrap();
        let mut frame = decoder.receive().unwrap().expect("sound");
        set(frame.fields_mut());
        AudioFrame::of_system(frame, rate)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_systems_sound_is_held_to_the_same() {
        let frame = systems(44_100, |_| {}).unwrap();
        assert_eq!((frame.len(), frame.timestamp()), (1_024, 7));
        assert_eq!(frame.sample_rate(), 44_100);
        for rate in [0, -1] {
            assert_eq!(systems(rate, |_| {}).err(), Some(Error::InvalidData));
        }
        let error = |set: fn(&mut crate::system::FrameStart)| systems(44_100, set).err();
        let refused: [fn(&mut crate::system::FrameStart); 5] = [
            |frame| frame.nb_samples = 0,
            |frame| frame.nb_samples = -1,
            |frame| frame.nb_samples = 1 << 20,
            |frame| frame.data[0] = std::ptr::null_mut(),
            |frame| frame.data[0] = frame.data[0].wrapping_add(1 << 24),
        ];
        for set in refused {
            assert_eq!(error(set), Some(Error::InvalidData));
        }
        let format = error(|frame| frame.format = ffi::AVSampleFormat::AV_SAMPLE_FMT_S16P);
        assert_eq!(format, Some(Error::Unsupported));
    }
}
