//! The DOM's script engine (`dom_api::ScriptEngine`) on V8: one isolate per
//! renderer process hosting one or more pages ([`PageId`]) and local roots
//! ([`dom_api::EngineLocalRoot`]), each frame holding one active realm and
//! document at a time (`create_window_realm`), its classic/module scripts and
//! microtasks; with web tests, a `testRunner` on each local root's window
//! (Blink's `WebTestControlHost`'s `testRunner`, its `reportHarnessResults`).

use std::time::Instant;

use bindings::V8PerIsolateData;
use dom::{Dom, NodeId, NodeRoot, PlaceholderFlush, Window};
use dom_api::{
    ClassicScript, ConsoleMessage, DevToolsInterrupter, DevToolsQueue, DevToolsSend,
    DocumentReadiness, EngineSettings, FrameId, PageId, ScriptEngine,
};
use elise::Persistent;

use crate::listeners::{Host, ReportAt, report_caught};
use crate::state::{self, State};
use crate::templates::string;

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
        Self { bootstrap, data }
    }

    pub fn terminator(&mut self) -> ScriptTerminator {
        ScriptTerminator(self.data.isolate().thread_safe_handle())
    }

    pub fn boxed(settings: EngineSettings) -> Box<dyn ScriptEngine> {
        Box::new(Self::new(settings))
    }

    #[doc(hidden)]
    pub fn active_transform_codecs(&mut self) -> usize {
        self.state().caches.hosts.streams.active_transform_codecs()
    }

    #[doc(hidden)]
    pub fn active_stream_ports(&mut self) -> usize {
        self.state().caches.hosts.streams.active_stream_ports()
    }

    #[doc(hidden)]
    pub fn sent_frame_policies(&mut self) -> usize {
        self.state().frames.sent_frame_policies_len()
    }

    #[doc(hidden)]
    pub fn pending_promises(&mut self) -> usize {
        self.state().when_defined.len()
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
    /// `initial` is same origin-domain with it (HTML's window reuse check),
    /// by what decides the new one's origin (`dom_api::commit_document`):
    /// `source`'s, the document it has its origin from (the one its host
    /// named, or a child frame's iframe's for an `about:` or `javascript:`
    /// URL), if it has one; else its URL's, the same tuple origin when
    /// `initial` has not set `document.domain` (a new HTTP(S) document
    /// starts with no domain).
    fn keeps_initial_window(
        &mut self,
        initial: &NodeRoot,
        url: &str,
        source: Option<&NodeRoot>,
    ) -> bool {
        let state = self.state();
        if let Some(source) = source {
            return state
                .dom
                .read(|cx| dom_api::same_origin_domain(cx, initial.get(cx.gc), source.get(cx.gc)));
        }
        let (of_initial, has_domain) = state.dom.read(|cx| {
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
    /// window stays (`keeps_initial_window`), its new document as `new`
    /// says.
    fn reuse_initial_window(
        &mut self,
        frame: FrameId,
        context: &v8::Global<v8::Context>,
        time_origin: Instant,
        new: &Committed<'_>,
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
            let source = new.source.map(|source| source.get(cx.gc));
            dom_api::commit_document(cx, document, Some(new.url), new.flags, source);
            cx.reuse_window(window, document);
            cx.set_window_time_origin(window, time_origin);
            cx.set_ready_state(document, dom::DocumentReadyState::Loading);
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
    /// stays (`keeps_initial_window`): a popup's first document of its opener's
    /// origin, which keeps the window its opener had (`w = open(url);
    /// w.onload = ...`). As a main frame's new document does otherwise, the
    /// old one's workers and child frames go and the local root's input
    /// state starts over; the realm and its window stay.
    fn reuse_initial_top_window(
        &mut self,
        frame: FrameId,
        local_root: FrameId,
        context: &v8::Global<v8::Context>,
        time_origin: Instant,
        new: &Committed<'_>,
    ) -> NodeRoot {
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let local = v8::Local::new(scope, context);
        let scope = &mut v8::ContextScope::new(scope, local);
        let global = local.global(scope);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        let (state, mut no_gc) = scope.state_mut();
        // The workers of the document before go with it; those of the
        // frames that were in it go with their frames.
        let own: Vec<NodeRoot> = state
            .frames
            .get(frame)
            .map(|existing| existing.document.clone())
            .into_iter()
            .collect();
        crate::frames::terminate_workers(state, &own);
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
            let source = new.source.map(|source| source.get(cx.gc));
            dom_api::commit_document(cx, document, Some(new.url), new.flags, source);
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
        // As an iframe's taken out.
        dom_api::frames_gone(&mut Host { scope: &mut scope }, local_root, &direct, &gone);
        crate::window::set_realm_document(local, document_id);
        crate::frames::set_frame(
            &mut scope.state_mut().0.frames,
            crate::frames::new_frame(frame, context.clone(), document.clone(), false),
        );
        crate::window::update_cached_accessors(&mut scope, global);
        document
    }

    /// The frames of local root `root`'s subtree in tree order, with their
    /// realms and documents.
    fn frames_with_contexts_in(
        &mut self,
        root: FrameId,
    ) -> Vec<(FrameId, v8::Global<v8::Context>, NodeRoot)> {
        let state = self.state();
        state
            .frames
            .in_tree_order(&state.dom, root)
            .into_iter()
            .map(|(_, frame)| {
                (
                    frame.id,
                    frame.engine.context.clone(),
                    frame.document.clone(),
                )
            })
            .collect()
    }

    /// Local root `root`'s tree's documents in tree order.
    fn walk_documents_in(&mut self, root: FrameId) -> Vec<NodeId> {
        let state = self.state();
        state.frames.walk_documents_in(&state.dom, root)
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

    /// The document's context that waits for the answer to an `estimate()`'s
    /// request `id`, and its realm.
    fn awaiting_storage_estimate(
        &mut self,
        id: u64,
    ) -> Option<(v8::Global<v8::Context>, Persistent<dom::ExecutionContext>)> {
        let frames = self.frames_as_made();
        self.state().dom.read(|cx| {
            frames.iter().find_map(|(_, context, document)| {
                let window = cx.window_of(document.get(cx.gc))?;
                let exec = cx.window_context(window);
                cx.awaits_storage_estimate(exec, id)
                    .then(|| (context.clone(), Persistent::new(cx.gc, exec)))
            })
        })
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

    /// The `SharedWorker` client object numbered `id`, and the realm of the
    /// frame whose window owns it.
    fn shared_worker_object(
        &mut self,
        id: u64,
    ) -> Option<(v8::Global<v8::Context>, Persistent<dom::EventTargetImpl>)> {
        let frames = self.frames_as_made();
        let dom = &self.state().dom;
        dom.read(|cx| {
            frames.iter().find_map(|(_, context, document)| {
                let window = cx.window_of(document.get(cx.gc))?;
                let worker = cx.context_shared_worker(cx.window_context(window), id)?;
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
        // HTML's "create an element for a token": the constructor, and the
        // reactions of what it and the attributes enqueue, leave the
        // parser's input alone (`document.write()` throws meanwhile).
        scope.state_mut().0.dom.mutate(|cx| {
            cx.change_throw_on_dynamic_markup_insertion(document.get(cx.gc), true);
            cx.enter_ce_reactions();
        });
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
        scope.state_mut().0.dom.mutate(|cx| {
            cx.change_throw_on_dynamic_markup_insertion(document.get(cx.gc), false);
        });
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
        let context_group = state.context_groups.get_next();
        state.frames.new_local_root(
            &mut state.dom,
            page,
            local_token,
            devtools_token,
            crate::frames::RootRealms { context_group },
        )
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
        let State { frames, dom, .. } = self.state();
        frames.update_replication_state(dom, remote, &replication)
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
            // the message is lost, and the ports with it. An opaque origin
            // never matches any cross-process `target_origin` (including
            // `"null"`).
            if let Some(target_origin) = &target_origin {
                let matches = dom_api::origin(cx, document)
                    .filter(url::Origin::is_tuple)
                    .is_some_and(|origin| origin.ascii_serialization() == *target_origin);
                if !matches {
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
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let bootstrap = v8::Local::new(scope, &self.bootstrap);
        let scope = &mut v8::ContextScope::new(scope, bootstrap);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        dom_api::remote_frame_loading(
            &mut crate::listeners::Host { scope: &mut scope },
            remote,
            loading,
        )
    }

    fn dispatch_remote_frame_load(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let dispatched = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::dispatch_remote_frame_load(
                &mut crate::listeners::Host { scope: &mut scope },
                remote,
            )
        };
        // The event is a task's.
        if dispatched {
            self.perform_microtask_checkpoint();
        }
        dispatched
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
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::destroy_local_root(&mut Host { scope: &mut scope }, root)?;
        }
        self.state().layouts.remove(root)
    }

    fn swap_local_root_to_remote(
        &mut self,
        root: FrameId,
        init: dom_api::RemoteFrameInit,
    ) -> Option<Box<dyn dom_api::FrameLayout>> {
        let swapped = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::swap_local_root_to_remote(&mut Host { scope: &mut scope }, root, init)
        };
        if swapped {
            self.state().layouts.remove(root)
        } else {
            None
        }
    }

    fn set_frame_opener(
        &mut self,
        frame: dom_api::FrameToken,
        opener: Option<dom_api::FrameToken>,
    ) {
        let state = self.state();
        state.frames.set_frame_opener(&mut state.dom, frame, opener);
    }

    fn set_frame_permitted_sandboxed_navigator(
        &mut self,
        frame: dom_api::FrameToken,
        navigator: Option<dom_api::FrameToken>,
    ) {
        let state = self.state();
        state
            .frames
            .set_frame_permitted_sandboxed_navigator(&mut state.dom, frame, navigator);
    }

    fn bind_thread_hosts(&mut self, hosts: dom_api::MainThreadHostBundle) {
        let dom_api::MainThreadHostBundle {
            common,
            storage_host,
            cookie_host,
            port_bridge,
            placeholder_waker,
            user_agent,
            accept_languages,
            webdriver,
        } = hosts;
        if let Some(waker) = common.platform_task_waker {
            self.data
                .set_platform_task_waker(crate::platform_tasks::waker(waker));
        }
        if let Some(sink) = common.console_sink {
            self.data.set_console_sink(Box::new(move |message| {
                sink(ConsoleMessage {
                    text: message.text,
                    url: message.url,
                    line: message.line,
                    uncaught: message.uncaught,
                });
            }));
        }
        let state = self.state();
        if let Some(waker) = common.task_waker {
            state.dom.set_task_waker(waker);
        }
        if let Some(waker) = common.port_waker {
            state.dom.set_port_waker(waker);
        }
        if let Some(sink) = common.dom_sink {
            state.dom.set_sink(sink);
        }
        if let Some(config) = common.dom_runtime {
            state.dom.configure_runtime(config);
        }
        if let Some(host) = common.worker_host {
            state.caches.hosts.worker_host = Some(host);
        }
        if let Some(sink) = common.indexed_db_sink {
            state.caches.hosts.indexed_db.sink = Some(sink);
        }
        if let Some(ids) = common.indexed_db_ids {
            state.caches.hosts.indexed_db.ids = Some(ids);
        }
        if let Some(sink) = common.storage_estimate_sink {
            state.caches.hosts.storage_estimate_sink = Some(sink);
        }
        if let Some(sink) = common.stream_sink {
            state.caches.hosts.stream_sink = Some(std::rc::Rc::from(sink));
        }
        if let Some(host) = storage_host {
            state.caches.hosts.storage_host = Some(host);
        }
        if let Some(host) = cookie_host {
            state.caches.hosts.cookie_host = Some(host);
        }
        if let Some(bridge) = port_bridge {
            state.port_bridge = bridge;
        }
        if let Some(waker) = placeholder_waker {
            state.dom.set_placeholder_waker(waker);
        }
        if user_agent.is_some() || webdriver.is_some() {
            let ua = user_agent.unwrap_or_default();
            let wd = webdriver.unwrap_or(false);
            state.dom.set_agent(&ua, wd);
        }
        if let Some(languages) = accept_languages {
            state.dom.set_accept_languages(languages);
        }
    }

    fn local_root_bind_hosts(&mut self, root: FrameId, hosts: dom_api::LocalRootHostBundle) {
        if let Some(data) = self.state().frames.local_root_data_mut(root) {
            if let Some(client) = hosts.frame_client {
                data.client = Some(client);
            }
            if let Some(sink) = hosts.load_sink {
                data.load_sink = Some(sink);
            }
            if let Some(monitor) = hosts.input_monitor {
                data.input_monitor = Some(monitor);
            }
        }
    }

    fn message_codec(&self) -> Option<std::sync::Arc<dyn dom_api::MessageCodec>> {
        Some(std::sync::Arc::new(crate::serialize::Codec))
    }

    fn set_opened_by_script(&mut self, root: FrameId) {
        let State { frames, dom, .. } = self.state();
        frames.set_opened_by_script(dom, root);
    }

    fn set_remote_page_state(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        opened_by_script: bool,
        history_length: u32,
    ) {
        let State { frames, dom, .. } = self.state();
        frames.set_remote_page_state(dom, remote, opened_by_script, history_length);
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

    fn apply_font_loading_updates(&mut self, updates: dom_api::FontLoadingUpdates) {
        if updates.is_empty() {
            return;
        }
        let to_settle = dom_api::apply_font_loading_updates(&mut self.state().dom, updates);
        let mut settled_any = false;
        for (doc_root, face) in to_settle {
            let Some(context) = self.context_of_node(&doc_root) else {
                continue;
            };
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            if crate::front::settle_font_face_promise(&mut scope, &face) {
                settled_any = true;
            }
        }
        if settled_any {
            self.perform_microtask_checkpoint();
        }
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
        dom_api::frame_tree::local_parent_and_owner(&self.state().dom, frame)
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

    fn create_sandboxed_window(
        &mut self,
        frame: FrameId,
        url: &str,
        time_origin: Instant,
        flags: dom_api::SandboxFlags,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        origin_agent_cluster: bool,
        origin_source: Option<&NodeRoot>,
    ) -> Option<NodeRoot> {
        let opaque = flags.contains(dom_api::SandboxFlags::ORIGIN);
        let document = self.create_window_reusing(
            frame,
            url,
            time_origin,
            flags,
            cross_origin_isolated,
            is_secure_context,
            origin_source,
        )?;
        self.state().dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            // Keyed as the document it has its origin from is.
            let origin_keyed = match origin_source.filter(|_| !opaque) {
                Some(source) => cx.document_origin_agent_cluster(source.get(cx.gc)),
                None => origin_agent_cluster || opaque,
            };
            cx.set_document_origin_agent_cluster(doc, origin_keyed);
        });
        Some(document)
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
            let sink = self.state().caches.hosts.stream_sink.clone();
            crate::streams::cancel_unbound_fetch_response(sink, &response);
            return false;
        };
        let mut response = Some(response);
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            if let Some(response) = response.take() {
                crate::window::fetch_response(scope, context, id, response);
            }
        });
        if let Some(response) = response {
            let sink = self.state().caches.hosts.stream_sink.clone();
            crate::streams::cancel_unbound_fetch_response(sink, &response);
        }
        self.perform_microtask_checkpoint();
        true
    }

    fn fetch_keepalive_finished(&mut self, id: u64) {
        let frames = self.frames_as_made();
        let dom = &mut self.state().dom;
        dom.mutate(|cx| {
            for (_, _, document) in &frames {
                let Some(window) = cx.window_of(document.get(cx.gc)) else {
                    continue;
                };
                if cx.release_keepalive_bytes(cx.window_context(window), id) {
                    break;
                }
            }
        });
    }

    fn xhr_response_head(&mut self, id: u64, head: dom_api::XhrResponseHead) -> bool {
        let frames = self.frames_as_made();
        let found = {
            let dom = &self.state().dom;
            frames.into_iter().find_map(|(_, context, document)| {
                dom.read(|cx| {
                    let window = cx.window_of(document.get(cx.gc))?;
                    cx.find_active_xhr(cx.window_context(window), id)
                        .map(|_| ())
                })
                .map(|()| context)
            })
        };
        let Some(context) = found else {
            return false;
        };
        let mut head = Some(head);
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            if let Some(head) = head.take() {
                crate::window::xhr_response_head(scope, context, id, head);
            }
        });
        self.perform_microtask_checkpoint();
        true
    }

    fn xhr_response_chunk(&mut self, id: u64, bytes: &[u8]) -> bool {
        let frames = self.frames_as_made();
        let found = {
            let dom = &self.state().dom;
            frames.into_iter().find_map(|(_, context, document)| {
                dom.read(|cx| {
                    let window = cx.window_of(document.get(cx.gc))?;
                    cx.find_active_xhr(cx.window_context(window), id)
                        .map(|_| ())
                })
                .map(|()| context)
            })
        };
        let Some(context) = found else {
            return false;
        };
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            crate::window::xhr_response_chunk(scope, context, id, bytes);
        });
        self.perform_microtask_checkpoint();
        true
    }

    fn xhr_response_complete(&mut self, id: u64, ok: bool) -> bool {
        let frames = self.frames_as_made();
        let found = {
            let dom = &self.state().dom;
            frames.into_iter().find_map(|(_, context, document)| {
                dom.read(|cx| {
                    let window = cx.window_of(document.get(cx.gc))?;
                    cx.find_active_xhr(cx.window_context(window), id)
                        .map(|_| ())
                })
                .map(|()| context)
            })
        };
        let Some(context) = found else {
            return false;
        };
        self.in_context(&context, |scope| {
            let context = scope.get_current_context();
            crate::window::xhr_response_complete(scope, context, id, ok);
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
        let _entry = bindings::trace::enter_script();
        v8::tc_scope!(let scope, scope);
        let (Some(source), Some(name)) = (
            v8::String::new(scope, script.source),
            v8::String::new(scope, script.url),
        ) else {
            return;
        };
        let line_offset = i32::try_from(script.line.saturating_sub(1)).unwrap_or(i32::MAX);
        let options = bindings::script_options_with_fetch(
            scope,
            crate::frames::import_base_url(script),
            &crate::frames::fetch_options_of(script),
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

    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        let Some(context) = self.context_of_node(document) else {
            return;
        };
        self.in_context(&context, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                crate::modules::register_import_map(&mut scope, document, source, base_url);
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
        crate::indexed_db::deactivate_all(self.state());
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
        self.fire_scroll_or_scrollend_event(target, dom::names::event::SCROLL);
    }

    fn fire_scrollend_event(&mut self, target: dom::NodeId) {
        self.fire_scroll_or_scrollend_event(target, dom::names::event::SCROLLEND);
    }

    fn fire_resize_event(&mut self, frame: FrameId) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        let Some(window_target) = self.dom_mut().read(|cx| {
            let window = cx.window_of(document.get(cx.gc))?;
            Some(cx.root_target(dom::TargetRef::Window(window)))
        }) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::fire_event(
                &mut Host { scope: &mut scope },
                &window_target,
                dom::names::event::RESIZE,
                false,
                false,
            );
            let visual_viewport = scope.state().0.dom.read(|cx| {
                let window = cx.window_of(document.get(cx.gc))?;
                let viewport = cx.existing_visual_viewport(window)?;
                Some(cx.root_target(dom::TargetRef::EventTarget(viewport)))
            });
            if let Some(visual_viewport) = visual_viewport {
                dom_api::fire_event(
                    &mut Host { scope: &mut scope },
                    &visual_viewport,
                    dom::names::event::RESIZE,
                    false,
                    false,
                );
            }
        });
        self.perform_microtask_checkpoint();
    }

    fn stop_frame_loading(&mut self, frame: dom_api::LocalFrameToken) {
        {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::stop_frame_loading(&mut Host { scope: &mut scope }, frame);
        }
        self.perform_microtask_checkpoint();
    }

    fn handle_enter_fullscreen(
        &mut self,
        root: FrameId,
        generation: u64,
        frame: dom_api::LocalFrameToken,
        target: protocol::renderer::FullscreenEnterTarget,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_enter_fullscreen(
                &mut Host { scope: &mut scope },
                root,
                generation,
                frame,
                target,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_fullscreen_rejected(
        &mut self,
        root: FrameId,
        request_id: u64,
        frame: dom_api::LocalFrameToken,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_fullscreen_rejected(
                &mut Host { scope: &mut scope },
                root,
                request_id,
                frame,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_storage_access_result(
        &mut self,
        root: FrameId,
        request_id: u64,
        frame: dom_api::LocalFrameToken,
        granted: bool,
        consume_activation: bool,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_storage_access_result(
                &mut Host { scope: &mut scope },
                root,
                request_id,
                frame,
                granted,
                consume_activation,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_permission_status(
        &mut self,
        root: FrameId,
        request_id: u64,
        frame: dom_api::LocalFrameToken,
        state: site::PermissionState,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_permission_status(
                &mut Host { scope: &mut scope },
                root,
                request_id,
                frame,
                state,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_clipboard_text_written(
        &mut self,
        root: FrameId,
        request_id: u64,
        frame: dom_api::LocalFrameToken,
        written: bool,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_clipboard_text_written(
                &mut Host { scope: &mut scope },
                root,
                request_id,
                frame,
                written,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_clipboard_text(
        &mut self,
        root: FrameId,
        request_id: u64,
        frame: dom_api::LocalFrameToken,
        result: protocol::renderer::ClipboardReadResult,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_clipboard_text(
                &mut Host { scope: &mut scope },
                root,
                request_id,
                frame,
                result,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_permission_changed(
        &mut self,
        frame: dom_api::LocalFrameToken,
        name: site::PermissionName,
        state: site::PermissionState,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, document)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_permission_changed(
                &mut Host { scope: &mut scope },
                &document,
                name,
                state,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn handle_exit_fullscreen(
        &mut self,
        root: FrameId,
        request_id: Option<u64>,
        generation: u64,
        frame: dom_api::LocalFrameToken,
        clear_all: bool,
    ) {
        let Some(frame_id) = self.frame_of_token(frame) else {
            return;
        };
        let Some((context, _)) = self.frame_context_and_document(frame_id) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::handle_browser_exit_fullscreen(
                &mut Host { scope: &mut scope },
                root,
                request_id,
                generation,
                frame,
                clear_all,
            );
        });
        self.perform_microtask_checkpoint();
    }

    fn run_fullscreen_steps(&mut self, frame: FrameId) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        if !self
            .dom_mut()
            .read(|cx| cx.has_pending_fullscreen_events(document.get(cx.gc)))
        {
            return;
        }
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::run_fullscreen_steps(&mut Host { scope: &mut scope }, &document);
        });
        self.perform_microtask_checkpoint();
    }

    fn has_pending_fullscreen_events(&mut self, root: FrameId) -> bool {
        let state = self.state();
        state
            .frames
            .has_pending_fullscreen_events_in(&state.dom, root)
    }

    fn fire_screen_orientation_change(&mut self, frame: FrameId) {
        let Some((context, document)) = self.frame_context_and_document(frame) else {
            return;
        };
        let Some(target) = self.dom_mut().read(|cx| {
            let doc = document.get(cx.gc);
            let window = cx.window_of(doc)?;
            let orientation = cx.existing_screen_orientation(window)?;
            Some(cx.root_target(dom::TargetRef::EventTarget(orientation)))
        }) else {
            return;
        };
        self.in_context(&context, |scope| {
            let mut scope = state::scope(scope).expect("the engine's DOM");
            dom_api::fire_event(
                &mut Host { scope: &mut scope },
                &target,
                dom::names::event::CHANGE,
                false,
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
            dom_api::KeyResult::RequestClipboardPaste(token) => {
                dom_api::EngineKeyResult::RequestClipboardPaste(token)
            }
            dom_api::KeyResult::WriteClipboard { token, text } => {
                dom_api::EngineKeyResult::WriteClipboard { token, text }
            }
        }
    }

    fn local_root_handle_clipboard_paste(&mut self, root: FrameId, text: Option<&str>) {
        self.with_event_handler(root, (), |handler, host, document| {
            handler.handle_clipboard_paste(host, document, text);
        });
    }

    fn local_root_handle_ime_preedit(
        &mut self,
        root: FrameId,
        text: &str,
        cursor: Option<(u32, u32)>,
    ) {
        self.with_event_handler(root, (), |handler, host, document| {
            handler.handle_ime_preedit(host, document, text, cursor);
        });
    }

    fn local_root_handle_ime_commit(&mut self, root: FrameId, text: &str) {
        self.with_event_handler(root, (), |handler, host, document| {
            handler.handle_ime_commit(host, document, text);
        });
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

    fn local_root_clear_selection(&mut self, root: FrameId) {
        use dom_api::ScriptHost as _;
        self.with_event_handler(root, (), |handler, host, document| {
            handler.clear_selection_drag();
            host.mutate(|cx| {
                dom_api::clear_selection_in_tree(cx, document.get(cx.gc), None);
            });
        });
    }

    fn local_root_needs_drag_autoscroll(&mut self, root: FrameId) -> bool {
        self.with_event_handler(root, false, |handler, host, document| {
            handler.needs_drag_autoscroll(host, document)
        })
    }

    fn local_root_tick_drag_autoscroll(&mut self, root: FrameId) -> bool {
        self.with_event_handler(root, false, |handler, host, document| {
            handler.tick_drag_autoscroll(host, document)
        })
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
                    .map(|window| cx.window_context(window))
                    .is_some_and(|context| {
                        cx.has_animation_frames(context) || cx.awaits_video_frames(context)
                    })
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
        let state = self.state();
        state
            .frames
            .in_tree_order(&state.dom, root)
            .into_iter()
            .map(|(document, _)| document)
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
        // Those of all documents' videos come first.
        for run in [
            crate::window::run_video_frames,
            crate::window::run_animation_frames,
        ] {
            for (_, context, _) in self.frames_with_contexts_in(root) {
                self.in_context(&context, |scope| {
                    let context = scope.get_current_context();
                    run(scope, context, frame_time);
                });
            }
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
        state: Option<dom::StoredSerializedValue>,
        manual_scroll_restoration: bool,
        scroll_offset: Option<dom_api::PointF>,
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
                scroll_offset,
                committed,
            )
        });
        self.perform_microtask_checkpoint();
        traversed
    }

    fn restore_history(
        &mut self,
        frame: FrameId,
        state: Option<dom::StoredSerializedValue>,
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
        let mut dropped = Vec::new();
        self.state().dom.read(|cx| {
            for (_, _, document) in &frames {
                if let Some(window) = cx.window_of(document.get(cx.gc)) {
                    dropped.extend(cx.port_messages_arrived(cx.window_context(window)));
                }
            }
        });
        for callback_id in dropped {
            self.state()
                .caches
                .hosts
                .streams
                .drop_stream_port(callback_id);
        }
    }

    fn flush_dirty_placeholders(&mut self, flush: PlaceholderFlush) {
        let state = self.state();
        let layouts = &state.layouts;
        state.dom.mutate(|cx| {
            dom_api::flush_dirty_placeholders(&dom_api::ApiCx::with_layouts(cx, layouts), flush);
        });
    }

    fn send_webgl_commands(&mut self) {
        self.state().dom.read(|cx| cx.send_webgl_commands());
    }

    fn end_webgl_task(&mut self) {
        self.state().dom.read(|cx| cx.end_webgl_task());
    }

    fn flush_pending_validity_patterns(&mut self) {
        if !self.state().dom.read(|cx| cx.has_pending_patterns()) {
            return;
        }
        let bootstrap = self.bootstrap.clone();
        self.in_context(&bootstrap, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                crate::listeners::flush_pending_validity_patterns(&mut scope, true);
                let dom = &mut scope.state_mut().0.dom;
                if dom.console_notes_unplaced() {
                    dom.place_console_notes(None);
                }
                if dom.csp_violations_unplaced() {
                    dom.mutate(|cx| cx.place_csp_violations(None));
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

    fn shared_worker_error(&mut self, id: u64) {
        let Some((context, worker)) = self.shared_worker_object(id) else {
            return;
        };
        self.in_context(&context, |scope| {
            crate::worker::worker_script_failed_in(scope, &worker);
        });
    }

    fn worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
        let Some((_, worker)) = self.worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| crate::worker::report_worker_csp_violations(cx, &worker, violations));
    }

    fn worker_loads_ended(&mut self, id: u64, loads: Vec<dom::EndedLoad>) {
        let Some((_, worker)) = self.worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| crate::worker::add_worker_loads(cx, &worker, loads));
    }

    fn shared_worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
        let Some((_, worker)) = self.shared_worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| crate::worker::report_worker_csp_violations(cx, &worker, violations));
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

    fn fetch_stream_event(&mut self, stream_id: u64, event: dom_api::StreamReadEvent) {
        let Some(pending) = self
            .state()
            .caches
            .hosts
            .streams
            .take_in_flight_fetch(stream_id)
        else {
            return;
        };
        let context = pending.context().clone();
        self.in_context(&context, |scope| {
            crate::streams::finish_fetch_stream_pull(scope, pending, event);
        });
        self.perform_microtask_checkpoint();
    }

    fn blob_read_event(&mut self, read_id: u64, event: dom_api::BlobReadEvent) {
        if matches!(
            event,
            dom_api::BlobReadEvent::Chunk(_)
                | dom_api::BlobReadEvent::Eof
                | dom_api::BlobReadEvent::Error
        ) && let Some(pending) = self
            .state()
            .caches
            .hosts
            .streams
            .take_in_flight_remote(read_id)
        {
            let context = pending.context().clone();
            self.in_context(&context, |scope| {
                crate::streams::finish_remote_blob_pull(scope, pending, event);
            });
            self.perform_microtask_checkpoint();
            return;
        }
        let frames = self.frames_as_made();
        match event {
            dom_api::BlobReadEvent::Progress { loaded, total } => {
                let target = {
                    let state = self.state();
                    let Some(entry) = state.caches.hosts.blob_reads.pending.get(&read_id) else {
                        return;
                    };
                    let want = &entry.context;
                    let reader_info = match &entry.consumer {
                        dom_api::RemoteBlobConsumer::FileReader {
                            reader,
                            read,
                            total: entry_total,
                        } => (reader.clone(), *read, *entry_total),
                        _ => return,
                    };
                    let v8_context = state.dom.read(|cx| {
                        let want_ctx = want.get(cx.gc);
                        frames.iter().find_map(|(_, context, document)| {
                            let window = cx.window_of(document.get(cx.gc))?;
                            (elise::Gc::ptr_eq(cx.window_context(window), want_ctx))
                                .then(|| context.clone())
                        })
                    });
                    v8_context.map(|ctx| (ctx, reader_info))
                };
                let Some((v8_context, (reader, read, _))) = target else {
                    return;
                };
                let consumer = dom_api::RemoteBlobConsumer::FileReader {
                    reader,
                    read,
                    total,
                };
                self.in_context(&v8_context, |scope| {
                    if let Some(mut scope) = state::scope(scope) {
                        dom_api::handle_blob_read_progress(
                            &mut Host { scope: &mut scope },
                            &consumer,
                            loaded,
                            total,
                        );
                        state::report(&mut scope);
                    }
                });
                self.perform_microtask_checkpoint();
            }
            dom_api::BlobReadEvent::Complete(bytes) => {
                self.finish_blob_read(read_id, Some(bytes), &frames);
            }
            dom_api::BlobReadEvent::Chunk(_) | dom_api::BlobReadEvent::Eof => {
                // Late or already-cancelled streaming events are ignored.
            }
            dom_api::BlobReadEvent::Error => {
                self.finish_blob_read(read_id, None, &frames);
            }
        }
    }

    fn test_blob_acquired(&mut self, request_id: u64, blob: Option<dom::BlobData>) {
        let Some((v8_context, resolver)) = self
            .state()
            .caches
            .hosts
            .blob_reads
            .pending_test_blobs
            .remove(&request_id)
        else {
            return;
        };
        self.in_context(&v8_context, |scope| {
            settle_test_blob_promise(scope, resolver, blob);
        });
        self.perform_microtask_checkpoint();
    }

    fn indexed_db_request_failure(
        &mut self,
        id: u64,
    ) -> Option<(u64, protocol::indexed_db::IdbClientEvent)> {
        let state = self.state();
        let scopes = &state.caches.hosts.indexed_db.scopes;
        state.dom.read(|cx| {
            scopes.iter().find_map(|(&scope_id, context)| {
                dom_api::indexed_db_request_failure(cx, context.get(cx.gc), id)
                    .map(|event| (scope_id, event))
            })
        })
    }

    fn indexed_db_event(&mut self, scope_id: u64, event: dom_api::AdoptedIdbEvent) {
        let frames = self.frames_as_made();
        let target = self.state().dom.read(|cx| {
            frames.iter().find_map(|(_, context, document)| {
                let window = cx.window_of(document.get(cx.gc))?;
                let exec = cx.window_context(window);
                (cx.idb_scope_id(exec) == scope_id)
                    .then(|| (context.clone(), Persistent::new(cx.gc, exec)))
            })
        });
        let Some((v8_context, exec_context)) = target else {
            return;
        };
        self.in_context(&v8_context, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                dom_api::handle_indexed_db_event(
                    &mut Host { scope: &mut scope },
                    &exec_context,
                    event,
                );
                state::report(&mut scope);
            }
        });
        self.perform_microtask_checkpoint();
    }

    fn awaits_storage_estimate(&mut self, id: u64) -> bool {
        self.awaiting_storage_estimate(id).is_some()
    }

    fn storage_estimate(&mut self, id: u64, estimate: Option<protocol::StorageEstimate>) {
        let Some((v8_context, exec_context)) = self.awaiting_storage_estimate(id) else {
            return;
        };
        self.in_context(&v8_context, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                dom_api::handle_storage_estimate(
                    &mut Host { scope: &mut scope },
                    &exec_context,
                    id,
                    estimate,
                );
            }
        });
        self.perform_microtask_checkpoint();
    }

    fn storage_area_changed(
        &mut self,
        area: u64,
        mutation: dom::StorageMutation,
        old_value: Option<String>,
        changed: bool,
        url: String,
        source: Option<u64>,
        acked_pending: u32,
    ) {
        self.state().dom.mutate(|cx| {
            cx.storage_area_changed(
                area,
                mutation,
                old_value,
                changed,
                url,
                source,
                acked_pending,
            );
        });
    }

    fn storage_change_failed(
        &mut self,
        area: u64,
        key: &str,
        value: Option<String>,
        acked_pending: u32,
    ) {
        self.state()
            .dom
            .mutate(|cx| cx.storage_change_failed(area, key, value, acked_pending));
    }

    fn clear_loaded_for_origin(&mut self, origin: &url::Origin) {
        let state = self.state();
        state
            .dom
            .mutate(|cx| cx.clear_loaded_images_for_origin(origin));
        state.frames.forget_loaded_sheets(&mut state.dom, origin);
    }

    fn run_platform_tasks(&mut self, priority: dom_api::PlatformTaskPriority) -> bool {
        let _entry = bindings::trace::enter_script();
        self.data
            .pump_platform_tasks(crate::platform_tasks::to_v8(priority))
    }

    fn terminator(&mut self) -> Box<dyn Fn() + Send> {
        let terminator = V8Engine::terminator(self);
        Box::new(move || terminator.terminate())
    }

    fn local_root_take_frames_changed(&mut self, root: FrameId) -> bool {
        self.state().frames.take_changed(root)
    }

    fn local_root_send_image_fetches(&mut self, root: FrameId) {
        let state = self.state();
        state.frames.send_image_fetches(&mut state.dom, root);
    }

    fn local_root_send_script_fetches(&mut self, root: FrameId) {
        let state = self.state();
        state.frames.send_script_fetches(&mut state.dom, root);
    }

    fn local_root_send_sheet_fetches(&mut self, root: FrameId) {
        let state = self.state();
        let mut layout = state.layouts.lend_root(root);
        state
            .frames
            .send_sheet_fetches(&mut state.dom, layout.as_deref_mut(), root);
        state.layouts.restore_root(root, layout);
    }

    fn local_root_tell_title(&mut self, root: FrameId) {
        let state = self.state();
        state.frames.tell_title(root, &state.dom);
    }

    fn tell_lifecycle(&mut self, frame: FrameId, event: dom_api::DocumentLifecycle) {
        let state = self.state();
        state.frames.tell_lifecycle(&state.dom, frame, event);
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
        self.state().frames.document(root)
    }

    fn set_frame_name(&mut self, frame: FrameId, name: &str) {
        let State { frames, dom, .. } = self.state();
        frames.set_frame_name(dom, frame, name);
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

/// What a new document is committed with (`dom_api::commit_document`): its
/// URL, its sandbox, and the document it has its origin from if not its
/// URL.
struct Committed<'a> {
    url: &'a str,
    flags: dom_api::SandboxFlags,
    source: Option<&'a NodeRoot>,
}

impl V8Engine {
    fn fire_scroll_or_scrollend_event(&mut self, target: dom::NodeId, event_type: dom::NameId) {
        let Some((target, document)) = self.dom_mut().read(|cx| {
            let mut node = cx.node_by_id(target)?;
            // UA shadow scrollables (e.g. single-line `<input>` inner editor)
            // surface `scroll`/`scrollend` on their shadow host (`<input>`).
            if let Some(root) = cx.containing_shadow_root(node)
                && cx
                    .shadow_root_init(root)
                    .is_some_and(|init| init.mode == dom::ShadowRootMode::UserAgent)
                && let Some(host) = cx.shadow_host(root)
            {
                node = host;
            }
            if !cx.is_connected(node) {
                return None;
            }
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
                &dom::TargetRoot::Node(target.clone()),
                event_type,
                document,
                false,
            );
            if document {
                let visual_viewport = scope.state().0.dom.read(|cx| {
                    let node = target.get(cx.gc);
                    if !cx.is_connected(node) {
                        return None;
                    }
                    let window = cx.window_of(node)?;
                    let viewport = cx.existing_visual_viewport(window)?;
                    Some(cx.root_target(dom::TargetRef::EventTarget(viewport)))
                });
                if let Some(visual_viewport) = visual_viewport {
                    dom_api::fire_event(
                        &mut Host { scope: &mut scope },
                        &visual_viewport,
                        event_type,
                        false,
                        false,
                    );
                }
            }
        });
        self.perform_microtask_checkpoint();
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "forwards flat browser commit flags into window realm creation"
    )]
    fn create_window_reusing(
        &mut self,
        frame: FrameId,
        url: &str,
        time_origin: Instant,
        flags: dom_api::SandboxFlags,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        origin_source: Option<&NodeRoot>,
    ) -> Option<NodeRoot> {
        // HTML's: an initial `about:blank` navigated to a document of its
        // origin keeps its window ("If browsingContext's active document's
        // is initial about:blank is true, and [its] origin is same
        // origin-domain with navigationParams's origin, then set window to
        // browsingContext's active window"): a child frame's, and a
        // popup's (a main frame's, of its opener's origin). One sandboxed
        // into an origin of its own is no document's before it.
        let opaque = flags.contains(dom_api::SandboxFlags::ORIGIN);
        let initial = {
            let state = self.state();
            state
                .frames
                .get(frame)
                .filter(|known| !opaque && known.initial)
                .and_then(|known| {
                    // Where it is: the DOM's tree's.
                    let (local_root, owner) = state.dom.read(|cx| {
                        Some((
                            dom_api::frame_tree::local_root(cx, frame)?,
                            dom_api::frame_tree::owner(cx, frame)
                                .map(|owner| cx.root(cx.document_of(owner))),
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
        {
            // The document the new one has its origin from, if not its
            // URL: as `install_new_document` finds it.
            let main_frame = owner.is_none();
            let source = origin_source
                .cloned()
                .or_else(|| owner.filter(|_| dom_api::inherits_owners_origin(url)));
            if self.keeps_initial_window(&document, url, source.as_ref()) {
                let new = Committed {
                    url,
                    flags,
                    source: source.as_ref(),
                };
                let document = if main_frame {
                    self.reuse_initial_top_window(frame, local_root, &context, time_origin, &new)
                } else {
                    self.reuse_initial_window(frame, &context, time_origin, &new)
                };
                // The window has the capabilities its new document was committed
                // with (its initial `about:blank` had its creator's), and what
                // that now lets it have.
                let was_secure = self.state().dom.mutate(|cx| {
                    let doc = document.get(cx.gc);
                    let prev = dom_api::document_is_secure_context(cx, doc);
                    dom_api::set_document_cross_origin_isolated(cx, doc, cross_origin_isolated);
                    dom_api::set_document_is_secure_context(cx, doc, is_secure_context);
                    prev
                });
                let isolate = self.data.isolate();
                v8::scope!(let scope, isolate);
                let context = v8::Local::new(scope, &context);
                let scope = &mut v8::ContextScope::new(scope, context);
                if !was_secure && is_secure_context {
                    let proxy = context.global(scope);
                    crate::templates::upgrade_to_secure_context(
                        scope,
                        proxy,
                        crate::templates::GlobalKind::Window,
                    );
                }
                crate::conditional_features::install(scope, context);
                return Some(document);
            }
        }
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let bootstrap = v8::Local::new(scope, &self.bootstrap);
        let scope = &mut v8::ContextScope::new(scope, bootstrap);
        let mut scope = state::scope(scope).expect("the engine's DOM");
        dom_api::install_new_document(
            &mut Host { scope: &mut scope },
            frame,
            url,
            time_origin,
            cross_origin_isolated,
            is_secure_context,
            flags,
            origin_source,
        )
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
    let test_blob = v8::FunctionTemplate::new(scope, create_test_remote_blob);
    let test_blob = test_blob.get_function(scope).expect("a function");
    let name = string(scope, "createTestRemoteBlob");
    runner.set(scope, name.into(), test_blob.into());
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

impl V8Engine {
    fn finish_blob_read(
        &mut self,
        read_id: u64,
        result: Option<Vec<u8>>,
        frames: &[(FrameId, v8::Global<v8::Context>, NodeRoot)],
    ) {
        let entry = self
            .state()
            .caches
            .hosts
            .blob_reads
            .pending
            .remove(&read_id);
        let Some(entry) = entry else {
            return;
        };
        let v8_context = self.state().dom.read(|cx| {
            let want_ctx = entry.context.get(cx.gc);
            frames.iter().find_map(|(_, context, document)| {
                let window = cx.window_of(document.get(cx.gc))?;
                (elise::Gc::ptr_eq(cx.window_context(window), want_ctx)).then(|| context.clone())
            })
        });
        let Some(v8_context) = v8_context else {
            if let dom_api::RemoteBlobConsumer::Promise { promise, .. } = entry.consumer {
                self.state().when_defined.remove(&promise);
            }
            return;
        };
        self.in_context(&v8_context, |scope| {
            if let Some(mut scope) = state::scope(scope) {
                dom_api::handle_blob_read_finish(
                    &mut Host { scope: &mut scope },
                    entry.consumer,
                    result,
                );
                state::report(&mut scope);
            }
        });
        self.perform_microtask_checkpoint();
    }
}

fn create_test_remote_blob(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    let name = args.get(0).to_rust_string_lossy(scope);
    let context = v8::Global::new(scope, scope.get_current_context());
    let global_resolver = v8::Global::new(scope, resolver);
    let started = if let Some(state) = bindings::isolate_state_mut::<State>(scope) {
        let hosts = &mut *state.caches.hosts;
        // Numbered by what asks (the renderer's count of requests): the
        // answer, or that the request failed, comes with it.
        if let Some(id) = hosts
            .stream_sink
            .as_deref()
            .and_then(|sink| sink.acquire_test_blob(&name))
        {
            hosts
                .blob_reads
                .pending_test_blobs
                .insert(id, (context, global_resolver));
            Ok(())
        } else {
            Err(global_resolver)
        }
    } else {
        Err(global_resolver)
    };
    if let Err(resolver) = started {
        let resolver = v8::Local::new(scope, resolver);
        let msg = string(scope, "test remote blob transport is not attached");
        let err = v8::Exception::type_error(scope, msg);
        resolver.reject(scope, err);
    }
}

pub(crate) fn settle_test_blob_promise(
    scope: &mut v8::PinScope<'_, '_>,
    resolver: v8::Global<v8::PromiseResolver>,
    blob: Option<dom::BlobData>,
) {
    let Some(data) = blob else {
        let resolver = v8::Local::new(scope, resolver);
        let msg = string(scope, "unknown test remote blob fixture");
        let err = v8::Exception::type_error(scope, msg);
        resolver.reject(scope, err);
        return;
    };
    let Some(mut scoped) = state::scope(scope) else {
        return;
    };
    let root = scoped.state_mut().0.dom.mutate(|cx| {
        let obj = cx.create_blob(data);
        cx.root_object(dom::ObjectRef::Blob(obj))
    });
    let wrapped = crate::listeners::wrap_object(&mut scoped, &root);
    let scope = scoped.scope();
    let resolver = v8::Local::new(scope, resolver);
    if let Some(val) = wrapped {
        resolver.resolve(scope, val);
    }
}
