//! A listener or a timer called (`ScriptHost`, Blink's
//! `JSEventListener::InvokeInternal` and `ScheduledAction::Execute`): out
//! of any operation of the DOM. A listener's callback is a function called
//! with the event's current target as `this`, or an object whose
//! `handleEvent` is (WebIDL's "call a user object's operation"), the event
//! its argument; a timer's is a function called with its window as `this`
//! and its arguments. What either throws is reported at the window of the
//! callback's realm (HTML's "report an exception": an `ErrorEvent`), not
//! rethrown: the dispatch, or the timers, go on.

use dom::{ErrorInfo, ObjectRef, ObjectRoot, Timer, Window};
use dom_api::{ApiCx, Reported, ScriptHost};
use elise::Persistent;

use crate::front::{dictionary, wrapper_of};
use crate::state::{self, Scope};
use crate::templates::string;

/// A wrapper there is, or the object (and its interface) to wrap.
pub(crate) enum Have<'s> {
    Wrapper(v8::Local<'s, v8::Object>),
    Make(ObjectRoot, usize),
}

// Inlined: a listener's call takes two (the target's, the event's), and
// with the observers' callbacks calling it too it no longer was.
#[inline(always)]
pub(crate) fn have<'s, 'gc>(
    no_gc: &mut bindings::NoGc<'_, 's, '_>,
    cx: &dom::Cx<'_, 'gc>,
    object: ObjectRef<'gc>,
) -> Have<'s> {
    match no_gc.wrapper(cx.object_wrapper_edge(object)) {
        Some(wrapper) => Have::Wrapper(wrapper),
        None => Have::Make(
            cx.root_object(object),
            dom_api::interface_of(&ApiCx::new(cx), object),
        ),
    }
}

pub(crate) fn wrap<'s>(scope: &mut Scope<'_, 's, '_>, have: Have<'s>) -> v8::Local<'s, v8::Object> {
    match have {
        Have::Wrapper(wrapper) => wrapper,
        Have::Make(object, interface) => wrapper_of(scope, &object, interface),
    }
}

/// Whether the isolate's script is being stopped (`TerminateExecution`,
/// a worker's `terminate()`): what would call script back while script
/// that called the DOM is stopping returns at once instead, as V8 asks of
/// embedders (`--strict-termination-checks`) and Blink's listeners check
/// (`JSBasedEventListener::Invoke`). Only there: script a task calls back
/// with none under it is never stopped as it starts (V8 ends a stop as the
/// outermost `TryCatch` ends, and one asked for from another thread waits
/// for script to run).
pub(crate) fn stopped(scope: &v8::Isolate) -> bool {
    scope.is_execution_terminating()
}

/// V8 as the DOM's script host out of any member's call: what runs the
/// timers (`run_dom_task`), reports an exception (the `error` event's
/// listeners) and a rejection; the values it stores, V8's.
pub(crate) struct Host<'a, 'b, 's, 'i> {
    pub(crate) scope: &'a mut Scope<'b, 's, 'i>,
}

/// What the frames' operations ask of V8 as frames are made and go.
impl dom_api::FrameHost for Host<'_, '_, '_, '_> {
    fn terminate_workers(&mut self, documents: &[dom::NodeRoot]) {
        let (state, _) = self.scope.state_mut();
        crate::frames::terminate_workers(state, documents);
    }

    fn realms_gone(&mut self, removed: &[crate::frames::Frame]) {
        crate::frames::realms_gone(self.scope, removed);
    }

    fn local_root_gone(
        &mut self,
        root: dom_api::FrameId,
        data: &dom_api::LocalRootData<crate::frames::V8Frames>,
    ) {
        crate::frames::local_root_gone(self.scope, root, data.engine.context_group);
    }

    fn unload_frame_document(&mut self, frame: dom_api::FrameId, document: &dom::NodeRoot) {
        crate::frames::unload_frame_document(self.scope, frame, document);
    }

    fn window_leaving(&mut self, frame: dom_api::FrameId) {
        crate::frames::window_leaving(self.scope, frame);
    }

    fn realm_left(&mut self, frame: dom_api::FrameId, is_local_root: bool) {
        crate::frames::realm_left(self.scope, frame, is_local_root);
    }

    fn forget_promises(&mut self, promises: &[u64]) {
        let (state, _) = self.scope.state_mut();
        for promise in promises {
            state.when_defined.remove(promise);
        }
    }

    fn make_remote_window_proxy(
        &mut self,
        window: &Persistent<dom::RemoteWindow>,
        replaced: Option<&crate::frames::Realm>,
    ) {
        crate::frames::make_remote_window_proxy(self.scope, window, replaced);
    }

    fn script_on_stack(&mut self) -> bool {
        crate::frames::script_on_stack(self.scope)
    }

    fn code_generation_changed(&mut self, document: &dom::NodeRoot) {
        crate::conditional_features::code_generation_changed(self.scope, document);
    }
}

