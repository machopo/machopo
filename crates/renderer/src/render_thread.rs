use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use compositor::mojo_embedder::ChannelLayerTreeFrameSink;
use compositor::{
    CompositorHandle, CompositorReceiver, CompositorScrollDelta, DocumentId, InputDispatch,
    LayerTreeHost, LayerTreeSettings, SwapPromise, ToMainThread,
};
use dom::NavigationType;
use gfx::{PointF, RectF, SizeF};
use protocol::control_channel::BrowserSender;
use protocol::input::{InputEvent, Modifiers};
use protocol::network::{LoadResult, RedirectInfo};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{HistoryEntryParams, RendererHostMsg, RendererMsg, VisualProperties};
use protocol::viz::{BeginFrameArgs, CompositorFrameSinkSender, FrameSinkId};
use protocol::{DevToolsFrameToken, LocalFrameToken, PageToken};
use url::Url;

use layout::TextContext;

use crate::canvas_encoder::CanvasEncoder;
use crate::clock::Clock;
use crate::frame_widget::FrameWidget;
use crate::loader::BlobUrls;
use crate::navigation_timing::NavigationTiming;
use crate::pending_user_input::{Pending, PendingUserInput};
use crate::task_queue::{
    InternalTask, MainThreadScheduler, MainThreadTask, RendererReceiver, TaskQueues,
};

mod css_agent;
mod devtools;
mod document_body;
mod documents;
mod dom_agent;
mod log_agent;
mod network_agent;
mod overlay_agent;
mod page_agent;
mod render_frame;
mod webdriver;
mod webdriver_commands;

/// The pipes a renderer is born with (Chromium hands these over as mojo
/// endpoints when the `RenderProcessHost` launches the process).
pub struct RendererEndpoints {
    /// The renderer's queues: the main thread's, which the browser's
    /// messages arrive on, and the compositor thread's, which Viz's
    /// `BeginFrame`s and the browser's input do (the other ends of
    /// [`crate::channel`]).
    pub from_browser: RendererReceiver,
    pub to_browser: BrowserSender,
    /// Unbound `CompositorFrameSink` factory/channel to Viz; each local root
    /// binds its `FrameSinkId` when `CreateLocalRoot` arrives. cc submits
    /// frames directly to Viz, not through the browser, as in Chromium.
    pub viz: CompositorFrameSinkSender,
    /// Whether Viz has a GPU for the renderer's shared images (Chromium's
    /// GPU channel, which the browser establishes for the renderer): the
    /// compositor makes them by messages on `viz`. Without one, tiles'
    /// pixels go with the frames.
    pub gpu: bool,
}

/// Where a renderer's text gets the system's fonts.
pub enum SystemFontSource {
    /// From the browser, as it needs them (Chromium's `FontDataService`):
    /// what the browser says of them to begin with. The renderer opens no
    /// font file and asks the system nothing.
    Browser(protocol::font::FontNames),
    /// As the main thread finds them: where the browser doesn't serve them
    /// (a platform with no sandbox), or couldn't (no font thread).
    FindHere,
}

/// Switches the browser passes down when it launches a renderer
/// (`RenderProcessHostImpl::PropagateBrowserCommandLineToRenderer`):
/// values only, which a renderer process of its own would get on its
/// command line.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RendererFlags {
    /// Only the built-in test fonts (Ahem, and Lato for every generic
    /// family), as `content_shell` does for web tests.
    pub test_fonts: bool,
    /// As content_shell's `--run-web-tests`: tell the browser whether a
    /// loaded document waits for `reftest-wait` to go
    /// (`DidFinishLoad::reftest_wait`), and when it goes
    /// (`ReftestWaitEnded`).
    pub web_tests: bool,
    /// The compositor draws each `BeginFrame` once the main frame it
    /// started has committed (headless and web tests: every run comes out
    /// the same), rather than at once from what it has (the window: a main
    /// thread busy with script doesn't stop scrolling). cc's
    /// `LayerTreeSettings::wait_for_all_pipeline_stages_before_draw`.
    pub wait_for_all_pipeline_stages_before_draw: bool,
    /// Answer `RendererMsg::QueryElement`, for automated checks of a
    /// browser window (`machopo --remote-debugging-pipe`, the scenario tests), as
    /// `content_shell --run-web-tests` exposes `internals` only to tests.
    pub automation: bool,
    /// The browser's user agent string, which `navigator.userAgent` gives
    /// (Chromium's `mojom::Renderer::SetUserAgent`).
    pub user_agent: String,
    /// The platform's system colors, which the browser reads (Chromium's
    /// `ColorProvider`, which it sends every renderer); Blink's defaults
    /// in headless runs and web tests.
    pub system_colors: gfx::SystemColors,
    /// The compositor's raster threads (Chromium's `--num-raster-threads`,
    /// which the browser passes its renderers); `None`: the compositor's
    /// default, its own thread.
    pub num_raster_threads: Option<usize>,
    /// The bytes of tiles the compositor keeps (cc's
    /// `ManagedMemoryPolicy`, which the browser works out for the screen
    /// and the machine: a renderer in its sandbox knows neither); `None`:
    /// the compositor's default.
    pub tile_memory_limit: Option<u64>,
    /// How long the caret stays shown, and then hidden, as it blinks
    /// (Chromium's `RendererPreferences::caret_blink_interval`); `None`:
    /// it doesn't blink, as in web tests.
    pub caret_blink_interval: Option<std::time::Duration>,
    /// How long the parser parses at a time once its document has its
    /// body, and how much text it is given at a time.
    pub parser_budget: ParserBudget,
    /// How long after a main frame's document commits the page before it
    /// stays shown while the new one can't be drawn (a sheet blocks it, or
    /// its body hasn't begun): then the new one shows empty till it can.
    pub new_content_rendering_delay: std::time::Duration,
}

/// Blink's `kNewContentRenderingDelay`, which the browser's
/// `RenderWidgetHostImpl` waits before it clears the page shown.
pub const NEW_CONTENT_RENDERING_DELAY: std::time::Duration = std::time::Duration::from_secs(4);

/// How long a document's parser parses before it lets the loop's other
/// work (input, frames, timers) run, once the document has its body
/// (Blink's `HTMLDocumentParser::PumpTokenizer` budgets), and how much of
/// the document's text it is given at a time: it can only stop between
/// those slices (html5ever's tokenizer takes all it has).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ParserBudget {
    /// The budget of the parser's first `long_after` runs past their first.
    pub budget: std::time::Duration,
    /// The budget after: the rest of the page in larger runs.
    pub long_budget: std::time::Duration,
    pub long_after: u32,
    /// The most bytes of text the parser is given at a time.
    pub slice_bytes: usize,
}

impl Default for ParserBudget {
    /// Blink's on the desktop: 10 ms for the first 6 runs after the first,
    /// 500 ms after; slices of about a millisecond's parsing.
    fn default() -> Self {
        Self {
            budget: std::time::Duration::from_millis(10),
            long_budget: std::time::Duration::from_millis(500),
            long_after: 6,
            slice_bytes: 16 * 1024,
        }
    }
}

impl ParserBudget {
    /// One that lets other work run after each slice of `slice_bytes`, as
    /// tests want: what they see doesn't depend on the machine's speed
    /// (Blink's `HTMLParserYieldAndDelayOftenForTesting`).
    pub fn yield_every_slice(slice_bytes: usize) -> Self {
        Self {
            budget: std::time::Duration::ZERO,
            long_budget: std::time::Duration::ZERO,
            long_after: 0,
            slice_bytes,
        }
    }

    /// The budget of a run after the parser let other work run `yielded`
    /// times.
    pub(crate) fn of_run(&self, yielded: u32) -> std::time::Duration {
        if yielded <= self.long_after {
            self.budget
        } else {
            self.long_budget
        }
    }
}

/// Makes the script engine, on the renderer's main thread (an engine
/// isn't `Send`), at the first document. The renderer names no engine:
/// whoever starts it picks one, such as `dom_js::V8Engine`; a
/// renderer process of its own would have its `main` pick it, as
/// Chromium's picks its `ContentRendererClient`.
#[derive(Clone, Copy)]
pub struct ScriptEngineFactory {
    pub engine: fn(dom_api::EngineSettings) -> Box<dyn dom_api::ScriptEngine>,
    /// The engine of a document that declares its scripts wasm
    /// (`<meta name="script" content="wasm">`), such as
    /// `dom_wasm::WasmEngine`; with none, such a document is as any other
    /// (its wasm scripts don't run).
    pub wasm_engine: Option<fn(dom_api::EngineSettings) -> Box<dyn dom_api::ScriptEngine>>,
    /// A dedicated worker's engine (`dom_api::WorkerEngine`), made on the
    /// worker's thread, such as `dom_js::V8WorkerEngine`; with none,
    /// `new Worker()` makes one that never runs (an `error` at it).
    pub worker_engine: Option<fn(dom_api::EngineSettings) -> Box<dyn dom_api::WorkerEngine>>,
}

/// What stops the script a renderer's main thread runs, from another
/// thread: for a renderer whose main thread is a thread of the browser's
/// process (`--single-process`, headless), which can't be killed as
/// machopo ends while its page's script runs on (V8's
/// `TerminateExecution`, as `Worker.terminate()` stops a worker's script,
/// Blink's `WorkerThread::EnsureScriptExecutionTerminates`). It stops the
/// engine's of the moment: the main thread puts each engine's in as it
/// makes the engine (a page whose scripts are wasm has another). Shared by
/// the two threads, so a lock, taken only then and as machopo ends.
#[derive(Clone, Default)]
pub struct MainThreadTerminator(Arc<Mutex<Option<Terminate>>>);

/// What an engine gives to stop its script (`ScriptEngine::terminator`).
type Terminate = Box<dyn Fn() + Send>;

impl MainThreadTerminator {
    /// Stops the script running now, if any; script after it is stopped
    /// too until its stack has unwound.
    pub fn terminate(&self) {
        if let Some(terminate) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            terminate();
        }
    }

    fn set(&self, terminate: Terminate) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(terminate);
    }
}

/// Spawns the renderer's main thread (`CrRendererMain`), which creates the
/// compositor thread (`Compositor`) when `CreateLocalRoot` arrives and stops
/// it when it exits. The handle is the main thread's.
///
/// `system_fonts`: where the text gets the system's fonts (none of it with
/// `flags.test_fonts`).
pub fn spawn_renderer_main_thread(
    endpoints: RendererEndpoints,
    flags: RendererFlags,
    script_engine: ScriptEngineFactory,
    terminator: Option<MainThreadTerminator>,
    system_fonts: SystemFontSource,
) -> std::io::Result<JoinHandle<()>> {
    let RendererEndpoints {
        from_browser,
        to_browser,
        viz,
        gpu,
    } = endpoints;
    let RendererReceiver {
        scheduler,
        compositor,
    } = from_browser;
    std::thread::Builder::new()
        .name("CrRendererMain".into())
        // As a renderer's main thread has on Linux (8 MiB, Chrome's): style,
        // layout and paint recurse once a level of the tree, and a page
        // may nest elements (or shadow trees) a thousand deep; Rust's
        // default of 2 MiB overflows there.
        .stack_size(8 << 20)
        .spawn(move || {
            let mut thread = RenderThread::new(
                to_browser,
                viz,
                gpu,
                scheduler.clone(),
                compositor,
                flags,
                script_engine,
                terminator,
                system_fonts,
            );
            thread.run();
            // Nothing is posted to the main thread from now on.
            scheduler.close();
            // Drop local roots, pages, and V8/DOM state (sending
            // `CompositorTask::Shutdown` per local root), then exit and join
            // the compositor thread. The browser hears we are gone when the
            // last sender of the channel to it (ours, or the compositor's in
            // a swap promise) is dropped.
            let compositor_handle = thread.thread.compositor_handle.take();
            drop(thread);
            if let Some(compositor_handle) = compositor_handle {
                compositor_handle.shutdown();
            }
        })
}

