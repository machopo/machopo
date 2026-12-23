//! What is decoded, at another speed (Chromium's
//! `media::AudioRendererAlgorithm`).
//!
//! At its own speed it goes through as it is. At another, with its pitch
//! kept, it is put together of blocks of 20 ms, each half over the last: each
//! from where the track is by then, or up to 15 ms from there, wherever what
//! is there goes on best from the last (WSOLA, "waveform similarity
//! overlap-add", as in Chromium's `media/filters/wsola_internals.cc`).
//! Without, it is resampled: a tape that runs at another speed.

use std::sync::Arc;
use std::time::Duration;

use base::numerics::{clamp_ceil, clamp_floor, clamp_round, f32_from_f64, saturated_cast};
use media_base::SincKernel;
use protocol::audio::AudioFormat;

use crate::audio_clock::{AudioTimeline, frames};
use crate::decoded_audio::DecodedAudio;

/// How long half a block is: a whole one has a few turns of the lowest tone
/// there is in a voice.
const HALF: Duration = Duration::from_millis(10);

/// How far apart the first and the last place are that a block is looked for
/// at.
const SEARCH: Duration = Duration::from_millis(30);

/// A block isn't taken from so close to where the last was: that would be
/// heard as an echo of it, as a buzz.
const TOO_CLOSE: u64 = 80;

/// Every so many places are looked at first, and then those around the best.
const STRIDE: usize = 5;

/// A kernel is for speeds up to a multiple of a `1 / KERNELS`th: one that is
/// changed a little again and again keeps its.
const KERNELS: u32 = 16;

pub(crate) struct AudioRendererAlgorithm {
    channels: usize,
    /// The frames of a block, an even number, and of half of one.
    block: usize,
    half: usize,
    /// At how many places a block is looked for.
    places: usize,
    /// How much there is of a block at each of its frames, once there is one:
    /// one's second half falls as the next one's first rises.
    window: Vec<f32>,

    playback_rate: f64,
    /// None if its pitch is kept.
    kernel: Option<Arc<SincKernel>>,

    /// Where in the track what comes next is, in frames.
    position: f64,
    stretch: Option<Stretch>,
    /// What is worked with, kept for the next time.
    scratch: Scratch,
}

/// While it is put together of blocks, and until it goes through again.
struct Stretch {
    /// The frame that would come after the first half of the last block, if it
    /// went on as it is in the track.
    target: i64,
    /// The last block's second half, channel by channel.
    tail: Vec<Vec<f32>>,
    /// What is done, frame by frame, each `speed` further in the track, and how
    /// much of it has been given.
    done: Vec<f32>,
    given: usize,
    speed: f64,
    /// It ends once that is given.
    over: bool,
}

#[derive(Default)]
struct Scratch {
    frames: Vec<f32>,
    target: Vec<Vec<f32>>,
    search: Vec<Vec<f32>>,
}

/// What it does with the track.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Through,
    Stretch,
    Resample,
}

impl AudioRendererAlgorithm {
    /// For a track of `format`, from its start.
    pub(crate) fn new(format: AudioFormat) -> Self {
        let in_track = |duration: Duration| {
            clamp_floor(duration.as_secs_f64() * f64::from(format.sample_rate))
        };
        let half: usize = in_track(HALF);
        Self {
            channels: usize::from(format.channels.max(1)),
            block: half.saturating_mul(2),
            half,
            places: in_track(SEARCH),
            window: Vec::new(),
            playback_rate: 1.0,
            kernel: None,
            position: 0.0,
            stretch: None,
            scratch: Scratch::default(),
        }
    }

    /// It is for a track of `format` from now on, from its start.
    pub(crate) fn set_format(&mut self, format: AudioFormat) {
        let speed = (self.playback_rate, self.kernel.take());
        *self = Self::new(format);
        self.set_speed(speed.0, speed.1);
    }

    /// The kernel it takes to run at `playback_rate` without its pitch kept,
    /// if it isn't the one it has: some work, for whoever isn't in a hurry.
    pub(crate) fn kernel_for(
        current: Option<Arc<SincKernel>>,
        playback_rate: f64,
    ) -> Arc<SincKernel> {
        let speed = clamp_ceil(playback_rate * f64::from(KERNELS));
        current
            .filter(|kernel| kernel.is_for(speed, KERNELS))
            .unwrap_or_else(|| Arc::new(SincKernel::new(speed, KERNELS)))
    }

    pub(crate) fn kernel(&self) -> Option<Arc<SincKernel>> {
        self.kernel.clone()
    }