impl<'s> ScriptHost for Host<'_, '_, 's, '_> {
    type Value = v8::Local<'s, v8::Value>;
    /// None: no member that defines custom elements is called through it.
    type Callback = std::convert::Infallible;
    type Lifecycle = std::convert::Infallible;
    type Engine = crate::frames::V8Frames;

    fn send_fetches(&mut self) {
        crate::frames::send_fetches(self.scope);
    }

    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut crate::frames::Frames, &mut dom::Dom) -> R,
    ) -> R {
        let (state, _) = self.scope.state_mut();
        f(&mut state.frames, &mut state.dom)
    }

    fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
        crate::state::capture_stack(self.scope)
    }

    fn new_root_realms(&mut self) -> Option<crate::frames::RootRealms> {
        Some(crate::frames::new_root_realms(self.scope))
    }

    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        proxy_of: Option<&dom_api::WindowRoot>,
        origin: dom_api::RealmOrigin,
    ) -> (crate::frames::Realm, dom::NodeRoot) {
        crate::frames::create_realm(
            self.scope,
            cross_origin_isolated,
            is_secure_context,
            proxy_of,
            origin,
        )
    }

    fn realm_made(
        &mut self,
        realm: &crate::frames::Realm,
        local_root: dom_api::FrameId,
        is_local_root: bool,
        devtools: dom_api::DevToolsFrameToken,
        origin_of: &dom::NodeRoot,
    ) {
        crate::frames::realm_made(
            self.scope,
            realm,
            local_root,
            is_local_root,
            devtools,
            origin_of,
        );
    }

    fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let (state, _) = self.scope.state();
        state
            .dom
            .read(|cx| f(&ApiCx::with_layouts(cx, &state.layouts)))
    }

    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let (state, _) = self.scope.state_mut();
        let crate::state::State { dom, layouts, .. } = state;
        dom.mutate(|cx| f(&ApiCx::with_layouts(cx, layouts)))
    }

    /// Stores as strong edges of any value (an exception, a promise, a
    /// reason), which writing a traced handle allows in an operation.
    fn mutate_storing<R>(
        &mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut dyn FnMut(&elise::JsEdge, Self::Value)) -> R,
    ) -> R {
        let (state, mut no_gc) = self.scope.state_mut();
        state.dom.mutate(|cx| {
            f(&ApiCx::new(cx), &mut |edge, value| {
                no_gc.set_strong_value(edge, value)
            })
        })
    }

    fn call_listener(&mut self, event: &Persistent<dom::Event>, index: usize) {
        call_listener(self.scope, event, index, true);
    }

    fn compile_event_handler(&mut self, target: &dom::TargetRoot, event_type: dom::NameId) {
        crate::handlers::compile_event_handler(self.scope, target, event_type);
    }

    fn call_timer(&mut self, global: &dom::GlobalRoot, timer: &Persistent<Timer>) {
        // Its checkpoint is the caller's: the timer's nesting level goes
        // back to 0 first.
        call_function(self.scope, |scope| call_timer(scope, global, timer));
    }

    /// To the browser, through the client of the asking frame's local root.
    fn ask_remote_window(
        &mut self,
        target: [u8; 16],
        initiator: &dom::NodeRoot,
        ask: dom::RemoteWindowAsk,
    ) {
        let (state, _) = self.scope.state_mut();
        let document = state.dom.read(|cx| cx.node_id(initiator.get(cx.gc)));
        let Some(local_root) = state
            .frames
            .of_document(&state.dom, document)
            .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id))
        else {
            return;
        };
        if let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            let target = dom_api::RemoteFrameToken(target);
            match ask {
                dom::RemoteWindowAsk::Close => client.route_close_event(target),
                dom::RemoteWindowAsk::Focus => client.focus_page(target),
                dom::RemoteWindowAsk::FocusFrame => client.focus_remote_window(target),
            }
        }
    }

    /// To the browser, through the client of the asking frame's local root.
    fn navigate_remote(
        &mut self,
        target: [u8; 16],
        initiator: &dom::NodeRoot,
        url: &str,
        replace: bool,
        referrer_policy: dom::ReferrerPolicy,
    ) {
        let (state, _) = self.scope.state_mut();
        let (document, has_user_activation) = state.dom.read(|cx| {
            let initiator = initiator.get(cx.gc);
            (
                cx.node_id(initiator),
                cx.window_of(initiator)
                    .is_some_and(|window| cx.has_transient_activation(window)),
            )
        });
        let Some((token, local_root)) =
            state
                .frames
                .of_document(&state.dom, document)
                .and_then(|frame| {
                    Some((
                        state.frames.token(&state.dom, frame.id)?,
                        state.frames.local_root_of(&state.dom, frame.id)?,
                    ))
                })
        else {
            return;
        };
        if let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.navigate_remote(
                dom_api::RemoteFrameToken(target),
                token,
                url,
                replace,
                has_user_activation,
                referrer_policy,
            );
        }
    }

    fn navigate_remote_form(
        &mut self,
        target: [u8; 16],
        initiator: &dom::NodeRoot,
        url: &str,
        replace: bool,
        referrer_policy: dom::ReferrerPolicy,
        post: Option<(&str, &dom::BodyData)>,
    ) {
        let (state, _) = self.scope.state_mut();
        let (document, has_user_activation) = state.dom.read(|cx| {
            let initiator = initiator.get(cx.gc);
            (
                cx.node_id(initiator),
                cx.window_of(initiator)
                    .is_some_and(|window| cx.has_transient_activation(window)),
            )
        });
        let Some((token, local_root)) =
            state
                .frames
                .of_document(&state.dom, document)
                .and_then(|frame| {
                    Some((
                        state.frames.token(&state.dom, frame.id)?,
                        state.frames.local_root_of(&state.dom, frame.id)?,
                    ))
                })
        else {
            return;
        };
        if let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.navigate_remote_form(
                dom_api::RemoteFrameToken(target),
                token,
                url,
                replace,
                has_user_activation,
                referrer_policy,
                post,
            );
        }
    }

    /// To the browser, through the client of the poster's local root (of
    /// the engine's first, for a poster with no frame any more: the
    /// message still goes, of no source).
    fn forward_window_message(&mut self, message: dom_api::RemoteWindowMessage) {
        let (state, _) = self.scope.state_mut();
        let (target, source) = state.dom.read(|cx| {
            (
                cx.remote_window_token(message.target.get(cx.gc)),
                message
                    .source
                    .as_ref()
                    .map(|source| cx.node_id(cx.window_document(source.get(cx.gc)))),
            )
        });
        let source = source
            .and_then(|document| state.frames.of_document(&state.dom, document))
            .and_then(|frame| {
                Some((
                    state.frames.token(&state.dom, frame.id)?,
                    state.frames.local_root_of(&state.dom, frame.id)?,
                ))
            });
        // A window whose frame is gone has no one to hear it.
        let Some(target) = target else {
            return;
        };
        let Some(local_root) = source
            .map(|(_, local_root)| local_root)
            .or_else(|| state.frames.first_local_root())
        else {
            return;
        };
        let routed = dom_api::RoutedMessage {
            source: source.map(|(token, _)| token),
            source_origin: message.origin,
            target: dom_api::RemoteFrameToken(target),
            target_origin: message.target_origin,
            message: crate::serialize::into_transferable(message.payload, &*state.port_bridge),
        };
        if let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.route_message_event(routed);
        }
    }

    /// In the realm of the frame showing a window's document (the current
    /// one's for a window no frame shows, and a worker's global's: its
    /// isolate's one realm), its ports' wrappers made there.
    fn deserialize_message(
        &mut self,
        global: &dom::GlobalRoot,
        payload: dom::SerializedMessage,
        ports: &[Persistent<dom::EventTargetImpl>],
    ) -> Option<Self::Value> {
        let realm = match global {
            dom::GlobalRoot::Window(window) => {
                let (state, _) = self.scope.state();
                let document = state
                    .dom
                    .read(|cx| cx.node_id(cx.window_document(window.get(cx.gc))));
                state
                    .frames
                    .of_document(&state.dom, document)
                    .map(|frame| frame.engine.context.clone())
            }
            dom::GlobalRoot::WorkerGlobal(_) => None,
        };
        let scope = self.scope.scope();
        let context = match &realm {
            Some(realm) => v8::Local::new(scope, realm),
            None => scope.get_current_context(),
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let mut scope = crate::state::scope(scope)?;
        let user_port_count = ports.len().saturating_sub(payload.internal_port_count);
        let (user_ports, hidden_ports) = ports.split_at(user_port_count);
        let wrappers: Vec<_> = user_ports
            .iter()
            .map(|port| {
                let have = {
                    let (state, mut no_gc) = scope.state();
                    state
                        .dom
                        .read(|cx| have(&mut no_gc, cx, ObjectRef::EventTarget(port.get(cx.gc))))
                };
                let wrapper = wrap(&mut scope, have);
                v8::Global::new(scope.scope(), wrapper)
            })
            .collect();
        crate::serialize::deserialize_message(
            scope.scope(),
            payload,
            wrappers,
            hidden_ports.to_vec(),
        )
    }

    fn deserialize_broadcast_message(
        &mut self,
        global: &dom::GlobalRoot,
        payload: &dom::BroadcastMessageData,
    ) -> Option<Self::Value> {
        let realm = match global {
            dom::GlobalRoot::Window(window) => {
                let (state, _) = self.scope.state();
                let document = state
                    .dom
                    .read(|cx| cx.node_id(cx.window_document(window.get(cx.gc))));
                state
                    .frames
                    .of_document(&state.dom, document)
                    .map(|frame| frame.engine.context.clone())
            }
            dom::GlobalRoot::WorkerGlobal(_) => None,
        };
        let scope = self.scope.scope();
        let context = match &realm {
            Some(realm) => v8::Local::new(scope, realm),
            None => scope.get_current_context(),
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::serialize::deserialize_broadcast_message(scope, payload)
    }

    fn deliver_stream_port_message(
        &mut self,
        _: &dom::GlobalRoot,
        callback_id: u64,
        payload: Option<dom::SerializedMessage>,
    ) {
        crate::streams::deliver_stream_port_message(self.scope.scope(), callback_id, payload);
    }

    fn drop_stream_port(&mut self, callback_id: u64) {
        let (state, _) = self.scope.state_mut();
        state.caches.hosts.streams.drop_stream_port(callback_id);
    }

    fn websocket_message_value(
        &mut self,
        global: &dom::GlobalRoot,
        data: dom_api::typed::WebSocketMessageData,
    ) -> Option<Self::Value> {
        let realm = match global {
            dom::GlobalRoot::Window(window) => {
                let (state, _) = self.scope.state();
                let document = state
                    .dom
                    .read(|cx| cx.node_id(cx.window_document(window.get(cx.gc))));
                state
                    .frames
                    .of_document(&state.dom, document)
                    .map(|frame| frame.engine.context.clone())
            }
            dom::GlobalRoot::WorkerGlobal(_) => None,
        };
        let scope = self.scope.scope();
        let context = match &realm {
            Some(realm) => v8::Local::new(scope, realm),
            None => scope.get_current_context(),
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        match data {
            dom_api::typed::WebSocketMessageData::Text(text) => {
                v8::String::new(scope, &text).map(Into::into)
            }
            dom_api::typed::WebSocketMessageData::Blob(blob) => {
                let mut scope = crate::state::scope(scope)?;
                let have = {
                    let (state, mut no_gc) = scope.state();
                    state
                        .dom
                        .read(|cx| have(&mut no_gc, cx, ObjectRef::Blob(blob.get(cx.gc))))
                };
                Some(wrap(&mut scope, have).into())
            }
            dom_api::typed::WebSocketMessageData::ArrayBuffer(bytes) => {
                Some(bindings::new_array_buffer(scope, &bytes).into())
            }
        }
    }

    fn event_source_message_value(
        &mut self,
        global: &dom::GlobalRoot,
        data: String,
    ) -> Option<Self::Value> {
        self.websocket_message_value(global, dom_api::typed::WebSocketMessageData::Text(data))
    }

    fn call_animation_frame(
        &mut self,
        _: &dom::GlobalRoot,
        frame: &Persistent<dom::AnimationFrame>,
        time: f64,
    ) {
        run_callback(self.scope, |scope| {
            call_animation_frame(scope, frame, time, None)
        });
    }

    fn call_video_frame(
        &mut self,
        request: &Persistent<dom::AnimationFrame>,
        time: f64,
        metadata: Vec<(&'static str, dom_api::typed::DictValue)>,
    ) {
        run_callback(self.scope, |scope| {
            call_animation_frame(scope, request, time, Some(metadata))
        });
    }

    fn run_classic_script(
        &mut self,
        document: &dom::NodeRoot,
        script: &dom_api::ClassicScript<'_>,
    ) {
        run_script(self.scope, |scope| {
            crate::frames::run_classic_script(scope, document, script)
        });
    }

    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: dom_api::ModuleStart) {
        crate::modules::start_graph(self.scope, document, start);
    }

    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        crate::modules::register_import_map(self.scope, document, source, base_url);
    }

    fn send_sheet_fetches(&mut self, document: &dom::NodeRoot) {
        let state = self.scope.state_mut().0;
        let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some(root) = state
            .frames
            .of_document(&state.dom, id)
            .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id))
        else {
            return;
        };
        // The root's layout, for the media of the sheets: lent already (a
        // script run from within layout), a sheet's media count as
        // matching.
        let mut layout = state.layouts.lend_root(root);
        state
            .frames
            .send_sheet_fetches(&mut state.dom, layout.as_deref_mut(), root);
        state.layouts.restore_root(root, layout);
    }

    fn tell_lifecycle(&mut self, document: &dom::NodeRoot, event: dom_api::DocumentLifecycle) {
        let state = self.scope.state_mut().0;
        let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        if let Some(frame) = state
            .frames
            .of_document(&state.dom, id)
            .map(|frame| frame.id)
        {
            state.frames.tell_lifecycle(&state.dom, frame, event);
        }
    }

    fn run_module_script(&mut self, document: &dom::NodeRoot, root: u32) {
        run_script(self.scope, |scope| {
            crate::modules::run_module_script(
                scope,
                &crate::modules::Realm::Document(document.clone()),
                root,
            )
        });
    }

    fn preload_module(&mut self, link: &dom::NodeRoot) {
        crate::modules::preload(self.scope, link);
    }

    fn related_top_documents(&mut self, document: &dom::NodeRoot) -> Vec<dom::NodeRoot> {
        crate::frames::related_top_documents(self.scope, document)
    }

    fn related_remote_windows(
        &mut self,
        document: &dom::NodeRoot,
    ) -> Vec<elise::Persistent<dom::RemoteWindow>> {
        crate::frames::related_remote_windows(self.scope, document)
    }

    fn register_blob_url(
        &mut self,
        document: Option<&dom::NodeRoot>,
        url: &str,
        data: &dom::BlobData,
    ) {
        crate::frames::register_blob_url(self.scope, document, url, data);
    }

    fn revoke_blob_url(&mut self, document: Option<&dom::NodeRoot>, url: &str) {
        crate::frames::revoke_blob_url(self.scope, document, url);
    }

    fn report_to_worker_owner(&mut self, info: &dom::ErrorInfo) {
        if let Some(host) = self
            .scope
            .state()
            .0
            .caches
            .hosts
            .worker_global_host
            .as_deref()
        {
            host.report_error(dom_api::WorkerError {
                message: info.message.to_string(),
                filename: info.filename.to_string(),
                lineno: info.lineno,
                colno: info.colno,
            });
        }
    }

    fn copy_history_state(
        &mut self,
        event: &Persistent<dom::Event>,
        history: &Persistent<dom::History>,
    ) {
        let state = crate::front::history_state(self.scope, history);
        let (state_, mut no_gc) = self.scope.state();
        state_.dom.read(|cx| {
            if let Some((edge, _)) = cx.pop_state_event_data(event.get(cx.gc)) {
                no_gc.set_strong_value(edge, state);
            }
        });
    }

    fn send_image_fetches(&mut self) {
        crate::frames::send_all_image_fetches(self.scope.state_mut().0);
    }

    fn send_media_loads(&mut self) {
        let (state, _) = self.scope.state_mut();
        state.frames.send_media_loads(&mut state.dom);
    }

    fn perform_microtask_checkpoint(&mut self) {
        perform_microtask_checkpoint(self.scope);
    }

    fn call_mutation_callback(
        &mut self,
        observer: &Persistent<dom::MutationObserver>,
        records: &[Persistent<dom::MutationRecord>],
    ) {
        run_callback(self.scope, |scope| {
            call_mutation_callback(scope, observer, records)
        });
    }

    fn upgrade_element(
        &mut self,
        definition: &Persistent<dom::CustomElementDefinition>,
        element: &Persistent<dom::Node>,
    ) -> bool {
        run_constructor(self.scope, |scope| {
            crate::front::upgrade_element(scope, definition, element)
        })
    }

    fn call_intersection_callback(
        &mut self,
        observer: &Persistent<dom::IntersectionObserver>,
        entries: &[Persistent<dom::IntersectionObserverEntry>],
    ) {
        run_callback(self.scope, |scope| {
            call_intersection_callback(scope, observer, entries)
        });
    }

    fn call_blob_callback(&mut self, callback: &Persistent<dom::CanvasBlobCallback>) {
        run_callback(self.scope, |scope| call_blob_callback(scope, callback));
    }

    fn call_resize_callback(
        &mut self,
        observer: &Persistent<dom::ResizeObserver>,
        entries: &[Persistent<dom::ResizeObserverEntry>],
    ) {
        run_callback(self.scope, |scope| {
            call_resize_callback(scope, observer, entries)
        });
    }

    fn call_performance_callback(
        &mut self,
        observer: &Persistent<dom::PerformanceObserver>,
        list: &Persistent<dom::PerformanceObserverEntryList>,
        dropped: Option<u32>,
    ) {
        run_callback(self.scope, |scope| {
            call_performance_callback(scope, observer, list, dropped)
        });
    }

    fn call_reporting_callback(
        &mut self,
        observer: &Persistent<dom::ReportingObserver>,
        reports: &[Persistent<dom::Report>],
    ) {
        run_callback(self.scope, |scope| {
            call_reporting_callback(scope, observer, reports)
        });
    }

    fn settle_font_face_set_ready(&mut self, set: &Persistent<dom::EventTargetImpl>) {
        crate::front::settle_font_face_set_ready(self.scope, set);
    }

    fn call_idle_callback(
        &mut self,
        callback: &Persistent<dom::IdleCallback>,
        deadline: &Persistent<dom::IdleDeadline>,
    ) {
        run_callback(self.scope, |scope| {
            call_idle_callback(scope, callback, deadline)
        });
    }

    fn call_geolocation_error(
        &mut self,
        request: &Persistent<dom::GeoRequest>,
        error: &Persistent<dom::GeolocationPositionError>,
    ) {
        run_callback(self.scope, |scope| {
            call_geolocation_error(scope, request, error)
        });
    }

    fn call_notification_permission_callback(
        &mut self,
        request: &Persistent<dom::NotificationPermissionRequest>,
        permission: &str,
    ) {
        run_callback(self.scope, |scope| {
            call_notification_permission_callback(scope, request, permission)
        });
    }

    fn resolve_promise_with(&mut self, promise: u64, object: &ObjectRoot) {
        in_script(self.scope, |scope| {
            resolve_promise_with(scope, promise, object)
        });
    }

    fn resolve_promise_with_dictionary(
        &mut self,
        promise: u64,
        members: Vec<(&'static str, dom_api::typed::DictValue)>,
    ) {
        in_script(self.scope, |scope| {
            crate::front::resolve_promise_with_dictionary(scope, promise, members)
        });
    }

    fn resolve_promise_with_read(&mut self, promise: u64, read: dom::BlobRead) {
        in_script(self.scope, |scope| {
            crate::front::resolve_promise_with_read(scope, promise, read)
        });
    }

    fn settle_crypto_promise(&mut self, promise: u64, outcome: dom::CryptoOutcome) {
        in_script(self.scope, |scope| {
            crate::crypto::settle_promise(scope, promise, outcome)
        });
    }

    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: dom_api::PendingRemoteBlobRead,
    ) -> Option<u64> {
        self.scope
            .state_mut()
            .0
            .caches
            .hosts
            .start_blob_read(handle, offset, len, pending)
    }

    fn body_stream_state(&mut self, target: &dom::ObjectRoot) -> dom_api::typed::BodyStreamState {
        crate::streams::body_stream_state(self.scope.scope(), target)
    }

    fn tee_body_stream(
        &mut self,
        src: &dom::ObjectRoot,
        dst: &dom::ObjectRoot,
    ) -> Result<(), dom_api::ApiError> {
        crate::streams::tee_body_stream(self.scope.scope(), src, dst)
    }

    fn bind_fetch_response_stream(
        &mut self,
        response: &Persistent<dom::Response>,
        signal: &Persistent<dom::EventTargetImpl>,
        stream_id: u64,
    ) {
        crate::streams::bind_fetch_response_stream(self.scope.scope(), response, signal, stream_id);
    }

    fn cancel_fetch_stream(&mut self, stream_id: u64) {
        crate::streams::cancel_fetch_stream(self.scope.scope(), stream_id);
    }

    fn cancel_remote_blob_read(&mut self, read_id: u64) {
        self.scope
            .state_mut()
            .0
            .caches
            .hosts
            .cancel_blob_read(read_id);
    }

    fn idb_worker_token(&mut self) -> Option<protocol::WorkerToken> {
        self.scope
            .state()
            .0
            .caches
            .hosts
            .worker_global_host
            .as_deref()
            .and_then(dom_api::WorkerGlobalHost::worker_token)
    }

    fn send_indexed_db(&mut self, request: dom_api::OutboundIdbRequest) {
        self.scope.state().0.caches.hosts.indexed_db.send(request);
    }

    fn forget_idb_scope(&mut self, scope_id: u64) {
        self.scope
            .state_mut()
            .0
            .caches
            .hosts
            .indexed_db
            .scopes
            .remove(&scope_id);
    }

    fn resolve_idb_databases_promise(
        &mut self,
        promise_id: u64,
        result: Result<
            Vec<protocol::indexed_db::IdbDatabaseInfo>,
            protocol::indexed_db::IdbWireError,
        >,
    ) {
        in_script(self.scope, |scope| {
            crate::indexed_db::resolve_databases_promise(scope, promise_id, result);
        });
    }

    fn extract_idb_index_backfill(
        &mut self,
        _context: &Persistent<dom::ExecutionContext>,
        input: dom_api::IdbBackfillInput,
    ) -> Vec<protocol::indexed_db::IdbWireIndexBackfillEntry> {
        let mut entries = Vec::new();
        in_script(self.scope, |scope| {
            entries = crate::indexed_db::extract_index_backfill(scope, input);
        });
        entries
    }

    fn pending_input(&mut self, include_continuous: bool) -> Vec<dom_api::PendingInput> {
        pending_input(self.scope, include_continuous)
    }

    fn open_storage_area(
        &mut self,
        document: &dom::NodeRoot,
        kind: dom::StorageKind,
    ) -> Option<dom_api::OpenedStorageArea> {
        crate::frames::open_storage_area(self.scope, document, kind)
    }

    fn cookie_call(
        &mut self,
        document: &dom::NodeRoot,
        url: &str,
        call: dom_api::CookieCall,
    ) -> dom_api::CookieReply {
        crate::frames::cookie_call(self.scope, document, url, call)
    }

    fn set_abort_reason(
        &mut self,
        signal: &Persistent<dom::EventTargetImpl>,
        name: dom_api::ExceptionName,
        message: &str,
    ) {
        set_abort_reason(self.scope, signal, name, message);
    }

    fn reject_promise_with_reason(
        &mut self,
        promise: u64,
        signal: &Persistent<dom::EventTargetImpl>,
    ) {
        in_script(self.scope, |scope| {
            reject_promise_with_reason(scope, promise, signal)
        });
    }

    fn run_abort_callback(
        &mut self,
        algorithm: &Persistent<dom::AbortAlgorithm>,
        signal: &Persistent<dom::EventTargetImpl>,
    ) {
        in_script(self.scope, |scope| {
            run_abort_callback(scope, algorithm, signal)
        });
    }

    fn match_validity_pattern(
        &mut self,
        control: &dom::NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        in_script(self.scope, |scope| {
            match_validity_pattern(scope, control, pending)
        })
    }

    fn settle_animation_notices(&mut self, object: &Persistent<dom::EventTargetImpl>) {
        in_script(self.scope, |scope| {
            crate::front::settle_animation_notices(scope, object)
        });
    }

    fn settle_promises(&mut self, promises: &[u64], error: Option<dom_api::ApiError>) {
        in_script(self.scope, |scope| {
            crate::front::settle_promises(scope, promises, error.as_ref())
        });
    }

    fn resolve_promise_bool(&mut self, promise: u64, value: bool) {
        in_script(self.scope, |scope| {
            crate::front::resolve_promise_bool(scope, promise, value)
        });
    }

    fn resolve_promise_string(&mut self, promise: u64, value: &str) {
        in_script(self.scope, |scope| {
            crate::front::resolve_promise_string(scope, promise, value)
        });
    }

    fn call_lifecycle_callback(
        &mut self,
        element: &Persistent<dom::Node>,
        definition: &Persistent<dom::CustomElementDefinition>,
        callback: dom_api::LifecycleCallback,
    ) {
        run_callback(self.scope, |scope| {
            crate::front::call_lifecycle_callback(scope, element, definition, callback)
        });
    }
}

