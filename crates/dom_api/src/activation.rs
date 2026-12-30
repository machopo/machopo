//! What elements do with a click dispatched at or through them: the DOM's
//! activation behavior (https://dom.spec.whatwg.org/#eventtarget-activation-behavior)
//! with its legacy-pre-activation and legacy-canceled-activation behaviors,
//! which the dispatch runs (`event_target::dispatch`), and `click()`.
//!
//! A checkbox's and a radio button's (Blink's `HTMLInputElement::
//! PreDispatchEventHandler` / `PostDispatchEventHandler`, its input
//! type's `WillDispatchClick` and `DidDispatchClick`), and a label's: a
//! click on it, not on its control or other interactive content in it,
//! focuses its control and clicks it (HTML leaves it to the platform;
//! Blink's `HTMLLabelElement::DefaultEventHandler`). A button that submits
//! or resets its form owner has one: a reset button's resets it, a submit
//! button's does nothing yet. The other inputs and buttons have none: a
//! click goes on to an ancestor's. A `<details>`' summary opens and closes
//! it (Blink's `HTMLSummaryElement::DefaultEventHandler`).

use std::cell::Cell;

use dom::names::{self, event, local};
use dom::{
    ClickState, Event, EventFlags, InputKind, MouseEventInfo, NodeId, NodeRef, NodeRoot,
    PointerEventInfo, PointerEventLists, QualifiedName, TargetRef, TargetRoot,
};
use elise::{Gc, Persistent};

use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError, dispatch, focus};

thread_local! {
    /// The elements a synthetic click is being dispatched at (HTML's click
    /// in progress flag; Blink's `nodes_dispatching_simulated_clicks`): one
    /// isn't clicked again meanwhile. Few, and by id: nothing for the heap.
    /// In a `Cell`, taken and put back.
    static CLICKING: Cell<Vec<NodeId>> = const { Cell::new(Vec::new()) };
}

/// What has an activation behavior, and what its legacy-pre-activation
/// behavior kept.
pub(crate) enum Activation {
    /// A checkbox or a radio button, the kind it was clicked as, and what
    /// it was (its group's checked one rooted: script runs meanwhile).
    Input {
        kind: InputKind,
        checked: bool,
        indeterminate: bool,
        checked_radio: Option<NodeRoot>,
    },
    /// A label, and the node the event was dispatched at.
    Label { target: NodeRoot },
    /// A button that submits/resets its form owner or invokes a popover, or
    /// one of a media element's controls, plus the original click target.
    Button { target: NodeRoot },
    /// An `<a>` or `<area>` with an `href`.
    Hyperlink,
    /// A `<details>`' summary, and the node the event was dispatched at.
    Summary { target: NodeRoot },
}

/// The DOM's "isActivationEvent": a `MouseEvent` whose type is `click`.
pub(crate) fn is_activation_event<'gc>(cx: &ApiCx<'_, 'gc>, event: Gc<'gc, Event>) -> bool {
    cx.event_type(event) == event::CLICK && cx.mouse_event_data(event).is_some()
}

/// Whether `target` has an activation behavior.
pub(crate) fn has_activation_behavior<'gc>(cx: &ApiCx<'_, 'gc>, target: TargetRef<'gc>) -> bool {
    let TargetRef::Node(node) = target else {
        return false;
    };
    cx.input_has_activation_behavior(node)
        || cx.button_has_activation_behavior(node)
        || (cx.qualified_name(node) == Some(QualifiedName::html(local::LABEL))
            && cx.label_control(node).is_some())
        || crate::hyperlink::is_hyperlink(cx, node)
        || crate::media_controls::is_button(cx, node)
        || cx.details_of_summary(node).is_some()
}

/// A click's activation target (DOM's): `path`'s target if it has an
/// activation behavior, else, if the event bubbles, the first of the path
/// that has one; with the target. Out of the dispatch's way: few events
/// are clicks.
#[cold]
#[inline(never)]
pub(crate) fn activation_target<'gc>(
    cx: &ApiCx<'_, 'gc>,
    path: &[TargetRef<'gc>],
    bubbles: bool,
) -> Option<Box<(NodeRoot, NodeRoot)>> {
    let TargetRef::Node(target) = *path.first()? else {
        return None;
    };
    let found = path
        .iter()
        .take(if bubbles { path.len() } else { 1 })
        .find(|at| has_activation_behavior(cx, **at))?;
    let TargetRef::Node(element) = *found else {
        return None;
    };
    Some(Box::new((cx.root(element), cx.root(target))))
}

/// An activation target and what its legacy-pre-activation behavior kept.
pub(crate) struct Pending {
    element: NodeRoot,
    kept: Activation,
}

