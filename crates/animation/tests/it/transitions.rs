//! CSS transitions (css-transitions 1, "Starting of transitions", and 2,
//! "Transition Events"): what a style change starts, replaces, reverses
//! and cancels, the values they give, and their events.

use std::sync::Arc;

use animation::{AnimationEvent, ElementAnimations, Owner, TransitionEventKind};
use computed_style::{
    ComputedStyle, ContentVisibility, EasingFunction, LengthPercentage, Position, Size,
    TransitionBehavior, TransitionProperty, Transitions,
};
use css::properties::LonghandId;

/// A style with `width: {width}px` and `transition: {property}
/// {duration}s linear {delay}s`.
fn styled(width: f32, property: &str, duration: f32, delay: f32) -> Arc<ComputedStyle> {
    let mut style = ComputedStyle::initial();
    style.box_data_mut().width = Size::Px(width);
    style.transitions = transitions(&[property], duration, delay);
    Arc::new(style)
}

fn transitions(properties: &[&str], duration: f32, delay: f32) -> Arc<Transitions> {
    Arc::new(Transitions {
        property: properties
            .iter()
            .map(|&name| match name {
                "all" => TransitionProperty::All,
                "none" => TransitionProperty::None,
                name => TransitionProperty::Name(name.into()),
            })
            .collect(),
        duration: Arc::new([duration]),
        timing_function: Arc::new([EasingFunction::Linear]),
        delay: Arc::new([delay]),
        behavior: Arc::new([TransitionBehavior::Normal]),
    })
}

fn width(style: &ComputedStyle) -> f32 {
    match &style.box_data.width {
        Size::Px(px) => *px,
        other => panic!("{other:?}"),
    }
}

/// An element's transitions and what they send, as a frame loop would
/// drive them.
struct Element {
    animations: ElementAnimations,
    /// Its style with its transitions.
    style: Arc<ComputedStyle>,
    /// Its style without them.
    base: Arc<ComputedStyle>,
    order: u64,
    events: Vec<AnimationEvent>,
}

impl Element {
    fn new(style: Arc<ComputedStyle>) -> Self {
        Self {
            animations: ElementAnimations::default(),
            base: style.clone(),
            style,
            order: 0,
            events: Vec::new(),
        }
    }

    /// A style change at `now` to `after`, in the lifecycle of the frame at
    /// `now`, which starts the new transitions: the style is then the new
    /// one with its transitions.
    fn change(&mut self, after: Arc<ComputedStyle>, now: f64) {
        self.animations
            .style_change(&self.style, &after, now, &mut self.order, &mut self.events);
        self.style = Arc::new(self.animations.apply(now, &after));
        self.base = after;
        self.animations.commit_pending(now, &mut self.events);
    }

    fn tick(&mut self, now: f64) {
        self.animations.tick(now, &mut self.events);
        self.style = Arc::new(self.animations.apply(now, &self.base));
    }

    /// The events since the last call: their kind and elapsed time.
    fn take_events(&mut self) -> Vec<(TransitionEventKind, f64)> {
        std::mem::take(&mut self.events)
            .into_iter()
            .filter_map(|e| match e {
                AnimationEvent::Transition(e) => Some((e.kind, e.elapsed_time)),
                AnimationEvent::Animation(e) => panic!("no CSS animations here: {e:?}"),
                AnimationEvent::Playback(_) => None,
            })
            .collect()
    }
}

use TransitionEventKind::*;

#[test]
fn a_change_starts_a_transition() {
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 1000.0);
    assert!(e.animations.is_running());
    assert_eq!(width(&e.style), 0.0, "the start value at its start");
    e.tick(1250.0);
    assert_eq!(width(&e.style), 25.0);
    assert_eq!(e.take_events(), [(Run, 0.0), (Start, 0.0)]);
    e.tick(2000.0);
    assert_eq!(width(&e.style), 100.0, "done: the base value");
    assert_eq!(e.take_events(), [(End, 1.0)]);
    assert!(!e.animations.is_running());
    // Done, the same end value again starts nothing.
    e.change(styled(100.0, "width", 1.0, 0.0), 2500.0);
    assert!(!e.animations.is_running());
    // Another one starts another, from the done one's end: nothing to
    // cancel, it left.
    e.change(styled(200.0, "width", 1.0, 0.0), 3000.0);
    assert!(e.animations.is_running());
    e.tick(3000.0);
    assert_eq!(e.take_events(), [(Run, 0.0), (Start, 0.0)]);
}

/// A transition that completed isn't started again from a value the
/// style kept from before it completed (its last frame's).
#[test]
fn a_completed_transition_isnt_started_again() {
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(990.0);
    assert_eq!(width(&e.style), 99.0);
    // Completed, with no new style made.
    e.animations.tick(1000.0, &mut e.events);
    e.change(styled(100.0, "width", 1.0, 0.0), 1000.0);
    assert!(!e.animations.is_running());
    // Canceling forgets it.
    assert!(!e.animations.is_empty());
    e.animations.cancel_all(1000.0, &mut e.events);
    assert!(e.animations.is_empty());
}