/// The engine's entry into script for a callback (HTML's "prepare to run
/// script" and "clean up after running script"): `call_function`'s, then,
/// as it returns with no script left on the stack, a microtask
/// checkpoint: between the listeners of an event the UA dispatches, after
/// a task's callback, not in a `dispatchEvent()` from script (Blink's
/// `V8RunMicrotasksScope` around each call).
pub(crate) fn run_callback<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    then_checkpoint(scope, |scope| call_function(scope, f))
}

/// `call` in `callback`'s realm, entered if it isn't the current one:
/// the entry realm while a callback runs is its own (HTML's "prepare to
/// run a callback", WebIDL's "invoke a callback function"; Blink enters
/// the callback's relevant `ScriptState`), not the realm of whatever asked
/// for it to be called, when a function of another frame was given (a
/// parent's, for its iframe's `load` or as its timer's).
pub(crate) fn in_realm_of<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    callback: v8::Local<'s, v8::Object>,
    call: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    let current = scope.scope().get_current_context();
    let realm = callback
        .get_creation_context(scope.scope())
        .filter(|realm| *realm != current);
    match realm {
        Some(realm) => {
            let entered = &mut v8::ContextScope::new(scope.scope(), realm);
            let mut scope = crate::state::scope(entered).expect("the isolate's state");
            call(&mut scope)
        }
        None => call(scope),
    }
}

/// `run_callback` for a classic or module script: script, but no call of
/// a function (its own span is `EvaluateScript`'s or V8's
/// `Evaluation::evaluate`'s).
pub(crate) fn run_script<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    then_checkpoint(scope, |scope| {
        let _entry = bindings::trace::enter_script();
        f(scope)
    })
}

/// `run_callback` for a custom element's constructor, constructed
/// (`call_constructor`).
pub(crate) fn run_constructor<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    then_checkpoint(scope, |scope| call_constructor(scope, f))
}

/// `f`, then a microtask checkpoint if it left no script on the stack.
fn then_checkpoint<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    let result = f(scope);
    if !bindings::trace::in_script() {
        perform_microtask_checkpoint(scope);
    }
    result
}

