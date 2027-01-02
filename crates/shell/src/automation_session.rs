//! What drives the browser (machopodriver through `machopo --remote-debugging-pipe`, and
//! the scenarios): carries out `protocol::automation`'s commands against a
//! [`BrowserWindow`] and tells of what happens in it, as DevTools'
//! protocol does (Chromium's `DevToolsSession` with the `Target`, `Page`
//! and `Browser` handlers of `content/browser/devtools/protocol`; what they
//! don't answer of a page's goes to its tab's renderer, whose V8 inspector
//! answers, as in Chromium's renderer), plus
//! machopo's `Machopo` domain: the window as a person uses it (Chromium's
//! interactive_ui_tests do that with `ui_controls` and `ui_test_utils`).
//!
//! Its clients are the driver (the pipe's, or the scenario runner's), which
//! a session in automation mode has and whose commands come through
//! [`AutomationSession::command`], and those that connect to
//! `--remote-debugging-port` ([`ClientEvent`]), which can be many at once,
//! as Chromium's `DevToolsAgentHost` has many clients: each has its own
//! page sessions and asks for its own events. The `Machopo` domain is
//! automation mode's, for any client: its window methods take it that no
//! one else uses the window.
//!
//! Each tab is a target, whose id is the one its `WebContents` drew at
//! random when it made the tab, as Chrome's are, so a page can't guess one
//! (`/json/close/<id>` is a GET a page's `<img>` can make), and told its
//! renderer; its main frame's id is the same. A loader is a navigation that loads a document: its id is
//! the tab's navigation id (`WebContents::latest_navigation_id`). The `Machopo`
//! domain acts on the tab shown, but for its WebDriver methods, a page's,
//! which go to the session's tab's renderer (`RendererMsg::WebDriver`),
//! for the frame they name: their values cross as WebDriver's JSON here,
//! the tab's window reference being its target id (machopodriver's window
//! handle), a child frame's its frame id, which the renderer gives.
//!
//! Commands and renderer messages both come on the UI thread. What the
//! session answers and tells goes to the client's outbox: at once, or later, once
//! what a command waits for has happened (a renderer's answer, an input's
//! acknowledgement, a frame drawn). Input to the window goes back to the
//! embedder ([`Input`]), which gives it as the platform would and then
//! answers its [`Reply`].

#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        reason = "tests"
    )
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use base::SequenceNumber;
use base::memory::Part;
use base::memory_dump::{Amount, Source};
use base::numerics::{clamp_round, f32_from_f64};
use base64::Engine;
use browser::memory_instrumentation::{ProcessMemory, ProcessType, is_in_total};
use browser::{
    ContentsEvent, ExternalProtocolHandler, JavaScriptDialogEvent, PermissionChange,
    PermissionName, PermissionState, WebContents,
};
use crossbeam_channel::Sender;
use gfx::{PointF, RectF};
use ipc::TimeTicks;
use protocol::automation::{
    self, CaptureResult, Command, DialogResult, DispatchKeyEvent, DispatchMouseEvent, Error, Event,
    EventKind, INVALID_PARAMS, METHOD_NOT_FOUND, Message, Method, NavigateResult, NavigationEntry,
    NavigationHistory, QueriedElement, QueryResult, Rect, Response, SERVER_ERROR,
    SESSION_NOT_FOUND, ShownDialog, TargetInfo, WindowInput, WindowState,
};
use protocol::control_channel::SendError;
use protocol::devtools_network::{request_json, response_json, wall_time};
use protocol::input::{InputEvent, KeyboardEvent, Modifiers, MouseButton, ScrollDelta};
use protocol::network::{CompletionStatus, RequestDestination, ResourceRequest};
use protocol::renderer::{JavaScriptDialogReply, JavaScriptDialogType, RendererHostMsg};
use protocol::request::{ReplyWay, RequestFailure, Responder};
use protocol::viz::CopyOutputResult;
use protocol::webdriver::{ErrorKind, Locator, WebDriverCommand, WebDriverError, WebDriverValue};
use protocol::{DevToolsFrameToken, TabId};
use serde_json::{Map, Value, json};
use url::Url;
use winit::keyboard::{Key, ModifiersState};

use crate::browser_view::BrowserView;
use crate::browser_window::BrowserWindow;
use crate::devtools_pipe_handler::Read;
use crate::dialog;
use crate::external_protocols::PretendApplications;

/// machopo's one window (`Browser.getWindowForTarget`).
const WINDOW_ID: u64 = 1;

/// Input for the embedder to give the window, as the platform would; CSS
/// px of the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// The pointer to there.
    Move(PointF),
    /// The primary button down and up, the first click of a series
    /// (whenever the last click was).
    Click(PointF),
    /// Two clicks there, the second the double click.
    DoubleClick(PointF),
    Wheel {
        at: PointF,
        delta: ScrollDelta,
    },
    /// A key with these modifiers held; `text` is what it types.
    Key {
        key: Key,
        modifiers: ModifiersState,
        text: Option<String>,
    },
    /// The window's state, size, and/or screen position (CSS px).
    SetBounds {
        window_state: Option<WindowState>,
        origin: Option<PointF>,
        width: Option<f32>,
        height: Option<f32>,
    },
}

/// Where a client's answers and events go: its transport's queue (the
/// pipe's writer, a websocket's connection, the scenario runner's channel).
/// `send` says whether the client is still there.
#[derive(Clone)]
pub struct Outbox(Arc<dyn Fn(Message) -> bool + Send + Sync>);

impl Outbox {
    pub fn new(send: impl Fn(Message) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(send))
    }

    pub fn send(&self, message: Message) -> bool {
        (self.0)(message)
    }
}

impl From<Sender<Message>> for Outbox {
    fn from(sender: Sender<Message>) -> Self {
        Self::new(move |message| sender.send(message).is_ok())
    }
}

impl std::fmt::Debug for Outbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Outbox")
    }
}

/// Where a command's answer goes, once it has one. Dropped unanswered (a
/// capture Viz let go of, input for a window that has gone) it answers
/// with an error, as a renderer's [`Responder`] does, so the client never
/// waits for an answer that won't come; one no one waits for any more is
/// let go of with [`forget`](Self::forget).
#[derive(Debug)]
pub struct Reply(Responder<Outbox>);

/// What `process` uses memory for, as `Machopo.getMemory` says it: what isn't
/// known isn't there.
fn memory_of(process: &ProcessMemory) -> Value {
    let mut entry = Map::new();
    let process_type = match process.process_type {
        ProcessType::Browser => "browser",
        ProcessType::Gpu => "GPU",
        ProcessType::Renderer => "renderer",
    };
    entry.insert("type".to_owned(), json!(process_type));
    entry.insert("pid".to_owned(), json!(process.pid));
    if !process.site.is_empty() {
        entry.insert("site".to_owned(), json!(process.site));
    }
    if let Some(total) = process.total {
        entry.insert("total".to_owned(), json!(total.now));
        entry.insert("peak".to_owned(), json!(total.peak));
    }
    if let Some(unaccounted) = process.unaccounted() {
        entry.insert("unaccounted".to_owned(), json!(unaccounted));
    }
    if let Some(dump) = &process.dump {
        entry.insert("unanswered".to_owned(), json!(dump.unanswered));
        let sources = Source::ALL.into_iter().filter_map(|source| {
            let Amount { in_use, held } = dump.of(source);
            let mut said = Map::new();
            for (key, bytes) in [("inUse", in_use), ("held", held)] {
                if let Some(bytes) = bytes {
                    said.insert(key.to_owned(), json!(bytes));
                }
            }
            // What it is for may be known where how much there is isn't.
            let kinds = dump.kinds_by_name(source);
            if said.is_empty() && kinds.is_empty() {
                return None;
            }
            said.insert("name".to_owned(), json!(source.name()));
            said.insert("inTotal".to_owned(), json!(is_in_total(source)));
            if !kinds.is_empty() {
                let kinds = kinds
                    .into_iter()
                    .map(|(name, bytes)| json!({ "name": name, "inUse": bytes }));
                said.insert("kinds".to_owned(), kinds.collect());
            }
            Some(Value::Object(said))
        });
        entry.insert("sources".to_owned(), sources.collect());
        if let Some(parts) = &dump.parts {
            let parts = Part::ALL
                .into_iter()
                .map(|part| json!({ "name": part.name(), "inUse": parts.of(part) }));
            entry.insert("parts".to_owned(), parts.collect());
        }
    }
    Value::Object(entry)
}

/// A command's client numbers it, in its session: where its answer goes.
#[derive(Debug)]
pub struct CommandOf {
    id: i32,
    session_id: Option<String>,
}

/// A client's outbox answers its commands ([`Reply`]).
impl ReplyWay for Outbox {
    type Msg = Result<Value, Error>;
    type Route = CommandOf;

    fn send_reply(&self, command: &CommandOf, result: Self::Msg) -> Result<(), SendError> {
        let response = Message::Response(Response {
            id: command.id,
            session_id: command.session_id.clone(),
            result,
        });
        if self.send(response) {
            Ok(())
        } else {
            Err(SendError::Gone)
        }
    }

    fn request_failed(_: u64, _: &CommandOf, reason: RequestFailure) -> Self::Msg {
        Err(Error::new(
            SERVER_ERROR,
            match reason {
                RequestFailure::ReplyRefused => "the answer is longer than a message may be",
                RequestFailure::NotSent | RequestFailure::Gone | RequestFailure::Dropped => {
                    "the browser let the command go unanswered"
                }
            },
        ))
    }
}

impl Reply {
    pub fn answer(self, result: Result<Value, Error>) {
        self.0.respond(|_| result);
    }

    /// The command did what it asked: `{}`.
    pub fn done(self) {
        self.answer(Ok(json!({})));
    }

    /// Lets the command go unanswered, telling nothing: its client no
    /// longer waits (its session detached, or it disconnected), or its
    /// answer went another way (the renderer's, passed on as it is).
    pub fn forget(self) {
        self.0.forget();
    }
}

/// A page session (`Target.attachToTarget`): which tab, and which of its
/// events it asked for.
struct Attached {
    /// Whose session it is: only that client's commands use it.
    client: ClientId,
    tab: TabId,
    /// The frame of `tab` it is of (an `iframe` target's id), whose
    /// document is in a renderer of its own; the page's own if none.
    frame: Option<String>,
    /// The session whose `Target.setAutoAttach` made it: what is told of
    /// it (`Target.attachedToTarget`, `detachedFromTarget`) goes on that
    /// session; on the browser's if none.
    parent: Option<String>,
    /// `Target.setAutoAttach`: a frame that becomes a target right below
    /// this one's is given a session of its own, told on this one.
    auto_attach: bool,
    /// `Page.enable`, of a page's session (a frame's is its renderer's to
    /// note): it is told of the page's navigations, and of the dialogs its
    /// script, or a frame's in it, opens.
    page: bool,
    /// The dialog the session was told of, which it may close (Chromium's
    /// `PageHandler::pending_dialog_`).
    dialog: Option<u64>,
    /// `Page.setLifecycleEventsEnabled`, which the renderer answers: noted
    /// for a new renderer of the tab.
    lifecycle: bool,
    /// `Network.enable`: the session hears of the tab's navigations' requests.
    network: bool,
    /// `Network.setCacheDisabled`, while `Network` is on: the tab's loads go
    /// past the HTTP cache, its navigations as the browser starts them.
    cache_disabled: bool,
    /// `Log.enable`: the session hears of what it asked of the browser's
    /// `Network` that machopo can't do.
    log: bool,
}

/// A command for a tab's renderer, until it answers: the renderer it went
/// to, and what it is, to go again to the tab's next renderer if the one
/// it went to is replaced first (Chromium re-sends what is on its way to
/// the new host).
struct Forwarded {
    reply: Reply,
    tab: TabId,
    renderer: browser::RendererId,
    method: String,
    message: String,
    interrupt: bool,
    /// Its place among those forwarded (`forward_order`).
    order: u64,
}

/// A WebDriver method's command for a tab's renderer, by request id,
/// waiting for its answer: what to send again should the frame's
/// documents leave the renderer first (`webdriver_dropped`). An automated
/// check's query and scroll are WebDriver's work in the renderer too.
struct SentToRenderer {
    tab: TabId,
    id: u64,
    frame: Option<String>,
    command: WebDriverCommand,
}

/// Whether a WebDriver command may run the page's script or change the
/// page (an input's events, a field cleared): one on its way as the tab's
/// renderer is replaced fails, as such DevTools commands do, rather than
/// act on another document. The others ask about the page, and go to the
/// new renderer: an element of the document before is no such element
/// there.
fn changes_page(command: &WebDriverCommand) -> bool {
    matches!(
        command,
        WebDriverCommand::ExecuteScript { .. }
            | WebDriverCommand::ElementSendKeys { .. }
            | WebDriverCommand::ElementClear { .. }
    )
}

/// The commands that may run the page's script (Chromium's
/// `MayCauseJavascriptExecution`): one on its way as the tab's renderer is
/// replaced fails ([`TARGET_CLOSED`]); the others go to the new renderer.
const MAY_RUN_SCRIPT: &[&str] = &[
    "Runtime.awaitPromise",
    "Runtime.callFunctionOn",
    "Runtime.evaluate",
    "Runtime.runScript",
    "Runtime.terminateExecution",
];

/// Chromium's errors for a command whose renderer was replaced, or
/// crashed, before it answered: clients match them verbatim.
const TARGET_CLOSED: &str = "Inspected target navigated or closed";
const TARGET_CRASHED: &str = "Target crashed";

/// The error of a DevTools command that wasn't sent to its renderer: the
/// session's frame, or its renderer, has gone ([`TARGET_CLOSED`]), or the
/// command is longer than a message may be.
fn unsent(error: SendError) -> Error {
    match error {
        SendError::Gone => Error::new(SERVER_ERROR, TARGET_CLOSED),
        SendError::Refused => {
            Error::new(SERVER_ERROR, "the command is longer than a message may be")
        }
    }
}

/// The error of a WebDriver command its renderer didn't answer.
fn webdriver_failure(reason: RequestFailure) -> Error {
    match reason {
        RequestFailure::NotSent => {
            Error::new(SERVER_ERROR, "the command is longer than a message may be")
        }
        RequestFailure::ReplyRefused => {
            Error::new(SERVER_ERROR, "the answer is longer than a message may be")
        }
        RequestFailure::Gone => Error::new(SERVER_ERROR, "the frame's renderer has gone"),
        // Its frame's document went as it was asked.
        RequestFailure::Dropped => Error::new(SERVER_ERROR, TARGET_CLOSED),
    }
}

/// Maximum browser-emitted DevTools `Log.entryAdded` entries retained per
/// target for replay when a client calls `Log.enable` after the event fired.
const MAX_BROWSER_LOG_ENTRIES_PER_TARGET: usize = 64;

/// Browser-generated `Log.entryAdded` payload (such as `frame-ancestors` CSP
/// violations) buffered per target so late `Log.enable` still observes it
/// without forwarding cross-origin response metadata to any renderer process.
#[derive(Clone)]
struct BrowserLogEntry {
    source: &'static str,
    level: &'static str,
    text: String,
    timestamp: f64,
}

impl BrowserLogEntry {
    fn to_entry_json(&self) -> Value {
        json!({
            "source": self.source,
            "level": self.level,
            "text": self.text,
            "timestamp": self.timestamp,
        })
    }
}

/// The largest DevTools message a renderer may send: room for the largest
/// answers (`Debugger.getScriptSource` of a bundle of megabytes, a CPU
/// profile), the size Chromium's IPC takes in one message (mojo's 256 MB).
const MAX_RENDERER_MESSAGE_SIZE: usize = 256 << 20;

/// The methods a renderer takes while its script runs, as soon as it can,
/// rather than once script is done: those of Chromium's
/// `DevToolsSession::ShouldSendOnIO` that V8's inspector answers. None
/// runs page script.
const INTERRUPTING: &[&str] = &[
    "Debugger.getPossibleBreakpoints",
    "Debugger.getScriptSource",
    "Debugger.getStackTrace",
    "Debugger.pause",
    "Debugger.removeBreakpoint",
    "Debugger.resume",
    "Debugger.setBreakpoint",
    "Debugger.setBreakpointByUrl",
    "Debugger.setBreakpointsActive",
    "Runtime.terminateExecution",
];

/// A client of the session (Chromium's `DevToolsAgentHostClient`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(u64);

/// A client: where its messages go, and the events it asked for.
struct Client {
    outbox: Outbox,
    /// `Target.setDiscoverTargets`.
    discover: bool,
    /// The tabs as last told, for `targetCreated` and `targetDestroyed`.
    told: Vec<TabId>,
    /// The `iframe` targets as last told, by id.
    told_frames: Vec<String>,
    /// The session of the tab the client connected straight to
    /// (`/devtools/page/<id>`): its commands without a session are that
    /// tab's, and what the session sends it goes without the session's id,
    /// as Chrome's per-target connection does.
    page_session: Option<String>,
}

/// What a remote debugging connection asks of the session, from the HTTP
/// server's thread (`devtools_http_handler`), on the UI thread.
pub enum ClientEvent {
    /// A websocket asks to connect: to the browser, or (`page`, a target
    /// id) straight to a tab. `accepted` is told the client's id, or `None`
    /// if there is no such tab.
    Connect {
        outbox: Outbox,
        page: Option<String>,
        accepted: Box<dyn FnOnce(Option<ClientId>) + Send>,
    },
    /// What the client sent: a command, or why it isn't one.
    Command(ClientId, Read),
    /// The connection has closed: its sessions go.
    Disconnect(ClientId),
    /// One of the HTTP endpoints (`/json/...`); `answer` is told.
    Json {
        request: JsonRequest,
        answer: Box<dyn FnOnce(JsonAnswer) + Send>,
    },
}

impl std::fmt::Debug for ClientEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientEvent::Connect { page, .. } => {
                f.debug_struct("Connect").field("page", page).finish()
            }
            ClientEvent::Command(client, read) => {
                f.debug_tuple("Command").field(client).field(read).finish()
            }
            ClientEvent::Disconnect(client) => f.debug_tuple("Disconnect").field(client).finish(),
            ClientEvent::Json { request, .. } => {
                f.debug_struct("Json").field("request", request).finish()
            }
        }
    }
}

/// The HTTP endpoints' requests, as Chrome's `DevToolsHttpHandler` has.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonRequest {
    /// `/json/version`.
    Version,
    /// `/json/list`: the tabs.
    List,
    /// `/json/new?<url>`: a new tab, shown.
    New(String),
    /// `/json/activate/<id>`: shows the tab.
    Activate(String),
    /// `/json/close/<id>`.
    Close(String),
}

/// What the session answers a [`JsonRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum JsonAnswer {
    /// `/json/version`'s: the browser's product and user agent.
    Version {
        product: String,
        user_agent: String,
    },
    Targets(Vec<TargetInfo>),
    Target(TargetInfo),
    Done,
    /// No tab has the id asked for.
    NoTarget,
    Failed(String),
}

/// A capture of a tab's page as a PNG, waiting for the frame that shows
/// what the page has done so far: all of its view (`Page.captureScreenshot`,
/// answered as `{data}`), or the part `clip` of it, its view's CSS px
/// (`Machopo.captureElementScreenshot`, answered as WebDriver's `{value}`).
struct PageCapture {
    tab: TabId,
    reply: Reply,
    clip: Option<RectF>,
}

/// How a WebDriver command parked on a subframe local root's visual state is
/// dispatched once `VisualStateReady` arrives.
enum PendingWebDriverKind {
    /// Standard `Machopo` WebDriver method (optionally an element screenshot).
    WebDriver { element_capture: bool },
    /// `Machopo.queryElement`: a gone frame answers with `element: None`.
    Probe,
    /// `Machopo.scrollIntoViewIfNeeded`: waits for a follow-up visual state
    /// after scrolling.
    Scroll,
}

/// A geometry-dependent WebDriver command targeting a non-main local root,
/// parked until `WebContents::request_visual_state` converges so the subframe
/// has its embedder-driven viewport size and Viz has updated hit-test regions.
struct PendingWebDriverVisual {
    tab: TabId,
    frame: Option<String>,
    request: WebDriverCommand,
    kind: PendingWebDriverKind,
    reply: Reply,
}

/// What a command comes to.
enum Dispatched {
    Now(Result<Value, Error>),
    /// Answered once what it waits for happens.
    Later,
    /// Input for the embedder; answered once given.
    Input(Input),
}