/// Settings for `LayerTreeHost::new_threaded`, held until `CreateLocalRoot`
/// creates the widget and spawns the compositor thread.
#[derive(Clone, Copy)]
struct CompositorFlags {
    wait_for_all_pipeline_stages_before_draw: bool,
    num_raster_threads: Option<usize>,
    tile_memory_limit: Option<u64>,
}

/// The session history's new entries the renderer made itself and told
/// the browser of (`DidCommitSameDocumentNavigation` neither `replace` nor
/// a traversal: `pushState`, a fragment's navigation), counted so that a
/// place the browser gives keeps those it hadn't heard of as it gave it:
/// the browser says how many it had (`entries_heard`), and the rest come
/// after. Blink counts its own new entries too
/// (`IncreaseHistoryListFromNavigation`) but takes a commit's place as it
/// is, and the browser broadcasts to every renderer but the committing
/// one; here every frame is in the one renderer, which hears of every
/// commit, a child frame's too. Not the engine's: a new engine (a page of
/// the other kind) doesn't start the count again, the browser's goes on.
///
/// The render thread reads it, its frame client counts them as it sends
/// them (in the engine's call): both the renderer's, on this thread, so
/// they share one cell, which outlasts the client an engine has (Chromium
/// keeps the count in content's `RenderViewImpl`, not in Blink).
#[derive(Clone, Default)]
pub(super) struct OwnHistoryEntries {
    sent: Rc<Cell<u64>>,
}

impl OwnHistoryEntries {
    /// One more is on its way to the browser.
    pub(super) fn sent_one(&self) {
        let sent = self
            .sent
            .get()
            .checked_add(1)
            .expect("fewer entries than a u64 counts");
        self.sent.set(sent);
    }

    /// The place the browser gave, `index` of `length` as it was when it
    /// had heard of `heard` of them, with those it hadn't after it.
    fn place(&self, index: u32, length: u32, heard: u64) -> dom::SessionHistory {
        // The browser counts them as it has their messages, which were
        // all sent before: it has never heard of more than were sent.
        let unheard = self.sent.get().saturating_sub(heard);
        dom::SessionHistory { index, length }.after_new_entries(unheard)
    }
}

/// Page-level state (`blink::Page`), keyed by [`PageToken`]. One or more
/// [`LocalRootWidget`]s in this process can belong to the same page.
struct PageState {
    token: PageToken,
    page_id: Option<dom_api::PageId>,
    /// Whether the page is hidden (`visibilityState`), as last told for its
    /// main frame.
    page_hidden: bool,
    /// Whether the page has the system's focus (`RendererMsg::SetFocus`).
    page_focused: bool,
    own_history_entries: OwnHistoryEntries,
}

/// State for a local root created synchronously by `window.open()`
/// (`RendererFrameClient::create_new_window`), waiting for
/// [`RenderThread::adopt_opened_roots`] to attach its compositor widget and
/// layout right after the current task finishes.
pub(super) struct PendingOpenedRoot {
    page: PageToken,
    local_root: LocalFrameToken,
    devtools_frame_token: DevToolsFrameToken,
    frame_sink_id: FrameSinkId,
    visual_properties: VisualProperties,
    hidden: bool,
    focused: bool,
    to_browser: BrowserSender,
    own_history_entries: OwnHistoryEntries,
    log_agent: Rc<log_agent::LogAgent>,
    network_agent: Rc<network_agent::NetworkAgent>,
    page_agent: Rc<page_agent::PageAgent>,
    dom_agent: Rc<dom_agent::DomAgent>,
    css_agent: Rc<css_agent::CssAgent>,
    overlay_agent: Rc<overlay_agent::OverlayAgent>,
    devtools_states: Rc<devtools::SessionStates>,
}

/// Main-thread factory shared (`Rc`) between [`ThreadState`] and every
/// [`documents::RendererFrameClient`] so a synchronous `window.open()` inside
/// script can construct the new local root's clients and queue its widget state
/// for adoption after the task. Never borrowed across a callback.
pub(super) struct OpenedRootFactory {
    process_to_browser: BrowserSender,
    id_prefix: u64,
    scheduler: Arc<MainThreadScheduler>,
    request_urls: crate::loader::RequestUrls,
    blob_urls: BlobUrls,
    pending: RefCell<Vec<PendingOpenedRoot>>,
}

impl OpenedRootFactory {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_opened_page(
        self: &Rc<Self>,
        page: PageToken,
        local_root: LocalFrameToken,
        devtools_frame_token: DevToolsFrameToken,
        frame_sink_id: FrameSinkId,
        visual_properties: VisualProperties,
        hidden: bool,
        focused: bool,
        initial_loader: u64,
    ) -> dom_api::OpenedPage {
        let bound = self.process_to_browser.bound(local_root);
        let log_agent = Rc::new(log_agent::LogAgent::new(bound.clone()));
        let network_agent = Rc::new(network_agent::NetworkAgent::new(
            bound.clone(),
            self.id_prefix,
            log_agent.clone(),
        ));
        let page_agent = Rc::new(page_agent::PageAgent::new(
            bound.clone(),
            network_agent.clone(),
        ));
        let dom_agent = Rc::new(dom_agent::DomAgent::new(bound.clone()));
        let css_agent = Rc::new(css_agent::CssAgent::new(
            bound.clone(),
            dom_agent.clone(),
            page_agent.clone(),
            self.id_prefix,
        ));
        let overlay_agent = Rc::new(overlay_agent::OverlayAgent::new(
            bound.clone(),
            dom_agent.clone(),
        ));
        let devtools_states = Rc::new(devtools::SessionStates::new(bound.clone()));
        let own_history_entries = OwnHistoryEntries::default();

        let load_sink = Box::new(documents::RendererLoadSink {
            local_root,
            to_browser: bound.clone(),
            scheduler: self.scheduler.clone(),
            request_urls: self.request_urls.clone(),
            blob_urls: self.blob_urls.clone(),
            network_agent: network_agent.clone(),
        });
        let frame_client = Box::new(documents::RendererFrameClient {
            local_root,
            to_browser: bound.clone(),
            page_agent: page_agent.clone(),
            dom_agent: dom_agent.clone(),
            network_agent: network_agent.clone(),
            scheduler: self.scheduler.clone(),
            own_history_entries: own_history_entries.clone(),
            opened_roots: Rc::clone(self),
        });
        let storage_host = Box::new(documents::RendererStorageHost {
            local_root,
            to_browser: bound.clone(),
            scheduler: self.scheduler.clone(),
        });

        self.pending.borrow_mut().push(PendingOpenedRoot {
            page,
            local_root,
            devtools_frame_token,
            frame_sink_id,
            visual_properties,
            hidden,
            focused,
            to_browser: bound,
            own_history_entries,
            log_agent,
            network_agent,
            page_agent,
            dom_agent,
            css_agent,
            overlay_agent,
            devtools_states,
        });

        dom_api::OpenedPage {
            local_token: local_root,
            devtools_token: devtools_frame_token,
            frame_client,
            load_sink,
            storage_host,
            initial_loader: Some(initial_loader),
            focused,
            hidden,
        }
    }

    fn take_pending(&self) -> Vec<PendingOpenedRoot> {
        std::mem::take(&mut *self.pending.borrow_mut())
    }

    fn clear(&self) {
        for opened in self.take_pending() {
            opened.dom_agent.dom_gone();
            opened.css_agent.dom_gone();
            opened.overlay_agent.dom_gone();
        }
    }
}

/// Process / main-thread state shared across all pages and local roots
/// (`content::RenderThreadImpl` / `blink::ThreadState`).
struct ThreadState {
    /// The thread's single `LocalToken` and `TextContext`, shared by every
    /// local root's `Frame`.
    shared: Rc<crate::frame_view::ThreadShared>,
    /// The thread the DOM's `toBlob` files are encoded on, once one is.
    canvas_encoder: CanvasEncoder,
    /// The dedicated workers its documents made (`worker_thread`).
    workers: Rc<crate::worker_thread::Workers>,
    /// Unbound browser sender for process-level messages and binding per local
    /// root when `CreateLocalRoot` arrives.
    process_to_browser: BrowserSender,
    /// Unbound Viz frame sink factory/channel; bound per local root.
    viz: CompositorFrameSinkSender,
    gpu: bool,
    compositor_flags: CompositorFlags,
    /// Compositor queue receiver, taken when the first `CreateLocalRoot`
    /// spawns the compositor thread.
    compositor: Option<CompositorReceiver>,
    id_prefix: u64,
    /// When the idle period running ends, if one is (Blink's `IdleHelper`).
    idle_period_end: Option<f64>,
    caret_blink_interval: Option<Duration>,
    parser_budget: ParserBudget,
    new_content_rendering_delay: Duration,
    /// In-flight requests by request id -> owning local root and asked URL.
    request_urls: crate::loader::RequestUrls,
    /// The blob URLs this renderer's realms registered.
    blob_urls: BlobUrls,
    web_tests: bool,
    automation: bool,
    user_agent: Rc<str>,
    system_colors: gfx::SystemColors,
    clock: Clock,
    script_engine: ScriptEngineFactory,
    terminator: Option<MainThreadTerminator>,
    scheduler: Arc<MainThreadScheduler>,
    /// Whether `engine` is the wasm one (locked on first engine creation).
    engine_is_wasm: bool,
    /// Per-local-root DevTools views read by `DevToolsQueueHandle` while
    /// script is paused.
    devtools_views: Rc<devtools::DevToolsViews>,
    /// Shared factory for synchronous `window.open()` local roots created
    /// inside script calls and adopted by `RenderThread::adopt_opened_roots`.
    opened_roots: Rc<OpenedRootFactory>,
    /// Popup requests belonging to another local root drained during an
    /// inline input handler, flushed in `after_task`.
    deferred_popups: Vec<dom::PopupRequest>,
    /// Settled WebDriver script results belonging to another local root,
    /// flushed in `after_task`.
    deferred_webdriver_results: Vec<(
        u64,
        Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError>,
    )>,
    /// Compositor thread handle once spawned by the first `CreateLocalRoot`.
    /// Kept last so every `FrameWidget` drops (posting `Shutdown(token)`)
    /// before `CompositorHandle` posts `Exit` and joins.
    compositor_handle: Option<CompositorHandle>,
}