#[test]
fn what_starts_nothing() {
    let start = |before: Arc<ComputedStyle>, after: Arc<ComputedStyle>| {
        let mut e = Element::new(before);
        e.change(after, 0.0);
        e.animations.is_running()
    };
    // The same value.
    assert!(!start(
        styled(0.0, "width", 1.0, 0.0),
        styled(0.0, "width", 1.0, 0.0)
    ));
    // No time: the duration and delay add up to 0 or less.
    assert!(!start(
        styled(0.0, "width", 0.0, 0.0),
        styled(9.0, "width", 0.0, 0.0)
    ));
    assert!(!start(
        styled(0.0, "width", 1.0, -1.0),
        styled(9.0, "width", 1.0, -1.0)
    ));
    assert!(start(
        styled(0.0, "width", 0.0, 1.0),
        styled(9.0, "width", 0.0, 1.0)
    ));
    // Another property.
    assert!(!start(
        styled(0.0, "height", 1.0, 0.0),
        styled(9.0, "height", 1.0, 0.0)
    ));
    assert!(!start(
        styled(0.0, "none", 1.0, 0.0),
        styled(9.0, "none", 1.0, 0.0)
    ));
    // The after-change style's `transition` counts, not the before's.
    assert!(start(
        styled(0.0, "none", 1.0, 0.0),
        styled(9.0, "width", 1.0, 0.0)
    ));
    assert!(!start(
        styled(0.0, "width", 1.0, 0.0),
        styled(9.0, "none", 1.0, 0.0)
    ));
    // `auto` against a length doesn't interpolate.
    let mut auto = (*styled(0.0, "width", 1.0, 0.0)).clone();
    auto.box_data_mut().width = Size::Auto;
    assert!(!start(Arc::new(auto), styled(9.0, "width", 1.0, 0.0)));
}

/// A discrete property transitions with `allow-discrete` only, as a
/// step halfway.
#[test]
fn allow_discrete() {
    let positioned = |position: Position, behavior: TransitionBehavior| {
        let mut style = ComputedStyle::initial();
        style.position = position;
        style.transitions = transitions(&["position"], 1.0, 0.0);
        style.transitions_mut().behavior = Arc::new([behavior]);
        Arc::new(style)
    };
    let mut e = Element::new(positioned(Position::Static, TransitionBehavior::Normal));
    e.change(
        positioned(Position::Absolute, TransitionBehavior::Normal),
        0.0,
    );
    assert!(!e.animations.is_running());
    let mut e = Element::new(positioned(
        Position::Static,
        TransitionBehavior::AllowDiscrete,
    ));
    e.change(
        positioned(Position::Absolute, TransitionBehavior::AllowDiscrete),
        0.0,
    );
    assert!(e.animations.is_running());
    e.tick(400.0);
    assert_eq!(e.style.position, Position::Static);
    e.tick(600.0);
    assert_eq!(e.style.position, Position::Absolute);
    // `auto` against a length too: a step of `width`.
    let mut auto = (*styled(0.0, "width", 1.0, 0.0)).clone();
    auto.box_data_mut().width = Size::Auto;
    auto.transitions_mut().behavior = Arc::new([TransitionBehavior::AllowDiscrete]);
    let mut wide = (*styled(100.0, "width", 1.0, 0.0)).clone();
    wide.transitions_mut().behavior = Arc::new([TransitionBehavior::AllowDiscrete]);
    let mut e = Element::new(Arc::new(auto));
    e.change(Arc::new(wide), 0.0);
    assert!(e.animations.is_running());
    e.tick(400.0);
    assert_eq!(e.style.box_data.width, Size::Auto);
    e.tick(600.0);
    assert_eq!(width(&e.style), 100.0);
}

/// `content-visibility` transitions with `allow-discrete` only too, but
/// shows for all of it, to `hidden` and from it (css-contain 2, 4.1).
#[test]
fn content_visibility_shows_while_it_transitions() {
    use ContentVisibility::{Hidden, Visible};
    let styled = |visibility, behavior| {
        let mut style = ComputedStyle::initial();
        style.rare_mut().content_visibility = visibility;
        style.transitions = transitions(&["content-visibility"], 1.0, 0.0);
        style.transitions_mut().behavior = Arc::new([behavior]);
        Arc::new(style)
    };
    for (from, to) in [(Hidden, Visible), (Visible, Hidden)] {
        let mut e = Element::new(styled(from, TransitionBehavior::Normal));
        e.change(styled(to, TransitionBehavior::Normal), 0.0);
        assert!(!e.animations.is_running());
        let mut e = Element::new(styled(from, TransitionBehavior::AllowDiscrete));
        e.change(styled(to, TransitionBehavior::AllowDiscrete), 0.0);
        for ms in [100.0, 600.0, 900.0] {
            e.tick(ms);
            assert_eq!(e.style.rare.content_visibility, Visible, "{to:?} {ms}");
        }
        e.tick(1100.0);
        assert_eq!(e.style.rare.content_visibility, to);
        assert!(!e.animations.is_running());
    }
}

