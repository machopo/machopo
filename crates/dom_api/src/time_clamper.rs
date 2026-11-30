//! Blink's `TimeClamper` (`core/timing/time_clamper.cc`; HR-Time's "coarsen
//! time"): a time down to a multiple of its resolution, 5 µs for a realm
//! with the cross-origin isolated capability and 100 µs for another, or up
//! to the next multiple when its remainder is past a threshold that a hash
//! of the multiple and the process's secret picks. The jitter is the same
//! for each time (so it never runs back, and doesn't average out), and it
//! moves where each tick's edge is: a page can't wait for a tick to time
//! finer than the resolution from there.

use std::num::NonZeroU64;
use std::sync::OnceLock;

use base::numerics::saturated_cast;
use dom::ExecutionContext;
use elise::Gc;

const FINE_RESOLUTION_MICROSECONDS: NonZeroU64 = NonZeroU64::new(5).expect("not zero");
const COARSE_RESOLUTION_MICROSECONDS: NonZeroU64 = NonZeroU64::new(100).expect("not zero");

/// The process's secret (Blink's `TimeClamper::secret_`, one per process):
/// random, so a page can't work out the thresholds.
fn secret() -> u64 {
    static SECRET: OnceLock<u64> = OnceLock::new();
    *SECRET.get_or_init(|| {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
        u64::from_le_bytes(bytes)
    })
}

/// `value`'s 64-bit MurmurHash3 finalizer (Blink's `TimeClamper::
/// MurmurHash3`): its bits mixed, so near times have unrelated thresholds.
fn murmur_hash3(mut value: u64) -> u64 {
    // The finalizer's multiplications are modulo 2^64.
    value ^= value >> 33;
    value = value.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    value ^= value >> 33;
    value = value.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    value ^= value >> 33;
    value
}

/// `ms`, a time on a clock (the DOM's, in milliseconds since it was made,
/// or Unix time), clamped for a realm with the cross-origin isolated
/// capability, or for another (Blink's `TimeClamper::ClampTimeResolution`):
/// in whole microseconds (toward zero, as `TimeDelta::InMicroseconds`), its
/// magnitude down to a multiple of the resolution or up to the next.
pub fn clamp_time(ms: f64, cross_origin_isolated: bool) -> f64 {
    milliseconds(clamp_microseconds(ms, cross_origin_isolated))
}

/// The resolution of a realm's times, with the cross-origin isolated
/// capability or without.
fn resolution(cross_origin_isolated: bool) -> NonZeroU64 {
    if cross_origin_isolated {
        FINE_RESOLUTION_MICROSECONDS
    } else {
        COARSE_RESOLUTION_MICROSECONDS
    }
}

/// `ms`, a time left (none below 0), down to a multiple of the resolution
/// in whole microseconds, without the jitter: never more than what is left.
pub(crate) fn floor_remaining(ms: f64, cross_origin_isolated: bool) -> f64 {
    let microseconds: u64 = saturated_cast(ms * 1000.0);
    let resolution = resolution(cross_origin_isolated);
    // The remainder is at most `microseconds`.
    let floored = microseconds.saturating_sub(microseconds % resolution);
    milliseconds(saturated_cast(floored))
}

/// `clamp_time`'s, in whole microseconds.
fn clamp_microseconds(ms: f64, cross_origin_isolated: bool) -> i64 {
    let resolution = resolution(cross_origin_isolated);
    let microseconds: i64 = saturated_cast(ms * 1000.0);
    let magnitude = microseconds.unsigned_abs();
    let lower = magnitude % resolution;
    // `lower` is at most `magnitude`.
    let upper = magnitude.saturating_sub(lower);
    let threshold = murmur_hash3(upper ^ secret()) % resolution;
    let clamped = if lower >= threshold {
        upper.saturating_add(resolution.get())
    } else {
        upper
    };
    let clamped: i64 = saturated_cast(clamped);
    if microseconds < 0 {
        clamped.saturating_neg()
    } else {
        clamped
    }
}

/// `microseconds` in milliseconds (Blink's `TimeDelta::InMillisecondsF`).
fn milliseconds(microseconds: i64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "microseconds of a page's times, far below 2^53, are exact as f64"
    )]
    let microseconds = microseconds as f64;
    microseconds / 1000.0
}

