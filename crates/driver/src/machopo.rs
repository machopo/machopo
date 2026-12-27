//! A session's machopo: `machopo --remote-debugging-pipe --headless`, driven
//! through a pipe at its file descriptors 3 and 4 (on Windows, the handles
//! `--remote-debugging-io-pipes` names), as chromedriver may drive Chrome,
//! with `protocol::automation`'s messages, each followed
//! by a NUL. A thread reads what machopo sends; answers are matched to
//! commands by id, and events wait in order until a command looks for
//! them. Which tabs' renderers have gone is kept from the events as they
//! go by (`Target.targetCrashed`, until the tab navigates again), and so is
//! the dialog each page has open: its script, and all else of its renderer,
//! waits until the dialog closes, so what waits for the page stops waiting
//! as one opens.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::PipeWriter;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use base::SequenceNumber;
use crossbeam_channel::{Receiver, RecvTimeoutError, unbounded};
use protocol::automation::{
    self, Command, Event, EventKind, HandleJavaScriptDialog, Message, Method,
};
use serde_json::Value;

use crate::Options;
use crate::error::{Failure, Result};

/// How long machopo has to end once asked to, before it is killed.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A dialog script opened (`Page.javascriptDialogOpening`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    /// `alert`, `confirm` or `prompt`.
    pub kind: String,
    pub message: String,
    /// What `prompt()`'s field has: its default, until Send Alert Text.
    pub text: String,
}

/// Whether `method`'s answer, on a page's session, comes from the page's
/// renderer or waits for what it does. The browser's own answers come while
/// script waits in a dialog too; `Method::Other`'s are its `Network` ones.
fn waits_for_page(method: &Method) -> bool {
    !matches!(
        method,
        Method::PageGetNavigationHistory
            | Method::PageNavigate(_)
            | Method::PageReload(_)
            | Method::PageNavigateToHistoryEntry(_)
            | Method::PageHandleJavaScriptDialog(_)
            | Method::Other { .. }
    )
}

pub struct Machopo {
    child: Child,
    input: Option<PipeWriter>,
    messages: Receiver<Message>,
    /// Command ids, from 1 (`int`s, as CDP's are).
    ids: SequenceNumber<u32>,
    events: VecDeque<Event>,
    /// The targets whose renderer has gone.
    crashed: HashSet<String>,
    /// The dialog each page has open, by its session.
    dialogs: HashMap<String, Dialog>,
    /// The commands left before their answer: past their deadline, or as a
    /// dialog opened.
    left: HashSet<i32>,
}

impl Machopo {
    pub fn start(options: &Options) -> std::result::Result<Machopo, String> {
        let mut command = Process::new(&options.binary);
        command
            .args(["--remote-debugging-pipe", "--headless"])
            .args(&options.binary_args)
            // Its output and errors are machopodriver's, as Chrome's are
            // chromedriver's log: the pipe is apart from them.
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let (child, input, output) = ipc::platform::spawn_with_pipe(&mut command)
            .map_err(|e| format!("starting {}: {e}", options.binary.display()))?;
        let input = Some(input);
        let (tx, messages) = unbounded();
        std::thread::Builder::new()
            .name("MachopoPipeReader".into())
            .spawn(move || {
                let mut output = BufReader::new(output);
                let mut bytes = Vec::new();
                loop {
                    bytes.clear();
                    match output.read_until(0, &mut bytes) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    if bytes.last() == Some(&0) {
                        bytes.pop();
                    }
                    let text = String::from_utf8_lossy(&bytes);
                    match Message::from_json(&text) {
                        Some(message) => {
                            if tx.send(message).is_err() {
                                break;
                            }
                        }
                        None => {
                            tracing::warn!(%text, "a message from machopo the driver doesn't know")
                        }
                    }
                }
            })
            .map_err(|e| format!("starting the pipe's reader: {e}"))?;
        Ok(Machopo {
            child,
            input,
            messages,
            ids: SequenceNumber::starting_at(1),
            events: VecDeque::new(),
            crashed: HashSet::new(),
            dialogs: HashMap::new(),
            left: HashSet::new(),
        })
    }