    /// `playback_rate`, above 0, from now on, but for up to 10 ms that are
    /// done by now: with its pitch kept, or resampled with `kernel`.
    pub(crate) fn set_speed(&mut self, playback_rate: f64, kernel: Option<Arc<SincKernel>>) {
        self.playback_rate = playback_rate;
        self.kernel = kernel;
    }

    pub(crate) fn playback_rate(&self) -> f64 {
        self.playback_rate
    }

    /// Where in the track what comes next is, in frames.
    pub(crate) fn position(&self) -> f64 {
        self.position
    }

    /// The first frame that is still needed of the track.
    pub(crate) fn needs_from(&self) -> u64 {
        let before = match self.mode() {
            Mode::Through => 0,
            Mode::Resample => self.kernel.as_ref().map_or(0, |kernel| kernel.taps() / 2),
            Mode::Stretch => self.block.saturating_add(self.places),
        };
        clamp_floor(self.position - frames(before as u64))
    }

    /// What comes next is from `frame` on, whatever that has been.
    pub(crate) fn restart(&mut self, frame: u64) {
        self.position = frames(frame);
        self.stretch = None;
    }

    fn mode(&self) -> Mode {
        // So close to its own speed that a block is a frame longer or shorter
        // at most: it isn't worth it.
        let is_own = (self.playback_rate - 1.0).abs() * frames(self.block as u64) < 1.0;
        if self.kernel.is_none() && !is_own {
            Mode::Stretch
        } else if self.kernel.is_some() && self.playback_rate != 1.0 {
            Mode::Resample
        } else {
            Mode::Through
        }
    }

    /// Up to where the track has to be decoded for `count` more frames.
    fn needs_to(&self, count: usize) -> f64 {
        let half = frames(self.half as u64);
        let around = frames(self.block.saturating_add(self.places) as u64);
        let mode = self.mode();
        let mut speed = if mode == Mode::Through {
            1.0
        } else {
            self.playback_rate
        };
        let mut after = 0.0;
        if mode == Mode::Stretch || self.stretch.is_some() {
            after += around + half * speed;
        }
        if let Some(stretch) = &self.stretch {
            speed = speed.max(stretch.speed).max(1.0);
        }
        if mode == Mode::Resample {
            after += frames(self.kernel.as_ref().map_or(0, |kernel| kernel.taps()) as u64);
        }
        self.position + frames(count as u64) * speed + after
    }

    /// Adds the next `count` frames to `samples`, or as many as there are up
    /// to the track's `end`, and tells `timeline` what they are of it. False,
    /// and nothing is taken, if not enough of the track is decoded.
    pub(crate) fn fill(
        &mut self,
        track: &DecodedAudio,
        end: Option<u64>,
        count: usize,
        timeline: &mut AudioTimeline,
        samples: &mut Vec<f32>,
    ) -> bool {
        if end.is_none() && self.needs_to(count) > frames(track.end()) {
            return false;
        }
        let mut left = count;
        while left > 0 {
            let mode = self.mode();
            let (given, speed) = if self.stretch.is_some() || mode == Mode::Stretch {
                if self.stretch.as_ref().is_none_or(Stretch::is_given) {
                    self.stretch_on(track, end, mode);
                }
                let Some(stretch) = &mut self.stretch else {
                    break;
                };
                let given = stretch.give(
                    most(end, self.position, stretch.speed, left),
                    self.channels,
                    samples,
                );
                (given, stretch.speed)
            } else if mode == Mode::Resample {
                let given = most(end, self.position, self.playback_rate, left);
                self.resample(track, given, samples);
                (given, self.playback_rate)
            } else {
                // It may have been between two frames.
                self.position = self.position.round();
                let given = most(end, self.position, 1.0, left);
                let from = clamp_floor::<u64>(self.position);
                track.copy(from, from.saturating_add(given as u64), samples);
                (given, 1.0)
            };
            if given == 0 {
                break;
            }
            timeline.go_on(self.position, speed, given as u64);
            self.position += frames(given as u64) * speed;
            left = left.saturating_sub(given);
            self.stretch
                .take_if(|stretch| stretch.over && stretch.is_given());
        }
        true
    }

