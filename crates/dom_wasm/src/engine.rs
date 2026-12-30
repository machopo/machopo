//! wasmtime as a script engine (`dom_api::ScriptEngine`): documents whose
//! scripts are wasm components. The engine owns the DOM and lends it to the
//! guests for each turn of theirs (`WasmDom::lend_page`); each script is a
//! store in a shared `StoreSet`, whose `start` gets its frame's
//! document, and whose listeners the DOM's dispatch calls through its
//! `handle-event`. There is no JS: no realm, no timer or observer of
//! script's, no inspector, so the calls for those do nothing, and the DOM's
//! own work (the default actions of input, focus, the lifecycle's events,
//! the tasks of elements) runs through `dom_api` as it does under V8.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::typed::ScriptHost;
use dom_api::{
    ApiCx, ConsoleMessage, ConsoleSink, DevToolsFrameToken, DevToolsInterrupter, DevToolsObjects,
    DevToolsPage, DevToolsQueue, DevToolsSend, DocumentReadiness, EngineSettings, FrameId,
    FrameLayout, Layouts, LocalFrameToken, PageId, ScriptEngine, WasmScript,
};
use elise::Persistent;
use wasmtime::component::{Component, Linker};
use wasmtime::{AsContextMut, Config, Engine, Store, StoreSet};
use wasmtime_wasi::{WasiCtxView, WasiView};

use crate::{GuestClock, GuestClockView, Output, WasmDom, WasmStore, WasmWasi, poll_until_idle};

/// A script's store's data.
struct Data {
    wasi: WasmWasi,
    dom: WasmStore,
}

impl WasiView for Data {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        self.wasi.view()
    }
}

impl GuestClockView for Data {
    fn guest_clock(&mut self) -> &mut GuestClock {
        self.wasi.clock()
    }
}

/// wasmtime's engine and the guests' imports: made with the engine's first
/// script (a renderer shares nothing with another).
struct Runtime {
    engine: Engine,
    linker: Linker<Data>,
}

impl Runtime {
    fn new() -> wasmtime::Result<Self> {
        let mut config = Config::new();
        crate::configure(&mut config);
        let engine = Engine::new(&config)?;
        let mut linker = Linker::new(&engine);
        crate::add_wasi_to_linker(&mut linker)?;
        crate::add_to_linker(&mut linker, |data: &Data| &data.dom)?;
        Ok(Self { engine, linker })
    }
}

/// The embedder's time for the guests' clocks: nanoseconds, never back.
type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// A script's store in the set, its document's frame, and when it next
/// has something to do.
struct Script {
    /// The frame whose document it is a script of: it goes with that
    /// document, as the frame goes or shows another.
    frame: FrameId,
    index: usize,
    /// The store's number in the DOM, which its listeners' callbacks carry.
    number: u32,
    url: String,
    /// The earliest deadline its guest waits for, as it was after its last
    /// turn (the clock is in the store, reached only in a turn).
    deadline: Option<u64>,
}

use crate::{Frames, WasmFrames};

/// What the DOM's work calls script for, in a wasm document: the guests'
/// listeners (a guest can't add a timer or an observer, so each of those
/// is a call of nothing). The operations are the engine's DOM's.
struct Host<'a> {
    /// The engine's DOM: lent to a guest for each listener of its.
    dom: &'a mut Option<Dom>,
    layouts: &'a mut Layouts,
    frames: &'a mut Frames,
    wasm: &'a WasmDom,
    set: &'a mut Option<StoreSet<Data>>,
    scripts: &'a mut Vec<Script>,
    console: &'a Option<ConsoleSink>,
}

impl Host<'_> {
    fn dom(&mut self) -> &mut Dom {
        self.dom.as_mut().expect("the DOM, outside a guest's turn")
    }
}

/// The stores of the scripts of `frames`' documents dropped, the DOM lent
/// for it (a store's dropping releases its handles); the others stay.
fn drop_scripts_of(
    wasm: &WasmDom,
    dom: &mut Option<Dom>,
    set: &mut Option<StoreSet<Data>>,
    scripts: &mut Vec<Script>,
    frames: &[FrameId],
) {
    let Some(set) = set.as_mut() else {
        return;
    };
    if !scripts.iter().any(|script| frames.contains(&script.frame)) {
        return;
    }
    wasm.lend(dom, || {
        scripts.retain(|script| {
            let kept = !frames.contains(&script.frame);
            if !kept {
                let _ = set.remove(script.index);
            }
            kept
        });
    });
}

/// A message for the console, about `url`.
fn report(console: &Option<ConsoleSink>, url: &str, text: String, uncaught: bool) {
    if let Some(console) = console {
        console(ConsoleMessage {
            text,
            url: url.to_owned(),
            line: 0,
            uncaught,
        });
    }
}

/// What the frames' operations ask of the engine as frames are made and
/// go: little, a wasm document's windows having no realm each.
impl dom_api::FrameHost for Host<'_> {
    /// A wasm document has no workers.
    fn terminate_workers(&mut self, _: &[NodeRoot]) {}

    /// The scripts of the frames' documents go with them: their stores
    /// are dropped. (No guest is in a turn: the iframes' steps run after.)
    fn realms_gone(&mut self, removed: &[dom_api::LocalFrame<WasmFrames>]) {
        let frames: Vec<FrameId> = removed.iter().map(|frame| frame.id).collect();
        drop_scripts_of(self.wasm, self.dom, self.set, self.scripts, &frames);
    }

    /// The root's stores went before its records, by the engine
    /// (`destroy_local_root`), which has the stores' set.
    fn local_root_gone(&mut self, _: FrameId, _: &dom_api::LocalRootData<WasmFrames>) {}

    /// In this host: a frame has no realm of its own to enter.
    fn unload_frame_document(&mut self, _: FrameId, document: &NodeRoot) {
        dom_api::unload_document(self, document);
    }

    /// No realm holds a window's functions.
    fn window_leaving(&mut self, _: FrameId) {}

    /// The scripts of the document before go with it, and its loading
    /// with them: their stores are dropped.
    fn realm_left(&mut self, frame: FrameId, _: bool) {
        drop_scripts_of(self.wasm, self.dom, self.set, self.scripts, &[frame]);
    }

    /// A guest's promises are none of the DOM's numbered ones.
    fn forget_promises(&mut self, _: &[u64]) {}

    /// A guest is handed no window of another process: no wrapper to make.
    fn make_remote_window_proxy(&mut self, _: &Persistent<dom::RemoteWindow>, _: Option<&()>) {}

    /// The iframes' steps run after a guest's turn, never in its call.
    fn script_on_stack(&mut self) -> bool {
        false
    }
}

