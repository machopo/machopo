use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base::memory::{self, Part};
use compositor::mojo_embedder::ChannelLayerTreeFrameSink;
use compositor::{
    CompositorHandle, CompositorReceiver, CompositorScrollDelta, DocumentId, InputDispatch,
    LayerTreeHost, LayerTreeSettings, SwapPromise, ToMainThread,
};
use dom::{NavigationType, PlaceholderFlush};
use gfx::{PointF, RectF, SizeF};
use protocol::content_security_policy::WireCspViolation;
use protocol::control_channel::BrowserSender;
use protocol::input::{InputEvent, Modifiers};
use protocol::message_name::Named;
use protocol::network::{LoadResult, RedirectInfo};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    FocusedFrameTarget, FrameReplicationState, HistoryEntryParams, PopupMenuResult,
    RendererHostMsg, RendererMsg, VisualProperties,
};
use protocol::request::{RequestOwner, Responder};
use protocol::viz::{BeginFrameArgs, CompositorFrameSinkSender, FrameSinkId};
use protocol::{DevToolsFrameToken, FrameToken, LocalFrameToken, PageToken, RemoteFrameToken};
use url::Url;

use layout::TextContext;

use crate::canvas_encoder::CanvasEncoder;
use crate::clock::Clock;
use crate::crypto_worker::CryptoWorker;
use crate::frame_widget::FrameWidget;
use crate::idle_memory::IdleCollector;
use crate::loader::BlobUrls;
use crate::navigation_timing::NavigationTiming;
use crate::pending_user_input::{Pending, PendingUserInput};
use crate::resource_timing::LoadEnd;
use crate::task_queue::{
    InternalTask, MainThreadScheduler, MainThreadTask, RendererReceiver, TaskQueues,
};

mod css_agent;
mod devtools;
mod document_body;
mod documents;
mod dom_agent;
mod log_agent;
mod media_player;
mod media_source;
mod network_agent;
mod overlay_agent;
mod page_agent;
mod render_frame;
mod webdriver;
mod webdriver_commands;

use media_player::ElementPlayer;
pub(crate) use media_player::MediaEvent;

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
}

/// Builds a `TextContext` from `system_fonts`, preferring built-in test fonts
/// when `test_fonts` is set, for a user who reads `languages`. Returns `None`
/// only when `system_fonts` is [`SystemFontSource::None`] and `test_fonts` is
/// false.
pub(crate) fn build_text_context(
    test_fonts: bool,
    system_fonts: &SystemFontSource,
    languages: dom::AcceptLanguages,
    to_browser: &BrowserSender,
    scheduler: &Arc<MainThreadScheduler>,
) -> Option<TextContext> {
    let _part = memory::part(Part::Fonts);
    if test_fonts {
        return Some(TextContext::new(true));
    }
    let mut text = match system_fonts {
        SystemFontSource::None => return None,
        SystemFontSource::Browser(names) => TextContext::with_font_service(
            crate::font_data::font_names(names.clone()),
            Box::new(crate::font_data::BrowserFontDataService {
                to_browser: to_browser.clone(),
                scheduler: scheduler.clone(),
            }),
        ),
        SystemFontSource::FindHere => TextContext::new(false),
    };
    text.set_han_language(han_language(languages));
    Some(text)
}

/// Whose Chinese characters text is drawn in whose `lang` doesn't say: the
/// first of `languages`' that does, else Simplified Chinese's, as Chrome on
/// Windows. The system's language isn't asked: a page could tell from the
/// widths which one it is, and it is told `languages` alone.
fn han_language(languages: dom::AcceptLanguages) -> gfx::HanLanguage {
    let mut languages = languages.languages().iter();
    languages
        .find_map(|language| gfx::HanLanguage::of(language))
        .unwrap_or(gfx::HanLanguage::SimplifiedChinese)
}

/// Where a renderer's text gets the system's fonts.
#[derive(Clone)]
pub enum SystemFontSource {
    /// From the browser, as it needs them (Chromium's `FontDataService`):
    /// what the browser says of them to begin with. The renderer opens no
    /// font file and asks the system nothing.
    Browser(protocol::font::FontNames),
    /// As the main thread finds them: where the browser doesn't serve them
    /// (a platform with no sandbox), or couldn't (no font thread).
    FindHere,
    /// No system font source (e.g. a sandboxed worker-only renderer when the
    /// browser had no `FontDataService` names to supply); never scans local
    /// font files.
    None,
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
    /// The languages the user reads, which requests' `Accept-Language` says:
    /// what `navigator.languages` gives, `Intl` formats for, and the browser's
    /// own words in a page are in (`RendererPreferences::accept_languages`).
    pub accept_languages: dom::AcceptLanguages,
    /// The platform's system colors, which the browser reads (Chromium's
    /// `ColorProvider`, which it sends every renderer); Blink's defaults
    /// in headless runs and web tests.
    pub system_colors: gfx::SystemColors,
    /// The compositor's raster threads (Chromium's `--num-raster-threads`,
    /// which the browser passes its renderers); `None`: the compositor's
    /// default, its own thread.
    pub num_raster_threads: Option<usize>,
    /// Style worker threads (`--num-style-threads`, passed by the browser to
    /// its renderers); `None`: [`style::StylePool::default_num_threads`].
    pub num_style_threads: Option<usize>,
    /// Off-compositor image decode worker threads (`--num-image-decode-threads`,
    /// passed by the browser to its renderers); `0` decodes synchronously on the
    /// compositor thread, `None` uses [`compositor::default_image_decode_threads`].
    pub num_image_decode_threads: Option<usize>,
    /// The bytes of tiles the compositor keeps (cc's
    /// `ManagedMemoryPolicy`, which the browser works out for the screen
    /// and the machine: a renderer in its sandbox knows neither); `None`:
    /// the compositor's default.
    pub tile_memory_limit: Option<u64>,
    /// How long the caret stays shown, and then hidden, as it blinks
    /// (Chromium's `RendererPreferences::caret_blink_interval`); `None`:
    /// it doesn't blink, as in web tests.
    pub caret_blink_interval: Option<std::time::Duration>,
    /// The compositor draws no overlay scrollbars (Chromium's
    /// `--hide-scrollbars`, `WebPreferences::hide_scrollbars`): where
    /// screenshots are compared (headless pixel tests, and WPT and our
    /// reftests, whose runner passes the switch), as a scroll shows them
    /// for a second and a screenshot would have them or not by when it is
    /// taken. Not with `web_tests`, which those runs through the pipe
    /// aren't, nor with `automation`, whose scenarios try the scrollbars.
    pub hide_scrollbars: bool,
    /// Media plays though the user hasn't acted on its page (Chromium's
    /// `--autoplay-policy=no-user-gesture-required`,
    /// `WebPreferences::autoplay_policy`).
    pub autoplay_without_gesture: bool,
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
    /// A worker's engine (`dom_api::WorkerEngine`), made on the worker's
    /// thread, such as `dom_js::V8WorkerEngine::boxed`; with none, dedicated
    /// and shared workers fail script startup (an `error` event at the client).
    pub worker_engine: Option<crate::worker_thread::WorkerEngineMake>,
    /// The cross-process `MessagePort` codec, needing no isolate: installed
    /// on the renderer's `PortBridge` before any page engine is created so a
    /// worker-only process can exchange port messages immediately.
    pub message_codec: Option<fn() -> Arc<dyn dom_api::MessageCodec>>,
    /// Tells the engines the language to format for where script names none
    /// ([`RendererFlags::accept_languages`]'s), the whole process's: called
    /// before any engine is made, as each keeps what there was then.
    pub set_default_locale: Option<fn(&str)>,
}

/// Installs the renderer's `PortBridge` on `scheduler` if it does not already
/// have one, eagerly configuring its `MessageCodec` when `script_engine`
/// provides one.
pub(crate) fn install_port_bridge(
    scheduler: &Arc<MainThreadScheduler>,
    to_browser: BrowserSender,
    script_engine: ScriptEngineFactory,
) {
    if scheduler.port_bridge().is_some() {
        return;
    }
    let bridge = crate::port_bridge::PortBridge::new(to_browser, scheduler.request_ids());
    if let Some(make_codec) = script_engine.message_codec {
        bridge.set_codec(make_codec());
    }
    scheduler.set_port_bridge(bridge);
}

/// Gives `scheduler` the renderer's sound, if it has none yet.
pub(crate) fn install_audio_output(scheduler: &MainThreadScheduler, to_browser: BrowserSender) {
    if scheduler.audio_output().is_none() {
        scheduler.set_audio_output(crate::AudioOutput::new(to_browser));
    }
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
    } = endpoints;
    let RendererReceiver {
        scheduler,
        compositor,
    } = from_browser;
    install_port_bridge(&scheduler, to_browser.clone(), script_engine);
    install_audio_output(&scheduler, to_browser.clone());
    std::thread::Builder::new()
        .name("CrRendererMain".into())
        // As a renderer's main thread has on Linux (8 MiB, Chrome's): style,
        // layout and paint recurse once a level of the tree, and a page
        // may nest elements (or shadow trees) a thousand deep; Rust's
        // default of 2 MiB overflows there.
        .stack_size(8 << 20)
        .spawn(move || {
            // The scheduler's senders to the browser go as this thread ends,
            // however it ends (a panic too: the browser waits for the channel
            // to close). Declared first, so dropped after the thread's state.
            struct CloseWays(Arc<MainThreadScheduler>);
            impl Drop for CloseWays {
                fn drop(&mut self) {
                    self.0.close_ways_to_browser();
                }
            }
            let _close_ways = CloseWays(scheduler.clone());
            let mut thread = RenderThread::new(
                to_browser,
                viz,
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
    num_image_decode_threads: Option<usize>,
    tile_memory_limit: Option<u64>,
    hide_scrollbars: bool,
}

/// Returns the `BeginImplFrame` commit deadline for a local root's threaded
/// compositor: `None` when waiting indefinitely for all pipeline stages
/// (headless / web tests), or `DEFAULT_BEGIN_IMPL_FRAME_DEADLINE` in window
/// mode so responsive main threads commit on the same `BeginFrame`.
fn begin_impl_frame_deadline_for(
    wait_for_all_pipeline_stages_before_draw: bool,
) -> Option<std::time::Duration> {
    (!wait_for_all_pipeline_stages_before_draw)
        .then_some(compositor::DEFAULT_BEGIN_IMPL_FRAME_DEADLINE)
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
    pending_input: PendingUserInput,
    pending_input_drawn: crate::pending_user_input::DrawnDocumentSlot,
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
    xhr_streams: documents::XhrStreams,
    media_players: media_player::MediaPlayers,
    loader_roots: Rc<RefCell<std::collections::HashMap<u64, LocalFrameToken>>>,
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
        self.loader_roots
            .borrow_mut()
            .insert(initial_loader, local_root);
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
        let pending_input = PendingUserInput::default();
        let pending_input_drawn = Rc::new(std::cell::Cell::new(None));

        let hosts = devtools::make_local_root_hosts(
            local_root,
            true,
            bound.clone(),
            self.scheduler.clone(),
            self.request_urls.clone(),
            self.blob_urls.clone(),
            self.xhr_streams.clone(),
            self.media_players.clone(),
            page_agent.clone(),
            dom_agent.clone(),
            network_agent.clone(),
            own_history_entries.clone(),
            Rc::clone(self),
            pending_input.clone(),
            Rc::clone(&pending_input_drawn),
        );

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
            pending_input,
            pending_input_drawn,
        });

        dom_api::OpenedPage {
            local_token: local_root,
            devtools_token: devtools_frame_token,
            hosts,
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
    /// The thread's single `LocalToken`, `TextContext` and SVG images,
    /// shared by every local root's `Frame`.
    shared: Rc<crate::frame_view::ThreadShared>,
    /// The thread the DOM's `toBlob` files are encoded on, once one is.
    canvas_encoder: Arc<CanvasEncoder>,
    /// Lazy background thread executing normalized `SubtleCrypto` jobs shared
    /// across windows and workers in this renderer process.
    crypto_worker: Arc<CryptoWorker>,
    /// Per-renderer outbound transport shared with `PortBridge` and worker
    /// threads for adopting and releasing browser-managed `Blob` grants.
    blob_transport: Arc<crate::blob::RendererBlobTransport>,
    /// Per-thread manager draining remote `Blob` `ipc::data_pipe` streams.
    blob_readers: Rc<RefCell<crate::blob::BlobReaderManager>>,
    /// Per-thread outbound IndexedDB `SubmitOp` throttle capping unacknowledged
    /// in-flight payload bytes and op count sent to the browser.
    idb_throttle: Rc<RefCell<crate::blob::IdbSubmitThrottle>>,
    /// Per-thread manager multiplexing window-realm WebSocket IPC streams.
    websockets: Rc<RefCell<crate::websocket::WebSocketManager>>,
    event_sources: Rc<RefCell<crate::eventsource::EventSourceManager>>,
    /// Per-thread pull-driven manager draining streaming `fetch()` response pipes.
    fetch_streams: Rc<RefCell<crate::fetch_stream::FetchStreamManager>>,
    /// Per-request DevTools `NetworkAgent` handles for active streaming `fetch()`es
    /// recorded while DevTools Network tracking was enabled.
    fetch_stream_agents: documents::FetchStreamAgents,
    /// Inline streaming-protocol `fetch()` heads (`body_pipe == None` or null-body
    /// status) awaiting their trailing `ResourceComplete` message.
    inline_fetch_heads: documents::InlineFetchHeads,
    /// Streaming `keepalive` `fetch()` loads awaiting `ResourceComplete` or
    /// stream cancellation before releasing their 64 KiB `ExecutionContext`
    /// quota (`request_id -> fetch_id`).
    keepalive_fetches: documents::KeepaliveFetches,
    /// Lazy background thread decoding and validating fetched `@font-face`
    /// payloads inside the renderer process.
    font_decoder: Arc<crate::font_decoder::FontDecoder>,
    /// Per-renderer `@font-face` resource cache and per-document lifecycle
    /// state shared across all local roots on the main thread.
    web_fonts: crate::web_fonts::WebFonts,
    /// The dedicated workers its documents made (`worker_thread`).
    workers: Rc<crate::worker_thread::Workers>,
    /// Browser-owned `SharedWorker` threads hosted in this renderer process,
    /// independent of any `LocalRoot`.
    shared_workers: crate::worker_thread::SharedWorkers,
    /// Per-renderer lazy style worker pool shared across this renderer's frames.
    style_pool: Arc<style::StylePool>,
    /// Unbound browser sender for process-level messages and binding per local
    /// root when `CreateLocalRoot` arrives.
    process_to_browser: BrowserSender,
    /// Unbound Viz frame sink factory/channel; bound per local root.
    viz: CompositorFrameSinkSender,
    compositor_flags: CompositorFlags,
    /// Compositor queue receiver, taken when the first `CreateLocalRoot`
    /// spawns the compositor thread.
    compositor: Option<CompositorReceiver>,
    id_prefix: u64,
    /// When the idle period running ends, if one is (Blink's `IdleHelper`).
    idle_period_end: Option<f64>,
    idle_collector: IdleCollector,
    caret_blink_interval: Option<Duration>,
    parser_budget: ParserBudget,
    new_content_rendering_delay: Duration,
    /// In-flight requests by request id -> owning local root and asked URL.
    request_urls: crate::loader::RequestUrls,
    /// The blob URLs this renderer's realms registered.
    blob_urls: BlobUrls,
    /// Active streaming `XMLHttpRequest` pipes on the main thread.
    xhr_streams: documents::XhrStreams,
    /// What plays the media elements' files.
    media_players: media_player::MediaPlayers,
    web_tests: bool,
    automation: bool,
    /// `RendererFlags::autoplay_without_gesture`.
    autoplay_without_gesture: bool,
    user_agent: Rc<str>,
    accept_languages: dom::AcceptLanguages,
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
    /// Highest frame lifecycle retirement epoch received from the browser
    /// (`SwapLocalToRemote`, `SwapRemoteToLocal`, `DeleteRemoteFrame`,
    /// `DestroyLocalRoot`, `RetireFrameEpoch`).
    pending_frame_lifecycle_epoch: u64,
    /// Highest frame lifecycle retirement epoch safe to acknowledge via
    /// `RendererHostMsg::AckFrameLifecycleEpoch` (held back behind any
    /// in-flight compositor `Shutdown` barrier from `DestroyLocalRoot`).
    unblocked_frame_lifecycle_epoch: u64,
    /// Highest frame lifecycle retirement epoch already acknowledged via
    /// `RendererHostMsg::AckFrameLifecycleEpoch`.
    acked_frame_lifecycle_epoch: u64,
    /// Per-document count of legacy CSP `report-uri` POST requests dispatched
    /// so violation-heavy documents stay within a bounded report budget.
    csp_report_uri_sent: std::collections::HashMap<dom::NodeId, usize>,
    /// FIFO of `DestroyLocalRoot` retirement epochs awaiting compositor
    /// `Shutdown` completion before `AckFrameLifecycleEpoch` may advance.
    compositor_barriers: std::collections::VecDeque<u64>,
    /// Compositor thread handle once spawned by the first `CreateLocalRoot`.
    /// Kept last so every `FrameWidget` drops (posting `Shutdown(token)`)
    /// before `CompositorHandle` posts `Exit` and joins.
    compositor_handle: Option<CompositorHandle>,
    /// The process's canvases that the GPU process draws, every local root's, made with
    /// that.
    gpu_canvases: Option<Arc<compositor::GpuCanvases>>,
}

/// Maximum legacy CSP `report-uri` POST requests dispatched per document so
/// violation-heavy pages stay within a bounded report budget independent of
/// JS `sendBeacon` keepalive quota.
const MAX_CSP_REPORT_URI_PER_DOCUMENT: usize = 100;
/// Maximum document counters retained in [`ThreadState::csp_report_uri_sent`]
/// before pruning stale entries.
const MAX_TRACKED_CSP_REPORT_DOCS: usize = 256;

impl ThreadState {
    /// Drains queued network CSP violation reports (`report-to` and
    /// `report-uri`) from `dom` and dispatches them to the browser process.
    pub(super) fn flush_pending_csp_reports(&mut self, dom: &dom::Dom) {
        use protocol::bounded::truncate_utf8_bytes;
        use protocol::network::{
            BoundedReferrerUrl, CredentialsMode, RedirectMode, RequestBody, RequestDestination,
            RequestMode, ResourceRequest, Upload,
        };
        use protocol::reporting::{
            BoundedEndpointName, BoundedReportBodyJson, BoundedReportType, BoundedReportUrl,
            MAX_REPORT_URL_BYTES, WireQueuedReport,
        };
        use protocol::{BigBuffer, Unverified};

        let pending = dom.take_pending_csp_reports();
        if pending.is_empty() {
            return;
        }
        for report in pending {
            let Some(loader) = report.loader else {
                continue;
            };
            if let Some(endpoint) = report.report_to {
                let Ok(endpoint) = BoundedEndpointName::try_new(endpoint) else {
                    continue;
                };
                let Ok(report_type) = BoundedReportType::try_new("csp-violation") else {
                    continue;
                };
                let Ok(url) = BoundedReportUrl::try_new(truncate_utf8_bytes(
                    &report.fields.document_url,
                    MAX_REPORT_URL_BYTES,
                )) else {
                    continue;
                };
                let Ok(body_json) =
                    BoundedReportBodyJson::try_new(report.fields.to_reporting_api_json())
                else {
                    continue;
                };
                match self.process_to_browser.send(RendererHostMsg::QueueReport {
                    worker: None,
                    loader,
                    report: Unverified::new(WireQueuedReport {
                        endpoint,
                        report_type,
                        url,
                        body_json,
                    }),
                }) {
                    Ok(()) | Err(_) => {}
                }
                continue;
            }
            if report.report_uris.is_empty() {
                continue;
            }
            let Some(base_url) = report
                .base_url
                .as_deref()
                .and_then(|u| url::Url::parse(u).ok())
            else {
                continue;
            };
            let payload = report.fields.to_legacy_csp_report_json();
            let referrer = (report.origin != "null")
                .then(|| url::Url::parse(&report.fields.document_url).ok())
                .flatten()
                .filter(|u| {
                    matches!(u.scheme(), "http" | "https")
                        && u.origin().is_tuple()
                        && u.origin().ascii_serialization() == report.origin
                })
                .and_then(|u| BoundedReferrerUrl::try_new(u.as_str()).ok())
                .map(Unverified::new);
            for raw_uri in report.report_uris {
                if let Some(doc_id) = report.document {
                    if !self.csp_report_uri_sent.contains_key(&doc_id)
                        && self.csp_report_uri_sent.len() >= MAX_TRACKED_CSP_REPORT_DOCS
                    {
                        self.csp_report_uri_sent.clear();
                    }
                    let count = self.csp_report_uri_sent.entry(doc_id).or_insert(0);
                    if *count >= MAX_CSP_REPORT_URI_PER_DOCUMENT {
                        break;
                    }
                    *count = count.saturating_add(1);
                }
                let Ok(target) = base_url.join(&raw_uri) else {
                    continue;
                };
                if !matches!(target.scheme(), "http" | "https") {
                    continue;
                }
                if site::mixed_content::is_blocked_mixed_content(
                    report.prohibits_mixed_security_contexts,
                    &target,
                ) {
                    let page_url = report.fields.document_url.clone();
                    let text = site::mixed_content::blocked_message(
                        &page_url,
                        site::mixed_content::ResourceKind::Report,
                        &target,
                    );
                    dom.read(|cx| {
                        cx.add_console_note(dom::ConsoleNote {
                            document: report.document,
                            source: dom::ConsoleSource::Security,
                            level: dom::ConsoleLevel::Error,
                            text,
                            url: page_url,
                            line: None,
                        });
                    });
                    continue;
                }
                let Ok(mut request) =
                    ResourceRequest::try_new(target.as_str(), RequestDestination::Report)
                else {
                    continue;
                };
                let Some(body) =
                    RequestBody::of([Upload::Data(BigBuffer::from(payload.as_bytes().to_vec()))])
                else {
                    continue;
                };
                request.method = "POST".to_owned();
                request.headers = vec![(
                    "content-type".to_owned(),
                    "application/csp-report".to_owned(),
                )];
                request.initiator = Some(report.origin.clone());
                request.referrer = referrer.clone();
                request.referrer_policy = report.referrer_policy;
                request.mode = RequestMode::NoCors;
                request.credentials = CredentialsMode::SameOrigin;
                request.redirect = RedirectMode::Error;
                request.keepalive = true;
                request.stream_response = false;
                request.load_flags.disable_cache = true;
                request.body = Some(body);
                let request_id = self.scheduler.next_request_id();
                match self
                    .process_to_browser
                    .send(RendererHostMsg::FetchResource {
                        request_id,
                        worker: None,
                        loader,
                        request,
                    }) {
                    Ok(()) | Err(_) => {}
                }
            }
        }
    }
}

/// Per-local-root state (`blink::WebFrameWidgetImpl` + local root
/// `LocalFrameView`), keyed by its fresh [`LocalFrameToken`].
struct LocalRootWidget {
    token: LocalFrameToken,
    devtools_frame_token: DevToolsFrameToken,
    page: PageToken,
    is_main_frame: bool,
    parent: Option<RemoteFrameToken>,
    replication: FrameReplicationState,
    /// This frame's proxy in this renderer, which the local root takes the
    /// place of as it commits.
    replaces: Option<RemoteFrameToken>,
    /// The frame that opened its browsing context, as the browser told
    /// with it: the engine's once it has the local root.
    opener: Option<FrameToken>,
    /// The sandboxed frame permitted to navigate this auxiliary browsing
    /// context, as the browser told with it.
    permitted_sandboxed_navigator: Option<FrameToken>,
    /// Script opened its page, as the browser told with it.
    opened_by_script: bool,
    /// Browser sender bound to `self.token`.
    to_browser: BrowserSender,
    /// The widget created on `CreateLocalRoot`, until this local root's first
    /// document's frame takes it: the frame's from then on.
    widget: Option<FrameWidget>,
    visual_properties: VisualProperties,
    view_screen_rect: Option<RectF>,
    window_screen_rect: Option<RectF>,
    screen_info: Option<protocol::renderer::ScreenInfo>,
    /// Whether this local root's compositor widget is hidden (draws no frames).
    hidden: bool,
    /// Initial or latest browser-directed focus target for this local root,
    /// kept until the first document commits (and updated by `SetFocusedFrame`).
    initial_focused_frame: FocusedFrameTarget,
    last_main_frame: f64,
    next_caret_blink: Option<Instant>,
    drag_autoscroll_scheduled: bool,
    new_content_due: Option<Instant>,
    empty_frame_wanted: bool,
    /// The browser knows this local root's top window's activation was
    /// consumed since it was last activated (`tell_activation_consumed`).
    consumption_told: bool,
    intersections_computed: Option<documents::IntersectionsComputed>,
    intersections_due: Option<f64>,
    resize_loop_error: bool,
    animations_running: bool,
    popup: Option<ShownPopup>,
    popup_closed_by_press: Option<dom::NodeId>,
    pending_mouse_move: Option<MouseMove>,
    cursor: protocol::renderer::CursorType,
    last_text_input_state: protocol::renderer::TextInputState,
    under_mouse_pre_paints: Option<(DocumentId, u64)>,
    mouse_move_acks: u32,
    pending_move_input: Option<Pending>,
    /// `RendererMsg::RequestIdleFrame`s waiting for the main thread to have
    /// no task and want no frame.
    idle_frames_wanted: Vec<Responder<BrowserSender>>,
    retried_blocked_scripts: bool,
    pending_input: PendingUserInput,
    pending_input_drawn: crate::pending_user_input::DrawnDocumentSlot,
    webdriver_state: webdriver::WebDriverState,
    devtools_sessions: Vec<String>,
    devtools_states: Rc<devtools::SessionStates>,
    frames_changed: bool,
    render_frames: render_frame::RenderFrames,
    dom_agent: Rc<dom_agent::DomAgent>,
    css_agent: Rc<css_agent::CssAgent>,
    css_refetches: std::collections::HashMap<u64, (usize, dom_api::FrameId, Option<&'static str>)>,
    overlay_agent: Rc<overlay_agent::OverlayAgent>,
    page_agent: Rc<page_agent::PageAgent>,
    network_agent: Rc<network_agent::NetworkAgent>,
    log_agent: Rc<log_agent::LogAgent>,
    root_frame: Option<dom_api::FrameId>,
    /// Highest embed-revocation barrier received from the browser for this
    /// local root, synced into `LayerTreeHost` on commit.
    embed_epoch: u64,
    /// Local child tokens installed via `SwapRemoteToLocal` whose initial
    /// browser `CommitNavigation` has not committed yet, preventing unsolicited
    /// `RENDERER_COMMIT` (`javascript:`) commits while the host is speculative.
    uncommitted_swapped_locals: std::collections::HashSet<LocalFrameToken>,
}

#[cfg(test)]
use crate::frame_view::{SentChildVisualProperties, should_send_child_visual_properties};

/// Short-lived static split borrow of one [`LocalRootWidget`], its
/// [`PageState`], the process-wide `engine`, and [`ThreadState`].
/// A select's dropdown the browser shows (`ShowPopupMenu`), and the
/// request's number: only its result closes it, not one that crossed a
/// later request (Chromium's `ExternalPopupMenu` is its own mojo client).
#[derive(Clone, Copy, PartialEq, Debug)]
struct ShownPopup {
    select: dom::NodeId,
    id: u64,
}

struct ActiveRoot<'a> {
    root: &'a mut LocalRootWidget,
    page: &'a mut PageState,
    engine: &'a mut Option<Box<dyn dom_api::ScriptEngine>>,
    thread: &'a mut ThreadState,
}

/// Remote frame proxy state buffered before `RenderThread::ensure_engine`
/// creates the script engine (for example, when a freshly spawned OOPIF
/// renderer receives `CreateRemoteFrame` for its parent before its first
/// `CommitNavigation`).
pub(super) struct PendingRemoteFrame {
    pub(super) page: PageToken,
    pub(super) token: RemoteFrameToken,
    pub(super) devtools_frame_token: DevToolsFrameToken,
    pub(super) parent: Option<FrameToken>,
    pub(super) previous_sibling: Option<FrameToken>,
    pub(super) is_main_frame: bool,
    pub(super) replication: FrameReplicationState,
    pub(super) opener: Option<FrameToken>,
    pub(super) permitted_sandboxed_navigator: Option<FrameToken>,
    /// Its page's state, for a main frame's, as the browser last told
    /// (`RemoteMainFrameState`).
    pub(super) page_state: Option<(bool, u32)>,
    pub(super) surface_id: Option<protocol::viz::SurfaceId>,
    pub(super) crashed: bool,
}

/// Everything that lives on the renderer main thread.
///
/// Field order is drop order:
/// 1. `local_roots`: drops every `RenderFrames` (`NodeRoot`s), uncommitted
///    `FrameWidget`, and DevTools agent before the engine heap.
/// 2. `pages` / `pending_remote_frames`: drops page-level and buffered proxy state.
/// 3. `engine`: drops V8 isolate, committed `Frame`s (posting
///    `CompositorTask::Shutdown(token)`), and the DOM heap.
/// 4. `thread`: drops `CompositorHandle` (posting `CompositorTask::Exit` and
///    joining the compositor thread) and `ThreadShared` (its SVG images,
///    whose documents are the DOM heap's, cleared by `drop` before).
struct RenderThread {
    local_roots: Vec<LocalRootWidget>,
    pages: Vec<PageState>,
    pending_remote_frames: Vec<PendingRemoteFrame>,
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
        self.thread.shared_workers.terminate_all();
        self.thread.devtools_views.clear();
        self.thread.opened_roots.clear();
        for root in &self.local_roots {
            root.dom_agent.dom_gone();
            root.css_agent.dom_gone();
            root.overlay_agent.dom_gone();
        }
        // The SVG images' documents are the DOM's, which goes with the
        // engine, before the thread's shared state.
        self.thread
            .shared
            .with_svg_images(|images| *images = crate::frame_view::SvgImages::default());
    }
}

