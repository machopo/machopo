//! The dialog a page's `alert()`, `confirm()` or `prompt()` shows on its
//! tab (Chromium's `TabModalDialogManager`): one at a time, what shows it
//! the embedder's. Script waits for its answer, so everything that takes
//! the page away from the user answers it, as canceled: another dialog, the
//! main frame navigating, the frame going, the tab closing.
//!
//! A tab that isn't in front shows none, so that a page can't come to the
//! front by asking (the user is somewhere else): an alert waits for the tab
//! to be shown, its script going on meanwhile, and the two that ask are
//! canceled.
//!
//! A DevTools client with the `Page` domain on hears of each, and may answer
//! it (Chromium's `DevToolsJavaScriptDialogManager`): beside the embedder,
//! the first answer being the one, or, where the embedder shows none, alone.
//! With neither, no one would ever answer: each is canceled as it opens.

use base::SequenceNumber;
use protocol::DevToolsFrameToken;
use protocol::renderer::{JavaScriptDialogReply, JavaScriptDialogType, RendererMsg};
use protocol::request::Responder;

use crate::RendererId;
use crate::frame_tree::FrameTreeNodeId;
use renderer::RendererSender;

/// A dialog as the embedder shows it ([`WebContents::javascript_dialog`]).
///
/// [`WebContents::javascript_dialog`]: crate::WebContents::javascript_dialog
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaScriptDialog {
    /// Which of the tab's dialogs it is: its answer names it, so that one
    /// meant for a dialog that has gone isn't given to the next.
    pub id: u64,
    pub kind: JavaScriptDialogType,
    /// Its lines end in `\n`.
    pub message: String,
    /// The origin of the document that opened it, which the title names.
    pub origin: url::Origin,
    /// The document's origin is the main frame's: the title says the page
    /// speaks, not one embedded in it.
    pub same_origin_as_main_frame: bool,
}

/// What DevTools hears of a tab's dialogs
/// ([`WebContents::take_javascript_dialog_events`]).
///
/// [`WebContents::take_javascript_dialog_events`]: crate::WebContents::take_javascript_dialog_events
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JavaScriptDialogEvent {
    /// `PageHandler::DidRunJavaScriptDialog`.
    Opened {
        dialog: JavaScriptDialog,
        frame: DevToolsFrameToken,
        /// The document's that opened it.
        url: String,
        /// The embedder asks the user too.
        embedder_shows: bool,
    },
    /// `PageHandler::DidCloseJavaScriptDialog`: whoever closed it.
    Closed {
        frame: DevToolsFrameToken,
        reply: JavaScriptDialogReply,
    },
}

/// The document whose script opened a dialog.
pub(crate) struct Opener {
    pub(crate) frame: FrameTreeNodeId,
    pub(crate) devtools_frame: DevToolsFrameToken,
    pub(crate) renderer: RendererId,
    pub(crate) url: String,
}

/// The dialog a tab has.
struct OpenDialog {
    dialog: JavaScriptDialog,
    frame: FrameTreeNodeId,
    devtools_frame: DevToolsFrameToken,
    renderer: RendererId,
    /// False for an alert waiting for the tab to be in front.
    shown: bool,
    /// None once script went on without the user: an alert's, the tab not
    /// in front.
    answer: Option<Responder<RendererSender>>,
}

/// What became of a dialog a page opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opened {
    Shown,
    /// An alert, once the tab is in front.
    Waits,
    /// Canceled: the tab isn't in front.
    Suppressed,
}

/// A tab's dialogs.
pub(crate) struct JavaScriptDialogs {
    ids: SequenceNumber<u64>,
    /// The embedder shows them.
    pub(crate) enabled: bool,
    /// A DevTools client hears of them and may answer
    /// ([`Self::set_devtools`]).
    devtools: bool,
    open: Option<OpenDialog>,
    /// What DevTools hasn't been told yet; nothing while no client would
    /// hear it.
    events: Vec<JavaScriptDialogEvent>,
    /// A navigation's commit was held for the dialog
    /// (`WebContents::holds_commit`): to go on once script does.
    pub(crate) held_commit: bool,
    /// The renderer whose script the tab's hosts were last told waits.
    pub(crate) told_waiting: Option<RendererId>,
}

impl JavaScriptDialogs {
    pub(crate) fn new() -> Self {
        Self {
            ids: SequenceNumber::starting_at(1),
            enabled: false,
            devtools: false,
            open: None,
            events: Vec::new(),
            held_commit: false,
            told_waiting: None,
        }
    }

    pub(crate) fn next_id(&mut self) -> u64 {
        self.ids.get_next()
    }

    /// Someone may answer a dialog; else it is to be canceled as it opens.
    pub(crate) fn has_handler(&self) -> bool {
        self.enabled || self.devtools
    }

