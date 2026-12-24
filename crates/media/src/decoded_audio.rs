//! Sound that is decoded, and waits to be played (Chromium's
//! `media::AudioBufferQueue`).

use std::collections::VecDeque;

/// Far below what can be heard, and as far above where products of samples get
/// so small that a processor takes many times as long for them.
const INAUDIBLE: f32 = 1e-15;

/// The frames of a track from one on, as far as they are decoded.
pub(crate) struct DecodedAudio {
    /// None, if there is only something to be seen: its time goes on all the
    /// same.
    channels: usize,
    start: u64,
    end: u64,
    /// The channels' samples, frame by frame.
    samples: VecDeque<f32>,
}

impl DecodedAudio {
    /// None yet, from the track's start on.
    pub(crate) fn new(channels: u8) -> Self {
        Self {
            channels: usize::from(channels),
            start: 0,
            end: 0,
            samples: VecDeque::new(),
        }
    }

    /// None any more: what is decoded next is from `frame` on.
    pub(crate) fn restart(&mut self, frame: u64) {
        self.samples.clear();
        (self.start, self.end) = (frame, frame);
    }

    /// The first frame that isn't decoded.
    pub(crate) fn end(&self) -> u64 {
        self.end
    }

    pub(crate) fn push(&mut self, samples: Vec<f32>) {
        let frames = samples.len().checked_div(self.channels).unwrap_or(0);
        self.end = self.end.saturating_add(frames as u64);
        self.samples.extend(samples);
    }

    /// So many frames of silence follow.
    pub(crate) fn push_silence(&mut self, frames: u64) {
        self.end = self.end.saturating_add(frames);
        let samples = self.samples_in(frames);
        self.samples.extend(std::iter::repeat_n(0.0, samples));
    }

    /// How many samples `frames` have.
    fn samples_in(&self, frames: u64) -> usize {
        let frames = usize::try_from(frames).unwrap_or(usize::MAX);
        frames.saturating_mul(self.channels)
    }

    /// How many samples there are before `frame`, of those that are here.
    fn before(&self, frame: u64) -> usize {
        self.samples_in(frame.saturating_sub(self.start))
            .min(self.samples.len())
    }

    /// Those before `frame` aren't played any more.
    pub(crate) fn forget_before(&mut self, frame: u64) {
        self.samples.drain(..self.before(frame));
        self.start = frame.clamp(self.start, self.end);
    }

    /// Those from `frame` on aren't there any more.
    pub(crate) fn forget_from(&mut self, frame: u64) {
        self.samples.truncate(self.before(frame));
        self.end = frame.clamp(self.start, self.end);
    }

    /// Adds the frames from `from` up to `to` to `samples`.
    pub(crate) fn copy(&self, from: u64, to: u64, samples: &mut Vec<f32>) {
        let (from, to) = (self.before(from), self.before(to));
        samples.extend(self.samples.range(from.min(to)..to));
    }

    /// `count` frames from `from` on, channel by channel, silence where there
    /// are none; `frames` is for it to work with.
    pub(crate) fn read(
        &self,
        from: i64,
        count: usize,
        frames: &mut Vec<f32>,
        channels: &mut Vec<Vec<f32>>,
    ) {
        frames.clear();
        let before = usize::try_from(from.saturating_sub_unsigned(self.start).saturating_neg());
        let before = before.unwrap_or(0).min(count);
        frames.resize(before.saturating_mul(self.channels), 0.0);
        let to = from.saturating_add_unsigned(count as u64);
        self.copy(from.max(0).unsigned_abs(), to.max(0).unsigned_abs(), frames);
        frames.resize(count.saturating_mul(self.channels), 0.0);
        channels.resize_with(self.channels, Vec::new);
        for (channel, samples) in channels.iter_mut().enumerate() {
            samples.clear();
            samples.extend(
                frames
                    .chunks_exact(self.channels.max(1))
                    .filter_map(|frame| frame.get(channel))
                    .map(|sample| {
                        if sample.abs() < INAUDIBLE {
                            0.0
                        } else {
                            *sample
                        }
                    }),
            );
        }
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
    fn what_is_not_there_is_silence() {
        let mut audio = DecodedAudio::new(2);
        audio.restart(2);
        audio.push(vec![2.0, 2.5, 3.0, 3.5, 4.0, 4.5]);
        let (mut frames, mut channels) = (vec![9.0], vec![vec![9.0]; 3]);
        let mut read = |from, count| {
            audio.read(from, count, &mut frames, &mut channels);
            channels.clone()
        };
        assert_eq!(read(3, 2), [[3.0, 4.0], [3.5, 4.5]]);
        assert_eq!(
            read(-1, 5),
            [[0.0, 0.0, 0.0, 2.0, 3.0], [0.0, 0.0, 0.0, 2.5, 3.5]]
        );
        assert_eq!(read(4, 3), [[4.0, 0.0, 0.0], [4.5, 0.0, 0.0]]);
        // All of it is before, or after.
        for from in [-9, i64::MIN, 0, 5, i64::MAX] {
            assert_eq!(read(from, 2), [[0.0; 2]; 2], "{from}");
        }
        // What takes a processor long is as good as nothing.
        audio.push(vec![1e-40, -1e-16]);
        audio.push(vec![1e-14, -1e-14]);
        audio.read(5, 2, &mut frames, &mut channels);
        assert_eq!(channels, [[0.0, 1e-14], [0.0, -1e-14]]);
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
        audio.push_silence(2);
        audio.push(vec![4.0, 4.5]);
        assert_eq!(audio.end(), 5);
        assert_eq!(
            copied(&audio, 1, 5),
            [1.0, 1.5, 0.0, 0.0, 0.0, 0.0, 4.0, 4.5]
        );
    }

    #[test]
    fn what_has_no_sound_has_frames_all_the_same() {
        let mut audio = DecodedAudio::new(0);
        audio.push_silence(u64::MAX / 2);
        assert_eq!(audio.end(), u64::MAX / 2);
        audio.restart(5);
        audio.push_silence(10);
        audio.forget_before(8);
        audio.forget_from(12);
        assert_eq!((audio.start, audio.end()), (8, 12));
        audio.forget_from(7);
        assert_eq!(audio.end(), 8);
        assert!(copied(&audio, 0, 20).is_empty());
        let mut channels = Vec::new();
        audio.read(8, 2, &mut Vec::new(), &mut channels);
        assert!(channels.is_empty());
    }
}
