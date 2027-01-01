//! DevTools' sessions of the page (Blink's `DevToolsAgent` and
//! `DevToolsSession`): the browser attaches one for each of its own, hands
//! it the commands it doesn't answer itself, and passes its answers and
//! events on. The renderer's `Page`, `Network` and `Log` agents answer what
//! they have (`page_agent`, `network_agent`, `log_agent`); the engine's
//! inspector answers the rest (V8's: `Runtime`, `Debugger`...), what it
//! hasn't that it isn't there.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use base::memory::{self, Part};
use dom_api::{DevToolsQueued, EngineSettings, ScriptEngine};
use protocol::control_channel::BrowserSender;
use protocol::renderer::{
    DevToolsSessionState, DevToolsSessionStatePayload, RendererHostMsg, RendererMsg,
};
use protocol::{FrameToken, LocalFrameToken};
use url::Url;

use super::page_agent::FrameInfo;
use super::{ActiveRoot, LocalRootWidget, PageState, RenderThread, ThreadState};
use crate::frame_view::Frame;
use crate::task_queue::{MainThreadScheduler, MainThreadTask, TaskQueue, TaskQueues};

/// JSON-RPC's "method not found", as CDP answers a method no one has.
const METHOD_NOT_FOUND: i64 = -32601;

/// Per-local-root DevTools handles registered in [`DevToolsViews`] so
/// [`DevToolsQueueHandle`] can dispatch commands and rendering tasks while
/// script is paused inside an engine call.
#[derive(Clone)]
pub(super) struct DevToolsView {
    pub(super) root_frame: Option<dom_api::FrameId>,
    pub(super) to_browser: BrowserSender,
    pub(super) page_agent: Rc<super::page_agent::PageAgent>,
    pub(super) network_agent: Rc<super::network_agent::NetworkAgent>,
    pub(super) log_agent: Rc<super::log_agent::LogAgent>,
    pub(super) dom_agent: Rc<super::dom_agent::DomAgent>,
    pub(super) css_agent: Rc<super::css_agent::CssAgent>,
    pub(super) overlay_agent: Rc<super::overlay_agent::OverlayAgent>,
    pub(super) devtools_states: Rc<SessionStates>,
}

/// Dispatch table shared (`Rc<RefCell<...>>`) on the single main thread
/// between [`ThreadState`] and [`DevToolsQueueHandle`]. No borrow outlives
/// one lookup or update.
#[derive(Default)]
pub(super) struct DevToolsViews {
    views: RefCell<HashMap<LocalFrameToken, DevToolsView>>,
    sessions: RefCell<HashMap<String, LocalFrameToken>>,
    roots: RefCell<HashMap<dom_api::FrameId, LocalFrameToken>>,
}

impl DevToolsViews {
    pub(super) fn register_root(&self, token: LocalFrameToken, view: DevToolsView) {
        if let Some(root_frame) = view.root_frame {
            self.roots.borrow_mut().insert(root_frame, token);
        }
        self.views.borrow_mut().insert(token, view);
    }

    pub(super) fn set_root_frame(&self, token: LocalFrameToken, root_frame: dom_api::FrameId) {
        if let Some(view) = self.views.borrow_mut().get_mut(&token) {
            if let Some(old) = view.root_frame.replace(root_frame) {
                self.roots.borrow_mut().remove(&old);
            }
            self.roots.borrow_mut().insert(root_frame, token);
        }
    }

    pub(super) fn remove_root(&self, token: LocalFrameToken, root_frame: Option<dom_api::FrameId>) {
        let removed = self.views.borrow_mut().remove(&token);
        let frame = root_frame.or_else(|| removed.and_then(|v| v.root_frame));
        if let Some(frame) = frame {
            self.roots.borrow_mut().remove(&frame);
        }
        self.sessions.borrow_mut().retain(|_, root| *root != token);
    }

    pub(super) fn attach_session(&self, session: String, token: LocalFrameToken) {
        self.sessions.borrow_mut().insert(session, token);
    }

    pub(super) fn detach_session(&self, session: &str) {
        self.sessions.borrow_mut().remove(session);
    }

    pub(super) fn root_of_session(&self, session: &str) -> Option<LocalFrameToken> {
        self.sessions.borrow().get(session).copied()
    }

    fn for_session(&self, session: &str) -> Option<DevToolsView> {
        let token = self.root_of_session(session)?;
        self.for_token(token)
    }

    fn for_token(&self, token: LocalFrameToken) -> Option<DevToolsView> {
        self.views.borrow().get(&token).cloned()
    }

    fn for_root_frame(&self, root_frame: dom_api::FrameId) -> Option<DevToolsView> {
        let token = *self.roots.borrow().get(&root_frame)?;
        self.for_token(token)
    }

    fn all_views(&self) -> Vec<DevToolsView> {
        self.views.borrow().values().cloned().collect()
    }

    fn any_dom_enabled(&self) -> bool {
        self.views
            .borrow()
            .values()
            .any(|view| view.dom_agent.any_enabled())
    }

    /// Drops every cached `Rc` agent handle ahead of `RenderThread::drop`
    /// clearing the DOM roots before the engine heap is freed.
    pub(super) fn clear(&self) {
        self.views.borrow_mut().clear();
        self.sessions.borrow_mut().clear();
        self.roots.borrow_mut().clear();
    }
}