/// Per-local-root state (`blink::WebFrameWidgetImpl` + local root
/// `LocalFrameView`), keyed by its fresh [`LocalFrameToken`].
struct LocalRootWidget {
    token: LocalFrameToken,
    devtools_frame_token: DevToolsFrameToken,
    page: PageToken,
    is_main_frame: bool,
    /// Browser sender bound to `self.token`.
    to_browser: BrowserSender,
    /// The widget created on `CreateLocalRoot`, until this local root's first
    /// document's frame takes it: the frame's from then on.
    widget: Option<FrameWidget>,
    visual_properties: VisualProperties,
    window_screen_rect: Option<RectF>,
    /// Whether this local root's compositor widget is hidden (draws no frames).
    hidden: bool,
    last_main_frame: f64,
    next_caret_blink: Option<Instant>,
    new_content_due: Option<Instant>,
    empty_frame_wanted: bool,
    activation_told: bool,
    intersections_computed: Option<(u64, u64, Option<paint::PaintId>)>,
    intersections_due: Option<f64>,
    resize_loop_error: bool,
    animations_running: bool,
    popup: Option<dom::NodeId>,
    popup_closed_by_press: Option<dom::NodeId>,
    pending_mouse_move: Option<MouseMove>,
    cursor: protocol::renderer::CursorType,
    under_mouse_pre_paints: Option<(DocumentId, u64)>,
    mouse_move_acks: u32,
    pending_move_input: Option<Pending>,
    idle_frame_wanted: bool,
    retried_blocked_scripts: bool,
    pending_input: PendingUserInput,
    webdriver_state: webdriver::WebDriverState,
    devtools_sessions: Vec<String>,
    devtools_states: Rc<devtools::SessionStates>,
    frames_changed: bool,
    render_frames: render_frame::RenderFrames,
    dom_agent: Rc<dom_agent::DomAgent>,
    css_agent: Rc<css_agent::CssAgent>,
    css_refetches: std::collections::HashMap<u64, (usize, dom_api::FrameId)>,
    overlay_agent: Rc<overlay_agent::OverlayAgent>,
    page_agent: Rc<page_agent::PageAgent>,
    network_agent: Rc<network_agent::NetworkAgent>,
    log_agent: Rc<log_agent::LogAgent>,
    root_frame: Option<dom_api::FrameId>,
}

/// Short-lived static split borrow of one [`LocalRootWidget`], its
/// [`PageState`], the process-wide `engine`, and [`ThreadState`].
struct ActiveRoot<'a> {
    root: &'a mut LocalRootWidget,
    page: &'a mut PageState,
    engine: &'a mut Option<Box<dyn dom_api::ScriptEngine>>,
    thread: &'a mut ThreadState,
}

/// Everything that lives on the renderer main thread.
///
/// Field order is drop order:
/// 1. `local_roots`: drops every `RenderFrames` (`NodeRoot`s), uncommitted
///    `FrameWidget`, and DevTools agent before the engine heap.
/// 2. `pages`: drops page-level state.
/// 3. `engine`: drops V8 isolate, committed `Frame`s (posting
///    `CompositorTask::Shutdown(token)`), and the DOM heap.
/// 4. `thread`: drops `CompositorHandle` (posting `CompositorTask::Exit` and
///    joining the compositor thread) and `ThreadShared`.
struct RenderThread {
    local_roots: Vec<LocalRootWidget>,
    pages: Vec<PageState>,
    engine: Option<Box<dyn dom_api::ScriptEngine>>,
    thread: ThreadState,
}

/// The nodes DevTools' agents keep go before the engine's DOM: the agents can
/// also be held by `DevToolsViews` inside the engine's DevTools queue.
impl Drop for RenderThread {
    fn drop(&mut self) {
        // The workers end first, their threads waited for (each lets go
        // of its own engine, on itself).
        self.thread.workers.terminate_all();
        self.thread.devtools_views.clear();
        self.thread.opened_roots.clear();
        for root in &self.local_roots {
            root.dom_agent.dom_gone();
            root.css_agent.dom_gone();
            root.overlay_agent.dom_gone();
        }
    }
}

impl RenderThread {
    #[allow(clippy::too_many_arguments)]
    fn new(
        to_browser: BrowserSender,
        viz: CompositorFrameSinkSender,
        gpu: bool,
        scheduler: Arc<MainThreadScheduler>,
        compositor: CompositorReceiver,
        flags: RendererFlags,
        script_engine: ScriptEngineFactory,
        terminator: Option<MainThreadTerminator>,
        system_fonts: SystemFontSource,
    ) -> Self {
        let _span = trace_event::info_event!("RenderThread::new");
        let id_prefix = webdriver::new_id_prefix();
        let blob_urls = BlobUrls::new(to_browser.clone());
        let text = match system_fonts {
            _ if flags.test_fonts => TextContext::new(true),
            SystemFontSource::Browser(names) => TextContext::with_font_service(
                crate::font_data::font_names(names),
                Box::new(crate::font_data::BrowserFontDataService {
                    to_browser: to_browser.clone(),
                    scheduler: scheduler.clone(),
                }),
            ),
            SystemFontSource::FindHere => TextContext::new(false),
        };
        let shared = Rc::new(crate::frame_view::ThreadShared::new(
            dom::LocalToken::new(),
            text,
        ));
        tracing::info!(raster = raster::BACKEND, "renderer main thread up");
        let _ = to_browser.send(RendererHostMsg::RendererReady);
        let compositor_flags = CompositorFlags {
            wait_for_all_pipeline_stages_before_draw: flags
                .wait_for_all_pipeline_stages_before_draw,
            num_raster_threads: flags.num_raster_threads,
            tile_memory_limit: flags.tile_memory_limit,
        };
        let request_urls = crate::loader::RequestUrls::default();
        let opened_roots = Rc::new(OpenedRootFactory {
            process_to_browser: to_browser.clone(),
            id_prefix,
            scheduler: scheduler.clone(),
            request_urls: request_urls.clone(),
            blob_urls: blob_urls.clone(),
            pending: RefCell::new(Vec::new()),
        });
        Self {
            local_roots: Vec::new(),
            pages: Vec::new(),
            engine: None,
            thread: ThreadState {
                shared,
                canvas_encoder: CanvasEncoder::new(scheduler.clone()),
                workers: Rc::new(crate::worker_thread::Workers::new(
                    script_engine.worker_engine,
                    dom_api::EngineSettings {
                        web_tests: flags.web_tests,
                    },
                    crate::worker_thread::Agent {
                        user_agent: flags.user_agent.clone(),
                        webdriver: flags.automation,
                    },
                    scheduler.clone(),
                    to_browser.clone(),
                    crate::worker_thread::Owner::Main,
                    crate::worker_thread::WorkerLoaders::Documents,
                )),
                process_to_browser: to_browser,
                viz,
                gpu,
                compositor_flags,
                compositor: Some(compositor),
                id_prefix,
                idle_period_end: None,
                caret_blink_interval: flags.caret_blink_interval.filter(|i| !i.is_zero()),
                parser_budget: flags.parser_budget,
                new_content_rendering_delay: flags.new_content_rendering_delay,
                request_urls,
                blob_urls,
                web_tests: flags.web_tests,
                automation: flags.automation,
                user_agent: Rc::from(flags.user_agent.as_str()),
                system_colors: flags.system_colors,
                clock: Clock::new(),
                script_engine,
                terminator,
                scheduler,
                engine_is_wasm: false,
                devtools_views: Rc::new(devtools::DevToolsViews::default()),
                opened_roots,
                deferred_popups: Vec::new(),
                deferred_webdriver_results: Vec::new(),
                compositor_handle: None,
            },
        }
    }