/// A call of a callback function or of a callback interface's operation,
/// in script while `f` runs (`bindings::trace`'s count, which the DOM's
/// members check they are called in): Chrome's trace's `v8.callFunction`
/// around it, and a `FunctionCall` too when it is script's outermost
/// (Blink's `V8ScriptRunner::CallFunction`).
pub(crate) fn call_function<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    let _call = trace_event::trace_event!("v8.callFunction");
    let entry = bindings::trace::enter_script();
    let _outermost = if entry.is_outermost() {
        trace_event::trace_event!("FunctionCall")
    } else {
        None
    };
    f(scope)
}

/// A custom element's constructor constructed, in script while `f` runs:
/// Chrome's trace's `v8.callAsConstructor` around it (Blink's
/// `V8ScriptRunner::CallAsConstructor`).
pub(crate) fn call_constructor<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    let _span = trace_event::trace_event!("v8.callAsConstructor");
    let _entry = bindings::trace::enter_script();
    f(scope)
}

/// Script entered without a checkpoint after: a promise settled (its
/// value's `then` getter may run; Blink's resolver runs no microtasks).
fn in_script<'s, R>(
    scope: &mut Scope<'_, 's, '_>,
    f: impl FnOnce(&mut Scope<'_, 's, '_>) -> R,
) -> R {
    let _entry = bindings::trace::enter_script();
    f(scope)
}

/// Mutation observers' delivery queued first, as the engine's own
/// checkpoint does; unhandled rejections wait for that one. The microtasks
/// are script.
fn perform_microtask_checkpoint(scope: &mut Scope<'_, '_, '_>) {
    let _span = trace_event::trace_event!("RunMicrotasks");
    {
        let _entry = bindings::trace::enter_script();
        crate::state::report(scope);
        scope.scope().perform_microtask_checkpoint();
    }
    crate::indexed_db::deactivate_all(scope.state_mut().0);
}

/// DOM's "notify mutation observers" for one observer: its callback
/// called with its records (a new array) and it, `this` it; what it throws
/// reported.
fn call_mutation_callback(
    scope: &mut Scope<'_, '_, '_>,
    observer: &Persistent<dom::MutationObserver>,
    records: &[Persistent<dom::MutationRecord>],
) {
    let (callback, this, records) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let observer = observer.get(cx.gc);
            let records: Vec<Have<'_>> = records
                .iter()
                .map(|record| have(&mut no_gc, cx, ObjectRef::MutationRecord(record.get(cx.gc))))
                .collect();
            (
                no_gc.wrapper(cx.observer_callback_edge(observer)),
                have(&mut no_gc, cx, ObjectRef::MutationObserver(observer)),
                records,
            )
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let this = wrap(scope, this);
    let records: Vec<v8::Local<'_, v8::Value>> = records
        .into_iter()
        .map(|record| wrap(scope, record).into())
        .collect();
    let records = v8::Array::new_with_elements(scope.scope(), &records);
    in_realm_of(scope, callback, |scope| {
        v8::tc_scope!(let scope, scope.scope());
        let called = v8::Local::<v8::Function>::try_from(callback)
            .ok()
            .and_then(|function| function.call(scope, this.into(), &[records.into(), this.into()]));
        if called.is_none() {
            report_caught(scope, ReportAt::RealmOf(callback));
        }
    });
}

/// Intersection Observer's "notify intersection observers" for one
/// observer: its callback called with its entries (a new array) and it,
/// `this` it; what it throws reported.
fn call_intersection_callback(
    scope: &mut Scope<'_, '_, '_>,
    observer: &Persistent<dom::IntersectionObserver>,
    entries: &[Persistent<dom::IntersectionObserverEntry>],
) {
    let (callback, this, entries) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let observer = observer.get(cx.gc);
            let entries: Vec<Have<'_>> = entries
                .iter()
                .map(|entry| {
                    have(
                        &mut no_gc,
                        cx,
                        ObjectRef::IntersectionObserverEntry(entry.get(cx.gc)),
                    )
                })
                .collect();
            (
                no_gc.wrapper(cx.intersection_callback_edge(observer)),
                have(&mut no_gc, cx, ObjectRef::IntersectionObserver(observer)),
                entries,
            )
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let this = wrap(scope, this);
    let entries: Vec<v8::Local<'_, v8::Value>> = entries
        .into_iter()
        .map(|entry| wrap(scope, entry).into())
        .collect();
    let entries = v8::Array::new_with_elements(scope.scope(), &entries);
    in_realm_of(scope, callback, |scope| {
        v8::tc_scope!(let scope, scope.scope());
        let called = v8::Local::<v8::Function>::try_from(callback)
            .ok()
            .and_then(|function| function.call(scope, this.into(), &[entries.into(), this.into()]));
        if called.is_none() {
            report_caught(scope, ReportAt::RealmOf(callback));
        }
    });
}

/// Performance Timeline's delivery to one observer: its callback called
/// with the entry list, it, and the options (a new object, with
/// `droppedEntriesCount` if given), `this` it; what it throws reported.
fn call_performance_callback(
    scope: &mut Scope<'_, '_, '_>,
    observer: &Persistent<dom::PerformanceObserver>,
    list: &Persistent<dom::PerformanceObserverEntryList>,
    dropped: Option<u32>,
) {
    let (callback, this, list) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let observer = observer.get(cx.gc);
            (
                no_gc.wrapper(cx.performance_observer_callback_edge(observer)),
                have(&mut no_gc, cx, ObjectRef::PerformanceObserver(observer)),
                have(
                    &mut no_gc,
                    cx,
                    ObjectRef::PerformanceObserverEntryList(list.get(cx.gc)),
                ),
            )
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let this = wrap(scope, this);
    let list = wrap(scope, list);
    let options = v8::Object::new(scope.scope());
    if let Some(dropped) = dropped {
        let key = crate::templates::string(scope.scope(), "droppedEntriesCount");
        let value = v8::Integer::new_from_unsigned(scope.scope(), dropped);
        options.create_data_property(scope.scope(), key.into(), value.into());
    }
    in_realm_of(scope, callback, |scope| {
        v8::tc_scope!(let scope, scope.scope());
        let called = v8::Local::<v8::Function>::try_from(callback)
            .ok()
            .and_then(|function| {
                function.call(
                    scope,
                    this.into(),
                    &[list.into(), this.into(), options.into()],
                )
            });
        if called.is_none() {
            report_caught(scope, ReportAt::RealmOf(callback));
        }
    });
}

/// W3C Reporting API's delivery to one observer: its callback called with
/// `reports` (a new array of `Report` objects) and it, `this` it; what it
/// throws reported.
fn call_reporting_callback(
    scope: &mut Scope<'_, '_, '_>,
    observer: &Persistent<dom::ReportingObserver>,
    reports: &[Persistent<dom::Report>],
) {
    let (callback, this, reports) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let observer = observer.get(cx.gc);
            let reports: Vec<Have<'_>> = reports
                .iter()
                .map(|report| have(&mut no_gc, cx, ObjectRef::Report(report.get(cx.gc))))
                .collect();
            (
                no_gc.wrapper(cx.reporting_observer_callback_edge(observer)),
                have(&mut no_gc, cx, ObjectRef::ReportingObserver(observer)),
                reports,
            )
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let this = wrap(scope, this);
    let reports: Vec<v8::Local<'_, v8::Value>> = reports
        .into_iter()
        .map(|report| wrap(scope, report).into())
        .collect();
    let reports = v8::Array::new_with_elements(scope.scope(), &reports);
    in_realm_of(scope, callback, |scope| {
        v8::tc_scope!(let scope, scope.scope());
        let called = v8::Local::<v8::Function>::try_from(callback)
            .ok()
            .and_then(|function| function.call(scope, this.into(), &[reports.into(), this.into()]));
        if called.is_none() {
            report_caught(scope, ReportAt::RealmOf(callback));
        }
    });
}

/// Resize Observer's "broadcast active resize observations" for one
/// observer: its callback called with its entries (a new array) and it,
/// `this` it; what it throws reported.
fn call_resize_callback(
    scope: &mut Scope<'_, '_, '_>,
    observer: &Persistent<dom::ResizeObserver>,
    entries: &[Persistent<dom::ResizeObserverEntry>],
) {
    let (callback, this, entries) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let observer = observer.get(cx.gc);
            let entries: Vec<Have<'_>> = entries
                .iter()
                .map(|entry| {
                    have(
                        &mut no_gc,
                        cx,
                        ObjectRef::ResizeObserverEntry(entry.get(cx.gc)),
                    )
                })
                .collect();
            (
                no_gc.wrapper(cx.resize_callback_edge(observer)),
                have(&mut no_gc, cx, ObjectRef::ResizeObserver(observer)),
                entries,
            )
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let this = wrap(scope, this);
    let entries: Vec<v8::Local<'_, v8::Value>> = entries
        .into_iter()
        .map(|entry| wrap(scope, entry).into())
        .collect();
    let entries = v8::Array::new_with_elements(scope.scope(), &entries);
    in_realm_of(scope, callback, |scope| {
        v8::tc_scope!(let scope, scope.scope());
        let called = v8::Local::<v8::Function>::try_from(callback)
            .ok()
            .and_then(|function| function.call(scope, this.into(), &[entries.into(), this.into()]));
        if called.is_none() {
            report_caught(scope, ReportAt::RealmOf(callback));
        }
    });
}

/// How an event handler's listener is called (HTML's "the event handler
/// processing algorithm"), as a plain one isn't.
enum HandlerCall<'s> {
    /// With the event; its return value `false` cancels it.
    Event,
    /// A window's `onerror` with an `ErrorEvent`: its message, file, line,
    /// column and error; its return value `true` cancels it.
    OnError(ErrorInfo, Option<v8::Local<'s, v8::Value>>),
}

