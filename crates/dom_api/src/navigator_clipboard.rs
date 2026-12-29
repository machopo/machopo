//! `Clipboard` (https://w3c.github.io/clipboard-apis/, Blink's
//! `modules/clipboard`): a navigator's `clipboard`, of which there is the
//! plain text (`readText()`, `writeText()`).
//!
//! What may use it is looked at here in Blink's order, for its errors; the
//! browser, which has the clipboard, looks again for itself, and asks the
//! user about a read. Unlike Chrome a write needs the user to have just done
//! something, as Firefox's and WebKit's do: machopo has no permission that
//! would do instead.

use dom::{EventTargetImpl, Navigator, NodeRef, NodeRoot};
use elise::{Gc, Persistent};
use gfx::RectF;
use protocol::renderer::{ClipboardPayload, ClipboardReadResult};
use site::PermissionsPolicyFeature;

use crate::frames::{ClipboardRequest, PendingClipboardRequest};
use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError, DomException, ExceptionName, FrameId, LocalFrameToken};

/// Blink's messages of its errors, which begin with what was called.
macro_rules! read_error {
    ($message:literal) => {
        concat!("Failed to execute 'readText' on 'Clipboard': ", $message)
    };
}
macro_rules! write_error {
    ($message:literal) => {
        concat!("Failed to execute 'writeText' on 'Clipboard': ", $message)
    };
}

fn not_allowed(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::NotAllowed,
        message: message.to_owned(),
    })
}

/// What one of the two operations is refused with.
struct Refusals {
    feature: PermissionsPolicyFeature,
    not_focused: &'static str,
    by_policy: &'static str,
    denied: &'static str,
}

const READ: Refusals = Refusals {
    feature: PermissionsPolicyFeature::ClipboardRead,
    not_focused: read_error!("Document is not focused."),
    by_policy: read_error!(
        "The Clipboard API has been blocked because of a permissions policy applied to the current document."
    ),
    denied: read_error!("Read permission denied."),
};

const WRITE: Refusals = Refusals {
    feature: PermissionsPolicyFeature::ClipboardWrite,
    not_focused: write_error!("Document is not focused."),
    by_policy: write_error!(
        "The Clipboard API has been blocked because of a permissions policy applied to the current document."
    ),
    denied: write_error!("Write permission denied."),
};

/// `navigator.clipboard`, the same each time.
pub(crate) fn navigator_clipboard<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.navigator_clipboard(this))
}

/// `this`'s document, if it may ask the browser (Blink's
/// `ClipboardPromise::ValidatePreconditions`), and whether its user has just
/// done something in it.
fn asking_document<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    refusals: &Refusals,
) -> Result<(NodeRef<'gc>, bool), ApiError> {
    let window = cx.clipboard_window(this);
    let document = cx.window_document(window);
    // One that no frame shows has no focus either.
    if !crate::history::is_fully_active(cx, document) || !crate::focus::has_focus(cx, document)? {
        return Err(not_allowed(refusals.not_focused));
    }
    if !cx.document_allows_feature(document, refusals.feature) {
        return Err(not_allowed(refusals.by_policy));
    }
    Ok((document, cx.has_transient_activation(window)))
}

/// `writeText(data)`: a promise resolved once `data` is on the clipboard.
pub(crate) fn write_text<H: ScriptHost>(
    host: &mut H,
    this: Persistent<EventTargetImpl>,
    data: String,
) -> Result<u64, ApiError> {
    let (document, activated, promise) = host.mutate(|cx| {
        let (document, activated) = asking_document(cx, this.get(cx.gc), &WRITE)?;
        Ok::<_, ApiError>((cx.root(document), activated, cx.new_promise_number()))
    })?;
    // Not cut off: the page would take what it wrote to be there.
    let payload = ClipboardPayload::try_from_utf8(&data)
        .ok_or_else(|| not_allowed(write_error!("The text is too long.")))?;
    ask(host, &document, promise, ClipboardRequest::Write, {
        |client, id, frame| client.write_clipboard_text(id, frame, activated, payload)
    })
    .then_some(promise)
    .ok_or_else(|| not_allowed(WRITE.denied))
}

/// `readText()`: a promise of the clipboard's text.
pub(crate) fn read_text<H: ScriptHost>(
    host: &mut H,
    this: Persistent<EventTargetImpl>,
) -> Result<u64, ApiError> {
    let (document, activated, focused, promise) = host.mutate(|cx| {
        let (document, activated) = asking_document(cx, this.get(cx.gc), &READ)?;
        let focused = focused_box(cx, document);
        Ok::<_, ApiError>((
            cx.root(document),
            activated,
            focused,
            cx.new_promise_number(),
        ))
    })?;
    ask(host, &document, promise, ClipboardRequest::Read, {
        |client, id, frame| client.read_clipboard_text(id, frame, activated, focused)
    })
    .then_some(promise)
    .ok_or_else(|| not_allowed(READ.denied))
}

/// The box of what has the focus in `document`, in its local root's viewport:
/// what the user is asked beside if they got here by the keyboard.
fn focused_box<'gc>(cx: &ApiCx<'_, 'gc>, document: NodeRef<'gc>) -> Option<RectF> {
    let focused = cx.focused_element(document)?;
    let bounds = crate::geometry::bounding_client_rect(cx, focused);
    cx.with_layout(focused, |layout| layout.rect_in_local_root(bounds))?
}

/// Asks the browser with `send` for `document`, for the promise numbered
/// `promise`; not where no browser is.
fn ask<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    promise: u64,
    request: ClipboardRequest,
    send: impl FnOnce(&mut dyn crate::FrameClient, u64, LocalFrameToken) -> bool,
) -> bool {
    host.with_frames(|frames, dom| frames.ask_clipboard(dom, document, promise, request, send))
}

/// The browser's answer to `frame`'s `write_clipboard_text`, in local root
/// `root`. Nothing for one whose document went meanwhile.
pub fn handle_browser_clipboard_text_written<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: u64,
    frame: LocalFrameToken,
    written: bool,
) {
    if let Some(promise) = asked(host, root, request_id, frame, ClipboardRequest::Write) {
        let error = (!written).then(|| not_allowed(WRITE.denied));
        host.settle_promises(&[promise], error);
    }
}

/// The browser's answer to `frame`'s `read_clipboard_text`, in local root
/// `root`. Nothing for one whose document went meanwhile.
pub fn handle_browser_clipboard_text<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: u64,
    frame: LocalFrameToken,
    result: ClipboardReadResult,
) {
    let Some(promise) = asked(host, root, request_id, frame, ClipboardRequest::Read) else {
        return;
    };
    let refused = match result {
        ClipboardReadResult::Text(text) => {
            let text = text.into_utf8().expect("the browser's text is UTF-8");
            host.resolve_promise_string(promise, &text);
            return;
        }
        ClipboardReadResult::Denied => READ.denied,
        ClipboardReadResult::DeniedBySystem => read_error!("Permission denied by system."),
    };
    host.settle_promises(&[promise], Some(not_allowed(refused)));
}

/// The promise the browser answers, taken out.
fn asked<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: u64,
    frame: LocalFrameToken,
    request: ClipboardRequest,
) -> Option<u64> {
    host.with_frames(|frames, dom| {
        frames.take_pending_clipboard_request(dom, root, frame, request_id, request)
    })
    .map(|PendingClipboardRequest { promise, .. }| promise)
}
