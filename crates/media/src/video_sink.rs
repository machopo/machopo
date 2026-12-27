//! Where pictures go: what plays a file has these of whoever has a way to the
//! screen.

use std::sync::Arc;

use ipc::TimeTicks;

use crate::video::VideoConfig;
use crate::video_decoder::VideoDecoderFactory;
use crate::video_frame::VideoFrame;

/// What a file takes to be seen.
#[derive(Clone)]
pub struct VideoOutput {
    pub sinks: Arc<dyn VideoSinkFactory>,
    /// What is tried first, in this order: decoders of other processes, which may go.
    pub decoders: Vec<Arc<dyn VideoDecoderFactory>>,
    /// What is tried last, and never goes: [this process's](crate::OwnVideoDecoders).
    pub own: Arc<dyn VideoDecoderFactory>,
}

impl VideoOutput {
    /// Whether anything decodes tracks like `config`.
    pub(crate) fn can_decode(&self, config: &VideoConfig) -> bool {
        let mut others = self.decoders.iter();
        self.own.can_decode(config) || others.any(|factory| factory.can_decode(config))
    }
}

/// Makes the sinks that pictures go to.
pub trait VideoSinkFactory: Send + Sync {
    /// One for a file that has pictures. None if there are too many: it is played
    /// without them.
    fn create(&self, source: Arc<dyn VideoSource>) -> Option<Box<dyn VideoSink>>;
}

/// A way out for the pictures of one source (Chromium's
/// `media::VideoRendererSink`, which asks for them; this one is told them ahead,
/// so that they are seen in time whatever anybody is doing then). It is closed as
/// it is dropped.
///
/// It is of the source's own thread, which holds nothing that anybody waits for:
/// it may take its time.
pub trait VideoSink: Send {
    /// The first of `pictures` is seen, and has been since its time; and each of
    /// the others from its time on until that of the next. That is in place of
    /// all that was told before, which may have had some of them, too, by the same
    /// time or another one. With none, what is seen stays.
    ///
    /// Any other picture is to be let go of soon: its decoder may have only so many
    /// ([`most_held`](crate::VideoDecoder::most_held)).
    fn show(&mut self, pictures: &[(Arc<VideoFrame>, TimeTicks)]);
}

/// Who hears what becomes of a sink's pictures. Called on any thread, but not by
/// what the source calls.
pub trait VideoSource: Send + Sync {
    fn event(&self, event: VideoEvent);
}

/// What becomes of a sink's pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoEvent {
    /// It has none of them any more, not even the one that is seen: they are told
    /// again. Or it was told one that was only on the GPU and is gone: those are
    /// decoded again.
    Lost,
    /// Whether anybody sees them now: they are on the screen, or not. They aren't
    /// till it says so.
    Visible(bool),
    /// The one with this [`number`](VideoFrame::number) is on the screen. If it says so
    /// of a later one first, nobody has seen it.
    Shown(u32),
}
