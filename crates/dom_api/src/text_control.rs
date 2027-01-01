//! HTML's text controls (https://html.spec.whatwg.org/#textFieldSelection):
//! a textarea's `value`, `defaultValue`, `type` and `textLength`, and the
//! selection API of a textarea and the text inputs (`dom`'s
//! `text_control`). A selection that changes queues `select` as an element
//! task (Chrome fires it later too), which the host runs
//! as its token comes (`run_task`).

use dom::{
    ElementTaskKind, GlobalRoot, NodeRef, NodeRoot, SelectionDirection, SelectionMode, TargetRoot,
    names,
};
use elise::Persistent;

use crate::interfaces::FocusOptions;
use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError, DomStr, ExceptionName, fire_event};

fn not_applicable() -> ApiError {
    ApiError::dom(ExceptionName::InvalidState)
}

/// The selection range set, `select` queued if it changed.
fn set_selection_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    start: u32,
    end: u32,
    direction: SelectionDirection,
) {
    cx.note_script_text_selection(this);
    if cx.set_selection_range(this, start, end, direction) {
        cx.queue_element_task(this, names::event::SELECT);
    }
}

// --- <textarea> -------------------------------------------------------------------------

/// A textarea's `value`: its API value.
pub(crate) fn textarea_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.textarea_value(this)))
}

pub(crate) fn set_textarea_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_textarea_value(this, value);
    Ok(())
}

/// A textarea's `defaultValue`: its child text content.
pub(crate) fn textarea_default_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.child_text_content(this)))
}

/// Setting a textarea's `defaultValue`: DOM's string replace all, as
/// `textContent`'s.
pub(crate) fn set_textarea_default_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_text_content(this, value);
    Ok(())
}

/// A textarea's `type`.
pub(crate) fn textarea_type<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Name(names::intern("textarea")))
}

/// A textarea's `textLength`: its API value's length in UTF-16 code units.
pub(crate) fn text_length<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u32, ApiError> {
    Ok(u32::try_from(cx.textarea_value(this).utf16_len()).unwrap_or(u32::MAX))
}

// --- The selection API ----------------------------------------------------------------

/// `selectionStart`: null where the selection API doesn't apply.
pub(crate) fn selection_start<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<u32>, ApiError> {
    Ok(cx.text_selection(this).map(|selection| selection.start))
}

/// Setting `selectionStart` (null is 0): the end moves to it if it is
/// before.
pub(crate) fn set_selection_start<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    start: Option<u32>,
) -> Result<(), ApiError> {
    let current = cx.text_selection(this).ok_or_else(not_applicable)?;
    let start = start.unwrap_or(0);
    set_selection_range(cx, this, start, current.end.max(start), current.direction);
    Ok(())
}

pub(crate) fn selection_end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<u32>, ApiError> {
    Ok(cx.text_selection(this).map(|selection| selection.end))
}

/// Setting `selectionEnd` (null is 0): the start moves to it if it is
/// after.
pub(crate) fn set_selection_end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    end: Option<u32>,
) -> Result<(), ApiError> {
    let current = cx.text_selection(this).ok_or_else(not_applicable)?;
    set_selection_range(cx, this, current.start, end.unwrap_or(0), current.direction);
    Ok(())
}

pub(crate) fn selection_direction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    Ok(cx
        .text_selection(this)
        .map(|selection| DomStr::Name(names::intern(selection.direction.keyword()))))
}

/// Setting `selectionDirection`: `forward` or `backward`, anything else
/// none.
pub(crate) fn set_selection_direction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    direction: Option<&str>,
) -> Result<(), ApiError> {
    let current = cx.text_selection(this).ok_or_else(not_applicable)?;
    let direction = SelectionDirection::from_keyword(direction.unwrap_or(""));
    set_selection_range(cx, this, current.start, current.end, direction);
    Ok(())
}

/// `setSelectionRange(start, end, direction)`.
pub(crate) fn set_selection_range_method<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    start: u32,
    end: u32,
    direction: Option<&str>,
) -> Result<(), ApiError> {
    if !cx.selection_applies(this) {
        return Err(not_applicable());
    }
    set_selection_range(
        cx,
        this,
        start,
        end,
        SelectionDirection::from_keyword(direction.unwrap_or("")),
    );
    Ok(())
}

