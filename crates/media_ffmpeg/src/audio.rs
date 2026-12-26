//! AAC and Opus.

use std::ptr::NonNull;

use crate::context::{self, Context};
use crate::error::Error;
use crate::ffi;
use crate::frame::RawFrame;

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
        context::has_decoder(self.id())
    }
}

pub struct AudioDecoder(Context);

impl AudioDecoder {
    pub fn new(codec: AudioCodec, extradata: &[u8]) -> Result<Self, Error> {
        // Neither of them decodes on threads.
        Context::new(codec.id(), extradata, |context| context.thread_count = 1).map(Self)
    }

    /// Gives the decoder a packet, as the container has it. `timestamp` comes
    /// back with its sound, in whatever unit it is.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        self.0.send(packet, timestamp)
    }

    /// The next piece of sound, `None` when it takes another packet to give
    /// one. After a `send`, until it gives `None`.
    ///
    /// Every sample decoded is in it: those the container or Opus's header
    /// says to leave out at the start are the caller's to leave out.
    pub fn receive(&mut self) -> Result<Option<AudioFrame>, Error> {
        self.0.receive()?.map(AudioFrame::new).transpose()
    }

    /// Says there are no more packets: `receive` gives what the decoder still
    /// holds.
    pub fn finish(&mut self) {
        self.0.finish();
    }

    /// Forgets every packet sent, for a seek.
    pub fn flush(&mut self) {
        self.0.flush();
    }
}

/// The most channels of a frame (`AV_NUM_DATA_POINTERS`): 7.1.
const MAX_CHANNELS: usize = 8;

/// A piece of sound. Its rate, its channels and how long it is may be another
/// than the last's, and than the container's: HE-AAC has twice the rate its
/// header may say.
pub struct AudioFrame {
    /// Holds what `channels` points to.
    frame: RawFrame,
    /// Where each channel's `len` samples are.
    channels: [NonNull<f32>; MAX_CHANNELS],
    count: usize,
    len: usize,
    sample_rate: u32,
}

// SAFETY: what `channels` points to is the frame's, which is `Send` and
// `Sync`, and is only read.
unsafe impl Send for AudioFrame {}
// SAFETY: as above.
unsafe impl Sync for AudioFrame {}

impl AudioFrame {
    fn new(frame: RawFrame) -> Result<Self, Error> {
        let fields = frame.fields();
        let positive = |value| u32::try_from(value).ok().filter(|value| *value > 0);
        let (Some(len), Some(sample_rate), Some(count)) = (
            positive(fields.nb_samples),
            positive(fields.sample_rate),
            positive(fields.ch_layout.nb_channels),
        ) else {
            return Err(Error::InvalidData);
        };
        let (len, count) = (len as usize, count as usize);
        if count > MAX_CHANNELS || fields.format != ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP {
            return Err(Error::Unsupported);
        }
        let bytes = len
            .checked_mul(size_of::<f32>())
            .ok_or(Error::InvalidData)?;
        let mut channels = [NonNull::dangling(); MAX_CHANNELS];
        for (channel, data) in channels.iter_mut().zip(fields.data).take(count) {
            // One row of all its samples.
            frame.rows(data, 0, bytes, 1).ok_or(Error::InvalidData)?;
            *channel = NonNull::new(data.cast::<f32>())
                .filter(|data| data.is_aligned())
                .ok_or(Error::InvalidData)?;
        }
        Ok(Self {
            channels,
            count,
            len,
            sample_rate,
            frame,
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
        // SAFETY: `new` found `len` aligned samples there, in a buffer the
        // frame holds. FFmpeg wrote all of them, any bits are a float, and it
        // writes none now that the frame is out.
        Some(unsafe { std::slice::from_raw_parts(data.as_ptr(), self.len) })
    }

    /// Its packet's.
    pub fn timestamp(&self) -> i64 {
        self.frame.fields().pts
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
}
