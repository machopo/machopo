//! When a file's packets start.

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
    most_off: u64,
    /// Where the last one ends; none if that isn't known.
    end: Option<u64>,
}

impl PacketTimes {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            most_off: u64::from(sample_rate / MOST_OFF),
            end: None,
        }
    }

    /// The first frame of the next packet, which has `frames` of them, if that
    /// is known; the file says it is `said`.
    pub(crate) fn start(&mut self, said: u64, frames: Option<u64>) -> u64 {
        self.end = self.end.filter(|end| end.abs_diff(said) <= self.most_off);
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

/// `time` by a clock of `from` ticks a second, by one of `to`, to the nearest.
pub(crate) fn scale(time: u64, to: u32, from: u32) -> u64 {
    let half = u128::from(from / 2);
    let scaled = u128::from(time)
        .saturating_mul(u128::from(to))
        .saturating_add(half)
        .checked_div(u128::from(from));
    u64::try_from(scaled.unwrap_or(0)).unwrap_or(u64::MAX)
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
}
