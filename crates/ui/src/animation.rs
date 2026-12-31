//! Values that go to where they should be over some frames (what Chromium's
//! Views do with `gfx::SlideAnimation` and `views::BoundsAnimator`), as
//! springs, SwiftUI's way: each has a target and goes there from where it is
//! and as fast as it goes now, so that another target on the way neither
//! jumps nor stops it.
//!
//! A view keeps its [`Animated`] values, sends them somewhere with
//! [`EventCtx::animate`], and moves them on at each frame
//! ([`View::on_animation_frame`]) with [`EventCtx::advance`]. The tree asks
//! for frames only while one of them is on its way
//! ([`ViewTree::wants_animation_frame`]).
//!
//! [`EventCtx::animate`]: crate::EventCtx::animate
//! [`EventCtx::advance`]: crate::EventCtx::advance
//! [`View::on_animation_frame`]: crate::View::on_animation_frame
//! [`ViewTree::wants_animation_frame`]: crate::ViewTree::wants_animation_frame

use std::f32::consts::TAU;

use base::numerics::f32_from_f64;

/// The longest a frame goes on after the one before, milliseconds: long
/// enough for any motion to end in. The time is Viz's to say, in another
/// process, which could say anything.
const MAX_ELAPSED_MS: f64 = 10_000.0;

/// How a value goes to its target: how long it takes, and what it does to
/// what is seen. Which ones there are is the app's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    duration_ms: f32,
    /// How much of what holds a spring back at its target is missing: 0, it
    /// comes to rest there; 1, it would never.
    bounce: f32,
    kind: MotionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionKind {
    /// Where something is, or how big, CSS px.
    Moves,
    /// How big it is of what it is at last, 1.
    Scales,
    /// How much of it shows, from 0 to 1.
    Fades,
}

impl Motion {
    /// Moves something, or makes it larger or smaller: the value is in CSS
    /// px.
    pub const fn moves(duration_ms: f32) -> Self {
        Self::new(duration_ms, MotionKind::Moves)
    }

    /// Makes something larger or smaller as it is drawn: the value is how
    /// large, 1 as laid out.
    pub const fn scales(duration_ms: f32) -> Self {
        Self::new(duration_ms, MotionKind::Scales)
    }

    /// Shows or hides something where it is: the value is an opacity.
    pub const fn fades(duration_ms: f32) -> Self {
        Self::new(duration_ms, MotionKind::Fades)
    }

    /// `duration_ms` as SwiftUI's springs have it: after that long 1.4 % of
    /// the way is left, not nothing.
    const fn new(duration_ms: f32, kind: MotionKind) -> Self {
        assert!(duration_ms > 0.0, "a motion takes some time");
        Self {
            duration_ms,
            bounce: 0.0,
            kind,
        }
    }

    /// Goes past its target a little and comes back to it, as SwiftUI's
    /// springs with a `bounce` do: by 1.5 % of the way at 0.2.
    #[must_use]
    pub const fn with_bounce(self, bounce: f32) -> Self {
        assert!(bounce >= 0.0 && bounce < 1.0, "a spring that comes to rest");
        Self { bounce, ..self }
    }

    /// How close to its target a value can't be told from it: less than half
    /// a physical px at any scale there is, or a step of a color's.
    fn close(self) -> f32 {
        match self.kind {
            MotionKind::Moves => 0.1,
            // That much of a CSS px at the edge of what is 800 large.
            MotionKind::Scales => 0.1 / 400.0,
            MotionKind::Fades => 1.0 / 255.0,
        }
    }
}

/// What is animated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AnimationMode {
    /// Nothing: every value is at its target at once. For tests and
    /// automation, whose frames shouldn't depend on when they are taken.
    #[default]
    Off,
    /// Only what fades: for a user who asked the system for less motion.
    Reduced,
    /// Everything.
    Full,
}

