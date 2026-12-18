//! Pure-math smooth scroll animation curve (`cc::ScrollOffsetAnimationCurve`).
//!
//! Shared by the compositor (`ScrollAnimator`) and the renderer main thread
//! (fallback for non-composited scrollers such as `overflow: hidden`) so both
//! paths produce identical motion, adaptive duration, and velocity-preserving
//! retargeting.

use std::time::{Duration, Instant};

use gfx::PointF;

/// Minimum smooth scroll duration (150 ms) so short 1-notch wheel steps stay
/// crisp without feeling sluggish.
pub const MIN_SCROLL_DURATION: Duration = Duration::from_millis(150);

/// Maximum smooth scroll duration (350 ms) so long jumps (`Home`/`End` or
/// full-page anchors) finish promptly.
pub const MAX_SCROLL_DURATION: Duration = Duration::from_millis(350);

/// Distance-to-duration scale factor: `sqrt(distance_px) * 14.0` ms clamped to
/// `[150 ms, 350 ms]`.
const DURATION_SCALE_MS_PER_SQRT_PX: f64 = 14.0;

/// Distances below this threshold (CSS px) snap directly to the target without
/// running a multi-frame animation.
const SETTLE_EPSILON: f32 = 0.25;

/// Maximum normalized initial slope accepted during retargeting so control
/// point `x1` never collapses toward zero.
const MAX_INITIAL_SLOPE: f64 = 6.0;

/// Unit-square cubic Bézier timing function from `(0, 0)` to `(1, 1)` with
/// control points `(x1, y1)` and `(x2, y2)` (`gfx::CubicBezier`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct CubicBezier {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl CubicBezier {
    /// Standard CSS `ease` / Blink `ScrollOffsetAnimationCurve` curve:
    /// `cubic-bezier(0.25, 0.1, 0.25, 1.0)`.
    const EASE: Self = Self {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    };

    /// Constructs a monotone ease-out curve whose initial slope `dy/dx` at
    /// `x = 0` matches `initial_slope`, falling back to [`Self::EASE`] when
    /// stopped or reversing (`initial_slope <= 0`).
    fn with_initial_slope(initial_slope: f64) -> Self {
        if !initial_slope.is_finite() || initial_slope <= 0.0 {
            return Self::EASE;
        }
        let slope = initial_slope.min(MAX_INITIAL_SLOPE);
        // Keeping `x1 <= 0.25`, `y1 <= 0.75`, `x2 = 0.25`, `y2 = 1.0` ensures
        // both `x(t)` and `y(t)` are monotonically increasing on `[0, 1]` with
        // zero overshoot and exact initial tangent `y1 / x1 = slope`.
        let x1 = 0.25_f64.min(0.75 / slope);
        let y1 = (slope * x1).clamp(0.0, 0.75);
        Self {
            x1,
            y1,
            x2: 0.25,
            y2: 1.0,
        }
    }

    fn sample_x(self, t: f64) -> f64 {
        let ax = 3.0 * self.x1 - 3.0 * self.x2 + 1.0;
        let bx = 3.0 * self.x2 - 6.0 * self.x1;
        let cx = 3.0 * self.x1;
        ((ax * t + bx) * t + cx) * t
    }

    fn sample_x_deriv(self, t: f64) -> f64 {
        let ax = 3.0 * self.x1 - 3.0 * self.x2 + 1.0;
        let bx = 3.0 * self.x2 - 6.0 * self.x1;
        let cx = 3.0 * self.x1;
        (3.0 * ax * t + 2.0 * bx) * t + cx
    }

    fn sample_y(self, t: f64) -> f64 {
        let ay = 3.0 * self.y1 - 3.0 * self.y2 + 1.0;
        let by = 3.0 * self.y2 - 6.0 * self.y1;
        let cy = 3.0 * self.y1;
        ((ay * t + by) * t + cy) * t
    }

    fn sample_y_deriv(self, t: f64) -> f64 {
        let ay = 3.0 * self.y1 - 3.0 * self.y2 + 1.0;
        let by = 3.0 * self.y2 - 6.0 * self.y1;
        let cy = 3.0 * self.y1;
        (3.0 * ay * t + 2.0 * by) * t + cy
    }

    /// Solves `sample_x(t) = x` for `t` in `[0, 1]`.
    fn solve_t(self, x: f64) -> f64 {
        let mut t = x;
        for _ in 0..8 {
            let err = self.sample_x(t) - x;
            if err.abs() < 1e-7 {
                return t;
            }
            let deriv = self.sample_x_deriv(t);
            if deriv.abs() < 1e-6 {
                break;
            }
            let next = t - err / deriv;
            if !(0.0..=1.0).contains(&next) {
                break;
            }
            t = next;
        }
        // Bisection fallback guarantees convergence on any valid monotone curve.
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        t = x.clamp(0.0, 1.0);
        for _ in 0..40 {
            let val = self.sample_x(t);
            if (val - x).abs() < 1e-7 {
                return t;
            }
            if val < x {
                lo = t;
            } else {
                hi = t;
            }
            t = 0.5 * (lo + hi);
        }
        t
    }

    fn evaluate(self, u: f64) -> f64 {
        if u <= 0.0 {
            return 0.0;
        }
        if u >= 1.0 {
            return 1.0;
        }
        self.sample_y(self.solve_t(u)).clamp(0.0, 1.0)
    }

    /// Returns `dy/dx` at normalized progress `u` in `[0, 1]`.
    fn slope_at(self, u: f64) -> f64 {
        if u <= 0.0 {
            return if self.x1 > 0.0 {
                self.y1 / self.x1
            } else {
                0.0
            };
        }
        if u >= 1.0 {
            return 0.0;
        }
        let t = self.solve_t(u);
        let dx = self.sample_x_deriv(t);
        if dx.abs() < 1e-7 {
            return 0.0;
        }
        self.sample_y_deriv(t) / dx
    }
}

