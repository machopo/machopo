//! wasmtime as a page's script engine (`dom_api::ScriptEngine`): a document
//! whose scripts are wasm components. The engine owns the page's DOM and
//! lends it to the guests for each turn of theirs (`WasmDom::lend`); each
//! script is a store, whose `start` gets the page's document, and whose
//! listeners the DOM's dispatch calls through its `handle-event`. There is
//! no JS: no realm, no timer or observer of script's, no inspector, so the
//! calls for those do nothing, and the DOM's own work (the default actions
//! of input, focus, the lifecycle's events, the tasks of elements) runs
//! through `dom_api` as it does under V8.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::typed::ScriptHost;
use dom_api::{
    ApiCx, ConsoleMessage, ConsoleSink, DevToolsInterrupter, DevToolsObjects, DevToolsPage,
    DevToolsQueue, DevToolsSend, DocumentReadiness, EngineSettings, FrameId, FrameLayout,
    LayoutCell, ScriptEngine, WasmScript,
};
use elise::Persistent;
use wasmtime::component::{Component, Linker};
use wasmtime::{AsContextMut, Config, Engine, Store, StoreSet};
use wasmtime_wasi::{WasiCtxView, WasiView};

use crate::{GuestClock, GuestClockView, Output, WasmDom, WasmStore, WasmWasi, poll_until_idle};

/// The page's one frame: a wasm document has no child frames.
const TOP: FrameId = FrameId(0);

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

/// wasmtime's engine and the guests' imports: a page's engine's own,
/// made with its first script (a renderer shares nothing with another).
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

/// A script's store in the set, and when it next has something to do.
struct Script {
    index: usize,
    /// The store's number in the DOM, which its listeners' callbacks carry.
    number: u32,
    url: String,
    /// The earliest deadline its guest waits for, as it was after its last
    /// turn (the clock is in the store, reached only in a turn).
    deadline: Option<u64>,
}