pub struct AutomationSession {
    clients: HashMap<ClientId, Client>,
    /// From 1; the driver's is the first.
    client_ids: SequenceNumber<u64>,
    /// The pipe's or the scenario runner's, in automation mode.
    driver: Option<ClientId>,
    /// Automation mode: all of the `Machopo` domain is there
    /// ([`is_of_automation_alone`]).
    automation: bool,
    sessions: HashMap<String, Attached>,
    /// The frames that are targets of their own (their document in a
    /// renderer of its own), as last seen, each with its tab.
    frame_targets: Vec<(TabId, browser::FrameTarget)>,
    /// From 1.
    session_ids: SequenceNumber<u64>,
    /// Each tab's target id, from when the session first saw it.
    targets: HashMap<TabId, String>,
    /// The tabs as last seen.
    tabs: Vec<TabId>,
    /// Each tab's latest loader as last told, for `frameStartedNavigating`.
    loaders: HashMap<TabId, u64>,
    /// What started a tab's next loader, if the session did it
    /// (`frameStartedNavigating`'s `navigationType`).
    starting: HashMap<TabId, &'static str>,
    /// Each frame's URL as last committed, by its tab, to tell a fragment
    /// from the history API in `navigatedWithinDocument`.
    committed: HashMap<(TabId, DevToolsFrameToken), String>,
    /// The tabs whose renderer has gone, as last told (`targetCrashed`).
    crashed: Vec<TabId>,
    /// The tabs with a frame in a renderer that isn't responding, and why,
    /// as last told (`Machopo.targetUnresponsive`).
    unresponsive: HashMap<TabId, browser::Overdue>,
    /// Each tab's latest navigation that has loaded (`DidFinishLoad`).
    loaded: HashMap<TabId, u64>,
    /// The programs that only pretend to open URLs, once there is one
    /// (`Machopo.registerApplication`).
    applications: Option<PretendApplications>,
    /// `Machopo.waitForLoad`s, by tab and the navigation they wait for.
    loads: Vec<(TabId, u64, Reply)>,
    /// `Page.navigate`s, by tab and their navigation, answered as it is
    /// about to commit (Chromium's `PageHandler::Navigate`).
    navigates: Vec<(TabId, u64, Reply)>,
    /// The navigations whose response has come, by tab, until their load
    /// ends: one that fails after is the renderer's to tell of (its
    /// document committed).
    responded: std::collections::HashSet<(TabId, u64)>,
    /// The WebDriver requests that are `Machopo.queryElement`'s: answered
    /// with the element in the window.
    probes: HashSet<u64>,
    /// Those that are `Machopo.scrollIntoViewIfNeeded`'s scroll: answered
    /// once a visual state after it is.
    scrolling: HashSet<u64>,
    /// From 1.
    visual_states: SequenceNumber<u64>,
    /// `Machopo.captureWindow`s waiting for their visual state.
    copies: HashMap<u64, (TabId, Reply)>,
    /// `Page.captureScreenshot`s and `Machopo.captureElementScreenshot`s
    /// waiting for theirs.
    page_captures: HashMap<u64, PageCapture>,
    /// The `Machopo.captureElementScreenshot`s among the WebDriver requests:
    /// the renderer's answer is where to capture.
    element_captures: HashSet<u64>,
    /// `Machopo.scrollIntoViewIfNeeded`s waiting for theirs.
    scrolls: HashMap<u64, (TabId, Reply)>,
    /// Geometry-dependent WebDriver commands targeting a non-main local root,
    /// waiting for a converging visual state before dispatch.
    webdriver_visuals: HashMap<u64, PendingWebDriverVisual>,
    /// The input commands' answers (`Input.dispatchKeyEvent`,
    /// `Input.dispatchMouseEvent`, `Machopo.waitForInputHandled`), by tab.
    input_handled: Vec<InputWait>,
    /// Tabs whose latest keyboard input arrived via direct page injection
    /// (`Input.dispatchKeyEvent` or WebDriver `ElementSendKeys`, bypassing
    /// `BrowserView::key`): `TakeFocus` wraps within the page instead of
    /// moving focus to the address field.
    direct_key_tabs: HashSet<TabId>,
    /// From 1.
    webdriver_ids: SequenceNumber<u64>,
    /// The `Machopo` domain's WebDriver methods, by request.
    webdriver: HashMap<u64, (TabId, Reply)>,
    /// In-flight `Machopo.generateTestReport` commands waiting for renderer
    /// buffering confirmation (`ContentsEvent::TestReportDelivered`).
    test_reports: HashMap<u64, (TabId, Reply)>,
    /// Commands for a tab's renderer, by session and id, until it answers
    /// (Chromium's `DevToolsSession`'s pending messages).
    forwarded: HashMap<(String, i32), Forwarded>,
    /// Browser-emitted `Log.entryAdded` entries buffered per `(tab, target_id)`
    /// (capped at [`MAX_BROWSER_LOG_ENTRIES_PER_TARGET`]) for late `Log.enable`.
    browser_logs: HashMap<(TabId, String), VecDeque<BrowserLogEntry>>,
    /// Numbers the commands forwarded from 1, in the order they came.
    forward_order: SequenceNumber<u64>,
    /// The WebDriver commands for tabs' renderers, waiting for their
    /// answers, in the order they were sent.
    sent: Vec<SentToRenderer>,
    /// `Browser.close` was answered: the embedder ends the browser.
    close: bool,
    /// The browser has the platform's window (`in_platform_window`).
    windowed: bool,
}

/// The `Network` commands only the browser answers (Chromium's
/// `NetworkHandler`: network conditions; its cookies are
/// `automation_cookies`', clearing its cache the dispatch's), as machopo
/// can: what holds anyway succeeds (it loads at full speed), what it can't
/// do is an error. `None` for the others, which the renderer answers.
fn network_answer(name: &str, params: &Value) -> Option<Result<Value, Error>> {
    let cant = |what: &str| Err(Error::new(SERVER_ERROR, format!("machopo can't {what}")));
    Some(match name {
        "Network.canClearBrowserCache" | "Network.canClearBrowserCookies" => {
            Ok(json!({ "result": true }))
        }
        "Network.canEmulateNetworkConditions" => Ok(json!({ "result": false })),
        "Network.emulateNetworkConditionsByRule" => {
            let offline = params.get("offline").and_then(Value::as_bool) == Some(true);
            let rules = params
                .get("matchedNetworkConditions")
                .and_then(Value::as_array)
                .is_some_and(|rules| !rules.is_empty());
            if offline || rules {
                cant("take the network offline or throttle it")
            } else {
                Ok(json!({ "ruleIds": [] }))
            }
        }
        "Network.emulateNetworkConditions" => {
            let number = |name: &str| params.get(name).and_then(Value::as_f64).unwrap_or(0.0);
            if params.get("offline").and_then(Value::as_bool) == Some(true)
                || number("latency") > 0.0
                || number("downloadThroughput") > 0.0
                || number("uploadThroughput") > 0.0
            {
                cant("take the network offline or throttle it")
            } else {
                Ok(json!({}))
            }
        }
        _ => return None,
    })
}

/// `Network.loadingFailed`'s params for document navigation
/// `navigation_id`, which failed with `error`: its `blockedReason` too,
/// if the error has one (as Chrome tells a frame `X-Frame-Options`
/// refused, `other`).
fn loading_failed(navigation_id: u64, error: &protocol::network::NetError) -> Value {
    let mut params = json!({
        "requestId": navigation_id.to_string(),
        "timestamp": TimeTicks::now().as_secs_f64(),
        "type": "Document",
        "errorText": error.error_text(),
        "canceled": error.code == protocol::network::NetErrorCode::Aborted,
    });
    if let Some(reason) = error.devtools_blocked_reason()
        && let Some(map) = params.as_object_mut()
    {
        map.insert("blockedReason".into(), reason.into());
    }
    params
}

/// An input command waiting for its answer: once `tab` has no input in
/// flight (the renderer has handled it, as Chrome's `Input.dispatch*Event`
/// answer); and for `Machopo.waitForInputHandled` (`focus`), once a focus
/// traversal its Tab started has also ended, as the browser doesn't hold
/// the input typed meanwhile (the next goes to the frame it lands in).
struct InputWait {
    tab: TabId,
    focus: bool,
    reply: Reply,
}

impl InputWait {
    fn done(&self, contents: &browser::WebContents) -> bool {
        input_done(contents, self.focus)
    }
}

/// `contents` has done with the input given it (and with a focus traversal,
/// if `focus`).
fn input_done(contents: &browser::WebContents, focus: bool) -> bool {
    contents.input_in_flight() == 0 && (!focus || !contents.focus_advance_pending())
}

/// `Target.targetCrashed` for `target`, whose renderer ended as `exit`
/// says: Chrome's status and error code (below), and machopo's own fields
/// for a renderer the browser ended for what it sent (Chromium keeps that
/// reason in a crash key and UMA, which DevTools has no view of), and for
/// one that ended for what waited past a queue's limit.
fn target_crashed(target_id: String, exit: browser::ChildProcessTerminationInfo) -> EventKind {
    let (status, error_code) = termination_status(&exit);
    EventKind::TargetCrashed {
        target_id,
        status: status.into(),
        error_code,
        bad_message: exit.bad_message.map(|reason| format!("{reason:?}")),
        queue_full: ended_for_its_queue(&exit),
    }
}

/// The renderer ended for what waited past a queue's limit: the browser
/// ended it for what it didn't read, or it ended itself for what the
/// browser didn't.
fn ended_for_its_queue(exit: &browser::ChildProcessTerminationInfo) -> bool {
    exit.queue_full
        || exit
            .status
            .is_some_and(|status| status.code() == Some(i32::from(browser::QUEUE_FULL_EXIT)))
}

/// How a renderer ended, as Chrome's `targetCrashed` says it: its
/// `base::GetTerminationStatus`, spelled as the target handler's
/// `TerminationStatusToString` does, and its error code (the wait status
/// on POSIX, the exit code on Windows, as Chromium's `exit_code` is).
/// Where machopo tells more than Chromium does: one the browser ended for
/// what it sent, or for what it didn't read, is killed however its process
/// then ended (it exits on its own when it sees its channel closed, which
/// can come before the kill); out of memory however the process ended
/// (Chromium says so for the Windows sandbox's limit only; V8's heap
/// running out crashes its renderer, and machopo's exits with its own
/// code); and a renderer of this process's threads, which has no process
/// to read.
fn termination_status(exit: &browser::ChildProcessTerminationInfo) -> (&'static str, i64) {
    if exit.bad_message.is_some() || exit.queue_full {
        return ("killed", exit.status.map_or(0, error_code));
    }
    let Some(status) = exit.status else {
        return ("crashed", 0);
    };
    let error_code = error_code(status);
    if exit.out_of_memory || status.code() == Some(i32::from(dom_js::OUT_OF_MEMORY_EXIT)) {
        return ("oom", error_code);
    }
    (process_status(status), error_code)
}

/// Chromium's POSIX `GetTerminationStatus`, but for a signal it doesn't
/// name, which it says is a normal end and machopo a crash. The three it
/// counts as killed have the same numbers on every POSIX system (XSI's):
/// `SIGKILL` is what machopo kills a renderer with.
#[cfg(unix)]
fn process_status(status: std::process::ExitStatus) -> &'static str {
    use std::os::unix::process::ExitStatusExt as _;
    const SIGINT: i32 = 2;
    const SIGKILL: i32 = 9;
    const SIGTERM: i32 = 15;
    match status.signal() {
        Some(SIGINT | SIGKILL | SIGTERM) => "killed",
        Some(_) => "crashed",
        None if status.success() => "normal",
        None => "abnormal",
    }
}

#[cfg(unix)]
fn error_code(status: std::process::ExitStatus) -> i64 {
    use std::os::unix::process::ExitStatusExt as _;
    i64::from(status.into_raw())
}

#[cfg(windows)]
fn process_status(status: std::process::ExitStatus) -> &'static str {
    status
        .code()
        .map_or("crashed", |code| windows_exit_status(code.cast_unsigned()))
}

#[cfg(windows)]
fn error_code(status: std::process::ExitStatus) -> i64 {
    status.code().map_or(0, i64::from)
}

/// Chromium's Windows `GetTerminationStatus`: any exit code it doesn't
/// name is a crash, there being no signals; but for a renderer's that
/// ended itself for what the browser didn't read, abnormal as it is on
/// POSIX (an exit of its own, not a crash).
#[cfg(any(windows, test))]
fn windows_exit_status(code: u32) -> &'static str {
    match code {
        0 => "normal",
        code if code == u32::from(browser::QUEUE_FULL_EXIT) => "abnormal",
        // `kProcessKilledExitCode` (`TerminateProcess`'s, as the task
        // manager and machopo end a process), `kKeyboardInterruptExitCode`,
        // `kDebuggerInactiveExitCode`, `kDebuggerTerminatedExitCode`.
        1 | 0xC000_013A | 0xC000_0354 | 0x4001_0004 => "killed",
        // `kSandboxFatalMemoryExceeded`.
        7012 => "oom",
        // `kStatusInvalidImageHashExitCode`: it failed a code integrity
        // check as it loaded.
        0xC000_0428 => "integrity failure",
        _ => "crashed",
    }
}

/// `event` as CDP tells it, and the dialog that may be closed from then on.
fn dialog_event(event: JavaScriptDialogEvent) -> (Option<u64>, EventKind) {
    match event {
        JavaScriptDialogEvent::Opened {
            dialog,
            frame,
            url,
            embedder_shows,
        } => {
            let (kind, default_prompt) = match &dialog.kind {
                JavaScriptDialogType::Alert => ("alert", ""),
                JavaScriptDialogType::Confirm => ("confirm", ""),
                JavaScriptDialogType::Prompt { default_value } => {
                    ("prompt", default_value.as_str())
                }
            };
            let event = EventKind::JavascriptDialogOpening {
                url,
                frame_id: frame.to_string(),
                message: dialog.message,
                kind: kind.into(),
                has_browser_handler: embedder_shows,
                default_prompt: default_prompt.into(),
            };
            (Some(dialog.id), event)
        }
        JavaScriptDialogEvent::Closed { frame, reply } => {
            let (result, user_input) = match &reply {
                JavaScriptDialogReply::Accepted { user_input } => (true, user_input.as_str()),
                JavaScriptDialogReply::Canceled => (false, ""),
            };
            let event = EventKind::JavascriptDialogClosed {
                frame_id: frame.to_string(),
                result,
                user_input: user_input.into(),
            };
            (None, event)
        }
    }
}

/// Chromium's `PageHandler::HandleJavaScriptDialog`, verbatim.
fn no_dialog() -> Error {
    Error::new(INVALID_PARAMS, "No dialog is showing")
}

fn no_target() -> Error {
    Error::new(SERVER_ERROR, "No target with given id found")
}

fn no_session() -> Error {
    Error::new(SESSION_NOT_FOUND, "Session with given id not found.")
}

fn invalid(message: &str) -> Error {
    Error::new(INVALID_PARAMS, format!("Invalid parameters: {message}"))
}

/// The URL without its fragment.
fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(before, _)| before)
}

fn rect(rect: RectF) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

/// The active tab's dialog, as the user sees it.
fn shown_dialog(view: &BrowserView) -> Option<ShownDialog> {
    let dialog = view.dialog()?;
    let button = |name| view.dialog_button_rect(name).map(rect);
    Some(ShownDialog {
        title: dialog.title.clone(),
        message: dialog.message.clone(),
        // Not laid out yet: it doesn't show yet.
        ok: button(dialog::OK)?,
        cancel: button(dialog::CANCEL),
        checkbox: view.dialog_checkbox_rect().map(rect),
    })
}

/// `Machopo.dispatchWindowInput`'s input as the window takes it.
fn window_input(input: &WindowInput) -> Result<Input, Error> {
    let at = PointF::new(input.x, input.y);
    match input.kind.as_str() {
        "move" => Ok(Input::Move(at)),
        "click" => Ok(Input::Click(at)),
        "dblclick" => Ok(Input::DoubleClick(at)),
        "wheel" => Ok(Input::Wheel {
            at,
            delta: ScrollDelta::Pixels {
                x: input.delta_x,
                y: input.delta_y,
            },
        }),
        "key" => {
            let name = input
                .key
                .as_deref()
                .ok_or_else(|| invalid("a key needs `key`"))?;
            let (key, _) = crate::scenario::key_named(name).map_err(|e| invalid(&e))?;
            let mut modifiers = ModifiersState::empty();
            for (bit, state) in [
                (automation::ALT, ModifiersState::ALT),
                (automation::CTRL, ModifiersState::CONTROL),
                (automation::META, ModifiersState::SUPER),
                (automation::SHIFT, ModifiersState::SHIFT),
            ] {
                if input.modifiers & bit != 0 {
                    modifiers |= state;
                }
            }
            Ok(Input::Key {
                key,
                modifiers,
                text: input.text.clone(),
            })
        }
        other => Err(invalid(&format!("no input of type {other:?}"))),
    }
}

/// Whether `method` is only for automation mode: the `Machopo` domain, which
/// uses the window as a person does, when no one else may be using it. What
/// the processes use memory for is asked of a window a person uses, too: a
/// window that is driven takes none of their input.
fn is_of_automation_alone(method: &Method) -> bool {
    method.name().starts_with("Machopo.") && !matches!(method, Method::MachopoGetMemory)
}

impl AutomationSession {
    /// A session in automation mode over `browser`'s tabs as they are now
    /// (those don't count as created), driven by the client whose answers
    /// and events go to `outbox` (the pipe's, the scenario runner's). The
    /// browser is a window without the platform's, unless
    /// [`Self::in_platform_window`].
    pub fn new(browser: &BrowserWindow, outbox: impl Into<Outbox>) -> Self {
        let mut session = Self::without_driver(browser);
        session.automation = true;
        session.driver = Some(session.add_client(outbox.into(), None));
        session
    }

    /// A session for remote debugging only (`machopo --remote-debugging-port`
    /// in a window a person uses): no driver, and of the `Machopo` domain
    /// only what leaves the window alone ([`is_of_automation_alone`]).
    pub fn for_remote_debugging(browser: &BrowserWindow) -> Self {
        Self::without_driver(browser)
    }

    fn without_driver(browser: &BrowserWindow) -> Self {
        let mut session = Self {
            clients: HashMap::new(),
            client_ids: SequenceNumber::starting_at(1),
            driver: None,
            automation: false,
            sessions: HashMap::new(),
            frame_targets: Vec::new(),
            session_ids: SequenceNumber::starting_at(1),
            targets: HashMap::new(),
            tabs: Vec::new(),
            loaders: HashMap::new(),
            starting: HashMap::new(),
            committed: HashMap::new(),
            crashed: Vec::new(),
            unresponsive: HashMap::new(),
            loaded: HashMap::new(),
            applications: None,
            loads: Vec::new(),
            navigates: Vec::new(),
            responded: std::collections::HashSet::new(),
            probes: HashSet::new(),
            scrolling: HashSet::new(),
            visual_states: SequenceNumber::starting_at(1),
            copies: HashMap::new(),
            page_captures: HashMap::new(),
            element_captures: HashSet::new(),
            scrolls: HashMap::new(),
            webdriver_visuals: HashMap::new(),
            input_handled: Vec::new(),
            direct_key_tabs: HashSet::new(),
            webdriver_ids: SequenceNumber::starting_at(1),
            webdriver: HashMap::new(),
            test_reports: HashMap::new(),
            sent: Vec::new(),
            forwarded: HashMap::new(),
            browser_logs: HashMap::new(),
            forward_order: SequenceNumber::starting_at(1),
            close: false,
            windowed: false,
        };
        // No client yet: record the tabs that already exist.
        session.record_initial_tabs(browser);
        session
    }

    fn record_initial_tabs(&mut self, browser: &BrowserWindow) {
        let view = browser.view();
        for contents in view.tabs() {
            let tab = contents.tab();
            self.know_target(contents);
            if contents.is_crashed() {
                self.crashed.push(tab);
            }
            self.loaders.insert(tab, contents.latest_navigation_id());
            self.tabs.push(tab);
        }
    }

    fn add_client(&mut self, outbox: Outbox, page_session: Option<String>) -> ClientId {
        let id = ClientId(self.client_ids.get_next());
        self.clients.insert(
            id,
            Client {
                outbox,
                discover: false,
                told: Vec::new(),
                told_frames: Vec::new(),
                page_session,
            },
        );
        id
    }

    /// A remote debugging client connects, to the browser, or straight to
    /// the tab `page` (a target id): its id, or `None` if there is no such
    /// tab.
    pub fn connect(
        &mut self,
        outbox: Outbox,
        page: Option<&str>,
        browser: &mut BrowserWindow,
    ) -> Option<ClientId> {
        self.changes(browser);
        let Some(target) = page else {
            return Some(self.add_client(outbox, None));
        };
        let tab = self.tab_of(target)?;
        let session_id = self.new_session_id();
        // What goes to the session goes without its id: the connection is
        // the tab's.
        let implicit = session_id.clone();
        let outbox = Outbox::new(move |mut message| {
            let session = match &mut message {
                Message::Response(response) => &mut response.session_id,
                Message::Event(event) => &mut event.session_id,
                Message::Raw { session_id, .. } => session_id,
            };
            if session.as_deref() == Some(implicit.as_str()) {
                *session = None;
            }
            outbox.send(message)
        });
        let client = self.add_client(outbox, Some(session_id.clone()));
        self.attach(browser, client, tab, session_id);
        Some(client)
    }

    /// `client`'s session `session`, of `tab`, goes, in the renderer too:
    /// `Target.detachedFromTarget`, and its commands' answers have no one
    /// to go to.
    fn detach(&mut self, browser: &mut BrowserWindow, client: ClientId, session: &str, tab: TabId) {
        let was = self.sessions.remove(session);
        if let Some(contents) = browser.view_mut().contents_mut(tab) {
            contents.devtools_detach(session);
        }
        self.update_cache_disabled(browser, tab);
        self.update_handles_dialogs(browser, tab);
        for (_, forwarded) in self.forwarded.extract_if(|(of, _), _| of == session) {
            forwarded.reply.forget();
        }
        let (frame, parent) = was.map_or((None, None), |was| (was.frame, was.parent));
        self.detached_from(client, session, tab, frame, parent);
    }

