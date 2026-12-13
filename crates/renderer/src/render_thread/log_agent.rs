//! DevTools' `Log` domain as the renderer answers it (Blink's
//! `InspectorLogAgent` over the page's `ConsoleMessageStorage`): the
//! messages the page's loads give (a response of 400 or more, a load that
//! failed) and the messages the DOM's operations leave (`of_dom`: a warning script's calls earn, what a sandbox blocked),
//! kept whether or not DevTools is there, the newest 1000, and
//! sent to each session that turned `Log` on, the kept ones first. Each is
//! printed to stderr as the console's messages are, as Chrome prints them
//! with `--enable-logging=stderr`. A main frame's new document starts
//! afresh.
//!
//! A session also hears, on its own, of what it asked of `Network` that machopo
//! can't do: Chrome has no such warnings, but machopo answers those commands
//! as errors DevTools' front end doesn't show.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use protocol::control_channel::BrowserSender;
use protocol::devtools_network::wall_time;
use protocol::renderer::RendererHostMsg;
use serde_json::{Value, json};

/// The most messages kept (Blink's `kMaxConsoleMessageCount`).
const MAX_ENTRIES: usize = 1000;

/// A message, as DevTools' `Log.LogEntry` tells it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LogEntry {
    /// `Log.LogEntry`'s `source`: `network`, `other`...
    pub(crate) source: &'static str,
    /// `verbose`, `info`, `warning` or `error`.
    pub(crate) level: &'static str,
    pub(crate) text: String,
    /// The resource it is about; empty for none.
    pub(crate) url: String,
    /// The request it is about, as DevTools' `Network` calls it.
    pub(crate) network_request_id: Option<String>,
    /// The line of `url` it is about, if it says one.
    pub(crate) line_number: Option<u32>,
    /// Milliseconds since the Unix epoch (`Runtime.Timestamp`).
    pub(crate) timestamp: f64,
}

impl LogEntry {
    /// A load's message (`source` `network`, `error`), now.
    pub(crate) fn network(text: String, url: String, network_request_id: String) -> Self {
        Self {
            source: "network",
            level: "error",
            text,
            url,
            network_request_id: Some(network_request_id),
            line_number: None,
            timestamp: wall_time() * 1000.0,
        }
    }

    /// A message the browser has for a frame of document `url`, at
    /// `level` (`source` `other`), now: Blink's `LocalFrame::
    /// AddMessageToConsole`, which names the document and line 0.
    pub(crate) fn of_browser(level: &'static str, text: String, url: String) -> Self {
        Self {
            source: "other",
            level,
            text,
            url,
            network_request_id: None,
            line_number: Some(0),
            timestamp: wall_time() * 1000.0,
        }
    }

    /// A CSP violation the browser found (`source` `security`, `error`, of
    /// no URL), now.
    pub(crate) fn csp_violation(text: String) -> Self {
        Self {
            source: "security",
            level: "error",
            text,
            url: String::new(),
            network_request_id: None,
            line_number: None,
            timestamp: wall_time() * 1000.0,
        }
    }

    /// A message the DOM's operations left (a warning about what script
    /// asked, what a sandbox blocked), now.
    pub(crate) fn of_dom(note: dom::ConsoleNote) -> Self {
        Self {
            source: match note.source {
                dom::ConsoleSource::JavaScript => "javascript",
                dom::ConsoleSource::Security => "security",
                dom::ConsoleSource::Other => "other",
            },
            level: match note.level {
                dom::ConsoleLevel::Warning => "warning",
                dom::ConsoleLevel::Error => "error",
            },
            text: note.text,
            url: note.url,
            network_request_id: None,
            line_number: note.line,
            timestamp: wall_time() * 1000.0,
        }
    }

    /// A warning that raster panicked drawing `what` (a tile, a canvas)
    /// of the page at `url`, which is left without it (`source`
    /// `rendering`, `warning`), now: Blink's console messages of
    /// `kRendering`, as of a context that was lost.
    pub(crate) fn raster_failed(
        what: RasterFailed,
        failure: &raster::RasterFailure,
        url: &str,
    ) -> Self {
        let raster::RasterFailure { message, count } = failure;
        let left = match what {
            RasterFailed::Tile => "A part of the page was left blank",
            RasterFailed::Canvas => "What a canvas drew was left out",
        };
        Self {
            source: "rendering",
            level: "warning",
            text: format!("{left}: drawing it failed ({message}). It has happened {count} times."),
            url: url.to_owned(),
            network_request_id: None,
            line_number: None,
            timestamp: wall_time() * 1000.0,
        }
    }

    fn to_json(&self) -> Value {
        let mut entry = json!({
            "source": self.source,
            "level": self.level,
            "text": self.text,
            "timestamp": self.timestamp,
        });
        if !self.url.is_empty() {
            entry["url"] = self.url.as_str().into();
        }
        if let Some(id) = &self.network_request_id {
            entry["networkRequestId"] = id.as_str().into();
        }
        if let Some(line) = self.line_number {
            entry["lineNumber"] = line.into();
        }
        entry
    }
}

