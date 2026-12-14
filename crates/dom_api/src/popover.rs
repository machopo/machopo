//! HTML Popover API (HTML §6.12; Blink's `HTMLElement` popover methods,
//! `PopoverData`, `Document::popover_stack_`, and popover invokers):
//! - `HTMLElement.prototype.popover`, `showPopover(options?)`,
//!   `hidePopover()`, `togglePopover(options?)`;
//! - `HTMLButtonElement` / `HTMLInputElement` `popoverTargetElement` and
//!   `popoverTargetAction` reflection and click activation;
//! - `"auto"` popover stack (`auto_popover_list`), ancestor calculation,
//!   light dismiss, `Escape` integration via `CloseWatcherStack`, and
//!   popover focusing / focus restoration.

use dom::names::{self, local};
use dom::{NodeId, NodeKind, NodeRef, NodeRoot, PopoverState, PopoverTargetAction, ToggleState};
use elise::Gc;

use crate::dialog::{
    fire_beforetoggle, is_flat_tree_inclusive_descendant, is_shadow_including_inclusive_descendant,
};
use crate::exception::{DomException, ExceptionName};
use crate::typed::{DomStr, ScriptHost, TogglePopoverInputRoot};
use crate::{ApiCx, ApiError};

/// Cap on re-entrant `hide_all_popovers_until` iterations when a hostile
/// `beforetoggle` listener keeps re-opening popovers.
const MAX_HIDE_POPOVER_ITERATIONS: usize = 64;

fn invalid_state(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidState,
        message: message.to_owned(),
    })
}

fn not_supported(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::NotSupported,
        message: message.to_owned(),
    })
}

// --- IDL reflections ---------------------------------------------------------

/// `HTMLElement.prototype.popover` getter (HTML §6.12.1).
pub(crate) fn popover<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    Ok(cx.popover_state(this).as_str().map(DomStr::fresh))
}

/// `HTMLElement.prototype.popover` setter (HTML §6.12.1).
pub(crate) fn set_popover<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: Option<&str>,
) -> Result<(), ApiError> {
    match value {
        Some(v) => cx.set_attribute(this, "popover", v),
        None => {
            cx.remove_attribute(this, "popover");
        }
    }
    Ok(())
}

/// `popoverTargetElement` getter (`HTMLButtonElement` / `HTMLInputElement`).
pub(crate) fn popover_target_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.resolve_popover_target_element(this))
}

/// `popoverTargetElement` setter (`HTMLButtonElement` / `HTMLInputElement`).
pub(crate) fn set_popover_target_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: Option<NodeRef<'gc>>,
) -> Result<(), ApiError> {
    cx.set_explicit_popover_target(this, value);
    Ok(())
}

/// `popoverTargetAction` getter (`HTMLButtonElement` / `HTMLInputElement`).
pub(crate) fn popover_target_action<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.popover_target_action(this).as_str()))
}

// --- Public JS methods -------------------------------------------------------

/// `HTMLElement.prototype.showPopover(optional ShowPopoverOptions options)`
/// (HTML §6.12.2).
pub(crate) fn show_popover<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    source: Option<NodeRoot>,
) -> Result<(), ApiError> {
    show_popover_internal(host, &this, source.as_ref(), true)
}

/// `HTMLElement.prototype.hidePopover()` (HTML §6.12.2).
pub(crate) fn hide_popover<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    hide_popover_internal(host, &this, true, true, true, false, None)
}

/// `HTMLElement.prototype.togglePopover(optional (TogglePopoverOptions or boolean) options)`
/// (HTML §6.12.2).
pub(crate) fn toggle_popover<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    options: TogglePopoverInputRoot,
) -> Result<bool, ApiError> {
    let force = options.force;
    let source = options.source.as_ref();

    // Validate popover attribute and connected/active state up front even when
    // `force` matches the current visibility (HTML §6.12.2).
    let is_open = host.read(|cx| {
        let el = this.get(cx.gc);
        if cx.popover_state(el) == PopoverState::None {
            return Err(not_supported(
                "Not supported on elements that are not popovers.",
            ));
        }
        let doc = cx.document_of(el);
        if !cx.is_connected(el) || !crate::history::is_fully_active(cx, doc) {
            return Err(invalid_state(
                "Invalid on disconnected or inactive popover elements.",
            ));
        }
        if !cx.is_popover_open(el) && cx.is_modal_dialog(el) {
            return Err(invalid_state(
                "Invalid on dialog elements that are already open as modal.",
            ));
        }
        if !cx.is_popover_open(el) && cx.is_fullscreen(el) {
            return Err(invalid_state(
                "Invalid on elements that are already fullscreen.",
            ));
        }
        Ok(cx.is_popover_open(el))
    })?;

    if is_open {
        if force != Some(true) {
            hide_popover_internal(host, &this, true, true, true, false, source)?;
        }
    } else if force != Some(false) {
        show_popover_internal(host, &this, source, true)?;
    }

    Ok(host.read(|cx| cx.is_popover_open(this.get(cx.gc))))
}

