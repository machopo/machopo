//! wasmtime as a script engine (`dom_api::ScriptEngine`): documents whose
//! scripts are wasm components. The engine owns the DOM and lends it to the
//! guests for each turn of theirs (`WasmDom::lend_page`); each script is a
//! store in a shared `StoreSet`, whose `start` gets its local root's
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

/// A script's store in the set, belonging to one local root, and when it
/// next has something to do.
struct Script {
    root: FrameId,
    index: usize,
    /// The store's number in the DOM, which its listeners' callbacks carry.
    number: u32,
    url: String,
    /// The earliest deadline its guest waits for, as it was after its last
    /// turn (the clock is in the store, reached only in a turn).
    deadline: Option<u64>,
}

/// Page-level state (`blink::Page`): shared by all local roots on that page.
struct WasmPage {
    id: PageId,
    focused: bool,
    hidden: bool,
}

/// One local root inside a [`WasmEngine`]: a wasm document has no child
/// frames.
struct WasmRoot {
    id: FrameId,
    page: PageId,
    local_token: LocalFrameToken,
    devtools_token: DevToolsFrameToken,
    /// The window's document, once there is one, and its number.
    document: Option<NodeRoot>,
    document_id: Option<NodeId>,
    /// Its loading, the host's to start (`set_document_loader`): none with
    /// each new window.
    loader: Option<Box<dom_api::DocumentLoader>>,
    /// The window's frame's navigation to another document on its way,
    /// booked as the frame client sent it: the frame's, so a new window
    /// keeps it (the browser's commit of another one may come first).
    navigation: Option<dom_api::NavigationRequest>,
    /// The window's mouse state (a new one with each window).
    event_handler: dom_api::EventHandler,
    /// The documents of the rendering update that runs, in tree order.
    rendering_documents: Option<Vec<NodeId>>,
    /// What sends the images and scripts its document asks for.
    load_sink: Option<Box<dyn dom_api::LoadSink>>,
    /// The host's, told of the window's navigations as they are asked.
    frame_client: Option<Box<dyn dom_api::FrameClient>>,
}

/// What the DOM's work calls script for, in a wasm document: the guests'
/// listeners (a guest can't add a timer or an observer, so each of those
/// is a call of nothing). The operations are the engine's DOM's.
struct Host<'a> {
    /// The engine's DOM: lent to a guest for each listener of its.
    dom: &'a mut Option<Dom>,
    layouts: &'a mut Layouts,
    roots: &'a mut [WasmRoot],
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

