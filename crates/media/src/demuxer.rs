//! A file taken apart into the packets of its tracks.

use std::time::Duration;

use crate::Error;
use crate::audio::{AudioConfig, AudioPacket, AudioTrack};
use crate::packet_times::MICROSECONDS;
use crate::video::{VideoConfig, VideoPacket};

/// Which of a file's tracks are played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tracks {
    /// The first sound that can be. Whatever else there is doesn't matter.
    Sound,
    /// The first pictures that can be, and the first sound that can be, or one
    /// of them if there is no other. One that has pictures, but none that can
    /// be played, isn't supported, whatever its sound is: a page may have
    /// another file for that. (Firefox does so; Chromium plays the sound.)
    SoundAndPictures,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    Audio(AudioPacket),
    Video(VideoPacket),
    /// The packets of the sound, or of the pictures, that follow are of that, which may
    /// be what those before were of. Files don't have this.
    AudioConfig(AudioConfig),
    VideoConfig(VideoConfig),
}

/// How well a [`Demuxer`] found a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sought {
    Exactly,
    /// It is about there: the file doesn't say where its moments are. What
    /// follows has its times counted from there, and what is sought from now on
    /// is found by them as long as it was gone through since.
    About,
}

/// Takes a file apart (Chromium's `media::Demuxer`).
///
/// A moment is a frame of the sound, as it is played; of a file that has none, a
/// microsecond. Both tracks start at 0.
pub trait Demuxer: Send {
    /// The sound that is played, as its first packet has it; none if there is only
    /// something to be seen.
    fn audio(&self) -> Option<&AudioTrack>;

    /// What all of it is played as, if it may [change](Packet::AudioConfig) midway: at
    /// that rate, and as left and right. The packets' frames are still their own.
    fn played_at(&self) -> Option<u32> {
        None
    }

    /// What the first pictures are that are played; none if there are none.
    fn video(&self) -> Option<&VideoConfig> {
        None
    }

    /// How long the file's pictures are, whether they are played or not, as far
    /// as the file says or it can be guessed: it is as long as the longer of
    /// them and its sound.
    fn video_len(&self) -> Option<Duration> {
        None
    }

    /// From which moment on there may be sound that hasn't been read: if that is
    /// later than where the last of it ends, there is none in between. None if
    /// all of it has been, or if that isn't known.
    fn audio_to(&self) -> Option<u64> {
        None
    }

    /// From when on, since the start of the file, pictures may be shown that
    /// haven't been read; none if all have been.
    fn video_to(&self) -> Option<Duration> {
        None
    }

    /// How many moments a second has.
    fn rate(&self) -> u32 {
        let own = || self.audio().map(|audio| audio.config.sample_rate);
        self.played_at().or_else(own).unwrap_or(MICROSECONDS)
    }

    /// The next packet of any track; none at the end. They come in about the
    /// order in which they are played, and each track's in the order in which
    /// they are decoded. A file that is cut short ends where it is cut. After an
    /// error there is nothing more.
    fn next_packet(&mut self) -> Result<Option<Packet>, Error>;

    /// Whether that there was no packet isn't the end: a page has yet to give what
    /// follows, or never does. What a file has is waited for.
    fn is_waiting(&self) -> bool {
        false
    }

    /// Goes on from so far before moment `to` that decoders that were
    /// [reset](crate::AudioDecoder::reset) have all from `to` on as it is. If a
    /// track ends before that, there may be some of its end, or none; of
    /// pictures there is the last one.
    fn seek(&mut self, to: u64) -> Result<Sought, Error>;

    /// A moment, and the byte of the file from which on is what all from that
    /// moment on is decoded from: of the next packet, or of the last picture that
    /// was made from no other. None if the start of the file is needed too.
    fn place(&self) -> Option<(u64, u64)> {
        None
    }
}
