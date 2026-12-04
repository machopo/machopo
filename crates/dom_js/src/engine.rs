//! The DOM's script engine (`dom_api::ScriptEngine`) on V8: one isolate per
//! renderer process hosting one or more pages ([`PageId`]) and local roots
//! ([`dom_api::EngineLocalRoot`]), each frame holding one active realm and
//! document at a time (`create_window_realm`), its classic/module scripts and
//! microtasks; with web tests, a `testRunner` on each local root's window
//! (Blink's `WebTestControlHost`'s `testRunner`, its `reportHarnessResults`).

use std::time::Instant;

use bindings::V8PerIsolateData;
use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::{
    ClassicScript, ConsoleMessage, ConsoleSink, DevToolsInterrupter, DevToolsQueue, DevToolsSend,
    DocumentReadiness, EngineSettings, FrameId, PageId, ScriptEngine,
};
use elise::Persistent;

use crate::listeners::{Host, ReportAt, report_caught};
use crate::state::{self, State};
use crate::templates::string;
use crate::window::create_window_realm;

/// Stops the script an engine runs, from any thread (`V8Engine::terminator`):
/// what runs stops, and no script runs in the engine's isolate till its stack
/// has unwound. Nothing once the engine is gone.
pub struct ScriptTerminator(v8::IsolateHandle);

impl ScriptTerminator {
    pub fn terminate(&self) {
        self.0.terminate_execution();
    }
}

pub struct V8Engine {
    settings: EngineSettings,
    /// A context of no window, to make new realms in (a realm is made in some
    /// context of its isolate). Dropped before `data`.
    bootstrap: v8::Global<v8::Context>,
    /// The isolate, and in its state the DOM's heap (`layouts` and `frames`
    /// drop before `dom` inside `State`): last, so `bootstrap` drops before
    /// its isolate.
    data: V8PerIsolateData,
}

impl V8Engine {
    pub fn new(settings: EngineSettings) -> Self {
        let mut data = V8PerIsolateData::new();
        // A window's agent can't block (HTML's [[CanBlock]] false for a
        // similar-origin window agent): `Atomics.wait` throws on the main
        // thread, as Blink's `V8PerIsolateData` of it has
        // `kDisallowAtomicsWait`. Workers' isolates may wait.
        data.isolate().set_allow_atomics_wait(false);
        // The isolate's DOM, made with the engine.
        state::install(data.isolate(), crate::templates::GlobalKind::Window);
        if let Some(state) = bindings::isolate_state_mut::<State>(data.isolate()) {
            state.web_tests = settings.web_tests;
        }
        // What DevTools calls its nodes.
        bindings::devtools::set_subtypes(data.isolate(), Box::new(crate::devtools_page::subtype));
        let bootstrap = {
            let isolate = data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Context::new(scope, Default::default());
            v8::Global::new(scope, context)
        };
        Self {
            settings,
            bootstrap,
            data,
        }
    }

    pub fn terminator(&mut self) -> ScriptTerminator {
        ScriptTerminator(self.data.isolate().thread_safe_handle())
    }

    pub fn boxed(settings: EngineSettings) -> Box<dyn ScriptEngine> {
        Box::new(Self::new(settings))
    }

    fn state(&mut self) -> &mut State {
        bindings::isolate_state_mut::<State>(self.data.isolate()).expect("the engine's DOM")
    }

    /// `frame`'s realm, if it is one of the engine's.
    fn frame_context(&mut self, frame: FrameId) -> Option<v8::Global<v8::Context>> {
        Some(self.state().frames.get(frame)?.engine.context.clone())
    }

    fn frame_context_and_document(
        &mut self,
        frame: FrameId,
    ) -> Option<(v8::Global<v8::Context>, NodeRoot)> {
        let frame = self.state().frames.get(frame)?;
        Some((frame.engine.context.clone(), frame.document.clone()))
    }

    /// Any live frame's realm, for isolate-level work that needs an active
    /// context (microtask queueing, module fetch dispatch, CE reactions).
    fn any_frame_context(&mut self) -> Option<v8::Global<v8::Context>> {
        self.state()
            .frames
            .iter()
            .next()
            .map(|frame| frame.engine.context.clone())
    }

    /// The realm of the frame showing `node`'s document, falling back to any
    /// live frame's realm for detached nodes.
    fn context_of_node(&mut self, node: &NodeRoot) -> Option<v8::Global<v8::Context>> {
        let state = self.state();
        let document = state
            .dom
            .read(|cx| cx.node_id(cx.document_of(node.get(cx.gc))));
        state
            .frames
            .of_document(&state.dom, document)
            .or_else(|| state.frames.iter().next())
            .map(|frame| frame.engine.context.clone())
    }

    /// Whether a document at `url` replacing the initial `about:blank`
    /// `initial` is same origin-domain with it (HTML's window reuse check):
    /// one of the same tuple origin when `initial` has not set
    /// `document.domain` (a new HTTP(S) document starts with no domain); in a
    /// child frame, an `about:` one (`about:srcdoc`, `about:blank`) or a
    /// `javascript:` URL's too, whose origin is the parent's. (A main frame's
    /// `about:blank` has its origin from whoever navigated it, which the
    /// commit says after this, if at all: it gets a window of its own, as
    /// before.)
    fn inherits_origin(&mut self, initial: &NodeRoot, main_frame: bool, url: &str) -> bool {
        if !main_frame && (url.starts_with("about:") || url.starts_with("javascript:")) {
            return true;
        }
        let (of_initial, has_domain) = self.state().dom.read(|cx| {
            let doc = initial.get(cx.gc);
            (dom_api::origin(cx, doc), cx.has_document_domain(doc))
        });
        if has_domain {
            return false;
        }
        let origin = url::Url::parse(url).map(|url| url.origin());
        matches!((of_initial, origin), (Some(of_initial), Ok(origin)) if of_initial.is_tuple() && of_initial == origin)
    }

    /// The `<iframe>` of proxy `token` in local root `root`'s documents.
    fn remote_owner_in(
        &mut self,
        root: FrameId,
        token: dom_api::RemoteFrameToken,
    ) -> Option<NodeRoot> {
        let state = self.state();
        state
            .frames
            .remote_owner_of_token_in(&state.dom, root, token)
    }

    /// `create_window` for a child frame whose initial `about:blank`'s
    /// window stays (`inherits_origin`).
    fn reuse_initial_window(
        &mut self,
        frame: FrameId,
        context: &v8::Global<v8::Context>,
        url: &str,
        time_origin: Instant,
        owner: &NodeRoot,
    ) -> NodeRoot {
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let local = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, local);
        let global = local.global(scope);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        let (state, mut no_gc) = scope.state_mut();
        let (document, document_id) = state.dom.mutate(|cx| {
            let window = no_gc
                .unwrap::<Window>(cx.gc, global)
                .expect("a realm's window");
            let document = cx.create_document(true);
            cx.set_document_url(document, url);
            cx.reuse_window(window, document);
            cx.set_window_time_origin(window, time_origin);
            cx.set_ready_state(document, dom::DocumentReadyState::Loading);
            let owner_ref = owner.get(cx.gc);
            if url.starts_with("about:") || url.starts_with("javascript:") {
                cx.set_origin_source(document, cx.document_of(owner_ref));
            }
            if let Some(shown) = cx.frame(frame.0) {
                cx.set_frame_document(shown, document);
            }
            (cx.root(document), cx.node_id(document))
        });
        crate::window::set_realm_document(local, document_id);
        crate::frames::set_frame(
            &mut state.frames,
            crate::frames::new_frame(frame, context.clone(), document.clone(), false),
        );
        state
            .frames
            .tell_document_created(&state.dom, frame, document_id);
        crate::window::update_cached_accessors(&mut scope, global);
        document
    }

    /// `create_window` for a main frame whose initial `about:blank`'s window
    /// stays (`inherits_origin`): a popup's first document of its opener's
    /// origin, which keeps the window its opener had (`w = open(url);
    /// w.onload = ...`). As a main frame's new document does otherwise, the
    /// old one's workers and child frames go and the local root's input
    /// state starts over; the realm and its window stay.
    fn reuse_initial_top_window(
        &mut self,
        frame: FrameId,
        local_root: FrameId,
        context: &v8::Global<v8::Context>,
        url: &str,
        time_origin: Instant,
    ) -> NodeRoot {
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let local = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, local);
        let global = local.global(scope);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        let (state, mut no_gc) = scope.state_mut();
        let gone: Vec<NodeRoot> = state
            .frames
            .iter_in(&state.dom, local_root)
            .map(|existing| existing.document.clone())
            .collect();
        crate::frames::terminate_workers(state, &gone);
        if let Some(data) = state.frames.local_root_data_mut(local_root) {
            data.event_handler = dom_api::EventHandler::default();
        }
        // The frames in the document before go as the DOM's frame shows
        // the new one: their records here by its list.
        let direct = state
            .dom
            .read(|cx| dom_api::frame_tree::children_tokens(cx, frame));
        let (document, document_id, gone) = state.dom.mutate(|cx| {
            let window = no_gc
                .unwrap::<Window>(cx.gc, global)
                .expect("a realm's window");
            let document = cx.create_document(true);
            cx.set_document_url(document, url);
            cx.reuse_window(window, document);
            let gone: Vec<FrameId> = cx
                .frame(frame.0)
                .map(|shown| cx.set_frame_document(shown, document))
                .unwrap_or_default()
                .into_iter()
                .map(FrameId)
                .collect();
            cx.set_window_time_origin(window, time_origin);
            cx.set_ready_state(document, dom::DocumentReadyState::Loading);
            (cx.root(document), cx.node_id(document), gone)
        });
        let removed_children = state.frames.take_gone(local_root, &direct, &gone);
        crate::window::set_realm_document(local, document_id);
        crate::frames::set_frame(
            &mut state.frames,
            crate::frames::new_frame(frame, context.clone(), document.clone(), false),
        );
        crate::frames::reset_detached_tokens(scope.scope(), &removed_children);
        crate::window::update_cached_accessors(&mut scope, global);
        document
    }

    /// The frames of local root `root`'s subtree in tree order, with their
    /// realms and documents.
    fn frames_with_contexts_in(
        &mut self,
        root: FrameId,
    ) -> Vec<(FrameId, v8::Global<v8::Context>, NodeRoot)> {
        let documents = match self
            .state()
            .frames
            .local_root_data(root)
            .and_then(|data| data.rendering_documents.clone())
        {
            Some(documents) => documents,
            None => self.walk_documents_in(root),
        };
        let state = self.state();
        documents
            .into_iter()
            .filter_map(|document| {
                let frame = state.frames.of_document(&state.dom, document)?;
                if state.frames.local_root_of(&state.dom, frame.id) != Some(root) {
                    return None;
                }
                Some((
                    frame.id,
                    frame.engine.context.clone(),
                    frame.document.clone(),
                ))
            })
            .collect()
    }

    /// Local root `root`'s tree's documents in tree order.
    fn walk_documents_in(&mut self, root: FrameId) -> Vec<NodeId> {
        let state = self.state();
        let Some(top) = state.frames.get(root) else {
            return Vec::new();
        };
        let top = top.document.clone();
        state.dom.read(|cx| {
            dom_api::documents_in_tree_order(cx, top.get(cx.gc))
                .into_iter()
                .map(|document| cx.node_id(document))
                .collect()
        })
    }

    /// All frames across every local root as `Frames::iter` gives them.
    fn frames_as_made(&mut self) -> Vec<(FrameId, v8::Global<v8::Context>, NodeRoot)> {
        self.state()
            .frames
            .iter()
            .map(|frame| {
                (
                    frame.id,
                    frame.engine.context.clone(),
                    frame.document.clone(),
                )
            })
            .collect()
    }

    /// The `Worker` of the worker numbered `id` (not terminated), and the
    /// realm of the frame whose window's it is.
    fn worker_object(
        &mut self,
        id: u64,
    ) -> Option<(v8::Global<v8::Context>, Persistent<dom::EventTargetImpl>)> {
        let frames = self.frames_as_made();
        let dom = &self.state().dom;
        dom.read(|cx| {
            frames.iter().find_map(|(_, context, document)| {
                let window = cx.window_of(document.get(cx.gc))?;
                let worker = cx.context_worker(cx.window_context(window), id)?;
                Some((context.clone(), Persistent::new(cx.gc, worker)))
            })
        })
    }

    /// Whether `test` holds of any frame's window across the isolate.
    fn any_window(
        &mut self,
        test: impl for<'gc> Fn(&dom::Cx<'_, 'gc>, elise::Gc<'gc, dom::Window>) -> bool,
    ) -> bool {
        let frames = self.frames_as_made();
        let dom = &self.state().dom;
        dom.read(|cx| {
            frames.iter().any(|(_, _, document)| {
                cx.window_of(document.get(cx.gc))
                    .is_some_and(|window| test(cx, window))
            })
        })
    }

    /// `f` in `context`, entered.
    fn in_context<R>(
        &mut self,
        context: &v8::Global<v8::Context>,
        f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
    ) -> R {
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, context);
        f(scope)
    }

    /// Temporarily takes `root`'s `EventHandler` out of `State` so it can be
    /// called with `&mut Host { scope }` without aliasing `State`, then puts
    /// it back.
    fn with_event_handler<R>(
        &mut self,
        root: FrameId,
        default: R,
        f: impl FnOnce(&mut dom_api::EventHandler, &mut Host<'_, '_, '_, '_>, &NodeRoot) -> R,
    ) -> R {
        let Some((context, document)) = self.frame_context_and_document(root) else {
            return default;
        };
        let Some(mut handler) = self
            .state()
            .frames
            .local_root_data_mut(root)
            .map(|data| std::mem::take(&mut data.event_handler))
        else {
            return default;
        };
        let result = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            f(&mut handler, &mut Host { scope: &mut scope }, &document)
        };
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.event_handler = handler;
        }
        self.perform_microtask_checkpoint();
        result
    }
}