    pub(super) fn active_root(&mut self, token: LocalFrameToken) -> Option<ActiveRoot<'_>> {
        let root = self
            .local_roots
            .iter_mut()
            .find(|root| root.token == token)?;
        let page_token = root.page;
        let page = self
            .pages
            .iter_mut()
            .find(|page| page.token == page_token)?;
        Some(ActiveRoot {
            root,
            page,
            engine: &mut self.engine,
            thread: &mut self.thread,
        })
    }

    fn for_each_root(&mut self, mut f: impl FnMut(&mut ActiveRoot<'_>)) {
        for index in 0..self.local_roots.len() {
            let root = &mut self.local_roots[index];
            let page_token = root.page;
            let Some(page) = self.pages.iter_mut().find(|page| page.token == page_token) else {
                continue;
            };
            let mut active = ActiveRoot {
                root,
                page,
                engine: &mut self.engine,
                thread: &mut self.thread,
            };
            f(&mut active);
        }
    }

    fn run(&mut self) {
        loop {
            #[cfg(debug_assertions)]
            self.assert_no_dom_task_lost();
            self.set_idle(true);
            let wait = self.until_idle();
            let task = self.thread.scheduler.next(TaskQueues::ALL, wait);
            self.set_idle(false);
            match task {
                Some(task) => {
                    let _task = trace_event::trace_event!("ThreadControllerImpl::RunTask");
                    if !self.run_task(task) {
                        break;
                    }
                }
                None => trace_event::in_scope(
                    trace_event::trace_event!("RenderThread::run_idle_callback"),
                    || self.run_idle_callback(),
                ),
            }
            self.after_task();
            for index in 0..self.local_roots.len() {
                let token = self.local_roots[index].token;
                if let Some(mut active) = self.active_root(token) {
                    let needs = active.update_begin_main_frame();
                    if !needs
                        && active.root.idle_frame_wanted
                        && !active.thread.scheduler.has_task(TaskQueues::ALL)
                    {
                        active.root.idle_frame_wanted = false;
                        active.request_idle_frame();
                    }
                }
            }
        }
        tracing::debug!("renderer main thread exiting");
    }

    fn run_internal(&mut self, task: InternalTask) {
        match task {
            InternalTask::ChildCommit(root, frame) => {
                if let Some(mut active) = self.active_root(root) {
                    active.run_child_commit(frame);
                }
            }
            InternalTask::RetryBlockedScripts(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.retry_scripts_blocked_by_sheets();
                    active.root.retried_blocked_scripts = true;
                }
            }
            InternalTask::CaretBlink(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.blink_caret();
                }
            }
            InternalTask::Intersections(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.intersections_due_now();
                }
            }
            InternalTask::NavigationCancellationWindowEnded(root, id) => {
                if let Some(active) = self.active_root(root) {
                    let _ = active
                        .root
                        .to_browser
                        .send(RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![id] });
                }
            }
            InternalTask::NewContentTimeout(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.new_content_rendering_timeout();
                }
            }
            InternalTask::NetworkIdle(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.check_network_idle();
                }
            }
            InternalTask::Guests => self.run_due_guests(),
            InternalTask::PlatformTasks => {
                self.thread.scheduler.platform_tasks_taken();
                trace_event::in_scope(
                    trace_event::trace_event!("RenderThread::run_platform_tasks"),
                    || self.run_platform_tasks(),
                );
            }
        }
    }

    fn after_task(&mut self) {
        self.adopt_opened_roots();
        self.send_harness_results();
        self.handle_all_popup_requests();
        self.for_each_root(|active| {
            active.handle_frame_requests();
            active.start_image_fetches();
            active.start_script_fetches();
        });
        self.start_canvas_encodes();
        self.send_all_webdriver_results();
        self.for_each_root(|active| {
            active.log_canvas_raster_failure();
            active.update_title();
        });
        self.thread.blob_urls.flush_revoked();
        self.for_each_root(|active| {
            if !std::mem::take(&mut active.root.retried_blocked_scripts)
                && active.scripts_wait_for_sheets()
            {
                let token = active.root.token;
                active
                    .thread
                    .scheduler
                    .post_internal(InternalTask::RetryBlockedScripts(token));
            }
            active.check_network_idle();
            active.post_network_idle();
        });
        self.post_guests();
        self.for_each_root(|active| {
            active.tell_devtools_after_task();
            active.start_css_refetches();
            if let Some(overlay_version) = active.widget_opt().map(|w| w.overlay_version)
                && (active.root.overlay_agent.showing()
                    || active.root.overlay_agent.version() != overlay_version)
            {
                active.request_main_frame();
            }
            active.request_next_frame_if_dom_changed();
            active.tell_hidden_load();
        });
        self.drain_remaining_console_notes();
        if let Some(engine) = &mut self.engine {
            // Discard DOM changes recorded for local roots whose `DOM` agent
            // is disabled (the shared `Dom` records changes whenever any root
            // has `DOM` enabled).
            let _ = engine.dom_mut().take_dom_changes();
        }
        self.clear_request_stacks();
    }

    fn handle_all_popup_requests(&mut self) {
        for _ in 0..4 {
            let mut requests = std::mem::take(&mut self.thread.deferred_popups);
            if let Some(engine) = &mut self.engine {
                requests.extend(engine.dom_mut().mutate(|cx| cx.take_popup_requests()));
            }
            if requests.is_empty() {
                break;
            }
            for request in requests {
                let select = match request {
                    dom::PopupRequest::Show(select) | dom::PopupRequest::Hide(select) => select,
                };
                let owner = self.owner_of_node(select).or_else(|| {
                    self.local_roots
                        .iter()
                        .find(|r| r.popup == Some(select))
                        .map(|r| r.token)
                });
                if let Some(owner) = owner
                    && let Some(mut active) = self.active_root(owner)
                {
                    match request {
                        dom::PopupRequest::Show(select) => active.show_popup(select),
                        dom::PopupRequest::Hide(select) => active.hide_popup(select),
                    }
                }
            }
        }
        self.for_each_root(|active| active.check_popup_alive());
    }

    fn owner_of_node(&mut self, node: dom::NodeId) -> Option<LocalFrameToken> {
        let engine = self.engine.as_mut()?;
        let document = engine
            .dom_mut()
            .read(|cx| cx.node_by_id(node).map(|n| cx.node_id(cx.document_of(n))))?;
        let frame = engine.frame_of_document(document)?;
        let root_frame = engine.local_root_of(frame)?;
        self.local_roots
            .iter()
            .find(|r| r.root_frame == Some(root_frame))
            .map(|r| r.token)
    }

    fn send_all_webdriver_results(&mut self) {
        let mut settled = std::mem::take(&mut self.thread.deferred_webdriver_results);
        if let Some(engine) = &mut self.engine {
            settled.extend(engine.take_webdriver_results());
        }
        for (request_id, result) in settled {
            let owner = self
                .local_roots
                .iter()
                .find(|root| root.webdriver_state.scripts.contains_key(&request_id))
                .map(|root| root.token);
            if let Some(owner) = owner
                && let Some(mut active) = self.active_root(owner)
            {
                active.answer_settled_webdriver(request_id, result);
            }
        }
        self.for_each_root(|active| active.reject_gone_webdriver_scripts());
    }

    #[cfg(debug_assertions)]
    fn assert_no_dom_task_lost(&mut self) {
        if self.thread.scheduler.has_task(TaskQueues::ALL) {
            return;
        }
        let lost = self
            .engine
            .as_mut()
            .is_some_and(|engine| engine.has_dom_task_due_for(5.0));
        assert!(
            !lost,
            "a task of the DOM's is due with nothing in the scheduler to run it"
        );
    }

    fn post_guests(&mut self) {
        let Some(wait) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.until_due_guests())
        else {
            return;
        };
        if let Some(at) = Instant::now().checked_add(wait) {
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::Guests, at);
        }
    }

    fn worker_event(&mut self, id: u64, event: crate::worker_thread::WorkerEvent) {
        use crate::worker_thread::WorkerEvent;
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        match event {
            WorkerEvent::Message(message) => engine.worker_message(id, message),
            WorkerEvent::Error(error) => {
                engine.worker_error(id, &error);
                self.send_harness_results();
            }
            WorkerEvent::Closed => {
                engine.worker_closed(id);
                self.thread.workers.forget(id);
            }
            WorkerEvent::ScriptFailed => {
                engine.worker_script_failed(id);
                self.thread.workers.forget(id);
                self.send_harness_results();
            }
        }
    }

    /// Returns false on shutdown.
    fn run_task(&mut self, task: MainThreadTask) -> bool {
        match task {
            MainThreadTask::Browser { local_root, msg } => self.handle_message(local_root, *msg),
            MainThreadTask::CanvasEncoded { id, file } => {
                self.canvas_encoded(id, file);
                true
            }
            MainThreadTask::FetchFailed { local_root, fetch } => {
                if let Some(mut active) = self.active_root(local_root) {
                    active.fetch_went_nowhere(fetch);
                }
                true
            }
            MainThreadTask::Worker { id, event } => {
                self.worker_event(id, event);
                true
            }
            MainThreadTask::PortMessages => {
                if let Some(engine) = &mut self.engine {
                    engine.port_messages_arrived();
                }
                true
            }
            MainThreadTask::DomTask { number } => {
                self.run_dom_task(number);
                true
            }
            MainThreadTask::Internal(task) => {
                self.run_internal(task);
                true
            }
            MainThreadTask::NavigationBody {
                local_root,
                frame,
                navigation_id,
            } => {
                if let Some(mut active) = self.active_root(local_root) {
                    active.read_body_of(frame, navigation_id);
                }
                true
            }
            MainThreadTask::DevTools(queued) => {
                self.run_devtools_task(queued);
                true
            }
            MainThreadTask::Compositor { local_root, task } => {
                if let Some(mut active) = self.active_root(local_root) {
                    match task {
                        ToMainThread::BeginMainFrame { args, scroll } => {
                            active.apply_compositor_scroll(scroll);
                            active.begin_main_frame(args);
                        }
                        ToMainThread::Input {
                            event,
                            attribution,
                            document,
                            scroll,
                            dispatch,
                        } => {
                            let pending = Pending::of(&event, attribution, document);
                            let counts = &active.root.pending_input;
                            if matches!(event, InputEvent::MouseMove { .. }) {
                                counts.dequeue(std::mem::replace(
                                    &mut active.root.pending_move_input,
                                    pending,
                                ));
                            } else {
                                counts.dequeue(pending);
                            }
                            active.apply_compositor_scroll(scroll);
                            match dispatch {
                                InputDispatch::Blocking { cancelable } => {
                                    active.handle_forwarded_input(event, document, cancelable);
                                }
                                InputDispatch::NonBlocking => {
                                    active.dispatch_wheel_only(event, document)
                                }
                            }
                            active.tell_user_activation();
                        }
                        ToMainThread::RasterFailed { message, count } => active.log_raster_failure(
                            log_agent::RasterFailed::Tile,
                            &raster::RasterFailure { message, count },
                        ),
                    }
                }
                true
            }
        }
    }

    /// Creates a new `LocalRootWidget` (and its `PageState` if new), spawns
    /// the shared compositor thread on the first local root, and registers the
    /// local root into the engine if already created.
    #[allow(clippy::too_many_arguments)]
    fn handle_create_local_root(
        &mut self,
        local_root: LocalFrameToken,
        devtools_frame_token: DevToolsFrameToken,
        page: PageToken,
        is_main_frame: bool,
        frame_sink_id: FrameSinkId,
        visual_properties: VisualProperties,
        hidden: bool,
        focused: bool,
    ) {
        if self.local_roots.iter().any(|r| r.token == local_root) {
            return;
        }
        let new_page = !self.pages.iter().any(|p| p.token == page);
        if new_page {
            self.pages.push(PageState {
                token: page,
                page_id: None,
                page_hidden: hidden,
                page_focused: focused,
                own_history_entries: OwnHistoryEntries::default(),
            });
        }
        let bound = self.thread.process_to_browser.bound(local_root);
        let log_agent = Rc::new(log_agent::LogAgent::new(bound.clone()));
        let network_agent = Rc::new(network_agent::NetworkAgent::new(
            bound.clone(),
            self.thread.id_prefix,
            log_agent.clone(),
        ));
        let page_agent = Rc::new(page_agent::PageAgent::new(
            bound.clone(),
            network_agent.clone(),
        ));
        let dom_agent = Rc::new(dom_agent::DomAgent::new(bound.clone()));
        let css_agent = Rc::new(css_agent::CssAgent::new(
            bound.clone(),
            dom_agent.clone(),
            page_agent.clone(),
            self.thread.id_prefix,
        ));
        let overlay_agent = Rc::new(overlay_agent::OverlayAgent::new(
            bound.clone(),
            dom_agent.clone(),
        ));
        let devtools_states = Rc::new(devtools::SessionStates::new(bound.clone()));
        let pending_input = PendingUserInput::default();

        let widget = self.make_frame_widget(local_root, frame_sink_id, &pending_input, &bound);

        let mut render_frames = render_frame::RenderFrames::default();
        render_frames.set_top_tokens(local_root, devtools_frame_token);

        self.thread.devtools_views.register_root(
            local_root,
            devtools::DevToolsView {
                root_frame: None,
                to_browser: bound.clone(),
                page_agent: page_agent.clone(),
                network_agent: network_agent.clone(),
                log_agent: log_agent.clone(),
                dom_agent: dom_agent.clone(),
                css_agent: css_agent.clone(),
                overlay_agent: overlay_agent.clone(),
                devtools_states: devtools_states.clone(),
            },
        );

        self.local_roots.push(LocalRootWidget {
            token: local_root,
            devtools_frame_token,
            page,
            is_main_frame,
            to_browser: bound,
            widget,
            visual_properties: VisualProperties::default(),
            window_screen_rect: None,
            hidden: false,
            last_main_frame: 0.0,
            next_caret_blink: None,
            new_content_due: None,
            empty_frame_wanted: false,
            activation_told: false,
            intersections_computed: None,
            intersections_due: None,
            resize_loop_error: false,
            animations_running: false,
            popup: None,
            popup_closed_by_press: None,
            pending_mouse_move: None,
            cursor: protocol::renderer::CursorType::Pointer,
            under_mouse_pre_paints: None,
            mouse_move_acks: 0,
            pending_move_input: None,
            idle_frame_wanted: false,
            retried_blocked_scripts: false,
            pending_input,
            webdriver_state: webdriver::WebDriverState::new(self.thread.id_prefix),
            devtools_sessions: Vec::new(),
            devtools_states,
            frames_changed: false,
            render_frames,
            dom_agent,
            css_agent,
            css_refetches: std::collections::HashMap::new(),
            overlay_agent,
            page_agent,
            network_agent,
            log_agent,
            root_frame: None,
        });

        if self.engine.is_some() {
            self.register_local_root_in_engine(local_root);
        }

        if let Some(mut active) = self.active_root(local_root) {
            // A newly created tab before its first resize sends an empty
            // `0x0` placeholder with the default `LocalSurfaceId`. Keep the
            // layout default (`800x600`) and the compositor's empty `0x0`
            // viewport until the browser actually sizes the widget.
            if visual_properties.viewport_size != gfx::Size::new(0, 0)
                || visual_properties.local_surface_id != protocol::viz::LocalSurfaceId::default()
            {
                active.root.visual_properties = visual_properties;
                active.set_viewport();
                if let Some(widget) = active.widget_opt() {
                    widget.layer_tree_host.set_viewport_rect_and_scale(
                        visual_properties.viewport_size,
                        visual_properties.device_scale_factor,
                        visual_properties.local_surface_id,
                    );
                }
            }
            if hidden {
                active.set_page_visible(false);
            }
            if is_main_frame || new_page {
                active.set_focus(focused);
            }
        }
    }

    /// Spawns the shared compositor thread on the first local root and builds
    /// a `FrameWidget` bound to `local_root` and `frame_sink_id`.
    fn make_frame_widget(
        &mut self,
        local_root: LocalFrameToken,
        frame_sink_id: FrameSinkId,
        pending_input: &PendingUserInput,
        bound: &BrowserSender,
    ) -> Option<FrameWidget> {
        if let Some(compositor) = self.thread.compositor.take() {
            let defaults = LayerTreeSettings::default();
            let num_raster_threads = self
                .thread
                .compositor_flags
                .num_raster_threads
                .unwrap_or(defaults.num_raster_threads);
            match CompositorHandle::spawn(compositor, num_raster_threads) {
                Ok(handle) => self.thread.compositor_handle = Some(handle),
                Err(error) => tracing::error!(%error, "could not spawn compositor thread"),
            }
        }
        self.thread
            .compositor_handle
            .as_ref()
            .map(|compositor_handle| {
                let viz = self.thread.viz.for_sink(frame_sink_id);
                let shared_images = self.thread.gpu.then(|| {
                    let viz_send = viz.clone();
                    let regions = viz.clone();
                    compositor::SharedImages::with_regions(
                        move |msg| {
                            let _ = viz_send.send(msg);
                        },
                        move |len| regions.take_region(len),
                    )
                });
                let frame_sink = ChannelLayerTreeFrameSink::new(viz);
                let defaults = LayerTreeSettings::default();
                let to_main = self.thread.scheduler.clone();
                let posted_input = pending_input.clone();
                let layer_tree_host = LayerTreeHost::new_threaded(
                    local_root,
                    LayerTreeSettings {
                        wait_for_all_pipeline_stages_before_draw: self
                            .thread
                            .compositor_flags
                            .wait_for_all_pipeline_stages_before_draw,
                        shared_images,
                        num_raster_threads: self
                            .thread
                            .compositor_flags
                            .num_raster_threads
                            .unwrap_or(defaults.num_raster_threads),
                        tile_memory_limit: self
                            .thread
                            .compositor_flags
                            .tile_memory_limit
                            .unwrap_or(defaults.tile_memory_limit),
                        ..defaults
                    },
                    Box::new(frame_sink),
                    compositor_handle,
                    move |task| {
                        if let ToMainThread::Input {
                            event,
                            attribution,
                            document,
                            ..
                        } = &task
                        {
                            posted_input.enqueue(Pending::of(event, *attribution, *document));
                        }
                        to_main.post_compositor(local_root, task);
                    },
                    bound.clone(),
                );
                FrameWidget::new(layer_tree_host)
            })
    }

    /// Adopts any local roots created synchronously by `window.open()` during
    /// the last task, attaching their compositor widget, `DevToolsView`, and
    /// initial `about:blank` layout.
    pub(super) fn adopt_opened_roots(&mut self) {
        let pending = self.thread.opened_roots.take_pending();
        for opened in pending {
            if self
                .local_roots
                .iter()
                .any(|r| r.token == opened.local_root)
            {
                continue;
            }
            let Some(root_frame) = self
                .engine
                .as_mut()
                .and_then(|engine| engine.frame_of_token(opened.local_root))
            else {
                continue;
            };
            let page_id = self
                .engine
                .as_mut()
                .and_then(|engine| engine.page_of(root_frame));
            let new_page = !self.pages.iter().any(|p| p.token == opened.page);
            if new_page {
                self.pages.push(PageState {
                    token: opened.page,
                    page_id,
                    page_hidden: opened.hidden,
                    page_focused: opened.focused,
                    own_history_entries: opened.own_history_entries,
                });
            }
            let pending_input = PendingUserInput::default();
            let widget = self.make_frame_widget(
                opened.local_root,
                opened.frame_sink_id,
                &pending_input,
                &opened.to_browser,
            );
            let mut render_frames = render_frame::RenderFrames::default();
            render_frames.set_top_tokens(opened.local_root, opened.devtools_frame_token);

            self.thread.devtools_views.register_root(
                opened.local_root,
                devtools::DevToolsView {
                    root_frame: Some(root_frame),
                    to_browser: opened.to_browser.clone(),
                    page_agent: opened.page_agent.clone(),
                    network_agent: opened.network_agent.clone(),
                    log_agent: opened.log_agent.clone(),
                    dom_agent: opened.dom_agent.clone(),
                    css_agent: opened.css_agent.clone(),
                    overlay_agent: opened.overlay_agent.clone(),
                    devtools_states: opened.devtools_states.clone(),
                },
            );

            self.local_roots.push(LocalRootWidget {
                token: opened.local_root,
                devtools_frame_token: opened.devtools_frame_token,
                page: opened.page,
                is_main_frame: true,
                to_browser: opened.to_browser,
                widget,
                visual_properties: VisualProperties::default(),
                window_screen_rect: None,
                hidden: false,
                last_main_frame: 0.0,
                next_caret_blink: None,
                new_content_due: None,
                empty_frame_wanted: false,
                activation_told: false,
                intersections_computed: None,
                intersections_due: None,
                resize_loop_error: false,
                animations_running: false,
                popup: None,
                popup_closed_by_press: None,
                pending_mouse_move: None,
                cursor: protocol::renderer::CursorType::Pointer,
                under_mouse_pre_paints: None,
                mouse_move_acks: 0,
                pending_move_input: None,
                idle_frame_wanted: false,
                retried_blocked_scripts: false,
                pending_input,
                webdriver_state: webdriver::WebDriverState::new(self.thread.id_prefix),
                devtools_sessions: Vec::new(),
                devtools_states: opened.devtools_states,
                frames_changed: true,
                render_frames,
                dom_agent: opened.dom_agent,
                css_agent: opened.css_agent,
                css_refetches: std::collections::HashMap::new(),
                overlay_agent: opened.overlay_agent,
                page_agent: opened.page_agent,
                network_agent: opened.network_agent,
                log_agent: opened.log_agent,
                root_frame: Some(root_frame),
            });

            if let Some(mut active) = self.active_root(opened.local_root) {
                if opened.visual_properties.viewport_size != gfx::Size::new(0, 0)
                    || opened.visual_properties.local_surface_id
                        != protocol::viz::LocalSurfaceId::default()
                {
                    active.root.visual_properties = opened.visual_properties;
                    active.set_viewport();
                    if let Some(widget) = active.widget_opt() {
                        widget.layer_tree_host.set_viewport_rect_and_scale(
                            opened.visual_properties.viewport_size,
                            opened.visual_properties.device_scale_factor,
                            opened.visual_properties.local_surface_id,
                        );
                    }
                }
                if opened.hidden {
                    active.set_page_visible(false);
                }
                active.set_focus(opened.focused);
                active.show_initial_document();
            }
        }
    }

    /// Destroys a single `LocalRootWidget` while keeping the renderer process
    /// and any other local roots alive.
    fn handle_destroy_local_root(&mut self, local_root: LocalFrameToken) {
        let Some(index) = self.local_roots.iter().position(|r| r.token == local_root) else {
            return;
        };
        let page_token = self.local_roots[index].page;
        if let Some(mut active) = self.active_root(local_root) {
            if let (Some(engine), Some(top)) = (active.engine.as_mut(), active.root.root_frame) {
                let frames = engine
                    .local_root(top)
                    .map(|mut lr| lr.frames())
                    .unwrap_or_default();
                for frame in frames {
                    active.thread.blob_urls.revoke_frame(frame);
                }
                engine.unload_document(top);
            }
            active.cancel_sent_fetches_for_root();
            for request_id in active.thread.request_urls.take_root(local_root) {
                active.root.network_agent.did_cancel(request_id);
                let _ = active
                    .root
                    .to_browser
                    .send(RendererHostMsg::CancelResource {
                        request_id,
                        worker: None,
                    });
            }
            let sessions = active.root.devtools_sessions.clone();
            for session in &sessions {
                active.devtools_detach(session);
                active.thread.scheduler.forget_devtools_session(session);
            }
            active.thread.blob_urls.flush_revoked();
        }
        let removed = self.local_roots.remove(index);
        self.thread
            .devtools_views
            .remove_root(local_root, removed.root_frame);
        removed.dom_agent.dom_gone();
        removed.css_agent.dom_gone();
        removed.overlay_agent.dom_gone();
        let root_frame = removed.root_frame;
        // Drop `RenderFrames` (`NodeRoot`s) and any uncommitted `FrameWidget`
        // before destroying the engine local root.
        drop(removed);
        if let (Some(engine), Some(root_frame)) = (&mut self.engine, root_frame) {
            engine.destroy_local_root(root_frame);
        }
        if !self.local_roots.iter().any(|r| r.page == page_token)
            && let Some(pos) = self.pages.iter().position(|p| p.token == page_token)
        {
            let page = self.pages.remove(pos);
            if let (Some(engine), Some(page_id)) = (&mut self.engine, page.page_id) {
                engine.close_page(page_id);
            }
        }
        self.sync_devtools_wants();
    }

    /// Returns false on shutdown.
    fn handle_message(&mut self, local_root: Option<LocalFrameToken>, msg: RendererMsg) -> bool {
        match msg {
            RendererMsg::CreateLocalRoot {
                local_root,
                devtools_frame_token,
                page,
                is_main_frame,
                parent: _,
                replication: _,
                frame_sink_id,
                visual_properties,
                hidden,
                focused,
            } => {
                self.handle_create_local_root(
                    local_root,
                    devtools_frame_token,
                    page,
                    is_main_frame,
                    frame_sink_id,
                    visual_properties,
                    hidden,
                    focused,
                );
            }
            RendererMsg::DestroyLocalRoot { local_root } => {
                self.handle_destroy_local_root(local_root);
            }
            RendererMsg::CreateRemoteFrame { .. }
            | RendererMsg::SwapLocalToRemote { .. }
            | RendererMsg::SwapRemoteToLocal { .. }
            | RendererMsg::DeleteRemoteFrame { .. }
            | RendererMsg::DidUpdateReplicationState { .. }
            | RendererMsg::ChildFrameCrashed { .. } => {}
            RendererMsg::CommitNavigation {
                frame,
                loader,
                navigation_id,
                begin_id,
                url,
                error_page,
                mime_type,
                charset,
                content_language,
                body,
                body_pipe,
                history,
                navigation_start,
                loaded,
                navigation_type,
                paint_holding,
                sandbox_flags,
                script_engine,
                frame_name,
            } => {
                let Some(target) = local_root else {
                    return true;
                };
                if !self.local_roots.iter().any(|r| r.token == target) {
                    return true;
                }
                let wasm = self.thread.script_engine.wasm_engine.is_some()
                    && script_engine == ScriptEngineKind::Wasm;
                if self.engine.is_none() {
                    self.ensure_engine(wasm);
                }
                let commit = document_body::NavigationCommit {
                    frame,
                    loader,
                    navigation_id,
                    begin_id,
                    url,
                    error_page,
                    mime_type,
                    charset,
                    content_language,
                    history,
                    navigation_start,
                    loaded,
                    navigation_type,
                    paint_holding,
                    sandbox_flags,
                    script_engine,
                    frame_name,
                };
                if let Some(mut active) = self.active_root(target) {
                    active.commit_navigation_body(commit, body.into_bytes(), body_pipe);
                }
            }
            RendererMsg::NavigationLoadCompleted {
                frame,
                navigation_id,
                status,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.document_load_completed(frame, navigation_id, status);
                }
            }
            RendererMsg::NavigationDropped { frame, id } => {
                if let Some(frame) = frame.as_local()
                    && let Some(mut active) = local_root.and_then(|r| self.active_root(r))
                {
                    active.navigation_dropped(frame, id);
                }
            }
            RendererMsg::AddMessageToConsole { frame, level, text } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.add_message_to_console(frame, level, text);
                }
            }
            RendererMsg::ReportCspViolation { frame, message } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.report_csp_violation(frame, message);
                }
            }
            RendererMsg::CommitSameDocumentNavigation {
                frame,
                navigation_id,
                document,
                url,
                history,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.commit_same_document_traversal(
                        frame,
                        navigation_id,
                        document,
                        &url,
                        history,
                    );
                }
            }
            RendererMsg::SetHistoryOffsetAndLength {
                index,
                length,
                entries_heard,
            } => {
                if let Some(active) = local_root.and_then(|r| self.active_root(r)) {
                    let history =
                        active
                            .page
                            .own_history_entries
                            .place(index, length, entries_heard);
                    if let (Some(engine), Some(page)) =
                        (active.engine.as_mut(), active.page.page_id)
                    {
                        engine.set_session_history(page, history);
                    }
                }
            }
            RendererMsg::ReceivedRedirect {
                request_id,
                worker: None,
                redirect,
            } => {
                if let Some(owner) = self.thread.request_urls.owner(request_id)
                    && let Some(mut active) = self.active_root(owner)
                {
                    active.did_receive_redirect(request_id, &redirect);
                }
            }
            RendererMsg::ResourceResponse {
                request_id,
                worker: None,
                result,
            } => {
                if let Some((owner, asked)) = self.thread.request_urls.answered(request_id)
                    && let Some(mut active) = self.active_root(owner)
                {
                    active.did_receive_resource(request_id, asked, result);
                }
            }
            // A worker's go to its thread (`RendererSender::send`).
            RendererMsg::ReceivedRedirect {
                worker: Some(_), ..
            }
            | RendererMsg::ResourceResponse {
                worker: Some(_), ..
            }
            | RendererMsg::DedicatedWorkerScript { .. } => {}
            RendererMsg::UpdateVisualProperties(props) => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.root.visual_properties = props;
                    active.set_viewport();
                    if let Some(widget) = active.widget_opt() {
                        widget.layer_tree_host.set_viewport_rect_and_scale(
                            props.viewport_size,
                            props.device_scale_factor,
                            props.local_surface_id,
                        );
                    }
                    active.request_main_frame();
                }
            }
            RendererMsg::UpdateScreenRects { window_screen_rect } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.root.window_screen_rect = Some(window_screen_rect);
                    active.set_viewport();
                }
            }
            RendererMsg::QueryElement {
                query_id,
                frames,
                selector,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.query_element(query_id, &frames, &selector);
                }
            }
            RendererMsg::ScrollIntoViewIfNeeded { frames, selector } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.scroll_into_view_if_needed(&frames, &selector);
                }
            }
            RendererMsg::RequestVisualState { request_id } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.request_visual_state(request_id);
                }
            }
            RendererMsg::RequestIdleFrame if self.thread.web_tests => {
                if let Some(active) = local_root.and_then(|r| self.active_root(r)) {
                    active.root.idle_frame_wanted = true;
                }
            }
            RendererMsg::RequestIdleFrame => {
                tracing::warn!("RequestIdleFrame without RendererFlags::web_tests; ignored");
            }
            RendererMsg::WebDriver {
                request_id,
                frame,
                command,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.webdriver(request_id, frame.as_deref(), command);
                }
            }
            RendererMsg::DevToolsAttach { .. }
            | RendererMsg::DevToolsDetach { .. }
            | RendererMsg::DevToolsMessage { .. } => {
                unreachable!("RendererSender puts DevTools' in the DevTools queue")
            }
            RendererMsg::WasHidden => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.set_page_visible(false);
                }
            }
            RendererMsg::WasShown => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.set_page_visible(true);
                }
            }
            RendererMsg::SetFocus(focused) => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.set_focus(focused);
                }
            }
            RendererMsg::SetInitialFocus { reverse } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.set_initial_focus(reverse);
                }
            }
            RendererMsg::PopupMenuClosed(result) => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r))
                    && let Some(select) = active.root.popup.take()
                {
                    active.close_popup(select, result);
                    active.handle_popup_requests();
                    active.request_next_frame_if_dom_changed();
                    active.send_harness_results();
                }
            }
            // The sender puts it aside for the call waiting for it.
            RendererMsg::StorageAreaOpened { .. }
            | RendererMsg::Cookies { .. }
            | RendererMsg::CookiesEnabled { .. }
            | RendererMsg::FontFamily { .. }
            | RendererMsg::FontFallback { .. }
            | RendererMsg::FontFiles { .. }
            | RendererMsg::NewWindowCreated { .. } => {}
            RendererMsg::StorageAreaChangeFailed { area, key, value } => {
                if let Some(engine) = self.engine.as_mut() {
                    engine.storage_change_failed(area, &key, value);
                }
            }
            RendererMsg::StorageAreaChanged {
                area,
                change,
                old_value,
                changed,
                url,
                source,
            } => {
                if let Some(engine) = self.engine.as_mut() {
                    let mutation = match change {
                        protocol::renderer::StorageChange::Set { key, value } => {
                            dom::StorageMutation::Set { key, value }
                        }
                        protocol::renderer::StorageChange::Remove { key } => {
                            dom::StorageMutation::Remove { key }
                        }
                        protocol::renderer::StorageChange::Clear => dom::StorageMutation::Clear,
                    };
                    engine.storage_area_changed(area, mutation, old_value, changed, url, source);
                }
            }
            RendererMsg::Shutdown => return false,
            RendererMsg::Unload => {
                if let Some(engine) = self.engine.as_mut() {
                    for root in &self.local_roots {
                        if local_root.is_none_or(|target| target == root.token)
                            && let Some(top) = root.root_frame
                        {
                            engine.unload_document(top);
                        }
                    }
                }
                return false;
            }
            // A process's IO thread acts on it before it gets here; threads
            // of the browser's can't crash without taking the browser
            // along.
            RendererMsg::Crash => {
                tracing::warn!("asked to crash, as the browser's threads: ignored");
            }
        }
        true
    }

    fn until_idle(&mut self) -> Option<Duration> {
        let now = self.thread.clock.now();
        let due = self.idle_wake()?;
        Some(Duration::from_secs_f64((due - now).max(0.0) / 1000.0))
    }

    fn idle_wake(&mut self) -> Option<f64> {
        let now = self.thread.clock.now();
        let (waiting, runnable) = self.idle_callbacks();
        if !waiting {
            return None;
        }
        match self.current_idle_period_end(now) {
            Some(_) if runnable => Some(now),
            Some(end) => Some(end),
            None => self.idle_period_deadline().map(|_| now),
        }
    }

    fn idle_period_deadline(&mut self) -> Option<f64> {
        let now = self.thread.clock.now();
        if let Some(engine_frame) = self.next_frame_due() {
            return (now < engine_frame).then_some(engine_frame);
        }
        let next = self
            .engine
            .as_mut()
            .and_then(|engine| engine.until_next_timer())
            .map(|wait| now + wait.as_secs_f64() * 1000.0);
        let end = sooner_ms(Some(now + LONG_IDLE_PERIOD), next)?;
        (now < end).then_some(end)
    }

    fn current_idle_period_end(&mut self, now: f64) -> Option<f64> {
        let frame = self.next_frame_due();
        self.thread
            .idle_period_end
            .map(|end| frame.map_or(end, |frame| end.min(frame)))
            .filter(|&end| now < end)
    }

    fn next_frame_due(&mut self) -> Option<f64> {
        let mut earliest: Option<f64> = None;
        self.for_each_root(|active| {
            earliest = sooner_ms(earliest, active.next_frame_due());
        });
        earliest
    }

    fn run_idle_callback(&mut self) {
        let now = self.thread.clock.now();
        if !self.idle_callbacks().0 {
            return;
        }
        let deadline = match self.current_idle_period_end(now) {
            Some(end) => end,
            None => {
                let Some(end) = self.idle_period_deadline() else {
                    self.thread.idle_period_end = None;
                    return;
                };
                self.start_idle_period();
                self.thread.idle_period_end = Some(end);
                end
            }
        };
        self.run_document_idle_callback(deadline);
    }
}

