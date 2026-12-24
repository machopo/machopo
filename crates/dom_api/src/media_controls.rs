//! What the user does with the controls of a media element (`dom`'s
//! `media_controls` makes them and has them show what it is; Blink's
//! `MediaControlsImpl` and its elements' default event handlers). They are a
//! page's own controls, so that pressing a button, moving a slider and
//! choosing from a menu are theirs: here is what comes of it, the keys the
//! element takes when it has the focus itself, and which events the page
//! doesn't see.

use dom::names::event;
use dom::{Event, MediaControl, MediaMenuItem, NodeRef, NodeRoot, TargetRef};
use elise::Gc;

use crate::ApiCx;
use crate::typed::ScriptHost;

/// Whether `node` is a button that does something when it is clicked.
pub(crate) fn is_button<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    matches!(
        cx.media_control(node),
        Some((_, MediaControl::Play | MediaControl::Mute))
    )
}

/// `button` was clicked. Whether it is one of a media element's.
pub(crate) fn clicked<H: ScriptHost>(host: &mut H, button: &NodeRoot) -> bool {
    host.mutate(|cx| match cx.media_control(button.get(cx.gc)) {
        Some((element, MediaControl::Play)) => {
            cx.toggle_media(element);
            true
        }
        Some((element, MediaControl::Mute)) => {
            toggle_sound(cx, element);
            true
        }
        _ => false,
    })
}

fn toggle_sound<'gc>(cx: &dom::Cx<'_, 'gc>, element: NodeRef<'gc>) {
    cx.set_media_muted(element, !cx.media_muted(element));
}

/// The user changed `control`'s value, and its `input` has fired: a media
/// element's goes there, is as loud, or plays as fast.
pub(crate) fn changed<H: ScriptHost>(host: &mut H, control: &NodeRoot) {
    host.mutate(|cx| {
        let node = control.get(cx.gc);
        let Some((element, control)) = cx.media_control(node) else {
            return;
        };
        let value = || cx.input_value(node).to_str().parse::<f64>().ok();
        match control {
            MediaControl::Timeline => {
                if let Some(time) = value() {
                    cx.set_media_current_time(element, time);
                }
            }
            MediaControl::Volume => {
                if let Some(volume) = value() {
                    cx.set_media_volume(element, volume);
                    cx.set_media_muted(element, false);
                }
            }
            MediaControl::Menu => match cx.media_menu_choice(node) {
                Some(MediaMenuItem::Speed(rate)) => cx.set_media_playback_rate(element, rate),
                // The speed is what is chosen again, as the controls show
                // that there is a sound or none.
                Some(MediaMenuItem::Mute) => toggle_sound(cx, element),
                None => {}
            },
            MediaControl::Play | MediaControl::Mute => {}
        }
    });
}

/// `slider`'s thumb is held from now on: an element that plays waits while
/// its timeline's is. That element, for `scrubbed`.
pub(crate) fn scrubs<H: ScriptHost>(host: &mut H, slider: &NodeRoot) -> Option<NodeRoot> {
    host.mutate(|cx| {
        let (element, control) = cx.media_control(slider.get(cx.gc))?;
        if control != MediaControl::Timeline || cx.media_paused(element) {
            return None;
        }
        cx.pause_media(element);
        Some(cx.root(element))
    })
}

/// The thumb isn't held any more: `element` goes on, unless the page had it
/// play meanwhile, or took it out.
pub(crate) fn scrubbed<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    host.mutate(|cx| {
        let element = element.get(cx.gc);
        if cx.media_paused(element) && cx.is_connected(element) {
            cx.toggle_media(element);
        }
    });
}

/// A `keydown` of `key` nobody canceled at `element`: one with controls that
/// has the focus itself gives the arrows, Home and End to its sliders (Blink's
/// `HandleKeyboardEventFromMediaElement`). Whether it took the key.
pub(crate) fn keydown<H: ScriptHost>(host: &mut H, element: &NodeRoot, key: &str) -> bool {
    let (control, times) = match key {
        "ArrowLeft" | "ArrowRight" | "Home" | "End" => (MediaControl::Timeline, 1),
        // As Blink's: a hundredth, which a slider's key is, is little to hear.
        "ArrowUp" | "ArrowDown" => (MediaControl::Volume, 5),
        _ => return false,
    };
    let slider = host.read(|cx| {
        cx.media_control_of(element.get(cx.gc), control)
            .map(|slider| cx.root(slider))
    });
    let Some(slider) = slider else {
        return false;
    };
    let mut took = false;
    for _ in 0..times {
        took |= crate::controls::keydown(host, &slider, key);
    }
    took
}

/// Whether `event`, about to leave a shadow tree after `path`, stays there: what the user does with a media element's controls is no
/// business of the page's, which may do something of its own on a click or a
/// key (Blink's `KeepEventInNode`). What moves over them isn't kept, nor is
/// what the user does with the panel around them.
pub(crate) fn keeps<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    event: Gc<'gc, Event>,
    path: &[TargetRef<'gc>],
) -> bool {
    matches!(
        cx.event_type(event),
        event::POINTERDOWN
            | event::POINTERUP
            | event::MOUSEDOWN
            | event::MOUSEUP
            | event::CLICK
            | event::DBLCLICK
            | event::KEYDOWN
            | event::KEYPRESS
            | event::KEYUP
    ) && path
        .iter()
        .any(|at| matches!(at, TargetRef::Node(node) if cx.is_on_media_panel(*node)))
}