/// What the DOM's work calls script for, in a wasm document: the guests'
/// listeners (a guest can't add a timer or an observer, so each of those
/// is a call of nothing). The operations are the engine's DOM's.
struct Host<'a> {
    /// The engine's DOM: lent to a guest for each listener of its.
    dom: &'a mut Option<Dom>,
    layout: &'a LayoutCell,
    /// The window's document's number, and its frame's navigation on its
    /// way (`ScriptEngine::navigation`).
    top: Option<NodeId>,
    navigation: &'a mut Option<dom_api::NavigationRequest>,
    /// The host's client, told of a navigation as it is asked, and the
    /// window's token (the browser's) to name the frame by.
    frame_client: &'a mut Option<Box<dyn dom_api::FrameClient>>,
    main_token: Option<dom_api::LocalFrameToken>,
    main_devtools_token: Option<dom_api::DevToolsFrameToken>,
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
        let layout = self.layout;
        self.dom()
            .read(|cx| f(&ApiCx::with_layout_cell(cx, layout)))
    }

    /// The window's document's (its title told after the task, by the
    /// host: the engine keeps it, not this guest's host).
    fn tell_lifecycle(&mut self, document: &dom::NodeRoot, event: dom_api::DocumentLifecycle) {
        let Some(token) = self.main_devtools_token else {
            return;
        };
        let (id, loader) = self.dom().read(|cx| {
            let document = document.get(cx.gc);
            (cx.node_id(document), cx.document_loader(document))
        });
        if self.top == Some(id)
            && let Some(client) = self.frame_client.as_mut()
        {
            client.document_lifecycle(token, true, id, loader, event);
        }
    }

    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        let layout = self.layout;
        self.dom()
            .mutate(|cx| f(&ApiCx::with_layout_cell(cx, layout)))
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
        if self.top != Some(id) {
            return;
        }
        // The one frame: whatever asked is in it.
        let asked = dom_api::NavigationAsked {
            frame: self.main_token,
            initiator: self.main_token,
            top: true,
            document,
            navigation: &navigation,
            has_user_activation,
        };
        let dom = self.dom.as_ref().expect("the DOM, outside a guest's turn");
        let begin_id = self
            .frame_client
            .as_mut()
            .and_then(|client| client.navigate(&asked, dom));
        // Booked on the frame as it went (one to another document, a reload).
        if let Some(begin_id) = begin_id {
            let url = match &navigation {
                dom::FrameNavigation::To { url, .. } => Some(url.as_str()),
                _ => None,
            };
            *self.navigation = Some(dom.read(|cx| {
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
        let called = self.wasm.lend_page(self.dom, self.layout, || {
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
    page_focused: bool,
    page_hidden: bool,
    /// The documents of the rendering update that runs, in tree order.
    rendering_documents: Option<Vec<NodeId>>,
    layout: Box<LayoutCell>,
    console: Option<ConsoleSink>,
    /// What sends the images its document asks for (`send_image_fetches`),
    /// the host's, and the top-level frame's token, once the browser told
    /// it, for DevTools to name them by.
    load_sink: Option<Box<dyn dom_api::LoadSink>>,
    main_token: Option<dom_api::LocalFrameToken>,
    main_devtools_token: Option<dom_api::DevToolsFrameToken>,
    /// The host's, told of the window's navigations as they are asked
    /// (`ScriptEngine::set_frame_client`): the engine makes no child
    /// frames.
    frame_client: Option<Box<dyn dom_api::FrameClient>>,
    /// The lines the guests wrote since the last turn: their sink is the
    /// stores' (`Send`), the console's isn't.
    output: Arc<Mutex<Vec<(Output, String)>>>,
    clock: Clock,
    /// The document's scripts' stores, in the set.
    scripts: Vec<Script>,
    /// Made with the first script, and dropped, as each store is, while
    /// the DOM is lent.
    set: Option<StoreSet<Data>>,
    /// Made with the first script; after the stores, which are its.
    runtime: Option<Runtime>,
    /// The thread's place for the DOM while a guest runs, and the stores'
    /// tables: before the DOM, whose heap's roots they are.
    wasm: WasmDom,
    /// The page's DOM: here but in a turn of the guests.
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
            document: None,
            document_id: None,
            loader: None,
            navigation: None,
            event_handler: dom_api::EventHandler::default(),
            page_focused: false,
            page_hidden: false,
            rendering_documents: None,
            layout: Box::new(std::cell::Cell::new(None)),
            console: None,
            load_sink: None,
            main_token: None,
            main_devtools_token: None,
            frame_client: None,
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

    /// The DOM's side of a call of `dom_api`'s, and the window's document.
    fn host(&mut self) -> Host<'_> {
        self.host_and_input().0
    }

    /// `host`, with the window's mouse state and its document: what the
    /// input's handling takes beside it.
    fn host_and_input(&mut self) -> (Host<'_>, &mut dom_api::EventHandler, Option<&NodeRoot>) {
        let host = Host {
            dom: &mut self.dom,
            layout: &self.layout,
            top: self.document_id,
            navigation: &mut self.navigation,
            frame_client: &mut self.frame_client,
            main_token: self.main_token,
            main_devtools_token: self.main_devtools_token,
            wasm: &self.wasm,
            set: &mut self.set,
            scripts: &mut self.scripts,
            console: &self.console,
        };
        (host, &mut self.event_handler, self.document.as_ref())
    }

    fn window(&mut self) -> Option<Persistent<Window>> {
        let document = self.document.clone()?;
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

    /// The stores gone (the document is: a navigation, or the engine),
    /// while the DOM is lent.
    fn drop_scripts(&mut self) {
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
            layout,
            set,
            scripts,
            ..
        } = self;
        let (Some(set), Some(script)) = (set.as_mut(), scripts.get_mut(at)) else {
            return;
        };
        let index = script.index;
        let ran = wasm.lend_page(dom, layout, || {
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

    /// `script`'s store made and instantiated, and its `start` called with
    /// `document`.
    fn start_script(&mut self, runtime: &Runtime, document: &NodeRoot, script: &WasmScript<'_>) {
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
        self.drop_scripts();
        // The roots of the heap before it.
        self.document = None;
        self.event_handler = dom_api::EventHandler::default();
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

    fn set_layout(&mut self, layout: Box<dyn FrameLayout>) {
        self.layout.set(Some(layout));
    }

    fn dom_and_layout(&mut self) -> (&mut Dom, Option<&mut dyn FrameLayout>) {
        (
            self.dom.as_mut().expect("the DOM, outside a guest's turn"),
            self.layout.get_mut().as_deref_mut(),
        )
    }

    fn take_layout(&mut self) -> Option<Box<dyn FrameLayout>> {
        self.layout.take()
    }

    fn top_frame(&self) -> FrameId {
        TOP
    }

    fn frame_of_document(&mut self, document: NodeId) -> Option<FrameId> {
        (self.document_id == Some(document)).then_some(TOP)
    }

    fn set_navigation_timing(&mut self, frame: FrameId, timing: dom::NavigationTiming) {
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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
        if frame != TOP {
            return None;
        }
        // The document before goes, its scripts and its loading with it.
        self.drop_scripts();
        self.loader = None;
        let (page_focused, page_hidden) = (self.page_focused, self.page_hidden);
        let document = self.dom().mutate(|cx| {
            let document = cx.create_document(true);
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
        let (document, id) = document;
        self.document = Some(document.clone());
        self.document_id = Some(id);
        self.event_handler = dom_api::EventHandler::default();
        Some(document)
    }

    fn take_frame_requests(&mut self) -> Vec<dom_api::FrameRequest> {
        // The one frame's navigations are booked on it; it has no others.
        Vec::new()
    }

    fn navigation(&mut self, frame: dom_api::FrameId) -> Option<dom_api::NavigationRequest> {
        self.navigation.clone().filter(|_| frame == TOP)
    }

    fn take_navigation(
        &mut self,
        frame: dom_api::FrameId,
        begin_id: Option<u64>,
    ) -> Option<dom_api::NavigationRequest> {
        if frame != TOP {
            return None;
        }
        self.navigation
            .take_if(|booked| begin_id.is_none_or(|id| booked.begin_id == id))
    }

    fn document_loader(&mut self, frame: FrameId) -> Option<&mut dom_api::DocumentLoader> {
        if frame != TOP {
            return None;
        }
        self.loader.as_deref_mut()
    }

    fn set_document_loader(&mut self, frame: FrameId, loader: dom_api::DocumentLoader) {
        if frame == TOP {
            self.loader = Some(Box::new(loader));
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
            return;
        };
        // Out of `self` while its turn borrows it; back after.
        let runtime = match self.runtime.take().map_or_else(Runtime::new, Ok) {
            Ok(runtime) => runtime,
            Err(error) => return self.report(script.url, format!("{error:?}"), true),
        };
        self.start_script(&runtime, &document, script);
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
            return;
        };
        dom_api::document_ready(&mut self.host(), &document, readiness);
        self.perform_microtask_checkpoint();
    }

    fn unload_document(&mut self, frame: FrameId) -> Option<(Instant, Instant)> {
        let document = self.document.clone().filter(|_| frame == TOP)?;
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

    fn handle_mouse(&mut self, input: &dom_api::MouseInput) -> dom_api::CursorKeyword {
        let (mut host, event_handler, document) = self.host_and_input();
        let Some(document) = document else {
            return dom_api::CursorKeyword::Default;
        };
        let cursor = event_handler.handle_mouse(&mut host, document, input);
        self.perform_microtask_checkpoint();
        cursor
    }

    fn recompute_under_mouse(&mut self) -> Option<dom_api::CursorKeyword> {
        let (mut host, event_handler, document) = self.host_and_input();
        let document = document?;
        let cursor = event_handler.recompute_under_mouse(&mut host, document);
        self.perform_microtask_checkpoint();
        cursor
    }

    fn handle_wheel(&mut self, input: &dom_api::WheelInput) -> bool {
        let (mut host, event_handler, document) = self.host_and_input();
        let Some(document) = document else {
            return true;
        };
        let not_canceled = event_handler.handle_wheel(&mut host, document, input);
        self.perform_microtask_checkpoint();
        not_canceled
    }

    fn handle_key(&mut self, input: &dom_api::KeyInput) -> dom_api::KeyResult {
        let (mut host, event_handler, document) = self.host_and_input();
        let Some(document) = document else {
            return dom_api::KeyResult::Done;
        };
        let result = event_handler.handle_key(&mut host, document, input);
        self.perform_microtask_checkpoint();
        result
    }

    fn set_initial_focus(&mut self, reverse: bool) {
        let Some(document) = self.document.clone() else {
            return;
        };
        dom_api::set_initial_focus(&mut self.host(), &document, reverse);
        self.perform_microtask_checkpoint();
    }

    fn popup_menu_closed(&mut self, select: NodeId, result: dom_api::PopupResult) {
        if self.document.is_none() {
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
    fn has_animation_frames(&mut self) -> bool {
        false
    }

    fn animations_want_frames(&mut self) -> bool {
        let Some(document) = self.document.clone() else {
            return false;
        };
        self.dom()
            .read(|cx| cx.animations_want_frames(document.get(cx.gc)))
    }

    fn frames_in_tree_order(&mut self) -> Vec<FrameId> {
        self.document.iter().map(|_| TOP).collect()
    }

    fn frames(&mut self) -> Vec<FrameId> {
        self.frames_in_tree_order()
    }

    fn documents_in_tree_order(&mut self) -> Vec<NodeId> {
        if let Some(documents) = &self.rendering_documents {
            return documents.clone();
        }
        let Some(document) = self.document.clone() else {
            return Vec::new();
        };
        self.dom().read(|cx| vec![cx.node_id(document.get(cx.gc))])
    }

    fn begin_rendering_update(&mut self) {
        self.rendering_documents = None;
        self.rendering_documents = Some(self.documents_in_tree_order());
    }

    fn end_rendering_update(&mut self) {
        self.rendering_documents = None;
    }

    fn run_animation_frames(&mut self, _: Instant) {}

    fn set_page_focused(&mut self, focused: bool) {
        self.page_focused = focused;
        let Some(window) = self.window() else {
            return;
        };
        dom_api::set_page_focused(&mut self.host(), &window, focused);
        self.perform_microtask_checkpoint();
    }

    fn set_page_visible(&mut self, visible: bool) {
        self.page_hidden = !visible;
        let Some(document) = self.document.clone() else {
            return;
        };
        dom_api::set_page_visible(&mut self.host(), &document, visible);
        self.perform_microtask_checkpoint();
    }

    fn webdriver_query(
        &mut self,
        frame: FrameId,
        query: &dom_api::WebDriverQuery<'_>,
    ) -> Result<dom_api::WebDriverAnswer, dom_api::WebDriverQueryError> {
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
            return Err(dom_api::WebDriverQueryError::NotShown);
        };
        let Self { dom, layout, .. } = self;
        let dom = dom.as_mut().expect("the DOM, outside a guest's turn");
        dom.mutate(|cx| {
            dom_api::webdriver_answer(
                &ApiCx::with_layout_cell(cx, layout),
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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

    fn flush_autofocus_candidates(&mut self) {
        let Some(document) = self.document.clone() else {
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

    fn run_focus_fixup(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        dom_api::focus_fixup(&mut self.host(), &document);
        self.perform_microtask_checkpoint();
    }

    fn react_to_environment_changes(&mut self, frame: FrameId) {
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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

    fn set_session_history(&mut self, history: dom::SessionHistory) {
        self.dom().read(|cx| cx.set_session_history(history));
    }

    fn traverse_within_document(
        &mut self,
        frame: FrameId,
        url: &str,
        state: Option<Vec<u8>>,
        manual_scroll_restoration: bool,
        committed: &mut dyn FnMut(),
    ) -> bool {
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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
        let Some(document) = self.document.clone().filter(|_| frame == TOP) else {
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

    /// The window's next task of the DOM's own, or the earliest deadline a
    /// guest waits for, whichever is first.
    fn until_next_timer(&mut self) -> Option<Duration> {
        let now = (self.clock)();
        let guests = self
            .scripts
            .iter()
            .filter_map(|script| script.deadline)
            .min()
            .map(|deadline| Duration::from_nanos(deadline.saturating_sub(now)));
        let document = self.document.clone()?;
        let own = self.dom().read(|cx| {
            dom_api::until_next_due(
                cx,
                dom::GlobalRef::Window(cx.window_of(document.get(cx.gc))?),
            )
        });
        match (guests, own) {
            (Some(guests), Some(own)) => Some(guests.min(own)),
            (guests, own) => guests.or(own),
        }
    }

    fn run_dom_task(&mut self, number: u64) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        // The one task the token stands for, wherever it is in its queue,
        // taken by its number: the scheduler said it is due.
        let found = self.dom().read(|cx| {
            let window = window.get(cx.gc);
            let queue = cx.task_numbered(cx.window_context(window), number)?;
            Some((queue, cx.now_since(Some(window))))
        });
        let Some((queue, now)) = found else {
            return false;
        };
        dom_api::run_task(
            &mut self.host(),
            &dom::GlobalRoot::Window(window),
            queue,
            now,
            number,
        )
    }

    fn has_dom_task_due_for(&mut self, ms: f64) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        self.dom().read(|cx| {
            let by = cx.dom_now() - ms;
            cx.has_task_due_by(cx.window_context(window.get(cx.gc)), by)
        })
    }

    fn port_messages_arrived(&mut self) {
        let Some(window) = self.window() else {
            return;
        };
        self.dom()
            .read(|cx| cx.port_messages_arrived(cx.window_context(window.get(cx.gc))));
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
    fn set_input_monitor(&mut self, _: Box<dyn dom_api::InputMonitor>) {}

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
    fn set_load_sink(&mut self, sink: Box<dyn dom_api::LoadSink>) {
        self.load_sink = Some(sink);
    }

    fn send_image_fetches(&mut self) {
        let Some(mut sink) = self.load_sink.take() else {
            return;
        };
        let token = self.main_devtools_token.map(|token| token.to_string());
        let document = self.document.clone();
        dom_api::send_image_fetches(self.dom(), sink.as_mut(), &|_| {
            (TOP, token.clone(), document.clone())
        });
        self.load_sink = Some(sink);
    }

    fn send_script_fetches(&mut self) {
        let Some(mut sink) = self.load_sink.take() else {
            return;
        };
        let token = self.main_devtools_token.map(|token| token.to_string());
        let document = self.document.clone();
        dom_api::send_script_fetches(self.dom(), sink.as_mut(), &|_| {
            Some((TOP, token.clone(), document.clone()))
        });
        self.load_sink = Some(sink);
    }

    fn send_sheet_fetches(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let Some(dom) = self.dom.as_mut() else {
            return;
        };
        let Some(mut sink) = self.load_sink.take() else {
            return;
        };
        let token = self.main_devtools_token.map(|token| token.to_string());
        dom_api::send_sheet_fetches(
            dom,
            self.layout.get_mut().as_deref_mut(),
            sink.as_mut(),
            TOP,
            token,
            &document,
        );
        self.load_sink = Some(sink);
    }

    fn tell_lifecycle(&mut self, frame: FrameId, event: dom_api::DocumentLifecycle) {
        if frame != TOP {
            return;
        }
        self.tell_title();
        if let (Some(dom), Some(document), Some(token), Some(client)) = (
            self.dom.as_ref(),
            self.document.as_ref(),
            self.main_devtools_token,
            self.frame_client.as_mut(),
        ) {
            let (id, loader) = dom.read(|cx| {
                let document = document.get(cx.gc);
                (cx.node_id(document), cx.document_loader(document))
            });
            client.document_lifecycle(token, true, id, loader, event);
        }
    }

    fn tell_title(&mut self) {
        if let (Some(dom), Some(loader), Some(client)) = (
            self.dom.as_ref(),
            self.loader.as_deref_mut(),
            self.frame_client.as_mut(),
        ) {
            dom_api::document_loader::tell_title(dom, loader, client.as_mut());
        }
    }

    fn take_harness_results(&mut self) -> Option<String> {
        None
    }

    fn set_idle(&mut self, _: bool) {}

    // No inspector, and no child frame: the token names nothing here.
    fn set_frame_client(&mut self, client: Box<dyn dom_api::FrameClient>) {
        self.frame_client = Some(client);
    }

    fn set_main_frame_tokens(
        &mut self,
        local: dom_api::LocalFrameToken,
        devtools: dom_api::DevToolsFrameToken,
    ) {
        self.main_token = Some(local);
        self.main_devtools_token = Some(devtools);
    }

    // No inspector: DevTools' sessions hear nothing of script here.
    fn devtools_attach(&mut self, _: String, _: DevToolsSend, _: Option<&[u8]>) {}

    fn devtools_detach(&mut self, _: &str) {}

    fn dispatch_devtools_message(&mut self, _: &str, _: &str) -> bool {
        false
    }

    fn set_devtools_queue(&mut self, _: Box<dyn DevToolsQueue>) -> DevToolsInterrupter {
        Box::new(|| {})
    }

    fn set_stacks_wanted(&mut self, _: bool, _: bool) {}

    fn devtools_page(&mut self) -> Box<dyn DevToolsPage + '_> {
        Box::new(Page {
            dom: self.dom.as_mut().expect("the DOM, outside a guest's turn"),
            layout: &mut self.layout,
            objects: NoObjects,
        })
    }
}

/// The page for DevTools' agents: its DOM and layout, and no objects of
/// script's.
struct Page<'a> {
    dom: &'a mut Dom,
    layout: &'a mut LayoutCell,
    objects: NoObjects,
}

impl DevToolsPage for Page<'_> {
    fn dom_and_layout(&mut self) -> (&mut Dom, Option<&mut dyn FrameLayout>) {
        (self.dom, self.layout.get_mut().as_deref_mut())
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