/// `select()`: all of the value selected, then the control takes the
/// focus if it can, whatever its type (Blink's `TextControlElement::
/// select`, which every `<input>` has: Chrome focuses a checkbox or a
/// read-only one too, not a disabled one). An input whose type `select()`
/// applies to but the selection API doesn't (a number) has no selection
/// here: it gets its `select` event only.
pub(crate) fn select<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    host.mutate(|cx| {
        let element = this.get(cx.gc);
        cx.note_script_text_selection(element);
        if cx.selection_applies(element) {
            if cx.set_selection_range(element, 0, u32::MAX, SelectionDirection::None) {
                cx.queue_element_task(element, names::event::SELECT);
            }
        } else if cx.select_applies(element) {
            if cx.is_text_editable(element) {
                // Keep internal visual selection covering the displayed text
                // (e.g. `email`/`number`) while still queuing `select` even
                // when empty, matching HTML's non-selection-API controls.
                cx.set_editable_selection_range(element, 0, u32::MAX, SelectionDirection::None);
            }
            cx.queue_element_task(element, names::event::SELECT);
        }
    });
    crate::focus::focus(
        host,
        this,
        FocusOptions {
            focusVisible: None,
            preventScroll: true,
        },
    )
}

/// `setRangeText(replacement, start, end, selectionMode)`: `replacement`
/// in place of the code units from `start` to `end` (the selection's
/// without them), the value now dirty; the selection after it as
/// `selectionMode` says. `start` without `end` is WebIDL's `TypeError` (no
/// overload takes two arguments).
pub(crate) fn set_range_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    replacement: &str,
    start: Option<u32>,
    end: Option<u32>,
    mode: Option<&str>,
) -> Result<(), ApiError> {
    let range = match (start, end) {
        (None, None) => None,
        (Some(start), Some(end)) => Some((start, end)),
        _ => {
            return Err(ApiError::type_error(
                "Failed to execute 'setRangeText': 2 arguments, not 1, 3 or 4.",
            ));
        }
    };
    let mode = match mode {
        None => SelectionMode::Preserve,
        Some(keyword) => SelectionMode::from_keyword(keyword).ok_or_else(|| {
            ApiError::type_error(format!(
                "The provided value '{keyword}' is not a valid enum value of type SelectionMode."
            ))
        })?,
    };
    if !cx.selection_applies(this) {
        return Err(not_applicable());
    }
    if range.is_some_and(|(start, end)| start > end) {
        return Err(ApiError::dom(ExceptionName::IndexSize));
    }
    cx.note_script_text_selection(this);
    if cx.set_range_text(this, replacement, range, mode) {
        cx.queue_element_task(this, names::event::SELECT);
    }
    Ok(())
}

// --- Element tasks ----------------------------------------------------------------------