impl ScriptHost for Host<'_> {
    type Value = ();
    /// None: no member that defines custom elements is called through it.
    type Callback = std::convert::Infallible;
    type Lifecycle = std::convert::Infallible;
    type Engine = WasmFrames;

    fn with_frames<R>(&mut self, f: impl FnOnce(&mut Frames, &mut Dom) -> R) -> R {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        f(self.frames, dom)
    }

    /// A guest has no stack DevTools shows.
    fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
        None
    }

    /// `dom_wasm` has no JS-hosted internal abort callbacks (no JS Web Streams).
    fn run_abort_callback(
        &mut self,
        _: &Persistent<dom::AbortAlgorithm>,
        _: &Persistent<dom::EventTargetImpl>,
    ) {
    }

    /// Wasm-driven documents without JS treat `<input pattern>` as matched to
    /// keep V8 out of the wasm script engine.
    fn match_validity_pattern(
        &mut self,
        _: &dom::NodeRoot,
        _: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        dom::PatternOutcome::Matched
    }

    /// A wasm document opens no window (`OPENS_WINDOWS`): not asked.
    fn new_root_realms(&mut self) -> Option<()> {
        None
    }

    /// The window and its document: a wasm frame has no realm (a window's
    /// document is checked by its origin alone), and the window it takes
    /// the place of had no wrapper to hand on.
    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        _: Option<&dom_api::WindowRoot>,
        _: dom_api::RealmOrigin,
    ) -> ((), NodeRoot) {
        (
            (),
            crate::blank_window(self.dom(), cross_origin_isolated, is_secure_context),
        )
    }

    /// No realm: a window's document is checked by its origin alone.
    fn realm_made(
        &mut self,
        _: &(),
        _: dom_api::FrameId,
        _: bool,
        _: dom_api::DevToolsFrameToken,
        _: &NodeRoot,
    ) {
    }

    fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        let layouts: &Layouts = self.layouts;
        dom.read(|cx| f(&ApiCx::with_layouts(cx, layouts)))
    }

    /// The window's document's (its title told after the task, by the
    /// host: the engine keeps it, not this guest's host).
    fn tell_lifecycle(&mut self, document: &dom::NodeRoot, event: dom_api::DocumentLifecycle) {
        let id = self.dom().read(|cx| cx.node_id(document.get(cx.gc)));
        let dom = self.dom.as_ref().expect("the DOM, outside a guest's turn");
        if let Some(frame) = self.frames.of_document(dom, id).map(|frame| frame.id) {
            self.frames.tell_lifecycle(dom, frame, event);
        }
    }

    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        let layouts: &Layouts = self.layouts;
        dom.mutate(|cx| f(&ApiCx::with_layouts(cx, layouts)))
    }

    /// A guest's listener, through its store's `handle-event`: the DOM
    /// lent for the call, the event's handle the store's until it returns.
    /// A guest that traps (or waits: the export is a sync function) is
    /// reported and gone with its store, its other listeners with it. An
    /// event handler attribute's listener (`onclick=""`) is JS: not run.
    fn call_listener(&mut self, event: &Persistent<dom::Event>, index: usize) {
        let listener = self.dom().read(|cx| {
            let listener = cx.snapshot_at(event.get(cx.gc), index)?;
            crate::listener_of(cx.callback_edge(listener).embedder_word(cx.gc))
        });
        let Some((store, callback)) = listener else {
            return;
        };
        let Some(at) = self
            .scripts
            .iter()
            .position(|script| script.number == store)
        else {
            return;
        };
        let (Some(set), Some(script)) = (self.set.as_mut(), self.scripts.get(at)) else {
            return;
        };
        let index = script.index;
        let called = self
            .wasm
            .lend_page(self.dom, self.layouts, self.frames, || {
                let called = set
                    .with(index, |mut cx| -> wasmtime::Result<()> {
                        let Some(handler) = cx.data().dom.handler() else {
                            return Ok(());
                        };
                        let handle = cx.data().dom.give_event(event)?;
                        let called = match poll_until_idle(pin!(
                            handler.call_async(&mut cx, (callback, handle))
                        )) {
                            Poll::Ready(called) => called,
                            Poll::Pending => Err(wasmtime::format_err!("a listener waits")),
                        };
                        cx.data().dom.release_if_held(handle);
                        called
                    })
                    .and_then(|called| called);
                if called.is_err() {
                    // A trap ends its store (the Component Model's rule).
                    let _ = set.remove(index);
                }
                called
            });
        if let Err(trap) = called {
            let url = self.scripts.remove(at).url;
            report(self.console, &url, format!("{trap:?}"), true);
        }
    }

    fn call_timer(&mut self, _: &dom::GlobalRoot, _: &Persistent<dom::Timer>) {}

    fn call_mutation_callback(
        &mut self,
        _: &Persistent<dom::MutationObserver>,
        _: &[Persistent<dom::MutationRecord>],
    ) {
    }

    // The DOM's own animations (CSS's), image loads and media elements have
    // these to settle; their promises are script's, and there is none.
    fn settle_animation_notices(&mut self, _: &Persistent<dom::EventTargetImpl>) {}

    fn settle_promises(&mut self, _: &[u64], _: Option<dom_api::ApiError>) {}

    fn send_media_loads(&mut self) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.send_media_loads(dom);
    }
}

/// wasmtime as the DOM's engine.
pub struct WasmEngine {
    // Frames and layouts before `dom`: their held `NodeRoot`s and
    // `FrameLayout`s drop before the DOM's GC heap.
    frames: Frames,
    layouts: Box<Layouts>,
    console: Option<ConsoleSink>,
    /// The lines the guests wrote since the last turn: their sink is the
    /// stores' (`Send`), the console's isn't.
    output: Arc<Mutex<Vec<(Output, String)>>>,
    clock: Clock,
    /// The documents' scripts' stores, in the shared set.
    scripts: Vec<Script>,
    /// Made with the first script, and dropped, as each store is, while
    /// the DOM is lent.
    set: Option<StoreSet<Data>>,
    /// Made with the first script; after the stores, which are its.
    runtime: Option<Runtime>,
    /// The thread's place for the DOM while a guest runs, and the stores'
    /// tables: before the DOM, whose heap's roots they are.
    wasm: WasmDom,
    /// The engine's DOM: here except during a turn of the guests.
    dom: Option<Dom>,
}

