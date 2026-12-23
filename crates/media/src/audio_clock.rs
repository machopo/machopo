//! What of a track is heard when (Chromium's `media::AudioClock`).

use std::time::Duration;

use base::numerics::saturated_cast;
use ipc::TimeTicks;

/// Sound that comes out: `frame` at `at`, and the others before and after it
/// at their rate, as far as `until`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AudioClock {
    pub(crate) rate: u32,
    pub(crate) frame: u64,
    pub(crate) at: TimeTicks,
    /// The first that doesn't come out, once that is known.
    pub(crate) until: Option<u64>,
}

impl AudioClock {
    /// How many frames of the track have come out by `now`, and what part of
    /// the next. Less than none, long before.
    pub(crate) fn frames_at(&self, now: TimeTicks) -> f64 {
        // `at` is mostly a little later than when it is told.
        let after = now.saturating_since(self.at).as_secs_f64();
        let before = self.at.saturating_since(now).as_secs_f64();
        let frames = frames(self.frame) + (after - before) * f64::from(self.rate);
        self.until
            .map_or(frames, |until| frames.min(self::frames(until)))
    }

    /// When `frame` has come out: a little later than it begins to. As soon as
    /// can be told, if that was before this clock's.
    pub(crate) fn time_of(&self, frame: u64) -> TimeTicks {
        let after = frame.saturating_add(1).saturating_sub(self.frame);
        let after = duration_of(frames(after), self.rate);
        self.at.checked_add(after).unwrap_or(self.at)
    }
}

/// `count` frames, as a number that has parts of them.
#[expect(
    clippy::cast_precision_loss,
    reason = "exact for longer than there are files: 2^53 frames"
)]
pub(crate) fn frames(count: u64) -> f64 {
    count as f64
}

/// How long `count` frames take at `rate`, and no less.
pub(crate) fn duration_of(count: f64, rate: u32) -> Duration {
    let nanos = (count.max(0.0) / f64::from(rate.max(1)) * 1e9).ceil();
    Duration::from_nanos(saturated_cast(nanos))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::duration_of;

    #[test]
    fn a_duration_is_no_shorter_than_its_frames() {
        assert_eq!(duration_of(24_000.0, 48_000), Duration::from_millis(500));
        assert_eq!(duration_of(1.0, 3), Duration::from_nanos(333_333_334));
        assert_eq!(duration_of(-1.0, 3), Duration::ZERO);
    }
}