impl RenderThread {
    /// What the browser asked of DevTools' sessions, a task of the
    /// scheduler's that script paused or interrupted didn't take already.
    pub(super) fn run_devtools_task(&mut self, queued: DevToolsQueued) {
        match queued {
            DevToolsQueued::Attach { session, state } => {
                if let Some(token) = self.thread.scheduler.devtools_session_root(&session)
                    && let Some(mut active) = self.active_root(token)
                {
                    active.devtools_attach(session, state);
                }
                self.sync_devtools_wants();
            }
            DevToolsQueued::Detach(session) => {
                let token = self
                    .thread
                    .devtools_views
                    .root_of_session(&session)
                    .or_else(|| self.thread.scheduler.devtools_session_root(&session));
                if let Some(mut active) = token.and_then(|t| self.active_root(t)) {
                    active.devtools_detach(&session);
                }
                self.thread.devtools_views.detach_session(&session);
                self.thread.scheduler.forget_devtools_session(&session);
                self.sync_devtools_wants();
            }
            DevToolsQueued::Message { session, message } => {
                let Some(token) = self
                    .thread
                    .devtools_views
                    .root_of_session(&session)
                    .or_else(|| self.thread.scheduler.devtools_session_root(&session))
                else {
                    return;
                };
                if !self.local_roots.iter().any(|root| root.token == token) {
                    return;
                }
                let handled = self
                    .active_root(token)
                    .is_some_and(|mut active| active.devtools_message_agents(&session, &message));
                if handled {
                    self.sync_devtools_wants();
                    return;
                }
                if self.engine.is_none() {
                    self.ensure_engine(false);
                }
                if let Some(mut active) = self.active_root(token) {
                    active.devtools_message_with_engine(&session, &message);
                }
                self.sync_devtools_wants();
            }
            // The browser's queue has the shutdown; a frame to draw is said
            // only to script paused.
            DevToolsQueued::Quit | DevToolsQueued::Render => {}
        }
    }

    /// Creates the single process-wide script engine if it does not exist yet
    /// and registers every existing page and local root inside it.
    pub(super) fn ensure_engine(&mut self, wasm: bool) {
        if self.engine.is_some() {
            return;
        }
        self.thread.engine_is_wasm = wasm;
        let mut engine = make_engine(&self.thread);
        for page in &mut self.pages {
            let id = engine.create_page();
            page.page_id = Some(id);
            engine.set_page_focused(id, page.page_focused);
            engine.set_page_visible(id, !page.page_hidden);
        }
        // Each frame's opener and permitted sandboxed navigator, once every
        // frame it may reference is made.
        let mut openers = Vec::new();
        let mut permitted_navigators = Vec::new();
        for pending in self.pending_remote_frames.drain(..) {
            if pending.opener.is_some() {
                openers.push((FrameToken::Remote(pending.token), pending.opener));
            }
            if pending.permitted_sandboxed_navigator.is_some() {
                permitted_navigators.push((
                    FrameToken::Remote(pending.token),
                    pending.permitted_sandboxed_navigator,
                ));
            }
            let Some(page_id) = self
                .pages
                .iter()
                .find(|p| p.token == pending.page)
                .and_then(|p| p.page_id)
            else {
                continue;
            };
            engine.create_remote_frame(dom_api::RemoteFrameInit {
                token: pending.token,
                devtools_token: pending.devtools_frame_token,
                page: page_id,
                parent: pending.parent,
                previous_sibling: pending.previous_sibling,
                is_main_frame: pending.is_main_frame,
                replication: pending.replication,
            });
            if let Some((opened_by_script, history_length)) = pending.page_state {
                engine.set_remote_page_state(pending.token, opened_by_script, history_length);
            }
            if let Some(surface_id) = pending.surface_id {
                engine.set_remote_frame_surface(pending.token, Some(surface_id));
            }
            if pending.crashed {
                engine.child_frame_crashed(pending.token);
            }
        }
        for root in &mut self.local_roots {
            let Some(page) = self.pages.iter().find(|p| p.token == root.page) else {
                continue;
            };
            let Some(page_id) = page.page_id else {
                continue;
            };
            let root_frame =
                engine.create_local_root(page_id, root.token, root.devtools_frame_token);
            engine.configure_local_root(
                root_frame,
                root.is_main_frame,
                root.parent,
                root.replication.clone(),
                root.replaces,
            );
            if root.opener.is_some() {
                openers.push((FrameToken::Local(root.token), root.opener));
            }
            if root.permitted_sandboxed_navigator.is_some() {
                permitted_navigators.push((
                    FrameToken::Local(root.token),
                    root.permitted_sandboxed_navigator,
                ));
            }
            if root.opened_by_script {
                engine.set_opened_by_script(root_frame);
            }
            root.root_frame = Some(root_frame);
            self.thread
                .devtools_views
                .set_root_frame(root.token, root_frame);
            bind_local_root_on(&mut *engine, root, page, &self.thread, root_frame);
        }
        for (frame, opener) in openers {
            engine.set_frame_opener(frame, opener);
        }
        for (frame, navigator) in permitted_navigators {
            engine.set_frame_permitted_sandboxed_navigator(frame, navigator);
        }
        self.engine = Some(engine);
        self.sync_devtools_wants();
    }

    /// Registers a newly created local root (and its page, if new) inside an
    /// already-running script engine.
    pub(super) fn register_local_root_in_engine(&mut self, token: LocalFrameToken) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        let Some(root) = self.local_roots.iter_mut().find(|r| r.token == token) else {
            return;
        };
        if root.root_frame.is_some() {
            return;
        }
        let Some(page) = self.pages.iter_mut().find(|p| p.token == root.page) else {
            return;
        };
        let page_id = *page.page_id.get_or_insert_with(|| {
            let id = engine.create_page();
            engine.set_page_focused(id, page.page_focused);
            engine.set_page_visible(id, !page.page_hidden);
            id
        });
        let root_frame = engine.create_local_root(page_id, root.token, root.devtools_frame_token);
        engine.configure_local_root(
            root_frame,
            root.is_main_frame,
            root.parent,
            root.replication.clone(),
            root.replaces,
        );
        if root.opener.is_some() {
            engine.set_frame_opener(FrameToken::Local(root.token), root.opener);
        }
        if root.permitted_sandboxed_navigator.is_some() {
            engine.set_frame_permitted_sandboxed_navigator(
                FrameToken::Local(root.token),
                root.permitted_sandboxed_navigator,
            );
        }
        if root.opened_by_script {
            engine.set_opened_by_script(root_frame);
        }
        root.root_frame = Some(root_frame);
        self.thread
            .devtools_views
            .set_root_frame(root.token, root_frame);
        bind_local_root_on(&mut **engine, root, page, &self.thread, root_frame);
    }

    /// Updates engine-wide DevTools capture flags (`DevToolsWants`) as the
    /// union across all active local roots.
    pub(super) fn sync_devtools_wants(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        let stacks = self
            .local_roots
            .iter()
            .any(|root| root.network_agent.wants_stacks());
        let frames = self
            .local_roots
            .iter()
            .any(|root| root.page_agent.any_enabled());
        let dom_changes = self
            .local_roots
            .iter()
            .any(|root| root.dom_agent.any_enabled());
        engine.set_stacks_wanted(stacks, frames);
        engine.dom_mut().set_dom_changes_wanted(dom_changes);
    }

    /// The loop waits for its next task (`idle`), or has one: the engine's
    /// inspector tells the two apart in a profile.
    pub(super) fn set_idle(&mut self, idle: bool) {
        if let Some(engine) = &mut self.engine {
            engine.set_idle(idle);
        }
    }

    /// Drains any console notes not attributed to an active local root's
    /// document (such as unattributed notes with `document: None`), adding
    /// them to the first local root's log if one exists.
    pub(super) fn drain_remaining_console_notes(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        let notes = engine.dom_mut().take_console_notes();
        if let Some(first) = self.local_roots.first() {
            for note in notes {
                first
                    .log_agent
                    .add(super::log_agent::LogEntry::of_dom(note));
            }
        }
    }
}

