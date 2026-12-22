//! What the mixed sound comes out of.

use std::time::Duration;

use ipc::TimeTicks;

use crate::StereoFrame;
use crate::output_stream::{after, duration_of, frames_in};

/// How much sound a device is given ahead of time: how late the thread that
/// mixes may be before it is heard.
const AHEAD: Duration = Duration::from_millis(40);

/// A sound output (Chromium's `media::AudioOutputStream`). It takes sound
/// ahead of time, and plays it by a clock of its own.
pub trait AudioDevice {
    /// The rate it plays at, not 0.
    fn sample_rate(&self) -> u32;

    /// Has it play what it is given from now on.
    fn start(&mut self, now: TimeTicks);

    /// Has it play no more; what it still has is dropped.
    fn stop(&mut self);

    /// How many more frames it takes now.
    fn room(&mut self, now: TimeTicks) -> usize;

    /// When the next frame it is given will be heard.
    fn next_heard(&self) -> TimeTicks;

    fn write(&mut self, frames: &[StereoFrame]);
}

/// A device that nobody hears, for where there is none, and for tests: it
/// takes sound as fast as time goes (Chromium's
/// `media::FakeAudioOutputStream`).
pub struct FakeAudioDevice<Listener> {
    sample_rate: u32,
    /// When the first frame was heard, had it played without a break, and
    /// how many it was given since.
    started: TimeTicks,
    given: u64,
    /// Sees what is played.
    listener: Listener,
}

impl<Listener: FnMut(&[StereoFrame])> FakeAudioDevice<Listener> {
    /// `listener` is given all it plays.
    pub fn new(sample_rate: u32, listener: Listener) -> Self {
        Self {
            sample_rate,
            started: TimeTicks::now(),
            given: 0,
            listener,
        }
    }
}

impl<Listener: FnMut(&[StereoFrame])> AudioDevice for FakeAudioDevice<Listener> {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn start(&mut self, now: TimeTicks) {
        self.started = now;
        self.given = 0;
    }

    fn stop(&mut self) {}

    fn room(&mut self, now: TimeTicks) -> usize {
        let ahead = frames_in(AHEAD, self.sample_rate);
        let heard = frames_in(now.saturating_since(self.started), self.sample_rate) as u64;
        let Some(has) = self.given.checked_sub(heard) else {
            // It ran out, and has been silent since: what comes is heard now.
            self.start(now);
            return ahead;
        };
        ahead.saturating_sub(usize::try_from(has).unwrap_or(usize::MAX))
    }

    fn next_heard(&self) -> TimeTicks {
        after(self.started, duration_of(self.given, self.sample_rate))
    }

    fn write(&mut self, frames: &[StereoFrame]) {
        self.given = self.given.saturating_add(frames.len() as u64);
        (self.listener)(frames);
    }
}
