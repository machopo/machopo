//! Sound that may change midway as sound that doesn't (Chromium's
//! `media::AudioBufferConverter`): two channels, at one rate.

use std::collections::VecDeque;
use std::sync::Arc;

use media_base::{Resampler, SincKernel, to_stereo};
use protocol::audio::AudioFormat;

use crate::audio::AudioBuffer;
use crate::packet_times::scale;

pub(crate) struct AudioConverter {
    /// What comes, and at which rate it leaves.
    from: AudioFormat,
    rate: u32,
    resampler: Resampler,
    /// Where the last that came ends, in its own frames, if what follows that goes on
    /// after it.
    end: Option<u64>,
    /// Where the last that left ends; none if what comes is from elsewhere.
    next: Option<u64>,
    ready: VecDeque<AudioBuffer>,
}

/// From a rate to another, neither of which is 0.
fn resampler(from: u32, to: u32) -> Resampler {
    let kernel = (from != to).then(|| Arc::new(SincKernel::new(from, to)));
    Resampler::new(from, to, kernel)
}

impl AudioConverter {
    pub(crate) fn new(from: AudioFormat, rate: u32) -> Self {
        Self {
            from,
            rate,
            resampler: resampler(from.sample_rate, rate),
            end: None,
            next: None,
            ready: VecDeque::new(),
        }
    }

    /// What comes next is that.
    pub(crate) fn set_input(&mut self, from: AudioFormat) {
        self.finish();
        if from.sample_rate != self.from.sample_rate {
            self.resampler = resampler(from.sample_rate, self.rate);
        }
        self.from = from;
    }

    pub(crate) fn send(&mut self, buffer: &AudioBuffer) {
        if self.end != Some(buffer.start) {
            self.finish();
            // What it goes on after may not end at a whole frame of its own.
            let said = scale(buffer.start, self.rate, self.from.sample_rate);
            let frame = scale(1, self.rate, self.from.sample_rate).saturating_add(1);
            let is_near = |next: &u64| next.abs_diff(said) <= frame;
            self.next = self.next.filter(is_near).or(Some(said));
        }
        let channels = self.from.channels;
        let frames = to_stereo(&buffer.samples, channels, |sample| sample);
        self.resampler.push(frames);
        let count = buffer.samples.len().checked_div(channels.into());
        let count = count.unwrap_or(0) as u64;
        self.end = Some(buffer.start.saturating_add(count));
        self.take();
    }

    /// What there is, a bit less than what came: the last of it waits for what follows.
    pub(crate) fn receive(&mut self) -> Option<AudioBuffer> {
        self.ready.pop_front()
    }

    /// Nothing follows what came: whether there is anything left of it.
    pub(crate) fn finish(&mut self) -> bool {
        if self.end.take().is_some() {
            self.resampler.finish();
            self.take();
            self.resampler.clear();
        }
        !self.ready.is_empty()
    }

    /// What comes next is from elsewhere.
    pub(crate) fn reset(&mut self) {
        self.resampler.clear();
        self.ready.clear();
        (self.end, self.next) = (None, None);
    }