/// DOM's "call a user object's operation" for the listener at `index` of
/// `event`'s snapshot: a function called with the current target as
/// `this`, or an object's `handleEvent`; what it throws reported. An event
/// handler's is its function only (an object that isn't one does nothing:
/// `[LegacyTreatNonObjectAsNull]`), with HTML's arguments and its return
/// value's cancellation (`HandlerCall`).
pub(crate) fn call_listener(
    scope: &mut Scope<'_, '_, '_>,
    event: &Persistent<dom::Event>,
    index: usize,
    entry: bool,
) {
    let (callback, this, argument, handler, in_shadow_tree) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let event = event.get(cx.gc);
            let listener = cx
                .snapshot_at(event, index)
                .expect("a listener of the snapshot");
            let callback = no_gc.wrapper(cx.callback_edge(listener));
            let target = cx
                .event_current_target(event)
                .expect("a listener is called at a target");
            // DOM's "invocation-target-in-shadow-tree", as the path was
            // made: none of a path without a shadow tree in it.
            let in_shadow_tree = cx
                .event_shadow_current(event)
                .is_some_and(|entry| entry.in_shadow);
            let handler = cx.listener_is_handler(listener).then(|| {
                let error = cx
                    .error_event_data(event)
                    // A global's `onerror` (HTML's `OnErrorEventHandler`:
                    // a window's and a worker's global's).
                    .filter(|_| {
                        matches!(
                            target,
                            dom::TargetRef::Window(_) | dom::TargetRef::WorkerGlobal(_)
                        )
                    })
                    .filter(|_| cx.listener_type(listener) == dom::names::event::ERROR);
                match error {
                    Some(data) => HandlerCall::OnError(
                        cx.error_info(data),
                        no_gc.strong_value(cx.error_edge(data)),
                    ),
                    None => HandlerCall::Event,
                }
            });
            (
                callback,
                have(&mut no_gc, cx, target.into()),
                have(&mut no_gc, cx, ObjectRef::Event(event)),
                handler,
                in_shadow_tree,
            )
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let this = wrap(scope, this);
    let argument = wrap(scope, argument);
    let current = enter_current_event(scope, callback, event, in_shadow_tree);
    // The microtask checkpoint after it (`run_callback`) before its
    // current event is the one before again: the microtasks see it (HTML's
    // "call a user object's operation" cleans up inside "inner invoke", as
    // Blink's `V8ScriptRunner::CallFunction` runs them). Not if script
    // dispatched it (`entry` false: script is on the stack, no checkpoint).
    let threw = if entry {
        run_callback(scope, |scope| {
            in_realm_of(scope, callback, |scope| {
                call_listeners_callback(scope, event, callback, this, argument, handler)
            })
        })
    } else {
        // Script is on the stack: a call nested in it, never the outermost.
        let _call = trace_event::trace_event!("v8.callFunction");
        in_realm_of(scope, callback, |scope| {
            call_listeners_callback(scope, event, callback, this, argument, handler)
        })
    };
    if threw {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.mark_event_listeners_threw(event.get(cx.gc)));
    }
    if let Some(current) = current {
        leave_current_event(scope, current);
    }
}

/// The window of the callback's realm and its current event before the
/// call: HTML's "inner invoke" makes `event` its current event while the
/// callback runs (not for an invocation target in a shadow tree), the one
/// before again after (`leave_current_event`). None for a callback of
/// another realm than a window's.
struct CurrentEvent<'s> {
    global: v8::Local<'s, v8::Object>,
    /// Rooted only when there is one (a dispatch in a listener's).
    previous: Option<Persistent<dom::Event>>,
}

fn enter_current_event<'s>(
    scope: &mut Scope<'_, 's, '_>,
    callback: v8::Local<'s, v8::Object>,
    event: &Persistent<dom::Event>,
    in_shadow_tree: bool,
) -> Option<CurrentEvent<'s>> {
    let global = callback
        .get_creation_context(scope.scope())?
        .global(scope.scope());
    let (state, mut no_gc) = scope.state();
    let previous = state.dom.read(|cx| {
        let window = no_gc.unwrap::<Window>(cx.gc, global)?;
        let previous = cx.window_current_event(window);
        if !in_shadow_tree {
            cx.set_window_current_event(window, Some(event.get(cx.gc)));
        }
        Some(previous.map(|previous| Persistent::new(cx.gc, previous)))
    })?;
    Some(CurrentEvent { global, previous })
}

fn leave_current_event(scope: &mut Scope<'_, '_, '_>, current: CurrentEvent<'_>) {
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        if let Some(window) = no_gc.unwrap::<Window>(cx.gc, current.global) {
            let previous = current
                .previous
                .as_ref()
                .map(|previous| previous.get(cx.gc));
            cx.set_window_current_event(window, previous);
        }
    });
}

/// `call_listener`'s call: an event handler's (`handler`) or a plain
/// listener's. Whether it threw.
fn call_listeners_callback<'s>(
    scope: &mut Scope<'_, 's, '_>,
    event: &Persistent<dom::Event>,
    callback: v8::Local<'s, v8::Object>,
    this: v8::Local<'s, v8::Object>,
    argument: v8::Local<'s, v8::Object>,
    handler: Option<HandlerCall<'s>>,
) -> bool {
    match handler {
        Some(handler) => call_handler(scope, event, callback, this, argument, handler),
        None => call_callback(scope, callback, this, argument),
    }
}

/// A listener's callback called (`call_listener`'s): a function with
/// `this` the current target, or an object's `handleEvent` with `this` the
/// object; what it throws reported.
fn call_callback<'s>(
    scope: &mut Scope<'_, 's, '_>,
    callback: v8::Local<'s, v8::Object>,
    this: v8::Local<'s, v8::Object>,
    argument: v8::Local<'s, v8::Object>,
) -> bool {
    if stopped(scope.scope()) {
        return false;
    }
    v8::tc_scope!(let scope, scope.scope());
    let result = match v8::Local::<v8::Function>::try_from(callback) {
        Ok(function) => function.call(scope, this.into(), &[argument.into()]),
        Err(_) => {
            let key = string(scope, "handleEvent");
            callback.get(scope, key.into()).and_then(|handler| {
                match v8::Local::<v8::Function>::try_from(handler) {
                    Ok(handler) => handler.call(scope, callback.into(), &[argument.into()]),
                    Err(_) => {
                        crate::throw_type_error(
                            scope,
                            "The listener's 'handleEvent' is not callable.",
                        );
                        None
                    }
                }
            })
        }
    };
    if result.is_none() {
        // The callback's realm's global (WebIDL's "invoke a callback
        // function" reports in it).
        report_caught(scope, ReportAt::RealmOf(callback));
        return true;
    }
    false
}

/// A callback's realm, if it can run script (Blink's
/// `IsCallbackFunctionRunnable`): its document is fully active.
fn runnable_realm<'s>(
    scope: &mut Scope<'_, 's, '_>,
    callback: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Context>> {
    let realm = callback.get_creation_context(scope.scope())?;
    let global = realm.global(scope.scope());
    let (state, mut no_gc) = scope.state();
    state
        .dom
        .read(|cx| {
            no_gc
                .unwrap::<dom::Window>(cx.gc, global)
                .is_some_and(|window| !cx.is_discarded(cx.window_document(window)))
        })
        .then_some(realm)
}

/// The `TypeError` of a callback that has none (`runnable_realm`), in
/// Blink's words.
const NOT_RUNNABLE: &str = "The provided callback is no longer runnable.";

/// WebIDL's "call a user object's operation" of a callback interface with
/// one operation, `name`: `callback` itself if it is a function, with `this`
/// undefined, else its `name`, with `this` the object. None if it threw, or
/// its `name` isn't a function, a `TypeError`. In `realm`, the callback's:
/// what goes wrong is an error of its (Blink's
/// `callback_relevant_context_scope`).
fn call_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    realm: v8::Local<'s, v8::Context>,
    callback: v8::Local<'s, v8::Object>,
    name: &str,
    argument: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Ok(function) = v8::Local::<v8::Function>::try_from(callback) {
        let undefined = v8::undefined(scope);
        return function.call(scope, undefined.into(), &[argument]);
    }
    let key = string(scope, name);
    let operation = callback.get(scope, key.into())?;
    let Ok(operation) = v8::Local::<v8::Function>::try_from(operation) else {
        crate::throw_type_error(
            scope,
            &format!("The provided callback is not callable: '{name}' is not a function."),
        );
        return None;
    };
    operation.call(scope, callback.into(), &[argument])
}

/// An `XPathNSResolver` asked for `prefix`'s namespace
/// (`ScriptHost::lookup_namespace_uri`): its result as a string, none if it
/// is null or undefined, or if it threw, which is reported in its realm.
pub(crate) fn lookup_namespace_uri<'s>(
    scope: &mut Scope<'_, 's, '_>,
    resolver: v8::Local<'s, v8::Object>,
    prefix: &str,
) -> Option<String> {
    if stopped(scope.scope()) {
        return None;
    }
    let realm = runnable_realm(scope, resolver);
    v8::tc_scope!(let tc, scope.scope());
    let result = if let Some(realm) = realm {
        let prefix = string(tc, prefix);
        call_operation(tc, realm, resolver, "lookupNamespaceURI", prefix.into())
    } else {
        crate::throw_type_error(tc, NOT_RUNNABLE);
        None
    };
    let namespace = result.and_then(|namespace| {
        if namespace.is_null_or_undefined() {
            return None;
        }
        // Its `toString()` may throw too.
        let namespace = namespace.to_string(tc)?;
        Some(namespace.to_rust_string_lossy(tc))
    });
    if namespace.is_none() {
        // Nothing, if it gave null.
        report_caught(tc, ReportAt::RealmOf(resolver));
    }
    namespace
}

/// A traversal's filter called with `node` (DOM's "filter", its call of
/// a user object's operation: a function with `this` undefined, or an
/// object's `acceptNode` with `this` the object), in a `TryCatch`; its
/// result `ToUint16`'s. What it throws (or the `TypeError` of an
/// `acceptNode` that isn't callable, or of a filter whose realm can't run
/// script: its window's document discarded, an iframe's that went),
/// caught: the member throws it again once the traversal's flag is unset.
pub(crate) fn call_node_filter<'s>(
    scope: &mut Scope<'_, 's, '_>,
    traversal: &dom::TraversalRoot,
    node: &Persistent<dom::Node>,
) -> Result<u16, v8::Local<'s, v8::Value>> {
    let (filter, argument) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let filter = no_gc.strong_value(cx.traversal_filter_edge(traversal.get(cx.gc)));
            (
                filter,
                have(&mut no_gc, cx, ObjectRef::Node(node.get(cx.gc))),
            )
        })
    };
    let filter = filter
        .and_then(|filter| v8::Local::<v8::Object>::try_from(filter).ok())
        .expect("a traversal made with a filter has it");
    let realm = runnable_realm(scope, filter);
    let argument = wrap(scope, argument);
    v8::tc_scope!(let tc, scope.scope());
    let Some(realm) = realm else {
        crate::throw_type_error(tc, NOT_RUNNABLE);
        return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
    };
    let result = call_operation(tc, realm, filter, "acceptNode", argument.into());
    // WebIDL's `unsigned short`: `ToUint32`'s low bits.
    let converted = result.and_then(|value| crate::front::to_uint32(tc, value));
    match converted {
        Some(value) => Ok(u16::try_from(value & 0xFFFF).expect("the low 16 bits")),
        // Stopped: V8 throws the stop on as the `TryCatch` ends; what the
        // member throws again is not thrown (`bindings::throw`).
        None if tc.has_terminated() => {
            bindings::stop_again(tc);
            Err(v8::undefined(tc).into())
        }
        None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
    }
}