/// Activation behavior for `<button popovertarget>` / `<input popovertarget>`
/// (HTML §6.12.3).
pub(crate) fn invoke_popover_target<H: ScriptHost>(
    host: &mut H,
    invoker: &NodeRoot,
    target: &NodeRoot,
    action: PopoverTargetAction,
) {
    let is_open = host.read(|cx| {
        let el = target.get(cx.gc);
        if cx.popover_state(el) == PopoverState::None || !cx.is_connected(el) {
            return None;
        }
        Some(cx.is_popover_open(el))
    });
    let Some(is_open) = is_open else {
        return;
    };
    match action {
        PopoverTargetAction::Show => {
            if !is_open {
                let _ = show_popover_internal(host, target, Some(invoker), false);
            }
        }
        PopoverTargetAction::Hide => {
            if is_open {
                let _ =
                    hide_popover_internal(host, target, true, true, false, false, Some(invoker));
            }
        }
        PopoverTargetAction::Toggle => {
            if is_open {
                let _ =
                    hide_popover_internal(host, target, true, true, false, false, Some(invoker));
            } else {
                let _ = show_popover_internal(host, target, Some(invoker), false);
            }
        }
    }
}

/// Post-attribute-change hook (`ElementChange::PopoverAttributeChanged`):
/// hides an open popover whose `popover` attribute changed state or was
/// removed, firing `beforetoggle` and restoring focus (HTML §6.12.1).
pub(crate) fn hide_popover_on_attribute_change<H: ScriptHost>(host: &mut H, node_id: NodeId) {
    let target = host.read(|cx| {
        let el = cx.node_by_id(node_id)?;
        cx.is_popover_open(el).then(|| cx.root(el))
    });
    if let Some(el) = target {
        let _ = hide_popover_internal(host, &el, true, true, false, true, None);
    }
}

/// Closes open `"auto"` popovers when `<dialog>.show()` or
/// `<dialog>.showModal()` opens, preserving any `"auto"` popover that is a
/// flat-tree ancestor of `dialog` (excluding `dialog` itself when
/// `exclude_self == true`; HTML §4.11.4 / §6.12.2).
pub(crate) fn hide_popovers_for_dialog<H: ScriptHost>(
    host: &mut H,
    dialog: &NodeRoot,
    exclude_self: bool,
) {
    let setup = host.read(|cx| {
        let el = dialog.get(cx.gc);
        let doc = cx.document_of(el);
        if !cx.has_open_auto_popovers(doc) {
            return None;
        }
        let ancestor =
            find_topmost_popover_ancestor(cx, doc, el, None, exclude_self).map(|n| cx.root(n));
        Some((cx.root(doc), ancestor))
    });
    if let Some((doc, ancestor)) = setup {
        hide_all_popovers_until(host, &doc, ancestor.as_ref(), false, false);
    }
}

/// Closes open `"auto"` popovers when `element` enters fullscreen, preserving
/// any `"auto"` popover ancestor of `element` (`focus_previous = false`,
/// `fire_events = true`, WHATWG Fullscreen "fullscreen an element").
pub(crate) fn hide_popovers_for_fullscreen<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    let setup = host.read(|cx| {
        let el = element.get(cx.gc);
        let doc = cx.document_of(el);
        if !cx.has_open_auto_popovers(doc) {
            return None;
        }
        let ancestor = find_topmost_popover_ancestor(cx, doc, el, None, false).map(|n| cx.root(n));
        Some((cx.root(doc), ancestor))
    });
    if let Some((doc, ancestor)) = setup {
        hide_all_popovers_until(host, &doc, ancestor.as_ref(), false, true);
    }
}

