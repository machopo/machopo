//! Sound of any number of channels as left and right (Chromium's
//! `media::ChannelMixer`, with the weights of its `ChannelMixingMatrix`).

use std::f32::consts::FRAC_1_SQRT_2;

use crate::StereoFrame;

const LEFT: StereoFrame = [1.0, 0.0];
const RIGHT: StereoFrame = [0.0, 1.0];
/// One on the left, or the right, but not in front: at half its power.
const BESIDE_LEFT: StereoFrame = [FRAC_1_SQRT_2, 0.0];
const BESIDE_RIGHT: StereoFrame = [0.0, FRAC_1_SQRT_2];
/// Half the power to each side.
const MIDDLE: StereoFrame = [FRAC_1_SQRT_2, FRAC_1_SQRT_2];

/// How much of each channel goes to the left and to the right, the channels
/// in the order WAVE and FLAC have them.
fn weights(channels: u8) -> &'static [StereoFrame] {
    match channels {
        // One channel is all there is: both sides have it as it is.
        1 => &[[1.0, 1.0]],
        2 => &[LEFT, RIGHT],
        3 => &[LEFT, RIGHT, MIDDLE],
        4 => &[LEFT, RIGHT, BESIDE_LEFT, BESIDE_RIGHT],
        5 => &[LEFT, RIGHT, MIDDLE, BESIDE_LEFT, BESIDE_RIGHT],
        6 => &[LEFT, RIGHT, MIDDLE, MIDDLE, BESIDE_LEFT, BESIDE_RIGHT],
        7 => &[
            LEFT,
            RIGHT,
            MIDDLE,
            MIDDLE,
            MIDDLE,
            BESIDE_LEFT,
            BESIDE_RIGHT,
        ],
        _ => &[
            LEFT,
            RIGHT,
            MIDDLE,
            MIDDLE,
            BESIDE_LEFT,
            BESIDE_RIGHT,
            BESIDE_LEFT,
            BESIDE_RIGHT,
        ],
    }
}

/// The frames of `samples`, which has `channels` a frame: 1 to 8, in the order WAVE
/// and FLAC have them. `sample` says what each is, 1 being full volume.
pub fn to_stereo<'a, Sample: Copy>(
    samples: &'a [Sample],
    channels: u8,
    sample: impl Fn(Sample) -> f32 + 'a,
) -> impl Iterator<Item = StereoFrame> + 'a {
    let weights = weights(channels);
    samples.chunks_exact(weights.len()).map(move |frame| {
        let mut sum = [0.0; 2];
        for (&one, [left, right]) in frame.iter().zip(weights) {
            let sample = sample(one);
            sum = [sum[0] + sample * left, sum[1] + sample * right];
        }
        sum
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixed(samples: &[f32], channels: u8) -> Vec<StereoFrame> {
        to_stereo(samples, channels, |sample| sample).collect()
    }

    /// What each channel alone comes to, at full volume: `L` and `R` in
    /// full on their side, `l` and `r` at half the power, `m` that on both.
    #[test]
    fn every_channel_goes_where_it_is() {
        let layouts = [
            "M", "LR", "LRm", "LRlr", "LRmlr", "LRmmlr", "LRmmmlr", "LRmmlrlr",
        ];
        for (channels, layout) in (1u8..).zip(layouts) {
            assert_eq!(layout.len(), usize::from(channels));
            for (channel, place) in layout.chars().enumerate() {
                let mut frame = vec![0.0; layout.len()];
                frame[channel] = 1.0;
                let half = 0.5f32.sqrt();
                let expected = match place {
                    'M' => [1.0, 1.0],
                    'L' => [1.0, 0.0],
                    'R' => [0.0, 1.0],
                    'l' => [half, 0.0],
                    'r' => [0.0, half],
                    _ => [half, half],
                };
                assert_eq!(mixed(&frame, channels), [expected], "{layout} {channel}");
            }
        }
    }

    #[test]
    fn channels_add_up_frame_by_frame() {
        let half = 0.5f32.sqrt();
        assert_eq!(
            mixed(&[0.1, 0.2, 0.4, 0.3, 0.1, -0.2], 3),
            [
                [0.1 + 0.4 * half, 0.2 + 0.4 * half],
                [0.3 - 0.2 * half, 0.1 - 0.2 * half]
            ]
        );
    }
}