impl ScriptHost for Host<'_> {
    type Value = ();
    /// None: no member that defines custom elements is called through it.
    type Callback = std::convert::Infallible;
    type Lifecycle = std::convert::Infallible;

    fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        let layouts: &Layouts = self.layouts;
        dom.read(|cx| f(&ApiCx::with_layouts(cx, layouts)))
    }

    /// The window's document's (its title told after the task, by the
    /// host: the engine keeps it, not this guest's host).
    fn tell_lifecycle(&mut self, document: &dom::NodeRoot, event: dom_api::DocumentLifecycle) {
        let (id, loader) = self.dom().read(|cx| {
            let document = document.get(cx.gc);
            (cx.node_id(document), cx.document_loader(document))
        });
        if let Some(root) = self.roots.iter_mut().find(|r| r.document_id == Some(id))
            && let Some(client) = root.frame_client.as_mut()
        {
            client.document_lifecycle(root.devtools_token, true, id, loader, event);
        }
    }

    fn did_focus_frame(&mut self, document: &NodeRoot) {
        let id = self.dom().read(|cx| cx.node_id(document.get(cx.gc)));
        if let Some(root) = self.roots.iter_mut().find(|r| r.document_id == Some(id))
            && let Some(client) = root.frame_client.as_mut()
        {
            client.did_focus_frame(root.local_token);
        }
    }

    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let dom = self.dom.as_mut().expect("the DOM, outside a guest's turn");
        let layouts: &Layouts = self.layouts;
        dom.mutate(|cx| f(&ApiCx::with_layouts(cx, layouts)))
    }

    /// The window's document navigated, or is to (a link followed, a form
    /// submitted, a fragment gone to): the host told, its client at once
    /// (`FrameClient::navigate`), then as the call ends.
    fn navigate(&mut self, document: &NodeRoot, _: &NodeRoot, navigation: dom::FrameNavigation) {
        let (id, has_user_activation) = self.dom().read(|cx| {
            let document = document.get(cx.gc);
            (
                cx.node_id(document),
                cx.window_of(document)
                    .is_some_and(|window| cx.has_transient_activation(window)),
            )
        });
        let Some(root) = self.roots.iter_mut().find(|r| r.document_id == Some(id)) else {
            return;
        };
        let asked = dom_api::NavigationAsked {
            frame: Some(root.local_token),
            initiator: Some(root.local_token),
            top: true,
            document,
            navigation: &navigation,
            has_user_activation,
        };
        let dom = self.dom.as_ref().expect("the DOM, outside a guest's turn");
        let begin_id = root
            .frame_client
            .as_mut()
            .and_then(|client| client.navigate(&asked, dom));
        // Booked on the frame as it went (one to another document, a reload).
        if let Some(begin_id) = begin_id {
            let url = match &navigation {
                dom::FrameNavigation::To { url, .. } => Some(url.as_str()),
                _ => None,
            };
            root.navigation = Some(dom.read(|cx| {
                dom_api::NavigationRequest::new(cx, begin_id, None, document.get(cx.gc), url)
            }));
        }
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
        let called = self.wasm.lend_page(self.dom, self.layouts, || {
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

    // The DOM's own animations (CSS's) and image loads have these to
    // settle; their promises are script's, and there is none.
    fn settle_animation_notices(&mut self, _: &Persistent<dom::EventTargetImpl>) {}

    fn settle_promises(&mut self, _: &[u64], _: Option<dom_api::ApiError>) {}
}

/// wasmtime as the DOM's engine.
pub struct WasmEngine {
    next_page_id: u64,
    next_frame_id: u64,
    pages: Vec<WasmPage>,
    // Roots and layouts before `dom`: their held `NodeRoot`s and
    // `FrameLayout`s drop before the DOM's GC heap.
    roots: Vec<WasmRoot>,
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
            next_page_id: 0,
            next_frame_id: 0,
            pages: Vec::new(),
            roots: Vec::new(),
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

    fn root(&self, frame: FrameId) -> Option<&WasmRoot> {
        self.roots.iter().find(|r| r.id == frame)
    }

    fn root_mut(&mut self, frame: FrameId) -> Option<&mut WasmRoot> {
        self.roots.iter_mut().find(|r| r.id == frame)
    }

    fn root_document(&self, frame: FrameId) -> Option<NodeRoot> {
        self.root(frame).and_then(|r| r.document.clone())
    }

    fn page(&self, page: PageId) -> Option<&WasmPage> {
        self.pages.iter().find(|p| p.id == page)
    }

    fn page_mut(&mut self, page: PageId) -> Option<&mut WasmPage> {
        self.pages.iter_mut().find(|p| p.id == page)
    }

    /// The DOM's side of a call of `dom_api`'s.
    fn host(&mut self) -> Host<'_> {
        Host {
            dom: &mut self.dom,
            layouts: &mut self.layouts,
            roots: &mut self.roots,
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
        let root_data = self.root_mut(root)?;
        let document = root_data.document.clone()?;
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

    /// Drops the script stores belonging to local root `root` while the DOM is
    /// lent, leaving other local roots' stores intact.
    fn drop_scripts_for(&mut self, root: FrameId) {
        let Self {
            wasm,
            dom,
            set,
            scripts,
            ..
        } = self;
        let Some(set) = set.as_mut() else {
            return;
        };
        if !scripts.iter().any(|s| s.root == root) {
            return;
        }
        wasm.lend(dom, || {
            let mut i = 0;
            while i < scripts.len() {
                if scripts[i].root == root {
                    let removed = scripts.remove(i);
                    let _ = set.remove(removed.index);
                } else {
                    i = i.saturating_add(1);
                }
            }
        });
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
            set,
            scripts,
            ..
        } = self;
        let (Some(set), Some(script)) = (set.as_mut(), scripts.get_mut(at)) else {
            return;
        };
        let index = script.index;
        let ran = wasm.lend_page(dom, layouts, || {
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

    /// `script`'s store made and instantiated for `root`, and its `start`
    /// called with `document`.
    fn start_script(
        &mut self,
        root: FrameId,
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
            root,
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
        // The roots and layouts before the DOM's GC heap.
        self.roots.clear();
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
        let id = PageId(self.next_page_id);
        self.next_page_id = self.next_page_id.checked_add(1).expect("2^64 pages");
        self.pages.push(WasmPage {
            id,
            focused: false,
            hidden: false,
        });
        id
    }

    fn close_page(&mut self, page: PageId) {
        let roots: Vec<FrameId> = self
            .roots
            .iter()
            .filter(|r| r.page == page)
            .map(|r| r.id)
            .collect();
        for root in roots {
            let _ = self.destroy_local_root(root);
        }
        self.pages.retain(|p| p.id != page);
        self.dom().read(|cx| cx.remove_page_session_history(page.0));
    }

    fn create_local_root(
        &mut self,
        page: PageId,
        local_token: LocalFrameToken,
        devtools_token: DevToolsFrameToken,
    ) -> FrameId {
        let id = FrameId(self.next_frame_id);
        self.next_frame_id = self.next_frame_id.checked_add(1).expect("2^64 frames");
        self.roots.push(WasmRoot {
            id,
            page,
            local_token,
            devtools_token,
            document: None,
            document_id: None,
            loader: None,
            navigation: None,
            event_handler: dom_api::EventHandler::default(),
            rendering_documents: None,
            load_sink: None,
            frame_client: None,
        });
        id
    }

    fn destroy_local_root(&mut self, root: FrameId) -> Option<Box<dyn FrameLayout>> {
        self.drop_scripts_for(root);
        if let Some(pos) = self.roots.iter().position(|r| r.id == root) {
            let removed = self.roots.remove(pos);
            if let Some(document) = removed.document {
                self.dom()
                    .mutate(|cx| cx.discard_document(document.get(cx.gc)));
            }
        }
        self.layouts.remove(root)
    }

    fn has_local_root(&mut self, root: FrameId) -> bool {
        self.root(root).is_some()
    }

    fn local_root_of(&mut self, frame: FrameId) -> Option<FrameId> {
        self.root(frame).map(|r| r.id)
    }

    fn page_of(&mut self, frame: FrameId) -> Option<PageId> {
        self.root(frame).map(|r| r.page)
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
        self.root(frame).map(|r| r.local_token)
    }

    fn frame_devtools_token(&mut self, frame: FrameId) -> Option<DevToolsFrameToken> {
        self.root(frame).map(|r| r.devtools_token)
    }

    fn frame_of_token(&mut self, token: LocalFrameToken) -> Option<FrameId> {
        self.roots
            .iter()
            .find(|r| r.local_token == token)
            .map(|r| r.id)
    }

    fn frame_of_document(&mut self, document: NodeId) -> Option<FrameId> {
        self.roots
            .iter()
            .find(|r| r.document_id == Some(document))
            .map(|r| r.id)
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

    fn create_window(
        &mut self,
        frame: FrameId,
        url: &str,
        time_origin: Instant,
    ) -> Option<NodeRoot> {
        let page_id = self.root(frame)?.page;
        // The document before goes, its scripts and its loading with it.
        self.drop_scripts_for(frame);
        let (page_focused, page_hidden) = self
            .page(page_id)
            .map_or((false, false), |p| (p.focused, p.hidden));
        let (document, id) = self.dom().mutate(|cx| {
            let document = cx.create_document(true);
            cx.set_document_page(document, page_id.0);
            cx.set_document_url(document, url);
            let window = cx.create_window(document);
            cx.set_window_time_origin(window, time_origin);
            // No element has the focus yet: no events.
            cx.set_page_focused(window, page_focused);
            cx.set_page_hidden(window, page_hidden);
            // The parser's: loading until it is parsed.
            cx.set_ready_state(document, dom::DocumentReadyState::Loading);
            (cx.root(document), cx.node_id(document))
        });
        let root_data = self.root_mut(frame)?;
        root_data.loader = None;
        root_data.document = Some(document.clone());
        root_data.document_id = Some(id);
        root_data.event_handler = dom_api::EventHandler::default();
        Some(document)
    }

    fn local_root_take_frame_requests(&mut self, _root: FrameId) -> Vec<dom_api::FrameRequest> {
        // Each local root's navigations are booked on it; it has no child frames.
        Vec::new()
    }

    fn navigation(&mut self, frame: dom_api::FrameId) -> Option<dom_api::NavigationRequest> {
        self.root(frame).and_then(|r| r.navigation.clone())
    }

    fn take_navigation(
        &mut self,
        frame: dom_api::FrameId,
        begin_id: Option<u64>,
    ) -> Option<dom_api::NavigationRequest> {
        self.root_mut(frame)?
            .navigation
            .take_if(|booked| begin_id.is_none_or(|id| booked.begin_id == id))
    }

    fn document_loader(&mut self, frame: FrameId) -> Option<&mut dom_api::DocumentLoader> {
        self.root_mut(frame)?.loader.as_deref_mut()
    }

    fn set_document_loader(&mut self, frame: FrameId, loader: dom_api::DocumentLoader) {
        if let Some(root) = self.root_mut(frame) {
            root.loader = Some(Box::new(loader));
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
        let document = self.root_document(frame)?;
        let unloaded = dom_api::unload_document(&mut self.host(), &document);
        self.perform_microtask_checkpoint();
        unloaded
    }

    fn fire_event(&mut self, target: &NodeRoot, event_type: dom::NameId) {
        let target = dom::TargetRoot::Node(target.clone());
        dom_api::fire_event(&mut self.host(), &target, event_type, false, false);
        self.perform_microtask_checkpoint();
    }

    fn fire_scroll_event(&mut self, target: NodeId) {
        let Some((target, document)) = self.dom().read(|cx| {
            let node = cx
                .node_by_id(target)
                .filter(|&node| cx.is_connected(node))?;
            Some((cx.root(node), cx.kind(node) == dom::NodeKind::Document))
        }) else {
            return;
        };
        dom_api::fire_event(
            &mut self.host(),
            &dom::TargetRoot::Node(target),
            dom::names::event::SCROLL,
            document,
            false,
        );
        self.perform_microtask_checkpoint();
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
            dom_api::KeyResult::AdvanceIntoRemote { .. } => dom_api::EngineKeyResult::Done,
            dom_api::KeyResult::UnconsumedScroll { key, shift } => {
                dom_api::EngineKeyResult::UnconsumedScroll { key, shift }
            }
        }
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
            dom_api::AdvanceFocusFrom::Child(_) => dom_api::AdvanceOutcome::Exited,
        };
        self.perform_microtask_checkpoint();
        match outcome {
            dom_api::AdvanceOutcome::Landed => dom_api::AdvanceFocusResult::Landed,
            dom_api::AdvanceOutcome::RemoteFrame(_) | dom_api::AdvanceOutcome::Exited => {
                dom_api::AdvanceFocusResult::Exited
            }
        }
    }

    fn local_root_set_focused_frame(&mut self, root: FrameId, target: dom_api::FocusedFrameTarget) {
        let Some((local_token, document)) = self
            .root(root)
            .and_then(|r| Some((r.local_token, r.document.clone()?)))
        else {
            return;
        };
        if target == dom_api::FocusedFrameTarget::Local(local_token) {
            dom_api::set_focused_frame_local(&mut self.host(), &document, &document);
        } else {
            dom_api::set_focused_frame_elsewhere(&mut self.host(), &document);
        }
        self.perform_microtask_checkpoint();
    }

    fn local_root_init_focused_frame(
        &mut self,
        root: FrameId,
        target: dom_api::FocusedFrameTarget,
    ) {
        let Some((local_token, document)) = self
            .root(root)
            .and_then(|r| Some((r.local_token, r.document.clone()?)))
        else {
            return;
        };
        self.dom().mutate(|cx| {
            let doc = document.get(cx.gc);
            if target == dom_api::FocusedFrameTarget::Local(local_token) {
                dom_api::init_focused_frame_local(cx, doc, doc);
            } else {
                dom_api::init_focused_frame_elsewhere(cx, doc);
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
        let Some(document) = self.root_document(root) else {
            return false;
        };
        self.dom()
            .read(|cx| cx.animations_want_frames(document.get(cx.gc)))
    }

    fn local_root_frames_in_tree_order(&mut self, root: FrameId) -> Vec<FrameId> {
        self.root_document(root).into_iter().map(|_| root).collect()
    }

    fn all_frames(&mut self) -> Vec<FrameId> {
        self.roots
            .iter()
            .filter(|r| r.document.is_some())
            .map(|r| r.id)
            .collect()
    }

    fn local_root_frames(&mut self, root: FrameId) -> Vec<FrameId> {
        self.local_root_frames_in_tree_order(root)
    }

    fn local_root_documents_in_tree_order(&mut self, root: FrameId) -> Vec<NodeId> {
        if let Some(documents) = self.root(root).and_then(|r| r.rendering_documents.as_ref()) {
            return documents.clone();
        }
        let Some(document) = self.root_document(root) else {
            return Vec::new();
        };
        self.dom().read(|cx| vec![cx.node_id(document.get(cx.gc))])
    }

    fn local_root_begin_rendering_update(&mut self, root: FrameId) {
        if let Some(r) = self.root_mut(root) {
            r.rendering_documents = None;
        }
        let docs = self.local_root_documents_in_tree_order(root);
        if let Some(r) = self.root_mut(root) {
            r.rendering_documents = Some(docs);
        }
    }

    fn local_root_end_rendering_update(&mut self, root: FrameId) {
        if let Some(r) = self.root_mut(root) {
            r.rendering_documents = None;
        }
    }

    fn local_root_run_animation_frames(&mut self, _root: FrameId, _: Instant) {}

    fn set_page_focused(&mut self, page: PageId, focused: bool) {
        if let Some(p) = self.page_mut(page) {
            p.focused = focused;
        }
        let roots: Vec<FrameId> = self
            .roots
            .iter()
            .filter(|r| r.page == page)
            .map(|r| r.id)
            .collect();
        for root in roots {
            if let Some(window) = self.window_of(root) {
                dom_api::set_page_focused(&mut self.host(), &window, focused);
                self.perform_microtask_checkpoint();
            }
        }
    }

    fn set_page_visible(&mut self, page: PageId, visible: bool) {
        if let Some(p) = self.page_mut(page) {
            p.hidden = !visible;
        }
        let roots: Vec<FrameId> = self
            .roots
            .iter()
            .filter(|r| r.page == page)
            .map(|r| r.id)
            .collect();
        for root in roots {
            if let Some(document) = self.root_document(root) {
                dom_api::set_page_visible(&mut self.host(), &document, visible);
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
        let Some(document) = self.root_document(root) else {
            return;
        };
        dom_api::focus_fixup(&mut self.host(), &document);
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
        self.dom()
            .read(|cx| cx.set_session_history_of(page.0, history));
    }

    fn traverse_within_document(
        &mut self,
        frame: FrameId,
        url: &str,
        state: Option<Vec<u8>>,
        manual_scroll_restoration: bool,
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
            committed,
        );
        self.perform_microtask_checkpoint();
        traversed
    }

    fn restore_history(
        &mut self,
        frame: FrameId,
        state: Option<Vec<u8>>,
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
        let docs: Vec<NodeRoot> = self
            .roots
            .iter()
            .filter_map(|r| r.document.clone())
            .collect();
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
        let ids: Vec<FrameId> = self.roots.iter().map(|r| r.id).collect();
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
        let docs: Vec<NodeRoot> = self
            .roots
            .iter()
            .filter_map(|r| r.document.clone())
            .collect();
        self.dom().read(|cx| {
            let by = cx.dom_now() - ms;
            docs.iter().any(|document| {
                cx.window_of(document.get(cx.gc))
                    .is_some_and(|window| cx.has_task_due_by(cx.window_context(window), by))
            })
        })
    }

    fn port_messages_arrived(&mut self) {
        let docs: Vec<NodeRoot> = self
            .roots
            .iter()
            .filter_map(|r| r.document.clone())
            .collect();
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

    // What `isInputPending` asks: script's.
    fn local_root_set_input_monitor(&mut self, _: FrameId, _: Box<dyn dom_api::InputMonitor>) {}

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
    fn run_platform_tasks(&mut self) -> bool {
        false
    }

    /// Nothing stops a wasm script midway: the store has no epoch
    /// interruption. One that never returns is left as machopo ends.
    fn terminator(&mut self) -> Box<dyn Fn() + Send> {
        Box::new(|| {})
    }

    fn set_console_sink(&mut self, sink: ConsoleSink) {
        self.console = Some(sink);
    }

    // A guest starts no load of its own; its document's images load.
    fn local_root_set_load_sink(&mut self, root: FrameId, sink: Box<dyn dom_api::LoadSink>) {
        if let Some(r) = self.root_mut(root) {
            r.load_sink = Some(sink);
        }
    }

    fn local_root_send_image_fetches(&mut self, root: FrameId) {
        let Some(r) = self.root_mut(root) else {
            return;
        };
        let Some(mut sink) = r.load_sink.take() else {
            return;
        };
        let token = Some(r.devtools_token.to_string());
        let document = r.document.clone();
        let doc_id = r.document_id;
        let other_docs: Vec<NodeId> = self
            .roots
            .iter()
            .filter(|other| other.id != root)
            .filter_map(|other| other.document_id)
            .collect();
        dom_api::send_image_fetches_for(
            self.dom(),
            sink.as_mut(),
            |doc| doc_id == Some(doc) || !other_docs.contains(&doc),
            &|_| (root, token.clone(), document.clone()),
        );
        if let Some(r) = self.root_mut(root) {
            r.load_sink = Some(sink);
        }
    }

    fn local_root_send_script_fetches(&mut self, root: FrameId) {
        let Some(r) = self.root_mut(root) else {
            return;
        };
        let Some(mut sink) = r.load_sink.take() else {
            return;
        };
        let token = Some(r.devtools_token.to_string());
        let document = r.document.clone();
        let doc_id = r.document_id;
        let other_docs: Vec<NodeId> = self
            .roots
            .iter()
            .filter(|other| other.id != root)
            .filter_map(|other| other.document_id)
            .collect();
        dom_api::send_script_fetches_for(
            self.dom(),
            sink.as_mut(),
            |doc| doc_id == Some(doc) || !other_docs.contains(&doc),
            &|_| Some((root, token.clone(), document.clone())),
        );
        if let Some(r) = self.root_mut(root) {
            r.load_sink = Some(sink);
        }
    }

    fn local_root_send_sheet_fetches(&mut self, root: FrameId) {
        let Some(r) = self.root_mut(root) else {
            return;
        };
        let Some(document) = r.document.clone() else {
            return;
        };
        let Some(mut sink) = r.load_sink.take() else {
            return;
        };
        let token = Some(r.devtools_token.to_string());
        if let Some(dom) = self.dom.as_mut() {
            dom_api::send_sheet_fetches(
                dom,
                self.layouts.get_mut(root),
                sink.as_mut(),
                root,
                token,
                &document,
            );
        }
        if let Some(r) = self.root_mut(root) {
            r.load_sink = Some(sink);
        }
    }

    fn tell_lifecycle(&mut self, frame: FrameId, event: dom_api::DocumentLifecycle) {
        if self.root(frame).is_none() {
            return;
        }
        self.local_root_tell_title(frame);
        let Self { dom, roots, .. } = self;
        let Some(dom) = dom.as_ref() else {
            return;
        };
        let Some(r) = roots.iter_mut().find(|r| r.id == frame) else {
            return;
        };
        if let (Some(document), Some(client)) = (r.document.as_ref(), r.frame_client.as_mut()) {
            let (id, loader) = dom.read(|cx| {
                let document = document.get(cx.gc);
                (cx.node_id(document), cx.document_loader(document))
            });
            client.document_lifecycle(r.devtools_token, true, id, loader, event);
        }
    }

    fn local_root_tell_title(&mut self, root: FrameId) {
        let Self { dom, roots, .. } = self;
        let Some(dom) = dom.as_ref() else {
            return;
        };
        let Some(r) = roots.iter_mut().find(|r| r.id == root) else {
            return;
        };
        if let (Some(loader), Some(client)) = (r.loader.as_deref_mut(), r.frame_client.as_mut()) {
            dom_api::document_loader::tell_title(dom, loader, client.as_mut());
        }
    }

    fn take_harness_results(&mut self) -> Option<String> {
        None
    }

    fn set_idle(&mut self, _: bool) {}

    fn local_root_set_frame_client(
        &mut self,
        root: FrameId,
        client: Box<dyn dom_api::FrameClient>,
    ) {
        if let Some(r) = self.root_mut(root) {
            r.frame_client = Some(client);
        }
    }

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