/// An event handler's call (`call_listener`'s): its function with the
/// event, or a window's `onerror` with the error's parts; what it throws
/// reported; its return value `false` (`onerror`'s `true`) cancels the
/// event (DOM's "set the canceled flag").
fn call_handler<'s>(
    scope: &mut Scope<'_, 's, '_>,
    event: &Persistent<dom::Event>,
    callback: v8::Local<'s, v8::Object>,
    this: v8::Local<'s, v8::Object>,
    argument: v8::Local<'s, v8::Object>,
    handler: HandlerCall<'s>,
) -> bool {
    if stopped(scope.scope()) {
        return false;
    }
    let Ok(function) = v8::Local::<v8::Function>::try_from(callback) else {
        return false;
    };
    let (cancels, threw) = {
        let v8_scope = scope.scope();
        let (arguments, cancel_on): (Vec<v8::Local<'_, v8::Value>>, bool) = match handler {
            HandlerCall::Event => (vec![argument.into()], false),
            HandlerCall::OnError(info, error) => {
                // None given (a worker's error, which comes without its
                // value; the UA's own): null, as the event's `error` is
                // (Blink's `ErrorEvent::error`).
                let null = v8::null(v8_scope).into();
                (
                    vec![
                        string(v8_scope, &info.message.to_str()).into(),
                        string(v8_scope, &info.filename.to_str()).into(),
                        v8::Integer::new_from_unsigned(v8_scope, info.lineno).into(),
                        v8::Integer::new_from_unsigned(v8_scope, info.colno).into(),
                        error.unwrap_or(null),
                    ],
                    true,
                )
            }
        };
        v8::tc_scope!(let tc, v8_scope);
        match function.call(tc, this.into(), &arguments) {
            Some(returned) => {
                let cancel = if cancel_on {
                    returned.is_true()
                } else {
                    returned.is_false()
                };
                (cancel, false)
            }
            None => {
                report_caught(tc, ReportAt::RealmOf(callback));
                (false, true)
            }
        }
    };
    if cancels {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| dom_api::cancel_event(&ApiCx::new(cx), event.get(cx.gc)));
    }
    threw
}

/// An animation frame callback called with the frame's time, or a video's with
/// what its picture is too, `this` undefined (WebIDL's "invoke a callback
/// function"); what it throws reported in its realm.
fn call_animation_frame(
    scope: &mut Scope<'_, '_, '_>,
    frame: &Persistent<dom::AnimationFrame>,
    time: f64,
    metadata: Option<Vec<(&'static str, dom_api::typed::DictValue)>>,
) {
    let callback = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state
            .dom
            .read(|cx| no_gc.strong_value(cx.animation_frame_callback_edge(frame.get(cx.gc))))
    };
    let Some(callback) = callback else {
        return;
    };
    let Ok(function) = v8::Local::<v8::Function>::try_from(callback) else {
        return;
    };
    in_realm_of(scope, function.into(), |scope| {
        let scope = scope.scope();
        let mut arguments = vec![v8::Number::new(scope, time).into()];
        arguments.extend(metadata.map(|members| dictionary(scope, members)));
        let this = v8::undefined(scope);
        v8::tc_scope!(let scope, scope);
        if function.call(scope, this.into(), &arguments).is_none() {
            report_caught(scope, ReportAt::RealmOf(function.into()));
        }
    });
}

/// An idle callback with its `IdleDeadline` (a wrapper made for it),
/// `this` undefined; what it throws reported.
fn call_idle_callback(
    scope: &mut Scope<'_, '_, '_>,
    callback: &Persistent<dom::IdleCallback>,
    deadline: &Persistent<dom::IdleDeadline>,
) {
    let (function, deadline) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            (
                no_gc.strong_value(cx.idle_callback_edge(callback.get(cx.gc))),
                have(&mut no_gc, cx, ObjectRef::IdleDeadline(deadline.get(cx.gc))),
            )
        })
    };
    call_with_object(scope, function, deadline);
}

/// A geolocation request's error callback, if it has one, with `error` (a
/// wrapper made for one with none), `this` undefined; what it throws
/// reported.
fn call_geolocation_error(
    scope: &mut Scope<'_, '_, '_>,
    request: &Persistent<dom::GeoRequest>,
    error: &Persistent<dom::GeolocationPositionError>,
) {
    let (function, error) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            (
                no_gc.strong_value(cx.geolocation_request_edges(request.get(cx.gc)).1),
                have(
                    &mut no_gc,
                    cx,
                    ObjectRef::GeolocationPositionError(error.get(cx.gc)),
                ),
            )
        })
    };
    call_with_object(scope, function, error);
}

/// A `Notification.requestPermission()`'s callback, if it has one, with
/// `permission`, `this` undefined; what it throws reported.
fn call_notification_permission_callback(
    scope: &mut Scope<'_, '_, '_>,
    request: &Persistent<dom::NotificationPermissionRequest>,
    permission: &str,
) {
    let function = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            no_gc.strong_value(cx.notification_permission_callback_edge(request.get(cx.gc)))
        })
    };
    let Some(function) = function.and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        return;
    };
    in_realm_of(scope, function.into(), |scope| {
        let scope = scope.scope();
        let permission = crate::templates::string(scope, permission);
        let this = v8::undefined(scope);
        v8::tc_scope!(let scope, scope);
        if function
            .call(scope, this.into(), &[permission.into()])
            .is_none()
        {
            report_caught(scope, ReportAt::RealmOf(function.into()));
        }
    });
}

/// `function`, if it is one, called with `object`'s wrapper, `this`
/// undefined; what it throws reported at its realm.
fn call_with_object<'s>(
    scope: &mut Scope<'_, 's, '_>,
    function: Option<v8::Local<'s, v8::Value>>,
    object: Have<'s>,
) {
    let Some(function) = function.and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        return;
    };
    in_realm_of(scope, function.into(), |scope| {
        // A new wrapper in the callback's realm (Blink's callback's
        // relevant `ScriptState`): another frame's function given an
        // `IdleDeadline` gets one of its own frame's.
        let object = wrap(scope, object);
        let scope = scope.scope();
        let this = v8::undefined(scope);
        v8::tc_scope!(let scope, scope);
        if function
            .call(scope, this.into(), &[object.into()])
            .is_none()
        {
            report_caught(scope, ReportAt::RealmOf(function.into()));
        }
    });
}

/// The DOM's pending promise numbered `promise` resolved with `object`'s
/// wrapper (one made for it if it has none); nothing if its resolver is
/// gone.
/// Wraps a rooted DOM object for the current realm (reused by `web_tests`
/// fixture promise settlement).
pub(crate) fn wrap_object<'s>(
    scope: &mut Scope<'_, 's, '_>,
    object: &ObjectRoot,
) -> Option<v8::Local<'s, v8::Value>> {
    let object = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| have(&mut no_gc, cx, object.get(cx.gc)))
    };
    Some(wrap(scope, object).into())
}

fn resolve_promise_with(scope: &mut Scope<'_, '_, '_>, promise: u64, object: &ObjectRoot) {
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    let object = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| have(&mut no_gc, cx, object.get(cx.gc)))
    };
    let value = wrap(scope, object);
    let scope = scope.scope();
    let resolver = v8::Local::new(scope, resolver);
    resolver.resolve(scope, value.into());
}

/// `signal`'s abort reason a new `DOMException` of `name` and `message`,
/// made in the current realm (the signal's window's, whose task this is).
fn set_abort_reason(
    scope: &mut Scope<'_, '_, '_>,
    signal: &Persistent<dom::EventTargetImpl>,
    name: dom_api::ExceptionName,
    message: &str,
) {
    let Some(exception) = crate::exception::new_dom_exception(scope, name.name(), message) else {
        return;
    };
    let (state, mut no_gc) = scope.state();
    // Allocates nothing: an edge set.
    state.dom.read(|cx| {
        no_gc.set_strong_value(cx.abort_reason_edge(signal.get(cx.gc)), exception.into())
    });
}

/// The DOM's pending promise numbered `promise` rejected with `signal`'s
/// abort reason; nothing if its resolver is gone, or while script is being
/// stopped (a signal's listener stopped before its fetch is rejected:
/// rejecting runs V8's API that clears the stop).
pub(crate) fn reject_promise_with_reason(
    scope: &mut Scope<'_, '_, '_>,
    promise: u64,
    signal: &Persistent<dom::EventTargetImpl>,
) {
    if stopped(scope.scope()) {
        return;
    }
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    let reason = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            cx.abort_reason(signal.get(cx.gc))
                .and_then(|edge| no_gc.strong_value(edge))
        })
    };
    let scope = scope.scope();
    let resolver = v8::Local::new(scope, resolver);
    let reason = reason.unwrap_or_else(|| v8::undefined(scope).into());
    resolver.reject(scope, reason);
}

enum CompiledRegexp<'s> {
    Ok(v8::Local<'s, v8::RegExp>),
    Invalid(String),
    Terminated,
}

fn ensure_script_regexp_context<'s>(scope: &mut Scope<'_, 's, '_>) -> v8::Local<'s, v8::Context> {
    if let Some(existing) = scope.state().0.script_regexp_context.clone() {
        return v8::Local::new(scope.scope(), &existing);
    }
    let context = v8::Context::new(scope.scope(), Default::default());
    let global = v8::Global::new(scope.scope(), context);
    scope.state_mut().0.script_regexp_context = Some(global);
    context
}

fn regexp_error_message(
    tc: &mut v8::PinScope<'_, '_>,
    exception: Option<v8::Local<'_, v8::Value>>,
) -> String {
    exception.map_or_else(
        || "Invalid regular expression".to_owned(),
        |value| value.to_rust_string_lossy(tc),
    )
}

fn compile_validity_pattern<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pattern: &str,
) -> CompiledRegexp<'s> {
    let flags = v8::RegExpCreationFlags::UNICODE_SETS;
    // Compile the raw pattern first so unbalanced syntax such as `a)(b` cannot
    // escape the `^(?:...)$` full-match wrapper below.
    {
        v8::tc_scope!(let tc, scope);
        let Some(raw) = v8::String::new(tc, pattern) else {
            return if tc.has_terminated() {
                tc.rethrow();
                CompiledRegexp::Terminated
            } else {
                CompiledRegexp::Invalid("Pattern string exceeds engine length limit".to_owned())
            };
        };
        if v8::RegExp::new(tc, raw, flags).is_none() {
            return if tc.has_terminated() {
                tc.rethrow();
                CompiledRegexp::Terminated
            } else {
                let exception = tc.exception();
                CompiledRegexp::Invalid(regexp_error_message(tc, exception))
            };
        }
    }
    let wrapped_source = format!("^(?:{pattern})$");
    v8::tc_scope!(let tc, scope);
    let Some(wrapped) = v8::String::new(tc, &wrapped_source) else {
        return if tc.has_terminated() {
            tc.rethrow();
            CompiledRegexp::Terminated
        } else {
            CompiledRegexp::Invalid("Pattern string exceeds engine length limit".to_owned())
        };
    };
    match v8::RegExp::new(tc, wrapped, flags) {
        Some(regexp) => CompiledRegexp::Ok(regexp),
        None if tc.has_terminated() => {
            tc.rethrow();
            CompiledRegexp::Terminated
        }
        None => {
            let exception = tc.exception();
            CompiledRegexp::Invalid(regexp_error_message(tc, exception))
        }
    }
}

/// Evaluates queued `<input pattern>` elements using `Host`; when `only_styled`
/// is `true`, disconnected elements and elements in styled documents without
/// validity rules remain queued lazily.
pub(crate) fn flush_pending_validity_patterns(scope: &mut Scope<'_, '_, '_>, only_styled: bool) {
    if stopped(scope.scope()) {
        return;
    }
    let mut host = Host { scope };
    dom_api::flush_pending_validity_patterns(&mut host, only_styled);
}