impl RenderThread {
    #[allow(clippy::too_many_arguments)]
    fn new(
        to_browser: BrowserSender,
        viz: CompositorFrameSinkSender,
        scheduler: Arc<MainThreadScheduler>,
        compositor: CompositorReceiver,
        flags: RendererFlags,
        script_engine: ScriptEngineFactory,
        terminator: Option<MainThreadTerminator>,
        system_fonts: SystemFontSource,
    ) -> Self {
        let _span = trace_event::info_event!("RenderThread::new");
        if let Some(set_default_locale) = script_engine.set_default_locale {
            set_default_locale(flags.accept_languages.locale());
        }
        let id_prefix = webdriver::new_id_prefix();
        let blob_urls = BlobUrls::new(to_browser.clone());
        let test_fonts = flags.test_fonts;
        let shared_fonts = Arc::new(system_fonts);
        let main_fonts = shared_fonts.clone();
        let accept_languages = flags.accept_languages;
        let text_to_browser = to_browser.clone();
        let text_scheduler = scheduler.clone();
        let shared = crate::frame_view::ThreadShared::lazy(dom::LocalToken::new(), move || {
            build_text_context(
                test_fonts,
                &main_fonts,
                accept_languages,
                &text_to_browser,
                &text_scheduler,
            )
            .expect("worker-only renderer attempted to initialize main-thread TextContext")
        });
        let webgl = scheduler.webgl();
        let webgl = webgl.map(|webgl| webgl.of_main_thread(scheduler.webgl_news()));
        let shared = shared.with_webgl(webgl);
        let shared = Rc::new(shared);
        tracing::info!(raster = raster::BACKEND, "renderer main thread up");
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = to_browser.send(RendererHostMsg::RendererReady);
        let compositor_flags = CompositorFlags {
            wait_for_all_pipeline_stages_before_draw: flags
                .wait_for_all_pipeline_stages_before_draw,
            num_raster_threads: flags.num_raster_threads,
            num_image_decode_threads: flags.num_image_decode_threads,
            tile_memory_limit: flags.tile_memory_limit,
            hide_scrollbars: flags.hide_scrollbars,
        };
        let style_pool = Arc::new(style::StylePool::new(
            flags
                .num_style_threads
                .unwrap_or_else(style::StylePool::default_num_threads),
        ));
        let clock = Clock::new();
        let request_urls = crate::loader::RequestUrls::default();
        let worker_settings = dom_api::EngineSettings {
            web_tests: flags.web_tests,
        };
        let worker_agent = crate::worker_thread::Agent {
            user_agent: flags.user_agent.clone(),
            accept_languages: flags.accept_languages,
            webdriver: flags.automation,
        };
        let worker_fonts = crate::worker_thread::WorkerFonts::new(
            test_fonts,
            shared_fonts,
            flags.accept_languages,
        );
        let canvas_encoder = Arc::new(CanvasEncoder::new(scheduler.clone()));
        let crypto_worker = Arc::new(CryptoWorker::new(scheduler.clone()));
        let blob_transport = scheduler
            .port_bridge()
            .and_then(|bridge| bridge.blob_transport())
            .unwrap_or_else(|| {
                Arc::new(crate::blob::RendererBlobTransport::new(
                    to_browser.clone(),
                    scheduler.request_ids(),
                ))
            });
        let blob_wake_scheduler = Arc::downgrade(&scheduler);
        let blob_failed_scheduler = Arc::downgrade(&scheduler);
        let blob_readers = crate::blob::BlobReaderManager::new(
            Arc::clone(&blob_transport),
            None,
            Arc::new(move |read_id| {
                if let Some(scheduler) = blob_wake_scheduler.upgrade() {
                    scheduler.post_blob_pipe_readable(read_id);
                }
            }),
            Box::new(move |id, error| {
                if let Some(scheduler) = blob_failed_scheduler.upgrade() {
                    scheduler.post_not_sent(None, id, error);
                }
            }),
        );
        let ws_wake_scheduler = Arc::downgrade(&scheduler);
        let websockets = crate::websocket::WebSocketManager::new(
            to_browser.clone(),
            Rc::clone(&blob_readers),
            None,
            Arc::new(move || {
                if let Some(scheduler) = ws_wake_scheduler.upgrade() {
                    scheduler.post_websocket_local_events();
                }
            }),
        );
        let es_readable_scheduler = Arc::downgrade(&scheduler);
        let es_local_scheduler = Arc::downgrade(&scheduler);
        let es_request_ids = Arc::clone(&scheduler);
        let event_sources = crate::eventsource::EventSourceManager::new(
            to_browser.clone(),
            None,
            Box::new(move || es_request_ids.next_request_id()),
            Arc::new(move |connection_id| {
                if let Some(scheduler) = es_readable_scheduler.upgrade() {
                    scheduler.post_event_source_readable(connection_id);
                }
            }),
            Box::new(move || {
                if let Some(scheduler) = es_local_scheduler.upgrade() {
                    scheduler.post_event_source_local_events();
                }
            }),
            request_urls.timings.clone(),
        );
        let fetch_stream_agents = documents::FetchStreamAgents::default();
        let inline_fetch_heads = documents::InlineFetchHeads::default();
        let keepalive_fetches = documents::KeepaliveFetches::default();
        let fetch_wake_scheduler = Arc::downgrade(&scheduler);
        let fetch_cancel_scheduler = Arc::downgrade(&scheduler);
        let fetch_cancel_keepalive = keepalive_fetches.clone();
        let fetch_cancel_browser = to_browser.clone();
        let fetch_finish_urls = request_urls.clone();
        let fetch_finish_agents = fetch_stream_agents.clone();
        let fetch_streams = crate::fetch_stream::FetchStreamManager::new(
            Arc::new(move |stream_id| {
                if let Some(scheduler) = fetch_wake_scheduler.upgrade() {
                    scheduler.post_fetch_stream_readable(stream_id);
                }
            }),
            move |request_id| {
                if let Some(fetch) = fetch_cancel_keepalive.borrow_mut().remove(&request_id)
                    && let Some(scheduler) = fetch_cancel_scheduler.upgrade()
                {
                    scheduler.post_keepalive_finished(fetch);
                }
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = fetch_cancel_browser.send(RendererHostMsg::CancelResource {
                    request_id,
                    worker: None,
                    client_gone: false,
                });
            },
            move |record| {
                documents::finish_fetch_stream(&fetch_finish_urls, &fetch_finish_agents, record);
            },
        );
        let idb_not_sent_scheduler = Arc::downgrade(&scheduler);
        let idb_throttle = Rc::new(RefCell::new(crate::blob::IdbSubmitThrottle::new(
            to_browser.clone(),
            Box::new(move |id, error| {
                if let Some(scheduler) = idb_not_sent_scheduler.upgrade() {
                    scheduler.post_not_sent(None, id, error);
                }
            }),
        )));
        let font_decoder = Arc::new(crate::font_decoder::FontDecoder::new(scheduler.clone()));
        let web_fonts = crate::web_fonts::WebFonts::default();
        let workers = Rc::new(crate::worker_thread::Workers::new(
            script_engine.worker_engine,
            worker_settings,
            worker_agent.clone(),
            worker_fonts.clone(),
            canvas_encoder.clone(),
            crypto_worker.clone(),
            Arc::clone(&blob_transport),
            scheduler.clone(),
            to_browser.clone(),
            crate::worker_thread::Owner::Main,
            crate::worker_thread::WorkerLoaders::Documents,
        ));
        workers.set_blob_urls(blob_urls.clone());
        let shared_workers = crate::worker_thread::SharedWorkers::new(
            script_engine.worker_engine,
            worker_settings,
            worker_agent,
            worker_fonts,
            canvas_encoder.clone(),
            crypto_worker.clone(),
            Arc::clone(&blob_transport),
            scheduler.clone(),
            to_browser.clone(),
        );
        let xhr_streams = documents::XhrStreams::default();
        let media_players = media_player::MediaPlayers::default();
        let opened_roots = Rc::new(OpenedRootFactory {
            process_to_browser: to_browser.clone(),
            id_prefix,
            scheduler: scheduler.clone(),
            request_urls: request_urls.clone(),
            blob_urls: blob_urls.clone(),
            xhr_streams: xhr_streams.clone(),
            media_players: media_players.clone(),
            loader_roots: workers.loader_roots(),
            pending: RefCell::new(Vec::new()),
        });
        Self {
            local_roots: Vec::new(),
            pages: Vec::new(),
            pending_remote_frames: Vec::new(),
            engine: None,
            thread: ThreadState {
                shared,
                canvas_encoder,
                crypto_worker,
                blob_transport,
                blob_readers,
                idb_throttle,
                websockets,
                event_sources,
                fetch_streams,
                fetch_stream_agents,
                inline_fetch_heads,
                keepalive_fetches,
                font_decoder,
                web_fonts,
                workers,
                shared_workers,
                style_pool,
                process_to_browser: to_browser,
                viz,
                compositor_flags,
                compositor: Some(compositor),
                id_prefix,
                idle_period_end: None,
                idle_collector: IdleCollector::default(),
                caret_blink_interval: flags.caret_blink_interval.filter(|i| !i.is_zero()),
                parser_budget: flags.parser_budget,
                new_content_rendering_delay: flags.new_content_rendering_delay,
                request_urls,
                blob_urls,
                xhr_streams,
                media_players,
                web_tests: flags.web_tests,
                automation: flags.automation,
                autoplay_without_gesture: flags.autoplay_without_gesture,
                user_agent: Rc::from(flags.user_agent.as_str()),
                accept_languages: flags.accept_languages,
                system_colors: flags.system_colors,
                clock,
                script_engine,
                terminator,
                scheduler,
                engine_is_wasm: false,
                devtools_views: Rc::new(devtools::DevToolsViews::default()),
                opened_roots,
                deferred_popups: Vec::new(),
                deferred_webdriver_results: Vec::new(),
                pending_frame_lifecycle_epoch: 0,
                unblocked_frame_lifecycle_epoch: 0,
                acked_frame_lifecycle_epoch: 0,
                csp_report_uri_sent: std::collections::HashMap::new(),
                compositor_barriers: std::collections::VecDeque::new(),
                compositor_handle: None,
                gpu_canvases: None,
            },
        }
    }

    fn record_frame_lifecycle_epoch(&mut self, epoch: u64) {
        const COALESCE_WATERMARK: u64 = 64;
        if epoch > self.thread.pending_frame_lifecycle_epoch {
            self.thread.pending_frame_lifecycle_epoch = epoch;
            if self.thread.compositor_barriers.is_empty() {
                self.thread.unblocked_frame_lifecycle_epoch = epoch;
                if self
                    .thread
                    .unblocked_frame_lifecycle_epoch
                    .saturating_sub(self.thread.acked_frame_lifecycle_epoch)
                    >= COALESCE_WATERMARK
                {
                    self.flush_frame_lifecycle_epoch();
                }
            }
        }
    }

    /// Records `epoch` from `DestroyLocalRoot` behind a compositor FIFO
    /// barrier posted strictly after `ProxyMain::drop` queued
    /// `CompositorTask::Shutdown(local_root)`, ensuring `AckFrameLifecycleEpoch`
    /// cannot reclaim `retired_roots` while the compositor thread may still
    /// emit `InputEventAck`/`VisualStateReady`/`IdleFrameReady` for that root.
    fn record_destroy_local_root_epoch(&mut self, epoch: u64) {
        if epoch == 0 {
            return;
        }
        let posted = self.thread.compositor_handle.as_ref().is_some_and(|comp| {
            let scheduler = Arc::clone(&self.thread.scheduler);
            comp.post_barrier(move || scheduler.post_frame_lifecycle_barrier(epoch))
        });
        if posted {
            if epoch > self.thread.pending_frame_lifecycle_epoch {
                self.thread.pending_frame_lifecycle_epoch = epoch;
            }
            self.thread.compositor_barriers.push_back(epoch);
        } else {
            self.record_frame_lifecycle_epoch(epoch);
        }
    }

    fn on_frame_lifecycle_barrier(&mut self, epoch: u64) {
        if self.thread.compositor_barriers.front().copied() == Some(epoch) {
            self.thread.compositor_barriers.pop_front();
        } else if let Some(pos) = self
            .thread
            .compositor_barriers
            .iter()
            .position(|&queued| queued == epoch)
        {
            self.thread.compositor_barriers.remove(pos);
        }
        let next_unblocked = if self.thread.compositor_barriers.is_empty() {
            self.thread.pending_frame_lifecycle_epoch
        } else {
            epoch
        };
        if next_unblocked > self.thread.unblocked_frame_lifecycle_epoch {
            self.thread.unblocked_frame_lifecycle_epoch = next_unblocked;
        }
        self.flush_frame_lifecycle_epoch();
    }

