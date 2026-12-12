//! HTML `<dialog>` element (`HTMLDialogElement`), `ToggleEvent`, internal close
//! requests (`Escape` and `closedby="any"` light dismiss), and dialog focusing
//! / focus restoration (HTML §4.11.4, §6.1.3, §6.6.7; Blink's
//! `HTMLDialogElement`, `ToggleEvent`, `CloseWatcher`).

use dom::names::{self, event, local};
use dom::{
    CloseWatcherTarget, DialogClosedBy, DomString, Event, EventFlags, NodeKind, NodeRef, NodeRoot,
    QualifiedName, TargetRef, TargetRoot, ToggleState,
};
use elise::{Gc, Persistent};

use crate::exception::{DomException, ExceptionName};
use crate::interfaces::ToggleEventInit;
use crate::typed::{DomStr, OpFront, ScriptHost};
use crate::{ApiCx, ApiError, dispatch};

const HTML_DIALOG: QualifiedName = QualifiedName::html(local::DIALOG);

// --- ToggleEvent -------------------------------------------------------------

/// `new ToggleEvent(type, eventInitDict?)` (HTML §6.1.3).
pub(crate) fn construct_toggle_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &ToggleEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let source = match init.source {
        Some(ref handle) => {
            let node = op.object::<dom::Node>(cx, &handle.0);
            if cx.kind(node) != NodeKind::Element {
                return Err(ApiError::type_error(
                    "Failed to construct 'ToggleEvent': Failed to read the 'source' property from 'ToggleEventInit': Failed to convert value to 'Element'.",
                ));
            }
            Some(node)
        }
        None => None,
    };
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    cx.set_toggle_event_data(
        event,
        DomString::new(&init.oldState),
        DomString::new(&init.newState),
        source,
    );
    Ok(event)
}

/// `ToggleEvent.prototype.oldState`.
pub(crate) fn toggle_event_old_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomString, ApiError> {
    Ok(cx
        .toggle_event_old_state(this)
        .unwrap_or_else(|| DomString::new("")))
}

/// `ToggleEvent.prototype.newState`.
pub(crate) fn toggle_event_new_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomString, ApiError> {
    Ok(cx
        .toggle_event_new_state(this)
        .unwrap_or_else(|| DomString::new("")))
}

/// `ToggleEvent.prototype.source`: retargeted against `this`'s `currentTarget`
/// during dispatch (or `target` once dispatched; raw `source` before dispatch).
pub(crate) fn toggle_event_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    let Some(source) = cx.toggle_event_source(this) else {
        return Ok(None);
    };
    let retargeted = match cx
        .event_current_target(this)
        .or_else(|| cx.event_target(this))
    {
        Some(TargetRef::Node(against)) => cx.retarget(source, Some(against)),
        Some(TargetRef::Window(_) | TargetRef::EventTarget(_) | TargetRef::WorkerGlobal(_)) => {
            cx.retarget(source, None)
        }
        None => source,
    };
    Ok((cx.kind(retargeted) == NodeKind::Element).then_some(retargeted))
}