    /// Tells `tab`'s web contents whether a session of it has the HTTP cache
    /// disabled, for the navigations it starts (Chromium's
    /// `ApplyNetworkRequestOverrides`: each enabled `NetworkHandler` of the
    /// frame may).
    fn update_cache_disabled(&self, browser: &mut BrowserWindow, tab: TabId) {
        let disabled = self
            .sessions
            .values()
            .any(|attached| attached.tab == tab && attached.cache_disabled);
        if let Some(contents) = browser.view_mut().contents_mut(tab) {
            contents.set_cache_disabled(disabled);
        }
    }

    /// Tells `tab`'s web contents whether a session of its page has `Page`
    /// on: such a one hears of its dialogs and may answer them (Chromium's
    /// `DevToolsJavaScriptDialogManager::HasEnabledPageHandlers`).
    fn update_handles_dialogs(&self, browser: &mut BrowserWindow, tab: TabId) {
        let handles = self
            .sessions
            .values()
            .any(|attached| attached.tab == tab && attached.page);
        if let Some(contents) = browser.view_mut().contents_mut(tab) {
            contents.set_devtools_handles_dialogs(handles);
        }
    }

    /// Tells the sessions that hear of dialogs what became of each tab's
    /// (Chromium's `PageHandler::DidRunJavaScriptDialog` and
    /// `DidCloseJavaScriptDialog`).
    fn tell_dialogs(&mut self, browser: &mut BrowserWindow) {
        let tabs: Vec<TabId> = browser.view().tabs().map(WebContents::tab).collect();
        for tab in tabs {
            let Some(contents) = browser.view_mut().contents_mut(tab) else {
                continue;
            };
            for event in contents.take_javascript_dialog_events() {
                let (id, event) = dialog_event(event);
                for attached in self.sessions.values_mut() {
                    if attached.tab == tab && attached.page {
                        attached.dialog = id;
                    }
                }
                self.to_pages(tab, |attached| attached.page, event);
            }
        }
    }

    /// Tells `client` its session `session` of `tab` has gone
    /// (`Target.detachedFromTarget`, on the browser's session).
    fn detached_from_target(&self, client: ClientId, session: &str, tab: TabId) {
        self.detached_from(client, session, tab, None, None);
    }

    /// [`Self::detached_from_target`], of a session that was of `tab`'s
    /// frame `frame` (the page's if none), told on the session `parent`
    /// that attached it by itself (the browser's if none).
    fn detached_from(
        &self,
        client: ClientId,
        session: &str,
        tab: TabId,
        frame: Option<String>,
        parent: Option<String>,
    ) {
        let target = frame.unwrap_or_else(|| self.target_id(tab).unwrap_or_default());
        let mut object = serde_json::Map::new();
        object.insert("method".into(), "Target.detachedFromTarget".into());
        object.insert(
            "params".into(),
            json!({ "sessionId": session, "targetId": target }),
        );
        self.send(
            client,
            Message::Raw {
                session_id: parent,
                object,
            },
        );
    }

    /// `target`, a frame of `tab` that is a target of its own, as CDP
    /// tells of it.
    fn frame_target_info(&self, target: &browser::FrameTarget) -> TargetInfo {
        TargetInfo {
            target_id: target.id.clone(),
            kind: "iframe".into(),
            // Chrome's is the frame's URL too, till its document has a title.
            title: target.url.clone(),
            url: target.url.clone(),
            attached: self
                .sessions
                .values()
                .any(|attached| attached.frame.as_deref() == Some(target.id.as_str())),
            can_access_opener: false,
            parent_frame_id: target.parent_frame.clone(),
        }
    }

    /// A session of `client` for `target`, a frame of `tab`, attached in
    /// the frame's renderer; `None` if it is no target any more. Told on
    /// `parent` if that session's auto-attach made it.
    fn attach_frame(
        &mut self,
        browser: &mut BrowserWindow,
        client: ClientId,
        tab: TabId,
        target: &browser::FrameTarget,
        parent: Option<String>,
    ) -> Option<String> {
        let session_id = self.new_session_id();
        let attached = browser
            .view_mut()
            .contents_mut(tab)
            .is_some_and(|contents| contents.devtools_attach_frame(&session_id, &target.id));
        if !attached {
            return None;
        }
        self.sessions.insert(
            session_id.clone(),
            Attached {
                client,
                tab,
                frame: Some(target.id.clone()),
                parent: parent.clone(),
                auto_attach: false,
                page: false,
                dialog: None,
                lifecycle: false,
                network: false,
                cache_disabled: false,
                log: false,
            },
        );
        if parent.is_some() {
            let mut object = serde_json::Map::new();
            object.insert("method".into(), "Target.attachedToTarget".into());
            object.insert(
                "params".into(),
                json!({
                    "sessionId": session_id,
                    "targetInfo": self.frame_target_info(target),
                    "waitingForDebugger": false,
                }),
            );
            self.send(
                client,
                Message::Raw {
                    session_id: parent,
                    object,
                },
            );
        }
        Some(session_id)
    }

