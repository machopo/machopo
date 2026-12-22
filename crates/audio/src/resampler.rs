//! Sound at one rate as sound at another (Chromium's
//! `media::SincResampler`).
//!
//! A moment of the output is the input's frames around it, each weighed by a
//! windowed sinc: 64 of them (twice Chromium's), or, when there are fewer
//! frames in the output, as many more as the lower frequencies it can have
//! take. The weights are worked out beforehand for a number of moments
//! between two frames, and taken along a line between two of those.

use std::f64::consts::PI;
use std::sync::Arc;

use crate::StereoFrame;

/// How many of the input's frames make one of the output's, when the output
/// has no fewer.
const TAPS: u32 = 64;

/// They are summed this many at a time: a kernel has a multiple of it.
const LANES: usize = 8;

/// Between how many moments from one frame to the next the weights are
/// known, for a kernel of [`TAPS`].
const OFFSETS: u32 = 256;

/// Where the highest frequency that passes at half strength is, as a part of
/// the highest that both rates can have: what is above that would come back
/// as a lower one, and the filter takes some room to fall.
const CUTOFF: f64 = 0.93;

/// The weights.
#[derive(Debug)]
pub(crate) struct Kernel {
    /// The rates' ratio, where the output's is the lower; else 1 to 1, as all
    /// of those have the same weights.
    rates: (u32, u32),
    taps: usize,
    offsets: u32,
    /// `taps` weights for each offset from 0 to `offsets`, both included.
    weights: Vec<f32>,
}

impl Kernel {
    fn rates(input: u32, output: u32) -> (u32, u32) {
        if input > output {
            (input, output)
        } else {
            (1, 1)
        }
    }

    pub(crate) fn new(input_rate: u32, output_rate: u32) -> Self {
        let rates = Self::rates(input_rate, output_rate);
        // How many times as wide it is as one of `TAPS`.
        let width = f64::from(rates.0) / f64::from(rates.1.max(1));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "both are positive, and an `as` from a float saturates"
        )]
        let (taps, offsets) = (
            ((f64::from(TAPS) * width) as usize).next_multiple_of(LANES),
            // A wider one changes as much slower from one frame to the next.
            ((f64::from(OFFSETS) / width).ceil() as u32).max(1),
        );
        let cutoff = CUTOFF / width;
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "a kernel's frames are few enough for an `f64` to count; a weight is to the nearest `f32`"
        )]
        let weights = (0..=offsets)
            .flat_map(|offset| {
                let center = (taps / 2) as f64 - 1.0 + f64::from(offset) / f64::from(offsets);
                (0..taps).map(move |tap| {
                    let x = tap as f64 - center;
                    let sinc = if x == 0.0 {
                        cutoff
                    } else {
                        (PI * x * cutoff).sin() / (PI * x)
                    };
                    (sinc * blackman_harris(x / taps as f64)) as f32
                })
            })
            .collect();
        Self {
            rates,
            taps,
            offsets,
            weights,
        }
    }

    /// Whether it is the one for these rates.
    pub(crate) fn is_for(&self, input_rate: u32, output_rate: u32) -> bool {
        self.rates == Self::rates(input_rate, output_rate)
    }

    fn row(&self, offset: usize) -> &[f32] {
        self.weights
            .chunks_exact(self.taps)
            .nth(offset)
            .unwrap_or_default()
    }

    /// The output's frame `along` (0 to 1) the way from the frame before the
    /// middle of `window`, which has `taps`, to the one after it.
    fn convolve(&self, along: f32, window: &[StereoFrame]) -> StereoFrame {
        #[expect(
            clippy::cast_precision_loss,
            reason = "the offsets are few enough for an `f32` to count"
        )]
        let at = along * self.offsets as f32;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it isn't negative, and `row` finds none that is too high"
        )]
        let offset = at as usize;
        let between = at.fract();
        let (before, after) = (self.row(offset), self.row(offset.saturating_add(1)));
        let mut sums = [[0.0f32; 2]; LANES];
        for ((frames, before), after) in window
            .as_chunks::<LANES>()
            .0
            .iter()
            .zip(before.as_chunks::<LANES>().0)
            .zip(after.as_chunks::<LANES>().0)
        {
            for (((sum, frame), before), after) in
                sums.iter_mut().zip(frames).zip(before).zip(after)
            {
                let weight = before + (after - before) * between;
                sum[0] += frame[0] * weight;
                sum[1] += frame[1] * weight;
            }
        }
        sums.iter()
            .fold([0.0; 2], |all, sum| [all[0] + sum[0], all[1] + sum[1]])
    }
}