/// A new transition is pending until a frame shows it: at its start
/// value, sending only `transitionrun` (and `transitioncancel` if canceled
/// then); then its time counts from that frame's, however late (script
/// started it between frames, a while after the last).
#[test]
fn pending_until_a_frame() {
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.animations.style_change(
        &e.style.clone(),
        &styled(100.0, "width", 1.0, 0.0),
        0.0,
        &mut e.order,
        &mut e.events,
    );
    e.base = styled(100.0, "width", 1.0, 0.0);
    assert_eq!(e.animations.transitions[0].playback.start_time, None);
    assert_eq!(
        width(&e.animations.apply(5000.0, &e.base)),
        0.0,
        "at its start"
    );
    e.animations.tick(5000.0, &mut e.events);
    assert_eq!(e.take_events(), [(Run, 0.0)], "idle to pending");
    e.animations.tick(5100.0, &mut e.events);
    assert_eq!(e.take_events(), [], "it waits");
    assert!(e.animations.commit_pending(5000.0, &mut e.events));
    assert!(
        !e.animations.commit_pending(6000.0, &mut e.events),
        "started already"
    );
    e.tick(5250.0);
    assert_eq!(width(&e.style), 25.0);
    assert_eq!(e.take_events(), [(Start, 0.0)]);
    // Canceled while pending, once it ran.
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    let after = styled(100.0, "width", 1.0, 0.0);
    e.animations
        .style_change(&e.style.clone(), &after, 0.0, &mut e.order, &mut e.events);
    e.animations.tick(16.0, &mut e.events);
    e.animations.cancel_all(16.0, &mut e.events);
    assert_eq!(e.take_events(), [(Run, 0.0), (Cancel, 0.0)]);
}

/// Before its delay it holds the start value (it fills backwards).
#[test]
fn delays() {
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.5));
    e.change(styled(100.0, "width", 1.0, 0.5), 0.0);
    e.tick(250.0);
    assert_eq!(width(&e.style), 0.0);
    assert_eq!(e.take_events(), [(Run, 0.0)]);
    e.tick(1000.0);
    assert_eq!(width(&e.style), 50.0);
    assert_eq!(e.take_events(), [(Start, 0.0)]);
    // A negative delay starts partway through: the events' elapsed time
    // too.
    let mut e = Element::new(styled(0.0, "width", 1.0, -0.25));
    e.change(styled(100.0, "width", 1.0, -0.25), 0.0);
    assert_eq!(width(&e.style), 25.0);
    e.tick(0.0);
    assert_eq!(e.take_events(), [(Run, 0.25), (Start, 0.25)]);
    e.tick(750.0);
    assert_eq!(e.take_events(), [(End, 1.0)]);
}

/// A new end value while running: canceled, and a new one from the
/// current value.
#[test]
fn a_new_end_value_replaces_the_transition() {
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(500.0);
    e.take_events();
    e.change(styled(200.0, "width", 1.0, 0.0), 500.0);
    assert_eq!(e.take_events(), [(Cancel, 0.5)]);
    assert_eq!(width(&e.style), 50.0, "from where it was");
    e.tick(1000.0);
    assert_eq!(width(&e.style), 125.0);
    assert_eq!(e.animations.transitions.len(), 1);
    // The same end value leaves it running.
    e.change(styled(200.0, "width", 1.0, 0.0), 1000.0);
    assert!(e.take_events().iter().all(|(kind, _)| *kind != Cancel));
    assert_eq!(e.animations.transitions[0].playback.start_time, Some(500.0));
}

/// Back to the start value while running: as far back as it got, in as
/// much of the duration (the reversing shortening factor).
#[test]
fn reversing_is_shorter() {
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(250.0);
    e.change(styled(0.0, "width", 1.0, 0.0), 250.0);
    let t = &e.animations.transitions[0];
    assert_eq!(t.timing.duration, 250.0, "a quarter of the way back");
    e.tick(375.0);
    assert_eq!(width(&e.style), 12.5);
    e.tick(500.0);
    assert_eq!(width(&e.style), 0.0);
    assert!(!e.animations.is_running());
    // Reversing a reversal: by the product of how far each got.
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(500.0);
    e.change(styled(0.0, "width", 1.0, 0.0), 500.0);
    assert_eq!(e.animations.transitions[0].timing.duration, 500.0);
    e.tick(750.0);
    e.change(styled(100.0, "width", 1.0, 0.0), 750.0);
    // Halfway through the 0.5 back: 0.5 * 0.5 + 1 - 0.5.
    assert_eq!(e.animations.transitions[0].timing.duration, 750.0);
}

#[test]
fn cancels() {
    // No longer listed.
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(200.0);
    e.take_events();
    e.change(styled(100.0, "none", 1.0, 0.0), 300.0);
    assert!(!e.animations.is_running());
    assert_eq!(e.take_events(), [(Cancel, 0.3)]);
    // Back to its current value.
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(500.0);
    e.take_events();
    e.change(styled(50.0, "width", 1.0, 0.0), 500.0);
    assert!(!e.animations.is_running());
    assert_eq!(e.take_events(), [(Cancel, 0.5)]);
    // A duration of 0 now.
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(500.0);
    e.take_events();
    e.change(styled(70.0, "width", 0.0, 0.0), 500.0);
    assert!(!e.animations.is_running());
    // Everything at once; one never ticked sends nothing.
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.animations.cancel_all(0.0, &mut e.events);
    assert_eq!(e.take_events(), []);
    let mut e = Element::new(styled(0.0, "width", 1.0, 0.0));
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(100.0);
    e.take_events();
    e.animations.cancel_all(600.0, &mut e.events);
    assert_eq!(e.take_events(), [(Cancel, 0.6)]);
    assert!(e.animations.is_empty());
}

