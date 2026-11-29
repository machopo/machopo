//! DevTools' sessions of the page (Blink's `DevToolsAgent` and
//! `DevToolsSession`): the browser attaches one for each of its own, hands
//! it the commands it doesn't answer itself, and passes its answers and
//! events on. The renderer's `Page`, `Network` and `Log` agents answer what
//! they have (`page_agent`, `network_agent`, `log_agent`); the engine's
//! inspector answers the rest (V8's: `Runtime`, `Debugger`...), what it
//! hasn't that it isn't there.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use std::cell::RefCell;
use std::collections::HashMap;

use dom_api::{DevToolsQueued, EngineSettings, ScriptEngine};
use protocol::control_channel::BrowserSender;
use protocol::renderer::{DevToolsSessionState, RendererHostMsg, RendererMsg};
use url::Url;

use super::RenderThread;
use super::page_agent::FrameInfo;
use crate::frame_view::Frame;
use crate::task_queue::{MainThreadScheduler, MainThreadTask, TaskQueue, TaskQueues};

/// JSON-RPC's "method not found", as CDP answers a method no one has.
const METHOD_NOT_FOUND: i64 = -32601;

impl RenderThread {
    /// What the browser asked of DevTools' sessions, a task of the
    /// scheduler's that script paused or interrupted didn't take already.
    pub(super) fn run_devtools_task(&mut self, queued: DevToolsQueued) {
        match queued {
            DevToolsQueued::Attach { session, state } => self.devtools_attach(session, state),
            DevToolsQueued::Detach(session) => self.devtools_detach(&session),
            DevToolsQueued::Message { session, message } => {
                self.devtools_message(&session, &message);
            }
            // The browser's queue has the shutdown; a frame to draw is said
            // only to script paused.
            DevToolsQueued::Quit | DevToolsQueued::Render => {}
        }
    }

    /// `session` attached; with `state`, it goes on where it was in the
    /// tab's renderer before (Blink's `DevToolsSession` reattaching), each
    /// agent as that one told it: `DOM` before the two that need it.
    pub(super) fn devtools_attach(&mut self, session: String, state: Option<DevToolsSessionState>) {
        if let (Some(engine), Some(root)) = (&mut self.engine, self.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            let engine_state = state.as_ref().and_then(|state| state.engine.as_deref());
            lr.devtools_attach(
                session.clone(),
                devtools_send(&self.to_browser, &self.devtools_states, &session),
                engine_state,
            );
        }
        self.devtools_sessions.retain(|known| *known != session);
        self.devtools_sessions.push(session.clone());
        let Some(state) = state else {
            return;
        };
        let agent_state = |domain: &str| {
            state
                .agents
                .iter()
                .find(|(of, _)| of == domain)
                .and_then(|(_, state)| serde_json::from_str::<serde_json::Value>(state).ok())
        };
        if let Some(page) = agent_state("Page") {
            self.page_agent.restore(&session, &page);
        }
        if let Some(network) = agent_state("Network") {
            self.network_agent.restore(&session, &network);
        }
        if let Some(log) = agent_state("Log") {
            self.log_agent.restore(&session, &log);
        }
        if let Some(dom) = agent_state("DOM") {
            self.dom_agent.restore(&session, &dom);
            if let Some(engine) = &mut self.engine {
                engine.dom_mut().set_dom_changes_wanted(true);
            }
        }
        if let Some(css) = agent_state("CSS") {
            self.css_agent.restore(&session, &css);
        }
        if let Some(overlay) = agent_state("Overlay") {
            self.overlay_agent.restore(&session, &overlay);
        }
        self.update_stacks_wanted();
        self.devtools_states.restored(&session, state);
    }

    /// Tells the browser what `session` has on now, if a command changed it:
    /// the engine's part as it has it, or as the browser was last told
    /// while there is no engine with an inspector (before the first, the
    /// wasm one).
    pub(super) fn tell_devtools_state(&self, session: &str) {
        let engine = self
            .engine
            .as_ref()
            .and_then(|engine| engine.devtools_state(session))
            .or_else(|| self.devtools_states.engine(session));
        self.devtools_states.tell(
            session,
            engine,
            agents_state(
                &self.page_agent,
                &self.network_agent,
                &self.log_agent,
                &self.dom_agent,
                &self.css_agent,
                &self.overlay_agent,
                session,
            ),
        );
    }

