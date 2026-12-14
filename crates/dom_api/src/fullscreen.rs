//! Fullscreen API (WHATWG Fullscreen, Blink's `core/fullscreen/fullscreen.cc`):
//! `Element.requestFullscreen(options)`, `Document.exitFullscreen()`,
//! `Document.fullscreenEnabled`, `Document.fullscreen`,
//! `DocumentOrShadowRoot.fullscreenElement`, and `fullscreenchange` /
//! `fullscreenerror` event dispatch.

use dom::{EventFlags, FullscreenEventKind, NodeId, NodeRef, NodeRoot, TargetRoot, Window, names};
use elise::{Gc, Persistent};
use gfx::PointF;
use site::PermissionsPolicyFeature;

use crate::interfaces::FullscreenOptions;
use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError};

const VALID_NAVIGATION_UI: &[&str] = &["auto", "show", "hide"];

/// Whether `element`'s namespace and local name are eligible for fullscreen
/// (WHATWG Fullscreen `requestFullscreen()` step 5): any HTML element except
/// `<dialog>`, SVG `<svg>`, or MathML `<math>`.
fn is_fullscreen_eligible_element<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    let Some(qname) = cx.qualified_name(element) else {
        return false;
    };
    let ns = qname.namespace();
    let local = qname.local();
    if ns == names::HTML_NAMESPACE {
        local != names::local::DIALOG
    } else if ns == names::SVG_NAMESPACE {
        local == names::local::SVG
    } else if ns == names::MATHML_NAMESPACE {
        local == names::local::MATH
    } else {
        false
    }
}

/// WHATWG Fullscreen "fullscreen element ready check": `element` is connected
/// and its node document is allowed to use the `"fullscreen"` policy feature.
fn element_ready_check<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    cx.is_connected(element)
        && cx.document_allows_feature(
            cx.document_of(element),
            PermissionsPolicyFeature::Fullscreen,
        )
}

/// `Element.prototype.requestFullscreen(options)` (WHATWG Fullscreen §3).
pub(crate) fn request_fullscreen<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    options: &FullscreenOptions,
) -> Result<u64, ApiError> {
    if !VALID_NAVIGATION_UI.contains(&options.navigationUI.as_str()) {
        return Err(ApiError::type_error(format!(
            "Failed to execute 'requestFullscreen' on 'Element': The provided value '{}' is not a valid enum value of type FullscreenNavigationUI.",
            options.navigationUI
        )));
    }

    let doc = cx.document_of(this);
    if !crate::history::is_fully_active(cx, doc) {
        return Err(ApiError::type_error("Document is not active"));
    }

    let has_activation = cx
        .window_of(doc)
        .is_some_and(|window| cx.has_transient_activation(window));
    let ready = is_fullscreen_eligible_element(cx, this)
        && !cx.is_popover_open(this)
        && element_ready_check(cx, this)
        && has_activation;
    if !ready {
        cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Error, cx.node_id(this));
        cx.queue_fullscreen_steps_task(doc);
        return Err(ApiError::type_error("Fullscreen request failed"));
    }

    crate::frame::consume_activation(cx, doc);
    let promise = cx.new_promise_number();
    cx.queue_fullscreen_request_task(doc, this, promise);
    Ok(promise)
}

/// `Document.prototype.exitFullscreen()` (WHATWG Fullscreen §4).
pub(crate) fn exit_fullscreen<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<u64, ApiError> {
    if !crate::history::is_fully_active(cx, this) {
        return Err(ApiError::type_error("Document is not active"));
    }
    if cx.fullscreen_element(this).is_none() {
        return Err(ApiError::type_error(
            "Document not active or not in fullscreen",
        ));
    }
    let promise = cx.new_promise_number();
    cx.queue_fullscreen_exit_task(this, promise);
    Ok(promise)
}

/// `Document.prototype.fullscreenEnabled` (WHATWG Fullscreen §3).
pub(crate) fn fullscreen_enabled<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<bool, ApiError> {
    Ok(crate::history::is_fully_active(cx, this)
        && cx.document_allows_feature(this, PermissionsPolicyFeature::Fullscreen))
}

/// `Document.prototype.fullscreen` (legacy boolean; WHATWG Fullscreen §3).
pub(crate) fn document_fullscreen<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<bool, ApiError> {
    Ok(cx.fullscreen_element(this).is_some())
}