impl Motion {
    /// Where a spring that would swing at `omega` a millisecond is `t` ms on,
    /// from `x0` off its target at `v0`, and how fast it goes there.
    fn spring(self, x0: f32, v0: f32, omega: f32, t: f32) -> (f32, f32) {
        if self.bounce == 0.0 {
            // x(t) = (x₀ + (v₀ + ω x₀) t) e^(−ω t)
            let c = v0 + omega * x0;
            let decay = (-omega * t).exp();
            return ((x0 + c * t) * decay, (v0 - omega * c * t) * decay);
        }
        // It swings about its target at ω′ = ω √(1 − ζ²), held back by ζ ω:
        // x(t) = (x₀ cos ω′t + (v₀ + ζ ω x₀) / ω′ sin ω′t) e^(−ζ ω t)
        let zeta = 1.0 - self.bounce;
        let held = zeta * omega;
        let swing = omega * (1.0 - zeta * zeta).sqrt();
        let (sin, cos) = (swing * t).sin_cos();
        let decay = (-held * t).exp();
        let x = (x0 * cos + (v0 + held * x0) / swing * sin) * decay;
        let velocity = (v0 * cos - (omega * omega * x0 + held * v0) / swing * sin) * decay;
        (x, velocity)
    }
}

impl AnimationMode {
    pub(crate) fn allows(self, motion: Motion) -> bool {
        match self {
            AnimationMode::Off => false,
            AnimationMode::Reduced => motion.kind == MotionKind::Fades,
            AnimationMode::Full => true,
        }
    }
}

/// From one frame to the next, as the tree hands it to each view that has
/// something on its way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationStep {
    elapsed_ms: f32,
    mode: AnimationMode,
}

impl AnimationStep {
    /// `elapsed_ms` after the frame before: none if the clock went back (a
    /// GPU process started again has another) or it is no number.
    pub(crate) fn new(elapsed_ms: f64, mode: AnimationMode) -> Self {
        let elapsed_ms = if elapsed_ms > 0.0 {
            f32_from_f64(elapsed_ms.min(MAX_ELAPSED_MS))
        } else {
            0.0
        };
        Self { elapsed_ms, mode }
    }
}

/// A value that goes to its target as a spring does: a critically damped
/// one, as soon as it can without going past it, unless its motion has it
/// bounce. What moves in two directions has two.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animated {
    value: f32,
    target: f32,
    /// A millisecond.
    velocity: f32,
    /// How it goes to its target; `None`: it is there.
    motion: Option<Motion>,
}

