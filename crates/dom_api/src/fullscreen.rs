//! Fullscreen API (WHATWG Fullscreen, Blink's `core/fullscreen/fullscreen.cc`):
//! `Element.requestFullscreen(options)`, `Document.exitFullscreen()`,
//! `Document.fullscreenEnabled`, `Document.fullscreen`,
//! `DocumentOrShadowRoot.fullscreenElement`, and `fullscreenchange` /
//! `fullscreenerror` event dispatch.

use dom::{EventFlags, FullscreenEventKind, NodeId, NodeRef, NodeRoot, TargetRoot, Window, names};
use elise::{Gc, Persistent};
use protocol::renderer::FullscreenEnterTarget;
use site::PermissionsPolicyFeature;

use crate::interfaces::FullscreenOptions;
use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError, FrameId, LocalFrameToken};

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
pub(crate) fn request_fullscreen<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    options: FullscreenOptions,
) -> Result<u64, ApiError> {
    if !VALID_NAVIGATION_UI.contains(&options.navigationUI.as_str()) {
        return Err(ApiError::type_error(format!(
            "Failed to execute 'requestFullscreen' on 'Element': The provided value '{}' is not a valid enum value of type FullscreenNavigationUI.",
            options.navigationUI
        )));
    }

    enum Precheck {
        Inactive,
        NotReady(NodeRoot),
        Proceed { doc: NodeRoot, promise: u64 },
    }

    let precheck = host.mutate(|cx| {
        let el = this.get(cx.gc);
        let doc = cx.document_of(el);
        if !crate::history::is_fully_active(cx, doc) {
            return Precheck::Inactive;
        }
        let doc_root = cx.root(doc);
        let has_activation = cx
            .window_of(doc)
            .is_some_and(|window| cx.has_transient_activation(window));
        let ready = is_fullscreen_eligible_element(cx, el)
            && !cx.is_popover_open(el)
            && element_ready_check(cx, el)
            && has_activation;
        if !ready {
            cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Error, cx.node_id(el));
            return Precheck::NotReady(doc_root);
        }
        crate::frame::consume_activation(cx, doc);
        let promise = cx.new_promise_number();
        Precheck::Proceed {
            doc: doc_root,
            promise,
        }
    });

    match precheck {
        Precheck::Inactive => Err(ApiError::type_error("Document is not active")),
        Precheck::NotReady(doc_root) => {
            let defers =
                host.with_frames(|frames, dom| frames.defers_fullscreen_events(dom, &doc_root));
            if !defers {
                host.mutate(|cx| cx.queue_fullscreen_steps_task(doc_root.get(cx.gc)));
            }
            Err(ApiError::type_error("Fullscreen request failed"))
        }
        Precheck::Proceed { doc, promise } => {
            let handled = host
                .with_frames(|frames, dom| frames.request_fullscreen(dom, &doc, &this, promise));
            if !handled {
                host.mutate(|cx| {
                    cx.queue_fullscreen_request_task(doc.get(cx.gc), this.get(cx.gc), promise);
                });
            }
            Ok(promise)
        }
    }
}

/// `Document.prototype.exitFullscreen()` (WHATWG Fullscreen §4).
pub(crate) fn exit_fullscreen<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
) -> Result<u64, ApiError> {
    let checked = host.mutate(|cx| {
        let doc = this.get(cx.gc);
        if !crate::history::is_fully_active(cx, doc) {
            return Err(ApiError::type_error("Document is not active"));
        }
        let stack = cx.fullscreen_elements(doc);
        if stack.is_empty() {
            return Err(ApiError::type_error(
                "Document not active or not in fullscreen",
            ));
        }
        let exits_document = stack.len() <= 1;
        let promise = cx.new_promise_number();
        Ok((promise, exits_document))
    });
    let (promise, exits_document) = checked?;

    let handled = host.with_frames(|frames, dom| {
        frames.exit_fullscreen(dom, &this, Some(promise), exits_document, false)
    });
    if !handled {
        host.mutate(|cx| cx.queue_fullscreen_exit_task(this.get(cx.gc), promise));
    }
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
    let (pending, promises) = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        (
            cx.take_pending_fullscreen_events(doc),
            cx.take_pending_fullscreen_promises(doc),
        )
    });
    if !promises.is_empty() {
        host.settle_promises(&promises, None);
        host.perform_microtask_checkpoint();
    }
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