    /// The frames that are targets now against those last seen (Chromium's
    /// `FrameAutoAttacher` and the target handler's observers): a frame
    /// that isn't one any more ends its sessions; one that became one is
    /// told of, and given a session by each session of the target right
    /// above it that auto-attaches. A session whose frame's document went
    /// to another renderer goes on there, but what was on its way to the
    /// one before isn't answered.
    fn sync_frame_targets(&mut self, browser: &mut BrowserWindow) {
        let now: Vec<(TabId, browser::FrameTarget)> = browser
            .view()
            .tabs()
            .flat_map(|contents| {
                let tab = contents.tab();
                contents
                    .frame_targets()
                    .into_iter()
                    .map(move |target| (tab, target))
            })
            .collect();
        let is_now = |id: &str| now.iter().any(|(_, target)| target.id == id);
        let discovering = self.discovering();
        // Gone with its renderer: told first, as Chromium's agent host of
        // the frame tells of the crash as the process exits. Chromium's
        // stays a target, showing the frame's sad face; this one isn't one
        // any more, and ends as any other that is gone.
        let crashed: Vec<(String, browser::ChildProcessTerminationInfo)> = self
            .frame_targets
            .iter()
            .filter(|(_, target)| !is_now(&target.id))
            .filter_map(|(tab, target)| {
                let exit = browser
                    .view()
                    .contents(*tab)?
                    .frame_crashed_info(&target.id)?;
                Some((target.id.clone(), exit))
            })
            .collect();
        for client in &discovering {
            for (id, exit) in &crashed {
                if self
                    .clients
                    .get(client)
                    .is_some_and(|known| known.told_frames.contains(id))
                {
                    self.send(
                        *client,
                        Message::Event(Event {
                            session_id: None,
                            event: target_crashed(id.clone(), *exit),
                        }),
                    );
                }
            }
        }
        // Gone: its sessions, then the target.
        let ended: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, attached)| attached.frame.as_deref().is_some_and(|id| !is_now(id)))
            .map(|(id, _)| id.clone())
            .collect();
        for session in ended {
            let Some(was) = self.sessions.remove(&session) else {
                continue;
            };
            if let Some(contents) = browser.view_mut().contents_mut(was.tab) {
                contents.devtools_detach(&session);
            }
            self.fail_forwarded_of(&session);
            self.detached_from(was.client, &session, was.tab, was.frame, was.parent);
        }
        let gone: Vec<String> = self
            .frame_targets
            .iter()
            .filter(|(_, target)| !is_now(&target.id))
            .map(|(_, target)| target.id.clone())
            .collect();
        for client in &discovering {
            for id in &gone {
                if self
                    .clients
                    .get(client)
                    .is_some_and(|known| known.told_frames.contains(id))
                {
                    self.send(
                        *client,
                        Message::Event(Event {
                            session_id: None,
                            event: EventKind::TargetDestroyed {
                                target_id: id.clone(),
                            },
                        }),
                    );
                }
            }
        }
        // A session that goes on in its frame's next renderer.
        let moved: Vec<String> = self
            .forwarded
            .iter()
            .filter(|((session, _), forwarded)| {
                self.sessions
                    .get(session)
                    .is_some_and(|attached| attached.frame.is_some())
                    && browser
                        .view()
                        .contents(forwarded.tab)
                        .and_then(|contents| contents.devtools_session_renderer(session))
                        != Some(forwarded.renderer)
            })
            .map(|((session, _), _)| session.clone())
            .collect();
        for session in moved {
            self.fail_forwarded_of(&session);
        }
        // New: told, and attached by those that asked.
        let new: Vec<(TabId, browser::FrameTarget)> = now
            .iter()
            .filter(|(_, target)| {
                !self
                    .frame_targets
                    .iter()
                    .any(|(_, was)| was.id == target.id)
            })
            .cloned()
            .collect();
        self.frame_targets = now;
        self.browser_logs.retain(|(tab, target_id), _| {
            self.targets
                .get(tab)
                .is_some_and(|main_id| main_id == target_id)
                || self
                    .frame_targets
                    .iter()
                    .any(|(ftab, ft)| ftab == tab && ft.id == *target_id)
        });
        for (tab, target) in new {
            self.auto_attach_to(browser, tab, &target);
        }
        for client in discovering {
            let Some(told) = self.clients.get(&client).map(|c| c.told_frames.clone()) else {
                continue;
            };
            let mut all = Vec::new();
            for (_, target) in self.frame_targets.clone() {
                if !told.contains(&target.id) {
                    self.send(
                        client,
                        Message::Event(Event {
                            session_id: None,
                            event: EventKind::TargetCreated {
                                target_info: self.frame_target_info(&target),
                            },
                        }),
                    );
                }
                all.push(target.id);
            }
            if let Some(known) = self.clients.get_mut(&client) {
                known.told_frames = all;
            }
        }
    }

    /// The sessions that auto-attach and are of the target right above
    /// `target` each get a session of it.
    fn auto_attach_to(
        &mut self,
        browser: &mut BrowserWindow,
        tab: TabId,
        target: &browser::FrameTarget,
    ) {
        let mut parents: Vec<(String, ClientId)> = self
            .sessions
            .iter()
            .filter(|(_, attached)| {
                attached.auto_attach && attached.tab == tab && attached.frame == target.parent
            })
            .map(|(id, attached)| (id.clone(), attached.client))
            .collect();
        parents.sort();
        for (parent, client) in parents {
            let has = self.sessions.values().any(|attached| {
                attached.parent.as_deref() == Some(parent.as_str())
                    && attached.frame.as_deref() == Some(target.id.as_str())
            });
            if !has {
                self.attach_frame(browser, client, tab, target, Some(parent));
            }
        }
    }

    /// The commands of `session` on their way to a renderer that won't
    /// answer them fail, as a page's whose renderer was replaced do.
    fn fail_forwarded_of(&mut self, session: &str) {
        let keys: Vec<(String, i32)> = self
            .forwarded
            .keys()
            .filter(|(of, _)| of == session)
            .cloned()
            .collect();
        for key in keys {
            if let Some(forwarded) = self.forwarded.remove(&key) {
                forwarded
                    .reply
                    .answer(Err(Error::new(SERVER_ERROR, TARGET_CLOSED)));
            }
        }
    }

    /// `Target.setAutoAttach` on a session: noted, and the targets right
    /// below its own that are there already are attached at once
    /// (Chromium's `TargetAutoAttacher::UpdateAutoAttach`). Only flat
    /// sessions; `waitForDebuggerOnStart` isn't done, as for pages.
    fn set_auto_attach(
        &mut self,
        client: ClientId,
        command: &Command,
        params: &protocol::automation::SetAutoAttach,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        // The browser's own: nothing of it attaches by itself.
        let Some(session) = &command.session_id else {
            return Dispatched::Now(Ok(json!({})));
        };
        if params.auto_attach && params.flatten != Some(true) {
            return Dispatched::Now(Err(invalid("only flat sessions (flatten: true)")));
        }
        let Some(attached) = self
            .sessions
            .get_mut(session)
            .filter(|attached| attached.client == client)
        else {
            return Dispatched::Now(Err(no_session()));
        };
        attached.auto_attach = params.auto_attach;
        let tab = attached.tab;
        if params.auto_attach {
            self.sync_frame_targets(browser);
            let below: Vec<browser::FrameTarget> = self
                .frame_targets
                .iter()
                .filter(|(of, _)| *of == tab)
                .map(|(_, target)| target.clone())
                .collect();
            for target in below {
                self.auto_attach_to(browser, tab, &target);
            }
        }
        Dispatched::Now(Ok(json!({})))
    }

    /// A command of a frame's session (an `iframe` target's): the methods
    /// of the renderer's agents go to the frame's renderer; the browser's
    /// own, which are of a tab (its navigation, its input, its capture),
    /// aren't a frame's.
    fn dispatch_frame(
        &mut self,
        client: ClientId,
        command: &Command,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        match &command.method {
            Method::TargetSetAutoAttach(params) => {
                self.set_auto_attach(client, command, params, browser)
            }
            Method::Other { name, params } => self.forward(client, command, name, params, browser),
            // The renderer's agents answer these of a page's session too.
            method @ (Method::PageEnable | Method::PageSetLifecycleEventsEnabled(_)) => {
                self.forward(client, command, method.name(), &method.params(), browser)
            }
            // The page's sessions are told of its frames' dialogs
            // (Chromium's `PageHandler::AssureTopLevelActiveFrame`).
            Method::PageHandleJavaScriptDialog(_) => Dispatched::Now(Err(Error::new(
                SERVER_ERROR,
                "Command can only be executed on top-level targets",
            ))),
            method => Dispatched::Now(Err(Error::new(
                METHOD_NOT_FOUND,
                format!("'{}' wasn't found", method.name()),
            ))),
        }
    }

    /// The client has gone: its sessions with it, in the renderers too.
    pub fn disconnect(&mut self, client: ClientId, browser: &mut BrowserWindow) {
        self.clients.remove(&client);
        let mut gone = Vec::new();
        self.sessions.retain(|id, attached| {
            if attached.client != client {
                return true;
            }
            gone.push((id.clone(), attached.tab));
            false
        });
        for (id, tab) in &gone {
            if let Some(contents) = browser.view_mut().contents_mut(*tab) {
                contents.devtools_detach(id);
            }
        }
        for (_, tab) in gone {
            self.update_cache_disabled(browser, tab);
            self.update_handles_dialogs(browser, tab);
        }
        // Its commands' answers have no one to go to.
        let sessions = &self.sessions;
        for (_, forwarded) in self
            .forwarded
            .extract_if(|(session, _), _| !sessions.contains_key(session))
        {
            forwarded.reply.forget();
        }
    }

    /// Carries out what a remote debugging connection asks; input it hands
    /// back, as [`Self::command`] does.
    pub fn client_event(
        &mut self,
        event: ClientEvent,
        browser: &mut BrowserWindow,
    ) -> Option<(Input, Reply)> {
        match event {
            ClientEvent::Connect {
                outbox,
                page,
                accepted,
            } => accepted(self.connect(outbox, page.as_deref(), browser)),
            ClientEvent::Command(client, Ok(command)) => {
                return self.command_from(client, command, browser);
            }
            ClientEvent::Command(client, Err((id, error))) => self.refuse_from(client, id, error),
            ClientEvent::Disconnect(client) => self.disconnect(client, browser),
            ClientEvent::Json { request, answer } => answer(self.json(request, browser)),
        }
        None
    }

    /// Answers one of the HTTP endpoints.
    pub fn json(&mut self, request: JsonRequest, browser: &mut BrowserWindow) -> JsonAnswer {
        self.changes(browser);
        let answer = match request {
            JsonRequest::Version => JsonAnswer::Version {
                product: self.product(),
                user_agent: browser::user_agent(),
            },
            JsonRequest::List => JsonAnswer::Targets(
                browser
                    .view()
                    .tabs()
                    .map(|contents| self.target_info(contents))
                    .collect(),
            ),
            JsonRequest::New(url) => {
                // As Chrome's: what isn't a URL opens a blank page.
                let url = if Url::parse(&url).is_ok() {
                    url
                } else {
                    "about:blank".to_owned()
                };
                match browser.view_mut().open_tab(&url, false) {
                    Some(tab) => {
                        self.changes(browser);
                        match browser.view().contents(tab) {
                            Some(contents) => JsonAnswer::Target(self.target_info(contents)),
                            None => JsonAnswer::NoTarget,
                        }
                    }
                    None => JsonAnswer::Failed("Could not create new page".into()),
                }
            }
            JsonRequest::Activate(target) => match self.tab_of(&target) {
                Some(tab) if browser.view_mut().activate(tab) => JsonAnswer::Done,
                _ => JsonAnswer::NoTarget,
            },
            JsonRequest::Close(target) => match self.tab_of(&target) {
                Some(tab) if browser.view_mut().close(tab) => JsonAnswer::Done,
                _ => JsonAnswer::NoTarget,
            },
        };
        self.changes(browser);
        answer
    }

    /// `tab`'s target id, which is its main frame's id too.
    pub fn target_id(&self, tab: TabId) -> Option<String> {
        self.targets.get(&tab).cloned()
    }

    /// `tab`'s target id: the session sees every tab before a command or a
    /// message can name it ([`Self::changes`] comes first).
    fn target(&self, tab: TabId) -> String {
        #[expect(
            clippy::expect_used,
            reason = "changes() registers every live tab before commands or events query it"
        )]
        self.target_id(tab)
            .expect("every tab the session works on has been seen")
    }

    fn target_info(&self, contents: &WebContents) -> TargetInfo {
        TargetInfo {
            target_id: self.target(contents.tab()),
            kind: "page".into(),
            title: contents.title().to_owned(),
            // The address bar's (`RenderFrameDevToolsAgentHost::GetURL`).
            url: contents.visible_url().unwrap_or("about:blank").to_owned(),
            attached: self.attached(contents.tab()),
            can_access_opener: false,
            parent_frame_id: None,
        }
    }

    /// `Browser.getVersion`'s product: without the platform's window, as
    /// Chrome's headless mode tells (`HeadlessChrome/…`).
    fn product(&self) -> String {
        let product = if self.windowed {
            "machopo"
        } else {
            "Headlessmachopo"
        };
        format!("{product}/{}", crate::version_info::VERSION)
    }

    fn new_session_id(&mut self) -> String {
        format!("{:032X}", self.session_ids.get_next())
    }

    /// A session of `client` for `tab`, attached to its renderer too: the
    /// methods the browser doesn't have go there.
    fn attach(
        &mut self,
        browser: &mut BrowserWindow,
        client: ClientId,
        tab: TabId,
        session_id: String,
    ) {
        if let Some(contents) = browser.view_mut().contents_mut(tab) {
            contents.devtools_attach(&session_id);
        }
        self.sessions.insert(
            session_id,
            Attached {
                client,
                tab,
                frame: None,
                parent: None,
                auto_attach: false,
                page: false,
                dialog: None,
                lifecycle: false,
                network: false,
                cache_disabled: false,
                log: false,
            },
        );
    }

    /// `client`'s session `id`.
    fn session_of(&self, client: ClientId, id: &str) -> Option<&Attached> {
        self.sessions
            .get(id)
            .filter(|attached| attached.client == client)
    }

    /// The browser is the platform's window (`machopo
    /// --remote-debugging-pipe`, no `--headless`), which `Browser.getVersion`
    /// tells.
    pub fn in_platform_window(mut self) -> Self {
        self.windowed = true;
        self
    }

    /// `Browser.close` was answered.
    pub fn close_requested(&self) -> bool {
        self.close
    }

    /// Answers the driver's message that isn't a command with why (CDP's
    /// dispatcher does); one with no id to answer to is only logged, as
    /// Chromium does.
    pub fn refuse(&self, id: Option<i32>, error: Error) {
        if let Some(driver) = self.driver {
            self.refuse_from(driver, id, error);
        }
    }

    fn refuse_from(&self, client: ClientId, id: Option<i32>, error: Error) {
        let message = match id {
            Some(id) => Message::Response(Response {
                id,
                session_id: None,
                result: Err(error),
            }),
            // As Chrome: an error with no id.
            None => Message::error_without_id(error),
        };
        self.send(client, message);
    }

    fn send(&self, client: ClientId, message: Message) {
        if let Some(client) = self.clients.get(&client) {
            client.outbox.send(message);
        }
    }

    /// Where `client`'s `command` is answered; the command is `client`'s
    /// (`command_from` checked it is there).
    fn reply(&self, client: ClientId, command: &Command) -> Reply {
        #[expect(
            clippy::indexing_slicing,
            reason = "command_from checked that client is present in self.clients"
        )]
        let outbox = self.clients[&client].outbox.clone();
        // The client numbers its commands, as `CommandOf` has it.
        Reply(Responder::new(
            outbox,
            0,
            CommandOf {
                id: command.id,
                session_id: command.session_id.clone(),
            },
        ))
    }

    /// Carries out the driver's `command`: what it tells (a navigation it
    /// started) first, then its answer, now or later. Input it hands back,
    /// for the embedder to give the window and then answer.
    pub fn command(
        &mut self,
        command: Command,
        browser: &mut BrowserWindow,
    ) -> Option<(Input, Reply)> {
        #[expect(
            clippy::expect_used,
            reason = "command() is only called on sessions created in automation mode"
        )]
        let driver = self
            .driver
            .expect("only a session in automation mode has a driver");
        self.command_from(driver, command, browser)
    }

    fn command_from(
        &mut self,
        client: ClientId,
        mut command: Command,
        browser: &mut BrowserWindow,
    ) -> Option<(Input, Reply)> {
        let known = self.clients.get(&client)?;
        // On a tab's own connection, a command without a session is the
        // tab's.
        if command.session_id.is_none() {
            command.session_id.clone_from(&known.page_session);
        }
        // A tab the window made since (a person opened it) has a target id.
        self.changes(browser);
        let dispatched = self.dispatch(client, &command, browser);
        self.changes(browser);
        // A traversal within the document started no loader.
        self.starting.clear();
        match dispatched {
            Dispatched::Now(result) => {
                self.reply(client, &command).answer(result);
                None
            }
            Dispatched::Later => None,
            Dispatched::Input(input) => Some((input, self.reply(client, &command))),
        }
    }

    /// A message from `tab`'s renderer, once the view has had it: what it
    /// tells, and the answers it was waited for.
    pub fn on_renderer_message(
        &mut self,
        tab: TabId,
        msg: &RendererHostMsg,
        browser: &mut BrowserWindow,
    ) {
        // A link followed, `location`: a navigation the page started.
        self.changes(browser);
        match msg {
            RendererHostMsg::DidCommitNavigation { frame, url, .. } => {
                if let Some(devtools_frame) = browser
                    .view()
                    .contents(tab)
                    .and_then(|contents| contents.frame_tree().devtools_token_of_local(*frame))
                {
                    self.committed
                        .insert((tab, devtools_frame), url.as_str().to_owned());
                    self.browser_logs.remove(&(tab, devtools_frame.to_string()));
                }
            }
            RendererHostMsg::DidFinishLoad { navigation_id, .. } => {
                self.finish_tab_load(tab, *navigation_id);
            }
            RendererHostMsg::DidCommitSameDocumentNavigation {
                frame,
                url,
                navigation_id,
                ..
            } => {
                let Some((devtools_frame, kept_url)) =
                    browser.view().contents(tab).and_then(|contents| {
                        let tree = contents.frame_tree();
                        let node = tree.node_of_local(*frame)?;
                        let devtools = tree.devtools_token(node)?;
                        let kept = tree.url(node).map(str::to_owned);
                        Some((devtools, kept))
                    })
                else {
                    return;
                };
                // Oversized same-document URLs arrive as `BLOCKED_URL`; report
                // the URL the browser kept on the frame tree instead.
                let effective_url = if url.as_str() == protocol::BLOCKED_URL {
                    kept_url.unwrap_or_else(|| url.as_str().to_owned())
                } else {
                    url.as_str().to_owned()
                };
                let before = self
                    .committed
                    .insert((tab, devtools_frame), effective_url.clone())
                    .unwrap_or_default();
                // Whichever frame's (the browser's for a child frame too;
                // Chrome's renderer tells it).
                let frame_id = devtools_frame.to_string();
                let navigation_type = if navigation_id.is_some() {
                    // Back or forward between the document's entries.
                    "other"
                } else if without_fragment(&before) == without_fragment(&effective_url) {
                    "fragment"
                } else {
                    "historyApi"
                };
                self.to_pages(
                    tab,
                    |attached| attached.page,
                    EventKind::NavigatedWithinDocument {
                        frame_id,
                        url: effective_url,
                        navigation_type: navigation_type.into(),
                    },
                );
            }
            // The view has counted it.
            RendererHostMsg::InputEventAck { .. } => {
                if let Some(contents) = browser.view().contents(tab) {
                    self.input_waits_done(tab, contents);
                }
            }
            RendererHostMsg::VisualStateReady { request_id, .. } => {
                if let Some(capture) = self.page_captures.remove(request_id) {
                    copy_page(browser, capture);
                } else if let Some((_, reply)) = self.copies.remove(request_id) {
                    copy_output(browser, reply);
                } else if let Some((_, reply)) = self.scrolls.remove(request_id) {
                    reply.done();
                } else if let Some(pending) = self.webdriver_visuals.remove(request_id) {
                    self.send_webdriver_now(
                        browser,
                        pending.tab,
                        pending.frame,
                        pending.request,
                        pending.kind,
                        pending.reply,
                    );
                }
            }
            RendererHostMsg::DevToolsMessage { session, message } => {
                self.dispatch_to_client(tab, session, message);
            }
            // Nothing more will come from it: what waits for it fails.
            RendererHostMsg::RendererGone => self.renderer_gone(tab, browser),
            _ => {}
        }
    }

    /// An answer or event of `session` from `tab`'s renderer: to the
    /// session's client as it is, with the session's id (Chromium's
    /// `DevToolsSession::DispatchProtocolMessageToClient`). Only a renderer's
    /// own session's, as an object, and not past the limit (a renderer is
    /// not to be trusted: once it is a process of its own, one taken over
    /// could send anything); anything else is dropped.
    fn dispatch_to_client(&mut self, tab: TabId, session: &str, message: &str) {
        let Some(attached) = self
            .sessions
            .get(session)
            .filter(|attached| attached.tab == tab)
        else {
            tracing::warn!(session, "a DevTools message for another tab's session");
            return;
        };
        if message.len() > MAX_RENDERER_MESSAGE_SIZE {
            tracing::warn!(
                session,
                bytes = message.len(),
                "a DevTools message over the limit"
            );
            return;
        }
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(message) else {
            tracing::warn!(session, "a DevTools message that isn't a JSON object");
            return;
        };
        let client = attached.client;
        // An answer, passed on below: no longer waited for.
        if let Some(id) = object.get("id").and_then(Value::as_i64)
            && let Ok(id) = i32::try_from(id)
            && let Some(forwarded) = self.forwarded.remove(&(session.to_owned(), id))
        {
            forwarded.reply.forget();
        }
        self.send(
            client,
            Message::Raw {
                session_id: Some(session.to_owned()),
                object,
            },
        );
    }

    /// `tab`'s renderer has gone (it crashed, or `about:crash` ended it):
    /// what waits for it fails, as nothing more will come from it; but a
    /// `Page.navigate` and a `Machopo.waitForLoad` of the browser's
    /// navigation that goes on, to commit in a new renderer, wait still.
    fn renderer_gone(&mut self, tab: TabId, browser: &BrowserWindow) {
        let going_on = browser
            .view()
            .contents(tab)
            .map(WebContents::latest_navigation_id)
            .filter(|&id| {
                browser
                    .view()
                    .contents(tab)
                    .is_some_and(|contents| contents.is_navigating(id))
            });
        self.end_waits(tab, going_on, TARGET_CRASHED, "the tab's renderer has gone");
    }

    /// Fails every command waiting on `tab` (other than `keep_navigation` for
    /// `loads` and `navigates`). Forwarded DevTools commands fail with
    /// `forwarded_error`, and the rest with `other_error`.
    fn end_waits(
        &mut self,
        tab: TabId,
        keep_navigation: Option<u64>,
        forwarded_error: &str,
        other_error: &str,
    ) {
        let other = || Err(Error::new(SERVER_ERROR, other_error));
        self.sent.retain(|sent| sent.tab != tab);
        let (copies, kept) = std::mem::take(&mut self.copies)
            .into_iter()
            .partition(|(_, (of, _))| *of == tab);
        self.copies = kept;
        let (scrolls, kept) = std::mem::take(&mut self.scrolls)
            .into_iter()
            .partition(|(_, (of, _))| *of == tab);
        self.scrolls = kept;
        let (webdriver_visuals, kept): (HashMap<_, _>, _) =
            std::mem::take(&mut self.webdriver_visuals)
                .into_iter()
                .partition(|(_, pending)| pending.tab == tab);
        self.webdriver_visuals = kept;
        let webdriver_visuals = webdriver_visuals
            .into_iter()
            .map(|(id, pending)| (id, (pending.tab, pending.reply)))
            .collect();
        let (captures, kept): (HashMap<_, _>, _) = std::mem::take(&mut self.page_captures)
            .into_iter()
            .partition(|(_, capture)| capture.tab == tab);
        self.page_captures = kept;
        let captures = captures
            .into_iter()
            .map(|(id, capture)| (id, (capture.tab, capture.reply)))
            .collect();
        let (webdriver, kept) = std::mem::take(&mut self.webdriver)
            .into_iter()
            .partition(|(_, (of, _))| *of == tab);
        self.webdriver = kept;
        let (test_reports, kept) = std::mem::take(&mut self.test_reports)
            .into_iter()
            .partition(|(_, (of, _))| *of == tab);
        self.test_reports = kept;
        self.element_captures
            .retain(|id| self.webdriver.contains_key(id));
        let (forwarded, kept): (HashMap<_, _>, _) = std::mem::take(&mut self.forwarded)
            .into_iter()
            .partition(|(_, forwarded)| forwarded.tab == tab);
        self.forwarded = kept;
        for (_, forwarded) in forwarded {
            forwarded
                .reply
                .answer(Err(Error::new(SERVER_ERROR, forwarded_error)));
        }
        let gone_by_id: Vec<Reply> = [
            copies,
            captures,
            scrolls,
            webdriver_visuals,
            webdriver,
            test_reports,
        ]
        .into_iter()
        .flat_map(|map: HashMap<u64, (TabId, Reply)>| map.into_values())
        .map(|(_, reply)| reply)
        .collect();
        let (loads, kept) = std::mem::take(&mut self.loads)
            .into_iter()
            .partition(|(of, id, _)| *of == tab && Some(*id) != keep_navigation);
        self.loads = kept;
        let (navigates, kept) = std::mem::take(&mut self.navigates)
            .into_iter()
            .partition(|(of, id, _)| *of == tab && Some(*id) != keep_navigation);
        self.navigates = kept;
        let (handled, kept): (Vec<InputWait>, _) = std::mem::take(&mut self.input_handled)
            .into_iter()
            .partition(|wait| wait.tab == tab);
        self.input_handled = kept;
        self.loaded.remove(&tab);
        let waiting = gone_by_id
            .into_iter()
            .chain(loads.into_iter().map(|(_, _, reply): (_, _, Reply)| reply))
            .chain(
                navigates
                    .into_iter()
                    .map(|(_, _, reply): (_, _, Reply)| reply),
            )
            .chain(handled.into_iter().map(|wait| wait.reply));
        for reply in waiting {
            reply.answer(other());
        }
    }

    /// Answers `tab`'s input commands that `contents` has done with.
    fn input_waits_done(&mut self, tab: TabId, contents: &browser::WebContents) {
        let (done, waiting): (Vec<InputWait>, _) = std::mem::take(&mut self.input_handled)
            .into_iter()
            .partition(|wait| wait.tab == tab && wait.done(contents));
        self.input_handled = waiting;
        for wait in done {
            wait.reply.done();
        }
    }

    /// `Network`'s event `method`, `params`, to every session of `tab` that
    /// turned `Network` on, through its client.
    fn to_network(&self, tab: TabId, method: &str, params: Value) {
        let mut sessions: Vec<(&String, ClientId)> = self
            .sessions
            .iter()
            .filter(|(_, attached)| attached.tab == tab && attached.network)
            .map(|(id, attached)| (id, attached.client))
            .collect();
        sessions.sort();
        for (session_id, client) in sessions {
            let mut object = serde_json::Map::new();
            object.insert("method".into(), method.into());
            object.insert("params".into(), params.clone());
            self.send(
                client,
                Message::Raw {
                    session_id: Some(session_id.clone()),
                    object,
                },
            );
        }
    }

    /// Warns `command`'s session, if it turned `Log` on, that machopo can't do
    /// what it asked (`text`), as the renderer warns of what it refuses:
    /// DevTools' front end doesn't show the error it is answered.
    fn warn(&self, client: ClientId, command: &Command, text: &str) {
        let Some(session) = &command.session_id else {
            return;
        };
        if !self
            .sessions
            .get(session)
            .is_some_and(|attached| attached.client == client && attached.log)
        {
            return;
        }
        let mut object = serde_json::Map::new();
        object.insert("method".into(), "Log.entryAdded".into());
        object.insert(
            "params".into(),
            json!({
                "entry": {
                    "source": "other",
                    "level": "warning",
                    "text": text,
                    "timestamp": wall_time() * 1000.0,
                },
            }),
        );
        self.send(
            client,
            Message::Raw {
                session_id: Some(session.clone()),
                object,
            },
        );
    }

    fn send_browser_log_entry(&self, client: ClientId, session: &str, entry: &BrowserLogEntry) {
        let mut object = serde_json::Map::new();
        object.insert("method".into(), "Log.entryAdded".into());
        object.insert("params".into(), json!({ "entry": entry.to_entry_json() }));
        self.send(
            client,
            Message::Raw {
                session_id: Some(session.to_owned()),
                object,
            },
        );
    }

    /// Buffers a browser-emitted log entry for `(tab, target_id)` and delivers
    /// `Log.entryAdded` immediately to every session attached to that target
    /// with `Log.enable` turned on.
    fn emit_browser_log(
        &mut self,
        tab: TabId,
        target_id: String,
        main_frame_id: &str,
        entry: BrowserLogEntry,
    ) {
        let buffer = self
            .browser_logs
            .entry((tab, target_id.clone()))
            .or_default();
        while buffer.len() >= MAX_BROWSER_LOG_ENTRIES_PER_TARGET {
            buffer.pop_front();
        }
        buffer.push_back(entry.clone());

        let is_main_target = target_id == main_frame_id;
        let mut sessions: Vec<(String, ClientId)> = self
            .sessions
            .iter()
            .filter(|(_, attached)| {
                attached.tab == tab
                    && attached.log
                    && match attached.frame.as_deref() {
                        None => is_main_target,
                        Some(frame) => frame == target_id,
                    }
            })
            .map(|(id, attached)| (id.clone(), attached.client))
            .collect();
        sessions.sort();
        for (session_id, client) in sessions {
            self.send_browser_log_entry(client, &session_id, &entry);
        }
    }

    /// A navigation of `tab`'s reached a redirect or ended, on the UI
    /// thread before the tab follows it or commits: its request's
    /// `Network` events (Chromium's `NetworkHandler`). The renderer's
    /// messages come to `on_renderer_message`.
    pub fn on_contents_event(
        &mut self,
        tab: TabId,
        event: &ContentsEvent,
        browser: &mut BrowserWindow,
    ) {
        // Its start first.
        self.changes(browser);
        let main_frame_id = self.target(tab);
        match event {
            ContentsEvent::Renderer { .. }
            | ContentsEvent::BadMessage { .. }
            | ContentsEvent::FirstFrame(_)
            | ContentsEvent::FrameTokenChanged(_, _, _)
            | ContentsEvent::VisualStateReady { .. }
            | ContentsEvent::InputEventAck { .. }
            | ContentsEvent::IdleFrameReady { .. }
            | ContentsEvent::IdleFrameFailed
            | ContentsEvent::HitTestRegions(_)
            | ContentsEvent::Gpu(_)
            | ContentsEvent::AsksForWebGl { .. }
            | ContentsEvent::ReadClipboard { .. }
            | ContentsEvent::WriteClipboard { .. }
            | ContentsEvent::TextInputStateChanged(_)
            | ContentsEvent::FullscreenChanged(_)
            | ContentsEvent::StorageAccessPrompt { .. }
            | ContentsEvent::StorageAccessPromptDismissed
            | ContentsEvent::JavaScriptDialogChanged
            | ContentsEvent::ExternalProtocolLookedUp { .. }
            | ContentsEvent::ExternalProtocolStateChanged
            | ContentsEvent::LeftEmpty => {}
            // `about:memory` has what it is made of: ready to commit.
            ContentsEvent::MemoryDumped { navigation_id, .. } => {
                self.navigation_ready(tab, *navigation_id, None);
            }
            // Nothing says what the page shows: what waited for it fails,
            // as one whose renderer went.
            ContentsEvent::VisualStateFailed { request_id } => {
                let failed = || Err(Error::new(SERVER_ERROR, TARGET_CLOSED));
                if let Some(capture) = self.page_captures.remove(request_id) {
                    capture.reply.answer(failed());
                } else if let Some((_, reply)) = self.copies.remove(request_id) {
                    reply.answer(failed());
                } else if let Some((_, reply)) = self.scrolls.remove(request_id) {
                    reply.answer(failed());
                } else if let Some(pending) = self.webdriver_visuals.remove(request_id) {
                    pending.reply.answer(failed());
                }
            }
            ContentsEvent::TestReportDelivered { request_id, ok } => {
                if let Some((_, reply)) = self.test_reports.remove(request_id) {
                    if *ok {
                        reply.answer(Ok(json!({ "value": Value::Null })));
                    } else {
                        reply.answer(Err(Error::new(SERVER_ERROR, TARGET_CLOSED)));
                    }
                }
            }
            ContentsEvent::TakeFocus { .. } => {
                // Direct page key injection (`Input.dispatchKeyEvent` /
                // WebDriver `ElementSendKeys`) bypasses `BrowserView::key` and
                // cannot leave the address field once focus moves there, so
                // wrap sequential navigation back into the page (matching
                // Chromium's `Shell::TakeFocus`).
                if self.direct_key_tabs.contains(&tab) {
                    browser.view_mut().wrap_next_take_focus(tab);
                }
            }
            // The main frame's as the session sees its loader change
            // (`changes`), in order with what started it.
            ContentsEvent::NavigationStarted(started) if started.main_frame => {}
            ContentsEvent::NavigationStarted(started) => {
                let frame_id = started.frame.to_string();
                self.to_pages(
                    tab,
                    |attached| attached.page,
                    EventKind::FrameStartedNavigating {
                        frame_id: frame_id.clone(),
                        url: started.url.clone(),
                        loader_id: started.navigation_id.to_string(),
                        navigation_type: "differentDocument".into(),
                    },
                );
                if started.loads {
                    // As the renderer said who asked, if it did.
                    let initiator = started
                        .devtools_initiator
                        .as_deref()
                        .and_then(|initiator| serde_json::from_str::<Value>(initiator).ok())
                        .unwrap_or_else(|| json!({ "type": "other" }));
                    let request =
                        ResourceRequest::try_new(started.url.clone(), RequestDestination::Iframe)
                            .unwrap_or_else(|_| {
                                ResourceRequest::new(
                                    protocol::blocked_url(),
                                    RequestDestination::Iframe,
                                )
                            });
                    self.to_network(
                        tab,
                        "Network.requestWillBeSent",
                        json!({
                            "requestId": started.navigation_id.to_string(),
                            "loaderId": started.navigation_id.to_string(),
                            "documentURL": started.url,
                            "request": request_json(&request, 0),
                            "timestamp": TimeTicks::now().as_secs_f64(),
                            "wallTime": wall_time(),
                            "initiator": initiator,
                            "redirectHasExtraInfo": false,
                            "type": "Document",
                            "frameId": frame_id,
                            "hasUserGesture": false,
                        }),
                    );
                }
            }
            ContentsEvent::NavigationRedirected {
                devtools_frame,
                navigation_id,
                redirect,
                ..
            } => {
                let frame_id = devtools_frame.to_string();
                let request = {
                    let mut request = ResourceRequest::try_new(
                        redirect.new_url.clone(),
                        RequestDestination::Document,
                    )
                    .unwrap_or_else(|_| {
                        ResourceRequest::new(protocol::blocked_url(), RequestDestination::Document)
                    });
                    request.method.clone_from(&redirect.new_method);
                    request
                };
                self.to_network(
                    tab,
                    "Network.requestWillBeSent",
                    json!({
                        "requestId": navigation_id.to_string(),
                        "loaderId": navigation_id.to_string(),
                        "documentURL": redirect.new_url,
                        "request": request_json(&request, 0),
                        "timestamp": TimeTicks::now().as_secs_f64(),
                        "wallTime": wall_time(),
                        "initiator": { "type": "other" },
                        "redirectHasExtraInfo": false,
                        "redirectResponse": response_json(&redirect.response),
                        "type": "Document",
                        "frameId": frame_id,
                        "hasUserGesture": false,
                    }),
                );
            }
            ContentsEvent::NavigationResponseStarted {
                devtools_frame,
                navigation_id,
                head,
                ..
            } => {
                self.responded.insert((tab, *navigation_id));
                let frame_id = devtools_frame.to_string();
                let timestamp = head
                    .timing
                    .map_or_else(TimeTicks::now, |timing| timing.receive_headers_end);
                self.to_network(
                    tab,
                    "Network.responseReceived",
                    json!({
                        "requestId": navigation_id.to_string(),
                        "loaderId": navigation_id.to_string(),
                        "timestamp": timestamp.as_secs_f64(),
                        "type": "Document",
                        "response": response_json(head),
                        "hasExtraInfo": false,
                        "frameId": frame_id,
                    }),
                );
                // Its response came: ready to commit (204/205 abort instead and
                // finish via `ContentsEvent::NavigationAborted`).
                if frame_id == main_frame_id && !matches!(head.status, 204 | 205) {
                    self.navigation_ready(tab, *navigation_id, None);
                }
            }
            ContentsEvent::NavigationCompleted {
                devtools_frame,
                navigation_id,
                status:
                    CompletionStatus {
                        error: Some(error), ..
                    },
                ..
            } if !self.responded.remove(&(tab, *navigation_id)) => {
                let error_text = error.error_text();
                self.to_network(
                    tab,
                    "Network.loadingFailed",
                    loading_failed(*navigation_id, error),
                );
                // Its error page commits, if no response came.
                if devtools_frame.to_string() == main_frame_id {
                    self.navigation_ready(tab, *navigation_id, Some(error_text));
                }
            }
            // The browser refused a child frame's response it had (its
            // `X-Frame-Options`, `frame-ancestors`): it failed after its
            // `responseReceived`, as Chrome tells it. It stays among those
            // responded: its load, cancelled, calls back no more, but may
            // have ended before, its end still to come.
            ContentsEvent::NavigationRefused {
                navigation_id,
                error,
                ..
            } => {
                self.to_network(
                    tab,
                    "Network.loadingFailed",
                    loading_failed(*navigation_id, error),
                );
            }
            ContentsEvent::NavigationAborted {
                devtools_frame,
                navigation_id,
                ..
            } => {
                if devtools_frame.to_string() == main_frame_id {
                    self.navigation_ready(tab, *navigation_id, Some("net::ERR_ABORTED".to_owned()));
                    self.finish_tab_load(tab, *navigation_id);
                }
            }
            ContentsEvent::CspViolation { target, message } => {
                let target_id = target.to_string();
                let entry = BrowserLogEntry {
                    source: "security",
                    level: "error",
                    text: message.clone(),
                    timestamp: wall_time() * 1000.0,
                };
                self.emit_browser_log(tab, target_id, &main_frame_id, entry);
            }
            ContentsEvent::NavigationCompleted { navigation_id, .. } => {
                self.responded.remove(&(tab, *navigation_id));
            }
            ContentsEvent::NavigationBodyReadable { .. }
            | ContentsEvent::SharedWorkerScriptFetched { .. }
            | ContentsEvent::SharedWorkerScriptEnded { .. }
            | ContentsEvent::SharedWorkerScriptViolations { .. }
            | ContentsEvent::WriteClipboardText { .. }
            | ContentsEvent::ReadClipboardText(_)
            | ContentsEvent::ClipboardReadDismissed => {}
        }
    }

    /// `Page.navigate`'s result for `tab`'s navigation `loader`.
    fn navigate_result(&self, tab: TabId, loader: u64, error_text: Option<String>) -> Value {
        let result = NavigateResult {
            frame_id: self.target(tab),
            loader_id: loader.to_string(),
            error_text,
            is_download: false,
        };
        serde_json::to_value(result).unwrap_or_else(|_| json!({}))
    }

    /// `tab`'s navigation `navigation_id` finished loading (or aborted with
    /// HTTP 204/205 no-content): unblock any `Machopo.waitForLoad` waiters.
    fn finish_tab_load(&mut self, tab: TabId, navigation_id: u64) {
        let loaded = self.loaded.entry(tab).or_default();
        *loaded = (*loaded).max(navigation_id);
        let loaded = *loaded;
        let (done, waiting) = std::mem::take(&mut self.loads)
            .into_iter()
            .partition(|(of, id, _)| *of == tab && *id <= loaded);
        self.loads = waiting;
        for (_, _, reply) in done {
            reply.done();
        }
    }

    /// `tab`'s navigation `navigation_id` is about to commit (its document,
    /// or an error page for `error_text`): the `Page.navigate`s that
    /// started it are answered.
    fn navigation_ready(&mut self, tab: TabId, navigation_id: u64, error_text: Option<String>) {
        let (ready, waiting) = std::mem::take(&mut self.navigates)
            .into_iter()
            .partition(|(of, id, _)| *of == tab && *id == navigation_id);
        self.navigates = waiting;
        for (_, _, reply) in ready {
            reply.answer(Ok(self.navigate_result(
                tab,
                navigation_id,
                error_text.clone(),
            )));
        }
    }

    /// `event` to every session of `tab` that asked for it, through its
    /// client.
    fn to_pages(&self, tab: TabId, wants: impl Fn(&Attached) -> bool, event: EventKind) {
        let mut sessions: Vec<(&String, ClientId)> = self
            .sessions
            .iter()
            .filter(|(_, attached)| attached.tab == tab && wants(attached))
            .map(|(id, attached)| (id, attached.client))
            .collect();
        sessions.sort();
        for (session_id, client) in sessions {
            self.send(
                client,
                Message::Event(Event {
                    session_id: Some(session_id.clone()),
                    event: event.clone(),
                }),
            );
        }
    }

    /// Notes the target id of `contents`'s tab (`WebContents`'s, drawn when
    /// it was made). Ids stay after their tabs go: a late message may still
    /// name one.
    fn know_target(&mut self, contents: &WebContents) -> String {
        self.targets
            .entry(contents.tab())
            .or_insert_with(|| contents.devtools_frame_token().to_string())
            .clone()
    }

    /// The clients that asked for targets' events
    /// (`Target.setDiscoverTargets`), in the order they connected.
    fn discovering(&self) -> Vec<ClientId> {
        let mut clients: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.discover)
            .map(|(id, _)| *id)
            .collect();
        clients.sort();
        clients
    }

    /// Tells clients about tab creations, closures, crashes, and renderer
    /// swaps that occurred outside a direct command or renderer message.
    pub fn sync(&mut self, browser: &mut BrowserWindow) {
        self.changes(browser);
    }

    /// Tells what changed in the tabs since last told: tabs made, crashed
    /// (whatever ended the renderer: it crashed, `about:crash`) or closed,
    /// loaders started.
    fn changes(&mut self, browser: &mut BrowserWindow) {
        // First: script went on, or a navigation began, after its dialog
        // closed.
        self.tell_dialogs(browser);
        self.webdriver_answers(browser);
        self.sync_frame_targets(browser);
        let view = browser.view();
        let now: Vec<TabId> = view.tabs().map(WebContents::tab).collect();
        for contents in view.tabs() {
            self.know_target(contents);
        }
        let discovering = self.discovering();
        let mut newly_crashed = Vec::new();
        let mut live_tabs = Vec::new();
        for contents in view.tabs() {
            let tab = contents.tab();
            for client in &discovering {
                if self
                    .clients
                    .get(client)
                    .is_some_and(|known| !known.told.contains(&tab))
                {
                    self.send(
                        *client,
                        Message::Event(Event {
                            session_id: None,
                            event: EventKind::TargetCreated {
                                target_info: self.target_info(contents),
                            },
                        }),
                    );
                }
            }
            let crashed = contents.crashed_info();
            if let Some(exit) = crashed
                && !self.crashed.contains(&tab)
            {
                for client in &discovering {
                    self.send(
                        *client,
                        Message::Event(Event {
                            session_id: None,
                            event: target_crashed(self.target(tab), exit),
                        }),
                    );
                }
            }
            let unresponsive = view.unresponsive(tab);
            if unresponsive != self.unresponsive.get(&tab).copied() {
                let target_id = self.target(tab);
                let event = match unresponsive {
                    Some(reason) => {
                        self.unresponsive.insert(tab, reason);
                        EventKind::TargetUnresponsive {
                            target_id,
                            reason: reason.as_str().into(),
                        }
                    }
                    None => {
                        self.unresponsive.remove(&tab);
                        EventKind::TargetResponsive { target_id }
                    }
                };
                for client in &discovering {
                    self.send(
                        *client,
                        Message::Event(Event {
                            session_id: None,
                            event: event.clone(),
                        }),
                    );
                }
            }
            let crashed = crashed.is_some();
            if crashed != self.crashed.contains(&tab) {
                if crashed {
                    self.crashed.push(tab);
                    // Ended by the browser (`about:crash`): no
                    // `RendererGone` comes for it.
                    newly_crashed.push(tab);
                } else {
                    self.crashed.retain(|known| *known != tab);
                }
            }
            if !crashed {
                live_tabs.push(tab);
                // Input that went to a renderer the tab's has replaced is
                // no longer in flight, and no ack comes for it; a focus
                // traversal ends as the renderers say (or go).
                self.input_waits_done(tab, contents);
            }
            let loader = contents.latest_navigation_id();
            let known = self.loaders.insert(tab, loader);
            // Those a newer navigation replaced stopped loading.
            let (aborted, waiting) = std::mem::take(&mut self.navigates)
                .into_iter()
                .partition(|(of, id, _)| *of == tab && *id < loader);
            self.navigates = waiting;
            for (_, id, reply) in aborted {
                let error_text = Some("net::ERR_ABORTED".to_owned());
                reply.answer(Ok(self.navigate_result(tab, id, error_text)));
            }
            if known.is_some_and(|known| known != loader) {
                let navigation_type = self.starting.remove(&tab).unwrap_or("differentDocument");
                let url = contents
                    .latest_navigation_url()
                    .unwrap_or_default()
                    .to_owned();
                self.to_pages(
                    tab,
                    |attached| attached.page,
                    EventKind::FrameStartedNavigating {
                        frame_id: self.target(tab),
                        url: url.clone(),
                        loader_id: loader.to_string(),
                        navigation_type: navigation_type.into(),
                    },
                );
                // Its request (`NetworkHandler::NavigationRequestWillBeSent`);
                // the browser's own pages make none.
                if !url.starts_with("about:") {
                    let request =
                        ResourceRequest::try_new(url.clone(), RequestDestination::Document)
                            .unwrap_or_else(|_| {
                                ResourceRequest::new(
                                    protocol::blocked_url(),
                                    RequestDestination::Document,
                                )
                            });
                    self.to_network(
                        tab,
                        "Network.requestWillBeSent",
                        json!({
                            "requestId": loader.to_string(),
                            "loaderId": loader.to_string(),
                            "documentURL": url,
                            "request": request_json(&request, 0),
                            "timestamp": TimeTicks::now().as_secs_f64(),
                            "wallTime": wall_time(),
                            "initiator": { "type": "other" },
                            "redirectHasExtraInfo": false,
                            "type": "Document",
                            "frameId": self.target(tab),
                            "hasUserGesture": false,
                        }),
                    );
                }
            }
        }
        for tab in live_tabs {
            if let Some(contents) = browser.view_mut().contents_mut(tab) {
                self.forward_to_renderer(contents);
            }
        }
        for client in &discovering {
            let Some(known) = self.clients.get(client) else {
                continue;
            };
            let gone: Vec<TabId> = known
                .told
                .iter()
                .filter(|tab| !now.contains(tab))
                .copied()
                .collect();
            for tab in gone {
                self.send(
                    *client,
                    Message::Event(Event {
                        session_id: None,
                        event: EventKind::TargetDestroyed {
                            target_id: self.target(tab),
                        },
                    }),
                );
            }
        }
        for client in self.clients.values_mut() {
            client.told.clone_from(&now);
        }
        // Input that closed the tab (e.g. clicking a button that calls
        // `window.close()`) will never receive an `InputEventAck` from the
        // closed tab: settle `Machopo.waitForInputHandled` cleanly before
        // failing remaining waits with `TARGET_CLOSED`.
        let (done, waiting): (Vec<InputWait>, _) = std::mem::take(&mut self.input_handled)
            .into_iter()
            .partition(|wait| !now.contains(&wait.tab));
        self.input_handled = waiting;
        for wait in done {
            wait.reply.done();
        }
        for gone in self.tabs.clone().iter().filter(|tab| !now.contains(tab)) {
            self.end_waits(*gone, None, TARGET_CLOSED, TARGET_CLOSED);
            self.loaders.remove(gone);
            self.committed.retain(|(tab, _), _| tab != gone);
            self.browser_logs.retain(|(tab, _), _| tab != gone);
            self.responded.retain(|(tab, _)| tab != gone);
            self.crashed.retain(|known| known != gone);
            self.unresponsive.remove(gone);
            self.direct_key_tabs.remove(gone);
        }
        // A tab's own connection ends with the tab, as Chrome's does.
        let detached: Vec<ClientId> =
            self.sessions
                .iter()
                .filter(|(id, attached)| {
                    !now.contains(&attached.tab)
                        && self.clients.get(&attached.client).is_some_and(|client| {
                            client.page_session.as_deref() == Some(id.as_str())
                        })
                })
                .map(|(_, attached)| attached.client)
                .collect();
        for client in detached {
            self.send(
                client,
                Message::Event(Event {
                    session_id: None,
                    event: EventKind::InspectorDetached {
                        reason: "target_closed".into(),
                    },
                }),
            );
        }
        // A flat session's client hears of it on the browser's session.
        let flat: Vec<(ClientId, String, TabId)> =
            self.sessions
                .iter()
                .filter(|(id, attached)| {
                    !now.contains(&attached.tab)
                        && self.clients.get(&attached.client).is_some_and(|client| {
                            client.page_session.as_deref() != Some(id.as_str())
                        })
                })
                .map(|(id, attached)| (attached.client, id.clone(), attached.tab))
                .collect();
        for (client, session, tab) in flat {
            self.detached_from_target(client, &session, tab);
        }
        self.sessions
            .retain(|_, attached| now.contains(&attached.tab));
        self.sent.retain(|sent| now.contains(&sent.tab));
        self.tabs = now;
        for tab in newly_crashed {
            self.renderer_gone(tab, browser);
        }
    }

    /// What is on its way to a renderer `contents`' has replaced, as the tab
    /// has this one: a command
    /// that may run the page's script fails, the document it was for being
    /// no more ([`TARGET_CLOSED`]); the others go to this renderer, in the
    /// order they came (Chromium's `DevToolsSession::AttachToAgent`).
    fn forward_to_renderer(&mut self, contents: &mut WebContents) {
        let tab = contents.tab();
        let renderer = contents.renderer_id();
        let mut waiting: Vec<(u64, (String, i32))> = self
            .forwarded
            .iter()
            .filter(|(_, forwarded)| forwarded.tab == tab && forwarded.renderer != renderer)
            // A frame's session's are its frame's renderer's
            // (`sync_frame_targets`).
            .filter(|((session, _), _)| {
                self.sessions
                    .get(session)
                    .is_none_or(|attached| attached.frame.is_none())
            })
            .map(|(key, forwarded)| (forwarded.order, key.clone()))
            .collect();
        waiting.sort_unstable();
        for (_, key) in waiting {
            let Some(forwarded) = self.forwarded.get_mut(&key) else {
                continue;
            };
            if MAY_RUN_SCRIPT.contains(&forwarded.method.as_str()) {
                if let Some(forwarded) = self.forwarded.remove(&key) {
                    forwarded
                        .reply
                        .answer(Err(Error::new(SERVER_ERROR, TARGET_CLOSED)));
                }
                continue;
            }
            let sent =
                contents.devtools_message(&key.0, forwarded.message.clone(), forwarded.interrupt);
            if let Err(error) = sent {
                if let Some(forwarded) = self.forwarded.remove(&key) {
                    forwarded.reply.answer(Err(unsent(error)));
                }
                continue;
            }
            forwarded.renderer = renderer;
        }
    }

    /// The WebDriver command `id`, for `frame` of `contents`' tab, has gone
    /// to its renderer, and waits for its answer.
    fn sent_to(
        &mut self,
        contents: &WebContents,
        id: u64,
        frame: Option<String>,
        command: WebDriverCommand,
    ) {
        self.sent.push(SentToRenderer {
            tab: contents.tab(),
            id,
            frame,
            command,
        });
    }

    /// What the tabs have of WebDriver's commands since last asked: the
    /// answers (the contents takes each from the renderer of the frame it
    /// was for, and names frames as the driver does), the commands a
    /// frame's renderer will never answer, its documents having left it
    /// (sent again in the order they were first), and those that failed.
    fn webdriver_answers(&mut self, browser: &mut BrowserWindow) {
        let tabs: Vec<TabId> = browser.view().tabs().map(WebContents::tab).collect();
        for tab in tabs {
            let Some(contents) = browser.view_mut().contents_mut(tab) else {
                continue;
            };
            let replies = contents.take_webdriver_replies();
            let mut dropped = contents.take_webdriver_dropped();
            let failed = contents.take_webdriver_failed();
            for (request_id, result) in replies {
                self.webdriver_answered(tab, request_id, result, browser);
            }
            // The ids count up as the commands come.
            dropped.sort_unstable();
            for request_id in dropped {
                self.webdriver_dropped(tab, request_id, browser);
            }
            for (request_id, reason) in failed {
                self.webdriver_failed(request_id, webdriver_failure(reason));
            }
        }
    }

    /// The WebDriver command `request_id` fails with `error`: what waits for
    /// it is answered so.
    fn webdriver_failed(&mut self, request_id: u64, error: Error) {
        self.answered(request_id);
        self.element_captures.remove(&request_id);
        self.probes.remove(&request_id);
        self.scrolling.remove(&request_id);
        if let Some((_, reply)) = self.webdriver.remove(&request_id) {
            reply.answer(Err(error));
        }
    }

    /// The frame showing it is ahead of this request in Viz's queue.
    fn webdriver_answered(
        &mut self,
        tab: TabId,
        request_id: u64,
        result: Result<WebDriverValue, WebDriverError>,
        browser: &mut BrowserWindow,
    ) {
        // Switch To Frame's answer is the frame's id, null for the tab's
        // own window.
        let switched = self.sent.iter().any(|sent| {
            sent.id == request_id && matches!(sent.command, WebDriverCommand::SwitchToFrame { .. })
        });
        self.answered(request_id);
        let Some((_, reply)) = self.webdriver.remove(&request_id) else {
            return;
        };
        if self.element_captures.remove(&request_id) {
            // Where the element is: captured as the next frame
            // shows it, scrolled into view.
            let clip = match result.as_ref().map(rect_of) {
                Ok(Some(clip)) => clip,
                Ok(None) => {
                    return reply.answer(Err(Error::new(SERVER_ERROR, "no element rect")));
                }
                Err(e) => return reply.answer(Err(e.clone().into())),
            };
            self.capture_page(browser, tab, reply, Some(clip));
            return;
        }
        if self.probes.remove(&request_id) {
            let view = browser.view();
            // No element where there is no document to have one (none
            // yet, or its frame gone since): the page's place still.
            let found = result.unwrap_or(WebDriverValue::Null);
            return reply.answer(Ok({
                let properties = match &found {
                    WebDriverValue::Object(properties) => Some(properties),
                    _ => None,
                };
                let result = QueryResult {
                    element: properties.map(|properties| QueriedElement {
                        rect: rect_of(&found)
                            .and_then(|r| view.web_view_to_window(tab, r))
                            .map(rect),
                        text: properties
                            .iter()
                            .find_map(|(name, value)| match value {
                                WebDriverValue::String(text) if name == "text" => {
                                    Some(text.clone())
                                }
                                _ => None,
                            })
                            .unwrap_or_default(),
                    }),
                    page: view.web_view_bounds(tab).map(rect),
                    scale: view.scale(),
                };
                serde_json::to_value(result).unwrap_or_else(|_| json!({}))
            }));
        }
        // The visual state asked for after the scroll comes with the frame
        // that shows it, if there is one to draw.
        if self.scrolling.remove(&request_id) {
            if let Err(e) = result {
                return reply.answer(Err(e.into()));
            }
            let Some(contents) = browser.view_mut().contents_mut(tab) else {
                return reply.answer(Err(no_target()));
            };
            let state = self.visual_states.get_next();
            self.scrolls.insert(state, (tab, reply));
            contents.request_visual_state(state);
            return;
        }
        let window = self.target_id(tab).unwrap_or_default();
        reply.answer(
            result
                .map(|value| match value {
                    WebDriverValue::Frame(id) if switched => Value::String(id),
                    WebDriverValue::Window if switched => Value::Null,
                    value => value.to_json(&window),
                })
                .map(|value| json!({ "value": value }))
                .map_err(Error::from),
        );
    }

    /// A child frame's documents left the renderer `request_id` was sent
    /// to (the frame went to another renderer, or its renderer ended): as
    /// with a tab's renderer replaced, a command that may change the page
    /// fails rather than act on another document, and the others go to
    /// where the frame is now ("no such window" if it is nowhere).
    fn webdriver_dropped(&mut self, tab: TabId, request_id: u64, browser: &mut BrowserWindow) {
        let Some((frame, command)) = self
            .sent
            .iter()
            .find(|sent| sent.id == request_id)
            .map(|sent| (sent.frame.clone(), sent.command.clone()))
        else {
            return;
        };
        let failed = if changes_page(&command) {
            Err(Error::new(SERVER_ERROR, TARGET_CLOSED))
        } else {
            match browser.view_mut().contents_mut(tab) {
                Some(contents) => contents
                    .webdriver(request_id, frame.as_deref(), command)
                    .map_err(Error::from),
                None => Err(no_target()),
            }
        };
        if let Err(e) = failed {
            self.webdriver_failed(request_id, e);
        }
    }

    /// The renderer has answered: nothing to send again.
    fn answered(&mut self, id: u64) {
        self.sent.retain(|sent| sent.id != id);
    }

    fn attached(&self, tab: TabId) -> bool {
        self.sessions.values().any(|attached| attached.tab == tab)
    }

    /// The tab there is now whose target id is `target_id`.
    fn tab_of(&self, target_id: &str) -> Option<TabId> {
        self.tabs
            .iter()
            .copied()
            .find(|tab| self.targets.get(tab).is_some_and(|id| id == target_id))
    }

    /// The window's bounds (`Browser.Bounds`): where it is on the screen
    /// and its size, CSS px.
    fn bounds(browser: &BrowserWindow) -> Value {
        let view = browser.view();
        let (size, scale, origin) = (view.size(), view.scale(), view.origin());
        let window_state = if view.wants_window_fullscreen() {
            "fullscreen"
        } else {
            "normal"
        };
        json!({
            "left": clamp_round::<i32>(origin.x),
            "top": clamp_round::<i32>(origin.y),
            "width": clamp_round::<u32>(size.width as f32 / scale),
            "height": clamp_round::<u32>(size.height as f32 / scale),
            "windowState": window_state,
        })
    }

    fn dispatch(
        &mut self,
        client: ClientId,
        command: &Command,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        let not_found = || {
            Dispatched::Now(Err(Error::new(
                METHOD_NOT_FOUND,
                format!("'{}' wasn't found", command.method.name()),
            )))
        };
        if !self.automation && is_of_automation_alone(&command.method) {
            return not_found();
        }
        if command
            .session_id
            .as_ref()
            .and_then(|session| self.session_of(client, session))
            .is_some_and(|attached| attached.frame.is_some())
        {
            return self.dispatch_frame(client, command, browser);
        }
        // The browser's methods, which no session has.
        match &command.method {
            Method::BrowserGetVersion => {
                // Pages' user agent stays.
                return Dispatched::Now(Ok(json!({
                    "protocolVersion": "1.3",
                    "product": self.product(),
                    "revision": crate::version_info::revision(),
                    "userAgent": browser::user_agent(),
                    "jsVersion": "",
                })));
            }
            Method::SystemInfoGetInfo => {
                // Chrome's shape: the GPU in `gpu.devices`, what else it
                // knows of it in `gpu.auxAttributes` (machopo's adapter type,
                // `Cpu` when it draws on the CPU, and its backend), as Viz
                // last said.
                let (devices, aux) = match browser.gpu_info() {
                    Some(gpu) => (
                        json!([{
                            "vendorId": gpu.vendor_id,
                            "deviceId": gpu.device_id,
                            "vendorString": "",
                            "deviceString": gpu.device_string,
                            "driverVendor": gpu.driver_vendor,
                            "driverVersion": gpu.driver_version,
                        }]),
                        json!({
                            "adapterType": gpu.adapter_type,
                            "backend": gpu.backend,
                        }),
                    ),
                    None => (json!([]), json!({})),
                };
                return Dispatched::Now(Ok(json!({
                    "gpu": {
                        "devices": devices,
                        "auxAttributes": aux,
                        "featureStatus": {},
                        "driverBugWorkarounds": [],
                    },
                    "modelName": "",
                    "modelVersion": "",
                    "commandLine": "",
                })));
            }
            Method::SystemInfoGetProcessInfo => {
                // Chrome's `SystemInfoHandler::GetProcessInfo`: the
                // browser's process, the GPU process if Viz is one (Chrome's
                // `GPU`), then each live renderer process across every tab
                // (main frames and out-of-process subframes; a renderer
                // running in-process has none). No `cpuTime`: reading
                // another process's needs the platform's calls, which
                // machopo makes only in `ipc`.
                let hosts = browser.view().hosts();
                let mut renderers: Vec<u32> = browser
                    .view()
                    .tabs()
                    .flat_map(|contents| contents.renderer_pids(hosts))
                    .collect();
                renderers.sort_unstable();
                renderers.dedup();
                let infos: Vec<Value> = std::iter::once(json!({
                    "type": "browser",
                    "id": std::process::id(),
                }))
                .chain(
                    browser
                        .gpu_process_id()
                        .map(|pid| json!({ "type": "GPU", "id": pid })),
                )
                .chain(
                    renderers
                        .into_iter()
                        .map(|pid| json!({ "type": "renderer", "id": pid })),
                )
                .collect();
                return Dispatched::Now(Ok(json!({ "processInfo": infos })));
            }
            Method::MachopoGetRendererBudgets => {
                // What the browser keeps for each renderer against its
                // budgets (machopo's own: Chrome has no such budgets).
                let renderers: Vec<Value> = browser
                    .view()
                    .hosts()
                    .renderer_budgets()
                    .into_iter()
                    .map(|renderer| {
                        let budgets: Vec<Value> = renderer
                            .items
                            .iter()
                            .map(|item| {
                                json!({
                                    "name": item.item.name(),
                                    "used": item.used,
                                    "peak": item.peak,
                                    "limit": item.limit,
                                })
                            })
                            .collect();
                        let mut entry = json!({
                            "rendererId": renderer.renderer.number(),
                            "ended": renderer.ended,
                            "budgets": budgets,
                        });
                        if let (Some(pid), Some(map)) = (renderer.pid, entry.as_object_mut()) {
                            map.insert("pid".to_owned(), json!(pid));
                        }
                        entry
                    })
                    .collect();
                return Dispatched::Now(Ok(json!({ "renderers": renderers })));
            }
            Method::MachopoGetMemory => {
                let reply = self.reply(client, command);
                let asked = browser
                    .view()
                    .hosts()
                    .request_memory_dump(move |processes| {
                        let processes: Vec<Value> = processes.iter().map(memory_of).collect();
                        reply.answer(Ok(json!({ "processes": processes })));
                    });
                // The reply went with what was to be told.
                if let Err(error) = asked {
                    tracing::warn!(%error, "no thread to ask the processes what they have");
                }
                return Dispatched::Later;
            }
            Method::BrowserClose => {
                self.close = true;
                return Dispatched::Now(Ok(json!({})));
            }
            Method::BrowserGetWindowForTarget(params) => {
                if let Some(target) = &params.target_id
                    && self.tab_of(target).is_none()
                {
                    return Dispatched::Now(Err(no_target()));
                }
                return Dispatched::Now(Ok(json!({
                    "windowId": WINDOW_ID,
                    "bounds": Self::bounds(browser),
                })));
            }
            Method::BrowserSetWindowBounds(params) => {
                if params.window_id != WINDOW_ID {
                    return Dispatched::Now(Err(Error::new(
                        SERVER_ERROR,
                        "Browser window not found",
                    )));
                }
                let has_geometry = params.bounds.left.is_some()
                    || params.bounds.top.is_some()
                    || params.bounds.width.is_some()
                    || params.bounds.height.is_some();
                if params.bounds.window_state == Some(WindowState::Fullscreen) && has_geometry {
                    return Dispatched::Now(Err(invalid(
                        "The 'fullscreen' windowState cannot be combined with 'left', 'top', 'width' or 'height'",
                    )));
                }
                if params.bounds.window_state == Some(WindowState::Fullscreen) {
                    return Dispatched::Input(Input::SetBounds {
                        window_state: Some(WindowState::Fullscreen),
                        origin: None,
                        width: None,
                        height: None,
                    });
                }
                let view = browser.view();
                let is_fullscreen = view.wants_window_fullscreen();
                let window_state = match params.bounds.window_state {
                    Some(state) => Some(state),
                    None if is_fullscreen && has_geometry => Some(WindowState::Normal),
                    None => None,
                };
                if window_state.is_none() && !has_geometry {
                    return Dispatched::Now(Ok(json!({})));
                }
                let (base_origin, base_size) = if window_state == Some(WindowState::Normal) {
                    view.saved_normal_bounds().unwrap_or_else(|| {
                        let size = view.size();
                        let scale = view.scale();
                        (
                            view.origin(),
                            gfx::SizeF::new(size.width as f32 / scale, size.height as f32 / scale),
                        )
                    })
                } else {
                    let size = view.size();
                    let scale = view.scale();
                    (
                        view.origin(),
                        gfx::SizeF::new(size.width as f32 / scale, size.height as f32 / scale),
                    )
                };
                let origin =
                    (params.bounds.left.is_some() || params.bounds.top.is_some()).then(|| {
                        PointF::new(
                            params.bounds.left.map_or(base_origin.x, |x| x as f32),
                            params.bounds.top.map_or(base_origin.y, |y| y as f32),
                        )
                    });
                // Viz draws the window into one texture: no side past
                // `MAX_TEXTURE_SIZE` device pixels (Chrome takes any size).
                let largest =
                    (protocol::viz::MAX_TEXTURE_SIZE as f32 / browser.view().scale()).floor();
                let (width, height) =
                    if params.bounds.width.is_some() || params.bounds.height.is_some() {
                        (
                            Some(
                                params
                                    .bounds
                                    .width
                                    .map_or(base_size.width, |w| w as f32)
                                    .min(largest),
                            ),
                            Some(
                                params
                                    .bounds
                                    .height
                                    .map_or(base_size.height, |h| h as f32)
                                    .min(largest),
                            ),
                        )
                    } else {
                        (None, None)
                    };
                return Dispatched::Input(Input::SetBounds {
                    window_state,
                    origin,
                    width,
                    height,
                });
            }
            Method::TargetGetTargets => {
                let infos: Vec<TargetInfo> = browser
                    .view()
                    .tabs()
                    .map(|contents| self.target_info(contents))
                    .chain(
                        self.frame_targets
                            .iter()
                            .map(|(_, target)| self.frame_target_info(target)),
                    )
                    .collect();
                return Dispatched::Now(Ok(json!({ "targetInfos": infos })));
            }
            Method::TargetGetTargetInfo(params) => {
                let tab = match (&params.target_id, &command.session_id) {
                    (Some(target), _) => self.tab_of(target).ok_or_else(no_target),
                    (None, Some(session)) => self
                        .session_of(client, session)
                        .map(|attached| attached.tab)
                        .ok_or_else(no_session),
                    (None, None) => Err(no_target()),
                };
                let info = tab.and_then(|tab| {
                    let contents = browser.view().contents(tab).ok_or_else(no_target)?;
                    Ok(json!({ "targetInfo": self.target_info(contents) }))
                });
                return Dispatched::Now(info);
            }
            Method::TargetAttachToTarget(params) => {
                if !params.flatten {
                    return Dispatched::Now(Err(invalid("only flat sessions (flatten: true)")));
                }
                let Some(tab) = self.tab_of(&params.target_id) else {
                    // A frame that is a target of its own.
                    let frame = self
                        .frame_targets
                        .iter()
                        .find(|(_, target)| target.id == params.target_id)
                        .cloned();
                    let session = frame.and_then(|(tab, target)| {
                        self.attach_frame(browser, client, tab, &target, None)
                    });
                    return Dispatched::Now(match session {
                        Some(session_id) => Ok(json!({ "sessionId": session_id })),
                        None => Err(no_target()),
                    });
                };
                let session_id = self.new_session_id();
                self.attach(browser, client, tab, session_id.clone());
                return Dispatched::Now(Ok(json!({ "sessionId": session_id })));
            }
            Method::TargetSetDiscoverTargets(params) => {
                let Some(known) = self.clients.get_mut(&client) else {
                    return Dispatched::Now(Err(Error::new(SERVER_ERROR, "unknown client")));
                };
                // Turned on, it tells of the targets there are.
                if params.discover && !known.discover {
                    known.told.clear();
                }
                known.discover = params.discover;
                return Dispatched::Now(Ok(json!({})));
            }
            Method::TargetCreateTarget(params) => {
                if Url::parse(&params.url).is_err() {
                    return Dispatched::Now(Err(Error::new(SERVER_ERROR, "Invalid URL")));
                }
                return Dispatched::Now(
                    match browser.view_mut().open_tab(&params.url, params.background) {
                        Some(tab) => match browser.view().contents(tab) {
                            Some(contents) => Ok(json!({ "targetId": self.know_target(contents) })),
                            None => Err(no_target()),
                        },
                        None => Err(Error::new(SERVER_ERROR, "Failed to open a new tab")),
                    },
                );
            }
            Method::TargetSetAutoAttach(params) => {
                return self.set_auto_attach(client, command, params, browser);
            }
            Method::TargetDetachFromTarget(params) => {
                let session = match (&params.session_id, &params.target_id) {
                    (Some(session), _) => Some(session.clone()),
                    (None, Some(target)) => self.tab_of(target).and_then(|tab| {
                        self.sessions
                            .iter()
                            .find(|(_, attached)| attached.client == client && attached.tab == tab)
                            .map(|(id, _)| id.clone())
                    }),
                    (None, None) => None,
                };
                let Some((session, attached)) = session.and_then(|session| {
                    let attached = self.session_of(client, &session)?.tab;
                    Some((session, attached))
                }) else {
                    return Dispatched::Now(Err(Error::new(
                        SERVER_ERROR,
                        "No session with given id",
                    )));
                };
                self.detach(browser, client, &session, attached);
                return Dispatched::Now(Ok(json!({})));
            }
            Method::TargetCloseTarget(params) => {
                let closed = self
                    .tab_of(&params.target_id)
                    .is_some_and(|tab| browser.view_mut().close(tab));
                return Dispatched::Now(if closed {
                    Ok(json!({ "success": true }))
                } else {
                    Err(no_target())
                });
            }
            Method::TargetActivateTarget(params) => {
                let shown = self
                    .tab_of(&params.target_id)
                    .is_some_and(|tab| browser.view_mut().activate(tab));
                return Dispatched::Now(if shown {
                    Ok(json!({}))
                } else {
                    Err(no_target())
                });
            }
            _ => {}
        }
        if let Method::Other { name, params } = &command.method {
            // Cookies and the HTTP cache: the session's tab's profile's, or
            // (the browser's own session) the active tab's; all tabs share
            // them.
            let clearing_cache = name == "Network.clearBrowserCache";
            if clearing_cache || crate::automation_cookies::is_cookie_command(name) {
                let contents = match &command.session_id {
                    Some(session) => {
                        let Some(attached) = self.session_of(client, session) else {
                            return Dispatched::Now(Err(no_session()));
                        };
                        browser.view().contents(attached.tab)
                    }
                    None => Some(browser.view().web_contents()),
                };
                let Some(contents) = contents else {
                    return Dispatched::Now(Err(no_target()));
                };
                let reply = self.reply(client, command);
                if clearing_cache {
                    contents.network().clear_http_cache(move || reply.done());
                } else {
                    crate::automation_cookies::run(name, params, contents, reply);
                }
                return Dispatched::Later;
            }
            if let Some(answer) = network_answer(name, params) {
                if let Err(error) = &answer {
                    self.warn(client, command, &format!("{name}: {}", error.message));
                }
                return Dispatched::Now(answer);
            }
            // The browser's page events stop too; the renderer answers.
            if name == "Page.disable"
                && let Some(session) = &command.session_id
                && let Some(attached) = self
                    .sessions
                    .get_mut(session)
                    .filter(|attached| attached.client == client)
            {
                attached.page = false;
                attached.dialog = None;
                let tab = attached.tab;
                self.update_handles_dialogs(browser, tab);
            }
            // Noted for the navigations' requests, which the browser tells
            // of, and passed on: the renderer tells of the rest
            // (Chromium's `NetworkHandler` falls through).
            if matches!(name.as_str(), "Network.enable" | "Network.disable")
                && let Some(session) = &command.session_id
                && let Some(attached) = self
                    .sessions
                    .get_mut(session)
                    .filter(|attached| attached.client == client)
            {
                attached.network = name == "Network.enable";
                // Anew with the domain, as the renderer's agent keeps it
                // (Blink's `InspectorNetworkAgent::disable` clears it).
                attached.cache_disabled = false;
                let tab = attached.tab;
                self.update_cache_disabled(browser, tab);
            }
            // Noted for the navigations the browser starts, and passed on:
            // the renderer goes past the cache for the rest (and refuses it,
            // as noted here, while `Network` is off).
            if name == "Network.setCacheDisabled"
                && let Some(session) = &command.session_id
                && let Some(attached) = self
                    .sessions
                    .get_mut(session)
                    .filter(|attached| attached.client == client)
            {
                attached.cache_disabled = attached.network
                    && params.get("cacheDisabled").and_then(Value::as_bool) == Some(true);
                let tab = attached.tab;
                self.update_cache_disabled(browser, tab);
            }
            // Track `Log` domain state for browser-emitted entries (warnings
            // and `frame-ancestors` CSP violations) and forward to the renderer.
            if matches!(name.as_str(), "Log.enable" | "Log.disable" | "Log.clear")
                && let Some(session) = &command.session_id
                && let Some(attached) = self
                    .sessions
                    .get_mut(session)
                    .filter(|attached| attached.client == client)
            {
                let tab = attached.tab;
                let target_id = attached
                    .frame
                    .clone()
                    .or_else(|| self.targets.get(&tab).cloned());
                match name.as_str() {
                    "Log.enable" => {
                        let was_enabled = attached.log;
                        attached.log = true;
                        if !was_enabled
                            && let Some(target_id) = target_id
                            && let Some(buffered) = self.browser_logs.get(&(tab, target_id))
                        {
                            let entries: Vec<BrowserLogEntry> = buffered.iter().cloned().collect();
                            for entry in &entries {
                                self.send_browser_log_entry(client, session, entry);
                            }
                        }
                    }
                    "Log.disable" => {
                        attached.log = false;
                    }
                    "Log.clear" => {
                        if let Some(target_id) = target_id {
                            self.browser_logs.remove(&(tab, target_id));
                        }
                    }
                    _ => {}
                }
            }
            return self.forward(client, command, name, params, browser);
        }
        if let Some(webdriver) = webdriver_command(&command.method) {
            return self.dispatch_webdriver(client, command, webdriver, browser);
        }
        if command.method.name().starts_with("Machopo.") {
            return self.dispatch_machopo(client, command, browser);
        }
        if matches!(
            command.method,
            Method::PageCaptureScreenshot(_)
                | Method::PageNavigate(_)
                | Method::InputDispatchMouseEvent(_)
                | Method::InputDispatchKeyEvent(_)
        ) {
            return self.dispatch_page_later(client, command, browser);
        }
        // The renderer's `Page` agent sends the lifecycle events, as Blink's.
        if let Method::PageSetLifecycleEventsEnabled(params) = &command.method {
            if let Some(attached) = command
                .session_id
                .as_ref()
                .and_then(|session| self.sessions.get_mut(session))
                .filter(|attached| attached.client == client)
            {
                attached.lifecycle = params.enabled;
            }
            let params = json!({ "enabled": params.enabled });
            return self.forward(
                client,
                command,
                "Page.setLifecycleEventsEnabled",
                &params,
                browser,
            );
        }
        if matches!(command.method, Method::PageEnable) {
            // Noted, and passed on, as Chromium's handlers fall through: the
            // renderer's `Page` agent answers, and tells of its frames.
            if let Err(error) = self.dispatch_page(client, command, browser) {
                return Dispatched::Now(Err(error));
            }
            return self.forward(client, command, "Page.enable", &json!({}), browser);
        }
        Dispatched::Now(self.dispatch_page(client, command, browser))
    }

    /// A method the browser doesn't have, of a page's session: to the tab's
    /// renderer as it is (without the session's id), whose answer comes
    /// back as `RendererHostMsg::DevToolsMessage`. Without a session, no one
    /// has it.
    fn forward(
        &mut self,
        client: ClientId,
        command: &Command,
        name: &str,
        params: &Value,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        let Some(session) = &command.session_id else {
            return Dispatched::Now(Err(Error::new(
                METHOD_NOT_FOUND,
                format!("'{name}' wasn't found"),
            )));
        };
        let Some(tab) = self
            .session_of(client, session)
            .map(|attached| attached.tab)
        else {
            return Dispatched::Now(Err(no_session()));
        };
        let Some(contents) = browser.view_mut().contents_mut(tab) else {
            return Dispatched::Now(Err(no_target()));
        };
        // Chromium holds it till the tab is loaded again, then fails it so
        // (`RenderFrameDevToolsAgentHost::UpdateFrameAlive`): failed now,
        // no one waits that long.
        if contents.is_crashed() {
            return Dispatched::Now(Err(Error::new(SERVER_ERROR, TARGET_CRASHED)));
        }
        let message = json!({ "id": command.id, "method": name, "params": params }).to_string();
        let interrupt = INTERRUPTING.contains(&name);
        if let Err(error) = contents.devtools_message(session, message.clone(), interrupt) {
            return Dispatched::Now(Err(unsent(error)));
        }
        let forwarded = Forwarded {
            reply: self.reply(client, command),
            tab,
            // A frame's session's is its frame's renderer.
            renderer: contents
                .devtools_session_renderer(session)
                .unwrap_or_else(|| contents.renderer_id()),
            method: name.to_owned(),
            message,
            interrupt,
            order: self.forward_order.get_next(),
        };
        self.forwarded
            .insert((session.clone(), command.id), forwarded);
        Dispatched::Later
    }

    /// A page's that is answered later: once the frame showing the page is
    /// drawn, the renderer has handled the input, or the navigation is
    /// about to commit.
    fn dispatch_page_later(
        &mut self,
        client: ClientId,
        command: &Command,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        let Some(session) = &command.session_id else {
            return Dispatched::Now(Err(Error::new(
                METHOD_NOT_FOUND,
                format!("'{}' wasn't found", command.method.name()),
            )));
        };
        let Some(tab) = self
            .session_of(client, session)
            .map(|attached| attached.tab)
        else {
            return Dispatched::Now(Err(no_session()));
        };
        match &command.method {
            Method::PageCaptureScreenshot(params) => {
                if params
                    .format
                    .as_deref()
                    .is_some_and(|format| format != "png")
                {
                    return Dispatched::Now(Err(invalid("machopo captures only PNG")));
                }
                self.capture_page(browser, tab, self.reply(client, command), None);
                Dispatched::Later
            }
            Method::PageNavigate(params) => {
                if Url::parse(&params.url).is_err() {
                    return Dispatched::Now(Err(Error::new(
                        SERVER_ERROR,
                        "Cannot navigate to invalid URL",
                    )));
                }
                let Some((loader, loading)) =
                    browser.view_mut().update_contents(tab, |contents, hosts| {
                        contents.navigate(hosts, params.url.clone());
                        let loader = contents.latest_navigation_id();
                        (loader, contents.is_navigating(loader))
                    })
                else {
                    return Dispatched::Now(Err(no_target()));
                };
                // A page of the browser's own has committed already.
                if !loading {
                    return Dispatched::Now(Ok(self.navigate_result(tab, loader, None)));
                }
                self.navigates
                    .push((tab, loader, self.reply(client, command)));
                Dispatched::Later
            }
            Method::InputDispatchMouseEvent(_) | Method::InputDispatchKeyEvent(_) => {
                let event = match &command.method {
                    Method::InputDispatchMouseEvent(params) => mouse_event(params),
                    Method::InputDispatchKeyEvent(params) => key_event(params),
                    other => {
                        return Dispatched::Now(Err(Error::new(
                            METHOD_NOT_FOUND,
                            format!("unhandled input method: {}", other.name()),
                        )));
                    }
                };
                let event = match event {
                    Ok(event) => event,
                    Err(e) => return Dispatched::Now(Err(e)),
                };
                let Some(contents) = browser.view_mut().contents_mut(tab) else {
                    return Dispatched::Now(Err(no_target()));
                };
                if contents.is_crashed() {
                    return Dispatched::Now(Err(Error::new(
                        SERVER_ERROR,
                        "the tab's renderer has gone",
                    )));
                }
                if matches!(command.method, Method::InputDispatchKeyEvent(_)) {
                    self.direct_key_tabs.insert(tab);
                }
                contents.forward_input_event(event);
                if input_done(contents, false) {
                    return Dispatched::Now(Ok(json!({})));
                }
                let reply = self.reply(client, command);
                self.input_handled.push(InputWait {
                    tab,
                    focus: false,
                    reply,
                });
                Dispatched::Later
            }
            other => Dispatched::Now(Err(Error::new(
                METHOD_NOT_FOUND,
                format!("unhandled page method: {}", other.name()),
            ))),
        }
    }

    /// Captures `tab`'s page (the part `clip` of it) as the next frame
    /// that shows what it has done so far draws it, for `reply`; the tab
    /// must be shown.
    fn capture_page(
        &mut self,
        browser: &mut BrowserWindow,
        tab: TabId,
        reply: Reply,
        clip: Option<RectF>,
    ) {
        if browser.view().web_view_bounds(tab).is_none() {
            return reply.answer(Err(Error::new(SERVER_ERROR, "the tab isn't shown")));
        }
        let Some(contents) = browser.view_mut().contents_mut(tab) else {
            return reply.answer(Err(Error::new(SERVER_ERROR, "the tab isn't shown")));
        };
        let state = self.visual_states.get_next();
        contents.request_visual_state(state);
        self.page_captures
            .insert(state, PageCapture { tab, reply, clip });
    }

    /// The `Machopo` domain's: on the window and its tab shown.
    fn dispatch_machopo(
        &mut self,
        client: ClientId,
        command: &Command,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        let contents = browser.view().web_contents();
        let tab = contents.tab();
        match &command.method {
            Method::MachopoNavigateFromAddressBar(params) => {
                browser.view_mut().navigate(&params.url);
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoWaitForLoad => {
                // A page session's tab (machopodriver's window), else the one
                // shown (the scenario runner's).
                let tab = command
                    .session_id
                    .as_ref()
                    .and_then(|session| self.sessions.get(session))
                    .filter(|attached| attached.client == client)
                    .map_or(tab, |attached| attached.tab);
                let Some(latest) = browser
                    .view()
                    .contents(tab)
                    .map(WebContents::latest_navigation_id)
                else {
                    return Dispatched::Now(Err(no_target()));
                };
                if self
                    .loaded
                    .get(&tab)
                    .is_some_and(|loaded| *loaded >= latest)
                {
                    return Dispatched::Now(Ok(json!({})));
                }
                self.loads.push((tab, latest, self.reply(client, command)));
                Dispatched::Later
            }
            Method::MachopoDispatchWindowInput(params) => match window_input(params) {
                Ok(input) => {
                    if matches!(input, Input::Key { .. }) {
                        self.direct_key_tabs.remove(&tab);
                    }
                    Dispatched::Input(input)
                }
                Err(e) => Dispatched::Now(Err(e)),
            },
            Method::MachopoGetTitle => {
                Dispatched::Now(Ok(json!({ "title": browser.view().title() })))
            }
            Method::MachopoGetCursor => Dispatched::Now(Ok(
                json!({ "cursor": crate::browser_view::cursor_name(browser.view().cursor()) }),
            )),
            Method::MachopoGetDialog => {
                let dialog = shown_dialog(browser.view());
                Dispatched::Now(Ok(json!(DialogResult { dialog })))
            }
            Method::MachopoWaitForInputHandled => {
                if input_done(contents, true) {
                    return Dispatched::Now(Ok(json!({})));
                }
                let reply = self.reply(client, command);
                self.input_handled.push(InputWait {
                    tab,
                    focus: true,
                    reply,
                });
                Dispatched::Later
            }
            // An automated check's query and scroll: WebDriver's work in
            // the renderer the frame's document is in.
            Method::MachopoQueryElement(params) | Method::MachopoScrollIntoViewIfNeeded(params) => {
                let scroll = matches!(command.method, Method::MachopoScrollIntoViewIfNeeded(_));
                let selector = params.selector.clone();
                let request = if scroll {
                    WebDriverCommand::ScrollIntoViewIfNeeded { selector }
                } else {
                    WebDriverCommand::Probe { selector }
                };
                let kind = if scroll {
                    PendingWebDriverKind::Scroll
                } else {
                    PendingWebDriverKind::Probe
                };
                let reply = self.reply(client, command);
                self.send_or_wait_webdriver(
                    browser,
                    tab,
                    params.frame.clone(),
                    request,
                    kind,
                    reply,
                );
                Dispatched::Later
            }
            Method::MachopoCaptureWindow(params) if params.now => {
                copy_output(browser, self.reply(client, command));
                Dispatched::Later
            }
            Method::MachopoCaptureWindow(_) => {
                let state = self.visual_states.get_next();
                let reply = self.reply(client, command);
                let Some(contents) = browser.view_mut().contents_mut(tab) else {
                    return Dispatched::Now(Err(no_target()));
                };
                self.copies.insert(state, (tab, reply));
                contents.request_visual_state(state);
                Dispatched::Later
            }
            Method::MachopoSetBlockPopups(params) => {
                browser
                    .view_mut()
                    .set_block_popups_override(Some(params.enabled));
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoSetStorageAccessPrompts(params) => {
                browser
                    .view_mut()
                    .set_storage_access_prompts_override(Some(params.enabled));
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoSetJavaScriptDialogs(params) => {
                browser
                    .view_mut()
                    .set_javascript_dialogs_override(Some(params.enabled));
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoSetUiAnimations(params) => {
                browser.view_mut().set_animation_mode(if params.enabled {
                    ui::AnimationMode::Full
                } else {
                    ui::AnimationMode::Off
                });
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoRegisterApplication(params) => {
                let applications = self.applications.get_or_insert_with(|| {
                    let applications = PretendApplications::default();
                    let handler = ExternalProtocolHandler::new(Box::new(applications.clone()));
                    let view = browser.view_mut();
                    view.set_external_protocol_handler_override(handler);
                    applications
                });
                applications.register(params.scheme.clone(), params.name.clone());
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoGetLaunchedUrl => {
                let applications = self.applications.as_ref();
                let url = applications.and_then(PretendApplications::last_opened);
                Dispatched::Now(Ok(json!({ "url": url })))
            }
            Method::MachopoSetPermission(params) => {
                let target_tab = match &command.session_id {
                    Some(session) => {
                        let Some(attached) = self.session_of(client, session) else {
                            return Dispatched::Now(Err(no_session()));
                        };
                        attached.tab
                    }
                    None => tab,
                };
                if params.reset {
                    if let Some(target_contents) = browser.view().contents(target_tab) {
                        let settings = target_contents.content_settings();
                        settings.clear_storage_access_grants();
                        settings.clear_permission_overrides();
                    }
                    browser.view_mut().clear_all_storage_access();
                    browser.view().permission_changed(&PermissionChange::All);
                    return Dispatched::Now(Ok(json!({})));
                }
                let Some(name) = params.name.as_deref().and_then(PermissionName::parse) else {
                    return Dispatched::Now(Err(Error::new(
                        INVALID_PARAMS,
                        format!(
                            "no permission {:?} to set",
                            params.name.as_deref().unwrap_or_default()
                        ),
                    )));
                };
                let Some(state) = params.state.as_deref().and_then(PermissionState::parse) else {
                    return Dispatched::Now(Err(Error::new(
                        INVALID_PARAMS,
                        "state must be \"granted\", \"denied\", or \"prompt\"",
                    )));
                };
                if name != PermissionName::StorageAccess {
                    let Some(target_contents) = browser.view().contents(target_tab) else {
                        return Dispatched::Now(Err(no_target()));
                    };
                    match target_contents.frame_origin_for_webdriver(params.frame.as_deref()) {
                        Ok(Some(origin)) => {
                            if target_contents
                                .content_settings()
                                .override_permission(name, &origin, state)
                            {
                                browser
                                    .view()
                                    .permission_changed(&PermissionChange::Origin(name, origin));
                            }
                        }
                        Ok(None) => {}
                        Err(error) => return Dispatched::Now(Err(error.into())),
                    }
                    return Dispatched::Now(Ok(json!({})));
                }
                let decision = match state {
                    PermissionState::Granted => browser::StorageAccessDecision::Allow,
                    PermissionState::Denied => browser::StorageAccessDecision::Deny,
                    PermissionState::Prompt => browser::StorageAccessDecision::Prompt,
                };
                let pair = match (&params.embedded_site, &params.top_level_site) {
                    (Some(embedded_raw), Some(top_raw)) => {
                        let Ok(embedded_url) = url::Url::parse(embedded_raw) else {
                            return Dispatched::Now(Err(Error::new(
                                INVALID_PARAMS,
                                "embeddedSite must be an absolute URL",
                            )));
                        };
                        let Ok(top_url) = url::Url::parse(top_raw) else {
                            return Dispatched::Now(Err(Error::new(
                                INVALID_PARAMS,
                                "topLevelSite must be an absolute URL",
                            )));
                        };
                        let embedded = browser::Site::of_url(&embedded_url);
                        let top = browser::Site::of_url(&top_url);
                        if embedded.is_opaque() || top.is_opaque() {
                            return Dispatched::Now(Err(Error::new(
                                INVALID_PARAMS,
                                "embeddedSite and topLevelSite must not be opaque",
                            )));
                        }
                        Some((embedded, top))
                    }
                    (None, None) => {
                        let Some(target_contents) = browser.view().contents(target_tab) else {
                            return Dispatched::Now(Err(no_target()));
                        };
                        let frame_origin = match target_contents
                            .frame_origin_for_webdriver(params.frame.as_deref())
                        {
                            Ok(origin) => origin,
                            Err(err) => return Dispatched::Now(Err(err.into())),
                        };
                        match (frame_origin, target_contents.top_level_site()) {
                            (Some(origin), Some(top_site)) => {
                                let embedded = browser::Site::of(&origin);
                                // The top frame's is always granted. An
                                // iframe's of its site too, whatever is said
                                // here, but `query()` says what is.
                                if embedded.is_opaque() || params.frame.is_none() {
                                    None
                                } else {
                                    Some((embedded, top_site))
                                }
                            }
                            _ => None,
                        }
                    }
                    _ => {
                        return Dispatched::Now(Err(Error::new(
                            INVALID_PARAMS,
                            "embeddedSite and topLevelSite must both be provided or both omitted",
                        )));
                    }
                };
                if let Some((embedded, top_site)) = pair {
                    if let Some(target_contents) = browser.view().contents(target_tab) {
                        let _ = target_contents
                            .content_settings()
                            .set_storage_access(&embedded, &top_site, decision);
                    }
                    if decision != browser::StorageAccessDecision::Allow {
                        browser
                            .view_mut()
                            .revoke_storage_access_for_site(&embedded, &top_site);
                    }
                    browser
                        .view()
                        .permission_changed(&PermissionChange::StorageAccess {
                            embedded_site: embedded,
                            top_level_site: top_site,
                        });
                }
                Dispatched::Now(Ok(json!({})))
            }
            Method::MachopoGenerateTestReport(params) => {
                let target_tab = match &command.session_id {
                    Some(session) => {
                        let Some(attached) = self.session_of(client, session) else {
                            return Dispatched::Now(Err(no_session()));
                        };
                        attached.tab
                    }
                    None => {
                        return Dispatched::Now(Err(Error::new(
                            METHOD_NOT_FOUND,
                            format!("'{}' wasn't found", command.method.name()),
                        )));
                    }
                };
                let request_id = self.webdriver_ids.get_next();
                if let Err(err) = browser.view_mut().generate_test_report(
                    target_tab,
                    request_id,
                    params.frame.as_deref(),
                    params.message.clone(),
                    params.group.clone(),
                ) {
                    return Dispatched::Now(Err(err.into()));
                }
                self.test_reports
                    .insert(request_id, (target_tab, self.reply(client, command)));
                Dispatched::Later
            }
            other => Dispatched::Now(Err(Error::new(
                METHOD_NOT_FOUND,
                format!("not in Machopo domain: {}", other.name()),
            ))),
        }
    }

    /// A WebDriver method of the `Machopo` domain: to the session's tab's
    /// renderer, its references read here first.
    fn dispatch_webdriver(
        &mut self,
        client: ClientId,
        command: &Command,
        webdriver: Result<WebDriverRequest, WebDriverError>,
        browser: &mut BrowserWindow,
    ) -> Dispatched {
        // A page session's tab (machopodriver's window). Without one, the
        // tab shown, for the scenario runner's finding of a frame alone
        // (its queries are the `Machopo` domain's own): the rest are a
        // page's, that isn't there.
        let tab = match &command.session_id {
            Some(session) => {
                let Some(attached) = self.session_of(client, session) else {
                    return Dispatched::Now(Err(no_session()));
                };
                attached.tab
            }
            None if matches!(
                command.method,
                Method::MachopoFindElements(_) | Method::MachopoSwitchToFrame(_)
            ) =>
            {
                browser.view().web_contents().tab()
            }
            None => {
                return Dispatched::Now(Err(Error::new(
                    METHOD_NOT_FOUND,
                    format!("'{}' wasn't found", command.method.name()),
                )));
            }
        };
        if browser.view().contents(tab).is_none() {
            return Dispatched::Now(Err(no_target()));
        }
        let request = webdriver.and_then(|request| request.command(&self.target(tab)));
        let request = match request {
            Ok(request) => request,
            Err(e) => return Dispatched::Now(Err(e.into())),
        };
        let frame = webdriver_frame(&command.method);
        let element_capture = matches!(command.method, Method::MachopoCaptureElementScreenshot(_));
        let reply = self.reply(client, command);
        self.send_or_wait_webdriver(
            browser,
            tab,
            frame,
            request,
            PendingWebDriverKind::WebDriver { element_capture },
            reply,
        );
        Dispatched::Later
    }

    /// Dispatches `request` to `tab`'s `frame` immediately, or parks it behind
    /// `request_visual_state` when `frame` is a visible non-main local root
    /// whose viewport size and Viz hit-test regions settle asynchronously from
    /// its embedder's layout.
    fn send_or_wait_webdriver(
        &mut self,
        browser: &mut BrowserWindow,
        tab: TabId,
        frame: Option<String>,
        request: WebDriverCommand,
        kind: PendingWebDriverKind,
        reply: Reply,
    ) {
        let needs_visual = webdriver_needs_subframe_visual_state(&request)
            && browser.view().web_view_bounds(tab).is_some()
            && browser.view().contents(tab).is_some_and(|contents| {
                contents.is_visible()
                    && !contents.is_crashed()
                    && contents.is_subframe_local_root_for_webdriver(frame.as_deref())
            });
        if needs_visual && let Some(contents) = browser.view_mut().contents_mut(tab) {
            let state = self.visual_states.get_next();
            contents.request_visual_state(state);
            self.webdriver_visuals.insert(
                state,
                PendingWebDriverVisual {
                    tab,
                    frame,
                    request,
                    kind,
                    reply,
                },
            );
            return;
        }
        self.send_webdriver_now(browser, tab, frame, request, kind, reply);
    }

    fn send_webdriver_now(
        &mut self,
        browser: &mut BrowserWindow,
        tab: TabId,
        frame: Option<String>,
        request: WebDriverCommand,
        kind: PendingWebDriverKind,
        reply: Reply,
    ) {
        let Some(contents) = browser.view_mut().contents_mut(tab) else {
            return reply.answer(Err(no_target()));
        };
        let id = self.webdriver_ids.get_next();
        if let Err(e) = contents.webdriver(id, frame.as_deref(), request.clone()) {
            if matches!(kind, PendingWebDriverKind::Probe) {
                let view = browser.view();
                let nothing = QueryResult {
                    element: None,
                    page: view.web_view_bounds(tab).map(rect),
                    scale: view.scale(),
                };
                return reply.answer(Ok(
                    serde_json::to_value(nothing).unwrap_or_else(|_| json!({}))
                ));
            }
            return reply.answer(Err(e.into()));
        }
        match kind {
            PendingWebDriverKind::WebDriver { element_capture } => {
                if matches!(request, WebDriverCommand::ElementSendKeys { .. }) {
                    self.direct_key_tabs.insert(tab);
                }
                if element_capture {
                    self.element_captures.insert(id);
                }
            }
            PendingWebDriverKind::Probe => {
                self.probes.insert(id);
            }
            PendingWebDriverKind::Scroll => {
                self.scrolling.insert(id);
            }
        }
        self.webdriver.insert(id, (tab, reply));
        self.sent_to(contents, id, frame, request);
    }

    /// A page's: through its session.
    fn dispatch_page(
        &mut self,
        client: ClientId,
        command: &Command,
        browser: &mut BrowserWindow,
    ) -> Result<Value, Error> {
        let Some(session) = &command.session_id else {
            return Err(Error::new(
                METHOD_NOT_FOUND,
                format!("'{}' wasn't found", command.method.name()),
            ));
        };
        let attached = self
            .sessions
            .get_mut(session)
            .filter(|attached| attached.client == client)
            .ok_or_else(no_session)?;
        let tab = attached.tab;
        let view = browser.view_mut();
        match &command.method {
            Method::PageEnable => {
                attached.page = true;
                self.update_handles_dialogs(browser, tab);
                Ok(json!({}))
            }
            Method::PageHandleJavaScriptDialog(params) => {
                let dialog = attached.dialog.ok_or_else(no_dialog)?;
                let reply = if params.accept {
                    let text = params.prompt_text.as_deref().unwrap_or_default();
                    JavaScriptDialogReply::Accepted {
                        user_input: protocol::bounded_dialog_text(text),
                    }
                } else {
                    JavaScriptDialogReply::Canceled
                };
                let contents = view.contents_mut(tab).ok_or_else(no_target)?;
                contents.respond_javascript_dialog(dialog, reply);
                Ok(json!({}))
            }
            Method::PageReload(params) => {
                if params
                    .script_to_evaluate_on_load
                    .as_ref()
                    .is_some_and(|script| !script.is_empty())
                {
                    return Err(Error::new(
                        SERVER_ERROR,
                        "machopo can't evaluate a script on load",
                    ));
                }
                let current = view
                    .contents(tab)
                    .map(|contents| contents.latest_navigation_id().to_string());
                if let Some(loader) = &params.loader_id
                    && current.as_ref() != Some(loader)
                {
                    return Err(Error::new(SERVER_ERROR, "Not the current loader"));
                }
                self.starting.insert(tab, "reload");
                let reload = if params.ignore_cache == Some(true) {
                    WebContents::reload_bypassing_cache
                } else {
                    WebContents::reload
                };
                view.update_contents(tab, reload).ok_or_else(no_target)?;
                Ok(json!({}))
            }
            Method::PageGetNavigationHistory => {
                let contents = view.contents(tab).ok_or_else(no_target)?;
                let controller = contents.controller();
                let entries = controller
                    .entries()
                    .map(|entry| NavigationEntry {
                        id: entry.id(),
                        url: entry.url().to_owned(),
                        user_typed_url: entry.url().to_owned(),
                        title: entry.title().to_owned(),
                        transition_type: "typed".into(),
                    })
                    .collect();
                let history = NavigationHistory {
                    current_index: controller.current_index().unwrap_or(0) as u64,
                    entries,
                };
                Ok(serde_json::to_value(history).unwrap_or_else(|_| json!({})))
            }
            Method::PageNavigateToHistoryEntry(params) => {
                let contents = view.contents(tab).ok_or_else(no_target)?;
                let controller = contents.controller();
                let current = controller.current_index();
                let entry = controller
                    .entries()
                    .position(|entry| entry.id() == params.entry_id);
                let (Some(current), Some(entry)) = (current, entry) else {
                    return Err(Error::new(SERVER_ERROR, "No entry with passed id"));
                };
                self.starting.insert(tab, "historyDifferentDocument");
                #[expect(
                    clippy::cast_possible_wrap,
                    clippy::arithmetic_side_effects,
                    reason = "both index the history's entries, fewer than isize::MAX: the \
                              casts are exact and their difference fits"
                )]
                let offset = entry as isize - current as isize;
                view.update_contents(tab, |contents, hosts| contents.go_to_offset(hosts, offset))
                    .ok_or_else(no_target)?;
                Ok(json!({}))
            }
            other => Err(Error::new(
                METHOD_NOT_FOUND,
                format!("unhandled immediate page method: {}", other.name()),
            )),
        }
    }
}

/// A `Machopo` WebDriver method's parameters, before its arguments' references
/// are read with the tab's window handle.
enum WebDriverRequest {
    Script {
        body: String,
        args: Vec<Value>,
        is_async: bool,
    },
    Ready(WebDriverCommand),
}

impl WebDriverRequest {
    /// The renderer's command, the tab's window being `window`.
    fn command(self, window: &str) -> Result<WebDriverCommand, WebDriverError> {
        Ok(match self {
            WebDriverRequest::Script {
                body,
                args,
                is_async,
            } => WebDriverCommand::ExecuteScript {
                body,
                args: args
                    .iter()
                    .map(|arg| WebDriverValue::from_json(arg, window))
                    .collect::<Result<_, _>>()?,
                is_async,
            },
            WebDriverRequest::Ready(command) => command,
        })
    }
}

/// Whether `command` depends on a subframe local root's embedder-driven
/// viewport size or prepares coordinates for tab-level pointer input (which
/// needs Viz's aggregated hit-test regions).
fn webdriver_needs_subframe_visual_state(command: &WebDriverCommand) -> bool {
    matches!(
        command,
        WebDriverCommand::ElementClickPoint { .. }
            | WebDriverCommand::FrameViewport
            | WebDriverCommand::ElementScreenshotRect { .. }
            | WebDriverCommand::ElementSendKeys { .. }
            | WebDriverCommand::ElementClear { .. }
            | WebDriverCommand::ElementRect { .. }
            | WebDriverCommand::Probe { .. }
            | WebDriverCommand::ScrollIntoViewIfNeeded { .. }
    )
}

/// The frame a `Machopo` WebDriver method is for (the top-level one if none).
fn webdriver_frame(method: &Method) -> Option<String> {
    match method {
        Method::MachopoExecuteScript(params) => params.frame.clone(),
        Method::MachopoFindElements(params) => params.frame.clone(),
        Method::MachopoGetElementRect(params) | Method::MachopoGetElementTagName(params) => {
            params.frame.clone()
        }
        Method::MachopoGetElementAttribute(params) | Method::MachopoGetElementProperty(params) => {
            params.frame.clone()
        }
        Method::MachopoSwitchToFrame(params) => params.frame.clone(),
        Method::MachopoGetElementClickPoint(params) => params.frame.clone(),
        Method::MachopoCaptureElementScreenshot(params) => params.frame.clone(),
        Method::MachopoGetFrameViewport(params) => params.frame.clone(),
        Method::MachopoPrepareSendKeys(params) => params.frame.clone(),
        Method::MachopoClearElement(params) => params.frame.clone(),
        _ => None,
    }
}

/// The renderer's WebDriver work `method` asks for, if it is a `Machopo`
/// WebDriver method; an error for a strategy it can't find with, or a
/// frame picked two ways.
fn webdriver_command(method: &Method) -> Option<Result<WebDriverRequest, WebDriverError>> {
    let ready = |command| Some(Ok(WebDriverRequest::Ready(command)));
    match method {
        Method::MachopoExecuteScript(params) => Some(Ok(WebDriverRequest::Script {
            body: params.script.clone(),
            args: params.args.clone(),
            is_async: params.is_async,
        })),
        Method::MachopoFindElements(params) => Some(match Locator::from_name(&params.using) {
            Ok(Some(using)) => Ok(WebDriverRequest::Ready(WebDriverCommand::FindElements {
                using,
                value: params.value.clone(),
                from: params.element.clone(),
            })),
            Ok(None) => Err(WebDriverError::new(
                ErrorKind::UnsupportedOperation,
                format!("machopo doesn't find elements by {}", params.using),
            )),
            Err(e) => Err(e),
        }),
        Method::MachopoGetElementRect(params) => ready(WebDriverCommand::ElementRect {
            element: params.element.clone(),
        }),
        Method::MachopoGetElementTagName(params) => ready(WebDriverCommand::ElementTagName {
            element: params.element.clone(),
        }),
        Method::MachopoGetElementAttribute(params) => ready(WebDriverCommand::ElementAttribute {
            element: params.element.clone(),
            name: params.name.clone(),
        }),
        Method::MachopoGetElementProperty(params) => ready(WebDriverCommand::ElementProperty {
            element: params.element.clone(),
            name: params.name.clone(),
        }),
        Method::MachopoSwitchToFrame(params)
            if params.index.is_some() && params.element.is_some() =>
        {
            Some(Err(WebDriverError::new(
                ErrorKind::InvalidArgument,
                "a frame by its index or by its element, not both",
            )))
        }
        Method::MachopoSwitchToFrame(params) => ready(WebDriverCommand::SwitchToFrame {
            index: params.index,
            element: params.element.clone(),
        }),
        Method::MachopoGetElementClickPoint(params) => ready(WebDriverCommand::ElementClickPoint {
            element: params.element.clone(),
            in_view_center_only: params.in_view_center_only,
        }),
        Method::MachopoGetFrameViewport(_) => ready(WebDriverCommand::FrameViewport),
        Method::MachopoPrepareSendKeys(params) => ready(WebDriverCommand::ElementSendKeys {
            element: params.element.clone(),
            text: params.text.clone(),
        }),
        Method::MachopoClearElement(params) => ready(WebDriverCommand::ElementClear {
            element: params.element.clone(),
        }),
        Method::MachopoCaptureElementScreenshot(params) => {
            ready(WebDriverCommand::ElementScreenshotRect {
                element: params.element.clone(),
            })
        }
        _ => None,
    }
}

/// CDP's modifier bits as the renderer takes them.
fn modifiers(bits: u8) -> Modifiers {
    Modifiers {
        shift: bits & automation::SHIFT != 0,
        ctrl: bits & automation::CTRL != 0,
        alt: bits & automation::ALT != 0,
        meta: bits & automation::META != 0,
    }
}

/// `Input.dispatchKeyEvent`'s event as the renderer takes it: CDP's
/// `keyDown` is Chromium's `kRawKeyDown` and its `kChar` in one, which
/// the renderer's key is; a `rawKeyDown` types nothing.
fn key_event(params: &DispatchKeyEvent) -> Result<InputEvent, Error> {
    let down = match params.kind.as_str() {
        "keyDown" | "rawKeyDown" => true,
        "keyUp" => false,
        other => return Err(invalid(&format!("no key event of type {other:?}"))),
    };
    if params.location > 3 {
        return Err(invalid("a key's location is 0 to 3"));
    }
    let text = if params.kind == "keyDown" {
        params.text.clone()
    } else {
        String::new()
    };
    Ok(InputEvent::Key(KeyboardEvent {
        down,
        key: params.key.clone(),
        code: params.code.clone(),
        key_code: params.windows_virtual_key_code,
        text,
        location: params.location,
        repeat: params.auto_repeat,
        modifiers: modifiers(params.modifiers),
        clipboard_token: None,
        mac_shortcuts: cfg!(target_os = "macos"),
    }))
}

/// `Input.dispatchMouseEvent`'s event as the renderer takes it.
fn mouse_event(params: &DispatchMouseEvent) -> Result<InputEvent, Error> {
    let modifiers = modifiers(params.modifiers);
    let button = match params.button.as_deref() {
        None | Some("none") => None,
        Some("left") => Some(MouseButton::Left),
        Some("middle") => Some(MouseButton::Middle),
        Some("right") => Some(MouseButton::Right),
        Some(other) => return Err(invalid(&format!("machopo has no button {other:?}"))),
    };
    let (x, y, buttons, click_count) = (params.x, params.y, params.buttons, params.click_count);
    let pressed = |button: Option<MouseButton>| {
        button.ok_or_else(|| invalid("a press or a release needs its button"))
    };
    match params.kind.as_str() {
        "mouseMoved" if button.is_none() => Ok(InputEvent::MouseMove {
            x,
            y,
            buttons,
            modifiers,
        }),
        "mouseMoved" => Err(invalid(
            "machopo moves the pointer with no button: the ones down are `buttons`",
        )),
        "mousePressed" => Ok(InputEvent::MouseDown {
            x,
            y,
            button: pressed(button)?,
            buttons,
            modifiers,
            click_count,
        }),
        "mouseReleased" => Ok(InputEvent::MouseUp {
            x,
            y,
            button: pressed(button)?,
            buttons,
            modifiers,
            click_count,
        }),
        "mouseWheel" => Ok(InputEvent::MouseWheel {
            x,
            y,
            delta: ScrollDelta::Pixels {
                x: params.delta_x,
                y: params.delta_y,
            },
            phase: protocol::input::WheelPhase::None,
            buttons,
            modifiers,
        }),
        other => Err(invalid(&format!("no mouse event of type {other:?}"))),
    }
}

/// The rect a WebDriver value `{x, y, width, height}` is.
fn rect_of(value: &WebDriverValue) -> Option<RectF> {
    let WebDriverValue::Object(properties) = value else {
        return None;
    };
    let get = |key: &str| {
        properties.iter().find_map(|(name, value)| match value {
            WebDriverValue::Number(n) if name == key => Some(f32_from_f64(*n)),
            _ => None,
        })
    };
    Some(RectF::new(
        get("x")?,
        get("y")?,
        get("width")?,
        get("height")?,
    ))
}

/// Asks Viz for a copy of the next frame it draws, for `capture`: its
/// tab's view, or the part `clip` of it, in physical px, as a PNG in
/// base64. Cut out and encoded on the UI thread, as Firefox and WebKit do
/// theirs: a screenshot is the driver's alone, which waits for it.
fn copy_page(browser: &mut BrowserWindow, capture: PageCapture) {
    let PageCapture { tab, reply, clip } = capture;
    let view = browser.view();
    let Some(bounds) = view.web_view_bounds(tab) else {
        return reply.answer(Err(Error::new(SERVER_ERROR, "the tab isn't shown")));
    };
    let element = clip.is_some();
    let area = match clip {
        Some(clip) => clip.offset(bounds.x, bounds.y).intersect(&bounds),
        None => bounds,
    };
    let scale = view.scale();
    // Negative is 0, as before an edge was clamped to the frame.
    let edge = |v: f32| clamp_round::<u32>(v * scale);
    let (left, top, right, bottom) = (
        edge(area.x),
        edge(area.y),
        edge(area.right()),
        edge(area.bottom()),
    );
    let unable = move |message: &str| {
        if element {
            WebDriverError::new(ErrorKind::UnableToCaptureScreen, message).into()
        } else {
            Error::new(SERVER_ERROR, message)
        }
    };
    if area.is_empty() || right <= left || bottom <= top {
        return reply.answer(Err(unable("nothing of the page to capture")));
    }
    browser.request_copy_of_output(move |result: Option<CopyOutputResult>| {
        let Some(frame) = result else {
            return reply.answer(Err(unable(
                "this window can't read back what it draws, or not at this size",
            )));
        };
        let (right, bottom) = (right.min(frame.size.width), bottom.min(frame.size.height));
        if right <= left || bottom <= top {
            return reply.answer(Err(unable("the page is outside the frame drawn")));
        }
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "left < right and top < bottom (checked above); a row of the frame \
                      is in memory"
        )]
        let (size, stride, row_bytes) = (
            gfx::Size::new(right - left, bottom - top),
            frame.size.width as usize * 4,
            (right - left) as usize * 4,
        );
        let mut pixels = Vec::with_capacity(size.checked_byte_size().unwrap_or(0));
        for row in top..bottom {
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "row < bottom <= the frame's height and left < right <= its width: \
                          within its pixels"
            )]
            let start = row as usize * stride + left as usize * 4;
            if let Some(row_slice) = frame.pixels.get(start..).and_then(|s| s.get(..row_bytes)) {
                pixels.extend_from_slice(row_slice);
            }
        }
        let mut png = Vec::new();
        if let Err(e) = crate::headless::encode_png(&mut png, size, &pixels) {
            return reply.answer(Err(unable(&format!("encoding the PNG: {e}"))));
        }
        let data = base64::engine::general_purpose::STANDARD.encode(&png);
        reply.answer(Ok(if element {
            json!({ "value": data })
        } else {
            json!({ "data": data })
        }));
    });
}