impl ActiveRoot<'_> {
    fn post_network_idle(&mut self) {
        let Some(due) = self.next_idleness_due() else {
            return;
        };
        let wait = due.saturating_since(ipc::TimeTicks::now());
        if let Some(at) = Instant::now().checked_add(wait) {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::NetworkIdle(token), at);
        }
    }

    fn update_begin_main_frame(&mut self) -> bool {
        let animation_frames = self.wants_animation_frame();
        let animations = self.animations_want_frames();
        let extra = animation_frames
            || self.root.resize_loop_error
            || animations
            || self.root.pending_mouse_move.is_some();
        let Some(widget) = self.widget_opt() else {
            return false;
        };
        let needs = widget.needs_begin_main_frame || extra;
        widget.layer_tree_host.set_needs_begin_main_frame(needs);
        needs
    }

    fn request_idle_frame(&mut self) {
        let to_browser = self.root.to_browser.clone();
        self.request_main_frame();
        self.widget()
            .pending_visual_states
            .push(SwapPromise::new(move |frame_token| {
                let _ = to_browser.send(RendererHostMsg::IdleFrameReady { frame_token });
            }));
        self.update_begin_main_frame();
    }

    fn apply_compositor_scroll(&mut self, scroll: Option<CompositorScrollDelta>) {
        if let Some(scroll) = &scroll {
            self.apply_document_compositor_scroll(scroll);
        }
    }

    pub(super) fn widget_opt(&mut self) -> Option<&mut FrameWidget> {
        if let Some(widget) = &mut self.root.widget {
            return Some(widget);
        }
        Some(
            &mut documents::engine_frame(self.engine, self.root.root_frame)?
                .1
                .widget,
        )
    }

    pub(super) fn widget(&mut self) -> &mut FrameWidget {
        self.widget_opt()
            .expect("the frame has the widget once the local root hasn't")
    }

    pub(super) fn request_main_frame(&mut self) {
        if let Some(widget) = self.widget_opt() {
            widget.schedule_frame();
        }
    }

    fn commit_timing(
        &self,
        url: &str,
        mime_type: &str,
        loaded: Option<(&protocol::renderer::NavigationLoad, bool)>,
        navigation_type: protocol::renderer::FrameLoadType,
        time_origin: f64,
    ) -> NavigationTiming {
        use protocol::renderer::FrameLoadType;
        let url = Url::parse(url).unwrap_or_else(|_| Url::parse("about:blank").unwrap());
        let load = loaded.map(
            |(loaded, no_referrer)| crate::navigation_timing::DocumentLoad {
                url: &url,
                timing: loaded.timing,
                response_end: None,
                redirects: &loaded.redirects,
                no_referrer,
                protocol: &loaded.protocol,
                status: loaded.status,
                mime_type,
                content_encoding: loaded.content_encoding.as_deref(),
                encoded_body_size: 0,
                decoded_body_size: 0,
            },
        );
        let navigation_type = match navigation_type {
            FrameLoadType::Standard => NavigationType::Navigate,
            FrameLoadType::Reload | FrameLoadType::ReloadBypassingCache => NavigationType::Reload,
            FrameLoadType::BackForward => NavigationType::BackForward,
        };
        let clock = self.thread.clock;
        let at =
            |time: ipc::TimeTicks| clock.before_now(ipc::TimeTicks::now().saturating_since(time));
        let timing = crate::navigation_timing::network_timing(
            load,
            navigation_type,
            time_origin,
            at,
            crate::navigation_timing::randomized_confidence(),
        );
        let now = clock.now();
        for (name, time) in [
            ("navigationStart", Some(time_origin)),
            ("fetchStart", timing.fetch_start),
            ("responseEnd", timing.response_end),
            ("commitNavigationEnd", Some(now)),
        ] {
            if let Some(time) = time {
                tracing::trace!(
                    target: "blink.user_timing",
                    mark = name,
                    ago_ns = base::numerics::saturated_cast::<i64, _>((now - time) * 1e6)
                );
            }
        }
        timing
    }

    fn commit_navigation_body(
        &mut self,
        commit: document_body::NavigationCommit,
        start: bytes::Bytes,
        pipe: Option<ipc::data_pipe::Consumer>,
    ) {
        let document_body::NavigationCommit {
            frame,
            loader,
            navigation_id,
            begin_id,
            url,
            error_page,
            mime_type,
            charset,
            content_language,
            history,
            navigation_start,
            loaded,
            navigation_type,
            paint_holding,
            sandbox_flags,
            script_engine,
            frame_name,
        } = commit;
        let time_origin = self
            .thread
            .clock
            .before_now(ipc::TimeTicks::now().saturating_since(navigation_start));
        let bypass_cache =
            navigation_type == protocol::renderer::FrameLoadType::ReloadBypassingCache;
        let document_url = if error_page {
            protocol::renderer::ERROR_PAGE_URL.to_owned()
        } else {
            url.clone()
        };
        let main_frame = Some(frame) == self.root.render_frames.top_local_token();
        let no_referrer = !main_frame && self.child_no_referrer_of(frame, begin_id);
        let timing = self.commit_timing(
            &document_url,
            &mime_type,
            loaded.as_deref().map(|loaded| (loaded, no_referrer)),
            navigation_type,
            time_origin,
        );
        let status = loaded
            .as_ref()
            .map(|loaded| (loaded.status, loaded.status_text.clone()));
        let body = document_body::NavigationBody {
            start,
            pipe,
            loaded,
            url: url.clone(),
        };
        let loaded_url = url.clone();
        let committed = if main_frame {
            let origin_source = begin_id
                .zip(self.root.render_frames.top())
                .zip(self.engine.as_mut())
                .and_then(|((id, top), engine)| engine.take_navigation(top, Some(id)))
                .and_then(|asked| asked.origin_source);
            self.commit_navigation(
                navigation_id,
                document_url,
                url,
                origin_source,
                &mime_type,
                charset.as_deref(),
                content_language.as_deref(),
                body,
                &history,
                time_origin,
                timing,
                loader,
                bypass_cache,
                sandbox_flags,
                script_engine,
                frame_name.as_deref(),
            )
        } else {
            let Ok(document_url) = Url::parse(&document_url) else {
                return;
            };
            self.commit_child_navigation(
                frame,
                begin_id,
                documents::ChildDocument {
                    url: document_url,
                    mime_type: &mime_type,
                    charset: charset.as_deref(),
                    body,
                },
                documents::ChildCommit {
                    time_origin,
                    timing,
                    content_language: content_language.as_deref(),
                    navigation_id,
                    token: frame,
                    url,
                    origin_source: None,
                    history,
                    loader,
                    sandbox: sandbox_flags,
                },
            )
        };
        if committed && main_frame && !paint_holding {
            self.end_paint_holding();
        }
        if committed
            && let Some((status, status_text)) = status
            && status >= 400
        {
            self.root.log_agent.add(log_agent::LogEntry::network(
                status_message(status, &status_text),
                loaded_url,
                navigation_id.to_string(),
            ));
        }
    }

    fn set_page_visible(&mut self, visible: bool) {
        self.root.hidden = !visible;
        if let Some(widget) = self.widget_opt() {
            widget.layer_tree_host.set_visible(visible);
        }
        if !visible {
            self.dispatch_mouse_move();
            if let Some(widget) = self.widget_opt() {
                for ack in widget.pending_input_acks.drain(..) {
                    ack.did_not_swap();
                }
            }
            self.tell_hidden_load();
        }
        if !self.root.is_main_frame || self.page.page_hidden == !visible {
            return;
        }
        self.page.page_hidden = !visible;
        if let (Some(engine), Some(page)) = (self.engine.as_mut(), self.page.page_id) {
            engine.set_page_visible(page, visible);
            self.request_next_frame_if_dom_changed();
        }
    }

    fn query_element(&mut self, query_id: u64, frames: &[String], selector: &str) {
        if !self.thread.automation {
            tracing::warn!("QueryElement without RendererFlags::automation; ignored");
            return;
        }
        self.run_query_element(query_id, frames, selector);
    }

    fn scroll_into_view_if_needed(&mut self, frames: &[String], selector: &str) {
        if !self.thread.automation {
            tracing::warn!("ScrollIntoViewIfNeeded without RendererFlags::automation; ignored");
            return;
        }
        self.run_scroll_into_view_if_needed(frames, selector);
    }

    fn request_visual_state(&mut self, request_id: u64) {
        let Some(promise) =
            visual_state_promise(&self.root.to_browser, self.thread.automation, request_id)
        else {
            return;
        };
        self.request_main_frame();
        self.widget().pending_visual_states.push(promise);
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_navigation(
        &mut self,
        navigation_id: u64,
        url: String,
        reported_url: String,
        origin_source: Option<dom::NodeRoot>,
        mime_type: &str,
        charset: Option<&str>,
        content_language: Option<&str>,
        body: document_body::NavigationBody,
        history: &HistoryEntryParams,
        time_origin: f64,
        timing: NavigationTiming,
        loader: u64,
        bypass_cache: bool,
        sandbox: protocol::sandbox::SandboxFlags,
        script_engine: ScriptEngineKind,
        frame_name: Option<&str>,
    ) -> bool {
        if self
            .root
            .render_frames
            .top_document()
            .is_some_and(|next| next.navigation_id() > navigation_id)
        {
            tracing::debug!(%url, navigation_id, "dropping a stale commit");
            return false;
        }
        self.root.network_agent.main_frame_navigated();
        self.root.log_agent.main_frame_navigated();
        self.commit_document_navigation(
            navigation_id,
            url,
            reported_url,
            origin_source,
            mime_type,
            charset,
            content_language,
            body,
            history,
            time_origin,
            &timing,
            loader,
            bypass_cache,
            sandbox,
            script_engine,
            frame_name,
        );
        true
    }

    fn next_frame_due(&mut self) -> Option<f64> {
        let needs_frame = self
            .widget_opt()
            .is_some_and(|widget| widget.needs_begin_main_frame);
        let drawing =
            needs_frame || self.root.pending_mouse_move.is_some() || self.wants_animation_frame();
        drawing.then_some(self.root.last_main_frame + FRAME_INTERVAL)
    }

    fn intersections_due_now(&mut self) {
        let Some(due) = self.root.intersections_due else {
            return;
        };
        let now = self.thread.clock.now();
        if due > now {
            self.post_intersections(due);
            return;
        }
        self.root.intersections_due = None;
        self.request_main_frame();
    }

    pub(super) fn post_intersections(&mut self, due: f64) {
        if let Some(at) = self.thread.clock.instant_at(due) {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::Intersections(token), at);
        }
    }

    fn new_content_rendering_timeout(&mut self) {
        let Some(due) = self.root.new_content_due else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        self.root.new_content_due = None;
        if self.render_blocked() {
            self.root.empty_frame_wanted = true;
            self.request_main_frame();
        }
    }

    fn end_paint_holding(&mut self) {
        let now = Instant::now();
        self.root.new_content_due = Some(now);
        let token = self.root.token;
        self.thread
            .scheduler
            .post_internal_at(InternalTask::NewContentTimeout(token), now);
    }

    fn start_new_content_rendering_timeout(&mut self) {
        self.root.empty_frame_wanted = false;
        self.root.new_content_due =
            Instant::now().checked_add(self.thread.new_content_rendering_delay);
        if let Some(due) = self.root.new_content_due {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_at(InternalTask::NewContentTimeout(token), due);
        }
    }

    fn blink_caret(&mut self) {
        let (Some(due), Some(interval)) =
            (self.root.next_caret_blink, self.thread.caret_blink_interval)
        else {
            return;
        };
        let now = Instant::now();
        if now < due {
            return;
        }
        let Some((_, frame)) = documents::engine_frame(self.engine, self.root.root_frame) else {
            self.root.next_caret_blink = None;
            return;
        };
        frame.view.blink_caret();

        #[expect(
            clippy::arithmetic_side_effects,
            reason = "the system's blink interval (a second or so) after an instant near now"
        )]
        let next = (due + interval).max(now);
        self.root.next_caret_blink = Some(next);
        let token = self.root.token;
        self.thread
            .scheduler
            .post_internal_at(InternalTask::CaretBlink(token), next);
        self.request_main_frame();
    }

    fn set_focus(&mut self, focused: bool) {
        self.set_page_focused(focused);
    }

    fn set_initial_focus(&mut self, reverse: bool) {
        self.set_document_initial_focus(reverse);
    }

    fn handle_forwarded_input(
        &mut self,
        event: InputEvent,
        document: Option<DocumentId>,
        cancelable: bool,
    ) {
        let current = self.frame_document_id();
        let stale = document.is_none() || document != current;
        if stale && !matches!(event, InputEvent::MouseMove { .. }) {
            self.dispatch_mouse_move();
            tracing::debug!(
                ?event,
                ?document,
                ?current,
                "dropping input aimed at another document"
            );
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::InputEventAck { frame_token: None });
            return;
        }
        let requests = self.widget().main_frame_requests;
        let is_move = matches!(event, InputEvent::MouseMove { .. });
        self.handle_input_event(event, cancelable);
        if is_move && self.root.pending_mouse_move.is_some() {
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "one per mouse move waiting for the next main frame: far fewer than u32::MAX"
            )]
            {
                self.root.mouse_move_acks += 1;
            }
            return;
        }
        self.handle_popup_requests();
        self.root.popup_closed_by_press = None;
        if self.widget().main_frame_requests == requests
            || !self.widget().layer_tree_host.is_visible()
        {
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::InputEventAck { frame_token: None });
            return;
        }
        let to_browser = self.root.to_browser.clone();
        self.widget()
            .pending_input_acks
            .push(SwapPromise::input_ack(move |frame_token| {
                let _ = to_browser.send(RendererHostMsg::InputEventAck { frame_token });
            }));
    }

    fn handle_input_event(&mut self, event: InputEvent, cancelable: bool) {
        if let InputEvent::MouseMove {
            x,
            y,
            buttons,
            modifiers,
        } = event
        {
            self.root.pending_mouse_move = Some(MouseMove {
                point: PointF::new(x, y),
                buttons,
                modifiers,
            });
            if !self.widget().layer_tree_host.is_visible() {
                self.dispatch_mouse_move();
            }
            return;
        }
        self.dispatch_mouse_move();
        match event {
            InputEvent::MouseWheel { .. } => self.handle_wheel(&event, cancelable, true),
            _ => self.handle_input(&event),
        }
    }

    fn dispatch_wheel_only(&mut self, event: InputEvent, document: Option<DocumentId>) {
        let current = self.frame_document_id();
        if !matches!(event, InputEvent::MouseWheel { .. }) {
            return;
        }
        if document.is_none() || document != current {
            return;
        }
        self.dispatch_mouse_move();
        self.handle_wheel(&event, false, false);
    }

    fn dispatch_mouse_move(&mut self) {
        let Some(MouseMove {
            point,
            buttons,
            modifiers,
        }) = self.root.pending_mouse_move.take()
        else {
            return;
        };
        self.root
            .pending_input
            .dequeue(self.root.pending_move_input.take());
        self.dispatch_pending_mouse_move(point, buttons, modifiers);
        for _ in 0..std::mem::take(&mut self.root.mouse_move_acks) {
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::InputEventAck { frame_token: None });
        }
    }

    fn dispatch_pending_mouse_move(&mut self, point: PointF, buttons: u16, modifiers: Modifiers) {
        self.handle_input(&InputEvent::MouseMove {
            x: point.x,
            y: point.y,
            buttons,
            modifiers,
        });
    }

    fn did_receive_redirect(&mut self, request_id: u64, redirect: &RedirectInfo) {
        self.root.network_agent.did_redirect(request_id, redirect);
        let _ = self.root.to_browser.send(RendererHostMsg::FollowRedirect {
            request_id,
            worker: None,
        });
    }

    fn log_load(&self, request_id: u64, url: Option<&str>, result: &LoadResult) {
        let text = match result {
            Ok(response) if response.head.status >= 400 => {
                status_message(response.head.status, &response.head.status_text)
            }
            Ok(_) => return,
            Err(error) if error.code == protocol::network::NetErrorCode::BlockedByOrb => return,
            Err(error) => format!("Failed to load resource: {}", error.error_text()),
        };
        let url = match result {
            Ok(response) => response.head.url.clone(),
            Err(_) => url.unwrap_or_default().to_owned(),
        };
        self.root.log_agent.add(log_agent::LogEntry::network(
            text,
            url,
            self.root.network_agent.request_id(request_id),
        ));
    }

    fn did_receive_resource(&mut self, request_id: u64, asked: Option<String>, result: LoadResult) {
        self.root.network_agent.did_finish(request_id, &result);
        let url = asked.or_else(|| {
            let dom = self.engine.as_mut()?.dom_mut();
            dom.sent_fetch(request_id)
                .map(|sent| sent.url)
                .or_else(|| dom.sent_image(request_id).map(|sent| sent.url))
                .or_else(|| dom.sent_script(request_id).map(|sent| sent.url))
                .or_else(|| dom.sent_sheet(request_id).map(|sent| sent.url))
        });
        if let Some((key, frame)) = self.root.css_refetches.remove(&request_id) {
            self.log_load(request_id, url.as_deref(), &result);
            self.css_refetched(key, frame, &result);
            return;
        }
        self.log_load(request_id, url.as_deref(), &result);
        self.record_resource(request_id, url.as_deref(), &result);
        self.resource(request_id, url.as_deref(), &result);
    }

    fn begin_main_frame(&mut self, args: BeginFrameArgs) {
        let _span = trace_event::trace_event!("ProxyMain::BeginMainFrame");
        self.root.last_main_frame = self.thread.clock.now();
        self.root.resize_loop_error = false;
        {
            let _span = trace_event::trace_event!("WebFrameWidgetImpl::BeginMainFrame");
            self.dispatch_mouse_move();
            if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
                && let Some(mut lr) = engine.local_root(root)
            {
                lr.begin_rendering_update();
            }
            self.flush_autofocus_candidates();
            self.run_scroll_steps();
            let _ = args.frame_time;
            self.report_media_query_changes();
            let next_frame_time = std::time::Instant::now();
            self.update_animations(next_frame_time);
            self.run_animation_frames(next_frame_time);
        }
        self.run_resize_observer_steps();
        self.run_focus_fixup();
        self.update_title();
        if self.widget().needs_begin_main_frame {
            self.update_rendering();
        } else {
            self.widget().layer_tree_host.abort_main_frame();
        }
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.end_rendering_update();
        }
    }

    fn update_rendering(&mut self) {
        self.widget().needs_begin_main_frame = false;
        if !self.update_document_rendering() {
            self.widget().layer_tree_host.abort_main_frame();
        }
    }
}