/// Applies `RendererMsg::EnterFullscreen` on `frame` inside local root `root`.
/// Fullscreen events are queued on the document for the next `BeginMainFrame`
/// (`run_fullscreen_steps`), while promises settle immediately.
pub fn handle_browser_enter_fullscreen<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    generation: u64,
    frame: LocalFrameToken,
    target: FullscreenEnterTarget,
) {
    match target {
        FullscreenEnterTarget::PendingRequest { request_id } => {
            let pending = host.with_frames(|frames, dom| {
                frames.take_fullscreen_request(dom, root, frame, request_id)
            });
            let Some(pending) = pending else {
                // Pending request was dropped (e.g. raced with navigation).
                // Notify the browser if the live frame has no fullscreen
                // elements so the tab does not remain stuck in fullscreen.
                let live = host.with_frames(|frames, dom| {
                    frames.frame_and_document_of_token_in(dom, root, frame)
                });
                if let Some((frame_id, doc_root)) = live
                    && host.read(|cx| cx.fullscreen_element(doc_root.get(cx.gc)).is_none())
                {
                    host.with_frames(|frames, dom| {
                        frames.did_exit_fullscreen_local_with_gen(dom, frame_id, generation);
                    });
                }
                return;
            };

            host.with_frames(|frames, _| {
                frames.set_fullscreen_generation(pending.frame, generation);
            });
            let entered = apply_fullscreen_enter_inner(
                host,
                &pending.document,
                &pending.element,
                Some(pending.promise),
                true,
                true,
                false,
            );
            if !entered
                && host.read(|cx| cx.fullscreen_element(pending.document.get(cx.gc)).is_none())
            {
                host.with_frames(|frames, dom| {
                    frames.did_exit_fullscreen_local_with_gen(dom, pending.frame, generation);
                });
            }
        }
        FullscreenEnterTarget::ChildFrame(child) => {
            let resolved = host.with_frames(|frames, dom| {
                let (frame_id, doc_root) =
                    frames.frame_and_document_of_token_in(dom, root, frame)?;
                let owner = frames.owner_of_frame_token_in(dom, root, child);
                Some((frame_id, doc_root, owner))
            });
            let Some((frame_id, doc_root, owner)) = resolved else {
                return;
            };
            let Some(owner) = owner else {
                if host.read(|cx| cx.fullscreen_element(doc_root.get(cx.gc)).is_none()) {
                    host.with_frames(|frames, dom| {
                        frames.did_exit_fullscreen_local_with_gen(dom, frame_id, generation);
                    });
                }
                return;
            };
            host.with_frames(|frames, _| {
                frames.set_fullscreen_generation(frame_id, generation);
            });
            let entered =
                apply_fullscreen_enter_inner(host, &doc_root, &owner, None, true, true, true);
            if !entered && host.read(|cx| cx.fullscreen_element(doc_root.get(cx.gc)).is_none()) {
                host.with_frames(|frames, dom| {
                    frames.did_exit_fullscreen_local_with_gen(dom, frame_id, generation);
                });
            }
        }
    }
}

/// Applies `RendererMsg::FullscreenRejected` on `frame` inside local root
/// `root`: rejects the saved Promise and queues `fullscreenerror` for the next
/// `BeginMainFrame`.
pub fn handle_browser_fullscreen_rejected<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: u64,
    frame: LocalFrameToken,
) {
    let pending = host
        .with_frames(|frames, dom| frames.take_fullscreen_request(dom, root, frame, request_id));
    let Some(pending) = pending else {
        return;
    };
    let el_id = host.read(|cx| cx.node_id(pending.element.get(cx.gc)));
    reject_and_queue_error(host, &pending.document, el_id, Some(pending.promise), true);
}