    /// Puts the next block over the last one's second half: in the track where
    /// it is by then, or, for another `mode`, where it goes through from again.
    fn stretch_on(&mut self, track: &DecodedAudio, end: Option<u64>, mode: Mode) {
        let (block, half) = (self.block, self.half);
        if self.window.is_empty() {
            self.window = hann(block);
        }
        let scratch = &mut self.scratch;
        let stretch = self.stretch.get_or_insert_with(|| {
            let target = clamp_round(self.position);
            let mut tail = Vec::new();
            track.read(target, half, &mut scratch.frames, &mut tail);
            Stretch {
                target,
                tail,
                done: Vec::new(),
                given: 0,
                speed: 1.0,
                over: false,
            }
        });
        // The block, at first: what would come after the last one's first half.
        track.read(
            stretch.target,
            block,
            &mut scratch.frames,
            &mut scratch.target,
        );
        if mode == Mode::Stretch {
            stretch.speed = self.playback_rate;
            // Its middle where the track is by then.
            let from = self.position + frames(half as u64) * (stretch.speed - 1.0);
            let first = clamp_round::<i64>(from - frames((self.places / 2) as u64));
            // Not in the silence before the track and after it.
            let len = self.places.saturating_add(block);
            let last = end.map(|end| end.saturating_sub(len as u64));
            let last = last.map_or(i64::MAX, |last| i64::try_from(last).unwrap_or(i64::MAX));
            let first = first.clamp(0, last);
            // If that is near enough, nothing goes on better.
            let place = stretch.target.saturating_sub(first);
            if usize::try_from(place).map_or(true, |place| place >= self.places) {
                track.read(first, len, &mut scratch.frames, &mut scratch.search);
                let last = place.saturating_sub_unsigned(half as u64);
                let best = best_place(&scratch.target, &scratch.search, self.places, last);
                for (block, search) in scratch.target.iter_mut().zip(&scratch.search) {
                    let found = search.iter().skip(best);
                    block
                        .iter_mut()
                        .zip(found)
                        .for_each(|(to, from)| *to = *from);
                }
                stretch.target = first.saturating_add_unsigned(best as u64);
            }
        } else {
            (stretch.speed, stretch.over) = (1.0, true);
            self.position = frames(clamp_floor(stretch.target as f64));
        }
        stretch.target = stretch.target.saturating_add_unsigned(half as u64);
        let (rise, fall) = self.window.split_at(half);
        stretch.given = 0;
        stretch.done.clear();
        stretch.done.resize(half.saturating_mul(self.channels), 0.0);
        for (channel, (tail, block)) in stretch.tail.iter_mut().zip(&scratch.target).enumerate() {
            let done = stretch.done.iter_mut().skip(channel).step_by(self.channels);
            let (now, after) = block.split_at(half);
            for ((((done, tail), now), rise), fall) in
                done.zip(tail.iter()).zip(now).zip(rise).zip(fall)
            {
                *done = tail * fall + now * rise;
            }
            tail.clear();
            tail.extend_from_slice(after);
        }
    }

    /// Adds the next `count` frames, resampled.
    fn resample(&mut self, track: &DecodedAudio, count: usize, samples: &mut Vec<f32>) {
        let Some(kernel) = &self.kernel else {
            return;
        };
        let taps = kernel.taps();
        // The first frame's window begins there: it is in the middle of it.
        let first: i64 = clamp_floor(self.position);
        let first = first
            .saturating_sub_unsigned((taps / 2) as u64)
            .saturating_add(1);
        let ahead = frames(count as u64) * self.playback_rate;
        let len = clamp_ceil::<usize>(ahead)
            .saturating_add(taps)
            .saturating_add(1);
        let Scratch {
            frames: read,
            target: channels,
            ..
        } = &mut self.scratch;
        track.read(first, len, read, channels);
        let before = self.position.floor();
        for n in 0..count {
            let at = self.position + frames(n as u64) * self.playback_rate - before;
            let along = f32_from_f64(at.fract());
            let window = clamp_floor::<usize>(at);
            for channel in channels.iter() {
                let window = channel.iter().as_slice().get(window..).unwrap_or_default();
                let (window, _) = window.as_chunks::<1>();
                let [sample] = kernel.convolve(along, window);
                samples.push(sample);
            }
        }
    }
}

/// How many frames there are at `speed` from `position` to `end`, but no more
/// than `count`.
fn most(end: Option<u64>, position: f64, speed: f64, count: usize) -> usize {
    end.map_or(count, |end| {
        clamp_ceil::<usize>((frames(end) - position) / speed).min(count)
    })
}

impl Stretch {
    fn is_given(&self) -> bool {
        self.given >= self.done.len()
    }

    /// Adds up to `count` of the frames that are done to `samples`, and returns
    /// how many.
    fn give(&mut self, count: usize, channels: usize, samples: &mut Vec<f32>) -> usize {
        let left = self.done.get(self.given..).unwrap_or_default();
        let count = count.saturating_mul(channels).min(left.len());
        samples.extend(left.iter().take(count));
        self.given = self.given.saturating_add(count);
        count.checked_div(channels).unwrap_or(0)
    }
}

