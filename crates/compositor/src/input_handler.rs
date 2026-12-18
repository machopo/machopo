//! `blink::InputHandlerProxy`: on the compositor thread, what each input
//! event from the browser is for. The compositor scrolls the viewport and
//! the containers that are layers itself (cc's `ThreadedInputHandler`, here
//! `LayerTreeHostImpl`), so a wheel scrolls even while the main thread is
//! busy; what needs the main thread goes there, keys included (their
//! `keydown` may cancel the scroll, as in Chrome).

use std::time::Instant;

use gfx::PointF;
use protocol::input::{InputEvent, ScrollDelta, WheelPhase};
use protocol::renderer::WheelScrollOutcome;

use crate::LayerTreeHostImpl;
use crate::property_trees::ScrollHitTest;
use crate::scroll_utils::wheel_scroll_delta;

/// `InputHandlerProxy::EventDisposition`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum EventDisposition {
    /// Scrolled here: acknowledged with the next frame drawn.
    DidHandle {
        wheel_outcome: Option<WheelScrollOutcome>,
    },
    /// Nothing to do: acknowledged at once.
    DropEvent {
        wheel_outcome: Option<WheelScrollOutcome>,
    },
    /// For the main thread; a wheel's `wheel` event `cancelable` there
    /// (in the wheel event handler region).
    DidNotHandle { cancelable: bool },
}

/// Result of [`handle_input_event`]: its event disposition plus whether
/// compositor-only visual state (such as overlay scrollbar hover/expansion)
/// changed and requires a redraw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InputOutcome {
    pub(crate) disposition: EventDisposition,
    pub(crate) visual_changed: bool,
}

impl From<EventDisposition> for InputOutcome {
    fn from(disposition: EventDisposition) -> Self {
        Self {
            disposition,
            visual_changed: false,
        }
    }
}

/// Handles `event` if the compositor can, scrolling (instantly for precision
/// `Pixels` / automation, or smoothly via `ScrollAnimator` for windowed
/// discrete `Lines` wheels), updating wheel-gesture `scrollend` state, and
/// driving compositor-native overlay scrollbar hover, track paging, and thumb
/// dragging.
pub(crate) fn handle_input_event(
    host_impl: &mut LayerTreeHostImpl,
    event: &InputEvent,
    now: Instant,
) -> InputOutcome {
    let (from, delta, smooth_lines, phase) = match *event {
        InputEvent::MouseMove { .. }
        | InputEvent::MouseDown { .. }
        | InputEvent::MouseUp { .. }
        | InputEvent::MouseLeave => {
            if host_impl.overlay_scrollbars_enabled() {
                return host_impl.handle_scrollbar_mouse_event(event, now);
            }
            return EventDisposition::DidNotHandle { cancelable: true }.into();
        }
        // Keys scroll only once their `keydown` wasn't canceled on the main
        // thread; IME events always belong to the main thread.
        InputEvent::Key(_)
        | InputEvent::BubbledKeyScroll { .. }
        | InputEvent::ImePreedit { .. }
        | InputEvent::ImeCommit { .. } => {
            return EventDisposition::DidNotHandle { cancelable: true }.into();
        }
        // The innermost container that is a layer under the pointer, and
        // those around it, then the viewport, which only the drawn document
        // has. Where the region says the compositor can't tell, the main
        // thread picks the scroller and scrolls it; it also hit tests the
        // same point, so a document it no longer shows drops it.
        InputEvent::MouseWheel {
            x, y, delta, phase, ..
        } => {
            let smooth =
                matches!(delta, ScrollDelta::Lines { .. }) && host_impl.smooth_scroll_gestures();
            let delta = wheel_scroll_delta(delta);
            if host_impl.scrollable_viewport().is_none() {
                host_impl.on_wheel_phase(phase, &[], now);
                return EventDisposition::DropEvent {
                    wheel_outcome: Some(WheelScrollOutcome::from_remaining(delta)),
                }
                .into();
            }
            match host_impl.scroll_hit_test(PointF::new(x, y), false) {
                ScrollHitTest::MainThread { blocking } => {
                    return EventDisposition::DidNotHandle {
                        cancelable: blocking,
                    }
                    .into();
                }
                ScrollHitTest::Scroll(from) => (from, delta, smooth, phase),
            }
        }
        // Unconsumed wheel delta bubbled from an out-of-process child: skips
        // ancestor `wheel_event_handler_region` so ancestor DOM `wheel`
        // listeners never run, while still routing non-composited ancestor
        // scroll containers to the main thread (`cancelable: false`).
        InputEvent::BubbledScroll { x, y, delta } => {
            if host_impl.scrollable_viewport().is_none() {
                return EventDisposition::DropEvent {
                    wheel_outcome: Some(WheelScrollOutcome::from_remaining(delta)),
                }
                .into();
            }
            match host_impl.scroll_hit_test(PointF::new(x, y), true) {
                ScrollHitTest::MainThread { .. } => {
                    return EventDisposition::DidNotHandle { cancelable: false }.into();
                }
                ScrollHitTest::Scroll(from) => (from, delta, false, WheelPhase::None),
            }
        }
    };
    let result = if smooth_lines {
        host_impl.smooth_scroll_from(from, delta, now)
    } else {
        host_impl.scroll_from_with_phase(from, delta, phase, now)
    };
    if smooth_lines {
        host_impl.on_wheel_phase(phase, &result.moved_targets, now);
    }
    let wheel_outcome = Some(WheelScrollOutcome::from_remaining(result.remaining));
    if result.moved {
        EventDisposition::DidHandle { wheel_outcome }.into()
    } else {
        EventDisposition::DropEvent { wheel_outcome }.into()
    }
}