/// Applies `RendererMsg::ExitFullscreen` on `frame` inside local root `root`.
/// When `clear_all` is `true`, unfullscreens every fullscreen element in the
/// document; when `false`, pops only the topmost fullscreen element and reports
/// `DidExitFullscreenLocal` if the document unexpectedly became empty.
pub fn handle_browser_exit_fullscreen<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: Option<u64>,
    generation: u64,
    frame: LocalFrameToken,
    clear_all: bool,
) {
    let resolved = host.with_frames(|frames, dom| {
        if let Some(req_id) = request_id
            && let Some(pending) = frames.take_fullscreen_exit(dom, root, frame, req_id)
        {
            return Some((
                pending.frame,
                pending.document,
                pending.promise,
                pending.target_document,
            ));
        }
        let (frame_id, doc_root) = frames.frame_and_document_of_token_in(dom, root, frame)?;
        Some((frame_id, doc_root, None, false))
    });
    let Some((frame_id, doc_root, promise, target_document)) = resolved else {
        return;
    };
    let from_explicit_exit = request_id.is_some();

    host.with_frames(|frames, _| {
        if clear_all {
            frames.clear_fullscreen_generation(frame_id);
        } else {
            frames.set_fullscreen_generation(frame_id, generation);
        }
    });

    let (now_empty, queued_event) = host.mutate(|cx| {
        let doc = doc_root.get(cx.gc);
        if clear_all {
            let mut topmost_id = None;
            while let Some(el) = cx.fullscreen_element(doc) {
                if topmost_id.is_none() {
                    topmost_id = Some(cx.node_id(el));
                }
                let _ = cx.exit_fullscreen_element(doc, el);
            }
            if let Some(el_id) = topmost_id {
                restore_scroll_if_exited(cx, doc);
                let event_target = if target_document {
                    cx.node_id(doc)
                } else {
                    el_id
                };
                cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, event_target);
                (true, true)
            } else {
                (true, false)
            }
        } else {
            let mut queued = false;
            if let Some(el) = cx.fullscreen_element(doc) {
                // When a descendant inside a directly-fullscreened `<iframe>`
                // exits fullscreen, clear only the ancestor flag and keep the
                // `<iframe>` fullscreen without emitting `fullscreenchange`.
                if !from_explicit_exit && cx.clear_ancestor_fullscreen_if_direct(el) {
                    return (false, false);
                }
                let el_id = cx.node_id(el);
                let _ = cx.exit_fullscreen_element(doc, el);
                restore_scroll_if_exited(cx, doc);
                cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, el_id);
                queued = true;
            }
            (cx.fullscreen_element(doc).is_none(), queued)
        }
    });

    if !clear_all && now_empty {
        host.with_frames(|frames, dom| {
            frames.did_exit_fullscreen_local_with_gen(dom, frame_id, generation);
        });
    }
    if let Some(promise) = promise {
        if queued_event {
            host.mutate(|cx| cx.push_pending_fullscreen_promise(doc_root.get(cx.gc), promise));
        } else {
            host.settle_promises(&[promise], None);
        }
    }
}

/// Completes a deferred `Element.requestFullscreen()` task on `window`
/// (standalone `dom_js` fallback when no browser coordinator is attached).
pub(crate) fn run_fullscreen_request_task<H: ScriptHost>(
    host: &mut H,
    window: &Persistent<Window>,
    element: &NodeRoot,
    promise: u64,
) {
    let document = host.read(|cx| cx.root(cx.window_document(window.get(cx.gc))));
    let _ =
        apply_fullscreen_enter_inner(host, &document, element, Some(promise), true, false, false);
}

/// Completes a deferred `Document.exitFullscreen()` task (or removal-triggered
/// full exit when `promise == 0`) on `document` (standalone `dom_js` fallback
/// when no browser coordinator is attached).
pub(crate) fn run_fullscreen_exit_task<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    promise: u64,
) {
    if promise == 0 {
        let exited = host.mutate(|cx| {
            let doc = document.get(cx.gc);
            let mut any = false;
            while let Some(el) = cx.fullscreen_element(doc) {
                any = true;
                let _ = cx.exit_fullscreen_element(doc, el);
            }
            if any {
                restore_scroll_if_exited(cx, doc);
                cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, cx.node_id(doc));
            }
            any
        });
        if exited {
            run_fullscreen_steps(host, document);
        }
        return;
    }
    apply_fullscreen_exit_inner(host, document, Some(promise), false);
}

/// Applies the result of a fullscreen enter request on `document` for
/// `element`. Returns `true` if `element` is now topmost (entered or already
/// topmost), or `false` if rejected.
fn apply_fullscreen_enter_inner<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: &NodeRoot,
    promise: Option<u64>,
    granted: bool,
    defer_events: bool,
    is_ancestor: bool,
) -> bool {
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
            reject_and_queue_error(host, document, el_id, promise, defer_events);
            return false;
        }
        EnterPrecheck::AlreadyTopmost => {
            host.mutate(|cx| cx.mark_fullscreen_role(element.get(cx.gc), is_ancestor));
            if let Some(promise) = promise {
                host.settle_promises(&[promise], None);
            }
            return true;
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
            && let Some(viewport) = cx.with_layout(doc, |layout| layout.viewport())
        {
            let saved = dom::FullscreenScrollRestore {
                scroll: viewport.scroll,
                size: viewport.size,
            };
            cx.set_saved_fullscreen_scroll(doc, Some(saved));
        }
        let _ = cx.enter_fullscreen_element_with_role(doc, el, is_ancestor);
        cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, el_id);
        Ok(())
    });

    match entered {
        Ok(()) => {
            if !defer_events {
                run_fullscreen_steps(host, document);
                if let Some(promise) = promise {
                    host.settle_promises(&[promise], None);
                }
            } else if let Some(promise) = promise {
                host.mutate(|cx| cx.push_pending_fullscreen_promise(document.get(cx.gc), promise));
            }
            true
        }
        Err(el_id) => {
            reject_and_queue_error(host, document, el_id, promise, defer_events);
            false
        }
    }
}

