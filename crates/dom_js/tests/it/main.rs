//! `dom_js`'s integration tests, one binary.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod abort;
mod activation;
mod bench;
mod blobs;
mod broadcast_channel;
mod buffers;
mod canvas;
mod clipboard;
mod collections;
mod conditional_features;
mod cross_origin;
mod csp;
mod css_style;
mod custom_elements;
mod details;
mod devtools;
mod dialog;
mod document_all;
mod document_domain;
mod document_write;
mod documents;
mod dom_core;
mod editing;
mod encoding;
mod engine;
mod env;
mod event_interfaces;
mod events;
mod eventsource;
mod exceptions;
mod fetch;
mod files;
mod font_loading;
mod form_data;
mod form_submission;
mod form_values;
mod forms;
mod frames;
mod fullscreen;
mod geometry;
mod handlers;
mod headers;
mod history;
mod html_elements;
mod idle;
mod images;
mod ime;
mod import_maps;
mod indexed_db_failures;
mod indexed_query;
mod info_front;
mod inner_text;
mod intersection_observers;
mod json_css_modules;
mod links;
mod markup;
mod media_elements;
mod media_queries;
mod media_source;
mod messages;
mod multi_local_root;
mod mutation_observer;
mod named_properties;
mod navigations;
mod navigator;
mod navigator_apis;
mod navigator_clipboard;
mod navigator_plugins;
mod node_tree;
mod notifications;
mod origin_agent_cluster;
mod origins;
mod performance;
mod permissions;
mod permissions_policy;
mod popover;
mod queries;
mod ranges;
mod realms;
mod remote_frame;
mod remote_message;
mod remote_navigation;
mod remote_opener;
mod remote_window;
mod reporting;
mod resize_observers;
mod reveal;
mod screen;
mod script_members;
mod scripts;
mod scrolling;
mod select;
mod selections;
mod send_beacon;
mod shadow_dom;
mod shared_memory;
mod simple_dialogs;
mod sri;
mod storage_access;
mod storage_manager;
mod streams;
mod strings;
mod style_sheets;
mod svg;
mod svg_geometry;
mod tasks;
mod termination;
mod text_controls;
mod text_tracks;
mod timers;
mod ui_events;
mod urls;
mod user_agent_data;
mod validity;
mod web_animations;
mod web_crypto;
mod webdriver;
mod webgl;
mod websocket;
mod window;
mod window_named;
mod window_open;
mod worker;
mod wrappers;
mod xml_pipeline;
mod xpath;

// Forced GCs: `--expose-gc` lets a test ask V8 for one.
::bindings::initialize_v8_before_main!("--expose-gc");

/// The engine's child frames, parents before their children, each parent's
/// in the order it made them: as the host asks for them
/// (`ScriptEngine::child_frames`).
pub(crate) fn child_frames(engine: &mut TestEngine) -> Vec<dom_api::FrameId> {
    let mut frames = Vec::new();
    let mut parents = std::collections::VecDeque::from([engine.top_frame()]);
    while let Some(parent) = parents.pop_front() {
        for child in engine.child_frames(parent) {
            frames.push(child);
            parents.push_back(child);
        }
    }
    frames
}

/// An engine as a host's thread runs it: its DOM's tasks' tokens go into a
/// scheduler of its own (`dom::TaskTokens`), and each due one is run by its
/// number (`ScriptEngine::run_dom_task`), as the renderer's main thread
/// runs them. The engine's own calls through it, as one.
pub(crate) struct TestEngine {
    engine: dom_js::V8Engine,
    page: dom_api::PageId,
    root: dom_api::FrameId,
    local_token: dom_api::LocalFrameToken,
    tokens: dom::TaskTokens,
}

impl TestEngine {
    pub(crate) fn new(settings: dom_api::EngineSettings) -> Self {
        let local = dom_api::new_frame_token();
        Self::with_tokens(settings, local, dom_api::DevToolsFrameToken(local.0))
    }

