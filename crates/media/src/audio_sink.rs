//! Where sound goes: what plays a file has these of whoever has a way out for
//! sound.

use std::sync::Arc;

use ipc::TimeTicks;
use protocol::audio::{AudioFormat, StopReason};

/// Makes the sinks that sound goes to.
pub trait AudioSinkFactory: Send + Sync {
    /// One for what `source` has, paused, at full volume. None if there are
    /// too many, or of a format there is none for.
    fn create(
        &self,
        format: AudioFormat,
        source: Arc<dyn AudioSource>,
    ) -> Option<Arc<dyn AudioSink>>;
}

/// A way out for the sound of one source (Chromium's
/// `media::AudioRendererSink`), which is closed as it is dropped.
pub trait AudioSink: Send + Sync {
    /// Its sound comes out from now on, as soon as there is some. False if
    /// nobody will hear it, as after [`AudioEvent::NoRoom`].
    #[must_use = "nobody may hear it"]
    fn play(&self) -> bool;

    fn pause(&self);

    /// What the source renders next is from elsewhere: what it rendered and
    /// hasn't come out never does, and the new sound fades in. Returns how many
    /// flushes there have been, by which it knows what events are of that.
    /// [`ready`](Self::ready) has what was asked for before it answered.
    #[must_use = "events of an earlier flush are of the sound from before"]
    fn flush(&self) -> u32;

    /// Between 0 and 1.
    fn set_volume(&self, volume: f32);

    /// The source has sound where it had [none yet](Rendered::NotYet), or it
    /// was flushed. Renders, if it is waited for, on this thread: not to be
    /// called with a lock held that the source takes.
    fn ready(&self);
}

/// Where a sink's sound comes from, and who hears what becomes of it
/// (Chromium's `media::AudioRendererSink::RenderCallback`).
///
/// Called on a thread that has the sound of all of them to see to, or on the
/// one that calls [`AudioSink::ready`], and never with a lock of the sink's
/// held: a source may keep a lock of its own as it calls its sink (all but
/// `ready`), which is how what it does and what the sink does are one step to
/// whoever renders.
pub trait AudioSource: Send + Sync {
    /// Adds the next `frames` frames to `samples`, which is empty: the
    /// channels' samples, frame by frame. Soon: the sound of every other source
    /// waits. It is for the sound since `flushes` flushes; if there have been
    /// more by now, nobody wants it any more, and nothing is to be taken
    /// ([`Rendered::NotYet`]).
    fn render(&self, flushes: u32, frames: u32, samples: &mut Vec<f32>) -> Rendered;

    fn event(&self, event: AudioEvent);
}

/// What a source had to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rendered {
    /// All that was asked for.
    All,
    /// The rest of its sound, which may be less, or none.
    Last,
    /// Not that many yet: nothing was taken. [`AudioSink::ready`] says when to
    /// ask again.
    NotYet,
}

/// What becomes of a sink's sound. A moment of it is a frame, counted from a
/// flush: `flushes` is what [`AudioSink::flush`] returned then (0 before any),
/// and if that isn't the last one, the event is of the sound from before, and
/// nothing to the source any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioEvent {
    /// It comes out, `frame` at `at` and the others after it at its rate, until
    /// `Stopped`; again, whenever that has turned out to be another time.
    Playing {
        flushes: u32,
        frame: u64,
        at: TimeTicks,
    },
    /// `frame` is the first that doesn't come out, at `at`.
    Stopped {
        flushes: u32,
        frame: u64,
        at: TimeTicks,
        reason: StopReason,
    },
    /// It is heard by nobody, though it plays: its time goes on by another
    /// clock, until `Room` or a pause.
    NoRoom,
    /// It is heard from now on: a flush has it go on from where it is by now.
    Room,
}