/// `activation_target`'s legacy-pre-activation behavior.
#[cold]
#[inline(never)]
#[expect(
    clippy::boxed_local,
    reason = "boxed by the dispatch, whose frame (on every event's path) stays small without it"
)]
pub(crate) fn pre_activation<H: ScriptHost>(
    host: &mut H,
    target: Box<(NodeRoot, NodeRoot)>,
) -> Box<Pending> {
    let (element, target) = *target;
    let kept = legacy_pre_activation(host, &element, &target);
    Box::new(Pending { element, kept })
}

/// After the dispatch of a click: the activation behavior if no listener
/// canceled it, else the legacy-canceled-activation behavior.
#[cold]
#[inline(never)]
#[expect(
    clippy::boxed_local,
    reason = "boxed by the dispatch, whose frame (on every event's path) stays small without it"
)]
pub(crate) fn post_activation<H: ScriptHost>(
    host: &mut H,
    pending: Box<Pending>,
    event: &Persistent<Event>,
    not_canceled: bool,
) {
    let Pending { element, kept } = *pending;
    if not_canceled {
        activation_behavior(host, &element, event, kept);
    } else {
        legacy_canceled_activation(host, &element, kept);
    }
}

/// The DOM's legacy-pre-activation behavior of `element`, before any
/// listener sees the click at `target`: what it kept.
fn legacy_pre_activation<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    target: &NodeRoot,
) -> Activation {
    host.mutate(|cx| {
        let node = element.get(cx.gc);
        if cx.qualified_name(node) == Some(QualifiedName::html(local::LABEL)) {
            return Activation::Label {
                target: target.clone(),
            };
        }
        if crate::hyperlink::is_hyperlink(cx, node) {
            return Activation::Hyperlink;
        }
        if cx.details_of_summary(node).is_some() {
            return Activation::Summary {
                target: target.clone(),
            };
        }
        match (cx.input_kind(node), cx.input_will_click(node)) {
            (Some(kind), Some(state)) => Activation::Input {
                kind,
                checked: state.checked,
                indeterminate: state.indeterminate,
                checked_radio: state.checked_radio.map(|radio| cx.root(radio)),
            },
            _ => Activation::Button {
                target: target.clone(),
            },
        }
    })
}

/// The DOM's legacy-canceled-activation behavior of `element`: a click
/// canceled.
fn legacy_canceled_activation<H: ScriptHost>(host: &mut H, element: &NodeRoot, kept: Activation) {
    if let Activation::Input {
        kind,
        checked,
        indeterminate,
        checked_radio,
    } = kept
    {
        host.mutate(|cx| {
            let state = ClickState {
                checked,
                indeterminate,
                checked_radio: checked_radio.map(|radio| radio.get(cx.gc)),
            };
            cx.input_click_canceled(element.get(cx.gc), state, kind);
        });
    }
}

