//! What the mixed sound comes out of.

use std::time::Duration;

use ipc::TimeTicks;

use crate::StereoFrame;
use crate::output_stream::{after, duration_of, frames_in};

/// How much sound a device is given ahead of what it takes at once: how late
/// the thread that mixes may be, with the block it mixes, before it is heard.
pub(crate) const AHEAD: Duration = Duration::from_millis(40);

/// Opens the device sound comes out of (Chromium's `media::AudioManager`).
pub trait AudioManager {
    /// The one that is the system's default now; none if there is none, or
    /// it can't be opened. It may take a while.
    fn open_output(&mut self, now: TimeTicks) -> Option<Box<dyn AudioDevice>>;
}

/// An open sound output (Chromium's `media::AudioOutputStream`). It plays by
/// a clock of its own what it is given ahead of time, and silence when it has
/// nothing, until it is dropped.
pub trait AudioDevice {
    /// The rate it plays at, not 0.
    fn sample_rate(&self) -> u32;

    /// Whether nothing more will be heard of it, and it is to be opened
    /// again.
    fn is_lost(&self, now: TimeTicks) -> bool;

    /// How many more frames it takes now.
    fn room(&mut self, now: TimeTicks) -> usize;

    /// When the next frame it is given will be heard, if it takes any now.
    fn next_heard(&self) -> TimeTicks;

    fn write(&mut self, frames: &[StereoFrame]);
}

/// A device that nobody hears, for where there is none, and for tests: it
/// takes sound as fast as time goes (Chromium's
/// `media::FakeAudioOutputStream`).
pub(crate) struct FakeAudioDevice<Listener> {
    sample_rate: u32,
    /// When the first frame was heard, had it played without a break, and
    /// how many it was given since.
    started: TimeTicks,
    given: u64,
    /// Is given all it plays.
    listener: Listener,
}

impl<Listener: FnMut(&[StereoFrame])> FakeAudioDevice<Listener> {
    pub(crate) fn new(sample_rate: u32, now: TimeTicks, listener: Listener) -> Self {
        Self {
            sample_rate,
            started: now,
            given: 0,
            listener,
        }
    }
}

impl<Listener: FnMut(&[StereoFrame])> AudioDevice for FakeAudioDevice<Listener> {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn is_lost(&self, _now: TimeTicks) -> bool {
        false
    }

    fn room(&mut self, now: TimeTicks) -> usize {
        let ahead = frames_in(AHEAD, self.sample_rate);
        let heard = frames_in(now.saturating_since(self.started), self.sample_rate) as u64;
        let Some(has) = self.given.checked_sub(heard) else {
            // It ran out, and has been silent since: what comes is heard now.
            self.started = now;
            self.given = 0;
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

/// Opens devices that nobody hears.
pub struct FakeAudioManager<Listener> {
    sample_rate: u32,
    listener: Listener,
}

impl<Listener: FnMut(&[StereoFrame]) + Clone + 'static> FakeAudioManager<Listener> {
    /// `listener` is given all they play.
    pub fn new(sample_rate: u32, listener: Listener) -> Self {
        Self {
            sample_rate,
            listener,
        }
    }
}

impl<Listener: FnMut(&[StereoFrame]) + Clone + 'static> AudioManager
    for FakeAudioManager<Listener>
{
    fn open_output(&mut self, now: TimeTicks) -> Option<Box<dyn AudioDevice>> {
        let listener = self.listener.clone();
        Some(Box::new(FakeAudioDevice::new(
            self.sample_rate,
            now,
            listener,
        )))
    }
}