/// Compiles (when uncached on `control`) and matches an HTML `<input pattern>`
/// with V8's Unicode-sets (`v` flag) regexp engine inside the isolate's private
/// regexp context (Blink's `V8PerIsolateData::EnsureScriptRegexpContext`), so
/// matching is unaffected by author edits to `RegExp.prototype` and does not
/// update legacy `RegExp.$*` properties on page realms.
pub(crate) fn match_validity_pattern(
    scope: &mut Scope<'_, '_, '_>,
    control: &dom::NodeRoot,
    pending: &dom::PendingPattern,
) -> dom::PatternOutcome {
    if stopped(scope.scope()) {
        return dom::PatternOutcome::Matched;
    }
    let context = ensure_script_regexp_context(scope);
    let ctx_scope = &mut v8::ContextScope::new(scope.scope(), context);
    let cached = if pending.compile {
        None
    } else {
        let Some(mut dom_scope) = state::scope(ctx_scope) else {
            return dom::PatternOutcome::Matched;
        };
        let (st, mut no_gc) = dom_scope.state();
        st.dom.read(|cx| {
            cx.compiled_pattern_edge(control.get(cx.gc))
                .and_then(|edge| no_gc.strong_value(edge))
                .and_then(|value| v8::Local::<v8::RegExp>::try_from(value).ok())
        })
    };
    let regexp = match cached {
        Some(regexp) => regexp,
        None => match compile_validity_pattern(ctx_scope, &pending.pattern) {
            CompiledRegexp::Ok(regexp) => {
                let stored: v8::Local<'_, v8::Object> = regexp.into();
                let Some(mut dom_scope) = state::scope(ctx_scope) else {
                    return dom::PatternOutcome::Matched;
                };
                let (st, mut no_gc) = dom_scope.state_mut();
                st.dom.mutate(|cx| {
                    let edge = cx.store_compiled_pattern(control.get(cx.gc), &pending.pattern);
                    no_gc.set_strong(edge, stored);
                });
                regexp
            }
            CompiledRegexp::Invalid(message) => {
                return dom::PatternOutcome::InvalidPattern(message);
            }
            CompiledRegexp::Terminated => return dom::PatternOutcome::Matched,
        },
    };
    for subject in &pending.subjects {
        v8::tc_scope!(let tc, ctx_scope);
        let Some(subject) = v8::String::new(tc, subject) else {
            if tc.has_terminated() {
                tc.rethrow();
            }
            return dom::PatternOutcome::Matched;
        };
        match regexp.exec(tc, subject) {
            Some(result) if result.is_null() => return dom::PatternOutcome::Mismatched,
            Some(_) => {}
            None => {
                if tc.has_terminated() {
                    tc.rethrow();
                }
                return dom::PatternOutcome::Matched;
            }
        }
    }
    dom::PatternOutcome::Matched
}

/// Invokes an engine-owned internal abort callback registered on `signal` with
/// `signal`'s stored abort reason, entering the callback's creation realm.
pub(crate) fn run_abort_callback(
    scope: &mut Scope<'_, '_, '_>,
    algorithm: &Persistent<dom::AbortAlgorithm>,
    signal: &Persistent<dom::EventTargetImpl>,
) {
    if stopped(scope.scope()) {
        return;
    }
    let (callback, reason) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let edge = cx.abort_algorithm_callback_edge(algorithm.get(cx.gc));
            let callback = no_gc.strong_value(edge);
            let reason = cx
                .abort_reason(signal.get(cx.gc))
                .and_then(|r| no_gc.strong_value(r));
            (callback, reason)
        })
    };
    let Some(callback) = callback else {
        return;
    };
    let Ok(func) = v8::Local::<v8::Function>::try_from(callback) else {
        return;
    };
    let s = scope.scope();
    let ctx = func
        .get_creation_context(s)
        .unwrap_or_else(|| s.get_current_context());
    let cs = &mut v8::ContextScope::new(s, ctx);
    let undef = v8::undefined(cs).into();
    let arg = reason.map(|r| v8::Local::new(cs, r)).unwrap_or(undef);
    v8::tc_scope!(let tc, cs);
    if func.call(tc, undef, &[arg]).is_none() {
        report_caught(tc, ReportAt::RealmOf(func.into()));
    }
}

/// What the calling local root's input monitor says waits for the main
/// thread; none without one.
pub(crate) fn pending_input(
    scope: &mut Scope<'_, '_, '_>,
    include_continuous: bool,
) -> Vec<dom_api::PendingInput> {
    let global = {
        let s = scope.scope();
        s.get_current_context().global(s)
    };
    let (state, mut no_gc) = scope.state();
    let doc = state.dom.read(|cx| {
        no_gc
            .unwrap::<Window>(cx.gc, global)
            .map(|window| cx.node_id(cx.window_document(window)))
    });
    let root = doc
        .and_then(|doc| state.frames.of_document(&state.dom, doc))
        .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id));
    root.and_then(|root| state.frames.local_root_data(root))
        .and_then(|data| data.input_monitor.as_ref())
        .map_or_else(Vec::new, |monitor| {
            monitor.pending_input(include_continuous)
        })
}

/// A `toBlob` call's callback, with its blob (a wrapper made for one with
/// none) or null, `this` undefined.
fn call_blob_callback(
    scope: &mut Scope<'_, '_, '_>,
    callback: &Persistent<dom::CanvasBlobCallback>,
) {
    let (function, blob) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let (edge, blob) = cx.canvas_blob_parts(callback.get(cx.gc));
            (
                no_gc.strong_value(edge),
                blob.map(|blob| have(&mut no_gc, cx, ObjectRef::Blob(blob))),
            )
        })
    };
    let Some(function) = function else {
        return;
    };
    let blob: v8::Local<'_, v8::Value> = match blob {
        Some(blob) => wrap(scope, blob).into(),
        None => v8::null(scope.scope()).into(),
    };
    let Ok(function) = v8::Local::<v8::Function>::try_from(function) else {
        return;
    };
    in_realm_of(scope, function.into(), |scope| {
        let scope = scope.scope();
        let this = v8::undefined(scope);
        v8::tc_scope!(let scope, scope);
        if function.call(scope, this.into(), &[blob]).is_none() {
            report_caught(scope, ReportAt::RealmOf(function.into()));
        }
    });
}

/// HTML's timer task's callback: the timer's function, `this` its window
/// (the global proxy), its arguments the timer's.
pub(crate) fn call_timer(
    scope: &mut Scope<'_, '_, '_>,
    global: &dom::GlobalRoot,
    timer: &Persistent<Timer>,
) {
    let (callback, arguments, this, url, base_url) = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            let timer = timer.get(cx.gc);
            let global = global.get(cx.gc);
            let context = cx.global_context(global);
            (
                no_gc.strong_value(cx.timer_callback_edge(timer)),
                no_gc.strong_value(cx.timer_arguments_edge(timer)),
                no_gc.wrapper(cx.object_wrapper_edge(global.target().into())),
                cx.context_url(context),
                cx.context_base_url(context),
            )
        })
    };
    let (Some(callback), Some(this)) = (callback, this) else {
        return;
    };
    match v8::Local::<v8::Function>::try_from(callback) {
        Ok(function) => in_realm_of(scope, function.into(), |scope| {
            let scope = scope.scope();
            let arguments: Vec<v8::Local<'_, v8::Value>> = match arguments {
                Some(arguments) => {
                    let arguments = v8::Local::<v8::Array>::try_from(arguments)
                        .expect("a timer's arguments' array");
                    (0..arguments.length())
                        .filter_map(|index| arguments.get_index(scope, index))
                        .collect()
                }
                None => Vec::new(),
            };
            v8::tc_scope!(let scope, scope);
            // What it throws is reported in its own realm (WebIDL's "invoke
            // a callback function", Blink's `InvokeAndReportException`):
            // another frame's function's at that frame's window.
            if function.call(scope, this.into(), &arguments).is_none() {
                report_caught(scope, ReportAt::RealmOf(function.into()));
            }
        }),
        // A string: HTML's timer task runs it as a classic script without
        // a URL (Blink's `ScheduledAction`: its stack says `<anonymous>`),
        // what it throws reported as its document's (its arguments
        // ignored: they hold the options of the script that made it).
        Err(_) => {
            let scope = scope.scope();
            let url = url.map_or_else(|| "about:blank".to_owned(), |url| url.to_string());
            v8::tc_scope!(let scope, scope);
            let Ok(source) = v8::Local::<v8::String>::try_from(callback) else {
                return;
            };
            let name = v8::String::empty(scope);
            // What an `import()` in it is fetched with (HTML's timer
            // initialization steps): the options and base URL of the
            // script that made it, not parser-inserted; else the default
            // classic script's and its document's base URL (the settings
            // object's API base URL). Blink's has the default and no
            // base URL (crbug.com/1133238).
            let made_by = arguments.and_then(|arguments| {
                let options = v8::Local::<v8::Array>::try_from(arguments).ok()?;
                timer_script_options(scope, options, base_url.as_ref())
            });
            let options = made_by.or_else(|| {
                base_url.as_ref().and_then(|base| {
                    bindings::script_options(scope, base.as_str(), Some("same-origin"))
                })
            });
            let origin = v8::ScriptOrigin::new(
                scope,
                name.into(),
                0,
                0,
                true,
                0,
                None,
                false,
                false,
                false,
                options,
            );
            let ran = v8::Script::compile(scope, source, Some(&origin))
                .and_then(|script| script.run(scope));
            if ran.is_none() {
                report_caught_of(scope, ReportAt::Global(this), Some(&url));
            }
        }
    }
}

/// The fetch options of the script running (its host-defined options), as
/// a string timer keeps them for its own script: its base URL, credentials
/// mode, referrer policy and nonce, strings (empty for none). None with no
/// script running, or one with no options (an event handler's).
pub(crate) fn calling_script_options<'s>(
    scope: &mut Scope<'_, 's, '_>,
) -> Option<v8::Local<'s, v8::Array>> {
    let scope = scope.scope();
    let options = scope.get_current_host_defined_options()?;
    let base_url = bindings::referrer_base_url(scope, options)?;
    let credentials = bindings::referrer_credentials(scope, options).unwrap_or_default();
    let policy = bindings::referrer_policy(scope, options).unwrap_or_default();
    let (nonce, _) = bindings::referrer_fetch_metadata(scope, options);
    let values: Vec<v8::Local<'s, v8::Value>> = [base_url, credentials, policy, nonce]
        .iter()
        .map(|value| v8::String::new(scope, value).map(Into::into))
        .collect::<Option<_>>()?;
    Some(v8::Array::new_with_elements(scope, &values))
}