/// The DOM's activation behavior of `element`, for a click `event` not
/// canceled.
fn activation_behavior<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    event: &Persistent<Event>,
    kept: Activation,
) {
    match kept {
        // HTML's input activation behavior of a checkbox and a radio
        // button: if it is connected, `input` and then `change`; not for a
        // radio button checked before, which didn't change (as in Blink).
        Activation::Input { kind, checked, .. } => {
            if (kind == InputKind::Radio && checked)
                || !host.read(|cx| cx.is_connected(element.get(cx.gc)))
            {
                return;
            }
            host.mutate(|cx| cx.set_user_validity(element.get(cx.gc), true));
            let target = TargetRoot::Node(element.clone());
            fire_input_event(host, &target, event::INPUT, true);
            fire_input_event(host, &target, event::CHANGE, false);
        }
        Activation::Label { target } => label_activation(host, element, &target, event),
        Activation::Hyperlink => crate::hyperlink::follow_hyperlink(host, element, event),
        Activation::Summary { target } => host.mutate(|cx| {
            let summary = element.get(cx.gc);
            if !is_in_interactive_content(cx, target.get(cx.gc), summary)
                && let Some(details) = cx.details_of_summary(summary)
            {
                cx.toggle_details(details);
            }
        }),
        // A reset button resets its form owner; a submit / image button submits
        // it (capturing the `<input type=image>` click coordinate during
        // submission so `submit` listeners calling `new FormData(form, sub)`
        // observe it too).
        Activation::Button {
            target: orig_target,
        } => {
            if crate::media_controls::clicked(host, element) {
                return;
            }
            enum ButtonAction {
                None,
                Reset(NodeRoot),
                Submit {
                    form: NodeRoot,
                    trusted: bool,
                    prev_coords: Option<(i32, i32)>,
                },
                Popover {
                    target: NodeRoot,
                    action: dom::PopoverTargetAction,
                },
            }
            let action = host.mutate(|cx| {
                let node = element.get(cx.gc);
                if cx.is_disabled_form_control(node) {
                    return ButtonAction::None;
                }
                if let Some(form) = cx.form_owner(node) {
                    if cx.resets_form(node) {
                        return if cx.window_of(cx.document_of(node)).is_some() {
                            ButtonAction::Reset(cx.root(form))
                        } else {
                            ButtonAction::None
                        };
                    }
                    if cx.is_submit_button(node) {
                        let ev = event.get(cx.gc);
                        let trusted = cx.event_flags(ev).trusted;
                        let prev_coords = if cx.input_kind(node) == Some(InputKind::Image) {
                            let prev = cx.input_selected_coordinate(node);
                            let coords = image_button_coordinate(cx, node, ev);
                            cx.set_input_selected_coordinate(node, coords);
                            Some(prev)
                        } else {
                            None
                        };
                        return ButtonAction::Submit {
                            form: cx.root(form),
                            trusted,
                            prev_coords,
                        };
                    }
                }
                if let Some(target) = cx.popover_invoker_target(node) {
                    let orig = orig_target.get(cx.gc);
                    // HTML §4.10.6: if the target popover is nested inside the
                    // invoker button and the click originated inside that
                    // popover, do not re-invoke it.
                    let click_inside_nested_popover = !Gc::ptr_eq(node, target)
                        && crate::dialog::is_flat_tree_inclusive_descendant(cx, target, node)
                        && crate::dialog::is_flat_tree_inclusive_descendant(cx, orig, target);
                    if !click_inside_nested_popover {
                        return ButtonAction::Popover {
                            target: cx.root(target),
                            action: cx.popover_target_action(node),
                        };
                    }
                }
                ButtonAction::None
            });
            match action {
                ButtonAction::None => {}
                ButtonAction::Reset(form) => crate::forms::reset_form(host, &form),
                ButtonAction::Submit {
                    form,
                    trusted,
                    prev_coords,
                } => {
                    crate::forms::submit_form(host, &form, Some(element), false, trusted);
                    if let Some(prev) = prev_coords {
                        host.mutate(|cx| {
                            cx.set_input_selected_coordinate(element.get(cx.gc), prev);
                        });
                    }
                }
                ButtonAction::Popover { target, action } => {
                    crate::popover::invoke_popover_target(host, element, &target, action);
                }
            }
        }
    }
}

/// Computes the CSS px `(x, y)` coordinate relative to an `<input type=image>`
/// element's border box for a click event (`(0, 0)` for simulated `.click()` or
/// when the element has no box).
fn image_button_coordinate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
    event: Gc<'gc, Event>,
) -> (i32, i32) {
    let id = cx.node_id(element);
    let is_simulated = CLICKING.with(|cell| {
        let list = cell.take();
        let found = list.contains(&id);
        cell.set(list);
        found
    });
    if is_simulated {
        return (0, 0);
    }
    let Some(data) = cx.mouse_event_data(event) else {
        return (0, 0);
    };
    let info = cx.mouse_event_info(data);
    let rect = crate::geometry::bounding_client_rect(cx, element);
    if rect.width == 0.0 && rect.height == 0.0 {
        return (0, 0);
    }
    let x: i32 = base::numerics::clamp_round(info.client_x - f64::from(rect.x));
    let y: i32 = base::numerics::clamp_round(info.client_y - f64::from(rect.y));
    (x.max(0), y.max(0))
}

/// `input` (composed) or `change`, trusted, bubbling, not cancelable, at
/// `target`.
fn fire_input_event<H: ScriptHost>(
    host: &mut H,
    target: &TargetRoot,
    event_type: dom::NameId,
    composed: bool,
) {
    let event = host.mutate(|cx| {
        let window = cx.target_window(target.get(cx.gc));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: true,
                cancelable: false,
                composed,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        Persistent::new(cx.gc, event)
    });
    dispatch(host, target, &event);
}

/// HTML's interactive content (Blink's `IsInteractiveContent`): a click on
/// it in a label is its own, not the label's control's; in a `<details>`'
/// summary, not the summary's.
fn is_interactive<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let Some(name) = cx.qualified_name(node) else {
        return false;
    };
    if name.namespace() != names::HTML_NAMESPACE {
        return false;
    }
    match name.local() {
        local::A => cx.attribute_value_by_id(node, local::HREF).is_some(),
        local::INPUT => cx.input_kind(node) != Some(InputKind::Hidden),
        local::AUDIO | local::VIDEO => cx.has_media_controls(node),
        local::IMG => cx.attribute_value_by_id(node, local::USEMAP).is_some(),
        local::BUTTON
        | local::DETAILS
        | local::EMBED
        | local::IFRAME
        | local::LABEL
        | local::SELECT
        | local::TEXTAREA => true,
        _ => false,
    }
}