/// Runs `global`'s element task numbered `number` (`queue_element_task`),
/// a task of its own with a microtask checkpoint after it: `select` fired
/// at its element, trusted, bubbling; `selectionchange` at a document or a
/// text control (bubbling at the control); an `<img>`'s `load` or `error`
/// and `decode()` promises (`image`); a media element's events and `play()`
/// promises (`media_element`); a `<canvas>`'s `toBlob` callback
/// (`canvas`); the `load`s of a document's `<style>`s; and the tasks of no
/// element's (a `FileReader`'s read, the
/// performance timeline's, geolocation's, the wake lock's and
/// notifications' permissions);
/// the window's `load`. Whether it ran.
pub(crate) fn run_element_task<H: ScriptHost>(
    host: &mut H,
    global: &GlobalRoot,
    number: u64,
) -> bool {
    {
        let task = host.mutate(|cx| {
            let context = cx.global_context(global.get(cx.gc));
            let (element, kind, target) = cx.take_element_task_numbered(context, number)?;
            Some((
                element.map(|element| cx.root(element)),
                kind,
                target.map(|target| Persistent::new(cx.gc, target)),
            ))
        });
        let Some((element, kind, target)) = task else {
            return false;
        };
        match (kind, element) {
            (ElementTaskKind::Fire(event_type), _) if target.is_some() => {
                if let Some(target) = target {
                    let target = TargetRoot::EventTarget(target);
                    fire_event(host, &target, event_type, false, false);
                }
            }
            (ElementTaskKind::SourceBufferStep(step), _) => {
                if let Some(buffer) = &target {
                    host.mutate(|cx| cx.run_source_buffer_step(buffer.get(cx.gc), step));
                }
            }
            (ElementTaskKind::TextTrack(event), Some(element)) => {
                crate::text_track::run_text_track_task(host, &element, target.as_ref(), event);
            }
            (ElementTaskKind::Fire(event_type), Some(element)) => {
                // `selectionchange` bubbles at a text control, not at a
                // document; the next change schedules another.
                let bubbles = match event_type {
                    names::event::SELECT => true,
                    names::event::SELECTIONCHANGE => host.mutate(|cx| {
                        let target = element.get(cx.gc);
                        cx.selectionchange_fired(target);
                        cx.kind(target) != dom::NodeKind::Document
                    }),
                    _ => false,
                };
                fire_event(host, &TargetRoot::Node(element), event_type, bubbles, false);
            }
            (ElementTaskKind::Image(action), Some(element)) => {
                crate::image::run_image_task(host, &element, action);
            }
            (ElementTaskKind::Media(task), Some(element)) => {
                crate::media_element::run_media_task(host, &element, task);
            }
            (kind @ (ElementTaskKind::WebGlLost | ElementTaskKind::CanvasLost), element) => {
                // An `OffscreenCanvas`'s has its window's document as the element.
                let offscreen = target.map(TargetRoot::EventTarget);
                if let Some(canvas) = offscreen.or(element.map(TargetRoot::Node)) {
                    if matches!(kind, ElementTaskKind::WebGlLost) {
                        crate::webgl::run_lost(host, &canvas);
                    } else {
                        crate::canvas::run_lost(host, &canvas);
                    }
                }
            }
            (ElementTaskKind::CanvasBlob(id), _) => crate::canvas::run_blob_task(host, id),
            (ElementTaskKind::ImageBitmap(id), _) => crate::canvas::run_image_bitmap_task(host, id),
            (ElementTaskKind::Script, Some(element)) => {
                crate::script::run_script_task(host, &element);
            }
            (ElementTaskKind::HashChange(old_url, new_url), Some(element)) => {
                crate::history::run_hash_change(host, &element, old_url, new_url);
            }
            (ElementTaskKind::Storage(info), Some(element)) => {
                crate::storage::run_storage_event(host, &element, info);
            }
            (ElementTaskKind::SecurityPolicyViolation(values), element) => {
                crate::csp::run_security_policy_violation(host, global, element.as_ref(), *values);
            }
            (ElementTaskKind::PerformanceTimeline, _) => {
                if let Some(performance) = &target {
                    crate::performance::notify(host, performance);
                }
            }
            (ElementTaskKind::ResourceTimingBufferFull, _) => {
                if let Some(performance) = &target {
                    crate::performance::fire_buffer_full(host, performance);
                }
            }
            (ElementTaskKind::ReportingObserver, _) => {
                crate::reporting::notify(host, global);
            }
            (ElementTaskKind::FontLoading, _) => {
                if let Some(set) = &target {
                    crate::font_loading::run_font_face_set_task(host, set);
                }
            }
            (ElementTaskKind::Crypto(id), _) => crate::crypto::run_crypto_task(host, id),
            (ElementTaskKind::WebSocket, _) => {
                if let Some(ws) = &target {
                    crate::websocket::run_task(host, ws);
                }
            }
            (ElementTaskKind::EventSource, _) => {
                if let Some(es) = &target {
                    crate::eventsource::run_task(host, es);
                }
            }
            (ElementTaskKind::BroadcastChannel, _) => {
                if let Some(bc) = &target {
                    crate::broadcast_channel::run_task(host, bc);
                }
            }
            (ElementTaskKind::FileRead(read, step), _) => {
                if let Some(reader) = &target {
                    crate::file_reader::run_read_task(host, reader, read, step);
                }
            }
            // A window's navigator's alone.
            (ElementTaskKind::Geolocation(step), _) => {
                if let GlobalRoot::Window(window) = global {
                    crate::geolocation::run_task(host, window, step);
                }
            }
            (ElementTaskKind::NotificationPermission(promise), _) => {
                crate::notification::run_permission_task(host, global, promise);
            }
            (ElementTaskKind::WakeLockPermission { promise, answered }, _) => {
                if let GlobalRoot::Window(window) = global {
                    crate::wake_lock::run_task(host, window, promise, answered);
                }
            }
            (ElementTaskKind::WorkerError(info), _) => {
                if let Some(worker) = &target {
                    crate::worker::fire_worker_error(host, worker, &info);
                }
            }
            (ElementTaskKind::BlobRead(promise), _) => {
                let read = host
                    .read(|cx| cx.take_blob_read(cx.global_context(global.get(cx.gc)), promise));
                if let Some(read) = read {
                    if read == dom::BlobRead::Error {
                        host.settle_promises(&[promise], Some(crate::blob::not_readable_error()));
                    } else {
                        host.resolve_promise_with_read(promise, read);
                    }
                }
            }
            // HTML's "the end": complete, the window's `load` (each event
            // with its checkpoint), a child frame's iframe's `load` and its
            // parent checked (`lifecycle::end_load`), then the frame client
            // hears of it, and a frame is asked for (the top-level frame's
            // tells the browser the load ended).
            // Not for a document opened since the task was queued, or in
            // its `load`: it is loading again, its end to come once closed.
            (ElementTaskKind::WindowLoad, Some(element)) => {
                let queued =
                    |host: &mut H| host.read(|cx| cx.window_load_queued(element.get(cx.gc)));
                if queued(host) {
                    crate::lifecycle::document_ready(
                        host,
                        &element,
                        crate::DocumentReadiness::Loaded,
                    );
                }
                if queued(host) {
                    crate::lifecycle::end_load(host, &element);
                    host.tell_lifecycle(&element, crate::DocumentLifecycle::Load);
                    host.read(|cx| {
                        cx.lend_layout(element.get(cx.gc), |layout| layout.schedule_frame());
                    });
                }
            }
            // A parser's, which `document_loader::run_dom_task` runs
            // before it comes here (none does, but a parser's that parsed
            // on meanwhile).
            (ElementTaskKind::StyleLoads, Some(document)) => {
                run_style_loads_task(host, &document);
            }
            (ElementTaskKind::ParseOn, _) => {}
            (ElementTaskKind::DocumentEnd, Some(document)) => {
                crate::document_loader::end_closed_document(host, &document);
            }
            (ElementTaskKind::JavaScriptUrls, Some(document)) => {
                crate::history::run_javascript_urls(host, &document);
            }
            (ElementTaskKind::IntersectionObservers, Some(document)) => {
                let window = host.read(|cx| {
                    cx.window_of(document.get(cx.gc))
                        .map(|window| elise::Persistent::new(cx.gc, window))
                });
                if let Some(window) = window {
                    crate::intersection_observer::notify_intersection_observers(host, &window);
                }
            }
            (ElementTaskKind::FormNavigation(generation), Some(form)) => {
                crate::forms::run_planned_navigation(host, &form, generation);
            }
            (ElementTaskKind::Toggle(generation), Some(element)) => {
                crate::dialog::run_toggle_task(host, &element, generation);
            }
            (ElementTaskKind::FullscreenSteps, Some(document)) => {
                crate::fullscreen::run_fullscreen_steps(host, &document);
            }
            (ElementTaskKind::FullscreenRequest(promise), Some(element)) => {
                if let GlobalRoot::Window(window) = global {
                    crate::fullscreen::run_fullscreen_request_task(host, window, &element, promise);
                }
            }
            (ElementTaskKind::FullscreenExit(promise), Some(document)) => {
                crate::fullscreen::run_fullscreen_exit_task(host, &document, promise);
            }
            // An element's, in a worker: none is queued there (its global
            // has no document).
            (
                ElementTaskKind::Fire(_)
                | ElementTaskKind::Image(_)
                | ElementTaskKind::Media(_)
                | ElementTaskKind::TextTrack(_)
                | ElementTaskKind::Script
                | ElementTaskKind::HashChange(..)
                | ElementTaskKind::Storage(_)
                | ElementTaskKind::WindowLoad
                | ElementTaskKind::StyleLoads
                | ElementTaskKind::DocumentEnd
                | ElementTaskKind::JavaScriptUrls
                | ElementTaskKind::IntersectionObservers
                | ElementTaskKind::FormNavigation(_)
                | ElementTaskKind::Toggle(_)
                | ElementTaskKind::FullscreenSteps
                | ElementTaskKind::FullscreenRequest(_)
                | ElementTaskKind::FullscreenExit(_),
                None,
            ) => {}
        }
        host.perform_microtask_checkpoint();
        true
    }
}

/// `load` fired at each `<style>` of `document` that has one coming
/// (`Cx::take_loaded_styles`), a microtask checkpoint after each, as after a
/// task of its own.
fn run_style_loads_task<H: ScriptHost>(host: &mut H, document: &dom::NodeRoot) {
    let styles: Vec<dom::NodeRoot> = host.mutate(|cx| {
        cx.take_loaded_styles(document.get(cx.gc))
            .into_iter()
            .map(|style| cx.root(style))
            .collect()
    });
    for style in styles {
        let target = TargetRoot::Node(style);
        fire_event(host, &target, names::event::LOAD, false, false);
        host.perform_microtask_checkpoint();
    }
}