/// Fires a synchronous trusted `ToggleEvent` (`beforetoggle`) at `target`.
/// Returns `true` if the event was not canceled.
pub(crate) fn fire_beforetoggle<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    old_state: ToggleState,
    new_state: ToggleState,
    cancelable: bool,
    source: Option<&NodeRoot>,
) -> bool {
    let ev = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let event = cx.create_event(
            event::BEFORETOGGLE,
            EventFlags {
                bubbles: false,
                cancelable,
                composed: false,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        cx.set_toggle_event_data(
            event,
            DomString::new(old_state.as_str()),
            DomString::new(new_state.as_str()),
            source.map(|s| s.get(cx.gc)),
        );
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::Node(target.clone()), &ev)
}

/// Executes a queued coalesced `ElementTaskKind::Toggle(generation)` task.
pub(crate) fn run_toggle_task<H: ScriptHost>(host: &mut H, element: &NodeRoot, generation: u64) {
    let ev = host.mutate(|cx| {
        let node = element.get(cx.gc);
        let (old_state, new_state, source) = cx.take_toggle_task(node, generation)?;
        let window = cx.target_window(TargetRef::Node(node));
        let event = cx.create_event(
            event::TOGGLE,
            EventFlags {
                bubbles: false,
                cancelable: false,
                composed: false,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        cx.set_toggle_event_data(
            event,
            DomString::new(old_state.as_str()),
            DomString::new(new_state.as_str()),
            source,
        );
        Some(Persistent::new(cx.gc, event))
    });
    if let Some(ev) = ev {
        dispatch(host, &TargetRoot::Node(element.clone()), &ev);
    }
}

// --- HTMLDialogElement IDL members -------------------------------------------

/// `HTMLDialogElement.prototype.returnValue` getter.
pub(crate) fn return_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomString, ApiError> {
    Ok(cx.dialog_return_value(this))
}

/// `HTMLDialogElement.prototype.returnValue` setter.
pub(crate) fn set_return_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_dialog_return_value(this, DomString::new(value));
    Ok(())
}

/// `HTMLDialogElement.prototype.closedBy` getter: reflects the computed state
/// (`"any"`, `"closerequest"`, or `"none"`), resolving the Auto state to
/// `"closerequest"` while open as modal and `"none"` otherwise.
pub(crate) fn closed_by<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.dialog_closed_by_state(this).as_str()))
}

fn has_open_attribute<'gc>(cx: &ApiCx<'_, 'gc>, dialog: NodeRef<'gc>) -> bool {
    cx.attribute_value_by_id(dialog, local::OPEN).is_some()
}

fn invalid_state(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidState,
        message: message.to_owned(),
    })
}

/// `HTMLDialogElement.prototype.show()` (HTML §4.11.4).
pub(crate) fn show<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    show_dialog(host, &this, None)
}

pub(crate) fn show_dialog<H: ScriptHost>(
    host: &mut H,
    dialog: &NodeRoot,
    source: Option<&NodeRoot>,
) -> Result<(), ApiError> {
    let check = host.read(|cx| {
        let el = dialog.get(cx.gc);
        if has_open_attribute(cx, el) {
            if cx.is_modal_dialog(el) {
                return Err(invalid_state(
                    "Failed to execute 'show' on 'HTMLDialogElement': The dialog is already open as a modal dialog, and therefore cannot be opened as a non-modal dialog.",
                ));
            }
            return Ok(false);
        }
        Ok(true)
    })?;
    if !check {
        return Ok(());
    }

    if !fire_beforetoggle(
        host,
        dialog,
        ToggleState::Closed,
        ToggleState::Open,
        true,
        source,
    ) {
        return Ok(());
    }

    // HTML §4.11.4: opening a non-modal `<dialog>` hides open `"auto"` popovers
    // (preserving any strict ancestor popover).
    crate::popover::hide_popovers_for_dialog(host, dialog, true);

    let opened = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        if has_open_attribute(cx, el) {
            return false;
        }
        let document = cx.document_of(el);
        let prev = cx.focused_element(document);
        cx.set_previously_focused(el, prev);
        cx.queue_toggle_event_task(
            el,
            ToggleState::Closed,
            ToggleState::Open,
            source.map(|s| s.get(cx.gc)),
        );
        cx.set_attribute(el, "open", "");
        true
    });
    if !opened {
        return Ok(());
    }

    focus_dialog(host, dialog);
    Ok(())
}

/// `HTMLDialogElement.prototype.showModal()` (HTML §4.11.4).
pub(crate) fn show_modal<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    show_modal_dialog(host, &this, None)
}