/// Handles a `CloseWatcherTarget::Popover` close request from `Escape`.
pub(crate) fn close_popover_from_close_request<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    watcher_id: u64,
    node_id: NodeId,
) {
    let target = host.read(|cx| {
        let doc = document.get(cx.gc);
        if !cx.is_close_watcher_live(doc, watcher_id) {
            return None;
        }
        let el = cx.node_by_id(node_id)?;
        if !cx.is_connected(el) || !cx.is_popover_open(el) {
            return None;
        }
        Some(cx.root(el))
    });
    if let Some(el) = target {
        let _ = hide_popover_internal(host, &el, true, true, false, false, None);
    }
}

// --- Core Popover show / hide algorithms (HTML §6.12.2) ----------------------

fn check_popover_validity<'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
    expected_to_be_showing: bool,
    throw_exceptions: bool,
    expected_document: Option<NodeRef<'gc>>,
) -> Result<bool, ApiError> {
    if cx.popover_state(element) == PopoverState::None {
        if throw_exceptions {
            return Err(not_supported(
                "Not supported on elements that are not popovers.",
            ));
        }
        return Ok(false);
    }
    let is_open = cx.is_popover_open(element);
    if expected_to_be_showing != is_open {
        return Ok(false);
    }
    let document = cx.document_of(element);
    if !cx.is_connected(element)
        || !crate::history::is_fully_active(cx, document)
        || expected_document.is_some_and(|exp| !Gc::ptr_eq(document, exp))
    {
        if throw_exceptions {
            return Err(invalid_state(
                "Invalid on disconnected or inactive popover elements.",
            ));
        }
        return Ok(false);
    }
    if !expected_to_be_showing && cx.is_modal_dialog(element) {
        if throw_exceptions {
            return Err(invalid_state(
                "Invalid on dialog elements that are already open as modal.",
            ));
        }
        return Ok(false);
    }
    if !expected_to_be_showing && cx.is_fullscreen(element) {
        if throw_exceptions {
            return Err(invalid_state(
                "Invalid on elements that are already fullscreen.",
            ));
        }
        return Ok(false);
    }
    if !expected_to_be_showing
        && cx.popover_state(element) == PopoverState::Auto
        && cx.is_hiding_popover(document)
    {
        if throw_exceptions {
            return Err(invalid_state(
                "Cannot show a popover while another popover is being hidden.",
            ));
        }
        return Ok(false);
    }
    Ok(true)
}