    pub(super) fn devtools_detach(&mut self, session: &str) {
        if let Some(engine) = &mut self.engine {
            engine.devtools_detach(session);
        }
        self.page_agent.detach(session);
        self.network_agent.detach(session);
        self.log_agent.detach(session);
        self.dom_agent.detach(session);
        self.css_agent
            .detach(session, self.engine.as_mut().map(|engine| engine.dom_mut()));
        self.overlay_agent.detach(session);
        if let Some(engine) = &mut self.engine {
            engine
                .dom_mut()
                .set_dom_changes_wanted(self.dom_agent.any_enabled());
        }
        self.devtools_sessions.retain(|known| known != session);
        self.devtools_states.forget(session);
        self.update_stacks_wanted();
    }

    /// Tells the `Page` agent the frames now, while there are sessions:
    /// what changed goes to those that turned `Page` on.
    pub(super) fn tell_frames(&mut self) {
        if !self.devtools_sessions.is_empty() {
            let frames = self.frame_infos();
            self.page_agent.update(frames);
            if self.dom_agent.any_enabled() {
                let frames = self.dom_frames();
                if let Some(engine) = &mut self.engine {
                    self.dom_agent.set_frames(engine.dom_mut(), frames);
                }
            }
        }
    }

    /// What a task left for DevTools, told as it ends (Blink's
    /// `WebDevToolsAgentImpl::DidProcessTask` flushes each session's
    /// queued events): the warnings script earned, the frames if one was
    /// made, went or committed a document (a new frame's initial document
    /// and an iframe's new document are what the agents' comparing
    /// tells), and the DOM's changes. The warnings go to the page's log whether or not a
    /// session is attached (it keeps them for one to come); the rest only
    /// while one is.
    pub(super) fn tell_devtools_after_task(&mut self) {
        self.log_console_warnings();
        if self.devtools_sessions.is_empty() {
            return;
        }
        if std::mem::take(&mut self.frames_changed) {
            self.tell_frames();
        }
        if self.dom_agent.any_enabled() {
            self.tell_dom_changes();
        }
    }

    /// Tells the `DOM` agent's sessions of the DOM's changes since.
    pub(super) fn tell_dom_changes(&mut self) {
        if let Some(engine) = &mut self.engine {
            self.dom_agent.take_changes(engine.dom_mut());
        }
    }

    /// The frames, parents first, as DevTools' `Page.Frame`s tell them.
    /// Before the main frame's first document commits, the main frame
    /// with none, as Chrome's tab has its frame from the start (its
    /// initial empty document: no URL, an opaque origin).
    fn frame_infos(&mut self) -> Vec<FrameInfo> {
        if self.render_frames.top_document().is_some() {
            return self.document_frame_infos();
        }
        let mut frames = Vec::new();
        if let Some(token) = self.render_frames.top_devtools_token() {
            frames.push(FrameInfo {
                id: token.to_string(),
                parent_id: None,
                // No navigation's: theirs start at 1, so its first
                // document's is told as navigated.
                loader_id: "0".to_owned(),
                document: 0,
                name: None,
                initial: true,
                navigating: false,
                url: String::new(),
                origin: "://".to_owned(),
                mime_type: "text/html".to_owned(),
                secure_context: secure_context("", None),
                source: Rc::from(""),
                resources: Rc::default(),
            });
        }
        frames
    }