pub(crate) fn show_modal_dialog<H: ScriptHost>(
    host: &mut H,
    dialog: &NodeRoot,
    source: Option<&NodeRoot>,
) -> Result<(), ApiError> {
    let check = host.read(|cx| {
        let el = dialog.get(cx.gc);
        if has_open_attribute(cx, el) {
            if cx.is_modal_dialog(el) {
                return Ok(false);
            }
            return Err(invalid_state(
                "Failed to execute 'showModal' on 'HTMLDialogElement': The element already has an 'open' attribute, and therefore cannot be opened modally.",
            ));
        }
        let document = cx.document_of(el);
        if !cx.is_connected(el) {
            return Err(invalid_state(
                "Failed to execute 'showModal' on 'HTMLDialogElement': The element is not connected.",
            ));
        }
        if !crate::history::is_fully_active(cx, document) {
            return Err(invalid_state(
                "Failed to execute 'showModal' on 'HTMLDialogElement': The element's document is not fully active.",
            ));
        }
        if cx.is_popover_open(el) {
            return Err(invalid_state(
                "Failed to execute 'showModal' on 'HTMLDialogElement': The dialog is already open as a popover, and therefore cannot be opened as a modal dialog.",
            ));
        }
        Ok(true)
    })?;
    if !check {
        return Ok(());
    }

    if !fire_beforetoggle(
        host,
        dialog,
        ToggleState::Closed,
        ToggleState::Open,
        true,
        source,
    ) {
        return Ok(());
    }

    // Re-check post-`beforetoggle` invariants before hiding popovers.
    let opened = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        let document = cx.document_of(el);
        // Re-check post-`beforetoggle` invariants: if script opened, removed,
        // deactivated, or opened the dialog as a popover during `beforetoggle`,
        // silently abort (HTML §4.11.4).
        if has_open_attribute(cx, el)
            || !cx.is_connected(el)
            || !crate::history::is_fully_active(cx, document)
            || cx.is_popover_open(el)
        {
            return false;
        }
        true
    });
    if !opened {
        return Ok(());
    }

    // HTML §4.11.4 step 10: hide non-ancestor open `auto` popovers silently
    // before promoting this modal dialog to the top layer.
    crate::popover::hide_popovers_for_dialog(host, dialog, false);

    let opened = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        let document = cx.document_of(el);
        if has_open_attribute(cx, el)
            || !cx.is_connected(el)
            || !crate::history::is_fully_active(cx, document)
            || cx.is_popover_open(el)
        {
            return false;
        }
        let prev = cx.focused_element(document);
        cx.set_previously_focused(el, prev);
        cx.queue_toggle_event_task(
            el,
            ToggleState::Closed,
            ToggleState::Open,
            source.map(|s| s.get(cx.gc)),
        );
        cx.set_attribute(el, "open", "");
        cx.add_to_top_layer(document, el);
        cx.set_modal_dialog(document, el, true);
        true
    });
    if !opened {
        return Ok(());
    }

    focus_dialog(host, dialog);
    Ok(())
}

/// `HTMLDialogElement.prototype.close(optional DOMString returnValue)` (HTML §4.11.4).
pub(crate) fn close<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    return_value: Option<String>,
) -> Result<(), ApiError> {
    close_dialog(
        host,
        &this,
        return_value.as_deref().map(DomString::new),
        None,
    );
    Ok(())
}