/// HTML §6.12.2 "show popover algorithm".
pub(crate) fn show_popover_internal<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    source: Option<&NodeRoot>,
    throw_exceptions: bool,
) -> Result<(), ApiError> {
    let initial = host.read(|cx| -> Result<_, ApiError> {
        let el = element.get(cx.gc);
        if !check_popover_validity(cx, el, false, throw_exceptions, None)? {
            return Ok(None);
        }
        if cx.is_popover_showing_or_hiding(el) {
            return Ok(None);
        }
        let doc = cx.document_of(el);
        let state = cx.popover_state(el);
        Ok(Some((cx.root(doc), state)))
    })?;

    let Some((original_doc, initial_state)) = initial else {
        return Ok(());
    };

    // HTML §6.12.2 step 8: fire cancelable `beforetoggle` (closed -> open)
    // before hiding unrelated open `"auto"` popovers.
    host.mutate(|cx| cx.set_popover_showing_or_hiding(element.get(cx.gc), true));
    let not_canceled = fire_beforetoggle(
        host,
        element,
        ToggleState::Closed,
        ToggleState::Open,
        true,
        source,
    );
    host.mutate(|cx| cx.set_popover_showing_or_hiding(element.get(cx.gc), false));
    if !not_canceled {
        return Ok(());
    }

    // Re-check post-`beforetoggle` validity (HTML §6.12.2 step 10).
    let after_beforetoggle = host.read(|cx| -> Result<_, ApiError> {
        let el = element.get(cx.gc);
        let doc = original_doc.get(cx.gc);
        if !check_popover_validity(cx, el, false, throw_exceptions, Some(doc))? {
            return Ok(None);
        }
        if cx.popover_state(el) != initial_state {
            if throw_exceptions {
                return Err(invalid_state(
                    "Popover attribute changed during beforetoggle event.",
                ));
            }
            return Ok(None);
        }
        let src = source.map(|s| s.get(cx.gc));
        let ancestor = if initial_state == PopoverState::Auto {
            find_topmost_popover_ancestor(cx, doc, el, src, true).map(|n| cx.root(n))
        } else {
            None
        };
        Ok(Some(ancestor))
    })?;
    let Some(ancestor) = after_beforetoggle else {
        return Ok(());
    };

    // Hide unrelated open `auto` popovers (with `fireEvents = true`).
    if initial_state == PopoverState::Auto {
        hide_all_popovers_until(host, &original_doc, ancestor.as_ref(), false, true);
        // Re-check validity after closing other popovers (their `beforetoggle`
        // listeners may have removed, moved, or changed `element`).
        let post_hide = host.read(|cx| -> Result<_, ApiError> {
            let el = element.get(cx.gc);
            let doc = original_doc.get(cx.gc);
            if !check_popover_validity(cx, el, false, throw_exceptions, Some(doc))? {
                return Ok(None);
            }
            if cx.popover_state(el) != initial_state {
                if throw_exceptions {
                    return Err(invalid_state(
                        "Popover attribute changed while hiding other popovers.",
                    ));
                }
                return Ok(None);
            }
            if cx.is_popover_showing_or_hiding(el) {
                return Ok(None);
            }
            let src = source.map(|s| s.get(cx.gc));
            let post_ancestor =
                find_topmost_popover_ancestor(cx, doc, el, src, true).map(|n| cx.root(n));
            Ok(Some(post_ancestor))
        })?;
        let Some(post_ancestor) = post_hide else {
            return Ok(());
        };
        // Silently close any non-ancestor `auto` popovers opened during hide.
        hide_all_popovers_until(host, &original_doc, post_ancestor.as_ref(), false, false);
    }

    let opened = host.mutate(|cx| -> Result<bool, ApiError> {
        let el = element.get(cx.gc);
        let doc = original_doc.get(cx.gc);
        if !check_popover_validity(cx, el, false, throw_exceptions, Some(doc))? {
            return Ok(false);
        }
        if cx.popover_state(el) != initial_state {
            if throw_exceptions {
                return Err(invalid_state("Popover attribute changed while showing."));
            }
            return Ok(false);
        }
        let prev = (initial_state == PopoverState::Auto)
            .then(|| cx.focused_element(doc))
            .flatten();
        cx.set_popover_previously_focused(el, prev);
        let src = source.map(|s| s.get(cx.gc));
        cx.set_popover_invoker(el, src);
        cx.set_popover_open(el, true);
        cx.set_popover_opened_as_auto(el, initial_state == PopoverState::Auto);
        cx.add_to_top_layer(doc, el);
        if initial_state == PopoverState::Auto {
            cx.push_auto_popover(doc, el);
            cx.establish_popover_close_watcher(doc, el);
        }
        Ok(true)
    })?;
    if !opened {
        return Ok(());
    }

    // HTML §6.12.2: run popover focusing steps before queuing the `toggle`
    // task so removing `popover` during focus/blur still queues closing then
    // opening toggle events in order.
    focus_popover(host, element);

    host.mutate(|cx| {
        let el = element.get(cx.gc);
        let src = source.map(|s| s.get(cx.gc));
        cx.queue_popover_toggle_event_task(el, ToggleState::Closed, ToggleState::Open, src);
    });
    Ok(())
}