/// Pops the topmost fullscreen element from `document` (WHATWG Fullscreen
/// "exit fullscreen"), restoring saved viewport scroll when the last
/// fullscreen element exits.
fn apply_fullscreen_exit_inner<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    promise: Option<u64>,
    defer_events: bool,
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

    if exited && !defer_events {
        run_fullscreen_steps(host, document);
    }
    if let Some(promise) = promise {
        host.settle_promises(&[promise], None);
    }
}

/// Post-removal hook (`ElementChange::FullscreenElementRemoved`): per WHATWG
/// Fullscreen removing steps, if disconnecting the element emptied the stack,
/// restores viewport scroll, queues `fullscreenchange` (falling back to
/// `document`), and notifies the browser; if it was topmost while underlying
/// elements remain, asynchronously triggers a full exit; if it was non-topmost
/// with elements above it, silently removes it without firing an event.
pub(crate) fn handle_fullscreen_element_removed<H: ScriptHost>(
    host: &mut H,
    document_id: NodeId,
    element_id: NodeId,
    was_top: bool,
) {
    let doc_info = host.mutate(|cx| {
        let doc = cx.node_by_id(document_id)?;
        let is_empty = cx.fullscreen_element(doc).is_none();
        if is_empty {
            restore_scroll_if_exited(cx, doc);
            cx.push_pending_fullscreen_event(doc, FullscreenEventKind::Change, element_id);
        }
        Some((cx.root(doc), is_empty))
    });
    let Some((doc_root, is_empty)) = doc_info else {
        return;
    };
    if is_empty {
        let defers = host.with_frames(|frames, dom| {
            let defers = frames.defers_fullscreen_events(dom, &doc_root);
            frames.did_exit_fullscreen_local(dom, &doc_root);
            defers
        });
        if !defers {
            host.mutate(|cx| cx.queue_fullscreen_steps_task(doc_root.get(cx.gc)));
        }
    } else if was_top {
        let handled = host
            .with_frames(|frames, dom| frames.exit_fullscreen(dom, &doc_root, None, true, true));
        if !handled {
            host.mutate(|cx| cx.queue_fullscreen_exit_task(doc_root.get(cx.gc), 0));
        }
    }
}

/// Scrolls `doc`'s viewport back to where it was before it entered
/// fullscreen, once it has left it and has the size it had then. The window
/// is often still as large as the screen as the element leaves: laid out for
/// that, the page has something else at the same offset. Till the window is
/// back, and if it comes back at another size, scroll anchoring keeps what is
/// seen in its place, which is all Blink does; this is for what that can't,
/// such as the end of a page that is too short on the screen to be scrolled
/// as far.
fn restore_scroll_if_exited<'gc>(cx: &ApiCx<'_, 'gc>, doc: NodeRef<'gc>) {
    if cx.fullscreen_element(doc).is_none()
        && let Some(saved) = cx.saved_fullscreen_scroll(doc)
    {
        let doc_id = cx.node_id(doc);
        let waits = cx.with_layout(doc, |layout| {
            let waits = layout.viewport().size != saved.size;
            if !waits {
                layout.scroll_to(doc_id, doc_id, saved.scroll);
            }
            waits
        });
        if waits != Some(true) {
            cx.set_saved_fullscreen_scroll(doc, None);
        }
    }
}

/// `doc`'s viewport has another size: it may be the one it had before
/// fullscreen (`restore_scroll_if_exited`).
pub(crate) fn restore_scroll_after_viewport_resize<'gc>(cx: &ApiCx<'_, 'gc>, doc: NodeRef<'gc>) {
    restore_scroll_if_exited(cx, doc);
}

fn reject_and_queue_error<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element_id: NodeId,
    promise: Option<u64>,
    defer_events: bool,
) {
    if let Some(promise) = promise {
        host.settle_promises(
            &[promise],
            Some(ApiError::type_error("Fullscreen request failed")),
        );
        if !defer_events {
            host.perform_microtask_checkpoint();
        }
    }
    host.mutate(|cx| {
        cx.push_pending_fullscreen_event(
            document.get(cx.gc),
            FullscreenEventKind::Error,
            element_id,
        );
    });
    if !defer_events {
        run_fullscreen_steps(host, document);
    }
}