/// HTML's "close the dialog" algorithm (HTML §4.11.4).
pub(crate) fn close_dialog<H: ScriptHost>(
    host: &mut H,
    dialog: &NodeRoot,
    return_value: Option<DomString>,
    source: Option<&NodeRoot>,
) {
    let is_open = host.read(|cx| has_open_attribute(cx, dialog.get(cx.gc)));
    if !is_open {
        return;
    }

    // Closing `beforetoggle` is synchronous and not cancelable.
    fire_beforetoggle(
        host,
        dialog,
        ToggleState::Open,
        ToggleState::Closed,
        false,
        source,
    );

    let state = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        if !has_open_attribute(cx, el) {
            return None;
        }
        let document = cx.document_of(el);
        let prev = cx.previously_focused(el).map(|node| cx.root(node));
        let was_modal = cx.is_modal_dialog(el);
        // HTML §4.11.4: restore focus if focus is inside the dialog (flat-tree
        // or shadow-including), or if a modal dialog was blurred (`None`).
        // A modeless dialog whose focus moved to `document.body` (`None`) must
        // not steal focus back.
        let had_focus_in_dialog = match cx.focused_element(document) {
            None => was_modal,
            Some(focused) => {
                is_flat_tree_inclusive_descendant(cx, focused, el)
                    || is_shadow_including_inclusive_descendant(cx, focused, el)
            }
        };
        // Removing `[open]` runs `dialog_open_attribute_removed`: removes from
        // top layer, updates `:modal` and topmost modal dialog inertness,
        // destroys the close watcher, and clears `previously_focused`.
        cx.remove_attribute(el, "open");
        if let Some(value) = return_value {
            cx.set_dialog_return_value(el, value);
        }
        cx.queue_toggle_event_task(
            el,
            ToggleState::Open,
            ToggleState::Closed,
            source.map(|s| s.get(cx.gc)),
        );
        cx.queue_element_task(el, event::CLOSE);
        Some((cx.root(document), prev, had_focus_in_dialog))
    });

    let Some((document, prev, had_focus_in_dialog)) = state else {
        return;
    };

    // Restore focus to `previously_focused` without scrolling (preventScroll),
    // or clear focus if focus remained inside the now-closed dialog.
    if had_focus_in_dialog {
        let restore = prev.and_then(|prev_root| {
            host.mutate(|cx| {
                let node = prev_root.get(cx.gc);
                (cx.is_connected(node) && crate::focus::is_focusable_area(cx, node))
                    .then(|| (cx.root(cx.document_of(node)), prev_root.clone()))
            })
        });
        if let Some((prev_doc, prev_node)) = restore {
            crate::focus::focusing_steps(host, &prev_doc, Some(&prev_node), None);
        } else {
            let needs_blur = host.mutate(|cx| {
                let doc = document.get(cx.gc);
                let el = dialog.get(cx.gc);
                cx.focused_element(doc).is_some_and(|focused| {
                    (is_flat_tree_inclusive_descendant(cx, focused, el)
                        || is_shadow_including_inclusive_descendant(cx, focused, el))
                        && !crate::focus::is_focusable_area(cx, focused)
                })
            });
            if needs_blur {
                crate::focus::focusing_steps(host, &document, None, None);
            }
        }
    }
}

/// `HTMLDialogElement.prototype.requestClose(optional DOMString returnValue)`
/// (HTML §4.11.4): bypasses `closedby` and close-watcher abuse prevention.
pub(crate) fn request_close<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    return_value: Option<String>,
) -> Result<(), ApiError> {
    request_close_dialog_internal(
        host,
        &this,
        return_value.as_deref().map(DomString::new),
        None,
        true,
    );
    Ok(())
}

/// Runs `<dialog>`'s request-to-close steps: fires synchronous `cancel`
/// (cancelable when `cancelable == true`), then closes the dialog if not
/// canceled and still open. Returns `true` if `cancel` was canceled.
fn request_close_dialog_internal<H: ScriptHost>(
    host: &mut H,
    dialog: &NodeRoot,
    return_value: Option<DomString>,
    source: Option<&NodeRoot>,
    cancelable: bool,
) -> bool {
    let can_request = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        let document = cx.document_of(el);
        if !has_open_attribute(cx, el)
            || !cx.is_connected(el)
            || !crate::history::is_fully_active(cx, document)
            || cx.is_requesting_close(el)
        {
            return false;
        }
        cx.set_requesting_close(el, true);
        true
    });
    if !can_request {
        return false;
    }

    let cancel_event = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(el));
        let event = cx.create_event(
            event::CANCEL,
            EventFlags {
                bubbles: false,
                cancelable,
                composed: false,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        Persistent::new(cx.gc, event)
    });
    let not_canceled = dispatch(host, &TargetRoot::Node(dialog.clone()), &cancel_event);
    host.mutate(|cx| cx.set_requesting_close(dialog.get(cx.gc), false));
    if !not_canceled {
        return true;
    }
    // Re-check open & connected state in case a `cancel` listener closed or
    // detached the dialog.
    let still_open = host.read(|cx| {
        let el = dialog.get(cx.gc);
        has_open_attribute(cx, el)
            && cx.is_connected(el)
            && crate::history::is_fully_active(cx, cx.document_of(el))
    });
    if still_open {
        close_dialog(host, dialog, return_value, source);
    }
    false
}