impl ActiveRoot<'_> {
    /// `session` attached; with `state`, it goes on where it was in the
    /// tab's renderer before (Blink's `DevToolsSession` reattaching), each
    /// agent as that one told it: `DOM` before the two that need it.
    pub(super) fn devtools_attach(&mut self, session: String, state: Option<DevToolsSessionState>) {
        self.thread
            .devtools_views
            .attach_session(session.clone(), self.root.token);
        let decoded = state.and_then(|state| state.decode_validated());
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            let engine_state = decoded.as_ref().and_then(|state| state.engine.as_deref());
            lr.devtools_attach(
                session.clone(),
                devtools_send(&self.root.to_browser, &self.root.devtools_states, &session),
                engine_state,
            );
        }
        self.root
            .devtools_sessions
            .retain(|known| *known != session);
        self.root.devtools_sessions.push(session.clone());
        let Some(state) = decoded else {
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
            self.root.page_agent.restore(&session, &page);
        }
        if let Some(network) = agent_state("Network") {
            self.root.network_agent.restore(&session, &network);
        }
        if let Some(log) = agent_state("Log") {
            self.root.log_agent.restore(&session, &log);
        }
        if let Some(dom) = agent_state("DOM") {
            self.root.dom_agent.restore(&session, &dom);
        }
        if let Some(css) = agent_state("CSS") {
            self.root.css_agent.restore(&session, &css);
        }
        if let Some(overlay) = agent_state("Overlay") {
            self.root.overlay_agent.restore(&session, &overlay);
        }
        self.root.devtools_states.restored(&session, state);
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
            .or_else(|| self.root.devtools_states.engine(session));
        self.root.devtools_states.tell(
            session,
            engine,
            agents_state(
                &self.root.page_agent,
                &self.root.network_agent,
                &self.root.log_agent,
                &self.root.dom_agent,
                &self.root.css_agent,
                &self.root.overlay_agent,
                session,
            ),
        );
    }

    pub(super) fn devtools_detach(&mut self, session: &str) {
        if let Some(engine) = self.engine.as_mut() {
            engine.devtools_detach(session);
        }
        self.root.page_agent.detach(session);
        self.root.network_agent.detach(session);
        self.root.log_agent.detach(session);
        self.root.dom_agent.detach(session);
        self.root
            .css_agent
            .detach(session, self.engine.as_mut().map(|engine| engine.dom_mut()));
        self.root.overlay_agent.detach(session);
        self.root.devtools_sessions.retain(|known| known != session);
        self.root.devtools_states.forget(session);
        self.thread.devtools_views.detach_session(session);
    }

    /// Tells the `Page` agent the frames now, while there are sessions:
    /// what changed goes to those that turned `Page` on.
    pub(super) fn tell_frames(&mut self) {
        if !self.root.devtools_sessions.is_empty() {
            let frames = self.frame_infos();
            self.root.page_agent.update(frames);
            if self.root.dom_agent.any_enabled() {
                let frames = self.dom_frames();
                if let Some(engine) = self.engine.as_mut() {
                    self.root.dom_agent.set_frames(engine.dom_mut(), frames);
                }
            }
        }
    }

    /// What a task left for DevTools, told as it ends (Blink's
    /// `WebDevToolsAgentImpl::DidProcessTask` flushes each session's
    /// queued events): the warnings script earned, the frames if one was
    /// made, went or committed a document, and the DOM's changes.
    pub(super) fn tell_devtools_after_task(&mut self) {
        self.log_console_warnings();
        if self.root.devtools_sessions.is_empty() {
            return;
        }
        if std::mem::take(&mut self.root.frames_changed) {
            self.tell_frames();
        }
        if self.root.dom_agent.any_enabled() {
            self.tell_dom_changes();
        }
    }

    /// Tells the `DOM` agent's sessions of this local root's DOM changes since.
    pub(super) fn tell_dom_changes(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            self.root.dom_agent.take_changes(engine.dom_mut());
        }
    }

    /// The frames, parents first, as DevTools' `Page.Frame`s tell them.
    fn frame_infos(&mut self) -> Vec<FrameInfo> {
        if self.root.render_frames.top_document().is_some() {
            return self.document_frame_infos();
        }
        let mut frames = Vec::new();
        if let Some(token) = self.root.render_frames.top_devtools_token() {
            frames.push(FrameInfo {
                id: token.to_string(),
                parent_id: None,
                loader_id: "0".to_owned(),
                document: 0,
                name: None,
                initial: true,
                navigating: false,
                url: String::new(),
                origin: "://".to_owned(),
                mime_type: "text/html".to_owned(),
                secure_context: secure_context("", false, None),
                cross_origin_isolated: false,
                source: Rc::from(""),
                resources: Rc::default(),
            });
        }
        frames
    }

    /// Dispatches `message` to the engine-independent renderer agents
    /// (`Page`, `Network`, `Log`); returns `true` if handled.
    pub(super) fn devtools_message_agents(&mut self, session: &str, message: &str) -> bool {
        self.tell_frames();
        let answer = self
            .root
            .page_agent
            .dispatch(session, message)
            .or_else(|| self.root.network_agent.dispatch(session, message))
            .or_else(|| self.root.log_agent.dispatch(session, message));
        let Some(answer) = answer else {
            return false;
        };
        self.tell_devtools_state(session);
        send_answer(&self.root.to_browser, session, &answer);
        true
    }

    /// Dispatches `message` to the DOM/CSS/Overlay agents or the script
    /// engine's inspector once the engine has been created.
    pub(super) fn devtools_message_with_engine(&mut self, session: &str, message: &str) {
        let _part = memory::part(Part::DevTools);
        let answer = self
            .engine
            .as_mut()
            .zip(self.root.root_frame)
            .and_then(|(engine, root)| {
                let mut page = engine.local_root(root)?.into_devtools_page();
                if let Some(answer) = self.root.dom_agent.dispatch(session, message, &mut *page) {
                    self.root.css_agent.dom_answered(session, &mut *page);
                    return Some(answer);
                }
                self.root
                    .css_agent
                    .dispatch(session, message, &mut *page)
                    .or_else(|| {
                        self.root
                            .overlay_agent
                            .dispatch(session, message, &mut *page)
                    })
            });
        if let Some(answer) = answer {
            self.start_css_refetches();
            self.tell_devtools_state(session);
            send_answer(&self.root.to_browser, session, &answer);
            return;
        }
        let handled = self
            .engine
            .as_mut()
            .is_some_and(|engine| engine.dispatch_devtools_message(session, message));
        if handled {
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
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.root.to_browser.send(RendererHostMsg::DevToolsMessage {
            session: session.to_owned(),
            message: answer.to_string(),
        });
    }

    /// The messages the DOM's operations left for documents in this local root
    /// (Blink's `ExecutionContext::AddConsoleMessage`): its log has them.
    pub(super) fn log_console_warnings(&mut self) {
        if self.engine.is_none() || self.root.root_frame.is_none() {
            return;
        }
        let frames = self.frames_with_documents();
        let mut owned = Vec::with_capacity(frames.len());
        for frame in frames {
            if let Some(document) = self.engine_document(frame)
                && let Some(engine) = self.engine.as_mut()
            {
                owned.push(engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc))));
            }
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        for note in engine
            .dom_mut()
            .take_console_notes_for(|doc| doc.is_some_and(|d| owned.contains(&d)))
        {
            self.root
                .log_agent
                .add(super::log_agent::LogEntry::of_dom(note));
        }
    }
}