/// What raster failed to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RasterFailed {
    /// A tile of a layer, on the compositor's side.
    Tile,
    /// What a canvas's 2D context recorded.
    Canvas,
}

/// Blink's `InspectorLogAgent`, for every session of the page, and the
/// page's messages.
pub(crate) struct LogAgent {
    to_browser: BrowserSender,
    /// The sessions that turned `Log` on.
    enabled: RefCell<Vec<String>>,
    /// The newest messages, oldest first.
    entries: RefCell<VecDeque<LogEntry>>,
    /// How many older ones were dropped since the last clear (Blink's
    /// `ConsoleMessageStorage::ExpiredCount`).
    expired: Cell<usize>,
}

impl LogAgent {
    pub(crate) fn new(to_browser: BrowserSender) -> Self {
        Self {
            to_browser,
            enabled: RefCell::new(Vec::new()),
            entries: RefCell::new(VecDeque::new()),
            expired: Cell::new(0),
        }
    }

    fn send(&self, session: &str, message: &Value) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::DevToolsMessage {
            session: session.to_owned(),
            message: message.to_string(),
        });
    }

    fn tell(&self, session: &str, entry: &Value) {
        self.send(
            session,
            &json!({ "method": "Log.entryAdded", "params": { "entry": entry } }),
        );
    }

    /// A message of the page's: printed, kept, and told to every session
    /// that turned `Log` on.
    pub(crate) fn add(&self, entry: LogEntry) {
        // A CSP violation's ends in a newline already.
        let text = entry.text.trim_end_matches('\n');
        super::print_line(if entry.url.is_empty() {
            format!("[console] {text}\n")
        } else {
            format!("[console] {text} ({})\n", entry.url)
        });
        let json = entry.to_json();
        {
            let mut entries = self.entries.borrow_mut();
            if entries.len() >= MAX_ENTRIES {
                entries.pop_front();
                self.expired.set(self.expired.get().saturating_add(1));
            }
            entries.push_back(entry);
        }
        for session in self.enabled.borrow().iter() {
            self.tell(session, &json);
        }
    }

    /// Warns `session`, if it turned `Log` on, of what it asked that machopo
    /// can't do (`text`); not kept, not printed: it is that session's.
    pub(crate) fn warn(&self, session: &str, text: String) {
        if self.enabled.borrow().iter().any(|on| on == session) {
            let entry = LogEntry {
                source: "other",
                level: "warning",
                text,
                url: String::new(),
                network_request_id: None,
                line_number: None,
                timestamp: wall_time() * 1000.0,
            };
            self.tell(session, &entry.to_json());
        }
    }

    /// The main frame has a new document: the messages kept go (Blink's
    /// `Page::DidCommitLoad` clears the storage).
    pub(crate) fn main_frame_navigated(&self) {
        self.clear();
    }

    fn clear(&self) {
        self.entries.borrow_mut().clear();
        self.expired.set(0);
    }

    /// `session` has gone.
    pub(crate) fn detach(&self, session: &str) {
        self.enabled.borrow_mut().retain(|on| on != session);
    }

    /// What `session` has on, for the tab's next renderer to go on from
    /// (Blink's `InspectorAgentState`): none if nothing.
    pub(crate) fn state(&self, session: &str) -> Option<Value> {
        self.enabled
            .borrow()
            .iter()
            .any(|on| on == session)
            .then(|| json!({}))
    }

    /// `session` goes on with `Log` on, as the renderer before had it: the
    /// entries kept come, as they do when it turns it on.
    pub(crate) fn restore(&self, session: &str, _state: &Value) {
        self.enabled.borrow_mut().push(session.to_owned());
        self.replay(session);
    }

    /// Answers `message`, a command of `session`'s, if it is one of the
    /// agent's: whether it was ([`Self::dispatch`], its answer sent).
    #[cfg(test)]
    pub(crate) fn handle(&self, session: &str, message: &str) -> bool {
        self.dispatch(session, message)
            .map(|answer| self.send(session, &answer))
            .is_some()
    }

    /// `message`, a command of `session`'s, taken if it is one of the
    /// agent's: its answer, for the render thread to send once the
    /// browser has what the command turned on.
    pub(crate) fn dispatch(&self, session: &str, message: &str) -> Option<Value> {
        let command = serde_json::from_str::<Value>(message).ok()?;
        let method = command.get("method").and_then(Value::as_str)?;
        match method {
            "Log.enable"
            | "Log.disable"
            | "Log.clear"
            | "Log.startViolationsReport"
            | "Log.stopViolationsReport" => {}
            _ => return None,
        }
        match method {
            "Log.enable" => {
                let already = self.enabled.borrow().iter().any(|on| on == session);
                if !already {
                    self.enabled.borrow_mut().push(session.to_owned());
                    self.replay(session);
                }
            }
            "Log.disable" => self.detach(session),
            "Log.clear" => self.clear(),
            // machopo reports no violations (long tasks, forced layouts...).
            _ => {}
        }
        // After the kept messages, as Blink's agent sends them while
        // enabling.
        let id = command.get("id").cloned().unwrap_or(Value::Null);
        Some(json!({ "id": id, "result": {} }))
    }

    /// The messages kept, to `session`, which just turned `Log` on: first
    /// how many were dropped, if any (as Blink's agent does).
    fn replay(&self, session: &str) {
        let expired = self.expired.get();
        if expired > 0 {
            let text = if expired == 1 {
                "1 log entry is not shown.".to_owned()
            } else {
                format!("{expired} log entries are not shown.")
            };
            self.tell(
                session,
                &json!({ "source": "other", "level": "warning", "text": text, "timestamp": 0 }),
            );
        }
        for entry in self.entries.borrow().iter() {
            self.tell(session, &entry.to_json());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str) -> LogEntry {
        LogEntry::network(text.to_owned(), String::new(), "0.1".to_owned())
    }

    /// What `session` was sent: the entries' texts, then `answered` for
    /// the answer.
    fn sent(
        from: &crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
    ) -> Vec<String> {
        from.try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::DevToolsMessage { message, .. } => {
                    let message: Value = serde_json::from_str(&message).unwrap();
                    match message["params"]["entry"]["text"].as_str() {
                        Some(text) => text.to_owned(),
                        None => "answered".to_owned(),
                    }
                }
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn command(method: &str) -> String {
        json!({ "id": 1, "method": method }).to_string()
    }

    /// A raster failure is a warning of the page's, of `rendering`, with
    /// the page's URL, what was left out and how many times.
    #[test]
    fn a_raster_failure_is_a_rendering_warning() {
        let failure = raster::RasterFailure {
            message: "attempt to subtract with overflow".into(),
            count: 4,
        };
        let tile = LogEntry::raster_failed(RasterFailed::Tile, &failure, "https://a.test/");
        assert_eq!(
            (tile.source, tile.level, tile.url.as_str()),
            ("rendering", "warning", "https://a.test/")
        );
        assert_eq!(
            tile.text,
            "A part of the page was left blank: drawing it failed \
             (attempt to subtract with overflow). It has happened 4 times."
        );
        assert_eq!(tile.network_request_id, None);
        let canvas = LogEntry::raster_failed(RasterFailed::Canvas, &failure, "");
        assert_eq!(
            canvas.text,
            "What a canvas drew was left out: drawing it failed \
             (attempt to subtract with overflow). It has happened 4 times."
        );
        // Told as any entry is.
        let (to_browser, from) = crossbeam_channel::unbounded();
        let agent = LogAgent::new(to_browser.into());
        assert!(agent.handle("s", &command("Log.enable")));
        sent(&from);
        agent.add(tile.clone());
        assert_eq!(sent(&from), [tile.text]);
    }

    /// The newest 1000 are kept, told before `Log.enable`'s answer after
    /// how many were dropped; `Log.clear` drops them all, and the count.
    #[test]
    fn the_newest_are_kept_and_replayed() {
        let (to_browser, from) = crossbeam_channel::unbounded();
        let agent = LogAgent::new(to_browser.into());
        for n in 0..1002 {
            agent.add(entry(&n.to_string()));
        }
        assert!(agent.handle("s", &command("Log.enable")));
        let replayed = sent(&from);
        assert_eq!(replayed.len(), 1002, "the count, 1000, the answer");
        assert_eq!(replayed[0], "2 log entries are not shown.");
        assert_eq!(replayed[1], "2");
        assert_eq!(replayed[1000], "1001");
        assert_eq!(replayed[1001], "answered");
        // Told as they come, while on; not once off.
        agent.add(entry("live"));
        assert_eq!(sent(&from), ["live"]);
        assert!(agent.handle("s", &command("Log.disable")));
        agent.add(entry("off"));
        assert_eq!(sent(&from), ["answered"]);

        assert!(agent.handle("s", &command("Log.clear")));
        agent.add(entry("after"));
        assert!(agent.handle("s", &command("Log.enable")));
        assert_eq!(sent(&from), ["answered", "after", "answered"]);
        // One dropped is told so.
        agent.main_frame_navigated();
        for n in 0..1001 {
            agent.add(entry(&n.to_string()));
        }
        assert!(agent.handle("t", &command("Log.enable")));
        let told = sent(&from);
        // The live ones `s` still hears of, then `t`'s.
        assert_eq!(told[1001], "1 log entry is not shown.");
    }

    /// What a session has on goes to another renderer's agent as it was:
    /// `Log`.
    #[test]
    fn a_sessions_log_goes_on_in_another_agent() {
        let (to_browser, from) = crossbeam_channel::unbounded();
        let agent = LogAgent::new(to_browser.clone().into());
        assert_eq!(agent.state("a"), None);
        assert!(agent.handle("a", &command("Log.enable")));
        let state = agent.state("a").expect("on");
        let next = LogAgent::new(to_browser.into());
        next.restore("a", &state);
        assert_eq!(next.state("a"), Some(state));
        next.add(entry("after"));
        assert!(
            sent(&from).contains(&"after".to_owned()),
            "told to the session"
        );
    }
}