/// `all`, a shorthand's longhands, a flow-relative longhand's physical
/// one, and the last entry naming a property: which transitions match.
#[test]
fn matching_names() {
    let margins = |px: f32, properties: &[&str], durations: &[f32]| {
        let mut style = ComputedStyle::initial();
        let px = computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(px));
        let margin = &mut style.surround_mut().margin;
        margin.left = px.clone();
        margin.top = px;
        style.transitions = transitions(properties, 1.0, 0.0);
        style.transitions_mut().duration = durations.into();
        Arc::new(style)
    };
    let started = |properties: &[&str], durations: &[f32]| {
        let mut e = Element::new(margins(0.0, properties, durations));
        e.change(margins(10.0, properties, durations), 0.0);
        let mut found: Vec<(LonghandId, f64)> = e
            .animations
            .transitions
            .iter()
            .map(|t| {
                let Owner::Transition(owner) = &t.owner else {
                    panic!("a transition");
                };
                (
                    owner.property.as_longhand().expect("longhand transition"),
                    t.timing.duration,
                )
            })
            .collect();
        found.sort_by_key(|(id, _)| id.index());
        found
    };
    use LonghandId::{MarginLeft, MarginTop};
    assert_eq!(
        started(&["all"], &[1.0]),
        [(MarginTop, 1000.0), (MarginLeft, 1000.0)]
    );
    assert_eq!(
        started(&["margin"], &[1.0]),
        [(MarginTop, 1000.0), (MarginLeft, 1000.0)]
    );
    assert_eq!(
        started(&["margin-inline-start"], &[1.0]),
        [(MarginLeft, 1000.0)]
    );
    assert_eq!(
        started(&["MARGIN-LEFT"], &[1.0]),
        [(MarginLeft, 1000.0)],
        "any case"
    );
    assert_eq!(
        started(&["bogus", "margin-top"], &[1.0]),
        [(MarginTop, 1000.0)]
    );
    // The lists repeat; the last entry naming a property wins.
    assert_eq!(
        started(&["margin", "margin-left"], &[1.0, 2.0]),
        [(MarginTop, 1000.0), (MarginLeft, 2000.0)]
    );
    assert_eq!(
        started(&["margin-left", "margin", "margin-top"], &[1.0, 2.0]),
        [(MarginTop, 1000.0), (MarginLeft, 2000.0)]
    );
}

/// Transitions apply in the order they started; the events of a frame
/// come in the order they were scheduled.
#[test]
fn events_go_in_order() {
    let mut a = ComputedStyle::initial();
    a.transitions = transitions(&["opacity", "width"], 1.0, 0.0);
    a.transitions_mut().delay = Arc::new([0.5, 0.0]);
    a.box_data_mut().width = Size::Px(0.0);
    let mut b = a.clone();
    b.opacity = 0.0;
    b.box_data_mut().width = Size::Px(10.0);
    let mut e = Element::new(Arc::new(a));
    e.change(Arc::new(b), 0.0);
    e.tick(2000.0);
    let mut events = std::mem::take(&mut e.events);
    events.sort_by(AnimationEvent::dispatch_order);
    let seen: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AnimationEvent::Transition(e) => {
                Some((e.kind, e.property.as_longhand().expect("longhand")))
            }
            AnimationEvent::Animation(e) => panic!("no CSS animations here: {e:?}"),
            AnimationEvent::Playback(_) => None,
        })
        .collect();
    use LonghandId::{Opacity, Width};
    assert_eq!(
        seen,
        [
            (Run, Opacity),
            (Run, Width),
            (Start, Width),
            (Start, Opacity),
            (End, Width),
            (End, Opacity),
        ]
    );
    assert_eq!(TransitionEventKind::End.name(), "transitionend");
}

/// A frame within the tolerance before a transition's end has reached it:
/// its `transitionend` goes at that frame's time, as the `finish` event
/// does, and so before it.
#[test]
fn an_end_reached_within_the_tolerance_goes_before_the_finish() {
    let mut e = Element::new(styled(0.0, "width", 0.3, 0.0));
    e.change(styled(100.0, "width", 0.3, 0.0), 1000.0);
    e.tick(1010.0);
    e.events.clear();
    let now = 1000.0 + 300.0 - 0.0004;
    e.tick(now);
    let mut events = std::mem::take(&mut e.events);
    events.sort_by(|a, b| a.dispatch_order(b));
    let order: Vec<_> = events
        .iter()
        .map(|event| match event {
            AnimationEvent::Transition(t) => (Some(t.kind), t.scheduled_time),
            AnimationEvent::Playback(p) => (None, p.scheduled_time),
            AnimationEvent::Animation(a) => panic!("no CSS animations here: {a:?}"),
        })
        .collect();
    assert_eq!(order, [(Some(End), now), (None, now)]);
}