/// Single-layer [`dom::DomSink`] for the renderer main thread, forwarding
/// off-thread jobs and transport commands directly to the main thread's
/// managers and process-wide worker pools.
struct RendererDomSink {
    crypto_worker: Arc<crate::crypto_worker::CryptoWorker>,
    canvas_encoder: Arc<crate::canvas_encoder::CanvasEncoder>,
    websockets: Rc<RefCell<crate::websocket::WebSocketManager>>,
    event_sources: Rc<RefCell<crate::eventsource::EventSourceManager>>,
    to_browser: BrowserSender,
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
}

impl dom::DomSink for RendererDomSink {
    fn submit_crypto(&self, job: webcrypto::CryptoJob) {
        self.crypto_worker.submit_main(job);
    }

    fn submit_websocket(&self, command: dom::WebSocketCommand) {
        self.websockets.borrow_mut().handle_command(command);
    }

    fn submit_event_source(&self, command: dom::EventSourceCommand) {
        self.event_sources.borrow_mut().handle_command(command);
    }

    fn submit_broadcast_channel(&self, command: dom::BroadcastChannelCommand) {
        crate::broadcast_channel::handle_command(
            &self.to_browser,
            &self.blob_transport,
            None,
            command,
        );
    }

    fn submit_canvas_encode(&self, encode: dom::CanvasEncode) {
        self.canvas_encoder.send(encode);
    }

    fn submit_image_bitmap_job(&self, job: dom::ImageBitmapJob) {
        self.canvas_encoder.send_bitmap(job);
    }
}