impl Animated {
    /// At `value`, on its way nowhere.
    pub const fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            velocity: 0.0,
            motion: None,
        }
    }

    /// What it is now: what is drawn. One that bounces, or is sent back while
    /// it is fast, goes a little past its target: clamp it where that would
    /// show.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// Where it goes, or is.
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Whether it is still on its way.
    pub fn is_running(&self) -> bool {
        self.motion.is_some()
    }

    /// At `value` at once.
    pub fn snap_to(&mut self, value: f32) {
        *self = Self::new(value);
    }

    /// What it is measured from moved by `by` the other way: it is as much
    /// further on, and goes on as fast.
    pub(crate) fn shift(&mut self, by: f32) {
        self.value += by;
    }

    /// On its way to `target` from now on, as [`Self::set_target`], or there
    /// at once where `mode` has no such motion.
    pub(crate) fn go_to(&mut self, target: f32, motion: Motion, mode: AnimationMode) {
        if mode.allows(motion) {
            self.set_target(target, motion);
        } else {
            self.snap_to(target);
        }
    }

    /// On its way to `target` from now on, from where it is and as fast as
    /// it goes.
    pub(crate) fn set_target(&mut self, target: f32, motion: Motion) {
        self.target = target;
        self.motion = (self.value != target || self.velocity != 0.0).then_some(motion);
    }

    /// Goes on for a frame. Whether its value changed.
    ///
    /// Where the spring is after some time is worked out from where it is
    /// now, not added up: two steps come to where one twice as long does, so
    /// a display of 60 Hz and one of 120 show the same, and a frame left out
    /// changes nothing after it.
    pub(crate) fn advance(&mut self, step: AnimationStep) -> bool {
        let Some(motion) = self.motion else {
            return false;
        };
        let before = self.value;
        if !step.mode.allows(motion) {
            // The mode changed on the way.
            self.snap_to(self.target);
            return self.value != before;
        }
        let omega = TAU / motion.duration_ms;
        let (x, velocity) = motion.spring(
            self.value - self.target,
            self.velocity,
            omega,
            step.elapsed_ms,
        );
        // The second: how far its speed alone could still take it.
        if x.abs() < motion.close() && (velocity / omega).abs() < motion.close() {
            self.snap_to(self.target);
        } else {
            self.value = self.target + x;
            self.velocity = velocity;
        }
        self.value != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOVE: Motion = Motion::moves(200.0);
    const FADE: Motion = Motion::fades(200.0);

    const POP: Motion = Motion::scales(320.0).with_bounce(0.2);

    fn step(elapsed_ms: f64) -> AnimationStep {
        AnimationStep::new(elapsed_ms, AnimationMode::Full)
    }

    /// From 0 on its way to 100.
    fn moving() -> Animated {
        let mut value = Animated::new(0.0);
        value.set_target(100.0, MOVE);
        value
    }

    fn assert_close(a: f32, b: f32, within: f32) {
        assert!((a - b).abs() <= within, "{a} is not {b}");
    }

    #[test]
    fn a_spring_has_gone_as_far_as_its_duration_says() {
        for (elapsed, left) in [(50.0, 53.4), (100.0, 17.9), (200.0, 1.36), (300.0, 0.0)] {
            let mut value = moving();
            assert!(value.advance(step(elapsed)));
            assert_close(100.0 - value.value(), left, 0.1);
        }
    }

    #[test]
    fn from_rest_it_comes_to_its_target_never_past_it_and_stops_there() {
        let mut value = moving();
        let mut last = 0.0;
        let mut frames = 0;
        while value.is_running() {
            value.advance(step(1000.0 / 60.0));
            assert!(value.value() > last && value.value() <= 100.0);
            last = value.value();
            frames += 1;
        }
        assert_eq!(value.value(), 100.0);
        // Some 1.5 times its duration.
        assert!((15..=20).contains(&frames), "{frames}");
        // There, it goes nowhere.
        assert!(!value.advance(step(16.0)));
        assert_eq!(value, Animated::new(100.0));
    }

    #[test]
    fn two_steps_come_to_where_one_twice_as_long_does() {
        let (mut at_60, mut at_120) = (moving(), moving());
        for _ in 0..8 {
            at_60.advance(step(1000.0 / 60.0));
            at_120.advance(step(1000.0 / 120.0));
            at_120.advance(step(1000.0 / 120.0));
            assert_close(at_60.value(), at_120.value(), 1e-2);
        }
        assert!(at_60.is_running() && at_120.is_running());
    }

    #[test]
    fn another_target_on_the_way_changes_neither_where_it_is_nor_its_speed() {
        let mut value = moving();
        value.advance(step(40.0));
        let before = value;
        value.set_target(0.0, MOVE);
        assert_eq!(value.value(), before.value());
        // On for a moment as it went, before it turns back.
        let mut on = before;
        on.advance(step(0.5));
        value.advance(step(0.5));
        assert!(value.value() > before.value());
        assert_close(value.value(), on.value(), 0.05);
        while value.is_running() {
            value.advance(step(8.0));
        }
        assert_eq!(value.value(), 0.0);
    }

    #[test]
    fn one_that_passes_its_target_fast_isn_t_there_yet() {
        let mut value = moving();
        value.advance(step(30.0));
        // Where it is, but not at rest.
        let here = value.value();
        value.set_target(here, MOVE);
        assert!(value.is_running());
        // Hardly past it, too close to tell from it.
        value.advance(step(0.01));
        assert_close(value.value(), here, 0.05);
        assert!(value.is_running());
        value.advance(step(4.0));
        assert!(value.value() > here + 1.0 && value.is_running());
    }

    #[test]
    fn one_that_bounces_goes_a_little_past_its_target_once_and_comes_to_rest() {
        let mut value = Animated::new(0.0);
        value.set_target(1.0, POP);
        let (mut most, mut frames) = (0.0_f32, 0);
        let mut passed_at = None;
        while value.is_running() {
            let before = value;
            value.advance(step(4.0));
            // Its speed is how fast its value changes.
            let slope = (value.value() - before.value()) / 4.0;
            let speed = f32::midpoint(before.velocity, value.velocity);
            assert_close(slope, speed, 2e-4);
            most = most.max(value.value());
            frames += 1;
            if value.value() > 1.0 {
                passed_at.get_or_insert(frames * 4);
            }
            assert!(value.value() > 0.0 && frames < 300);
        }
        // e^(−π ζ / √(1 − ζ²)) of the way, at ζ = 0.8.
        assert_close(most, 1.0152, 2e-4);
        // At (π − acos ζ) / ω′.
        assert_eq!(passed_at, Some(216));
        assert_eq!(value, Animated::new(1.0));
        assert!((350..=600).contains(&(frames * 4)), "{frames}");
    }

    #[test]
    fn one_that_bounces_takes_the_same_way_at_60_and_120_hz_and_turns_back_smoothly() {
        let mut at_60 = Animated::new(0.0);
        at_60.set_target(1.0, POP);
        let mut at_120 = at_60;
        for _ in 0..12 {
            at_60.advance(step(1000.0 / 60.0));
            at_120.advance(step(1000.0 / 120.0));
            at_120.advance(step(1000.0 / 120.0));
            assert_close(at_60.value(), at_120.value(), 1e-4);
        }
        // Another motion on the way takes over its place and its speed.
        let mut value = Animated::new(0.0);
        value.set_target(1.0, POP);
        value.advance(step(80.0));
        let (before, mut on) = (value, value);
        value.set_target(0.0, FADE);
        value.advance(step(0.5));
        on.advance(step(0.5));
        assert!(value.value() > before.value());
        assert_close(value.value(), on.value(), 1e-3);
    }

    #[test]
    fn a_value_sent_where_it_is_stays_there() {
        let mut value = Animated::new(1.0);
        value.set_target(1.0, FADE);
        assert!(!value.is_running());
        assert!(!value.advance(step(16.0)));
    }

    #[test]
    fn a_clock_that_goes_back_or_says_nothing_moves_nothing_and_a_long_wait_ends_it() {
        for elapsed in [0.0, -5000.0, f64::NEG_INFINITY, f64::NAN] {
            let mut value = moving();
            value.advance(step(30.0));
            let before = value;
            assert!(!value.advance(step(elapsed)), "{elapsed}");
            assert_eq!(value, before);
        }
        for elapsed in [2000.0, 1e300, f64::INFINITY] {
            let mut value = moving();
            assert!(value.advance(step(elapsed)), "{elapsed}");
            assert_eq!(value, Animated::new(100.0));
        }
    }

    #[test]
    fn a_fade_goes_on_until_no_color_would_change() {
        let mut value = Animated::new(1.0);
        value.set_target(0.0, FADE);
        while value.is_running() {
            value.advance(step(4.0));
            // Only the end itself is less than a step of a color's.
            assert!(value.value() == 0.0 || value.value() >= 1.0 / 255.0 / 2.0);
        }
        let mut value = Animated::new(1.0);
        value.set_target(0.0, FADE);
        value.advance(step(200.0));
        assert!(value.is_running(), "1.4 % is still seen");
    }

    #[test]
    fn a_mode_that_doesn_t_allow_it_ends_it_at_the_next_frame() {
        assert!(!AnimationMode::Reduced.allows(POP));
        assert!(AnimationMode::Full.allows(POP));
        for (mode, moves, fades) in [
            (AnimationMode::Off, false, false),
            (AnimationMode::Reduced, false, true),
            (AnimationMode::Full, true, true),
        ] {
            for (motion, runs) in [(MOVE, moves), (FADE, fades)] {
                assert_eq!(mode.allows(motion), runs);
                let mut value = Animated::new(0.0);
                value.set_target(1000.0, motion);
                assert!(value.advance(AnimationStep::new(10.0, mode)));
                assert_eq!(value.is_running(), runs, "{mode:?} {motion:?}");
                assert_eq!(value.value() == 1000.0, !runs);
            }
        }
    }
}