/// Fast path for `transition: all`: skips pointer-identical `Arc` groups,
/// respects zero/negative combined duration and `allow-discrete`, starts
/// nothing on unchanged styles, and keeps general-path transitions working
/// when running or completed transitions already exist.
#[test]
fn transition_all_fast_path_respects_groups_timing_and_discrete() {
    // Same style (both Arc::ptr_eq and value-equal): no transition started.
    let base = styled(0.0, "all", 1.0, 0.0);
    let mut e = Element::new(base.clone());
    e.change(base.clone(), 0.0);
    assert!(e.animations.is_empty());
    e.change(Arc::new((*base).clone()), 0.0);
    assert!(e.animations.is_empty());

    // Zero duration + negative delay, and positive duration canceled by equal
    // negative delay -> combined <= 0 -> no transition started.
    let mut e = Element::new(styled(0.0, "all", 0.0, -0.5));
    e.change(styled(100.0, "all", 0.0, -0.5), 0.0);
    assert!(e.animations.is_empty());
    let mut e = Element::new(styled(0.0, "all", 1.0, -1.0));
    e.change(styled(100.0, "all", 1.0, -1.0), 0.0);
    assert!(e.animations.is_empty());

    // Inline property (`opacity`) changes while all Arc groups stay pointer-shared.
    let mut after_opacity = (*base).clone();
    after_opacity.opacity = 0.2;
    let after_opacity = Arc::new(after_opacity);
    let mut e = Element::new(base.clone());
    e.change(after_opacity.clone(), 0.0);
    assert_eq!(e.animations.transitions.len(), 1);
    assert!(e.animations.animates(LonghandId::Opacity));
    e.tick(500.0);
    assert!((e.style.opacity - 0.6).abs() < 1e-5);

    // Grouped property (`width` in `box_data`) changes while inline fields match.
    let mut e = Element::new(base.clone());
    let wide = styled(100.0, "all", 1.0, 0.0);
    e.change(wide.clone(), 0.0);
    assert_eq!(e.animations.transitions.len(), 1);
    assert!(e.animations.animates(LonghandId::Width));

    // Discrete property (`position`) requires `allow-discrete`.
    let mut discrete_after = (*base).clone();
    discrete_after.position = computed_style::Position::Absolute;
    let mut e = Element::new(base.clone());
    e.change(Arc::new(discrete_after.clone()), 0.0);
    assert!(e.animations.is_empty());
    let mut e = Element::new(base.clone());
    discrete_after.transitions_mut().behavior =
        Arc::new([computed_style::TransitionBehavior::AllowDiscrete]);
    e.change(Arc::new(discrete_after), 0.0);
    assert_eq!(e.animations.transitions.len(), 1);
    assert!(e.animations.animates(LonghandId::Position));

    // General path when a transition is already running: a second property in
    // another group starts alongside it and unchanged groups are skipped.
    let mut e = Element::new(base.clone());
    e.change(wide.clone(), 0.0);
    e.tick(250.0);
    let mut wide_and_faded = (*wide).clone();
    wide_and_faded.opacity = 0.0;
    e.change(Arc::new(wide_and_faded), 250.0);
    assert_eq!(e.animations.transitions.len(), 2);
    assert!(e.animations.animates(LonghandId::Width));
    assert!(e.animations.animates(LonghandId::Opacity));

    // Completed transition prevents restarting to the same end value even on
    // `transition: all` when `before != after` (e.g. a CSS animation overrode
    // the before-change style), and forgets it when changing to a new value.
    e.tick(1500.0);
    assert!(!e.animations.is_running());
    let mut after_same_end = (*wide).clone();
    after_same_end.opacity = 0.0;
    let after_same_end = Arc::new(after_same_end);
    // `base` has width 0 / opacity 1, while `after_same_end` has width 100 /
    // opacity 0 — both match `completed` end values, so neither may restart.
    let mut order = 100;
    let mut events = Vec::new();
    e.animations
        .style_change(&base, &after_same_end, 1500.0, &mut order, &mut events);
    assert!(
        e.animations.transitions.is_empty(),
        "completed transitions must block restart on transition: all"
    );
}

/// `apply_css_animations` skips sorting when `others` is empty or has one
/// animation, and applies multiple `others` in `global_order` when unsorted.
#[test]
fn others_apply_in_global_order_across_zero_one_and_many() {
    let base = styled(0.0, "width", 1.0, 0.0);
    let mut e = Element::new(base.clone());
    // Zero `others`.
    assert_eq!(width(&e.animations.apply_css_animations(0.0, &base)), 0.0);
    // Start and finish two transitions so they move into `others`, then flip
    // their `global_order` so the later one in `others` has a lower order.
    e.change(styled(100.0, "width", 1.0, 0.0), 0.0);
    e.tick(1000.0);
    let first = e.animations.others.pop().expect("finished transition");
    e.change(styled(200.0, "width", 1.0, 0.0), 1000.0);
    e.tick(2000.0);
    let mut second = e
        .animations
        .others
        .pop()
        .expect("second finished transition");
    let mut first = first;
    // Give `first` (width 100) a higher `global_order` than `second` (width 200)
    // and push `first` first so sorting is required to pick `first` on top.
    first.global_order = 20;
    second.global_order = 10;
    first.timing.fill = computed_style::FillMode::Forwards;
    second.timing.fill = computed_style::FillMode::Forwards;
    e.animations.others.push(first);
    e.animations.others.push(second);
    assert_eq!(
        width(&e.animations.apply_css_animations(2000.0, &base)),
        100.0
    );
}

