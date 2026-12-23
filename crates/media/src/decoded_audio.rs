//! Sound that is decoded, and waits to be played (Chromium's
//! `media::AudioBufferQueue`).

use std::collections::VecDeque;

/// The frames of a track from one on, as far as they are decoded.
pub(crate) struct DecodedAudio {
    channels: usize,
    start: u64,
    /// The channels' samples, frame by frame.
    samples: VecDeque<f32>,
}

impl DecodedAudio {
    /// None yet, from the track's start on.
    pub(crate) fn new(channels: u8) -> Self {
        Self {
            channels: usize::from(channels.max(1)),
            start: 0,
            samples: VecDeque::new(),
        }
    }

    /// None any more: what is decoded next is from `frame` on.
    pub(crate) fn restart(&mut self, frame: u64) {
        self.samples.clear();
        self.start = frame;
    }

    /// The first frame that isn't decoded.
    pub(crate) fn end(&self) -> u64 {
        let frames = self.samples.len().checked_div(self.channels).unwrap_or(0);
        self.start.saturating_add(frames as u64)
    }

    pub(crate) fn push(&mut self, samples: Vec<f32>) {
        self.samples.extend(samples);
    }

    /// How many samples there are before `frame`, of those that are here.
    fn before(&self, frame: u64) -> usize {
        let frames = usize::try_from(frame.saturating_sub(self.start)).unwrap_or(usize::MAX);
        frames.saturating_mul(self.channels).min(self.samples.len())
    }

    /// Those before `frame` aren't played any more.
    pub(crate) fn forget_before(&mut self, frame: u64) {
        let end = self.end();
        self.samples.drain(..self.before(frame));
        self.start = frame.clamp(self.start, end);
    }

    /// Those from `frame` on aren't there any more.
    pub(crate) fn forget_from(&mut self, frame: u64) {
        self.samples.truncate(self.before(frame));
    }

    /// Adds the frames from `from` up to `to` to `samples`.
    pub(crate) fn copy(&self, from: u64, to: u64, samples: &mut Vec<f32>) {
        let (from, to) = (self.before(from), self.before(to));
        samples.extend(self.samples.range(from.min(to)..to));
    }
}

#[cfg(test)]
mod tests {
    use super::DecodedAudio;

    fn copied(audio: &DecodedAudio, from: u64, to: u64) -> Vec<f32> {
        let mut samples = Vec::new();
        audio.copy(from, to, &mut samples);
        samples
    }

    #[test]
    fn frames_keep_their_number() {
        let mut audio = DecodedAudio::new(2);
        assert_eq!(audio.end(), 0);
        audio.push(vec![0.0, 0.5, 1.0, 1.5]);
        audio.push(vec![2.0, 2.5]);
        assert_eq!(audio.end(), 3);
        assert_eq!(copied(&audio, 1, 3), [1.0, 1.5, 2.0, 2.5]);
        audio.forget_before(1);
        assert_eq!(audio.end(), 3);
        assert_eq!(copied(&audio, 1, 2), [1.0, 1.5]);
        assert_eq!(copied(&audio, 2, 9), [2.0, 2.5]);
        // It has gone already.
        audio.forget_before(0);
        assert_eq!(copied(&audio, 1, 2), [1.0, 1.5]);
        // There is nothing past the end to forget.
        audio.forget_before(9);
        assert_eq!(audio.end(), 3);
        audio.push(vec![3.0, 3.5]);
        assert_eq!(audio.end(), 4);
        assert_eq!(copied(&audio, 3, 4), [3.0, 3.5]);
        audio.forget_from(4);
        assert_eq!(audio.end(), 4);
        audio.forget_from(3);
        assert_eq!(audio.end(), 3);
        // Back again.
        audio.restart(1);
        assert_eq!(audio.end(), 1);
        audio.push(vec![1.0, 1.5]);
        assert_eq!(copied(&audio, 0, 4), [1.0, 1.5]);
    }
}