/// The promise of a `VisualStateReady` for the request `request_id`, with
/// the frame's next commit; none without `RendererFlags::automation`, which
/// is what asks.
fn visual_state_promise(
    to_browser: &BrowserSender,
    automation: bool,
    request_id: u64,
) -> Option<SwapPromise> {
    if !automation {
        tracing::warn!("RequestVisualState without RendererFlags::automation; ignored");
        return None;
    }
    let to_browser = to_browser.clone();
    Some(SwapPromise::new(move |_| {
        let _ = to_browser.send(RendererHostMsg::VisualStateReady { request_id });
    }))
}

/// The page's log's message for a response of `status`, 400 or more.
fn status_message(status: u16, status_text: &str) -> String {
    format!(
        "Failed to load resource: the server responded with a status of {status} ({status_text})"
    )
}

/// A frame interval, ms: the compositor's begin frames come at 60 Hz.
const FRAME_INTERVAL: f64 = 1000.0 / 60.0;

/// The longest idle period, ms, with nothing to draw (Blink's
/// `kMaximumIdlePeriodMillis`).
const LONG_IDLE_PERIOD: f64 = 50.0;

/// The sooner of two times, either of which may be missing.
fn sooner_ms(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    [a, b].into_iter().flatten().reduce(f64::min)
}