/// Zero-allocation fast paths for single and multi-entry named
/// `transition-property` lists, duplicate last-entry-wins overrides,
/// stack overflow (> 16 properties), and `matching_transitions` table switch.
#[test]
fn named_transition_fast_paths_and_large_lists() {
    // 1. Multi-entry named list (Tailwind-style): skips unchanged groups,
    //    applies last-entry-wins timing (including overriding to 0s), and
    //    respects `allow-discrete`.
    let make = |opacity: f32, position: Position, props: &[&str], durations: &[f32]| {
        let mut style = ComputedStyle::initial();
        style.opacity = opacity;
        style.position = position;
        style.transitions = transitions(props, 1.0, 0.0);
        style.transitions_mut().duration = durations.into();
        Arc::new(style)
    };
    let mut e = Element::new(make(
        1.0,
        Position::Static,
        &["color", "opacity", "opacity"],
        &[1.0, 1.0, 0.0],
    ));
    e.change(
        make(
            0.0,
            Position::Static,
            &["color", "opacity", "opacity"],
            &[1.0, 1.0, 0.0],
        ),
        0.0,
    );
    assert!(
        e.animations.is_empty(),
        "later 0s entry for opacity must override earlier 1s entry"
    );

    // Multi-entry `allow-discrete` with second property changed and unrelated first property.
    let before = make(1.0, Position::Static, &["color", "position"], &[0.15, 0.25]);
    let mut after = (*make(
        1.0,
        Position::Absolute,
        &["color", "position"],
        &[0.15, 0.25],
    ))
    .clone();
    after.transitions_mut().behavior = Arc::new([
        TransitionBehavior::Normal,
        TransitionBehavior::AllowDiscrete,
    ]);
    let mut e = Element::new(before.clone());
    e.change(Arc::new(after.clone()), 0.0);
    assert_eq!(e.animations.transitions.len(), 1);
    assert!(e.animations.animates(LonghandId::Position));
    assert_eq!(e.animations.transitions[0].timing.duration, 250.0);

    // Without `allow-discrete`, discrete property in multi-entry list does not start.
    after.transitions_mut().behavior = Arc::new([TransitionBehavior::Normal]);
    let mut e = Element::new(before);
    e.change(Arc::new(after), 0.0);
    assert!(e.animations.is_empty());

    // Negative combined duration on multi-entry list (`duration: 0.1s, delay: -0.1s`).
    let mut neg_before = (*make(1.0, Position::Static, &["color", "opacity"], &[0.1, 0.1])).clone();
    neg_before.transitions_mut().delay = Arc::new([0.0, -0.1]);
    let mut neg_after = neg_before.clone();
    neg_after.opacity = 0.0;
    let mut e = Element::new(Arc::new(neg_before));
    e.change(Arc::new(neg_after), 0.0);
    assert!(e.animations.is_empty());

    // 2. More than 16 distinct physical longhands (`border` expands to 17
    //    longhands + `opacity` + duplicate `border-top-width`) overflows the
    //    16-entry stack buffer and exercises `matching_transitions`'s
    //    linear-to-indexed table transition (including overriding an entry
    //    already added during the linear phase).
    let make_border = |border_w: f32, opacity: f32, props: &[&str], durations: &[f32]| {
        let mut style = ComputedStyle::initial();
        style.border_mut().width.top = border_w;
        style.opacity = opacity;
        style.transitions = transitions(props, 1.0, 0.0);
        style.transitions_mut().duration = durations.into();
        Arc::new(style)
    };
    let props = &["border", "opacity", "border-top-width"];
    let durs = &[0.5, 0.2, 0.75];
    let mut e = Element::new(make_border(1.0, 1.0, props, durs));
    e.change(make_border(4.0, 0.5, props, durs), 0.0);
    assert_eq!(e.animations.transitions.len(), 2);
    let top_dur = e
        .animations
        .transitions
        .iter()
        .find(|t| matches!(&t.owner, Owner::Transition(o) if o.property == LonghandId::BorderTopWidth.into()))
        .expect("border-top-width transition")
        .timing
        .duration;
    let opacity_dur = e
        .animations
        .transitions
        .iter()
        .find(|t| matches!(&t.owner, Owner::Transition(o) if o.property == LonghandId::Opacity.into()))
        .expect("opacity transition")
        .timing
        .duration;
    assert_eq!(top_dur, 750.0, "border-top-width must use overridden 0.75s");
    assert_eq!(opacity_dur, 200.0, "opacity must use 0.2s");

    // 3. Re-entering general path while transitions are running with `> 16`
    //    properties updates target and replaces cleanly.
    e.tick(100.0);
    e.change(make_border(8.0, 0.5, props, durs), 100.0);
    assert_eq!(e.animations.transitions.len(), 2);
}