/// Creates the renderer's script engine (`make_engine`) wired to process-level
/// services via a single [`dom_api::MainThreadHostBundle`] (skipping JS-only
/// hosts when the engine is wasm).
fn make_engine(thread: &ThreadState) -> Box<dyn ScriptEngine> {
    let make = thread
        .script_engine
        .wasm_engine
        .filter(|_| thread.engine_is_wasm)
        .unwrap_or(thread.script_engine.engine);
    let mut engine = make(EngineSettings {
        web_tests: thread.web_tests,
    });
    engine
        .dom_mut()
        .set_autoplay_without_gesture(thread.autoplay_without_gesture);
    let scheduler = thread.scheduler.clone();
    engine.dom_mut().set_media_decoders(Box::new(move || {
        let own = media::Decoders::of_this_process();
        super::media_player::decoders(own, scheduler.video_decoders())
    }));
    if let Some(terminator) = &thread.terminator {
        terminator.set(engine.terminator());
    }
    let port_bridge = if !thread.engine_is_wasm {
        thread.scheduler.port_bridge().and_then(|bridge| {
            let codec = engine.message_codec()?;
            bridge.set_codec(codec);
            Some(Arc::clone(bridge) as Arc<dyn dom_api::PortBridge>)
        })
    } else {
        None
    };
    let mut bundle = dom_api::MainThreadHostBundle {
        common: dom_api::CommonThreadHosts {
            task_waker: Some(thread.scheduler.dom_task_waker()),
            console_sink: Some(Box::new(|message| {
                let kind = if message.uncaught {
                    "uncaught"
                } else {
                    "console"
                };
                super::print_console(kind, &message.text, &message.url, message.line)
            })),
            ..Default::default()
        },
        user_agent: Some(thread.user_agent.to_string()),
        accept_languages: Some(thread.accept_languages),
        webdriver: Some(thread.automation),
        ..Default::default()
    };
    if !thread.engine_is_wasm {
        bundle.common.port_waker = Some(thread.scheduler.port_waker());
        bundle.common.platform_task_waker = Some(thread.scheduler.platform_task_waker());
        bundle.common.dom_sink = Some(Box::new(RendererDomSink {
            crypto_worker: Arc::clone(&thread.crypto_worker),
            canvas_encoder: Arc::clone(&thread.canvas_encoder),
            websockets: Rc::clone(&thread.websockets),
            event_sources: Rc::clone(&thread.event_sources),
            to_browser: thread.process_to_browser.clone(),
            blob_transport: Arc::clone(&thread.blob_transport),
        }));
        bundle.common.dom_runtime = Some(dom::DomRuntimeConfig {
            websocket_ids: Some(thread.blob_transport.websocket_ids()),
            broadcast_channel_ids: Some(thread.blob_transport.broadcast_channel_ids()),
            broadcast_channel_close_hook: Some(crate::broadcast_channel::close_hook(
                thread.process_to_browser.clone(),
            )),
        });
        bundle.common.worker_host = Some(thread.workers.host());
        bundle.common.indexed_db_sink = Some(crate::blob::RendererIndexedDbSink::boxed(
            &thread.idb_throttle,
        ));
        bundle.common.indexed_db_ids = Some(thread.blob_transport.indexed_db_ids());
        bundle.common.storage_estimate_sink = Some(crate::storage_estimate::sink(
            thread.process_to_browser.clone(),
            thread.scheduler.clone(),
            None,
        ));
        bundle.common.stream_sink = Some(crate::blob::RendererStreamSink::boxed(
            &thread.blob_readers,
            &thread.fetch_streams,
            &thread.request_urls.timings,
        ));
        bundle.storage_host = Some(Box::new(super::documents::RendererStorageHost {
            to_browser: thread.process_to_browser.clone(),
            scheduler: thread.scheduler.clone(),
        }));
        bundle.cookie_host = Some(Box::new(super::documents::RendererCookieHost {
            to_browser: thread.process_to_browser.clone(),
            scheduler: thread.scheduler.clone(),
        }));
        bundle.port_bridge = port_bridge;
        bundle.placeholder_waker = Some(thread.scheduler.placeholder_waker());
    }
    engine.bind_thread_hosts(bundle);
    let interrupter = engine.set_devtools_queue(Box::new(DevToolsQueueHandle {
        scheduler: thread.scheduler.clone(),
        views: thread.devtools_views.clone(),
        to_browser: thread.process_to_browser.clone(),
        cannot_render: Cell::new(false),
    }));
    thread.scheduler.set_interrupter(interrupter);
    engine
}

/// Builds the per-local-root host bundle (`LoadSink`, `FrameClient`,
/// `InputMonitor`), shared by [`bind_local_root_on`] and
/// [`super::OpenedRootFactory::create_opened_page`].
#[expect(
    clippy::too_many_arguments,
    reason = "assembles the three per-local-root host adapters from shared renderer handles"
)]
pub(super) fn make_local_root_hosts(
    local_root: LocalFrameToken,
    is_main_frame: bool,
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    request_urls: crate::loader::RequestUrls,
    blob_urls: crate::loader::BlobUrls,
    xhr_streams: super::documents::XhrStreams,
    media_players: super::media_player::MediaPlayers,
    page_agent: Rc<super::page_agent::PageAgent>,
    dom_agent: Rc<super::dom_agent::DomAgent>,
    network_agent: Rc<super::network_agent::NetworkAgent>,
    own_history_entries: super::OwnHistoryEntries,
    opened_roots: Rc<super::OpenedRootFactory>,
    pending_input: crate::pending_user_input::PendingUserInput,
    pending_input_drawn: crate::pending_user_input::DrawnDocumentSlot,
) -> dom_api::LocalRootHostBundle {
    dom_api::LocalRootHostBundle {
        load_sink: Some(Box::new(super::documents::RendererLoadSink {
            local_root,
            to_browser: to_browser.clone(),
            scheduler: scheduler.clone(),
            request_urls,
            blob_urls,
            network_agent: network_agent.clone(),
            xhr_streams,
            media_players,
        })),
        frame_client: Some(Box::new(super::documents::RendererFrameClient {
            local_root,
            is_main_frame,
            to_browser,
            page_agent,
            dom_agent,
            network_agent,
            scheduler,
            own_history_entries,
            opened_roots,
            last_sent_name: Default::default(),
            non_empty_srcdocs: Default::default(),
        })),
        input_monitor: Some(Box::new(
            crate::pending_user_input::PendingUserInputMonitor::new(
                pending_input,
                pending_input_drawn,
            ),
        )),
    }
}

/// Attaches a local root's per-root hosts (`LocalRootHostBundle`) and any
/// already-attached DevTools sessions onto its engine local root.
fn bind_local_root_on(
    engine: &mut dyn ScriptEngine,
    root: &LocalRootWidget,
    page: &PageState,
    thread: &ThreadState,
    root_frame: dom_api::FrameId,
) {
    let Some(mut lr) = engine.local_root(root_frame) else {
        return;
    };
    lr.bind_hosts(make_local_root_hosts(
        root.token,
        root.is_main_frame,
        root.to_browser.clone(),
        thread.scheduler.clone(),
        thread.request_urls.clone(),
        thread.blob_urls.clone(),
        thread.xhr_streams.clone(),
        thread.media_players.clone(),
        root.page_agent.clone(),
        root.dom_agent.clone(),
        root.network_agent.clone(),
        page.own_history_entries.clone(),
        Rc::clone(&thread.opened_roots),
        root.pending_input.clone(),
        Rc::clone(&root.pending_input_drawn),
    ));
    for session in &root.devtools_sessions {
        let state = root.devtools_states.engine(session);
        lr.devtools_attach(
            session.clone(),
            devtools_send(&root.to_browser, &root.devtools_states, session),
            state.as_deref(),
        );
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
    #[expect(
        clippy::let_underscore_must_use,
        reason = "legacy unhandled send result"
    )]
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
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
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
    views: Rc<DevToolsViews>,
    /// The process's way to the browser, which answers the frames the
    /// browser asks for while script is paused.
    to_browser: BrowserSender,
    /// The frame can't be drawn in this pause: the operation that called
    /// the paused script holds the layout (script paused in a
    /// `ResizeObserver` callback in the middle of the frame's layout).
    cannot_render: Cell<bool>,
}

