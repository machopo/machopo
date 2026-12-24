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
use crate::interfaces::FullscreenOptions;
use crate::typed::ScriptHost;

/// Whether `node` is a button that does something when it is clicked.
pub(crate) fn is_button<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    matches!(
        cx.media_control(node),
        Some((
            _,
            MediaControl::Play | MediaControl::Mute | MediaControl::Fullscreen
        ))
    )
}

/// `button` was clicked. Whether it is one of a media element's.
pub(crate) fn clicked<H: ScriptHost>(host: &mut H, button: &NodeRoot) -> bool {
    let clicked = host.mutate(|cx| {
        let (element, control) = cx.media_control(button.get(cx.gc))?;
        match control {
            MediaControl::Play => cx.toggle_media(element),
            MediaControl::Mute => toggle_sound(cx, element),
            MediaControl::Fullscreen => {}
            _ => return None,
        }
        Some((cx.root(element), control))
    });
    let Some((element, control)) = clicked else {
        return false;
    };
    if control == MediaControl::Fullscreen {
        toggle_fullscreen(host, &element);
    }
    true
}

/// `video` fills the screen, or doesn't any more, if its button may be pressed
/// (Blink's `EnterFullscreen` and `ExitFullscreen`).
fn toggle_fullscreen<H: ScriptHost>(host: &mut H, video: &NodeRoot) {
    let document = host.read(|cx| {
        let video = video.get(cx.gc);
        let button = cx.media_control_of(video, MediaControl::Fullscreen)?;
        let may = !cx.is_disabled_form_control(button);
        may.then(|| (cx.root(cx.document_of(video)), cx.is_fullscreen(video)))
    });
    // Nobody waits for the promise; the page hears of it by the events.
    let _ = match document {
        None => return,
        Some((document, true)) => crate::fullscreen::exit_fullscreen(host, document),
        Some((_, false)) => {
            let options = FullscreenOptions {
                navigationUI: "auto".to_owned(),
            };
            crate::fullscreen::request_fullscreen(host, video.clone(), options)
        }
    };
}

fn toggle_sound<'gc>(cx: &dom::Cx<'_, 'gc>, element: NodeRef<'gc>) {
    cx.set_media_muted(element, !cx.media_muted(element));
}

/// The user changed `control`'s value, and its `input` has fired: a media
/// element's goes there, is as loud, or plays as fast.
pub(crate) fn changed<H: ScriptHost>(host: &mut H, control: &NodeRoot) {
    let fills_screen = host.mutate(|cx| {
        let node = control.get(cx.gc);
        let (element, control) = cx.media_control(node)?;
        let mut fills_screen = false;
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
                Some(MediaMenuItem::Fullscreen) => {
                    fills_screen = true;
                    cx.sync_media_controls(element);
                }
                None => {}
            },
            MediaControl::Play | MediaControl::Mute | MediaControl::Fullscreen => {}
        }
        cx.media_controls_used(element);
        fills_screen.then(|| cx.root(element))
    });
    if let Some(element) = fills_screen {
        // Chosen by the user just now, however long the menu was open.
        crate::input::notify_activation(host, &element);
        toggle_fullscreen(host, &element);
    }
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

/// The pointer is over `now`, and was over `before`, each from the deepest: a
/// video's controls hide as it leaves, and are there as it comes (Blink's
/// `HandlePointerEvent`).
pub(crate) fn pointer_went<H: ScriptHost>(host: &mut H, before: &[NodeRoot], now: &[NodeRoot]) {
    host.mutate(|cx| {
        let (before, now) = (video_in(cx, before), video_in(cx, now));
        if let (Some(before), Some(now)) = (before, now)
            && Gc::ptr_eq(before, now)
        {
            return;
        }
        if let Some(before) = before {
            cx.media_pointer_left(before);
        }
        if let Some(now) = now {
            cx.media_pointed_at(now);
        }
    });
}

/// The pointer moved over `over`.
pub(crate) fn pointer_moved<H: ScriptHost>(host: &mut H, over: &[NodeRoot]) {
    host.mutate(|cx| {
        if let Some(video) = video_in(cx, over) {
            cx.media_pointed_at(video);
        }
    });
}

fn video_in<'gc>(cx: &ApiCx<'_, 'gc>, chain: &[NodeRoot]) -> Option<NodeRef<'gc>> {
    chain
        .iter()
        .map(|node| node.get(cx.gc))
        .find(|&node| cx.is_video(node))
}

/// `target` was clicked, and nobody canceled that: a video's pictures play, or
/// pause; twice, and they fill the screen, or don't any more.
pub(crate) fn pictures_clicked<H: ScriptHost>(host: &mut H, target: &NodeRoot) {
    let twice = host.mutate(|cx| {
        let video = cx.video_below(target.get(cx.gc))?;
        let twice = cx.media_pictures_clicked(video);
        twice.then(|| cx.root(video))
    });
    if let Some(video) = twice {
        toggle_fullscreen(host, &video);
    }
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