/// The window, `x` from its middle, being 1 wide.
fn blackman_harris(x: f64) -> f64 {
    let cos = (2.0 * PI * x).cos();
    // The cosines of twice and three times the angle, by the first.
    let (cos_2, cos_3) = (2.0 * cos * cos - 1.0, (4.0 * cos * cos - 3.0) * cos);
    0.35875 + 0.48829 * cos + 0.14128 * cos_2 + 0.01168 * cos_3
}

/// A stream's sound, from its rate to the output's.
#[derive(Debug)]
pub(crate) struct Resampler {
    input_rate: u32,
    output_rate: u32,
    /// None when the rates are the same: the frames go through as they are.
    /// The streams at a rate share theirs, which is the bulk of what one
    /// takes.
    kernel: Option<Arc<Kernel>>,
    /// What came and is still needed: `window` is the next frame's, which
    /// begins where the last one ended.
    input: Vec<StereoFrame>,
    window: usize,
    /// How far past the frame in the middle of the window the next output
    /// frame is, in `output_rate`ths of the way to the one after it: exact,
    /// so that however long a stream plays it doesn't drift.
    along: u32,
    /// How many of the frames that came are still to be passed, the one in
    /// the middle of the window included.
    ahead: usize,
}

impl Resampler {
    /// `kernel` is the one for the two rates, neither of which is 0, unless
    /// they are the same.
    pub(crate) fn new(input_rate: u32, output_rate: u32, kernel: Option<Arc<Kernel>>) -> Self {
        let mut resampler = Self {
            input_rate,
            output_rate,
            kernel,
            input: Vec::new(),
            window: 0,
            along: 0,
            ahead: 0,
        };
        resampler.clear();
        resampler
    }

    pub(crate) fn kernel(&self) -> Option<&Arc<Kernel>> {
        self.kernel.as_ref()
    }

    fn taps(&self) -> usize {
        self.kernel.as_ref().map_or(1, |kernel| kernel.taps)
    }

    /// Drops what came: what comes next is the beginning of something else.
    pub(crate) fn clear(&mut self) {
        self.input.clear();
        // Silence before it, so that the first frame is in the middle of the
        // first window.
        let before = (self.taps() / 2).saturating_sub(1);
        self.input.resize(before, [0.0; 2]);
        self.window = 0;
        self.along = 0;
        self.ahead = 0;
    }

    /// What is still to be passed goes on at another rate; `kernel` is as in
    /// `new`. What was finished is to be again.
    pub(crate) fn set_output(&mut self, output_rate: u32, kernel: Option<Arc<Kernel>>) {
        let middle = (self.taps() / 2).saturating_sub(1);
        let first = self.window.saturating_add(middle);
        let left = self.input.iter().skip(first).take(self.ahead);
        let left: Vec<_> = left.copied().collect();
        self.output_rate = output_rate;
        self.kernel = kernel;
        self.clear();
        self.push(left.into_iter());
    }

    pub(crate) fn push(&mut self, frames: impl Iterator<Item = StereoFrame>) {
        self.input.drain(..self.window.min(self.input.len()));
        self.window = 0;
        let before = self.input.len();
        self.input.extend(frames);
        let came = self.input.len().saturating_sub(before);
        self.ahead = self.ahead.saturating_add(came);
    }

    /// Nothing comes after what came: silence does, so that the last frame
    /// gets to the middle of a window.
    pub(crate) fn finish(&mut self) {
        let after = self.input.len().saturating_add(self.taps() / 2);
        self.input.resize(after, [0.0; 2]);
    }

    /// How many frames that came are still to be passed.
    pub(crate) fn ahead(&self) -> usize {
        self.ahead
    }

    /// How many of those can be passed before more comes: the last ones wait
    /// for the frames after them.
    pub(crate) fn passable(&self) -> usize {
        self.ahead.saturating_sub(self.taps() / 2)
    }

    /// How many frames of output there are in what came.
    pub(crate) fn available(&self) -> usize {
        let left = self.input.len().saturating_sub(self.window);
        let Some(windows) = left.saturating_add(1).checked_sub(self.taps()) else {
            return 0;
        };
        // `windows` output frames if each moved the window on by one: how
        // far it may go, by how far each goes.
        let far = (windows as u64)
            .saturating_mul(u64::from(self.output_rate))
            .saturating_sub(u64::from(self.along));
        usize::try_from(far.div_ceil(u64::from(self.input_rate.max(1)))).unwrap_or(usize::MAX)
    }