/// The window that is `count` long, whose second half added to its first is 1.
fn hann(count: usize) -> Vec<f32> {
    let turn = |n: usize| std::f64::consts::TAU * frames(n as u64) / frames(count as u64);
    (0..count)
        .map(|n| f32_from_f64(0.5 - 0.5 * turn(n).cos()))
        .collect()
}

/// Which of the first `places` frames of `search` the block begins at that is
/// most like `target`, channel by channel; not one of those around `last`.
fn best_place(target: &[Vec<f32>], search: &[Vec<f32>], places: usize, last: i64) -> usize {
    let is_open = |place: usize| saturated_cast::<i64, _>(place).abs_diff(last) > TOO_CLOSE;
    let energies: Vec<(f32, Vec<f32>)> = target
        .iter()
        .zip(search)
        .map(|(target, search)| (dot(target, target), energies(search, target.len(), places)))
        .collect();
    let likeness = |place: usize| -> f32 {
        let channels = target.iter().zip(search).zip(&energies);
        channels
            .map(|((target, search), (energy, there))| {
                let there = there.get(place).copied().unwrap_or(0.0);
                let search = search.get(place..).unwrap_or_default();
                // Of silence it is none.
                dot(target, search) / (energy * there).max(1e-12).sqrt()
            })
            .sum()
    };
    // Some of the places, and then those around the best of them.
    let best_of = |some: &mut dyn Iterator<Item = usize>| {
        some.filter(|place| *place < places && is_open(*place))
            .map(|place| (place, likeness(place)))
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(0, |(place, _)| place)
    };
    let about = best_of(&mut (0..places).step_by(STRIDE));
    best_of(&mut (about.saturating_sub(STRIDE)..=about.saturating_add(STRIDE)))
}

/// The energy of each of the first `places` stretches of `samples` that are
/// `len` long.
fn energies(samples: &[f32], len: usize, places: usize) -> Vec<f32> {
    let square = |sample: &f32| f64::from(*sample) * f64::from(*sample);
    let (first, rest) = samples.split_at(len.min(samples.len()));
    let mut energy: f64 = first.iter().map(square).sum();
    let mut energies = Vec::with_capacity(places);
    energies.push(f32_from_f64(energy));
    // Without the first of them, and with the one after them.
    for (gone, came) in samples.iter().zip(rest).take(places.saturating_sub(1)) {
        energy += square(came) - square(gone);
        energies.push(f32_from_f64(energy));
    }
    energies
}