/// A `console` message (`kind` `console`), or what script left uncaught
/// (`uncaught`), printed to stderr with the browser's log, as Chrome prints
/// console messages: one that is nothing (`console.log("")`, an array too
/// long to write) isn't printed, as Chrome's isn't. Not stdout, which a
/// page doesn't write to in Chrome either.
pub(crate) fn print_console(kind: &str, text: &str, url: &str, line: u32) {
    if text.is_empty() {
        return;
    }
    print_line(match (url.is_empty(), line) {
        (true, _) => format!("[{kind}] {text}\n"),
        (false, 0) => format!("[{kind}] {text} ({url})\n"),
        (false, line) => format!("[{kind}] {text} ({url}:{line})\n"),
    });
}

/// `line` (with its newline) to stderr in one write: the browser and its
/// other renderers, in processes of their own, write there too, and what
/// is written in pieces has theirs between the pieces. (`eprintln!` with
/// the text and its parentheses apart writes each as it comes; one string
/// is one write. By the macro, so that a test's run keeps it with the
/// test's output.)
pub(crate) fn print_line(line: String) {
    eprint!("{line}");
}

/// The main frame's viewport, CSS px, and the device pixels per CSS px.
fn viewport(properties: &VisualProperties) -> (SizeF, f32) {
    let dsf = properties.device_scale_factor.max(0.01);
    let size = SizeF::new(
        properties.viewport_size.width as f32 / dsf,
        properties.viewport_size.height as f32 / dsf,
    );
    (size, dsf)
}

/// The pointer's move, waiting for the next main frame.
#[derive(Debug, Clone, Copy)]
struct MouseMove {
    point: PointF,
    buttons: u16,
    modifiers: Modifiers,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flags a renderer starts with are values a renderer process of
    /// its own could get (checked when this compiles).
    #[test]
    fn the_flags_can_cross_a_process() {
        fn crosses<T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static>() {}
        crosses::<RendererFlags>();
    }

    /// Blink's budgets on the desktop: 10 ms for a run after each of the
    /// first 6 yields (and the first run), 500 ms after.
    #[test]
    fn the_parsers_budget_grows_after_six_yields() {
        let budget = ParserBudget::default();
        assert_eq!(budget.of_run(0), Duration::from_millis(10));
        assert_eq!(budget.of_run(6), Duration::from_millis(10));
        assert_eq!(budget.of_run(7), Duration::from_millis(500));
        assert_eq!(
            ParserBudget::yield_every_slice(64).of_run(0),
            Duration::ZERO
        );
    }
}