/// HTML §6.12.2 "hide popover algorithm".
pub(crate) fn hide_popover_internal<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    focus_previous: bool,
    fire_events: bool,
    throw_exceptions: bool,
    ignore_dom_state: bool,
    source: Option<&NodeRoot>,
) -> Result<(), ApiError> {
    let info = host.read(|cx| -> Result<_, ApiError> {
        let el = element.get(cx.gc);
        if !ignore_dom_state && !check_popover_validity(cx, el, true, throw_exceptions, None)? {
            return Ok(None);
        }
        if !cx.is_popover_open(el) || cx.is_popover_showing_or_hiding(el) {
            return Ok(None);
        }
        let doc = cx.document_of(el);
        let is_auto = cx.popover_opened_as_auto(el);
        Ok(Some((cx.root(doc), is_auto)))
    })?;

    let Some((document, is_auto)) = info else {
        return Ok(());
    };

    // If `element` is in `auto_popover_list`, first hide all `auto` popovers
    // stacked above `element`.
    if is_auto {
        hide_all_popovers_until(host, &document, Some(element), focus_previous, fire_events);
        let still_open = host.read(|cx| {
            let el = element.get(cx.gc);
            cx.is_popover_open(el) && !cx.is_popover_showing_or_hiding(el)
        });
        if !still_open {
            return Ok(());
        }
    }

    if fire_events {
        host.mutate(|cx| {
            cx.set_popover_showing_or_hiding(element.get(cx.gc), true);
            if is_auto {
                cx.enter_popover_hide(document.get(cx.gc));
            }
        });
        // Closing `beforetoggle` is synchronous and not cancelable.
        fire_beforetoggle(
            host,
            element,
            ToggleState::Open,
            ToggleState::Closed,
            false,
            source,
        );
        host.mutate(|cx| {
            cx.set_popover_showing_or_hiding(element.get(cx.gc), false);
            if is_auto {
                cx.leave_popover_hide(document.get(cx.gc));
            }
        });
    }

    let finish = host.mutate(|cx| {
        let el = element.get(cx.gc);
        if !cx.is_popover_open(el) {
            return None;
        }
        let doc = cx.document_of(el);
        let prev = cx.popover_previously_focused(el).map(|n| cx.root(n));
        let had_focus_in_popover = cx.focused_element(doc).is_some_and(|focused| {
            is_flat_tree_inclusive_descendant(cx, focused, el)
                || is_shadow_including_inclusive_descendant(cx, focused, el)
        });

        cx.destroy_popover_close_watcher(doc, el);
        let _ = cx.remove_auto_popover(doc, el);
        cx.set_popover_previously_focused(el, None);
        cx.set_popover_invoker(el, None);
        cx.set_popover_opened_as_auto(el, false);
        cx.set_popover_open(el, false);
        // Only remove from top layer if it isn't also a modal `<dialog>` or
        // fullscreen element.
        if !cx.is_modal_dialog(el) && !cx.is_fullscreen(el) {
            let _ = cx.remove_from_top_layer(doc, el);
        }
        if fire_events {
            cx.queue_popover_toggle_event_task(
                el,
                ToggleState::Open,
                ToggleState::Closed,
                source.map(|s| s.get(cx.gc)),
            );
        }
        Some((cx.root(doc), prev, had_focus_in_popover))
    });

    let Some((doc, prev, had_focus_in_popover)) = finish else {
        return Ok(());
    };

    if had_focus_in_popover {
        let restore = if focus_previous {
            prev.and_then(|prev_root| {
                host.mutate(|cx| {
                    let node = prev_root.get(cx.gc);
                    (cx.is_connected(node) && crate::focus::is_focusable_area(cx, node))
                        .then(|| (cx.root(cx.document_of(node)), prev_root.clone()))
                })
            })
        } else {
            None
        };
        if let Some((prev_doc, prev_node)) = restore {
            crate::focus::focusing_steps(host, &prev_doc, Some(&prev_node), None);
        } else {
            crate::focus::focus_fixup(host, &doc);
        }
    }

    Ok(())
}

/// HTML §6.12.2 "hide all popovers until": hides every open `"auto"` popover
/// strictly above `endpoint` (or all `"auto"` popovers if `endpoint` is
/// `None`).
pub(crate) fn hide_all_popovers_until<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    endpoint: Option<&NodeRoot>,
    focus_previous: bool,
    mut fire_events: bool,
) {
    let mut prev_len = usize::MAX;
    for _ in 0..MAX_HIDE_POPOVER_ITERATIONS {
        let next = host.read(|cx| {
            let doc = document.get(cx.gc);
            let list = cx.auto_popover_list(doc);
            if list.is_empty() {
                return None;
            }
            if let Some(ep) = endpoint {
                let ep_node = ep.get(cx.gc);
                let pos = list.iter().position(|&p| Gc::ptr_eq(p, ep_node))?;
                if pos.saturating_add(1) >= list.len() {
                    return None;
                }
            }
            let top = *list.last()?;
            Some((cx.root(top), list.len()))
        });
        let Some((top, len)) = next else {
            return;
        };
        // If `beforetoggle` keeps re-opening popovers so the stack fails to
        // shrink, suppress further `beforetoggle` events (HTML §6.12.2).
        if len >= prev_len {
            fire_events = false;
        }
        prev_len = len;
        let _ = hide_popover_internal(host, &top, focus_previous, fire_events, false, true, None);
    }
}

// --- Ancestor calculation & Light Dismiss (HTML §6.12.2) ---------------------