// --- Escape & Light Dismiss --------------------------------------------------

/// Handles an uncanceled `Escape` keydown against `document`'s internal close
/// request stack (HTML §6.6.7). Returns `true` if a close-watcher group existed.
pub(crate) fn handle_escape_close_request<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
) -> bool {
    let Some((entries, can_prevent_close)) =
        host.mutate(|cx| cx.begin_close_watcher_request(document.get(cx.gc)))
    else {
        return false;
    };

    for (watcher_id, target, _initial_enabled) in entries {
        match target {
            CloseWatcherTarget::Dialog(node_id) => {
                let dialog = host.read(|cx| {
                    let doc = document.get(cx.gc);
                    if !cx.is_close_watcher_live(doc, watcher_id) {
                        return None;
                    }
                    let el = cx.node_by_id(node_id)?;
                    if !cx.is_connected(el)
                        || !has_open_attribute(cx, el)
                        || cx.dialog_closed_by_state(el) == DialogClosedBy::None
                    {
                        return None;
                    }
                    Some(cx.root(el))
                });
                let Some(dialog) = dialog else {
                    continue;
                };
                if request_close_dialog_internal(host, &dialog, None, None, can_prevent_close) {
                    // Canceled: abort closing the remainder of this group.
                    break;
                }
            }
            CloseWatcherTarget::Popover(node_id) => {
                crate::popover::close_popover_from_close_request(
                    host, document, watcher_id, node_id,
                );
            }
        }
    }
    true
}

/// Computes which `<dialog>` (if any) would be light-dismissed by a pointer
/// event hitting `(target, is_backdrop)` in `document` (HTML §4.11.4.2).
///
/// Only the topmost close watcher is eligible: an inner dialog with
/// `closedby="none"` or `closedby="closerequest"` blocks light dismiss of any
/// outer `closedby="any"` dialog. Clicking `::backdrop` (`is_backdrop == true`)
/// counts as outside the dialog's box, whereas clicking the dialog's own box or
/// any flat-tree descendant (including overflowing children) counts as inside.
pub(crate) fn light_dismiss_target<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    target: Option<NodeRef<'gc>>,
    is_backdrop: bool,
) -> Option<NodeRef<'gc>> {
    let (_, CloseWatcherTarget::Dialog(node_id), _) = cx.topmost_dialog_close_watcher(document)?
    else {
        return None;
    };
    let dialog = cx.node_by_id(node_id)?;
    if !cx.is_connected(dialog)
        || !has_open_attribute(cx, dialog)
        || cx.dialog_closed_by_state(dialog) != DialogClosedBy::Any
    {
        return None;
    }
    if is_backdrop && target.is_some_and(|node| Gc::ptr_eq(node, dialog)) {
        return Some(dialog);
    }
    if target.is_some_and(|node| is_flat_tree_inclusive_descendant(cx, node, dialog)) {
        return None;
    }
    Some(dialog)
}