    pub(crate) fn with_tokens(
        settings: dom_api::EngineSettings,
        local_token: dom_api::LocalFrameToken,
        devtools_token: dom_api::DevToolsFrameToken,
    ) -> Self {
        use dom_api::ScriptEngine;
        let mut engine = dom_js::V8Engine::new(settings);
        let tokens = dom::TaskTokens::new();
        engine.dom_mut().set_task_waker(tokens.waker());
        let page = engine.create_page();
        let root = engine.create_local_root(page, local_token, devtools_token);
        Self {
            engine,
            page,
            root,
            local_token,
            tokens,
        }
    }

    pub(crate) fn top_frame(&self) -> dom_api::FrameId {
        self.root
    }

    #[allow(dead_code, reason = "used by frame tests")]
    pub(crate) fn main_token(&self) -> dom_api::LocalFrameToken {
        self.local_token
    }

    /// Runs the tasks whose tokens are due now, each by its number, in the
    /// scheduler's order (those they queue wait for the next call, as the
    /// host's thread goes on to its other tasks): whether one ran.
    pub(crate) fn run_due_tasks(&mut self) -> bool {
        use dom_api::ScriptEngine;
        let mut ran = false;
        for number in self.tokens.take_due() {
            ran |= self.engine.run_dom_task(number);
        }
        ran
    }

    /// `run_due_tasks`, as if it were `at`.
    pub(crate) fn run_tasks_due_by(&mut self, at: std::time::Instant) -> bool {
        use dom_api::ScriptEngine;
        let mut ran = false;
        for number in self.tokens.take_due_by(at) {
            ran |= self.engine.run_dom_task(number);
        }
        ran
    }

    /// `run_due_tasks`, again until none ran.
    pub(crate) fn run_all_due_tasks(&mut self) {
        while self.run_due_tasks() {}
    }
}