/// Whether what the user did at `node`, in `summary`, is for interactive
/// content in between: its own, not the summary's (WebKit's
/// `isInSummaryInteractiveContent` and Firefox's; Blink's `IsClickableControl`
/// looks at the form controls alone).
pub(crate) fn is_in_interactive_content<'gc>(
    cx: &ApiCx<'_, 'gc>,
    node: NodeRef<'gc>,
    summary: NodeRef<'gc>,
) -> bool {
    std::iter::successors(Some(node), |&at| cx.parent_or_shadow_host(at))
        .take_while(|&at| !Gc::ptr_eq(at, summary))
        .any(|at| is_interactive(cx, at))
}

/// A label's activation: if the click wasn't on its labeled control, nor
/// on interactive content in the label, and the control isn't disabled,
/// the control takes the focus if it can and is clicked (a synthetic
/// click, trusted if this one was, with its modifier keys).
fn label_activation<H: ScriptHost>(
    host: &mut H,
    label: &NodeRoot,
    target: &NodeRoot,
    event: &Persistent<Event>,
) {
    let found = host.read(|cx| {
        let label = label.get(cx.gc);
        let control = cx.label_control(label)?;
        let mut at = Some(target.get(cx.gc));
        let mut in_label = true;
        while let Some(node) = at {
            if Gc::ptr_eq(node, control) {
                return None;
            }
            if Gc::ptr_eq(node, label) {
                in_label = false;
            }
            if in_label && is_interactive(cx, node) {
                return None;
            }
            // From inside a control's own tree too.
            at = cx.parent_or_shadow_host(node);
        }
        if cx.is_disabled_form_control(control) {
            return None;
        }
        let event = event.get(cx.gc);
        let modifiers = cx
            .mouse_event_data(event)
            .map_or(0, |data| cx.mouse_event_info(data).modifiers);
        Some((cx.root(control), cx.event_flags(event).trusted, modifiers))
    });
    let Some((control, trusted, modifiers)) = found else {
        return;
    };
    let document = host.mutate(|cx| cx.root(cx.document_of(control.get(cx.gc))));
    if host.mutate(|cx| focus::is_focusable_area(cx, control.get(cx.gc))) {
        focus::focusing_steps(host, &document, Some(&control), None);
    }
    simulated_click(host, &control, trusted, modifiers);
}

/// Whether `node` or an ancestor is a disabled form control: the user's
/// click on it isn't dispatched (HTML's "a form control that is disabled
/// must prevent any click events that are queued on the user interaction
/// task source"; a disabled button's text is the button's, and so are the
/// parts of a disabled control's shadow tree).
pub(crate) fn in_disabled_control<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let mut at = Some(node);
    while let Some(node) = at {
        if cx.is_disabled_form_control(node) {
            return true;
        }
        at = cx.parent(node).or_else(|| cx.shadow_host(node));
    }
    false
}

/// HTML's `click()`: a disabled form control does nothing; else a
/// synthetic click, not trusted.
pub(crate) fn click<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    if host.read(|cx| cx.is_disabled_form_control(this.get(cx.gc))) {
        return Ok(());
    }
    simulated_click(host, &this, false, 0);
    Ok(())
}

/// HTML's "fire a synthetic pointer event" named `click` at `element`
/// (Blink's `DispatchSimulatedClick`, dispatching a `PointerEvent`):
/// bubbling, cancelable, composed, its view the window, `detail` 1 as
/// Blink's; nothing if one is being dispatched at it already.
pub(crate) fn simulated_click<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    trusted: bool,
    modifiers: u16,
) {
    let id = host.read(|cx| cx.node_id(element.get(cx.gc)));
    let mut clicking = CLICKING.take();
    let started = !clicking.contains(&id);
    if started {
        clicking.push(id);
    }
    CLICKING.set(clicking);
    if !started {
        return;
    }
    let event = host.mutate(|cx| {
        let node = element.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let event = cx.create_event(
            event::CLICK,
            EventFlags {
                bubbles: true,
                cancelable: true,
                composed: true,
                trusted,
            },
            window.map(|window| cx.window_context(window)),
        );
        let info = MouseEventInfo {
            detail: 1,
            modifiers,
            ..MouseEventInfo::default()
        };
        cx.set_pointer_event_data(
            event,
            window,
            &info,
            None,
            &PointerEventInfo::synthetic(),
            PointerEventLists::default(),
        );
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::Node(element.clone()), &event);
    let mut clicking = CLICKING.take();
    clicking.retain(|clicking| *clicking != id);
    CLICKING.set(clicking);
}