    /// Answers `message` with the agent whose it is, or hands it to the
    /// engine's inspector (made now if it isn't yet: the page's first
    /// document hasn't come), as a task of its own: script it runs
    /// (`Runtime.evaluate`) is followed by a microtask checkpoint, as any
    /// task's. One that none takes is answered that the method isn't
    /// there.
    pub(super) fn devtools_message(&mut self, session: &str, message: &str) {
        // The agents', with the frames as they are now.
        self.tell_frames();
        let answer = self
            .page_agent
            .dispatch(session, message)
            .or_else(|| self.network_agent.dispatch(session, message))
            .or_else(|| self.log_agent.dispatch(session, message));
        if let Some(answer) = answer {
            // The stacks they want from now on (`Page.enable`,
            // `Network.setAttachDebugStack`).
            self.update_stacks_wanted();
            self.tell_devtools_state(session);
            send_answer(&self.to_browser, session, &answer);
            return;
        }
        if self.engine.is_none() {
            self.engine = Some(self.make_engine());
        }
        let root = self.ensure_local_root_in_engine();
        let answer = self.engine.as_mut().zip(root).and_then(|(engine, root)| {
            let mut page = engine.local_root(root)?.into_devtools_page();
            if let Some(answer) = self.dom_agent.dispatch(session, message, &mut *page) {
                self.css_agent.dom_answered(session, &mut *page);
                return Some(answer);
            }
            self.css_agent
                .dispatch(session, message, &mut *page)
                .or_else(|| self.overlay_agent.dispatch(session, message, &mut *page))
        });
        if let Some(answer) = answer {
            // The sheets `CSS` wants the texts of, asked for in the task
            // that wanted them (Blink's `InspectorResourceContentLoader`
            // fetches in `CSS.enable`'s).
            self.start_css_refetches();
            self.tell_devtools_state(session);
            send_answer(&self.to_browser, session, &answer);
            return;
        }
        let handled = self
            .engine
            .as_mut()
            .is_some_and(|engine| engine.dispatch_devtools_message(session, message));
        if handled {
            // What its script left for the page (its results, warnings).
            self.send_harness_results();
            self.log_console_warnings();
            self.tell_devtools_state(session);
            return;
        }
        let Some((id, method)) = command_of(message) else {
            return;
        };
        let answer = serde_json::json!({
            "id": id,
            "error": {
                "code": METHOD_NOT_FOUND,
                "message": format!("'{method}' wasn't found"),
            },
        });
        let _ = self.to_browser.send(RendererHostMsg::DevToolsMessage {
            session: session.to_owned(),
            message: answer.to_string(),
        });
    }
}

impl RenderThread {
    /// The page's engine, as its first document (or DevTools' first
    /// command for its inspector) comes: its `console` printed
    /// (`print_console`), its inspector taking from the DevTools queue
    /// while script is paused or busy, and attached to the browser's
    /// sessions, its frames named as DevTools names them.
    pub(super) fn make_engine(&mut self) -> Box<dyn ScriptEngine> {
        // The wasm one for a page whose document declared its scripts wasm.
        let make = self
            .script_engine
            .wasm_engine
            .filter(|_| self.engine_is_wasm)
            .unwrap_or(self.script_engine.engine);
        let mut engine = make(EngineSettings {
            web_tests: self.web_tests,
        });
        if let Some(terminator) = &self.terminator {
            terminator.set(engine.terminator());
        }
        // The engine's platform tasks, a task of the scheduler's as V8
        // posts them (Blink's task runner for V8).
        engine.set_platform_task_waker(self.scheduler.platform_task_waker());
        // The DOM's tasks, each a task of the scheduler's in its turn with
        // the thread's own (Blink's frame task runners).
        engine
            .dom_mut()
            .set_task_waker(self.scheduler.dom_task_waker());
        // `document.cookie`, a read waiting for the browser.
        engine.set_cookie_host(Box::new(super::documents::RendererCookieHost {
            to_browser: self.to_browser.clone(),
            scheduler: self.scheduler.clone(),
        }));
        // What every frame's `navigator` answers, a new iframe's too.
        engine
            .dom_mut()
            .set_agent(&self.user_agent, self.automation);
        // `new Worker()`'s, on the thread's workers.
        engine.set_worker_host(self.workers.host());
        engine.set_console_sink(Box::new(|message| {
            let kind = if message.uncaught {
                "uncaught"
            } else {
                "console"
            };
            super::print_console(kind, &message.text, &message.url, message.line)
        }));
        let interrupter = engine.set_devtools_queue(Box::new(DevToolsQueueHandle {
            scheduler: self.scheduler.clone(),
            page_agent: self.page_agent.clone(),
            network_agent: self.network_agent.clone(),
            log_agent: self.log_agent.clone(),
            dom_agent: self.dom_agent.clone(),
            css_agent: self.css_agent.clone(),
            overlay_agent: self.overlay_agent.clone(),
            devtools_states: self.devtools_states.clone(),
            to_browser: self.to_browser.clone(),
            automation: self.automation,
            cannot_render: Cell::new(false),
        }));
        self.scheduler.set_interrupter(interrupter);
        let page = engine.create_page();
        self.page_id = Some(page);
        self.root_frame = None;
        if let (Some(local), Some(devtools)) = (
            self.render_frames.top_local_token(),
            self.render_frames.top_devtools_token(),
        ) {
            let root = engine.create_local_root(page, local, devtools);
            self.root_frame = Some(root);
            self.bind_local_root_on(&mut *engine, root);
        }
        engine.set_stacks_wanted(
            self.network_agent.wants_stacks(),
            self.page_agent.any_enabled(),
        );
        // A session that came with `DOM` on (from the tab's renderer
        // before) hears of the new engine's DOM's changes too.
        engine
            .dom_mut()
            .set_dom_changes_wanted(self.dom_agent.any_enabled());
        engine
    }