/// Single-page / single-local-root convenience forwards for existing tests.
#[allow(dead_code, reason = "each test file uses some")]
impl TestEngine {
    pub(crate) fn set_layout(&mut self, layout: Box<dyn dom_api::FrameLayout>) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .set_layout(layout);
    }

    pub(crate) fn take_layout(&mut self) -> Option<Box<dyn dom_api::FrameLayout>> {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .take_layout()
    }

    pub(crate) fn dom_and_layout(
        &mut self,
    ) -> (&mut dom::Dom, Option<&mut dyn dom_api::FrameLayout>) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .into_dom_and_layout()
    }

    pub(crate) fn set_page_focused(&mut self, focused: bool) {
        dom_api::ScriptEngine::set_page_focused(&mut self.engine, self.page, focused);
    }

    pub(crate) fn set_page_visible(&mut self, visible: bool) {
        dom_api::ScriptEngine::set_page_visible(&mut self.engine, self.page, visible);
    }

    pub(crate) fn set_session_history(&mut self, history: dom::SessionHistory) {
        dom_api::ScriptEngine::set_session_history(&mut self.engine, self.page, history);
    }

    pub(crate) fn handle_mouse(&mut self, input: &dom_api::MouseInput) -> dom_api::CursorKeyword {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .handle_mouse(input)
    }

    pub(crate) fn recompute_under_mouse(&mut self) -> Option<dom_api::CursorKeyword> {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .recompute_under_mouse()
    }

    pub(crate) fn mouse_leave(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .mouse_leave();
    }

    pub(crate) fn handle_wheel(&mut self, input: &dom_api::WheelInput) -> bool {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .handle_wheel(input)
    }

    pub(crate) fn handle_key(&mut self, input: &dom_api::KeyInput) -> dom_api::EngineKeyResult {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .handle_key(input)
    }

    pub(crate) fn handle_clipboard_paste(&mut self, text: Option<&str>) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .handle_clipboard_paste(text);
    }

    pub(crate) fn set_initial_focus(&mut self, reverse: bool) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .advance_focus(dom_api::AdvanceFocusFrom::Parent, reverse);
    }

    pub(crate) fn popup_menu_closed(&mut self, select: dom::NodeId, result: dom_api::PopupResult) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .popup_menu_closed(select, result);
    }

    pub(crate) fn has_animation_frames(&mut self) -> bool {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .has_animation_frames()
    }

    pub(crate) fn animations_want_frames(&mut self) -> bool {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .animations_want_frames()
    }

    pub(crate) fn frames_in_tree_order(&mut self) -> Vec<dom_api::FrameId> {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .frames_in_tree_order()
    }

    pub(crate) fn frames(&mut self) -> Vec<dom_api::FrameId> {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .frames()
    }

    pub(crate) fn documents_in_tree_order(&mut self) -> Vec<dom::NodeId> {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .documents_in_tree_order()
    }

    pub(crate) fn begin_rendering_update(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .begin_rendering_update();
    }

    pub(crate) fn end_rendering_update(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .end_rendering_update();
    }

    pub(crate) fn run_animation_frames(&mut self, frame_time: std::time::Instant) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .run_animation_frames(frame_time);
    }

    pub(crate) fn flush_autofocus_candidates(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .flush_autofocus_candidates();
    }

    pub(crate) fn run_focus_fixup(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .run_focus_fixup();
    }

    pub(crate) fn take_frames_changed(&mut self) -> bool {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .take_frames_changed()
    }

    pub(crate) fn set_input_monitor(&mut self, monitor: Box<dyn dom_api::InputMonitor>) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .bind_hosts(dom_api::LocalRootHostBundle {
                input_monitor: Some(monitor),
                ..Default::default()
            });
    }

    pub(crate) fn set_storage_host(&mut self, host: Box<dyn dom_api::StorageHost>) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                storage_host: Some(host),
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_cookie_host(&mut self, host: Box<dyn dom_api::CookieHost>) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                cookie_host: Some(host),
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_worker_host(&mut self, host: Box<dyn dom_api::WorkerHost>) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                common: dom_api::CommonThreadHosts {
                    worker_host: Some(host),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_console_sink(&mut self, sink: dom_api::ConsoleSink) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                common: dom_api::CommonThreadHosts {
                    console_sink: Some(sink),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_platform_task_waker(&mut self, waker: dom_api::PlatformTaskWaker) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                common: dom_api::CommonThreadHosts {
                    platform_task_waker: Some(waker),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_port_bridge(&mut self, bridge: std::sync::Arc<dyn dom_api::PortBridge>) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                port_bridge: Some(bridge),
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_stream_sink(&mut self, sink: Box<dyn dom_api::StreamSink>) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                common: dom_api::CommonThreadHosts {
                    stream_sink: Some(sink),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_indexed_db_sink(&mut self, sink: Box<dyn dom_api::IndexedDbSink>) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                common: dom_api::CommonThreadHosts {
                    indexed_db_sink: Some(sink),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_indexed_db_ids(&mut self, ids: dom_api::IndexedDbIds) {
        dom_api::ScriptEngine::bind_thread_hosts(
            &mut self.engine,
            dom_api::MainThreadHostBundle {
                common: dom_api::CommonThreadHosts {
                    indexed_db_ids: Some(ids),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }

    pub(crate) fn set_load_sink(&mut self, sink: Box<dyn dom_api::LoadSink>) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .bind_hosts(dom_api::LocalRootHostBundle {
                load_sink: Some(sink),
                ..Default::default()
            });
    }

    pub(crate) fn set_frame_client(&mut self, client: Box<dyn dom_api::FrameClient>) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .bind_hosts(dom_api::LocalRootHostBundle {
                frame_client: Some(client),
                ..Default::default()
            });
    }

    pub(crate) fn send_image_fetches(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .send_image_fetches();
    }

    pub(crate) fn send_script_fetches(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .send_script_fetches();
    }

    pub(crate) fn send_sheet_fetches(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .send_sheet_fetches();
    }

    pub(crate) fn tell_title(&mut self) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .tell_title();
    }

    pub(crate) fn devtools_attach(
        &mut self,
        session_id: String,
        send: dom_api::DevToolsSend,
        state: Option<&[u8]>,
    ) {
        dom_api::ScriptEngine::local_root(&mut self.engine, self.root)
            .expect("local root")
            .devtools_attach(session_id, send, state);
    }

    pub(crate) fn devtools_page(&mut self) -> Box<dyn dom_api::DevToolsPage + '_> {
        dom_api::ScriptEngine::local_root_devtools_page(&mut self.engine, self.root)
    }

    pub(crate) fn run_classic_script(
        &mut self,
        frame: dom_api::FrameId,
        script: &dom_api::ClassicScript<'_>,
    ) {
        dom_api::ScriptEngine::run_classic_script(&mut self.engine, frame, script);
    }

    pub(crate) fn create_window(
        &mut self,
        frame: dom_api::FrameId,
        url: &str,
        time_origin: std::time::Instant,
    ) -> Option<dom::NodeRoot> {
        dom_api::ScriptEngine::create_window(&mut self.engine, frame, url, time_origin)
    }

    /// `create_window`, the document of `source`'s origin: an
    /// `about:blank` its initiator navigated the frame to.
    pub(crate) fn create_window_of_origin(
        &mut self,
        frame: dom_api::FrameId,
        url: &str,
        source: &dom::NodeRoot,
    ) -> Option<dom::NodeRoot> {
        dom_api::ScriptEngine::create_sandboxed_window(
            &mut self.engine,
            frame,
            url,
            std::time::Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            dom_api::is_url_potentially_trustworthy(url),
            true,
            Some(source),
        )
    }

    pub(crate) fn document_ready(
        &mut self,
        frame: dom_api::FrameId,
        readiness: dom_api::DocumentReadiness,
    ) {
        dom_api::ScriptEngine::document_ready(&mut self.engine, frame, readiness);
    }

    pub(crate) fn webdriver_element_property(
        &mut self,
        frame: dom_api::FrameId,
        element: dom::NodeId,
        name: &str,
    ) -> Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError> {
        dom_api::ScriptEngine::webdriver_element_property(&mut self.engine, frame, element, name)
    }

    pub(crate) fn has_resize_observations(&mut self, frame: dom_api::FrameId) -> bool {
        dom_api::ScriptEngine::has_resize_observations(&mut self.engine, frame)
    }

    pub(crate) fn unload_document(
        &mut self,
        frame: dom_api::FrameId,
    ) -> Option<(std::time::Instant, std::time::Instant)> {
        dom_api::ScriptEngine::unload_document(&mut self.engine, frame)
    }

    pub(crate) fn execute_webdriver_script(
        &mut self,
        frame: dom_api::FrameId,
        id: u64,
        body: &str,
        args: &[dom_api::WebDriverValue],
        is_async: bool,
    ) -> Result<(), dom_api::WebDriverScriptError> {
        dom_api::ScriptEngine::execute_webdriver_script(
            &mut self.engine,
            frame,
            id,
            body,
            args,
            is_async,
        )
    }

    pub(crate) fn child_frames(&mut self, frame: dom_api::FrameId) -> Vec<dom_api::FrameId> {
        dom_api::ScriptEngine::child_frames(&mut self.engine, frame)
    }
}

impl std::ops::Deref for TestEngine {
    type Target = dom_js::V8Engine;

    fn deref(&self) -> &dom_js::V8Engine {
        &self.engine
    }
}

impl std::ops::DerefMut for TestEngine {
    fn deref_mut(&mut self) -> &mut dom_js::V8Engine {
        &mut self.engine
    }
}
