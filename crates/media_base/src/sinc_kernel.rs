use std::f64::consts::PI;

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
pub struct SincKernel {
    /// The rates' ratio, where the output's is the lower; else 1 to 1, as all
    /// of those have the same weights.
    rates: (u32, u32),
    taps: usize,
    offsets: u32,
    /// `taps` weights for each offset from 0 to `offsets`, both included.
    weights: Vec<f32>,
}

impl SincKernel {
    fn rates(input: u32, output: u32) -> (u32, u32) {
        if input > output {
            (input, output)
        } else {
            (1, 1)
        }
    }

    pub fn new(input_rate: u32, output_rate: u32) -> Self {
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

    /// How many of the input's frames make one of the output's: the frame it is
    /// at, or that is before it, is the last of the first half of them.
    pub fn taps(&self) -> usize {
        self.taps
    }

    /// Whether it is the one for these rates.
    pub fn is_for(&self, input_rate: u32, output_rate: u32) -> bool {
        self.rates == Self::rates(input_rate, output_rate)
    }

    fn row(&self, offset: usize) -> &[f32] {
        self.weights
            .chunks_exact(self.taps)
            .nth(offset)
            .unwrap_or_default()
    }

    /// The output's frame `along` (0 to 1, both included) the way from the frame before the
    /// middle of `window`, which has `taps`, to the one after it.
    pub fn convolve<const CHANNELS: usize>(
        &self,
        along: f32,
        window: &[[f32; CHANNELS]],
    ) -> [f32; CHANNELS] {
        #[expect(
            clippy::cast_precision_loss,
            reason = "the offsets are few enough for an `f32` to count"
        )]
        let at = along * self.offsets as f32;
        // All the way, it is at the end of the last one.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it isn't negative, nor more than the offsets"
        )]
        let offset = (at as u32).min(self.offsets.saturating_sub(1));
        #[expect(clippy::cast_precision_loss, reason = "as above")]
        let between = at - offset as f32;
        let offset = offset as usize;
        let (before, after) = (self.row(offset), self.row(offset.saturating_add(1)));
        let mut sums = [[0.0f32; CHANNELS]; LANES];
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
                for (sum, sample) in sum.iter_mut().zip(frame) {
                    *sum += sample * weight;
                }
            }
        }
        let mut all = [0.0; CHANNELS];
        for sums in sums {
            for (all, sum) in all.iter_mut().zip(sums) {
                *all += sum;
            }
        }
        all
    }
}

/// The window, `x` from its middle, being 1 wide.
fn blackman_harris(x: f64) -> f64 {
    let cos = (2.0 * PI * x).cos();
    // The cosines of twice and three times the angle, by the first.
    let (cos_2, cos_3) = (2.0 * cos * cos - 1.0, (4.0 * cos * cos - 3.0) * cos);
    0.35875 + 0.48829 * cos + 0.14128 * cos_2 + 0.01168 * cos_3
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sound of `CHANNELS`, each louder than the last, `kernel`'s length and
    /// one more frame long.
    fn sound<const CHANNELS: usize>(kernel: &SincKernel) -> Vec<[f32; CHANNELS]> {
        let sample = |n: usize| (n as f32 * 0.3).sin();
        let frame = |n| std::array::from_fn(|channel| sample(n) * (channel + 1) as f32);
        (0..=kernel.taps()).map(frame).collect()
    }

    #[test]
    fn a_frame_may_be_right_at_the_next() {
        for (input, output) in [(1, 2), (3, 2), (16, 1)] {
            let kernel = SincKernel::new(input, output);
            let sound = sound::<2>(&kernel);
            let (this, next) = (&sound[..kernel.taps()], &sound[1..]);
            let (end, start) = (kernel.convolve(1.0, this), kernel.convolve(0.0, next));
            for (end, start) in end.iter().zip(start) {
                assert!((end - start).abs() < 1e-3, "{end}, not {start}");
            }
            // As good as there.
            let before = kernel.convolve(1.0 - f32::EPSILON, this);
            assert!((before[0] - end[0]).abs() < 1e-4);
        }
    }

    #[test]
    fn each_channel_is_as_if_alone() {
        let kernel = SincKernel::new(3, 2);
        let three = kernel.convolve(0.3, &sound::<3>(&kernel)[1..]);
        let [one] = kernel.convolve(0.3, &sound::<1>(&kernel)[1..]);
        assert!(one != 0.0);
        for (channel, sample) in three.iter().enumerate() {
            assert!((sample - one * (channel + 1) as f32).abs() < 1e-5);
        }
    }

    #[test]
    fn it_is_for_all_rates_with_the_same_weights() {
        let kernel = SincKernel::new(44_100, 48_000);
        assert!(kernel.is_for(8_000, 48_000) && kernel.is_for(1, 1));
        assert!(!kernel.is_for(48_000, 44_100));
        assert_eq!(kernel.taps(), 64);
        let narrower = SincKernel::new(48_000, 44_100);
        assert!(narrower.is_for(48_000, 44_100) && !narrower.is_for(48_000, 8_000));
        assert!(!narrower.is_for(1, 1));
        assert_eq!(SincKernel::new(16, 1).taps(), 1_024);
    }
}