/// Light-dismisses `dialog` after matching `pointerdown` and `pointerup`
/// targets outside `dialog` (HTML §4.11.4.2).
pub(crate) fn light_dismiss_dialog<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    dialog: &NodeRoot,
) {
    let eligible = host.read(|cx| {
        let doc = document.get(cx.gc);
        let el = dialog.get(cx.gc);
        if !cx.is_connected(el)
            || !has_open_attribute(cx, el)
            || cx.dialog_closed_by_state(el) != DialogClosedBy::Any
        {
            return false;
        }
        matches!(
            cx.topmost_close_watcher(doc),
            Some((_, CloseWatcherTarget::Dialog(id), _)) if id == cx.node_id(el)
        )
    });
    if !eligible {
        return;
    }
    // Light dismiss is triggered by a real pointer gesture (which notified user
    // activation on pointerdown), so `cancel` is cancelable.
    request_close_dialog_internal(host, dialog, None, None, true);
}

// --- <form method="dialog"> helper -------------------------------------------

/// Finds `form`'s nearest ancestor HTML `<dialog>` in the same tree scope
/// (does not cross shadow boundaries; HTML §4.10.21.3).
pub(crate) fn ancestor_dialog_for_form<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    std::iter::successors(cx.parent(form), |&node| cx.parent(node)).find(|&node| {
        cx.kind(node) == NodeKind::Element && cx.qualified_name(node) == Some(HTML_DIALOG)
    })
}

/// Computes the `<dialog>` return value for a `<form method="dialog">`
/// submission (HTML §4.10.21.3 / Blink's `HTMLFormElement::SubmitDialog`):
/// - `<input type="image">` submitter: `"{x},{y}"` selected coordinate;
/// - submitter with a `value` content attribute: that attribute's value;
/// - submitter without a `value` content attribute: `None` (leave unchanged);
/// - no submitter (`form.submit()`): `Some("")`.
pub(crate) fn form_dialog_return_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    submitter: Option<NodeRef<'gc>>,
) -> Option<DomString> {
    let Some(sub) = submitter else {
        return Some(DomString::new(""));
    };
    if cx.input_kind(sub) == Some(dom::InputKind::Image) {
        let (x, y) = cx.input_selected_coordinate(sub);
        return Some(DomString::new(&format!("{x},{y}")));
    }
    cx.attribute_value_by_id(sub, local::VALUE)
        .map(|val| val.borrow().clone())
}

// --- Dialog focusing steps (HTML §4.11.4.1) ----------------------------------

/// Runs HTML §4.11.4.1 "dialog focusing steps" for `dialog`.
pub(crate) fn focus_dialog<H: ScriptHost>(host: &mut H, dialog: &NodeRoot) {
    enum Action {
        Focus {
            document: NodeRoot,
            target: NodeRoot,
        },
        FixupOnly {
            document: NodeRoot,
        },
        Nothing,
    }

    let action = host.mutate(|cx| {
        let el = dialog.get(cx.gc);
        let document = cx.document_of(el);
        // HTML §4.11.4.1: showing a dialog marks the top-level document's
        // autofocus as processed so later document autofocus candidates skip.
        let top = cx.top_document(document);
        cx.set_autofocus_processed(top);

        if !cx.is_connected(el) {
            return Action::Nothing;
        }
        if cx.is_inert(el) {
            return Action::FixupOnly {
                document: cx.root(document),
            };
        }

        if let Some(target) = find_dialog_focus_target(cx, el) {
            return Action::Focus {
                document: cx.root(document),
                target: cx.root(target),
            };
        }

        // No focusable delegate: focus the `<dialog>` element itself if it is
        // being rendered (HTML §4.11.4.1).
        if crate::focus::is_rendered_for_focus(cx, el) {
            return Action::Focus {
                document: cx.root(document),
                target: dialog.clone(),
            };
        }

        Action::FixupOnly {
            document: cx.root(document),
        }
    });

    match action {
        Action::Focus { document, target } => {
            crate::focus::focusing_steps(host, &document, Some(&target), None);
        }
        Action::FixupOnly { document } => {
            crate::focus::focus_fixup(host, &document);
        }
        Action::Nothing => {}
    }
}