impl DevToolsQueueHandle {
    /// Tells the browser script paused, or runs again: what the renderer
    /// doesn't answer while it is paused doesn't count it as not
    /// responding. A browser that has gone hears nothing.
    fn tell_paused(&self, paused: bool) {
        // Refused only as the renderer ends for its full queue.
        if let Err(error) = self
            .to_browser
            .send(RendererHostMsg::ScriptPaused { paused })
        {
            tracing::debug!(?error, paused, "the browser didn't hear script paused");
        }
    }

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
        let Some(view) = self.views.for_session(session) else {
            return false;
        };
        let previous = page.root();
        if let Some(root_frame) = view.root_frame {
            page.show_root(root_frame);
        }
        let answer = view
            .page_agent
            .dispatch(session, message)
            .or_else(|| view.network_agent.dispatch(session, message))
            .or_else(|| view.log_agent.dispatch(session, message))
            .or_else(|| {
                let answer = view.dom_agent.dispatch(session, message, page)?;
                view.css_agent.dom_answered(session, page);
                page.dom()
                    .set_dom_changes_wanted(self.views.any_dom_enabled());
                Some(answer)
            })
            .or_else(|| view.css_agent.dispatch(session, message, page))
            .or_else(|| view.overlay_agent.dispatch(session, message, page));
        page.show_root(previous);
        let Some(answer) = answer else {
            return false;
        };
        view.devtools_states.tell(
            session,
            view.devtools_states.engine(session),
            agents_state(
                &view.page_agent,
                &view.network_agent,
                &view.log_agent,
                &view.dom_agent,
                &view.css_agent,
                &view.overlay_agent,
                session,
            ),
        );
        send_answer(&view.to_browser, session, &answer);
        true
    }

    fn dispatched(&self, session: &str, state: Vec<u8>) {
        let Some(view) = self.views.for_session(session) else {
            return;
        };
        view.devtools_states.tell(
            session,
            Some(state),
            agents_state(
                &view.page_agent,
                &view.network_agent,
                &view.log_agent,
                &view.dom_agent,
                &view.css_agent,
                &view.overlay_agent,
                session,
            ),
        );
    }

    fn paused(&self, page: &mut dyn dom_api::DevToolsPage) {
        self.cannot_render.set(Self::frame(page).is_none());
        if let Some(view) = self.views.for_root_frame(page.root()) {
            view.dom_agent.take_changes(page.dom());
        }
        self.tell_paused(true);
    }

    fn resumed(&self) {
        self.tell_paused(false);
    }

    /// What the last command changed told (the DOM's changes), and a frame
    /// asked for if there is something to draw (the DOM changed since the
    /// last, or the overlay) or a frame waited for (`RequestVisualState`'s);
    /// none otherwise, so a pause with nothing changing draws nothing.
    fn waiting(&self, page: &mut dyn dom_api::DevToolsPage) {
        let previous = page.root();
        for view in self.views.all_views() {
            view.dom_agent.take_changes(page.dom());
            let Some(root_frame) = view.root_frame else {
                continue;
            };
            page.show_root(root_frame);
            let Some((dom, frame)) = Self::frame(page) else {
                continue;
            };
            let widget = &mut frame.widget;
            let needs = dom.read(|cx| cx.tree_version()) != widget.rendered_tree_version
                || view.overlay_agent.showing()
                || view.overlay_agent.version() != widget.overlay_version
                || !widget.pending_visual_states.is_empty();
            widget.layer_tree_host.set_needs_begin_main_frame(needs);
        }
        page.show_root(previous);
    }

    /// The rendering's next task while script is paused: a main frame drawn
    /// as the page is (its lifecycle, the overlay, the commit; none of the
    /// steps that run script: animation frames, resize observers), or a
    /// frame asked for.
    fn render(&self, page: &mut dyn dom_api::DevToolsPage) {
        let Some(task) = self.scheduler.try_next(TaskQueues::RENDERING) else {
            return;
        };
        // What answers a frame asked for, made as its task is taken: one
        // dropped by a return below tells the browser it failed.
        let (target, answer) = match &task {
            MainThreadTask::Compositor { local_root, .. } => (*local_root, None),
            MainThreadTask::Browser { local_root, msg } => {
                let RendererMsg::RequestVisualState { request_id } = **msg else {
                    return;
                };
                let answer = super::browser_request(&self.to_browser, *local_root, request_id);
                let Some(local_root) = *local_root else {
                    return;
                };
                (local_root, Some(answer))
            }
            _ => return,
        };
        let Some(view) = self.views.for_token(target) else {
            return;
        };
        if let MainThreadTask::Compositor {
            task: compositor::ToMainThread::RasterFailed { message, count },
            ..
        } = task
        {
            view.log_agent
                .add(super::log_agent::LogEntry::raster_failed(
                    super::log_agent::RasterFailed::Tile,
                    &raster::RasterFailure { message, count },
                    "",
                ));
            return;
        }
        let Some(root_frame) = view.root_frame else {
            return;
        };
        let previous = page.root();
        page.show_root(root_frame);
        let Some((dom, frame)) = Self::frame(page) else {
            page.show_root(previous);
            if root_frame == previous {
                // Left for after the pause.
                self.cannot_render.set(true);
            }
            return;
        };
        if let Some(answer) = answer {
            frame
                .widget
                .pending_visual_states
                .push(super::visual_state_promise(answer));
            frame
                .widget
                .layer_tree_host
                .set_needs_begin_main_frame(true);
            page.show_root(previous);
            return;
        }
        match task {
            MainThreadTask::Compositor {
                task: compositor::ToMainThread::BeginMainFrame { scroll, .. },
                ..
            } => {
                let _span = trace_event::trace_event!("ProxyMain::BeginMainFrame", paused = true);
                if let Some(scroll) = &scroll
                    && frame.view.document_id() == scroll.document
                {
                    frame.view.apply_compositor_scroll(scroll);
                }
                super::documents::update_lifecycle_and_layers(
                    dom,
                    frame,
                    &view.overlay_agent,
                    &view.css_agent,
                    None,
                    false,
                );
                let widget = &mut frame.widget;
                let mut promises = std::mem::take(&mut widget.pending_input_acks);
                promises.append(&mut widget.pending_visual_states);
                widget.layer_tree_host.commit(promises);
            }
            _ => unreachable!("the rendering's queue has main frames and frames asked for"),
        }
        page.show_root(previous);
    }
}