#[test]
fn custom_property_transitions_all_initial_change_reverse_and_discrete() {
    use animation::{CustomTransitionEnv, PropertyName};
    use computed_style::VariableValue;
    use css::{PropertyRegistration, PropertyRegistry, SystemColors};

    let build_reg = |name: &str, syntax: &str, inherits: bool, init: &str, generation: u64| {
        let reg = Arc::new(
            PropertyRegistration::new(name, syntax, inherits, Some(init), None)
                .expect("valid registration"),
        );
        PropertyRegistry::build([&reg], [], generation)
    };
    let typed = |reg: &PropertyRegistry, name: &str, val: &str| -> VariableValue {
        let r = reg.get(name).expect("registered");
        let spec = css::SpecifiedCustomValue::parse_for_syntax(val, &r.syntax).expect("parsed");
        VariableValue::Typed(Arc::new(
            spec.compute(&css::values::ComputeContext::plain(16.0)),
        ))
    };

    // 1. `transition-property: all` transitions registered custom property,
    //    emits `TransitionEvent` with `PropertyName::Custom("--len")`, reverses
    //    with shortened duration, and cancels cleanly when `@property` is removed.
    let reg1 = build_reg("--len", "<length>", false, "100px", 1);
    let mut s0 = ComputedStyle::initial();
    s0.transitions = transitions(&["all"], 1.0, 0.0);
    let s0 = Arc::new(s0);

    let mut s1 = (*s0).clone();
    s1.rare_mut()
        .non_inherited_variables
        .set_value("--len".into(), Some(typed(&reg1, "--len", "200px")));
    let s1 = Arc::new(s1);

    let mut anims = ElementAnimations::default();
    let mut order = 0u64;
    let mut events = Vec::new();
    let env_same = CustomTransitionEnv {
        before_registry: &reg1,
        after_registry: &reg1,
        viewport: (800.0, 600.0),
        system_colors: &SystemColors::DEFAULT,
    };
    anims.style_change_with_registry(&s0, &s1, 0.0, &mut order, &mut events, Some(env_same));
    assert_eq!(anims.transitions.len(), 1);
    assert!(anims.has_custom_properties());
    anims.commit_pending(0.0, &mut events);
    anims.tick(500.0, &mut events);
    assert!(events.iter().any(|ev| matches!(
        ev,
        AnimationEvent::Transition(t)
            if t.kind == TransitionEventKind::Run
                && t.property == PropertyName::Custom("--len".into())
    )));
    let mid = anims.apply(500.0, &s1);
    assert_eq!(
        mid.non_inherited_variables()
            .get_value("--len")
            .map(|v| v.css_text().as_ref()),
        Some("150px")
    );

    // Reverse back to initial `100px` at t = 500ms -> shortened duration 500ms.
    let mid_arc = Arc::new(mid);
    anims.style_change_with_registry(
        &mid_arc,
        &s0,
        500.0,
        &mut order,
        &mut events,
        Some(env_same),
    );
    assert_eq!(anims.transitions.len(), 1);
    assert!((anims.transitions[0].timing.duration - 500.0).abs() < 1e-6);
    anims.commit_pending(500.0, &mut events);
    let rev_mid = anims.apply(750.0, &s0);
    assert_eq!(
        rev_mid
            .non_inherited_variables()
            .get_value("--len")
            .map(|v| v.css_text().as_ref()),
        Some("125px")
    );

    // Removing `@property` cancels the running custom transition and snaps.
    let empty_reg = PropertyRegistry::empty();
    let env_removed = CustomTransitionEnv {
        before_registry: &reg1,
        after_registry: &empty_reg,
        viewport: (800.0, 600.0),
        system_colors: &SystemColors::DEFAULT,
    };
    let rev_mid_arc = Arc::new(rev_mid);
    anims.style_change_with_registry(
        &rev_mid_arc,
        &s0,
        750.0,
        &mut order,
        &mut events,
        Some(env_removed),
    );
    assert!(anims.transitions.is_empty());

    // 2. Changing `@property` `initial-value` (`100px` -> `200px`) with identical
    //    `ComputedStyle` starts a transition via `before_registry` vs `after_registry`.
    let reg2 = build_reg("--len", "<length>", false, "200px", 2);
    let env_init_changed = CustomTransitionEnv {
        before_registry: &reg1,
        after_registry: &reg2,
        viewport: (800.0, 600.0),
        system_colors: &SystemColors::DEFAULT,
    };
    let mut anims_init = ElementAnimations::default();
    anims_init.style_change_with_registry(
        &s0,
        &s0,
        0.0,
        &mut order,
        &mut events,
        Some(env_init_changed),
    );
    assert_eq!(anims_init.transitions.len(), 1);
    anims_init.commit_pending(0.0, &mut events);
    let init_mid = anims_init.apply(500.0, &s0);
    assert_eq!(
        init_mid
            .non_inherited_variables()
            .get_value("--len")
            .map(|v| v.css_text().as_ref()),
        Some("150px")
    );

    // 3. Discrete `<custom-ident>` requires `transition-behavior: allow-discrete`.
    let reg_ident = build_reg("--kw", "<custom-ident>", false, "alpha", 3);
    let env_ident = CustomTransitionEnv {
        before_registry: &reg_ident,
        after_registry: &reg_ident,
        viewport: (800.0, 600.0),
        system_colors: &SystemColors::DEFAULT,
    };
    let mut kw_from = ComputedStyle::initial();
    kw_from.transitions = transitions(&["--kw"], 1.0, 0.0);
    let mut kw_to = kw_from.clone();
    kw_to
        .rare_mut()
        .non_inherited_variables
        .set_value("--kw".into(), Some(typed(&reg_ident, "--kw", "beta")));
    let mut anims_normal = ElementAnimations::default();
    anims_normal.style_change_with_registry(
        &Arc::new(kw_from.clone()),
        &Arc::new(kw_to.clone()),
        0.0,
        &mut order,
        &mut events,
        Some(env_ident),
    );
    assert!(
        anims_normal.transitions.is_empty(),
        "normal behavior must not start discrete custom transition"
    );

    kw_to.transitions_mut().behavior = Arc::new([TransitionBehavior::AllowDiscrete]);
    let kw_to_arc = Arc::new(kw_to);
    let mut anims_disc = ElementAnimations::default();
    anims_disc.style_change_with_registry(
        &Arc::new(kw_from),
        &kw_to_arc,
        0.0,
        &mut order,
        &mut events,
        Some(env_ident),
    );
    assert_eq!(anims_disc.transitions.len(), 1);
    anims_disc.commit_pending(0.0, &mut events);
    assert_eq!(
        anims_disc
            .apply(400.0, &kw_to_arc)
            .non_inherited_variables()
            .get_value("--kw")
            .map(|v| v.css_text().as_ref()),
        Some("alpha")
    );
    assert_eq!(
        anims_disc
            .apply(500.0, &kw_to_arc)
            .non_inherited_variables()
            .get_value("--kw")
            .map(|v| v.css_text().as_ref()),
        Some("beta")
    );

    // 4. Universal `*` registered property must NOT transition under `all` or explicit name,
    //    even with `transition-behavior: allow-discrete`.
    let reg_univ = build_reg("--univ", "*", false, "foo", 4);
    let env_univ = CustomTransitionEnv {
        before_registry: &reg_univ,
        after_registry: &reg_univ,
        viewport: (800.0, 600.0),
        system_colors: &SystemColors::DEFAULT,
    };
    let mut u_from = ComputedStyle::initial();
    u_from.transitions = transitions(&["all"], 1.0, 0.0);
    u_from.transitions_mut().behavior = Arc::new([TransitionBehavior::AllowDiscrete]);
    let mut u_to = u_from.clone();
    u_to.rare_mut()
        .non_inherited_variables
        .set_value("--univ".into(), Some(VariableValue::Raw("bar".into())));
    let mut anims_univ = ElementAnimations::default();
    anims_univ.style_change_with_registry(
        &Arc::new(u_from),
        &Arc::new(u_to),
        0.0,
        &mut order,
        &mut events,
        Some(env_univ),
    );
    assert!(
        anims_univ.transitions.is_empty(),
        "universal `*` registered property must not transition"
    );
}