    /// Creates the single local root inside `self.engine` if the browser has
    /// already provided its tokens via `CreateLocalRoot`.
    pub(super) fn ensure_local_root_in_engine(&mut self) -> Option<dom_api::FrameId> {
        if let Some(root) = self.root_frame {
            return Some(root);
        }
        let (local, devtools) = (
            self.render_frames.top_local_token()?,
            self.render_frames.top_devtools_token()?,
        );
        let (root, mut engine) = {
            let mut engine = self.engine.take()?;
            let page = *self.page_id.get_or_insert_with(|| engine.create_page());
            let root = engine.create_local_root(page, local, devtools);
            (root, engine)
        };
        self.root_frame = Some(root);
        self.bind_local_root_on(&mut *engine, root);
        self.engine = Some(engine);
        Some(root)
    }

    fn bind_local_root_on(&self, engine: &mut dyn ScriptEngine, root: dom_api::FrameId) {
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        // `fetch()` and blob URLs at the call, on the thread's handles.
        lr.set_load_sink(Box::new(super::documents::RendererLoadSink {
            to_browser: self.to_browser.clone(),
            scheduler: self.scheduler.clone(),
            blob_urls: self.blob_urls.clone(),
            network_agent: self.network_agent.clone(),
        }));
        // Its child frames told to the browser as they are made and go.
        lr.set_frame_client(Box::new(super::documents::RendererFrameClient {
            to_browser: self.to_browser.clone(),
            page_agent: self.page_agent.clone(),
            dom_agent: self.dom_agent.clone(),
            network_agent: self.network_agent.clone(),
            scheduler: self.scheduler.clone(),
            own_history_entries: self.own_history_entries.clone(),
        }));
        // `localStorage`, its areas opened waiting for the browser.
        lr.set_storage_host(Box::new(super::documents::RendererStorageHost {
            to_browser: self.to_browser.clone(),
            scheduler: self.scheduler.clone(),
        }));
        // Going on from what the browser was last told: the sessions as the
        // engine before had them (of the other kind, or the tab's renderer
        // before as it was attached).
        for session in &self.devtools_sessions {
            let state = self.devtools_states.engine(session);
            lr.devtools_attach(
                session.clone(),
                devtools_send(&self.to_browser, &self.devtools_states, session),
                state.as_deref(),
            );
        }
    }

    /// The loop waits for its next task (`idle`), or has one: the engine's
    /// inspector tells the two apart in a profile.
    pub(super) fn set_idle(&mut self, idle: bool) {
        if let Some(engine) = &mut self.engine {
            engine.set_idle(idle);
        }
    }

    /// The messages the DOM's operations left since (Blink's
    /// `ExecutionContext::AddConsoleMessage`): the page's log has them.
    pub(super) fn log_console_warnings(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        for note in engine.dom_mut().take_console_notes() {
            self.log_agent.add(super::log_agent::LogEntry::of_dom(note));
        }
    }
}

/// An agent's `answer` to a command of `session`'s, to the browser, sent
/// once it has been told what the command turned on: the same as the
/// engine's inspector's answers (`devtools_send`), and for the same
/// reason. `Value::Null` is one the agent answers later (`CSS`'s, once the
/// sheet it fetches again comes), which nothing is sent for now.
fn send_answer(to_browser: &BrowserSender, session: &str, answer: &serde_json::Value) {
    if answer.is_null() {
        return;
    }
    let _ = to_browser.send(RendererHostMsg::DevToolsMessage {
        session: session.to_owned(),
        message: answer.to_string(),
    });
}