/// HTML §6.12.2 "topmost popover ancestor": finds the highest open `"auto"`
/// popover in `document`'s `auto_popover_list` that is an ancestor of `node`
/// (or `invoker`) via flat-tree containment or invoker chains.
///
/// When `is_popover == true`, `node` itself is excluded (we seek its strict
/// ancestor). When `is_popover == false` (light dismiss or `showModal()`),
/// `node` is checked inclusively, and for light dismiss (`include_invoker_targets`),
/// flat-tree inclusive ancestors carrying `popovertarget` pointing to an open
/// `"auto"` popover are also considered so clicking an invoker does not light-
/// dismiss its target popover before activation runs.
pub(crate) fn find_topmost_popover_ancestor<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    node: NodeRef<'gc>,
    invoker: Option<NodeRef<'gc>>,
    is_popover: bool,
) -> Option<NodeRef<'gc>> {
    find_topmost_popover_ancestor_impl(cx, document, node, invoker, is_popover, false)
}

/// Computes the nearest open `"auto"` popover ancestor for a pointer event
/// hitting `target` (HTML §6.12.2 "light dismiss open popovers"). Returns
/// `None` if `target` is outside all open `"auto"` popovers (meaning all open
/// `"auto"` popovers should be dismissed).
pub(crate) fn light_dismiss_popover_ancestor<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    target: Option<NodeRef<'gc>>,
) -> Option<NodeRef<'gc>> {
    if !cx.has_open_auto_popovers(document) {
        return None;
    }
    let target = target?;
    find_topmost_popover_ancestor_impl(cx, document, target, None, false, true)
}

fn find_topmost_popover_ancestor_impl<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    node: NodeRef<'gc>,
    invoker: Option<NodeRef<'gc>>,
    is_popover: bool,
    include_invoker_targets: bool,
) -> Option<NodeRef<'gc>> {
    let auto_list = cx.auto_popover_list(document);
    if auto_list.is_empty() {
        return None;
    }

    let auto_index = |candidate: NodeRef<'gc>| -> Option<usize> {
        if is_popover && Gc::ptr_eq(candidate, node) {
            return None;
        }
        auto_list.iter().position(|&p| Gc::ptr_eq(p, candidate))
    };

    let mut best: Option<(usize, NodeRef<'gc>)> = None;
    let mut record = |candidate: NodeRef<'gc>| {
        if let Some(idx) = auto_index(candidate)
            && best.is_none_or(|(best_idx, _)| idx > best_idx)
        {
            best = Some((idx, candidate));
        }
    };

    // Walk flat-tree ancestors and also follow `popover_invoker` edges from any
    // open popover (auto or manual) encountered along the way, using a visited
    // set to guard against cycles.
    let mut visited: Vec<NodeId> = Vec::new();
    let mut queue: Vec<NodeRef<'gc>> = Vec::new();
    if is_popover {
        if let Some(parent) = cx.flat_tree_parent(node) {
            queue.push(parent);
        }
    } else {
        queue.push(node);
    }
    if let Some(inv) = invoker {
        queue.push(inv);
    }

    while let Some(start) = queue.pop() {
        let mut cur = Some(start);
        while let Some(n) = cur {
            let id = cx.node_id(n);
            if visited.contains(&id) {
                break;
            }
            visited.push(id);
            record(n);
            if cx.is_popover_open(n)
                && let Some(inv) = cx.popover_invoker(n)
            {
                queue.push(inv);
            }
            if include_invoker_targets
                && let Some(target_pop) = cx.popover_invoker_target(n)
                && cx.is_popover_open(target_pop)
            {
                record(target_pop);
                queue.push(target_pop);
            }
            cur = cx.flat_tree_parent(n);
        }
    }

    best.map(|(_, pop)| pop)
}

/// Executes popover light dismiss on `pointerup` when `down_ancestor` and
/// `up_ancestor` refer to the same open `"auto"` popover (or both are `None`,
/// meaning outside all open `"auto"` popovers).
pub(crate) fn light_dismiss_popovers<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    down_ancestor: Option<&NodeRoot>,
    target: Option<&NodeRoot>,
) {
    let should_hide = host.read(|cx| {
        let doc = document.get(cx.gc);
        if !cx.has_open_auto_popovers(doc) {
            return false;
        }
        let up_ancestor = light_dismiss_popover_ancestor(cx, doc, target.map(|t| t.get(cx.gc)));
        match (down_ancestor, up_ancestor) {
            (None, None) => true,
            (Some(down), Some(up)) => Gc::ptr_eq(down.get(cx.gc), up),
            _ => false,
        }
    });
    if should_hide {
        // HTML §6.12.2: light dismiss hides above `ancestor` with
        // `focusPreviousElement = false` (pointer focus takes over) and
        // `fireEvents = true`.
        hide_all_popovers_until(host, document, down_ancestor, false, true);
    }
}