/// Asks Viz for a copy of the next frame it draws, the whole window's, for
/// `reply` (`Machopo.captureWindow`'s result, encoded on the UI thread).
fn copy_output(browser: &mut BrowserWindow, reply: Reply) {
    browser.request_copy_of_output(move |result: Option<CopyOutputResult>| {
        reply.answer(match result {
            Some(frame) => serde_json::to_value(CaptureResult {
                width: frame.size.width,
                height: frame.size.height,
                data: base64::engine::general_purpose::STANDARD.encode(&frame.pixels),
            })
            .map_err(|err| Error::new(SERVER_ERROR, err.to_string())),
            None => Err(Error::new(
                SERVER_ERROR,
                "this window can't read back what it draws, or not at this size",
            )),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An outbox that keeps what it is given, or refuses it.
    fn keeping_outbox(accepts: bool) -> (Outbox, Arc<std::sync::Mutex<Vec<Message>>>) {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = Arc::clone(&sent);
        let outbox = Outbox::new(move |message| {
            kept.lock().unwrap().push(message);
            accepts
        });
        (outbox, sent)
    }

    fn reply_to(outbox: &Outbox, id: i32) -> Reply {
        Reply(Responder::new(
            outbox.clone(),
            0,
            CommandOf {
                id,
                session_id: Some("s".to_owned()),
            },
        ))
    }

    fn results(sent: &std::sync::Mutex<Vec<Message>>) -> Vec<(i32, Result<Value, String>)> {
        sent.lock()
            .unwrap()
            .drain(..)
            .map(|message| match message {
                Message::Response(Response {
                    id,
                    session_id,
                    result,
                }) => {
                    assert_eq!(session_id.as_deref(), Some("s"));
                    (id, result.map_err(|error| error.message))
                }
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// In a window a person uses, a client may ask what the processes use
    /// memory for, and nothing else of the `Machopo` domain.
    #[test]
    fn a_persons_window_is_asked_for_its_memory_alone() {
        assert!(!is_of_automation_alone(&Method::MachopoGetMemory));
        assert!(!is_of_automation_alone(&Method::BrowserGetVersion));
        assert!(is_of_automation_alone(&Method::MachopoGetRendererBudgets));
    }

    /// A command's answer goes to its client, in its session; one let go
    /// of unanswered answers with an error, so the client doesn't wait;
    /// one forgotten (no one waits) tells nothing; an outbox that refuses
    /// it is not a failure to tell of.
    #[test]
    fn a_commands_reply_answers_it_once() {
        let (outbox, sent) = keeping_outbox(true);
        reply_to(&outbox, 1).answer(Ok(json!({"x": 1})));
        reply_to(&outbox, 2).done();
        drop(reply_to(&outbox, 3));
        reply_to(&outbox, 4).forget();
        assert_eq!(
            results(&sent),
            [
                (1, Ok(json!({"x": 1}))),
                (2, Ok(json!({}))),
                (
                    3,
                    Err("the browser let the command go unanswered".to_owned())
                ),
            ]
        );
        let (refusing, sent) = keeping_outbox(false);
        reply_to(&refusing, 5).done();
        assert_eq!(results(&sent), [(5, Ok(json!({})))]);
    }

    /// What a client is told of a command the browser couldn't send to
    /// its renderer, or that the renderer didn't answer: Chromium's
    /// error for a target gone where it has one.
    #[test]
    fn a_command_the_renderer_doesnt_answer_fails_so() {
        let message = |error: Error| (error.code, error.message);
        assert_eq!(
            message(unsent(SendError::Gone)),
            (SERVER_ERROR, TARGET_CLOSED.to_owned())
        );
        assert_eq!(
            message(unsent(SendError::Refused)),
            (
                SERVER_ERROR,
                "the command is longer than a message may be".to_owned()
            )
        );
        assert_eq!(
            [
                RequestFailure::NotSent,
                RequestFailure::Gone,
                RequestFailure::Dropped,
                RequestFailure::ReplyRefused,
            ]
            .map(|reason| message(webdriver_failure(reason)).1),
            [
                "the command is longer than a message may be",
                "the frame's renderer has gone",
                TARGET_CLOSED,
                "the answer is longer than a message may be",
            ]
        );
    }

    #[test]
    fn a_windows_exit_code_is_told_as_chromium_does() {
        assert_eq!(windows_exit_status(0), "normal");
        assert_eq!(windows_exit_status(1), "killed");
        assert_eq!(windows_exit_status(0xC000_013A), "killed");
        assert_eq!(windows_exit_status(7012), "oom");
        assert_eq!(windows_exit_status(0xC000_0428), "integrity failure");
        // A renderer that ended itself for what the browser didn't read:
        // abnormal, as on POSIX, and not a crash.
        assert_eq!(
            windows_exit_status(u32::from(browser::QUEUE_FULL_EXIT)),
            "abnormal"
        );
        // Not one Chromium names: abort's, an access violation, and an
        // exit of the process's own.
        for code in [0xC000_0409, 0xC000_0005, 3] {
            assert_eq!(windows_exit_status(code), "crashed", "{code:#x}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_posix_exit_is_told_as_chromium_does() {
        use std::os::unix::process::ExitStatusExt as _;
        let ended = |raw: i32| {
            termination_status(&browser::ChildProcessTerminationInfo {
                status: Some(std::process::ExitStatus::from_raw(raw)),
                ..Default::default()
            })
        };
        // A wait status: a signal in the low bits (and the core dump's
        // flag), an exit code in the second byte.
        assert_eq!(ended(9), ("killed", 9));
        assert_eq!(ended(15), ("killed", 15));
        assert_eq!(ended(6), ("crashed", 6));
        assert_eq!(ended(11 | 0x80), ("crashed", 0x8B));
        assert_eq!(ended(0), ("normal", 0));
        assert_eq!(ended(3 << 8), ("abnormal", 0x300));
        let out_of_memory = i32::from(dom_js::OUT_OF_MEMORY_EXIT) << 8;
        assert_eq!(ended(out_of_memory), ("oom", i64::from(out_of_memory)));
        // Over the sandbox's limit, whatever it then ended of.
        let over_its_limit = browser::ChildProcessTerminationInfo {
            status: Some(std::process::ExitStatus::from_raw(9)),
            out_of_memory: true,
            ..Default::default()
        };
        assert_eq!(termination_status(&over_its_limit), ("oom", 9));
    }

    #[test]
    fn a_renderer_ended_for_a_bad_message_says_why() {
        let killed = browser::ChildProcessTerminationInfo {
            bad_message: Some(browser::BadMessageReason::UnknownLoader),
            ..Default::default()
        };
        let EventKind::TargetCrashed {
            status,
            error_code,
            bad_message,
            ..
        } = target_crashed("T".into(), killed)
        else {
            unreachable!()
        };
        // Threads of this process: no process to read, and killed.
        assert_eq!((status.as_str(), error_code), ("killed", 0));
        assert_eq!(bad_message.as_deref(), Some("UnknownLoader"));
        // A process that ended on its own as its channel closed, before the
        // kill: killed all the same.
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;
            let first = browser::ChildProcessTerminationInfo {
                status: Some(std::process::ExitStatus::from_raw(0)),
                bad_message: Some(browser::BadMessageReason::Channel),
                ..Default::default()
            };
            assert_eq!(termination_status(&first), ("killed", 0));
            let after = browser::ChildProcessTerminationInfo {
                status: Some(std::process::ExitStatus::from_raw(9)),
                ..first
            };
            assert_eq!(termination_status(&after), ("killed", 9));
        }
        let crashed = target_crashed("T".into(), Default::default());
        assert!(matches!(
            crashed,
            EventKind::TargetCrashed { status, bad_message: None, queue_full: false, .. }
                if status == "crashed"
        ));
    }

    #[test]
    fn a_renderer_ended_for_a_queue_past_its_limit_says_so() {
        let said = |exit| {
            let EventKind::TargetCrashed {
                status,
                error_code,
                bad_message,
                queue_full,
                ..
            } = target_crashed("T".into(), exit)
            else {
                unreachable!()
            };
            assert_eq!(bad_message, None, "not a bad message");
            (status, error_code, queue_full)
        };
        // The browser's queue to it: killed, however it then ended.
        let killed = browser::ChildProcessTerminationInfo {
            queue_full: true,
            ..Default::default()
        };
        assert_eq!(said(killed), ("killed".into(), 0, true));
        // Its own to the browser: it ended itself, abnormally everywhere.
        let code = browser::QUEUE_FULL_EXIT;
        #[cfg(unix)]
        let exited = {
            use std::os::unix::process::ExitStatusExt as _;
            std::process::ExitStatus::from_raw(i32::from(code) << 8)
        };
        #[cfg(windows)]
        let exited = {
            use std::os::windows::process::ExitStatusExt as _;
            std::process::ExitStatus::from_raw(u32::from(code))
        };
        let ended_itself = browser::ChildProcessTerminationInfo {
            status: Some(exited),
            ..Default::default()
        };
        assert_eq!(
            said(ended_itself),
            ("abnormal".into(), error_code(exited), true)
        );
        // A code of its own among a renderer process's.
        let others = [
            0,
            crate::NO_CHANNEL_EXIT,
            3,
            4,
            crate::renderer_sandbox::NO_SANDBOX_EXIT,
            dom_js::OUT_OF_MEMORY_EXIT,
        ];
        assert!(!others.contains(&code));
    }
}