/// The document's parser's host: its DOM, and the custom elements it
/// constructs at once.
impl dom_api::ParserHost for V8Engine {
    fn parser_dom(&mut self) -> &mut Dom {
        self.dom_mut()
    }

    fn create_custom_element(
        &mut self,
        document: &NodeRoot,
        local: &str,
        attributes: &[(dom::QualName<'_>, &str)],
    ) -> Option<NodeRoot> {
        let definition = self.dom_mut().read(|cx| {
            cx.custom_element_definition_in(document.get(cx.gc), local)
                .map(|definition| Persistent::new(cx.gc, definition))
        })?;
        // The JS stack is empty: the microtasks first.
        self.perform_microtask_checkpoint();
        let context = self.context_of_node(document)?;
        let context = &context;
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let mut scope = state::scope(scope)?;
        scope.state_mut().0.dom.mutate(|cx| cx.enter_ce_reactions());
        let made = crate::listeners::run_constructor(&mut scope, |scope| {
            crate::front::construct_custom_element(scope, &definition, document)
        });
        let (element, left) = {
            let (state, mut no_gc) = scope.state_mut();
            state.dom.mutate(|cx| {
                let element = made.and_then(|made| no_gc.unwrap::<dom::Node>(cx.gc, made));
                if let Some(element) = element {
                    for (name, value) in attributes {
                        cx.set_attribute_ns(element, *name, value);
                    }
                }
                (
                    element.map(|element| cx.root(element)),
                    cx.leave_ce_reactions(),
                )
            })
        };
        if left {
            dom_api::invoke_left_ce_reactions(&mut Host { scope: &mut scope });
        }
        state::report(&mut scope);
        element
    }

    fn run_custom_element_reactions(&mut self) {
        let Some(context) = self.any_frame_context() else {
            return;
        };
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let Some(mut scope) = state::scope(scope) else {
            return;
        };
        if scope.state().0.dom.read(|cx| cx.has_element_changes()) {
            state::update_elements(&mut scope);
        }
        dom_api::invoke_left_ce_reactions(&mut Host { scope: &mut scope });
        state::report(&mut scope);
    }
}

impl ScriptEngine for V8Engine {
    fn dom_mut(&mut self) -> &mut Dom {
        &mut bindings::isolate_state_mut::<State>(self.data.isolate())
            .expect("the engine's DOM")
            .dom
    }

    fn create_page(&mut self) -> PageId {
        self.dom_mut()
            .mutate(|cx| PageId(cx.page_id(cx.create_page(None, false, false))))
    }

    fn close_page(&mut self, page: PageId) {
        let state = self.state();
        state.frames.close_page(&mut state.dom, page);
        state.dom.read(|cx| cx.close_page(page.0));
    }

    fn create_local_root(
        &mut self,
        page: PageId,
        local_token: dom_api::LocalFrameToken,
        devtools_token: dom_api::DevToolsFrameToken,
    ) -> FrameId {
        let state = self.state();
        let root = state
            .dom
            .mutate(|cx| dom_api::frame_tree::new_root_frame(cx, page));
        state
            .dom
            .read(|cx| dom_api::frame_tree::set_tokens(cx, root, local_token.0, devtools_token));
        let context_group = state.context_groups.get_next();
        state
            .frames
            .create_local_root(root, crate::frames::RootRealms { context_group })
    }

    fn configure_local_root(
        &mut self,
        root: FrameId,
        is_main_frame: bool,
        parent: Option<dom_api::RemoteFrameToken>,
        replication: dom_api::FrameReplicationState,
        replaces: Option<dom_api::RemoteFrameToken>,
    ) {
        let State { frames, dom, .. } = self.state();
        frames.configure_local_root(dom, root, is_main_frame, parent, replication, replaces);
    }

    fn is_main_frame_root(&mut self, root: FrameId) -> bool {
        let state = self.state();
        state.frames.is_main_frame(&state.dom, root)
    }

    fn create_remote_frame(&mut self, init: dom_api::RemoteFrameInit) {
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let bootstrap = v8::Local::new(scope, &self.bootstrap);
        let scope = &mut v8::ContextScope::new(scope, bootstrap);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        dom_api::create_remote_frame(&mut crate::listeners::Host { scope: &mut scope }, init);
    }

    fn swap_local_to_remote(
        &mut self,
        frame: dom_api::LocalFrameToken,
        remote: dom_api::RemoteFrameToken,
        replication: dom_api::FrameReplicationState,
    ) -> Option<FrameId> {
        let swapped = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::swap_local_to_remote(
                &mut crate::listeners::Host { scope: &mut scope },
                frame,
                remote,
                replication,
            )
        };
        if swapped.is_some() {
            self.perform_microtask_checkpoint();
        }
        swapped
    }

    fn swap_remote_to_local(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        new_local: dom_api::LocalFrameToken,
        devtools_token: dom_api::DevToolsFrameToken,
        sandbox: dom_api::SandboxFlags,
    ) -> Option<FrameId> {
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let bootstrap = v8::Local::new(scope, &self.bootstrap);
        let scope = &mut v8::ContextScope::new(scope, bootstrap);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        dom_api::swap_remote_to_local(
            &mut crate::listeners::Host { scope: &mut scope },
            remote,
            new_local,
            devtools_token,
            sandbox,
        )
    }

    fn delete_remote_frame(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let state = self.state();
        state.frames.delete_remote_frame(&mut state.dom, remote)
    }

    fn update_replication_state(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        replication: dom_api::FrameReplicationState,
    ) -> bool {
        let state = self.state();
        let name = replication.name.clone();
        let origin = dom_api::replicated_origin(&replication);
        let State { frames, dom, .. } = &mut *state;
        let Some(window) = frames.update_replication_state(dom, remote, &replication) else {
            return false;
        };
        // Its name is what its parent's window finds it by.
        state.dom.mutate(|cx| {
            cx.set_remote_window_name(window.get(cx.gc), name);
            cx.set_remote_window_origin(window.get(cx.gc), origin);
        });
        true
    }

    fn child_frame_crashed(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let state = self.state();
        state.frames.mark_remote_crashed(&state.dom, remote)
    }

    fn post_message_event(
        &mut self,
        target: dom_api::LocalFrameToken,
        source: Option<dom_api::RemoteFrameToken>,
        source_origin: String,
        target_origin: Option<String>,
        message: dom_api::TransferableMessage,
    ) -> bool {
        let state = self.state();
        let Some(document) = state
            .frames
            .of_token(&state.dom, target)
            .and_then(|frame| state.frames.get(frame))
            .map(|frame| frame.document.clone())
        else {
            return false;
        };
        let source = source.and_then(|source| state.frames.remote_window(&state.dom, source));
        let payload = crate::serialize::from_transferable(message, &*state.port_bridge);
        state.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let Some(window) = cx.window_of(document) else {
                return;
            };
            // Not of that origin any more (it navigated since the browser
            // looked, or the browser's renderer isn't to be believed):
            // the message is lost, and the ports with it.
            if let Some(target_origin) = &target_origin {
                let origin = dom_api::origin(cx, document).map_or_else(
                    || "null".to_owned(),
                    |origin| match origin {
                        origin @ url::Origin::Tuple(..) => origin.ascii_serialization(),
                        url::Origin::Opaque(_) => "null".to_owned(),
                    },
                );
                if origin != *target_origin {
                    return;
                }
            }
            cx.post_window_message_from_remote(
                window,
                payload,
                dom::DomString::new(&source_origin),
                source.as_ref().map(|source| source.get(cx.gc)),
            );
        });
        true
    }

    fn set_remote_frame_loading(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        loading: bool,
    ) -> bool {
        let state = self.state();
        let Some(window) = state.frames.remote_window(&state.dom, remote) else {
            return false;
        };
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let bootstrap = v8::Local::new(scope, &self.bootstrap);
        let scope = &mut v8::ContextScope::new(scope, bootstrap);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        dom_api::remote_frame_loading(
            &mut crate::listeners::Host { scope: &mut scope },
            &window,
            loading,
        );
        true
    }

    fn dispatch_remote_frame_load(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let state = self.state();
        let Some(window) = state.frames.remote_window(&state.dom, remote) else {
            return false;
        };
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::dispatch_remote_frame_load(
                &mut crate::listeners::Host { scope: &mut scope },
                &window,
            );
        }
        // The event is a task's.
        self.perform_microtask_checkpoint();
        true
    }

    fn set_remote_frame_surface(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        surface_id: Option<dom_api::SurfaceId>,
    ) -> bool {
        let state = self.state();
        state
            .frames
            .set_remote_surface(&state.dom, remote, surface_id)
    }

    fn remote_frames_of_local_root(
        &mut self,
        root: FrameId,
    ) -> Vec<dom_api::RemoteFrameAttachment> {
        let state = self.state();
        state.frames.remote_frames_of_local_root(&state.dom, root)
    }

    fn remote_frame_info(
        &mut self,
        remote: dom_api::RemoteFrameToken,
    ) -> Option<dom_api::RemoteFrameInfo> {
        let state = self.state();
        state.frames.remote_info(&state.dom, remote)
    }

    fn remote_frame_of_owner(&mut self, owner: dom::NodeId) -> Option<dom_api::RemoteFrameToken> {
        let state = self.state();
        state.frames.remote_of_owner(&state.dom, owner)
    }

    fn destroy_local_root(&mut self, root: FrameId) -> Option<Box<dyn dom_api::FrameLayout>> {
        let (data, removed) = {
            let State { frames, dom, .. } = self.state();
            frames.remove_local_root(dom, root)?
        };
        let documents: Vec<NodeRoot> = removed.iter().map(|f| f.document.clone()).collect();
        {
            let state = self.state();
            crate::frames::terminate_workers(state, &documents);
            state.dom.mutate(|cx| {
                for document in &documents {
                    // The root's frame leaves its remote parent's children
                    // as it is detached.
                    cx.discard_document(document.get(cx.gc));
                }
                // One that never had a document too.
                if let Some(frame) = cx.frame(root.0) {
                    cx.detach_frame(frame);
                }
            });
            state.frames.clear_openers_to(&mut state.dom, &documents);
            if let Some(sink) = &data.load_sink {
                for frame in &removed {
                    sink.frame_gone(frame.id);
                }
            }
            state.harness_results.retain(|(of, _)| *of != Some(root));
        }
        // Clear ONLY this local root's inspector context group (other local
        // roots' context groups stay untouched).
        crate::devtools::realms_cleared(self.data.isolate(), data.engine.context_group);
        drop(data);
        drop(removed);
        self.state().layouts.remove(root)
    }

    fn swap_local_root_to_remote(
        &mut self,
        root: FrameId,
        init: dom_api::RemoteFrameInit,
    ) -> Option<Box<dyn dom_api::FrameLayout>> {
        // Its browsing context's global proxy and its document, before
        // the local root goes.
        let (proxy, before) = {
            let state = self.state();
            let frame = state.frames.get(root)?;
            (frame.engine.context.clone(), frame.document.clone())
        };
        let proxy = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &proxy);
            // What its script finds by name stays its own window's.
            {
                let scope = &mut v8::ContextScope::new(scope, context);
                if let Some(mut state_scope) = state::scope(scope) {
                    crate::window_properties::detached(&mut state_scope, context);
                }
            }
            let global = context.global(scope);
            v8::Global::new(scope, global)
        };
        let (window, id) = {
            let state = self.state();
            let name = init.replication.name.clone();
            let origin = dom_api::replicated_origin(&init.replication);
            let (window, id) = state.dom.mutate(|cx| {
                let window = cx.create_remote_window(
                    init.token.0,
                    name,
                    dom::RemoteWindowParent::Top(cx.page(init.page.0)),
                );
                cx.set_remote_window_origin(window, origin);
                let id = dom_api::frame_tree::of_remote_window(cx, window);
                if let Some(id) = id {
                    dom_api::frame_tree::set_tokens(cx, id, init.token.0, init.devtools_token);
                    dom_api::frame_tree::set_replicated_sandbox(cx, id, init.replication.sandbox);
                }
                (Persistent::new(cx.gc, window), id)
            });
            // What opened through it keeps it as its opener: before the
            // local root's windows' are cleared with it.
            state.frames.retarget_openers(
                &mut state.dom,
                &dom_api::WindowRoot::Local(before),
                &dom_api::WindowRoot::Remote(window.clone()),
            );
            (window, id?)
        };
        let layout = self.destroy_local_root(root);
        // The page's main frame is the proxy now.
        self.state()
            .dom
            .mutate(|cx| dom_api::frame_tree::set_main_frame(cx, id));
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let proxy = v8::Local::new(scope, &proxy);
            crate::window::create_remote_window_proxy(scope, &window, Some(proxy));
        }
        self.state().frames.push_remote(crate::frames::RemoteFrame {
            id,
            surface_id: None,
            crashed: false,
        });
        layout
    }

    fn set_frame_opener(
        &mut self,
        frame: dom_api::FrameToken,
        opener: Option<dom_api::FrameToken>,
    ) {
        let state = self.state();
        state.frames.set_frame_opener(&mut state.dom, frame, opener);
    }

    fn set_port_bridge(&mut self, bridge: std::sync::Arc<dyn dom_api::PortBridge>) {
        self.state().port_bridge = bridge;
    }

    fn message_codec(&self) -> Option<std::sync::Arc<dyn dom_api::MessageCodec>> {
        Some(std::sync::Arc::new(crate::serialize::Codec))
    }

    fn set_opened_by_script(&mut self, root: FrameId) {
        let state = self.state();
        if let Some(data) = state.frames.local_root_data_mut(root) {
            data.opened_by_script = true;
        }
        // One whose document has committed: its window's.
        if let Some(document) = state.frames.get(root).map(|frame| frame.document.clone()) {
            state.dom.mutate(|cx| {
                if let Some(window) = cx.window_of(document.get(cx.gc)) {
                    cx.set_window_opened_by_script(window, true);
                }
            });
        }
    }

    fn set_remote_page_state(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        opened_by_script: bool,
        history_length: u32,
    ) {
        let state = self.state();
        if let Some(window) = state.frames.remote_window(&state.dom, remote) {
            state.dom.mutate(|cx| {
                cx.set_remote_window_page_state(
                    window.get(cx.gc),
                    opened_by_script,
                    history_length,
                );
            });
        }
    }

    fn has_local_root(&mut self, root: FrameId) -> bool {
        self.state().frames.has_local_root(root)
    }

    fn local_root_of(&mut self, frame: FrameId) -> Option<FrameId> {
        let state = self.state();
        state.frames.local_root_of(&state.dom, frame)
    }

    fn page_of(&mut self, frame: FrameId) -> Option<PageId> {
        let state = self.state();
        state.frames.page_of(&state.dom, frame)
    }

    fn as_engine_mut(&mut self) -> &mut dyn ScriptEngine {
        self
    }

    fn local_root_set_layout(&mut self, root: FrameId, layout: Box<dyn dom_api::FrameLayout>) {
        let state = self.state();
        state.layouts.set(root, layout);
        // Replay any child frames already created inside this local root
        // before its host attached a layout (e.g. an iframe inserted into a
        // script-opened window's initial `about:blank` during `window.open`'s
        // task): parents first, in creation order.
        let children: Vec<_> = state
            .frames
            .iter_in(&state.dom, root)
            .filter_map(|frame| {
                let owner = state.dom.read(|cx| {
                    dom_api::frame_tree::owner(cx, frame.id).map(|owner| cx.root(owner))
                })?;
                Some((frame.id, owner, frame.document.clone()))
            })
            .collect();
        for (id, owner, document) in children {
            let (parent, owner_id, document_id) = state.dom.read(|cx| {
                let owner = owner.get(cx.gc);
                (
                    cx.node_id(cx.document_of(owner)),
                    cx.node_id(owner),
                    cx.node_id(document.get(cx.gc)),
                )
            });
            if let Some(layout) = state.layouts.get_mut(root) {
                layout.child_frame_created(id, parent, owner_id, document, document_id);
            }
        }
    }

    fn local_root_dom_and_layout(
        &mut self,
        root: FrameId,
    ) -> (&mut Dom, Option<&mut dyn dom_api::FrameLayout>) {
        let state =
            bindings::isolate_state_mut::<State>(self.data.isolate()).expect("the engine's DOM");
        (&mut state.dom, state.layouts.get_mut(root))
    }

    fn local_root_take_layout(&mut self, root: FrameId) -> Option<Box<dyn dom_api::FrameLayout>> {
        self.state().layouts.take(root)
    }

    fn frame_token(&mut self, frame: FrameId) -> Option<dom_api::LocalFrameToken> {
        let state = self.state();
        state.frames.token(&state.dom, frame)
    }

    fn frame_devtools_token(&mut self, frame: FrameId) -> Option<dom_api::DevToolsFrameToken> {
        let state = self.state();
        state.frames.devtools_token(&state.dom, frame)
    }

    fn frame_of_token(&mut self, token: dom_api::LocalFrameToken) -> Option<FrameId> {
        let state = self.state();
        state.frames.of_token(&state.dom, token)
    }

    fn frame_of_document(&mut self, document: dom::NodeId) -> Option<FrameId> {
        let state = self.state();
        state
            .frames
            .of_document(&state.dom, document)
            .map(|frame| frame.id)
    }

    fn frame_parent(&mut self, frame: FrameId) -> Option<(FrameId, NodeRoot)> {
        self.state().dom.read(|cx| {
            Some((
                dom_api::frame_tree::local_parent(cx, frame)?,
                cx.root(dom_api::frame_tree::owner(cx, frame)?),
            ))
        })
    }

    fn child_frames(&mut self, frame: FrameId) -> Vec<FrameId> {
        self.state()
            .dom
            .read(|cx| dom_api::frame_tree::local_children(cx, frame))
    }

    fn set_navigation_timing(&mut self, frame: FrameId, timing: dom::NavigationTiming) {
        let Some((_, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        self.dom_mut().mutate(|cx| {
            if let Some(window) = cx.window_of(document.get(cx.gc)) {
                cx.set_navigation_timing(window, timing);
            }
        });
    }

    fn navigation_body_ended(
        &mut self,
        frame: FrameId,
        response_end: f64,
        encoded_body_size: u64,
        decoded_body_size: u64,
    ) {
        let Some((_, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        self.dom_mut().mutate(|cx| {
            if let Some(window) = cx.window_of(document.get(cx.gc)) {
                cx.navigation_body_ended(
                    window,
                    response_end,
                    encoded_body_size,
                    decoded_body_size,
                );
            }
        });
    }

    fn create_window(
        &mut self,
        frame: FrameId,
        url: &str,
        time_origin: Instant,
    ) -> Option<NodeRoot> {
        self.create_window_reusing(frame, url, time_origin, true, false)
    }

    fn create_sandboxed_window(
        &mut self,
        frame: FrameId,
        url: &str,
        time_origin: Instant,
        flags: dom_api::SandboxFlags,
        cross_origin_isolated: bool,
        origin_agent_cluster: bool,
    ) -> Option<NodeRoot> {
        let opaque = flags.contains(dom_api::SandboxFlags::ORIGIN);
        let document =
            self.create_window_reusing(frame, url, time_origin, !opaque, cross_origin_isolated)?;
        self.state().dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            dom_api::set_document_sandbox(cx, doc, flags);
            cx.set_document_origin_agent_cluster(doc, origin_agent_cluster || opaque);
        });
        if opaque {
            self.give_opaque_token(frame);
        }
        Some(document)
    }

    fn inherit_origin(&mut self, frame: FrameId, document: &NodeRoot, source: &NodeRoot) {
        let Some((context, _)) = self.frame_context_and_document(frame) else {
            return;
        };
        if self
            .state()
            .dom
            .read(|cx| cx.has_opaque_origin(document.get(cx.gc)))
        {
            return;
        }
        let state = self.state();
        let (origin_document, origin, has_domain) = state.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let src = source.get(cx.gc);
            cx.set_origin_source(doc, src);
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(src));
            let origin_document = cx.origin_document(src);
            (
                cx.node_id(origin_document),
                cx.document_origin(origin_document),
                cx.has_document_domain(origin_document),
            )
        });
        let shown = state
            .frames
            .of_document(&state.dom, origin_document)
            .map(|shown| shown.engine.context.clone());
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        if has_domain {
            context.use_default_security_token();
        } else {
            match shown {
                Some(shown) => {
                    let shown = v8::Local::new(scope, &shown);
                    let token = shown.get_security_token(scope);
                    context.set_security_token(token);
                }
                None => {
                    let mut scope = state::scope(scope).expect("the engine's DOM");
                    crate::frames::set_origin_token(&mut scope, context, origin);
                }
            }
        }
    }

    fn local_root_take_frame_requests(&mut self, root: FrameId) -> Vec<dom_api::FrameRequest> {
        self.state()
            .frames
            .local_root_data_mut(root)
            .map(|data| std::mem::take(&mut data.requests))
            .unwrap_or_default()
    }

    fn navigation(&mut self, frame: FrameId) -> Option<dom_api::NavigationRequest> {
        match self.state().frames.get(frame)?.navigation.as_ref()? {
            crate::frames::Pending::Sent(request) => Some(request.clone()),
            crate::frames::Pending::Here(_) => None,
        }
    }

    fn take_navigation(
        &mut self,
        frame: FrameId,
        begin_id: Option<u64>,
    ) -> Option<dom_api::NavigationRequest> {
        let taken = crate::frames::take_pending(self.state(), frame, |pending| {
            matches!(pending, crate::frames::Pending::Sent(booked)
                if begin_id.is_none_or(|id| booked.begin_id == id))
        });
        match taken? {
            crate::frames::Pending::Sent(request) => Some(request),
            crate::frames::Pending::Here(_) => None,
        }
    }

    fn take_commit_here(&mut self, frame: FrameId) -> Option<url::Url> {
        let taken = crate::frames::take_pending(self.state(), frame, |pending| {
            matches!(pending, crate::frames::Pending::Here(_))
        });
        match taken? {
            crate::frames::Pending::Here(url) => Some(url),
            crate::frames::Pending::Sent(_) => None,
        }
    }

    fn document_loader(&mut self, frame: FrameId) -> Option<&mut dom_api::DocumentLoader> {
        self.state().frames.get_mut(frame)?.loader.as_deref_mut()
    }

    fn set_document_loader(&mut self, frame: FrameId, loader: dom_api::DocumentLoader) {
        if let Some(next) = self.state().frames.get_mut(frame) {
            next.loader = Some(Box::new(loader));
        }
    }

    fn fetch_response(&mut self, id: u64, response: Result<dom_api::FetchedResponse, ()>) -> bool {
        let frames = self.frames_as_made();
        let found = {
            let dom = &self.state().dom;
            frames.into_iter().find_map(|(_, context, document)| {
                dom.read(|cx| {
                    let window = cx.window_of(document.get(cx.gc))?;
                    cx.context_fetch(cx.window_context(window), id).map(|_| ())
                })
                .map(|()| context)
            })
        };
        let Some(context) = found else {
            return false;
        };
        let mut response = Some(response);
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            if let Some(response) = response.take() {
                crate::window::fetch_response(scope, context, id, response);
            }
        });
        self.perform_microtask_checkpoint();
        true
    }

    fn run_classic_script(&mut self, frame: FrameId, script: &ClassicScript<'_>) {
        let Some(context) = self.frame_context(frame) else {
            return;
        };
        let context = &context;
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let global = context.global(scope);
        state::report(&mut state::scope(scope).expect("the engine's DOM"));
        v8::tc_scope!(let scope, scope);
        let (Some(source), Some(name)) = (
            v8::String::new(scope, script.source),
            v8::String::new(scope, script.url),
        ) else {
            return;
        };
        let line_offset = i32::try_from(script.line.saturating_sub(1)).unwrap_or(i32::MAX);
        let options = bindings::script_options(
            scope,
            crate::frames::import_base_url(script),
            Some(crate::frames::credentials_of(script)),
        );
        let origin = v8::ScriptOrigin::new(
            scope,
            name.into(),
            line_offset,
            0,
            !script.muted,
            0,
            None,
            false,
            false,
            false,
            options,
        );
        let _entry = bindings::trace::enter_script();
        let span = trace_event::trace_event!("EvaluateScript");
        let ran =
            v8::Script::compile(scope, source, Some(&origin)).and_then(|script| script.run(scope));
        drop(span);
        if ran.is_none() {
            report_caught(scope, ReportAt::Global(global));
        }
        state::report(&mut state::scope(scope).expect("the engine's DOM"));
    }

    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: dom_api::ModuleStart) {
        let Some(context) = self.context_of_node(document) else {
            return;
        };
        self.in_context(&context, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                crate::modules::start_graph(&mut scope, document, start);
                state::report(&mut scope);
            }
        });
    }

    fn module_fetched(
        &mut self,
        key: u64,
        response: Option<dom_api::module::FetchedModule>,
    ) -> bool {
        let Some(context) = self.any_frame_context() else {
            return false;
        };
        let found = self.in_context(&context, |scope| {
            let Some(mut scope) = state::scope(scope) else {
                return false;
            };
            let found = crate::modules::module_fetched(&mut scope, key, response);
            state::report(&mut scope);
            found
        });
        if found {
            self.perform_microtask_checkpoint();
        }
        found
    }

    fn run_ready_script(&mut self, element: &dom::NodeRoot) {
        let Some(context) = self.context_of_node(element) else {
            return;
        };
        self.in_context(&context, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                dom_api::run_script_task(&mut Host { scope: &mut scope }, element);
                state::report(&mut scope);
            }
        });
        self.perform_microtask_checkpoint();
    }

    fn perform_microtask_checkpoint(&mut self) {
        self.queue_mutation_delivery();
        let _span = trace_event::trace_event!("RunMicrotasks");
        let entry = bindings::trace::enter_script();
        self.data.isolate().perform_microtask_checkpoint();
        drop(entry);
        self.notify_rejected_promises();
    }

    fn document_ready(&mut self, frame: FrameId, readiness: DocumentReadiness) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        let (context, document) = (&context, &document);
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::document_ready(&mut Host { scope: &mut scope }, document, readiness);
        }
        self.perform_microtask_checkpoint();
    }

    fn unload_document(&mut self, frame: FrameId) -> Option<(Instant, Instant)> {
        let initial = self.state().frames.get(frame)?.initial;
        let (context, document) = self.frame_context_and_document(frame)?;
        self.dom_mut()
            .mutate(|cx| cx.change_unload_counter(document.get(cx.gc), true));
        let unloaded = if initial {
            None
        } else {
            let unloaded = {
                let isolate = self.data.isolate();
                v8::scope!(let scope, isolate);
                let context = v8::Local::new(scope, &context);
                let scope = &mut v8::ContextScope::new(scope, context);
                let mut scope = state::scope(scope).expect("the engine's DOM");
                dom_api::unload_document(&mut Host { scope: &mut scope }, &document)
            };
            self.perform_microtask_checkpoint();
            unloaded
        };
        let children = self.child_frames(frame);
        for child in children {
            self.unload_document(child);
        }
        self.dom_mut()
            .mutate(|cx| cx.change_unload_counter(document.get(cx.gc), false));
        unloaded
    }

    fn fire_event(&mut self, target: &dom::NodeRoot, event_type: dom::NameId) {
        let Some(context) = self.context_of_node(target) else {
            return;
        };
        let context = &context;
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let target = dom::TargetRoot::Node(target.clone());
            dom_api::fire_event(
                &mut Host { scope: &mut scope },
                &target,
                event_type,
                false,
                false,
            );
        }
        self.perform_microtask_checkpoint();
    }

    fn fire_scroll_event(&mut self, target: dom::NodeId) {
        let Some((target, document)) = self.dom_mut().read(|cx| {
            let node = cx
                .node_by_id(target)
                .filter(|&node| cx.is_connected(node))?;
            Some((cx.root(node), cx.kind(node) == dom::NodeKind::Document))
        }) else {
            return;
        };
        let Some(context) = self.context_of_node(&target) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::fire_event(
                &mut Host { scope: &mut scope },
                &dom::TargetRoot::Node(target),
                dom::names::event::SCROLL,
                document,
                false,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn local_root_handle_wheel(&mut self, root: FrameId, input: &dom_api::WheelInput) -> bool {
        self.with_event_handler(root, true, |handler, host, document| {
            handler.handle_wheel(host, document, input)
        })
    }

    fn local_root_handle_mouse(
        &mut self,
        root: FrameId,
        input: &dom_api::MouseInput,
    ) -> dom_api::CursorKeyword {
        self.with_event_handler(
            root,
            dom_api::CursorKeyword::Default,
            |handler, host, document| handler.handle_mouse(host, document, input),
        )
    }

    fn local_root_recompute_under_mouse(
        &mut self,
        root: FrameId,
    ) -> Option<dom_api::CursorKeyword> {
        self.with_event_handler(root, None, |handler, host, document| {
            handler.recompute_under_mouse(host, document)
        })
    }

    fn local_root_mouse_leave(&mut self, root: FrameId) {
        self.with_event_handler(root, (), |handler, host, document| {
            handler.mouse_leave(host, document);
        });
    }

    fn local_root_handle_key(
        &mut self,
        root: FrameId,
        input: &dom_api::KeyInput,
    ) -> dom_api::EngineKeyResult {
        let result =
            self.with_event_handler(root, dom_api::KeyResult::Done, |handler, host, document| {
                handler.handle_key(host, document, input)
            });
        match result {
            dom_api::KeyResult::Done => dom_api::EngineKeyResult::Done,
            dom_api::KeyResult::TakeFocus { reverse } => {
                dom_api::EngineKeyResult::TakeFocus { reverse }
            }
            dom_api::KeyResult::AdvanceIntoRemote { owner, reverse } => self
                .remote_frame_of_owner(owner)
                .map_or(dom_api::EngineKeyResult::Done, |remote| {
                    dom_api::EngineKeyResult::AdvanceIntoRemote { remote, reverse }
                }),
            dom_api::KeyResult::UnconsumedScroll { key, shift } => {
                dom_api::EngineKeyResult::UnconsumedScroll { key, shift }
            }
        }
    }

    fn local_root_handle_bubbled_key_scroll(
        &mut self,
        root: FrameId,
        source: dom_api::RemoteFrameToken,
        key: dom_api::KeyScrollKey,
        shift: bool,
    ) -> bool {
        let Some((context, document)) = self.frame_context_and_document(root) else {
            return false;
        };
        let Some(owner) = self.remote_owner_in(root, source) else {
            return false;
        };
        let mut moved = false;
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let mut host = Host { scope: &mut scope };
            moved = dom_api::handle_bubbled_key_scroll(&mut host, &document, &owner, key, shift);
        });
        moved
    }

    fn local_root_popup_menu_closed(
        &mut self,
        root: FrameId,
        select: dom::NodeId,
        result: dom_api::PopupResult,
    ) {
        let Some(context) = self.frame_context(root) else {
            return;
        };
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let mut host = Host { scope: &mut scope };
            let select = dom_api::typed::ScriptHost::read(&mut host, |cx| {
                cx.node_by_id(select).map(|node| cx.root(node))
            });
            if let Some(select) = select {
                dom_api::popup_menu_closed(&mut host, &select, result);
            }
        }
        self.perform_microtask_checkpoint();
    }

    fn local_root_advance_focus(
        &mut self,
        root: FrameId,
        from: dom_api::AdvanceFocusFrom,
        reverse: bool,
    ) -> dom_api::AdvanceFocusResult {
        let Some((context, document)) = self.frame_context_and_document(root) else {
            return dom_api::AdvanceFocusResult::Exited;
        };
        let child_owner = match from {
            dom_api::AdvanceFocusFrom::Parent => None,
            dom_api::AdvanceFocusFrom::Child(remote) => match self.remote_owner_in(root, remote) {
                Some(owner) => Some(owner),
                None => return dom_api::AdvanceFocusResult::Exited,
            },
        };
        let outcome = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let mut host = Host { scope: &mut scope };
            let outcome = match child_owner.as_ref() {
                None => dom_api::advance_focus_from_parent(&mut host, &document, reverse),
                Some(owner) => {
                    dom_api::advance_focus_from_child(&mut host, &document, owner, reverse)
                }
            };
            state::report(&mut scope);
            outcome
        };
        self.perform_microtask_checkpoint();
        match outcome {
            dom_api::AdvanceOutcome::Landed => dom_api::AdvanceFocusResult::Landed,
            dom_api::AdvanceOutcome::RemoteFrame(owner) => {
                self.remote_frame_of_owner(owner).map_or(
                    dom_api::AdvanceFocusResult::Exited,
                    dom_api::AdvanceFocusResult::RemoteFrame,
                )
            }
            dom_api::AdvanceOutcome::Exited => dom_api::AdvanceFocusResult::Exited,
        }
    }

    fn local_root_set_focused_frame(&mut self, root: FrameId, target: dom_api::FocusedFrameTarget) {
        let Some((context, top)) = self.frame_context_and_document(root) else {
            return;
        };
        enum Resolved {
            Local(NodeRoot),
            Remote(NodeRoot),
            Elsewhere,
        }
        let resolved = match target {
            dom_api::FocusedFrameTarget::Local(token) => {
                let state = self.state();
                match state.frames.document_of_token_in(&state.dom, root, token) {
                    Some(doc) => Resolved::Local(doc),
                    None => return,
                }
            }
            dom_api::FocusedFrameTarget::Remote(token) => match self.remote_owner_in(root, token) {
                Some(owner) => Resolved::Remote(owner),
                None => Resolved::Elsewhere,
            },
            dom_api::FocusedFrameTarget::Elsewhere => Resolved::Elsewhere,
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let mut host = Host { scope: &mut scope };
            match resolved {
                Resolved::Local(doc) => dom_api::set_focused_frame_local(&mut host, &top, &doc),
                Resolved::Remote(owner) => {
                    dom_api::set_focused_frame_remote(&mut host, &top, &owner)
                }
                Resolved::Elsewhere => dom_api::set_focused_frame_elsewhere(&mut host, &top),
            }
            state::report(&mut scope);
        });
        self.perform_microtask_checkpoint();
    }

    fn local_root_init_focused_frame(
        &mut self,
        root: FrameId,
        target: dom_api::FocusedFrameTarget,
    ) {
        let Some((_, top)) = self.frame_context_and_document(root) else {
            return;
        };
        let local_doc = match target {
            dom_api::FocusedFrameTarget::Local(token) => {
                let state = self.state();
                state.frames.document_of_token_in(&state.dom, root, token)
            }
            _ => None,
        };
        let remote_owner = match target {
            dom_api::FocusedFrameTarget::Remote(token) => self.remote_owner_in(root, token),
            _ => None,
        };
        self.state().dom.mutate(|cx| {
            let top = top.get(cx.gc);
            if let Some(doc) = &local_doc {
                dom_api::init_focused_frame_local(cx, top, doc.get(cx.gc));
            } else if let Some(owner) = &remote_owner {
                dom_api::init_focused_frame_remote(cx, top, owner.get(cx.gc));
            } else {
                dom_api::init_focused_frame_elsewhere(cx, top);
            }
        });
    }

    fn local_root_is_locally_focused(&mut self, root: FrameId) -> bool {
        let Some((_, top)) = self.frame_context_and_document(root) else {
            return false;
        };
        self.state().dom.read(|cx| {
            matches!(
                cx.focused_frame_state(top.get(cx.gc)),
                dom::FocusedFrameState::Local(_)
            )
        })
    }

    fn local_root_has_animation_frames(&mut self, root: FrameId) -> bool {
        let State { dom, frames, .. } = self.state();
        let frames: Vec<_> = frames.iter_in(dom, root).collect();
        dom.read(|cx| {
            frames.iter().any(|frame| {
                cx.window_of(frame.document.get(cx.gc))
                    .is_some_and(|window| cx.has_animation_frames(window))
            })
        })
    }

    fn local_root_frames_in_tree_order(&mut self, root: FrameId) -> Vec<FrameId> {
        self.frames_with_contexts_in(root)
            .into_iter()
            .map(|(frame, ..)| frame)
            .collect()
    }

    fn all_frames(&mut self) -> Vec<FrameId> {
        self.state().frames.ids()
    }

    fn local_root_frames(&mut self, root: FrameId) -> Vec<FrameId> {
        let state = self.state();
        state.frames.ids_in(&state.dom, root)
    }

    fn local_root_documents_in_tree_order(&mut self, root: FrameId) -> Vec<NodeId> {
        let documents = match self
            .state()
            .frames
            .local_root_data(root)
            .and_then(|data| data.rendering_documents.clone())
        {
            Some(documents) => documents,
            None => self.walk_documents_in(root),
        };
        let state = self.state();
        documents
            .into_iter()
            .filter(|&document| {
                state
                    .frames
                    .of_document(&state.dom, document)
                    .is_some_and(|frame| {
                        state.frames.local_root_of(&state.dom, frame.id) == Some(root)
                    })
            })
            .collect()
    }

    fn local_root_begin_rendering_update(&mut self, root: FrameId) {
        let docs = self.walk_documents_in(root);
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.rendering_documents = Some(docs);
        }
    }

    fn local_root_end_rendering_update(&mut self, root: FrameId) {
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.rendering_documents = None;
        }
    }

    fn local_root_run_animation_frames(&mut self, root: FrameId, frame_time: Instant) {
        for (_, context, _) in self.frames_with_contexts_in(root) {
            self.in_context(&context, |scope| {
                let context = scope.get_current_context();
                crate::window::run_animation_frames(scope, context, frame_time);
            });
        }
        self.notify_rejected_promises();
    }

    fn set_page_focused(&mut self, page: PageId, focused: bool) {
        // The page knows once; each of its frame trees here follows.
        let roots = {
            let state = self.state();
            let changed = state.dom.read(|cx| {
                cx.page(page.0)
                    .is_some_and(|known| cx.set_page_is_focused(known, focused))
            });
            if !changed {
                return;
            }
            state.frames.local_roots_of_page(&state.dom, page)
        };
        let mut any = false;
        for root in roots {
            let Some(context) = self.frame_context(root) else {
                continue;
            };
            any = true;
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::window::set_page_focused(scope, context, focused);
        }
        if any {
            self.perform_microtask_checkpoint();
        }
    }

    fn set_page_visible(&mut self, page: PageId, visible: bool) {
        // The page knows once; each of its frame trees here follows.
        let roots = {
            let state = self.state();
            let changed = state.dom.read(|cx| {
                cx.page(page.0)
                    .is_some_and(|known| cx.set_page_is_hidden(known, !visible))
            });
            if !changed {
                return;
            }
            state.frames.local_roots_of_page(&state.dom, page)
        };
        let mut any = false;
        for root in roots {
            let Some((context, document)) = self.frame_context_and_document(root) else {
                continue;
            };
            any = true;
            self.in_context(&context, |scope| {
                let mut scope = state::scope(scope).expect("the engine's DOM");
                dom_api::page_visibility_changed(
                    &mut Host { scope: &mut scope },
                    &document,
                    visible,
                );
                state::report(&mut scope);
            });
        }
        if any {
            self.perform_microtask_checkpoint();
        }
    }

    fn local_root_flush_autofocus_candidates(&mut self, root: FrameId) {
        let Some((context, document)) = self.frame_context_and_document(root) else {
            return;
        };
        let flushed = self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let (state, _) = scope.state();
            if !state
                .dom
                .read(|cx| cx.has_autofocus_candidates(document.get(cx.gc)))
            {
                return false;
            }
            dom_api::flush_autofocus_candidates(&mut Host { scope: &mut scope }, &document);
            true
        });
        if flushed {
            self.perform_microtask_checkpoint();
        }
    }

    fn local_root_run_focus_fixup(&mut self, root: FrameId) {
        for (_, context, document) in self.frames_with_contexts_in(root) {
            self.in_context(&context, |scope| {
                let mut scope = state::scope(scope).expect("the engine's DOM");
                dom_api::focus_fixup(&mut Host { scope: &mut scope }, &document);
            });
        }
        self.perform_microtask_checkpoint();
    }

    fn react_to_environment_changes(&mut self, frame: FrameId) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::react_to_environment_changes(&mut Host { scope: &mut scope }, &document);
        });
        self.perform_microtask_checkpoint();
    }

    fn report_media_query_changes(&mut self, frame: FrameId) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        if !self
            .dom_mut()
            .read(|cx| cx.has_media_query_lists(document.get(cx.gc)))
        {
            return;
        }
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::report_media_query_changes(&mut Host { scope: &mut scope }, &document);
        });
        self.perform_microtask_checkpoint();
    }

    fn update_animations(
        &mut self,
        frame: FrameId,
        frame_time: Instant,
    ) -> dom_api::AnimationsUpdate {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return dom_api::AnimationsUpdate::default();
        };
        let (now, any) = self.dom_mut().read(|cx| {
            let document = document.get(cx.gc);
            let now = cx.window_of(document).map_or(0.0, |window| {
                cx.time_at(cx.window_context(window), frame_time)
            });
            (now, cx.has_animations(document))
        });
        if !any {
            self.dom_mut()
                .read(|cx| cx.tick_animations(document.get(cx.gc), now));
            return dom_api::AnimationsUpdate::default();
        }
        let update = self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::update_animations(&mut Host { scope: &mut scope }, &document, now)
        });
        self.perform_microtask_checkpoint();
        update
    }

    fn local_root_animations_want_frames(&mut self, root: FrameId) -> bool {
        let State { dom, frames, .. } = self.state();
        let frames: Vec<_> = frames.iter_in(dom, root).collect();
        dom.read(|cx| {
            frames
                .iter()
                .any(|frame| cx.animations_want_frames(frame.document.get(cx.gc)))
        })
    }

    fn set_session_history(&mut self, page: PageId, history: dom::SessionHistory) {
        self.dom_mut().read(|cx| {
            if let Some(page) = cx.page(page.0) {
                cx.set_page_session_history(page, history);
            }
        });
    }

    fn traverse_within_document(
        &mut self,
        frame: FrameId,
        url: &str,
        state: Option<Vec<u8>>,
        manual_scroll_restoration: bool,
        committed: &mut dyn FnMut(),
    ) -> bool {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return false;
        };
        let traversed = self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::traverse_within_document(
                &mut Host { scope: &mut scope },
                &document,
                url,
                state,
                manual_scroll_restoration,
                committed,
            )
        });
        self.perform_microtask_checkpoint();
        traversed
    }

    fn restore_history(
        &mut self,
        frame: FrameId,
        state: Option<Vec<u8>>,
        manual_scroll_restoration: bool,
    ) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::restore_history(
                &mut Host { scope: &mut scope },
                &document,
                state,
                manual_scroll_restoration,
            );
        });
    }

    fn start_pending_animations(&mut self, frame: FrameId) -> bool {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return false;
        };
        let started = self
            .dom_mut()
            .read(|cx| cx.start_pending_animations(document.get(cx.gc)));
        if started {
            self.in_context(&context, |scope| {
                let mut scope = state::scope(scope).expect("the engine's DOM");
                dom_api::settle_started_animations(&mut Host { scope: &mut scope }, &document);
            });
            self.perform_microtask_checkpoint();
        }
        started
            || self
                .dom_mut()
                .read(|cx| cx.animations_want_frames(document.get(cx.gc)))
    }

    fn webdriver_send_keys(
        &mut self,
        frame: FrameId,
        element: dom::NodeId,
        text: &str,
    ) -> Result<bool, dom_api::WebDriverActionError> {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return Err(dom_api::WebDriverActionError::Query(
                dom_api::WebDriverQueryError::NotShown,
            ));
        };
        let result = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let result = dom_api::webdriver_send_keys(
                &mut Host { scope: &mut scope },
                &document,
                element,
                text,
            );
            state::report(&mut scope);
            result
        };
        self.perform_microtask_checkpoint();
        result
    }

    fn webdriver_clear(
        &mut self,
        frame: FrameId,
        element: dom::NodeId,
    ) -> Result<(), dom_api::WebDriverActionError> {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return Err(dom_api::WebDriverActionError::Query(
                dom_api::WebDriverQueryError::NotShown,
            ));
        };
        let result = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let result =
                dom_api::webdriver_clear(&mut Host { scope: &mut scope }, &document, element);
            state::report(&mut scope);
            result
        };
        self.perform_microtask_checkpoint();
        result
    }

    fn webdriver_query(
        &mut self,
        frame: FrameId,
        query: &dom_api::WebDriverQuery<'_>,
    ) -> Result<dom_api::WebDriverAnswer, dom_api::WebDriverQueryError> {
        let Some((_, document)) = self.frame_context_and_document(frame) else {
            return Err(dom_api::WebDriverQueryError::NotShown);
        };
        let state =
            bindings::isolate_state_mut::<State>(self.data.isolate()).expect("the engine's DOM");
        let State { dom, layouts, .. } = state;
        dom.mutate(|cx| {
            dom_api::webdriver_answer(
                &dom_api::ApiCx::with_layouts(cx, layouts),
                document.get(cx.gc),
                query,
            )
        })
    }

    fn execute_webdriver_script(
        &mut self,
        frame: FrameId,
        id: u64,
        body: &str,
        args: &[dom_api::WebDriverValue],
        is_async: bool,
    ) -> Result<(), dom_api::WebDriverScriptError> {
        let Some(context) = self.frame_context(frame) else {
            return Err(dom_api::WebDriverScriptError(
                "the frame has no document".into(),
            ));
        };
        let started = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let _entry = bindings::trace::enter_script();
            crate::webdriver::execute(scope, id, body, args, is_async)
        };
        self.perform_microtask_checkpoint();
        started
    }

    fn take_webdriver_results(
        &mut self,
    ) -> Vec<(
        u64,
        Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError>,
    )> {
        let state =
            bindings::isolate_state_mut::<State>(self.data.isolate()).expect("the engine's DOM");
        std::mem::take(&mut state.webdriver_results)
    }

    fn webdriver_element_property(
        &mut self,
        frame: FrameId,
        element: dom::NodeId,
        name: &str,
    ) -> Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError> {
        let Some(context) = self.frame_context(frame) else {
            return Err(dom_api::WebDriverScriptError(
                "the frame has no document".into(),
            ));
        };
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let _entry = bindings::trace::enter_script();
        crate::webdriver::element_property(scope, element, name)
    }

    fn until_next_timer(&mut self) -> Option<std::time::Duration> {
        let State { dom, frames, .. } = self.state();
        dom.read(|cx| {
            frames
                .iter()
                .filter_map(|frame| {
                    dom_api::until_next_due(
                        cx,
                        dom::GlobalRef::Window(cx.window_of(frame.document.get(cx.gc))?),
                    )
                })
                .min()
        })
    }

    fn run_dom_task(&mut self, number: u64) -> bool {
        let frames = self.frames_as_made();
        let found = self.state().dom.read(|cx| {
            frames
                .iter()
                .enumerate()
                .find_map(|(index, (_, _, document))| {
                    let window = cx.window_of(document.get(cx.gc))?;
                    let queue = cx.task_numbered(cx.window_context(window), number)?;
                    Some((queue, index, cx.now_since(Some(window))))
                })
        });
        let Some((queue, index, now)) = found else {
            return false;
        };
        let context = frames[index].1.clone();
        let ran = self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            crate::window::run_task(scope, context, queue, now, number)
        });
        if ran {
            self.notify_rejected_promises();
        }
        ran
    }

    fn has_dom_task_due_for(&mut self, ms: f64) -> bool {
        let frames = self.frames_as_made();
        self.state().dom.read(|cx| {
            let by = cx.dom_now() - ms;
            frames.iter().any(|(_, _, document)| {
                cx.window_of(document.get(cx.gc))
                    .is_some_and(|window| cx.has_task_due_by(cx.window_context(window), by))
            })
        })
    }

    fn port_messages_arrived(&mut self) {
        let frames = self.frames_as_made();
        self.state().dom.read(|cx| {
            for (_, _, document) in &frames {
                if let Some(window) = cx.window_of(document.get(cx.gc)) {
                    cx.port_messages_arrived(cx.window_context(window));
                }
            }
        });
    }

    fn has_resize_observations(&mut self, frame: FrameId) -> bool {
        let Some(context) = self.frame_context(frame) else {
            return false;
        };
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            crate::window::has_resize_observations(scope, context)
        })
    }

    fn gather_and_broadcast_resizes(
        &mut self,
        frame: FrameId,
        depth: usize,
    ) -> dom_api::ResizeObserverRound {
        let Some(context) = self.frame_context(frame) else {
            return dom_api::ResizeObserverRound::default();
        };
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            crate::window::gather_and_broadcast_resizes(scope, context, depth)
        })
    }

    fn report_resize_loop_error(&mut self, frame: FrameId) {
        let Some(context) = self.frame_context(frame) else {
            return;
        };
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            crate::window::report_resize_loop_error(scope, context);
        });
    }

    fn set_worker_host(&mut self, host: Box<dyn dom_api::WorkerHost>) {
        if let Some(waker) = host.port_waker() {
            self.state().dom.set_port_waker(waker);
        }
        self.state().caches.worker_host = Some(host);
    }

    fn worker_message(&mut self, id: u64, message: dom::SerializedMessage) {
        let Some((_, worker)) = self.worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| cx.post_worker_object_message(worker.get(cx.gc), message));
    }

    fn worker_error(&mut self, id: u64, error: &dom_api::WorkerError) {
        let Some((context, worker)) = self.worker_object(id) else {
            return;
        };
        self.in_context(&context, |scope| {
            crate::worker::worker_error_in(scope, &worker, error);
        });
    }

    fn worker_script_failed(&mut self, id: u64) {
        let Some((context, worker)) = self.worker_object(id) else {
            return;
        };
        self.in_context(&context, |scope| {
            crate::worker::worker_script_failed_in(scope, &worker);
        });
    }

    fn worker_closed(&mut self, id: u64) {
        if let Some((_, worker)) = self.worker_object(id) {
            self.state()
                .dom
                .mutate(|cx| cx.close_worker_object(worker.get(cx.gc)));
        }
    }

    fn has_idle_callbacks(&mut self) -> bool {
        self.any_window(|cx, window| cx.has_idle_callbacks(window))
    }

    fn has_runnable_idle_callback(&mut self) -> bool {
        self.any_window(|cx, window| cx.has_runnable_idle_callback(window))
    }

    fn start_idle_period(&mut self) {
        let frames = self.frames_as_made();
        self.state().dom.mutate(|cx| {
            for (_, _, document) in &frames {
                if let Some(window) = cx.window_of(document.get(cx.gc)) {
                    cx.start_idle_period(window);
                }
            }
        });
    }

    fn run_idle_callback(&mut self, deadline: Instant) -> bool {
        let roots = self.state().frames.local_root_ids();
        for root in roots {
            for (_, context, _) in self.frames_with_contexts_in(root) {
                let ran = self.in_context(&context, |scope| {
                    let context = scope.get_current_context();
                    crate::window::run_idle_callback(scope, context, deadline)
                });
                if ran {
                    self.notify_rejected_promises();
                    return true;
                }
            }
        }
        false
    }

    fn local_root_set_input_monitor(
        &mut self,
        root: FrameId,
        monitor: Box<dyn dom_api::InputMonitor>,
    ) {
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.input_monitor = Some(monitor);
        }
    }

    fn local_root_set_storage_host(&mut self, root: FrameId, host: Box<dyn dom_api::StorageHost>) {
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.storage_host = Some(host);
        }
    }

    fn set_cookie_host(&mut self, host: Box<dyn dom_api::CookieHost>) {
        self.state().cookie_host = Some(host);
    }

    fn storage_area_changed(
        &mut self,
        area: u64,
        mutation: dom::StorageMutation,
        old_value: Option<String>,
        changed: bool,
        url: String,
        source: Option<u64>,
    ) {
        self.state().dom.mutate(|cx| {
            cx.storage_area_changed(area, mutation, old_value, changed, url, source);
        });
    }

    fn storage_change_failed(&mut self, area: u64, key: &str, value: Option<String>) {
        self.state()
            .dom
            .mutate(|cx| cx.storage_change_failed(area, key, value));
    }

    fn run_platform_tasks(&mut self) -> bool {
        let _entry = bindings::trace::enter_script();
        self.data.pump_platform_tasks()
    }

    fn set_platform_task_waker(
        &mut self,
        waker: std::sync::Arc<dyn Fn(Option<std::time::Instant>) + Send + Sync>,
    ) {
        self.data.set_platform_task_waker(waker);
    }

    fn terminator(&mut self) -> Box<dyn Fn() + Send> {
        let terminator = V8Engine::terminator(self);
        Box::new(move || terminator.terminate())
    }

    fn local_root_take_frames_changed(&mut self, root: FrameId) -> bool {
        self.state()
            .frames
            .local_root_data_mut(root)
            .is_some_and(|data| std::mem::take(&mut data.changed))
    }

    fn local_root_set_frame_client(
        &mut self,
        root: FrameId,
        client: Box<dyn dom_api::FrameClient>,
    ) {
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.client = Some(client);
        }
    }

    fn local_root_send_image_fetches(&mut self, root: FrameId) {
        crate::frames::send_image_fetches(self.state(), root);
    }

    fn local_root_send_script_fetches(&mut self, root: FrameId) {
        crate::frames::send_script_fetches(self.state(), root);
    }

    fn local_root_send_sheet_fetches(&mut self, root: FrameId) {
        crate::frames::send_sheet_fetches(self.state(), root);
    }

    fn local_root_tell_title(&mut self, root: FrameId) {
        let state = self.state();
        state.frames.tell_title(root, &state.dom);
    }

    fn tell_lifecycle(&mut self, frame: FrameId, event: dom_api::DocumentLifecycle) {
        crate::frames::tell_lifecycle(self.state(), frame, event);
    }

    fn local_root_set_load_sink(&mut self, root: FrameId, sink: Box<dyn dom_api::LoadSink>) {
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            data.load_sink = Some(sink);
        }
    }

    fn set_console_sink(&mut self, sink: ConsoleSink) {
        self.data.set_console_sink(Box::new(move |message| {
            sink(ConsoleMessage {
                text: message.text,
                url: message.url,
                line: message.line,
                uncaught: message.uncaught,
            });
        }));
    }

    fn take_harness_results(&mut self) -> Option<String> {
        let results = &mut self.state().harness_results;
        (!results.is_empty()).then(|| results.remove(0).1)
    }

    fn local_root_take_harness_results(&mut self, root: FrameId) -> Option<String> {
        let results = &mut self.state().harness_results;
        let at = results.iter().position(|(of, _)| *of == Some(root))?;
        Some(results.remove(at).1)
    }

    fn local_root_document(&mut self, root: FrameId) -> Option<NodeRoot> {
        self.state()
            .frames
            .get(root)
            .map(|frame| frame.document.clone())
    }

    fn set_frame_name(&mut self, frame: FrameId, name: &str) {
        let Some(document) = self
            .state()
            .frames
            .get(frame)
            .map(|frame| frame.document.clone())
        else {
            return;
        };
        self.state().dom.mutate(|cx| {
            if let Some(window) = cx.window_of(document.get(cx.gc)) {
                cx.set_window_name(window, name.to_owned());
            }
        });
    }

    fn set_idle(&mut self, idle: bool) {
        self.data.set_idle(idle);
    }

    fn local_root_devtools_attach(
        &mut self,
        root: FrameId,
        session: String,
        send: DevToolsSend,
        state: Option<&[u8]>,
    ) {
        let Some(context_group) = self
            .state()
            .frames
            .local_root_data(root)
            .map(|data| data.engine.context_group)
        else {
            return;
        };
        self.data
            .devtools_attach(session, context_group, send, state);
    }

    fn devtools_state(&self, session: &str) -> Option<Vec<u8>> {
        self.data.devtools_state(session)
    }

    fn devtools_detach(&mut self, session: &str) {
        self.data.devtools_detach(session);
    }

    fn dispatch_devtools_message(&mut self, session: &str, message: &str) -> bool {
        let entry = bindings::trace::enter_script();
        let dispatched = self.data.dispatch_devtools_message(session, message);
        drop(entry);
        if dispatched {
            self.perform_microtask_checkpoint();
        }
        dispatched
    }

    fn set_devtools_queue(&mut self, queue: Box<dyn DevToolsQueue>) -> DevToolsInterrupter {
        self.data
            .set_devtools_queue(Box::new(crate::devtools::Queue(
                queue,
                std::cell::RefCell::default(),
            )))
    }

    fn set_stacks_wanted(&mut self, requests: bool, frames: bool) {
        self.state().dom.set_stacks_wanted(requests, frames);
    }

    fn local_root_devtools_page(&mut self, root: FrameId) -> Box<dyn dom_api::DevToolsPage + '_> {
        Box::new(crate::devtools_page::Page::new(self.data.isolate(), root))
    }

    fn local_root_context_group(&mut self, root: FrameId) -> Option<i32> {
        self.state()
            .frames
            .local_root_data(root)
            .map(|data| data.engine.context_group)
    }
}