/// Where a session's answers and events from the engine's inspector go:
/// to the browser, as the session's. What an answer's command turned on in
/// the inspector goes first, if it changed (Blink sends the session state's
/// updates with the answer, `DispatchProtocolResponse`): the browser has it
/// before whoever asked reads the answer, so a renderer ended right after
/// (`about:crash`, which the browser ends at once, dropping what it sent
/// after) still leaves it to the tab's next renderer.
fn devtools_send(
    to_browser: &BrowserSender,
    states: &Rc<SessionStates>,
    session: &str,
) -> dom_api::DevToolsSend {
    let to_browser = to_browser.clone();
    let states = states.clone();
    let session = session.to_owned();
    Box::new(move |message, state| {
        if let Some(engine) = state {
            states.tell_engine(&session, engine);
        }
        let _ = to_browser.send(RendererHostMsg::DevToolsMessage {
            session: session.clone(),
            message,
        });
    })
}

/// The scheduler and the renderer's DevTools agents, as the engine's
/// inspector takes from them while script is paused or busy: DevTools'
/// tasks, and while script is paused the rendering's, drawn with the frame
/// the engine lends (Blink's nested loop runs its compositor's tasks too).
/// The agents are the render thread's too, shared (`Rc`): the inspector
/// answers with them while the render thread is inside a call of the
/// engine's, which it can't be borrowed in.
struct DevToolsQueueHandle {
    scheduler: Arc<MainThreadScheduler>,
    page_agent: Rc<super::page_agent::PageAgent>,
    network_agent: Rc<super::network_agent::NetworkAgent>,
    log_agent: Rc<super::log_agent::LogAgent>,
    dom_agent: Rc<super::dom_agent::DomAgent>,
    css_agent: Rc<super::css_agent::CssAgent>,
    overlay_agent: Rc<super::overlay_agent::OverlayAgent>,
    devtools_states: Rc<SessionStates>,
    /// For a frame asked for (`RequestVisualState`) while paused.
    to_browser: BrowserSender,
    automation: bool,
    /// The frame can't be drawn in this pause: the operation that called
    /// the paused script holds the layout (script paused in a
    /// `ResizeObserver` callback in the middle of the frame's layout).
    cannot_render: Cell<bool>,
}

impl DevToolsQueueHandle {
    /// The frame the engine lends, unless an operation holds it.
    fn frame(page: &mut dyn dom_api::DevToolsPage) -> Option<(&mut dom::Dom, &mut Frame)> {
        let (dom, layout) = page.dom_and_layout();
        let frame = layout?.as_any_mut().downcast_mut::<Frame>()?;
        Some((dom, frame))
    }
}

impl dom_api::DevToolsQueue for DevToolsQueueHandle {
    /// DevTools' next task, or the rendering's (`Render`) while the frame
    /// can be drawn: whichever came first.
    fn next(&self) -> DevToolsQueued {
        let queues = if self.cannot_render.get() {
            TaskQueues::DEVTOOLS
        } else {
            TaskQueues::PAUSED
        };
        loop {
            if self.scheduler.wait_for(queues) == TaskQueue::Rendering {
                return DevToolsQueued::Render;
            }
            if let Some(MainThreadTask::DevTools(queued)) =
                self.scheduler.try_next(TaskQueues::DEVTOOLS)
            {
                return queued;
            }
        }
    }

    fn take_interrupting(&self) -> Vec<(String, String)> {
        self.scheduler.take_interrupting()
    }

    fn put_back(&self, queued: Vec<DevToolsQueued>) {
        self.scheduler.put_back(queued);
    }