/// The `id` and `method` of a command, as JSON.
fn command_of(message: &str) -> Option<(serde_json::Value, String)> {
    let command: serde_json::Value = serde_json::from_str(message).ok()?;
    let id = command.get("id")?.clone();
    let method = command.get("method")?.as_str()?.to_owned();
    Some((id, method))
}

/// `Page.SecureContextType` of a document at `url`, whose browser-computed
/// secure-context flag is `is_secure_context`, in a frame whose local parent
/// (when in the same renderer) is `parent` (Blink's `SecureContextMode`).
pub(super) fn secure_context(
    url: &str,
    is_secure_context: bool,
    parent: Option<&'static str>,
) -> &'static str {
    let Ok(parsed) = Url::parse(url) else {
        return "InsecureScheme";
    };
    let is_local = matches!(parsed.scheme(), "data" | "blob")
        || (parsed.scheme() == "about" && matches!(parsed.path(), "blank" | "srcdoc"));
    if is_local {
        if is_secure_context {
            if let Some(p @ ("Secure" | "SecureLocalhost")) = parent {
                return p;
            }
            if parsed.scheme() == "blob"
                && Url::parse(parsed.path()).is_ok_and(|inner| site::is_localhost_url(&inner))
            {
                return "SecureLocalhost";
            }
            return "Secure";
        }
        if parent.is_some()
            || (parsed.scheme() == "blob"
                && Url::parse(parsed.path())
                    .is_ok_and(|inner| site::is_potentially_trustworthy_url(&inner)))
        {
            return "InsecureAncestor";
        }
        return "InsecureScheme";
    }
    if site::is_localhost_url(&parsed) {
        return if is_secure_context {
            "SecureLocalhost"
        } else {
            "InsecureAncestor"
        };
    }
    if site::is_potentially_trustworthy_url(&parsed) {
        return if is_secure_context {
            "Secure"
        } else {
            "InsecureAncestor"
        };
    }
    "InsecureScheme"
}