/// Active smooth scroll animation segment from `start` to `target`
/// (`cc::ScrollOffsetAnimationCurve`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollCurve {
    start: PointF,
    target: PointF,
    start_time: Instant,
    duration: Duration,
    timing: CubicBezier,
}

impl ScrollCurve {
    /// Computes the distance-adaptive duration for a scroll displacement
    /// `delta` (CSS px), clamped to `[MIN_SCROLL_DURATION, MAX_SCROLL_DURATION]`.
    pub fn adaptive_duration(delta: PointF) -> Duration {
        let dist = f64::from(delta.x).hypot(f64::from(delta.y));
        if !dist.is_finite() || dist <= 0.0 {
            return MIN_SCROLL_DURATION;
        }
        let min_ms = MIN_SCROLL_DURATION.as_secs_f64() * 1000.0;
        let max_ms = MAX_SCROLL_DURATION.as_secs_f64() * 1000.0;
        let ms = (dist.sqrt() * DURATION_SCALE_MS_PER_SQRT_PX).clamp(min_ms, max_ms);
        Duration::from_secs_f64(ms / 1000.0)
    }

    /// Starts a fresh smooth scroll curve from `start` to `target` at
    /// `start_time`.
    pub fn new(start: PointF, target: PointF, start_time: Instant) -> Self {
        let delta = PointF::new(target.x - start.x, target.y - start.y);
        let dist = f64::from(delta.x).hypot(f64::from(delta.y));
        let duration = if !dist.is_finite() || dist < f64::from(SETTLE_EPSILON) {
            Duration::ZERO
        } else {
            Self::adaptive_duration(delta)
        };
        Self {
            start,
            target,
            start_time,
            duration,
            timing: CubicBezier::EASE,
        }
    }

    /// The final destination offset (CSS px).
    pub fn target(&self) -> PointF {
        self.target
    }

