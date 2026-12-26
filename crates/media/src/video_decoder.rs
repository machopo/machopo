//! What decodes a file's pictures, in this process or elsewhere.

use std::sync::Arc;

use crate::Error;
use crate::video::{VideoConfig, VideoPacket};
use crate::video_frame::VideoFrame;

/// Decodes a track's pictures (Chromium's `media::VideoDecoder`, though that
/// calls whoever has it, and this one is asked). It belongs to one thread, which
/// sends it the track's packets, and asks for pictures until it has none.
///
/// It may do its work elsewhere, and later: then it answers that it is
/// [`Working`](Received::Working), or [`Full`](Sent::Full), and calls the
/// [`Wake`] that it was made with once it has another answer. So that thread
/// never waits in here for longer than it takes to decode a picture, and has its
/// other work to do meanwhile.
///
/// After an error it is of no use. Whatever it said before stays true: its
/// pictures can still be shown.
pub trait VideoDecoder: Send {
    /// Takes the next packet, in the order that they are decoded in. The first
    /// is a key.
    fn send(&mut self, packet: &VideoPacket) -> Result<Sent, VideoDecoderError>;

    /// The next picture, in the order that they are shown in. There is none of a
    /// packet that has no time.
    fn receive(&mut self) -> Result<Received, VideoDecoderError>;

    /// There are no more packets: it gives the pictures that it has left, and
    /// says [`NeedsPacket`](Received::NeedsPacket) after the last. It takes no
    /// packet until a [`reset`](Self::reset).
    fn finish(&mut self);

    /// What it was sent is forgotten: the next packet is from elsewhere, and a
    /// key.
    fn reset(&mut self);

    /// How many of its pictures others may have at a time: while they have as
    /// many, it gives none. To wait for more is to wait for ever. A player needs
    /// at least three: the one that is seen, the next, and one that the sink
    /// hasn't let go of yet.
    fn most_held(&self) -> usize;
}

/// What became of a packet.
#[must_use = "it may have to be sent again"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Taken,
    /// It wasn't taken, and is to be sent again: once the decoder has been asked
    /// for all the pictures that it has, or, if it is
    /// [`Working`](Received::Working), once it wakes who asks. One that
    /// [needs a packet](Received::NeedsPacket) takes it.
    Full,
}

/// What a decoder answers who asks for a picture.
pub enum Received {
    Picture(VideoFrame),
    /// There is none without another packet.
    NeedsPacket,
    /// There may soon be one without another packet, though it may take more of
    /// them.
    Working,
}

/// Why a decoder gives no more pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoDecoderError {
    /// For what is in the file: no decoder makes anything of it.
    File(Error),
    /// This one can't go on, or not even start. That says nothing of the file:
    /// another decoder may take over. It can't always start at the last key that
    /// was sent, as this one may still have owed pictures from before that.
    Lost,
}

impl From<Error> for VideoDecoderError {
    fn from(error: Error) -> Self {
        Self::File(error)
    }
}

/// Has the thread that asks a decoder ask it again, soon. It only makes a note of
/// that, so that it can be called on any thread and with anything locked, and
/// too often does no harm.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Makes decoders that do their work elsewhere: whoever plays a file is given
/// some of these, as an [`AudioSinkFactory`](crate::AudioSinkFactory), and tries
/// what each makes in its turn before it
/// [decodes the file itself](crate::video_decoder) (Chromium's
/// `media::DecoderSelector`).
pub trait VideoDecoderFactory: Send + Sync {
    /// One for tracks like `config`, if there is one to try. Whether it can do
    /// it may turn out later: it is [`Lost`](VideoDecoderError::Lost) then.
    fn create(&self, config: &VideoConfig, wake: Wake) -> Option<Box<dyn VideoDecoder>>;
}