/// The sum of the products, of as many as both have.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    // Side by side, which the compiler makes vectors of.
    const LANES: usize = 16;
    let mut sums = [0.0f32; LANES];
    let len = a.len().min(b.len());
    let ((a, a_rest), (b, b_rest)) = (a[..len].as_chunks::<LANES>(), b[..len].as_chunks::<LANES>());
    for (a, b) in a.iter().zip(b) {
        for ((sum, a), b) in sums.iter_mut().zip(a).zip(b) {
            *sum += a * b;
        }
    }
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    sums.iter().sum::<f32>() + rest
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    const RATE: u32 = 48_000;

    fn algorithm(channels: u8, sample_rate: u32) -> AudioRendererAlgorithm {
        AudioRendererAlgorithm::new(AudioFormat {
            sample_rate,
            channels,
        })
    }

    fn set(algorithm: &mut AudioRendererAlgorithm, rate: f64, preserves_pitch: bool) {
        let kernel = (!preserves_pitch)
            .then(|| AudioRendererAlgorithm::kernel_for(algorithm.kernel(), rate));
        algorithm.set_speed(rate, kernel);
    }

    /// One channel, `frames` long, of a tone.
    fn tone(frequency: f64, frames: usize) -> DecodedAudio {
        let sample = |n: usize| (n as f64 * frequency * TAU / f64::from(RATE)).sin() as f32 * 0.5;
        track(1, (0..frames).map(sample).collect())
    }

    fn track(channels: u8, samples: Vec<f32>) -> DecodedAudio {
        let mut track = DecodedAudio::new(channels);
        track.push(samples);
        track
    }

    /// All of `track`, `count` frames at a time, and what they are of it.
    fn all(
        algorithm: &mut AudioRendererAlgorithm,
        track: &DecodedAudio,
        count: usize,
    ) -> (Vec<f32>, AudioTimeline) {
        let (mut samples, mut timeline) = (Vec::new(), AudioTimeline::default());
        let end = track.end();
        while algorithm.position() < frames(end) {
            assert!(algorithm.fill(track, Some(end), count, &mut timeline, &mut samples));
        }
        (samples, timeline)
    }

    fn noise(n: u32) -> f32 {
        let n = n.wrapping_mul(0x9e37_79b1);
        let n = (n ^ (n >> 15)).wrapping_mul(0x85eb_ca77);
        (n ^ (n >> 13)) as f32 / u32::MAX as f32 - 0.5
    }

    /// How much stronger `frequency` is than all that isn't it, in dB, in the
    /// weakest tenth of a second of `samples`, of whole ones from the second
    /// to the last but one.
    fn purity(samples: &[f32], frequency: f64) -> f64 {
        let tenth = RATE as usize / 10;
        let pieces = samples.len() / tenth;
        assert!(pieces > 3, "{pieces}");
        (1..pieces - 1)
            .map(|piece| {
                let (mut sin, mut cos, mut all) = (0.0, 0.0, 0.0);
                for (n, sample) in samples[piece * tenth..][..tenth].iter().enumerate() {
                    let (s, c) = (n as f64 * frequency * TAU / f64::from(RATE)).sin_cos();
                    let sample = f64::from(*sample);
                    sin += sample * s;
                    cos += sample * c;
                    all += sample * sample;
                }
                let tone = (sin * sin + cos * cos) * 2.0 / tenth as f64;
                10.0 * (tone / (all - tone).max(1e-9)).log10()
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// The largest step from one sample to the next.
    fn steepest(samples: &[f32]) -> f32 {
        let steps = samples.windows(2).map(|two| (two[1] - two[0]).abs());
        steps.fold(0.0, f32::max)
    }

    #[test]
    fn at_its_own_speed_it_is_as_it_was() {
        let samples: Vec<f32> = (0..9_000).map(|n| n as f32).collect();
        let track = track(3, samples.clone());
        for preserves_pitch in [true, false] {
            // As good as its own.
            for rate in [1.0, 1.000_5] {
                if rate != 1.0 && !preserves_pitch {
                    continue;
                }
                let mut algorithm = algorithm(3, RATE);
                set(&mut algorithm, rate, preserves_pitch);
                let (out, timeline) = all(&mut algorithm, &track, 128);
                assert_eq!(out, samples);
                assert_eq!(timeline.position_at(1_000.0), Some(1_000.0));
            }
        }
    }

    /// A tone is as high as it was, as strong, and so much shorter; what is
    /// heard when is told.
    #[test]
    fn its_pitch_is_kept() {
        let track = tone(440.0, RATE as usize * 4);
        for rate in [0.0625, 0.25, 0.5, 0.9, 1.1, 1.5, 2.0, 4.0, 8.0] {
            let mut algorithm = algorithm(1, RATE);
            set(&mut algorithm, rate, true);
            let (out, timeline) = all(&mut algorithm, &track, 480);
            assert_eq!(out.len(), (frames(track.end()) / rate).ceil() as usize);
            // But the last 50 ms of it, after which there is nothing to go on
            // with.
            let last = out.len() - (2_400.0 / rate) as usize;
            let purity = purity(&out[..last], 440.0);
            assert!(purity > 40.0, "{rate}: {purity} dB");
            let strongest = out.iter().copied().fold(0.0, f32::max);
            assert!((0.49..0.51).contains(&strongest), "{rate}: {strongest}");
            let half = frames(out.len() as u64 / 2);
            let position = timeline.position_at(half).unwrap();
            assert!((position - half * rate).abs() < 1e-3, "{rate}: {position}");
        }
    }

    /// What is heard is from where it says, but for the 15 ms a block may be
    /// away.
    #[test]
    fn a_moment_is_heard_when_it_says() {
        // Louder and louder.
        let long = RATE as usize * 4;
        let samples = (0..long).map(|n| {
            let tone = (n as f64 * 300.0 * TAU / f64::from(RATE)).sin();
            (tone * n as f64 / long as f64) as f32
        });
        let track = track(1, samples.collect());
        for rate in [0.25, 0.7, 1.6, 6.0] {
            let mut algorithm = algorithm(1, RATE);
            set(&mut algorithm, rate, true);
            let (out, timeline) = all(&mut algorithm, &track, 480);
            for piece in 1..9 {
                let at = out.len() * piece / 10;
                // Over some turns of the tone.
                let loudest = out[at - 240..at + 240].iter().copied().fold(0.0, f32::max);
                let from = f64::from(loudest) * long as f64;
                let told = timeline.position_at(at as f64).unwrap();
                let off = (from - told).abs() - 240.0 * rate;
                assert!(off < 720.0 + 160.0, "{rate}: {from}, not {told}");
            }
        }
    }

    /// Its pitch goes with its speed, as a tape's does, and what gets too high
    /// isn't heard.
    #[test]
    fn a_tape_that_runs_faster() {
        for (rate, frequency) in [(0.0625, 6_400.0), (0.5, 440.0), (1.5, 440.0), (16.0, 100.0)] {
            let track = tone(frequency, (f64::from(RATE) * rate) as usize);
            let mut algorithm = algorithm(1, RATE);
            set(&mut algorithm, rate, false);
            let (out, timeline) = all(&mut algorithm, &track, 480);
            assert_eq!(out.len(), RATE as usize);
            let purity = purity(&out, frequency * rate);
            assert!(purity > 80.0, "{rate}: {purity} dB");
            assert_eq!(timeline.position_at(4_800.0), Some(4_800.0 * rate));
        }
        let track = tone(20_000.0, RATE as usize);
        let mut algorithm = algorithm(1, RATE);
        set(&mut algorithm, 2.0, false);
        let (out, _) = all(&mut algorithm, &track, 480);
        let loudest = out[480..out.len() - 480]
            .iter()
            .copied()
            .fold(0.0, f32::max);
        assert!(loudest < 1e-3, "{loudest}");
    }

    /// Blocks that don't go together well go over into each other: from a tone
    /// so low that what is found is at another point of it.
    #[test]
    fn a_block_goes_over_into_the_next() {
        let track = tone(5.0, RATE as usize * 4);
        for rate in [0.25, 4.0] {
            let mut algorithm = algorithm(1, RATE);
            set(&mut algorithm, rate, true);
            let (out, _) = all(&mut algorithm, &track, 480);
            let steepest = steepest(&out);
            assert!(steepest < 2e-3, "{rate}: {steepest}");
        }
    }

    /// From one speed to another nothing is missing, doubled or torn: it goes
    /// on where it was.
    #[test]
    fn the_speed_changes_without_a_click() {
        let long = RATE as usize * 4;
        let track = tone(200.0, long);
        let as_it_is = steepest(&{
            let mut samples = Vec::new();
            track.copy(0, long as u64, &mut samples);
            samples
        });
        let speeds = [
            (1.0, true),
            (1.5, true),
            (1.0, true),
            (0.5, true),
            (2.0, true),
            (1.0, false),
            (0.75, true),
            (0.97, false),
            (1.0, false),
            (1.0, true),
            (1.21, false),
            (1.3, true),
        ];
        let mut algorithm = algorithm(1, RATE);
        let (mut out, mut timeline) = (Vec::new(), AudioTimeline::default());
        // Not at a block's end: 10 ms are 480.
        for count in [1_111, 480, 2_000] {
            for (rate, preserves_pitch) in speeds {
                let before = algorithm.position();
                set(&mut algorithm, rate, preserves_pitch);
                assert_eq!(algorithm.position(), before);
                assert!(algorithm.fill(&track, None, count, &mut timeline, &mut out));
                let gone = algorithm.position() - before;
                // A block of the last speed may be left, and the next begins
                // up to 15 ms from where it would.
                let around = 720.0 + 480.0 * 2.0;
                assert!(
                    (gone - rate * count as f64).abs() < around,
                    "{rate}: {gone}"
                );
                let told = timeline.position_at(out.len() as f64).unwrap();
                let off = (told - algorithm.position()).abs();
                // Or else it is where the next begins.
                assert!(off < 1e-3 || rate == 1.0, "{rate}: {off}");
                if rate == 1.0 && count > 480 {
                    // As it is, once the last speed's block is over.
                    let to = clamp_round::<u64>(algorithm.position());
                    let mut as_it_is = Vec::new();
                    track.copy(to - 100, to, &mut as_it_is);
                    assert_eq!(out[out.len() - 100..], as_it_is);
                }
            }
        }
        // Resampled, a tone gets steeper by as much as it gets higher.
        let steepest = steepest(&out);
        assert!(steepest < as_it_is * 1.35, "{steepest}, not {as_it_is}");
        assert_eq!(out.len(), (1_111 + 480 + 2_000) * speeds.len());
    }

    /// However much is asked for at a time.
    #[test]
    fn pieces_make_what_the_whole_does() {
        let track = track(2, (0..40_000).map(noise).collect());
        for (rate, preserves_pitch) in [(0.6, true), (2.5, true), (0.6, false), (2.5, false)] {
            let of = |count: usize| {
                let mut algorithm = algorithm(2, RATE);
                set(&mut algorithm, rate, preserves_pitch);
                all(&mut algorithm, &track, count).0
            };
            let whole = of(100_000);
            for count in [1, 97, 480, 1_920] {
                let pieces = of(count);
                assert_eq!(pieces.len(), whole.len());
                let off = pieces.iter().zip(&whole).map(|(a, b)| (a - b).abs());
                // Where a moment is between two frames is worked out from where
                // its piece begins.
                assert!(off.fold(0.0, f32::max) < 1e-4, "{rate}, {count}");
            }
        }
    }

    /// If not enough is decoded, nothing is taken; and what is said to be
    /// enough is.
    #[test]
    fn it_waits_for_as_much_as_it_takes() {
        let long = RATE as usize;
        let Some(samples) = Some(tone(330.0, long)).map(|track| {
            let mut samples = Vec::new();
            track.copy(0, long as u64, &mut samples);
            samples
        }) else {
            unreachable!()
        };
        for (rate, preserves_pitch) in [
            (1.0, true),
            (0.3, true),
            (3.0, true),
            (0.3, false),
            (3.0, false),
        ] {
            let whole = {
                let mut algorithm = algorithm(1, RATE);
                set(&mut algorithm, rate, preserves_pitch);
                all(&mut algorithm, &track(1, samples.clone()), 480).0
            };
            let mut algorithm = algorithm(1, RATE);
            set(&mut algorithm, rate, preserves_pitch);
            let mut decoded = DecodedAudio::new(1);
            let (mut out, mut timeline) = (Vec::new(), AudioTimeline::default());
            for piece in samples.chunks(100) {
                loop {
                    let before = (algorithm.position(), out.len());
                    if !algorithm.fill(&decoded, None, 480, &mut timeline, &mut out) {
                        assert_eq!((algorithm.position(), out.len()), before);
                        break;
                    }
                    assert_eq!(out.len(), before.1 + 480);
                    // None of what it needs still goes.
                    decoded.forget_before(algorithm.needs_from());
                }
                decoded.push(piece.to_vec());
            }
            assert!(out.len() > whole.len() / 2, "{rate}");
            assert_eq!(out, whole[..out.len()], "{rate}");
        }
    }

    /// Also as its speed changes: some of the last one's is given still.
    #[test]
    fn it_waits_for_as_much_as_it_takes_at_each_speed() {
        let speeds = [
            (16.0, true),
            (6.0, true),
            (0.5, true),
            (8.0, false),
            (1.0, true),
            (16.0, true),
            (1.0, false),
            (0.7, false),
            (12.0, true),
        ];
        let samples: Vec<f32> = (0..1_000_000).map(noise).collect();
        let of = |count: usize, piece: usize| {
            let mut algorithm = algorithm(1, RATE);
            let (mut out, mut timeline) = (Vec::new(), AudioTimeline::default());
            let mut decoded = DecodedAudio::new(1);
            let mut pieces = samples.chunks(piece);
            for (rate, preserves_pitch) in speeds.into_iter().cycle().take(40) {
                set(&mut algorithm, rate, preserves_pitch);
                for _ in 0..3_000 / count {
                    while !algorithm.fill(&decoded, None, count, &mut timeline, &mut out) {
                        decoded.push(pieces.next().unwrap().to_vec());
                    }
                }
            }
            out
        };
        for count in [100, 490, 1_500] {
            assert!(of(count, 50) == of(count, 1_000_000), "{count}");
        }
        // Nor does it matter how much is asked for at a time.
        let whole = of(3_000, 1_000_000);
        for count in [1, 750] {
            let pieces = of(count, 1_000_000);
            let off = pieces.iter().zip(&whole).map(|(a, b)| (a - b).abs());
            assert!(off.fold(0.0, f32::max) < 1e-4, "{count}");
        }
    }

    #[test]
    fn it_ends_with_the_track() {
        let track = tone(440.0, 10_000);
        for (rate, preserves_pitch) in [(1.0, true), (0.7, true), (1.9, true), (0.7, false)] {
            let mut algorithm = algorithm(1, RATE);
            set(&mut algorithm, rate, preserves_pitch);
            let (mut out, mut timeline) = (Vec::new(), AudioTimeline::default());
            assert!(algorithm.fill(&track, Some(10_000), 100_000, &mut timeline, &mut out));
            assert_eq!(out.len(), (10_000.0 / rate).ceil() as usize);
            assert!((10_000.0..10_000.0 + rate).contains(&algorithm.position()));
            assert!(algorithm.fill(&track, Some(10_000), 100, &mut timeline, &mut out));
            assert_eq!(out.len(), (10_000.0 / rate).ceil() as usize);
            // It doesn't get quieter towards it: that is of the track, too.
            let last = out[out.len() - 480..].iter().copied().fold(0.0, f32::max);
            assert!(last > 0.45, "{rate}: {last}");
            // Somewhere else, it begins with what is there.
            algorithm.restart(3_000);
            out.clear();
            assert!(algorithm.fill(&track, Some(10_000), 10, &mut timeline, &mut out));
            let mut there = Vec::new();
            track.copy(3_000, 3_001, &mut there);
            assert!((out[0] - there[0]).abs() < 1e-3, "{rate}");
        }
    }

    /// Each channel has its own, but all are from the same moment.
    #[test]
    fn channels_stay_together() {
        let sample = |n: usize| (n as f64 * 250.0 * TAU / f64::from(RATE)).sin() as f32;
        let samples = (0..RATE as usize).flat_map(|n| [sample(n), 0.0, -0.5 * sample(n)]);
        let track = track(3, samples.collect());
        for preserves_pitch in [true, false] {
            let mut algorithm = algorithm(3, RATE);
            set(&mut algorithm, 1.7, preserves_pitch);
            let (out, _) = all(&mut algorithm, &track, 480);
            let mut loudest = 0.0f32;
            for frame in out.chunks(3) {
                assert_eq!(frame[1], 0.0);
                assert!((frame[0] * -0.5 - frame[2]).abs() < 1e-5);
                loudest = loudest.max(frame[0]);
            }
            assert!(loudest > 0.95, "{loudest}");
        }
    }

    #[test]
    fn the_most_alike_is_found() {
        // Louder and louder.
        let samples: Vec<f32> = (0..2_500).map(|n| smooth(n) * (n + 100) as f32).collect();
        let other = samples.iter().map(|sample| -sample).collect();
        let search = [samples, other];
        for place in [0, 1, 733, 998, 999] {
            // Not as loud as it is there.
            let target = search.each_ref().map(|channel: &Vec<f32>| {
                let block = channel[place..place + 1_000].iter();
                block.map(|sample| sample * 0.1).collect::<Vec<f32>>()
            });
            assert_eq!(best_place(&target, &search, 1_000, -500), place);
        }
        // What is as alike 300 further is another turn of the same; around
        // where the last was, that would be the same turn again.
        let turns: Vec<f32> = (0..2_500).map(|n| smooth(n % 300)).collect();
        let (target, search) = ([turns[100..1_100].to_vec()], [turns]);
        for last in [100, 400, 700] {
            let place = best_place(&target, &search, 1_000, last);
            assert_eq!(place % 300, 100);
            assert!(place.abs_diff(last as usize) >= 300, "{place}");
        }
    }

    /// Slower, it goes back again and again: to another turn, or else that one
    /// is heard as a buzz.
    #[test]
    fn no_block_is_taken_twice() {
        let turns = track(1, (0..RATE).map(|n| smooth(n % 480)).collect());
        let mut algorithm = algorithm(1, RATE);
        set(&mut algorithm, 0.25, true);
        let (mut out, mut timeline) = (Vec::new(), AudioTimeline::default());
        let mut last = 0;
        for _ in 0..200 {
            assert!(algorithm.fill(&turns, None, 480, &mut timeline, &mut out));
            let next = algorithm.stretch.as_ref().unwrap().target;
            assert!(next.abs_diff(last) > TOO_CLOSE, "{next}, {last}");
            last = next;
        }
    }

    /// Noise without its highest frequencies, as sound is: places next to each
    /// other are alike.
    fn smooth(n: u32) -> f32 {
        (n..n + 16).map(noise).sum()
    }

    #[test]
    fn products_are_summed() {
        let numbers: Vec<f32> = (1..=19).map(|n| n as f32).collect();
        assert_eq!(dot(&numbers, &numbers), 2_470.0);
        assert_eq!(dot(&numbers, &numbers[..17]), 1_785.0);
    }

    /// A kernel is made anew only as it has to be.
    #[test]
    fn a_kernel_is_kept_for_a_while() {
        let slower = AudioRendererAlgorithm::kernel_for(None, 0.5);
        let same = |a: &Arc<SincKernel>, b: &Arc<SincKernel>| Arc::ptr_eq(a, b);
        let kernel_for = |kernel: &Arc<SincKernel>, rate| {
            AudioRendererAlgorithm::kernel_for(Some(Arc::clone(kernel)), rate)
        };
        assert!(same(&slower, &kernel_for(&slower, 1.0)));
        let faster = kernel_for(&slower, 1.01);
        assert!(!same(&slower, &faster) && same(&faster, &kernel_for(&faster, 1.0625)));
        assert!(!same(&faster, &kernel_for(&faster, 1.07)));
    }
}
