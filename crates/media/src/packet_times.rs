//! When a file's packets start.

use std::time::Duration;

/// How far from what a file says a packet may start, in parts of a second. A
/// file may say it by a clock that is slower than its sound; or it says when the
/// sound came from a microphone: Chrome's recordings are off by 12 ms now and
/// then. Chromium warns from 50 ms on (`AudioTimestampValidator`), as what goes
/// with a picture shouldn't be further from it.
const MOST_OFF: u32 = 20;

/// Has a packet start where the one before it ends, unless the file says that
/// there is something else between them.
#[derive(Debug)]
pub(crate) struct PacketTimes {
    sample_rate: u32,
    /// Where the last one ends; none if that isn't known.
    end: Option<u64>,
}

impl PacketTimes {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            end: None,
        }
    }

    /// The packets that follow have so many frames a second, and are where those are by
    /// that.
    pub(crate) fn set_rate(&mut self, sample_rate: u32) {
        let from = std::mem::replace(&mut self.sample_rate, sample_rate);
        self.end = self.end.map(|end| scale(end, sample_rate, from));
    }

    /// The first frame of the next packet, which has `frames` of them, if that
    /// is known; the file says it is `said`.
    pub(crate) fn start(&mut self, said: u64, frames: Option<u64>) -> u64 {
        let most_off = most_off(self.sample_rate);
        self.end = self.end.filter(|end| end.abs_diff(said) <= most_off);
        self.follow(said, frames)
    }

    /// The same, of one that has no time of its own: what the file says is how
    /// long ago the first of a few was.
    pub(crate) fn follow(&mut self, said: u64, frames: Option<u64>) -> u64 {
        let start = self.end.unwrap_or(said);
        self.end = frames.map(|frames| start.saturating_add(frames));
        start
    }

    /// The next one comes after others than the last one.
    pub(crate) fn reset(&mut self) {
        self.end = None;
    }
}

/// How many frames a packet may be from where the file says that it starts.
pub(crate) fn most_off(sample_rate: u32) -> u64 {
    u64::from(sample_rate / MOST_OFF)
}

/// How many parts of a second are microseconds.
pub(crate) const MICROSECONDS: u32 = 1_000_000;

/// `time` by a clock of `from` ticks a second, by one of `to`, to the nearest.
pub(crate) fn scale(time: u64, to: u32, from: u32) -> u64 {
    let half = u128::from(from / 2);
    let scaled = u128::from(time)
        .saturating_mul(u128::from(to))
        .saturating_add(half)
        .checked_div(u128::from(from));
    u64::try_from(scaled.unwrap_or(0)).unwrap_or(u64::MAX)
}

/// `time` by a clock of `from` ticks a second, in the whole microseconds that
/// have passed by then.
pub(crate) fn time_of(time: u64, from: u32) -> Duration {
    let micros = u128::from(time)
        .saturating_mul(u128::from(MICROSECONDS))
        .checked_div(u128::from(from));
    Duration::from_micros(u64::try_from(micros.unwrap_or(0)).unwrap_or(u64::MAX))
}

/// How many ticks of a clock of `to` a second have passed by `time`, which is a
/// whole number of microseconds.
pub(crate) fn ticks_by(time: Duration, to: u32) -> u64 {
    let ticks = time
        .as_micros()
        .saturating_mul(u128::from(to))
        .checked_div(u128::from(MICROSECONDS));
    u64::try_from(ticks.unwrap_or(0)).unwrap_or(u64::MAX)
}

/// How many have to pass until it is `time`.
pub(crate) fn ticks_until(time: Duration, to: u32) -> u64 {
    let ticks = time.as_micros().saturating_mul(u128::from(to));
    u64::try_from(ticks.div_ceil(u128::from(MICROSECONDS))).unwrap_or(u64::MAX)
}