    fn answer_here(
        &self,
        session: &str,
        message: &str,
        page: &mut dyn dom_api::DevToolsPage,
    ) -> bool {
        let answer = self
            .page_agent
            .dispatch(session, message)
            .or_else(|| self.network_agent.dispatch(session, message))
            .or_else(|| self.log_agent.dispatch(session, message))
            .or_else(|| {
                let answer = self.dom_agent.dispatch(session, message, page)?;
                self.css_agent.dom_answered(session, page);
                Some(answer)
            })
            .or_else(|| self.css_agent.dispatch(session, message, page))
            .or_else(|| self.overlay_agent.dispatch(session, message, page));
        let Some(answer) = answer else {
            return false;
        };
        self.devtools_states.tell(
            session,
            self.devtools_states.engine(session),
            agents_state(
                &self.page_agent,
                &self.network_agent,
                &self.log_agent,
                &self.dom_agent,
                &self.css_agent,
                &self.overlay_agent,
                session,
            ),
        );
        send_answer(&self.to_browser, session, &answer);
        true
    }

    fn dispatched(&self, session: &str, state: Vec<u8>) {
        self.devtools_states.tell(
            session,
            Some(state),
            agents_state(
                &self.page_agent,
                &self.network_agent,
                &self.log_agent,
                &self.dom_agent,
                &self.css_agent,
                &self.overlay_agent,
                session,
            ),
        );
    }

    fn paused(&self, page: &mut dyn dom_api::DevToolsPage) {
        self.cannot_render.set(Self::frame(page).is_none());
        self.dom_agent.take_changes(page.dom());
    }

    /// What the last command changed told (the DOM's changes), and a frame
    /// asked for if there is something to draw (the DOM changed since the
    /// last, or the overlay) or a frame waited for (`RequestVisualState`'s);
    /// none otherwise, so a pause with nothing changing draws nothing.
    fn waiting(&self, page: &mut dyn dom_api::DevToolsPage) {
        self.dom_agent.take_changes(page.dom());
        let Some((dom, frame)) = Self::frame(page) else {
            return;
        };
        let widget = &mut frame.widget;
        let needs = dom.read(|cx| cx.tree_version()) != widget.rendered_tree_version
            || self.overlay_agent.showing()
            || self.overlay_agent.version() != widget.overlay_version
            || !widget.pending_visual_states.is_empty();
        widget.layer_tree_host.set_needs_begin_main_frame(needs);
    }

    /// The rendering's next task while script is paused: a main frame drawn
    /// as the page is (its lifecycle, the overlay, the commit; none of the
    /// steps that run script: animation frames, resize observers), or a
    /// frame asked for.
    fn render(&self, page: &mut dyn dom_api::DevToolsPage) {
        let Some((dom, frame)) = Self::frame(page) else {
            // Left for after the pause.
            self.cannot_render.set(true);
            return;
        };
        let Some(task) = self.scheduler.try_next(TaskQueues::RENDERING) else {
            return;
        };
        match task {
            MainThreadTask::Compositor(compositor::ToMainThread::BeginMainFrame {
                scroll, ..
            }) => {
                let _span = trace_event::trace_event!("ProxyMain::BeginMainFrame", paused = true);
                if let Some(scroll) = &scroll
                    && frame.view.document_id() == scroll.document
                {
                    frame.view.apply_compositor_scroll(scroll);
                }
                super::documents::update_lifecycle_and_layers(
                    dom,
                    frame,
                    &self.overlay_agent,
                    &self.css_agent,
                    None,
                );
                let widget = &mut frame.widget;
                let mut promises = std::mem::take(&mut widget.pending_input_acks);
                promises.append(&mut widget.pending_visual_states);
                widget.layer_tree_host.commit(promises);
            }
            MainThreadTask::Browser(RendererMsg::RequestVisualState { request_id }) => {
                if let Some(promise) =
                    super::visual_state_promise(&self.to_browser, self.automation, request_id)
                {
                    frame.widget.pending_visual_states.push(promise);
                    frame
                        .widget
                        .layer_tree_host
                        .set_needs_begin_main_frame(true);
                }
            }
            _ => unreachable!("the rendering's queue has main frames and frames asked for"),
        }
    }
}

/// The `id` and `method` of a command, as JSON.
fn command_of(message: &str) -> Option<(serde_json::Value, String)> {
    let command: serde_json::Value = serde_json::from_str(message).ok()?;
    let id = command.get("id")?.clone();
    let method = command.get("method")?.as_str()?.to_owned();
    Some((id, method))
}