    fn flush_frame_lifecycle_epoch(&mut self) {
        if self.thread.unblocked_frame_lifecycle_epoch <= self.thread.acked_frame_lifecycle_epoch {
            return;
        }
        let epoch = self.thread.unblocked_frame_lifecycle_epoch;
        self.thread.acked_frame_lifecycle_epoch = epoch;
        match self
            .thread
            .process_to_browser
            .send(RendererHostMsg::AckFrameLifecycleEpoch(epoch))
        {
            Ok(()) | Err(_) => {}
        }
        // And Viz, by the way the local roots' compositors sent their sinks
        // what they did, after it: they were shut down first, so all that
        // came for a sink retired by then has come.
        if let Err(error) = self.thread.viz.ack_retired(epoch) {
            tracing::debug!(?error, "the retired ack after the way to Viz");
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
            if !self.thread.scheduler.has_task(TaskQueues::ALL) {
                self.thread.websockets.borrow_mut().flush_retire_epoch();
                self.flush_frame_lifecycle_epoch();
            }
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
                        && !active.root.idle_frames_wanted.is_empty()
                        && !active.thread.scheduler.has_task(TaskQueues::ALL)
                    {
                        let answers = std::mem::take(&mut active.root.idle_frames_wanted);
                        active.request_idle_frame(answers);
                    }
                }
            }
        }
        self.flush_pending_csp_reports();
        self.thread.websockets.borrow_mut().flush_retire_epoch();
        self.flush_frame_lifecycle_epoch();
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
            InternalTask::AnimatedImage(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.advance_animated_images();
                }
            }
            InternalTask::ProgressBars(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.advance_progress_bars();
                }
            }
            InternalTask::DragAutoscroll(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.tick_drag_autoscroll();
                }
            }
            InternalTask::SyncScrollState(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.sync_scroll_state(false);
                }
            }
            InternalTask::WheelScrollEnd(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.on_main_wheel_deadline(std::time::Instant::now());
                }
            }
            InternalTask::KeyScrollEnd(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.on_key_scroll_deadline(std::time::Instant::now());
                }
            }
            InternalTask::Intersections(root) => {
                if let Some(mut active) = self.active_root(root) {
                    active.intersections_due_now();
                }
            }
            // Told whether its local root is here still or not: the
            // navigation it asked for may be of another's frame, which
            // the browser holds till it hears.
            InternalTask::NavigationCancellationWindowEnded(id) => {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self
                    .thread
                    .process_to_browser
                    .send(RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![id] });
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
            InternalTask::CollectMemory => {
                if self.thread.idle_collector.look(Instant::now()) {
                    memory::collect_thread();
                }
            }
            InternalTask::PlatformTasks(priority) => {
                self.thread.scheduler.platform_tasks_taken(priority);
                trace_event::in_scope(
                    trace_event::trace_event!("RenderThread::run_platform_tasks"),
                    || self.run_platform_tasks(priority),
                );
            }
        }
    }

    fn after_task(&mut self) {
        self.adopt_opened_roots();
        self.send_harness_results();
        self.handle_all_popup_requests();
        self.for_each_root(|active| {
            active.forget_gone_frames();
            // Before those queued are sent: one no longer wanted isn't.
            active.cancel_unwanted_loads();
            active.start_image_fetches();
            active.start_font_fetches();
            active.start_script_fetches();
        });
        // Those that nobody hears of: cancelled, refused, or found in a cache.
        documents::add_ended_loads(&self.thread, &mut self.engine);
        // Commit dirty main-thread placeholder `OffscreenCanvas` objects and
        // apply any frames pushed from dedicated workers before
        // `request_next_frame_if_dom_changed()` runs (Blink's
        // `OffscreenCanvas::PushFrameIfNeeded` via `DidProcessTask`).
        if let Some(engine) = &mut self.engine {
            engine.flush_pending_validity_patterns();
            engine.flush_dirty_placeholders(PlaceholderFlush::Task);
            engine.end_webgl_task();
            let _ = engine.dom_mut().mutate(|cx| cx.apply_placeholder_frames());
        }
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
            active.sync_text_input_state();
            active.tell_load();
        });
        self.drain_remaining_console_notes();
        self.flush_pending_csp_reports();
        if let Some(engine) = &mut self.engine {
            // Discard DOM changes recorded for local roots whose `DOM` agent
            // is disabled (the shared `Dom` records changes whenever any root
            // has `DOM` enabled).
            let _ = engine.dom_mut().take_dom_changes();
        }
        self.clear_request_stacks();
        self.post_collect_memory();
    }

    /// Has the thread look, a while after its last task, whether it is idle and
    /// gives back its memory.
    fn post_collect_memory(&mut self) {
        if let Some(at) = self.thread.idle_collector.task_ended(Instant::now()) {
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::CollectMemory, at);
        }
    }

    fn flush_pending_csp_reports(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            self.thread.flush_pending_csp_reports(engine.dom_mut());
        }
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
                        .find(|r| r.popup.is_some_and(|popup| popup.select == select))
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

    /// Tells an element what became of its player `player`, or of its file:
    /// nothing if it has no more to do with either.
    fn tell_media_element(&mut self, player: u64, event: MediaEvent) {
        let Some(player) = self.thread.media_players.player(player) else {
            return;
        };
        let playback = player.playback();
        let local_root = playback.local_root;
        match (&player, event) {
            (ElementPlayer::File(file), MediaEvent::Wanted) => {
                match self.active_root(local_root) {
                    Some(mut active) => active.ask_for_more_media(file),
                    // As with the requests that it had.
                    None => file.is_not_answered(),
                }
                return;
            }
            (ElementPlayer::Page(page), MediaEvent::Begins) => {
                let mut active = self.active_root(local_root);
                page.begin(active.as_mut().and_then(ActiveRoot::shared_images));
                return;
            }
            (_, MediaEvent::Stream(_)) => {
                if let Some(mut active) = self.active_root(local_root) {
                    active.request_main_frame();
                }
            }
            _ => {}
        }
        let Some(engine) = &mut self.engine else {
            return;
        };
        let events = player.events(event);
        engine.dom_mut().mutate(|cx| {
            if let Some(element) = cx.node_by_id(playback.element) {
                for event in &events {
                    cx.media_player_event(element, playback.load, event);
                }
            }
        });
        // It may go on to its next `<source>`.
        engine.perform_microtask_checkpoint();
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
        let engine = &mut self.engine;
        let lost = self.thread.scheduler.has_lost_task(|| {
            engine
                .as_mut()
                .is_some_and(|engine| engine.has_dom_task_due_for(5.0))
        });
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
            WorkerEvent::CspViolations(violations) => {
                engine.worker_csp_violations(id, violations);
            }
            WorkerEvent::LoadsEnded(loads) => engine.worker_loads_ended(id, loads),
        }
    }

    fn font_decoded(&mut self, decode_id: u64, bytes: Option<Vec<u8>>) {
        let update = self.thread.shared.with_text(|text| {
            self.thread.web_fonts.borrow_mut().on_decoded(
                decode_id,
                bytes,
                std::time::Instant::now(),
                |name| text.lookup_local_font(name),
            )
        });
        self.for_each_root(|active| {
            active.apply_web_font_update(&update);
            active.start_font_fetches();
        });
    }

    fn font_display_timeout(
        &mut self,
        document: dom::NodeId,
        face_id: u64,
        limit: crate::web_fonts::LoadLimitState,
    ) {
        let update = self
            .thread
            .web_fonts
            .borrow_mut()
            .on_display_timeout(document, face_id, limit);
        self.for_each_root(|active| {
            active.apply_web_font_update(&update);
            active.start_font_fetches();
        });
    }

    /// Returns false on shutdown.
    fn run_task(&mut self, task: MainThreadTask) -> bool {
        match task {
            MainThreadTask::Browser { local_root, msg } => {
                let _span = trace_event::trace_event!("Receive", message = %Named(&*msg));
                self.handle_message(local_root, *msg)
            }
            MainThreadTask::CanvasEncoded { id, file } => {
                self.canvas_encoded(id, file);
                true
            }
            MainThreadTask::FontDecoded { id, bytes } => {
                self.font_decoded(id, bytes);
                true
            }
            MainThreadTask::FontDisplayTimeout {
                document,
                face_id,
                limit,
            } => {
                self.font_display_timeout(document, face_id, limit);
                true
            }
            MainThreadTask::ImageBitmapReady { id, bitmap } => {
                self.image_bitmap_ready(id, bitmap.map(|b| *b));
                true
            }
            MainThreadTask::CryptoReady { id, outcome } => {
                self.crypto_ready(id, *outcome);
                true
            }
            MainThreadTask::BlobPipeReadable { read_id } => {
                if let Some(event) =
                    crate::blob::BlobReaderManager::drain(&self.thread.blob_readers, read_id)
                {
                    if crate::websocket::WebSocketManager::owns_blob_read(read_id) {
                        let ws_events = self
                            .thread
                            .websockets
                            .borrow_mut()
                            .on_blob_read_event(read_id, event);
                        if let Some(engine) = self.engine.as_mut()
                            && !ws_events.is_empty()
                        {
                            engine.dom_mut().mutate(|cx| {
                                for (socket_id, ev) in ws_events {
                                    cx.queue_websocket_event(socket_id, ev);
                                }
                            });
                        }
                    } else if let Some(engine) = self.engine.as_mut() {
                        engine.blob_read_event(read_id, event);
                        self.send_harness_results();
                    }
                }
                true
            }
            MainThreadTask::WebSocketLocalEvents => {
                let ws_events = self.thread.websockets.borrow_mut().drain_pending_events();
                if let Some(engine) = self.engine.as_mut()
                    && !ws_events.is_empty()
                {
                    engine.dom_mut().mutate(|cx| {
                        for (socket_id, ev) in ws_events {
                            cx.queue_websocket_event(socket_id, ev);
                        }
                    });
                }
                true
            }
            MainThreadTask::EventSourceReadable { connection_id } => {
                let drained = self
                    .thread
                    .event_sources
                    .borrow_mut()
                    .drain_step(connection_id);
                match drained {
                    crate::eventsource::EventSourceDrainEvent::Chunk {
                        connection_id,
                        bytes,
                    } => {
                        if let Some(engine) = self.engine.as_mut() {
                            engine.dom_mut().mutate(|cx| {
                                let _ = dom_api::event_source_chunk(cx, connection_id, &bytes);
                            });
                            self.send_harness_results();
                        }
                    }
                    crate::eventsource::EventSourceDrainEvent::Complete {
                        connection_id,
                        status,
                    } => {
                        if let Some(engine) = self.engine.as_mut() {
                            engine.dom_mut().mutate(|cx| {
                                dom_api::event_source_complete(cx, connection_id, status.error);
                            });
                            self.send_harness_results();
                        }
                    }
                    crate::eventsource::EventSourceDrainEvent::Pending => {}
                }
                true
            }
            MainThreadTask::Media { player, event } => {
                self.tell_media_element(player, event);
                true
            }
            MainThreadTask::EventSourceLocalEvents => {
                let completions = self
                    .thread
                    .event_sources
                    .borrow_mut()
                    .take_local_completions();
                if let Some(engine) = self.engine.as_mut()
                    && !completions.is_empty()
                {
                    engine.dom_mut().mutate(|cx| {
                        for (connection_id, status) in completions {
                            dom_api::event_source_complete(cx, connection_id, status.error);
                        }
                    });
                    self.send_harness_results();
                }
                true
            }
            MainThreadTask::BroadcastChannel(delivered) => {
                if let Some(engine) = self.engine.as_mut() {
                    engine.dom_mut().mutate(|cx| {
                        cx.queue_broadcast_channel_delivery(
                            delivered.target_channel_id,
                            delivered.origin,
                            delivered.payload,
                        );
                    });
                }
                true
            }
            MainThreadTask::FetchStreamReadable { stream_id } => {
                if let Some(event) = crate::fetch_stream::FetchStreamManager::drain(
                    &self.thread.fetch_streams,
                    stream_id,
                ) {
                    documents::add_ended_loads(&self.thread, &mut self.engine);
                    if let Some(engine) = self.engine.as_mut() {
                        engine.fetch_stream_event(stream_id, event);
                    }
                    self.send_harness_results();
                }
                true
            }
            MainThreadTask::FetchFailed { local_root, fetch } => {
                if let Some(mut active) = self.active_root(local_root) {
                    active.fetch_went_nowhere(fetch);
                }
                true
            }
            MainThreadTask::KeepaliveFinished { fetch } => {
                if let Some(engine) = self.engine.as_mut() {
                    engine.fetch_keepalive_finished(fetch);
                }
                true
            }
            MainThreadTask::Worker { id, event } => {
                self.worker_event(id, event);
                true
            }
            MainThreadTask::SharedWorkerConnect { worker, port } => {
                self.thread.shared_workers.connect(worker, port);
                true
            }
            MainThreadTask::PortMessages => {
                if let Some(engine) = &mut self.engine {
                    engine.port_messages_arrived();
                }
                true
            }
            MainThreadTask::PortEpochBarrier(barrier) => {
                drop(barrier);
                true
            }
            MainThreadTask::FrameLifecycleBarrier(epoch) => {
                self.on_frame_lifecycle_barrier(epoch);
                true
            }
            MainThreadTask::PlaceholderFrames => {
                if let Some(engine) = &mut self.engine {
                    let _ = engine.dom_mut().mutate(|cx| cx.apply_placeholder_frames());
                }
                true
            }
            MainThreadTask::WebGlNews => {
                if let Some(engine) = &mut self.engine {
                    engine.dom_mut().mutate(|cx| cx.webgl_news());
                }
                true
            }
            MainThreadTask::CanvasesLost => {
                self.for_each_root(|active| active.lose_canvases());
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
            MainThreadTask::XhrBody {
                local_root,
                request_id,
            } => {
                if let Some(mut active) = self.active_root(local_root) {
                    active.read_xhr_stream(request_id);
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
                            // One that was on its way as the page was hidden is done
                            // without, as in Chromium's `ProxyMain::BeginMainFrame`: what
                            // wants it gets one when the page is shown.
                            if active.effective_compositor_visible() {
                                active.begin_main_frame(args);
                            } else {
                                active.widget().layer_tree_host.abort_main_frame();
                            }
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
                            active.tell_activation_consumed();
                        }
                        ToMainThread::RasterFailed { message, count } => active.log_raster_failure(
                            log_agent::RasterFailed::Tile,
                            &raster::RasterFailure { message, count },
                        ),
                        ToMainThread::CursorOverridden(cursor) => {
                            active.root.cursor = cursor;
                            active.root.under_mouse_pre_paints = None;
                        }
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
        parent: Option<RemoteFrameToken>,
        replication: FrameReplicationState,
        replaces: Option<RemoteFrameToken>,
        opener: Option<FrameToken>,
        permitted_sandboxed_navigator: Option<FrameToken>,
        opened_by_script: bool,
        frame_sink_id: FrameSinkId,
        visual_properties: VisualProperties,
        hidden: bool,
        focused: bool,
        is_focused_frame: bool,
    ) {
        if self.local_roots.iter().any(|r| r.token == local_root) {
            return;
        }
        let first_local_root = !self.local_roots.iter().any(|r| r.page == page);
        if let Some(existing) = self.pages.iter_mut().find(|p| p.token == page) {
            if first_local_root {
                existing.page_hidden = hidden;
                existing.page_focused = focused;
                if let (Some(engine), Some(page_id)) = (&mut self.engine, existing.page_id) {
                    engine.set_page_focused(page_id, focused);
                    engine.set_page_visible(page_id, !hidden);
                }
            }
        } else {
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
            parent,
            replication,
            replaces,
            opener,
            permitted_sandboxed_navigator,
            opened_by_script,
            to_browser: bound,
            widget,
            visual_properties: VisualProperties::default(),
            view_screen_rect: None,
            window_screen_rect: None,
            screen_info: None,
            hidden: false,
            initial_focused_frame: if is_focused_frame {
                FocusedFrameTarget::Local(local_root)
            } else {
                FocusedFrameTarget::Elsewhere
            },
            last_main_frame: 0.0,
            next_caret_blink: None,
            drag_autoscroll_scheduled: false,
            new_content_due: None,
            empty_frame_wanted: false,
            consumption_told: false,
            intersections_computed: None,
            intersections_due: None,
            resize_loop_error: false,
            animations_running: false,
            popup: None,
            popup_closed_by_press: None,
            pending_mouse_move: None,
            cursor: protocol::renderer::CursorType::Pointer,
            last_text_input_state: protocol::renderer::TextInputState::default(),
            under_mouse_pre_paints: None,
            mouse_move_acks: 0,
            pending_move_input: None,
            idle_frames_wanted: Vec::new(),
            retried_blocked_scripts: false,
            pending_input,
            pending_input_drawn: Rc::new(std::cell::Cell::new(None)),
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
            embed_epoch: 0,
            uncommitted_swapped_locals: std::collections::HashSet::new(),
        });

        if self.engine.is_some() {
            self.register_local_root_in_engine(local_root);
        }

        if let Some(mut active) = self.active_root(local_root) {
            // A newly created tab before its first resize sends an empty
            // `0x0` placeholder with sequence 0 (its `embed_token` is already
            // populated). Keep the layout default (`800x600`) and the
            // compositor's empty `0x0` viewport until the browser actually
            // sizes the widget.
            if visual_properties.viewport_size != gfx::Size::new(0, 0)
                || visual_properties.local_surface_id.parent_sequence_number != 0
                || visual_properties.local_surface_id.child_sequence_number != 0
            {
                active.root.visual_properties = visual_properties;
                active.set_viewport();
                if let Some(widget) = active.widget_opt() {
                    widget.layer_tree_host.set_viewport_rect_and_scale(
                        visual_properties.viewport_size,
                        visual_properties.device_scale_factor,
                        visual_properties.local_surface_id,
                    );
                    widget
                        .layer_tree_host
                        .set_viewport_intersection(visual_properties.viewport_intersection);
                }
            } else {
                active.root.visual_properties.viewport_intersection =
                    visual_properties.viewport_intersection;
                active.root.visual_properties.throttled = visual_properties.throttled;
            }
            if hidden {
                active.set_page_visible(false);
            } else if active.root.visual_properties.throttled {
                active.update_compositor_visibility();
            }
            if is_main_frame || first_local_root {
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
            let num_image_decode_threads = self
                .thread
                .compositor_flags
                .num_image_decode_threads
                .unwrap_or_else(compositor::default_image_decode_threads);
            // The GPU process says whether it draws the tiles and the canvases, once
            // there is one.
            let link = || {
                let (to_gpu, regions) = (self.thread.viz.clone(), self.thread.viz.clone());
                compositor::GpuRasterLink::new(
                    move |msg| to_gpu.send_gpu_raster(msg),
                    move |len| regions.wait_region(len),
                )
            };
            let readback = self.thread.scheduler.canvas_readback().cloned();
            let video_decoders = self.thread.scheduler.video_decoders().cloned();
            let scheduler = Arc::downgrade(&self.thread.scheduler);
            let canvases = compositor::GpuCanvases::new(
                link(),
                move |first, size| readback.as_ref()?.read(first, size),
                move |image| video_decoders.as_ref()?.on_gpu(image),
                move || {
                    if let Some(scheduler) = scheduler.upgrade() {
                        scheduler.canvases_lost();
                    }
                },
            );
            let compositor = compositor
                .draw_tiles_by(link())
                .draw_canvases_by(canvases.clone());
            self.thread.scheduler.set_gpu_canvases(&canvases);
            self.thread.gpu_canvases = Some(canvases);
            match CompositorHandle::spawn(compositor, num_raster_threads, num_image_decode_threads)
            {
                Ok(handle) => {
                    self.thread
                        .workers
                        .set_begin_frame_registrar(handle.begin_frame_registrar());
                    self.thread.compositor_handle = Some(handle);
                }
                Err(error) => tracing::error!(%error, "could not spawn compositor thread"),
            }
        }
        self.thread
            .compositor_handle
            .as_ref()
            .map(|compositor_handle| {
                let viz = self.thread.viz.for_sink(frame_sink_id);
                // Its tiles' pixels go to Viz in shared images (Chromium's
                // GPU channel), in regions of the channel from a process
                // of its own.
                let shared_images = {
                    let viz_send = viz.clone();
                    let regions = viz.clone();
                    compositor::SharedImages::with_regions(
                        move |msg| viz_send.send(msg),
                        move |len| regions.wait_region(len),
                    )
                };
                let frame_sink = ChannelLayerTreeFrameSink::new(viz);
                let defaults = LayerTreeSettings::default();
                let to_main = self.thread.scheduler.clone();
                let posted_input = pending_input.clone();
                let wait = self
                    .thread
                    .compositor_flags
                    .wait_for_all_pipeline_stages_before_draw;
                let layer_tree_host = LayerTreeHost::new_threaded(
                    local_root,
                    LayerTreeSettings {
                        wait_for_all_pipeline_stages_before_draw: wait,
                        begin_impl_frame_deadline: begin_impl_frame_deadline_for(wait),
                        shared_images,
                        num_raster_threads: self
                            .thread
                            .compositor_flags
                            .num_raster_threads
                            .unwrap_or(defaults.num_raster_threads),
                        num_image_decode_threads: self
                            .thread
                            .compositor_flags
                            .num_image_decode_threads
                            .unwrap_or_else(compositor::default_image_decode_threads),
                        tile_memory_limit: self
                            .thread
                            .compositor_flags
                            .tile_memory_limit
                            .unwrap_or(defaults.tile_memory_limit),
                        smooth_scroll_gestures: !self.thread.automation && !self.thread.web_tests,
                        overlay_scrollbars: !self.thread.compositor_flags.hide_scrollbars,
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
                FrameWidget::new(layer_tree_host, self.thread.gpu_canvases.clone())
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
            let pending_input = opened.pending_input;
            let pending_input_drawn = opened.pending_input_drawn;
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
                parent: None,
                replication: FrameReplicationState::default(),
                replaces: None,
                // Script of this process opened it: the engine has its
                // opener and permitted sandboxed navigator from the open.
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
                to_browser: opened.to_browser,
                widget,
                visual_properties: VisualProperties::default(),
                view_screen_rect: None,
                window_screen_rect: None,
                screen_info: None,
                hidden: false,
                initial_focused_frame: FocusedFrameTarget::Local(opened.local_root),
                last_main_frame: 0.0,
                next_caret_blink: None,
                drag_autoscroll_scheduled: false,
                new_content_due: None,
                empty_frame_wanted: false,
                consumption_told: false,
                intersections_computed: None,
                intersections_due: None,
                resize_loop_error: false,
                animations_running: false,
                popup: None,
                popup_closed_by_press: None,
                pending_mouse_move: None,
                cursor: protocol::renderer::CursorType::Pointer,
                last_text_input_state: protocol::renderer::TextInputState::default(),
                under_mouse_pre_paints: None,
                mouse_move_acks: 0,
                pending_move_input: None,
                idle_frames_wanted: Vec::new(),
                retried_blocked_scripts: false,
                pending_input,
                pending_input_drawn,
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
                embed_epoch: 0,
                uncommitted_swapped_locals: std::collections::HashSet::new(),
            });

            if let Some(mut active) = self.active_root(opened.local_root) {
                if opened.visual_properties.viewport_size != gfx::Size::new(0, 0)
                    || opened
                        .visual_properties
                        .local_surface_id
                        .parent_sequence_number
                        != 0
                    || opened
                        .visual_properties
                        .local_surface_id
                        .child_sequence_number
                        != 0
                {
                    active.root.visual_properties = opened.visual_properties;
                    active.set_viewport();
                    if let Some(widget) = active.widget_opt() {
                        widget.layer_tree_host.set_viewport_rect_and_scale(
                            opened.visual_properties.viewport_size,
                            opened.visual_properties.device_scale_factor,
                            opened.visual_properties.local_surface_id,
                        );
                        widget.layer_tree_host.set_viewport_intersection(
                            opened.visual_properties.viewport_intersection,
                        );
                    }
                }
                if opened.hidden {
                    active.set_page_visible(false);
                } else if active.root.visual_properties.throttled {
                    active.update_compositor_visibility();
                }
                active.set_focus(opened.focused);
                active.show_initial_document();
            }
        }
    }

    /// Destroys a single `LocalRootWidget` while keeping the renderer process
    /// and any other local roots alive.
    /// `DestroyLocalRoot`. With `swap`, a main frame's proxy takes its
    /// place: its page stays, with that for its main frame.
    fn handle_destroy_local_root(
        &mut self,
        local_root: LocalFrameToken,
        swap: Option<protocol::renderer::RemoteMainFrame>,
    ) {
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
            active.release_gone_web_fonts();
            for request_id in active.thread.request_urls.take_root(local_root) {
                active.root.network_agent.did_cancel(request_id);
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = active
                    .root
                    .to_browser
                    .send(RendererHostMsg::CancelResource {
                        request_id,
                        worker: None,
                        client_gone: true,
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
        let page_id = self
            .pages
            .iter()
            .find(|p| p.token == page_token)
            .and_then(|p| p.page_id);
        match (&mut self.engine, root_frame, swap) {
            (Some(engine), Some(root_frame), Some(swap)) if let Some(page_id) = page_id => {
                let opener = swap.opener;
                let permitted_sandboxed_navigator = swap.permitted_sandboxed_navigator;
                let token = swap.token;
                drop(engine.swap_local_root_to_remote(
                    root_frame,
                    dom_api::RemoteFrameInit {
                        token,
                        devtools_token: swap.devtools_frame_token,
                        page: page_id,
                        parent: None,
                        previous_sibling: None,
                        is_main_frame: true,
                        replication: swap.replication,
                    },
                ));
                engine.set_frame_opener(FrameToken::Remote(token), opener);
                engine.set_frame_permitted_sandboxed_navigator(
                    FrameToken::Remote(token),
                    permitted_sandboxed_navigator,
                );
                self.sync_devtools_wants();
                return;
            }
            (Some(engine), Some(root_frame), _) => {
                engine.destroy_local_root(root_frame);
            }
            // No window was made of it for anything to hold: the proxy is
            // one of the page's like any the browser makes.
            (_, _, Some(swap)) => {
                self.handle_create_remote_frame(
                    page_token,
                    swap.token,
                    swap.devtools_frame_token,
                    None,
                    None,
                    true,
                    swap.replication,
                    swap.opener,
                    swap.permitted_sandboxed_navigator,
                );
                self.sync_devtools_wants();
                return;
            }
            _ => {}
        }
        if !self.local_roots.iter().any(|r| r.page == page_token)
            && let Some(pos) = self.pages.iter().position(|p| p.token == page_token)
        {
            let page = self.pages.remove(pos);
            self.pending_remote_frames
                .retain(|rf| rf.page != page_token);
            if let (Some(engine), Some(page_id)) = (&mut self.engine, page.page_id) {
                engine.close_page(page_id);
            }
        }
        self.sync_devtools_wants();
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the message's fields, as `handle_create_local_root` takes its own"
    )]
    fn handle_create_remote_frame(
        &mut self,
        page: PageToken,
        token: RemoteFrameToken,
        devtools_frame_token: DevToolsFrameToken,
        parent: Option<FrameToken>,
        previous_sibling: Option<FrameToken>,
        is_main_frame: bool,
        replication: FrameReplicationState,
        opener: Option<FrameToken>,
        permitted_sandboxed_navigator: Option<FrameToken>,
    ) {
        if !self.pages.iter().any(|p| p.token == page) {
            self.pages.push(PageState {
                token: page,
                page_id: None,
                page_hidden: false,
                page_focused: false,
                own_history_entries: OwnHistoryEntries::default(),
            });
        }
        if let Some(engine) = &mut self.engine {
            if let Some(page_state) = self.pages.iter_mut().find(|p| p.token == page) {
                let page_id = *page_state.page_id.get_or_insert_with(|| {
                    let id = engine.create_page();
                    engine.set_page_focused(id, page_state.page_focused);
                    engine.set_page_visible(id, !page_state.page_hidden);
                    id
                });
                engine.create_remote_frame(dom_api::RemoteFrameInit {
                    token,
                    devtools_token: devtools_frame_token,
                    page: page_id,
                    parent,
                    previous_sibling,
                    is_main_frame,
                    replication,
                });
                engine.set_frame_opener(FrameToken::Remote(token), opener);
                engine.set_frame_permitted_sandboxed_navigator(
                    FrameToken::Remote(token),
                    permitted_sandboxed_navigator,
                );
            }
            return;
        }
        if let Some(existing) = self
            .pending_remote_frames
            .iter_mut()
            .find(|rf| rf.token == token)
        {
            existing.page = page;
            existing.devtools_frame_token = devtools_frame_token;
            existing.parent = parent;
            existing.previous_sibling = previous_sibling;
            existing.is_main_frame = is_main_frame;
            existing.replication = replication;
            existing.opener = opener;
            existing.permitted_sandboxed_navigator = permitted_sandboxed_navigator;
            existing.crashed = false;
            return;
        }
        self.pending_remote_frames.push(PendingRemoteFrame {
            page,
            token,
            devtools_frame_token,
            parent,
            previous_sibling,
            is_main_frame,
            replication,
            opener,
            permitted_sandboxed_navigator,
            page_state: None,
            surface_id: None,
            crashed: false,
        });
    }

    fn handle_delete_remote_frame(&mut self, remote: RemoteFrameToken) {
        if let Some(engine) = &mut self.engine {
            if engine.delete_remote_frame(remote) {
                self.for_each_root(|active| {
                    active.forget_gone_frames();
                    if active.forget_remote_frame(remote) {
                        active.request_main_frame();
                    }
                });
            }
            return;
        }
        self.pending_remote_frames.retain(|rf| rf.token != remote);
    }

    fn handle_did_update_replication_state(
        &mut self,
        remote: RemoteFrameToken,
        replication: FrameReplicationState,
    ) {
        if let Some(engine) = &mut self.engine {
            engine.update_replication_state(remote, replication);
            return;
        }
        if let Some(pending) = self
            .pending_remote_frames
            .iter_mut()
            .find(|rf| rf.token == remote)
        {
            pending.replication = replication;
            pending.crashed = false;
        }
    }

    fn advance_embed_epoch(&mut self, local_root: Option<LocalFrameToken>, embed_epoch: u64) {
        let Some(token) = local_root else {
            return;
        };
        let Some(root) = self.local_roots.iter_mut().find(|r| r.token == token) else {
            return;
        };
        if embed_epoch > root.embed_epoch {
            root.embed_epoch = embed_epoch;
            if let Some(mut active) = self.active_root(token) {
                active.request_main_frame();
            }
        }
    }

    fn handle_child_frame_crashed(
        &mut self,
        local_root: Option<LocalFrameToken>,
        remote: RemoteFrameToken,
        embed_epoch: u64,
    ) {
        if let Some(engine) = &mut self.engine {
            if engine.child_frame_crashed(remote)
                && let Some(mut active) = local_root.and_then(|r| self.active_root(r))
            {
                active.request_main_frame();
            }
            self.advance_embed_epoch(local_root, embed_epoch);
            return;
        }
        if let Some(pending) = self
            .pending_remote_frames
            .iter_mut()
            .find(|rf| rf.token == remote)
        {
            pending.crashed = true;
            pending.surface_id = None;
        }
        self.advance_embed_epoch(local_root, embed_epoch);
    }

    fn handle_set_remote_frame_surface(
        &mut self,
        local_root: Option<LocalFrameToken>,
        remote: RemoteFrameToken,
        surface_id: Option<protocol::viz::SurfaceId>,
        embed_epoch: u64,
    ) {
        if let Some(engine) = &mut self.engine {
            if engine.set_remote_frame_surface(remote, surface_id)
                && let Some(mut active) = local_root.and_then(|r| self.active_root(r))
            {
                active.request_main_frame();
            }
            self.advance_embed_epoch(local_root, embed_epoch);
            return;
        }
        if let Some(pending) = self
            .pending_remote_frames
            .iter_mut()
            .find(|rf| rf.token == remote)
        {
            pending.surface_id = surface_id;
            if surface_id.is_some() {
                pending.crashed = false;
            }
        }
        self.advance_embed_epoch(local_root, embed_epoch);
    }

    /// What the browser would have sent had the main thread's request `id`
    /// failed, by the table of its kind that has it (the ids are the
    /// renderer's one count's, so one at most): an `EventSource`'s or a
    /// load's end with a network error, a blob read's `NotReadableError`, a
    /// `SharedWorker`'s `error`, an IndexedDB request's `UnknownError`, and
    /// of local root `local_root`'s (where the browser routes them) a
    /// navigation's drop and a dropdown's cancel. None for a socket's,
    /// failed in place, and for one no table has: answered, cancelled, or
    /// of a local root gone.
    fn request_failure(
        &mut self,
        local_root: Option<LocalFrameToken>,
        id: u64,
    ) -> Option<RendererMsg> {
        if self.thread.event_sources.borrow().owns_request(id) {
            let error = protocol::network::NetError::new(
                protocol::network::NetErrorCode::Failed,
                String::new(),
            );
            return Some(crate::loader::load_failure(id, None, true, error));
        }
        if let Some(failure) = self.thread.request_urls.failure(id) {
            return Some(failure);
        }
        // A socket's fails in place: its end in the browser is aborted too.
        if self.thread.websockets.borrow_mut().request_failed(id) {
            return None;
        }
        if let Some(event) = self.thread.blob_readers.borrow().request_failure(id) {
            return Some(RendererMsg::Blob {
                worker: None,
                event,
            });
        }
        if self.thread.workers.connecting(id) {
            return Some(RendererMsg::SharedWorkerError { client_id: id });
        }
        if let Some((scope_id, event)) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.indexed_db_request_failure(id))
        {
            return Some(RendererMsg::IndexedDb {
                worker: None,
                scope_id,
                event,
            });
        }
        if self
            .engine
            .as_mut()
            .is_some_and(|engine| engine.awaits_storage_estimate(id))
        {
            return Some(RendererMsg::StorageEstimate {
                request_id: id,
                worker: None,
                estimate: None,
            });
        }
        let mut active = self.active_root(local_root?)?;
        if let Some(frame) = active.navigating_frame(id) {
            return Some(RendererMsg::NavigationDropped {
                frame: protocol::FrameToken::Local(frame),
                id,
            });
        }
        // A dropdown's: as the user dismissed it.
        active
            .root
            .popup
            .is_some_and(|popup| popup.id == id)
            .then_some(RendererMsg::PopupMenuClosed {
                id,
                result: PopupMenuResult::Canceled { by_press: false },
            })
    }

    /// Returns false on shutdown.
    fn handle_message(&mut self, local_root: Option<LocalFrameToken>, msg: RendererMsg) -> bool {
        match msg {
            RendererMsg::CreateLocalRoot {
                local_root,
                devtools_frame_token,
                page,
                is_main_frame,
                parent,
                replication,
                replaces,
                opener,
                permitted_sandboxed_navigator,
                opened_by_script,
                frame_sink_id,
                visual_properties,
                hidden,
                focused,
                is_focused_frame,
            } => {
                self.handle_create_local_root(
                    local_root,
                    devtools_frame_token,
                    page,
                    is_main_frame,
                    parent,
                    replication,
                    replaces,
                    opener,
                    permitted_sandboxed_navigator,
                    opened_by_script,
                    frame_sink_id,
                    visual_properties,
                    hidden,
                    focused,
                    is_focused_frame,
                );
            }
            RendererMsg::DestroyLocalRoot {
                local_root,
                swap,
                retire_epoch,
            } => {
                self.thread.workers.forget_local_root_loaders(local_root);
                self.handle_destroy_local_root(local_root, swap.map(|swap| *swap));
                self.record_destroy_local_root_epoch(retire_epoch);
            }
            RendererMsg::CreateRemoteFrame {
                page,
                token,
                devtools_frame_token,
                parent,
                previous_sibling,
                is_main_frame,
                replication,
                opener,
                permitted_sandboxed_navigator,
            } => {
                self.handle_create_remote_frame(
                    page,
                    token,
                    devtools_frame_token,
                    parent,
                    previous_sibling,
                    is_main_frame,
                    replication,
                    opener,
                    permitted_sandboxed_navigator,
                );
            }
            RendererMsg::SwapLocalToRemote {
                frame,
                remote,
                replication,
                retire_epoch,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.swap_local_to_remote(frame, remote, replication);
                }
                self.record_frame_lifecycle_epoch(retire_epoch);
            }
            RendererMsg::SwapRemoteToLocal {
                remote,
                new_local,
                devtools_frame_token,
                sandbox,
                retire_epoch,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.swap_remote_to_local(remote, new_local, devtools_frame_token, sandbox);
                }
                self.record_frame_lifecycle_epoch(retire_epoch);
            }
            RendererMsg::DeleteRemoteFrame {
                remote,
                retire_epoch,
            } => {
                self.handle_delete_remote_frame(remote);
                self.record_frame_lifecycle_epoch(retire_epoch);
            }
            RendererMsg::RetireFrameEpoch { retire_epoch } => {
                self.record_frame_lifecycle_epoch(retire_epoch);
            }
            // The port bridge's, taken as they arrive (`RendererSender`):
            // none reaches the main thread.
            RendererMsg::PortMessage { .. }
            | RendererMsg::PortClosed { .. }
            | RendererMsg::PortReleased { .. }
            | RendererMsg::PortLane { .. } => {}
            // The IO thread's, which fills the message it was for with it:
            // none reaches the main thread.
            RendererMsg::RelayContent { .. } => {}
            // The audio output's, taken as it arrives: none reaches the main
            // thread.
            RendererMsg::AudioChannel { .. } => {}
            RendererMsg::UpdateOpener { frame, opener } => {
                if let Some(engine) = &mut self.engine {
                    engine.set_frame_opener(frame, opener);
                } else if let FrameToken::Remote(remote) = frame
                    && let Some(pending) = self
                        .pending_remote_frames
                        .iter_mut()
                        .find(|rf| rf.token == remote)
                {
                    pending.opener = opener;
                } else if let FrameToken::Local(local) = frame
                    && let Some(root) = self.local_roots.iter_mut().find(|r| r.token == local)
                {
                    root.opener = opener;
                }
            }
            RendererMsg::RemoteMainFrameState {
                remote,
                opened_by_script,
                history_length,
            } => {
                if let Some(engine) = &mut self.engine {
                    engine.set_remote_page_state(remote, opened_by_script, history_length);
                } else if let Some(pending) = self
                    .pending_remote_frames
                    .iter_mut()
                    .find(|rf| rf.token == remote)
                {
                    pending.page_state = Some((opened_by_script, history_length));
                }
            }
            RendererMsg::DidUpdateReplicationState {
                remote,
                replication,
            } => {
                self.handle_did_update_replication_state(remote, replication);
            }
            RendererMsg::ChildFrameCrashed {
                remote,
                embed_epoch,
            } => {
                self.handle_child_frame_crashed(local_root, remote, embed_epoch);
            }
            RendererMsg::SetRemoteFrameSurface {
                remote,
                surface_id,
                embed_epoch,
            } => {
                self.handle_set_remote_frame_surface(local_root, remote, surface_id, embed_epoch);
            }
            RendererMsg::SetEmbedEpoch { embed_epoch } => {
                self.advance_embed_epoch(local_root, embed_epoch);
            }
            // A window is posted to once its document is here: there is an
            // engine by then.
            RendererMsg::PostMessageEvent {
                target,
                source,
                source_origin,
                target_origin,
                message,
            } => {
                // Adopt browser-exported blob grants immediately so dropping
                // the message before an engine exists still releases them.
                let message =
                    crate::port_bridge::from_protocol(message, Some(&self.thread.blob_transport));
                if let Some(engine) = &mut self.engine {
                    engine.post_message_event(
                        target,
                        source,
                        source_origin.into_inner(),
                        target_origin.map(protocol::BoundedUrl::into_inner),
                        message,
                    );
                }
            }
            // A proxy on an `<iframe>` is made by the engine's swap: before
            // there is an engine there is none to tell of.
            RendererMsg::RemoteFrameLoading { remote, loading } => {
                if let Some(engine) = &mut self.engine {
                    engine.set_remote_frame_loading(remote, loading);
                }
            }
            RendererMsg::DispatchLoadEventForFrameOwner { remote } => {
                if let Some(engine) = &mut self.engine {
                    engine.dispatch_remote_frame_load(remote);
                }
            }
            RendererMsg::CommitNavigation {
                frame,
                loader,
                navigation_id,
                browser_request_id,
                begin_id,
                url,
                error_page,
                mime_type,
                charset,
                content_language,
                body,
                body_pipe,
                mut history,
                navigation_start,
                loaded,
                navigation_type,
                paint_holding,
                sandbox_flags,
                script_engine,
                frame_name,
                cross_origin_isolated,
                is_secure_context,
                prohibits_mixed_security_contexts,
                insecure_requests_policy,
                origin_agent_cluster,
                origin_source,
                referrer,
                referrer_policy,
                permissions_policy,
                content_security_policies,
                user_activated,
            } => {
                // Adopt browser-exported blob grants before any early return so
                // detached-root or stale commits release them cleanly.
                let history_state =
                    crate::blob::adopt_history_state(&self.thread.blob_transport, &mut history);
                // What answers the commit, made before any early return:
                // one dropped (its local root gone, or stale) tells the
                // browser its request failed.
                let answer = browser_request(
                    &self.thread.process_to_browser,
                    local_root,
                    browser_request_id,
                );
                let Some(target) = local_root else {
                    return true;
                };
                if !self.local_roots.iter().any(|r| r.token == target) {
                    return true;
                }
                self.thread.workers.record_loader_root(loader, target);
                let wasm = self.thread.script_engine.wasm_engine.is_some()
                    && script_engine == ScriptEngineKind::Wasm;
                if self.engine.is_none() {
                    self.ensure_engine(wasm);
                }
                // The frame the browser names, of whichever local root.
                let origin_document = origin_source.and_then(|token| {
                    let roots: Vec<LocalFrameToken> =
                        self.local_roots.iter().map(|root| root.token).collect();
                    roots.into_iter().find_map(|root| {
                        let mut active = self.active_root(root)?;
                        let frame = active.frame_of_token(token)?;
                        active.engine_document(frame)
                    })
                });
                let commit = document_body::NavigationCommit {
                    frame,
                    loader,
                    navigation_id,
                    begin_id,
                    origin_document,
                    url: String::from(url),
                    error_page,
                    mime_type,
                    charset,
                    content_language,
                    history,
                    history_state,
                    navigation_start,
                    loaded,
                    navigation_type,
                    paint_holding,
                    sandbox_flags,
                    cross_origin_isolated,
                    is_secure_context,
                    prohibits_mixed_security_contexts,
                    insecure_requests_policy,
                    origin_agent_cluster,
                    script_engine,
                    frame_name: frame_name.map(protocol::BoundedFrameName::into_inner),
                    referrer,
                    referrer_policy,
                    permissions_policy,
                    // Parsed again here, by the parser the browser read
                    // them with.
                    content_security_policies: content_security_policies.to_site().into(),
                    user_activated,
                    answer,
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
            RendererMsg::AddResourceTimingFromChild { frame, id, timing } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.add_resource_timing_from_child(frame, id, &timing);
                }
            }
            RendererMsg::NavigationDropped { frame, id } => {
                if let Some(frame) = frame.as_local()
                    && let Some(mut active) = local_root.and_then(|r| self.active_root(r))
                {
                    active.navigation_dropped(frame, id);
                }
            }
            RendererMsg::FrameContentSecurityPolicyViolations { frame, violations } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.report_csp_violations(frame, &violations);
                }
            }
            RendererMsg::AddMessageToConsole {
                frame,
                source,
                level,
                text,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.add_message_to_console(frame, source, level, text);
                }
            }
            RendererMsg::DeliverReport {
                request_id,
                target: protocol::reporting::ReportTarget::Frame(frame),
                report,
            } => {
                // Dropped without responding when the local root or frame is
                // gone, so the browser's pending WebDriver request fails rather
                // than hanging.
                let answer = request_id
                    .map(|id| browser_request(&self.thread.process_to_browser, local_root, id));
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r))
                    && active.deliver_report(frame, &report)
                    && let Some(answer) = answer
                {
                    answer.respond(|request_id| RendererHostMsg::ReportDelivered { request_id });
                }
            }
            RendererMsg::CommitSameDocumentNavigation {
                frame,
                navigation_id,
                browser_request_id,
                document,
                url,
                mut history,
            } => {
                // Adopt browser-exported blob grants before any early return so
                // rejected traversals release them cleanly.
                let history_state =
                    crate::blob::adopt_history_state(&self.thread.blob_transport, &mut history);
                // Dropped with its local root gone, the browser hears the
                // request failed.
                let answer = browser_request(
                    &self.thread.process_to_browser,
                    local_root,
                    browser_request_id,
                );
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.commit_same_document_traversal(
                        frame,
                        navigation_id,
                        document,
                        &url,
                        history,
                        history_state,
                        answer,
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
            // The browser holds the load at the redirect till it hears:
            // followed here, or cancelled already. A request in no table
            // was answered, or cancelled (`CancelResource` sent as it was
            // taken out, as with every request of a local root that goes),
            // or is an `EventSource`'s, whose redirects the browser follows
            // itself; one in the table is of a local root that is here.
            RendererMsg::ReceivedRedirect {
                request_id,
                worker: None,
                redirect,
            } => {
                if let Some(owner) = self.thread.request_urls.owner(request_id) {
                    let active = self.active_root(owner);
                    debug_assert!(
                        active.is_some(),
                        "request {request_id} in flight outlived its local root"
                    );
                    // One its document's policy refuses ends as a load
                    // the browser refused would: by the response its
                    // kind waits for.
                    if let Some(mut active) = active
                        && let Some(code) = active.did_receive_redirect(request_id, &redirect)
                        && let Some(refusal) = self.thread.request_urls.refusal(request_id, code)
                    {
                        return self.handle_message(local_root, refusal);
                    }
                }
            }
            RendererMsg::ResourceResponse {
                request_id,
                worker: None,
                result,
            } => {
                let end = LoadEnd::of_result(&result);
                self.thread.request_urls.timings.ended(request_id, &end);
                documents::add_ended_loads(&self.thread, &mut self.engine);
                if let Some((owner, asked)) = self.thread.request_urls.answered(request_id)
                    && let Some(mut active) = self.active_root(owner)
                {
                    // A player's is one that was never sent: the others come as
                    // a head and a body.
                    if let Some(player) = active.thread.media_players.of(request_id) {
                        let end = result.map(|response| response.encoded_body_length);
                        active.did_receive_media_end(&player, request_id, None, end);
                    } else {
                        active.did_receive_resource(request_id, asked, result);
                    }
                }
            }
            // A streaming one's: the IO thread takes those whose body it
            // collects.
            RendererMsg::ResourceResponseHead {
                request_id,
                worker: None,
                head,
                body_pipe,
                ..
            } => {
                let es_conn = self
                    .thread
                    .event_sources
                    .borrow_mut()
                    .respond(request_id, &head);
                if let Some(connection_id) = es_conn {
                    if let Some(engine) = self.engine.as_mut() {
                        let accepted = engine.dom_mut().mutate(|cx| {
                            dom_api::event_source_response_head(cx, connection_id, *head)
                        });
                        if accepted {
                            self.thread
                                .event_sources
                                .borrow_mut()
                                .attach_pipe(connection_id, body_pipe);
                        }
                        self.send_harness_results();
                    } else {
                        self.thread
                            .event_sources
                            .borrow_mut()
                            .handle_command(dom::EventSourceCommand::Cancel { connection_id });
                    }
                } else if let Some(owner) = self.thread.request_urls.owner(request_id)
                    && let Some(mut active) = self.active_root(owner)
                {
                    active.did_receive_resource_head(request_id, head, body_pipe);
                }
            }
            RendererMsg::ResourceComplete {
                request_id,
                worker: None,
                status,
            } => {
                if self.thread.event_sources.borrow().owns_request(request_id) {
                    let completed = self
                        .thread
                        .event_sources
                        .borrow_mut()
                        .on_complete(request_id, status);
                    if let Some((connection_id, status)) = completed
                        && let Some(engine) = self.engine.as_mut()
                    {
                        engine.dom_mut().mutate(|cx| {
                            dom_api::event_source_complete(cx, connection_id, status.error);
                        });
                        self.send_harness_results();
                    }
                } else if let Some(owner) = self.thread.request_urls.owner(request_id) {
                    if let Some(mut active) = self.active_root(owner) {
                        active.did_receive_resource_complete(request_id, status);
                    } else {
                        self.thread
                            .inline_fetch_heads
                            .borrow_mut()
                            .remove(&request_id);
                        if let Some(fetch_id) = self
                            .thread
                            .keepalive_fetches
                            .borrow_mut()
                            .remove(&request_id)
                            && let Some(engine) = self.engine.as_mut()
                        {
                            engine.fetch_keepalive_finished(fetch_id);
                        }
                        match crate::fetch_stream::FetchStreamManager::on_complete(
                            &self.thread.fetch_streams,
                            request_id,
                            status,
                        ) {
                            crate::fetch_stream::FetchCompleteOutcome::Ready(event) => {
                                if let Some(engine) = self.engine.as_mut() {
                                    engine.fetch_stream_event(request_id, event);
                                }
                            }
                            crate::fetch_stream::FetchCompleteOutcome::Deferred => {}
                            crate::fetch_stream::FetchCompleteOutcome::Unknown => {
                                self.thread.request_urls.answered(request_id);
                            }
                        }
                    }
                }
            }
            // What the browser found of the policies of an `EventSource`'s
            // document at a redirect of its request it followed: told as
            // of its document, before the load's end comes. One for a
            // request no longer here goes.
            RendererMsg::ContentSecurityPolicyViolations {
                request_id,
                worker: None,
                violations,
            } => {
                let connection = self
                    .thread
                    .event_sources
                    .borrow()
                    .connection_for_request(request_id);
                if let Some(connection_id) = connection
                    && let Some(engine) = self.engine.as_mut()
                {
                    let violations = violations
                        .iter()
                        .filter_map(WireCspViolation::to_site)
                        .collect();
                    engine.dom_mut().mutate(|cx| {
                        cx.report_event_source_csp_violations(connection_id, violations);
                    });
                }
            }
            // A worker's go to its thread (`RendererSender::send`).
            RendererMsg::ReceivedRedirect {
                worker: Some(_), ..
            }
            | RendererMsg::ContentSecurityPolicyViolations {
                worker: Some(_), ..
            }
            | RendererMsg::ResourceResponse {
                worker: Some(_), ..
            }
            | RendererMsg::ResourceResponseHead {
                worker: Some(_), ..
            }
            | RendererMsg::ResourceComplete {
                worker: Some(_), ..
            }
            | RendererMsg::Blob {
                worker: Some(_), ..
            }
            | RendererMsg::WebSocket {
                worker: Some(_), ..
            }
            | RendererMsg::StorageEstimate {
                worker: Some(_), ..
            }
            | RendererMsg::BroadcastChannel { .. }
            | RendererMsg::DedicatedWorkerScript { .. }
            | RendererMsg::SharedWorkerConnect { .. }
            | RendererMsg::DeliverReport {
                target: protocol::reporting::ReportTarget::Worker(_),
                ..
            } => {}
            RendererMsg::IndexedDb {
                worker: Some(_),
                event,
                ..
            } => {
                crate::blob::drop_unadopted_idb_event(Some(&self.thread.blob_transport), event);
            }
            RendererMsg::CreateSharedWorker(init) => {
                self.thread.shared_workers.create(*init);
            }
            RendererMsg::TerminateSharedWorker { worker } => {
                self.thread.shared_workers.terminate(worker);
            }
            RendererMsg::SharedWorkerError { client_id } => {
                self.thread.workers.connected(client_id);
                if let Some(engine) = self.engine.as_mut() {
                    engine.shared_worker_error(client_id);
                    self.send_harness_results();
                }
            }
            RendererMsg::SharedWorkerConnected { client_id } => {
                self.thread.workers.connected(client_id);
            }
            // A part of its connection: it still waits.
            RendererMsg::SharedWorkerContentSecurityPolicyViolations {
                client_id,
                violations,
            } => {
                if let Some(engine) = self.engine.as_mut() {
                    let violations = violations
                        .iter()
                        .filter_map(WireCspViolation::to_site)
                        .collect();
                    engine.shared_worker_csp_violations(client_id, violations);
                }
            }
            RendererMsg::IndexedDb {
                worker: None,
                scope_id,
                event,
            } => {
                self.thread
                    .idb_throttle
                    .borrow_mut()
                    .on_client_event(scope_id, &event);
                let adopted =
                    crate::blob::adopt_idb_client_event(Some(&self.thread.blob_transport), event);
                if let Some(engine) = self.engine.as_mut() {
                    engine.indexed_db_event(scope_id, adopted);
                    self.send_harness_results();
                }
            }
            RendererMsg::StorageEstimate {
                request_id,
                worker: None,
                estimate,
            } => {
                if let Some(engine) = self.engine.as_mut() {
                    engine.storage_estimate(request_id, estimate);
                    self.send_harness_results();
                }
            }
            RendererMsg::WebSocket {
                worker: None,
                event,
            } => {
                let ws_events = self.thread.websockets.borrow_mut().on_client_event(event);
                if let Some(engine) = self.engine.as_mut()
                    && !ws_events.is_empty()
                {
                    engine.dom_mut().mutate(|cx| {
                        for (socket_id, ev) in ws_events {
                            cx.queue_websocket_event(socket_id, ev);
                        }
                    });
                }
            }
            RendererMsg::Blob {
                worker: None,
                event,
            } => {
                let dispatch = crate::blob::BlobReaderManager::on_client_event(
                    &self.thread.blob_readers,
                    event,
                );
                if let Some(engine) = self.engine.as_mut() {
                    match dispatch {
                        crate::blob::BlobDispatch::None => {}
                        crate::blob::BlobDispatch::Read(read_id, event) => {
                            if crate::websocket::WebSocketManager::owns_blob_read(read_id) {
                                let ws_events = self
                                    .thread
                                    .websockets
                                    .borrow_mut()
                                    .on_blob_read_event(read_id, event);
                                if !ws_events.is_empty() {
                                    engine.dom_mut().mutate(|cx| {
                                        for (socket_id, ev) in ws_events {
                                            cx.queue_websocket_event(socket_id, ev);
                                        }
                                    });
                                }
                            } else {
                                engine.blob_read_event(read_id, event);
                                self.send_harness_results();
                            }
                        }
                        crate::blob::BlobDispatch::TestBlob { request_id, blob } => {
                            engine.test_blob_acquired(request_id, blob);
                            self.send_harness_results();
                        }
                    }
                }
            }
            RendererMsg::UpdateVisualProperties(props) => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    let prev_intersection = active.root.visual_properties.viewport_intersection;
                    let prev_throttled = active.root.visual_properties.throttled;
                    active.root.visual_properties = props;
                    active.set_viewport();
                    if let Some(widget) = active.widget_opt() {
                        widget.layer_tree_host.set_viewport_rect_and_scale(
                            props.viewport_size,
                            props.device_scale_factor,
                            props.local_surface_id,
                        );
                        widget
                            .layer_tree_host
                            .set_viewport_intersection(props.viewport_intersection);
                    }
                    active.update_compositor_visibility();
                    let shown_changed = prev_intersection != props.viewport_intersection
                        || prev_throttled != props.throttled;
                    if shown_changed {
                        active.synchronize_child_visual_properties();
                    }
                    active.request_main_frame();
                    // The implicit root of this frame's observers changed.
                    if shown_changed && !active.root.is_main_frame && !active.root.hidden {
                        active.update_intersections_now();
                    }
                }
            }
            RendererMsg::StopFrameLoading { frame } => {
                if let Some(engine) = &mut self.engine {
                    engine.stop_frame_loading(frame);
                }
            }
            RendererMsg::UpdateScreenRects {
                view_screen_rect,
                window_screen_rect,
                screen_info,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.root.view_screen_rect = Some(view_screen_rect);
                    active.root.window_screen_rect = Some(window_screen_rect);
                    active.root.screen_info =
                        screen_info.map(protocol::renderer::ScreenInfo::sanitized);
                    if active.set_viewport() {
                        active.notify_screen_orientation_change();
                    }
                }
            }
            // Each of the browser's requests below is answered by a
            // responder made before the local root is looked up: one
            // dropped (its local root gone) tells the browser it failed.
            RendererMsg::RequestVisualState { request_id } => {
                let answer =
                    browser_request(&self.thread.process_to_browser, local_root, request_id);
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.request_visual_state(answer);
                }
            }
            RendererMsg::RequestIdleFrame { request_id } => {
                let answer =
                    browser_request(&self.thread.process_to_browser, local_root, request_id);
                if !self.thread.web_tests {
                    tracing::warn!("RequestIdleFrame without RendererFlags::web_tests; ignored");
                } else if let Some(active) = local_root.and_then(|r| self.active_root(r)) {
                    active.root.idle_frames_wanted.push(answer);
                }
            }
            RendererMsg::WebDriver {
                request_id,
                frame,
                command,
            } => {
                let answer =
                    browser_request(&self.thread.process_to_browser, local_root, request_id);
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.webdriver(answer, frame.as_deref(), command);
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
                if let Some(root_token) = local_root {
                    let page_and_changed = self.active_root(root_token).map(|mut active| {
                        let page = active.page.token;
                        let changed = active.set_focus(focused);
                        (page, changed)
                    });
                    // When multiple local roots of the same page share this
                    // renderer process (e.g. A-B-A), `page_focused` flips once
                    // on the first message; request a main frame on every
                    // sibling local root too so `:window-inactive`, selection,
                    // and caret repaint everywhere.
                    if let Some((page, true)) = page_and_changed {
                        let siblings: Vec<LocalFrameToken> = self
                            .local_roots
                            .iter()
                            .filter(|r| r.page == page && r.token != root_token)
                            .map(|r| r.token)
                            .collect();
                        for sibling in siblings {
                            if let Some(mut active) = self.active_root(sibling) {
                                active.request_main_frame();
                            }
                        }
                    }
                }
            }
            RendererMsg::ScrollRectToVisible {
                remote,
                rect,
                params,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.scroll_remote_frames_rect_to_visible(remote, rect, params);
                }
            }
            RendererMsg::UpdateUserActivationState { frame, update } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.update_user_activation(frame, update);
                }
            }
            RendererMsg::SetFocusedFrame { target } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.set_focused_frame(target);
                }
            }
            RendererMsg::ClearSelection => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.clear_selection();
                }
            }
            RendererMsg::AdvanceFocus {
                request_id,
                from,
                reverse,
            } => {
                let answer =
                    browser_request(&self.thread.process_to_browser, local_root, request_id);
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.advance_focus(answer, from, reverse);
                }
            }
            RendererMsg::PopupMenuClosed { id, result } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r))
                    && let Some(popup) = active.root.popup.take_if(|popup| popup.id == id)
                {
                    active.close_popup(popup.select, result);
                    active.handle_popup_requests();
                    active.request_next_frame_if_dom_changed();
                    active.send_harness_results();
                }
            }
            RendererMsg::HitTestAt { request_id, point } => {
                let answer =
                    browser_request(&self.thread.process_to_browser, local_root, request_id);
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.run_hit_test_at(answer, point);
                }
            }
            RendererMsg::DeliverClipboardPaste { token, payload } => {
                let answer = browser_request(&self.thread.process_to_browser, local_root, token.0);
                let text = payload.and_then(|p| p.into_utf8().ok());
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_clipboard_paste(answer, text.as_deref());
                }
            }
            RendererMsg::EnterFullscreen {
                generation,
                frame,
                target,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_enter_fullscreen(generation, frame, target);
                }
            }
            RendererMsg::FullscreenRejected { request_id, frame } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_fullscreen_rejected(request_id, frame);
                }
            }
            RendererMsg::ExitFullscreen {
                request_id,
                generation,
                frame,
                clear_all,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_exit_fullscreen(request_id, generation, frame, clear_all);
                }
            }
            RendererMsg::StorageAccessResult {
                request_id,
                frame,
                granted,
                consume_activation,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_storage_access_result(
                        request_id,
                        frame,
                        granted,
                        consume_activation,
                    );
                }
            }
            RendererMsg::PermissionStatus {
                request_id,
                frame,
                state,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_permission_status(request_id, frame, state);
                }
            }
            RendererMsg::ClipboardTextWritten {
                request_id,
                frame,
                written,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_clipboard_text_written(request_id, frame, written);
                }
            }
            RendererMsg::ClipboardText {
                request_id,
                frame,
                result,
            } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_clipboard_text(request_id, frame, result);
                }
            }
            RendererMsg::PermissionChanged { frame, name, state } => {
                if let Some(mut active) = local_root.and_then(|r| self.active_root(r)) {
                    active.handle_permission_changed(frame, name, state);
                }
            }
            // A request of the main thread's failed, which isn't a call:
            // the request's own table says what it was, and its failure is
            // what the browser would have sent for it.
            RendererMsg::RequestFailed {
                id, worker: None, ..
            } => {
                self.thread.idb_throttle.borrow_mut().on_request_failed(id);
                if let Some(failure) = self.request_failure(local_root, id) {
                    return self.handle_message(local_root, failure);
                }
            }
            // The sender puts it aside for the call waiting for it (or a
            // worker's thread's).
            RendererMsg::RequestFailed { .. }
            | RendererMsg::StorageAreaOpened { .. }
            | RendererMsg::Cookies { .. }
            | RendererMsg::CookiesEnabled { .. }
            | RendererMsg::FontFamily { .. }
            | RendererMsg::FontFallback { .. }
            | RendererMsg::FontFiles { .. }
            | RendererMsg::FontUniqueName { .. }
            | RendererMsg::NewWindowCreated { .. }
            | RendererMsg::ModalDialogClosed { .. }
            | RendererMsg::SyncResourceResponse { .. } => {}
            RendererMsg::StorageAreaChangeFailed {
                area,
                key,
                value,
                acked_pending,
            } => {
                if let Some(engine) = self.engine.as_mut() {
                    engine.storage_change_failed(
                        area,
                        &key,
                        value.map(protocol::BoundedStorageString::into_inner),
                        acked_pending,
                    );
                }
            }
            RendererMsg::StorageAreaChanged {
                area,
                change,
                old_value,
                changed,
                url,
                source,
                acked_pending,
            } => {
                if let Some(engine) = self.engine.as_mut() {
                    let mutation = match change {
                        protocol::renderer::StorageChange::Set { key, value } => {
                            dom::StorageMutation::Set {
                                key: key.into_inner(),
                                value: value.into_inner(),
                            }
                        }
                        protocol::renderer::StorageChange::Remove { key } => {
                            dom::StorageMutation::Remove {
                                key: key.into_inner(),
                            }
                        }
                        protocol::renderer::StorageChange::Clear => dom::StorageMutation::Clear,
                    };
                    engine.storage_area_changed(
                        area,
                        mutation,
                        old_value.map(protocol::BoundedStorageString::into_inner),
                        changed,
                        String::from(url),
                        source,
                        acked_pending,
                    );
                }
            }
            RendererMsg::ClearMemoryCache { origin } => {
                if let Ok(url) = url::Url::parse(origin.as_str()) {
                    let origin = url.origin();
                    if origin.is_tuple() {
                        if let Some(engine) = self.engine.as_mut() {
                            engine.clear_loaded_for_origin(&origin);
                        }
                        self.thread
                            .web_fonts
                            .borrow_mut()
                            .clear_loaded_cache_for_origin(&origin);
                    }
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
        let fullscreen_events = self.has_pending_fullscreen_events();
        let scroll_work = self.has_smooth_or_pending_scroll_events();
        let extra = animation_frames
            || self.root.resize_loop_error
            || animations
            || fullscreen_events
            || scroll_work
            || self.root.pending_mouse_move.is_some();
        let Some(widget) = self.widget_opt() else {
            return false;
        };
        let needs = widget.needs_begin_main_frame || extra;
        widget.layer_tree_host.set_needs_begin_main_frame(needs);
        needs
    }

    /// Answers `answers` with the next frame that goes to Viz; a frame the
    /// compositor never swaps (it shut down) drops them, which tells the
    /// browser they failed.
    fn request_idle_frame(&mut self, answers: Vec<Responder<BrowserSender>>) {
        self.request_main_frame();
        self.widget()
            .pending_visual_states
            .push(SwapPromise::new(move |frame_token| {
                for answer in answers {
                    answer.respond(|request_id| RendererHostMsg::IdleFrameReady {
                        request_id,
                        frame_token,
                    });
                }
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
        // No frame comes while throttled: what one would have computed of
        // the observers' intersections is computed in a task of its own.
        if !self.root.hidden
            && self.root.visual_properties.throttled
            && self.root.intersections_due.is_none()
        {
            let now = self.thread.clock.now();
            self.root.intersections_due = Some(now);
            self.post_intersections(now);
        }
    }

    fn commit_timing(
        &self,
        url: &str,
        mime_type: &str,
        loaded: Option<&protocol::renderer::NavigationLoad>,
        navigation_type: protocol::renderer::FrameLoadType,
        time_origin: f64,
    ) -> NavigationTiming {
        use protocol::renderer::FrameLoadType;
        let url = Url::parse(url).unwrap_or_else(|_| Url::parse("about:blank").unwrap());
        let load = loaded.map(|loaded| crate::navigation_timing::DocumentLoad {
            url: &url,
            timing: loaded.timing,
            response_end: None,
            redirects: loaded.redirects,
            protocol: &loaded.protocol,
            status: loaded.status,
            mime_type,
            content_encoding: loaded.content_encoding.as_deref(),
            server_timing: loaded.server_timing.as_deref(),
            cache_state: loaded.cache_state,
        });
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
            ("fetchStart", timing.resource.fetch_start),
            ("responseEnd", timing.resource.response_end),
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
        let _part = memory::part(Part::Dom);
        let document_body::NavigationCommit {
            frame,
            loader,
            navigation_id,
            begin_id,
            origin_document,
            url,
            error_page,
            mime_type,
            charset,
            content_language,
            history,
            history_state,
            navigation_start,
            loaded,
            navigation_type,
            paint_holding,
            sandbox_flags,
            cross_origin_isolated,
            is_secure_context,
            prohibits_mixed_security_contexts,
            insecure_requests_policy,
            origin_agent_cluster,
            script_engine,
            frame_name,
            referrer,
            referrer_policy,
            permissions_policy,
            content_security_policies,
            user_activated,
            answer,
        } = commit;
        let time_origin = self
            .thread
            .clock
            .before_now(ipc::TimeTicks::now().saturating_since(navigation_start));
        let document_url = if error_page {
            protocol::renderer::ERROR_PAGE_URL.to_owned()
        } else {
            url.clone()
        };
        let is_local_root = Some(frame) == self.root.render_frames.top_local_token();
        let is_main_frame = is_local_root && self.root.is_main_frame;
        let timing = self.commit_timing(
            &document_url,
            &mime_type,
            loaded.as_deref(),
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
        let committed = if is_local_root {
            let origin_source = begin_id
                .zip(self.root.render_frames.top())
                .zip(self.engine.as_mut())
                .and_then(|((id, top), engine)| engine.take_navigation(top, Some(id)))
                .and_then(|asked| asked.origin_source)
                .or(origin_document);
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
                history_state,
                time_origin,
                timing,
                loader,
                navigation_type,
                sandbox_flags,
                cross_origin_isolated,
                is_secure_context,
                prohibits_mixed_security_contexts,
                insecure_requests_policy,
                origin_agent_cluster,
                script_engine,
                frame_name.as_deref(),
                &referrer,
                referrer_policy,
                &permissions_policy,
                &content_security_policies,
                user_activated,
                answer,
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
                    answer,
                    time_origin,
                    timing,
                    content_language: content_language.as_deref(),
                    navigation_id,
                    token: frame,
                    url,
                    origin_source: None,
                    history,
                    history_state,
                    navigation_type,
                    loader,
                    sandbox: sandbox_flags,
                    cross_origin_isolated,
                    is_secure_context,
                    prohibits_mixed_security_contexts,
                    insecure_requests_policy,
                    origin_agent_cluster,
                    referrer: &referrer,
                    referrer_policy,
                    permissions_policy: &permissions_policy,
                    content_security_policies: &content_security_policies,
                    user_activated,
                },
            )
        };
        if committed && is_main_frame && !paint_holding {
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

    fn effective_compositor_visible(&self) -> bool {
        !self.root.hidden && !self.root.visual_properties.throttled
    }

    fn update_compositor_visibility(&mut self) {
        let visible = self.effective_compositor_visible();
        if let Some(widget) = self.widget_opt() {
            widget.layer_tree_host.set_visible(visible);
        }
        if let Some((_, frame)) = documents::engine_frame(self.engine, self.root.root_frame)
            && let Some(due) = frame.view.set_visible(visible, Instant::now())
        {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::AnimatedImage(token), due);
        }
        self.post_progress_bars();
        if !visible {
            self.dispatch_mouse_move();
            if let Some(widget) = self.widget_opt() {
                for ack in widget.pending_input_acks.drain(..) {
                    ack.did_not_swap();
                }
            }
        }
    }

    fn set_page_visible(&mut self, visible: bool) {
        self.root.hidden = !visible;
        self.update_compositor_visibility();
        if !self.root.is_main_frame || self.page.page_hidden == !visible {
            return;
        }
        self.page.page_hidden = !visible;
        if let (Some(engine), Some(page)) = (self.engine.as_mut(), self.page.page_id) {
            engine.set_page_visible(page, visible);
            self.request_next_frame_if_dom_changed();
        }
    }

    fn request_visual_state(&mut self, answer: Responder<BrowserSender>) {
        let promise = visual_state_promise(answer);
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
        history_state: Option<dom::StoredSerializedValue>,
        time_origin: f64,
        timing: NavigationTiming,
        loader: u64,
        navigation_type: protocol::renderer::FrameLoadType,
        sandbox: protocol::sandbox::SandboxFlags,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        prohibits_mixed_security_contexts: bool,
        insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
        origin_agent_cluster: bool,
        script_engine: ScriptEngineKind,
        frame_name: Option<&str>,
        referrer: &str,
        referrer_policy: protocol::network::ReferrerPolicy,
        permissions_policy: &protocol::permissions_policy::WirePermissionsPolicy,
        content_security_policies: &Arc<[site::csp::Policy]>,
        user_activated: bool,
        answer: Responder<BrowserSender>,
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
            history_state,
            time_origin,
            &timing,
            loader,
            navigation_type,
            sandbox,
            cross_origin_isolated,
            is_secure_context,
            prohibits_mixed_security_contexts,
            insecure_requests_policy,
            origin_agent_cluster,
            script_engine,
            frame_name,
            referrer,
            referrer_policy,
            permissions_policy,
            content_security_policies,
            user_activated,
            answer,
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
        if !self.root.hidden && self.root.visual_properties.throttled {
            self.update_throttled_intersections();
        } else {
            self.request_main_frame();
        }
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
        if !frame.view.has_caret() {
            self.root.next_caret_blink = None;
            return;
        }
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

    fn advance_animated_images(&mut self) {
        if !self.effective_compositor_visible() {
            return;
        }
        let Some((dom, frame)) = documents::engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        let (changed, next_due) = frame.view.advance_animated_images(dom, Instant::now());
        if let Some(due) = next_due {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::AnimatedImage(token), due);
        }
        if changed {
            self.request_main_frame();
        }
    }

    fn advance_progress_bars(&mut self) {
        let Some((_, frame)) = documents::engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        if frame.view.advance_progress_bars(Instant::now()) {
            self.request_main_frame();
        }
        self.post_progress_bars();
    }

    /// Posts the next move of the progress bars that are seen, if any is.
    fn post_progress_bars(&mut self) {
        if let Some((_, frame)) = documents::engine_frame(self.engine, self.root.root_frame)
            && let Some(due) = frame.view.next_progress_bar_due()
        {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::ProgressBars(token), due);
        }
    }

    fn set_focus(&mut self, focused: bool) -> bool {
        self.set_page_focused(focused)
    }

    fn advance_focus(
        &mut self,
        answer: Responder<BrowserSender>,
        from: protocol::renderer::AdvanceFocusFrom,
        reverse: bool,
    ) {
        self.advance_focus_in_document(answer, from, reverse);
    }

    fn handle_forwarded_input(
        &mut self,
        event: InputEvent,
        document: Option<DocumentId>,
        cancelable: bool,
    ) {
        let current = self.frame_document_id();
        // Input aimed at a document the frame no longer shows (the one
        // before, kept on the screen till the new one is drawn: what a
        // person clicked) is dropped, as Blink drops input while it defers
        // a new document's commits; automation's isn't (chromedriver starts
        // Chrome with `--allow-pre-commit-input`): its input is meant for
        // the document it found loaded, which may not be drawn yet.
        let stale = (document.is_none() || document != current) && !self.thread.automation;
        if stale && !matches!(event, InputEvent::MouseMove { .. } | InputEvent::MouseLeave) {
            self.dispatch_mouse_move();
            tracing::debug!(
                ?event,
                ?document,
                ?current,
                "dropping input aimed at another document"
            );
            let wheel_outcome = matches!(
                event,
                InputEvent::MouseWheel { .. } | InputEvent::BubbledScroll { .. }
            )
            .then_some(protocol::renderer::WheelScrollOutcome::Consumed);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.root.to_browser.send(RendererHostMsg::InputEventAck {
                frame_token: None,
                wheel_outcome,
                key_scroll: None,
            });
            return;
        }
        let requests = self.widget().main_frame_requests;
        let is_move = matches!(event, InputEvent::MouseMove { .. });
        let (wheel_outcome, key_scroll) = self.handle_input_event(event, cancelable);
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
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.root.to_browser.send(RendererHostMsg::InputEventAck {
                frame_token: None,
                wheel_outcome,
                key_scroll,
            });
            return;
        }
        let to_browser = self.root.to_browser.clone();
        self.widget()
            .pending_input_acks
            .push(SwapPromise::input_ack(move |frame_token| {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = to_browser.send(RendererHostMsg::InputEventAck {
                    frame_token,
                    wheel_outcome,
                    key_scroll,
                });
            }));
    }

    fn handle_input_event(
        &mut self,
        event: InputEvent,
        cancelable: bool,
    ) -> (
        Option<protocol::renderer::WheelScrollOutcome>,
        Option<protocol::renderer::KeyScrollBubble>,
    ) {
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
            return (None, None);
        }
        self.dispatch_mouse_move();
        match event {
            InputEvent::MouseWheel { .. } | InputEvent::BubbledScroll { .. } => {
                (self.handle_wheel(&event, cancelable, true), None)
            }
            InputEvent::Key(_) | InputEvent::BubbledKeyScroll { .. } => {
                (None, self.handle_key_or_bubbled_scroll(&event))
            }
            InputEvent::ImePreedit { .. } | InputEvent::ImeCommit { .. } => {
                self.handle_ime(&event);
                (None, None)
            }
            _ => {
                self.handle_input(&event);
                (None, None)
            }
        }
    }

    fn dispatch_wheel_only(&mut self, event: InputEvent, document: Option<DocumentId>) {
        let current = self.frame_document_id();
        if !matches!(event, InputEvent::MouseWheel { .. }) {
            return;
        }
        // As `handle_forwarded_input`: automation's goes to the document
        // shown now.
        if (document.is_none() || document != current) && !self.thread.automation {
            return;
        }
        self.dispatch_mouse_move();
        let _ = self.handle_wheel(&event, false, false);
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
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.root.to_browser.send(RendererHostMsg::InputEventAck {
                frame_token: None,
                wheel_outcome: None,
                key_scroll: None,
            });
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

    /// Request `request_id` reached `redirect`, which the browser follows
    /// once told to: whether it was. One whose document's Content
    /// Security Policy refuses where it leads isn't (Blink's
    /// `ResourceLoader::WillFollowRedirect` asks `CanRequest` of the new
    /// URL): the browser's load is stopped, and the caller ends the
    /// request as refused.
    fn did_receive_redirect(
        &mut self,
        request_id: u64,
        redirect: &RedirectInfo,
    ) -> Option<protocol::network::NetErrorCode> {
        if let Some(code) = self.redirect_refusal(request_id, redirect) {
            // Refused whether or not the browser hears: one that is gone
            // has no load left to stop.
            match self.root.to_browser.send(RendererHostMsg::CancelResource {
                request_id,
                worker: None,
                client_gone: false,
            }) {
                Ok(()) | Err(_) => {}
            }
            return Some(code);
        }
        self.root.network_agent.did_redirect(request_id, redirect);
        self.thread
            .request_urls
            .timings
            .redirected(request_id, &redirect.response);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.root.to_browser.send(RendererHostMsg::FollowRedirect {
            request_id,
            worker: None,
        });
        None
    }

    /// Whether a media element's file is somewhere else now than where it was,
    /// or else evaluates Fetch §4.1 redirect security policies (CSP first, then Mixed
    /// Content Level 2) for the document that sent `request_id`, returning the
    /// refusing `NetErrorCode` when blocked.
    fn redirect_refusal(
        &mut self,
        request_id: u64,
        redirect: &RedirectInfo,
    ) -> Option<protocol::network::NetErrorCode> {
        let player = self.thread.media_players.of(request_id);
        if let Some(player) = &player
            && !player.may_be_redirected_to(&redirect.new_url)
        {
            return Some(protocol::network::NetErrorCode::UnsafeRedirect);
        }
        let engine = self.engine.as_mut()?;
        let dom = engine.dom_mut();
        let sent = dom.sent_request(request_id).or_else(|| {
            if let Some(player) = &player {
                return Some(dom::SentRequest {
                    document: player.playback.document,
                    destination: site::csp::RequestDestination::Media,
                    resource_kind: player.resource_kind(),
                    metadata: site::csp::FetchMetadata::default(),
                    url: player.url(),
                });
            }
            let fonts = self.thread.web_fonts.borrow();
            let (document, url) = fonts.requester_of(request_id)?;
            Some(dom::SentRequest {
                document,
                destination: site::csp::RequestDestination::Font,
                resource_kind: site::mixed_content::ResourceKind::Font,
                metadata: site::csp::FetchMetadata::default(),
                url: url.to_owned(),
            })
        })?;
        let pre_upgrade_url = redirect.insecure_scheme_was_upgraded.then(|| {
            url::Url::parse(&redirect.new_url)
                .ok()
                .and_then(|u| site::mixed_content::downgrade_https_url_to_http(&u))
                .map(String::from)
        });
        let pre_upgrade_url = pre_upgrade_url.flatten();
        dom.mutate(|cx| {
            let document = cx.node_by_id(sent.document)?;
            let at = dom::CspContext::document(document);
            if !cx.csp_allows_redirect_with_pre_upgrade(
                at,
                sent.destination,
                &sent.metadata,
                &sent.url,
                &redirect.new_url,
                pre_upgrade_url.as_deref(),
            ) {
                Some(protocol::network::NetErrorCode::BlockedByCsp)
            } else if !cx.mixed_content_allows_redirect(
                at,
                sent.resource_kind,
                &sent.url,
                &redirect.new_url,
            ) {
                Some(protocol::network::NetErrorCode::BlockedByMixedContent)
            } else {
                None
            }
        })
    }

    fn log_load(&self, request_id: u64, url: Option<&str>, result: &LoadResult) {
        let text = match result {
            Ok(response) if response.head.status >= 400 => {
                status_message(response.head.status, &response.head.status_text)
            }
            Ok(_) => return,
            // What a policy refused, the console was told as it refused.
            Err(error)
                if matches!(
                    error.code,
                    protocol::network::NetErrorCode::BlockedByOrb
                        | protocol::network::NetErrorCode::BlockedByCsp
                        | protocol::network::NetErrorCode::BlockedByMixedContent
                ) =>
            {
                return;
            }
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
        let _part = memory::part(Part::Dom);
        self.root.network_agent.did_finish(request_id, &result);
        let url = asked.or_else(|| {
            let dom = self.engine.as_mut()?.dom_mut();
            dom.sent_fetch(request_id)
                .map(|sent| sent.url)
                .or_else(|| dom.sent_image(request_id).map(|sent| sent.key.url))
                .or_else(|| dom.sent_script(request_id).map(|sent| sent.url))
                .or_else(|| dom.sent_sheet(request_id).map(|sent| sent.url))
        });
        if let Some((key, frame, charset)) = self.root.css_refetches.remove(&request_id) {
            self.log_load(request_id, url.as_deref(), &result);
            self.css_refetched(key, frame, charset, &result);
            return;
        }
        self.log_load(request_id, url.as_deref(), &result);
        self.record_resource(request_id, url.as_deref(), &result);
        self.resource(request_id, url.as_deref(), &result);
    }

    fn begin_main_frame(&mut self, args: BeginFrameArgs) {
        let _span = trace_event::trace_event!("ProxyMain::BeginMainFrame");
        self.root.last_main_frame = self.thread.clock.now();
        let interval = Duration::try_from_secs_f64(args.interval_ms / 1000.0);
        self.thread
            .media_players
            .make_frame(args.seen_at, interval.unwrap_or_default());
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
            self.run_resize_steps();
            self.tick_smooth_scrolls();
            self.run_scroll_steps();
            let _ = args.frame_time;
            self.report_media_query_changes();
            let next_frame_time = std::time::Instant::now();
            // Apply worker placeholder frames before `rAF` callbacks read
            // placeholder dimensions or draw them.
            let mut placeholder_updated = self
                .engine
                .as_mut()
                .is_some_and(|engine| engine.dom_mut().mutate(|cx| cx.apply_placeholder_frames()));
            self.update_animations(next_frame_time);
            self.run_fullscreen_steps();
            self.run_animation_frames(next_frame_time);
            // Commit any main-thread placeholder `OffscreenCanvas` updated
            // during `rAF` callbacks so it paints in this frame.
            if let Some(engine) = self.engine.as_mut() {
                engine.flush_pending_validity_patterns();
                engine.flush_dirty_placeholders(PlaceholderFlush::Frame);
                // The GPU draws it while the page is laid out.
                engine.send_webgl_commands();
                placeholder_updated |= engine.dom_mut().mutate(|cx| cx.apply_placeholder_frames());
            }
            if placeholder_updated {
                self.request_next_frame_if_dom_changed();
            }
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
        self.thread.media_players.frame_made();
    }

    fn update_rendering(&mut self) {
        self.widget().needs_begin_main_frame = false;
        if !self.update_document_rendering() {
            self.widget().layer_tree_host.abort_main_frame();
        }
    }
}

/// The promise of a `VisualStateReady` for the request `answer` answers,
/// with the frame's next commit, naming that frame. Whoever in the browser
/// asks is answered (as Chromium's `VisualStateRequest`): an automation's
/// capture, a web test's read back, a test's wait for the page drawn. A
/// promise the compositor drops unswapped (it shut down) drops `answer`,
/// which tells the browser the request failed (Chromium's callback run
/// with `false` as the widget's pipe closes).
fn visual_state_promise(answer: Responder<BrowserSender>) -> SwapPromise {
    SwapPromise::new(move |frame_token| {
        answer.respond(|request_id| RendererHostMsg::VisualStateReady {
            request_id,
            frame_token,
        });
    })
}

/// What answers the browser's request `id` of `local_root` (the process's,
/// if none), on the UI thread that keeps the browser's requests of a tab.
fn browser_request(
    process_to_browser: &BrowserSender,
    local_root: Option<LocalFrameToken>,
    id: u64,
) -> Responder<BrowserSender> {
    Responder::new(
        local_root.map_or_else(
            || process_to_browser.clone(),
            |root| process_to_browser.bound(root),
        ),
        id,
        RequestOwner::Ui,
    )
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

    /// The first language the pages are told of that has Chinese characters;
    /// of who reads none, Simplified Chinese's.
    #[test]
    fn whose_chinese_characters_the_user_reads() {
        use gfx::HanLanguage::*;
        for (language, reads) in [
            ("ja", Japanese),
            ("ko", Korean),
            ("zh-CN", SimplifiedChinese),
            ("zh-TW", TraditionalChinese),
            ("en-US", SimplifiedChinese),
            ("de", SimplifiedChinese),
        ] {
            let languages = dom::AcceptLanguages::of(language.parse());
            assert_eq!(han_language(languages), reads, "{language}");
        }
        assert_eq!(han_language(Default::default()), SimplifiedChinese);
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

    fn take_stub_events(thread: &mut RenderThread) -> Vec<String> {
        thread
            .engine
            .as_mut()
            .and_then(|engine| engine.take_harness_results())
            .map(|s| s.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// The IndexedDB transaction a [`StubEngine`] waits on, of its document
    /// scope [`STUB_IDB_SCOPE`].
    const STUB_IDB_TRANSACTION: u64 = 1 << 40;
    const STUB_IDB_SCOPE: u64 = 3;
    /// The `estimate()`'s request a [`StubEngine`] waits on.
    const STUB_STORAGE_ESTIMATE: u64 = 1 << 41;

    struct StubRoot {
        page: dom_api::PageId,
        token: LocalFrameToken,
        is_main_frame: bool,
        layout: Option<Box<dyn dom_api::FrameLayout>>,
        client: Option<Box<dyn dom_api::FrameClient>>,
        document: Option<dom::NodeRoot>,
        loader: Option<dom_api::DocumentLoader>,
        frames_changed: bool,
    }

    struct StubEngine {
        dom: dom::Dom,
        next_page: u64,
        next_frame: u64,
        roots: std::collections::HashMap<dom_api::FrameId, StubRoot>,
        remotes: std::collections::HashSet<RemoteFrameToken>,
        events: Vec<String>,
    }

    impl StubEngine {
        fn factory() -> ScriptEngineFactory {
            ScriptEngineFactory {
                engine: |_| {
                    Box::new(Self {
                        dom: dom::Dom::new(),
                        next_page: 1,
                        next_frame: 1,
                        roots: std::collections::HashMap::new(),
                        remotes: std::collections::HashSet::new(),
                        events: Vec::new(),
                    })
                },
                wasm_engine: None,
                worker_engine: None,
                message_codec: None,
                set_default_locale: None,
            }
        }

        fn record(&mut self, event: impl Into<String>) {
            self.events.push(event.into());
        }
    }

    impl html::parser::ParserHost for StubEngine {
        fn parser_dom(&mut self) -> &mut dom::Dom {
            &mut self.dom
        }

        fn create_custom_element(
            &mut self,
            _: &dom::NodeRoot,
            _: &str,
            _: &[(dom::QualName<'_>, &str)],
        ) -> Option<dom::NodeRoot> {
            None
        }

        fn run_custom_element_reactions(&mut self) {}
    }

    impl dom_api::ScriptEngine for StubEngine {
        fn dom_mut(&mut self) -> &mut dom::Dom {
            &mut self.dom
        }

        fn apply_font_loading_updates(&mut self, _: dom_api::FontLoadingUpdates) {}

        fn create_page(&mut self) -> dom_api::PageId {
            let id = dom_api::PageId(self.next_page);
            self.next_page += 1;
            self.record(format!("create_page:{}", id.0));
            id
        }

        fn close_page(&mut self, page: dom_api::PageId) {
            self.record(format!("close_page:{}", page.0));
        }

        fn create_local_root(
            &mut self,
            page: dom_api::PageId,
            local_token: LocalFrameToken,
            _: DevToolsFrameToken,
        ) -> dom_api::FrameId {
            let id = dom_api::FrameId(self.next_frame);
            self.next_frame += 1;
            self.roots.insert(
                id,
                StubRoot {
                    page,
                    token: local_token,
                    is_main_frame: true,
                    layout: None,
                    client: None,
                    document: None,
                    loader: None,
                    frames_changed: false,
                },
            );
            self.record(format!("create_local_root:{}:page={}", id.0, page.0));
            id
        }

        fn configure_local_root(
            &mut self,
            root: dom_api::FrameId,
            is_main_frame: bool,
            parent: Option<RemoteFrameToken>,
            replication: FrameReplicationState,
            _replaces: Option<RemoteFrameToken>,
        ) {
            if let Some(entry) = self.roots.get_mut(&root) {
                entry.is_main_frame = is_main_frame;
            }
            self.record(format!(
                "configure_local_root:{}:main={is_main_frame}:parent={}:name={}",
                root.0,
                parent.is_some(),
                replication.name
            ));
        }

        fn is_main_frame_root(&mut self, root: dom_api::FrameId) -> bool {
            self.roots.get(&root).is_some_and(|r| r.is_main_frame)
        }

        fn create_remote_frame(&mut self, init: dom_api::RemoteFrameInit) {
            self.remotes.insert(init.token);
            self.record(format!(
                "create_remote_frame:page={}:main={}:name={}",
                init.page.0, init.is_main_frame, init.replication.name
            ));
        }

        fn swap_local_to_remote(
            &mut self,
            frame: LocalFrameToken,
            remote: RemoteFrameToken,
            replication: FrameReplicationState,
        ) -> Option<dom_api::FrameId> {
            self.remotes.insert(remote);
            for root in self.roots.values_mut() {
                root.frames_changed = true;
            }
            self.record(format!(
                "swap_local_to_remote:{frame}:{remote}:name={}",
                replication.name
            ));
            Some(dom_api::FrameId(99))
        }

        fn swap_remote_to_local(
            &mut self,
            remote: RemoteFrameToken,
            new_local: LocalFrameToken,
            _: DevToolsFrameToken,
            sandbox: protocol::sandbox::SandboxFlags,
        ) -> Option<dom_api::FrameId> {
            if !self.remotes.remove(&remote) {
                return None;
            }
            self.record(format!(
                "swap_remote_to_local:{remote}:{new_local}:sandbox={}",
                sandbox.bits()
            ));
            Some(dom_api::FrameId(100))
        }

        fn delete_remote_frame(&mut self, remote: RemoteFrameToken) -> bool {
            let existed = self.remotes.remove(&remote);
            self.record(format!("delete_remote_frame:{remote}:{existed}"));
            existed
        }

        fn update_replication_state(
            &mut self,
            remote: RemoteFrameToken,
            replication: FrameReplicationState,
        ) -> bool {
            let existed = self.remotes.contains(&remote);
            self.record(format!(
                "update_replication_state:{remote}:{existed}:name={}",
                replication.name
            ));
            existed
        }

        fn child_frame_crashed(&mut self, remote: RemoteFrameToken) -> bool {
            let existed = self.remotes.contains(&remote);
            self.record(format!("child_frame_crashed:{remote}:{existed}"));
            existed
        }

        fn set_remote_frame_surface(
            &mut self,
            remote: RemoteFrameToken,
            surface_id: Option<protocol::viz::SurfaceId>,
        ) -> bool {
            let existed = self.remotes.contains(&remote);
            self.record(format!(
                "set_remote_frame_surface:{remote}:{existed}:{}",
                surface_id.is_some()
            ));
            existed
        }

        fn destroy_local_root(
            &mut self,
            root: dom_api::FrameId,
        ) -> Option<Box<dyn dom_api::FrameLayout>> {
            self.record(format!("destroy_local_root:{}", root.0));
            self.roots.remove(&root).and_then(|r| r.layout)
        }

        fn has_local_root(&mut self, root: dom_api::FrameId) -> bool {
            self.roots.contains_key(&root)
        }

        fn local_root_of(&mut self, frame: dom_api::FrameId) -> Option<dom_api::FrameId> {
            self.roots.contains_key(&frame).then_some(frame)
        }

        fn page_of(&mut self, frame: dom_api::FrameId) -> Option<dom_api::PageId> {
            self.roots.get(&frame).map(|r| r.page)
        }

        fn as_engine_mut(&mut self) -> &mut dyn dom_api::ScriptEngine {
            self
        }

        fn local_root_set_layout(
            &mut self,
            root: dom_api::FrameId,
            layout: Box<dyn dom_api::FrameLayout>,
        ) {
            if let Some(entry) = self.roots.get_mut(&root) {
                entry.layout = Some(layout);
            }
        }

        fn local_root_dom_and_layout(
            &mut self,
            root: dom_api::FrameId,
        ) -> (&mut dom::Dom, Option<&mut dyn dom_api::FrameLayout>) {
            let layout = self
                .roots
                .get_mut(&root)
                .and_then(|r| r.layout.as_deref_mut());
            (&mut self.dom, layout)
        }

        fn local_root_take_layout(
            &mut self,
            root: dom_api::FrameId,
        ) -> Option<Box<dyn dom_api::FrameLayout>> {
            self.roots.get_mut(&root).and_then(|r| r.layout.take())
        }

        fn frame_token(&mut self, frame: dom_api::FrameId) -> Option<LocalFrameToken> {
            self.roots.get(&frame).map(|r| r.token)
        }

        fn frame_of_token(&mut self, token: LocalFrameToken) -> Option<dom_api::FrameId> {
            self.roots
                .iter()
                .find(|(_, r)| r.token == token)
                .map(|(id, _)| *id)
        }

        // What the tests here don't ask of the engine: none of each.
        fn frame_devtools_token(
            &mut self,
            _: dom_api::FrameId,
        ) -> Option<dom_api::DevToolsFrameToken> {
            None
        }

        fn frame_of_document(&mut self, _: dom::NodeId) -> Option<dom_api::FrameId> {
            None
        }

        fn frame_parent(
            &mut self,
            _: dom_api::FrameId,
        ) -> Option<(dom_api::FrameId, dom::NodeRoot)> {
            None
        }

        fn child_frames(&mut self, _: dom_api::FrameId) -> Vec<dom_api::FrameId> {
            Vec::new()
        }

        fn remote_frames_of_local_root(
            &mut self,
            _: dom_api::FrameId,
        ) -> Vec<dom_api::RemoteFrameAttachment> {
            Vec::new()
        }

        fn remote_frame_info(
            &mut self,
            _: dom_api::RemoteFrameToken,
        ) -> Option<dom_api::RemoteFrameInfo> {
            None
        }

        fn remote_frame_of_owner(&mut self, _: dom::NodeId) -> Option<dom_api::RemoteFrameToken> {
            None
        }

        fn set_opened_by_script(&mut self, _: dom_api::FrameId) {}

        fn swap_local_root_to_remote(
            &mut self,
            root: dom_api::FrameId,
            _: dom_api::RemoteFrameInit,
        ) -> Option<Box<dyn dom_api::FrameLayout>> {
            self.destroy_local_root(root)
        }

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

        fn set_remote_frame_loading(&mut self, _: dom_api::RemoteFrameToken, _: bool) -> bool {
            false
        }

        fn dispatch_remote_frame_load(&mut self, _: dom_api::RemoteFrameToken) -> bool {
            false
        }

        fn set_remote_page_state(&mut self, _: dom_api::RemoteFrameToken, _: bool, _: u32) {}

        fn set_frame_opener(&mut self, _: dom_api::FrameToken, _: Option<dom_api::FrameToken>) {}

        fn set_frame_permitted_sandboxed_navigator(
            &mut self,
            _: dom_api::FrameToken,
            _: Option<dom_api::FrameToken>,
        ) {
        }

        fn set_navigation_timing(&mut self, _: dom_api::FrameId, _: dom::NavigationTiming) {}
        fn navigation_body_ended(&mut self, _: dom_api::FrameId, _: f64, _: u64, _: u64) {}

        fn create_sandboxed_window(
            &mut self,
            frame: dom_api::FrameId,
            url: &str,
            _: Instant,
            flags: dom_api::SandboxFlags,
            _: bool,
            _: bool,
            _: bool,
            origin_source: Option<&dom::NodeRoot>,
        ) -> Option<dom::NodeRoot> {
            let doc = self.dom.mutate(|cx| {
                let doc = cx.create_document(true);
                let source = origin_source.map(|source| source.get(cx.gc));
                dom_api::commit_document(cx, doc, Some(url), flags, source);
                cx.create_window(doc);
                cx.root(doc)
            });
            self.roots.get_mut(&frame)?.document = Some(doc.clone());
            self.record(format!("create_window:{}:{url}", frame.0));
            Some(doc)
        }

        fn set_frame_name(&mut self, frame: dom_api::FrameId, name: &str) {
            self.record(format!("set_frame_name:{}:{name}", frame.0));
        }

        fn document_loader(
            &mut self,
            frame: dom_api::FrameId,
        ) -> Option<&mut dom_api::DocumentLoader> {
            self.roots.get_mut(&frame).and_then(|r| r.loader.as_mut())
        }

        fn set_document_loader(
            &mut self,
            frame: dom_api::FrameId,
            loader: dom_api::DocumentLoader,
        ) {
            if let Some(entry) = self.roots.get_mut(&frame) {
                entry.loader = Some(loader);
            }
        }

        fn fetch_response(&mut self, _: u64, _: Result<dom_api::FetchedResponse, ()>) -> bool {
            false
        }
        fn run_classic_script(&mut self, _: dom_api::FrameId, _: &dom_api::ClassicScript<'_>) {}
        fn start_module_graph(&mut self, _: &dom::NodeRoot, _: dom_api::ModuleStart) {}
        fn module_fetched(&mut self, _: u64, _: Option<dom_api::module::FetchedModule>) -> bool {
            false
        }
        fn run_ready_script(&mut self, _: &dom::NodeRoot) {}
        fn perform_microtask_checkpoint(&mut self) {}
        fn document_ready(&mut self, _: dom_api::FrameId, _: dom_api::DocumentReadiness) {}
        fn unload_document(&mut self, frame: dom_api::FrameId) -> Option<(Instant, Instant)> {
            // It shuts down, as an engine's does: the images it used go,
            // but those others use.
            let document = self.roots.get(&frame)?.document.clone()?;
            self.dom
                .mutate(|cx| cx.release_document_images(document.get(cx.gc)));
            None
        }
        fn fire_event(&mut self, _: &dom::NodeRoot, _: dom::NameId) {}
        fn fire_scroll_event(&mut self, _: dom::NodeId) {}
        fn fire_scrollend_event(&mut self, _: dom::NodeId) {}
        fn fire_resize_event(&mut self, _: dom_api::FrameId) {}
        fn stop_frame_loading(&mut self, _: dom_api::LocalFrameToken) {}
        fn fire_screen_orientation_change(&mut self, _: dom_api::FrameId) {}
        fn local_root_handle_mouse(
            &mut self,
            _: dom_api::FrameId,
            _: &dom_api::MouseInput,
        ) -> dom_api::CursorKeyword {
            dom_api::CursorKeyword::Default
        }
        fn local_root_recompute_under_mouse(
            &mut self,
            _: dom_api::FrameId,
        ) -> Option<dom_api::CursorKeyword> {
            None
        }
        fn local_root_mouse_leave(&mut self, _: dom_api::FrameId) {}
        fn local_root_handle_wheel(
            &mut self,
            _: dom_api::FrameId,
            _: &dom_api::WheelInput,
        ) -> bool {
            true
        }
        fn local_root_handle_key(
            &mut self,
            _: dom_api::FrameId,
            _: &dom_api::KeyInput,
        ) -> dom_api::EngineKeyResult {
            dom_api::EngineKeyResult::Done
        }
        fn local_root_advance_focus(
            &mut self,
            root: dom_api::FrameId,
            from: dom_api::AdvanceFocusFrom,
            reverse: bool,
        ) -> dom_api::AdvanceFocusResult {
            self.record(format!("advance_focus:{}:{from:?}:{reverse}", root.0));
            dom_api::AdvanceFocusResult::Exited
        }
        fn local_root_set_focused_frame(
            &mut self,
            root: dom_api::FrameId,
            target: dom_api::FocusedFrameTarget,
        ) {
            self.record(format!("set_focused_frame:{}:{target:?}", root.0));
        }
        fn local_root_init_focused_frame(
            &mut self,
            root: dom_api::FrameId,
            target: dom_api::FocusedFrameTarget,
        ) {
            self.record(format!("init_focused_frame:{}:{target:?}", root.0));
        }
        fn local_root_popup_menu_closed(
            &mut self,
            _: dom_api::FrameId,
            _: dom::NodeId,
            _: dom_api::PopupResult,
        ) {
        }
        fn local_root_has_animation_frames(&mut self, _: dom_api::FrameId) -> bool {
            false
        }
        fn local_root_animations_want_frames(&mut self, _: dom_api::FrameId) -> bool {
            false
        }
        fn local_root_frames_in_tree_order(
            &mut self,
            root: dom_api::FrameId,
        ) -> Vec<dom_api::FrameId> {
            self.roots
                .contains_key(&root)
                .then_some(root)
                .into_iter()
                .collect()
        }
        fn all_frames(&mut self) -> Vec<dom_api::FrameId> {
            self.roots.keys().copied().collect()
        }
        fn local_root_frames(&mut self, root: dom_api::FrameId) -> Vec<dom_api::FrameId> {
            self.roots
                .contains_key(&root)
                .then_some(root)
                .into_iter()
                .collect()
        }
        fn local_root_documents_in_tree_order(&mut self, _: dom_api::FrameId) -> Vec<dom::NodeId> {
            Vec::new()
        }
        fn local_root_begin_rendering_update(&mut self, _: dom_api::FrameId) {}
        fn local_root_end_rendering_update(&mut self, _: dom_api::FrameId) {}
        fn local_root_run_animation_frames(&mut self, _: dom_api::FrameId, _: Instant) {}
        fn set_page_focused(&mut self, page: dom_api::PageId, focused: bool) {
            self.record(format!("set_page_focused:{}:{focused}", page.0));
        }
        fn set_page_visible(&mut self, page: dom_api::PageId, visible: bool) {
            self.record(format!("set_page_visible:{}:{visible}", page.0));
        }
        fn webdriver_query(
            &mut self,
            _: dom_api::FrameId,
            _: &dom_api::WebDriverQuery<'_>,
        ) -> Result<dom_api::WebDriverAnswer, dom_api::WebDriverQueryError> {
            Err(dom_api::WebDriverQueryError::NotShown)
        }
        fn webdriver_send_keys(
            &mut self,
            _: dom_api::FrameId,
            _: dom::NodeId,
            _: &str,
        ) -> Result<bool, dom_api::WebDriverActionError> {
            Ok(false)
        }
        fn webdriver_clear(
            &mut self,
            _: dom_api::FrameId,
            _: dom::NodeId,
        ) -> Result<(), dom_api::WebDriverActionError> {
            Ok(())
        }
        fn execute_webdriver_script(
            &mut self,
            _: dom_api::FrameId,
            _: u64,
            _: &str,
            _: &[dom_api::WebDriverValue],
            _: bool,
        ) -> Result<(), dom_api::WebDriverScriptError> {
            Ok(())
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
            _: dom_api::FrameId,
            _: dom::NodeId,
            _: &str,
        ) -> Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError> {
            Ok(dom_api::WebDriverValue::Null)
        }
        fn local_root_flush_autofocus_candidates(&mut self, _: dom_api::FrameId) {}
        fn local_root_run_focus_fixup(&mut self, _: dom_api::FrameId) {}
        fn react_to_environment_changes(&mut self, _: dom_api::FrameId) {}
        fn report_media_query_changes(&mut self, _: dom_api::FrameId) {}
        fn update_animations(
            &mut self,
            _: dom_api::FrameId,
            _: Instant,
        ) -> dom_api::AnimationsUpdate {
            dom_api::AnimationsUpdate::default()
        }
        fn set_session_history(&mut self, _: dom_api::PageId, _: dom::SessionHistory) {}
        fn traverse_within_document(
            &mut self,
            _: dom_api::FrameId,
            _: &str,
            _: Option<dom::StoredSerializedValue>,
            _: bool,
            _: Option<gfx::PointF>,
            _: &mut dyn FnMut(),
        ) -> bool {
            false
        }
        fn restore_history(
            &mut self,
            _: dom_api::FrameId,
            _: Option<dom::StoredSerializedValue>,
            _: bool,
        ) {
        }
        fn start_pending_animations(&mut self, _: dom_api::FrameId) -> bool {
            false
        }
        fn until_next_timer(&mut self) -> Option<Duration> {
            None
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
            if let Some(waker) = hosts.common.task_waker {
                self.dom.set_task_waker(waker);
            }
            if let Some(sink) = hosts.common.dom_sink {
                self.dom.set_sink(sink);
            }
            if let Some(config) = hosts.common.dom_runtime {
                self.dom.configure_runtime(config);
            }
            if let Some(ids) = hosts.common.indexed_db_ids {
                self.record(format!("indexed_db id {}", ids()));
            }
        }
        fn local_root_bind_hosts(
            &mut self,
            root: dom_api::FrameId,
            hosts: dom_api::LocalRootHostBundle,
        ) {
            if let Some(client) = hosts.frame_client
                && let Some(entry) = self.roots.get_mut(&root)
            {
                entry.client = Some(client);
            }
        }
        fn has_resize_observations(&mut self, _: dom_api::FrameId) -> bool {
            false
        }
        fn gather_and_broadcast_resizes(
            &mut self,
            _: dom_api::FrameId,
            _: usize,
        ) -> dom_api::ResizeObserverRound {
            dom_api::ResizeObserverRound::default()
        }
        fn report_resize_loop_error(&mut self, _: dom_api::FrameId) {}
        fn awaits_storage_estimate(&mut self, id: u64) -> bool {
            id == STUB_STORAGE_ESTIMATE
        }
        fn storage_estimate(&mut self, id: u64, estimate: Option<protocol::StorageEstimate>) {
            self.record(format!("storage_estimate {id} {estimate:?}"));
        }
        fn run_platform_tasks(&mut self, _: dom_api::PlatformTaskPriority) -> bool {
            false
        }
        fn terminator(&mut self) -> Box<dyn Fn() + Send> {
            Box::new(|| {})
        }
        fn local_root_tell_title(&mut self, root: dom_api::FrameId) {
            if let Some(client) = self
                .roots
                .get_mut(&root)
                .and_then(|entry| entry.client.as_mut())
            {
                client.title_changed("Stub Title");
            }
        }
        fn local_root_take_frames_changed(&mut self, root: dom_api::FrameId) -> bool {
            self.roots
                .get_mut(&root)
                .is_some_and(|entry| std::mem::take(&mut entry.frames_changed))
        }
        fn take_harness_results(&mut self) -> Option<String> {
            let drained = std::mem::take(&mut self.events);
            (!drained.is_empty()).then(|| drained.join("\n"))
        }
        fn worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
            for violation in violations {
                self.record(format!(
                    "worker {id} violation {} {}",
                    violation.effective_directive.name(),
                    violation.blocked.url().map_or("inline", Url::as_str)
                ));
            }
        }
        fn shared_worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
            for violation in violations {
                self.record(format!(
                    "shared worker {id} violation {} {}",
                    violation.effective_directive.name(),
                    violation.blocked.url().map_or("inline", Url::as_str)
                ));
            }
        }
        fn indexed_db_request_failure(
            &mut self,
            id: u64,
        ) -> Option<(u64, protocol::indexed_db::IdbClientEvent)> {
            (id == STUB_IDB_TRANSACTION).then(|| {
                (
                    STUB_IDB_SCOPE,
                    protocol::indexed_db::IdbClientEvent::TransactionAbort {
                        transaction_id: id,
                        error: protocol::indexed_db::IdbWireError::unknown_empty(),
                    },
                )
            })
        }
        fn local_root_take_harness_results(&mut self, _: dom_api::FrameId) -> Option<String> {
            None
        }
        fn local_root_document(&mut self, root: dom_api::FrameId) -> Option<dom::NodeRoot> {
            self.roots.get(&root).and_then(|r| r.document.clone())
        }
        fn set_idle(&mut self, _: bool) {}
        fn local_root_devtools_attach(
            &mut self,
            _: dom_api::FrameId,
            _: String,
            _: dom_api::DevToolsSend,
            _: Option<&[u8]>,
        ) {
        }
        fn devtools_detach(&mut self, _: &str) {}
        fn dispatch_devtools_message(&mut self, _: &str, _: &str) -> bool {
            false
        }
        fn set_devtools_queue(
            &mut self,
            _: Box<dyn dom_api::DevToolsQueue>,
        ) -> dom_api::DevToolsInterrupter {
            Box::new(|| {})
        }
        fn set_stacks_wanted(&mut self, _: bool, _: bool) {}
        fn local_root_devtools_page(
            &mut self,
            _: dom_api::FrameId,
        ) -> Box<dyn dom_api::DevToolsPage + '_> {
            unreachable!("not used in stub tests")
        }
    }

    fn test_flags() -> RendererFlags {
        RendererFlags {
            test_fonts: true,
            web_tests: false,
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: false,
            automation: false,
            user_agent: String::new(),
            accept_languages: Default::default(),
            system_colors: gfx::SystemColors::default(),
            num_raster_threads: Some(1),
            num_style_threads: Some(1),
            num_image_decode_threads: Some(0),
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: ParserBudget::default(),
            new_content_rendering_delay: NEW_CONTENT_RENDERING_DELAY,
        }
    }

    fn make_test_thread() -> (
        RenderThread,
        crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
        Box<dyn std::any::Any>,
    ) {
        let (to_browser_tx, to_browser_rx) = crossbeam_channel::unbounded();
        let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
        let (_sender, _comp_sender, receiver) = crate::channel();
        let thread = RenderThread::new(
            BrowserSender::from(to_browser_tx),
            CompositorFrameSinkSender::local_factory(viz_tx),
            receiver.scheduler,
            receiver.compositor,
            test_flags(),
            StubEngine::factory(),
            None,
            SystemFontSource::FindHere,
        );
        // Drain initial `RendererReady`.
        let _ = to_browser_rx.try_recv();
        (thread, to_browser_rx, Box::new(viz_rx))
    }

    fn shutdown_test_thread(mut thread: RenderThread) {
        let handle = thread.thread.compositor_handle.take();
        drop(thread);
        if let Some(handle) = handle {
            handle.shutdown();
        }
    }

    fn commit_msg(frame: LocalFrameToken, navigation_id: u64, url: &str) -> RendererMsg {
        RendererMsg::CommitNavigation {
            frame,
            loader: 1,
            navigation_id,
            browser_request_id: navigation_id,
            begin_id: None,
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            error_page: false,
            mime_type: "text/html".to_owned(),
            charset: None,
            content_language: None,
            body: protocol::BigBuffer::from(b"<title>Sub</title><p>hi</p>".to_vec()),
            body_pipe: None,
            history: HistoryEntryParams {
                index: 0,
                length: 1,
                entries_heard: 0,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            navigation_start: ipc::TimeTicks::now(),
            loaded: None,
            navigation_type: protocol::renderer::FrameLoadType::Standard,
            paint_holding: false,
            sandbox_flags: protocol::sandbox::SandboxFlags::NONE,
            script_engine: ScriptEngineKind::JavaScript,
            frame_name: None,
            cross_origin_isolated: false,
            is_secure_context: false,
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            origin_agent_cluster: true,
            origin_source: None,
            referrer: String::new(),
            referrer_policy: protocol::network::ReferrerPolicy::Default,
            permissions_policy: protocol::permissions_policy::WirePermissionsPolicy::default(),
            content_security_policies: Default::default(),
            user_activated: false,
        }
    }

    fn start_shared_worker(thread: &RenderThread) -> u64 {
        thread
            .thread
            .workers
            .host()
            .start_shared_worker(dom_api::SharedWorkerStart {
                url: Url::parse("https://a.test/sw.js").unwrap(),
                name: String::new(),
                module: false,
                credentials: dom::ScriptCors::Anonymous,
                owner_origin: None,
                owner_document: None,
                owner_loader: Some(7),
                port: dom::PortEnd::pair().0,
            })
            .unwrap()
    }

    /// A `SharedWorker`'s connection waits for the browser's answer: one
    /// that failed fires its `error`, as the browser's `SharedWorkerError`
    /// would, and one answered either way, or of a local root gone, isn't
    /// waited for. One not sent fails in a task of its own.
    #[test]
    fn a_shared_workers_connection_waits_for_its_answer() {
        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let (to_browser, from_bridge) = crossbeam_channel::unbounded();
        install_port_bridge(
            &thread.thread.scheduler,
            BrowserSender::from(to_browser),
            StubEngine::factory(),
        );
        let root = LocalFrameToken([0x45; 16]);
        thread.thread.workers.record_loader_root(7, root);
        let [failed, connected, errored, gone] = [(); 4].map(|()| start_shared_worker(&thread));
        let sent: Vec<u64> = from_renderer
            .try_iter()
            .filter_map(|routed| match routed.msg {
                RendererHostMsg::ConnectSharedWorker { client_id, .. } => Some(client_id),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [failed, connected, errored, gone]);
        drop(from_bridge);

        assert!(matches!(
            thread.request_failure(Some(root), failed),
            Some(RendererMsg::SharedWorkerError { client_id }) if client_id == failed
        ));
        thread.handle_message(
            Some(root),
            RendererMsg::SharedWorkerError { client_id: failed },
        );
        assert!(thread.request_failure(Some(root), failed).is_none());
        thread.handle_message(
            Some(root),
            RendererMsg::SharedWorkerConnected {
                client_id: connected,
            },
        );
        assert!(thread.request_failure(Some(root), connected).is_none());
        thread.handle_message(
            Some(root),
            RendererMsg::SharedWorkerError { client_id: errored },
        );
        assert!(thread.request_failure(Some(root), errored).is_none());
        assert!(thread.thread.workers.connecting(gone));
        thread.thread.workers.forget_local_root_loaders(root);
        assert!(!thread.thread.workers.connecting(gone));

        // Not sent: its failure comes after what is queued, to its local
        // root, and finds it waiting.
        drop(from_renderer);
        thread.thread.workers.record_loader_root(7, root);
        let unsent = start_shared_worker(&thread);
        let posted = std::iter::from_fn(|| thread.thread.scheduler.try_next(TaskQueues::ALL))
            .find_map(|task| match task {
                MainThreadTask::Browser { local_root, msg } => Some((local_root, *msg)),
                _ => None,
            });
        assert!(
            matches!(
                posted,
                Some((Some(to), RendererMsg::RequestFailed { id, worker: None, .. }))
                    if to == root && id == unsent
            ),
            "{posted:?}"
        );
        assert!(matches!(
            thread.request_failure(Some(root), unsent),
            Some(RendererMsg::SharedWorkerError { client_id }) if client_id == unsent
        ));
        shutdown_test_thread(thread);
    }

    /// A `SharedWorker` its creator's policies refused is never asked of
    /// the browser: its connection fails in a task of its own, as one the
    /// browser failed would, to its local root, waited for. What the
    /// browser tells of a connection's script's violations goes to the
    /// engine for its `SharedWorker` (still waiting); a `Worker`'s refused
    /// fails as its script not had, after what its thread found.
    #[test]
    fn a_refused_workers_connection_fails_as_the_browsers_would() {
        use crate::worker_thread::WorkerEvent;
        use protocol::content_security_policy::{WireCspViolation, WireCspViolations};

        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0x45; 16]);
        thread.thread.workers.record_loader_root(7, root);
        let start = |loader| dom_api::SharedWorkerStart {
            url: Url::parse("https://a.test/sw.js").unwrap(),
            name: String::new(),
            module: false,
            credentials: dom::ScriptCors::Anonymous,
            owner_origin: None,
            owner_document: None,
            owner_loader: loader,
            port: dom::PortEnd::pair().0,
        };
        let host = thread.thread.workers.host();
        assert!(host.refuse_shared_worker(start(None)).is_none());
        assert!(host.refuse_shared_worker(start(Some(8))).is_none());
        let refused = host.refuse_shared_worker(start(Some(7))).unwrap();
        assert!(from_renderer.try_iter().next().is_none(), "nothing asked");
        assert!(thread.thread.workers.connecting(refused));
        let posted = std::iter::from_fn(|| thread.thread.scheduler.try_next(TaskQueues::ALL))
            .find_map(|task| match task {
                MainThreadTask::Browser { local_root, msg } => Some((local_root, *msg)),
                _ => None,
            });
        assert!(
            matches!(
                posted,
                Some((Some(to), RendererMsg::RequestFailed { id, worker: None, .. }))
                    if to == root && id == refused
            ),
            "{posted:?}"
        );
        assert!(matches!(
            thread.request_failure(Some(root), refused),
            Some(RendererMsg::SharedWorkerError { client_id }) if client_id == refused
        ));

        let violation = site::csp::Violation {
            effective_directive: site::csp::Directive::WorkerSrc,
            original_policy: "worker-src 'self'".to_owned(),
            disposition: site::csp::Disposition::Enforce,
            blocked: site::csp::Blocked::Url(Url::parse("https://b.test/sw.js").unwrap()),
            sample: String::new(),
            message: String::new(),
            report_to: None,
            report_uris: Vec::new(),
        };
        let wire = WireCspViolations::try_new(
            std::iter::once(&violation)
                .filter_map(WireCspViolation::from_site)
                .collect(),
        )
        .unwrap();
        thread.ensure_engine(false);
        let _ = take_stub_events(&mut thread);
        thread.handle_message(
            Some(root),
            RendererMsg::SharedWorkerContentSecurityPolicyViolations {
                client_id: refused,
                violations: wire,
            },
        );
        assert_eq!(
            take_stub_events(&mut thread),
            [format!(
                "shared worker {refused} violation worker-src https://b.test/sw.js"
            )]
        );
        // A dedicated worker's thread's, for its `Worker`.
        thread.worker_event(3, WorkerEvent::CspViolations(vec![violation]));
        assert_eq!(
            take_stub_events(&mut thread),
            ["worker 3 violation worker-src https://b.test/sw.js"]
        );

        let id = host.refuse_worker();
        let events: Vec<_> =
            std::iter::from_fn(|| thread.thread.scheduler.try_next(TaskQueues::ALL))
                .filter_map(|task| match task {
                    MainThreadTask::Worker { id: to, event } => Some((to, event)),
                    _ => None,
                })
                .collect();
        assert!(
            matches!(events.as_slice(), [(to, WorkerEvent::ScriptFailed)] if *to == id),
            "{}",
            events.len()
        );
        shutdown_test_thread(thread);
    }

    /// A blob read's and a socket's request of the main thread's that the
    /// browser says failed are found in their tables: the read ends with
    /// `NotReadableError`, the socket fails in place (its end in the
    /// browser aborted). A read not sent fails in a task of its own.
    #[test]
    fn a_failed_blob_read_and_socket_end_in_their_tables() {
        use protocol::blob::{BlobClientEvent, BlobError, BlobHostRequest, WireBlobId};
        use protocol::websocket::WebSocketHostRequest;

        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let blob =
            thread
                .thread
                .blob_transport
                .adopt_host_blob(WireBlobId::Host(2), 5, String::new());
        let dom::BlobBacking::Remote { handle, .. } = blob.backing() else {
            panic!("{blob:?}");
        };
        let sink = crate::blob::RendererStreamSink::boxed(
            &thread.thread.blob_readers,
            &thread.thread.fetch_streams,
            &thread.thread.request_urls.timings,
        );
        sink.start_blob_read(1, handle.clone(), 0, 5, true);
        let read = from_renderer
            .try_iter()
            .find_map(|routed| match routed.msg {
                RendererHostMsg::Blob(BlobHostRequest::Read { request_id, .. }) => Some(request_id),
                _ => None,
            })
            .unwrap();
        let socket = read + 1000;
        thread
            .thread
            .websockets
            .borrow_mut()
            .handle_command(dom::WebSocketCommand::Open {
                socket_id: socket,
                loader: Some(1),
                url: "ws://a.test/".to_owned(),
                protocols: Vec::new(),
            });

        assert!(matches!(
            thread.request_failure(None, read),
            Some(RendererMsg::Blob {
                worker: None,
                event: BlobClientEvent::ReadStarted {
                    request_id,
                    result: Err(BlobError::NotReadable),
                    ..
                },
            }) if request_id == read
        ));
        assert!(thread.request_failure(None, socket).is_none());
        assert!(from_renderer.try_iter().any(|routed| matches!(
            routed.msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id })
                if socket_id == socket
        )));
        assert!(!thread.thread.websockets.borrow_mut().request_failed(socket));

        drop(from_renderer);
        sink.start_blob_read(2, handle.clone(), 0, 5, true);
        let posted = std::iter::from_fn(|| thread.thread.scheduler.try_next(TaskQueues::ALL))
            .find_map(|task| match task {
                MainThreadTask::Browser { local_root, msg } => Some((local_root, *msg)),
                _ => None,
            });
        let Some((
            None,
            RendererMsg::RequestFailed {
                id, worker: None, ..
            },
        )) = posted
        else {
            panic!("{posted:?}");
        };
        assert!(matches!(
            thread.request_failure(None, id),
            Some(RendererMsg::Blob { event: BlobClientEvent::ReadStarted { request_id, .. }, .. })
                if request_id == id
        ));
        drop(sink);
        shutdown_test_thread(thread);
    }

    /// The engine's sockets are numbered by the renderer's count of
    /// requests, so the browser's failure for one is found in the sockets'
    /// table and no other.
    #[test]
    fn the_engines_sockets_are_numbered_with_the_renderers_requests() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        thread.ensure_engine(false);
        let before = thread.thread.scheduler.next_request_id();
        let engine = thread.engine.as_mut().unwrap();
        let socket = engine.dom_mut().mutate(|cx| {
            let document = cx.create_document(true);
            let window = cx.create_window(document);
            let (_, socket) = cx.create_websocket(
                cx.window_context(window),
                "ws://a.test/".to_owned(),
                "http://a.test".to_owned(),
            );
            socket
        });
        assert_eq!(Some(socket), before.checked_add(1));
        assert_eq!(
            thread.thread.scheduler.next_request_id(),
            socket.checked_add(1).unwrap()
        );
        shutdown_test_thread(thread);
    }

    /// The engine's IndexedDB requests take their numbers from the
    /// renderer's count; one that failed is found in the engine's table,
    /// and fails in its document's scope.
    #[test]
    fn indexed_db_requests_are_the_renderers_and_fail_in_the_engines_table() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let before = thread.thread.scheduler.next_request_id();
        thread.ensure_engine(false);
        let events = take_stub_events(&mut thread);
        let first = before.checked_add(1).unwrap();
        assert!(
            events.contains(&format!("indexed_db id {first}")),
            "{events:?}"
        );
        assert!(matches!(
            thread.request_failure(None, STUB_IDB_TRANSACTION),
            Some(RendererMsg::IndexedDb {
                worker: None,
                scope_id: STUB_IDB_SCOPE,
                event: protocol::indexed_db::IdbClientEvent::TransactionAbort { transaction_id, .. },
            }) if transaction_id == STUB_IDB_TRANSACTION
        ));
        assert!(
            thread
                .request_failure(None, STUB_IDB_TRANSACTION + 1)
                .is_none()
        );
        shutdown_test_thread(thread);
    }

    /// What the browser says a site stores goes to the engine, and nothing
    /// told of a request of that kind that failed.
    #[test]
    fn an_estimate_goes_to_the_engine_and_so_does_its_failure() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        thread.ensure_engine(false);
        take_stub_events(&mut thread);
        thread.handle_message(
            None,
            RendererMsg::StorageEstimate {
                request_id: 5,
                worker: None,
                estimate: Some(protocol::StorageEstimate {
                    indexed_db: 1,
                    quota: 2,
                }),
            },
        );
        for id in [STUB_STORAGE_ESTIMATE, STUB_STORAGE_ESTIMATE + 1] {
            thread.handle_message(
                None,
                RendererMsg::RequestFailed {
                    id,
                    worker: None,
                    reason: protocol::request::RequestFailure::Dropped,
                },
            );
        }
        assert_eq!(
            take_stub_events(&mut thread),
            [
                "storage_estimate 5 Some(StorageEstimate { indexed_db: 1, quota: 2 })".to_owned(),
                format!("storage_estimate {STUB_STORAGE_ESTIMATE} None"),
            ]
        );
        shutdown_test_thread(thread);
    }

    /// An IndexedDB request the main thread's sink doesn't send fails in a
    /// task of its own; a transaction's own step fails the transaction; a
    /// message nothing waits on, nothing.
    #[test]
    fn an_indexed_db_request_not_sent_fails_after_what_is_queued() {
        use dom_api::OutboundIdbRequest;
        use protocol::indexed_db::{IdbHostRequest, IdbSource, IdbWireOp};

        let (thread, _from_renderer, _viz_rx) = make_test_thread();
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        drop(from_renderer);
        let sched = thread.thread.scheduler.clone();
        let throttle = Rc::new(RefCell::new(crate::blob::IdbSubmitThrottle::new(
            BrowserSender::from(to_browser),
            Box::new(move |id, error| sched.post_not_sent(None, id, error)),
        )));
        let sink = crate::blob::RendererIndexedDbSink::boxed(&throttle);
        let source = IdbSource::Document {
            loader: 7,
            scope_id: 1,
        };
        let op = |request_id| OutboundIdbRequest::SubmitOp {
            source,
            transaction_id: 9,
            request_id,
            op: IdbWireOp::Clear { store_id: 1 },
            blobs: Vec::new(),
        };
        sink.send(op(5));
        sink.send(op(0));
        sink.send(OutboundIdbRequest::Ready(IdbHostRequest::CloseConnection {
            source,
            connection_id: 1,
        }));
        let failed: Vec<u64> =
            std::iter::from_fn(|| thread.thread.scheduler.try_next(TaskQueues::ALL))
                .filter_map(|task| match task {
                    MainThreadTask::Browser {
                        local_root: None,
                        msg,
                    } => match *msg {
                        RendererMsg::RequestFailed {
                            id, worker: None, ..
                        } => Some(id),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
        assert_eq!(failed, [5, 9]);
        shutdown_test_thread(thread);
    }

    /// A select's dropdown is closed by its own request's answer only, not
    /// one that crossed a later request; one whose request failed is
    /// canceled, as if the user dismissed it.
    #[test]
    fn a_dropdown_closes_by_its_own_answer() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0x46; 16]);
        thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                opened_by_script: false,
                opener: None,
                permitted_sandboxed_navigator: None,
                local_root: root,
                devtools_frame_token: DevToolsFrameToken([0x23; 16]),
                page: PageToken(0x24),
                is_main_frame: true,
                parent: None,
                replication: FrameReplicationState::default(),
                replaces: None,
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: true,
            },
        );
        let shown = ShownPopup {
            select: dom::NodeId::from_raw(3),
            id: 9,
        };
        thread.local_roots[0].popup = Some(shown);
        let accepted = PopupMenuResult::Accepted {
            index: 0,
            by_keyboard: false,
        };
        thread.handle_message(
            Some(root),
            RendererMsg::PopupMenuClosed {
                id: 8,
                result: accepted,
            },
        );
        assert_eq!(thread.local_roots[0].popup, Some(shown));
        assert!(thread.request_failure(Some(root), 8).is_none());

        let failure = thread.request_failure(Some(root), 9);
        assert!(
            matches!(
                failure,
                Some(RendererMsg::PopupMenuClosed {
                    id: 9,
                    result: PopupMenuResult::Canceled { by_press: false },
                })
            ),
            "{failure:?}"
        );
        thread.handle_message(Some(root), failure.unwrap());
        assert_eq!(thread.local_roots[0].popup, None);
        assert!(thread.request_failure(Some(root), 9).is_none());
        shutdown_test_thread(thread);
    }

    /// A request of the main thread's the browser says failed ends as its
    /// kind does, found in the table of its kind: a load's record, a
    /// streaming load's, and an `EventSource`'s connection are over.
    #[test]
    fn a_failed_request_ends_in_the_table_of_its_kind() {
        use protocol::network::{RequestDestination, ResourceRequest};

        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0x44; 16]);
        let image =
            ResourceRequest::try_new("https://a.test/i", RequestDestination::Image).unwrap();
        let mut fetch =
            ResourceRequest::try_new("https://a.test/f", RequestDestination::Empty).unwrap();
        fetch.stream_response = true;
        thread.thread.request_urls.sent(1, root, &image);
        thread.thread.request_urls.sent(2, root, &fetch);
        thread
            .thread
            .event_sources
            .borrow_mut()
            .handle_command(dom::EventSourceCommand::Connect {
                connection_id: 1,
                document: None,
                loader: Some(7),
                url: "https://a.test/events".to_owned(),
                with_credentials: false,
                last_event_id: String::new(),
                initiator: "https://a.test".to_owned(),
                referrer: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                upgrade_if_insecure: false,
            });
        let Some(RendererHostMsg::FetchResource {
            request_id: events, ..
        }) = from_renderer.try_iter().map(|routed| routed.msg).last()
        else {
            panic!("the EventSource's request wasn't sent");
        };
        for id in [1, 2, events] {
            assert!(thread.handle_message(
                Some(root),
                RendererMsg::RequestFailed {
                    id,
                    worker: None,
                    reason: protocol::request::RequestFailure::Dropped,
                },
            ));
        }
        assert!(thread.thread.request_urls.failure(1).is_none());
        assert!(thread.thread.request_urls.failure(2).is_none());
        assert!(!thread.thread.event_sources.borrow().owns_request(events));
        shutdown_test_thread(thread);
    }

    /// The task that asked for a navigation is over: the browser hears
    /// so whether the local root that asked is here still or not (it may
    /// navigate another's frame, which the browser holds till it hears).
    #[test]
    fn a_navigations_window_ends_with_its_task_whatever_asked() {
        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        assert!(thread.local_roots.is_empty());
        thread.run_internal(InternalTask::NavigationCancellationWindowEnded(5));
        let sent: Vec<_> = from_renderer.try_iter().collect();
        assert!(
            matches!(
                &sent[..],
                [protocol::renderer::Routed {
                    local_root: None,
                    msg: RendererHostMsg::NavigationCancellationWindowEnded { ids },
                }] if ids[..] == [5]
            ),
            "{sent:?}"
        );
        shutdown_test_thread(thread);
    }

    /// A commit, or a same-document traversal, of a local root that
    /// isn't here (gone as it came) is answered by its failure, of the
    /// request's number: the browser takes it back.
    #[test]
    fn a_commit_of_no_local_root_here_fails() {
        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let gone = LocalFrameToken([0x44; 16]);
        let mut commit = commit_msg(gone, 5, "https://a.test/");
        if let RendererMsg::CommitNavigation {
            browser_request_id, ..
        } = &mut commit
        {
            *browser_request_id = 50;
        }
        assert!(thread.handle_message(Some(gone), commit));
        assert!(thread.handle_message(
            Some(gone),
            RendererMsg::CommitSameDocumentNavigation {
                frame: gone,
                navigation_id: 6,
                browser_request_id: 60,
                document: 1,
                url: protocol::BoundedUrl::try_new("https://a.test/#b").unwrap(),
                history: Default::default(),
            },
        ));
        let failed: Vec<u64> = from_renderer
            .try_iter()
            .filter_map(|routed| match routed.msg {
                RendererHostMsg::RequestFailed {
                    id,
                    owner: RequestOwner::Ui,
                    reason: protocol::request::RequestFailure::Dropped,
                } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(failed, [50, 60]);
        shutdown_test_thread(thread);
    }

    /// What the browser asks of a local root that isn't here (gone as the
    /// request came) is answered by its failure, of the request's number:
    /// the browser stops waiting for a frame, an exact hit test, a
    /// paste's end, WebDriver's answer; a focus traversal goes on past it.
    #[test]
    fn the_browsers_requests_of_no_local_root_here_fail() {
        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let gone = LocalFrameToken([0x45; 16]);
        for msg in [
            RendererMsg::RequestVisualState { request_id: 70 },
            RendererMsg::RequestIdleFrame { request_id: 71 },
            RendererMsg::WebDriver {
                request_id: 72,
                frame: None,
                command: protocol::webdriver::WebDriverCommand::FrameViewport,
            },
            RendererMsg::HitTestAt {
                request_id: 73,
                point: PointF::new(1.0, 1.0),
            },
            RendererMsg::DeliverClipboardPaste {
                token: protocol::input::ClipboardToken(74),
                payload: None,
            },
            RendererMsg::AdvanceFocus {
                request_id: 76,
                from: protocol::renderer::AdvanceFocusFrom::Parent,
                reverse: false,
            },
        ] {
            assert!(thread.handle_message(Some(gone), msg));
        }
        // An idle frame, which a renderer for tests gives.
        thread.thread.web_tests = true;
        assert!(
            thread.handle_message(Some(gone), RendererMsg::RequestIdleFrame { request_id: 75 })
        );
        let failed: Vec<u64> = from_renderer
            .try_iter()
            .filter_map(|routed| match routed.msg {
                RendererHostMsg::RequestFailed {
                    id,
                    owner: RequestOwner::Ui,
                    reason: protocol::request::RequestFailure::Dropped,
                } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(failed, [70, 71, 72, 73, 74, 76, 75]);
        shutdown_test_thread(thread);
    }

    #[test]
    fn pre_engine_remote_frames_buffer_and_replay_before_subframe_local_root() {
        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let page = PageToken(7);
        let parent_remote = RemoteFrameToken([0x11; 16]);
        let dropped_remote = RemoteFrameToken([0x22; 16]);
        let sub_local = LocalFrameToken([0x33; 16]);

        // Buffer remote frames, replication update, crash, and delete before engine exists.
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateRemoteFrame {
                opener: None,
                permitted_sandboxed_navigator: None,
                page,
                token: parent_remote,
                devtools_frame_token: DevToolsFrameToken([0xA1; 16]),
                parent: None,
                previous_sibling: None,
                is_main_frame: true,
                replication: FrameReplicationState {
                    name: protocol::bounded_frame_name("initial"),
                    ..Default::default()
                },
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::DidUpdateReplicationState {
                remote: parent_remote,
                replication: FrameReplicationState {
                    name: protocol::bounded_frame_name("updated-parent"),
                    ..Default::default()
                },
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::ChildFrameCrashed {
                remote: parent_remote,
                embed_epoch: 0,
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateRemoteFrame {
                opener: None,
                permitted_sandboxed_navigator: None,
                page,
                token: dropped_remote,
                devtools_frame_token: DevToolsFrameToken([0xA2; 16]),
                parent: Some(FrameToken::Remote(parent_remote)),
                previous_sibling: None,
                is_main_frame: false,
                replication: FrameReplicationState::default(),
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::DeleteRemoteFrame {
                remote: dropped_remote,
                retire_epoch: 0,
            },
        ));
        assert!(thread.engine.is_none());
        assert_eq!(thread.pending_remote_frames.len(), 1);
        assert!(thread.pending_remote_frames[0].crashed);
        assert_eq!(
            thread.pending_remote_frames[0].replication.name,
            "updated-parent"
        );

        // Create a hidden subframe local root for the same page; first_local_root
        // must update the PageState created by CreateRemoteFrame with hidden=true, focused=true.
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                opened_by_script: false,
                opener: None,
                permitted_sandboxed_navigator: None,
                local_root: sub_local,
                devtools_frame_token: DevToolsFrameToken([0xB3; 16]),
                page,
                is_main_frame: false,
                parent: Some(parent_remote),
                replication: FrameReplicationState {
                    name: protocol::bounded_frame_name("oopif-child"),
                    ..Default::default()
                },
                replaces: None,
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 2,
                },
                visual_properties: VisualProperties::default(),
                hidden: true,
                focused: true,
                is_focused_frame: false,
            },
        ));
        assert!(thread.engine.is_none());
        assert!(thread.pages[0].page_hidden);
        assert!(thread.pages[0].page_focused);

        // CommitNavigation creates the engine and replays pending remotes BEFORE local roots.
        assert!(thread.handle_message(
            Some(sub_local),
            commit_msg(sub_local, 1, "https://b.test/frame"),
        ));
        assert!(thread.pending_remote_frames.is_empty());

        let events = take_stub_events(&mut thread);
        let pos_remote = events
            .iter()
            .position(|e| e == "create_remote_frame:page=1:main=true:name=updated-parent")
            .expect("replayed remote frame");
        let pos_crash = events
            .iter()
            .position(|e| e == &format!("child_frame_crashed:{parent_remote}:true"))
            .expect("replayed crashed state");
        let pos_local = events
            .iter()
            .position(|e| e == "create_local_root:1:page=1")
            .expect("created local root");
        let pos_cfg = events
            .iter()
            .position(|e| e == "configure_local_root:1:main=false:parent=true:name=oopif-child")
            .expect("configured local root");
        let pos_name = events
            .iter()
            .position(|e| e == "set_frame_name:1:oopif-child")
            .expect("replicated name applied on first commit");
        assert!(
            pos_remote < pos_crash
                && pos_crash < pos_local
                && pos_local < pos_cfg
                && pos_cfg < pos_name
        );

        // Subframe local root suppresses tab-level UpdateTitle,
        // RequestClose, and NewContentTimeout, while
        // still emitting its own routed DidCommitNavigation and DidFinishLoad.
        {
            let mut active = thread.active_root(sub_local).unwrap();
            let doc = active
                .root
                .render_frames
                .top_document()
                .unwrap()
                .node()
                .clone();
            active.engine.as_mut().unwrap().dom_mut().mutate(|cx| {
                let d = doc.get(cx.gc);
                cx.set_load_ended(d);
                let win = cx.window_of(d).unwrap();
                cx.notify_activation(win);
            });
            active.update_title();
            active.tell_load();
            // Even if paint_holding was false on CommitNavigation, subframe must not
            // schedule a main-frame NewContentTimeout.
            assert!(active.root.new_content_due.is_none());
        }

        let sent: Vec<_> = from_renderer.try_iter().collect();
        assert!(
            sent.iter().any(|r| r.local_root == Some(sub_local)
                && matches!(r.msg, RendererHostMsg::DidCommitNavigation { frame, .. } if frame == sub_local)),
            "subframe must send routed DidCommitNavigation: {sent:?}"
        );
        assert!(
            sent.iter().any(|r| r.local_root == Some(sub_local)
                && matches!(
                    r.msg,
                    RendererHostMsg::DidFinishLoad {
                        navigation_id: 1,
                        ..
                    }
                )),
            "subframe local root must still send its own routed DidFinishLoad: {sent:?}"
        );
        assert!(
            sent.iter().all(|r| !matches!(
                r.msg,
                RendererHostMsg::UpdateTitle(_) | RendererHostMsg::RequestClose
            )),
            "subframe local root must not send tab-level host messages: {sent:?}"
        );

        // Live-engine remote messages: swap, update, crash, delete, and destroy local root.
        let child_local = LocalFrameToken([0x44; 16]);
        let child_remote = RemoteFrameToken([0x55; 16]);
        let restored_local = LocalFrameToken([0x66; 16]);
        assert!(thread.handle_message(
            Some(sub_local),
            RendererMsg::SwapLocalToRemote {
                frame: child_local,
                remote: child_remote,
                replication: FrameReplicationState {
                    name: protocol::bounded_frame_name("swapped"),
                    ..Default::default()
                },
                retire_epoch: 1,
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::DidUpdateReplicationState {
                remote: child_remote,
                replication: FrameReplicationState {
                    name: protocol::bounded_frame_name("swapped-2"),
                    ..Default::default()
                },
            },
        ));
        assert!(thread.handle_message(
            Some(sub_local),
            RendererMsg::ChildFrameCrashed {
                remote: child_remote,
                embed_epoch: 0,
            },
        ));
        assert!(thread.handle_message(
            Some(sub_local),
            RendererMsg::SwapRemoteToLocal {
                remote: child_remote,
                new_local: restored_local,
                devtools_frame_token: DevToolsFrameToken(restored_local.0),
                sandbox: protocol::sandbox::SandboxFlags::SCRIPTS,
                retire_epoch: 2,
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::DeleteRemoteFrame {
                remote: parent_remote,
                retire_epoch: 3,
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::DestroyLocalRoot {
                local_root: sub_local,
                swap: None,
                retire_epoch: 4,
            },
        ));
        thread.flush_frame_lifecycle_epoch();
        let before_barrier: Vec<_> = from_renderer.try_iter().collect();
        assert!(
            before_barrier.iter().any(|r| r.local_root.is_none()
                && matches!(r.msg, RendererHostMsg::AckFrameLifecycleEpoch(3))),
            "expected AckFrameLifecycleEpoch(3) before DestroyLocalRoot barrier: {before_barrier:?}"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let Some(task) = thread.thread.scheduler.next(
                TaskQueues::ALL,
                Some(deadline.saturating_duration_since(Instant::now())),
            ) else {
                break;
            };
            let is_barrier = matches!(task, MainThreadTask::FrameLifecycleBarrier(4));
            assert!(thread.run_task(task));
            if is_barrier {
                break;
            }
        }
        let acked: Vec<_> = from_renderer.try_iter().collect();
        assert!(
            acked.iter().any(|r| r.local_root.is_none()
                && matches!(r.msg, RendererHostMsg::AckFrameLifecycleEpoch(4))),
            "expected coalesced AckFrameLifecycleEpoch(4): {acked:?}"
        );

        let live_events = take_stub_events(&mut thread);
        assert!(live_events.contains(&format!(
            "swap_local_to_remote:{child_local}:{child_remote}:name=swapped"
        )));
        assert!(live_events.contains(&format!(
            "update_replication_state:{child_remote}:true:name=swapped-2"
        )));
        assert!(live_events.contains(&format!("child_frame_crashed:{child_remote}:true")));
        assert!(live_events.contains(&format!(
            "swap_remote_to_local:{child_remote}:{restored_local}:sandbox={}",
            protocol::sandbox::SandboxFlags::SCRIPTS.bits()
        )));
        assert!(live_events.contains(&format!("delete_remote_frame:{parent_remote}:true")));
        assert!(live_events.contains(&"destroy_local_root:1".to_owned()));
        assert!(live_events.contains(&"close_page:1".to_owned()));

        shutdown_test_thread(thread);
    }

    #[test]
    fn renderer_frame_client_routes_remote_tokens_and_guards_main_frame_messages() {
        use dom_api::FrameClient as _;

        let (tx, rx) = crossbeam_channel::unbounded();
        let (_sender, _comp, receiver) = crate::channel();
        let local_root = LocalFrameToken([0x77; 16]);
        let bound = BrowserSender::from(tx).bound(local_root);
        let log_agent = Rc::new(log_agent::LogAgent::new(bound.clone()));
        let network_agent = Rc::new(network_agent::NetworkAgent::new(
            bound.clone(),
            1,
            log_agent,
        ));
        let page_agent = Rc::new(page_agent::PageAgent::new(
            bound.clone(),
            network_agent.clone(),
        ));
        let dom_agent = Rc::new(dom_agent::DomAgent::new(bound.clone()));
        let opened_roots = Rc::new(OpenedRootFactory {
            process_to_browser: bound.clone(),
            id_prefix: 1,
            scheduler: receiver.scheduler.clone(),
            request_urls: crate::loader::RequestUrls::default(),
            blob_urls: BlobUrls::new(bound.clone()),
            xhr_streams: documents::XhrStreams::default(),
            media_players: media_player::MediaPlayers::default(),
            loader_roots: Default::default(),
            pending: RefCell::new(Vec::new()),
        });

        let make_client = |is_main_frame| documents::RendererFrameClient {
            local_root,
            is_main_frame,
            to_browser: bound.clone(),
            page_agent: page_agent.clone(),
            dom_agent: dom_agent.clone(),
            network_agent: network_agent.clone(),
            scheduler: receiver.scheduler.clone(),
            own_history_entries: OwnHistoryEntries::default(),
            opened_roots: opened_roots.clone(),
            last_sent_name: Default::default(),
            non_empty_srcdocs: Default::default(),
        };

        let mut dom = dom::Dom::new();
        let (doc, iframe) = dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let html = cx.create_element(doc, dom::QualName::html("html"));
            cx.append_child(doc, html).unwrap();
            let iframe = cx.create_element(doc, dom::QualName::html("iframe"));
            cx.append_child(html, iframe).unwrap();
            (cx.root(doc), cx.root(iframe))
        });

        // Subframe client suppresses UpdateTitle and RequestClose, but routes Remote tokens.
        let mut sub_client = make_client(false);
        sub_client.title_changed("Ignored");
        let close = dom::FrameNavigation::Close;
        let _ = sub_client.navigate(
            &dom_api::NavigationAsked {
                frame: Some(local_root),
                initiator: Some(local_root),
                top: true,
                document: &doc,
                navigation: &close,
                has_user_activation: false,
                referrer_policy: protocol::network::ReferrerPolicy::Default,
                noreferrer: false,
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            &dom,
        );
        let remote = RemoteFrameToken([0x88; 16]);
        sub_client.frame_policy_changed(
            FrameToken::Remote(remote),
            protocol::sandbox::SandboxFlags::SCRIPTS,
            protocol::permissions_policy::WireContainerPolicy::empty(),
        );
        let nav_src = dom_api::ChildNavigation::Src("https://c.test/".to_owned());
        let _ = sub_client.navigate_child(
            &dom_api::ChildNavigationAsked {
                frame: Some(FrameToken::Remote(remote)),
                parent: Some(local_root),
                owner: &iframe,
                document: None,
                initial: false,
                navigation: &nav_src,
                here: false,
                stack: None,
                has_user_activation: false,
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            &dom,
        );
        let nav_srcdoc = dom_api::ChildNavigation::Srcdoc("<p>hi</p>".to_owned());
        let _ = sub_client.navigate_child(
            &dom_api::ChildNavigationAsked {
                frame: Some(FrameToken::Remote(remote)),
                parent: Some(local_root),
                owner: &iframe,
                document: None,
                initial: false,
                navigation: &nav_srcdoc,
                here: false,
                stack: None,
                has_user_activation: false,
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            &dom,
        );
        let nav_clear = dom_api::ChildNavigation::Src("https://d.test/".to_owned());
        let _ = sub_client.navigate_child(
            &dom_api::ChildNavigationAsked {
                frame: Some(FrameToken::Remote(remote)),
                parent: Some(local_root),
                owner: &iframe,
                document: None,
                initial: false,
                navigation: &nav_clear,
                here: false,
                stack: None,
                has_user_activation: false,
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            &dom,
        );
        sub_client.frame_detached(FrameToken::Remote(remote));

        let sub_msgs: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert!(
            sub_msgs.iter().all(|m| !matches!(
                m,
                RendererHostMsg::UpdateTitle(_) | RendererHostMsg::RequestClose
            )),
            "subframe client must suppress UpdateTitle/RequestClose: {sub_msgs:?}"
        );
        assert!(matches!(
            sub_msgs.first(),
            Some(RendererHostMsg::DidChangeFramePolicy {
                frame,
                sandbox,
                ..
            }) if *frame == FrameToken::Remote(remote)
                && *sandbox == protocol::sandbox::SandboxFlags::SCRIPTS
        ));
        // Initial `Src` navigation without a prior `srcdoc` skips `DidChangeSrcDoc`.
        assert!(matches!(
            sub_msgs.get(1),
            Some(RendererHostMsg::BeginNavigation { frame, .. })
                if *frame == FrameToken::Remote(remote)
        ));
        // Non-empty `Srcdoc` sends `DidChangeSrcDoc` followed by `BeginNavigation`.
        assert!(matches!(
            sub_msgs.get(2),
            Some(RendererHostMsg::DidChangeSrcDoc { frame, srcdoc })
                if *frame == FrameToken::Remote(remote) && srcdoc.as_ref() == b"<p>hi</p>"
        ));
        assert!(matches!(
            sub_msgs.get(3),
            Some(RendererHostMsg::BeginNavigation { frame, .. })
                if *frame == FrameToken::Remote(remote)
        ));
        // Switching back to `Src` sends a single empty `DidChangeSrcDoc` to clear prior `srcdoc`.
        assert!(matches!(
            sub_msgs.get(4),
            Some(RendererHostMsg::DidChangeSrcDoc { frame, srcdoc })
                if *frame == FrameToken::Remote(remote) && srcdoc.is_empty()
        ));
        assert!(matches!(
            sub_msgs.get(5),
            Some(RendererHostMsg::BeginNavigation { frame, .. })
                if *frame == FrameToken::Remote(remote)
        ));
        assert!(matches!(
            sub_msgs.get(6),
            Some(RendererHostMsg::DidDetachFrame { frame })
                if *frame == FrameToken::Remote(remote)
        ));

        // Main-frame client DOES send UpdateTitle and RequestClose.
        let mut main_client = make_client(true);
        main_client.title_changed("Shown");
        let _ = main_client.navigate(
            &dom_api::NavigationAsked {
                frame: Some(local_root),
                initiator: Some(local_root),
                top: true,
                document: &doc,
                navigation: &close,
                has_user_activation: false,
                referrer_policy: protocol::network::ReferrerPolicy::Default,
                noreferrer: false,
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            &dom,
        );
        let main_msgs: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert!(matches!(
            main_msgs.first(),
            Some(RendererHostMsg::UpdateTitle(t)) if t == "Shown"
        ));
        assert!(matches!(
            main_msgs.get(1),
            Some(RendererHostMsg::RequestClose)
        ));

        // Frame name 64 KiB cap + dedup of repeated oversized names, srcdoc > 16 MiB
        // fallback + swap preservation, and oversized storage Remove suppression.
        let over_name = "n".repeat(protocol::MAX_FRAME_NAME_BYTES + 1);
        let exact_name = "e".repeat(protocol::MAX_FRAME_NAME_BYTES);
        let send_name = |client: &mut documents::RendererFrameClient, frame, value: String| {
            let nav = dom::FrameNavigation::Name(value);
            let _ = client.navigate(
                &dom_api::NavigationAsked {
                    frame: Some(frame),
                    initiator: Some(frame),
                    top: true,
                    document: &doc,
                    navigation: &nav,
                    has_user_activation: false,
                    referrer_policy: protocol::network::ReferrerPolicy::Default,
                    noreferrer: false,
                    manual_scroll_restoration: false,
                    scroll_offset: None,
                },
                &dom,
            );
        };
        send_name(&mut main_client, local_root, over_name.clone());
        send_name(&mut main_client, local_root, over_name.clone());
        send_name(&mut main_client, local_root, exact_name.clone());
        send_name(&mut main_client, local_root, over_name.clone());
        send_name(&mut main_client, local_root, over_name.clone());
        let name_msgs: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert_eq!(
            name_msgs.len(),
            3,
            "repeated oversized names must deduplicate: {name_msgs:?}"
        );
        assert!(
            matches!(&name_msgs[0], RendererHostMsg::DidChangeName { name, .. } if name.is_empty())
        );
        assert!(
            matches!(&name_msgs[1], RendererHostMsg::DidChangeName { name, .. } if name.len() == protocol::MAX_FRAME_NAME_BYTES)
        );
        assert!(
            matches!(&name_msgs[2], RendererHostMsg::DidChangeName { name, .. } if name.is_empty())
        );

        // Oversized child frame name maps to "" and seeds last_sent_name so a subsequent
        // oversized window.name assignment sends no duplicate DidChangeName.
        let child_local = LocalFrameToken([0x99; 16]);
        main_client.child_frame_created(
            &dom_api::ChildFrameMade {
                parent: local_root,
                parent_devtools: DevToolsFrameToken(local_root.0),
                frame: child_local,
                name: &over_name,
                created_by_script: true,
                stack: None,
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: &protocol::permissions_policy::WireContainerPolicy::empty(),
            },
            &dom,
        );
        send_name(&mut main_client, child_local, over_name);
        let child_msgs: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert_eq!(child_msgs.len(), 1);
        assert!(matches!(
            &child_msgs[0],
            RendererHostMsg::DidCreateChildFrame { name, .. } if name.is_empty()
        ));

        // Srcdoc > 16 MiB clears any prior non-empty srcdoc (even after a token swap)
        // while still initiating `about:srcdoc`, and a fresh oversized srcdoc emits no
        // redundant empty `DidChangeSrcDoc`.
        let set_srcdoc = |client: &mut documents::RendererFrameClient, frame, markup: String| {
            let nav = dom_api::ChildNavigation::Srcdoc(markup);
            let _ = client.navigate_child(
                &dom_api::ChildNavigationAsked {
                    frame: Some(frame),
                    parent: Some(local_root),
                    owner: &iframe,
                    document: None,
                    initial: false,
                    navigation: &nav,
                    here: false,
                    stack: None,
                    has_user_activation: false,
                    manual_scroll_restoration: false,
                    scroll_offset: None,
                },
                &dom,
            );
        };
        let swapped_remote = RemoteFrameToken([0xAA; 16]);
        set_srcdoc(
            &mut main_client,
            FrameToken::Local(child_local),
            "<p>old</p>".to_owned(),
        );
        main_client.frame_token_swapped(
            FrameToken::Local(child_local),
            FrameToken::Remote(swapped_remote),
        );
        let _ = rx.try_iter().count();
        let over_srcdoc = "s".repeat(protocol::MAX_SRCDOC_BYTES + 1);
        set_srcdoc(
            &mut main_client,
            FrameToken::Remote(swapped_remote),
            over_srcdoc.clone(),
        );
        let clear_msgs: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert_eq!(clear_msgs.len(), 2, "{clear_msgs:?}");
        assert!(matches!(
            &clear_msgs[0],
            RendererHostMsg::DidChangeSrcDoc { frame, srcdoc }
                if *frame == FrameToken::Remote(swapped_remote) && srcdoc.is_empty()
        ));
        assert!(matches!(
            &clear_msgs[1],
            RendererHostMsg::BeginNavigation { frame, .. }
                if *frame == FrameToken::Remote(swapped_remote)
        ));
        // Second oversized srcdoc has no prior non-empty srcdoc -> no DidChangeSrcDoc.
        set_srcdoc(
            &mut main_client,
            FrameToken::Remote(swapped_remote),
            over_srcdoc,
        );
        let second_over: Vec<_> = rx.try_iter().map(|r| r.msg).collect();
        assert_eq!(second_over.len(), 1, "{second_over:?}");
        assert!(matches!(
            &second_over[0],
            RendererHostMsg::BeginNavigation { .. }
        ));

        // StorageHost drops oversized Remove keys (> 10 MiB + 100 KiB UTF-16 quota).
        let storage_host = documents::RendererStorageHost {
            to_browser: bound.clone(),
            scheduler: receiver.scheduler.clone(),
        };
        dom_api::StorageHost::storage_changed(
            &storage_host,
            dom::StorageChange {
                area: 1,
                mutation: dom::StorageMutation::Remove {
                    key: "k".repeat(6 << 20), // 12 MiB UTF-16 quota > 10.1 MiB allowance
                },
                source: 1,
                url: "https://a.test/".to_owned(),
            },
        );
        assert!(
            rx.try_iter().next().is_none(),
            "oversized Remove key must not send IPC"
        );
        dom_api::StorageHost::storage_changed(
            &storage_host,
            dom::StorageChange {
                area: 1,
                mutation: dom::StorageMutation::Remove {
                    key: "ok".to_owned(),
                },
                source: 1,
                url: "https://a.test/".to_owned(),
            },
        );
        assert!(matches!(
            rx.try_iter().next().map(|r| r.msg),
            Some(RendererHostMsg::ChangeStorage {
                change: protocol::renderer::StorageChange::Remove { key },
                ..
            }) if key == "ok"
        ));
    }

    #[test]
    fn should_send_child_visual_properties_debounces_small_scrolls_and_syncs_boundaries() {
        let initial = SentChildVisualProperties {
            size: gfx::SizeF::new(200.0, 400.0),
            viewport_intersection: RectF::new(0.0, 0.0, 200.0, 300.0),
            visible: true,
            scrolling_disabled: false,
        };
        assert!(should_send_child_visual_properties(None, initial));
        assert!(!should_send_child_visual_properties(Some(initial), initial));

        // Pure scroll under 128 CSS px threshold is suppressed.
        let small_scroll = SentChildVisualProperties {
            viewport_intersection: RectF::new(0.0, 100.0, 200.0, 300.0),
            ..initial
        };
        assert!(!should_send_child_visual_properties(
            Some(initial),
            small_scroll
        ));

        // Pure scroll at/above 128 CSS px threshold sends immediately.
        let large_scroll = SentChildVisualProperties {
            viewport_intersection: RectF::new(0.0, 128.0, 200.0, 300.0),
            ..initial
        };
        assert!(should_send_child_visual_properties(
            Some(initial),
            large_scroll
        ));

        // Size change always sends immediately even with unchanged intersection.
        let resized = SentChildVisualProperties {
            size: gfx::SizeF::new(201.0, 400.0),
            ..initial
        };
        assert!(should_send_child_visual_properties(Some(initial), resized));

        // Visibility change always sends immediately.
        let hidden = SentChildVisualProperties {
            visible: false,
            ..initial
        };
        assert!(should_send_child_visual_properties(Some(initial), hidden));

        // Leaving and re-entering viewport (empty <-> non-empty) always sends.
        let offscreen = SentChildVisualProperties {
            viewport_intersection: RectF::default(),
            ..initial
        };
        assert!(should_send_child_visual_properties(
            Some(initial),
            offscreen
        ));
        assert!(!should_send_child_visual_properties(
            Some(offscreen),
            offscreen
        ));
        assert!(should_send_child_visual_properties(
            Some(offscreen),
            initial
        ));

        // Toggling `scrolling="no"` always sends immediately.
        let scrolling_disabled = SentChildVisualProperties {
            scrolling_disabled: true,
            ..initial
        };
        assert!(should_send_child_visual_properties(
            Some(initial),
            scrolling_disabled
        ));
    }

    #[test]
    fn set_remote_frame_surface_buffers_before_engine_and_routes_after() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let page = PageToken(1);
        let root = LocalFrameToken([0x01; 16]);
        let remote = RemoteFrameToken([0xAA; 16]);
        let surface = protocol::viz::SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
            local_surface_id: protocol::viz::LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: protocol::viz::EmbedToken([0x55; 16]),
            },
        };

        thread.handle_message(
            None,
            RendererMsg::CreateRemoteFrame {
                opener: None,
                permitted_sandboxed_navigator: None,
                page,
                token: remote,
                devtools_frame_token: DevToolsFrameToken([0x11; 16]),
                parent: None,
                previous_sibling: None,
                is_main_frame: false,
                replication: FrameReplicationState::default(),
            },
        );
        thread.handle_message(
            Some(root),
            RendererMsg::SetRemoteFrameSurface {
                remote,
                surface_id: Some(surface),
                embed_epoch: 0,
            },
        );
        assert_eq!(thread.pending_remote_frames.len(), 1);
        assert_eq!(thread.pending_remote_frames[0].surface_id, Some(surface));

        // Creating a local root and instantiating the engine replays the buffered surface.
        thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                opened_by_script: false,
                opener: None,
                permitted_sandboxed_navigator: None,
                local_root: root,
                devtools_frame_token: DevToolsFrameToken([0x22; 16]),
                page,
                is_main_frame: true,
                parent: None,
                replication: FrameReplicationState::default(),
                replaces: None,
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: true,
            },
        );
        thread.ensure_engine(false);
        let events = take_stub_events(&mut thread);
        assert!(
            events
                .iter()
                .any(|e| e == &format!("set_remote_frame_surface:{remote}:true:true")),
            "buffered surface must replay into engine: {events:?}"
        );

        // Live updates after engine startup route directly to engine and request a main frame.
        let before = thread.local_roots[0]
            .widget
            .as_ref()
            .unwrap()
            .main_frame_requests;
        thread.handle_message(
            Some(root),
            RendererMsg::SetRemoteFrameSurface {
                remote,
                surface_id: None,
                embed_epoch: 0,
            },
        );
        let after = thread.local_roots[0]
            .widget
            .as_ref()
            .unwrap()
            .main_frame_requests;
        assert!(after > before);
        let live_events = take_stub_events(&mut thread);
        assert!(
            live_events
                .iter()
                .any(|e| e == &format!("set_remote_frame_surface:{remote}:true:false"))
        );
    }

    /// A committed document has the Content Security Policies its commit
    /// carries, parsed again here with the `'self'` they were sent with
    /// (not the document's own URL's); the next document has its own
    /// commit's, none for a commit of none.
    #[test]
    fn a_committed_document_has_its_commits_content_security_policies() {
        use protocol::content_security_policy::WireContentSecurityPolicies;
        use site::csp::{Delivery, Directive, Disposition, Policy, SelfSource};

        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0xC1; 16]);
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                local_root: root,
                devtools_frame_token: DevToolsFrameToken([0xC2; 16]),
                page: PageToken(11),
                is_main_frame: true,
                parent: None,
                replication: FrameReplicationState::default(),
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: true,
                replaces: None,
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
            },
        ));
        let committed_policies = |thread: &mut RenderThread| -> Arc<[Policy]> {
            let active = thread.active_root(root).unwrap();
            let document = active
                .root
                .render_frames
                .top_document()
                .unwrap()
                .node()
                .clone();
            active
                .engine
                .as_mut()
                .unwrap()
                .dom_mut()
                .read(|cx| cx.document_content_security_policies(document.get(cx.gc)))
        };
        // The policies of an `about:blank`'s creator, at another origin.
        let creator = SelfSource::new("https", "creator.test", Some(8443));
        let sent = [
            Policy::parse(
                "img-src 'self'; nonsense",
                Disposition::Enforce,
                Delivery::Header,
                &creator,
            ),
            Policy::parse(
                "font-src 'none'",
                Disposition::Report,
                Delivery::Meta,
                &creator,
            ),
        ];
        let mut commit = commit_msg(root, 1, "https://a.test/");
        if let RendererMsg::CommitNavigation {
            content_security_policies,
            ..
        } = &mut commit
        {
            *content_security_policies = WireContentSecurityPolicies::from_site(&sent);
        }
        assert!(thread.handle_message(Some(root), commit));
        let got = committed_policies(&mut thread);
        assert_eq!(got.as_ref(), sent.as_slice());
        assert_eq!(got[0].self_source(), &creator);
        assert_eq!(got[0].value(Directive::ImgSrc), Some("'self'"));
        assert_eq!(got[0].errors().len(), 1, "told again, for the console");
        assert_eq!(got[1].disposition(), Disposition::Report);
        assert_eq!(got[1].delivery(), Delivery::Meta);

        assert!(thread.handle_message(Some(root), commit_msg(root, 2, "https://a.test/next")));
        assert!(committed_policies(&mut thread).is_empty());

        assert!(thread.handle_message(
            None,
            RendererMsg::DestroyLocalRoot {
                local_root: root,
                swap: None,
                retire_epoch: 0,
            },
        ));
        shutdown_test_thread(thread);
    }

    /// A main frame's local root at `https://a.test/`, of a page of its own
    /// (`page`, also its frame sink's number).
    fn create_committed_root(
        thread: &mut RenderThread,
        root: LocalFrameToken,
        devtools_frame_token: DevToolsFrameToken,
        page: u32,
    ) {
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                local_root: root,
                devtools_frame_token,
                page: PageToken(u64::from(page)),
                is_main_frame: true,
                parent: None,
                replication: FrameReplicationState::default(),
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: page,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: true,
                replaces: None,
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
            },
        ));
        assert!(thread.handle_message(Some(root), commit_msg(root, 1, "https://a.test/")));
    }

    fn destroy_root(thread: &mut RenderThread, root: LocalFrameToken) {
        assert!(thread.handle_message(
            None,
            RendererMsg::DestroyLocalRoot {
                local_root: root,
                swap: None,
                retire_epoch: 0,
            },
        ));
    }

    /// A player that asked for its element's file by request 7, for `root`'s
    /// document, with nothing else to do.
    fn ask_for_a_media_elements_file(
        thread: &mut RenderThread,
        root: LocalFrameToken,
    ) -> Box<dyn dom::MediaPlayer> {
        let node = dom::NodeId::from_raw(1);
        let load = dom::MediaLoad {
            element: node,
            player: 1,
            document: node,
            url: "https://a.test/a.wav".to_owned(),
            cors: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            upgrade_if_insecure: false,
            preload: dom::MediaPreload::Auto,
            is_video: false,
            of_source: false,
        };
        let active = thread.active_root(root).unwrap();
        let destination = protocol::network::RequestDestination::Audio;
        let request = media_player::MediaRequest {
            request: protocol::network::ResourceRequest::try_new(&load.url, destination).unwrap(),
            origin: dom_api::FetchOrigin::default(),
            to_browser: active.root.to_browser.clone(),
            network_agent: active.root.network_agent.clone(),
            request_urls: active.thread.request_urls.clone(),
        };
        active.thread.request_urls.sent_by_sink(7, root, true, None);
        let player =
            active
                .thread
                .media_players
                .create(&load, (7, root), request, &active.thread.scheduler);
        while thread.thread.scheduler.try_next(TaskQueues::ALL).is_some() {}
        player
    }

    fn told_there_is_no_file(thread: &RenderThread) -> bool {
        matches!(
            thread.thread.scheduler.try_next(TaskQueues::ALL),
            Some(MainThreadTask::Media {
                player: 7,
                event: MediaEvent::NoFile,
            })
        )
    }

    /// The request for a media element's file fails before the browser has it
    /// (its document has no loader, or the channel is closed): the element's
    /// load fails, as if there were no such file.
    #[test]
    fn a_media_elements_request_that_isnt_sent_fails() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0xD1; 16]);
        create_committed_root(&mut thread, root, DevToolsFrameToken([0xD2; 16]), 1);
        let _player = ask_for_a_media_elements_file(&mut thread, root);

        let scheduler = thread.thread.scheduler.clone();
        scheduler.post_request_failed(7, "https://a.test/a.wav");
        let failed = scheduler.try_next(TaskQueues::ALL).unwrap();
        assert!(thread.run_task(failed));
        assert!(thread.thread.request_urls.owner(7).is_none());
        assert!(told_there_is_no_file(&thread));
        destroy_root(&mut thread, root);
        shutdown_test_thread(thread);
    }

    /// The stream of a video's pictures may be known long after the element was told
    /// how large they are: its page is drawn again for it.
    #[test]
    fn a_videos_stream_asks_for_a_frame() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0xD1; 16]);
        create_committed_root(&mut thread, root, DevToolsFrameToken([0xD2; 16]), 1);
        let _player = ask_for_a_media_elements_file(&mut thread, root);
        // A frame that is asked for while there are none is seen by this.
        let is_asked_for = |thread: &mut RenderThread, event| {
            let root = thread
                .local_roots
                .iter_mut()
                .find(|r| r.token == root)
                .unwrap();
            root.visual_properties.throttled = true;
            root.intersections_due = None;
            let token = root.token;
            thread.tell_media_element(7, event);
            let root = thread.local_roots.iter().find(|r| r.token == token);
            root.unwrap().intersections_due.is_some()
        };
        let stream = protocol::viz::VideoStreamId(1);
        assert!(!is_asked_for(&mut thread, MediaEvent::NoFile));
        assert!(is_asked_for(&mut thread, MediaEvent::Stream(stream)));
        destroy_root(&mut thread, root);
        shutdown_test_thread(thread);
    }

    /// What a page gives is played with the page's memory for pictures, if it is shown.
    #[test]
    fn a_player_of_what_a_page_gives_begins() {
        for is_there in [true, false] {
            let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
            let root = LocalFrameToken([0xD1; 16]);
            create_committed_root(&mut thread, root, DevToolsFrameToken([0xD2; 16]), 1);
            let node = dom::NodeId::from_raw(1);
            let load = dom::MediaLoad {
                element: node,
                player: 1,
                document: node,
                url: "blob:https://a.test/1".to_owned(),
                cors: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                upgrade_if_insecure: false,
                preload: dom::MediaPreload::Auto,
                is_video: true,
                of_source: true,
            };
            let scheduler = thread.thread.scheduler.clone();
            let players = thread.thread.media_players.clone();
            let _handle = players.create_of_page(&load, (7, root), &scheduler);
            let Some(ElementPlayer::Page(page)) = players.player(7) else {
                panic!("it is its page's");
            };
            if !is_there {
                destroy_root(&mut thread, root);
            }
            while let Some(task) = scheduler.try_next(TaskQueues::ALL) {
                assert!(thread.run_task(task));
            }
            assert!(page.playback.started.borrow().is_some());
            if is_there {
                destroy_root(&mut thread, root);
            }
            shutdown_test_thread(thread);
        }
    }

    /// Of a response that isn't the file's (a 404's), no more is wanted once
    /// its head has come: its body may take for ever. Of the file's, the
    /// request is over with its body.
    #[test]
    fn a_media_elements_request_is_over() {
        for status in [404, 200] {
            let (mut thread, from_renderer, _viz_rx) = make_test_thread();
            let root = LocalFrameToken([0xD1; 16]);
            create_committed_root(&mut thread, root, DevToolsFrameToken([0xD2; 16]), 1);
            let _player = ask_for_a_media_elements_file(&mut thread, root);
            let (_producer, body_pipe) = ipc::data_pipe::create(64);
            let mut head = crate::body_collector::tests::head(&[]);
            head.status = status;
            while from_renderer.try_recv().is_ok() {}
            assert!(thread.handle_message(
                Some(root),
                RendererMsg::ResourceResponseHead {
                    request_id: 7,
                    worker: None,
                    head,
                    body_pipe,
                    collect: false,
                },
            ));
            let cancelled = from_renderer
                .try_iter()
                .any(|sent| matches!(sent.msg, RendererHostMsg::CancelResource { .. }));
            let refused = status == 404;
            assert_eq!(cancelled, refused, "{status}");
            assert_eq!(told_there_is_no_file(&thread), refused, "{status}");
            assert_eq!(thread.thread.request_urls.owner(7).is_none(), refused);
            if !refused {
                assert!(thread.handle_message(
                    Some(root),
                    RendererMsg::ResourceComplete {
                        request_id: 7,
                        worker: None,
                        status: protocol::network::CompletionStatus {
                            error: None,
                            encoded_body_length: 0,
                            decoded_body_length: 0,
                            completion_time: ipc::TimeTicks::now(),
                        },
                    },
                ));
                assert!(thread.thread.request_urls.owner(7).is_none());
            }
            destroy_root(&mut thread, root);
            shutdown_test_thread(thread);
        }
    }

    /// The rest of a file is asked for in the name of the document that asked
    /// for it first; not if that one's local root is gone. The player is told
    /// that it doesn't come, rather than to wait for ever.
    #[test]
    fn the_rest_of_a_media_elements_file() {
        for goes in [false, true] {
            let (mut thread, from_renderer, _viz_rx) = make_test_thread();
            let root = LocalFrameToken([0xD1; 16]);
            create_committed_root(&mut thread, root, DevToolsFrameToken([0xD2; 16]), 1);
            let _player = ask_for_a_media_elements_file(&mut thread, root);
            let (mut producer, body_pipe) = ipc::data_pipe::create(64);
            producer.try_write(vec![0; 9].into()).unwrap();
            drop(producer);
            let respond = RendererMsg::ResourceResponseHead {
                request_id: 7,
                worker: None,
                head: crate::body_collector::tests::head(&[("content-length", "99")]),
                body_pipe,
                collect: false,
            };
            assert!(thread.handle_message(Some(root), respond));
            let breaks_off = RendererMsg::ResourceComplete {
                request_id: 7,
                worker: None,
                status: protocol::network::CompletionStatus {
                    error: Some(protocol::network::NetError::new(
                        protocol::network::NetErrorCode::ConnectionReset,
                        "",
                    )),
                    encoded_body_length: 9,
                    decoded_body_length: 9,
                    completion_time: ipc::TimeTicks::now(),
                },
            };
            assert!(thread.handle_message(Some(root), breaks_off));
            if goes {
                destroy_root(&mut thread, root);
            }
            while from_renderer.try_recv().is_ok() {}
            let scheduler = thread.thread.scheduler.clone();
            // Its loader is none, in this test: the request fails here.
            let mut events = Vec::new();
            while !matches!(events.last(), Some(MediaEvent::Player(..))) {
                let task = scheduler.next(TaskQueues::ALL, None).unwrap();
                if let MainThreadTask::Media { player: 7, event } = task {
                    events.push(event);
                }
                assert!(thread.run_task(task));
            }
            assert_eq!(events[0], MediaEvent::Wanted);
            let network = media::Error::Read(media::ReadError::Network);
            let failed = MediaEvent::Player(0, media::PlayerEvent::Error(network));
            assert_eq!(events.last(), Some(&failed));
            let players = &thread.thread.media_players;
            assert_eq!(players.of(7).is_some(), goes, "it is of another request");
            if !goes {
                destroy_root(&mut thread, root);
            }
            shutdown_test_thread(thread);
        }
    }

    const SVG_URL: &str = "https://a.test/a.svg";

    /// What the list of available images gives a background of `root`'s
    /// document asking for [`SVG_URL`], and the image's key.
    fn ask_for_svg(
        thread: &mut RenderThread,
        root: LocalFrameToken,
    ) -> (Option<dom::Image>, dom::ImageCacheKey) {
        let active = thread.active_root(root).unwrap();
        let document = active
            .root
            .render_frames
            .top_document()
            .unwrap()
            .node()
            .clone();
        active.engine.as_mut().unwrap().dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            let asker = dom::BackgroundAsker::of_sheet(None);
            let image = cx
                .background_image_for(SVG_URL, cx.node_id(document), asker)
                .unwrap();
            (
                image,
                cx.image_cache_key(document, SVG_URL.to_owned(), None),
            )
        })
    }

    /// [`SVG_URL`]'s image, which `root`'s document fetched, come.
    fn svg_comes(thread: &mut RenderThread, root: LocalFrameToken, key: &dom::ImageCacheKey) {
        let mut head = *crate::body_collector::tests::head(&[]);
        head.url = SVG_URL.to_owned();
        head.mime_type = "image/svg+xml".to_owned();
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'/>";
        let response = protocol::network::ResourceResponse {
            head,
            encoded_body_length: 0,
            body: protocol::BigBuffer::from(svg.to_vec()),
        };
        assert!(
            thread
                .active_root(root)
                .unwrap()
                .image_loaded(key, &Ok(response))
        );
    }

    /// Whether the thread has the SVG image numbered `id` to paint.
    fn svg_kept(thread: &RenderThread, id: u64) -> bool {
        thread
            .thread
            .shared
            .with_svg_images(|images| images.get(id).is_some())
    }

    /// An SVG image a local root's document fetched, a document of the
    /// same origin of another local root on the thread takes from the
    /// DOM's list of available images: the other's frame paints it, from
    /// the thread's SVG images. They keep it while a document holds it,
    /// and let it go as the next document shows after none does.
    #[test]
    fn an_svg_image_is_the_threads_while_a_document_holds_it() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let roots = [LocalFrameToken([0xD1; 16]), LocalFrameToken([0xD3; 16])];
        create_committed_root(&mut thread, roots[0], DevToolsFrameToken([0xD2; 16]), 21);
        create_committed_root(&mut thread, roots[1], DevToolsFrameToken([0xD4; 16]), 22);
        let (image, key) = ask_for_svg(&mut thread, roots[0]);
        assert!(image.is_none(), "fetched");
        svg_comes(&mut thread, roots[0], &key);
        let (Some(dom::Image::Svg(image, _)), _) = ask_for_svg(&mut thread, roots[1]) else {
            panic!("the list's SVG image");
        };
        let id = image.id();
        drop(image);
        // The other root's frame paints it.
        let active = thread.active_root(roots[1]).unwrap();
        let (_, frame) = documents::engine_frame(active.engine, active.root.root_frame).unwrap();
        assert!(
            frame
                .shared
                .with_svg_images(|images| images.get(id).is_some())
        );
        // The first root's document goes: the other's holds it still.
        assert!(thread.handle_message(
            Some(roots[0]),
            commit_msg(roots[0], 2, "https://a.test/next")
        ));
        assert!(svg_kept(&thread, id));
        assert!(thread.handle_message(
            Some(roots[1]),
            commit_msg(roots[1], 2, "https://a.test/next")
        ));
        assert!(!svg_kept(&thread, id), "held no more");
        for root in roots {
            destroy_root(&mut thread, root);
        }
        shutdown_test_thread(thread);
    }

    /// Script has an SVG image to draw on a canvas painted for it there and then, and none that
    /// isn't there.
    #[test]
    fn an_svg_image_is_painted_for_a_canvas() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0xD7; 16]);
        create_committed_root(&mut thread, root, DevToolsFrameToken([0xD8; 16]), 24);
        let (_, key) = ask_for_svg(&mut thread, root);
        svg_comes(&mut thread, root, &key);
        let (Some(dom::Image::Svg(image, _)), _) = ask_for_svg(&mut thread, root) else {
            panic!("the SVG image");
        };
        let active = thread.active_root(root).unwrap();
        let (dom, frame) = documents::engine_frame(active.engine, active.root.root_frame).unwrap();
        let mut draw = |image, width, height| {
            let size = gfx::SizeF::new(width, height);
            let draw =
                |cx: &dom::Cx<'_, '_>| dom_api::FrameLayout::svg_drawing(frame, cx, image, size);
            let drawing = dom.read(draw)?;
            Some((drawing.size.width, drawing.size.height))
        };
        assert_eq!(draw(image.id(), 40.0, 10.0), Some((4.0, 2.0)));
        assert_eq!(draw(image.id() + 1, 40.0, 10.0), None);
        drop(image);
        destroy_root(&mut thread, root);
        shutdown_test_thread(thread);
    }

    /// The SVG images kept as the renderer ends go before the DOM, whose
    /// documents they hold.
    #[test]
    fn the_svg_images_go_before_the_dom() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root = LocalFrameToken([0xD5; 16]);
        create_committed_root(&mut thread, root, DevToolsFrameToken([0xD6; 16]), 23);
        let (_, key) = ask_for_svg(&mut thread, root);
        svg_comes(&mut thread, root, &key);
        destroy_root(&mut thread, root);
        assert!(svg_kept(&thread, 0), "nothing let it go since");
        shutdown_test_thread(thread);
    }

    #[test]
    fn focused_frame_buffers_before_commit_syncs_a_b_a_repaints_and_clears_caret_blink() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let page = PageToken(9);
        let root_a1 = LocalFrameToken([0xA1; 16]);
        let root_a2 = LocalFrameToken([0xA2; 16]);

        // Create two local roots on the SAME page (A-B-A): A1 is initially
        // focused, A2 is not (`is_focused_frame: false`).
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                local_root: root_a1,
                devtools_frame_token: DevToolsFrameToken([0xB1; 16]),
                page,
                is_main_frame: true,
                parent: None,
                replication: FrameReplicationState::default(),
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: true,
                replaces: None,
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                local_root: root_a2,
                devtools_frame_token: DevToolsFrameToken([0xB2; 16]),
                page,
                is_main_frame: false,
                parent: Some(RemoteFrameToken([0xC1; 16])),
                replication: FrameReplicationState::default(),
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 2,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: false,
                replaces: None,
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
            },
        ));

        // Send `SetFocusedFrame(Local(root_a2))` BEFORE A2 commits its first document:
        // it must buffer in `initial_focused_frame` and apply via `init_focused_frame` on commit.
        assert!(thread.handle_message(
            Some(root_a2),
            RendererMsg::SetFocusedFrame {
                target: FocusedFrameTarget::Local(root_a2),
            },
        ));
        assert!(thread.handle_message(Some(root_a1), commit_msg(root_a1, 1, "https://a.test/"),));
        assert!(thread.handle_message(
            Some(root_a2),
            commit_msg(root_a2, 2, "https://a.test/inner"),
        ));
        let events = take_stub_events(&mut thread);
        assert!(
            events.iter().any(|e| e
                == &format!(
                    "init_focused_frame:2:{:?}",
                    FocusedFrameTarget::Local(root_a2)
                )),
            "buffered SetFocusedFrame must initialize A2 on first commit: {events:?}"
        );

        // `SetFocus(false)` arriving on A1 must request a main frame on BOTH A1 and A2
        // (even though they share `PageState::page_focused`).
        let a1_before = thread
            .active_root(root_a1)
            .unwrap()
            .widget_opt()
            .unwrap()
            .main_frame_requests;
        let a2_before = thread
            .active_root(root_a2)
            .unwrap()
            .widget_opt()
            .unwrap()
            .main_frame_requests;
        assert!(thread.handle_message(Some(root_a1), RendererMsg::SetFocus(false)));
        let a1_after = thread
            .active_root(root_a1)
            .unwrap()
            .widget_opt()
            .unwrap()
            .main_frame_requests;
        let a2_after = thread
            .active_root(root_a2)
            .unwrap()
            .widget_opt()
            .unwrap()
            .main_frame_requests;
        assert!(a1_after > a1_before, "A1 must repaint on SetFocus(false)");
        assert!(
            a2_after > a2_before,
            "sibling A2 on the same page must also repaint on SetFocus(false)"
        );

        // Caret blink timer cleanup:
        // 1) `blink_caret` stops and clears `next_caret_blink` when `!has_caret()`.
        thread.thread.caret_blink_interval = Some(Duration::from_millis(500));
        let past = Instant::now() - Duration::from_secs(1);
        thread.local_roots[0].next_caret_blink = Some(past);
        {
            let mut active = thread.active_root(root_a1).unwrap();
            active.blink_caret();
            assert!(
                active.root.next_caret_blink.is_none(),
                "blink_caret must clear timer when document has no caret"
            );
        }
        // 2) `commit_document_navigation` clears any pending `next_caret_blink`.
        thread.local_roots[0].next_caret_blink = Some(Instant::now() + Duration::from_secs(60));
        assert!(
            thread.handle_message(Some(root_a1), commit_msg(root_a1, 3, "https://a.test/next"),)
        );
        assert!(
            thread.local_roots[0].next_caret_blink.is_none(),
            "navigation commit must clear pending caret blink timer"
        );

        assert!(thread.handle_message(
            None,
            RendererMsg::DestroyLocalRoot {
                local_root: root_a2,
                swap: None,
                retire_epoch: 0,
            },
        ));
        assert!(thread.handle_message(
            None,
            RendererMsg::DestroyLocalRoot {
                local_root: root_a1,
                swap: None,
                retire_epoch: 0,
            },
        ));
        shutdown_test_thread(thread);
    }

    #[test]
    fn gutter_color_for_main_and_subframe_backgrounds() {
        use documents::gutter_color_for;
        use gfx::Color;

        // Main frames composite over opaque white.
        assert_eq!(gutter_color_for(true, None), Color::WHITE);
        assert_eq!(
            gutter_color_for(true, Some(Color::rgb(30, 30, 30))),
            Color::rgb(30, 30, 30)
        );
        // rgba(0, 0, 0, 128) over white -> (0*128 + 255*127 + 127)/255 = 127.
        assert_eq!(
            gutter_color_for(true, Some(Color::rgba(0, 0, 0, 128))),
            Color::rgb(127, 127, 127)
        );

        // Out-of-process subframes preserve raw alpha (transparent when unset).
        assert_eq!(gutter_color_for(false, None), Color::TRANSPARENT);
        assert_eq!(
            gutter_color_for(false, Some(Color::rgb(30, 30, 30))),
            Color::rgb(30, 30, 30)
        );
        assert_eq!(
            gutter_color_for(false, Some(Color::rgba(0, 0, 255, 128))),
            Color::rgba(0, 0, 255, 128)
        );
    }

    #[test]
    fn begin_impl_frame_deadline_enabled_only_when_not_waiting_for_all_stages() {
        assert_eq!(begin_impl_frame_deadline_for(true), None);
        assert_eq!(
            begin_impl_frame_deadline_for(false),
            Some(compositor::DEFAULT_BEGIN_IMPL_FRAME_DEADLINE)
        );
    }

    #[test]
    fn destroy_local_root_holds_frame_lifecycle_ack_until_compositor_barrier() {
        let (mut thread, from_renderer, _viz_rx) = make_test_thread();
        let page = PageToken(11);
        let root_a1 = LocalFrameToken([0xD1; 16]);
        let root_a2 = LocalFrameToken([0xD2; 16]);
        let create = |local_root, is_main_frame, sink_id| RendererMsg::CreateLocalRoot {
            local_root,
            devtools_frame_token: DevToolsFrameToken(local_root.0),
            page,
            is_main_frame,
            parent: (!is_main_frame).then_some(RemoteFrameToken([0xD9; 16])),
            replication: FrameReplicationState::default(),
            frame_sink_id: FrameSinkId {
                client_id: 1,
                sink_id,
            },
            visual_properties: VisualProperties::default(),
            hidden: false,
            focused: true,
            is_focused_frame: is_main_frame,
            replaces: None,
            opener: None,
            permitted_sandboxed_navigator: None,
            opened_by_script: false,
        };
        assert!(thread.handle_message(None, create(root_a1, true, 1)));
        assert!(thread.handle_message(None, create(root_a2, false, 2)));
        let _ = from_renderer.try_iter().count();

        // Non-destroy retirement epoch flushes immediately.
        assert!(thread.handle_message(None, RendererMsg::RetireFrameEpoch { retire_epoch: 1 }));
        thread.flush_frame_lifecycle_epoch();
        let acks: Vec<u64> = from_renderer
            .try_iter()
            .filter_map(|r| match r.msg {
                RendererHostMsg::AckFrameLifecycleEpoch(epoch) => Some(epoch),
                _ => None,
            })
            .collect();
        assert_eq!(acks, [1]);

        // DestroyLocalRoot(2) followed by RetireFrameEpoch(3) must hold both
        // epochs behind the compositor barrier until FrameLifecycleBarrier(2) runs.
        assert!(thread.handle_message(
            None,
            RendererMsg::DestroyLocalRoot {
                local_root: root_a2,
                swap: None,
                retire_epoch: 2,
            },
        ));
        assert!(thread.handle_message(None, RendererMsg::RetireFrameEpoch { retire_epoch: 3 }));
        thread.flush_frame_lifecycle_epoch();
        let premature_acks: Vec<u64> = from_renderer
            .try_iter()
            .filter_map(|r| match r.msg {
                RendererHostMsg::AckFrameLifecycleEpoch(epoch) => Some(epoch),
                _ => None,
            })
            .collect();
        assert!(
            premature_acks.is_empty(),
            "AckFrameLifecycleEpoch must wait for compositor Shutdown barrier: {premature_acks:?}"
        );

        // Drain main-thread tasks until the compositor barrier completes.
        let mut saw_barrier = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !saw_barrier && Instant::now() < deadline {
            let Some(task) = thread.thread.scheduler.next(
                TaskQueues::ALL,
                Some(deadline.saturating_duration_since(Instant::now())),
            ) else {
                break;
            };
            if matches!(task, MainThreadTask::FrameLifecycleBarrier(2)) {
                saw_barrier = true;
            }
            assert!(thread.run_task(task));
        }
        assert!(saw_barrier, "compositor must post FrameLifecycleBarrier(2)");
        let final_acks: Vec<u64> = from_renderer
            .try_iter()
            .filter_map(|r| match r.msg {
                RendererHostMsg::AckFrameLifecycleEpoch(epoch) => Some(epoch),
                _ => None,
            })
            .collect();
        assert_eq!(final_acks, [3]);

        shutdown_test_thread(thread);
    }

    #[test]
    fn webdriver_value_out_enforces_max_depth() {
        let (mut thread, _from_renderer, _viz_rx) = make_test_thread();
        let root_a1 = LocalFrameToken([0xDA; 16]);
        let page = PageToken(11);
        assert!(thread.handle_message(
            None,
            RendererMsg::CreateLocalRoot {
                local_root: root_a1,
                devtools_frame_token: DevToolsFrameToken(root_a1.0),
                page,
                is_main_frame: true,
                parent: None,
                replication: FrameReplicationState::default(),
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                },
                visual_properties: VisualProperties::default(),
                hidden: false,
                focused: true,
                is_focused_frame: true,
                replaces: None,
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
            },
        ));
        let mut active = thread.active_root(root_a1).expect("local root exists");

        let make_nested_array = |levels: usize| {
            let mut v = dom_api::WebDriverValue::Null;
            for _ in 0..levels {
                v = dom_api::WebDriverValue::Array(vec![v]);
            }
            v
        };
        let make_nested_object = |levels: usize| {
            let mut v = dom_api::WebDriverValue::Null;
            for _ in 0..levels {
                v = dom_api::WebDriverValue::Object(vec![("k".into(), v)]);
            }
            v
        };

        let max = protocol::webdriver::MAX_WEBDRIVER_VALUE_DEPTH;
        assert!(active.value_out_for_test(make_nested_array(max)).is_ok());
        assert!(
            active
                .value_out_for_test(make_nested_array(max + 1))
                .is_err()
        );
        assert!(active.value_out_for_test(make_nested_object(max)).is_ok());
        assert!(
            active
                .value_out_for_test(make_nested_object(max + 1))
                .is_err()
        );

        shutdown_test_thread(thread);
    }
}