    fn take(&mut self) {
        let frames = std::iter::from_fn(|| self.resampler.next_frame());
        let samples: Vec<_> = frames.flatten().collect();
        if samples.is_empty() {
            return;
        }
        let start = self.next.unwrap_or(0);
        self.next = Some(start.saturating_add(samples.len() as u64 / 2));
        self.ready.push_back(AudioBuffer { start, samples });
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    fn format(sample_rate: u32, channels: u8) -> AudioFormat {
        AudioFormat {
            sample_rate,
            channels,
        }
    }

    /// `frames` of a tone from frame `start` on, the same on all channels.
    fn tone(of: AudioFormat, start: u64, frames: usize) -> AudioBuffer {
        let samples = (start..).take(frames).flat_map(|frame| {
            let time = frame as f64 / f64::from(of.sample_rate);
            let sample = (time * 440.0 * TAU).sin() as f32 / 2.0;
            std::iter::repeat_n(sample, of.channels.into())
        });
        AudioBuffer {
            start,
            samples: samples.collect(),
        }
    }

    /// What there is by now: where each starts, and how many frames it has.
    fn rest(converter: &mut AudioConverter) -> Vec<(u64, u64)> {
        let all = std::iter::from_fn(|| converter.receive());
        all.map(|buffer| (buffer.start, buffer.samples.len() as u64 / 2))
            .collect()
    }

    #[test]
    fn what_is_as_it_leaves_is_not_changed() {
        let own = format(44_100, 2);
        let mut converter = AudioConverter::new(own, 44_100);
        for start in [700, 1_700, 50_000] {
            let buffer = tone(own, start, 1_000);
            converter.send(&buffer);
            // Nothing of it waits.
            assert_eq!(converter.receive(), Some(buffer));
            assert_eq!(converter.receive(), None);
        }
        assert!(!converter.finish());
        assert!(!converter.finish());
    }

    /// A tone is where it was, whatever it came as and in however many pieces.
    #[test]
    fn it_is_heard_when_it_was() {
        let to = format(48_000, 2);
        for own in [format(22_050, 1), format(44_100, 2), format(96_000, 2)] {
            for piece in [100, 1_024, 5_000] {
                let mut converter = AudioConverter::new(own, 48_000);
                let (from, len) = (own.sample_rate as usize / 2, own.sample_rate as usize / 10);
                let mut buffers = Vec::new();
                for at in (0..len).step_by(piece) {
                    let count = piece.min(len - at);
                    converter.send(&tone(own, (from + at) as u64, count));
                    buffers.extend(std::iter::from_fn(|| converter.receive()));
                }
                let there: usize = buffers.iter().map(|one| one.samples.len() / 2).sum();
                assert!((4_700..4_800).contains(&there), "{there}");
                assert!(converter.finish());
                buffers.extend(std::iter::from_fn(|| converter.receive()));
                let mut end = 24_000;
                let mut all = Vec::new();
                for buffer in buffers {
                    assert_eq!(buffer.start, end);
                    end += buffer.samples.len() as u64 / 2;
                    all.extend(buffer.samples);
                }
                assert_eq!(end, 28_800);
                // Before and after it is silence.
                let expected = tone(to, 24_000, 4_800).samples;
                let mut both = all.iter().zip(&expected).skip(200).take(9_200);
                assert!(both.all(|(one, other)| (one - other).abs() < 0.001));
            }
        }
    }

    #[test]
    fn what_changes_goes_on_where_the_other_ended() {
        let mut converter = AudioConverter::new(format(48_000, 1), 48_000);
        converter.send(&tone(format(48_000, 1), 0, 4_800));
        assert_eq!(rest(&mut converter), [(0, 4_800)]);
        // By its own clock that may not be at a whole frame. What is further from it is
        // elsewhere, though it may be before it.
        for (start, begins) in [(4_409, 4_800), (4_411, 4_800), (4_413, 4_803), (0, 0)] {
            let mut converter = AudioConverter::new(format(48_000, 1), 48_000);
            converter.send(&tone(format(48_000, 1), 0, 4_800));
            let own = format(44_100, 2);
            converter.set_input(own);
            converter.send(&tone(own, start, 4_410));
            assert!(converter.finish());
            let found = rest(&mut converter);
            assert_eq!(found[1].0, begins, "{start}");
            let last = found.last().unwrap();
            assert_eq!(last.0 + last.1, begins + 4_800);
        }
        // What waited of the one before is there, too.
        let own = format(24_000, 1);
        converter.set_input(own);
        converter.send(&tone(own, 2_400, 2_400));
        let there = rest(&mut converter);
        assert!(there[0].1 < 4_800);
        converter.set_input(format(48_000, 2));
        let left = rest(&mut converter);
        assert_eq!((there[0].0, there[0].1 + left[0].1), (4_800, 4_800));
        converter.send(&tone(format(48_000, 2), 9_600, 10));
        assert_eq!(rest(&mut converter), [(9_600, 10)]);
    }

    /// Before what is missing all is heard of what was there.
    #[test]
    fn what_is_missing_is_missing() {
        let own = format(24_000, 1);
        let mut converter = AudioConverter::new(own, 48_000);
        converter.send(&tone(own, 0, 2_400));
        converter.send(&tone(own, 24_000, 2_400));
        converter.finish();
        let found = rest(&mut converter);
        let ends = found.iter().map(|(start, frames)| start + frames);
        assert!(ends.eq([found[0].1, 4_800, 48_000 + found[2].1, 52_800]));
        assert_eq!(found[2].0, 48_000);
    }

    #[test]
    fn of_elsewhere_it_has_nothing() {
        let own = format(24_000, 1);
        let mut converter = AudioConverter::new(own, 48_000);
        converter.send(&tone(own, 0, 2_400));
        converter.reset();
        assert!(!converter.finish());
        // It isn't thought to go on after what was before, however near that is.
        for start in [2_400, 2_401] {
            for is_finished in [false, true] {
                converter.send(&tone(own, 0, 2_400));
                assert!(!is_finished || converter.finish());
                converter.reset();
                converter.send(&tone(own, start, 2_400));
                assert_eq!(rest(&mut converter)[0].0, start * 2);
                converter.reset();
            }
        }
        converter.send(&tone(own, 2_500, 2_400));
        let first = converter.receive().unwrap();
        assert_eq!(first.start, 5_000);
        let expected = tone(format(48_000, 2), 5_000, 100).samples;
        let both = first.samples.iter().zip(&expected).skip(100);
        assert!(
            both.take(100)
                .all(|(one, other)| (one - other).abs() < 0.001)
        );
    }
}