/// What each DevTools session has on, as last told to the browser
/// (`RendererHostMsg::DevToolsSessionState`, Blink's session state
/// updates): told again only once a command changed it. The render
/// thread's and the engine's DevTools queue's, which answers commands while
/// script is paused, as the agents are (`Rc`).
pub(super) struct SessionStates {
    to_browser: BrowserSender,
    told: RefCell<HashMap<String, DevToolsSessionStatePayload>>,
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
        let payload = DevToolsSessionStatePayload {
            agents,
            engine: engine.map(Into::into),
        };
        if !payload.is_within_limits() {
            tracing::warn!(
                session,
                bytes = payload.bytes(),
                agents = payload.agents.len(),
                limit = DevToolsSessionState::MAX_BYTES,
                max_agents = DevToolsSessionState::MAX_AGENTS,
                "DevTools session state exceeds limits; keeping last valid snapshot"
            );
            return;
        }
        let mut told = self.told.borrow_mut();
        if told.get(session) == Some(&payload) {
            return;
        }
        let Ok(state) = DevToolsSessionState::try_encode(&payload) else {
            tracing::warn!(
                session,
                bytes = payload.bytes(),
                "DevTools session state exceeds wire budget; keeping last valid snapshot"
            );
            return;
        };
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::DevToolsSessionState {
            session: session.to_owned(),
            state,
        });
        told.insert(session.to_owned(), payload);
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
    fn restored(&self, session: &str, state: DevToolsSessionStatePayload) {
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

#[cfg(test)]
mod tests {
    use super::secure_context;

    #[test]
    fn secure_context_type_respects_browser_flag_and_local_parent() {
        assert_eq!(secure_context("", false, None), "InsecureScheme");
        assert_eq!(
            secure_context("https://example.test/", true, None),
            "Secure"
        );
        // OOPIF `https:` child under a remote `http:` ancestor (`parent == None`).
        assert_eq!(
            secure_context("https://example.test/", false, None),
            "InsecureAncestor"
        );
        assert_eq!(
            secure_context("http://127.0.0.1:8000/", true, None),
            "SecureLocalhost"
        );
        assert_eq!(
            secure_context("http://localhost:8000/", false, None),
            "InsecureAncestor"
        );
        assert_eq!(
            secure_context("http://example.test/", false, None),
            "InsecureScheme"
        );
        assert_eq!(
            secure_context("http://example.test/", false, Some("Secure")),
            "InsecureScheme"
        );
        assert_eq!(secure_context("file:///tmp/a.html", true, None), "Secure");
        assert_eq!(
            secure_context("file:///tmp/a.html", false, None),
            "InsecureAncestor"
        );
        assert_eq!(secure_context("about:demo", false, None), "InsecureScheme");
        // Local schemes preserve `SecureLocalhost` from a local parent.
        assert_eq!(
            secure_context("data:text/html,hi", true, Some("SecureLocalhost")),
            "SecureLocalhost"
        );
        assert_eq!(
            secure_context("about:srcdoc", true, Some("Secure")),
            "Secure"
        );
        assert_eq!(
            secure_context("about:blank", false, Some("InsecureScheme")),
            "InsecureAncestor"
        );
        assert_eq!(secure_context("about:blank", false, None), "InsecureScheme");
        assert_eq!(
            secure_context("blob:http://localhost:8000/id", true, None),
            "SecureLocalhost"
        );
        assert_eq!(
            secure_context("blob:https://example.test/id", false, None),
            "InsecureAncestor"
        );
        assert_eq!(
            secure_context("blob:http://example.test/id", false, None),
            "InsecureScheme"
        );
        assert_eq!(secure_context("blob:null/id", true, None), "Secure");
    }

    #[test]
    fn session_states_skips_oversized_state_and_keeps_last_valid_snapshot() {
        use super::{DevToolsSessionState, RendererHostMsg, SessionStates};

        let (tx, rx) = crossbeam_channel::unbounded();
        let states = SessionStates::new(tx.into());

        // Valid state under MAX_BYTES is sent and cached.
        states.tell("s1", None, vec![("Page".to_owned(), "{}".to_owned())]);
        let first: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert_eq!(first.len(), 1);
        assert!(matches!(
            &first[0],
            RendererHostMsg::DevToolsSessionState { session, state }
                if session == "s1" && state.decode().is_ok_and(|p| p.agents.len() == 1)
        ));

        // Oversized state (> 1 MiB) is skipped without sending or clobbering `told`.
        let huge = "x".repeat(DevToolsSessionState::MAX_BYTES + 1);
        states.tell("s1", None, vec![("Overlay".to_owned(), huge)]);
        assert!(
            rx.try_iter().next().is_none(),
            "oversized DevToolsSessionState must not be sent to browser"
        );

        // Sending the previous valid snapshot again is deduplicated because `told` kept it.
        states.tell("s1", None, vec![("Page".to_owned(), "{}".to_owned())]);
        assert!(rx.try_iter().next().is_none());

        // Once the state shrinks back within MAX_BYTES, syncing resumes.
        states.tell(
            "s1",
            Some(vec![1, 2, 3]),
            vec![("Page".to_owned(), "{}".to_owned())],
        );
        let resumed: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert_eq!(resumed.len(), 1);
        assert!(matches!(
            &resumed[0],
            RendererHostMsg::DevToolsSessionState { session, state }
                if session == "s1"
                    && state
                        .decode()
                        .is_ok_and(|p| p.engine.as_deref() == Some(&[1, 2, 3][..]))
        ));
    }

    #[test]
    fn renderer_dom_sink_dispatches_canvas_encode_and_image_bitmap_immediately() {
        use std::sync::Arc;
        use std::time::Duration;

        use canvas::bitmap::{ImageBitmapOptions, ImageBitmapSourceData};
        use canvas::export::{ExportBitmap, ImageEncoding};

        use super::{BrowserSender, MainThreadScheduler, MainThreadTask, TaskQueues};

        let scheduler = Arc::new(MainThreadScheduler::default());
        let (tx, _rx) = crossbeam_channel::unbounded();
        let to_browser = BrowserSender::from(tx);
        let blob_transport = Arc::new(crate::blob::RendererBlobTransport::new(
            to_browser.clone(),
            Arc::new(protocol::request::RequestIds::default()),
        ));
        let blob_readers = crate::blob::BlobReaderManager::new(
            Arc::clone(&blob_transport),
            None,
            Arc::new(|_| {}),
            Box::new(|_, _| {}),
        );
        let websockets = crate::websocket::WebSocketManager::new(
            to_browser.clone(),
            blob_readers,
            None,
            Arc::new(|| {}),
        );
        let event_sources = crate::eventsource::EventSourceManager::new(
            to_browser.clone(),
            None,
            Box::new(|| 1),
            Arc::new(|_| {}),
            Box::new(|| {}),
            crate::resource_timing::LoadTimings::default(),
        );
        let sink = super::RendererDomSink {
            crypto_worker: Arc::new(crate::crypto_worker::CryptoWorker::new(Arc::clone(
                &scheduler,
            ))),
            canvas_encoder: Arc::new(crate::canvas_encoder::CanvasEncoder::new(Arc::clone(
                &scheduler,
            ))),
            websockets,
            event_sources,
            to_browser,
            blob_transport,
        };

        let mut dom = dom::Dom::new();
        dom.set_sink(Box::new(sink));
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);
            let bitmap = ExportBitmap {
                size: (1, 1),
                pixels: gfx::ImageData::decoded(gfx::Size::new(1, 1), vec![255, 0, 0, 255]),
                alpha: gfx::AlphaType::Opaque,
            };
            let _ = cx.request_offscreen_canvas_blob(ctx, Some(bitmap), ImageEncoding::Png);
            let _ = cx.request_image_bitmap(
                ctx,
                ImageBitmapSourceData::Blank {
                    size: (2, 2),
                    background: [0, 0, 0, 255],
                    origin_clean: true,
                },
                ImageBitmapOptions::default(),
            );
        });

        let mut got_encoded = false;
        let mut got_bitmap = false;
        for _ in 0..2 {
            let task = scheduler
                .next(TaskQueues::ALL, Some(Duration::from_secs(5)))
                .expect("canvas job completes immediately without after_task drain");
            match task {
                MainThreadTask::CanvasEncoded { id, file } => {
                    assert_eq!(id, 1);
                    assert!(file.is_some_and(|bytes| !bytes.is_empty()));
                    got_encoded = true;
                }
                MainThreadTask::ImageBitmapReady { id, bitmap } => {
                    assert_eq!(id, 1);
                    assert_eq!(bitmap.map(|b| b.size), Some((2, 2)));
                    got_bitmap = true;
                }
                _ => panic!("unexpected main thread task"),
            }
        }
        assert!(got_encoded && got_bitmap);
    }
}