    /// Whether a DevTools client hears of the dialogs from now on. The one
    /// open goes with the last such client, unless the embedder shows it:
    /// whether it did.
    pub(crate) fn set_devtools(&mut self, devtools: bool) -> bool {
        self.devtools = devtools;
        if devtools {
            return false;
        }
        self.events.clear();
        !self.enabled && self.close(JavaScriptDialogReply::Canceled)
    }

    /// What DevTools is to be told, in order.
    pub(crate) fn take_events(&mut self) -> Vec<JavaScriptDialogEvent> {
        std::mem::take(&mut self.events)
    }

    /// `opener` opened `dialog`, and the one before is closed already.
    /// `in_front`: the user sees the tab, or DevTools debugs it.
    pub(crate) fn open(
        &mut self,
        dialog: JavaScriptDialog,
        opener: Opener,
        answer: Responder<RendererSender>,
        in_front: bool,
    ) -> Opened {
        let Opener {
            frame,
            devtools_frame,
            renderer,
            url,
        } = opener;
        if self.devtools {
            self.events.push(JavaScriptDialogEvent::Opened {
                dialog: dialog.clone(),
                frame: devtools_frame,
                url,
                embedder_shows: self.enabled,
            });
        }
        let (opened, answer) = if in_front {
            (Opened::Shown, Some(answer))
        } else if dialog.kind == JavaScriptDialogType::Alert {
            told(answer);
            (Opened::Waits, None)
        } else {
            canceled(answer);
            return Opened::Suppressed;
        };
        self.open = Some(OpenDialog {
            dialog,
            frame,
            devtools_frame,
            renderer,
            shown: opened == Opened::Shown,
            answer,
        });
        opened
    }

    /// The one for the embedder to show, if any: [`Self::shown`], unless
    /// only DevTools is asked.
    pub(crate) fn embedder_shows(&self) -> Option<&JavaScriptDialog> {
        self.shown().filter(|_| self.enabled)
    }

    /// The one that may be answered, if any.
    pub(crate) fn shown(&self) -> Option<&JavaScriptDialog> {
        self.open
            .as_ref()
            .filter(|open| open.shown)
            .map(|open| &open.dialog)
    }

    /// The renderer whose script waits for the dialog's answer.
    pub(crate) fn waiting_renderer(&self) -> Option<RendererId> {
        self.open
            .as_ref()
            .filter(|open| open.answer.is_some())
            .map(|open| open.renderer)
    }

    /// The dialog closes, script going on with `reply`, if it still waits.
    /// Whether there was one.
    pub(crate) fn close(&mut self, reply: JavaScriptDialogReply) -> bool {
        let Some(open) = self.open.take() else {
            return false;
        };
        // Before script goes on: what it does then is told after.
        if self.devtools {
            self.events.push(JavaScriptDialogEvent::Closed {
                frame: open.devtools_frame,
                reply: reply.clone(),
            });
        }
        if let Some(answer) = open.answer {
            answer.respond(|request_id| RendererMsg::ModalDialogClosed { request_id, reply });
        }
        true
    }

    /// Whether a frame of `gone` opened the dialog.
    pub(crate) fn is_of_any(&self, gone: &[FrameTreeNodeId]) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| gone.contains(&open.frame))
    }

    /// The tab isn't in front any more: an alert stays, its script going
    /// on, and one that asks is canceled. Whether that changed anything.
    pub(crate) fn tab_hidden(&mut self) -> bool {
        match &mut self.open {
            Some(open) if open.dialog.kind == JavaScriptDialogType::Alert => {
                let answer = open.answer.take();
                let waited = answer.is_some();
                if let Some(answer) = answer {
                    told(answer);
                }
                waited
            }
            _ => self.close(JavaScriptDialogReply::Canceled),
        }
    }

    /// The tab is in front: an alert that waited for it shows. Whether one
    /// did.
    pub(crate) fn tab_shown(&mut self) -> bool {
        match &mut self.open {
            Some(open) if !open.shown => {
                open.shown = true;
                true
            }
            _ => false,
        }
    }
}

/// Script goes on after its alert, as if the user had seen it.
fn told(answer: Responder<RendererSender>) {
    answer.respond(|request_id| RendererMsg::ModalDialogClosed {
        request_id,
        reply: JavaScriptDialogReply::Accepted {
            user_input: protocol::BoundedDialogText::default(),
        },
    });
}

/// Script goes on with its dialog canceled.
pub(crate) fn canceled(answer: Responder<RendererSender>) {
    answer.respond(|request_id| RendererMsg::ModalDialogClosed {
        request_id,
        reply: JavaScriptDialogReply::Canceled,
    });
}

/// `text` with each line's end a `\n` (Chromium's `NormalizeLineBreaks`).
pub(crate) fn normalize_line_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_break_is_a_line_feed() {
        assert_eq!(
            normalize_line_breaks("a\r\nb\rc\nd\r\r\ne"),
            "a\nb\nc\nd\n\ne"
        );
    }
}