impl V8Engine {
    fn give_opaque_token(&mut self, frame: FrameId) {
        let Some((context, _)) = self.frame_context_and_document(frame) else {
            return;
        };
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        crate::frames::set_origin_token(&mut scope, context, None);
    }

    fn create_window_reusing(
        &mut self,
        frame: FrameId,
        url: &str,
        time_origin: Instant,
        reuse: bool,
        cross_origin_isolated: bool,
    ) -> Option<NodeRoot> {
        // HTML's: an initial `about:blank` navigated to a document of its
        // origin keeps its window ("If browsingContext's active document's
        // is initial about:blank is true, and [its] origin is same
        // origin-domain with navigationParams's origin, then set window to
        // browsingContext's active window"): a child frame's, and a
        // popup's (a main frame's, of its opener's origin).
        let initial = {
            let state = self.state();
            state
                .frames
                .get(frame)
                .filter(|known| reuse && known.initial)
                .and_then(|known| {
                    // Where it is: the DOM's tree's.
                    let (local_root, owner) = state.dom.read(|cx| {
                        Some((
                            dom_api::frame_tree::local_root(cx, frame)?,
                            dom_api::frame_tree::owner(cx, frame).map(|owner| cx.root(owner)),
                        ))
                    })?;
                    Some((
                        local_root,
                        owner,
                        known.engine.context.clone(),
                        known.document.clone(),
                    ))
                })
        };
        if let Some((local_root, owner, context, document)) = initial
            && !self
                .state()
                .dom
                .read(|cx| cx.has_opaque_origin(document.get(cx.gc)))
            && self.inherits_origin(&document, owner.is_none(), url)
        {
            let document = match owner {
                Some(owner) => self.reuse_initial_window(frame, &context, url, time_origin, &owner),
                None => {
                    self.reuse_initial_top_window(frame, local_root, &context, url, time_origin)
                }
            };
            // The window has the capability its new document was committed
            // with (its initial `about:blank` had its creator's), and what
            // that now lets it have.
            self.state().dom.mutate(|cx| {
                dom_api::set_document_cross_origin_isolated(
                    cx,
                    document.get(cx.gc),
                    cross_origin_isolated,
                );
            });
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::conditional_features::install(scope, context);
            return Some(document);
        }
        let web_tests = self.settings.web_tests;
        let (is_root, local_root, devtools_token, context_group) = {
            let State { frames, dom, .. } = self.state();
            if let Some(root_data) = frames.local_root_data(frame) {
                (
                    true,
                    root_data.id,
                    frames.devtools_token(dom, frame)?,
                    root_data.engine.context_group,
                )
            } else {
                let existing = frames.get(frame)?;
                let local_root = frames.local_root_of(dom, frame)?;
                let root_data = frames.local_root_data(local_root)?;
                (
                    false,
                    local_root,
                    frames.devtools_token(dom, existing.id)?,
                    root_data.engine.context_group,
                )
            }
        };
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let bootstrap = v8::Local::new(scope, &self.bootstrap);
        let scope = &mut v8::ContextScope::new(scope, bootstrap);
        // A child frame's place: its parent and iframe, as they were.
        let place = if is_root {
            None
        } else {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let (state, _) = state_scope.state();
            state.frames.get(frame)?;
            Some(state.dom.read(|cx| {
                (
                    dom_api::frame_tree::local_parent(cx, frame),
                    dom_api::frame_tree::owner(cx, frame).map(|owner| cx.root(owner)),
                )
            }))
        };
        // The frame's realm and document before, if it has one: it navigates.
        let (before, before_document) = {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let (state, _) = state_scope.state();
            state
                .frames
                .get(frame)
                .map(|frame| (frame.engine.context.clone(), frame.document.clone()))
                .unzip()
        };
        // A child frame that navigates: the frames of its document before go with it.
        if !is_root && before.is_some() {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            dom_api::discard_descendants(
                &mut crate::listeners::Host {
                    scope: &mut state_scope,
                },
                frame,
            );
        }
        // HTML's `WindowProxy`: detach the old realm's global proxy.
        let proxy = before.as_ref().map(|context| {
            let context = v8::Local::new(scope, context);
            crate::window_properties::detached(
                &mut state::scope(scope).expect("the engine's DOM"),
                context,
            );
            let proxy = context.global(scope);
            // Leaving `state.frames`: reset to an unshared security token so a
            // later `document.domain` change on a shared origin document never
            // leaves a stale matching token on this detached realm.
            context.use_default_security_token();
            context.detach_global();
            proxy
        });
        // A local root's first document, where its frame was a proxy
        // (`configure_local_root`'s `replaces`): the proxy goes, and its
        // global proxy is the new realm's, as a child frame's is when its
        // document comes back to its parent's process.
        // Whether it is its page's main frame: asked before the proxy it
        // takes the place of goes, which is the page's until then.
        let is_main_frame = {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let (state, _) = state_scope.state();
            state.frames.is_main_frame(&state.dom, frame)
        };
        let replaced = if is_root && before.is_none() {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let (state, _) = state_scope.state_mut();
            let replaced = state
                .frames
                .local_root_data_mut(frame)
                .and_then(|data| data.replaces.take());
            // Its frame stays in the tree, and its record with it, till
            // the new document's takes its place.
            replaced.and_then(|replaced| state.frames.remote_window(&state.dom, replaced))
        } else {
            None
        };
        let proxy = proxy.or_else(|| {
            let replaced = replaced.as_ref()?;
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let (state, mut no_gc) = state_scope.state();
            state
                .dom
                .read(|cx| no_gc.wrapper(cx.object_wrapper_edge(replaced.get(cx.gc).into())))
        });
        // A local root navigates: clear ONLY this local root's context group
        // before reporting the new realm.
        if is_root && before.is_some() {
            crate::devtools::realms_cleared(scope, context_group);
        }
        let context = create_window_realm(scope, url, proxy, cross_origin_isolated);
        {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let parent = place
                .as_ref()
                .and_then(|(parent, _)| *parent)
                .and_then(|parent| {
                    let (state, _) = state_scope.state();
                    state.frames.get(parent).map(|frame| {
                        let has_domain = state
                            .dom
                            .read(|cx| cx.has_document_domain(frame.document.get(cx.gc)));
                        (frame.engine.context.clone(), has_domain)
                    })
                });
            crate::frames::set_security_token(
                &mut state_scope,
                context,
                url,
                parent.as_ref().map(|(ctx, _)| ctx),
                parent.as_ref().is_some_and(|(_, has_domain)| *has_domain),
            );
        }
        let global = context.global(scope);
        let (document, document_id, direct, detached) = {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let (state, mut no_gc) = scope.state_mut();
            // The frames in the document before go as the DOM's frame
            // shows the new one: their records here by its list.
            let direct = state
                .dom
                .read(|cx| dom_api::frame_tree::children_tokens(cx, frame));
            state.dom.mutate(|cx| {
                let window = no_gc
                    .unwrap::<Window>(cx.gc, global)
                    .expect("a realm's window");
                cx.set_window_time_origin(window, time_origin);
                let document = cx.window_document(window);
                cx.set_ready_state(document, dom::DocumentReadyState::Loading);
                if let Some((_, Some(owner))) = &place {
                    let owner_ref = owner.get(cx.gc);
                    if url.starts_with("about:") || url.starts_with("javascript:") {
                        cx.set_origin_source(document, cx.document_of(owner_ref));
                    }
                }
                let detached: Vec<FrameId> = cx
                    .frame(frame.0)
                    .map(|shown| cx.set_frame_document(shown, document))
                    .unwrap_or_default()
                    .into_iter()
                    .map(FrameId)
                    .collect();
                (cx.root(document), cx.node_id(document), direct, detached)
            })
        };
        if !is_root {
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            let (state, _) = state_scope.state_mut();
            state
                .frames
                .tell_document_created(&state.dom, frame, document_id);
        }
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            if let Some(before) = before.as_ref().filter(|_| !is_root) {
                crate::devtools::realm_destroyed(scope, before);
            }
            let mut state_scope = state::scope(scope).expect("the engine's DOM");
            crate::devtools::realm_created(
                &mut state_scope,
                context,
                context_group,
                is_root,
                Some(devtools_token),
                &document,
            );
            if web_tests && is_root {
                install_test_runner(scope, global);
            }
        }
        let global_context = v8::Global::new(scope, context);
        let removed_children = {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            let state = scope.state_mut().0;
            // Terminate workers of ONLY the frame(s) being replaced (for a
            // local root, only its own subtree — never another local root!).
            let gone: Vec<NodeRoot> = if is_root {
                state
                    .frames
                    .iter_in(&state.dom, local_root)
                    .map(|existing| existing.document.clone())
                    .collect()
            } else {
                state
                    .frames
                    .get(frame)
                    .map(|existing| existing.document.clone())
                    .into_iter()
                    .collect()
            };
            crate::frames::terminate_workers(state, &gone);
            let removed_children = if is_root {
                let removed = state.frames.take_gone(local_root, &direct, &detached);
                if let Some(data) = state.frames.local_root_data_mut(local_root) {
                    data.event_handler = dom_api::EventHandler::default();
                }
                removed
            } else {
                Vec::new()
            };
            crate::frames::set_frame(
                &mut state.frames,
                crate::frames::new_frame(frame, global_context, document.clone(), false),
            );
            // HTML's `opener`, `opened_by_script`, and `window.name` belong to
            // the browsing context: carry them onto the new window, and
            // retarget every top-level window whose `opener` pointed at the
            // old window to the new window so a later close clears `opener`.
            if let Some(before) = &before_document {
                let tops: Vec<NodeRoot> = state
                    .frames
                    .iter()
                    .filter(|existing| state.frames.is_main_frame(&state.dom, existing.id))
                    .map(|existing| existing.document.clone())
                    .collect();
                state.dom.mutate(|cx| {
                    let (Some(before), Some(after)) = (
                        cx.window_of(before.get(cx.gc)),
                        cx.window_of(document.get(cx.gc)),
                    ) else {
                        return;
                    };
                    if is_main_frame {
                        cx.set_window_opener(after, cx.window_opener(before));
                        cx.set_window_opened_by_script(after, cx.window_opened_by_script(before));
                        cx.set_window_closing(after, cx.window_closing(before));
                    }
                    cx.set_window_name(after, cx.window_name(before));
                    for top in &tops {
                        if let Some(top) = cx.window_of(top.get(cx.gc))
                            && cx
                                .window_opener(top)
                                .is_some_and(|opener| opener.ptr_eq(before.into()))
                        {
                            cx.set_window_opener(top, Some(after.into()));
                        }
                    }
                });
            } else if is_root
                && let Some(replicated_name) = state
                    .frames
                    .local_root_data(local_root)
                    .map(|data| data.replication.name.clone())
                    .filter(|name| !name.is_empty())
            {
                state.dom.mutate(|cx| {
                    if let Some(window) = cx.window_of(document.get(cx.gc)) {
                        cx.set_window_name(window, replicated_name);
                    }
                });
            }
            // A local root's first document: its window's opener is the
            // one the browser told of (a popup's document came to this
            // process); and what the proxy it replaces opened has the new
            // window as its opener.
            if is_root && before_document.is_none() {
                let opener = state
                    .frames
                    .local_root_data_mut(local_root)
                    .and_then(|data| data.opener.take())
                    .and_then(|opener| state.frames.window_of_token(&state.dom, opener));
                if let Some(opener) = opener {
                    state.dom.mutate(|cx| {
                        if let Some(window) = cx.window_of(document.get(cx.gc)) {
                            cx.set_window_opener(window, opener.get(cx));
                        }
                    });
                }
                if state
                    .frames
                    .local_root_data(local_root)
                    .is_some_and(|data| data.opened_by_script)
                {
                    state.dom.mutate(|cx| {
                        if let Some(window) = cx.window_of(document.get(cx.gc)) {
                            cx.set_window_opened_by_script(window, true);
                        }
                    });
                }
                if let Some(replaced) = &replaced {
                    state.frames.retarget_openers(
                        &mut state.dom,
                        &dom_api::WindowRoot::Remote(replaced.clone()),
                        &dom_api::WindowRoot::Local(document.clone()),
                    );
                }
            }
            // A local root under a parent in another process: its frame is
            // that parent's child from its first document on, where the
            // remote frame it replaces was if there is one (its `parent`
            // and `top`, and the parent's `frames`, are its browsing
            // context's, as its name is).
            if is_root {
                let parent = state
                    .frames
                    .local_root_data(local_root)
                    .and_then(|data| data.remote_parent)
                    .and_then(|parent| state.frames.remote_window(&state.dom, parent));
                let below = state.dom.mutate(|cx| {
                    let Some(root) = cx.frame(local_root.0) else {
                        return Vec::new();
                    };
                    if let Some(replaced) = &replaced {
                        // The proxies of the frames in the document that
                        // was go with it.
                        return cx.replace_remote_frame(replaced.get(cx.gc), root);
                    }
                    if let Some(parent) = &parent
                        && cx.frame_parent(root).is_none()
                    {
                        let parent = parent.get(cx.gc);
                        let last = cx.remote_window_children(parent).last().copied();
                        cx.set_frame_remote_parent(root, parent, last);
                    }
                    Vec::new()
                });
                state.frames.remotes_gone(&below);
            }
            removed_children
        };
        if !removed_children.is_empty() {
            crate::frames::reset_detached_tokens(scope, &removed_children);
        }
        Some(document)
    }

    fn queue_mutation_delivery(&mut self) {
        let Some(context) = self.any_frame_context() else {
            return;
        };
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        state::report(&mut state::scope(scope).expect("the engine's DOM"));
    }

    fn notify_rejected_promises(&mut self) {
        let rejected = self.data.take_rejected_promises();
        if rejected.is_empty() {
            return;
        }
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        for rejection in rejected {
            let context = v8::Local::new(scope, &rejection.context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let promise = v8::Local::new(scope, &rejection.promise);
            let reason = v8::Local::new(scope, &rejection.reason);
            let global = context.global(scope);
            {
                let mut scope = state::scope(scope).expect("the engine's DOM");
                let (window, context_group) = {
                    let (state, mut no_gc) = scope.state();
                    let (window, doc_id) = state.dom.read(|cx| {
                        let Some(window) = no_gc.unwrap::<Window>(cx.gc, global) else {
                            return (None, None);
                        };
                        let doc_id = cx.node_id(cx.window_document(window));
                        (Some(Persistent::new(cx.gc, window)), Some(doc_id))
                    });
                    let group = doc_id
                        .and_then(|id| state.frames.of_document(&state.dom, id))
                        .and_then(|frame| {
                            crate::frames::context_group_of(&state.frames, &state.dom, frame.id)
                        })
                        .unwrap_or(0);
                    (window, group)
                };
                let not_canceled = match window {
                    Some(window) => dom_api::report_unhandled_rejection(
                        &mut Host { scope: &mut scope },
                        &window,
                        promise.into(),
                        reason,
                    ),
                    None => true,
                };
                if not_canceled {
                    let text = reason.to_rust_string_lossy(scope.scope());
                    bindings::devtools::report_uncaught(
                        scope.scope(),
                        bindings::devtools::ConsoleMessage {
                            text: format!("(in promise) {text}"),
                            url: String::new(),
                            line: 0,
                            uncaught: true,
                        },
                    );
                    let state = scope.state_mut().0;
                    state.uncaught_exceptions = state.uncaught_exceptions.wrapping_add(1);
                    crate::devtools::rejection_unhandled(
                        scope.scope(),
                        context,
                        context_group,
                        promise,
                        reason,
                        &text,
                    );
                }
            }
            let _entry = bindings::trace::enter_script();
            scope.perform_microtask_checkpoint();
        }
    }
}

/// `testRunner` on `global` (web tests): `reportHarnessResults(text)` keeps
/// the text for the host.
pub(crate) fn install_test_runner(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
) {
    let runner = v8::Object::new(scope);
    let report = v8::FunctionTemplate::new(scope, report_harness_results);
    let report = report.get_function(scope).expect("a function");
    let name = string(scope, "reportHarnessResults");
    runner.set(scope, name.into(), report.into());
    let name = string(scope, "testRunner");
    global.define_own_property(
        scope,
        name.into(),
        runner.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
}

fn report_harness_results(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    let text = args.get(0).to_rust_string_lossy(scope);
    let context = scope.get_current_context();
    let context = v8::Global::new(scope, context);
    if let Some(state) = bindings::isolate_state_mut::<State>(scope) {
        let local_root = state
            .frames
            .iter()
            .find(|frame| frame.engine.context == context)
            .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id));
        // Keep the latest report per local root.
        state.harness_results.retain(|(of, _)| *of != local_root);
        state.harness_results.push((local_root, text));
    }
}