#[test]
fn custom_properties_and_longhands_start_in_the_order_their_entries_name_them() {
    use animation::{CustomTransitionEnv, PropertyName};
    use computed_style::VariableValue;
    use css::{PropertyRegistration, PropertyRegistry, SystemColors};

    let registration = |name: &str| {
        Arc::new(
            PropertyRegistration::new(name, "<length>", false, Some("0px"), None)
                .expect("valid registration"),
        )
    };
    let (a, b) = (registration("--a"), registration("--b"));
    let registry = PropertyRegistry::build([&a, &b], [], 1);
    let length = |name: &str, value: &str| {
        let syntax = &registry.get(name).expect("registered").syntax;
        let specified = css::SpecifiedCustomValue::parse_for_syntax(value, syntax).expect("parsed");
        VariableValue::Typed(Arc::new(
            specified.compute(&css::values::ComputeContext::plain(16.0)),
        ))
    };
    // Each by the last entry that names it, in the order first named.
    let listed = |properties: &[&str], durations: &[f32]| {
        let mut list = (*transitions(properties, 1.0, 0.0)).clone();
        list.duration = durations.into();
        Arc::new(list)
    };
    let mut before = ComputedStyle::initial();
    before.transitions = listed(
        &["--b", "opacity", "--a", "--b", "opacity"],
        &[1.0, 2.0, 3.0, 4.0, 5.0],
    );
    let before = Arc::new(before);
    let mut after = (*before).clone();
    after.opacity = 0.5;
    for (name, value) in [("--a", "10px"), ("--b", "20px")] {
        after
            .rare_mut()
            .non_inherited_variables
            .set_value(name.into(), Some(length(name, value)));
    }
    let after = Arc::new(after);
    let env = CustomTransitionEnv {
        before_registry: &registry,
        after_registry: &registry,
        viewport: (800.0, 600.0),
        system_colors: &SystemColors::DEFAULT,
    };
    let mut animations = ElementAnimations::default();
    let (mut order, mut events) = (0u64, Vec::new());
    animations.style_change_with_registry(&before, &after, 0.0, &mut order, &mut events, Some(env));
    let started = |animations: &ElementAnimations| {
        animations
            .transitions
            .iter()
            .map(|t| match &t.owner {
                Owner::Transition(owner) => (owner.property.clone(), t.id, t.timing.duration),
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        started(&animations),
        [
            (PropertyName::Custom("--b".into()), 1, 4000.0),
            (PropertyName::Longhand(LonghandId::Opacity), 2, 5000.0),
            (PropertyName::Custom("--a".into()), 3, 3000.0),
        ]
    );

    // No entry names `--b` any more: it is canceled, the others run on.
    let mut relisted = (*after).clone();
    relisted.transitions = listed(&["opacity", "--a"], &[5.0, 3.0]);
    let relisted = Arc::new(relisted);
    animations.style_change_with_registry(
        &after,
        &relisted,
        0.0,
        &mut order,
        &mut events,
        Some(env),
    );
    assert_eq!(
        started(&animations),
        [
            (PropertyName::Longhand(LonghandId::Opacity), 2, 5000.0),
            (PropertyName::Custom("--a".into()), 3, 3000.0),
        ]
    );
}