/// The time `since_origin` milliseconds after `context`'s time origin,
/// coarsened for its realm (HR-Time's "coarsen time" of a "relative high
/// resolution time"): the time and the time origin each clamped on the
/// DOM's clock, one taken from the other (Blink's `Performance::
/// MonotonicTimeToDOMHighResTimeStamp`).
pub(crate) fn coarsen_in<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    since_origin: f64,
) -> f64 {
    coarsen_since(
        cx.context_time_origin(context),
        since_origin,
        cx.context_cross_origin_isolated(context),
    )
}

/// The time `since_origin` milliseconds after a time origin at `origin`
/// on the DOM's clock, coarsened for a realm with the cross-origin isolated
/// capability or not, as `coarsen_in`.
/// One clamped time taken from the other in whole microseconds, so the
/// difference is a multiple of the resolution exactly.
pub fn coarsen_since(origin: f64, since_origin: f64, cross_origin_isolated: bool) -> f64 {
    milliseconds(
        clamp_microseconds(origin + since_origin, cross_origin_isolated)
            .saturating_sub(clamp_microseconds(origin, cross_origin_isolated)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each time in whole microseconds, clamped.
    fn clamped(microseconds: i64, isolated: bool) -> i64 {
        #[expect(clippy::cast_precision_loss, reason = "test times are small")]
        let ms = microseconds as f64 / 1000.0;
        clamp_microseconds(ms, isolated)
    }

    /// A time is a multiple of the resolution (5 µs isolated, 100 µs
    /// not): the multiple below it, or the next one.
    #[test]
    fn a_time_is_a_multiple_of_the_resolution_next_to_it() {
        for (isolated, resolution) in [(false, 100), (true, 5)] {
            for time in (0..20_000).step_by(7) {
                let clamped = clamped(time, isolated);
                assert_eq!(clamped % resolution, 0, "{time}");
                let below = time - time % resolution;
                assert!(
                    clamped == below || clamped == below + resolution,
                    "{time}: {clamped}"
                );
            }
        }
    }

    /// The same time is clamped the same each time, and a later one never
    /// to before an earlier one's.
    #[test]
    fn clamping_is_the_same_each_time_and_never_runs_back() {
        let mut last = 0;
        for time in 0..50_000 {
            let clamped = clamped(time, false);
            assert_eq!(clamped, self::clamped(time, false), "{time}");
            assert!(clamped >= last, "{time}: {clamped} before {last}");
            last = clamped;
        }
    }

    /// The threshold differs from tick to tick: the middle of a tick goes
    /// up in some and down in others (the jitter), not always one way.
    #[test]
    fn the_threshold_is_jittered() {
        let up = (0..2_000)
            .filter(|tick| {
                let time = tick * 100 + 50;
                clamped(time, false) > time
            })
            .count();
        assert!((400..1_600).contains(&up), "{up} of 2000 went up");
    }

    /// A time before the clock's start is clamped as its magnitude is,
    /// negated.
    #[test]
    fn a_negative_time_is_clamped_as_its_magnitude() {
        for time in (1..5_000).step_by(13) {
            assert_eq!(clamped(-time, false), -clamped(time, false), "{time}");
        }
    }

    /// A time left is floored to the resolution, never past it; none
    /// below 0.
    #[test]
    fn a_time_left_is_never_more_than_left() {
        assert_eq!(floor_remaining(1000.0 / 60.0, false), 16.6);
        assert_eq!(floor_remaining(1000.0 / 60.0, true), 16.665);
        assert_eq!(floor_remaining(16.69, false), 16.6);
        assert_eq!(floor_remaining(50.0, false), 50.0);
        assert_eq!(floor_remaining(0.05, false), 0.0);
        assert_eq!(floor_remaining(-1.0, false), 0.0);
    }

    /// The time since a time origin is the two clamped, in whole
    /// microseconds: a multiple of the resolution, in milliseconds, less
    /// than two ticks from the time (the floors' difference is less than a
    /// tick from it, and each of the two may go up a tick).
    #[test]
    fn the_time_since_an_origin_is_a_multiple_of_the_resolution() {
        for since in [0.0, 1.234_56, 2.2, 1000.0001] {
            let time = coarsen_since(10_024.317_2, since, false);
            assert_eq!((time * 10.0).round() / 10.0, time, "{since}: {time}");
            assert!((time - since).abs() < 0.2, "{since}: {time}");
            let fine = coarsen_since(10_024.317_2, since, true);
            assert_eq!((fine * 200.0).round() / 200.0, fine, "{since}: {fine}");
        }
    }
}
