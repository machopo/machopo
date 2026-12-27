//! HTML's simple dialogs (https://html.spec.whatwg.org/#simple-dialogs):
//! `alert()`, `confirm()` and `prompt()`, Blink's `LocalDOMWindow` and
//! `ChromeClient`. The window's host has the browser show them, and script
//! waits for the answer. Not the `<dialog>` element's, which is `dialog`.

use dom::{ConsoleLevel, ConsoleNote, ConsoleSource, DomString, Window};
use elise::Persistent;
use protocol::renderer::{JavaScriptDialog, JavaScriptDialogReply, JavaScriptDialogType};
use protocol::sandbox::SandboxFlags;

use crate::{ApiCx, ApiError, ScriptHost};

/// `alert()`, which says nothing.
pub(crate) fn alert_empty<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Window>,
) -> Result<(), ApiError> {
    alert(host, this, String::new())
}

/// `alert(message)`: script goes on once it is closed, whichever way.
pub(crate) fn alert<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Window>,
    message: String,
) -> Result<(), ApiError> {
    match open(host, &this, &message, JavaScriptDialogType::Alert) {
        JavaScriptDialogReply::Canceled | JavaScriptDialogReply::Accepted { .. } => Ok(()),
    }
}

/// `confirm(message)`: whether the user agreed.
pub(crate) fn confirm<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Window>,
    message: String,
) -> Result<bool, ApiError> {
    let reply = open(host, &this, &message, JavaScriptDialogType::Confirm);
    Ok(matches!(reply, JavaScriptDialogReply::Accepted { .. }))
}

/// `prompt(message, default)`: what the user entered, none if they canceled.
pub(crate) fn prompt<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Window>,
    message: String,
    default: String,
) -> Result<Option<DomString>, ApiError> {
    let kind = JavaScriptDialogType::Prompt {
        default_value: protocol::bounded_dialog_text(&default),
    };
    Ok(match open(host, &this, &message, kind) {
        JavaScriptDialogReply::Accepted { user_input } => {
            Some(DomString::from(user_input.into_inner()))
        }
        JavaScriptDialogReply::Canceled => None,
    })
}

/// The dialog `kind` of `window` with `message`, once it is closed; canceled
/// at once if the window opens none (`may_open`) or has no host to ask.
fn open<H: ScriptHost>(
    host: &mut H,
    window: &Persistent<Window>,
    message: &str,
    kind: JavaScriptDialogType,
) -> JavaScriptDialogReply {
    if !host.mutate(|cx| may_open(cx, window, message, &kind)) {
        return JavaScriptDialogReply::Canceled;
    }
    let dialog = JavaScriptDialog {
        message: protocol::bounded_dialog_text(message),
        kind,
    };
    host.with_frames(|frames, dom| {
        let document = dom.read(|cx| cx.node_id(cx.window_document(window.get(cx.gc))));
        let frame = frames.of_document(dom, document)?.id;
        let local_root = frames.local_root_of(dom, frame)?;
        let token = frames.token(dom, frame)?;
        let client = frames.local_root_data_mut(local_root)?.client.as_mut()?;
        Some(client.run_modal_dialog(token, dialog))
    })
    .unwrap_or(JavaScriptDialogReply::Canceled)
}

/// HTML's "cannot show simple dialogs", as Blink has it: a window no frame
/// shows opens none, nor one sandboxed without `allow-modals`, nor any of a
/// page one of whose documents is being told it goes. The console is told of
/// the last two, at the script asking.
fn may_open(
    cx: &ApiCx<'_, '_>,
    window: &Persistent<Window>,
    message: &str,
    kind: &JavaScriptDialogType,
) -> bool {
    let document = cx.window_document(window.get(cx.gc));
    let Some(page) = cx
        .frame_of_document(document)
        .and_then(|frame| cx.frame_page(frame))
    else {
        return false;
    };
    let name = match kind {
        JavaScriptDialogType::Alert => "alert",
        JavaScriptDialogType::Confirm => "confirm",
        JavaScriptDialogType::Prompt { .. } => "prompt",
    };
    let (source, text) = if crate::frame::document_sandbox(cx, document)
        .contains(SandboxFlags::MODALS)
    {
        (
            ConsoleSource::Security,
            format!(
                "Ignored call to '{name}()'. The document is sandboxed, and the 'allow-modals' keyword is not set."
            ),
        )
    } else if let Some(event) = cx.page_dismissal_event(page) {
        let event = dom::names::string(event);
        let said = if message.is_empty() {
            String::new()
        } else {
            format!("('{message}')")
        };
        (
            ConsoleSource::Other,
            format!("Blocked {name}{said} during {event}."),
        )
    } else {
        return true;
    };
    cx.add_console_note_at_script(ConsoleNote {
        document: Some(cx.node_id(document)),
        source,
        level: ConsoleLevel::Error,
        text,
        url: cx
            .document_url(document)
            .map(|url| url.to_string())
            .unwrap_or_default(),
        line: None,
    });
    false
}