impl WasmEngine {
    pub fn new(settings: EngineSettings) -> Self {
        let start = Instant::now();
        Self::with_clock(
            settings,
            Arc::new(move || u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)),
        )
    }

    /// An engine whose guests' clocks read `clock` (nanoseconds, never
    /// back): the tests', which move it themselves.
    pub fn with_clock(_: EngineSettings, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        let wasm = WasmDom::new();
        let dom = Some(wasm.take());
        Self {
            frames: Frames::new(),
            layouts: Box::new(Layouts::new()),
            console: None,
            output: Arc::default(),
            clock,
            scripts: Vec::new(),
            set: None,
            runtime: None,
            wasm,
            dom,
        }
    }

    /// For whoever starts a renderer: its new DOM's engine.
    pub fn boxed(settings: EngineSettings) -> Box<dyn ScriptEngine> {
        Box::new(Self::new(settings))
    }

    fn dom(&mut self) -> &mut Dom {
        self.dom.as_mut().expect("the DOM, outside a guest's turn")
    }

    fn fire_scroll_or_scrollend_event(&mut self, target: NodeId, event_type: dom::NameId) {
        let Some((target, document)) = self.dom().read(|cx| {
            let mut node = cx.node_by_id(target)?;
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
        dom_api::fire_event(
            &mut self.host(),
            &dom::TargetRoot::Node(target),
            event_type,
            document,
            false,
        );
        self.perform_microtask_checkpoint();
    }

    fn root(&self, frame: FrameId) -> Option<&dom_api::LocalRootData<WasmFrames>> {
        self.frames.local_root_data(frame)
    }

    fn root_mut(&mut self, frame: FrameId) -> Option<&mut dom_api::LocalRootData<WasmFrames>> {
        self.frames.local_root_data_mut(frame)
    }

    fn root_document(&self, frame: FrameId) -> Option<NodeRoot> {
        self.frames.document(frame)
    }

    /// The documents of local root `root`'s frames, in tree order.
    fn documents_in(&self, root: FrameId) -> Vec<NodeRoot> {
        let Some(dom) = self.dom.as_ref() else {
            return Vec::new();
        };
        self.frames
            .in_tree_order(dom, root)
            .into_iter()
            .map(|(_, frame)| frame.document.clone())
            .collect()
    }

    /// What the browser knows `frame` by, and what DevTools does.
    fn tokens(&self, frame: FrameId) -> Option<(LocalFrameToken, DevToolsFrameToken)> {
        let dom = self.dom.as_ref()?;
        Some((
            self.frames.token(dom, frame)?,
            self.frames.devtools_token(dom, frame)?,
        ))
    }

    /// The local roots of `page`.
    fn roots_of(&self, page: PageId) -> Vec<FrameId> {
        self.dom
            .as_ref()
            .map(|dom| self.frames.local_roots_of_page(dom, page))
            .unwrap_or_default()
    }

    /// The document of the frame the browser knows by `token`, if it is
    /// of local root `root`.
    fn document_of_token_in(&self, root: FrameId, token: LocalFrameToken) -> Option<NodeRoot> {
        self.frames
            .document_of_token_in(self.dom.as_ref()?, root, token)
    }

    /// The `<iframe>` of proxy `token` in local root `root`'s documents.
    fn remote_owner_in(&self, root: FrameId, token: dom_api::RemoteFrameToken) -> Option<NodeRoot> {
        self.frames
            .remote_owner_of_token_in(self.dom.as_ref()?, root, token)
    }

    /// The documents the frames show.
    fn documents(&self) -> Vec<NodeRoot> {
        self.frames
            .iter()
            .map(|frame| frame.document.clone())
            .collect()
    }

    /// The DOM's side of a call of `dom_api`'s.
    fn host(&mut self) -> Host<'_> {
        Host {
            dom: &mut self.dom,
            layouts: &mut self.layouts,
            frames: &mut self.frames,
            wasm: &self.wasm,
            set: &mut self.set,
            scripts: &mut self.scripts,
            console: &self.console,
        }
    }

    /// Runs `f` with `root`'s event handler temporarily taken out alongside a
    /// `Host` borrowing the engine's state, restoring the handler afterwards.
    fn with_event_handler<R>(
        &mut self,
        root: FrameId,
        f: impl FnOnce(&mut Host<'_>, &mut dom_api::EventHandler, &NodeRoot) -> R,
    ) -> Option<R> {
        let document = self.root_document(root)?;
        let root_data = self.root_mut(root)?;
        let mut event_handler = std::mem::take(&mut root_data.event_handler);
        let result = {
            let mut host = self.host();
            f(&mut host, &mut event_handler, &document)
        };
        if let Some(root_data) = self.root_mut(root) {
            root_data.event_handler = event_handler;
        }
        Some(result)
    }

    fn window_of(&mut self, frame: FrameId) -> Option<Persistent<Window>> {
        let document = self.root_document(frame)?;
        self.dom().read(|cx| {
            cx.window_of(document.get(cx.gc))
                .map(|window| Persistent::new(cx.gc, window))
        })
    }

    /// A message for the console, about `url`.
    fn report(&self, url: &str, text: String, uncaught: bool) {
        report(&self.console, url, text, uncaught);
    }

    /// The lines the guests wrote, to the console.
    fn flush_output(&self) {
        let lines = std::mem::take(&mut *self.output.lock().expect("no writer panics"));
        for (_, line) in lines {
            self.report("", line, false);
        }
    }

    /// Drops the script stores of the documents of local root `root`'s
    /// frames while the DOM is lent, leaving other local roots' stores
    /// intact.
    fn drop_scripts_for(&mut self, root: FrameId) {
        let frames = self
            .dom
            .as_ref()
            .map(|dom| self.frames.ids_in(dom, root))
            .unwrap_or_default();
        drop_scripts_of(
            &self.wasm,
            &mut self.dom,
            &mut self.set,
            &mut self.scripts,
            &frames,
        );
        self.flush_output();
    }

    /// Drops all script stores and the shared `StoreSet` while the DOM is lent.
    fn drop_all_scripts(&mut self) {
        let Self {
            wasm,
            dom,
            set,
            scripts,
            ..
        } = self;
        if set.is_none() {
            return;
        }
        wasm.lend(dom, || {
            scripts.clear();
            *set = None;
        });
        self.flush_output();
    }

    /// One turn of the script at `at` (its store lent with the DOM): `f`
    /// starts what the turn is for, if anything; then the store's event
    /// loop runs until nothing moves. A guest that trapped is reported and
    /// gone with its store.
    fn turn(
        &mut self,
        at: usize,
        f: impl FnOnce(&mut wasmtime::StoreContextMut<'_, Data>) -> wasmtime::Result<()>,
    ) {
        let Self {
            wasm,
            dom,
            layouts,
            frames,
            set,
            scripts,
            ..
        } = self;
        let (Some(set), Some(script)) = (set.as_mut(), scripts.get_mut(at)) else {
            return;
        };
        let index = script.index;
        let ran = wasm.lend_page(dom, layouts, frames, || {
            let ran = set
                .with(index, |mut cx| -> wasmtime::Result<Option<u64>> {
                    cx.data_mut().guest_clock().wake_due();
                    f(&mut cx)?;
                    // Its tasks, and the host functions' futures the wake
                    // marked: until none moves.
                    {
                        let turn = pin!(
                            cx.as_context_mut()
                                .run_concurrent(async |_| std::future::pending::<()>().await)
                        );
                        if let Poll::Ready(Err(trap)) = poll_until_idle(turn) {
                            return Err(trap);
                        }
                    }
                    Ok(cx.data_mut().guest_clock().next_deadline())
                })
                .and_then(|ran| ran);
            if ran.is_err() {
                // A trap ends its store (the Component Model's rule).
                let _ = set.remove(index);
            }
            ran
        });
        match ran {
            Ok(deadline) => script.deadline = deadline,
            Err(trap) => {
                let url = scripts.remove(at).url;
                self.report(&url, format!("{trap:?}"), true);
            }
        }
        self.flush_output();
        self.perform_microtask_checkpoint();
    }

    /// `script`'s store made and instantiated for `frame`'s document,
    /// `document`, and its `start` called with it.
    fn start_script(
        &mut self,
        frame: FrameId,
        runtime: &Runtime,
        document: &NodeRoot,
        script: &WasmScript<'_>,
    ) {
        let (engine, linker) = (&runtime.engine, &runtime.linker);
        let component = match Component::new(engine, script.bytes) {
            Ok(component) => component,
            Err(error) => return self.report(script.url, format!("{error:?}"), true),
        };
        let (clock, output) = (self.clock.clone(), self.output.clone());
        let Self { wasm, dom, set, .. } = self;
        // Its store, in the set (made with the first one).
        let made = wasm.lend(dom, || -> wasmtime::Result<(usize, u32)> {
            let set = match set {
                Some(set) => set,
                None => set.insert(wasm.store_set(engine)?),
            };
            let dom = WasmStore::new();
            let number = dom.number();
            let data = Data {
                wasi: WasmWasi::new(
                    move || clock(),
                    Arc::new(move |output_of, line: &str| {
                        output
                            .lock()
                            .expect("no writer panics")
                            .push((output_of, line.to_owned()));
                    }),
                ),
                dom,
            };
            Ok((set.insert(Store::new(engine, data))?, number))
        });
        let (index, number) = match made {
            Ok(index) => index,
            Err(error) => return self.report(script.url, format!("{error:?}"), true),
        };
        self.scripts.push(Script {
            frame,
            index,
            number,
            url: script.url.to_owned(),
            deadline: None,
        });
        let at = self.scripts.len().saturating_sub(1);
        // Instantiated, then `start(document)`: done at its first wait (the
        // scripts after it and the document's load don't wait for it).
        self.turn(at, |cx| {
            let instance =
                match poll_until_idle(pin!(linker.instantiate_async(&mut *cx, &component))) {
                    Poll::Ready(instance) => instance?,
                    Poll::Pending => wasmtime::bail!("the component waits as it is instantiated"),
                };
            let start = instance.get_typed_func::<(u32,), ()>(&mut *cx, "start")?;
            // What its listeners are called through.
            let handler = instance.get_typed_func::<(u32, u32), ()>(&mut *cx, "handle-event")?;
            cx.data_mut().dom.set_handler(handler);
            let handle = cx.data().dom.give(document)?;
            // The call's future goes with this poll; the task it started
            // is the store's, and runs in the turn.
            let call = pin!(cx.as_context_mut().run_concurrent(async |accessor| {
                start.call_concurrent(accessor, (handle,)).await
            }));
            match poll_until_idle(call) {
                Poll::Ready(result) => result?,
                Poll::Pending => Ok(()),
            }
        });
    }

    /// A turn of each store whose guest's wait is over; whether any ran.
    fn run_due_guests(&mut self) -> bool {
        let now = (self.clock)();
        let mut ran = false;
        // A turn may end a store (a trap): by its place in the set.
        let due: Vec<usize> = self
            .scripts
            .iter()
            .filter(|script| script.deadline.is_some_and(|deadline| deadline <= now))
            .map(|script| script.index)
            .collect();
        for index in due {
            if let Some(at) = self.scripts.iter().position(|script| script.index == index) {
                self.turn(at, |_| Ok(()));
                ran = true;
            }
        }
        ran
    }
}

impl Drop for WasmEngine {
    fn drop(&mut self) {
        self.drop_all_scripts();
        // The frames and layouts before the DOM's GC heap.
        self.frames = Frames::new();
        *self.layouts = Layouts::new();
    }
}

impl dom_api::ParserHost for WasmEngine {
    fn parser_dom(&mut self) -> &mut Dom {
        self.dom()
    }

    // No guest defines a custom element.
    fn create_custom_element(
        &mut self,
        _: &NodeRoot,
        _: &str,
        _: &[(dom::QualName<'_>, &str)],
    ) -> Option<NodeRoot> {
        None
    }

    fn run_custom_element_reactions(&mut self) {
        if self.dom().read(|cx| cx.has_element_changes()) {
            dom_api::update_elements(&mut self.host());
        }
    }
}

impl ScriptEngine for WasmEngine {
    fn dom_mut(&mut self) -> &mut Dom {
        self.dom()
    }

    fn create_page(&mut self) -> PageId {
        self.dom()
            .mutate(|cx| PageId(cx.page_id(cx.create_page(None, false, false))))
    }

    fn close_page(&mut self, page: PageId) {
        for root in self.roots_of(page) {
            let _ = self.destroy_local_root(root);
        }
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.close_page(dom, page);
        self.dom().read(|cx| cx.close_page(page.0));
    }

    fn create_local_root(
        &mut self,
        page: PageId,
        local_token: LocalFrameToken,
        devtools_token: DevToolsFrameToken,
    ) -> FrameId {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames
            .new_local_root(dom, page, local_token, devtools_token, ())
    }

    fn destroy_local_root(&mut self, root: FrameId) -> Option<Box<dyn FrameLayout>> {
        self.drop_scripts_for(root);
        drop(dom_api::destroy_local_root(&mut self.host(), root));
        self.layouts.remove(root)
    }

    fn swap_local_root_to_remote(
        &mut self,
        root: FrameId,
        init: dom_api::RemoteFrameInit,
    ) -> Option<Box<dyn FrameLayout>> {
        // One with no document isn't swapped, and keeps its scripts.
        self.frames.get(root)?;
        self.drop_scripts_for(root);
        if dom_api::swap_local_root_to_remote(&mut self.host(), root, init) {
            self.layouts.remove(root)
        } else {
            None
        }
    }

    /// A guest has no `message` event to hear one by: the message is
    /// dropped, as for a frame that isn't here.
    fn post_message_event(
        &mut self,
        _: LocalFrameToken,
        _: Option<dom_api::RemoteFrameToken>,
        _: String,
        _: Option<String>,
        _: dom_api::TransferableMessage,
    ) -> bool {
        false
    }

    fn has_local_root(&mut self, root: FrameId) -> bool {
        self.root(root).is_some()
    }

    fn apply_font_loading_updates(&mut self, _updates: dom_api::FontLoadingUpdates) {
        // Wasm documents do not expose the CSS Font Loading API.
    }

    fn local_root_of(&mut self, frame: FrameId) -> Option<FrameId> {
        self.frames.local_root_of(self.dom.as_ref()?, frame)
    }

    fn page_of(&mut self, frame: FrameId) -> Option<PageId> {
        self.frames.page_of(self.dom.as_ref()?, frame)
    }

    fn as_engine_mut(&mut self) -> &mut dyn ScriptEngine {
        self
    }

    fn local_root_set_layout(&mut self, root: FrameId, layout: Box<dyn FrameLayout>) {
        if self.root(root).is_some() {
            self.layouts.set(root, layout);
        }
    }

    fn local_root_dom_and_layout(
        &mut self,
        root: FrameId,
    ) -> (&mut Dom, Option<&mut dyn FrameLayout>) {
        (
            self.dom.as_mut().expect("the DOM, outside a guest's turn"),
            self.layouts.get_mut(root),
        )
    }

    fn local_root_take_layout(&mut self, root: FrameId) -> Option<Box<dyn FrameLayout>> {
        self.layouts.take(root)
    }

    fn frame_token(&mut self, frame: FrameId) -> Option<LocalFrameToken> {
        self.tokens(frame).map(|(token, _)| token)
    }

    fn frame_devtools_token(&mut self, frame: FrameId) -> Option<DevToolsFrameToken> {
        self.tokens(frame).map(|(_, token)| token)
    }

    fn frame_of_token(&mut self, token: LocalFrameToken) -> Option<FrameId> {
        self.frames.of_token(self.dom.as_ref()?, token)
    }

    fn frame_of_document(&mut self, document: NodeId) -> Option<FrameId> {
        self.frames
            .of_document(self.dom.as_ref()?, document)
            .map(|frame| frame.id)
    }

    fn frame_parent(&mut self, frame: FrameId) -> Option<(FrameId, NodeRoot)> {
        dom_api::frame_tree::local_parent_and_owner(self.dom(), frame)
    }

    fn child_frames(&mut self, frame: FrameId) -> Vec<FrameId> {
        self.dom()
            .read(|cx| dom_api::frame_tree::local_children(cx, frame))
    }

    fn configure_local_root(
        &mut self,
        root: FrameId,
        is_main_frame: bool,
        parent: Option<dom_api::RemoteFrameToken>,
        replication: dom_api::FrameReplicationState,
        replaces: Option<dom_api::RemoteFrameToken>,
    ) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames
            .configure_local_root(dom, root, is_main_frame, parent, replication, replaces);
    }

    fn create_remote_frame(&mut self, init: dom_api::RemoteFrameInit) {
        dom_api::create_remote_frame(&mut self.host(), init);
    }

    fn swap_local_to_remote(
        &mut self,
        frame: LocalFrameToken,
        remote: dom_api::RemoteFrameToken,
        replication: dom_api::FrameReplicationState,
    ) -> Option<FrameId> {
        let swapped = dom_api::swap_local_to_remote(&mut self.host(), frame, remote, replication);
        if swapped.is_some() {
            self.perform_microtask_checkpoint();
        }
        swapped
    }

    fn swap_remote_to_local(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        new_local: LocalFrameToken,
        devtools_token: DevToolsFrameToken,
        sandbox: dom_api::SandboxFlags,
    ) -> Option<FrameId> {
        dom_api::swap_remote_to_local(&mut self.host(), remote, new_local, devtools_token, sandbox)
    }

    fn set_remote_frame_loading(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        loading: bool,
    ) -> bool {
        dom_api::remote_frame_loading(&mut self.host(), remote, loading)
    }

    fn dispatch_remote_frame_load(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let dispatched = dom_api::dispatch_remote_frame_load(&mut self.host(), remote);
        // The event is a task's.
        if dispatched {
            self.perform_microtask_checkpoint();
        }
        dispatched
    }

    fn is_main_frame_root(&mut self, root: FrameId) -> bool {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.is_main_frame(dom, root)
    }

    fn delete_remote_frame(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.delete_remote_frame(dom, remote)
    }

    fn update_replication_state(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        replication: dom_api::FrameReplicationState,
    ) -> bool {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames
            .update_replication_state(dom, remote, &replication)
    }

    fn child_frame_crashed(&mut self, remote: dom_api::RemoteFrameToken) -> bool {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.mark_remote_crashed(dom, remote)
    }

    fn set_remote_frame_surface(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        surface_id: Option<dom_api::SurfaceId>,
    ) -> bool {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.set_remote_surface(dom, remote, surface_id)
    }

    fn remote_frames_of_local_root(
        &mut self,
        root: FrameId,
    ) -> Vec<dom_api::RemoteFrameAttachment> {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.remote_frames_of_local_root(dom, root)
    }

    fn remote_frame_info(
        &mut self,
        remote: dom_api::RemoteFrameToken,
    ) -> Option<dom_api::RemoteFrameInfo> {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.remote_info(dom, remote)
    }

    fn remote_frame_of_owner(&mut self, owner: NodeId) -> Option<dom_api::RemoteFrameToken> {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.remote_of_owner(dom, owner)
    }

    fn set_frame_opener(
        &mut self,
        frame: dom_api::FrameToken,
        opener: Option<dom_api::FrameToken>,
    ) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.set_frame_opener(dom, frame, opener);
    }

    fn set_frame_permitted_sandboxed_navigator(
        &mut self,
        frame: dom_api::FrameToken,
        navigator: Option<dom_api::FrameToken>,
    ) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames
            .set_frame_permitted_sandboxed_navigator(dom, frame, navigator);
    }

    fn set_opened_by_script(&mut self, root: FrameId) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.set_opened_by_script(dom, root);
    }

    fn set_remote_page_state(
        &mut self,
        remote: dom_api::RemoteFrameToken,
        opened_by_script: bool,
        history_length: u32,
    ) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames
            .set_remote_page_state(dom, remote, opened_by_script, history_length);
    }

    fn local_root_take_frames_changed(&mut self, root: FrameId) -> bool {
        self.frames.take_changed(root)
    }

    fn local_root_document(&mut self, root: FrameId) -> Option<NodeRoot> {
        self.frames.document(root)
    }

    fn set_frame_name(&mut self, frame: FrameId, name: &str) {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        self.frames.set_frame_name(dom, frame, name);
    }

    fn set_navigation_timing(&mut self, frame: FrameId, timing: dom::NavigationTiming) {
        let Some(document) = self.root_document(frame) else {
            return;
        };
        self.dom().mutate(|cx| {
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
        let Some(document) = self.root_document(frame) else {
            return;
        };
        self.dom().mutate(|cx| {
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
        let document = dom_api::install_new_document(
            &mut self.host(),
            frame,
            url,
            time_origin,
            cross_origin_isolated,
            is_secure_context,
            flags,
            origin_source,
        );
        if let Some(document) = &document {
            let opaque = flags.contains(dom_api::SandboxFlags::ORIGIN);
            self.dom_mut().mutate(|cx| {
                // Keyed as the document it has its origin from is.
                let origin_keyed = match origin_source.filter(|_| !opaque) {
                    Some(source) => cx.document_origin_agent_cluster(source.get(cx.gc)),
                    None => origin_agent_cluster || opaque,
                };
                cx.set_document_origin_agent_cluster(document.get(cx.gc), origin_keyed);
            });
        }
        // What the scripts of the document before printed last.
        self.flush_output();
        document
    }

    fn navigation(&mut self, frame: dom_api::FrameId) -> Option<dom_api::NavigationRequest> {
        match &self.frames.get(frame)?.navigation {
            Some(dom_api::Pending::Sent(request)) => Some(request.clone()),
            _ => None,
        }
    }

    fn take_navigation(
        &mut self,
        frame: dom_api::FrameId,
        begin_id: Option<u64>,
    ) -> Option<dom_api::NavigationRequest> {
        let taken = self.frames.get_mut(frame)?.navigation.take_if(|booked| {
            matches!(booked, dom_api::Pending::Sent(booked)
                if begin_id.is_none_or(|id| booked.begin_id == id))
        });
        match taken {
            Some(dom_api::Pending::Sent(request)) => Some(request),
            _ => None,
        }
    }

    fn document_loader(&mut self, frame: FrameId) -> Option<&mut dom_api::DocumentLoader> {
        self.frames.get_mut(frame)?.loader.as_deref_mut()
    }

    fn set_document_loader(&mut self, frame: FrameId, loader: dom_api::DocumentLoader) {
        if let Some(frame) = self.frames.get_mut(frame) {
            frame.loader = Some(Box::new(loader));
        }
    }

    fn fetch_response(&mut self, _: u64, _: Result<dom_api::FetchedResponse, ()>) -> bool {
        false
    }

    // JS, in a wasm document: not run.
    fn run_classic_script(&mut self, _: FrameId, _: &dom_api::ClassicScript<'_>) {}

    fn start_module_graph(&mut self, _: &NodeRoot, _: dom_api::ModuleStart) {}

    fn module_fetched(&mut self, _: u64, _: Option<dom_api::module::FetchedModule>) -> bool {
        false
    }

    fn run_wasm_script(&mut self, frame: FrameId, script: &WasmScript<'_>) {
        let Some(document) = self.root_document(frame) else {
            return;
        };
        // Out of `self` while its turn borrows it; back after.
        let runtime = match self.runtime.take().map_or_else(Runtime::new, Ok) {
            Ok(runtime) => runtime,
            Err(error) => return self.report(script.url, format!("{error:?}"), true),
        };
        self.start_script(frame, &runtime, &document, script);
        self.runtime = Some(runtime);
    }

    fn run_ready_script(&mut self, element: &NodeRoot) {
        dom_api::run_script_task(&mut self.host(), element);
        self.perform_microtask_checkpoint();
    }

    /// The DOM's own microtasks (there is no script's queue): the image
    /// updates, the steps of elements that changed.
    fn perform_microtask_checkpoint(&mut self) {
        loop {
            let microtasks = self.dom().take_microtasks();
            if microtasks.is_empty() {
                break;
            }
            if microtasks.images() {
                dom_api::run_image_updates(&mut self.host());
            }
            if microtasks.plays() {
                dom_api::settle_plays(&mut self.host());
            }
            if microtasks.media() {
                dom_api::run_media_updates(&mut self.host());
            }
            if microtasks.elements() {
                dom_api::update_elements(&mut self.host());
            }
            if microtasks.animations() {
                dom_api::settle_animation_notices(&mut self.host());
            }
        }
        // What the guests' listeners wrote.
        self.flush_output();
    }

    fn document_ready(&mut self, frame: FrameId, readiness: DocumentReadiness) {
        let Some(document) = self.root_document(frame) else {
            return;
        };
        dom_api::document_ready(&mut self.host(), &document, readiness);
        self.perform_microtask_checkpoint();
    }

    fn unload_document(&mut self, frame: FrameId) -> Option<(Instant, Instant)> {
        let (document, initial) = {
            let shown = self.frames.get(frame)?;
            (shown.document.clone(), shown.initial)
        };
        // No frame is made in it, and none of it navigates, until those
        // below it have unloaded too: across the checkpoint, where an
        // iframe a listener put in would get its frame.
        self.dom()
            .mutate(|cx| cx.change_unload_counter(document.get(cx.gc), true));
        let unloaded = if initial {
            None
        } else {
            let unloaded = dom_api::unload_document(&mut self.host(), &document);
            self.perform_microtask_checkpoint();
            unloaded
        };
        for child in dom_api::ScriptEngine::child_frames(self, frame) {
            self.unload_document(child);
        }
        self.dom()
            .mutate(|cx| cx.change_unload_counter(document.get(cx.gc), false));
        unloaded
    }

    fn fire_event(&mut self, target: &NodeRoot, event_type: dom::NameId) {
        let target = dom::TargetRoot::Node(target.clone());
        dom_api::fire_event(&mut self.host(), &target, event_type, false, false);
        self.perform_microtask_checkpoint();
    }

    fn fire_scroll_event(&mut self, target: NodeId) {
        self.fire_scroll_or_scrollend_event(target, dom::names::event::SCROLL);
    }

    fn fire_scrollend_event(&mut self, target: NodeId) {
        self.fire_scroll_or_scrollend_event(target, dom::names::event::SCROLLEND);
    }

    fn fire_resize_event(&mut self, _frame: dom_api::FrameId) {
        // `VisualViewport` and viewport resize event delivery target `dom_js`.
    }

    fn stop_frame_loading(&mut self, frame: dom_api::LocalFrameToken) {
        dom_api::stop_frame_loading(&mut self.host(), frame);
        self.perform_microtask_checkpoint();
    }

    fn fire_screen_orientation_change(&mut self, _frame: dom_api::FrameId) {
        // `Screen` and `ScreenOrientation` are exposed only to JS (`dom_js`).
    }

    fn local_root_handle_mouse(
        &mut self,
        root: FrameId,
        input: &dom_api::MouseInput,
    ) -> dom_api::CursorKeyword {
        let Some(cursor) = self.with_event_handler(root, |host, handler, document| {
            handler.handle_mouse(host, document, input)
        }) else {
            return dom_api::CursorKeyword::Default;
        };
        self.perform_microtask_checkpoint();
        cursor
    }

    fn local_root_recompute_under_mouse(
        &mut self,
        root: FrameId,
    ) -> Option<dom_api::CursorKeyword> {
        let cursor = self
            .with_event_handler(root, |host, handler, document| {
                handler.recompute_under_mouse(host, document)
            })
            .flatten();
        self.perform_microtask_checkpoint();
        cursor
    }

    fn local_root_mouse_leave(&mut self, root: FrameId) {
        let _ = self.with_event_handler(root, |host, handler, document| {
            handler.mouse_leave(host, document);
        });
        self.perform_microtask_checkpoint();
    }

    fn local_root_handle_wheel(&mut self, root: FrameId, input: &dom_api::WheelInput) -> bool {
        let Some(not_canceled) = self.with_event_handler(root, |host, handler, document| {
            handler.handle_wheel(host, document, input)
        }) else {
            return true;
        };
        self.perform_microtask_checkpoint();
        not_canceled
    }

    fn local_root_handle_key(
        &mut self,
        root: FrameId,
        input: &dom_api::KeyInput,
    ) -> dom_api::EngineKeyResult {
        let Some(result) = self.with_event_handler(root, |host, handler, document| {
            handler.handle_key(host, document, input)
        }) else {
            return dom_api::EngineKeyResult::Done;
        };
        self.perform_microtask_checkpoint();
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
        let Some(()) = self.with_event_handler(root, |host, handler, document| {
            handler.handle_clipboard_paste(host, document, text);
        }) else {
            return;
        };
        self.perform_microtask_checkpoint();
    }

    fn local_root_handle_ime_preedit(
        &mut self,
        root: FrameId,
        text: &str,
        cursor: Option<(u32, u32)>,
    ) {
        let Some(()) = self.with_event_handler(root, |host, handler, document| {
            handler.handle_ime_preedit(host, document, text, cursor);
        }) else {
            return;
        };
        self.perform_microtask_checkpoint();
    }

    fn local_root_handle_ime_commit(&mut self, root: FrameId, text: &str) {
        let Some(()) = self.with_event_handler(root, |host, handler, document| {
            handler.handle_ime_commit(host, document, text);
        }) else {
            return;
        };
        self.perform_microtask_checkpoint();
    }

    fn local_root_advance_focus(
        &mut self,
        root: FrameId,
        from: dom_api::AdvanceFocusFrom,
        reverse: bool,
    ) -> dom_api::AdvanceFocusResult {
        let Some(document) = self.root_document(root) else {
            return dom_api::AdvanceFocusResult::Exited;
        };
        let outcome = match from {
            dom_api::AdvanceFocusFrom::Parent => {
                dom_api::advance_focus_from_parent(&mut self.host(), &document, reverse)
            }
            dom_api::AdvanceFocusFrom::Child(remote) => {
                let Some(owner) = self.remote_owner_in(root, remote) else {
                    return dom_api::AdvanceFocusResult::Exited;
                };
                dom_api::advance_focus_from_child(&mut self.host(), &document, &owner, reverse)
            }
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

    fn local_root_handle_bubbled_key_scroll(
        &mut self,
        root: FrameId,
        source: dom_api::RemoteFrameToken,
        key: dom_api::KeyScrollKey,
        shift: bool,
    ) -> bool {
        let Some(document) = self.root_document(root) else {
            return false;
        };
        let Some(owner) = self.remote_owner_in(root, source) else {
            return false;
        };
        dom_api::handle_bubbled_key_scroll(&mut self.host(), &document, &owner, key, shift)
    }

    fn local_root_set_focused_frame(&mut self, root: FrameId, target: dom_api::FocusedFrameTarget) {
        let Some(top) = self.root_document(root) else {
            return;
        };
        match target {
            dom_api::FocusedFrameTarget::Local(token) => {
                // One of a frame that went since the browser said: as it was.
                let Some(document) = self.document_of_token_in(root, token) else {
                    return;
                };
                dom_api::set_focused_frame_local(&mut self.host(), &top, &document);
            }
            dom_api::FocusedFrameTarget::Remote(token) => match self.remote_owner_in(root, token) {
                Some(owner) => dom_api::set_focused_frame_remote(&mut self.host(), &top, &owner),
                None => dom_api::set_focused_frame_elsewhere(&mut self.host(), &top),
            },
            dom_api::FocusedFrameTarget::Elsewhere => {
                dom_api::set_focused_frame_elsewhere(&mut self.host(), &top);
            }
        }
        self.perform_microtask_checkpoint();
    }

    fn local_root_clear_selection(&mut self, root: FrameId) {
        let _ = self.with_event_handler(root, |host, handler, document| {
            handler.clear_selection_drag();
            host.mutate(|cx| {
                dom_api::clear_selection_in_tree(cx, document.get(cx.gc), None);
            });
        });
    }

    fn local_root_needs_drag_autoscroll(&mut self, root: FrameId) -> bool {
        self.with_event_handler(root, |host, handler, document| {
            handler.needs_drag_autoscroll(host, document)
        })
        .unwrap_or(false)
    }

    fn local_root_tick_drag_autoscroll(&mut self, root: FrameId) -> bool {
        let moved = self
            .with_event_handler(root, |host, handler, document| {
                handler.tick_drag_autoscroll(host, document)
            })
            .unwrap_or(false);
        self.perform_microtask_checkpoint();
        moved
    }

    fn local_root_init_focused_frame(
        &mut self,
        root: FrameId,
        target: dom_api::FocusedFrameTarget,
    ) {
        let Some(top) = self.root_document(root) else {
            return;
        };
        let local = match target {
            dom_api::FocusedFrameTarget::Local(token) => self.document_of_token_in(root, token),
            _ => None,
        };
        let remote = match target {
            dom_api::FocusedFrameTarget::Remote(token) => self.remote_owner_in(root, token),
            _ => None,
        };
        self.dom().mutate(|cx| {
            let top = top.get(cx.gc);
            if let Some(document) = &local {
                dom_api::init_focused_frame_local(cx, top, document.get(cx.gc));
            } else if let Some(owner) = &remote {
                dom_api::init_focused_frame_remote(cx, top, owner.get(cx.gc));
            } else {
                dom_api::init_focused_frame_elsewhere(cx, top);
            }
        });
    }

    fn local_root_is_locally_focused(&mut self, root: FrameId) -> bool {
        let Some(document) = self.root_document(root) else {
            return false;
        };
        self.dom().read(|cx| {
            matches!(
                cx.focused_frame_state(document.get(cx.gc)),
                dom::FocusedFrameState::Local(_)
            )
        })
    }

    fn local_root_popup_menu_closed(
        &mut self,
        root: FrameId,
        select: NodeId,
        result: dom_api::PopupResult,
    ) {
        if self.root_document(root).is_none() {
            return;
        }
        let select = self
            .dom()
            .read(|cx| cx.node_by_id(select).map(|node| cx.root(node)));
        if let Some(select) = select {
            dom_api::popup_menu_closed(&mut self.host(), &select, result);
        }
        self.perform_microtask_checkpoint();
    }

    // No guest asks for an animation frame.
    fn local_root_has_animation_frames(&mut self, _root: FrameId) -> bool {
        false
    }

    fn local_root_animations_want_frames(&mut self, root: FrameId) -> bool {
        let documents = self.documents_in(root);
        self.dom().read(|cx| {
            documents
                .iter()
                .any(|document| cx.animations_want_frames(document.get(cx.gc)))
        })
    }

    fn local_root_frames_in_tree_order(&mut self, root: FrameId) -> Vec<FrameId> {
        let Some(dom) = self.dom.as_ref() else {
            return Vec::new();
        };
        self.frames
            .in_tree_order(dom, root)
            .into_iter()
            .map(|(_, frame)| frame.id)
            .collect()
    }

    fn all_frames(&mut self) -> Vec<FrameId> {
        self.frames.ids()
    }

    fn local_root_frames(&mut self, root: FrameId) -> Vec<FrameId> {
        self.dom
            .as_ref()
            .map(|dom| self.frames.ids_in(dom, root))
            .unwrap_or_default()
    }

    fn local_root_documents_in_tree_order(&mut self, root: FrameId) -> Vec<NodeId> {
        let Some(dom) = self.dom.as_ref() else {
            return Vec::new();
        };
        self.frames
            .in_tree_order(dom, root)
            .into_iter()
            .map(|(document, _)| document)
            .collect()
    }

    fn local_root_begin_rendering_update(&mut self, root: FrameId) {
        let documents = self
            .dom
            .as_ref()
            .map(|dom| self.frames.walk_documents_in(dom, root))
            .unwrap_or_default();
        if let Some(r) = self.root_mut(root) {
            r.rendering_documents = Some(documents);
        }
    }

    fn local_root_end_rendering_update(&mut self, root: FrameId) {
        if let Some(r) = self.root_mut(root) {
            r.rendering_documents = None;
        }
    }

    fn local_root_run_animation_frames(&mut self, _root: FrameId, _: Instant) {}

    fn set_page_focused(&mut self, page: PageId, focused: bool) {
        // The page knows once; each of its local roots here follows.
        let changed = self.dom().read(|cx| {
            cx.page(page.0)
                .is_some_and(|known| cx.set_page_is_focused(known, focused))
        });
        if !changed {
            return;
        }
        for root in self.roots_of(page) {
            if let Some(window) = self.window_of(root) {
                dom_api::page_focus_changed(&mut self.host(), &window, focused);
                self.perform_microtask_checkpoint();
            }
        }
    }

    fn set_page_visible(&mut self, page: PageId, visible: bool) {
        // The page knows once; each of its local roots here follows.
        let changed = self.dom().read(|cx| {
            cx.page(page.0)
                .is_some_and(|known| cx.set_page_is_hidden(known, !visible))
        });
        if !changed {
            return;
        }
        for root in self.roots_of(page) {
            if let Some(document) = self.root_document(root) {
                dom_api::page_visibility_changed(&mut self.host(), &document, visible);
                self.perform_microtask_checkpoint();
            }
        }
    }

    fn webdriver_query(
        &mut self,
        frame: FrameId,
        query: &dom_api::WebDriverQuery<'_>,
    ) -> Result<dom_api::WebDriverAnswer, dom_api::WebDriverQueryError> {
        let Some(document) = self.root_document(frame) else {
            return Err(dom_api::WebDriverQueryError::NotShown);
        };
        let Self { dom, layouts, .. } = self;
        let dom = dom.as_mut().expect("the DOM, outside a guest's turn");
        dom.mutate(|cx| {
            dom_api::webdriver_answer(
                &ApiCx::with_layouts(cx, layouts),
                document.get(cx.gc),
                query,
            )
        })
    }

    fn webdriver_send_keys(
        &mut self,
        frame: FrameId,
        element: NodeId,
        text: &str,
    ) -> Result<bool, dom_api::WebDriverActionError> {
        let Some(document) = self.root_document(frame) else {
            return Err(dom_api::WebDriverActionError::Query(
                dom_api::WebDriverQueryError::NotShown,
            ));
        };
        let result = dom_api::webdriver_send_keys(&mut self.host(), &document, element, text);
        self.perform_microtask_checkpoint();
        result
    }

    fn webdriver_clear(
        &mut self,
        frame: FrameId,
        element: NodeId,
    ) -> Result<(), dom_api::WebDriverActionError> {
        let Some(document) = self.root_document(frame) else {
            return Err(dom_api::WebDriverActionError::Query(
                dom_api::WebDriverQueryError::NotShown,
            ));
        };
        let result = dom_api::webdriver_clear(&mut self.host(), &document, element);
        self.perform_microtask_checkpoint();
        result
    }

    // WebDriver's scripts are JS.
    fn execute_webdriver_script(
        &mut self,
        _: FrameId,
        _: u64,
        _: &str,
        _: &[dom_api::WebDriverValue],
        _: bool,
    ) -> Result<(), dom_api::WebDriverScriptError> {
        Err(dom_api::WebDriverScriptError(
            "a wasm document runs no JavaScript".into(),
        ))
    }

    fn take_webdriver_results(
        &mut self,
    ) -> Vec<(
        u64,
        Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError>,
    )> {
        Vec::new()
    }

    fn webdriver_element_property(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
    ) -> Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError> {
        Err(dom_api::WebDriverScriptError(
            "a wasm document runs no JavaScript".into(),
        ))
    }

    fn local_root_flush_autofocus_candidates(&mut self, root: FrameId) {
        let Some(document) = self.root_document(root) else {
            return;
        };
        if !self
            .dom()
            .read(|cx| cx.has_autofocus_candidates(document.get(cx.gc)))
        {
            return;
        }
        dom_api::flush_autofocus_candidates(&mut self.host(), &document);
        self.perform_microtask_checkpoint();
    }

    fn local_root_run_focus_fixup(&mut self, root: FrameId) {
        for document in self.documents_in(root) {
            dom_api::focus_fixup(&mut self.host(), &document);
        }
        self.perform_microtask_checkpoint();
    }

    fn react_to_environment_changes(&mut self, frame: FrameId) {
        let Some(document) = self.root_document(frame) else {
            return;
        };
        dom_api::react_to_environment_changes(&mut self.host(), &document);
        self.perform_microtask_checkpoint();
    }

    // A media query list is script's.
    fn report_media_query_changes(&mut self, _: FrameId) {}

    fn update_animations(
        &mut self,
        frame: FrameId,
        frame_time: Instant,
    ) -> dom_api::AnimationsUpdate {
        let Some(document) = self.root_document(frame) else {
            return dom_api::AnimationsUpdate::default();
        };
        let (now, any) = self.dom().read(|cx| {
            let document = document.get(cx.gc);
            let now = cx.window_of(document).map_or(0.0, |window| {
                cx.time_at(cx.window_context(window), frame_time)
            });
            (now, cx.has_animations(document))
        });
        if !any {
            self.dom()
                .read(|cx| cx.tick_animations(document.get(cx.gc), now));
            return dom_api::AnimationsUpdate::default();
        }
        let update = dom_api::update_animations(&mut self.host(), &document, now);
        self.perform_microtask_checkpoint();
        update
    }

    fn set_session_history(&mut self, page: PageId, history: dom::SessionHistory) {
        self.dom().read(|cx| {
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
        let Some(document) = self.root_document(frame) else {
            return false;
        };
        let traversed = dom_api::traverse_within_document(
            &mut self.host(),
            &document,
            url,
            state,
            manual_scroll_restoration,
            scroll_offset,
            committed,
        );
        self.perform_microtask_checkpoint();
        traversed
    }

    fn restore_history(
        &mut self,
        frame: FrameId,
        state: Option<dom::StoredSerializedValue>,
        manual_scroll_restoration: bool,
    ) {
        let Some(document) = self.root_document(frame) else {
            return;
        };
        dom_api::restore_history(
            &mut self.host(),
            &document,
            state,
            manual_scroll_restoration,
        );
    }

    fn start_pending_animations(&mut self, frame: FrameId) -> bool {
        let Some(document) = self.root_document(frame) else {
            return false;
        };
        let started = self
            .dom()
            .read(|cx| cx.start_pending_animations(document.get(cx.gc)));
        if started {
            dom_api::settle_started_animations(&mut self.host(), &document);
            self.perform_microtask_checkpoint();
        }
        started
            || self
                .dom()
                .read(|cx| cx.animations_want_frames(document.get(cx.gc)))
    }

    /// The earliest next task of the DOM's own across all local roots, or the
    /// earliest deadline a guest waits for, whichever is first.
    fn until_next_timer(&mut self) -> Option<Duration> {
        let now = (self.clock)();
        let guests = self
            .scripts
            .iter()
            .filter_map(|script| script.deadline)
            .min()
            .map(|deadline| Duration::from_nanos(deadline.saturating_sub(now)));
        let docs = self.documents();
        let own = self.dom().read(|cx| {
            docs.iter()
                .filter_map(|document| {
                    dom_api::until_next_due(
                        cx,
                        dom::GlobalRef::Window(cx.window_of(document.get(cx.gc))?),
                    )
                })
                .min()
        });
        match (guests, own) {
            (Some(guests), Some(own)) => Some(guests.min(own)),
            (guests, own) => guests.or(own),
        }
    }

    fn run_dom_task(&mut self, number: u64) -> bool {
        // Any frame's window's: each has its own queues.
        let ids = self.frames.ids();
        for id in ids {
            let Some(window) = self.window_of(id) else {
                continue;
            };
            // The one task the token stands for, wherever it is in its queue,
            // taken by its number: the scheduler said it is due.
            let found = self.dom().read(|cx| {
                let window = window.get(cx.gc);
                let queue = cx.task_numbered(cx.window_context(window), number)?;
                Some((queue, cx.now_since(Some(window))))
            });
            if let Some((queue, now)) = found {
                return dom_api::run_task(
                    &mut self.host(),
                    &dom::GlobalRoot::Window(window),
                    queue,
                    now,
                    number,
                );
            }
        }
        false
    }

    fn has_dom_task_due_for(&mut self, ms: f64) -> bool {
        let docs = self.documents();
        self.dom().read(|cx| {
            let by = cx.dom_now() - ms;
            docs.iter().any(|document| {
                cx.window_of(document.get(cx.gc))
                    .is_some_and(|window| cx.has_task_due_by(cx.window_context(window), by))
            })
        })
    }

    fn port_messages_arrived(&mut self) {
        let docs = self.documents();
        self.dom().read(|cx| {
            for document in &docs {
                if let Some(window) = cx.window_of(document.get(cx.gc)) {
                    cx.port_messages_arrived(cx.window_context(window));
                }
            }
        });
    }

    fn until_due_guests(&mut self) -> Option<Duration> {
        let now = (self.clock)();
        self.scripts
            .iter()
            .filter_map(|script| script.deadline)
            .min()
            .map(|deadline| Duration::from_nanos(deadline.saturating_sub(now)))
    }

    fn run_due_guests(&mut self) -> bool {
        WasmEngine::run_due_guests(self)
    }

    fn has_idle_callbacks(&mut self) -> bool {
        false
    }

    fn has_runnable_idle_callback(&mut self) -> bool {
        false
    }

    fn start_idle_period(&mut self) {}

    fn run_idle_callback(&mut self, _: Instant) -> bool {
        false
    }

    fn bind_thread_hosts(&mut self, hosts: dom_api::MainThreadHostBundle) {
        let dom_api::MainThreadHostBundle {
            common,
            user_agent,
            accept_languages,
            webdriver,
            ..
        } = hosts;
        if let Some(sink) = common.console_sink {
            self.console = Some(sink);
        }
        if let Some(dom) = self.dom.as_mut() {
            if let Some(waker) = common.task_waker {
                dom.set_task_waker(waker);
            }
            if user_agent.is_some() || webdriver.is_some() {
                let ua = user_agent.unwrap_or_default();
                let wd = webdriver.unwrap_or(false);
                dom.set_agent(&ua, wd);
            }
            if let Some(languages) = accept_languages {
                dom.set_accept_languages(languages);
            }
        }
    }

    fn local_root_bind_hosts(&mut self, root: FrameId, hosts: dom_api::LocalRootHostBundle) {
        if let Some(client) = hosts.frame_client {
            self.frames.set_client(root, client);
        }
        if let Some(sink) = hosts.load_sink
            && let Some(r) = self.root_mut(root)
        {
            r.load_sink = Some(sink);
        }
    }

    fn has_resize_observations(&mut self, _: FrameId) -> bool {
        false
    }

    fn gather_and_broadcast_resizes(
        &mut self,
        _: FrameId,
        _: usize,
    ) -> dom_api::ResizeObserverRound {
        dom_api::ResizeObserverRound::default()
    }

    fn report_resize_loop_error(&mut self, _: FrameId) {}

    // The DOM's heap's GC runs on its own workers: no platform tasks.
    fn run_platform_tasks(&mut self, _: dom_api::PlatformTaskPriority) -> bool {
        false
    }

    /// Nothing stops a wasm script midway: the store has no epoch
    /// interruption. One that never returns is left as machopo ends.
    fn terminator(&mut self) -> Box<dyn Fn() + Send> {
        Box::new(|| {})
    }

    fn local_root_send_image_fetches(&mut self, root: FrameId) {
        if let Some(dom) = self.dom.as_mut() {
            self.frames.send_image_fetches(dom, root);
        }
    }

    fn local_root_send_script_fetches(&mut self, root: FrameId) {
        if let Some(dom) = self.dom.as_mut() {
            self.frames.send_script_fetches(dom, root);
        }
    }

    fn local_root_send_sheet_fetches(&mut self, root: FrameId) {
        if let Some(dom) = self.dom.as_mut() {
            self.frames
                .send_sheet_fetches(dom, self.layouts.get_mut(root), root);
        }
    }

    fn tell_lifecycle(&mut self, frame: FrameId, event: dom_api::DocumentLifecycle) {
        if let Some(dom) = self.dom.as_ref() {
            self.frames.tell_lifecycle(dom, frame, event);
        }
    }

    fn local_root_tell_title(&mut self, root: FrameId) {
        if let Some(dom) = self.dom.as_ref() {
            self.frames.tell_title(root, dom);
        }
    }

    fn take_harness_results(&mut self) -> Option<String> {
        None
    }

    fn set_idle(&mut self, _: bool) {}

    // No inspector: DevTools' sessions hear nothing of script here.
    fn local_root_devtools_attach(
        &mut self,
        _: FrameId,
        _: String,
        _: DevToolsSend,
        _: Option<&[u8]>,
    ) {
    }

    fn devtools_detach(&mut self, _: &str) {}

    fn dispatch_devtools_message(&mut self, _: &str, _: &str) -> bool {
        false
    }

    fn set_devtools_queue(&mut self, _: Box<dyn DevToolsQueue>) -> DevToolsInterrupter {
        Box::new(|| {})
    }

    fn set_stacks_wanted(&mut self, _: bool, _: bool) {}

    fn local_root_devtools_page(&mut self, root: FrameId) -> Box<dyn DevToolsPage + '_> {
        Box::new(Page {
            dom: self.dom.as_mut().expect("the DOM, outside a guest's turn"),
            layouts: &mut self.layouts,
            shown_root: root,
            objects: NoObjects,
        })
    }
    fn clear_loaded_for_origin(&mut self, origin: &dom_api::Origin) {
        if let Some(dom) = self.dom.as_mut() {
            dom.mutate(|cx| cx.clear_loaded_images_for_origin(origin));
            self.frames.forget_loaded_sheets(dom, origin);
        }
    }
}

/// The page for DevTools' agents: its DOM and layouts, and no objects of
/// script's.
struct Page<'a> {
    dom: &'a mut Dom,
    layouts: &'a mut Layouts,
    shown_root: FrameId,
    objects: NoObjects,
}

impl DevToolsPage for Page<'_> {
    fn root(&self) -> FrameId {
        self.shown_root
    }

    fn show_root(&mut self, root: FrameId) {
        self.shown_root = root;
    }

    fn dom_and_layout(&mut self) -> (&mut Dom, Option<&mut dyn FrameLayout>) {
        (self.dom, self.layouts.get_mut(self.shown_root))
    }

    fn objects(&mut self) -> &mut dyn DevToolsObjects {
        &mut self.objects
    }
}

struct NoObjects;

impl DevToolsObjects for NoObjects {
    fn resolve_node(&mut self, _: &str, _: NodeId, _: &str) -> Option<String> {
        None
    }

    fn node_of_object(&mut self, _: &str, _: &str) -> Result<NodeId, String> {
        Err("a wasm document has no script objects".into())
    }

    fn inspect_node(&mut self, _: &str, _: NodeId) {}

    fn event_listeners(
        &mut self,
        _: &str,
        _: &str,
        _: i64,
        _: bool,
        _: bool,
    ) -> Result<String, String> {
        Err("a wasm document has no script objects".into())
    }
}