    /// Whether the curve has reached its destination by `now`.
    pub fn is_finished(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start_time) >= self.duration
    }

    /// Evaluates the offset at `now` and returns `(offset, finished)`.
    pub fn sample(&self, now: Instant) -> (PointF, bool) {
        if self.duration.is_zero() {
            return (self.target, true);
        }
        let elapsed = now.saturating_duration_since(self.start_time);
        if elapsed >= self.duration {
            return (self.target, true);
        }
        if elapsed.is_zero() {
            return (self.start, false);
        }
        let u = elapsed.as_secs_f64() / self.duration.as_secs_f64();
        let p = self.timing.evaluate(u);
        let x = f64::from(self.start.x) + f64::from(self.target.x - self.start.x) * p;
        let y = f64::from(self.start.y) + f64::from(self.target.y - self.start.y) * p;
        (
            PointF::new(
                base::numerics::f32_from_f64(x),
                base::numerics::f32_from_f64(y),
            ),
            false,
        )
    }

    /// Instantaneous velocity at `now`, in CSS px per second.
    pub fn velocity(&self, now: Instant) -> PointF {
        if self.duration.is_zero() {
            return PointF::new(0.0, 0.0);
        }
        let elapsed = now.saturating_duration_since(self.start_time);
        if elapsed >= self.duration {
            return PointF::new(0.0, 0.0);
        }
        let dur_secs = self.duration.as_secs_f64();
        if dur_secs <= 0.0 {
            return PointF::new(0.0, 0.0);
        }
        let u = elapsed.as_secs_f64() / dur_secs;
        let scale = self.timing.slope_at(u) / dur_secs;
        PointF::new(
            base::numerics::f32_from_f64(f64::from(self.target.x - self.start.x) * scale),
            base::numerics::f32_from_f64(f64::from(self.target.y - self.start.y) * scale),
        )
    }

    /// Retargets this running animation to `new_target` at `now`, preserving
    /// the current position and velocity tangent (`ScrollOffsetAnimationCurve::UpdateTarget`).
    pub fn retarget(&mut self, now: Instant, new_target: PointF) {
        let (cur, _) = self.sample(now);
        let vel = self.velocity(now);
        let dx = f64::from(new_target.x - cur.x);
        let dy = f64::from(new_target.y - cur.y);
        let dist_sq = dx * dx + dy * dy;
        let eps = f64::from(SETTLE_EPSILON);
        if !dist_sq.is_finite() || dist_sq < eps * eps {
            self.start = cur;
            self.target = new_target;
            self.start_time = now;
            self.duration = Duration::ZERO;
            self.timing = CubicBezier::EASE;
            return;
        }
        let new_duration =
            Self::adaptive_duration(PointF::new(new_target.x - cur.x, new_target.y - cur.y));
        let dot = f64::from(vel.x) * dx + f64::from(vel.y) * dy;
        let initial_slope = (dot * new_duration.as_secs_f64()) / dist_sq;
        self.start = cur;
        self.target = new_target;
        self.start_time = now;
        self.duration = new_duration;
        self.timing = CubicBezier::with_initial_slope(initial_slope);
    }

    /// Clamps `target` and `start` to updated scroll limits (e.g. after layout
    /// shrinks content during an active smooth scroll).
    pub fn clamp_to(&mut self, clamp: impl Fn(PointF) -> PointF) {
        self.start = clamp(self.start);
        self.target = clamp(self.target);
        let dx = f64::from(self.target.x - self.start.x);
        let dy = f64::from(self.target.y - self.start.y);
        let eps = f64::from(SETTLE_EPSILON);
        if !dx.is_finite() || !dy.is_finite() || dx * dx + dy * dy < eps * eps {
            self.duration = Duration::ZERO;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_duration_scales_with_distance_and_clamps() {
        assert_eq!(
            ScrollCurve::adaptive_duration(PointF::new(0.0, 40.0)),
            MIN_SCROLL_DURATION
        );
        let medium = ScrollCurve::adaptive_duration(PointF::new(0.0, 300.0));
        assert!(medium > MIN_SCROLL_DURATION && medium < MAX_SCROLL_DURATION);
        assert_eq!(
            ScrollCurve::adaptive_duration(PointF::new(0.0, 5000.0)),
            MAX_SCROLL_DURATION
        );
    }

    #[test]
    fn fresh_curve_is_monotone_and_lands_exactly_on_target() {
        let t0 = Instant::now();
        let curve = ScrollCurve::new(PointF::new(10.0, 20.0), PointF::new(110.0, 520.0), t0);
        let (p0, done0) = curve.sample(t0);
        assert_eq!(p0, PointF::new(10.0, 20.0));
        assert!(!done0);

        let mut prev = p0;
        for step in 1..=20 {
            let dt = Duration::from_secs_f64(curve.duration.as_secs_f64() * f64::from(step) / 20.0);
            let (p, done) = curve.sample(t0 + dt);
            assert!(
                p.x >= prev.x && p.x <= 110.0,
                "x monotone: {prev:?} -> {p:?}"
            );
            assert!(
                p.y >= prev.y && p.y <= 520.0,
                "y monotone: {prev:?} -> {p:?}"
            );
            if step < 20 {
                assert!(!done);
            } else {
                assert!(done);
                assert_eq!(p, PointF::new(110.0, 520.0));
            }
            prev = p;
        }
    }

    #[test]
    fn retarget_preserves_position_velocity_and_avoids_overshoot() {
        let t0 = Instant::now();
        let mut curve = ScrollCurve::new(PointF::new(0.0, 0.0), PointF::new(0.0, 200.0), t0);
        let mid = t0 + Duration::from_millis(60);
        let (pos_before, done) = curve.sample(mid);
        assert!(!done);
        let vel_before = curve.velocity(mid);
        assert!(vel_before.y > 0.0);

        curve.retarget(mid, PointF::new(0.0, 450.0));
        let (pos_after, done_after) = curve.sample(mid);
        assert!(!done_after);
        assert_eq!(pos_after, pos_before);
        let vel_after = curve.velocity(mid);
        assert!(
            (vel_after.y - vel_before.y).abs() < 1.0,
            "velocity should stay continuous across retarget: {vel_before:?} vs {vel_after:?}"
        );

        let mut prev_y = pos_after.y;
        for step in 1..=30 {
            let dt = Duration::from_secs_f64(curve.duration.as_secs_f64() * f64::from(step) / 30.0);
            let (p, _) = curve.sample(mid + dt);
            assert!(
                p.y >= prev_y - 1e-4 && p.y <= 450.0 + 1e-4,
                "retargeted curve must not dip or overshoot: {prev_y} -> {}",
                p.y
            );
            prev_y = p.y;
        }
        let (end, finished) = curve.sample(mid + curve.duration);
        assert!(finished);
        assert_eq!(end, PointF::new(0.0, 450.0));
    }

    #[test]
    fn retarget_reversal_moves_monotonically_without_overshoot() {
        let t0 = Instant::now();
        let mut curve = ScrollCurve::new(PointF::new(0.0, 0.0), PointF::new(0.0, 400.0), t0);
        let mid = t0 + Duration::from_millis(80);
        let (pos, _) = curve.sample(mid);
        curve.retarget(mid, PointF::new(0.0, 0.0));

        let mut prev_y = pos.y;
        for step in 1..=20 {
            let dt = Duration::from_secs_f64(curve.duration.as_secs_f64() * f64::from(step) / 20.0);
            let (p, _) = curve.sample(mid + dt);
            assert!(
                p.y <= prev_y + 1e-4 && p.y >= -1e-4,
                "reversed curve must move cleanly toward 0: {prev_y} -> {}",
                p.y
            );
            prev_y = p.y;
        }
        let (end, finished) = curve.sample(mid + curve.duration);
        assert!(finished);
        assert_eq!(end, PointF::new(0.0, 0.0));
    }
}