/// A string timer's script options of `kept` (`calling_script_options`):
/// the script's base URL (`base_url`, its document's, if it had none),
/// credentials mode (`same-origin`, the default classic script's, if
/// none), referrer policy and nonce; not parser-inserted.
fn timer_script_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kept: v8::Local<'s, v8::Array>,
    base_url: Option<&url::Url>,
) -> Option<v8::Local<'s, v8::Data>> {
    let mut read = (0..4).map(|index| {
        kept.get_index(scope, index)
            .map(|value| value.to_rust_string_lossy(scope))
            .unwrap_or_default()
    });
    let (base, credentials, policy, nonce) = (
        read.next().unwrap_or_default(),
        read.next().unwrap_or_default(),
        read.next().unwrap_or_default(),
        read.next().unwrap_or_default(),
    );
    let base = if base.is_empty() {
        base_url?.to_string()
    } else {
        base
    };
    let credentials = if credentials.is_empty() {
        "same-origin"
    } else {
        credentials.as_str()
    };
    bindings::script_options_with_fetch(
        scope,
        &base,
        &bindings::ReferrerFetchOptions {
            credentials: Some(credentials),
            referrer_policy: Some(policy.as_str()),
            nonce: &nonce,
            parser_inserted: false,
        },
    )
}

/// Where what a callback threw is reported: at the global of the
/// callback's realm, or at a given one (a timer's window).
pub(crate) enum ReportAt<'s> {
    RealmOf(v8::Local<'s, v8::Object>),
    Global(v8::Local<'s, v8::Object>),
}

/// What `tc` caught, if anything, reported (`report`), the `TryCatch`
/// reset first: out of line, so that a callback's call pays a branch for
/// it, not the registers its work takes.
#[cold]
#[inline(never)]
pub(crate) fn report_caught(
    tc: &mut v8::PinnedRef<'_, v8::TryCatch<v8::HandleScope>>,
    at: ReportAt<'_>,
) {
    report_caught_of(tc, at, None);
}

/// `report_caught`, its filename `url` if V8's has none (a timer's string,
/// a script of no URL of its document's).
#[cold]
#[inline(never)]
fn report_caught_of(
    tc: &mut v8::PinnedRef<'_, v8::TryCatch<v8::HandleScope>>,
    at: ReportAt<'_>,
    url: Option<&str>,
) {
    // The script being stopped (`TerminateExecution`): nothing to report,
    // and not cleared (`reset`), which would cancel it; V8 throws it on as
    // the `TryCatch` ends while script is on the stack, and it is asked
    // for again for when V8's API clears it (`bindings::stop_again`).
    if tc.has_terminated() {
        bindings::stop_again(tc);
        return;
    }
    let Some(mut thrown) = Thrown::caught(tc) else {
        return;
    };
    if let Some(url) = url
        && thrown.info.filename.is_empty()
    {
        thrown.info.filename = url.into();
    }
    tc.reset();
    let global = match at {
        ReportAt::RealmOf(callback) => callback
            .get_creation_context(tc)
            .map(|context| context.global(tc)),
        ReportAt::Global(global) => Some(global),
    };
    let Some(mut scope) = state::scope(tc) else {
        return;
    };
    report(&mut scope, global, thrown);
}
/// `value`, a module's evaluation's rejection, reported at the window
/// Private symbol storing a synthetic module's parse-error source URL on V8
/// `SyntaxError`s thrown by `v8::json::parse` (which creates an anonymous
/// internal script without a resource name).
pub(crate) fn set_error_source_url(
    scope: &mut v8::PinScope<'_, '_>,
    error: v8::Local<'_, v8::Value>,
    url: &str,
) {
    let Ok(object) = v8::Local::<v8::Object>::try_from(error) else {
        return;
    };
    let Some(name) = v8::String::new(scope, "machopo:module:error_url") else {
        return;
    };
    let key = v8::Private::for_api(scope, Some(name));
    if let Some(value) = v8::String::new(scope, url) {
        object.set_private(scope, key, value.into());
    }
}

fn error_source_url(
    scope: &mut v8::PinScope<'_, '_>,
    exception: v8::Local<'_, v8::Value>,
) -> Option<String> {
    let object = v8::Local::<v8::Object>::try_from(exception).ok()?;
    let name = v8::String::new(scope, "machopo:module:error_url")?;
    let key = v8::Private::for_api(scope, Some(name));
    let value = object.get_private(scope, key)?;
    v8::Local::<v8::String>::try_from(value)
        .ok()
        .map(|s| s.to_rust_string_lossy(scope))
}

/// `global` is (HTML's "report the exception"), from V8's message made of
/// it (where an error was made; muted if its script's errors are).
pub(crate) fn report_value(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) {
    let message = v8::Exception::create_message(scope, value);
    let thrown = Thrown::of(scope, value, Some(message));
    let Some(target_ctx) = global.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, target_ctx);
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    report(&mut scope, Some(global), thrown);
}

/// HTML's `reportError(e)` (Blink's `V8ScriptRunner::ReportException` with
/// unsanitized script errors): formats the message through V8 without invoking
/// property getters (`name`, `message`, `fileName`, `lineNumber`, `toString`)
/// on arbitrary caller-supplied objects, captures the caller location when `e`
/// has no intrinsic creation site, and dispatches `error` on `global`.
pub(crate) fn report_explicit_error(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) {
    let message = v8::Exception::create_message(scope, value);
    let text = message.get(scope).to_rust_string_lossy(scope);
    let place = crate::devtools::Place::of_message(scope, Some(message));
    let thrown = Thrown {
        exception: v8::Global::new(scope, value),
        info: ErrorInfo {
            message: text.as_str().into(),
            filename: place.url.as_str().into(),
            lineno: place.line,
            colno: place.column,
        },
        place,
    };
    let Some(target_ctx) = global.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, target_ctx);
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    report(&mut scope, Some(global), thrown);
}

/// What a callback threw and where (V8's message of it), held out of the
/// `TryCatch` that caught it.
struct Thrown {
    exception: v8::Global<v8::Value>,
    info: ErrorInfo,
    /// Where it was thrown, for DevTools.
    place: crate::devtools::Place,
}

impl Thrown {
    /// What `tc` caught, if anything (none once execution is terminating).
    fn caught(tc: &mut v8::PinnedRef<'_, v8::TryCatch<v8::HandleScope>>) -> Option<Self> {
        let exception = tc.exception()?;
        let message = tc.message();
        Some(Self::of(tc, exception, message))
    }

    /// `exception`, thrown, with V8's `message` of it.
    fn of(
        tc: &mut v8::PinScope<'_, '_>,
        exception: v8::Local<'_, v8::Value>,
        message: Option<v8::Local<'_, v8::Message>>,
    ) -> Self {
        // HTML's muted errors (Blink's `SanitizeScriptErrors`): another
        // origin's script fetched `no-cors` isn't shared cross-origin; what
        // it throws is reported as `Script error.`, from nowhere, its value
        // null. V8's `v8::json::parse` attaches an internal anonymous script
        // with `resource_name = undefined` and `is_shared_cross_origin = false`,
        // whereas every muted classic script has a string URL resource name,
        // so only messages with a string resource name are muted.
        let is_muted_script = message.is_some_and(|message| {
            !message.is_shared_cross_origin()
                && message
                    .get_script_resource_name(tc)
                    .is_some_and(|name| name.is_string())
        });
        if is_muted_script {
            let null: v8::Local<'_, v8::Value> = v8::null(tc).into();
            return Self {
                exception: v8::Global::new(tc, null),
                info: ErrorInfo {
                    message: "Script error.".into(),
                    filename: "".into(),
                    lineno: 0,
                    colno: 0,
                },
                place: crate::devtools::Place::unknown(),
            };
        }
        // The exception as a string after `Uncaught ` (`Uncaught Error:
        // boom`, V8's message's and so Blink's), the script's URL, and where
        // in it (none for an error made without a position).
        let mut place = crate::devtools::Place::of_message(tc, message);
        if place.url.is_empty()
            && let Some(url) = error_source_url(tc, exception)
        {
            place.url = url;
        }
        let info = ErrorInfo {
            message: format!("Uncaught {}", exception.to_rust_string_lossy(tc))
                .as_str()
                .into(),
            filename: place.url.as_str().into(),
            lineno: place.line,
            colno: place.column,
        };
        Self {
            exception: v8::Global::new(tc, exception),
            info,
            place,
        }
    }
}

/// HTML's "report an exception" at the window `global` is, if it is one of
/// the DOM's: its `error` event; logged unless a listener canceled it
/// (always without a window).
fn report(
    scope: &mut Scope<'_, '_, '_>,
    global: Option<v8::Local<'_, v8::Object>>,
    thrown: Thrown,
) {
    let at = global.and_then(|global| crate::window::global_root(scope, global));
    let exception = v8::Local::new(scope.scope(), &thrown.exception);
    let reported = match &at {
        Some(at) => {
            dom_api::report_exception(&mut Host { scope }, at, &thrown.info, Some(exception))
        }
        None => Reported::NotCanceled,
    };
    // A dedicated worker's, not canceled: its `Worker`'s too (HTML's "report
    // an exception" of a worker's global); one thrown while its global
    // reported another (by its `onerror`) too, its event not fired there.
    // Shared worker runtime errors stay on the global scope.
    let is_dedicated_worker = match &at {
        Some(dom::GlobalRoot::WorkerGlobal(global)) => scope
            .state()
            .0
            .dom
            .read(|cx| cx.worker_global_kind(global.get(cx.gc)) == dom::WorkerKind::Dedicated),
        _ => false,
    };
    if reported != Reported::Canceled
        && is_dedicated_worker
        && let Some(host) = scope.state().0.caches.hosts.worker_global_host.as_deref()
    {
        host.report_error(dom_api::WorkerError {
            message: thrown.info.message.to_string(),
            filename: thrown.info.filename.to_string(),
            lineno: thrown.info.lineno,
            colno: thrown.info.colno,
        });
    }
    if reported != Reported::Canceled {
        let ErrorInfo {
            message,
            filename,
            lineno,
            colno: _,
        } = &thrown.info;
        // Printed with the page's `console` (its text without the
        // `Uncaught ` the event's message has).
        bindings::devtools::report_uncaught(
            scope.scope(),
            bindings::devtools::ConsoleMessage {
                text: {
                    let message = message.to_string();
                    match message.strip_prefix("Uncaught ") {
                        Some(rest) => rest.to_owned(),
                        None => message,
                    }
                },
                url: filename.to_string(),
                line: *lineno,
                uncaught: true,
            },
        );
        let state = scope.state_mut().0;
        state.uncaught_exceptions = state.uncaught_exceptions.wrapping_add(1);
        // And to DevTools' console, in the window's realm, as Blink's
        // `ExecutionContext` reports an error event nothing canceled.
        let scope = scope.scope();
        let context = global
            .and_then(|global| global.get_creation_context(scope))
            .unwrap_or_else(|| scope.get_current_context());
        let detailed = thrown.info.message.to_string();
        crate::devtools::exception_thrown(
            scope,
            context,
            "Uncaught",
            &detailed,
            exception,
            thrown.place,
        );
    }
}
