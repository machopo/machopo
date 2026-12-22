//! A renderer's samples, of as many channels as the stream has, as left and
//! right (Chromium's `media::ChannelMixer`, with the weights of its
//! `ChannelMixingMatrix`).

use std::f32::consts::FRAC_1_SQRT_2;

use protocol::audio::SAMPLE_BYTES;

use crate::StereoFrame;

/// The loudest a sample may be, 1 being full volume. A decoder goes a little
/// past 1, which a volume below full brings back; what is far past it is no
/// sound, and would take the sums it is in to infinity.
const LOUDEST: f32 = 16.0;

const LEFT: StereoFrame = [1.0, 0.0];
const RIGHT: StereoFrame = [0.0, 1.0];
/// One on the left, or the right, but not in front: at half its power.
const BESIDE_LEFT: StereoFrame = [FRAC_1_SQRT_2, 0.0];
const BESIDE_RIGHT: StereoFrame = [0.0, FRAC_1_SQRT_2];
/// Half the power to each side.
const MIDDLE: StereoFrame = [FRAC_1_SQRT_2, FRAC_1_SQRT_2];

/// How much of each channel goes to the left and to the right, the channels
/// in the order of [`protocol::audio::AudioFormat`].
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

/// A sample as it came: a number, and no louder than any sound is, so that
/// whatever is made of it is a number too.
fn sample(bytes: [u8; SAMPLE_BYTES]) -> f32 {
    let sample = f32::from_le_bytes(bytes);
    if sample.is_finite() {
        sample.clamp(-LOUDEST, LOUDEST)
    } else {
        0.0
    }
}

/// The frames of `samples`, which has `channels` a frame.
pub(crate) fn to_stereo(samples: &[u8], channels: u8) -> impl Iterator<Item = StereoFrame> + '_ {
    let (samples, _) = samples.as_chunks::<SAMPLE_BYTES>();
    let weights = weights(channels);
    samples.chunks_exact(weights.len()).map(move |frame| {
        let mut sum = [0.0; 2];
        for (&bytes, [left, right]) in frame.iter().zip(weights) {
            let sample = sample(bytes);
            sum = [sum[0] + sample * left, sum[1] + sample * right];
        }
        sum
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixed(samples: &[f32], channels: u8) -> Vec<StereoFrame> {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        to_stereo(&bytes, channels).collect()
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

    #[test]
    fn what_is_no_sound_is_made_one() {
        assert_eq!(
            mixed(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.5], 2),
            [[0.0, 0.0], [0.0, 1.5]]
        );
        assert_eq!(mixed(&[f32::MAX, f32::MIN], 2), [[LOUDEST, -LOUDEST]]);
    }
}