    /// The next frame of output, if what it is made of has come.
    pub(crate) fn next(&mut self) -> Option<StereoFrame> {
        let end = self.window.checked_add(self.taps())?;
        let window = self.input.get(self.window..end)?;
        let frame = match &self.kernel {
            #[expect(
                clippy::cast_precision_loss,
                reason = "rounded: a part of 192,000 is off by none, and one of more by too little to hear"
            )]
            Some(kernel) => kernel.convolve(self.along as f32 / self.output_rate as f32, window),
            None => *window.first()?,
        };
        let along = u64::from(self.along).saturating_add(u64::from(self.input_rate));
        let output_rate = u64::from(self.output_rate.max(1));
        #[expect(
            clippy::arithmetic_side_effects,
            clippy::cast_possible_truncation,
            reason = "`output_rate` is at least 1; the remainder is less than it, a `u32`, and the quotient no more than `input_rate`"
        )]
        let (moved, along) = ((along / output_rate) as usize, (along % output_rate) as u32);
        self.window = self.window.saturating_add(moved);
        self.along = along;
        self.ahead = self.ahead.saturating_sub(moved);
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    fn resampler(input_rate: u32, output_rate: u32) -> Resampler {
        let kernel =
            (input_rate != output_rate).then(|| Arc::new(Kernel::new(input_rate, output_rate)));
        Resampler::new(input_rate, output_rate, kernel)
    }

    /// A tone on the left, and on the right the same at half the volume.
    fn tone(rate: u32, frequency: f64, frames: usize) -> Vec<StereoFrame> {
        (0..frames)
            .map(|n| {
                let sample = (n as f64 * frequency * TAU / f64::from(rate)).sin() as f32 * 0.5;
                [sample, sample / 2.0]
            })
            .collect()
    }

    fn all(resampler: &mut Resampler) -> Vec<StereoFrame> {
        std::iter::from_fn(|| resampler.next()).collect()
    }

    /// The strength of `frequency`, a multiple of 10 Hz, in the left of
    /// `output`, in dB of the tone's, and that of all that is not it.
    fn heard(output: &[StereoFrame], rate: u32, frequency: f64) -> (f64, f64) {
        // Away from both ends, where the tone starts and stops, and as long
        // as whole turns of it.
        let output = &output[rate as usize / 20..][..rate as usize / 10];
        let turn = |n: usize| (n as f64 * frequency * TAU / f64::from(rate)).sin_cos();
        let (mut sin, mut cos) = (0.0, 0.0);
        for (n, frame) in output.iter().enumerate() {
            let (s, c) = turn(n);
            sin += f64::from(frame[0]) * s * 2.0 / output.len() as f64;
            cos += f64::from(frame[0]) * c * 2.0 / output.len() as f64;
        }
        let rest: f64 = output
            .iter()
            .enumerate()
            .map(|(n, frame)| {
                let (s, c) = turn(n);
                (f64::from(frame[0]) - sin * s - cos * c).powi(2)
            })
            .sum();
        let db = |power: f64| 10.0 * (power / 0.125).log10();
        (
            db((sin * sin + cos * cos) / 2.0),
            db(rest / output.len() as f64),
        )
    }

    /// Every rate there is to a device's usual ones: a tone comes out as
    /// strong, at the moments it should, and with nothing beside it.
    #[test]
    fn a_tone_comes_out_as_it_went_in() {
        for output_rate in [48_000, 44_100, 16_000] {
            for input_rate in [
                8_000, 11_025, 22_050, 44_100, 48_000, 88_200, 96_000, 192_000,
            ] {
                let lower = input_rate.min(output_rate);
                for part in [0.02, 0.3, 0.75] {
                    // Of the highest there can be in both.
                    let frequency = (f64::from(lower) / 2.0 * part / 10.0).round() * 10.0;
                    let mut resampler = resampler(input_rate, output_rate);
                    let input = tone(input_rate, frequency, input_rate as usize / 4);
                    resampler.push(input.into_iter());
                    resampler.finish();
                    let output = all(&mut resampler);
                    let (strength, rest) = heard(&output, output_rate, frequency);
                    let what = format!("{input_rate} to {output_rate}, {frequency} Hz");
                    assert!(strength.abs() < 0.05, "{what}: {strength} dB");
                    assert!(rest < -95.0, "{what}: {rest} dB beside it");
                    // The tone started at the first frame, and is still where
                    // it would be at one a good way in.
                    let n = output.len() / 2;
                    let here = (n as f64 * frequency * TAU / f64::from(output_rate)).sin() * 0.5;
                    assert!((f64::from(output[n][0]) - here).abs() < 0.003, "{what}");
                    assert!((output[n][1] - output[n][0] / 2.0).abs() < 1e-6, "{what}");
                }
            }
        }
    }

    /// Sound the output can't have is taken out, or would be heard as
    /// another.
    #[test]
    fn what_is_too_high_for_the_output_is_not_heard() {
        for (input_rate, output_rate, frequency) in [
            (96_000, 48_000, 26_000.0),
            (96_000, 48_000, 40_000.0),
            (48_000, 44_100, 23_800.0),
            (192_000, 16_000, 9_000.0),
        ] {
            let mut resampler = resampler(input_rate, output_rate);
            resampler.push(tone(input_rate, frequency, input_rate as usize / 4).into_iter());
            resampler.finish();
            let output = all(&mut resampler);
            let (_, rest) = heard(&output, output_rate, 10.0);
            assert!(rest < -80.0, "{input_rate} to {output_rate}: {rest} dB");
        }
    }

    /// As many frames as the sound takes, neither its beginning nor its end
    /// cut, in whatever pieces it comes; and `available` tells how many there
    /// are at each moment.
    #[test]
    fn pieces_make_what_the_whole_does() {
        for (input_rate, output_rate) in [
            (44_100, 48_000),
            (96_000, 44_100),
            (48_000, 48_000),
            (3_000, 48_000),
        ] {
            let frames = input_rate as usize / 10;
            let input = tone(input_rate, 440.0, frames);
            let mut whole = resampler(input_rate, output_rate);
            whole.push(input.iter().copied());
            whole.finish();
            let expected = all(&mut whole);
            assert_eq!(expected.len(), output_rate as usize / 10);
            assert_eq!(whole.ahead(), 0);

            let mut pieces = resampler(input_rate, output_rate);
            let mut output = Vec::new();
            for piece in input.chunks(97) {
                pieces.push(piece.iter().copied());
                let available = pieces.available();
                let came = all(&mut pieces);
                assert_eq!(came.len(), available);
                output.extend(came);
                // What was passed isn't kept.
                assert!(pieces.input.len() <= pieces.taps() + 97);
            }
            pieces.finish();
            let available = pieces.available();
            let came = all(&mut pieces);
            assert_eq!(came.len(), available);
            output.extend(came);
            assert_eq!(output, expected, "{input_rate} to {output_rate}");
        }
    }

    /// To another rate, and back, from where it had got to.
    #[test]
    fn another_output_goes_on_with_what_is_left() {
        let mut resampler = resampler(44_100, 48_000);
        // One that changes so little that where it is can be read from it.
        let slope = |n: usize| [n as f32 / 10_000.0, 0.0];
        resampler.push((0..2_000).map(slope));
        for _ in 0..480 {
            resampler.next().unwrap();
        }
        assert_eq!(resampler.ahead(), 2_000 - 441);
        let kernel = |rate| Some(Arc::new(Kernel::new(44_100, rate)));
        for (rate, kernel) in [
            (16_000, kernel(16_000)),
            (44_100, None),
            (48_000, kernel(48_000)),
        ] {
            let first = 2_000 - resampler.ahead();
            resampler.set_output(rate, kernel);
            assert_eq!(2_000 - resampler.ahead(), first);
            let is_for = |kernel: &Arc<Kernel>| kernel.is_for(44_100, rate);
            assert!(resampler.kernel().map_or(rate == 44_100, is_for));
            // The silence before it is in the first ones.
            for n in 0..200 {
                let frame = resampler.next().unwrap();
                let at = first as f32 + n as f32 * 44_100.0 / rate as f32;
                if n > 100 {
                    assert!((frame[0] - at / 10_000.0).abs() < 1e-4, "{rate}: {n}");
                }
            }
        }
        // The silence after the last is none of it.
        let left = resampler.ahead();
        resampler.finish();
        resampler.set_output(16_000, kernel(16_000));
        assert_eq!(resampler.ahead(), left);
        assert!(resampler.passable() < left);
    }

    #[test]
    fn at_the_same_rate_nothing_changes() {
        let mut resampler = resampler(48_000, 48_000);
        let input = tone(48_000, 20_000.0, 100);
        resampler.push(input.iter().copied());
        assert_eq!(resampler.ahead(), 100);
        assert_eq!(all(&mut resampler), input);
    }

    #[test]
    fn after_a_clear_nothing_is_left_of_what_was() {
        let after = tone(44_100, 300.0, 500);
        let mut fresh = resampler(44_100, 48_000);
        fresh.push(after.iter().copied());
        let mut cleared = resampler(44_100, 48_000);
        cleared.push(tone(44_100, 5_000.0, 700).into_iter());
        for _ in 0..123 {
            cleared.next().unwrap();
        }
        cleared.clear();
        assert_eq!([cleared.ahead(), cleared.available()], [0, 0]);
        cleared.push(after.iter().copied());
        assert_eq!(all(&mut cleared), all(&mut fresh));
    }

    /// The rates up share one kernel; each ratio down has its own.
    #[test]
    fn a_kernel_is_for_its_ratio() {
        let up = Kernel::new(44_100, 48_000);
        assert!(up.is_for(8_000, 48_000) && up.is_for(44_100, 96_000));
        assert!(!up.is_for(96_000, 48_000));
        let down = Kernel::new(96_000, 48_000);
        assert!(down.is_for(96_000, 48_000));
        assert!(!down.is_for(44_100, 48_000) && !down.is_for(192_000, 48_000));
    }
}