/// `Document.prototype.fullscreenElement` (`DocumentOrShadowRoot` mixin).
pub(crate) fn document_fullscreen_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    let Some(el) = cx.fullscreen_element(this) else {
        return Ok(None);
    };
    let candidate = cx.retarget(el, Some(this));
    Ok(Gc::ptr_eq(cx.root_node(candidate, false), this).then_some(candidate))
}

/// `ShadowRoot.prototype.fullscreenElement` (`DocumentOrShadowRoot` mixin).
pub(crate) fn shadow_fullscreen_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    if !cx
        .shadow_host(this)
        .is_some_and(|host| cx.is_connected(host))
    {
        return Ok(None);
    }
    let Some(el) = cx.fullscreen_element(cx.document_of(this)) else {
        return Ok(None);
    };
    let candidate = cx.retarget(el, Some(this));
    Ok(Gc::ptr_eq(cx.root_node(candidate, false), this).then_some(candidate))
}

/// WHATWG Fullscreen "run the fullscreen steps" for `document`: drains
/// pending `fullscreenchange` / `fullscreenerror` entries and dispatches each
/// with `bubbles: true, composed: true` at the element (falling back to
/// `document` if disconnected or adopted into another document).
pub fn run_fullscreen_steps<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let pending = host.mutate(|cx| cx.take_pending_fullscreen_events(document.get(cx.gc)));
    for (kind, element_id) in pending {
        let event_type = match kind {
            FullscreenEventKind::Change => names::event::FULLSCREENCHANGE,
            FullscreenEventKind::Error => names::event::FULLSCREENERROR,
        };
        let (target, event) = host.mutate(|cx| {
            let doc = document.get(cx.gc);
            let target_root = match cx.node_by_id(element_id) {
                Some(el) if cx.is_connected(el) && Gc::ptr_eq(cx.document_of(el), doc) => {
                    TargetRoot::Node(cx.root(el))
                }
                _ => TargetRoot::Node(document.clone()),
            };
            let window = cx.window_of(doc);
            let event = cx.create_event(
                event_type,
                EventFlags {
                    bubbles: true,
                    cancelable: false,
                    composed: true,
                    trusted: true,
                },
                window.map(|w| cx.window_context(w)),
            );
            (target_root, Persistent::new(cx.gc, event))
        });
        crate::event_target::dispatch(host, &target, &event);
    }
}

/// Completes a deferred `Element.requestFullscreen()` task on `window`.
pub(crate) fn run_fullscreen_request_task<H: ScriptHost>(
    host: &mut H,
    window: &Persistent<Window>,
    element: &NodeRoot,
    promise: u64,
) {
    let document = host.read(|cx| cx.root(cx.window_document(window.get(cx.gc))));
    apply_fullscreen_enter(host, &document, element, Some(promise), true);
}

/// Completes a deferred `Document.exitFullscreen()` task on `document`.
pub(crate) fn run_fullscreen_exit_task<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    promise: u64,
) {
    apply_fullscreen_exit(host, document, Some(promise));
}

