//! What of a track is heard when (Chromium's `media::AudioClock`).

use std::collections::VecDeque;
use std::time::Duration;

use base::numerics::saturated_cast;
use ipc::TimeTicks;

/// What the frames that come out are of a track, whatever its speed: counted
/// from one with which it was somewhere else.
#[derive(Debug, Default)]
pub(crate) struct AudioTimeline {
    /// Each until the next begins.
    spans: VecDeque<Span>,
    /// How many there ever were.
    spans_begun: u64,
    /// How many frames there are.
    count: u64,
}

/// Frames from `frame` on are of the track from `position` on, each `speed`
/// further.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    frame: u64,
    position: f64,
    speed: f64,
}

impl Span {
    fn position_at(&self, frame: f64) -> f64 {
        self.position + (frame - frames(self.frame)) * self.speed
    }
}

impl AudioTimeline {
    pub(crate) fn clear(&mut self) {
        self.spans.clear();
        self.count = 0;
    }

    /// The next `count` frames are of the track from `position` on, each
    /// `speed` further.
    pub(crate) fn go_on(&mut self, position: f64, speed: f64, count: u64) {
        let goes_on = self.spans.back().is_some_and(|last| {
            let off = last.position_at(frames(self.count)) - position;
            last.speed == speed && off.abs() < 1e-3
        });
        if !goes_on {
            self.spans_begun = self.spans_begun.wrapping_add(1);
            self.spans.push_back(Span {
                frame: self.count,
                position,
                speed,
            });
        }
        self.count = self.count.saturating_add(count);
    }

    /// Another number whenever what follows isn't what would have been thought.
    pub(crate) fn spans_begun(&self) -> u64 {
        self.spans_begun
    }

    /// Where in the track it is, `frame` frames having come out.
    pub(crate) fn position_at(&self, frame: f64) -> Option<f64> {
        let is_before = |span: &&Span| frames(span.frame) <= frame;
        let span = self.spans.iter().rfind(is_before);
        Some(span.or(self.spans.front())?.position_at(frame))
    }

    /// How many frames have come out as it gets to `position`, for the last
    /// time.
    pub(crate) fn frame_at(&self, position: f64) -> Option<f64> {
        let mut end = f64::INFINITY;
        for span in self.spans.iter().rev() {
            if span.position <= position {
                let after = (position - span.position) / span.speed;
                return Some((frames(span.frame) + after).min(end));
            }
            end = frames(span.frame);
        }
        None
    }

    /// Nobody asks for what came out before `frame` any more.
    pub(crate) fn forget_before(&mut self, frame: f64) {
        while self
            .spans
            .get(1)
            .is_some_and(|span| frames(span.frame) <= frame)
        {
            self.spans.pop_front();
        }
    }
}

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

    /// When `frame` begins to come out, if it does: a number that has parts of
    /// frames.
    pub(crate) fn time_at(&self, frame: f64) -> Option<TimeTicks> {
        if self.until.is_some_and(|until| frame >= frames(until)) {
            return None;
        }
        let after = frame - frames(self.frame);
        let duration = duration_of(after.abs(), self.rate);
        if after < 0.0 {
            self.at.checked_sub(duration)
        } else {
            self.at.checked_add(duration)
        }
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

    use ipc::TimeTicks;

    use super::{AudioClock, AudioTimeline, duration_of};

    #[test]
    fn a_duration_is_no_shorter_than_its_frames() {
        assert_eq!(duration_of(24_000.0, 48_000), Duration::from_millis(500));
        assert_eq!(duration_of(1.0, 3), Duration::from_nanos(333_333_334));
        assert_eq!(duration_of(-1.0, 3), Duration::ZERO);
    }

    #[test]
    fn a_timeline_tells_where_a_frame_is_from() {
        let mut timeline = AudioTimeline::default();
        assert_eq!(timeline.position_at(0.0), None);
        assert_eq!(timeline.frame_at(0.0), None);
        // As its own, twice as fast in two pieces, and slower from a bit
        // further back.
        timeline.go_on(100.0, 1.0, 50);
        timeline.go_on(150.0, 2.0, 10);
        timeline.go_on(170.0, 2.0, 20);
        timeline.go_on(200.0, 0.5, 40);
        assert_eq!((timeline.spans.len(), timeline.spans_begun()), (3, 3));
        for (frame, position) in [
            // Before it began, too.
            (-1.0, 99.0),
            (0.0, 100.0),
            (49.5, 149.5),
            (50.0, 150.0),
            (55.0, 160.0),
            (65.0, 180.0),
            (80.0, 200.0),
            (100.0, 210.0),
            // It would go on like that.
            (200.0, 260.0),
        ] {
            assert_eq!(timeline.position_at(frame), Some(position), "{frame}");
        }
        for (position, frame) in [
            (99.0, None),
            (100.0, Some(0.0)),
            (149.0, Some(49.0)),
            (150.0, Some(50.0)),
            (180.0, Some(65.0)),
            // It had been there before; and of what was left out, as it came
            // to what is after that.
            (200.0, Some(80.0)),
            (205.0, Some(90.0)),
        ] {
            assert_eq!(timeline.frame_at(position), frame, "{position}");
        }
        timeline.go_on(300.0, 1.0, 10);
        assert_eq!(timeline.frame_at(299.0), Some(120.0));
        // As fast, but from elsewhere.
        timeline.go_on(400.0, 1.0, 10);
        assert_eq!(timeline.position_at(131.0), Some(401.0));

        timeline.forget_before(49.0);
        assert_eq!(timeline.spans.len(), 5);
        timeline.forget_before(80.0);
        assert_eq!(timeline.spans.len(), 3);
        assert_eq!(timeline.position_at(100.0), Some(210.0));
        // One stays: it goes on.
        timeline.forget_before(1e9);
        assert_eq!(timeline.position_at(135.0), Some(405.0));
        timeline.clear();
        assert_eq!(timeline.position_at(1.0), None);
        timeline.go_on(7.0, 1.0, 1);
        assert_eq!(timeline.position_at(0.0), Some(7.0));
        // Of all that there were.
        assert_eq!(timeline.spans_begun(), 6);
    }

    #[test]
    fn a_frame_comes_out_before_and_after_the_one_that_is_known() {
        let at = TimeTicks::now();
        let clock = AudioClock {
            rate: 1_000,
            frame: 500,
            at,
            until: Some(701),
        };
        let millis = Duration::from_millis;
        assert_eq!(clock.time_at(500.0), Some(at));
        assert_eq!(clock.time_at(700.0), at.checked_add(millis(200)));
        assert_eq!(clock.time_at(400.0), at.checked_sub(millis(100)));
        // Parts of frames count.
        let half = Duration::from_micros(500);
        assert_eq!(clock.time_at(500.5), at.checked_add(half));
        assert_eq!(clock.time_at(499.5), at.checked_sub(half));
        // It is told when one has come out, too, which is a frame later.
        assert_eq!(Some(clock.time_of(699)), clock.time_at(700.0));
        // What is after the last one doesn't.
        assert!(clock.time_at(700.9).is_some() && clock.time_at(701.0).is_none());
    }
}