/// `Page.SecureContextType` of a document at `url`, in a frame whose parent
/// is `parent`'s (Blink's `SecureContextMode`): an insecure parent's
/// children aren't; `about:` and `data:` URLs (potentially trustworthy, per
/// Secure Contexts) are as their parent (or, alone, secure); HTTPS and
/// files are, and HTTP only on the machine itself.
pub(super) fn secure_context(url: &str, parent: Option<&'static str>) -> &'static str {
    if let Some(parent) = parent
        && parent != "Secure"
        && parent != "SecureLocalhost"
    {
        return "InsecureAncestor";
    }
    let Ok(url) = Url::parse(url) else {
        return "InsecureScheme";
    };
    match url.scheme() {
        "about" | "data" => parent.unwrap_or("Secure"),
        "https" | "wss" | "file" => "Secure",
        "http" | "ws" => match url.host() {
            Some(url::Host::Domain(host))
                if host == "localhost" || host.ends_with(".localhost") =>
            {
                "SecureLocalhost"
            }
            Some(url::Host::Ipv4(ip)) if ip.is_loopback() => "SecureLocalhost",
            Some(url::Host::Ipv6(ip)) if ip.is_loopback() => "SecureLocalhost",
            _ => "InsecureScheme",
        },
        _ => "InsecureScheme",
    }
}

/// What each DevTools session has on, as last told to the browser
/// (`RendererHostMsg::DevToolsSessionState`, Blink's session state
/// updates): told again only once a command changed it. The render
/// thread's and the engine's DevTools queue's, which answers commands while
/// script is paused, as the agents are (`Rc`).
pub(super) struct SessionStates {
    to_browser: BrowserSender,
    told: RefCell<HashMap<String, DevToolsSessionState>>,
}

impl SessionStates {
    pub(super) fn new(to_browser: BrowserSender) -> Self {
        Self {
            to_browser,
            told: RefCell::default(),
        }
    }

    /// `session` has `engine` and `agents` on now: the browser hears, if it
    /// is other than it last heard.
    fn tell(&self, session: &str, engine: Option<Vec<u8>>, agents: Vec<(String, String)>) {
        let state = DevToolsSessionState {
            agents,
            engine: engine.map(Into::into),
        };
        let mut told = self.told.borrow_mut();
        if told.get(session) == Some(&state) {
            return;
        }
        let _ = self.to_browser.send(RendererHostMsg::DevToolsSessionState {
            session: session.to_owned(),
            state: state.clone(),
        });
        told.insert(session.to_owned(), state);
    }

    /// `session` has `engine` on in the engine's inspector now, the agents
    /// as the browser last heard: the browser hears, if it is other than it
    /// last heard.
    fn tell_engine(&self, session: &str, engine: Vec<u8>) {
        let agents = self
            .told
            .borrow()
            .get(session)
            .map(|state| state.agents.clone())
            .unwrap_or_default();
        self.tell(session, Some(engine), agents);
    }

    /// `session` went on from `state`, which the browser has.
    fn restored(&self, session: &str, state: DevToolsSessionState) {
        self.told.borrow_mut().insert(session.to_owned(), state);
    }

    /// The engine's part of what the browser last heard of `session`.
    fn engine(&self, session: &str) -> Option<Vec<u8>> {
        self.told
            .borrow()
            .get(session)
            .and_then(|state| state.engine.as_ref())
            .map(|engine| engine.to_vec())
    }

    fn forget(&self, session: &str) {
        self.told.borrow_mut().remove(session);
    }
}

/// What `session` has on in each of the renderer's agents, by domain, as
/// JSON: those it has nothing on in left out.
fn agents_state(
    page: &super::page_agent::PageAgent,
    network: &super::network_agent::NetworkAgent,
    log: &super::log_agent::LogAgent,
    dom: &super::dom_agent::DomAgent,
    css: &super::css_agent::CssAgent,
    overlay: &super::overlay_agent::OverlayAgent,
    session: &str,
) -> Vec<(String, String)> {
    [
        ("Page", page.state(session)),
        ("Network", network.state(session)),
        ("Log", log.state(session)),
        ("DOM", dom.state(session)),
        ("CSS", css.state(session)),
        ("Overlay", overlay.state(session)),
    ]
    .into_iter()
    .filter_map(|(domain, state)| Some((domain.to_owned(), state?.to_string())))
    .collect()
}