/// Applies the result of a fullscreen enter request on `document` for
/// `element` (shared between single-document local completion and
/// Browser-coordinated replies).
pub fn apply_fullscreen_enter<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: &NodeRoot,
    promise: Option<u64>,
    granted: bool,
) {
    enum EnterPrecheck {
        Reject(NodeId),
        AlreadyTopmost,
        Proceed,
    }

    let check = host.read(|cx| {
        let doc = document.get(cx.gc);
        let el = element.get(cx.gc);
        let el_id = cx.node_id(el);
        if !granted
            || !crate::history::is_fully_active(cx, doc)
            || !cx.is_connected(el)
            || !Gc::ptr_eq(cx.document_of(el), doc)
            || !is_fullscreen_eligible_element(cx, el)
            || cx.is_popover_open(el)
            || !cx.document_allows_feature(doc, PermissionsPolicyFeature::Fullscreen)
        {
            return EnterPrecheck::Reject(el_id);
        }
        if cx
            .fullscreen_element(doc)
            .is_some_and(|cur| Gc::ptr_eq(cur, el))
        {
            return EnterPrecheck::AlreadyTopmost;
        }
        EnterPrecheck::Proceed
    });

    match check {
        EnterPrecheck::Reject(el_id) => {
            reject_and_fire_error(host, document, el_id, promise);
            return;
        }
        EnterPrecheck::AlreadyTopmost => {
            if let Some(promise) = promise {
                host.settle_promises(&[promise], None);
            }
            return;
        }
        EnterPrecheck::Proceed => {}
    }

    // WHATWG Fullscreen "fullscreen an element" steps 1-2: hide open auto
    // popovers (leaving manual popovers open). `beforetoggle` handlers may run
    // arbitrary script, so re-verify eligibility before mutating top layer.
    crate::popover::hide_popovers_for_fullscreen(host, element);

    let entered = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let el = element.get(cx.gc);
        let el_id = cx.node_id(el);
        if !crate::history::is_fully_active(cx, doc)
            || !cx.is_connected(el)
            || !Gc::ptr_eq(cx.document_of(el), doc)
            || !is_fullscreen_eligible_element(cx, el)
            || cx.is_popover_open(el)
            || !cx.document_allows_feature(doc, PermissionsPolicyFeature::Fullscreen)
        {
            return Err(el_id);
        }
        if cx.fullscreen_element(doc).is_none()
            && cx.saved_fullscreen_scroll(doc).is_none()
            && let Some(scroll) = cx.with_layout(doc, |layout| layout.viewport().scroll)
        {
            cx.set_saved_fullscreen_scroll(doc, Some((scroll.x, scroll.y)));
        }
        let _ = cx.enter_fullscreen_element(doc, el);
        cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, el_id);
        Ok(())
    });

    match entered {
        Ok(()) => {
            run_fullscreen_steps(host, document);
            if let Some(promise) = promise {
                host.settle_promises(&[promise], None);
            }
        }
        Err(el_id) => reject_and_fire_error(host, document, el_id, promise),
    }
}

/// Pops the topmost fullscreen element from `document` (WHATWG Fullscreen
/// "exit fullscreen"), restoring saved viewport scroll when the last
/// fullscreen element exits.
pub fn apply_fullscreen_exit<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    promise: Option<u64>,
) {
    let exited = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let Some(el) = cx.fullscreen_element(doc) else {
            return false;
        };
        let el_id = cx.node_id(el);
        let _ = cx.exit_fullscreen_element(doc, el);
        restore_scroll_if_exited(cx, doc);
        cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, el_id);
        true
    });

    if exited {
        run_fullscreen_steps(host, document);
    }
    if let Some(promise) = promise {
        host.settle_promises(&[promise], None);
    }
}

/// Post-removal hook (`ElementChange::FullscreenElementRemoved`): queues
/// `fullscreenchange` (whose target will fall back to `document` since the
/// removed element is disconnected) and restores viewport scroll when no
/// fullscreen elements remain.
pub(crate) fn handle_fullscreen_element_removed<H: ScriptHost>(
    host: &mut H,
    document_id: NodeId,
    element_id: NodeId,
) {
    host.mutate(|cx| {
        let Some(doc) = cx.node_by_id(document_id) else {
            return;
        };
        restore_scroll_if_exited(cx, doc);
        cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, element_id);
        cx.queue_fullscreen_steps_task(doc);
    });
}

fn restore_scroll_if_exited<'gc>(cx: &ApiCx<'_, 'gc>, doc: NodeRef<'gc>) {
    if cx.fullscreen_element(doc).is_none()
        && let Some((x, y)) = cx.take_saved_fullscreen_scroll(doc)
    {
        let doc_id = cx.node_id(doc);
        cx.lend_layout(doc, |layout| {
            layout.scroll_to(doc_id, doc_id, PointF::new(x, y));
        });
    }
}

fn reject_and_fire_error<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element_id: NodeId,
    promise: Option<u64>,
) {
    if let Some(promise) = promise {
        host.settle_promises(
            &[promise],
            Some(ApiError::type_error("Fullscreen request failed")),
        );
        host.perform_microtask_checkpoint();
    }
    host.mutate(|cx| {
        cx.push_pending_fullscreen_event(
            document.get(cx.gc),
            FullscreenEventKind::Error,
            element_id,
        );
    });
    run_fullscreen_steps(host, document);
}
