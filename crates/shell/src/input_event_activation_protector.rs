//! Keeps a click or a key that was meant for something else from answering
//! what came to be under it (Views' `InputEventActivationProtector`): a page
//! has the user click twice, or type, and asks as they do.

use std::time::{Duration, Instant};

/// Tells whether an event on what it protects may not be meant for it.
#[derive(Debug)]
pub struct InputEventActivationProtector {
    /// How long the user is given: nobody who reads it first is as quick.
    interval: Duration,
    /// When it last came to be in front of the user; none if it never did.
    shown: Option<Instant>,
    last_event: Option<Instant>,
}

impl InputEventActivationProtector {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            shown: None,
            last_event: None,
        }
    }

    pub fn set_interval(&mut self, interval: Duration) {
        self.interval = interval;
    }

    /// What it protects is shown, or another in its place.
    pub fn shown(&mut self, now: Instant) {
        self.shown = Some(now);
    }

    /// The window came to the front: what it protects may be under the
    /// pointer only since then.
    pub fn window_activated(&mut self, now: Instant) {
        if let Some(shown) = &mut self.shown {
            *shown = now;
        }
    }

    /// Whether an event at `now` may not be meant for what it protects: it
    /// comes right after that was shown, or right after another event.
    pub fn is_possibly_unintended(&mut self, now: Instant) -> bool {
        let last_event = self.last_event.replace(now);
        let is_right_after = |before: Option<Instant>| {
            before.is_some_and(|before| now.saturating_duration_since(before) < self.interval)
        };
        is_right_after(self.shown) || is_right_after(last_event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_millis(500);

    #[test]
    fn an_event_right_after_it_is_shown_is_not_meant_for_it() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let unintended = |ms| {
            let mut protector = InputEventActivationProtector::new(INTERVAL);
            protector.shown(start);
            protector.is_possibly_unintended(at(ms))
        };
        assert!(unintended(0));
        assert!(unintended(499));
        assert!(!unintended(500));

        // Nor is one right after another, however long that goes on.
        let mut protector = InputEventActivationProtector::new(INTERVAL);
        protector.shown(start);
        assert!(protector.is_possibly_unintended(at(300)));
        assert!(protector.is_possibly_unintended(at(700)));
        assert!(protector.is_possibly_unintended(at(1199)));
        assert!(!protector.is_possibly_unintended(at(1699)));
        // Another in its place: none of those were on it.
        protector.shown(at(1700));
        assert!(!protector.is_possibly_unintended(at(2200)));
    }

    #[test]
    fn the_window_coming_to_the_front_starts_it_over() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut protector = InputEventActivationProtector::new(INTERVAL);
        protector.shown(start);
        protector.window_activated(at(1000));
        assert!(protector.is_possibly_unintended(at(1499)));
        protector.window_activated(at(2000));
        assert!(!protector.is_possibly_unintended(at(2500)));
        // With nothing shown yet there is nothing to protect.
        let mut protector = InputEventActivationProtector::new(INTERVAL);
        protector.window_activated(at(4000));
        assert!(!protector.is_possibly_unintended(at(4001)));
    }

    #[test]
    fn no_interval_protects_nothing() {
        let now = Instant::now();
        let mut protector = InputEventActivationProtector::new(INTERVAL);
        protector.set_interval(Duration::ZERO);
        protector.shown(now);
        assert!(!protector.is_possibly_unintended(now));
        assert!(!protector.is_possibly_unintended(now));
    }
}