/// The last tick that a clock of `to` a second has while one of `from` a second
/// is at `time`.
pub(crate) fn last_while(time: u64, to: u32, from: u32) -> u64 {
    let until = u128::from(time)
        .saturating_add(1)
        .saturating_mul(u128::from(to));
    let last = until.saturating_sub(1).checked_div(u128::from(from));
    u64::try_from(last.unwrap_or(0)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_starts_where_the_last_one_ends() {
        let mut times = PacketTimes::new(1_000);
        for (said, frames, start) in [
            // As far off as they may be, before and after.
            (30, Some(100), 30),
            (80, Some(100), 130),
            (280, Some(100), 230),
            (330, Some(0), 330),
            // There is more or less between them.
            (381, Some(100), 381),
            (430, Some(100), 430),
            (500, None, 530),
            // Nobody knows where it ends.
            (531, Some(9), 531),
        ] {
            assert_eq!(times.start(said, frames), start, "{said}");
        }
        // Nor does it matter how far it is from what is said for others.
        assert_eq!(times.follow(431, Some(9)), 540);
        assert_eq!(times.follow(431, Some(9)), 549);
        times.reset();
        assert_eq!(times.follow(541, None), 541);
        assert_eq!(times.start(541, Some(u64::MAX)), 541);
        assert_eq!(times.start(u64::MAX, Some(1)), u64::MAX);
    }

    #[test]
    fn what_changes_goes_on_after_the_last_one() {
        let mut times = PacketTimes::new(1_000);
        times.set_rate(2_000);
        assert_eq!(times.start(900, Some(100)), 900);
        // It is at 1,000 by 2,000 a second, and so at 1,500.
        times.set_rate(3_000);
        assert_eq!(times.start(1_650, Some(0)), 1_500);
        times.set_rate(1_000);
        assert_eq!(times.start(551, Some(0)), 551);
        // Nothing is known after what is given again.
        times.reset();
        times.set_rate(2_000);
        assert_eq!(times.start(1_100, None), 1_100);
    }

    #[test]
    fn a_time_by_another_clock() {
        // The nearest one, the later of two.
        for (time, scaled) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 1), (5, 2), (6, 2)] {
            assert_eq!(scale(time, 1, 3), scaled, "{time}");
        }
        assert_eq!(scale(1, 1, 2), 1);
        assert_eq!(scale(u64::MAX, 3, 3), u64::MAX);
        assert_eq!(scale(u64::MAX, 3, 1), u64::MAX);
        // What has passed of it.
        let micros = |time, from| time_of(time, from).as_micros();
        assert_eq!(
            (micros(1, 3), micros(2, 3), micros(3, 3)),
            (333_333, 666_666, 1_000_000)
        );
        assert_eq!(micros(u64::MAX, 1), u128::from(u64::MAX));
    }

    #[test]
    fn a_time_in_ticks() {
        let ticks = |micros, to| {
            let time = Duration::from_micros(micros);
            (ticks_by(time, to), ticks_until(time, to))
        };
        for (micros, expected) in [
            (0, (0, 0)),
            (1, (0, 1)),
            (333_333, (0, 1)),
            (333_334, (1, 2)),
            (999_999, (2, 3)),
            (1_000_000, (3, 3)),
        ] {
            assert_eq!(ticks(micros, 3), expected, "{micros}");
        }
        assert_eq!(ticks(7, MICROSECONDS), (7, 7));
        // It may have passed as `time_of` says.
        assert!((0..200).all(|tick| ticks_until(time_of(tick, 44_100), 44_100) == tick));
        assert_eq!(ticks(u64::MAX, u32::MAX), (u64::MAX, u64::MAX));
        let longest = (ticks_by(Duration::MAX, 1), ticks_until(Duration::MAX, 1));
        assert_eq!(longest, (u64::MAX, u64::MAX));
    }

    /// One of 3 ticks a second, while one of 10 is at a time that lasts a tenth.
    #[test]
    fn the_last_tick_while_another_clock_is_at_a_time() {
        for (time, tick) in [(0, 0), (2, 0), (3, 1), (5, 1), (6, 2), (9, 2), (10, 3)] {
            assert_eq!(last_while(time, 3, 10), tick, "{time}");
        }
        // It starts as that ends, when it is as fast or faster by a whole number.
        for time in [0, 1, 7] {
            assert_eq!(last_while(time, 10, 10), time);
            assert_eq!(last_while(time, 30, 10), time * 3 + 2);
        }
        assert_eq!(last_while(u64::MAX, 3, 1), u64::MAX);
    }
}