// --- Popover focusing steps (HTML §6.12.2.1) ---------------------------------

/// Runs HTML §6.12.2.1 "popover focusing steps": focuses `[autofocus]` on
/// `popover` itself or its first `[autofocus]` descendant (skipping nested
/// `<dialog>` and closed `[popover]` subtrees, respecting `delegatesFocus`),
/// and otherwise leaves focus untouched.
fn focus_popover<H: ScriptHost>(host: &mut H, popover: &NodeRoot) {
    let is_dialog = host.read(|cx| {
        cx.qualified_name(popover.get(cx.gc)) == Some(dom::QualifiedName::html(local::DIALOG))
    });
    if is_dialog {
        // HTML §6.12.2.1: if the popover is a `<dialog>`, delegate to the
        // dialog focusing steps.
        crate::dialog::focus_dialog(host, popover);
        return;
    }
    let target = host.mutate(|cx| {
        let el = popover.get(cx.gc);
        let document = cx.document_of(el);
        if !cx.is_connected(el) || cx.is_inert(el) {
            return None;
        }
        let control = find_popover_autofocus_target(cx, el)?;
        let top = cx.top_document(document);
        cx.set_autofocus_processed(top);
        Some((cx.root(document), cx.root(control)))
    });
    if let Some((document, control)) = target {
        crate::focus::focusing_steps(host, &document, Some(&control), None);
    }
}

fn find_popover_autofocus_target<'gc>(
    cx: &ApiCx<'_, 'gc>,
    popover: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    if cx
        .attribute_value_by_id(popover, local::AUTOFOCUS)
        .is_some()
    {
        if let Some(delegate) = resolve_shadow_autofocus_delegate(cx, popover) {
            return Some(delegate);
        }
        if crate::focus::is_focusable_area(cx, popover) {
            return Some(popover);
        }
    }
    scan_popover_autofocus(cx, popover)
}

fn scan_popover_autofocus<'gc>(cx: &ApiCx<'_, 'gc>, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    let mut stack: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(root), |&child| cx.next_sibling(child)).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if cx.kind(node) == NodeKind::Element {
            // Skip nested `<dialog>` elements and nested `[popover]` elements.
            if cx.qualified_name(node) == Some(dom::QualifiedName::html(local::DIALOG))
                || cx.popover_state(node) != PopoverState::None
            {
                continue;
            }
            if cx.is_inert(node) {
                continue;
            }
            if cx.attribute_value_by_id(node, local::AUTOFOCUS).is_some() {
                if let Some(delegate) = resolve_shadow_autofocus_delegate(cx, node) {
                    return Some(delegate);
                }
                if crate::focus::is_focusable_area(cx, node) {
                    return Some(node);
                }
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

fn resolve_shadow_autofocus_delegate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    host: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    let shadow = cx.shadow_root(host)?;
    let init = cx.shadow_root_init(shadow)?;
    if !init.delegates_focus {
        return None;
    }
    if let Some(target) = scan_popover_autofocus(cx, shadow) {
        return Some(target);
    }
    // Fallback: first sequentially focusable element in the delegatesFocus shadow tree.
    let mut stack: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(shadow), |&child| cx.next_sibling(child)).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if cx.kind(node) == NodeKind::Element {
            if cx.is_inert(node) {
                continue;
            }
            if let Some(nested) = resolve_shadow_autofocus_delegate(cx, node) {
                return Some(nested);
            }
            if crate::focus::is_sequentially_focusable_area(cx, node) {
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

/// Whether `element` is an HTML element (used by `ShowPopoverOptions` /
/// `TogglePopoverOptions` `source` validation).
pub(crate) fn is_html_element<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.kind(node) == NodeKind::Element
        && cx
            .qualified_name(node)
            .is_some_and(|q| q.namespace() == names::HTML_NAMESPACE)
}