    /// Sends `method`, for the page session `session` or the browser's;
    /// its answer: the result, or the CDP error. Events that come first
    /// wait. `disconnected` if machopo has ended; a failure with
    /// `dialog_opened` if the page has a dialog that keeps the answer from
    /// coming.
    pub fn call(
        &mut self,
        session: Option<&str>,
        method: Method,
    ) -> Result<std::result::Result<Value, automation::Error>> {
        Ok(self
            .call_until(session, method, None)?
            .expect("no deadline to pass"))
    }

    /// [`call`](Self::call), giving up at `deadline` (`None`: never):
    /// `None` then. An answer that comes later is dropped.
    pub fn call_until(
        &mut self,
        session: Option<&str>,
        method: Method,
        deadline: Option<Instant>,
    ) -> Result<Option<std::result::Result<Value, automation::Error>>> {
        let page = session.filter(|_| waits_for_page(&method));
        let id = self.send(session, method)?;
        loop {
            if let Err(failure) = self.no_dialog_of(page) {
                self.left.insert(id);
                return Err(failure);
            }
            let message = match deadline {
                Some(deadline) => self
                    .messages
                    .recv_timeout(deadline.saturating_duration_since(Instant::now())),
                None => self
                    .messages
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Message::Response(response)) if response.id == id => {
                    return Ok(Some(response.result));
                }
                Ok(message) => self.take_in(message),
                Err(RecvTimeoutError::Timeout) => {
                    self.left.insert(id);
                    return Ok(None);
                }
                Err(RecvTimeoutError::Disconnected) => return Err(Failure::disconnected()),
            }
        }
    }

    /// Sends `method` with no one waiting for its answer.
    pub fn send_and_leave(&mut self, session: Option<&str>, method: Method) -> Result<()> {
        let id = self.send(session, method)?;
        self.left.insert(id);
        Ok(())
    }

    /// Sends `method`: its id.
    fn send(&mut self, session: Option<&str>, method: Method) -> Result<i32> {
        let id = i32::try_from(self.ids.get_next()).expect("fewer than 2^31 commands");
        let command = Command {
            id,
            session_id: session.map(str::to_owned),
            method,
        };
        let mut bytes = command.to_json().into_bytes();
        bytes.push(0);
        let input = self.input.as_mut().ok_or_else(Failure::disconnected)?;
        input
            .write_all(&bytes)
            .and_then(|()| input.flush())
            .map_err(|_| Failure::disconnected())?;
        Ok(id)
    }

    /// The dialog that the page of the session `page` has open, as far as
    /// machopo has told.
    pub fn dialog(&self, page: &str) -> Option<&Dialog> {
        self.dialogs.get(page)
    }

    /// Puts `text` in the field of the dialog of `page`, a `prompt()`'s, in
    /// place of what it had. machopo shows no field, and is told the text as
    /// the dialog is accepted.
    pub fn set_dialog_text(&mut self, page: &str, text: String) {
        if let Some(dialog) = self.dialogs.get_mut(page) {
            dialog.text = text;
        }
    }

    /// Closes the dialog of `page`, if it is still there: accepted, with
    /// what `prompt()`'s field has, or dismissed.
    pub fn close_dialog(&mut self, page: &str, accept: bool) -> Result<()> {
        let prompt_text = self
            .dialogs
            .get(page)
            .filter(|_| accept)
            .map(|dialog| dialog.text.clone());
        let closed = self.call(
            Some(page),
            Method::PageHandleJavaScriptDialog(HandleJavaScriptDialog {
                accept,
                prompt_text,
            }),
        )?;
        if let Err(error) = closed {
            // It closed as the page went.
            tracing::debug!(%error, "no dialog to close");
        }
        Ok(())
    }

    /// Fails, with `dialog_opened`, if `page` is a page with a dialog open.
    fn no_dialog_of(&self, page: Option<&str>) -> Result<()> {
        match page.and_then(|page| self.dialogs.get(page)) {
            None => Ok(()),
            Some(dialog) => Err(Failure {
                dialog_opened: true,
                ..Failure::unexpected_alert_open(&dialog.message)
            }),
        }
    }

    /// A message that isn't the answer waited for.
    fn take_in(&mut self, message: Message) {
        match message {
            Message::Event(event) => self.keep(event),
            Message::Response(response) => {
                if !self.left.remove(&response.id) {
                    tracing::warn!(id = response.id, "an answer to no command");
                }
            }
            // A page's, from V8's inspector: the driver asks for none.
            Message::Raw { .. } => {}
        }
    }

    /// Takes in what has come so far.
    fn take_in_all(&mut self) {
        while let Ok(message) = self.messages.try_recv() {
            self.take_in(message);
        }
    }

    /// [`call`](Self::call), a CDP error being an `unknown error`.
    pub fn call_ok(&mut self, session: Option<&str>, method: Method) -> Result<Value> {
        Ok(self
            .call_ok_until(session, method, None)?
            .expect("no deadline to pass"))
    }

    /// [`call_ok`](Self::call_ok), giving up at `deadline` (`None`: never):
    /// `None` then.
    pub fn call_ok_until(
        &mut self,
        session: Option<&str>,
        method: Method,
        deadline: Option<Instant>,
    ) -> Result<Option<Value>> {
        let name = method.name().to_owned();
        self.call_until(session, method, deadline)?
            .map(|answer| {
                answer.map_err(|e| {
                    Failure::new(
                        webdriver::error::ErrorStatus::UnknownError,
                        format!("{name}: {e}"),
                    )
                })
            })
            .transpose()
    }

    fn keep(&mut self, event: Event) {
        match &event.event {
            EventKind::TargetCrashed { target_id, .. } => {
                self.crashed.insert(target_id.clone());
            }
            // Navigating again launches another renderer.
            EventKind::FrameStartedNavigating { frame_id, .. } => {
                self.crashed.remove(frame_id);
            }
            EventKind::JavascriptDialogOpening {
                message,
                kind,
                default_prompt,
                ..
            } => {
                let dialog = Dialog {
                    kind: kind.clone(),
                    message: message.clone(),
                    text: default_prompt.clone(),
                };
                if let Some(page) = &event.session_id {
                    self.dialogs.insert(page.clone(), dialog);
                }
            }
            EventKind::JavascriptDialogClosed { .. } => {
                if let Some(page) = &event.session_id {
                    self.dialogs.remove(page);
                }
            }
            _ => {}
        }
        self.events.push_back(event);
    }

    /// Whether `target`'s renderer has gone, as far as machopo has told.
    pub fn has_crashed(&mut self, target: &str) -> bool {
        self.take_in_all();
        self.crashed.contains(target)
    }

    /// The first event come so far (the kept ones first) that `wanted`
    /// picks, without waiting for more; those looked at are dropped.
    pub fn already<T>(&mut self, mut wanted: impl FnMut(&Event) -> Option<T>) -> Option<T> {
        self.take_in_all();
        while let Some(event) = self.events.pop_front() {
            if let Some(found) = wanted(&event) {
                return Some(found);
            }
        }
        None
    }

    /// Drops the events kept so far: what a command waits for comes after.
    pub fn forget_events(&mut self) {
        self.events.clear();
    }

    /// Waits until `wanted` picks an event of the page of the session `page`
    /// (the kept ones first), each one looked at being dropped; `None` if
    /// none did by `deadline` (`None`: no deadline). `disconnected` if machopo
    /// has ended; a failure with `dialog_opened` if the page has a dialog
    /// open, which keeps it from coming.
    pub fn wait_for<T>(
        &mut self,
        page: &str,
        deadline: Option<Instant>,
        mut wanted: impl FnMut(&Event) -> Option<T>,
    ) -> Result<Option<T>> {
        while let Some(event) = self.events.pop_front() {
            if let Some(found) = wanted(&event) {
                return Ok(Some(found));
            }
        }
        loop {
            self.no_dialog_of(Some(page))?;
            let message = match deadline {
                Some(deadline) => self
                    .messages
                    .recv_timeout(deadline.saturating_duration_since(Instant::now())),
                None => self
                    .messages
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Message::Event(event)) => {
                    self.keep(event);
                    let event = self.events.pop_back().expect("just kept");
                    if let Some(found) = wanted(&event) {
                        return Ok(Some(found));
                    }
                }
                Ok(message) => self.take_in(message),
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => return Err(Failure::disconnected()),
            }
        }
    }

    /// Asks machopo to end (`Browser.close`), and waits for it to; kills it if
    /// it doesn't in time.
    pub fn close(mut self) {
        let _ = self.call(None, Method::BrowserClose);
        drop(self.input.take());
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "now plus five seconds: within any clock's range"
        )]
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        tracing::warn!("machopo didn't end in time: killing it");
    }
}

impl Drop for Machopo {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