/// Finds the focus delegate inside `dialog` (HTML §4.11.4.1):
/// 1. First element in `dialog`'s tree (including `dialog` itself, skipping
///    nested `<dialog>` subtrees) with an `autofocus` attribute that is
///    focusable (or a `delegatesFocus` shadow host with a focusable delegate);
/// 2. Else the first sequentially focusable descendant in `dialog`'s tree
///    (skipping nested `<dialog>` subtrees, delegating into `delegatesFocus`
///    shadow hosts).
fn find_dialog_focus_target<'gc>(
    cx: &ApiCx<'_, 'gc>,
    dialog: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    // Check `dialog` itself for `autofocus` first.
    if cx.attribute_value_by_id(dialog, local::AUTOFOCUS).is_some() {
        if let Some(delegate) = resolve_shadow_focus_delegate(cx, dialog) {
            return Some(delegate);
        }
        if crate::focus::is_rendered_for_focus(cx, dialog) {
            return Some(dialog);
        }
    }

    // Pass 1: `[autofocus]` descendants in `dialog`'s own tree.
    if let Some(target) = scan_tree_for_focus(cx, dialog, true) {
        return Some(target);
    }

    // Pass 2: first sequentially focusable descendant in `dialog`'s own tree.
    scan_tree_for_focus(cx, dialog, false)
}

/// Walks `root`'s light/shadow-local descendants in tree order, skipping nested
/// `<dialog>` elements and inert subtrees.
fn scan_tree_for_focus<'gc>(
    cx: &ApiCx<'_, 'gc>,
    root: NodeRef<'gc>,
    autofocus_only: bool,
) -> Option<NodeRef<'gc>> {
    let mut stack: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(root), |&child| cx.next_sibling(child)).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if cx.kind(node) == NodeKind::Element {
            // Skip nested `<dialog>` elements and their subtrees.
            if cx.qualified_name(node) == Some(HTML_DIALOG) {
                continue;
            }
            if cx.is_inert(node) {
                continue;
            }
            if autofocus_only {
                if cx.attribute_value_by_id(node, local::AUTOFOCUS).is_some() {
                    if let Some(delegate) = resolve_shadow_focus_delegate(cx, node) {
                        return Some(delegate);
                    }
                    if crate::focus::is_focusable_area(cx, node) {
                        return Some(node);
                    }
                }
            } else if let Some(delegate) = resolve_shadow_focus_delegate(cx, node) {
                return Some(delegate);
            } else if crate::focus::is_sequentially_focusable_area(cx, node) {
                return Some(node);
            }
        }
        let first = stack.len();
        stack.extend(std::iter::successors(cx.first_child(node), |&child| {
            cx.next_sibling(child)
        }));
        stack[first..].reverse();
    }
    None
}

/// If `host` is a shadow host whose shadow root has `delegatesFocus == true`,
/// resolves its first focusable delegate inside that shadow tree (preferring
/// `[autofocus]` elements, then sequentially focusable elements).
fn resolve_shadow_focus_delegate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    host: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    let shadow = cx.shadow_root(host)?;
    let init = cx.shadow_root_init(shadow)?;
    if !init.delegates_focus {
        return None;
    }
    scan_tree_for_focus(cx, shadow, true).or_else(|| scan_tree_for_focus(cx, shadow, false))
}

pub(crate) fn is_shadow_including_inclusive_descendant<'gc>(
    cx: &ApiCx<'_, 'gc>,
    node: NodeRef<'gc>,
    ancestor: NodeRef<'gc>,
) -> bool {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, ancestor) {
            return true;
        }
        cur = cx.parent(n).or_else(|| cx.shadow_host(n));
    }
    false
}

pub(crate) fn is_flat_tree_inclusive_descendant<'gc>(
    cx: &ApiCx<'_, 'gc>,
    node: NodeRef<'gc>,
    ancestor: NodeRef<'gc>,
) -> bool {
    std::iter::successors(Some(node), |&n| cx.flat_tree_parent(n)).any(|n| Gc::ptr_eq(n, ancestor))
}
